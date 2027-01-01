//! Who made each change History shows: you on this PC, a friend whose
//! pack you follow, a member of a group you keep in step with, or a
//! Hopper Server panel user.
//!
//! A sync marks the work it does on its own thread ([`begin`]) and names
//! the mods it changes ([`claim`]); anything else, even at the same moment
//! on another thread, stays yours. Every History entry made while a mark is
//! up shares its batch, so one sync (or one bulk action) is one row.
//!
//! History also notes what sets nothing aside: a mod added, turned on or
//! turned off. Those are records only ([`Record`]); no copy of the file is
//! kept. Undo removes an added mod and switches the others back.

use crate::instances::{Addon, Instance};
use crate::onlyhere::Kept;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Who made a change. An empty `name` is you, on this PC.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Who {
    /// The name shown ("Mia"); empty for you.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// A friend's mailbox id (to find their face), or "panel:<user>" for a
    /// Hopper Server user.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// The friend group a two-way change came through (its id).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub group: String,
    /// The followed pack's name, for "Updated from Robin's All the Mods 10".
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pack: String,
    /// Their Minecraft profile id when they were signed in, so History
    /// shows their face even after they stop being a friend.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub mc: String,
}

impl Who {
    pub fn you() -> Who {
        Who::default()
    }

    /// A friend: their pack you follow (`pack`), or a group's copy (`group`).
    pub fn friend(name: &str, id: &str, group: &str, pack: &str) -> Who {
        Who { name: name.to_string(), id: id.to_string(), group: group.to_string(), pack: pack.to_string(), mc: String::new() }
    }

    /// The same person with their Minecraft profile id, for their face.
    pub fn with_face(mut self, mc: &str) -> Who {
        self.mc = mc.to_string();
        self
    }

    /// A Hopper Server panel user.
    pub fn panel(user: &str) -> Who {
        Who { name: user.to_string(), id: format!("panel:{user}"), ..Default::default() }
    }

    pub fn is_you(&self) -> bool {
        self.name.is_empty()
    }

    /// "You" or their name.
    pub fn label(&self) -> String {
        if self.is_you() { "You".to_string() } else { self.name.clone() }
    }
}

/// What a record-only History entry was.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Did {
    Added,
    On,
    Off,
    /// A Hopper Server server moved or copied between machines
    /// (design/multi-panel.md, A5). Not about a mod: the record's `addon`
    /// holds only the server's name, and `note` says where from or to.
    /// History shows it; it can't be undone from there.
    Moved,
    Copied,
    /// A backup-mod backup was restored over a world, or deleted. The old
    /// world / removed zip is kept under `.hopper-backups/`; History records
    /// what happened and who did it (not undoable from History).
    Restored,
    BackupRemoved,
    /// A friend's Java setting reached this copy through group sync (Java
    /// arguments, memory or Java). The record's `key` says which
    /// (`java:args`, `java:memory`, `java:version`), `addon.name` names it,
    /// `addon.file_name` keeps the value before, to put back, and `note` says
    /// it for the player. Undo puts the value before back.
    Java,
}

/// A mod's "Only on this PC" mark ([`crate::onlyhere`]) as it was before a
/// change that made it or took it off. Undo of that change puts it back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MarkWas {
    pub key: String,
    /// `None`: the mod wasn't marked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub was: Option<Kept>,
}

/// A change that set nothing aside, kept in a History folder's
/// `.records.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub did: Did,
    /// The mod's key ([`crate::groupkey::addon_key`]), to find it again.
    pub key: String,
    /// Its entry as it was after the change.
    pub addon: Addon,
    #[serde(default)]
    pub who: Who,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub batch: String,
    /// The mod this one was added along with ("Create" for its dependency
    /// Flywheel), empty for one added on its own.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub via: String,
    /// What a move or copy did ("To vm-a. This copy is stopped and kept.").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// An added mod's jar is one Hopper put there. Records from before
    /// Hopper noted it lack this and are judged by the jar ([`only_named`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub put: bool,
    /// The mod's mark before this change, when the change touched it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark: Option<MarkWas>,
    /// An Undo brought it back ([`note_put_back`]): "You put back Sodium",
    /// not "added".
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub back: bool,
    /// The History row whose Undo or Redo left this ([`crate::undone`]).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub row: String,
}

/// How long before an action a file it wrote may seem to be from.
const WRITE_SLACK: i64 = 300;

/// Whether the file at `path` was made or changed at `since` (unix seconds)
/// or later, give or take: what an action puts there was. The later of the
/// two times, as a copy can keep either.
pub(crate) fn written_since(path: &Path, since: i64) -> bool {
    let at = fs::metadata(path).ok().and_then(|m| {
        let t = [m.modified().ok(), m.created().ok()].into_iter().flatten().max()?;
        Some(t.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64)
    });
    at.is_none_or(|t| t >= since - WRITE_SLACK)
}

/// An old "added" record (noted at `noted`) of a jar Hopper didn't put
/// there: identifying a jar, linking it or reading CurseForge's record of it
/// used to be noted as adding it, with an Undo that took the player's own
/// file out. A jar Hopper added was written during that action.
pub(crate) fn only_named(root: &Path, r: &Record, noted: i64, set_aside: &dyn Fn(&Path, u64) -> Option<PathBuf>) -> bool {
    // A friend's adds are downloads of theirs.
    if r.did != Did::Added || r.put || !(r.who.is_you() || r.who.id.starts_with("panel:")) {
        return false;
    }
    // A batch is named after when its action started (milliseconds).
    let since = r.batch.split('-').next().and_then(|ms| ms.parse::<i64>().ok()).map_or(noted, |ms| noted.min(ms / 1000));
    let file = r.addon.file_name.trim_end_matches(".disabled");
    let on = root.join(r.addon.folder()).join(file);
    let off = root.join(r.addon.folder()).join(format!("{file}.disabled"));
    let path = [&on, &off]
        .into_iter()
        .find(|p| p.is_file())
        .cloned()
        // Moved out since: the copy History set aside keeps its times.
        .or_else(|| [&on, &off].into_iter().find_map(|p| set_aside(p, noted.max(0) as u64)));
    path.is_some_and(|p| !written_since(&p, since))
}

/// Notes in History that the server at `root` was moved or copied
/// (`did` is [`Did::Moved`] or [`Did::Copied`]): `name` is the server's,
/// `note` the sentence shown under it.
pub fn note_move(root: &Path, did: Did, name: &str, note: &str, who: &Who) -> std::io::Result<()> {
    let dir = root.join(crate::sync::BACKUP_DIR).join(crate::time::now().to_string());
    fs::create_dir_all(&dir)?;
    let mut all = read_records(&dir);
    let addon = Addon { name: name.to_string(), ..Default::default() };
    all.push(Record { did, key: format!("move:{}", crate::time::now()), addon, who: who.clone(), batch: String::new(), via: String::new(), note: note.to_string(), put: false, mark: None, back: false, row: String::new() });
    fs::write(dir.join(RECORDS_FILE), serde_json::to_vec_pretty(&all).unwrap_or_default())
}

/// Notes in History that a backup-mod backup was restored or removed
/// (`did` is [`Did::Restored`] or [`Did::BackupRemoved`]).
pub fn note_backup(root: &Path, did: Did, name: &str, note: &str, who: &Who) -> std::io::Result<()> {
    let dir = root.join(crate::sync::BACKUP_DIR).join(crate::time::now().to_string());
    fs::create_dir_all(&dir)?;
    let mut all = read_records(&dir);
    let addon = Addon { name: name.to_string(), ..Default::default() };
    all.push(Record { did, key: format!("backup:{}:{name}", crate::time::now()), addon, who: who.clone(), batch: String::new(), via: String::new(), note: note.to_string(), put: false, mark: None, back: false, row: String::new() });
    fs::write(dir.join(RECORDS_FILE), serde_json::to_vec_pretty(&all).unwrap_or_default())
}

/// Beside a History folder's files: who set each aside, and its batch.
pub const WHO_FILE: &str = ".who.json";
/// Beside a History folder's files (or alone in it): record-only entries.
pub const RECORDS_FILE: &str = ".records.json";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tag {
    pub who: Who,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub batch: String,
    /// Set aside by an Undo putting something back, so History can say so
    /// instead of guessing a verb from the files.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub undo: bool,
    /// The mod's mark before this change, when the change touched it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mark: Option<MarkWas>,
    /// The History row whose Undo or Redo set it aside ([`crate::undone`]).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub row: String,
}

#[derive(Default)]
struct Scope {
    root: String,
    batch: String,
    /// Who did whatever isn't claimed below; None: you.
    default: Option<Who>,
    /// Mod keys this scope's work changes, and by whom.
    keys: HashMap<String, Who>,
    /// File names (lower case, no ".disabled") of the mods it changes.
    files: HashMap<String, Who>,
    /// Which mod asked for each mod it adds along the way (file name as
    /// above, then the asking mod's name): a dependency of an install.
    via: HashMap<String, String>,
    /// Every change is this scope's (a bulk action of yours, or a panel
    /// user's request), not only claimed ones.
    all: bool,
    /// Undo: nothing it does becomes a record.
    quiet: bool,
    /// History's Undo (not a new instance's first mods): what it changes in
    /// a group copy is still the player's change to share, as an undo.
    undo: bool,
    /// The marks this work made or took off, as they were before it, each
    /// with the mod's file name then (as in `files`; empty for a mod not here).
    marks: Vec<(String, MarkWas)>,
    /// Undo of an entry that touched a mark: the mark to put back, also when
    /// its file only arrives later ([`Asked::mark`]).
    back: Option<MarkWas>,
}

thread_local! {
    static SCOPES: RefCell<Vec<Scope>> = const { RefCell::new(Vec::new()) };
}

thread_local! {
    /// The instance and the History row an Undo or Redo on this thread is of.
    static ROW: RefCell<Option<(String, String)>> = const { RefCell::new(None) };
}

/// Until the guard drops, what this thread sets aside or records in `root` is
/// the Undo or Redo of the History row `id` ([`crate::undone`]).
pub(crate) fn in_row(root: &Path, id: &str) -> RowGuard {
    RowGuard(ROW.with(|r| r.borrow_mut().replace((norm(root), id.to_string()))))
}

#[must_use = "the row ends when this is dropped"]
pub(crate) struct RowGuard(Option<(String, String)>);

impl Drop for RowGuard {
    fn drop(&mut self) {
        ROW.with(|r| *r.borrow_mut() = self.0.take());
    }
}

/// The row an Undo or Redo of `root` is under way for; empty when none is.
pub(crate) fn row_of(root: &Path) -> String {
    let n = norm(root);
    ROW.with(|r| r.borrow().as_ref().filter(|(at, _)| *at == n).map(|(_, id)| id.clone()).unwrap_or_default())
}

/// Who is changing `root` on this thread.
pub(crate) fn doer(root: &Path) -> Who {
    tag_for_file(root, "").who
}

fn norm(root: &Path) -> String {
    root.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_lowercase()
}

fn base(file: &str) -> String {
    file.trim_end_matches(".disabled").to_lowercase()
}

pub(crate) fn new_batch() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    format!("{ms}-{}", N.fetch_add(1, Ordering::Relaxed))
}

/// Ends its scope when dropped.
#[must_use = "the scope ends when this is dropped"]
pub struct Guard(());

impl Drop for Guard {
    fn drop(&mut self) {
        SCOPES.with(|s| {
            s.borrow_mut().pop();
        });
    }
}

fn push(s: Scope) -> Guard {
    SCOPES.with(|v| v.borrow_mut().push(s));
    Guard(())
}

/// A sync's work on `root`, on this thread, until the guard drops. Only
/// what it [`claim`]s is `who`'s in the add / on / off records; files it
/// sets aside are `who`'s when claimed, else `who` (when given) as the
/// sync's own.
pub fn begin(root: &Path, who: Option<Who>) -> Guard {
    push(Scope { root: norm(root), batch: new_batch(), default: who, ..Scope::default() })
}

/// One action of `who` (you, a panel user) that changes many mods: one
/// History row for all of it.
pub fn batch(root: &Path, who: Who) -> Guard {
    push(Scope { root: norm(root), batch: new_batch(), default: Some(who), all: true, ..Scope::default() })
}

/// [`batch`] for `who`'s own action unless an action of `root` is already
/// under way on this thread (a sync, a bulk run, a new instance's first
/// mods), which keeps its own name and row. For the player's own installs
/// and updates: what they bring in late joins this row, and Undo takes it
/// all out.
pub fn ensure_batch(root: &Path, who: Who) -> Option<Guard> {
    let r = norm(root);
    (!SCOPES.with(|v| v.borrow().iter().any(|s| s.root == r))).then(|| batch(root, who))
}

/// Says the mod in `file` was added along with `by` (the mod that needed
/// it), in the innermost scope on this thread. History then reads "added
/// with `by`". Nothing without a scope.
pub fn via(file: &str, by: &str) {
    if file.is_empty() || by.is_empty() {
        return;
    }
    SCOPES.with(|v| {
        if let Some(s) = v.borrow_mut().last_mut() {
            s.via.insert(base(file), by.to_string());
        }
    });
}

/// The mod `file` of `root` was added along with, in this thread's scope
/// ([`via`]); empty when none.
pub fn via_of(root: &Path, file: &str) -> String {
    let r = norm(root);
    SCOPES.with(|v| v.borrow().iter().rev().find(|s| s.root == r).and_then(|s| s.via.get(&base(file)).cloned()).unwrap_or_default())
}

/// Changes on `root` that are nobody's to note (a new instance's first
/// mods, jars that vanished outside Hopper, a failed change taken back): not
/// recorded.
pub fn quiet(root: &Path) -> Guard {
    push(Scope { root: norm(root), quiet: true, ..Scope::default() })
}

/// History's Undo on `root`: its saves are no new add or switch of yours in
/// History (a file that comes back is noted by [`note_put_back`]), but in a
/// group copy what it puts back is the player's own change, shared as an
/// undo. It used to stay out of the sync, so friends never followed an
/// undo and this PC read as differing from the group.
pub fn undoing(root: &Path) -> Guard {
    push(Scope { root: norm(root), batch: new_batch(), quiet: true, undo: true, ..Scope::default() })
}

/// [`undoing`] the entry `f`: a file of it that only arrives later (from the
/// website) still puts the mod's mark back when it lands.
pub fn undoing_entry(root: &Path, f: &crate::backups::Saved) -> Guard {
    push(Scope { root: norm(root), batch: new_batch(), quiet: true, undo: true, back: f.mark.clone(), ..Scope::default() })
}

/// Notes that the work running on `root` on this thread makes or takes off a
/// mark, `m` before it; `file` is the mod's file now (empty: not here). The
/// first note of a mod counts. History keeps it with the mod's entry.
pub(crate) fn mark_was(root: &Path, m: MarkWas, file: &str) {
    let r = norm(root);
    SCOPES.with(|v| {
        if let Some(s) = v.borrow_mut().iter_mut().rev().find(|s| s.root == r)
            && !s.marks.iter().any(|(_, x)| x.key == m.key)
        {
            s.marks.push((base(file), m));
        }
    });
}

/// [`mark_was`] for each mark that saving `new` over `old` makes or takes off.
fn note_marks(old: &Instance, new: &Instance) {
    let one_side = |k: &&String| old.only_here.contains_key(*k) != new.only_here.contains_key(*k);
    for k in old.only_here.keys().chain(new.only_here.keys()).filter(one_side) {
        let file = old.addons.iter().find(|a| crate::groupkey::is_addon(a, k)).map_or("", |a| a.file_name.as_str());
        mark_was(&new.root, MarkWas { key: k.clone(), was: old.only_here.get(k).cloned() }, file);
    }
}

/// "Just for me" on the toast of a change just made: the marks it makes on
/// `keys` belong to that change, so its Undo in History takes them off again.
/// Reads `.hopper-backups`: off the UI thread.
pub fn marks_join_last(root: &Path, keys: &[String]) {
    let sets = crate::backups::history(root);
    for key in keys {
        let is = |a: &Addon| crate::groupkey::is_addon(a, key);
        let last = sets.iter().flat_map(|s| &s.files).find(|f| match &f.record {
            Some((_, k)) => k == key,
            None => f.src.as_ref().and_then(|r| r.addon.as_ref()).is_some_and(is) || crate::backups::own_entry(f).as_ref().is_some_and(is),
        });
        let Some((f, dir)) = last.and_then(|f| Some((f, f.path.parent()?))) else { continue };
        let mark = Some(MarkWas { key: key.clone(), was: None });
        match &f.record {
            Some((did, k)) => {
                let mut all = read_records(dir);
                if let Some(r) = all.iter_mut().find(|r| r.did == *did && r.key == *k && r.mark.is_none()) {
                    r.mark = mark;
                    let _ = fs::write(dir.join(RECORDS_FILE), serde_json::to_vec_pretty(&all).unwrap_or_default());
                }
            }
            None => crate::backups::edit_note(&dir.join(WHO_FILE), |map: &mut BTreeMap<String, Tag>| {
                let t = map.entry(f.name.clone()).or_default();
                t.mark = t.mark.take().or(mark);
            }),
        }
    }
}

/// What a save of `root` on this thread is made as now: the player's own
/// (with its batch), or None for a friend's sync or a quiet save.
pub(crate) fn own_batch(root: &Path) -> Option<String> {
    settings_tag(root).filter(|t| t.who.is_you()).map(|t| t.batch)
}

/// Who changed an instance's settings in the save running on `root` on this
/// thread, as a group copy shares them: you (also History's Undo, marked so),
/// a friend's sync, or nobody's (a quiet scope: None).
fn settings_tag(root: &Path) -> Option<Tag> {
    let r = norm(root);
    SCOPES.with(|v| {
        let v = v.borrow();
        let Some(s) = v.iter().rev().find(|s| s.root == r) else { return Some(Tag::default()) };
        if s.undo {
            return Some(Tag { who: Who::you(), batch: s.batch.clone(), undo: true, ..Tag::default() });
        }
        if s.quiet {
            return None;
        }
        let who = if s.all { s.default.clone().unwrap_or_default() } else { Who::you() };
        Some(Tag { who, batch: s.batch.clone(), ..Tag::default() })
    })
}

/// Notes in History that a friend's Java setting reached this copy
/// ([`Did::Java`]): `what` is `args`, `memory` or `version`, `name` what
/// the player calls it, `before` the value to put back, `says` the line
/// under it.
pub fn note_java(root: &Path, what: &str, name: &str, before: &str, says: &str, who: &Who) -> std::io::Result<()> {
    let dir = root.join(crate::sync::BACKUP_DIR).join(crate::time::now().to_string());
    fs::create_dir_all(&dir)?;
    let mut all = read_records(&dir);
    let addon = Addon { name: name.to_string(), file_name: before.to_string(), ..Default::default() };
    all.push(Record { did: Did::Java, key: format!("java:{what}"), addon, who: who.clone(), batch: String::new(), via: String::new(), note: says.to_string(), put: false, mark: None, back: false, row: String::new() });
    fs::write(dir.join(RECORDS_FILE), serde_json::to_vec_pretty(&all).unwrap_or_default())
}

/// Starts the key of a pack added into a folder of its own (a world's
/// `datapacks/`, Paxi's), or of a file with no entry that was put back,
/// followed by its path inside the instance: the instance doesn't list
/// those, so History can't find them by mod.
pub const PACK_KEY: &str = "pack:";

/// Notes in History that the pack at `path` was added, as a mod install is.
pub(crate) fn note_pack_added(root: &Path, path: &Path, m: &crate::cf::Mod, f: &crate::cf::File, class: u32) {
    if !recording() {
        return;
    }
    let (Ok(rel), Some(t)) = (path.strip_prefix(root), settings_tag(root)) else { return };
    let addon = Addon {
        name: m.name.clone(),
        file_name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        project_id: m.id,
        file_id: f.id,
        class_id: class,
        enabled: true,
        mr_project: m.modrinth.clone().unwrap_or_default(),
        mr_version: f.modrinth.as_ref().map(|v| v.version_id.clone()).unwrap_or_default(),
        source: f.source.as_ref().map(|s| s.source.clone()),
        ..Default::default()
    };
    let key = format!("{PACK_KEY}{}", rel.to_string_lossy().replace('\\', "/"));
    write_records(root, vec![Record { did: Did::Added, key, addon, who: t.who, batch: t.batch, via: String::new(), note: String::new(), put: true, mark: None, back: false, row: String::new() }]);
}

/// Notes in History that a removed file is back at `path` (`addon`: its
/// entry, when it has one). The removal's own entry goes with the copy it
/// held, so without this nothing said what happened. Only for a file that
/// takes no other's place: a swap shows as the file it set aside. Its Undo
/// takes the file out again. Nothing inside [`quiet`]: a change that failed
/// and is taken back never happened.
pub(crate) fn note_put_back(root: &Path, path: &Path, addon: Option<&Addon>) {
    let r = norm(root);
    if !recording() || SCOPES.with(|v| v.borrow().iter().any(|s| s.root == r && s.quiet && !s.undo)) {
        return;
    }
    // Somewhere outside the instance (a shared pack folder): not its History.
    let Ok(rel) = path.strip_prefix(root) else { return };
    let rel = rel.to_string_lossy().replace('\\', "/");
    let rel = rel.trim_end_matches(".disabled");
    let file = rel.rsplit('/').next().unwrap_or(rel).to_string();
    let t = tag_for_file(root, &file);
    let mark = addon.and_then(|a| mark_of_addon(root, a)).or(t.mark);
    let (key, addon) = match addon {
        Some(a) => (crate::groupkey::addon_key(a), a.clone()),
        None => (format!("{PACK_KEY}{rel}"), Addon { name: file.clone(), file_name: file, enabled: true, ..Default::default() }),
    };
    write_records(root, vec![Record { did: Did::Added, key, addon, who: t.who, batch: t.batch, via: String::new(), note: String::new(), put: true, mark, back: true, row: String::new() }]);
}

/// The batch of the Undo running on `root` on this thread, if one is.
fn undo_batch(root: &Path) -> Option<String> {
    let r = norm(root);
    SCOPES.with(|v| v.borrow().iter().rev().find(|s| s.root == r).filter(|s| s.undo).map(|s| s.batch.clone()))
}

/// Marks a mod (by key, and its file when known) as changed by `who` in
/// the innermost scope on this thread. Nothing without one.
pub fn claim(key: &str, file: Option<&str>, who: &Who) {
    SCOPES.with(|v| {
        if let Some(s) = v.borrow_mut().last_mut() {
            if !key.is_empty() {
                s.keys.insert(key.to_string(), who.clone());
            }
            if let Some(f) = file.filter(|f| !f.is_empty()) {
                s.files.insert(base(f), who.clone());
            }
        }
    });
}

/// The action behind a file that arrives later (a website-only download
/// the player's browser or Hopper's download window brings in, long after
/// the task that asked for it ended). Kept with the waiting file, so it
/// lands as part of that action: same person, same History row, same Undo.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Asked {
    pub who: Who,
    /// The action's batch; empty when it noted nothing ([`Self::quiet`]).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub batch: String,
    /// Nobody's change to note (a new instance's first mods).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
    /// History's Undo put it back.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub undo: bool,
    /// The mark that Undo puts back once the file is in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mark: Option<MarkWas>,
}

/// Who asked, on this thread, for the mod `key` / `file` in `root` that
/// is about to be left waiting for a download. Resolved like a change in
/// the same moment ([`tag_for_addon`]); `None` when no action did (the
/// player's own add, which stays "You").
pub fn asked_by(root: &Path, key: &str, file: &str) -> Option<Asked> {
    let r = norm(root);
    SCOPES.with(|v| {
        let v = v.borrow();
        let s = v.iter().rev().find(|s| s.root == r)?;
        if s.quiet {
            return Some(Asked { who: Who::you(), batch: s.batch.clone(), quiet: true, undo: s.undo, mark: s.back.clone() });
        }
        let who = s.keys.get(key).filter(|_| !key.is_empty()).or_else(|| s.files.get(&base(file))).cloned().or_else(|| s.all.then(|| s.default.clone().unwrap_or_default()))?;
        Some(Asked { who, batch: s.batch.clone(), ..Asked::default() })
    })
}

/// [`Asked`] by `who` as part of the innermost scope on `root` (its batch),
/// for a request made where no scope was up. `None` without a scope.
pub fn asked_as(root: &Path, who: &Who) -> Option<Asked> {
    let r = norm(root);
    SCOPES.with(|v| v.borrow().iter().rev().find(|s| s.root == r && !s.quiet).map(|s| Asked { who: who.clone(), batch: s.batch.clone(), ..Asked::default() }))
}

/// The file `asked` for arrives, on this thread, until the guard drops:
/// whatever it changes is that action's own, in its batch.
pub fn arrive(root: &Path, asked: &Asked) -> Guard {
    push(Scope {
        root: norm(root),
        batch: asked.batch.clone(),
        default: Some(asked.who.clone()),
        all: true,
        quiet: asked.quiet,
        undo: asked.undo,
        ..Scope::default()
    })
}

/// Until dropped, everything this thread changes in the innermost scope
/// is its own, claimed or not: a pack update a follow runs, which changes
/// whatever the pack's new version changes.
pub fn own_all() -> OwnAll {
    SCOPES.with(|v| {
        if let Some(s) = v.borrow_mut().last_mut() {
            s.all = true;
        }
    });
    OwnAll(())
}

pub struct OwnAll(());

impl Drop for OwnAll {
    fn drop(&mut self) {
        SCOPES.with(|v| {
            if let Some(s) = v.borrow_mut().last_mut() {
                s.all = false;
            }
        });
    }
}

/// [`claim`] for an entry, as the scope's own.
pub fn claim_addon(a: &Addon) {
    let who = SCOPES.with(|v| v.borrow().last().and_then(|s| s.default.clone())).unwrap_or_default();
    claim(&crate::groupkey::addon_key(a), Some(&a.file_name), &who);
}

/// [`claim`] by key alone, as the scope's own.
pub fn claim_key(key: &str) {
    let who = SCOPES.with(|v| v.borrow().last().and_then(|s| s.default.clone())).unwrap_or_default();
    claim(key, None, &who);
}

/// Who set `file` aside in `root` just now, and its batch.
pub(crate) fn tag_for_file(root: &Path, file: &str) -> Tag {
    let r = norm(root);
    let f = base(file);
    SCOPES.with(|v| {
        let v = v.borrow();
        // Undo's own scope is innermost while it puts a file back.
        let undo = v.iter().rev().find(|s| s.root == r).is_some_and(|s| s.quiet);
        let mark = v.iter().rev().filter(|s| s.root == r).flat_map(|s| &s.marks).find(|(file, _)| *file == f).map(|(_, m)| m.clone());
        let Some(s) = v.iter().rev().find(|s| s.root == r && !s.quiet) else { return Tag { undo, mark, ..Tag::default() } };
        let mine = |who: Who| Tag { who, batch: s.batch.clone(), undo, mark: mark.clone(), ..Tag::default() };
        if let Some(w) = s.files.get(&f) {
            return mine(w.clone());
        }
        match &s.default {
            Some(w) => mine(w.clone()),
            None => Tag { undo, mark: mark.clone(), ..Tag::default() },
        }
    })
}

/// The mark of `a` before the work running on `root` on this thread touched it.
fn mark_of_addon(root: &Path, a: &Addon) -> Option<MarkWas> {
    let r = norm(root);
    SCOPES.with(|v| v.borrow().iter().rev().filter(|s| s.root == r).flat_map(|s| &s.marks).find(|(_, m)| crate::groupkey::is_addon(a, &m.key)).map(|(_, m)| m.clone()))
}

/// Who changed the mod `a` in `root` just now; None when it isn't
/// recorded (Undo).
fn tag_for_addon(root: &Path, a: &Addon) -> Option<Tag> {
    let r = norm(root);
    SCOPES.with(|v| {
        let v = v.borrow();
        let Some(s) = v.iter().rev().find(|s| s.root == r) else { return Some(Tag::default()) };
        if s.quiet {
            return None;
        }
        let mine = |who: Who| Some(Tag { who, batch: s.batch.clone(), ..Tag::default() });
        if let Some(w) = s.keys.get(&crate::groupkey::addon_key(a)).or_else(|| s.files.get(&base(&a.file_name))) {
            return mine(w.clone());
        }
        if s.all {
            return mine(s.default.clone().unwrap_or_default());
        }
        // Not this sync's change: yours, made meanwhile.
        Some(Tag::default())
    })
}

#[cfg(test)]
thread_local! {
    static RECORD_IN_TESTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Tests that check records turn them on; other tests' saves don't write
/// History folders they would count.
#[cfg(test)]
pub(crate) fn record_in_tests() {
    RECORD_IN_TESTS.with(|c| c.set(true));
}

pub(crate) fn recording() -> bool {
    #[cfg(test)]
    {
        RECORD_IN_TESTS.with(|c| c.get())
    }
    #[cfg(not(test))]
    {
        true
    }
}

/// The record-only changes from `old` to `new`: mods added, turned on or
/// turned off. A mod is the same one by key or by file name, so an entry
/// that only got identified (bare to CurseForge) isn't "added", nor is one
/// for a jar that was already there ([`Addon::found`]).
pub fn diff(old: &[Addon], new: &[Addon]) -> Vec<(Did, Addon)> {
    let by_key: HashMap<String, &Addon> = old.iter().map(|a| (crate::groupkey::addon_key(a), a)).collect();
    let by_file: HashMap<String, &Addon> = old.iter().map(|a| (base(&a.file_name), a)).collect();
    let mut out = Vec::new();
    for n in new {
        let o = by_key.get(&crate::groupkey::addon_key(n)).or_else(|| by_file.get(&base(&n.file_name)));
        match o {
            // Only a name put to a jar already there.
            None if n.found => {}
            None => out.push((Did::Added, n.clone())),
            Some(o) if o.enabled != n.enabled => out.push((if n.enabled { Did::On } else { Did::Off }, n.clone())),
            Some(_) => {}
        }
    }
    out
}

/// Notes in History what saving `new` over `old` (as on disk) adds or
/// switches. Called by [`Instance::save`]. A brand-new instance (`old`
/// None) notes nothing: its first mods aren't changes.
pub(crate) fn note_save(old: Option<&Instance>, new: &Instance) {
    if !recording() {
        return;
    }
    // A group copy's tick waits for the app to read this save in.
    crate::synccore::local::note_disk(new);
    let Some(old) = old else { return };
    note_marks(old, new);
    crate::synccore::local::note_pack_moved(old, new, own_batch(&new.root));
    note_swaps(&old.addons, &new.addons, &new.root);
    for o in removed(&old.addons, &new.addons) {
        crate::backups::note_removed(&new.root, o);
    }
    let pack_still = old.pack == new.pack && !crate::synccore::local::is_pack_moving(&new.root);
    // A mod kept "Only on this PC" (marked before or by this save, as
    // "Install for me only" does) is never a change for friends. Checked
    // here and not when the edits are taken: the app's copy of the
    // instance may not list a just-installed mod yet.
    let kept = |a: &Addon| crate::onlyhere::is_kept(new, a) || crate::onlyhere::is_kept(old, a);
    // A group copy also keeps what the player did as sync records; a friend's
    // sync (another `Who`) stays out of it. History's Undo is the player's
    // too, and travels as an undo so friends follow it.
    crate::synccore::local::note_settings(&new.root, &old.settings, &new.settings, settings_tag(&new.root));
    crate::synccore::local::note_versions(&new.root, old, new, settings_tag(&new.root));
    match undo_batch(&new.root) {
        Some(batch) => crate::synccore::local::note_save_as(
            &new.root,
            &old.addons,
            &new.addons,
            |a| (!kept(a)).then(|| batch.clone()),
            crate::synccore::Why::undo_of_last(),
            pack_still,
        ),
        None => crate::synccore::local::note_save(
            &new.root,
            &old.addons,
            &new.addons,
            |a| tag_for_addon(&new.root, a).filter(|t| t.who.is_you() && !kept(a)).map(|t| t.batch),
            pack_still,
        ),
    }
    let changes = diff(&old.addons, &new.addons);
    if changes.is_empty() {
        return;
    }
    let recs: Vec<Record> = changes
        .into_iter()
        .filter_map(|(did, a)| {
            let t = tag_for_addon(&new.root, &a)?;
            let via = if did == Did::Added { via_of(&new.root, &a.file_name) } else { String::new() };
            let mark = mark_of_addon(&new.root, &a);
            Some(Record { did, key: crate::groupkey::addon_key(&a), addon: a, who: t.who, batch: t.batch, via, note: String::new(), put: true, mark, back: false, row: String::new() })
        })
        .collect();
    write_records(&new.root, recs);
}

/// Adds `recs` to this second's History folder of `root`.
fn write_records(root: &Path, mut recs: Vec<Record>) {
    if recs.is_empty() {
        return;
    }
    let row = row_of(root);
    recs.iter_mut().for_each(|r| r.row = row.clone());
    let dir = root.join(crate::sync::BACKUP_DIR).join(crate::time::now().to_string());
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let p = dir.join(RECORDS_FILE);
    let mut all = read_records(&dir);
    all.extend(recs);
    let _ = fs::write(&p, serde_json::to_vec_pretty(&all).unwrap_or_default());
    crate::retention::schedule(root);
}

/// Notes that undoing (or redoing) the History row of `f` switched its mod on
/// or off: nothing is set aside for that, and the row needs it to go the
/// other way again ([`crate::undone`]). Joins the row of the [`batch`]
/// around it, if there is one.
pub(crate) fn note_switched_back(inst: &Instance, f: &crate::backups::Saved) {
    use crate::backups::Change;
    let (did, on) = match f.change {
        Change::TurnedOff => (Did::On, true),
        Change::TurnedOn => (Did::Off, false),
        _ => return,
    };
    if !recording() || row_of(&inst.root).is_empty() {
        return;
    }
    // A file noted as "turned on" left the swapped file aside: that is enough.
    let Some((_, key)) = f.record.clone() else { return };
    let Some(a) = inst.addons.iter().find(|a| a.enabled == on && crate::groupkey::addon_key(a) == key) else { return };
    let t = tag_for_file(&inst.root, &a.file_name);
    write_records(&inst.root, vec![Record { did, key, addon: a.clone(), who: t.who, batch: t.batch, via: String::new(), note: String::new(), put: false, mark: None, back: false, row: String::new() }]);
}

/// Notes the Java setting `key` as it is (`now`) before an Undo or Redo of its
/// History row replaces it, so the row can go the other way again.
pub(crate) fn note_java_back(root: &Path, key: &str, name: &str, now: &str) {
    if row_of(root).is_empty() {
        return;
    }
    let addon = Addon { name: name.to_string(), file_name: now.to_string(), ..Default::default() };
    write_records(root, vec![Record { did: Did::Java, key: key.to_string(), addon, who: doer(root), batch: String::new(), via: String::new(), note: "Put back from History".into(), put: false, mark: None, back: false, row: String::new() }]);
}

/// The mods whose file changed from `old` to `new` (an update, a roll back,
/// another version picked): same mod by key, another file name. Pairs each
/// with its set-aside file in History, which then says what the swap was.
pub(crate) fn note_swaps(old: &[Addon], new: &[Addon], root: &Path) {
    let swaps = swapped(old, new);
    for (o, n) in swaps {
        crate::backups::note_swap(root, o, n);
    }
}

/// [`note_swaps`]' pairs: (the entry before, the entry after).
fn swapped<'a>(old: &'a [Addon], new: &'a [Addon]) -> Vec<(&'a Addon, &'a Addon)> {
    // Every save runs this on the UI thread: comparing each entry with
    // every other one took ~25 ms on a 600-mod pack, so look names up.
    let olds: HashSet<String> = old.iter().map(|a| base(&a.file_name)).collect();
    let news: HashSet<String> = new.iter().map(|a| base(&a.file_name)).collect();
    // The new files by mod, the first one listed winning.
    let mut fresh: HashMap<String, &Addon> = HashMap::new();
    for n in new.iter().filter(|n| !olds.contains(&base(&n.file_name))) {
        fresh.entry(crate::groupkey::addon_key(n)).or_insert(n);
    }
    if fresh.is_empty() {
        return Vec::new();
    }
    old.iter()
        .filter(|o| !news.contains(&base(&o.file_name)))
        .filter_map(|o| Some((o, *fresh.get(&crate::groupkey::addon_key(o))?)))
        .collect()
}

/// The entries of `old` that `new` no longer has, by key or by file.
fn removed<'a>(old: &'a [Addon], new: &[Addon]) -> Vec<&'a Addon> {
    // Every save runs this: keys are worked out only when a file went.
    let files: HashSet<String> = new.iter().map(|a| base(&a.file_name)).collect();
    let gone: Vec<&Addon> = old.iter().filter(|o| !files.contains(&base(&o.file_name))).collect();
    if gone.is_empty() {
        return gone;
    }
    let keys: HashSet<String> = new.iter().map(crate::groupkey::addon_key).collect();
    gone.into_iter().filter(|o| !keys.contains(&crate::groupkey::addon_key(o))).collect()
}

/// A History folder's record-only entries.
pub fn read_records(dir: &Path) -> Vec<Record> {
    fs::read(dir.join(RECORDS_FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Drops one record (undone): `did` of the mod `key`. The folder goes
/// when nothing else is in it.
pub fn forget_record(dir: &Path, key: &str, did: Did) {
    let mut all = read_records(dir);
    let Some(i) = all.iter().position(|r| r.key == key && r.did == did) else { return };
    all.remove(i);
    if all.is_empty() {
        let _ = fs::remove_file(dir.join(RECORDS_FILE));
        crate::backups::drop_if_empty(dir);
    } else {
        let _ = fs::write(dir.join(RECORDS_FILE), serde_json::to_vec_pretty(&all).unwrap_or_default());
    }
}

/// Notes who set `saved` aside (a file in the History folder `dir` of the
/// instance at `root`). With no scope up it notes "You": folders from
/// before this have no note at all and read as before, with no name.
pub(crate) fn note_set_aside(root: &Path, dir: &Path, saved: &Path, original: &str) {
    let name = original.rsplit(['/', '\\']).next().unwrap_or(original);
    let tag = Tag { row: row_of(root), ..tag_for_file(root, name) };
    let key = saved.file_name().unwrap_or_default().to_string_lossy().into_owned();
    crate::backups::edit_note(&dir.join(WHO_FILE), |map: &mut BTreeMap<String, Tag>| {
        map.insert(key, tag);
    });
}

/// A History folder's who-notes, by saved file name.
pub fn read_tags(dir: &Path) -> BTreeMap<String, Tag> {
    fs::read(dir.join(WHO_FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// The root of the instance a History folder (`<root>/.hopper-backups/<time>`) belongs to.
pub(crate) fn root_of(dir: &Path) -> Option<PathBuf> {
    let mut p = dir;
    while let Some(parent) = p.parent() {
        if p.file_name().is_some_and(|n| n == crate::sync::BACKUP_DIR) {
            return Some(parent.to_path_buf());
        }
        p = parent;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addon(file: &str, project: u64, on: bool) -> Addon {
        Addon { file_name: file.into(), project_id: project, enabled: on, name: file.into(), ..Default::default() }
    }

    #[test]
    fn diff_finds_adds_and_switches_only() {
        let old = vec![addon("a.jar", 1, true), addon("b.jar", 2, true), addon("c.jar", 0, true), addon("gone.jar", 4, true)];
        let new = vec![
            addon("a-2.jar", 1, true),  // updated: set aside, not a record
            addon("b.jar", 2, false),   // turned off
            addon("c.jar", 33, true),   // identified since: the same mod
            addon("d.jar", 5, true),    // added
        ];
        let got: Vec<(Did, String)> = diff(&old, &new).into_iter().map(|(d, a)| (d, a.file_name)).collect();
        assert_eq!(got, vec![(Did::Off, "b.jar".into()), (Did::Added, "d.jar".into())]);
    }

    #[test]
    fn a_new_file_for_the_same_mod_is_a_swap() {
        let src = |file: &str| {
            let mut a = addon(file, 7, true);
            a.source = Some(crate::sources::ModSource { url: "o/r".into(), pattern: "r-#.jar".into(), ..Default::default() });
            a
        };
        let old = vec![src("r-5.1.0.jar"), addon("other.jar", 3, true)];
        let new = vec![src("r-5.0.4.jar"), addon("other.jar", 3, true)];
        let s = swapped(&old, &new);
        assert_eq!(s.len(), 1);
        assert_eq!((s[0].0.file_name.as_str(), s[0].1.file_name.as_str()), ("r-5.1.0.jar", "r-5.0.4.jar"));
        // Same file turned off: not a swap. A mod that's simply gone: not one.
        assert!(swapped(&old, &[src("r-5.1.0.jar.disabled"), addon("other.jar", 3, true)]).is_empty());
        assert!(swapped(&old, &[addon("other.jar", 3, true)]).is_empty());
    }

    #[test]
    fn a_swap_in_a_big_pack_is_found_among_the_rest() {
        let mut old: Vec<Addon> = (0..2000).map(|i| addon(&format!("m{i}.jar"), 1000 + i, true)).collect();
        let mut new = old.clone();
        new.remove(5);
        new.push(addon("m5-new.jar", 1005, true));
        new.push(addon("m5-newer.jar", 1005, true));
        old.push(addon("gone.jar", 9, true));
        let s = swapped(&old, &new);
        let got: Vec<(&str, &str)> = s.iter().map(|(o, n)| (o.file_name.as_str(), n.file_name.as_str())).collect();
        // The first new file of the mod is the one it was swapped for.
        assert_eq!(got, vec![("m5.jar", "m5-new.jar")]);
    }

    #[test]
    fn a_sync_owns_only_what_it_claims() {
        let root = Path::new("C:/x/Pack");
        let mia = Who::friend("Mia", "mb1", "g1", "");
        let _g = begin(root, None);
        claim("p:1", Some("sodium.jar"), &mia);
        let t = tag_for_addon(root, &addon("sodium.jar", 1, false)).unwrap();
        assert_eq!(t.who, mia);
        assert!(!t.batch.is_empty());
        // Changed in the same moment but not by the sync: yours.
        let t = tag_for_addon(root, &addon("jei.jar", 2, false)).unwrap();
        assert!(t.who.is_you() && t.batch.is_empty());
        // Another instance: not this scope's.
        assert_eq!(tag_for_addon(Path::new("C:/x/Other"), &addon("sodium.jar", 1, false)).unwrap(), Tag::default());
        assert_eq!(tag_for_file(root, "Sodium.jar.disabled").who, mia);
    }

    #[test]
    fn a_bulk_action_is_one_batch_and_undo_is_quiet() {
        let root = Path::new("C:/x/Pack");
        let a = {
            let _g = batch(root, Who::you());
            let a = tag_for_addon(root, &addon("a.jar", 1, true)).unwrap();
            let b = tag_for_addon(root, &addon("b.jar", 2, true)).unwrap();
            assert_eq!(a.batch, b.batch);
            a
        };
        assert!(!a.batch.is_empty());
        // Scope over: the next change is a row of its own.
        assert_eq!(tag_for_addon(root, &addon("a.jar", 1, true)).unwrap().batch, "");
        let _q = quiet(root);
        assert_eq!(tag_for_addon(root, &addon("a.jar", 1, true)), None);
        // What Undo sets aside is marked as its own, for History to say so.
        assert!(tag_for_file(root, "a.jar").undo);
        drop(_q);
        assert!(!tag_for_file(root, "a.jar").undo);
    }

    #[test]
    fn a_jar_deleted_outside_hopper_is_not_a_removal_of_yours() {
        record_in_tests();
        let root = instance("outside");
        crate::synccore::local::watch(&root);
        fs::remove_file(root.join("mods/b.jar")).unwrap();
        // Loading forgets the missing jar, without a record for a group.
        let inst = crate::instances::load(&root).unwrap();
        assert!(!inst.addons.iter().any(|a| a.file_name == "b.jar"));
        assert!(crate::synccore::local::take(&root).is_empty());
        // A removal in Hopper still is one.
        let mut inst = inst;
        inst.addons.clear();
        inst.save().unwrap();
        assert_eq!(crate::synccore::local::take(&root).len(), 1);
        crate::synccore::local::unwatch(&root);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_mod_kept_only_here_is_never_a_change_for_the_group() {
        record_in_tests();
        let root = instance("kept-quiet");
        crate::synccore::local::watch(&root);
        let mut inst = crate::instances::load(&root).unwrap();
        // "Install for me only": marked first, then the file comes in.
        crate::onlyhere::mark_projects(&mut inst, &[(7, "C".into())]);
        inst.save().unwrap();
        fs::write(root.join("mods/c.jar"), "c").unwrap();
        inst.addons.push(Addon { file_name: "c.jar".into(), project_id: 7, enabled: true, name: "C".into(), ..Default::default() });
        inst.save().unwrap();
        assert!(crate::synccore::local::take(&root).is_empty());
        // Turning it off or removing it stays here too.
        inst.addons[2].enabled = false;
        inst.save().unwrap();
        inst.addons.pop();
        inst.save().unwrap();
        assert!(crate::synccore::local::take(&root).is_empty());
        // A mod that isn't kept still is a change.
        inst.addons.retain(|a| a.file_name != "b.jar");
        inst.save().unwrap();
        assert_eq!(crate::synccore::local::take(&root).len(), 1);
        crate::synccore::local::unwatch(&root);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_undo_in_a_group_copy_is_the_players_change_to_share() {
        record_in_tests();
        let root = instance("undo-shares");
        crate::synccore::local::watch(&root);
        let mut inst = crate::instances::load(&root).unwrap();
        {
            // History's Undo puts an older file of A back.
            let _u = undoing(&root);
            fs::write(root.join("mods/a-old.jar"), "a").unwrap();
            inst.addons[0].file_name = "a-old.jar".into();
            inst.addons[0].file_id = 9;
            inst.save().unwrap();
            // It notes nothing new in History's own records.
            assert_eq!(tag_for_addon(&root, &inst.addons[0]), None);
        }
        let edits = crate::synccore::local::take(&root);
        assert_eq!(edits.len(), 1, "{edits:?}");
        assert_eq!(edits[0].key, crate::synccore::Key::Mod("cf:5".into()));
        assert_eq!(edits[0].now, crate::synccore::Value::File { file: "cf:9".into(), on: true });
        assert_eq!(edits[0].why, crate::synccore::Why::undo_of_last());
        assert!(!edits[0].batch.is_empty());
        // A quiet change (a new instance's first mods) still shares nothing.
        {
            let _q = quiet(&root);
            inst.addons[1].enabled = false;
            inst.save().unwrap();
        }
        assert!(crate::synccore::local::take(&root).is_empty());
        crate::synccore::local::unwatch(&root);
        let _ = fs::remove_dir_all(&root);
    }

    /// The player's own change of the Java arguments or memory is shared;
    /// a friend's (saved in their scope) and a quiet one are not; Undo's is,
    /// as an undo.
    #[test]
    fn your_java_settings_are_shared_a_friends_and_quiet_ones_are_not() {
        use crate::synccore::{Key, Value, Why, local};
        record_in_tests();
        let root = instance("java-settings");
        local::watch(&root);
        let mut inst = crate::instances::load(&root).unwrap();
        inst.settings.memory_mb = 6144;
        inst.settings.java_args = "-Xmx6G -XX:+UseZGC".into();
        inst.save().unwrap();
        let edits = local::take(&root);
        let got: Vec<(&Key, &Value)> = edits.iter().map(|e| (&e.key, &e.now)).collect();
        assert_eq!(got, vec![(&Key::JvmArgs, &Value::Text("-XX:+UseZGC".into())), (&Key::Memory, &Value::Text("-/6144".into()))]);
        assert!(edits.iter().all(|e| e.why == Why::Player));
        // Only the memory moved (the slider): no arguments change for friends.
        inst.settings.memory_mb = 8192;
        inst.settings.java_args = "-Xmx8G -XX:+UseZGC".into();
        inst.save().unwrap();
        let keys: Vec<Key> = local::take(&root).into_iter().map(|e| e.key).collect();
        assert_eq!(keys, vec![Key::Memory]);
        // A friend's, saved by the sync in their scope.
        {
            let _s = begin(&root, Some(Who::friend("Mia", "mb1", "g1", "")));
            let _all = own_all();
            inst.settings.java_args = "-Xmx8G -XX:+UseG1GC".into();
            inst.save().unwrap();
        }
        assert!(local::take(&root).is_empty());
        {
            let _q = quiet(&root);
            inst.settings.java_path = "C:/nowhere/java.exe".into();
            inst.save().unwrap();
        }
        assert!(local::take(&root).is_empty());
        {
            let _u = undoing(&root);
            inst.settings.java_args = "-Xmx8G -XX:+UseZGC".into();
            inst.save().unwrap();
        }
        let edits = local::take(&root);
        assert_eq!(edits.len(), 1, "{edits:?}");
        assert_eq!((edits[0].key.clone(), edits[0].why.clone()), (Key::JvmArgs, Why::undo_of_last()));
        local::unwatch(&root);
        let _ = fs::remove_dir_all(&root);
    }

    /// A website-only mod the action `by` asks for: waiting in the
    /// instance's list, with the bytes it will arrive as.
    fn website_mod(root: &Path, project: u64, body: &[u8]) -> crate::modpack::Pending {
        let file_name = format!("web-{project}.jar");
        let addon = Addon { project_id: project, file_id: project * 10, file_name: file_name.clone(), name: format!("Web {project}"), enabled: true, ..Default::default() };
        let p = crate::modpack::Pending {
            name: addon.name.clone(),
            file_name,
            folder: "mods".into(),
            project_id: project,
            file_id: project * 10,
            size: body.len() as u64,
            sha1: crate::modrinth::sha1(body),
            addon: Some(addon),
            ..Default::default()
        };
        crate::modpack::add_pending(root, &[p.clone()]).unwrap();
        crate::modpack::pending_downloads(&crate::instances::load(root).unwrap()).into_iter().find(|q| q.project_id == project).unwrap()
    }

    /// The browser's save of a pending file into `dl`.
    fn arrives_in(dl: &Path, p: &crate::modpack::Pending, body: &[u8]) {
        fs::create_dir_all(dl).unwrap();
        fs::write(dl.join(&p.file_name), body).unwrap();
    }

    /// The reported bug: the mods whose authors only allow the website came
    /// in later (out of order, after the follow's task had ended, from another
    /// thread) and read "You added X", each with its own Undo. They belong to
    /// the follow that asked: its friend, its batch, one Undo all. A website-only
    /// mod the player added on their own stays theirs.
    #[test]
    fn website_only_mods_arriving_late_belong_to_the_follow_that_asked() {
        record_in_tests();
        let root = instance("late-follow");
        let dl = root.join("Downloads");
        let robin = Who::friend("Robin", "mb2", "", "All the Mods 10");
        let bodies: [(u64, &[u8]); 3] = [(101, b"one"), (102, b"two!"), (103, b"three")];
        let before_batch;
        // The follow: a mod it can download, and three it can't.
        let waiting: Vec<_> = {
            let _s = begin(&root, Some(robin.clone()));
            crate::actor::claim_key("p:7");
            let mut inst = crate::instances::load(&root).unwrap();
            fs::write(root.join("mods/c.jar"), "c").unwrap();
            inst.addons.push(Addon { project_id: 7, file_name: "c.jar".into(), name: "C".into(), enabled: true, ..Default::default() });
            inst.save().unwrap();
            before_batch = entries(&root).into_iter().find(|f| f.title() == "C").map(|f| f.batch).unwrap();
            bodies.iter().map(|(p, b)| {
                claim_key(&format!("p:{p}"));
                website_mod(&root, *p, b)
            }).collect()
        };
        assert!(!before_batch.is_empty());
        assert!(waiting.iter().all(|p| p.asked.as_ref().is_some_and(|a| a.who == robin && a.batch == before_batch)));
        // The player's own website-only add, later and unrelated.
        let mine = website_mod(&root, 104, b"mine");
        assert_eq!(mine.asked, None);
        // The list is on disk, so it survives a restart.
        let reread = crate::modpack::pending_downloads(&crate::instances::load(&root).unwrap());
        assert_eq!(reread.iter().filter(|p| p.asked.is_some()).count(), 3);

        // They arrive from another thread, out of order, one at a time.
        let order: [(usize, &[u8]); 4] = [(2, b"three"), (3, b"mine"), (0, b"one"), (1, b"two!")];
        for (i, body) in order {
            let p = if i == 3 { mine.clone() } else { waiting[i].clone() };
            arrives_in(&dl, &p, body);
            let (root, dl) = (root.clone(), dl.clone());
            std::thread::spawn(move || {
                record_in_tests();
                let mut inst = crate::instances::load(&root).unwrap();
                crate::modpack::place_downloads(&mut inst, &dl).unwrap();
            })
            .join()
            .unwrap();
        }
        let inst = crate::instances::load(&root).unwrap();
        for (p, _) in bodies {
            assert!(inst.addons.iter().any(|a| a.project_id == p) && root.join(format!("mods/web-{p}.jar")).is_file());
        }
        assert!(crate::modpack::pending_downloads(&inst).is_empty());

        let sets = crate::backups::history(&root);
        // The follow is one set: its own mod and the three that came later.
        let follow = sets.iter().find(|s| s.files.iter().any(|f| f.title() == "C")).unwrap();
        let mut names: Vec<String> = follow.files.iter().map(|f| f.title()).collect();
        names.sort();
        assert_eq!(names, ["C", "Web 101", "Web 102", "Web 103"]);
        assert!(follow.files.iter().all(|f| f.who.as_ref() == Some(&robin) && f.batch == before_batch), "{:?}", follow.files);
        assert_eq!(follow.headline().as_deref(), Some("Updated from Robin's All the Mods 10"));
        // The player's own one is a row of theirs, and nothing says "You added" for the rest.
        let yours: Vec<_> = sets.iter().flat_map(|s| &s.files).filter(|f| f.who.as_ref().is_some_and(Who::is_you)).collect();
        assert_eq!(yours.len(), 1, "{yours:?}");
        assert_eq!((yours[0].title().as_str(), yours[0].batch.as_str()), ("Web 104", ""));
        // Undo all of the follow takes all four out.
        let mut inst = inst;
        for f in follow.files.clone() {
            crate::undo::undo(&mut inst, &f).unwrap();
        }
        let inst = crate::instances::load(&root).unwrap();
        assert!(!inst.addons.iter().any(|a| matches!(a.project_id, 7 | 101..=103)));
        assert!(inst.addons.iter().any(|a| a.project_id == 104));
        assert!(!crate::backups::history(&root).iter().any(|s| s.files.iter().any(|f| f.who.as_ref() == Some(&robin) && f.change == crate::backups::Change::Added)));
        fs::remove_dir_all(&root).unwrap();
    }

    /// A new instance's first mods aren't changes, so the website-only
    /// mods of its pack, arriving later, aren't either.
    #[test]
    fn website_only_mods_of_a_new_instance_are_nobodys_change() {
        record_in_tests();
        let root = instance("late-new");
        let dl = root.join("Downloads");
        let p = {
            let _q = quiet(&root);
            website_mod(&root, 201, b"first")
        };
        assert!(p.asked.as_ref().is_some_and(|a| a.quiet));
        arrives_in(&dl, &p, b"first");
        let mut inst = crate::instances::load(&root).unwrap();
        crate::modpack::place_downloads(&mut inst, &dl).unwrap();
        assert!(root.join("mods/web-201.jar").is_file());
        assert!(entries(&root).is_empty(), "{:?}", entries(&root));
        fs::remove_dir_all(&root).unwrap();
    }

    /// "Update all" is one row; a file the website held back joins it when
    /// it comes, and a retry outside the run (finishing the pack) keeps that.
    #[test]
    fn a_website_only_update_joins_the_bulk_run_that_asked_for_it() {
        record_in_tests();
        let root = instance("late-bulk");
        let dl = root.join("Downloads");
        let (p, batch) = {
            let g = batch(&root, Who::you());
            let batch = SCOPES.with(|v| v.borrow().last().map(|s| s.batch.clone())).unwrap();
            let p = website_mod(&root, 301, b"newer");
            drop(g);
            (p, batch)
        };
        assert_eq!(p.asked, Some(Asked { who: Who::you(), batch: batch.clone(), ..Default::default() }));
        // Asked again with no action up: still the run's.
        let again = website_mod(&root, 301, b"newer");
        assert_eq!(again.asked, p.asked);
        arrives_in(&dl, &p, b"newer");
        let mut inst = crate::instances::load(&root).unwrap();
        crate::modpack::place_downloads(&mut inst, &dl).unwrap();
        let added = entries(&root).into_iter().find(|f| f.title() == "Web 301").unwrap();
        assert_eq!((added.batch.as_str(), added.who.as_ref().is_some_and(Who::is_you)), (batch.as_str(), true));
        fs::remove_dir_all(&root).unwrap();
    }

    /// The gap: your own pack update or install ran with no action, so a
    /// file the website held back and that arrived later read "You added X"
    /// in a row of its own. It joins the update's row now, after a restart
    /// too, and the row keeps its pack mark.
    #[test]
    fn a_late_website_file_of_your_own_update_joins_its_row() {
        record_in_tests();
        let root = instance("late-own");
        let dl = root.join("Downloads");
        let (p, batch) = {
            // What `modpack::update_any` does around its work.
            let g = ensure_batch(&root, Who::you()).expect("no action up: your own update starts one");
            let batch = SCOPES.with(|v| v.borrow().last().map(|s| s.batch.clone())).unwrap();
            let since = crate::time::now();
            let mut inst = crate::instances::load(&root).unwrap();
            // The update swaps A for a newer file.
            let old = inst.addons.remove(0);
            let new = Addon { file_name: "a-2.jar".into(), ..old.clone() };
            let downloaded = root.join("mods/a-2.jar.part");
            fs::write(&downloaded, "a2").unwrap();
            crate::install::replace_addon(&mut inst, Some(old), new, &downloaded).unwrap();
            inst.save().unwrap();
            // The website holds back B's new version.
            let p = website_mod(&root, 6, b"late");
            crate::backups::mark_pack(&root, since.max(0) as u64, &crate::backups::PackMark::new("The Pack".into(), "2.0".into()));
            drop(g);
            (p, batch)
        };
        assert_eq!(p.asked, Some(Asked { who: Who::you(), batch: batch.clone(), ..Default::default() }));
        // A restart: nothing but the files on disk.
        let reread = crate::modpack::pending_downloads(&crate::instances::load(&root).unwrap());
        assert_eq!(reread[0].asked, p.asked);
        // It arrives days later, from another thread. The update's folders
        // are dated back so the late file can't share one with them.
        let kept = root.join(crate::sync::BACKUP_DIR);
        for e in fs::read_dir(&kept).unwrap().flatten() {
            let when: i64 = e.file_name().to_string_lossy().parse().unwrap();
            fs::rename(e.path(), kept.join((when - 86_400).to_string())).unwrap();
        }
        arrives_in(&dl, &p, b"late");
        let (r2, d2) = (root.clone(), dl.clone());
        std::thread::spawn(move || {
            record_in_tests();
            let mut inst = crate::instances::load(&r2).unwrap();
            crate::modpack::place_downloads(&mut inst, &d2).unwrap();
        })
        .join()
        .unwrap();
        let sets = crate::backups::history(&root);
        let mine: Vec<_> = sets.iter().filter(|s| s.files.iter().any(|f| f.batch == batch)).collect();
        assert_eq!(mine.len(), 1, "the update and its late file are one row: {sets:?}");
        let row = mine[0];
        assert!(row.pack.as_ref().is_some_and(|m| m.name == "The Pack"), "the row keeps its pack mark: {:?}", row.pack);
        assert!(row.files.iter().any(|f| f.name == "b.jar" && f.change == crate::backups::Change::Updated), "{:?}", row.files);
        assert!(row.files.iter().all(|f| f.who.as_ref().is_some_and(Who::is_you) && f.batch == batch), "{:?}", row.files);
        fs::remove_dir_all(&root).unwrap();
    }

    /// An action that is already under way (a friend's sync, a bulk run) keeps
    /// its own name and row; your own install starts one only when none is.
    #[test]
    fn your_own_action_starts_a_row_only_when_none_is_under_way() {
        let root = Path::new("C:/x/Pack");
        {
            let _mia = begin(root, Some(Who::friend("Mia", "mb1", "g1", "")));
            assert!(ensure_batch(root, Who::you()).is_none());
            assert_eq!(tag_for_file(root, "a.jar").who.name, "Mia");
        }
        {
            let _q = quiet(root);
            assert!(ensure_batch(root, Who::you()).is_none(), "a new instance's first mods stay out of History");
        }
        // Another instance's action isn't in its way.
        let _other = begin(Path::new("C:/x/Other"), Some(Who::friend("Mia", "mb1", "g1", "")));
        assert!(ensure_batch(root, Who::you()).is_some());
    }

    /// A mod your install brought along says so, the one that came late too.
    #[test]
    fn a_dependency_of_your_install_is_added_with_the_mod_that_needed_it() {
        record_in_tests();
        let root = instance("via");
        let dl = root.join("Downloads");
        let p = {
            let _g = ensure_batch(&root, Who::you()).unwrap();
            let mut inst = crate::instances::load(&root).unwrap();
            // Create, and a dependency that downloads right away.
            via("flywheel.jar", "Create");
            fs::write(root.join("mods/create.jar"), "c").unwrap();
            fs::write(root.join("mods/flywheel.jar"), "f").unwrap();
            inst.addons.push(Addon { project_id: 7, file_name: "create.jar".into(), name: "Create".into(), enabled: true, ..Default::default() });
            inst.addons.push(Addon { project_id: 8, file_name: "flywheel.jar".into(), name: "Flywheel".into(), enabled: true, ..Default::default() });
            inst.save().unwrap();
            // And one the website holds back.
            via("web-402.jar", "Create");
            website_mod(&root, 402, b"late")
        };
        assert_eq!(p.via, "Create");
        // The note survives a restart and reads back from disk.
        assert_eq!(crate::modpack::pending_downloads(&crate::instances::load(&root).unwrap())[0].via, "Create");
        arrives_in(&dl, &p, b"late");
        let mut inst = crate::instances::load(&root).unwrap();
        crate::modpack::place_downloads(&mut inst, &dl).unwrap();
        let got = entries(&root);
        let of = |name: &str| got.iter().find(|f| f.title() == name).unwrap_or_else(|| panic!("{name} in {got:?}"));
        assert_eq!(of("Flywheel").via, "Create");
        assert_eq!(of("Web 402").via, "Create");
        assert_eq!(of("Create").via, "", "the mod you picked isn't 'with' anything");
        assert!(of("Web 402").detail().starts_with("Added with Create"), "{}", of("Web 402").detail());
        // The panel's JSON and its reader carry it, so a server's History says it too.
        let set = crate::backups::history(&root).into_iter().find(|s| s.files.iter().any(|f| f.title() == "Flywheel")).unwrap();
        let back = crate::backups::Set::from_json(&set.to_json()).unwrap();
        assert!(back.files.iter().any(|f| f.title() == "Flywheel" && f.via == "Create"));
        fs::remove_dir_all(&root).unwrap();
    }

    /// History's "Put back" of a website-only mod runs as an Undo
    /// (`history_view::get_from_website`): the file that arrives later is
    /// put back, not a new add of yours. History says so in one row, and a
    /// group copy shares it as an undo.
    #[test]
    fn a_website_only_mod_put_back_by_undo_arrives_as_the_undo() {
        use crate::synccore::{Why, local};
        record_in_tests();
        let root = instance("late-undo");
        let dl = root.join("Downloads");
        local::watch(&root);
        let p = {
            let _u = undoing(&root);
            website_mod(&root, 403, b"back")
        };
        let asked = p.asked.clone().expect("the Undo asked for it");
        assert!(asked.undo && asked.quiet && !asked.batch.is_empty(), "{asked:?}");
        arrives_in(&dl, &p, b"back");
        let r2 = root.clone();
        let d2 = dl.clone();
        std::thread::spawn(move || {
            record_in_tests();
            let mut inst = crate::instances::load(&r2).unwrap();
            crate::modpack::place_downloads(&mut inst, &d2).unwrap();
        })
        .join()
        .unwrap();
        assert!(root.join("mods/web-403.jar").is_file());
        let said: Vec<_> = entries(&root).iter().filter(|f| f.title() == "Web 403").map(|f| f.verb()).collect();
        assert_eq!(said, ["put back"]);
        let edits = local::take(&root);
        let e = edits.iter().find(|e| e.key == crate::synccore::Key::Mod("cf:403".into())).expect("shared with the group");
        assert_eq!((e.why.clone(), e.batch.clone()), (Why::undo_of_last(), asked.batch));
        local::unwatch(&root);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn waiting_files_from_before_who_asked_still_read() {
        let p: crate::modpack::Pending = serde_json::from_str(r#"{"name":"X","file_name":"x.jar","url":"u"}"#).unwrap();
        assert_eq!(p.asked, None);
        let a = Asked { who: Who::friend("Mia", "mb1", "g1", ""), batch: "b1".into(), quiet: false, undo: true, mark: None };
        let back: Asked = serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
        assert_eq!(back, a);
    }

    #[test]
    fn old_tags_and_records_without_who_still_read() {
        let r: Record = serde_json::from_str(r#"{"did":"Added","key":"p:1","addon":{"file_name":"a.jar"}}"#).unwrap();
        assert!(r.who.is_you() && r.batch.is_empty());
        let t: Tag = serde_json::from_str("{}").unwrap();
        assert_eq!(t, Tag::default());
    }

    /// An instance with a.jar (project 5) and b.jar (project 6), both on.
    fn instance(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("hopper-actor-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("mods")).unwrap();
        fs::write(root.join("mods/a.jar"), "a").unwrap();
        fs::write(root.join("mods/b.jar"), "b").unwrap();
        let v = serde_json::json!({"name": "Test", "format": crate::instances::FORMAT, "addons": [
            {"project_id": 5, "file_name": "a.jar", "name": "A", "enabled": true},
            {"project_id": 6, "file_name": "b.jar", "name": "B", "enabled": true}
        ]});
        fs::write(root.join(crate::instances::HOPPER_FILE), serde_json::to_vec(&v).unwrap()).unwrap();
        root
    }

    fn entries(root: &Path) -> Vec<crate::backups::Saved> {
        crate::backups::history(root).into_iter().flat_map(|s| s.files).collect()
    }

    /// What the "Undo all" buttons of every History row do.
    fn undo_all(root: &Path) {
        let mut inst = crate::instances::load(root).unwrap();
        for f in entries(root).iter().filter(|f| f.change.undoable()) {
            crate::undo::undo(&mut inst, f).unwrap();
        }
    }

    fn added(root: &Path) -> Vec<String> {
        entries(root).iter().filter(|f| f.change == crate::backups::Change::Added).map(|f| f.name.clone()).collect()
    }

    /// Identifying is not adding: "You added 3 mods" with Undo all took the
    /// player's own jars out of the folder.
    #[test]
    fn identifying_a_jar_is_not_adding_it() {
        record_in_tests();
        let root = instance("identify");
        fs::write(root.join("mods/mine.jar"), "m").unwrap();
        let mut inst = crate::instances::load(&root).unwrap();
        // As identify puts a match in.
        let a = Addon { project_id: 7, file_name: "mine.jar".into(), name: "Mine".into(), enabled: true, found: true, ..Default::default() };
        crate::install::put_identified(&mut inst, a);
        inst.save().unwrap();
        assert!(entries(&root).is_empty(), "{:?}", added(&root));
        undo_all(&root);
        assert!(root.join("mods/mine.jar").is_file());
        // Switching it off later is still a change of yours.
        let mut inst = crate::instances::load(&root).unwrap();
        crate::install::set_enabled(&mut inst, 2, false).unwrap();
        undo_all(&root);
        assert!(root.join("mods/mine.jar").is_file());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn switching_an_unlisted_jar_is_in_history() {
        record_in_tests();
        let root = std::env::temp_dir().join(format!("hopper-actor-unlisted-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("mods")).unwrap();
        fs::write(root.join("mods/mine.jar"), "x").unwrap();
        Instance { name: "S".into(), root: root.clone(), format: crate::instances::FORMAT, ..Default::default() }.save().unwrap();
        let mut inst = crate::instances::read_saved(&root).unwrap();
        crate::install::set_enabled_many_later(&mut inst, &["mine.jar".to_string()], false).unwrap();
        assert!(root.join("mods/mine.jar.disabled").is_file());
        let changes: Vec<_> = crate::backups::history(&root).iter().flat_map(|s| &s.files).map(|f| f.change).collect();
        assert_eq!(changes, [crate::backups::Change::TurnedOff]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn curseforges_record_of_a_jar_is_not_adding_it() {
        record_in_tests();
        let root = std::env::temp_dir().join(format!("hopper-actor-cf-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("mods")).unwrap();
        let cf = |mods: &[(u64, &str)]| {
            let list: Vec<_> = mods
                .iter()
                .map(|(id, f)| serde_json::json!({"addonID": id, "name": f, "fileNameOnDisk": f, "isEnabled": true, "categoryClassID": 6, "installedFile": {"id": id, "fileName": f}}))
                .collect();
            serde_json::json!({"name": "CF", "gameVersion": "1.21.1", "installedAddons": list}).to_string()
        };
        fs::write(root.join("mods/a.jar"), "a").unwrap();
        fs::write(root.join("minecraftinstance.json"), cf(&[(1, "a.jar")])).unwrap();
        crate::instances::load(&root).unwrap();
        // The CurseForge app adds one; Hopper reads its record again.
        fs::write(root.join("mods/b.jar"), "b").unwrap();
        fs::write(root.join("minecraftinstance.json"), cf(&[(1, "a.jar"), (2, "b.jar")])).unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(30);
        fs::File::options().write(true).open(root.join("minecraftinstance.json")).unwrap().set_modified(later).unwrap();
        assert_eq!(crate::instances::load(&root).unwrap().addons.len(), 2);
        assert!(added(&root).is_empty(), "{:?}", added(&root));
        undo_all(&root);
        assert!(root.join("mods/b.jar").is_file());
        fs::remove_dir_all(&root).unwrap();
    }

    /// Records older Hoppers wrote when identifying: the jar is much older
    /// than the row, so there is no row and nothing to undo.
    #[test]
    fn an_old_added_row_for_a_jar_already_there_is_gone() {
        record_in_tests();
        // `noted`: how long after the jar was written the old row was made.
        let old_row = |tag: &str, noted: i64| {
            let root = instance(tag);
            fs::write(root.join("mods/mine.jar"), "m").unwrap();
            let addon = Addon { project_id: 7, file_name: "mine.jar".into(), name: "Mine".into(), enabled: true, class_id: crate::cf::CLASS_MODS, ..Default::default() };
            let mut inst = crate::instances::load(&root).unwrap();
            inst.addons.push(addon.clone());
            inst.save().unwrap();
            let base = root.join(crate::sync::BACKUP_DIR);
            for d in fs::read_dir(&base).unwrap().flatten().filter(|d| d.path().is_dir()) {
                fs::remove_dir_all(d.path()).unwrap();
            }
            let dir = base.join((crate::time::now() + noted).to_string());
            fs::create_dir_all(&dir).unwrap();
            // As written before `put` was kept.
            let old = serde_json::json!([{"did": "Added", "key": crate::groupkey::addon_key(&addon), "addon": addon}]);
            fs::write(dir.join(RECORDS_FILE), old.to_string()).unwrap();
            assert_eq!(read_records(&dir).len(), 1);
            root
        };

        let root = old_row("old-identified", 3600);
        assert!(added(&root).is_empty(), "{:?}", added(&root));
        undo_all(&root);
        assert!(root.join("mods/mine.jar").is_file());

        // Updated since: the jar it was about went to History, and the row
        // still isn't an add.
        let kept = root.join(crate::sync::BACKUP_DIR).join((crate::time::now() + 3700).to_string());
        fs::create_dir_all(&kept).unwrap();
        fs::rename(root.join("mods/mine.jar"), kept.join("mine.jar")).unwrap();
        assert!(added(&root).is_empty(), "{:?}", added(&root));
        fs::remove_dir_all(&root).unwrap();

        // Written as the row was made: Hopper's own add, which undoes.
        let root = old_row("old-added", 0);
        assert_eq!(added(&root), vec!["mine.jar".to_string()]);
        undo_all(&root);
        assert!(!root.join("mods/mine.jar").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    /// Jars Hopper copies in and then identifies are adds; the ones that
    /// were lying there are not (needs the internet).
    #[test]
    #[ignore]
    fn real_identify_adds_only_what_hopper_put_in() {
        record_in_tests();
        let root = std::env::temp_dir().join(format!("hopper-actor-real-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let jobs = crate::jobs::Jobs::default();
        let inst = crate::modpack::create(&root, "R", "1.21.1", "neoforge-21.1.256").unwrap();
        let files = |id: &str| {
            let v = crate::modrinth::versions(id, "1.21.1", crate::cf::Loader::NeoForge).unwrap();
            let f = crate::modrinth::version_to_file(&v[0]);
            let dest = inst.mods_dir().join(&f.file_name);
            crate::cf::download_checked(&crate::cf::download_url(&f).unwrap(), &dest, &f.expect(), None, |_| {}).unwrap();
            f.file_name
        };
        let (lying, dropped) = (files("jade"), files("appleskin"));
        let mut inst = crate::instances::load(&inst.root).unwrap();
        let n = crate::install::identify_dropped(&mut inst, std::slice::from_ref(&dropped), &jobs.start("identify")).unwrap();
        assert_eq!(n, 2);
        assert_eq!(added(&inst.root), vec![dropped.clone()]);
        undo_all(&inst.root);
        assert!(inst.mods_dir().join(&lying).is_file() && !inst.mods_dir().join(&dropped).exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn your_add_and_switch_show_and_undo_reverts_them() {
        record_in_tests();
        let root = instance("you");
        let mut inst = crate::instances::load(&root).unwrap();
        fs::write(root.join("mods/c.jar"), "c").unwrap();
        inst.addons.push(Addon { project_id: 7, file_name: "c.jar".into(), name: "C".into(), enabled: true, ..Default::default() });
        inst.save().unwrap();
        crate::install::set_enabled(&mut inst, 0, false).unwrap();
        let got = entries(&root);
        let added = got.iter().find(|f| f.change == crate::backups::Change::Added).expect("an add entry");
        assert_eq!((added.title().as_str(), added.who.as_ref().map(Who::label)), ("C", Some("You".to_string())));
        let off = got.iter().find(|f| f.change == crate::backups::Change::TurnedOff).expect("an off entry");
        assert_eq!(off.title(), "A");
        // No copy of anything was kept for these.
        assert!(got.iter().all(|f| f.size == 0));
        // Undo turns it back on and marks the row: nothing new is listed.
        crate::undo::undo(&mut inst, off).unwrap();
        assert!(crate::instances::load(&root).unwrap().addons[0].enabled);
        let rows: Vec<_> = crate::backups::rows(&root).into_iter().flat_map(|s| s.files).collect();
        assert!(!rows.iter().any(|f| f.change == crate::backups::Change::TurnedOn));
        assert!(rows.iter().find(|f| f.change == crate::backups::Change::TurnedOff).unwrap().row.undone.is_some());
        let got = entries(&root);
        // Undo of an add removes the mod (to History, as any removal).
        let added = got.iter().find(|f| f.change == crate::backups::Change::Added).unwrap().clone();
        crate::undo::undo(&mut inst, &added).unwrap();
        let inst = crate::instances::load(&root).unwrap();
        assert!(!inst.addons.iter().any(|a| a.file_name == "c.jar") && !root.join("mods/c.jar").exists());
        let got = entries(&root);
        assert!(!got.iter().any(|f| f.change == crate::backups::Change::Added));
        let gone = got.iter().find(|f| f.name == "c.jar").expect("the removal");
        assert_eq!(gone.change, crate::backups::Change::Removed);
        assert!(gone.who.as_ref().is_some_and(Who::is_you));
        fs::remove_dir_all(&root).unwrap();
    }

    /// Undo on the removal toast, and "Put it back" on the banner: the
    /// removals' rows went and nothing took their place.
    #[test]
    fn files_put_back_are_one_row_in_history() {
        use crate::backups::Change;
        record_in_tests();
        let root = instance("put-back");
        fs::write(root.join("mods/loose.jar"), "l").unwrap();
        let mut inst = crate::instances::load(&root).unwrap();
        inst.addons.retain(|a| a.file_name != "loose.jar");
        let mut kept = Vec::new();
        let files = ["a.jar", "b.jar", "loose.jar"].map(String::from);
        let entry = |f: &str| inst.addons.iter().find(|a| a.file_name == f).cloned();
        let addons: Vec<Option<Addon>> = files.iter().map(|f| entry(f)).collect();
        crate::install::remove_many(&mut inst, &files, &mut kept).unwrap();
        assert_eq!(kept.len(), 3);
        {
            let _row = batch(&root, Who::you());
            for ((original, copy), a) in kept.iter().zip(&addons) {
                crate::backups::put_back_removed(&mut inst, original, copy, a.as_ref()).unwrap();
            }
            inst.save().unwrap();
        }
        let sets = crate::backups::history(&root);
        assert_eq!(sets.len(), 1, "{sets:?}");
        assert_eq!(sets[0].headline().as_deref(), Some("You put back 3 mods"));
        assert!(sets[0].files.iter().all(|f| (f.verb(), f.label()) == ("put back", "Put back")));
        // An older Hopper desktop still reads the panel's answer.
        let sent = crate::backups::Set::from_json(&sets[0].to_json()).unwrap();
        assert!(sent.files.iter().all(|f| f.change == Change::Added && f.verb() == "put back"));
        // Undone in turn: out again, and said so.
        undo_all(&root);
        let got = entries(&root);
        assert!(files.iter().all(|f| !root.join("mods").join(f).exists()));
        assert_eq!(got.len(), 3, "{got:?}");
        assert!(got.iter().all(|f| f.change == Change::Removed && f.verb() == "removed"), "{got:?}");
        fs::remove_dir_all(&root).unwrap();
    }

    /// History's own Undo of a removal says so too, a config's as well; an
    /// undone update stays the one row of the file it set aside.
    #[test]
    fn undoing_a_removal_is_in_history() {
        use crate::backups::Change;
        record_in_tests();
        let root = instance("undo-removal");
        fs::create_dir_all(root.join("config")).unwrap();
        fs::write(root.join("config/x.toml"), "x = 1").unwrap();
        crate::sync::backup_into(&root, &root.join("config/x.toml")).unwrap();
        let mut inst = crate::instances::load(&root).unwrap();
        crate::install::remove(&mut inst, 0).unwrap();
        undo_all(&root);
        assert!(root.join("mods/a.jar").is_file() && root.join("config/x.toml").is_file());
        let got = entries(&root);
        let mut said: Vec<_> = got.iter().map(|f| (f.name.as_str(), f.verb(), f.change)).collect();
        said.sort_by_key(|s| s.0);
        assert_eq!(said.iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(), [("a.jar", "put back"), ("x.toml", "put back")]);
        assert!(got.iter().any(|f| !f.is_mod() && f.detail() == "config/x.toml"));
        // A mod's new file put in place of the old one, then undone.
        let mut inst = crate::instances::load(&root).unwrap();
        let b = inst.addons.iter().position(|a| a.file_name == "b.jar").unwrap();
        inst.addons[b].file_id = 1;
        inst.save().unwrap();
        let old = inst.addons.remove(b);
        let tmp = root.join("mods/b-2.jar.hopper-tmp");
        fs::write(&tmp, "b2").unwrap();
        let new = Addon { file_name: "b-2.jar".into(), file_id: 2, ..old.clone() };
        crate::install::replace_addon(&mut inst, Some(old), new, &tmp).unwrap();
        inst.save().unwrap();
        let up = entries(&root).into_iter().find(|f| f.name == "b.jar").unwrap();
        crate::undo::undo(&mut inst, &up).unwrap();
        assert!(!entries(&root).iter().any(|f| f.change == Change::Added && f.name.starts_with("b")));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn hoppers_copy_of_curseforges_file_is_not_in_history() {
        let root = instance("cf-copy");
        let cf = crate::cf_instance::CF_FILE;
        let d = root.join(crate::sync::BACKUP_DIR).join("1000");
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join(cf), "{}").unwrap();
        assert!(crate::backups::history(&root).is_empty());
        assert_eq!(crate::backups::count_since(&root, 0), (0, 0));
        // One the player's own edit set aside is their change.
        fs::write(root.join(cf), "{}").unwrap();
        crate::sync::backup_into(&root, &root.join(cf)).unwrap();
        assert_eq!(entries(&root).iter().map(|f| f.restore_to.as_str()).collect::<Vec<_>>(), [cf]);
        assert_eq!(crate::backups::count_since(&root, 0).0, 1);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_sync_names_only_the_mods_it_changed() {
        record_in_tests();
        let root = instance("sync");
        let mia = Who::friend("Mia", "mb1", "g1", "");
        let mut inst = crate::instances::load(&root).unwrap();
        {
            let _s = begin(&root, None);
            claim("p:5", Some("a.jar"), &mia);
            // The sync turns a off; b is turned off in the same moment by you
            // (as a save on its thread would carry).
            inst.addons[0].enabled = false;
            inst.addons[1].enabled = false;
            inst.save().unwrap();
            // And sets a aside, which shows in place of its switch.
            crate::sync::backup_into(&root, &root.join("mods/a.jar")).unwrap();
        }
        let sets = crate::backups::history(&root);
        let a = sets.iter().flat_map(|s| &s.files).find(|f| f.name == "a.jar").unwrap();
        assert!(a.record.is_none() && !a.batch.is_empty());
        assert_eq!(a.who.as_ref(), Some(&mia));
        let b_off = sets.iter().flat_map(|s| &s.files).find(|f| f.name == "b.jar").unwrap();
        assert_eq!(b_off.change, crate::backups::Change::TurnedOff);
        assert!(b_off.who.as_ref().is_some_and(Who::is_you) && b_off.batch.is_empty());
        // Mia's changes are one set, yours another.
        let mias = sets.iter().find(|s| s.files.iter().any(|f| f.who.as_ref() == Some(&mia))).unwrap();
        assert!(mias.files.iter().all(|f| f.who.as_ref() == Some(&mia)));
        assert_eq!(mias.who(), Some(&mia));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn one_batch_over_several_seconds_is_one_set() {
        let root = instance("batch");
        let robin = Who::friend("Robin", "mb2", "", "All the Mods 10");
        let rec = |file: &str, did: Did| Record {
            did,
            key: format!("n:{file}"),
            addon: Addon { file_name: file.into(), name: file.into(), project_id: 1, ..Default::default() },
            who: robin.clone(),
            batch: "b1".into(),
            via: String::new(),
            note: String::new(),
            put: true,
            mark: None,
            back: false,
            row: String::new(),
        };
        for (when, r) in [(1000, rec("x.jar", Did::Added)), (1004, rec("y.jar", Did::Off)), (1009, rec("z.jar", Did::Off))] {
            let d = root.join(crate::sync::BACKUP_DIR).join(when.to_string());
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join(RECORDS_FILE), serde_json::to_vec(&vec![r]).unwrap()).unwrap();
        }
        let sets = crate::backups::history(&root);
        assert_eq!(sets.len(), 1);
        assert_eq!(sets[0].when, 1009);
        assert_eq!(sets[0].summary(), "1 mod added, 2 turned off");
        assert_eq!(sets[0].headline().as_deref(), Some("Updated from Robin's All the Mods 10"));
        // The badge counts what History shows: one entry.
        assert_eq!(crate::backups::count_since(&root, 0), (1, 1009));
        assert_eq!(crate::backups::count_since(&root, 1009), (0, 1009));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn entries_from_before_who_was_noted_still_load() {
        let root = instance("old");
        let d = root.join(crate::sync::BACKUP_DIR).join("1000");
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("common.toml"), "x").unwrap();
        fs::write(d.join(crate::backups::ORIGINS), r#"{"common.toml":"config/common.toml"}"#).unwrap();
        let sets = crate::backups::history(&root);
        assert_eq!(sets.len(), 1);
        assert_eq!(sets[0].files[0].who, None);
        assert_eq!(sets[0].headline(), None);
        // One set aside now, with no sync running, is yours.
        crate::sync::backup_into(&root, &root.join("mods/b.jar")).unwrap();
        let b = entries(&root).into_iter().find(|f| f.name == "b.jar").unwrap();
        assert!(b.who.is_some_and(|w| w.is_you()));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn root_of_a_history_folder() {
        let d = Path::new("C:/i/Pack").join(crate::sync::BACKUP_DIR).join("123").join("pack-update").join("config");
        assert_eq!(root_of(&d), Some(Path::new("C:/i/Pack").to_path_buf()));
    }
}
