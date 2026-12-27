//! What installing a file needs, with versions, before anything is
//! downloaded. CurseForge and Modrinth list which mods a file needs but
//! never the versions it accepts; only the jar's own metadata
//! (`neoforge.mods.toml`, `mods.toml`, `fabric.mod.json`) says. That
//! metadata is read without the whole file: the zip's file list sits at its
//! end, so a few ranged reads fetch the list and the one small entry (tens
//! of KB, up to ~1.4 MB for a huge jar). [`check`] then holds the answer
//! against the versions the instance has, with the checks the Mods tab uses
//! ([`deps::accepts`], [`deps::too_old`]).
//!
//! Accuracy, as in crash blame: a row is **Certain** when the file's own
//! metadata and the installed jar's say it, and [`Status::Unknown`] ("version
//! not checked") when the file can't be read ahead or its range isn't one
//! Hopper understands. Nothing is claimed beyond that, and a failed lookup
//! (offline) gives no rows at all: the install card then looks as it always
//! did.

use crate::cf;
use crate::deps::{self, FileNeeds, JarNeeds};
use crate::install::{self, Plan};
use crate::instances::Instance;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// What one needed (or refused) mod comes to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// The version it has (or will get) is one the file accepts.
    Fine,
    /// Too old: installing updates it to this version.
    Update { to: String },
    /// A mod the install adds, whose usual pick (the newest release) is too
    /// old: this newer beta or alpha goes in instead.
    Pre { to: String },
    /// No version for this instance is new enough (or old enough): the
    /// newest there is, empty when it has no file for this Minecraft.
    NoFit { newest: String },
    /// An installed mod and the file won't load together. `update`: a newer
    /// file of that mod would fix it.
    Conflict { update: bool },
    /// Not checked: the file can't be read ahead, or the range isn't
    /// understood.
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A mod the file needs.
    Needs,
    /// An installed mod the file won't load beside, or one that won't take
    /// this file's version.
    Conflict,
}

/// A chip's colour, as the install card's other chips.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Ok,
    Up,
    Bad,
    Unknown,
}

impl Tone {
    pub fn name(self) -> &'static str {
        match self {
            Tone::Ok => "ok",
            Tone::Up => "up",
            Tone::Bad => "bad",
            Tone::Unknown => "unk",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Need {
    pub kind: Kind,
    /// The project's id, name and icon: a row names the mod with its icon
    /// and opens its page.
    pub id: u64,
    pub name: String,
    pub icon: String,
    /// Which mod asks, when it is not the one being installed.
    pub by: String,
    /// The versions the file accepts ([`deps::range_words`] says it in
    /// words); empty when any does.
    pub range: String,
    /// The version the instance has now; empty when it hasn't the mod, or
    /// its jar doesn't say.
    pub have: String,
    pub status: Status,
    /// Already in the instance.
    pub installed: bool,
    /// What an [`Status::Update`] or [`Status::Pre`] installs: the mod and
    /// its file.
    pub update: Option<Box<(cf::Mod, cf::File)>>,
}

/// "1.4.0-neoforge+mc1.21.1" → "1.4.0": the loader and game tags a file name
/// adds are noise next to a version number. Pre-release tags ("1.4.0-beta.1")
/// and anything not starting with a plain number stay as they are.
pub fn shown(v: &str) -> String {
    let end = v.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(v.len());
    let head = v[..end].trim_end_matches('.');
    if !head.starts_with(|c: char| c.is_ascii_digit()) {
        return v.to_string();
    }
    let tag = v[end..].strip_prefix('-').unwrap_or(&v[end..]);
    let word = tag.split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("").to_ascii_lowercase();
    let pre = matches!(word.as_str(), "alpha" | "beta" | "rc" | "pre" | "snapshot" | "dev");
    // "1.21.1-6.0.9": the number after the dash is the mod's own version.
    let numbered = v[end..].starts_with('-') && tag.starts_with(|c: char| c.is_ascii_digit());
    if pre || numbered || (!v[end..].starts_with('+') && !v[end..].starts_with('-') && end < v.len()) {
        return v.to_string();
    }
    head.to_string()
}

impl Need {
    /// The grey line under the mod's name.
    pub fn detail(&self, game: &str) -> String {
        let have = if self.have.is_empty() { String::new() } else { format!(" · you have {}", shown(&self.have)) };
        match self.kind {
            Kind::Conflict if self.range.is_empty() => String::new(),
            Kind::Conflict if self.installed && self.by.is_empty() => {
                // The mod being installed refuses these versions of it.
                format!("versions {} won't load with this mod{have}", deps::range_words(&self.range))
            }
            Kind::Conflict => format!("needs this mod {}{have}", deps::range_words(&self.range)),
            Kind::Needs => {
                let base = if self.range.is_empty() { "any version".to_string() } else { format!("needs {}", deps::range_words(&self.range)) };
                match &self.status {
                    Status::Unknown => format!("version not checked{have}"),
                    Status::NoFit { newest } if newest.is_empty() => format!("{base} · no file for {game}"),
                    Status::NoFit { newest } if *newest == self.have => format!("{base}{have}"),
                    Status::NoFit { newest } => format!("{base} · newest for {game} is {}", shown(newest)),
                    Status::Pre { .. } => format!("{base} · the release is too old"),
                    _ => format!("{base}{have}"),
                }
            }
        }
    }

    /// The chip that replaces the row's usual one ("Already installed", the
    /// size), when the check has something to say.
    pub fn chip(&self) -> Option<(String, Tone)> {
        match &self.status {
            Status::Fine | Status::Unknown => None,
            Status::Update { to } => Some((format!("updates to {}{}", shown(to), self.test_word().map(|w| format!(" {w}")).unwrap_or_default()), Tone::Up)),
            Status::Pre { to } => Some((format!("{} {}", self.test_word().unwrap_or("newer"), shown(to)), Tone::Up)),
            Status::NoFit { .. } => Some(("no version fits".into(), Tone::Bad)),
            Status::Conflict { update: true } => Some(("update it first".into(), Tone::Bad)),
            Status::Conflict { update: false } => Some(("won't load together".into(), Tone::Bad)),
        }
    }

    /// "beta" or "alpha", when the file this row installs is one.
    pub fn test_word(&self) -> Option<&'static str> {
        match self.update.as_ref()?.1.release_type {
            2 => Some("beta"),
            3 => Some("alpha"),
            _ => None,
        }
    }

    /// Something the player has to fix, or the game won't start.
    pub fn blocks(&self) -> bool {
        matches!(self.status, Status::NoFit { .. } | Status::Conflict { .. })
    }

    fn rank(&self) -> u8 {
        match self.status {
            Status::Conflict { .. } => 4,
            Status::NoFit { .. } => 3,
            Status::Update { .. } | Status::Pre { .. } => 2,
            Status::Unknown => 1,
            Status::Fine => 0,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Check {
    pub needs: Vec<Need>,
}

impl Check {
    /// The row for a needed project, by id.
    pub fn of(&self, id: u64) -> Option<&Need> {
        self.needs.iter().find(|n| n.id == id && n.kind == Kind::Needs)
    }

    /// Installed mods the install updates.
    pub fn updates(&self) -> impl Iterator<Item = &Need> {
        self.needs.iter().filter(|n| matches!(n.status, Status::Update { .. }) && n.update.is_some())
    }

    /// What the game would refuse as it is.
    pub fn problems(&self) -> impl Iterator<Item = &Need> {
        self.needs.iter().filter(|n| n.blocks())
    }

    /// Needed mods whose version couldn't be checked (the file can't be read
    /// ahead, or its range isn't understood).
    pub fn unchecked(&self) -> usize {
        self.needs.iter().filter(|n| n.kind == Kind::Needs && n.status == Status::Unknown).count()
    }

    /// Bytes the updates download.
    pub fn update_bytes(&self) -> u64 {
        self.updates().filter_map(|n| n.update.as_ref()).map(|u| u.1.file_length).sum()
    }
}

/// The install card's line when nothing else downloads or updates and
/// nothing is wrong, and whether it may show as good (green). Green says
/// "Nothing else needed" only when the check ran and every needed mod's
/// version was read. `unchecked` is None while there is no check result
/// (still loading, failed, not run) and Some(n) with n needed mods unread
/// once it ran; both say what is known, in a neutral tone.
pub fn calm_line(size: &str, unchecked: Option<usize>) -> (String, bool) {
    match unchecked {
        Some(0) => (format!("Nothing else needed · {size}"), true),
        _ => (format!("Nothing else to download · versions not checked · {size}"), false),
    }
}

/// How a range sits against the version an instance has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    Fine,
    TooOld,
    /// Past the range's upper end: only Fabric and Quilt refuse that.
    TooNew,
    Unknown,
}

/// Whether version `have` fits `range`. NeoForge and Forge load a mod past a
/// range's upper end (only the lower bound blocks, [`deps::too_old`]); Fabric
/// and Quilt refuse both ends (`strict`).
pub fn fit(range: &str, have: &str, strict: bool) -> Fit {
    if matches!(range.trim(), "" | "*" | "[0,)" | ">=0") {
        return Fit::Fine;
    }
    if have.trim().is_empty() {
        return Fit::Unknown;
    }
    match deps::accepts(range, have) {
        None => Fit::Unknown,
        Some(true) => Fit::Fine,
        Some(false) if deps::too_old(range, have) => Fit::TooOld,
        Some(false) if strict => Fit::TooNew,
        Some(false) => Fit::Fine,
    }
}

/// The lookups [`check_with`] makes on the network, so tests can answer them.
pub trait Lookup: Sync {
    /// What a file's metadata says: `Ok(None)` when it can't be read ahead
    /// (no download link), an error when the request failed.
    fn needs(&self, f: &cf::File) -> anyhow::Result<Option<Arc<JarNeeds>>>;
    /// The newest file of a project for the instance.
    fn newest(&self, project: u64, inst: &Instance) -> anyhow::Result<Option<cf::File>>;
    fn project(&self, id: u64) -> anyhow::Result<cf::Mod>;
    /// The instance's files listed before (newer than) file `than`, newest
    /// first.
    fn newer(&self, _project: u64, _inst: &Instance, _than: u64) -> anyhow::Result<Vec<cf::File>> {
        Ok(Vec::new())
    }
}

struct Net;

impl Lookup for Net {
    fn needs(&self, f: &cf::File) -> anyhow::Result<Option<Arc<JarNeeds>>> {
        file_needs(f)
    }
    fn newest(&self, project: u64, inst: &Instance) -> anyhow::Result<Option<cf::File>> {
        install::best_file(project, Some(cf::CLASS_MODS), inst)
    }
    fn project(&self, id: u64) -> anyhow::Result<cf::Mod> {
        crate::source::get_mod(id)
    }
    fn newer(&self, project: u64, inst: &Instance, than: u64) -> anyhow::Result<Vec<cf::File>> {
        let files = crate::source::files(project, &inst.game_version, install::loader_of(inst))?;
        Ok(files.into_iter().take_while(|f| f.id != than).filter(|f| !f.mixed_era(&inst.game_version)).collect())
    }
}

/// Holds what installing `file` of `m` into `inst` needs against what the
/// instance has. `plan` is [`install::plan`]'s answer for it. Reads the
/// network (a few small ranged reads per file): run it off the UI thread,
/// after the plan shows, and never make Install wait for it. An error means
/// the lookup failed (offline): show nothing extra.
pub fn check(inst: &Instance, m: &cf::Mod, file: &cf::File, plan: &Plan) -> anyhow::Result<Check> {
    let c = check_with(&Net, inst, m, file, plan);
    save_cache();
    c
}

/// [`check`] over `net`.
pub fn check_with(net: &dyn Lookup, inst: &Instance, m: &cf::Mod, file: &cf::File, plan: &Plan) -> anyhow::Result<Check> {
    let loader = install::loader_of(inst);
    let strict = matches!(loader, crate::cf::Loader::Fabric | crate::cf::Loader::Quilt);
    let mods_first = matches!(loader, crate::cf::Loader::Forge)
        || (matches!(loader, crate::cf::Loader::NeoForge)
            && crate::scan::compare_versions(&inst.game_version, "1.20.5") == std::cmp::Ordering::Less);

    // Each file the install adds (the mod first), read at once.
    let steps: Vec<(&cf::Mod, &cf::File)> = if plan.steps.is_empty() {
        vec![(m, file)]
    } else {
        plan.steps.iter().map(|(a, b)| (a, b)).collect()
    };
    let read: Vec<anyhow::Result<Option<Arc<JarNeeds>>>> = std::thread::scope(|s| {
        let hs: Vec<_> = steps.iter().map(|(_, f)| s.spawn(|| net.needs(f))).collect();
        hs.into_iter().map(|h| h.join().unwrap_or_else(|_| Err(anyhow::anyhow!("lookup stopped")))).collect()
    });
    // The file itself failing is the lookup failing; a dependency's own
    // file only leaves its row unchecked.
    let mut it = read.into_iter();
    let main = it.next().expect("the mod itself")?;
    let mut metas: Vec<Option<FileNeeds>> = vec![main.as_deref().and_then(|j| j.pick(strict, mods_first).cloned())];
    metas.extend(it.map(|r| r.ok().flatten().and_then(|j| j.pick(strict, mods_first).cloned())));

    // The installed mods the file may need: ids and version from the jar.
    struct Have<'a> {
        addon: &'a crate::instances::Addon,
        ids: Vec<String>,
        version: String,
    }
    let installed = |id: u64| -> Option<Have> {
        let a = inst.addons.iter().find(|a| a.project_id == id)?;
        let path = inst.addon_path(a);
        let (mut ids, _) = deps::own_ids(&path);
        ids.extend(deps::provides(&path));
        Some(Have { addon: a, ids, version: deps::own_version(&path) })
    };

    let mut rows: Vec<Need> = Vec::new();
    let mut push = |n: Need| match rows.iter_mut().find(|r| r.id == n.id && r.kind == n.kind) {
        Some(old) if old.rank() < n.rank() => *old = n,
        Some(_) => {}
        None => rows.push(n),
    };

    // Which projects are candidates for the file's requirements.
    let extras: Vec<usize> = (0..steps.len()).collect();
    for (i, (asker, _)) in steps.iter().enumerate() {
        let by = if i == 0 { String::new() } else { asker.name.clone() };
        let Some(me) = &metas[i] else {
            // Can't read this one ahead: the mods it needs stay unchecked.
            let wanted: Vec<(u64, String, String, bool)> = if i == 0 {
                plan.kept.iter().map(|k| (k.id, k.name.clone(), k.icon.clone(), true)).collect()
            } else {
                Vec::new()
            };
            let more = if i == 0 {
                plan.extra().iter().map(|(d, _)| (d.id, d.name.clone(), d.icon().unwrap_or_default().to_string(), false)).collect()
            } else {
                Vec::new()
            };
            for (id, name, icon, inst_) in wanted.into_iter().chain(more) {
                let have = installed(id).map(|h| h.version).unwrap_or_default();
                push(Need { kind: Kind::Needs, id, name, icon, by: by.clone(), range: String::new(), have, status: Status::Unknown, installed: inst_, update: None });
            }
            continue;
        };
        for (dep, range) in &me.requires {
            if matches!(dep.as_str(), "minecraft" | "neoforge" | "forge" | "fml" | "javafml" | "java" | "fabricloader" | "fabric" | "quilt_loader" | "lowcodefml" | "mixinextras") {
                continue;
            }
            let limit = if matches!(range.trim(), "*" | "[0,)" | ">=0") { String::new() } else { range.clone() };
            // Installed already?
            if let Some(k) = plan.kept.iter().find(|k| installed(k.id).is_some_and(|h| h.ids.iter().any(|x| x == dep))) {
                let h = installed(k.id).expect("found above");
                let (status, to) = match fit(&limit, &h.version, strict) {
                    Fit::Fine => (Status::Fine, None),
                    Fit::Unknown => (Status::Unknown, None),
                    Fit::TooNew => (Status::NoFit { newest: h.version.clone() }, None),
                    Fit::TooOld => update_for(net, inst, &h.addon, &limit, strict, mods_first, k.id),
                };
                push(Need {
                    kind: Kind::Needs,
                    id: k.id,
                    name: k.name.clone(),
                    icon: k.icon.clone(),
                    by: by.clone(),
                    range: limit,
                    have: h.version,
                    status,
                    installed: true,
                    update: to,
                });
                continue;
            }
            // Or one of the files this install adds.
            if let Some(j) = extras.iter().copied().find(|j| *j != i && metas[*j].as_ref().is_some_and(|d| d.own.iter().any(|x| x == dep))) {
                let d = metas[j].as_ref().expect("found above");
                let (dm, _) = steps[j];
                let mut instead = None;
                let status = match fit(&limit, &d.version, strict) {
                    Fit::Fine => Status::Fine,
                    Fit::Unknown => Status::Unknown,
                    Fit::TooOld => match newer_fit(net, inst, dm.id, steps[j].1.id, &limit, strict, mods_first) {
                        Some((f, to)) => {
                            instead = Some(Box::new((dm.clone(), f)));
                            Status::Pre { to }
                        }
                        None => Status::NoFit { newest: d.version.clone() },
                    },
                    Fit::TooNew => Status::NoFit { newest: d.version.clone() },
                };
                push(Need {
                    kind: Kind::Needs,
                    id: dm.id,
                    name: dm.name.clone(),
                    icon: dm.icon().unwrap_or_default().to_string(),
                    by: by.clone(),
                    range: limit,
                    have: String::new(),
                    status,
                    installed: false,
                    update: instead,
                });
            }
        }
    }

    // Installed mods the file won't load beside, and installed mods that
    // won't take this file's version: only for the mod being installed.
    if let Some(me) = &metas[0] {
        for (id, range, _reason) in &me.incompatible {
            for a in inst.addons.iter().filter(|a| a.enabled && a.class_id == cf::CLASS_MODS) {
                let path = inst.addon_path(a);
                let mut ids = deps::own_ids(&path).0;
                ids.extend(deps::provides(&path));
                if !ids.iter().any(|x| x == id) {
                    continue;
                }
                let have = deps::own_version(&path);
                if deps::accepts(range, &have) != Some(true) {
                    continue;
                }
                let update = newer_outside(net, inst, a, range, strict, mods_first);
                push(Need {
                    kind: Kind::Conflict,
                    id: a.project_id,
                    name: a.name.clone(),
                    icon: a.icon.clone(),
                    by: String::new(),
                    range: range.clone(),
                    have,
                    status: Status::Conflict { update },
                    installed: true,
                    update: None,
                });
            }
        }
        if !me.version.is_empty() {
            let own_file = inst.addons.iter().find(|a| a.project_id == m.id).map(|a| a.file_name.clone()).unwrap_or_default();
            for (file_name, _, range) in deps::requiring(&inst.mods_dir(), &me.own, &own_file) {
                if fit(&range, &me.version, strict) != Fit::TooOld && fit(&range, &me.version, strict) != Fit::TooNew {
                    continue;
                }
                let Some(a) = inst.addon_by_file(&file_name) else { continue };
                push(Need {
                    kind: Kind::Conflict,
                    id: a.project_id,
                    name: a.name.clone(),
                    icon: a.icon.clone(),
                    // Marks the reverse case for [`Need::detail`].
                    by: a.name.clone(),
                    range,
                    have: me.version.clone(),
                    status: Status::Conflict { update: false },
                    installed: true,
                    update: None,
                });
            }
        }
    }
    Ok(Check { needs: rows })
}

/// An installed mod is too old for the range: the newest file of it for the
/// instance, and whether that one fits.
fn update_for(
    net: &dyn Lookup,
    inst: &Instance,
    a: &crate::instances::Addon,
    range: &str,
    strict: bool,
    mods_first: bool,
    id: u64,
) -> (Status, Option<Box<(cf::Mod, cf::File)>>) {
    let have = deps::own_version(&inst.addon_path(a));
    let Ok(newest) = net.newest(id, inst) else { return (Status::Unknown, None) };
    let Some(mut f) = newest else { return (Status::NoFit { newest: String::new() }, None) };
    let v = if f.id == a.file_id {
        have
    } else {
        let Ok(Some(j)) = net.needs(&f) else { return (Status::Unknown, None) };
        let Some(v) = j.pick(strict, mods_first).map(|d| d.version.clone()).filter(|v| !v.is_empty()) else {
            return (Status::Unknown, None);
        };
        v
    };
    let mut to = v.clone();
    match fit(range, &v, strict) {
        Fit::Fine if f.id != a.file_id => {}
        Fit::Unknown => return (Status::Unknown, None),
        // The release is too old: a newer beta or alpha may do.
        Fit::TooOld => match newer_fit(net, inst, id, f.id, range, strict, mods_first) {
            Some((newer, version)) => (f, to) = (newer, version),
            None => return (Status::NoFit { newest: v }, None),
        },
        _ => return (Status::NoFit { newest: v }, None),
    }
    if a.locked {
        return (Status::NoFit { newest: to }, None);
    }
    match net.project(id) {
        Ok(dm) => (Status::Update { to }, Some(Box::new((dm, f)))),
        Err(_) => (Status::Unknown, None),
    }
}

/// A file newer than the usual pick `than` whose version fits `range`: the
/// newest beta or release first, else the newest of all. At most two reads.
fn newer_fit(
    net: &dyn Lookup,
    inst: &Instance,
    project: u64,
    than: u64,
    range: &str,
    strict: bool,
    mods_first: bool,
) -> Option<(cf::File, String)> {
    let files = net.newer(project, inst, than).ok()?;
    let mut tries: Vec<&cf::File> = files.iter().find(|f| f.release_type <= 2).into_iter().chain(files.first()).collect();
    tries.dedup_by_key(|f| f.id);
    tries.into_iter().find_map(|f| {
        let v = net.needs(f).ok()??.pick(strict, mods_first)?.version.clone();
        (!v.is_empty() && fit(range, &v, strict) == Fit::Fine).then(|| (f.clone(), v))
    })
}

/// Whether a newer file of installed mod `a` has a version outside `range`
/// (the one the new file refuses).
fn newer_outside(net: &dyn Lookup, inst: &Instance, a: &crate::instances::Addon, range: &str, strict: bool, mods_first: bool) -> bool {
    let Ok(Some(f)) = net.newest(a.project_id, inst) else { return false };
    if f.id == a.file_id {
        return false;
    }
    let Ok(Some(j)) = net.needs(&f) else { return false };
    j.pick(strict, mods_first).is_some_and(|d| !d.version.is_empty() && deps::accepts(range, &d.version) == Some(false))
}

// --- Reading a file's metadata from the network -------------------------

/// How long one file's reads may take in all. A slow server gives up here
/// and the row stays unchecked; it never holds the card.
const BUDGET: Duration = Duration::from_secs(25);

/// The end of the file read first: the zip's end record, and the whole file
/// list of a small jar. A bigger list is fetched in one more request.
const TAIL: u64 = 64 * 1024;

/// Reads the metadata of a zip of `size` bytes over `fetch(start,
/// end_inclusive)`: the file list, then each of the (up to four) small
/// entries. A zip with no loader metadata gives an empty [`JarNeeds`].
pub fn read_remote(size: u64, fetch: impl Fn(u64, u64) -> anyhow::Result<Vec<u8>>) -> anyhow::Result<JarNeeds> {
    use crate::serverpack::{entries_with, read_entry_with};
    let entries = entries_with(size, TAIL, &fetch)?;
    let find = |name: &str| entries.iter().find(|e| e.name.eq_ignore_ascii_case(name));
    let text = |name: &str| -> anyhow::Result<Option<String>> {
        match find(name) {
            Some(e) => Ok(Some(String::from_utf8_lossy(&read_entry_with(e, &fetch)?).into_owned())),
            None => Ok(None),
        }
    };
    let neo = text("META-INF/neoforge.mods.toml")?;
    let forge = text("META-INF/mods.toml")?;
    let fabric = text("fabric.mod.json")?;
    // ${file.jarVersion} is the manifest's, as the loader reads it.
    let manifest = if [&neo, &forge].into_iter().flatten().any(|t| t.contains("${file.jarVersion}")) {
        text("META-INF/MANIFEST.MF")?
    } else {
        None
    };
    Ok(JarNeeds::read(neo.as_deref(), forge.as_deref(), fabric.as_deref(), manifest.as_deref()))
}

/// What file `f` says it needs, kept by file id (a file's metadata never
/// changes). `Ok(None)` when it can't be read ahead.
fn file_needs(f: &cf::File) -> anyhow::Result<Option<Arc<JarNeeds>>> {
    let key = format!("{}:{}", f.mod_id, f.id);
    if let Some(hit) = cache(|c| c.get(&key)) {
        return Ok(Some(hit));
    }
    if f.file_length == 0 {
        return Ok(None);
    }
    let Ok(url) = cf::download_url(f) else { return Ok(None) };
    let start = Instant::now();
    let jar = read_remote(f.file_length, |a, b| {
        if start.elapsed() > BUDGET {
            anyhow::bail!("reading {} took too long", f.file_name);
        }
        cf::fetch_range(&url, a, b)
    })?;
    let jar = Arc::new(jar);
    cache(|c| c.put(key, jar.clone()));
    Ok(Some(jar))
}

// --- The answer cache -----------------------------------------------------

/// How many files' answers are kept on disk: the newest ones.
const CACHE_CAP: usize = 3000;
/// Bump when the reading of a file's metadata gives other answers.
const CACHE_FORMAT: u32 = 1;

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Stored {
    format: u32,
    /// Oldest first.
    entries: Vec<(String, JarNeeds)>,
}

/// The kept answers, by file id.
pub struct Cache {
    path: Option<std::path::PathBuf>,
    map: HashMap<String, Arc<JarNeeds>>,
    order: Vec<String>,
    dirty: bool,
}

impl Cache {
    pub fn load(path: Option<std::path::PathBuf>) -> Cache {
        let stored: Stored = path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .filter(|s: &Stored| s.format == CACHE_FORMAT)
            .unwrap_or_default();
        let mut c = Cache { path, map: HashMap::new(), order: Vec::new(), dirty: false };
        for (k, v) in stored.entries {
            c.map.insert(k.clone(), Arc::new(v));
            c.order.push(k);
        }
        c
    }

    pub fn get(&self, key: &str) -> Option<Arc<JarNeeds>> {
        self.map.get(key).cloned()
    }

    pub fn put(&mut self, key: String, v: Arc<JarNeeds>) {
        if self.map.insert(key.clone(), v).is_none() {
            self.order.push(key);
        }
        while self.order.len() > CACHE_CAP {
            let old = self.order.remove(0);
            self.map.remove(&old);
        }
        self.dirty = true;
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn save(&mut self) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        let Some(path) = &self.path else { return };
        let stored = Stored {
            format: CACHE_FORMAT,
            entries: self.order.iter().filter_map(|k| self.map.get(k).map(|v| (k.clone(), (**v).clone()))).collect(),
        };
        if let Ok(b) = serde_json::to_vec(&stored) {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(path, b);
        }
    }
}

static CACHE: LazyLock<Mutex<Cache>> =
    LazyLock::new(|| Mutex::new(Cache::load(crate::paths::dirs().map(|d| d.cache_dir().join("dep-needs.json")))));

fn cache<R>(f: impl FnOnce(&mut Cache) -> R) -> R {
    f(&mut CACHE.lock().unwrap_or_else(|e| e.into_inner()))
}

fn save_cache() {
    cache(|c| c.save());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    const NEO: &str = r#"
modLoader = "javafml"
[[mods]]
modId = "flora"
version = "1.7.2"
displayName = "Flora"
[[dependencies.flora]]
modId = "cookery"
type = "required"
versionRange = "[1.7.0,)"
[[dependencies.flora]]
modId = "neoforge"
type = "required"
versionRange = "[21.1.1,)"
[[dependencies.flora]]
modId = "iris"
type = "incompatible"
versionRange = "(,1.8.13)"
reason = "old Iris crashes"
"#;

    const FORGE: &str = r#"
modLoader = "javafml"
[[mods]]
modId = "flora"
version = "${file.jarVersion}"
[[dependencies.flora]]
modId = "cookery"
mandatory = true
versionRange = "[1.6.0,)"
"#;

    const FABRIC: &str = r#"{"id":"flora","version":"1.7.2","depends":{"cookery":">=1.7.0","minecraft":"~1.21"},"breaks":{"iris":"<1.8.13"}}"#;

    /// A zip with the entries given (deflated, as jars are).
    fn zip_of(files: &[(&str, &str)]) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        let mut z = zip::ZipWriter::new(&mut out);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (n, t) in files {
            // Padding stays as big as it is, like a jar's compressed classes.
            let opts = if n.ends_with(".bin") { opts.compression_method(zip::CompressionMethod::Stored) } else { opts };
            z.start_file(*n, opts).unwrap();
            z.write_all(t.as_bytes()).unwrap();
        }
        z.finish().unwrap();
        out.into_inner()
    }

    /// A server that answers `bytes=a-b` from memory, counting requests.
    fn ranged(bytes: Vec<u8>) -> (impl Fn(u64, u64) -> anyhow::Result<Vec<u8>>, Arc<Mutex<Vec<(u64, u64)>>>) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let l = log.clone();
        (
            move |a: u64, b: u64| {
                l.lock().unwrap().push((a, b));
                let end = (b as usize + 1).min(bytes.len());
                bytes.get(a as usize..end).map(<[u8]>::to_vec).ok_or_else(|| anyhow::anyhow!("range past the end"))
            },
            log,
        )
    }

    #[test]
    fn reads_each_metadata_format() {
        let j = JarNeeds::read(Some(NEO), Some(FORGE), Some(FABRIC), Some("Implementation-Version: 1.6.9\n"));
        let neo = j.neoforge.as_ref().unwrap();
        assert_eq!(neo.own, ["flora"]);
        assert_eq!(neo.version, "1.7.2");
        assert!(neo.requires.contains(&("cookery".into(), "[1.7.0,)".into())));
        assert_eq!(neo.incompatible[0].0, "iris");
        assert_eq!(neo.incompatible[0].1, "(,1.8.13)");
        // ${file.jarVersion} is the manifest's.
        let forge = j.forge.as_ref().unwrap();
        assert_eq!(forge.version, "1.6.9");
        assert!(forge.requires.contains(&("cookery".into(), "[1.6.0,)".into())));
        let fab = j.fabric.as_ref().unwrap();
        assert!(fab.requires.contains(&("cookery".into(), ">=1.7.0".into())));
        assert_eq!(fab.incompatible[0], ("iris".into(), "<1.8.13".into(), String::new()));
        // The instance's loader picks.
        assert_eq!(j.pick(false, false).unwrap().version, "1.7.2");
        assert_eq!(j.pick(false, true).unwrap().version, "1.6.9");
        assert_eq!(j.pick(true, false).unwrap().own, ["flora"]);
        assert!(JarNeeds::read(None, Some(FORGE), None, None).pick(true, false).is_none());
    }

    #[test]
    fn unreadable_metadata_is_nothing_not_a_guess() {
        let j = JarNeeds::read(Some("this is = = not toml ["), None, Some("{nope"), None);
        assert!(j.pick(false, false).is_none() && j.pick(true, false).is_none());
        // A manifest that doesn't give the version leaves it empty.
        let j = JarNeeds::read(None, Some(FORGE), None, None);
        assert_eq!(j.forge.unwrap().version, "");
    }

    #[test]
    fn remote_zip_reads_only_the_list_and_the_small_entries() {
        // A big jar: the entries we want are tiny, the rest is padding.
        let big = "x".repeat(2 << 20);
        let jar = zip_of(&[("big.bin", &big), ("META-INF/neoforge.mods.toml", NEO), ("fabric.mod.json", FABRIC), ("a/b.class", "c")]);
        let size = jar.len() as u64;
        let (fetch, log) = ranged(jar);
        let j = read_remote(size, fetch).unwrap();
        assert_eq!(j.neoforge.unwrap().requires[0].0, "cookery");
        assert!(j.fabric.is_some() && j.forge.is_none());
        let got: u64 = log.lock().unwrap().iter().map(|(a, b)| b - a + 1).sum();
        // The padding compresses well but the point stands: far below the file.
        assert!(got * 10 < size, "read {got} of {size}");
        assert!(log.lock().unwrap().len() <= 8);
    }

    #[test]
    fn a_long_file_list_is_fetched_on_its_own() {
        // Thousands of classes: the list is bigger than the tail read first.
        let names: Vec<String> = (0..4000).map(|i| format!("com/example/some/long/package/name/Class{i:05}.class")).collect();
        let mut files: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "c")).collect();
        files.push(("META-INF/neoforge.mods.toml", NEO));
        let jar = zip_of(&files);
        let size = jar.len() as u64;
        let (fetch, log) = ranged(jar);
        let j = read_remote(size, fetch).unwrap();
        assert_eq!(j.neoforge.unwrap().version, "1.7.2");
        let reads = log.lock().unwrap().clone();
        // End, list, local header, entry.
        assert_eq!(reads.len(), 4, "{reads:?}");
        assert!(reads[0].1 - reads[0].0 < 70 * 1024);
    }

    #[test]
    fn remote_zip_without_metadata_or_with_a_dead_server() {
        let jar = zip_of(&[("a.class", "x")]);
        let size = jar.len() as u64;
        let (fetch, _) = ranged(jar);
        let j = read_remote(size, fetch).unwrap();
        assert!(j.pick(false, false).is_none());
        // Failing requests are an error, which the card shows as nothing.
        assert!(read_remote(500, |_, _| anyhow::bail!("offline")).is_err());
        // Not a zip at all.
        assert!(read_remote(100, |a, b| Ok(vec![7; (b - a + 1) as usize])).is_err());
    }

    #[test]
    fn fit_is_certain_or_unknown() {
        assert_eq!(fit("[1.7.0,)", "1.6.0", false), Fit::TooOld);
        assert_eq!(fit("[1.7.0,)", "1.7.2", false), Fit::Fine);
        assert_eq!(fit(">=1.7.0", "1.6.0", true), Fit::TooOld);
        // NeoForge loads past the upper end, Fabric refuses it.
        assert_eq!(fit("[1.0,2.0)", "2.5", false), Fit::Fine);
        assert_eq!(fit("[1.0,2.0)", "2.5", true), Fit::TooNew);
        // Not a range Hopper reads, or no version on the other side.
        assert_eq!(fit("NONE", "4.0.2", false), Fit::Unknown);
        assert_eq!(fit("[1.7.0,)", "", false), Fit::Unknown);
        assert_eq!(fit("", "", false), Fit::Fine);
        assert_eq!(fit("*", "1.0", false), Fit::Fine);
    }

    /// Answers from memory, by file id.
    struct Fake {
        needs: HashMap<u64, Option<Arc<JarNeeds>>>,
        newest: HashMap<u64, cf::File>,
        offline: bool,
    }

    impl Lookup for Fake {
        fn needs(&self, f: &cf::File) -> anyhow::Result<Option<Arc<JarNeeds>>> {
            if self.offline {
                anyhow::bail!("offline");
            }
            Ok(self.needs.get(&f.id).cloned().flatten())
        }
        fn newest(&self, project: u64, _: &Instance) -> anyhow::Result<Option<cf::File>> {
            Ok(self.newest.get(&project).cloned())
        }
        fn project(&self, id: u64) -> anyhow::Result<cf::Mod> {
            Ok(cf::Mod { id, name: format!("mod{id}"), ..Default::default() })
        }
        fn newer(&self, project: u64, _: &Instance, than: u64) -> anyhow::Result<Vec<cf::File>> {
            let mut files: Vec<cf::File> = self.needs.keys().filter(|id| **id > than && **id / 100 == project / 10).map(|id| cf::File { id: *id, mod_id: project, release_type: 3, ..Default::default() }).collect();
            files.sort_by_key(|f| std::cmp::Reverse(f.id));
            Ok(files)
        }
    }

    fn needs_of(neo: &str) -> Option<Arc<JarNeeds>> {
        Some(Arc::new(JarNeeds::read(Some(neo), None, None, None)))
    }

    fn lib_toml(version: &str) -> String {
        format!("modLoader = \"javafml\"\n[[mods]]\nmodId = \"cookery\"\nversion = \"{version}\"\n")
    }

    #[test]
    fn shown_drops_loader_tags() {
        assert_eq!(shown("1.4.0-neoforge+mc1.21.1"), "1.4.0");
        assert_eq!(shown("1.7.0-neoforge"), "1.7.0");
        assert_eq!(shown("1.7.2"), "1.7.2");
        assert_eq!(shown("1.4.0-beta.1"), "1.4.0-beta.1");
        assert_eq!(shown("v2"), "v2");
        assert_eq!(shown("1.21.1-6.0.9"), "1.21.1-6.0.9");
    }

    /// An instance with Cookery `have` installed, as a real jar on disk.
    fn instance_with_cookery(have: &str, tag: &str) -> Instance {
        let root = std::env::temp_dir().join(format!("hopper-depcheck-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mods")).unwrap();
        std::fs::write(root.join("mods").join("cookery.jar"), zip_of(&[("META-INF/neoforge.mods.toml", &lib_toml(have))])).unwrap();
        Instance {
            root,
            game_version: "1.21.1".into(),
            loader: "neoforge-21.1.200".into(),
            addons: vec![crate::instances::Addon {
                project_id: 20,
                file_id: 200,
                file_name: "cookery.jar".into(),
                name: "Cookery".into(),
                enabled: true,
                class_id: cf::CLASS_MODS,
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn flora(range: &str) -> (cf::Mod, cf::File, Arc<JarNeeds>) {
        let toml = format!(
            "modLoader = \"javafml\"\n[[mods]]\nmodId = \"flora\"\nversion = \"2.0.0\"\n[[dependencies.flora]]\nmodId = \"cookery\"\ntype = \"required\"\nversionRange = \"{range}\"\n"
        );
        (
            cf::Mod { id: 10, name: "Flora".into(), ..Default::default() },
            cf::File { id: 100, mod_id: 10, file_length: 1000, ..Default::default() },
            needs_of(&toml).unwrap(),
        )
    }

    fn plan_keeping_cookery(m: &cf::Mod, f: &cf::File) -> Plan {
        Plan {
            steps: vec![(m.clone(), f.clone())],
            kept: vec![install::Kept { id: 20, name: "Cookery".into(), icon: String::new(), on: true }],
            ..Default::default()
        }
    }

    fn cookery_file(id: u64, len: u64) -> cf::File {
        cf::File { id, mod_id: 20, file_length: len, ..Default::default() }
    }

    #[test]
    fn installed_too_old_updates_to_a_file_that_fits() {
        let inst = instance_with_cookery("1.6.0", "old");
        let (m, f, jar) = flora("[1.7.0,)");
        let plan = plan_keeping_cookery(&m, &f);
        let net = Fake {
            needs: HashMap::from([(100, Some(jar)), (201, needs_of(&lib_toml("1.7.2")))]),
            newest: HashMap::from([(20, cookery_file(201, 310_000))]),
            offline: false,
        };
        let c = check_with(&net, &inst, &m, &f, &plan).unwrap();
        let n = c.of(20).unwrap();
        assert_eq!(n.status, Status::Update { to: "1.7.2".into() });
        assert_eq!((n.have.as_str(), n.range.as_str()), ("1.6.0", "[1.7.0,)"));
        assert_eq!(n.detail("1.21.1"), "needs 1.7.0 or newer · you have 1.6.0");
        assert_eq!(n.chip(), Some(("updates to 1.7.2".into(), Tone::Up)));
        assert_eq!(c.updates().count(), 1);
        assert_eq!(c.update_bytes(), 310_000);
        assert_eq!(c.problems().count(), 0);
        let _ = std::fs::remove_dir_all(&inst.root);
    }

    #[test]
    fn installed_ok_missing_and_no_version_fits() {
        let inst = instance_with_cookery("1.8.1", "ok");
        let (m, f, jar) = flora("[1.7.0,)");
        let plan = plan_keeping_cookery(&m, &f);
        let net = Fake { needs: HashMap::from([(100, Some(jar))]), newest: HashMap::new(), offline: false };
        let c = check_with(&net, &inst, &m, &f, &plan).unwrap();
        assert_eq!(c.of(20).unwrap().status, Status::Fine);
        assert_eq!(c.of(20).unwrap().detail("1.21.1"), "needs 1.7.0 or newer · you have 1.8.1");
        assert!(c.of(20).unwrap().chip().is_none());

        // Too old, and the newest for this Minecraft is too old as well.
        let old = instance_with_cookery("1.6.0", "nofit");
        let (m, f, jar) = flora("[1.9.0,)");
        let net = Fake {
            needs: HashMap::from([(100, Some(jar)), (201, needs_of(&lib_toml("1.8.4")))]),
            newest: HashMap::from([(20, cookery_file(201, 1))]),
            offline: false,
        };
        let c = check_with(&net, &old, &m, &f, &plan_keeping_cookery(&m, &f)).unwrap();
        let n = c.of(20).unwrap();
        assert_eq!(n.status, Status::NoFit { newest: "1.8.4".into() });
        assert_eq!(n.detail("1.21.1"), "needs 1.9.0 or newer · newest for 1.21.1 is 1.8.4");
        assert_eq!(c.problems().count(), 1);
        assert_eq!(c.updates().count(), 0);

        // The installed one is already the newest file there is.
        let net = Fake { needs: HashMap::from([(100, needs_of_flora("[1.9.0,)"))]), newest: HashMap::from([(20, cookery_file(200, 1))]), offline: false };
        let c = check_with(&net, &old, &m, &f, &plan_keeping_cookery(&m, &f)).unwrap();
        assert_eq!(c.of(20).unwrap().status, Status::NoFit { newest: "1.6.0".into() });
        assert_eq!(c.of(20).unwrap().detail("1.21.1"), "needs 1.9.0 or newer · you have 1.6.0");

        // No file at all for this Minecraft.
        let net = Fake { needs: HashMap::from([(100, needs_of_flora("[1.9.0,)"))]), newest: HashMap::new(), offline: false };
        let c = check_with(&net, &old, &m, &f, &plan_keeping_cookery(&m, &f)).unwrap();
        assert_eq!(c.of(20).unwrap().detail("1.21.1"), "needs 1.9.0 or newer · no file for 1.21.1");
        let _ = std::fs::remove_dir_all(&inst.root);
        let _ = std::fs::remove_dir_all(&old.root);
    }

    fn needs_of_flora(range: &str) -> Option<Arc<JarNeeds>> {
        Some(flora(range).2)
    }

    #[test]
    fn a_dependency_the_install_adds_is_held_to_the_range_too() {
        let inst = Instance { game_version: "1.21.1".into(), loader: "neoforge-21.1.200".into(), ..Default::default() };
        let (m, f, jar) = flora("[1.7.0,)");
        let dm = cf::Mod { id: 20, name: "Cookery".into(), ..Default::default() };
        let df = cookery_file(201, 5000);
        let plan = Plan { steps: vec![(m.clone(), f.clone()), (dm, df)], ..Default::default() };
        let net = Fake { needs: HashMap::from([(100, Some(jar.clone())), (201, needs_of(&lib_toml("1.7.2")))]), newest: HashMap::new(), offline: false };
        let c = check_with(&net, &inst, &m, &f, &plan).unwrap();
        let n = c.of(20).unwrap();
        assert_eq!((n.status.clone(), n.installed), (Status::Fine, false));
        assert_eq!(n.detail("1.21.1"), "needs 1.7.0 or newer");
        // The newest file of it is too old for the range.
        let net = Fake { needs: HashMap::from([(100, Some(jar)), (201, needs_of(&lib_toml("1.5.0")))]), newest: HashMap::new(), offline: false };
        let c = check_with(&net, &inst, &m, &f, &plan).unwrap();
        assert_eq!(c.of(20).unwrap().status, Status::NoFit { newest: "1.5.0".into() });
    }

    #[test]
    fn a_newer_alpha_stands_in_for_a_release_that_is_too_old() {
        // The install would add Cookery 1.5.0 (file 201); 202 is an alpha 1.8.0.
        let inst = Instance { game_version: "1.21.1".into(), loader: "neoforge-21.1.200".into(), ..Default::default() };
        let (m, f, jar) = flora("[1.7.0,)");
        let dm = cf::Mod { id: 20, name: "Cookery".into(), ..Default::default() };
        let plan = Plan { steps: vec![(m.clone(), f.clone()), (dm, cookery_file(201, 1))], ..Default::default() };
        let needs = HashMap::from([(100, Some(jar)), (201, needs_of(&lib_toml("1.5.0"))), (202, needs_of(&lib_toml("1.8.0")))]);
        let c = check_with(&Fake { needs, newest: HashMap::new(), offline: false }, &inst, &m, &f, &plan).unwrap();
        let n = c.of(20).unwrap();
        assert_eq!(n.status, Status::Pre { to: "1.8.0".into() });
        assert_eq!(n.update.as_ref().unwrap().1.id, 202);
        assert_eq!(n.chip(), Some(("alpha 1.8.0".into(), Tone::Up)));
        assert_eq!(n.detail("1.21.1"), "needs 1.7.0 or newer · the release is too old");
        assert_eq!((c.problems().count(), c.updates().count()), (0, 0));
    }

    #[test]
    fn what_can_not_be_read_is_unknown_and_offline_is_nothing() {
        let inst = instance_with_cookery("1.6.0", "unk");
        let (m, f, _) = flora("[1.7.0,)");
        let plan = plan_keeping_cookery(&m, &f);
        // The file has no download link: every needed mod stays unchecked.
        let net = Fake { needs: HashMap::from([(100, None)]), newest: HashMap::new(), offline: false };
        let c = check_with(&net, &inst, &m, &f, &plan).unwrap();
        let n = c.of(20).unwrap();
        assert_eq!(n.status, Status::Unknown);
        assert_eq!(n.detail("1.21.1"), "version not checked · you have 1.6.0");
        assert!(n.chip().is_none());
        // The card must not call that "Nothing else needed" in green.
        assert_eq!(c.unchecked(), 1);
        assert_eq!(calm_line("5 MB", Some(c.unchecked())), ("Nothing else to download · versions not checked · 5 MB".to_string(), false));
        assert_eq!(calm_line("5 MB", Some(0)), ("Nothing else needed · 5 MB".to_string(), true));
        // No check result at all (loading, failed, not run) is never green.
        assert_eq!(calm_line("5 MB", None), ("Nothing else to download · versions not checked · 5 MB".to_string(), false));
        // A range Hopper can't read.
        let (m, f, jar) = flora("[NONE,)");
        let net = Fake { needs: HashMap::from([(100, Some(jar))]), newest: HashMap::new(), offline: false };
        let c = check_with(&net, &inst, &m, &f, &plan_keeping_cookery(&m, &f)).unwrap();
        assert_eq!(c.of(20).unwrap().status, Status::Unknown);
        // Offline: no answer, so the card keeps what it showed before.
        let net = Fake { needs: HashMap::new(), newest: HashMap::new(), offline: true };
        assert!(check_with(&net, &inst, &m, &f, &plan_keeping_cookery(&m, &f)).is_err());
        let _ = std::fs::remove_dir_all(&inst.root);
    }

    #[test]
    fn refuses_an_installed_mod_and_is_refused_by_one() {
        // Flora refuses Cookery before 1.8.13; the instance has 1.6.0.
        let inst = instance_with_cookery("1.6.0", "conf");
        let m = cf::Mod { id: 10, name: "Flora".into(), ..Default::default() };
        let f = cf::File { id: 100, mod_id: 10, file_length: 1000, ..Default::default() };
        let toml = "modLoader = \"javafml\"\n[[mods]]\nmodId = \"flora\"\nversion = \"2.0.0\"\n[[dependencies.flora]]\nmodId = \"cookery\"\ntype = \"incompatible\"\nversionRange = \"(,1.8.13)\"\n";
        let plan = Plan { steps: vec![(m.clone(), f.clone())], ..Default::default() };
        let net = Fake {
            needs: HashMap::from([(100, needs_of(toml)), (201, needs_of(&lib_toml("1.9.0")))]),
            newest: HashMap::from([(20, cookery_file(201, 1))]),
            offline: false,
        };
        let c = check_with(&net, &inst, &m, &f, &plan).unwrap();
        let n = c.needs.iter().find(|n| n.kind == Kind::Conflict).unwrap();
        assert_eq!(n.status, Status::Conflict { update: true });
        assert_eq!(n.detail("1.21.1"), "versions before 1.8.13 won't load with this mod · you have 1.6.0");
        assert_eq!(n.chip().unwrap().0, "update it first");
        assert_eq!(c.problems().count(), 1);
        // Already past the range: no conflict.
        let fine = instance_with_cookery("1.9.5", "conf2");
        let c = check_with(&net, &fine, &m, &f, &plan).unwrap();
        assert!(c.needs.is_empty());
        let _ = std::fs::remove_dir_all(&inst.root);
        let _ = std::fs::remove_dir_all(&fine.root);
    }

    #[test]
    fn an_installed_mod_that_wants_a_newer_version_of_this_one() {
        // Cookery is installed and needs Flora 3.0.0 or newer; the new Flora is 2.0.0.
        let inst = instance_with_cookery("1.6.0", "rev");
        let toml = "modLoader = \"javafml\"
[[mods]]
modId = \"cookery\"
version = \"1.6.0\"
[[dependencies.cookery]]
modId = \"flora\"
type = \"required\"
versionRange = \"[3.0.0,)\"
";
        std::fs::write(inst.root.join("mods").join("cookery.jar"), zip_of(&[("META-INF/neoforge.mods.toml", toml)])).unwrap();
        let (m, f, jar) = flora("[1.0.0,)");
        let plan = Plan { steps: vec![(m.clone(), f.clone())], ..Default::default() };
        let net = Fake { needs: HashMap::from([(100, Some(jar))]), newest: HashMap::new(), offline: false };
        let c = check_with(&net, &inst, &m, &f, &plan).unwrap();
        let n = c.needs.iter().find(|n| n.kind == Kind::Conflict).expect("a conflict row");
        assert_eq!(n.name, "Cookery");
        assert_eq!(n.detail("1.21.1"), "needs this mod 3.0.0 or newer · you have 2.0.0");
        assert_eq!(n.chip().unwrap().0, "won't load together");
        // A version that satisfies it is no conflict.
        let (m, f, _) = flora("[1.0.0,)");
        let ok = toml.replace("[3.0.0,)", "[1.0.0,)");
        std::fs::write(inst.root.join("mods").join("cookery.jar"), zip_of(&[("META-INF/neoforge.mods.toml", &ok)])).unwrap();
        let net = Fake { needs: HashMap::from([(100, needs_of_flora("[1.0.0,)"))]), newest: HashMap::new(), offline: false };
        assert!(check_with(&net, &inst, &m, &f, &plan).unwrap().needs.is_empty());
        let _ = std::fs::remove_dir_all(&inst.root);
    }

    #[test]
    fn the_answer_cache_is_bounded_and_survives_a_restart() {
        let dir = std::env::temp_dir().join(format!("hopper-depcheck-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("dep-needs.json");
        let mut c = Cache::load(Some(path.clone()));
        assert!(c.is_empty());
        let jar = Arc::new(JarNeeds::read(Some(NEO), None, None, None));
        for i in 0..CACHE_CAP + 5 {
            c.put(format!("1:{i}"), jar.clone());
        }
        assert_eq!(c.len(), CACHE_CAP);
        // The oldest went first.
        assert!(c.get("1:0").is_none() && c.get(&format!("1:{}", CACHE_CAP + 4)).is_some());
        c.save();
        let again = Cache::load(Some(path));
        assert_eq!(again.len(), CACHE_CAP);
        assert_eq!(again.get(&format!("1:{}", CACHE_CAP + 4)).unwrap().neoforge.as_ref().unwrap().version, "1.7.2");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
