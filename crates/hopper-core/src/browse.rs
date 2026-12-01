//! Browse helpers shared by the UIs: installing a project wherever it
//! belongs, a project's dependencies, and whether an instance already has it.

use crate::cf::{self, Loader};
use crate::instances::Instance;
use crate::jobs::Job;
use crate::{install, instance_ops, modpack};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Where an install from Browse goes.
pub struct Placement<'a> {
    /// New modpack instances go here.
    pub instances_root: &'a Path,
    /// The instance mods, packs, shaders, worlds and data packs go into.
    pub target: Option<Instance>,
    /// The folder data packs (or global resource packs) go into.
    pub dest: Option<PathBuf>,
}

/// `true` for a modpack, which installs as a new instance.
pub fn is_modpack(m: &cf::Mod, browsing: u32) -> bool {
    m.class_id == Some(cf::CLASS_MODPACKS)
        || (browsing == cf::CLASS_MODPACKS && m.class_id.is_none())
}

/// Installs `m` (the given `file`, or the best fit): a modpack becomes a new
/// instance, anything else goes into the target. Returns the instance that
/// changed or appeared, and a line describing what happened.
pub fn install_project(
    m: &cf::Mod,
    file: Option<cf::File>,
    browsing: u32,
    place: Placement,
    job: &Job,
) -> anyhow::Result<(PathBuf, String)> {
    if is_modpack(m, browsing) {
        let inst = if m.modrinth.is_some() {
            let f = match file {
                Some(f) => f,
                None => crate::source::files(m.id, "", Loader::Any)?
                    .into_iter()
                    .find(|f| f.release_type == 1)
                    .ok_or_else(|| anyhow::anyhow!("{} has no release", m.name))?,
            };
            modpack::install_mrpack(place.instances_root, m, &f, job)?
        } else {
            let f = match file {
                Some(f) => f,
                None => cf::file(m.id, m.main_file_id)?,
            };
            modpack::install(place.instances_root, m, &f, job)?
        };
        let line = format!("Installed into {}", inst.root.display());
        return Ok((inst.root, line));
    }
    let mut inst = place
        .target
        .ok_or_else(|| anyhow::anyhow!("pick a game to install into"))?;
    let class = m.class_id.unwrap_or(browsing);
    // Resource packs headed for a loader folder (Paxi…) skip tracking.
    let global_rp = class == cf::CLASS_RESOURCE_PACKS
        && place
            .dest
            .as_ref()
            .is_some_and(|d| *d != inst.root.join("resourcepacks"));
    let pick = |inst: &Instance| -> anyhow::Result<cf::File> {
        match file.clone() {
            Some(f) => Ok(f),
            None => install::best_file(m.id, Some(class), inst)?.ok_or_else(|| {
                anyhow::anyhow!("{} has no file for {} {}", m.name, inst.game_version, inst.loader)
            }),
        }
    };
    let rel = |dir: &Path| {
        dir.strip_prefix(&inst.root)
            .unwrap_or(dir)
            .display()
            .to_string()
    };
    let line = if class == cf::CLASS_WORLDS {
        let f = pick(&inst)?;
        let dir = instance_ops::install_world(&inst, m, &f, job)?;
        format!(
            "Added world {}",
            dir.file_name().unwrap_or_default().to_string_lossy()
        )
    } else if class == cf::CLASS_DATAPACKS || global_rp {
        let dir = place.dest.ok_or_else(|| {
            anyhow::anyhow!(
                "pick where data packs go: {} has no world or global data pack folder yet",
                inst.name
            )
        })?;
        let f = pick(&inst)?;
        match instance_ops::install_datapack(&inst.root, &dir, m, &f, job)? {
            instance_ops::Placed::File(_) => format!("Added to {}", rel(&dir)),
            // The download window gets it; it lands in this same folder.
            instance_ops::Placed::Pending(_) => {
                format!("{}: getting it from the CurseForge website, for {}", m.name, rel(&dir))
            }
        }
    } else {
        let f = match file {
            Some(f) => f,
            None => install::best_file(m.id, m.class_id, &inst)?.ok_or_else(|| {
                anyhow::anyhow!("{} has no file for {} {}", m.name, inst.game_version, inst.loader)
            })?,
        };
        let added = install::install(&mut inst, m, &f, job)?;
        format!("Added {}", added.join(", "))
    };
    Ok((inst.root.clone(), line))
}

/// Puts the mod (pack, shader) `file` of `from` into `into` too, the way it
/// got into `from`: from its source (CurseForge, Modrinth, a followed link)
/// first, as the best file for `into`'s Minecraft and loader. Only when the
/// source can't be reached does the file itself get copied, and only when
/// both instances run the same Minecraft and loader (a jar for another
/// version would just break the game). Returns a line saying what happened.
pub fn install_same(
    from: &Instance,
    file: &str,
    into: &Instance,
    allow_sources: bool,
    job: &Job,
) -> anyhow::Result<String> {
    use crate::sources::{self, carry};
    let a = from
        .addon_by_file(file)
        .ok_or_else(|| anyhow::anyhow!("{file} isn't in {} any more", from.name))?;
    if is_in(a, into) {
        return Ok(format!("{} is already in {}", a.name, into.name));
    }
    let from_source = || -> anyhow::Result<String> {
        if let Some(mut s) = a.source.clone() {
            anyhow::ensure!(
                allow_sources && sources::trusted(&s),
                "{} comes from {}, which isn't turned on on this PC",
                a.name,
                s.publisher
            );
            // What it followed before stays with the first instance.
            s.prev_project = 0;
            s.prev_mr_project.clear();
            let pin = carry::Pin { file: a.file_name.clone(), source: s };
            let mut t = into.clone();
            sources::install_pinned(&mut t, &pin, a.enabled, job)?;
            return Ok(format!("Added {} to {}. Updates come from {}.", a.name, into.name, pin.source.publisher));
        }
        anyhow::ensure!(a.project_id != 0 || !a.mr_project.is_empty(), "{} has no source", a.name);
        // A Modrinth id's number is only known again once it's been made.
        let id = if a.mr_project.is_empty() { a.project_id } else { crate::modrinth::num_id(&a.mr_project) };
        let m = crate::source::get_mod(id)?;
        let class = if a.class_id == 0 { m.class_id.unwrap_or(cf::CLASS_MODS) } else { a.class_id };
        let place = Placement { instances_root: Path::new(""), target: Some(into.clone()), dest: None };
        install_project(&m, None, class, place, job).map(|(_, line)| line)
    };
    match from_source() {
        Ok(line) => Ok(line),
        Err(e) => {
            let same_game = from.game_version == into.game_version && install::loader_of(from) == install::loader_of(into);
            anyhow::ensure!(
                same_game,
                "{e:#}. A copy wouldn't fit either: {} is Minecraft {} ({}) and {} is Minecraft {} ({}).",
                from.name,
                from.game_version,
                from.loader,
                into.name,
                into.game_version,
                into.loader
            );
            job.note(format!("{}: {e:#}. Copying the file instead.", a.name));
            copy_across(from, a, into)
        }
    }
}

/// Whether `into` already has `a`: the same file name, or the same project.
pub fn is_in(a: &crate::instances::Addon, into: &Instance) -> bool {
    into.addons.iter().any(|o| {
        o.file_name.eq_ignore_ascii_case(&a.file_name)
            || (a.project_id != 0 && o.project_id == a.project_id)
            || (!a.mr_project.is_empty() && o.mr_project == a.mr_project)
    })
}

/// Whether a project can go into a game, for the "Install in another game"
/// list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fit {
    /// It has a file for the game's Minecraft and loader.
    Fits,
    /// The game has it already.
    Already,
    /// No file for this Minecraft version.
    NoVersion(String),
    /// Files for this Minecraft, but none for the game's loader.
    NoLoader(Loader),
    /// Couldn't find out (offline, or a source we can't ask): offered as before.
    Unknown,
}

impl Fit {
    /// Whether the game is offered as a click target.
    pub fn can_install(&self) -> bool {
        matches!(self, Fit::Fits | Fit::Unknown)
    }

    /// The short plain reason a game is greyed out.
    pub fn reason(&self, into: &Instance) -> Option<String> {
        match self {
            Fit::NoVersion(mc) => Some(format!("No version for Minecraft {mc}")),
            Fit::NoLoader(l) => Some(format!("No {} version", l.name())),
            Fit::Already => Some(format!("Already in {}", into.name)),
            Fit::Fits | Fit::Unknown => None,
        }
    }
}

/// [`Fit`] of a project's `files` (for the target's Minecraft, any loader)
/// in `into`. Uses the one rule installs and updates use: [`cf::File::fits`].
/// Packs and shaders ignore the loader, as [`install::best_file`] does.
pub fn decide(files: &[cf::File], class_id: u32, into: &Instance) -> Fit {
    let mc = &into.game_version;
    let loader = if class_id == cf::CLASS_MODS { install::loader_of(into) } else { Loader::Any };
    if files.iter().any(|f| f.fits(mc, loader)) {
        return Fit::Fits;
    }
    if files.iter().any(|f| f.fits(mc, Loader::Any)) {
        Fit::NoLoader(loader)
    } else {
        Fit::NoVersion(mc.clone())
    }
}

/// A mod with no project to ask (a local jar): only a copy can go across,
/// and a copy only works for the same Minecraft and loader.
fn decide_copy(from: &Instance, into: &Instance) -> Fit {
    if from.game_version != into.game_version {
        Fit::NoVersion(into.game_version.clone())
    } else if install::loader_of(from) != install::loader_of(into) {
        Fit::NoLoader(install::loader_of(into))
    } else {
        Fit::Fits
    }
}

type FileCache = std::sync::Mutex<HashMap<(u64, String), std::sync::Arc<Vec<cf::File>>>>;

/// A project's files per Minecraft version, kept for the session so
/// reopening the menu doesn't ask the sites again.
static FILES: std::sync::LazyLock<FileCache> = std::sync::LazyLock::new(Default::default);

/// What a project has for `mc`, from the cache when asked before.
fn files_for(id: u64, mc: &str, net: bool) -> Option<std::sync::Arc<Vec<cf::File>>> {
    let key = (id, mc.to_string());
    if let Some(f) = FILES.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return Some(f.clone());
    }
    if !net {
        return None;
    }
    // A failed lookup isn't kept: the next open asks again.
    let files = std::sync::Arc::new(crate::source::files(id, mc, Loader::Any).ok()?);
    FILES.lock().unwrap_or_else(|e| e.into_inner()).insert(key, files.clone());
    Some(files)
}

/// The Modrinth or CurseForge project id of `a`, 0 when it has neither.
fn project_of(a: &crate::instances::Addon) -> u64 {
    if a.mr_project.is_empty() { a.project_id } else { crate::modrinth::num_id(&a.mr_project) }
}

/// [`Fit`] of the mod `file` of `from` for each of `targets`. With `net`
/// false only what needs no lookup (or what an earlier one kept) is
/// answered and the rest is `None`; with `net` true it asks the sites, one
/// request per Minecraft version, and a failed one is `Unknown`.
pub fn fits(from: &Instance, file: &str, targets: &[Instance], net: bool) -> Vec<Option<Fit>> {
    let Some(a) = from.addon_by_file(file) else { return vec![Some(Fit::Unknown); targets.len()] };
    let id = project_of(a);
    let class = if a.class_id == 0 { cf::CLASS_MODS } else { a.class_id };
    targets
        .iter()
        .map(|t| {
            if is_in(a, t) {
                Some(Fit::Already)
            } else if a.source.is_some() {
                // Followed from GitHub or a link: install_same decides.
                Some(Fit::Unknown)
            } else if id == 0 {
                Some(decide_copy(from, t))
            } else if crate::sources::is_src(id) {
                Some(Fit::Unknown)
            } else if net {
                Some(files_for(id, &t.game_version, true).map_or(Fit::Unknown, |f| decide(&f, class, t)))
            } else {
                files_for(id, &t.game_version, false).map(|f| decide(&f, class, t))
            }
        })
        .collect()
}

/// Copies `a`'s file from `from` to `into` with its record (project, source,
/// whether it's on), so `into` lists it as the same mod.
fn copy_across(from: &Instance, a: &crate::instances::Addon, into: &Instance) -> anyhow::Result<String> {
    let src = from.addon_path(a);
    anyhow::ensure!(src.exists(), "{} isn't on disk in {}", a.file_name, from.name);
    let dest = crate::packs::copy_pack(&src, &into.root.join(a.folder()))?;
    let name = dest.file_name().unwrap_or_default().to_string_lossy().trim_end_matches(".disabled").to_string();
    let mut rec = a.clone();
    rec.file_name = name;
    rec.from_pack = false;
    rec.locked = false;
    rec.locked_version.clear();
    rec.cf_locked = false;
    rec.date_added = crate::time::now_iso();
    // A picture in this PC's cache means nothing to the other instance's record.
    if !rec.icon.starts_with("http") {
        rec.icon.clear();
    }
    Instance::update_on_disk(&into.root, |inst| crate::install::put_identified(inst, rec))?;
    Ok(format!("Copied {} to {}", a.name, into.name))
}

/// A file's required, optional and incompatible projects, required first.
pub fn dependencies(f: &cf::File) -> Vec<(cf::Mod, u32)> {
    // Modrinth files carry every relation in `dependencies` too; the
    // required list alone stands in for a file read before they did.
    let wanted: Vec<(u64, u32)> = match &f.modrinth {
        Some(mr) if f.dependencies.is_empty() => mr
            .requires
            .iter()
            .map(|p| (crate::modrinth::num_id(p), cf::DEP_REQUIRED))
            .collect(),
        _ => f
            .dependencies
            .iter()
            .filter(|d| matches!(d.relation_type, cf::DEP_OPTIONAL | cf::DEP_REQUIRED | cf::DEP_INCOMPATIBLE))
            .map(|d| (d.mod_id, d.relation_type))
            .collect(),
    };
    let curse: Vec<u64> = wanted
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| !crate::modrinth::is_mr(*id))
        .collect();
    let mut found: HashMap<u64, cf::Mod> = cf::get_mods(&curse)
        .unwrap_or_default()
        .into_iter()
        .map(|m| (m.id, m))
        .collect();
    for (id, _) in &wanted {
        if crate::modrinth::is_mr(*id)
            && let Ok(m) = crate::source::get_mod(*id)
        {
            found.insert(*id, m);
        }
    }
    let mut out: Vec<(cf::Mod, u32)> = wanted
        .into_iter()
        .filter_map(|(id, rel)| found.get(&id).cloned().map(|m| (m, rel)))
        .collect();
    out.sort_by_key(|(m, rel)| (*rel != cf::DEP_REQUIRED, m.name.to_lowercase()));
    out
}

/// How `m` is installed in `inst`: the same project, or the same mod from the
/// other site (matched by slug or name). Returns the source it came from.
pub fn installed_as(inst: &Instance, m: &cf::Mod) -> Option<&'static str> {
    installed_addon(inst, m).map(|a| {
        if a.mr_project.is_empty() {
            "CurseForge"
        } else {
            "Modrinth"
        }
    })
}

/// The entry that has `m` in `inst`: the same project, or the same mod from
/// the other site (matched by slug or name).
pub fn installed_addon<'a>(inst: &'a Instance, m: &cf::Mod) -> Option<&'a crate::instances::Addon> {
    // Compared without building strings: Browse asks this for every
    // result in view against every mod of the instance, each frame.
    let norm = |s: &'a str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase);
    let slug = |page: &'a str| page.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    let name: String = m.name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect();
    inst.addons.iter().find(|a| a.project_id == m.id).or_else(|| {
        inst.addons.iter().find(|a| {
            (!m.slug.is_empty() && slug(&a.page).eq_ignore_ascii_case(&m.slug)) || norm(&a.name).eq(name.chars())
        })
    })
}

/// A modpack's official server files: what a dedicated server runs.
#[derive(Clone, Debug)]
pub struct ServerFiles {
    pub project: u64,
    /// The pack file (CurseForge) or version (Modrinth) they go with.
    pub pack_file: u64,
    /// CurseForge's server pack file id; 0 on Modrinth.
    pub server_file: u64,
    /// The zip itself when already known (Modrinth's); CurseForge's is
    /// looked up by [`server_zip`].
    pub file: Option<cf::File>,
}

/// The server pack of a CurseForge pack's main file, else of its newest
/// file that has one, from the files a search hit (or project) carries.
pub fn curse_server_files(m: &cf::Mod) -> Option<ServerFiles> {
    if m.modrinth.is_some() {
        return None;
    }
    curse_server_files_in(m.id, m.main_file_id, &m.latest_files)
}

/// [`curse_server_files`] from a list of the pack's files.
pub fn curse_server_files_in(project: u64, main: u64, files: &[cf::File]) -> Option<ServerFiles> {
    let has = |f: &&cf::File| {
        f.is_server_pack != Some(true) && f.server_pack_file_id.is_some_and(|id| id != 0)
    };
    let f = files
        .iter()
        .filter(has)
        .find(|f| f.id == main)
        .or_else(|| files.iter().filter(has).max_by(|a, b| a.file_date.cmp(&b.file_date)))?;
    Some(ServerFiles {
        project,
        pack_file: f.id,
        server_file: f.server_pack_file_id.unwrap_or(0),
        file: None,
    })
}

/// The server zip a Modrinth pack version carries, if it has one.
pub fn modrinth_server_files(v: &crate::modrinth::Version) -> Option<ServerFiles> {
    let file = crate::modrinth::server_zip(v)?;
    Some(ServerFiles {
        project: crate::modrinth::num_id(&v.project_id),
        pack_file: crate::modrinth::num_id(&v.id),
        server_file: 0,
        file: Some(file),
    })
}

/// Server files for each of these Modrinth packs (by Browse id), from the
/// versions their search hits list as newest, in one request. Packs
/// without them map to `None`.
pub fn modrinth_server_files_for(versions: &[u64]) -> anyhow::Result<HashMap<u64, Option<ServerFiles>>> {
    let ids: Vec<String> = versions
        .iter()
        .filter_map(|v| crate::modrinth::real_id(*v).ok())
        .collect();
    let mut out = HashMap::new();
    for v in crate::modrinth::versions_by_id(&ids)? {
        out.insert(crate::modrinth::num_id(&v.project_id), modrinth_server_files(&v));
    }
    Ok(out)
}

/// The newest server files a Modrinth pack has, looking through its versions.
pub fn modrinth_latest_server_files(project: u64) -> anyhow::Result<Option<ServerFiles>> {
    let id = crate::modrinth::real_id(project)?;
    Ok(crate::modrinth::versions(&id, "", Loader::Any)?
        .iter()
        .find_map(modrinth_server_files))
}

/// The server zip as a file to download.
pub fn server_zip(s: &ServerFiles) -> anyhow::Result<cf::File> {
    match &s.file {
        Some(f) => Ok(f.clone()),
        None => cf::file(s.project, s.server_file),
    }
}

/// The pack version server files go with, from the site (no download):
/// its name and the Minecraft and loader tags in `game_versions`.
pub fn server_files_version(s: &ServerFiles) -> anyhow::Result<cf::File> {
    if s.file.is_some() {
        let id = crate::modrinth::real_id(s.pack_file)?;
        Ok(crate::modrinth::version_to_file(&crate::modrinth::version(&id)?))
    } else {
        cf::file(s.project, s.pack_file)
    }
}

/// The pack file an install of modpack `m` picks: CurseForge's main
/// file, else the newest release (the newest file when none is a release).
pub fn newest_pack_file(m: &cf::Mod) -> anyhow::Result<cf::File> {
    if m.modrinth.is_none() && m.main_file_id != 0 {
        return cf::file(m.id, m.main_file_id);
    }
    let files = crate::source::files(m.id, "", Loader::Any)?;
    files
        .iter()
        .find(|f| f.release_type == 1)
        .or(files.first())
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("{} has no files", m.name))
}

/// Saves the server zip to `dest`.
pub fn download_server_files(s: &ServerFiles, dest: &Path, job: &Job) -> anyhow::Result<()> {
    let f = server_zip(s)?;
    let url = cf::download_url(&f)?;
    let total = f.file_length;
    job.detail(format!("Downloading {}", f.file_name));
    cf::download(&url, dest, |n| {
        if total > 0 {
            job.progress(n as usize, total as usize);
        }
    })?;
    Ok(())
}

/// "1.2M" style counts.
pub fn human_count(n: f64) -> String {
    match n {
        n if n >= 1e9 => format!("{:.1}B", n / 1e9),
        n if n >= 1e6 => format!("{:.1}M", n / 1e6),
        n if n >= 1e3 => format!("{:.1}K", n / 1e3),
        n => format!("{n:.0}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instances::Addon;

    fn game(name: &str, mc: &str, loader: &str) -> Instance {
        Instance { name: name.into(), game_version: mc.into(), loader: loader.into(), ..Default::default() }
    }

    fn file_for(name: &str, tags: &[&str]) -> cf::File {
        cf::File {
            file_name: name.into(),
            game_versions: tags.iter().map(|t| t.to_string()).collect(),
            ..Default::default()
        }
    }

    /// A mod with only 1.20.1 Forge files: fits the 1.20.1 Forge game, not
    /// the 1.21.1 NeoForge or Fabric ones (those lack the version), and a
    /// 1.20.1 Fabric game has the version but not the loader.
    #[test]
    fn only_games_the_mod_has_a_file_for_fit() {
        let forge_120 = vec![file_for("crazy-1.0.jar", &["1.20.1", "Forge"])];
        let class = cf::CLASS_MODS;
        assert_eq!(decide(&forge_120, class, &game("A", "1.20.1", "forge-47.3.0")), Fit::Fits);
        assert_eq!(
            decide(&[], class, &game("B", "1.21.1", "neoforge-21.1.200")),
            Fit::NoVersion("1.21.1".into())
        );
        assert_eq!(decide(&[], class, &game("C", "1.21.1", "fabric-0.16.0")), Fit::NoVersion("1.21.1".into()));
        assert_eq!(decide(&forge_120, class, &game("D", "1.20.1", "fabric-0.15.0")), Fit::NoLoader(Loader::Fabric));
    }

    /// The sites are asked per Minecraft version, so a 1.21.1 list has only
    /// 1.21.1 files; a NeoForge game then fits only a NeoForge file.
    #[test]
    fn loader_must_match_for_mods_but_not_packs() {
        let fabric_121 = vec![file_for("m.jar", &["1.21.1", "Fabric"])];
        let neo = game("N", "1.21.1", "neoforge-21.1.200");
        assert_eq!(decide(&fabric_121, cf::CLASS_MODS, &neo), Fit::NoLoader(Loader::NeoForge));
        assert_eq!(decide(&fabric_121, cf::CLASS_MODS, &game("F", "1.21.1", "fabric-0.16.0")), Fit::Fits);
        // A resource pack has no loader.
        let pack = vec![file_for("p.zip", &["1.21.1"])];
        assert_eq!(decide(&pack, cf::CLASS_RESOURCE_PACKS, &neo), Fit::Fits);
    }

    /// A jar tagged for a year-named Minecraft too is no file for a 1.21.1 game.
    #[test]
    fn year_named_jar_does_not_fit_old_game() {
        let both = vec![file_for("m.jar", &["1.21.1", "26.1", "NeoForge"])];
        assert_eq!(
            decide(&both, cf::CLASS_MODS, &game("N", "1.21.1", "neoforge-21.1.200")),
            Fit::NoVersion("1.21.1".into())
        );
    }

    /// Already installed beats any file check, with no lookup; a local jar
    /// (no project) only goes where a plain copy would run.
    #[test]
    fn already_there_and_local_jars() {
        let mut from = game("From", "1.20.1", "forge-47.3.0");
        from.addons.push(Addon { project_id: 42, file_name: "crazy-1.0.jar".into(), ..Default::default() });
        from.addons.push(Addon { file_name: "local.jar".into(), ..Default::default() });
        let mut has = game("Has", "1.20.1", "forge-47.3.0");
        has.addons.push(Addon { project_id: 42, file_name: "crazy-1.1.jar".into(), ..Default::default() });
        let targets = vec![
            has,
            game("Neo", "1.21.1", "neoforge-21.1.200"),
            game("Same", "1.20.1", "forge-47.3.0"),
        ];
        let got = fits(&from, "crazy-1.0.jar", &targets, false);
        assert_eq!(got[0], Some(Fit::Already));
        // Needs a lookup that isn't cached (and none asked for).
        assert_eq!(got[1], None);
        let local = fits(&from, "local.jar", &targets, false);
        assert_eq!(local[0], Some(Fit::Fits));
        assert_eq!(local[1], Some(Fit::NoVersion("1.21.1".into())));
        assert_eq!(local[2], Some(Fit::Fits));
        assert_eq!(Fit::NoLoader(Loader::NeoForge).reason(&targets[1]).as_deref(), Some("No NeoForge version"));
        assert_eq!(Fit::NoVersion("1.21.1".into()).reason(&targets[1]).as_deref(), Some("No version for Minecraft 1.21.1"));
        assert_eq!(Fit::Already.reason(&targets[0]).as_deref(), Some("Already in Has"));
        assert!(Fit::Unknown.can_install() && !Fit::Already.can_install());
    }

    /// The copy fallback puts the jar and its record into the other
    /// instance: still switched off, still the same project, no pack flag.
    #[test]
    fn copy_across_keeps_the_record() {
        let tmp = std::env::temp_dir().join(format!("hopper-same-in-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let (a_root, b_root) = (tmp.join("a"), tmp.join("b"));
        for r in [&a_root, &b_root] {
            std::fs::create_dir_all(r.join("mods")).unwrap();
        }
        let rec = Addon {
            project_id: 42,
            file_name: "cool-1.0.jar".into(),
            name: "Cool".into(),
            enabled: false,
            from_pack: true,
            locked: true,
            class_id: cf::CLASS_MODS,
            ..Default::default()
        };
        std::fs::write(a_root.join("mods/cool-1.0.jar.disabled"), b"jar").unwrap();
        let from = Instance { root: a_root, name: "A".into(), addons: vec![rec.clone()], ..Default::default() };
        let into = Instance { root: b_root.clone(), name: "B".into(), ..Default::default() };
        into.save().unwrap();
        let line = copy_across(&from, &rec, &into).unwrap();
        assert_eq!(line, "Copied Cool to B");
        assert!(b_root.join("mods/cool-1.0.jar.disabled").is_file());
        let back = crate::instances::load(&b_root).unwrap();
        let got = back.addon_by_file("cool-1.0.jar").expect("record");
        assert_eq!(got.project_id, 42);
        assert!(!got.enabled && !got.from_pack && !got.locked);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn installed_as_matches_across_sites() {
        let inst = Instance {
            addons: vec![Addon {
                project_id: 1,
                name: "Just Enough Items (JEI)".into(),
                page: "https://www.curseforge.com/minecraft/mc-mods/jei".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let same = cf::Mod {
            id: 1,
            ..Default::default()
        };
        assert_eq!(installed_as(&inst, &same), Some("CurseForge"));
        let by_slug = cf::Mod {
            id: 99,
            slug: "JEI".into(),
            ..Default::default()
        };
        assert_eq!(installed_as(&inst, &by_slug), Some("CurseForge"));
        let other = cf::Mod {
            id: 5,
            name: "Sodium".into(),
            ..Default::default()
        };
        assert_eq!(installed_as(&inst, &other), None);
        // The same name, spaced and cased differently, matches too.
        let by_name = cf::Mod {
            id: 98,
            name: "just enough items jei".into(),
            ..Default::default()
        };
        assert_eq!(installed_as(&inst, &by_name), Some("CurseForge"));
        let near = cf::Mod {
            id: 97,
            name: "Just Enough Items".into(),
            ..Default::default()
        };
        assert_eq!(installed_as(&inst, &near), None);
    }

    #[test]
    fn finds_a_packs_server_files() {
        let file = |id: u64, sp: Option<u64>, date: &str| cf::File {
            id,
            server_pack_file_id: sp,
            file_date: date.into(),
            ..Default::default()
        };
        let mut m = cf::Mod {
            id: 7,
            main_file_id: 2,
            latest_files: vec![file(1, Some(11), "2026-01"), file(2, Some(22), "2026-02")],
            ..Default::default()
        };
        let s = curse_server_files(&m).unwrap();
        assert_eq!((s.project, s.pack_file, s.server_file), (7, 2, 22));
        // The main file has none: the newest that does.
        m.latest_files[1].server_pack_file_id = None;
        m.latest_files.push(file(3, Some(33), "2025-12"));
        assert_eq!(curse_server_files(&m).unwrap().server_file, 11);
        m.latest_files.iter_mut().for_each(|f| f.server_pack_file_id = Some(0));
        assert!(curse_server_files(&m).is_none());

        use crate::modrinth::{Version, VersionFile};
        let vf = |name: &str, primary: bool| VersionFile {
            url: format!("https://cdn/{name}"),
            filename: name.into(),
            primary,
            size: 5,
            hashes: [("sha1".to_string(), "ab".to_string())].into(),
        };
        let mut v = Version {
            id: "ver".into(),
            project_id: "proj".into(),
            files: vec![vf("Pack 1.0.mrpack", true)],
            ..Default::default()
        };
        assert!(modrinth_server_files(&v).is_none());
        v.files.push(vf("Pack-1.0-Server.zip", false));
        let s = modrinth_server_files(&v).unwrap();
        let f = s.file.unwrap();
        assert_eq!(f.file_name, "Pack-1.0-Server.zip");
        assert_eq!(f.download_url.as_deref(), Some("https://cdn/Pack-1.0-Server.zip"));
        assert_eq!(f.sha1().as_deref(), Some("ab"));
        assert_eq!(s.project, crate::modrinth::num_id("proj"));
    }

    /// Network: a Modrinth pack's server zip and a CurseForge server pack
    /// both resolve to files that download.
    #[test]
    #[ignore]
    fn real_server_files_resolve() {
        let mr = crate::modrinth::num_id("VUmd23oG"); // Create Live 5
        let s = modrinth_latest_server_files(mr).unwrap().expect("Create Live 5 has a server zip");
        let f = server_zip(&s).unwrap();
        assert!(f.file_name.to_lowercase().contains("server"), "{}", f.file_name);
        assert!(f.file_length > 0 && f.sha1().is_some());
        let m = cf::get_mod(925200).unwrap(); // ATM10
        let files = cf::files(m.id, "", Loader::Any).unwrap();
        let s = curse_server_files_in(m.id, m.main_file_id, &files).expect("ATM10 has server packs");
        let f = server_zip(&s).unwrap();
        assert!(f.is_server_pack == Some(true) || f.file_name.to_lowercase().contains("server"));
        assert!(cf::download_url(&f).is_ok());
        let dir = std::env::temp_dir().join(format!("hopper-sf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = modrinth_latest_server_files(mr).unwrap().unwrap();
        let dest = dir.join("server.zip");
        download_server_files(&s, &dest, &crate::jobs::Jobs::default().start("test")).unwrap();
        assert_eq!(std::fs::metadata(&dest).unwrap().len(), s.file.unwrap().file_length);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn counts_read_short() {
        assert_eq!(human_count(950.0), "950");
        assert_eq!(human_count(12_300.0), "12.3K");
        assert_eq!(human_count(4_500_000.0), "4.5M");
    }
}
