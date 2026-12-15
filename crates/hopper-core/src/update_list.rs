//! An instance's list of available mod updates, as the apps keep it.
//!
//! A check takes a few seconds. Blanking the list while it runs made every
//! Update button and version chip vanish and come back, which looks like a
//! mod went back a version. So the last finished check stays listed while a
//! new one runs (and after one fails) and is swapped out only when the new
//! answer arrives. Offers whose file changed on disk meanwhile (updated,
//! removed, locked) go at once, since they no longer apply. A mod switched
//! to another file that's still older than the offer (rolled back, say)
//! keeps its offer, now from the new file: the newest file didn't change.
//!
//! The last list is also saved, so a fresh start shows the last known
//! updates instead of none until the first check finishes.

use crate::cf;
use crate::file_age::Age;
use crate::install::Update;
use crate::instances::{Addon, Instance};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// The content kinds an instance lists in its own tab, in tab order: mods,
/// resource packs, shaders, data packs.
pub const KINDS: [u32; 4] = [
    crate::cf::CLASS_MODS,
    crate::cf::CLASS_RESOURCE_PACKS,
    crate::cf::CLASS_SHADERS,
    crate::cf::CLASS_DATAPACKS,
];

/// Whether an addon is listed in a kind's tab. Mods saved before Hopper
/// noted a class have none, and count as mods.
pub fn in_class(a: &Addon, class: u32) -> bool {
    a.class_id == class || (class == crate::cf::CLASS_MODS && a.class_id == 0)
}

/// The offers for one kind, one per project, and only for projects still
/// installed as that kind. A saved list can name a project that was removed
/// since; counting it would show an update nobody can find.
pub fn pending_in<'a>(addons: &'a [Addon], list: &'a [Update], class: u32) -> impl Iterator<Item = &'a Update> + 'a {
    let mut seen = HashSet::new();
    list.iter().filter(move |u| {
        addons.iter().any(|a| a.project_id == u.project_id && in_class(a, class)) && seen.insert(u.project_id)
    })
}

/// The offers a content tab shows, one per row the player sees: mods one per
/// project (an old copy folded into its row is not a second update), packs,
/// shaders and data packs one per file (each copy sits in its own row and
/// has its own version). Only offers for something still installed as that
/// kind are listed.
pub fn pending_rows<'a>(addons: &'a [Addon], list: &'a [Update], class: u32) -> impl Iterator<Item = &'a Update> + 'a {
    let by_file = class != crate::cf::CLASS_MODS;
    let mut seen = HashSet::new();
    list.iter().filter(move |u| {
        let key = crate::pack_where::row_key(&u.from);
        let installed = addons.iter().any(|a| {
            a.project_id == u.project_id && in_class(a, class) && (!by_file || crate::pack_where::row_key(&a.file_name) == key)
        });
        installed
            && if by_file {
                seen.insert(key)
            } else {
                seen.insert(u.project_id.to_string())
            }
    })
}

/// How many offers each kind has, in [`KINDS`] order, counted as the rows
/// the player sees (see [`pending_rows`]). The header, the tab counts and
/// Update all all count from this, so their numbers agree.
pub fn counts(addons: &[Addon], list: &[Update]) -> [usize; 4] {
    KINDS.map(|c| pending_rows(addons, list, c).count())
}

/// What a set of updates changes, in tab order, for a task title: "mods",
/// "resource packs", or "2 resource packs, 1 mod" when it is a mix. `None`
/// when no update names something installed (a loose file, say).
pub fn kinds_label(addons: &[Addon], updates: &[Update]) -> Option<String> {
    let mut counts = [0usize; 4];
    for (i, class) in KINDS.iter().enumerate() {
        // One per row, as the list counts it: a mod once however many of its
        // files are offered, a pack once per file name.
        let by_file = *class != crate::cf::CLASS_MODS;
        let mut seen = HashSet::new();
        counts[i] = updates
            .iter()
            .filter(|u| {
                let installed = addons.iter().any(|a| a.project_id == u.project_id && in_class(a, *class));
                installed
                    && if by_file {
                        seen.insert(crate::pack_where::row_key(&u.from))
                    } else {
                        seen.insert(u.project_id.to_string())
                    }
            })
            .count();
    }
    const MANY: [&str; 4] = ["mods", "resource packs", "shaders", "data packs"];
    const ONE: [&str; 4] = ["mod", "resource pack", "shader", "data pack"];
    let kinds: Vec<(usize, usize)> = counts.iter().copied().enumerate().filter(|(_, n)| *n > 0).collect();
    match kinds.as_slice() {
        [] => None,
        [(i, _)] => Some(MANY[*i].to_string()),
        many => Some(
            many.iter()
                .map(|(i, n)| format!("{n} {}", if *n == 1 { ONE[*i] } else { MANY[*i] }))
                .collect::<Vec<_>>()
                .join(", "),
        ),
    }
}

#[derive(Clone, Debug, Default)]
pub struct UpdateList {
    /// The last finished check's offers; `None` before any check finished
    /// (and no saved list was read).
    pub list: Option<Vec<Update>>,
    /// A check is running; `list` is the previous answer meanwhile.
    pub checking: bool,
    /// Why the last check failed (cleared when the next one starts).
    pub error: Option<String>,
    /// When the last check in this run finished (not saved), for "checked
    /// 3 min ago".
    pub checked: Option<std::time::Instant>,
}

impl UpdateList {
    /// A list read back from the last run, to show until a check finishes.
    pub fn saved(list: Vec<Update>) -> Self {
        Self { list: Some(list), ..Self::default() }
    }

    /// The offers to show: the last known ones, also while checking.
    pub fn ready(&self) -> Option<&Vec<Update>> {
        self.list.as_ref()
    }

    /// "checked 3 min ago" for the last finished check of this run.
    pub fn checked_ago(&self) -> Option<String> {
        Some(ago_text(self.checked?.elapsed().as_secs()))
    }

    /// A check starts: everything listed stays listed.
    pub fn begin(&mut self) {
        self.checking = true;
        self.error = None;
    }

    /// A check finished: its answer replaces the list in one go. A failed
    /// check keeps the old list and notes why.
    pub fn finish(&mut self, result: Result<Vec<Update>, String>) {
        self.checking = false;
        match result {
            Ok(u) => {
                self.list = Some(u);
                self.error = None;
                self.checked = Some(std::time::Instant::now());
            }
            Err(e) => self.error = Some(e),
        }
    }

    /// Drops offers that no longer apply to the files on disk: the mod is
    /// gone, updated to the offered file or past it, or locked. A mod moved
    /// to an older file keeps its offer, from that file. True when
    /// something changed.
    pub fn keep_current(&mut self, addons: &[Addon]) -> bool {
        let Some(list) = self.list.as_mut() else { return false };
        let mut changed = false;
        list.retain_mut(|u| {
            let before = u.from.clone();
            let keep = still_applies(u, addons);
            changed |= !keep || u.from != before;
            keep
        });
        changed
    }

    /// Takes projects off the list (installed, or locked by the user).
    pub fn drop_projects(&mut self, ids: &[u64]) -> bool {
        let Some(list) = self.list.as_mut() else { return false };
        let before = list.len();
        list.retain(|u| !ids.contains(&u.project_id));
        list.len() != before
    }
}

/// The offer still applies to what's installed now. When the mod went to
/// another file that's older than the offered one (a rollback or a switch
/// to some other old version), the offer moves to that file, so the
/// update stays listed without asking the sites again.
fn still_applies(u: &mut Update, addons: &[Addon]) -> bool {
    let Some(a) = addons.iter().find(|a| a.project_id == u.project_id && !a.locked) else { return false };
    if a.file_name == u.from {
        return true;
    }
    if a.file_name == u.file.file_name || !Age::of(&u.file).newer_than(&Age::of_addon(a)) {
        return false;
    }
    u.from = a.file_name.clone();
    true
}

/// The offer a mod's fresh file list adds to the update list: its newest
/// fitting file, when the last check missed the mod or `listed` an older one.
/// CurseForge often answers the check from a stale cached copy of the project
/// that lacks a fresh file. Locked mods get none, and neither do GitHub, Maven
/// and link mods: their own source picks ([`crate::install::offer_from_list`]).
pub fn missed_offer(inst: &Instance, project_id: u64, files: &[cf::File], listed: Option<&cf::File>) -> Option<Update> {
    let a = inst.addons.iter().find(|a| a.project_id == project_id && !a.locked)?;
    let file = crate::install::offer_from_list(inst, project_id, a.file_id, None, false, files)?;
    if listed.is_some_and(|l| !file.newer_than(l)) {
        return None;
    }
    Some(Update { project_id, name: a.name.clone(), from: a.file_name.clone(), file })
}

/// The installed file is older than an offered file (its id and release
/// date). Only CurseForge's file ids grow over time; other sources go by
/// release tag and date (see [`crate::file_age`]). Unknown counts as not
/// older, so the offer goes until the next check, as before.
pub fn older_than(a: &Addon, file_id: u64, file_date: &str) -> bool {
    let have = Age::of_addon(a);
    have.offer_like(file_id, file_date).newer_than(&have)
}

/// A mod went back to an older file that no offer covers (it was up to
/// date): it has an update now, which only a check can name. Mods that
/// kept an offer, or moved forward, need none.
pub fn rolled_back_unlisted(old: &[Addon], new: &[Addon], offers: Option<&[Update]>) -> bool {
    new.iter().filter(|a| a.project_id != 0 && !a.locked).any(|a| {
        let listed = offers.is_some_and(|l| l.iter().any(|u| u.project_id == a.project_id && u.from == a.file_name));
        !listed
            && old
                .iter()
                .any(|o| o.project_id == a.project_id && o.file_name != a.file_name && Age::of_addon(o).newer_than(&Age::of_addon(a)))
    })
}

// ---- saved lists -----------------------------------------------------------

fn saved_path() -> Option<PathBuf> {
    crate::paths::dirs().map(|d| d.cache_dir().join("mod-updates.json"))
}

fn read_all(path: &Path) -> HashMap<String, Vec<Update>> {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// The list saved for an instance by an earlier run, minus offers whose
/// file changed since.
pub fn load(root: &Path, addons: &[Addon]) -> Option<Vec<Update>> {
    let mut list = load_from(&saved_path()?, &root.to_string_lossy())?;
    list.retain_mut(|u| still_applies(u, addons));
    Some(list)
}

/// An instance's saved list, counting one still waiting to be written.
fn load_from(path: &Path, key: &str) -> Option<Vec<Update>> {
    // Nothing is half written while this is held.
    let _w = lock(&WRITING);
    if let Some(l) = lock(&QUEUED).lists.get(key) {
        return l.clone();
    }
    read_all(path).remove(key)
}

/// Saves an instance's list for the next run (`None` forgets it). The
/// file holds every instance's list, and an Update all saves once per
/// finished mod: reading and writing it each time stalled the window, so
/// a thread of its own writes it, and lists that come faster than the disk
/// are merged (the newest per instance wins). One lost on a sudden exit
/// only shows offers a check soon corrects.
pub fn save(root: &Path, list: Option<&[Update]>) {
    let Some(path) = saved_path() else { return };
    queue(path, root.to_string_lossy().into_owned(), list.map(<[Update]>::to_vec));
}

/// Lists waiting for the writer, by instance, and whether it runs.
#[derive(Default)]
struct Queued {
    lists: HashMap<String, Option<Vec<Update>>>,
    busy: bool,
}

static QUEUED: std::sync::LazyLock<Mutex<Queued>> = std::sync::LazyLock::new(Mutex::default);
/// Held while a batch is taken and written, so [`load_from`] never reads
/// the file between the two.
static WRITING: Mutex<()> = Mutex::new(());

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn queue(path: PathBuf, key: String, list: Option<Vec<Update>>) {
    let mut q = lock(&QUEUED);
    q.lists.insert(key, list);
    if q.busy {
        return;
    }
    q.busy = true;
    drop(q);
    let p = path.clone();
    if std::thread::Builder::new().name("update-list-save".into()).spawn(move || write_queued(&p)).is_err() {
        write_queued(&path);
    }
}

/// Writes batches until none waits.
fn write_queued(path: &Path) {
    loop {
        let _w = lock(&WRITING);
        let batch = {
            let mut q = lock(&QUEUED);
            if q.lists.is_empty() {
                q.busy = false;
                return;
            }
            std::mem::take(&mut q.lists)
        };
        write_lists(path, batch);
    }
}

fn write_lists(path: &Path, batch: HashMap<String, Option<Vec<Update>>>) {
    let mut all = read_all(path);
    let mut changed = false;
    for (key, list) in batch {
        changed |= match list {
            Some(l) if all.get(&key).is_some_and(|old| same(old, &l)) => false,
            Some(l) => {
                all.insert(key, l);
                true
            }
            None => all.remove(&key).is_some(),
        };
    }
    if !changed {
        return;
    }
    let Ok(bytes) = serde_json::to_vec(&all) else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = crate::instances::write_atomic(path, &bytes) {
        log::warn!("saving the mod update lists: {e:#}");
    }
}

/// A short "how long ago" for a number of seconds.
pub fn ago_text(secs: u64) -> String {
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86399 => format!("{} h ago", secs / 3600),
        _ => format!("{} d ago", secs / 86400),
    }
}

fn same(a: &[Update], b: &[Update]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| (x.project_id, x.file.id, &x.from) == (y.project_id, y.file.id, &y.from))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cf::File;

    fn addon(pid: u64, file: &str) -> Addon {
        Addon { project_id: pid, file_name: file.into(), ..Addon::default() }
    }

    /// A stale check offered 8.6 (or nothing) while the project's file list
    /// has 8.7.
    #[test]
    fn a_fresh_file_list_adds_the_offer_the_check_missed() {
        let mut a = addon(1, "mod-8.5.jar");
        a.file_id = 85;
        let mut inst = Instance { addons: vec![a], ..Instance::default() };
        let file = |id: u64| File { id, mod_id: 1, file_name: format!("mod-{}.{}.jar", id / 10, id % 10), release_type: 1, ..File::default() };
        let files = [file(86), file(87)];
        let found = |inst: &Instance, listed: Option<u64>| missed_offer(inst, 1, &files, listed.map(file).as_ref()).map(|u| (u.file.id, u.from));
        // Missed altogether, or listed an older file.
        assert_eq!(found(&inst, None), Some((87, "mod-8.5.jar".to_string())));
        assert_eq!(found(&inst, Some(86)).map(|f| f.0), Some(87));
        // Already listed, or the list is ahead of this file list.
        assert_eq!(found(&inst, Some(87)), None);
        assert_eq!(found(&inst, Some(88)), None);
        // A locked mod stays; a Modrinth one's offer is its own source's.
        inst.addons[0].locked = true;
        assert_eq!(found(&inst, None), None);
        inst.addons[0].locked = false;
        inst.addons[0].mr_version = "abc".into();
        assert_eq!(found(&inst, None), None);
    }

    #[test]
    fn ago_text_picks_a_unit() {
        assert_eq!(ago_text(5), "just now");
        assert_eq!(ago_text(125), "2 min ago");
        assert_eq!(ago_text(7300), "2 h ago");
        assert_eq!(ago_text(200000), "2 d ago");
    }

    #[test]
    fn counts_by_kind_skip_removed_and_doubles() {
        let mut rp = addon(2, "geo.zip");
        rp.class_id = crate::cf::CLASS_RESOURCE_PACKS;
        let mut sh = addon(3, "solas.zip");
        sh.class_id = crate::cf::CLASS_SHADERS;
        let mut m = addon(1, "a.jar");
        m.class_id = crate::cf::CLASS_MODS;
        // An old entry with no class is a mod.
        let old = addon(4, "b.jar");
        let addons = vec![m, rp, sh, old];
        let list = vec![
            offer(1, "a.jar", 10),
            offer(1, "a.jar", 11),
            offer(2, "geo.zip", 20),
            offer(3, "solas.zip", 30),
            offer(4, "b.jar", 40),
            // Removed from the instance since the list was saved.
            offer(9, "gone.jar", 90),
        ];
        assert_eq!(counts(&addons, &list), [2, 1, 1, 0]);
        let ids: Vec<u64> = pending_in(&addons, &list, crate::cf::CLASS_MODS).map(|u| u.project_id).collect();
        assert_eq!(ids, vec![1, 4]);
    }

    #[test]
    fn counts_follow_the_rows_not_the_projects() {
        // One resource pack in resourcepacks\ and again in Paxi, under
        // different names: the list has two offers, the tab shows two rows,
        // so both the header and Update all must say 2.
        let mut rp = addon(2, "geo.zip");
        rp.class_id = crate::cf::CLASS_RESOURCE_PACKS;
        let mut paxi = addon(2, "geo-copy.zip");
        paxi.class_id = crate::cf::CLASS_RESOURCE_PACKS;
        let addons = vec![rp, paxi];
        let list = vec![offer(2, "geo.zip", 20), offer(2, "geo-copy.zip", 21)];
        assert_eq!(counts(&addons, &list), [0, 2, 0, 0]);
        assert_eq!(pending_rows(&addons, &list, crate::cf::CLASS_RESOURCE_PACKS).count(), 2);
        // A second offer for the same file (a saved list, then a check) is
        // still one row.
        let twice = vec![offer(2, "geo.zip", 20), offer(2, "geo.zip", 22), offer(2, "geo-copy.zip", 21)];
        assert_eq!(counts(&addons, &twice), [0, 2, 0, 0]);
        // A copy that is gone is not counted.
        assert_eq!(counts(&addons[..1], &twice), [0, 1, 0, 0]);
        // A mod's old copy folded into its row is one mod, not two.
        let mut old = addon(1, "a-1.0.jar");
        old.class_id = crate::cf::CLASS_MODS;
        let mut shown = addon(1, "a-1.1.jar");
        shown.class_id = crate::cf::CLASS_MODS;
        let mods = vec![old, shown];
        let list = vec![offer(1, "a-1.0.jar", 10), offer(1, "a-1.1.jar", 11)];
        assert_eq!(counts(&mods, &list), [1, 0, 0, 0]);
    }

    #[test]
    fn counts_keep_each_kind_to_its_own_copies() {
        // The same zip added as a resource pack and as a data pack: each tab
        // counts its own file, and the header counts both (two rows).
        let mut rp = addon(2, "geo.zip");
        rp.class_id = crate::cf::CLASS_RESOURCE_PACKS;
        let mut dp = addon(2, "geo.zip");
        dp.class_id = crate::cf::CLASS_DATAPACKS;
        let addons = vec![rp, dp];
        let list = vec![offer(2, "geo.zip", 20)];
        assert_eq!(counts(&addons, &list), [0, 1, 0, 1]);
    }

    #[test]
    fn kinds_label_names_what_is_updating() {
        let mut m = addon(1, "a.jar");
        m.class_id = crate::cf::CLASS_MODS;
        let mut rp = addon(2, "geo.zip");
        rp.class_id = crate::cf::CLASS_RESOURCE_PACKS;
        let mut rp2 = addon(3, "geo2.zip");
        rp2.class_id = crate::cf::CLASS_RESOURCE_PACKS;
        let mut sh = addon(4, "solas.zip");
        sh.class_id = crate::cf::CLASS_SHADERS;
        let addons = vec![m, rp, rp2, sh];
        let mods = vec![offer(1, "a.jar", 10)];
        assert_eq!(kinds_label(&addons, &mods).as_deref(), Some("mods"));
        let packs = vec![offer(2, "geo.zip", 20), offer(3, "geo2.zip", 21)];
        assert_eq!(kinds_label(&addons, &packs).as_deref(), Some("resource packs"));
        // A mix names every kind and how many, in tab order, plural only
        // where there is more than one.
        let both = vec![offer(1, "a.jar", 10), offer(2, "geo.zip", 20), offer(3, "geo2.zip", 21)];
        assert_eq!(kinds_label(&addons, &both).as_deref(), Some("1 mod, 2 resource packs"));
        assert_eq!(kinds_label(&addons, &[offer(4, "solas.zip", 30)]).as_deref(), Some("shaders"));
        // An update that names nothing installed adds no kind.
        assert_eq!(kinds_label(&addons, &[offer(9, "gone.jar", 90)]), None);
    }

    fn offer(pid: u64, from: &str, to_id: u64) -> Update {
        Update {
            project_id: pid,
            name: format!("mod {pid}"),
            from: from.into(),
            file: File { id: to_id, file_name: format!("new-{pid}.jar"), ..File::default() },
        }
    }

    fn ids(l: &UpdateList) -> Vec<u64> {
        l.ready().map(|v| v.iter().map(|u| u.project_id).collect()).unwrap_or_default()
    }

    /// A queue of N updates where each one lands on its own: after item i,
    /// only its offer is gone and the header / Update all count drops by one,
    /// so no finished row falls back to an Update button.
    #[test]
    fn each_finished_update_leaves_only_its_own_offer() {
        let addons: Vec<Addon> = (1..=7).map(|i| addon(i, &format!("m{i}.jar"))).collect();
        let offers: Vec<Update> = (1..=7).map(|i| offer(i, &format!("m{i}.jar"), i * 10)).collect();
        let mut l = UpdateList::saved(offers);
        assert_eq!(counts(&addons, l.ready().unwrap())[0], 7);
        for (n, done) in (1..=7u64).enumerate() {
            assert!(l.drop_projects(&[done]));
            let left = l.ready().unwrap();
            assert_eq!(counts(&addons, left)[0], 6 - n);
            assert!(left.iter().all(|u| u.project_id > done), "later items keep their offers");
            // Dropping the same one again changes nothing.
            assert!(!l.drop_projects(&[done]));
        }
        assert_eq!(l.ready().map(Vec::len), Some(0));
    }

    #[test]
    fn old_offers_stay_while_checking() {
        let mut l = UpdateList::default();
        l.finish(Ok(vec![offer(1, "a.jar", 10), offer(2, "b.jar", 20)]));
        l.begin();
        assert!(l.checking);
        assert_eq!(ids(&l), vec![1, 2]);
    }

    #[test]
    fn finished_check_replaces_the_list() {
        let mut l = UpdateList::saved(vec![offer(1, "a.jar", 10), offer(2, "b.jar", 20)]);
        l.begin();
        l.finish(Ok(vec![offer(3, "c.jar", 30)]));
        assert!(!l.checking);
        assert_eq!(ids(&l), vec![3]);
        // An empty answer means up to date, not "unknown".
        l.begin();
        l.finish(Ok(vec![]));
        assert_eq!(l.ready().map(Vec::len), Some(0));
    }

    #[test]
    fn failed_check_keeps_the_old_list() {
        let mut l = UpdateList::default();
        l.finish(Ok(vec![offer(1, "a.jar", 10)]));
        l.begin();
        l.finish(Err("CurseForge is down".into()));
        assert!(!l.checking);
        assert_eq!(l.error.as_deref(), Some("CurseForge is down"));
        assert_eq!(ids(&l), vec![1]);
        // The next check clears the error but still keeps the list.
        l.begin();
        assert_eq!(l.error, None);
        assert_eq!(ids(&l), vec![1]);
    }

    #[test]
    fn offers_for_changed_files_go_at_once() {
        let mut l = UpdateList::default();
        l.finish(Ok(vec![offer(1, "a.jar", 10), offer(2, "b.jar", 20), offer(3, "c.jar", 30), offer(4, "d.jar", 40)]));
        l.begin();
        let mut locked = addon(4, "d.jar");
        locked.locked = true;
        // 1 unchanged, 2 updated to another file, 3 removed, 4 locked.
        let disk = vec![addon(1, "a.jar"), addon(2, "b-1.1.jar"), locked];
        assert!(l.keep_current(&disk));
        assert_eq!(ids(&l), vec![1]);
        assert!(l.checking);
        assert!(!l.keep_current(&disk));
    }

    #[test]
    fn rolled_back_mod_keeps_its_update() {
        let mut l = UpdateList::default();
        // Installed 1.1 (file 10); 1.3 (file 30) is offered.
        l.finish(Ok(vec![offer(1, "a-1.1.jar", 30)]));
        let mut old = addon(1, "a-1.0.jar");
        old.file_id = 5;
        assert!(l.keep_current(&[old]));
        let u = &l.ready().unwrap()[0];
        assert_eq!((u.project_id, u.from.as_str(), u.file.id), (1, "a-1.0.jar", 30));
        // Switched up to 1.2: still older than the offer, still listed.
        let mut mid = addon(1, "a-1.2.jar");
        mid.file_id = 20;
        assert!(l.keep_current(&[mid.clone()]));
        assert_eq!(l.ready().unwrap()[0].from, "a-1.2.jar");
        assert!(!l.keep_current(&[mid]));
        // Updated to the offered file, or past it: the offer goes.
        let mut same = addon(1, "new-1.jar");
        same.file_id = 30;
        assert!(l.clone().keep_current(&[same]));
        let mut past = addon(1, "a-1.4.jar");
        past.file_id = 40;
        assert!(l.keep_current(&[past]));
        assert_eq!(ids(&l), Vec::<u64>::new());
    }

    #[test]
    fn rollback_without_ids_goes_by_date() {
        let mr = 1u64 << 63 | 7;
        let mut o = offer(mr, "b-2.jar", 0);
        o.file.file_date = "2026-05-01T10:00:00Z".into();
        let mut l = UpdateList::saved(vec![o]);
        let mut old = addon(mr, "b-1.jar");
        old.file_date = "2026-01-01T10:00:00Z".into();
        assert!(l.keep_current(&[old]));
        assert_eq!(l.ready().unwrap()[0].from, "b-1.jar");
        // No date known: dropped until the next check, as before.
        assert!(l.keep_current(&[addon(mr, "b-0.jar")]));
        assert_eq!(ids(&l), Vec::<u64>::new());
    }

    #[test]
    fn rollback_of_an_up_to_date_mod_asks_for_a_check() {
        let mut now = addon(1, "a-1.3.jar");
        now.file_id = 30;
        let mut back = addon(1, "a-1.1.jar");
        back.file_id = 10;
        assert!(rolled_back_unlisted(&[now.clone()], &[back.clone()], Some(&[])));
        assert!(rolled_back_unlisted(&[now.clone()], &[back.clone()], None));
        // Its offer already followed it: nothing to fetch.
        assert!(!rolled_back_unlisted(&[now.clone()], &[back.clone()], Some(&[offer(1, "a-1.1.jar", 30)])));
        // Moved forward, unchanged, or locked: no check.
        assert!(!rolled_back_unlisted(&[back.clone()], &[now.clone()], Some(&[])));
        assert!(!rolled_back_unlisted(&[now.clone()], &[now.clone()], Some(&[])));
        back.locked = true;
        assert!(!rolled_back_unlisted(&[now], &[back], Some(&[])));
    }

    #[test]
    fn dropping_projects_keeps_the_rest() {
        let mut l = UpdateList::saved(vec![offer(1, "a.jar", 10), offer(2, "b.jar", 20)]);
        assert!(l.drop_projects(&[2]));
        assert_eq!(ids(&l), vec![1]);
        assert!(!UpdateList::default().drop_projects(&[1]));
    }

    #[test]
    fn updates_round_trip_through_json() {
        let v = vec![offer(1, "a.jar", 10)];
        let back: Vec<Update> = serde_json::from_slice(&serde_json::to_vec(&v).unwrap()).unwrap();
        assert!(same(&v, &back));
        assert_eq!(back[0].file.file_name, "new-1.jar");
    }

    /// Many saves in a row end with the newest list per instance, in the
    /// file and for a load that comes before the writer is done.
    #[test]
    fn queued_saves_keep_the_newest_list() {
        let dir = std::env::temp_dir().join(format!("hopper-update-list-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("mod-updates.json");
        write_lists(&path, HashMap::from([("gone".to_string(), Some(vec![offer(9, "z.jar", 90)]))]));
        for n in 1..=50 {
            queue(path.clone(), "a".into(), Some((1..=n).map(|i| offer(i, "a.jar", i * 10)).collect()));
        }
        queue(path.clone(), "b".into(), Some(vec![offer(2, "b.jar", 20)]));
        queue(path.clone(), "gone".into(), None);
        assert_eq!(load_from(&path, "a").map(|l| l.len()), Some(50));
        assert!(load_from(&path, "gone").is_none());
        // Once the writer is done, the file says the same.
        let t = std::time::Instant::now();
        while lock(&QUEUED).busy {
            assert!(t.elapsed() < std::time::Duration::from_secs(10), "the writer never finished");
            std::thread::yield_now();
        }
        let all = read_all(&path);
        assert_eq!(all.get("a").map(Vec::len), Some(50));
        assert_eq!(all.get("b").map(Vec::len), Some(1));
        assert!(!all.contains_key("gone"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
