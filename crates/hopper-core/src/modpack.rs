//! Installing and updating CurseForge modpacks, and exporting an instance as one.

use crate::cf;
use crate::install::addon_from;
use crate::instances::{Addon, Instance, LaunchSettings, PackManifest, PackRef, folder_for_class};
use crate::jobs::{Job, Unit};
use anyhow::Context;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const PARALLEL_DOWNLOADS: usize = 8;

/// A pack install or update downloads here first; files move into the
/// instance only once every download worked.
const STAGING_DIR: &str = ".hopper-staging";

/// Files the last pack install or update could not download, as JSON
/// (see [`pending_downloads`]).
pub const PENDING_FILE: &str = ".hopper-pending.json";

fn cache_dir() -> PathBuf {
    // Tests never read or write the player's packs.
    if cfg!(test) {
        return std::env::temp_dir().join("hopper-test-packs");
    }
    crate::paths::dirs()
        .map(|d| d.cache_dir().join("packs"))
        .unwrap_or_else(|| std::env::temp_dir().join("hopper-packs"))
}

fn downloads_dir() -> Option<PathBuf> {
    directories::UserDirs::new().and_then(|u| u.download_dir().map(Path::to_path_buf))
}

/// Picks a free folder name under `root`.
fn unique_dir(root: &Path, name: &str) -> PathBuf {
    let base = Instance::folder_name(name);
    let mut dir = root.join(&base);
    let mut n = 2;
    while dir.exists() {
        if discard_interrupted(&dir).is_ok() {
            break;
        }
        dir = root.join(format!("{base} ({n})"));
        n += 1;
    }
    dir
}

const INSTALL_MARKER: &str = ".hopper-installing";

/// A killed process drops its file lock but leaves the marker. Only reclaim
/// a staging-only install. Never remove the instance directory recursively.
fn discard_interrupted(dir: &Path) -> std::io::Result<()> {
    let marker = dir.join(INSTALL_MARKER);
    let mut file = fs::File::options().read(true).write(true).open(&marker)?;
    file.try_lock()?;
    let mut tag = [0; 16];
    file.read_exact(&mut tag)?;
    if &tag != b"hopper-install-1" || !dir.symlink_metadata()?.is_dir() || !marker.symlink_metadata()?.is_file() {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let stage = dir.join(STAGING_DIR);
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path != marker && path != stage {
            return Err(std::io::ErrorKind::DirectoryNotEmpty.into());
        }
    }
    if stage.try_exists()? {
        if !stage.symlink_metadata()?.is_dir() {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        fs::remove_dir_all(stage)?;
    }
    fs::remove_file(marker)?;
    drop(file);
    fs::remove_dir(dir)
}

/// Creates `dir` (which must not exist yet) and fills it with `f`. When
/// `f` fails the folder is removed again, so a failed install leaves no
/// half-made instance behind. A folder this call did not create is never
/// touched.
fn in_new_folder<T>(dir: &Path, f: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
    if let Some(p) = dir.parent() {
        fs::create_dir_all(p)?;
    }
    fs::create_dir(dir).with_context(|| format!("creating {}", dir.display()))?;
    // A new instance's first mods aren't changes for History.
    let _quiet = crate::actor::quiet(dir);
    let marker = dir.join(INSTALL_MARKER);
    let r = (|| {
        let mut file = fs::File::create_new(&marker)?;
        file.try_lock()?;
        file.write_all(b"hopper-install-1")?;
        f()
    })();
    if r.is_ok() {
        let _ = fs::remove_file(marker);
    }
    if r.is_err()
        && let Err(e) = fs::remove_dir_all(dir)
    {
        log::warn!("could not remove {}: {e}", dir.display());
    }
    r
}

/// What a pack update does with its override files (paths relative to the
/// instance, with `/`). `None` in the functions below writes them all.
#[derive(Clone, Debug, Default)]
pub struct Overrides {
    /// Files left as they are (you changed them, the pack didn't, or you
    /// chose to keep yours).
    pub skip: HashSet<String>,
    /// Files the pack no longer ships and you never changed.
    pub remove: Vec<String>,
    /// Files replaced although you changed them; backed up first.
    pub backup: Vec<String>,
    /// Contents to write instead of the pack's (merged files).
    pub write: Vec<(String, Vec<u8>)>,
    /// Pack files (jars in mods/, packs) written as `<name>.disabled`: you
    /// turned that mod off and keep it off.
    pub disable: HashSet<String>,
    /// Pack projects you turned off and chose to turn on with this update.
    pub enable: HashSet<u64>,
    /// Pack mods you removed that stay out: "r:<project>" (CurseForge) or
    /// "rp:<path>" (Modrinth).
    pub leave_out: HashSet<String>,
    /// Pack mods you updated yourself that keep your file.
    pub keep_mine: HashSet<u64>,
    /// Mods the pack drops that you keep (file names, lower case): one of
    /// your mods needs them. They become yours.
    pub keep_dropped: HashSet<String>,
    /// A clean update: History marks what it set aside "by Clean update".
    pub clean: bool,
    /// "Wipe my changes": mods and packs you added leave too
    /// ([`crate::packdiff::UpdatePlan::wipe_decisions`]).
    pub wipe: bool,
    /// Mods kept only on this PC ([`crate::groupkey::addon_key`]), for an
    /// update a follow brings: left as they are, and kept out when removed.
    pub only_here: HashSet<String>,
    /// Files you edited where your copy (or your settings put into the
    /// pack's) stays: the paired server gets them too when it is
    /// updated to this version ([`crate::server_pack_update::note_picks`]).
    pub carry: Vec<String>,
}

impl Overrides {
    /// A mod kept only on this PC, which this update leaves alone.
    fn leaves(&self, a: &Addon) -> bool {
        !self.only_here.is_empty() && self.only_here.contains(&crate::groupkey::addon_key(a))
    }
}

fn leaves(overrides: Option<&Overrides>, a: &Addon) -> bool {
    overrides.is_some_and(|o| o.leaves(a))
}

/// A pack mod you updated yourself that keeps your file.
fn keeps_mine(overrides: Option<&Overrides>, project: u64) -> bool {
    overrides.is_some_and(|o| o.keep_mine.contains(&project))
}

/// A pack project kept only on this PC.
fn leaves_project(overrides: Option<&Overrides>, project: u64) -> bool {
    overrides.is_some_and(|o| o.only_here.contains(&format!("p:{project}")))
}

/// Pack mods leaving with an update that you chose to keep (see
/// [`Overrides::keep_dropped`]): no longer the pack's, so later updates
/// leave them alone.
fn adopt_kept(inst: &mut Instance, overrides: Option<&Overrides>) {
    let Some(o) = overrides.filter(|o| !o.keep_dropped.is_empty()) else { return };
    for a in inst.addons.iter_mut() {
        if a.from_pack && o.keep_dropped.contains(&a.file_name.to_lowercase()) {
            a.from_pack = false;
        }
    }
}

// ── files a pack wants that could not be downloaded ─────────────────

/// A pack file Hopper could not download, usually because the author only
/// allows downloads from the CurseForge website. Kept in the instance's
/// [`PENDING_FILE`] until the next pack install or update of it.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Pending {
    /// The project's name, or the file name when the project is unknown.
    pub name: String,
    pub file_name: String,
    /// Folder under the instance it belongs in, e.g. "mods".
    pub folder: String,
    /// 0 when unknown (Modrinth pack files).
    pub project_id: u64,
    pub file_id: u64,
    /// Where to download it by hand.
    pub url: String,
    /// Why Hopper could not.
    pub reason: String,
    /// Size and SHA-1 (lower-case hex) when known, to recognise the file in
    /// Downloads even when the browser renamed it.
    pub size: u64,
    pub sha1: String,
    /// The instance's entry for it once it's in place.
    pub addon: Option<crate::instances::Addon>,
    /// For a file the instance doesn't track (a pack in Paxi's or another
    /// loader's folder): the old file in `folder` it replaces, which goes
    /// to the instance's backups when the new one is in place.
    pub replaces: String,
    /// The action that asked for it (a follow, an update run, a group's
    /// change), so the file lands as part of that action in History however
    /// late it arrives. None: the player's own add.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asked: Option<crate::actor::Asked>,
    /// The mod it came along with (a dependency of an install), so History
    /// says "added with X" when it lands.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub via: String,
}

/// Tells the waiting files of `project` in the instance at `root` that
/// `asked` wants them, unless an action already did: for a request made where
/// no action was known (a group's download, which runs before its records).
pub fn ask_for(root: &Path, project: u64, asked: &crate::actor::Asked) -> anyhow::Result<()> {
    let _one = pending_lock();
    let mut list: Vec<Pending> = fs::read(root.join(PENDING_FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let mut changed = false;
    for p in list.iter_mut().filter(|p| p.project_id == project && p.asked.is_none()) {
        p.asked = Some(asked.clone());
        changed = true;
    }
    if changed { write_pending(root, &list) } else { Ok(()) }
}

/// Notes on each of `list` which action asks for it now (see
/// [`crate::actor::asked_by`]). One asked outside any action (a retry, or
/// finishing a pack) keeps what its older entry in `old` said, so the
/// request stays the first one's until the file is in or dismissed.
fn stamp_asked(root: &Path, list: &mut [Pending], old: &[Pending]) {
    for p in list {
        let key = match &p.addon {
            Some(a) => crate::groupkey::addon_key(a),
            None if p.project_id != 0 => format!("p:{}", p.project_id),
            None => String::new(),
        };
        let carried = p.asked.take();
        let before = old.iter().find(|o| o.file_name == p.file_name || (p.project_id != 0 && o.project_id == p.project_id));
        p.asked = crate::actor::asked_by(root, &key, &p.file_name).or_else(|| before.and_then(|o| o.asked.clone())).or(carried);
        let via = crate::actor::via_of(root, &p.file_name);
        if !via.is_empty() {
            p.via = via;
        } else if p.via.is_empty() {
            p.via = before.map(|o| o.via.clone()).unwrap_or_default();
        }
    }
}

/// Files the last pack install or update of `inst` could not download.
/// Empty when everything arrived.
pub fn pending_downloads(inst: &Instance) -> Vec<Pending> {
    fs::read(inst.root.join(PENDING_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// The website pages of the files still to download into the instance at
/// `root` (for Hopper's download window).
pub fn pending_urls_at(root: &Path) -> Vec<String> {
    fs::read(root.join(PENDING_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice::<Vec<Pending>>(&b).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|p| p.url)
        .filter(|u| !u.is_empty())
        .collect()
}

/// Forgets the pending downloads (the user dealt with them).
pub fn clear_pending(inst: &Instance) -> anyhow::Result<()> {
    clear_pending_at(&inst.root)
}

fn clear_pending_at(root: &Path) -> anyhow::Result<()> {
    match fs::remove_file(root.join(PENDING_FILE)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// Adds files to download by hand to an instance's list (a file already
/// listed — or an older pending file of the same project — is replaced).
pub fn add_pending(root: &Path, more: &[Pending]) -> anyhow::Result<()> {
    let _one = pending_lock();
    let mut list: Vec<Pending> = fs::read(root.join(PENDING_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let mut more = more.to_vec();
    stamp_asked(root, &mut more, &list);
    list.retain(|p| {
        !more.iter().any(|m| m.file_name == p.file_name || (m.project_id != 0 && m.project_id == p.project_id))
    });
    list.extend(more);
    write_pending(root, &list)
}

/// Drops pending browser-download entries for `projects` (e.g. a mod the
/// group removed before it was downloaded). Returns true when any entry went.
pub fn remove_pending_projects(root: &Path, projects: &[u64]) -> anyhow::Result<bool> {
    if projects.is_empty() || !root.join(PENDING_FILE).is_file() {
        return Ok(false);
    }
    let _one = pending_lock();
    let mut list: Vec<Pending> = fs::read(root.join(PENDING_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let before = list.len();
    list.retain(|p| p.project_id == 0 || !projects.contains(&p.project_id));
    if list.len() == before {
        return Ok(false);
    }
    write_pending(root, &list)?;
    Ok(true)
}

/// The copy of `p` in `dir` (the user's Downloads): the same name, or the
/// browser's renamed copy ("name (1).jar"), and when the size and SHA-1 are
/// known, only a file that matches them. Half-written downloads
/// (.crdownload, .part, .tmp) never match.
pub fn find_download(p: &Pending, dir: &Path) -> Option<PathBuf> {
    let (stem, ext) = match p.file_name.rsplit_once('.') {
        Some((s, e)) => (s.to_string(), format!(".{e}")),
        None => (p.file_name.clone(), String::new()),
    };
    let renamed = |n: &str| {
        // "name (1).jar", "name(2).jar", "name - Copy.jar"
        n.strip_prefix(&stem)
            .and_then(|r| r.strip_suffix(&ext))
            .is_some_and(|mid| {
                let m = mid.trim();
                m == "- Copy"
                    || (m.starts_with('(') && m.ends_with(')') && m[1..m.len() - 1].chars().all(|c| c.is_ascii_digit()))
            })
    };
    let mut candidates: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            (n == p.file_name || renamed(&n)).then(|| e.path())
        })
        .collect();
    // The exact name first.
    candidates.sort_by_key(|c| c.file_name().is_none_or(|n| n.to_string_lossy() != p.file_name));
    candidates.into_iter().find(|c| {
        let Ok(m) = fs::metadata(c) else { return false };
        if p.size > 0 && m.len() != p.size {
            return false;
        }
        if p.sha1.is_empty() {
            return p.size == 0 || m.len() == p.size;
        }
        fs::read(c).is_ok_and(|b| crate::modrinth::sha1(&b).eq_ignore_ascii_case(&p.sha1))
    })
}

/// Pending files of `inst` that are now in `dir` (Downloads).
pub fn ready_downloads(inst_root: &Path, dir: &Path) -> Vec<(Pending, PathBuf)> {
    let list: Vec<Pending> = fs::read(inst_root.join(PENDING_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    list.into_iter()
        .filter_map(|p| {
            let at = find_download(&p, dir)?;
            Some((p, at))
        })
        .collect()
}

/// Moves pending files the user downloaded into the instance: each goes in
/// its folder (replacing that project's old file), gets its entry, leaves
/// the pending list and is deleted from Downloads. Returns the names placed.
pub fn place_downloads(inst: &mut Instance, dir: &Path) -> anyhow::Result<Vec<String>> {
    let _edit = crate::instances::edit_lock(&inst.root);
    let ready = ready_downloads(&inst.root, dir);
    let mut placed = Vec::new();
    // Each file lands as part of the action that asked for it (a follow, an
    // update run), saved under that action's name and batch, however long
    // after it ended the file came. One save per action: History reads who
    // did what when the instance is saved.
    let mut actions: Vec<Option<crate::actor::Asked>> = Vec::new();
    for (p, _) in &ready {
        if !actions.contains(&p.asked) {
            actions.push(p.asked.clone());
        }
    }
    for action in actions {
        let _lands = action.as_ref().map(|a| crate::actor::arrive(&inst.root, a));
        // An Undo's file: the mod's "Only on this PC" mark goes back with it.
        if let Some(m) = action.as_ref().and_then(|a| a.mark.as_ref()) {
            crate::onlyhere::put_mark_back(inst, m);
        }
        place_ready(inst, ready.iter().filter(|(p, _)| p.asked == action), &mut placed)?;
    }
    Ok(placed)
}

/// [`place_downloads`] for the files of one action.
fn place_ready<'a>(inst: &mut Instance, ready: impl Iterator<Item = &'a (Pending, PathBuf)>, placed: &mut Vec<String>) -> anyhow::Result<()> {
    let ready: Vec<&(Pending, PathBuf)> = ready.collect();
    for (p, at) in ready.iter().copied() {
        let folder = if p.folder.is_empty() { "mods" } else { p.folder.as_str() };
        // A loose pack that was switched off lands off.
        let landed = crate::pack_follow::landing_name((p.addon.is_none() && !p.replaces.is_empty()).then_some(p.replaces.as_str()), &p.file_name);
        let dest = inst.root.join(folder).join(&landed);
        crate::actor::via(&p.file_name, &p.via);
        fs::create_dir_all(dest.parent().unwrap_or(&inst.root))?;
        // Copy first: Downloads is often another drive.
        let tmp = dest.with_extension("hopper-tmp");
        fs::copy(at, &tmp).with_context(|| format!("copying {}", at.display()))?;
        match &p.addon {
            Some(a) => {
                let old = crate::install::take_old(inst, |o| o.project_id == a.project_id && a.project_id != 0)?;
                let mut new = a.clone();
                new.file_name = p.file_name.clone();
                // History's Undo asked for it, and it takes no other's place.
                let back = (old.is_none() && p.asked.as_ref().is_some_and(|a| a.undo)).then(|| new.clone());
                crate::install::replace_addon(inst, old, new, &tmp)?;
                if let Some(a) = back {
                    crate::actor::note_put_back(&inst.root, &inst.addon_path(&a), Some(&a));
                }
            }
            None => {
                fs::rename(&tmp, &dest)?;
                retire_replaced(&inst.root, folder, p, &landed)?;
            }
        }
        let _ = fs::remove_file(&tmp);
        // Ours now: the copy in Downloads goes.
        let _ = fs::remove_file(at);
        placed.push(p.name.clone());
    }
    if !ready.is_empty() {
        let one = pending_lock();
        let left: Vec<Pending> = pending_downloads(inst)
            .into_iter()
            .filter(|p| !ready.iter().any(|(r, _)| r.file_name == p.file_name))
            .collect();
        write_pending(&inst.root, &left)?;
        drop(one);
        inst.save()?;
    }
    Ok(())
}

/// Puts the instance's pending files in place from `dirs` as they land,
/// until none is left or `still_coming` says the rest won't come (the
/// download window gave up on them, or the player closed it). For work
/// that needs those files before it goes on: a server that updates with
/// its instance must get the website-only mods too. Returns the files
/// still missing.
pub fn place_fetched(
    inst: &mut Instance,
    dirs: &[PathBuf],
    still_coming: &dyn Fn(&[Pending]) -> bool,
    job: &Job,
    tick: Duration,
) -> anyhow::Result<Vec<Pending>> {
    loop {
        for d in dirs {
            place_downloads(inst, d)?;
        }
        let left = pending_downloads(inst);
        if left.is_empty() || job.is_cancelled() || !still_coming(&left) {
            return Ok(left);
        }
        std::thread::sleep(tick);
    }
}

/// Moves the old file a loose pending file replaces (see
/// [`Pending::replaces`]) into the instance's backups, once the new one is
/// in its folder as `landed`. Nothing to do when it has that name (just
/// overwritten) or is gone. What lists the old file as on follows to the new.
fn retire_replaced(root: &Path, folder: &str, p: &Pending, landed: &str) -> anyhow::Result<()> {
    let old = p.replaces.as_str();
    if old.is_empty() || old == landed || !plain_file_name(old) {
        return Ok(());
    }
    crate::pack_follow::follow(root, folder, old, landed);
    let at = root.join(folder).join(old);
    if at.exists() {
        // A running game holding it: it leaves when the game lets go.
        if let Err(e) = crate::sync::backup_into(root, &at) {
            if !crate::locked::is_locked(&e) {
                return Err(e);
            }
            crate::locked::queue(root, &at, false)?;
        }
        let on = |file_name: &str| crate::instances::Addon { file_name: file_name.into(), project_id: p.project_id, ..Default::default() };
        crate::backups::note_swap(root, &on(old), &on(landed));
    }
    Ok(())
}

/// The user's Downloads folder.
pub fn user_downloads() -> Option<PathBuf> {
    downloads_dir()
}

/// Where Hopper's own download window saves website-only files, for the
/// download watcher to put in place like files from Downloads.
pub fn fetch_dir() -> Option<PathBuf> {
    crate::paths::dirs().map(|d| d.data_dir().join("fetched"))
}

/// The folders pending files can land in: Hopper's download window's, then
/// the user's Downloads.
pub fn landing_dirs() -> Vec<PathBuf> {
    fetch_dir().into_iter().chain(downloads_dir()).collect()
}

/// The download pages of `pending` files that Hopper's download window
/// should open by itself, because a group change brought them in and the
/// player already said yes to the group's changes. Each page once per run
/// of the app (`tried` holds the ones already opened): a page that didn't
/// come waits for the player's Retry instead of opening again on every
/// check. Files with no page are left to the "Download by hand" list.
pub fn pages_to_fetch(pending: &[Pending], tried: &std::collections::HashSet<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for p in pending {
        let url = p.url.trim();
        if url.is_empty() || tried.contains(url) || out.iter().any(|u| u == url) {
            continue;
        }
        out.push(url.to_string());
    }
    out
}

/// Held while the pending list is read and written back: installs running at
/// once find website-only files together.
fn pending_lock() -> std::sync::MutexGuard<'static, ()> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner())
}

fn write_pending(root: &Path, pending: &[Pending]) -> anyhow::Result<()> {
    if pending.is_empty() {
        return clear_pending_at(root);
    }
    let tmp = root.join(format!("{PENDING_FILE}.tmp"));
    fs::write(&tmp, serde_json::to_vec_pretty(pending)?)?;
    fs::rename(&tmp, root.join(PENDING_FILE))?;
    Ok(())
}

/// Makes `pending` the instance's list after a pack install or update,
/// each file noting the action that asks for it ([`stamp_asked`]).
fn set_pending(root: &Path, mut pending: Vec<Pending>) -> anyhow::Result<()> {
    let _one = pending_lock();
    let old = fs::read(root.join(PENDING_FILE)).ok().and_then(|b| serde_json::from_slice::<Vec<Pending>>(&b).ok()).unwrap_or_default();
    stamp_asked(root, &mut pending, &old);
    write_pending(root, &pending)
}

fn note_pending(job: &Job, pending: &[Pending]) {
    // Files with a page are on the task's website list already (see
    // [`Job::web_file`]); the others have no page to open, so they say why.
    for p in pending.iter().filter(|p| p.url.is_empty()) {
        job.note(format!("{} didn't download: {}", p.file_name, p.reason));
    }
}

// ── the pack download cache ──────────────────────────────────────────

/// `true` when `path` is in the cache; marks it used now, for pruning.
fn cache_hit(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    if let Ok(f) = fs::File::options().write(true).open(path) {
        let _ = f.set_modified(std::time::SystemTime::now());
    }
    true
}

/// [`cache_hit`] for a file that must be `expect`, what the site says the
/// download is: a cached copy that isn't (damaged or swapped on disk) is
/// deleted, so the caller downloads it again and never uses it.
fn checked_cache_hit(path: &Path, expect: &cf::Expect, job: &Job) -> anyhow::Result<bool> {
    let Ok(md) = fs::metadata(path) else { return Ok(false) };
    if md.is_file() && (expect.len == 0 || md.len() == expect.len) {
        if expect.sha1.is_empty() {
            return Ok(cache_hit(path));
        }
        job.detail("Checking the saved pack file");
        if crate::backups::sha1_of(path).is_ok_and(|h| h.eq_ignore_ascii_case(&expect.sha1)) {
            return Ok(cache_hit(path));
        }
    }
    log::warn!("{} isn't the file the site lists; downloading it again", path.display());
    fs::remove_file(path).context("The saved copy of this pack is damaged and Hopper couldn't delete it. Close other apps that may be using it and try again.")?;
    Ok(false)
}

/// Frees the pack download cache: files unused for longer than `max_age`
/// go, then the least recently used until the rest fits in `keep_bytes`.
/// Files in use are skipped. Returns the bytes freed.
pub fn prune_pack_cache(keep_bytes: u64, max_age: Option<Duration>) -> anyhow::Result<u64> {
    prune_dir(&cache_dir(), keep_bytes, max_age, std::time::SystemTime::now())
}

/// Drops cached packs not used for `days` days (0 keeps them all).
/// Returns the bytes freed.
pub fn prune_packs_older_than(days: u32) -> u64 {
    if days == 0 {
        return 0;
    }
    let age = Duration::from_secs(u64::from(days) * 86_400);
    match prune_pack_cache(u64::MAX, Some(age)) {
        Ok(n) => {
            if n > 0 {
                log::info!("pack cache: freed {} (unused for {days} days)", crate::instance_ops::human_bytes(n));
            }
            n
        }
        Err(e) => {
            log::warn!("pack cache: {e:#}");
            0
        }
    }
}

/// How many packs are cached and the bytes they take.
pub fn pack_cache_stats() -> (usize, u64) {
    let f = cache_files(&cache_dir());
    (f.len(), f.iter().map(|f| f.1).sum())
}

/// Bytes the pack download cache takes.
pub fn pack_cache_size() -> u64 {
    cache_files(&cache_dir()).iter().map(|f| f.1).sum()
}

/// (path, bytes, last used) of the cached packs, oldest first.
fn cache_files(dir: &Path) -> Vec<(PathBuf, u64, std::time::SystemTime)> {
    let mut files: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().ends_with(".hopper-part"))
        .filter_map(|e| {
            let md = e.metadata().ok().filter(|m| m.is_file())?;
            Some((e.path(), md.len(), md.modified().ok()?))
        })
        .collect();
    files.sort_by_key(|f| f.2);
    files
}

fn prune_dir(
    dir: &Path,
    keep_bytes: u64,
    max_age: Option<Duration>,
    now: std::time::SystemTime,
) -> anyhow::Result<u64> {
    let files = cache_files(dir);
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    let mut freed = 0;
    for (path, len, used) in files {
        let stale = max_age.is_some_and(|a| now.duration_since(used).unwrap_or_default() > a);
        if !stale && total <= keep_bytes {
            continue;
        }
        if fs::remove_file(&path).is_ok() {
            total -= len;
            freed += len;
        }
    }
    Ok(freed)
}

/// Gets a website-only file from its CurseForge page into a folder and
/// says whether every file came, reporting each step of the window to the
/// callback. The desktop app sets one (its WebView2 download window); the
/// server panel has none.
pub type WebsiteFetcher = dyn Fn(&Path, &str, &dyn Fn(crate::webfetch::Event)) -> bool + Send + Sync;

static WEBSITE_FETCHER: std::sync::OnceLock<Box<WebsiteFetcher>> = std::sync::OnceLock::new();

/// Lets website-only pack zips download through `f` instead of stopping
/// with [`cf::WebsiteOnly`]. Set once, at startup.
pub fn set_website_fetcher(f: Box<WebsiteFetcher>) {
    let _ = WEBSITE_FETCHER.set(f);
}

/// Whether website-only files can be fetched here.
pub fn can_fetch_from_website() -> bool {
    WEBSITE_FETCHER.get().is_some()
}

/// Gets the file `name` on CurseForge page `url` through the website fetcher into
/// `dir`, checks it against `expect` and moves it to `dest`. `Ok(false)`
/// when there's no fetcher or the page gave no file.
pub fn fetch_from_website(url: &str, name: &str, dir: &Path, expect: &cf::Expect, dest: &Path, job: &Job) -> anyhow::Result<bool> {
    let Some(fetch) = WEBSITE_FETCHER.get() else {
        return Ok(false);
    };
    let _ = fs::remove_dir_all(dir);
    fs::create_dir_all(dir)?;
    struct Cleanup<'a>(&'a Path);
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(self.0);
        }
    }
    let _cleanup = Cleanup(dir);
    // The window's steps in the job, so the dialog that started it shows
    // the wait for CurseForge instead of standing still.
    let run = std::sync::Mutex::new(crate::webfetch::Run::new(1));
    let came = fetch(dir, url, &|e| {
        let mut r = run.lock().unwrap_or_else(|e| e.into_inner());
        r.apply(e);
        let step = r.steps[0];
        if let crate::webfetch::Step::Downloading(n) = step {
            job.progress(n as usize, expect.len as usize);
            job.detail(download_detail(name, n, expect.len, 0.0));
        } else if step.is_active() {
            job.detail(step.label(expect.len));
        }
    });
    // The window saves the file under the page's own name; take the one
    // finished file it left.
    let file = fs::read_dir(dir)?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .find(|p| !p.extension().is_some_and(|x| x == "hopper-tmp"));
    let Some(file) = file else {
        log::warn!("website fetch of {url} gave no file (window said {came})");
        return Ok(false);
    };
    let total = expect.len as usize;
    cf::write_checked(fs::File::open(&file)?, dest, expect, &|| job.is_cancelled(), &mut |n| {
        job.progress(n as usize, total)
    })?;
    Ok(true)
}

/// The pack file from Hopper's cache when it still is what CurseForge
/// lists, else downloaded.
pub(crate) fn fetch_pack_zip(pack_file: &cf::File, job: &Job) -> anyhow::Result<PathBuf> {
    fetch_pack_zip_in(&cache_dir(), pack_file, job)
}

fn fetch_pack_zip_in(cache: &Path, pack_file: &cf::File, job: &Job) -> anyhow::Result<PathBuf> {
    // CurseForge file ids are unique, so they make the cache key.
    let zip_path = cache.join(format!("{}.zip", pack_file.id));
    if !checked_cache_hit(&zip_path, &pack_file.expect(), job)? {
        let url = match cf::download_url(pack_file) {
            Ok(u) => u,
            // Say where to get it by hand, with the project's page.
            Err(e) => match cf::website_only(pack_file) {
                Ok(true) => {
                    let w = match cf::get_mod(pack_file.mod_id) {
                        Ok(m) => cf::WebsiteOnly::of(&m, pack_file),
                        Err(_) => cf::WebsiteOnly {
                            name: pack_file.display_name.clone(),
                            file_name: pack_file.file_name.clone(),
                            url: String::new(),
                        },
                    };
                    // The app's download window can get it from the page;
                    // without one (or when it fails) the player picks the zip.
                    if !w.url.is_empty() {
                        job.detail(format!("Getting {} from the CurseForge website", pack_file.file_name));
                        // The download page starts the file by itself; the
                        // file's page only shows it.
                        let page = w.url.replace(&format!("/files/{}", pack_file.id), &format!("/download/{}", pack_file.id));
                        match fetch_from_website(&page, &pack_file.file_name, &zip_path.with_extension("web"), &pack_file.expect(), &zip_path, job) {
                            Ok(true) => return Ok(zip_path),
                            Ok(false) => {}
                            Err(e) => log::warn!("getting {} from the website: {e:#}", pack_file.file_name),
                        }
                    }
                    return Err(w.into());
                }
                _ => return Err(e),
            },
        };
        job.detail(format!("Downloading {}", pack_file.file_name));
        let total = pack_file.file_length as usize;
        // Size and speed in the detail, refreshed about once a second.
        let mut last = (std::time::Instant::now(), 0u64);
        let mut speed = 0.0f64;
        cf::download_checked(&url, &zip_path, &pack_file.expect(), Some(job), |n| {
            job.progress(n as usize, total);
            let dt = last.0.elapsed().as_secs_f64();
            if dt >= 1.0 || n < last.1 {
                let now = n.saturating_sub(last.1) as f64 / dt.max(0.001);
                speed = if speed == 0.0 { now } else { speed * 0.5 + now * 0.5 };
                last = (std::time::Instant::now(), n);
                job.detail(download_detail(&pack_file.file_name, n, total as u64, speed));
            }
        })?;
    }
    Ok(zip_path)
}

/// "Downloading x.zip: 512 MB of 1.4 GB · 24 MB/s · about 40 s left".
fn download_detail(name: &str, done: u64, total: u64, speed: f64) -> String {
    format!("Downloading {name}: {}", crate::words::transfer(done, total, speed))
}

pub(crate) fn read_manifest(zip_path: &Path) -> anyhow::Result<PackManifest> {
    let mut z = zip::ZipArchive::new(fs::File::open(zip_path)?)?;
    let mut s = String::new();
    z.by_name("manifest.json")
        .context("pack has no manifest.json")?
        .read_to_string(&mut s)?;
    let m: PackManifest = serde_json::from_str(&s)?;
    crate::hosting::create::check_versions(&m.minecraft.version, &m.loader())?;
    Ok(m)
}

/// What a CurseForge pack file ships: the projects its manifest lists and
/// the jars in its own files ("mods/x.jar", lower case; empty when only the
/// projects are known). From the cached pack zip, else small lists kept in
/// the cache, else read from CurseForge (just the manifest and the zip's
/// table of contents, by range: a server never downloads the client pack).
/// `None` when none of those work; a failed lookup isn't tried again for ten
/// minutes.
fn pack_list(project_id: u64, file_id: u64) -> Option<(HashSet<u64>, HashSet<String>)> {
    static TRIED: Mutex<Option<HashMap<u64, std::time::Instant>>> = Mutex::new(None);
    if project_id == 0 || file_id == 0 || crate::modrinth::is_mr(project_id) {
        return None;
    }
    let ids = |m: PackManifest| m.files.iter().map(|f| f.project_id).collect::<HashSet<u64>>();
    let zip = cache_dir().join(format!("{file_id}.zip"));
    if let Ok(m) = read_manifest(&zip) {
        return Some((ids(m), only_jars(shipped_set(&zip))));
    }
    let list = cache_dir().join(format!("{file_id}.mods.json"));
    let jar_list = cache_dir().join(format!("{file_id}.jars.json"));
    let kept = fs::read(&list).ok().and_then(|b| serde_json::from_slice::<HashSet<u64>>(&b).ok());
    let jars = fs::read(&jar_list).ok().and_then(|b| serde_json::from_slice::<HashSet<String>>(&b).ok());
    // An older Hopper kept the projects only: asked again for the jars, and
    // the projects still stand when that doesn't work.
    let kept = match (kept, jars) {
        (Some(ids), Some(jars)) => return Some((ids, jars)),
        (ids, _) => ids.map(|i| (i, HashSet::new())),
    };
    if cf::api_key().is_none() {
        return kept;
    }
    {
        let mut t = TRIED.lock().unwrap_or_else(|e| e.into_inner());
        let t = t.get_or_insert_with(HashMap::new);
        if t.get(&file_id).is_some_and(|at| at.elapsed() < Duration::from_secs(600)) {
            return kept;
        }
        t.insert(file_id, std::time::Instant::now());
    }
    let got = (|| -> anyhow::Result<(HashSet<u64>, HashSet<String>)> {
        let f = cf::file(project_id, file_id)?;
        let url = cf::download_url(&f)?;
        let entries = crate::serverpack::remote_zip_entries(&url, f.file_length)?;
        let e = entries.iter().find(|e| e.name == "manifest.json").context("pack has no manifest.json")?;
        let m: PackManifest = serde_json::from_slice(&crate::serverpack::remote_zip_read(&url, e)?)?;
        let prefix = overrides_prefix(&m);
        let files = entries.iter().filter_map(|e| e.name.replace('\\', "/").strip_prefix(&prefix).map(str::to_lowercase)).collect();
        Ok((ids(m), only_jars(files)))
    })();
    match got {
        Ok((ids, jars)) => {
            let mut v: Vec<u64> = ids.iter().copied().collect();
            v.sort_unstable();
            let mut j: Vec<&String> = jars.iter().collect();
            j.sort_unstable();
            let _ = fs::create_dir_all(cache_dir());
            let _ = fs::write(&list, serde_json::to_vec(&v).unwrap_or_default());
            let _ = fs::write(&jar_list, serde_json::to_vec(&j).unwrap_or_default());
            Some((ids, jars))
        }
        Err(e) => {
            log::warn!("reading pack {project_id}/{file_id}'s mod list: {e:#}");
            kept
        }
    }
}

/// Of a pack's files, the jars straight in `mods/`.
fn only_jars(files: HashSet<String>) -> HashSet<String> {
    files.into_iter().filter(|p| p.strip_prefix("mods/").is_some_and(|n| !n.contains('/') && n.ends_with(".jar"))).collect()
}

/// The folder of a pack zip its own files are in, with the slash.
fn overrides_prefix(m: &PackManifest) -> String {
    match m.overrides.trim_end_matches('/') {
        "" => "overrides/".to_string(),
        p => format!("{p}/"),
    }
}

/// Which of an instance's mods its modpack ships (the rest were added on
/// top: the Mods tab's "Only yours").
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackMods {
    /// Hopper marked them when it installed the pack (`from_pack`).
    Marked,
    /// Nothing is marked (a server set up from a server pack): the
    /// projects the pack's manifest lists.
    Listed(HashSet<u64>),
    /// The same, and the pack ships jars in its own files too ("mods/x.jar",
    /// lower case): those are the pack's whatever project they matched.
    Files { projects: HashSet<u64>, jars: HashSet<String> },
}

impl PackMods {
    /// For an instance or server made from a pack; `None` without a pack,
    /// or when its list can't be had.
    pub fn of(inst: &Instance) -> Option<Self> {
        if inst.addons.iter().any(|a| a.from_pack) {
            return Some(PackMods::Marked);
        }
        Self::listed(inst)
    }

    /// What the pack's own list says, marks or not.
    pub(crate) fn listed(inst: &Instance) -> Option<Self> {
        let (pid, fid) = match &inst.pack {
            Some(p) => (p.project_id, p.file_id),
            None => {
                let m = crate::server_pack_update::recorded(&inst.root)?;
                (m.project_id, m.pack_file_id)
            }
        };
        let (projects, jars) = pack_list(pid, fid)?;
        Some(if jars.is_empty() { PackMods::Listed(projects) } else { PackMods::Files { projects, jars } })
    }

    /// Whether the pack's list names the jar `file` itself (one with no
    /// record, say). Marks say nothing about a file.
    pub fn ships(&self, file: &str) -> bool {
        matches!(self, PackMods::Files { jars, .. } if crate::packjar::ships(jars, file))
    }

    pub fn has(&self, a: &crate::instances::Addon) -> bool {
        match self {
            PackMods::Marked => a.from_pack,
            // A followed mod keeps the project it had before following.
            PackMods::Listed(ids) | PackMods::Files { projects: ids, .. } => {
                ids.contains(&a.project_id)
                    || a.source.as_ref().is_some_and(|s| ids.contains(&s.prev_project))
                    || (a.folder() == "mods" && self.ships(&a.file_name))
            }
        }
    }
}

/// Marks `inst`'s addons as the pack's or not, for showing only (never
/// saved), so the instance Mods table, which reads `from_pack`, agrees with
/// the rule everything else on a server uses ([`PackMods`]). A server made
/// from a server pack has no marks of its own, so without this every mod
/// showed "Added by you". When the pack's list can't be had (no CurseForge
/// key, pack file gone) nothing can be told apart: all count as the pack's,
/// as an instance does when it has no list, rather than all as yours.
pub fn mark_pack_mods(inst: &mut Instance) {
    if inst.pack.is_some() {
        let found = PackMods::of(inst);
        apply_pack_marks(inst, found);
    }
}

fn apply_pack_marks(inst: &mut Instance, found: Option<PackMods>) {
    match found {
        Some(PackMods::Marked) => {}
        Some(p) => inst.addons.iter_mut().for_each(|a| a.from_pack = p.has(a)),
        None => inst.addons.iter_mut().for_each(|a| a.from_pack = true),
    }
}

/// The names of the pack's own override jars that nothing has named yet: a
/// jar the pack ships next to its manifest's list (a mod that isn't on
/// CurseForge, or a newer build) is recorded bare when the update claims it.
fn unnamed_override_jars(inst: &Instance) -> Vec<String> {
    inst.addons.iter().filter(|a| a.from_pack && crate::install::is_bare(a) && a.name.is_empty()).map(|a| a.file_name.clone()).collect()
}

/// [`unnamed_override_jars`] for an instance already on disk, once per pack
/// file each run (the look-up asks CurseForge and Modrinth): an instance
/// updated by an older Hopper still has such jars with no name.
pub fn unnamed_override_jars_once(inst: &Instance) -> Vec<String> {
    static DONE: Mutex<Option<HashSet<(PathBuf, u64)>>> = Mutex::new(None);
    let Some(file_id) = inst.pack.as_ref().map(|p| p.file_id).filter(|f| *f != 0) else { return Vec::new() };
    let bare = unnamed_override_jars(inst);
    if bare.is_empty() {
        return bare;
    }
    let mut g = DONE.lock().unwrap_or_else(|e| e.into_inner());
    if g.get_or_insert_with(HashSet::new).insert((inst.root.clone(), file_id)) { bare } else { Vec::new() }
}

/// Looks those jars up by fingerprint (CurseForge, then Modrinth), as for a
/// jar added by hand. Without this, CC: Tweaked 1.122.0 in a pack's overrides
/// (not on CurseForge, on Modrinth) showed after an update with no name and
/// "Add a source to get updates". An answer that doesn't come leaves the
/// jar as it was; it never fails the update.
fn name_override_jars(inst: &mut Instance, job: &Job) {
    let bare = unnamed_override_jars(inst);
    if bare.is_empty() {
        return;
    }
    job.detail("Looking up the mods the pack ships itself");
    if let Err(e) = crate::install::identify_jars(inst, &bare, job) {
        job.note(format!("Looking up the pack's own mods: {e:#}"));
    }
}

/// The jars a pack ships in its own `overrides/mods` are the pack's, like
/// the files its manifest lists (`from_pack`). `shipped` is the pack's
/// override files (lower case, forward slashes: [`crate::pack_where::shipped`]).
/// Returns whether anything in `inst` changed; the caller saves.
///
/// - A jar already recorded is marked as the pack's; with `add`, one that
///   isn't recorded yet is added as the pack's (a bare entry: identify fills
///   in the rest).
/// - CurseForge matches a jar by fingerprint, and a stranger's re-upload of a
///   mod the pack lists can match (CC: Tweaked's copy in ATM10's overrides
///   matched "CC Tweaked Compat"). When the manifest already has an entry
///   whose jar is the same mod id, the override jar is named after that
///   entry and keeps no project, so no update comes from the other project.
pub fn claim_override_jars(inst: &mut Instance, shipped: &HashSet<String>, add: bool) -> bool {
    let dir = inst.mods_dir();
    let Ok(rd) = fs::read_dir(&dir) else { return false };
    // (name on disk, name without ".disabled", turned on)
    let jars: Vec<(String, String, bool)> = rd
        .flatten()
        .filter_map(|e| {
            let disk = e.file_name().to_string_lossy().into_owned();
            let off = disk.to_lowercase().ends_with(".disabled");
            let base = if off { disk[..disk.len() - ".disabled".len()].to_string() } else { disk.clone() };
            (base.to_lowercase().ends_with(".jar") && crate::packjar::ships(shipped, &base)).then_some((disk, base, !off))
        })
        .collect();
    if jars.is_empty() {
        return false;
    }
    let mut changed = false;
    // Entry index -> the jar's name on disk, for each override jar.
    let mut mine: Vec<(usize, String)> = Vec::new();
    for (disk, base, on) in jars {
        let at = inst.addons.iter().position(|a| a.folder() == "mods" && a.file_name.eq_ignore_ascii_case(&base));
        let i = match at {
            Some(i) => i,
            None if add => {
                inst.addons.push(Addon {
                    file_name: base,
                    enabled: on,
                    from_pack: true,
                    class_id: cf::CLASS_MODS,
                    date_added: crate::time::now_iso(),
                    found: !crate::actor::written_since(&dir.join(&disk), crate::time::now()),
                    ..Default::default()
                });
                changed = true;
                inst.addons.len() - 1
            }
            None => continue,
        };
        if !inst.addons[i].from_pack {
            inst.addons[i].from_pack = true;
            changed = true;
        }
        mine.push((i, disk));
    }
    // The pack's own entries, by the mod ids their jars hold. Read only for
    // an override jar that CurseForge or Modrinth matched to a project, or
    // one an older Hopper already set to no project (it has no `shown_as` yet).
    let mut theirs: Option<Vec<(usize, Vec<String>)>> = None;
    for (i, disk) in &mine {
        let a = &inst.addons[*i];
        let matched = a.project_id != 0 || !a.mr_project.is_empty();
        let cleared = !matched && a.shown_as == 0 && !a.name.is_empty();
        if !matched && a.shown_as != 0 {
            // An older Hopper left the stranger's side on it ("Client only":
            // servers went without the mod) and wrote the jar's credits over
            // the author.
            let entry = inst.addons.iter().find(|p| p.from_pack && p.folder() == "mods" && p.project_id == a.shown_as);
            if let Some((env, author)) = entry.map(|p| (p.env.clone(), p.author.clone()))
                && (env != a.env || author != a.author)
            {
                let a = &mut inst.addons[*i];
                (a.env, a.author) = (env, author);
                changed = true;
            }
            continue;
        }
        if !(matched || cleared) || a.source.is_some() {
            continue;
        }
        let own: Vec<String> = crate::deps::own_ids(&dir.join(disk)).0;
        if own.is_empty() {
            continue;
        }
        let theirs = theirs.get_or_insert_with(|| {
            inst.addons
                .iter()
                .enumerate()
                .filter(|(j, p)| {
                    p.from_pack && p.project_id != 0 && p.folder() == "mods" && !mine.iter().any(|(m, _)| m == j)
                })
                .map(|(j, p)| {
                    let on = dir.join(&p.file_name);
                    let path = if on.is_file() { on } else { dir.join(format!("{}.disabled", p.file_name)) };
                    (j, crate::deps::own_ids(&path).0)
                })
                .collect()
        });
        let Some(&(j, _)) = theirs.iter().find(|(j, ids)| {
            inst.addons[*j].project_id != a.project_id && ids.iter().any(|id| own.contains(id))
        }) else {
            continue;
        };
        let p = inst.addons[j].clone();
        let a = &mut inst.addons[*i];
        // The row shows as the pack's entry (icon, mod page, filters) but
        // keeps no project of its own, so nothing updates it from there.
        a.shown_as = p.project_id;
        if cleared {
            // Already without a project (0.72.1 did that): only the display
            // link is new.
            changed = true;
            continue;
        }
        a.project_id = 0;
        a.file_id = 0;
        a.name = p.name;
        a.icon = p.icon;
        a.page = p.page;
        a.author = p.author;
        a.env = p.env;
        a.mr_project.clear();
        a.mr_version.clear();
        a.mr_sha1.clear();
        a.requires.clear();
        a.release_type = 0;
        a.file_date.clear();
        changed = true;
    }
    changed
}

/// Whether a project's name or slug is the jar's own mod: the same name as
/// the jar's display name, or the mod id written as the slug or the name
/// ("cc-tweaked" for "cctweaked"). Loose on purpose in this direction: a
/// project that looks like the jar is never taken away from it.
fn project_fits(name: &str, slug: &str, title: &str, ids: &[String]) -> bool {
    let squash = |s: &str| s.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
    let (n, t) = (crate::namematch::norm(name), crate::namematch::norm(title));
    if !n.is_empty() && n == t {
        return true;
    }
    ids.iter().map(|id| squash(id)).filter(|id| !id.is_empty()).any(|id| id == squash(slug) || id == squash(name))
}

/// The last part of a CurseForge or Modrinth page link: the project's slug.
fn slug_of(page: &str) -> &str {
    page.trim_end_matches('/').rsplit('/').next().unwrap_or_default()
}

/// A pack's own jar (from its overrides, no entry of its own in the
/// manifest) that CurseForge matched by fingerprint to somebody else's
/// project, when the jar says it is another mod, is named after itself and
/// keeps no project.
///
/// TNP ships CC: Tweaked in its overrides, and its fingerprint matched "CC
/// Tweaked Compat", a stranger's re-upload: the Mods tab showed that name,
/// that author and offered that project's updates. Matching by fingerprint
/// is usually right, so this only changes a row when all of these hold:
///
/// - the jar's own metadata reads (a mod id and a display name);
/// - the matched project fits neither (other name, other slug: see
///   [`project_fits`]) and no other row is on that project;
/// - `find` turns up a project that does fit the jar (CurseForge by slug,
///   Modrinth by the jar's hash: [`find_real_project`]).
///
/// Without that last one the row stays as it was: wrongly taking a correct
/// match away is worse than keeping a stranger's name. The row then shows as
/// the real project (`shown_as`, icon, page, author) and keeps the old
/// project only as [`Addon::was_project`], so group sync still knows it by
/// the key it had. Returns whether anything changed; the caller saves.
pub fn fix_stranger_matches(
    inst: &mut Instance,
    shipped: &HashSet<String>,
    find: &dyn Fn(&Path, &str, &[String]) -> Option<cf::Mod>,
) -> bool {
    let dir = inst.mods_dir();
    // Projects the manifest lists are the pack's choice, never a stranger's.
    let listed: HashSet<u64> = match manifest_files(inst) {
        Some(m) => m.into_iter().map(|(p, _)| p).collect(),
        // A server made from a server pack has no manifest beside it.
        None => match PackMods::listed(inst) {
            Some(PackMods::Listed(ids) | PackMods::Files { projects: ids, .. }) => ids,
            _ => HashSet::new(),
        },
    };
    let mut changed = false;
    for i in 0..inst.addons.len() {
        let a = &inst.addons[i];
        // One put right by an older Hopper kept the stranger's side.
        if a.from_pack && a.was_project != 0 && a.project_id == 0 && matches!(a.env.as_str(), "client" | "server") {
            let on = dir.join(&a.file_name);
            let path = if on.is_file() { on } else { dir.join(format!("{}.disabled", a.file_name)) };
            if crate::modsides::jar_side(&path) != a.env {
                inst.addons[i].env.clear();
                changed = true;
            }
            continue;
        }
        if !a.from_pack
            || a.project_id == 0
            || crate::modrinth::is_mr(a.project_id)
            || !a.mr_project.is_empty()
            || a.source.is_some()
            || listed.contains(&a.project_id)
            || !crate::packjar::ships_row(shipped, a)
            || inst.addons.iter().enumerate().any(|(j, o)| j != i && o.project_id == a.project_id)
        {
            continue;
        }
        let on = dir.join(&a.file_name);
        let path = if on.is_file() { on } else { dir.join(format!("{}.disabled", a.file_name)) };
        let (ids, title) = crate::deps::own_ids(&path);
        if ids.is_empty() || title.trim().is_empty() || project_fits(&a.name, slug_of(&a.page), &title, &ids) {
            continue;
        }
        let Some(real) = find(&path, &title, &ids).filter(|m| m.id != a.project_id && project_fits(&m.name, &m.slug, &title, &ids)) else {
            continue;
        };
        let a = &mut inst.addons[i];
        a.was_project = a.project_id;
        a.project_id = 0;
        a.file_id = 0;
        // A Modrinth project has no number the row could show as.
        a.shown_as = if crate::modrinth::is_mr(real.id) { 0 } else { real.id };
        a.name = title.trim().to_string();
        a.icon = real.icon().unwrap_or_default().to_string();
        a.page = real.page();
        a.author = real.author().to_string();
        // The jar's own side, or Modrinth's, shows instead of the stranger's.
        a.env.clear();
        a.mr_version.clear();
        a.mr_sha1.clear();
        a.requires.clear();
        a.release_type = 0;
        a.file_date.clear();
        changed = true;
    }
    changed
}

/// The project a jar really is, for [`fix_stranger_matches`]: CurseForge by
/// the slug its name or mod id would have ("cc-tweaked"), then Modrinth by
/// the file's hash. Reaches the network; `None` when nothing answers.
pub fn find_real_project(path: &Path, title: &str, ids: &[String]) -> Option<cf::Mod> {
    // Asked once per jar each run, found or not: a scan runs often.
    static SEEN: Mutex<Option<HashMap<PathBuf, Option<cf::Mod>>>> = Mutex::new(None);
    if let Some(hit) = SEEN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).get(path) {
        return hit.clone();
    }
    let got = find_real_project_now(path, title, ids);
    SEEN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(path.to_path_buf(), got.clone());
    got
}

fn find_real_project_now(path: &Path, title: &str, ids: &[String]) -> Option<cf::Mod> {
    let mut slugs: Vec<String> = vec![crate::namematch::norm(title).replace(' ', "-")];
    slugs.extend(ids.iter().map(|id| id.replace('_', "-").to_ascii_lowercase()));
    slugs.retain(|s| !s.is_empty());
    slugs.dedup();
    for slug in &slugs {
        if let Ok(Some(m)) = cf::by_slug(Some(cf::CLASS_MODS), slug)
            && project_fits(&m.name, &m.slug, title, ids)
        {
            return Some(m);
        }
    }
    let hash = crate::modrinth::sha1(&fs::read(path).ok()?);
    let v = crate::modrinth::versions_by_sha1(std::slice::from_ref(&hash)).ok()?.remove(&hash)?;
    crate::modrinth::projects_with_authors(&[v.project_id]).ok()?.into_iter().next()
}

/// [`fix_stranger_matches`] for an instance already on disk, once per pack
/// file each run (it asks CurseForge and Modrinth). Saves without a group
/// sync record: the mod and its file stay as they are, only its name and
/// link change. Returns whether it changed anything.
pub fn recheck_override_matches(root: &Path) -> anyhow::Result<bool> {
    static DONE: Mutex<Option<HashSet<(PathBuf, u64)>>> = Mutex::new(None);
    let _edit = crate::instances::edit_lock(root);
    let Some(mut inst) = crate::instances::load(root).filter(|i| i.unreadable.is_none()) else { return Ok(false) };
    let Some(file_id) = inst.pack.as_ref().map(|p| p.file_id).filter(|f| *f != 0) else { return Ok(false) };
    {
        let mut g = DONE.lock().unwrap_or_else(|e| e.into_inner());
        if !g.get_or_insert_with(HashSet::new).insert((root.to_path_buf(), file_id)) {
            return Ok(false);
        }
    }
    if !crate::packjar::settle(&mut inst, false, &find_real_project) {
        return Ok(false);
    }
    let _quiet = crate::actor::quiet(root);
    inst.save()?;
    Ok(true)
}

/// [`claim_override_jars`] for an instance made from a pack whose override
/// list is known (CurseForge's record or the cached pack file), once per
/// pack file: puts right what an older Hopper recorded, then notes in the
/// instance ([`Instance::shipped_checked`]) that it did, so later starts
/// don't read the pack's file list again. Returns whether it changed
/// anything (the note included); the caller saves.
pub fn claim_shipped_jars(inst: &mut Instance) -> bool {
    static DONE: Mutex<Option<HashSet<(PathBuf, u64)>>> = Mutex::new(None);
    let Some(pack) = inst.pack.as_ref() else { return false };
    if inst.shipped_checked == pack.file_id {
        return false;
    }
    let file_id = pack.file_id;
    // Only worth a look when a jar of the pack's own could be wrong: one not
    // marked yet, or one an older Hopper left with no project and no
    // `shown_as` (it gets the pack entry's icon and page link now).
    if inst.addons.iter().all(|a| {
        a.folder() != "mods"
            || (a.from_pack
                && !(a.project_id == 0 && a.shown_as == 0 && !a.name.is_empty() && a.mr_project.is_empty() && a.source.is_none()))
    }) {
        return false;
    }
    let key = (inst.root.clone(), pack.file_id);
    {
        let mut g = DONE.lock().unwrap_or_else(|e| e.into_inner());
        if !g.get_or_insert_with(HashSet::new).insert(key) {
            return false;
        }
    }
    // No list yet (the pack file isn't kept and CurseForge's record has none):
    // not noted, the file can turn up later.
    let Some(shipped) = crate::pack_where::shipped(inst) else { return false };
    claim_override_jars(inst, &shipped, false);
    // Whatever jars it read are kept, changed records or not: otherwise a
    // start that finds nothing to change reads them all again next time.
    crate::deps::save_own_ids();
    inst.shipped_checked = file_id;
    true
}

/// The (project, file) pairs the installed CurseForge pack's manifest lists:
/// the instance's `manifest.json` (Hopper writes it at each install and
/// update) when it is for the installed version, else the cached pack file.
/// Never reaches the network. `None` when neither says, or for a Modrinth
/// pack (it names its mods by file).
pub fn manifest_files(inst: &Instance) -> Option<HashSet<(u64, u64)>> {
    let pack = inst
        .pack
        .as_ref()
        .filter(|p| p.project_id != 0 && p.file_id != 0 && p.mr_project.is_empty() && !crate::modrinth::is_mr(p.project_id))?;
    let pairs = |m: &PackManifest| m.files.iter().filter(|f| f.project_id != 0 && f.file_id != 0).map(|f| (f.project_id, f.file_id)).collect::<HashSet<_>>();
    let disk = fs::read(inst.root.join("manifest.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<PackManifest>(b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&b)).ok());
    // A manifest.json left from another version (the CurseForge app moved the
    // pack and Hopper kept its own) would name another version's files.
    if let Some(m) = disk.filter(|m| !m.files.is_empty() && !m.version.is_empty() && m.version == pack.version) {
        return Some(pairs(&m));
    }
    read_manifest(&cache_dir().join(format!("{}.zip", pack.file_id))).ok().map(|m| pairs(&m))
}

/// Rows recorded as the player's whose project and file are exactly what
/// the installed pack's manifest lists become the pack's again (`from_pack`).
///
/// A friend's group sync can take a pack mod away and put it back as a plain
/// mod (ATM10's CC: Tweaked 1.113.1 came back as "added by you"). Then the
/// Mods tab warned that the mod was in twice and offered to remove the copy
/// the pack lists, and nothing ever marked it as the pack's again, since the
/// pack's own marks exist ([`PackMods::Marked`]) and the override check runs
/// once per pack file. This runs on every load, so it follows the rows as
/// they change. A row on another file than the manifest's (the player
/// updated it), one from a link, a Modrinth one or one kept "only on this
/// PC" stays the player's. Returns whether anything changed; the caller
/// saves.
pub fn remark_manifest_rows(inst: &mut Instance) -> bool {
    let candidates: Vec<usize> = inst
        .addons
        .iter()
        .enumerate()
        .filter(|(_, a)| {
            !a.from_pack
                && a.project_id != 0
                && a.file_id != 0
                && a.source.is_none()
                && a.mr_project.is_empty()
                && !crate::modrinth::is_mr(a.project_id)
                && !crate::onlyhere::is_kept(inst, a)
        })
        .map(|(i, _)| i)
        .collect();
    if candidates.is_empty() {
        return false;
    }
    let Some(listed) = manifest_files(inst) else { return false };
    let mut changed = false;
    for i in candidates {
        let a = &mut inst.addons[i];
        if listed.contains(&(a.project_id, a.file_id)) {
            a.from_pack = true;
            changed = true;
        }
    }
    changed
}

/// Puts back the jars a CurseForge pack ships in its own `overrides/mods`
/// that are gone from the instance, from the pack's file (downloaded again
/// when Hopper doesn't keep it), and records each as the pack's. A file
/// that is there, on or off, is never written over. Saves the instance;
/// returns how many jars it put back.
pub fn restore_shipped_jars(root: &Path, job: &Job) -> anyhow::Result<usize> {
    let _edit = crate::instances::edit_lock(root);
    let Some(mut inst) = crate::instances::load(root).filter(|i| i.unreadable.is_none()) else { return Ok(0) };
    let Some(pack) = inst.pack.clone().filter(|p| p.project_id != 0 && !crate::modrinth::is_mr(p.project_id) && p.file_id != 0) else {
        return Ok(0);
    };
    let Some(shipped) = crate::pack_where::shipped(&inst) else { return Ok(0) };
    if missing_shipped_jars(&inst, &shipped).is_empty() {
        return Ok(0);
    }
    let zip_path = installed_pack_zip(&pack, job)?;
    let n = restore_jars_from(&mut inst, &zip_path, &shipped)?;
    if n > 0 {
        inst.save()?;
        // One whose record was gone too has no name yet, as after an update.
        name_override_jars(&mut inst, job);
    }
    Ok(n)
}

/// The installed CurseForge pack's file. Looked up even when the zip is
/// cached: jars come out of it, and only CurseForge can say it's still the
/// pack's own file.
fn installed_pack_zip(pack: &PackRef, job: &Job) -> anyhow::Result<PathBuf> {
    let f = cf::get_files(&[pack.file_id])?
        .into_iter()
        .find(|f| f.id == pack.file_id)
        .context("CurseForge doesn't have this pack version any more")?;
    fetch_pack_zip(&f, job)
}

/// For friends sync: puts back the one jar of the pack's own files that the
/// group calls `id` ("src:<file name>", or "mr:<project>" for one Modrinth
/// matched), on and the pack's again. The manifest lists no such jar, so
/// looking the mod up there finds nothing. False when the pack has no such
/// jar, or it is there. Saves the instance.
pub(crate) fn put_back_shipped_jar(inst: &mut Instance, id: &str, job: &Job) -> anyhow::Result<bool> {
    let Some(pack) = inst.pack.clone().filter(|_| crate::install::is_curseforge_pack(inst)) else { return Ok(false) };
    let Some(shipped) = crate::pack_where::shipped(inst) else { return Ok(false) };
    let missing = missing_shipped_jars(inst, &shipped);
    let by_name = id.strip_prefix("src:").map(|f| format!("mods/{}", f.to_lowercase()));
    if missing.is_empty() || by_name.as_ref().is_some_and(|f| !missing.contains(f)) || !(by_name.is_some() || id.starts_with("mr:")) {
        return Ok(false);
    }
    let zip = installed_pack_zip(&pack, job)?;
    put_back_shipped_from(inst, id, &zip, &missing, job, &|h| crate::modrinth::versions_by_sha1(h))
}

type VersionsBySha1<'a> = &'a dyn Fn(&[String]) -> anyhow::Result<HashMap<String, crate::modrinth::Version>>;

/// [`put_back_shipped_jar`] from the pack zip on disk.
fn put_back_shipped_from(inst: &mut Instance, id: &str, zip: &Path, missing: &HashSet<String>, job: &Job, versions: VersionsBySha1) -> anyhow::Result<bool> {
    let rel = match (id.strip_prefix("src:"), id.strip_prefix("mr:")) {
        (Some(f), _) => Some(format!("mods/{}", f.to_lowercase())),
        (_, Some(project)) => {
            let prefix = overrides_prefix(&read_manifest(zip)?);
            let mut z = zip::ZipArchive::new(fs::File::open(zip)?)?;
            let mut by_hash: HashMap<String, String> = HashMap::new();
            for i in 0..z.len() {
                let mut e = z.by_index(i)?;
                let name = e.name().replace('\\', "/");
                let Some(rel) = name.strip_prefix(&prefix).map(str::to_lowercase).filter(|r| missing.contains(r)) else { continue };
                let mut b = Vec::new();
                e.read_to_end(&mut b)?;
                by_hash.insert(crate::modrinth::sha1(&b), rel);
            }
            let hashes: Vec<String> = by_hash.keys().cloned().collect();
            let found = versions(&hashes)?;
            by_hash.into_iter().find(|(h, _)| found.get(h).is_some_and(|v| v.project_id == project)).map(|(_, rel)| rel)
        }
        _ => None,
    };
    let Some(rel) = rel.filter(|r| missing.contains(r)) else { return Ok(false) };
    if restore_jars_from(inst, zip, &HashSet::from([rel.clone()]))? == 0 {
        return Ok(false);
    }
    let file = rel["mods/".len()..].to_string();
    if id.starts_with("mr:") {
        name_override_jars(inst, job);
    }
    if let Some(i) = inst.addons.iter().position(|a| a.folder() == "mods" && a.file_name.eq_ignore_ascii_case(&file)) {
        // No site named it before, so it is called what the jar says.
        if inst.addons[i].name.is_empty() {
            inst.addons[i].name = crate::deps::own_ids(&inst.addon_path(&inst.addons[i])).1;
        }
        if !inst.addons[i].enabled {
            crate::install::set_enabled_later(inst, i, true)?;
        }
    }
    inst.save()?;
    Ok(true)
}

/// The jars `shipped` puts straight in `mods/` (lower case, "mods/x.jar")
/// that the instance has neither on nor off.
fn missing_shipped_jars(inst: &Instance, shipped: &HashSet<String>) -> HashSet<String> {
    let on_disk: HashSet<String> = fs::read_dir(inst.mods_dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_lowercase())
        .map(|n| n.strip_suffix(".disabled").map(str::to_string).unwrap_or(n))
        .collect();
    shipped
        .iter()
        .filter(|p| p.strip_prefix("mods/").is_some_and(|n| !n.contains('/') && n.ends_with(".jar") && !on_disk.contains(n)))
        .cloned()
        .collect()
}

/// [`restore_shipped_jars`] from a pack zip on disk; the caller saves.
pub(crate) fn restore_jars_from(inst: &mut Instance, zip_path: &Path, shipped: &HashSet<String>) -> anyhow::Result<usize> {
    let want = missing_shipped_jars(inst, shipped);
    if want.is_empty() {
        return Ok(0);
    }
    let manifest = read_manifest(zip_path)?;
    let prefix = overrides_prefix(&manifest);
    let mut z = zip::ZipArchive::new(fs::File::open(zip_path)?)?;
    let dir = inst.mods_dir();
    fs::create_dir_all(&dir)?;
    // The mod ids of the pack's jars you updated: such a row is still the
    // pack's, on a file the pack doesn't ship. The pack's own copy isn't
    // gone, it was replaced, and putting it back would have the mod in twice.
    let updated: Vec<Vec<String>> = inst
        .addons
        .iter()
        .filter(|a| a.from_pack && a.folder() == "mods" && a.project_id != 0 && !crate::packjar::ships_row(shipped, a))
        .filter(|a| !manifest.files.iter().any(|f| f.project_id == a.project_id))
        .map(|a| crate::deps::own_ids(&inst.addon_path(a)).0)
        .collect();
    let mut n = 0;
    for i in 0..z.len() {
        let mut e = z.by_index(i)?;
        let name = e.name().replace('\\', "/");
        let Some(rel) = name.strip_prefix(&prefix) else { continue };
        if e.is_dir() || !safe_pack_path(rel) || !want.contains(&rel.to_lowercase()) {
            continue;
        }
        let file = &rel["mods/".len()..];
        // A jar the player turned off comes back off.
        let off = inst.addons.iter().any(|a| a.folder() == "mods" && a.file_name.eq_ignore_ascii_case(file) && !a.enabled);
        let out = dir.join(if off { format!("{file}.disabled") } else { file.to_string() });
        let mut f = match fs::OpenOptions::new().write(true).create_new(true).open(&out) {
            Ok(f) => f,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err).with_context(|| format!("writing {}", out.display())),
        };
        if let Err(err) = std::io::copy(&mut e, &mut f) {
            drop(f);
            let _ = fs::remove_file(&out);
            return Err(err).with_context(|| format!("writing {}", out.display()));
        }
        drop(f);
        let ids = crate::deps::own_ids(&out).0;
        if updated.iter().any(|u| u.iter().any(|id| ids.contains(id))) {
            fs::remove_file(&out)?;
            continue;
        }
        n += 1;
    }
    // Each one put back is the pack's again, its record made if it was gone.
    claim_override_jars(inst, shipped, true);
    Ok(n)
}

/// The files under a downloaded pack's overrides folder, in zip order with
/// backslashes, as CurseForge lists them in `modpackOverrides`. `None` when
/// the pack file isn't in Hopper's cache.
pub fn cached_override_files(file_id: u64) -> Option<Vec<String>> {
    override_files_in(&cache_dir().join(format!("{file_id}.zip")))
}

/// What a pack zip's overrides hold (lower case, forward slashes), the
/// files an update skips too: a jar the pack still ships stays the pack's
/// and must not count as dropped because yours is already the same file
/// (or you kept yours). Empty when the zip can't be read.
fn shipped_set(zip_path: &Path) -> HashSet<String> {
    override_files_in(zip_path)
        .unwrap_or_default()
        .into_iter()
        .map(|p| p.replace('\\', "/").to_lowercase())
        .collect()
}

/// [`shipped_set`] for a Modrinth pack: what its `overrides` and
/// `client-overrides` folders hold, skipped files included (see there).
fn mr_shipped_set(zip_path: &Path, _overrides: Option<&Overrides>) -> HashSet<String> {
    let Ok(mut z) = fs::File::open(zip_path).map_err(anyhow::Error::from).and_then(|f| Ok(zip::ZipArchive::new(f)?)) else {
        return HashSet::new();
    };
    let mut out = HashSet::new();
    for i in 0..z.len() {
        let Ok(e) = z.by_index_raw(i) else { continue };
        let name = e.name().replace('\\', "/");
        for prefix in MR_OVERRIDES {
            if let Some(rel) = name.strip_prefix(&format!("{prefix}/"))
                && !e.is_dir()
                && !rel.is_empty()
                && safe_pack_path(rel)
            {
                out.insert(rel.to_lowercase());
            }
        }
    }
    out
}

/// [`cached_override_files`] for a pack zip anywhere on disk.
pub fn override_files_in(zip_path: &Path) -> Option<Vec<String>> {
    let zip_path = zip_path.to_path_buf();
    let manifest = read_manifest(&zip_path).ok()?;
    let mut z = zip::ZipArchive::new(fs::File::open(&zip_path).ok()?).ok()?;
    let prefix = overrides_prefix(&manifest);
    let mut out = Vec::new();
    for i in 0..z.len() {
        let e = z.by_index_raw(i).ok()?;
        let name = e.name().replace('\\', "/");
        if let Some(rel) = name.strip_prefix(&prefix)
            && !e.is_dir()
            && !rel.is_empty()
            && safe_pack_path(rel)
        {
            out.push(rel.replace('/', "\\"));
        }
    }
    Some(out)
}

/// The installed pack version's file when it's in Hopper's cache, from
/// either site, unchecked: the app goes through [`fetch_pack_zip`] and
/// [`fetch_mrpack`].
#[cfg(test)]
pub(crate) fn cached_pack(pack: &PackRef) -> Option<PathBuf> {
    if !crate::modrinth::is_mr(pack.project_id) {
        let p = cache_dir().join(format!("{}.zip", pack.file_id));
        return (pack.file_id != 0 && cache_hit(&p)).then_some(p);
    }
    let file = cf::File { modrinth: Some(crate::modrinth::MrFile { version_id: pack.mr_version.clone(), ..Default::default() }), ..Default::default() };
    let p = cache_dir().join(mrpack_cache_name(&file));
    (!pack.mr_version.is_empty() && cache_hit(&p)).then_some(p)
}

/// The pack's own copy of one override file (`rel` relative to the
/// instance, either slash), as text. `None` when the pack file isn't in
/// Hopper's cache or doesn't ship it.
pub fn cached_override_text(file_id: u64, rel: &str) -> Option<String> {
    use std::io::Read as _;
    let zip_path = cache_dir().join(format!("{file_id}.zip"));
    let manifest = read_manifest(&zip_path).ok()?;
    let mut z = zip::ZipArchive::new(fs::File::open(&zip_path).ok()?).ok()?;
    let prefix = match manifest.overrides.trim_end_matches('/') {
        "" => "overrides/".to_string(),
        p => format!("{p}/"),
    };
    let want = format!("{prefix}{}", rel.replace('\\', "/"));
    for i in 0..z.len() {
        let mut e = z.by_index(i).ok()?;
        if e.is_dir() || e.size() > 4 << 20 || !e.name().replace('\\', "/").eq_ignore_ascii_case(&want) {
            continue;
        }
        let mut s = String::new();
        e.read_to_string(&mut s).ok()?;
        return Some(s);
    }
    None
}

/// What an update put in and took out of an instance (paths relative to it),
/// so History's Undo can put back exactly what was there.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Applied {
    /// Files that weren't there before.
    pub came: Vec<String>,
    /// Files that left with nothing in their place.
    pub went: Vec<String>,
}

/// Sets aside in History what an update writes over, and notes the files it
/// adds: each once, as it was before the update touched it.
struct Stash {
    root: PathBuf,
    dir: PathBuf,
    seen: HashSet<String>,
    done: Applied,
}

impl Stash {
    fn new(root: &Path) -> Stash {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        crate::retention::schedule(root);
        Stash {
            root: root.to_path_buf(),
            dir: root.join(crate::sync::BACKUP_DIR).join(stamp.to_string()).join("pack-update"),
            seen: HashSet::new(),
            done: Applied::default(),
        }
    }

    /// `rel` is about to be written.
    fn writing(&mut self, rel: &str) -> anyhow::Result<()> {
        if !self.seen.insert(rel.to_lowercase()) {
            return Ok(());
        }
        let src = self.root.join(rel);
        if src.is_file() {
            let dest = self.dir.join(rel);
            fs::create_dir_all(dest.parent().unwrap_or(&self.dir))?;
            fs::copy(&src, &dest).with_context(|| format!("setting aside {rel}"))?;
        } else {
            self.done.came.push(rel.to_string());
        }
        Ok(())
    }

    /// Moves every file of `rels` to History. When one can't be moved, the
    /// ones before it go back: nothing is removed without a copy.
    fn take_out(&mut self, rels: &[String]) -> anyhow::Result<()> {
        let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
        for rel in rels {
            let (src, dest) = (self.root.join(rel), self.dir.join(rel));
            if !src.is_file() || !self.seen.insert(rel.to_lowercase()) {
                continue;
            }
            let r = fs::create_dir_all(dest.parent().unwrap_or(&self.dir))
                .and_then(|()| fs::rename(&src, &dest).or_else(|_| fs::copy(&src, &dest).and_then(|_| fs::remove_file(&src))));
            if let Err(e) = r {
                for (src, dest) in moved.iter().rev() {
                    let _ = fs::rename(dest, src);
                }
                return Err(e).with_context(|| format!("setting aside {rel}"));
            }
            moved.push((src, dest));
            self.done.went.push(rel.clone());
        }
        Ok(())
    }
}

/// Copies `overrides/` from the pack into the instance, except what
/// `overrides` says to leave. Returns files written.
fn extract_overrides(
    zip_path: &Path,
    prefix: &str,
    dest: &Path,
    overrides: Option<&Overrides>,
    stash: &mut Option<Stash>,
) -> anyhow::Result<usize> {
    let mut z = zip::ZipArchive::new(fs::File::open(zip_path)?)?;
    let prefix = format!("{}/", prefix.trim_end_matches('/'));
    let mut n = 0;
    for i in 0..z.len() {
        let mut e = z.by_index(i)?;
        let Some(rel) = e.enclosed_name() else {
            continue;
        };
        let Ok(rel) = rel.strip_prefix(&prefix) else {
            continue;
        };
        if e.is_dir() || rel.as_os_str().is_empty() {
            continue;
        }
        let key = rel.to_string_lossy().replace('\\', "/");
        if overrides.is_some_and(|o| o.skip.contains(&key)) {
            continue;
        }
        // A mod you turned off arrives turned off.
        let to = if overrides.is_some_and(|o| o.disable.contains(&key)) { format!("{key}.disabled") } else { key };
        let out = dest.join(&to);
        if let Some(s) = stash {
            s.writing(&to)?;
        }
        fs::create_dir_all(out.parent().unwrap_or(dest))?;
        let mut f = fs::File::create(&out)?;
        std::io::copy(&mut e, &mut f)?;
        n += 1;
    }
    Ok(n)
}

fn pack_manifest_bytes(zip_path: &Path) -> anyhow::Result<Vec<u8>> {
    let mut z = zip::ZipArchive::new(fs::File::open(zip_path)?)?;
    let mut m = Vec::new();
    z.by_name("manifest.json")?.read_to_end(&mut m)?;
    Ok(m)
}

/// Installs a pack as a new instance under `instances_root`.
pub fn install(
    instances_root: &Path,
    pack: &cf::Mod,
    pack_file: &cf::File,
    job: &Job,
) -> anyhow::Result<Instance> {
    let zip_path = fetch_pack_zip(pack_file, job)?;
    let manifest = read_manifest(&zip_path)?;
    let root = unique_dir(instances_root, &pack.name);
    in_new_folder(&root, || {
        let mut inst = Instance {
            name: pack.name.clone(),
            root: root.clone(),
            game_version: manifest.minecraft.version.clone(),
            loader: manifest.loader(),
            pack: None,
            icon: pack.icon().map(str::to_string),
            settings: LaunchSettings::new_instance(manifest.minecraft.recommended_ram),
            format: crate::instances::FORMAT,
            ..Default::default()
        };
        apply_pack(
            &mut inst,
            Some((pack, pack_file)),
            &zip_path,
            &manifest,
            None,
            job,
        )?;
        // Keep the pack's own manifest beside the instance, as CurseForge does.
        fs::write(root.join("manifest.json"), pack_manifest_bytes(&zip_path)?)?;
        inst.save()?;
        name_override_jars(&mut inst, job);
        Ok(inst)
    })
}

/// Installs a CurseForge pack zip from disk as a new instance.
/// The mods from GitHub and other links a pack file brings (Hopper's
/// pins beside its manifest), for the ask before importing it.
pub fn source_pins(path: &Path) -> Vec<crate::sources::carry::Pin> {
    fs::File::open(path).map(crate::sources::carry::read_pack).unwrap_or_default()
}

/// Imports a CurseForge zip or a Modrinth .mrpack as a new instance,
/// leaving out the pinned jars in `skip` (the player skipped mods from
/// other sources): the job's notes list what wasn't installed.
pub fn import_file(instances_root: &Path, path: &Path, skip: &[crate::sources::carry::Pin], job: &Job) -> anyhow::Result<Instance> {
    let mr = path.extension().is_some_and(|x| x.eq_ignore_ascii_case("mrpack"));
    let mut inst = if mr { import_mrpack(instances_root, path, job)? } else { import_zip(instances_root, path, job)? };
    if !skip.is_empty() {
        let gone = crate::sources::carry::skip(&mut inst, skip);
        inst.save()?;
        let left: Vec<_> = skip.iter().filter(|p| gone.iter().any(|g| p.file.ends_with(g.as_str()))).cloned().collect();
        if let Some(n) = crate::sources::carry::skipped_note(&left) {
            job.note(n);
        }
    }
    Ok(inst)
}

pub fn import_zip(instances_root: &Path, zip_path: &Path, job: &Job) -> anyhow::Result<Instance> {
    let manifest = read_manifest(zip_path)?;
    let name = if manifest.name.is_empty() {
        zip_path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or("Imported pack".into())
    } else {
        manifest.name.clone()
    };
    let root = unique_dir(instances_root, &name);
    in_new_folder(&root, || {
        let mut inst = Instance {
            name,
            root: root.clone(),
            game_version: manifest.minecraft.version.clone(),
            loader: manifest.loader(),
            settings: LaunchSettings::new_instance(manifest.minecraft.recommended_ram),
            format: crate::instances::FORMAT,
            ..Default::default()
        };
        apply_pack(&mut inst, None, zip_path, &manifest, None, job)?;
        fs::write(root.join("manifest.json"), pack_manifest_bytes(zip_path)?)?;
        // Jars from GitHub and other links came as overrides: their pins
        // (exported by Hopper) say where they're from.
        crate::sources::carry::attach(&mut inst, &crate::sources::carry::read_pack(fs::File::open(zip_path)?));
        inst.save()?;
        Ok(inst)
    })
}

/// Moves an existing pack instance to another pack file (update or downgrade).
/// Nothing in the instance changes until every file is downloaded; a
/// failed or cancelled download leaves it as it was.
pub fn update(
    inst: &mut Instance,
    pack: &cf::Mod,
    pack_file: &cf::File,
    overrides: Option<&Overrides>,
    job: &Job,
) -> anyhow::Result<Applied> {
    let zip_path = fetch_pack_zip(pack_file, job)?;
    let manifest = read_manifest(&zip_path)?;
    let done = apply_pack(
        inst,
        Some((pack, pack_file)),
        &zip_path,
        &manifest,
        overrides,
        job,
    )?;
    fs::write(inst.root.join("manifest.json"), pack_manifest_bytes(&zip_path)?)?;
    inst.save()?;
    name_override_jars(inst, job);
    Ok(done)
}

// ── downloading a pack's files, then putting them in place ──────────

/// Downloads for one pack install or update, under the instance's
/// [`STAGING_DIR`]; the folder goes when this is dropped.
pub(crate) struct Staging {
    dir: PathBuf,
}

impl Staging {
    pub(crate) fn new(root: &Path) -> anyhow::Result<Self> {
        let dir = root.join(STAGING_DIR);
        // Left over from a crash: only ever Hopper's own temp files.
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }

    /// Where download `i` waits (one folder each, so names never clash).
    pub(crate) fn path(&self, i: usize, file_name: &str) -> PathBuf {
        self.dir.join(i.to_string()).join(file_name)
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// A downloaded file waiting to move into the instance.
struct Staged {
    /// The entry it becomes; `None` for a file outside mods/resource
    /// packs/shader packs, which goes to `rel` untracked.
    addon: Option<crate::instances::Addon>,
    /// Path under the instance, with `/`.
    rel: String,
    tmp: PathBuf,
}

/// How one file of a pack went.
enum Fetched {
    Done(Staged),
    /// Could not be downloaded here; the user can do it by hand.
    Pending(Pending),
    /// A real failure (network, wrong checksum): the update stops.
    Failed(String),
    Skipped,
}

/// How [`parallel`] counts a pack file's result.
fn fetched_outcome(r: &Fetched) -> Outcome {
    match r {
        Fetched::Done(s) => Outcome::Done(fs::metadata(&s.tmp).map_or(0, |m| m.len())),
        // One with no page to open can't be waited for: it didn't come.
        Fetched::Pending(p) if p.url.is_empty() => Outcome::Failed,
        Fetched::Pending(_) => Outcome::Waiting,
        Fetched::Failed(_) => Outcome::Failed,
        Fetched::Skipped => Outcome::Skipped,
    }
}

/// Sorts what [`parallel`] fetched; fails, leaving the instance alone,
/// when the job was cancelled or any file failed.
fn sort_fetched(got: Vec<Fetched>, job: &Job) -> anyhow::Result<(Vec<Staged>, Vec<Pending>)> {
    let (mut staged, mut pending, mut failed) = (Vec::new(), Vec::new(), Vec::new());
    for g in got {
        match g {
            Fetched::Done(s) => staged.push(s),
            Fetched::Pending(p) => pending.push(p),
            Fetched::Failed(e) => failed.push(e),
            Fetched::Skipped => {}
        }
    }
    job.check_cancelled()?;
    if !failed.is_empty() {
        anyhow::bail!(
            "{} of the pack's files could not be downloaded, so nothing was changed:\n{}",
            failed.len(),
            failed.join("\n")
        );
    }
    Ok((staged, pending))
}

/// A 4xx answer: the file is gone or refused, retrying won't help. Rate
/// limits and timeouts count as failures instead.
fn refused(e: &anyhow::Error) -> bool {
    cf::http_status(e).is_some_and(|s| (400..500).contains(&s) && s != 408 && s != 429)
}

/// How one item of [`parallel`] went, for the job's count.
pub(crate) enum Outcome {
    /// In place, or needed nothing: `bytes` of it.
    Done(u64),
    Failed,
    /// Only the CurseForge website gives it (already told to the job, see
    /// [`Job::web_file`]).
    Waiting,
    /// Not a file to get at all.
    Skipped,
}

/// What [`parallel`] counts: the kind of file, how many bytes in all (0:
/// not known), the name shown while one downloads, and how each one went.
pub(crate) struct Counting<'a, T, R> {
    pub unit: Unit,
    pub bytes: u64,
    pub name: &'a (dyn Fn(&T) -> String + Sync),
    pub outcome: &'a (dyn Fn(&R) -> Outcome + Sync),
}

/// Runs `f` over `items` on a few threads; results keep the items' order.
/// The job counts the files ("37 / 214 mods") as each one finishes, in
/// whatever order; one file alone just shows its own bar.
pub(crate) fn parallel<T: Sync, R: Send>(items: &[T], job: &Job, count: Counting<'_, T, R>, f: impl Fn(usize, &T) -> R + Sync) -> Vec<R> {
    let done = AtomicUsize::new(0);
    let next = AtomicUsize::new(0);
    let counted = items.len() >= 2;
    if counted {
        job.expect(items.len(), count.unit, count.bytes);
    }
    let out: Mutex<Vec<Option<R>>> = Mutex::new(items.iter().map(|_| None).collect());
    std::thread::scope(|s| {
        for _ in 0..PARALLEL_DOWNLOADS.min(items.len()) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(i) else { break };
                    job.detail(format!("Downloading {}", (count.name)(item)));
                    let r = f(i, item);
                    if counted {
                        match (count.outcome)(&r) {
                            Outcome::Done(b) => job.file_done(b),
                            Outcome::Failed => job.file_failed(),
                            // Counted by `Job::web_file`.
                            Outcome::Waiting => {}
                            Outcome::Skipped => job.file_done(0),
                        }
                    }
                    out.lock().unwrap_or_else(|e| e.into_inner())[i] = Some(r);
                    let n = done.fetch_add(1, Ordering::Relaxed) + 1;
                    if !counted {
                        job.progress(n, items.len());
                    }
                }
            });
        }
    });
    out.into_inner()
        .unwrap_or_else(|e| e.into_inner())
        .into_iter()
        .flatten()
        .collect()
}

/// Moves the staged files into the instance. Each replaces the entry for
/// the same project (or file name), keeping its history and disabled
/// state; then pack entries `drop` picks go to backups.
fn commit(
    inst: &mut Instance,
    staged: Vec<Staged>,
    drop: impl Fn(&crate::instances::Addon) -> bool,
) -> anyhow::Result<()> {
    for s in staged {
        match s.addon {
            Some(new) => {
                let stem = crate::serverpack::jar_stem(&new.file_name);
                // Every copy of the project goes, the turned-off ones too;
                // the new file takes the on/off state of the one that was on.
                let mut old = crate::install::take_old(inst, |o| {
                    (new.project_id != 0 && o.project_id == new.project_id)
                        || (o.folder() == new.folder() && o.file_name.eq_ignore_ascii_case(&new.file_name))
                })?;
                if old.is_none() {
                    // A file with no known project: the leaving pack file
                    // with the same name minus version ("a-1.jar" for
                    // "a-2.jar") is its older self.
                    old = inst
                        .addons
                        .iter()
                        .position(|o| {
                            (o.project_id == 0 || new.project_id == 0)
                                && o.folder() == new.folder()
                                && drop(o)
                                && !stem.is_empty()
                                && crate::serverpack::jar_stem(&o.file_name) == stem
                        })
                        .map(|i| inst.addons.remove(i));
                }
                crate::install::replace_addon(inst, old, new, &s.tmp)?;
            }
            None => {
                let to = inst.root.join(&s.rel);
                fs::create_dir_all(to.parent().unwrap_or(&inst.root))?;
                fs::rename(&s.tmp, &to)
                    .or_else(|_| fs::copy(&s.tmp, &to).map(|_| ()))
                    .with_context(|| format!("moving {} into place", s.rel))?;
            }
        }
    }
    let mut i = 0;
    while i < inst.addons.len() {
        if drop(&inst.addons[i]) {
            crate::install::move_out(&inst.root, &inst.addon_path(&inst.addons[i]), false)?;
            inst.addons.remove(i);
        } else {
            i += 1;
        }
    }
    Ok(())
}

/// A file name that stays inside its folder.
fn plain_file_name(name: &str) -> bool {
    crate::configdiff::safe_rel(name) && !name.contains(['/', '\\'])
}

/// `pack` is `None` for a zip from disk.
fn apply_pack(
    inst: &mut Instance,
    pack: Option<(&cf::Mod, &cf::File)>,
    zip_path: &Path,
    manifest: &PackManifest,
    overrides: Option<&Overrides>,
    job: &Job,
) -> anyhow::Result<Applied> {
    // A new pack version may ask for more (or less): Hopper's pick follows.
    inst.settings.pack_memory_mb = manifest.minecraft.recommended_ram;
    let wanted: HashMap<u64, u64> = manifest
        .files
        .iter()
        .filter(|f| !overrides.is_some_and(|o| o.leave_out.contains(&format!("r:{}", f.project_id))))
        // Kept only on this PC and removed here: it stays out.
        .filter(|f| !leaves_project(overrides, f.project_id) || inst.addons.iter().any(|a| a.project_id == f.project_id))
        .map(|f| (f.project_id, f.file_id))
        .collect();

    // Only fetch files that changed. Nothing in the instance changes until
    // they are all here.
    let todo: Vec<u64> = wanted
        .iter()
        .filter(|(p, f)| {
            // A mod you updated yourself keeps your file, if you chose so.
            !keeps_mine(overrides, **p)
                && !leaves_project(overrides, **p)
                && !inst
                    .addons
                    .iter()
                    .any(|a| a.project_id == **p && a.file_id == **f)
        })
        .map(|(_, f)| *f)
        .collect();
    job.detail(format!("Looking up {} files", todo.len()));
    // Not the zip's full bar left over from its download.
    job.progress(0, 0);
    let files = cf::get_files(&todo)?;
    let mods: HashMap<u64, cf::Mod> =
        cf::get_mods(&files.iter().map(|f| f.mod_id).collect::<Vec<_>>())?
            .into_iter()
            .map(|m| (m.id, m))
            .collect();
    job.check_cancelled()?;

    let staging = Staging::new(&inst.root)?;
    let downloads = downloads_dir();
    let root = inst.root.clone();
    let unit = if files.iter().all(|f| mods.get(&f.mod_id).is_none_or(|m| m.class_id.unwrap_or(cf::CLASS_MODS) == cf::CLASS_MODS)) {
        Unit::Mods
    } else {
        Unit::Files
    };
    let counting = Counting {
        unit,
        bytes: files.iter().map(|f| f.file_length).sum(),
        name: &|f: &cf::File| f.file_name.clone(),
        outcome: &fetched_outcome,
    };
    let got = parallel(&files, job, counting, |i, f| {
        if job.is_cancelled() {
            return Fetched::Failed("Cancelled".into());
        }
        let Some(m) = mods.get(&f.mod_id) else {
            return Fetched::Skipped;
        };
        if !plain_file_name(&f.file_name) {
            return Fetched::Failed(format!("{}: not a plain file name", f.file_name));
        }
        let folder = folder_for_class(m.class_id.unwrap_or(cf::CLASS_MODS));
        let tmp = staging.path(i, &f.file_name);
        let pending = |reason: String| {
            let p = Pending {
                name: m.name.clone(),
                file_name: f.file_name.clone(),
                folder: folder.to_string(),
                project_id: m.id,
                file_id: f.id,
                url: f.manual_url(m),
                reason,
                size: f.expect().len,
                sha1: f.expect().sha1,
                addon: Some(crate::install::addon_from(m, f, true)),
                replaces: String::new(),
                asked: None,
                via: String::new(),
            };
            // The pack changes all at once, after the last file is here:
            // its website files are listed now, handed over then.
            job.web_file_later(&root, &p);
            Fetched::Pending(p)
        };
        let r = match cf::download_url(f) {
            Ok(url) => cf::download_checked(&url, &tmp, &f.expect(), Some(job), |_| {}),
            // Blocked by the author: use a copy the user already downloaded.
            Err(_) => match downloads
                .as_ref()
                .map(|d| d.join(&f.file_name))
                .filter(|p| p.is_file())
            {
                Some(p) => match fs::File::open(&p).map_err(anyhow::Error::from).and_then(|src| {
                    cf::write_checked(src, &tmp, &f.expect(), &|| false, &mut |_| {})
                }) {
                    Ok(()) => Ok(()),
                    Err(e) => return pending(format!("the copy in {}: {e:#}", p.display())),
                },
                None => {
                    return pending(
                        "The author only allows downloads from the CurseForge website".into(),
                    );
                }
            },
        };
        match r {
            Ok(()) => Fetched::Done(Staged {
                addon: Some(addon_from(m, f, true)),
                rel: format!("{folder}/{}", f.file_name),
                tmp,
            }),
            Err(_) if job.is_cancelled() => Fetched::Failed("Cancelled".into()),
            Err(e) if refused(&e) => pending(format!("{e:#}")),
            Err(e) => Fetched::Failed(format!("{}: {e:#}", f.file_name)),
        }
    });
    let (staged, pending) = sort_fetched(got, job)?;

    job.detail("Putting files in place");
    // Everything is here: now change the instance. Pack mods dropped by
    // the new version go to backups; mods you added stay.
    inst.game_version = manifest.minecraft.version.clone();
    inst.loader = manifest.loader();
    // A fresh install settles any disagreement with the CurseForge app.
    inst.cf_change = None;
    adopt_kept(inst, overrides);
    // The jars this pack ships in its overrides, written below: the pack's
    // own, so an update keeps their records and the files are replaced.
    let shipped = shipped_set(zip_path);
    // Nothing else changes the mods until the moved files are saved.
    let edit = crate::instances::edit_lock(&inst.root);
    commit(inst, staged, |a| {
        (a.from_pack || overrides.is_some_and(|o| o.wipe))
            && !wanted.contains_key(&a.project_id)
            && !leaves(overrides, a)
            // The pack's own jar, or your update of it that you keep.
            && !crate::packjar::ships_row(&shipped, a)
            && !keeps_mine(overrides, a.project_id)
    })?;
    drop(staging);
    note_pending(job, &pending);
    set_pending(&inst.root, pending)?;
    // The files moved: record them before anything else can fail.
    inst.save()?;
    drop(edit);

    let mut stash = overrides.map(|_| Stash::new(&inst.root));
    prepare_overrides(&mut stash, overrides)?;
    let n = extract_overrides(
        zip_path,
        if manifest.overrides.is_empty() {
            "overrides"
        } else {
            &manifest.overrides
        },
        &inst.root,
        overrides,
        &mut stash,
    )?;
    log::info!("{} overrides written", n);
    write_merged(&inst.root, overrides, &mut stash)?;
    // Override jars are the pack's files, like the ones its manifest lists.
    claim_override_jars(inst, &shipped, true);

    inst.pack = match pack {
        Some((pack, pack_file)) => Some(PackRef {
            project_id: pack.id,
            file_id: pack_file.id,
            name: pack.name.clone(),
            version: manifest.version.clone(),
            server_pack_file_id: pack_file.server_pack_file_id.unwrap_or(0),
            file_name: pack_file.file_name.clone(),
            ..Default::default()
        }),
        // A local zip still names its CurseForge project, when it has one.
        None => (manifest.project_id != 0).then(|| PackRef {
            project_id: manifest.project_id,
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            ..Default::default()
        }),
    };
    Ok(stash.map(|s| s.done).unwrap_or_default())
}

/// Moves away the files an update takes out (ones the pack dropped, or that
/// "Wipe my changes" clears). Copies keep their folders, under
/// `.hopper-backups/<time>/pack-update/`.
fn prepare_overrides(stash: &mut Option<Stash>, overrides: Option<&Overrides>) -> anyhow::Result<()> {
    let (Some(s), Some(o)) = (stash, overrides) else { return Ok(()) };
    s.take_out(&o.remove)
}

/// Writes merged override files.
fn write_merged(root: &Path, overrides: Option<&Overrides>, stash: &mut Option<Stash>) -> anyhow::Result<()> {
    for (rel, bytes) in overrides.map(|o| o.write.as_slice()).unwrap_or_default() {
        let out = root.join(rel);
        fs::create_dir_all(out.parent().unwrap_or(root))?;
        if let Some(s) = stash {
            s.writing(rel)?;
        }
        fs::write(out, bytes)?;
    }
    Ok(())
}

/// Folders a pack export includes, when present.
pub const EXPORT_FOLDERS: [&str; 8] = [
    "config",
    "defaultconfigs",
    "kubejs",
    "scripts",
    "resourcepacks",
    "shaderpacks",
    "datapacks",
    "options.txt",
];

/// Writes a CurseForge-format pack zip: tracked projects go in `manifest.json`,
/// loose files and `folders` go under `overrides/`.
pub fn export(
    inst: &Instance,
    version: &str,
    author: &str,
    folders: &[&str],
    out: &Path,
) -> anyhow::Result<()> {
    // Only CurseForge projects can go in a CurseForge manifest; Modrinth
    // files ride along as overrides.
    let curse =
        |a: &&crate::instances::Addon| {
            a.project_id != 0 && !crate::modrinth::is_mr(a.project_id) && !crate::sources::is_src(a.project_id)
        };
    let tracked: HashSet<String> = inst
        .addons
        .iter()
        .filter(curse)
        .map(|a| a.file_name.to_lowercase())
        .collect();
    let files: Vec<serde_json::Value> = inst
        .addons
        .iter()
        .filter(curse)
        .filter(|a| a.enabled)
        .map(|a| serde_json::json!({ "projectID": a.project_id, "fileID": a.file_id, "required": true }))
        .collect();
    let manifest = serde_json::json!({
        "minecraft": {
            "version": inst.game_version,
            "modLoaders": [{ "id": inst.loader, "primary": true }],
            // The player's own amount, else what the pack asked for.
            "recommendedRam": if inst.settings.memory_mb > 0 { inst.settings.memory_mb } else { inst.settings.pack_memory_mb },
        },
        "manifestType": "minecraftModpack",
        "manifestVersion": 1,
        "name": inst.name,
        "version": version,
        "author": author,
        "files": files,
        "overrides": "overrides",
    });

    let mut z = zip::ZipWriter::new(fs::File::create(out)?);
    let opts = zip::write::SimpleFileOptions::default();
    z.start_file("manifest.json", opts)?;
    z.write_all(serde_json::to_string_pretty(&manifest)?.as_bytes())?;
    // Mods from GitHub and other links keep their source (pinned).
    crate::sources::carry::write_pack(&mut z, inst)?;

    let add = |path: &Path, rel: &str, z: &mut zip::ZipWriter<fs::File>| -> anyhow::Result<()> {
        z.start_file(format!("overrides/{rel}"), opts)?;
        std::io::copy(&mut fs::File::open(path)?, z)?;
        Ok(())
    };
    // Untracked jars ride along as overrides.
    if let Ok(rd) = fs::read_dir(inst.mods_dir()) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.to_lowercase().ends_with(".jar") && !tracked.contains(&n.to_lowercase()) {
                add(&e.path(), &format!("mods/{n}"), &mut z)?;
            }
        }
    }
    for folder in folders {
        let base = inst.root.join(folder);
        if base.is_file() {
            add(&base, folder, &mut z)?;
            continue;
        }
        let mut stack = vec![base.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(rd) = fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if let Ok(rel) = p.strip_prefix(&inst.root) {
                    let rel = rel.to_string_lossy().replace('\\', "/");
                    // Skip projects already in the manifest.
                    let name = p
                        .file_name()
                        .map(|n| n.to_string_lossy().to_lowercase())
                        .unwrap_or_default();
                    if !tracked.contains(&name) {
                        add(&p, &rel, &mut z)?;
                    }
                }
            }
        }
    }
    z.finish()?;
    Ok(())
}

// ── .mrpack export ──────────────────────────────────────────────────

/// Hosts a `.mrpack`'s `files[].downloads` may point at.
const MR_ALLOWED_HOSTS: [&str; 4] =
    ["cdn.modrinth.com", "github.com", "raw.githubusercontent.com", "gitlab.com"];

fn mr_allowed_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    MR_ALLOWED_HOSTS.contains(&host)
}

/// What happens to one file in a `.mrpack` export.
#[derive(Clone, Debug, PartialEq)]
pub enum MrFate {
    /// Listed in `files[]`, downloaded from this URL on import.
    Linked { url: String },
    /// Copied into the pack's overrides.
    Embedded,
    /// Not in the pack; the reason says why.
    LeftOut(String),
}

/// One mod, resource pack or shader pack file the export decides on.
#[derive(Clone, Debug)]
pub struct MrEntry {
    /// Path in the instance, e.g. "mods/x.jar".
    pub path: String,
    pub name: String,
    /// Project page, when known.
    pub page: String,
    /// "client" | "server" | "both" | "".
    pub env: String,
    pub sha1: String,
    pub sha512: String,
    pub size: u64,
    pub fate: MrFate,
    /// Where it came from: "modrinth", "curseforge" or "local".
    pub source: &'static str,
}

impl MrEntry {
    /// The instance folder it sits in ("mods", "resourcepacks", ...).
    pub fn folder(&self) -> &str {
        self.path.split('/').next().unwrap_or("")
    }

    fn file_name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    /// Where an embedded copy goes in the zip: client- or server-only
    /// files in their own overrides folder.
    pub fn override_path(&self) -> String {
        let base = match self.env.as_str() {
            "client" => "client-overrides",
            "server" => "server-overrides",
            _ => "overrides",
        };
        format!("{base}/{}", self.path)
    }
}

/// The decision for every file, made before anything is written.
#[derive(Clone, Debug, Default)]
pub struct MrPlan {
    pub entries: Vec<MrEntry>,
}

/// Linked, embedded and left-out counts.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MrCounts {
    pub linked: usize,
    pub embedded: usize,
    pub left_out: usize,
    /// Bytes the embedded files add.
    pub embedded_bytes: u64,
}

impl MrPlan {
    /// Entries the export covers: mods always, resource and shader packs
    /// only when their folder is included.
    pub fn included<'a>(&'a self, folders: &'a [&str]) -> impl Iterator<Item = &'a MrEntry> + 'a {
        self.entries
            .iter()
            .filter(move |e| e.folder() == "mods" || folders.contains(&e.folder()))
    }

    pub fn counts(&self, folders: &[&str]) -> MrCounts {
        let mut c = MrCounts::default();
        for e in self.included(folders) {
            match e.fate {
                MrFate::Linked { .. } => c.linked += 1,
                MrFate::Embedded => {
                    c.embedded += 1;
                    c.embedded_bytes += e.size;
                }
                MrFate::LeftOut(_) => c.left_out += 1,
            }
        }
        c
    }

    pub fn left_out<'a>(&'a self, folders: &'a [&str]) -> Vec<&'a MrEntry> {
        self.included(folders)
            .filter(|e| matches!(e.fate, MrFate::LeftOut(_)))
            .collect()
    }
}

/// What an export wrote.
#[derive(Clone, Debug, Default)]
pub struct MrReport {
    pub counts: MrCounts,
    /// (name, reason, page) of each left-out file.
    pub left_out: Vec<(String, String, String)>,
    /// Size of the written file.
    pub bytes: u64,
}

/// Where a file Modrinth has no download for came from.
#[derive(Clone, Copy, Debug, PartialEq)]
enum MrOrigin {
    /// A Modrinth project whose file Modrinth doesn't know by hash.
    Modrinth,
    /// A CurseForge project and its `allowModDistribution` (None: unknown).
    Curse(Option<bool>),
    /// Added by hand, from no site.
    Local,
}

/// The fate of a file Modrinth has no download for. Only files the user
/// added by hand, or CurseForge files whose author allows it, are embedded.
fn unlinked_fate(origin: MrOrigin) -> MrFate {
    match origin {
        MrOrigin::Local | MrOrigin::Curse(Some(true)) => MrFate::Embedded,
        MrOrigin::Curse(Some(false)) => {
            MrFate::LeftOut("CurseForge only, and the author forbids redistribution".into())
        }
        MrOrigin::Curse(None) => MrFate::LeftOut(
            "CurseForge only, and Hopper couldn't check whether the author allows redistribution"
                .into(),
        ),
        MrOrigin::Modrinth => {
            MrFate::LeftOut("Modrinth doesn't know this exact file (changed or removed)".into())
        }
    }
}

/// The `dependencies` of an index: Minecraft and the loader by Modrinth's
/// names, from Hopper's "neoforge-21.1.256" style loader id.
fn mr_dependencies(game_version: &str, loader: &str) -> serde_json::Map<String, serde_json::Value> {
    let mut deps = serde_json::Map::new();
    deps.insert("minecraft".into(), game_version.into());
    if let Some((kind, ver)) = loader.split_once('-') {
        let key = match kind {
            "neoforge" => Some("neoforge"),
            "forge" => Some("forge"),
            "fabric" => Some("fabric-loader"),
            "quilt" => Some("quilt-loader"),
            _ => None,
        };
        if let Some(key) = key
            && !ver.is_empty()
        {
            deps.insert(key.into(), ver.into());
        }
    }
    deps
}

/// `env` for a side; None for files both sides need (or unknown).
fn mr_env(side: &str) -> Option<serde_json::Value> {
    match side {
        "client" => Some(serde_json::json!({ "client": "required", "server": "unsupported" })),
        "server" => Some(serde_json::json!({ "client": "unsupported", "server": "required" })),
        _ => None,
    }
}

/// `modrinth.index.json` for the linked entries.
fn mr_index_json<'a>(
    name: &str,
    version: &str,
    summary: &str,
    game_version: &str,
    loader: &str,
    entries: impl Iterator<Item = &'a MrEntry>,
) -> serde_json::Value {
    let files: Vec<serde_json::Value> = entries
        .filter_map(|e| {
            let MrFate::Linked { url } = &e.fate else { return None };
            let mut f = serde_json::json!({
                "path": e.path,
                "hashes": { "sha1": e.sha1, "sha512": e.sha512 },
                "downloads": [url],
                "fileSize": e.size,
            });
            if let Some(env) = mr_env(&e.env) {
                f["env"] = env;
            }
            Some(f)
        })
        .collect();
    let mut index = serde_json::json!({
        "formatVersion": 1,
        "game": "minecraft",
        "versionId": version,
        "name": name,
        "files": files,
        "dependencies": mr_dependencies(game_version, loader),
    });
    if !summary.is_empty() {
        index["summary"] = summary.into();
    }
    index
}

const MISSING_NOTE: &str = "MISSING-MODS.txt";

/// The note listing left-out files, or None when nothing is missing.
fn missing_note(left_out: &[&MrEntry]) -> Option<String> {
    if left_out.is_empty() {
        return None;
    }
    let mut s = String::from(
        "These files are not in this pack. Download them yourself and put them\nin the same folder of the instance.\n\n",
    );
    for e in left_out {
        let MrFate::LeftOut(why) = &e.fate else { continue };
        s.push_str(&format!("- {} ({})\n  {why}\n", e.name, e.path));
        if !e.page.is_empty() {
            s.push_str(&format!("  {}\n", e.page));
        }
    }
    Some(s)
}

/// sha1 and sha512 of a file, hex.
fn mr_hashes(bytes: &[u8]) -> (String, String) {
    use sha2::Digest as _;
    let sha512 = sha2::Sha512::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    (crate::modrinth::sha1(bytes), sha512)
}

/// Files the export decides on: enabled jars in mods/, and pack files
/// directly in resourcepacks/ and shaderpacks/.
fn mr_candidates(inst: &Instance) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for (folder, ext) in [("mods", ".jar"), ("resourcepacks", ".zip"), ("shaderpacks", ".zip")] {
        let Ok(rd) = fs::read_dir(inst.root.join(folder)) else { continue };
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.to_lowercase().ends_with(ext) && e.path().is_file() {
                out.push((format!("{folder}/{n}"), e.path()));
            }
        }
    }
    out.sort();
    out
}

/// Decides what happens to every file: hashes each one, looks them up on
/// Modrinth, and asks CurseForge whether the rest may be redistributed.
/// Fails only when Modrinth can't be reached.
pub fn plan_mrpack(inst: &Instance, job: &Job) -> anyhow::Result<MrPlan> {
    let files = mr_candidates(inst);
    job.detail(format!("Reading {} files", files.len()));
    let mut entries = Vec::with_capacity(files.len());
    for (i, (path, p)) in files.iter().enumerate() {
        job.check_cancelled()?;
        job.progress(i, files.len());
        let bytes = fs::read(p).with_context(|| format!("reading {}", p.display()))?;
        let (sha1, sha512) = mr_hashes(&bytes);
        let file_name = path.rsplit('/').next().unwrap_or(path);
        let addon = inst.addon_by_file(file_name);
        let source = match addon.map(|a| a.project_id) {
            Some(id) if id != 0 && crate::modrinth::is_mr(id) => "modrinth",
            // From GitHub or a link: the jar goes in the pack itself.
            Some(id) if crate::sources::is_src(id) => "local",
            Some(id) if id != 0 => "curseforge",
            _ => "local",
        };
        entries.push(MrEntry {
            path: path.clone(),
            name: addon
                .map(|a| a.name.clone())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| file_name.to_string()),
            page: addon.map(|a| a.page.clone()).unwrap_or_default(),
            env: addon.map(|a| a.env.clone()).unwrap_or_default(),
            sha1,
            sha512,
            size: bytes.len() as u64,
            fate: MrFate::Embedded,
            source,
        });
    }

    job.detail("Looking up files on Modrinth");
    let hashes: Vec<String> = entries.iter().map(|e| e.sha1.clone()).collect();
    let mut versions: HashMap<String, crate::modrinth::Version> = HashMap::new();
    for chunk in hashes.chunks(500) {
        job.check_cancelled()?;
        versions.extend(
            crate::modrinth::versions_by_sha1(chunk).context("looking up mods on Modrinth")?,
        );
    }
    // Sides for files Hopper has none for.
    let need_side: Vec<String> = entries
        .iter()
        .filter(|e| e.env.is_empty())
        .filter_map(|e| versions.get(&e.sha1).map(|v| v.project_id.clone()))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let projects = crate::modrinth::projects(&need_side).unwrap_or_default();
    let sides: HashMap<&str, &'static str> = projects
        .iter()
        .map(|p| (p.id.as_str(), crate::modrinth::env(&p.client_side, &p.server_side)))
        .collect();

    // Linked when Modrinth has this exact file at an allowed host.
    for e in &mut entries {
        let Some(v) = versions.get(&e.sha1) else { continue };
        let file = v.files.iter().find(|f| {
            f.hashes.get("sha1").is_some_and(|h| h.eq_ignore_ascii_case(&e.sha1))
        });
        if let Some(f) = file
            && mr_allowed_url(&f.url)
        {
            e.fate = MrFate::Linked { url: f.url.clone() };
            e.source = "modrinth";
            if e.env.is_empty() {
                e.env = sides.get(v.project_id.as_str()).copied().unwrap_or("").to_string();
            }
        }
    }

    // CurseForge's redistribution flag for the rest; unknown on failure.
    let mut curse_ids: Vec<u64> = entries
        .iter()
        .filter(|e| e.source == "curseforge" && !matches!(e.fate, MrFate::Linked { .. }))
        .filter_map(|e| inst.addon_by_file(e.file_name()).map(|a| a.project_id))
        .collect();
    curse_ids.sort_unstable();
    curse_ids.dedup();
    let mut allowed: HashMap<u64, Option<bool>> = HashMap::new();
    if !curse_ids.is_empty() {
        job.detail("Checking CurseForge-only mods");
        for chunk in curse_ids.chunks(500) {
            match cf::get_mods(chunk) {
                Ok(mods) => allowed.extend(mods.into_iter().map(|m| (m.id, m.allow_mod_distribution))),
                Err(e) => log::warn!("CurseForge redistribution check failed: {e:#}"),
            }
        }
    }
    for e in &mut entries {
        if matches!(e.fate, MrFate::Linked { .. }) {
            continue;
        }
        let origin = match e.source {
            "modrinth" => MrOrigin::Modrinth,
            "curseforge" => MrOrigin::Curse(
                inst.addon_by_file(e.file_name())
                    .and_then(|a| allowed.get(&a.project_id).copied().flatten()),
            ),
            _ => MrOrigin::Local,
        };
        e.fate = unlinked_fate(origin);
    }
    Ok(MrPlan { entries })
}

/// Writes a `.mrpack` from a plan: linked files in the index, embedded
/// ones and `folders` under overrides, and a note listing what was left out.
pub fn write_mrpack(
    inst: &Instance,
    plan: &MrPlan,
    version: &str,
    summary: &str,
    folders: &[&str],
    out: &Path,
    job: &Job,
) -> anyhow::Result<MrReport> {
    let entries: Vec<&MrEntry> = plan.included(folders).collect();
    let index = mr_index_json(
        &inst.name,
        version,
        summary,
        &inst.game_version,
        &inst.loader,
        entries.iter().copied(),
    );
    // Written beside the target and moved in, so a failed export never
    // leaves half a file under the chosen name.
    let tmp = out.with_extension("mrpack.part");
    let write = || -> anyhow::Result<()> {
        let mut z = zip::ZipWriter::new(fs::File::create(&tmp)?);
        let opts = zip::write::SimpleFileOptions::default();
        z.start_file("modrinth.index.json", opts)?;
        z.write_all(serde_json::to_string_pretty(&index)?.as_bytes())?;
        crate::sources::carry::write_pack(&mut z, inst)?;
        let embedded: Vec<&MrEntry> =
            entries.iter().copied().filter(|e| e.fate == MrFate::Embedded).collect();
        for (i, e) in embedded.iter().enumerate() {
            job.check_cancelled()?;
            job.progress(i, embedded.len());
            z.start_file(e.override_path(), opts)?;
            std::io::copy(&mut fs::File::open(inst.root.join(&e.path))?, &mut z)?;
        }
        // Planned files are handled above; the rest of each folder rides along.
        let planned: HashSet<&str> = plan.entries.iter().map(|e| e.path.as_str()).collect();
        for folder in folders {
            let base = inst.root.join(folder);
            if base.is_file() {
                z.start_file(format!("overrides/{folder}"), opts)?;
                std::io::copy(&mut fs::File::open(&base)?, &mut z)?;
                continue;
            }
            let mut stack = vec![base];
            while let Some(dir) = stack.pop() {
                let Ok(rd) = fs::read_dir(&dir) else { continue };
                for e in rd.flatten() {
                    let p = e.path();
                    if p.is_dir() {
                        stack.push(p);
                        continue;
                    }
                    let Ok(rel) = p.strip_prefix(&inst.root) else { continue };
                    let rel = rel.to_string_lossy().replace('\\', "/");
                    if !planned.contains(rel.as_str()) {
                        z.start_file(format!("overrides/{rel}"), opts)?;
                        std::io::copy(&mut fs::File::open(&p)?, &mut z)?;
                    }
                }
            }
        }
        if let Some(note) = missing_note(&plan.left_out(folders)) {
            z.start_file(format!("overrides/{MISSING_NOTE}"), opts)?;
            z.write_all(note.as_bytes())?;
        }
        z.finish()?;
        Ok(())
    };
    job.detail("Writing the pack");
    if let Err(e) = write() {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    fs::rename(&tmp, out).with_context(|| format!("saving {}", out.display()))?;
    Ok(MrReport {
        counts: plan.counts(folders),
        left_out: plan
            .left_out(folders)
            .into_iter()
            .map(|e| {
                let why = match &e.fate {
                    MrFate::LeftOut(w) => w.clone(),
                    _ => String::new(),
                };
                (e.name.clone(), why, e.page.clone())
            })
            .collect(),
        bytes: fs::metadata(out).map(|m| m.len()).unwrap_or(0),
    })
}

/// Writes a Modrinth `.mrpack`: [`plan_mrpack`] then [`write_mrpack`].
pub fn export_mrpack(
    inst: &Instance,
    version: &str,
    summary: &str,
    folders: &[&str],
    out: &Path,
    job: &Job,
) -> anyhow::Result<MrReport> {
    let plan = plan_mrpack(inst, job)?;
    write_mrpack(inst, &plan, version, summary, folders, out, job)
}

#[cfg(test)]
mod mrpack_export_tests {
    use super::*;

    fn entry(path: &str, env: &str, fate: MrFate) -> MrEntry {
        MrEntry {
            path: path.into(),
            name: path.rsplit('/').next().unwrap().into(),
            page: String::new(),
            env: env.into(),
            sha1: format!("sha1-{path}"),
            sha512: format!("sha512-{path}"),
            size: 1,
            fate,
            source: "local",
        }
    }

    fn linked(path: &str, env: &str) -> MrEntry {
        let url = format!("https://cdn.modrinth.com/data/AAA/versions/1/{path}");
        entry(path, env, MrFate::Linked { url })
    }

    #[test]
    fn mrpack_index_lists_linked_files_with_hashes_and_env() {
        let entries = [
            linked("mods/a.jar", "both"),
            linked("mods/zoom.jar", "client"),
            linked("mods/srv.jar", "server"),
            entry("mods/local.jar", "", MrFate::Embedded),
            entry("mods/blocked.jar", "", MrFate::LeftOut("no".into())),
        ];
        let idx = mr_index_json("Pack", "1.2.0", "", "1.21.1", "neoforge-21.1.256", entries.iter());
        assert_eq!(idx["formatVersion"], 1);
        assert_eq!(idx["game"], "minecraft");
        assert_eq!(idx["versionId"], "1.2.0");
        assert_eq!(idx["name"], "Pack");
        assert!(idx.get("summary").is_none());
        let files = idx["files"].as_array().unwrap();
        assert_eq!(files.len(), 3, "only linked files are listed");
        assert_eq!(files[0]["path"], "mods/a.jar");
        assert_eq!(files[0]["hashes"]["sha1"], "sha1-mods/a.jar");
        assert_eq!(files[0]["hashes"]["sha512"], "sha512-mods/a.jar");
        assert_eq!(files[0]["fileSize"], 1);
        assert!(files[0]["downloads"][0].as_str().unwrap().starts_with("https://cdn.modrinth.com/"));
        assert!(files[0].get("env").is_none(), "both sides: no env");
        assert_eq!(files[1]["env"]["client"], "required");
        assert_eq!(files[1]["env"]["server"], "unsupported");
        assert_eq!(files[2]["env"]["client"], "unsupported");
        assert_eq!(files[2]["env"]["server"], "required");
        assert_eq!(idx["dependencies"]["minecraft"], "1.21.1");
        assert_eq!(idx["dependencies"]["neoforge"], "21.1.256");

        // It reads back the way Hopper's import sees it.
        let back: MrIndex = serde_json::from_value(idx).unwrap();
        assert_eq!(back.minecraft(), "1.21.1");
        assert_eq!(back.loader(), "neoforge-21.1.256");
        assert_eq!(back.files[0].project(), Some("AAA"));
    }

    #[test]
    fn mrpack_dependency_keys_use_modrinth_names() {
        let keys = |loader: &str| {
            let mut k: Vec<String> = mr_dependencies("1.20.1", loader).keys().cloned().collect();
            k.sort();
            k
        };
        assert_eq!(keys("fabric-0.16.5"), ["fabric-loader", "minecraft"]);
        assert_eq!(keys("quilt-0.26.0"), ["minecraft", "quilt-loader"]);
        assert_eq!(keys("forge-47.3.0"), ["forge", "minecraft"]);
        assert_eq!(keys(""), ["minecraft"], "vanilla has only minecraft");
        assert_eq!(mr_dependencies("1.20.1", "fabric-0.16.5")["fabric-loader"], "0.16.5");
        assert_eq!(mr_dependencies("1.20.1", "forge-47.3.0")["forge"], "47.3.0");
    }

    #[test]
    fn mrpack_overrides_follow_side() {
        let path = |p: &str, env: &str| entry(p, env, MrFate::Embedded).override_path();
        assert_eq!(path("mods/x.jar", ""), "overrides/mods/x.jar");
        assert_eq!(path("mods/x.jar", "both"), "overrides/mods/x.jar");
        assert_eq!(path("mods/x.jar", "client"), "client-overrides/mods/x.jar");
        assert_eq!(path("resourcepacks/r.zip", "server"), "server-overrides/resourcepacks/r.zip");
    }

    #[test]
    fn mrpack_only_allowed_files_are_embedded() {
        assert_eq!(unlinked_fate(MrOrigin::Local), MrFate::Embedded);
        assert_eq!(unlinked_fate(MrOrigin::Curse(Some(true))), MrFate::Embedded);
        assert!(matches!(unlinked_fate(MrOrigin::Curse(Some(false))), MrFate::LeftOut(_)));
        assert!(matches!(unlinked_fate(MrOrigin::Curse(None)), MrFate::LeftOut(_)));
        assert!(matches!(unlinked_fate(MrOrigin::Modrinth), MrFate::LeftOut(_)));
        assert!(mr_allowed_url("https://cdn.modrinth.com/data/x/versions/y/a.jar"));
        assert!(mr_allowed_url("https://github.com/o/r/releases/download/v1/a.jar"));
        assert!(!mr_allowed_url("https://edge.forgecdn.net/files/1/2/a.jar"));
        assert!(!mr_allowed_url("https://mediafilez.forgecdn.net/files/1/2/a.jar"));
        assert!(!mr_allowed_url("http://cdn.modrinth.com/a.jar"));
    }

    #[test]
    fn mrpack_hashes_are_hex() {
        let (s1, s512) = mr_hashes(b"abc");
        assert_eq!(s1, "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert!(s512.starts_with("ddaf35a193617aba"));
        assert_eq!(s512.len(), 128);
    }

    #[test]
    fn mrpack_writes_index_overrides_and_note() {
        let t = std::env::temp_dir().join(format!("hopper-mrx-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        let root = t.join("inst");
        for d in ["mods", "config", "resourcepacks"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        for f in ["linked", "mine", "zoom", "blocked"] {
            fs::write(root.join(format!("mods/{f}.jar")), b"j").unwrap();
        }
        fs::write(root.join("config/a.toml"), b"a=1").unwrap();
        fs::write(root.join("resourcepacks/rp.zip"), b"r").unwrap();
        let inst = Instance {
            name: "Test Pack".into(),
            root: root.clone(),
            game_version: "1.21.1".into(),
            loader: "fabric-0.16.5".into(),
            ..Default::default()
        };
        let plan = MrPlan {
            entries: vec![
                linked("mods/linked.jar", ""),
                entry("mods/mine.jar", "", MrFate::Embedded),
                entry("mods/zoom.jar", "client", MrFate::Embedded),
                entry("mods/blocked.jar", "", MrFate::LeftOut("the author forbids it".into())),
                entry("resourcepacks/rp.zip", "", MrFate::Embedded),
            ],
        };
        let out = t.join("out.mrpack");
        let jobs = crate::jobs::Jobs::default();
        // resourcepacks isn't included, so its pack stays out.
        let r = write_mrpack(&inst, &plan, "1.0", "By me", &["config"], &out, &jobs.start("x")).unwrap();
        assert_eq!(r.counts, MrCounts { linked: 1, embedded: 2, left_out: 1, embedded_bytes: 2 });
        assert_eq!(r.left_out[0].0, "blocked.jar");
        assert!(!t.join("out.mrpack.part").exists());

        let mut z = zip::ZipArchive::new(fs::File::open(&out).unwrap()).unwrap();
        let names: Vec<String> = z.file_names().map(String::from).collect();
        let has = |n: &str| names.iter().any(|x| x == n);
        assert!(has("modrinth.index.json"));
        assert!(has("overrides/mods/mine.jar"));
        assert!(has("client-overrides/mods/zoom.jar"));
        assert!(has("overrides/config/a.toml"));
        assert!(has(&format!("overrides/{MISSING_NOTE}")));
        assert!(!names.iter().any(|n| n.contains("linked.jar")), "linked files aren't embedded");
        assert!(!names.iter().any(|n| n.contains("blocked.jar")));
        assert!(!names.iter().any(|n| n.contains("rp.zip")));
        let mut s = String::new();
        z.by_name("modrinth.index.json").unwrap().read_to_string(&mut s).unwrap();
        let idx: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(idx["summary"], "By me");
        assert_eq!(idx["dependencies"]["fabric-loader"], "0.16.5");
        assert_eq!(idx["files"].as_array().unwrap().len(), 1);
        assert_eq!(idx["files"][0]["path"], "mods/linked.jar");
        let mut note = String::new();
        z.by_name(&format!("overrides/{MISSING_NOTE}")).unwrap().read_to_string(&mut note).unwrap();
        assert!(note.contains("blocked.jar") && note.contains("forbids"));
        let _ = fs::remove_dir_all(&t);
    }
}

/// A new empty instance with no pack.
pub fn create(
    instances_root: &Path,
    name: &str,
    game_version: &str,
    loader: &str,
) -> anyhow::Result<Instance> {
    let root = unique_dir(instances_root, name);
    fs::create_dir_all(root.join("mods"))?;
    let mut inst = Instance {
        name: name.to_string(),
        root,
        game_version: game_version.to_string(),
        loader: loader.to_string(),
        // Picked at each start from the mods it has by then.
        settings: LaunchSettings::new_instance(0),
        format: crate::instances::FORMAT,
        ..Default::default()
    };
    // No pack art to show, so make one up; an instance without is fine too.
    inst.icon = crate::icongen::write_random(&inst.root).ok().map(|p| p.to_string_lossy().into_owned());
    inst.save()?;
    Ok(inst)
}

#[cfg(test)]
mod tests {
    #[test]
    fn picks_up_browser_downloads() {
        let t = std::env::temp_dir().join(format!("hopper-dl-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        let (dl, root) = (t.join("Downloads"), t.join("inst"));
        fs::create_dir_all(&dl).unwrap();
        fs::create_dir_all(&root).unwrap();
        let body = b"jar bytes".to_vec();
        let sha1 = crate::modrinth::sha1(&body);
        let p = Pending {
            name: "Blocked Mod".into(),
            file_name: "blocked-1.0.jar".into(),
            folder: "mods".into(),
            project_id: 42,
            file_id: 7,
            size: body.len() as u64,
            sha1: sha1.clone(),
            addon: Some(crate::instances::Addon {
                project_id: 42,
                file_id: 7,
                name: "Blocked Mod".into(),
                file_name: "blocked-1.0.jar".into(),
                enabled: true,
                class_id: cf::CLASS_MODS,
                ..Default::default()
            }),
            ..Default::default()
        };
        add_pending(&root, &[p.clone()]).unwrap();
        // Half-written and wrong-content files don't count.
        fs::write(dl.join("blocked-1.0.jar.crdownload"), &body).unwrap();
        fs::write(dl.join("blocked-1.0.jar"), b"other bytes").unwrap();
        assert!(find_download(&p, &dl).is_none());
        // The browser's renamed copy with the right bytes does.
        fs::write(dl.join("blocked-1.0 (1).jar"), &body).unwrap();
        assert_eq!(find_download(&p, &dl), Some(dl.join("blocked-1.0 (1).jar")));

        let mut inst = Instance { root: root.clone(), name: "t".into(), ..Default::default() };
        let placed = place_downloads(&mut inst, &dl).unwrap();
        assert_eq!(placed, ["Blocked Mod"]);
        assert_eq!(fs::read(root.join("mods/blocked-1.0.jar")).unwrap(), body);
        assert!(!dl.join("blocked-1.0 (1).jar").exists());
        assert!(dl.join("blocked-1.0.jar").exists(), "unrelated files stay");
        assert!(pending_downloads(&inst).is_empty());
        assert_eq!(inst.addons.len(), 1);
        assert_eq!(inst.addons[0].project_id, 42);
        fs::remove_dir_all(&t).unwrap();
    }

    /// Work that needs the website-only files (a server updating with its
    /// instance) waits until each lands and is in place, and stops waiting
    /// once the rest won't come.
    #[test]
    fn waits_for_fetched_files_then_goes_on() {
        let t = std::env::temp_dir().join(format!("hopper-fetched-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        let (dl, root) = (t.join("fetched"), t.join("inst"));
        fs::create_dir_all(&dl).unwrap();
        fs::create_dir_all(&root).unwrap();
        let pending = |n: &str, body: &[u8]| Pending {
            name: n.into(),
            file_name: format!("{n}.jar"),
            folder: "mods".into(),
            size: body.len() as u64,
            sha1: crate::modrinth::sha1(body),
            ..Default::default()
        };
        let (a, b) = (b"aaa".to_vec(), b"bbbb".to_vec());
        add_pending(&root, &[pending("a", &a), pending("b", &b)]).unwrap();
        let mut inst = Instance { root: root.clone(), name: "t".into(), ..Default::default() };
        let job = crate::jobs::Jobs::default().start("t");
        // The window saves one file per look, as it would over a minute.
        let looks = std::cell::Cell::new(0);
        let saves = |left: &[Pending]| {
            looks.set(looks.get() + 1);
            match looks.get() {
                1 => fs::write(dl.join("a.jar"), &a).unwrap(),
                2 => fs::write(dl.join("b.jar"), &b).unwrap(),
                _ => {}
            }
            !left.is_empty()
        };
        let left = place_fetched(&mut inst, &[dl.clone()], &saves, &job, Duration::ZERO).unwrap();
        assert!(left.is_empty());
        assert_eq!(fs::read(root.join("mods/a.jar")).unwrap(), a);
        assert_eq!(fs::read(root.join("mods/b.jar")).unwrap(), b);

        // A file the window gave up on: no endless wait, and it's still listed.
        add_pending(&root, &[pending("c", b"c")]).unwrap();
        let left = place_fetched(&mut inst, &[dl.clone()], &|_| false, &job, Duration::ZERO).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].file_name, "c.jar");
        fs::remove_dir_all(&t).unwrap();
    }

    /// The game keeps the old jar open: a website-only update goes in anyway,
    /// and the old one leaves once the game lets go.
    #[cfg(windows)]
    #[test]
    fn places_beside_a_jar_the_game_holds() {
        use std::os::windows::fs::OpenOptionsExt as _;
        let t = std::env::temp_dir().join(format!("hopper-held-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        let (dl, root) = (t.join("fetched"), t.join("inst"));
        fs::create_dir_all(&dl).unwrap();
        fs::create_dir_all(root.join("mods")).unwrap();
        fs::write(root.join("mods/old.jar"), b"old").unwrap();
        fs::write(dl.join("new.jar"), b"new").unwrap();
        add_pending(&root, &[Pending {
            name: "M".into(),
            file_name: "new.jar".into(),
            folder: "mods".into(),
            size: 3,
            sha1: crate::modrinth::sha1(b"new"),
            replaces: "old.jar".into(),
            ..Default::default()
        }])
        .unwrap();
        let held = fs::OpenOptions::new().read(true).share_mode(1 | 2).open(root.join("mods/old.jar")).unwrap();
        let mut inst = Instance { root: root.clone(), name: "t".into(), ..Default::default() };
        assert_eq!(place_downloads(&mut inst, &dl).unwrap(), ["M"]);
        assert_eq!(fs::read(root.join("mods/new.jar")).unwrap(), b"new");
        assert!(pending_downloads(&inst).is_empty());
        assert_eq!(crate::locked::list(&root).len(), 1);
        drop(held);
        assert_eq!(crate::locked::flush(&root), 1);
        assert!(!root.join("mods/old.jar").exists());
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn pages_to_fetch_opens_each_page_once() {
        let page = |name: &str, url: &str| Pending { name: name.into(), file_name: format!("{name}.jar"), url: url.into(), ..Default::default() };
        let list = vec![
            page("Ars 'n Spells", "https://www.curseforge.com/minecraft/mc-mods/ars-n-spells/download/1"),
            page("Kaleidoscope Flora", "https://www.curseforge.com/minecraft/mc-mods/kflora/download/2"),
            // Listed twice (two folders): one page.
            page("Kaleidoscope Flora", " https://www.curseforge.com/minecraft/mc-mods/kflora/download/2 "),
            // No page to open: stays a "Download by hand" row.
            page("CC: Tweaked", ""),
        ];
        let mut tried = std::collections::HashSet::new();
        let first = pages_to_fetch(&list, &tried);
        assert_eq!(
            first,
            vec![
                "https://www.curseforge.com/minecraft/mc-mods/ars-n-spells/download/1".to_string(),
                "https://www.curseforge.com/minecraft/mc-mods/kflora/download/2".to_string(),
            ]
        );
        // Opened once: a page that didn't come waits for Retry.
        tried.extend(first);
        assert!(pages_to_fetch(&list, &tried).is_empty());
        // A new file the group adds later still opens.
        let mut more = list.clone();
        more.push(page("Jade", "https://www.curseforge.com/minecraft/mc-mods/jade/download/3"));
        assert_eq!(pages_to_fetch(&more, &tried), vec!["https://www.curseforge.com/minecraft/mc-mods/jade/download/3".to_string()]);
        assert!(pages_to_fetch(&[], &tried).is_empty());
    }

    #[test]
    fn add_pending_replaces_older_file_of_same_project_and_remove_drops_it() {
        let root = std::env::temp_dir().join(format!("hopper-pending-proj-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let inst = Instance { root: root.clone(), name: "t".into(), ..Default::default() };
        let old = Pending { name: "Entity Culling".into(), file_name: "ec-1.0.jar".into(), project_id: 448_233, file_id: 1, ..Default::default() };
        let newer = Pending { name: "Entity Culling".into(), file_name: "ec-1.1.jar".into(), project_id: 448_233, file_id: 2, ..Default::default() };
        let other = Pending { name: "Other".into(), file_name: "other.jar".into(), project_id: 99, file_id: 3, ..Default::default() };
        add_pending(&root, &[old, other]).unwrap();
        add_pending(&root, &[newer]).unwrap();
        let got: Vec<(u64, u64)> = pending_downloads(&inst).into_iter().map(|p| (p.project_id, p.file_id)).collect();
        assert_eq!(got, [(99, 3), (448_233, 2)]);
        assert!(remove_pending_projects(&root, &[448_233]).unwrap());
        let got: Vec<(u64, u64)> = pending_downloads(&inst).into_iter().map(|p| (p.project_id, p.file_id)).collect();
        assert_eq!(got, [(99, 3)]);
        assert!(!remove_pending_projects(&root, &[448_233]).unwrap());
        let _ = fs::remove_dir_all(&root);
    }

    use super::*;

    #[test]
    fn unique_dirs_do_not_collide() {
        let root = std::env::temp_dir().join(format!("hopper-uniq-{}", std::process::id()));
        fs::create_dir_all(root.join("Pack")).unwrap();
        assert_eq!(unique_dir(&root, "Pack"), root.join("Pack (2)"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn export_then_read_manifest() {
        let root = std::env::temp_dir().join(format!("hopper-exp-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mut inst = create(&root, "Test", "1.21.1", "neoforge-21.1.256").unwrap();
        fs::create_dir_all(inst.root.join("config")).unwrap();
        fs::write(inst.root.join("config/a.toml"), "x=1").unwrap();
        fs::write(inst.root.join("mods/loose.jar"), "jar").unwrap();
        inst.addons.push(crate::instances::Addon {
            project_id: 1,
            file_id: 2,
            file_name: "t.jar".into(),
            enabled: true,
            ..Default::default()
        });
        let out = root.join("out.zip");
        export(&inst, "1.0", "me", &["config"], &out).unwrap();
        let m = read_manifest(&out).unwrap();
        assert_eq!(m.files.len(), 1);
        assert_eq!(m.loader(), "neoforge-21.1.256");
        let z = zip::ZipArchive::new(fs::File::open(&out).unwrap()).unwrap();
        let names: Vec<_> = z.file_names().collect();
        assert!(names.contains(&"overrides/config/a.toml"));
        assert!(names.contains(&"overrides/mods/loose.jar"));
        let _ = fs::remove_dir_all(&root);
    }
}

/// End to end against real CurseForge, in a temp folder:
/// `cargo test real_end_to_end -- --ignored --nocapture`
#[cfg(test)]
#[test]
#[ignore]
fn real_end_to_end() {
    crate::env::load(Path::new(".env"));
    let root = std::env::temp_dir().join("hopper-e2e");
    let _ = fs::remove_dir_all(&root);
    let jobs = crate::jobs::Jobs::default();

    // A fresh instance, then JEI (238222) with dependencies.
    let mut inst = create(&root, "E2E", "1.21.1", "neoforge-21.1.256").unwrap();
    let jei = cf::get_mod(238222).unwrap();
    let f = crate::install::best_file(jei.id, jei.class_id, &inst)
        .unwrap()
        .unwrap();
    let job = jobs.start("jei");
    let added = crate::install::install(&mut inst, &jei, &f, &job).unwrap();
    println!("installed {added:?} -> {}", f.file_name);
    assert!(inst.mods_dir().join(&f.file_name).exists());

    // Pretend we have an older JEI and check the update path.
    // JEI's 1.21.1 builds are betas: on the Beta channel an older beta
    // must offer the newest one.
    let older = cf::files(jei.id, "1.21.1", cf::Loader::NeoForge)
        .unwrap()
        .into_iter()
        .nth(3)
        .unwrap();
    inst.settings.release_channel = 2;
    inst.addons[0].file_id = older.id;
    inst.addons[0].release_type = older.release_type;
    let ups = crate::install::check_updates(&inst, crate::sources::Check::Auto).unwrap();
    println!(
        "updates: {:?}",
        ups.iter().map(|u| &u.file.file_name).collect::<Vec<_>>()
    );
    assert_eq!(ups.len(), 1);
    let (logs, all) =
        crate::install::changelogs(&inst, jei.id, older.id, Some(&ups[0].file), false).unwrap();
    assert!(all.len() > logs.len());
    println!("changelog entries: {}", logs.len());
    assert!(logs.len() >= 3 && logs.last().unwrap().installed);

    // Disable, enable, remove.
    crate::install::set_enabled(&mut inst, 0, false).unwrap();
    assert!(
        inst.mods_dir()
            .join(format!("{}.disabled", f.file_name))
            .exists()
    );
    crate::install::set_enabled(&mut inst, 0, true).unwrap();
    crate::install::remove(&mut inst, 0).unwrap();
    assert!(!inst.mods_dir().join(&f.file_name).exists());

    // A small real modpack.
    let pack = cf::get_mod(1459394).unwrap();
    let pf = cf::file(pack.id, pack.main_file_id).unwrap();
    let job = jobs.start("pack");
    let p = install(&root, &pack, &pf, &job).unwrap();
    let state = jobs.snapshot();
    println!(
        "pack {} -> {} addons, loader {}, notes {:?}",
        p.name,
        p.addons.len(),
        p.loader,
        state.last().map(|j| &j.notes)
    );
    assert!(!p.addons.is_empty());
    let reloaded = crate::instances::load(&p.root).unwrap();
    assert_eq!(reloaded.addons.len(), p.addons.len());

    // Export it and read it back.
    let out = root.join("export.zip");
    export(&p, "1.0", "me", &["config"], &out).unwrap();
    assert!(read_manifest(&out).unwrap().files.len() >= p.addons.len() - 1);

    // Import the export back from disk.
    let job = jobs.start("import");
    let imported = import_zip(&root, &out, &job).unwrap();
    println!(
        "imported {} -> {} addons",
        imported.name,
        imported.addons.len()
    );
    assert!(imported.addons.len() + 3 >= p.addons.len());
    assert!(imported.root != p.root);
    let _ = fs::remove_dir_all(&root);
}

// ── Modrinth packs (.mrpack) ─────────────────────────────────────────

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct MrIndex {
    pub(crate) name: String,
    version_id: String,
    pub(crate) files: Vec<MrIndexFile>,
    dependencies: HashMap<String, String>,
}

#[derive(serde::Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct MrIndexFile {
    pub(crate) path: String,
    pub(crate) hashes: HashMap<String, String>,
    downloads: Vec<String>,
    pub(crate) env: Option<HashMap<String, String>>,
    file_size: u64,
}

impl MrIndexFile {
    /// The Modrinth project it's from, read from its download URL
    /// (cdn.modrinth.com/data/<project>/versions/…).
    pub(crate) fn project(&self) -> Option<&str> {
        self.downloads.iter().find_map(|u| {
            let rest = u.split("/data/").nth(1)?;
            rest.split('/').next().filter(|p| !p.is_empty())
        })
    }
}

impl MrIndex {
    /// The Minecraft version it's for.
    pub(crate) fn minecraft(&self) -> String {
        self.dependencies.get("minecraft").cloned().unwrap_or_default()
    }

    /// Hopper's loader id, e.g. "neoforge-21.1.256".
    pub(crate) fn loader(&self) -> String {
        for (key, kind) in [
            ("neoforge", "neoforge"),
            ("forge", "forge"),
            ("fabric-loader", "fabric"),
            ("quilt-loader", "quilt"),
        ] {
            if let Some(v) = self.dependencies.get(key) {
                return format!("{kind}-{v}");
            }
        }
        String::new()
    }
}

/// Installs a Modrinth modpack version as a new instance.
pub fn install_mrpack(
    instances_root: &Path,
    pack: &cf::Mod,
    file: &cf::File,
    job: &Job,
) -> anyhow::Result<Instance> {
    let zip_path = fetch_mrpack(file, job)?;
    let index = read_mr_index(&zip_path)?;

    let root = unique_dir(instances_root, &pack.name);
    in_new_folder(&root, || {
        let mut inst = Instance {
            name: pack.name.clone(),
            root: root.clone(),
            game_version: index
                .dependencies
                .get("minecraft")
                .cloned()
                .unwrap_or_default(),
            loader: index.loader(),
            icon: pack.icon().map(str::to_string),
            // Modrinth packs give no memory: Hopper picks by their size.
            settings: LaunchSettings::new_instance(0),
            format: crate::instances::FORMAT,
            ..Default::default()
        };
        apply_mrpack(&mut inst, pack, file, &zip_path, &index, None, job)?;
        Ok(inst)
    })
}

/// Imports a `.mrpack` from disk. When the file is a published Modrinth
/// pack version (found by its sha1) the instance can update like one
/// installed from Browse; otherwise it's a plain instance.
pub fn import_mrpack(instances_root: &Path, path: &Path, job: &Job) -> anyhow::Result<Instance> {
    let index = read_mr_index(path)?;
    job.detail("Looking the pack up on Modrinth");
    let bytes = fs::read(path)?;
    let sha1 = crate::modrinth::sha1(&bytes);
    let published = crate::modrinth::versions_by_sha1(std::slice::from_ref(&sha1))
        .ok()
        .and_then(|m| m.get(&sha1).cloned())
        .and_then(|v| {
            let p = crate::modrinth::project(&v.project_id).ok()?;
            Some((
                crate::modrinth::project_to_mod(&p, ""),
                crate::modrinth::version_to_file(&v),
            ))
        });
    let (pack, file) = published.clone().unwrap_or_else(|| {
        let name = if index.name.is_empty() {
            path.file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or("Imported pack".into())
        } else {
            index.name.clone()
        };
        (
            cf::Mod {
                name,
                ..Default::default()
            },
            cf::File {
                file_name: path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                ..Default::default()
            },
        )
    });
    let root = unique_dir(instances_root, &pack.name);
    in_new_folder(&root, || {
        let mut inst = Instance {
            name: pack.name.clone(),
            root: root.clone(),
            game_version: index
                .dependencies
                .get("minecraft")
                .cloned()
                .unwrap_or_default(),
            loader: index.loader(),
            icon: pack.icon().map(str::to_string),
            // Modrinth packs give no memory: Hopper picks by their size.
            settings: LaunchSettings::new_instance(0),
            format: crate::instances::FORMAT,
            ..Default::default()
        };
        apply_mrpack(&mut inst, &pack, &file, path, &index, None, job)?;
        if crate::sources::carry::attach(&mut inst, &crate::sources::carry::read_pack(fs::File::open(path)?)) > 0 {
            inst.save()?;
        }
        if published.is_none() {
            // Not on Modrinth: nothing to update from.
            inst.pack = None;
            for a in &mut inst.addons {
                a.from_pack = true;
            }
            inst.save()?;
        }
        Ok(inst)
    })
}

/// Override folders of a Modrinth pack, later ones on top.
pub(crate) const MR_OVERRIDES: [&str; 2] = ["overrides", "client-overrides"];

/// The cache file for a Modrinth pack version: by version id (or the
/// file's sha1), so two packs with the same file name never collide.
fn mrpack_cache_name(file: &cf::File) -> String {
    let mr = file.modrinth.as_ref();
    let key = mr
        .map(|m| m.version_id.as_str())
        .filter(|v| !v.is_empty())
        .map(|v| format!("mr-{v}"))
        .or_else(|| file.sha1().map(|h| format!("sha1-{h}")))
        .or_else(|| (file.id != 0).then(|| format!("id-{}", file.id)))
        .unwrap_or_else(|| {
            let url = file.download_url.as_deref().unwrap_or_default();
            format!(
                "url-{}",
                sha1_smol::Sha1::from(format!("{url}\n{}", file.file_name)).digest()
            )
        });
    format!("{}.mrpack", Instance::folder_name(&key))
}

pub(crate) fn fetch_mrpack(file: &cf::File, job: &Job) -> anyhow::Result<PathBuf> {
    fetch_mrpack_in(&cache_dir(), file, job)
}

fn fetch_mrpack_in(cache: &Path, file: &cf::File, job: &Job) -> anyhow::Result<PathBuf> {
    let url = file.download_url.clone().context("pack has no download")?;
    let zip_path = cache.join(mrpack_cache_name(file));
    if !checked_cache_hit(&zip_path, &file.expect(), job)? {
        job.detail(format!("Downloading {}", file.file_name));
        let total = file.file_length as usize;
        cf::download_checked(&url, &zip_path, &file.expect(), Some(job), |n| {
            job.progress(n as usize, total)
        })?;
    }
    Ok(zip_path)
}

pub(crate) fn read_mr_index(zip_path: &Path) -> anyhow::Result<MrIndex> {
    let mut z = zip::ZipArchive::new(fs::File::open(zip_path)?)?;
    let mut text = String::new();
    z.by_name("modrinth.index.json")
        .context("not a Modrinth pack")?
        .read_to_string(&mut text)?;
    let index: MrIndex = serde_json::from_str(&text)?;
    crate::hosting::create::check_versions(&index.minecraft(), &index.loader())?;
    Ok(index)
}

/// Moves a Modrinth pack instance to another pack version. Nothing in the
/// instance changes until every file is downloaded and checked.
pub fn update_mrpack(
    inst: &mut Instance,
    pack: &cf::Mod,
    file: &cf::File,
    overrides: Option<&Overrides>,
    job: &Job,
) -> anyhow::Result<Applied> {
    let zip_path = fetch_mrpack(file, job)?;
    let index = read_mr_index(&zip_path)?;
    let done = apply_mrpack(inst, pack, file, &zip_path, &index, overrides, job)?;
    name_override_jars(inst, job);
    Ok(done)
}

/// Updates or switches whichever site the pack came from. Override files
/// follow `overrides`; `None` merges them the safe way (see `packdiff`):
/// files only you changed are kept, changes to different lines are merged,
/// and where both changed the same lines the pack's copy wins only in pack
/// content folders (quests, scripts…), with yours backed up.
pub fn update_any(
    inst: &mut Instance,
    pack_id: u64,
    file: &cf::File,
    overrides: Option<&Overrides>,
    job: &Job,
) -> anyhow::Result<Applied> {
    // Your own update is one row in History; a file that arrives later from
    // the website joins it.
    let _row = crate::actor::ensure_batch(&inst.root, crate::actor::Who::you());
    let _moving = crate::synccore::local::pack_moving(&inst.root);
    let merged;
    let overrides = match overrides {
        Some(o) => o,
        None => {
            let plan = crate::packdiff::plan(inst, file, job)?;
            // Mods you turned off stay off.
            merged = plan.decisions_with(&plan.default_take(), &plan.default_choices());
            &merged
        }
    };
    let m = crate::source::get_mod(pack_id)?;
    // Settings the new version writes are the pack's, not the player's:
    // shared settings (`configsync`) must not send them as changes of theirs.
    let settings_before = crate::configsync::before_pack_update(&inst.root);
    let addons_before = inst.addons.clone();
    let jars = |inst: &Instance| -> HashSet<String> {
        inst.addons.iter().filter_map(|a| inst.addon_path(a).strip_prefix(&inst.root).ok().map(|p| p.to_string_lossy().replace('\\', "/"))).collect()
    };
    let jars_before = jars(inst);
    let mut done = if crate::modrinth::is_mr(pack_id) {
        update_mrpack(inst, &m, file, Some(overrides), job)?
    } else {
        update(inst, &m, file, Some(overrides), job)?
    };
    crate::configsync::after_pack_update(&inst.root, &settings_before);
    // A read of the folder between an old jar leaving and the new one
    // landing noted the mod as removed: it was updated.
    crate::actor::note_swaps(&addons_before, &inst.addons, &inst.root);
    // Mods the pack dropped are the pack's change, not missing ones.
    let dropped = crate::synccore::local::dropped_by_pack(&addons_before, &inst.addons);
    crate::synccore::local::note_pack_dropped(&inst.root, dropped, crate::actor::own_batch(&inst.root).as_deref());
    // Mods you had turned off stay off unless you chose to turn them on.
    if !overrides.enable.is_empty() {
        for pid in &overrides.enable {
            if let Some(i) = inst.addons.iter().position(|a| a.project_id == *pid && !a.enabled && !overrides.leaves(a)) {
                // History notes it was off, so Undo turns it off again.
                let a = &inst.addons[i];
                let jar = inst.root.join(a.folder()).join(&a.file_name);
                let jar = if jar.exists() { jar } else { crate::sync::disabled_path(&jar) };
                if let Err(e) = crate::backups::note_before_switch(&inst.root, &jar) {
                    log::warn!("noting {} before turning it on: {e:#}", a.file_name);
                }
                crate::install::set_enabled(inst, i, true)?;
            }
        }
        inst.save()?;
    }
    let jars_after = jars(inst);
    done.came.extend(jars_after.difference(&jars_before).cloned());
    done.went.extend(jars_before.difference(&jars_after).cloned());
    for v in [&mut done.came, &mut done.went] {
        v.sort();
        v.dedup();
    }
    Ok(done)
}

/// [`update_any`] for the pack version a followed or group pack moved to:
/// the usual choices (mods you turned off stay off, removed ones stay
/// out), and mods kept only on this PC stay exactly as they are. An update
/// the player starts goes through [`update_any`] and may change them.
pub fn update_any_synced(inst: &mut Instance, pack_id: u64, file: &cf::File, job: &Job) -> anyhow::Result<()> {
    let plan = crate::packdiff::plan(inst, file, job)?;
    synced_with(inst, pack_id, file, &plan, job)
}

/// [`update_any_synced`] for the pack version a group pack moved to. It
/// never stops to ask: friends open Hopper and press Play. Each file the
/// update decides ends as it did on the updater's PC (`picks`, carried in
/// the record; [`crate::packdiff::UpdatePlan::follow_picks`]), except the
/// player's own preference files; a record without picks (an older Hopper)
/// keeps this PC's safe defaults. A mod of the player's that needs one the
/// pack drops keeps it. Returns plain notes of what stayed theirs.
pub fn update_group_pack(
    inst: &mut Instance,
    pack_id: u64,
    file: &cf::File,
    mode: &crate::synccore::PackMode,
    picks: &crate::packpicks::PackPicks,
    job: &Job,
) -> anyhow::Result<Vec<String>> {
    use crate::synccore::ConfigMode;
    let plan = crate::packdiff::plan(inst, file, job)?;
    // The mode is what the record stated for friends: a clean update here
    // is this PC's own and never reaches theirs unless "for everyone" was
    // ticked. A clean update settles every conflict itself.
    let mut o = match mode.friends {
        ConfigMode::Clean => plan.clean_decisions_with(mode.keep_off),
        ConfigMode::Keep => {
            let mut o = plan.keep_decisions(mode.keep_off);
            plan.follow_picks(&inst.root, &mut o, picks);
            o
        }
    };
    let notes = match mode.friends {
        ConfigMode::Keep => plan.follow_notes(&inst.root, &o, picks),
        ConfigMode::Clean => plan.needed.iter().map(|n| format!("Kept {}: {} needs it.", n.name, n.by)).collect(),
    };
    // The safe side of "a mod of yours needs one the pack drops": kept, so
    // the game still starts. The updater's own choice for it arrives as that
    // mod's record and lands after this.
    o.keep_dropped = plan.needed.iter().map(|n| n.file.to_lowercase()).collect();
    o.only_here = inst.only_here.keys().cloned().collect();
    update_any(inst, pack_id, file, Some(&o), job)?;
    crate::server_pack_update::note_picks(&inst.root, file.id, &o.carry);
    Ok(notes)
}

fn synced_with(inst: &mut Instance, pack_id: u64, file: &cf::File, plan: &crate::packdiff::UpdatePlan, job: &Job) -> anyhow::Result<()> {
    let mut o = plan.decisions_with(&plan.default_take(), &plan.default_choices());
    o.only_here = inst.only_here.keys().cloned().collect();
    update_any(inst, pack_id, file, Some(&o), job).map(|_| ())
}

/// A pack path that stays inside the instance: relative, no `..`, no
/// drive or UNC prefix.
fn safe_pack_path(path: &str) -> bool {
    crate::configdiff::safe_rel(path)
        && !path.contains('\\')
        && Path::new(path)
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
}

/// Folder class and file name of a pack file Hopper lists as a project:
/// one directly in mods/, resourcepacks/ or shaderpacks/.
fn listed_folder(path: &str) -> Option<(u32, &str)> {
    let (dir, name) = path.split_once('/')?;
    if name.is_empty() || name.contains('/') {
        return None;
    }
    let class = match dir {
        "mods" => cf::CLASS_MODS,
        "resourcepacks" => cf::CLASS_RESOURCE_PACKS,
        "shaderpacks" => cf::CLASS_SHADERS,
        _ => return None,
    };
    Some((class, name))
}

impl MrIndexFile {
    pub(crate) fn sha1(&self) -> String {
        self.hashes
            .get("sha1")
            .map(|h| h.to_ascii_lowercase())
            .unwrap_or_default()
    }

    pub(crate) fn file_name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }
}

/// The entry for a pack file nobody identified: no project, just its name
/// and hash, so later updates can replace or remove it.
fn plain_pack_addon(path: &str, sha1: &str) -> Option<crate::instances::Addon> {
    let (class_id, name) = listed_folder(path)?;
    let stem = name
        .strip_suffix(".jar")
        .or_else(|| name.strip_suffix(".zip"))
        .unwrap_or(name);
    Some(crate::instances::Addon {
        file_name: name.to_string(),
        name: stem.to_string(),
        enabled: true,
        from_pack: true,
        class_id,
        date_added: crate::time::now_iso(),
        mr_sha1: sha1.to_string(),
        ..Default::default()
    })
}

/// A pack file's plain entry ([`plain_pack_addon`]) named through what
/// Modrinth said of its hash, so updates and icons work. `None` when
/// Modrinth doesn't know the file.
fn named_on_modrinth(
    plain: &crate::instances::Addon,
    versions: &HashMap<String, crate::modrinth::Version>,
    projects: &[crate::modrinth::Project],
) -> Option<crate::instances::Addon> {
    let v = versions.get(&plain.mr_sha1)?;
    let p = projects.iter().find(|p| p.id == v.project_id)?;
    let m = crate::modrinth::project_to_mod(p, "");
    let mut mr_file = crate::modrinth::version_to_file(v);
    if let Some(mr) = mr_file.modrinth.as_mut() {
        mr.sha1 = plain.mr_sha1.clone();
    }
    let mut a = addon_from(&m, &mr_file, true);
    a.file_name = plain.file_name.clone();
    a.class_id = plain.class_id;
    a.env = crate::modrinth::env(&p.client_side, &p.server_side).to_string();
    Some(a)
}

/// The file a Modrinth pack's index lists for a mod: by its file name
/// (`name`, as a code names a pack mod: "n:<file name>") or by its Modrinth
/// project (`project`, an addon's hashed id), client files only.
pub(crate) fn mr_index_file<'a>(index: &'a MrIndex, name: Option<&str>, project: Option<u64>) -> Option<&'a MrIndexFile> {
    index
        .files
        .iter()
        .filter(|f| !f.env.as_ref().and_then(|e| e.get("client")).is_some_and(|c| c == "unsupported"))
        .find(|f| {
            name.is_some_and(|n| f.file_name().eq_ignore_ascii_case(n))
                || project.is_some_and(|p| f.project().is_some_and(|fp| crate::modrinth::num_id(fp) == p))
        })
}

/// Puts a Modrinth pack's own file `f` back: downloaded again from the
/// pack's own links (checked against the pack's hash), in place of whatever
/// file of the same mod is there now (that one goes to History), on, and
/// counted as the pack's. How a group member's Undo of an update or removal
/// of a pack mod ("as the pack has it") lands here.
pub(crate) fn put_back_mr_file(inst: &mut Instance, f: &MrIndexFile, job: &Job, download: MrDownload, lookup: &dyn Fn(&[String]) -> MrLookup) -> anyhow::Result<()> {
    let sha1 = f.sha1();
    let plain = plain_pack_addon(&f.path, &sha1).with_context(|| format!("{} isn't in a folder Hopper keeps track of", f.path))?;
    let project = f.project().map(crate::modrinth::num_id);
    // The same mod: its project when the link names one, else the file name.
    let is_it = |a: &crate::instances::Addon| {
        project.is_some_and(|p| a.project_id == p) || a.file_name.trim_end_matches(".disabled").eq_ignore_ascii_case(&plain.file_name)
    };
    let here = inst.addons.iter().position(|a| is_it(a));
    let same = here.is_some_and(|i| {
        let a = &inst.addons[i];
        a.file_name.eq_ignore_ascii_case(&plain.file_name) && (a.mr_sha1.eq_ignore_ascii_case(&sha1) || fs::read(inst.addon_path(a)).is_ok_and(|b| crate::modrinth::sha1(&b) == sha1))
    });
    if !same {
        let tmp = inst.root.join(plain.folder()).join(format!("{}.hopper-tmp", plain.file_name));
        if let Some(p) = tmp.parent() {
            fs::create_dir_all(p)?;
        }
        let expect = cf::Expect { len: f.file_size, sha1: sha1.clone() };
        let mut last = anyhow::anyhow!("the pack gives no download link for {}", plain.file_name);
        let mut got = false;
        for url in &f.downloads {
            match download(url, &tmp, &expect, job) {
                Ok(()) => {
                    got = true;
                    break;
                }
                Err(e) => last = e,
            }
        }
        if !got {
            let _ = fs::remove_file(&tmp);
            return Err(last);
        }
        let (versions, projects) = if sha1.is_empty() { Default::default() } else { lookup(std::slice::from_ref(&sha1)) };
        let mut new = named_on_modrinth(&plain, &versions, &projects).unwrap_or(plain.clone());
        if new.project_id == 0
            && let Some(p) = project
        {
            new.project_id = p;
            new.mr_project = f.project().unwrap_or_default().to_string();
        }
        let old = crate::install::take_old(inst, |a| is_it(a))?;
        if let Err(e) = crate::install::replace_addon(inst, old, new, &tmp) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
    }
    let at = inst.addons.iter().position(|a| a.file_name.eq_ignore_ascii_case(&plain.file_name));
    if let Some(i) = at {
        inst.addons[i].from_pack = true;
        if !inst.addons[i].enabled {
            crate::install::set_enabled_later(inst, i, true)?;
        }
    }
    Ok(())
}

/// [`put_back_mr_file`] online: the pack's links, Modrinth for its name.
pub(crate) fn put_back_mr_file_online(inst: &mut Instance, f: &MrIndexFile, job: &Job) -> anyhow::Result<()> {
    put_back_mr_file(inst, f, job, &|url, dest, expect, job| cf::download_checked(url, dest, expect, Some(job), |_| {}), &lookup_on_modrinth)
}

/// Modrinth versions (by sha1) and their projects.
pub(crate) type MrLookup = (
    HashMap<String, crate::modrinth::Version>,
    Vec<crate::modrinth::Project>,
);

/// Downloads `url` to `dest`, checked against the expectation.
type MrDownload<'a> = &'a (dyn Fn(&str, &Path, &cf::Expect, &Job) -> anyhow::Result<()> + Sync);

pub(crate) fn lookup_on_modrinth(hashes: &[String]) -> MrLookup {
    let versions = crate::modrinth::versions_by_sha1(hashes).unwrap_or_default();
    let projects = crate::modrinth::projects(
        &versions
            .values()
            .map(|v| v.project_id.clone())
            .collect::<Vec<_>>(),
    )
    .unwrap_or_default();
    (versions, projects)
}

fn apply_mrpack(
    inst: &mut Instance,
    pack: &cf::Mod,
    file: &cf::File,
    zip_path: &Path,
    index: &MrIndex,
    overrides: Option<&Overrides>,
    job: &Job,
) -> anyhow::Result<Applied> {
    apply_mrpack_with(
        inst,
        pack,
        file,
        zip_path,
        index,
        overrides,
        job,
        &|url, dest, expect, job| cf::download_checked(url, dest, expect, Some(job), |_| {}),
        &lookup_on_modrinth,
    )
}

#[allow(clippy::too_many_arguments)]
fn apply_mrpack_with(
    inst: &mut Instance,
    pack: &cf::Mod,
    file: &cf::File,
    zip_path: &Path,
    index: &MrIndex,
    overrides: Option<&Overrides>,
    job: &Job,
    download: MrDownload,
    lookup: &dyn Fn(&[String]) -> MrLookup,
) -> anyhow::Result<Applied> {
    let root = inst.root.clone();
    // Client files only; servers get their own.
    let mut files: Vec<MrIndexFile> = Vec::new();
    for f in &index.files {
        let client = f.env.as_ref().and_then(|e| e.get("client"));
        if client.is_some_and(|c| c == "unsupported") {
            continue;
        }
        if !safe_pack_path(&f.path) {
            job.note(format!(
                "Skipped {}: the path leaves the instance folder",
                f.path
            ));
            continue;
        }
        // A pack mod you removed stays out.
        if overrides.is_some_and(|o| o.leave_out.contains(&format!("rp:{}", f.path))) {
            continue;
        }
        // A mod you updated yourself keeps your file.
        if f.project().is_some_and(|p| keeps_mine(overrides, crate::modrinth::num_id(p))) {
            continue;
        }
        // A file kept only on this PC (known by its name) stays as it is.
        if overrides.is_some_and(|o| o.only_here.contains(&format!("n:{}", f.file_name().to_lowercase()))) {
            continue;
        }
        files.push(f.clone());
    }
    let keep: HashSet<String> = files.iter().map(|f| f.file_name().to_lowercase()).collect();

    // Files already in place (same hash) are not fetched again.
    let present: HashSet<String> = inst
        .addons
        .iter()
        .filter(|a| !a.mr_sha1.is_empty() && inst.addon_path(a).exists())
        .map(|a| a.mr_sha1.to_ascii_lowercase())
        .collect();
    let todo: Vec<MrIndexFile> = files
        .into_iter()
        .filter(|f| {
            let sha1 = f.sha1();
            if sha1.is_empty() {
                return true;
            }
            if listed_folder(&f.path).is_some() {
                !present.contains(&sha1)
            } else {
                // Untracked files: compare what is on disk.
                fs::read(root.join(&f.path))
                    .map_or(true, |b| crate::modrinth::sha1(&b) != sha1)
            }
        })
        .collect();

    let staging = Staging::new(&root)?;
    let counting = Counting {
        unit: Unit::Files,
        bytes: todo.iter().map(|f| f.file_size).sum(),
        name: &|f: &MrIndexFile| f.file_name().to_string(),
        outcome: &fetched_outcome,
    };
    let got = parallel(&todo, job, counting, |i, f| {
        if job.is_cancelled() {
            return Fetched::Failed("Cancelled".into());
        }
        let tmp = staging.path(i, f.file_name());
        let expect = cf::Expect {
            len: f.file_size,
            sha1: f.sha1(),
        };
        // A pack's links are direct downloads, not pages the download window
        // could get a file from: one that doesn't work counts as failed.
        let pending = |reason: String| {
            let p = Pending {
                name: f.file_name().to_string(),
                file_name: f.file_name().to_string(),
                folder: f
                    .path
                    .rsplit_once('/')
                    .map(|(d, _)| d.to_string())
                    .unwrap_or_default(),
                reason,
                size: f.file_size,
                sha1: f.sha1(),
                addon: plain_pack_addon(&f.path, &f.sha1()),
                ..Default::default()
            };
            Fetched::Pending(p)
        };
        // Mirrors in order.
        let mut last = None;
        for url in &f.downloads {
            match download(url, &tmp, &expect, job) {
                Ok(()) => {
                    return Fetched::Done(Staged {
                        addon: plain_pack_addon(&f.path, &f.sha1()),
                        rel: f.path.clone(),
                        tmp,
                    });
                }
                Err(e) => last = Some(e),
            }
        }
        match last {
            None => pending("the pack gives no download link".into()),
            Some(_) if job.is_cancelled() => Fetched::Failed("Cancelled".into()),
            Some(e) if refused(&e) => pending(crate::plain_error::plain(format!("{e:#}"))),
            Some(e) => Fetched::Failed(format!("{}: {e:#}", f.path)),
        }
    });
    let (mut staged, pending) = sort_fetched(got, job)?;

    // Name the pack's files through Modrinth so updates and icons work.
    // Files it doesn't know stay listed under their file names.
    job.detail("Looking up pack files on Modrinth");
    let hashes: Vec<String> = staged
        .iter()
        .filter_map(|s| s.addon.as_ref())
        .map(|a| a.mr_sha1.clone())
        .filter(|h| !h.is_empty())
        .collect();
    let (versions, projects) = lookup(&hashes);
    for s in &mut staged {
        let Some(plain) = s.addon.as_mut() else {
            continue;
        };
        if let Some(a) = named_on_modrinth(plain, &versions, &projects) {
            *plain = a;
        }
    }
    // Mods kept only on this PC keep their file (or stay out).
    staged.retain(|s| !s.addon.as_ref().is_some_and(|a| leaves(overrides, a)));

    // Everything is here: now change the instance. Pack files the new
    // version dropped go to backups; files you added stay.
    if let Some(mc) = index.dependencies.get("minecraft") {
        inst.game_version = mc.clone();
    }
    inst.loader = index.loader();
    inst.cf_change = None;
    adopt_kept(inst, overrides);
    // The jars its overrides ship are the pack's own, as in a CurseForge pack.
    let shipped = mr_shipped_set(zip_path, overrides);
    // Nothing else changes the mods until the moved files are saved.
    let edit = crate::instances::edit_lock(&inst.root);
    commit(inst, staged, |a| {
        (a.from_pack || overrides.is_some_and(|o| o.wipe))
            && !keep.contains(&a.file_name.to_lowercase())
            && !keeps_mine(overrides, a.project_id)
            && !leaves(overrides, a)
            && !crate::packjar::ships_row(&shipped, a)
    })?;
    drop(staging);
    note_pending(job, &pending);
    set_pending(&root, pending)?;
    inst.save()?;
    drop(edit);

    // Overrides, then client overrides on top.
    let mut stash = overrides.map(|_| Stash::new(&root));
    prepare_overrides(&mut stash, overrides)?;
    for prefix in MR_OVERRIDES {
        extract_overrides(zip_path, prefix, &root, overrides, &mut stash)?;
    }
    write_merged(&root, overrides, &mut stash)?;
    claim_override_jars(inst, &shipped, true);

    inst.pack = Some(PackRef {
        project_id: pack.id,
        file_id: file.id,
        name: pack.name.clone(),
        version: index.version_id.clone(),
        server_pack_file_id: 0,
        file_name: file.file_name.clone(),
        mr_project: pack.modrinth.clone().unwrap_or_default(),
        mr_version: file.modrinth.as_ref().map(|m| m.version_id.clone()).unwrap_or_default(),
        file_date: file.file_date.clone(),
    });
    if inst.name.is_empty() {
        inst.name = index.name.clone();
    }
    inst.save()?;
    Ok(stash.map(|s| s.done).unwrap_or_default())
}

#[cfg(test)]
mod mrpack_import_tests {
    use super::*;

    #[test]
    #[ignore = "network: downloads Fabulously Optimized"]
    fn imports_a_local_mrpack() {
        let root = std::env::temp_dir().join(format!("hopper-mrimport-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let jobs = crate::jobs::Jobs::new(crate::waker::noop());
        let v =
            crate::modrinth::versions("fabulously-optimized", "1.21.1", cf::Loader::Any).unwrap();
        let f = crate::modrinth::version_to_file(&v[0]);
        let path = root.join(&f.file_name);
        cf::download(f.download_url.as_ref().unwrap(), &path, |_| {}).unwrap();

        let a = import_mrpack(&root.join("instances"), &path, &jobs.start("a")).unwrap();
        println!(
            "published: {} {:?} addons {}",
            a.name,
            a.pack.as_ref().map(|p| &p.version),
            a.addons.len()
        );
        assert!(a.pack.is_some());
        assert!(!a.addons.is_empty());

        // Re-zipped: same content, different bytes, so not a published file.
        let copy = root.join("custom.mrpack");
        {
            let mut src = zip::ZipArchive::new(fs::File::open(&path).unwrap()).unwrap();
            let mut out = zip::ZipWriter::new(fs::File::create(&copy).unwrap());
            for i in 0..src.len() {
                let e = src.by_index(i).unwrap();
                out.raw_copy_file(e).unwrap();
            }
            out.set_comment("hopper test");
            out.finish().unwrap();
        }
        let b = import_mrpack(&root.join("instances"), &copy, &jobs.start("b")).unwrap();
        println!(
            "custom: {} pack {:?} addons {}",
            b.name,
            b.pack.is_some(),
            b.addons.len()
        );
        assert!(b.pack.is_none());
        assert!(b.root != a.root);
        let _ = fs::remove_dir_all(&root);
    }

    /// The jar names in `dir`, sorted.
    fn jars_in(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".jar") || n.ends_with(".jar.disabled"))
            .collect();
        v.sort();
        v
    }

    /// A real pack update where most jars get new names: Remarkably
    /// Optimized 1.15.66 -> 1.15.70 (Minecraft 26.3). The instance ends up
    /// with exactly the new version's mods.
    #[test]
    #[ignore = "network: downloads Remarkably Optimized"]
    fn real_mrpack_update_keeps_renamed_mods() {
        let root = std::env::temp_dir().join(format!("hopper-mrrename-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let jobs = crate::jobs::Jobs::new(crate::waker::noop());
        let pack = crate::modrinth::project_to_mod(&crate::modrinth::project("MNW3LUwK").unwrap(), "");
        let file_of = |id: &str| crate::modrinth::version_to_file(&crate::modrinth::version(id).unwrap());
        let (old, new) = (file_of("rqRBAQlg"), file_of("Ui7Bar17"));
        let mut inst = install_mrpack(&root.join("instances"), &pack, &old, &jobs.start("install")).unwrap();
        let before = jars_in(&inst.mods_dir());
        println!("{} jars before: {before:?}", before.len());

        let plan = crate::packdiff::plan(&inst, &new, &jobs.start("plan")).unwrap();
        println!("plan: {} removed by you {:?}", plan.removed.len(), plan.removed.iter().map(|m| &m.to).collect::<Vec<_>>());
        assert!(plan.removed.is_empty(), "nothing was removed by the player");

        update_any(&mut inst, pack.id, &new, None, &jobs.start("update")).unwrap();
        let after = jars_in(&inst.mods_dir());
        println!("{} jars after: {after:?}", after.len());

        // What the new version ships: its client mods plus jars in its overrides.
        let zip = fetch_mrpack(&new, &jobs.start("fetch")).unwrap();
        let idx = read_mr_index(&zip).unwrap();
        let mut want: Vec<String> = idx
            .files
            .iter()
            .filter(|f| f.env.as_ref().and_then(|e| e.get("client")).is_none_or(|c| c != "unsupported"))
            .filter_map(|f| f.path.strip_prefix("mods/").filter(|n| !n.contains('/')).map(str::to_string))
            .chain(mr_shipped_set(&zip, None).into_iter().filter_map(|p| p.strip_prefix("mods/").map(str::to_string)))
            .collect();
        want.sort();
        want.dedup();
        let after_low: Vec<String> = after.iter().map(|n| n.to_lowercase()).collect();
        let want_low: Vec<String> = want.iter().map(|n| n.to_lowercase()).collect();
        assert_eq!(after_low, want_low);
        let _ = fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod override_tests {
    use super::*;

    #[test]
    fn overrides_follow_the_decisions() {
        let dir = std::env::temp_dir().join(format!("hopper-overrides-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let root = dir.join("inst");
        fs::create_dir_all(root.join("config")).unwrap();
        for (f, t) in [
            ("config/keep.toml", "mine"),
            ("config/take.toml", "mine"),
            ("config/gone.toml", "old"),
            ("config/merge.toml", "mine"),
        ] {
            fs::write(root.join(f), t).unwrap();
        }
        let zip_path = dir.join("pack.zip");
        {
            let mut z = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
            let opts = zip::write::SimpleFileOptions::default();
            for (f, t) in [
                ("overrides/config/keep.toml", "pack"),
                ("overrides/config/take.toml", "pack"),
                ("overrides/config/new.toml", "pack"),
                ("overrides/config/merge.toml", "pack"),
                ("overrides/mods/off-2.jar", "jar"),
            ] {
                z.start_file(f, opts).unwrap();
                z.write_all(t.as_bytes()).unwrap();
            }
            z.finish().unwrap();
        }
        let o = Overrides {
            skip: ["config/keep.toml".to_string(), "config/merge.toml".to_string()].into(),
            remove: vec!["config/gone.toml".into()],
            backup: vec!["config/take.toml".into(), "config/merge.toml".into()],
            write: vec![("config/merge.toml".into(), b"merged".to_vec())],
            disable: ["mods/off-2.jar".to_string()].into(),
            ..Default::default()
        };
        let mut stash = Some(Stash::new(&root));
        prepare_overrides(&mut stash, Some(&o)).unwrap();
        extract_overrides(&zip_path, "overrides", &root, Some(&o), &mut stash).unwrap();
        write_merged(&root, Some(&o), &mut stash).unwrap();
        let read = |f: &str| fs::read_to_string(root.join(f)).ok();
        assert_eq!(read("config/keep.toml").as_deref(), Some("mine"));
        assert_eq!(read("config/take.toml").as_deref(), Some("pack"));
        assert_eq!(read("config/new.toml").as_deref(), Some("pack"));
        assert_eq!(read("config/merge.toml").as_deref(), Some("merged"));
        assert_eq!(read("config/gone.toml"), None);
        // A mod you keep off arrives turned off.
        assert_eq!(read("mods/off-2.jar.disabled").as_deref(), Some("jar"));
        assert_eq!(read("mods/off-2.jar"), None);
        // Backups keep their folders.
        let backups: Vec<PathBuf> = walk(&root.join(crate::sync::BACKUP_DIR));
        let names: Vec<String> = backups
            .iter()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .collect();
        assert!(names.iter().any(|n| n.ends_with("pack-update/config/take.toml")));
        assert!(names.iter().any(|n| n.ends_with("pack-update/config/gone.toml")));
        let _ = fs::remove_dir_all(&dir);
    }

    fn walk(d: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for e in fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(walk(&p));
            } else {
                out.push(p);
            }
        }
        out
    }
}

#[cfg(test)]
mod pack_fix_tests {
    use super::*;
    use crate::instances::Addon;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hopper-packfix-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn sha(b: &[u8]) -> String {
        crate::modrinth::sha1(b)
    }

    fn zip_with(path: &Path, entries: &[(&str, &[u8])]) {
        let mut z = zip::ZipWriter::new(fs::File::create(path).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        for (n, b) in entries {
            z.start_file(*n, opts).unwrap();
            z.write_all(b).unwrap();
        }
        z.finish().unwrap();
    }

    /// An index listing `files` as (path, url); the fake server below
    /// serves `url` as its own bytes, so sha1 is of the url text unless
    /// `bad_hash` names the path.
    fn index(files: &[(&str, &str)], bad_hash: &str) -> MrIndex {
        let files: Vec<serde_json::Value> = files
            .iter()
            .map(|(p, u)| {
                let h = if *p == bad_hash {
                    "0".repeat(40)
                } else {
                    sha(u.as_bytes())
                };
                serde_json::json!({
                    "path": p,
                    "hashes": { "sha1": h, "sha512": "ignored" },
                    "downloads": [u],
                    "fileSize": u.len(),
                })
            })
            .collect();
        serde_json::from_value(serde_json::json!({
            "name": "Pack",
            "versionId": "1",
            "files": files,
            "dependencies": { "minecraft": "1.21.1", "neoforge": "21.1.1" },
        }))
        .unwrap()
    }

    fn fake_download(url: &str, dest: &Path, expect: &cf::Expect, _: &Job) -> anyhow::Result<()> {
        if url.starts_with("404") {
            return Err(anyhow::Error::new(ureq::Error::StatusCode(404)));
        }
        cf::write_checked(
            std::io::Cursor::new(url.as_bytes().to_vec()),
            dest,
            expect,
            &|| false,
            &mut |_| {},
        )
    }

    fn nobody_knows(_: &[String]) -> MrLookup {
        Default::default()
    }

    fn apply(inst: &mut Instance, idx: &MrIndex, zip: &Path, job: &Job) -> anyhow::Result<Applied> {
        apply_with(inst, idx, zip, None, job)
    }

    fn apply_with(inst: &mut Instance, idx: &MrIndex, zip: &Path, o: Option<&Overrides>, job: &Job) -> anyhow::Result<Applied> {
        apply_mrpack_with(
            inst,
            &cf::Mod::default(),
            &cf::File::default(),
            zip,
            idx,
            o,
            job,
            &fake_download,
            &nobody_knows,
        )
    }

    /// A Modrinth download URL for `project`'s `file`, as packs list them.
    fn cdn(project: &str, file: &str) -> String {
        format!("https://cdn.modrinth.com/data/{project}/versions/v/{file}")
    }

    /// The player's choices for an update from `old` to `new`, as the
    /// update dialog makes them by default: mods you removed stay out.
    fn default_choices(inst: &Instance, new: &MrIndex, old: &MrIndex) -> (Vec<String>, Overrides) {
        let (_, removed, _) = crate::packdiff::mr_changes(inst, new, Some(old), true, &nobody_knows);
        let keys: Vec<String> = removed.iter().map(|m| m.key.clone()).collect();
        let o = Overrides { leave_out: keys.iter().cloned().collect(), ..Default::default() };
        (keys, o)
    }

    /// A new pack version renames most jars (a version bump). Every mod
    /// the new version lists arrives, except the one you removed; the one
    /// the pack dropped leaves; yours stays; the one you turned off stays
    /// off under its new name. Once with Modrinth knowing every file, once
    /// with it knowing none (plain pack files).
    #[test]
    fn mrpack_update_keeps_renamed_mods() {
        let urls = |list: &[(&str, &str)]| -> Vec<(String, String)> {
            list.iter().map(|(p, f)| (format!("mods/{f}"), cdn(p, f))).collect()
        };
        let v1_files = urls(&[
            ("KEEP", "keep-1.0.jar"),
            ("DROP", "drop-1.0.jar"),
            ("GONE", "gone-1.0.jar"),
            ("OFF", "off-1.0.jar"),
            ("SAME", "same-1.0.jar"),
        ]);
        let v2_files = urls(&[
            ("KEEP", "keep-1.1.jar"),
            ("GONE", "gone-1.1.jar"),
            ("OFF", "off-1.1.jar"),
            ("SAME", "same-1.0.jar"),
        ]);
        let idx = |v: &[(String, String)]| {
            let pairs: Vec<(&str, &str)> = v.iter().map(|(p, u)| (p.as_str(), u.as_str())).collect();
            index(&pairs, "")
        };
        let (v1, v2) = (idx(&v1_files), idx(&v2_files));
        // Modrinth's answer for every file: its project, read from the URL.
        let by_sha: HashMap<String, String> = v1_files
            .iter()
            .chain(&v2_files)
            .map(|(_, u)| (sha(u.as_bytes()), u.split("/data/").nth(1).unwrap().split('/').next().unwrap().to_string()))
            .collect();
        let knows_all = |hashes: &[String]| -> MrLookup {
            let mut versions = HashMap::new();
            let mut projects = Vec::new();
            for h in hashes {
                let Some(p) = by_sha.get(h) else { continue };
                versions.insert(h.clone(), crate::modrinth::Version { id: format!("{p}-v"), project_id: p.clone(), ..Default::default() });
                projects.push(crate::modrinth::Project { id: p.clone(), title: p.clone(), ..Default::default() });
            }
            (versions, projects)
        };

        for known in [true, false] {
            let dir = temp(if known { "rename-known" } else { "rename-plain" });
            let zip = dir.join("pack.mrpack");
            zip_with(&zip, &[("modrinth.index.json", b"{}")]);
            let jobs = crate::jobs::Jobs::default();
            let job = jobs.start("t");
            let mut inst = Instance { name: "T".into(), root: dir.join("inst"), ..Default::default() };
            fs::create_dir_all(&inst.root).unwrap();
            let run = |inst: &mut Instance, idx: &MrIndex, o: Option<&Overrides>| {
                let lookup: &dyn Fn(&[String]) -> MrLookup = if known { &knows_all } else { &nobody_knows };
                let file = cf::File { file_date: "2026-12-08T10:00:00Z".into(), ..Default::default() };
                apply_mrpack_with(inst, &cf::Mod::default(), &file, &zip, idx, o, &job, &fake_download, lookup)
            };
            run(&mut inst, &v1, None).unwrap();
            // Which of two versions is newer is told from this.
            assert_eq!(inst.pack.as_ref().unwrap().file_date, "2026-12-08T10:00:00Z");
            assert_eq!(mods(&inst), ["drop-1.0.jar", "gone-1.0.jar", "keep-1.0.jar", "off-1.0.jar", "same-1.0.jar"]);
            if known {
                assert!(inst.addons.iter().all(|a| !a.mr_project.is_empty()), "Modrinth named the pack's files");
            }

            // You remove gone, turn off off, and add a mod of your own.
            let at = |inst: &Instance, f: &str| inst.addons.iter().position(|a| a.file_name == f).unwrap();
            let i = at(&inst, "gone-1.0.jar");
            crate::install::remove(&mut inst, i).unwrap();
            let i = at(&inst, "off-1.0.jar");
            crate::install::set_enabled(&mut inst, i, false).unwrap();
            fs::write(inst.mods_dir().join("mine.jar"), b"mine").unwrap();
            inst.addons.push(Addon { file_name: "mine.jar".into(), name: "mine".into(), enabled: true, class_id: cf::CLASS_MODS, ..Default::default() });
            inst.save().unwrap();

            // Only the mod you removed counts as removed: the renamed ones
            // are the pack moving on.
            let (removed, o) = default_choices(&inst, &v2, &v1);
            assert_eq!(removed, ["rp:mods/gone-1.1.jar"], "known: {known}");

            run(&mut inst, &v2, Some(&o)).unwrap();
            assert_eq!(
                mods(&inst),
                ["keep-1.1.jar", "mine.jar", "off-1.1.jar.disabled", "same-1.0.jar"],
                "known: {known}"
            );
            assert_eq!(fs::read(inst.mods_dir().join("keep-1.1.jar")).unwrap(), cdn("KEEP", "keep-1.1.jar").as_bytes());
            let off = &inst.addons[at(&inst, "off-1.1.jar")];
            assert!(!off.enabled && off.from_pack, "the turned-off mod stays off and the pack's");
            assert!(inst.addons.iter().any(|a| a.file_name == "mine.jar" && !a.from_pack));
            let _ = fs::remove_dir_all(&dir);
        }
    }

    /// Fabulously Optimized 15.0.0 back to beta.6: 20 mods on another
    /// version read as 20 added and 20 removed, and a mod the player had
    /// updated themselves went back to the pack's older file.
    #[test]
    fn a_mrpack_mod_on_another_version_is_one_change_and_yours_stays() {
        use crate::packdiff::ModAction;
        let dir = temp("rollback");
        let zip = dir.join("pack.mrpack");
        zip_with(&zip, &[("modrinth.index.json", b"{}")]);
        let jobs = crate::jobs::Jobs::default();
        let job = jobs.start("t");
        let files = |v: &[(&str, &str)]| {
            let l: Vec<(String, String)> = v.iter().map(|(p, f)| (format!("mods/{f}"), cdn(p, f))).collect();
            index(&l.iter().map(|(p, u)| (p.as_str(), u.as_str())).collect::<Vec<_>>(), "")
        };
        let now = files(&[("EMF", "emf-2.jar"), ("MINE", "mine-1.jar"), ("OLD", "old-1.jar"), ("LEFT", "left-1.jar")]);
        let to = files(&[("EMF", "emf-1.jar"), ("MINE", "mine-1.jar"), ("OLD", "old-2.jar"), ("NEW", "new-1.jar")]);
        // Modrinth's answer: the project in the URL, the date by version.
        let dates = |hashes: &[String]| -> MrLookup {
            let mut out = MrLookup::default();
            for f in now.files.iter().chain(&to.files).filter(|f| hashes.contains(&f.sha1())) {
                let p = f.project().unwrap().to_string();
                let date = if f.file_name() == "old-2.jar" { "2026-12-09T00:00:00Z" } else { "2026-12-01T00:00:00Z" };
                out.0.insert(f.sha1(), crate::modrinth::Version { id: f.file_name().into(), project_id: p.clone(), date_published: date.into(), ..Default::default() });
                out.1.push(crate::modrinth::Project { id: p.clone(), title: format!("The {p}"), ..Default::default() });
            }
            out
        };
        let mut inst = Instance { name: "T".into(), root: dir.join("inst"), ..Default::default() };
        fs::create_dir_all(&inst.root).unwrap();
        let run = |inst: &mut Instance, idx: &MrIndex, o: Option<&Overrides>| apply_mrpack_with(inst, &cf::Mod::default(), &cf::File::default(), &zip, idx, o, &job, &fake_download, &dates);
        run(&mut inst, &now, None).unwrap();
        // The player updates two of the pack's mods themselves.
        for (from, name) in [("mine-1.jar", "mine-9.jar"), ("old-1.jar", "old-1.5.jar")] {
            let a = inst.addons.iter_mut().find(|a| a.file_name == from).unwrap();
            (a.file_name, a.mr_sha1, a.file_date) = (name.into(), sha(name.as_bytes()), "2026-12-05T00:00:00Z".into());
            fs::remove_file(dir.join("inst/mods").join(from)).unwrap();
            fs::write(dir.join("inst/mods").join(name), name).unwrap();
        }
        let (mods_, removed, mine) = crate::packdiff::mr_changes(&inst, &to, Some(&now), true, &dates);
        let rows: Vec<_> = mods_.iter().map(|m| (m.action, m.name.as_str(), m.from.as_str(), m.to.as_str())).collect();
        assert_eq!(
            rows,
            [
                (ModAction::Add, "The NEW", "", "new-1.jar"),
                (ModAction::Update, "The EMF", "emf-2.jar", "emf-1.jar"),
                (ModAction::Remove, "The LEFT", "left-1.jar", ""),
            ]
        );
        assert!(removed.is_empty());
        // Newest wins: theirs over the pack's older one, not over a newer one.
        assert_eq!(mine.iter().map(|m| (m.name.as_str(), m.pack_newer)).collect::<Vec<_>>(), [("The MINE", false), ("The OLD", true)]);
        // A reinstall is for getting the pack's own back.
        assert!(crate::packdiff::mr_changes(&inst, &now, None, false, &dates).2.is_empty());

        let o = Overrides { keep_mine: mine.iter().filter(|m| !m.pack_newer).map(|m| m.project).collect(), ..Default::default() };
        run(&mut inst, &to, Some(&o)).unwrap();
        assert_eq!(mods(&inst), ["emf-1.jar", "mine-9.jar", "new-1.jar", "old-2.jar"]);

        // A pack that keeps one name for every version changes too, and the
        // copy it replaces goes to History.
        let one = |url: &str| index(&[("resourcepacks/Helper.zip", url)], "");
        let (v1, v2) = (one("https://cdn.modrinth.com/data/H/versions/1/Helper.zip"), one("https://cdn.modrinth.com/data/H/versions/2/Helper.zip"));
        let mut inst = Instance { name: "P".into(), root: dir.join("packs"), ..Default::default() };
        fs::create_dir_all(&inst.root).unwrap();
        run(&mut inst, &v1, None).unwrap();
        let rows = crate::packdiff::mr_changes(&inst, &v2, Some(&v1), true, &nobody_knows).0;
        assert_eq!(rows.iter().map(|m| (m.action, m.from.as_str(), m.to.as_str())).collect::<Vec<_>>(), [(ModAction::Update, "Helper.zip", "Helper.zip")]);
        run(&mut inst, &v2, None).unwrap();
        let kept = crate::backups::list(&inst.root).into_iter().flat_map(|s| s.files).filter(|f| f.restore_to == "resourcepacks/Helper.zip").count();
        assert_eq!(kept, 1);
        assert!(crate::packdiff::mr_changes(&inst, &v2, Some(&v1), true, &nobody_knows).0.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_sync_update_leaves_mods_kept_only_on_this_pc() {
        let dir = temp("kept");
        let zip = dir.join("pack.mrpack");
        zip_with(&zip, &[("modrinth.index.json", b"{}")]);
        let jobs = crate::jobs::Jobs::default();
        let job = jobs.start("t");
        let mut inst = Instance { name: "T".into(), root: dir.join("inst"), ..Default::default() };
        fs::create_dir_all(&inst.root).unwrap();
        let v1 = index(&[("mods/a.jar", "a1"), ("mods/b.jar", "b1"), ("mods/c.jar", "c1")], "");
        apply(&mut inst, &v1, &zip, &job).unwrap();
        // b is kept and turned off here; c is kept and removed here.
        let at = |inst: &Instance, f: &str| inst.addons.iter().position(|a| a.file_name == f).unwrap();
        let i = at(&inst, "b.jar");
        crate::install::set_enabled(&mut inst, i, false).unwrap();
        let i = at(&inst, "c.jar");
        crate::install::remove(&mut inst, i).unwrap();
        let o = Overrides { only_here: ["n:b.jar", "n:c.jar"].map(String::from).into(), ..Default::default() };

        // The pack changes a and b and still has c: only a changes here.
        let v2 = index(&[("mods/a.jar", "a2"), ("mods/b.jar", "b2"), ("mods/c.jar", "c2")], "");
        apply_with(&mut inst, &v2, &zip, Some(&o), &job).unwrap();
        assert_eq!(mods(&inst), ["a.jar", "b.jar.disabled"]);
        assert_eq!(fs::read(inst.mods_dir().join("a.jar")).unwrap(), b"a2");
        assert_eq!(fs::read(inst.mods_dir().join("b.jar.disabled")).unwrap(), b"b1");

        // The pack drops b: it stays.
        let v3 = index(&[("mods/a.jar", "a2")], "");
        apply_with(&mut inst, &v3, &zip, Some(&o), &job).unwrap();
        assert_eq!(mods(&inst), ["a.jar", "b.jar.disabled"]);

        // An update the player starts doesn't keep it.
        apply(&mut inst, &v3, &zip, &job).unwrap();
        assert_eq!(mods(&inst), ["a.jar"]);
        let _ = fs::remove_dir_all(&dir);
    }

    fn mods(inst: &Instance) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(inst.mods_dir())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn unsafe_pack_paths_are_rejected() {
        for bad in [
            "../evil.jar",
            "mods/../../evil.jar",
            "/abs.jar",
            "C:/evil.jar",
            "C:evil.jar",
            "\\\\server\\share\\evil.jar",
            "//server/share/evil.jar",
            "mods\\..\\..\\evil.jar",
            "mods//x.jar",
            "",
        ] {
            assert!(!safe_pack_path(bad), "{bad}");
        }
        for good in ["mods/a.jar", "config/sub/x.toml", "resourcepacks/r.zip"] {
            assert!(safe_pack_path(good), "{good}");
        }
    }

    #[test]
    fn mrpack_files_are_tracked_checked_and_keep_disabled() {
        let dir = temp("mr");
        let zip = dir.join("pack.mrpack");
        zip_with(
            &zip,
            &[
                ("modrinth.index.json", b"{}"),
                ("overrides/config/c.toml", b"x=1"),
            ],
        );
        let jobs = crate::jobs::Jobs::default();
        let job = jobs.start("t");
        let mut inst = Instance {
            name: "T".into(),
            root: dir.join("inst"),
            ..Default::default()
        };
        fs::create_dir_all(&inst.root).unwrap();

        // v1: two mods nobody identifies, plus paths that try to escape.
        let v1 = index(
            &[
                ("mods/a-1.jar", "a1"),
                ("mods/b.jar", "b"),
                ("../evil.jar", "evil"),
                ("C:/evil2.jar", "evil"),
                ("\\\\server\\share\\evil3.jar", "evil"),
            ],
            "",
        );
        apply(&mut inst, &v1, &zip, &job).unwrap();
        assert_eq!(mods(&inst), ["a-1.jar", "b.jar"]);
        assert!(!dir.join("evil.jar").exists());
        assert!(!inst.root.join(STAGING_DIR).exists());
        assert_eq!(inst.game_version, "1.21.1");
        // Unidentified files are pack entries now (finding 4).
        assert_eq!(inst.addons.len(), 2);
        assert!(inst.addons.iter().all(|a| a.from_pack && a.project_id == 0));
        assert_eq!(
            fs::read_to_string(inst.root.join("config/c.toml")).unwrap(),
            "x=1"
        );

        // Disable both, then update: a-1 becomes a-2 and b gets new bytes
        // under the same name. Both stay disabled (finding 3), the old
        // a-1 goes to backups and no b.jar appears beside b.jar.disabled.
        for i in 0..2 {
            crate::install::set_enabled(&mut inst, i, false).unwrap();
        }
        let v2 = index(&[("mods/a-2.jar", "a2"), ("mods/b.jar", "b2")], "");
        apply(&mut inst, &v2, &zip, &job).unwrap();
        assert_eq!(mods(&inst), ["a-2.jar.disabled", "b.jar.disabled"]);
        assert_eq!(fs::read(inst.mods_dir().join("b.jar.disabled")).unwrap(), b"b2");
        assert!(inst.addons.iter().all(|a| !a.enabled));
        assert_eq!(inst.addons.len(), 2);
        let backups = walk(&inst.root.join(crate::sync::BACKUP_DIR));
        assert!(backups.iter().any(|p| p.ends_with("a-1.jar.disabled")));

        // v3 drops b (an unidentified file): it is removed (finding 4).
        let v3 = index(&[("mods/a-2.jar", "a2")], "");
        apply(&mut inst, &v3, &zip, &job).unwrap();
        assert_eq!(mods(&inst), ["a-2.jar.disabled"]);
        assert_eq!(inst.addons.len(), 1);

        // v4 has a file whose bytes don't match its sha1: the update
        // fails and the instance is as it was (findings 1 and 6).
        let before = inst.addons.len();
        let v4 = index(&[("mods/a-3.jar", "a3"), ("mods/c.jar", "c")], "mods/c.jar");
        let err = apply(&mut inst, &v4, &zip, &job).unwrap_err();
        assert!(format!("{err:#}").contains("sha1"), "{err:#}");
        assert_eq!(mods(&inst), ["a-2.jar.disabled"]);
        assert_eq!(inst.addons.len(), before);
        assert!(!inst.root.join(STAGING_DIR).exists());

        // A file the server refuses is recorded as pending (finding 5).
        let v5 = index(&[("mods/a-2.jar", "a2"), ("mods/gone.jar", "404")], "");
        apply(&mut inst, &v5, &zip, &job).unwrap();
        let p = pending_downloads(&inst);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].file_name, "gone.jar");
        assert_eq!(p[0].folder, "mods");
        // A pack's own link is no page to open: nothing waits for it.
        assert!(p[0].url.is_empty());
        clear_pending(&inst).unwrap();
        assert!(pending_downloads(&inst).is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancelled_update_changes_nothing() {
        let dir = temp("cancel");
        let zip = dir.join("pack.mrpack");
        zip_with(&zip, &[("modrinth.index.json", b"{}")]);
        let jobs = crate::jobs::Jobs::default();
        let job = jobs.start("t");
        let mut inst = Instance {
            root: dir.join("inst"),
            ..Default::default()
        };
        fs::create_dir_all(&inst.root).unwrap();
        job.cancel();
        let err = apply(&mut inst, &index(&[("mods/a.jar", "a")], ""), &zip, &job).unwrap_err();
        assert_eq!(err.to_string(), "Cancelled");
        assert!(inst.addons.is_empty());
        assert!(!inst.mods_dir().exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn commit_keeps_disabled_and_backs_up_the_disabled_file() {
        // The CurseForge path: same project, new file.
        let dir = temp("commit");
        let mut inst = Instance {
            root: dir.join("inst"),
            ..Default::default()
        };
        fs::create_dir_all(inst.mods_dir()).unwrap();
        let old = |id, name: &str| Addon {
            project_id: id,
            file_id: 1,
            file_name: name.into(),
            enabled: false,
            from_pack: true,
            locked: true,
            date_added: "2020".into(),
            ..Default::default()
        };
        inst.addons = vec![old(1, "x-1.jar"), old(2, "y.jar"), old(3, "gone.jar")];
        for f in ["x-1.jar.disabled", "y.jar.disabled", "gone.jar.disabled"] {
            fs::write(inst.mods_dir().join(f), "old").unwrap();
        }
        let staging = Staging::new(&inst.root).unwrap();
        let stage = |i, id, name: &str| {
            let tmp = staging.path(i, name);
            fs::create_dir_all(tmp.parent().unwrap()).unwrap();
            fs::write(&tmp, "new").unwrap();
            Staged {
                addon: Some(Addon {
                    project_id: id,
                    file_id: 2,
                    file_name: name.into(),
                    enabled: true,
                    from_pack: true,
                    ..Default::default()
                }),
                rel: format!("mods/{name}"),
                tmp,
            }
        };
        let staged = vec![stage(0, 1, "x-2.jar"), stage(1, 2, "y.jar")];
        commit(&mut inst, staged, |a| a.project_id == 3).unwrap();
        drop(staging);
        assert_eq!(mods(&inst), ["x-2.jar.disabled", "y.jar.disabled"]);
        assert_eq!(fs::read_to_string(inst.mods_dir().join("y.jar.disabled")).unwrap(), "new");
        assert_eq!(inst.addons.len(), 2);
        for a in &inst.addons {
            assert!(!a.enabled && a.locked && a.date_added == "2020", "{a:?}");
        }
        let backups = walk(&inst.root.join(crate::sync::BACKUP_DIR));
        assert!(backups.iter().any(|p| p.ends_with("x-1.jar.disabled")));
        assert!(backups.iter().any(|p| p.ends_with("gone.jar.disabled")));
        let _ = fs::remove_dir_all(&dir);
    }

    /// TNP Limitless 8, 1.79.0 -> 1.80.0: the pack ships CC: Tweaked in its
    /// overrides, the player's copy is the same file (so the update skips
    /// it) and its record names a stranger's re-upload the manifest doesn't
    /// list. It stayed the pack's file, yet the update took it away.
    #[test]
    fn a_skipped_override_jar_is_not_dropped() {
        let dir = temp("skipped-override");
        let root = dir.join("inst");
        fs::create_dir_all(root.join("mods")).unwrap();
        fs::write(root.join("mods/cc-tweaked-1.120.2.jar"), b"cc").unwrap();
        fs::write(root.join("mods/off-1.jar.disabled"), b"off").unwrap();
        let mut inst = Instance {
            root: root.clone(),
            addons: vec![
                Addon { project_id: 1676502, file_id: 8778582, file_name: "cc-tweaked-1.120.2.jar".into(), enabled: true, from_pack: true, ..Default::default() },
                Addon { file_name: "off-1.jar".into(), enabled: false, from_pack: true, ..Default::default() },
            ],
            ..Default::default()
        };
        let zip_path = dir.join("pack.zip");
        let mut z = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
        z.start_file::<_, ()>("manifest.json", Default::default()).unwrap();
        z.write_all(br#"{"minecraft":{"version":"1.21.1","modLoaders":[]},"name":"P","files":[],"overrides":"overrides"}"#).unwrap();
        for (name, bytes) in [("overrides/mods/cc-tweaked-1.120.2.jar", &b"cc"[..]), ("overrides/mods/off-1.jar", b"off")] {
            z.start_file::<_, ()>(name, Default::default()).unwrap();
            z.write_all(bytes).unwrap();
        }
        z.finish().unwrap();
        let manifest = read_manifest(&zip_path).unwrap();
        let o = Overrides {
            skip: ["mods/cc-tweaked-1.120.2.jar".to_string()].into(),
            disable: ["mods/off-1.jar".to_string()].into(),
            ..Default::default()
        };
        let jobs = crate::jobs::Jobs::default();
        apply_pack(&mut inst, None, &zip_path, &manifest, Some(&o), &jobs.start("t")).unwrap();
        assert_eq!(mods(&inst), ["cc-tweaked-1.120.2.jar", "off-1.jar.disabled"]);
        assert!(inst.addon_by_file("cc-tweaked-1.120.2.jar").is_some_and(|a| a.enabled));
        assert!(inst.addon_by_file("off-1.jar").is_some_and(|a| !a.enabled), "a turned-off pack jar stays off");
        let _ = fs::remove_dir_all(&dir);
    }

    /// TNP-LL8, 2026-11: an older file of a mod turned off beside the new
    /// one on. A pack update replaces every copy of a project, on or off,
    /// and the new file takes the state of the copy that was on. A pack mod
    /// the new pack drops goes with all its copies; a mod of your own stays.
    #[test]
    fn a_pack_update_leaves_no_older_copy_beside_the_new_file() {
        let dir = temp("nocopy");
        let mut inst = Instance { root: dir.join("inst"), ..Default::default() };
        fs::create_dir_all(inst.mods_dir()).unwrap();
        let entry = |id, name: &str, on: bool, pack: bool| Addon {
            project_id: id,
            file_id: 1,
            file_name: name.into(),
            enabled: on,
            from_pack: pack,
            ..Default::default()
        };
        // 1 on, 2 off, 3 a double (one on, one off), 4 a double both off,
        // 5 dropped by the pack (on and off copy), 6 yours.
        inst.addons = vec![
            entry(1, "a-1.jar", true, true),
            entry(2, "b-1.jar", false, true),
            entry(3, "c-0.jar", false, true),
            entry(3, "c-1.jar", true, true),
            entry(4, "d-0.jar", false, true),
            entry(4, "d-1.jar", false, true),
            entry(5, "e-1.jar", true, true),
            entry(5, "e-0.jar", false, true),
            entry(6, "mine-1.jar", true, false),
        ];
        for a in &inst.addons {
            let n = if a.enabled { a.file_name.clone() } else { format!("{}.disabled", a.file_name) };
            fs::write(inst.mods_dir().join(n), "old").unwrap();
        }
        let staging = Staging::new(&inst.root).unwrap();
        let stage = |i, id, name: &str| {
            let tmp = staging.path(i, name);
            fs::create_dir_all(tmp.parent().unwrap()).unwrap();
            fs::write(&tmp, "new").unwrap();
            Staged {
                addon: Some(Addon { project_id: id, file_id: 2, file_name: name.into(), enabled: true, from_pack: true, ..Default::default() }),
                rel: format!("mods/{name}"),
                tmp,
            }
        };
        let staged = vec![stage(0, 1, "a-2.jar"), stage(1, 2, "b-2.jar"), stage(2, 3, "c-2.jar"), stage(3, 4, "d-2.jar")];
        commit(&mut inst, staged, |a| a.from_pack && a.project_id == 5).unwrap();
        drop(staging);
        assert_eq!(mods(&inst), ["a-2.jar", "b-2.jar.disabled", "c-2.jar", "d-2.jar.disabled", "mine-1.jar"]);
        let state = |f: &str| inst.addons.iter().find(|a| a.file_name == f).map(|a| a.enabled);
        assert_eq!(state("a-2.jar"), Some(true));
        assert_eq!(state("b-2.jar"), Some(false));
        assert_eq!(state("c-2.jar"), Some(true), "the copy that was on decides");
        assert_eq!(state("d-2.jar"), Some(false));
        assert_eq!(state("mine-1.jar"), Some(true));
        assert_eq!(inst.addons.len(), 5, "one entry per mod, no older copy tracked");
        // Everything set aside is in History (the backups), so Undo can put it back.
        let backups = walk(&inst.root.join(crate::sync::BACKUP_DIR));
        for f in ["a-1.jar", "b-1.jar.disabled", "c-0.jar.disabled", "c-1.jar", "d-0.jar.disabled", "d-1.jar.disabled", "e-1.jar", "e-0.jar.disabled"] {
            assert!(backups.iter().any(|p| p.ends_with(f)), "{f} should be in the backups: {backups:?}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_import_leaves_no_folder() {
        let dir = temp("orphan");
        let instances = dir.join("instances");
        // A valid manifest with no files (no network), but overrides that
        // can't be written: "a" is a file and a folder at once.
        let zip = dir.join("broken.zip");
        zip_with(
            &zip,
            &[
                (
                    "manifest.json",
                    br#"{"minecraft":{"version":"1.21.1","modLoaders":[]},"name":"Broken","files":[],"overrides":"overrides"}"#,
                ),
                ("overrides/a", b"file"),
                ("overrides/a/b", b"under a file"),
            ],
        );
        let jobs = crate::jobs::Jobs::default();
        assert!(import_zip(&instances, &zip, &jobs.start("t")).is_err());
        assert_eq!(fs::read_dir(&instances).unwrap().count(), 0);

        // A good one stays.
        let ok = dir.join("ok.zip");
        zip_with(
            &ok,
            &[(
                "manifest.json",
                br#"{"minecraft":{"version":"1.21.1","modLoaders":[]},"name":"Fine","files":[]}"#,
            )],
        );
        let inst = import_zip(&instances, &ok, &jobs.start("t")).unwrap();
        assert!(inst.root.join("manifest.json").exists());

        // An existing folder is never claimed or removed.
        let taken = instances.join("Taken");
        fs::create_dir_all(&taken).unwrap();
        assert!(in_new_folder(&taken, || Ok(())).is_err());
        assert!(in_new_folder(&instances.join("New"), || -> anyhow::Result<()> {
            anyhow::bail!("boom")
        })
        .is_err());
        assert!(taken.exists() && !instances.join("New").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn retry_reclaims_only_an_abandoned_staging_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = root.join("Pack");
        let other = root.join("Pack (2)");
        fs::create_dir_all(dir.join(STAGING_DIR)).unwrap();
        let marker = dir.join(INSTALL_MARKER);
        let mut file = fs::File::create_new(&marker).unwrap();
        file.lock().unwrap();
        file.write_all(b"hopper-install-1").unwrap();
        fs::write(dir.join(STAGING_DIR).join("partial"), b"bytes").unwrap();
        assert_eq!(unique_dir(root, "Pack"), other);
        drop(file);
        fs::write(dir.join("notes"), b"mine").unwrap();
        assert_eq!(unique_dir(root, "Pack"), other);
        fs::remove_file(dir.join("notes")).unwrap();
        assert_eq!(unique_dir(root, "Pack"), dir);
        assert!(!dir.exists());
    }

    #[test]
    fn mrpack_cache_names_do_not_collide() {
        let file = |version: &str, name: &str| cf::File {
            file_name: name.into(),
            modrinth: Some(crate::modrinth::MrFile {
                version_id: version.into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let a = mrpack_cache_name(&file("AAA", "pack-1.0.mrpack"));
        let b = mrpack_cache_name(&file("BBB", "pack-1.0.mrpack"));
        assert_ne!(a, b);
        assert_eq!(a, mrpack_cache_name(&file("AAA", "other.mrpack")));
        // No Modrinth version: the sha1, then the url.
        let mut f = cf::File {
            file_name: "p.mrpack".into(),
            download_url: Some("https://x/1".into()),
            ..Default::default()
        };
        let by_url = mrpack_cache_name(&f);
        f.download_url = Some("https://x/2".into());
        assert_ne!(by_url, mrpack_cache_name(&f));
        f.hashes = vec![cf::FileHash {
            value: "abc".into(),
            algo: 1,
        }];
        assert_eq!(mrpack_cache_name(&f), "sha1-abc.mrpack");
    }

    #[test]
    fn prune_drops_old_then_least_recently_used() {
        use std::time::SystemTime;
        let dir = temp("prune");
        let now = SystemTime::now();
        let day = Duration::from_secs(86_400);
        for (name, age_days, len) in [("old.zip", 40u64, 10usize), ("mid.zip", 5, 10), ("new.zip", 1, 10)] {
            let p = dir.join(name);
            fs::write(&p, vec![0u8; len]).unwrap();
            fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(now - day * age_days as u32)
                .unwrap();
        }
        fs::write(dir.join("x.hopper-part"), "in progress").unwrap();
        // Age only.
        assert_eq!(prune_dir(&dir, u64::MAX, Some(day * 30), now).unwrap(), 10);
        assert!(!dir.join("old.zip").exists());
        // Size only: the least recently used goes first.
        assert_eq!(prune_dir(&dir, 10, None, now).unwrap(), 10);
        assert!(!dir.join("mid.zip").exists() && dir.join("new.zip").exists());
        assert!(dir.join("x.hopper-part").exists());
        assert_eq!(prune_dir(&dir.join("missing"), 0, None, now).unwrap(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    fn walk(d: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for e in fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(walk(&p));
            } else {
                out.push(p);
            }
        }
        out
    }
}

#[cfg(test)]
mod pack_marks_tests {
    use super::*;
    use crate::instances::Addon;

    fn server(marks: [bool; 3]) -> Instance {
        let a = |id: u64, from_pack: bool| Addon { project_id: id, file_name: format!("m{id}.jar"), from_pack, ..Default::default() };
        Instance {
            pack: Some(PackRef { project_id: 9, file_id: 90, ..Default::default() }),
            addons: vec![a(1, marks[0]), a(2, marks[1]), a(3, marks[2])],
            ..Default::default()
        }
    }

    fn marks(i: &Instance) -> Vec<bool> {
        i.addons.iter().map(|a| a.from_pack).collect()
    }

    #[test]
    fn server_pack_server_marks_only_the_listed_mods() {
        // Nothing marked, the pack lists mods 1 and 2: mod 3 is the player's.
        let mut i = server([false; 3]);
        apply_pack_marks(&mut i, Some(PackMods::Listed([1, 2].into_iter().collect())));
        assert_eq!(marks(&i), [true, true, false]);
    }

    #[test]
    fn hoppers_own_marks_are_kept() {
        let mut i = server([true, false, true]);
        apply_pack_marks(&mut i, Some(PackMods::Marked));
        assert_eq!(marks(&i), [true, false, true]);
    }

    #[test]
    fn no_list_means_none_are_yours() {
        // The pack's list can't be had: not "everything is yours".
        let mut i = server([false; 3]);
        apply_pack_marks(&mut i, None);
        assert_eq!(marks(&i), [true; 3]);
    }

    #[test]
    fn no_pack_changes_nothing() {
        let mut i = server([false; 3]);
        i.pack = None;
        mark_pack_mods(&mut i);
        assert_eq!(marks(&i), [false; 3]);
    }
}

#[cfg(test)]
mod override_jar_tests {
    use super::*;

    /// A jar of one mod, as a NeoForge mod file.
    fn jar(path: &Path, mod_id: &str, version: &str, title: &str) {
        let mut z = zip::ZipWriter::new(fs::File::create(path).unwrap());
        z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
        write!(z, "[[mods]]\nmodId=\"{mod_id}\"\nversion=\"{version}\"\ndisplayName=\"{title}\"\n").unwrap();
        z.finish().unwrap();
    }

    fn scratch(name: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("hopper-claim-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mods = root.join("mods");
        fs::create_dir_all(&mods).unwrap();
        (root, mods)
    }

    fn entry(file: &str, name: &str, project: u64, from_pack: bool) -> Addon {
        Addon { file_name: file.into(), name: name.into(), project_id: project, file_id: project * 10, enabled: true, from_pack, ..Default::default() }
    }

    fn shipped(files: &[&str]) -> HashSet<String> {
        files.iter().map(|f| f.to_lowercase()).collect()
    }

    /// ATM10: the pack lists CC: Tweaked 1.113.1 on CurseForge and ships 1.120.2
    /// in its overrides, which CurseForge matched to a stranger's re-upload.
    fn atm10(name: &str) -> (Instance, PathBuf) {
        let (root, mods) = scratch(name);
        jar(&mods.join("cc-tweaked-1.113.1.jar"), "computercraft", "1.113.1", "CC: Tweaked");
        jar(&mods.join("cc-tweaked-1.120.2.jar"), "computercraft", "1.120.2", "CC: Tweaked");
        jar(&mods.join("jade.jar"), "jade", "1", "Jade");
        let inst = Instance {
            root: root.clone(),
            addons: vec![
                entry("cc-tweaked-1.113.1.jar", "CC: Tweaked", 282001, true),
                entry("cc-tweaked-1.120.2.jar", "CC Tweaked Compat", 1676502, false),
                entry("jade.jar", "Jade", 324717, true),
            ],
            ..Default::default()
        };
        (inst, root)
    }

    #[test]
    fn an_override_jar_is_the_packs_and_named_after_the_packs_entry() {
        let (mut inst, root) = atm10("named");
        let changed = claim_override_jars(&mut inst, &shipped(&["mods/cc-tweaked-1.120.2.jar", "config/x.toml"]), false);
        assert!(changed);
        let a = inst.addon_by_file("cc-tweaked-1.120.2.jar").unwrap();
        assert!(a.from_pack, "a pack file, not the player's");
        // Not the stranger's project: no update or removal comes from it.
        assert_eq!((a.project_id, a.file_id), (0, 0));
        assert_eq!(a.name, "CC: Tweaked");
        // Shown as the pack's entry for the icon and the mod page.
        assert_eq!((a.shown_as, a.shown_project()), (282001, 282001));
        // The manifest's own entry is untouched.
        let m = inst.addon_by_file("cc-tweaked-1.113.1.jar").unwrap();
        assert_eq!((m.project_id, m.name.as_str(), m.from_pack), (282001, "CC: Tweaked", true));
        // Run again: nothing more to do.
        assert!(!claim_override_jars(&mut inst, &shipped(&["mods/cc-tweaked-1.120.2.jar"]), false));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_match_that_is_a_different_mod_keeps_its_project() {
        let (root, mods) = scratch("other");
        jar(&mods.join("zoomify.jar"), "zoomify", "1", "Zoomify");
        jar(&mods.join("jade.jar"), "jade", "1", "Jade");
        let mut inst = Instance {
            root: root.clone(),
            addons: vec![entry("zoomify.jar", "Zoomify", 99, false), entry("jade.jar", "Jade", 324717, true)],
            ..Default::default()
        };
        assert!(claim_override_jars(&mut inst, &shipped(&["mods/zoomify.jar"]), false));
        let a = inst.addon_by_file("zoomify.jar").unwrap();
        assert!(a.from_pack);
        assert_eq!((a.project_id, a.name.as_str()), (99, "Zoomify"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn only_what_the_pack_ships_changes() {
        let (mut inst, root) = atm10("only");
        // The pack ships a different file: the player's copy stays theirs.
        assert!(!claim_override_jars(&mut inst, &shipped(&["mods/other.jar"]), true));
        let a = inst.addon_by_file("cc-tweaked-1.120.2.jar").unwrap();
        assert!(!a.from_pack);
        assert_eq!(a.project_id, 1676502);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_new_install_records_unknown_override_jars_as_the_packs() {
        let (root, mods) = scratch("add");
        jar(&mods.join("shipped.jar"), "shipped", "1", "Shipped");
        jar(&mods.join("mine.jar"), "mine", "1", "Mine");
        fs::rename(mods.join("shipped.jar"), mods.join("shipped.jar.disabled")).unwrap();
        let mut inst = Instance { root: root.clone(), ..Default::default() };
        let set = shipped(&["mods/shipped.jar"]);
        // A scan of an existing instance only fixes records, never invents them.
        assert!(!claim_override_jars(&mut inst, &set, false));
        assert!(inst.addons.is_empty());
        // An install records them, turned off as the pack's player left them.
        assert!(claim_override_jars(&mut inst, &set, true));
        assert_eq!(inst.addons.len(), 1, "{:?}", inst.addons);
        let a = &inst.addons[0];
        assert_eq!((a.file_name.as_str(), a.from_pack, a.enabled), ("shipped.jar", true, false));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_older_record_is_put_right_when_the_pack_is_known() {
        // The pack's own list (CurseForge's record) names the override jar.
        let (mut inst, root) = atm10("scan");
        fs::write(
            root.join("minecraftinstance.json"),
            r#"{"modpackOverrides":["mods\\cc-tweaked-1.120.2.jar","config\\a.toml"]}"#,
        )
        .unwrap();
        inst.pack = Some(PackRef { project_id: 925200, file_id: 9431424, ..Default::default() });
        assert!(claim_shipped_jars(&mut inst));
        let a = inst.addon_by_file("cc-tweaked-1.120.2.jar").unwrap();
        assert_eq!((a.from_pack, a.project_id, a.name.as_str()), (true, 0, "CC: Tweaked"));
        // It looks once per run: the second load costs nothing.
        assert!(!claim_shipped_jars(&mut inst));
        assert_eq!(inst.shipped_checked, 9431424, "the instance notes which pack file it checked");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_pack_file_checked_once_is_not_read_again_on_later_starts() {
        let (mut inst, root) = rewritten_by_0_72_1("marker");
        fs::write(
            root.join("minecraftinstance.json"),
            r#"{"modpackOverrides":["mods\\cc-tweaked-1.120.2.jar"]}"#,
        )
        .unwrap();
        inst.pack = Some(PackRef { project_id: 925200, file_id: 9431426, ..Default::default() });
        // A later start (a new process: the per-run memory is empty) of an
        // instance that already carries the note leaves everything alone,
        // although this jar would still be given its link.
        inst.shipped_checked = 9431426;
        assert!(!claim_shipped_jars(&mut inst));
        assert_eq!(inst.addon_by_file("cc-tweaked-1.120.2.jar").unwrap().shown_as, 0);
        // A pack update is another file: looked at again.
        inst.pack = Some(PackRef { project_id: 925200, file_id: 9431427, ..Default::default() });
        assert!(claim_shipped_jars(&mut inst));
        assert_eq!(inst.shipped_checked, 9431427);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_pack_without_a_known_list_is_looked_at_again_later() {
        let (mut inst, root) = atm10("nolist-note");
        inst.pack = Some(PackRef { project_id: 925200, file_id: 424243, ..Default::default() });
        assert!(!claim_shipped_jars(&mut inst));
        assert_eq!(inst.shipped_checked, 0, "no list yet: nothing is noted");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn nothing_changes_without_a_list_of_what_the_pack_ships() {
        let (mut inst, root) = atm10("nolist");
        inst.pack = Some(PackRef { project_id: 925200, file_id: 424242, ..Default::default() });
        assert!(!claim_shipped_jars(&mut inst));
        assert!(!inst.addon_by_file("cc-tweaked-1.120.2.jar").unwrap().from_pack);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_pack_install_marks_its_override_jars() {
        let dir = std::env::temp_dir().join(format!("hopper-claim-install-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let zip_path = dir.join("pack.zip");
        let tmp = dir.join("j.jar");
        jar(&tmp, "computercraft", "1.120.2", "CC: Tweaked");
        let jar_bytes = fs::read(&tmp).unwrap();
        let mut z = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
        z.start_file::<_, ()>("manifest.json", Default::default()).unwrap();
        z.write_all(br#"{"minecraft":{"version":"1.21.1","modLoaders":[{"id":"neoforge-21.1.1","primary":true}]},"name":"P","files":[],"overrides":"overrides"}"#).unwrap();
        z.start_file::<_, ()>("overrides/mods/cc-tweaked-1.120.2.jar", Default::default()).unwrap();
        z.write_all(&jar_bytes).unwrap();
        z.finish().unwrap();
        let jobs = crate::jobs::Jobs::default();
        let inst = import_zip(&dir.join("instances"), &zip_path, &jobs.start("t")).unwrap();
        let a = inst.addon_by_file("cc-tweaked-1.120.2.jar").expect("the override jar is recorded");
        assert!(a.from_pack);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn repair_puts_back_a_missing_override_jar_and_writes_over_nothing() {
        // Group sync took ATM10's CC: Tweaked 1.120.2 away (and its record);
        // 1.113.1 is still there. Jade is in the overrides too and is there
        // with the player's own bytes.
        let (mut inst, root) = atm10("repair");
        fs::remove_file(root.join("mods/cc-tweaked-1.120.2.jar")).unwrap();
        inst.addons.retain(|a| a.file_name != "cc-tweaked-1.120.2.jar");
        let mine = fs::read(root.join("mods/jade.jar")).unwrap();
        let zip_path = root.join("pack.zip");
        let mut z = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
        z.start_file::<_, ()>("manifest.json", Default::default()).unwrap();
        z.write_all(br#"{"minecraft":{"version":"1.21.1","modLoaders":[]},"name":"P","files":[],"overrides":"overrides"}"#).unwrap();
        for (name, bytes) in [("overrides/mods/cc-tweaked-1.120.2.jar", &b"pack's cc"[..]), ("overrides/mods/jade.jar", b"pack's jade")] {
            z.start_file::<_, ()>(name, Default::default()).unwrap();
            z.write_all(bytes).unwrap();
        }
        z.finish().unwrap();
        let set = shipped(&["mods/cc-tweaked-1.120.2.jar", "mods/jade.jar", "config/a.toml"]);
        assert_eq!(restore_jars_from(&mut inst, &zip_path, &set).unwrap(), 1);
        assert_eq!(fs::read(root.join("mods/cc-tweaked-1.120.2.jar")).unwrap(), b"pack's cc");
        assert_eq!(fs::read(root.join("mods/jade.jar")).unwrap(), mine, "a file that is there stays as it is");
        let a = inst.addon_by_file("cc-tweaked-1.120.2.jar").expect("recorded again");
        assert!(a.from_pack && a.enabled);
        // Nothing missing: nothing to do, the zip isn't even read.
        assert_eq!(restore_jars_from(&mut inst, &root.join("nope.zip"), &set).unwrap(), 0);
        // One turned off stays off when it comes back.
        fs::remove_file(root.join("mods/cc-tweaked-1.120.2.jar")).unwrap();
        inst.addons.iter_mut().filter(|a| a.file_name == "cc-tweaked-1.120.2.jar").for_each(|a| a.enabled = false);
        assert_eq!(restore_jars_from(&mut inst, &zip_path, &set).unwrap(), 1);
        assert!(root.join("mods/cc-tweaked-1.120.2.jar.disabled").is_file());
        let _ = fs::remove_dir_all(&root);
    }

    /// What 0.72.1 saved for ATM10: the override jar already named after the
    /// pack's entry with no project, and no `shown_as` yet.
    fn rewritten_by_0_72_1(name: &str) -> (Instance, PathBuf) {
        let (mut inst, root) = atm10(name);
        let a = &mut inst.addons[1];
        a.from_pack = true;
        a.project_id = 0;
        a.file_id = 0;
        a.name = "CC: Tweaked".into();
        (inst, root)
    }

    #[test]
    fn an_install_from_0_72_1_gets_the_display_link_on_the_next_load() {
        let (mut inst, root) = rewritten_by_0_72_1("legacy");
        fs::write(
            root.join("minecraftinstance.json"),
            r#"{"modpackOverrides":["mods\\cc-tweaked-1.120.2.jar"]}"#,
        )
        .unwrap();
        inst.pack = Some(PackRef { project_id: 925200, file_id: 9431425, ..Default::default() });
        assert!(claim_shipped_jars(&mut inst), "every jar is marked, yet this one still needs the link");
        let a = inst.addon_by_file("cc-tweaked-1.120.2.jar").unwrap();
        assert_eq!((a.project_id, a.shown_as, a.name.as_str()), (0, 282001, "CC: Tweaked"));
        assert!(a.from_pack);
        let _ = fs::remove_dir_all(&root);
    }

    /// TNP Limitless 8 ships CC: Tweaked 1.122.0 in its overrides; after an
    /// update it was recorded bare and nothing looked it up.
    #[test]
    fn only_the_packs_own_unnamed_override_jars_are_looked_up() {
        let (root, _) = scratch("unnamed-override");
        let inst = Instance {
            root: root.clone(),
            addons: vec![
                entry("shipped-new.jar", "", 0, true),
                entry("jade.jar", "Jade", 324717, true),
                entry("shipped-titled.jar", "Titled", 0, true),
                entry("mine.jar", "", 0, false),
            ],
            ..Default::default()
        };
        assert_eq!(unnamed_override_jars(&inst), ["shipped-new.jar"]);
        let _ = fs::remove_dir_all(&root);
    }

    /// An instance an older Hopper updated: its unnamed pack jars are offered
    /// for a look-up once per pack file, not on every check.
    #[test]
    fn unnamed_pack_jars_of_an_old_instance_are_offered_once() {
        let (root, _) = scratch("unnamed-once");
        let inst = Instance {
            root: root.clone(),
            pack: Some(PackRef { file_id: 9_999_001, ..Default::default() }),
            addons: vec![entry("shipped-new.jar", "", 0, true)],
            ..Default::default()
        };
        assert_eq!(unnamed_override_jars_once(&inst), ["shipped-new.jar"]);
        assert!(unnamed_override_jars_once(&inst).is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    /// With `HOPPER_TEST_JAR` set to the real cc-tweaked-1.21.1-forge-1.122.0.jar
    /// (CurseForge doesn't have it, Modrinth does): the lookup names it.
    #[test]
    #[ignore = "network: needs HOPPER_TEST_JAR"]
    fn a_pack_jar_only_modrinth_knows_gets_its_name_and_source() {
        let (root, mods) = scratch("cc-1122");
        let src = std::env::var("HOPPER_TEST_JAR").expect("HOPPER_TEST_JAR");
        fs::copy(&src, mods.join("cc-tweaked-1.21.1-forge-1.122.0.jar")).unwrap();
        let mut inst = Instance { root: root.clone(), addons: vec![entry("cc-tweaked-1.21.1-forge-1.122.0.jar", "", 0, true)], ..Default::default() };
        let jobs = crate::jobs::Jobs::new(crate::waker::noop());
        name_override_jars(&mut inst, &jobs.start("t"));
        let a = inst.addon_by_file("cc-tweaked-1.21.1-forge-1.122.0.jar").unwrap();
        eprintln!("RESULT name={:?} project={} mr={:?} from_pack={}", a.name, a.project_id, a.mr_project, a.from_pack);
        assert!(a.name.contains("CC"), "{:?}", a.name);
        assert!(a.from_pack);
        assert!(a.project_id != 0 || !a.mr_project.is_empty(), "has a source");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_override_jar_the_pack_does_not_list_keeps_no_project_and_no_display_link() {
        let (root, mods) = scratch("unlisted");
        jar(&mods.join("extra.jar"), "extra", "1", "Extra");
        jar(&mods.join("jade.jar"), "jade", "1", "Jade");
        let mut inst = Instance {
            root: root.clone(),
            addons: vec![entry("extra.jar", "Extra", 0, true), entry("jade.jar", "Jade", 324717, true)],
            ..Default::default()
        };
        claim_override_jars(&mut inst, &shipped(&["mods/extra.jar"]), false);
        let a = inst.addon_by_file("extra.jar").unwrap();
        assert_eq!((a.project_id, a.shown_as, a.shown_project()), (0, 0, 0));
        let _ = fs::remove_dir_all(&root);
    }

    /// The row shows as CC: Tweaked, but nothing that reads `project_id` sees a
    /// project: no update lookup, no share-code key shared with the pack's
    /// entry, no extra "in twice" row.
    #[test]
    fn a_shown_as_row_is_never_updated_shared_or_counted_as_the_packs_mod() {
        let (mut inst, root) = atm10("consumers");
        claim_override_jars(&mut inst, &shipped(&["mods/cc-tweaked-1.120.2.jar"]), false);
        let o = inst.addon_by_file("cc-tweaked-1.120.2.jar").unwrap().clone();
        let m = inst.addon_by_file("cc-tweaked-1.113.1.jar").unwrap().clone();
        assert_eq!(o.shown_project(), 282001);

        // Update checks: only the manifest's entry (and Jade) are looked up, and
        // there is no Modrinth hash or link to follow for the override jar.
        assert_eq!(crate::install::update_projects(&inst.addons), [282001, 324717]);
        assert!(o.mr_sha1.is_empty() && o.mr_project.is_empty() && o.source.is_none());

        // Group sync and share codes: its own key, not the pack entry's, and no
        // file entry (a code would otherwise publish it as a change).
        assert_eq!(crate::groupkey::addon_key(&m), "p:282001");
        assert_eq!(crate::groupkey::addon_key(&o), "n:cc-tweaked-1.120.2.jar");
        assert!(crate::sharecode::file_entry(&o).is_none());
        let plain = Addon { shown_as: 0, ..o.clone() };
        assert_eq!(crate::groupkey::addon_key(&plain), crate::groupkey::addon_key(&o));
        assert_eq!(crate::sharecode::file_entry(&plain), crate::sharecode::file_entry(&o));

        // The rows still serialize without the field when it is 0, and with it
        // otherwise (so a saved instance keeps it).
        assert!(!serde_json::to_string(&plain).unwrap().contains("shown_as"));
        let back: Addon = serde_json::from_str(&serde_json::to_string(&o).unwrap()).unwrap();
        assert_eq!(back.shown_as, 282001);

        // Duplicate detection reads the same rows either way.
        let before = crate::install::duplicates(&inst).iter().map(|d| (d.name.clone(), d.files.clone(), d.all_from_pack)).collect::<Vec<_>>();
        inst.addons[1].shown_as = 0;
        let after = crate::install::duplicates(&inst).iter().map(|d| (d.name.clone(), d.files.clone(), d.all_from_pack)).collect::<Vec<_>>();
        assert_eq!(before, after);
        let _ = fs::remove_dir_all(&root);
    }
}

/// ATM10's and TNP's CC: Tweaked, built small: fake jars that carry only a
/// mod id, a version and a title, and an instance around them. Shared by the
/// pack-mark, duplicate and group-sync tests.
#[cfg(test)]
pub(crate) mod cc_fixture {
    use super::*;
    use std::collections::BTreeMap;

    pub const MANIFEST_JAR: &str = "cc-tweaked-1.21.1-forge-1.113.1.jar";
    pub const OVERRIDE_JAR: &str = "cc-tweaked-1.21.1-forge-1.120.2.jar";

    /// A jar of one mod, as a NeoForge mod file.
    pub fn jar(path: &Path, mod_id: &str, version: &str, title: &str) {
        let mut z = zip::ZipWriter::new(fs::File::create(path).unwrap());
        z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
        write!(z, "[[mods]]\nmodId=\"{mod_id}\"\nversion=\"{version}\"\ndisplayName=\"{title}\"\n").unwrap();
        z.finish().unwrap();
    }

    /// Every file under the instance's `mods` folder with its sha256: the
    /// proof that nothing was deleted, moved or written over.
    pub fn hashes(root: &Path) -> BTreeMap<String, String> {
        use sha2::Digest;
        let mut out = BTreeMap::new();
        for e in fs::read_dir(root.join("mods")).into_iter().flatten().flatten() {
            if e.path().is_file() {
                let h = sha2::Sha256::digest(fs::read(e.path()).unwrap());
                out.insert(e.file_name().to_string_lossy().into_owned(), h.iter().map(|b| format!("{b:02x}")).collect());
            }
        }
        out
    }

    pub fn scratch(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("hopper-cc-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("mods")).unwrap();
        root
    }

    pub fn row(file: &str, name: &str, project: u64, file_id: u64, from_pack: bool) -> Addon {
        Addon {
            file_name: file.into(),
            name: name.into(),
            project_id: project,
            file_id,
            enabled: true,
            from_pack,
            class_id: cf::CLASS_MODS,
            ..Default::default()
        }
    }

    fn pack_files(root: &Path, version: &str, files: &[(u64, u64)], overrides: &[&str]) {
        let list: Vec<String> = files.iter().map(|(p, f)| format!(r#"{{"projectID":{p},"fileID":{f},"required":true}}"#)).collect();
        fs::write(
            root.join("manifest.json"),
            format!(
                r#"{{"minecraft":{{"version":"1.21.1","modLoaders":[{{"id":"neoforge-21.1.1","primary":true}}]}},"name":"P","version":"{version}","files":[{}],"overrides":"overrides"}}"#,
                list.join(",")
            ),
        )
        .unwrap();
        let o: Vec<String> = overrides.iter().map(|f| format!("\"mods\\\\{f}\"")).collect();
        fs::write(root.join("minecraftinstance.json"), format!(r#"{{"modpackOverrides":[{}]}}"#, o.join(","))).unwrap();
    }

    pub fn instance(root: &Path, pack: PackRef, addons: Vec<Addon>) -> Instance {
        Instance {
            root: root.to_path_buf(),
            name: "CC test".into(),
            loader: "neoforge-21.1.1".into(),
            game_version: "1.21.1".into(),
            pack: Some(pack),
            addons,
            // hopper.json is newer than minecraftinstance.json: loading it
            // never re-imports the CurseForge file over it.
            imported_from_cf: i64::MAX,
            format: crate::instances::FORMAT,
            ..Default::default()
        }
    }

    /// ATM10 8.5 after a friend's sync took CC: Tweaked 1.113.1 away and put
    /// it back as a plain mod: the manifest's row is `from_pack: false`; the
    /// pack's override jar 1.120.2 is already claimed (no project, shown as
    /// 282001). Jade is a pack mod, mine.jar the player's own. Saved.
    pub fn atm10_broken(name: &str) -> (Instance, PathBuf) {
        let root = scratch(name);
        let mods = root.join("mods");
        jar(&mods.join(MANIFEST_JAR), "computercraft", "1.113.1", "CC: Tweaked");
        jar(&mods.join(OVERRIDE_JAR), "computercraft", "1.120.2", "CC: Tweaked");
        jar(&mods.join("jade.jar"), "jade", "15.0", "Jade");
        jar(&mods.join("mine.jar"), "mine", "1", "Mine");
        pack_files(&root, "8.5", &[(282001, 5714512), (324717, 3247170)], &[OVERRIDE_JAR]);
        let mut cc = row(OVERRIDE_JAR, "CC: Tweaked", 0, 0, true);
        cc.shown_as = 282001;
        let inst = instance(
            &root,
            PackRef { project_id: 925200, file_id: 6000085, name: "All the Mods 10".into(), version: "8.5".into(), ..Default::default() },
            vec![
                row(MANIFEST_JAR, "CC: Tweaked", 282001, 5714512, false),
                cc,
                row("jade.jar", "Jade", 324717, 3247170, true),
                row("mine.jar", "Mine", 77, 770, false),
            ],
        );
        inst.save().unwrap();
        (inst, root)
    }

    /// TNP Limitless 8 1.80.0: the manifest has no CC: Tweaked; the pack ships
    /// 1.120.2 in its overrides, and CurseForge matched that jar by
    /// fingerprint to "CC Tweaked Compat" (a stranger's re-upload, 1676502).
    /// Saved.
    pub fn tnp(name: &str) -> (Instance, PathBuf) {
        let root = scratch(name);
        let mods = root.join("mods");
        jar(&mods.join(OVERRIDE_JAR), "computercraft", "1.120.2", "CC: Tweaked");
        jar(&mods.join("jade.jar"), "jade", "15.0", "Jade");
        pack_files(&root, "1.80.0", &[(324717, 3247170)], &[OVERRIDE_JAR]);
        let mut cc = row(OVERRIDE_JAR, "CC Tweaked Compat", 1676502, 8778582, true);
        cc.page = "https://www.curseforge.com/minecraft/mc-mods/cc-tweaked-compat".into();
        cc.author = "someone-else".into();
        cc.icon = "https://example.invalid/compat.png".into();
        let inst = instance(
            &root,
            PackRef { project_id: 1000001, file_id: 7000080, name: "TNP Limitless 8".into(), version: "1.80.0".into(), ..Default::default() },
            vec![cc, row("jade.jar", "Jade", 324717, 3247170, true)],
        );
        inst.save().unwrap();
        (inst, root)
    }
}

#[cfg(test)]
mod manifest_mark_tests {
    use super::cc_fixture::*;
    use super::*;

    #[test]
    fn a_manifest_row_put_back_as_the_players_is_the_packs_again() {
        let (mut inst, root) = atm10_broken("remark");
        let before = hashes(&root);
        // Before: the Mods tab's false note, with a copy the player could remove.
        let d = crate::install::duplicates(&inst);
        assert_eq!(d.len(), 1);
        assert!(d[0].is_shown() && !d[0].all_from_pack, "{d:?}");

        assert!(remark_manifest_rows(&mut inst));
        let m = inst.addon_by_file(MANIFEST_JAR).unwrap();
        assert!(m.from_pack, "the manifest's own file is the pack's");
        assert_eq!((m.project_id, m.file_id), (282001, 5714512), "its identity is kept");
        assert!(!inst.addon_by_file("mine.jar").unwrap().from_pack, "the player's own mod stays theirs");
        // After: both copies are the pack's, so there is no note and no button.
        let d = crate::install::duplicates(&inst);
        assert_eq!(d.len(), 1);
        assert!(d[0].all_from_pack && !d[0].is_shown(), "{d:?}");
        assert_eq!(d[0].loads, "1.120.2");
        // Nothing to do the second time.
        assert!(!remark_manifest_rows(&mut inst));
        assert_eq!(hashes(&root), before, "no jar was deleted or changed");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_row_on_another_file_or_kept_only_here_stays_the_players() {
        let (mut inst, root) = atm10_broken("remark-other");
        let before = hashes(&root);
        // The player updated the pack's Jade to another file, and keeps CC:
        // Tweaked 1.113.1 only on this PC.
        let j = inst.addons.iter().position(|a| a.file_name == "jade.jar").unwrap();
        inst.addons[j].from_pack = false;
        inst.addons[j].file_id = 9999999;
        let cc = inst.addons.iter().position(|a| a.file_name == MANIFEST_JAR).unwrap();
        let key = crate::groupkey::addon_key(&inst.addons[cc]);
        inst.only_here.insert(key, Default::default());
        assert!(!remark_manifest_rows(&mut inst));
        assert!(!inst.addons[j].from_pack && !inst.addons[cc].from_pack);
        assert_eq!(hashes(&root), before);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_manifest_of_another_version_marks_nothing() {
        let (mut inst, root) = atm10_broken("remark-stale");
        // manifest.json is 8.5, the instance moved to 8.6 (no cached pack file).
        inst.pack.as_mut().unwrap().version = "8.6".into();
        inst.pack.as_mut().unwrap().file_id = 424299;
        assert!(manifest_files(&inst).is_none());
        assert!(!remark_manifest_rows(&mut inst));
        assert!(!inst.addon_by_file(MANIFEST_JAR).unwrap().from_pack);
        let _ = fs::remove_dir_all(&root);
    }

    /// The real path: loading the instance re-marks the row, saves it quietly
    /// (no change of the player's for a group), and does it again each time
    /// the rows change, not once per pack file.
    #[test]
    fn loading_re_marks_every_time_the_rows_change_and_shares_nothing() {
        crate::actor::record_in_tests();
        let (_, root) = atm10_broken("remark-load");
        let before = hashes(&root);
        crate::synccore::local::watch(&root);
        let inst = crate::instances::load(&root).unwrap();
        assert!(inst.addon_by_file(MANIFEST_JAR).unwrap().from_pack);
        assert!(crate::instances::load(&root).unwrap().addon_by_file(MANIFEST_JAR).unwrap().from_pack, "saved");
        // A friend's sync removes it and puts it back as a plain mod again.
        let mut again = crate::instances::load(&root).unwrap();
        again.addons.iter_mut().filter(|a| a.file_name == MANIFEST_JAR).for_each(|a| a.from_pack = false);
        {
            let _q = crate::actor::quiet(&root);
            again.save().unwrap();
        }
        let inst = crate::instances::load(&root).unwrap();
        assert!(inst.addon_by_file(MANIFEST_JAR).unwrap().from_pack, "marked again on the next load");
        assert!(crate::synccore::local::take(&root).is_empty(), "marking the pack's rows is no change to share");
        // The watch is live: a real change of the player's is queued.
        let mut mine = inst.clone();
        mine.addons.iter_mut().filter(|a| a.file_name == "mine.jar").for_each(|a| a.enabled = false);
        mine.save().unwrap();
        assert_eq!(crate::synccore::local::take(&root).len(), 1, "the player's own switch is a change");
        crate::synccore::local::unwatch(&root);
        assert_eq!(hashes(&root), before, "no jar was deleted or changed");
        let _ = fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod manifest_mark_sync_tests {
    use super::cc_fixture::*;
    use super::*;

    /// A group copy that applied the row as a plain file sees no difference
    /// once it is the pack's again: no "This PC differs", nothing to send.
    #[test]
    fn re_marking_makes_no_sync_drift() {
        let (mut inst, root) = atm10_broken("remark-drift");
        let applied = crate::synccore::local::snapshot(&inst).values;
        assert!(remark_manifest_rows(&mut inst));
        let after = crate::synccore::local::snapshot(&inst);
        assert_ne!(after.values, applied, "the row is now a pack state");
        assert!(crate::synccore::local::drift(&applied, &after).is_empty());
        let _ = fs::remove_dir_all(&root);
    }
}

/// One test pack with a loose jar in its own files, through every feature.
#[cfg(test)]
#[path = "packjar_tests.rs"]
mod packjar_tests;

#[cfg(test)]
mod stranger_match_tests {
    use super::cc_fixture::*;
    use super::*;
    use std::cell::Cell;

    fn cc_tweaked() -> cf::Mod {
        cf::Mod {
            id: 282001,
            name: "CC: Tweaked".into(),
            slug: "cc-tweaked".into(),
            class_id: Some(cf::CLASS_MODS),
            authors: vec![cf::Author { id: 1, name: "SquidDev".into(), url: String::new() }],
            ..Default::default()
        }
    }

    fn fix(inst: &mut Instance, find: &dyn Fn(&Path, &str, &[String]) -> Option<cf::Mod>) -> bool {
        let s = shipped_of(inst);
        fix_stranger_matches(inst, &s, find)
    }

    fn shipped_of(inst: &Instance) -> HashSet<String> {
        crate::pack_where::shipped(inst).expect("the fixture lists its overrides")
    }

    #[test]
    fn a_pack_jar_matched_to_a_strangers_reupload_is_named_after_itself() {
        let (mut inst, root) = tnp("stranger");
        let before = hashes(&root);
        let key = crate::synccore::local::key_of(inst.addon_by_file(OVERRIDE_JAR).unwrap());
        let group_key = crate::groupkey::addon_key(inst.addon_by_file(OVERRIDE_JAR).unwrap());
        let applied = crate::synccore::local::snapshot(&inst).values;
        let asked = Cell::new(0);
        let find = |_: &Path, title: &str, ids: &[String]| {
            asked.set(asked.get() + 1);
            assert_eq!((title, ids), ("CC: Tweaked", &["computercraft".to_string()][..]));
            Some(cc_tweaked())
        };
        assert!(fix(&mut inst, &find));
        let a = inst.addon_by_file(OVERRIDE_JAR).unwrap();
        assert_eq!((a.project_id, a.file_id, a.was_project, a.shown_as), (0, 0, 1676502, 282001));
        assert_eq!(a.name, "CC: Tweaked");
        assert_eq!(a.author, "SquidDev");
        assert_eq!(a.page, "https://www.curseforge.com/minecraft/mc-mods/cc-tweaked");
        assert!(a.from_pack && a.enabled, "still the pack's, still on");
        // Group sync knows it by the same key: no drift, nothing to share.
        assert_eq!(crate::synccore::local::key_of(a), key);
        assert_eq!(crate::groupkey::addon_key(a), group_key);
        let after = crate::synccore::local::snapshot(&inst);
        assert_eq!(after.values, applied);
        assert!(crate::synccore::local::drift(&applied, &after).is_empty());
        // Nothing is asked or changed again.
        assert!(!fix(&mut inst, &find));
        assert_eq!(asked.get(), 1);
        // No update can come from the stranger's project any more.
        assert!(inst.addons.iter().all(|a| a.project_id != 1676502));
        // Saved and read back.
        inst.save().unwrap();
        let back = crate::instances::load(&root).unwrap();
        assert_eq!(back.addon_by_file(OVERRIDE_JAR).unwrap().was_project, 1676502);
        assert_eq!(hashes(&root), before, "no jar was deleted or changed");
        let _ = fs::remove_dir_all(&root);
    }

    /// Without a project that fits the jar the stranger's stays: taking a
    /// correct match away would be worse.
    #[test]
    fn without_proof_of_the_real_project_the_match_stays() {
        let (mut inst, root) = tnp("stranger-none");
        let before = hashes(&root);
        let was = inst.addon_by_file(OVERRIDE_JAR).unwrap().clone();
        assert!(!fix(&mut inst, &|_, _, _| None));
        let other = cf::Mod { id: 5, name: "Some Other Mod".into(), slug: "some-other-mod".into(), ..Default::default() };
        assert!(!fix(&mut inst, &|_, _, _| Some(other.clone())));
        // The same stranger again is no proof either.
        let same = cf::Mod { id: 1676502, name: "CC: Tweaked".into(), ..Default::default() };
        assert!(!fix(&mut inst, &|_, _, _| Some(same.clone())));
        let a = inst.addon_by_file(OVERRIDE_JAR).unwrap();
        assert_eq!((a.project_id, a.file_id, a.name.as_str(), a.was_project), (was.project_id, was.file_id, was.name.as_str(), 0));
        assert_eq!(hashes(&root), before);
        let _ = fs::remove_dir_all(&root);
    }

    /// A match whose name, slug or mod id fits the jar is never looked at,
    /// as with `a_match_that_is_a_different_mod_keeps_its_project`.
    #[test]
    fn a_match_that_fits_the_jar_is_never_questioned() {
        let (mut inst, root) = tnp("stranger-fits");
        let mods = root.join("mods");
        jar(&mods.join("zoomify.jar"), "zoomify", "1", "Zoomify");
        jar(&mods.join("ae2.jar"), "ae2", "1", "Applied Energistics 2");
        let mut z = inst.addons[0].clone();
        (z.file_name, z.name, z.project_id, z.file_id, z.page) = ("zoomify.jar".into(), "Zoomify".into(), 99, 990, String::new());
        let mut ae = z.clone();
        (ae.file_name, ae.name, ae.project_id, ae.page) =
            ("ae2.jar".into(), "AE2".into(), 223794, "https://www.curseforge.com/minecraft/mc-mods/ae2".into());
        inst.addons.retain(|a| a.file_name != OVERRIDE_JAR);
        inst.addons.extend([z, ae]);
        let shipped: HashSet<String> = ["mods/zoomify.jar", "mods/ae2.jar"].into_iter().map(String::from).collect();
        let before = hashes(&root);
        let find = |_: &Path, _: &str, _: &[String]| -> Option<cf::Mod> { panic!("a fitting match is never looked up") };
        assert!(!fix_stranger_matches(&mut inst, &shipped, &find));
        assert_eq!(inst.addon_by_file("zoomify.jar").unwrap().project_id, 99);
        assert_eq!(inst.addon_by_file("ae2.jar").unwrap().project_id, 223794);
        assert_eq!(hashes(&root), before);
        let _ = fs::remove_dir_all(&root);
    }

    /// Only the pack's own override jars: not one the manifest lists, not
    /// the player's, not one another row is on too.
    #[test]
    fn only_a_packs_unlisted_override_jar_is_looked_at() {
        let find = |_: &Path, _: &str, _: &[String]| -> Option<cf::Mod> { panic!("not a candidate") };
        // The player's own copy.
        let (mut inst, root) = tnp("stranger-player");
        inst.addons[0].from_pack = false;
        assert!(!fix(&mut inst, &find));
        let _ = fs::remove_dir_all(&root);
        // The pack lists that project itself.
        let (mut inst, root) = tnp("stranger-listed");
        let m = r#"{"minecraft":{"version":"1.21.1","modLoaders":[]},"version":"1.80.0","files":[{"projectID":1676502,"fileID":8778582}]}"#;
        fs::write(root.join("manifest.json"), m).unwrap();
        assert!(!fix(&mut inst, &find));
        let _ = fs::remove_dir_all(&root);
        // Not in the pack's overrides.
        let (mut inst, root) = tnp("stranger-unshipped");
        assert!(!fix_stranger_matches(&mut inst, &HashSet::new(), &find));
        // Another row is on the same project.
        let mut twin = inst.addons[0].clone();
        twin.file_name = "other.jar".into();
        inst.addons.push(twin);
        assert!(!fix(&mut inst, &find));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_modrinth_project_gives_the_name_and_page_but_no_number() {
        let (mut inst, root) = tnp("stranger-mr");
        let mr = cf::Mod {
            id: crate::modrinth::num_id("gu7yAYhd"),
            name: "CC: Tweaked".into(),
            slug: "cc-tweaked".into(),
            links: cf::Links { website_url: "https://modrinth.com/mod/cc-tweaked".into(), ..Default::default() },
            ..Default::default()
        };
        assert!(fix(&mut inst, &|_, _, _| Some(mr.clone())));
        let a = inst.addon_by_file(OVERRIDE_JAR).unwrap();
        assert_eq!((a.project_id, a.shown_as, a.was_project), (0, 0, 1676502));
        assert_eq!(a.page, "https://modrinth.com/mod/cc-tweaked");
        let _ = fs::remove_dir_all(&root);
    }

    /// A pack zip kept from before is used only while it is the file the
    /// site lists; a damaged or swapped one is downloaded again.
    #[test]
    fn a_saved_pack_is_checked_before_it_is_used() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        let good = b"the pack as the site has it".to_vec();
        // As long as the good one, so only the checksum tells.
        let bad = b"the pack with other contents".to_vec();
        let bad = bad[..good.len()].to_vec();
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr().to_ip().unwrap());
        let asked = std::sync::Arc::new(AtomicUsize::new(0));
        let (n, body, wrong) = (asked.clone(), good.clone(), bad.clone());
        std::thread::spawn(move || {
            for rq in server.incoming_requests() {
                n.fetch_add(1, SeqCst);
                let b = if rq.url() == "/wrong" { &wrong } else { &body };
                let _ = rq.respond(tiny_http::Response::from_data(b.clone()));
            }
        });
        let cache = std::env::temp_dir().join(format!("hopper-packcache-{}", std::process::id()));
        let _ = fs::remove_dir_all(&cache);
        fs::create_dir_all(&cache).unwrap();
        let jobs = crate::jobs::Jobs::default();
        let job = jobs.start("t");
        let file = |id: u64, at: &str| cf::File {
            id,
            file_name: "pack.zip".into(),
            file_length: good.len() as u64,
            download_url: Some(format!("{base}{at}")),
            hashes: vec![cf::FileHash { value: crate::modrinth::sha1(&good), algo: 1 }],
            ..Default::default()
        };
        type Fetch = fn(&Path, &cf::File, &Job) -> anyhow::Result<PathBuf>;
        let both: [(u64, Fetch); 2] = [(1, fetch_pack_zip_in), (2, fetch_mrpack_in)];
        for (id, fetch) in both {
            asked.store(0, SeqCst);
            // Downloaded once, then used as it is.
            let p = fetch(&cache, &file(id, "/f"), &job).unwrap();
            assert_eq!(fetch(&cache, &file(id, "/f"), &job).unwrap(), p);
            assert_eq!((asked.load(SeqCst), fs::read(&p).unwrap()), (1, good.clone()));
            // Changed on disk, or cut short: downloaded again.
            for broken in [&bad[..], &good[..5], b""] {
                asked.store(0, SeqCst);
                fs::write(&p, broken).unwrap();
                assert_eq!(fetch(&cache, &file(id, "/f"), &job).unwrap(), p);
                assert_eq!((asked.load(SeqCst), fs::read(&p).unwrap()), (1, good.clone()));
            }
            // And when the download isn't it either, nothing is used or kept.
            fs::write(&p, &bad).unwrap();
            assert!(fetch(&cache, &file(id, "/wrong"), &job).is_err());
            assert!(!p.exists());
        }
        let _ = fs::remove_dir_all(&cache);
    }

    /// Versions out of a pack end up in folder names, addresses and the
    /// command that installs the loader: nonsense stops at the manifest.
    #[test]
    fn a_pack_with_impossible_versions_is_not_read() {
        use std::io::Write as _;
        let p = std::env::temp_dir().join(format!("hopper-badversions-{}.zip", std::process::id()));
        let write = |name: &str, v: serde_json::Value| {
            let mut w = zip::ZipWriter::new(fs::File::create(&p).unwrap());
            w.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(v.to_string().as_bytes()).unwrap();
            w.finish().unwrap();
        };
        let cf = |mc: &str, loader: &str| {
            write("manifest.json", serde_json::json!({ "minecraft": { "version": mc, "modLoaders": [{ "id": loader, "primary": true }] }, "files": [] }));
            read_manifest(&p).map(|m| (m.minecraft.version.clone(), m.loader()))
        };
        let mr = |mc: &str, loader: &str| {
            write("modrinth.index.json", serde_json::json!({ "name": "P", "versionId": "1", "files": [], "dependencies": { "minecraft": mc, "neoforge": loader } }));
            read_mr_index(&p).map(|i| (i.minecraft(), i.loader()))
        };
        let ok = ("1.21.1".to_string(), "neoforge-21.1.219".to_string());
        assert_eq!(cf("1.21.1", "neoforge-21.1.219").unwrap(), ok);
        assert_eq!(mr("1.21.1", "21.1.219").unwrap(), ok);
        for bad in ["../../evil", "21.1.1/../../x", "21.1 & calc", "21.1\\x", "21.1?x=1", "21.1#", "21.1\"", "21..1"] {
            let e = cf("1.21.1", &format!("neoforge-{bad}")).err().unwrap_or_else(|| panic!("{bad}")).to_string();
            assert!(e.starts_with("This pack names a mod loader version that can't be real"), "{e}");
            assert!(mr("1.21.1", bad).is_err(), "{bad}");
            let e = cf(bad, "neoforge-21.1.219").err().unwrap_or_else(|| panic!("{bad}")).to_string();
            assert!(e.starts_with("This pack names a Minecraft version that can't be real"), "{e}");
            assert!(mr(bad, "21.1.219").is_err(), "{bad}");
        }
        let _ = fs::remove_file(&p);
    }
}
