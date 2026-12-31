//! Required mods that aren't installed, read from each jar's own metadata
//! (what the loader checks at startup), not CurseForge's project
//! relations, which list other loaders' dependencies and stale ones.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use hopper_crash::modjar::*;
pub use hopper_crash::modjar::{accepts, own_version, provides, range_for, versions_in, wants};

/// Ids every loader provides itself.
const BUILTIN: &[&str] = &[
    "minecraft",
    "neoforge",
    "forge",
    "fml",
    "javafml",
    "java",
    "fabricloader",
    "fabric",
    "quilt_loader",
    "lowcodefml",
    "mixinextras",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Missing {
    /// The mod that needs it.
    pub mod_name: String,
    pub file_name: String,
    /// The missing mod id, and the versions it accepts.
    pub needs: String,
    pub versions: String,
    /// A disabled jar that would provide it.
    pub disabled_provider: Option<String>,
    /// Installed, but a version outside `versions`: (jar, its version).
    pub wrong_version: Option<(String, String)>,
}

/// Mod ids the game sees that no jar's metadata declares: Embeddium
/// answers to "sodium" while the game loads (ATM10 runs Iris on it), and
/// Sinytra Connector loads Fabric mods with "-" in their ids as "_".
fn normalize(id: &str, connector: bool) -> String {
    if connector { id.replace('-', "_") } else { id.to_string() }
}

/// What enabled jars provide, plus the stand-ins above.
fn provided_ids(on: &[(PathBuf, Arc<JarInfo>)], v: View) -> HashSet<String> {
    let mut set: HashSet<String> = on
        .iter()
        .flat_map(|(_, j)| seen_as(j, v).0)
        .chain(BUILTIN.iter().map(|s| s.to_string()))
        .map(|id| normalize(&id, v.connector))
        .collect();
    if set.contains("embeddium") {
        set.insert("sodium".into());
    }
    set
}

/// Where a (Neo)Forge mod runs, from its mods.toml: "client" when every
/// mod in the file declares `side = "CLIENT"` on all of its dependencies
/// on Minecraft and the loader. A mod with no such dependency, or one that
/// says BOTH or SERVER (or nothing: the loader's default is BOTH), isn't
/// judged: `None`, never a guess of "both".
fn side_from_mods_toml(t: &Toml) -> Option<&'static str> {
    if t.mods.is_empty() {
        return None;
    }
    let all_client = t.mods.iter().all(|m| {
        let own: Vec<&TomlDep> = t
            .dependencies
            .iter()
            .filter(|(owner, _)| owner.eq_ignore_ascii_case(m.mod_id.trim()))
            .flat_map(|(_, deps)| deps)
            .filter(|d| matches!(d.mod_id.trim().to_lowercase().as_str(), "minecraft" | "neoforge" | "forge"))
            .collect();
        !own.is_empty() && own.iter().all(|d| d.side.trim().eq_ignore_ascii_case("CLIENT"))
    });
    all_client.then_some("client")
}

/// Where a Fabric or Quilt mod runs, from its fabric.mod.json
/// `environment`: "client" or "server"; `*` or none isn't judged.
fn side_from_fabric_json(text: &str) -> Option<&'static str> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    match v["environment"].as_str()?.trim().to_ascii_lowercase().as_str() {
        "client" => Some("client"),
        "server" => Some("server"),
        _ => None,
    }
}

/// Where the jar says its mod runs: "client" or "server", `None` when it
/// doesn't say (see [`side_from_mods_toml`], [`side_from_fabric_json`]). The
/// mods.toml wins when a jar has both files, as the loader reads it. Reads
/// only those small entries, not nested jars.
pub fn jar_side(path: &Path) -> Option<&'static str> {
    let mut z = zip::ZipArchive::new(std::fs::File::open(path).ok()?).ok()?;
    for meta in ["META-INF/neoforge.mods.toml", "META-INF/mods.toml"] {
        if let Some(t) = read(&mut z, meta).and_then(|x| toml::from_str::<Toml>(&x).ok())
            && !t.mods.is_empty()
        {
            return side_from_mods_toml(&t);
        }
    }
    read(&mut z, "fabric.mod.json").and_then(|t| side_from_fabric_json(&t))
}

/// The mod ids a jar itself is, without the ones nested inside it, and
/// its display name (empty when it has none).
pub fn own_ids(path: &Path) -> (Vec<String>, String) {
    let Ok(meta) = std::fs::metadata(path) else { return Default::default() };
    own_ids_at(path, crate::stampcache::stamp(&meta))
}

/// [`own_ids`] with the jar's size and time already known (from its
/// folder's listing: [`crate::stampcache::by_folder`]).
pub fn own_ids_at(path: &Path, stamp: crate::stampcache::Stamp) -> (Vec<String>, String) {
    let key = crate::stampcache::key(path);
    if let Some(hit) = own_cache().get(&key, stamp) {
        return hit;
    }
    let Some(j) = jar(path) else { return Default::default() };
    let got = (j.own.clone(), j.name.clone());
    own_cache().put(key, stamp, got.clone());
    got
}

/// Each jar's own ids and name, kept on disk. Opening 1,100 jars to read
/// their mods.toml takes seconds; the Configs tab needs only these two
/// things, so after the first time it reads them from this file instead.
static OWN: LazyLock<Mutex<crate::stampcache::StampCache<(Vec<String>, String)>>> =
    LazyLock::new(|| Mutex::new(crate::stampcache::StampCache::named("jar-ids.json", OWN_FORMAT, 20_000)));

/// The format of what `jar-ids.json` holds. Bump it when the reading of a
/// jar's own mod ids or display name changes (so old answers are worked out
/// again); not for a new Hopper version, or every update would open every
/// jar again before the window shows.
const OWN_FORMAT: u32 = 1;

fn own_cache() -> std::sync::MutexGuard<'static, crate::stampcache::StampCache<(Vec<String>, String)>> {
    OWN.lock().unwrap_or_else(|e| e.into_inner())
}

/// Lets go of them when nothing asked for `idle`. Whether it did.
pub fn unload_idle(idle: std::time::Duration) -> bool {
    own_cache().unload_idle(idle)
}

/// Saves what [`own_ids`] read new since the last save.
pub fn save_own_ids() {
    own_cache().save();
}

/// What one jar's metadata says about the mods it needs and refuses, read
/// from the metadata text alone, so it works on the few small entries a
/// ranged read of a file not downloaded yet gives (see [`JarNeeds`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileNeeds {
    /// The mod ids the file itself is.
    pub own: Vec<String>,
    /// Its own (first) mod's version; empty when the file doesn't say.
    pub version: String,
    /// (mod id, version range) it needs.
    pub requires: Vec<(String, String)>,
    /// (mod id, version range, reason) it refuses to load beside.
    pub incompatible: Vec<(String, String, String)>,
}

/// [`FileNeeds`] by metadata file. A jar made for several loaders has more
/// than one; which counts depends on the instance ([`JarNeeds::pick`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JarNeeds {
    pub neoforge: Option<FileNeeds>,
    pub forge: Option<FileNeeds>,
    pub fabric: Option<FileNeeds>,
}

fn toml_needs(text: &str, manifest: Option<&str>) -> Option<FileNeeds> {
    let t = toml::from_str::<Toml>(text).ok().filter(|t| !t.mods.is_empty())?;
    // ${file.jarVersion} comes from the manifest, as the loader does.
    let jar_version = manifest
        .and_then(|t| t.lines().find_map(|l| l.trim().strip_prefix("Implementation-Version:").map(|v| v.trim().to_string())))
        .filter(|v| !v.is_empty() && !v.contains("${"));
    let version = match t.mods.first() {
        Some(m) if m.version.contains("${") => jar_version.unwrap_or_default(),
        Some(m) => m.version.clone(),
        None => String::new(),
    };
    let (requires, _, incompatible) = toml_deps(&t);
    Some(FileNeeds { own: t.mods.iter().map(|m| m.mod_id.to_lowercase()).collect(), version, requires, incompatible })
}

fn fabric_needs(text: &str) -> Option<FileNeeds> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let side = fabric_side(&v);
    let id = v["id"].as_str()?;
    let version = v["version"].as_str().filter(|x| !x.contains("${")).unwrap_or_default().to_string();
    Some(FileNeeds { own: vec![id.to_lowercase()], version, requires: side.requires, incompatible: side.incompatible })
}

impl JarNeeds {
    /// Reads what each metadata text says; a text that doesn't parse leaves
    /// its slot empty (nothing is guessed from it).
    pub fn read(neoforge: Option<&str>, mods_toml: Option<&str>, fabric: Option<&str>, manifest: Option<&str>) -> JarNeeds {
        JarNeeds {
            neoforge: neoforge.and_then(|t| toml_needs(t, manifest)),
            forge: mods_toml.and_then(|t| toml_needs(t, manifest)),
            fabric: fabric.and_then(fabric_needs),
        }
    }

    /// The file the instance's loader reads: a Fabric or Quilt instance
    /// reads fabric.mod.json only; Forge, and NeoForge before 1.20.5, read
    /// mods.toml over neoforge.mods.toml.
    pub fn pick(&self, fabric_loader: bool, mods_toml_first: bool) -> Option<&FileNeeds> {
        if fabric_loader {
            return self.fabric.as_ref();
        }
        if mods_toml_first { self.forge.as_ref().or(self.neoforge.as_ref()) } else { self.neoforge.as_ref().or(self.forge.as_ref()) }
    }
}

/// Turned-on jars in `mods_dir` besides `skip` (a file name) that need one
/// of the mod ids `ids` at a version range that limits something: (file
/// name, mod name, range).
pub fn requiring(mods_dir: &Path, ids: &[String], skip: &str) -> Vec<(String, String, String)> {
    let jars: Vec<PathBuf> = enabled_jars(mods_dir)
        .into_iter()
        .filter(|p| p.file_name().is_some_and(|n| n != skip))
        .collect();
    let refs: Vec<&PathBuf> = jars.iter().collect();
    let on = read_all(&refs);
    let v = view(&on);
    let ov = overrides(mods_dir);
    let mut out = Vec::new();
    for (path, j) in &on {
        for (id, range) in seen_as(j, v).1 {
            if ids.iter().any(|i| i.eq_ignore_ascii_case(id))
                && !matches!(range.trim(), "" | "*" | "[0,)" | ">=0")
                && !overridden(&ov, j, id)
            {
                let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                out.push((file, j.name.clone(), range.clone()));
                break;
            }
        }
    }
    out.sort();
    out
}

/// Whether the jar at `path` asks for a newer `id` than `have`, the way
/// [`blockers`] finds a wrong version or too old a loader.
pub fn needs_newer(path: &Path, id: &str, have: &str) -> bool {
    jar(path).is_some_and(|j| {
        let lists = [&j.requires, &j.optional];
        let forge = j.forge.as_ref().map(|f| [&f.0, &f.1]);
        let fabric = j.fabric.as_ref().map(|f| &f.requires);
        lists
            .into_iter()
            .chain(forge.into_iter().flatten())
            .chain(fabric)
            .flatten()
            .any(|(i, r)| i == id && too_old(r, have))
    })
}

/// How many threads read jars at once. Each holds whole nested jars in
/// memory while it works, so a pack's first scan costs this many times a
/// big jar at its peak: 3 keep that to a third of what 8 did, and the
/// scan still runs in the background.
const JAR_THREADS: usize = 3;

/// Reads jars on a few threads.
fn read_all(list: &[&PathBuf]) -> Vec<(PathBuf, Arc<JarInfo>)> {
    read_all_with(list, &|p| jar(p))
}

/// [`read_all`] reading each jar with `read`.
fn read_all_with(list: &[&PathBuf], read: &(dyn Fn(&PathBuf) -> Option<Arc<JarInfo>> + Sync)) -> Vec<(PathBuf, Arc<JarInfo>)> {
    let chunk = list.len().div_ceil(JAR_THREADS).max(1);
    let out = std::thread::scope(|s| {
        let parts: Vec<_> = list
            .chunks(chunk)
            .map(|part| {
                std::thread::Builder::new()
                    .name("jar-scan".into())
                    .spawn_scoped(s, move || part.iter().filter_map(|p| read(p).map(|j| ((*p).clone(), j))).collect::<Vec<_>>())
                    .expect("a thread for reading jars")
            })
            .collect();
        parts.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    });
    // The scan's buffers are free now: give their pages back.
    crate::heap::trim_soon();
    out
}

/// The pack's NeoForge dependency overrides (`config/fml.toml` beside the
/// mods folder): for each mod id, the mods whose constraints the loader
/// drops for it ("-dep"). Better MC 5 ships `citresewn = ["-connector"]`,
/// so CITResewn's "incompatible with Connector" never stops the game.
/// "+dep" only changes load order, so it isn't kept.
type Overrides = HashMap<String, HashSet<String>>;

fn overrides(mods_dir: &Path) -> Overrides {
    let Some(text) = mods_dir.parent().and_then(|p| std::fs::read_to_string(p.join("config").join("fml.toml")).ok()) else {
        return Overrides::new();
    };
    let Ok(v) = toml::from_str::<toml::Value>(&text) else { return Overrides::new() };
    let mut out = Overrides::new();
    for (target, list) in v.get("dependencyOverrides").and_then(|t| t.as_table()).into_iter().flatten() {
        // An array of entries, or one bare string (TNP Limitless 8 writes it so).
        let entries: Vec<&str> = match list {
            toml::Value::String(s) => vec![s.as_str()],
            toml::Value::Array(a) => a.iter().filter_map(|x| x.as_str()).collect(),
            _ => Vec::new(),
        };
        for e in entries {
            if let Some(dep) = e.trim().strip_prefix('-') {
                out.entry(target.to_lowercase()).or_default().insert(dep.trim().to_lowercase());
            }
        }
    }
    out
}

/// Whether the overrides drop `j`'s constraint on mod `dep`.
fn overridden(o: &Overrides, j: &JarInfo, dep: &str) -> bool {
    !o.is_empty() && j.own.iter().any(|m| o.get(m).is_some_and(|s| s.contains(dep)))
}

/// The mod ids the game got far enough to load resources for on its last
/// start (Minecraft's "Reloading ResourceManager: ..., mod/<id>, ..." line in
/// `logs/latest.log`), and when that log was last written. Two mods both in
/// there did load side by side, whatever their metadata says.
fn loaded_last_start(mods_dir: &Path) -> Option<(HashSet<String>, std::time::SystemTime)> {
    let log = mods_dir.parent()?.join("logs").join("latest.log");
    let at = std::fs::metadata(&log).ok()?.modified().ok()?;
    let text = std::fs::read_to_string(&log).ok()?;
    let line = text.lines().find_map(|l| l.split_once("Reloading ResourceManager:").map(|x| x.1))?;
    let ids = line
        .split(", ")
        .filter_map(|p| p.trim().strip_prefix("mod/"))
        // A jar with several mods is one pack: "mod/accessories_compat_layer,tclayer".
        .flat_map(|p| p.split(','))
        .map(|id| id.trim().to_lowercase())
        .collect();
    Some((ids, at))
}

/// The enabled jars of a mods folder.
/// Whether Sinytra Connector is among the enabled mods.
pub fn connector_in(mods_dir: &Path) -> bool {
    let jars = enabled_jars(mods_dir);
    has_connector(&read_all(&jars.iter().collect::<Vec<_>>()))
}

fn enabled_jars(mods_dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(mods_dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.to_string_lossy().to_lowercase().ends_with(".jar") && p.is_file())
        .collect()
}

/// How many of the turned-on mods in `mods_dir` need each mod id (their
/// own requirements, read from the jars and cached). A mod many others need
/// is a library: an error often passes through its code without being its
/// fault.
pub fn dependents(mods_dir: &Path) -> HashMap<String, usize> {
    let enabled = hopper_crash::modjar::jar_files(mods_dir);
    let refs: Vec<&PathBuf> = enabled.iter().collect();
    hopper_crash::modjar::dependents_of(&read_all(&refs))
}

/// [`dependents`] with the size and time of each jar from a listing of the
/// folder (see [`hopper_crash::modfacts::list`]).
pub fn dependents_listed(mods_dir: &Path, listed: &HashMap<PathBuf, hopper_crash::modfacts::Stamp>) -> HashMap<String, usize> {
    let enabled = hopper_crash::modjar::jar_files(mods_dir);
    let refs: Vec<&PathBuf> = enabled.iter().collect();
    let read = |p: &PathBuf| match listed.get(p) {
        Some(stamp) => jar_at(p, *stamp),
        None => jar(p),
    };
    hopper_crash::modjar::dependents_of(&read_all_with(&refs, &read))
}

/// Each requirement of a turned-on jar that other turned-on jars meet: (the
/// jar that needs it, the jars that meet it). The first stops loading once
/// all of the others are gone (see [`crate::removal`]).
pub fn met_needs(mods_dir: &Path) -> Vec<(String, Vec<String>)> {
    met_needs_with(mods_dir, &[])
}

/// [`met_needs`] as it was with `extra` still in: jars that went (removed,
/// or turned off) since, each by where it is now and the name it had. Lets a
/// graph read after a change still say what the change broke.
pub fn met_needs_with(mods_dir: &Path, extra: &[(PathBuf, String)]) -> Vec<(String, Vec<String>)> {
    let mut enabled = enabled_jars(mods_dir);
    let named: HashMap<PathBuf, &str> = extra.iter().filter(|(p, n)| p.is_file() && !enabled.iter().any(|e| e.file_name().is_some_and(|f| f.to_string_lossy() == *n))).map(|(p, n)| (p.clone(), n.as_str())).collect();
    enabled.extend(named.keys().cloned());
    let refs: Vec<&PathBuf> = enabled.iter().collect();
    let on = read_all(&refs);
    let v = view(&on);
    let ov = overrides(mods_dir);
    let file = |p: &Path| named.get(p).map(|n| n.to_string()).unwrap_or_else(|| p.file_name().unwrap_or_default().to_string_lossy().into_owned());
    let mut providers: HashMap<String, Vec<String>> = HashMap::new();
    for (path, j) in &on {
        for id in seen_as(j, v).0 {
            providers.entry(normalize(&id, v.connector)).or_default().push(file(path));
        }
    }
    // Embeddium answers to "sodium" (see [`provided_ids`]).
    if let Some(e) = providers.get("embeddium").cloned() {
        providers.entry("sodium".into()).or_default().extend(e);
    }
    let mut out = Vec::new();
    for (path, j) in &on {
        let me = file(path);
        for (id, _) in seen_as(j, v).1 {
            if BUILTIN.contains(&id.as_str()) || overridden(&ov, j, id) {
                continue;
            }
            if let Some(any) = providers.get(&normalize(id, v.connector)).filter(|any| !any.contains(&me)) {
                out.push((me.clone(), any.clone()));
            }
        }
    }
    out
}

/// Of the jars `held` (file names in `mods_dir`), the ones the jars `going`
/// can't load without: nothing in `going` provides what they need. Followed
/// through, so a library's own library comes too.
pub fn needed_from(mods_dir: &Path, going: &[String], held: &[String]) -> HashSet<String> {
    if held.is_empty() {
        return HashSet::new();
    }
    let jars = enabled_jars(mods_dir);
    let refs: Vec<&PathBuf> = jars.iter().collect();
    let all = read_all(&refs);
    let v = view(&all);
    let name = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let (mut on, mut off): (Vec<_>, Vec<_>) = all.into_iter().partition(|(p, _)| going.contains(&name(p)));
    off.retain(|(p, _)| held.contains(&name(p)));
    let mut out = HashSet::new();
    loop {
        let have = provided_ids(&on, v);
        let wanted: HashSet<String> = on
            .iter()
            .flat_map(|(_, j)| seen_as(j, v).1.iter().map(|(id, _)| normalize(id, v.connector)))
            .filter(|id| !have.contains(id))
            .collect();
        let (found, rest): (Vec<_>, Vec<_>) =
            off.into_iter().partition(|(_, j)| seen_as(j, v).0.iter().any(|id| wanted.contains(&normalize(id, v.connector))));
        if found.is_empty() {
            return out;
        }
        out.extend(found.iter().map(|(p, _)| name(p)));
        on.extend(found);
        off = rest;
    }
}

/// Required mod ids no enabled jar in `mods_dir` provides.
/// Turned-on mods an update of `file` would stop loading: each needs the
/// mod in `file` at a version range that takes `from` (its version now)
/// but not `to` (the update's). Both are read from the file names, so the
/// two are judged alike. (their name, the range they need), by name.
pub fn broken_by(mods_dir: &Path, file: &str, from: &str, to: &str) -> Vec<(String, String)> {
    let Some(me) = jar(&mods_dir.join(file)) else { return Vec::new() };
    let enabled: Vec<PathBuf> = std::fs::read_dir(mods_dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.to_string_lossy().to_lowercase().ends_with(".jar") && p.file_name().is_some_and(|n| n != file))
        .collect();
    let refs: Vec<&PathBuf> = enabled.iter().collect();
    let mut out: Vec<(String, String)> = Vec::new();
    let on = read_all(&refs);
    let v = view(&on);
    let ov = overrides(mods_dir);
    for (_, j) in &on {
        for (id, range) in seen_as(j, v).1 {
            if me.own.contains(id)
                && !overridden(&ov, j, id)
                && accepts(range, from) == Some(true)
                && accepts(range, to) == Some(false)
                && !out.iter().any(|(n, _)| *n == j.name)
            {
                out.push((j.name.clone(), range.clone()));
            }
        }
    }
    out.sort();
    out
}

/// What the Mods tab warns about: required mods missing, jars that are one
/// mod twice, what the loader will refuse, and when the game last loaded
/// these mods fine. Hopper Server sends it for its servers
/// (`GET /servers/{id}/mods/problems`) so Hopper desktop shows the same
/// banners for them. Reads every jar: run it off the UI thread.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Problems {
    pub missing: Vec<Missing>,
    pub dups: Vec<crate::install::Duplicate>,
    pub blockers: Vec<Blocker>,
    pub loaded_fine: Option<i64>,
}

pub fn problems(inst: &crate::instances::Instance) -> Problems {
    let dir = inst.mods_dir();
    Problems {
        missing: missing(&dir),
        dups: crate::install::duplicates(inst),
        blockers: blockers(&dir, &inst.loader, &inst.game_version),
        loaded_fine: loaded_fine(&inst.root),
    }
}

pub fn missing(mods_dir: &Path) -> Vec<Missing> {
    missing_without(mods_dir, &[])
}

/// Whether a turned-on jar `which` picks requires one of `ids`, however the
/// loader reads the jar: only those jars are opened. A yes may still be no
/// problem (another mod provides the id): [`missing_without`] tells.
pub fn any_asks_for(mods_dir: &Path, which: impl Fn(&str) -> bool, ids: &[String]) -> bool {
    let jars = enabled_jars(mods_dir);
    let picked: Vec<&PathBuf> = jars.iter().filter(|p| p.file_name().is_some_and(|n| which(&n.to_string_lossy()))).collect();
    read_all(&picked).iter().any(|(_, j)| {
        let forge = j.forge.as_ref().map(|f| &f.0);
        let fabric = j.fabric.as_ref().map(|f| &f.requires);
        std::iter::once(&j.requires).chain(forge).chain(fabric).flatten().any(|(id, _)| ids.contains(id))
    })
}

/// [`missing`] as it would be with the files named in `without` gone.
pub fn missing_without(mods_dir: &Path, without: &[String]) -> Vec<Missing> {
    let entries: Vec<PathBuf> = std::fs::read_dir(mods_dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let n = p.file_name().unwrap_or_default().to_string_lossy();
            !without.iter().any(|w| *w == n)
        })
        .collect();
    let is = |p: &Path, ext: &str| p.to_string_lossy().to_lowercase().ends_with(ext);
    let enabled: Vec<&PathBuf> = entries.iter().filter(|p| is(p, ".jar")).collect();
    let disabled: Vec<&PathBuf> = entries.iter().filter(|p| is(p, ".jar.disabled")).collect();
    missing_in(mods_dir, &enabled, &disabled)
}

fn missing_in(mods_dir: &Path, enabled: &[&PathBuf], disabled: &[&PathBuf]) -> Vec<Missing> {
    let on = read_all(enabled);
    let off = read_all(disabled);
    let v = view(&on);
    let provided = provided_ids(&on, v);
    // Which jar provides each id, and at what version.
    let versions: HashMap<&str, (&PathBuf, &str)> = on
        .iter()
        .flat_map(|(p, j)| j.versions.iter().map(move |(id, v)| (id.as_str(), (p, v.as_str()))))
        .collect();
    let name_of = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let ov = overrides(mods_dir);
    let mut out = Vec::new();
    for (path, j) in &on {
        let mut seen = HashSet::new();
        for (id, range) in seen_as(j, v).1 {
            if !seen.insert(id.clone()) || overridden(&ov, j, id) {
                continue;
            }
            if provided.contains(&normalize(id, v.connector)) {
                // Installed: is it too old for this mod? Like [`blockers`],
                // only the lower end counts: the loader runs a newer one
                // (ATMons runs Torchmaster's Cobblemon compat, made for
                // [1.6.0,1.7.0), on Cobblemon 1.7.3).
                if let Some((by, have)) = versions.get(id.as_str())
                    && *by != path
                    && too_old(range, have)
                {
                    out.push(Missing {
                        mod_name: if j.name.is_empty() { id.clone() } else { j.name.clone() },
                        file_name: name_of(path),
                        needs: id.clone(),
                        versions: range.clone(),
                        disabled_provider: None,
                        wrong_version: Some((name_of(by), have.to_string())),
                    });
                }
                continue;
            }
            let disabled_provider = off
                .iter()
                .find(|(_, d)| d.provides.iter().any(|p| p == id))
                .map(|(p, _)| {
                    p.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                });
            out.push(Missing {
                mod_name: if j.name.is_empty() {
                    id.clone()
                } else {
                    j.name.clone()
                },
                file_name: path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                needs: id.clone(),
                versions: range.clone(),
                disabled_provider,
                wrong_version: None,
            });
        }
    }
    out.sort_by_key(|a| a.mod_name.to_lowercase());
    out
}

/// Something in a mods folder the loader refuses at startup, besides a
/// missing mod ([`missing`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blocker {
    /// The jar at fault, and its mod's name.
    pub file_name: String,
    pub mod_name: String,
    pub kind: BlockerKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlockerKind {
    /// The loader or Minecraft isn't a version the mod accepts.
    Loader { id: String, versions: String, have: String },
    /// A mod it needs or works with is installed at a version it rejects.
    WrongVersion { needs: String, versions: String, jar: String, have: String },
    /// It refuses to load beside this installed mod.
    Incompatible { with: String, jar: String, reason: String },
    /// The loader can't read the jar as a mod: why.
    Invalid(String),
}

impl Blocker {
    /// One line for the user, after the mod's name.
    pub fn text(&self) -> String {
        match &self.kind {
            BlockerKind::Loader { id, versions, have } => {
                format!("needs {} {}, this instance has {have}", loader_name(id), range_words(versions))
            }
            BlockerKind::WrongVersion { needs, versions, jar, have } => {
                format!("only works with {needs} {}, {jar} is {have}", range_words(versions))
            }
            BlockerKind::Incompatible { with, jar, reason } => {
                let why = if reason.is_empty() { String::new() } else { format!(": {reason}") };
                format!("won't load beside {with} ({jar}){why}")
            }
            BlockerKind::Invalid(why) => why.clone(),
        }
    }

    /// [`Self::text`] in pieces, so the other mod can be shown as a link:
    /// the words before it, the other mod (its id and jar), the words after
    /// it, and why (its own line).
    pub fn parts(&self) -> BlockerParts {
        match &self.kind {
            BlockerKind::WrongVersion { needs, versions, jar, have } => BlockerParts {
                lead: "only works with".into(),
                other: Some((needs.clone(), jar.clone())),
                tail: format!("{}; you have {have}", range_words(versions)),
                why: String::new(),
            },
            BlockerKind::Incompatible { with, jar, reason } => BlockerParts {
                lead: "won't load beside".into(),
                other: Some((with.clone(), jar.clone())),
                tail: String::new(),
                why: reason.clone(),
            },
            _ => BlockerParts { lead: self.text(), other: None, tail: String::new(), why: String::new() },
        }
    }
}

/// See [`Blocker::parts`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlockerParts {
    pub lead: String,
    /// The other mod: its mod id and the jar it's in.
    pub other: Option<(String, String)>,
    pub tail: String,
    pub why: String,
}

/// What "Update X" does on an "only works with X 1.2 or newer" row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateFix {
    /// X's listed update reaches the range: apply it.
    Apply,
    /// X is a tracked project but its listed update (if any) isn't known to
    /// reach the range: show its versions to pick from.
    Versions,
    /// X is a jar with no project: look it up.
    Search,
}

/// [`UpdateFix`] for the other mod: its project (0 = untracked jar) and
/// the version its listed update brings (`None`: no update listed). A
/// version the range can't be checked against isn't offered as the fix.
pub fn update_fix(range: &str, project_id: u64, offered: Option<&str>) -> UpdateFix {
    if project_id == 0 {
        return UpdateFix::Search;
    }
    match offered.map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) if accepts(range, v) == Some(true) => UpdateFix::Apply,
        _ => UpdateFix::Versions,
    }
}

fn loader_name(id: &str) -> &str {
    match id {
        "neoforge" => "NeoForge",
        "forge" => "Forge",
        "fabricloader" => "Fabric Loader",
        "quilt_loader" => "Quilt Loader",
        "minecraft" => "Minecraft",
        _ => id,
    }
}

/// A version range in words, so players never read a mod file's brackets:
/// "[21.1.262,)" → "21.1.262 or newer", "[19.2.17,20.0.0)" → "19.2.17 or
/// newer, before 20.0.0". Anything else stays as written.
pub fn range_words(r: &str) -> String {
    let t = r.trim();
    for (op, after) in [(">=", " or newer"), ("<=", " or older")] {
        if let Some(v) = t.strip_prefix(op) {
            return format!("{}{after}", v.trim());
        }
    }
    if let Some(v) = t.strip_prefix('<') {
        return format!("before {}", v.trim());
    }
    // Mods write "[15.10, )" as often as "[15.10,)": read without spaces.
    let tight: String = t.split_whitespace().collect();
    // One range, or several of which any will do: "[1,2),[3,)".
    tight
        .split_inclusive([']', ')'])
        .map(|part| interval_words(part.trim_start_matches(',')))
        .collect::<Option<Vec<_>>>()
        .filter(|parts| !parts.is_empty())
        .map_or_else(|| t.to_string(), |parts| parts.join(" or "))
}

/// One "[a,b)" style range: a square bracket's end counts, a round one's
/// doesn't. `None`: not one.
fn interval_words(part: &str) -> Option<String> {
    let inner = part.strip_prefix(['[', '('])?.strip_suffix([']', ')'])?;
    // A list of versions (Fabric's `["1.21", "1.21.1"]`) is not a range.
    if inner.contains('"') {
        return None;
    }
    let (from, to) = (part.starts_with('['), part.ends_with(']'));
    let Some((a, b)) = inner.split_once(',') else {
        return (!inner.is_empty()).then(|| format!("exactly {inner}"));
    };
    let low = (!a.is_empty()).then(|| if from { format!("{a} or newer") } else { format!("newer than {a}") });
    let high = (!b.is_empty()).then(|| if to { format!("{b} or older") } else { format!("before {b}") });
    Some(match (low, high) {
        (Some(_), Some(_)) if from && to => format!("{a} to {b}"),
        (Some(l), Some(h)) => format!("{l}, {h}"),
        (Some(one), None) | (None, Some(one)) => one,
        (None, None) => "any version".to_string(),
    })
}

/// The loader's kind and version out of an instance's loader id:
/// "neoforge-21.1.259" → ("neoforge", "21.1.259"); "fabric-loader-0.16"
/// and "fabric-0.16.14-1.21.1" → ("fabric", "0.16…").
fn loader_version<'a>(loader: &'a str, game: &str) -> Option<(&'a str, &'a str)> {
    let (kind, rest) = loader.split_once('-')?;
    let rest = rest.strip_prefix("loader-").unwrap_or(rest);
    let v = rest.split('-').find(|p| *p != game && !p.is_empty())?;
    Some((kind, v))
}

/// Whether Minecraft `v` is at least 1.`min.0`.`min.1` (26.1 and on count
/// as newer than any 1.x).
fn mc_at_least(v: &str, min: (u64, u64)) -> bool {
    let mut p = v.split('.').map(|x| x.parse::<u64>().unwrap_or(0));
    match (p.next(), p.next(), p.next()) {
        (Some(1), Some(a), b) => (a, b.unwrap_or(0)) >= min,
        (Some(y), _, _) => y > 1,
        _ => false,
    }
}

/// Whether `have` is below `range`'s lowest version. Only that stops the
/// game: NeoForge loads mods past a range's upper end (Cucumber's
/// "[1.21,1.21.1)" on 1.21.1 runs).
pub fn too_old(range: &str, have: &str) -> bool {
    let r = range.trim().trim_matches('"');
    if r.starts_with('[') && r.contains('"') {
        let Ok(alts) = serde_json::from_str::<Vec<String>>(r) else { return false };
        return !alts.is_empty() && alts.iter().all(|a| too_old(a, have));
    }
    if r.starts_with('[') || r.starts_with('(') {
        let inner = r[1..].trim_end_matches([']', ')']);
        let lo = inner.split(',').next().unwrap_or_default().trim();
        return !lo.is_empty() && accepts(&format!("{}{lo},)", &r[..1]), have) == Some(false);
    }
    r.split_whitespace().any(|part| {
        if part.starts_with('<') {
            return false;
        }
        let v = part.trim_start_matches(['>', '=', '~', '^']).trim_end_matches(".x").trim_end_matches(".*");
        !v.is_empty() && accepts(&format!(">={v}"), have) == Some(false)
    })
}

/// What the loader will refuse in `mods_dir` for an instance of `loader`
/// ("neoforge-21.1.259") and Minecraft `game`: mods needing another loader
/// or Minecraft version, wrong versions of needed or optional mods, mods
/// that refuse each other, and jars the loader can't read. Missing mods
/// are [`missing`]'s.
pub fn blockers(mods_dir: &Path, loader: &str, game: &str) -> Vec<Blocker> {
    blockers_in(mods_dir, loader, game, &enabled_jars(mods_dir), false)
}

/// One mod's update: the jars it replaces, and the one that takes their
/// place (none when the mod is turned off, so nothing loads either way).
pub(crate) struct Change {
    pub old: Vec<PathBuf>,
    pub new: Option<PathBuf>,
}

/// The updates to leave out so the folder still loads with the rest: their
/// index in `changes`, and why. Judged on the downloaded jars, since a new
/// version's needs are only written inside it. Problems the folder already
/// has don't count: they mustn't stop a player fixing another mod.
#[cfg(test)]
pub(crate) fn held_back(inst: &crate::instances::Instance, changes: &[Change]) -> Vec<(usize, String)> {
    holds(inst, changes).held
}

/// What [`holds`] found.
#[derive(Default)]
pub(crate) struct Holds {
    /// The changes to leave out: their index, and why.
    pub held: Vec<(usize, String)>,
    /// The mod ids at the root of it: updating one of those too might let
    /// the held ones through.
    pub wanted: HashSet<String>,
    /// The other mod a held change is short of: the change's index, the mod
    /// id, and the versions it takes when no jar provides it at all.
    pub lacks: Vec<(usize, String, Option<String>)>,
    /// Reasons that are an installed mod being too old, by the reason: the
    /// versions asked for, the version installed and its jar.
    pub too_old: HashMap<String, (String, String, String)>,
}

/// [`held_back`], with what would let the held ones through.
pub(crate) fn holds(inst: &crate::instances::Instance, changes: &[Change]) -> Holds {
    let Holds { mut held, mut wanted, mut lacks, too_old: mut old } = Holds::default();
    if changes.iter().all(|c| c.new.is_none()) {
        return Holds { held, wanted, lacks, too_old: old };
    }
    let dir = inst.mods_dir();
    let before = enabled_jars(&dir);
    // (jar at fault, its mod, the mod id it's about, what's wrong, the mod it's
    // short of and the versions when nothing provides it)
    type Old = Option<(String, String, String)>;
    type Problem = (String, String, Option<String>, String, Option<(String, Option<String>)>, Old);
    let problems = |paths: &[PathBuf]| -> Vec<Problem> {
        let blocked = blockers_in(&dir, &inst.loader, &inst.game_version, paths, true).into_iter().map(|b| {
            let about = match &b.kind {
                BlockerKind::WrongVersion { needs, .. } => Some(needs.clone()),
                BlockerKind::Incompatible { with, .. } => Some(with.clone()),
                BlockerKind::Loader { id, .. } => Some(id.clone()),
                BlockerKind::Invalid(_) => None,
            };
            // Said with the other mod's name and short versions: a player
            // doesn't read jar names.
            let why = match &b.kind {
                BlockerKind::WrongVersion { needs, versions, jar: other, have } => {
                    let name = paths
                        .iter()
                        .find(|p| p.file_name().is_some_and(|n| n == other.as_str()))
                        .and_then(|p| jar(p))
                        .map(|j| j.name.clone())
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| needs.clone());
                    let plain = |v: &str| v.replace(&format!("{}-", inst.game_version), "");
                    format!("{} only works with {name} {}; you have {}", b.mod_name, plain(&range_words(versions)), plain(have))
                }
                _ => format!("{} {}", b.mod_name, b.text()),
            };
            let short = match &b.kind {
                BlockerKind::WrongVersion { needs, .. } => Some((needs.clone(), None)),
                _ => None,
            };
            let older = match &b.kind {
                BlockerKind::WrongVersion { versions, jar, have, .. } if too_old(versions, have) => Some((versions.clone(), have.clone(), jar.clone())),
                _ => None,
            };
            (b.file_name, b.mod_name, about, why, short, older)
        });
        let missing = missing_in(&dir, &paths.iter().collect::<Vec<_>>(), &[]).into_iter().map(|m| {
            let why = format!("{} needs {} {}", m.mod_name, m.needs, m.versions);
            let short = Some((m.needs.clone(), m.wrong_version.is_none().then_some(m.versions)));
            (m.file_name, m.mod_name, Some(m.needs), why, short, None)
        });
        blocked.chain(missing).collect()
    };
    let prior: HashSet<(String, Option<String>)> = problems(&before).into_iter().map(|p| (p.1, p.2)).collect();
    // Leaving one out can strand another that needed it, so go round until
    // nothing new is wrong. Every round holds at least one.
    loop {
        let live: Vec<usize> = (0..changes.len()).filter(|i| !held.iter().any(|(h, _)| h == i)).collect();
        let mut after = before.clone();
        for &i in &live {
            after.retain(|p| !changes[i].old.contains(p));
        }
        after.extend(live.iter().filter_map(|&i| changes[i].new.clone()));
        let new: Vec<_> = problems(&after).into_iter().filter(|p| !prior.contains(&(p.1.clone(), p.2.clone()))).collect();
        let Some(first) = new.first() else { return Holds { held, wanted, lacks, too_old: old } };
        for (jar_name, _, about, _, _, _) in &new {
            wanted.extend(about.clone());
            // The mod at fault, when it's one already installed.
            if let Some(j) = after.iter().find(|p| p.file_name().is_some_and(|n| n == jar_name.as_str())).and_then(|p| jar(p)) {
                wanted.extend(j.provides.iter().cloned());
            }
        }
        let round = held.len();
        for (jar_name, _, about, why, short, older) in &new {
            // The update's own jar, else the update of the mod it leans on.
            let culprit = live
                .iter()
                .find(|&&i| changes[i].new.as_ref().is_some_and(|p| p.file_name().is_some_and(|n| n == jar_name.as_str())))
                .or_else(|| {
                    let id = about.as_ref()?;
                    live.iter().find(|&&i| {
                        changes[i].old.iter().chain(&changes[i].new).any(|p| jar(p).is_some_and(|j| j.provides.contains(id)))
                    })
                });
            let Some(&i) = culprit else { continue };
            // A lack counts only when it's the reason said: a library can't
            // help a file that also needs a newer loader.
            if !held.iter().any(|(h, _)| *h == i) {
                held.push((i, why.clone()));
                if let Some((id, range)) = short {
                    lacks.push((i, id.clone(), range.clone()));
                }
                if let Some(older) = older {
                    old.insert(why.clone(), older.clone());
                }
            }
        }
        // No telling which one did it: leave them all, rather than guess.
        if held.len() == round {
            held.extend(live.iter().map(|&i| (i, first.3.clone())));
            return Holds { held, wanted, lacks, too_old: old };
        }
    }
}

/// Whether the jar at `path` is one of the mods `ids` names.
pub(crate) fn provides_any(path: &Path, ids: &HashSet<String>) -> bool {
    jar(&path.to_path_buf()).is_some_and(|j| j.provides.iter().any(|p| ids.contains(p)))
}

/// Whether the jar at `path` is the mod `id` at a version `range` takes.
pub(crate) fn fits(path: &Path, id: &str, range: &str) -> bool {
    jar(&path.to_path_buf()).is_some_and(|j| {
        j.provides.iter().any(|p| p == id) && !j.versions.iter().any(|(i, v)| i == id && too_old(range, v))
    })
}

/// The jar in `mods_dir` that is the mod `id`, turned on or off, leaving out
/// the files being replaced.
pub(crate) fn installed_provider(mods_dir: &Path, id: &str, replaced: &[PathBuf]) -> Option<PathBuf> {
    let ids = HashSet::from([id.to_string()]);
    std::fs::read_dir(mods_dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let n = p.to_string_lossy().to_lowercase();
            (n.ends_with(".jar") || n.ends_with(".jar.disabled")) && !replaced.contains(p)
        })
        .find(|p| provides_any(p, &ids))
}

fn blockers_in(mods_dir: &Path, loader: &str, game: &str, paths: &[PathBuf], updating: bool) -> Vec<Blocker> {
    let refs: Vec<&PathBuf> = paths.iter().collect();
    let on = read_all(&refs);
    let name_of = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mod_name = |p: &Path, j: &JarInfo| if j.name.is_empty() { name_of(p) } else { j.name.clone() };
    let mut out = Vec::new();

    // The loader's own ids, at the instance's versions.
    let lv = loader_version(loader, game);
    let neoforge = lv.is_some_and(|(k, _)| k.eq_ignore_ascii_case("neoforge"));
    let mut builtin: HashMap<&str, &str> = HashMap::new();
    if !game.is_empty() {
        builtin.insert("minecraft", game);
    }
    if let Some((kind, v)) = lv {
        match kind.to_ascii_lowercase().as_str() {
            "neoforge" => {
                builtin.insert("neoforge", v);
                // 1.20.1's NeoForge still answered to "forge".
                if !mc_at_least(game, (20, 2)) {
                    builtin.insert("forge", v);
                }
            }
            "forge" => {
                builtin.insert("forge", v);
            }
            "fabric" => {
                builtin.insert("fabricloader", v);
            }
            "quilt" => {
                builtin.insert("quilt_loader", v);
            }
            _ => {}
        }
    }

    // Jars that aren't mods to this loader. NeoForge from 1.20.5 reports
    // them; older loaders pass over them.
    if neoforge && mc_at_least(game, (20, 5)) {
        let connector = has_connector(&on);
        for p in paths {
            let Some((_, j)) = on.iter().find(|(q, _)| q == p) else {
                out.push(Blocker {
                    file_name: name_of(p),
                    mod_name: name_of(p),
                    kind: BlockerKind::Invalid("can't be opened as a jar (a broken download?)".into()),
                });
                continue;
            };
            let why = match j.meta.neoforge {
                // FML 4 (to 1.21.1) needs modLoader in the file.
                Some(false) if !mc_at_least(game, (21, 2)) => {
                    Some("isn't a valid NeoForge mod file here (made for a newer NeoForge: no modLoader)")
                }
                Some(_) => None,
                None if j.meta.fml_without_toml => None,
                None if j.meta.fabric && !connector => Some("is a Fabric mod, not a NeoForge one"),
                None => None,
            };
            if let Some(why) = why {
                out.push(Blocker { file_name: name_of(p), mod_name: mod_name(p, j), kind: BlockerKind::Invalid(why.into()) });
            }
        }
    }

    let versions: HashMap<&str, (&PathBuf, &str)> = on
        .iter()
        .flat_map(|(p, j)| j.versions.iter().map(move |(id, v)| (id.as_str(), (p, v.as_str()))))
        .collect();
    // Which jar provides each id (nested ones too), for incompatibilities.
    let mut provider: HashMap<&str, &PathBuf> = HashMap::new();
    for (p, j) in &on {
        for id in &j.provides {
            provider.entry(id.as_str()).or_insert(p);
        }
    }
    // Nested mods' versions, for incompatibilities: the highest nested copy
    // (the one the loader picks), and a top-level jar's own version over it.
    let mut inc_versions: HashMap<&str, &str> = HashMap::new();
    for (_, j) in &on {
        for (id, v) in &j.nested_versions {
            let e = inc_versions.entry(id.as_str()).or_insert(v.as_str());
            if cmp(v, e) == Some(std::cmp::Ordering::Greater) {
                *e = v.as_str();
            }
        }
    }
    for (id, (_, v)) in &versions {
        inc_versions.insert(id, v);
    }

    // Forge, and NeoForge for 1.20.1, read mods.toml over neoforge.mods.toml.
    let reads_mods_toml = !neoforge || !mc_at_least(game, (20, 5));
    // Fabric and Quilt read a dual jar's fabric.mod.json.
    let fabric = lv.is_some_and(|(k, _)| k.eq_ignore_ascii_case("fabric") || k.eq_ignore_ascii_case("quilt"));
    let none: Vec<(String, String)> = Vec::new();
    let ov = overrides(mods_dir);
    let last = loaded_last_start(mods_dir);
    // Both mods loaded on the last start, and neither jar changed since.
    let loaded_together = |a: &Path, a_ids: &[String], b: &Path, b_id: &str| {
        let Some((ids, at)) = &last else { return false };
        let older = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).is_ok_and(|t| t <= *at);
        a_ids.iter().any(|i| ids.contains(i)) && ids.contains(b_id) && older(a) && older(b)
    };
    for (path, j) in &on {
        let (requires, optional, incompatible) = match (&j.fabric, &j.forge) {
            (Some(f), _) if fabric => (&f.requires, &none, &f.incompatible),
            (_, Some(f)) if reads_mods_toml => (&f.0, &f.1, &f.2),
            _ => (&j.requires, &j.optional, &j.incompatible),
        };
        let mut seen = HashSet::new();
        for (id, range) in requires.iter().chain(optional) {
            if !seen.insert(id.clone()) || j.provides.contains(id) || overridden(&ov, j, id) {
                continue;
            }
            if let Some(have) = builtin.get(id.as_str()) {
                if too_old(range, have) {
                    out.push(Blocker {
                        file_name: name_of(path),
                        mod_name: mod_name(path, j),
                        kind: BlockerKind::Loader { id: id.clone(), versions: range.clone(), have: have.to_string() },
                    });
                }
                continue;
            }
            if let Some((by, have)) = versions.get(id.as_str())
                && *by != path
                && (too_old(range, have)
                    || (updating && fabric && range.starts_with('=') && accepts(range, have) == Some(false)))
            {
                out.push(Blocker {
                    file_name: name_of(path),
                    mod_name: mod_name(path, j),
                    kind: BlockerKind::WrongVersion {
                        needs: id.clone(),
                        versions: range.clone(),
                        jar: name_of(by),
                        have: have.to_string(),
                    },
                });
            }
        }
        for (id, range, reason) in incompatible {
            // Embeddium gets Iris past its own "incompatible" (ATM10 runs both).
            if id == "embeddium" || overridden(&ov, j, id) {
                continue;
            }
            let Some(by) = provider.get(id.as_str()).filter(|by| **by != path) else { continue };
            if loaded_together(path, &j.own, by, id) {
                continue;
            }
            // Its version, when known, must be in the range.
            let hit = match inc_versions.get(id.as_str()) {
                Some(have) => accepts(range, have) != Some(false),
                None => true,
            };
            if hit {
                out.push(Blocker {
                    file_name: name_of(path),
                    mod_name: mod_name(path, j),
                    kind: BlockerKind::Incompatible { with: id.clone(), jar: name_of(by), reason: reason.clone() },
                });
            }
        }
    }
    out.sort_by_key(|b| b.mod_name.to_lowercase());
    out
}

/// Whether any of a mod's published files (`names`: file names or
/// titles) has a version `range` accepts. `None` when the range isn't
/// understood. False means the version asked for doesn't exist, usually a
/// mistake in the asking mod (FTB Library 2101.1.38 asks for FTB XMod
/// Compat "2101.1.14", whose versions are 21.1.x).
pub fn range_published(range: &str, names: &[String]) -> Option<bool> {
    let mut understood = false;
    for v in names.iter().flat_map(|n| versions_in(n)) {
        match accepts(range, &v) {
            Some(true) => return Some(true),
            Some(false) => understood = true,
            None => {}
        }
    }
    understood.then_some(false)
}

/// Whether no published file (`names`, for this Minecraft and loader) is
/// new enough for `range`. Only said when the installed jar's name carries
/// its version (`have`): a mod whose file names are numbered some other way
/// can't be judged from them.
pub fn not_out_yet(range: &str, have: &str, installed: &str, names: &[String], game: &str) -> bool {
    let strip = |s: &str| s.replace(game, "");
    let Some(have) = versions_in(&strip(have)).into_iter().next() else { return false };
    let names: Vec<String> = names.iter().map(|n| strip(n)).collect();
    versions_in(&strip(installed)).contains(&have) && range_published(range, &names) == Some(false)
}

/// When the game last finished loading with the mods as they are now:
/// `logs/latest.log` reached the title screen ("Sound engine started")
/// and nothing in `mods` changed after that run began. A pack that just
/// worked can't be stopped at loading by what [`missing`] and
/// [`blockers`] read from metadata (some mods stand in for others while
/// the game loads), so callers soften their warning then. Seconds since
/// the epoch.
pub fn loaded_fine(root: &Path) -> Option<i64> {
    let log = root.join("logs").join("latest.log");
    let started = log_started(&log)?;
    let changed = std::fs::read_dir(root.join("mods"))
        .into_iter()
        .flatten()
        .flatten()
        // Not mods: caches like Sinytra Connector's "mods/.connector", which
        // it rewrites while the game starts.
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .filter_map(|e| e.metadata().ok()?.modified().ok())
        // The folder's own time: a jar taken out.
        .chain(std::fs::metadata(root.join("mods")).ok().and_then(|m| m.modified().ok()))
        .max()?;
    if changed > started {
        return None;
    }
    let mut text = String::new();
    std::fs::File::open(&log).ok()?.take(16 << 20).read_to_string(&mut text).ok()?;
    if !text.contains("Sound engine started") {
        return None;
    }
    started.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs() as i64)
}

/// When the run that wrote `log` began: its creation time where the file
/// system keeps one, else its last write.
fn log_started(log: &Path) -> Option<std::time::SystemTime> {
    let m = std::fs::metadata(log).ok()?;
    m.created().ok().or_else(|| m.modified().ok())
}

/// The crash rules' jar facts ([`hopper_crash::modfacts::ModFacts`]), from
/// this module's readers and caches.
pub struct Jars;

impl hopper_crash::modfacts::ModFacts for Jars {
    fn own_ids(&self, jar: &Path) -> (Vec<String>, String) {
        own_ids(jar)
    }
    fn own_ids_at(&self, jar: &Path, stamp: hopper_crash::modfacts::Stamp) -> (Vec<String>, String) {
        own_ids_at(jar, (stamp.0, stamp.1.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos())))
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
        dependents(mods_dir)
    }
    fn dependents_at(&self, mods_dir: &Path, listed: &HashMap<PathBuf, hopper_crash::modfacts::Stamp>) -> HashMap<String, usize> {
        dependents_listed(mods_dir, listed)
    }
    fn requires(&self, jar: &Path) -> Vec<String> {
        if jar.to_string_lossy().ends_with(crate::backups::REF_EXT) {
            return ref_requires(jar);
        }
        hopper_crash::modjar::jar(jar).map(|j| j.requires.iter().map(|(i, _)| i.clone()).collect()).unwrap_or_default()
    }
}

/// The mod ids a mod History kept only as a note needs (a removed jar):
/// the projects its note says it requires, as the instance's jars of those
/// projects are. Lets a crash from before the removal still see the mod
/// it was an add-on of.
fn ref_requires(note: &Path) -> Vec<String> {
    #[derive(serde::Deserialize)]
    struct Requires {
        #[serde(default)]
        requires: Vec<u64>,
    }
    // The note keeps the instance's entry for the jar (`addon`).
    #[derive(serde::Deserialize)]
    struct Note {
        #[serde(default)]
        requires: Vec<u64>,
        addon: Option<Requires>,
    }
    let Some(read) = std::fs::read(note).ok().and_then(|b| serde_json::from_slice::<Note>(&b).ok()) else { return Vec::new() };
    let read = Requires { requires: if read.requires.is_empty() { read.addon.map(|a| a.requires).unwrap_or_default() } else { read.requires } };
    // <instance>/.hopper-backups/<when>/<file>.hopper-ref
    let Some(root) = note.ancestors().nth(3) else { return Vec::new() };
    if read.requires.is_empty() {
        return Vec::new();
    }
    let Some(inst) = crate::instances::load(root) else { return Vec::new() };
    inst.addons
        .iter()
        .filter(|a| a.project_id != 0 && read.requires.contains(&a.project_id) && a.folder() == "mods")
        .flat_map(|a| {
            let on = root.join("mods").join(&a.file_name);
            own_ids(&if on.is_file() { on } else { root.join("mods").join(format!("{}.disabled", a.file_name)) }).0
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn update_fix_applies_only_an_update_that_reaches_the_range() {
        // The player's case: Applied Enhancements 1.1.9, OmniSequence wants 1.2.0+.
        assert_eq!(update_fix("[1.2.0,)", 42, Some("1.2.0")), UpdateFix::Apply);
        assert_eq!(update_fix("[3.26.24,)", 42, Some("3.26.30.1300")), UpdateFix::Apply);
        // Listed update too old, none listed, or a version that can't be read.
        assert_eq!(update_fix("[1.2.0,)", 42, Some("1.1.10")), UpdateFix::Versions);
        assert_eq!(update_fix("[1.2.0,)", 42, None), UpdateFix::Versions);
        assert_eq!(update_fix("[1.2.0,)", 42, Some("")), UpdateFix::Versions);
        assert_eq!(update_fix("NONE", 42, Some("1.2.0")), UpdateFix::Versions);
        // A jar with no project.
        assert_eq!(update_fix("[1.2.0,)", 0, Some("1.2.0")), UpdateFix::Search);
    }

    #[test]
    fn range_words_ignores_spaces_in_open_ranges() {
        // Jade Addons writes "[15.10, )"; the install card said "needs [15.10, )".
        assert_eq!(range_words("[15.10, )"), "15.10 or newer");
        assert_eq!(range_words("[15.10,)"), "15.10 or newer");
        assert_eq!(range_words(" [ 21.1.262 , ) "), "21.1.262 or newer");
        assert_eq!(range_words(">=1.2"), "1.2 or newer");
    }

    #[test]
    fn range_words_say_both_ends_without_brackets() {
        for (range, words) in [
            ("[19.2.17,20.0.0)", "19.2.17 or newer, before 20.0.0"),
            ("[1.21, 1.22]", "1.21 to 1.22"),
            ("(1.0,2.0)", "newer than 1.0, before 2.0"),
            ("(,1.8.13)", "before 1.8.13"),
            ("(,1.8.13]", "1.8.13 or older"),
            ("<1.8.13", "before 1.8.13"),
            ("(1.0,)", "newer than 1.0"),
            ("[1.21.1]", "exactly 1.21.1"),
            ("[1,2),[3,)", "1 or newer, before 2 or 3 or newer"),
            // Not a range: as written.
            ("1.2.3", "1.2.3"),
            ("*", "*"),
            (r#"["1.21","1.21.1"]"#, r#"["1.21","1.21.1"]"#),
        ] {
            assert_eq!(range_words(range), words, "{range}");
        }
    }

    fn jar(path: &Path, files: &[(&str, &str)]) {
        let raw: Vec<(&str, &[u8])> = files.iter().map(|(n, b)| (*n, b.as_bytes())).collect();
        std::fs::write(path, jar_bytes(&raw)).unwrap();
    }

    #[test]
    fn a_held_library_a_synced_mod_needs_is_found() {
        let tmp = tempfile::tempdir().unwrap();
        let add = |id: &str, needs: &str| {
            let mut toml = format!("modLoader=\"javafml\"\n[[mods]]\nmodId=\"{id}\"\nversion=\"1.0\"\n");
            if !needs.is_empty() {
                toml += &format!("[[dependencies.{id}]]\nmodId=\"{needs}\"\ntype=\"required\"\n");
            }
            jar(&tmp.path().join(format!("{id}.jar")), &[("META-INF/neoforge.mods.toml", &toml)]);
            format!("{id}.jar")
        };
        let going = [add("wormhole", "papyrus"), add("user", "shared"), add("shared", "")];
        let held = [add("papyrus", "base"), add("base", ""), add("minimap", ""), add("shared2", "")];
        assert_eq!(needed_from(tmp.path(), &going, &held), HashSet::from(["papyrus.jar".to_string(), "base.jar".to_string()]));
    }

    #[test]
    fn batch_checks_new_dependents_against_the_selected_provider() {
        let tmp = tempfile::tempdir().unwrap();
        let inst = crate::instances::Instance {
            root: tmp.path().to_owned(),
            loader: "fabric-0.20.1".into(),
            game_version: "26.3".into(),
            ..Default::default()
        };
        let mods = inst.mods_dir();
        std::fs::create_dir_all(&mods).unwrap();
        let make = |dir: &Path, id: &str, version: &str, needs: &str| {
            let path = dir.join(format!("{id}.jar"));
            let json = serde_json::json!({
                "schemaVersion": 1, "id": id, "name": id, "version": version,
                "depends": if needs.is_empty() { serde_json::json!({}) } else { serde_json::json!({"sodium":needs}) }
            });
            jar(&path, &[("fabric.mod.json", &json.to_string())]);
            path
        };
        let sodium = make(&mods, "sodium", "0.9.3+mc26.3", "");
        let options = make(&mods, "options", "2.2.6", "=0.9.3+mc26.3");
        let extra = make(&mods, "extra", "0.9.6", "0.9.3+mc26.3");
        let next = make(tmp.path(), "sodium", "0.9.4+mc26.3", "");
        let a = make(tmp.path(), "options", "2.2.9", "=0.9.4+mc26.3");
        let b = make(tmp.path(), "extra", "0.9.7", "0.9.4+mc26.3");
        // A mod that has nothing to do with them.
        let lone = make(&mods, "lone", "1", "");
        let lone2 = make(tmp.path(), "lone", "2", "");
        let change = |old: &PathBuf, new: &PathBuf| Change { old: vec![old.clone()], new: Some(new.clone()) };
        let held = |c: &[Change]| {
            let mut h: Vec<usize> = held_back(&inst, c).into_iter().map(|(i, _)| i).collect();
            h.sort();
            h
        };
        // The new dependents without the new Sodium: they stay, the rest goes in.
        assert_eq!(held(&[change(&options, &a), change(&extra, &b), change(&lone, &lone2)]), [0, 1]);
        // Sodium alone would break the old dependents.
        assert_eq!(held(&[change(&sodium, &next), change(&lone, &lone2)]), [0]);
        // All together is fine.
        assert_eq!(held(&[change(&sodium, &next), change(&options, &a), change(&extra, &b)]), [0usize; 0]);
        // One dependent left behind holds Sodium, and then the other with it.
        assert_eq!(held(&[change(&sodium, &next), change(&extra, &b), change(&lone, &lone2)]), [0, 1]);
    }

    fn jar_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (n, b) in files {
            z.start_file::<_, ()>(*n, Default::default()).unwrap();
            z.write_all(b).unwrap();
        }
        z.finish().unwrap().into_inner()
    }

    /// The crash rules read each jar's size and time from one listing of the
    /// folder: the answers are the ones a read of each jar gives.
    #[test]
    fn answers_from_a_folder_listing_match_the_ones_read_per_jar() {
        use hopper_crash::modfacts::{ModFacts, list};
        let dir = std::env::temp_dir().join(format!("hopper-deps-listed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let toml = |id: &str, dep: &str| format!("modLoader=\"javafml\"\n[[mods]]\nmodId=\"{id}\"\nversion=\"1.0\"\n{dep}");
        let need = "[[dependencies.addon]]\nmodId=\"lib\"\nmandatory=true\nversionRange=\"*\"\nside=\"BOTH\"\n";
        jar(&dir.join("lib.jar"), &[("META-INF/neoforge.mods.toml", &toml("lib", ""))]);
        jar(&dir.join("addon.jar"), &[("META-INF/neoforge.mods.toml", &toml("addon", need))]);
        std::fs::write(dir.join("notes.txt"), "x").unwrap();
        let listed = list(&dir);
        assert_eq!(listed.len(), 3, "every plain file is listed");
        assert_eq!(dependents_listed(&dir, &listed), dependents(&dir));
        assert_eq!(dependents_listed(&dir, &listed).get("lib"), Some(&1));
        let (path, stamp) = (dir.join("addon.jar"), listed[&dir.join("addon.jar")]);
        assert_eq!(Jars.own_ids_at(&path, stamp), own_ids(&path));
        assert_eq!(own_ids(&path).0, ["addon"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DeceasedCraft (Forge 1.20.1, Sinytra Connector) showed three missing
    /// mods that the game doesn't need.
    #[test]
    fn forge_pack_reads_mods_toml_and_connector_provides_fabric_api() {
        let dir = std::env::temp_dir().join(format!("hopper-deps-dc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let toml = |id: &str, deps: &str| format!("modLoader=\"javafml\"
[[mods]]
modId=\"{id}\"
version=\"1.0\"
{deps}");
        let dep = |owner: &str, id: &str, mandatory: bool| {
            format!("[[dependencies.{owner}]]
modId=\"{id}\"
mandatory={mandatory}
versionRange=\"*\"
side=\"BOTH\"
")
        };
        // Ordinary Forge mods: the pack reads like a Forge one.
        for n in ["txnilib", "necronomicon", "plain"] {
            jar(&dir.join(format!("{n}.jar")), &[("META-INF/mods.toml", &toml(n, ""))]);
        }
        // Immersive Lanterns: optional on Forge, required in its NeoForge
        // and Fabric files.
        jar(
            &dir.join("immersivelanterns.jar"),
            &[
                ("META-INF/mods.toml", &toml("immersivelanterns", &(dep("immersivelanterns", "txnilib", true) + &dep("immersivelanterns", "accessories", false)))),
                ("META-INF/neoforge.mods.toml", &toml("immersivelanterns", &dep("immersivelanterns", "accessories", true))),
                ("fabric.mod.json", r#"{"id":"immersivelanterns","depends":{"accessories":"*","fabric-api":"*"}}"#),
            ],
        );
        // Sodium Options API: Reese's Sodium Options only in neoforge.mods.toml.
        jar(
            &dir.join("sodiumoptionsapi.jar"),
            &[
                ("META-INF/mods.toml", &toml("sodiumoptionsapi", "")),
                ("META-INF/neoforge.mods.toml", &toml("sodiumoptionsapi", &dep("sodiumoptionsapi", "reeses_sodium_options", true))),
            ],
        );
        // Connector's mod sits in a nested jar; Forgified Fabric API is "fabric_api".
        let inner = jar_bytes(&[("META-INF/mods.toml", toml("connectormod", "").as_bytes())]);
        std::fs::write(dir.join("connector.jar"), jar_bytes(&[("META-INF/jarjar/connector-mod.jar", &inner)])).unwrap();
        jar(&dir.join("fabric-api.jar"), &[("META-INF/mods.toml", &toml("fabric_api", ""))]);
        // A Fabric-only mod Connector loads.
        jar(
            &dir.join("resistancebalancer.jar"),
            &[("fabric.mod.json", r#"{"id":"resistance_balancer","depends":{"fabricloader":">=0.15","java":">=17","fabric-api":"*","necronomicon":">=1.0"}}"#)],
        );
        assert_eq!(missing(&dir), vec![]);
        assert!(dependents(&dir).get("reeses_sodium_options").is_none());

        // A mod Forge does need still shows.
        std::fs::remove_file(dir.join("txnilib.jar")).unwrap();
        let m: Vec<String> = missing(&dir).into_iter().map(|m| m.needs).collect();
        assert_eq!(m, vec!["txnilib"]);
        jar(&dir.join("txnilib.jar"), &[("META-INF/mods.toml", &toml("txnilib", ""))]);

        // Without Connector, nothing provides "fabric-api".
        std::fs::remove_file(dir.join("connector.jar")).unwrap();
        let m: Vec<String> = missing(&dir).into_iter().map(|m| m.needs).collect();
        assert_eq!(m, vec!["fabric-api"]);
        let _ = std::fs::remove_dir_all(&dir);

        // On NeoForge 1.21 (jars with only neoforge.mods.toml) the same dual
        // jar is read by its neoforge.mods.toml.
        let dir = std::env::temp_dir().join(format!("hopper-deps-dn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["a", "b"] {
            jar(&dir.join(format!("{n}.jar")), &[("META-INF/neoforge.mods.toml", &toml(n, ""))]);
        }
        jar(
            &dir.join("sodiumoptionsapi.jar"),
            &[
                ("META-INF/mods.toml", &toml("sodiumoptionsapi", "")),
                ("META-INF/neoforge.mods.toml", &toml("sodiumoptionsapi", &dep("sodiumoptionsapi", "reeses_sodium_options", true))),
            ],
        );
        let m: Vec<String> = missing(&dir).into_iter().map(|m| m.needs).collect();
        assert_eq!(m, vec!["reeses_sodium_options"]);
        let _ = std::fs::remove_dir_all(&dir);
    }


    #[test]
    fn a_version_nobody_published_is_spotted() {
        let files = vec![
            "ftb-xmod-compat-neoforge-21.1.14.jar".to_string(),
            "[NEOFORGE][1.21.1] FTB XMod Compat 21.1.13".to_string(),
        ];
        assert_eq!(versions_in(&files[0]), vec!["21.1.14"]);
        let cc = ["commoncapabilities-1.21.1-neoforge-2.12.1-474.jar".to_string(), "commoncapabilities-1.21.1-neoforge-2.12.1.jar".to_string()];
        assert!(not_out_yet("[2.12.2,)", "2.12.1", &cc[0], &cc, "1.21.1"));
        assert!(!not_out_yet("[2.12.1,)", "2.12.0", &cc[0].replace("2.12.1", "2.12.0"), &cc, "1.21.1"));
        // File names that don't carry the mod's version prove nothing.
        assert!(!not_out_yet("[2.12.2,)", "2.12.1", "capabilities-r7.jar", &cc, "1.21.1"));
        assert_eq!(range_published("[2101.1.14,)", &files), Some(false));
        assert_eq!(range_published("[21.1.14,)", &files), Some(true));
        assert_eq!(range_published("[21.1.15,)", &files), Some(false));
    }

    #[test]
    fn stand_ins_and_loader_quirks_are_not_missing() {
        let dir = std::env::temp_dir().join(format!("hopper-deps-q-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let toml = |id: &str, ver: &str, deps: &str| {
            format!("modLoader=\"javafml\"\n[[mods]]\nmodId=\"{id}\"\nversion=\"{ver}\"\n{deps}")
        };
        let req = |owner: &str, id: &str, range: &str| {
            format!("[[dependencies.{owner}]]\nmodId=\"{id}\"\ntype=\"required\"\nversionRange=\"{range}\"\nside=\"BOTH\"\n")
        };
        // Embeddium answers to "sodium": Iris on it loads (ATM10).
        jar(&dir.join("embeddium.jar"), &[("META-INF/neoforge.mods.toml", &toml("embeddium", "1.0", ""))]);
        jar(&dir.join("iris.jar"), &[("META-INF/neoforge.mods.toml", &toml("iris", "1.0", &req("iris", "sodium", "[0.6,)")))]);
        // A version past a range's upper end still loads.
        jar(&dir.join("base.jar"), &[("META-INF/neoforge.mods.toml", &toml("base", "2.5", ""))]);
        jar(&dir.join("addon.jar"), &[("META-INF/neoforge.mods.toml", &toml("addon", "1.0", &req("addon", "base", "[1.0,2.0)")))]);
        assert_eq!(missing(&dir), vec![]);

        // Connector loads Fabric ids with "-" as "_".
        jar(&dir.join("connector.jar"), &[("META-INF/neoforge.mods.toml", &toml("connector", "1.0", ""))]);
        jar(&dir.join("ffapi.jar"), &[("META-INF/neoforge.mods.toml", &toml("fabric_api", "1.0", ""))]);
        jar(&dir.join("fab.jar"), &[("fabric.mod.json", r#"{"id":"fab","depends":{"fabric-api":"*"}}"#)]);
        assert_eq!(missing(&dir), vec![]);
        let _ = std::fs::remove_dir_all(&dir);

        // A Fabric pack reads a dual jar's fabric.mod.json, not its mods.toml.
        let dir = std::env::temp_dir().join(format!("hopper-deps-f-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["a", "b", "c"] {
            jar(&dir.join(format!("{n}.jar")), &[("fabric.mod.json", &format!(r#"{{"id":"{n}"}}"#))]);
        }
        jar(
            &dir.join("dual.jar"),
            &[
                ("META-INF/mods.toml", &toml("dual", "1.0", &req("dual", "kotlinforforge", "[4,)"))),
                ("fabric.mod.json", r#"{"id":"dual","depends":{"a":"*"}}"#),
            ],
        );
        assert_eq!(missing(&dir), vec![]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_bare_maven_version_is_only_a_recommendation() {
        // Particle Effects 1.6.0 (Cozy Zen 1.4, Forge 47.4.10): its
        // mods.toml as shipped. FML reads "1.20.1-47.4.12" without brackets
        // as a recommended version that any Forge satisfies, and loads it.
        let pe = r#"license = "CC-BY-ND 4.0"
modLoader="javafml"
loaderVersion="[1,)"

[[mods]]
modId = "particle_effects"
version = "1.6.0+1.20.1+forge"
displayName = "Particle Effects"
side="CLIENT"

[[dependencies.particle_effects]]
modId = "forge"
mandatory = true
versionRange = "1.20.1-47.4.12"
ordering = "NONE"
side = "BOTH"

[[dependencies.particle_effects]]
modId = "minecraft"
mandatory = true
versionRange = "1.20.1"
ordering = "NONE"
side = "BOTH"

[[dependencies.particle_effects]]
modId = "oldpotions"
mandatory = false
versionRange = "*"
ordering = "AFTER"
side = "BOTH"

[[dependencies.particle_effects]]
modId = "inventory_particles"
mandatory = false
versionRange = "[2.0.1,)"
ordering = "NONE"
side = "BOTH"
"#;
        let dir = std::env::temp_dir().join(format!("hopper-deps-bare-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        jar(&dir.join("ParticleEffects-1.6.0+1.20.1+forge.jar"), &[("META-INF/mods.toml", pe)]);
        assert_eq!(blockers(&dir, "forge-47.4.10", "1.20.1"), vec![]);
        assert_eq!(missing(&dir), vec![]);
        // A real range is still held to: an optional mod below it stops loading.
        let ip = "modLoader=\"javafml\"\n[[mods]]\nmodId=\"inventory_particles\"\nversion=\"1.9.0\"\n";
        jar(&dir.join("ip.jar"), &[("META-INF/mods.toml", ip)]);
        let b = blockers(&dir, "forge-47.4.10", "1.20.1");
        assert_eq!(b.len(), 1);
        assert!(matches!(&b[0].kind, BlockerKind::WrongVersion { needs, .. } if needs == "inventory_particles"));
        // And a bracketed loader range too.
        let strict = pe.replace("\"1.20.1-47.4.12\"", "\"[47.4.12,)\"");
        std::fs::remove_file(dir.join("ip.jar")).unwrap();
        std::fs::remove_file(dir.join("ParticleEffects-1.6.0+1.20.1+forge.jar")).unwrap();
        jar(&dir.join("pe-strict.jar"), &[("META-INF/mods.toml", &strict)]);
        let b = blockers(&dir, "forge-47.4.10", "1.20.1");
        assert!(matches!(&b[..], [Blocker { kind: BlockerKind::Loader { id, .. }, .. }] if id == "forge"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pack_that_just_loaded_is_trusted() {
        let root = std::env::temp_dir().join(format!("hopper-deps-l-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mods")).unwrap();
        std::fs::write(root.join("mods/a.jar"), "x").unwrap();
        std::fs::create_dir_all(root.join("mods/.connector")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        std::fs::create_dir_all(root.join("logs")).unwrap();
        std::fs::write(root.join("logs/latest.log"), "[Render thread/INFO]: Starting\n").unwrap();
        assert_eq!(loaded_fine(&root), None, "never reached the title screen");
        std::fs::write(root.join("logs/latest.log"), "[Render thread/INFO]: Sound engine started\n").unwrap();
        assert!(loaded_fine(&root).is_some());
        // Connector's cache in the mods folder changes while the game starts.
        std::thread::sleep(std::time::Duration::from_millis(50));
        std::fs::write(root.join("mods/.connector/cache.json"), "x").unwrap();
        assert!(loaded_fine(&root).is_some(), "a cache isn't a mod");
        std::thread::sleep(std::time::Duration::from_millis(50));
        std::fs::write(root.join("mods/b.jar"), "x").unwrap();
        assert_eq!(loaded_fine(&root), None, "a mod changed after that run");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn version_ranges() {
        assert_eq!(accepts("[4.4,)", "4.4.9"), Some(true));
        assert_eq!(accepts("[4.4,)", "4.2.1"), Some(false));
        assert_eq!(accepts("[1.0,2.0)", "2.0"), Some(false));
        assert_eq!(accepts("[1.0,2.0)", "1.9.9"), Some(true));
        assert_eq!(accepts("[21.1.0,)", "21.1.256"), Some(true));
        assert_eq!(accepts(">=0.116.5+1.21.1", "0.115.0+1.21.1"), Some(false));
        assert_eq!(accepts(">=0.116.5+1.21.1", "0.116.7+1.21.1"), Some(true));
        assert_eq!(accepts(">=1.2 <2", "2.1"), Some(false));
        assert_eq!(accepts("~1.2", "1.2.5"), Some(true));
        assert_eq!(accepts("1.21.x", "1.21.1"), Some(true));
        assert_eq!(accepts("*", "anything"), Some(true));
        assert_eq!(accepts("[4.4,)", "1.21.1-4.4.9"), Some(true));
        assert_eq!(accepts("[\">=1.0\", \"<0.5\"]", "1.2"), Some(true));
        // Found on real packs.
        assert_eq!(accepts("[19.2.2-beta,)", "19.2.17"), Some(true));
        assert_eq!(accepts("[1.11.7-, 1.12-)", "1.11.8-1.21.1"), Some(true));
        assert_eq!(accepts("[2.5.10-, 2.6-)", "2.5.10"), Some(true));
        assert_eq!(accepts("[1.0.203-1.21.1-snapshot, )", "1.0.228"), Some(true));
        assert_eq!(accepts("[1.20.1, 1.21)", "1.20.1-450-FORGE"), Some(true));
        assert_eq!(accepts("[1.21.1,)", "1.21.1-1.2.31"), Some(true));
        assert_eq!(accepts("NONE", "2.6.3"), None);
        assert_eq!(accepts("8321864", "6.5.1"), None);
        assert_eq!(accepts("[1.6.0,1.7.0)", "1.7.3+1.21.1"), Some(false));
        assert_eq!(accepts("[1.21.1-2.4.21,1.21.1-2.5.0)", "1.21.1-2.4.21"), Some(true));
        assert_eq!(accepts("[1.21.1-2,1.21.1-3)", "1.21.1-2.2.0"), Some(true));
        assert_eq!(accepts("[1.20.2-1.5,)", "1.20.1-2.7"), Some(true));
        assert_eq!(accepts("1.21.1-1.2.10", "1.3.4"), Some(true));
        assert_eq!(accepts("10.7.19.85", "10.7.19"), None);
        // Minecraft versions named by year: Fabulously Optimized 15.0.0's
        // Polytone, which its Sodium only refuses up to 6.8.6.
        assert_eq!(accepts("<=26.3-6.8.6", "26.3-6.9.1"), Some(false));
        assert_eq!(accepts("<=26.3-6.8.6", "26.3-6.8.5"), Some(true));
        assert_eq!(accepts(">=26.3-1.14.1", "26.3-1.14.1"), Some(true));
        assert_eq!(accepts("<0.9", "26.3-0.9.3"), Some(false));
        assert_eq!(accepts("[26.3,)", "26.3-6.9.1"), Some(true));
    }

    #[test]
    fn sees_what_removing_a_jar_breaks() {
        let t = std::env::temp_dir().join(format!("hopper-depgone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(&t).unwrap();
        jar(
            &t.join("needs.jar"),
            &[("META-INF/neoforge.mods.toml", "[[mods]]
modId=\"needs\"
[[dependencies.needs]]
modId=\"geckolib\"
type=\"required\"
versionRange=\"[4,)\"
side=\"BOTH\"
")],
        );
        jar(&t.join("geckolib.jar"), &[("META-INF/neoforge.mods.toml", "[[mods]]
modId=\"geckolib\"
version=\"4.5\"
")]);
        assert!(missing(&t).is_empty());
        let m = missing_without(&t, &["geckolib.jar".into()]);
        assert_eq!(m.len(), 1);
        assert_eq!((m[0].file_name.as_str(), m[0].needs.as_str()), ("needs.jar", "geckolib"));
        std::fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn warns_about_a_too_old_dependency() {
        let t = std::env::temp_dir().join(format!("hopper-depver-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(&t).unwrap();
        jar(
            &t.join("needs.jar"),
            &[("META-INF/neoforge.mods.toml", "[[mods]]\nmodId=\"needs\"\nversion=\"1.0\"\n[[dependencies.needs]]\nmodId=\"geckolib\"\ntype=\"required\"\nversionRange=\"[4.4,)\"\nside=\"BOTH\"\n")],
        );
        jar(
            &t.join("geckolib.jar"),
            &[("META-INF/neoforge.mods.toml", "[[mods]]\nmodId=\"geckolib\"\nversion=\"4.2.1\"\n")],
        );
        let m = missing(&t);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].needs, "geckolib");
        assert_eq!(m[0].wrong_version, Some(("geckolib.jar".to_string(), "4.2.1".to_string())));
        std::fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn finds_missing_required_mods() {
        let dir = std::env::temp_dir().join(format!("hopper-deps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let toml = |id: &str, deps: &str| {
            format!("[[mods]]\nmodId=\"{id}\"\ndisplayName=\"{id} mod\"\n{deps}")
        };
        let req = |owner: &str, id: &str| {
            format!(
                "[[dependencies.{owner}]]\nmodId=\"{id}\"\ntype=\"required\"\nversionRange=\"[1,)\"\nside=\"BOTH\"\n"
            )
        };
        jar(
            &dir.join("addon.jar"),
            &[(
                "META-INF/neoforge.mods.toml",
                &(toml(
                    "addon",
                    &(req("addon", "base")
                        + &req("addon", "lib")
                        + &req("addon", "neoforge")
                        + &req("addon", "gone")
                        // No `type`: NeoForge still requires it.
                        + "[[dependencies.addon]]\nmodId=\"untyped\"\nversionRange=\"[1,)\"\n"),
                )),
            )],
        );
        jar(
            &dir.join("base.jar"),
            &[("META-INF/neoforge.mods.toml", &toml("base", ""))],
        );
        // "lib" only comes bundled inside another jar.
        let nested = dir.join("lib-inner.jar");
        jar(
            &nested,
            &[("META-INF/neoforge.mods.toml", &toml("lib", ""))],
        );
        let inner = std::fs::read(&nested).unwrap();
        std::fs::remove_file(&nested).unwrap();
        {
            let mut z = zip::ZipWriter::new(std::fs::File::create(dir.join("bundle.jar")).unwrap());
            z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default())
                .unwrap();
            z.write_all(toml("bundle", "").as_bytes()).unwrap();
            z.start_file::<_, ()>("META-INF/jarjar/lib-inner.jar", Default::default())
                .unwrap();
            z.write_all(&inner).unwrap();
            z.finish().unwrap();
        }
        // "gone" exists, but disabled.
        jar(
            &dir.join("gone.jar.disabled"),
            &[("META-INF/neoforge.mods.toml", &toml("gone", ""))],
        );

        let mut m = missing(&dir);
        assert_eq!(m.len(), 2, "{m:?}");
        assert!(m.iter().any(|x| x.needs == "untyped" && x.disabled_provider.is_none()));
        m.retain(|x| x.needs != "untyped");
        assert_eq!(m[0].needs, "gone");
        assert_eq!(m[0].mod_name, "addon mod");
        assert_eq!(m[0].disabled_provider.as_deref(), Some("gone.jar.disabled"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finds_what_the_loader_refuses() {
        let t = std::env::temp_dir().join(format!("hopper-blockers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(&t).unwrap();
        let neo = "META-INF/neoforge.mods.toml";
        let head = "modLoader=\"javafml\"\nloaderVersion=\"[1,)\"\n";
        let dep = |owner: &str, id: &str, kind: &str, range: &str| {
            format!("[[dependencies.{owner}]]\nmodId=\"{id}\"\ntype=\"{kind}\"\nversionRange=\"{range}\"\nside=\"BOTH\"\n")
        };
        let m = |id: &str, v: &str| format!("[[mods]]\nmodId=\"{id}\"\nversion=\"{v}\"\n");
        // Made for a newer NeoForge: no modLoader.
        jar(&t.join("towers.jar"), &[(neo, &m("structory_towers", "1.0.17"))]);
        jar(&t.join("almanac.jar"), &[(neo, &(head.to_string() + &m("almanac", "1") + &dep("almanac", "neoforge", "required", "[21.1.262,)")))]);
        jar(&t.join("act.jar"), &[(neo, &(head.to_string() + &m("ae2craftingtime", "1") + &dep("ae2craftingtime", "data_energistics", "optional", "[3.3.5,)")))]);
        jar(&t.join("de.jar"), &[(neo, &(head.to_string() + &m("data_energistics", "1.0.0")))]);
        jar(&t.join("meu.jar"), &[(neo, &(head.to_string() + &m("mekanism_empowered_unleashed", "1") + &dep("mekanism_empowered_unleashed", "mekanism_unleashed", "INCOMPATIBLE", "[0.0.0,)")))]);
        jar(&t.join("mu.jar"), &[(neo, &(head.to_string() + &m("mekanism_unleashed", "1.21.1-0.3.4")))]);
        // Past a range's top end loads fine.
        jar(&t.join("cucumber.jar"), &[(neo, &(head.to_string() + &m("cucumber", "8") + &dep("cucumber", "minecraft", "required", "[1.21,1.21.1)")))]);

        let b = blockers(&t, "neoforge-21.1.259", "1.21.1");
        let got: Vec<(&str, &str)> = b.iter().map(|b| (b.file_name.as_str(), match b.kind {
            BlockerKind::Loader { .. } => "loader",
            BlockerKind::WrongVersion { .. } => "version",
            BlockerKind::Incompatible { .. } => "incompatible",
            BlockerKind::Invalid(_) => "invalid",
        })).collect();
        assert_eq!(got.len(), 4, "{b:#?}");
        for want in [("towers.jar", "invalid"), ("almanac.jar", "loader"), ("act.jar", "version"), ("meu.jar", "incompatible")] {
            assert!(got.contains(&want), "{want:?} not in {got:?}");
        }
        assert!(blockers(&t, "neoforge-21.1.264", "1.21.1").iter().all(|b| b.file_name != "almanac.jar"));
        std::fs::remove_dir_all(&t).unwrap();
    }

    /// Sable refuses Sable Companion "(1.6.0,)"; Aperture Innovations nests
    /// companion 1.6.0, which loads (seen in game, 2026-10-26). A newer
    /// nested copy is refused.
    #[test]
    fn incompatible_checks_nested_versions() {
        use std::io::Write as _;
        let t = std::env::temp_dir().join(format!("hopper-nested-inc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(&t).unwrap();
        let neo = "META-INF/neoforge.mods.toml";
        let head = "modLoader=\"javafml\"\nloaderVersion=\"[1,)\"\n";
        let m = |id: &str, v: &str| format!("[[mods]]\nmodId=\"{id}\"\nversion=\"{v}\"\n");
        jar(&t.join("sable.jar"), &[(neo, &(head.to_string() + &m("sable", "2.0.6")
            + "[[dependencies.sable]]\nmodId=\"sablecompanion\"\ntype=\"incompatible\"\nversionRange=\"(1.6.0,)\"\nreason=\"Sable is out of date\"\n"))]);
        let bundle = |name: &str, companion: &str| {
            let inner = t.join("inner.tmp");
            jar(&inner, &[(neo, &(head.to_string() + &m("sablecompanion", companion)))]);
            let bytes = std::fs::read(&inner).unwrap();
            std::fs::remove_file(&inner).unwrap();
            let mut z = zip::ZipWriter::new(std::fs::File::create(t.join(name)).unwrap());
            z.start_file::<_, ()>(neo, Default::default()).unwrap();
            z.write_all((head.to_string() + &m("aperture_innovations", "2.1.1")).as_bytes()).unwrap();
            z.start_file::<_, ()>("META-INF/jarjar/companion.jar", Default::default()).unwrap();
            z.write_all(&bytes).unwrap();
            z.finish().unwrap();
        };
        let incompatible = |t: &Path| {
            blockers(t, "neoforge-21.1.259", "1.21.1").into_iter().filter(|b| matches!(b.kind, BlockerKind::Incompatible { .. })).count()
        };
        bundle("aperture-a.jar", "1.6.0");
        assert_eq!(incompatible(&t), 0, "1.6.0 is outside (1.6.0,)");
        std::fs::remove_file(t.join("aperture-a.jar")).unwrap();
        bundle("aperture-b.jar", "1.6.1");
        assert_eq!(incompatible(&t), 1, "1.6.1 is inside (1.6.0,)");
        std::fs::remove_dir_all(&t).unwrap();
    }

    /// Better MC 5: CITResewn's neoforge.mods.toml says "incompatible" with
    /// Connector (whose mod sits in a jar nested in Connector's jar), but the
    /// pack's config/fml.toml drops that with a dependency override, and the
    /// game loads both. Metadata copied from the real jars.
    #[test]
    fn bmc5_citresewn_beside_connector() {
        let fx = |n: &str| match n {
            "citresewn" => include_str!("deps_fixtures/bmc5/citresewn.neoforge.mods.toml"),
            "connector" => include_str!("deps_fixtures/bmc5/connector.neoforge.mods.toml"),
            _ => include_str!("deps_fixtures/bmc5/c2me.neoforge.mods.toml"),
        };
        let neo = "META-INF/neoforge.mods.toml";
        let base = std::env::temp_dir().join(format!("hopper-bmc5-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let mods = base.join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        std::fs::create_dir_all(base.join("config")).unwrap();
        std::fs::create_dir_all(base.join("logs")).unwrap();
        jar(&mods.join("citresewn-neoforge-1.21.1-0.jar"), &[(neo, fx("citresewn"))]);
        let inner = jar_bytes(&[(neo, fx("connector").as_bytes())]);
        std::fs::write(
            mods.join("connector-2.0.0-beta.14+1.21.1-full.jar"),
            jar_bytes(&[("META-INF/jarjar/org.sinytra.connector-mod.jar", &inner)]),
        )
        .unwrap();
        // C2ME only "discourages" dynview: a warning, never a blocker.
        jar(&mods.join("c2me.jar"), &[(neo, fx("c2me"))]);
        let head = "modLoader=\"javafml\"\nloaderVersion=\"[1,)\"\n";
        jar(&mods.join("dynview.jar"), &[(neo, &format!("{head}[[mods]]\nmodId=\"dynview\"\nversion=\"1.0\"\n"))]);
        // Needs a mod that isn't there; an override can drop that too.
        jar(&mods.join("needsfoo.jar"), &[(neo, &format!(
            "{head}[[mods]]\nmodId=\"needsfoo\"\nversion=\"1.0\"\n[[dependencies.needsfoo]]\nmodId=\"foo\"\ntype=\"required\"\nversionRange=\"[1,)\"\n"
        ))]);
        let blocked = || -> Vec<(String, String)> {
            blockers(&mods, "neoforge-21.1.234", "1.21.1")
                .into_iter()
                .filter_map(|b| match b.kind {
                    BlockerKind::Incompatible { with, .. } => Some((b.mod_name, with)),
                    _ => None,
                })
                .collect()
        };
        let fml = base.join("config/fml.toml");
        let log = base.join("logs/latest.log");
        let set_time = |p: &Path, secs: i64| {
            let t = std::time::SystemTime::now();
            let t = if secs < 0 { t - std::time::Duration::from_secs(secs.unsigned_abs()) } else { t + std::time::Duration::from_secs(secs as u64) };
            std::fs::File::options().write(true).open(p).unwrap().set_modified(t).unwrap();
        };

        // No override, no log: the rule stands (by real mod id, nested too).
        assert_eq!(blocked(), vec![("CITResewn".to_string(), "connector".to_string())]);
        assert_eq!(missing(&mods).len(), 1, "needsfoo lacks foo");

        // The pack's own override, as Better MC 5 ships it.
        std::fs::write(&fml, "[dependencyOverrides]\n\tcitresewn = [\"-connector\"]\n\tneedsfoo = [\"-foo\"]\n").unwrap();
        assert!(blocked().is_empty(), "override drops the rule");
        assert!(missing(&mods).is_empty(), "override drops the requirement");
        // One bare string, as TNP Limitless 8 writes it.
        std::fs::write(&fml, "[dependencyOverrides]\ncitresewn = \"-connector\"\n").unwrap();
        assert!(blocked().is_empty());
        // "+" only orders loading: the rule stands.
        std::fs::write(&fml, "[dependencyOverrides]\ncitresewn = [\"+connector\"]\n").unwrap();
        assert_eq!(blocked().len(), 1);
        std::fs::remove_file(&fml).unwrap();

        // The last start loaded both, and neither jar changed since.
        std::fs::write(&log, "[main/INFO]: Reloading ResourceManager: vanilla, mod_resources, mod/citresewn, mod/accessories_compat_layer,tclayer, mod/connector, fabric\n").unwrap();
        for e in std::fs::read_dir(&mods).unwrap().flatten() {
            set_time(&e.path(), -60);
        }
        assert!(blocked().is_empty(), "loaded together last start");
        // CITResewn changed after that start: judge it again.
        set_time(&mods.join("citresewn-neoforge-1.21.1-0.jar"), 60);
        assert_eq!(blocked().len(), 1);
        // A start that never got to resources proves nothing.
        std::fs::write(&log, "[main/INFO]: Mod List:\n\t\tCITResewn 0 (citresewn)\n").unwrap();
        set_time(&mods.join("citresewn-neoforge-1.21.1-0.jar"), -60);
        assert_eq!(blocked().len(), 1);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    #[ignore = "reads the real instances"]
    fn real_blockers() {
        for e in std::fs::read_dir(r"G:\Games\Minecraft\Curse\Instances").unwrap().flatten() {
            let Ok(text) = std::fs::read_to_string(e.path().join("minecraftinstance.json")) else { continue };
            let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
            let game = v["gameVersion"].as_str().unwrap_or_default().to_string();
            let loader = v["baseModLoader"]["name"].as_str().unwrap_or_default().to_string();
            let b = blockers(&e.path().join("mods"), &loader, &game);
            println!("{} ({loader}, {game}): {}", e.file_name().to_string_lossy(), b.len());
            for x in &b {
                println!("  {} [{}] {}", x.mod_name, x.file_name, x.text());
            }
        }
    }

    /// A NeoForge mods.toml for mod `id` with these dependency blocks
    /// (mod id of the dependency, side).
    fn neo_toml(id: &str, deps: &[(&str, &str)]) -> String {
        let mut t = format!("modLoader=\"javafml\"
loaderVersion=\"[1,)\"
[[mods]]
modId=\"{id}\"
version=\"1\"
");
        for (dep, side) in deps {
            t += &format!("[[dependencies.{id}]]
modId=\"{dep}\"
type=\"required\"
versionRange=\"[1,)\"
");
            if !side.is_empty() {
                t += &format!("side=\"{side}\"
");
            }
        }
        t
    }

    fn toml_side(text: &str) -> Option<&'static str> {
        side_from_mods_toml(&toml::from_str::<Toml>(text).unwrap())
    }

    #[test]
    fn mods_toml_side_is_client_only_when_every_loader_dependency_says_so() {
        // Mob Map Icons: minecraft and neoforge, both CLIENT.
        let client = neo_toml("mob_map_icons", &[("neoforge", "CLIENT"), ("minecraft", "CLIENT")]);
        assert_eq!(toml_side(&client), Some("client"));
        // Case of the side doesn't matter.
        assert_eq!(toml_side(&neo_toml("m", &[("minecraft", "client")])), Some("client"));
        // Mixed, BOTH, SERVER or no side (the loader's default is BOTH): not judged.
        assert_eq!(toml_side(&neo_toml("m", &[("neoforge", "CLIENT"), ("minecraft", "BOTH")])), None);
        assert_eq!(toml_side(&neo_toml("m", &[("minecraft", "BOTH")])), None);
        assert_eq!(toml_side(&neo_toml("m", &[("minecraft", "SERVER")])), None);
        assert_eq!(toml_side(&neo_toml("m", &[("neoforge", "CLIENT"), ("minecraft", "")])), None);
        // No dependencies at all.
        assert_eq!(toml_side(&neo_toml("m", &[])), None);
        // A dependency on another mod says nothing about this one.
        assert_eq!(toml_side(&neo_toml("m", &[("jei", "CLIENT")])), None);
        // ...and doesn't spoil a client-only one: only minecraft and the loader count.
        let mut with_other = neo_toml("m", &[("minecraft", "CLIENT")]);
        with_other += "[[dependencies.m]]
modId=\"jei\"
type=\"optional\"
versionRange=\"[1,)\"
side=\"BOTH\"
";
        assert_eq!(toml_side(&with_other), Some("client"));
    }

    #[test]
    fn mods_toml_side_ignores_other_mods_dependency_blocks() {
        // Blocks under another modid (a bundled library) aren't this mod's.
        let mut t = neo_toml("mine", &[("minecraft", "CLIENT")]);
        t += "[[dependencies.other]]
modId=\"minecraft\"
type=\"required\"
versionRange=\"[1,)\"
side=\"BOTH\"
";
        assert_eq!(toml_side(&t), Some("client"));
        // The other way round: this mod has no block of its own.
        let t = neo_toml("other", &[("minecraft", "CLIENT")]).replacen("modId=\"other\"", "modId=\"mine\"", 1);
        assert_eq!(toml_side(&t), None);
        // Forge: mods.toml with `mandatory` and a `forge` dependency.
        let forge = "modLoader=\"javafml\"
[[mods]]
modId=\"f\"
[[dependencies.f]]
modId=\"forge\"
mandatory=true
versionRange=\"[47,)\"
side=\"CLIENT\"
[[dependencies.f]]
modId=\"minecraft\"
mandatory=true
versionRange=\"[1.20.1]\"
side=\"CLIENT\"
";
        assert_eq!(toml_side(forge), Some("client"));
        // No [[mods]] at all.
        assert_eq!(toml_side("[[dependencies.x]]
modId=\"minecraft\"
side=\"CLIENT\"
"), None);
    }

    #[test]
    fn fabric_environment_decides_the_side() {
        let env = |v: &str| side_from_fabric_json(&format!(r#"{{"id":"x","environment":{v}}}"#));
        assert_eq!(env(r#""client""#), Some("client"));
        assert_eq!(env(r#""server""#), Some("server"));
        assert_eq!(env(r#""*""#), None);
        assert_eq!(env(r#""Client ""#), Some("client"));
        assert_eq!(env("1"), None);
        assert_eq!(side_from_fabric_json(r#"{"id":"x"}"#), None);
        assert_eq!(side_from_fabric_json("not json"), None);
    }

    #[test]
    fn jar_side_reads_the_jars_own_files() {
        let dir = std::env::temp_dir().join(format!("hopper-deps-side-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let client = neo_toml("mob_map_icons", &[("neoforge", "CLIENT"), ("minecraft", "CLIENT")]);
        let both = neo_toml("m", &[("minecraft", "BOTH")]);
        let write = |name: &str, files: &[(&str, &str)]| {
            let p = dir.join(name);
            jar(&p, files);
            p
        };
        assert_eq!(jar_side(&write("neo.jar", &[("META-INF/neoforge.mods.toml", &client)])), Some("client"));
        assert_eq!(jar_side(&write("forge.jar", &[("META-INF/mods.toml", &client)])), Some("client"));
        assert_eq!(jar_side(&write("mixed.jar", &[("META-INF/neoforge.mods.toml", &both)])), None);
        assert_eq!(jar_side(&write("fab.jar", &[("fabric.mod.json", r#"{"id":"f","environment":"client"}"#)])), Some("client"));
        assert_eq!(jar_side(&write("srv.jar", &[("fabric.mod.json", r#"{"id":"f","environment":"server"}"#)])), Some("server"));
        assert_eq!(jar_side(&write("star.jar", &[("fabric.mod.json", r#"{"id":"f","environment":"*"}"#)])), None);
        // A jar with both files is read by its mods.toml, as the loader does.
        let multi = write("multi.jar", &[("META-INF/neoforge.mods.toml", &both), ("fabric.mod.json", r#"{"id":"f","environment":"client"}"#)]);
        assert_eq!(jar_side(&multi), None);
        // Not a zip, missing, or no metadata at all.
        std::fs::write(dir.join("junk.jar"), "nope").unwrap();
        assert_eq!(jar_side(&dir.join("junk.jar")), None);
        assert_eq!(jar_side(&dir.join("gone.jar")), None);
        assert_eq!(jar_side(&write("empty.jar", &[("readme.txt", "hi")])), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "reads the real instances"]
    fn real_missing() {
        for e in std::fs::read_dir(r"G:\Games\Minecraft\Curse\Instances")
            .unwrap()
            .flatten()
        {
            let t = std::time::Instant::now();
            let m = missing(&e.path().join("mods"));
            println!(
                "{}: {} in {:?}",
                e.file_name().to_string_lossy(),
                m.len(),
                t.elapsed()
            );
            for x in m.iter().take(40) {
                println!(
                    "  {} ({}) needs {} {} {:?} have {:?}",
                    x.mod_name, x.file_name, x.needs, x.versions, x.disabled_provider, x.wrong_version
                );
            }
        }
    }

    /// Kaleidoscope Cookery 1.6.0 is installed and 1.7.0 is offered. While
    /// Flora asks for Cookery below 1.7 the update breaks it; once Flora
    /// itself is updated to ask for 1.7 or newer, the same update breaks
    /// nothing (it fixes Flora). The desktop caches this answer, so it has
    /// to ask again after every file change.
    #[test]
    fn update_breaks_follows_the_other_mods_current_files() {
        let dir = std::env::temp_dir().join(format!("hopper-deps-brk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let toml = |id: &str, ver: &str, deps: &str| format!("modLoader=\"javafml\"\n[[mods]]\nmodId=\"{id}\"\nversion=\"{ver}\"\n{deps}");
        let req = |owner: &str, id: &str, range: &str| {
            format!("[[dependencies.{owner}]]\nmodId=\"{id}\"\ntype=\"required\"\nversionRange=\"{range}\"\nside=\"BOTH\"\n")
        };
        let cookery = "kaleidoscopecookery-1.6.0.jar";
        jar(&dir.join(cookery), &[("META-INF/neoforge.mods.toml", &toml("kaleidoscope_cookery", "1.6.0", ""))]);
        let flora = |ver: &str, range: &str| {
            jar(
                &dir.join("kaleidoscopeflora.jar"),
                &[("META-INF/neoforge.mods.toml", &toml("kaleidoscope_flora", ver, &req("kaleidoscope_flora", "kaleidoscope_cookery", range)))],
            );
        };
        flora("0.3.5.1", "[1.0,1.7)");
        let b = broken_by(&dir, cookery, "1.6.0", "1.7.0");
        assert_eq!(b.len(), 1, "old Flora can't run with Cookery 1.7.0: {b:?}");

        flora("0.4.0", "[1.7.0,)");
        assert_eq!(broken_by(&dir, cookery, "1.6.0", "1.7.0"), vec![], "new Flora needs Cookery 1.7.0: nothing breaks");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
