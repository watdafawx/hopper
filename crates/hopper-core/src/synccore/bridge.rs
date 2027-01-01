//! The app's side of `apply`: a [`Fetch`] that knows Hopper's instances,
//! CurseForge and Modrinth (design §7). IO.
//!
//! `apply::run` swaps jars as files. An instance also keeps a record per
//! mod (project, file, name, on or off), so [`InstFetch`] resolves every
//! file it will fetch up front (`prepare`), does the steps that are not
//! plain jars through the existing installers (`apply_other`: a pack
//! version, a loader, a pack mod turned off or put back), and [`finish`]
//! brings the records in line with the files the swap moved. Nothing here
//! makes a sync record.
//!
//! [`finish`]: InstFetch::finish

use super::apply::{ApplyReport, Fetch, FetchError, Outcome};
use super::link::LinkRef;
use super::local::key_of;
use super::model::{Key, PackMode, PackPicks, Value, Why};
use super::plan::{ApplyPlan, Step};
use crate::instances::{self, Addon, Instance};
use crate::jobs::Job;
use crate::{cf, install, modrinth, source};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// One file the plan will download, as the sites know it.
struct Resolved {
    project: cf::Mod,
    file: cf::File,
    /// The mod is the pack's own (a pack mod updated by a friend stays the
    /// pack's).
    from_pack: bool,
    /// The file is a link's (GitHub, Maven, a URL): the player or the setting
    /// already allowed it, or the gate would have held the step.
    from_link: bool,
}

pub struct InstFetch<'a> {
    root: PathBuf,
    job: &'a Job,
    /// Settings › Mod sources: files from GitHub or a link may be fetched.
    allow_sources: bool,
    /// The file's name on disk, by the group's file id.
    names: HashMap<String, String>,
    /// The entry of each file the plan sets aside, as the instance had it
    /// before the swap: the jar's History row names the mod from it (the entry
    /// itself is gone from the instance by the time the jar is filed).
    set_aside: HashMap<String, Addon>,
    found: HashMap<String, Result<Resolved, String>>,
    /// The group the steps come from, for History.
    group: String,
    /// Mods the plan puts in as files: their lock is set once the record
    /// exists ([`InstFetch::finish`]).
    adds: std::collections::HashSet<String>,
    /// This PC's Java installs, to find the group's Java among (the app's
    /// list, see [`InstFetch::with_javas`]).
    javas: Vec<crate::java::JavaInstall>,
}

/// A mod key's project, in Hopper's numbers ("cf:3", "shader:cf:3",
/// "mr:AANobbMI").
pub fn project_of(key: &Key) -> Option<u64> {
    let Key::Mod(k) = key else { return None };
    let k = k.strip_prefix("shader:").or_else(|| k.strip_prefix("rp:")).or_else(|| k.strip_prefix("dp:")).unwrap_or(k);
    match k.split_once(':')? {
        ("cf", n) => n.parse().ok(),
        ("mr", id) => Some(modrinth::num_id(id)),
        _ => None,
    }
}

/// The file of a link mod from the address its record carries: the source is
/// told to the lookups (so updates and the mod's page work on this PC too),
/// the file is the one named, its download is the address or, when the record
/// has none, what the source lists under that name. The sha256 the record
/// carries is what the download is checked against.
fn resolve_link(link: &LinkRef, who: &str) -> Result<Resolved, String> {
    let src = link.source();
    // The id the sender's PC has for it, so both PCs name the mod alike.
    let id = crate::sources::project_id(&src);
    // Named the way a share code's pinned file is (`sources::install_pinned`):
    // the file without its version, not "tweaks-1.2".
    let stem = crate::scan::strip_version_suffix(&link.file_name);
    crate::sources::remember(id, &src, &stem);
    let project = crate::sources::mod_for(id, &src, &stem);
    let mut file = cf::File {
        id: (crate::sources::src_id(&format!("{}|{}|{}", link.seen, link.file_name, link.sha256)) & !(1 << 62)) | 1,
        mod_id: id,
        display_name: link.seen.clone(),
        file_name: link.file_name.clone(),
        release_type: 1,
        download_url: (!link.download.is_empty()).then(|| link.download.clone()),
        source: Some(Box::new(crate::sources::SrcFile { source: src, digest: link.sha256.clone(), ..Default::default() })),
        ..Default::default()
    };
    if file.download_url.is_none() {
        let listed = source::files(id, "", cf::Loader::Any).map_err(|e| format!("{who}'s link couldn't be read: {e:#}"))?;
        let found = listed
            .into_iter()
            .find(|f| f.file_name == link.file_name && (link.sha256.is_empty() || f.source.as_ref().is_some_and(|s| s.digest == link.sha256)))
            .ok_or_else(|| format!("{} isn't listed at the link any more", link.file_name))?;
        file.download_url = found.download_url;
    }
    Ok(Resolved { project, file, from_pack: false, from_link: true })
}

/// A group file id's number ("cf:11", "mr:<version>").
fn file_number(file: &str) -> Option<u64> {
    match file.split_once(':')? {
        ("cf", n) => n.parse().ok(),
        ("mr", id) => Some(modrinth::num_id(id)),
        _ => None,
    }
}

/// "Automatic", "GraalVM 25" or "Java 21" for an instance's Java path, from
/// the installs Hopper found (a path is never shown).
pub fn java_label(path: &str, javas: &[crate::java::JavaInstall]) -> String {
    if path.trim().is_empty() {
        return "Automatic".into();
    }
    let j = javas.iter().find(|j| j.exe.to_string_lossy().eq_ignore_ascii_case(path.trim()));
    match j.and_then(|j| crate::jvm_share::JavaSpec::of(path, Some(j))) {
        Some(spec) => spec.label(),
        None => "your own Java".into(),
    }
}

fn base_name(name: &str) -> String {
    name.trim_end_matches(".disabled").to_string()
}

impl<'a> InstFetch<'a> {
    /// Looks up every file the plan downloads (this reaches the mod sites,
    /// so it runs on the job's thread). A file that can't be looked up
    /// fails its own step later, in [`Fetch::fetch`].
    pub fn prepare(inst: &Instance, plan: &ApplyPlan, allow_sources: bool, group: &str, job: &'a Job) -> InstFetch<'a> {
        let mut me = InstFetch {
            root: inst.root.clone(),
            job,
            allow_sources,
            names: HashMap::new(),
            set_aside: HashMap::new(),
            found: HashMap::new(),
            group: group.to_string(),
            adds: plan.steps.iter().filter(|s| matches!(s.to, Value::File { .. })).filter_map(|s| if let Key::Mod(k) = &s.key { Some(k.clone()) } else { None }).collect(),
            javas: Vec::new(),
        };
        for s in plan.steps.iter().filter(|s| matches!(s.key, Key::Mod(_))) {
            if let Value::File { file, .. } = &s.from
                && let Some(a) = inst.addons.iter().find(|a| key_of(a) == s.key)
            {
                me.names.insert(file.clone(), base_name(&a.file_name));
                me.set_aside.insert(file.clone(), a.clone());
            }
            let Value::File { file, .. } = &s.to else { continue };
            if me.found.contains_key(file) {
                continue;
            }
            let same = matches!(&s.from, Value::File { file: f, .. } if f == file);
            if same {
                continue;
            }
            let r = match LinkRef::parse(file) {
                Some(link) => resolve_link(&link, &s.name),
                None => project_of(&s.key)
                    .zip(file_number(file))
                    .ok_or_else(|| "this mod's file isn't one Hopper can look up".to_string())
                    .and_then(|(p, f)| {
                        let file = source::file(p, f).map_err(|e| format!("{e:#}"))?;
                        let project = source::get_mod(p).map_err(|e| format!("{e:#}"))?;
                        let from_pack = inst.addons.iter().any(|a| key_of(a) == s.key && a.from_pack);
                        Ok(Resolved { project, file, from_pack, from_link: false })
                    }),
            };
            if let Ok(r) = &r {
                me.names.insert(file.clone(), base_name(&r.file.file_name));
            }
            me.found.insert(file.clone(), r);
        }
        me
    }

    /// Who a step's change is in History: the member who made it. Never
    /// "you": a change tagged as the player's own is read back as a record.
    /// The Java installs on this PC, for a step that moves the group's Java.
    pub fn with_javas(mut self, javas: Vec<crate::java::JavaInstall>) -> Self {
        self.javas = javas;
        self
    }

    /// A friend's Java arguments, memory or Java, put in this instance's
    /// settings (the plan waits for the game to close). What never comes
    /// from another person is left out, this PC's memory stays within what
    /// it has, and a Java is used only when it is here and runs this
    /// Minecraft; a download waits for the player. History notes it.
    fn java_setting(&self, inst: &mut Instance, step: &Step) -> anyhow::Result<()> {
        use crate::jvm_share::{pick_java, take_in, JavaPick, JavaSpec, Memory};
        let Value::Text(to) = &step.to else { return Ok(()) };
        let s = &mut inst.settings;
        let (what, name, before, says) = match step.key {
            Key::JvmArgs => {
                let taken = take_in(to, &s.java_args);
                if taken.text == s.java_args {
                    return Ok(());
                }
                let before = std::mem::replace(&mut s.java_args, taken.text);
                let says = if before.trim().is_empty() { "Before: none".to_string() } else { format!("Before: {before}") };
                ("args", "Java arguments", before, says)
            }
            Key::Memory => {
                let Some(m) = Memory::parse(to) else { return Ok(()) };
                let (m, _) = m.fit(crate::jvm_args::memory_max_mb(u64::from(crate::memory::pc_mb())));
                let was = Memory::of(s.memory_mb, &s.java_args);
                let (mb, args) = m.apply(&s.java_args);
                if mb == s.memory_mb && args == s.java_args {
                    return Ok(());
                }
                s.memory_mb = mb;
                s.java_args = args;
                if mb == 0 {
                    s.memory_auto = true;
                }
                ("memory", "Memory", was.text(), format!("Before: {}", was.label()))
            }
            Key::Java => {
                let Some(spec) = JavaSpec::parse(to) else { return Ok(()) };
                let req = crate::java::requirement(&inst.game_version, crate::java::Side::Client);
                let path = match pick_java(spec, &self.javas, &req) {
                    JavaPick::Auto => String::new(),
                    JavaPick::Use { exe, .. } => exe.to_string_lossy().into_owned(),
                    // A download waits for the player's yes; a Java that can't
                    // run this Minecraft is never used. The screens say so.
                    JavaPick::Download { .. } | JavaPick::Unfit => return Ok(()),
                };
                if path == s.java_path {
                    return Ok(());
                }
                let before = std::mem::replace(&mut s.java_path, path);
                let label = java_label(&before, &self.javas);
                ("version", "Java", before, format!("Before: {label}"))
            }
            _ => return Ok(()),
        };
        // Saved inside the friend's scope (`apply_other`): no record of this
        // player's comes back from it.
        inst.save()?;
        if let Err(e) = crate::actor::note_java(&self.root, what, name, &before, &says, &self.who_of(step)) {
            log::warn!("noting a friend's Java change in History: {e}");
        }
        Ok(())
    }

    fn who_of(&self, step: &Step) -> crate::actor::Who {
        crate::actor::Who::friend(&step.name, &step.by.author, &self.group, "")
    }

    /// Brings the instance's records in line with the files `apply::run`
    /// swapped: a removed mod leaves the list, a new file takes the old
    /// one's place (keeping its history), a turned-on or off one switches.
    /// Done under each step's author, so History names them.
    pub fn finish(&self, plan: &ApplyPlan, report: &ApplyReport) -> anyhow::Result<()> {
        // As saved: the jars are swapped already, and reading it the usual way
        // would drop the entries this is about to change.
        let Some(mut inst) = instances::load_as_saved(&self.root) else { return Ok(()) };
        let mut changed = false;
        // One scope for the whole pass, which stays open over the save below:
        // the save reads who each changed mod belongs to. A scope per step
        // ended before the save, so every friend's change was read as this
        // player's own and came back as a record of theirs (it also settled
        // a clash silently, as a follow-up that covered both sides).
        let _scope = crate::actor::begin(&self.root, None);
        let friend = |step: &Step| self.who_of(step);
        let claim = |a: &Addon, who: &crate::actor::Who| crate::actor::claim(&crate::groupkey::addon_key(a), Some(&a.file_name), who);
        let mut twins: Vec<Twin> = Vec::new();
        // A file only the CurseForge website gives is still on its way (the
        // download ran before this): whenever it arrives, it is that step's
        // author's change, in this pass's batch.
        for step in &plan.steps {
            let blocked = report.results.iter().any(|r| r.key == step.key && r.by == step.by && r.outcome == Outcome::Blocked);
            let (Some(project), Some(asked)) = (blocked.then(|| project_of(&step.key)).flatten(), crate::actor::asked_as(&self.root, &friend(step))) else { continue };
            if let Err(e) = crate::modpack::ask_for(&self.root, project, &asked) {
                log::warn!("noting who asked for a waiting file: {e:#}");
            }
        }
        for step in &plan.steps {
            let Some(r) = report.results.iter().find(|r| r.key == step.key && r.by == step.by) else { continue };
            if r.outcome != Outcome::Done || step.from == step.to || !matches!(step.key, Key::Mod(_)) || !is_jar_step(step) {
                continue;
            }
            let who = friend(step);
            let at = inst.addons.iter().position(|a| key_of(a) == step.key);
            let in_mods = super::apply::folder_of(&step.key) == "mods";
            match &step.to {
                Value::Gone => {
                    // What the removed jar was, read before it moves into History.
                    if let (true, Some((path, name)), Value::File { file, .. }) = (in_mods, self.aside_of(step), &step.from) {
                        let addon = self.set_aside.get(file).cloned();
                        twins.extend(Twin::of(&path, &name, who.clone(), true, addon));
                    }
                    // The record may be gone already (removed here meanwhile):
                    // the jar still goes to History.
                    self.file_in_history(step, &who);
                    if let Some(i) = at {
                        claim(&inst.addons[i], &who);
                        inst.addons.remove(i);
                        changed = true;
                    }
                }
                Value::File { file, on } => {
                    let same = matches!(&step.from, Value::File { file: f, .. } if f == file);
                    if same {
                        if let Some(i) = at {
                            inst.addons[i].enabled = *on;
                            claim(&inst.addons[i], &who);
                            changed = true;
                        }
                        // A copy of it left on would keep a mod the group
                        // turned off in the game.
                        if in_mods {
                            let name = format!("{}{}", self.file_name(&step.key, file), if *on { "" } else { ".disabled" });
                            let addon = at.map(|i| inst.addons[i].clone());
                            twins.extend(Twin::of(&inst.mods_dir().join(&name), &name, who.clone(), false, addon));
                        }
                    } else if let Some(Ok(r)) = self.found.get(file) {
                        let mut new = install::addon_from(&r.project, &r.file, r.from_pack);
                        self.file_in_history(step, &who);
                        if let Some(i) = at {
                            install::keep_history(&mut new, &inst.addons[i]);
                            claim(&inst.addons[i], &who);
                            inst.addons.remove(i);
                        }
                        new.enabled = *on;
                        claim(&new, &who);
                        if in_mods {
                            let name = format!("{}{}", new.file_name, if *on { "" } else { ".disabled" });
                            twins.extend(Twin::of(&inst.mods_dir().join(&name), &name, who.clone(), false, Some(new.clone())));
                        }
                        inst.addons.push(new);
                        changed = true;
                    }
                }
                _ => {}
            }
        }
        changed |= self.file_twins(&mut inst, &twins);
        // Locks go on after the records they belong to are there.
        for step in &plan.steps {
            let Key::Lock(k) = &step.key else { continue };
            let done = report.results.iter().any(|r| r.key == step.key && r.by == step.by && r.outcome == Outcome::Done);
            if !done {
                continue;
            }
            let who = friend(step);
            let key = Key::Mod(k.clone());
            if let Some(a) = inst.addons.iter_mut().find(|a| key_of(a) == key)
                && super::local::set_lock(a, &step.to)
            {
                claim(a, &who);
                changed = true;
            }
        }
        if changed {
            inst.save()?;
        }
        Ok(())
    }
}

/// A step `apply::run` swaps as files (a plain jar on both sides).
fn is_jar_step(step: &Step) -> bool {
    let plain = |v: &Value| matches!(v, Value::Gone | Value::File { .. });
    plain(&step.from) && plain(&step.to)
}

impl Fetch for InstFetch<'_> {
    fn fetch(&self, file: &str, into: &Path) -> anyhow::Result<()> {
        let r = self.found.get(file).ok_or_else(|| anyhow::anyhow!("this file wasn't looked up"))?;
        let r = r.as_ref().map_err(|e| anyhow::anyhow!("{e}"))?;
        if r.file.source.is_some() && !self.allow_sources && !r.from_link {
            anyhow::bail!("{} comes from a link you haven't allowed (Settings > Mod sources)", r.project.name);
        }
        install::download_staged(&self.root, &r.project, &r.file, r.from_pack, into, self.job)
    }

    fn file_name(&self, key: &Key, file: &str) -> String {
        let _ = key;
        self.names.get(file).cloned().unwrap_or_else(|| format!("{}.jar", file.replace(':', "_")))
    }

    fn apply_other(&self, step: &Step) -> anyhow::Result<()> {
        // As saved: `finish` still needs the entries of the jars swapped before.
        let mut inst = instances::load_as_saved(&self.root).ok_or_else(|| anyhow::anyhow!("the instance couldn't be read"))?;
        let who = self.who_of(step);
        let _scope = crate::actor::begin(&self.root, Some(who));
        // Everything the installers change for this step is the friend's. A
        // scope alone reads any mod it doesn't claim as "yours, made
        // meanwhile", so the installer's save came back as this player's own
        // record (user report 2026-11-26: a friend's apply of five FTB mod
        // updates wrote five records of theirs putting the mods back to the
        // pack's file, which then rolled the update back for everyone; and
        // putting a pack mod back to the pack's file wrote a record of the
        // old file under this player's name). The instance is read afresh
        // above, so the save holds only this step's change.
        let _all = crate::actor::own_all();
        match &step.key {
            Key::Mod(_) => self.pack_mod(&mut inst, step),
            Key::Pack => self.pack(&mut inst, step),
            Key::Loader => {
                let Value::Text(l) = &step.to else { return Ok(()) };
                // Only the version of one kind of loader is followed: another
                // kind brings other mods and settings, so the player decides.
                if !inst.loader.is_empty() && loader_kind(l) != loader_kind(&inst.loader) {
                    anyhow::bail!("{} switched to {}. Hopper doesn't follow a change of loader, so this copy stays on {}.", step.name, crate::groupkey::loader_label(l), crate::groupkey::loader_label(&inst.loader));
                }
                if inst.loader == *l {
                    return Ok(());
                }
                inst.loader = l.clone();
                inst.save()
            }
            // The Minecraft version of a plain instance, changed like in the
            // instance's settings: saved here, the loader for it is installed
            // by the app once this is done (the game isn't running, the plan
            // waits for that). A modpack sets its own version.
            Key::Game => {
                let Value::Text(v) = &step.to else { return Ok(()) };
                if inst.pack.is_some() {
                    anyhow::bail!("{} moved the game to {v}, but this copy follows a modpack, which sets its own Minecraft version.", step.name);
                }
                if inst.game_version == *v {
                    return Ok(());
                }
                inst.game_version = v.clone();
                inst.save()
            }
            // A lock is a mark on the mod's record. A mod that comes with
            // this plan gets its lock in `finish`, once the record is there.
            Key::Lock(k) => {
                let key = Key::Mod(k.clone());
                match inst.addons.iter_mut().find(|a| key_of(a) == key) {
                    Some(a) => {
                        if super::local::set_lock(a, &step.to) {
                            inst.save()?;
                        }
                        Ok(())
                    }
                    None if self.adds.contains(k) || step.to == Value::Gone => Ok(()),
                    None => anyhow::bail!("the mod {} locked isn't in this instance", step.name),
                }
            }
            Key::JvmArgs | Key::Memory | Key::Java => self.java_setting(&mut inst, step),
            // Never planned: a key this Hopper doesn't know.
            Key::Unknown(_) => Ok(()),
        }
    }
}

/// A jar a friend's step just removed or put in, by its bytes: a loose jar
/// with the very same bytes under another name is that mod a second time.
struct Twin {
    who: crate::actor::Who,
    sha256: String,
    size: u64,
    /// Its name on disk (with ".disabled" when off).
    file: String,
    removed: bool,
    /// The mod's record, so History names a copy filed with it.
    addon: Option<Addon>,
}

impl Twin {
    fn of(path: &Path, file: &str, who: crate::actor::Who, removed: bool, addon: Option<Addon>) -> Option<Twin> {
        let size = std::fs::metadata(path).ok()?.len();
        let sha256 = crate::sources::sha256_file(path).ok()?;
        Some(Twin { who, sha256, size, file: file.to_string(), removed, addon })
    }
}

/// A jar's name without its version, case or ".disabled": two files of
/// one mod ("Distant Horizons SeedGen 0.9.1.jar", "...0.9.0.jar") match.
fn name_stem(file: &str) -> String {
    let l = file.to_lowercase();
    let l = l.trim_end_matches(".disabled").trim_end_matches(".jar");
    l.chars().filter(|c| c.is_alphabetic()).collect()
}

impl InstFetch<'_> {
    /// The jar a step's swap set aside in `.hopper-backups` (flat, under the
    /// author's dot) and its name in the mods folder, while it is there.
    fn aside_of(&self, step: &Step) -> Option<(PathBuf, String)> {
        let Value::File { file, on } = &step.from else { return None };
        let name = format!("{}{}", self.file_name(&step.key, file), if *on { "" } else { ".disabled" });
        let flat = self.root.join(crate::sync::BACKUP_DIR).join(super::apply::set_aside_name(&name, &step.by));
        flat.is_file().then_some((flat, name))
    }

    /// Loose copies of the jars `twins` names (user report: a Modrinth mod
    /// was in the mods folder twice, tracked and as a loose jar of the same
    /// file under another name; a friend's removal took the tracked one and
    /// the copy kept the mod in the game). A jar with no record naming it, or
    /// only a bare one, whose bytes are one of those files goes to History
    /// with the friend's change (Undo brings it back), so the mod is in once
    /// or, removed, gone. A jar that only looks like a removed mod (its name
    /// apart from the version) but has other bytes may be the player's own
    /// build: it stays, and the job says so. Returns whether a record changed.
    fn file_twins(&self, inst: &mut Instance, twins: &[Twin]) -> bool {
        if twins.is_empty() {
            return false;
        }
        let dir = inst.mods_dir();
        let mut loose = install::loose_jars(inst);
        // The pack's own jars (its overrides) are the pack's to change.
        for a in inst.addons.iter().filter(|a| install::is_bare(a) && !a.from_pack) {
            let on = a.file_name.trim_end_matches(".disabled").to_string();
            let off = format!("{on}.disabled");
            if let Some(n) = [on, off].into_iter().find(|n| dir.join(n).is_file())
                && !loose.iter().any(|l| l.eq_ignore_ascii_case(&n))
            {
                loose.push(n);
            }
        }
        // The twin's name in the other state (`x.jar` beside `x.jar.disabled`):
        // its record names it too, so it isn't loose, yet it is a second copy.
        for t in twins {
            let other = match t.file.strip_suffix(".disabled") {
                Some(on) => on.to_string(),
                None => format!("{}.disabled", t.file),
            };
            if dir.join(&other).is_file() && !loose.iter().any(|l| l.eq_ignore_ascii_case(&other)) {
                loose.push(other);
            }
        }
        let bare = |n: &str| n.trim_end_matches(".disabled").to_ascii_lowercase();
        let mut changed = false;
        for name in loose {
            // A twin's own file is never its copy.
            if twins.iter().any(|t| t.file.eq_ignore_ascii_case(&name)) {
                continue;
            }
            let path = dir.join(&name);
            let Ok(size) = std::fs::metadata(&path).map(|m| m.len()) else { continue };
            let same = twins.iter().filter(|t| t.size == size).find(|t| crate::sources::sha256_file(&path).is_ok_and(|h| h.eq_ignore_ascii_case(&t.sha256)));
            if let Some(t) = same {
                if self.file_copy_in_history(&path, &name, t) {
                    if let Some(i) = inst.addons.iter().position(|a| install::is_bare(a) && bare(&a.file_name) == bare(&name)) {
                        crate::actor::claim(&crate::groupkey::addon_key(&inst.addons[i]), Some(&inst.addons[i].file_name), &t.who);
                        inst.addons.remove(i);
                        changed = true;
                    }
                    log::info!("group sync: {name} was a second copy of {}; it went to History with {}'s change", t.file, t.who.name);
                }
                continue;
            }
            if let Some(t) = twins.iter().find(|t| t.removed && name_stem(&t.file) == name_stem(&name) && !name_stem(&name).is_empty()) {
                log::info!("group sync: {name} looks like {} that {} removed but isn't the same file; left", t.file, t.who.name);
                self.job.note(format!("{name} is still in the mods folder. It looks like the mod {} removed, but it isn't the same file, so Hopper left it.", t.who.name));
            }
        }
        changed
    }

    /// Files a loose copy in History beside the friend's change.
    fn file_copy_in_history(&self, path: &Path, name: &str, t: &Twin) -> bool {
        let dir = self.root.join(crate::sync::BACKUP_DIR).join(crate::time::now().to_string());
        let dest = dir.join(name);
        if dest.exists() || std::fs::create_dir_all(&dir).is_err() || std::fs::rename(path, &dest).is_err() {
            return false;
        }
        crate::actor::claim("", Some(name), &t.who);
        crate::backups::record(&dir, &dest, &format!("mods/{name}"));
        if let Some(a) = &t.addon {
            crate::backups::note_addon(&dest, a);
        }
        true
    }

    /// The old jar a swap set aside, filed as a History entry under the
    /// step's author: without it a friend's removal or update left nothing in
    /// History on this PC.
    fn file_in_history(&self, step: &Step, who: &crate::actor::Who) {
        let Value::File { file, .. } = &step.from else { return };
        let Some((flat, name)) = self.aside_of(step) else { return };
        let base = self.root.join(crate::sync::BACKUP_DIR);
        let dir = base.join(crate::time::now().to_string());
        let dest = dir.join(&name);
        if dest.exists() || std::fs::create_dir_all(&dir).is_err() || std::fs::rename(&flat, &dest).is_err() {
            return;
        }
        crate::actor::claim("", Some(&name), who);
        crate::backups::record(&dir, &dest, &format!("{}/{name}", super::apply::folder_of(&step.key)));
        // Without this the row reads as a bare file ("Bob removed
        // appleskin-fabric-mc26.2-3.0.10.jar, no download source").
        if let Some(a) = self.set_aside.get(file) {
            crate::backups::note_addon(&dest, a);
        }
    }

    /// A mod a modpack ships, turned off, removed, put back; or a jar
    /// replacing a pack mod.
    fn pack_mod(&self, inst: &mut Instance, step: &Step) -> anyhow::Result<()> {
        let at = inst.addons.iter().position(|a| key_of(a) == step.key);
        match (&step.from, &step.to) {
            (_, Value::PackOff) => match at {
                Some(i) => install::set_enabled_later(inst, i, false),
                None => Ok(()),
            },
            // A copy the pack ships twice stays (see `keep_pack_twins`).
            (_, Value::Gone | Value::PackRemoved) if super::local::pack_twins(inst).contains(&step.key) => Ok(()),
            (_, Value::Gone | Value::PackRemoved) => match at {
                Some(i) => install::remove(inst, i),
                None => Ok(()),
            },
            (Value::PackOff, Value::PackDefault) => match at {
                Some(i) => install::set_enabled_later(inst, i, true),
                None => Ok(()),
            },
            // A mod the new pack version brought: it came in with the pack.
            (Value::Gone | Value::PackRemoved, Value::PackDefault) if at.is_some_and(|i| inst.addons[i].from_pack && inst.addons[i].enabled) => Ok(()),
            (_, Value::PackDefault) => {
                let project = project_of(&step.key);
                let listed = match project {
                    Some(p) => crate::groupkey::put_back_pack_default(inst, p, self.job)?,
                    None => false,
                };
                // Not in the pack's list: it can be a jar of its own files.
                let shipped = |inst: &mut Instance| match &step.key {
                    Key::Mod(id) => crate::modpack::put_back_shipped_jar(inst, id, self.job),
                    _ => Ok(false),
                };
                if listed || shipped(inst)? {
                    Ok(())
                } else {
                    let project = project.ok_or_else(|| anyhow::anyhow!("not a mod Hopper can look up"))?;
                    // The mod's name, never the friend's: the step's name is who made it.
                    let name = at.map(|i| inst.addons[i].name.clone()).filter(|n| !n.is_empty()).or_else(|| source::get_mod(project).ok().map(|m| m.name)).unwrap_or_else(|| "this mod".into());
                    anyhow::bail!("{name} isn't in this pack version here yet")
                }
            }
            (_, Value::File { file, on }) => {
                let project = project_of(&step.key).ok_or_else(|| anyhow::anyhow!("not a mod Hopper can look up"))?;
                let n = file_number(file).ok_or_else(|| anyhow::anyhow!("not a file Hopper can look up"))?;
                match install::install_file_outcome(inst, project, n, Some(*on), self.job)? {
                    install::FileInstall::Installed(_) => Ok(()),
                    install::FileInstall::Pending(_) => Err(FetchError::Blocked.into()),
                }
            }
            _ => Ok(()),
        }
    }

    /// The group's pack version, with the updater's picks for the files it
    /// decided. Nothing waits for the player: what stayed theirs is noted on
    /// the task.
    fn pack(&self, inst: &mut Instance, step: &Step) -> anyhow::Result<()> {
        let Value::Text(v) = &step.to else { return Ok(()) };
        let (project, file) = parse_pack(v).ok_or_else(|| anyhow::anyhow!("{} moved the pack to a version Hopper can't read", step.name))?;
        let f = source::file(project, file)?;
        // What the record stated, as it applies to a friend's PC: a clean
        // update here never cleans theirs unless it said "for everyone".
        let none = PackPicks::default();
        let (mode, picks) = match &step.why {
            Why::PackUpdate { mode, picks, .. } => (*mode, picks),
            _ => (PackMode::default(), &none),
        };
        self.job.detail("Updating the pack");
        for note in crate::modpack::update_group_pack(inst, project, &f, &mode, picks, self.job)? {
            self.job.note(note);
        }
        Ok(())
    }
}

/// Checks the plan against a fresh read of the instance.
pub fn prepare_plan(inst: &Instance, known: &std::collections::BTreeSet<Key>, plan: &mut ApplyPlan) {
    keep_pack_twins(inst, known, plan);
    // A previous swap can reach History before the engine saves its result.
    // A removal with no jar left is done. Never try a made-up file name.
    if inst.unreadable.is_some() {
        return;
    }
    for step in &mut plan.steps {
        if matches!(step.key, Key::Mod(_)) && step.to == Value::Gone && matches!(step.from, Value::File { .. })
            && addon_of(inst, &step.key).is_none()
        {
            step.from = Value::Gone;
        }
    }
}

/// Takes out of `plan` every step that would remove or swap a copy the
/// instance's pack ships twice ([`super::local::pack_twins`]), read from the
/// instance as it is now, and every one the engine knows (`known`, its
/// saved `pack_keeps`: one whose twin was deleted by hand is no pair on
/// disk). The engine already leaves them out; this holds even when its list
/// is a tick old. Returns how many it took out.
pub fn keep_pack_twins(inst: &Instance, known: &std::collections::BTreeSet<Key>, plan: &mut ApplyPlan) -> usize {
    let mut keeps = super::local::pack_twins(inst);
    keeps.extend(known.iter().cloned());
    if keeps.is_empty() {
        return 0;
    }
    let before = plan.steps.len();
    plan.steps.retain(|s| !super::engine::pack_keeps_out(&keeps, &s.key, &s.to));
    let n = before - plan.steps.len();
    if n > 0 {
        log::info!("group sync: kept {n} mod(s) the modpack ships twice at {}", inst.root.display());
    }
    n
}

/// "neoforge" of "neoforge-21.1.256".
fn loader_kind(loader: &str) -> String {
    loader.split_once('-').map_or(loader, |(k, _)| k).to_ascii_lowercase()
}

/// A pack version as the group names it, in Hopper's numbers.
pub fn parse_pack(v: &str) -> Option<(u64, u64)> {
    let (site, rest) = v.split_once(':')?;
    let (p, f) = rest.split_once('/')?;
    match site {
        "cf" => Some((p.parse().ok()?, f.parse().ok()?)),
        "mr" => Some((modrinth::num_id(p), modrinth::num_id(f))),
        _ => None,
    }
}

/// The addon of `key` in `inst`, if any (for callers that list what a
/// step touched).
pub fn addon_of<'a>(inst: &'a Instance, key: &Key) -> Option<&'a Addon> {
    inst.addons.iter().find(|a| key_of(a) == *key)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Round trip of a GitHub mod through group sync: Mia's PC follows the
    /// source, the group gets its link, Noah's PC resolves it. Noah's mod has
    /// the same project id, key and file id as Mia's. Before 0.99.2 the
    /// receiver named it by the source alone (Mia's id has the file shape
    /// too), so installing or pinning that source on Noah's PC didn't find
    /// the mod and added a second copy.
    #[test]
    fn a_friends_link_mod_gets_the_project_id_the_sender_has() {
        use crate::sources::{Kind, ModSource};
        let src = ModSource {
            kind: Kind::GitHub,
            url: "Owner/Tweaks".into(),
            pattern: crate::sources::pattern_of("tweaks-1.2.jar"),
            seen: "v1.2".into(),
            sha256: "ab".repeat(32),
            publisher: "Owner/Tweaks".into(),
            ..Default::default()
        };
        let mine = Addon { project_id: crate::sources::project_id(&src), file_name: "tweaks-1.2.jar".into(), name: "Tweaks".into(), enabled: true, source: Some(src.clone()), ..Default::default() };
        let sent = super::super::local::file_of(&mine);
        let link = LinkRef::parse(&sent).expect("a link id");
        let r = resolve_link(&link, "Mia").unwrap();
        let theirs = install::addon_from(&r.project, &r.file, false);
        assert_eq!(theirs.project_id, mine.project_id);
        assert_eq!(key_of(&theirs), key_of(&mine));
        assert_eq!(super::super::local::file_of(&theirs), sent);
        assert_eq!(theirs.source.as_ref().map(crate::sources::project_id), Some(mine.project_id));
    }

    const DH: &str = "Distant Horizons SeedGen 0.9.1 for 1.21.1.jar";

    /// A scratch instance with Distant Horizons SeedGen from Modrinth (a file
    /// name with spaces), its record, and `loose` jars nothing tracks.
    fn dh_instance(tag: &str, loose: &[(&str, &str)]) -> PathBuf {
        crate::actor::record_in_tests();
        let root = std::env::temp_dir().join(format!("hopper-bridge-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mods")).unwrap();
        std::fs::write(root.join("mods").join(DH), "dh 0.9.1").unwrap();
        for (name, bytes) in loose {
            std::fs::write(root.join("mods").join(name), bytes).unwrap();
        }
        let v = serde_json::json!({"name": "T", "format": instances::FORMAT, "addons": [
            {"project_id": modrinth::num_id("DHSEED01"), "file_id": modrinth::num_id("VERS0001"), "mr_project": "DHSEED01", "mr_version": "VERS0001",
             "file_name": DH, "name": "Distant Horizons SeedGen", "enabled": true}
        ]});
        std::fs::write(root.join(instances::HOPPER_FILE), serde_json::to_vec(&v).unwrap()).unwrap();
        root
    }

    fn mods_of(root: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(root.join("mods")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    /// User report: a Modrinth mod with spaces in its file name was in the
    /// mods folder twice, the tracked jar and a loose copy of the very same
    /// file under another name. A friend's removal took the tracked one and
    /// the copy stayed, so the mod was still in the game. The copy goes to
    /// History with the removal; a jar that only looks like the mod (another
    /// version, other bytes) may be the player's own and stays.
    #[test]
    fn a_friends_removal_takes_a_loose_copy_of_the_same_file_too() {
        use super::super::model::Dot;
        let copy = "Distant Horizons SeedGen 0.9.1 for 1.21.1 (1).jar";
        let other = "Distant Horizons SeedGen 0.9.0 for 1.21.1.jar";
        let root = dh_instance("twin-remove", &[(copy, "dh 0.9.1"), (other, "dh 0.9.0"), ("unrelated.jar", "u")]);
        let inst = instances::load(&root).unwrap();
        assert_eq!(key_of(&inst.addons[0]), Key::Mod("mr:DHSEED01".into()));
        super::super::local::watch(&root);
        let _ = super::super::local::take(&root);
        let by = Dot { author: "mia".into(), n: 3 };
        let step = Step { key: Key::Mod("mr:DHSEED01".into()), from: Value::File { file: "mr:VERS0001".into(), on: true }, to: Value::Gone, by: by.clone(), name: "Mia".into(), why: Why::Player };
        let plan = ApplyPlan { steps: vec![step], ..Default::default() };
        let jobs = crate::jobs::Jobs::default();
        let job = jobs.start("t");
        let fetch = InstFetch::prepare(&inst, &plan, true, "g", &job);
        let report = super::super::apply::run(&root, &plan, &fetch, &job);
        assert_eq!(report.results[0].outcome, Outcome::Done);
        fetch.finish(&plan, &report).unwrap();
        assert_eq!(mods_of(&root), vec![other.to_string(), "unrelated.jar".to_string()], "the copy of the removed file stayed");
        let sets = crate::backups::history(&root);
        let files: Vec<&str> = sets.iter().flat_map(|s| s.files.iter()).map(|f| f.name.as_str()).collect();
        assert!(files.contains(&DH) && files.contains(&copy), "both went to History: {files:?}");
        assert!(job.note_count() >= 1, "the look-alike that stayed is said");
        let own = super::super::local::take(&root);
        assert!(own.is_empty(), "taking the copy was read as the player's own change: {own:?}");
        super::super::local::unwatch(&root);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Two-PC test 2026-12-25: a mod of a Modrinth pack, deleted from the
    /// mods folder and put back, came back as a file only. The mod list on
    /// disk didn't have it, so it kept reading as missing.
    #[test]
    fn a_modrinth_packs_mod_put_back_is_there_for_good() {
        let root = dh_instance("put-back-mr", &[]);
        let key = Key::Mod("mr:DHSEED01".into());
        // The pack's own mod, as this PC applied it.
        let mut inst = instances::load(&root).unwrap();
        inst.addons[0].from_pack = true;
        inst.save().unwrap();
        let mut engine = super::super::Engine::new("c", "me", "Me");
        engine.applied = super::super::local::snapshot(&inst).values;
        assert_eq!(engine.applied.get(&key), Some(&Value::PackDefault));
        install::remove(&mut inst, 0).unwrap();
        let differs = || engine.drift(&super::super::local::snapshot(&instances::load(&root).unwrap())).len();
        assert_eq!(differs(), 1, "it is missing");

        let url = "https://cdn.modrinth.com/data/DHSEED01/versions/VERS0001/dh.jar";
        let file: crate::modpack::MrIndexFile = serde_json::from_value(serde_json::json!({
            "path": format!("mods/{DH}"), "hashes": {"sha1": modrinth::sha1(b"dh 0.9.1")}, "downloads": [url], "fileSize": 8,
        }))
        .unwrap();
        let jobs = crate::jobs::Jobs::default();
        let job = jobs.start("t");
        let download = |_: &str, dest: &Path, _: &cf::Expect, _: &crate::jobs::Job| Ok(std::fs::write(dest, "dh 0.9.1")?);
        let put = |inst: &mut Instance| crate::modpack::put_back_mr_file(inst, &file, &job, &download, &|_: &[String]| Default::default()).map(|()| true);
        assert!(crate::groupkey::put_back_saved(&mut inst, put).unwrap());
        assert_eq!(differs(), 0, "the app reads the instance again: nothing is missing");
        assert_eq!(mods_of(&root), [DH]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A friend's add of a mod this PC has as a loose jar of the very same
    /// file under another name (a browser download, a copy by hand) leaves
    /// the mod in once: the tracked file, the copy in History.
    #[test]
    fn a_friends_add_of_a_mod_here_as_a_loose_copy_leaves_one() {
        use super::super::model::Dot;
        let copy = "Distant_Horizons_SeedGen_0.9.1_for_1.21.1.jar";
        let root = dh_instance("twin-add", &[(copy, "dh 0.9.1")]);
        // This PC had only the loose copy; the friend's add put the tracked file.
        let v = serde_json::json!({"name": "T", "format": instances::FORMAT, "addons": []});
        std::fs::write(root.join(instances::HOPPER_FILE), serde_json::to_vec(&v).unwrap()).unwrap();
        let by = Dot { author: "mia".into(), n: 4 };
        let step = Step { key: Key::Mod("mr:DHSEED01".into()), from: Value::Gone, to: Value::File { file: "mr:VERS0001".into(), on: true }, by: by.clone(), name: "Mia".into(), why: Why::Player };
        let plan = ApplyPlan { steps: vec![step.clone()], ..Default::default() };
        let project = cf::Mod { id: modrinth::num_id("DHSEED01"), name: "Distant Horizons SeedGen".into(), ..Default::default() };
        let file = cf::File { id: modrinth::num_id("VERS0001"), mod_id: project.id, file_name: DH.into(), ..Default::default() };
        let mut found = HashMap::new();
        found.insert("mr:VERS0001".to_string(), Ok(Resolved { project, file, from_pack: false, from_link: false }));
        let jobs = crate::jobs::Jobs::default();
        let job = jobs.start("t");
        let fetch = InstFetch { root: root.clone(), job: &job, allow_sources: true, names: HashMap::new(), set_aside: HashMap::new(), found, group: "g".into(), adds: Default::default(), javas: Vec::new() };
        let report = ApplyReport { results: vec![super::super::apply::StepResult { key: step.key, by, outcome: Outcome::Done }] };
        fetch.finish(&plan, &report).unwrap();
        assert_eq!(mods_of(&root), vec![DH.to_string()], "the loose copy stayed beside the tracked file");
        let inst = instances::load(&root).unwrap();
        assert_eq!(inst.addons.len(), 1);
        assert_eq!(inst.addons[0].file_name, DH);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Runs one friend's jar step on the instance at `root`, as the app does.
    fn run_step(root: &Path, step: Step) {
        let inst = instances::load(root).unwrap();
        let plan = ApplyPlan { steps: vec![step], ..Default::default() };
        let jobs = crate::jobs::Jobs::default();
        let job = jobs.start("t");
        let fetch = InstFetch::prepare(&inst, &plan, true, "g", &job);
        let report = super::super::apply::run(root, &plan, &fetch, &job);
        assert_eq!(report.results[0].outcome, Outcome::Done);
        fetch.finish(&plan, &report).unwrap();
    }

    /// User report 2026-12-09: a friend turned SeedGen off, but a copy of the
    /// same file under another name stayed on and kept crashing the game. The
    /// turn-off takes the copy to History with it.
    #[test]
    fn a_friends_turn_off_takes_a_loose_copy_of_the_same_file_too() {
        use super::super::model::Dot;
        let copy = "Distant Horizons SeedGen 0.9.1 for 1.21.1 (1).jar";
        let root = dh_instance("twin-off", &[(copy, "dh 0.9.1")]);
        let on = |on| Value::File { file: "mr:VERS0001".into(), on };
        let step = Step { key: Key::Mod("mr:DHSEED01".into()), from: on(true), to: on(false), by: Dot { author: "mia".into(), n: 5 }, name: "Mia".into(), why: Why::Player };
        run_step(&root, step);
        assert_eq!(mods_of(&root), vec![format!("{DH}.disabled")], "the copy stayed on");
        let inst = instances::load(&root).unwrap();
        assert_eq!((inst.addons.len(), inst.addons[0].enabled), (1, false));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// What the user's friends were left with: the tracked jar turned off
    /// (`x.jar.disabled`) and the same file on as `x.jar`, which its record
    /// names too, so it wasn't a loose jar. A friend's removal takes both.
    #[test]
    fn a_friends_removal_takes_the_same_file_left_on_under_its_own_name() {
        use super::super::model::Dot;
        let root = dh_instance("twin-same-name", &[]);
        std::fs::write(root.join("mods").join(format!("{DH}.disabled")), "dh 0.9.1").unwrap();
        let v = serde_json::json!({"name": "T", "format": instances::FORMAT, "addons": [
            {"project_id": modrinth::num_id("DHSEED01"), "file_id": modrinth::num_id("VERS0001"), "mr_project": "DHSEED01", "mr_version": "VERS0001",
             "file_name": DH, "name": "Distant Horizons SeedGen", "enabled": false}
        ]});
        std::fs::write(root.join(instances::HOPPER_FILE), serde_json::to_vec(&v).unwrap()).unwrap();
        let step = Step { key: Key::Mod("mr:DHSEED01".into()), from: Value::File { file: "mr:VERS0001".into(), on: false }, to: Value::Gone, by: Dot { author: "mia".into(), n: 6 }, name: "Mia".into(), why: Why::Player };
        run_step(&root, step);
        assert!(mods_of(&root).is_empty(), "a copy stayed: {:?}", mods_of(&root));
        let files: Vec<String> = crate::backups::history(&root).iter().flat_map(|s| s.files.iter()).map(|f| f.name.clone()).collect();
        assert!(files.contains(&DH.to_string()) && files.contains(&format!("{DH}.disabled")), "both went to History: {files:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn keys_and_files_read_back_as_numbers() {
        assert_eq!(project_of(&Key::Mod("cf:3".into())), Some(3));
        assert_eq!(project_of(&Key::Mod("shader:cf:5".into())), Some(5));
        assert_eq!(project_of(&Key::Mod("src:a.jar".into())), None);
        assert_eq!(project_of(&Key::Loader), None);
        assert_eq!(file_number("cf:11"), Some(11));
        assert_eq!(file_number("a.jar"), None);
        assert_eq!(parse_pack("cf:100/8600"), Some((100, 8600)));
        assert_eq!(parse_pack("zip"), None);
    }

    /// A friend's change that `finish` writes into the instance must not
    /// come back as a record of this player's own (live pass #3: every apply
    /// made a "Bob" record, and one of them settled a clash in silence).
    #[test]
    fn a_friends_change_written_by_finish_makes_no_record_of_yours() {
        use super::super::model::Dot;
        crate::actor::record_in_tests();
        let root = std::env::temp_dir().join(format!("hopper-bridge-finish-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mods")).unwrap();
        std::fs::write(root.join("mods/a.jar"), "a").unwrap();
        std::fs::write(root.join("mods/b.jar"), "b").unwrap();
        let v = serde_json::json!({"name": "T", "format": instances::FORMAT, "addons": [
            {"project_id": 5, "file_name": "a.jar", "name": "A", "enabled": true},
            {"project_id": 6, "file_name": "b.jar", "name": "B", "enabled": true}
        ]});
        std::fs::write(root.join(instances::HOPPER_FILE), serde_json::to_vec(&v).unwrap()).unwrap();
        super::super::local::watch(&root);
        let jobs = crate::jobs::Jobs::default();
        let job = jobs.start("t");
        let fetch = InstFetch { root: root.clone(), job: &job, allow_sources: true, names: HashMap::new(), set_aside: HashMap::new(), found: HashMap::new(), group: "g".into(), adds: Default::default(), javas: Vec::new() };
        let by = Dot { author: "mia".into(), n: 1 };
        let step = |key: &str, from: Value, to: Value| Step { key: Key::Mod(key.into()), from, to, by: by.clone(), name: "Mia".into(), why: Why::Player };
        let on = |f: &str| Value::File { file: f.into(), on: true };
        let off = |f: &str| Value::File { file: f.into(), on: false };
        // Mia turned a off and removed b.
        let plan = ApplyPlan { steps: vec![step("cf:5", on("cf:50"), off("cf:50")), step("cf:6", on("cf:60"), Value::Gone)], ..Default::default() };
        let report = ApplyReport { results: plan.steps.iter().map(|s| super::super::apply::StepResult { key: s.key.clone(), by: s.by.clone(), outcome: Outcome::Done }).collect() };
        fetch.finish(&plan, &report).unwrap();
        let inst = instances::load(&root).unwrap();
        assert_eq!(inst.addons.len(), 1);
        assert!(!inst.addons[0].enabled);
        let own = super::super::local::take(&root);
        assert!(own.is_empty(), "a friend's change was read as the player's own: {own:?}");
        super::super::local::unwatch(&root);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A friend's update to a file named quite differently ("a-3.0.0-beta.5.jar"
    /// to "a-3.0.0.jar") is one "Updated" row of theirs, and the mod keeps
    /// when it was added: reading the instance after the swap used to drop the
    /// old entry first, and the new file then came in as a mod Mia added.
    #[test]
    fn a_friends_update_to_a_very_different_file_name_is_an_update() {
        use super::super::model::Dot;
        crate::actor::record_in_tests();
        let root = std::env::temp_dir().join(format!("hopper-bridge-renamed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mods")).unwrap();
        std::fs::create_dir_all(root.join(".hopper-backups")).unwrap();
        let old = Addon { project_id: 5, file_id: 50, file_name: "a-3.0.0-beta.5.jar".into(), name: "A".into(), enabled: true, class_id: cf::CLASS_MODS, file_date: "2026-01-01T00:00:00Z".into(), date_added: "2026-01-02T03:04:05Z".into(), ..Default::default() };
        let other = Addon { project_id: 6, file_id: 60, file_name: "b.jar".into(), name: "B".into(), enabled: true, class_id: cf::CLASS_MODS, ..Default::default() };
        instances::Instance { root: root.clone(), name: "T".into(), addons: vec![old.clone(), other], ..Default::default() }.save().unwrap();
        let by = Dot { author: "mia".into(), n: 1 };
        // As `apply::run` leaves the folder.
        std::fs::write(root.join("mods/b.jar"), "b").unwrap();
        std::fs::write(root.join("mods/a-3.0.0.jar"), "new").unwrap();
        std::fs::write(root.join(".hopper-backups").join(super::super::apply::set_aside_name(&old.file_name, &by)), "old").unwrap();
        let on = |f: &str| Value::File { file: f.into(), on: true };
        let step = Step { key: Key::Mod("cf:5".into()), from: on("cf:50"), to: on("cf:51"), by: by.clone(), name: "Mia".into(), why: Why::Player };
        let project = cf::Mod { id: 5, name: "A".into(), class_id: Some(cf::CLASS_MODS), ..Default::default() };
        let file = cf::File { id: 51, mod_id: 5, file_name: "a-3.0.0.jar".into(), file_date: "2026-02-01T00:00:00Z".into(), ..Default::default() };
        let names = [("cf:50".to_string(), old.file_name.clone()), ("cf:51".to_string(), file.file_name.clone())].into_iter().collect();
        let found = [("cf:51".to_string(), Ok(Resolved { project, file, from_pack: false, from_link: false }))].into_iter().collect();
        let set_aside = [("cf:50".to_string(), old.clone())].into_iter().collect();
        let jobs = crate::jobs::Jobs::default();
        let job = jobs.start("t");
        let fetch = InstFetch { root: root.clone(), job: &job, allow_sources: true, names, set_aside, found, group: "g".into(), adds: Default::default(), javas: Vec::new() };
        let plan = ApplyPlan { steps: vec![step.clone()], ..Default::default() };
        let report = ApplyReport { results: vec![super::super::apply::StepResult { key: step.key, by, outcome: Outcome::Done }] };
        fetch.finish(&plan, &report).unwrap();
        let rows: Vec<_> = crate::backups::history(&root).into_iter().flat_map(|s| s.files).map(|f| (f.change, f.name.clone(), f.who.map(|w| w.name).unwrap_or_default())).collect();
        assert_eq!(rows, [(crate::backups::Change::Updated, old.file_name.clone(), "Mia".to_string())]);
        assert!(crate::backups::history(&root).iter().flat_map(|s| &s.files).all(|f| f.record.is_none()), "no added record");
        let recs: usize = std::fs::read_dir(root.join(".hopper-backups")).unwrap().flatten().map(|d| crate::actor::read_records(&d.path()).len()).sum();
        assert_eq!(recs, 0, "an added record would surface once the update is undone");
        let now = instances::load(&root).unwrap();
        let a = now.addon_by_file("a-3.0.0.jar").unwrap();
        assert_eq!((now.addons.len(), a.date_added.as_str()), (2, old.date_added.as_str()));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The installers' saves in a friend's step are the friend's, never this
    /// player's own (user report 2026-11-26: applying a friend's update of
    /// five pack mods wrote five records of the receiving player's, which
    /// rolled the update back for the whole group). A lock and a pack mod
    /// turned off go through the same scope as a pack mod's new file and need
    /// no download.
    #[test]
    fn a_friends_step_run_by_the_installers_makes_no_record_of_yours() {
        use super::super::model::Dot;
        crate::actor::record_in_tests();
        let root = std::env::temp_dir().join(format!("hopper-bridge-other-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mods")).unwrap();
        std::fs::write(root.join("mods/a.jar"), "a").unwrap();
        std::fs::write(root.join("mods/b.jar"), "b").unwrap();
        let v = serde_json::json!({"name": "T", "format": instances::FORMAT, "addons": [
            {"project_id": 5, "file_id": 50, "file_name": "a.jar", "name": "A", "enabled": true, "from_pack": true},
            {"project_id": 6, "file_id": 60, "file_name": "b.jar", "name": "B", "enabled": true}
        ]});
        std::fs::write(root.join(instances::HOPPER_FILE), serde_json::to_vec(&v).unwrap()).unwrap();
        super::super::local::watch(&root);
        let _ = super::super::local::take(&root);
        let jobs = crate::jobs::Jobs::default();
        let job = jobs.start("t");
        let fetch = InstFetch { root: root.clone(), job: &job, allow_sources: true, names: HashMap::new(), set_aside: HashMap::new(), found: HashMap::new(), group: "g".into(), adds: Default::default(), javas: Vec::new() };
        let by = Dot { author: "mia".into(), n: 1 };
        let step = |key: Key, from: Value, to: Value| Step { key, from, to, by: by.clone(), name: "Mia".into(), why: Why::Player };
        fetch.apply_other(&step(Key::Mod("cf:5".into()), Value::PackDefault, Value::PackOff)).unwrap();
        fetch.apply_other(&step(Key::Lock("cf:6".into()), Value::Gone, Value::Text("all".into()))).unwrap();
        let inst = instances::load(&root).unwrap();
        assert!(!inst.addons.iter().find(|a| a.project_id == 5).unwrap().enabled, "the pack mod was turned off");
        assert!(inst.addons.iter().find(|a| a.project_id == 6).unwrap().locked, "the lock is on");
        let own = super::super::local::take(&root);
        assert!(own.is_empty(), "a friend's step was read as the player's own: {own:?}");
        super::super::local::unwatch(&root);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_friends_removal_shows_in_history_under_their_name() {
        use super::super::model::Dot;
        let root = std::env::temp_dir().join(format!("hopper-bridge-hist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".hopper-backups")).unwrap();
        std::fs::create_dir_all(root.join("mods")).unwrap();
        // Reading the folder already dropped the mod's record (its jar was moved).
        let v = serde_json::json!({"name": "T", "format": instances::FORMAT, "addons": []});
        std::fs::write(root.join(instances::HOPPER_FILE), serde_json::to_vec(&v).unwrap()).unwrap();
        let by = Dot { author: "mia".into(), n: 1 };
        // What `apply::run` did before `finish`: the jar is set aside flat.
        std::fs::write(root.join(".hopper-backups").join(super::super::apply::set_aside_name("b.jar", &by)), "b").unwrap();
        let jobs = crate::jobs::Jobs::default();
        let job = jobs.start("t");
        let mut names = HashMap::new();
        names.insert("cf:60".to_string(), "b.jar".to_string());
        let fetch = InstFetch { root: root.clone(), job: &job, allow_sources: true, names, set_aside: HashMap::new(), found: HashMap::new(), group: "g".into(), adds: Default::default(), javas: Vec::new() };
        let step = Step { key: Key::Mod("cf:6".into()), from: Value::File { file: "cf:60".into(), on: true }, to: Value::Gone, by: by.clone(), name: "Mia".into(), why: Why::Player };
        let plan = ApplyPlan { steps: vec![step.clone()], ..Default::default() };
        let report = ApplyReport { results: vec![super::super::apply::StepResult { key: step.key, by, outcome: Outcome::Done }] };
        fetch.finish(&plan, &report).unwrap();
        assert!(!root.join(".hopper-backups").join("b.jar.mia-1").exists(), "the jar stayed loose, outside History");
        let sets = crate::backups::history(&root);
        let file = sets.iter().flat_map(|s| s.files.iter()).find(|f| f.name == "b.jar").expect("the removal is in History");
        assert_eq!(file.who.as_ref().map(|w| w.name.as_str()), Some("Mia"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A friend's Java arguments land with this PC's memory kept, show in
    /// History under their name as one row, and its Undo puts this PC's
    /// arguments back (and is shared as the player's undo). A friend's
    /// memory is cut to what this PC has.
    #[test]
    fn a_friends_java_settings_land_in_history_and_undo_back() {
        use super::super::model::Dot;
        crate::actor::record_in_tests();
        let root = std::env::temp_dir().join(format!("hopper-bridge-java-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mods")).unwrap();
        let v = serde_json::json!({"name": "T", "format": instances::FORMAT, "addons": [], "game_version": "1.21.1",
            "settings": {"memory_mb": 6144, "java_args": "-Xms2G -Xmx6G -XX:+UseG1GC"}});
        std::fs::write(root.join(instances::HOPPER_FILE), serde_json::to_vec(&v).unwrap()).unwrap();
        super::super::local::watch(&root);
        let jobs = crate::jobs::Jobs::default();
        let job = jobs.start("t");
        let fetch = InstFetch { root: root.clone(), job: &job, allow_sources: true, names: HashMap::new(), set_aside: HashMap::new(), found: HashMap::new(), group: "g".into(), adds: Default::default(), javas: Vec::new() };
        let step = |key: Key, to: &str| Step { key, from: Value::Gone, to: Value::Text(to.into()), by: Dot { author: "mia".into(), n: 1 }, name: "Mia".into(), why: Why::Player };
        fetch.apply_other(&step(Key::JvmArgs, "-XX:+UseZGC -XX:+ZGenerational")).unwrap();
        let s = instances::load(&root).unwrap().settings;
        assert_eq!(s.java_args, "-Xms2G -Xmx6G -XX:+UseZGC -XX:+ZGenerational");
        assert_eq!(s.memory_mb, 6144);
        // No change of this player's comes back from the friend's save.
        assert!(super::super::local::take(&root).is_empty());
        let rows: Vec<_> = crate::backups::history(&root).into_iter().flat_map(|s| s.files).collect();
        let row = rows.iter().find(|f| f.name == "Java arguments").expect("the change is in History");
        assert_eq!(row.change, crate::backups::Change::Edited);
        assert_eq!(row.who.as_ref().map(|w| w.name.as_str()), Some("Mia"));
        assert!(row.detail().contains("-XX:+UseG1GC"), "{}", row.detail());
        let mut inst = instances::load(&root).unwrap();
        crate::undo::undo(&mut inst, row).unwrap();
        let s = instances::load(&root).unwrap().settings;
        assert_eq!(s.java_args, "-Xms2G -Xmx6G -XX:+UseG1GC");
        let edits = super::super::local::take(&root);
        assert_eq!(edits.len(), 1, "{edits:?}");
        assert_eq!((edits[0].key.clone(), edits[0].why.clone()), (Key::JvmArgs, Why::undo_of_last()));
        // The same one row, undone; Redo takes the friend's again.
        let java = || crate::backups::rows(&root).into_iter().flat_map(|s| s.files).filter(|f| f.name == "Java arguments").collect::<Vec<_>>();
        let rows = java();
        assert_eq!((rows.len(), rows[0].row.undone.is_some()), (1, true));
        assert!(rows[0].detail().contains("-XX:+UseG1GC"), "{}", rows[0].detail());
        crate::undo::undo(&mut inst, &rows[0]).unwrap();
        assert_eq!(instances::load(&root).unwrap().settings.java_args, "-Xms2G -Xmx6G -XX:+UseZGC -XX:+ZGenerational");
        assert_eq!((java().len(), java()[0].row.undone.is_some()), (1, false));
        crate::undo::undo(&mut inst, &java()[0]).unwrap();
        super::super::local::take(&root);
        // Far more memory than any PC has: cut to this one's.
        fetch.apply_other(&step(Key::Memory, "-/99999999")).unwrap();
        let s = instances::load(&root).unwrap().settings;
        let max = crate::jvm_args::memory_max_mb(u64::from(crate::memory::pc_mb()));
        assert_eq!(s.memory_mb, max.max(1));
        assert!(s.java_args.contains("-XX:+UseG1GC"), "{}", s.java_args);
        super::super::local::unwatch(&root);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The row of a friend's removal or roll back names the mod and its site,
    /// like the row of an add does, not only the jar (seen: "Bob removed
    /// appleskin-fabric-mc26.2-3.0.10.jar · No download source").
    #[test]
    fn a_friends_removal_in_history_names_the_mod() {
        use super::super::model::Dot;
        let root = std::env::temp_dir().join(format!("hopper-bridge-hist-name-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".hopper-backups")).unwrap();
        std::fs::create_dir_all(root.join("mods")).unwrap();
        let v = serde_json::json!({"name": "T", "format": instances::FORMAT, "addons": []});
        std::fs::write(root.join(instances::HOPPER_FILE), serde_json::to_vec(&v).unwrap()).unwrap();
        let by = Dot { author: "bob".into(), n: 1 };
        std::fs::write(root.join(".hopper-backups").join(super::super::apply::set_aside_name("appleskin-fabric-mc26.2-3.0.10.jar", &by)), "x").unwrap();
        let jobs = crate::jobs::Jobs::default();
        let job = jobs.start("t");
        let jar = Addon { project_id: 7, file_id: 70, file_name: "appleskin-fabric-mc26.2-3.0.10.jar".into(), name: "AppleSkin".into(), mr_version: "AAAA".into(), enabled: true, ..Default::default() };
        let (mut names, mut set_aside) = (HashMap::new(), HashMap::new());
        names.insert("mr:AAAA".to_string(), jar.file_name.clone());
        set_aside.insert("mr:AAAA".to_string(), jar);
        let fetch = InstFetch { root: root.clone(), job: &job, allow_sources: true, names, set_aside, found: HashMap::new(), group: "g".into(), adds: Default::default(), javas: Vec::new() };
        let step = Step { key: Key::Mod("mr:7".into()), from: Value::File { file: "mr:AAAA".into(), on: true }, to: Value::Gone, by: by.clone(), name: "Bob".into(), why: Why::Player };
        let plan = ApplyPlan { steps: vec![step.clone()], ..Default::default() };
        let report = ApplyReport { results: vec![super::super::apply::StepResult { key: step.key, by, outcome: Outcome::Done }] };
        fetch.finish(&plan, &report).unwrap();
        let sets = crate::backups::history(&root);
        let file = sets.iter().flat_map(|s| s.files.iter()).find(|f| f.name == "appleskin-fabric-mc26.2-3.0.10.jar").expect("the removal is in History");
        assert_eq!(file.title(), "AppleSkin");
        assert_eq!(file.site(), "Modrinth");
        assert!(!file.detail().contains("No download source"), "{}", file.detail());
        assert_eq!(file.who.as_ref().map(|w| w.name.as_str()), Some("Bob"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// ATM10 on disk (option 1's state): the listed CC: Tweaked 1.113.1 and
    /// the override 1.120.2 are a pair the pack ships. A friend's removal of
    /// either, as a pack removal or as a plain jar's, leaves both files and
    /// both rows; turning one off still works.
    #[test]
    fn a_friends_removal_of_a_copy_the_pack_ships_twice_leaves_file_and_row() {
        use super::super::model::Dot;
        use crate::modpack::cc_fixture::*;
        let (_, root) = atm10_broken("bridge-twins");
        let inst = instances::load(&root).unwrap();
        let before = hashes(&root);
        let manifest = Key::Mod("cf:282001".into());
        let over = key_of(inst.addon_by_file(OVERRIDE_JAR).unwrap());
        assert_eq!(super::super::local::pack_twins(&inst), [manifest.clone(), over.clone()].into_iter().collect());
        let by = Dot { author: "mia".into(), n: 1 };
        let step = |key: &Key, from: Value, to: Value| Step { key: key.clone(), from, to, by: by.clone(), name: "Mia".into(), why: Why::Player };
        let plain = Value::File { file: "cf:5714512".into(), on: true };
        let mut plan = ApplyPlan {
            steps: vec![
                step(&manifest, Value::PackDefault, Value::PackRemoved),
                step(&manifest, plain.clone(), Value::Gone),
                step(&over, Value::PackDefault, Value::Gone),
                step(&manifest, Value::PackDefault, Value::File { file: "cf:9".into(), on: true }),
                step(&Key::Mod("cf:324717".into()), Value::PackDefault, Value::PackOff),
            ],
            ..Default::default()
        };
        assert_eq!(keep_pack_twins(&inst, &Default::default(), &mut plan), 4);
        assert_eq!(plan.steps.len(), 1, "only Jade's turn-off is left");
        // The same steps straight at the installer (the engine's list a tick
        // old, or no list): nothing is removed.
        let jobs = crate::jobs::Jobs::default();
        let job = jobs.start("t");
        let fetch = InstFetch { root: root.clone(), job: &job, allow_sources: true, names: HashMap::new(), set_aside: HashMap::new(), found: HashMap::new(), group: "g".into(), adds: Default::default(), javas: Vec::new() };
        fetch.apply_other(&step(&manifest, Value::PackDefault, Value::PackRemoved)).unwrap();
        fetch.apply_other(&step(&over, Value::PackDefault, Value::Gone)).unwrap();
        // And the whole plan through `apply::run` on the real folder.
        let report = super::super::apply::run(&root, &plan, &fetch, &job);
        assert!(report.results.iter().all(|r| r.outcome == Outcome::Done), "{report:?}");
        let after = instances::load(&root).unwrap();
        assert!(after.addon_by_file(MANIFEST_JAR).is_some_and(|a| a.from_pack), "the listed copy's row stays");
        assert!(after.addon_by_file(OVERRIDE_JAR).is_some_and(|a| a.from_pack), "the override's row stays");
        assert!(!after.addon_by_file("jade.jar").unwrap().enabled, "a turn-off still lands");
        let mut expect = before.clone();
        let jade = expect.remove("jade.jar").unwrap();
        let now = hashes(&root);
        assert_eq!(now.get("jade.jar.disabled"), Some(&jade), "Jade only renamed");
        assert_eq!(now.into_iter().filter(|(k, _)| k != "jade.jar.disabled").collect::<std::collections::BTreeMap<_, _>>(), expect, "no other jar was touched");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The leader's PC (the one whose friend sync once broke the row): its
    /// engine still has the listed copy as a plain jar from that time. Once
    /// the pair is known nothing differs, nothing is shared, a removal is
    /// refused, and three more passes change nothing.
    #[test]
    fn the_leader_shares_no_removal_of_a_copy_the_pack_ships_twice() {
        use crate::modpack::cc_fixture::*;
        let (_, root) = atm10_broken("bridge-leader");
        let before = hashes(&root);
        let inst = instances::load(&root).unwrap();
        let snap = super::super::local::snapshot(&inst);
        let mut e = super::super::Engine::new("pack", "lead", "Lead");
        e.applied = snap.values.clone();
        let manifest = Key::Mod("cf:282001".into());
        e.applied.insert(manifest.clone(), Value::File { file: "cf:5714512".into(), on: true });
        assert_ne!(e.applied.get(&manifest), snap.values.get(&manifest), "before: what was applied isn't what's on disk");
        assert!(e.keep_pack_jars(super::super::local::pack_twins(&inst), &snap));
        for _ in 0..3 {
            assert!(e.drift(&snap).is_empty());
            assert!(super::super::local::share_edits(&e.drift(&snap), "b").is_empty());
            assert!(e.plan().steps.is_empty());
            assert!(!e.keep_pack_jars(super::super::local::pack_twins(&inst), &snap), "nothing moves again");
        }
        let dot = e.record(super::super::Edit { key: manifest.clone(), now: Value::PackRemoved, why: Why::Player, batch: String::new() }, 0);
        assert_eq!(dot.n, 0);
        assert!(e.log.changes.is_empty(), "no record to send");
        assert_eq!(hashes(&root), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn replaying_a_removal_after_the_jar_left_for_history_clears_drift() {
        use super::super::{Arrival, Engine, local};
        let root = dh_instance("replay-removal", &[]);
        let snap = local::snapshot(&instances::load(&root).unwrap());
        let key = Key::Mod("mr:DHSEED01".into());
        let mut e = Engine::new("copy", "noah", "Noah");
        e.applied = snap.values.clone();
        e.receive(mias_changes("copy", &snap, &[(key.clone(), Value::Gone)], "noah"), Arrival { seq: 1, at: 100 });
        // The swap and History finished, but the engine hasn't saved the result.
        let plan = e.plan();
        apply_like_the_app(&root, &mut e.clone(), &plan);
        let disk = local::snapshot(&instances::load(&root).unwrap());
        assert_eq!(e.drift(&disk).len(), 1);
        let report = apply_like_the_app(&root, &mut e, &plan);
        assert_eq!(report.results[0].outcome, Outcome::Done);
        assert_eq!(e.applied[&key], Value::Gone);
        assert!(e.drift(&disk).is_empty());
        assert!(e.plan().steps.is_empty());
        assert!(e.unacked_by("mia").is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn opting_in_takes_args_without_publishing_the_java_kept_until_download() {
        use super::super::{Arrival, Engine, local};
        let root = dh_instance("java-switch", &[]);
        let mut inst = instances::load(&root).unwrap();
        inst.game_version = "1.21.1".into();
        inst.settings.java_args = "-Xmx6G -XX:+UseG1GC".into();
        inst.settings.memory_mb = 6144;
        inst.settings.java_path = "minecraft25".into();
        inst.save().unwrap();
        local::watch(&root);
        let snap = local::snapshot(&inst);
        let args = "-XX:+UnlockExperimentalVMOptions -XX:+UseJVMCICompiler";
        let settings = [(Key::JvmArgs, Value::Text(args.into())), (Key::Java, Value::Text("graalvm-community 25".into()))];
        let mut e = Engine::new("copy", "noah", "Noah");
        e.applied = snap.values.clone();
        e.receive(mias_changes("copy", &snap, &settings, "noah"), Arrival { seq: 1, at: 100 });
        assert_eq!(e.switch(&Key::JvmArgs, true, Value::Text("-XX:+UseG1GC".into())), None);
        assert_eq!(e.switch(&Key::Java, true, Value::Text("minecraft 25".into())), None);
        let plan = e.plan();
        apply_like_the_app(&root, &mut e, &plan);
        let s = instances::load(&root).unwrap().settings;
        assert_eq!(s.java_args, format!("-Xmx6G {args}"));
        assert_eq!(s.memory_mb, 6144);
        assert_eq!(s.java_path, "minecraft25");
        assert_eq!(e.applied[&Key::Java], settings[1].1);
        assert!(local::take(&root).is_empty());
        assert!(e.unacked_by("mia").is_empty());
        local::unwatch(&root);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The changes Mia records and posts to `to`.
    fn mias_changes(copy: &str, snap: &super::super::Snapshot, keys: &[(Key, Value)], to: &str) -> super::super::wire::Packet {
        use super::super::wire::{Packet, WIRE_VERSION};
        let mut mia = super::super::Engine::new(copy, "mia", "Mia");
        mia.applied = snap.values.clone();
        mia.new_member(to);
        for (key, now) in keys {
            if key.is_java() {
                mia.shared.insert(key.clone());
            }
            let dot = mia.record(super::super::Edit { key: key.clone(), now: now.clone(), why: Why::Player, batch: String::new() }, 0);
            assert!(dot.n > 0, "Mia's Hopper records the change");
        }
        let out = mia.outbox(&[to.to_string()], snap, 0).into_iter().next().expect("Mia posts");
        let mut copies = std::collections::BTreeMap::new();
        copies.insert(copy.to_string(), (out.body.clone(), out.status.clone(), out.hash.clone()));
        Packet { version: WIRE_VERSION, from: "mia".into(), group: "g".into(), copies }
    }

    /// What `Store::sync_apply` does with a plan on the real folder: the
    /// apply-time guard, the installer, the records, then the engine.
    fn apply_like_the_app(root: &Path, e: &mut super::super::Engine, plan: &ApplyPlan) -> ApplyReport {
        let inst = instances::load(root).unwrap();
        let mut plan = plan.clone();
        prepare_plan(&inst, &e.pack_keeps, &mut plan);
        let jobs = crate::jobs::Jobs::default();
        let job = jobs.start("t");
        let fetch = InstFetch::prepare(&inst, &plan, true, "g", &job);
        let report = super::super::apply::run(root, &plan, &fetch, &job);
        fetch.finish(&plan, &report).unwrap();
        e.applied(&report);
        report
    }

    /// GAP A, follower side. Run 1 saved the engine (its list of the pack's
    /// twins is not saved). Hopper closes; Mia's removal of both CC: Tweaked
    /// copies is waiting. Run 2 loads the engine from disk and takes Mia's
    /// event in before any tick names the twins (the app's "early" events).
    /// The first plan of the fresh engine does name the removals, so the
    /// proof is that the apply path itself drops them: both jars keep their
    /// hashes and both rows stay the pack's, through three more passes.
    #[test]
    fn after_a_restart_a_friends_waiting_removal_of_a_copy_the_pack_ships_twice_leaves_both_jars() {
        use crate::modpack::cc_fixture::*;
        let (_, root) = atm10_broken("bridge-restart-follower");
        let data = root.with_file_name(format!("{}-data", root.file_name().unwrap().to_string_lossy()));
        let _ = std::fs::remove_dir_all(&data);
        let before = hashes(&root);
        let inst = instances::load(&root).unwrap();
        let snap = super::super::local::snapshot(&inst);
        let manifest = Key::Mod("cf:282001".into());
        let over = key_of(inst.addon_by_file(OVERRIDE_JAR).unwrap());
        // Run 1: the engine as the app sets it up and saves it.
        let mut run1 = super::super::Engine::new("copy", "lead", "Lead");
        run1.applied = snap.values.clone();
        run1.new_member("mia");
        run1.set_trust("mia", super::super::Trust::Auto);
        run1.keep_pack_jars(super::super::local::pack_twins(&inst), &snap);
        assert!(!run1.pack_keeps.is_empty());
        super::super::store::save(&data, &run1).unwrap();
        drop(run1);
        // Run 2: fresh from disk, nothing set by a tick yet.
        let mut e = super::super::store::load(&data, "copy").unwrap().expect("saved engine reads back");
        assert_eq!(e.pack_keeps, super::super::local::pack_twins(&inst), "the twins are saved");
        // A state file from before they were saved has none: the window.
        e.pack_keeps.clear();
        e.pack_keeps_at = None;
        let packet = mias_changes("copy", &snap, &[(manifest.clone(), Value::PackRemoved), (over.clone(), Value::PackRemoved)], "lead");
        e.receive(packet, super::super::Arrival { seq: 1, at: 100 });
        let raw = e.plan();
        let removals: Vec<&Key> = raw.steps.iter().filter(|s| matches!(s.to, Value::Gone | Value::PackRemoved)).map(|s| &s.key).collect();
        assert!(removals.contains(&&manifest) && removals.contains(&&over), "the fresh engine plans both removals: {raw:?}");
        // The worst order: that plan goes straight to the apply path.
        let report = apply_like_the_app(&root, &mut e, &raw);
        assert!(report.results.iter().all(|r| r.key != manifest && r.key != over), "the guard took both steps out: {report:?}");
        assert_eq!(hashes(&root), before, "no jar deleted, moved or written over");
        let after = instances::load(&root).unwrap();
        assert!(after.addon_by_file(MANIFEST_JAR).is_some(), "the listed copy's row stays");
        assert!(after.addon_by_file(OVERRIDE_JAR).is_some_and(|a| a.from_pack), "the override's row stays the pack's");
        // Each step straight at the installer, without the plan guard: still nothing.
        let jobs = crate::jobs::Jobs::default();
        let job = jobs.start("t");
        let fetch = InstFetch::prepare(&after, &raw, true, "g", &job);
        for s in &raw.steps {
            fetch.apply_other(s).unwrap();
        }
        assert_eq!(hashes(&root), before, "the installer's own guard keeps both");
        // The app's first tick names the twins; from then on nothing is planned.
        for _ in 0..3 {
            let inst = instances::load(&root).unwrap();
            let snap = super::super::local::snapshot(&inst);
            e.keep_pack_jars(super::super::local::pack_twins(&inst), &snap);
            assert!(e.plan().steps.iter().all(|s| s.key != manifest && s.key != over), "{:?}", e.plan());
            assert!(e.drift(&snap).is_empty(), "no \"This PC differs\"");
            let outs = e.outbox(&["mia".to_string()], &snap, 0);
            assert!(outs.iter().all(|o| match &o.body {
                super::super::wire::Body::Tail(c) | super::super::wire::Body::Checkpoint(c) => c.iter().all(|c| c.dot.author != "lead"),
            }), "this PC shares nothing of its own");
            let plan = e.plan();
            apply_like_the_app(&root, &mut e, &plan);
            assert_eq!(hashes(&root), before);
        }
        super::super::local::unwatch(&root);
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// GAP A, leader side. The saved engine still holds the listed copy as a
    /// plain jar (the old broken row), and the player removed CC: Tweaked by
    /// hand in run 1 (not recorded: the twins were known). After a restart
    /// the fresh engine's first pass, in the app's order, makes no record,
    /// no drift and nothing to post.
    #[test]
    fn after_a_restart_the_leader_shares_no_removal_of_a_copy_the_pack_ships_twice() {
        use crate::modpack::cc_fixture::*;
        let (_, root) = atm10_broken("bridge-restart-leader");
        let data = root.with_file_name(format!("{}-data", root.file_name().unwrap().to_string_lossy()));
        let _ = std::fs::remove_dir_all(&data);
        let before = hashes(&root);
        let inst = instances::load(&root).unwrap();
        let snap = super::super::local::snapshot(&inst);
        let manifest = Key::Mod("cf:282001".into());
        let over = key_of(inst.addon_by_file(OVERRIDE_JAR).unwrap());
        let mut run1 = super::super::Engine::new("copy", "lead", "Lead");
        run1.applied = snap.values.clone();
        run1.applied.insert(manifest.clone(), Value::File { file: "cf:5714512".into(), on: true });
        run1.new_member("mia");
        run1.keep_pack_jars(super::super::local::pack_twins(&inst), &snap);
        for k in [&manifest, &over] {
            assert_eq!(run1.record(super::super::Edit { key: k.clone(), now: Value::PackRemoved, why: Why::Player, batch: String::new() }, 0).n, 0);
        }
        super::super::store::save(&data, &run1).unwrap();
        drop(run1);
        let mut e = super::super::store::load(&data, "copy").unwrap().unwrap();
        // The worst case: a state file from before the twins were saved.
        e.pack_keeps.clear();
        e.pack_keeps_at = None;
        assert!(e.log.changes.is_empty(), "run 1 recorded nothing");
        // The tick's order: twins first, then the player's edits, then post.
        e.keep_pack_jars(super::super::local::pack_twins(&inst), &snap);
        for k in [&manifest, &over] {
            assert_eq!(e.record(super::super::Edit { key: k.clone(), now: Value::PackRemoved, why: Why::Player, batch: String::new() }, 0).n, 0);
        }
        for _ in 0..3 {
            assert!(e.drift(&snap).is_empty());
            assert!(super::super::local::share_edits(&e.drift(&snap), "b").is_empty());
            assert!(e.log.changes.is_empty(), "no record to send");
            let outs = e.outbox(&["mia".to_string()], &snap, 0);
            assert!(outs.iter().all(|o| match &o.body {
                super::super::wire::Body::Tail(c) | super::super::wire::Body::Checkpoint(c) => c.is_empty(),
            }), "nothing posted but the status");
            assert!(e.plan().steps.is_empty());
        }
        assert_eq!(hashes(&root), before);
        super::super::local::unwatch(&root);
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// One copy gone by hand while Hopper was closed (or in a run before):
    /// after the restart the pair isn't on disk any more, but a friend's
    /// waiting removal must still never delete the copy that is left.
    #[test]
    fn after_a_restart_with_one_copy_deleted_by_hand_a_friends_removal_leaves_the_other() {
        use crate::modpack::cc_fixture::*;
        for (gone, left) in [(MANIFEST_JAR, OVERRIDE_JAR), (OVERRIDE_JAR, MANIFEST_JAR)] {
            let (_, root) = atm10_broken(&format!("bridge-restart-one-gone-{}", gone.len()));
            let data = root.with_file_name(format!("{}-data", root.file_name().unwrap().to_string_lossy()));
            let _ = std::fs::remove_dir_all(&data);
            let inst = instances::load(&root).unwrap();
            let snap = super::super::local::snapshot(&inst);
            let manifest = Key::Mod("cf:282001".into());
            let over = key_of(inst.addon_by_file(OVERRIDE_JAR).unwrap());
            // Run 1: the pair is known; Mia's removal of both comes in and is ignored.
            let mut run1 = super::super::Engine::new("copy", "lead", "Lead");
            run1.applied = snap.values.clone();
            run1.new_member("mia");
            run1.keep_pack_jars(super::super::local::pack_twins(&inst), &snap);
            let packet = mias_changes("copy", &snap, &[(manifest.clone(), Value::PackRemoved), (over.clone(), Value::PackRemoved)], "lead");
            run1.receive(packet, super::super::Arrival { seq: 1, at: 100 });
            assert!(run1.plan().steps.is_empty(), "run 1 applies nothing");
            super::super::store::save(&data, &run1).unwrap();
            drop(run1);
            // Closed: one copy deleted by hand. Run 2 reads the saved engine.
            std::fs::remove_file(root.join("mods").join(gone)).unwrap();
            let before = hashes(&root);
            let mut e = super::super::store::load(&data, "copy").unwrap().unwrap();
            let inst = instances::load(&root).unwrap();
            let snap = super::super::local::snapshot(&inst);
            e.keep_pack_jars(super::super::local::pack_twins(&inst), &snap);
            for _ in 0..3 {
                let plan = e.plan();
                apply_like_the_app(&root, &mut e, &plan);
                assert!(hashes(&root).contains_key(left), "the last copy of CC: Tweaked ({left}) was deleted: {plan:?}");
                assert_eq!(hashes(&root), before);
                // The copy deleted by hand is no change to share either.
                let edit = super::super::Edit { key: if gone == MANIFEST_JAR { manifest.clone() } else { over.clone() }, now: Value::PackRemoved, why: Why::Player, batch: String::new() };
                assert_eq!(e.record(edit, 0).n, 0);
                assert!(e.drift(&snap).is_empty(), "no \"This PC differs\" for the copy deleted by hand");
                let snap2 = super::super::local::snapshot(&instances::load(&root).unwrap());
                e.keep_pack_jars(super::super::local::pack_twins(&instances::load(&root).unwrap()), &snap2);
                super::super::store::save(&data, &e).unwrap();
                e = super::super::store::load(&data, "copy").unwrap().unwrap();
            }
            super::super::local::unwatch(&root);
            let _ = std::fs::remove_dir_all(&root);
            let _ = std::fs::remove_dir_all(&data);
        }
    }

    /// The pair's list belongs to the pack version: an update starts it
    /// again from what the new version ships.
    #[test]
    fn a_pack_update_starts_the_list_of_copies_the_pack_ships_twice_again() {
        let mut e = super::super::Engine::new("copy", "lead", "Lead");
        let a = Key::Mod("cf:1".into());
        let snap = |pack: &str| super::super::Snapshot {
            values: [(Key::Pack, Value::Text(pack.into())), (a.clone(), Value::PackDefault)].into_iter().collect(),
            ..Default::default()
        };
        assert!(e.keep_pack_jars([a.clone()].into_iter().collect(), &snap("cf:9/1")));
        assert!(!e.keep_pack_jars(Default::default(), &snap("cf:9/1")), "sticky under the same version");
        assert!(e.pack_keeps.contains(&a));
        assert!(e.keep_pack_jars(Default::default(), &snap("cf:9/2")));
        assert!(e.pack_keeps.is_empty(), "a new pack version starts again");
    }

    #[test]
    fn only_plain_jars_are_swapped_as_files() {
        let f = |v: Value, w: Value| Step {
            key: Key::Mod("cf:1".into()),
            from: v,
            to: w,
            by: super::super::model::Dot { author: "a".into(), n: 1 },
            name: "Mia".into(),
            why: super::super::model::Why::Player,
        };
        let on = Value::File { file: "cf:2".into(), on: true };
        assert!(is_jar_step(&f(Value::Gone, on.clone())));
        assert!(is_jar_step(&f(on.clone(), Value::Gone)));
        assert!(!is_jar_step(&f(Value::PackDefault, on)));
        assert!(!is_jar_step(&f(Value::Gone, Value::PackOff)));
    }

    /// Sender -> receiver for a mod added from a GitHub link: what Mia's PC
    /// records is resolved on Noah's PC, the file lands and the record is
    /// read back from disk (as after a restart). Noah's mod follows the same
    /// source under the same id, so it has a name, a page and updates.
    #[test]
    fn a_github_mod_from_a_friend_is_identified_after_it_lands() {
        use super::super::model::Dot;
        use crate::sources::{Kind, ModSource};
        crate::actor::record_in_tests();
        let src = ModSource {
            kind: Kind::GitHub,
            url: "Owner/Tweaks".into(),
            pattern: crate::sources::pattern_of("tweaks-1.2.jar"),
            seen: "v1.2".into(),
            sha256: crate::javadl::sha256_hex(b"tweaks 1.2"),
            publisher: "Owner/Tweaks".into(),
            ..Default::default()
        };
        let mine = Addon { project_id: crate::sources::project_id(&src), file_name: "tweaks-1.2.jar".into(), name: "Tweaks".into(), enabled: true, source: Some(src.clone()), ..Default::default() };
        let (key, file) = (key_of(&mine), super::super::local::file_of(&mine));
        let root = std::env::temp_dir().join(format!("hopper-bridge-gh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mods")).unwrap();
        let v = serde_json::json!({"name": "T", "format": instances::FORMAT, "addons": []});
        std::fs::write(root.join(instances::HOPPER_FILE), serde_json::to_vec(&v).unwrap()).unwrap();
        let by = Dot { author: "mia".into(), n: 7 };
        let step = Step { key: key.clone(), from: Value::Gone, to: Value::File { file: file.clone(), on: true }, by: by.clone(), name: "Mia".into(), why: Why::Player };
        let plan = ApplyPlan { steps: vec![step.clone()], ..Default::default() };
        let jobs = crate::jobs::Jobs::default();
        let job = jobs.start("t");
        let inst = instances::load(&root).unwrap();
        let fetch = InstFetch::prepare(&inst, &plan, false, "g", &job);
        assert!(matches!(fetch.found.get(&file), Some(Ok(_))), "the link resolved without asking GitHub");
        // What `apply::run` would download.
        std::fs::write(root.join("mods/tweaks-1.2.jar"), "tweaks 1.2").unwrap();
        let report = ApplyReport { results: vec![super::super::apply::StepResult { key: step.key, by, outcome: Outcome::Done }] };
        fetch.finish(&plan, &report).unwrap();
        let inst = instances::load(&root).unwrap();
        assert_eq!(inst.addons.len(), 1);
        let theirs = &inst.addons[0];
        assert_eq!(theirs.source.as_ref().map(|s| s.key()), Some(src.key()), "the source came along");
        assert_eq!(theirs.project_id, mine.project_id);
        assert_eq!(key_of(theirs), key);
        assert_eq!(super::super::local::file_of(theirs), file, "read back as the file the group has");
        assert_eq!(theirs.name, "tweaks", "named like a share code's pinned file, not \"tweaks-1.2\"");
        assert!(crate::sources::known_source(theirs.project_id).is_some(), "the update check knows where to look");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Downloads nothing: writes the bytes a test says, names files like the
    /// app's fetch.
    struct Bytes<'a>(&'a InstFetch<'a>, &'static [u8]);

    impl Fetch for Bytes<'_> {
        fn fetch(&self, _file: &str, into: &Path) -> anyhow::Result<()> {
            Ok(std::fs::write(into, self.1)?)
        }

        fn file_name(&self, key: &Key, file: &str) -> String {
            self.0.file_name(key, file)
        }
    }

    /// Jar Share then a source: Mia sent a jar on no mod site (Noah got it
    /// as a plain jar, `src:<file>`), then she followed its GitHub repo. The
    /// group hears the plain jar gone and the GitHub mod added, as one batch.
    /// Noah ends with one copy of the mod, following the same source under
    /// the same id as Mia's, not the plain jar.
    #[test]
    fn a_shared_jar_its_sender_then_follows_on_github_is_identified_here_too() {
        use super::super::model::Dot;
        use crate::sources::{Kind, ModSource};
        crate::actor::record_in_tests();
        const JAR: &[u8] = b"tweaks 1.2";
        let src = ModSource {
            kind: Kind::GitHub,
            url: "Owner/Tweaks".into(),
            pattern: crate::sources::pattern_of("tweaks-1.2.jar"),
            seen: "v1.2".into(),
            sha256: crate::javadl::sha256_hex(JAR),
            publisher: "Owner/Tweaks".into(),
            ..Default::default()
        };
        let mine = Addon { project_id: crate::sources::project_id(&src), file_name: "tweaks-1.2.jar".into(), name: "Tweaks".into(), enabled: true, source: Some(src.clone()), ..Default::default() };
        for remove_first in [true, false] {
            let root = std::env::temp_dir().join(format!("hopper-bridge-gh-js-{remove_first}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("mods")).unwrap();
            std::fs::write(root.join("mods/tweaks-1.2.jar"), JAR).unwrap();
            // What Jar Share's "Get it" left (`jarshare::install::add_entry`).
            let v = serde_json::json!({"name": "T", "format": instances::FORMAT, "addons": [
                {"file_name": "tweaks-1.2.jar", "name": "Tweaks", "enabled": true}
            ]});
            std::fs::write(root.join(instances::HOPPER_FILE), serde_json::to_vec(&v).unwrap()).unwrap();
            let inst = instances::load(&root).unwrap();
            let bare = Key::Mod("src:tweaks-1.2.jar".into());
            assert_eq!(key_of(&inst.addons[0]), bare);
            let by = Dot { author: "mia".into(), n: 8 };
            let gone = Step { key: bare.clone(), from: Value::File { file: "tweaks-1.2.jar".into(), on: true }, to: Value::Gone, by: by.clone(), name: "Mia".into(), why: Why::Player };
            let add = Step { key: key_of(&mine), from: Value::Gone, to: Value::File { file: super::super::local::file_of(&mine), on: true }, by: Dot { n: 9, ..by }, name: "Mia".into(), why: Why::Player };
            let steps = if remove_first { vec![gone, add] } else { vec![add, gone] };
            let plan = ApplyPlan { steps, ..Default::default() };
            let jobs = crate::jobs::Jobs::default();
            let job = jobs.start("t");
            let fetch = InstFetch::prepare(&inst, &plan, true, "g", &job);
            let report = super::super::apply::run(&root, &plan, &Bytes(&fetch, JAR), &job);
            assert!(report.results.iter().all(|r| r.outcome == Outcome::Done), "{remove_first}: {:?}", report.results);
            fetch.finish(&plan, &report).unwrap();
            let inst = instances::load(&root).unwrap();
            let rows: Vec<(String, Key)> = inst.addons.iter().map(|a| (a.file_name.clone(), key_of(a))).collect();
            assert_eq!(rows, vec![("tweaks-1.2.jar".to_string(), key_of(&mine))], "{remove_first}: one copy, the GitHub one");
            assert_eq!(inst.addons[0].project_id, mine.project_id);
            assert_eq!(mods_of(&root), vec!["tweaks-1.2.jar".to_string()], "{remove_first}");
            let _ = std::fs::remove_dir_all(&root);
        }
    }
}
