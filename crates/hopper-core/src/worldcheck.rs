//! World damage after a power cut.
//!
//! A power cut can only damage files that were being written, so only those
//! are checked: a few hundred out of tens of thousands, in seconds. It has to
//! happen before Minecraft runs again: the game replaces a chunk it can't
//! read with new terrain, and after that the file looks fine.
//!
//! [`interrupted`] marks a folder whose game or server was running when the
//! PC went down. [`before_start`] (or a background [`check`]) then reads the
//! recent files and, if the player turned it on, repairs what it finds.
//! Repairs only replace the broken chunks, from the newest backup made before
//! the cut, and keep the damaged files.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The folder's state after a power cut; gone once there is nothing to say.
pub const MARK: &str = ".hopper-power-cut.json";
/// Its presence turns on "Fix damage by itself".
const AUTO: &str = ".hopper-power-cut-fix";
/// Written while a game runs (servers have `.hopper-run.json` for this).
pub const GAME_RUN: &str = ".hopper-game-run.json";
/// Files written this long before the newest one are checked too.
const WINDOW: Duration = Duration::from_secs(30 * 60);
const SECTOR: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Damage {
    /// Under the server or instance folder, `/` separated.
    pub file: String,
    /// The chunk's x and z; none when the whole file is damaged.
    pub chunk: Option<(i32, i32)>,
}

impl Damage {
    /// "Overworld, x 3264, z 992", or the file's name.
    pub fn place(&self) -> String {
        let name = self.file.rsplit('/').next().unwrap_or(&self.file);
        let Some((x, z)) = self.chunk else { return format!("The file {name}") };
        let dim = if self.file.contains("/DIM-1/") || self.file.contains("_nether/") {
            "Nether"
        } else if self.file.contains("/DIM1/") || self.file.contains("_the_end/") {
            "End"
        } else if self.file.contains("/dimensions/") {
            "Another dimension"
        } else {
            "Overworld"
        };
        format!("{dim}, x {}, z {}", x * 16, z * 16)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    /// When the interrupted run started (unix seconds).
    started: u64,
    checked: bool,
    /// Still broken.
    damaged: Vec<Damage>,
    /// When the backup that can repair them was made.
    backup_at: Option<u64>,
    fixed: Vec<Damage>,
    fixed_from: Option<u64>,
    /// The damaged files, under the folder.
    kept: Option<String>,
    /// False once the game or server has run since the repair.
    can_undo: bool,
}

/// What the apps show.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    /// Broken places; while this has any, starting waits for the player.
    pub damaged: Vec<String>,
    /// The backup a repair would use (unix seconds), if there is one.
    pub backup_at: Option<u64>,
    /// Places repaired, until the player closes the note.
    pub fixed: Vec<String>,
    pub fixed_from: Option<u64>,
    pub can_undo: bool,
    /// "Fix damage by itself" is on.
    pub auto: bool,
}

/// What the player picked on the notice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Choice {
    Fix,
    StartAnyway,
    Undo,
    Dismiss,
    /// "Fix damage by itself".
    Auto { on: bool },
}

/// Does what was picked. The game or server must be stopped.
pub fn act(root: &Path, choice: Choice) -> anyhow::Result<()> {
    match choice {
        Choice::Fix => drop(fix(root)?),
        Choice::StartAnyway => start_anyway(root),
        Choice::Undo => undo(root)?,
        Choice::Dismiss => dismiss(root),
        Choice::Auto { on } => set_auto_fix(root, on)?,
    }
    Ok(())
}

/// Runs a pending check on its own thread, so it is done before anyone
/// presses Start.
pub fn check_soon(root: &Path) {
    if !pending(root) {
        return;
    }
    let root = root.to_path_buf();
    if let Err(e) = std::thread::Builder::new().name("world-check".into()).spawn(move || check(&root)) {
        log::warn!("no world check thread: {e}");
    }
}

/// One check or repair at a time: a start waits for the check under way.
static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn load(root: &Path) -> Option<State> {
    serde_json::from_slice(&fs::read(root.join(MARK)).ok()?).ok()
}

fn save(root: &Path, s: &State) {
    let r = serde_json::to_vec_pretty(s).map_err(anyhow::Error::from).and_then(|b| crate::hosting::chunkstore::write_durable(&root.join(MARK), &b));
    if let Err(e) = r {
        log::warn!("saving {MARK} in {}: {e:#}", root.display());
    }
}

fn clear(root: &Path) {
    let _ = fs::remove_file(root.join(MARK));
}

pub fn auto_fix(root: &Path) -> bool {
    root.join(AUTO).is_file()
}

pub fn set_auto_fix(root: &Path, on: bool) -> std::io::Result<()> {
    if on {
        return fs::write(root.join(AUTO), b"Hopper repairs power-cut damage in this world by itself.\n");
    }
    match fs::remove_file(root.join(AUTO)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Whether the PC has restarted since `started` (unix seconds): what was
/// running then didn't get to finish writing.
pub fn rebooted_since(started: u64) -> bool {
    sysinfo::System::boot_time() > started
}

/// Marks the folder for a check: its game or server, started at `started`,
/// was still running when the PC went down.
pub fn interrupted(root: &Path, started: u64) {
    let _g = lock();
    // A check the player hasn't answered yet stays as it is.
    if load(root).is_some_and(|s| !s.damaged.is_empty()) {
        return;
    }
    save(root, &State { started, ..State::default() });
}

/// Notes that a game is running in `root`.
pub fn game_started(root: &Path, started: u64) {
    if !root.join(GAME_RUN).is_file() {
        let _ = fs::write(root.join(GAME_RUN), started.to_string());
    }
}

/// The game in `root` was seen to end.
pub fn game_ended(root: &Path) {
    let _ = fs::remove_file(root.join(GAME_RUN));
}

/// For an instance found not running: was its game cut off by a restart?
pub fn game_not_running(root: &Path) {
    let Ok(text) = fs::read_to_string(root.join(GAME_RUN)) else { return };
    let started = text.trim().parse().unwrap_or(0);
    if rebooted_since(started) {
        interrupted(root, started);
    }
    game_ended(root);
}

/// Follows instances as the game watcher sees them: marks the running ones,
/// checks the ones a restart cut off, and reports what there is to show.
#[derive(Default)]
pub struct Watch {
    running: HashSet<PathBuf>,
    seen: HashSet<PathBuf>,
    shown: std::collections::HashMap<PathBuf, Status>,
}

impl Watch {
    /// `running`: each running instance and when its game started. Returns
    /// every notice when any changed. Reads and writes files: off the UI thread.
    pub fn look(&mut self, roots: &[PathBuf], running: &std::collections::HashMap<PathBuf, u64>) -> Option<std::collections::HashMap<PathBuf, Status>> {
        for (root, started) in running {
            game_started(root, *started);
            self.seen.insert(root.clone());
        }
        for root in self.running.iter().filter(|r| !running.contains_key(*r)) {
            game_ended(root);
        }
        self.running = running.keys().cloned().collect();
        for root in roots {
            if !running.contains_key(root) && self.seen.insert(root.clone()) {
                game_not_running(root);
                check(root);
            }
        }
        let now: std::collections::HashMap<PathBuf, Status> = roots.iter().filter_map(|r| Some((r.clone(), status(r)?))).collect();
        (now != self.shown).then(|| {
            self.shown = now.clone();
            now
        })
    }
}

/// Whether a check is still to run.
pub fn pending(root: &Path) -> bool {
    load(root).is_some_and(|s| !s.checked)
}

/// What to show for `root`; none when there is nothing to say.
pub fn status(root: &Path) -> Option<Status> {
    let s = load(root)?;
    if !s.checked || (s.damaged.is_empty() && s.fixed.is_empty()) {
        return None;
    }
    Some(Status {
        damaged: s.damaged.iter().map(Damage::place).collect(),
        backup_at: s.backup_at,
        fixed: s.fixed.iter().map(Damage::place).collect(),
        fixed_from: s.fixed_from,
        can_undo: s.can_undo,
        auto: auto_fix(root),
    })
}

/// Runs a pending check now (and the repair, when that is turned on).
pub fn check(root: &Path) {
    let _g = lock();
    check_locked(root);
}

fn check_locked(root: &Path) {
    let Some(mut s) = load(root) else { return };
    if s.checked {
        return;
    }
    let t = std::time::Instant::now();
    let (files, cut) = recent_files(root);
    for rel in &files {
        s.damaged.extend(scan_file(root, rel));
    }
    log::info!("{}: checked {} recently written world files after a power cut in {:?}: {} damaged", root.display(), files.len(), t.elapsed(), s.damaged.len());
    s.checked = true;
    if s.damaged.is_empty() {
        return clear(root);
    }
    let sources = sources(root, cut);
    s.backup_at = sources.iter().find(|src| s.damaged.iter().any(|d| src.good_copy(root, d).is_some())).map(Source::at);
    if auto_fix(root) && s.backup_at.is_some() {
        repair(root, &mut s, &sources);
    }
    save(root, &s);
}

/// Called before every start. `Some(why)` when the player has to decide
/// first: the world is damaged and starting would lose those places.
pub fn before_start(root: &Path) -> Option<String> {
    let _g = lock();
    check_locked(root);
    let mut s = load(root)?;
    if !s.damaged.is_empty() {
        return Some("The power cut damaged this world. Fix it, or choose Start anyway.".into());
    }
    // It runs again from here: putting the damaged files back would undo play.
    if s.can_undo {
        s.can_undo = false;
        save(root, &s);
    }
    None
}

/// Repairs the damaged places from the newest backup made before the cut.
pub fn fix(root: &Path) -> anyhow::Result<usize> {
    let _g = lock();
    let mut s = load(root).filter(|s| !s.damaged.is_empty()).ok_or_else(|| anyhow::anyhow!("There is nothing to fix."))?;
    let (_, cut) = recent_files(root);
    let sources = sources(root, cut);
    let n = repair(root, &mut s, &sources);
    save(root, &s);
    if n == 0 {
        anyhow::bail!("No backup from before the power cut has these places.");
    }
    Ok(n)
}

/// The player starts with the damage: stop asking.
pub fn start_anyway(root: &Path) {
    let _g = lock();
    clear(root);
}

/// Closes the "Fixed …" note.
pub fn dismiss(root: &Path) {
    let _g = lock();
    if load(root).is_some_and(|s| s.damaged.is_empty()) {
        clear(root);
    }
}

/// Puts the damaged files back as they were.
pub fn undo(root: &Path) -> anyhow::Result<()> {
    let _g = lock();
    let Some(mut s) = load(root).filter(|s| s.can_undo) else { anyhow::bail!("This can't be undone any more.") };
    let kept = root.join(s.kept.as_deref().unwrap_or_default());
    for d in &s.fixed {
        let from = kept.join(&d.file);
        if from.is_file() {
            fs::copy(&from, root.join(&d.file))?;
        }
    }
    let _ = crate::actor::note_backup(root, crate::actor::Did::Restored, "Power cut fix", "Undone: the damaged files are back.", &crate::actor::Who::you());
    s.damaged.append(&mut s.fixed);
    s.can_undo = false;
    s.fixed_from = None;
    save(root, &s);
    Ok(())
}

/// The world folders: an instance's saves, or a server's worlds.
fn worlds(root: &Path) -> Vec<String> {
    if root.join("server.properties").is_file() {
        return crate::hosting::backup::worlds(root);
    }
    fs::read_dir(root.join("saves"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| format!("saves/{}", e.file_name().to_string_lossy()))
        .collect()
}

/// The world files written shortly before the newest one, and when that was.
fn recent_files(root: &Path) -> (Vec<String>, u64) {
    fn walk(dir: &Path, rel: &str, out: &mut Vec<(String, SystemTime)>) {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(m) = e.metadata() else { continue };
            let rel = format!("{rel}/{name}");
            if m.is_dir() {
                walk(&e.path(), &rel, out);
            } else if name.ends_with(".mca") || name.ends_with(".dat") {
                out.push((rel, m.modified().unwrap_or(UNIX_EPOCH)));
            }
        }
    }
    let mut all = Vec::new();
    for w in worlds(root) {
        walk(&root.join(&w), &w, &mut all);
    }
    let Some(newest) = all.iter().map(|f| f.1).max() else { return (Vec::new(), 0) };
    let from = newest - WINDOW;
    let cut = newest.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    (all.into_iter().filter(|f| f.1 >= from).map(|f| f.0).collect(), cut)
}

fn region_at(rel: &str) -> Option<(i32, i32)> {
    let name = rel.rsplit('/').next()?.strip_prefix("r.")?.strip_suffix(".mca")?;
    let (x, z) = name.split_once('.')?;
    Some((x.parse().ok()?, z.parse().ok()?))
}

fn slot(pos: (i32, i32)) -> usize {
    (pos.0 & 31) as usize + (pos.1 & 31) as usize * 32
}

fn mcc_path(region: &Path, pos: (i32, i32)) -> PathBuf {
    region.with_file_name(format!("c.{}.{}.mcc", pos.0, pos.1))
}

/// What is damaged in one world file.
fn scan_file(root: &Path, rel: &str) -> Vec<Damage> {
    let path = root.join(rel);
    // Gone or locked since it was listed: not damage.
    let Ok(data) = fs::read(&path) else { return Vec::new() };
    let whole = || vec![Damage { file: rel.to_string(), chunk: None }];
    let Some(region) = region_at(rel) else {
        // A .dat: all zeros or a gzip stream cut short. Other formats are a mod's own.
        let zeros = data.iter().all(|&b| b == 0);
        let cut = data.starts_with(&[0x1f, 0x8b]) && std::io::copy(&mut flate2::read::GzDecoder::new(&data[..]).take(256 << 20), &mut std::io::sink()).is_err();
        return if zeros || cut { whole() } else { Vec::new() };
    };
    if data.is_empty() {
        return Vec::new();
    }
    if data.len() < 2 * SECTOR {
        return whole();
    }
    if data[..2 * SECTOR].iter().all(|&b| b == 0) {
        return if data[2 * SECTOR..].iter().any(|&b| b != 0) { whole() } else { Vec::new() };
    }
    let mut used = HashSet::new();
    let mut out = Vec::new();
    for i in 0..1024 {
        let pos = (region.0 * 32 + (i % 32) as i32, region.1 * 32 + (i / 32) as i32);
        let (off, count) = entry(&data, i);
        if off == 0 && count == 0 {
            continue;
        }
        let shared = (off..off + count).any(|s| !used.insert(s));
        if shared || record(&data, &path, pos).is_none() {
            out.push(Damage { file: rel.to_string(), chunk: Some(pos) });
        }
    }
    out
}

/// A slot's first sector and sector count.
fn entry(data: &[u8], i: usize) -> (usize, usize) {
    let e = &data[i * 4..i * 4 + 4];
    (u32::from_be_bytes([0, e[0], e[1], e[2]]) as usize, e[3] as usize)
}

/// A chunk's stored bytes (length, type, payload) and its external file's,
/// when both read back as the chunk that belongs at `pos`.
fn record(data: &[u8], region: &Path, pos: (i32, i32)) -> Option<(Vec<u8>, Option<Vec<u8>>)> {
    if data.len() < 2 * SECTOR {
        return None;
    }
    let (off, count) = entry(data, slot(pos));
    if off < 2 {
        return None;
    }
    let at = off * SECTOR;
    let len = u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?) as usize;
    if len == 0 || len + 4 > count * SECTOR {
        return None;
    }
    let raw = data.get(at..at + 4 + len)?;
    let (kind, body) = (raw[4], &raw[5..]);
    let external = if kind >= 128 { Some(fs::read(mcc_path(region, pos)).ok()?) } else { None };
    let body = external.as_deref().unwrap_or(body);
    let mut nbt = Vec::new();
    let read = match kind & 127 {
        1 => flate2::read::GzDecoder::new(body).take(64 << 20).read_to_end(&mut nbt),
        2 => flate2::read::ZlibDecoder::new(body).take(64 << 20).read_to_end(&mut nbt),
        3 => {
            nbt = body.to_vec();
            Ok(nbt.len())
        }
        // LZ4 or a mod's own: can't be checked, so never called damaged.
        _ => return Some((raw.to_vec(), external)),
    };
    read.ok()?;
    let found = chunk_pos(&nbt)?;
    if found.is_some_and(|f| f != pos) {
        return None;
    }
    Some((raw.to_vec(), external))
}

/// Walks a whole NBT tree: `None` when it is cut off or garbled, else the
/// chunk's `xPos`/`zPos` when it names them (entity chunks don't).
fn chunk_pos(b: &[u8]) -> Option<Option<(i32, i32)>> {
    fn take<'a>(b: &'a [u8], at: &mut usize, n: usize) -> Option<&'a [u8]> {
        let s = b.get(*at..at.checked_add(n)?)?;
        *at += n;
        Some(s)
    }
    fn int(b: &[u8], at: &mut usize) -> Option<usize> {
        usize::try_from(i32::from_be_bytes(take(b, at, 4)?.try_into().ok()?)).ok()
    }
    fn skip(b: &[u8], at: &mut usize, tag: u8, depth: u32) -> Option<()> {
        let size = |t: u8| [0, 1, 2, 4, 8, 4, 8].get(t as usize).copied().unwrap_or(0);
        match tag {
            1..=6 => take(b, at, size(tag)).map(|_| ()),
            7 | 11 | 12 => {
                let n = int(b, at)?;
                let each = match tag {
                    7 => 1,
                    11 => 4,
                    _ => 8,
                };
                take(b, at, n.checked_mul(each)?).map(|_| ())
            }
            8 => {
                let n = u16::from_be_bytes(take(b, at, 2)?.try_into().ok()?) as usize;
                take(b, at, n).map(|_| ())
            }
            9 if depth < 512 => {
                let t = take(b, at, 1)?[0];
                let n = int(b, at)?;
                if size(t) > 0 {
                    return take(b, at, n.checked_mul(size(t))?).map(|_| ());
                }
                (t != 0 || n == 0).then_some(())?;
                (0..n).try_for_each(|_| skip(b, at, t, depth + 1))
            }
            10 if depth < 512 => loop {
                let t = take(b, at, 1)?[0];
                if t == 0 {
                    return Some(());
                }
                skip(b, at, 8, depth)?;
                skip(b, at, t, depth + 1)?;
            },
            _ => None,
        }
    }
    let mut at = 0;
    (take(b, &mut at, 1)?[0] == 10).then_some(())?;
    skip(b, &mut at, 8, 0)?;
    let (mut x, mut z) = (None, None);
    loop {
        let tag = take(b, &mut at, 1)?[0];
        if tag == 0 {
            return Some(x.zip(z));
        }
        let n = u16::from_be_bytes(take(b, &mut at, 2)?.try_into().ok()?) as usize;
        let name = take(b, &mut at, n)?;
        if tag == 3 && (name == b"xPos" || name == b"zPos") {
            let v = Some(i32::from_be_bytes(take(b, &mut at, 4)?.try_into().ok()?));
            if name == b"xPos" { x = v } else { z = v }
        } else {
            skip(b, &mut at, tag, 0)?;
        }
    }
}

/// A backup to repair from.
enum Source {
    /// Hopper's own: a snapshot's name.
    Snapshot { at: u64, name: String },
    /// A zip (Hopper's older ones hold paths under the folder; a backup
    /// mod's hold one world, under `prefix`).
    Zip { at: u64, path: PathBuf, world: Option<(String, String)> },
}

impl Source {
    fn at(&self) -> u64 {
        match self {
            Source::Snapshot { at, .. } | Source::Zip { at, .. } => *at,
        }
    }

    fn read(&self, root: &Path, rel: &str) -> Option<Vec<u8>> {
        match self {
            Source::Snapshot { name, .. } => {
                let st = crate::hosting::backup::store(root);
                let m = st.manifest(name).ok()?;
                st.read_file_bytes(m.files.iter().find(|f| f.path == rel)?).ok()
            }
            Source::Zip { path, world, .. } => {
                let name = match world {
                    Some((world, prefix)) => format!("{prefix}{}", rel.strip_prefix(world.as_str())?.strip_prefix('/')?),
                    None => rel.to_string(),
                };
                let mut z = zip::ZipArchive::new(fs::File::open(path).ok()?).ok()?;
                let mut f = z.by_name(&name).ok()?;
                let mut out = Vec::new();
                f.read_to_end(&mut out).ok()?;
                Some(out)
            }
        }
    }

    /// This backup's sound copy of what `d` names: the file's bytes, or for a
    /// chunk its record (`None` inside when the backup has no chunk there yet:
    /// the game makes it again, which is the state the backup holds).
    fn good_copy(&self, root: &Path, d: &Damage) -> Option<Copy> {
        let bytes = self.read(root, &d.file)?;
        let Some(pos) = d.chunk else {
            let tmp = root.join(".hopper-power-cut-probe");
            fs::create_dir_all(&tmp).ok()?;
            let probe = tmp.join(d.file.rsplit('/').next()?);
            fs::write(&probe, &bytes).ok()?;
            let bad = !scan_file(root, &format!(".hopper-power-cut-probe/{}", probe.file_name()?.to_string_lossy())).is_empty();
            let _ = fs::remove_dir_all(&tmp);
            return (!bad).then_some(Copy::File(bytes));
        };
        if bytes.len() < 2 * SECTOR || entry(&bytes, slot(pos)) == (0, 0) {
            return Some(Copy::Chunk(None));
        }
        let (off, _) = entry(&bytes, slot(pos));
        let kind = *bytes.get(off * SECTOR + 4)?;
        // An external chunk's bytes sit beside the region, in the backup too.
        let mcc = if kind >= 128 {
            let file = d.file.rsplit_once('/')?.0;
            Some(self.read(root, &format!("{file}/c.{}.{}.mcc", pos.0, pos.1))?)
        } else {
            None
        };
        let tmp = root.join(".hopper-power-cut-probe");
        fs::create_dir_all(&tmp).ok()?;
        let region = tmp.join(d.file.rsplit('/').next()?);
        if let Some(m) = &mcc {
            fs::write(mcc_path(&region, pos), m).ok()?;
        }
        let rec = record(&bytes, &region, pos);
        let _ = fs::remove_dir_all(&tmp);
        rec.map(|r| Copy::Chunk(Some(r)))
    }
}

enum Copy {
    File(Vec<u8>),
    Chunk(Option<(Vec<u8>, Option<Vec<u8>>)>),
}

/// The backups made before the cut, newest first.
fn sources(root: &Path, cut: u64) -> Vec<Source> {
    let mut out: Vec<Source> = crate::hosting::backup::list(root)
        .into_iter()
        .filter(|b| b.at <= cut)
        .map(|b| {
            if b.is_zip() {
                Source::Zip { at: b.at, path: root.join(crate::hosting::backup::DIR).join(&b.name), world: None }
            } else {
                Source::Snapshot { at: b.at, name: b.name }
            }
        })
        .collect();
    let worlds = worlds(root);
    for m in crate::backupmods::detect(root) {
        for f in m.files {
            let at = f.modified.max(0) as u64;
            if at > cut || !f.restorable() {
                continue;
            }
            // Zips are filed under the world's name; single-player worlds sit in saves/.
            let Some(name) = crate::backupmods::world_of(&f) else { continue };
            let Some(world) = worlds.iter().find(|w| w.strip_prefix("saves/").unwrap_or(w) == name).cloned() else {
                continue;
            };
            let Some(prefix) = fs::File::open(&f.path).ok().and_then(|f| zip::ZipArchive::new(f).ok()).and_then(|mut z| crate::backupmods::world_prefix(&mut z)) else { continue };
            out.push(Source::Zip { at, path: f.path, world: Some((world, prefix)) });
        }
    }
    out.sort_by_key(|s| std::cmp::Reverse(s.at()));
    out
}

/// Repairs what it can of `s.damaged`; returns how many places.
fn repair(root: &Path, s: &mut State, sources: &[Source]) -> usize {
    let kept = s.kept.clone().unwrap_or_else(|| format!(".hopper-backups/before-restore/power-cut-{}", crate::time::now()));
    let mut by_file: BTreeMap<String, Vec<Damage>> = BTreeMap::new();
    for d in std::mem::take(&mut s.damaged) {
        by_file.entry(d.file.clone()).or_default().push(d);
    }
    let mut done = 0;
    for (file, places) in by_file {
        let copies: Vec<(Damage, Option<(u64, Copy)>)> =
            places.into_iter().map(|d| { let c = sources.iter().find_map(|src| src.good_copy(root, &d).map(|c| (src.at(), c))); (d, c) }).collect();
        if copies.iter().all(|c| c.1.is_none()) {
            s.damaged.extend(copies.into_iter().map(|c| c.0));
            continue;
        }
        match write_fix(root, &kept, &file, &copies) {
            Ok(()) => {
                for (d, c) in copies {
                    match c {
                        Some((at, _)) => {
                            // Named by the oldest backup used.
                            s.fixed_from = Some(s.fixed_from.map_or(at, |f| f.min(at)));
                            s.fixed.push(d);
                            done += 1;
                        }
                        None => s.damaged.push(d),
                    }
                }
            }
            Err(e) => {
                log::warn!("repairing {file} in {}: {e:#}", root.display());
                s.damaged.extend(copies.into_iter().map(|c| c.0));
            }
        }
    }
    if done > 0 {
        s.kept = Some(kept.clone());
        s.can_undo = true;
        let note = format!("Fixed {done} damaged {} from a backup. The damaged files are in {kept}.", if done == 1 { "place" } else { "places" });
        let _ = crate::actor::note_backup(root, crate::actor::Did::Restored, "Power cut fix", &note, &crate::actor::Who::you());
    }
    done
}

/// Keeps the damaged file, then writes it with the good copies in.
fn write_fix(root: &Path, kept: &str, file: &str, copies: &[(Damage, Option<(u64, Copy)>)]) -> anyhow::Result<()> {
    let path = root.join(file);
    let keep = root.join(kept).join(file);
    if let Some(dir) = keep.parent() {
        fs::create_dir_all(dir)?;
    }
    if !keep.exists() {
        fs::copy(&path, &keep)?;
    }
    let mut data = fs::read(&path)?;
    for (d, copy) in copies {
        match (d.chunk, copy) {
            (_, Some((_, Copy::File(bytes)))) => data = bytes.clone(),
            (Some(pos), Some((_, Copy::Chunk(rec)))) => {
                let i = slot(pos) * 4;
                let Some((raw, mcc)) = rec else {
                    data[i..i + 4].fill(0);
                    continue;
                };
                // Added at the end: no other chunk's space is touched.
                data.resize(data.len().div_ceil(SECTOR) * SECTOR, 0);
                let at = data.len() / SECTOR;
                let sectors = raw.len().div_ceil(SECTOR);
                anyhow::ensure!(at < (1 << 24) && sectors <= 255, "the region file is too big");
                data.extend_from_slice(raw);
                data.resize((at + sectors) * SECTOR, 0);
                data[i..i + 4].copy_from_slice(&(((at as u32) << 8) | sectors as u32).to_be_bytes());
                if let Some(m) = mcc {
                    crate::hosting::chunkstore::write_durable(&mcc_path(&path, pos), m)?;
                }
            }
            _ => {}
        }
    }
    crate::hosting::chunkstore::write_durable(&path, &data)
}

#[cfg(test)]
mod tests;
