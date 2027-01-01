//! Undo in place: a History row Undo was pressed on stays where it is, marked
//! undone, and Redo turns the same row back.
//!
//! Undo uses up the entry (its copy goes back, its record goes) and sets what
//! it replaced aside in a new folder, which used to show as a new row at the
//! top while the one you pressed disappeared: every row moved, and a second
//! Undo hit the first one's. So the entry's own folder keeps a note of the row
//! as it was ([`FILE`]), and what the Undo sets aside names that row
//! ([`crate::actor::Tag::row`]). [`crate::backups::rows`] puts the two
//! together. Only Undo and Redo do this: a version picked elsewhere is a
//! change of its own, and so is anything from before these notes.

use crate::actor::Who;
use crate::backups::{McMark, PackMark, RowState, Saved, Set, SetLive};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Beside a History folder's files: its rows that Undo was pressed on. Not
/// one of the notes a folder is dropped with: the row outlives its files.
pub(crate) const FILE: &str = ".undone.json";

/// Ends the id of what an Undo all or Redo all changed besides its rows (files
/// a pack update brought that no row lists): kept with the whole change.
const WHOLE: &str = "/all";

/// When a row was undone (unix seconds), and by whom.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Undone {
    pub at: i64,
    pub by: Who,
}

impl Undone {
    /// "Undone 14:05", "Undone yesterday 14:05 by Sam".
    pub fn says(&self) -> String {
        let clock = crate::time::clock(self.at);
        let day = match crate::time::relative_secs(self.at).to_lowercase() {
            d if d == "today" => String::new(),
            d => format!("{d} "),
        };
        let by = if self.by.is_you() { String::new() } else { format!(" by {}", self.by.label()) };
        format!("Undone {day}{}{by}", clock.get(..5).unwrap_or(&clock))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Row {
    id: String,
    /// Where its file was, in the folder.
    at: String,
    /// The entry as it was before the first Undo ([`Saved::to_json`]).
    was: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    undone: Option<Undone>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Ledger {
    rows: Vec<Row>,
    /// What the last Undo all or Redo all of the pack update or Minecraft
    /// change in this folder left: what the next one puts back.
    #[serde(skip_serializing_if = "Option::is_none")]
    pack: Option<PackMark>,
    #[serde(skip_serializing_if = "Option::is_none")]
    minecraft: Option<McMark>,
}

fn read(dir: &Path) -> Option<Ledger> {
    serde_json::from_slice(&std::fs::read(dir.join(FILE)).ok()?).ok()
}

fn edit(dir: &Path, f: impl FnOnce(&mut Ledger)) -> std::io::Result<()> {
    // Two people can undo on one server at once.
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut l = read(dir).unwrap_or_default();
    f(&mut l);
    if l.rows.is_empty() && l.pack.is_none() && l.minecraft.is_none() {
        let _ = std::fs::remove_file(dir.join(FILE));
        crate::backups::drop_if_empty(dir);
        return Ok(());
    }
    std::fs::write(dir.join(FILE), serde_json::to_vec_pretty(&l).unwrap_or_default())
}

/// The History folder (`<root>/.hopper-backups/<time>`) `path` is in.
fn folder_of(path: &Path) -> Option<&Path> {
    path.ancestors().find(|p| p.parent().and_then(Path::file_name).is_some_and(|n| n == crate::sync::BACKUP_DIR))
}

/// The time of the History folder `path` is in.
pub(crate) fn stamp_of(path: &Path) -> Option<u64> {
    folder_of(path)?.file_name()?.to_str()?.parse().ok()
}

/// The folder that keeps the row `id` ("1798772062/1798772100123-0").
fn home(root: &Path, id: &str) -> Option<PathBuf> {
    let stamp = id.split('/').next()?.parse::<u64>().ok()?;
    Some(root.join(crate::sync::BACKUP_DIR).join(stamp.to_string()))
}

/// Runs `go`, the Undo or Redo of `f`, as a change of its row: what it sets
/// aside is the row's, which turns undone (or back). A `go` that fails leaves
/// the row as it was.
pub(crate) fn in_place<R>(root: &Path, f: &Saved, go: impl FnOnce() -> anyhow::Result<R>) -> anyhow::Result<R> {
    if f.row.id.ends_with(WHOLE) {
        let _row = crate::actor::in_row(root, &f.row.id);
        return go();
    }
    let known = home(root, &f.row.id).filter(|d| read(d).is_some_and(|l| l.rows.iter().any(|r| r.id == f.row.id)));
    let (dir, id, fresh) = match known {
        Some(dir) => (dir, f.row.id.clone(), false),
        None => {
            // Something put back from elsewhere has no row here.
            let Some(dir) = folder_of(&f.path).filter(|d| d.parent() == Some(&root.join(crate::sync::BACKUP_DIR))) else { return go() };
            let Some(stamp) = stamp_of(&f.path) else { return go() };
            let id = format!("{stamp}/{}", crate::actor::new_batch());
            // Noted first: once the entry is used up there is nothing left to
            // tell the row from. Until then the entry itself is the row.
            let row = Row {
                id: id.clone(),
                at: f.path.strip_prefix(dir).unwrap_or(&f.path).to_string_lossy().replace('\\', "/"),
                was: f.to_json(),
                undone: Some(now(root)),
            };
            edit(dir, |l| l.rows.push(row))?;
            (dir.to_path_buf(), id, true)
        }
    };
    let done = {
        let _row = crate::actor::in_row(root, &id);
        go()
    };
    let over = match &done {
        Ok(_) => true,
        // Its file is there already: as good as undone.
        Err(e) => e.downcast_ref::<crate::undo::AlreadyThere>().is_some(),
    };
    let noted = match (over, fresh) {
        (true, true) => Ok(()),
        (false, true) => edit(&dir, |l| l.rows.retain(|r| r.id != id)),
        (true, false) => edit(&dir, |l| {
            if let Some(r) = l.rows.iter_mut().find(|r| r.id == id) {
                r.undone = match r.undone {
                    Some(_) => None,
                    None => Some(now(root)),
                };
            }
        }),
        (false, false) => Ok(()),
    };
    if let Err(e) = noted {
        log::warn!("{}: noting the undo in History: {e}", dir.display());
    }
    done
}

fn now(root: &Path) -> Undone {
    Undone { at: crate::time::now(), by: crate::actor::doer(root) }
}

/// Keeps the mark an Undo all or Redo all left with the change it is of.
pub(crate) fn keep_pack(root: &Path, m: &PackMark) {
    if m.of != 0 {
        let _ = edit(&root.join(crate::sync::BACKUP_DIR).join(m.of.to_string()), |l| l.pack = Some(m.clone()));
    }
}

pub(crate) fn keep_minecraft(root: &Path, m: &McMark) {
    if m.of != 0 {
        let _ = edit(&root.join(crate::sync::BACKUP_DIR).join(m.of.to_string()), |l| l.minecraft = Some(m.clone()));
    }
}

/// What an Undo all or Redo all left, by the folder (its time) of the change
/// it is of, for [`attach`].
#[derive(Default)]
pub(crate) struct Left(HashMap<u64, SetLive>);

/// Puts the rows Undo was pressed on back where they were in `sets` (each
/// History folder's entries, not joined yet), and takes what the undos set
/// aside out of it: those belong to the rows ([`RowState::live`]).
pub(crate) fn fold(folders: &[(i64, PathBuf)], sets: &mut Vec<Set>) -> Left {
    let ledgers: Vec<(i64, PathBuf, Ledger)> = crate::configindex::par_map(folders, |(when, dir)| Some((*when, dir.clone(), read(dir)?))).into_iter().flatten().collect();
    let mut live: HashMap<String, Vec<Saved>> = ledgers.iter().flat_map(|(_, _, l)| &l.rows).map(|r| (r.id.clone(), Vec::new())).collect();
    let mut left = Left::default();
    let whole: std::collections::HashSet<u64> = ledgers.iter().filter(|(_, _, l)| l.pack.is_some() || l.minecraft.is_some()).map(|(when, ..)| *when as u64).collect();
    for s in sets.iter_mut() {
        // Taken out by the Undo all itself ([`crate::undo::restore_pack`]).
        let taken = s.pack.as_ref().map(|m| m.of);
        let mut stay = Vec::with_capacity(s.files.len());
        for mut f in std::mem::take(&mut s.files) {
            if let Some(l) = live.get_mut(&f.row.id) {
                l.push(f);
                continue;
            }
            let of = match f.row.id.strip_suffix(WHOLE) {
                Some(of) => of.parse().ok(),
                None => taken.filter(|_| f.row.id.is_empty() && f.path.strip_prefix(&s.dir).is_ok_and(|p| p.starts_with(crate::server_pack_update::HISTORY_DIR))),
            };
            if let Some(of) = of.filter(|of| whole.contains(of)) {
                f.row.id = format!("{of}{WHOLE}");
                left.0.entry(of).or_default().extra.push(f);
            } else {
                // Its row was cleaned up: it is a row of its own.
                f.row = RowState::default();
                stay.push(f);
            }
        }
        s.files = stay;
    }
    let at: HashMap<PathBuf, usize> = sets.iter().enumerate().map(|(i, s)| (s.dir.clone(), i)).collect();
    for (when, dir, l) in ledgers {
        if l.pack.is_some() || l.minecraft.is_some() {
            let e = left.0.entry(when as u64).or_default();
            (e.pack, e.minecraft) = (l.pack, l.minecraft);
        }
        let mut back = Vec::new();
        for r in l.rows {
            let mut f = Saved::from_json(&r.was);
            f.path = dir.join(&r.at);
            // An Undo that stopped half way: the entry is still there.
            let there = at.get(&dir).is_some_and(|&i| sets[i].files.iter().any(|x| x.path == f.path && x.record == f.record));
            let live = live.remove(&r.id).unwrap_or_default();
            if there {
                continue;
            }
            f.row = RowState { stuck: live.is_empty(), id: r.id, undone: r.undone, live };
            back.push(f);
        }
        match at.get(&dir) {
            Some(&i) => sets[i].files.extend(back),
            None if back.is_empty() => {}
            None => sets.push(Set { when, files: back, pack: crate::backups::read_pack(&dir), minecraft: crate::backups::read_minecraft(&dir), live: SetLive::default(), dir }),
        }
    }
    sets.retain(|s| !s.files.is_empty());
    left
}

/// Hands each pack update or Minecraft change in `sets` (joined) what its last
/// Undo all or Redo all left.
pub(crate) fn attach(left: Left, sets: &mut [Set]) {
    for (of, live) in left.0 {
        // A change of yours in the update's second shares its folder.
        let set = sets
            .iter_mut()
            .filter(|s| (s.pack.is_some() || s.minecraft.is_some()) && s.files.iter().any(|f| stamp_of(&f.path) == Some(of)))
            .max_by_key(|s| s.files.len());
        if let Some(s) = set {
            s.live = live;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actor::{self, Who};
    use crate::backups::{Change, rows};
    use crate::install;
    use crate::instances::{Addon, Instance};
    use crate::undo::undo;
    use std::fs;

    struct Pack {
        inst: Instance,
        /// The next History folder's time: the real one is a second wide, and
        /// each action here gets a folder of its own.
        next: i64,
    }

    impl Drop for Pack {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.inst.root);
        }
    }

    impl Pack {
        fn new(tag: &str, mods: &[&str]) -> Pack {
            actor::record_in_tests();
            let root = std::env::temp_dir().join(format!("hopper-undone-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("mods")).unwrap();
            let mut inst = Instance { name: "T".into(), root, ..Default::default() };
            for (i, m) in mods.iter().enumerate() {
                let file = format!("{m}-1.jar");
                fs::write(inst.root.join("mods").join(&file), format!("{m} one")).unwrap();
                inst.addons.push(Addon { project_id: 10 + i as u64, file_id: 1, name: m.to_string(), file_name: file, enabled: true, ..Default::default() });
            }
            inst.save().unwrap();
            let mut p = Pack { inst, next: 1000 };
            p.settle();
            let _ = fs::remove_dir_all(p.base());
            p
        }

        fn base(&self) -> PathBuf {
            self.inst.root.join(crate::sync::BACKUP_DIR)
        }

        /// Moves what just happened to a folder of its own time.
        fn settle(&mut self) {
            let mut new: Vec<u64> = fs::read_dir(self.base()).into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).filter(|&t| t > 1_000_000).collect();
            new.sort();
            for t in new {
                fs::rename(self.base().join(t.to_string()), self.base().join(self.next.to_string())).unwrap();
                self.next += 10;
            }
        }

        fn at(&self, name: &str) -> usize {
            self.inst.addons.iter().position(|a| a.name == name).unwrap()
        }

        fn remove(&mut self, name: &str) {
            let i = self.at(name);
            install::remove(&mut self.inst, i).unwrap();
            self.settle();
        }

        /// A new version of a mod, as an update puts it in.
        fn update(&mut self, name: &str) {
            let i = self.at(name);
            let old = self.inst.addons.remove(i);
            let new = Addon { file_id: 2, file_name: format!("{name}-2.jar"), file_date: "2026-02-01T00:00:00Z".into(), ..old.clone() };
            let tmp = self.inst.root.join("mods/new.tmp");
            fs::write(&tmp, format!("{name} two")).unwrap();
            install::replace_addon(&mut self.inst, Some(old), new, &tmp).unwrap();
            self.inst.save().unwrap();
            self.settle();
        }

        fn row(&self, title: &str) -> Saved {
            rows(&self.inst.root).into_iter().flat_map(|s| s.files).find(|f| f.title() == title).unwrap()
        }

        /// Presses the row's button: Undo, or Redo once it is undone.
        fn press(&mut self, title: &str) {
            let f = self.row(title);
            assert!(f.can_act(), "{title} has no button");
            undo(&mut self.inst, &f).unwrap();
            self.settle();
        }

        fn all(&mut self, redo: bool) {
            let act = rows(&self.inst.root)[0].act(redo);
            let _row = actor::batch(&self.inst.root, Who::you());
            for f in &act.files {
                undo(&mut self.inst, f).unwrap();
            }
            drop(_row);
            self.settle();
        }

        /// What the list shows, in order: each row's place and what it says.
        fn places(&self) -> Vec<(PathBuf, i64, Vec<(String, Change)>)> {
            rows(&self.inst.root).into_iter().map(|s| (s.dir.clone(), s.when, s.files.iter().map(|f| (f.title(), f.change)).collect())).collect()
        }

        fn undone(&self) -> Vec<String> {
            let mut v: Vec<String> = rows(&self.inst.root).into_iter().flat_map(|s| s.files).filter(|f| f.row.undone.is_some()).map(|f| f.title()).collect();
            v.sort();
            v
        }

        fn jars(&self) -> Vec<String> {
            let mut v: Vec<String> = fs::read_dir(self.inst.root.join("mods")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            v.sort();
            v
        }
    }

    /// The report this is for: undoing two things in a row. Neither Undo
    /// moves a row or adds one, so the second click lands on what it was
    /// aimed at, and Redo turns the same row back.
    #[test]
    fn two_undos_in_a_row_leave_every_row_where_it_was() {
        let mut p = Pack::new("two", &["Ant", "Bee", "Cat", "Dog"]);
        for m in ["Ant", "Bee", "Cat"] {
            p.remove(m);
        }
        let before = p.places();
        assert_eq!(before.len(), 3);
        p.press("Cat");
        assert_eq!(p.places(), before);
        p.press("Bee");
        assert_eq!(p.places(), before);
        assert_eq!(p.undone(), ["Bee", "Cat"]);
        assert_eq!(p.jars(), ["Bee-1.jar", "Cat-1.jar", "Dog-1.jar"]);
        let u = p.row("Cat").row.undone.unwrap();
        assert!(u.at > 0 && u.by.is_you());
        // Redo, and round again.
        p.press("Cat");
        assert_eq!((p.places(), p.undone()), (before.clone(), vec!["Bee".to_string()]));
        assert_eq!(p.jars(), ["Bee-1.jar", "Dog-1.jar"]);
        p.press("Cat");
        assert_eq!((p.places(), p.undone()), (before, vec!["Bee".to_string(), "Cat".to_string()]));
        assert_eq!(p.jars(), ["Bee-1.jar", "Cat-1.jar", "Dog-1.jar"]);
        // The History button's badge doesn't count them as news.
        assert_eq!(crate::backups::count_since(&p.inst.root, 1020).0, 0);
    }

    /// Rows of one History folder (removed within the same second) keep
    /// their order too.
    #[test]
    fn undo_keeps_the_order_of_rows_that_share_a_folder() {
        let mut p = Pack::new("same", &["Ant", "Bee", "Cat", "Dog"]);
        for m in ["Ant", "Bee", "Cat"] {
            // Its own action, as one press in the app is.
            let _row = actor::batch(&p.inst.root, Who::you());
            let i = p.at(m);
            install::remove(&mut p.inst, i).unwrap();
        }
        p.settle();
        let before = p.places();
        p.press("Ant");
        assert_eq!(p.places(), before);
        p.press("Bee");
        assert_eq!(p.places(), before);
    }

    /// An update, and its Undo, which is a swap: the row keeps saying
    /// "Updated" with its versions.
    #[test]
    fn an_update_goes_back_and_forth_in_its_row() {
        let mut p = Pack::new("update", &["Ant", "Bee"]);
        p.update("Ant");
        p.remove("Bee");
        let before = p.places();
        let detail = p.row("Ant").detail();
        p.press("Ant");
        assert_eq!((p.places(), p.jars()), (before.clone(), vec!["Ant-1.jar".to_string()]));
        assert_eq!(p.row("Ant").detail(), detail);
        p.press("Ant");
        assert_eq!((p.places(), p.jars(), p.undone().len()), (before.clone(), vec!["Ant-2.jar".to_string()], 0));
        p.press("Ant");
        assert_eq!((p.places(), p.jars()), (before, vec!["Ant-1.jar".to_string()]));
    }

    /// Turning a mod off sets nothing aside, and neither does its Undo.
    #[test]
    fn a_switch_goes_back_and_forth_in_its_row() {
        let mut p = Pack::new("switch", &["Ant", "Bee"]);
        install::set_enabled(&mut p.inst, 0, false).unwrap();
        p.settle();
        p.remove("Bee");
        let before = p.places();
        for (on, undone) in [(true, 1), (false, 0), (true, 1)] {
            p.press("Ant");
            assert_eq!(p.places(), before);
            assert_eq!((p.inst.addons[0].enabled, p.undone().len()), (on, undone));
        }
    }

    /// One action on many mods: undone one by one, or the rest with Undo
    /// all, it stays one group of the same rows.
    #[test]
    fn a_group_keeps_its_rows_undone_in_part_and_whole() {
        let mut p = Pack::new("group", &["Ant", "Bee", "Cat", "Dog"]);
        {
            let _row = actor::batch(&p.inst.root, Who::you());
            for m in ["Ant", "Bee", "Cat"] {
                let i = p.at(m);
                install::remove(&mut p.inst, i).unwrap();
            }
        }
        p.settle();
        let before = p.places();
        assert_eq!((before.len(), before[0].2.len()), (1, 3));
        p.press("Bee");
        assert_eq!((p.places(), p.undone()), (before.clone(), vec!["Bee".to_string()]));
        let set = &rows(&p.inst.root)[0];
        assert!(set.undone().is_none(), "only part of it is undone");
        assert_eq!((set.act(false).files.len(), set.act(true).files.len()), (2, 1));
        // Undo all takes the other two; it must not redo the one undone.
        p.all(false);
        assert_eq!((p.places(), p.undone().len(), p.jars().len()), (before.clone(), 3, 4));
        assert!(rows(&p.inst.root)[0].undone().is_some());
        p.all(true);
        assert_eq!((p.places(), p.undone().len()), (before.clone(), 0));
        assert_eq!(p.jars(), ["Dog-1.jar"]);
        p.all(false);
        assert_eq!((p.places(), p.undone().len(), p.jars().len()), (before, 3, 4));
    }

    /// An Undo that can't go through changes nothing in the list.
    #[test]
    fn a_failed_undo_leaves_the_row_as_it_was() {
        let mut p = Pack::new("fail", &["Ant", "Bee"]);
        p.remove("Ant");
        p.remove("Bee");
        let before = p.places();
        fs::write(p.inst.root.join("mods/Ant-1.jar"), "someone else's").unwrap();
        let f = p.row("Ant");
        let e = undo(&mut p.inst, &f).unwrap_err();
        assert!(e.downcast_ref::<crate::undo::AlreadyThere>().is_none(), "{e}");
        assert_eq!((p.places(), p.undone().len()), (before.clone(), 0));
        assert!(p.row("Ant").can_act());
        assert!(!p.base().join("1000").join(FILE).exists());
        // Out of the way, it works.
        fs::remove_file(p.inst.root.join("mods/Ant-1.jar")).unwrap();
        p.press("Ant");
        assert_eq!((p.places(), p.undone()), (before, vec!["Ant".to_string()]));
    }

    /// The same file is there again already: the row is done with, and says so
    /// with no button, instead of vanishing.
    #[test]
    fn an_undo_with_nothing_to_do_marks_the_row() {
        let mut p = Pack::new("there", &["Ant"]);
        p.remove("Ant");
        let before = p.places();
        fs::write(p.inst.root.join("mods/Ant-1.jar"), "Ant one").unwrap();
        let f = p.row("Ant");
        assert!(undo(&mut p.inst, &f).unwrap_err().is::<crate::undo::AlreadyThere>());
        assert_eq!((p.places(), p.undone()), (before, vec!["Ant".to_string()]));
        assert!(!p.row("Ant").can_act());
    }

    /// History from before rows kept their undo: the undo's own row shows as
    /// it did, and nothing is paired by guessing.
    #[test]
    fn old_undos_stay_rows_of_their_own() {
        let mut p = Pack::new("old", &["Ant"]);
        p.update("Ant");
        p.press("Ant");
        // As an older Hopper left it: the update's row gone, its undo's row
        // with no note of what it was of.
        fs::remove_dir_all(p.base().join("1000")).unwrap();
        let who = p.base().join("1010").join(actor::WHO_FILE);
        let text = fs::read_to_string(&who).unwrap();
        let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
        v["Ant-2.jar"].as_object_mut().unwrap().remove("row");
        for body in [text, v.to_string()] {
            fs::write(&who, body).unwrap();
            let sets = rows(&p.inst.root);
            assert_eq!(sets, crate::backups::history(&p.inst.root).into_iter().map(|mut s| {
                s.files.iter_mut().for_each(|f| f.row = RowState::default());
                s
            }).collect::<Vec<_>>());
            let f = &sets[0].files[0];
            assert!(f.row.undone.is_none() && f.can_act() && f.put_back);
        }
        // It can still be undone, in place.
        let before = p.places();
        p.press("Ant");
        assert_eq!((p.places(), p.jars()), (before, vec!["Ant-2.jar".to_string()]));
    }

    /// A version picked elsewhere is a change of its own, not an undo.
    #[test]
    fn a_change_made_elsewhere_is_a_new_row() {
        let mut p = Pack::new("elsewhere", &["Ant"]);
        p.update("Ant");
        p.remove("Ant");
        assert_eq!(p.places().len(), 2);
        assert!(p.undone().is_empty());
    }

    /// Undo all of a modpack update: the pack's record goes back and what it
    /// brought goes, in the same one row, and Redo all brings both again.
    #[test]
    fn a_pack_update_goes_back_and_forth_in_its_row() {
        use crate::backups::{PackBefore, mark_pack};
        use crate::undo::{PackRestore, restore_pack};
        let mut p = Pack::new("pack", &["Ant", "Bee"]);
        let pack = |file_id: u64, v: &str| crate::instances::PackRef { project_id: 77, file_id, name: "P".into(), version: v.into(), ..Default::default() };
        p.inst.pack = Some(pack(100, "1.0"));
        p.inst.save().unwrap();
        let before = PackBefore::of_instance(&p.inst);
        p.update("Ant");
        p.inst.pack = Some(pack(200, "2.0"));
        p.inst.save().unwrap();
        fs::create_dir_all(p.inst.root.join("config")).unwrap();
        fs::write(p.inst.root.join("config/new.toml"), "new").unwrap();
        mark_pack(&p.inst.root, 1000, &PackMark { before: Some(before), file_id: 200, came: vec!["config/new.toml".into()], ..PackMark::new("P".into(), "2.0".into()) });
        p.remove("Bee");
        let places = p.places();
        let config = p.inst.root.join("config/new.toml");
        for redo in [false, true, false, true] {
            let set = rows(&p.inst.root).into_iter().find(|s| s.pack.is_some()).unwrap();
            assert!(set.act(!redo).pack.is_none(), "it is not the other way yet");
            let act = set.act(redo);
            let since = crate::time::now() as u64;
            for f in &act.files {
                undo(&mut p.inst, f).unwrap();
            }
            let m = act.pack.unwrap();
            assert!(matches!(restore_pack(&mut p.inst, &m, since).unwrap(), PackRestore::Restored { .. }));
            p.settle();
            assert_eq!(p.places(), places, "redo: {redo}");
            assert_eq!(p.inst.pack.as_ref().unwrap().file_id, if redo { 200 } else { 100 });
            assert_eq!(config.exists(), redo);
            assert_eq!(p.jars(), [if redo { "Ant-2.jar" } else { "Ant-1.jar" }]);
        }
    }

    /// What Hopper Server sends about an undone row reaches the desktop app.
    #[test]
    fn an_undone_row_survives_the_wire() {
        let mut p = Pack::new("wire", &["Ant", "Bee"]);
        p.remove("Ant");
        {
            let _by = actor::batch(&p.inst.root, Who::panel("Sam"));
            p.press("Ant");
        }
        let sent = rows(&p.inst.root)[0].to_json();
        let got = Set::from_json(&sent).unwrap();
        assert_eq!(got.files[0].row.undone.as_ref().unwrap().by.name, "Sam");
        assert!(got.files[0].can_act());
        assert_eq!(got.undone(), got.files[0].row.undone.as_ref());
    }
}
