//! Adding, updating, toggling and removing projects in an instance.
//! Nothing is deleted outright: replaced and removed files go to the
//! instance's `.hopper-backups` folder.

use crate::cf::{self, Loader};
use crate::instances::{Addon, Instance, env_from_tags, folder_for_class};
use crate::jobs::Job;
use crate::sync::backup_into;
use anyhow::Context;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;

pub fn loader_of(inst: &Instance) -> Loader {
    Loader::from_loader_id(&inst.loader)
}

pub fn addon_from(m: &cf::Mod, f: &cf::File, from_pack: bool) -> Addon {
    Addon {
        project_id: m.id,
        shown_as: 0,
        was_project: 0,
        file_id: f.id,
        file_name: f.file_name.clone(),
        name: m.name.clone(),
        icon: m.icon().unwrap_or_default().to_string(),
        page: m.page(),
        author: m.author().to_string(),
        enabled: true,
        from_pack,
        env: env_from_tags(f.game_versions.iter().map(String::as_str)),
        class_id: m.class_id.unwrap_or(cf::CLASS_MODS),
        file_date: f.file_date.clone(),
        date_added: crate::time::now_iso(),
        release_type: f.release_type,
        locked: false,
        cf_locked: false,
        doubt: String::new(),
        locked_version: String::new(),
        requires: required_of(f),
        mr_project: f
            .modrinth
            .as_ref()
            .map(|m| m.project_id.clone())
            .unwrap_or_default(),
        mr_version: f
            .modrinth
            .as_ref()
            .map(|m| m.version_id.clone())
            .unwrap_or_default(),
        mr_sha1: f
            .modrinth
            .as_ref()
            .map(|m| m.sha1.clone())
            .unwrap_or_default(),
        source: f.source.as_ref().map(|s| s.source.clone()),
        checking: false,
        found: false,
    }
}

/// The projects the site lists as required by a file.
fn required_of(f: &cf::File) -> Vec<u64> {
    match &f.modrinth {
        Some(mr) => mr.requires.iter().map(|p| crate::modrinth::num_id(p)).collect(),
        None => f.dependencies.iter().filter(|d| d.relation_type == cf::DEP_REQUIRED).map(|d| d.mod_id).collect(),
    }
}

/// A new file of a mod keeps when it was first added (for "NEW" and the
/// Date added sort), whether its updates are ignored and whether it is
/// disabled. The caller puts the file at `addon_path` of the result.
pub fn keep_history(new: &mut Addon, old: &Addon) {
    if !old.date_added.is_empty() {
        new.date_added = old.date_added.clone();
    }
    new.locked = old.locked;
    new.locked_version = old.locked_version.clone();
    new.cf_locked = old.cf_locked;
    new.enabled = old.enabled;
    // Another file of a pack mod (a version picked from Files, a roll
    // back, an update, a website download) is still the pack's mod, just
    // at another version; only a pack update decides it isn't.
    new.from_pack |= old.from_pack;
}

/// The entry for a jar dropped over another copy of the same mod (`old`, its
/// entry, if it had one): it keeps what an update keeps and stays off when
/// that copy was, and waits for identify like any dropped jar.
pub fn dropped_entry(file_name: &str, mod_name: &str, old: Option<&Addon>, off: bool) -> Addon {
    let mut new = Addon { file_name: file_name.into(), name: mod_name.into(), class_id: cf::CLASS_MODS, ..Default::default() };
    if let Some(old) = old {
        keep_history(&mut new, old);
    }
    new.enabled = !off;
    // A pack mod with a name counts as named by the pack and is never looked up.
    if new.from_pack {
        new.name.clear();
    }
    new
}

/// Same file, ignoring case (Windows paths).
pub(crate) fn same_path(a: &std::path::Path, b: &std::path::Path) -> bool {
    a.to_string_lossy()
        .replace('\\', "/")
        .eq_ignore_ascii_case(&b.to_string_lossy().replace('\\', "/"))
}

/// Puts the new file of a project in place of the old one: `new` takes the
/// old entry's history (including disabled), the old file goes to backups
/// (under the same name too: many resource packs keep theirs), and
/// `downloaded` moves to where `new` says (`x.jar.disabled` for a disabled
/// mod).
pub(crate) fn replace_addon(
    inst: &mut Instance,
    old: Option<Addon>,
    mut new: Addon,
    downloaded: &std::path::Path,
) -> anyhow::Result<()> {
    // The file name the old entry's file had on disk, for the packs' lists.
    let mut was = None;
    if let Some(old) = old {
        keep_history(&mut new, &old);
        // On or off as the player sees it, which the entry can lag behind:
        // a switch waiting for the game to let go of the jar (the Mods tab
        // shows it already), or a jar turned off outside Hopper.
        let (old_path, seen_on) = seen_state(inst, &old);
        new.enabled = seen_on;
        was = old_path.file_name().map(|n| n.to_string_lossy().into_owned());
        crate::locked::unqueue_rename(&inst.root, &inst.addon_path(&old));
        let same_file = same_path(&old_path, &inst.addon_path(&new)) && same_bytes(&old_path, downloaded);
        if !same_file && !same_path(&old_path, downloaded) {
            // A running game holding the old jar doesn't stop the update:
            // the old one leaves when the game lets go of it.
            if let Err(e) = backup_into(&inst.root, &old_path) {
                if !crate::locked::is_locked(&e) {
                    return Err(e);
                }
                crate::locked::queue(&inst.root, &old_path, false)?;
            }
        }
    }
    let to = inst.addon_path(&new);
    crate::locked::unqueue(&inst.root, &to);
    if to != downloaded {
        if let Some(p) = to.parent() {
            fs::create_dir_all(p)?;
        }
        if fs::rename(downloaded, &to).is_err() {
            fs::copy(downloaded, &to)
                .with_context(|| format!("moving {} into place", to.display()))?;
            let _ = fs::remove_file(downloaded);
        }
    }
    // A resource pack or shader pack that was on stays on under its new
    // name, in the same place in the game's lists.
    if let (Some(was), Some(now)) = (was, to.file_name()) {
        crate::pack_follow::follow(&inst.root, new.folder(), &was, &now.to_string_lossy());
    }
    // Another entry for the same file (the same pack from CurseForge and
    // Modrinth) is replaced, not doubled.
    let path = inst.addon_path(&new);
    inst.addons.retain(|a| !same_path(&inst_path(&inst.root, a), &path));
    inst.addons.push(new);
    Ok(())
}

/// Whether two files hold the same contents.
fn same_bytes(a: &std::path::Path, b: &std::path::Path) -> bool {
    let len = |p| fs::metadata(p).map(|m| m.len()).ok();
    len(a).is_some() && len(a) == len(b) && fs::read(a).ok() == fs::read(b).ok()
}

/// Where `a`'s jar is on disk and whether the player sees it on: a switch
/// queued for the game wins, then the file that's there (`x.jar` or
/// `x.jar.disabled`), then the entry.
fn seen_state(inst: &Instance, a: &Addon) -> (std::path::PathBuf, bool) {
    let path = inst.addon_path(a);
    let twin = Addon { enabled: !a.enabled, ..a.clone() };
    let twin_path = inst.addon_path(&twin);
    let (path, on) = if !path.exists() && twin_path.exists() { (twin_path, twin.enabled) } else { (path, a.enabled) };
    let key = a.file_name.trim_end_matches(".disabled").to_lowercase();
    let on = crate::locked::switches(&inst.root).get(&key).copied().unwrap_or(on);
    (path, on)
}

/// Takes the entry a new file of a project replaces out of `inst.addons`,
/// and sets every other entry `is_old` picks aside (to backups, so History
/// can put it back) so no older copy of the mod stays beside the new file,
/// turned off or not. The entry returned is the copy that was on, else the
/// first: the new file takes its on/off state. Pack updates and single-mod
/// updates share this rule.
pub(crate) fn take_old(inst: &mut Instance, is_old: impl Fn(&Addon) -> bool) -> anyhow::Result<Option<Addon>> {
    let hits: Vec<usize> = (0..inst.addons.len()).filter(|&i| is_old(&inst.addons[i])).collect();
    let Some(&keep) = hits.iter().find(|&&i| seen_state(inst, &inst.addons[i]).1).or(hits.first()) else {
        return Ok(None);
    };
    // Highest index first, so the others keep their places while removing.
    for &i in hits.iter().rev().filter(|&&i| i != keep) {
        let extra = inst.addons[i].clone();
        move_out(&inst.root, &inst.addon_path(&extra), false)?;
        inst.addons.remove(i);
    }
    // The ones before it are gone, so it moved up by that many places.
    let moved = hits.iter().filter(|&&i| i < keep).count();
    Ok(Some(inst.addons.remove(keep - moved)))
}

fn inst_path(root: &std::path::Path, a: &Addon) -> std::path::PathBuf {
    let mut name = a.file_name.clone();
    if !a.enabled {
        name.push_str(".disabled");
    }
    root.join(a.folder()).join(name)
}

/// Best file of a project for this instance: newest release, else newest of any kind.
/// Resource and shader packs ignore the loader filter.
pub fn best_file(
    project: u64,
    class_id: Option<u32>,
    inst: &Instance,
) -> anyhow::Result<Option<cf::File>> {
    let is_mod = class_id.unwrap_or(cf::CLASS_MODS) == cf::CLASS_MODS;
    let loader = if is_mod { loader_of(inst) } else { Loader::Any };
    let mut files = crate::source::files(project, &inst.game_version, loader)?;
    crate::modrinth::only_data_pack_files(project, class_id.unwrap_or(cf::CLASS_MODS), &mut files);
    pick_best(&files, &inst.game_version)
        .map(|f| checked_pick(&files, f, inst, f.release_type, |f| {
            // Website-only/offline files retain their normal install path;
            // only a metadata refusal warrants choosing another file.
            Ok(mixed_era_refusal(inst, f).unwrap_or_else(|e| {
                log::warn!("checking {} before install: {e:#}", f.file_name);
                None
            }))
        })
        .map(|better| better.unwrap_or(f).clone()))
        .transpose()
}

/// [`best_file`]'s pick from a newest-first list: the newest release made
/// for `mc` (see [`cf::File::fits`]), else the newest such file of any kind.
pub fn pick_best<'a>(files: &'a [cf::File], _mc: &str) -> Option<&'a cf::File> {
    files.iter().find(|f| f.release_type == 1).or_else(|| files.first())
}

/// The newest file of `files` made for `mc`, no less stable than
/// `max_release` allows, and newer than the installed `above`. Picks the
/// update when CurseForge's index points at a file that doesn't fit.
pub fn pick_update<'a>(files: &'a [cf::File], _mc: &str, max_release: u32, above: u64) -> Option<&'a cf::File> {
    files
        .iter()
        .filter(|f| f.id > above && f.release_type <= max_release)
        .max_by_key(|f| f.id)
}

/// Automatic picks may recover from misleading tags: `picked`, or an
/// ordinary file instead of one whose jar says it can't run here. `None`
/// when there is no such file.
fn checked_pick<'a>(
    files: &'a [cf::File],
    picked: &'a cf::File,
    inst: &Instance,
    max_release: u32,
    verdict: impl FnOnce(&cf::File) -> anyhow::Result<Option<String>>,
) -> anyhow::Result<Option<&'a cf::File>> {
    if picked.mixed_era(&inst.game_version)
        && verdict(picked)?.is_some()
    {
        return Ok(files.iter().find(|f| {
            !f.mixed_era(&inst.game_version) && f.release_type <= max_release
                && f.fits(&inst.game_version, loader_of(inst))
        }));
    }
    Ok(Some(picked))
}

fn jar_refusal(inst: &Instance, info: &crate::sources::jar::JarInfo) -> Option<String> {
    let loader = crate::modrinth::loader_name(loader_of(inst)).unwrap_or("");
    crate::sources::jar::refuses(info, &inst.game_version, loader)
}

/// Cache metadata rather than a verdict: the same jar may fit another instance.
/// One cell per file: concurrent checks never read the same file twice, while
/// different files download side by side. No jar or cache survives on disk.
fn mixed_era_refusal(inst: &Instance, f: &cf::File) -> anyhow::Result<Option<String>> {
    type Metadata = Result<Option<crate::sources::jar::JarInfo>, String>;
    type Cell = std::sync::Arc<std::sync::OnceLock<Metadata>>;
    static CACHE: std::sync::LazyLock<std::sync::Mutex<HashMap<u64, Cell>>> =
        std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));
    let cell = CACHE.lock().unwrap_or_else(|e| e.into_inner()).entry(f.id).or_default().clone();
    let info = cell.get_or_init(|| {
        let dest = std::env::temp_dir().join(format!("hopper-mixed-check-{}-{}.jar", std::process::id(), f.id));
        let read = || -> anyhow::Result<_> {
            let url = url_or_mirror(f)?;
            cf::download_checked(&url, &dest, &f.expect(), None, |_| {})?;
            Ok(crate::sources::jar::read(&dest).ok())
        };
        let result = read().map_err(|e| format!("{e:#}"));
        let _ = fs::remove_file(&dest);
        result
    });
    match info {
        Ok(info) => Ok(info.as_ref().and_then(|info| jar_refusal(inst, info))),
        Err(e) => anyhow::bail!("{e}"),
    }
}

/// Why a downloaded jar may not run here, when its own metadata says so.
/// Only asked where the site's tags can't be trusted (a
/// [`cf::File::mixed_era`] jar, a file from a mod's own source); files a
/// pack lists ran for its author. The file is added either way.
fn doubt(inst: &Instance, f: &cf::File, from_pack: bool, dest: &std::path::Path) -> Option<String> {
    if from_pack || (f.source.is_none() && !f.mixed_era(&inst.game_version)) {
        return None;
    }
    let mut info = crate::sources::jar::read(dest).ok()?;
    // Sinytra Connector runs Fabric mods on NeoForge and Forge.
    if info.loaders == ["fabric"] && crate::deps::connector_in(&inst.root.join("mods")) {
        info.loaders.clear();
    }
    jar_refusal(inst, &info)
}

/// Says on the task that a mod went in but may not run.
fn note_doubt(inst: &Instance, project: u64, job: &Job) {
    if let Some(a) = inst.addons.iter().find(|a| a.project_id == project && !a.doubt.is_empty()) {
        job.note(format!("{} was added, but may not work here. {}.", a.name, a.doubt));
    }
}

/// Whether installing one file put it on disk or queued it for a browser
/// download because its author blocks third-party downloads.
#[derive(Clone, Debug)]
pub enum FileInstall {
    Installed(String),
    Pending(crate::modpack::Pending),
}

/// Downloads one file into the instance, replacing the project's old file.
fn put_file(
    inst: &mut Instance,
    m: &cf::Mod,
    f: &cf::File,
    from_pack: bool,
    job: &Job,
) -> anyhow::Result<()> {
    put_file_outcome(inst, m, f, from_pack, None, job).map(|_| ())
}

/// Like [`put_file`], reporting whether the file landed or was queued for a
/// browser download. `enabled`: when set on a pending file, stored on its
/// addon record so it lands on or off as asked.
fn put_file_outcome(
    inst: &mut Instance,
    m: &cf::Mod,
    f: &cf::File,
    from_pack: bool,
    enabled: Option<bool>,
    job: &Job,
) -> anyhow::Result<FileInstall> {
    match fetch_file(&inst.root, m, f, from_pack, job, true, &|_| {})? {
        Fetched::File(dest) => {
            // Another change may have saved while this downloaded: take it
            // in, so a file it put in is replaced rather than doubled, and
            // save before anyone else places theirs.
            let _edit = crate::instances::edit_lock(&inst.root);
            inst.refresh();
            place_file(inst, m, f, from_pack, &dest)?;
            inst.save()?;
            note_doubt(inst, m.id, job);
            Ok(FileInstall::Installed(f.file_name.clone()))
        }
        Fetched::Pending(mut p) => {
            if let (Some(on), Some(a)) = (enabled, p.addon.as_mut()) {
                a.enabled = on;
            }
            add_pending_note(&inst.root, p.clone(), job)?;
            Ok(FileInstall::Pending(p))
        }
    }
}

/// Downloads a file from a mod's source (GitHub, Maven, a link) into the
/// instance in place of the mod's old file. The download is checked
/// against the stated checksum and the jar's own metadata first.
pub(crate) fn put_source_file(inst: &mut Instance, m: &cf::Mod, f: &cf::File, job: &Job) -> anyhow::Result<()> {
    let from_pack = inst.addons.iter().find(|a| a.project_id == m.id).is_some_and(|a| a.from_pack);
    put_file(inst, m, f, from_pack, job)
}

/// What [`fetch_file`] got.
enum Fetched {
    /// Downloaded to this path in the instance.
    File(std::path::PathBuf),
    /// Website-only: the user downloads it by hand.
    Pending(crate::modpack::Pending),
}

/// The by-hand download for a file only the CurseForge website gives.
fn website_only_pending(m: &cf::Mod, f: &cf::File, folder: &str, from_pack: bool) -> crate::modpack::Pending {
    let e = f.expect();
    let m = &cf::full_project(m);
    crate::modpack::Pending {
        name: m.name.clone(),
        file_name: f.file_name.clone(),
        folder: folder.to_string(),
        project_id: m.id,
        file_id: f.id,
        url: f.manual_url(m),
        reason: "The author only allows downloads from the CurseForge website".into(),
        size: e.len,
        sha1: e.sha1,
        addon: Some(addon_from(m, f, from_pack)),
        replaces: String::new(),
        asked: None,
        via: String::new(),
    }
}

/// Where to download `f`. CurseForge blocks third-party downloads for some
/// files: if the author also uploaded the exact same jar (matching sha1) to
/// Modrinth, it comes from there; the download still checks size and sha1.
fn url_or_mirror(f: &cf::File) -> anyhow::Result<String> {
    cf::download_url(f).or_else(|e| {
        f.sha1().filter(|_| f.modrinth.is_none() && f.source.is_none()).and_then(|h| crate::modfetch::modrinth_mirror(&h)).ok_or(e)
    })
}

/// Downloads `f` into its folder without touching the instance's records,
/// so several can run at once. `bytes`: report byte progress on `job`.
fn fetch_file(
    root: &std::path::Path,
    m: &cf::Mod,
    f: &cf::File,
    from_pack: bool,
    job: &Job,
    bytes: bool,
    tick: &(dyn Fn(u64) + Sync),
) -> anyhow::Result<Fetched> {
    let folder = folder_for_class(m.class_id.unwrap_or(cf::CLASS_MODS));
    let Ok(url) = url_or_mirror(f) else {
        // The author allows website downloads only: the user downloads it in
        // the browser and Hopper picks it up from Downloads.
        return Ok(Fetched::Pending(website_only_pending(m, f, folder, from_pack)));
    };
    let dest = root.join(folder).join(&f.file_name);
    let total = f.file_length;
    if bytes {
        job.detail(format!("Downloading {}", f.file_name));
    }
    // A source file lands under a holding name first: a jar that turns out
    // not to fit never sits in the folder under a name the game loads. So
    // does one named like the file it replaces, which History keeps.
    let dest = if f.source.is_some() || dest.exists() {
        root.join(folder).join(format!("{}.hopper-download", f.file_name))
    } else {
        dest
    };
    if let Err(e) = cf::download_checked(&url, &dest, &f.expect(), Some(job), |n| {
        if bytes && total > 0 {
            job.progress(n as usize, total as usize);
        }
        tick(n);
    }) {
        // CurseForge still hands out a CDN link for some files whose author
        // blocks third-party downloads, and the CDN then answers 403. That is
        // the same "website only" case, not an error to retry forever.
        if f.source.is_none() && cf::cdn_refused(&url, &e) {
            let _ = fs::remove_file(&dest);
            return Ok(Fetched::Pending(website_only_pending(m, f, folder, from_pack)));
        }
        return Err(e);
    }
    if let Some(s) = &f.source
        && let Err(e) = crate::sources::verify_download(&dest, s)
    {
        let _ = fs::remove_file(&dest);
        return Err(e.context(format!("{} wasn't added", f.file_name)));
    }
    Ok(Fetched::File(dest))
}

/// Records a downloaded file in the instance in place of the project's old one.
fn place_file(
    inst: &mut Instance,
    m: &cf::Mod,
    f: &cf::File,
    from_pack: bool,
    dest: &std::path::Path,
) -> anyhow::Result<()> {
    let mut new = addon_from(m, f, from_pack);
    new.doubt = doubt(inst, f, from_pack, dest).unwrap_or_default();
    if let Some(s) = new.source.as_mut() {
        s.sha256 = crate::sources::sha256_file(dest)?;
    }
    let old = take_old(inst, |a| a.project_id == m.id)?;
    if let (Some(s), Some(o)) = (new.source.as_mut(), old.as_ref().and_then(|o| o.source.as_ref())) {
        // What it followed before stays known, and so does its name.
        s.prev_project = o.prev_project;
        s.prev_mr_project = o.prev_mr_project.clone();
    }
    let (source, folder) = (new.source.clone(), new.folder());
    // A mod kept only on this PC stays kept when its file is replaced, even
    // if the new file's key differs (it gained or lost a link).
    let keys = old.as_ref().map(|o| (crate::groupkey::addon_key(o), crate::groupkey::addon_key(&new)));
    replace_addon(inst, old, new, dest)?;
    if let Some((o, n)) = keys {
        crate::onlyhere::rekey(inst, &o, &n);
    }
    match source {
        Some(s) => set_aside_strays(inst, folder, &s.pattern),
        None => Ok(()),
    }
}

/// Other files of a mod from GitHub or a link that lie in the mods folder
/// with no entry (a list saved over by an older copy of the instance kept
/// one out): they go to backups, so the mod is in once after an update.
/// Only a file shape that names the mod counts ("foxstweaks-#+neoforge-#.jar",
/// not "#.jar"), and only files no entry has.
fn set_aside_strays(inst: &Instance, folder: &str, pattern: &str) -> anyhow::Result<()> {
    let names_mod = pattern.split('#').next().is_some_and(|head| head.chars().filter(char::is_ascii_alphabetic).count() >= 3);
    if !names_mod {
        return Ok(());
    }
    let Ok(entries) = fs::read_dir(inst.root.join(folder)) else { return Ok(()) };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let base = name.strip_suffix(".disabled").unwrap_or(&name);
        if !e.path().is_file() || !crate::sources::matches_pattern(pattern, base) || inst.addon_by_file(base).is_some() {
            continue;
        }
        move_out(&inst.root, &e.path(), false)?;
    }
    Ok(())
}

fn add_pending_note(root: &std::path::Path, p: crate::modpack::Pending, job: &Job) -> anyhow::Result<()> {
    crate::modpack::add_pending(root, std::slice::from_ref(&p))?;
    // One line on the task for all of them, not a paragraph each.
    if p.url.is_empty() {
        job.note(format!("{} can only be downloaded from the CurseForge website.", p.name));
    } else {
        job.web_file(root, &p);
    }
    Ok(())
}

/// For friends sync (`synccore::bridge`): downloads `f` to `dest`, checked,
/// without touching the instance's records. A file only the website gives
/// is queued for a by-hand download and fails with
/// [`crate::synccore::apply::FetchError::Blocked`], so sync lists it for the
/// player instead of trying again.
pub(crate) fn download_staged(root: &std::path::Path, m: &cf::Mod, f: &cf::File, from_pack: bool, dest: &std::path::Path, job: &Job) -> anyhow::Result<()> {
    use crate::synccore::apply::FetchError;
    let folder = addon_from(m, f, from_pack).folder();
    let url = url_or_mirror(f);
    let by_hand = || -> anyhow::Error {
        if let Err(e) = add_pending_note(root, website_only_pending(m, f, folder, from_pack), job) {
            log::warn!("queueing {} for a download by hand: {e:#}", f.file_name);
        }
        FetchError::Blocked.into()
    };
    let Ok(url) = url else { return Err(by_hand()) };
    if let Some(p) = dest.parent() {
        fs::create_dir_all(p)?;
    }
    if let Err(e) = cf::download_checked(&url, dest, &f.expect(), Some(job), |_| {}) {
        if f.source.is_none() && cf::cdn_refused(&url, &e) {
            let _ = fs::remove_file(dest);
            return Err(by_hand());
        }
        return Err(e);
    }
    if let Some(s) = &f.source
        && let Err(e) = crate::sources::verify_download(dest, s)
    {
        let _ = fs::remove_file(dest);
        return Err(e.context(format!("{} wasn't added", f.file_name)));
    }
    Ok(())
}

/// What an install of a project would download: the project and every
/// required dependency the instance lacks, in install order (the project
/// first). Mixed-era automatic picks also read jar metadata before choosing.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub steps: Vec<(cf::Mod, cf::File)>,
    /// Mods a pack needs that aren't installed with it: a shader pack's
    /// (its shader loader is the player's pick), or any pack's in an
    /// instance without a mod loader.
    pub suggest: Vec<String>,
    /// Dependencies with no file for this version, and incompatibilities.
    pub notes: Vec<String>,
    /// Which project asks for each dependency in `steps`, by id.
    pub by: HashMap<u64, String>,
    /// Required mods the instance already has: name, and whether it is on
    /// (an off one is turned back on).
    pub kept: Vec<Kept>,
    /// Installed entries that stand in for a dependency from the other
    /// site (CurseForge's Pipez for Modrinth's), by project id.
    pub same: Vec<u64>,
}

/// A required mod the instance already has, listed in the install card like
/// the ones it downloads (icon, name, opens its page).
#[derive(Clone, Debug, Default)]
pub struct Kept {
    pub id: u64,
    pub name: String,
    pub icon: String,
    /// Off ones are turned back on.
    pub on: bool,
}

impl Kept {
    fn of(a: &crate::instances::Addon) -> Self {
        Self { id: a.project_id, name: a.name.clone(), icon: a.icon.clone(), on: a.enabled }
    }
}

impl Plan {
    /// The dependencies it adds, without the project itself.
    pub fn extra(&self) -> &[(cf::Mod, cf::File)] {
        self.steps.get(1..).unwrap_or_default()
    }
}

/// Resolves what [`install`] would add for `file` of `m`.
pub fn plan(inst: &Instance, m: &cf::Mod, file: &cf::File, job: Option<&Job>) -> anyhow::Result<Plan> {
    let have: HashSet<u64> = inst.addons.iter().map(|a| a.project_id).collect();
    let mut out = Plan::default();

    // Breadth-first over required dependencies.
    let mut queue: VecDeque<(cf::Mod, cf::File)> = VecDeque::from([(m.clone(), file.clone())]);
    let mut seen: HashSet<u64> = HashSet::from([m.id]);
    let is_mod = |m: &cf::Mod| m.class_id.unwrap_or(cf::CLASS_MODS) == cf::CLASS_MODS;
    let has_loader = loader_of(inst) != Loader::Any;
    while let Some((pm, pf)) = queue.pop_front() {
        let required: Vec<u64> = match &pf.modrinth {
            Some(mr) => mr
                .requires
                .iter()
                .map(|p| crate::modrinth::num_id(p))
                .collect(),
            None => pf
                .dependencies
                .iter()
                .filter(|d| d.relation_type == cf::DEP_REQUIRED)
                .map(|d| d.mod_id)
                .collect(),
        };
        for dep in required {
            if !seen.insert(dep) {
                continue;
            }
            if have.contains(&dep) {
                if let Some(a) = inst.addons.iter().find(|a| a.project_id == dep)
                    && (is_mod(&pm) || a.class_id == cf::CLASS_MODS)
                {
                    out.kept.push(Kept::of(a));
                }
                continue;
            }
            if let Some(job) = job {
                job.detail(format!("Resolving dependency {dep}"));
            }
            let dm = crate::source::get_mod(dep)?;
            // Already here from the other site: installing it again would
            // swap the entry (and its history) for a new one.
            if let Some(a) = crate::browse::installed_addon(inst, &dm) {
                if is_mod(&pm) || is_mod(&dm) {
                    out.kept.push(Kept::of(a));
                    out.same.push(a.project_id);
                }
                continue;
            }
            // A resource pack that needs a mod (an item model backport, a
            // texture feature) gets it in the mods folder. A shader pack's
            // "needs Iris" is left to the player: the instance may run
            // Oculus or another shader loader under a different name.
            if !is_mod(&pm) && is_mod(&dm) && (!has_loader || pm.class_id == Some(cf::CLASS_SHADERS)) {
                out.suggest.push(if has_loader {
                    format!("{} needs the mod {}", pm.name, dm.name)
                } else {
                    format!("{} needs the mod {}, which needs an instance with a mod loader", pm.name, dm.name)
                });
                continue;
            }
            match best_file(dep, dm.class_id, inst)? {
                Some(df) => {
                    out.by.insert(dep, pm.name.clone());
                    queue.push_back((dm, df))
                }
                None => out.notes.push(format!(
                    "{} needs {}, which has no file for this version",
                    pm.name, dm.name
                )),
            }
        }
        for d in pf
            .dependencies
            .iter()
            .filter(|d| d.relation_type == cf::DEP_INCOMPATIBLE)
        {
            if have.contains(&d.mod_id) {
                out.notes.push(format!(
                    "{} is marked incompatible with an installed mod ({})",
                    pm.name, d.mod_id
                ));
            }
        }
        out.steps.push((pm, pf));
    }
    Ok(out)
}

/// Installs `file` of project `m` and every required dependency the instance
/// lacks. Returns the names of what was added. Mods a shader pack asks for
/// are only named (a note), never downloaded; see [`plan`].
pub fn install(
    inst: &mut Instance,
    m: &cf::Mod,
    file: &cf::File,
    job: &Job,
) -> anyhow::Result<Vec<String>> {
    install_with(inst, m, file, false, job)
}

/// [`install`]; with `only_here` ("Install for me only" in a pack kept the
/// same as friends) the mod and each mod it brings along are marked "Only
/// on this PC" before a file lands, so friends sync never sends them.
pub fn install_with(
    inst: &mut Instance,
    m: &cf::Mod,
    file: &cf::File,
    only_here: bool,
    job: &Job,
) -> anyhow::Result<Vec<String>> {
    // Failed or cancelled: what never arrived must not stay marked (a later
    // install of it, or another mod's, would be hidden from friends for no
    // reason). What did land stays kept.
    crate::onlyhere::guard(inst, only_here, |inst| install_inner(inst, m, file, only_here, job))
}

fn install_inner(
    inst: &mut Instance,
    m: &cf::Mod,
    file: &cf::File,
    only_here: bool,
    job: &Job,
) -> anyhow::Result<Vec<String>> {
    let mut added = Vec::new();
    // Your own install is one row in History, the mods it brings along too,
    // and a file that arrives later from the website joins it.
    let _row = crate::actor::ensure_batch(&inst.root, crate::actor::Who::you());
    let is_mod = |m: &cf::Mod| m.class_id.unwrap_or(cf::CLASS_MODS) == cf::CLASS_MODS;
    let mut full = self::plan(inst, m, file, Some(job))?;
    if only_here {
        // Marked and saved first: every save that puts a file in then sees
        // the mark, so not one of them becomes a change for friends.
        let mods: Vec<(u64, String)> =
            std::iter::once((m.id, m.name.clone())).chain(full.steps.iter().map(|(pm, _)| (pm.id, pm.name.clone()))).collect();
        crate::onlyhere::mark_projects(inst, &mods);
        inst.save()?;
    }
    // A needed mod the instance has but the new file asks a newer version of
    // is updated first, as the install card said. A failed lookup (offline)
    // installs as before.
    if is_mod(m)
        && let Ok(check) = crate::depcheck::check(inst, m, file, &full)
    {
        for n in check.needs.iter().filter(|n| n.blocks()) {
            job.note(format!("{}: {}", n.name, n.detail(&inst.game_version)));
        }
        // A mod it adds whose release is too old goes in as the newer file.
        for n in check.needs.iter().filter(|n| matches!(n.status, crate::depcheck::Status::Pre { .. })) {
            let Some(up) = n.update.as_deref() else { continue };
            if let Some(step) = full.steps.iter_mut().find(|(pm, _)| pm.id == n.id) {
                step.1 = up.1.clone();
                job.note(format!("{}: took {}, the release is too old", n.name, up.1.display_name));
            }
        }
        for n in check.updates() {
            let Some(up) = n.update.as_deref() else { continue };
            let from_pack = inst.addons.iter().find(|a| a.project_id == n.id).is_some_and(|a| a.from_pack);
            match put_file(inst, &up.0, &up.1, from_pack, job) {
                Ok(()) => job.note(format!("{} updated to {} (needed by {})", n.name, up.1.display_name, m.name)),
                Err(e) => job.note(format!("{} couldn't be updated: {e:#}", n.name)),
            }
        }
    }
    let Plan { steps: plan, suggest, notes, same, by, .. } = full;
    for n in notes {
        job.note(n);
    }

    // The mod and what it needs: counted when there's more than one file
    // (unless a batch around it counts its mods already).
    let counted = plan.len() >= 2 && !job.counting();
    if counted {
        job.expect(plan.len(), crate::jobs::Unit::Mods, plan.iter().map(|(_, pf)| pf.file_length).sum());
    }
    for (pm, pf) in plan.iter() {
        // A dependency is "added with" the mod that asked for it.
        if let Some(by) = by.get(&pm.id) {
            crate::actor::via(&pf.file_name, by);
        }
        match put_file_outcome(inst, pm, pf, false, None, job)? {
            FileInstall::Installed(_) if counted => job.file_done(pf.file_length),
            // Counted as waiting by its website entry.
            _ => {}
        }
        added.push(pm.name.clone());
    }
    for n in suggest {
        job.note(n);
    }
    // Dependencies that are installed but turned off go back on: what a
    // mod needs, and the mods a resource pack needs.
    let need: HashSet<u64> = plan
        .iter()
        .filter(|(pm, _)| is_mod(pm) || pm.class_id == Some(cf::CLASS_RESOURCE_PACKS))
        .flat_map(|(_, pf)| match &pf.modrinth {
            Some(mr) => mr.requires.iter().map(|p| crate::modrinth::num_id(p)).collect::<Vec<_>>(),
            None => pf
                .dependencies
                .iter()
                .filter(|d| d.relation_type == cf::DEP_REQUIRED)
                .map(|d| d.mod_id)
                .collect(),
        })
        .chain(same)
        .collect();
    let off: Vec<usize> = (0..inst.addons.len())
        .filter(|&i| !inst.addons[i].enabled && need.contains(&inst.addons[i].project_id))
        .collect();
    for i in off {
        set_enabled(inst, i, true)?;
        job.note(format!("Turned {} back on (needed)", inst.addons[i].name));
    }
    inst.save()?;
    Ok(added)
}

/// The project for a mod id a jar asks for ("geckolib"): Modrinth's slug,
/// else a Modrinth or CurseForge search hit whose slug or name is that id.
/// Only exact matches count, so a lookalike is never installed.
fn squash_id(s: &str) -> String {
    s.to_lowercase().replace(['-', '_', ' ', '.'], "")
}

/// Word endings library ids glue on ("cyclopscore", "codechickenlib")
/// that their pages split off ("cyclops-core", "codechicken-lib").
const ID_SUFFIXES: &[&str] = &["library", "core", "lib", "api", "config", "utils", "util"];

/// `mod_id` with a glued-on ending split off: ("cyclops", "core").
fn split_id_suffix(mod_id: &str) -> Option<(&str, &str)> {
    ID_SUFFIXES.iter().find_map(|suf| {
        let head = mod_id.strip_suffix(suf)?;
        let head = head.trim_end_matches(['_', '-']);
        (head.len() >= 3).then_some((head, *suf))
    })
}

/// Modrinth slugs to try for a mod id, most likely first.
fn slug_tries(mod_id: &str) -> Vec<String> {
    let dashed = mod_id.replace('_', "-");
    let mut tries = vec![mod_id.to_string(), dashed.clone()];
    if let Some((head, suf)) = split_id_suffix(mod_id) {
        tries.push(format!("{}-{suf}", head.replace('_', "-")));
    }
    tries.push(format!("{dashed}-api"));
    tries.push(format!("{dashed}-lib"));
    let mut seen = std::collections::HashSet::new();
    tries.retain(|t| seen.insert(t.clone()));
    tries
}

/// A project name without its subtitle: "Arcane Framework - Library for the
/// Almanac Mods" is "Arcane Framework". Only a dash, bar, colon or bracket
/// set apart by spaces counts, so "Cyclops Core Addon" keeps its tail.
pub fn name_head(name: &str) -> &str {
    const SEPARATORS: &[&str] = &[" - ", " \u{2013} ", " \u{2014} ", " | ", ": ", " ("];
    let end = SEPARATORS.iter().filter_map(|sep| name.find(sep)).min().unwrap_or(name.len());
    name[..end].trim()
}

/// Whether a search hit's slug or name is the mod id. A trailing version
/// tail on the slug is allowed (CurseForge's "codechicken-lib-1-8"), and so
/// is a subtitle on the name ("Arcane Framework - Library for ...").
fn hit_is_mod_id(want: &str, slug: &str, name: &str) -> bool {
    let slug_sq = squash_id(slug);
    let slug_trimmed = slug.trim_end_matches(|c: char| c.is_ascii_digit() || c == '-');
    let head = name_head(name);
    slug_sq == want
        || squash_id(name) == want
        || (!head.is_empty() && squash_id(head) == want)
        || (slug_trimmed.len() < slug.len() && squash_id(slug_trimmed) == want)
}

/// What to type into a site search for a mod id: its words, as page titles
/// have them ("arcane_framework" -> "arcane framework"). A raw id finds
/// nothing, as search engines match whole words.
pub fn search_text_for_mod_id(mod_id: &str) -> String {
    mod_id.replace(['_', '-', '.'], " ").split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Whether a project's slug or name is `want` (a squashed mod id) with a
/// prefix glued on: "lets-do-foundation" is "foundation" by "Let's Do".
fn is_prefixed_mod_id(want: &str, slug: &str, name: &str) -> bool {
    let head = name_head(name);
    // Short ids ("core") end too many names to trust.
    want.len() >= 5 && [squash_id(slug), squash_id(head)].iter().any(|s| s.len() > want.len() && s.ends_with(want))
}

/// The project a jar in `inst` names as required that matches `mod_id`.
/// Sites list many mods whose slug is a plain word ("foundation"), so a
/// guess from the id alone can land on a different mod than the one the
/// jar asked for; the jar's own dependency list (project ids) is exact.
/// Only projects the instance doesn't have are looked at: that's what a
/// missing-mod notice is about.
fn project_from_requires(inst: &Instance, want: &str) -> Option<cf::Mod> {
    let have: std::collections::HashSet<u64> = inst.addons.iter().map(|a| a.project_id).collect();
    let mut ids: Vec<u64> = inst.addons.iter().flat_map(|a| a.requires.iter().copied()).filter(|id| *id != 0 && !have.contains(id)).collect();
    ids.sort_unstable();
    ids.dedup();
    // A mod's id rarely matches a dependency exactly, so look through the
    // missing ones for the page named like it (a few at most).
    let mut loose: Vec<cf::Mod> = Vec::new();
    for id in ids.into_iter().take(40) {
        let Ok(m) = crate::source::get_mod(id) else { continue };
        if hit_is_mod_id(want, &m.slug, &m.name) {
            return Some(m);
        }
        if is_prefixed_mod_id(want, &m.slug, &m.name) {
            loose.push(m);
        }
    }
    // One prefixed page and no exact one: that's the mod it asked for.
    (loose.len() == 1).then(|| loose.remove(0))
}

pub fn project_for_mod_id(inst: &Instance, mod_id: &str) -> anyhow::Result<Option<cf::Mod>> {
    let squash = squash_id;
    let want = squash(mod_id);
    if let Some(m) = project_from_requires(inst, &want) {
        return Ok(Some(m));
    }
    // Library ids whose pages are named differently.
    const ALIASES: &[(&str, &str)] = &[
        ("kotlinforforge", "kotlin-for-forge"),
        ("forgeconfigapiport", "forge-config-api-port"),
        ("fabric", "fabric-api"),
        ("cloth_config", "cloth-config"),
        ("mixinextras", "mixinextras"),
        ("terrablender", "terrablender"),
        ("resourcefullib", "resourceful-lib"),
        ("resourcefulconfig", "resourceful-config"),
        ("puzzleslib", "puzzles-lib"),
        ("searchables", "searchables"),
        ("ftblibrary", "ftb-library-forge"),
    ];
    let alias = ALIASES.iter().find(|(id, _)| *id == mod_id).map(|(_, s)| s.to_string());
    let tries = alias.into_iter().chain(slug_tries(mod_id));
    for slug in tries {
        if let Ok(p) = crate::modrinth::project(&slug)
            && p.project_type == "mod"
            && (squash(&p.slug).starts_with(&want) || squash(&p.title).starts_with(&want) || slug != mod_id)
        {
            return Ok(Some(crate::modrinth::project_to_mod(&p, "")));
        }
    }
    // A CurseForge page whose slug is the id: asked for by slug, as a
    // popularity-sorted search can bury a young project.
    for slug in slug_tries(mod_id).into_iter().take(2) {
        if let Ok(Some(m)) = cf::by_slug(Some(cf::CLASS_MODS), &slug)
            && hit_is_mod_id(&want, &m.slug, &m.name)
        {
            return Ok(Some(m));
        }
    }
    // Search the id as typed, then with a glued-on ending split off
    // ("cyclops core"), as search engines match whole words.
    let mut texts = vec![search_text_for_mod_id(mod_id)];
    if let Some((head, suf)) = split_id_suffix(mod_id) {
        texts.push(format!("{} {suf}", head.replace(['_', '-'], " ")));
    }
    for text in texts {
        let search = cf::Search {
            class_id: cf::CLASS_MODS,
            text,
            game_version: inst.game_version.clone(),
            loader: loader_of(inst),
            ..Default::default()
        };
        for modrinth in [true, false] {
            let Ok((hits, _)) = crate::source::search(&search, modrinth) else { continue };
            if let Some(m) = hits.into_iter().find(|m| hit_is_mod_id(&want, &m.slug, &m.name)) {
                return Ok(Some(m));
            }
        }
    }
    Ok(None)
}

/// Installs the mod a jar asks for by its id, with its own dependencies.
pub fn install_mod_id(inst: &mut Instance, mod_id: &str, job: &Job) -> anyhow::Result<Vec<String>> {
    job.detail(format!("Looking up {mod_id}"));
    let m = project_for_mod_id(inst, mod_id)?
        .with_context(|| format!("No mod called {mod_id} on Modrinth or CurseForge"))?;
    let f = best_file(m.id, m.class_id, inst)?
        .with_context(|| format!("{} has no file for Minecraft {} with this loader", m.name, inst.game_version))?;
    install(inst, &m, &f, job)
}

pub fn set_enabled(inst: &mut Instance, idx: usize, enabled: bool) -> anyhow::Result<()> {
    let a = inst.addons.get(idx).context("no such mod")?.clone();
    if a.enabled == enabled {
        return Ok(());
    }
    let from = inst.addon_path(&a);
    inst.addons[idx].enabled = enabled;
    let to = inst.addon_path(&inst.addons[idx]);
    if let Err(e) = fs::rename(&from, &to) {
        inst.addons[idx].enabled = a.enabled;
        return Err(e).with_context(|| format!("renaming {}", from.display()));
    }
    inst.save()
}

/// [`set_enabled`] while the game may be running (the Mods tab, a followed
/// pack, a group's changes): a jar the game holds open is switched once the
/// game lets go ([`crate::locked`]) instead of failing. Until then the mod
/// keeps its switch here, as that is what the game has loaded.
pub fn set_enabled_later(inst: &mut Instance, idx: usize, enabled: bool) -> anyhow::Result<()> {
    let a = inst.addons.get(idx).context("no such mod")?.clone();
    // This switch replaces one still waiting for the game.
    crate::locked::unqueue_rename(&inst.root, &inst.addon_path(&a));
    match set_enabled(inst, idx, enabled) {
        Err(e) if crate::locked::is_locked(&e) => {
            let want = crate::instances::Addon { enabled, ..a.clone() };
            crate::locked::queue_rename(&inst.root, &inst.addon_path(&a), &inst.addon_path(&want))
        }
        r => r,
    }
}

pub fn remove(inst: &mut Instance, idx: usize) -> anyhow::Result<()> {
    let a = inst.addons.get(idx).context("no such mod")?.clone();
    let _edit = crate::instances::try_edit_lock(&inst.root);
    move_out(&inst.root, &inst.addon_path(&a), false)?;
    inst.addons.remove(idx);
    inst.save()
}

/// Gives a jar in `mods/` that the mod list doesn't have an entry (not noted:
/// it was there all along), so switching it is a change History notes like
/// any other. Nothing for a name that is listed or isn't such a jar.
pub fn list_jar(inst: &mut Instance, file: &str) -> anyhow::Result<()> {
    let bare = file.trim_end_matches(".disabled");
    let listed = inst.addons.iter().any(|a| a.folder() == "mods" && a.file_name.eq_ignore_ascii_case(bare));
    if listed || !bare.to_ascii_lowercase().ends_with(".jar") || !crate::instances::is_plain_name(bare) {
        return Ok(());
    }
    let on = inst.mods_dir().join(bare).is_file();
    if !on && !inst.mods_dir().join(format!("{bare}.disabled")).is_file() {
        return Ok(());
    }
    let _quiet = crate::actor::quiet(&inst.root);
    inst.addons.push(Addon { file_name: bare.to_string(), name: bare.to_string(), enabled: on, class_id: crate::cf::CLASS_MODS, found: true, ..Default::default() });
    inst.save()
}

/// [`set_enabled_later`] for many files with one save at the end: a save
/// each rewrote hopper.json once per file (Select all, Disable on a
/// 600-mod pack froze the window for seconds). Stops at the first error;
/// the files switched before it stay switched and are saved.
pub fn set_enabled_many_later(inst: &mut Instance, files: &[String], enabled: bool) -> anyhow::Result<()> {
    let mut changed = false;
    let mut r = Ok(());
    for f in files {
        if !inst.addons.iter().any(|a| &a.file_name == f) {
            r = list_jar(inst, f);
            if r.is_err() {
                break;
            }
        }
        let bare = f.trim_end_matches(".disabled");
        let Some(i) = inst.addons.iter().position(|a| &a.file_name == f || (a.folder() == "mods" && a.file_name == bare)) else { continue };
        let a = inst.addons[i].clone();
        // This switch replaces one still waiting for the game.
        crate::locked::unqueue_rename(&inst.root, &inst.addon_path(&a));
        if a.enabled == enabled {
            continue;
        }
        let from = inst.addon_path(&a);
        inst.addons[i].enabled = enabled;
        let to = inst.addon_path(&inst.addons[i]);
        if let Err(e) = fs::rename(&from, &to) {
            inst.addons[i].enabled = a.enabled;
            let e = anyhow::Error::from(e).context(format!("renaming {}", from.display()));
            // The game holds it: switched once the game lets go.
            r = if crate::locked::is_locked(&e) { crate::locked::queue_rename(&inst.root, &from, &to) } else { Err(e) };
            if r.is_err() {
                break;
            }
            continue;
        }
        changed = true;
    }
    let saved = if changed { inst.save() } else { Ok(()) };
    r.and(saved)
}

/// [`remove`] for many files (`None`: a jar the instance doesn't track)
/// with one save at the end. Stops at the first error; the files moved
/// before it stay removed and are saved. Each file that went to History
/// now is added to `kept`, with where its copy is (a file the game holds
/// is only queued to go, and has none yet): the toast's Undo needs them,
/// and looking for 600 of them afterwards read History's folder 600 times.
pub fn remove_many(inst: &mut Instance, files: &[String], kept: &mut Vec<(std::path::PathBuf, std::path::PathBuf)>) -> anyhow::Result<()> {
    let _edit = crate::instances::try_edit_lock(&inst.root);
    let (gone, r) = move_many_out(inst, files, kept);
    let saved = if drop_entries(inst, &gone) { inst.save() } else { Ok(()) };
    r.and(saved)
}

/// The files half of [`remove_many`], with the instance left as it is: each
/// file goes to History (or is queued to go, when the game holds it) and its
/// copy there joins `kept`. Returns the files that left, whose entries are
/// the caller's to drop ([`drop_entries`]), and the error that stopped it.
/// The desktop moves them on a thread, then drops the entries from the
/// instance file as it is by then (a switch flipped meanwhile stays).
pub fn move_many_out(inst: &Instance, files: &[String], kept: &mut Vec<(std::path::PathBuf, std::path::PathBuf)>) -> (Vec<String>, anyhow::Result<()>) {
    let mut gone = Vec::new();
    // History's notes for the lot written once.
    let _notes = crate::backups::batch_notes();
    for f in files {
        let path = match inst.addons.iter().find(|a| &a.file_name == f) {
            Some(a) => inst.addon_path(a),
            None => inst.mods_dir().join(f),
        };
        match move_out(&inst.root, &path, false) {
            Ok(copy) => {
                kept.extend(copy.map(|c| (path, c)));
                gone.push(f.clone());
            }
            Err(e) => return (gone, Err(e)),
        }
    }
    (gone, Ok(()))
}

/// Takes the entries of `files` out of the instance (one each, as
/// [`remove`] does). Whether any was there.
pub fn drop_entries(inst: &mut Instance, files: &[String]) -> bool {
    let mut changed = false;
    for f in files {
        if let Some(i) = inst.addons.iter().position(|a| &a.file_name == f) {
            inst.addons.remove(i);
            changed = true;
        }
    }
    changed
}

/// `e`, explained when Windows refused because a running game has the file
/// open. NeoForge (and Forge 1.17+) open mod jars in a way that lets them
/// be renamed and deleted while playing; Fabric and older Forge don't.
pub fn explain_locked(e: anyhow::Error) -> anyhow::Error {
    if crate::locked::is_locked(&e) {
        e.context("the game has this file open, so Windows won't let it change. Close the game and try again")
    } else {
        e
    }
}

/// Deletes a file the player removed from the instance at `root`: to
/// Recently deleted, where it waits a week on the same drive.
pub(crate) fn delete_path(root: &std::path::Path, path: &std::path::Path) -> anyhow::Result<()> {
    if !path.exists() {
        return Ok(());
    }
    crate::recently_deleted::delete_files(root, &[path.to_path_buf()], crate::recently_deleted::Kind::File).map(|_| ())
}

/// Moves a file to backups (or Recently deleted with `delete`). One a
/// running game holds open is queued to leave when the game lets go
/// ([`crate::locked`]) instead of failing. Returns where History keeps it,
/// when it went there now.
pub(crate) fn move_out(root: &std::path::Path, path: &std::path::Path, delete: bool) -> anyhow::Result<Option<std::path::PathBuf>> {
    let r = if delete {
        delete_path(root, path).map(|()| None)
    } else {
        backup_into(root, path)
    };
    match r {
        Err(e) if crate::locked::is_locked(&e) => crate::locked::queue(root, path, delete).map(|()| None),
        r => r,
    }
}

/// Deletes an installed file (to Recently deleted) instead of keeping a
/// backup.
pub fn delete(inst: &mut Instance, idx: usize) -> anyhow::Result<()> {
    let a = inst.addons.get(idx).context("no such mod")?.clone();
    move_out(&inst.root, &inst.addon_path(&a), true)?;
    inst.addons.remove(idx);
    inst.save()
}

/// Deletes an installed file at once, skipping Recently deleted (Shift
/// with Delete). One the game holds open leaves for Recently deleted once
/// it lets go, as a locked file can't be removed now.
pub fn purge(inst: &mut Instance, idx: usize) -> anyhow::Result<()> {
    let a = inst.addons.get(idx).context("no such mod")?.clone();
    purge_path(&inst.root, &inst.addon_path(&a))?;
    inst.addons.remove(idx);
    inst.save()
}

/// [`purge`] for a jar Hopper does not track.
pub fn purge_loose_file(inst: &Instance, file_name: &str) -> anyhow::Result<()> {
    purge_path(&inst.root, &inst.mods_dir().join(file_name))
}

fn purge_path(root: &std::path::Path, path: &std::path::Path) -> anyhow::Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let r = if path.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) }
        .with_context(|| format!("deleting {}", path.display()));
    match r {
        Err(e) if crate::locked::is_locked(&e) => crate::locked::queue(root, path, true),
        r => r,
    }
}

/// [`delete`] for a jar Hopper does not track.
pub fn delete_loose_file(inst: &Instance, file_name: &str) -> anyhow::Result<()> {
    move_out(&inst.root, &inst.mods_dir().join(file_name), true).map(|_| ())
}

/// Removes a jar Hopper does not track (no CurseForge project).
pub fn remove_loose_file(inst: &Instance, file_name: &str) -> anyhow::Result<()> {
    move_out(&inst.root, &inst.mods_dir().join(file_name), false).map(|_| ())
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Update {
    pub project_id: u64,
    pub name: String,
    pub from: String,
    pub file: cf::File,
}

impl Update {
    /// The installed and offered versions, read from the two file names.
    pub fn versions(&self) -> (String, String) {
        let (old, new) = version_change(&self.from, &self.file.file_name);
        // File names that don't say a version ("Pack.zip" both times):
        // the new file's date tells them apart.
        if old == new {
            let when = crate::time::date_of(&self.file.file_date);
            if !when.is_empty() {
                return ("yours".into(), when);
            }
        }
        (old, new)
    }

    /// The jar installed already has the offered file's name: it is that
    /// version, and only Hopper's note of which file it is lags behind
    /// (a jar copied in by hand or from another copy of the pack). Not an
    /// update; offering it would show a date for a version it can't name.
    pub fn same_file(&self) -> bool {
        let jar = |n: &str| n.to_ascii_lowercase().trim_end_matches(".disabled").to_string();
        jar(&self.from).ends_with(".jar") && jar(&self.from) == jar(&self.file.file_name)
    }
}

/// How big a jump an update is, for the review before updating several.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Risk {
    /// Same major and minor version.
    Patch,
    /// A new major or minor version, or one Hopper can't read.
    Major,
    /// An alpha or beta file.
    Pre,
}

impl Risk {
    /// Best effort, from the versions in the two file names.
    pub fn of(u: &Update) -> Self {
        if u.file.release_type > 1 {
            return Risk::Pre;
        }
        let (old, new) = u.versions();
        let (a, b) = (version_nums(&old), version_nums(&new));
        match (a.len(), b.len()) {
            (0, _) | (_, 0) => Risk::Major,
            // A lone build number counts as a patch.
            (1, 1) => Risk::Patch,
            _ if a.first() != b.first() || a.get(1) != b.get(1) => Risk::Major,
            _ => Risk::Patch,
        }
    }

    /// "patch", "major" or "pre".
    pub fn key(self) -> &'static str {
        match self {
            Risk::Patch => "patch",
            Risk::Major => "major",
            Risk::Pre => "pre",
        }
    }

    /// The group's name in the review before updating.
    pub fn name(self) -> &'static str {
        match self {
            Risk::Patch => "Small fixes",
            Risk::Major => "Bigger updates",
            Risk::Pre => "Alpha / beta",
        }
    }

    /// What the group means, for the line beside its name.
    pub fn about(self) -> &'static str {
        match self {
            Risk::Patch => "small changes on the version you have",
            Risk::Major => "new versions: worth a look at what changed",
            Risk::Pre => "test versions, not marked as releases",
        }
    }

    /// The group's line in the review: "3 mods · small changes on the
    /// version you have". The count sits in words, so it never reads as a
    /// number of bugs.
    pub fn note(self, n: usize) -> String {
        format!("{n} {} · {}", if n == 1 { "mod" } else { "mods" }, self.about())
    }
}

/// The numbers at the start of a version: "5.27.26-beta" gives [5, 27, 26].
pub fn version_nums(v: &str) -> Vec<u64> {
    let Some(start) = v.find(|c: char| c.is_ascii_digit()) else {
        return Vec::new();
    };
    v[start..]
        .split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .next()
        .unwrap_or("")
        .split('.')
        .map_while(|p| p.parse().ok())
        .collect()
}

/// What would stop the game loading with `file` in place, known before it
/// downloads: from the dependencies the site lists for it. Returns the
/// problems with a name (an installed mod turned off, or one it refuses to
/// load beside). A mod the instance lacks isn't one: the update brings it.
///
/// A newer loader or Minecraft the file needs is only in the jar, so it
/// shows after the update.
pub fn load_problems(inst: &Instance, file: &cf::File) -> Vec<String> {
    let mut issues = Vec::new();
    for dep in required_of(file) {
        // Updates don't turn mods on.
        if let Some(a) = inst.addons.iter().find(|a| a.project_id == dep && !a.enabled) {
            issues.push(format!("needs {}, which is turned off", a.name));
        }
    }
    for d in file.dependencies.iter().filter(|d| d.relation_type == cf::DEP_INCOMPATIBLE) {
        if let Some(a) = inst.addons.iter().find(|a| a.project_id == d.mod_id && a.enabled) {
            issues.push(format!("won't load beside {}", a.name));
        }
    }
    issues
}

/// The part of two file names that differs, widened to whole
/// version-looking pieces: "create-1.21.1-6.0.4.jar" and
/// "create-1.21.1-6.0.6.jar" give ("6.0.4", "6.0.6"). Names with nothing
/// in common come back whole, minus the extension.
pub fn version_change(from: &str, to: &str) -> (String, String) {
    fn stem(s: &str) -> &str {
        s.strip_suffix(".jar")
            .or_else(|| s.strip_suffix(".zip"))
            .unwrap_or(s)
    }
    let (a, b) = (stem(from), stem(to));
    let sep = |c: char| matches!(c, '-' | '_' | '+' | ' ');
    // Common prefix, backed up to just after a separator.
    let mut pre = a
        .char_indices()
        .zip(b.chars())
        .take_while(|((_, x), y)| x == y)
        .map(|((i, x), _)| i + x.len_utf8())
        .last()
        .unwrap_or(0);
    while pre > 0 && !a[..pre].ends_with(sep) {
        pre -= a[..pre].chars().next_back().map_or(1, char::len_utf8);
    }
    // Common suffix (after the prefix), moved to just before a separator.
    let (ra, rb) = (&a[pre..], &b[pre.min(b.len())..]);
    let mut suf = ra
        .chars()
        .rev()
        .zip(rb.chars().rev())
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x.len_utf8())
        .sum::<usize>();
    while suf > 0 && !ra[ra.len() - suf..].starts_with(sep) {
        suf -= ra[ra.len() - suf..].chars().next().map_or(1, char::len_utf8);
    }
    let (x, y) = (&ra[..ra.len() - suf], &rb[..rb.len() - suf]);
    if x.is_empty() || y.is_empty() {
        return (a.to_string(), b.to_string());
    }
    (x.to_string(), y.to_string())
}

/// The CurseForge projects whose updates are looked up. Reads `project_id`
/// only: a row that merely shows as a project (`Addon::shown_as`, a pack's
/// own override jar) has none, so no update comes from it.
pub(crate) fn update_projects(addons: &[Addon]) -> Vec<u64> {
    addons
        .iter()
        .filter(|a| a.project_id != 0 && !crate::modrinth::is_mr(a.project_id) && !crate::sources::is_src(a.project_id))
        .map(|a| a.project_id)
        .collect()
}

/// Whether an update check leaves some of `addons` out because there is no
/// CurseForge key: finding nothing then doesn't mean all are up to date.
pub fn unchecked_without_key(addons: &[Addon], has_key: bool) -> bool {
    !has_key && !update_projects(addons).is_empty()
}

/// Newer files for installed projects that fit the instance. `check`: a look
/// the player asked for ([`Check::Manual`]) asks GitHub for its newest
/// releases; an automatic one may use an answer from the last few minutes.
pub fn check_updates(inst: &Instance, check: crate::sources::Check) -> anyhow::Result<Vec<Update>> {
    let t = std::time::Instant::now();
    // Mods from GitHub and other links are looked up beside the sites (8
    // GitHub lookups took 0.5-8 s on a 647-mod pack, one after another).
    let (sites, src) = std::thread::scope(|s| {
        let src = s.spawn(|| (crate::sources::updates(inst, check), t.elapsed()));
        let sites = (site_updates(inst), t.elapsed());
        (sites, src.join().unwrap_or_else(|_| (Err(anyhow::anyhow!("the source check stopped")), t.elapsed())))
    });
    log::info!("update check for {}: sites {} ms, sources {} ms", inst.name, sites.1.as_millis(), src.1.as_millis());
    merge_updates(&inst.name, sites.0, src.0)
}

/// The sites' updates, then the sources': a source's trouble (a rate limit,
/// a host that's down) never hides the sites' updates.
fn merge_updates(name: &str, sites: anyhow::Result<Vec<Update>>, src: anyhow::Result<Vec<Update>>) -> anyhow::Result<Vec<Update>> {
    let mut out = sites?;
    match src {
        Ok(src) => out.extend(src),
        Err(e) if !out.is_empty() => log::warn!("source updates for {name}: {e:#}"),
        Err(e) => return Err(e),
    }
    Ok(out)
}

/// [`check_updates`] for CurseForge and Modrinth.
fn site_updates(inst: &Instance) -> anyhow::Result<Vec<Update>> {
    // Without a CurseForge key only Modrinth's mods can be checked.
    let ids: Vec<u64> = if cf::api_key().is_some() {
        update_projects(&inst.addons)
    } else {
        Vec::new()
    };
    let mods = if ids.is_empty() { Vec::new() } else { cf::get_mods(&ids)? };
    let loader = loader_of(inst).api_id();
    let mut newest: HashMap<u64, u64> = HashMap::new();
    for m in &mods {
        let Some(a) = inst
            .addons
            .iter()
            .find(|a| a.project_id == m.id && !a.locked)
        else {
            continue;
        };
        let best = newer_file_id(inst, a, m, loader);
        if let Some(b) = best
            && b > a.file_id
        {
            newest.insert(m.id, b);
        }
    }
    let files = if newest.is_empty() { Vec::new() } else { cf::get_files(&newest.values().copied().collect::<Vec<_>>())? };
    // A recheck downloads the jar to read it (1-2 s each, 6 on a 647-mod
    // pack): they run side by side, the list keeping its order.
    let mut out: Vec<Update> = crate::configindex::par_map(&files, |f| {
        let a = inst.addons.iter().find(|a| a.project_id == f.mod_id)?;
        // Recheck the full list for jars tagged across Minecraft eras,
        // keeping the installed file's release-channel limit.
        let f = if f.mixed_era(&inst.game_version) {
            let is_mod = a.class_id == 0 || a.class_id == cf::CLASS_MODS;
            let l = if is_mod { loader_of(inst) } else { Loader::Any };
            let list = crate::source::files(a.project_id, &inst.game_version, l).ok()?;
            let channel = inst.settings.release_channel.max(1);
            let max = update_max(channel, a.release_type, list.iter().any(|f| f.release_type <= channel));
            let list: Vec<_> = list.into_iter().filter(|f| f.id > a.file_id && f.release_type <= max).collect();
            let picked = pick_update(&list, &inst.game_version, max, a.file_id)?;
            checked_pick(&list, picked, inst, max, |f| mixed_era_refusal(inst, f)).ok()??.clone()
        } else {
            f.clone()
        };
        Some(Update {
            project_id: f.mod_id,
            name: a.name.clone(),
            from: a.file_name.clone(),
            file: f,
        })
    })
    .into_iter()
    .flatten()
    .collect();
    // Modrinth failing (a timeout, say) leaves CurseForge's updates up
    // rather than none; with none to show, its error shows instead.
    match modrinth_updates(inst) {
        Ok(mr) => out.extend(mr),
        Err(e) if !out.is_empty() => log::warn!("Modrinth updates for {}: {e:#}", inst.name),
        Err(e) => return Err(e),
    }
    Ok(out)
}

/// Test versions of mods in an instance that takes releases only, newer
/// than the installed file and than any release among `offers`. Not updates:
/// the mod list shows them beside the mod, and Update all never takes one.
pub fn check_betas(inst: &Instance, offers: &[Update]) -> anyhow::Result<Vec<Update>> {
    if inst.settings.release_channel > 1 {
        return Ok(Vec::new());
    }
    let wants: Vec<&Addon> = inst.addons.iter().filter(|a| !a.locked).collect();
    let offer = |a: &Addon| offers.iter().find(|u| u.project_id == a.project_id).map(|u| &u.file);
    let worth = |a: &Addon, f: &cf::File| {
        worth_flagging(f, &crate::file_age::Age::of_addon(a), offer(a), &inst.game_version)
    };
    let found = |a: &Addon, file: cf::File| Update { project_id: a.project_id, name: a.name.clone(), from: a.file_name.clone(), file };
    let mut out = Vec::new();

    let ids = if cf::api_key().is_some() { update_projects(&inst.addons) } else { Vec::new() };
    let mods = if ids.is_empty() { Vec::new() } else { cf::get_mods(&ids)? };
    let loader = loader_of(inst).api_id();
    let newest: Vec<u64> = mods
        .iter()
        .filter_map(|m| {
            let a = wants.iter().find(|a| a.project_id == m.id)?;
            let mod_class = m.class_id.unwrap_or(cf::CLASS_MODS) == cf::CLASS_MODS;
            m.latest_files_indexes
                .iter()
                .filter(|ix| ix.release_type == 2 && ix.game_version == inst.game_version && ix.file_id > a.file_id)
                .filter(|ix| !mod_class || loader.is_none() || ix.mod_loader.is_none() || ix.mod_loader == loader)
                .map(|ix| ix.file_id)
                .max()
        })
        .collect();
    if !newest.is_empty() {
        for f in cf::get_files(&newest)? {
            if let Some(a) = wants.iter().find(|a| a.project_id == f.mod_id)
                && worth(a, &f)
            {
                out.push(found(a, f));
            }
        }
    }

    let mr: Vec<&&Addon> = wants.iter().filter(|a| !a.mr_sha1.is_empty()).collect();
    if !mr.is_empty() {
        let hashes: Vec<String> = mr.iter().map(|a| a.mr_sha1.clone()).collect();
        let latest = crate::modrinth::latest_by_sha1(&hashes, &inst.game_version, loader_of(inst), 2)?;
        for a in mr {
            let Some(v) = latest.get(&a.mr_sha1) else { continue };
            let f = crate::modrinth::version_to_file(v);
            if v.id != a.mr_version && worth(a, &f) {
                out.push(found(a, f));
            }
        }
    }
    Ok(out)
}

/// A beta (not an alpha) newer than what's installed and than the release on
/// offer: an older one than that release fixes nothing the update doesn't.
fn worth_flagging(f: &cf::File, have: &crate::file_age::Age, offer: Option<&cf::File>, game_version: &str) -> bool {
    f.release_type == 2
        && !f.mixed_era(game_version)
        && f.age().newer_than(have)
        && offer.is_none_or(|o| f.newer_than(o))
}

/// Projects whose installed CurseForge file the author archived. One
/// batched `/mods/files` call per 500 installed files; none without a key.
pub fn archived_projects(inst: &Instance) -> anyhow::Result<HashSet<u64>> {
    if cf::api_key().is_none() {
        return Ok(HashSet::new());
    }
    let ids: Vec<u64> = inst
        .addons
        .iter()
        .filter(|a| a.file_id != 0 && a.project_id != 0 && !crate::modrinth::is_mr(a.project_id) && !crate::sources::is_src(a.project_id))
        .map(|a| a.file_id)
        .collect();
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    Ok(archived_in(&inst.addons, &cf::get_files(&ids)?))
}

/// The projects among `addons` whose installed file is an archived one of `files`.
pub fn archived_in(addons: &[Addon], files: &[cf::File]) -> HashSet<u64> {
    files
        .iter()
        .filter(|f| f.archived())
        .filter(|f| addons.iter().any(|a| a.project_id == f.mod_id && a.file_id == f.id))
        .map(|f| f.mod_id)
        .collect()
}

/// The newest CurseForge file of `m` for this instance, from its file
/// index: right Minecraft version and loader, within [`update_max`].
/// Bigger than `a.file_id` means an update.
pub fn newer_file_id(inst: &Instance, a: &Addon, m: &cf::Mod, loader: Option<u32>) -> Option<u64> {
    let mod_class = m.class_id.unwrap_or(cf::CLASS_MODS) == cf::CLASS_MODS;
    let fits = || {
        m.latest_files_indexes
            .iter()
            .filter(|ix| ix.game_version == inst.game_version)
            .filter(|ix| !mod_class || loader.is_none() || ix.mod_loader.is_none() || ix.mod_loader == loader)
    };
    let channel = inst.settings.release_channel.max(1);
    let max = update_max(channel, a.release_type, fits().any(|ix| ix.release_type <= channel));
    fits().filter(|ix| ix.release_type <= max).map(|ix| ix.file_id).max()
}

/// The least stable file an update may be: the instance's channel. A mod on a
/// test version waits for a release from there; only a mod with nothing on the
/// channel at all (`on_channel`) goes on getting test versions.
pub fn update_max(channel: u32, installed: u32, on_channel: bool) -> u32 {
    if on_channel { channel } else { channel.max(installed) }
}

/// Newer Modrinth versions for Modrinth-sourced files, by file hash.
fn modrinth_updates(inst: &Instance) -> anyhow::Result<Vec<Update>> {
    let mr: Vec<&crate::instances::Addon> = inst
        .addons
        .iter()
        .filter(|a| !a.mr_sha1.is_empty() && !a.locked)
        .collect();
    if mr.is_empty() {
        return Ok(Vec::new());
    }
    let channel = inst.settings.release_channel.clamp(1, 3);
    let ask = |mods: &[&Addon], max: u32| {
        let hashes: Vec<String> = mods.iter().map(|a| a.mr_sha1.clone()).collect();
        let once = || crate::modrinth::latest_by_sha1(&hashes, &inst.game_version, loader_of(inst), max);
        // One retry: a connection that times out once usually goes through.
        once().or_else(|_| once())
    };
    let mut latest = ask(&mr, channel)?;
    // Nothing on the channel for a mod that is on a test version: ask again
    // on its own, once per channel in use.
    for max in channel + 1..=3 {
        let left: Vec<&Addon> = mr.iter().copied().filter(|a| a.release_type == max && !latest.contains_key(&a.mr_sha1)).collect();
        if !left.is_empty() {
            latest.extend(ask(&left, max)?);
        }
    }
    Ok(mr
        .into_iter()
        .filter_map(|a| {
            let v = latest.get(&a.mr_sha1)?;
            let mut f = crate::modrinth::version_to_file(v);
            // The newest on the channel asked: the channel, or the installed
            // file's where the mod has nothing on it.
            let max = channel.max(f.release_type);
            // Recheck the newest-first list for jars tagged across eras,
            // keeping the installed file's release-channel limit.
            if f.mixed_era(&inst.game_version) {
                let is_mod = a.class_id == 0 || a.class_id == cf::CLASS_MODS;
                let l = if is_mod { loader_of(inst) } else { Loader::Any };
                let list = crate::source::files(a.project_id, &inst.game_version, l).ok()?;
                // Newest first: only files above the installed one are newer.
                let ver = |f: &cf::File| f.modrinth.as_ref().is_some_and(|m| m.version_id == a.mr_version);
                let end = list.iter().position(ver).unwrap_or(list.len());
                let list = &list[..end];
                let picked = list.iter().find(|f| f.release_type <= max)?;
                f = checked_pick(list, picked, inst, max, |f| mixed_era_refusal(inst, f)).ok()??.clone();
            }
            let id = f.modrinth.as_ref().map_or(v.id.as_str(), |m| m.version_id.as_str()).to_string();
            // Never a step back: the installed file may be newer than the
            // newest the channel allows.
            let older = f.age().cmp(&crate::file_age::Age::of_addon(a)) == std::cmp::Ordering::Less;
            (id != a.mr_version && f.release_type <= max && !older).then(
                || Update {
                    project_id: a.project_id,
                    name: a.name.clone(),
                    from: a.file_name.clone(),
                    file: f,
                },
            )
        })
        .collect())
}

/// Returns the download pages of files whose authors allow website
/// downloads only, for the user to open.
pub fn apply_updates(inst: &mut Instance, updates: &[Update], job: &Job) -> anyhow::Result<Vec<String>> {
    apply_updates_with(inst, updates, job, &|_, _| {})
}

/// [`apply_updates`], telling `on` how each project goes:
/// `(project, Some(0..=1))` as its file downloads, `(project, None)` once
/// it's in place.
pub fn apply_updates_with(
    inst: &mut Instance,
    updates: &[Update],
    job: &Job,
    on: &(dyn Fn(u64, Option<f32>) + Sync),
) -> anyhow::Result<Vec<String>> {
    Ok(apply_updates_pulling(inst, updates, &|_| None, job, on)?.pages)
}

/// What an update did beyond the updates asked for.
#[derive(Default, Debug)]
pub struct Applied {
    /// Download pages of website-only files, for the user to open.
    pub pages: Vec<String>,
    /// Updates of installed mods taken along.
    pub taken: Vec<Update>,
    /// Mods that weren't installed and came with a new version.
    pub added: Vec<Added>,
    /// What each held-back update is short of.
    pub needs: Vec<Need>,
}

/// A mod a new version needed that the instance didn't have.
#[derive(Clone, Debug)]
pub struct Added {
    pub project_id: u64,
    pub name: String,
    pub file_name: String,
    /// The updates (by project) that wouldn't go in without it.
    pub needed_by: Vec<u64>,
}

/// Why an update waits: the other mod it needs.
#[derive(Clone, Debug)]
pub struct Need {
    /// The update waiting, by project.
    pub for_project: u64,
    /// That mod's name, or its mod id when no page is known.
    pub name: String,
    /// Its project; 0 when none is known.
    pub project: u64,
    /// What to type in Browse for it.
    pub search: String,
    /// Set when no new enough version of it is published: what to tell the
    /// player, who then has nothing to go and get.
    pub not_out: Option<String>,
}

/// Why `name`'s update was left out, from the note its job wrote.
pub fn held_reason(notes: &[String], name: &str) -> Option<String> {
    let why = notes.iter().find_map(|n| n.strip_prefix(name)?.strip_prefix(": not updated, because "))?;
    let why = why.strip_prefix(name).map_or_else(|| why.to_string(), |rest| format!("it{rest}"));
    Some(format!("{name} wasn't updated: {}", why.trim_end_matches('.')))
}

/// The other mods an update may take along: turned-on ones providing a mod
/// id in `wanted` that have an offer. Never a locked mod, nor the one file
/// the player keeps a mod from ([`Addon::locked_version`]).
fn pulled(inst: &Instance, wanted: &HashSet<String>, going: &HashSet<u64>, spare: &dyn Fn(u64) -> Option<Update>) -> Vec<(cf::Mod, Update, bool)> {
    inst.addons
        .iter()
        .filter(|a| a.enabled && !a.locked && !going.contains(&a.project_id))
        .filter(|a| crate::deps::provides_any(&inst.addon_path(a), wanted))
        .filter_map(|a| {
            let u = spare(a.project_id)?;
            let changed = u.file.source.as_ref().is_some_and(|s| s.changed);
            (!changed && u.file.file_name != a.locked_version).then(|| (addon_as_mod(a), u, a.from_pack))
        })
        .collect()
}

/// [`apply_updates_with`] that, rather than leave an update out because
/// another mod is too old (or too tied to the old one), takes that mod's
/// update too, and installs one a new version needs that isn't there at all.
/// `spare` gives the update on offer for a project, if the caller may apply
/// it.
pub fn apply_updates_pulling(
    inst: &mut Instance,
    updates: &[Update],
    spare: &dyn Fn(u64) -> Option<Update>,
    job: &Job,
    on: &(dyn Fn(u64, Option<f32>) + Sync),
) -> anyhow::Result<Applied> {
    apply_batch(inst, updates, spare, &HashSet::new(), job, on)
}

/// [`apply_updates_pulling`]; a mod added only for updates in `for_me` is
/// marked "Only on this PC", as those are.
fn apply_batch(
    inst: &mut Instance,
    updates: &[Update],
    spare: &dyn Fn(u64) -> Option<Update>,
    for_me: &HashSet<u64>,
    job: &Job,
    on: &(dyn Fn(u64, Option<f32>) + Sync),
) -> anyhow::Result<Applied> {
    let todo: Vec<(cf::Mod, Update, bool)> = updates
        .iter()
        .filter(|u| {
            // A file that changed under the same release isn't installed
            // in a batch; the player installs it on purpose from Versions.
            let changed = u.file.source.as_ref().is_some_and(|s| s.changed);
            if changed {
                job.note(format!(
                    "{}: the file for this release changed at its source without a new release, so it wasn't installed",
                    u.name
                ));
            }
            !changed
        })
        .filter_map(|u| {
            let a = inst.addons.iter().find(|a| a.project_id == u.project_id)?;
            Some((addon_as_mod(a), u.clone(), a.from_pack))
        })
        .collect();
    // Downloads run side by side; the instance's records change one at a
    // time after. One file shows its bytes, several count files.
    let root = inst.root.clone();
    // Never put a downloadable jar on the game's classpath before validating the batch.
    let stage = tempfile::Builder::new().prefix(".hopper-update-").tempdir_in(&root)?;
    // `asked`: a website-only file the player didn't ask for isn't queued.
    let fetch = |todo: Vec<(cf::Mod, Update, bool)>, asked: bool| -> Vec<Download> {
        let one = todo.len() == 1;
        let counting = crate::modpack::Counting {
            // "x / y mods" would be wrong when shaders or packs ride along.
            unit: if todo.iter().all(|(m, _, _)| m.class_id == Some(cf::CLASS_MODS)) {
                crate::jobs::Unit::Mods
            } else {
                crate::jobs::Unit::Files
            },
            bytes: todo.iter().map(|(_, u, _)| u.file.file_length).sum(),
            name: &|(m, _, _): &(cf::Mod, Update, bool)| m.name.clone(),
            outcome: &|r: &anyhow::Result<Fetched>| match r {
                Ok(Fetched::File(dest)) => crate::modpack::Outcome::Done(fs::metadata(dest).map_or(0, |m| m.len())),
                Ok(Fetched::Pending(_)) => crate::modpack::Outcome::Waiting,
                Err(_) => crate::modpack::Outcome::Failed,
            },
        };
        let got = crate::modpack::parallel(&todo, job, counting, |_, (m, u, from_pack)| {
            let total = u.file.file_length.max(1) as f32;
            on(u.project_id, Some(0.0));
            let name = &u.file.file_name;
            anyhow::ensure!(std::path::Path::new(name).file_name() == Some(name.as_ref()) && !name.contains(['/', '\\', ':']), "Invalid update filename");
            let r = fetch_file(&stage.path().join(u.project_id.to_string()), m, &u.file, *from_pack, job, one, &|n| {
                on(u.project_id, Some((n as f32 / total).min(1.0)))
            });
            // A website-only file is on the task's list the moment it's found;
            // the rest of the downloads go on.
            if let Ok(Fetched::Pending(p)) = &r
                && asked
                && crate::modpack::add_pending(&root, std::slice::from_ref(p)).is_ok()
            {
                job.web_file(&root, p);
            }
            r
        });
        todo.into_iter().zip(got).map(|((m, u, from_pack), r)| (m, u, from_pack, r)).collect()
    };
    let mut fetched = fetch(todo, true);
    let asked = fetched.len();
    // A few rounds: a mod taken along can need one of its own.
    // The mod ids looked up so far, and the page of each that was found.
    let mut looked: HashMap<String, Option<cf::Mod>> = HashMap::new();
    for _ in 0..5 {
        let found = holds(inst, &fetched, None);
        if found.held.is_empty() || job.is_cancelled() {
            break;
        }
        let going: HashSet<u64> = fetched.iter().map(|(_, u, _, _)| u.project_id).collect();
        let before = fetched.len();
        fetched.extend(fetch(pulled(inst, &found.wanted, &going, spare), false));
        let replaced: Vec<std::path::PathBuf> = inst.addons.iter().filter(|a| going.contains(&a.project_id)).map(|a| seen_state(inst, a).0).collect();
        for (i, id, range) in found.lacks {
            let Some(range) = range else { continue };
            if looked.contains_key(&id) || crate::deps::installed_provider(&inst.mods_dir(), &id, &replaced).is_some() {
                continue;
            }
            let file = fetched[i].1.file.clone();
            let going: HashSet<u64> = fetched.iter().map(|(_, u, _, _)| u.project_id).collect();
            let (page, got) = library_for(inst, &file, &id, &range, &going, stage.path(), job);
            looked.insert(id, page);
            fetched.extend(got);
        }
        if fetched.len() == before {
            break;
        }
    }
    // Nothing the player didn't ask for goes in unless it lets something through.
    let stuck = |f: &[Download], skip: Option<usize>| -> HashSet<u64> {
        holds(inst, f, skip).held.into_iter().map(|(i, _)| i).filter(|&i| i < asked).map(|i| f[i].1.project_id).collect()
    };
    let mut i = fetched.len();
    while i > asked {
        i -= 1;
        if stuck(&fetched, Some(i)).len() <= stuck(&fetched, None).len() {
            let _ = fetched.remove(i);
            // Another may have been there only for this one.
            i = fetched.len();
        }
    }
    let now_stuck = stuck(&fetched, None);
    let mut added: Vec<Added> = Vec::new();
    let mut taken: Vec<Update> = Vec::new();
    for (i, (m, u, _, _)) in fetched.iter().enumerate().skip(asked) {
        if !u.from.is_empty() {
            taken.push(u.clone());
            continue;
        }
        let needed_by: Vec<u64> = stuck(&fetched, Some(i)).difference(&now_stuck).copied().collect();
        added.push(Added { project_id: u.project_id, name: m.name.clone(), file_name: u.file.file_name.clone(), needed_by });
    }
    let found = holds(inst, &fetched, None);
    let mut needs: Vec<Need> = Vec::new();
    for (i, id, _) in found.lacks {
        if i >= asked || needs.iter().any(|n| n.for_project == fetched[i].1.project_id) {
            continue;
        }
        // The page found for it, else the installed mod that is it.
        let page = looked.get(&id).cloned().flatten().map(|m| (m.id, m.name)).or_else(|| {
            let jar = crate::deps::installed_provider(&inst.mods_dir(), &id, &[])?;
            let a = inst.addons.iter().find(|a| a.project_id != 0 && same_path(&seen_state(inst, a).0, &jar))?;
            Some((a.project_id, a.name.clone()))
        });
        let search = page.as_ref().map_or_else(|| search_text_for_mod_id(&id), |p| name_head(&p.1).to_lowercase());
        let (project, name) = page.unwrap_or((0, id));
        let not_out = found.held.iter().find(|h| h.0 == i).and_then(|h| found.too_old.get(&h.1)).filter(|_| project != 0).and_then(|(range, have, jar)| {
            let files = crate::source::files(project, &inst.game_version, loader_of(inst)).ok()?;
            let names: Vec<String> = files.iter().flat_map(|f| [f.file_name.clone(), f.display_name.clone()]).collect();
            let versions = crate::deps::range_words(range).replace(&format!("{}-", inst.game_version), "");
            crate::deps::not_out_yet(range, have, jar, &names, &inst.game_version)
                .then(|| format!("{} wasn't updated: {name} {versions} isn't out for Minecraft {} yet", fetched[i].1.name, inst.game_version))
        });
        needs.push(Need { for_project: fetched[i].1.project_id, name, project, search, not_out });
    }
    // Kept from friends with the update they came for, before a file lands.
    let mine: Vec<(u64, String)> = added.iter().filter(|a| !a.needed_by.is_empty() && a.needed_by.iter().all(|p| for_me.contains(p))).map(|a| (a.project_id, a.name.clone())).collect();
    if !mine.is_empty() {
        let _edit = crate::instances::edit_lock(&inst.root);
        crate::instances::reload(inst);
        crate::onlyhere::mark_projects(inst, &mine);
        inst.save()?;
    }
    for a in &added {
        if let Some((_, u, _, _)) = fetched[..asked].iter().find(|f| a.needed_by.contains(&f.1.project_id)) {
            crate::actor::via(&a.file_name, &u.name);
        }
    }
    // What the others need goes in before them.
    fetched.rotate_left(asked);
    let pages = place_fetched(inst, fetched, job, on)?;
    job.check_cancelled()?;
    let landed = |project: u64, file: &str| inst.addons.iter().any(|a| a.project_id == project && a.file_name.trim_end_matches(".disabled") == file);
    taken.retain(|u| landed(u.project_id, &u.file.file_name));
    added.retain(|a| landed(a.project_id, &a.file_name));
    Ok(Applied { pages, taken, added, needs })
}

/// The mod `id` for a new version (`file`) that needs it at `range` while the
/// instance lacks it, downloaded and read to be it. The projects the file
/// lists as required are tried first, then the page Browse finds for the id.
/// Also the page to send the player to when it can't be fetched.
fn library_for(
    inst: &Instance,
    file: &cf::File,
    id: &str,
    range: &str,
    going: &HashSet<u64>,
    stage: &std::path::Path,
    job: &Job,
) -> (Option<cf::Mod>, Option<Download>) {
    job.detail(format!("Looking up {id}"));
    let want = squash_id(id);
    let named = |m: &cf::Mod| hit_is_mod_id(&want, &m.slug, &m.name) || is_prefixed_mod_id(&want, &m.slug, &m.name);
    let new = |m: &cf::Mod| {
        !going.contains(&m.id) && m.class_id.unwrap_or(cf::CLASS_MODS) == cf::CLASS_MODS && crate::browse::installed_addon(inst, m).is_none()
    };
    let have: HashSet<u64> = inst.addons.iter().map(|a| a.project_id).collect();
    let mut listed: Vec<cf::Mod> = required_of(file).into_iter().filter(|p| !have.contains(p)).filter_map(|p| crate::source::get_mod(p).ok()).filter(new).collect();
    listed.sort_by_key(|m| !named(m));
    let only = listed.len() == 1;
    let mut page: Option<cf::Mod> = None;
    let mut tried = HashSet::new();
    // Looking the id up asks the sites several times: only when the file's
    // own list didn't give it.
    let searched = std::iter::once_with(|| project_for_mod_id(inst, id).ok().flatten().filter(new)).flatten().map(|m| (m, true));
    for (m, by_id) in listed.into_iter().map(|m| (m, false)).chain(searched) {
        if job.is_cancelled() || !tried.insert(m.id) {
            continue;
        }
        // A page worth sending the player to: it is the mod by name, not
        // merely some other requirement of the file.
        if page.is_none() && (by_id || only || named(&m)) {
            page = Some(m.clone());
        }
        match fetch_library(inst, &m, id, range, stage, job) {
            Ok(Some(d)) => return (Some(m), Some(d)),
            Ok(None) => {}
            Err(e) => log::warn!("getting {} for {id}: {e:#}", m.name),
        }
    }
    (page, None)
}

/// The file of `m` for this instance that is mod `id` at `range`: the one
/// Browse would install, else the newest of any kind. `None`: no such file,
/// or only the website gives it.
fn fetch_library(inst: &Instance, m: &cf::Mod, id: &str, range: &str, stage: &std::path::Path, job: &Job) -> anyhow::Result<Option<Download>> {
    let Some(best) = best_file(m.id, m.class_id, inst)? else { return Ok(None) };
    let get = |f: cf::File| -> anyhow::Result<Option<Download>> {
        let Fetched::File(dest) = fetch_file(&stage.join(format!("{}-{}", m.id, f.id)), m, &f, false, job, true, &|_| {})? else {
            return Ok(None);
        };
        if !crate::deps::fits(&dest, id, range) {
            return Ok(None);
        }
        let u = Update { project_id: m.id, name: m.name.clone(), from: String::new(), file: f };
        Ok(Some((m.clone(), u, false, Ok(Fetched::File(dest)))))
    };
    let first = best.id;
    if let Some(d) = get(best)? {
        return Ok(Some(d));
    }
    let newest = crate::source::files(m.id, &inst.game_version, loader_of(inst))?.into_iter().next();
    match newest.filter(|f| f.id != first) {
        Some(f) => get(f),
        None => Ok(None),
    }
}

/// [`apply_updates_with`], where the projects in `for_me` ("Update for me
/// only" in a pack kept the same as friends) are marked "Only on this PC"
/// as friends have them, and saved before any new file lands, so friends
/// sync never sends the update. Once it's done, a mod whose update didn't
/// land gives its mark back; one that did stays kept (its mark follows the
/// new file's key, see [`place_file`]).
pub fn apply_updates_marking(
    inst: &mut Instance,
    updates: &[Update],
    for_me: &std::collections::HashSet<u64>,
    spare: &dyn Fn(u64) -> Option<Update>,
    job: &Job,
    on: &(dyn Fn(u64, Option<f32>) + Sync),
) -> anyhow::Result<Applied> {
    if !updates.iter().any(|u| for_me.contains(&u.project_id)) {
        return apply_updates_pulling(inst, updates, spare, job, on);
    }
    // Start from what's on disk: a change that finished meanwhile may have
    // moved the folder on, and the marks must be saved on top of it.
    let (marks, files) = {
        let _edit = crate::instances::edit_lock(&inst.root);
        crate::instances::reload(inst);
        let before = (inst.only_here.clone(), inst.addons.iter().map(|a| a.file_name.clone()).collect::<Vec<_>>());
        crate::onlyhere::mark_updates(inst, updates.iter().filter(|u| for_me.contains(&u.project_id)));
        inst.save()?;
        before
    };
    // "For me only" takes nothing along: it would reach friends unmarked.
    let r = apply_batch(inst, updates, &|_| None, for_me, job, on);
    let _edit = crate::instances::edit_lock(&inst.root);
    crate::onlyhere::rollback_marks(inst, &marks, &files);
    let _ = inst.save();
    r
}

/// An update's download, ready to go in: the project, the update, whether
/// it's a pack mod, and what [`fetch_file`] got.
type Download = (cf::Mod, Update, bool, anyhow::Result<Fetched>);

/// The downloads that can't go in as the folder would be, by index and why,
/// and what's behind it (see [`crate::deps::holds`]), judged without the one
/// at `skip`.
fn holds(inst: &Instance, fetched: &[Download], skip: Option<usize>) -> crate::deps::Holds {
    // Which of `fetched` each change is, so a held one can be skipped.
    let (mut at, mut changes) = (Vec::new(), Vec::new());
    for (i, (m, u, _, result)) in fetched.iter().enumerate() {
        let Ok(Fetched::File(dest)) = result else { continue };
        if skip == Some(i) {
            continue;
        }
        if moved_on(inst, u).is_some() || m.class_id != Some(cf::CLASS_MODS) {
            continue;
        }
        // A mod that wasn't installed comes in turned on.
        let (mut old, mut enabled) = (Vec::new(), u.from.is_empty() && !inst.addons.iter().any(|a| a.project_id == u.project_id));
        for a in inst.addons.iter().filter(|a| a.project_id == u.project_id) {
            let (path, on) = seen_state(inst, a);
            old.push(path);
            enabled |= on;
        }
        at.push(i);
        changes.push(crate::deps::Change { old, new: enabled.then(|| dest.clone()) });
    }
    let mut found = crate::deps::holds(inst, &changes);
    found.held.iter_mut().for_each(|h| h.0 = at[h.0]);
    found.lacks.iter_mut().for_each(|l| l.0 = at[l.0]);
    found
}

/// Puts downloaded updates in place and saves. The instance is read again
/// first, under its [edit lock](crate::instances::edit_lock): the copy the
/// update started from may be older than what another job (a group's
/// changes, say) saved while the files downloaded, and replacing from that
/// copy would leave the other job's file in the folder beside this one.
fn place_fetched(
    inst: &mut Instance,
    fetched: Vec<Download>,
    job: &Job,
    on: &(dyn Fn(u64, Option<f32>) + Sync),
) -> anyhow::Result<Vec<String>> {
    let _edit = crate::instances::edit_lock(&inst.root);
    crate::instances::reload(inst);
    job.check_cancelled()?;
    let mut held = HashSet::new();
    for (i, why) in holds(inst, &fetched, None).held {
        job.note(format!("{}: not updated, because {why}.", fetched[i].1.name));
        held.insert(i);
    }
    job.check_cancelled()?;
    let mut pages = Vec::new();
    for (i, (m, u, from_pack, r)) in fetched.into_iter().enumerate() {
        if held.contains(&i) {
            continue;
        }
        // A disabled mod stays disabled (see `keep_history`).
        let r = r.and_then(|f| match f {
            Fetched::File(dest) => match moved_on(inst, &u) {
                Some(why) => {
                    discard_download(inst, &dest);
                    job.note(format!("{}: {why}", u.name));
                    Ok(false)
                }
                None => place_file(inst, &m, &u.file, from_pack, &dest).map(|_| {
                    note_doubt(inst, m.id, job);
                    true
                }),
            },
            // Hopper's download window gets it; no note to act on.
            Fetched::Pending(p) => {
                pages.push(p.url.clone());
                crate::modpack::add_pending(&inst.root, &[p]).map(|_| false)
            }
        });
        match r {
            Ok(true) => on(u.project_id, None),
            Ok(false) => {}
            Err(e) => {
                if !job.is_cancelled() {
                    job.note(format!("{}: {e:#}", u.name));
                }
            }
        }
    }
    inst.save()?;
    Ok(pages)
}

/// Why an update no longer fits the mod as the instance has it now: it was
/// offered for one file, and meanwhile the mod went to another (a friend's
/// change) or was removed. Putting it in then would undo that change.
fn moved_on(inst: &Instance, u: &Update) -> Option<&'static str> {
    if u.from.is_empty() {
        return None;
    }
    let now: Vec<&Addon> = inst.addons.iter().filter(|a| a.project_id == u.project_id).collect();
    if now.is_empty() {
        return Some("it was removed while the update downloaded, so it wasn't put back.");
    }
    if now.iter().any(|a| a.file_name.eq_ignore_ascii_case(&u.from) || a.file_name.eq_ignore_ascii_case(&u.file.file_name)) {
        return None;
    }
    Some("it changed to another file while the update downloaded, so the update was left out. Check for updates again.")
}

/// Deletes a download that isn't going in, unless a mod's file is there.
fn discard_download(inst: &Instance, dest: &std::path::Path) {
    if !inst.addons.iter().any(|a| same_path(&inst.addon_path(a), dest)) {
        let _ = fs::remove_file(dest);
    }
}

/// Puts another file of an installed mod in its place (a version picked by
/// hand), with the same checks as an update: a file that would leave the
/// game unable to start is refused, saying why.
pub fn change_version(inst: &mut Instance, a: &Addon, file: cf::File, job: &Job) -> anyhow::Result<FileInstall> {
    let name = file.file_name.clone();
    let u = Update { project_id: a.project_id, name: a.name.clone(), from: a.file_name.clone(), file };
    let notes = job.notes().len();
    let web = apply_updates_pulling(inst, &[u], &|_| None, job, &|_, _| {})?.pages;
    if inst.addons.iter().any(|x| x.project_id == a.project_id && x.file_name.trim_end_matches(".disabled") == name) {
        return Ok(FileInstall::Installed(name));
    }
    // Only the website has it: it waits on the task's download list.
    if !web.is_empty() {
        let pending = crate::modpack::pending_downloads(inst).into_iter().find(|p| p.file_name == name);
        return pending.map(FileInstall::Pending).context("the file needs a browser download");
    }
    job.check_cancelled()?;
    let why = job.notes().split_off(notes).join(" ");
    anyhow::bail!("{}", if why.is_empty() { format!("{}: {name} wasn't installed.", a.name) } else { why })
}

/// Installs one specific file of a project (CurseForge or Modrinth),
/// keeping its pack and enabled state. Returns the file name.
pub fn install_file(
    inst: &mut Instance,
    project_id: u64,
    file_id: u64,
    job: &Job,
) -> anyhow::Result<String> {
    match install_file_outcome(inst, project_id, file_id, None, job)? {
        FileInstall::Installed(name) => Ok(name),
        FileInstall::Pending(p) => Ok(p.file_name),
    }
}

/// Like [`install_file`], reporting whether the file landed on disk or was
/// queued for a browser download ([`FileInstall::Pending`]).
pub fn install_file_outcome(
    inst: &mut Instance,
    project_id: u64,
    file_id: u64,
    enabled: Option<bool>,
    job: &Job,
) -> anyhow::Result<FileInstall> {
    let f = crate::source::file(project_id, file_id)?;
    let known = inst.addons.iter().find(|a| a.project_id == project_id);
    let (m, from_pack) = match known {
        Some(a) => (addon_as_mod(a), a.from_pack),
        None => (crate::source::get_mod(project_id)?, false),
    };
    // Keeps a disabled mod disabled (see `keep_history`).
    let out = put_file_outcome(inst, &m, &f, from_pack, enabled, job)?;
    inst.save()?;
    Ok(out)
}

/// The project as `put_file` needs it, from what the instance already knows.
pub(crate) fn addon_as_mod(a: &crate::instances::Addon) -> cf::Mod {
    cf::Mod {
        id: a.project_id,
        name: a.name.clone(),
        class_id: Some(if a.class_id == 0 {
            cf::CLASS_MODS
        } else {
            a.class_id
        }),
        logo: Some(cf::Logo {
            thumbnail_url: a.icon.clone(),
            url: a.icon.clone(),
        }),
        authors: vec![cf::Author {
            name: a.author.clone(),
            ..Default::default()
        }],
        links: cf::Links {
            website_url: a.page.clone(),
            ..Default::default()
        },
        modrinth: (!a.mr_project.is_empty()).then(|| a.mr_project.clone()),
        ..Default::default()
    }
}

/// What the game does when a mod is in `mods/` twice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TwiceFate {
    /// It won't start (Fabric and Quilt refuse a mod id they see twice).
    #[default]
    Refuses,
    /// It loads the copy with the highest version and ignores the others
    /// (NeoForge, and Forge since 1.17: FML's `UniqueModListBuilder`).
    NewestLoads,
}

/// Whether this loader keeps the highest version when a mod id is in twice,
/// instead of refusing to start. NeoForge's log says it plainly ("Found 2
/// mods for first modid computercraft, selecting most recent based on
/// version data"); FancyModLoader's `UniqueModListBuilder.selectNewestModInfo`
/// does the sorting, and Forge's FML has had the same builder since 1.17.
/// Any other loader counts as refusing, the safe warning.
pub fn loader_keeps_newest(loader: &str, game_version: &str) -> bool {
    match Loader::from_loader_id(loader) {
        Loader::NeoForge => true,
        Loader::Forge => game_version.split('.').nth(1).and_then(|m| m.parse::<u32>().ok()).is_some_and(|m| m >= 17),
        _ => false,
    }
}

/// Two or more enabled jars in `mods/` that are one mod, whatever their
/// versions. Fabric and Quilt refuse to start with both; NeoForge and Forge
/// load the highest version ([`TwiceFate`]).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Duplicate {
    pub name: String,
    /// The copy to keep first: for [`TwiceFate::NewestLoads`] the one the
    /// game loads (highest version), otherwise the newest file.
    pub files: Vec<String>,
    /// Old Hopper Servers don't send these: they mean "refuses".
    #[serde(default)]
    pub fate: TwiceFate,
    /// The version that loads (`NewestLoads` only; empty when unknown).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub loads: String,
    /// Every copy came with the modpack: nothing the player did, and the
    /// pack ships it that way on purpose.
    #[serde(default)]
    pub all_from_pack: bool,
    /// The copies the modpack put there (of `files`). Never offered for
    /// removal: the pack ships them, and group sync keeps them too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pack_files: Vec<String>,
}

impl Duplicate {
    /// The game won't start: the Mods tab's warning.
    pub fn is_problem(&self) -> bool {
        self.fate == TwiceFate::Refuses
    }

    /// A copy the player added beside the pack's: a quiet note, not a
    /// warning, saying which one loads.
    pub fn is_note(&self) -> bool {
        self.fate == TwiceFate::NewestLoads && !self.all_from_pack
    }

    /// Whether it shows at all: a pack that ships a mod twice on purpose
    /// (two pack mods need the newer one) says nothing.
    pub fn is_shown(&self) -> bool {
        self.is_problem() || self.is_note()
    }

    /// "CC: Tweaked is in twice. Only 1.120.2 loads; the other copy does
    /// nothing." When a copy that doesn't load is the modpack's, it says the
    /// pack keeps it.
    pub fn note(&self) -> String {
        let others = self.files.len().saturating_sub(1);
        let which = if self.loads.is_empty() { "The newest one".to_string() } else { format!("Only {}", self.loads) };
        if !self.pack_files.is_empty() && self.removable().len() < others {
            return format!("{} is in twice. {which} loads; the modpack's own copy stays and does nothing.", self.name);
        }
        format!(
            "{} is in twice. {which} loads; the other cop{} does nothing.",
            self.name,
            if others == 1 { "y" } else { "ies" }
        )
    }

    /// The copies a "Remove other copy" button may take away: the ones that
    /// don't load (all but the first) and aren't the modpack's.
    pub fn removable(&self) -> Vec<String> {
        self.files.iter().skip(1).filter(|f| !self.pack_files.contains(f)).cloned().collect()
    }
}

/// Whether the copies of one mod are all the same mod to the loader: each
/// declares a first mod id and it is the same one. That is what FML groups by,
/// so only then does it pick the highest version; two jars that meet on a
/// second id or on a project only make it refuse.
fn same_first_id(first_ids: &[Option<&str>]) -> bool {
    match first_ids.first() {
        Some(Some(first)) => first_ids.iter().all(|i| *i == Some(*first)),
        _ => false,
    }
}

/// Enabled jars that are the same CurseForge/Modrinth project or declare
/// the same mod id. Files already queued to leave ([`crate::locked`]) don't
/// count. Reads every jar: run it off the UI thread.
pub fn duplicates(inst: &Instance) -> Vec<Duplicate> {
    let skip = crate::locked::queued_mods(&inst.root);
    let dir = inst.mods_dir();
    let Ok(rd) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut jars: Vec<(String, std::time::SystemTime)> = rd
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            let l = n.to_lowercase();
            (l.ends_with(".jar") && !skip.contains(&l))
                .then(|| (n, e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH)))
        })
        .collect();
    jars.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    // Key ("p:<project>" or "m:<mod id>") -> jars, in newest-first order.
    let mut by_key: HashMap<String, Vec<usize>> = HashMap::new();
    let mut names: Vec<String> = Vec::with_capacity(jars.len());
    // What the loader sees of each jar: its first mod id (FML groups copies
    // by it) and whether the modpack put it there.
    let mut firsts: Vec<Option<String>> = Vec::with_capacity(jars.len());
    let mut packed: Vec<bool> = Vec::with_capacity(jars.len());
    for (i, (file, _)) in jars.iter().enumerate() {
        let tracked = inst.addon_by_file(file);
        if let Some(a) = tracked.filter(|a| a.project_id != 0) {
            by_key.entry(format!("p:{}", a.project_id)).or_default().push(i);
        }
        let (mut ids, shown) = crate::deps::own_ids(&dir.join(file));
        names.push(match tracked {
            Some(a) => a.name.clone(),
            None if !shown.is_empty() => shown,
            None => file.clone(),
        });
        firsts.push(ids.first().cloned());
        packed.push(tracked.is_some_and(|a| a.from_pack));
        ids.sort();
        ids.dedup();
        for id in ids {
            by_key.entry(format!("m:{id}")).or_default().push(i);
        }
    }
    // Merge keys that share a jar, so one mod is one warning.
    let mut group: Vec<usize> = (0..jars.len()).collect();
    fn top(g: &mut [usize], mut i: usize) -> usize {
        while g[i] != i {
            g[i] = g[g[i]];
            i = g[i];
        }
        i
    }
    for list in by_key.values().filter(|l| l.len() > 1) {
        for &j in &list[1..] {
            let (a, b) = (top(&mut group, list[0]), top(&mut group, j));
            if a != b {
                group[a.max(b)] = a.min(b);
            }
        }
    }
    let mut members: Vec<Vec<usize>> = Vec::new();
    let mut at: HashMap<usize, usize> = HashMap::new();
    for i in 0..jars.len() {
        let g = top(&mut group, i);
        match at.get(&g) {
            Some(&k) => members[k].push(i),
            None => {
                at.insert(g, members.len());
                members.push(vec![i]);
            }
        }
    }
    let keeps_newest = loader_keeps_newest(&inst.loader, &inst.game_version);
    let mut out: Vec<Duplicate> = Vec::new();
    for mut m in members.into_iter().filter(|m| m.len() > 1) {
        let ids: Vec<Option<&str>> = m.iter().map(|&i| firsts[i].as_deref()).collect();
        let fate = if keeps_newest && same_first_id(&ids) { TwiceFate::NewestLoads } else { TwiceFate::Refuses };
        let version = |i: usize| {
            let v = crate::deps::own_version(&dir.join(&jars[i].0));
            if v.is_empty() { crate::deps::versions_in(&jars[i].0).pop().unwrap_or_default() } else { v }
        };
        let mut loads = String::new();
        if fate == TwiceFate::NewestLoads {
            // The loader keeps the highest version, not the newest file.
            let v: HashMap<usize, String> = m.iter().map(|&i| (i, version(i))).collect();
            m.sort_by(|a, b| crate::scan::compare_versions(&v[b], &v[a]));
            loads = v[&m[0]].clone();
        }
        // Named after the pack's own entry when it has one: a stranger's
        // re-upload of the mod matched an override jar by fingerprint.
        let name = m
            .iter()
            .find_map(|&i| inst.addon_by_file(&jars[i].0).filter(|a| a.from_pack && a.project_id != 0).map(|a| a.name.clone()))
            .unwrap_or_else(|| names[m[0]].clone());
        out.push(Duplicate {
            name,
            files: m.iter().map(|&i| jars[i].0.clone()).collect(),
            fate,
            loads,
            all_from_pack: m.iter().all(|&i| packed[i]),
            pack_files: m.iter().filter(|&&i| packed[i]).map(|&i| jars[i].0.clone()).collect(),
        });
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

/// Mods in twice where only one copy is on: an older version left turned
/// off beside the one that runs (a sync or update added the new one and
/// kept the old). Not a load problem, but the list showed the mod twice.
/// Maps the copy to show (the one that's on, else the newest) to the other
/// copies' file names, for mods (`mods/`) with a known project. Two copies
/// on is [`duplicates`]' job (the game won't start) and isn't listed here.
pub fn off_copies(addons: &[crate::instances::Addon]) -> HashMap<String, Vec<String>> {
    let mut by_project: HashMap<u64, Vec<&crate::instances::Addon>> = HashMap::new();
    for a in addons.iter().filter(|a| a.project_id != 0 && a.folder() == "mods") {
        by_project.entry(a.project_id).or_default().push(a);
    }
    let mut out = HashMap::new();
    for mut list in by_project.into_values().filter(|l| l.len() > 1) {
        if list.iter().filter(|a| a.enabled).count() > 1 {
            continue;
        }
        // The one that's on first, then newest file first. Only CurseForge's
        // file ids grow with time; the others go by date.
        let age = |a: &crate::instances::Addon| (if crate::file_age::Age::of_addon(a).id_orders() { a.file_id } else { 0 }, a.file_date.clone());
        list.sort_by(|a, b| b.enabled.cmp(&a.enabled).then_with(|| age(b).cmp(&age(a))).then(a.file_name.cmp(&b.file_name)));
        out.insert(list[0].file_name.clone(), list[1..].iter().map(|a| a.file_name.clone()).collect());
    }
    out
}

/// Jars in `mods/` that Hopper does not track yet.
pub fn loose_jars(inst: &Instance) -> Vec<String> {
    let Ok(rd) = fs::read_dir(inst.mods_dir()) else {
        return Vec::new();
    };
    let tracked: HashSet<String> = inst
        .addons
        .iter()
        .map(|a| a.file_name.to_lowercase())
        .chain(crate::locked::queued_mods(&inst.root))
        .collect();
    rd.flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| {
            let l = n.to_lowercase();
            (l.ends_with(".jar") || l.ends_with(".jar.disabled"))
                && !tracked.contains(l.trim_end_matches(".disabled"))
        })
        .collect()
}

/// A mods entry that names nothing: no CurseForge or Modrinth project and no
/// source. A panel's on / off switch adds one for a jar it didn't know yet
/// (a synced jar turned off there), so it can store the switch; it mustn't
/// keep the jar from being identified.
pub fn is_bare(a: &Addon) -> bool {
    a.folder() == "mods" && a.project_id == 0 && a.mr_project.is_empty() && a.source.is_none()
}

/// The jars identify looks up: untracked ones ([`loose_jars`]) and those
/// with only a bare entry ([`is_bare`]), as named on disk.
pub fn unnamed_jars(inst: &Instance) -> Vec<String> {
    let mut out = loose_jars(inst);
    let dir = inst.mods_dir();
    for a in inst.addons.iter().filter(|a| is_bare(a)) {
        // The pack's own jar that Hopper already named (after the pack's entry
        // or the jar's title) has nothing left to look up: a lookup would
        // only match the stranger's re-upload again.
        if crate::packjar::is_named(a) {
            continue;
        }
        let on = a.file_name.trim_end_matches(".disabled").to_string();
        let off = format!("{on}.disabled");
        let Some(name) = [on, off].into_iter().find(|n| dir.join(n).is_file()) else { continue };
        if !out.iter().any(|o| o.eq_ignore_ascii_case(&name)) {
            out.push(name);
        }
    }
    out
}

/// Identifies untracked jars by fingerprint (what CurseForge calls a scan)
/// and adds the matches. Returns how many were identified.
pub fn identify_loose(inst: &mut Instance, job: &Job) -> anyhow::Result<usize> {
    identify_dropped(inst, &[], job)
}

/// [`identify_loose`] after Hopper copied the jars `put` into the mods
/// folder: History notes those it names as added. The rest were there.
pub fn identify_dropped(inst: &mut Instance, put: &[String], job: &Job) -> anyhow::Result<usize> {
    let loose = unnamed_jars(inst);
    identify(inst, &loose, put, job)
}

/// Identifies the jars `names` (file names in the mods folder) the same
/// way: after an older copy is put back, its record moves to that jar
/// (the newer one's jar is gone). Returns how many were identified.
pub fn identify_jars(inst: &mut Instance, names: &[String], job: &Job) -> anyhow::Result<usize> {
    identify(inst, names, &[], job)
}

fn identify(inst: &mut Instance, names: &[String], put: &[String], job: &Job) -> anyhow::Result<usize> {
    // Only jars with no record naming them yet (a named one would get a
    // second; a bare one is replaced).
    let untracked = unnamed_jars(inst);
    let loose: Vec<String> = untracked
        .into_iter()
        .filter(|l| names.iter().any(|n| n.eq_ignore_ascii_case(l) || n.eq_ignore_ascii_case(l.trim_end_matches(".disabled"))))
        .collect();
    if loose.is_empty() {
        return Ok(0);
    }
    // CurseForge first, then Modrinth for what it doesn't know. One site
    // failing (a rejected key, a timeout) still lets the other name jars.
    let mut n = 0;
    let cf_failed = if cf::api_key().is_some() {
        match identify_on_curseforge(inst, &loose, put, job) {
            Ok(k) => {
                n += k;
                None
            }
            Err(e) => Some(format!("{e:#}")),
        }
    } else {
        None
    };
    match identify_on_modrinth(inst, &loose, put, job) {
        Ok(k) => n += k,
        Err(e) => match &cf_failed {
            // Neither site answered: say both, nothing was identified.
            Some(c) => anyhow::bail!("CurseForge: {c}. Modrinth: {e:#}"),
            None => job.note(format!("Modrinth lookup failed: {e:#}")),
        },
    }
    if let Some(c) = cf_failed {
        job.note(format!("CurseForge lookup failed, so these were looked up on Modrinth only: {c}"));
    }
    // Jars from the pack's own overrides are the pack's, and a match for one
    // is never a stranger's re-upload of a mod the pack already lists.
    // One neither site knows gets a record too, as an install gives it.
    crate::packjar::settle(inst, true, &crate::modpack::find_real_project);
    // A pack jar nothing knows is named after its own title.
    let dir = inst.mods_dir();
    for a in inst.addons.iter_mut().filter(|a| a.from_pack && a.name.is_empty() && is_bare(a)) {
        let on = dir.join(&a.file_name);
        let path = if on.is_file() { on } else { dir.join(format!("{}.disabled", a.file_name)) };
        let title = crate::deps::own_ids(&path).1;
        if !title.is_empty() {
            a.name = title;
        }
    }
    let missing: Vec<&str> = loose
        .iter()
        .filter(|l| {
            !inst.addons.iter().any(|a| {
                crate::packjar::is_named(a)
                    && a.file_name.eq_ignore_ascii_case(l.trim_end_matches(".disabled"))
            })
        })
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        job.note(format!(
            "Not on CurseForge or Modrinth: {}",
            missing.join(", ")
        ));
    }
    inst.save()?;
    Ok(n)
}

/// Adds an identified jar. An entry of the same project whose jar is gone
/// (swapped for this one outside Hopper) is replaced instead of kept as a
/// second copy.
pub(crate) fn put_identified(inst: &mut Instance, mut a: Addon) {
    // This jar's own bare entry (see [`is_bare`]) gives way: what it held
    // about the jar (when added, locks, where it runs) stays.
    if let Some(i) = inst.addons.iter().position(|o| is_bare(o) && o.file_name.trim_end_matches(".disabled").eq_ignore_ascii_case(&a.file_name)) {
        let o = inst.addons.remove(i);
        a.from_pack |= o.from_pack;
        if !o.date_added.is_empty() {
            a.date_added = o.date_added;
        }
        a.locked |= o.locked;
        a.cf_locked |= o.cf_locked;
        if a.locked_version.is_empty() {
            a.locked_version = o.locked_version;
        }
        if a.env.is_empty() {
            a.env = o.env;
        }
    }
    let dir = inst.mods_dir();
    let gone = |f: &str| !dir.join(f).exists() && !dir.join(format!("{f}.disabled")).exists();
    // The same mod on the other site counts too: a jar identified on
    // Modrinth before and on CurseForge now (or the other way round) is
    // still that mod.
    let same_mod = |o: &Addon| {
        (o.project_id == a.project_id && a.project_id != 0)
            || (!o.mr_project.is_empty() && o.mr_project == a.mr_project)
            || (!o.name.is_empty() && o.name.eq_ignore_ascii_case(&a.name))
    };
    // A second gone entry of the same mod would show as a mod that isn't
    // there: only one is kept, as this jar's.
    let mut olds: Vec<usize> = (0..inst.addons.len())
        .filter(|&i| {
            let o = &inst.addons[i];
            o.folder() == "mods" && same_mod(o) && gone(&o.file_name)
        })
        .collect();
    let keep = olds.first().copied();
    while olds.len() > 1 {
        let i = olds.pop().unwrap_or_default();
        inst.addons.remove(i);
    }
    match keep {
        Some(i) => {
            // The same mod, another file: it keeps what the user and the
            // pack said about it (when added, locks, where it runs).
            let o = &inst.addons[i];
            a.from_pack = o.from_pack;
            a.date_added = o.date_added.clone();
            a.locked = o.locked;
            a.locked_version = o.locked_version.clone();
            a.cf_locked = o.cf_locked;
            if a.env.is_empty() {
                a.env = o.env.clone();
            }
            inst.addons[i] = a;
        }
        None => inst.addons.push(a),
    }
}

/// One version's changelog.
#[derive(Clone, Debug)]
pub struct ChangelogEntry {
    pub file: cf::File,
    pub name: String,
    pub date: String,
    pub release: &'static str,
    pub blocks: Vec<crate::richtext::Block>,
    /// A newer mod file's changelog often repeats every earlier release.
    /// `blocks` then holds only what is newer than the installed file and
    /// this the cut part (markdown) with its number of versions, for a
    /// collapsed "Earlier versions" row. Empty when nothing was cut.
    pub earlier: String,
    pub earlier_count: usize,
    /// The version the instance has now (always last).
    pub installed: bool,
}

/// Most versions to fetch for a compound changelog.
const MAX_CHANGELOGS: usize = 25;

/// Changelogs for every file after the installed one, up to `update`,
/// newest first, then the installed file's own changelog last. Also returns
/// every file that fits the instance, for picking another version.
pub fn changelogs(
    inst: &Instance,
    project_id: u64,
    installed_file: u64,
    update: Option<&cf::File>,
    is_pack: bool,
) -> anyhow::Result<(Vec<ChangelogEntry>, Vec<cf::File>)> {
    let listed = listed_files(inst, project_id, is_pack)?;
    changelogs_in(inst, project_id, installed_file, update, is_pack, listed)
}

/// [`changelogs`] up to the update the project's own offer stands for: the
/// offer may come from a stale check, so a newer file in the fresh list
/// replaces it ([`offer_from_list`]). Also returns the offer used, which
/// every label ("Update to 8.7") must name.
pub fn changelogs_for_offer(
    inst: &Instance,
    project_id: u64,
    installed_file: u64,
    offer: Option<&cf::File>,
    is_pack: bool,
) -> anyhow::Result<(Vec<ChangelogEntry>, Vec<cf::File>, Option<cf::File>)> {
    let listed = listed_files(inst, project_id, is_pack)?;
    let offer = offer_from_list(inst, project_id, installed_file, offer, is_pack, &listed);
    let (entries, listed) = changelogs_in(inst, project_id, installed_file, offer.as_ref(), is_pack, listed)?;
    Ok((entries, listed, offer))
}

/// Every file of the project that fits the instance.
fn listed_files(inst: &Instance, project_id: u64, is_pack: bool) -> anyhow::Result<Vec<cf::File>> {
    let class = inst
        .addons
        .iter()
        .find(|a| a.project_id == project_id)
        .map(|a| a.class_id);
    let loader = if !is_pack && class.unwrap_or(cf::CLASS_MODS) == cf::CLASS_MODS {
        loader_of(inst)
    } else {
        Loader::Any
    };
    // Every caller opens this for the player (Versions, a changelog), so a
    // GitHub mod's list is asked for again, not taken from a recent answer.
    crate::source::files_checked(project_id, &inst.game_version, loader, crate::sources::Check::Manual)
}

/// The update to offer for a pack or mod, given the project's fresh file
/// list `listed` and the offer kept from an earlier check. CurseForge
/// answers update checks from a cached copy of the project that can lag a
/// fresh file by weeks (8.6 offered while 8.7 is out), so the newest listed
/// file that is newer than the installed one and within the release channel
/// replaces a kept offer that is older. A file outside the list keeps its
/// offer. Locked mods and files only an id can't order (GitHub, links) keep
/// whatever offer they had: their source picks.
pub fn offer_from_list(
    inst: &Instance,
    project_id: u64,
    installed_file: u64,
    offer: Option<&cf::File>,
    is_pack: bool,
    listed: &[cf::File],
) -> Option<cf::File> {
    let kept = offer.cloned();
    let channel = inst.settings.release_channel.max(1);
    let (have, max) = if is_pack {
        (crate::file_age::Age::installed(inst, project_id, installed_file, listed), channel)
    } else {
        let Some(a) = inst.addons.iter().find(|a| a.project_id == project_id && !a.locked) else {
            return kept;
        };
        let have = crate::file_age::Age::of_addon(a);
        if !have.id_orders() {
            return kept;
        }
        (have, update_max(channel, a.release_type, listed.iter().any(|f| f.release_type <= channel)))
    };
    newest_offer(listed, &have, max, &inst.game_version, kept)
}

/// The newest of `listed` that is newer than the installed file `have`,
/// within the release channel `max`, when it beats the `kept` offer (which
/// stays if nothing in the list does).
pub fn newest_offer(listed: &[cf::File], have: &crate::file_age::Age, max: u32, game_version: &str, kept: Option<cf::File>) -> Option<cf::File> {
    // A jar tagged for 1.x and 26.x may be built for 26.x only; the update
    // check reads it before offering, so it isn't picked here.
    let best = crate::file_age::newest(
        listed
            .iter()
            .filter(|f| f.is_server_pack != Some(true) && !f.mixed_era(game_version))
            .filter(|f| f.release_type <= max && f.age().newer_than(have)),
    );
    match (best, &kept) {
        (Some(b), Some(k)) if !b.newer_than(k) => kept,
        (Some(b), _) => Some(b.clone()),
        (None, _) => kept,
    }
}

fn changelogs_in(
    inst: &Instance,
    project_id: u64,
    installed_file: u64,
    update: Option<&cf::File>,
    is_pack: bool,
    listed: Vec<cf::File>,
) -> anyhow::Result<(Vec<ChangelogEntry>, Vec<cf::File>)> {
    // File ids only order CurseForge files; see `file_age`.
    let have = crate::file_age::Age::installed(inst, project_id, installed_file, &listed);
    let mut between: Vec<cf::File> = match update {
        Some(u) => {
            let to = u.age();
            listed
                .iter()
                .filter(|f| {
                    let a = f.age();
                    a.newer_than(&have) && !a.newer_than(&to)
                })
                .cloned()
                .collect()
        }
        None => Vec::new(),
    };
    if let Some(u) = update
        && !between.iter().any(|f| f.id == u.id)
    {
        between.push(u.clone());
    }
    between.sort_by(|a, b| b.file_date.cmp(&a.file_date));
    between.truncate(MAX_CHANGELOGS);
    let current = match listed.iter().find(|f| f.id == installed_file) {
        Some(f) => Some(f.clone()),
        None => crate::source::file(project_id, installed_file).ok(),
    };
    let n_new = between.len();
    between.extend(current);

    let fetched: Vec<anyhow::Result<Vec<crate::richtext::Block>>> = std::thread::scope(|s| {
        let handles: Vec<_> = between
            .iter()
            .map(|f| s.spawn(move || crate::source::changelog(f)))
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("changelog thread panicked")))
            })
            .collect()
    });
    // What the installed file's own changelog says, to cut the repeats.
    let installed_md = match (fetched.get(n_new), is_pack) {
        (Some(Ok(b)), false) => Some(crate::richtext::to_markdown(b)),
        _ => None,
    };
    let installed_versions = between
        .get(n_new)
        .map(|f| crate::changelog_trim::installed_versions([f.display_name.as_str(), f.file_name.as_str()]))
        .unwrap_or_default();
    let mut entries: Vec<ChangelogEntry> = between
        .iter()
        .zip(fetched)
        .enumerate()
        .map(|(i, (f, blocks))| {
            let mut blocks = blocks.unwrap_or_default();
            let (mut earlier, mut earlier_count) = (String::new(), 0);
            if !is_pack && !blocks.is_empty() {
                let md = crate::richtext::to_markdown(&blocks);
                // Its own version's notes only; a newer file also drops what
                // the installed one had.
                let own = crate::changelog_trim::installed_versions([f.display_name.as_str(), f.file_name.as_str()]);
                let against = (i < n_new && !installed_versions.is_empty()).then_some((installed_versions.as_slice(), installed_md.as_deref()));
                let t = crate::changelog_trim::trim_card(&md, &own, against);
                if !t.earlier.is_empty() {
                    blocks = crate::richtext::parse_markdown(&t.newer);
                    (earlier, earlier_count) = (t.earlier, t.earlier_count);
                }
            }
            if blocks.is_empty() {
                blocks = crate::richtext::parse(&format!("<p><i>{}</i></p>", crate::changelog_trim::NO_CHANGELOG));
            }
            ChangelogEntry {
                file: f.clone(),
                name: f.display_name.clone(),
                date: f.file_date.clone(),
                release: f.release_name(),
                blocks,
                earlier,
                earlier_count,
                installed: i >= n_new,
            }
        })
        .collect();
    // A release repeated inside a newer one has its own card further down.
    let mut below: Vec<String> = Vec::new();
    for e in entries.iter_mut().rev() {
        let cut = crate::changelog_trim::Trimmed { newer: String::new(), earlier: std::mem::take(&mut e.earlier), earlier_count: e.earlier_count };
        let cut = crate::changelog_trim::drop_shown(cut, &below);
        (e.earlier, e.earlier_count) = (cut.earlier, cut.earlier_count);
        below.push(crate::changelog_trim::visible_text(&crate::richtext::to_markdown(&e.blocks)));
    }
    Ok((entries, listed))
}

/// CurseForge's entries for the jars `names` (in the mods folder), by
/// fingerprint: (jar name as on disk, entry). Jars it doesn't know are left
/// out.
fn curseforge_matches(inst: &Instance, names: &[String], job: &Job) -> anyhow::Result<Vec<(String, Addon)>> {
    let mut by_fp = HashMap::new();
    for (i, name) in names.iter().enumerate() {
        job.progress(i, names.len());
        job.detail(format!("Fingerprinting {name}"));
        let bytes = fs::read(inst.mods_dir().join(name))?;
        by_fp.insert(cf::fingerprint(&bytes), name.clone());
    }
    let matches = cf::match_fingerprints(&by_fp.keys().copied().collect::<Vec<_>>())?;
    if matches.is_empty() {
        return Ok(Vec::new());
    }
    let mods = cf::get_mods(&matches.iter().map(|m| m.id).collect::<Vec<_>>())?;
    let mut out = Vec::new();
    for mt in matches {
        let Some(name) = by_fp.get(&(mt.file.file_fingerprint as u32)) else {
            continue;
        };
        let Some(m) = mods.iter().find(|m| m.id == mt.id) else {
            continue;
        };
        let mut a = addon_from(m, &mt.file, false);
        a.enabled = !name.ends_with(".disabled");
        a.file_name = name.trim_end_matches(".disabled").to_string();
        out.push((name.clone(), a));
    }
    Ok(out)
}

/// Identifies untracked jars on CurseForge by fingerprint.
fn identify_on_curseforge(inst: &mut Instance, names: &[String], put: &[String], job: &Job) -> anyhow::Result<usize> {
    let found = curseforge_matches(inst, names, job)?;
    let n = found.len();
    for (name, mut a) in found {
        a.found = !put.iter().any(|p| p.eq_ignore_ascii_case(&name));
        put_identified(inst, a);
    }
    Ok(n)
}

/// Whether the instance's (or server's) pack comes from CurseForge.
pub fn is_curseforge_pack(inst: &Instance) -> bool {
    inst.pack
        .as_ref()
        .is_some_and(|p| p.project_id != 0 && p.mr_project.is_empty() && !crate::modrinth::is_mr(p.project_id))
}

/// On a CurseForge pack, moves mods that were identified on Modrinth to
/// their CurseForge entry when CurseForge knows the jar, so updates come
/// from where the pack gets them. What the user said about each mod (when
/// added, locks, on or off, where it runs, whether it's the pack's) stays.
/// Jars CurseForge doesn't know keep their Modrinth entry. Returns how many
/// moved. Does nothing without a CurseForge key or on other packs.
pub fn prefer_curseforge(inst: &mut Instance, job: &Job) -> anyhow::Result<usize> {
    if !is_curseforge_pack(inst) || cf::api_key().is_none() {
        return Ok(0);
    }
    let dir = inst.mods_dir();
    let names: Vec<String> = inst
        .addons
        .iter()
        .filter(|a| a.folder() == "mods" && crate::modrinth::is_mr(a.project_id))
        .filter_map(|a| {
            let on = a.file_name.clone();
            let off = format!("{on}.disabled");
            if dir.join(&on).is_file() {
                Some(on)
            } else if dir.join(&off).is_file() {
                Some(off)
            } else {
                None
            }
        })
        .collect();
    if names.is_empty() {
        return Ok(0);
    }
    job.detail(format!("Checking {} Modrinth mods on CurseForge", names.len()));
    let found = curseforge_matches(inst, &names, job)?;
    let mut n = 0;
    for (_, mut a) in found {
        let Some(o) = inst
            .addons
            .iter_mut()
            .find(|o| o.folder() == "mods" && o.file_name.eq_ignore_ascii_case(&a.file_name))
        else {
            continue;
        };
        a.enabled = o.enabled;
        a.from_pack = o.from_pack;
        a.date_added = o.date_added.clone();
        a.locked = o.locked;
        a.locked_version = o.locked_version.clone();
        a.cf_locked = o.cf_locked;
        if a.env.is_empty() {
            a.env = o.env.clone();
        }
        *o = a;
        n += 1;
    }
    if n > 0 {
        // CurseForge can match a pack's own jar to a stranger's re-upload.
        crate::packjar::settle(inst, false, &crate::modpack::find_real_project);
        inst.save()?;
    }
    Ok(n)
}

/// Identifies still-untracked jars on Modrinth by sha1.
fn identify_on_modrinth(inst: &mut Instance, names: &[String], put: &[String], job: &Job) -> anyhow::Result<usize> {
    use crate::modrinth;
    let left: Vec<&String> = names
        .iter()
        .filter(|n| {
            !inst.addons.iter().any(|a| {
                !is_bare(a) && a.file_name.eq_ignore_ascii_case(n.trim_end_matches(".disabled"))
            })
        })
        .collect();
    if left.is_empty() {
        return Ok(0);
    }
    job.detail(format!("Looking up {} jars on Modrinth", left.len()));
    let mut by_hash = HashMap::new();
    for name in &left {
        by_hash.insert(
            modrinth::sha1(&fs::read(inst.mods_dir().join(name))?),
            (*name).clone(),
        );
    }
    let hashes: Vec<String> = by_hash.keys().cloned().collect();
    let versions = modrinth::versions_by_sha1(&hashes)?;
    let project_ids: Vec<String> = versions.values().map(|v| v.project_id.clone()).collect();
    let projects = modrinth::projects(&project_ids)?;
    let teams: Vec<String> = projects.iter().map(|p| p.team.clone()).collect();
    let owners = modrinth::team_owners(&teams).unwrap_or_default();
    let mut n = 0;
    for (hash, v) in &versions {
        let (Some(name), Some(p)) = (
            by_hash.get(hash),
            projects.iter().find(|p| p.id == v.project_id),
        ) else {
            continue;
        };
        let m = modrinth::project_to_mod(p, owners.get(&p.team).map_or("", String::as_str));
        let mut f = modrinth::version_to_file(v);
        // The jar on disk is the one that matched, whatever its name.
        if let Some(mr) = f.modrinth.as_mut() {
            mr.sha1 = hash.clone();
        }
        let mut a = addon_from(&m, &f, false);
        a.env = modrinth::env(&p.client_side, &p.server_side).to_string();
        a.enabled = !name.ends_with(".disabled");
        a.file_name = name.trim_end_matches(".disabled").to_string();
        a.found = !put.iter().any(|p| p.eq_ignore_ascii_case(name));
        put_identified(inst, a);
        n += 1;
    }
    Ok(n)
}

/// Replaces an installed project with the same mod from the other site
/// (CurseForge ↔ Modrinth), found by slug or name. Returns the new name.
pub fn switch_source(inst: &mut Instance, file_name: &str, job: &Job) -> anyhow::Result<String> {
    let old = inst
        .addon_by_file(file_name)
        .context("no such mod")?
        .clone();
    let to_modrinth = old.mr_project.is_empty();
    let site = if to_modrinth {
        "Modrinth"
    } else {
        "CurseForge"
    };
    let norm = |s: &str| {
        s.chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
            .to_lowercase()
    };
    let old_slug = old
        .page
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_lowercase();

    job.detail(format!("Looking for {} on {site}", old.name));
    let class = if old.class_id == 0 {
        cf::CLASS_MODS
    } else {
        old.class_id
    };
    let search = cf::Search {
        class_id: class,
        text: old.name.clone(),
        game_version: inst.game_version.clone(),
        loader: if class == cf::CLASS_MODS {
            loader_of(inst)
        } else {
            Loader::Any
        },
        ..Default::default()
    };
    let (hits, _) = crate::source::search(&search, to_modrinth)?;
    let m = hits
        .iter()
        .find(|m| !old_slug.is_empty() && m.slug.eq_ignore_ascii_case(&old_slug))
        .or_else(|| hits.iter().find(|m| norm(&m.name) == norm(&old.name)))
        .cloned()
        .with_context(|| {
            format!(
                "{} is not on {site} for {} {}",
                old.name, inst.game_version, inst.loader
            )
        })?;
    let f = best_file(m.id, m.class_id, inst)?.with_context(|| {
        format!(
            "{} on {site} has no file for {} {}",
            m.name, inst.game_version, inst.loader
        )
    })?;

    install(inst, &m, &f, job)?;
    // The old entry goes; its file too, unless the new one has the same name.
    if let Some(i) = inst
        .addons
        .iter()
        .position(|a| a.project_id == old.project_id)
    {
        let gone = inst.addons.remove(i);
        if !gone.file_name.eq_ignore_ascii_case(&f.file_name) {
            move_out(&inst.root, &inst.addon_path(&gone), false)?;
        }
    }
    if let Some(new) = inst.addons.iter_mut().find(|a| a.project_id == m.id) {
        new.from_pack = old.from_pack;
        new.locked = old.locked;
        new.cf_locked = old.cf_locked;
    }
    inst.save()?;
    Ok(format!(
        "{} now comes from {site} ({})",
        m.name, f.file_name
    ))
}

/// Saves which mods are disabled now as profile `name` (replacing one of
/// the same name).
pub fn save_profile(inst: &mut Instance, name: &str) -> anyhow::Result<()> {
    let disabled: Vec<String> = inst
        .addons
        .iter()
        .filter(|a| !a.enabled)
        .map(|a| a.file_name.clone())
        .collect();
    inst.mod_profiles.retain(|p| p.name != name);
    inst.mod_profiles.push(crate::instances::ModProfile {
        name: name.to_string(),
        disabled,
    });
    inst.save()
}

/// Enables and disables mods to match a profile. Returns how many changed.
pub fn apply_profile(inst: &mut Instance, name: &str) -> anyhow::Result<usize> {
    let p = inst
        .mod_profiles
        .iter()
        .find(|p| p.name == name)
        .context("no such profile")?
        .clone();
    let off: HashSet<String> = p.disabled.iter().map(|f| f.to_lowercase()).collect();
    let mut changed = 0;
    for i in 0..inst.addons.len() {
        let want = !off.contains(&inst.addons[i].file_name.to_lowercase());
        if inst.addons[i].enabled != want {
            set_enabled(inst, i, want)?;
            changed += 1;
        }
    }
    inst.save()?;
    Ok(changed)
}

/// Forgets profile `name`; false when there was none by that name.
pub fn delete_profile(inst: &mut Instance, name: &str) -> anyhow::Result<bool> {
    let before = inst.mod_profiles.len();
    inst.mod_profiles.retain(|p| p.name != name);
    if inst.mod_profiles.len() == before {
        return Ok(false);
    }
    inst.save()?;
    Ok(true)
}

/// What switching to `p` would do now: the addons it turns on, then the
/// ones it turns off.
pub fn profile_changes<'a>(
    inst: &'a Instance,
    p: &crate::instances::ModProfile,
) -> (Vec<&'a crate::instances::Addon>, Vec<&'a crate::instances::Addon>) {
    let off: HashSet<String> = p.disabled.iter().map(|f| f.to_lowercase()).collect();
    let (mut on, mut offs) = (Vec::new(), Vec::new());
    for a in &inst.addons {
        let want = !off.contains(&a.file_name.to_lowercase());
        if a.enabled != want {
            if want { on.push(a) } else { offs.push(a) }
        }
    }
    (on, offs)
}

#[cfg(test)]
mod version_change_tests {
    use super::version_change;

    fn vc(a: &str, b: &str) -> (String, String) {
        version_change(a, b)
    }

    #[test]
    fn picks_out_the_versions() {
        let s = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(vc("create-1.21.1-6.0.4.jar", "create-1.21.1-6.0.6.jar"), s("6.0.4", "6.0.6"));
        assert_eq!(
            vc("jei-1.21.1-neoforge-19.21.0.247.jar", "jei-1.21.1-neoforge-19.21.2.250.jar"),
            s("19.21.0.247", "19.21.2.250")
        );
        assert_eq!(
            vc("sodium-fabric-0.5.8+mc1.20.1.jar", "sodium-fabric-0.5.11+mc1.20.1.jar"),
            s("0.5.8", "0.5.11")
        );
        assert_eq!(vc("a.jar", "b.jar"), s("a", "b"));
        assert_eq!(vc("same.jar", "same.jar"), s("same", "same"));
    }
}

#[cfg(test)]
mod profile_tests {
    use super::*;

    #[test]
    fn profiles_round_trip() {
        let root = std::env::temp_dir().join(format!("hopper-modprof-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mut inst = crate::modpack::create(&root, "P", "1.21.1", "").unwrap();
        for n in ["a.jar", "b.jar"] {
            fs::write(inst.mods_dir().join(n), n).unwrap();
            inst.addons.push(crate::instances::Addon {
                project_id: 1,
                file_name: n.into(),
                enabled: true,
                ..Default::default()
            });
        }
        save_profile(&mut inst, "all on").unwrap();
        set_enabled(&mut inst, 1, false).unwrap();
        save_profile(&mut inst, "no b").unwrap();
        assert_eq!(apply_profile(&mut inst, "all on").unwrap(), 1);
        assert!(inst.mods_dir().join("b.jar").exists());
        let all_on = inst.mod_profiles.iter().find(|p| p.name == "all on").unwrap().clone();
        let (on, off) = profile_changes(&inst, &all_on);
        assert_eq!((on.len(), off.len()), (0, 0));
        let no_b = inst.mod_profiles.iter().find(|p| p.name == "no b").unwrap().clone();
        let (on, off) = profile_changes(&inst, &no_b);
        assert_eq!((on.len(), off.len()), (0, 1));
        assert_eq!(apply_profile(&mut inst, "no b").unwrap(), 1);
        assert!(inst.mods_dir().join("b.jar.disabled").exists());
        assert!(delete_profile(&mut inst, "no b").unwrap());
        assert!(!delete_profile(&mut inst, "no b").unwrap());
        assert_eq!(inst.mod_profiles.len(), 1);
        let _ = fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod mod_id_lookup {
    /// `cargo test --lib real_mod_id_lookup -- --ignored --nocapture` (network)
    #[test]
    #[ignore]
    fn real_mod_id_lookup() {
        let inst = crate::instances::Instance {
            game_version: "1.21.1".into(),
            loader: "neoforge-21.1.256".into(),
            ..Default::default()
        };
        for id in ["geckolib", "architectury", "kotlinforforge", "cloth_config", "curios", "notarealmod_xyz"] {
            let m = super::project_for_mod_id(&inst, id).unwrap();
            println!("{id} -> {:?}", m.map(|m| (m.name, m.slug, m.id)));
        }
    }

    /// A project whose page title and slug carry a subtitle ("Arcane
    /// Framework - Library for the Almanac Mods"). `cargo test --lib real_arcane_framework -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_arcane_framework() {
        let inst = crate::instances::Instance {
            game_version: "1.21.1".into(),
            loader: "neoforge-21.1.256".into(),
            ..Default::default()
        };
        let search = crate::cf::Search {
            class_id: crate::cf::CLASS_MODS,
            text: "arcane framework".into(),
            game_version: inst.game_version.clone(),
            loader: super::loader_of(&inst),
            ..Default::default()
        };
        for modrinth in [true, false] {
            match crate::source::search(&search, modrinth) {
                Ok((hits, p)) => {
                    println!("search modrinth={modrinth}: {} hits of {}", hits.len(), p.total_count);
                    for (i, m) in hits.iter().enumerate() {
                        let flag = if m.slug.contains("arcane-framework") { " <==" } else { "" };
                        println!("  {i:2} {} | {}{flag}", m.slug, m.name);
                    }
                }
                Err(e) => println!("search modrinth={modrinth}: {e:#}"),
            }
        }
        println!("by_slug: {:?}", crate::cf::by_slug(Some(crate::cf::CLASS_MODS), "arcane-framework").map(|m| m.map(|m| (m.name, m.id))));
        let m = super::project_for_mod_id(&inst, "arcane_framework").unwrap();
        println!("project_for_mod_id -> {:?}", m.as_ref().map(|m| (&m.name, &m.slug, m.id)));
        assert!(m.is_some_and(|m| m.slug == "arcane-framework-library-for-the-almanac-mods"));
    }

    /// Library ids that glue "core"/"lib" onto the name, which the slug
    /// splits off. `cargo test --lib glued_suffix_ids_resolve -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn glued_suffix_ids_resolve() {
        let inst = crate::instances::Instance {
            game_version: "1.21.1".into(),
            loader: "neoforge-21.1.256".into(),
            ..Default::default()
        };
        for (id, name) in [("cyclopscore", "cyclops core"), ("codechickenlib", "codechicken")] {
            let m = super::project_for_mod_id(&inst, id).unwrap().unwrap_or_else(|| panic!("{id} not found"));
            println!("{id} -> {} ({}, {})", m.name, m.slug, m.id);
            assert!(m.name.to_lowercase().contains(name), "{id} matched {}", m.name);
            let f = super::best_file(m.id, m.class_id, &inst).unwrap();
            let f = f.unwrap_or_else(|| panic!("{id}: no NeoForge 1.21.1 file"));
            println!("  file {}", f.file_name);
        }
    }

    #[test]
    fn splits_glued_suffixes() {
        use super::split_id_suffix as s;
        assert_eq!(s("cyclopscore"), Some(("cyclops", "core")));
        assert_eq!(s("codechickenlib"), Some(("codechicken", "lib")));
        assert_eq!(s("puzzleslib"), Some(("puzzles", "lib")));
        assert_eq!(s("ftblibrary"), Some(("ftb", "library")));
        assert_eq!(s("cloth_config"), Some(("cloth", "config")));
        // Too short to be a name on its own, or no known ending.
        assert_eq!(s("core"), None);
        assert_eq!(s("xlib"), None);
        assert_eq!(s("geckolib"), Some(("gecko", "lib")));
        assert_eq!(s("balm"), None);
    }

    #[test]
    fn slug_tries_include_split_form() {
        let t = super::slug_tries("cyclopscore");
        assert_eq!(t[0], "cyclopscore");
        assert!(t.contains(&"cyclops-core".to_string()));
        let t = super::slug_tries("codechickenlib");
        assert!(t.contains(&"codechicken-lib".to_string()));
        // The id itself stays first, and nothing repeats.
        let t = super::slug_tries("balm");
        assert_eq!(t, ["balm", "balm-api", "balm-lib"]);
        let t = super::slug_tries("cloth_config");
        assert_eq!(t[..2], ["cloth_config", "cloth-config"]);
        assert_eq!(t.iter().filter(|s| *s == "cloth-config").count(), 1);
    }

    #[test]
    fn prefixed_pages_match_a_mod_id() {
        use super::is_prefixed_mod_id as p;
        assert!(p("foundation", "lets-do-foundation", "[Let's Do] Foundation"));
        assert!(!p("foundation", "foundation", "Foundation"));
        // Too short an id to trust.
        assert!(!p("core", "some-core", "Some Core"));
    }

    #[test]
    fn names_lose_their_subtitle() {
        use super::name_head as h;
        assert_eq!(h("Arcane Framework - Library for the Almanac Mods"), "Arcane Framework");
        assert_eq!(h("Balm: Library"), "Balm");
        assert_eq!(h("Balm (Forge)"), "Balm");
        assert_eq!(h("Cyclops Core Addon"), "Cyclops Core Addon");
        // A hyphen inside a word is not a subtitle.
        assert_eq!(h("Cloth-Config API"), "Cloth-Config API");
    }

    #[test]
    fn search_text_is_the_id_words() {
        use super::search_text_for_mod_id as t;
        assert_eq!(t("arcane_framework"), "arcane framework");
        assert_eq!(t("Cloth-Config"), "cloth config");
        assert_eq!(t("geckolib"), "geckolib");
        assert_eq!(t("a__b"), "a b");
    }

    #[test]
    fn hits_match_by_slug_name_or_versioned_slug() {
        use super::hit_is_mod_id as hit;
        assert!(hit("cyclopscore", "cyclops-core", "Cyclops Core"));
        assert!(hit("codechickenlib", "codechicken-lib-1-8", "CodeChicken Lib"));
        assert!(hit("codechickenlib", "codechicken-lib-1-8", "Something Else"));
        assert!(hit("balm", "balm", "Balm"));
        // A long page title and slug: the name's subtitle is dropped.
        assert!(hit(
            "arcaneframework",
            "arcane-framework-library-for-the-almanac-mods",
            "Arcane Framework - Library for the Almanac Mods"
        ));
        assert!(hit("arcaneframework", "arcane-framework", "Something Else"));
        assert!(hit("balm", "balm-forge", "Balm: Library"));
        assert!(hit("balm", "other", "Balm (Forge)"));
        // Lookalikes don't count.
        assert!(!hit("arcaneframework", "arcane-framework-addon", "Arcane Framework Addon"));
        assert!(!hit("arcane", "arcane-framework-library", "Arcane Framework - Library"));
        assert!(!hit("framework", "arcane-framework", "Arcane Framework - Library"));
        assert!(!hit("codechickenlib", "codechickenlib-unofficial", "CodeChickenLib Unofficial 1.7.10"));
        assert!(!hit("cyclopscore", "cyclops-core-addon", "Cyclops Core Addon"));
        assert!(!hit("balm", "balmy", "Balmy"));
    }
}

#[cfg(test)]
mod locked_tests {
    #[test]
    fn explains_sharing_violations_only() {
        let locked = anyhow::Error::from(std::io::Error::from_raw_os_error(32)).context("renaming x.jar");
        assert!(format!("{:#}", super::explain_locked(locked)).starts_with("the game has this file open"));
        let other = anyhow::Error::from(std::io::Error::from_raw_os_error(5));
        assert!(!format!("{:#}", super::explain_locked(other)).contains("the game"));
    }
}

#[cfg(test)]
mod batch_tests {
    use crate::instances::{Addon, Instance};
    use std::fs;

    fn pack(tag: &str, n: usize) -> Instance {
        let dir = std::env::temp_dir().join(format!("hopper-batch-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("mods")).unwrap();
        let addons = (0..n)
            .map(|i| {
                fs::write(dir.join("mods").join(format!("m{i}.jar")), b"x").unwrap();
                Addon { project_id: 100 + i as u64, file_id: 1, file_name: format!("m{i}.jar"), name: format!("M{i}"), enabled: true, class_id: crate::cf::CLASS_MODS, ..Default::default() }
            })
            .collect();
        let inst = Instance { name: "t".into(), root: dir, game_version: "1.21.1".into(), addons, ..Default::default() };
        inst.save().unwrap();
        inst
    }

    #[test]
    fn a_batch_leaves_out_only_the_update_that_cannot_load() {
        use std::io::Write;
        let mut inst = pack("preflight", 2);
        let stage = tempfile::tempdir_in(&inst.root).unwrap();
        let updates = [100, 101].map(|id| super::Update {
            project_id: id,
            name: format!("M{id}"),
            from: format!("m{}.jar", id - 100),
            file: crate::cf::File { file_name: format!("new{id}.jar"), mod_id: id, id: 2, ..Default::default() },
        });
        for u in &updates {
            let mut z = zip::ZipWriter::new(fs::File::create(stage.path().join(&u.file.file_name)).unwrap());
            z.start_file::<_, ()>("fabric.mod.json", Default::default()).unwrap();
            let deps = if u.project_id == 101 { r#"{"absent_api":"*"}"# } else { "{}" };
            write!(z, r#"{{"schemaVersion":1,"id":"mod{}","version":"2","depends":{deps}}}"#, u.project_id).unwrap();
            z.finish().unwrap();
        }
        let jobs = crate::jobs::Jobs::default();
        for cancelled in [true, false] {
            let job = jobs.start("test");
            if cancelled {
                job.cancel();
            }
            let fetched = updates.iter().zip(&inst.addons).map(|(u, a)| {
                (super::addon_as_mod(a), u.clone(), false, Ok(super::Fetched::File(stage.path().join(&u.file.file_name))))
            }).collect::<Vec<_>>();
            let r = super::place_fetched(&mut inst, fetched, &job, &|_, _| {});
            assert_eq!(r.is_err(), cancelled);
            let mods = inst.mods_dir();
            assert_eq!(mods.join("m0.jar").exists(), cancelled);
            assert_eq!(mods.join("new100.jar").exists(), !cancelled);
            assert!(mods.join("m1.jar").exists(), "the mod missing its library keeps its old jar");
            assert!(!mods.join("new101.jar").exists());
        }
        drop(stage);
        fs::remove_dir_all(inst.root).unwrap();
    }

    /// Three mods updated in one batch, the first two to a file named quite
    /// differently ("m0-3.0.0-beta.5.jar" to "m0-3.0.0.jar"): History says
    /// "Updated" for each, and nothing is left of the update once undone. Each
    /// jar set aside had the instance read again, which dropped the mod
    /// swapped just before (its old jar gone, its new one not saved yet).
    #[test]
    fn a_batch_with_very_different_file_names_is_all_updates_in_history() {
        use crate::backups::Change;
        crate::actor::record_in_tests();
        let mut inst = pack("renamed", 3);
        for (i, a) in inst.addons.iter_mut().enumerate() {
            let name = format!("m{i}-3.0.0-beta.5.jar");
            fs::rename(inst.root.join("mods").join(&a.file_name), inst.root.join("mods").join(&name)).unwrap();
            a.file_name = name;
            a.file_date = "2026-01-01T00:00:00Z".into();
        }
        inst.save().unwrap();
        let was = inst.addons.clone();
        let stage = tempfile::tempdir_in(&inst.root).unwrap();
        let fetched = was
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let file = crate::cf::File { file_name: format!("m{i}-3.0.0.jar"), mod_id: a.project_id, id: 2, file_date: "2026-02-01T00:00:00Z".into(), ..Default::default() };
                let at = stage.path().join(&file.file_name);
                fs::write(&at, b"new").unwrap();
                let u = super::Update { project_id: a.project_id, name: a.name.clone(), from: a.file_name.clone(), file };
                (super::addon_as_mod(a), u, false, Ok(super::Fetched::File(at)))
            })
            .collect();
        let jobs = crate::jobs::Jobs::default();
        {
            let _one = crate::actor::batch(&inst.root, crate::actor::Who::you());
            super::place_fetched(&mut inst, fetched, &jobs.start("t"), &|_, _| {}).unwrap();
        }
        let rows = || crate::backups::history(&inst.root).into_iter().flat_map(|s| s.files).collect::<Vec<_>>();
        let updates = rows();
        assert_eq!(updates.iter().map(|f| f.change).collect::<Vec<_>>(), [Change::Updated; 3]);
        let mut now = crate::instances::load(&inst.root).unwrap();
        for f in &updates {
            crate::undo::undo(&mut now, f).unwrap();
        }
        let left = rows();
        assert!(left.iter().all(|f| f.change == Change::RolledBack), "{:?}", left.iter().map(|f| (f.change, f.name.clone())).collect::<Vec<_>>());
        drop(stage);
        let _ = fs::remove_dir_all(&inst.root);
    }

    #[test]
    fn many_switches_are_one_save_with_every_file_renamed() {
        let mut inst = pack("switch", 4);
        let files = ["m1.jar", "m3.jar", "missing.jar"].map(String::from);
        super::set_enabled_many_later(&mut inst, &files, false).unwrap();
        let mods = inst.root.join("mods");
        assert!(mods.join("m1.jar.disabled").exists() && mods.join("m3.jar.disabled").exists());
        assert!(mods.join("m0.jar").exists() && mods.join("m2.jar").exists());
        let saved = crate::instances::load(&inst.root).unwrap();
        let off: Vec<&str> = saved.addons.iter().filter(|a| !a.enabled).map(|a| a.file_name.as_str()).collect();
        assert_eq!(off, ["m1.jar", "m3.jar"]);
        // Back on: the same files, the same way.
        super::set_enabled_many_later(&mut inst, &files, true).unwrap();
        assert!(mods.join("m1.jar").exists() && !mods.join("m1.jar.disabled").exists());
        assert!(crate::instances::load(&inst.root).unwrap().addons.iter().all(|a| a.enabled));
        let _ = fs::remove_dir_all(&inst.root);
    }

    #[test]
    fn many_removals_keep_the_rest_and_save_once() {
        let mut inst = pack("remove", 3);
        fs::write(inst.root.join("mods").join("loose.jar"), b"x").unwrap();
        let files = ["m0.jar", "loose.jar", "m2.jar"].map(String::from);
        let mut kept = Vec::new();
        super::remove_many(&mut inst, &files, &mut kept).unwrap();
        let mods = inst.root.join("mods");
        assert!(!mods.join("m0.jar").exists() && !mods.join("loose.jar").exists() && !mods.join("m2.jar").exists());
        // Where each went, as History's search would find it.
        assert_eq!(kept.len(), 3);
        for (original, copy) in &kept {
            assert_eq!(crate::backups::find(&inst.root, original, 0).as_ref(), Some(copy));
        }
        assert!(mods.join("m1.jar").exists());
        let names: Vec<String> = crate::instances::load(&inst.root).unwrap().addons.into_iter().map(|a| a.file_name).collect();
        assert_eq!(names, ["m1.jar"]);
        let _ = fs::remove_dir_all(&inst.root);
    }

    /// Files moved on a thread, entries dropped from the file read again:
    /// a switch saved while they moved isn't undone by the removal's save.
    #[test]
    fn moved_files_drop_their_entries_from_the_file_as_it_is_now() {
        let inst = pack("move-then-drop", 3);
        let files = ["m0.jar".to_string()];
        let mut kept = Vec::new();
        let (gone, r) = super::move_many_out(&inst, &files, &mut kept);
        r.unwrap();
        assert_eq!(gone, files);
        assert_eq!(kept.len(), 1);
        // Meanwhile the player turned m2 off (saved from the window's copy).
        let mut window = inst.clone();
        super::set_enabled_many_later(&mut window, &["m2.jar".to_string()], false).unwrap();
        // As saved: `load` would already have dropped m0, quietly.
        let mut now = crate::instances::read_saved(&inst.root).unwrap();
        assert!(super::drop_entries(&mut now, &gone));
        now.save().unwrap();
        let saved = crate::instances::load(&inst.root).unwrap();
        let names: Vec<(&str, bool)> = saved.addons.iter().map(|a| (a.file_name.as_str(), a.enabled)).collect();
        assert_eq!(names, [("m1.jar", true), ("m2.jar", false)]);
        assert!(!inst.root.join("mods").join("m0.jar").exists());
        // Nothing left to drop the second time.
        assert!(!super::drop_entries(&mut now, &gone));
        let _ = fs::remove_dir_all(&inst.root);
    }

    /// Every History note of `root`'s folders, merged: (origins, ids, who).
    fn notes(root: &std::path::Path) -> (Vec<(String, String)>, Vec<(String, u64)>, Vec<String>) {
        let (mut o, mut ids, mut who) = (Vec::new(), Vec::new(), Vec::new());
        let read = |p: std::path::PathBuf| -> serde_json::Map<String, serde_json::Value> {
            fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
        };
        for d in fs::read_dir(root.join(crate::sync::BACKUP_DIR)).unwrap().flatten() {
            for (k, v) in read(d.path().join(crate::backups::ORIGINS)) {
                o.push((k, v.as_str().unwrap_or_default().to_string()));
            }
            for (k, v) in read(d.path().join(".ids.json")) {
                ids.push((k, v["project_id"].as_u64().unwrap_or_default()));
            }
            who.extend(read(d.path().join(crate::actor::WHO_FILE)).keys().cloned());
        }
        o.sort();
        ids.sort();
        who.sort();
        (o, ids, who)
    }

    #[test]
    fn many_removals_note_history_as_one_by_one_does() {
        let mut many = pack("notes-many", 4);
        let mut each = pack("notes-each", 4);
        for inst in [&many, &each] {
            fs::write(inst.root.join("mods").join("loose.jar"), b"x").unwrap();
        }
        let files = ["m0.jar", "loose.jar", "m2.jar", "m3.jar"].map(String::from);
        super::remove_many(&mut many, &files, &mut Vec::new()).unwrap();
        for f in &files {
            match each.addons.iter().position(|a| &a.file_name == f) {
                Some(i) => super::remove(&mut each, i).unwrap(),
                None => super::remove_loose_file(&each, f).unwrap(),
            }
        }
        let (got, want) = (notes(&many.root), notes(&each.root));
        assert_eq!(got, want);
        assert_eq!(got.0.len(), 4);
        // The loose jar has no ids; the others are known by theirs.
        assert_eq!(got.1, vec![("m0.jar".to_string(), 100), ("m2.jar".to_string(), 102), ("m3.jar".to_string(), 103)]);
        let _ = fs::remove_dir_all(&many.root);
        let _ = fs::remove_dir_all(&each.root);
    }

    #[test]
    fn a_batch_reads_the_instance_again_once_it_changed() {
        let mut inst = pack("ids", 2);
        let jar = inst.root.join("mods").join("m1.jar");
        let _b = crate::backups::batch_notes();
        assert_eq!(crate::backups::ids_for(&inst.root, &jar).map(|c| c.project_id()), Some(101));
        inst.addons[1].project_id = 555;
        inst.addons[1].name = "Renamed, so the file's size changes".into();
        inst.save().unwrap();
        assert_eq!(crate::backups::ids_for(&inst.root, &jar).map(|c| c.project_id()), Some(555));
        let _ = fs::remove_dir_all(&inst.root);
    }
}

#[cfg(test)]
mod duplicate_tests {
    use std::io::Write;

    fn jar(path: &std::path::Path, mod_id: &str) {
        let mut z = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
        write!(z, "[[mods]]\nmodId=\"{mod_id}\"\nversion=\"1\"\n").unwrap();
        z.finish().unwrap();
    }

    #[test]
    fn same_mod_id_or_project_is_a_duplicate() {
        let root = std::env::temp_dir().join(format!("hopper-dups-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mods = root.join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        jar(&mods.join("evil-1.2.98.jar"), "evilcraft");
        std::thread::sleep(std::time::Duration::from_millis(30));
        jar(&mods.join("evil-1.2.99.jar"), "evilcraft");
        jar(&mods.join("other.jar"), "other");
        // Different ids, same project.
        jar(&mods.join("a-old.jar"), "a_old_id");
        jar(&mods.join("a-new.jar"), "a_new_id");
        // Disabled copies don't load, so they don't count.
        jar(&mods.join("other-2.jar.disabled"), "other");
        let addon = |file: &str, pid| crate::instances::Addon {
            file_name: file.into(),
            name: "A".into(),
            project_id: pid,
            enabled: true,
            ..Default::default()
        };
        let mut inst = crate::instances::Instance {
            root: root.clone(),
            addons: vec![addon("a-old.jar", 7), addon("a-new.jar", 7)],
            ..Default::default()
        };
        let d = super::duplicates(&inst);
        assert_eq!(d.len(), 2, "{d:?}");
        let evil = d.iter().find(|x| x.files.iter().any(|f| f.starts_with("evil"))).unwrap();
        assert_eq!(evil.files, ["evil-1.2.99.jar", "evil-1.2.98.jar"]);
        // A file queued to leave is not counted.
        crate::locked::queue(&root, &mods.join("evil-1.2.98.jar"), false).unwrap();
        inst.addons.clear();
        assert!(super::duplicates(&inst).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    fn jar_v(path: &std::path::Path, mod_id: &str, version: &str) {
        let mut z = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
        write!(z, "[[mods]]\nmodId=\"{mod_id}\"\nversion=\"{version}\"\n").unwrap();
        z.finish().unwrap();
    }

    /// ATM10: CC: Tweaked 1.113.1 from the manifest and 1.120.2 from the pack's
    /// overrides, both mod id `computercraft`. The file's mtime says 1.113.1 is
    /// the newer one, to show the loader goes by version.
    fn cc_tweaked(name: &str, loader: &str, game: &str, override_from_pack: bool) -> (crate::instances::Instance, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!("hopper-twice-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mods = root.join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        jar_v(&mods.join("cc-tweaked-1.120.2.jar"), "computercraft", "1.120.2");
        std::thread::sleep(std::time::Duration::from_millis(30));
        jar_v(&mods.join("cc-tweaked-1.113.1.jar"), "computercraft", "1.113.1");
        let addon = |file: &str, name: &str, project, from_pack| crate::instances::Addon {
            file_name: file.into(),
            name: name.into(),
            project_id: project,
            enabled: true,
            from_pack,
            ..Default::default()
        };
        let inst = crate::instances::Instance {
            root: root.clone(),
            loader: loader.into(),
            game_version: game.into(),
            addons: vec![
                addon("cc-tweaked-1.113.1.jar", "CC: Tweaked", 282001, true),
                // The override jar: as the pack's (named after the pack's entry,
                // no project of its own), or as an older Hopper recorded it
                // (a stranger's project, not the pack's).
                if override_from_pack {
                    addon("cc-tweaked-1.120.2.jar", "CC: Tweaked", 0, true)
                } else {
                    addon("cc-tweaked-1.120.2.jar", "CC Tweaked Compat", 1676502, false)
                },
            ],
            ..Default::default()
        };
        (inst, root)
    }

    #[test]
    fn fabric_and_quilt_refuse_a_mod_in_twice() {
        for loader in ["fabric-0.16.0", "quilt-0.26.0"] {
            let (inst, root) = cc_tweaked(&format!("refuse-{loader}"), loader, "1.21.1", true);
            let d = super::duplicates(&inst);
            assert_eq!(d.len(), 1, "{d:?}");
            assert!(d[0].is_problem() && d[0].is_shown(), "{loader}: the game won't start");
            assert!(!d[0].is_note());
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn neoforge_with_both_from_the_pack_says_nothing() {
        let (inst, root) = cc_tweaked("pack-only", "neoforge-21.1.200", "1.21.1", true);
        let d = super::duplicates(&inst);
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].fate, super::TwiceFate::NewestLoads);
        assert!(d[0].all_from_pack);
        assert!(!d[0].is_shown(), "the pack ships it on purpose: no warning, no note");
        // Named after the pack's own entry, not the stranger's project.
        assert_eq!(d[0].name, "CC: Tweaked");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn neoforge_with_a_copy_the_player_added_gets_a_note_with_the_version_that_loads() {
        let (inst, root) = cc_tweaked("added", "neoforge-21.1.200", "1.21.1", false);
        let d = super::duplicates(&inst);
        assert_eq!(d.len(), 1, "{d:?}");
        assert!(d[0].is_note() && !d[0].is_problem());
        // The highest version first (what loads), though the other file is newer.
        assert_eq!(d[0].files, ["cc-tweaked-1.120.2.jar", "cc-tweaked-1.113.1.jar"]);
        assert_eq!(d[0].loads, "1.120.2");
        // The copy that doesn't load is the pack's own: it stays (group sync
        // and "Remove other copy" leave it alone), and the note says so.
        assert_eq!(d[0].note(), "CC: Tweaked is in twice. Only 1.120.2 loads; the modpack's own copy stays and does nothing.");
        assert!(d[0].removable().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The player put a newer CC: Tweaked beside the pack's: theirs loads, and
    /// the pack's copy that doesn't is never offered for removal.
    #[test]
    fn the_packs_copy_that_doesnt_load_is_never_offered_for_removal() {
        let (mut inst, root) = cc_tweaked("pack-loses", "neoforge-21.1.200", "1.21.1", true);
        jar_v(&root.join("mods").join("cc-tweaked-1.125.0.jar"), "computercraft", "1.125.0");
        let mut mine = inst.addons[0].clone();
        (mine.file_name, mine.from_pack) = ("cc-tweaked-1.125.0.jar".into(), false);
        inst.addons.push(mine);
        let d = super::duplicates(&inst);
        assert_eq!(d.len(), 1, "{d:?}");
        assert!(d[0].is_note() && !d[0].all_from_pack);
        assert_eq!(d[0].loads, "1.125.0");
        assert_eq!(d[0].files[0], "cc-tweaked-1.125.0.jar");
        assert!(d[0].removable().is_empty(), "both other copies are the pack's: {d:?}");
        assert_eq!(d[0].note(), "CC: Tweaked is in twice. Only 1.125.0 loads; the modpack's own copy stays and does nothing.");
        // The player's own old copy beside the pack's newer one is still theirs to remove.
        let (mut inst, root2) = cc_tweaked("player-loses", "neoforge-21.1.200", "1.21.1", false);
        inst.addons[0].from_pack = false;
        let d = super::duplicates(&inst);
        assert_eq!(d[0].removable(), ["cc-tweaked-1.113.1.jar"]);
        assert!(d[0].note().ends_with("Only 1.120.2 loads; the other copy does nothing."), "{}", d[0].note());
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&root2);
    }

    #[test]
    fn forge_keeps_the_newest_from_1_17_and_refuses_before() {
        assert!(super::loader_keeps_newest("forge-47.3.0", "1.20.1"));
        assert!(super::loader_keeps_newest("forge-37.1.1", "1.17.1"));
        assert!(!super::loader_keeps_newest("forge-36.2.39", "1.16.5"));
        assert!(!super::loader_keeps_newest("forge-47.3.0", ""), "no game version: keep the warning");
        assert!(super::loader_keeps_newest("neoforge-21.1.200", "1.21.1"));
        assert!(!super::loader_keeps_newest("fabric-0.16.0", "1.21.1"));
        assert!(!super::loader_keeps_newest("quilt-0.26.0", "1.21.1"));
        assert!(!super::loader_keeps_newest("", "1.21.1"), "an unknown loader keeps the warning");
        let (inst, root) = cc_tweaked("forge16", "forge-36.2.39", "1.16.5", false);
        assert!(super::duplicates(&inst)[0].is_problem());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn copies_that_are_not_the_same_first_mod_id_still_refuse() {
        // FML groups by a file's first mod id: jars that only meet on a
        // project (or a second id) aren't one mod to it, and it refuses.
        let (mut inst, root) = cc_tweaked("ids", "neoforge-21.1.200", "1.21.1", false);
        jar_v(&root.join("mods").join("cc-tweaked-1.113.1.jar"), "other_id", "1.113.1");
        inst.addons[0].project_id = 7;
        inst.addons[1].project_id = 7;
        let d = super::duplicates(&inst);
        assert_eq!(d.len(), 1, "{d:?}");
        assert!(d[0].is_problem(), "{d:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_old_panel_that_sends_no_verdict_means_the_warning() {
        let d: super::Duplicate = serde_json::from_str(r#"{"name":"A","files":["a-2.jar","a-1.jar"]}"#).unwrap();
        assert!(d.is_problem() && d.is_shown());
    }
}

#[cfg(test)]
mod versions_tests {
    #[test]
    fn same_name_falls_back_to_the_date() {
        let u = super::Update {
            from: "Bare Bones x Mods.zip".into(),
            file: crate::cf::File {
                file_name: "Bare Bones x Mods.zip".into(),
                file_date: "2026-10-13T10:00:00Z".into(),
                ..Default::default()
            },
            project_id: 0,
            name: String::new(),
        };
        assert_eq!(u.versions(), ("yours".to_string(), "13/10/2026".to_string()));
    }
}

#[cfg(test)]
mod merge_tests {
    use super::{Update, merge_updates};

    fn up(id: u64) -> Update {
        Update { project_id: id, name: String::new(), from: String::new(), file: Default::default() }
    }

    fn ids(r: anyhow::Result<Vec<Update>>) -> Vec<u64> {
        r.unwrap().iter().map(|u| u.project_id).collect()
    }

    #[test]
    fn sites_come_first_then_sources() {
        assert_eq!(ids(merge_updates("p", Ok(vec![up(3), up(1)]), Ok(vec![up(9), up(2)]))), [3, 1, 9, 2]);
    }

    #[test]
    fn a_failing_source_never_hides_the_sites() {
        assert_eq!(ids(merge_updates("p", Ok(vec![up(3)]), Err(anyhow::anyhow!("rate limited")))), [3]);
        // With nothing from the sites, the source's trouble shows.
        let e = merge_updates("p", Ok(vec![]), Err(anyhow::anyhow!("rate limited"))).unwrap_err();
        assert!(format!("{e:#}").contains("rate limited"));
    }

    #[test]
    fn a_site_error_wins_over_source_updates() {
        // As when the sources ran after the sites: CurseForge failing fails the check.
        let e = merge_updates("p", Err(anyhow::anyhow!("CurseForge down")), Ok(vec![up(9)])).unwrap_err();
        assert!(format!("{e:#}").contains("CurseForge down"));
    }
}

#[cfg(test)]
mod identified_tests {
    use crate::instances::{Addon, Instance, PackRef};

    /// A jar identified on CurseForge takes over the entry the same mod had
    /// from Modrinth (its old jar is gone), and the other gone copy goes.
    #[test]
    fn identified_jar_replaces_the_other_sites_gone_entries() {
        let root = std::env::temp_dir().join(format!("hopper-put-identified-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mods")).unwrap();
        std::fs::write(root.join("mods/amendments-1.21-2.2.4-neoforge.jar"), b"x").unwrap();
        let old = |file: &str, date: &str| Addon {
            project_id: 1 << 63,
            file_name: file.into(),
            name: "Amendments".into(),
            mr_project: "6iTJugQR".into(),
            date_added: date.into(),
            locked: true,
            from_pack: true,
            enabled: true,
            class_id: crate::cf::CLASS_MODS,
            ..Default::default()
        };
        let mut inst = Instance {
            root: root.clone(),
            addons: vec![old("amendments-1.21-2.2.0-neoforge.jar", "2026-10-25"), old("amendments-1.21-2.2.2-neoforge.jar", "2026-10-26")],
            ..Default::default()
        };
        let new = Addon {
            project_id: 896746,
            file_name: "amendments-1.21-2.2.4-neoforge.jar".into(),
            name: "Amendments".into(),
            enabled: true,
            class_id: crate::cf::CLASS_MODS,
            date_added: "2026-10-29".into(),
            ..Default::default()
        };
        super::put_identified(&mut inst, new);
        assert_eq!(inst.addons.len(), 1);
        let a = &inst.addons[0];
        assert_eq!((a.project_id, a.file_name.as_str()), (896746, "amendments-1.21-2.2.4-neoforge.jar"));
        // What the user and the pack said stays.
        assert_eq!(a.date_added, "2026-10-25");
        assert!(a.locked && a.from_pack);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn curseforge_packs() {
        let mut inst = Instance::default();
        assert!(!super::is_curseforge_pack(&inst));
        inst.pack = Some(PackRef { project_id: 1027782, ..Default::default() });
        assert!(super::is_curseforge_pack(&inst));
        inst.pack = Some(PackRef { project_id: crate::modrinth::num_id("abcdEFGH"), mr_project: "abcdEFGH".into(), ..Default::default() });
        assert!(!super::is_curseforge_pack(&inst));
    }
}

#[cfg(test)]
mod pack_mark_tests {
    //! Another version of a pack mod stays the pack's (never "Added by
    //! you"), whichever way the new file arrives.
    use crate::instances::{Addon, Instance, PackRef};
    use crate::modpack::PackMods;

    fn setup(tag: &str) -> Instance {
        let root = std::env::temp_dir().join(format!("hopper-pack-mark-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mods")).unwrap();
        std::fs::write(root.join("mods/jade-1.0.jar"), b"old").unwrap();
        Instance {
            root,
            pack: Some(PackRef { project_id: 1, file_id: 2, ..Default::default() }),
            addons: vec![Addon {
                project_id: 324717,
                file_id: 100,
                file_name: "jade-1.0.jar".into(),
                name: "Jade".into(),
                enabled: true,
                from_pack: true,
                class_id: crate::cf::CLASS_MODS,
                date_added: "2026-10-01".into(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn jade() -> crate::cf::Mod {
        crate::cf::Mod { id: 324717, name: "Jade".into(), class_id: Some(crate::cf::CLASS_MODS), ..Default::default() }
    }

    fn file(id: u64, name: &str) -> crate::cf::File {
        crate::cf::File { id, file_name: name.into(), ..Default::default() }
    }

    /// Nothing in the instance counts as added by you.
    fn none_added(inst: &Instance) {
        assert_eq!(inst.addons.len(), 1);
        let a = &inst.addons[0];
        assert!(a.from_pack, "{} lost its pack mark", a.file_name);
        assert!(PackMods::of(inst).is_some_and(|p| p.has(a)));
        assert_eq!(inst.addons.iter().filter(|a| !a.from_pack).count(), 0);
        let _ = std::fs::remove_dir_all(&inst.root);
    }

    /// Placed as a new file the way `install` (the peek's Files tab and
    /// Browse) and `install_file` (Hopper Server's version picker) do,
    /// which don't know about the pack.
    #[test]
    fn files_tab_version_switch() {
        let mut inst = setup("files");
        let dest = inst.root.join("mods/jade-1.2.jar");
        std::fs::write(&dest, b"new").unwrap();
        super::place_file(&mut inst, &jade(), &file(200, "jade-1.2.jar"), false, &dest).unwrap();
        assert_eq!(inst.addons[0].file_id, 200);
        none_added(&inst);
    }

    /// A roll back, a single update and Update all: older or newer file,
    /// same placing.
    #[test]
    fn rollback_and_updates() {
        for (tag, id, name) in [("rollback", 50, "jade-0.9.jar"), ("update", 300, "jade-1.5.jar")] {
            let mut inst = setup(tag);
            let dest = inst.root.join("mods").join(name);
            std::fs::write(&dest, b"new").unwrap();
            let from_pack = inst.addons[0].from_pack;
            super::place_file(&mut inst, &jade(), &file(id, name), from_pack, &dest).unwrap();
            assert_eq!(inst.addons[0].file_name, name);
            none_added(&inst);
        }
    }

    /// A mod kept only on this PC stays kept when an update replaces its
    /// file, also when the new file is known by another key (a link added
    /// or dropped).
    #[test]
    fn update_keeps_only_here_mark() {
        let mut inst = setup("kept");
        inst.only_here.insert("p:324717".into(), crate::onlyhere::Kept::default());
        let dest = inst.root.join("mods/jade-1.5.jar");
        std::fs::write(&dest, b"new").unwrap();
        super::place_file(&mut inst, &jade(), &file(300, "jade-1.5.jar"), true, &dest).unwrap();
        assert!(inst.only_here.contains_key("p:324717"));
        // Followed through a link before the update: the mark moves to the new key.
        let mut inst = setup("kept2");
        inst.addons[0].source = Some(crate::sources::ModSource { url: "o/j".into(), pattern: "jade-#.jar".into(), ..Default::default() });
        inst.only_here.insert("s:o/j#jade-#.jar".into(), crate::onlyhere::Kept::default());
        let dest = inst.root.join("mods/jade-1.5.jar");
        std::fs::write(&dest, b"new").unwrap();
        super::place_file(&mut inst, &jade(), &file(300, "jade-1.5.jar"), true, &dest).unwrap();
        assert_eq!(inst.only_here.keys().collect::<Vec<_>>(), vec!["p:324717"]);
    }

    /// A website-only file: its pending entry says nothing about the pack,
    /// and it lands when the user's download turns up.
    #[test]
    fn website_only_fetch() {
        let mut inst = setup("fetch");
        let downloads = inst.root.join("dl");
        std::fs::create_dir_all(&downloads).unwrap();
        std::fs::write(downloads.join("jade-1.3.jar"), b"web").unwrap();
        let p = crate::modpack::Pending {
            name: "Jade".into(),
            file_name: "jade-1.3.jar".into(),
            folder: "mods".into(),
            project_id: 324717,
            file_id: 250,
            addon: Some(super::addon_from(&jade(), &file(250, "jade-1.3.jar"), false)),
            ..Default::default()
        };
        crate::modpack::add_pending(&inst.root, &[p]).unwrap();
        let placed = crate::modpack::place_downloads(&mut inst, &downloads).unwrap();
        assert_eq!(placed.len(), 1);
        assert_eq!(inst.addons[0].file_name, "jade-1.3.jar");
        none_added(&inst);
    }

    /// Following a source keeps the record (and its mark) in place; a
    /// server with no marks still knows it by the project it had.
    #[test]
    fn followed_source_stays_the_packs() {
        let mut inst = setup("follow");
        let _ = std::fs::remove_dir_all(&inst.root);
        let mut a = inst.addons.remove(0);
        a.project_id = 1 << 62;
        a.source = Some(crate::sources::ModSource { prev_project: 324717, ..Default::default() });
        assert!(PackMods::Listed([324717].into_iter().collect()).has(&a));
        assert!(PackMods::Marked.has(&a));
        a.source = None;
        assert!(!PackMods::Listed([324717].into_iter().collect()).has(&a));
    }

    /// A pack update can still hand a mod over to the user (a dropped mod
    /// they keep): the carried mark only ever adds.
    #[test]
    fn mark_only_carries_over() {
        let old = Addon { from_pack: false, ..Default::default() };
        let mut new = Addon { from_pack: true, ..Default::default() };
        super::keep_history(&mut new, &old);
        assert!(new.from_pack);
        let old = Addon { from_pack: true, ..Default::default() };
        let mut new = Addon::default();
        super::keep_history(&mut new, &old);
        assert!(new.from_pack);
    }
}

#[cfg(test)]
mod archived_files {
    use super::*;

    /// `POST /v1/mods/files` for one approved and one archived file
    /// (`fileStatus` 8, as the CurseForge app's warning reads it).
    const FILES: &str = r#"{"data":[
        {"id":10,"modId":1,"fileName":"a-1.0.jar","fileStatus":4,"isAvailable":true,"releaseType":1},
        {"id":20,"modId":2,"fileName":"iss_elden_ring-1.1.3.jar","fileStatus":8,"isAvailable":true,"releaseType":1},
        {"id":31,"modId":3,"fileName":"c-1.0.jar","fileStatus":8,"isAvailable":true,"releaseType":1},
        {"id":40,"modId":4,"fileName":"d-1.0.jar","isAvailable":true,"releaseType":1}
    ]}"#;

    fn addon(project: u64, file: u64) -> Addon {
        Addon { project_id: project, file_id: file, ..Default::default() }
    }

    #[test]
    fn only_installed_archived_files_count() {
        #[derive(serde::Deserialize)]
        struct D {
            data: Vec<cf::File>,
        }
        let files = serde_json::from_str::<D>(FILES).unwrap().data;
        assert!(!files[0].archived() && files[1].archived() && !files[3].archived());
        // Project 3 moved on to file 32: its archived file 31 isn't installed.
        let addons = [addon(1, 10), addon(2, 20), addon(3, 32), addon(4, 40)];
        assert_eq!(archived_in(&addons, &files), HashSet::from([2]));
    }
}

#[cfg(test)]
mod off_copies_tests {
    use super::off_copies;
    use crate::instances::Addon;

    fn addon(file: &str, pid: u64, fid: u64, on: bool) -> Addon {
        Addon { file_name: file.into(), project_id: pid, file_id: fid, enabled: on, class_id: crate::cf::CLASS_MODS, ..Default::default() }
    }

    #[test]
    fn an_old_copy_left_off_folds_into_the_one_on() {
        let list = [
            addon("af-2.3.0.jar", 556795, 8908031, false),
            addon("af-2.3.2.jar", 556795, 9081347, true),
            addon("jade.jar", 324717, 1, true),
        ];
        let m = off_copies(&list);
        assert_eq!(m.len(), 1);
        assert_eq!(m["af-2.3.2.jar"], vec!["af-2.3.0.jar".to_string()]);
    }

    #[test]
    fn all_off_keeps_the_newest_and_two_on_is_left_alone() {
        let off = [addon("a-1.jar", 7, 1, false), addon("a-2.jar", 7, 2, false)];
        assert_eq!(off_copies(&off)["a-2.jar"], vec!["a-1.jar".to_string()]);
        let on = [addon("a-1.jar", 7, 1, true), addon("a-2.jar", 7, 2, true)];
        assert!(off_copies(&on).is_empty());
        // Unknown jars (no project) never pair up.
        let unknown = [addon("x.jar", 0, 0, true), addon("y.jar", 0, 0, false)];
        assert!(off_copies(&unknown).is_empty());
    }

    /// Modrinth's file ids are hashes, so the date says which copy is newest.
    #[test]
    fn modrinth_copies_go_by_date() {
        let pid = crate::modrinth::num_id("proj0000");
        let (x, y) = (crate::modrinth::num_id("AAAA1111"), crate::modrinth::num_id("BBBB2222"));
        for (old, new) in [(x, y), (y, x)] {
            let off = [
                Addon { file_date: "2026-01-01T00:00:00Z".into(), ..addon("a-1.jar", pid, old, false) },
                Addon { file_date: "2026-02-01T00:00:00Z".into(), ..addon("a-2.jar", pid, new, false) },
            ];
            assert_eq!(off_copies(&off)["a-2.jar"], vec!["a-1.jar".to_string()]);
        }
    }
}

#[cfg(test)]
mod stale_copy_tests {
    //! An update of a GitHub mod that started from an older copy of the
    //! instance (another job saved while it downloaded) still leaves the mod
    //! in once, with the file it replaced as one History row.
    use super::{Fetched, Update, place_fetched};
    use crate::cf;
    use crate::instances::{Addon, Instance};
    use crate::sources::{Kind, ModSource, SrcFile};
    use std::path::{Path, PathBuf};

    fn jar(version: &str) -> String {
        format!("foxstweaks-{version}+neoforge-1.21.1.jar")
    }

    fn fox_id() -> u64 {
        crate::sources::project_id(&source())
    }

    fn source() -> ModSource {
        ModSource { kind: Kind::GitHub, url: "owner/foxs-tweaks".into(), pattern: crate::sources::pattern_of(&jar("1.22.0")), ..Default::default() }
    }

    fn fox(version: &str) -> Addon {
        Addon {
            project_id: fox_id(),
            file_name: jar(version),
            name: "Fox's Tweaks".into(),
            enabled: true,
            class_id: cf::CLASS_MODS,
            source: Some(source()),
            ..Default::default()
        }
    }

    fn other(file: &str) -> Addon {
        Addon { project_id: 238222, file_name: file.into(), name: file.into(), enabled: true, class_id: cf::CLASS_MODS, ..Default::default() }
    }

    /// An instance saved with `addons`, each with its jar in the folder.
    fn saved(tag: &str, addons: Vec<Addon>) -> Instance {
        let root = std::env::temp_dir().join(format!("hopper-stale-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mods")).unwrap();
        let inst = Instance { root, name: "Test".into(), addons, ..Default::default() };
        for a in &inst.addons {
            std::fs::write(inst.addon_path(a), a.file_name.as_bytes()).unwrap();
        }
        inst.save().unwrap();
        inst
    }

    /// The update from `from` to `to`, downloaded the way `fetch_file`
    /// leaves a source file.
    fn downloaded(inst: &Instance, from: &str, to: &str) -> (cf::Mod, Update, PathBuf) {
        let src = SrcFile { source: source(), ..Default::default() };
        let file = cf::File { mod_id: fox_id(), file_name: jar(to), source: Some(Box::new(src)), ..Default::default() };
        let dest = inst.mods_dir().join(format!("{}.hopper-download", jar(to)));
        std::fs::write(&dest, b"new").unwrap();
        let m = cf::Mod { id: fox_id(), name: "Fox's Tweaks".into(), class_id: Some(cf::CLASS_MODS), ..Default::default() };
        (m, Update { project_id: fox_id(), name: "Fox's Tweaks".into(), from: jar(from), file }, dest)
    }

    /// A new version needing a newer library is held, names the library so
    /// its update can be taken along, and goes through once it is.
    #[test]
    fn a_held_update_names_the_mod_to_take_along() {
        let tmp = tempfile::tempdir().unwrap();
        let mut inst = Instance { root: tmp.path().to_owned(), loader: "neoforge-21.1.268".into(), game_version: "1.21.1".into(), ..Default::default() };
        let mods = inst.mods_dir();
        std::fs::create_dir_all(&mods).unwrap();
        let make = |path: &std::path::Path, id: &str, name: &str, version: &str, needs: &str| {
            let dep = if needs.is_empty() { String::new() } else { format!("[[dependencies.{id}]]\nmodId=\"moonlight\"\ntype=\"required\"\nversionRange=\"{needs}\"\n") };
            let toml = format!("modLoader=\"javafml\"\nloaderVersion=\"[1,)\"\n[[mods]]\nmodId=\"{id}\"\nversion=\"{version}\"\ndisplayName=\"{name}\"\n{dep}");
            let mut z = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
            z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
            std::io::Write::write_all(&mut z, toml.as_bytes()).unwrap();
            z.finish().unwrap();
        };
        make(&mods.join("vista-7.0.jar"), "vista", "Vista", "7.0", "[1.21.1-3.9.6,)");
        make(&mods.join("moonlight-3.9.6.jar"), "moonlight", "Moonlight Lib", "1.21.1-3.9.6", "");
        make(&tmp.path().join("vista-7.1.jar"), "vista", "Vista", "7.1", "[1.21.1-3.9.7,)");
        make(&tmp.path().join("moonlight-3.9.7.jar"), "moonlight", "Moonlight Lib", "1.21.1-3.9.7", "");
        inst.addons = vec![
            Addon { project_id: 1, file_name: "vista-7.0.jar".into(), enabled: true, class_id: cf::CLASS_MODS, ..Default::default() },
            Addon { project_id: 2, file_name: "moonlight-3.9.6.jar".into(), enabled: true, class_id: cf::CLASS_MODS, ..Default::default() },
        ];
        let download = |id: u64, name: &str| -> super::Download {
            let m = cf::Mod { id, class_id: Some(cf::CLASS_MODS), ..Default::default() };
            let u = Update { project_id: id, name: "x".into(), from: String::new(), file: cf::File { file_name: name.into(), ..Default::default() } };
            (m, u, false, Ok(Fetched::File(tmp.path().join(name))))
        };
        let mut fetched = vec![download(1, "vista-7.1.jar")];
        let found = super::holds(&inst, &fetched, None);
        assert_eq!(found.lacks, [(0, "moonlight".to_string(), None)]);
        assert_eq!(found.held, [(0, "Vista only works with Moonlight Lib 3.9.7 or newer; you have 3.9.6".to_string())]);
        assert!(crate::deps::provides_any(&mods.join("moonlight-3.9.6.jar"), &found.wanted));
        fetched.push(download(2, "moonlight-3.9.7.jar"));
        assert!(super::holds(&inst, &fetched, None).held.is_empty());

        // Without the library at all: held, and said which versions it takes;
        // a new one (no version replaced) lets it through.
        let _ = std::fs::remove_file(mods.join("moonlight-3.9.6.jar"));
        make(&mods.join("vista-7.0.jar"), "vista", "Vista", "7.0", "");
        inst.addons.truncate(1);
        fetched.truncate(1);
        let found = super::holds(&inst, &fetched, None);
        assert_eq!(found.lacks, [(0, "moonlight".to_string(), Some("[1.21.1-3.9.7,)".to_string()))]);
        assert!(crate::deps::installed_provider(&mods, "moonlight", &[]).is_none());
        fetched.push(download(2, "moonlight-3.9.7.jar"));
        assert!(super::holds(&inst, &fetched, None).held.is_empty());
        assert_eq!(super::holds(&inst, &fetched, Some(1)).held.len(), 1);
        let lib = tmp.path().join("moonlight-3.9.7.jar");
        assert!(crate::deps::fits(&lib, "moonlight", "[1.21.1-3.9.7,)"));
        assert!(!crate::deps::fits(&lib, "moonlight", "[1.21.1-4.0,)"));
        assert!(!crate::deps::fits(&lib, "other", "*"));
        // A file that also needs a newer loader: no library would help, so
        // none is asked for.
        make(&tmp.path().join("vista-8.0.jar"), "vista", "Vista", "8.0", "[1.21.1-3.9.7,)\"\n[[dependencies.vista]]\nmodId=\"neoforge\"\ntype=\"required\"\nversionRange=\"[99,)");
        let found = super::holds(&inst, &[download(1, "vista-8.0.jar")], None);
        assert_eq!(found.held.len(), 1);
        assert!(found.lacks.is_empty(), "{:?}", found.held);

        // One turned off still counts as installed: no second copy.
        std::fs::copy(&lib, mods.join("moonlight.jar.disabled")).unwrap();
        assert!(crate::deps::installed_provider(&mods, "moonlight", &[]).is_some());
    }

    #[test]
    fn a_held_updates_reason_names_it_once() {
        let notes = vec!["Vista: not updated, because Vista needs moonlight [1.4.0,).".to_string()];
        assert_eq!(super::held_reason(&notes, "Vista").unwrap(), "Vista wasn't updated: it needs moonlight [1.4.0,)");
    }

    fn place(inst: &mut Instance, from: &str, to: &str, job: &crate::jobs::Job) {
        let (m, u, dest) = downloaded(inst, from, to);
        place_fetched(inst, vec![(m, u, false, Ok(Fetched::File(dest)))], job, &|_, _| {}).unwrap();
    }

    fn fox_jars(root: &Path) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(root.join("mods"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("foxstweaks"))
            .collect();
        out.sort();
        out
    }

    /// Every History row (folder) and the files in it.
    fn history(root: &Path) -> Vec<Vec<String>> {
        let Ok(rows) = std::fs::read_dir(root.join(crate::sync::BACKUP_DIR)) else { return Vec::new() };
        rows.flatten()
            .filter(|r| r.path().is_dir())
            .map(|r| {
                std::fs::read_dir(r.path())
                    .unwrap()
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| n.starts_with("foxstweaks"))
                    .collect()
            })
            .collect()
    }

    fn job() -> (crate::jobs::Jobs, crate::jobs::Job) {
        let jobs = crate::jobs::Jobs::default();
        let j = jobs.start("t");
        (jobs, j)
    }

    /// The update began before a friend's change added a mod; the copy it
    /// holds doesn't have that mod. The update still replaces the jar on
    /// disk, and the friend's mod stays listed.
    #[test]
    fn an_update_from_an_older_copy_replaces_the_jar_once() {
        let stale = saved("older", vec![fox("1.22.0")]);
        let mut on_disk = stale.clone();
        on_disk.addons.push(other("jei.jar"));
        std::fs::write(on_disk.addon_path(&on_disk.addons[1]), b"jei").unwrap();
        on_disk.save().unwrap();
        let (_jobs, job) = job();
        let mut inst = stale;
        place(&mut inst, "1.22.0", "1.23.0", &job);

        let root = inst.root.clone();
        assert_eq!(fox_jars(&root), vec![jar("1.23.0")]);
        let back = crate::instances::load(&root).unwrap();
        let foxes: Vec<&str> = back.addons.iter().filter(|a| a.project_id == fox_id()).map(|a| a.file_name.as_str()).collect();
        assert_eq!(foxes, vec![jar("1.23.0")]);
        assert!(back.addon_by_file("jei.jar").is_some(), "the friend's mod was saved over");
        assert_eq!(history(&root), vec![vec![jar("1.22.0")]]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A jar of the mod left in the folder with no entry (a list saved over
    /// by an older copy, before the fix) goes to History with the replaced
    /// one, so the mod is in once.
    #[test]
    fn a_leftover_jar_of_the_mod_goes_to_history() {
        let mut inst = saved("leftover", vec![fox("1.22.0"), other("jei.jar")]);
        std::fs::write(inst.mods_dir().join(jar("1.20.0")), b"old").unwrap();
        let (_jobs, job) = job();
        place(&mut inst, "1.22.0", "1.23.0", &job);

        let root = inst.root.clone();
        assert_eq!(fox_jars(&root), vec![jar("1.23.0")]);
        let mut kept: Vec<String> = history(&root).concat();
        kept.sort();
        assert_eq!(kept, vec![jar("1.20.0"), jar("1.22.0")]);
        assert!(root.join("mods/jei.jar").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A mod turned off (its jar `.jar.disabled`) that gets a single update
    /// or Update all stays off: the new file lands as `.jar.disabled` too
    /// (mekanism_magic, 2026-11-11).
    #[test]
    fn an_update_keeps_a_turned_off_mod_off() {
        let mut off = fox("1.22.0");
        off.enabled = false;
        let mut inst = saved("keepoff", vec![off, other("jei.jar")]);
        let (_jobs, job) = job();
        place(&mut inst, "1.22.0", "1.23.0", &job);
        let root = inst.root.clone();
        assert_eq!(fox_jars(&root), vec![format!("{}.disabled", jar("1.23.0"))]);
        let back = crate::instances::load(&root).unwrap();
        let a = back.addons.iter().find(|a| a.project_id == fox_id()).unwrap();
        assert!(!a.enabled, "the updated mod came back on");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Turned off while the game held the jar: the switch waits for the game
    /// (the Mods tab already shows it off) and the entry still says on. An
    /// update meanwhile must go in off, not take the entry's "on".
    #[test]
    fn an_update_keeps_a_mod_whose_switch_off_waits_for_the_game_off() {
        let mut inst = saved("queuedoff", vec![fox("1.22.0"), other("jei.jar")]);
        let jar_path = inst.mods_dir().join(jar("1.22.0"));
        crate::locked::queue_rename(&inst.root, &jar_path, &crate::sync::disabled_path(&jar_path)).unwrap();
        let (_jobs, job) = job();
        place(&mut inst, "1.22.0", "1.23.0", &job);
        let root = inst.root.clone();
        assert_eq!(fox_jars(&root), vec![format!("{}.disabled", jar("1.23.0"))]);
        let back = crate::instances::load(&root).unwrap();
        assert!(!back.addons.iter().find(|a| a.project_id == fox_id()).unwrap().enabled);
        assert!(crate::locked::switches(&root).is_empty(), "the old jar's switch is still waiting");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The jar is `.jar.disabled` on disk but the entry says on (turned off
    /// outside Hopper, or an entry saved over): the file is the truth. The
    /// update goes in off and the old `.disabled` jar goes to History.
    #[test]
    fn an_update_follows_the_jar_on_disk_when_the_entry_disagrees() {
        let mut inst = saved("diskoff", vec![fox("1.22.0"), other("jei.jar")]);
        let on = inst.mods_dir().join(jar("1.22.0"));
        std::fs::rename(&on, crate::sync::disabled_path(&on)).unwrap();
        let (_jobs, job) = job();
        place(&mut inst, "1.22.0", "1.23.0", &job);
        let root = inst.root.clone();
        assert_eq!(fox_jars(&root), vec![format!("{}.disabled", jar("1.23.0"))]);
        let back = crate::instances::load(&root).unwrap();
        assert!(!back.addons.iter().find(|a| a.project_id == fox_id()).unwrap().enabled);
        assert_eq!(history(&root), vec![vec![format!("{}.disabled", jar("1.22.0"))]]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The update was offered for 1.20.0, and while it downloaded a friend's
    /// change moved the mod to 1.22.0. Putting 1.23.0 in now would undo that
    /// change unasked, so it's left out with a note and the download goes.
    #[test]
    fn an_update_for_a_file_that_changed_meanwhile_is_left_out() {
        let mut stale = saved("moved", vec![fox("1.22.0")]);
        stale.addons[0] = fox("1.20.0");
        let (_jobs, job) = job();
        place(&mut stale, "1.20.0", "1.23.0", &job);

        let root = stale.root.clone();
        assert_eq!(fox_jars(&root), vec![jar("1.22.0")]);
        assert_eq!(stale.addons.iter().map(|a| a.file_name.clone()).collect::<Vec<_>>(), vec![jar("1.22.0")]);
        assert_eq!(job.note_count(), 1);
        assert!(history(&root).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// Picking files by Minecraft version when an author tags one jar with both
/// 1.21.x and the year-named versions (Structory: Towers, November 2026).
#[cfg(test)]
mod era_tests {
    use super::{pick_best, pick_update};
    use crate::cf::{self, Loader};

    fn file(id: u64, name: &str, tags: &[&str]) -> cf::File {
        cf::File {
            id,
            file_name: name.into(),
            release_type: 1,
            game_versions: tags.iter().map(|t| t.to_string()).collect(),
            ..Default::default()
        }
    }

    const OLD: &[&str] = &["1.21", "1.21.1", "1.21.8", "1.21.11", "NeoForge", "Fabric"];

    /// Newest first, as the sites list them; the tags are the real ones, cut short.
    fn towers() -> Vec<cf::File> {
        let mixed = |extra: &[&'static str]| [OLD, extra].concat();
        vec![
            file(8968055, "Structory_Towers_26.3_v1.0.19+26.3.jar", &["NeoForge", "Fabric", "26.3"]),
            file(8396885, "Structory_Towers_26.2_v1.0.17.jar", &mixed(&["26.1", "26.1.1", "26.1.2", "26.2"])),
            file(7842394, "Structory_Towers_26.1_v1.0.16.jar", &mixed(&["26.1"])),
            file(7375538, "Structory_Towers_1.21.x_v1.0.15.jar", OLD),
            file(7078283, "Structory_Towers_1.21.x_v1.0.14.jar", OLD),
        ]
    }

    #[test]
    fn version_names() {
        for v in ["26.1", "26.1.1", "26.2", "27.1", "26.1-snapshot-1"] {
            assert!(cf::is_year_mc(v) && !cf::is_old_mc(v), "{v}");
        }
        for v in ["1.21.1", "1.20", "1.21.11"] {
            assert!(cf::is_old_mc(v) && !cf::is_year_mc(v), "{v}");
        }
        for v in ["NeoForge", "Client", "Java 25", "1.", "26"] {
            assert!(!cf::is_old_mc(v) && !cf::is_year_mc(v), "{v}");
        }
    }

    #[test]
    fn old_instance_picks_newest_jar_tagged_for_both() {
        let files = towers();
        // What CurseForge returns for gameVersion=1.21.1: every file tagged 1.21.1.
        let listed: Vec<cf::File> = files.into_iter().filter(|f| f.game_versions.iter().any(|v| v == "1.21.1")).collect();
        assert_eq!(listed.len(), 4);
        assert_eq!(pick_best(&listed, "1.21.1").unwrap().id, 8396885);
        assert!(listed[0].fits("1.21.1", Loader::NeoForge) && listed[0].mixed_era("1.21.1"));
        assert!(listed[2].fits("1.21.1", Loader::NeoForge) && !listed[2].mixed_era("1.21.1"));
    }

    #[test]
    fn refused_fresh_pick_falls_back_to_newest_ordinary_file() {
        let inst = game("1.21.1", "neoforge-21.1.200");
        let files: Vec<_> = towers().into_iter().filter(|f| f.fits("1.21.1", Loader::NeoForge)).collect();
        let picked = pick_best(&files, "1.21.1").unwrap();
        let chosen = super::checked_pick(&files, picked, &inst, 1, |f| {
            assert_eq!(f.id, 8396885);
            Ok(Some("This file says it needs Minecraft 26.2 or newer".into()))
        }).unwrap().unwrap();
        assert_eq!(chosen.id, 7375538);
    }

    #[test]
    fn refused_update_falls_back_only_to_newer_ordinary_file() {
        let inst = game("1.21.1", "neoforge-21.1.200");
        for (above, expected) in [(7078283, Some(7375538)), (7375538, None)] {
            let files: Vec<_> = towers().into_iter().filter(|f| f.fits("1.21.1", Loader::NeoForge) && f.id > above).collect();
            let picked = pick_update(&files, "1.21.1", 1, above).unwrap();
            let chosen = super::checked_pick(&files, picked, &inst, 1, |_| Ok(Some("Needs 26.2".into())));
            assert_eq!(chosen.unwrap().map(|f| f.id), expected);
        }
    }

    #[test]
    fn verified_one_jar_keeps_newest_pick() {
        let inst = game("1.21.1", "neoforge-21.1.200");
        let files = vec![opengl(), file(6999999, "old.jar", &["1.21.1", "NeoForge"])];
        let info = crate::sources::jar::JarInfo { minecraft: "[1.20.5,)".into(), ..Default::default() };
        for picked in [pick_best(&files, "1.21.1"), pick_update(&files, "1.21.1", 1, 6999999)] {
            let chosen = super::checked_pick(&files, picked.unwrap(), &inst, 1, |_| Ok(super::jar_refusal(&inst, &info))).unwrap().unwrap();
            assert_eq!(chosen.id, 7000001);
        }
    }

    #[test]
    fn refusal_without_ordinary_release_has_no_better_file() {
        let inst = game("1.21.1", "neoforge-21.1.200");
        let mut beta = file(6999999, "beta.jar", &["1.21.1", "NeoForge"]);
        beta.release_type = 2;
        let wrong_loader = file(6999998, "fabric.jar", &["1.21.1", "Fabric"]);
        let files = vec![opengl(), beta, wrong_loader];
        let chosen = super::checked_pick(&files, &files[0], &inst, 1, |_| Ok(Some("Needs 26.2".into()))).unwrap();
        assert!(chosen.is_none());
    }

    #[test]
    fn refused_pick_uses_list_order_and_update_channel_limit() {
        let inst = game("1.21.1", "neoforge-21.1.200");
        let mut alpha = file(9000000, "alpha.jar", &["1.21.1", "NeoForge"]);
        alpha.release_type = 3;
        let mut beta = file(20, "beta.jar", &["1.21.1", "NeoForge"]);
        beta.release_type = 2;
        // Modrinth ids do not order versions; the list is newest first.
        let files = vec![opengl(), alpha, beta, file(30, "older.jar", &["1.21.1", "NeoForge"])];
        let chosen = super::checked_pick(&files, &files[0], &inst, 2, |_| Ok(Some("Needs 26.2".into()))).unwrap().unwrap();
        assert_eq!(chosen.id, 20);
    }

    #[test]
    fn year_instance_takes_26_files() {
        let files = towers();
        let listed: Vec<cf::File> = files.into_iter().filter(|f| f.game_versions.iter().any(|v| v == "26.1")).collect();
        // The jar tagged for both is the newest 26.1 one, and it fits there.
        assert_eq!(pick_best(&listed, "26.1").unwrap().id, 8396885);
        assert!(listed[0].fits("26.1", Loader::NeoForge));
        assert_eq!(pick_best(&towers(), "26.3").unwrap().id, 8968055);
    }

    #[test]
    fn update_from_old_file_picks_newest_jar_tagged_for_both() {
        let files: Vec<cf::File> = towers().into_iter().filter(|f| f.fits("1.21.1", Loader::NeoForge)).collect();
        assert_eq!(pick_update(&files, "1.21.1", 1, 7078283).unwrap().id, 8396885);
        assert_eq!(pick_update(&files, "1.21.1", 1, 7375538).unwrap().id, 8396885);
        assert!(pick_update(&files, "1.21.1", 1, 8396885).is_none());
        // A 26.2 instance on v1.0.16 updates to v1.0.17.
        let on26: Vec<cf::File> = towers().into_iter().filter(|f| f.game_versions.iter().any(|v| v == "26.2")).collect();
        assert_eq!(pick_update(&on26, "26.2", 1, 7842394).unwrap().id, 8396885);
    }

    #[test]
    fn packs_and_shaders_tagged_for_both_still_fit() {
        // A zip (resource pack, shader) often works across both; only jars are held back.
        let pack = file(1, "Fancy_Shaders_v2.zip", &["1.21.1", "26.1"]);
        assert!(pack.fits("1.21.1", Loader::Any));
        assert_eq!(pick_best(std::slice::from_ref(&pack), "1.21.1").unwrap().id, 1);
    }

    #[test]
    fn beta_only_when_no_release_fits() {
        let mut beta = file(9, "M_1.21.1_beta.jar", &["1.21.1"]);
        beta.release_type = 2;
        let files = vec![file(10, "M_26.1.jar", &["26.1"]), beta];
        let files: Vec<cf::File> = files.into_iter().filter(|f| f.fits("1.21.1", Loader::Any)).collect();
        assert_eq!(pick_best(&files, "1.21.1").unwrap().id, 9);
        assert!(pick_update(&files, "1.21.1", 1, 0).is_none());
        assert_eq!(pick_update(&files, "1.21.1", 2, 0).unwrap().id, 9);
    }

    /// OpenGL Error Suppressor (KnightOfTheBow): one jar on purpose, tagged
    /// 1.20.5 to 26.2. The site lists it under the 1.21.1 filter, so a 1.21.1
    /// NeoForge instance gets it, and it says what it is.
    fn opengl() -> cf::File {
        let mut tags = vec!["26.2", "26.1.2", "26.1.1", "26.1", "NeoForge", "Client"];
        tags.extend(["1.21.11", "1.21.10", "1.21.9", "1.21.8", "1.21.7", "1.21.6", "1.21.5", "1.21.4", "1.21.3", "1.21.2", "1.21.1", "1.21"]);
        tags.extend(["1.20.6", "1.20.5"]);
        file(7000001, "opengl_error_suppressor-neoforge-1.0.1.jar", &tags)
    }

    #[test]
    fn one_jar_for_many_versions_is_offered() {
        let f = opengl();
        assert!(f.fits("1.21.1", Loader::NeoForge));
        assert!(f.mixed_era("1.21.1"));
        assert_eq!(pick_best(std::slice::from_ref(&f), "1.21.1").unwrap().id, 7000001);
        assert_eq!(
            crate::browse::file_for(std::slice::from_ref(&f), cf::CLASS_MODS, &game("1.21.1", "neoforge-21.1.200")).unwrap().id,
            7000001
        );
        assert_eq!(f.many_versions().as_deref(), Some("1.20.5 to 26.2"));
        assert_eq!(f.many_versions_text().as_deref(), Some("One file for many Minecraft versions (1.20.5 to 26.2)"));
        // On a 26.x instance it is just the file built for it.
        assert!(f.fits("26.2", Loader::NeoForge) && !f.mixed_era("26.2"));
        // No Fabric tag: not for a Fabric instance.
        assert!(!f.fits("1.21.1", Loader::Fabric));
    }

    fn game(mc: &str, loader: &str) -> crate::instances::Instance {
        crate::instances::Instance { game_version: mc.into(), loader: loader.into(), ..Default::default() }
    }

    #[test]
    fn newer_many_version_jar_beats_older_ordinary_file() {
        // A proper 1.21 file (1.0.0) and the author's later one-jar (1.0.1).
        let proper = file(6999999, "m-1.0.0.jar", &["1.21", "1.21.1", "NeoForge"]);
        let files = vec![opengl(), proper];
        assert_eq!(pick_best(&files, "1.21.1").unwrap().id, 7000001);
        assert_eq!(pick_update(&files, "1.21.1", 1, 6999999).unwrap().id, 7000001);
        let inst = game("1.21.1", "neoforge-21.1.200");
        assert_eq!(crate::browse::file_for(&files, cf::CLASS_MODS, &inst).unwrap().id, 7000001);
    }

    #[test]
    fn newer_ordinary_file_beats_older_many_version_jar() {
        let proper = file(7000002, "m-1.0.2.jar", &["1.21.1", "NeoForge"]);
        let files = vec![proper, opengl()];
        assert_eq!(pick_best(&files, "1.21.1").unwrap().id, 7000002);
        assert_eq!(pick_update(&files, "1.21.1", 1, 6999999).unwrap().id, 7000002);
        assert_eq!(pick_update(&files, "1.21.1", 1, 7000001).unwrap().id, 7000002);
    }

    #[test]
    fn many_version_jar_respects_release_type_limits() {
        let ordinary = file(6999999, "m-1.0.0.jar", &["1.21.1", "NeoForge"]);
        for release_type in [2, 3] {
            let mut many = opengl();
            many.release_type = release_type;
            let files = vec![many, ordinary.clone()];
            assert_eq!(pick_best(&files, "1.21.1").unwrap().id, 6999999);
            assert_eq!(pick_update(&files, "1.21.1", 1, 0).unwrap().id, 6999999);
            assert!(pick_update(&files, "1.21.1", release_type - 1, 6999999).is_none());
            assert_eq!(pick_update(&files, "1.21.1", release_type, 6999999).unwrap().id, 7000001);
        }
        let mut beta = ordinary;
        beta.release_type = 2;
        assert_eq!(pick_best(&[opengl(), beta], "1.21.1").unwrap().id, 7000001);
    }

    #[test]
    fn update_from_many_version_jar_picks_newest() {
        let mut v2 = opengl();
        v2.id = 7000002;
        v2.file_name = "opengl_error_suppressor-neoforge-1.0.2.jar".into();
        let files = vec![v2.clone(), opengl()];
        // Has the one-jar 1.0.1: 1.0.2 is its update.
        assert_eq!(pick_update(&files, "1.21.1", 1, 7000001).unwrap().id, 7000002);
        // The installed ordinary file does not change the ranking.
        let proper = file(6999999, "m-1.0.0.jar", &["1.21", "1.21.1", "NeoForge"]);
        let files = vec![v2, opengl(), proper];
        assert_eq!(pick_update(&files, "1.21.1", 1, 6999999).unwrap().id, 7000002);
    }

    #[test]
    fn many_versions_only_across_lines() {
        let line = |tags: &[&str]| file(1, "m.jar", tags).many_versions();
        assert_eq!(line(&["1.21", "1.21.1", "1.21.11", "NeoForge"]), None);
        assert_eq!(line(&["26.1", "26.1.2"]), None);
        assert_eq!(line(&["1.20.6", "1.21"]).as_deref(), Some("1.20.6 to 1.21"));
        // Snapshots and loader tags don't count as a version.
        assert_eq!(line(&["26.1-snapshot-1", "1.21.1", "Java 21", "NeoForge"]), None);
        assert_eq!(line(&["1.21.1", "26.1", "26.1-snapshot-1"]).as_deref(), Some("1.21.1 to 26.1"));
        assert_eq!(line(&[]), None);
    }
}

/// A jar tagged for 1.21.1 that lists 26.x too is read before it is placed.
#[cfg(test)]
mod mixed_jar_tests {
    use crate::cf::{self, Loader};
    use crate::instances::Instance;
    use std::io::Write;

    fn jar(minecraft: &str) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut out);
            z.start_file("META-INF/neoforge.mods.toml", zip::write::SimpleFileOptions::default()).unwrap();
            let toml = format!(
                "modLoader=\"javafml\"\nloaderVersion=\"[1,)\"\n[[mods]]\nmodId=\"oges\"\nversion=\"1.0.1\"\n[[dependencies.oges]]\nmodId=\"neoforge\"\nversionRange=\"[21,)\"\n[[dependencies.oges]]\nmodId=\"minecraft\"\nversionRange=\"{minecraft}\"\n"
            );
            z.write_all(toml.as_bytes()).unwrap();
            z.finish().unwrap();
        }
        out.into_inner()
    }

    fn setup(tag: &str) -> Instance {
        let root = std::env::temp_dir().join(format!("hopper-mixed-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mods")).unwrap();
        Instance { root, game_version: "1.21.1".into(), loader: "neoforge-21.1.200".into(), ..Default::default() }
    }

    fn project() -> cf::Mod {
        cf::Mod { id: 1204000, name: "OpenGL Error Suppressor".into(), class_id: Some(cf::CLASS_MODS), ..Default::default() }
    }

    fn one_jar() -> cf::File {
        let tags = ["26.2", "26.1", "1.21.11", "1.21.1", "1.21", "1.20.6", "1.20.5", "NeoForge"];
        cf::File {
            id: 7000001,
            file_name: "opengl_error_suppressor-neoforge-1.0.1.jar".into(),
            release_type: 1,
            game_versions: tags.iter().map(|t| t.to_string()).collect(),
            ..Default::default()
        }
    }

    fn place(tag: &str, range: &str, from_pack: bool) -> (Instance, anyhow::Result<()>, std::path::PathBuf) {
        let mut inst = setup(tag);
        let f = one_jar();
        let dest = inst.root.join("mods").join(&f.file_name);
        std::fs::write(&dest, jar(range)).unwrap();
        let r = super::place_file(&mut inst, &project(), &f, from_pack, &dest);
        (inst, r, dest)
    }

    #[test]
    fn jar_that_says_it_fits_is_placed() {
        let (inst, r, dest) = place("fits", "[1.20.5,)", false);
        r.unwrap();
        assert!(dest.exists());
        assert_eq!(inst.addons.len(), 1);
        assert!(one_jar().fits(&inst.game_version, Loader::NeoForge));
        let _ = std::fs::remove_dir_all(&inst.root);
    }

    #[test]
    fn jar_that_needs_26_is_added_with_a_doubt() {
        let (inst, r, dest) = place("refused", "[26.1,)", false);
        r.unwrap();
        assert!(dest.exists(), "the file is kept");
        assert_eq!(inst.addons[0].doubt, "This file says it needs Minecraft 26.1 or newer");
        let _ = std::fs::remove_dir_all(&inst.root);
    }

    #[test]
    fn jar_with_no_readable_metadata_is_placed() {
        let mut inst = setup("unreadable");
        let f = one_jar();
        let dest = inst.root.join("mods").join(&f.file_name);
        std::fs::write(&dest, b"not a zip").unwrap();
        super::place_file(&mut inst, &project(), &f, false, &dest).unwrap();
        assert_eq!(inst.addons.len(), 1);
        // A jar with no Minecraft range is let through as well.
        let mut inst2 = setup("norange");
        let mut z = std::io::Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut z);
            w.start_file("META-INF/neoforge.mods.toml", zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(b"modLoader=\"javafml\"\nloaderVersion=\"[1,)\"\n[[mods]]\nmodId=\"oges\"\n").unwrap();
            w.finish().unwrap();
        }
        let dest = inst2.root.join("mods").join(&f.file_name);
        std::fs::write(&dest, z.into_inner()).unwrap();
        super::place_file(&mut inst2, &project(), &f, false, &dest).unwrap();
        assert_eq!(inst2.addons.len(), 1);
        let _ = std::fs::remove_dir_all(&inst.root);
        let _ = std::fs::remove_dir_all(&inst2.root);
    }

    #[test]
    fn a_packs_own_file_is_not_second_guessed() {
        let (inst, r, dest) = place("pack", "[26.1,)", true);
        r.unwrap();
        assert!(dest.exists());
        let _ = std::fs::remove_dir_all(&inst.root);
    }

    #[test]
    fn ordinary_file_is_not_read() {
        // Not tagged for 26.x: whatever its metadata says, the site's tags decide.
        let mut inst = setup("ordinary");
        let mut f = one_jar();
        f.game_versions.retain(|v| !v.starts_with("26"));
        let dest = inst.root.join("mods").join(&f.file_name);
        std::fs::write(&dest, jar("[26.1,)")).unwrap();
        super::place_file(&mut inst, &project(), &f, false, &dest).unwrap();
        assert_eq!(inst.addons.len(), 1);
        let _ = std::fs::remove_dir_all(&inst.root);
    }
}

#[cfg(test)]
mod risk_words_tests {
    use super::Risk;

    #[test]
    fn the_review_names_each_group_in_plain_words() {
        assert_eq!(Risk::Patch.name(), "Small fixes");
        assert_eq!(Risk::Patch.note(1), "1 mod · small changes on the version you have");
        assert_eq!(Risk::Major.note(3), "3 mods · new versions: worth a look at what changed");
        assert_eq!(Risk::Pre.note(2), "2 mods · test versions, not marked as releases");
    }
}

#[cfg(test)]
mod stale_offer_tests {
    use super::offer_from_list;
    use crate::{
        cf::File,
        instances::{Instance, PackRef},
    };

    fn file(id: u64, name: &str, date: &str, release_type: u32) -> File {
        File {
            id,
            display_name: name.into(),
            file_name: format!("{name}.zip"),
            file_date: date.into(),
            release_type,
            ..Default::default()
        }
    }

    fn pack_inst(channel: u32) -> Instance {
        let mut inst = Instance { game_version: "1.21.1".into(), ..Default::default() };
        inst.pack = Some(PackRef { project_id: 7, file_id: 85, ..Default::default() });
        inst.settings.release_channel = channel;
        inst
    }

    fn list() -> Vec<File> {
        vec![
            file(87, "8.7", "2026-12-08T10:00:00Z", 1),
            file(86, "8.6", "2026-11-18T10:00:00Z", 1),
            file(85, "8.5", "2026-11-01T10:00:00Z", 1),
        ]
    }

    #[test]
    fn a_kept_pack_offer_moves_to_the_newest_file_in_the_fresh_list() {
        let inst = pack_inst(1);
        let list = list();
        let kept = list[1].clone();
        let o = offer_from_list(&inst, 7, 85, Some(&kept), true, &list).unwrap();
        assert_eq!(o.id, 87);
        // No kept offer at all: the newest file is offered.
        assert_eq!(offer_from_list(&inst, 7, 85, None, true, &list).unwrap().id, 87);
    }

    #[test]
    fn an_offer_already_the_newest_or_outside_the_list_stays() {
        let inst = pack_inst(1);
        let list = list();
        assert_eq!(offer_from_list(&inst, 7, 85, Some(&list[0]), true, &list).unwrap().id, 87);
        let outside = file(90, "9.0", "2026-12-09T10:00:00Z", 1);
        assert_eq!(offer_from_list(&inst, 7, 85, Some(&outside), true, &list).unwrap().id, 90);
        // Already on the newest: nothing to offer, and a stale kept one stays untouched.
        assert!(offer_from_list(&inst, 7, 87, None, true, &list).is_none());
    }

    #[test]
    fn the_release_channel_and_server_packs_are_respected() {
        let mut list = list();
        list.insert(0, file(88, "8.8-beta", "2026-12-09T08:00:00Z", 2));
        let mut server = file(89, "8.7-server", "2026-12-09T09:00:00Z", 1);
        server.is_server_pack = Some(true);
        list.insert(0, server);
        let kept = list[3].clone();
        let o = offer_from_list(&pack_inst(1), 7, 85, Some(&kept), true, &list).unwrap();
        assert_eq!(o.id, 87);
        let o = offer_from_list(&pack_inst(2), 7, 85, Some(&kept), true, &list).unwrap();
        assert_eq!(o.id, 88);
    }

    #[test]
    fn a_locked_mod_keeps_its_offer() {
        let mut inst = pack_inst(1);
        inst.pack = None;
        inst.addons.push(crate::instances::Addon { project_id: 7, file_id: 85, locked: true, ..Default::default() });
        let list = list();
        let kept = list[1].clone();
        assert_eq!(offer_from_list(&inst, 7, 85, Some(&kept), false, &list).unwrap().id, 86);
        inst.addons[0].locked = false;
        assert_eq!(offer_from_list(&inst, 7, 85, Some(&kept), false, &list).unwrap().id, 87);
    }
}

#[cfg(test)]
mod pack_swap_tests {
    //! An update that gives a resource pack or shader a new file name keeps
    //! it on, in the same place; a pack that was off stays off.
    use crate::cf;
    use crate::instances::{Addon, Instance};

    fn setup(tag: &str, class: u32, file: &str, on: bool) -> Instance {
        let root = std::env::temp_dir().join(format!("hopper-pack-swap-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let folder = crate::instances::folder_for_class(class);
        std::fs::create_dir_all(root.join(folder)).unwrap();
        let disk = if on { file.to_string() } else { format!("{file}.disabled") };
        std::fs::write(root.join(folder).join(disk), b"old").unwrap();
        Instance {
            root,
            addons: vec![Addon { project_id: 77, file_id: 1, file_name: file.into(), name: "Fancy".into(), enabled: on, class_id: class, ..Default::default() }],
            ..Default::default()
        }
    }

    fn update(inst: &mut Instance, class: u32, name: &str) {
        let folder = crate::instances::folder_for_class(class);
        let dest = inst.root.join(folder).join(name);
        std::fs::write(&dest, b"new").unwrap();
        let m = cf::Mod { id: 77, name: "Fancy".into(), class_id: Some(class), ..Default::default() };
        let f = cf::File { id: 2, file_name: name.into(), ..Default::default() };
        super::place_file(inst, &m, &f, false, &dest).unwrap();
    }

    fn list(inst: &Instance) -> Vec<String> {
        crate::packs::resourcepack_order(inst)
    }

    #[test]
    fn an_enabled_resource_pack_keeps_its_place() {
        let mut inst = setup("on", cf::CLASS_RESOURCE_PACKS, "Fancy-1.0.zip", true);
        let opts = "version:3955\nresourcePacks:[\"vanilla\",\"file/Other.zip\",\"file/Fancy-1.0.zip\",\"mod_resources\",\"file/Top.zip\"]\nincompatibleResourcePacks:[\"file/Fancy-1.0.zip\"]\n";
        std::fs::write(inst.root.join("options.txt"), opts).unwrap();
        update(&mut inst, cf::CLASS_RESOURCE_PACKS, "Fancy-1.1.zip");
        assert_eq!(list(&inst), ["Top.zip", "Fancy-1.1.zip", "Other.zip"]);
        let t = std::fs::read_to_string(inst.root.join("options.txt")).unwrap();
        assert!(t.contains("incompatibleResourcePacks:[\"file/Fancy-1.1.zip\"]"), "{t}");
        assert!(t.contains("\"mod_resources\""), "{t}");
        assert!(!inst.root.join("resourcepacks/Fancy-1.0.zip").exists());
        assert!(inst.root.join("resourcepacks/Fancy-1.1.zip").exists());
        let _ = std::fs::remove_dir_all(&inst.root);
    }

    #[test]
    fn a_pack_that_was_off_stays_off() {
        let mut inst = setup("off", cf::CLASS_RESOURCE_PACKS, "Fancy-1.0.zip", false);
        let opts = "resourcePacks:[\"vanilla\",\"file/Other.zip\"]\n";
        std::fs::write(inst.root.join("options.txt"), opts).unwrap();
        update(&mut inst, cf::CLASS_RESOURCE_PACKS, "Fancy-1.1.zip");
        assert!(inst.root.join("resourcepacks/Fancy-1.1.zip.disabled").exists());
        assert!(!inst.root.join("resourcepacks/Fancy-1.1.zip").exists());
        assert_eq!(std::fs::read_to_string(inst.root.join("options.txt")).unwrap(), opts, "not switched on");
        let _ = std::fs::remove_dir_all(&inst.root);
    }

    #[test]
    fn a_pack_that_isnt_listed_is_not_switched_on() {
        let mut inst = setup("unlisted", cf::CLASS_RESOURCE_PACKS, "Fancy-1.0.zip", true);
        let opts = "resourcePacks:[\"vanilla\",\"file/Other.zip\"]\n";
        std::fs::write(inst.root.join("options.txt"), opts).unwrap();
        update(&mut inst, cf::CLASS_RESOURCE_PACKS, "Fancy-1.1.zip");
        assert_eq!(std::fs::read_to_string(inst.root.join("options.txt")).unwrap(), opts);
        let _ = std::fs::remove_dir_all(&inst.root);
    }

    #[test]
    fn a_file_with_the_same_name_leaves_options_alone() {
        let mut inst = setup("same", cf::CLASS_RESOURCE_PACKS, "Fancy.zip", true);
        let opts = "resourcePacks:[\"vanilla\",\"file/Fancy.zip\"]\r\nz:1\r\n";
        std::fs::write(inst.root.join("options.txt"), opts).unwrap();
        update(&mut inst, cf::CLASS_RESOURCE_PACKS, "Fancy.zip");
        assert_eq!(std::fs::read_to_string(inst.root.join("options.txt")).unwrap(), opts);
        let _ = std::fs::remove_dir_all(&inst.root);
    }

    #[test]
    fn the_picked_shader_follows() {
        let mut inst = setup("shader", cf::CLASS_SHADERS, "Fancy-1.0.zip", true);
        std::fs::create_dir_all(inst.root.join("config")).unwrap();
        std::fs::write(inst.root.join("config/iris.properties"), "enableShaders=true\nshaderPack=Fancy-1.0.zip\n").unwrap();
        update(&mut inst, cf::CLASS_SHADERS, "Fancy-1.1.zip");
        assert_eq!(crate::instance_ops::active_shader(&inst).as_deref(), Some("Fancy-1.1.zip"));
        let _ = std::fs::remove_dir_all(&inst.root);
    }
}

#[cfg(test)]
mod beta_flag_tests {
    use crate::cf::File;

    #[test]
    fn only_a_beta_newer_than_the_install_and_the_release_on_offer_is_flagged() {
        let file = |id: u64, release_type: u32| File { id, release_type, ..Default::default() };
        let have = crate::file_age::Age::of_id(10);
        let flag = |f: File, offer: Option<File>| super::worth_flagging(&f, &have, offer.as_ref(), "1.21.1");
        let dated = |id: u64, release_type: u32| File { file_date: format!("2026-01-{id:02}T00:00:00Z"), ..file(id, release_type) };
        assert!(flag(file(11, 2), None));
        assert!(!flag(file(9, 2), None), "older than the installed file");
        assert!(!flag(file(11, 3), None), "alphas are not flagged");
        assert!(!flag(file(11, 1), None), "a release is an update, not a flag");
        assert!(flag(dated(13, 2), Some(dated(12, 1))));
        assert!(!flag(dated(11, 2), Some(dated(12, 1))), "the release on offer is newer");
    }

    #[test]
    fn an_installed_beta_waits_for_a_release_unless_the_mod_has_none() {
        assert_eq!(super::update_max(1, 2, true), 1, "releases only until one newer is out");
        assert_eq!(super::update_max(1, 2, false), 2, "a beta-only mod keeps updating");
        assert_eq!(super::update_max(2, 3, true), 2);
        assert_eq!(super::update_max(3, 1, false), 3);
    }
}

#[cfg(test)]
mod no_key_tests {
    use super::*;

    #[test]
    fn only_curseforge_mods_go_unchecked_without_a_key() {
        let cf = Addon { project_id: 324717, ..Default::default() };
        let mr = Addon { project_id: crate::modrinth::num_id("AABBCCDD"), ..Default::default() };
        let loose = Addon::default();
        assert!(unchecked_without_key(&[mr.clone(), cf.clone()], false));
        assert!(!unchecked_without_key(&[mr.clone(), loose], false));
        assert!(!unchecked_without_key(&[mr, cf], true));
    }
}

#[cfg(test)]
mod pulled_tests {
    use super::*;

    /// An update never moves a locked mod along, nor to the file kept out.
    #[test]
    fn locked_mods_are_not_taken_along() {
        use std::io::Write;
        let root = std::env::temp_dir().join(format!("hopper-pulled-{}", std::process::id()));
        fs::create_dir_all(root.join("mods")).unwrap();
        let mut z = zip::ZipWriter::new(fs::File::create(root.join("mods/b-1.jar")).unwrap());
        z.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(br#"{"id":"bee","version":"1"}"#).unwrap();
        z.finish().unwrap();
        let b = Addon { file_name: "b-1.jar".into(), project_id: 2, class_id: cf::CLASS_MODS, enabled: true, ..Default::default() };
        let mut inst = Instance { root: root.clone(), addons: vec![b], ..Default::default() };
        let wanted = HashSet::from(["bee".to_string()]);
        let offer = |_| Some(Update { project_id: 2, name: "B".into(), from: "b-1.jar".into(), file: cf::File { file_name: "b-2.jar".into(), ..Default::default() } });
        let count = |i: &Instance| pulled(i, &wanted, &HashSet::new(), &offer).len();
        assert_eq!(count(&inst), 1);
        inst.addons[0].locked = true;
        assert_eq!(count(&inst), 0);
        inst.addons[0].locked = false;
        inst.addons[0].locked_version = "b-2.jar".into();
        assert_eq!(count(&inst), 0);
        inst.addons[0].locked_version = "b-3.jar".into();
        assert_eq!(count(&inst), 1);
        let _ = fs::remove_dir_all(&root);
    }

    fn fabric_jar(meta: &str) -> Vec<u8> {
        use std::io::Write;
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        z.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(meta.as_bytes()).unwrap();
        z.finish().unwrap().into_inner()
    }

    /// A version picked by hand that another mod can't run with is refused,
    /// saying why; one it can run with goes in.
    #[test]
    fn a_picked_version_is_checked_like_an_update() {
        use std::io::{Read, Write};
        let root = std::env::temp_dir().join(format!("hopper-pick-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("mods")).unwrap();
        fs::write(root.join("mods/a-2.jar"), fabric_jar(r#"{"id":"aaa","version":"2.0.0"}"#)).unwrap();
        fs::write(root.join("mods/b-1.jar"), fabric_jar(r#"{"id":"bbb","version":"1.0.0","depends":{"aaa":">=2.0.0"}}"#)).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut s in listener.incoming().flatten() {
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).unwrap_or(0);
                let v = if String::from_utf8_lossy(&buf[..n]).contains("a-1") { "1.0.0" } else { "2.5.0" };
                let body = fabric_jar(&format!(r#"{{"id":"aaa","version":"{v}"}}"#));
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(&body);
            }
        });
        let addon = |file: &str, id: u64| Addon { file_name: file.into(), name: file.into(), project_id: id, class_id: cf::CLASS_MODS, enabled: true, ..Default::default() };
        let mut inst = Instance { name: "S".into(), root: root.clone(), format: crate::instances::FORMAT, loader: "fabric-0.16.0".into(), game_version: "1.21.1".into(), addons: vec![addon("a-2.jar", 1), addon("b-1.jar", 2)], ..Default::default() };
        inst.save().unwrap();
        let jobs = crate::jobs::Jobs::default();
        let a = inst.addons[0].clone();
        let file = |name: &str| cf::File { file_name: name.into(), download_url: Some(format!("{url}/{name}")), ..Default::default() };
        let err = change_version(&mut inst, &a, file("a-1.jar"), &jobs.start("t")).err().expect("held").to_string();
        assert!(err.contains("not updated, because"), "{err}");
        assert!(root.join("mods/a-2.jar").is_file() && !root.join("mods/a-1.jar").exists());
        let done = change_version(&mut inst, &a, file("a-2.5.jar"), &jobs.start("t")).unwrap();
        assert!(matches!(done, FileInstall::Installed(n) if n == "a-2.5.jar"));
        assert!(root.join("mods/a-2.5.jar").is_file() && !root.join("mods/a-2.jar").exists());
        let _ = fs::remove_dir_all(&root);
    }
}
