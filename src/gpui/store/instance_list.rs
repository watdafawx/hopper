//! The instance list and what's read with it, accounts and settings.

use super::{Msg, Store, StoreEvent, Updates, Image, Anim, DiskStamp, jobs::disk_stamp};
use gpui_kit::*;
use hopper::instances::{self, Instance};
use hopper::settings::Settings;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Hopper's instances and other launchers' (managed where they are), by name.
fn read_instances(root: &str, launcher_dirs: &[hopper::settings::LauncherDir]) -> Vec<Instance> {
    let mut found = hopper::time::timed("start-up: reading the instances", || instances::discover(Path::new(root)));
    let main: Vec<PathBuf> = found.iter().map(|i| i.root.clone()).collect();
    let mut foreign = hopper::time::timed("start-up: other launchers' instances", || hopper::launchers::instances(launcher_dirs));
    foreign.retain(|f| !main.contains(&f.root));
    found.extend(foreign);
    found.sort_by_key(|i| i.name.to_lowercase());
    // A mod hunt an older Hopper left running: its mods go back on or
    // off as before it (the hunt was removed).
    for i in found.iter_mut().filter(|i| hopper::bisect::path(&i.root).is_file()) {
        match hopper::bisect::restore_leftover(i) {
            Ok(n) => log::info!("{}: put back {} mods from an unfinished mod hunt", i.name, n.unwrap_or(0)),
            Err(e) => log::warn!("{}: putting back the mod hunt's mods: {e:#}", i.name),
        }
    }
    found
}

impl Store {
    /// Puts a freshly read instance in place of its old copy (or adds it).
    pub(super) fn put_instance(&mut self, new: Instance) {
        let root = new.root.clone();
        // Any jar added, removed, renamed (updated, rolled back) or turned
        // on or off changes what the updates would break.
        let files = |l: &[hopper::instances::Addon]| -> Vec<String> {
            let mut v: Vec<String> = l.iter().map(|a| a.file_name.clone()).collect();
            v.sort();
            v
        };
        let files_changed = self.instance(&root).is_some_and(|old| files(&old.addons) != files(&new.addons));
        self.read_pending(&new);
        self.read_waiting(&root);
        // Updates stay listed while their old file is still
        // there (also while a check runs); asking CurseForge
        // again would blank the list.
        let dropped = self.updates.get_mut(&root).is_some_and(|u| u.keep_current(&new.addons));
        // A mod rolled back from its newest file has an update now; only a
        // check can say which, so ask at once rather than on a refresh.
        let recheck = self.instance(&root).is_some_and(|old| {
            let offers = self.updates.get(&root).and_then(|u| u.ready()).map(Vec::as_slice);
            hopper::update_list::rolled_back_unlisted(&old.addons, &new.addons, offers)
        });
        let icon = new.icon.clone();
        self.inst_rev += 1;
        if let Some(slot) = self.server_insts.iter_mut().find(|i| i.root == root) {
            *slot = new;
        } else {
            match self.instances.iter_mut().find(|i| i.root == root) {
                Some(slot) => *slot = new,
                None => {
                    self.instances.push(new);
                    self.sync_watched();
                }
            }
        }
        if dropped {
            self.save_updates(&root);
        }
        if files_changed || dropped {
            self.refresh_breaks(&root);
        }
        if recheck {
            self.check_updates(&root, true);
        }
        if let Some(url) = icon {
            self.want_image(&url);
        }
    }

    pub fn refresh(&mut self) {
        let found = read_instances(&self.settings.instances_root, &self.settings.launcher_dirs);
        self.refreshed(found);
    }

    /// [`Store::refresh`] for F5: the instances are read off the UI thread (a
    /// big pack's file runs to megabytes), the rest once they're in.
    pub fn refresh_later(&self) {
        let (root, dirs) = (self.settings.instances_root.clone(), self.settings.launcher_dirs.clone());
        self.spawn(move || {
            let found = read_instances(&root, &dirs);
            Msg::Refreshed(found.into_iter().map(|i| (disk_stamp(&i.root), i)).collect())
        });
    }

    /// F5's instances are in: one changed since it was read is read again.
    pub(super) fn on_refreshed(&mut self, found: Vec<(DiskStamp, Instance)>) {
        let main = Path::new(&self.settings.instances_root).to_path_buf();
        let found = found
            .into_iter()
            .map(|(stamp, i)| {
                if stamp == disk_stamp(&i.root) || i.root.parent() != Some(main.as_path()) {
                    return i;
                }
                instances::load_managed(&i.root).unwrap_or(i)
            })
            .collect();
        self.refreshed(found);
    }

    fn refreshed(&mut self, found: Vec<Instance>) {
        // Images that failed (a network blip) get another try.
        self.images.retain(|_, v| !matches!(v, Image::Failed));
        self.instances = found;
        self.inst_rev += 1;
        self.pending = hopper::time::timed("start-up: pending installs", || {
            self.instances
                .iter()
                .map(|i| (i.root.clone(), hopper::modpack::pending_downloads(i)))
                .filter(|(_, p)| !p.is_empty())
                .collect()
        });
        self.sync_watched();
        self.disk.set_roots(vec![PathBuf::from(&self.settings.instances_root)]);
        hopper::time::timed("start-up: finding servers", || self.discover_servers());
        hopper::time::timed("start-up: pack update checks", || self.check_pack_updates());
        // Loader versions for the Minecraft versions in use, ready before
        // anyone opens a Loader dropdown.
        let mut mcs: Vec<String> = self.instances.iter().map(|i| i.game_version.clone()).collect();
        mcs.sort();
        mcs.dedup();
        mcs.retain(|m| !m.is_empty());
        std::thread::spawn(move || {
            for mc in mcs {
                let _ = hopper::cf::loader_versions(&mc);
            }
        });
        // Mod updates for every instance, so the list can show counts. The
        // lists known so far stay up (or the last run's saved ones) until
        // the checks answer.
        let roots: Vec<PathBuf> = self.instances.iter().map(|i| i.root.clone()).collect();
        self.updates.retain(|r, _| roots.contains(r));
        for inst in &self.instances {
            match self.updates.get_mut(&inst.root) {
                Some(u) => {
                    u.keep_current(&inst.addons);
                }
                None => {
                    if let Some(l) = hopper::update_list::load(&inst.root, &inst.addons) {
                        self.updates.insert(inst.root.clone(), Updates::saved(l));
                    }
                }
            }
        }
        // A refresh looks again, however recent the last look.
        self.updates_at.clear();
        hopper::time::timed("start-up: mod update checks", || {
            for root in roots {
                self.check_updates(&root, false);
            }
        });
        let icons: Vec<String> = self
            .instances
            .iter()
            .filter_map(|i| i.icon.clone())
            .collect();
        for url in icons {
            self.want_image(&url);
        }
    }

    pub(super) fn sync_watched(&self) {
        if let Ok(mut w) = self.watched.lock() {
            *w = self.instances.iter().map(|i| i.root.clone()).collect();
        }
    }

    /// Hopper's Microsoft accounts, as last read.
    pub fn accounts(&self) -> &hopper::accounts::Accounts {
        &self.accounts
    }

    /// Whether the old single sign-in waits to be copied into the list.
    pub fn legacy_login(&self) -> bool {
        self.legacy_login
    }

    /// Reads the account list again (after a sign-in, switch or change) and
    /// fetches the skins for their heads.
    pub fn reload_accounts(&mut self) {
        self.accounts = if crate::accounts::mock() {
            crate::accounts::mock_accounts()
        } else {
            hopper::accounts::Accounts::load()
        };
        self.legacy_login = !crate::accounts::mock() && hopper::accounts::legacy_pending();
        for a in self.accounts.list.clone() {
            match &a.skin_url {
                Some(u) => self.want_image(u),
                None => self.want_image(&a.fallback_avatar()),
            }
        }
    }

    /// Changes the account list (the mock list in a mock run).
    pub fn set_accounts(&mut self, a: hopper::accounts::Accounts, cx: &mut Context<Self>) {
        self.accounts = a;
        for a in self.accounts.list.clone() {
            if let Some(u) = &a.skin_url {
                self.want_image(u);
            }
        }
        let name = self.accounts.active().map(|a| a.name.clone());
        if !crate::accounts::mock() && name.is_some() {
            self.update_settings(|s| s.signed_in_as = name, cx);
        }
        if let Some(mb) = self.mailbox.clone() {
            let (name, mc_id) = self.mailbox_profile();
            cx.spawn(async move |_, cx| {
                let _ = cx
                    .background_spawn(async move { mb.update_profile(&name, &mc_id) })
                    .await;
            })
            .detach();
        }
        cx.notify();
    }

    /// The mailbox's name and Minecraft UUID: the signed-in player when there
    /// is one, otherwise this PC's name.
    pub fn mailbox_profile(&self) -> (String, String) {
        if let Some(a) = self.accounts.active().filter(|a| !a.name.is_empty()) {
            return (a.name.clone(), a.id.clone());
        }
        let name = if self.settings.mailbox_name.trim().is_empty() {
            hopper::peer::self_name()
        } else {
            self.settings.mailbox_name.trim().to_string()
        };
        (name, String::new())
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Changes settings and writes them when they differ from the saved copy.
    pub fn update_settings(&mut self, edit: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        let _t = crate::frame_log::span("store.update_settings");
        edit(&mut self.settings);
        hopper::retention::set_policy(self.settings.backup_retention);
        hopper::sources::set_enabled(self.settings.allow_sources);
        hopper::panel::set_off(&self.settings);
        crate::hero_drift::set_still(self.settings.still_header);
        crate::smooth_scroll::set_enabled(self.settings.smooth_scroll);
        crate::clip_watch::set_enabled(self.settings.clip_links);
        let now = serde_json::to_string(&self.settings).unwrap_or_default();
        if now != self.saved_settings {
            if let Err(e) = self.settings.save_later() {
                log::warn!("saving settings: {e:#}");
            }
            self.saved_settings = now;
        }
        cx.notify();
    }

    /// Drops an instance that no longer exists (deleted).
    /// The folders Recently deleted sits beside: the instances folder and
    /// each folder holding an instance or a server on this PC.
    pub fn deleted_beside(&self) -> Vec<PathBuf> {
        let mut v = vec![PathBuf::from(&self.settings.instances_root)];
        let roots = self.instances.iter().map(|i| &i.root).chain(self.servers.iter().filter(|s| self.is_hosted(&s.root)).map(|s| &s.root));
        for p in roots.filter_map(|r| r.parent()) {
            if !v.iter().any(|x| x == p) {
                v.push(p.to_path_buf());
            }
        }
        v
    }

    pub fn forget(&mut self, root: &Path) {
        self.instances.retain(|i| i.root != root);
        self.inst_rev += 1;
        self.updates.remove(root);
        self.pending.remove(root);
        hopper::update_list::save(root, None);
        self.sync_watched();
        // What it followed stops with it.
        self.forget_follows(root);
        // Its settings go with it.
        let key = root.to_string_lossy().to_string();
        self.update_settings_quietly(|st| {
            st.groups.remove(&key);
            st.datapack_dest.remove(&key);
            hopper::rigsync::forget_instance(&mut st.pairings, &mut st.shown_server, root);
        });
    }

    /// Saves what this run learned about the certificates of panels and FTPS
    /// server files set up before Hopper pinned them, and tells the user once
    /// per pinned one.
    pub fn save_learned_pins(&mut self, cx: &mut Context<Self>) {
        use hopper::certpin::Subject;
        for who in [Subject::Panel, Subject::Files] {
            for (id, fp) in hopper::certpin::take_learned(who) {
                let mut pinned = None;
                self.update_settings(
                    |st| {
                        let (pin, ask, label) = match who {
                            Subject::Panel => {
                                let Some(p) = st.panels.iter_mut().find(|p| p.id == id && p.self_signed && p.cert_pin.is_empty()) else { return };
                                let label = p.label();
                                (&mut p.cert_pin, &mut p.cert_ask, label)
                            }
                            Subject::Files => {
                                let Some(x) = st.file_sites.iter_mut().find(|x| x.id == id && x.proto == "ftps" && x.self_signed && x.cert_pin.is_empty()) else { return };
                                let label = x.label();
                                (&mut x.cert_pin, &mut x.cert_ask, label)
                            }
                        };
                        match fp {
                            Some(fp) => {
                                *pin = fp;
                                pinned = Some(label);
                            }
                            // A real certificate: from now on a self-made one
                            // waits for the user to trust it.
                            None => *ask = true,
                        }
                    },
                    cx,
                );
                if let Some(name) = pinned {
                    cx.emit(StoreEvent::Notice(
                        format!(
                            "{name}: Hopper now remembers this {what}'s certificate and connects only while it has that one. If it changes, Hopper stops and asks you (Settings → Servers).",
                            what = who.what()
                        ),
                        false,
                    ));
                }
            }
        }
    }

    /// Changes settings and saves them, without a redraw.
    pub(crate) fn update_settings_quietly(&mut self, edit: impl FnOnce(&mut Settings)) {
        edit(&mut self.settings);
        let now = serde_json::to_string(&self.settings).unwrap_or_default();
        if now != self.saved_settings {
            if let Err(e) = self.settings.save_later() {
                log::warn!("saving settings: {e:#}");
            }
            self.saved_settings = now;
        }
    }

    /// What this store holds, as text for the memory log (`memlog`): the
    /// loaded instances (mods, the files' sizes on disk, and the size of
    /// what is parsed, as JSON) and how many entries each cache has.
    pub fn mem_report(&self) -> String {
        let kb = |b: u64| b / 1024;
        let file = |root: &Path, name: &str| std::fs::metadata(root.join(name)).map_or(0, |m| m.len());
        let one = |i: &Instance| {
            let held = serde_json::to_vec(i).map_or(0, |v| v.len() as u64);
            format!(
                "{}({} mods, hopper.json {}KB, minecraftinstance.json {}KB, held~{}KB)",
                i.name,
                i.addons.len(),
                kb(file(&i.root, "hopper.json")),
                kb(file(&i.root, "minecraftinstance.json")),
                kb(held)
            )
        };
        let (mut loading, mut ready, mut failed) = (0, 0, 0);
        for v in self.images.values() {
            match v {
                Image::Loading => loading += 1,
                Image::Ready(_) => ready += 1,
                Image::Failed => failed += 1,
            }
        }
        let (mut clips, mut frames, mut clip_bytes) = (0, 0, 0u64);
        for a in self.anims.values() {
            if let Anim::Ready(c) = a {
                clips += 1;
                for f in c.frames() {
                    frames += 1;
                    let s = f.size(0);
                    clip_bytes += s.width.0 as u64 * s.height.0 as u64 * 4;
                }
            }
        }
        let insts: Vec<String> = self.instances.iter().map(&one).collect();
        let servers: Vec<String> = self.server_insts.iter().map(&one).collect();
        format!(
            " | instances {}: {} | server instances {}: {} | image table: {ready} ready, {loading} loading, {failed} failed              | animated logos: {clips} clips, {frames} frames, {}MB              | caches: updates {}, breaks {}, reverts {}, pack pages {}, pack updates {}, panel servers {}, site servers {}, statuses {}, crashes {}, warnings {}, categories {}",
            insts.len(),
            insts.join(" "),
            servers.len(),
            servers.join(" "),
            clip_bytes / 1048576,
            self.updates.len(),
            self.breaks.len(),
            self.reverts.len(),
            self.pack_pages.len(),
            self.pack_updates.len(),
            self.panel_servers.len(),
            self.site_servers.len(),
            self.statuses.len(),
            self.crashes.len(),
            self.warnings.len(),
            self.cats.as_ref().map_or(0, |c| c.len()),
        )
    }

    pub fn instances(&self) -> &[Instance] {
        &self.instances
    }

    pub fn instance(&self, root: &Path) -> Option<&Instance> {
        self.instances.iter().chain(&self.server_insts).find(|i| i.root == root)
    }

    /// [`Store::instance`] as a copy to keep, made once per change of the
    /// instances (`inst_rev`) and shared after that: a view that redraws
    /// often (the mod peek) or a task gets it without copying a big pack's
    /// every entry each time.
    pub fn instance_shared(&self, root: &Path) -> Option<Arc<Instance>> {
        let mut shared = self.shared.borrow_mut();
        if shared.0 != self.inst_rev {
            *shared = (self.inst_rev, HashMap::new());
        }
        if let Some(i) = shared.1.get(root) {
            return Some(i.clone());
        }
        let i = Arc::new(self.instance(root)?.clone());
        shared.1.insert(root.to_path_buf(), i.clone());
        Some(i)
    }

    /// Moves whenever an instance changes (see `inst_rev`): a view can keep
    /// what it worked out from one until then.
    pub fn inst_rev(&self) -> u64 {
        self.inst_rev
    }

    /// [`Store::instance`], to change (a Library instance or a server's
    /// list).
    pub(super) fn inst_mut(&mut self, root: &Path) -> Option<&mut Instance> {
        self.inst_rev += 1;
        self.instances.iter_mut().chain(&mut self.server_insts).find(|i| i.root == root)
    }

    /// A project's categories, once known.
    pub fn categories(&self, a: &instances::Addon) -> &[String] {
        hopper::modmeta::key(a)
            .and_then(|k| self.cats.as_ref()?.get(&k))
            .map_or(&[], Vec::as_slice)
    }

    /// Looks up the categories of these addons that aren't known yet.
    pub fn want_categories<'a>(&mut self, addons: impl IntoIterator<Item = &'a instances::Addon>) {
        let known = self.cats.get_or_insert_with(hopper::modmeta::load);
        let mut keys: Vec<String> = addons
            .into_iter()
            .filter_map(hopper::modmeta::key)
            .filter(|k| !known.contains_key(k) && !self.cats_pending.contains(k))
            .collect();
        keys.sort_unstable();
        keys.dedup();
        if keys.is_empty() {
            return;
        }
        self.cats_pending.extend(keys.iter().cloned());
        self.spawn(move || {
            let found = hopper::modmeta::fetch(&keys);
            hopper::modmeta::save(&found);
            Msg::Categories(found)
        });
    }

    /// Puts an instance in a group (or takes it out with `None`).
    pub fn set_group(&mut self, root: &Path, group: Option<String>, cx: &mut Context<Self>) {
        let key = root.to_string_lossy().into_owned();
        self.update_settings(
            |st| {
                match group {
                    Some(g) => st.groups.insert(key, g),
                    None => st.groups.remove(&key),
                };
            },
            cx,
        );
    }

    /// Group names in use, sorted.
    pub fn groups(&self) -> Vec<String> {
        let mut g: Vec<String> = self.settings.groups.values().cloned().collect();
        g.sort_by_key(|n| n.to_lowercase());
        g.dedup();
        g
    }

    /// Copies an image into the instance and uses it as the icon.
    pub fn set_icon(&mut self, root: &Path, pick: &Path) -> Result<(), String> {
        let ext = pick
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or("png".into());
        // A new name each time, so cached images show the new picture.
        let stamp = hopper::time::now_iso().replace([':', '.', '-'], "");
        let dest = root.join(format!("hopper-icon-{stamp}.{ext}"));
        std::fs::copy(pick, &dest).map_err(|e| format!("{e:#}"))?;
        for old in std::fs::read_dir(root).into_iter().flatten().flatten() {
            let n = old.file_name().to_string_lossy().into_owned();
            if n.starts_with("hopper-icon") && old.path() != dest {
                let _ = std::fs::remove_file(old.path());
            }
        }
        let inst = self.inst_mut(root).ok_or("That instance is gone.")?;
        let url = dest.to_string_lossy().into_owned();
        inst.icon = Some(url.clone());
        inst.save().map_err(|e| format!("{e:#}"))?;
        self.images.remove(&url);
        self.want_image(&url);
        Ok(())
    }

    /// Whether the player closed this notice (`hopper::settings::notice_key`).
    pub fn notice_hidden(&self, key: &str) -> bool {
        self.settings.notice_hidden(key)
    }

    /// Closes a notice for good, until what it says changes.
    pub fn hide_notice(&mut self, key: &str, cx: &mut Context<Self>) {
        self.update_settings(|st| st.hide_notice(key), cx);
    }

    /// Opens a closed notice again.
    pub fn show_notice(&mut self, key: &str, cx: &mut Context<Self>) {
        self.update_settings(|st| st.show_notice(key), cx);
    }
}
