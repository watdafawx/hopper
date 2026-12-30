//! Which pack mods belong on a server. Ported from mod-sync's `serverpack.go`.
//!
//! A CurseForge modpack usually ships a companion server pack that the author
//! curates: client-only mods are left out. That exclusion list is exactly what
//! Hopper should never push to a server. Server packs run to gigabytes, so we
//! range-read only the zip's central directory (the file list at its end).

use crate::cf;
use anyhow::{anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ServerPackSet {
    /// Lower-case jar names under `mods/`.
    pub jars: HashSet<String>,
    /// Project ids, when the server pack carries a `manifest.json` instead.
    pub project_ids: HashSet<u64>,
}

impl ServerPackSet {
    fn stems(&self) -> HashSet<String> {
        self.jars.iter().map(|j| jar_stem(j)).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.jars.is_empty() && self.project_ids.is_empty()
    }
}

/// Answers "is this client jar in the server pack?" quickly.
pub struct Matcher {
    set: ServerPackSet,
    stems: HashSet<String>,
}

impl Matcher {
    pub fn new(set: ServerPackSet) -> Self {
        Self {
            stems: set.stems(),
            set,
        }
    }

    pub fn has(&self, file_name: &str, project_id: u64) -> bool {
        if !self.set.project_ids.is_empty() && project_id != 0 {
            return self.set.project_ids.contains(&project_id);
        }
        // No project id: a jar the pack ships in its overrides (ATM10's
        // cc-tweaked 1.120.2 beside the manifest's 1.113.1). Without a
        // project to match, the server pack's jar names are all there is.
        let f = file_name.to_lowercase();
        self.set.jars.contains(&f) || self.stems.contains(&jar_stem(&f))
    }
}

/// Loader- and version-free slug: "papi-neoforge-1.21.1-1.2.1.jar" and
/// "papi-1.21.1-neoforge-1.1.3.jar" both become "papi".
pub fn jar_stem(file_name: &str) -> String {
    let name = file_name.to_lowercase();
    let name = name.trim_end_matches(".jar");
    let parts: Vec<&str> = name.split('-').collect();
    let end = (1..parts.len())
        .find(|&i| {
            let p = parts[i];
            crate::scan::looks_like_version(p)
                || matches!(p, "neoforge" | "forge" | "fabric" | "quilt" | "neo")
                || p.starts_with("mc1.")
                || p.starts_with("mc1_")
        })
        .unwrap_or(parts.len());
    parts[..end].join("-")
}

/// "jei" from "https://www.curseforge.com/minecraft/mc-mods/jei".
pub(crate) fn cf_slug(page: &str) -> Option<&str> {
    let rest = page.split_once("curseforge.com/minecraft/")?.1;
    let slug = rest.split('/').nth(1)?.split(['?', '#']).next()?;
    (!slug.is_empty()).then_some(slug)
}

/// Why a mod whose own jar says client stays off the server.
pub(crate) const FROM_JAR: &str = "Client-only (from the jar)";

/// What [`annotate`] found out.
#[derive(Clone, Debug, Default)]
pub struct Annotation {
    /// Pack mods marked won't-sync.
    pub flagged: usize,
    /// Mods in the server pack, when it could be read.
    pub server_pack_jars: Option<usize>,
    /// Why the server pack was not used, if it wasn't.
    pub note: Option<String>,
    /// Files whose side is "client" only because a site's tag says so, not
    /// their jar.
    pub tagged: HashSet<String>,
}

/// A side the scan of the jar left open or only guessed. Reading the jar
/// calls a mod "client" when its `displayTest` is `IGNORE_ALL_VERSION` or
/// `IGNORE_SERVER_VERSION` (`scan::read_mods_toml`), but server-side mods
/// use those too, so that "client" gives way to a site saying the server
/// needs the mod (Async Locator Refined: "Server" on CurseForge, and a
/// `displayTest`, so it was kept off the server as client-only).
fn weak_side(side: &str) -> bool {
    matches!(side, "" | "client")
}

/// Fills CurseForge identity from the instance and marks the pack mods the
/// author keeps off servers. Authoritative signal: the pack's own server pack.
/// Fallback: the mod's "Client"-only tag on CurseForge. Mods the user added
/// are flagged only when their jar is silent and CurseForge's tags (or the
/// same mod on Modrinth) say client-only; failing those, a jar whose
/// dependencies declare it client-only ([`crate::deps::jar_side`], for mods
/// that are on neither site, like GitHub ones). `sync_anyway` holds project
/// ids the user overrode.
pub fn annotate(
    mods: &mut [crate::model::ModInfo],
    inst: &crate::instances::Instance,
    sync_anyway: &HashSet<u64>,
) -> Annotation {
    annotate_with(
        mods,
        inst,
        sync_anyway,
        &|p| crate::synctiming::time_res("server pack list", "", 0, || current(p)),
        &crate::modrinth::sides_of,
        &crate::modrinth::sides_by_slug,
        &|p| Some(crate::modsides::jar_side(p)).filter(|s| !s.is_empty()),
    )
}

/// [`annotate`] with the outside parts passed in (the server pack's list,
/// Modrinth's sides by jar and by slug, and what a jar says about its side),
/// so tests can stand in for them.
fn annotate_with(
    mods: &mut [crate::model::ModInfo],
    inst: &crate::instances::Instance,
    sync_anyway: &HashSet<u64>,
    server_pack: &dyn Fn(&crate::instances::PackRef) -> anyhow::Result<ServerPackSet>,
    sides_of: &dyn Fn(&[PathBuf]) -> HashMap<String, String>,
    sides_by_slug: &dyn Fn(&[(String, String)]) -> HashMap<String, String>,
    jar_side: &dyn Fn(&std::path::Path) -> Option<String>,
) -> Annotation {
    let mut out = Annotation::default();
    let matcher = match &inst.pack {
        Some(p) if p.server_pack_file_id != 0 => match server_pack(p) {
            Ok(set) => {
                out.server_pack_jars = Some(set.jars.len());
                Some(Matcher::new(set))
            }
            Err(e) => {
                log::warn!("server pack not read: {e:#}");
                out.note = Some("Couldn't read the server pack. Using CurseForge's tags instead.".into());
                None
            }
        },
        Some(_) => {
            out.note = Some("This pack has no server pack; using the mods' client-only tags.".into());
            None
        }
        None => None,
    };

    // Mods that don't say which side they run on: ask Modrinth (mod-sync
    // scraped CurseForge's page; that is blocked now). Pack mods only when
    // there is no server pack to go by: many authors tag a client-only mod
    // on Modrinth but not on CurseForge, and without the server pack that
    // tag is all that keeps it off the server.
    let asks = |a: &crate::instances::Addon| !a.from_pack || (matcher.is_none() && a.env.is_empty());
    let unknown: Vec<std::path::PathBuf> = mods
        .iter()
        .filter(|m| weak_side(&m.side) && inst.addon_by_file(&m.file_name).is_none_or(asks))
        .map(|m| inst.mods_dir().join(&m.file_name))
        .collect();
    // Sides from the authors' tags (Modrinth's, CurseForge's), sometimes
    // wrong, so for a tracked mod a client-only verdict is a won't-sync the
    // user can override rather than a hard side.
    let mut guessed: HashMap<String, (String, &str)> = HashMap::new();
    let sides = sides_of(&unknown);
    for m in mods.iter_mut() {
        // A jar's own "client" is only a guess: only a site saying the
        // server needs it overrides that.
        if weak_side(&m.side)
            && let Some(s) = sides.get(&m.file_name)
            && (m.side.is_empty() || matches!(s.as_str(), "server" | "both"))
        {
            if inst.addon_by_file(&m.file_name).is_some() {
                guessed.insert(m.file_name.clone(), (s.clone(), "Client-only on Modrinth"));
            } else {
                m.side = s.clone();
                if m.side == "client" {
                    out.tagged.insert(m.file_name.clone());
                }
            }
        }
    }

    // Still unknown: the Client/Server tags on the CurseForge file, then the
    // same mod on Modrinth by slug (its jar may only be on CurseForge).
    let unknown_added = |m: &crate::model::ModInfo| {
        inst.addon_by_file(&m.file_name)
            .filter(|a| asks(a) && m.side.is_empty() && !guessed.contains_key(&m.file_name))
    };
    let mut more: Vec<(String, (String, &str))> = Vec::new();
    let mut by_slug: Vec<(String, String)> = Vec::new();
    for m in mods.iter() {
        let Some(a) = unknown_added(m) else { continue };
        if !a.env.is_empty() {
            more.push((m.file_name.clone(), (a.env.clone(), "Tagged client-only on CurseForge")));
        } else if let Some(slug) = cf_slug(&a.page) {
            by_slug.push((slug.to_string(), a.name.clone()));
        }
    }
    if !by_slug.is_empty() {
        let sides = sides_by_slug(&by_slug);
        for m in mods.iter() {
            if let Some(a) = unknown_added(m)
                && a.env.is_empty()
                && let Some(s) = cf_slug(&a.page).and_then(|slug| sides.get(slug))
            {
                more.push((m.file_name.clone(), (s.clone(), "Client-only on Modrinth")));
            }
        }
    }
    guessed.extend(more);

    // Neither site says (a mod from GitHub, say): what the jar itself
    // declares, the last resort. Same handling as Modrinth's word: a tracked
    // mod's client-only verdict is a won't-sync the user can override, an
    // untracked one's is its side. Mods CurseForge tagged are settled above.
    for m in mods.iter_mut() {
        if !m.side.is_empty() || guessed.contains_key(&m.file_name) {
            continue;
        }
        let tracked = inst.addon_by_file(&m.file_name);
        if tracked.is_some_and(|a| !asks(a) || !a.env.is_empty()) {
            continue;
        }
        let Some(side) = jar_side(&inst.mods_dir().join(&m.file_name)).filter(|s| matches!(s.as_str(), "client" | "server")) else {
            continue;
        };
        if tracked.is_some() {
            guessed.insert(m.file_name.clone(), (side, FROM_JAR));
        } else {
            m.side = side;
        }
    }

    for m in mods.iter_mut() {
        let Some(a) = inst.addon_by_file(&m.file_name) else {
            continue;
        };
        m.take_record(a);
        m.from_pack = a.from_pack;
        // The site says the server needs it: that outranks the built-in
        // client-only list. A "client" tag stays a won't-sync (below).
        if weak_side(&m.side) && matches!(a.env.as_str(), "both" | "server") {
            m.side = a.env.clone();
        }
        if let Some((side, why)) = guessed.remove(&m.file_name) {
            // Overridden: no side, so nothing holds it back.
            let anyway = side == "client" && sync_anyway.contains(&a.project_id);
            if side == "client" && !anyway {
                m.wont_sync = Some(why.into());
                if why != FROM_JAR {
                    out.tagged.insert(m.file_name.clone());
                }
            }
            if !anyway {
                m.side = side;
            }
        }
        if !a.from_pack || sync_anyway.contains(&a.project_id) {
            continue;
        }
        m.wont_sync = match &matcher {
            Some(mt) if !mt.has(&m.file_name, m.project_id) => {
                Some("The pack author left this out of the server pack".into())
            }
            None if a.env == "client" => Some(if a.mr_project.is_empty() {
                "Tagged client-only on CurseForge".into()
            } else {
                "Client-only on Modrinth".into()
            }),
            // No server pack and no tag on the site it came from: what
            // Modrinth said above stands.
            None => m.wont_sync.take(),
            _ => None,
        };
        out.flagged += m.wont_sync.is_some() as usize;
    }
    out
}

// ── cache: the file id changes whenever the pack updates ────────────

static MEM: Mutex<Option<HashMap<u64, ServerPackSet>>> = Mutex::new(None);

fn cache_path() -> Option<PathBuf> {
    crate::paths::dirs().map(|d| d.cache_dir().join("serverpacks.json"))
}

fn with_cache<T>(f: impl FnOnce(&mut HashMap<u64, ServerPackSet>) -> T) -> T {
    let mut g = MEM.lock().unwrap_or_else(|e| e.into_inner());
    let c = g.get_or_insert_with(|| {
        cache_path()
            .and_then(|p| fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    });
    f(c)
}

/// The server pack's contents, fetched once per file id and cached on disk.
pub fn get(project_id: u64, server_pack_file_id: u64) -> anyhow::Result<ServerPackSet> {
    if let Some(s) = with_cache(|c| c.get(&server_pack_file_id).cloned()) {
        return Ok(s);
    }
    let set = fetch(project_id, server_pack_file_id)?;
    with_cache(|c| {
        c.insert(server_pack_file_id, set.clone());
        if let (Some(p), Ok(bytes)) = (cache_path(), serde_json::to_vec(c)) {
            let _ = fs::create_dir_all(p.parent().unwrap_or(&p));
            let _ = fs::write(p, bytes);
        }
    });
    Ok(set)
}

/// The server pack of `p`'s installed version. Authors sometimes replace a
/// version's server pack after release and delete the old file, so the id
/// recorded at install stops working; then the pack file is asked for the
/// one it has now. The set is also kept under the recorded id, so later
/// comparisons don't ask again.
pub fn current(p: &crate::instances::PackRef) -> anyhow::Result<ServerPackSet> {
    let recorded = p.server_pack_file_id;
    let (id, set) = read_or_replaced(
        recorded,
        |id| get(p.project_id, id),
        || Ok(cf::file(p.project_id, p.file_id)?.server_pack_file_id.unwrap_or(0)),
    )?;
    if id != recorded {
        log::info!("{}: server pack {recorded} is gone, using {id}", p.name);
        with_cache(|c| {
            c.insert(recorded, set.clone());
            if let (Some(path), Ok(bytes)) = (cache_path(), serde_json::to_vec(c)) {
                let _ = fs::write(path, bytes);
            }
        });
    }
    Ok(set)
}

/// Reads server pack `recorded`; when that fails, asks `now` which server
/// pack the pack file has and reads that one if it's another file. The
/// first error stands when there is no other file or it fails too.
fn read_or_replaced(
    recorded: u64,
    read: impl Fn(u64) -> anyhow::Result<ServerPackSet>,
    now: impl FnOnce() -> anyhow::Result<u64>,
) -> anyhow::Result<(u64, ServerPackSet)> {
    let first = match read(recorded) {
        Ok(set) => return Ok((recorded, set)),
        Err(e) => e,
    };
    match now() {
        Ok(id) if id != 0 && id != recorded => read(id).map(|set| (id, set)).map_err(|_| first),
        _ => Err(first),
    }
}

fn fetch(project_id: u64, file_id: u64) -> anyhow::Result<ServerPackSet> {
    let file = cf::file(project_id, file_id)?;
    let url = cf::download_url(&file)?;
    let names = remote_zip_names(&url, file.file_length)?;

    let mut set = ServerPackSet::default();
    let mut manifest = None;
    for name in &names {
        let lower = name.to_lowercase();
        if lower == "manifest.json" || lower.ends_with("/manifest.json") {
            manifest = Some(name.clone());
            continue;
        }
        let parts: Vec<&str> = name.split('/').collect();
        // "mods/<x>.jar" or "<root>/mods/<x>.jar"
        if (2..=3).contains(&parts.len())
            && parts[parts.len() - 2].eq_ignore_ascii_case("mods")
            && lower.ends_with(".jar")
        {
            set.jars.insert(parts[parts.len() - 1].to_lowercase());
        }
    }
    if set.jars.is_empty() && manifest.is_some() {
        // A manifest-only server pack would need the file body; rare enough
        // that we report it and fall back to the env rule.
        anyhow::bail!("server pack lists its mods in manifest.json only");
    }
    if set.is_empty() {
        anyhow::bail!("server pack has no mods/ folder");
    }
    Ok(set)
}

/// Entry names of a remote zip, from its central directory.
pub fn remote_zip_names(url: &str, size: u64) -> anyhow::Result<Vec<String>> {
    names_from_ranges(size, |start, end| cf::fetch_range(url, start, end))
}

/// One file in a zip's central directory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ZipEntry {
    /// With `/`.
    pub name: String,
    pub crc32: u32,
    pub size: u64,
    pub compressed: u64,
    /// 0 stored, 8 deflate.
    pub method: u16,
    /// Where its local header starts.
    pub offset: u64,
}

/// Every entry of a remote zip, from its central directory.
pub fn remote_zip_entries(url: &str, size: u64) -> anyhow::Result<Vec<ZipEntry>> {
    entries_from_ranges(size, SERVER_PACK_TAIL, |start, end| cf::fetch_range(url, start, end))
}

/// One small entry's contents from a remote zip, read by range.
pub fn remote_zip_read(url: &str, e: &ZipEntry) -> anyhow::Result<Vec<u8>> {
    read_entry_with(e, |start, end| cf::fetch_range(url, start, end))
}

/// [`remote_zip_entries`] over any `fetch(start, end_inclusive)`: a ranged
/// server, or bytes in memory in a test. `tail`: how much of the end is read
/// first; the file list is fetched on its own when it starts before that.
pub fn entries_with(size: u64, tail: u64, fetch: impl Fn(u64, u64) -> anyhow::Result<Vec<u8>>) -> anyhow::Result<Vec<ZipEntry>> {
    entries_from_ranges(size, tail, fetch)
}

/// [`remote_zip_read`] over any `fetch(start, end_inclusive)`.
pub fn read_entry_with(
    e: &ZipEntry,
    fetch: impl Fn(u64, u64) -> anyhow::Result<Vec<u8>>,
) -> anyhow::Result<Vec<u8>> {
    use std::io::Read as _;
    if e.size > 16 << 20 || e.compressed > 16 << 20 {
        bail!("{} is too large to read remotely", e.name);
    }
    let head = fetch(e.offset, e.offset + 29)?;
    if !sig_at(&head, 0, [0x50, 0x4b, 0x03, 0x04]) {
        bail!("bad local header for {}", e.name);
    }
    let start = e.offset + 30 + u16_at(&head, 26)? + u16_at(&head, 28)?;
    let data = if e.compressed == 0 {
        Vec::new()
    } else {
        fetch(start, start + e.compressed - 1)?
    };
    let out = match e.method {
        0 => data,
        8 => {
            let mut out = Vec::with_capacity(e.size as usize);
            flate2::read::DeflateDecoder::new(&data[..])
                .take(e.size + 1)
                .read_to_end(&mut out)?;
            out
        }
        m => bail!("{} uses zip method {m}", e.name),
    };
    let mut crc = flate2::Crc::new();
    crc.update(&out);
    if crc.sum() != e.crc32 {
        bail!("{} didn't check out (crc)", e.name);
    }
    Ok(out)
}

/// The central directory is read from the zip's last 4 MB, or fetched on
/// its own when it starts earlier. Larger than this is not a server pack.
const MAX_CD: u64 = 256 << 20;

/// [`remote_zip_names`] over `fetch(start, end_inclusive)`. Bad or hostile
/// data gives an error, never a panic.
fn names_from_ranges(
    size: u64,
    fetch: impl Fn(u64, u64) -> anyhow::Result<Vec<u8>>,
) -> anyhow::Result<Vec<String>> {
    Ok(entries_from_ranges(size, SERVER_PACK_TAIL, fetch)?.into_iter().map(|e| e.name).collect())
}

/// A server pack's end is read in one 4 MB piece: its file list is large.
const SERVER_PACK_TAIL: u64 = 4 * 1024 * 1024;

fn entries_from_ranges(
    size: u64,
    tail_len: u64,
    fetch: impl Fn(u64, u64) -> anyhow::Result<Vec<u8>>,
) -> anyhow::Result<Vec<ZipEntry>> {
    if size < EOCD_LEN as u64 {
        bail!("not a zip ({size} bytes)");
    }
    let tail_start = size.saturating_sub(tail_len);
    let tail = fetch(tail_start, size - 1)?;
    let (cd_offset, cd_size) = find_central_directory(&tail, tail_start)?;
    if cd_size == 0 {
        return Ok(Vec::new());
    }
    let cd_end = cd_offset
        .checked_add(cd_size)
        .filter(|&end| end <= size)
        .ok_or_else(|| anyhow!("the zip's file list runs past its end"))?;
    let cd = if cd_offset >= tail_start {
        let lo = usize::try_from(cd_offset - tail_start)?;
        let hi = lo
            .checked_add(usize::try_from(cd_size)?)
            .ok_or_else(|| anyhow!("bad zip file list"))?;
        tail.get(lo..hi)
            .ok_or_else(|| anyhow!("the zip's file list runs past the data read"))?
            .to_vec()
    } else {
        if cd_size > MAX_CD {
            bail!("the zip's file list is too large ({cd_size} bytes)");
        }
        fetch(cd_offset, cd_end - 1)?
    };
    parse_entries(&cd)
}

const EOCD_LEN: usize = 22;

fn le<const N: usize>(b: &[u8], i: usize) -> anyhow::Result<[u8; N]> {
    i.checked_add(N)
        .and_then(|end| b.get(i..end))
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| anyhow!("truncated zip record"))
}
fn u16_at(b: &[u8], i: usize) -> anyhow::Result<u64> {
    Ok(u16::from_le_bytes(le(b, i)?) as u64)
}
fn u32_at(b: &[u8], i: usize) -> anyhow::Result<u64> {
    Ok(u32::from_le_bytes(le(b, i)?) as u64)
}
fn u64_at(b: &[u8], i: usize) -> anyhow::Result<u64> {
    Ok(u64::from_le_bytes(le(b, i)?))
}
fn sig_at(b: &[u8], i: usize, sig: [u8; 4]) -> bool {
    le::<4>(b, i).is_ok_and(|s| s == sig)
}

/// (offset, size) of the central directory, handling ZIP64.
fn find_central_directory(tail: &[u8], tail_start: u64) -> anyhow::Result<(u64, u64)> {
    let last = tail
        .len()
        .checked_sub(EOCD_LEN)
        .ok_or_else(|| anyhow!("not a zip (too short)"))?;
    let eocd = (0..=last)
        .rev()
        .find(|&i| sig_at(tail, i, [0x50, 0x4b, 0x05, 0x06]))
        .ok_or_else(|| anyhow!("not a zip (no end record)"))?;
    let (mut size, mut offset) = (u32_at(tail, eocd + 12)?, u32_at(tail, eocd + 16)?);
    if (offset == 0xFFFF_FFFF || size == 0xFFFF_FFFF) && eocd >= 20 {
        // ZIP64 locator sits right before the EOCD and points at the ZIP64 EOCD.
        let loc = eocd - 20;
        if sig_at(tail, loc, [0x50, 0x4b, 0x06, 0x07]) {
            let z64 = u64_at(tail, loc + 8)?;
            let i = z64
                .checked_sub(tail_start)
                .and_then(|i| usize::try_from(i).ok())
                .ok_or_else(|| anyhow!("zip64 record outside tail"))?;
            if !sig_at(tail, i, [0x50, 0x4b, 0x06, 0x06]) {
                bail!("bad zip64 end record");
            }
            size = u64_at(tail, i.saturating_add(40))?;
            offset = u64_at(tail, i.saturating_add(48))?;
        }
    }
    Ok((offset, size))
}

#[cfg(test)]
fn parse_central_directory(cd: &[u8]) -> anyhow::Result<Vec<String>> {
    Ok(parse_entries(cd)?.into_iter().map(|e| e.name).collect())
}

fn parse_entries(cd: &[u8]) -> anyhow::Result<Vec<ZipEntry>> {
    let mut names = Vec::new();
    let mut i = 0usize;
    while i.checked_add(46).is_some_and(|end| end <= cd.len())
        && sig_at(cd, i, [0x50, 0x4b, 0x01, 0x02])
    {
        let (n, x, c) = (
            u16_at(cd, i + 28)? as usize,
            u16_at(cd, i + 30)? as usize,
            u16_at(cd, i + 32)? as usize,
        );
        let start = i + 46;
        let name = cd
            .get(start..start + n)
            .ok_or_else(|| anyhow!("truncated central directory"))?;
        let mut e = ZipEntry {
            name: String::from_utf8_lossy(name).replace('\\', "/"),
            crc32: u32_at(cd, i + 16)? as u32,
            compressed: u32_at(cd, i + 20)?,
            size: u32_at(cd, i + 24)?,
            method: u16_at(cd, i + 10)? as u16,
            offset: u32_at(cd, i + 42)?,
        };
        // ZIP64: the extra field carries the values that didn't fit.
        let (mut j, xend) = (start + n, start + n + x);
        while j + 4 <= xend {
            let (id, len) = (u16_at(cd, j)?, u16_at(cd, j + 2)? as usize);
            if id == 1 {
                let mut k = j + 4;
                for v in [&mut e.size, &mut e.compressed, &mut e.offset] {
                    if *v == 0xFFFF_FFFF && k + 8 <= j + 4 + len {
                        *v = u64_at(cd, k)?;
                        k += 8;
                    }
                }
            }
            j += 4 + len;
        }
        names.push(e);
        i = start + n + x + c;
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// ATM10: the server pack carries a manifest (project ids) and its own
    /// jar list; an override jar with no project id of its own (a newer
    /// cc-tweaked than the manifest's) used to be called "left out".
    #[test]
    fn override_jar_without_a_project_matches_by_jar_name() {
        let set = ServerPackSet {
            jars: ["cc-tweaked-1.21.1-forge-1.113.1.jar".to_string(), "jei-1.21.1-neoforge-19.jar".to_string()].into(),
            project_ids: HashSet::from([282001, 238222]),
        };
        let m = Matcher::new(set);
        // Rows with a project keep going by project id alone.
        assert!(m.has("cc-tweaked-1.21.1-forge-1.113.1.jar", 282001));
        assert!(!m.has("cc-tweaked-1.21.1-forge-1.113.1.jar", 999));
        // The override jar: no project, same mod, other version.
        assert!(m.has("cc-tweaked-1.21.1-forge-1.120.2.jar", 0));
        assert!(m.has("CC-Tweaked-1.21.1-forge-1.120.2.JAR", 0));
        // A client jar nobody ships still counts as left out.
        assert!(!m.has("some-client-mod-1.0.jar", 0));
        // Project ids only, no jar names: nothing to compare, as before.
        let ids_only = Matcher::new(ServerPackSet { project_ids: HashSet::from([282001]), ..Default::default() });
        assert!(!ids_only.has("cc-tweaked-1.21.1-forge-1.120.2.jar", 0));
        // Jar names only: unchanged.
        let jars_only = Matcher::new(ServerPackSet { jars: ["a-1.0.jar".to_string()].into(), ..Default::default() });
        assert!(jars_only.has("a-2.0.jar", 0) && jars_only.has("a-2.0.jar", 5) && !jars_only.has("b-1.jar", 0));
    }

    /// The same through [`annotate_with`]: the override jar stays on the
    /// server list, a pack mod the author left out is still flagged.
    #[test]
    fn override_jar_is_not_flagged_as_left_out() {
        use crate::instances::{Addon, Instance, PackRef};
        let mut inst = Instance::default();
        inst.pack = Some(PackRef { project_id: 1, file_id: 2, server_pack_file_id: 3, ..Default::default() });
        let addon = |id: u64, file: &str| Addon {
            project_id: id,
            file_name: file.into(),
            from_pack: true,
            enabled: true,
            class_id: cf::CLASS_MODS,
            ..Default::default()
        };
        inst.addons = vec![
            addon(282001, "cc-tweaked-1.21.1-forge-1.113.1.jar"),
            addon(0, "cc-tweaked-1.21.1-forge-1.120.2.jar"),
            addon(77, "client-thing-1.0.jar"),
        ];
        let mut mods: Vec<crate::model::ModInfo> = inst
            .addons
            .iter()
            .map(|a| crate::model::ModInfo { file_name: a.file_name.clone(), ..Default::default() })
            .collect();
        let pack = |_: &PackRef| -> anyhow::Result<ServerPackSet> {
            Ok(ServerPackSet {
                jars: ["cc-tweaked-1.21.1-forge-1.113.1.jar".to_string()].into(),
                project_ids: HashSet::from([282001]),
            })
        };
        let none = |_: &[PathBuf]| HashMap::new();
        let no_slugs = |_: &[(String, String)]| HashMap::new();
        let no_jar = |_: &std::path::Path| -> Option<String> { None };
        annotate_with(&mut mods, &inst, &HashSet::new(), &pack, &none, &no_slugs, &no_jar);
        assert_eq!(mods[0].wont_sync, None);
        assert_eq!(mods[1].wont_sync, None, "override jar sits beside the manifest copy");
        assert!(mods[2].wont_sync.is_some());
    }

    #[test]
    fn slug_from_page() {
        assert_eq!(cf_slug("https://www.curseforge.com/minecraft/mc-mods/jei"), Some("jei"));
        assert_eq!(cf_slug("https://www.curseforge.com/minecraft/mc-mods/jei/files?x=1"), Some("jei"));
        assert_eq!(cf_slug("https://modrinth.com/mod/jei"), None);
        assert_eq!(cf_slug(""), None);
    }

    /// A pack version whose server pack can't be read (TNP Limitless 8
    /// 1.80.0: the author replaced it and the recorded file is gone). A pack
    /// mod CurseForge doesn't tag but Modrinth calls client-only (Inventory
    /// Profiles Next) must still stay off the server.
    #[test]
    fn untagged_pack_mods_go_by_modrinth_without_a_server_pack() {
        use crate::instances::{Addon, Instance, PackRef};
        let mut inst = Instance::default();
        inst.pack = Some(PackRef { project_id: 1, file_id: 2, server_pack_file_id: 3, ..Default::default() });
        let addon = |id: u64, file: &str, env: &str| Addon {
            project_id: id,
            file_name: file.into(),
            from_pack: true,
            enabled: true,
            env: env.into(),
            class_id: cf::CLASS_MODS,
            ..Default::default()
        };
        inst.addons = vec![addon(10, "ipn.jar", ""), addon(11, "tagged-both.jar", "both"), addon(12, "illager.jar", "")];
        let fresh = || -> Vec<crate::model::ModInfo> {
            ["ipn.jar", "tagged-both.jar", "illager.jar"]
                .map(|f| crate::model::ModInfo { file_name: f.into(), ..Default::default() })
                .to_vec()
        };
        let gone = |_: &PackRef| -> anyhow::Result<ServerPackSet> { Err(anyhow!("404")) };
        // Modrinth: IPN and the both-tagged mod are client-only there.
        let modrinth = |paths: &[PathBuf]| -> HashMap<String, String> {
            paths
                .iter()
                .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                .filter(|n| n == "ipn.jar" || n == "tagged-both.jar")
                .map(|n| (n, "client".to_string()))
                .collect()
        };
        let no_slugs = |_: &[(String, String)]| HashMap::new();
        let no_jar = |_: &std::path::Path| -> Option<String> { None };

        let mut mods = fresh();
        let a = annotate_with(&mut mods, &inst, &HashSet::new(), &gone, &modrinth, &no_slugs, &no_jar);
        assert_eq!(mods[0].wont_sync.as_deref(), Some("Client-only on Modrinth"));
        assert_eq!(mods[0].side, "client");
        assert_eq!(a.tagged, HashSet::from(["ipn.jar".to_string()]));
        // CurseForge's own tag says the server needs it: it outranks Modrinth.
        assert_eq!(mods[1].wont_sync, None);
        // Nobody knows: it goes along, as before.
        assert_eq!(mods[2].wont_sync, None);
        assert_eq!(a.flagged, 1);
        // No raw API error for the player.
        assert_eq!(a.note.as_deref(), Some("Couldn't read the server pack. Using CurseForge's tags instead."));

        // "Sync anyway" still wins.
        let mut mods = fresh();
        annotate_with(&mut mods, &inst, &HashSet::from([10]), &gone, &modrinth, &no_slugs, &no_jar);
        assert_eq!(mods[0].wont_sync, None);

        // With a readable server pack, it alone decides for pack mods.
        let pack = |_: &PackRef| -> anyhow::Result<ServerPackSet> {
            Ok(ServerPackSet { jars: ["ipn.jar".to_string()].into(), ..Default::default() })
        };
        let mut mods = fresh();
        annotate_with(&mut mods, &inst, &HashSet::new(), &pack, &modrinth, &no_slugs, &no_jar);
        assert_eq!(mods[0].wont_sync, None);
        assert!(mods[1].wont_sync.is_some() && mods[2].wont_sync.is_some());
    }

    /// A mod on GitHub only: neither site knows it, but its jar says it is
    /// client-only (Mob Map Icons). It stays off the server like a
    /// Modrinth-says-client one, "Sync anyway" still sends it, and a site's
    /// word outranks the jar.
    #[test]
    fn a_jar_that_says_client_only_stays_off_the_server() {
        use crate::instances::{Addon, Instance, PackRef};
        let mut inst = Instance::default();
        inst.pack = Some(PackRef { project_id: 1, file_id: 2, server_pack_file_id: 0, ..Default::default() });
        let addon = |id: u64, file: &str, env: &str, from_pack: bool| Addon {
            project_id: id,
            file_name: file.into(),
            from_pack,
            enabled: true,
            env: env.into(),
            class_id: cf::CLASS_MODS,
            ..Default::default()
        };
        inst.addons = vec![
            addon(20, "mob-map-icons.jar", "", false),
            addon(21, "cf-says-both.jar", "both", false),
            addon(22, "mr-says-both.jar", "", false),
            addon(23, "pack-mod.jar", "", true),
        ];
        let fresh = || -> Vec<crate::model::ModInfo> {
            ["mob-map-icons.jar", "cf-says-both.jar", "mr-says-both.jar", "pack-mod.jar", "loose.jar"]
                .map(|f| crate::model::ModInfo { file_name: f.into(), ..Default::default() })
                .to_vec()
        };
        let gone = |_: &PackRef| -> anyhow::Result<ServerPackSet> { Err(anyhow!("404")) };
        let modrinth = |paths: &[PathBuf]| -> HashMap<String, String> {
            paths
                .iter()
                .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                .filter(|n| n == "mr-says-both.jar")
                .map(|n| (n, "both".to_string()))
                .collect()
        };
        let no_slugs = |_: &[(String, String)]| HashMap::new();
        // Every jar claims client-only; the sites above must still win.
        let jar = |_: &std::path::Path| Some("client".to_string());

        let mut mods = fresh();
        let a = annotate_with(&mut mods, &inst, &HashSet::new(), &gone, &modrinth, &no_slugs, &jar);
        assert!(a.tagged.is_empty(), "the jar's word is no site's tag");
        // Tracked, on neither site: a won't-sync the user can override.
        assert_eq!(mods[0].wont_sync.as_deref(), Some("Client-only (from the jar)"));
        assert_eq!(mods[0].side, "client");
        // CurseForge and Modrinth say the server needs it: the jar doesn't outrank them.
        assert_eq!(mods[1].wont_sync, None);
        assert_eq!(mods[2].wont_sync, None);
        assert_eq!(mods[2].side, "both");
        // A pack mod with no tag follows the same rule when there is no server pack.
        assert_eq!(mods[3].wont_sync.as_deref(), Some("Client-only (from the jar)"));
        // Not in the instance's list at all: its side is the jar's word.
        assert_eq!(mods[4].side, "client");

        // "Sync anyway" still sends it.
        let mut mods = fresh();
        annotate_with(&mut mods, &inst, &HashSet::from([20]), &gone, &modrinth, &no_slugs, &jar);
        assert_eq!(mods[0].wont_sync, None);
        assert_eq!(mods[0].side, "");

        // A jar that says nothing leaves it alone.
        let mut mods = fresh();
        annotate_with(&mut mods, &inst, &HashSet::new(), &gone, &modrinth, &no_slugs, &|_| None);
        assert!(mods.iter().all(|m| m.wont_sync.is_none()));
    }

    /// Async Locator Refined: CurseForge's file says "Server", and the jar
    /// has a `displayTest`, which the scan reads as client-only. The mod the
    /// player added must still be a row to Add (and show in the chip), not
    /// one kept off the server.
    #[test]
    fn a_server_only_mod_the_player_added_is_one_to_sync() {
        use crate::instances::{Addon, Instance, PackRef};
        use crate::model::{DiffStatus, ModInfo};
        use crate::rigsync::{Group, diff_mods, join_check, to_add};
        let mut inst = Instance::default();
        inst.pack = Some(PackRef { project_id: 1, file_id: 2, server_pack_file_id: 3, ..Default::default() });
        let addon = |id: u64, file: &str, env: &str| Addon {
            project_id: id,
            file_name: file.into(),
            from_pack: false,
            enabled: true,
            env: env.into(),
            class_id: cf::CLASS_MODS,
            ..Default::default()
        };
        inst.addons = vec![
            addon(30, "async-locator-refined.jar", "server"),
            addon(31, "mr-says-server.jar", ""),
            addon(32, "really-client.jar", ""),
            addon(33, "cf-says-client.jar", "client"),
        ];
        // As the scan hands them over: every jar has a displayTest.
        let fresh = || -> Vec<ModInfo> {
            ["async-locator-refined.jar", "mr-says-server.jar", "really-client.jar", "cf-says-client.jar"]
                .map(|f| ModInfo { file_name: f.into(), side: "client".into(), ..Default::default() })
                .to_vec()
        };
        let pack = |_: &PackRef| -> anyhow::Result<ServerPackSet> { Ok(ServerPackSet { jars: ["other.jar".to_string()].into(), ..Default::default() }) };
        let modrinth = |paths: &[PathBuf]| -> HashMap<String, String> {
            paths
                .iter()
                .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                .filter_map(|n| match n.as_str() {
                    "mr-says-server.jar" => Some((n, "server".to_string())),
                    "really-client.jar" | "cf-says-client.jar" => Some((n, "client".to_string())),
                    _ => None,
                })
                .collect()
        };
        let no_slugs = |_: &[(String, String)]| HashMap::new();
        let no_jar = |_: &std::path::Path| -> Option<String> { None };
        let mut mods = fresh();
        annotate_with(&mut mods, &inst, &HashSet::new(), &pack, &modrinth, &no_slugs, &no_jar);
        let diff = diff_mods(&mods, &[]);
        let group = |file: &str| diff.iter().find(|d| d.client.as_ref().is_some_and(|c| c.file_name == file)).map(Group::of);
        // The site that says the server needs it outranks the jar's guess.
        assert_eq!(mods[0].side, "server");
        assert_eq!(group("async-locator-refined.jar"), Some(Group::Add));
        assert_eq!(mods[1].side, "server");
        assert_eq!(group("mr-says-server.jar"), Some(Group::Add));
        // Nobody says otherwise, or a site says client: it stays off the server.
        assert_eq!(group("really-client.jar"), Some(Group::KeptOff));
        assert_eq!(group("cf-says-client.jar"), Some(Group::KeptOff));
        // What the chip, the panel's count and "Add to server" are worked out from.
        assert!(diff.iter().filter(|d| d.status == DiffStatus::OnlyClient).count() == 4);
        let check = join_check(&diff, &HashSet::new(), None, None);
        assert_eq!(check.only_pack.len(), 2, "{check:?}");
        assert!(check.only_pack.iter().any(|n| n.contains("async-locator-refined")), "{check:?}");
        let add: Vec<String> = to_add(&diff, &HashSet::new()).iter().filter_map(|d| d.client.as_ref().map(|c| c.file_name.clone())).collect();
        assert_eq!(add, ["async-locator-refined.jar", "mr-says-server.jar"]);
    }

    #[test]
    fn a_replaced_server_pack_is_followed() {
        let set = |j: &str| ServerPackSet { jars: [j.to_string()].into(), ..Default::default() };
        let read = |id: u64| match id {
            9612933 => Ok(set("new.jar")),
            _ => Err(anyhow!("file {id} not found")),
        };
        // The recorded file is gone; the pack file names its replacement.
        let (id, got) = read_or_replaced(9612710, read, || Ok(9612933)).unwrap();
        assert_eq!(id, 9612933);
        assert!(got.jars.contains("new.jar"));
        // The recorded one works: the pack file isn't asked.
        let (id, _) = read_or_replaced(9612933, read, || panic!("asked")).unwrap();
        assert_eq!(id, 9612933);
        // Same id, none, or the lookup fails: the first error stands.
        for now in [Ok(9612710), Ok(0), Err(anyhow!("offline"))] {
            let e = read_or_replaced(9612710, read, || now).unwrap_err();
            assert!(e.to_string().contains("9612710"), "{e}");
        }
    }

    #[test]
    fn stems() {
        assert_eq!(jar_stem("papi-neoforge-1.21.1-1.2.1.jar"), "papi");
        assert_eq!(jar_stem("papi-1.21.1-neoforge-1.1.3.jar"), "papi");
        assert_eq!(
            jar_stem("ExtendedAE-1.21-2.2.36-neoforge.jar"),
            "extendedae"
        );
    }

    #[test]
    fn reads_central_directory_of_a_real_zip() {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut buf);
            let o = zip::write::SimpleFileOptions::default();
            for n in ["mods/a.jar", "config/b.toml", "mods/c-1.0.jar"] {
                z.start_file(n, o).unwrap();
                z.write_all(b"x").unwrap();
            }
            z.finish().unwrap();
        }
        let bytes = buf.into_inner();
        let (off, size) = find_central_directory(&bytes, 0).unwrap();
        let names = parse_central_directory(&bytes[off as usize..(off + size) as usize]).unwrap();
        assert_eq!(names, ["mods/a.jar", "config/b.toml", "mods/c-1.0.jar"]);
    }

    fn small_zip() -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut buf);
            let o = zip::write::SimpleFileOptions::default();
            for n in ["mods/a.jar", "mods/b.jar"] {
                z.start_file(n, o).unwrap();
                z.write_all(b"x").unwrap();
            }
            z.finish().unwrap();
        }
        buf.into_inner()
    }

    /// Serves ranges of `data` the way a CDN would (clamped at the end).
    fn ranges(data: &[u8]) -> impl Fn(u64, u64) -> anyhow::Result<Vec<u8>> + '_ {
        |start, end| {
            let s = (start as usize).min(data.len());
            let e = (end as usize + 1).min(data.len()).max(s);
            Ok(data[s..e].to_vec())
        }
    }

    #[test]
    fn remote_names_from_ranges() {
        let zip = small_zip();
        let names = names_from_ranges(zip.len() as u64, ranges(&zip)).unwrap();
        assert_eq!(names, ["mods/a.jar", "mods/b.jar"]);
    }

    #[test]
    fn bad_remote_data_is_an_error_not_a_panic() {
        // Size 0 used to underflow `size - 1`.
        assert!(names_from_ranges(0, |_, _| Ok(Vec::new())).is_err());
        // The server sends less than asked, or nothing.
        assert!(names_from_ranges(1000, |_, _| Ok(Vec::new())).is_err());
        assert!(names_from_ranges(1000, |_, _| Ok(vec![0x50, 0x4b, 0x05, 0x06])).is_err());

        let zip = small_zip();
        let eocd = zip.len() - 22;
        // Central directory offset and size pointing anywhere.
        for (off, size) in [
            (0xFFFF_FFF0u32, 10u32),
            (0, 0xFFFF_FFF0),
            (zip.len() as u32 - 5, 100),
        ] {
            let mut z = zip.clone();
            z[eocd + 12..eocd + 16].copy_from_slice(&size.to_le_bytes());
            z[eocd + 16..eocd + 20].copy_from_slice(&off.to_le_bytes());
            let _ = names_from_ranges(z.len() as u64, ranges(&z));
        }
        // ZIP64 markers with a locator that points past the data.
        let mut z = vec![0u8; 64];
        z.extend_from_slice(&[0x50, 0x4b, 0x06, 0x07, 0, 0, 0, 0]);
        z.extend_from_slice(&u64::MAX.to_le_bytes());
        z.extend_from_slice(&[0, 0, 0, 0]);
        z.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0]);
        z.extend_from_slice(&[0xFF; 8]);
        z.extend_from_slice(&[0, 0]);
        assert!(names_from_ranges(z.len() as u64, ranges(&z)).is_err());
        // Locator pointing inside the tail but at too few bytes.
        let n = z.len();
        let at = (n - 22 - 20 + 8) as usize;
        z[at..at + 8].copy_from_slice(&((n - 10) as u64).to_le_bytes());
        assert!(find_central_directory(&z, 0).is_err());

        // Truncated and garbage central directories.
        let mut cd = vec![0x50, 0x4b, 0x01, 0x02];
        cd.extend_from_slice(&[0xFF; 60]);
        assert!(parse_central_directory(&cd).is_err());
        assert!(parse_central_directory(&[0x50, 0x4b, 0x01]).unwrap().is_empty());
        assert!(find_central_directory(&[1, 2, 3], 0).is_err());
    }
}
