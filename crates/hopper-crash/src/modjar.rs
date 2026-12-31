//! What a mod jar says about itself: its mod ids, name, version, the mods it
//! needs and the ranges it accepts, read from its mods.toml,
//! neoforge.mods.toml or fabric.mod.json (nested jars too). The crash rules
//! and Hopper's dependency checks (hopper-core's deps.rs) both read jars
//! through this.

use serde::Deserialize;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, LazyLock, Mutex};

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Toml {
    pub mods: Vec<TomlMod>,
    pub dependencies: HashMap<String, Vec<TomlDep>>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct TomlMod {
    pub mod_id: String,
    pub display_name: String,
    pub version: String,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct TomlDep {
    pub mod_id: String,
    /// NeoForge: "required" | "optional" | "incompatible" | "discouraged".
    #[serde(rename = "type")]
    pub kind: String,
    /// Forge: true when required.
    pub mandatory: Option<bool>,
    pub version_range: String,
    pub side: String,
    /// Why, on an incompatible one.
    pub reason: String,
}

#[derive(Default)]
pub struct JarInfo {
    pub name: String,
    pub provides: Vec<String>,
    /// The mod ids this jar itself is (not nested).
    pub own: Vec<String>,
    /// (mod id, its version) for the mods this jar itself is (not nested).
    pub versions: Vec<(String, String)>,
    /// (mod id, version range)
    pub requires: Vec<(String, String)>,
    /// Optional mods: not needed, but when installed the loader still
    /// holds them to the range. (mod id, version range)
    pub optional: Vec<(String, String)>,
    /// Mods it refuses to load beside: (mod id, version range, reason).
    pub incompatible: Vec<(String, String, String)>,
    /// What the loader reads to decide the jar is a mod.
    pub meta: Meta,
    /// A jar with both files: what its mods.toml declares (the fields
    /// above are its neoforge.mods.toml's).
    pub forge: Option<Box<TomlDeps>>,
    /// A Forge/NeoForge jar that also carries fabric.mod.json: what that
    /// says, for a Fabric or Quilt instance, which reads only it.
    pub fabric: Option<Box<FabricSide>>,
    /// Ids from nested jars (jar-in-jar), whichever metadata is read.
    pub nested: Vec<String>,
    /// (mod id, its version) for the nested jars' mods, so an
    /// "incompatible" range can be checked against them.
    pub nested_versions: Vec<(String, String)>,
    /// Its mods come from a mods.toml (Forge or NeoForge).
    pub toml: bool,
}

/// A jar's fabric.mod.json, read beside its mods.toml.
#[derive(Default)]
pub struct FabricSide {
    pub provides: Vec<String>,
    pub requires: Vec<(String, String)>,
    pub incompatible: Vec<(String, String, String)>,
}

/// How the pack's loader reads its jars, judged from the jars themselves
/// (callers of [`missing`] only have the mods folder).
#[derive(Clone, Copy, Default)]
pub struct View {
    /// A Fabric or Quilt pack: dual jars are read by their fabric.mod.json.
    pub fabric: bool,
    /// Forge, or NeoForge before 1.20.5: a jar with both files is read by
    /// its mods.toml, not its neoforge.mods.toml.
    pub mods_toml: bool,
    /// Sinytra Connector loads the Fabric-only jars.
    pub connector: bool,
}

/// Whether Sinytra Connector is installed. Its mod ("connectormod") sits in
/// a jar nested inside Connector's jar.
pub fn has_connector(on: &[(PathBuf, Arc<JarInfo>)]) -> bool {
    on.iter().any(|(_, j)| j.provides.iter().any(|p| p == "connector" || p == "connectormod"))
}

pub fn view(on: &[(PathBuf, Arc<JarInfo>)]) -> View {
    let connector = has_connector(on);
    // Most enabled jars Fabric-only: a Fabric or Quilt pack. Connector
    // only runs on Forge and NeoForge, however many Fabric jars it loads.
    let fabric_only = on.iter().filter(|(_, j)| j.meta.fabric && !j.toml).count();
    let fabric = !connector && fabric_only > on.iter().filter(|(_, j)| j.toml).count();
    // Jars made for one loader carry only that loader's file: more with
    // only mods.toml than only neoforge.mods.toml is a Forge pack (or a
    // NeoForge 1.20.1 one), which reads mods.toml (DeceasedCraft's Sodium
    // Options API needs Reese's Sodium Options only in its neoforge.mods.toml).
    let only = |forge: bool| on.iter().filter(|(_, j)| j.meta.mods_toml == forge && j.meta.neoforge.is_some() != forge).count();
    View { fabric, mods_toml: only(true) > only(false), connector }
}

/// (provides, requires) as the pack's loader reads the jar: a Fabric or
/// Quilt pack reads fabric.mod.json even where mods.toml is there too, and
/// Forge reads mods.toml over neoforge.mods.toml.
pub fn seen_as(j: &JarInfo, v: View) -> (Vec<String>, &[(String, String)]) {
    match (&j.fabric, &j.forge) {
        (Some(f), _) if v.fabric => (f.provides.iter().chain(&j.nested).cloned().collect(), &f.requires),
        (_, Some(f)) if v.mods_toml => (j.provides.clone(), &f.0),
        _ => (j.provides.clone(), &j.requires),
    }
}

/// (required, optional, incompatible), as in [`JarInfo`].
pub type TomlDeps = (Vec<(String, String)>, Vec<(String, String)>, Vec<(String, String, String)>);

/// A mods.toml `versionRange` as the loader reads it. FML parses it as a
/// Maven range, where a version without brackets ("1.20.1-47.4.12") is only
/// a recommendation that every version satisfies, so it becomes "*". Particle
/// Effects 1.6.0 asks for Forge that way and loads on 47.4.10 (Cozy Zen).
pub fn maven_range(r: &str) -> String {
    let r = r.trim();
    if r.is_empty() || r.starts_with(['[', '(']) { r.to_string() } else { "*".to_string() }
}

pub fn toml_deps(t: &Toml) -> TomlDeps {
    let mut out = TomlDeps::default();
    for deps in t.dependencies.values() {
        for d in deps {
            if d.side.eq_ignore_ascii_case("SERVER") {
                continue;
            }
            let id = d.mod_id.to_lowercase();
            // NeoForge reads a dependency without `type` as required (ATMons'
            // Ars Technica needs Ars Nouveau that way).
            let required = d.kind.eq_ignore_ascii_case("required")
                || d.mandatory == Some(true)
                || (d.kind.is_empty() && d.mandatory.is_none());
            if required {
                out.0.push((id, maven_range(&d.version_range)));
            } else if d.kind.eq_ignore_ascii_case("incompatible") {
                out.2.push((id, maven_range(&d.version_range), d.reason.clone()));
            } else if d.kind.eq_ignore_ascii_case("optional") || d.mandatory == Some(false) {
                out.1.push((id, maven_range(&d.version_range)));
            }
        }
    }
    out
}

/// Which loader metadata a jar carries.
#[derive(Default, Clone, Copy)]
pub struct Meta {
    /// `META-INF/neoforge.mods.toml`: `Some(true)` when it reads as TOML
    /// and names its `modLoader`.
    pub neoforge: Option<bool>,
    pub fabric: bool,
    /// `META-INF/mods.toml` is there.
    pub mods_toml: bool,
    /// NeoForge loads it without a mods.toml: the manifest says `FMLModType`,
    /// or it brings its own loader service.
    pub fml_without_toml: bool,
}

/// What a fabric.mod.json says about the mod's ids and the mods it needs
/// or refuses.
pub fn fabric_side(v: &serde_json::Value) -> FabricSide {
    let mut side = FabricSide::default();
    side.provides.extend(v["id"].as_str().map(str::to_lowercase));
    for p in v["provides"].as_array().into_iter().flatten().filter_map(|p| p.as_str()) {
        side.provides.push(p.to_lowercase());
    }
    for (dep, range) in v["depends"].as_object().into_iter().flatten() {
        side.requires.push((dep.to_lowercase(), range.to_string().trim_matches('"').to_string()));
    }
    // "breaks" stops the game; "conflicts" only warns.
    for (dep, range) in v["breaks"].as_object().into_iter().flatten() {
        side.incompatible.push((dep.to_lowercase(), range.to_string().trim_matches('"').to_string(), String::new()));
    }
    side
}

pub fn read(zip: &mut zip::ZipArchive<impl Read + std::io::Seek>, name: &str) -> Option<String> {
    let mut e = zip.by_name(name).ok()?;
    let mut s = String::new();
    e.by_ref().take(512 * 1024).read_to_string(&mut s).ok()?;
    Some(s)
}

/// Which of (NeoForge, Forge) load this jar through a service file in
/// META-INF/services. One jar for every loader can do that with no
/// mods.toml at all (Argentum 2.x), beside its fabric.mod.json.
pub fn fml_services(zip: &zip::ZipArchive<impl Read + std::io::Seek>) -> (bool, bool) {
    let has = |prefix: &str| zip.file_names().any(|n| n.strip_prefix("META-INF/services/").is_some_and(|s| s.starts_with(prefix)));
    // ModLauncher runs under Forge and NeoForge alike.
    let both = has("cpw.mods.modlauncher.");
    (both || has("net.neoforged.neoforgespi."), both || has("net.minecraftforge.forgespi."))
}

pub fn inspect(zip: &mut zip::ZipArchive<impl Read + std::io::Seek>, depth: u8) -> JarInfo {
    let mut info = JarInfo::default();
    if let Some(text) = read(zip, "META-INF/neoforge.mods.toml") {
        // Read loosely: a file this can't parse isn't judged.
        let ok = match toml::from_str::<toml::Value>(&text) {
            Ok(v) => v.get("modLoader").and_then(|l| l.as_str()).is_some_and(|l| !l.trim().is_empty()),
            Err(_) => true,
        };
        info.meta.neoforge = Some(ok);
    }
    info.meta.fabric = zip.by_name("fabric.mod.json").is_ok();
    info.meta.mods_toml = zip.by_name("META-INF/mods.toml").is_ok();
    info.meta.fml_without_toml = fml_services(zip).0
        || ["META-INF/MANIFEST.MF", "META-INF/MANIFEST.mf"]
        .iter()
        .filter_map(|m| read(zip, m))
        .any(|t| t.lines().any(|l| l.trim_start().starts_with("FMLModType:")));
    for meta in ["META-INF/neoforge.mods.toml", "META-INF/mods.toml"] {
        let Some(text) = read(zip, meta) else {
            continue;
        };
        let Ok(t) = toml::from_str::<Toml>(&text) else {
            continue;
        };
        // ${file.jarVersion} comes from the manifest, as the loader does.
        let manifest = read(zip, "META-INF/MANIFEST.MF")
            .and_then(|t| {
                t.lines()
                    .find_map(|l| l.trim().strip_prefix("Implementation-Version:").map(|v| v.trim().to_string()))
            })
            .filter(|v| !v.is_empty() && !v.contains("${"));
        for m in &t.mods {
            info.provides.push(m.mod_id.to_lowercase());
            info.own.push(m.mod_id.to_lowercase());
            let v = if m.version.contains("${") { manifest.clone().unwrap_or_default() } else { m.version.clone() };
            if !v.is_empty() {
                info.versions.push((m.mod_id.to_lowercase(), v));
            }
            if info.name.is_empty() {
                info.name = m.display_name.clone();
            }
        }
        info.toml = !t.mods.is_empty();
        let (r, o, i) = toml_deps(&t);
        (info.requires, info.optional, info.incompatible) = (r, o, i);
        // Forge, and NeoForge before 1.20.5, read mods.toml instead.
        if meta.contains("neoforge")
            && let Some(t) = read(zip, "META-INF/mods.toml").and_then(|x| toml::from_str::<Toml>(&x).ok())
        {
            info.forge = Some(Box::new(toml_deps(&t)));
        }
        break;
    }
    // Multi-loader jars carry Fabric metadata too; on Forge and NeoForge
    // only mods.toml counts, and a Fabric or Quilt instance reads only it.
    let forge_jar = !info.provides.is_empty();
    if let Some(text) = read(zip, "fabric.mod.json")
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&text)
    {
        let side = fabric_side(&v);
        let id = v["id"].as_str().map(str::to_lowercase);
        if forge_jar {
            info.fabric = Some(Box::new(side));
        } else {
            if let Some(id) = &id {
                info.own.push(id.clone());
                if let Some(ver) = v["version"].as_str().filter(|x| !x.contains("${")) {
                    info.versions.push((id.clone(), ver.to_string()));
                }
            }
            if info.name.is_empty() {
                info.name = v["name"].as_str().unwrap_or_default().to_string();
            }
            info.provides = side.provides;
            info.requires = side.requires;
            info.incompatible = side.incompatible;
        }
    }
    // Jar-in-jar: NeoForge's jarjar and Fabric's bundled jars provide ids too.
    if depth < 2 {
        let nested: Vec<String> = zip
            .file_names()
            .filter(|n| {
                (n.starts_with("META-INF/jarjar/") || n.starts_with("META-INF/jars/"))
                    && n.ends_with(".jar")
            })
            .map(str::to_string)
            .collect();
        for n in nested {
            let mut buf = Vec::new();
            if zip
                .by_name(&n)
                .and_then(|mut e| Ok(e.read_to_end(&mut buf)?))
                .is_err()
            {
                continue;
            }
            if let Ok(mut z) = zip::ZipArchive::new(std::io::Cursor::new(buf)) {
                let inner = inspect(&mut z, depth + 1);
                info.nested.extend(inner.provides.iter().chain(&inner.nested).cloned());
                info.nested_versions.extend(inner.versions.into_iter().chain(inner.nested_versions));
                info.provides.extend(inner.provides.into_iter().chain(inner.nested));
            }
        }
        // A jar with no mod of its own whose early loader adds a mod jar
        // it carries elsewhere (Make it Compatible keeps it in
        // META-INF/inner/): that jar is the mod, so crashes and names that
        // say its id find this file.
        if info.own.is_empty() && !info.meta.fabric {
            // With its own mod locator, the mod can sit among its bundled
            // jars too (C2ME's OpenCL add-on).
            let locates = zip.file_names().any(|n| n == "META-INF/services/net.neoforged.neoforgespi.locating.IModFileCandidateLocator");
            let wrapped: Vec<String> = zip
                .file_names()
                .filter(|n| {
                    n.starts_with("META-INF/")
                        && n.ends_with(".jar")
                        && !n.starts_with("META-INF/jarjar/")
                        && (locates || !n.starts_with("META-INF/jars/"))
                })
                .map(str::to_string)
                .collect();
            for n in wrapped {
                let mut buf = Vec::new();
                if zip.by_name(&n).and_then(|mut e| Ok(e.read_to_end(&mut buf)?)).is_err() {
                    continue;
                }
                if let Ok(mut z) = zip::ZipArchive::new(std::io::Cursor::new(buf)) {
                    let inner = inspect(&mut z, depth + 1);
                    if info.name.is_empty() {
                        info.name = inner.name;
                    }
                    info.own.extend(inner.own);
                    info.versions.extend(inner.versions);
                    info.provides.extend(inner.provides.into_iter().chain(inner.nested));
                }
            }
        }
    }
    info
}

/// Each jar read so far, by path, with the size and modified time it had:
/// the Mods tab's scan fills it, so a later check (what removing a mod
/// breaks) reads only jars that changed instead of the whole pack again.
pub type JarCache = HashMap<PathBuf, (u64, Option<std::time::SystemTime>, Arc<JarInfo>)>;
static JARS: LazyLock<Mutex<JarCache>> = LazyLock::new(Default::default);

/// Jars read at once, whoever asks, and never one jar twice. Each holds its
/// file list and the jars nested in it whole while it's read: at start-up
/// several checks went through the same pack side by side, each with its own
/// copy, and the heap peaked 200 MB higher.
const JAR_READS: usize = 4;

/// The jars being read right now.
static READING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static READ_DONE: Condvar = Condvar::new();

/// Holds one of the [`JAR_READS`] places, for this jar.
struct JarRead<'a>(&'a Path);

impl JarRead<'_> {
    fn wait(path: &Path) -> JarRead<'_> {
        let mut now = READING.lock().unwrap_or_else(|e| e.into_inner());
        while now.len() >= JAR_READS || now.iter().any(|p| p == path) {
            now = READ_DONE.wait(now).unwrap_or_else(|e| e.into_inner());
        }
        now.push(path.to_path_buf());
        JarRead(path)
    }
}

impl Drop for JarRead<'_> {
    fn drop(&mut self) {
        READING.lock().unwrap_or_else(|e| e.into_inner()).retain(|p| p != self.0);
        READ_DONE.notify_all();
    }
}

pub fn jar(path: &Path) -> Option<Arc<JarInfo>> {
    let meta = std::fs::metadata(path).ok()?;
    jar_at(path, (meta.len(), meta.modified().ok()))
}

/// [`jar`] for a file whose size and time a listing of its folder already gave.
pub fn jar_at(path: &Path, stamp: crate::modfacts::Stamp) -> Option<Arc<JarInfo>> {
    let cache = || JARS.lock().unwrap_or_else(|e| e.into_inner());
    let known = || cache().get(path).filter(|(len, at, _)| (*len, *at) == stamp).map(|(_, _, info)| info.clone());
    if let Some(info) = known() {
        return Some(info);
    }
    // Another caller may have read this very jar while this one waited.
    let _place = JarRead::wait(path);
    if let Some(info) = known() {
        return Some(info);
    }
    let mut z = zip::ZipArchive::new(std::fs::File::open(path).ok()?).ok()?;
    let info = Arc::new(inspect(&mut z, 0));
    cache().insert(path.to_path_buf(), (stamp.0, stamp.1, info.clone()));
    Some(info)
}

/// The mod ids a jar provides (nested jars included).
pub fn provides(path: &Path) -> Vec<String> {
    jar(path).map(|j| j.provides.clone()).unwrap_or_default()
}

/// The version of the jar's own (first) mod, empty when it doesn't say.
pub fn own_version(path: &Path) -> String {
    jar(path).and_then(|j| j.versions.first().map(|v| v.1.clone())).unwrap_or_default()
}

/// The mod ids the jar at `path` names as needed or optional.
pub fn wants(path: &Path) -> Vec<String> {
    jar(path).map(|j| j.requires.iter().chain(&j.optional).map(|(i, _)| i.clone()).collect()).unwrap_or_default()
}

/// The version range the jar at `path` declares for mod `id` (needed or
/// optional), when it declares one that limits anything.
pub fn range_for(path: &Path, id: &str) -> Option<String> {
    let j = jar(path)?;
    let forge = j.forge.as_ref().map(|f| [&f.0, &f.1]);
    let fabric = j.fabric.as_ref().map(|f| &f.requires);
    [&j.requires, &j.optional]
        .into_iter()
        .chain(forge.into_iter().flatten())
        .chain(fabric)
        .flatten()
        .find(|(i, r)| i.eq_ignore_ascii_case(id) && !matches!(r.trim(), "" | "*" | "[0,)" | ">=0"))
        .map(|(_, r)| r.clone())
}

/// A version as numbers plus whether it's a pre-release: the leading
/// dotted numbers ("19.2.17" of "19.2.17+1.21.1", "1.11.8" of
/// "1.11.8-1.21.1"), and a following -alpha/-beta/-rc/-pre/-snapshot, or a
/// bare trailing "-" (Maven's "lowest pre-release of"). `None` when it
/// doesn't start with a number.
pub fn key(v: &str) -> Option<(Vec<u64>, bool)> {
    let v = v.trim();
    let end = v.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(v.len());
    let nums: Vec<u64> = v[..end].trim_end_matches('.').split('.').filter_map(|p| p.parse().ok()).collect();
    if nums.is_empty() {
        return None;
    }
    let rest = v[end..].to_lowercase();
    let pre = rest == "-"
        || ["-alpha", "-beta", "-rc", "-pre", "-snapshot", ".alpha", ".beta"]
            .iter()
            .any(|t| rest.starts_with(t));
    Some((nums, pre))
}

/// Whether a version starting with `n` can be Minecraft's, named by year
/// since 26.1.
fn year_version(n: u64) -> bool {
    (26..=40).contains(&n)
}

/// "1.21.1-4.4.9" → "4.4.9": a Minecraft prefix before the mod's own
/// version.
pub fn without_mc(v: &str) -> &str {
    match v.trim().split_once('-') {
        // A real Minecraft version (1.7 to 1.22), not "1.0.203".
        Some((mc, rest)) if mc.matches('.').count() <= 2
            && mc.strip_prefix("1.").and_then(|m| m.split('.').next()?.parse::<u32>().ok()).is_some_and(|m| (7..=22).contains(&m))
            && rest.chars().next().is_some_and(|c| c.is_ascii_digit()) => rest,
        // Named by year since 26.1: "26.3-6.9.1".
        Some((mc, rest)) if matches!(mc.matches('.').count(), 1 | 2)
            && mc.split('.').next().and_then(|y| y.parse().ok()).is_some_and(year_version)
            && rest.contains('.')
            && rest.chars().next().is_some_and(|c| c.is_ascii_digit()) => rest,
        _ => v,
    }
}

/// `have` against a range bound. A Minecraft prefix on `have` is dropped
/// unless the bound is written that way too (Botania's "1.20.1-450").
pub fn cmp(have: &str, bound: &str) -> Option<std::cmp::Ordering> {
    let b = without_mc(bound);
    let a = if b != bound.trim() {
        // "1.21.1-2.4.21": both sides lose the prefix.
        without_mc(have)
    } else if key(bound).is_some_and(|(n, _)| n.first().is_some_and(|n| *n == 1 || year_version(*n))) {
        // "1.20.1" style bound: compare as written.
        have
    } else {
        without_mc(have)
    };
    let ((mut x, xp), (mut y, yp)) = (key(a)?, key(b)?);
    // A version cut short ("10.7.19" for 10.7.19.85) can't be judged.
    if x.len() < y.len() && y.starts_with(&x) {
        return None;
    }
    let n = x.len().max(y.len());
    x.resize(n, 0);
    y.resize(n, 0);
    // Same numbers: a pre-release comes before the release.
    Some(x.cmp(&y).then(yp.cmp(&xp)))
}

/// Whether version `have` fits `range`: a Maven range ("[4.4,)",
/// The versions written in a file name or title: runs of numbers with dots
/// ("ftb-xmod-compat-neoforge-21.1.14.jar" gives "21.1.14").
pub fn versions_in(name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in name.chars().chain(std::iter::once(' ')) {
        if c.is_ascii_digit() || (c == '.' && !cur.is_empty() && !cur.ends_with('.')) {
            cur.push(c);
        } else {
            let v = cur.trim_end_matches('.').to_string();
            if v.contains('.') {
                out.push(v);
            }
            cur.clear();
        }
    }
    out
}

/// "[1.0,2.0)", "4.4" meaning at least) or a Fabric one (">=0.116",
/// "<2", "~1.2", "^1.2", "1.2.x", "*", several separated by spaces).
/// `None` when the range isn't understood (no warning then).
pub fn accepts(range: &str, have: &str) -> Option<bool> {
    use std::cmp::Ordering::*;
    let r = range.trim().trim_matches('"');
    if r.is_empty() || r == "*" || have.trim().is_empty() {
        return Some(true);
    }
    // "NONE", "any", "null", a file id: not a range.
    if !r.contains(|c: char| c.is_ascii_digit()) || (!r.contains('.') && !r.starts_with(['[', '('])) {
        return None;
    }
    // Fabric lists alternatives as a JSON array.
    if r.starts_with('[') && r.contains('"') {
        let alts: Vec<String> = serde_json::from_str(r).ok()?;
        let res: Vec<Option<bool>> = alts.iter().map(|a| accepts(a, have)).collect();
        if res.iter().any(|x| *x == Some(true)) {
            return Some(true);
        }
        return if res.iter().all(|x| x.is_some()) { Some(false) } else { None };
    }
    // Maven: [a,b) (a,b] [a] ; several joined by "," between brackets.
    if r.starts_with('[') || r.starts_with('(') {
        let inner = &r[1..r.len().checked_sub(1)?];
        let (lo_inc, hi_inc) = (r.starts_with('['), r.ends_with(']'));
        let (lo, hi) = match inner.split_once(',') {
            Some((l, h)) => (l.trim(), h.trim()),
            None => (inner.trim(), inner.trim()),
        };
        if !lo.is_empty() {
            match cmp(have, lo)? {
                Less => return Some(false),
                Equal if !lo_inc => return Some(false),
                _ => {}
            }
        }
        if !hi.is_empty() {
            match cmp(have, hi)? {
                Greater => return Some(false),
                Equal if !hi_inc => return Some(false),
                _ => {}
            }
        }
        return Some(true);
    }
    // Fabric / semver comparators, all must hold.
    let mut ok = true;
    for part in r.split_whitespace() {
        let (op, v) = ["<=", ">=", "<", ">", "=", "~", "^"]
            .iter()
            .find_map(|op| part.strip_prefix(op).map(|v| (*op, v)))
            .unwrap_or(("", part));
        let v = v.trim();
        if v.is_empty() {
            return None;
        }
        let o = cmp(have, v.trim_end_matches(".x").trim_end_matches(".*"))?;
        let holds = match op {
            ">=" => o != Less,
            ">" => o == Greater,
            "<=" => o != Greater,
            "<" => o == Less,
            "=" => o == Equal,
            // ~1.2 and ^1.2 and "1.2.x": at least it, same leading part.
            "~" | "^" | "" => {
                let keep = if op == "^" { 1 } else { v.split('.').count().saturating_sub(1).max(1) };
                let want: Vec<&str> = v.split('.').filter(|p| *p != "x" && *p != "*").collect();
                let got: Vec<&str> = have.trim().split(['.', '-', '+']).collect();
                let prefix_ok = want.iter().take(keep).zip(got.iter()).all(|(a, b)| a == b);
                if op.is_empty() && !v.contains('x') && !v.contains('*') {
                    // A bare version: that version (Fabric) or at least it (Forge soft).
                    o != Less
                } else {
                    prefix_ok && o != Less
                }
            }
            _ => return None,
        };
        ok &= holds;
    }
    Some(ok)
}

/// The version a file name says, without the Minecraft version and loader
/// most names carry too ("jei-1.21.1-neoforge-19.21.0.247.jar" → "19.21.0.247").
pub fn version_of(file_name: &str) -> String {
    let base = file_name.strip_suffix(".disabled").unwrap_or(file_name);
    let base = base.strip_suffix(".jar").or_else(|| base.strip_suffix(".zip")).unwrap_or(base);
    let parts: Vec<&str> = base.split(['-', '_', '+', ' ']).filter(|p| !p.is_empty()).collect();
    let numeric = |p: &str| {
        let p = p.trim_start_matches(['v', 'V']);
        p.starts_with(|c: char| c.is_ascii_digit())
    };
    let loader = |p: &str| matches!(p.to_lowercase().as_str(), "neoforge" | "forge" | "fabric" | "quilt" | "mc");
    // "1.21.1", "mc1.21": the game's version, not the mod's.
    let game = |p: &str| {
        let p = p.to_lowercase();
        let p = p.strip_prefix("mc").unwrap_or(&p);
        let mut it = p.split('.');
        it.next() == Some("1") && it.next().is_some_and(|m| m.parse::<u32>().is_ok_and(|m| (7..=30).contains(&m))) && it.all(|x| x.parse::<u32>().is_ok())
    };
    let start = parts.iter().position(|p| numeric(p) || p.to_lowercase().starts_with("mc1"));
    let Some(start) = start else { return base.to_string() };
    let tail: Vec<&str> = parts[start..].iter().copied().filter(|p| !loader(p)).collect();
    let own: Vec<&str> = tail.iter().copied().filter(|p| !game(p)).collect();
    match (own.is_empty(), tail.is_empty()) {
        (false, _) => own.join("-"),
        (true, false) => tail.join("-"),
        _ => base.to_string(),
    }
}


/// The mod ids a jar itself is, without the ones nested inside it, and its
/// display name (empty when it has none). Hopper keeps these on disk too
/// (hopper-core's `deps::own_ids`); this reads the jar (or this run's cache).
pub fn own_ids(path: &Path) -> (Vec<String>, String) {
    jar(path).map(|j| (j.own.clone(), j.name.clone())).unwrap_or_default()
}

/// The `.jar` files in a mods folder.
pub fn jar_files(mods_dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(mods_dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.to_string_lossy().to_lowercase().ends_with(".jar"))
        .collect()
}

/// How many of the jars `on` need each mod id (their own requirements). A
/// mod many others need is a library: an error often passes through its
/// code without being its fault.
pub fn dependents_of(on: &[(PathBuf, Arc<JarInfo>)]) -> HashMap<String, usize> {
    let mut out: HashMap<String, usize> = HashMap::new();
    let v = view(on);
    for (_, j) in on {
        let mut seen = std::collections::HashSet::new();
        for (id, _) in seen_as(j, v).1 {
            if !j.own.contains(id) && seen.insert(id.clone()) {
                *out.entry(id.clone()).or_default() += 1;
            }
        }
    }
    out
}

/// [`ModFacts`](crate::modfacts::ModFacts) read straight from the jars, one
/// at a time and without Hopper's caches on disk: for tests and tools.
pub struct Plain;

impl crate::modfacts::ModFacts for Plain {
    fn own_ids(&self, jar: &Path) -> (Vec<String>, String) {
        own_ids(jar)
    }
    fn own_version(&self, jar: &Path) -> String {
        own_version(jar)
    }
    fn wants(&self, jar: &Path) -> Vec<String> {
        wants(jar)
    }
    fn provides(&self, jar: &Path) -> Vec<String> {
        provides(jar)
    }
    fn range_for(&self, jar: &Path, id: &str) -> Option<String> {
        range_for(jar, id)
    }
    fn dependents(&self, mods_dir: &Path) -> HashMap<String, usize> {
        let on: Vec<(PathBuf, Arc<JarInfo>)> = jar_files(mods_dir).into_iter().filter_map(|p| jar(&p).map(|j| (p, j))).collect();
        dependents_of(&on)
    }
}
