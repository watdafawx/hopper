//! Modpack updates and pack pages.

use super::{Msg, Store, fresh, loader_label, sync_cf_loader, and_list, updates::test_seed, game::prepare_loader, downloads::wait_for_fetched};
use hopper::file_age::Age;
use hopper::instances::Instance;
use hopper::jobs::Job;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A pack update the player started ([`Store::update_pack`]).
pub struct PackGo {
    pub plan: hopper::packdiff::UpdatePlan,
    /// To an older version.
    pub back: bool,
    /// "Wipe my changes": the instance ends as a fresh install of the pack.
    pub wipe: bool,
    pub backup_worlds: bool,
}

/// What a pack update did, for the update panel's last page.
pub struct PackDone {
    /// Its job, for its toast's Show.
    pub job: u64,
    pub plan: hopper::packdiff::UpdatePlan,
    /// The version it went to, as shown.
    pub to: String,
    pub file_id: u64,
    /// When it started: its History entry is the first one since.
    pub since: u64,
    /// It went to an older version.
    pub back: bool,
    /// The installed version put on again.
    pub again: bool,
    pub wiped: bool,
}

/// A modpack's page from CurseForge or Modrinth, for the Overviews.
pub enum PackPage {
    Loading,
    /// The project, its description (`richtext::to_segments`) and the
    /// description's image keys (see `imgcache::split_width`).
    Ready(hopper::cf::Mod, Vec<hopper::richtext::Segment>, Vec<String>),
    Failed(String),
}

/// Tells CurseForge's own file about a pack update, so CurseForge doesn't
/// offer or reinstall the old version. False when CurseForge is open and
/// nothing could be written.
pub(crate) fn sync_cf_pack(inst: &mut hopper::instances::Instance, job: &Job) -> bool {
    use hopper::cf_instance::Synced;
    match hopper::cf_instance::write_pack(inst) {
        Ok(Synced::Written) => {
            if let Err(e) = inst.save() {
                log::warn!("saving {}: {e:#}", inst.name);
            }
            if let Some(p) = &inst.pack {
                job.note(format!("CurseForge now lists {} {} too.", p.name, p.version));
            }
        }
        Ok(Synced::CurseForgeOpen) => {
            job.note(format!(
                "CurseForge is open, so it still lists the old pack version. Close it, then use Update CurseForge in {}'s Settings.",
                inst.name
            ));
            return false;
        }
        Ok(Synced::Nothing) => {}
        Err(e) => job.note(format!("CurseForge's copy of the pack version wasn't updated: {e:#}")),
    }
    true
}

/// The pack offers after a check: a fresher file the versions list showed
/// stays over a check that read CurseForge's stale copy of the project. By
/// instance folder: two instances of one pack can differ in version,
/// Minecraft and release channel.
pub(super) fn merge_pack_offers(mut kept: HashMap<PathBuf, hopper::cf::File>, checked: Vec<(PathBuf, hopper::cf::File)>) -> HashMap<PathBuf, hopper::cf::File> {
    for (root, f) in checked {
        if !kept.get(&root).is_some_and(|o| o.mod_id == f.mod_id && o.newer_than(&f)) {
            kept.insert(root, f);
        }
    }
    kept
}

/// Whether `offer` is a newer file of `pack` than the instance has: the
/// group or a follow can move the pack (to another one, even) without going
/// through `update_pack`, which is what clears the offer otherwise.
fn newer_pack_file(offer: &hopper::cf::File, pack: &hopper::instances::PackRef) -> bool {
    if offer.mod_id != pack.project_id || offer.id == pack.file_id {
        return false;
    }
    let have = Age::of_pack(pack);
    // No clue how old the installed file is: a Modrinth pack from before
    // Hopper kept its date (any later version it goes to has one), or no
    // file known at all. The check found the offer newer than it.
    let unknown = pack.file_date.is_empty() && (pack.file_id == 0 || !have.id_orders());
    unknown || offer.age().newer_than(&have)
}

/// Whether an open update panel for `file` (`back`: an older version than
/// the installed one) still says something true once the instance is on `pack`.
pub fn pack_offer_holds(file: &hopper::cf::File, back: bool, pack: &hopper::instances::PackRef) -> bool {
    file.mod_id == pack.project_id && file.id != pack.file_id && newer_pack_file(file, pack) != back
}

impl Store {
    /// The instance's pack offer was looked up for the Minecraft version or
    /// release channel it had: drops it and looks again, so an "Update to"
    /// that doesn't fit the new one goes away.
    pub fn recheck_pack(&mut self, root: &Path) {
        self.pack_updates.remove(root);
        self.check_pack_updates();
    }

    /// Looks for newer versions of every installed modpack.
    pub fn check_pack_updates(&self) {
        if let Some(seed) = test_seed() {
            let offer = |i: &Instance| {
                let pid = i.pack.as_ref()?.project_id;
                let name = i.root.file_name()?.to_string_lossy();
                let f = seed.packs.get(&*name).or_else(|| seed.packs.get(&pid.to_string()))?;
                Some((i.root.clone(), hopper::cf::File { mod_id: pid, ..f.clone() }))
            };
            let u: Vec<_> = self.instances.iter().filter_map(offer).collect();
            self.spawn(move || Msg::PackUpdates(u));
            return;
        }
        let (roots, packs): (Vec<_>, Vec<_>) = self
            .instances
            .iter()
            .filter_map(|i| {
                i.pack
                    .clone()
                    .map(|p| (i.root.clone(), (p, i.game_version.clone(), i.settings.release_channel)))
            })
            .unzip();
        self.spawn(move || match hopper::instance_ops::pack_updates(&packs) {
            Ok(u) => Msg::PackUpdates(roots.into_iter().zip(u).filter_map(|(r, f)| Some((r, f?))).collect()),
            Err(e) => {
                log::warn!("pack updates: {e:#}");
                Msg::Nothing
            }
        });
    }

    /// The page of the modpack with project `id`, fetched once per run from
    /// whichever site it came from.
    pub fn pack_page(&self, id: u64) -> Option<&PackPage> {
        self.pack_pages.get(&id)
    }

    pub fn want_pack_page(&mut self, id: u64) {
        if id == 0 || self.pack_pages.contains_key(&id) {
            return;
        }
        self.pack_pages.insert(id, PackPage::Loading);
        self.spawn(move || {
            let r = (|| {
                let m = hopper::source::get_mod(id)?;
                let desc = hopper::source::description(id)?;
                let images = hopper::richtext::images(&desc);
                anyhow::Ok((m, hopper::richtext::to_segments(&desc), images))
            })();
            Msg::PackPage(id, r.map_err(|e| format!("{e:#}")))
        });
    }

    /// The pack's newest file as the versions list found it, when that is
    /// newer than the offer: the update check reads a cached copy of the
    /// project that can lag a fresh file, and every place that names the
    /// update (sidebar chip, toolbar, Versions) reads this one offer.
    pub fn note_pack_update(&mut self, root: &Path, offer: &hopper::cf::File) -> bool {
        let Some(p) = self.instance(root).and_then(|i| i.pack.clone()) else { return false };
        if !newer_pack_file(offer, &p) {
            return false;
        }
        if self.pack_updates.get(root).is_some_and(|o| newer_pack_file(o, &p) && !offer.newer_than(o)) {
            return false;
        }
        self.pack_updates.insert(root.to_path_buf(), offer.clone());
        true
    }

    /// A newer file of the instance's modpack, if there is one. Not while
    /// its pack update runs or waits its turn (the screens show that
    /// instead); one that fails or is cancelled is offered again.
    pub fn pack_update(&self, inst: &Instance) -> Option<&hopper::cf::File> {
        let pack = inst.pack.as_ref()?;
        self.pack_updates.get(&inst.root).filter(|f| newer_pack_file(f, pack) && self.pack_job(&inst.root).is_none())
    }

    /// Moves an instance to another version of its modpack with the given
    /// override decisions (the safe merge when `None`), then (when enabled,
    /// and the version stayed) brings its paired server along while it is
    /// offline.
    /// `go.plan` is worked out again when anything in the instance changed
    /// since: the update writes what it finds, not what it found.
    pub fn update_pack(&mut self, root: &Path, go: PackGo) -> Option<u64> {
        let PackGo { plan, back, wipe, backup_worlds } = go;
        let file = plan.file.clone();
        let Some(full) = self.instance(root).cloned() else {
            return None;
        };
        let Some(pid) = full.pack.as_ref().map(|p| p.project_id) else {
            return None;
        };
        self.pack_done.remove(root);
        self.sync_pack_pressed(root);
        let copy = self.is_sync_copy(root);
        let to = hopper::instance_ops::pack_version_label(&file.file_name);
        let doing = match () {
            _ if full.pack.as_ref().is_some_and(|p| p.file_id == file.id) => format!("Reinstalling {to}"),
            _ if back => format!("Rolling back to {to}"),
            _ => format!("Updating to {to}"),
        };
        let server = self
            .server_of(root)
            .cloned()
            .filter(|_| self.settings.auto_update_servers);
        // Another version of the pack: its mods alone would sit beside the
        // old quests, scripts and settings. The server's own update brings
        // all of it, once the player has reviewed it.
        let was = full.pack.as_ref().map_or(0, |p| p.file_id);
        let (server, held) = if hopper::server_flow::auto_sync(was, file.id) { (server, None) } else { (None, server) };
        let host = self.settings.server_host.clone();
        let anyway = self.settings.sync_anyway.clone();
        let hidden = match &server {
            Some(s) => self.settings.never_for(&s.root),
            None => self.settings.sync_blacklist.clone(),
        };
        let java = hopper::launch::installer_java(Path::new(&self.settings.launcher_dir));
        let panel = match &server {
            Some(s) => hopper::panel::for_server(&self.settings, s),
            None => hopper::panel::from_settings(&self.settings),
        };
        // The panel knows a server is up even while it's still loading and
        // doesn't answer pings yet.
        let server_up = server
            .as_ref()
            .and_then(|s| self.panel_stats(&s.root))
            .is_some_and(|p| p.running || p.starting);
        let tx = self.tx.clone();
        let dir = PathBuf::from(&self.settings.launcher_dir);
        let defaults = self.launch_defaults();
        let native = self.settings.launch_native;
        let (fetching, wake) = (self.fetching.clone(), self.wake.clone());
        let id = self.spawn_instance_job_id(&full.root.clone(), format!("{} → {}", full.name, file.display_name), move |job| {
            let mut full = full;
            fresh(&mut full);
            job.announce();
            job.presence(full.name.clone(), true);
            let name = full.name.clone();
            let failed = format!("{name} didn't update");
            // Named after the file the player picked, like the progress line:
            // a pack's own version field is sometimes stale (Just Create SMP
            // 0.4 calls itself 0.1.0).
            let shown = hopper::instance_ops::pack_version_label(&file.file_name);
            let shown = if shown.is_empty() { file.display_name.clone() } else { shown };
            let was = full.pack.as_ref().map_or(0, |p| p.file_id);
            let done = hopper::jobs::pack_title(&name, &shown, was == file.id, back);
            job.toast(done, failed);
            let loader_before = (full.loader.clone(), full.game_version.clone());
            if backup_worlds {
                for w in hopper::instance_ops::worlds(&full) {
                    job.detail(format!("Backing up {}", w.name));
                    let p = hopper::instance_ops::backup_world(&full, &w, job)?;
                    job.note(format!("{} backed up to {}", w.name, p.display()));
                }
            }
            let mut plan = plan;
            if plan.stale(&full) {
                job.detail("Checking your changes again");
                plan = hopper::packdiff::plan(&full, &file, job)?;
            }
            let overrides = if wipe { plan.wipe_decisions(&full) } else { plan.keep() };
            if copy {
                // Read now, while a kept file is still the player's copy.
                use hopper::synccore::{ConfigMode, PackMode};
                let mode = PackMode { here: if wipe { ConfigMode::Clean } else { ConfigMode::Keep }, friends: ConfigMode::Keep, keep_off: true };
                let picks = if wipe { Default::default() } else { plan.picks(&full.root, &overrides) };
                let _ = tx.send(Msg::PackNote(full.root.clone(), mode, picks));
                wake();
            }
            let clean_since = overrides
                .clean
                .then(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()));
            let started = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            // What the instance records now, for Undo all in History to put back.
            let pack_before = hopper::backups::PackBefore::of_instance(&full);
            let updated = hopper::modpack::update_any(&mut full, pid, &file, Some(&overrides), job);
            // The files kept as the player's go to the paired server too
            // when it is updated to this version.
            if updated.is_ok() {
                hopper::server_pack_update::note_picks(&full.root, file.id, &overrides.carry);
            }
            if let Some(since) = clean_since {
                hopper::backups::mark_reason(&full.root, since, "Wipe my changes");
            }
            // Everything it set aside is one History entry.
            if let Ok(did) = &updated {
                let pack_name = full.pack.as_ref().map(|p| p.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| name.clone());
                let mark = hopper::backups::PackMark {
                    before: Some(pack_before),
                    file_id: full.pack.as_ref().map_or(file.id, |p| p.file_id),
                    came: did.came.clone(),
                    went: did.went.clone(),
                    stayed: if wipe { Vec::new() } else { plan.stayed.clone() },
                    back: Some(back),
                    ..hopper::backups::PackMark::new(pack_name, shown.clone())
                };
                hopper::backups::mark_pack(&full.root, started, &mark);
                let done = PackDone { job: job.id(), plan: plan.clone(), to: shown.clone(), file_id: mark.file_id, since: started, back, again: mark.again(), wiped: wipe };
                let _ = tx.send(Msg::PackDone(full.root.clone(), Arc::new(done)));
            }
            updated?;
            // The list itself is in the panel.
            let kept = match plan.stayed.iter().filter(|s| s.why == hopper::packdiff::Why::Settings).map(|s| s.settings.len()).sum::<usize>() {
                _ if wipe => String::new(),
                0 => String::new(),
                1 => "1 setting the pack also changed stayed yours.".to_string(),
                n => format!("{n} settings the pack also changed stayed yours."),
            };
            let kept = match &held {
                Some(s) => {
                    let wait = format!("{} stays on the old version until you review its update in Server sync.", s.name);
                    job.note(wait.clone());
                    [kept, wait].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ")
                }
                None => kept,
            };
            job.toast_body(kept, Some(full.root.clone()));
            // A new loader is installed now, not on the next Play.
            if (full.loader.clone(), full.game_version.clone()) != loader_before
                && !full.loader.is_empty()
                && let Err(e) = prepare_loader(&full, &dir, &defaults, native, job)
            {
                job.note(format!("{} will install on Play: {e:#}", loader_label(&full.loader)));
            }
            let cf_open = !sync_cf_pack(&mut full, job);
            if (full.loader.clone(), full.game_version.clone()) != loader_before && !cf_open {
                sync_cf_loader(&mut full, job);
            }
            // Website-only files the pack wants: the download window gets
            // them, as for mod updates.
            let mut pages = hopper::modpack::pending_urls_at(&full.root);
            if server_up && let Some(s) = &server {
                job.note(format!("{} is running, so it wasn't updated. Stop it, then use Server sync.", s.name));
            } else if let Some(server) = server {
                // The server gets the instance's mods: the website-only ones
                // have to be in the instance first, or the server misses them.
                if !pages.is_empty() {
                    let _ = tx.send(Msg::Fetch(full.root.clone(), pages.clone(), Some(pid)));
                    wake();
                    let left = wait_for_fetched(&mut full, &fetching, job)?;
                    job.waited(pages.len(), left.len());
                    if !left.is_empty() {
                        job.note(format!(
                            "{} didn't get {} from the CurseForge website. Retry them from the instance's Mods tab, then use Server sync.",
                            server.name,
                            and_list(&left.iter().map(|p| p.name.clone()).collect::<Vec<_>>())
                        ));
                    }
                    // Handled here: the files that didn't come stay on the
                    // Mods tab with a Retry.
                    pages.clear();
                }
                match hopper::server_update::update_server(&server, &full, &host, &anyway, &hidden, None, &java, panel.as_deref(), job) {
                    Ok(r) => job.note(format!("{}: {}", server.name, r.summary())),
                    Err(e) => job.note(format!("{} not updated: {e:#}", server.name)),
                }
            }
            Ok(Msg::Updated(full.root.clone(), Vec::new(), pages, Some(pid)))
        });
        self.note_pack_job(root, id, doing);
        Some(id)
    }

    /// What the last pack update of `root` did, while the instance is still
    /// on the version it brought.
    pub fn pack_done(&self, root: &Path) -> Option<Arc<PackDone>> {
        let on = self.instance(root)?.pack.as_ref()?.file_id;
        self.pack_done.get(root).filter(|d| d.file_id == on).cloned()
    }

    /// Opens the update panel of `root` for `file` (`back`: an older
    /// version), from anywhere.
    pub fn ask_pack(&mut self, root: PathBuf, file: hopper::cf::File, back: bool) {
        self.pack_ask = Some((root, Some((file, back))));
    }

    /// The job of the last update of `root`, as soon as it ended (its
    /// instance may not be read again yet).
    pub fn pack_done_job(&self, root: &Path) -> Option<u64> {
        self.pack_done.get(root).map(|d| d.job)
    }

    /// Opens it on how the last update went.
    pub fn ask_pack_done(&mut self, root: PathBuf) {
        self.pack_ask = Some((root, None));
    }

    pub fn take_pack_ask(&mut self) -> Option<(PathBuf, Option<(hopper::cf::File, bool)>)> {
        self.pack_ask.take()
    }

    /// Notes a pack update running on the instance or server at `root`,
    /// in words: "Updating to 8.8", "Reinstalling 8.8".
    pub fn note_pack_job(&self, root: &Path, id: u64, doing: String) {
        self.pack_jobs.lock().unwrap_or_else(|e| e.into_inner()).insert(root.to_path_buf(), (id, doing));
    }

    /// Each running pack update's job and whole percent.
    pub(super) fn pack_percents(&self) -> Vec<(u64, Option<u32>)> {
        let m = self.pack_jobs.lock().unwrap_or_else(|e| e.into_inner());
        let running = m.values().filter_map(|(id, _)| self.job_state(*id).filter(|j| !j.done).map(|j| (*id, j.progress)));
        let mut v: Vec<_> = running.map(|(id, p)| (id, p.map(|p| (p * 100.0) as u32))).collect();
        v.sort_unstable();
        v
    }

    /// The pack update running on `root`: what it does ("Updating to 8.8")
    /// and its job. `None` once it ended (its toast says how).
    pub fn pack_job(&self, root: &Path) -> Option<(String, hopper::jobs::JobState)> {
        let mut m = self.pack_jobs.lock().unwrap_or_else(|e| e.into_inner());
        let (id, to) = m.get(root)?.clone();
        match self.job_state(id).filter(|j| !j.done) {
            Some(j) => Some((to, j)),
            None => {
                m.remove(root);
                None
            }
        }
    }
}

#[cfg(test)]
mod pack_offer_tests {
    use super::{merge_pack_offers, newer_pack_file, pack_offer_holds};
    use hopper::{cf::File, instances::PackRef};
    use std::collections::HashMap;
    use std::path::PathBuf;

    #[test]
    fn an_offer_for_the_installed_pack_file_is_not_shown() {
        let offer = File { id: 86, mod_id: 7, ..Default::default() };
        let at = |file_id| PackRef { project_id: 7, file_id, ..Default::default() };
        assert!(newer_pack_file(&offer, &at(85)));
        assert!(!newer_pack_file(&offer, &at(86)));
        assert!(!newer_pack_file(&offer, &at(90)));
        // The folder holds another pack now.
        assert!(!newer_pack_file(&offer, &PackRef { project_id: 8, file_id: 1, ..Default::default() }));
    }

    /// A friend's version landed under the open update panel.
    #[test]
    fn an_open_offer_holds_only_while_it_goes_the_same_way() {
        let file = File { id: 86, mod_id: 7, ..Default::default() };
        let at = |file_id| PackRef { project_id: 7, file_id, ..Default::default() };
        assert!(pack_offer_holds(&file, false, &at(85)), "another older version: still an update");
        assert!(!pack_offer_holds(&file, false, &at(90)), "past it");
        assert!(!pack_offer_holds(&file, false, &at(86)), "on it");
        assert!(pack_offer_holds(&file, true, &at(90)));
        assert!(!pack_offer_holds(&file, true, &at(85)), "no way back any more");
        assert!(!pack_offer_holds(&file, false, &PackRef { project_id: 8, file_id: 1, ..Default::default() }));
    }

    /// Modrinth's file ids are hashes: a newer version's can be the smaller.
    #[test]
    fn a_modrinth_offer_goes_by_date_not_by_id() {
        let mut ids = [hopper::modrinth::num_id("AAAA1111"), hopper::modrinth::num_id("BBBB2222")];
        ids.sort_unstable();
        let pid = hopper::modrinth::num_id("pack0000");
        for (old, new) in [(ids[0], ids[1]), (ids[1], ids[0])] {
            let offer = File { id: new, mod_id: pid, file_date: "2026-12-08T10:00:00Z".into(), ..Default::default() };
            let at = |file_id, date: &str| PackRef { project_id: pid, file_id, file_date: date.into(), ..Default::default() };
            assert!(newer_pack_file(&offer, &at(old, "2026-11-18T10:00:00Z")));
            assert!(!newer_pack_file(&offer, &at(old, "2026-12-20T10:00:00Z")), "moved past the offer");
            assert!(!newer_pack_file(&offer, &at(new, "2026-12-08T10:00:00Z")));
            // Installed before Hopper kept the date.
            assert!(newer_pack_file(&offer, &at(old, "")));
            assert!(!newer_pack_file(&offer, &at(new, "")));
        }
    }

    #[test]
    fn a_check_from_the_stale_project_copy_keeps_the_fresher_offer() {
        let file = |id, date: &str| File { id, mod_id: 7, file_date: date.into(), ..Default::default() };
        let (a, b) = (PathBuf::from("C:/inst/a"), PathBuf::from("C:/inst/b"));
        let kept = HashMap::from([(a.clone(), file(87, "2026-12-08T10:00:00Z"))]);
        // The other instance of the same pack is offered its own file.
        let merged = merge_pack_offers(kept.clone(), vec![(a.clone(), file(86, "2026-11-18T10:00:00Z")), (b.clone(), file(86, "2026-11-18T10:00:00Z"))]);
        assert_eq!((merged[&a].id, merged[&b].id), (87, 86));
        // A newer check replaces it, and so does one of another pack.
        let merged = merge_pack_offers(kept.clone(), vec![(a.clone(), file(88, "2026-12-09T10:00:00Z"))]);
        assert_eq!(merged[&a].id, 88);
        let other = File { mod_id: 8, ..file(5, "2026-12-01T10:00:00Z") };
        assert_eq!(merge_pack_offers(kept, vec![(a.clone(), other)])[&a].id, 5);
    }
}
