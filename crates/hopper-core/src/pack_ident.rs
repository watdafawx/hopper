//! Which project a loose pack file is (resource packs, shaders, data packs
//! in folders that keep no records: Paxi's, Global Packs', a world's
//! `datapacks/`), found on CurseForge and Modrinth and remembered on disk.
//!
//! A file is looked up once: answers are kept by the file's content (sha1
//! and size), so a restart, a copy in another folder or another instance
//! answers at once. Each path's hash is kept by size and modified time too,
//! so a file that didn't change isn't read again. Misses are asked again
//! after a few days (a pack may have been uploaded since).
//!
//! Lookups come back in small batches, CurseForge and Modrinth asked side
//! by side, so the list fills in as answers land instead of after the
//! slowest one; the name search for files neither site knows by hash runs
//! last, a few at a time.

use crate::cf;
use crate::instance_ops::PackMatch;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Files hashed and asked about together: small enough that the first rows
/// fill in quickly, big enough that a large folder takes few requests.
pub const BATCH: usize = 32;
/// Files read at once. Each is read whole, so even a hard disk copes with
/// a few streams; more buys nothing on hashing-bound NVMe either.
const HASH_THREADS: usize = 3;
/// Name searches at once (each asks both sites for two kinds at once).
const SEARCH_THREADS: usize = 3;
/// A miss is asked again after this long.
const MISS_TTL: Duration = Duration::from_secs(3 * 24 * 3600);
/// A hit's name, author and icon are refreshed after this long.
const HIT_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
/// A path not seen for this long drops out of the hash index.
const PATH_TTL: Duration = Duration::from_secs(90 * 24 * 3600);

/// The two sites, so tests can stand in for them.
pub trait Sites: Sync {
    /// CurseForge fingerprint → (project id, file).
    fn cf_fingerprints(&self, fps: &[u32]) -> Result<HashMap<u32, (u64, cf::File)>>;
    /// Modrinth sha1 → (project id, file).
    fn mr_hashes(&self, shas: &[String]) -> Result<HashMap<String, (String, cf::File)>>;
    fn cf_projects(&self, ids: &[u64]) -> Result<Vec<cf::Mod>>;
    /// Modrinth projects as [`cf::Mod`]s, `modrinth` set to their id.
    fn mr_projects(&self, ids: &[String]) -> Result<Vec<cf::Mod>>;
    /// A file the hashes didn't find, looked for by its name. `Err` when a
    /// site didn't answer (the miss isn't kept then).
    fn by_name(&self, path: &Path, class: u32) -> Result<Option<PackMatch>>;
}

/// The real sites.
pub struct Online;

/// One more try after a timeout or a server error, a moment later.
fn retry<T>(f: impl Fn() -> Result<T>) -> Result<T> {
    match f() {
        Err(e) if cf::is_transient(&e) => {
            log::warn!("pack lookup: retrying after {e:#}");
            std::thread::sleep(Duration::from_secs(1));
            f()
        }
        r => r,
    }
}

impl Sites for Online {
    fn cf_fingerprints(&self, fps: &[u32]) -> Result<HashMap<u32, (u64, cf::File)>> {
        Ok(retry(|| cf::match_fingerprints(fps))?
            .into_iter()
            .map(|m| (m.file.file_fingerprint as u32, (m.id, m.file)))
            .collect())
    }

    fn mr_hashes(&self, shas: &[String]) -> Result<HashMap<String, (String, cf::File)>> {
        Ok(crate::modrinth::versions_by_sha1(shas)?
            .into_iter()
            .map(|(sha, v)| (sha, (v.project_id.clone(), crate::modrinth::version_to_file(&v))))
            .collect())
    }

    fn cf_projects(&self, ids: &[u64]) -> Result<Vec<cf::Mod>> {
        retry(|| cf::get_mods(ids))
    }

    fn mr_projects(&self, ids: &[String]) -> Result<Vec<cf::Mod>> {
        crate::modrinth::projects_with_authors(ids)
    }

    fn by_name(&self, path: &Path, class: u32) -> Result<Option<PackMatch>> {
        crate::instance_ops::pack_by_name(path, class)
    }
}

/// A path's hash, valid while its size and modified time hold.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Stamp {
    size: u64,
    mtime: i64,
    sha1: String,
    fp: u32,
    /// When the path was last looked at (unix seconds), to drop old ones.
    seen: i64,
}

/// What a file (by content) was found to be.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Known {
    /// `None`: neither site has it.
    hit: Option<Hit>,
    /// When it was asked (unix seconds).
    at: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Hit {
    project: cf::Mod,
    /// Modrinth's project id ([`cf::Mod::modrinth`] isn't saved by serde).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mr_project: Option<String>,
    file: Option<cf::File>,
    /// The Modrinth file's (project, version, sha1), for the same reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mr_file: Option<(String, String, String)>,
}

impl Hit {
    fn of(m: &PackMatch) -> Self {
        Self {
            project: m.project.clone(),
            mr_project: m.project.modrinth.clone(),
            file: m.file.clone(),
            mr_file: m
                .file
                .as_ref()
                .and_then(|f| f.modrinth.as_ref())
                .map(|r| (r.project_id.clone(), r.version_id.clone(), r.sha1.clone())),
        }
    }

    fn to_match(&self) -> PackMatch {
        let mut project = self.project.clone();
        project.modrinth = self.mr_project.clone();
        let mut file = self.file.clone();
        if let (Some(f), Some((p, v, s))) = (file.as_mut(), &self.mr_file) {
            f.modrinth = Some(crate::modrinth::MrFile {
                project_id: p.clone(),
                version_id: v.clone(),
                sha1: s.clone(),
                ..Default::default()
            });
        }
        PackMatch { project, file }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Disk {
    /// Path → its hash.
    #[serde(default)]
    paths: HashMap<String, Stamp>,
    /// "sha1:size" (or "name:<file name>" for a folder) → the answer.
    #[serde(default)]
    known: HashMap<String, Known>,
}

/// The answers, in memory and (unless made for a test) on disk.
pub struct Cache {
    file: Option<PathBuf>,
    disk: Mutex<Option<Disk>>,
}

impl Cache {
    /// Kept at `file` (read on first use).
    pub fn at(file: Option<PathBuf>) -> Self {
        Self { file, disk: Mutex::new(None) }
    }

    fn with<T>(&self, f: impl FnOnce(&mut Disk) -> T) -> T {
        let mut g = self.disk.lock().unwrap_or_else(|e| e.into_inner());
        let d = g.get_or_insert_with(|| {
            self.file
                .as_ref()
                .and_then(|p| std::fs::read(p).ok())
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default()
        });
        f(d)
    }

    /// The project the file at `path` was found to be, from what's kept
    /// only: no hashing, no asking. A file not looked up yet, changed since
    /// or that neither site has gives `None`. An old answer still counts:
    /// a file doesn't stop being a project because the answer is old.
    pub fn known_project(&self, path: &Path) -> Option<u64> {
        self.known_match(path).map(|m| m.project.id)
    }

    /// [`Cache::known_project`] with the project itself (name, site, page),
    /// and the file when it was found by its hash.
    pub fn known_match(&self, path: &Path) -> Option<PackMatch> {
        let key = match stat(path) {
            Some((size, mtime)) => {
                let k = path_key(path);
                self.with(|d| {
                    d.paths.get(&k).filter(|s| s.size == size && s.mtime == mtime).map(|s| content_key(&s.sha1, size))
                })?
            }
            None if path.is_dir() => name_key(path),
            None => return None,
        };
        self.with(|d| match d.known.get(&key)?.hit.as_ref() {
            Some(h) => Some(h.to_match()),
            None => d.known.get(&file_name_key(&key, path))?.hit.as_ref().map(Hit::to_match),
        })
        .filter(|m| m.project.id != 0)
    }

    fn save(&self) {
        let Some(file) = &self.file else { return };
        let bytes = self.with(|d| {
            let old = now() - PATH_TTL.as_secs() as i64;
            d.paths.retain(|_, s| s.seen >= old);
            serde_json::to_vec(d).ok()
        });
        if let Some(b) = bytes {
            if let Some(dir) = file.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Err(e) = crate::instances::write_atomic(file, &b) {
                log::warn!("pack lookup: saving {}: {e:#}", file.display());
            }
        }
    }
}

/// The cache Hopper uses (`cache/pack-ident.json`).
pub fn cache() -> &'static Cache {
    static C: std::sync::OnceLock<Cache> = std::sync::OnceLock::new();
    C.get_or_init(|| Cache::at(crate::paths::dirs().map(|d| d.cache_dir().join("pack-ident.json"))))
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn content_key(sha1: &str, size: u64) -> String {
    format!("{sha1}:{size}")
}

/// A folder pack has no single file to hash: its answer is by name.
fn name_key(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    format!("name:{}", name.trim_end_matches(".disabled"))
}

fn stat(path: &Path) -> Option<(u64, i64)> {
    let md = std::fs::metadata(path).ok()?;
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos() as i64);
    md.is_file().then_some((md.len(), mtime))
}

/// A path's key for the index: the same file switched off is the same.
fn path_key(path: &Path) -> String {
    crate::instance_ops::enabled_path(path).to_string_lossy().to_lowercase()
}

/// One answer per path: `Some` a project, `None` neither site has it.
pub type Batch = Vec<(PathBuf, Option<PackMatch>)>;

/// What a run did, for the log and the probe.
#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub from_cache: usize,
    pub hashed: usize,
    pub hash_ms: u128,
    pub requests: usize,
    pub by_name: usize,
    pub first_ms: Option<u128>,
    pub total_ms: u128,
}

/// Finds which projects `paths` are, calling `emit` with each batch of
/// answers as it lands (cached ones first). Blocking: run it off the UI
/// thread. Returns false when a site didn't answer: the files it didn't
/// find aren't in any batch then, to be asked again next time.
pub fn identify(
    paths: &[PathBuf],
    class: u32,
    sites: &dyn Sites,
    cache: &Cache,
    emit: &(dyn Fn(Batch) + Sync),
) -> (bool, Stats) {
    let t0 = std::time::Instant::now();
    let mut stats = Stats::default();
    let first = Mutex::new(None::<u128>);
    let emit = |b: Batch| {
        if b.is_empty() {
            return;
        }
        first.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert(t0.elapsed().as_millis());
        emit(b);
    };
    let at = now();
    // Packs added from GitHub or a link are known on this PC already.
    let from_sources = crate::sources::packs::identify(paths);
    emit(
        from_sources
            .iter()
            .map(|(p, (project, file))| (p.clone(), Some(PackMatch { project: project.clone(), file: Some(file.clone()) })))
            .collect(),
    );

    // Answers already on disk; the rest to hash (files) or search (folders).
    let mut cached = Batch::new();
    let mut to_hash: Vec<(PathBuf, u64, i64)> = Vec::new();
    // Files neither site knows by hash, and folders: (path, its name key).
    let mut missed: Vec<(PathBuf, String)> = Vec::new();
    cache.with(|d| {
        for p in paths.iter().filter(|p| !from_sources.contains_key(*p)) {
            let Some((size, mtime)) = stat(p) else {
                if p.is_dir() {
                    match fresh(d.known.get(&name_key(p)), at) {
                        Some(k) => cached.push((p.clone(), k.hit.as_ref().map(Hit::to_match))),
                        None => missed.push((p.clone(), name_key(p))),
                    }
                }
                continue;
            };
            let stamp = d.paths.get_mut(&path_key(p)).filter(|s| s.size == size && s.mtime == mtime);
            let Some(s) = stamp else {
                to_hash.push((p.clone(), size, mtime));
                continue;
            };
            s.seen = at;
            let key = content_key(&s.sha1, size);
            match cached_file(d, &key, p, at) {
                Cached::Answer(m) => cached.push((p.clone(), m)),
                Cached::Name => missed.push((p.clone(), file_name_key(&key, p))),
                Cached::Hash => to_hash.push((p.clone(), size, mtime)),
            }
        }
    });
    stats.from_cache = cached.len();
    emit(cached);

    let mut answered = true;
    let mut requests = 0;
    for chunk in to_hash.chunks(BATCH) {
        let th = std::time::Instant::now();
        let hashed = hash_all(chunk);
        stats.hash_ms += th.elapsed().as_millis();
        stats.hashed += hashed.len();
        // The same content seen elsewhere (a copy in Paxi, another
        // instance) answers without asking.
        let mut known = Batch::new();
        let mut files: Vec<(PathBuf, String, u32, String)> = Vec::new();
        cache.with(|d| {
            for (p, size, mtime, sha1, fp) in hashed {
                d.paths.insert(path_key(&p), Stamp { size, mtime, sha1: sha1.clone(), fp, seen: at });
                let key = content_key(&sha1, size);
                match cached_file(d, &key, &p, at) {
                    Cached::Answer(m) => known.push((p, m)),
                    Cached::Name => {
                        let k = file_name_key(&key, &p);
                        missed.push((p, k));
                    }
                    Cached::Hash => files.push((p, sha1, fp, key)),
                }
            }
        });
        stats.from_cache += known.len();
        emit(known);
        let (ok, n, found) = look_up_hashes(&files, sites);
        requests += n;
        answered &= ok;
        let mut batch = Batch::new();
        cache.with(|d| {
            for (p, _, _, key) in &files {
                match found.get(p) {
                    Some(m) => {
                        // A Modrinth project whose team didn't load is shown
                        // without its author now and asked again next time.
                        if !(m.project.modrinth.is_some() && m.project.authors.is_empty()) {
                            d.known.insert(key.clone(), Known { hit: Some(Hit::of(m)), at });
                        }
                        batch.push((p.clone(), Some(m.clone())));
                    }
                    None => {
                        // Neither has this content: only its name is left to
                        // try (kept apart, as copies may be named differently).
                        if ok {
                            d.known.insert(key.clone(), Known { hit: None, at });
                        }
                        missed.push((p.clone(), file_name_key(key, p)));
                    }
                }
            }
        });
        emit(batch);
    }

    // Then by name, a few at a time, each answer shown as it lands.
    let work = missed;
    stats.by_name = work.len();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let all_answered = std::sync::atomic::AtomicBool::new(true);
    std::thread::scope(|s| {
        for _ in 0..SEARCH_THREADS.min(work.len()) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some((p, key)) = work.get(i) else { break };
                match sites.by_name(p, class) {
                    Ok(hit) => {
                        cache.with(|d| d.known.insert(key.clone(), Known { hit: hit.as_ref().map(Hit::of), at }));
                        emit(vec![(p.clone(), hit)]);
                    }
                    Err(e) => {
                        log::info!("pack lookup: {} by name: {e:#}", p.display());
                        all_answered.store(false, std::sync::atomic::Ordering::Relaxed);
                    }
                }
            });
        }
    });
    answered &= all_answered.load(std::sync::atomic::Ordering::Relaxed);
    cache.save();
    stats.requests = requests;
    stats.first_ms = *first.lock().unwrap_or_else(|e| e.into_inner());
    stats.total_ms = t0.elapsed().as_millis();
    (answered, stats)
}

/// What the cache says of a file.
enum Cached {
    Answer(Option<PackMatch>),
    /// Neither site has its content: its name is left to search.
    Name,
    Hash,
}

/// A file's answer by its content, else (both sites missed its hash) the
/// search for its name, else what's left to ask.
fn cached_file(d: &Disk, key: &str, path: &Path, at: i64) -> Cached {
    match fresh(d.known.get(key), at) {
        Some(Known { hit: Some(h), .. }) => Cached::Answer(Some(h.to_match())),
        Some(_) => match fresh(d.known.get(&file_name_key(key, path)), at) {
            Some(k) => Cached::Answer(k.hit.as_ref().map(Hit::to_match)),
            None => Cached::Name,
        },
        None => Cached::Hash,
    }
}

/// A name search's answer for a file depends on its name as well as its
/// content (two copies of a home-made zip can be named anything).
fn file_name_key(content: &str, path: &Path) -> String {
    format!("{content}|{}", name_key(path))
}

/// The cached answer, while it's fresh.
fn fresh(k: Option<&Known>, now: i64) -> Option<&Known> {
    let ttl = |k: &Known| if k.hit.is_some() { HIT_TTL } else { MISS_TTL };
    k.filter(|k| now - k.at < ttl(k).as_secs() as i64)
}

/// (path, size, mtime, sha1, CurseForge fingerprint), a few files at once.
fn hash_all(files: &[(PathBuf, u64, i64)]) -> Vec<(PathBuf, u64, i64, String, u32)> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let out = Mutex::new(Vec::with_capacity(files.len()));
    std::thread::scope(|s| {
        for _ in 0..HASH_THREADS.min(files.len()) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some((p, size, mtime)) = files.get(i) else { break };
                let Ok(bytes) = std::fs::read(p) else { continue };
                let h = (p.clone(), *size, *mtime, crate::modrinth::sha1(&bytes), cf::fingerprint(&bytes));
                out.lock().unwrap_or_else(|e| e.into_inner()).push(h);
            });
        }
    });
    let mut v = out.into_inner().unwrap_or_else(|e| e.into_inner());
    // In the order given, so batches read top to bottom.
    let order: HashMap<&PathBuf, usize> = files.iter().enumerate().map(|(i, f)| (&f.0, i)).collect();
    v.sort_by_key(|h| order.get(&h.0).copied().unwrap_or(usize::MAX));
    v
}

/// One batch of hashed files asked of both sites side by side, then both
/// sites' projects side by side. CurseForge's answer wins a file both know
/// (its update check and download are the ones the rest of Hopper uses).
/// Returns (both answered, requests made, path → match).
fn look_up_hashes(files: &[(PathBuf, String, u32, String)], sites: &dyn Sites) -> (bool, usize, HashMap<PathBuf, PackMatch>) {
    if files.is_empty() {
        return (true, 0, HashMap::new());
    }
    let mut fps: Vec<u32> = files.iter().map(|f| f.2).collect();
    fps.sort_unstable();
    fps.dedup();
    let mut shas: Vec<String> = files.iter().map(|f| f.1.clone()).collect();
    shas.sort_unstable();
    shas.dedup();
    let (cf_r, mr_r) = std::thread::scope(|s| {
        let c = s.spawn(|| sites.cf_fingerprints(&fps));
        let m = sites.mr_hashes(&shas);
        (c.join().unwrap_or_else(|_| Err(anyhow::anyhow!("lookup thread failed"))), m)
    });
    let mut answered = true;
    let cf_hits = cf_r.unwrap_or_else(|e| {
        log::info!("pack lookup: CurseForge fingerprints: {e:#}");
        answered = false;
        HashMap::new()
    });
    let mr_hits = mr_r.unwrap_or_else(|e| {
        log::info!("pack lookup: Modrinth hashes: {e:#}");
        answered = false;
        HashMap::new()
    });
    let mut cf_ids: Vec<u64> = Vec::new();
    let mut mr_ids: Vec<String> = Vec::new();
    for (_, sha, fp, _) in files {
        match (cf_hits.get(fp), mr_hits.get(sha)) {
            (Some((id, _)), _) => cf_ids.push(*id),
            (None, Some((id, _))) => mr_ids.push(id.clone()),
            _ => {}
        }
    }
    cf_ids.sort_unstable();
    cf_ids.dedup();
    mr_ids.sort_unstable();
    mr_ids.dedup();
    let mut requests = 2 + usize::from(!cf_ids.is_empty()) + usize::from(!mr_ids.is_empty());
    let (cf_p, mr_p) = std::thread::scope(|s| {
        let c = s.spawn(|| if cf_ids.is_empty() { Ok(Vec::new()) } else { sites.cf_projects(&cf_ids) });
        let m = if mr_ids.is_empty() { Ok(Vec::new()) } else { sites.mr_projects(&mr_ids) };
        (c.join().unwrap_or_else(|_| Err(anyhow::anyhow!("lookup thread failed"))), m)
    });
    // A project that didn't load: its file falls back to the other site's
    // answer, else stays unknown for now (not remembered as a miss).
    let cf_p = cf_p.unwrap_or_else(|e| {
        log::info!("pack lookup: CurseForge projects: {e:#}");
        answered = false;
        Vec::new()
    });
    let mut mr_p = mr_p.unwrap_or_else(|e| {
        log::info!("pack lookup: Modrinth projects: {e:#}");
        answered = false;
        Vec::new()
    });
    let mut out = HashMap::new();
    let mut need_mr: HashSet<String> = HashSet::new();
    for (p, sha, fp, _) in files {
        let cf = cf_hits
            .get(fp)
            .and_then(|(id, f)| cf_p.iter().find(|m| m.id == *id).map(|m| PackMatch { project: m.clone(), file: Some(f.clone()) }));
        let mr = || {
            mr_hits.get(sha).and_then(|(id, f)| {
                mr_p.iter()
                    .find(|m| m.modrinth.as_deref() == Some(id.as_str()))
                    .map(|m| PackMatch { project: m.clone(), file: Some(f.clone()) })
            })
        };
        match cf.or_else(mr) {
            Some(m) => {
                out.insert(p.clone(), m);
            }
            None => {
                if let Some((id, _)) = mr_hits.get(sha).filter(|_| cf_hits.contains_key(fp)) {
                    need_mr.insert(id.clone());
                }
            }
        }
    }
    // CurseForge knew the file but its project didn't load: Modrinth's
    // project, when Modrinth knows the file too.
    let need: Vec<String> = need_mr.into_iter().filter(|id| !mr_p.iter().any(|m| m.modrinth.as_deref() == Some(id))).collect();
    if !need.is_empty() {
        requests += 1;
        if let Ok(more) = sites.mr_projects(&need) {
            mr_p.extend(more);
            let left: Vec<_> = files.iter().filter(|f| !out.contains_key(&f.0)).collect();
            for (p, sha, _, _) in left {
                if let Some((id, f)) = mr_hits.get(sha)
                    && let Some(m) = mr_p.iter().find(|m| m.modrinth.as_deref() == Some(id.as_str()))
                {
                    out.insert(p.clone(), PackMatch { project: m.clone(), file: Some(f.clone()) });
                }
            }
        }
    }
    (answered, requests, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Two fake sites: CurseForge knows `cf`'s fingerprints, Modrinth
    /// `mr`'s sha1s, the name search `names`. Counts calls.
    #[derive(Default)]
    struct Fake {
        cf: HashMap<u32, u64>,
        mr: HashMap<String, String>,
        names: HashMap<String, u64>,
        cf_down: bool,
        calls: AtomicUsize,
        fp_calls: AtomicUsize,
        name_calls: AtomicUsize,
    }

    fn project(id: u64, name: &str) -> cf::Mod {
        cf::Mod { id, name: name.into(), slug: name.to_lowercase(), ..Default::default() }
    }

    impl Sites for Fake {
        fn cf_fingerprints(&self, fps: &[u32]) -> Result<HashMap<u32, (u64, cf::File)>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.fp_calls.fetch_add(1, Ordering::SeqCst);
            anyhow::ensure!(!self.cf_down, "CurseForge down");
            Ok(fps
                .iter()
                .filter_map(|fp| self.cf.get(fp).map(|id| (*fp, (*id, cf::File { id: *id * 10, mod_id: *id, ..Default::default() }))))
                .collect())
        }
        fn mr_hashes(&self, shas: &[String]) -> Result<HashMap<String, (String, cf::File)>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(shas
                .iter()
                .filter_map(|s| {
                    self.mr.get(s).map(|id| {
                        let f = cf::File {
                            id: 7,
                            modrinth: Some(crate::modrinth::MrFile { project_id: id.clone(), version_id: "v1".into(), sha1: s.clone(), ..Default::default() }),
                            ..Default::default()
                        };
                        (s.clone(), (id.clone(), f))
                    })
                })
                .collect())
        }
        fn cf_projects(&self, ids: &[u64]) -> Result<Vec<cf::Mod>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            anyhow::ensure!(!self.cf_down, "CurseForge down");
            Ok(ids.iter().map(|id| project(*id, &format!("CF {id}"))).collect())
        }
        fn mr_projects(&self, ids: &[String]) -> Result<Vec<cf::Mod>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(ids
                .iter()
                .map(|id| cf::Mod {
                    modrinth: Some(id.clone()),
                    authors: vec![cf::Author { name: "someone".into(), ..Default::default() }],
                    ..project(crate::modrinth::num_id(id), &format!("MR {id}"))
                })
                .collect())
        }
        fn by_name(&self, path: &Path, _: u32) -> Result<Option<PackMatch>> {
            self.name_calls.fetch_add(1, Ordering::SeqCst);
            let n = path.file_name().unwrap().to_string_lossy().to_string();
            Ok(self.names.get(&n).map(|id| PackMatch { project: project(*id, &n), file: None }))
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hopper-pack-ident-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn write(dir: &Path, name: &str, body: &str) -> (PathBuf, String, u32) {
        let p = dir.join(name);
        std::fs::write(&p, body).unwrap();
        (p, crate::modrinth::sha1(body.as_bytes()), cf::fingerprint(body.as_bytes()))
    }

    fn run(paths: &[PathBuf], sites: &Fake, cache: &Cache) -> (bool, Vec<Batch>) {
        let got = Mutex::new(Vec::new());
        let (ok, _) = identify(paths, cf::CLASS_RESOURCE_PACKS, sites, cache, &|b| got.lock().unwrap().push(b));
        (ok, got.into_inner().unwrap())
    }

    fn flat(b: &[Batch]) -> HashMap<PathBuf, Option<String>> {
        b.iter().flatten().map(|(p, m)| (p.clone(), m.as_ref().map(|m| m.project.name.clone()))).collect()
    }

    #[test]
    fn both_sites_merge_curseforge_first_then_names() {
        let d = scratch("merge");
        let (a, _, a_fp) = write(&d, "a.zip", "alpha");
        let (b, b_sha, _) = write(&d, "b.zip", "beta");
        let (both, both_sha, both_fp) = write(&d, "both.zip", "both");
        let (named, _, _) = write(&d, "Named Pack.zip", "repacked");
        let (mine, _, _) = write(&d, "mine.zip", "mine");
        let sites = Fake {
            cf: [(a_fp, 1), (both_fp, 3)].into(),
            mr: [(b_sha, "mrB".to_string()), (both_sha, "mrBoth".to_string())].into(),
            names: [("Named Pack.zip".to_string(), 9)].into(),
            ..Default::default()
        };
        let cache = Cache::at(None);
        let (ok, batches) = run(&[a.clone(), b.clone(), both.clone(), named.clone(), mine.clone()], &sites, &cache);
        assert!(ok);
        let f = flat(&batches);
        assert_eq!(f[&a].as_deref(), Some("CF 1"));
        assert_eq!(f[&b].as_deref(), Some("MR mrB"));
        assert_eq!(f[&both].as_deref(), Some("CF 3"), "CurseForge wins a file both know");
        assert_eq!(f[&named].as_deref(), Some("Named Pack.zip"));
        assert_eq!(f[&mine], None, "neither site: a definite miss");
        // Only the two hash misses are searched by name.
        assert_eq!(sites.name_calls.load(Ordering::SeqCst), 2);
        // A Modrinth match keeps its Modrinth identity.
        let m = batches.iter().flatten().find(|(p, _)| *p == b).unwrap().1.clone().unwrap();
        assert_eq!(m.project.modrinth.as_deref(), Some("mrB"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn answers_persist_by_content_across_restarts() {
        let d = scratch("persist");
        let file = d.join("cache").join("pack-ident.json");
        let (a, a_sha, a_fp) = write(&d, "a.zip", "alpha");
        let (b, b_sha, _) = write(&d, "b.zip", "beta");
        let (mine, _, _) = write(&d, "mine.zip", "mine");
        let sites = Fake { cf: [(a_fp, 1)].into(), mr: [(b_sha.clone(), "mrB".to_string())].into(), ..Default::default() };
        run(&[a.clone(), b.clone(), mine.clone()], &sites, &Cache::at(Some(file.clone())));
        let calls = sites.calls.load(Ordering::SeqCst);
        assert!(calls > 0);

        // "Restart": a new cache read from disk answers everything, misses
        // too, with no requests, Modrinth identity intact.
        let (ok, batches) = run(&[a.clone(), b.clone(), mine.clone()], &sites, &Cache::at(Some(file.clone())));
        assert!(ok);
        assert_eq!(sites.calls.load(Ordering::SeqCst), calls, "no lookups after a restart");
        assert_eq!(sites.name_calls.load(Ordering::SeqCst), 1, "the miss isn't searched again");
        assert_eq!(batches.len(), 1, "all from the cache, in one batch");
        let f = flat(&batches);
        assert_eq!(f[&a].as_deref(), Some("CF 1"));
        assert_eq!(f[&mine], None);
        let m = batches[0].iter().find(|(p, _)| *p == b).unwrap().1.clone().unwrap();
        assert_eq!(m.project.modrinth.as_deref(), Some("mrB"));
        assert_eq!(m.file.unwrap().modrinth.unwrap().sha1, b_sha);

        // The same content elsewhere (a copy in Paxi) is known by its hash:
        // read once, never asked.
        let copy = d.join("copy-of-a.zip");
        std::fs::copy(&a, &copy).unwrap();
        let (_, batches) = run(std::slice::from_ref(&copy), &sites, &Cache::at(Some(file.clone())));
        assert_eq!(sites.calls.load(Ordering::SeqCst), calls);
        assert_eq!(flat(&batches)[&copy].as_deref(), Some("CF 1"));

        // A changed file (new content) is asked about.
        std::fs::write(&a, "alpha 2").unwrap();
        let _ = a_sha;
        run(std::slice::from_ref(&a), &sites, &Cache::at(Some(file.clone())));
        assert!(sites.calls.load(Ordering::SeqCst) > calls);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// What's kept answers "which project is this file" with no hashing or
    /// asking: switched off too; a miss, a file never looked up or one
    /// changed since gives nothing.
    #[test]
    fn known_project_reads_only_whats_kept() {
        let d = scratch("known");
        let (a, _, a_fp) = write(&d, "a.zip", "alpha");
        let (mine, _, _) = write(&d, "mine.zip", "mine");
        let (later, _, _) = write(&d, "later.zip", "later");
        let sites = Fake { cf: [(a_fp, 1)].into(), ..Default::default() };
        let cache = Cache::at(None);
        run(&[a.clone(), mine.clone()], &sites, &cache);
        let calls = sites.calls.load(Ordering::SeqCst);
        assert_eq!(cache.known_project(&a), Some(1));
        let m = cache.known_match(&a).expect("project kept");
        assert_eq!((m.project.id, m.project.modrinth.is_none()), (1, true));
        assert!(cache.known_match(&mine).is_none());
        assert_eq!(cache.known_project(&mine), None);
        assert_eq!(cache.known_project(&later), None);
        let off = d.join("a.zip.disabled");
        std::fs::rename(&a, &off).unwrap();
        assert_eq!(cache.known_project(&off), Some(1));
        std::fs::write(&off, "alpha 2").unwrap();
        assert_eq!(cache.known_project(&off), None);
        assert_eq!(sites.calls.load(Ordering::SeqCst), calls, "nothing asked");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_site_down_keeps_no_misses() {
        let d = scratch("down");
        let (a, a_sha, _) = write(&d, "a.zip", "alpha");
        let (b, _, _) = write(&d, "b.zip", "beta");
        let sites = Fake { cf_down: true, mr: [(a_sha, "mrA".to_string())].into(), ..Default::default() };
        let cache = Cache::at(None);
        let (ok, batches) = run(&[a.clone(), b.clone()], &sites, &cache);
        assert!(!ok);
        // Modrinth's answer still shows; the miss is shown as a miss only by
        // the name search (which answered), never remembered from the hash
        // step alone.
        assert_eq!(flat(&batches)[&a].as_deref(), Some("MR mrA"));
        // Back up: b is asked again (its hash answer wasn't complete).
        let sites2 = Fake { ..Default::default() };
        let (ok, _) = run(&[a.clone(), b.clone()], &sites2, &cache);
        assert!(ok);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn results_come_in_batches_of_at_most_batch() {
        let d = scratch("batches");
        let mut paths = Vec::new();
        let mut cf_map = HashMap::new();
        for i in 0..(BATCH * 2 + 5) {
            let (p, _, fp) = write(&d, &format!("p{i}.zip"), &format!("pack {i}"));
            cf_map.insert(fp, i as u64 + 1);
            paths.push(p);
        }
        let sites = Fake { cf: cf_map, ..Default::default() };
        let (ok, batches) = run(&paths, &sites, &Cache::at(None));
        assert!(ok);
        assert_eq!(batches.len(), 3, "one emit per batch of {BATCH}");
        assert!(batches.iter().all(|b| b.len() <= BATCH));
        assert_eq!(batches.iter().map(Vec::len).sum::<usize>(), paths.len());
        // One fingerprint request per batch, not per file.
        assert_eq!(sites.fp_calls.load(Ordering::SeqCst), 3);
        // The first batch is the first files listed.
        assert_eq!(batches[0][0].0, paths[0]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn same_content_other_names_keep_their_own_answers() {
        let d = scratch("names");
        let file = d.join("pack-ident.json");
        let (cool, _, _) = write(&d, "Cool Pack.zip", "home made");
        let (mine, _, _) = write(&d, "mine.zip", "home made");
        let sites = Fake { names: [("Cool Pack.zip".to_string(), 5)].into(), ..Default::default() };
        for _ in 0..2 {
            let (_, batches) = run(&[cool.clone(), mine.clone()], &sites, &Cache::at(Some(file.clone())));
            let f = flat(&batches);
            assert_eq!(f[&cool].as_deref(), Some("Cool Pack.zip"));
            assert_eq!(f[&mine], None);
        }
        // Each name searched once, then remembered.
        assert_eq!(sites.name_calls.load(Ordering::SeqCst), 2);
        assert_eq!(sites.fp_calls.load(Ordering::SeqCst), 1, "the content is asked about once");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn stale_misses_are_asked_again() {
        let k = Known { hit: None, at: 0 };
        assert!(fresh(Some(&k), MISS_TTL.as_secs() as i64 - 1).is_some());
        assert!(fresh(Some(&k), MISS_TTL.as_secs() as i64 + 1).is_none());
        let h = Known { hit: Some(Hit::default()), at: 0 };
        assert!(fresh(Some(&h), MISS_TTL.as_secs() as i64 + 1).is_some(), "hits last longer");
    }
}
