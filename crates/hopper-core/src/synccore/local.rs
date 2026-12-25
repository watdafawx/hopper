//! This PC's side: records only from what Hopper did, and disk differences
//! shown as drift, never sent (design §5).
//!
//! Two halves, kept apart:
//!
//! - Records: [`note_save`] is the one hook `actor` calls when an instance is
//!   saved. It turns what the player did into [`Edit`]s and queues them for
//!   the instance's root when that root is a watched group copy; the app
//!   drains them with [`take`] into `Engine::record`. A change made by a
//!   friend's sync (another `Who`) or by Undo never becomes an edit here.
//! - Drift: [`drift`] compares a scan with what was applied. The disk is
//!   never diffed to make records.

use super::model::{Edit, Key, Value, Why};
use crate::instances::{Addon, LaunchSettings};
use crate::java::JavaInstall;
use crate::jvm_share;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Mutex;

/// A scan of an instance's mods folder (and the other addon folders), by key.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub values: BTreeMap<Key, Value>,
    /// The instance couldn't be read: nothing is drift, nothing is sent.
    pub unreadable: bool,
    /// Keys and files this PC's mods had before Modrinth mods were named by
    /// their Modrinth ids, to what they are now, so what was applied under the
    /// old text isn't read as a mod gone plus a jar nobody asked for.
    pub legacy: BTreeMap<String, String>,
}

/// One key where the disk differs from what this PC last applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drift {
    pub key: Key,
    pub expected: Value,
    pub found: Value,
}

/// Whether a scanned value is the one that was applied. A pack mod is
/// scanned as the file it is, so the pack's own states match their files.
pub(crate) fn same(expected: &Value, found: &Value) -> bool {
    match (expected, found) {
        (a, b) if a == b => true,
        (Value::PackDefault, Value::File { on: true, .. }) => true,
        (Value::PackOff, Value::File { on: false, .. }) => true,
        (Value::PackRemoved, Value::Gone) => true,
        (Value::File { on: true, .. }, Value::PackDefault) => true,
        (Value::File { on: false, .. }, Value::PackOff) => true,
        (Value::Gone, Value::PackRemoved) => true,
        _ => false,
    }
}

/// The disk against what was applied. Pure.
///
/// A mod missing from the scan is gone; a mod in the scan that was never
/// applied is a jar nobody here asked for. The other keys (loader, game,
/// pack, locks) are only compared when the scan reads them. An unreadable
/// instance has no drift: it tells nothing about the folder.
/// Legacy `cf:<num_id>` key for a Modrinth mod key (`mr:<id>`, `rp:mr:<id>`,
/// `shader:mr:<id>`). Before Modrinth mods carried their real ids, group sync
/// wrote their FNV hash (`modrinth::num_id`) under `cf:`.
pub(crate) fn legacy_mr_key(t: &str) -> Option<String> {
    let (prefix, rest) = ["shader:", "rp:"]
        .iter()
        .find_map(|p| t.strip_prefix(p).map(|r| (*p, r)))
        .unwrap_or(("", t));
    let id = rest.strip_prefix("mr:")?;
    (!id.is_empty()).then(|| format!("{prefix}cf:{}", crate::modrinth::num_id(id)))
}

pub fn drift(applied: &BTreeMap<Key, Value>, disk: &Snapshot) -> Vec<Drift> {
    if disk.unreadable {
        return Vec::new();
    }
    let mut legacy = disk.legacy.clone();
    for k in applied.keys() {
        if let Key::Mod(t) = k
            && let Some(old) = legacy_mr_key(t)
        {
            legacy.entry(old).or_insert_with(|| t.clone());
        }
    }
    let renamed;
    let applied = if legacy.is_empty() {
        applied
    } else {
        let name = |t: &str| legacy.get(t).cloned().unwrap_or_else(|| t.to_string());
        let mut map = BTreeMap::new();
        for (k, v) in applied {
            let new_k = match k {
                Key::Mod(t) => Key::Mod(name(t)),
                other => other.clone(),
            };
            // An orphaned legacy `cf:<num_id>` entry is superseded when its
            // newer `mr:<id>` key is already in `applied` (e.g. Value::Gone
            // after the player removed the mod in Hopper).
            if new_k != *k && applied.contains_key(&new_k) {
                continue;
            }
            let new_v = match v {
                Value::File { file, on } => Value::File { file: name(file), on: *on },
                other => other.clone(),
            };
            map.insert(new_k, new_v);
        }
        renamed = map;
        &renamed
    };
    let mut keys: Vec<&Key> = applied.keys().chain(disk.values.keys()).collect();
    keys.sort();
    keys.dedup();
    let mut out = Vec::new();
    for key in keys {
        let found = match disk.values.get(key) {
            Some(v) => v.clone(),
            None if matches!(key, Key::Mod(_)) => Value::Gone,
            None => continue,
        };
        let expected = applied.get(key).cloned().unwrap_or_default();
        if !same(&expected, &found) {
            out.push(Drift { key: key.clone(), expected, found });
        }
    }
    out
}

/// "Remove for everyone" and "Add for everyone": the records that share what
/// differs on this PC, one batch. A mod missing from the folder is removed
/// for everyone; a mod only this PC has (added outside Hopper) is added for
/// everyone, as the file it is here. A file that was swapped or turned off
/// outside Hopper is left out here; its own row has [`row_edits`] and, for
/// another file, [`mine_edits`].
pub fn share_edits(drifts: &[Drift], batch: &str) -> Vec<Edit> {
    drifts
        .iter()
        .filter_map(|d| {
            let now = if d.found == Value::Gone && d.expected != Value::Gone {
                if matches!(d.expected, Value::PackDefault | Value::PackOff) { Value::PackRemoved } else { Value::Gone }
            } else if matches!(d.expected, Value::Gone | Value::PackRemoved) && d.found != Value::Gone {
                d.found.clone()
            } else {
                return None;
            };
            Some(Edit { key: d.key.clone(), now, why: Why::SharedDrift, batch: batch.to_string() })
        })
        .collect()
}

/// "Use mine for everyone": a mod whose file here is another one than the
/// group's (an older or newer version put in outside Hopper, or one this PC
/// kept) becomes this player's change to that file, one batch. Mods that
/// are missing, added or only turned on or off here have no such button.
pub fn mine_edits(drifts: &[Drift], batch: &str) -> Vec<Edit> {
    drifts
        .iter()
        .filter(|d| other_file(d))
        .map(|d| Edit { key: d.key.clone(), now: d.found.clone(), why: Why::SharedDrift, batch: batch.to_string() })
        .collect()
}

/// A mod that is here, on, as another file than the one applied.
pub fn other_file(d: &Drift) -> bool {
    matches!((&d.expected, &d.found), (Value::File { file: a, .. }, Value::File { file: b, on: true }) if a != b)
}

/// "Remove for everyone" on one row of "This PC differs": the mod goes from
/// everyone's PC, whatever differs about it here (missing, another file,
/// turned on or off). A mod only this PC has is added instead, as
/// [`share_edits`] does.
pub fn row_edits(drifts: &[Drift], batch: &str) -> Vec<Edit> {
    drifts
        .iter()
        .filter_map(|d| {
            if matches!(d.expected, Value::Gone | Value::PackRemoved) {
                return share_edits(std::slice::from_ref(d), batch).pop();
            }
            let now = if matches!(d.expected, Value::PackDefault | Value::PackOff) { Value::PackRemoved } else { Value::Gone };
            Some(Edit { key: d.key.clone(), now, why: Why::SharedDrift, batch: batch.to_string() })
        })
        .collect()
}

/// "Put them back": what each drifting key should be again, from what was
/// applied (the apply plan restores it; nothing is sent).
pub fn put_back(drifts: &[Drift]) -> Vec<(Key, Value)> {
    drifts.iter().map(|d| (d.key.clone(), d.expected.clone())).collect()
}

// ── records: the actor hook ──────────────────────────────────────────

/// Edits waiting per watched instance root.
static WATCHED: Mutex<BTreeMap<String, Vec<Edit>>> = Mutex::new(BTreeMap::new());

fn norm(root: &Path) -> String {
    root.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_lowercase()
}

fn with_watched<R>(f: impl FnOnce(&mut BTreeMap<String, Vec<Edit>>) -> R) -> R {
    let mut g = WATCHED.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut g)
}

/// The queue of a watched root on disk, `<instance>/.hopper-sync/edits.json`.
/// The app turns the queue into records twice a second, but a change saved
/// just before Hopper closes (the last mod of an "Update all") was only in
/// memory and never became a record: the friends never got it, and the next
/// start saw nothing of the player's to send. The file keeps it until then.
fn queue_path(root: &Path) -> std::path::PathBuf {
    root.join(".hopper-sync").join("edits.json")
}

fn save_queue(root: &Path, q: &[Edit]) {
    let path = queue_path(root);
    if q.is_empty() {
        let _ = std::fs::remove_file(&path);
        return;
    }
    let Ok(bytes) = serde_json::to_vec(q) else { return };
    let tmp = path.with_extension("json.tmp");
    let saved = path.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok())
        && std::fs::write(&tmp, bytes).is_ok()
        && std::fs::rename(&tmp, &path).is_ok();
    if !saved {
        log::warn!("the sync edits of {} couldn't be kept on disk", root.display());
    }
}

/// The app calls this for an instance that is a group copy: from now on
/// what the player does there queues edits. Edits the last run queued and
/// didn't record yet come back first.
pub fn watch(root: &Path) {
    with_watched(|w| {
        let q = w.entry(norm(root)).or_default();
        if q.is_empty()
            && let Ok(bytes) = std::fs::read(queue_path(root))
        {
            match serde_json::from_slice::<Vec<Edit>>(&bytes) {
                Ok(saved) => *q = saved,
                Err(e) => log::warn!("the saved sync edits of {} couldn't be read: {e}", root.display()),
            }
        }
    });
}

/// Not a group copy any more: its queue goes, on disk too, so a copy shared
/// again later doesn't send what was meant for the old group.
pub fn unwatch(root: &Path) {
    with_watched(|w| {
        w.remove(&norm(root));
    });
    let _ = std::fs::remove_file(queue_path(root));
}

/// Queues one change as this player's, for a watched root. Anything else
/// (an instance that isn't a group copy) is ignored.
pub fn note(root: &Path, edit: Edit) {
    with_watched(|w| {
        if let Some(q) = w.get_mut(&norm(root)) {
            q.push(edit);
            save_queue(root, q);
        }
    });
}

/// A save made while sharing was off can still be queued when the switch
/// turns on (e.g. during a long apply). Only the switch decides what to
/// share then, never the earlier private edits.
pub fn discard_before_sharing(root: &Path, key: &Key) {
    with_watched(|w| {
        let Some(q) = w.get_mut(&norm(root)) else { return };
        let before = q.len();
        q.retain(|e| e.key != *key);
        if q.len() != before {
            save_queue(root, q);
        }
    });
}

/// Roots whose pack is being updated right now, with how many updates.
static PACK_MOVING: Mutex<BTreeMap<String, usize>> = Mutex::new(BTreeMap::new());

/// See [`pack_moving`].
#[must_use = "the update ends when this is dropped"]
pub struct PackMoving(String);

impl Drop for PackMoving {
    fn drop(&mut self) {
        let mut g = PACK_MOVING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = g.get_mut(&self.0) {
            *n -= 1;
            if *n == 0 {
                g.remove(&self.0);
            }
        }
    }
}

/// A pack update of `root` runs until the guard drops. It saves the new mods
/// before it can name the new pack version, and each of them read as a mod
/// the player had updated by hand: friends got the pack and then downloaded
/// the same jars again one by one. Until it is done, those saves are the
/// pack's, and the app's tick records nothing of this copy.
pub fn pack_moving(root: &Path) -> PackMoving {
    let key = norm(root);
    *PACK_MOVING.lock().unwrap_or_else(|e| e.into_inner()).entry(key.clone()).or_default() += 1;
    PackMoving(key)
}

/// Whether a pack update of `root` is running ([`pack_moving`]).
pub fn is_pack_moving(root: &Path) -> bool {
    PACK_MOVING.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&norm(root))
}

/// A pack move the player just saved in a group copy.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackMoved {
    /// The action it is part of, which its mods' edits carry too.
    pub batch: String,
    /// It went to an older version.
    pub back: bool,
}

/// The player's last pack move per watched root, for the app's tick.
static PACK_MOVED: Mutex<BTreeMap<String, PackMoved>> = Mutex::new(BTreeMap::new());

/// Called for every save of an instance (`actor::note_save`): when the
/// player's action `batch` moved the pack, keeps which action it was and
/// whether it went back. The app's tick records the pack version from what
/// it has loaded, where neither can be read any more.
pub fn note_pack_moved(old: &crate::instances::Instance, new: &crate::instances::Instance, batch: Option<String>) {
    let (Some(was), Some(now), Some(batch)) = (&old.pack, &new.pack, batch) else { return };
    if pack_text(was) == pack_text(now) || !with_watched(|w| w.contains_key(&norm(&new.root))) {
        return;
    }
    use crate::file_age::Age;
    let back = Age::of_pack(was).newer_than(&Age::of_pack(now));
    PACK_MOVED.lock().unwrap_or_else(|e| e.into_inner()).insert(norm(&new.root), PackMoved { batch, back });
}

/// Takes what [`note_pack_moved`] kept for `root`.
pub fn take_pack_moved(root: &Path) -> Option<PackMoved> {
    PACK_MOVED.lock().unwrap_or_else(|e| e.into_inner()).remove(&norm(root))
}

/// Takes the queued edits for the app to hand to `Engine::record`.
pub fn take(root: &Path) -> Vec<Edit> {
    with_watched(|w| {
        let Some(q) = w.get_mut(&norm(root)) else { return Vec::new() };
        let out = std::mem::take(q);
        if !out.is_empty() {
            save_queue(root, &[]);
        }
        out
    })
}

/// Mods a friend's pack update dropped here, per watched root, for the
/// app's tick ([`take_dropped`]).
static DROPPED: Mutex<BTreeMap<String, Vec<Key>>> = Mutex::new(BTreeMap::new());

/// A pack update of the watched `root` just dropped these mods (pack mods
/// before, gone after). The pack took them, not the player, so no PC may
/// read them as missing from its mods folder:
///
/// - the player's own update (`own`: its batch) queues them as removals,
///   so the group's records agree with the new version on every PC;
/// - a friend's update taken in here only marks them, and the tick moves
///   what this PC applied once the group agrees ([`super::Engine::pack_landed`]).
pub fn note_pack_dropped(root: &Path, keys: Vec<Key>, own: Option<&str>) {
    if !with_watched(|w| w.contains_key(&norm(root))) {
        return;
    }
    match own {
        Some(batch) => {
            for key in keys {
                let why = Why::PackUpdate { mode: Default::default(), picks: Default::default(), back: false, to: String::new() };
                note(root, Edit { key, now: Value::PackRemoved, why, batch: batch.to_string() });
            }
        }
        None => {
            let mut g = DROPPED.lock().unwrap_or_else(|e| e.into_inner());
            let list = g.entry(norm(root)).or_default();
            for key in keys {
                if !list.contains(&key) {
                    list.push(key);
                }
            }
        }
    }
}

/// Takes the mods [`note_pack_dropped`] marked for a friend's update; None
/// when no update landed here since.
pub fn take_dropped(root: &Path) -> Option<Vec<Key>> {
    DROPPED.lock().unwrap_or_else(|e| e.into_inner()).remove(&norm(root))
}

/// The pack mods of `old` that `new` no longer has: what a pack update
/// dropped (a mod the player kept stays in `new`).
pub fn dropped_by_pack(old: &[Addon], new: &[Addon]) -> Vec<Key> {
    let after: BTreeSet<Key> = new.iter().map(key_of).collect();
    let mut out: Vec<Key> = old.iter().filter(|a| a.from_pack).map(key_of).filter(|k| !after.contains(k)).collect();
    out.sort();
    out.dedup();
    out
}

/// Hopper closed: the in-memory queue is gone, the file stays (tests).
#[cfg(test)]
fn forget_in_memory(root: &Path) {
    with_watched(|w| {
        w.remove(&norm(root));
    });
}

/// The hook `actor::note_save` calls when an instance at `root` is saved:
/// what the player changed between `old` and `new` becomes edits (a mod
/// added, turned on or off, another file, removed). `owner` says whose an
/// addon's change is: `Some(batch)` for the player's own, `None` for a
/// friend's sync or Undo, which never make records here.
pub fn note_save(root: &Path, old: &[Addon], new: &[Addon], owner: impl Fn(&Addon) -> Option<String>, swap_pack_files: bool) {
    note_save_as(root, old, new, owner, Why::Player, swap_pack_files);
}

/// [`note_save`] with the reason the edits carry: History's Undo saves with
/// [`Why::undo_of_last`], so the change travels as an undo.
pub fn note_save_as(root: &Path, old: &[Addon], new: &[Addon], owner: impl Fn(&Addon) -> Option<String>, why: Why, swap_pack_files: bool) {
    if !with_watched(|w| w.contains_key(&norm(root))) {
        return;
    }
    for edit in save_edits_in(old, new, owner, why, swap_pack_files) {
        note(root, edit);
    }
}

/// The Java side of [`note_save`]: what the player changed of the Java
/// arguments, the memory or the Java between `old` and `new`, as edits for
/// the group copy at `root`. `tag` is who saved (None: nobody's, a quiet
/// save); a friend's sync never makes edits. The engine keeps only those
/// whose switch is on.
pub fn note_settings(root: &Path, old: &LaunchSettings, new: &LaunchSettings, tag: Option<crate::actor::Tag>) {
    let Some(tag) = tag.filter(|t| t.who.is_you()) else { return };
    if !with_watched(|w| w.contains_key(&norm(root))) {
        return;
    }
    let why = if tag.undo { Why::undo_of_last() } else { Why::Player };
    // Reading the Java's build runs only for a changed path.
    let install = (old.java_path != new.java_path && !new.java_path.trim().is_empty())
        .then(|| crate::java::inspect(Path::new(new.java_path.trim())))
        .flatten();
    for edit in settings_edits(old, new, install.as_ref(), why, &tag.batch) {
        note(root, edit);
    }
}

/// What the last save of each watched root wrote of the versions the tick
/// reads from the app's loaded copy ([`VERSION_KEYS`]), and when.
static ON_DISK: Mutex<BTreeMap<String, Written>> = Mutex::new(BTreeMap::new());

/// A save's versions, and when it was.
type Written = (BTreeMap<Key, Value>, std::time::Instant);

/// The keys the app's tick takes from what it has loaded rather than from a
/// save's edits: the pack version, the loader, the Minecraft version.
/// The pack last: its loader moves with it, and the newest record is what
/// friends read ("changed the loader" for a pack update said nothing).
pub const VERSION_KEYS: [Key; 3] = [Key::Loader, Key::Game, Key::Pack];

/// How long the tick waits for the app to read a save in before it trusts
/// what it has loaded again.
const CATCH_UP: std::time::Duration = std::time::Duration::from_secs(10);

/// [`VERSION_KEYS`] of `inst`, valued as [`snapshot`] values them.
fn versions(inst: &crate::instances::Instance) -> BTreeMap<Key, Value> {
    let mut v = BTreeMap::new();
    if !inst.loader.is_empty() {
        v.insert(Key::Loader, Value::Text(inst.loader.clone()));
    }
    match &inst.pack {
        Some(p) => {
            if let Some(t) = pack_text(p) {
                v.insert(Key::Pack, Value::Text(t));
            }
        }
        None if !inst.game_version.is_empty() => {
            v.insert(Key::Game, Value::Text(inst.game_version.clone()));
        }
        None => {}
    }
    v
}

/// Called for every save of an instance (`actor::note_save`): keeps what
/// it wrote of the versions, for a watched root.
pub fn note_disk(inst: &crate::instances::Instance) {
    let key = norm(&inst.root);
    if inst.unreadable.is_some() || !with_watched(|w| w.contains_key(&key)) {
        return;
    }
    let mut g = ON_DISK.lock().unwrap_or_else(|e| e.into_inner());
    g.insert(key, (versions(inst), std::time::Instant::now()));
}

/// Whether the app's loaded copy of `root` (its snapshot `snap`) hasn't
/// caught up with a save yet: a task ended (a pack update) and its last
/// save wrote another pack version or loader than the app has read in so
/// far. The tick then records and posts nothing of the versions: the mods'
/// edits would go out a tick before the pack version (two cards, two
/// History rows for the friends), and the old version read back would be
/// recorded as a change of the player's. Clears once they match, or after
/// [`CATCH_UP`].
pub fn disk_ahead(root: &Path, snap: &Snapshot) -> bool {
    let key = norm(root);
    let mut g = ON_DISK.lock().unwrap_or_else(|e| e.into_inner());
    let Some((wrote, at)) = g.get(&key) else { return false };
    let loaded: BTreeMap<Key, Value> = VERSION_KEYS.iter().filter_map(|k| Some((k.clone(), snap.values.get(k)?.clone()))).collect();
    if snap.unreadable || loaded == *wrote || at.elapsed() >= CATCH_UP {
        g.remove(&key);
        return false;
    }
    true
}

/// The loader and Minecraft side of [`note_save`]: a change of them the
/// player saved, as edits for the group copy at `root`, queued with the
/// mods the same task changes. The app's tick also finds them by comparing
/// what it has loaded, but only once it has read the instance again after
/// the task: the mods went to the friends a moment before, and they took
/// the change in two passes (two History rows, the first one's mods for a
/// Minecraft version they weren't on yet).
pub fn note_versions(root: &Path, old: &crate::instances::Instance, new: &crate::instances::Instance, tag: Option<crate::actor::Tag>) {
    let Some(tag) = tag.filter(|t| t.who.is_you()) else { return };
    if !with_watched(|w| w.contains_key(&norm(root))) {
        return;
    }
    let why = if tag.undo { Why::undo_of_last() } else { Why::Player };
    for edit in version_edits(old, new, why, &tag.batch) {
        note(root, edit);
    }
}

/// [`note_versions`]'s pure part, valued as [`snapshot`] values them.
fn version_edits(old: &crate::instances::Instance, new: &crate::instances::Instance, why: Why, batch: &str) -> Vec<Edit> {
    // A pack update's loader goes with its pack version, which the tick
    // records from what it has loaded, as before.
    if old.unreadable.is_some() || new.unreadable.is_some() || old.pack != new.pack || is_pack_moving(&new.root) {
        return Vec::new();
    }
    let loader = |i: &crate::instances::Instance| (!i.loader.is_empty()).then(|| Value::Text(i.loader.clone()));
    let game = |i: &crate::instances::Instance| (i.pack.is_none() && !i.game_version.is_empty()).then(|| Value::Text(i.game_version.clone()));
    [(Key::Loader, loader(old), loader(new)), (Key::Game, game(old), game(new))]
        .into_iter()
        .filter_map(|(key, was, now)| {
            let now = now?;
            (was.as_ref() != Some(&now)).then(|| Edit { key, now, why: why.clone(), batch: batch.to_string() })
        })
        .collect()
}

/// [`note_settings`]'s pure part: one edit per Java key whose shared value
/// changed (`install` is the new Java, read from its path).
pub fn settings_edits(old: &LaunchSettings, new: &LaunchSettings, install: Option<&JavaInstall>, why: Why, batch: &str) -> Vec<Edit> {
    let mut out = Vec::new();
    let mut push = |key: Key, now: String| out.push(Edit { key, now: Value::Text(now), why: why.clone(), batch: batch.to_string() });
    if !jvm_share::same_shared(&old.java_args, &new.java_args) {
        push(Key::JvmArgs, jvm_share::shareable(&new.java_args).text);
    }
    let mem = |s: &LaunchSettings| jvm_share::Memory::of(s.memory_mb, &s.java_args);
    if mem(old) != mem(new) {
        push(Key::Memory, mem(new).text());
    }
    if old.java_path.trim() != new.java_path.trim()
        && let Some(spec) = jvm_share::JavaSpec::of(&new.java_path, install)
    {
        push(Key::Java, spec.text());
    }
    out
}

/// What this PC has for a Java key now, as the group would get it (None:
/// not readable yet, the Java at its path wasn't read). `install` is the
/// instance's Java when it has its own path.
pub fn java_value(key: &Key, s: &LaunchSettings, install: Option<&JavaInstall>) -> Option<Value> {
    let text = match key {
        Key::JvmArgs => jvm_share::shareable(&s.java_args).text,
        Key::Memory => jvm_share::Memory::of(s.memory_mb, &s.java_args).text(),
        Key::Java => jvm_share::JavaSpec::of(&s.java_path, install)?.text(),
        _ => return None,
    };
    Some(Value::Text(text))
}

/// [`note_save`]'s pure part.
pub fn save_edits(old: &[Addon], new: &[Addon], owner: impl Fn(&Addon) -> Option<String>) -> Vec<Edit> {
    save_edits_as(old, new, owner, Why::Player)
}

/// [`save_edits`] with the reason the mod edits carry. A lock put on or
/// off is always the player's own (Undo puts a file back, not a lock).
pub fn save_edits_as(old: &[Addon], new: &[Addon], owner: impl Fn(&Addon) -> Option<String>, why: Why) -> Vec<Edit> {
    save_edits_in(old, new, owner, why, false)
}

/// [`save_edits_as`]; with `swap_pack_files`, a modpack's mod that is now on
/// another file (the player updated it, or Undo put it back) is that file's
/// change, not "the pack's own" again, so friends follow it. Off while the
/// pack itself moved: that saves every mod's file and is one pack record.
pub fn save_edits_in(old: &[Addon], new: &[Addon], owner: impl Fn(&Addon) -> Option<String>, why: Why, swap_pack_files: bool) -> Vec<Edit> {
    let mut before: BTreeMap<Key, &Addon> = BTreeMap::new();
    for a in old {
        before.entry(key_of(a)).or_insert(a);
    }
    let mut after: BTreeMap<Key, &Addon> = BTreeMap::new();
    for a in new {
        after.entry(key_of(a)).or_insert(a);
    }
    let mut out = Vec::new();
    for (key, a) in &after {
        let was = before.get(key);
        // A lock put on or taken off is its own record.
        if let Key::Mod(k) = key {
            let (lock, had) = (lock_of(a), was.map_or(Value::Gone, |o| lock_of(o)));
            if lock != had
                && let Some(batch) = owner(a)
            {
                out.push(Edit { key: Key::Lock(k.clone()), now: lock, why: Why::Player, batch });
            }
        }
        let changed = match was {
            None => true,
            Some(o) => file_of(o) != file_of(a) || o.enabled != a.enabled,
        };
        if !changed {
            continue;
        }
        if let Some(batch) = owner(a) {
            let swapped = swap_pack_files && a.from_pack && was.is_some_and(|o| file_of(o) != file_of(a));
            let now = if swapped { Value::File { file: file_of(a), on: a.enabled } } else { value_of(a) };
            out.push(Edit { key: key.clone(), now, why: why.clone(), batch });
        }
    }
    for (key, o) in &before {
        if after.contains_key(key) {
            continue;
        }
        if let Some(batch) = owner(o) {
            let now = if o.from_pack { Value::PackRemoved } else { Value::Gone };
            out.push(Edit { key: key.clone(), now, why: why.clone(), batch });
        }
    }
    out
}

/// A mod's key: the project it came from, with the kind of its folder.
pub fn key_of(a: &Addon) -> Key {
    let id = if let Some(src) = link_source(a) {
        super::link::key_text(src)
    } else if a.project_id != 0 && !(crate::modrinth::is_mr(a.project_id) && !a.mr_project.is_empty()) {
        format!("cf:{}", a.project_id)
    } else if a.was_project != 0 && a.mr_project.is_empty() {
        // A pack's jar Hopper took off a stranger's project (see
        // modpack::fix_stranger_matches) keeps the key the group already
        // knows it by, so no PC reads the new name as that mod gone.
        format!("cf:{}", a.was_project)
    } else if !a.mr_project.is_empty() {
        format!("mr:{}", a.mr_project)
    } else {
        format!("src:{}", a.file_name.trim_end_matches(".disabled"))
    };
    Key::Mod(match a.folder() {
        "shaderpacks" => format!("shader:{id}"),
        "resourcepacks" => format!("rp:{id}"),
        _ => id,
    })
}

/// The source of a mod that comes from GitHub or a link (its project id is
/// the source's own, or it has none), so it is named by where it lives.
fn link_source(a: &Addon) -> Option<&crate::sources::ModSource> {
    a.source.as_ref().filter(|_| a.project_id == 0 || crate::sources::is_src(a.project_id))
}

/// The addon a card's mod id ("cf:<file>", "mr:<version>", a link id, a jar
/// name) or a key's text ("cf:<project>", "mr:<project>") points at. Cards
/// carry either form: a row whose value is gone has only the key's text.
pub fn addon_for_id<'a>(addons: &'a [Addon], id: &str) -> Option<&'a Addon> {
    let bare = id.trim_end_matches(".disabled");
    addons
        .iter()
        .find(|a| file_of(a) == bare)
        .or_else(|| addons.iter().find(|a| matches!(key_of(a), Key::Mod(k) if k == bare)))
        .or_else(|| addons.iter().find(|a| !a.mr_version.is_empty() && bare.strip_prefix("mr:") == Some(a.mr_version.as_str())))
        .or_else(|| addons.iter().find(|a| a.file_name.trim_end_matches(".disabled").eq_ignore_ascii_case(bare)))
}

/// The file an addon is on, as the group names files.
pub fn file_of(a: &Addon) -> String {
    if let Some(src) = link_source(a) {
        super::link::LinkRef::of(src, a.file_name.trim_end_matches(".disabled")).id()
    } else if a.project_id != 0 && a.file_id != 0 && !(crate::modrinth::is_mr(a.file_id) && !a.mr_version.is_empty()) {
        format!("cf:{}", a.file_id)
    } else if !a.mr_version.is_empty() && (!a.mr_project.is_empty() || crate::modrinth::is_mr(a.file_id)) {
        format!("mr:{}", a.mr_version)
    } else {
        a.file_name.trim_end_matches(".disabled").to_string()
    }
}

/// The scan of an instance as the app has it loaded: every addon by key,
/// the loader, the Minecraft version of a plain instance and the pack
/// version. An instance that couldn't be read is `unreadable`. Pure: the
/// app reads the instance, this only turns it into values.
pub fn snapshot(inst: &crate::instances::Instance) -> Snapshot {
    if inst.unreadable.is_some() {
        return Snapshot { values: BTreeMap::new(), unreadable: true, ..Default::default() };
    }
    let mut values = BTreeMap::new();
    let mut legacy = BTreeMap::new();
    for a in &inst.addons {
        let key = key_of(a);
        legacy_texts(a, &key, &mut legacy);
        if let (Key::Mod(k), l) = (&key, lock_of(a))
            && l != Value::Gone
        {
            values.entry(Key::Lock(k.clone())).or_insert(l);
        }
        values.entry(key).or_insert_with(|| value_of(a));
    }
    values.extend(versions(inst));
    Snapshot { values, unreadable: false, legacy }
}

/// Mods the instance's pack ships twice: a jar from the pack's own files
/// (its overrides) that is the same mod as an entry of the pack's list, the
/// pair Hopper links when it claims the jar (`shown_as`, see
/// [`crate::modpack::claim_override_jars`]). ATM10 lists CC: Tweaked 1.113.1
/// and ships 1.120.2 in its overrides; NeoForge loads the newer one.
///
/// Both copies' keys: group sync never removes either or shares their
/// removal ([`super::Engine::pack_keeps`]). An entry counts as the pack's
/// when marked so or when it is on exactly the file the manifest lists (a
/// friend's sync once put it back as a plain mod). Cheap: reads the
/// manifest only for such an entry not marked as the pack's.
pub fn pack_twins(inst: &crate::instances::Instance) -> BTreeSet<Key> {
    let mut out = BTreeSet::new();
    if inst.pack.is_none() {
        return out;
    }
    let mut listed: Option<Option<std::collections::HashSet<(u64, u64)>>> = None;
    for o in inst.addons.iter().filter(|a| a.from_pack && a.project_id == 0 && a.shown_as != 0 && a.folder() == "mods") {
        for m in inst.addons.iter().filter(|m| m.project_id == o.shown_as && m.folder() == "mods" && m.source.is_none()) {
            let packs = m.from_pack
                || listed
                    .get_or_insert_with(|| crate::modpack::manifest_files(inst))
                    .as_ref()
                    .is_some_and(|l| l.contains(&(m.project_id, m.file_id)));
            if packs {
                out.insert(key_of(o));
                out.insert(key_of(m));
            }
        }
    }
    out
}

/// What a Modrinth mod's key and file were called before they carried the
/// Modrinth ids (a hash number written as a CurseForge id nobody else can
/// read back), against what they are now.
fn legacy_texts(a: &Addon, key: &Key, out: &mut BTreeMap<String, String>) {
    use crate::modrinth::is_mr;
    if let Key::Mod(now) = key
        && is_mr(a.project_id)
        && !a.mr_project.is_empty()
    {
        let prefix = now.strip_suffix(&format!("mr:{}", a.mr_project)).unwrap_or_default();
        out.insert(format!("{prefix}cf:{}", a.project_id), now.clone());
    }
    if is_mr(a.file_id) && !a.mr_version.is_empty() && !file_of(a).starts_with("cf:") {
        out.insert(format!("cf:{}", a.file_id), file_of(a));
    }
}

/// A pack version as the group names it: "cf:<project>/<file>" or
/// "mr:<project>/<version>". A pack Hopper holds no ids for has none.
pub fn pack_text(p: &crate::instances::PackRef) -> Option<String> {
    if !p.mr_project.is_empty() && !p.mr_version.is_empty() {
        Some(format!("mr:{}/{}", p.mr_project, p.mr_version))
    } else if p.project_id != 0 && p.file_id != 0 {
        Some(format!("cf:{}/{}", p.project_id, p.file_id))
    } else {
        None
    }
}

/// Another version of the pack `p`, as [`pack_text`] names it once it is in.
pub fn pack_file_text(p: &crate::instances::PackRef, file: &crate::cf::File) -> String {
    match &file.modrinth {
        Some(m) => format!("mr:{}/{}", m.project_id, m.version_id),
        None => format!("cf:{}/{}", p.project_id, file.id),
    }
}

/// A mod's lock as the group has it: not locked is `Gone`, never offered
/// as an update "all", one update's file locked out "v:<that file>".
pub fn lock_of(a: &Addon) -> Value {
    if a.locked {
        Value::Text("all".into())
    } else if !a.locked_version.is_empty() {
        Value::Text(format!("v:{}", a.locked_version))
    } else {
        Value::Gone
    }
}

/// Puts a lock on or takes it off (the other half of [`lock_of`]). False
/// when the value isn't a lock.
pub fn set_lock(a: &mut Addon, v: &Value) -> bool {
    match v {
        Value::Gone => {
            a.locked = false;
            a.locked_version.clear();
        }
        Value::Text(t) if t == "all" => {
            a.locked = true;
            a.locked_version.clear();
        }
        Value::Text(t) if t.starts_with("v:") => {
            a.locked = false;
            a.locked_version = t[2..].to_string();
        }
        _ => return false,
    }
    true
}

fn value_of(a: &Addon) -> Value {
    if a.from_pack {
        return if a.enabled { Value::PackDefault } else { Value::PackOff };
    }
    Value::File { file: file_of(a), on: a.enabled }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(n: u64) -> Key {
        Key::Mod(format!("cf:{n}"))
    }

    /// A pack update saves its mods and loader before the pack version.
    /// Through the real save: its jars are the pack's, not files the player
    /// picked, and its loader goes with the version.
    #[test]
    fn a_running_pack_updates_saves_are_the_packs() {
        let root = std::env::temp_dir().join(format!("hopper-local-moving-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let pack_mod = |file| Addon { from_pack: true, ..addon(1, file, true) };
        let inst = |file, loader: &str| crate::instances::Instance { root: root.clone(), loader: loader.into(), addons: vec![pack_mod(file)], ..Default::default() };
        crate::actor::record_in_tests();
        watch(&root);
        let (old, new) = (inst(11, "neoforge-1"), inst(12, "neoforge-2"));
        {
            let _moving = pack_moving(&root);
            assert!(is_pack_moving(&root));
            crate::actor::note_save(Some(&old), &new);
        }
        assert!(!is_pack_moving(&root));
        let edits = take(&root);
        assert!(edits.iter().all(|e| e.now == Value::PackDefault), "{edits:?}");
        // The same save by the player is a file and a loader of theirs.
        crate::actor::note_save(Some(&old), &new);
        let edits = take(&root);
        assert!(edits.iter().any(|e| e.key == Key::Loader));
        assert!(edits.iter().any(|e| e.key == k(1) && matches!(e.now, Value::File { .. })));
        unwatch(&root);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn on(n: u64) -> Value {
        Value::File { file: format!("cf:{n}"), on: true }
    }

    fn off(n: u64) -> Value {
        Value::File { file: format!("cf:{n}"), on: false }
    }

    fn applied(items: &[(u64, Value)]) -> BTreeMap<Key, Value> {
        items.iter().map(|(n, v)| (k(*n), v.clone())).collect()
    }

    fn snap(items: &[(u64, Value)]) -> Snapshot {
        Snapshot { values: applied(items), unreadable: false, ..Default::default() }
    }

    fn addon(project: u64, file: u64, enabled: bool) -> Addon {
        Addon {
            project_id: project,
            file_id: file,
            file_name: format!("mod{project}-{file}.jar"),
            enabled,
            ..Addon::default()
        }
    }

    #[test]
    fn a_card_id_finds_its_mod_by_file_or_by_project() {
        let mr = Addon {
            name: "Sodium".into(),
            mr_project: "AANobbMI".into(),
            mr_version: "xJZxADzI".into(),
            file_name: "sodium.jar.disabled".into(),
            ..Addon::default()
        };
        let cf = addon(7, 70, true);
        let all = vec![mr, cf];
        // File id, project key, jar name: every form a card carries.
        for id in ["mr:xJZxADzI", "mr:AANobbMI", "sodium.jar"] {
            assert_eq!(addon_for_id(&all, id).map(|a| a.name.as_str()), Some("Sodium"), "{id}");
        }
        for id in ["cf:70", "cf:7"] {
            assert_eq!(addon_for_id(&all, id).map(|a| a.project_id), Some(7), "{id}");
        }
        assert!(addon_for_id(&all, "mr:nope").is_none());
    }

    fn mine(_: &Addon) -> Option<String> {
        Some("b1".into())
    }

    #[test]
    fn a_disk_that_matches_has_no_drift() {
        let a = applied(&[(1, on(11)), (2, off(21))]);
        assert!(drift(&a, &snap(&[(1, on(11)), (2, off(21))])).is_empty());
    }

    #[test]
    fn a_missing_swapped_or_extra_jar_is_drift() {
        let a = applied(&[(1, on(11)), (2, on(21)), (3, on(31))]);
        let d = drift(&a, &snap(&[(1, on(11)), (3, on(32)), (4, on(41))]));
        let keys: Vec<Key> = d.iter().map(|d| d.key.clone()).collect();
        assert_eq!(keys, [k(2), k(3), k(4)]);
        assert_eq!(d[0].found, Value::Gone);
        assert_eq!(d[1].expected, on(31));
        assert_eq!(d[1].found, on(32));
        assert_eq!(d[2].expected, Value::Gone);
    }

    #[test]
    fn a_turned_off_jar_is_drift_too() {
        let a = applied(&[(1, on(11))]);
        assert_eq!(drift(&a, &snap(&[(1, off(11))])).len(), 1);
    }

    #[test]
    fn pack_states_match_their_files() {
        let a = applied(&[(1, Value::PackDefault), (2, Value::PackOff), (3, Value::PackRemoved)]);
        assert!(drift(&a, &snap(&[(1, on(11)), (2, off(21))])).is_empty());
        let d = drift(&a, &snap(&[(2, on(21))]));
        assert_eq!(d.iter().map(|d| d.key.clone()).collect::<Vec<_>>(), [k(1), k(2)]);
    }

    #[test]
    fn an_unreadable_instance_has_no_drift() {
        let a = applied(&[(1, on(11))]);
        let disk = Snapshot { values: BTreeMap::new(), unreadable: true, ..Default::default() };
        assert!(drift(&a, &disk).is_empty());
    }

    #[test]
    fn other_keys_are_only_compared_when_scanned() {
        let mut a = applied(&[(1, on(11))]);
        a.insert(Key::Loader, Value::Text("neoforge-21.1".into()));
        let mut disk = snap(&[(1, on(11))]);
        assert!(drift(&a, &disk).is_empty());
        disk.values.insert(Key::Loader, Value::Text("neoforge-21.4".into()));
        assert_eq!(drift(&a, &disk).len(), 1);
    }

    #[test]
    fn sharing_drift_removes_only_what_is_missing() {
        let a = applied(&[(1, on(11)), (2, on(21)), (3, Value::PackDefault), (4, on(41))]);
        let d = drift(&a, &snap(&[(1, on(12)), (4, off(41))]));
        let edits = share_edits(&d, "x");
        let got: Vec<(Key, Value)> = edits.iter().map(|e| (e.key.clone(), e.now.clone())).collect();
        assert_eq!(got, [(k(2), Value::Gone), (k(3), Value::PackRemoved)]);
        assert!(edits.iter().all(|e| e.why == Why::SharedDrift && e.batch == "x"));
    }

    #[test]
    fn sharing_drift_adds_a_jar_only_this_pc_has() {
        // Key 5 was never applied (a jar added outside Hopper); key 1 is the
        // same file, so nothing differs there.
        let a = applied(&[(1, on(11)), (5, Value::Gone)]);
        let d = drift(&a, &snap(&[(1, on(11)), (5, on(51))]));
        let edits = share_edits(&d, "x");
        let got: Vec<(Key, Value)> = edits.iter().map(|e| (e.key.clone(), e.now.clone())).collect();
        assert_eq!(got, [(k(5), on(51))]);
        assert!(edits.iter().all(|e| e.why == Why::SharedDrift));
    }

    #[test]
    fn use_mine_shares_only_another_file_that_is_on() {
        // 1 another file, 2 missing, 3 turned off, 4 added here, 5 another
        // file but off, 6 a pack mod as the pack ships it.
        let a = applied(&[(1, on(11)), (2, on(21)), (3, on(31)), (4, Value::Gone), (5, on(51)), (6, Value::PackDefault)]);
        let d = drift(&a, &snap(&[(1, on(12)), (3, off(31)), (4, on(41)), (5, off(52)), (6, on(61))]));
        let edits = mine_edits(&d, "x");
        let got: Vec<(Key, Value)> = edits.iter().map(|e| (e.key.clone(), e.now.clone())).collect();
        assert_eq!(got, [(k(1), on(12))]);
        assert!(edits.iter().all(|e| e.why == Why::SharedDrift && e.batch == "x"));
    }

    #[test]
    fn remove_for_everyone_on_a_row_removes_whatever_differs() {
        let a = applied(&[(1, on(11)), (2, on(21)), (3, Value::PackDefault), (4, Value::Gone)]);
        let d = drift(&a, &snap(&[(1, on(12)), (3, Value::PackOff), (4, on(41))]));
        let got: Vec<(Key, Value)> = row_edits(&d, "x").into_iter().map(|e| (e.key, e.now)).collect();
        // Another file and a missing one go; a pack mod is removed as the
        // pack's; a jar only here is added, as "Add for everyone" does.
        assert_eq!(got, [(k(1), Value::Gone), (k(2), Value::Gone), (k(3), Value::PackRemoved), (k(4), on(41))]);
    }

    #[test]
    fn an_undo_save_makes_undo_edits() {
        let old = vec![addon(1, 12, true)];
        let new = vec![addon(1, 11, true)];
        let got = save_edits_as(&old, &new, mine, Why::undo_of_last());
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].key.clone(), got[0].now.clone(), got[0].why.clone()), (k(1), on(11), Why::undo_of_last()));
    }

    #[test]
    fn put_back_names_what_was_applied() {
        let a = applied(&[(1, on(11))]);
        let d = drift(&a, &snap(&[]));
        assert_eq!(put_back(&d), [(k(1), on(11))]);
    }

    #[test]
    fn a_save_makes_edits_for_adds_updates_switches_and_removals() {
        let old = [addon(1, 11, true), addon(2, 21, true), addon(3, 31, true), addon(4, 41, true)];
        let new = [addon(1, 12, true), addon(2, 21, false), addon(3, 31, true), addon(5, 51, true)];
        let got: Vec<(Key, Value)> = save_edits(&old, &new, mine).into_iter().map(|e| (e.key, e.now)).collect();
        assert_eq!(
            got,
            [(k(1), on(12)), (k(2), off(21)), (k(5), on(51)), (k(4), Value::Gone)]
        );
    }

    #[test]
    fn a_friends_change_or_undo_makes_no_edit() {
        let old = [addon(1, 11, true)];
        let new = [addon(1, 12, true)];
        assert!(save_edits(&old, &new, |_| None).is_empty());
    }

    #[test]
    fn an_unchanged_save_makes_no_edit() {
        let a = [addon(1, 11, true)];
        assert!(save_edits(&a, &a, mine).is_empty());
    }

    #[test]
    fn pack_mods_are_pack_states() {
        let mut shipped = addon(1, 11, true);
        shipped.from_pack = true;
        let mut off_it = shipped.clone();
        off_it.enabled = false;
        let got = save_edits(&[shipped.clone()], &[off_it.clone()], mine);
        assert_eq!(got[0].now, Value::PackOff);
        let got = save_edits(&[off_it], &[shipped.clone()], mine);
        assert_eq!(got[0].now, Value::PackDefault);
        let got = save_edits(&[shipped], &[], mine);
        assert_eq!(got[0].now, Value::PackRemoved);
    }

    #[test]
    fn a_modrinth_mod_is_named_by_its_modrinth_ids_and_old_records_still_match() {
        use crate::modrinth::num_id;
        let mut m = addon(0, 0, true);
        m.project_id = num_id("projAAAA");
        m.file_id = num_id("verBBBB");
        m.mr_project = "projAAAA".into();
        m.mr_version = "verBBBB".into();
        assert_eq!(key_of(&m), Key::Mod("mr:projAAAA".into()));
        assert_eq!(file_of(&m), "mr:verBBBB");
        // A friend's PC reads those ids back; the hash text it never could.
        assert_eq!(super::super::bridge::project_of(&key_of(&m)).and_then(|n| crate::modrinth::real_id(n).ok()).as_deref(), Some("projAAAA"));
        let mut legacy = BTreeMap::new();
        legacy_texts(&m, &key_of(&m), &mut legacy);
        let old = BTreeMap::from([(Key::Mod(format!("cf:{}", m.project_id)), Value::File { file: format!("cf:{}", m.file_id), on: true })]);
        let disk = Snapshot { values: BTreeMap::from([(key_of(&m), value_of(&m))]), unreadable: false, legacy };
        assert!(drift(&old, &disk).is_empty());
    }

    #[test]
    fn deleting_a_legacy_modrinth_mod_leaves_no_drift() {
        let mut m = addon(crate::modrinth::num_id("seedgen1"), crate::modrinth::num_id("ver11111"), true);
        m.mr_project = "seedgen1".into();
        m.mr_version = "ver11111".into();
        // Applied still holds the pre-migration `cf:<num_id>` entry alongside
        // the player's removal recorded under the new `mr:<project>` key.
        let applied = BTreeMap::from([
            (Key::Mod(format!("cf:{}", m.project_id)), Value::File { file: format!("cf:{}", m.file_id), on: true }),
            (key_of(&m), Value::Gone),
        ]);
        // Mod is gone from disk, so scan() has no legacy map for it.
        let disk = Snapshot::default();
        assert!(drift(&applied, &disk).is_empty());
    }

    #[test]
    fn a_pack_mod_on_another_file_is_that_files_change() {
        let mut shipped = addon(1, 11, true);
        shipped.from_pack = true;
        let mut newer = shipped.clone();
        newer.file_id = 13;
        let got = save_edits_in(&[shipped.clone()], &[newer.clone()], mine, Why::Player, true);
        assert_eq!(got[0].now, Value::File { file: "cf:13".into(), on: true });
        // Undo puts the old file back: that travels too.
        let got = save_edits_in(&[newer.clone()], &[shipped.clone()], mine, Why::Player, true);
        assert_eq!(got[0].now, Value::File { file: "cf:11".into(), on: true });
        // While the pack itself moves, every mod's file changes: not one each.
        let got = save_edits_in(&[shipped], &[newer], mine, Why::Player, false);
        assert_eq!(got[0].now, Value::PackDefault);
    }

    #[test]
    fn addons_outside_mods_carry_their_folder() {
        let mut shader = addon(5, 51, true);
        shader.class_id = crate::cf::CLASS_SHADERS;
        assert_eq!(key_of(&shader), Key::Mod("shader:cf:5".into()));
        let mut link = addon(0, 0, true);
        link.file_name = "thing.jar.disabled".into();
        assert_eq!(key_of(&link), Key::Mod("src:thing.jar".into()));
    }

    fn github_mod(tag: &str) -> Addon {
        let mut a = addon(crate::sources::src_id("github:o/r"), 5, true);
        a.file_name = format!("tweaks-{tag}.jar");
        a.source = Some(crate::sources::ModSource {
            kind: crate::sources::Kind::GitHub,
            url: "o/r".into(),
            seen: tag.into(),
            sha256: "cd".repeat(32),
            ..Default::default()
        });
        a
    }

    #[test]
    fn a_link_mod_is_named_by_its_source_and_its_file_carries_the_address() {
        let (v1, v2) = (github_mod("v1"), github_mod("v2"));
        // The key survives an update; the file id changes with the release.
        assert_eq!(key_of(&v1), Key::Mod("src:github:o/r".into()));
        assert_eq!(key_of(&v1), key_of(&v2));
        let Value::File { file, on } = value_of(&v1) else { panic!("a file") };
        assert!(on);
        let link = crate::synccore::link::LinkRef::parse(&file).expect("a link id");
        assert_eq!(link.download, "https://github.com/o/r/releases/download/v1/tweaks-v1.jar");
        assert_eq!(link.sha256, "cd".repeat(32));
        assert_ne!(file_of(&v1), file_of(&v2));
        // Turned off (".disabled") is the same file.
        let mut off = v1.clone();
        off.file_name.push_str(".disabled");
        assert_eq!(file_of(&off), file_of(&v1));
    }

    #[test]
    fn a_lock_put_on_or_off_is_its_own_record_and_the_scan_sees_it() {
        let (mut locked, plain) = (addon(1, 11, true), addon(1, 11, true));
        locked.locked = true;
        let got = save_edits(&[plain.clone()], &[locked.clone()], mine);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].key, Key::Lock("cf:1".into()));
        assert_eq!(got[0].now, Value::Text("all".into()));
        // The lock coming off is a record too ("Gone" is no lock).
        let off = save_edits(&[locked.clone()], &[plain.clone()], mine);
        assert_eq!((off[0].key.clone(), off[0].now.clone()), (Key::Lock("cf:1".into()), Value::Gone));
        // One update's file kept out is another kind of lock.
        let mut pinned = plain.clone();
        pinned.locked_version = "cf:12".into();
        assert_eq!(lock_of(&pinned), Value::Text("v:cf:12".into()));
        // Applying puts it back the way it was made.
        let mut a = plain;
        assert!(set_lock(&mut a, &lock_of(&pinned)));
        assert_eq!(a.locked_version, "cf:12");
        assert!(!a.locked);
        assert!(set_lock(&mut a, &Value::Text("all".into())) && a.locked && a.locked_version.is_empty());
        assert!(set_lock(&mut a, &Value::Gone) && !a.locked);
        assert!(!set_lock(&mut a, &Value::PackOff));
        // A mod added already locked comes with its lock.
        let added = save_edits(&[], &[locked], mine);
        assert!(added.iter().any(|e| e.key == Key::Lock("cf:1".into())));
    }

    #[test]
    fn a_pack_move_keeps_its_action_and_whether_it_went_back() {
        use crate::instances::{Instance, PackRef};
        let root = std::env::temp_dir().join("hopper-local-pack-moved-test");
        let at = |version: &str, date: &str| Instance {
            root: root.clone(),
            pack: Some(PackRef { project_id: crate::modrinth::num_id("AAAAAAAA"), file_id: crate::modrinth::num_id(version), mr_project: "AAAAAAAA".into(), mr_version: version.into(), file_date: date.into(), ..Default::default() }),
            ..Default::default()
        };
        let (old, new) = (at("BBBBBBBB", "2026-01-01T00:00:00Z"), at("CCCCCCCC", "2026-02-01T00:00:00Z"));
        note_pack_moved(&old, &new, Some("b1".into()));
        assert_eq!(take_pack_moved(&root), None, "not a group copy");
        watch(&root);
        note_pack_moved(&old, &new, None);
        note_pack_moved(&new, &new, Some("b1".into()));
        assert_eq!(take_pack_moved(&root), None, "a friend's sync, or no move");
        note_pack_moved(&old, &new, Some("b1".into()));
        assert_eq!(take_pack_moved(&root), Some(PackMoved { batch: "b1".into(), back: false }));
        note_pack_moved(&new, &old, Some("b2".into()));
        assert_eq!(take_pack_moved(&root), Some(PackMoved { batch: "b2".into(), back: true }));
        unwatch(&root);
    }

    #[test]
    fn only_watched_roots_queue_edits() {
        let root = std::env::temp_dir().join("hopper-local-watch-test-root");
        let other = std::env::temp_dir().join("hopper-local-watch-test-other");
        watch(&root);
        let edit = Edit { key: k(1), now: on(12), why: Why::Player, batch: String::new() };
        note(&root, edit.clone());
        note(&other, edit.clone());
        note_save(&root, &[addon(1, 11, true)], &[addon(1, 13, true)], mine, false);
        note_save(&other, &[addon(1, 11, true)], &[addon(1, 13, true)], mine, false);
        let got = take(&root);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], edit);
        assert_eq!(got[1].now, on(13));
        assert!(take(&root).is_empty());
        assert!(take(&other).is_empty());
        unwatch(&root);
        note(&root, edit);
        assert!(take(&root).is_empty());
    }

    /// A Minecraft change or a loader build picked here travels with the
    /// A pack update's last save moves the pack version and the loader on
    /// disk before the app reads the instance in again: until it has, the
    /// tick knows its loaded copy is behind (it posts the mods with the pack
    /// version, not a tick before), and once it has, it isn't any more.
    #[test]
    fn the_tick_knows_its_copy_is_behind_a_save() {
        let root = std::env::temp_dir().join(format!("hopper-sync-ahead-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let inst = |file_id: u64, loader: &str| crate::instances::Instance {
            root: root.clone(),
            loader: loader.into(),
            game_version: "1.21.1".into(),
            pack: Some(crate::instances::PackRef { project_id: 7, file_id, ..Default::default() }),
            ..Default::default()
        };
        let loaded = snapshot(&inst(1, "neoforge-21.1.200"));
        // Not a group copy: nothing is kept.
        note_disk(&inst(2, "neoforge-21.1.210"));
        assert!(!disk_ahead(&root, &loaded));
        watch(&root);
        note_disk(&inst(2, "neoforge-21.1.210"));
        assert!(disk_ahead(&root, &loaded));
        assert!(disk_ahead(&root, &loaded), "until the app reads it in");
        assert!(!disk_ahead(&root, &snapshot(&inst(2, "neoforge-21.1.210"))));
        // Caught up once: a later stale copy isn't held for it.
        assert!(!disk_ahead(&root, &loaded));
        // A save that wrote what is loaded already holds nothing.
        note_disk(&inst(1, "neoforge-21.1.200"));
        assert!(!disk_ahead(&root, &loaded));
        unwatch(&root);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// mods the same task changes, queued when it is saved; a pack update's
    /// loader stays with the pack version (the tick records those).
    #[test]
    fn a_saved_minecraft_or_loader_change_is_an_edit() {
        let inst = |mc: &str, loader: &str, pack: bool| crate::instances::Instance {
            game_version: mc.into(),
            loader: loader.into(),
            pack: pack.then(|| crate::instances::PackRef { project_id: 7, file_id: 1, ..Default::default() }),
            ..Default::default()
        };
        let text = |s: &str| Value::Text(s.into());
        let got = version_edits(&inst("1.21.1", "neoforge-21.1.200", false), &inst("1.21.4", "neoforge-21.4.90", false), Why::Player, "b1");
        assert_eq!(
            got,
            vec![
                Edit { key: Key::Loader, now: text("neoforge-21.4.90"), why: Why::Player, batch: "b1".into() },
                Edit { key: Key::Game, now: text("1.21.4"), why: Why::Player, batch: "b1".into() },
            ]
        );
        // Only the loader build moved.
        let got = version_edits(&inst("1.21.1", "neoforge-21.1.200", false), &inst("1.21.1", "neoforge-21.1.210", false), Why::Player, "");
        assert_eq!(got.iter().map(|e| e.key.clone()).collect::<Vec<_>>(), [Key::Loader]);
        // Nothing moved, or a modpack (its version is the pack's).
        assert!(version_edits(&inst("1.21.1", "neoforge-21.1.200", false), &inst("1.21.1", "neoforge-21.1.200", false), Why::Player, "").is_empty());
        assert!(version_edits(&inst("1.21.1", "neoforge-21.1.200", true), &inst("1.21.4", "neoforge-21.4.90", true), Why::Player, "").iter().all(|e| e.key != Key::Game));
        let mut moved = inst("1.21.4", "neoforge-21.4.90", true);
        moved.pack.as_mut().unwrap().file_id = 2;
        assert!(version_edits(&inst("1.21.1", "neoforge-21.1.200", true), &moved, Why::Player, "").is_empty());
    }

    #[test]
    fn switching_on_java_drops_only_its_private_saves_even_across_restart() {
        let root = std::env::temp_dir().join(format!("hopper-local-switch-{}", std::process::id()));
        watch(&root);
        let other = Edit { key: Key::JvmArgs, now: Value::Text("-XX:+UseG1GC".into()), why: Why::Player, batch: String::new() };
        note(&root, other.clone());
        note(&root, Edit { key: Key::Java, now: Value::Text("minecraft 25".into()), ..other.clone() });
        discard_before_sharing(&root, &Key::Java);
        forget_in_memory(&root);
        watch(&root);
        assert_eq!(take(&root), vec![other]);
        unwatch(&root);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A change saved just before Hopper closes still becomes a record on the
    /// next start (user report 2026-11-26: the player updated mods and closed
    /// Hopper before the group had them).
    #[test]
    fn queued_edits_survive_closing_hopper() {
        let root = std::env::temp_dir().join(format!("hopper-local-queue-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        watch(&root);
        let edit = Edit { key: k(1), now: on(12), why: Why::Player, batch: "b".into() };
        note(&root, edit.clone());
        forget_in_memory(&root);
        watch(&root);
        assert_eq!(take(&root), vec![edit.clone()], "the queue came back from disk");
        assert!(!queue_path(&root).exists(), "taken edits leave the disk");
        forget_in_memory(&root);
        watch(&root);
        assert!(take(&root).is_empty(), "nothing is recorded twice");
        // A copy that stops being shared drops what it had queued.
        note(&root, edit);
        unwatch(&root);
        watch(&root);
        assert!(take(&root).is_empty());
        unwatch(&root);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A Java picked by path travels as its build and version; one whose
    /// build couldn't be read isn't shared at all, and back to Automatic is.
    #[test]
    fn a_picked_java_is_shared_as_build_and_version_never_its_path() {
        let graal = JavaInstall { exe: "C:/j/graal25/bin/javaw.exe".into(), version: "25.0.1".into(), major: 25, vendor: "Oracle Corporation".into(), is_64bit: true, graalvm: true };
        let old = LaunchSettings::default();
        let new = LaunchSettings { java_path: "C:/j/graal25/bin/javaw.exe".into(), ..Default::default() };
        let edits = settings_edits(&old, &new, Some(&graal), Why::Player, "b");
        assert_eq!(edits.len(), 1, "{edits:?}");
        assert_eq!((&edits[0].key, &edits[0].now), (&Key::Java, &Value::Text("graalvm 25".into())));
        assert!(!edits[0].now.text().contains("C:"));
        assert!(settings_edits(&old, &new, None, Why::Player, "b").is_empty());
        let back = settings_edits(&new, &old, None, Why::Player, "b");
        assert_eq!(back.iter().map(|e| e.now.text()).collect::<Vec<_>>(), vec!["auto"]);
        // A comment or spacing only is no change for friends.
        let spaced = LaunchSettings { java_args: "-XX:+UseZGC".into(), ..Default::default() };
        let commented = LaunchSettings { java_args: "  -XX:+UseZGC  # fast\n".into(), ..Default::default() };
        assert!(settings_edits(&spaced, &commented, None, Why::Player, "b").is_empty());
    }
}
