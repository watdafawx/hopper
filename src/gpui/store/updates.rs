//! Mod updates: checks, the update queue, locks, betas and reverts.

use super::{Msg, Store, Updates, UPDATES_MAX_AGE, fresh, server_mods, server_offer};
use gpui_kit::*;
use hopper::install::{self, Update};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// An update job's work: the batch it's on and what was queued after.
#[derive(Default)]
pub(super) struct UpdateQueue {
    active: Vec<u64>,
    waiting: Vec<Update>,
    /// How far each active download is, 0..=1.
    progress: HashMap<u64, f32>,
    /// The projects asked for "Update for me only": marked "Only on this PC"
    /// as their batch starts.
    for_me: HashSet<u64>,
    /// An update job runs or waits its turn, and takes what's queued. Off
    /// while only a pack file is tracked here ([`Store::track_pack_update`]).
    job: bool,
}

impl UpdateQueue {
    /// Queues `updates`. True when no job is there to take them: the caller
    /// starts one.
    fn add(&mut self, updates: Vec<Update>, only_here: bool) -> bool {
        let start = !self.job;
        for u in updates {
            if start || !self.has(u.project_id) {
                if only_here {
                    self.for_me.insert(u.project_id);
                }
                self.waiting.push(u);
            }
        }
        self.job = true;
        start
    }

    fn has(&self, project_id: u64) -> bool {
        self.active.contains(&project_id) || self.waiting.iter().any(|u| u.project_id == project_id)
    }

    /// `Some(true)` while this project downloads, `Some(false)` while it
    /// waits its turn, `None` when the queue doesn't hold it (not queued, or
    /// already in place).
    fn state(&self, project_id: u64) -> Option<bool> {
        if self.active.contains(&project_id) {
            Some(true)
        } else {
            self.waiting.iter().any(|u| u.project_id == project_id).then_some(false)
        }
    }

    /// This project's file is in place: it leaves the queue on its own, not
    /// with the batch it came in.
    fn finish(&mut self, project_id: u64) {
        self.active.retain(|p| *p != project_id);
        self.progress.remove(&project_id);
    }
}

/// Drops an update job's queue if the job stops early (error, cancel, bug),
/// so later updates start a new job instead of waiting on a gone one. Made
/// before the job is spawned: one cancelled while it waits its turn never
/// runs its work.
struct ClearQueue {
    queue: Arc<Mutex<HashMap<PathBuf, UpdateQueue>>>,
    root: Option<PathBuf>,
    /// The job had its turn.
    started: bool,
}

impl Drop for ClearQueue {
    fn drop(&mut self) {
        let Some(r) = self.root.take() else { return };
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        if !self.started
            && let Some(e) = q.get_mut(&r)
            && !e.active.is_empty()
        {
            // What downloads now is the task's it waited for: that stays.
            e.waiting.clear();
            e.for_me.clear();
            e.job = false;
            return;
        }
        q.remove(&r);
    }
}

/// Made-up pack and mod updates for a test build (`HOPPER_TEST_WINDOW=1`
/// plus `HOPPER_TEST_SEED=<json file>`), so layouts with updates can be
/// checked on a machine without a CurseForge key. Ignored otherwise. The
/// file: `{"packs": {"<instance folder or project id>": File}, "mods": {"<instance folder>": [Update]}}`.
#[derive(Default)]
pub(super) struct TestSeed {
    pub(super) packs: HashMap<String, hopper::cf::File>,
    pub(super) mods: HashMap<String, Vec<Update>>,
}

pub(super) fn test_seed() -> Option<TestSeed> {
    if !crate::test_window() {
        return None;
    }
    let path = std::env::var_os("HOPPER_TEST_SEED")?;
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let mut seed = TestSeed::default();
    for (k, f) in v.get("packs").and_then(|p| p.as_object()).into_iter().flatten() {
        seed.packs.insert(k.clone(), serde_json::from_value(f.clone()).ok()?);
    }
    for (k, l) in v.get("mods").and_then(|p| p.as_object()).into_iter().flatten() {
        seed.mods.insert(k.clone(), serde_json::from_value(l.clone()).ok()?);
    }
    Some(seed)
}

impl Store {
    /// Checks mod updates again for every instance whose list is older than
    /// [`UPDATES_MAX_AGE`], so counts and buttons catch files released
    /// while Hopper stays open.
    pub(super) fn update_watch(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(60)).await;
                let ok = this.update(cx, |s, cx| {
                    let stale: Vec<PathBuf> = s
                        .updates
                        .keys()
                        .filter(|r| s.updates_stale(r) && !s.is_busy(r))
                        .cloned()
                        .collect();
                    for r in &stale {
                        s.check_updates(r, false);
                    }
                    if !stale.is_empty() {
                        cx.notify();
                    }
                });
                if ok.is_err() {
                    return;
                }
            }
        })
    }

    /// What each listed update would stop loading, read from the other mods'
    /// own requirements in the background. It depends on every mod that's on
    /// now, not just on the update list, so it runs again whenever the files
    /// change (see `put_instance`): a mod updated meanwhile may ask for the
    /// new version, and "breaks X" would be stale. A Hopper Server works this
    /// out itself.
    pub(super) fn refresh_breaks(&mut self, root: &Path) {
        if server_mods::remote(root).is_some() {
            return;
        }
        let (Some(inst), Some(list)) = (self.instance(root), self.updates.get(root).and_then(|u| u.ready())) else {
            return;
        };
        let (dir, r2) = (inst.mods_dir(), root.to_path_buf());
        let list: Vec<(u64, String, String, String)> = list
            .iter()
            .map(|u| {
                let (from, to) = u.versions();
                (u.project_id, u.from.clone(), from, to)
            })
            .collect();
        let run = self.breaks_gen.entry(r2.clone()).or_default();
        *run += 1;
        let run = *run;
        self.spawn(move || {
            let map = list
                .into_iter()
                .filter_map(|(pid, file, from, to)| {
                    let b = hopper::deps::broken_by(&dir, &file, &from, &to);
                    (!b.is_empty()).then_some((pid, b))
                })
                .collect();
            Msg::Breaks(r2, run, map)
        });
    }

    pub fn updates(&self, root: &Path) -> Option<&Updates> {
        self.updates.get(root)
    }

    /// No update check yet this run, or the last one is older than
    /// [`UPDATES_MAX_AGE`] (mods get new files during the day). A list
    /// saved by the last run doesn't count.
    pub fn updates_stale(&self, root: &Path) -> bool {
        self.updates_at.get(root).is_none_or(|t| t.elapsed() > UPDATES_MAX_AGE)
    }

    /// Saves an instance's update list for the next start.
    /// Takes installed projects off the instance's update offers (the
    /// list, and the pack's own mods' list).
    pub(super) fn drop_offers(&mut self, root: &Path, done: &[u64]) {
        if let Some(u) = self.updates.get_mut(root) {
            u.drop_projects(done);
        }
        if let Some((p, _)) = self.pack_offers.get_mut(root) {
            p.retain(|u| !done.contains(&u.project_id));
        }
    }

    pub(super) fn save_updates(&self, root: &Path) {
        let list = self.updates.get(root).and_then(|u| u.ready()).map(Vec::as_slice);
        if let Some(l) = list {
            hopper::update_list::save(root, Some(l));
        }
    }

    /// Looks for newer files of everything in the instance when the last
    /// look is stale (again anyway, with `force`).
    pub fn check_updates(&mut self, root: &Path, force: bool) {
        // A Hopper Server looks with its own key.
        if let Some(r) = server_mods::remote(root) {
            if force || self.updates_stale(root) {
                self.check_remote_updates(root, r, force);
            }
            return;
        }
        // A test build's made-up updates, keyed by the instance folder's name.
        if let Some(list) = test_seed().and_then(|mut s| s.mods.remove(&*root.file_name().unwrap_or_default().to_string_lossy())) {
            self.updates_at.insert(root.to_path_buf(), Instant::now());
            self.updates.entry(root.to_path_buf()).or_default().begin();
            let root = root.to_path_buf();
            self.spawn(move || Msg::Updates { result: Ok(list), root, prev: Vec::new() });
            return;
        }
        // Without a CurseForge key the rest (Modrinth, GitHub, links) is checked.
        if !force && !self.updates_stale(root) {
            return;
        }
        let Some(inst) = self.instance(root).cloned() else {
            return;
        };
        self.updates_at.insert(root.to_path_buf(), Instant::now());
        // The last list stays up while the new one loads, so the update
        // buttons and version chips don't blink out.
        let state = self.updates.entry(root.to_path_buf()).or_default();
        let prev = state.ready().cloned().unwrap_or_default();
        state.begin();
        let root = root.to_path_buf();
        // One batched file lookup beside the update check; a failure shows
        // no warnings rather than an error.
        let (inst2, root2) = (inst.clone(), root.clone());
        self.spawn(move || match install::archived_projects(&inst2) {
            Ok(set) => Msg::Archived(root2, set),
            Err(e) => {
                log::warn!("archived files of {}: {e:#}", inst2.name);
                Msg::Archived(root2, Default::default())
            }
        });
        // A pack's own jar that CurseForge matched to a stranger's re-upload
        // of another mod gets its real name and page (once per pack file).
        // Not without a key: CurseForge's own page for it couldn't be found.
        if inst.pack.is_some() && hopper::cf::api_key().is_some() {
            let root3 = root.clone();
            self.spawn(move || match hopper::modpack::recheck_override_matches(&root3) {
                Ok(true) => Msg::InstanceChanged(root3),
                Ok(false) => Msg::Nothing,
                Err(e) => {
                    log::warn!("pack jar names in {}: {e:#}", root3.display());
                    Msg::Nothing
                }
            });
        }
        // A jar the pack ships itself that an older Hopper left with no name
        // gets looked up by fingerprint (once per pack file each run).
        let bare = hopper::modpack::unnamed_override_jars_once(&inst);
        if !bare.is_empty() {
            let mut inst4 = inst.clone();
            self.spawn_instance_job(&root, "Looking up the mods the pack ships itself".to_string(), move |job| {
                fresh(&mut inst4);
                install::identify_jars(&mut inst4, &bare, job)?;
                Ok(Msg::InstanceChanged(inst4.root.clone()))
            });
        }
        // A look the player asked for (or that follows a change they made)
        // asks GitHub again; the automatic ones may use a recent answer.
        let check = if force { hopper::sources::Check::Manual } else { hopper::sources::Check::Auto };
        self.spawn(move || Msg::Updates {
            // The player reads a plain sentence; the raw error is in the log.
            result: install::check_updates(&inst, check).map_err(|e| {
                let raw = format!("{e:#}");
                log::warn!("update check: {raw}");
                hopper::plain_error::plain(raw)
            }),
            root,
            prev,
        });
    }

    /// A newer file seen in the project's file list that the update list
    /// missed: CurseForge often answers the check from a stale cached copy
    /// of the project that lacks a fresh file. Joins the list so the mod
    /// shows as an update, and later checks keep it until it's installed.
    pub fn note_update(&mut self, root: &Path, files: &[hopper::cf::File], project_id: u64) -> bool {
        let Some(inst) = self.instance(root).cloned() else { return false };
        let Some(list) = self.updates.get_mut(root).and_then(|u| u.list.as_mut()) else {
            return false;
        };
        let listed = list.iter().find(|u| u.project_id == project_id).map(|u| &u.file);
        // A Hopper Server's pack mods are offered apart (`pack_offers`) and
        // asked about first: listed here, the panel would skip them.
        if listed.is_none() && server_mods::remote(root).is_some() && inst.addons.iter().any(|a| a.project_id == project_id && a.from_pack) {
            return false;
        }
        let Some(new) = hopper::update_list::missed_offer(&inst, project_id, files, listed) else {
            return false;
        };
        list.retain(|u| u.project_id != project_id);
        list.push(new);
        true
    }

    pub fn run_updates(&self, root: &Path, updates: Vec<Update>) {
        self.run_updates_with(root, updates, false);
    }

    /// [`Self::run_updates`]; with `only_here` ("Update for me only" in a
    /// pack kept the same as friends) these mods are marked "Only on this
    /// PC" before their new file lands, so friends keep the version they
    /// have. Only where the pack is kept the same ([`Store::synced_with`]);
    /// anywhere else the plain update runs.
    pub fn run_updates_with(&self, root: &Path, updates: Vec<Update>, only_here: bool) {
        let only_here = only_here && self.synced_with(root).is_some();
        // A locked mod stays on its version, whichever button asked.
        let Some(inst) = self.instance(root) else { return };
        let updates: Vec<Update> = updates
            .into_iter()
            .filter(|u| !inst.addons.iter().any(|a| a.project_id == u.project_id && a.locked))
            .collect();
        if updates.is_empty() {
            return;
        }
        // Name what is actually changing: a pack update is not a mod update.
        let what = hopper::update_list::kinds_label(&inst.addons, &updates).unwrap_or_else(|| "content".to_string());
        if server_mods::remote(root).is_some() {
            self.run_remote_updates(root, updates);
            return;
        }
        let mut inst = inst.clone();
        let queue = self.update_queue.clone();
        // An update job is already on this instance: it takes these next.
        if !queue.lock().unwrap_or_else(|e| e.into_inner()).entry(root.to_path_buf()).or_default().add(updates, only_here) {
            return;
        }
        let clear = ClearQueue { queue: queue.clone(), root: Some(root.to_path_buf()), started: false };
        let recent = self.recent_updates.clone();
        let extras = self.update_extras.clone();
        let wake = self.wake.clone();
        let tx = self.tx.clone();
        let title = if only_here {
            format!("Updating {what} in {}, only on this PC", inst.name)
        } else {
            format!("Updating {what} in {}", inst.name)
        };
        // The other offers, for a mod that has to move with one of these.
        let spare: Vec<Update> = self
            .updates(root)
            .and_then(|u| u.ready())
            .map(|list| list.iter().filter(|u| !inst.addons.iter().any(|a| a.project_id == u.project_id && a.locked)).cloned().collect())
            .unwrap_or_default();
        self.spawn_instance_job(&inst.root.clone(), title, move |job| {
            let mut clear = clear;
            clear.started = true;
            fresh(&mut inst);
            let jars_before = server_offer::jars_at(&inst.root);
            // No snapshot first: backups are the player's to make. The
            // old jars still go to .hopper-backups, so Undo works.
            // One History row for the whole run, however many it updates.
            let _one = hopper::actor::batch(&inst.root, hopper::actor::Who::you());
            // Only mods whose new file is in place leave the update list. A
            // website-only file is still on its way (the download window gets
            // it) and a failed one never came, so those rows stay.
            let done: Arc<Mutex<Vec<u64>>> = Default::default();
            let mut pages: Vec<String> = Vec::new();
            let mods = inst.mods_dir();
            // Version needs before and after: warn about what the
            // update broke, not what the pack already had. Reading every
            // jar is slow on a big pack, so neither scan holds the
            // instance: "before" runs beside the downloads, "after" once
            // the job has let go.
            fn key(m: &hopper::deps::Missing) -> String {
                format!("{}|{}|{}", m.file_name, m.needs, m.versions)
            }
            let before = {
                let mods = mods.clone();
                std::thread::spawn(move || hopper::deps::missing(&mods).iter().map(key).collect::<std::collections::HashSet<String>>())
            };
            // Batch after batch until nothing more was queued meanwhile.
            loop {
                let (batch, for_me) = {
                    let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
                    let e = q.entry(inst.root.clone()).or_default();
                    if e.waiting.is_empty() {
                        q.remove(&inst.root);
                        clear.root = None;
                        break;
                    }
                    e.active = e.waiting.iter().map(|u| u.project_id).collect();
                    (std::mem::take(&mut e.waiting), std::mem::take(&mut e.for_me))
                };
                job.detail(format!("Downloading {} file{}", batch.len(), if batch.len() == 1 { "" } else { "s" }));
                // Each mod's progress for its Update button, and the
                // finished ones for the table to show as Updated.
                let by_id: HashMap<u64, Update> = spare.iter().chain(&batch).map(|u| (u.project_id, u.clone())).collect();
                let (q2, r2, root2, wake2, done2) = (queue.clone(), recent.clone(), inst.root.clone(), wake.clone(), done.clone());
                let (tx2, first) = (tx.clone(), done.lock().unwrap_or_else(|e| e.into_inner()).len());
                let on = move |pid: u64, p: Option<f32>| match p {
                    Some(f) => {
                        if let Some(e) = q2.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&root2) {
                            e.progress.insert(pid, f);
                        }
                    }
                    None => {
                        done2.lock().unwrap_or_else(|e| e.into_inner()).push(pid);
                        // This one is done now, whatever the rest of the
                        // queue still does: its button stops saying Updating
                        // and its offer leaves the list right away.
                        if let Some(e) = q2.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&root2) {
                            e.finish(pid);
                        }
                        let _ = tx2.send(Msg::UpdateDone(root2.clone(), pid));
                        if let Some(u) = by_id.get(&pid) {
                            let mut r = r2.lock().unwrap_or_else(|e| e.into_inner());
                            let list = r.entry(root2.clone()).or_default();
                            list.retain(|x| x.project_id != pid);
                            list.push(u.clone());
                        }
                        wake2();
                    }
                };
                let offer = |pid: u64| spare.iter().find(|u| u.project_id == pid).cloned();
                let applied = install::apply_updates_marking(&mut inst, &batch, &for_me, &offer, job, &on).map_err(install::explain_locked)?;
                pages.extend(applied.pages);
                // For the toast: what came along, and what's short.
                {
                    let mut all = extras.lock().unwrap_or_else(|e| e.into_inner());
                    let x = all.entry(inst.root.clone()).or_default();
                    x.0.extend(applied.added);
                    x.1.extend(applied.needs);
                }
                // The batch is saved: show its files now (new version,
                // website-only pages), not when the last queued one ends.
                let ids: Vec<u64> = done.lock().unwrap_or_else(|e| e.into_inner())[first..].to_vec();
                let _ = tx.send(Msg::Updated(inst.root.clone(), ids, std::mem::take(&mut pages), None));
            }
            let done = std::mem::take(&mut *done.lock().unwrap_or_else(|e| e.into_inner()));
            // One file: its name, so a pack with a second copy elsewhere
            // (Paxi's, updated by its own task) says which one this was.
            let one = (done.len() == 1)
                .then(|| inst.addons.iter().find(|a| a.project_id == done[0]).map(|a| a.file_name.clone()))
                .flatten();
            job.detail(match one {
                Some(f) => format!("Updated to {}", f.trim_end_matches(".disabled")),
                None if done.is_empty() => "Nothing was updated".to_string(),
                None => format!("Updated {} file{}", done.len(), if done.len() == 1 { "" } else { "s" }),
            });
            // Notes on a finished job still show in the task list.
            let job = job.clone();
            std::thread::spawn(move || {
                let before = before.join().unwrap_or_default();
                for m in hopper::deps::missing(&mods) {
                    if before.contains(&key(&m)) {
                        continue;
                    }
                    let warn = match &m.wrong_version {
                        Some((jar, have)) => format!(
                            "{} needs {} {} but {jar} is {have}. Update {} too, or the game may stop at loading.",
                            m.mod_name, m.needs, m.versions, m.needs
                        ),
                        None => format!("{} now needs {} {}, which isn't installed.", m.mod_name, m.needs, m.versions),
                    };
                    job.note(warn);
                }
            });
            Ok(Msg::Added(Box::new(Msg::Updated(inst.root.clone(), done, pages, None)), jars_before))
        });
    }

    /// Whether an update job on this instance takes more updates.
    pub fn queues_updates(&self, root: &Path) -> bool {
        self.update_queue.lock().unwrap_or_else(|e| e.into_inner()).contains_key(root)
    }

    /// `Some(true)` while this project's update downloads, `Some(false)`
    /// while it waits its turn.
    pub fn update_state(&self, root: &Path, project_id: u64) -> Option<bool> {
        let q = self.update_queue.lock().unwrap_or_else(|e| e.into_inner());
        q.get(root)?.state(project_id)
    }

    /// What the Update buttons of `root` show, short of how far each
    /// download got: which run, wait, are downloaded or just finished, and
    /// the download window's steps. A page draws again when this changes;
    /// the layer over it follows the downloads in between
    /// (`logos::progress_fill`).
    pub fn update_shape(&self, root: &Path) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        if let Some(q) = self.update_queue.lock().unwrap_or_else(|e| e.into_inner()).get(root) {
            for p in &q.active {
                // Not known yet, under way, or downloaded ("Installing").
                (p, q.progress.get(p).map(|f| *f >= 1.0)).hash(&mut h);
            }
            for u in &q.waiting {
                u.project_id.hash(&mut h);
            }
        }
        for u in self.recent_updates.lock().unwrap_or_else(|e| e.into_inner()).get(root).into_iter().flatten() {
            u.project_id.hash(&mut h);
        }
        for f in self.fetching.lock().unwrap_or_else(|e| e.into_inner()).iter().filter(|f| f.root == root) {
            let step = f.shown_step();
            (f.project_id, f.by, std::mem::discriminant(&step), step.progress(f.size).is_some()).hash(&mut h);
        }
        h.finish()
    }

    /// How far this project's update download is (0..=1), while it runs.
    pub fn update_progress(&self, root: &Path, project_id: u64) -> Option<f32> {
        let q = self.update_queue.lock().unwrap_or_else(|e| e.into_inner());
        q.get(root)?.progress.get(&project_id).copied()
    }

    /// Tracks an in-place pack update (Paxi / loose folder) in `update_queue`
    /// so its row Update button shows live progress just like Mods. Returns a
    /// handle that clears the entry when dropped.
    pub fn track_pack_update(&self, root: PathBuf, project_id: u64) -> impl Drop + Send + 'static {
        struct Guard {
            queue: Arc<Mutex<HashMap<PathBuf, UpdateQueue>>>,
            root: PathBuf,
            pid: u64,
        }
        impl Drop for Guard {
            fn drop(&mut self) {
                let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(e) = q.get_mut(&self.root) {
                    e.active.retain(|p| *p != self.pid);
                    e.progress.remove(&self.pid);
                    if e.active.is_empty() && e.waiting.is_empty() {
                        q.remove(&self.root);
                    }
                }
            }
        }
        if project_id != 0 {
            let mut q = self.update_queue.lock().unwrap_or_else(|e| e.into_inner());
            let e = q.entry(root.clone()).or_default();
            if !e.active.contains(&project_id) {
                e.active.push(project_id);
            }
            e.progress.insert(project_id, 0.0);
        }
        Guard { queue: self.update_queue.clone(), root, pid: project_id }
    }

    /// The mods installed for this instance's updates, and what its held ones
    /// are short of.
    pub fn update_extras(&self, root: &Path) -> (Vec<install::Added>, Vec<install::Need>) {
        self.update_extras.lock().unwrap_or_else(|e| e.into_inner()).get(root).cloned().unwrap_or_default()
    }

    /// Forgets what earlier updates of these mods brought or lacked.
    pub fn forget_update_extras(&self, root: &Path, asked: &std::collections::HashSet<u64>) {
        if let Some(x) = self.update_extras.lock().unwrap_or_else(|e| e.into_inner()).get_mut(root) {
            x.0.retain(|a| !a.needed_by.iter().any(|p| asked.contains(p)));
            x.1.retain(|n| !asked.contains(&n.for_project));
        }
    }

    /// Mods an update job finished on this instance, not yet let go.
    pub fn recent_updates(&self, root: &Path) -> Vec<Update> {
        let r = self.recent_updates.lock().unwrap_or_else(|e| e.into_inner());
        r.get(root).cloned().unwrap_or_default()
    }

    /// Lets go of finished updates the table no longer shows as Updated.
    pub fn forget_updates(&self, root: &Path, ids: &std::collections::HashSet<u64>) {
        let mut r = self.recent_updates.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(list) = r.get_mut(root) {
            list.retain(|u| !ids.contains(&u.project_id));
            if list.is_empty() {
                r.remove(root);
            }
        }
    }

    /// The author archived the file of `project` installed here (set by the
    /// last update check; false until it has run).
    pub fn archived(&self, root: &Path) -> Option<&std::collections::HashSet<u64>> {
        self.archived.get(root)
    }

    /// Newer files of mods the server's pack ships, still waiting: each
    /// one's old jar is still the one installed, and not locked (updates
    /// ignored). Empty off a Hopper Server.
    pub fn pack_offers(&self, root: &Path) -> Vec<&Update> {
        let Some((list, _)) = self.pack_offers.get(root) else { return Vec::new() };
        let Some(inst) = self.instance(root) else { return Vec::new() };
        let base = |f: &str| f.trim_end_matches(".disabled").to_lowercase();
        list.iter()
            .filter(|u| inst.addons.iter().any(|a| a.project_id == u.project_id && !a.locked && base(&a.file_name) == base(&u.from)))
            .collect()
    }

    /// The server's pack has a newer version than the server runs: its
    /// version ("8.6"), as the panel's pack check found it.
    pub fn pack_newer(&self, root: &Path) -> Option<&str> {
        self.pack_offers.get(root)?.1.as_deref()
    }

    /// Looks up newer betas beside the update check's answer. A failure
    /// shows none rather than an error.
    pub(super) fn refresh_betas(&mut self, root: &Path) {
        if server_mods::remote(root).is_some() {
            return;
        }
        let (Some(inst), Some(offers)) = (self.instance(root).cloned(), self.updates.get(root).and_then(|u| u.ready()).cloned()) else {
            return;
        };
        let root = root.to_path_buf();
        self.spawn(move || match install::check_betas(&inst, &offers) {
            Ok(list) => Msg::Betas(root, list),
            Err(e) => {
                log::warn!("beta check for {}: {e:#}", inst.name);
                Msg::Nothing
            }
        });
    }

    pub fn has_betas(&self, root: &Path) -> bool {
        self.betas.get(root).is_some_and(|b| !b.is_empty())
    }

    /// A newer beta of the mod in `file`, while that is still its file.
    pub fn beta(&self, root: &Path, project: u64, file: &str) -> Option<&Update> {
        self.betas.get(root)?.iter().find(|u| u.project_id == project && u.from.eq_ignore_ascii_case(file.trim_end_matches(".disabled")))
    }

    /// The mods `project`'s offered update would stop loading: (mod, the
    /// version range it needs). Empty when none, or not checked yet.
    pub fn update_breaks(&self, root: &Path, project: u64) -> &[(String, String)] {
        self.breaks.get(root).and_then(|m| m.get(&project)).map_or(&[], Vec::as_slice)
    }

    /// Locks one update's file out (`Some(file name)`) or lifts it (`None`):
    /// the update stays listed but is only installed on purpose.
    pub fn set_version_lock(&mut self, root: &Path, file: &str, version: Option<String>) -> Result<(), String> {
        if server_mods::remote(root).is_some() {
            self.remote_version_lock(root, file, version);
            return Ok(());
        }
        let inst = self.inst_mut(root).ok_or("That instance is gone.")?;
        let a = inst.addons.iter_mut().find(|a| a.file_name == file).ok_or("That mod is gone.")?;
        a.locked_version = version.unwrap_or_default();
        inst.save().map_err(|e| format!("{e:#}"))
    }

    /// Keeps files out of (or back in) update offers.
    pub fn set_locked_many(
        &mut self,
        root: &Path,
        files: &[String],
        locked: bool,
    ) -> Result<(), String> {
        if server_mods::remote(root).is_some() {
            self.remote_set_locked(root, files, locked);
            return Ok(());
        }
        let inst = self.inst_mut(root).ok_or("That instance is gone.")?;
        let mut ids = Vec::new();
        for a in inst.addons.iter_mut().filter(|a| files.contains(&a.file_name)) {
            a.locked = locked;
            ids.push(a.project_id);
        }
        inst.save().map_err(|e| format!("{e:#}"))?;
        // Locking only takes them off the list; unlocking may add offers back.
        if locked {
            self.drop_updates(root, &ids);
        } else {
            self.check_updates(root, true);
        }
        Ok(())
    }

    /// Takes projects off an instance's list of available updates, keeping
    /// the rest (instead of checking every mod again).
    pub(super) fn drop_updates(&mut self, root: &Path, ids: &[u64]) {
        if self.updates.get_mut(root).is_some_and(|u| u.drop_projects(ids)) {
            self.save_updates(root);
        }
    }

    /// What `project`'s newer versions need, when Hopper reverted it for
    /// that and the needed mod (or the loader) hasn't changed since.
    pub fn update_needs(&self, root: &Path, project: u64, offered: &str) -> Option<&str> {
        let key = root.to_string_lossy();
        let h = self
            .settings
            .update_holds
            .iter()
            .find(|h| h.project_id == project && project != 0 && h.instance == key)?;
        let inst = self.instance(root)?;
        let still = inst.loader == h.have
            || inst.mods_dir().join(&h.have).is_file()
            || inst.addons.iter().any(|a| a.enabled && a.file_name.eq_ignore_ascii_case(&h.have));
        h.applies(offered, still).then_some(h.needs.as_str())
    }

    /// Marks a reverted mod's updates with what they need.
    pub fn hold_update(&mut self, hold: hopper::settings::UpdateHold, cx: &mut Context<Self>) {
        if hold.project_id != 0 {
            self.update_settings(|st| st.hold_update(hold), cx);
        }
    }

    /// "Revert X" for a jar in the mods folder under `root`, when an older
    /// version of it fixes a newer mod or loader it needs ([`Self::want_reverts`]).
    pub fn revert_offer(&self, root: &Path, file: &str) -> Option<crate::revert_ui::Offer> {
        self.reverts.get(root).and_then(|(_, m)| m.get(file)).cloned()
    }

    /// Works out the Revert offers for `root`'s mods folder in the
    /// background, unless they're up to date with its modified time.
    /// `online`: also offer mods Hopper would fetch an older file of.
    pub fn want_reverts(&mut self, root: &Path, loader: &str, game: &str, addons: &[hopper::instances::Addon], online: bool) {
        let mtime = crate::revert_ui::mods_mtime(root);
        if self.reverts_known(root, mtime) {
            return;
        }
        self.reverts_pending.insert(root.to_path_buf());
        let (root, loader, game, addons) = (root.to_path_buf(), loader.to_string(), game.to_string(), addons.to_vec());
        self.spawn(move || {
            let map = crate::revert_ui::offers(&root, &loader, &game, &addons, online);
            Msg::Reverts(root, (mtime, std::sync::Arc::new(map)))
        });
    }

    /// [`Store::want_reverts`] for an instance the store lists: its mods are
    /// copied only when a look is due (a screen asks every frame).
    pub fn want_reverts_of(&mut self, root: &Path, online: bool) {
        if self.reverts_known(root, crate::revert_ui::mods_mtime(root)) {
            return;
        }
        let Some(i) = self.instance(root) else { return };
        let (r, loader, game, addons) = (i.root.clone(), i.loader.clone(), i.game_version.clone(), i.addons.clone());
        self.want_reverts(&r, &loader, &game, &addons, online);
    }

    /// The roll-back offers are being found, or were for the mods folder as
    /// it is.
    fn reverts_known(&self, root: &Path, mtime: Option<std::time::SystemTime>) -> bool {
        self.reverts_pending.contains(root) || self.reverts.get(root).is_some_and(|(t, _)| *t == mtime)
    }
}

#[cfg(test)]
mod update_queue_tests {
    use super::{ClearQueue, UpdateQueue};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    fn update(project_id: u64) -> hopper::install::Update {
        hopper::install::Update { project_id, name: String::new(), from: String::new(), file: Default::default() }
    }

    /// Cancelled while it waited behind another job: nothing stays Queued,
    /// and the next Update click starts a job of its own.
    #[test]
    fn a_job_cancelled_before_its_turn_leaves_no_queue() {
        let root = PathBuf::from("C:/inst/a");
        let queue = Arc::new(std::sync::Mutex::new(std::collections::HashMap::<PathBuf, UpdateQueue>::new()));
        let add = |p: u64| queue.lock().unwrap().entry(root.clone()).or_default().add(vec![update(p)], true);
        let clear = |started| ClearQueue { queue: queue.clone(), root: Some(root.clone()), started };
        assert!(add(1), "the first one starts a job");
        let guard = clear(false);
        assert!(!add(2), "the next joins it");
        drop(guard);
        assert!(!queue.lock().unwrap().contains_key(Path::new("C:/inst/a")));
        assert!(add(2), "a new job, not a gone one's queue");
        // A job that had its turn clears what it was downloading too.
        queue.lock().unwrap().get_mut(&root).unwrap().active = vec![2];
        drop(clear(true));
        assert!(queue.lock().unwrap().is_empty());
    }

    /// A pack file updating in place takes no mods: a mod's update beside it
    /// gets its own job, and cancelling that leaves the pack file's row be.
    #[test]
    fn mods_queued_beside_a_pack_file_get_their_own_job() {
        let root = PathBuf::from("C:/inst/a");
        let queue = Arc::new(std::sync::Mutex::new(std::collections::HashMap::<PathBuf, UpdateQueue>::new()));
        queue.lock().unwrap().insert(root.clone(), UpdateQueue { active: vec![9], ..Default::default() });
        assert!(queue.lock().unwrap().get_mut(&root).unwrap().add(vec![update(1)], true));
        drop(ClearQueue { queue: queue.clone(), root: Some(root.clone()), started: false });
        let mut q = queue.lock().unwrap();
        let e = q.get_mut(&root).unwrap();
        assert_eq!((e.state(9), e.state(1)), (Some(true), None));
        assert!(e.for_me.is_empty());
        assert!(e.add(vec![update(1)], false), "and the next click starts one again");
    }

    fn queue(active: &[u64], waiting: &[u64]) -> UpdateQueue {
        let mut q = UpdateQueue { active: active.to_vec(), ..Default::default() };
        for &p in waiting {
            q.waiting.push(update(p));
        }
        q
    }

    /// The owner's case: four running, three queued behind them. When one
    /// of the four lands, only its row stops saying Updating; the others
    /// keep Updating (active) or Queued (waiting).
    #[test]
    fn a_finished_item_leaves_the_queue_on_its_own() {
        let mut q = queue(&[1, 2, 3, 4], &[5, 6, 7]);
        q.progress.insert(1, 1.0);
        q.progress.insert(2, 0.4);
        assert_eq!(q.state(1), Some(true));
        assert_eq!(q.state(5), Some(false));
        q.finish(1);
        assert_eq!(q.state(1), None);
        assert!(q.progress.get(&1).is_none());
        for p in [2, 3, 4] {
            assert_eq!(q.state(p), Some(true), "{p} still downloads");
        }
        assert_eq!(q.progress.get(&2), Some(&0.4));
        for p in [5, 6, 7] {
            assert_eq!(q.state(p), Some(false), "{p} still queued");
        }
        // The whole first batch lands; the second one waits, then is next.
        for p in [2, 3, 4] {
            q.finish(p);
        }
        assert!((1..=4).all(|p| q.state(p).is_none() && !q.has(p)));
        assert!((5..=7).all(|p| q.has(p)));
    }
}
