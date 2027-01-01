//! An instance's History (kept in its `.hopper-backups` folder): what was
//! removed, updated, switched or edited, by when, with where each file came
//! from, to undo.
//!
//! A mod jar CurseForge or Modrinth knows isn't copied: it's deleted, and a
//! small `<name>.hopper-ref` note of which file it was (project, file, hash,
//! name, its entry) takes its place. Undo downloads it again (hash-checked,
//! [`crate::undo`]). Only what can't be downloaded again is kept as a copy:
//! jars with no known source, and the small text files Hopper changes
//! (configs, options.txt).

use crate::instances::{Addon, Instance};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// After a jar's name: the note that stands in for it.
pub const REF_EXT: &str = ".hopper-ref";

/// Which CurseForge or Modrinth file a set-aside jar was.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ref {
    /// Modrinth ids are hashed in, as on an addon ([`crate::source`]).
    pub project_id: u64,
    pub file_id: u64,
    pub file_name: String,
    /// Lower-case hex, of the jar as it was.
    pub sha1: String,
    pub size: u64,
    /// The Modrinth version id itself: the hashed `file_id` only maps back
    /// while this run has seen it.
    #[serde(default)]
    pub mr_version: String,
    /// The Modrinth project (slug or id), to list its other versions when
    /// this one is gone.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mr_project: String,
    /// The mod's name, for History.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Its entry in the instance as it was (on or off, from the pack, when
    /// added), put back by Undo. Absent in notes made before 0.40.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub addon: Option<crate::instances::Addon>,
}

pub(crate) fn ref_path(jar: &Path) -> PathBuf {
    let mut s = jar.as_os_str().to_owned();
    s.push(REF_EXT);
    PathBuf::from(s)
}

/// The jar, or the note standing in for it, is there.
pub fn exists(jar: &Path) -> bool {
    jar.exists() || ref_path(jar).is_file()
}

/// Only the note is there: restoring `jar` downloads it.
pub fn is_ref(jar: &Path) -> bool {
    !jar.exists() && ref_path(jar).is_file()
}

pub(crate) fn read_ref(jar: &Path) -> Option<Ref> {
    serde_json::from_slice(&fs::read(ref_path(jar)).ok()?).ok()
}

pub(crate) fn sha1_of(p: &Path) -> std::io::Result<String> {
    use std::io::Read as _;
    let mut f = fs::File::open(p)?;
    let mut h = sha1_smol::Sha1::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.digest().to_string())
}

/// Whether CurseForge / Modrinth still hands out exactly this file.
type Check = fn(r: &Ref) -> bool;
/// Downloads a note's file to a path, checked against its hash.
type Fetch = fn(r: &Ref, dest: &Path) -> anyhow::Result<()>;

/// The note's file as CurseForge or Modrinth lists it now.
pub(crate) fn remote_file(r: &Ref) -> anyhow::Result<crate::cf::File> {
    if r.mr_version.is_empty() {
        crate::source::file(r.project_id, r.file_id)
    } else {
        Ok(mr_file_of(crate::modrinth::version(&r.mr_version)?, &r.sha1))
    }
}

/// The file of Modrinth version `v` that is the jar with `sha1`: a version
/// can carry several, and a modpack lists the one it uses by its hash, which
/// needn't be the version's main file.
fn mr_file_of(mut v: crate::modrinth::Version, sha1: &str) -> crate::cf::File {
    if let Some(i) = v.files.iter().position(|f| f.hashes.get("sha1").is_some_and(|h| h.eq_ignore_ascii_case(sha1))) {
        let f = v.files.swap_remove(i);
        v.files = vec![f];
    }
    crate::modrinth::version_to_file(&v)
}

fn check_online(r: &Ref) -> bool {
    let Ok(f) = remote_file(r) else { return false };
    can_stand_in(r, &f, |f| crate::cf::download_url(f).is_ok())
}

/// A note may stand in for the jar only when the site's `f` is the very file
/// `r` was and `hands_out` says Hopper can download it through the API. The
/// second part is not a given: an author can turn third-party downloads off
/// per file, and then only the website has it, so History must keep the jar.
/// `hands_out` is asked last: a file with no URL of its own costs a request.
fn can_stand_in(r: &Ref, f: &crate::cf::File, hands_out: impl FnOnce(&crate::cf::File) -> bool) -> bool {
    f.sha1().is_some_and(|h| h == r.sha1) && f.file_length == r.size && hands_out(f)
}

fn fetch_online(r: &Ref, dest: &Path) -> anyhow::Result<()> {
    let f = remote_file(r)?;
    // Not downloadable through the API: say so as the typed error, so Undo
    // can send the player to the file's page instead of failing.
    if crate::cf::website_only(&f)? {
        return Err(website_only_of(r, &f).into());
    }
    let url = crate::cf::download_url(&f)?;
    crate::cf::download_checked(&url, dest, &crate::cf::Expect { len: r.size, sha1: r.sha1.clone() }, None, |_| {})
}

/// The error for a note whose file only the CurseForge website hands out.
pub(crate) fn website_only_of(r: &Ref, f: &crate::cf::File) -> crate::cf::WebsiteOnly {
    // The project's page is known from the entry the note kept; else the
    // site is asked, and a failure leaves the page out (the message copes).
    let page = r
        .addon
        .as_ref()
        .map(|a| a.page.clone())
        .filter(|p| !p.is_empty())
        .or_else(|| crate::source::get_mod(r.project_id).ok().map(|m| m.page()))
        .unwrap_or_default();
    crate::cf::WebsiteOnly {
        name: if r.name.is_empty() { f.display_name.clone() } else { r.name.clone() },
        file_name: r.file_name.clone(),
        url: if page.is_empty() { String::new() } else { crate::cf::file_page(&page, r.file_id) },
    }
}

fn offline_check(_: &Ref) -> bool {
    false
}

fn offline_fetch(_: &Ref, _: &Path) -> anyhow::Result<()> {
    anyhow::bail!("offline in tests")
}

thread_local! {
    // Tests swap these per thread, so tests running side by side don't
    // see each other's.
    static HOOKS: std::cell::Cell<Option<(Check, Fetch)>> = const { std::cell::Cell::new(None) };
}

pub(crate) fn hooks() -> (Check, Fetch) {
    let default: (Check, Fetch) = if cfg!(test) { (offline_check, offline_fetch) } else { (check_online, fetch_online) };
    HOOKS.with(|h| h.get()).unwrap_or(default)
}

#[cfg(test)]
pub(crate) fn set_test_hooks(check: Check, fetch: Fetch) {
    HOOKS.with(|h| h.set(Some((check, fetch))));
}

/// Beside a backup's files: the CurseForge / Modrinth file each jar was,
/// to turn the copy into a note later ([`slim`]).
const IDS: &str = ".ids.json";
/// Beside a History folder's files: what set them aside, when not the user.
const REASON: &str = ".reason";

/// Marks every History folder made since `since` (unix seconds) as set
/// aside by `reason` ("Clean update").
pub fn mark_reason(root: &Path, since: u64, reason: &str) {
    for d in fs::read_dir(root.join(crate::sync::BACKUP_DIR)).into_iter().flatten().flatten() {
        let Some(stamp) = d.file_name().to_str().and_then(|s| s.parse::<u64>().ok()) else { continue };
        if stamp >= since {
            let _ = fs::write(d.path().join(REASON), reason);
        }
    }
}

/// Beside a History folder's files: the pack update that set them aside.
const PACK: &str = ".pack-update.json";

/// The pack update a History entry came from: "All the Mods 10", "1.80.0".
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PackMark {
    pub name: String,
    /// The version it is about: what the update went to, or, for an update
    /// put back ([`PackMark::undone`]), what it went back to.
    pub version: String,
    /// What the instance or server recorded before this change, to put
    /// back with the mods. Empty in marks made before Hopper kept it.
    pub before: Option<PackBefore>,
    /// The pack file the record named after this change: if it names
    /// another one by the time of Undo, the pack moved on and stays.
    pub file_id: u64,
    /// This entry is an update put back; its mods read as rolled back.
    pub undone: bool,
    /// It went to an older version ([`PackMark::goes_back`]). `None` in
    /// marks made before Hopper kept it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub back: Option<bool>,
    /// Files the update added, which Undo all takes out again: History lists
    /// only what was set aside, and a new jar left beside the old one put
    /// back stops the game.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub came: Vec<String>,
    /// Files it took out with nothing in their place: what undoing the
    /// undo takes out again.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub went: Vec<String>,
    /// Mod files it swapped, old name and new: a server's mods have no
    /// entries that say which jar took whose place.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub swaps: Vec<(String, String)>,
    /// What the update left yours ([`crate::packdiff::Stayed`]), for the list
    /// in the update panel and History.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stayed: Vec<crate::packdiff::Stayed>,
    /// The History folder (its time) of the update this is an Undo or Redo of:
    /// it shows in that row ([`crate::undone`]). 0 for a change of its own.
    #[serde(skip_serializing_if = "is_zero")]
    pub of: u64,
    /// With `of`: left by an Undo, not a Redo.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub reversed: bool,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

impl PackMark {
    pub fn new(name: String, version: String) -> Self {
        PackMark { name, version, ..Default::default() }
    }

    /// "Rolled back pack", not "Updated pack": undoing a rollback goes
    /// forward again.
    pub fn goes_back(&self) -> bool {
        self.back.unwrap_or(self.undone)
    }

    /// The same version put on again.
    pub fn again(&self) -> bool {
        let was = self.before.as_ref().map_or(0, |b| match &b.server {
            Some(m) => m.pack_file_id,
            None => b.pack.as_ref().map_or(0, |p| p.file_id),
        });
        was != 0 && was == self.file_id
    }

    /// The words around the pack's name and its version: ("Updated pack",
    /// "to").
    pub fn words(&self) -> (&'static str, &'static str) {
        match () {
            _ if self.again() && self.undone => ("Undid reinstall of pack", "at"),
            _ if self.again() => ("Reinstalled pack", "at"),
            _ if self.goes_back() => ("Rolled back pack", "to"),
            _ => ("Updated pack", "to"),
        }
    }
}

/// An instance's or server's own pack record before a pack update: what
/// Undo all puts back so its header and the update offer match the files.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PackBefore {
    /// The pack: project, file, version and server pack file.
    pub pack: Option<crate::instances::PackRef>,
    /// The loader with its version ("neoforge-21.1.256"), when the update
    /// can change it (an instance's).
    pub loader: String,
    pub game_version: String,
    /// An instance's `manifest.json`, the pack's own list of its mods.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub manifest: String,
    /// A server's own pack record (`.hopper-server-pack.json`).
    pub server: Option<crate::server_pack_update::Marker>,
    /// A server's pack link (`.hopper-pack.json`).
    pub link: Option<crate::hosting::pack_link::PackLink>,
}

impl PackBefore {
    /// What an instance records now.
    pub fn of_instance(inst: &crate::instances::Instance) -> Self {
        PackBefore {
            pack: inst.pack.clone(),
            loader: inst.loader.clone(),
            game_version: inst.game_version.clone(),
            manifest: fs::read_to_string(inst.root.join("manifest.json")).unwrap_or_default(),
            ..Default::default()
        }
    }

    /// What the server in `root` records now: its server pack record, its
    /// link and the pack its hopper.json names. Its loader isn't in it: a
    /// server's loader is files, which History puts back on its own.
    pub fn of_server(root: &Path) -> Self {
        PackBefore {
            pack: crate::instances::load(root).and_then(|i| i.pack),
            server: crate::server_pack_update::recorded(root),
            link: crate::hosting::pack_link::read(root),
            ..Default::default()
        }
    }
}

/// Marks every History folder made since `since` (unix seconds) as part of
/// updating the pack to `m`. A pack update sets mods and configs aside over
/// many seconds, one folder each; History shows them as one entry.
pub fn mark_pack(root: &Path, since: u64, m: &PackMark) {
    let Ok(body) = serde_json::to_vec(m) else { return };
    for d in fs::read_dir(root.join(crate::sync::BACKUP_DIR)).into_iter().flatten().flatten() {
        let Some(stamp) = d.file_name().to_str().and_then(|s| s.parse::<u64>().ok()) else { continue };
        if stamp >= since {
            let _ = fs::write(d.path().join(PACK), &body);
        }
    }
    crate::undone::keep_pack(root, m);
}

/// The update `m` was undone whole: its notes of the mods it brought or
/// turned on or off go. Those that came in an older one's place show with that one ([`history`]),
/// so without it they would surface as "3 added" of an update that is gone.
pub(crate) fn forget_notes(root: &Path, m: &PackMark) {
    use crate::actor::Did;
    // The update's own folders don't name themselves ([`PackMark::of`]).
    let m = &PackMark { of: 0, ..m.clone() };
    for d in fs::read_dir(root.join(crate::sync::BACKUP_DIR)).into_iter().flatten().flatten() {
        let dir = d.path();
        if read_pack(&dir).map(|p| PackMark { of: 0, ..p }).as_ref() != Some(m) {
            continue;
        }
        for r in crate::actor::read_records(&dir).into_iter().filter(|r| matches!(r.did, Did::Added | Did::On | Did::Off)) {
            crate::actor::forget_record(&dir, &r.key, r.did);
        }
    }
}

/// `rel` is about to take the pack's copy, picked after the update that
/// started at `since`. Part of that update, so its Undo reverses this too:
/// your file is kept in the update's folder (unless the update kept it
/// already), and one that isn't there goes again.
pub fn join_update(root: &Path, since: u64, rel: &str) -> anyhow::Result<()> {
    let mut dirs: Vec<(u64, PathBuf, PackMark)> = fs::read_dir(root.join(crate::sync::BACKUP_DIR))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|d| Some((d.file_name().to_str()?.parse().ok()?, d.path())))
        .filter(|(stamp, _)| *stamp >= since)
        .filter_map(|(stamp, d)| read_pack(&d).filter(|m| !m.undone).map(|m| (stamp, d, m)))
        .collect();
    dirs.sort_by_key(|(stamp, ..)| *stamp);
    let Some((_, newest, _)) = dirs.last() else { return Ok(()) };
    let path = root.join(rel);
    if path.is_file() {
        // Kept by the update (under "pack-update/") or by an earlier pick: a
        // second copy would be a later version of your file.
        if update_copy(root, since, rel).is_none() {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let dest = (1..).map(|n| newest.join(if n == 1 { name.to_string() } else { format!("{n}-{name}") })).find(|p| !exists(p)).unwrap_or_default();
            fs::copy(&path, &dest)?;
            record(newest, &dest, rel);
        }
        return Ok(());
    }
    // The same mark in every folder: that is what makes them one entry.
    for (_, d, mut m) in dirs {
        if !m.came.iter().any(|c| c.eq_ignore_ascii_case(rel)) {
            m.came.push(rel.to_string());
            fs::write(d.join(PACK), serde_json::to_vec(&m)?)?;
        }
    }
    Ok(())
}

/// Your copy of `rel` from before the pack update that started at `since`,
/// as that update's History entry keeps it: set aside by the update, or by
/// [`join_update`] when the pack's copy was picked after it. The oldest,
/// which is what the update's Undo puts back.
pub fn update_copy(root: &Path, since: u64, rel: &str) -> Option<PathBuf> {
    let mut sets = list(root);
    sets.retain(|s| s.when >= since as i64 && s.pack.as_ref().is_some_and(|m| !m.undone));
    sets.sort_by_key(|s| s.when);
    sets.into_iter().flat_map(|s| s.files).find(|f| f.restore_to.eq_ignore_ascii_case(rel) && exists(&f.path)).map(|f| f.path)
}

pub(crate) fn read_pack(dir: &Path) -> Option<PackMark> {
    fs::read(dir.join(PACK)).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

/// Beside a History folder's files: the change of the game's Minecraft
/// version it is part of ([`McMark`] as JSON; before Hopper kept what it
/// was before, only the version it moved to: "1.21.4").
const MINECRAFT: &str = ".minecraft.txt";

/// A change of the game's Minecraft version, as History tells it and as
/// Undo all puts it back.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct McMark {
    /// The version it moved the game to, and the loader with it (an
    /// instance's loader id: "neoforge-21.4.90"; a server's kind and
    /// version the same way: "vanilla-", "paper-123").
    pub to: String,
    pub to_loader: String,
    /// What the game was on before: what Undo all puts back. Empty in marks
    /// from before Hopper kept it.
    pub from: String,
    pub from_loader: String,
    /// It is Undo all putting an earlier change back.
    pub undone: bool,
    /// The History folder (its time) of the change this is an Undo or Redo
    /// of, as [`PackMark::of`].
    #[serde(skip_serializing_if = "is_zero")]
    pub of: u64,
}

impl McMark {
    /// Undo all can put the version back too.
    pub fn can_put_back(&self) -> bool {
        !self.from.is_empty()
    }

    /// The mark of Undo all's putting `self` back, which can be undone in
    /// turn.
    pub fn flipped(&self) -> McMark {
        McMark { to: self.from.clone(), to_loader: self.from_loader.clone(), from: self.to.clone(), from_loader: self.to_loader.clone(), undone: !self.undone, of: self.of }
    }
}

/// Marks every History folder made since `since` (unix seconds) as part of
/// the Minecraft change `m`. Its mods got the files made for that version,
/// which are often older than the ones they had: judged by their dates they
/// read "rolled back". History says "switched" and names the version
/// instead.
pub fn mark_minecraft(root: &Path, since: u64, m: &McMark) {
    if m.to.is_empty() {
        return;
    }
    let Ok(body) = serde_json::to_vec(m) else { return };
    for d in fs::read_dir(root.join(crate::sync::BACKUP_DIR)).into_iter().flatten().flatten() {
        let Some(stamp) = d.file_name().to_str().and_then(|s| s.parse::<u64>().ok()) else { continue };
        if stamp >= since {
            let _ = fs::write(d.path().join(MINECRAFT), &body);
        }
    }
    crate::undone::keep_minecraft(root, m);
}

pub(crate) fn read_minecraft(dir: &Path) -> Option<McMark> {
    let text = fs::read_to_string(dir.join(MINECRAFT)).ok()?;
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    // The first marks held only the version it moved to.
    Some(serde_json::from_str(text).unwrap_or_else(|_| McMark { to: text.to_string(), ..Default::default() }))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Cand {
    project_id: u64,
    file_id: u64,
    file_name: String,
    #[serde(default)]
    mr_version: String,
    /// Looked up already and kept as a copy (not downloadable as it is).
    #[serde(default)]
    keep: bool,
    #[serde(default)]
    mr_project: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    addon: Option<crate::instances::Addon>,
}

impl Cand {
    #[cfg(test)]
    pub(crate) fn project_id(&self) -> u64 {
        self.project_id
    }

    fn to_ref(&self, sha1: String, size: u64) -> Ref {
        Ref {
            project_id: self.project_id,
            file_id: self.file_id,
            file_name: self.file_name.clone(),
            sha1,
            size,
            mr_version: self.mr_version.clone(),
            mr_project: self.mr_project.clone(),
            name: self.name.clone(),
            addon: self.addon.clone(),
        }
    }
}

/// Which CurseForge / Modrinth file `path` (a jar, or a pack's zip, in
/// `root` about to be set aside) is, when the instance knows. Read before it
/// moves. Cheap: no network. A pack's entry goes with it too, so Undo from
/// History brings its row back whole (name, author, source, date added).
pub(crate) fn ids_for(root: &Path, path: &Path) -> Option<Cand> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    let base = name.strip_suffix(".disabled").unwrap_or(&name);
    // Configs and other files are never an entry: no read of the instance.
    if !is_jar(base) && !base.to_lowercase().ends_with(".zip") {
        return None;
    }
    if let Some(c) = HELD.with(|h| h.borrow_mut().ids(root, base)) {
        return c;
    }
    let inst = crate::instances::load_as_saved(root)?;
    let a = inst.addons.iter().find(|a| known(a) && a.file_name.eq_ignore_ascii_case(base))?;
    Some(cand_of(a))
}

/// A mod CurseForge or Modrinth knows, by its ids; or a jar of the pack's
/// own files that no site knows, whose entry goes along so Undo brings its
/// name back ([`own_entry`]).
fn known(a: &crate::instances::Addon) -> bool {
    (a.project_id != 0 && a.file_id != 0) || (a.from_pack && crate::install::is_bare(a) && crate::packjar::is_named(a))
}

/// The entry noted beside `f` for a jar no site knows. Not in [`Saved::src`]:
/// that says where to download it again.
pub(crate) fn own_entry(f: &Saved) -> Option<crate::instances::Addon> {
    let b = fs::read(f.path.parent()?.join(IDS)).ok()?;
    let mut ids: std::collections::BTreeMap<String, Cand> = serde_json::from_slice(&b).ok()?;
    ids.remove(&f.name).filter(|c| c.project_id == 0)?.addon
}

/// Many files set aside in one go (Select all, Remove): until the guard
/// drops, on this thread, History's notes beside them are kept in memory
/// and written once at the end, and which mod each jar is comes from one
/// read of the instance. Re-reading hopper.json and rewriting notes that
/// grow with every file made removing 600 mods take seconds. Nothing may
/// read those notes back on this thread before the guard drops.
pub fn batch_notes() -> NotesBatch {
    HELD.with(|h| h.borrow_mut().depth += 1);
    NotesBatch(())
}

#[must_use = "the notes are written when this is dropped"]
pub struct NotesBatch(());

impl Drop for NotesBatch {
    fn drop(&mut self) {
        let notes = HELD.with(|h| {
            let mut h = h.borrow_mut();
            h.depth -= 1;
            if h.depth > 0 {
                return Vec::new();
            }
            h.ids.clear();
            std::mem::take(&mut h.notes)
        });
        for (p, v, write) in notes {
            let _ = fs::write(&p, write(v.as_ref()));
        }
    }
}

/// A note file held by [`batch_notes`], and how to write it.
type HeldNote = (PathBuf, Box<dyn std::any::Any>, fn(&dyn std::any::Any) -> Vec<u8>);
/// hopper.json's time and size and CurseForge's file's time, when the ids
/// were read.
type Stamp = (Option<std::time::SystemTime>, u64, Option<std::time::SystemTime>);

#[derive(Default)]
struct Held {
    depth: u32,
    notes: Vec<HeldNote>,
    /// By instance: its known mods by file name (lower case), as read at the stamp.
    ids: std::collections::HashMap<PathBuf, (Stamp, std::collections::HashMap<String, Cand>)>,
}

impl Held {
    /// [`ids_for`] from the instance read once per batch; `None` outside one.
    fn ids(&mut self, root: &Path, base: &str) -> Option<Option<Cand>> {
        if self.depth == 0 {
            return None;
        }
        let meta = |p: &Path| fs::metadata(p).ok();
        let own = meta(&root.join(crate::instances::HOPPER_FILE));
        let stamp = (
            own.as_ref().and_then(|m| m.modified().ok()),
            own.map_or(0, |m| m.len()),
            meta(&root.join("minecraftinstance.json")).and_then(|m| m.modified().ok()),
        );
        // Read again only when the instance changed on disk meanwhile.
        if self.ids.get(root).is_none_or(|(s, _)| *s != stamp) {
            let mut by_file = std::collections::HashMap::new();
            for a in crate::instances::load_as_saved(root).into_iter().flat_map(|i| i.addons).filter(known) {
                // The first entry of a name wins, as in `ids_for`.
                by_file.entry(a.file_name.to_ascii_lowercase()).or_insert_with(|| cand_of(&a));
            }
            self.ids.insert(root.to_path_buf(), (stamp, by_file));
        }
        Some(self.ids.get(root).and_then(|(_, m)| m.get(&base.to_ascii_lowercase()).cloned()))
    }
}

thread_local! {
    static HELD: std::cell::RefCell<Held> = std::cell::RefCell::new(Held::default());
}

/// Reads a note file (JSON) of a History folder, changes it with `f` and
/// writes it back; inside [`batch_notes`] only once, when it ends.
pub(crate) fn edit_note<T>(p: &Path, f: impl FnOnce(&mut T))
where
    T: Default + Serialize + serde::de::DeserializeOwned + 'static,
{
    fn read<T: Default + serde::de::DeserializeOwned>(p: &Path) -> T {
        fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    fn write<T: Serialize + 'static>(v: &dyn std::any::Any) -> Vec<u8> {
        v.downcast_ref::<T>().and_then(|v| serde_json::to_vec_pretty(v).ok()).unwrap_or_default()
    }
    // Handed back when the note isn't held.
    let f = HELD.with(|h| {
        let mut h = h.borrow_mut();
        if h.depth == 0 {
            return Some(f);
        }
        let i = match h.notes.iter().position(|(q, ..)| q == p) {
            Some(i) => i,
            None => {
                h.notes.push((p.to_path_buf(), Box::new(read::<T>(p)), write::<T>));
                h.notes.len() - 1
            }
        };
        match h.notes[i].1.downcast_mut::<T>() {
            Some(v) => {
                f(v);
                None
            }
            None => Some(f),
        }
    });
    if let Some(f) = f {
        // Installs running at once set files aside in the same folder.
        static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let mut v = read::<T>(p);
        f(&mut v);
        let _ = fs::write(p, serde_json::to_vec_pretty(&v).unwrap_or_default());
    }
}

fn cand_of(a: &crate::instances::Addon) -> Cand {
    Cand {
        project_id: a.project_id,
        file_id: a.file_id,
        file_name: a.file_name.clone(),
        mr_version: a.mr_version.clone(),
        keep: false,
        mr_project: a.mr_project.clone(),
        name: a.name.clone(),
        addon: Some(a.clone()),
    }
}

/// Notes beside the jar `dest`, already set aside, which mod it was (`a`, the
/// entry as it was before): History then names the mod and its source instead
/// of the file. For a caller that moved the jar itself and can't read the
/// entry from the instance any more (a friend's removal or update, where
/// the entry is gone by the time the jar is filed). A mod the sites don't know
/// stays a file name.
pub fn note_addon(dest: &Path, a: &crate::instances::Addon) {
    if known(a) {
        note_ids(dest, &cand_of(a), false);
    }
}

/// Notes beside the copy `dest` which file it was, so History still says
/// "Updated 1.2 → 1.3" and Undo puts its entry back, as for a note.
/// `keep`: already found not downloadable, so [`slim`] leaves it be;
/// otherwise slim asks the site later and may swap it for a note.
pub(crate) fn note_ids(dest: &Path, c: &Cand, keep: bool) {
    let (Some(dir), Some(name)) = (dest.parent(), dest.file_name()) else { return };
    edit_note(&dir.join(IDS), |map: &mut std::collections::BTreeMap<String, Cand>| {
        // One no site knows has nothing to ask a site about.
        map.insert(name.to_string_lossy().into_owned(), Cand { keep: keep || c.project_id == 0, ..c.clone() });
    });
}

/// Notes in History that the mod at `path` (one CurseForge or Modrinth
/// knows, turned off) is about to be turned on, without moving it: Undo
/// puts its entry back as it was, off. Nothing for a jar with no known
/// source.
pub fn note_before_switch(root: &Path, path: &Path) -> anyhow::Result<()> {
    let Some(c) = ids_for(root, path).filter(|c| c.project_id != 0) else { return Ok(()) };
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let dir = root.join(crate::sync::BACKUP_DIR).join(stamp.to_string());
    fs::create_dir_all(&dir)?;
    let dest = dir.join(&c.file_name);
    let r = c.to_ref(sha1_of(path)?, fs::metadata(path)?.len());
    let (check, _) = hooks();
    if check(&r) {
        fs::write(ref_path(&dest), serde_json::to_vec_pretty(&r)?)?;
    } else {
        // Only the website has it (or the site can't be asked): Undo would
        // have nothing to download, so History keeps a copy.
        fs::copy(path, &dest)?;
        note_ids(&dest, &c, true);
    }
    // Undo reads "off" from the place it goes back to.
    if let Some(a) = &c.addon {
        let off = if a.enabled { "" } else { ".disabled" };
        record(&dir, &dest, &format!("{}/{}{off}", a.folder(), a.file_name));
    }
    crate::retention::schedule(root);
    Ok(())
}

/// Backups younger than this keep their copies, so an Undo right after an
/// action never has to download anything.
const SLIM_AFTER_SECS: i64 = 10 * 60;

/// The same for a pack update: a big pack alone takes minutes to load, and
/// its Undo would download hundreds of MB again.
const SLIM_PACK_AFTER_SECS: i64 = 24 * 60 * 60;

/// Turns jar copies in `root`'s backups that CurseForge or Modrinth hands
/// out again byte for byte into notes ([`REF_EXT`]). Asks online, so it
/// runs in the background. Returns the bytes it saved.
pub fn slim(root: &Path) -> u64 {
    slim_older_than(root, SLIM_AFTER_SECS)
}

fn slim_older_than(root: &Path, age: i64) -> u64 {
    let now = crate::time::now();
    let (check, _) = hooks();
    let mut saved = 0;
    for d in fs::read_dir(root.join(crate::sync::BACKUP_DIR)).into_iter().flatten().flatten() {
        let dir = d.path();
        let ids = dir.join(IDS);
        let Ok(b) = fs::read(&ids) else { continue };
        let stamp = d.file_name().to_str().and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
        // `age` 0: the player asked for the space now.
        let age = if age > 0 && read_pack(&dir).is_some() { age.max(SLIM_PACK_AFTER_SECS) } else { age };
        if now - stamp < age {
            continue;
        }
        let mut map: std::collections::BTreeMap<String, Cand> = serde_json::from_slice(&b).unwrap_or_default();
        for (name, c) in map.iter_mut().filter(|(_, c)| !c.keep) {
            let jar = dir.join(name);
            let (Ok(md), Ok(sha1)) = (fs::metadata(&jar), sha1_of(&jar)) else {
                c.keep = true;
                continue;
            };
            let r = c.to_ref(sha1, md.len());
            if !check(&r) {
                c.keep = true;
                continue;
            }
            // The note first, then the copy goes: never neither.
            let note = ref_path(&jar);
            if fs::write(&note, serde_json::to_vec_pretty(&r).unwrap_or_default()).is_ok() {
                if fs::remove_file(&jar).is_ok() {
                    saved += r.size;
                } else {
                    let _ = fs::remove_file(&note);
                    c.keep = true;
                }
            }
        }
        map.retain(|name, c| c.keep && dir.join(name).is_file());
        if map.is_empty() {
            let _ = fs::remove_file(&ids);
        } else {
            let _ = fs::write(&ids, serde_json::to_vec_pretty(&map).unwrap_or_default());
        }
    }
    saved
}

/// Makes sure `jar` is there: when only its note is, downloads the file
/// again from CurseForge or Modrinth (checked against its hash) and drops
/// the note.
pub fn materialize(jar: &Path) -> anyhow::Result<()> {
    if jar.exists() || !ref_path(jar).is_file() {
        return Ok(());
    }
    let r = read_ref(jar).ok_or_else(|| anyhow::anyhow!("{}: its backup note can't be read", jar.display()))?;
    let (_, fetch) = hooks();
    fetch(&r, jar).map_err(|e| match e.downcast::<crate::cf::WebsiteOnly>() {
        // Kept typed, for callers that send the player to the page.
        Ok(w) => w.into(),
        Err(e) => anyhow::anyhow!("{}: History keeps only where to download it, and downloading it again failed: {e:#}", r.file_name),
    })?;
    let _ = fs::remove_file(ref_path(jar));
    Ok(())
}

/// The newest backup of `original` made at `since` (unix seconds) or later,
/// in a `.hopper-backups/<time>/` folder (repeats are numbered `2-name`):
/// the jar's path there, which may be only its note ([`exists`]).
pub fn find(root: &Path, original: &Path, since: u64) -> Option<PathBuf> {
    SetAside::read(root, since).newest(original, since)
}

/// What the History folders from `since` on hold, by the name each file had.
/// Read once for many lookups: walking every folder per lookup made a long
/// History take seconds to open.
pub(crate) struct SetAside(std::collections::HashMap<String, Vec<(u64, u32, PathBuf)>>);

impl SetAside {
    pub(crate) fn read(root: &Path, since: u64) -> SetAside {
        let folders: Vec<(u64, PathBuf)> = fs::read_dir(root.join(crate::sync::BACKUP_DIR))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|d| Some((d.file_name().to_str()?.parse::<u64>().ok()?, d.path())))
            .filter(|(stamp, _)| *stamp >= since)
            .collect();
        let listed = crate::configindex::par_map(&folders, |(stamp, dir)| {
            let names: Vec<String> = fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| {
                    let n = e.file_name().to_string_lossy().into_owned();
                    n.strip_suffix(REF_EXT).map(str::to_string).unwrap_or(n)
                })
                .collect();
            (*stamp, dir.clone(), names)
        });
        let mut by: std::collections::HashMap<String, Vec<(u64, u32, PathBuf)>> = Default::default();
        for (stamp, dir, names) in listed {
            for n in names {
                let path = dir.join(&n);
                if let Some((rank, name)) = n.split_once('-')
                    && let Ok(rank) = rank.parse::<u32>()
                {
                    by.entry(name.to_string()).or_default().push((stamp, rank, path.clone()));
                }
                by.entry(n).or_default().push((stamp, 1, path));
            }
        }
        SetAside(by)
    }

    pub(crate) fn newest(&self, original: &Path, since: u64) -> Option<PathBuf> {
        let name = original.file_name()?.to_string_lossy();
        let held = self.0.get(name.as_ref())?;
        held.iter().filter(|h| h.0 >= since).max_by_key(|h| (h.0, h.1)).map(|h| h.2.clone())
    }
}

/// Beside a backup's files: their name → where they came from (relative to
/// the instance).
pub const ORIGINS: &str = ".origins.json";

/// Notes where a file set aside came from.
pub fn record(backup_dir: &Path, saved: &Path, original_rel: &str) {
    let name = saved.file_name().unwrap_or_default().to_string_lossy().into_owned();
    edit_note(&backup_dir.join(ORIGINS), |map: &mut serde_json::Map<String, serde_json::Value>| {
        map.insert(name, original_rel.replace('\\', "/").into());
    });
    if let Some(root) = crate::actor::root_of(backup_dir) {
        crate::actor::note_set_aside(&root, backup_dir, saved, original_rel);
    }
}

/// A History folder's own notes, not entries.
fn is_bookkeeping(name: &str) -> bool {
    matches!(name, ORIGINS | IDS | CHECKED | REASON | PACK | MINECRAFT | SETTINGS | VERDICTS | crate::actor::WHO_FILE)
}

/// Whether `name` in the History folder `dir` is Hopper's own safety copy of
/// the CurseForge app's file ([`crate::cf_instance`]), made when Hopper tells
/// that app about a new loader or pack version. Nobody's change: it read
/// "Removed config/minecraftinstance.json", with an Undo that put the file
/// where nothing reads it. One a player's own edit set aside has its origin
/// noted, and shows.
fn is_cf_copy(dir: &Path, name: &str) -> bool {
    name == crate::cf_instance::CF_FILE
        && !fs::read(dir.join(ORIGINS))
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(&b).ok())
            .is_some_and(|o| o.contains_key(name))
}

/// Beside a History folder's files: which settings a friend's shared
/// settings changed in each file (`configsync`), so History can say
/// "Item list on the left: false to true" rather than only the file.
const SETTINGS: &str = ".settings.json";

/// One setting a shared change wrote.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SettingNote {
    pub key: String,
    pub was: String,
    pub now: String,
}

/// The settings a shared change wrote in one file, and the mod's name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SettingsNote {
    pub mod_name: String,
    pub changes: Vec<SettingNote>,
}

/// Notes the settings written in `rel` on the History folders made since
/// `since` (unix seconds) that hold that file.
pub fn note_settings(root: &Path, since: u64, rel: &str, mod_name: &str, changes: &[SettingNote]) {
    let rel = rel.replace('\\', "/");
    for d in fs::read_dir(root.join(crate::sync::BACKUP_DIR)).into_iter().flatten().flatten() {
        let Some(stamp) = d.file_name().to_str().and_then(|s| s.parse::<u64>().ok()) else { continue };
        if stamp < since {
            continue;
        }
        let dir = d.path();
        let origins: serde_json::Map<String, serde_json::Value> =
            fs::read(dir.join(ORIGINS)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        if !origins.values().any(|v| v.as_str() == Some(rel.as_str())) {
            continue;
        }
        let p = dir.join(SETTINGS);
        let mut map: std::collections::BTreeMap<String, SettingsNote> =
            fs::read(&p).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        map.insert(rel.clone(), SettingsNote { mod_name: mod_name.to_string(), changes: changes.to_vec() });
        let _ = fs::write(&p, serde_json::to_vec_pretty(&map).unwrap_or_default());
    }
}

/// The settings a shared change wrote in an entry's file (`restore_to`),
/// when it was one.
pub fn settings_note(set_dir: &Path, restore_to: &str) -> Option<SettingsNote> {
    let map: std::collections::BTreeMap<String, SettingsNote> = serde_json::from_slice(&fs::read(set_dir.join(SETTINGS)).ok()?).ok()?;
    map.get(&restore_to.replace('\\', "/")).cloned()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    /// Where it goes back to, relative to the instance ("mods/x.jar").
    pub restore_to: String,
    /// Kept as a note: restoring downloads it again.
    pub download: bool,
    /// Which CurseForge / Modrinth file it was, when known (`sha1` is empty
    /// for a kept copy).
    pub src: Option<Ref>,
    /// What happened to it, judged against the instance now.
    pub change: Change,
    /// The file of the same project in the instance now (the version it was
    /// updated or rolled back to).
    pub now: Option<String>,
    /// "CurseForge" or "Modrinth" for the file in `now`.
    pub now_site: &'static str,
    /// What set it aside, when not the user ("Clean update").
    pub reason: String,
    /// Who made the change; None for entries from before Hopper noted it.
    pub who: Option<crate::actor::Who>,
    /// The sync or bulk action it was part of (one row in History).
    pub batch: String,
    /// For a mod added as another's dependency: that mod's name.
    pub via: String,
    /// Set aside by an Undo that put an older file back: History says
    /// "put back" rather than guessing a verb from what's there now.
    pub put_back: bool,
    /// A record-only entry (added, turned on or off): what it was and the
    /// mod's key. Nothing was set aside; Undo switches it back.
    pub record: Option<(crate::actor::Did, String)>,
    /// The mod's "Only on this PC" mark before this change, when the change
    /// made it or took it off: Undo puts that back too.
    pub mark: Option<crate::actor::MarkWas>,
    /// Its row in History, once Undo or Redo was pressed on it.
    pub row: RowState,
}

/// What Undo and Redo did to a History row ([`crate::undone`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RowState {
    /// The row's id; on an entry an Undo or Redo set aside, the row it is of.
    pub id: String,
    /// Undone now: when, and by whom.
    pub undone: Option<crate::undone::Undone>,
    /// What the last Undo or Redo set aside: what the next one puts back.
    pub live: Vec<Saved>,
    /// Nothing is kept any more to undo or redo it with.
    pub stuck: bool,
}

/// Where a mod's file comes from, as History says it: "GitHub", "Maven",
/// "Jenkins" or "Link" for a mod from outside the two sites (its own source,
/// or the project id of one), else "Modrinth" or "CurseForge". Every History
/// label of a source goes through here, so a GitHub mod never reads
/// "CurseForge".
pub fn source_label(project_id: u64, mr_version: &str, source: Option<&crate::sources::ModSource>) -> &'static str {
    if let Some(s) = source {
        return s.kind.label();
    }
    if crate::sources::is_src(project_id) {
        return crate::sources::known_source(project_id).map_or("Link", |(s, _)| s.kind.label());
    }
    if mr_version.is_empty() { "CurseForge" } else { "Modrinth" }
}

/// A label [`source_label`] gave, read back from a panel's JSON; "" for any
/// other text.
pub fn known_site(s: &str) -> &'static str {
    ["CurseForge", "Modrinth", "GitHub", "Maven", "Jenkins", "Link"].into_iter().find(|k| *k == s).unwrap_or("")
}

/// [`source_label`] for the file a note stands for.
pub fn site_of_ref(r: &Ref) -> &'static str {
    source_label(r.project_id, &r.mr_version, r.addon.as_ref().and_then(|a| a.source.as_ref()))
}

/// The order a pack update's mods are listed in: what most players look for
/// first.
const PACK_KINDS: [Change; 13] = [
    Change::Updated,
    Change::RolledBack,
    Change::Removed,
    Change::Added,
    Change::TurnedOff,
    Change::TurnedOn,
    Change::Switched,
    Change::Replaced,
    Change::Edited,
    Change::Moved,
    Change::Copied,
    Change::Restored,
    Change::BackupRemoved,
];

impl Saved {
    /// What History says was done: the change's verb, or "put back" for
    /// what an Undo set aside ("You put back Create", with "0.6 → 0.5.1"
    /// under it). An undo's file is judged like any other, so it would read
    /// "switched" or "updated", as if someone had picked that. The one
    /// exception is an undone update: the newer file it set aside is judged
    /// against the older one now in the instance, and that reads, and is
    /// called, "rolled back".
    pub fn verb(&self) -> &'static str {
        match (self.put_back, self.change) {
            (true, Change::RolledBack) => Change::RolledBack.verb(),
            // Undo of an added or put back file took it out. (A config gone
            // later only looks removed: its text was put back.)
            (true, Change::Removed) if !is_text(&self.name) => Change::Removed.verb(),
            (true, _) => "put back",
            _ => self.change.verb(),
        }
    }

    /// What was done, as a label before a name: [`Change::label`], or "Put
    /// back" for a removed file that is back.
    pub fn label(&self) -> &'static str {
        if self.put_back && self.change == Change::Added { "Put back" } else { self.change.label() }
    }

    /// Whether its row has an Undo or Redo.
    pub fn can_act(&self) -> bool {
        self.change.undoable() && !self.row.stuck
    }

    /// The entries Undo (or Redo) of this row puts back: what the last one
    /// set aside, else itself.
    pub fn targets(&self) -> &[Saved] {
        if self.row.live.is_empty() { std::slice::from_ref(self) } else { &self.row.live }
    }

    /// The entry as Hopper Server sends it and as a row that was undone keeps
    /// it ([`crate::undone`]).
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "name": self.name, "size": self.size, "restore_to": self.restore_to,
            "download": self.targets().iter().any(|f| f.download),
            // Shown as is by the web UI.
            "change": self.change.label(), "label": self.label(), "title": self.title(), "detail": self.detail(),
            "project_id": self.src.as_ref().map_or(0, |r| r.project_id),
            "icon": self.src.as_ref().and_then(|r| r.addon.as_ref()).map(|a| a.icon.clone()).unwrap_or_default(),
            // The rest of the entry, for Hopper desktop.
            "src": self.src, "now": self.now, "now_site": self.now_site, "reason": self.reason,
            // Who did it ("" name: you), and for a record what Undo switches back.
            "who": self.who, "verb": self.verb(), "batch": self.batch, "via": self.via, "put_back": self.put_back,
            "record": self.record.as_ref().map(|(d, k)| serde_json::json!({ "did": d, "key": k })),
            "undo": self.can_act(), "undone": self.row.undone,
        })
    }

    /// Reads [`Saved::to_json`] back, without where it is kept.
    pub fn from_json(f: &serde_json::Value) -> Saved {
        let s = |v: &serde_json::Value, k: &str| v[k].as_str().unwrap_or_default().to_string();
        let change = Change::from_label(&s(f, "change"));
        Saved {
            path: PathBuf::from(s(f, "name")),
            name: s(f, "name"),
            size: f["size"].as_u64().unwrap_or(0),
            restore_to: s(f, "restore_to"),
            download: f["download"].as_bool().unwrap_or(false),
            src: serde_json::from_value(f["src"].clone()).ok(),
            change,
            now: f["now"].as_str().map(str::to_string),
            now_site: known_site(f["now_site"].as_str().unwrap_or_default()),
            reason: s(f, "reason"),
            who: serde_json::from_value(f["who"].clone()).ok(),
            batch: s(f, "batch"),
            via: s(f, "via"),
            put_back: f["put_back"].as_bool().unwrap_or(false),
            record: serde_json::from_value(f["record"]["did"].clone()).ok().map(|d| (d, s(&f["record"], "key"))),
            // The panel undoes its own entries.
            mark: None,
            row: RowState {
                undone: serde_json::from_value(f["undone"].clone()).ok(),
                stuck: change.undoable() && f["undo"] == false,
                ..Default::default()
            },
        }
    }

    /// A mod (its copy, note or record), not a config or another file.
    pub fn is_mod(&self) -> bool {
        !self.is_java() && (self.src.is_some() || (self.record.is_some() && !is_text(&self.name)) || is_jar(&self.name))
    }

    /// A friend's change of the Java arguments, memory or Java, from group
    /// sync ([`crate::actor::Did::Java`]).
    pub fn is_java(&self) -> bool {
        matches!(self.record, Some((crate::actor::Did::Java, _)))
    }

    /// The mod's name when History knows it, else the file's.
    pub fn title(&self) -> String {
        match &self.src {
            Some(r) if !r.name.is_empty() => r.name.clone(),
            _ => self.name.trim_end_matches(".disabled").to_string(),
        }
    }

    /// Where Undo downloads it from, as the player knows it: "CurseForge",
    /// "Modrinth", "GitHub" or another link; empty for a kept copy.
    pub fn site(&self) -> &'static str {
        match &self.src {
            Some(r) => site_of_ref(r),
            None => "",
        }
    }

    /// The line under an entry in History: "1.6.3 → 1.6.4 · CurseForge",
    /// "0.116.15 · Modrinth", "No download source · copy kept (2 MB)" or
    /// where a config goes back to.
    pub fn detail(&self) -> String {
        let base = self.name.trim_end_matches(".disabled");
        let line = match (self.change, &self.now, &self.src) {
            // A move or copy keeps its sentence where a file's place would be.
            (Change::Moved | Change::Copied | Change::Restored | Change::BackupRemoved, _, _) => self.restore_to.clone(),
            // A friend's Java setting: what it was before.
            _ if self.is_java() => self.restore_to.clone(),
            // A record of a mod from a link: no site to name, no copy kept.
            (_, _, None) if self.record.is_some() && !is_text(base) => crate::undo::version_of(base),
            // Only turned on or off: the same file, so no "X → X".
            (Change::TurnedOn | Change::TurnedOff, _, Some(_)) => format!("{} · {}", crate::undo::version_of(base), self.site()),
            (Change::Updated | Change::RolledBack | Change::Switched, Some(now), _) => {
                let (old, new) = crate::install::version_change(base, now);
                let moved = !self.now_site.is_empty() && self.site() != self.now_site;
                if old != new {
                    format!("{old} → {new} · {}", self.site())
                } else if base != now.as_str() {
                    // The same version text: say what differs instead.
                    let site = if moved { format!("{} → {}", self.site(), self.now_site) } else { self.site().to_string() };
                    format!("{base} → {now} · {site}")
                } else if moved {
                    format!("{} · {} → {}", crate::undo::version_of(base), self.site(), self.now_site)
                } else {
                    format!("{} · {}", crate::undo::version_of(base), self.site())
                }
            }
            (_, _, Some(_)) => format!("{} · {}", crate::undo::version_of(base), self.site()),
            (_, _, None) if is_jar(&self.name) => {
                format!("No download source · copy kept ({})", crate::instance_ops::human_bytes(self.size))
            }
            (_, _, None) => self.restore_to.clone(),
        };
        // A pack with no known site ends in " · ".
        let line = line.trim_end_matches(" · ").to_string();
        // A mod that came along with another says which.
        let line = match (self.via.is_empty(), line.is_empty()) {
            (true, _) => line,
            (false, true) => format!("Added with {}", self.via),
            (false, false) => format!("Added with {} · {line}", self.via),
        };
        if self.reason.is_empty() { line } else { format!("{line} · by {}", self.reason) }
    }
}

/// What a History entry was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// Gone from the instance.
    Removed,
    /// A newer file of the same mod is there now.
    Updated,
    /// An older file of the same mod is there now.
    RolledBack,
    /// Another file of the same mod (or the same file again) is there now.
    Switched,
    /// The same file, now on (it was off when set aside).
    TurnedOn,
    /// The same file, now off.
    TurnedOff,
    /// A text file (a config, options.txt) whose earlier text this is.
    Edited,
    /// Something else of the same name is there now.
    Replaced,
    /// Put in (a record: nothing set aside).
    Added,
    /// The whole server moved between machines (a record; no Undo).
    Moved,
    /// The whole server copied between machines (a record; no Undo).
    Copied,
    /// A backup-mod backup was restored over a world (a record; no Undo).
    Restored,
    /// A backup-mod backup was deleted (a record; no Undo).
    BackupRemoved,
}

impl Change {
    pub fn label(self) -> &'static str {
        match self {
            Change::Removed => "Removed",
            Change::Updated => "Updated",
            Change::RolledBack => "Rolled back",
            Change::Switched => "Switched",
            Change::TurnedOn => "Turned on",
            Change::TurnedOff => "Turned off",
            Change::Edited => "Changed",
            Change::Replaced => "Replaced",
            Change::Added => "Added",
            Change::Moved => "Moved",
            Change::Copied => "Copied",
            Change::Restored => "Restored",
            Change::BackupRemoved => "Removed",
        }
    }

    /// Whether Undo can put it back: not a whole server's move or copy,
    /// nor a backup-mod restore or removal.
    pub fn undoable(self) -> bool {
        !matches!(self, Change::Moved | Change::Copied | Change::Restored | Change::BackupRemoved)
    }

    /// The label as a verb after a name: "Mia turned off Sodium".
    pub fn verb(self) -> &'static str {
        match self {
            Change::Removed => "removed",
            Change::Updated => "updated",
            Change::RolledBack => "rolled back",
            Change::Switched => "switched",
            Change::TurnedOn => "turned on",
            Change::TurnedOff => "turned off",
            Change::Edited => "changed",
            Change::Replaced => "replaced",
            Change::Added => "added",
            Change::Moved => "moved",
            Change::Copied => "copied",
            Change::Restored => "restored",
            Change::BackupRemoved => "removed",
        }
    }

    /// [`Change::label`] read back; anything else is a removal.
    pub fn from_label(s: &str) -> Change {
        match s {
            "Updated" => Change::Updated,
            "Rolled back" => Change::RolledBack,
            "Switched" => Change::Switched,
            "Turned on" => Change::TurnedOn,
            "Turned off" => Change::TurnedOff,
            "Changed" => Change::Edited,
            "Replaced" => Change::Replaced,
            "Added" => Change::Added,
            "Moved" => Change::Moved,
            "Copied" => Change::Copied,
            "Restored" => Change::Restored,
            _ => Change::Removed,
        }
    }
}

/// Small text files Hopper edits: their earlier text is the History entry.
pub fn is_text(name: &str) -> bool {
    let l = name.to_lowercase();
    [".toml", ".json", ".json5", ".cfg", ".txt", ".properties", ".yml", ".yaml", ".ini", ".snbt", ".conf"]
        .iter()
        .any(|e| l.ends_with(e))
}

/// Whether the file `now` is a newer version than `was` (Greater), an older
/// one (Less) or the same (Equal), by the versions their names carry. For
/// mods with no release dates to compare (from GitHub or a link).
pub fn version_order(was: &str, now: &str) -> std::cmp::Ordering {
    let (old, new) = crate::install::version_change(was.trim_end_matches(".disabled"), now.trim_end_matches(".disabled"));
    if old == new {
        return std::cmp::Ordering::Equal;
    }
    crate::scan::compare_versions(&new, &old)
}

/// A swap of one mod's file for another (an update, a roll back), as it was
/// when it happened: History judges entries against the instance as it is
/// now, so a mod removed later would turn every earlier version change into
/// "removed". Beside a History folder's files, by the name set aside.
const VERDICTS: &str = ".verdicts.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
struct Verdict {
    change: String,
    now: String,
    now_site: String,
}

fn read_verdicts(dir: &Path) -> std::collections::BTreeMap<String, Verdict> {
    fs::read(dir.join(VERDICTS)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// What swapping `old` for `new` is, from their file names and dates.
fn swap_change(old: &crate::instances::Addon, new: &crate::instances::Addon) -> Change {
    let dated = !old.file_date.is_empty() && !new.file_date.is_empty() && old.mr_version.is_empty() == new.mr_version.is_empty();
    let order = if dated { new.file_date.cmp(&old.file_date) } else { version_order(&old.file_name, &new.file_name) };
    match order {
        std::cmp::Ordering::Greater => Change::Updated,
        std::cmp::Ordering::Less => Change::RolledBack,
        std::cmp::Ordering::Equal => Change::Switched,
    }
}

/// Notes in History that `old` (its file just set aside) became `new`.
/// Called by [`Instance::save`](crate::instances::Instance::save) when a
/// mod's file name changed. Finds the newest folder of the last ten minutes
/// that holds the old file; nothing when there is none.
pub(crate) fn note_swap(root: &Path, old: &crate::instances::Addon, new: &crate::instances::Addon) {
    let base = old.file_name.trim_end_matches(".disabled");
    if base.eq_ignore_ascii_case(new.file_name.trim_end_matches(".disabled")) {
        return;
    }
    let v = Verdict {
        change: swap_change(old, new).label().to_string(),
        now: new.file_name.clone(),
        now_site: source_label(new.project_id, &new.mr_version, new.source.as_ref()).to_string(),
    };
    note_verdict(root, base, v, true);
}

/// Notes in History that `old` (its file just set aside) was removed, so
/// the entry stays a removal whatever the instance gets later (the same mod
/// added again read as an update or a switch). Called by
/// [`Instance::save`](crate::instances::Instance::save) for an entry it
/// dropped. A swap's note, made first, stays.
pub(crate) fn note_removed(root: &Path, old: &crate::instances::Addon) {
    let base = old.file_name.trim_end_matches(".disabled");
    note_verdict(root, base, Verdict { change: Change::Removed.label().to_string(), ..Default::default() }, false);
}

/// When a set-aside file was set aside, for ordering copies of one file: the
/// folder's second, then "x.jar" before "2-x.jar" (`sync::backup`).
fn aside_age(f: &Saved) -> (i64, u32) {
    let stamp: i64 = f.path.parent().and_then(|d| d.file_name()).and_then(|n| n.to_str()).and_then(|n| n.parse().ok()).unwrap_or(0);
    let name = f.path.file_name().unwrap_or_default().to_string_lossy();
    let own = f.restore_to.rsplit('/').next().unwrap_or_default();
    let n: u32 = if name == own { 1 } else { name.split_once('-').and_then(|(n, _)| n.parse().ok()).unwrap_or(1) };
    (stamp, n)
}

/// The copy History kept most recently of the file that stood at
/// `restore_to` (on or off), as an entry that set something aside (not a
/// record), set aside at `since` (unix seconds) or later.
pub fn newest_aside(root: &Path, restore_to: &str, since: i64) -> Option<Saved> {
    let bare = |s: &str| s.trim_end_matches(".disabled").to_ascii_lowercase();
    let want = bare(restore_to);
    list(root).into_iter().flat_map(|s| s.files).filter(|f| f.record.is_none() && bare(&f.restore_to) == want && aside_age(f).0 >= since).max_by_key(aside_age)
}

/// Notes in History that `old`, a file just set aside, was replaced by `now`,
/// a different jar under the same name. Without this, a removal of a jar
/// Hopper doesn't track reads as "replaced" only by chance, whenever
/// something of that name happens to be there, and Undo couldn't tell a
/// replacement from a removal followed by a fresh upload.
pub fn note_replaced(old: &Saved, now: &str) {
    let Some(dir) = old.path.parent() else { return };
    let base = old.name.trim_end_matches(".disabled");
    let v = Verdict { change: Change::Replaced.label().to_string(), now: now.to_string(), ..Default::default() };
    let mut all = read_verdicts(dir);
    // Whichever of the two names the entry has.
    all.insert(base.to_string(), v.clone());
    all.insert(format!("{base}.disabled"), v);
    let _ = fs::write(dir.join(VERDICTS), serde_json::to_vec_pretty(&all).unwrap_or_default());
}

/// Writes `v` for the file `base` (on or off) in the newest History folder
/// of the last ten minutes that holds it; nothing when none does.
/// `replace`: over a note already there.
fn note_verdict(root: &Path, base: &str, v: Verdict, replace: bool) {
    let now = crate::time::now().max(0) as u64;
    let mut dirs: Vec<(u64, PathBuf)> = fs::read_dir(root.join(crate::sync::BACKUP_DIR))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some((e.file_name().to_str()?.parse::<u64>().ok()?, e.path())))
        .filter(|(stamp, _)| *stamp + 600 >= now)
        .collect();
    dirs.sort_by_key(|(stamp, _)| std::cmp::Reverse(*stamp));
    let off = format!("{base}.disabled");
    let Some((_, dir)) = dirs.into_iter().find(|(_, d)| exists(&d.join(base)) || exists(&d.join(&off))) else { return };
    let mut all = read_verdicts(&dir);
    if !replace && (all.contains_key(base) || all.contains_key(&off)) {
        return;
    }
    // Whichever of the two names the entry has.
    all.insert(base.to_string(), v.clone());
    all.insert(off, v);
    let _ = fs::write(dir.join(VERDICTS), serde_json::to_vec_pretty(&all).unwrap_or_default());
}

/// Judges each file against the instance now.
fn judge(root: &Path, inst: Option<&crate::instances::Instance>, verdicts: &std::collections::BTreeMap<String, Verdict>, f: &mut Saved) {
    let here = root.join(&f.restore_to).exists();
    let same = f.src.as_ref().and_then(|r| {
        let addons = &inst?.addons;
        addons.iter().find(|a| a.project_id == r.project_id).or_else(|| addons.iter().find(|a| a.file_name.eq_ignore_ascii_case(&r.file_name)))
    });
    f.now = same.map(|a| a.file_name.clone());
    f.now_site = same.map_or("", |a| source_label(a.project_id, &a.mr_version, a.source.as_ref()));
    f.change = match (f.src.as_ref(), same) {
        (Some(r), Some(a)) => {
            let old_date = r.addon.as_ref().map(|o| o.file_date.as_str()).unwrap_or("");
            let newer = if !old_date.is_empty() && !a.file_date.is_empty() && r.mr_version.is_empty() == a.mr_version.is_empty() {
                a.file_date.as_str().cmp(old_date)
            } else if a.source.is_some() || crate::sources::is_src(a.project_id) {
                // A mod from GitHub or a link: no dates, and its file ids
                // don't grow. The two file names' versions say which way.
                version_order(&r.file_name, &a.file_name)
            } else if r.mr_version.is_empty() && a.mr_version.is_empty() && a.source.is_none() && !crate::sources::is_src(a.project_id) {
                // Only CurseForge file ids grow with time.
                a.file_id.cmp(&r.file_id)
            } else {
                std::cmp::Ordering::Equal
            };
            match newer {
                std::cmp::Ordering::Greater => Change::Updated,
                std::cmp::Ordering::Less => Change::RolledBack,
                std::cmp::Ordering::Equal => {
                    // The very same file, only on or off now.
                    let was_on = r.addon.as_ref().map_or(!f.name.ends_with(".disabled"), |o| o.enabled);
                    let same_file = r.file_name == a.file_name && r.file_id == a.file_id && r.mr_version == a.mr_version;
                    match (same_file, was_on, a.enabled) {
                        (true, false, true) => Change::TurnedOn,
                        (true, true, false) => Change::TurnedOff,
                        // The very same file, on as before: something took it
                        // out and it came back (a removal that a friend's
                        // change later undid). The entry is still the
                        // removal, not a switch to something else.
                        (true, was, now) if was == now => Change::Removed,
                        _ => Change::Switched,
                    }
                }
            }
        }
        (Some(_), None) => Change::Removed,
        (None, _) if here && is_text(&f.name) => Change::Edited,
        (None, _) if here => Change::Replaced,
        (None, _) => Change::Removed,
    };
    // What the swap was when it happened wins over what the instance looks
    // like now (the mod may be gone since).
    if let Some(v) = verdicts.get(&f.name) {
        f.change = Change::from_label(&v.change);
        // A removal has nothing in its place.
        f.now = (!v.now.is_empty()).then(|| v.now.clone());
        f.now_site = known_site(&v.now_site);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Set {
    pub dir: PathBuf,
    /// Seconds since the epoch.
    pub when: i64,
    pub files: Vec<Saved>,
    /// The pack update it is, when it is one ([`mark_pack`]).
    pub pack: Option<PackMark>,
    /// The change of the game's Minecraft version it is, when it is one
    /// ([`mark_minecraft`]).
    pub minecraft: Option<McMark>,
    /// What its last Undo all or Redo all left ([`rows`]).
    pub live: SetLive,
}

/// What an Undo all or Redo all of a pack update or Minecraft change left
/// besides its rows' own entries.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SetLive {
    pub pack: Option<PackMark>,
    pub minecraft: Option<McMark>,
    /// Files it set aside that no row lists.
    pub extra: Vec<Saved>,
}

/// What pressing Undo all (or Redo all) on a set works on.
#[derive(Clone, Debug, Default)]
pub struct Act {
    pub files: Vec<Saved>,
    /// The pack's record, or the Minecraft version, goes back with them.
    pub pack: Option<PackMark>,
    pub minecraft: Option<McMark>,
}

impl Set {
    pub fn size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    /// Undone whole: when the last of it was, and by whom.
    pub fn undone(&self) -> Option<&crate::undone::Undone> {
        let mut acts = self.files.iter().filter(|f| f.change.undoable()).peekable();
        acts.peek()?;
        acts.map(|f| f.row.undone.as_ref()).collect::<Option<Vec<_>>>()?.into_iter().max_by_key(|u| u.at)
    }

    /// What Undo all (`redo`: Redo all) works on: the entries not that way
    /// already, and the pack's record or the Minecraft version when it isn't.
    pub fn act(&self, redo: bool) -> Act {
        let mut files: Vec<Saved> = self.files.iter().filter(|f| f.can_act() && f.row.undone.is_some() == redo).cloned().collect();
        let of = self.files.first().and_then(|f| crate::undone::stamp_of(&f.path)).unwrap_or(0);
        let pack = match &self.live.pack {
            Some(m) => (m.reversed == redo).then(|| m.clone()),
            None => self.pack.clone().filter(|_| !redo).map(|m| PackMark { of: if m.of == 0 { of } else { m.of }, ..m }),
        };
        let minecraft = match (&self.live.minecraft, &self.minecraft) {
            (Some(m), Some(was)) => ((m.undone != was.undone) == redo).then(|| m.clone()),
            (_, was) => was.clone().filter(|_| !redo).map(|m| McMark { of: if m.of == 0 { of } else { m.of }, ..m }),
        };
        if (self.live.pack.is_some() && pack.is_some()) || (self.live.minecraft.is_some() && minecraft.is_some()) {
            files.extend(self.live.extra.iter().cloned());
        }
        Act { files, pack, minecraft }
    }

    /// The one person behind every entry, when there is one.
    pub fn who(&self) -> Option<&crate::actor::Who> {
        let first = self.files.first()?.who.as_ref()?;
        self.files.iter().all(|f| f.who.as_ref().is_some_and(|w| w.name == first.name && w.id == first.id)).then_some(first)
    }

    /// A pack update's entries in the order History lists them: its mods,
    /// grouped by what happened to them, then the rest (configs mostly),
    /// by name. Indices into `files`.
    pub fn pack_parts(&self) -> (Vec<usize>, Vec<usize>) {
        let (mut mods, rest): (Vec<usize>, Vec<usize>) = (0..self.files.len()).partition(|&j| self.files[j].is_mod());
        mods.sort_by_cached_key(|&j| {
            let f = &self.files[j];
            (PACK_KINDS.iter().position(|c| *c == f.change).unwrap_or(PACK_KINDS.len()), f.title().to_lowercase())
        });
        (mods, rest)
    }

    /// "368 configs" for files that are all configs, else "12 files".
    pub fn rest_label(&self, rest: &[usize]) -> String {
        let text = rest.iter().all(|&j| self.files.get(j).is_some_and(|f| is_text(&f.name)));
        crate::words::count(rest.len(), if text { "config" } else { "file" })
    }

    /// How many of a pack update's mods each change took, in
    /// [`Self::pack_parts`]'s order: "12 updated, 2 rolled back".
    pub fn pack_counts(&self) -> Vec<(Change, usize)> {
        let mods: Vec<&Saved> = self.files.iter().filter(|f| f.is_mod()).collect();
        // A server's update and an undo note the mods they added only in
        // the mark: the ones that took no other mod's place.
        let noted = self.pack.as_ref().filter(|m| m.undone || m.before.as_ref().is_some_and(|b| b.server.is_some()));
        let bare = |n: &str| n.trim_end_matches(".disabled").to_ascii_lowercase();
        let new_mods = |m: &PackMark| {
            let swapped: std::collections::HashSet<String> = mods.iter().filter_map(|f| f.now.as_deref()).map(bare).collect();
            m.came.iter().filter_map(|r| r.strip_prefix("mods/")).filter(|n| !swapped.contains(&bare(n))).count()
        };
        let count = |c: Change| match mods.iter().filter(|f| f.change == c).count() {
            0 if c == Change::Added => noted.map_or(0, new_mods),
            n => n,
        };
        PACK_KINDS.iter().map(|c| (*c, count(*c))).filter(|(_, n)| *n > 0).collect()
    }

    /// The people behind its entries, in order, each once.
    pub fn people(&self) -> Vec<crate::actor::Who> {
        let mut out: Vec<crate::actor::Who> = Vec::new();
        for w in self.files.iter().filter_map(|f| f.who.as_ref()) {
            if !out.iter().any(|o| o.name == w.name && o.id == w.id) {
                out.push(w.clone());
            }
        }
        out
    }

    /// What its entries did, counted: "3 mods updated, 1 added".
    pub fn summary(&self) -> String {
        if let Some((name, c)) = self.whole_server() {
            return format!("{name} {}", c.verb());
        }
        const ORDER: [Change; 9] = [
            Change::Updated,
            Change::Added,
            Change::Removed,
            Change::TurnedOff,
            Change::TurnedOn,
            Change::RolledBack,
            Change::Switched,
            Change::Edited,
            Change::Replaced,
        ];
        let mods = self.files.iter().all(|f| f.src.is_some() || is_jar(&f.name));
        let mut parts = Vec::new();
        for c in ORDER {
            let n = self.files.iter().filter(|f| f.change == c).count();
            if n == 0 {
                continue;
            }
            if parts.is_empty() {
                let what = match (mods, n) {
                    (true, 1) => "mod",
                    (true, _) => "mods",
                    (false, 1) => "file",
                    (false, _) => "files",
                };
                parts.push(format!("{n} {what} {}", c.verb()));
            } else {
                parts.push(format!("{n} {}", c.verb()));
            }
        }
        parts.join(", ")
    }

    /// The line a set of several entries shows: "Updated from Robin's All
    /// the Mods 10", "Mia turned off 3 mods", "You changed 20 mods". None
    /// when nobody is known (entries from before Hopper noted it).
    pub fn headline(&self) -> Option<String> {
        // A move or copy of the whole server names the server, never "1 file".
        if let Some((name, c)) = self.whole_server() {
            let w = self.who()?;
            return Some(format!("{} {} {name}", w.label(), c.verb()));
        }
        // "Mia changed Minecraft to 1.21.4": what the mods' changes were for.
        if let Some(m) = &self.minecraft {
            let w = self.who().cloned().or_else(|| self.people().into_iter().next())?;
            let did = if m.undone { "put Minecraft back to" } else { "changed Minecraft to" };
            return Some(format!("{} {did} {}", w.label(), m.to));
        }
        let n = self.files.len();
        let mods = self.files.iter().all(|f| f.src.is_some() || is_jar(&f.name));
        let what = match (mods, n) {
            (true, 1) => "1 mod".to_string(),
            (true, _) => format!("{n} mods"),
            (false, 1) => "1 file".to_string(),
            (false, _) => format!("{n} files"),
        };
        let same = self.files.iter().all(|f| f.verb() == self.files[0].verb());
        let verb = if same { self.files[0].verb() } else { "changed" };
        if let Some(w) = self.who() {
            if !w.pack.is_empty() && !w.is_you() {
                return Some(format!("Updated from {}'s {}", w.name, w.pack));
            }
            return Some(format!("{} {verb} {what}", w.label()));
        }
        let people = self.people();
        match people.as_slice() {
            [] => None,
            [a, b] => Some(format!("{} and {} {verb} {what}", a.label(), b.label())),
            [a, ..] => Some(format!("{} and others {verb} {what}", a.label())),
        }
    }

    /// The label of the button that undoes the whole set: "Back to 1.21.1"
    /// for a Minecraft change it puts back with its mods, else "Undo all";
    /// once it is undone, "Redo all".
    pub fn undo_all_label(&self) -> String {
        match &self.minecraft {
            _ if self.undone().is_some() => "Redo all".into(),
            Some(m) if m.can_put_back() => format!("Back to {}", m.from),
            _ => "Undo all".into(),
        }
    }

    /// What that button does, in a sentence, when its label doesn't say it
    /// all: a Minecraft change's version, loader and mods.
    pub fn undo_all_hint(&self) -> Option<String> {
        let m = self.minecraft.as_ref()?;
        if self.undone().is_some() {
            return m.can_put_back().then(|| format!("Changes Minecraft to {} again, and the mods with it", m.to));
        }
        Some(if m.can_put_back() {
            // Vanilla has no loader to name.
            let vanilla = m.from_loader.is_empty() || m.from_loader.starts_with("vanilla");
            let with = if vanilla { String::new() } else { format!(" with {}", crate::groupkey::loader_label(&m.from_loader)) };
            format!("Puts Minecraft {}{with} back, and the mods as they were", m.from)
        } else {
            format!("Puts the mods back as they were. Minecraft stays on {}", m.to)
        })
    }

    /// The server's name and what happened, when this set is a move or copy
    /// of the whole server between panels rather than files changing.
    fn whole_server(&self) -> Option<(&str, Change)> {
        let f = self.files.first()?;
        (self.files.iter().all(|f| matches!(f.change, Change::Moved | Change::Copied | Change::Restored | Change::BackupRemoved)) && !f.name.is_empty()).then_some((f.name.as_str(), f.change))
    }

    /// The set as Hopper Server sends it (`GET /servers/{id}/mod-backups`),
    /// so Hopper desktop shows a panel server's History with the same rows
    /// as an instance's.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "when": self.when, "size": self.size(), "pack": self.pack,
            "pack_words": self.pack.as_ref().map(PackMark::words),
            // The version it moved to ("" for no Minecraft change), as panels
            // from before "mc" sent it; "mc" is the whole change.
            "minecraft": self.minecraft.as_ref().map(|m| m.to.clone()).unwrap_or_default(), "mc": self.minecraft,
            "undo_all": self.undo_all_label(), "undo_hint": self.undo_all_hint(),
            "files": self.files.iter().map(Saved::to_json).collect::<Vec<_>>(),
            "head": self.headline(), "summary": self.summary(), "undone": self.undone(),
            // A pack update's mods first and its configs apart, with what it
            // did to how many mods, as desktop shows it.
            "parts": self.pack.as_ref().map(|_| {
                let (mods, rest) = self.pack_parts();
                serde_json::json!({ "mods": mods, "rest_label": self.rest_label(&rest), "rest": rest })
            }),
            "counts": self.pack.as_ref().map(|_| self.pack_counts().into_iter().map(|(c, n)| serde_json::json!({ "change": c.label(), "verb": c.verb(), "n": n })).collect::<Vec<_>>()),
        })
    }

    /// Reads [`Set::to_json`] back. A panel from before the `src` field still
    /// gives rows that read right, only without versions under them.
    pub fn from_json(v: &serde_json::Value) -> Option<Set> {
        let when = v["when"].as_i64()?;
        let s = |v: &serde_json::Value, k: &str| v[k].as_str().unwrap_or_default().to_string();
        let files = v["files"].as_array()?.iter().map(Saved::from_json).collect();
        // Sets are told apart by their time; there is no folder here.
        let pack = serde_json::from_value(v["pack"].clone()).ok();
        // A panel from before "mc" sent only the version it moved to.
        let minecraft = serde_json::from_value::<McMark>(v["mc"].clone())
            .ok()
            .or_else(|| Some(McMark { to: s(v, "minecraft"), ..Default::default() }))
            .filter(|m| !m.to.is_empty());
        Some(Set { dir: PathBuf::from(when.to_string()), when, files, pack, minecraft, live: Default::default() })
    }
}

/// Where a file with no recorded origin most likely came from.
fn guess(path: &Path, name: &str) -> String {
    let lower = name.to_lowercase();
    // "2-common.toml": the backup's own de-duplicating prefix.
    let clean = match name.split_once('-') {
        Some((n, rest)) if n.parse::<u32>().is_ok() => rest,
        _ => name,
    };
    let folder = if lower.ends_with(".jar") || lower.ends_with(".jar.disabled") {
        "mods"
    } else if lower.ends_with(".zip") || lower.ends_with(".zip.disabled") {
        let shader = fs::File::open(path)
            .ok()
            .and_then(|f| zip::ZipArchive::new(f).ok())
            .is_some_and(|z| z.file_names().any(|n| n.starts_with("shaders/") || n.contains("/shaders/")));
        if shader { "shaderpacks" } else { "resourcepacks" }
    } else if lower.ends_with(".toml") || lower.ends_with(".json") || lower.ends_with(".json5") || lower.ends_with(".cfg") {
        "config"
    } else {
        "mods"
    };
    format!("{folder}/{clean}")
}

/// How many entries History shows from after `since` (a set's time, in
/// seconds), and the newest time. One pack update or bulk action spreads
/// over many folders and counts once, as [`history`] joins them. Only the
/// folders from after `since` are looked into, so it's cheap enough to poll
/// for the History button's badge.
pub fn count_since(root: &Path, since: i64) -> (usize, i64) {
    let base = root.join(crate::sync::BACKUP_DIR);
    let mut newest = 0;
    let mut fresh: Vec<(i64, PathBuf)> = Vec::new();
    for e in fs::read_dir(base).into_iter().flatten().flatten() {
        let Ok(when) = e.file_name().to_string_lossy().parse::<i64>() else { continue };
        // A folder holding only its bookkeeping is not an entry.
        let has_file = fs::read_dir(e.path())
            .into_iter()
            .flatten()
            .flatten()
            .any(|f| {
                let name = f.file_name();
                let name = name.to_string_lossy();
                !is_bookkeeping(&name) && name != crate::undone::FILE && !is_cf_copy(&e.path(), &name)
            });
        if !has_file {
            continue;
        }
        newest = newest.max(when);
        if when > since {
            fresh.push((when, e.path()));
        }
    }
    fresh.sort_by_key(|(when, _)| std::cmp::Reverse(*when));
    let mut n = 0;
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut last: Option<PackMark> = None;
    for (_, dir) in &fresh {
        let pack = read_pack(dir);
        // An Undo or Redo changed a row that was there already.
        let mut entries: Vec<(String, String)> = crate::actor::read_tags(dir).into_values().map(|t| (t.batch, t.row)).collect();
        entries.extend(crate::actor::read_records(dir).into_iter().map(|r| (r.batch, r.row)));
        if pack.as_ref().is_some_and(|m| m.of != 0) || (!entries.is_empty() && entries.iter().all(|(_, row)| !row.is_empty())) {
            continue;
        }
        let mut batches: Vec<String> = entries.into_iter().map(|(b, _)| b).collect();
        batches.retain(|b| !b.is_empty());
        let known = batches.iter().any(|b| seen.contains(b)) || (pack.is_some() && pack == last);
        seen.extend(batches);
        n += usize::from(!known);
        last = pack;
    }
    (n, newest)
}

/// Everything set aside in an instance, newest first.
pub fn list(root: &Path) -> Vec<Set> {
    let base = root.join(crate::sync::BACKUP_DIR);
    // Mods whose jars are gone are left out here only, not saved: "Undo those
    // changes" lists History while it still swaps jars.
    let inst = crate::instances::load_as_saved(root).map(|mut i| {
        crate::instances::drop_gone_mods(&mut i);
        i
    });
    // One folder per action, hundreds of them, each a handful of small
    // reads: the disk's wait, not the work, is what takes the time, so the
    // folders are read side by side.
    let folders: Vec<(i64, PathBuf)> = fs::read_dir(&base)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some((e.file_name().to_string_lossy().parse().ok()?, e.path())))
        .collect();
    let mut out: Vec<Set> = crate::configindex::par_map(&folders, |(when, dir)| {
            let (when, dir) = (*when, dir.clone());
            let origins: serde_json::Map<String, serde_json::Value> = fs::read(dir.join(ORIGINS))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default();
            let ids: std::collections::BTreeMap<String, Cand> =
                fs::read(dir.join(IDS)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
            let mut files = Vec::new();
            walk(&dir, &dir, &origins, &ids, &mut files);
            let reason = fs::read_to_string(dir.join(REASON)).unwrap_or_default();
            let tags = crate::actor::read_tags(&dir);
            let verdicts = read_verdicts(&dir);
            let minecraft = read_minecraft(&dir);
            let pack = read_pack(&dir);
            for f in &mut files {
                f.reason = reason.clone();
                if let Some(t) = tags.get(&f.name) {
                    f.who = Some(t.who.clone());
                    f.batch = t.batch.clone();
                    f.put_back = t.undo;
                    f.mark = t.mark.clone();
                    f.row.id = t.row.clone();
                }
                let fixed = verdicts.contains_key(&f.name);
                judge(root, inst.as_ref(), &verdicts, f);
                if let Some((m, (_, to))) = pack.as_ref().and_then(|m| Some((m, m.swaps.iter().find(|(from, _)| f.restore_to.strip_prefix("mods/") == Some(from.as_str()))?))) {
                    // The pack's direction: file names alone mislead when a
                    // mod's author changes how they're written.
                    f.change = if m.goes_back() { Change::RolledBack } else { Change::Updated };
                    f.now = Some(to.clone());
                }
                if let Some(m) = &minecraft {
                    for_minecraft(m, fixed, f);
                }
            }
            files.sort_by_key(|f| f.name.to_lowercase());
            (!files.is_empty()).then_some(Set { dir, when, files, pack, minecraft, live: Default::default() })
        })
        .into_iter()
        .flatten()
        .collect();
    out.sort_by_key(|s| std::cmp::Reverse(s.when));
    out
}

/// Everything History shows for an instance, newest first: what [`list`]
/// has, plus mods added, turned on or off (records, nothing set aside),
/// with one set per sync or bulk action however many seconds it took.
pub fn history(root: &Path) -> Vec<Set> {
    gather(root, false)
}

/// [`history`] as the History lists show it: an entry Undo was pressed on
/// stays where it was, marked undone, and what the Undo (or a Redo) set aside
/// isn't a row of its own ([`crate::undone`]).
pub fn rows(root: &Path) -> Vec<Set> {
    gather(root, true)
}

fn gather(root: &Path, in_place: bool) -> Vec<Set> {
    let mut sets = list(root);
    let base = root.join(crate::sync::BACKUP_DIR);
    let folders: Vec<(i64, PathBuf)> = fs::read_dir(&base)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some((e.file_name().to_string_lossy().parse::<i64>().ok()?, e.path())))
        .collect();
    // Read once, and only if a record's jar has moved.
    let moved = std::sync::OnceLock::new();
    // Each folder's records are read side by side (see [`list`]).
    let with_records: Vec<(i64, PathBuf, Vec<Saved>)> = crate::configindex::par_map(&folders, |(when, dir)| {
        let mut recs = crate::actor::read_records(dir);
        // A pack update's and a version change's adds are theirs.
        if read_pack(dir).is_none() && read_minecraft(dir).is_none() {
            recs.retain(|r| !crate::actor::only_named(root, r, *when, &|p, since| moved.get_or_init(|| SetAside::read(root, 0)).newest(p, since)));
        }
        (*when, dir.clone(), recs.iter().map(|r| record_entry(dir, r)).collect::<Vec<_>>())
    })
    .into_iter()
    .filter(|(_, _, files)| !files.is_empty())
    .collect();
    // Where each folder's set is, so a folder isn't searched for in all of them.
    let mut at: std::collections::HashMap<PathBuf, usize> = sets.iter().enumerate().map(|(i, s)| (s.dir.clone(), i)).collect();
    for (when, dir, files) in with_records {
        match at.get(&dir).map(|&i| &mut sets[i]) {
            Some(s) => {
                // A modpack update notes "turned on" by setting a note aside
                // too: that entry stays, the record goes. So does the record
                // of a mod put in for one the same action set aside: that was
                // one swap, which the set-aside entry already shows.
                let shown: Vec<String> = s.files.iter().map(|f| f.name.trim_end_matches(".disabled").to_lowercase()).collect();
                let set_aside: Vec<u64> = s.files.iter().filter_map(|f| f.src.as_ref().map(|r| r.project_id)).filter(|&p| p != 0).collect();
                let swapped_in = |f: &Saved| f.change == Change::Added && f.src.as_ref().is_some_and(|r| set_aside.contains(&r.project_id));
                // What an Undo noted belongs to its row, whatever else is here.
                let of_row = |f: &Saved| in_place && !f.row.id.is_empty();
                s.files.extend(files.into_iter().filter(|f| of_row(f) || (!shown.contains(&f.name.to_lowercase()) && !swapped_in(f))));
            }
            None => {
                let pack = read_pack(&dir);
                let minecraft = read_minecraft(&dir);
                at.insert(dir.clone(), sets.len());
                sets.push(Set { dir, when, files, pack, minecraft, live: Default::default() })
            }
        }
    }
    let left = if in_place { crate::undone::fold(&folders, &mut sets) } else { Default::default() };
    // Newest first before they are joined too: the first folder of a batch
    // names its row, which must stay the same one.
    sets.sort_by_key(|s| std::cmp::Reverse(s.when));
    let mut sets = group_packs(group_batches(sets));
    crate::undone::attach(left, &mut sets);
    // One swap is one entry here too: the old file and the note of the new
    // one can sit in folders a second apart, joined only now. Undoing both
    // would put the old file back and then take it out as "added".
    for s in &mut sets {
        let aside: std::collections::HashSet<u64> = s.files.iter().filter(|f| f.record.is_none()).filter_map(|f| f.src.as_ref().map(|r| r.project_id)).filter(|&p| p != 0).collect();
        s.files.retain(|f| !(f.change == Change::Added && f.record.is_some() && f.src.as_ref().is_some_and(|r| aside.contains(&r.project_id))));
        // A pack put over one of the same name is one entry: the copy set aside.
        let replaced: std::collections::HashSet<String> = s.files.iter().filter(|f| f.record.is_none()).map(|f| f.restore_to.to_lowercase()).collect();
        s.files.retain(|f| !(f.record.as_ref().is_some_and(|(_, k)| k.starts_with(crate::actor::PACK_KEY)) && replaced.contains(&f.restore_to.to_lowercase())));
    }
    for s in sets.iter_mut().filter(|s| s.pack.is_some()) {
        oldest_copies(&mut s.files);
    }
    sets.retain(|s| !s.files.is_empty());
    sets
}

/// A file a pack update set aside twice (written, then changed again in its
/// last second) is one entry: the oldest copy, how it was before the update.
fn oldest_copies(files: &mut Vec<Saved>) {
    let age = aside_age;
    let mut first: std::collections::HashMap<String, (i64, u32)> = std::collections::HashMap::new();
    for f in files.iter().filter(|f| f.record.is_none()) {
        let a = age(f);
        first.entry(f.restore_to.to_lowercase()).and_modify(|b| *b = (*b).min(a)).or_insert(a);
    }
    files.retain(|f| f.record.is_some() || first.get(&f.restore_to.to_lowercase()) == Some(&age(f)));
}

/// Joins the sets one pack update left, one after another, into one: it
/// takes many seconds and sets each mod aside in the folder of its second.
/// The joined set takes the newest one's time, which is how Hopper Server
/// finds an entry again for Undo, so both apps join them the same way.
fn group_packs(sets: Vec<Set>) -> Vec<Set> {
    let mut out: Vec<Set> = Vec::new();
    for s in sets {
        match out.last_mut() {
            Some(last) if s.pack.is_some() && last.pack == s.pack => {
                last.when = last.when.max(s.when);
                last.files.extend(s.files);
            }
            _ => out.push(s),
        }
    }
    for s in out.iter_mut().filter(|s| s.pack.is_some()) {
        s.files.sort_by_key(|f| f.name.to_lowercase());
    }
    out
}

/// A mod's file swapped for the one made for the Minecraft version a set
/// moved the game to (`m`): "switched", whichever way its date went. The
/// change only swaps files or turns mods off (a record), so a mod file it
/// set aside that reads "removed" with nothing noted when it happened (`fixed`:
/// History noted it) was removed later, by something else: still the switch.
/// Undo all's putting the version back swaps them the same way ("rolled
/// back" under "changed Minecraft to 1.21.4" was its redo, by the dates).
fn for_minecraft(m: &McMark, fixed: bool, f: &mut Saved) {
    let later_removed = !f.put_back && !m.undone && f.change == Change::Removed && !fixed && f.record.is_none() && f.src.is_some();
    if matches!(f.change, Change::Updated | Change::RolledBack) || later_removed {
        f.change = Change::Switched;
    }
}

/// A record as a History entry.
fn record_entry(dir: &Path, r: &crate::actor::Record) -> Saved {
    let a = &r.addon;
    if matches!(r.did, crate::actor::Did::Moved | crate::actor::Did::Copied | crate::actor::Did::Restored | crate::actor::Did::BackupRemoved | crate::actor::Did::Java) {
        let change = match r.did {
            crate::actor::Did::Moved => Change::Moved,
            // "Changed Java arguments", with what it was before under it.
            crate::actor::Did::Java => Change::Edited,
            crate::actor::Did::Copied => Change::Copied,
            crate::actor::Did::Restored => Change::Restored,
            _ => Change::BackupRemoved,
        };
        return Saved {
            path: dir.join(crate::actor::RECORDS_FILE),
            name: a.name.clone(),
            size: 0,
            // Shown under the name ([`Saved::detail`]); nothing goes back there.
            restore_to: r.note.clone(),
            download: false,
            src: None,
            change,
            now: None,
            now_site: "",
            reason: String::new(),
            who: Some(r.who.clone()),
            batch: r.batch.clone(),
            via: String::new(),
            put_back: false,
            record: Some((r.did, r.key.clone())),
            mark: None,
            row: RowState { id: r.row.clone(), ..Default::default() },
        };
    }
    let file = a.file_name.trim_end_matches(".disabled").to_string();
    let src = (a.project_id != 0).then(|| Ref {
        project_id: a.project_id,
        file_id: a.file_id,
        file_name: file.clone(),
        sha1: String::new(),
        size: 0,
        mr_version: a.mr_version.clone(),
        mr_project: a.mr_project.clone(),
        name: a.name.clone(),
        addon: Some(a.clone()),
    });
    let change = match r.did {
        crate::actor::Did::Added => Change::Added,
        crate::actor::Did::On => Change::TurnedOn,
        crate::actor::Did::Off => Change::TurnedOff,
        crate::actor::Did::Moved => Change::Moved,
        crate::actor::Did::Copied => Change::Copied,
        crate::actor::Did::Restored => Change::Restored,
        crate::actor::Did::BackupRemoved => Change::BackupRemoved,
        crate::actor::Did::Java => Change::Edited,
    };
    Saved {
        path: dir.join(crate::actor::RECORDS_FILE),
        name: file.clone(),
        size: 0,
        restore_to: match r.key.strip_prefix(crate::actor::PACK_KEY) {
            Some(rel) => rel.to_string(),
            None => format!("{}/{file}", a.folder()),
        },
        download: false,
        src,
        change,
        now: None,
        now_site: "",
        // A mod added by something with a name ("Turned on the relay
        // through a VPS") says so, like the files it set aside.
        reason: fs::read_to_string(dir.join(REASON)).unwrap_or_default(),
        who: Some(r.who.clone()),
        batch: r.batch.clone(),
        via: r.via.clone(),
        put_back: r.back,
        record: Some((r.did, r.key.clone())),
        mark: r.mark.clone(),
        row: RowState { id: r.row.clone(), ..Default::default() },
    }
}

/// Splits and joins sets so each holds one batch: a sync's or a bulk
/// action's entries over several seconds become one set, and a change of
/// yours in the same second as a sync's stays out of it. Newest first.
fn group_batches(sets: Vec<Set>) -> Vec<Set> {
    let mut out: Vec<Set> = Vec::new();
    let mut at: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for s in sets {
        let mut plain = Vec::new();
        let (pack, minecraft) = (s.pack, s.minecraft);
        for f in s.files {
            if f.batch.is_empty() {
                plain.push(f);
                continue;
            }
            match at.get(&f.batch) {
                Some(&i) => {
                    out[i].when = out[i].when.max(s.when);
                    // A file that came much later (from the website) isn't
                    // in the update's own folders: the row keeps the
                    // update's pack mark whichever folder is seen first.
                    if out[i].pack.is_none() {
                        out[i].pack = pack.clone();
                    }
                    if out[i].minecraft.is_none() {
                        out[i].minecraft = minecraft.clone();
                    }
                    out[i].files.push(f);
                }
                None => {
                    at.insert(f.batch.clone(), out.len());
                    // Its own key: the folder it started in, and the batch.
                    let dir = PathBuf::from(format!("{}#{}", s.dir.display(), f.batch));
                    out.push(Set { dir, when: s.when, files: vec![f], pack: pack.clone(), minecraft: minecraft.clone(), live: Default::default() });
                }
            }
        }
        if !plain.is_empty() {
            out.push(Set { dir: s.dir, when: s.when, files: plain, pack, minecraft, live: Default::default() });
        }
    }
    for s in &mut out {
        s.files.sort_by_key(|f| f.name.to_lowercase());
    }
    // Rows of one second go by name, not by the order they were read in: an
    // undone one is read last, and must not move.
    out.sort_by_cached_key(|s| (std::cmp::Reverse(s.when), s.files.first().map(|f| f.name.to_lowercase())));
    out
}

/// Whether a listed entry is a folder. The listing already says (no extra
/// look at the disk); only a link has to be followed.
fn is_dir_entry(e: &fs::DirEntry) -> bool {
    match e.file_type() {
        Ok(t) if t.is_symlink() => e.path().is_dir(),
        Ok(t) => t.is_dir(),
        Err(_) => e.path().is_dir(),
    }
}

fn walk(
    base: &Path,
    dir: &Path,
    origins: &serde_json::Map<String, serde_json::Value>,
    ids: &std::collections::BTreeMap<String, Cand>,
    out: &mut Vec<Saved>,
) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if is_bookkeeping(&name) || name == crate::actor::RECORDS_FILE || name == crate::undone::FILE || (dir == base && is_cf_copy(dir, &name)) {
            continue;
        }
        if is_dir_entry(&e) {
            walk(base, &p, origins, ids, out);
            continue;
        }
        // A note stands for its jar: listed under the jar's name and size.
        let (p, name, size, download, src) = match name.strip_suffix(REF_EXT) {
            Some(jar) => {
                let jp = p.with_file_name(jar);
                let r = read_ref(&jp);
                let size = r.as_ref().map_or(0, |r| r.size);
                let jar = jar.to_string();
                (jp, jar, size, true, r)
            }
            None => {
                let size = e.metadata().map_or(0, |m| m.len());
                let src = ids.get(&name).filter(|c| c.project_id != 0).map(|c| c.to_ref(String::new(), size));
                (p, name, size, false, src)
            }
        };
        let rel = p.strip_prefix(base).unwrap_or(&p).to_string_lossy().replace('\\', "/");
        // Origins name the files set aside in the folder itself; one deeper
        // down (a pack update's default of the same name) has its own path.
        let restore_to = match origins.get(&name).filter(|_| !rel.contains('/')).and_then(|v| v.as_str()) {
            Some(o) => o.to_string(),
            // A pack update keeps its copies under "pack-update/", with the
            // instance's folders below that.
            None if rel.starts_with("pack-update/") => rel["pack-update/".len()..].to_string(),
            None if rel.starts_with("server-pack-update/") => rel["server-pack-update/".len()..].to_string(),
            // Kept under its folder ("mods/x.jar") by drag and drop and sync.
            None if rel.contains('/') => rel.clone(),
            None => guess(&p, &name),
        };
        out.push(Saved {
            size,
            name,
            path: p,
            restore_to,
            download,
            src,
            change: Change::Removed,
            now: None,
            now_site: "",
            reason: String::new(),
            who: None,
            batch: String::new(),
            via: String::new(),
            put_back: false,
            record: None,
            mark: None,
            row: RowState::default(),
        });
    }
}

/// Puts a file back where it came from. A file already there is kept: the
/// restored one gets " (restored)" in its name instead.
pub fn restore(root: &Path, f: &Saved) -> anyhow::Result<PathBuf> {
    materialize(&f.path)?;
    let mut dest = root.join(&f.restore_to);
    if dest.exists() {
        let stem = dest.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let ext = dest.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        dest = dest.with_file_name(format!("{stem} (restored){ext}"));
    }
    move_back(&f.path, &dest)?;
    // A held original must stay too, even when the copy got a restored name.
    crate::locked::unqueue(root, &root.join(&f.restore_to));
    // An emptied backup folder goes.
    if let Some(dir) = f.path.parent() {
        drop_if_empty(dir);
    }
    Ok(dest)
}

fn move_back(from: &Path, to: &Path) -> anyhow::Result<()> {
    if let Some(p) = to.parent() {
        fs::create_dir_all(p)?;
    }
    if fs::rename(from, to).is_err() {
        fs::copy(from, to)?;
        fs::remove_file(from)?;
    }
    Ok(())
}

/// Undo of a remove: moves `backup` back to `original` (downloading it again
/// when History kept only a note) and puts the jar's entry back in `inst`.
/// History says it was put back, in place of the removal's entry. The caller
/// saves `inst`, and leaves alone a file that is there again.
pub fn put_back_removed(inst: &mut Instance, original: &Path, backup: &Path, addon: Option<&Addon>) -> anyhow::Result<()> {
    materialize(backup)?;
    move_back(backup, original)?;
    crate::locked::unqueue(&inst.root, original);
    // An emptied backup folder goes (only History's: a trash folder stays).
    if let Some(dir) = backup.parent()
        && dir.starts_with(inst.root.join(crate::sync::BACKUP_DIR))
    {
        drop_if_empty(dir);
    }
    crate::actor::note_put_back(&inst.root, original, addon);
    let same = |f: &str| f.trim_end_matches(".disabled").to_ascii_lowercase();
    if let Some(a) = addon
        && !inst.addons.iter().any(|x| same(&x.file_name) == same(&a.file_name))
    {
        // Put back, not added: noted above, not by the save.
        inst.addons.push(Addon { found: true, ..a.clone() });
    }
    Ok(())
}

/// Removes a History folder that holds nothing but its own notes.
pub(crate) fn drop_if_empty(dir: &Path) {
    if fs::read_dir(dir).is_ok_and(|mut d| d.all(|e| e.is_ok_and(|e| is_bookkeeping(&e.file_name().to_string_lossy())))) {
        let _ = fs::remove_dir_all(dir);
    }
}

pub(crate) fn is_jar(name: &str) -> bool {
    let l = name.to_lowercase();
    l.ends_with(".jar") || l.ends_with(".jar.disabled")
}

/// Beside a History folder's files: jar copies [`free_space`] looked up and
/// found no download for, so the offer doesn't come back for them.
const CHECKED: &str = ".checked.json";

fn checked(dir: &Path) -> std::collections::BTreeSet<String> {
    fs::read(dir.join(CHECKED)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Every jar copy History holds (not notes) that hasn't been looked up
/// yet, with its size.
fn jar_copies(root: &Path) -> Vec<(PathBuf, u64)> {
    fn walk(dir: &Path, out: &mut Vec<(PathBuf, u64)>) {
        let done = checked(dir);
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if is_dir_entry(&e) {
                walk(&p, out);
            } else if is_jar(&name) && !done.contains(&name) {
                out.push((p, e.metadata().map_or(0, |m| m.len())));
            }
        }
    }
    // Only action folders (named by the second): not snapshots or worlds.
    let folders: Vec<PathBuf> = fs::read_dir(root.join(crate::sync::BACKUP_DIR))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|d| d.file_name().to_str().is_some_and(|n| n.parse::<u64>().is_ok()))
        .map(|d| d.path())
        .collect();
    crate::configindex::par_map(&folders, |d| {
        let mut out = Vec::new();
        walk(d, &mut out);
        out
    })
    .into_iter()
    .flatten()
    .collect()
}

/// Bytes of old full copies worth offering to [`free_space`] (from before
/// 0.40, or a jar Hopper didn't know then). Not the copies with noted ids:
/// [`slim`] turns those into notes by itself, or their site doesn't hand
/// them out. Not fresh ones either: an update or a version change just made
/// them, and they aren't "older History".
pub fn copies_size(root: &Path) -> u64 {
    let old = crate::time::now() - OFFER_AFTER_SECS;
    let mut noted: std::collections::HashMap<PathBuf, std::collections::BTreeMap<String, Cand>> = Default::default();
    jar_copies(root)
        .iter()
        .filter(|(p, _)| {
            let (Some(dir), Some(name)) = (p.parent(), p.file_name()) else { return false };
            // The History folder is named by when it was made; a jar may
            // sit a folder deeper.
            let stamp = p.strip_prefix(root.join(crate::sync::BACKUP_DIR)).ok().and_then(|r| r.components().next()?.as_os_str().to_str()?.parse::<i64>().ok());
            let ids = noted.entry(dir.to_path_buf()).or_insert_with(|| fs::read(dir.join(IDS)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default());
            stamp.is_some_and(|t| t < old) && !ids.contains_key(name.to_string_lossy().as_ref())
        })
        .map(|(_, n)| n)
        .sum()
}

/// How old a full copy is before the offer counts it.
const OFFER_AFTER_SECS: i64 = 24 * 60 * 60;

/// Identified online by hash: which CurseForge / Modrinth file a copy is.
type Identify = fn(&[(PathBuf, String, u32)]) -> std::collections::HashMap<PathBuf, Ref>;

fn identify_online(jars: &[(PathBuf, String, u32)]) -> std::collections::HashMap<PathBuf, Ref> {
    let mut out = std::collections::HashMap::new();
    // CurseForge first, by fingerprint: most instances track their mods
    // there, so Undo puts the same entry back.
    let fps: Vec<u32> = jars.iter().map(|(_, _, fp)| *fp).collect();
    if let Ok(matches) = crate::cf::match_fingerprints(&fps) {
        for (p, sha1, fp) in jars {
            let Some(m) = matches.iter().find(|m| m.file.file_fingerprint == *fp as u64) else { continue };
            // Only files CurseForge lets launchers download, byte for byte.
            if m.file.sha1().is_none_or(|h| h != *sha1) || crate::cf::download_url(&m.file).is_err() {
                continue;
            }
            out.insert(p.clone(), Ref {
                project_id: m.id,
                file_id: m.file.id,
                file_name: m.file.file_name.clone(),
                sha1: sha1.clone(),
                size: m.file.file_length,
                mr_version: String::new(),
                mr_project: String::new(),
                name: String::new(),
                addon: None,
            });
        }
    }
    // Modrinth by sha1, for the rest.
    let rest: Vec<&(PathBuf, String, u32)> = jars.iter().filter(|(p, _, _)| !out.contains_key(p)).collect();
    let hashes: Vec<String> = rest.iter().map(|(_, h, _)| h.clone()).collect();
    for chunk in hashes.chunks(500) {
        let Ok(found) = crate::modrinth::versions_by_sha1(chunk) else { continue };
        for (p, sha1, _) in &rest {
            let Some(v) = found.get(sha1) else { continue };
            let Some(vf) = v.files.iter().find(|f| f.hashes.get("sha1") == Some(sha1)) else { continue };
            let f = crate::modrinth::version_to_file(v);
            out.insert(p.clone(), Ref {
                project_id: crate::modrinth::num_id(&v.project_id),
                file_id: f.id,
                file_name: vf.filename.clone(),
                sha1: sha1.clone(),
                size: vf.size,
                mr_version: v.id.clone(),
                mr_project: v.project_id.clone(),
                name: String::new(),
                addon: None,
            });
        }
    }
    out
}

fn identify_offline(_: &[(PathBuf, String, u32)]) -> std::collections::HashMap<PathBuf, Ref> {
    Default::default()
}

thread_local! {
    static IDENTIFY: std::cell::Cell<Option<Identify>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn set_test_identify(f: Identify) {
    IDENTIFY.with(|h| h.set(Some(f)));
}

/// The one-time clean up the user starts from History: turns every jar
/// copy CurseForge or Modrinth still hands out byte for byte into a note,
/// so Undo downloads it instead. Copies nothing knows stay. Returns (bytes
/// freed, bytes still kept as copies). Asks online: run it in the
/// background.
pub fn free_space(root: &Path) -> (u64, u64) {
    // Copies whose ids History noted when they were set aside.
    let mut freed = slim_older_than(root, 0);
    let identify = IDENTIFY.with(|h| h.get()).unwrap_or(if cfg!(test) { identify_offline } else { identify_online });
    let jars: Vec<(PathBuf, String, u32)> = jar_copies(root)
        .into_iter()
        .filter_map(|(p, _)| {
            let bytes = fs::read(&p).ok()?;
            let sha1 = sha1_smol::Sha1::from(&bytes).digest().to_string();
            Some((p, sha1, crate::cf::fingerprint(&bytes)))
        })
        .collect();
    let found = identify(&jars);
    let mut kept = 0;
    for (p, _, _) in &jars {
        let Some(r) = found.get(p) else {
            // Nothing hands it out: it stays, and isn't offered again.
            if let (Some(dir), Some(name)) = (p.parent(), p.file_name()) {
                let mut done = checked(dir);
                done.insert(name.to_string_lossy().into_owned());
                let _ = fs::write(dir.join(CHECKED), serde_json::to_vec(&done).unwrap_or_default());
            }
            kept += fs::metadata(p).map_or(0, |m| m.len());
            continue;
        };
        let note = ref_path(p);
        if fs::write(&note, serde_json::to_vec_pretty(r).unwrap_or_default()).is_ok() {
            if fs::remove_file(p).is_ok() {
                freed += r.size;
            } else {
                let _ = fs::remove_file(&note);
            }
        }
    }
    (freed, kept)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_removed_jar_goes_back_with_one_entry() {
        let dir = tempfile::tempdir().unwrap();
        let mut inst = crate::instances::Instance { root: dir.path().to_path_buf(), ..Default::default() };
        let original = inst.root.join("mods/a.jar");
        let backup = inst.root.join(crate::sync::BACKUP_DIR).join("1/mods/a.jar");
        std::fs::create_dir_all(backup.parent().unwrap()).unwrap();
        std::fs::write(&backup, b"jar").unwrap();
        // Listed as turned off already: not listed a second time.
        inst.addons.push(crate::instances::Addon { file_name: "A.jar.disabled".into(), ..Default::default() });
        let gone = crate::instances::Addon { file_name: "a.jar".into(), ..Default::default() };
        super::put_back_removed(&mut inst, &original, &backup, Some(&gone)).unwrap();
        assert_eq!(std::fs::read(&original).unwrap(), b"jar");
        assert_eq!(inst.addons.len(), 1);
        assert!(!backup.parent().unwrap().exists());
    }

    use super::*;

    #[test]
    fn a_jar_set_aside_is_found_by_its_newest_copy() {
        let dir = std::env::temp_dir().join(format!("hopper-set-aside-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for f in ["100/a.jar", "200/a.jar", "200/2-a.jar", "300/b.jar.hopper-ref", "snapshots/a.jar"] {
            let p = dir.join(crate::sync::BACKUP_DIR).join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b"x").unwrap();
        }
        let at = |f: &str| Some(dir.join(crate::sync::BACKUP_DIR).join(f));
        let got = |name: &str, since| find(&dir, &dir.join("mods").join(name), since);
        assert_eq!(got("a.jar", 0), at("200").map(|d| d.join("2-a.jar")));
        assert_eq!(got("a.jar", 201), None);
        assert_eq!(got("2-a.jar", 0), at("200").map(|d| d.join("2-a.jar")));
        // Only its note is there: still the jar's path.
        assert_eq!(got("b.jar", 0), at("300").map(|d| d.join("b.jar")));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A Modrinth pack can list a version's second file (a "-slim" or
    /// loader-specific jar): Undo downloads that very file, not the
    /// version's main one, or the hash never matches.
    #[test]
    fn a_modrinth_note_downloads_the_file_with_its_hash() {
        let file = |name: &str, primary: bool, h: &str| crate::modrinth::VersionFile {
            url: format!("https://cdn.modrinth.com/data/P/versions/V/{name}"),
            filename: name.into(),
            primary,
            size: 1,
            hashes: [("sha1".to_string(), h.to_string())].into_iter().collect(),
        };
        let v = crate::modrinth::Version { id: "V".into(), project_id: "P".into(), files: vec![file("main.jar", true, "aa"), file("pack.jar", false, "bb")], ..Default::default() };
        assert_eq!(mr_file_of(v.clone(), "BB").file_name, "pack.jar");
        assert_eq!(mr_file_of(v, "cc").file_name, "main.jar", "unknown hash: the main file, as before");
    }

    /// What the fake CurseForge hands out for project 5, file 9.
    const REMOTE: &[u8] = b"jar v1";

    fn sha(b: &[u8]) -> String {
        sha1_smol::Sha1::from(b).digest().to_string()
    }

    fn fake_check(r: &Ref) -> bool {
        (r.project_id, r.file_id) == (5, 9) && r.sha1 == sha(REMOTE) && r.size == REMOTE.len() as u64
    }

    fn fake_fetch(r: &Ref, dest: &Path) -> anyhow::Result<()> {
        anyhow::ensure!((r.project_id, r.file_id) == (5, 9), "not found");
        anyhow::ensure!(sha(REMOTE) == r.sha1, "hash differs");
        fs::write(dest, REMOTE)?;
        Ok(())
    }

    fn failing_fetch(_: &Ref, _: &Path) -> anyhow::Result<()> {
        anyhow::bail!("no connection")
    }

    /// An instance knowing `a.jar` as CurseForge project 5 file 9.
    fn instance(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("hopper-backups-ref-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("mods")).unwrap();
        let v = serde_json::json!({"name": "Test", "format": crate::instances::FORMAT, "addons": [
            {"project_id": 5, "file_id": 9, "file_name": "a.jar", "name": "A", "enabled": true}
        ]});
        fs::write(root.join(crate::instances::HOPPER_FILE), serde_json::to_vec(&v).unwrap()).unwrap();
        root
    }

    /// Hundreds of folders are read side by side: the list is still every
    /// folder's files, newest first, and the records join their folders.
    #[test]
    fn a_long_history_lists_every_folder_newest_first() {
        let root = instance("long");
        let base = root.join(crate::sync::BACKUP_DIR);
        for k in 0..120i64 {
            let d = base.join((1_000 + k).to_string());
            fs::create_dir_all(d.join("mods")).unwrap();
            fs::write(d.join("mods").join(format!("m{k}.jar")), format!("jar {k}")).unwrap();
            if k % 4 == 0 {
                let a = crate::instances::Addon { project_id: 7, file_name: format!("r{k}.jar"), enabled: true, ..Default::default() };
                let r = crate::actor::Record { did: crate::actor::Did::Added, key: format!("k{k}"), addon: a, who: Default::default(), batch: String::new(), via: String::new(), note: String::new(), put: false, mark: None, back: false, row: String::new() };
                fs::write(d.join(crate::actor::RECORDS_FILE), serde_json::to_vec(&vec![r]).unwrap()).unwrap();
            }
        }
        // A record-only folder, and an empty one that isn't an entry.
        let only = base.join("5000");
        fs::create_dir_all(&only).unwrap();
        let a = crate::instances::Addon { project_id: 8, file_name: "only.jar".into(), enabled: true, ..Default::default() };
        let r = crate::actor::Record { did: crate::actor::Did::Off, key: "only".into(), addon: a, who: Default::default(), batch: String::new(), via: String::new(), note: String::new(), put: false, mark: None, back: false, row: String::new() };
        fs::write(only.join(crate::actor::RECORDS_FILE), serde_json::to_vec(&vec![r]).unwrap()).unwrap();
        fs::create_dir_all(base.join("6000")).unwrap();

        let sets = history(&root);
        assert_eq!(sets.len(), 121, "120 set aside + the record-only one");
        let whens: Vec<i64> = sets.iter().map(|s| s.when).collect();
        assert!(whens.windows(2).all(|w| w[0] >= w[1]), "newest first");
        assert_eq!(whens[0], 5000);
        let first = sets.iter().find(|s| s.when == 1_000).unwrap();
        assert_eq!(first.files.len(), 2, "its jar and its record");
        let plain = sets.iter().find(|s| s.when == 1_001).unwrap();
        assert_eq!((plain.files.len(), plain.files[0].name.as_str()), (1, "m1.jar"));
        assert_eq!(list(&root).len(), 120);
        assert_eq!(copies_size(&root), (0..120).map(|k| format!("jar {k}").len() as u64).sum::<u64>());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_known_jar_leaves_only_a_note_and_undo_downloads_it() {
        set_test_hooks(fake_check, fake_fetch);
        let root = instance("note");
        fs::write(root.join("mods/a.jar"), REMOTE).unwrap();
        fs::write(root.join("mods/b.jar"), "unknown jar").unwrap();
        let mut inst = crate::instances::load(&root).unwrap();
        crate::install::remove(&mut inst, 0).unwrap();
        let a = find(&root, &root.join("mods/a.jar"), 0).unwrap();
        let b = crate::sync::backup_into(&root, &root.join("mods/b.jar")).unwrap().unwrap();
        slim_older_than(&root, 0);
        // After the background slim, a is a note; b (unknown) stays a copy.
        assert!(!root.join("mods/a.jar").exists() && !a.exists() && is_ref(&a));
        assert!(b.is_file() && !is_ref(&b));
        let r = read_ref(&a).unwrap();
        assert_eq!((r.project_id, r.file_id, r.sha1.as_str(), r.name.as_str()), (5, 9, sha(REMOTE).as_str(), "A"));
        assert!(r.addon.is_some_and(|x| x.enabled));
        let sets = list(&root);
        let files: Vec<&Saved> = sets.iter().flat_map(|s| &s.files).collect();
        let fa = files.iter().find(|f| f.name == "a.jar").unwrap();
        assert!(fa.download && fa.size == REMOTE.len() as u64 && fa.restore_to == "mods/a.jar");
        assert_eq!(fa.change, Change::Removed);
        let fb = files.iter().find(|f| f.name == "b.jar").unwrap();
        assert!(!fb.download && fb.src.is_none());
        // The remove's Undo toast finds it by the jar's name.
        assert_eq!(find(&root, &root.join("mods/a.jar"), 0), Some(a.clone()));
        // Undo from History downloads it again and puts its entry back.
        let back = crate::undo::undo(&mut inst, fa).unwrap();
        assert_eq!(fs::read(&back).unwrap(), REMOTE);
        assert!(!exists(&a));
        let inst = crate::instances::load(&root).unwrap();
        assert!(inst.addons.iter().any(|x| x.project_id == 5 && x.file_name == "a.jar" && x.enabled));
        fs::remove_dir_all(&root).unwrap();
    }

    /// A pack update's jars stay a day, so its Undo is quick after the first
    /// try at the new version; a single mod's go after minutes.
    #[test]
    fn a_pack_updates_jars_stay_a_day() {
        set_test_hooks(fake_check, fake_fetch);
        let root = instance("pack-day");
        fs::write(root.join("mods/a.jar"), REMOTE).unwrap();
        crate::sync::backup_into(&root, &root.join("mods/a.jar")).unwrap();
        let base = root.join(crate::sync::BACKUP_DIR);
        let was = fs::read_dir(&base).unwrap().flatten().next().unwrap().path();
        let aged = |from: &Path, hours: i64| {
            let to = base.join((crate::time::now() - hours * 3600).to_string());
            fs::rename(from, &to).unwrap();
            to
        };
        let dir = aged(&was, 1);
        fs::write(dir.join(PACK), serde_json::to_vec(&PackMark::new("P".into(), "2".into())).unwrap()).unwrap();
        assert_eq!(slim(&root), 0);
        let dir = aged(&dir, 25);
        assert!(slim(&root) > 0 && !dir.join("a.jar").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    /// Several jars History only noted come into History first, side by side;
    /// one that can't be had is left for its own Undo to explain.
    #[test]
    fn undo_gets_the_missing_jars_first() {
        fn any(r: &Ref, dest: &Path) -> anyhow::Result<()> {
            anyhow::ensure!(r.file_id != 3, "no connection");
            fs::write(dest, format!("jar {}", r.file_id))?;
            Ok(())
        }
        set_test_hooks(fake_check, any);
        let root = instance("ready");
        let dir = root.join(crate::sync::BACKUP_DIR).join("100");
        fs::create_dir_all(&dir).unwrap();
        let files: Vec<Saved> = (1..=4u64)
            .map(|n| {
                let mut f = saved_of(&format!("m{n}.jar"), "", Change::Updated);
                f.path = dir.join(format!("m{n}.jar"));
                f.restore_to = format!("mods/m{n}.jar");
                f.src = f.src.map(|r| Ref { project_id: n, file_id: n, file_name: format!("m{n}.jar"), ..r });
                f
            })
            .collect();
        fs::write(&files[3].path, "kept").unwrap();
        let inst = crate::instances::load(&root).unwrap();
        crate::undo::get_ready(&inst, &files, &crate::jobs::Jobs::default().start("t")).unwrap();
        let there = |i: usize| fs::read_to_string(&files[i].path).ok();
        assert_eq!((there(0), there(1), there(2)), (Some("jar 1".into()), Some("jar 2".into()), None));
        // A copy History has is never fetched again, and the mods stay.
        assert_eq!(there(3).as_deref(), Some("kept"));
        assert_eq!(fs::read_dir(root.join("mods")).unwrap().count(), 0);
        // Cancelled: nothing more is asked for, and the undo stops here.
        let jobs = crate::jobs::Jobs::default();
        let job = jobs.start("t");
        jobs.cancel(job.id());
        fs::remove_file(&files[0].path).unwrap();
        assert!(crate::undo::get_ready(&inst, &files, &job).is_err());
        assert_eq!(there(0), None);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn undo_puts_a_disabled_mod_back_disabled() {
        set_test_hooks(fake_check, fake_fetch);
        let root = instance("off");
        let mut inst = crate::instances::load(&root).unwrap();
        inst.addons[0].enabled = false;
        inst.save().unwrap();
        fs::write(root.join("mods/a.jar.disabled"), REMOTE).unwrap();
        crate::install::remove(&mut inst, 0).unwrap();
        assert!(!root.join("mods/a.jar.disabled").exists() && inst.addons.is_empty());
        let f = list(&root).remove(0).files.remove(0);
        assert_eq!(f.restore_to, "mods/a.jar.disabled");
        crate::undo::undo(&mut inst, &f).unwrap();
        assert_eq!(fs::read(root.join("mods/a.jar.disabled")).unwrap(), REMOTE);
        assert!(inst.addons.iter().any(|x| x.file_name == "a.jar" && !x.enabled));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn undoing_an_update_rolls_back() {
        set_test_hooks(fake_check, fake_fetch);
        let root = instance("update");
        fs::write(root.join("mods/a.jar"), REMOTE).unwrap();
        // The update: a.jar (file 9) set aside, a2.jar (file 10) in.
        crate::sync::backup_into(&root, &root.join("mods/a.jar")).unwrap();
        let mut inst = crate::instances::load(&root).unwrap();
        inst.addons[0].file_id = 10;
        inst.addons[0].file_name = "a2.jar".into();
        inst.save().unwrap();
        fs::write(root.join("mods/a2.jar"), "v2").unwrap();
        let f = list(&root).remove(0).files.remove(0);
        assert_eq!((f.change, f.now.as_deref()), (Change::Updated, Some("a2.jar")));
        // Folders are named by the second: the roll back gets its own.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        crate::undo::undo(&mut inst, &f).unwrap();
        assert_eq!(fs::read(root.join("mods/a.jar")).unwrap(), REMOTE);
        assert!(!root.join("mods/a2.jar").exists());
        assert_eq!(inst.addons.len(), 1);
        assert_eq!(inst.addons[0].file_id, 9);
        // The newer file is History now, as a roll back to undo in turn.
        let f = list(&root).remove(0).files.remove(0);
        assert_eq!((f.name.as_str(), f.change), ("a2.jar", Change::RolledBack));
        fs::remove_dir_all(&root).unwrap();
    }

    fn not_found(_: &Ref, _: &Path) -> anyhow::Result<()> {
        anyhow::bail!("404")
    }

    fn two_others(_: &Ref) -> anyhow::Result<Vec<crate::cf::File>> {
        Ok(vec![
            crate::cf::File { id: 11, file_name: "a-1.1.jar".into(), ..Default::default() },
            crate::cf::File { id: 8, file_name: "a-0.9.jar".into(), ..Default::default() },
        ])
    }

    #[test]
    fn a_version_gone_upstream_offers_the_others() {
        set_test_hooks(fake_check, not_found);
        crate::undo::set_test_choices(two_others);
        let root = instance("gone");
        fs::write(root.join("mods/a.jar"), REMOTE).unwrap();
        let a = crate::sync::backup_into(&root, &root.join("mods/a.jar")).unwrap().unwrap();
        slim_older_than(&root, 0);
        let f = list(&root).remove(0).files.remove(0);
        let mut inst = crate::instances::load(&root).unwrap();
        let e = crate::undo::undo(&mut inst, &f).unwrap_err();
        let gone = e.downcast_ref::<crate::undo::Gone>().unwrap();
        assert_eq!(gone.to_string(), "Version a is no longer on CurseForge");
        assert_eq!(gone.choices.len(), 2);
        // The newest not newer than file 9.
        assert_eq!(gone.choices[gone.closest].id, 8);
        // Nothing changed: the note stays, nothing half-downloaded.
        assert!(is_ref(&a) && !root.join("mods/a.jar.hopper-tmp").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    /// What the site lists for project 5 file 9: the jar as it was, with
    /// or without the download URL (an author who turned off third-party
    /// downloads leaves it out).
    fn listed(url: Option<&str>) -> crate::cf::File {
        crate::cf::File {
            id: 9,
            mod_id: 5,
            file_name: "a.jar".into(),
            file_length: REMOTE.len() as u64,
            hashes: vec![crate::cf::FileHash { value: sha(REMOTE), algo: 1 }],
            download_url: url.map(str::to_string),
            ..Default::default()
        }
    }

    /// The real check's rule on a file with a URL (no network: a file
    /// without one would ask the API).
    fn check_downloadable(r: &Ref) -> bool {
        can_stand_in(r, &listed(Some("https://edge.forgecdn.net/files/1/2/a.jar")), crate::cf::carries_url)
    }

    /// The real check's rule on a website-only file.
    fn check_website_only(r: &Ref) -> bool {
        can_stand_in(r, &listed(None), crate::cf::carries_url)
    }

    fn website_only_fetch(r: &Ref, _: &Path) -> anyhow::Result<()> {
        // The page is on the entry, so no lookup (tests are offline).
        let mut r = r.clone();
        let a = r.addon.get_or_insert_with(Default::default);
        a.page = "https://www.curseforge.com/minecraft/mc-mods/a".into();
        Err(website_only_of(&r, &listed(None)).into())
    }

    fn a_ref() -> Ref {
        Ref { project_id: 5, file_id: 9, file_name: "a.jar".into(), sha1: sha(REMOTE), size: REMOTE.len() as u64, mr_version: String::new(), mr_project: String::new(), name: "A".into(), addon: None }
    }

    #[test]
    fn a_note_needs_a_file_the_site_hands_out() {
        let r = a_ref();
        assert!(check_downloadable(&r), "a normal file is still slimmed");
        assert!(!check_website_only(&r), "a website-only file never is");
        let mut other = r.clone();
        other.sha1 = sha(b"changed");
        assert!(!check_downloadable(&other), "a different file never is");
        other = r;
        other.size += 1;
        assert!(!check_downloadable(&other));
    }

    #[test]
    fn a_website_only_jar_stays_a_copy_and_undo_puts_it_back() {
        set_test_hooks(check_website_only, website_only_fetch);
        let root = instance("website-copy");
        fs::write(root.join("mods/a.jar"), REMOTE).unwrap();
        let mut inst = crate::instances::load(&root).unwrap();
        crate::install::remove(&mut inst, 0).unwrap();
        let a = find(&root, &root.join("mods/a.jar"), 0).unwrap();
        assert!(a.is_file() && !is_ref(&a), "the real jar is in History");
        assert_eq!(fs::read(&a).unwrap(), REMOTE);
        let f = list(&root).remove(0).files.remove(0);
        // Undo needs no download: the fetch hook would fail it.
        let back = crate::undo::undo(&mut inst, &f).unwrap();
        assert_eq!(fs::read(back).unwrap(), REMOTE);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_downloadable_jar_is_still_a_note() {
        set_test_hooks(check_downloadable, fake_fetch);
        let root = instance("website-note");
        fs::write(root.join("mods/a.jar"), REMOTE).unwrap();
        let a = crate::sync::backup_into(&root, &root.join("mods/a.jar")).unwrap().unwrap();
        // Moved as it is: no site is asked while the change runs.
        assert!(a.is_file() && !root.join("mods/a.jar").exists());
        // The background slim makes it a note.
        assert!(slim_older_than(&root, 0) > 0);
        assert!(is_ref(&a) && !a.is_file());
        fs::remove_dir_all(&root).unwrap();
    }

    /// A switch leaves the jar where it is; History's note of it follows the
    /// same rule as a removal's.
    #[test]
    fn a_switch_keeps_a_copy_of_a_website_only_jar() {
        for (check, note) in [(check_downloadable as Check, true), (check_website_only as Check, false)] {
            set_test_hooks(check, website_only_fetch);
            let root = instance(if note { "switch-note" } else { "switch-copy" });
            let jar = root.join("mods/a.jar");
            fs::write(&jar, REMOTE).unwrap();
            note_before_switch(&root, &jar).unwrap();
            assert!(jar.is_file(), "the jar stays where it is");
            let a = find(&root, &jar, 0).unwrap();
            assert_eq!((is_ref(&a), a.is_file()), (note, !note));
            fs::remove_dir_all(&root).unwrap();
        }
    }

    /// A History folder made before this fix: only the note is left of a
    /// website-only jar. Undo says what it is, as the typed error the app
    /// turns into the download window; the note stays for another try.
    #[test]
    fn undo_with_only_a_note_for_a_website_only_file_is_the_typed_error() {
        set_test_hooks(check_downloadable, website_only_fetch);
        let root = instance("website-note-undo");
        fs::write(root.join("mods/a.jar"), REMOTE).unwrap();
        let mut inst = crate::instances::load(&root).unwrap();
        crate::install::remove(&mut inst, 0).unwrap();
        // Slimmed while the site still handed it out (as before this fix).
        slim_older_than(&root, 0);
        let a = find(&root, &root.join("mods/a.jar"), 0).unwrap();
        assert!(is_ref(&a), "the old kind of entry: only a note");
        let f = list(&root).remove(0).files.remove(0);
        let e = crate::undo::undo(&mut inst, &f).unwrap_err();
        assert!(e.downcast_ref::<crate::undo::Gone>().is_none(), "not 'gone from the site'");
        let w = e.downcast_ref::<crate::cf::WebsiteOnly>().expect("the typed website-only error, not a generic one");
        assert_eq!((w.name.as_str(), w.file_name.as_str()), ("A", "a.jar"));
        assert_eq!(
            crate::undo::website_message(w, true),
            "A a can only be downloaded from the CurseForge website. Download it there and Hopper puts it back."
        );
        assert!(is_ref(&a) && inst.addons.is_empty(), "nothing changed");
        // materialize (Undo of a removal toast, panels) keeps it typed too.
        assert!(materialize(&a).unwrap_err().downcast_ref::<crate::cf::WebsiteOnly>().is_some());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_website_page_comes_from_the_kept_entry() {
        let mut r = a_ref();
        r.addon = Some(crate::instances::Addon { page: "https://www.curseforge.com/minecraft/mc-mods/structory-towers/".into(), ..Default::default() });
        let w = website_only_of(&r, &listed(None));
        assert_eq!(w.url, "https://www.curseforge.com/minecraft/mc-mods/structory-towers/files/9");
        let msg = crate::undo::website_message(&w, false);
        assert!(msg.contains(&w.url) && msg.contains("add it to the server's mods"), "{msg}");
    }

    #[test]
    fn a_failed_download_says_so_and_keeps_the_note() {
        set_test_hooks(fake_check, failing_fetch);
        let root = instance("offline");
        fs::write(root.join("mods/a.jar"), REMOTE).unwrap();
        let a = crate::sync::backup_into(&root, &root.join("mods/a.jar")).unwrap().unwrap();
        slim_older_than(&root, 0);
        let e = materialize(&a).unwrap_err().to_string();
        assert!(e.contains("a.jar") && e.contains("downloading it again failed") && e.contains("no connection"), "{e}");
        assert!(is_ref(&a));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn undoing_a_config_edit_puts_the_old_text_back() {
        let root = instance("config");
        fs::create_dir_all(root.join("config")).unwrap();
        fs::write(root.join("config/a.toml"), "old = 1").unwrap();
        crate::sync::backup_into(&root, &root.join("config/a.toml")).unwrap();
        fs::write(root.join("config/a.toml"), "new = 2").unwrap();
        let f = list(&root).remove(0).files.remove(0);
        assert_eq!(f.change, Change::Edited);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let mut inst = crate::instances::load(&root).unwrap();
        crate::undo::undo(&mut inst, &f).unwrap();
        assert_eq!(fs::read_to_string(root.join("config/a.toml")).unwrap(), "old = 1");
        // The text it had is History now, so the undo can be undone.
        let f = list(&root).remove(0).files.remove(0);
        assert_eq!(fs::read_to_string(&f.path).unwrap(), "new = 2");
        // It says the undo put the old text back, not that someone changed it.
        assert!(f.put_back);
        assert_eq!(f.verb(), "put back");
        let back = Set::from_json(&list(&root).remove(0).to_json()).unwrap();
        assert_eq!(back.files[0].verb(), "put back");
        fs::remove_dir_all(&root).unwrap();
    }

    fn knows_c(jars: &[(PathBuf, String, u32)]) -> std::collections::HashMap<PathBuf, Ref> {
        jars.iter()
            .filter(|(p, _, _)| p.ends_with("c.jar"))
            .map(|(p, sha1, _)| {
                (p.clone(), Ref { project_id: 7, file_id: 3, file_name: "c.jar".into(), sha1: sha1.clone(), size: 6, mr_version: String::new(), mr_project: String::new(), name: String::new(), addon: None })
            })
            .collect()
    }

    /// The offer showed right after a version change: it counted the copies
    /// that change had just set aside, which Hopper slims by itself.
    #[test]
    fn copies_hopper_slims_itself_are_not_offered() {
        let root = instance("offer");
        let base = root.join(crate::sync::BACKUP_DIR);
        let fresh = base.join(crate::time::now().to_string());
        let old = base.join("1000");
        for d in [&fresh, &old] {
            fs::create_dir_all(d).unwrap();
            fs::write(d.join("new.jar"), "abc").unwrap();
        }
        fs::write(old.join("noted.jar"), "12345").unwrap();
        let noted: std::collections::BTreeMap<String, Cand> =
            [("noted.jar".to_string(), Cand { project_id: 7, file_id: 1, file_name: "noted.jar".into(), mr_version: String::new(), keep: false, mr_project: String::new(), name: String::new(), addon: None })].into();
        fs::write(old.join(IDS), serde_json::to_vec(&noted).unwrap()).unwrap();
        assert_eq!(copies_size(&root), 3);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn freeing_space_turns_old_copies_into_notes() {
        set_test_identify(knows_c);
        let root = instance("free");
        // Copies from before notes: one the sites know, one they don't.
        let old = root.join(crate::sync::BACKUP_DIR).join("1000");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("c.jar"), "c jar!").unwrap();
        fs::write(old.join("mine.jar"), "hand made").unwrap();
        assert_eq!(copies_size(&root), 15);
        let (freed, kept) = free_space(&root);
        assert_eq!((freed, kept), (6, 9));
        assert!(is_ref(&old.join("c.jar")) && old.join("mine.jar").is_file());
        // Looked up once: the copy left isn't offered again.
        assert_eq!(copies_size(&root), 0);
        assert_eq!(list(&root)[0].files.len(), 2);
        fs::remove_dir_all(&root).unwrap();
    }
    #[test]
    #[ignore]
    fn real_sites_round_trip() {
        let Ok(base) = std::env::var("HOPPER_REF_TEST_ROOT") else { return };
        set_test_hooks(check_online, fetch_online);
        let root = PathBuf::from(base).join("Ref Round Trip");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("mods")).unwrap();
        // Jade on CurseForge (324717) and AppleSkin on Modrinth, NeoForge 1.21.1.
        let cf = crate::cf::files(324717, "1.21.1", crate::cf::Loader::NeoForge).unwrap().into_iter().next().unwrap();
        let mr = crate::modrinth::versions("appleskin", "1.21.1", crate::cf::Loader::NeoForge).unwrap().into_iter().next().unwrap();
        let mrf = crate::modrinth::version_to_file(&mr);
        let mut addons = Vec::new();
        for (f, project, mr_version) in [(&cf, 324717u64, String::new()), (&mrf, crate::modrinth::num_id("appleskin"), mr.id.clone())] {
            let name = format!("{}{}", if mr_version.is_empty() { "cf-" } else { "mr-" }, f.file_name);
            let url = crate::cf::download_url(f).unwrap();
            crate::cf::download_checked(&url, &root.join("mods").join(&name), &f.expect(), None, |_| {}).unwrap();
            addons.push(serde_json::json!({"project_id": project, "file_id": f.id, "file_name": name, "name": name,
                "enabled": true, "mr_project": if mr_version.is_empty() { "" } else { "appleskin" }, "mr_version": mr_version}));
        }
        let v = serde_json::json!({"name": "Ref Round Trip", "format": crate::instances::FORMAT, "addons": addons});
        fs::write(root.join(crate::instances::HOPPER_FILE), serde_json::to_vec(&v).unwrap()).unwrap();
        let mut set_aside = Vec::new();
        for a in &addons {
            let jar = root.join("mods").join(a["file_name"].as_str().unwrap());
            let before = sha1_of(&jar).unwrap();
            let saved = crate::sync::backup_into(&root, &jar).unwrap().unwrap();
            set_aside.push((jar, saved, before));
        }
        let slimmed = slim_older_than(&root, 0);
        println!("slimmed {slimmed} bytes");
        for (jar, saved, before) in &set_aside {
            assert!(is_ref(saved), "{} wasn't turned into a note", saved.display());
            // Undo: where the remove put it, downloaded again.
            let found = find(&root, jar, 0).unwrap();
            materialize(&found).unwrap();
            let after = sha1_of(&found).unwrap();
            println!("{}: {before} -> {after}", found.file_name().unwrap().to_string_lossy());
            assert_eq!(&after, before);
        }
        fs::remove_dir_all(&root).unwrap();
    }

    fn saved_of(name: &str, now: &str, change: Change) -> Saved {
        let src = Ref {
            project_id: 1,
            file_id: 2,
            file_name: name.into(),
            sha1: String::new(),
            size: 1,
            mr_version: String::new(),
            mr_project: String::new(),
            name: "Brewin".into(),
            addon: None,
        };
        Saved {
            path: PathBuf::new(),
            name: name.into(),
            size: 1,
            restore_to: format!("mods/{name}"),
            download: true,
            src: Some(src),
            change,
            now: Some(now.into()),
            now_site: "CurseForge",
            reason: String::new(),
            who: None,
            batch: String::new(),
            via: String::new(),
            put_back: false,
            record: None,
            mark: None,
            row: RowState::default(),
        }
    }

    #[test]
    fn detail_never_shows_the_same_version_twice() {
        // Only on or off: one version, no arrow.
        let mut f = saved_of("brewin-1.21.1.jar.disabled", "brewin-1.21.1.jar", Change::TurnedOn);
        f.reason = "Clean update".into();
        assert_eq!(f.detail(), "1.21.1 · CurseForge · by Clean update");
        // A real swap shows what differs.
        let f = saved_of("brewin-1.21.1.jar", "brewin-1.21.1-fixed.jar", Change::Switched);
        assert_eq!(f.detail(), "1.21.1 → 1.21.1-fixed · CurseForge");
        // Another site says so.
        let mut f = saved_of("brewin-1.21.1.jar", "brewin-1.21.1.jar", Change::Switched);
        f.now_site = "Modrinth";
        assert_eq!(f.detail(), "1.21.1 · CurseForge → Modrinth");
        assert_eq!(Change::TurnedOn.label(), "Turned on");
    }

    fn github_addon(file: &str) -> crate::instances::Addon {
        let source = crate::sources::ModSource {
            kind: crate::sources::Kind::GitHub,
            url: "watdafawx/shapewright".into(),
            pattern: "shapewright-#+neoforge-#.jar".into(),
            ..Default::default()
        };
        crate::instances::Addon {
            project_id: crate::sources::project_id(&source),
            file_id: 7,
            file_name: file.into(),
            name: "shapewright".into(),
            enabled: true,
            source: Some(source),
            ..Default::default()
        }
    }

    /// A mod from GitHub or a link says where it is from, never "CurseForge".
    #[test]
    fn a_mod_from_github_is_labelled_with_its_source() {
        let a = github_addon("shapewright-5.1.0+neoforge-1.21.1.jar");
        assert_eq!(source_label(a.project_id, "", a.source.as_ref()), "GitHub");
        // Its project id alone says it too (a note made without the entry).
        assert_eq!(source_label(a.project_id, "", None), "Link");
        assert_eq!(source_label(5, "", None), "CurseForge");
        assert_eq!(source_label(5, "abc", None), "Modrinth");
        let url = crate::sources::ModSource { kind: crate::sources::Kind::Url, ..Default::default() };
        assert_eq!(source_label(0, "", Some(&url)), "Link");
        let mut f = saved_of("shapewright-5.1.0+neoforge-1.21.1.jar", "shapewright-5.0.4+neoforge-1.21.1.jar", Change::RolledBack);
        f.src.as_mut().unwrap().project_id = a.project_id;
        f.src.as_mut().unwrap().addon = Some(a);
        f.now_site = "GitHub";
        assert_eq!(f.site(), "GitHub");
        assert_eq!(f.detail(), "5.1.0 → 5.0.4 · GitHub");
        assert_eq!(known_site("GitHub"), "GitHub");
        assert_eq!(known_site("nope"), "");
    }

    /// Files with no release dates: the versions in their names say whether
    /// a swap is an update or a roll back.
    #[test]
    fn a_github_swap_is_an_update_or_a_rollback_by_its_versions() {
        use std::cmp::Ordering::*;
        let n = |v: &str| format!("shapewright-{v}+neoforge-1.21.1.jar");
        assert_eq!(version_order(&n("5.1.0"), &n("5.0.4")), Less);
        assert_eq!(version_order(&n("5.0.4"), &n("5.1.0")), Greater);
        assert_eq!(version_order(&n("5.1.0"), &format!("{}.disabled", n("5.1.0"))), Equal);
        assert_eq!(version_order(&n("5.9.0"), &n("5.10.0")), Greater);
        assert_eq!(swap_change(&github_addon(&n("5.1.0")), &github_addon(&n("5.0.4"))), Change::RolledBack);
        assert_eq!(swap_change(&github_addon(&n("5.0.4")), &github_addon(&n("5.1.0"))), Change::Updated);
        assert_eq!(Change::RolledBack.verb(), "rolled back");
    }

    /// A version swap stays what it was when the mod is removed later; the
    /// old file's entry used to read "removed" from then on.
    #[test]
    fn a_rollback_is_still_a_rollback_after_the_mod_is_removed() {
        let root = std::env::temp_dir().join(format!("hopper-swap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let stamp = crate::time::now();
        let dir = root.join(crate::sync::BACKUP_DIR).join(stamp.to_string());
        fs::create_dir_all(&dir).unwrap();
        let (old_name, new_name) = ("shapewright-5.1.0+neoforge-1.21.1.jar", "shapewright-5.0.4+neoforge-1.21.1.jar");
        fs::write(dir.join(old_name), b"jar").unwrap();
        // A newer, unrelated folder that doesn't hold the file is skipped.
        fs::create_dir_all(root.join(crate::sync::BACKUP_DIR).join((stamp + 1).to_string())).unwrap();
        note_swap(&root, &github_addon(old_name), &github_addon(new_name));
        let v = read_verdicts(&dir);
        assert_eq!(v[old_name].change, "Rolled back");
        assert_eq!(v[old_name].now, new_name);
        assert_eq!(v[old_name].now_site, "GitHub");
        // Judged with the mod gone from the instance: the verdict wins.
        let mut f = saved_of(old_name, "", Change::Removed);
        f.src = None;
        f.now = None;
        f.restore_to = format!("mods/{old_name}");
        judge(&root, None, &v, &mut f);
        assert_eq!((f.change, f.now.as_deref(), f.now_site), (Change::RolledBack, Some(new_name), "GitHub"));
        // The same file under another name isn't a swap.
        note_swap(&root, &github_addon(old_name), &github_addon(&format!("{old_name}.disabled")));
        let _ = fs::remove_dir_all(&root);
    }

    /// A move to another Minecraft version gives mods the files made for it,
    /// often older ones: History says the mods were switched for that
    /// version, never "rolled back".
    #[test]
    fn a_minecraft_change_reads_switched_not_rolled_back() {
        let root = std::env::temp_dir().join(format!("hopper-mc-change-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let stamp = crate::time::now();
        let dir = root.join(crate::sync::BACKUP_DIR).join(stamp.to_string());
        fs::create_dir_all(&dir).unwrap();
        let (old_name, new_name) = ("shapewright-5.1.0+neoforge-1.21.1.jar", "shapewright-5.0.4+neoforge-1.21.4.jar");
        fs::write(dir.join(old_name), b"jar").unwrap();
        // A folder from before the change stays as it was.
        let before = root.join(crate::sync::BACKUP_DIR).join((stamp - 10).to_string());
        fs::create_dir_all(&before).unwrap();
        fs::write(before.join("other-2.0.jar"), b"jar").unwrap();
        note_swap(&root, &github_addon(old_name), &github_addon(new_name));
        assert_eq!(read_verdicts(&dir)[old_name].change, "Rolled back");
        let mark = McMark { to: "1.21.4".into(), to_loader: "neoforge-21.4.90".into(), from: "1.21.1".into(), from_loader: "neoforge-21.1.200".into(), ..Default::default() };
        mark_minecraft(&root, stamp as u64, &mark);
        let sets = list(&root);
        let set = sets.iter().find(|s| s.dir == dir).unwrap();
        assert_eq!(set.minecraft.as_ref(), Some(&mark));
        assert_eq!(set.files.len(), 1, "the mark isn't an entry");
        assert_eq!(set.files[0].change, Change::Switched);
        assert_eq!(set.summary(), "1 mod switched");
        assert!(sets.iter().find(|s| s.dir == before).unwrap().minecraft.is_none());
        // Whose it was names the version; Hopper Server sends it along.
        let mut mine = set.clone();
        mine.files[0].who = Some(crate::actor::Who::you());
        assert_eq!(mine.headline().as_deref(), Some("You changed Minecraft to 1.21.4"));
        mine.files[0].who = Some(crate::actor::Who::friend("Mia", "mb1", "g", ""));
        assert_eq!(mine.headline().as_deref(), Some("Mia changed Minecraft to 1.21.4"));
        assert_eq!(Set::from_json(&mine.to_json()).unwrap().minecraft.as_ref(), Some(&mark));
        // Its Undo all says where it goes back to, and what it does.
        assert_eq!(mine.undo_all_label(), "Back to 1.21.1");
        assert_eq!(mine.undo_all_hint().as_deref(), Some("Puts Minecraft 1.21.1 with NeoForge 21.1.200 back, and the mods as they were"));
        // Undo all's own putting back says so, and its Undo all goes forward again.
        let mut back = mine.clone();
        back.minecraft = Some(mark.flipped());
        assert_eq!(back.headline().as_deref(), Some("Mia put Minecraft back to 1.21.1"));
        assert_eq!(back.undo_all_label(), "Back to 1.21.4");
        // Undo all's putting the version back (and redo) swaps files the
        // same way, so it doesn't read by the files' dates either.
        let mut f = mine.files[0].clone();
        f.change = Change::RolledBack;
        f.put_back = true;
        for_minecraft(&mark.flipped(), false, &mut f);
        assert_eq!(f.change, Change::Switched);
        // A mod file it switched that reads "removed" only because the mod
        // went later, with nothing noted then (entries from before removals
        // were noted): still the switch.
        let mut f = mine.files[0].clone();
        f.src = Some(Ref { project_id: 5, file_id: 9, file_name: "a.jar".into(), sha1: String::new(), size: 0, mr_version: String::new(), mr_project: String::new(), name: "A".into(), addon: None });
        f.change = Change::Removed;
        for_minecraft(&mark, false, &mut f);
        assert_eq!(f.change, Change::Switched);
        // A removal noted when it happened stays one.
        f.change = Change::Removed;
        for_minecraft(&mark, true, &mut f);
        assert_eq!(f.change, Change::Removed);
        // A record of the same mod's new file put in by the same change (a
        // friend's apply records it) isn't a second entry, whatever the mod
        // has become since: the set-aside one says it.
        let old = github_addon(old_name);
        note_ids(&dir.join(old_name), &cand_of(&old), true);
        let a = crate::instances::Addon { file_name: new_name.into(), ..old.clone() };
        let r = crate::actor::Record { did: crate::actor::Did::Added, key: "p".into(), addon: a, who: Default::default(), batch: String::new(), via: String::new(), note: String::new(), put: false, mark: None, back: false, row: String::new() };
        fs::write(dir.join(crate::actor::RECORDS_FILE), serde_json::to_vec(&vec![r]).unwrap()).unwrap();
        let sets = history(&root);
        let set = sets.iter().find(|s| s.dir == dir).unwrap();
        assert_eq!(set.files.len(), 1, "{:?}", set.files.iter().map(|f| (&f.name, f.change)).collect::<Vec<_>>());
        assert_eq!(set.files[0].name, old_name);
        let _ = fs::remove_dir_all(&root);
    }

    /// "Use pack's" and "Bring back" after an update are part of it, so its
    /// Undo reverses them.
    #[test]
    fn a_choice_after_an_update_joins_its_entry() {
        let root = std::env::temp_dir().join(format!("hopper-join-update-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let base = root.join(crate::sync::BACKUP_DIR);
        for (when, name) in [(900, "before.toml"), (1000, "a.toml"), (1003, "b.toml")] {
            fs::create_dir_all(base.join(when.to_string())).unwrap();
            fs::write(base.join(when.to_string()).join(name), "old").unwrap();
            record(&base.join(when.to_string()), &base.join(when.to_string()).join(name), &format!("config/{name}"));
        }
        mark_pack(&root, 1000, &PackMark::new("ATM10".into(), "8.8".into()));
        fs::create_dir_all(root.join("config")).unwrap();
        fs::write(root.join("config/a.toml"), "merged").unwrap();
        fs::write(root.join("config/mine.toml"), "mine").unwrap();
        // The update kept the old a.toml already, it never touched mine.toml,
        // and gone.js isn't there.
        for rel in ["config/a.toml", "config/mine.toml", "kubejs/gone.js"] {
            join_update(&root, 1000, rel).unwrap();
        }
        let sets = history(&root);
        assert_eq!(sets.len(), 2);
        let mut back: Vec<_> = sets[0].files.iter().map(|f| f.restore_to.as_str()).collect();
        back.sort();
        assert_eq!(back, ["config/a.toml", "config/b.toml", "config/mine.toml"]);
        assert_eq!(fs::read_to_string(base.join("1003/mine.toml")).unwrap(), "mine");
        assert_eq!(sets[0].pack.as_ref().unwrap().came, ["kubejs/gone.js"]);
        assert!(sets[1].pack.is_none(), "what came before it is left alone");
        // Changed once more in the update's last second: the oldest is kept.
        fs::write(base.join("1003/2-b.toml"), "merged").unwrap();
        record(&base.join("1003"), &base.join("1003/2-b.toml"), "config/b.toml");
        let sets = history(&root);
        let b: Vec<_> = sets[0].files.iter().filter(|f| f.restore_to == "config/b.toml").collect();
        assert_eq!(b.len(), 1);
        assert!(b[0].path.ends_with("1003/b.toml"));
        let _ = fs::remove_dir_all(&root);
    }

    /// A pack update swaps a mod while the clock ticks over: the old jar is
    /// in one second's folder, the note of the new one in the next's. Still
    /// one entry, or Undo takes out the jar it just put back.
    #[test]
    fn a_swap_across_two_seconds_is_one_entry() {
        let root = std::env::temp_dir().join(format!("hopper-swap-seconds-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let base = root.join(crate::sync::BACKUP_DIR);
        let (a, b) = (base.join("1000"), base.join("1001"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        let (old_name, new_name) = ("shapewright-5.0.4+neoforge-1.21.1.jar", "shapewright-5.1.0+neoforge-1.21.1.jar");
        let old = github_addon(old_name);
        fs::write(a.join(old_name), b"jar").unwrap();
        note_ids(&a.join(old_name), &cand_of(&old), true);
        let record = |name: &str, project: u64| crate::actor::Record {
            did: crate::actor::Did::Added,
            key: format!("k{project}"),
            addon: crate::instances::Addon { file_name: name.into(), project_id: project, ..old.clone() },
            who: Default::default(),
            batch: String::new(),
            via: String::new(),
            note: String::new(),
            put: false,
            mark: None,
            back: false,
            row: String::new(),
        };
        // The same mod's new file, and a mod the pack really added.
        fs::write(b.join(crate::actor::RECORDS_FILE), serde_json::to_vec(&vec![record(new_name, old.project_id), record("brand-new-1.0.jar", 77)]).unwrap()).unwrap();
        mark_pack(&root, 1000, &PackMark::new("ATM10".into(), "8.5".into()));
        let sets = history(&root);
        assert_eq!(sets.len(), 1);
        assert_eq!(sets[0].files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["brand-new-1.0.jar", old_name]);
        let _ = fs::remove_dir_all(&root);
    }

    /// A mark from before Hopper kept what the game was on reads as the
    /// change it was; its Undo all can't put the version back and says so.
    #[test]
    fn an_old_minecraft_mark_still_reads() {
        let root = std::env::temp_dir().join(format!("hopper-mc-old-mark-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join(crate::sync::BACKUP_DIR).join("5000");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a-1.jar"), b"jar").unwrap();
        fs::write(dir.join(MINECRAFT), "1.21.4\n").unwrap();
        let set = list(&root).remove(0);
        let m = set.minecraft.clone().unwrap();
        assert_eq!((m.to.as_str(), m.can_put_back()), ("1.21.4", false));
        assert_eq!(set.undo_all_label(), "Undo all");
        assert_eq!(set.undo_all_hint().as_deref(), Some("Puts the mods back as they were. Minecraft stays on 1.21.4"));
        // A panel from before "mc" sent only the version.
        let mut v = set.to_json();
        v.as_object_mut().unwrap().remove("mc");
        assert_eq!(Set::from_json(&v).unwrap().minecraft.map(|m| m.to), Some("1.21.4".into()));
        v["minecraft"] = "".into();
        assert!(Set::from_json(&v).unwrap().minecraft.is_none());
        let _ = fs::remove_dir_all(&root);
    }

    /// Undoing an update sets the newer file aside: History still names it
    /// after the mod, not the file.
    #[test]
    fn the_file_an_undo_sets_aside_keeps_the_mods_name() {
        crate::actor::record_in_tests();
        let root = instance("undo-name");
        fs::write(root.join("mods/a.jar"), b"old").unwrap();
        let mut inst = crate::instances::load(&root).expect("instance");
        let old = inst.addons.remove(0);
        let new = crate::instances::Addon { file_id: 10, file_name: "a-2.jar".into(), ..old.clone() };
        let tmp = root.join("mods/a-2.tmp");
        fs::write(&tmp, b"new").unwrap();
        crate::install::replace_addon(&mut inst, Some(old), new, &tmp).unwrap();
        inst.save().unwrap();
        let entry = || list(&root).into_iter().flat_map(|s| s.files).next().unwrap();
        let update = entry();
        assert_eq!((update.change, update.title().as_str()), (Change::Updated, "A"));
        let mut inst = crate::instances::load(&root).unwrap();
        crate::undo::undo(&mut inst, &update).unwrap();
        let rolled = entry();
        assert_eq!((rolled.change, rolled.title().as_str()), (Change::RolledBack, "A"));
        let _ = fs::remove_dir_all(&root);
    }

    /// A jar the game held leaves later, when the instance no longer lists
    /// it: History still names the mod, as it does for a crash card's roll back.
    #[test]
    fn a_jar_set_aside_late_or_by_a_roll_back_keeps_the_mods_name() {
        let entry = |root: &Path| list(root).into_iter().flat_map(|s| s.files).find(|f| f.name == "a.jar").unwrap();
        let root = instance("held-name");
        fs::write(root.join("mods/a.jar"), b"jar").unwrap();
        let mut inst = crate::instances::load(&root).expect("instance");
        crate::locked::queue(&root, &root.join("mods/a.jar"), false).unwrap();
        inst.addons.clear();
        inst.save().unwrap();
        assert_eq!(crate::locked::flush(&root), 1);
        assert_eq!(entry(&root).title(), "A");
        let _ = fs::remove_dir_all(&root);

        // The roll back: an older copy returns, the listed jar is set aside.
        let root = instance("rolled-name");
        let old = root.join(crate::sync::BACKUP_DIR).join("5000");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("a-1.jar"), b"old").unwrap();
        record(&old, &old.join("a-1.jar"), "mods/a-1.jar");
        fs::write(root.join("mods/a.jar"), b"jar").unwrap();
        let c = crate::crashdetect::Changed { file_name: "a.jar".into(), name: "A".into(), from: String::new(), to: String::new(), when: 0, backup: old.join("a-1.jar") };
        crate::crashdetect::put_back(&root, &c).unwrap();
        assert_eq!(entry(&root).title(), "A");
        let _ = fs::remove_dir_all(&root);
    }

    /// A removal reads as one for good: the same mod added again later (a
    /// newer file) used to turn the old entry into "updated".
    #[test]
    fn a_removal_stays_a_removal_when_the_mod_comes_back_later() {
        crate::actor::record_in_tests();
        let root = instance("removed-for-good");
        fs::write(root.join("mods/a.jar"), b"jar").unwrap();
        let mut inst = crate::instances::load(&root).expect("instance");
        let a = inst.addons[0].clone();
        let aside = crate::sync::backup_into(&root, &root.join("mods/a.jar")).unwrap().unwrap();
        note_ids(&aside, &cand_of(&a), true);
        let _ = fs::remove_file(root.join("mods/a.jar"));
        inst.addons.clear();
        inst.save().unwrap();
        let entry = |root: &Path| list(root).into_iter().flat_map(|s| s.files).find(|f| f.name == "a.jar").unwrap();
        assert_eq!(entry(&root).change, Change::Removed);
        // Added again, a newer file of the same mod.
        fs::write(root.join("mods/a-2.jar"), b"jar2").unwrap();
        inst.addons.push(crate::instances::Addon { file_id: 10, file_name: "a-2.jar".into(), ..a.clone() });
        inst.save().unwrap();
        let f = entry(&root);
        assert_eq!((f.change, f.now.as_deref()), (Change::Removed, None));
        let _ = fs::remove_dir_all(&root);
    }

    /// A removal that a friend's change later undid (the very same file is
    /// back, on as before) is still the removal; it used to read "switched".
    #[test]
    fn a_removal_whose_file_came_back_unchanged_still_reads_removed() {
        let root = instance("came-back");
        fs::write(root.join("mods/a.jar"), b"jar").unwrap();
        let inst = crate::instances::load(&root).expect("instance");
        let mut f = saved_of("a.jar", "a.jar", Change::Removed);
        if let Some(r) = f.src.as_mut() {
            r.project_id = 5;
            r.file_id = 9;
        }
        f.restore_to = "mods/a.jar".into();
        judge(&root, Some(&inst), &Default::default(), &mut f);
        assert_eq!(f.change, Change::Removed);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_undone_update_reads_rolled_back_and_other_undos_put_back() {
        // Undo of an update: the newer file it set aside is judged against
        // the older one now in the instance.
        let mut f = saved_of("brewin-1.21.2.jar", "brewin-1.21.1.jar", Change::RolledBack);
        assert_eq!(f.verb(), "rolled back");
        f.put_back = true;
        assert_eq!(f.verb(), "rolled back");
        // Any other undo still reads put back, a plain change its own verb.
        f.change = Change::Switched;
        assert_eq!(f.verb(), "put back");
        f.put_back = false;
        assert_eq!(f.verb(), "switched");
    }

    #[cfg(windows)]
    #[test]
    fn restoring_history_cancels_a_held_jars_removal() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = instance("restore-held");
        let jar = root.join("mods/a.jar");
        fs::write(&jar, b"old jar").unwrap();
        crate::sync::backup_into(&root, &jar).unwrap();
        let saved = list(&root).remove(0).files.remove(0);
        fs::write(&jar, b"current jar").unwrap();
        let held = fs::OpenOptions::new().read(true).share_mode(1 | 2).open(&jar).unwrap();
        crate::install::move_out(&root, &jar, false).unwrap();
        assert_eq!(crate::locked::list(&root).len(), 1);
        let back = restore(&root, &saved).unwrap();
        assert_eq!(fs::read(&back).unwrap(), b"old jar");
        assert!(crate::locked::list(&root).is_empty(), "History restore must cancel the pending removal");
        drop(held);
        assert_eq!(crate::locked::flush(&root), 0);
        assert_eq!(fs::read(&jar).unwrap(), b"current jar");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn lists_and_restores() {
        let root = std::env::temp_dir().join(format!("hopper-backups-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("resourcepacks")).unwrap();
        fs::create_dir_all(root.join("mods")).unwrap();
        // A pack removed now (recorded), a mod removed earlier (guessed).
        fs::write(root.join("resourcepacks/Bare Bones.zip"), "zip").unwrap();
        let saved = crate::sync::backup_into(&root, &root.join("resourcepacks/Bare Bones.zip")).unwrap().unwrap();
        let old = root.join(crate::sync::BACKUP_DIR).join("1000");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("jei.jar"), "jar").unwrap();

        let sets = list(&root);
        assert_eq!(sets.len(), 2);
        assert_eq!(sets[0].files[0].restore_to, "resourcepacks/Bare Bones.zip");
        assert_eq!(sets[1].files[0].restore_to, "mods/jei.jar");

        let back = restore(&root, &sets[0].files[0]).unwrap();
        assert_eq!(back, root.join("resourcepacks/Bare Bones.zip"));
        assert!(!saved.exists());
        // Its emptied backup folder went with it.
        assert_eq!(list(&root).len(), 1);

        // Something already there stays; the restored copy gets a new name.
        fs::write(root.join("mods/jei.jar"), "newer").unwrap();
        let back = restore(&root, &list(&root)[0].files[0]).unwrap();
        assert_eq!(back, root.join("mods/jei (restored).jar"));
        assert_eq!(fs::read_to_string(root.join("mods/jei.jar")).unwrap(), "newer");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn one_pack_update_is_one_set() {
        let root = std::env::temp_dir().join(format!("hopper-backups-pack-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let base = root.join(crate::sync::BACKUP_DIR);
        // Yours before the update, three folders of the update, yours after.
        for (when, name) in [(900, "mine.toml"), (1000, "a.toml"), (1003, "b.toml"), (1009, "c.toml"), (1100, "later.toml")] {
            let d = base.join(when.to_string()).join("config");
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join(name), "x").unwrap();
        }
        // A mod it removed, set aside in the middle of it.
        fs::create_dir_all(base.join("1003").join("mods")).unwrap();
        fs::write(base.join("1003").join("mods").join("zzz-1.0.jar"), "j").unwrap();
        let atm = PackMark::new("All the Mods 10".into(), "1.80.0".into());
        mark_pack(&root, 1000, &atm);
        // The later change isn't part of it.
        fs::remove_file(base.join("1100").join(PACK)).unwrap();
        let sets = history(&root);
        assert_eq!(sets.iter().map(|s| s.files.len()).collect::<Vec<_>>(), [1, 4, 1]);
        // The badge counts the rows, not the folders.
        assert_eq!(count_since(&root, 0), (3, 1100));
        assert_eq!(count_since(&root, 1003), (2, 1100));
        assert_eq!(sets[1].when, 1009);
        assert_eq!(sets[1].pack.as_ref(), Some(&atm));
        assert!(sets[0].pack.is_none() && sets[2].pack.is_none());
        // Mods first, then the configs by name.
        let (mods, rest) = sets[1].pack_parts();
        let names = |ix: &[usize]| ix.iter().map(|&j| sets[1].files[j].name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&mods), ["zzz-1.0.jar"]);
        assert_eq!(names(&rest), ["a.toml", "b.toml", "c.toml"]);
        assert_eq!(sets[1].pack_counts(), [(Change::Removed, 1)]);
        // The marks aren't entries, and Hopper Server sends the pack along.
        assert!(!sets[1].files.iter().any(|f| f.name.starts_with('.')));
        let j = sets[1].to_json();
        assert_eq!(Set::from_json(&j).unwrap().pack, Some(atm));
        assert_eq!(j["parts"]["rest_label"], "3 configs");
        assert_eq!(j["counts"][0]["verb"], "removed");
        assert!(sets[0].to_json()["parts"].is_null());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_pack_mark_keeps_the_record_before_and_old_marks_still_load() {
        let root = std::env::temp_dir().join(format!("hopper-backups-pack-mark-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (a, b) = (root.join(crate::sync::BACKUP_DIR).join("1000"), root.join(crate::sync::BACKUP_DIR).join("1001"));
        fs::create_dir_all(a.join("config")).unwrap();
        fs::create_dir_all(b.join("config")).unwrap();
        let before = PackBefore {
            pack: Some(crate::instances::PackRef { project_id: 7, file_id: 100, version: "1.80.0".into(), ..Default::default() }),
            loader: "neoforge-21.1.256".into(),
            game_version: "1.21.1".into(),
            ..Default::default()
        };
        let m = PackMark { before: Some(before), file_id: 200, ..PackMark::new("ATM".into(), "1.81.0".into()) };
        mark_pack(&root, 1000, &m);
        assert_eq!(read_pack(&a), Some(m.clone()));
        assert_eq!(m.words(), ("Updated pack", "to"));
        let again = PackMark { file_id: 100, ..m.clone() };
        assert_eq!(again.words(), ("Reinstalled pack", "at"));
        assert_eq!(PackMark { undone: true, ..again }.words(), ("Undid reinstall of pack", "at"));
        // A mark an older Hopper wrote has only a name and a version.
        fs::write(b.join(PACK), br#"{"name":"ATM","version":"1.79.0"}"#).unwrap();
        let old = read_pack(&b).unwrap();
        assert_eq!((old.name.as_str(), old.version.as_str()), ("ATM", "1.79.0"));
        assert!(old.before.is_none() && old.file_id == 0 && !old.undone);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn pack_update_copies_go_back_to_their_folder() {
        let root = std::env::temp_dir().join(format!("hopper-backups-pu-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join(crate::sync::BACKUP_DIR).join("1000").join("pack-update").join("config");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.json"), "mine").unwrap();
        let sets = list(&root);
        assert_eq!(sets[0].files[0].restore_to, "config/a.json");
        let back = restore(&root, &sets[0].files[0]).unwrap();
        assert_eq!(back, root.join("config/a.json"));
        // A server's update keeps them under its own folder name.
        let dir = root.join(crate::sync::BACKUP_DIR).join("2000").join("server-pack-update").join("config");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("b.json"), "the server's").unwrap();
        let sets = list(&root);
        let b = sets.iter().flat_map(|s| &s.files).find(|f| f.name == "b.json").unwrap();
        assert_eq!(b.restore_to, "config/b.json");
        assert_eq!(restore(&root, b).unwrap(), root.join("config/b.json"));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn set_json_round_trip() {
        let src: Ref = serde_json::from_value(serde_json::json!({
            "project_id": 7, "file_id": 9, "file_name": "jei-1.2.jar", "sha1": "", "size": 5, "name": "JEI",
        }))
        .unwrap();
        let set = Set {
            dir: PathBuf::from("x"),
            when: 1_700_000_000,
            files: vec![Saved {
                path: PathBuf::from("jei-1.2.jar"),
                name: "jei-1.2.jar".into(),
                size: 5,
                restore_to: "mods/jei-1.2.jar".into(),
                download: true,
                src: Some(src),
                change: Change::Updated,
                now: Some("jei-1.3.jar".into()),
                now_site: "CurseForge",
                reason: "Clean update".into(),
                who: Some(crate::actor::Who::friend("Mia", "mb1", "", "")),
                batch: "b1".into(),
                via: String::new(),
                put_back: false,
                record: None,
                mark: None,
                row: RowState::default(),
            }],
            pack: None,
            minecraft: None,
            live: SetLive::default(),
        };
        let back = Set::from_json(&set.to_json()).unwrap();
        assert_eq!(back.when, set.when);
        assert_eq!(back.files, set.files.iter().map(|f| Saved { path: PathBuf::from(&f.name), ..f.clone() }).collect::<Vec<_>>());
        assert_eq!(back.files[0].detail(), set.files[0].detail());
        // Every label reads back as itself.
        for c in [Change::Removed, Change::Updated, Change::RolledBack, Change::Switched, Change::TurnedOn, Change::TurnedOff, Change::Edited, Change::Replaced] {
            assert_eq!(Change::from_label(c.label()), c);
        }
    }
}
