//! Folder scan and jar metadata. Ported from mod-sync's `scanner.go`.

use crate::model::ModInfo;
use serde::Deserialize;
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Metadata files in the order mod-sync trusts them.
const METADATA_PRIORITY: [&str; 4] = [
    "META-INF/neoforge.mods.toml",
    "META-INF/mods.toml",
    "fabric.mod.json",
    "META-INF/MANIFEST.MF",
];

/// Manifest titles that name a build tool or loader, not the mod.
const BAD_MANIFEST_TITLES: [&str; 11] = [
    "jar",
    "neoforge",
    "forge",
    "fabric",
    "minecraft",
    "mod",
    "common",
    "api",
    "core",
    "library",
    "loader",
];

/// Jar metadata keyed by name, size and mtime, kept across runs. Opening every
/// jar over the `Q:` share takes about a minute; a cache hit needs only the
/// directory listing.
static CACHE: Mutex<Option<HashMap<String, ModInfo>>> = Mutex::new(None);

/// When [`CACHE`] was last used.
static USED: Mutex<Option<Instant>> = Mutex::new(None);

/// Lets go of [`CACHE`] when no folder was scanned for `idle`; the next scan
/// reads it from disk again. Whether it did.
pub fn unload_idle(idle: Duration) -> bool {
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let unused = USED.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|t| t.elapsed() >= idle);
    unused && cache.take().is_some()
}

/// Parallel jar reads hide the share's per-file latency on a cold scan.
const SCAN_THREADS: usize = 16;

fn cache_path() -> Option<PathBuf> {
    crate::paths::dirs().map(|d| d.cache_dir().join("scan-cache.json"))
}

fn cache_key(m: &ModInfo) -> String {
    // "2": jars that only wrap the real mod (jar in jar) are read through it now.
    format!("2|{}|{}|{}", m.file_name, m.file_size, m.modified)
}

fn with_cache<T>(f: impl FnOnce(&mut HashMap<String, ModInfo>) -> T) -> T {
    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    *USED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    let cache = guard.get_or_insert_with(|| {
        cache_path()
            .and_then(|p| fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    });
    f(cache)
}

fn save_cache() {
    let Some(path) = cache_path() else { return };
    let bytes = with_cache(|c| serde_json::to_vec(c));
    if let Ok(bytes) = bytes {
        let _ = fs::create_dir_all(path.parent().unwrap_or(&path));
        let _ = fs::write(path, bytes);
    }
}

/// Reads every `.jar` directly under `dir`. Jars that fail to open are still
/// listed, named after their file.
pub fn scan_folder(dir: &Path) -> anyhow::Result<Vec<ModInfo>> {
    let mut mods = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let meta = entry.metadata()?;
        if !meta.is_file() || !name.to_ascii_lowercase().ends_with(".jar") {
            continue;
        }
        mods.push(ModInfo {
            file_name: name,
            file_size: meta.len(),
            modified: meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs() as i64),
            ..Default::default()
        });
    }

    let misses: Vec<usize> = with_cache(|c| {
        (0..mods.len())
            .filter(|&i| match c.get(&cache_key(&mods[i])) {
                Some(hit) => {
                    mods[i] = hit.clone();
                    false
                }
                None => true,
            })
            .collect()
    });

    if !misses.is_empty() {
        let started = std::time::Instant::now();
        let next = AtomicUsize::new(0);
        let read: Vec<(usize, ModInfo)> = std::thread::scope(|s| {
            let workers: Vec<_> = (0..SCAN_THREADS.min(misses.len()))
                .map(|_| {
                    s.spawn(|| {
                        let mut out = Vec::new();
                        while let Some(&i) = misses.get(next.fetch_add(1, Ordering::Relaxed)) {
                            let mut m = mods[i].clone();
                            read_jar_metadata(&dir.join(&m.file_name), &mut m);
                            if m.mod_name.is_empty() {
                                m.mod_name = strip_version_suffix(&m.file_name);
                            }
                            out.push((i, m));
                        }
                        out
                    })
                })
                .collect();
            workers
                .into_iter()
                .flat_map(|w| w.join().unwrap_or_default())
                .collect()
        });
        with_cache(|c| {
            for (_, m) in &read {
                c.insert(cache_key(m), m.clone());
            }
        });
        for (i, m) in read {
            mods[i] = m;
        }
        save_cache();
        crate::synctiming::add("jar reads (not in cache)", "jars", started.elapsed(), misses.len() as u64, false);
    }

    mods.sort_by_key(|m| m.mod_name.to_lowercase());
    Ok(mods)
}

/// What one jar says about itself (id, name, version, side); the file name
/// stands in for what it doesn't say. For a file that isn't in a mods folder
/// yet, like a dropped one.
pub fn scan_file(path: &Path) -> ModInfo {
    let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut m = ModInfo { file_name, file_size: fs::metadata(path).map_or(0, |x| x.len()), ..Default::default() };
    read_jar_metadata(path, &mut m);
    if m.mod_name.is_empty() {
        m.mod_name = strip_version_suffix(&m.file_name);
    }
    m
}

fn read_jar_metadata(path: &Path, m: &mut ModInfo) {
    let Ok(file) = fs::File::open(path) else {
        return;
    };
    let Ok(mut zip) = zip::ZipArchive::new(file) else {
        return;
    };
    read_zip_metadata(&mut zip, m);
}

/// [`read_jar_metadata`] on an open jar (name, version, side).
pub(crate) fn read_zip_metadata<R: Read + std::io::Seek>(zip: &mut zip::ZipArchive<R>, m: &mut ModInfo) {
    read_zip_with(zip, m, true);
}

fn read_zip_with<R: Read + std::io::Seek>(zip: &mut zip::ZipArchive<R>, m: &mut ModInfo, look_inside: bool) {
    for meta in METADATA_PRIORITY {
        let Some(text) = read_entry(zip, meta) else {
            continue;
        };
        match meta {
            "META-INF/neoforge.mods.toml" | "META-INF/mods.toml" => read_mods_toml(&text, m),
            "fabric.mod.json" => read_fabric_json(&text, m),
            _ => read_manifest(&text, m),
        }
        if !m.mod_id.is_empty() {
            break;
        }
    }
    if m.mod_id.is_empty() && look_inside {
        read_nested(zip, m);
    }
    resolve_version(zip, m);
}

/// A "standalone" build holds the real mod under `META-INF/jarjar` and says
/// nothing of its own (its manifest calls it "standaloneJar", MezzConfig's
/// does): the first jar inside that names a mod gives the id, name, version
/// and side. One level only.
fn read_nested<R: Read + std::io::Seek>(zip: &mut zip::ZipArchive<R>, m: &mut ModInfo) {
    let names: Vec<String> = zip
        .file_names()
        .filter(|n| n.starts_with("META-INF/jarjar/") && n.to_ascii_lowercase().ends_with(".jar"))
        .map(str::to_string)
        .collect();
    for name in names {
        let Ok(mut entry) = zip.by_name(&name) else { continue };
        if entry.size() > 64 << 20 {
            continue;
        }
        let mut bytes = Vec::with_capacity(entry.size() as usize);
        if entry.read_to_end(&mut bytes).is_err() {
            continue;
        }
        drop(entry);
        let Ok(mut inner) = zip::ZipArchive::new(std::io::Cursor::new(bytes)) else { continue };
        let mut found = ModInfo { file_name: m.file_name.clone(), ..Default::default() };
        read_zip_with(&mut inner, &mut found, false);
        if found.mod_id.is_empty() {
            continue;
        }
        m.mod_id = found.mod_id;
        m.mod_name = found.mod_name;
        m.version = found.version;
        if !found.side.is_empty() {
            m.side = found.side;
        }
        return;
    }
}

fn read_entry<R: Read + std::io::Seek>(zip: &mut zip::ZipArchive<R>, name: &str) -> Option<String> {
    let mut f = zip.by_name(name).ok()?;
    let mut s = String::new();
    f.by_ref().take(256 * 1024).read_to_string(&mut s).ok()?;
    Some(s)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModsToml {
    #[serde(default)]
    mods: Vec<ModsTomlEntry>,
    /// Forge 1.20+: the mod only runs on the client.
    #[serde(default)]
    client_side_only: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModsTomlEntry {
    #[serde(default)]
    mod_id: String,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    version: String,
    /// "IGNORE_ALL_VERSION": servers don't need it (a client-only mod).
    #[serde(default)]
    display_test: String,
}

fn read_mods_toml(text: &str, m: &mut ModInfo) {
    let Ok(data) = toml::from_str::<ModsToml>(text) else {
        return;
    };
    let client_only = data.client_side_only;
    let Some(first) = data.mods.into_iter().next() else {
        return;
    };
    // Either "ignore" setting: a server without it still lets players in.
    if client_only
        || first.display_test.eq_ignore_ascii_case("IGNORE_ALL_VERSION")
        || first.display_test.eq_ignore_ascii_case("IGNORE_SERVER_VERSION")
    {
        m.side = "client".into();
    }
    m.mod_id = first.mod_id;
    m.mod_name = first.display_name;
    m.version = first.version;
}

fn read_fabric_json(text: &str, m: &mut ModInfo) {
    #[derive(Deserialize)]
    struct Fabric {
        #[serde(default)]
        id: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        version: String,
        #[serde(default)]
        environment: String,
    }
    let Ok(data) = serde_json::from_str::<Fabric>(text) else {
        return;
    };
    m.mod_id = data.id;
    m.mod_name = data.name;
    m.version = data.version;
    m.side = match data.environment.trim().to_ascii_lowercase().as_str() {
        "client" => "client".into(),
        "server" => "server".into(),
        "*" | "both" => "both".into(),
        _ => String::new(),
    };
}

fn read_manifest(text: &str, m: &mut ModInfo) {
    for line in text.lines().map(str::trim) {
        if let Some(t) = line.strip_prefix("Implementation-Title:") {
            let t = t.trim();
            if !BAD_MANIFEST_TITLES.contains(&t.to_ascii_lowercase().as_str()) {
                m.mod_name = t.to_string();
            }
        } else if let Some(v) = line.strip_prefix("Implementation-Version:") {
            m.version = v.trim().to_string();
        }
    }
}

/// mods.toml often says `version="${file.jarVersion}"`; the loader fills that
/// from the manifest at runtime, so we do the same, then fall back to the
/// version in the file name.
fn resolve_version<R: Read + std::io::Seek>(zip: &mut zip::ZipArchive<R>, m: &mut ModInfo) {
    if !m.version.is_empty() && !m.version.contains("${") {
        return;
    }
    if let Some(text) = read_entry(zip, "META-INF/MANIFEST.MF") {
        let v = text
            .lines()
            .find_map(|l| l.trim().strip_prefix("Implementation-Version:"))
            .map(str::trim)
            .unwrap_or("");
        if !v.is_empty() && !v.contains("${") {
            m.version = v.to_string();
            return;
        }
    }
    let from_name = version_from_file_name(&m.file_name);
    if !from_name.is_empty() || m.version.contains("${") {
        m.version = from_name;
    }
}

pub fn looks_like_version(s: &str) -> bool {
    let Some(c) = s.chars().next() else {
        return false;
    };
    if c.is_ascii_digit() {
        return true;
    }
    let l = s.to_ascii_lowercase();
    // "v1.2", but not a word like "villagers".
    if let Some(rest) = l.strip_prefix('v') {
        return rest.starts_with(|c: char| c.is_ascii_digit());
    }
    ["beta", "alpha", "rc", "pre", "release", "snapshot"]
        .iter()
        .any(|p| l.starts_with(p))
}

fn is_loader_token(s: &str) -> bool {
    matches!(s, "neoforge" | "forge" | "fabric" | "quilt" | "neo")
}

fn is_mc_version_token(s: &str) -> bool {
    s.starts_with("mc1.") || s.starts_with("mc1_")
}

/// A bare MC version like "1.21" / "1.21.1". 1.21 is the last 1.x
/// release, so "1.38.0" is a mod version.
fn looks_like_minecraft_version(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("1.") else {
        return false;
    };
    let minor = rest.split('.').next().unwrap_or("");
    minor.parse::<u32>().is_ok_and(|n| (7..=21).contains(&n))
}

/// "1.7.0" ("1.7.0+mc1.21.1"): Minecraft never names a release "1.N.0", so
/// where nothing else in a name is a version, this is the mod's.
fn ends_in_zero(s: &str) -> bool {
    let n: Vec<&str> = s.split('+').next().unwrap_or("").split('.').collect();
    n.len() == 3 && n[2] == "0"
}

/// "not_enough_glyphs-1.21.1-4.5.1.jar" -> "4.5.1",
/// "ExtendedAE-1.21-2.2.36-neoforge.jar" -> "2.2.36".
pub fn version_from_file_name(file_name: &str) -> String {
    let name = file_name.to_ascii_lowercase();
    let name = name.trim_end_matches(".jar");
    let parts: Vec<&str> = name.split('-').collect();
    let noise =
        |s: &str| is_loader_token(s) || is_mc_version_token(s) || looks_like_minecraft_version(s);
    let find = |noise: &dyn Fn(&str) -> bool| (1..parts.len()).find(|&i| looks_like_version(parts[i]) && !noise(parts[i]));
    // A second look for "tool-1.21.1-1.7.0", whose own version reads as Minecraft's.
    let zero = |s: &str| noise(s) && !(looks_like_minecraft_version(s) && ends_in_zero(s));
    let Some(start) = find(&noise).or_else(|| find(&zero)) else {
        return String::new();
    };
    parts[start..]
        .iter()
        .enumerate()
        .filter(|&(i, s)| i == 0 || !noise(s))
        .map(|(_, s)| s)
        .copied()
        .collect::<Vec<_>>()
        .join("-")
}

/// The version a jar states, else the one in its file name.
pub fn version_or_from_name(version: &str, file_name: &str) -> String {
    if version.is_empty() { version_from_file_name(file_name) } else { version.to_string() }
}

/// The version to show for a jar: `version_from_file_name` without
/// "+neoforge" / "+mc1.21.1" tags or a " (2)" copy suffix.
/// "minimapshapes_xaero-0.1.0+neoforge-1.21.1.jar" -> "0.1.0".
pub fn short_version(file_name: &str) -> String {
    let v = version_from_file_name(file_name);
    let v = match v.rfind(" (") {
        Some(i) if v.ends_with(')') => &v[..i],
        _ => &v,
    };
    let v = v
        .split('+')
        .enumerate()
        .filter(|&(i, p)| {
            // The first is the version the name was read from.
            let own = i == 0 && ends_in_zero(p);
            let p = p.strip_prefix("mc").unwrap_or(p);
            !p.is_empty() && !is_loader_token(p) && (own || !looks_like_minecraft_version(p))
        })
        .map(|(_, p)| p)
        .collect::<Vec<_>>()
        .join("+");
    // "TNP-Limitless-8-1.78.1" reads as "8-1.78.1": the pack's own number
    // glued to the version. A bare whole number before a dash and a dotted
    // version is that number, not part of the version.
    if let Some((head, rest)) = v.split_once('-')
        && !head.is_empty()
        && head.chars().all(|c| c.is_ascii_digit())
        && rest.starts_with(|c: char| c.is_ascii_digit())
        && rest.contains('.')
    {
        return rest.to_string();
    }
    v
}

/// The version to show beside a mod that changes: [`short_version`], else a
/// dotted number set apart some other way, else the whole name.
/// "drippyloadingscreen_neoforge_3.1.5_MC_1.21.1.jar" -> "3.1.5",
/// "Explorify v1.6.5.mod.jar" -> "v1.6.5".
pub fn shown_version(file_name: &str) -> String {
    if let Some(v) = beside_year_minecraft(file_name) {
        return v;
    }
    let trim = |s: &str| s.strip_suffix(".mod").unwrap_or(s).to_string();
    let v = short_version(file_name);
    if !v.is_empty() {
        return trim(&v);
    }
    let name = file_name.to_ascii_lowercase();
    let stem = name.trim_end_matches(".jar");
    stem.split(['-', '_', ' ', '+'])
        .map(trim)
        .find(|p| p.contains('.') && looks_like_version(p) && !looks_like_minecraft_version(p))
        .unwrap_or_else(|| file_name.trim_end_matches(".jar").to_string())
}

/// The mod's version in a name that also has a Minecraft version named by
/// year: "1.17.2" of "ImmediatelyFast-Fabric-1.17.2-26.3.jar". `None` when
/// there's no such pair ("cloth-config-fabric-26.3.172.jar").
fn beside_year_minecraft(file_name: &str) -> Option<String> {
    let name = file_name.to_ascii_lowercase();
    let parts: Vec<&str> = name.trim_end_matches(".jar").split(['-', '+']).collect();
    // "26.3", "mc26.3", "26.3.0": how many numbers it has.
    let year = |s: &str| {
        let n: Vec<u32> = s.strip_prefix("mc").unwrap_or(s).split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
        (matches!(n.len(), 2 | 3) && (26..=40).contains(&n[0]) && (1..=4).contains(&n[1]) && n.get(2).is_none_or(|p| *p < 10)).then_some(n.len())
    };
    let tag = parts.iter().find(|p| year(p).is_some())?;
    let rest: Vec<&str> = parts.iter().copied().filter(|p| year(p).is_none()).collect();
    let start = rest.iter().position(|p| p.contains('.') && looks_like_version(p))?;
    // "jei-1.21.1-26.3.1": that one is the mod's, for Minecraft 1.21.1.
    if looks_like_minecraft_version(rest[start]) && year(tag) == Some(3) && !tag.starts_with("mc") {
        return None;
    }
    Some(rest[start..].iter().copied().take_while(|p| looks_like_version(p)).collect::<Vec<_>>().join("-"))
}

/// The file name without any version-like part, wherever it sits (the first
/// part is the mod's own and stays): "mezz_config-1.21.1-neoforge-0.7.6-standalone.jar"
/// -> "mezz_config-neoforge-standalone". Two builds of a mod whose name has a
/// word after the version come out the same.
pub fn strip_all_versions(file_name: &str) -> String {
    let name = file_name.strip_suffix(".jar").unwrap_or(file_name);
    name.split('-').enumerate().filter(|(i, p)| *i == 0 || !looks_like_version(p)).map(|(_, p)| p).collect::<Vec<_>>().join("-")
}

/// "journeymap-neoforge-1.21.1-6.0.0-beta.77.jar" -> "journeymap-neoforge".
pub fn strip_version_suffix(file_name: &str) -> String {
    let name = file_name.strip_suffix(".jar").unwrap_or(file_name);
    let parts: Vec<&str> = name.split('-').collect();
    let mut end = parts.len();
    while end > 0 && looks_like_version(parts[end - 1]) {
        end -= 1;
    }
    if end == 0 {
        return parts[0].to_string();
    }
    parts[..end].join("-")
}

/// A version part as (leading number, the rest): "24w46a" is (Some(24), "w46a").
fn part_key(p: &str) -> (Option<u64>, &str) {
    let end = p.find(|c: char| !c.is_ascii_digit()).unwrap_or(p.len());
    match p[..end].parse::<u64>() {
        Ok(n) => (Some(n), &p[end..]),
        // No digits, or too many to fit: compare as text only.
        Err(_) => (None, p),
    }
}

/// Numeric-aware version compare. Each dot-separated part compares by its
/// leading number first, then by the rest as text ("26" > "24w46a" > "1");
/// a part with no number sorts before any with one.
///
/// It has to be a true total order: `sort_by` panics ("user-provided comparison
/// function does not correctly implement a total order") when the order has
/// cycles, and mixing "26.1" with snapshots like "22w42a" made one when a
/// number and text were compared as plain text. A Modrinth resource pack
/// listing both crashed the whole app that way.
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let a = a.trim_start_matches('v');
    let b = b.trim_start_matches('v');
    if a == b {
        return Ordering::Equal;
    }
    let mut ap = a.split('.');
    let mut bp = b.split('.');
    loop {
        let (x, y) = match (ap.next(), bp.next()) {
            (Some(x), Some(y)) => (x, y),
            // The shorter one is older: "1.2" < "1.2.1".
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (None, None) => return Ordering::Equal,
        };
        let ord = part_key(x).cmp(&part_key(y));
        if ord != Ordering::Equal {
            return ord;
        }
    }
}

/// Checks `cmp` is a total order on random version-like strings (releases,
/// snapshots, tags, junk, non-ASCII), the way `sort_by` needs it: a
/// comparator that breaks it can panic the sort, and a crashed sort took
/// the whole app down. Shared by every version compare's tests.
#[cfg(test)]
pub(crate) fn check_total_order(cmp: impl Fn(&str, &str) -> std::cmp::Ordering) {
    use std::cmp::Ordering;
    const BITS: [&str; 30] = [
        "0", "1", "2", "9", "10", "21", "26", "007", "99999999999999999999999", ".", ".", ".", "-", "+", "v", "V", "w",
        "a", "b", "pre", "rc", "x", "snapshot", " ", "_", "\u{e9}", "\u{6a21}", "1.21.1", "24w46a", "",
    ];
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut next = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let v: Vec<String> = (0..300).map(|_| (0..next(8)).map(|_| BITS[next(BITS.len())]).collect()).collect();
    for a in &v {
        assert_eq!(cmp(a, a), Ordering::Equal, "{a:?}");
        for b in &v {
            assert_eq!(cmp(a, b), cmp(b, a).reverse(), "{a:?} vs {b:?}");
        }
    }
    for _ in 0..60_000 {
        let (a, b, c) = (&v[next(v.len())], &v[next(v.len())], &v[next(v.len())]);
        let (ab, bc, ac) = (cmp(a, b), cmp(b, c), cmp(a, c));
        if ab != Ordering::Greater && bc != Ordering::Greater {
            // a <= b <= c, so a <= c, and a == c only when all three are.
            assert_ne!(ac, Ordering::Greater, "{a:?} <= {b:?} <= {c:?}");
            if ac == Ordering::Equal {
                assert!(ab == Ordering::Equal && bc == Ordering::Equal, "{a:?} {b:?} {c:?}");
            }
        }
    }
    let mut w = v.clone();
    for _ in 0..20 {
        let k = next(w.len());
        w.rotate_left(k);
        w.sort_by(|a, b| cmp(a, b));
        assert!(w.windows(2).all(|p| cmp(&p[0], &p[1]) != Ordering::Greater));
        w.sort_unstable_by(|a, b| cmp(b, a));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_versions_have_a_total_order() {
        check_total_order(compare_versions);
    }

    fn jar_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (n, b) in files {
            z.start_file::<_, ()>(*n, Default::default()).unwrap();
            z.write_all(b).unwrap();
        }
        z.finish().unwrap().into_inner()
    }

    /// MezzConfig's standalone jars: the mod sits under META-INF/jarjar.
    #[test]
    fn a_wrapper_jar_is_read_through_the_mod_inside() {
        let inner = jar_zip(&[(
            "META-INF/neoforge.mods.toml",
            b"[[mods]]\nmodId=\"mezz_config\"\nversion=\"0.7.5\"\ndisplayName=\"MezzConfig\"\ndisplayTest=\"IGNORE_SERVER_VERSION\"\n",
        )]);
        let outer = jar_zip(&[
            ("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\nImplementation-Title: standaloneJar\n"),
            ("META-INF/jarjar/mezz_config-1.21.1-neoforge-0.7.5.jar", &inner),
        ]);
        let mut z = zip::ZipArchive::new(std::io::Cursor::new(outer)).unwrap();
        let mut m = ModInfo { file_name: "mezz_config-1.21.1-neoforge-0.7.5-standalone.jar".into(), ..Default::default() };
        read_zip_metadata(&mut z, &mut m);
        assert_eq!((m.mod_id.as_str(), m.mod_name.as_str(), m.version.as_str(), m.side.as_str()), ("mezz_config", "MezzConfig", "0.7.5", "client"));
        // A jar with its own mod keeps its own, whatever it carries inside.
        let own = jar_zip(&[
            ("META-INF/neoforge.mods.toml", b"[[mods]]\nmodId=\"own\"\nversion=\"1\"\n"),
            ("META-INF/jarjar/lib.jar", &inner),
        ]);
        let mut z = zip::ZipArchive::new(std::io::Cursor::new(own)).unwrap();
        let mut m = ModInfo::default();
        read_zip_metadata(&mut z, &mut m);
        assert_eq!(m.mod_id, "own");
    }

    #[test]
    fn versions_are_left_out_of_a_name_wherever_they_sit() {
        assert_eq!(strip_all_versions("mezz_config-1.21.1-neoforge-0.7.6-standalone.jar"), "mezz_config-neoforge-standalone");
        assert_eq!(strip_all_versions("journeymap-neoforge-1.21.1-6.0.0-beta.77.jar"), "journeymap-neoforge");
        assert_eq!(strip_all_versions("3dskinlayers-1.0.jar"), "3dskinlayers");
    }

    #[test]
    fn mods_toml_marks_client_only_mods() {
        let read = |t: &str| {
            let mut m = ModInfo::default();
            read_mods_toml(t, &mut m);
            m
        };
        let m = read("modLoader=\"javafml\"
[[mods]]
modId=\"zoomify\"
displayTest=\"IGNORE_ALL_VERSION\"
");
        assert_eq!((m.mod_id.as_str(), m.side.as_str()), ("zoomify", "client"));
        let m = read("clientSideOnly=true
[[mods]]
modId=\"oculus\"
");
        assert_eq!(m.side, "client");
        let m = read("[[mods]]
modId=\"create\"
displayTest=\"MATCH_VERSION\"
");
        assert_eq!(m.side, "");
    }
    use std::cmp::Ordering;

    #[test]
    fn version_from_names() {
        assert_eq!(
            version_from_file_name("not_enough_glyphs-1.21.1-4.5.1.jar"),
            "4.5.1"
        );
        assert_eq!(
            version_from_file_name("ExtendedAE-1.21-2.2.36-neoforge.jar"),
            "2.2.36"
        );
        assert_eq!(version_from_file_name("jei.jar"), "");
        assert_eq!(version_from_file_name("easy-villagers-neoforge-1.21.1-1.1.47.jar"), "1.1.47");
        assert_eq!(short_version("minimapshapes_xaero-0.1.0+neoforge-1.21.1.jar"), "0.1.0");
        assert_eq!(short_version("mekanism-enchanting-infuser-compat-1.0.0 (2).jar"), "1.0.0");
        assert_eq!(short_version("netprodis-2.0.0+1.21.jar"), "2.0.0");
        assert_eq!(short_version("mob_grinding_utils-1.1.10+mc1.21.1.jar"), "1.1.10");
        // A pack's own number glued in front of the version is dropped.
        assert_eq!(short_version("TNP-Limitless-8-1.78.1.jar"), "1.78.1");
        assert_eq!(short_version("All the Mods 10-8.6.jar"), "8.6");
        // Not a leading whole number + dotted version: left alone.
        assert_eq!(
            short_version("integrateddynamics-1.21.1-neoforge-1.38.0-2266.jar"),
            "1.38.0-2266"
        );
        assert_eq!(short_version("foo-7-beta.jar"), "7-beta");
        assert_eq!(shown_version("All the Mods 10-8.6.jar"), "8.6");
        assert_eq!(shown_version("drippyloadingscreen_neoforge_3.1.5_MC_1.21.1.jar"), "3.1.5");
        assert_eq!(shown_version("Explorify v1.6.5.mod.jar"), "v1.6.5");
        assert_eq!(shown_version("Explorify-v1.6.6.mod.jar"), "v1.6.6");
        assert_eq!(shown_version("SomeMod.jar"), "SomeMod");
        // Minecraft 26.3 beside the mod's own version, both ways mods write it.
        for (file, want) in [
            ("ImmediatelyFast-Fabric-1.17.2-26.3.jar", "1.17.2"),
            ("ImmediatelyFast-Fabric-1.17.1+26.3.jar", "1.17.1"),
            ("entityculling-fabric-1.12.3-mc26.3.jar", "1.12.3"),
            ("controlify-3.5.3+mc26.3-universal.jar", "3.5.3"),
            ("dynamic-fps-3.11.10+minecraft-26.3.0-fabric.jar", "3.11.10"),
            ("polytone-26.3-6.9.1-fabric.jar", "6.9.1"),
            ("animatica-0.7.1-beta.1-26.3-fabric.jar", "0.7.1-beta.1"),
            ("animatica-0.7.0+beta.3+26.3-fabric.jar", "0.7.0-beta.3"),
            ("cloth-config-fabric-26.3.172.jar", "26.3.172"),
            ("jei-1.21.1-neoforge-26.3.1.jar", "26.3.1"),
        ] {
            assert_eq!(shown_version(file), want, "{file}");
        }
        assert_eq!(
            version_from_file_name("integrateddynamics-1.21.1-neoforge-1.38.0-2266.jar"),
            "1.38.0-2266"
        );
    }

    #[test]
    fn a_mod_version_like_1_7_0_is_not_taken_for_minecraft() {
        for file in [
            "tool-neoforge-1.21.1-1.7.0.jar",
            "tool-1.7.0.jar",
            "tool-1.7.0-neoforge-1.21.1.jar",
            "tool-neoforge-1.7.0+mc1.21.1.jar",
        ] {
            assert_eq!(shown_version(file), "1.7.0", "{file}");
        }
        // Beside a plain mod version, "1.21.0" is still the Minecraft one.
        assert_eq!(shown_version("tool-1.21.0-2.3.jar"), "2.3");
    }

    #[test]
    fn strips_trailing_versions() {
        assert_eq!(
            strip_version_suffix("journeymap-neoforge-1.21.1-6.0.0-beta.77.jar"),
            "journeymap-neoforge"
        );
    }

    #[test]
    fn compares_numerically() {
        assert_eq!(compare_versions("1.10.0", "1.9.9"), Ordering::Greater);
        assert_eq!(compare_versions("v2.0", "2.0"), Ordering::Equal);
        assert_eq!(compare_versions("1.2", "1.2.1"), Ordering::Less);
    }

    /// The version list of Modrinth's "Matcha Block Overlays" (release,
    /// snapshot, pre-release and joke versions side by side) used to crash
    /// the sort: the old order had cycles.
    #[test]
    fn mixed_release_and_snapshot_versions_sort_without_panicking() {
        let mut v: Vec<String> = [
            "1.17", "1.17.1", "1.21", "1.21.1", "1.21.10", "1.21.11", "1.21.2", "1.21.2-pre1",
            "22w42a", "22w43a", "23w14a", "23w43b", "24w14potato", "24w19b", "26.1", "26.1.1",
            "26.1.2", "26.2", "26.3", "1.20.5-pre1", "1.20.6", "9", "10", "v3", "",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        // Several input orders: the panic depended on how the sort walked it.
        for round in 0..40 {
            v.rotate_left(round % 7 + 1);
            let mut w = v.clone();
            if round % 2 == 0 {
                w.reverse();
            }
            w.sort_by(|a, b| compare_versions(b, a));
            w.sort_by(|a, b| compare_versions(a, b));
        }
        // Every triple is consistent (a total order has no cycles).
        for a in &v {
            for b in &v {
                for c in &v {
                    if compare_versions(a, b) == Ordering::Less
                        && compare_versions(b, c) == Ordering::Less
                    {
                        assert_eq!(compare_versions(a, c), Ordering::Less, "{a} < {b} < {c}");
                    }
                }
            }
        }
        assert_eq!(compare_versions("1.21.10", "1.21.2"), Ordering::Greater);
        assert_eq!(compare_versions("26.1", "1.21.11"), Ordering::Greater);
        assert_eq!(compare_versions("26.1", "24w46a"), Ordering::Greater);
        assert_eq!(compare_versions("24w46a", "1.21.11"), Ordering::Greater);
    }
}
