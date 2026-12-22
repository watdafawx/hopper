//! Deduplicated backups: files are cut into content-defined chunks (or 4×4
//! Anvil tiles for `.mca` region files), and each chunk is stored once under
//! its SHA-256 in `<backups>/store/packs/` (immutable ~32 MiB packfiles with
//! `.idx` indexes; legacy loose chunks in `store/chunks/` remain readable).
//!
//! Chunk boundaries for general files come from a rolling gear hash
//! (FastCDC-style), so an insert near the start of a file only changes the
//! chunks around it. Chunks are 64 KiB to 1 MiB, about 256 KiB on average.
//!
//! A stored chunk body is one format byte (`0` raw, `1` legacy deflate, `2`
//! zstd) followed by the payload. Snapshot manifests are stored zstd-compressed
//! as `store/snapshots/<name>.zst` (legacy `.json` manifests remain readable).
//!
//! Making a snapshot and cleaning up unused chunks take the same lock, so a
//! clean-up never removes a chunk a backup in progress just reused.

use super::anvil;
use anyhow::{Context as _, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

pub const STORE: &str = "store";
const CHUNKS: &str = "chunks";
const PACKS: &str = "packs";
const SNAPSHOTS: &str = "snapshots";
/// Snapshot names end in this; zips end in `.zip`.
pub const EXT: &str = ".snap";

const PACK_MAGIC: &[u8; 4] = b"HPK1";
const IDX_MAGIC: &[u8; 4] = b"HPI1";
const IDX_RECORD_LEN: usize = 32 + 8 + 4;
const PACK_TARGET: u64 = 32 << 20;
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

pub const ZSTD_LEVEL_GENERAL: i32 = 3;
pub const ZSTD_LEVEL_ANVIL: i32 = 6;

const MIN: usize = 64 << 10;
const AVG: usize = 256 << 10;
const MAX: usize = 1 << 20;
/// Harder to cut before the average size, easier after: sizes cluster
/// around it (FastCDC's normalized chunking).
const MASK_S: u64 = mask(20);
const MASK_L: u64 = mask(16);

const fn mask(bits: u32) -> u64 {
    ((1u64 << bits) - 1) << (64 - bits)
}

static GEAR: LazyLock<[u64; 256]> = LazyLock::new(|| {
    // splitmix64: a fixed table, the same on every machine, so the same
    // data always cuts the same way.
    let mut t = [0u64; 256];
    let mut s: u64 = 0x4f70_7065_7248_6f70;
    for v in &mut t {
        s = s.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = s;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        *v = z ^ (z >> 31);
    }
    t
});

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Writes `bytes` to `path` via a unique sibling temp file, fsyncing
/// (`sync_all`) before atomic rename so a power loss never leaves a
/// half-written file.
pub fn write_durable(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let parent = path.parent().context("path has no parent")?;
    fs::create_dir_all(parent)?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let fname = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    let tmp = parent.join(format!(".{fname}.tmp-{}-{seq}", std::process::id()));
    let res = (|| -> anyhow::Result<()> {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

/// The largest chunk [`next_cut`] makes.
pub const MAX_CHUNK: usize = MAX;

/// Where the next chunk of `buf` ends, cut exactly as backups cut files, so
/// a server moved between panels (design/multi-panel.md, A5) splits into
/// the same chunks its backups use. `buf` must hold at least
/// [`MAX_CHUNK`] bytes unless `eof` (nothing follows it).
pub fn next_cut(buf: &[u8], eof: bool) -> usize {
    if eof && buf.len() <= MIN { buf.len() } else { cut(buf) }
}

/// Where the first chunk of `data` ends.
fn cut(data: &[u8]) -> usize {
    let n = data.len().min(MAX);
    if n <= MIN {
        return n;
    }
    let gear = &*GEAR;
    let mut h: u64 = 0;
    let mid = AVG.min(n);
    let mut i = MIN;
    while i < mid {
        h = (h << 1).wrapping_add(gear[data[i] as usize]);
        if h & MASK_S == 0 {
            return i + 1;
        }
        i += 1;
    }
    while i < n {
        h = (h << 1).wrapping_add(gear[data[i] as usize]);
        if h & MASK_L == 0 {
            return i + 1;
        }
        i += 1;
    }
    n
}

/// How a file's chunks are encoded in the store.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileCodec {
    /// Concatenated FastCDC chunks of the raw file bytes.
    #[default]
    Raw,
    /// Anvil `.mca` region decomposed into canonical 4×4 spatial tiles.
    AnvilV1,
}

impl FileCodec {
    pub fn is_raw(&self) -> bool {
        matches!(self, FileCodec::Raw)
    }
}

/// One file in a snapshot.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileRef {
    pub path: String,
    pub size: u64,
    /// Modified time in Unix nanoseconds; with the size, how the next
    /// snapshot knows a file didn't change without reading it.
    #[serde(default)]
    pub mtime: u128,
    /// How `chunks` reconstruct this file (omitted when `Raw`).
    #[serde(default, skip_serializing_if = "FileCodec::is_raw")]
    pub codec: FileCodec,
    /// Chunk (or Anvil tile) SHA-256 hex hashes, in order.
    pub chunks: Vec<String>,
}

/// A file a restore put on the server that was not there before. Kept in the
/// "Before restoring" copy so undoing the restore can move it back out, but
/// only while it still looks the way the restore left it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddedFile {
    pub path: String,
    pub size: u64,
    pub mtime: u128,
}

/// A snapshot's manifest (`store/snapshots/<name>.zst`, or legacy `.json`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub v: u32,
    pub name: String,
    pub at: u64,
    pub scope: super::backup::Scope,
    pub kind: super::backup::Kind,
    #[serde(default)]
    pub note: String,
    /// Bytes of all files (what a restore writes).
    pub size: u64,
    /// Bytes this snapshot added to the store (compressed).
    #[serde(default)]
    pub added: u64,
    /// Order within a second (see `Backup::seq`).
    #[serde(default)]
    pub seq: u64,
    /// Protected from automatic pruning and accidental deletion.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// Health warnings recorded when this snapshot was made (empty = healthy).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// Files the restore this copy was made for added (see [`AddedFile`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub restore_added: Vec<AddedFile>,
    pub files: Vec<FileRef>,
}

/// Encodes a manifest as zstd-compressed JSON.
pub fn encode_manifest(m: &Manifest) -> anyhow::Result<Vec<u8>> {
    let json = serde_json::to_vec(m)?;
    Ok(zstd::bulk::compress(&json, ZSTD_LEVEL_GENERAL)?)
}

/// Decodes a manifest from either zstd-compressed JSON or legacy plain JSON.
pub fn decode_manifest(bytes: &[u8]) -> anyhow::Result<Manifest> {
    if bytes.starts_with(&ZSTD_MAGIC) {
        let plain = zstd::stream::decode_all(bytes).context("decompressing snapshot manifest")?;
        Ok(serde_json::from_slice(&plain)?)
    } else {
        Ok(serde_json::from_slice(bytes)?)
    }
}

fn locks() -> &'static Mutex<HashMap<PathBuf, Arc<Mutex<()>>>> {
    static L: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = LazyLock::new(Default::default);
    &L
}

#[derive(Clone)]
struct PackLoc {
    pack_id: Arc<str>,
    offset: u64,
    len: u32,
}

#[derive(Default)]
struct PackIndex {
    loaded_idxs: HashSet<String>,
    entries: HashMap<[u8; 32], PackLoc>,
}

fn pack_caches() -> &'static Mutex<HashMap<PathBuf, Arc<Mutex<PackIndex>>>> {
    static C: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<PackIndex>>>>> = LazyLock::new(Default::default);
    &C
}

/// A server's chunk store.
#[derive(Clone)]
pub struct Store {
    dir: PathBuf,
}

/// What putting one file in the store did.
pub struct Put {
    pub file: FileRef,
    /// Compressed bytes newly written.
    pub added: u64,
}

/// Output of compressing one file on a worker thread (before writing to a pack).
pub struct PreparedFile {
    pub file: FileRef,
    /// Newly compressed chunks `(hash_hex, hash_bytes, encoded_body)` not yet
    /// known to exist in the store.
    pub new_chunks: Vec<(String, [u8; 32], Vec<u8>)>,
}

pub fn hex(b: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push(H[(x >> 4) as usize] as char);
        s.push(H[(x & 15) as usize] as char);
    }
    s
}

pub fn parse_hash(h: &str) -> Option<[u8; 32]> {
    if h.len() != 64 {
        return None;
    }
    let b = h.as_bytes();
    let mut out = [0u8; 32];
    for i in 0..32 {
        let hi = hex_nibble(b[i * 2])?;
        let lo = hex_nibble(b[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_nibble(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    }
}

pub fn valid_hash(h: &str) -> bool {
    parse_hash(h).is_some()
}

pub fn mtime_of(m: &fs::Metadata) -> u128 {
    m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos())
}

/// Encodes one chunk with optional zstd compression at `level`. Falls back
/// to raw (`0`) if compression doesn't save at least ~3%.
pub fn encode_chunk(data: &[u8], zstd_level: Option<i32>) -> anyhow::Result<Vec<u8>> {
    let packed = match zstd_level {
        Some(lvl) if !data.is_empty() => {
            let z = zstd::bulk::compress(data, lvl)?;
            (z.len() + z.len() / 32 < data.len()).then_some(z)
        }
        _ => None,
    };
    let mut body = Vec::with_capacity(packed.as_ref().map_or(data.len(), Vec::len) + 1);
    match packed {
        Some(p) => {
            body.push(2);
            body.extend_from_slice(&p);
        }
        None => {
            body.push(0);
            body.extend_from_slice(data);
        }
    }
    Ok(body)
}

/// Compresses one file into a [`FileRef`] and any chunks not already present
/// in `existing`. Purely CPU/read-only so it runs freely across worker threads.
pub fn compress_file(
    rel: &str,
    path: &Path,
    prev: Option<&FileRef>,
    existing: &HashSet<[u8; 32]>,
    compress: bool,
    try_anvil: bool,
) -> anyhow::Result<PreparedFile> {
    let mut f = File::open(path)?;
    let meta = f.metadata()?;
    let (size, mtime) = (meta.len(), mtime_of(&meta));
    if let Some(p) = prev
        && p.size == size
        && p.mtime == mtime
        && mtime != 0
        && p.chunks.iter().all(|h| parse_hash(h).is_some_and(|hb| existing.contains(&hb)))
    {
        return Ok(PreparedFile {
            file: FileRef { path: rel.to_string(), size, mtime, codec: p.codec, chunks: p.chunks.clone() },
            new_chunks: Vec::new(),
        });
    }

    let mut local_seen: HashSet<[u8; 32]> = HashSet::new();
    let mut new_chunks: Vec<(String, [u8; 32], Vec<u8>)> = Vec::new();

    if try_anvil {
        let mut raw = Vec::with_capacity(size as usize);
        f.read_to_end(&mut raw)?;
        let actual = raw.len() as u64;
        if let Some(tiles) = anvil::parse_to_tiles(&raw) {
            let mut chunks = Vec::with_capacity(tiles.len());
            for tile in tiles {
                let digest: [u8; 32] = Sha256::digest(&tile).into();
                let h = hex(&digest);
                if !existing.contains(&digest) && local_seen.insert(digest) {
                    let body = encode_chunk(&tile, Some(ZSTD_LEVEL_ANVIL))?;
                    new_chunks.push((h.clone(), digest, body));
                }
                chunks.push(h);
            }
            return Ok(PreparedFile {
                file: FileRef {
                    path: rel.to_string(),
                    size: actual,
                    mtime: if actual == size { mtime } else { 0 },
                    codec: FileCodec::AnvilV1,
                    chunks,
                },
                new_chunks,
            });
        }
        // Fallback for tiny (<8 KiB) or malformed `.mca`: FastCDC + zstd-3
        // (strips zero sector padding when compressible, else stores raw).
        let mut chunks = Vec::new();
        let mut at = 0usize;
        while at < raw.len() {
            let rem = &raw[at..];
            let n = if rem.len() <= MIN { rem.len() } else { cut(rem) };
            let slice = &rem[..n];
            let digest: [u8; 32] = Sha256::digest(slice).into();
            let h = hex(&digest);
            if !existing.contains(&digest) && local_seen.insert(digest) {
                let body = encode_chunk(slice, Some(ZSTD_LEVEL_GENERAL))?;
                new_chunks.push((h.clone(), digest, body));
            }
            chunks.push(h);
            at += n;
        }
        return Ok(PreparedFile {
            file: FileRef {
                path: rel.to_string(),
                size: actual,
                mtime: if actual == size { mtime } else { 0 },
                codec: FileCodec::Raw,
                chunks,
            },
            new_chunks,
        });
    }

    let zlvl = compress.then_some(ZSTD_LEVEL_GENERAL);
    let mut chunks = Vec::new();
    let mut total = 0u64;
    let mut buf: Vec<u8> = Vec::with_capacity(2 * MAX);
    let mut eof = false;
    loop {
        while !eof && buf.len() < MAX {
            let start = buf.len();
            buf.resize(start + MAX, 0);
            let n = f.read(&mut buf[start..])?;
            buf.truncate(start + n);
            if n == 0 {
                eof = true;
            }
        }
        if buf.is_empty() {
            break;
        }
        let n = if eof && buf.len() <= MIN { buf.len() } else { cut(&buf) };
        let digest: [u8; 32] = Sha256::digest(&buf[..n]).into();
        let h = hex(&digest);
        if !existing.contains(&digest) && local_seen.insert(digest) {
            let body = encode_chunk(&buf[..n], zlvl)?;
            new_chunks.push((h.clone(), digest, body));
        }
        total += n as u64;
        chunks.push(h);
        buf.drain(..n);
    }
    // Sized as read: a file that grew or shrank while read is what was read.
    Ok(PreparedFile {
        file: FileRef {
            path: rel.to_string(),
            size: total,
            mtime: if total == size { mtime } else { 0 },
            codec: FileCodec::Raw,
            chunks,
        },
        new_chunks,
    })
}

/// Immutable point-in-time snapshot of a store's packfile index, shared
/// lock-free across restore and verify worker threads.
pub struct StoreIndex {
    entries: HashMap<[u8; 32], PackLoc>,
    packs_dir: PathBuf,
    chunks_dir: PathBuf,
}

impl StoreIndex {
    pub fn has_chunk(&self, hash: &str) -> bool {
        let Some(hb) = parse_hash(hash) else { return false };
        if self.entries.contains_key(&hb) {
            return true;
        }
        hash.len() >= 2 && self.chunks_dir.join(&hash[..2]).join(hash).is_file()
    }

    /// Sort key `(pack_id, offset)` so restore/verify workers read packfiles
    /// sequentially instead of random-seeking across dozens of packs.
    pub fn sort_key(&self, hash: &str) -> Option<(&str, u64)> {
        let hb = parse_hash(hash)?;
        let loc = self.entries.get(&hb)?;
        Some((loc.pack_id.as_ref(), loc.offset))
    }
}

/// Per-worker chunk reader backed by a [`StoreIndex`] with a bounded cache of
/// open read-only packfile handles (eliminating hundreds of thousands of
/// `File::open` + Defender hooks during restore and verify).
pub struct PackReader {
    index: Arc<StoreIndex>,
    open: HashMap<Arc<str>, File>,
    order: VecDeque<Arc<str>>,
}

const MAX_OPEN_PACKS: usize = 32;

impl PackReader {
    pub fn new(index: Arc<StoreIndex>) -> Self {
        Self { index, open: HashMap::new(), order: VecDeque::new() }
    }

    fn raw_chunk(&mut self, hash: &str) -> anyhow::Result<Vec<u8>> {
        let Some(hb) = parse_hash(hash) else {
            bail!("bad chunk name");
        };
        if let Some(loc) = self.index.entries.get(&hb) {
            let pack_id = loc.pack_id.clone();
            let offset = loc.offset;
            let len = loc.len as usize;
            if !self.open.contains_key(&pack_id) {
                let p = self.index.packs_dir.join(format!("{pack_id}.pack"));
                let f = File::open(&p).with_context(|| format!("pack {pack_id} is missing"))?;
                if self.order.len() >= MAX_OPEN_PACKS
                    && let Some(evict) = self.order.pop_front()
                {
                    self.open.remove(&evict);
                }
                self.order.push_back(pack_id.clone());
                self.open.insert(pack_id.clone(), f);
            }
            let f = self.open.get_mut(&pack_id).unwrap();
            f.seek(SeekFrom::Start(offset))?;
            let mut buf = vec![0u8; len];
            f.read_exact(&mut buf).with_context(|| format!("reading chunk {hash} from pack {pack_id}"))?;
            return Ok(buf);
        }
        let loose = self.index.chunks_dir.join(&hash[..2]).join(hash);
        fs::read(&loose).with_context(|| format!("chunk {hash} is missing from the store"))
    }

    pub fn read_chunk_verified(&mut self, hash: &str) -> anyhow::Result<Vec<u8>> {
        let data = unpack(&self.raw_chunk(hash)?)?;
        let actual = hex(&Sha256::digest(&data));
        if actual != hash {
            bail!("chunk {hash} is corrupted (checksum mismatch)");
        }
        Ok(data)
    }

    /// Writes a stored file out to `dest`, verifying every chunk's SHA-256 and
    /// optionally calling `sync_all()` before closing. Assumes `dest.parent()`
    /// was pre-created (falls back to `create_dir_all` if needed).
    pub fn write_file_verified(&mut self, file: &FileRef, dest: &Path, sync: bool) -> anyhow::Result<()> {
        let create = || match File::create(dest) {
            Ok(f) => Ok(f),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if let Some(p) = dest.parent() {
                    fs::create_dir_all(p)?;
                }
                File::create(dest)
            }
            Err(e) => Err(e),
        };
        match file.codec {
            FileCodec::AnvilV1 => {
                let mut tiles = Vec::with_capacity(file.chunks.len());
                for h in &file.chunks {
                    tiles.push(self.read_chunk_verified(h)?);
                }
                let rebuilt = anvil::rebuild_from_tiles(&tiles).with_context(|| format!("rebuilding {}", file.path))?;
                let mut f = create().with_context(|| format!("writing {}", file.path))?;
                f.write_all(&rebuilt)?;
                if sync {
                    f.sync_all()?;
                }
            }
            FileCodec::Raw => {
                let mut f = create().with_context(|| format!("writing {}", file.path))?;
                if file.chunks.len() <= 1 {
                    if let Some(h) = file.chunks.first() {
                        let data = self.read_chunk_verified(h)?;
                        f.write_all(&data)?;
                    }
                    if sync {
                        f.sync_all()?;
                    }
                } else {
                    let cap = (file.size as usize).clamp(4096, 1 << 20);
                    let mut out = BufWriter::with_capacity(cap, f);
                    for h in &file.chunks {
                        out.write_all(&self.read_chunk_verified(h)?)?;
                    }
                    out.flush()?;
                    if sync {
                        out.into_inner()?.sync_all()?;
                    }
                }
            }
        }
        Ok(())
    }
}

impl Store {
    /// The store inside a server's backups folder.
    pub fn new(backups_dir: &Path) -> Self {
        Store { dir: backups_dir.join(STORE) }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn packs_dir(&self) -> PathBuf {
        self.dir.join(PACKS)
    }

    /// Held while a snapshot is made or chunks are cleaned up.
    pub fn lock(&self) -> Arc<Mutex<()>> {
        locks().lock().unwrap_or_else(|e| e.into_inner()).entry(self.dir.clone()).or_default().clone()
    }

    fn cache(&self) -> Arc<Mutex<PackIndex>> {
        pack_caches().lock().unwrap_or_else(|e| e.into_inner()).entry(self.dir.clone()).or_default().clone()
    }

    /// Refreshes the in-memory pack index against `store/packs/*.idx`.
    fn refresh_index(&self, idx: &mut PackIndex) {
        let dir = self.packs_dir();
        let Ok(rd) = fs::read_dir(&dir) else {
            if !idx.loaded_idxs.is_empty() {
                idx.loaded_idxs.clear();
                idx.entries.clear();
            }
            return;
        };
        let mut live: HashSet<String> = HashSet::new();
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.ends_with(".idx") && !name.starts_with('.') {
                live.insert(name);
            }
        }
        // If any previously-loaded idx disappeared (GC/compaction), rebuild cleanly.
        if idx.loaded_idxs.iter().any(|n| !live.contains(n)) {
            idx.loaded_idxs.clear();
            idx.entries.clear();
        }
        for name in live {
            if idx.loaded_idxs.contains(&name) {
                continue;
            }
            let Some(stem) = name.strip_suffix(".idx") else { continue };
            let pack_path = dir.join(format!("{stem}.pack"));
            if !pack_path.is_file() {
                continue;
            }
            if let Ok(records) = read_idx_file(&dir.join(&name)) {
                let pack_id: Arc<str> = Arc::from(stem);
                for (hash, offset, len) in records {
                    idx.entries.entry(hash).or_insert(PackLoc { pack_id: pack_id.clone(), offset, len });
                }
                idx.loaded_idxs.insert(name);
            }
        }
    }

    fn invalidate_cache(&self) {
        let c = self.cache();
        let mut g = c.lock().unwrap_or_else(|e| e.into_inner());
        g.loaded_idxs.clear();
        g.entries.clear();
    }

    fn pack_loc(&self, hash: &[u8; 32]) -> Option<PackLoc> {
        let c = self.cache();
        let mut g = c.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(loc) = g.entries.get(hash) {
            return Some(loc.clone());
        }
        self.refresh_index(&mut g);
        g.entries.get(hash).cloned()
    }

        /// Snapshot of all chunk hashes currently stored (both packfiles and
    /// legacy loose chunks), for lock-free worker deduplication.
    pub fn known_hashes(&self) -> HashSet<[u8; 32]> {
        let mut out = {
            let c = self.cache();
            let mut g = c.lock().unwrap_or_else(|e| e.into_inner());
            self.refresh_index(&mut g);
            g.entries.keys().copied().collect::<HashSet<[u8; 32]>>()
        };
        if let Ok(rd) = fs::read_dir(self.dir.join(CHUNKS)) {
            for d in rd.flatten() {
                let Ok(inner) = fs::read_dir(d.path()) else { continue };
                for c in inner.flatten() {
                    if let Some(h) = parse_hash(&c.file_name().to_string_lossy()) {
                        out.insert(h);
                    }
                }
            }
        }
        out
    }

    /// Lock-free snapshot of the packfile index for parallel restore / verify.
    pub fn snapshot_index(&self) -> Arc<StoreIndex> {
        let c = self.cache();
        let mut g = c.lock().unwrap_or_else(|e| e.into_inner());
        self.refresh_index(&mut g);
        Arc::new(StoreIndex {
            entries: g.entries.clone(),
            packs_dir: self.packs_dir(),
            chunks_dir: self.dir.join(CHUNKS),
        })
    }

    /// Starts a [`PackWriter`] that packs new chunks into ~32 MiB packfiles.
    pub fn pack_writer(&self) -> anyhow::Result<PackWriter> {
        let known = self.known_hashes();
        Ok(PackWriter::new(self.clone(), known))
    }

    /// Starts a [`PackWriter`] with an already-computed `known` hash set.
    pub fn pack_writer_with(&self, known: HashSet<[u8; 32]>) -> PackWriter {
        PackWriter::new(self.clone(), known)
    }

    pub fn chunk_path(&self, hash: &str) -> PathBuf {
        self.dir.join(CHUNKS).join(&hash[..2]).join(hash)
    }

    pub fn manifest_zst_path(&self, name: &str) -> PathBuf {
        self.dir.join(SNAPSHOTS).join(format!("{name}.zst"))
    }

    pub fn manifest_json_path(&self, name: &str) -> PathBuf {
        self.dir.join(SNAPSHOTS).join(format!("{name}.json"))
    }

    /// The path of an existing manifest (`.zst` preferred, else legacy `.json`),
    /// or the `.zst` path for a new snapshot.
    pub fn manifest_path(&self, name: &str) -> PathBuf {
        let zst = self.manifest_zst_path(name);
        if zst.is_file() {
            return zst;
        }
        let json = self.manifest_json_path(name);
        if json.is_file() {
            return json;
        }
        zst
    }

    pub fn has_chunk(&self, hash: &str) -> bool {
        let Some(hb) = parse_hash(hash) else { return false };
        self.pack_loc(&hb).is_some() || self.chunk_path(hash).is_file()
    }

    /// Writes a chunk file exactly as stored (format byte + data), e.g. one
    /// brought back from an off-site copy. Checks its SHA-256 first and writes
    /// durably.
    pub fn put_raw_chunk(&self, hash: &str, body: &[u8]) -> anyhow::Result<()> {
        let Some(hb) = parse_hash(hash) else {
            bail!("bad chunk name");
        };
        if self.pack_loc(&hb).is_some() {
            return Ok(());
        }
        let path = self.chunk_path(hash);
        if path.is_file() {
            return Ok(());
        }
        let data = unpack(body)?;
        if hex(&Sha256::digest(&data)) != hash {
            bail!("chunk {hash} doesn't match its contents");
        }
        write_durable(&path, body)?;
        Ok(())
    }

    /// A chunk body as stored (format byte + data), from either a packfile or
    /// a legacy loose chunk file.
    pub fn raw_chunk(&self, hash: &str) -> anyhow::Result<Vec<u8>> {
        let Some(hb) = parse_hash(hash) else {
            bail!("bad chunk name");
        };
        if let Some(loc) = self.pack_loc(&hb) {
            let p = self.packs_dir().join(format!("{}.pack", loc.pack_id));
            if let Ok(mut f) = File::open(&p) {
                f.seek(SeekFrom::Start(loc.offset))?;
                let mut buf = vec![0u8; loc.len as usize];
                f.read_exact(&mut buf).with_context(|| format!("reading chunk {hash} from pack {}", loc.pack_id))?;
                return Ok(buf);
            }
            // Pack disappeared (e.g. concurrent compaction): refresh index and retry once.
            self.invalidate_cache();
            if let Some(loc) = self.pack_loc(&hb) {
                let p = self.packs_dir().join(format!("{}.pack", loc.pack_id));
                let mut f = File::open(&p).with_context(|| format!("pack {} is missing", loc.pack_id))?;
                f.seek(SeekFrom::Start(loc.offset))?;
                let mut buf = vec![0u8; loc.len as usize];
                f.read_exact(&mut buf).with_context(|| format!("reading chunk {hash} from pack {}", loc.pack_id))?;
                return Ok(buf);
            }
        }
        fs::read(self.chunk_path(hash)).with_context(|| format!("chunk {hash} is missing from the store"))
    }

    pub fn read_chunk(&self, hash: &str) -> anyhow::Result<Vec<u8>> {
        unpack(&self.raw_chunk(hash)?)
    }

    /// Reads, unpacks, and verifies the SHA-256 of a stored chunk.
    pub fn read_chunk_verified(&self, hash: &str) -> anyhow::Result<Vec<u8>> {
        let data = self.read_chunk(hash)?;
        let actual = hex(&Sha256::digest(&data));
        if actual != hash {
            bail!("chunk {hash} is corrupted (checksum mismatch)");
        }
        Ok(data)
    }

    /// Cuts `path` into chunks and stores the new ones (standalone helper;
    /// full backups use [`compress_file`] + [`PackWriter`]).
    pub fn put_file(&self, rel: &str, path: &Path, prev: Option<&FileRef>, compress: bool) -> anyhow::Result<Put> {
        let existing = self.known_hashes();
        let prep = compress_file(rel, path, prev, &existing, compress, false)?;
        let mut added = 0u64;
        for (h, _, body) in prep.new_chunks {
            if !self.has_chunk(&h) {
                let path = self.chunk_path(&h);
                write_durable(&path, &body)?;
                added += body.len() as u64;
            }
        }
        Ok(Put { file: prep.file, added })
    }

    /// Reads a stored file's full reconstructed bytes (verifying chunk hashes).
    pub fn read_file_bytes(&self, file: &FileRef) -> anyhow::Result<Vec<u8>> {
        match file.codec {
            FileCodec::Raw => {
                let mut out = Vec::with_capacity(file.size as usize);
                for h in &file.chunks {
                    out.extend_from_slice(&self.read_chunk_verified(h)?);
                }
                Ok(out)
            }
            FileCodec::AnvilV1 => {
                let mut tiles = Vec::with_capacity(file.chunks.len());
                for h in &file.chunks {
                    tiles.push(self.read_chunk_verified(h)?);
                }
                anvil::rebuild_from_tiles(&tiles).with_context(|| format!("rebuilding {}", file.path))
            }
        }
    }

    /// Writes a stored file out to `dest` (verifying every chunk's SHA-256).
    pub fn write_file(&self, file: &FileRef, dest: &Path) -> anyhow::Result<()> {
        self.write_file_verified(file, dest, false)
    }

    /// Writes a stored file out to `dest`, verifying every chunk's SHA-256 and
    /// optionally calling `sync_all()` before closing.
    pub fn write_file_verified(&self, file: &FileRef, dest: &Path, sync: bool) -> anyhow::Result<()> {
        if let Some(p) = dest.parent() {
            fs::create_dir_all(p)?;
        }
        let mut out = BufWriter::with_capacity(1 << 20, File::create(dest).with_context(|| format!("writing {}", file.path))?);
        match file.codec {
            FileCodec::Raw => {
                for h in &file.chunks {
                    out.write_all(&self.read_chunk_verified(h)?)?;
                }
            }
            FileCodec::AnvilV1 => {
                let rebuilt = self.read_file_bytes(file)?;
                out.write_all(&rebuilt)?;
            }
        }
        out.flush()?;
        if sync {
            out.into_inner()?.sync_all()?;
        }
        Ok(())
    }

    /// True when `disk_path` holds the same content as `file` in the backup.
    /// For `AnvilV1` `.mca` files, compares canonical 4×4 tile hashes so a
    /// restored `.mca` matches even if re-zlibbing shifted raw byte offsets.
    pub fn same_file_contents(&self, file: &FileRef, disk_path: &Path) -> anyhow::Result<bool> {
        match file.codec {
            FileCodec::AnvilV1 => {
                let bytes = fs::read(disk_path)?;
                Ok(anvil::tile_hashes(&bytes).is_some_and(|h| h == file.chunks))
            }
            FileCodec::Raw => {
                let mut a = std::io::BufReader::with_capacity(1 << 20, File::open(disk_path)?);
                let mut b = self.reader(file);
                let (mut x, mut y) = (vec![0u8; 1 << 16], vec![0u8; 1 << 16]);
                loop {
                    let n = a.read(&mut x)?;
                    if n == 0 {
                        return Ok(b.read(&mut y[..1])? == 0);
                    }
                    let mut got = 0;
                    while got < n {
                        let m = b.read(&mut y[got..n])?;
                        if m == 0 {
                            return Ok(false);
                        }
                        got += m;
                    }
                    if x[..n] != y[..n] {
                        return Ok(false);
                    }
                }
            }
        }
    }

    /// A reader over a stored file's bytes.
    pub fn reader<'a>(&'a self, file: &'a FileRef) -> FileReader<'a> {
        FileReader { store: self, file, next: 0, cur: Vec::new(), pos: 0, anvil_done: false }
    }

    pub fn save_manifest(&self, m: &Manifest) -> anyhow::Result<()> {
        let path = self.manifest_zst_path(&m.name);
        let bytes = encode_manifest(m)?;
        write_durable(&path, &bytes)?;
        // Remove any legacy uncompressed manifest with the same name.
        let legacy = self.manifest_json_path(&m.name);
        if legacy.is_file() {
            let _ = fs::remove_file(legacy);
        }
        Ok(())
    }

    pub fn manifest(&self, name: &str) -> anyhow::Result<Manifest> {
        let zst = self.manifest_zst_path(name);
        let b = if zst.is_file() {
            fs::read(&zst).context("That backup is gone.")?
        } else {
            fs::read(self.manifest_json_path(name)).context("That backup is gone.")?
        };
        decode_manifest(&b)
    }

    pub fn has_manifest(&self, name: &str) -> bool {
        self.manifest_zst_path(name).is_file() || self.manifest_json_path(name).is_file()
    }

    /// Every snapshot's name (from both `.zst` and legacy `.json` manifests).
    pub fn names(&self) -> Vec<String> {
        let Ok(rd) = fs::read_dir(self.dir.join(SNAPSHOTS)) else { return Vec::new() };
        let mut set: HashSet<String> = HashSet::new();
        for e in rd.flatten() {
            let Some(name) = e.file_name().to_str().map(str::to_string) else { continue };
            if name.starts_with('.') {
                continue;
            }
            if let Some(stem) = name.strip_suffix(".zst").or_else(|| name.strip_suffix(".json")) {
                set.insert(stem.to_string());
            }
        }
        let mut out: Vec<String> = set.into_iter().collect();
        out.sort();
        out
    }

    pub fn remove_manifest(&self, name: &str) {
        let _ = fs::remove_file(self.manifest_zst_path(name));
        let _ = fs::remove_file(self.manifest_json_path(name));
    }

    /// Deletes chunks no snapshot uses and compacts mostly-dead packfiles;
    /// returns `(chunks, bytes)` freed.
    pub fn gc(&self) -> anyhow::Result<(usize, u64)> {
        self.gc_keeping(&HashSet::new())
    }

    /// [`gc`](Self::gc), keeping the chunks in `keep` too (those of
    /// snapshots waiting in the server's trash).
    pub fn gc_keeping(&self, keep: &HashSet<String>) -> anyhow::Result<(usize, u64)> {
        let lock = self.lock();
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut used_str: HashSet<String> = keep.clone();
        for n in self.names() {
            // A manifest that can't be read keeps everything: better a
            // bigger store than a broken backup.
            let m = self.manifest(&n).with_context(|| format!("reading backup {n}"))?;
            for f in m.files {
                used_str.extend(f.chunks);
            }
        }
        let used: HashSet<[u8; 32]> = used_str.iter().filter_map(|h| parse_hash(h)).collect();

        let (mut freed_chunks, mut freed_bytes) = (0usize, 0u64);

        // 1. Clean unused legacy loose chunks.
        if let Ok(rd) = fs::read_dir(self.dir.join(CHUNKS)) {
            for d in rd.flatten() {
                let Ok(inner) = fs::read_dir(d.path()) else { continue };
                for c in inner.flatten() {
                    let name = c.file_name().to_string_lossy().into_owned();
                    let keep_it = parse_hash(&name).is_some_and(|hb| used.contains(&hb));
                    if !keep_it {
                        let len = c.metadata().map_or(0, |m| m.len());
                        if fs::remove_file(c.path()).is_ok() {
                            freed_chunks += 1;
                            freed_bytes += len;
                        }
                    }
                }
            }
        }

        // 2. Clean/compact packfiles and orphan temp files.
        let pdir = self.packs_dir();
        if let Ok(rd) = fs::read_dir(&pdir) {
            let mut idxs: Vec<String> = Vec::new();
            let mut packs: HashSet<String> = HashSet::new();
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') || name.contains(".tmp-") {
                    // Stale temp file from an interrupted write (we hold the store lock).
                    let _ = fs::remove_file(e.path());
                } else if name.ends_with(".idx") {
                    idxs.push(name);
                } else if let Some(stem) = name.strip_suffix(".pack") {
                    packs.insert(stem.to_string());
                }
            }

            // Delete orphan `.pack` files with no `.idx` (interrupted before index rename).
            let idx_stems: HashSet<&str> = idxs.iter().filter_map(|n| n.strip_suffix(".idx")).collect();
            for stem in &packs {
                if !idx_stems.contains(stem.as_str()) {
                    let pp = pdir.join(format!("{stem}.pack"));
                    let len = pp.metadata().map_or(0, |m| m.len());
                    if fs::remove_file(&pp).is_ok() {
                        freed_bytes += len;
                    }
                }
            }

            let mut to_compact: Vec<(String, Vec<([u8; 32], u64, u32)>, usize, u64)> = Vec::new();
            for idx_name in idxs {
                let Some(stem) = idx_name.strip_suffix(".idx") else { continue };
                let idx_path = pdir.join(&idx_name);
                let pack_path = pdir.join(format!("{stem}.pack"));
                let Ok(records) = read_idx_file(&idx_path) else { continue };
                let mut live = Vec::new();
                let (mut live_bytes, mut dead_bytes, mut dead_count) = (0u64, 0u64, 0usize);
                for rec in records {
                    if used.contains(&rec.0) {
                        live_bytes += rec.2 as u64;
                        live.push(rec);
                    } else {
                        dead_bytes += rec.2 as u64;
                        dead_count += 1;
                    }
                }
                if live.is_empty() {
                    let plen = pack_path.metadata().map_or(0, |m| m.len());
                    let ilen = idx_path.metadata().map_or(0, |m| m.len());
                    let _ = fs::remove_file(&idx_path);
                    let _ = fs::remove_file(&pack_path);
                    freed_chunks += dead_count;
                    freed_bytes += plen + ilen;
                } else {
                    let total = live_bytes + dead_bytes;
                    // Compact when >30% dead and at least 4 MiB reclaimable.
                    if dead_bytes > (4 << 20) && dead_bytes * 10 > total * 3 {
                        to_compact.push((stem.to_string(), live, dead_count, dead_bytes));
                    }
                }
            }

            if !to_compact.is_empty() {
                // Rewrite live entries from fragmented packs into fresh packs, then delete old packs.
                let mut writer = PackWriter::new(self.clone(), HashSet::new());
                let mut compacted_stems: Vec<(String, usize, u64)> = Vec::new();
                for (stem, live, dead_count, dead_bytes) in to_compact {
                    let pack_path = pdir.join(format!("{stem}.pack"));
                    let Ok(mut f) = File::open(&pack_path) else { continue };
                    let mut ok = true;
                    for (hb, offset, len) in live {
                        if f.seek(SeekFrom::Start(offset)).is_err() {
                            ok = false;
                            break;
                        }
                        let mut buf = vec![0u8; len as usize];
                        if f.read_exact(&mut buf).is_err() {
                            ok = false;
                            break;
                        }
                        if writer.put_encoded_bytes(hb, &buf).is_err() {
                            ok = false;
                            break;
                        }
                    }
                    if ok {
                        compacted_stems.push((stem, dead_count, dead_bytes));
                    }
                }
                writer.finish()?;
                for (stem, dead_count, dead_bytes) in compacted_stems {
                    let _ = fs::remove_file(pdir.join(format!("{stem}.idx")));
                    let _ = fs::remove_file(pdir.join(format!("{stem}.pack")));
                    freed_chunks += dead_count;
                    freed_bytes += dead_bytes;
                }
            }
        }

        self.invalidate_cache();
        Ok((freed_chunks, freed_bytes))
    }

    /// Bytes the store takes on disk.
    pub fn usage(&self) -> u64 {
        fn walk(p: &Path) -> u64 {
            let Ok(rd) = fs::read_dir(p) else { return 0 };
            rd.flatten()
                .map(|e| match e.file_type() {
                    Ok(t) if t.is_dir() => walk(&e.path()),
                    _ => e.metadata().map_or(0, |m| m.len()),
                })
                .sum()
        }
        walk(&self.dir)
    }
}

/// Streams new chunks sequentially into durable ~32 MiB `.pack` + `.idx` files.
pub struct PackWriter {
    store: Store,
    known: HashSet<[u8; 32]>,
    cur_id: Option<String>,
    cur_tmp: Option<PathBuf>,
    cur_file: Option<BufWriter<File>>,
    cur_pos: u64,
    cur_entries: Vec<([u8; 32], u64, u32)>,
}

impl PackWriter {
    fn new(store: Store, known: HashSet<[u8; 32]>) -> Self {
        PackWriter { store, known, cur_id: None, cur_tmp: None, cur_file: None, cur_pos: 0, cur_entries: Vec::new() }
    }

    fn ensure_open(&mut self) -> anyhow::Result<()> {
        if self.cur_file.is_some() {
            return Ok(());
        }
        let pdir = self.store.packs_dir();
        fs::create_dir_all(&pdir)?;
        let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let id = format!("{secs:08x}-{:x}-{seq:04x}", std::process::id());
        let tmp = pdir.join(format!(".{id}.pack.tmp-{}", std::process::id()));
        let mut w = BufWriter::with_capacity(1 << 20, File::create(&tmp)?);
        w.write_all(PACK_MAGIC)?;
        self.cur_id = Some(id);
        self.cur_tmp = Some(tmp);
        self.cur_file = Some(w);
        self.cur_pos = PACK_MAGIC.len() as u64;
        self.cur_entries.clear();
        Ok(())
    }

    /// Writes an already-encoded chunk body (`[format_byte, payload...]`) if
    /// `hash` is not already in the store. Returns bytes added.
    pub fn put_encoded(&mut self, hash: &str, body: &[u8]) -> anyhow::Result<u64> {
        let Some(hb) = parse_hash(hash) else {
            bail!("bad chunk name");
        };
        self.put_encoded_bytes(hb, body)
    }

    pub fn put_encoded_bytes(&mut self, hb: [u8; 32], body: &[u8]) -> anyhow::Result<u64> {
        if self.known.contains(&hb) {
            return Ok(0);
        }
        self.ensure_open()?;
        let w = self.cur_file.as_mut().unwrap();
        let len = u32::try_from(body.len()).context("chunk exceeds 4 GiB")?;
        w.write_all(&hb)?;
        w.write_all(&len.to_le_bytes())?;
        let body_offset = self.cur_pos + 32 + 4;
        w.write_all(body)?;
        self.cur_pos = body_offset + len as u64;
        self.cur_entries.push((hb, body_offset, len));
        self.known.insert(hb);
        if self.cur_pos >= PACK_TARGET {
            self.flush_pack()?;
        }
        Ok(len as u64)
    }

    /// Verifies `body` unpacks to SHA-256 `hash`, then packs it (for off-site
    /// `bring_back`).
    pub fn put_raw_verified(&mut self, hash: &str, body: &[u8]) -> anyhow::Result<u64> {
        let Some(hb) = parse_hash(hash) else {
            bail!("bad chunk name");
        };
        if self.known.contains(&hb) {
            return Ok(0);
        }
        let data = unpack(body)?;
        let actual: [u8; 32] = Sha256::digest(&data).into();
        if actual != hb {
            bail!("chunk {hash} doesn't match its contents");
        }
        self.put_encoded_bytes(hb, body)
    }

    fn flush_pack(&mut self) -> anyhow::Result<()> {
        let Some(mut w) = self.cur_file.take() else { return Ok(()) };
        let id = self.cur_id.take().unwrap();
        let tmp = self.cur_tmp.take().unwrap();
        let entries = std::mem::take(&mut self.cur_entries);
        self.cur_pos = 0;

        w.flush()?;
        let file = w.into_inner()?;
        file.sync_all()?;
        drop(file);

        let pdir = self.store.packs_dir();
        let pack_path = pdir.join(format!("{id}.pack"));
        fs::rename(&tmp, &pack_path)?;

        // Write index durably AFTER pack is in place.
        let mut idx_bytes = Vec::with_capacity(8 + entries.len() * IDX_RECORD_LEN);
        idx_bytes.extend_from_slice(IDX_MAGIC);
        idx_bytes.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for (hb, offset, len) in entries {
            idx_bytes.extend_from_slice(&hb);
            idx_bytes.extend_from_slice(&offset.to_le_bytes());
            idx_bytes.extend_from_slice(&len.to_le_bytes());
        }
        write_durable(&pdir.join(format!("{id}.idx")), &idx_bytes)?;
        Ok(())
    }

    /// Commits any open packfile durably and refreshes the store's index.
    pub fn finish(mut self) -> anyhow::Result<()> {
        self.flush_pack()?;
        self.store.invalidate_cache();
        Ok(())
    }
}

impl Drop for PackWriter {
    fn drop(&mut self) {
        self.cur_file.take();
        if let Some(tmp) = self.cur_tmp.take() {
            let _ = fs::remove_file(tmp);
        }
    }
}

fn read_idx_file(path: &Path) -> anyhow::Result<Vec<([u8; 32], u64, u32)>> {
    let b = fs::read(path)?;
    if b.len() < 8 || &b[..4] != IDX_MAGIC {
        bail!("corrupt pack index");
    }
    let count = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
    if b.len() != 8 + count * IDX_RECORD_LEN {
        bail!("truncated pack index");
    }
    let mut out = Vec::with_capacity(count);
    let mut pos = 8;
    for _ in 0..count {
        let hb: [u8; 32] = b[pos..pos + 32].try_into().unwrap();
        let offset = u64::from_le_bytes(b[pos + 32..pos + 40].try_into().unwrap());
        let len = u32::from_le_bytes(b[pos + 40..pos + 44].try_into().unwrap());
        out.push((hb, offset, len));
        pos += IDX_RECORD_LEN;
    }
    Ok(out)
}

fn unpack(body: &[u8]) -> anyhow::Result<Vec<u8>> {
    match body.first() {
        Some(0) => Ok(body[1..].to_vec()),
        Some(1) => {
            let mut out = Vec::with_capacity(body.len() * 2);
            flate2::read::DeflateDecoder::new(&body[1..]).read_to_end(&mut out)?;
            Ok(out)
        }
        Some(2) => zstd::stream::decode_all(&body[1..]).context("decompressing zstd chunk"),
        _ => bail!("unknown chunk format"),
    }
}

/// Reads a stored file chunk by chunk (or reconstructed for `AnvilV1`).
pub struct FileReader<'a> {
    store: &'a Store,
    file: &'a FileRef,
    next: usize,
    cur: Vec<u8>,
    pos: usize,
    anvil_done: bool,
}

impl Read for FileReader<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.file.codec == FileCodec::AnvilV1 {
            if !self.anvil_done {
                self.cur = self.store.read_file_bytes(self.file).map_err(std::io::Error::other)?;
                self.pos = 0;
                self.anvil_done = true;
            }
            if self.pos >= self.cur.len() {
                return Ok(0);
            }
            let n = out.len().min(self.cur.len() - self.pos);
            out[..n].copy_from_slice(&self.cur[self.pos..self.pos + n]);
            self.pos += n;
            return Ok(n);
        }
        while self.pos >= self.cur.len() {
            let Some(h) = self.file.chunks.get(self.next) else { return Ok(0) };
            self.cur = self.store.read_chunk_verified(h).map_err(std::io::Error::other)?;
            self.pos = 0;
            self.next += 1;
        }
        let n = out.len().min(self.cur.len() - self.pos);
        out[..n].copy_from_slice(&self.cur[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hopper-chunks-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// Pseudo-random bytes (incompressible, like region files).
    fn noise(n: usize, seed: u64) -> Vec<u8> {
        let mut s = seed;
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                s as u8
            })
            .collect()
    }

    #[test]
    fn chunks_dedupe_and_survive_inserts() {
        let d = temp("dedupe");
        let st = Store::new(&d);
        let a = noise(5 << 20, 1);
        fs::write(d.join("a.mca"), &a).unwrap();
        let p1 = st.put_file("a.mca", &d.join("a.mca"), None, false).unwrap();
        assert!(p1.file.chunks.len() >= 5, "{}", p1.file.chunks.len());
        assert_eq!(p1.file.size, a.len() as u64);
        // Same file again: nothing new.
        let p2 = st.put_file("a.mca", &d.join("a.mca"), None, false).unwrap();
        assert_eq!(p2.added, 0);
        // Insert 100 bytes near the start: most chunks still match.
        let mut b = a[..1000].to_vec();
        b.extend(noise(100, 9));
        b.extend_from_slice(&a[1000..]);
        fs::write(d.join("b.mca"), &b).unwrap();
        let p3 = st.put_file("b.mca", &d.join("b.mca"), None, false).unwrap();
        let shared = p3.file.chunks.iter().filter(|h| p1.file.chunks.contains(h)).count();
        assert!(shared + 2 >= p1.file.chunks.len(), "shared {shared} of {}", p1.file.chunks.len());
        assert!(p3.added < (2 * MAX + 200) as u64);
        // Reads back exactly.
        let mut back = Vec::new();
        st.reader(&p3.file).read_to_end(&mut back).unwrap();
        assert_eq!(back, b);
        st.write_file(&p1.file, &d.join("out.mca")).unwrap();
        assert_eq!(fs::read(d.join("out.mca")).unwrap(), a);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn compresses_text_and_skips_unchanged_files() {
        let d = temp("text");
        let st = Store::new(&d);
        let text = "key = value\n".repeat(50_000);
        fs::write(d.join("c.toml"), &text).unwrap();
        let p = st.put_file("c.toml", &d.join("c.toml"), None, true).unwrap();
        assert!(p.added < text.len() as u64 / 20);
        // Unchanged size + time: reused without reading.
        let again = st.put_file("c.toml", &d.join("c.toml"), Some(&p.file), true).unwrap();
        assert_eq!(again.file.chunks, p.file.chunks);
        // Empty files work.
        fs::write(d.join("e"), b"").unwrap();
        let e = st.put_file("e", &d.join("e"), None, true).unwrap();
        assert!(e.file.chunks.is_empty());
        st.write_file(&e.file, &d.join("e2")).unwrap();
        assert_eq!(fs::read(d.join("e2")).unwrap().len(), 0);
        // A chunk that doesn't match its name is refused.
        assert!(st.put_raw_chunk(&"0".repeat(64), b"\0abc").is_err());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn packfiles_zstd_legacy_deflate_and_manifests_round_trip() {
        let d = temp("pack");
        let st = Store::new(&d);

        // Legacy format-1 deflate loose chunk still reads cleanly.
        let legacy_plain = b"hello legacy deflate chunk ".repeat(100);
        let legacy_hash = hex(&Sha256::digest(&legacy_plain));
        let mut def = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
        def.write_all(&legacy_plain).unwrap();
        let mut legacy_body = vec![1u8];
        legacy_body.extend_from_slice(&def.finish().unwrap());
        st.put_raw_chunk(&legacy_hash, &legacy_body).unwrap();
        assert_eq!(st.read_chunk_verified(&legacy_hash).unwrap(), legacy_plain);

        // New chunks packed into packfiles with zstd format byte 2.
        let data = b"minecraft nbt repeated data ".repeat(400);
        let hash = hex(&Sha256::digest(&data));
        let body = encode_chunk(&data, Some(ZSTD_LEVEL_GENERAL)).unwrap();
        assert_eq!(body[0], 2);
        let mut pw = st.pack_writer().unwrap();
        assert!(pw.put_encoded(&hash, &body).unwrap() > 0);
        // Duplicate inside same writer is skipped.
        assert_eq!(pw.put_encoded(&hash, &body).unwrap(), 0);
        pw.finish().unwrap();

        assert!(st.has_chunk(&hash));
        assert_eq!(st.read_chunk_verified(&hash).unwrap(), data);
        // Raw chunk round-trips for off-site compatibility.
        assert_eq!(st.raw_chunk(&hash).unwrap(), body);

        // Compressed manifest (.zst) and legacy (.json) both read cleanly.
        let m = Manifest {
            v: 2,
            name: "s1.snap".into(),
            at: 100,
            scope: super::super::backup::Scope::Worlds,
            kind: super::super::backup::Kind::Manual,
            note: "test".into(),
            size: data.len() as u64,
            added: body.len() as u64,
            seq: 1,
            pinned: true,
            warnings: vec![],
            restore_added: vec![],
            files: vec![FileRef { path: "world/level.dat".into(), size: data.len() as u64, mtime: 0, codec: FileCodec::Raw, chunks: vec![hash.clone()] }],
        };
        st.save_manifest(&m).unwrap();
        assert!(st.manifest_zst_path("s1.snap").is_file());
        let got = st.manifest("s1.snap").unwrap();
        assert!(got.pinned && got.files.len() == 1);

        // Legacy plain JSON manifest in snapshots/ is also listed and readable.
        let legacy_m = Manifest { name: "old.snap".into(), pinned: false, ..m.clone() };
        fs::write(st.manifest_json_path("old.snap"), serde_json::to_vec(&legacy_m).unwrap()).unwrap();
        assert_eq!(st.names(), vec!["old.snap", "s1.snap"]);
        assert_eq!(st.manifest("old.snap").unwrap().name, "old.snap");

        // GC deletes legacy loose chunk (not referenced) while keeping packed chunk.
        let (freed, _) = st.gc().unwrap();
        assert_eq!(freed, 1);
        assert!(!st.has_chunk(&legacy_hash));
        assert!(st.has_chunk(&hash));

        // Removing both manifests and running GC deletes the entire packfile.
        st.remove_manifest("s1.snap");
        st.remove_manifest("old.snap");
        let (freed2, bytes2) = st.gc().unwrap();
        assert_eq!(freed2, 1);
        assert!(bytes2 > 0);
        assert!(!st.has_chunk(&hash));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn cut_points_are_bounded() {
        let data = noise(3 << 20, 5);
        let mut at = 0;
        while at < data.len() {
            let n = cut(&data[at..]);
            assert!(n <= MAX && (n >= MIN || at + n == data.len()));
            at += n;
        }
    }
}
