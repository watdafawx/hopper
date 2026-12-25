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
    /// "Install for me only": the mod and what it brings along stay out of
    /// friends sync ([`crate::install::install_with`]). Mods only.
    pub only_here: bool,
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
        .ok_or_else(|| anyhow::anyhow!("pick an instance to install into"))?;
    let had: std::collections::HashSet<String> = inst.addons.iter().map(|a| a.file_name.clone()).collect();
    let (line, added) = place_into(m, file, browsing, &mut inst, place.dest, place.only_here, job)?;
    // The mods it needed came along without being asked for: say so once
    // it's done, with Undo for all of them together.
    let files: Vec<String> = inst.addons.iter().filter(|a| !had.contains(&a.file_name)).map(|a| a.file_name.clone()).collect();
    if added > 0
        && let Some(text) = installed_with_needs(&m.name, added.max(files.len()))
    {
        job.toast(text, format!("{} didn't install", m.name));
        job.toast_undo(inst.root.clone(), files);
    }
    Ok((inst.root.clone(), line))
}

/// Puts one project that isn't a modpack into `inst`. Returns what happened
/// and, for mods, packs and shaders, how many went in with what they needed
/// (0 for worlds and data packs, which aren't tracked).
fn place_into(
    m: &cf::Mod,
    file: Option<cf::File>,
    browsing: u32,
    inst: &mut Instance,
    dest: Option<PathBuf>,
    only_here: bool,
    job: &Job,
) -> anyhow::Result<(String, usize)> {
    let class = m.class_id.unwrap_or(browsing);
    // Resource packs headed for a loader folder (Paxi…) skip tracking.
    let global_rp = class == cf::CLASS_RESOURCE_PACKS
        && dest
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
    let mut count = 0;
    let line = if class == cf::CLASS_WORLDS {
        let f = pick(inst)?;
        let dir = instance_ops::install_world(inst, m, &f, job)?;
        format!(
            "Added world {}",
            dir.file_name().unwrap_or_default().to_string_lossy()
        )
    } else if class == cf::CLASS_DATAPACKS || global_rp {
        let dir = dest.ok_or_else(|| {
            anyhow::anyhow!(
                "pick where data packs go: {} has no world or global data pack folder yet",
                inst.name
            )
        })?;
        let f = pick(inst)?;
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
            None => install::best_file(m.id, m.class_id, inst)?.ok_or_else(|| {
                anyhow::anyhow!("{} has no file for {} {}", m.name, inst.game_version, inst.loader)
            })?,
        };
        let added = install::install_with(inst, m, &f, only_here, job)?;
        count = added.len();
        format!("Added {}", added.join(", "))
    };
    Ok((line, count))
}

/// What installing several projects picked together did.
pub struct Bulk {
    /// "Installed 3 mods and 2 they need."
    pub title: String,
    /// The ones that didn't install and why, or empty.
    pub body: String,
    /// Files added to the mods folder, for one Undo of all of them.
    pub files: Vec<String>,
}

/// What to call `n` projects of these classes: "3 mods", "2 shaders".
pub fn count_noun(classes: &[u32], n: usize) -> String {
    let same = classes.first().copied().filter(|c| classes.iter().all(|x| x == c));
    let noun = match same {
        Some(cf::CLASS_MODS) => "mod",
        Some(cf::CLASS_RESOURCE_PACKS) => "resource pack",
        Some(cf::CLASS_SHADERS) => "shader",
        Some(cf::CLASS_DATAPACKS) => "data pack",
        Some(cf::CLASS_WORLDS) => "world",
        _ => "project",
    };
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

/// Installs several projects (no modpacks) into `inst`, each with its data
/// pack folder, the way [`install_project`] does one. One that fails doesn't
/// stop the rest. The job gets one toast, with one Undo for the mods added.
pub fn install_projects(items: &[(cf::Mod, Option<PathBuf>)], browsing: u32, mut inst: Instance, job: &Job) -> anyhow::Result<Bulk> {
    let _row = crate::actor::ensure_batch(&inst.root, crate::actor::Who::you());
    let classes: Vec<u32> = items.iter().map(|(m, _)| m.class_id.unwrap_or(browsing)).collect();
    let had: std::collections::HashSet<String> = inst.addons.iter().map(|a| a.file_name.clone()).collect();
    // Counted by what was picked: what they need isn't known yet.
    job.expect(items.len(), crate::jobs::Unit::Mods, 0);
    let (mut done, mut failed) = (0, Vec::new());
    for (m, dest) in items {
        if job.is_cancelled() {
            break;
        }
        // An earlier pick needed it: it's in already. A data pack isn't the
        // mod of the same project.
        if m.class_id != Some(cf::CLASS_DATAPACKS) && installed_addon(&inst, m).is_some() {
            done += 1;
            job.file_done(0);
            continue;
        }
        job.detail(format!("Adding {}", m.name));
        match place_into(m, None, browsing, &mut inst, dest.clone(), false, job) {
            Ok(_) => {
                done += 1;
                job.file_done(0);
            }
            Err(e) => {
                job.note(format!("{}: {e:#}", m.name));
                failed.push(format!("{}: {}", m.name, crate::plain_error::plain(&format!("{e:#}"))));
                job.file_failed();
            }
        }
    }
    let files: Vec<String> = inst.addons.iter().filter(|a| !had.contains(&a.file_name)).map(|a| a.file_name.clone()).collect();
    let total = count_noun(&classes, items.len());
    let body = failed.join(". ");
    if done == 0 && !failed.is_empty() {
        job.toast("", format!("{total} didn't install"));
        anyhow::bail!("{body}");
    }
    let needed = files.len().saturating_sub(done);
    let title = if !failed.is_empty() {
        format!("Installed {done} of {total}")
    } else if needed > 0 {
        let they = if needed == 1 { "1 more they need".to_string() } else { format!("{needed} more they need") };
        format!("Installed {total} and {they}.")
    } else {
        format!("Installed {total}.")
    };
    job.toast(title.clone(), format!("{total} didn't install"));
    if !body.is_empty() {
        job.toast_body(body.clone(), None);
    }
    if !files.is_empty() {
        job.toast_undo(inst.root.clone(), files.clone());
    }
    Ok(Bulk { title, body, files })
}

/// What the toast after an install says when `total` mods came in (the one
/// asked for and the ones it needs): "Installed Sodium and 3 it needs."
/// `None` when nothing else came along, as the row already shows Installed.
pub fn installed_with_needs(name: &str, total: usize) -> Option<String> {
    match total {
        0 | 1 => None,
        n => Some(format!("Installed {name} and {} it needs.", n - 1)),
    }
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
        let place = Placement { instances_root: Path::new(""), target: Some(into.clone()), dest: None, only_here: false };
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

/// [`fits`] for several mods at once: one row per file, one answer per game.
pub fn fits_many(from: &Instance, files: &[String], targets: &[Instance], net: bool) -> Vec<Vec<Option<Fit>>> {
    files.iter().map(|f| fits(from, f, targets, net)).collect()
}

/// What a batch does in one game: who goes in, and who is left out and why.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// Mods to add (names).
    pub go: Vec<String>,
    /// Mods the game has already.
    pub already: Vec<String>,
    /// No file for the game's Minecraft.
    pub no_version: Vec<String>,
    /// Files for its Minecraft, none for its loader.
    pub no_loader: Vec<String>,
}

impl Plan {
    /// Sorts `(name, answer)` pairs; a mod that couldn't be checked goes in
    /// (installing it says what's wrong, as before).
    pub fn of(items: &[(String, Fit)]) -> Plan {
        let mut p = Plan::default();
        for (name, fit) in items {
            match fit {
                Fit::Fits | Fit::Unknown => p.go.push(name.clone()),
                Fit::Already => p.already.push(name.clone()),
                Fit::NoVersion(_) => p.no_version.push(name.clone()),
                Fit::NoLoader(_) => p.no_loader.push(name.clone()),
            }
        }
        p
    }

    /// How a game reads in the menu for `total` mods: how many go in, and
    /// the line under its name ("5 of 8 fit", or why none do).
    pub fn note(&self, total: usize, into: &Instance) -> String {
        let ok = self.go.len();
        if total == 1 {
            return String::new();
        }
        if ok == total {
            return format!("All {total} fit");
        }
        if ok > 0 {
            return format!("{ok} of {total} fit");
        }
        if self.already.len() == total {
            return format!("All already in {}", into.name);
        }
        // Some are there already and the rest have no file: say there is nothing
        // new to add rather than blaming only the version.
        if !self.already.is_empty() {
            return format!("Nothing new fits ({} already in {})", self.already.len(), into.name);
        }
        if !self.no_version.is_empty() && self.no_loader.is_empty() {
            return format!("No version for Minecraft {}", into.game_version);
        }
        if !self.no_loader.is_empty() && self.no_version.is_empty() {
            return format!("No {} version", install::loader_of(into).name());
        }
        format!("None of {total} fit")
    }

    /// The one line after a batch: what went in and who stayed out.
    /// `failed`: mods that fit but couldn't be added.
    pub fn summary(&self, into: &Instance, added: usize, failed: &[String]) -> String {
        let mut parts = vec![format!("Added {added} to {}.", into.name)];
        let rest = self.left_out(into, failed);
        if !rest.is_empty() {
            parts.push(rest);
        }
        parts.join(" ")
    }

    /// Who stayed out and why, in plain words, names cut after
    /// [`NAMES_SHOWN`]: "3 have no version for 1.21.1 NeoForge: A, B, C.
    /// 2 were already there: D, E." Empty when nobody stayed out.
    pub fn left_out(&self, into: &Instance, failed: &[String]) -> String {
        let game = format!("{} {}", into.game_version, install::loader_of(into).name());
        let mut parts = Vec::new();
        let mut left = |names: &[String], what: String| {
            if !names.is_empty() {
                parts.push(format!("{} {what}: {}.", names.len(), names_line(names)));
            }
        };
        let have = |n: usize| if n == 1 { "has" } else { "have" };
        left(&self.no_version, format!("{} no version for {game}", have(self.no_version.len())));
        left(&self.no_loader, format!("{} no version for {game}", have(self.no_loader.len())));
        left(&self.already, format!("{} already there", if self.already.len() == 1 { "was" } else { "were" }));
        left(failed, "couldn't be added".into());
        parts.join(" ")
    }

    /// The toast after a batch: "Installed 5 in Neo" over the left-out line.
    /// `added` counts every file that came in, the mods it needed included
    /// (`needed` of them, said once so the count isn't a surprise).
    pub fn toast(&self, into: &Instance, added: usize, needed: usize, failed: &[String]) -> (String, String) {
        let title = format!("Installed {added} in {}", into.name);
        let mut body = Vec::new();
        if needed > 0 {
            body.push(format!("{needed} of them {} needed by the others.", if needed == 1 { "is" } else { "are" }));
        }
        let rest = self.left_out(into, failed);
        if !rest.is_empty() {
            body.push(rest);
        }
        (title, body.join(" "))
    }
}

/// How many names a sentence lists before "and N more".
pub const NAMES_SHOWN: usize = 3;

/// "A, B, C" or, past [`NAMES_SHOWN`], "A, B, C and 2 more".
pub fn names_line(names: &[String]) -> String {
    let shown = names.iter().take(NAMES_SHOWN).cloned().collect::<Vec<_>>().join(", ");
    match names.len().saturating_sub(NAMES_SHOWN) {
        0 => shown,
        n => format!("{shown} and {n} more"),
    }
}

/// Puts each of `files` of `from` into `into`, each as the file made for
/// `into`'s own Minecraft and loader (see [`install_same`]). Mods with no
/// such file, or already there, are skipped; the one-line result says so.
/// An error only when nothing could be added.
pub fn install_many(from: &Instance, files: &[String], into: &Instance, allow_sources: bool, job: &Job) -> anyhow::Result<String> {
    let fit = fits_many(from, files, std::slice::from_ref(into), true);
    let items: Vec<(String, Fit)> = files
        .iter()
        .zip(&fit)
        .map(|(f, r)| (from.addon_by_file(f).map_or(f.clone(), |a| a.name.clone()), r[0].clone().unwrap_or(Fit::Unknown)))
        .collect();
    let plan = Plan::of(&items);
    let (mut added, mut failed) = (0, Vec::new());
    let mut now = into.clone();
    // What the instance had, so the toast counts and can undo everything the
    // batch brought in, the mods they needed included.
    let had: std::collections::HashSet<String> = into.addons.iter().map(|a| a.file_name.clone()).collect();
    for (n, (f, (name, fit))) in files.iter().zip(&items).enumerate() {
        if !fit.can_install() {
            continue;
        }
        job.detail(format!("{name} ({} of {})", n + 1, files.len()));
        job.counted(n, files.len(), crate::jobs::Unit::Mods);
        // Each install saves its own copy of the instance: the next one starts
        // from what the last one wrote, or it would undo it.
        crate::instances::reload(&mut now);
        match install_same(from, f, &now, allow_sources, job) {
            Ok(_) => added += 1,
            Err(e) => {
                job.note(format!("{name}: {e:#}"));
                failed.push(name.clone());
            }
        }
    }
    let line = plan.summary(into, added, &failed);
    anyhow::ensure!(added > 0, "{line}");
    crate::instances::reload(&mut now);
    let came: Vec<String> = now.addons.iter().filter(|a| !had.contains(&a.file_name)).map(|a| a.file_name.clone()).collect();
    // One toast for the batch (the per-mod ones from each install are
    // replaced), with one Undo for every file that came.
    let total = came.len().max(added);
    let (title, body) = plan.toast(into, total, total.saturating_sub(added), &failed);
    job.toast(title, format!("{} didn't install", into.name));
    job.toast_body(body, Some(into.root.clone()));
    job.toast_undo(into.root.clone(), came);
    Ok(line)
}

/// The newest file of `files` (any Minecraft) that `into` can run: made for
/// its Minecraft and, for mods, its loader. The pick [`install_project`]
/// makes for the game, so a mod with files for both 1.20.1 Forge and
/// 1.21.1 NeoForge puts the right one in each.
pub fn file_for<'a>(files: &'a [cf::File], class_id: u32, into: &Instance) -> Option<&'a cf::File> {
    let loader = if class_id == cf::CLASS_MODS { install::loader_of(into) } else { Loader::Any };
    let ours: Vec<cf::File> = files.iter().filter(|f| f.fits(&into.game_version, loader)).cloned().collect();
    install::pick_best(&ours, &into.game_version).and_then(|b| files.iter().find(|f| f.id == b.id && f.file_name == b.file_name))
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
/// Resource packs and shaders count when their file sits in the instance's
/// pack folders, also with no record of it (see [`LooseFiles`]).
pub fn installed_as(inst: &Instance, m: &cf::Mod) -> Option<&'static str> {
    installed_addon(inst, m)
        .map(|a| {
            if a.mr_project.is_empty() {
                "CurseForge"
            } else {
                "Modrinth"
            }
        })
        .or_else(|| {
            // Mods and modpacks are always recorded: skip the folder look.
            let loose = !matches!(m.class_id, Some(cf::CLASS_MODS | cf::CLASS_MODPACKS));
            (loose && loose_files(inst).has(m)).then(|| if m.modrinth.is_some() { "Modrinth" } else { "CurseForge" })
        })
}

/// Pack files in an instance's pack folders: its own `resourcepacks` and
/// `shaderpacks`, and the folders that load packs into every world (Paxi,
/// OpenLoader, Global Packs). Those keep no record in the instance, so a
/// pack dropped in by hand, by a friend's sync or by another launcher is
/// only known by its file. A world's own `datapacks` don't count: a data
/// pack in one world can still go into another.
#[derive(Clone, Debug, Default)]
pub struct LooseFiles {
    /// Projects the pack lookup found the files to be (`pack_ident`).
    pub projects: std::collections::HashSet<u64>,
    /// File names on disk, without `.disabled`.
    pub names: std::collections::HashSet<String>,
    /// The project the lookup found each file to be (its id, slug and
    /// name): the other site's copy of a project has another id.
    pub by_project: HashMap<PathBuf, LooseProject>,
    /// Every pack file, as it is on disk (maybe `.disabled`).
    pub paths: Vec<PathBuf>,
}

/// A project the pack lookup found a file to be.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LooseProject {
    pub id: u64,
    pub slug: String,
    pub name: String,
}

impl LooseProject {
    pub fn of(m: &cf::Mod) -> Self {
        Self { id: m.id, slug: m.slug.clone(), name: m.name.clone() }
    }

    /// Whether `m` is this project: the same id, or the same project on the
    /// other site (matched by slug or name, as [`installed_addon`] does).
    pub fn is(&self, m: &cf::Mod) -> bool {
        let squash = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
        (m.id != 0 && self.id == m.id)
            || (!m.slug.is_empty() && self.slug.eq_ignore_ascii_case(&m.slug))
            || (!self.name.is_empty() && squash(&self.name) == squash(&m.name))
    }
}

impl LooseFiles {
    /// The files that are `m`: the ones the lookup found to be it, or named
    /// as one of its files. Several when a pack sits in more than one folder.
    pub fn files_of(&self, m: &cf::Mod) -> Vec<PathBuf> {
        let named: Vec<&str> = m
            .latest_files
            .iter()
            .map(|f| f.file_name.as_str())
            .chain(m.latest_files_indexes.iter().map(|f| f.filename.as_str()))
            .filter(|n| !n.is_empty())
            .collect();
        self.paths
            .iter()
            .filter(|p| {
                let on_disk = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let name = on_disk.strip_suffix(".disabled").unwrap_or(&on_disk);
                self.by_project.get(*p).is_some_and(|l| l.is(m)) || named.contains(&name)
            })
            .cloned()
            .collect()
    }

    /// Whether one of the files is `m`: found to be it by the pack lookup
    /// (on either site), or named as one of its files (the name the site
    /// gives the download).
    pub fn has(&self, m: &cf::Mod) -> bool {
        (m.id != 0 && self.projects.contains(&m.id))
            || self.by_project.values().any(|l| l.is(m))
            || (!self.names.is_empty()
                && m.latest_files
                    .iter()
                    .map(|f| f.file_name.as_str())
                    .chain(m.latest_files_indexes.iter().map(|f| f.filename.as_str()))
                    .any(|n| !n.is_empty() && self.names.contains(n)))
    }
}

/// The pack folders [`LooseFiles`] reads, relative to the instance.
fn loose_dirs() -> impl Iterator<Item = &'static str> {
    ["resourcepacks", "shaderpacks"].into_iter().chain(
        instance_ops::GLOBAL_RESOURCEPACK_DIRS
            .iter()
            .chain(instance_ops::GLOBAL_DATAPACK_DIRS)
            .map(|(d, _, _)| *d),
    )
}

/// The pack files Browse looks up when it opens for `class` (resource packs
/// or shaders): that type's own folders and the global loaders' ones, with
/// Hopper's working copies left out. Mods and the rest keep a record, so
/// there is nothing to look up for them.
pub fn loose_pack_paths(inst: &Instance, class: u32) -> Vec<PathBuf> {
    if inst.root.as_os_str().is_empty() {
        return Vec::new();
    }
    let dirs: Vec<&str> = match class {
        cf::CLASS_RESOURCE_PACKS => ["resourcepacks"]
            .into_iter()
            .chain(instance_ops::GLOBAL_RESOURCEPACK_DIRS.iter().map(|(d, _, _)| *d))
            .collect(),
        cf::CLASS_SHADERS => vec!["shaderpacks"],
        _ => return Vec::new(),
    };
    dirs.into_iter()
        .flat_map(|d| instance_ops::datapacks(&inst.root.join(d)))
        .filter(|p| !p.file_name().is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().starts_with(".hopper-")))
        .collect()
}

/// Reads `inst`'s [`LooseFiles`], asking `project_of` which project each
/// file is (`None`: not known).
pub fn read_loose_files(inst: &Instance, project_of: impl Fn(&Path) -> Option<LooseProject>) -> LooseFiles {
    let mut out = LooseFiles::default();
    // No folder (a test's bare instance): never the working directory's.
    if inst.root.as_os_str().is_empty() {
        return out;
    }
    for dir in loose_dirs() {
        for p in instance_ops::datapacks(&inst.root.join(dir)) {
            let Some(name) = p.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
            // Hopper's own working copies (backups, staging) aren't content.
            if name.to_ascii_lowercase().starts_with(".hopper-") {
                continue;
            }
            if let Some(l) = project_of(&p) {
                out.projects.insert(l.id);
                out.by_project.insert(p.clone(), l);
            }
            out.paths.push(p.clone());
            out.names.insert(name.strip_suffix(".disabled").unwrap_or(&name).to_string());
        }
    }
    out
}

/// `inst`'s [`LooseFiles`], with the projects the pack lookup remembers.
/// Read again at most every two seconds: the panels ask this every frame,
/// and a pack added or found meanwhile shows up a moment later.
pub fn loose_files(inst: &Instance) -> std::sync::Arc<LooseFiles> {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    type Memo = HashMap<PathBuf, (Instant, Arc<LooseFiles>)>;
    static MEMO: Mutex<Option<Memo>> = Mutex::new(None);
    const FRESH: Duration = Duration::from_secs(2);
    if inst.root.as_os_str().is_empty() {
        return Arc::default();
    }
    if let Ok(g) = MEMO.lock()
        && let Some((at, f)) = g.as_ref().and_then(|m| m.get(&inst.root))
        && at.elapsed() < FRESH
    {
        return f.clone();
    }
    // Read outside the lock: another instance's panel needn't wait.
    let cache = crate::pack_ident::cache();
    let f = Arc::new(read_loose_files(inst, |p| cache.known_match(p).map(|m| LooseProject::of(&m.project))));
    if let Ok(mut g) = MEMO.lock() {
        g.get_or_insert_with(HashMap::new).insert(inst.root.clone(), (Instant::now(), f.clone()));
    }
    f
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

/// What the install lookup says when no file of a project fits the instance.
/// Matched by [`peek_install_state`] to word it with the Minecraft version
/// and loader that were needed.
pub const NO_FILE: &str = "no file for this version";

/// Where a project panel's install lookup stands (see `Browse::want_plan`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PlanLoad<'a> {
    /// Not asked yet (the instance or its mod count changed under the panel).
    Missing,
    Loading,
    Failed(&'a str),
    Ready,
}

/// What a project panel's install row says. One row, always there for an
/// installable project, whatever opened the panel (a list row, a link in a
/// description, a dependency, Back or Forward) and whatever type the page
/// behind it lists.
#[derive(Clone, Debug, PartialEq)]
pub enum PeekInstall {
    /// No instance to install into.
    PickInstance,
    /// In the instance already; `update`: a newer file fits.
    Installed { update: bool },
    /// Working out the file and what it needs.
    Checking,
    /// No file of the project fits the instance. `loader` is `None` for
    /// types that ignore it (resource packs, shaders).
    NoFile { mc: String, loader: Option<&'static str> },
    /// The lookup failed for another reason (the text to show).
    Failed(String),
    Ready,
}

/// Decides the install row of the panel of `m` for `target`. It follows the
/// panel's own project (`class`: its type, not the one the list behind it
/// shows): a mod is matched on the instance's Minecraft version and loader,
/// a resource pack on the version alone.
pub fn peek_install_state(
    m: &cf::Mod,
    class: u32,
    target: Option<&Instance>,
    plan: PlanLoad,
    update: bool,
) -> PeekInstall {
    let Some(t) = target else { return PeekInstall::PickInstance };
    if installed_as(t, m).is_some() {
        return PeekInstall::Installed { update };
    }
    match plan {
        PlanLoad::Missing | PlanLoad::Loading => PeekInstall::Checking,
        PlanLoad::Ready => PeekInstall::Ready,
        PlanLoad::Failed(e) if e == NO_FILE => PeekInstall::NoFile {
            mc: t.game_version.clone(),
            loader: (class == cf::CLASS_MODS).then(|| install::loader_of(t).name()),
        },
        PlanLoad::Failed(e) => PeekInstall::Failed(e.to_string()),
    }
}

/// "No file for Minecraft 1.21.1 on NeoForge".
pub fn no_file_text(mc: &str, loader: Option<&str>) -> String {
    match loader {
        Some(l) if !matches!(l, "Any loader") => format!("No file for Minecraft {mc} on {l}"),
        _ => format!("No file for Minecraft {mc}"),
    }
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

    #[test]
    fn picked_together_are_named_by_their_kind() {
        assert_eq!(count_noun(&[cf::CLASS_MODS, cf::CLASS_MODS], 2), "2 mods");
        assert_eq!(count_noun(&[cf::CLASS_SHADERS], 1), "1 shader");
        assert_eq!(count_noun(&[cf::CLASS_MODS, cf::CLASS_DATAPACKS], 2), "2 projects");
    }

    #[test]
    fn the_install_toast_counts_what_came_along() {
        assert_eq!(installed_with_needs("Sodium", 0), None);
        assert_eq!(installed_with_needs("Sodium", 1), None);
        assert_eq!(installed_with_needs("Sodium", 2).as_deref(), Some("Installed Sodium and 1 it needs."));
        assert_eq!(installed_with_needs("Create", 5).as_deref(), Some("Installed Create and 4 it needs."));
    }

    fn game(name: &str, mc: &str, loader: &str) -> Instance {
        Instance { name: name.into(), game_version: mc.into(), loader: loader.into(), ..Default::default() }
    }

    /// The panel's install row always says something for an installable
    /// project: also for a mod opened from a resource pack's page, when the
    /// list behind shows another type.
    #[test]
    fn peek_install_row_has_a_state_for_every_case() {
        let m = cf::Mod { id: 7, name: "ConnectedTexturesMod".into(), ..Default::default() };
        let atm = game("ATM10", "1.21.1", "neoforge-21.1.256");
        let mods = cf::CLASS_MODS;
        let packs = cf::CLASS_RESOURCE_PACKS;
        let st = |class, t: Option<&Instance>, plan, up| peek_install_state(&m, class, t, plan, up);

        assert_eq!(st(mods, None, PlanLoad::Ready, false), PeekInstall::PickInstance);
        // Not asked yet (the instance changed under the panel): still a row.
        assert_eq!(st(mods, Some(&atm), PlanLoad::Missing, false), PeekInstall::Checking);
        assert_eq!(st(mods, Some(&atm), PlanLoad::Loading, false), PeekInstall::Checking);
        assert_eq!(st(mods, Some(&atm), PlanLoad::Ready, false), PeekInstall::Ready);
        // A mod names its loader; a resource pack doesn't have one.
        assert_eq!(
            st(mods, Some(&atm), PlanLoad::Failed(NO_FILE), false),
            PeekInstall::NoFile { mc: "1.21.1".into(), loader: Some("NeoForge") }
        );
        assert_eq!(
            st(packs, Some(&atm), PlanLoad::Failed(NO_FILE), false),
            PeekInstall::NoFile { mc: "1.21.1".into(), loader: None }
        );
        assert_eq!(
            st(mods, Some(&atm), PlanLoad::Failed("offline"), false),
            PeekInstall::Failed("offline".into())
        );
        // In the instance: Installed, or Update when a newer file fits.
        let has = Instance { addons: vec![Addon { project_id: 7, ..Default::default() }], ..atm.clone() };
        assert_eq!(st(mods, Some(&has), PlanLoad::Missing, false), PeekInstall::Installed { update: false });
        assert_eq!(st(mods, Some(&has), PlanLoad::Missing, true), PeekInstall::Installed { update: true });
    }

    /// A resource pack dropped into the folder by hand (no record in the
    /// instance) is installed: found by the pack lookup, or named as one of
    /// the project's files, switched on or off. Hopper's own copies, a
    /// world's data packs and other projects don't count.
    #[test]
    fn loose_pack_files_count_as_installed() {
        let root = std::env::temp_dir().join(format!("hopper-loose-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["resourcepacks", "shaderpacks", "config/paxi/datapacks", "saves/W/datapacks"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let put = |rel: &str| std::fs::write(root.join(rel), b"x").unwrap();
        put("resourcepacks/Connected-Paths 1.21-1.21.3 v3.1.1.zip");
        put("resourcepacks/Fresh Moves.zip.disabled");
        put("resourcepacks/.hopper-old-Other.zip");
        put("shaderpacks/ComplementaryReimagined_r5.4.zip");
        put("config/paxi/datapacks/Terralith.zip");
        put("saves/W/datapacks/Incendium.zip");
        let inst = Instance { root: root.clone(), game_version: "1.21.1".into(), ..Default::default() };
        // The pack lookup knows the first file as project 42; nothing else.
        let loose = read_loose_files(&inst, |p| {
            p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("Connected-Paths")).then(|| LooseProject { id: 42, ..Default::default() })
        });
        let _ = std::fs::remove_dir_all(&root);

        let named = |id: u64, file: &str| cf::Mod {
            id,
            class_id: Some(cf::CLASS_RESOURCE_PACKS),
            latest_files_indexes: vec![cf::FileIndex { filename: file.into(), ..Default::default() }],
            ..Default::default()
        };
        // By project, whatever the file is called now.
        assert!(loose.has(&named(42, "Connected-Paths 1.21.4 v3.2.zip")));
        // By file name: switched off, a shader, a pack in Paxi's folder.
        assert!(loose.has(&named(1, "Fresh Moves.zip")));
        assert!(loose.has(&named(2, "ComplementaryReimagined_r5.4.zip")));
        assert!(loose.has(&named(3, "Terralith.zip")));
        // Not content, a world's own data pack, or not there at all.
        assert!(!loose.has(&named(4, ".hopper-old-Other.zip")));
        assert!(!loose.has(&named(5, "Other.zip")));
        assert!(!loose.has(&named(6, "Incendium.zip")));
        assert!(!loose.has(&named(7, "Something else.zip")));
        assert!(!loose.has(&named(0, "")));
        // A bare instance (no folder) never reads the working directory.
        assert!(read_loose_files(&Instance::default(), |_| Some(LooseProject { id: 42, ..Default::default() })).projects.is_empty());
    }

    /// What Browse looks up when it opens for a pack type: that type's
    /// folders only (resource packs: the instance's and the global loaders'),
    /// Hopper's own working copies left out, switched-off files included.
    #[test]
    fn loose_pack_paths_are_the_types_folders() {
        let root = std::env::temp_dir().join(format!("hopper-loose-paths-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (dir, file) in [
            ("resourcepacks", "A.zip"),
            ("resourcepacks", "B.zip.disabled"),
            ("resourcepacks", ".hopper-staging.zip"),
            ("config/paxi/resourcepacks", "P.zip"),
            ("shaderpacks", "S.zip"),
            ("config/paxi/datapacks", "D.zip"),
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join(file), b"x").unwrap();
        }
        let inst = Instance { root: root.clone(), ..Default::default() };
        let names = |class: u32| {
            let mut v: Vec<String> = loose_pack_paths(&inst, class)
                .iter()
                .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
                .collect();
            v.sort();
            v
        };
        let (res, shaders, mods) = (names(cf::CLASS_RESOURCE_PACKS), names(cf::CLASS_SHADERS), names(cf::CLASS_MODS));
        let none = loose_pack_paths(&Instance::default(), cf::CLASS_RESOURCE_PACKS);
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(res, ["A.zip", "B.zip.disabled", "P.zip"]);
        assert_eq!(shaders, ["S.zip"]);
        assert!(mods.is_empty(), "mods are recorded: nothing to look up");
        assert!(none.is_empty(), "a bare instance never reads the working directory");
    }

    /// The files a project is in the pack folders: found by the lookup or
    /// named as one of its files, switched on or off; no others.
    #[test]
    fn loose_files_of_a_project() {
        let root = std::env::temp_dir().join(format!("hopper-loose-of-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("resourcepacks")).unwrap();
        for f in ["Found.zip.disabled", "Named.zip", "Other.zip"] {
            std::fs::write(root.join("resourcepacks").join(f), b"x").unwrap();
        }
        let inst = Instance { root: root.clone(), ..Default::default() };
        let loose = read_loose_files(&inst, |p| {
            p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("Found")).then(|| LooseProject { id: 9, slug: "found-pack".into(), name: "Found Pack".into() })
        });
        let _ = std::fs::remove_dir_all(&root);
        let m = |id: u64, file: &str| cf::Mod {
            id,
            latest_files_indexes: vec![cf::FileIndex { filename: file.into(), ..Default::default() }],
            ..Default::default()
        };
        let names = |v: Vec<PathBuf>| v.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>();
        assert_eq!(names(loose.files_of(&m(9, "x.zip"))), ["Found.zip.disabled"]);
        assert_eq!(names(loose.files_of(&m(1, "Named.zip"))), ["Named.zip"]);
        assert!(loose.files_of(&m(2, "Nope.zip")).is_empty());
        assert!(loose.files_of(&m(0, "")).is_empty());
        // The same project on the other site has another id: matched by slug or name.
        let other = |slug: &str, name: &str| cf::Mod { id: 77, slug: slug.into(), name: name.into(), ..Default::default() };
        assert_eq!(names(loose.files_of(&other("found-pack", "x"))), ["Found.zip.disabled"]);
        assert_eq!(names(loose.files_of(&other("y", "Found  Pack!"))), ["Found.zip.disabled"]);
        assert!(loose.has(&other("found-pack", "x")));
        assert!(loose.files_of(&other("another", "Another")).is_empty());
    }

    /// The panel says Installed for a resource pack whose file is in the
    /// instance's folder though the instance has no record of it.
    #[test]
    fn peek_says_installed_for_an_unrecorded_pack_file() {
        let root = std::env::temp_dir().join(format!("hopper-loose-peek-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("resourcepacks")).unwrap();
        std::fs::write(root.join("resourcepacks/Connected-Paths v3.1.1.zip"), b"x").unwrap();
        let inst = Instance { root: root.clone(), game_version: "1.21.1".into(), ..Default::default() };
        let m = cf::Mod {
            id: 999_001,
            name: "Connected Paths".into(),
            class_id: Some(cf::CLASS_RESOURCE_PACKS),
            latest_files: vec![cf::File { file_name: "Connected-Paths v3.1.1.zip".into(), ..Default::default() }],
            ..Default::default()
        };
        let packs = cf::CLASS_RESOURCE_PACKS;
        let state = peek_install_state(&m, packs, Some(&inst), PlanLoad::Ready, false);
        assert_eq!(installed_as(&inst, &m), Some("CurseForge"));
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(state, PeekInstall::Installed { update: false });
        // Another project with no file there still offers Install.
        let other = cf::Mod { id: 999_002, name: "Connected Rocks".into(), ..m.clone() };
        let other = cf::Mod { latest_files: vec![], ..other };
        assert_eq!(peek_install_state(&other, packs, Some(&inst), PlanLoad::Ready, false), PeekInstall::Ready);
    }

    #[test]
    fn no_file_text_names_version_and_loader() {
        assert_eq!(no_file_text("1.21.1", Some("NeoForge")), "No file for Minecraft 1.21.1 on NeoForge");
        assert_eq!(no_file_text("1.21.1", None), "No file for Minecraft 1.21.1");
        assert_eq!(no_file_text("1.21.1", Some("Any loader")), "No file for Minecraft 1.21.1");
    }

    fn tagged(name: &str, tags: &[&str]) -> cf::File {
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
        let forge_120 = vec![tagged("crazy-1.0.jar", &["1.20.1", "Forge"])];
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
        let fabric_121 = vec![tagged("m.jar", &["1.21.1", "Fabric"])];
        let neo = game("N", "1.21.1", "neoforge-21.1.200");
        assert_eq!(decide(&fabric_121, cf::CLASS_MODS, &neo), Fit::NoLoader(Loader::NeoForge));
        assert_eq!(decide(&fabric_121, cf::CLASS_MODS, &game("F", "1.21.1", "fabric-0.16.0")), Fit::Fits);
        // A resource pack has no loader.
        let pack = vec![tagged("p.zip", &["1.21.1"])];
        assert_eq!(decide(&pack, cf::CLASS_RESOURCE_PACKS, &neo), Fit::Fits);
    }

    /// A jar tagged for a year-named Minecraft too is still a file for a
    /// 1.21.1 game when the site lists it there (one jar for many versions;
    /// the jar's own metadata is checked at install). The newest file wins.
    #[test]
    fn year_named_jar_fits_old_game_and_newest_wins() {
        let both = vec![tagged("m.jar", &["1.21.1", "26.1", "NeoForge"])];
        let neo = game("N", "1.21.1", "neoforge-21.1.200");
        assert_eq!(decide(&both, cf::CLASS_MODS, &neo), Fit::Fits);
        assert_eq!(file_for(&both, cf::CLASS_MODS, &neo).unwrap().file_name, "m.jar");
        let ordinary = numbered(1, "m-old.jar", &["1.21.1", "NeoForge"]);
        let files = vec![numbered(2, "m-new.jar", &["1.21.1", "26.1", "NeoForge"]), ordinary];
        assert_eq!(file_for(&files, cf::CLASS_MODS, &neo).unwrap().file_name, "m-new.jar");
    }

    fn numbered(id: u64, name: &str, tags: &[&str]) -> cf::File {
        cf::File { id, release_type: 1, ..tagged(name, tags) }
    }

    /// A mod with files for both 1.20.1 Forge and 1.21.1 NeoForge puts the
    /// file made for each game in it, not the other's.
    #[test]
    fn each_game_gets_its_own_file() {
        let both = vec![
            numbered(9, "m-neo-2.0.jar", &["1.21.1", "NeoForge"]),
            numbered(5, "m-forge-1.5.jar", &["1.20.1", "Forge"]),
            numbered(8, "m-fabric-2.0.jar", &["1.21.1", "Fabric"]),
        ];
        let class = cf::CLASS_MODS;
        let pick = |g: &Instance| file_for(&both, class, g).map(|f| f.file_name.clone());
        assert_eq!(pick(&game("N", "1.21.1", "neoforge-21.1.200")).as_deref(), Some("m-neo-2.0.jar"));
        assert_eq!(pick(&game("F", "1.20.1", "forge-47.3.0")).as_deref(), Some("m-forge-1.5.jar"));
        assert_eq!(pick(&game("B", "1.21.1", "fabric-0.16.0")).as_deref(), Some("m-fabric-2.0.jar"));
        assert_eq!(pick(&game("Q", "1.20.1", "fabric-0.15.0")), None);
    }

    /// A mixed selection into a 1.21.1 NeoForge game: the both-versions mod
    /// goes, the 1.20.1-only one is left out with its name, the one the game
    /// has already is skipped. A 1.20.1 Forge game takes the first two.
    #[test]
    fn mixed_selection_is_planned_per_game() {
        let both = vec![numbered(9, "m-neo.jar", &["1.21.1", "NeoForge"]), numbered(5, "m-forge.jar", &["1.20.1", "Forge"])];
        let old_only = vec![numbered(3, "o-forge.jar", &["1.20.1", "Forge"])];
        let neo = game("Neo", "1.21.1", "neoforge-21.1.200");
        let forge = game("Forge", "1.20.1", "forge-47.3.0");
        let class = cf::CLASS_MODS;
        let plan = |g: &Instance, already_dup: bool| {
            // For a game, only files for its own Minecraft come back from the sites.
            let mc = |fs: &[cf::File]| fs.iter().filter(|f| f.fits(&g.game_version, Loader::Any)).cloned().collect::<Vec<_>>();
            Plan::of(&[
                ("Both".into(), decide(&mc(&both), class, g)),
                ("Old".into(), decide(&mc(&old_only), class, g)),
                ("Dup".into(), if already_dup { Fit::Already } else { Fit::Fits }),
            ])
        };
        let p = plan(&neo, true);
        assert_eq!((p.go.clone(), p.no_version.clone(), p.already.clone()), (vec!["Both".into()], vec!["Old".into()], vec!["Dup".into()]));
        assert_eq!(p.note(3, &neo), "1 of 3 fit");
        assert_eq!(p.summary(&neo, 1, &[]), "Added 1 to Neo. 1 has no version for 1.21.1 NeoForge: Old. 1 was already there: Dup.");
        let p = plan(&forge, false);
        assert_eq!(p.go, vec!["Both".to_string(), "Old".into(), "Dup".into()]);
        assert_eq!(p.note(3, &forge), "All 3 fit");
        // Nothing fits: the line says why.
        let none = Plan::of(&[("A".into(), Fit::NoVersion("1.21.1".into())), ("B".into(), Fit::NoVersion("1.21.1".into()))]);
        assert_eq!(none.note(2, &neo), "No version for Minecraft 1.21.1");
        assert_eq!(Plan::of(&[("A".into(), Fit::Already), ("B".into(), Fit::Already)]).note(2, &neo), "All already in Neo");
        assert_eq!(
            Plan::of(&[("A".into(), Fit::Already), ("B".into(), Fit::NoVersion("1.21.1".into()))]).note(2, &neo),
            "Nothing new fits (1 already in Neo)"
        );
    }

    /// The batch toast: counted title, names cut after three, "already
    /// there" kept apart from "no version", needed mods said once.
    #[test]
    fn batch_toast_words() {
        let neo = game("Neo", "1.21.1", "neoforge-21.1.200");
        let n = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let plan = Plan {
            go: n(&["G1"]),
            already: n(&["D1", "D2"]),
            no_version: n(&["A", "B", "C"]),
            no_loader: vec![],
        };
        let (title, body) = plan.toast(&neo, 5, 0, &[]);
        assert_eq!(title, "Installed 5 in Neo");
        assert_eq!(body, "3 have no version for 1.21.1 NeoForge: A, B, C. 2 were already there: D1, D2.");
        let many = Plan { no_version: n(&["A", "B", "C", "D", "E", "F"]), ..Plan::default() };
        let (_, body) = many.toast(&neo, 2, 1, &n(&["Z"]));
        assert_eq!(
            body,
            "1 of them is needed by the others. 6 have no version for 1.21.1 NeoForge: A, B, C and 3 more. 1 couldn't be added: Z."
        );
        let (title, body) = Plan::default().toast(&neo, 4, 2, &[]);
        assert_eq!((title.as_str(), body.as_str()), ("Installed 4 in Neo", "2 of them are needed by the others."));
        assert_eq!(names_line(&n(&["A", "B", "C"])), "A, B, C");
        assert_eq!(names_line(&n(&["A", "B", "C", "D"])), "A, B, C and 1 more");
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
