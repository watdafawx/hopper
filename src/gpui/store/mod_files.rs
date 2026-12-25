//! Changing an instance's files: switch, remove, identify, profiles, dropped files.

use super::{Msg, Store, fresh, server_mods};
use gpui_kit::*;
use hopper::install;
use hopper::instances;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// What a [`Store::queue_remove`] task did.
pub struct RemoveDone {
    /// Each file that went to History, by where it was, with where it is
    /// (a file the game holds is only queued to go, and has none yet).
    pub kept: Vec<(PathBuf, PathBuf)>,
    /// Their projects, to drop from the update list.
    ids: Vec<u64>,
    /// Whether any was a file the instance doesn't track.
    loose: bool,
    /// Why it stopped early (what went before it stays gone).
    pub error: Option<String>,
}

/// Whether a dropped file is a modpack (it becomes a new instance).
pub(crate) fn is_pack(p: &Path) -> anyhow::Result<bool> {
    let lower = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    Ok(lower.ends_with(".mrpack")
        || lower.ends_with(".zip") && zip::ZipArchive::new(std::fs::File::open(p)?).is_ok_and(|mut z| z.by_name("manifest.json").is_ok()))
}

/// Whether any dropped file goes into the instance they were dropped on. A
/// file that can't be read counts: its error is reported in turn.
fn changes_instance(paths: &[PathBuf]) -> bool {
    paths.iter().any(|p| !is_pack(p).unwrap_or(false))
}

impl Store {
    /// Switches files on or off (renames to and from `.disabled`). A jar the
    /// running game holds open switches once the game lets go; the Mods tab
    /// shows it switched and says when.
    pub fn set_enabled(&mut self, root: &Path, files: &[String], on: bool) -> Result<(), String> {
        if server_mods::remote(root).is_some() {
            self.remote_set_enabled(root, files, on);
            return Ok(());
        }
        let inst = self.inst_mut(root).ok_or("That instance is gone.")?;
        // Switching many at once (drag across, Select all) is one History row.
        let _one = (files.len() > 1).then(|| hopper::actor::batch(root, hopper::actor::Who::you()));
        // One save for the lot, not one per file.
        let r = install::set_enabled_many_later(inst, files, on).map_err(|e| format!("{e:#}"));
        self.read_waiting(root);
        if self.is_server_list(root) {
            self.server_files_changed(root);
        }
        r
    }

    /// Reads which switches wait for the game to let go of a jar.
    pub(crate) fn read_waiting(&mut self, root: &Path) {
        let w = hopper::locked::switches(root);
        if w.is_empty() {
            self.waiting.remove(root);
        } else {
            self.waiting.insert(root.to_path_buf(), w);
        }
    }

    /// Mods switched while the game holds their jar, and what they turn into.
    pub fn waiting_switches(&self, root: &Path) -> Option<&HashMap<String, bool>> {
        self.waiting.get(root)
    }

    /// [`Store::remove_files`] as a task on the instance's lane (behind any
    /// other change to it, in order): the files move to History on its
    /// thread, so removing hundreds of mods doesn't hold the window. Pick
    /// the result up with [`work_done`], then call [`Store::removed`].
    /// `None` when the instance is gone.
    pub fn queue_remove(&self, root: &Path, files: Vec<String>) -> Option<Arc<Mutex<Option<RemoveDone>>>> {
        let inst = self.instance_shared(root)?;
        let title = match files.as_slice() {
            [one] => format!("Removing {one}"),
            many => format!("Removing {}", hopper::words::count(many.len(), "file")),
        };
        Some(self.queue_work(root, title, move |_| {
            let mut inst = (*inst).clone();
            fresh(&mut inst);
            let ids: HashMap<String, u64> = inst
                .addons
                .iter()
                .filter(|a| files.contains(&a.file_name))
                .map(|a| (a.file_name.clone(), a.project_id))
                .collect();
            let loose = files.iter().any(|f| !ids.contains_key(f));
            let _one = (files.len() > 1).then(|| hopper::actor::batch(&inst.root, hopper::actor::Who::you()));
            let mut kept = Vec::new();
            let (gone, r) = install::move_many_out(&inst, &files, &mut kept);
            // Their entries go from the file as it is now: a switch flipped
            // while the files moved was saved there, and stays. Read as
            // saved: `load` would drop the moved jars' entries itself, quietly,
            // and friend groups would never hear of the removal.
            if let Some(now) = instances::read_saved(&inst.root) {
                inst = now;
            }
            let saved = if install::drop_entries(&mut inst, &gone) { inst.save() } else { Ok(()) };
            RemoveDone {
                ids: gone.iter().filter_map(|f| ids.get(f).copied()).collect(),
                loose,
                kept,
                error: r.and(saved).err().map(|e| format!("{:#}", install::explain_locked(e))),
            }
        }))
    }

    /// After a [`Store::queue_remove`] task: the instance read again (its
    /// thread read it already) and the gone mods' offers dropped.
    pub fn removed(&mut self, root: &Path, done: &RemoveDone, cx: &mut Context<Self>) {
        self.reload_instance(root, cx);
        self.drop_updates(root, &done.ids);
        if done.loose && !self.is_server_list(root) {
            self.pack_files_changed(root);
        }
    }

    /// Removes files for good; History keeps where to download each again
    /// (or a copy of one nothing else has), for Undo. Adds to `kept` each
    /// file that went to History, with where it is there.
    pub fn remove_files(&mut self, root: &Path, files: &[String], kept: &mut Vec<(PathBuf, PathBuf)>) -> Result<(), String> {
        let inst = self.inst_mut(root).ok_or("That instance is gone.")?;
        // The projects these files are, to drop from the update list.
        let ids: Vec<u64> = inst
            .addons
            .iter()
            .filter(|a| files.contains(&a.file_name))
            .map(|a| a.project_id)
            .collect();
        let _one = (files.len() > 1).then(|| hopper::actor::batch(root, hopper::actor::Who::you()));
        let loose = files.iter().any(|f| !inst.addons.iter().any(|a| &a.file_name == f));
        // One save for the lot, not one per file.
        install::remove_many(inst, files, kept).map_err(|e| format!("{:#}", install::explain_locked(e)))?;
        self.drop_updates(root, &ids);
        if self.is_server_list(root) {
            self.server_files_changed(root);
        } else if loose {
            self.pack_files_changed(root);
        }
        Ok(())
    }

    /// Remembers which mods are disabled now as a named profile.
    pub fn save_profile(&mut self, root: &Path, name: &str) -> Result<(), String> {
        if server_mods::remote(root).is_some() {
            self.remote_profile(root, "/mods/profiles/save", name);
            return Ok(());
        }
        let inst = self.inst_mut(root).ok_or("That instance is gone.")?;
        install::save_profile(inst, name).map_err(|e| format!("{e:#}"))
    }

    /// Forgets a saved profile (no mod changes).
    pub fn delete_profile(&mut self, root: &Path, name: &str) -> Result<(), String> {
        if server_mods::remote(root).is_some() {
            self.remote_profile(root, "/mods/profiles/delete", name);
            return Ok(());
        }
        let inst = self.inst_mut(root).ok_or("That instance is gone.")?;
        install::delete_profile(inst, name).map(|_| ()).map_err(|e| format!("{e:#}"))
    }

    /// Matches jars that aren't tracked to CurseForge projects.
    pub fn identify(&self, root: &Path) {
        if server_mods::remote(root).is_some() {
            let name = self.instance(root).map(|i| i.name.clone()).unwrap_or_default();
            self.remote_job(root, format!("Identifying jars in {name}"), "/mods/identify", serde_json::json!({}), |root, _| Msg::Reidentified(root));
            return;
        }
        if let Some(mut inst) = self.instance(root).cloned() {
            self.spawn_instance_job(&inst.root.clone(), format!("Identifying jars in {}", inst.name), move |job| {
                fresh(&mut inst);
                let n = install::identify_loose(&mut inst, job)?;
                // A CurseForge pack's mods named on Modrinth earlier move to
                // CurseForge where it has them (updates follow the pack's site).
                if let Err(e) = install::prefer_curseforge(&mut inst, job) {
                    job.note(format!("Checking Modrinth mods on CurseForge: {e:#}"));
                }
                job.detail(format!("Identified {n} jars"));
                Ok(Msg::InstanceChanged(inst.root.clone()))
            });
        }
    }

    /// Identifies just `jars` (put back from Backups), so the mod's record
    /// follows its jar; then checks updates again.
    pub fn identify_jars(&self, root: &Path, jars: Vec<String>) {
        if jars.is_empty() {
            return;
        }
        if let Some(mut inst) = self.instance(root).cloned() {
            self.spawn_instance_job(&inst.root.clone(), format!("Identifying {}", jars.join(", ")), move |job| {
                fresh(&mut inst);
                let n = install::identify_jars(&mut inst, &jars, job)?;
                job.detail(format!("Identified {n} jars"));
                Ok(Msg::Reidentified(inst.root.clone()))
            });
        }
    }

    /// Replaces a file with the same project from the other site.
    pub fn switch_source(&self, root: &Path, file: String) {
        if server_mods::remote(root).is_some() {
            let body = serde_json::json!({ "file": file.trim_end_matches(".disabled") });
            self.remote_job(root, format!("Switching source of {file}"), "/mods/switch", body, |root, _| Msg::InstanceChanged(root));
            return;
        }
        if let Some(mut inst) = self.instance(root).cloned() {
            self.spawn_instance_job(&inst.root.clone(), format!("Switching source of {file}"), move |job| {
                fresh(&mut inst);
                let done = install::switch_source(&mut inst, &file, job)?;
                job.detail(done);
                Ok(Msg::InstanceChanged(inst.root.clone()))
            });
        }
    }

    /// Adds dropped files: pack zips and .mrpacks become instances; jars go
    /// to `target`'s mods, anything else to its `folder`.
    /// `skip`: pinned mods from other sources the player left out of packs.
    pub fn add_dropped(&self, paths: Vec<PathBuf>, target: Option<PathBuf>, folder: String, skip: Vec<hopper::sources::carry::Pin>, replace_old: Vec<String>) {
        let instances_root = PathBuf::from(&self.settings.instances_root);
        let target = target.and_then(|r| self.instance(&r).cloned());
        // What goes into the instance waits its turn behind its other changes
        // (an update); packs alone become new instances and needn't.
        let lane = target.as_ref().filter(|_| changes_instance(&paths)).map(|i| i.root.clone());
        let title = format!("Adding {} dropped files", paths.len());
        let work = move |job: &hopper::jobs::Job| -> anyhow::Result<Msg> {
            // Older versions of mods being replaced go to Backups first.
            let mut target = target;
            if let Some(inst) = target.as_mut() {
                fresh(inst);
                for f in &replace_old {
                    let r = match inst.addons.iter().position(|a| a.file_name.eq_ignore_ascii_case(f) && a.folder() == "mods") {
                        Some(i) => hopper::install::remove(inst, i),
                        None => hopper::install::remove_loose_file(inst, f),
                    };
                    match r {
                        Ok(()) => job.note(format!("{f} replaced; undo it from History")),
                        Err(e) => job.note(format!("{f}: {e:#}")),
                    }
                }
            }
            let mut jars: Vec<String> = Vec::new();
            let mut last = None;
            let mut failed = 0;
            for p in &paths {
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                // One bad file is reported; the rest still go in.
                let r = (|| -> anyhow::Result<()> {
                    let lower = name.to_lowercase();
                    if is_pack(p)? {
                        let inst = hopper::modpack::import_file(&instances_root, p, &skip, job)?;
                        job.note(format!("Imported {} as a new instance", inst.name));
                        last = Some(inst.root);
                        return Ok(());
                    }
                    let Some(inst) = &target else {
                        job.note(format!("{name}: pick an instance first"));
                        return Ok(());
                    };
                    // A world zip on the Worlds tab becomes a world.
                    if folder == "saves" && lower.ends_with(".zip") {
                        let w = hopper::instance_ops::import_world_zip(inst, p)?;
                        job.note(format!("Added the world {}", w.display()));
                        return Ok(());
                    }
                    // Jars are mods, except on the Data packs tab.
                    let packs = folder.ends_with("datapacks")
                        || folder.starts_with("config/")
                        || folder.starts_with("global_packs/");
                    let dir = if lower.ends_with(".jar") && !packs { "mods" } else { folder.as_str() };
                    let dest = inst.root.join(dir).join(&name);
                    std::fs::create_dir_all(inst.root.join(dir))?;
                    // Something already there with that name is kept aside.
                    if dest.exists() {
                        let stamp = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |d| d.as_secs());
                        let keep = inst.root.join(".hopper-backups").join(stamp.to_string()).join(dir);
                        std::fs::create_dir_all(&keep)?;
                        std::fs::rename(&dest, keep.join(&name))?;
                        job.note(format!("{name} replaced; undo it from History"));
                    }
                    std::fs::copy(p, &dest)?;
                    if dir == "mods" {
                        jars.push(name.clone());
                    }
                    Ok(())
                })();
                if let Err(e) = r {
                    failed += 1;
                    job.note(format!("{name}: {e:#}"));
                }
            }
            if failed == paths.len() && failed > 0 {
                anyhow::bail!("None of the dropped files could be added.");
            }
            match target {
                Some(mut inst) => {
                    if !jars.is_empty() {
                        let n = hopper::install::identify_dropped(&mut inst, &jars, job)?;
                        let jars = jars.len();
                        job.detail(format!(
                            "Added {jars} jars; identified {n} untracked jars on CurseForge"
                        ));
                    }
                    Ok(Msg::InstanceChanged(inst.root.clone()))
                }
                None => Ok(last.map_or(Msg::Nothing, |r| Msg::installed(r, &[], None))),
            }
        };
        match lane {
            Some(root) => self.spawn_instance_job(&root, title, work),
            None => self.spawn_job(title, work),
        }
    }
}

#[cfg(test)]
mod dropped_tests {
    use super::changes_instance;
    use std::io::Write as _;

    #[test]
    fn only_packs_stay_out_of_the_instances_queue() {
        let dir = std::env::temp_dir().join(format!("hopper-dropped-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let zip_with = |name: &str, entry: &str| {
            let p = dir.join(name);
            let mut z = zip::ZipWriter::new(std::fs::File::create(&p).unwrap());
            z.start_file(entry, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(b"{}").unwrap();
            z.finish().unwrap();
            p
        };
        let pack = zip_with("pack.zip", "manifest.json");
        let world = zip_with("world.zip", "level.dat");
        let modrinth = dir.join("pack.mrpack");
        let jar = dir.join("mod.jar");
        assert!(!changes_instance(&[pack.clone(), modrinth]));
        assert!(changes_instance(&[pack.clone(), jar]));
        assert!(changes_instance(&[world]));
        assert!(changes_instance(&[dir.join("gone.zip")]));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
