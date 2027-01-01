//! Backups of a hosted server in `<server>/.hopper-server-backups`, either
//! the whole folder or just its worlds. A running server's world is saved
//! first and saving is paused while the backup is made (`save-off`,
//! `save-all flush`, then `save-on`), using quick delta staging when feasible
//! so `save-on` runs almost immediately.
//!
//! New backups are snapshots in a deduplicated packfile chunk store
//! ([`super::chunkstore`]) with Anvil 4×4 tile compression for `.mca` regions
//! and zstd compression for other files and manifests. Older panels made zips
//! or loose chunks; those stay listed and restore the same way.
//!
//! Scheduled backups are thinned by [`Keep`] (default: newest 12, 7 daily,
//! 4 weekly); manual, safety, and pinned backups are never thinned. A
//! pre-prune health gate refuses to delete older backups if the newest backup
//! finished with warnings (flush timeout, invalid `level.dat`, read errors, or
//! a sharp world drop).
//!
//! Restoring needs the server stopped; snapshot files are verified by SHA-256
//! into a sibling staging folder before worlds are atomically swapped aside.

use super::anvil;
use super::chunkstore::{self, FileCodec, FileRef, Manifest, PreparedFile, Store};
use super::process::LocalServer;
use crate::jobs::Job;
use anyhow::{Context as _, bail};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const DIR: &str = ".hopper-server-backups";
/// Worlds a restore replaced, kept beside the backups.
const REPLACED: &str = "replaced";
const STAGE_PREFIX: &str = ".snap-stage-";
const RESTORE_STAGE_PREFIX: &str = ".restore-staging-";
/// Maximum total size of changed files to copy into delta staging so `save-on`
/// can resume before compression runs. Larger runs stream directly under `save-off`.
const DELTA_STAGE_CAP: u64 = 1 << 30;

static STAGE_SEQ: AtomicU64 = AtomicU64::new(1);

/// What a backup holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// Everything but logs, crash reports and Hopper's own folders.
    Full,
    /// The worlds (level-name and its _nether / _the_end).
    Worlds,
}

/// Why it was made.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Manual,
    Scheduled,
    /// Made before something risky (a restore, a pack update).
    Safety,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Backup {
    /// Its id: the zip's file name, or a snapshot's name (ending `.snap`).
    pub name: String,
    /// Unix seconds.
    pub at: u64,
    /// Bytes: of the zip, or of all the files a snapshot holds.
    pub size: u64,
    pub files: usize,
    pub scope: Scope,
    pub kind: Kind,
    pub note: String,
    /// Bytes this backup added to the store (snapshots; 0 for zips, whose
    /// `size` is what they take).
    #[serde(default)]
    pub added: u64,
    /// Order within a second: a later backup has a higher number. 0 for ones
    /// made before it was kept (those fall back to their name).
    #[serde(default)]
    pub seq: u64,
    /// Protected from pruning and accidental deletion.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// Health warnings recorded during backup creation (empty = healthy).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Why a backup warned, in one line for its row: the first reason, and how
/// many more there are. `None` when it's healthy.
pub fn warning_line(warnings: &[String]) -> Option<String> {
    match warnings {
        [] => None,
        [one] => Some(one.clone()),
        [first, rest @ ..] => Some(format!("{first} (+{} more)", rest.len())),
    }
}

impl Backup {
    pub fn is_zip(&self) -> bool {
        self.name.ends_with(".zip")
    }

    pub fn is_healthy(&self) -> bool {
        self.warnings.is_empty()
    }
}

/// Per-server exclusion settings (`<server>/.hopper-server-backups/excludes.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Excludes {
    /// Skip regenerable caches like `DistantHorizons.sqlite*` (on by default).
    pub exclude_caches: bool,
    /// Extra relative glob patterns (`/` separated, e.g. `bluemap/web/**`).
    pub patterns: Vec<String>,
}

impl Default for Excludes {
    fn default() -> Self {
        Excludes { exclude_caches: true, patterns: Vec::new() }
    }
}

/// Result of [`verify`]: integrity check of a backup's chunks and metadata.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VerifyReport {
    pub ok: bool,
    pub files: usize,
    pub chunks: usize,
    pub missing: Vec<String>,
    pub corrupt: Vec<String>,
    pub warnings: Vec<String>,
}

const META: &str = "backups.json";
const EXCLUDES: &str = "excludes.json";

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn dir(root: &Path) -> PathBuf {
    root.join(DIR)
}

fn meta_lock() -> &'static std::sync::Mutex<()> {
    static L: std::sync::Mutex<()> = std::sync::Mutex::new(());
    &L
}

fn load_meta(root: &Path) -> Vec<Backup> {
    fs::read(dir(root).join(META)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save_meta(root: &Path, list: &[Backup]) -> anyhow::Result<()> {
    chunkstore::write_durable(&dir(root).join(META), &serde_json::to_vec_pretty(list)?)
}

/// Changes the list of backups under a lock, so two jobs finishing at once
/// don't drop each other's entry.
fn edit_meta(root: &Path, f: impl FnOnce(&mut Vec<Backup>)) -> anyhow::Result<()> {
    let _g = meta_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut meta = load_meta(root);
    f(&mut meta);
    save_meta(root, &meta)
}

/// The server's chunk store.
pub fn store(root: &Path) -> Store {
    Store::new(&dir(root))
}

fn exists(root: &Path, name: &str) -> bool {
    if name.ends_with(chunkstore::EXT) { store(root).has_manifest(name) } else { dir(root).join(name).is_file() }
}

/// The server's backups, newest first (only ones that still exist). One
/// put back from the server's trash has its file again but no entry: it
/// joins the list from what its file says.
pub fn list(root: &Path) -> Vec<Backup> {
    let mut l: Vec<Backup> = load_meta(root).into_iter().filter(|b| exists(root, &b.name)).collect();
    let st = store(root);
    for n in st.names() {
        if !l.iter().any(|b| b.name == n)
            && let Ok(m) = st.manifest(&n)
        {
            l.push(from_manifest(&m));
        }
    }
    for e in fs::read_dir(dir(root)).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.ends_with(".zip") && check(&name).is_ok() && !l.iter().any(|b| b.name == name)
            && let Ok(md) = e.metadata()
        {
            let at = md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
            l.push(Backup {
                name,
                at,
                size: md.len(),
                files: 0,
                scope: Scope::Full,
                kind: Kind::Manual,
                note: String::new(),
                added: 0,
                seq: 0,
                pinned: false,
                warnings: Vec::new(),
            });
        }
    }
    l.sort_by(newest_first);
    l
}

/// The number a name ends with when it was made in the same second as
/// another (`…-full.snap`, `…-full-2.snap`, `…-full-3.snap`); the first has
/// none, so counts as 1.
fn name_seq(name: &str) -> u64 {
    let stem = name.strip_suffix(chunkstore::EXT).unwrap_or(name);
    match stem.rsplit_once('-') {
        Some((_, n)) if !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()) => n.parse().unwrap_or(1),
        _ => 1,
    }
}

/// Newest first: by time, then in the order they were made, then (for ones
/// from before that was kept) by the number in the name, then by name, so
/// the list never depends on the order the folder was read in.
fn newest_first(a: &Backup, b: &Backup) -> std::cmp::Ordering {
    (b.at, b.seq, name_seq(&b.name), &b.name).cmp(&(a.at, a.seq, name_seq(&a.name), &a.name))
}

fn from_manifest(m: &Manifest) -> Backup {
    Backup {
        name: m.name.clone(),
        at: m.at,
        size: m.size,
        files: m.files.len(),
        scope: m.scope,
        kind: m.kind,
        note: m.note.clone(),
        added: m.added,
        seq: m.seq,
        pinned: m.pinned,
        warnings: m.warnings.clone(),
    }
}

/// Bytes the backups take on disk: the store plus the zips.
pub fn usage(root: &Path) -> u64 {
    let zips: u64 = list(root).iter().filter(|b| b.is_zip()).map(|b| b.size).sum();
    zips + store(root).usage()
}

/// A snapshot whose chunks were put in the store by hand (brought back
/// from an off-site copy) joins the list.
pub fn adopt(root: &Path, m: &Manifest) -> anyhow::Result<Backup> {
    check(&m.name)?;
    if !m.name.ends_with(chunkstore::EXT) {
        bail!("not a snapshot");
    }
    store(root).save_manifest(m)?;
    let b = from_manifest(m);
    edit_meta(root, |meta| {
        meta.retain(|x| x.name != b.name);
        meta.push(b.clone());
    })?;
    Ok(b)
}

/// The world folders: `level-name` and its dimension folders (Bukkit-style
/// servers keep them apart).
pub fn worlds(root: &Path) -> Vec<String> {
    let level = super::properties::Properties::load(&root.join("server.properties"))
        .ok()
        .and_then(|p| p.get("level-name").map(str::to_string))
        .unwrap_or_else(|| "world".into());
    [level.clone(), format!("{level}_nether"), format!("{level}_the_end")]
        .into_iter()
        .filter(|w| root.join(w).is_dir())
        .collect()
}

/// Per-server backup exclusions.
pub fn excludes(root: &Path) -> Excludes {
    fs::read(dir(root).join(EXCLUDES)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Saves per-server backup exclusions durably.
pub fn set_excludes(root: &Path, mut ex: Excludes) -> anyhow::Result<Excludes> {
    ex.patterns = ex
        .patterns
        .into_iter()
        .map(|p| p.trim().replace('\\', "/"))
        .filter(|p| !p.is_empty())
        .collect();
    ex.patterns.dedup();
    chunkstore::write_durable(&dir(root).join(EXCLUDES), &serde_json::to_vec_pretty(&ex)?)?;
    Ok(ex)
}

/// Left out of every backup: other backups, Hopper's folders, logs,
/// Minecraft's exclusive `session.lock`, and the `tmp_` copies it writes world
/// data to before swapping them in (gone again by the time they'd be read).
fn skipped(rel: &str) -> bool {
    let first = rel.split('/').next().unwrap_or("");
    matches!(first, DIR | ".hopper-trash" | crate::recently_deleted::DIR | ".hopper-uploads" | ".hopper-backups" | "logs" | "crash-reports" | "debug")
        || rel.ends_with("session.lock")
        || rel.rsplit_once("/data/").is_some_and(|(_, f)| f.starts_with("tmp_") && f.ends_with(".dat"))
        || rel == super::process::CONSOLE_FILE
        || rel == crate::instances::SAVE_LOCK
}

/// Regenerable cache files excluded by default when `exclude_caches` is on.
fn is_regenerable_cache(rel: &str) -> bool {
    let file = rel.rsplit('/').next().unwrap_or(rel).to_ascii_lowercase();
    matches!(
        file.as_str(),
        "distanthorizons.sqlite" | "distanthorizons.sqlite-wal" | "distanthorizons.sqlite-shm" | "distanthorizons.sqlite-journal"
    )
}

/// Simple glob matching (`*` within a segment, `**` across segments, `?` any
/// char). Case-insensitive on Windows.
fn glob_match(pat: &str, text: &str) -> bool {
    let pat = pat.trim().trim_start_matches("./");
    if pat.is_empty() {
        return false;
    }
    let norm = |s: &str| if cfg!(windows) { s.to_ascii_lowercase() } else { s.to_string() };
    let p_str = norm(pat);
    let t_str = norm(text);
    // A trailing `/` matches anything inside that folder.
    if let Some(prefix) = p_str.strip_suffix('/') {
        return t_str == prefix || t_str.starts_with(&format!("{prefix}/"));
    }
    // A pattern with no `/` matches either the full path or just the filename.
    if !p_str.contains('/') {
        let base = t_str.rsplit('/').next().unwrap_or(&t_str);
        if seg_match(p_str.as_bytes(), base.as_bytes()) {
            return true;
        }
    }
    let p_segs: Vec<&str> = p_str.split('/').collect();
    let t_segs: Vec<&str> = t_str.split('/').collect();
    path_match(&p_segs, &t_segs)
}

fn path_match(p: &[&str], t: &[&str]) -> bool {
    if p.is_empty() {
        return t.is_empty();
    }
    if p[0] == "**" {
        if path_match(&p[1..], t) {
            return true;
        }
        return !t.is_empty() && path_match(p, &t[1..]);
    }
    if t.is_empty() {
        return false;
    }
    seg_match(p[0].as_bytes(), t[0].as_bytes()) && path_match(&p[1..], &t[1..])
}

fn seg_match(p: &[u8], t: &[u8]) -> bool {
    let (mut pi, mut ti) = (0, 0);
    let (mut star_p, mut star_t) = (None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star_p = Some(pi);
            star_t = ti;
            pi += 1;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

fn excluded(rel: &str, ex: &Excludes) -> bool {
    if skipped(rel) {
        return true;
    }
    if ex.exclude_caches && is_regenerable_cache(rel) {
        return true;
    }
    ex.patterns.iter().any(|p| glob_match(p, rel))
}

/// Files whose contents are already compressed: stored as they are (`.mca` is
/// handled separately by Anvil tile decomposition).
fn stored(rel: &str) -> bool {
    let l = rel.to_ascii_lowercase();
    [".jar", ".zip", ".png", ".gz", ".jpg", ".ogg", ".mcc", ".linear"].iter().any(|e| l.ends_with(e))
}

fn is_mca(rel: &str) -> bool {
    rel.to_ascii_lowercase().ends_with(".mca")
}

fn walk(root: &Path, from: &Path, ex: &Excludes, out: &mut Vec<String>) {
    let Ok(rd) = fs::read_dir(from) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(rel) = p.strip_prefix(root) else { continue };
        let rel = rel.to_string_lossy().replace('\\', "/");
        if excluded(&rel, ex) {
            continue;
        }
        match e.file_type() {
            Ok(t) if t.is_dir() => walk(root, &p, ex, out),
            Ok(t) if t.is_file() => out.push(rel),
            _ => {}
        }
    }
}

/// Lists all non-excluded relative file paths for `scope`, sorted.
fn collect_files(root: &Path, scope: Scope, ex: &Excludes) -> anyhow::Result<Vec<String>> {
    let mut files = Vec::new();
    match scope {
        Scope::Full => walk(root, root, ex, &mut files),
        Scope::Worlds => {
            let ws = worlds(root);
            if ws.is_empty() {
                bail!("This server has no world yet.");
            }
            for w in ws {
                walk(root, &root.join(w), ex, &mut files);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// Free space on the drive holding `path`, or 0 if unknown.
fn disk_free_for(path: &Path) -> u64 {
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let abs = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    disks
        .list()
        .iter()
        .filter(|d| abs.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map_or(0, |d| d.available_space())
}

/// Removes a temporary directory when dropped.
struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Removes stale staging dirs left over by an earlier crashed process.
fn clean_stale_staging(root: &Path, prefix: &str) {
    let Ok(rd) = fs::read_dir(dir(root)) else { return };
    let my_tag = format!("{prefix}{}-", std::process::id());
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with(prefix) && !name.starts_with(&my_tag) {
            let _ = fs::remove_dir_all(e.path());
        }
    }
}

/// Waits until the console shows any of `needles` in a line after `seen`.
fn wait_for_any(server: &LocalServer, seen: u64, needles: &[&str], timeout: Duration) -> bool {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        let (lines, _) = server.console_since(seen);
        if lines.iter().any(|l| needles.iter().any(|n| l.contains(n))) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    false
}

/// Pauses saving while alive; turns it back on when dropped.
struct SavePause<'a>(Option<&'a LocalServer>);

impl Drop for SavePause<'_> {
    fn drop(&mut self) {
        if let Some(s) = self.0 {
            let _ = s.command("save-on");
        }
    }
}

fn worker_count() -> usize {
    std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(2, 8))
}

/// Restore and verify run with more parallelism (the server is stopped during
/// restore, so we don't need to hold back half the CPU for Minecraft).
fn restore_worker_count() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get().clamp(2, 16))
}

/// Returns true if any non-excluded file for `scope` was added, removed, or
/// modified `(size, mtime)` since the newest healthy snapshot of that scope.
/// Used to skip idle scheduled backups without churning keep slots.
pub fn has_changes(root: &Path, scope: Scope) -> bool {
    let st = store(root);
    let Some(last) = list(root).into_iter().find(|b| !b.is_zip() && b.scope == scope && b.is_healthy()) else {
        return true;
    };
    let Ok(m) = st.manifest(&last.name) else { return true };
    let ex = excludes(root);
    let Ok(files) = collect_files(root, scope, &ex) else { return true };
    if files.len() != m.files.len() {
        return true;
    }
    let prev: HashMap<&str, (u64, u128)> = m.files.iter().map(|f| (f.path.as_str(), (f.size, f.mtime))).collect();
    for rel in &files {
        let Some(&(psize, pmtime)) = prev.get(rel.as_str()) else { return true };
        if pmtime == 0 {
            return true;
        }
        let Ok(meta) = fs::metadata(root.join(rel)) else { return true };
        if meta.len() != psize || chunkstore::mtime_of(&meta) != pmtime {
            return true;
        }
    }
    false
}

/// Formats a short human duration for in-game backup chat notices.
fn fmt_dur(d: Duration) -> String {
    let s = d.as_secs();
    if s < 60 {
        format!("{s}s")
    } else {
        format!("{}m {}s", s / 60, s % 60)
    }
}

/// Builds a `tellraw @a` command with a gold `[Hopper] ` prefix and colored
/// text segments. Works natively on vanilla, Forge, NeoForge, Fabric & Paper.
fn tellraw_cmd(parts: &[(&str, &str)]) -> String {
    let mut arr = Vec::with_capacity(parts.len() + 1);
    arr.push(serde_json::json!({ "text": "[Hopper] ", "color": "gold" }));
    for &(text, color) in parts {
        arr.push(serde_json::json!({ "text": text, "color": color }));
    }
    format!("tellraw @a {}", serde_json::Value::Array(arr))
}

/// Sends throttled, styled backup status messages to in-game server chat.
struct BackupChat<'a> {
    server: Option<&'a LocalServer>,
    started: Instant,
    last_update: Instant,
    finished: bool,
}

impl<'a> BackupChat<'a> {
    fn start(server: Option<&'a LocalServer>) -> Self {
        let now = Instant::now();
        let chat = Self { server, started: now, last_update: now, finished: false };
        chat.send(&[("Starting backup...", "gray")]);
        chat
    }

    fn send(&self, parts: &[(&str, &str)]) {
        if let Some(s) = self.server {
            let _ = s.command(&tellraw_cmd(parts));
        }
    }

    fn progress(&mut self, done: usize, total: usize) {
        if self.server.is_none() || total == 0 || done >= total {
            return;
        }
        if self.last_update.elapsed() < Duration::from_secs(10) {
            return;
        }
        self.last_update = Instant::now();
        let pct = (done * 100 / total).min(99);
        let pct_s = format!("{pct}%");
        let files_s = format!(" ({done}/{total} files)");
        self.send(&[("Backup: ", "gray"), (&pct_s, "white"), (&files_s, "dark_gray")]);
    }

    fn finish(&mut self, added: u64, warnings: &[String]) {
        self.finished = true;
        let dur = fmt_dur(self.started.elapsed());
        if warnings.is_empty() {
            let detail = if added > 0 {
                format!("({dur} · {} added)", crate::instance_ops::human_bytes(added))
            } else {
                format!("({dur} · no changes)")
            };
            self.send(&[("Backup complete ", "green"), (&detail, "gray")]);
        } else {
            let detail = format!("({dur} — check Hopper panel)");
            self.send(&[("Backup finished with warnings ", "yellow"), (&detail, "gray")]);
        }
    }
}

impl Drop for BackupChat<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.send(&[("Backup failed", "red")]);
        }
    }
}

/// Makes a backup. `server` is the running server, when it runs: its world
/// is flushed to disk and saving paused while the backup is made (using fast
/// delta staging when changed bytes are modest so `save-on` resumes quickly).
pub fn make(root: &Path, scope: Scope, kind: Kind, note: &str, server: Option<&LocalServer>, job: &Job) -> anyhow::Result<Backup> {
    clean_stale_staging(root, STAGE_PREFIX);
    let mut warnings: Vec<String> = Vec::new();
    let running = server.filter(|s| s.state().is_alive());
    let mut chat = BackupChat::start(running);
    let mut pause = match running {
        Some(s) => {
            job.detail("Saving the world");
            let seen = s.console_since(0).1;
            if let Err(e) = s.command("save-off") {
                warnings.push(format!("Couldn't pause world saving before the backup: {e:#}"));
                SavePause(None)
            } else {
                let pause = SavePause(Some(s));
                if let Err(e) = s.command("save-all flush") {
                    warnings.push(format!("Couldn't flush the world before the backup: {e:#}"));
                } else if !wait_for_any(s, seen, &["Saved the game", "All dimensions are saved"], Duration::from_secs(120)) {
                    log::warn!("{}: no \"Saved the game\" within 2 minutes; backing up anyway", root.display());
                    warnings.push("The server didn't finish saving within 2 minutes; the backup may be inconsistent.".into());
                }
                pause
            }
        }
        None => SavePause(None),
    };

    job.detail("Listing files");
    let ex = excludes(root);
    let files = collect_files(root, scope, &ex)?;

    // Named in the PC's local time, as people read it (the listing's dates
    // come from the files themselves).
    let stamp = chrono_like(super::schedule::LocalTime::now().0.max(0) as u64);
    let base = format!(
        "{stamp}-{}-{}",
        match kind {
            Kind::Manual => "manual",
            Kind::Scheduled => "scheduled",
            Kind::Safety => "safety",
        },
        match scope {
            Scope::Full => "full",
            Scope::Worlds => "worlds",
        }
    );
    let st = store(root);
    let lock = st.lock();
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut name = format!("{base}{}", chunkstore::EXT);
    let mut n = 2;
    while st.has_manifest(&name) || dir(root).join(&name).exists() {
        name = format!("{base}-{n}{}", chunkstore::EXT);
        n += 1;
    }

    let existing_list = list(root);
    // Baseline healthy snapshot of the same scope for post-backup health checks.
    let prev_healthy = existing_list.iter().find(|b| !b.is_zip() && b.scope == scope && b.is_healthy()).cloned();

    // The newest snapshots: files unchanged since are reused without reading them.
    let mut prev: HashMap<String, FileRef> = HashMap::new();
    for b in existing_list.iter().filter(|b| !b.is_zip()).take(4) {
        if let Ok(m) = st.manifest(&b.name) {
            for f in m.files {
                prev.entry(f.path.clone()).or_insert(f);
            }
        }
    }

    let existing_hashes = st.known_hashes();

    // Two-phase delta staging when the server is running: copy only changed
    // files into a sibling staging folder so `save-on` runs almost immediately.
    let mut stage_guard: Option<TempDirGuard> = None;
    let mut staged_paths: HashMap<String, (PathBuf, u64, u128)> = HashMap::new();
    if pause.0.is_some() {
        let mut changed_list: Vec<(String, u64, u128)> = Vec::new();
        let mut changed_bytes = 0u64;
        for rel in &files {
            let p = root.join(rel);
            let Ok(meta) = fs::metadata(&p) else { continue };
            let (sz, mt) = (meta.len(), chunkstore::mtime_of(&meta));
            let reused = prev.get(rel).is_some_and(|pf| {
                pf.size == sz
                    && pf.mtime == mt
                    && mt != 0
                    && pf.chunks.iter().all(|h| chunkstore::parse_hash(h).is_some_and(|hb| existing_hashes.contains(&hb)))
            });
            if !reused {
                changed_bytes = changed_bytes.saturating_add(sz);
                changed_list.push((rel.clone(), sz, mt));
            }
        }
        if changed_bytes == 0 {
            // Nothing changed: resume world saving immediately!
            drop(pause);
            pause = SavePause(None);
        } else {
            let free = disk_free_for(root);
            if changed_bytes <= DELTA_STAGE_CAP && (free == 0 || changed_bytes.saturating_mul(2) < free) {
                let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
                let sdir = dir(root).join(format!("{STAGE_PREFIX}{}-{seq}", std::process::id()));
                let mut ok = fs::create_dir_all(&sdir).is_ok();
                if ok {
                    job.detail(format!("Staging {} changed files", changed_list.len()));
                    for (rel, sz, mt) in &changed_list {
                        if job.check_cancelled().is_err() {
                            ok = false;
                            break;
                        }
                        let dst = sdir.join(rel);
                        if let Some(par) = dst.parent()
                            && fs::create_dir_all(par).is_err()
                        {
                            ok = false;
                            break;
                        }
                        match fs::copy(root.join(rel), &dst) {
                            Ok(_) => {
                                staged_paths.insert(rel.clone(), (dst, *sz, *mt));
                            }
                            Err(e) => {
                                log::warn!("backup staging: skipped {rel}: {e:#}");
                                // Leave unstaged so worker tries directly or records read error.
                            }
                        }
                    }
                }
                if ok {
                    stage_guard = Some(TempDirGuard(sdir));
                    // Changed files are safely captured: resume saving now!
                    drop(pause);
                    pause = SavePause(None);
                } else {
                    staged_paths.clear();
                    let _ = fs::remove_dir_all(&sdir);
                    job.check_cancelled()?;
                }
            }
        }
    }

    // Parallel chunking & compression across bounded worker threads, feeding
    // a single sequential PackWriter on this thread.
    let total = files.len();
    let workers = worker_count().min(total.max(1));
    let next_idx = AtomicUsize::new(0);
    let mut slots: Vec<Option<FileRef>> = vec![None; total];
    let (mut size, mut added) = (0u64, 0u64);
    let mut skipped_errors = 0usize;
    let mut pw = st.pack_writer_with(existing_hashes.clone());

    let run_res: anyhow::Result<()> = std::thread::scope(|scope_guard| {
        let (tx, rx) = mpsc::sync_channel::<(usize, anyhow::Result<PreparedFile>)>(workers * 4);
        for _ in 0..workers {
            let tx = tx.clone();
            let files = &files;
            let prev = &prev;
            let existing = &existing_hashes;
            let staged = &staged_paths;
            let next_idx = &next_idx;
            scope_guard.spawn(move || {
                loop {
                    if job.is_cancelled() {
                        return;
                    }
                    let i = next_idx.fetch_add(1, Ordering::Relaxed);
                    if i >= files.len() {
                        return;
                    }
                    let rel = &files[i];
                    let res = if let Some((staged_path, orig_sz, orig_mt)) = staged.get(rel) {
                        chunkstore::compress_file(rel, staged_path, None, existing, !stored(rel), is_mca(rel)).map(|mut prep| {
                            // Keep the real server file's mtime if size matches so the next backup skips it.
                            if prep.file.size == *orig_sz {
                                prep.file.mtime = *orig_mt;
                            }
                            prep
                        })
                    } else {
                        chunkstore::compress_file(rel, &root.join(rel), prev.get(rel), existing, !stored(rel), is_mca(rel))
                    };
                    if tx.send((i, res)).is_err() {
                        return;
                    }
                }
            });
        }
        drop(tx);

        let mut done = 0usize;
        for (i, res) in rx {
            job.check_cancelled()?;
            done += 1;
            job.counted(done, total, crate::jobs::Unit::Files);
            if done % 50 == 0 || done == total {
                job.detail(format!("Backing up ({done}/{total} files)"));
                chat.progress(done, total);
            }
            match res {
                Ok(prep) => {
                    for (_, hb, body) in prep.new_chunks {
                        added += pw.put_encoded_bytes(hb, &body)?;
                    }
                    size += prep.file.size;
                    slots[i] = Some(prep.file);
                }
                Err(e) => {
                    skipped_errors += 1;
                    log::warn!("backup: skipped {}: {e:#}", files[i]);
                }
            }
        }
        Ok(())
    });

    drop(stage_guard);
    drop(pause);
    run_res?;
    pw.finish()?;

    let out: Vec<FileRef> = slots.into_iter().flatten().collect();

    // ---- Pre-commit health checks --------------------------------------------------
    if skipped_errors > 0 {
        warnings.push(format!("{skipped_errors} file{} couldn't be read during the backup.", if skipped_errors == 1 { "" } else { "s" }));
    }

    // Validate level.dat for every world folder on disk that should be in this backup.
    for w in worlds(root) {
        let rel = format!("{w}/level.dat");
        match out.iter().find(|f| f.path == rel) {
            None => warnings.push(format!("{rel} is missing from the backup.")),
            Some(fref) => match st.read_file_bytes(fref) {
                Ok(bytes) => {
                    if let Err(why) = super::worlds::validate_level_dat_bytes(&bytes) {
                        warnings.push(format!("{rel} looks damaged ({why})."));
                    }
                }
                Err(e) => warnings.push(format!("Couldn't verify {rel}: {e:#}")),
            },
        }
    }

    // Detect sharp drops vs the last healthy snapshot of the same scope.
    if let Some(prev_b) = prev_healthy {
        if prev_b.files >= 10 && out.len() * 4 < prev_b.files * 3 {
            warnings.push(format!("File count dropped sharply ({} vs {} in the last healthy backup).", out.len(), prev_b.files));
        }
        if prev_b.size >= (1 << 20) && size.saturating_mul(4) < prev_b.size.saturating_mul(3) {
            warnings.push(format!(
                "Backup size dropped sharply ({} vs {} in the last healthy backup).",
                crate::instance_ops::human_bytes(size),
                crate::instance_ops::human_bytes(prev_b.size)
            ));
        }
    }

    let m = Manifest {
        v: 2,
        name: name.clone(),
        at: now(),
        scope,
        kind,
        note: note.to_string(),
        size,
        added,
        seq: super::files::next_seq(),
        pinned: false,
        warnings: warnings.clone(),
        restore_added: Vec::new(),
        files: out,
    };
    st.save_manifest(&m)?;
    let b = Backup {
        name,
        at: m.at,
        size,
        files: m.files.len(),
        scope,
        kind,
        note: note.to_string(),
        added,
        seq: m.seq,
        pinned: false,
        warnings,
    };
    edit_meta(root, |meta| meta.push(b.clone()))?;
    chat.finish(added, &b.warnings);
    Ok(b)
}

/// "2026-10-23_14-05-09" (UTC), for file names.
fn chrono_like(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}_{:02}-{:02}-{:02}", rem / 3600, (rem % 3600) / 60, rem % 60)
}

/// Pins or unpins a backup. Pinned backups are never pruned and cannot be
/// deleted until unpinned.
pub fn set_pinned(root: &Path, name: &str, pinned: bool) -> anyhow::Result<Backup> {
    check(name)?;
    let Some(mut target) = list(root).into_iter().find(|b| b.name == name) else {
        bail!("That backup is gone.");
    };
    if name.ends_with(chunkstore::EXT) {
        let st = store(root);
        let lock = st.lock();
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut m = st.manifest(name)?;
        m.pinned = pinned;
        st.save_manifest(&m)?;
    }
    target.pinned = pinned;
    edit_meta(root, |meta| {
        if let Some(x) = meta.iter_mut().find(|x| x.name == name) {
            x.pinned = pinned;
        } else {
            meta.push(target.clone());
        }
    })?;
    Ok(target)
}

/// Deletes a backup by hand: it moves to the server's trash (Files ›
/// Trash) for 30 days, like other deletes, and can be put back from there.
/// Its chunks stay while it waits. Pinned backups must be unpinned first.
/// Thinning by the keep rules ([`prune`]) deletes for good instead.
pub fn delete(root: &Path, name: &str) -> anyhow::Result<()> {
    check(name)?;
    if list(root).iter().any(|b| b.name == name && b.pinned) {
        bail!("Unpin this backup before deleting it.");
    }
    let file = if name.ends_with(chunkstore::EXT) { store(root).manifest_path(name) } else { dir(root).join(name) };
    if file.is_file() {
        super::files::trash(root, &super::files::rel_of(root, &file))?;
    }
    edit_meta(root, |meta| meta.retain(|b| b.name != name))
}

/// Chunks of snapshots waiting in the server's trash: kept by clean-ups.
fn trashed_chunks(root: &Path) -> HashSet<String> {
    let prefix = format!("{DIR}/");
    super::files::trashed_under(root, &prefix)
        .into_iter()
        .filter(|(t, _)| t.path.ends_with(".zst") || t.path.ends_with(".json"))
        .filter_map(|(_, p)| fs::read(p).ok().and_then(|b| chunkstore::decode_manifest(&b).ok()))
        .flat_map(|m| m.files.into_iter().flat_map(|f| f.chunks))
        .collect()
}

/// Deletes the chunks no backup uses, here or in the server's trash.
pub fn gc(root: &Path) -> anyhow::Result<(usize, u64)> {
    store(root).gc_keeping(&trashed_chunks(root))
}

/// Deletes a backup's zip or manifest and its entry; chunks stay until the
/// next clean-up.
fn remove(root: &Path, name: &str) -> anyhow::Result<()> {
    check(name)?;
    if name.ends_with(chunkstore::EXT) {
        store(root).remove_manifest(name);
    } else {
        let _ = fs::remove_file(dir(root).join(name));
    }
    edit_meta(root, |meta| meta.retain(|b| b.name != name))
}

/// Which scheduled backups stay: the newest `last`, plus the newest one of
/// each of the last `daily_days` days and of the last `weekly_weeks` weeks.
/// Manual, safety, and pinned backups are never thinned.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Keep {
    pub last: u32,
    pub daily_days: u32,
    pub weekly_weeks: u32,
}

impl Default for Keep {
    fn default() -> Self {
        Keep { last: 12, daily_days: 7, weekly_weeks: 4 }
    }
}

const KEEP: &str = "keep.json";

/// The server's keep rules. `last` is the schedule's "backups kept", so
/// Hopper desktop's schedule form and the panel agree; the daily and weekly
/// counts live beside the backups.
pub fn keep_rules(root: &Path) -> Keep {
    let mut k: Keep = fs::read(dir(root).join(KEEP)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    k.last = super::schedule::Schedule::load(root).backup_keep.max(1);
    k
}

/// Saves the keep rules (and the schedule's "backups kept").
pub fn set_keep(root: &Path, k: Keep) -> anyhow::Result<Keep> {
    let k = Keep { last: k.last.clamp(1, 500), daily_days: k.daily_days.min(366), weekly_weeks: k.weekly_weeks.min(520) };
    let mut s = super::schedule::Schedule::load(root);
    if s.backup_keep != k.last {
        s.backup_keep = k.last;
        s.save(root)?;
    }
    chunkstore::write_durable(&dir(root).join(KEEP), &serde_json::to_vec_pretty(&k)?)?;
    Ok(k)
}

/// The scheduled backups (newest first, as `(name, at)`) that `keep` lets
/// go. `offset` is the PC's UTC offset in seconds, so days are local days.
pub fn thin(scheduled: &[(String, u64)], keep: Keep, now: u64, offset: i64) -> Vec<String> {
    let day = |t: u64| (t as i64 + offset).div_euclid(86_400);
    // Weeks start on Monday (1970-01-01 was a Thursday).
    let week = |t: u64| (day(t) + 3).div_euclid(7);
    let mut kept = vec![false; scheduled.len()];
    for k in kept.iter_mut().take(keep.last.max(1) as usize) {
        *k = true;
    }
    let mut days = HashSet::new();
    let mut weeks = HashSet::new();
    for (i, (_, at)) in scheduled.iter().enumerate() {
        let d = day(*at);
        if day(now) - d < keep.daily_days as i64 && days.insert(d) {
            kept[i] = true;
        }
        let w = week(*at);
        if week(now) - w < keep.weekly_weeks as i64 && weeks.insert(w) {
            kept[i] = true;
        }
    }
    scheduled.iter().zip(kept).filter(|(_, k)| !k).map(|((n, _), _)| n.clone()).collect()
}

/// Thins the scheduled backups by the server's keep rules, with `keep` as
/// the newest-N count; returns how many went.
///
/// Safety gate: refuses to prune if the newest backup finished with health
/// warnings, never prunes pinned backups, and never deletes the last healthy
/// backup.
pub fn prune(root: &Path, keep: usize) -> anyhow::Result<usize> {
    let all = list(root);
    if let Some(newest) = all.first()
        && !newest.is_healthy()
    {
        log::warn!("{}: refusing to prune older backups because newest backup {} has health warnings", root.display(), newest.name);
        return Ok(0);
    }
    let mut rules = keep_rules(root);
    rules.last = keep.max(1) as u32;
    let scheduled: Vec<(String, u64)> = all
        .iter()
        .filter(|b| b.kind == Kind::Scheduled && !b.pinned)
        .map(|b| (b.name.clone(), b.at))
        .collect();
    let offset = super::schedule::LocalTime::now().0 - now() as i64;
    let mut gone = thin(&scheduled, rules, now(), offset);
    if gone.is_empty() {
        return Ok(0);
    }

    // Never prune away the last healthy backup.
    let healthy_names: HashSet<&str> = all.iter().filter(|b| b.is_healthy()).map(|b| b.name.as_str()).collect();
    if !healthy_names.is_empty() {
        let remaining_healthy = healthy_names.iter().filter(|n| !gone.iter().any(|g| g == *n)).count();
        if remaining_healthy == 0 {
            // Keep the newest healthy backup that was about to be pruned.
            if let Some(save_one) = all.iter().find(|b| b.is_healthy() && gone.contains(&b.name)).map(|b| b.name.clone()) {
                gone.retain(|n| n != &save_one);
            }
        }
    }

    let mut snaps = false;
    for n in &gone {
        snaps |= n.ends_with(chunkstore::EXT);
        remove(root, n)?;
    }
    if snaps {
        gc(root)?;
    }
    Ok(gone.len())
}

pub fn check(name: &str) -> anyhow::Result<()> {
    if name.is_empty()
        || name.contains(['/', '\\', ':'])
        || name.contains("..")
        || !(name.ends_with(".zip") || name.ends_with(chunkstore::EXT))
    {
        bail!("That isn't one of this server's backups.");
    }
    Ok(())
}

/// The paths inside a backup.
pub fn entries(root: &Path, name: &str) -> anyhow::Result<Vec<(String, u64)>> {
    check(name)?;
    if name.ends_with(chunkstore::EXT) {
        return Ok(store(root).manifest(name)?.files.into_iter().map(|f| (f.path, f.size)).collect());
    }
    let mut z = zip::ZipArchive::new(fs::File::open(dir(root).join(name)).context("That backup is gone.")?)?;
    let mut out = Vec::with_capacity(z.len());
    for i in 0..z.len() {
        let e = z.by_index_raw(i)?;
        if !e.is_dir() {
            out.push((e.name().to_string(), e.size()));
        }
    }
    Ok(out)
}

/// Verifies a backup's integrity: every chunk's SHA-256, Anvil tile framing,
/// and `level.dat` gzip+NBT validity (or zip CRC32 for legacy zips).
pub fn verify(root: &Path, name: &str, job: &Job) -> anyhow::Result<VerifyReport> {
    check(name)?;
    if name.ends_with(".zip") {
        job.detail("Checking zip integrity");
        let mut z = zip::ZipArchive::new(fs::File::open(dir(root).join(name)).context("That backup is gone.")?)?;
        let total = z.len();
        let mut corrupt = Vec::new();
        let mut files = 0usize;
        let mut buf = vec![0u8; 64 << 10];
        for i in 0..total {
            job.check_cancelled()?;
            job.counted(i + 1, total, crate::jobs::Unit::Files);
            let mut e = z.by_index(i)?;
            if e.is_dir() {
                continue;
            }
            files += 1;
            let ename = e.name().to_string();
            let r = (|| -> std::io::Result<()> {
                loop {
                    let n = std::io::Read::read(&mut e, &mut buf)?;
                    if n == 0 {
                        return Ok(());
                    }
                }
            })();
            if r.is_err() {
                corrupt.push(ename);
            }
        }
        return Ok(VerifyReport { ok: corrupt.is_empty(), files, chunks: 0, missing: Vec::new(), corrupt, warnings: Vec::new() });
    }

    let st = store(root);
    let m = st.manifest(name)?;
    let mut anvil_chunks: HashSet<String> = HashSet::new();
    let mut unique: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for f in &m.files {
        for h in &f.chunks {
            if f.codec == FileCodec::AnvilV1 {
                anvil_chunks.insert(h.clone());
            }
            if seen.insert(h.clone()) {
                unique.push(h.clone());
            }
        }
    }

    let idx = st.snapshot_index();
    unique.sort_by(|a, b| idx.sort_key(a).cmp(&idx.sort_key(b)));

    let total = unique.len();
    let workers = restore_worker_count().min(total.max(1));
    let next_idx = AtomicUsize::new(0);
    let mut missing = Vec::new();
    let mut corrupt = Vec::new();

    enum ChunkCheck {
        Ok,
        Missing(String),
        Corrupt(String),
    }

    std::thread::scope(|s| -> anyhow::Result<()> {
        let (tx, rx) = mpsc::sync_channel::<ChunkCheck>(workers * 8);
        for _ in 0..workers {
            let tx = tx.clone();
            let unique = &unique;
            let anvil_chunks = &anvil_chunks;
            let idx = idx.clone();
            let next_idx = &next_idx;
            s.spawn(move || {
                let mut reader = chunkstore::PackReader::new(idx.clone());
                loop {
                    if job.is_cancelled() {
                        return;
                    }
                    let i = next_idx.fetch_add(1, Ordering::Relaxed);
                    if i >= unique.len() {
                        return;
                    }
                    let h = &unique[i];
                    let res = if !idx.has_chunk(h) {
                        ChunkCheck::Missing(h.clone())
                    } else {
                        match reader.read_chunk_verified(h) {
                            Ok(data) => {
                                if anvil_chunks.contains(h) && anvil::validate_tile(&data).is_err() {
                                    ChunkCheck::Corrupt(h.clone())
                                } else {
                                    ChunkCheck::Ok
                                }
                            }
                            Err(_) => ChunkCheck::Corrupt(h.clone()),
                        }
                    };
                    if tx.send(res).is_err() {
                        return;
                    }
                }
            });
        }
        drop(tx);
        let mut done = 0usize;
        for c in rx {
            job.check_cancelled()?;
            done += 1;
            job.counted(done, total, crate::jobs::Unit::Files);
            if done % 100 == 0 || done == total {
                job.detail(format!("Verifying ({done}/{total} chunks)"));
            }
            match c {
                ChunkCheck::Ok => {}
                ChunkCheck::Missing(h) => missing.push(h),
                ChunkCheck::Corrupt(h) => corrupt.push(h),
            }
        }
        Ok(())
    })?;

    let mut warnings = m.warnings.clone();
    if missing.is_empty() && corrupt.is_empty() {
        for f in m.files.iter().filter(|f| f.path.ends_with("/level.dat") || f.path == "level.dat") {
            if let Ok(bytes) = st.read_file_bytes(f)
                && let Err(why) = super::worlds::validate_level_dat_bytes(&bytes)
            {
                let msg = format!("{} looks damaged ({why}).", f.path);
                if !warnings.contains(&msg) {
                    warnings.push(msg);
                }
            }
        }
    }

    missing.sort();
    corrupt.sort();
    Ok(VerifyReport {
        ok: missing.is_empty() && corrupt.is_empty(),
        files: m.files.len(),
        chunks: total,
        missing,
        corrupt,
        warnings,
    })
}

fn wanted(only: &[String], n: &str) -> bool {
    only.is_empty() || only.iter().any(|o| n == o || (o.ends_with('/') && n.starts_with(o.as_str())))
}

/// Allocates a unique `replaced/<stamp>` folder for displaced worlds.
fn next_replaced_dir(root: &Path) -> PathBuf {
    let stamp = chrono_like(now());
    let mut aside = dir(root).join(REPLACED).join(&stamp);
    let mut n = 2;
    while aside.exists() {
        aside = dir(root).join(REPLACED).join(format!("{stamp}-{n}"));
        n += 1;
    }
    aside
}

/// Moves the current worlds that `names` (a backup's paths) hold aside.
fn move_worlds_aside(root: &Path, names: &[String]) -> anyhow::Result<()> {
    let aside = next_replaced_dir(root);
    for w in worlds(root) {
        if names.iter().any(|n| n.starts_with(&format!("{w}/"))) {
            fs::create_dir_all(&aside)?;
            fs::rename(root.join(&w), aside.join(&w)).with_context(|| format!("moving the current {w} aside"))?;
        }
    }
    Ok(())
}

/// Moves one staged file into `dest` atomically on the same drive.
fn move_file_in(src: &Path, dest: &Path) -> anyhow::Result<()> {
    if let Some(p) = dest.parent() {
        fs::create_dir_all(p)?;
    }
    if fs::rename(src, dest).is_ok() {
        return Ok(());
    }
    // On Windows `rename` can fail if destination is read-only or exists with
    // different attributes; remove destination and retry rename.
    if dest.exists() {
        let _ = fs::remove_file(dest);
        if fs::rename(src, dest).is_ok() {
            return Ok(());
        }
    }
    fs::copy(src, dest)?;
    let _ = fs::remove_file(src);
    Ok(())
}

/// How many of `names` (a backup's files) `only` picks: exact paths, or
/// folders ending in `/`.
pub fn matching(names: &[String], only: &[String]) -> usize {
    names.iter().filter(|n| only.iter().any(|o| *n == o || (o.ends_with('/') && n.starts_with(o.as_str())))).count()
}

/// A restore as the panel API runs it (Hopper Server, and desktop's servers
/// on this PC): picked files must be in the backup; with `backup_first`, a
/// "Before restoring" backup is made and finished before any file is
/// touched; `alive` says whether the server was started meanwhile (then
/// nothing is restored). Answers the files put back and the safety backup.
pub fn restore_checked(root: &Path, name: &str, paths: &[String], backup_first: bool, alive: &dyn Fn() -> bool, job: &Job) -> anyhow::Result<serde_json::Value> {
    let old = list(root).into_iter().find(|x| x.name == name).ok_or_else(|| anyhow::anyhow!("That backup is gone."))?;
    let names: Vec<String> = entries(root, name)?.into_iter().map(|(p, _)| p).collect();
    // Picked files that aren't in it: say so before backing anything up.
    if !paths.is_empty() && matching(&names, paths) == 0 {
        bail!("None of the picked files are in that backup.");
    }
    // What the restore will add, looked at before anything is touched: the
    // "Before restoring" copy can't hold files that aren't there yet.
    let fresh = if backup_first { new_files(root, &names, paths) } else { Vec::new() };
    // A "Before restoring" backup only when the person ticked "Back up
    // first". It must be complete before any file is touched: an error
    // stops here.
    let safety = if backup_first {
        let label = restore_label(&old);
        job.detail("Backing up first, so this can be undone");
        let scope = if paths.is_empty() { old.scope } else { Scope::Full };
        let s = make(root, scope, Kind::Manual, &format!("Before restoring {label}"), None, job)?;
        // Started while that ran: writing under a running server corrupts
        // its world, so stop with nothing changed.
        if alive() {
            bail!("The server was started while it was being backed up, so nothing was restored. Stop it and restore again.");
        }
        Some(s)
    } else {
        None
    };
    let result = restore(root, name, paths, job);
    // Written down even after a failed restore: it may have added some.
    if let Some(s) = &safety
        && let Err(err) = record_added(root, &s.name, &fresh)
    {
        log::warn!("backup: couldn't note the files restoring {name} added: {err:#}");
    }
    let n = result.map_err(|err| match &safety {
        Some(s) => anyhow::anyhow!("{err:#}. If some files were already put back, restore \"{}\" to undo it.", s.note),
        None => err,
    })?;
    // Undoing an earlier restore: what it added goes to the trash.
    let undone = if paths.is_empty() { retire_added(root, name) } else { Retired::default() };
    Ok(serde_json::json!({
        "files": n,
        "safety": safety.as_ref().map(|s| &s.name),
        "safety_note": safety.as_ref().map(|s| &s.note),
        "trashed": undone.trashed.len(),
        "kept": undone.kept.len(),
    }))
}

/// What a "Before restoring" copy calls the backup it was made for: its
/// note, or its date. Never another "Before restoring" note, or undoing
/// an undo would quote the label of the one before.
fn restore_label(old: &Backup) -> String {
    let note = old.note.trim();
    if note.is_empty() {
        format!("the {} backup", crate::time::date(old.at as i64))
    } else if note.starts_with("Before restoring") {
        format!("the {} safety copy", crate::time::date(old.at as i64))
    } else {
        format!("\"{note}\"")
    }
}

/// A path that stays inside the server folder.
fn safe_rel(p: &str) -> bool {
    let rel = Path::new(p);
    !rel.is_absolute() && rel.components().all(|c| matches!(c, std::path::Component::Normal(_)))
}

/// The files of a backup (`names`) that restoring `only` would put on the
/// server where nothing is now. Not the ones inside worlds a whole restore
/// swaps: those leave with the world, which is moved aside.
fn new_files(root: &Path, names: &[String], only: &[String]) -> Vec<String> {
    let swapped: Vec<String> = if only.is_empty() { worlds(root).into_iter().map(|w| format!("{w}/")).collect() } else { Vec::new() };
    names
        .iter()
        .filter(|n| wanted(only, n) && !skipped(n) && safe_rel(n) && !swapped.iter().any(|w| n.starts_with(w.as_str())))
        .filter(|n| fs::symlink_metadata(root.join(n)).is_err())
        .cloned()
        .collect()
}

/// Notes on the "Before restoring" copy which of `fresh` the restore put
/// there (size and time as left), so undoing it can tell them from files
/// changed since.
fn record_added(root: &Path, safety: &str, fresh: &[String]) -> anyhow::Result<()> {
    let added: Vec<chunkstore::AddedFile> = fresh
        .iter()
        .filter_map(|p| {
            let m = fs::metadata(root.join(p)).ok().filter(|m| m.is_file())?;
            Some(chunkstore::AddedFile { path: p.clone(), size: m.len(), mtime: chunkstore::mtime_of(&m) })
        })
        .collect();
    if added.is_empty() {
        return Ok(());
    }
    let st = store(root);
    let lock = st.lock();
    let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut m = st.manifest(safety)?;
    m.restore_added = added;
    st.save_manifest(&m)
}

/// The files a backup's restore added, as they are now: `(untouched since,
/// changed since)`. Ones that are gone are neither.
fn added_since(root: &Path, m: &Manifest) -> (Vec<String>, Vec<String>) {
    let held: HashSet<&str> = m.files.iter().map(|f| f.path.as_str()).collect();
    let (mut same, mut newer) = (Vec::new(), Vec::new());
    for a in &m.restore_added {
        if !safe_rel(&a.path) || held.contains(a.path.as_str()) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(root.join(&a.path)) else { continue };
        if meta.is_file() && meta.len() == a.size && chunkstore::mtime_of(&meta) == a.mtime {
            same.push(a.path.clone());
        } else {
            newer.push(a.path.clone());
        }
    }
    same.sort();
    newer.sort();
    (same, newer)
}

/// What undoing a restore did with the files it had added.
#[derive(Default)]
struct Retired {
    /// Moved to the server's trash (Files › Trash), where they can be put back.
    trashed: Vec<String>,
    /// Left where they are: changed since, or the trash refused them.
    kept: Vec<String>,
}

/// After restoring a "Before restoring" copy whole: the files the restore it
/// undoes had added go to the trash if nothing has changed them since. Newer
/// or changed files stay.
fn retire_added(root: &Path, name: &str) -> Retired {
    let mut out = Retired::default();
    let Ok(m) = store(root).manifest(name) else { return out };
    let (same, newer) = added_since(root, &m);
    out.kept = newer;
    for p in same {
        match super::files::trash(root, &p) {
            Ok(_) => out.trashed.push(p),
            Err(err) => {
                log::warn!("backup: couldn't move {p} to the trash: {err:#}");
                out.kept.push(p);
            }
        }
    }
    out
}

/// What changed on the server since a backup, as the panel's "Since then".
#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Changes {
    /// In the backup and now, but different: a restore puts the old copy back.
    pub changed: Vec<String>,
    /// In the backup, gone now: a restore puts them back.
    pub removed: Vec<String>,
    /// New in a world the backup holds: a whole restore moves them aside
    /// with the world.
    pub added: Vec<String>,
    /// Files the restore this "Before restoring" copy was made for added, not
    /// touched since: restoring this copy moves them to the trash.
    pub to_trash: Vec<String>,
    /// Those the restore added that have changed since: they stay.
    pub kept: Vec<String>,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.removed.is_empty() && self.added.is_empty() && self.to_trash.is_empty()
    }
}

/// One file as it is now: size, and whether it holds what the backup has
/// (None: not known without reading it).
type Now = (u64, Option<bool>);

/// Sorts the backup's files (path, size) against `now` (the same paths as
/// they are on the server) and `extra` (files now in the backup's worlds).
fn diff(then: &[(String, u64)], now: &HashMap<String, Now>, extra: &[String]) -> Changes {
    let mut c = Changes::default();
    let known: HashSet<&str> = then.iter().map(|(p, _)| p.as_str()).collect();
    for (p, size) in then {
        match now.get(p) {
            None => c.removed.push(p.clone()),
            Some((s, same)) if *same == Some(false) || (*same != Some(true) && s != size) => c.changed.push(p.clone()),
            Some(_) => {}
        }
    }
    c.added = extra.iter().filter(|p| !known.contains(p.as_str()) && !p.ends_with("session.lock")).cloned().collect();
    for l in [&mut c.changed, &mut c.removed, &mut c.added] {
        l.sort();
    }
    c
}

/// Every file under `dir`, as paths from `root` with `/`.
fn files_under(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        match e.file_type() {
            Ok(t) if t.is_dir() => files_under(root, &p, out),
            Ok(t) if t.is_file() => {
                if let Ok(rel) = p.strip_prefix(root) {
                    out.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
            _ => {}
        }
    }
}

/// What a whole restore of a backup would change, against the server now.
pub fn changes(root: &Path, name: &str) -> anyhow::Result<Changes> {
    check(name)?;
    let snap = name.ends_with(chunkstore::EXT);
    let st = store(root);
    // Snapshots know each file's time and chunks; old zips only sizes.
    let (files, manifest): (Vec<FileRef>, Option<Manifest>) = if snap {
        let m = st.manifest(name)?;
        (m.files.clone(), Some(m))
    } else {
        let f = entries(root, name)?
            .into_iter()
            .map(|(path, size)| FileRef { path, size, mtime: 0, codec: FileCodec::Raw, chunks: Vec::new() })
            .collect();
        (f, None)
    };
    let mut now = HashMap::new();
    for f in &files {
        let p = root.join(&f.path);
        let Ok(m) = fs::metadata(&p) else { continue };
        if !m.is_file() {
            continue;
        }
        let mtime = chunkstore::mtime_of(&m);
        // Same size and time: unchanged (what the next backup trusts too).
        // For Anvil `.mca` files, a restored copy can differ slightly in byte
        // size (re-zlibbed) while being 100% NBT-identical, so compare tiles.
        let same = if m.len() == f.size && f.mtime != 0 && f.mtime == mtime {
            Some(true)
        } else if snap && f.codec == FileCodec::AnvilV1 {
            Some(st.same_file_contents(f, &p).unwrap_or(false))
        } else if m.len() != f.size {
            Some(false)
        } else if snap {
            Some(st.same_file_contents(f, &p).unwrap_or(false))
        } else {
            None
        };
        now.insert(f.path.clone(), (m.len(), same));
    }
    // The worlds it holds: a whole restore swaps them, new files too.
    let mut extra = Vec::new();
    for w in super::worlds::list(root) {
        for folder in &w.folders {
            let pre = format!("{folder}/");
            if files.iter().any(|f| f.path.starts_with(&pre)) {
                files_under(root, &root.join(folder), &mut extra);
            }
        }
    }
    let then: Vec<(String, u64)> = files.into_iter().map(|f| (f.path, f.size)).collect();
    let mut c = diff(&then, &now, &extra);
    if let Some(m) = manifest {
        (c.to_trash, c.kept) = added_since(root, &m);
    }
    Ok(c)
}

/// Puts a backup back. `only` limits it to these paths (files, or folders
/// ending in `/`); empty restores everything in it. Worlds it contains are
/// replaced whole: the current ones are moved aside first. The server must
/// be stopped.
pub fn restore(root: &Path, name: &str, only: &[String], job: &Job) -> anyhow::Result<usize> {
    check(name)?;
    if name.ends_with(chunkstore::EXT) {
        return restore_snapshot(root, name, only, job);
    }
    let mut z = zip::ZipArchive::new(fs::File::open(dir(root).join(name)).context("That backup is gone.")?)?;
    // Whole worlds come back as they were: move the current ones aside.
    if only.is_empty() {
        let names: Vec<String> = (0..z.len()).filter_map(|i| z.by_index_raw(i).ok().map(|e| e.name().to_string())).collect();
        move_worlds_aside(root, &names)?;
    }
    let total = z.len();
    let mut n = 0;
    for i in 0..total {
        job.check_cancelled()?;
        let mut e = z.by_index(i)?;
        let Some(rel) = e.enclosed_name() else { continue };
        let rel_s = rel.to_string_lossy().replace('\\', "/");
        if e.is_dir() || !wanted(only, &rel_s) || skipped(&rel_s) {
            continue;
        }
        job.counted(i, total, crate::jobs::Unit::Files);
        if i % 50 == 0 {
            job.detail(format!("Restoring ({i}/{total} files)"));
        }
        let dest = root.join(&rel);
        if let Some(p) = dest.parent() {
            fs::create_dir_all(p)?;
        }
        let mut out = fs::File::create(&dest).with_context(|| format!("writing {rel_s}"))?;
        std::io::copy(&mut e, &mut out)?;
        n += 1;
    }
    if n == 0 {
        bail!("Nothing in that backup matched.");
    }
    Ok(n)
}

/// Stages a snapshot restore into a sibling folder on the same drive while
/// verifying every chunk's SHA-256, then atomically swaps worlds in (with
/// rollback on swap failure) so a crash or power cut mid-restore never leaves
/// a half-written world.
fn restore_snapshot(root: &Path, name: &str, only: &[String], job: &Job) -> anyhow::Result<usize> {
    clean_stale_staging(root, RESTORE_STAGE_PREFIX);
    let st = store(root);
    let m = st.manifest(name)?;
    let mut files: Vec<&FileRef> = m.files.iter().filter(|f| wanted(only, &f.path) && !skipped(&f.path) && safe_rel(&f.path)).collect();
    if files.is_empty() {
        bail!("Nothing in that backup matched.");
    }
    // Snapshot the pack index once for lock-free pre-check and per-worker reads.
    job.detail("Checking the backup");
    let idx = st.snapshot_index();
    for f in &files {
        if let Some(h) = f.chunks.iter().find(|h| !idx.has_chunk(h)) {
            bail!("This backup is damaged: part of {} ({h}) is missing.", f.path);
        }
    }

    // Stage into sibling folder inside `.hopper-server-backups/` (same filesystem).
    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let stage = dir(root).join(format!("{RESTORE_STAGE_PREFIX}{}-{seq}", std::process::id()));
    fs::create_dir_all(&stage)?;
    let _stage_guard = TempDirGuard(stage.clone());

    // Pre-create all unique parent directories once instead of 48k stat calls.
    let mut parent_dirs: HashSet<&Path> = HashSet::new();
    for f in &files {
        if let Some(p) = Path::new(&f.path).parent()
            && !p.as_os_str().is_empty()
        {
            parent_dirs.insert(p);
        }
    }
    for p in parent_dirs {
        fs::create_dir_all(stage.join(p))?;
    }

    // Sort files by first chunk's (pack_id, offset) for sequential packfile reads.
    files.sort_by(|a, b| {
        let ka = a.chunks.first().and_then(|h| idx.sort_key(h));
        let kb = b.chunks.first().and_then(|h| idx.sort_key(h));
        ka.cmp(&kb)
    });

    let total = files.len();
    let workers = restore_worker_count().min(total.max(1));
    let next_idx = AtomicUsize::new(0);
    let stage_res: anyhow::Result<()> = std::thread::scope(|s| {
        let (tx, rx) = mpsc::sync_channel::<anyhow::Result<()>>(workers * 8);
        for _ in 0..workers {
            let tx = tx.clone();
            let files = &files;
            let idx = idx.clone();
            let stage = &stage;
            let next_idx = &next_idx;
            s.spawn(move || {
                let mut reader = chunkstore::PackReader::new(idx);
                loop {
                    if job.is_cancelled() {
                        return;
                    }
                    let i = next_idx.fetch_add(1, Ordering::Relaxed);
                    if i >= files.len() {
                        return;
                    }
                    let f = files[i];
                    // Only fsync level.dat; staging is isolated until atomic folder swap,
                    // whereas syncing every .mca forces tens of thousands of NTFS flushes.
                    let critical = f.path.ends_with("/level.dat") || f.path == "level.dat";
                    let r = reader.write_file_verified(f, &stage.join(&f.path), critical);
                    if tx.send(r).is_err() {
                        return;
                    }
                }
            });
        }
        drop(tx);
        let mut done = 0usize;
        for r in rx {
            r?;
            job.check_cancelled()?;
            done += 1;
            job.counted(done, total, crate::jobs::Unit::Files);
            if done % 50 == 0 || done == total {
                job.detail(format!("Staging restore ({done}/{total} files)"));
            }
        }
        Ok(())
    });
    stage_res?;
    job.check_cancelled()?;

    job.detail("Swapping restored files into place");
    if only.is_empty() {
        // Identify world top-level folders contained in this snapshot.
        let mut world_dirs: Vec<String> = worlds(root)
            .into_iter()
            .filter(|w| files.iter().any(|f| f.path.starts_with(&format!("{w}/"))))
            .collect();
        // Also swap any staged world folder whose level.dat is in the snapshot (even if deleted on disk).
        for f in &files {
            if let Some(w) = f.path.strip_suffix("/level.dat")
                && !w.contains('/')
                && !world_dirs.iter().any(|x| x == w)
            {
                world_dirs.push(w.to_string());
            }
        }

        let aside = next_replaced_dir(root);
        let mut moved_aside: Vec<String> = Vec::new();
        let mut swapped_in: Vec<String> = Vec::new();
        let swap_res: anyhow::Result<()> = (|| {
            for w in &world_dirs {
                let live = root.join(w);
                if live.exists() {
                    fs::create_dir_all(&aside)?;
                    fs::rename(&live, aside.join(w)).with_context(|| format!("moving the current {w} aside"))?;
                    moved_aside.push(w.clone());
                }
                let staged_w = stage.join(w);
                if staged_w.exists() {
                    fs::rename(&staged_w, &live).with_context(|| format!("swapping restored {w} into place"))?;
                    swapped_in.push(w.clone());
                }
            }
            Ok(())
        })();

        if let Err(err) = swap_res {
            // Roll back any worlds already swapped so we never leave half-swapped dimensions.
            for w in swapped_in.into_iter().rev() {
                let _ = fs::rename(root.join(&w), stage.join(&w));
            }
            for w in moved_aside.into_iter().rev() {
                let _ = fs::rename(aside.join(&w), root.join(&w));
            }
            return Err(err);
        }

        // Move remaining (non-world) staged files into place.
        let world_prefixes: Vec<String> = world_dirs.iter().map(|w| format!("{w}/")).collect();
        for f in &files {
            if world_prefixes.iter().any(|pre| f.path.starts_with(pre)) {
                continue;
            }
            let src = stage.join(&f.path);
            if src.exists() {
                move_file_in(&src, &root.join(&f.path))?;
            }
        }
    } else {
        for f in &files {
            let src = stage.join(&f.path);
            if src.exists() {
                move_file_in(&src, &root.join(&f.path))?;
            }
        }
    }

    Ok(total)
}

/// Turns an old zip backup into a snapshot, which shares its data with the
/// other snapshots (and can be copied off-site). The zip goes once the
/// snapshot is saved.
pub fn convert(root: &Path, name: &str, job: &Job) -> anyhow::Result<Backup> {
    check(name)?;
    if !name.ends_with(".zip") {
        bail!("That backup is already in the new format.");
    }
    let old = list(root).into_iter().find(|b| b.name == name).context("That backup is gone.")?;
    let tmp = dir(root).join(format!("converting-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let _guard = TempDirGuard(tmp.clone());
    job.detail("Unpacking the zip");
    let mut z = zip::ZipArchive::new(fs::File::open(dir(root).join(name)).context("That backup is gone.")?)?;
    for i in 0..z.len() {
        job.check_cancelled()?;
        let mut e = z.by_index(i)?;
        let Some(rel) = e.enclosed_name() else { continue };
        if e.is_dir() {
            continue;
        }
        let dest = tmp.join(rel);
        fs::create_dir_all(dest.parent().unwrap())?;
        std::io::copy(&mut e, &mut fs::File::create(&dest)?)?;
    }
    let mut files = Vec::new();
    walk(&tmp, &tmp, &Excludes { exclude_caches: false, patterns: Vec::new() }, &mut files);
    files.sort();
    let st = store(root);
    let lock = st.lock();
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    let new_name = format!("{}{}", name.trim_end_matches(".zip"), chunkstore::EXT);
    let existing = st.known_hashes();
    let mut pw = st.pack_writer_with(existing.clone());
    let (mut size, mut added, mut out) = (0, 0, Vec::with_capacity(files.len()));
    let total = files.len();
    for (i, rel) in files.iter().enumerate() {
        job.check_cancelled()?;
        job.counted(i, total, crate::jobs::Unit::Files);
        if i % 50 == 0 {
            job.detail(format!("Converting ({i}/{total} files)"));
        }
        let prep = chunkstore::compress_file(rel, &tmp.join(rel), None, &existing, !stored(rel), is_mca(rel))?;
        for (_, hb, body) in prep.new_chunks {
            added += pw.put_encoded_bytes(hb, &body)?;
        }
        size += prep.file.size;
        // The extracted copy's time means nothing; never match on it.
        out.push(FileRef { mtime: 0, ..prep.file });
    }
    pw.finish()?;
    let m = Manifest {
        v: 2,
        name: new_name.clone(),
        at: old.at,
        scope: old.scope,
        kind: old.kind,
        note: old.note.clone(),
        size,
        added,
        seq: 0,
        pinned: old.pinned,
        warnings: Vec::new(),
        restore_added: Vec::new(),
        files: out,
    };
    st.save_manifest(&m)?;
    let b = Backup {
        name: new_name,
        at: old.at,
        size,
        files: m.files.len(),
        scope: old.scope,
        kind: old.kind,
        note: old.note.clone(),
        added,
        seq: 0,
        pinned: old.pinned,
        warnings: Vec::new(),
    };
    edit_meta(root, |meta| {
        meta.retain(|x| x.name != name);
        meta.push(b.clone());
    })?;
    let _ = fs::remove_file(dir(root).join(name));
    Ok(b)
}

/// When the newest scheduled backup was made.
pub fn last_scheduled(root: &Path) -> Option<u64> {
    list(root).into_iter().find(|b| b.kind == Kind::Scheduled).map(|b| b.at)
}

/// When the newest healthy backup of any kind (manual, scheduled, or safety)
/// was made. Used by the scheduler so a manual backup you just took doesn't
/// immediately trigger a duplicate scheduled backup.
pub fn last_healthy(root: &Path) -> Option<u64> {
    list(root).into_iter().find(|b| b.is_healthy()).map(|b| b.at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hopper-backup-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// Minimal valid gzipped NBT `level.dat` with a `Data` compound tag.
    fn valid_level_dat() -> Vec<u8> {
        use std::io::Write as _;
        // Root Compound "" { Compound "Data" { Long "LastPlayed" = 1000 } }
        let mut nbt = Vec::new();
        nbt.push(10); // TAG_Compound
        nbt.extend_from_slice(&0u16.to_be_bytes());
        nbt.push(10); // TAG_Compound "Data"
        nbt.extend_from_slice(&4u16.to_be_bytes());
        nbt.extend_from_slice(b"Data");
        nbt.push(4); // TAG_Long "LastPlayed"
        nbt.extend_from_slice(&10u16.to_be_bytes());
        nbt.extend_from_slice(b"LastPlayed");
        nbt.extend_from_slice(&1_000_000i64.to_be_bytes());
        nbt.push(0); // End Data
        nbt.push(0); // End Root
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(&nbt).unwrap();
        gz.finish().unwrap()
    }

    /// Minimal valid Anvil `.mca` file with one zlib-compressed chunk.
    fn valid_mca(payload: &[u8]) -> Vec<u8> {
        use std::io::Write as _;
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(payload).unwrap();
        let comp = z.finish().unwrap();
        let total_len = 1 + comp.len();
        let entry_bytes = 4 + total_len;
        let sectors = entry_bytes.div_ceil(4096);
        let mut out = vec![0u8; 8192 + sectors * 4096];
        let loc: u32 = (2 << 8) | (sectors as u32);
        out[0..4].copy_from_slice(&loc.to_be_bytes());
        out[4096..4100].copy_from_slice(&12345u32.to_be_bytes());
        out[8192..8196].copy_from_slice(&(total_len as u32).to_be_bytes());
        out[8196] = 2;
        out[8197..8197 + comp.len()].copy_from_slice(&comp);
        out
    }

    fn server(root: &Path) {
        fs::write(root.join("server.properties"), "level-name=world\n").unwrap();
        fs::create_dir_all(root.join("world/region")).unwrap();
        fs::create_dir_all(root.join("world/data")).unwrap();
        fs::create_dir_all(root.join("world_nether")).unwrap();
        fs::create_dir_all(root.join("config")).unwrap();
        fs::create_dir_all(root.join("logs")).unwrap();
        fs::write(root.join("world/level.dat"), valid_level_dat()).unwrap();
        fs::write(root.join("world/region/r.0.0.mca"), vec![7u8; 10_000]).unwrap();
        fs::write(root.join("world_nether/level.dat"), valid_level_dat()).unwrap();
        fs::write(root.join("world_nether/x.dat"), "nether").unwrap();
        fs::write(root.join("config/a.toml"), "a = 1").unwrap();
        fs::write(root.join("logs/latest.log"), "log").unwrap();
    }

    #[test]
    fn minecraft_temp_data_is_left_out() {
        assert!(skipped("world/dimensions/a/b/data/tmp_raids.dat"));
        assert!(!skipped("world/data/raids.dat"));
        assert!(!skipped("config/tmp_keep.dat"));
    }

    #[test]
    fn full_and_world_backups_restore() {
        let root = temp("full");
        server(&root);
        let job = crate::jobs::Jobs::default().start("t");
        let full = make(&root, Scope::Full, Kind::Manual, "first", None, &job).unwrap();
        assert!(full.name.ends_with(chunkstore::EXT));
        assert!(full.warnings.is_empty(), "{:?}", full.warnings);
        let names: Vec<String> = entries(&root, &full.name).unwrap().into_iter().map(|e| e.0).collect();
        assert!(names.contains(&"config/a.toml".to_string()) && names.contains(&"world/region/r.0.0.mca".to_string()));
        assert!(!names.iter().any(|n| n.starts_with("logs/") || n.starts_with(DIR)), "{names:?}");
        let w = make(&root, Scope::Worlds, Kind::Scheduled, "", None, &job).unwrap();
        assert!(entries(&root, &w.name).unwrap().iter().all(|(n, _)| n.starts_with("world")));
        // Nothing changed: the second backup adds nothing.
        assert_eq!(w.added, 0);
        assert_eq!(list(&root).len(), 2);

        // Break things, then restore one file, then everything.
        fs::write(root.join("config/a.toml"), "broken").unwrap();
        fs::write(root.join("world/level.dat"), "broken").unwrap();
        fs::write(root.join("world/new.dat"), "made after").unwrap();
        restore(&root, &full.name, &["config/a.toml".into()], &job).unwrap();
        assert_eq!(fs::read_to_string(root.join("config/a.toml")).unwrap(), "a = 1");
        assert_eq!(fs::read_to_string(root.join("world/level.dat")).unwrap(), "broken");
        restore(&root, &full.name, &[], &job).unwrap();
        assert_eq!(fs::read(root.join("world/level.dat")).unwrap(), valid_level_dat());
        assert_eq!(fs::read(root.join("world/region/r.0.0.mca")).unwrap(), vec![7u8; 10_000]);
        // The world is replaced whole; the old one is kept aside.
        assert!(!root.join("world/new.dat").exists());
        let aside = fs::read_dir(dir(&root).join(REPLACED)).unwrap().next().unwrap().unwrap().path();
        assert!(aside.join("world/new.dat").exists());
        assert!(delete(&root, "../x.zip").is_err());

        // Deleting one keeps the other whole; it waits in the server's
        // trash with its chunks, and comes back from there.
        let store_usage_before = store(&root).usage();
        delete(&root, &full.name).unwrap();
        assert_eq!(list(&root).iter().map(|b| b.name.clone()).collect::<Vec<_>>(), [w.name.clone()]);
        let j2 = crate::jobs::Jobs::default().start("t");
        restore(&root, &w.name, &[], &j2).unwrap();
        assert_eq!(fs::read(root.join("world/level.dat")).unwrap(), valid_level_dat());
        gc(&root).unwrap();
        assert!(store(&root).usage() >= store_usage_before / 2, "a backup in the trash keeps its chunks");
        let trashed = super::super::files::list_trash(&root).unwrap();
        assert_eq!(trashed.len(), 1);
        super::super::files::restore(&root, &trashed[0].id).unwrap();
        let back = list(&root).into_iter().find(|b| b.name == full.name).expect("back in the list");
        assert_eq!((back.kind, back.note.as_str()), (Kind::Manual, "first"));
        fs::write(root.join("config/a.toml"), "broken").unwrap();
        restore(&root, &full.name, &["config/a.toml".into()], &j2).unwrap();
        assert_eq!(fs::read_to_string(root.join("config/a.toml")).unwrap(), "a = 1");
        // Both deleted, then the trash emptied: the store's packfiles empty.
        delete(&root, &full.name).unwrap();
        delete(&root, &w.name).unwrap();
        assert!(list(&root).is_empty());
        super::super::files::purge(&root, &[]).unwrap();
        gc(&root).unwrap();
        assert!(store(&root).known_hashes().is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn anvil_mca_round_trip_verify_and_changes_match() {
        let root = temp("anvil");
        server(&root);
        let mca = valid_mca(&b"chunk-nbt-data-repeated-".repeat(300));
        fs::write(root.join("world/region/r.0.0.mca"), &mca).unwrap();
        let job = crate::jobs::Jobs::default().start("t");
        let b = make(&root, Scope::Worlds, Kind::Manual, "anvil", None, &job).unwrap();
        assert!(b.warnings.is_empty(), "{:?}", b.warnings);
        let st = store(&root);
        let m = st.manifest(&b.name).unwrap();
        let mca_ref = m.files.iter().find(|f| f.path == "world/region/r.0.0.mca").unwrap();
        assert_eq!(mca_ref.codec, FileCodec::AnvilV1);

        // Verify passes cleanly.
        let vr = verify(&root, &b.name, &job).unwrap();
        assert!(vr.ok && vr.missing.is_empty() && vr.corrupt.is_empty(), "{vr:?}");

        // Restore rebuilds `.mca` with bit-exact NBT and `same_file_contents` reports identical!
        fs::write(root.join("world/region/r.0.0.mca"), b"corrupt").unwrap();
        restore(&root, &b.name, &[], &job).unwrap();
        let restored = fs::read(root.join("world/region/r.0.0.mca")).unwrap();
        assert_eq!(anvil::parse_to_tiles(&restored), anvil::parse_to_tiles(&mca));
        assert!(st.same_file_contents(mca_ref, &root.join("world/region/r.0.0.mca")).unwrap());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn health_gate_excludes_pin_and_idle_detection() {
        let root = temp("safety");
        server(&root);
        // DistantHorizons.sqlite* excluded by default!
        fs::write(root.join("world/data/DistantHorizons.sqlite"), vec![9u8; 50_000]).unwrap();
        fs::write(root.join("world/data/DistantHorizons.sqlite-wal"), vec![9u8; 10_000]).unwrap();
        let job = crate::jobs::Jobs::default().start("t");
        let b1 = make(&root, Scope::Worlds, Kind::Scheduled, "", None, &job).unwrap();
        assert!(b1.warnings.is_empty(), "{:?}", b1.warnings);
        let e1: Vec<String> = entries(&root, &b1.name).unwrap().into_iter().map(|e| e.0).collect();
        assert!(!e1.iter().any(|p| p.contains("DistantHorizons")), "{e1:?}");

        // Idle check: no changes right after healthy backup.
        assert!(!has_changes(&root, Scope::Worlds));
        fs::write(root.join("world/extra.dat"), b"changed").unwrap();
        assert!(has_changes(&root, Scope::Worlds));

        // Pinning blocks delete and pruning.
        let p = set_pinned(&root, &b1.name, true).unwrap();
        assert!(p.pinned);
        assert!(delete(&root, &b1.name).is_err());

        // Corrupt level.dat triggers warning and blocks prune!
        fs::write(root.join("world/level.dat"), b"not-gzip-at-all").unwrap();
        let b2 = make(&root, Scope::Worlds, Kind::Scheduled, "", None, &job).unwrap();
        assert!(!b2.warnings.is_empty());
        assert_eq!(prune(&root, 1).unwrap(), 0, "unhealthy newest backup must block pruning");
        assert_eq!(list(&root).len(), 2);

        // Fix level.dat, make healthy backup, unpin b1 -> now prune removes oldest unpinned!
        fs::write(root.join("world/level.dat"), valid_level_dat()).unwrap();
        let b3 = make(&root, Scope::Worlds, Kind::Scheduled, "", None, &job).unwrap();
        assert!(b3.warnings.is_empty(), "{:?}", b3.warnings);
        // With b1 pinned, keeping last 1 (daily=0, weekly=0) prunes b2 only, keeping b1 (pinned) & b3.
        set_keep(&root, Keep { last: 1, daily_days: 0, weekly_weeks: 0 }).unwrap();
        assert_eq!(prune(&root, 1).unwrap(), 1);
        let left: Vec<String> = list(&root).into_iter().map(|b| b.name).collect();
        assert!(left.contains(&b1.name) && left.contains(&b3.name) && !left.contains(&b2.name), "{left:?}");

        // Opting in includes DistantHorizons.sqlite* (the whole world folder except session.lock).
        set_excludes(&root, Excludes { exclude_caches: false, patterns: Vec::new() }).unwrap();
        let b_dh = make(&root, Scope::Worlds, Kind::Manual, "with dh", None, &job).unwrap();
        let e_dh: Vec<String> = entries(&root, &b_dh.name).unwrap().into_iter().map(|e| e.0).collect();
        assert!(e_dh.iter().any(|p| p.ends_with("DistantHorizons.sqlite")), "{e_dh:?}");
        assert!(!e_dh.iter().any(|p| p.ends_with("session.lock")), "{e_dh:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn old_zips_still_list_and_restore() {
        let root = temp("zip");
        server(&root);
        fs::create_dir_all(dir(&root)).unwrap();
        let name = "2026-10-20_01-11-43-manual-full.zip";
        {
            use std::io::Write as _;
            let mut z = zip::ZipWriter::new(fs::File::create(dir(&root).join(name)).unwrap());
            z.start_file("config/a.toml", zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(b"from zip").unwrap();
            z.finish().unwrap();
        }
        save_meta(&root, &[Backup { name: name.into(), at: 1, size: 100, files: 1, scope: Scope::Full, kind: Kind::Manual, note: String::new(), added: 0, seq: 0, pinned: false, warnings: Vec::new() }]).unwrap();
        assert_eq!(list(&root).len(), 1);
        assert_eq!(entries(&root, name).unwrap()[0].0, "config/a.toml");
        restore(&root, name, &[], &crate::jobs::Jobs::default().start("t")).unwrap();
        assert_eq!(fs::read_to_string(root.join("config/a.toml")).unwrap(), "from zip");
        assert_eq!(usage(&root), 100);
        // Converted to a snapshot: same date and contents, the zip gone.
        let job = crate::jobs::Jobs::default().start("t");
        let c = convert(&root, name, &job).unwrap();
        assert!(c.name.ends_with(chunkstore::EXT) && c.at == 1);
        assert!(!dir(&root).join(name).exists());
        assert_eq!(list(&root).len(), 1);
        fs::write(root.join("config/a.toml"), "changed").unwrap();
        restore(&root, &c.name, &[], &job).unwrap();
        assert_eq!(fs::read_to_string(root.join("config/a.toml")).unwrap(), "from zip");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn same_second_backups_list_in_creation_order() {
        let mk = |name: &str, at: u64, seq: u64| Backup { name: name.into(), at, size: 1, files: 1, scope: Scope::Full, kind: Kind::Manual, note: String::new(), added: 0, seq, pinned: false, warnings: Vec::new() };
        let base = "2026-10-20_01-11-43-manual-full";
        let mut old = vec![mk(&format!("{base}-3.snap"), 5, 0), mk(&format!("{base}.snap"), 5, 0), mk(&format!("{base}-2.snap"), 5, 0), mk("older.snap", 4, 0)];
        old.sort_by(newest_first);
        let names: Vec<&str> = old.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, [format!("{base}-3.snap"), format!("{base}-2.snap"), format!("{base}.snap"), "older.snap".to_string()]);
        let mut new = vec![mk("a-safety-full.snap", 9, 1), mk("b-manual-full.snap", 9, 3), mk("c-scheduled-full.snap", 9, 2), mk("later.snap", 10, 1)];
        for _ in 0..2 {
            new.reverse();
            new.sort_by(newest_first);
            let names: Vec<&str> = new.iter().map(|b| b.name.as_str()).collect();
            assert_eq!(names, ["later.snap", "b-manual-full.snap", "c-scheduled-full.snap", "a-safety-full.snap"]);
        }
        let mut same = vec![mk("x.snap", 7, 0), mk("y.snap", 7, 0)];
        same.sort_by(newest_first);
        assert_eq!(same[0].name, "y.snap");
    }

    #[test]
    fn backups_made_in_one_second_list_newest_first() {
        let root = temp("sameSecond");
        server(&root);
        let job = crate::jobs::Jobs::default().start("t");
        let made: Vec<String> = (0..4).map(|_| make(&root, Scope::Worlds, Kind::Manual, "", None, &job).unwrap().name).collect();
        let mut listed: Vec<String> = list(&root).into_iter().map(|b| b.name).collect();
        listed.reverse();
        assert_eq!(listed.len(), 4);
        assert_eq!(listed, made);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn prune_keeps_newest_scheduled_and_all_manual() {
        let root = temp("prune");
        server(&root);
        // Set daily=0, weekly=0 explicitly to test pure newest-N behavior.
        set_keep(&root, Keep { last: 2, daily_days: 0, weekly_weeks: 0 }).unwrap();
        let mut meta = Vec::new();
        for (i, kind) in [Kind::Scheduled, Kind::Manual, Kind::Scheduled, Kind::Scheduled].into_iter().enumerate() {
            let name = format!("b{i}.zip");
            fs::create_dir_all(dir(&root)).unwrap();
            fs::write(dir(&root).join(&name), "z").unwrap();
            meta.push(Backup { name, at: 100 + i as u64, size: 1, files: 1, scope: Scope::Worlds, kind, note: String::new(), added: 0, seq: 0, pinned: false, warnings: Vec::new() });
        }
        save_meta(&root, &meta).unwrap();
        assert_eq!(prune(&root, 2).unwrap(), 1);
        let left: Vec<String> = list(&root).into_iter().map(|b| b.name).collect();
        assert_eq!(left, ["b3.zip", "b2.zip", "b1.zip"]);
        assert!(!dir(&root).join("b0.zip").exists());
        assert!(super::super::files::list_trash(&root).unwrap().is_empty());
        delete(&root, "b1.zip").unwrap();
        assert_eq!(list(&root).len(), 2);
        let t = super::super::files::list_trash(&root).unwrap();
        assert_eq!(t[0].path, format!("{DIR}/b1.zip"));
        super::super::files::restore(&root, &t[0].id).unwrap();
        assert!(list(&root).iter().any(|b| b.name == "b1.zip"));
        assert_eq!(last_scheduled(&root), Some(103));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn thinning_keeps_one_a_day_and_one_a_week() {
        const D: u64 = 86_400;
        let now = 1_792_454_400 + D / 2;
        let all: Vec<(String, u64)> = (0..120).map(|i| (format!("b{i}"), now - i * 6 * 3600)).collect();
        let keep = Keep { last: 3, daily_days: 7, weekly_weeks: 4 };
        let gone = thin(&all, keep, now, 0);
        let kept: Vec<&(String, u64)> = all.iter().filter(|(n, _)| !gone.contains(n)).collect();
        assert!(kept.iter().take(3).map(|(n, _)| n.as_str()).eq(["b0", "b1", "b2"]));
        let days: HashSet<i64> = kept.iter().map(|(_, t)| (*t / D) as i64).collect();
        assert!(days.len() >= 7 && days.len() <= 11, "{days:?}");
        assert!(kept.len() < 15, "{}", kept.len());
        assert!(kept.iter().all(|(_, t)| now - t < 28 * D + D));
        assert_eq!(thin(&all, Keep { last: 5, daily_days: 0, weekly_weeks: 0 }, now, 0).len(), 115);
    }

    #[test]
    fn names_and_globs() {
        assert_eq!(chrono_like(1_792_764_726), "2026-10-23_14-12-06");
        assert!(check("x.zip").is_ok() && check("x.snap").is_ok() && check("../x.zip").is_err() && check("a/b.zip").is_err());
        assert!(glob_match("**/DistantHorizons.sqlite*", "world/data/DistantHorizons.sqlite-wal"));
        assert!(glob_match("bluemap/", "bluemap/web/tiles/0.png"));
        assert!(glob_match("*.tmp", "world/foo.tmp"));
        assert!(!glob_match("*.tmp", "world/foo.dat"));
        assert_eq!(fmt_dur(Duration::from_secs(12)), "12s");
        assert_eq!(fmt_dur(Duration::from_secs(75)), "1m 15s");
        let cmd = tellraw_cmd(&[("Backup complete ", "green"), ("(12s)", "gray")]);
        assert!(cmd.starts_with("tellraw @a ["));
        assert!(cmd.contains("[Hopper] ") && cmd.contains("Backup complete "));
    }

    fn restore_whole(root: &Path, name: &str, backup_first: bool) -> serde_json::Value {
        let job = crate::jobs::Jobs::default().start("t");
        restore_checked(root, name, &[], backup_first, &|| false, &job).unwrap()
    }

    /// A server with a backup that holds `mods/audit.jar`, then the jar
    /// deleted, a config edited and one added: what a restore puts back.
    fn jar_gone(tag: &str) -> (PathBuf, Backup) {
        let root = temp(tag);
        server(&root);
        fs::create_dir_all(root.join("mods")).unwrap();
        fs::write(root.join("mods/audit.jar"), b"jar bytes").unwrap();
        let job = crate::jobs::Jobs::default().start("t");
        let full = make(&root, Scope::Full, Kind::Manual, "", None, &job).unwrap();
        fs::remove_file(root.join("mods/audit.jar")).unwrap();
        fs::write(root.join("config/extra.toml"), "made later").unwrap();
        fs::write(root.join("config/a.toml"), "edited").unwrap();
        (root, full)
    }

    fn trashed_paths(root: &Path) -> Vec<String> {
        super::super::files::list_trash(root).unwrap().into_iter().map(|t| t.path).collect()
    }

    #[test]
    fn undoing_a_restore_moves_the_file_it_added_to_the_trash() {
        let (root, full) = jar_gone("undo-added");
        let r = restore_whole(&root, &full.name, true);
        assert_eq!(fs::read(root.join("mods/audit.jar")).unwrap(), b"jar bytes");
        assert_eq!(fs::read_to_string(root.join("config/a.toml")).unwrap(), "a = 1");
        // A file added since stays: restoring merges outside the worlds.
        assert_eq!(fs::read_to_string(root.join("config/extra.toml")).unwrap(), "made later");
        let safety = r["safety"].as_str().unwrap().to_string();

        // The copy knows the restore added the jar, and only the jar.
        let m = store(&root).manifest(&safety).unwrap();
        assert_eq!(m.restore_added.iter().map(|a| a.path.as_str()).collect::<Vec<_>>(), ["mods/audit.jar"]);
        // The preview says what undoing will do before it does it.
        let c = changes(&root, &safety).unwrap();
        assert_eq!((c.to_trash.as_slice(), c.kept.len()), (["mods/audit.jar".to_string()].as_slice(), 0));
        assert!(!c.is_empty());

        let u = restore_whole(&root, &safety, false);
        assert!(!root.join("mods/audit.jar").exists(), "the restore's jar must go when it is undone");
        assert_eq!(fs::read_to_string(root.join("config/a.toml")).unwrap(), "edited");
        assert_eq!(fs::read_to_string(root.join("config/extra.toml")).unwrap(), "made later");
        assert_eq!((u["trashed"].as_u64(), u["kept"].as_u64()), (Some(1), Some(0)));

        // It is in the trash, not gone, and comes back from there.
        assert_eq!(trashed_paths(&root), ["mods/audit.jar"]);
        let t = super::super::files::list_trash(&root).unwrap();
        super::super::files::restore(&root, &t[0].id).unwrap();
        assert_eq!(fs::read(root.join("mods/audit.jar")).unwrap(), b"jar bytes");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn undo_keeps_a_file_that_changed_since_the_restore() {
        let (root, full) = jar_gone("undo-newer");
        let safety = restore_whole(&root, &full.name, true)["safety"].as_str().unwrap().to_string();
        // Someone replaced the jar with another version after the restore.
        fs::write(root.join("mods/audit.jar"), b"a newer, longer jar").unwrap();
        let c = changes(&root, &safety).unwrap();
        assert!(c.to_trash.is_empty());
        assert_eq!(c.kept, ["mods/audit.jar"]);

        let u = restore_whole(&root, &safety, false);
        assert_eq!(fs::read(root.join("mods/audit.jar")).unwrap(), b"a newer, longer jar");
        assert_eq!((u["trashed"].as_u64(), u["kept"].as_u64()), (Some(0), Some(1)));
        assert!(trashed_paths(&root).is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn undo_of_a_picked_file_leaves_added_files_alone() {
        let (root, full) = jar_gone("undo-picked");
        let safety = restore_whole(&root, &full.name, true)["safety"].as_str().unwrap().to_string();
        let job = crate::jobs::Jobs::default().start("t");
        restore_checked(&root, &safety, &["config/a.toml".into()], false, &|| false, &job).unwrap();
        assert!(root.join("mods/audit.jar").exists());
        assert_eq!(fs::read_to_string(root.join("config/a.toml")).unwrap(), "edited");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_restore_without_a_safety_copy_notes_nothing_and_a_missing_world_file_is_not_an_add() {
        let root = temp("undo-none");
        server(&root);
        fs::write(root.join("world/extra.dat"), "x").unwrap();
        let job = crate::jobs::Jobs::default().start("t");
        let full = make(&root, Scope::Full, Kind::Manual, "", None, &job).unwrap();
        fs::remove_file(root.join("world/extra.dat")).unwrap();
        // A world is swapped whole, so its files are not tracked one by one.
        let r = restore_whole(&root, &full.name, true);
        assert!(root.join("world/extra.dat").exists());
        let safety = r["safety"].as_str().unwrap();
        assert!(store(&root).manifest(safety).unwrap().restore_added.is_empty());
        // Without "Back up first" there is no copy to hold a note.
        fs::remove_file(root.join("config/a.toml")).unwrap();
        let r = restore_whole(&root, &full.name, false);
        assert!(r["safety"].is_null());
        assert_eq!(list(&root).len(), 2);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn undo_ignores_added_paths_outside_the_server_folder() {
        let (root, full) = jar_gone("undo-escape");
        let safety = restore_whole(&root, &full.name, true)["safety"].as_str().unwrap().to_string();
        let outside = format!("hopper-backup-outside-{}.txt", std::process::id());
        let outside_path = root.parent().unwrap().join(&outside);
        fs::write(&outside_path, "mine").unwrap();
        let st = store(&root);
        let mut m = st.manifest(&safety).unwrap();
        let meta = fs::metadata(&outside_path).unwrap();
        m.restore_added.push(chunkstore::AddedFile { path: format!("../{outside}"), size: meta.len(), mtime: chunkstore::mtime_of(&meta) });
        st.save_manifest(&m).unwrap();
        assert_eq!(changes(&root, &safety).unwrap().to_trash, ["mods/audit.jar"]);
        restore_whole(&root, &safety, false);
        assert!(outside_path.exists());
        let _ = fs::remove_file(&outside_path);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_safety_copy_of_a_safety_copy_does_not_quote_the_first() {
        let (root, full) = jar_gone("undo-label");
        let first = restore_whole(&root, &full.name, true);
        assert_eq!(first["safety_note"].as_str().unwrap().matches("Before restoring").count(), 1);
        let second = restore_whole(&root, first["safety"].as_str().unwrap(), true);
        let note = second["safety_note"].as_str().unwrap();
        assert_eq!(note.matches("Before restoring").count(), 1, "{note}");
        assert!(note.contains("safety copy"), "{note}");
        // A person's own note is still quoted.
        let mut b = list(&root).remove(0);
        b.note = "before the update".into();
        assert_eq!(restore_label(&b), "\"before the update\"");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_warning_line_gives_the_first_reason_and_how_many_more() {
        let w = |v: &[&str]| warning_line(&v.iter().map(|x| x.to_string()).collect::<Vec<_>>());
        assert_eq!(w(&[]), None);
        assert_eq!(w(&["A."]).as_deref(), Some("A."));
        assert_eq!(w(&["A.", "B.", "C."]).as_deref(), Some("A. (+2 more)"));
    }

    #[test]
    fn changes_sort_into_changed_removed_and_added() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let then = vec![("a".to_string(), 3), ("b".to_string(), 5), ("c".to_string(), 7), ("d".to_string(), 1), ("w/x".to_string(), 2)];
        let now: HashMap<String, Now> = [
            ("a".to_string(), (3, Some(true))),   // same
            ("b".to_string(), (6, Some(false))),  // grew
            ("c".to_string(), (7, Some(false))),  // same size, other bytes
            ("d".to_string(), (1, None)),         // a zip's: size only
            ("w/x".to_string(), (4, Some(true))), // Anvil re-zlibbed: different byte size, identical NBT
        ]
        .into_iter()
        .collect();
        let extra = s(&["w/x", "w/new.dat", "w/session.lock"]);
        let c = diff(&then, &now, &extra);
        assert_eq!(c, Changes { changed: s(&["b", "c"]), added: s(&["w/new.dat"]), ..Changes::default() });
        let c = diff(&then, &HashMap::new(), &[]);
        assert_eq!(c.removed.len(), 5);
        assert!(c.changed.is_empty() && c.added.is_empty());
    }
}
