//! Undo from an instance's History ([`crate::backups`]): puts a removed,
//! updated or edited file back as it was.
//!
//! A mod jar CurseForge or Modrinth knows comes back by downloading that
//! exact file again (hash-checked) with its old entry (name, on or off).
//! When the site no longer has that file, [`Gone`] says so and lists the
//! versions it does have, to put one of those back instead
//! ([`put_back_as`]). Anything else (unknown jars, configs) comes back from
//! the copy History kept; what's there now goes to History first, so the
//! undo can itself be undone.

use crate::backups::{Ref, Saved};
use crate::cf;
use crate::instances::{Addon, Instance};
use crate::jobs::Job;
use anyhow::Context as _;
use std::fs;
use std::path::{Path, PathBuf};

pub use hopper_crash::modjar::version_of;

/// The file to put back is no longer on its site.
#[derive(Debug, Clone)]
pub struct Gone {
    pub name: String,
    pub version: String,
    /// "CurseForge", "Modrinth", "GitHub" or another link's kind.
    pub site: &'static str,
    /// What the site has for this instance's Minecraft and loader, newest
    /// first.
    pub choices: Vec<cf::File>,
    /// The choice closest to the one removed.
    pub closest: usize,
}

impl std::fmt::Display for Gone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Version {} is no longer on {}", self.version, self.site)
    }
}

impl std::error::Error for Gone {}

/// Undo of a removed jar found the very same file already in place (it was
/// added again since). Nothing is put back and the stale entry is dropped
/// from History: its copy is no longer needed.
#[derive(Debug, Clone)]
pub struct AlreadyThere {
    pub name: String,
}

impl std::fmt::Display for AlreadyThere {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} is already there, so there is nothing to put back.", self.name)
    }
}

impl std::error::Error for AlreadyThere {}

/// The jar that stands where History would put `restore_to` back: that name,
/// on or off.
fn standing(root: &Path, restore_to: &str) -> Option<PathBuf> {
    let on = restore_to.trim_end_matches(".disabled");
    [on.to_string(), format!("{on}.disabled")].into_iter().map(|r| root.join(r)).find(|p| p.is_file())
}

/// Whether two files hold the same bytes (sizes first, so most differing
/// jars never get read).
fn same_bytes(a: &Path, b: &Path) -> std::io::Result<bool> {
    use std::io::Read as _;
    if fs::metadata(a)?.len() != fs::metadata(b)?.len() {
        return Ok(false);
    }
    let (mut a, mut b) = (std::io::BufReader::new(fs::File::open(a)?), std::io::BufReader::new(fs::File::open(b)?));
    let (mut x, mut y) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    loop {
        let n = a.read(&mut x)?;
        if n == 0 {
            return Ok(true);
        }
        b.read_exact(&mut y[..n])?;
        if x[..n] != y[..n] {
            return Ok(false);
        }
    }
}

/// Before a removed jar goes back: a jar that took its place since must not
/// be overwritten without being asked. The same bytes mean there is nothing
/// to do ([`AlreadyThere`]); other bytes stop the undo with nothing changed.
/// An entry that is an update, a switch or a replacement (`now` names what
/// stands there because of it) is meant to swap the file and is left alone.
fn guard_standing(inst: &Instance, f: &Saved) -> anyhow::Result<()> {
    let jar = f.restore_to.to_lowercase().trim_end_matches(".disabled").ends_with(".jar");
    let removal = matches!(f.change, crate::backups::Change::Removed | crate::backups::Change::Replaced) && f.now.is_none();
    if !jar || !removal || !f.path.is_file() {
        return Ok(());
    }
    let Some(there) = standing(&inst.root, &f.restore_to) else { return Ok(()) };
    if same_bytes(&there, &f.path)? {
        forget(f);
        return Err(AlreadyThere { name: leaf(f) }.into());
    }
    anyhow::bail!("A different {} is there now. Remove or rename it first, then undo this.", leaf(f))
}

/// The name the file has where it goes back to ("a.jar"), not the numbered
/// name History may keep it under ("2-a.jar").
fn leaf(f: &Saved) -> String {
    f.restore_to.rsplit('/').next().unwrap_or(&f.restore_to).trim_end_matches(".disabled").to_string()
}

/// What Undo says when the file only the CurseForge website hands out
/// ([`cf::WebsiteOnly`]) has to be downloaded by hand. `picks_up`: Hopper
/// opens the download window and puts it back itself (the desktop app);
/// else the player adds it (a server panel).
pub fn website_message(w: &cf::WebsiteOnly, picks_up: bool) -> String {
    let what = format!("{} {}", w.name, version_of(&w.file_name));
    if picks_up {
        format!("{what} can only be downloaded from the CurseForge website. Download it there and Hopper puts it back.")
    } else if w.url.is_empty() {
        format!("{what} can only be downloaded from the CurseForge website. Download {} there, then add it to the server's mods.", w.file_name)
    } else {
        format!("{what} can only be downloaded from the CurseForge website. Download {} from {}, then add it to the server's mods.", w.file_name, w.url)
    }
}

/// The project and file a website-only note stands for, to put through the
/// same install as the mod page's Files tab: it opens the download window and
/// adds the file when it arrives.
pub fn website_file(r: &Ref) -> anyhow::Result<(cf::Mod, cf::File)> {
    let m = match &r.addon {
        Some(a) => crate::install::addon_as_mod(a),
        None => crate::source::get_mod(r.project_id)?,
    };
    Ok((m, crate::backups::remote_file(r)?))
}

fn site(r: &Ref) -> &'static str {
    crate::backups::site_of_ref(r)
}

/// The update that brought `file_name` (a jar in `mods/`, on or off): the
/// copy History kept of the file it replaced, and when, newest first. The
/// Mods tab's load-problem notice offers "Roll back" with it, which is
/// History's own Undo of that entry. Reads `.hopper-backups`: off the UI
/// thread.
pub fn update_that_brought(root: &Path, file_name: &str) -> Option<(i64, Saved)> {
    brought_by(&crate::backups::list(root), file_name)
}

/// [`update_that_brought`] over History's sets (newest first).
pub fn brought_by(sets: &[crate::backups::Set], file_name: &str) -> Option<(i64, Saved)> {
    let bare = |s: &str| s.trim_end_matches(".disabled").to_ascii_lowercase();
    let want = bare(file_name);
    sets.iter().find_map(|set| {
        set.files
            .iter()
            .find(|f| {
                f.change == crate::backups::Change::Updated
                    && f.record.is_none()
                    && f.restore_to.starts_with("mods/")
                    && f.now.as_deref().is_some_and(|n| bare(n) == want)
            })
            .map(|f| (set.when, f.clone()))
    })
}

type Choices = fn(&Ref) -> anyhow::Result<Vec<cf::File>>;

thread_local! {
    // Tests list a project's files without going online.
    static CHOICES: std::cell::Cell<Option<Choices>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn set_test_choices(f: Choices) {
    CHOICES.with(|h| h.set(Some(f)));
}

/// The files the site has for `r`'s project for this instance, newest first.
pub fn choices(inst: &Instance, r: &Ref) -> anyhow::Result<Vec<cf::File>> {
    if let Some(f) = CHOICES.with(|h| h.get()) {
        return f(r);
    }
    anyhow::ensure!(!cfg!(test), "offline in tests");
    let loader = crate::install::loader_of(inst);
    let mut files = if !r.mr_version.is_empty() && !r.mr_project.is_empty() {
        crate::modrinth::versions(&r.mr_project, &inst.game_version, loader)?
            .iter()
            .map(crate::modrinth::version_to_file)
            .collect()
    } else {
        crate::source::files(r.project_id, &inst.game_version, loader)?
    };
    files.sort_by(|a, b| b.file_date.cmp(&a.file_date));
    Ok(files)
}

/// Which of `files` (newest first) is closest to the one `r` was: the
/// newest not newer than it, else the oldest.
fn closest(r: &Ref, files: &[cf::File]) -> usize {
    let date = r.addon.as_ref().map(|a| a.file_date.as_str()).unwrap_or("");
    if !date.is_empty() {
        if let Some(i) = files.iter().position(|f| f.file_date.as_str() <= date) {
            return i;
        }
        return files.len().saturating_sub(1);
    }
    if r.mr_version.is_empty() && !crate::sources::is_src(r.project_id) {
        // CurseForge file ids grow over time; a GitHub / link file's are hashes.
        if let Some(i) = files.iter().position(|f| f.id <= r.file_id) {
            return i;
        }
    }
    0
}

/// Gets `r`'s exact file to `dest`: from History's copy when it kept one,
/// else downloaded (hash-checked). When the site no longer has it, the
/// error is a [`Gone`]; when only the CurseForge website hands it out, a
/// [`cf::WebsiteOnly`].
fn fetch(inst: &Instance, f: &Saved, r: &Ref, dest: &Path) -> anyhow::Result<()> {
    if f.path.is_file() {
        if fs::rename(&f.path, dest).is_err() {
            fs::copy(&f.path, dest)?;
        }
        return Ok(());
    }
    let (_, fetch) = crate::backups::hooks();
    let Err(e) = fetch(r, dest) else { return Ok(()) };
    let _ = fs::remove_file(dest);
    // Only the CurseForge website has this file (the author turned off
    // downloads elsewhere): not gone, and not a failure to retry. The caller
    // gets the typed error and opens the download window for it.
    if e.downcast_ref::<cf::WebsiteOnly>().is_some() {
        return Err(e);
    }
    // Gone, or just offline? Gone only when the site lists the project's
    // files and this one isn't among them.
    match choices(inst, r) {
        Ok(files) if !files.iter().any(|x| x.id == r.file_id) => {
            let closest = closest(r, &files);
            Err(Gone {
                name: if r.name.is_empty() { r.file_name.clone() } else { r.name.clone() },
                version: version_of(&r.file_name),
                site: site(r),
                choices: files,
                closest,
            }
            .into())
        }
        _ => Err(e.context(format!("downloading {} again from {}", r.file_name, site(r)))),
    }
}

/// Gets the jars `files` need that History only has a note of, side by side,
/// into History: [`undo`] then puts each back from there. One after the other
/// a whole pack update took minutes. Nothing in the instance changes, so a
/// cancel here leaves it as it was. One that fails is asked for again by
/// [`undo`], which says why.
pub fn get_ready(inst: &Instance, files: &[Saved], job: &Job) -> anyhow::Result<()> {
    use crate::modpack::{Counting, Outcome, Staging, parallel};
    let want: Vec<(&Saved, &Ref)> = files
        .iter()
        .flat_map(Saved::targets)
        .filter(|f| f.record.is_none() && !f.path.is_file() && f.restore_to.to_lowercase().trim_end_matches(".disabled").ends_with(".jar"))
        .filter_map(|f| Some((f, f.src.as_ref()?)))
        .collect();
    if want.len() < 2 {
        return Ok(());
    }
    let staging = Staging::new(&inst.root)?;
    let (_, get) = crate::backups::hooks();
    let counting = Counting {
        unit: crate::jobs::Unit::Mods,
        bytes: want.iter().map(|(_, r)| r.size).sum(),
        name: &|(_, r): &(&Saved, &Ref)| r.file_name.clone(),
        outcome: &|got: &Option<u64>| got.map_or(Outcome::Failed, Outcome::Done),
    };
    parallel(&want, job, counting, |i, (f, r)| {
        if job.is_cancelled() {
            return None;
        }
        let tmp = staging.path(i, &r.file_name);
        fs::create_dir_all(tmp.parent()?).ok()?;
        get(r, &tmp).ok()?;
        fs::rename(&tmp, &f.path).ok()?;
        Some(r.size)
    });
    job.check_cancelled()
}

/// The entry `r` had, else one made from what History knows.
fn entry_of(r: &Ref) -> Addon {
    let mut a = r.addon.clone().unwrap_or_else(|| Addon {
        project_id: r.project_id,
        file_id: r.file_id,
        name: if r.name.is_empty() { r.file_name.clone() } else { r.name.clone() },
        enabled: true,
        mr_project: r.mr_project.clone(),
        mr_version: r.mr_version.clone(),
        date_added: crate::time::now_iso(),
        ..Default::default()
    });
    a.file_name = r.file_name.clone();
    a.file_id = r.file_id;
    a
}

/// Undoes one History entry in `inst`; returns where the file went back.
/// The mod's "Only on this PC" mark goes back too, when the change made it
/// or took it off. The caller saves nothing: the instance is saved here.
/// Its row in History stays and turns undone; on a row that is undone this
/// is Redo ([`crate::undone`]).
pub fn undo(inst: &mut Instance, f: &Saved) -> anyhow::Result<PathBuf> {
    let root = inst.root.clone();
    crate::undone::in_place(&root, f, || {
        let mut back = None;
        for t in f.targets() {
            let to = undo_apart(inst, t)?;
            crate::actor::note_switched_back(inst, t);
            back.get_or_insert(to);
        }
        back.context("Nothing is kept to put back.")
    })
}

/// [`undo`] as part of another change (a crash card's "Undo those changes", a
/// failed upload): what it sets aside is that change's, and the entry leaves
/// History.
pub fn undo_apart(inst: &mut Instance, f: &Saved) -> anyhow::Result<PathBuf> {
    with_mark(inst, f, |inst| undo_entry(inst, f))
}

/// Runs `go`, which undoes `f`, with the mod's mark put back as it was before
/// that change ([`Saved::mark`]). The mark is right before the first save, so
/// the group never takes what `go` does for a change to share, and again
/// after it (an entry that goes back can carry the mark to its own key). An
/// Undo that fails leaves the marks alone.
fn with_mark<R>(inst: &mut Instance, f: &Saved, go: impl FnOnce(&mut Instance) -> anyhow::Result<R>) -> anyhow::Result<R> {
    let Some(m) = &f.mark else { return go(inst) };
    let before = inst.only_here.clone();
    let _undo = crate::actor::undoing_entry(&inst.root, f);
    // Kept with what the Undo sets aside: undoing it brings the mark back.
    let project = f.src.as_ref().map_or(0, |r| r.project_id);
    let now = inst.addons.iter().find(|a| crate::groupkey::is_addon(a, &m.key) || (project != 0 && a.project_id == project));
    let (key, file) = now.map_or((m.key.clone(), String::new()), |a| (crate::groupkey::addon_key(a), a.file_name.clone()));
    let was = before.get(&key).cloned();
    crate::actor::mark_was(&inst.root, crate::actor::MarkWas { key, was }, &file);
    crate::onlyhere::put_mark_back(inst, m);
    match go(inst) {
        Ok(done) => {
            crate::onlyhere::put_mark_back(inst, m);
            if inst.only_here != before {
                inst.save()?;
            }
            Ok(done)
        }
        Err(e) => {
            inst.only_here = before;
            Err(e)
        }
    }
}

/// The update toast's Undo: puts back the mods an update replaced (`replaced`:
/// each one's project and its copy in History) and takes out the ones that
/// came only for those (`added`), each as History's own Undo of that entry.
/// Returns how many went back and what didn't, for the player.
pub fn undo_update(inst: &mut Instance, replaced: &[(u64, PathBuf)], added: &[crate::install::Added]) -> (usize, Vec<String>) {
    use crate::backups::Change;
    let entries: Vec<Saved> = crate::backups::history(&inst.root).into_iter().flat_map(|s| s.files).collect();
    let (mut back, mut notes) = (std::collections::HashSet::new(), Vec::new());
    for (project, copy) in replaced {
        let Some(f) = entries.iter().find(|f| f.path == *copy) else {
            notes.push(format!("{}: it isn't in History any more", copy.file_name().unwrap_or_default().to_string_lossy()));
            continue;
        };
        match undo(inst, f) {
            Ok(_) => {
                back.insert(*project);
            }
            Err(e) => notes.push(format!("{}: {e:#}", f.title())),
        }
    }
    // One whose update stays still needs it.
    for a in added.iter().filter(|a| !a.needed_by.is_empty() && a.needed_by.iter().all(|p| back.contains(p))) {
        let Some(f) = entries.iter().find(|f| f.change == Change::Added && f.src.as_ref().is_some_and(|r| r.project_id == a.project_id)) else { continue };
        if let Err(e) = undo(inst, f) {
            notes.push(format!("{}: {e:#}", a.name));
        }
    }
    (back.len(), notes)
}

fn undo_entry(inst: &mut Instance, f: &Saved) -> anyhow::Result<PathBuf> {
    if let Some((did, key)) = &f.record {
        return undo_record(inst, f, *did, key);
    }
    guard_standing(inst, f)?;
    // Putting it back isn't a new change for History to note.
    let _quiet = crate::actor::undoing(&inst.root);
    let dest = inst.root.join(&f.restore_to);
    let jar = f.restore_to.to_lowercase().trim_end_matches(".disabled").ends_with(".jar");
    match (&f.src, jar) {
        (Some(r), true) => {
            let on = !f.restore_to.ends_with(".disabled");
            let tmp = dest.with_file_name(format!("{}.hopper-tmp", r.file_name));
            if let Some(p) = tmp.parent() {
                fs::create_dir_all(p)?;
            }
            fetch(inst, f, r, &tmp)?;
            put_entry(inst, entry_of(r), &tmp, on)?;
            forget(f);
            Ok(dest)
        }
        _ => {
            crate::backups::materialize(&f.path)?;
            let own = if jar { crate::backups::own_entry(f) } else { None };
            // What's there now goes to History, so this undo can be undone.
            let mut swapped = dest.exists();
            if swapped {
                crate::sync::backup_into(&inst.root, &dest)?;
            }
            if let Some(p) = dest.parent() {
                fs::create_dir_all(p)?;
            }
            if fs::rename(&f.path, &dest).is_err() {
                fs::copy(&f.path, &dest)?;
            }
            // A pack that an update replaced and had on: the game's lists
            // name the old file again, in the same place.
            if let (Some(now), Some((folder, was))) = (f.now.as_deref(), f.restore_to.rsplit_once('/')) {
                crate::pack_follow::follow(&inst.root, folder, now, was);
            }
            // A removed pack (or its Paxi copy) whose entry went with it:
            // the entry comes back too, or its row would be a nameless file.
            // So does that of a jar the modpack ships and no site knows.
            let entry = f.src.as_ref().and_then(|r| r.addon.as_ref()).or(own.as_ref());
            if let Some(a) = entry {
                let newer = newer_pack_entry(inst, a, &dest);
                swapped |= newer.is_some();
                if let Some(i) = newer {
                    // Like a mod's Undo: the old file takes the newer one's
                    // place, which goes to History.
                    let new = inst.addons[i].clone();
                    // Under the same name it already went, above.
                    let at = inst.addon_path(&new);
                    if !crate::install::same_path(&at, &dest) {
                        crate::install::move_out(&inst.root, &at, false)?;
                    }
                    crate::pack_follow::follow(&inst.root, a.folder(), &new.file_name, &a.file_name);
                    inst.addons.remove(i);
                }
                if newer.is_some() || entry_goes_back(inst, a, &dest) {
                    inst.addons.push(a.clone());
                    inst.save()?;
                }
            }
            if !swapped {
                // By its entry only when that is this very file: Undo then
                // finds it by mod, else by its path.
                let entry = entry.filter(|a| inst.addon_path(a) == dest && inst.addons.iter().any(|x| x.file_name == a.file_name));
                crate::actor::note_put_back(&inst.root, &dest, entry);
            }
            forget(f);
            Ok(dest)
        }
    }
}

/// Whether `a`, the entry History noted for a file put back at `dest`, goes
/// back in the instance: the file is that entry's own (in its folder, or a
/// pack's copy in another of its places, such as Paxi) and nothing in the
/// instance stands for it now, by file or by project.
fn entry_goes_back(inst: &Instance, a: &Addon, dest: &Path) -> bool {
    let name = dest.file_name().unwrap_or_default().to_string_lossy();
    let file = name.strip_suffix(".disabled").unwrap_or(&name);
    file.eq_ignore_ascii_case(&a.file_name)
        && (a.is_pack_class() || inst.addon_path(a) == dest)
        && !inst
            .addons
            .iter()
            .any(|x| x.file_name.eq_ignore_ascii_case(&a.file_name) || (a.project_id != 0 && x.project_id == a.project_id))
}

/// The entry an update gave the newer file of `a`'s project, when `a` is a
/// resource or shader pack whose old file just went back to its own folder.
/// Many packs keep one file name for every version.
fn newer_pack_entry(inst: &Instance, a: &Addon, dest: &Path) -> Option<usize> {
    let known = a.is_pack_class() && a.project_id != 0 && inst.addon_path(a) == dest;
    let there = inst.addons.iter().any(|x| x.file_name.eq_ignore_ascii_case(&a.file_name) && (x.project_id != a.project_id || x.file_id == a.file_id));
    (known && !there).then(|| inst.addons.iter().position(|x| x.project_id == a.project_id))?
}

/// Undoes a record-only entry: removes a mod that was added (it goes to
/// History like any removal), or switches it back. A mod no longer there
/// only drops the entry.
fn undo_record(inst: &mut Instance, f: &Saved, did: crate::actor::Did, key: &str) -> anyhow::Result<PathBuf> {
    use crate::actor::Did;
    if matches!(did, Did::Moved | Did::Copied) {
        anyhow::bail!("A move or copy of the whole server can't be undone from History.");
    }
    if matches!(did, Did::Restored | Did::BackupRemoved) {
        anyhow::bail!("Backup restores and removals can't be undone from History; the copy is kept under .hopper-backups.");
    }
    if did == Did::Java {
        return undo_java(inst, f, key);
    }
    let _quiet = crate::actor::undoing(&inst.root);
    // A pack in a folder of its own: it goes to History like a removal.
    if key.starts_with(crate::actor::PACK_KEY) {
        let path = inst.root.join(&f.restore_to);
        let off = PathBuf::from(format!("{}.disabled", path.display()));
        if let Some(p) = [path.clone(), off].into_iter().find(|p| p.exists()) {
            crate::sync::backup_into(&inst.root, &p)?;
        }
        if let Some(dir) = f.path.parent() {
            crate::actor::forget_record(dir, key, did);
        }
        return Ok(path);
    }
    let at = inst
        .addons
        .iter()
        .position(|a| crate::groupkey::addon_key(a) == key)
        .or_else(|| inst.addons.iter().position(|a| a.file_name.trim_end_matches(".disabled").eq_ignore_ascii_case(&f.name)));
    match (did, at) {
        (Did::Added, Some(i)) => crate::install::remove(inst, i)?,
        (Did::On, Some(i)) => crate::install::set_enabled(inst, i, false)?,
        (Did::Off, Some(i)) => crate::install::set_enabled(inst, i, true)?,
        (Did::Moved | Did::Copied | Did::Restored | Did::BackupRemoved | Did::Java, _) | (_, None) => {}
    }
    if let Some(dir) = f.path.parent() {
        crate::actor::forget_record(dir, key, did);
    }
    Ok(inst.root.join(&f.restore_to))
}

/// Puts back the Java setting a friend's change replaced ([`Did::Java`]):
/// the arguments, the memory or the Java as they were. Saved as History's
/// Undo, so a group copy that shares the setting shares the undo too.
fn undo_java(inst: &mut Instance, f: &Saved, key: &str) -> anyhow::Result<PathBuf> {
    let did = crate::actor::Did::Java;
    // The value before sits in the record (its entry's file name).
    let dir = f.path.parent().ok_or_else(|| anyhow::anyhow!("This change can't be undone from History."))?;
    let rec = crate::actor::read_records(dir).into_iter().find(|r| r.did == did && r.key == key);
    let before = rec.ok_or_else(|| anyhow::anyhow!("This change is no longer in History."))?.addon.file_name;
    let s = &mut inst.settings;
    let now = match key {
        "java:args" => s.java_args.clone(),
        "java:memory" => crate::jvm_share::Memory::of(if s.memory_auto { 0 } else { s.memory_mb }, &s.java_args).text(),
        _ => s.java_path.clone(),
    };
    match key {
        // This PC's memory and its own arguments stay as they are now.
        "java:args" => s.java_args = crate::jvm_share::take_in(&before, &s.java_args).text,
        "java:memory" => {
            let m = crate::jvm_share::Memory::parse(&before).ok_or_else(|| anyhow::anyhow!("The memory before this change couldn't be read."))?;
            let (mb, args) = m.apply(&s.java_args);
            s.memory_mb = mb;
            s.java_args = args;
            if mb == 0 {
                s.memory_auto = true;
            }
        }
        "java:version" => s.java_path = before,
        _ => anyhow::bail!("This change can't be undone from History."),
    }
    {
        let _undo = crate::actor::undoing(&inst.root);
        inst.save()?;
    }
    crate::actor::forget_record(dir, key, did);
    crate::actor::note_java_back(&inst.root, key, &f.name, &now);
    Ok(inst.root.clone())
}

/// Puts `new` (its file downloaded to `tmp`) in place of whatever file of
/// the same project the instance has now, on or off as `on` says.
fn put_entry(inst: &mut Instance, new: Addon, tmp: &Path, on: bool) -> anyhow::Result<()> {
    let _edit = crate::instances::edit_lock(&inst.root);
    // An old copy that was off, put back while the mod's copy that's on is
    // there: it was removed on its own (the "Old copy" chip), not replaced
    // by an update, so the copy that's on stays and this one goes beside it.
    let beside = !on && !inst.addons.iter().any(|a| a.file_name.eq_ignore_ascii_case(&new.file_name))
        && inst.addons.iter().any(|a| a.project_id == new.project_id && a.enabled);
    // The same project, or the same file tracked from the other site (a
    // note made from a copy can name either): replaced, never doubled.
    let old = if beside {
        None
    } else {
        inst.addons
            .iter()
            .position(|a| a.project_id == new.project_id)
            .or_else(|| inst.addons.iter().position(|a| a.file_name.eq_ignore_ascii_case(&new.file_name)))
            .map(|i| inst.addons.remove(i))
    };
    let mut new = new;
    if old.is_none() {
        new.enabled = on;
    }
    let (pid, file) = (new.project_id, new.file_name.clone());
    // Nothing set aside to show for it: noted as put back, below.
    let back = old.is_none().then(|| new.clone());
    // A mod kept only on this PC stays kept, also under the older file's key.
    let keys = old.as_ref().map(|o| (crate::groupkey::addon_key(o), crate::groupkey::addon_key(&new)));
    if let Err(e) = crate::install::replace_addon(inst, old, new, tmp) {
        let _ = fs::remove_file(tmp);
        return Err(e);
    }
    if let Some((o, n)) = keys {
        crate::onlyhere::rekey(inst, &o, &n);
    }
    if let Some(i) = inst.addons.iter().position(|a| a.project_id == pid && (!beside || a.file_name.eq_ignore_ascii_case(&file)))
        && inst.addons[i].enabled != on
    {
        crate::install::set_enabled(inst, i, on)?;
    }
    inst.save()?;
    if let Some(a) = back {
        crate::actor::note_put_back(&inst.root, &inst.addon_path(&a), Some(&a));
    }
    Ok(())
}

/// Puts `file` (one of [`Gone::choices`]) back for entry `f`, whose own
/// version is gone.
pub fn put_back_as(inst: &mut Instance, f: &Saved, file: &cf::File, job: Option<&Job>) -> anyhow::Result<PathBuf> {
    let root = inst.root.clone();
    let t = f.targets().first().unwrap_or(f);
    crate::undone::in_place(&root, f, || with_mark(inst, t, |inst| put_back_file(inst, t, file, job)))
}

fn put_back_file(inst: &mut Instance, f: &Saved, file: &cf::File, job: Option<&Job>) -> anyhow::Result<PathBuf> {
    let r = f.src.as_ref().ok_or_else(|| anyhow::anyhow!("{}: History doesn't know where it came from", f.name))?;
    let on = !f.restore_to.ends_with(".disabled");
    let mut new = entry_of(r);
    let m = match &r.addon {
        Some(a) => crate::install::addon_as_mod(a),
        None => crate::source::get_mod(r.project_id)?,
    };
    let dest = inst.root.join(&f.restore_to).with_file_name(format!("{}.hopper-tmp", file.file_name));
    let url = cf::download_url(file)?;
    cf::download_checked(&url, &dest, &file.expect(), job, |_| {})?;
    // The picked file, with the old entry's history.
    let fresh = crate::install::addon_from(&m, file, new.from_pack);
    new = Addon { file_id: fresh.file_id, file_name: fresh.file_name, file_date: fresh.file_date, release_type: fresh.release_type, mr_version: fresh.mr_version, mr_sha1: fresh.mr_sha1, requires: fresh.requires, ..new };
    put_entry(inst, new, &dest, on)?;
    forget(f);
    Ok(inst.root.join(&f.restore_to).with_file_name(&file.file_name))
}

/// Drops an entry's file (note or copy) from History once it's undone; an
/// emptied folder goes too.
fn forget(f: &Saved) {
    // "Turned on" is noted twice, as the file set aside and as a record
    // History hides behind it: both go, or the record would surface.
    if f.change == crate::backups::Change::TurnedOn
        && let (Some(dir), Some(a)) = (f.path.parent(), f.src.as_ref().and_then(|r| r.addon.as_ref()))
    {
        crate::actor::forget_record(dir, &crate::groupkey::addon_key(a), crate::actor::Did::On);
    }
    let _ = fs::remove_file(&f.path);
    let _ = fs::remove_file(crate::backups::ref_path(&f.path));
    if let Some(dir) = f.path.parent() {
        crate::backups::drop_if_empty(dir);
    }
}

/// What [`restore_pack`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackRestore {
    /// The record is what it was before the update. `version`: the pack
    /// version it names again (empty when History doesn't know it).
    Restored { version: String },
    /// Another update came after this one: the record stays. `version`: what
    /// it names now (empty when unknown).
    Moved { version: String },
    /// The entry was made before Hopper kept the old record: nothing to put
    /// back.
    Unknown,
}

impl PackRestore {
    /// How Hopper Server tells it (`POST /servers/{id}/mod-backups/undo`).
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            PackRestore::Restored { version } => serde_json::json!({ "state": "restored", "version": version }),
            PackRestore::Moved { version } => serde_json::json!({ "state": "moved", "version": version }),
            PackRestore::Unknown => serde_json::json!({ "state": "unknown" }),
        }
    }

    /// Reads [`PackRestore::to_json`] back; none for a panel that doesn't
    /// say (an older one, or the entry wasn't undone whole).
    pub fn from_json(v: &serde_json::Value) -> Option<PackRestore> {
        let version = v["version"].as_str().unwrap_or_default().to_string();
        match v["state"].as_str()? {
            "restored" => Some(PackRestore::Restored { version }),
            "moved" => Some(PackRestore::Moved { version }),
            _ => None,
        }
    }
}

/// The pack version a record shows to the player.
fn shown_version(p: &crate::instances::PackRef) -> String {
    if !p.version.is_empty() {
        crate::instance_ops::pack_version_or_name(&p.version)
    } else {
        crate::instance_ops::pack_version_label(&p.file_name)
    }
}

/// After Undo all put back everything a pack update changed (mods, configs):
/// also puts back the pack record the update replaced (pack version and
/// file, loader and its version, Minecraft version; a server's pack record
/// and link), so the header names the old version and the update is offered
/// again. Only for the whole entry: one mod put back is no reason to move
/// the pack. When the pack was updated again since (the record no longer
/// names the file `m` went to), nothing is changed. What the undo set aside
/// from `since` (unix seconds) is marked as the update put back, which can
/// itself be undone.
pub fn restore_pack(inst: &mut Instance, m: &crate::backups::PackMark, since: u64) -> anyhow::Result<PackRestore> {
    use crate::backups::{PackBefore, PackMark};
    use crate::server_pack_update as spu;
    let Some(b) = &m.before else { return Ok(PackRestore::Unknown) };
    let root = inst.root.clone();
    let server = b.server.is_some();
    let now = if server { spu::recorded(&root).map_or(0, |r| r.pack_file_id) } else { inst.pack.as_ref().map_or(0, |p| p.file_id) };
    if m.file_id != 0 && now != m.file_id {
        return Ok(PackRestore::Moved { version: inst.pack.as_ref().map(shown_version).unwrap_or_default() });
    }
    // What this undo replaces, to put back if the undo is undone.
    let was = if server { PackBefore::of_server(&root) } else { PackBefore::of_instance(inst) };
    if let Some(p) = &b.pack {
        inst.pack = Some(p.clone());
    }
    if !b.loader.is_empty() {
        inst.loader = b.loader.clone();
    }
    if !b.game_version.is_empty() {
        inst.game_version = b.game_version.clone();
    }
    // A server without a hopper.json has none made for it here.
    if !server || root.join(crate::instances::HOPPER_FILE).is_file() {
        inst.save()?;
    }
    if let Some(mk) = &b.server {
        if *mk == spu::Marker::default() {
            let _ = fs::remove_file(root.join(spu::MARKER));
        } else {
            spu::record(&root, mk)?;
        }
    }
    if let Some(l) = &b.link {
        crate::hosting::pack_link::write(&root, l);
    }
    if !server {
        // Before CurseForge's file: that one takes a copy.
        if !b.manifest.is_empty() {
            fs::write(root.join("manifest.json"), &b.manifest)?;
        }
        // CurseForge's own file names the new version too: told, unless
        // CurseForge is open (Settings has "Update CurseForge" for that).
        if let Err(e) = crate::cf_instance::write_pack(inst) {
            log::warn!("{}: CurseForge's pack version after Undo: {e:#}", inst.name);
        }
        if let Err(e) = crate::cf_instance::write_loader(inst) {
            log::warn!("{}: CurseForge's loader after Undo: {e:#}", inst.name);
        }
        let _ = inst.save();
    }
    // What the update added goes: the files put back are the old version's.
    take_out(&root, &m.came)?;
    if !server {
        // Files the undone update still waited for would land on the old
        // version. The ones you asked for yourself stay.
        let kept: Vec<_> = crate::modpack::pending_downloads(inst).into_iter().filter(|p| p.addon.as_ref().is_some_and(|a| !a.from_pack)).collect();
        crate::modpack::clear_pending(inst)?;
        crate::modpack::add_pending(&root, &kept)?;
        let gone = |a: &crate::instances::Addon| {
            let rel = format!("{}/{}", a.folder(), a.file_name);
            m.came.iter().any(|c| c.trim_end_matches(".disabled").eq_ignore_ascii_case(&rel)) && !inst.addon_path(a).exists()
        };
        let (n, keep) = (inst.addons.len(), inst.addons.iter().filter(|a| !gone(a)).cloned().collect::<Vec<_>>());
        if keep.len() != n {
            inst.addons = keep;
            inst.save()?;
        }
    }
    crate::backups::forget_notes(&root, m);
    // A server's record often names only its server pack's file.
    let version = b.pack.as_ref().map(shown_version).filter(|v| !v.is_empty());
    let version = version.or_else(|| Some(crate::instance_ops::pack_version_or_name(&b.server.as_ref()?.server_pack))).unwrap_or_default();
    let file_id = match &b.server {
        Some(mk) => mk.pack_file_id,
        None => b.pack.as_ref().map_or(0, |p| p.file_id),
    };
    crate::backups::mark_pack(
        &root,
        since,
        &PackMark { name: m.name.clone(), version: version.clone(), before: Some(was), file_id, undone: true, back: Some(!m.goes_back()), of: m.of, reversed: m.of != 0 && !m.reversed, came: m.went.clone(), went: m.came.clone(), swaps: m.swaps.iter().map(|(from, to)| (to.clone(), from.clone())).collect(), stayed: Vec::new() },
    );
    Ok(PackRestore::Restored { version })
}

/// Moves the files a pack update added to History. One that is
/// gone since (a later sync took it) is skipped.
fn take_out(root: &Path, came: &[String]) -> anyhow::Result<()> {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let dir = root.join(crate::sync::BACKUP_DIR).join(stamp.to_string()).join(crate::server_pack_update::HISTORY_DIR);
    for rel in came.iter().filter(|r| crate::configdiff::safe_rel(r)) {
        let (from, to) = (root.join(rel), dir.join(rel));
        if !from.is_file() {
            continue;
        }
        fs::create_dir_all(to.parent().unwrap_or(&dir))?;
        fs::rename(&from, &to)
            .or_else(|_| fs::copy(&from, &to).and_then(|_| fs::remove_file(&from)))
            .with_context(|| format!("taking out {rel}"))?;
    }
    Ok(())
}

/// After Undo all put back the mods a Minecraft change switched: puts the
/// instance's Minecraft version and loader back as they were before it
/// (`m.from`), which the mods are for. Saved as History's Undo, so a group
/// copy's friends follow it like any change of the player's. Nothing
/// changes when the version was changed again since (`Moved`), or when
/// History doesn't know the old one (`Unknown`, marks from before it
/// kept it). What the undo set aside from `since` (unix seconds) is marked
/// as the change put back, which can itself be undone.
pub fn restore_minecraft(inst: &mut Instance, m: &crate::backups::McMark, since: u64) -> anyhow::Result<PackRestore> {
    if !m.can_put_back() {
        return Ok(PackRestore::Unknown);
    }
    if inst.game_version != m.to {
        return Ok(PackRestore::Moved { version: inst.game_version.clone() });
    }
    {
        let _undo = crate::actor::undoing(&inst.root);
        inst.game_version = m.from.clone();
        if !m.from_loader.is_empty() {
            inst.loader = m.from_loader.clone();
        }
        inst.save()?;
    }
    crate::backups::mark_minecraft(&inst.root, since, &m.flipped());
    Ok(PackRestore::Restored { version: m.from.clone() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(name: &str, change: crate::backups::Change, now: Option<&str>) -> Saved {
        Saved {
            path: PathBuf::from(format!("C:/b/{name}")),
            name: name.into(),
            size: 1,
            restore_to: format!("mods/{name}"),
            download: false,
            src: None,
            change,
            now: now.map(str::to_string),
            now_site: "",
            reason: String::new(),
            who: None,
            batch: String::new(),
            via: String::new(),
            put_back: false,
            record: None,
            mark: None,
            row: Default::default(),
        }
    }

    fn set(when: i64, files: Vec<Saved>) -> crate::backups::Set {
        crate::backups::Set { dir: PathBuf::from(format!("C:/b/{when}")), when, files, pack: None, minecraft: None, live: Default::default() }
    }

    /// "Roll back" on the load-problem notice: the newest update that put the
    /// current file in, whether the mod is on or off now.
    #[test]
    fn the_update_that_brought_a_file() {
        use crate::backups::Change;
        let sets = vec![
            set(300, vec![saved("other-1.0.jar", Change::Updated, Some("other-2.0.jar"))]),
            set(200, vec![saved("towers-1.2.3.jar", Change::Updated, Some("towers-1.3.0.jar"))]),
            set(100, vec![saved("towers-1.1.0.jar", Change::Updated, Some("towers-1.3.0.jar"))]),
        ];
        let (when, f) = brought_by(&sets, "towers-1.3.0.jar").unwrap();
        assert_eq!((when, f.name.as_str()), (200, "towers-1.2.3.jar"));
        assert_eq!(brought_by(&sets, "Towers-1.3.0.jar.disabled").unwrap().0, 200);
        // No update brought it: no roll back.
        assert!(brought_by(&sets, "lonely-1.0.jar").is_none());
        // A removal or a switch isn't the update that brought it.
        let sets = vec![
            set(200, vec![saved("towers-1.2.3.jar", Change::Removed, None)]),
            set(100, vec![saved("towers-1.2.jar", Change::Switched, Some("towers-1.3.0.jar"))]),
        ];
        assert!(brought_by(&sets, "towers-1.3.0.jar").is_none());
    }

    /// A data pack isn't in the instance's mod list: History still has its
    /// add, under its own folder, and Undo takes the file out again.
    #[test]
    fn an_added_data_pack_is_in_history_and_undoes() {
        use crate::backups::Change;
        crate::actor::record_in_tests();
        let dir = std::env::temp_dir().join(format!("hopper-undo-pack-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let pack = dir.join("world/datapacks/Terra-1.0.zip");
        fs::create_dir_all(pack.parent().unwrap()).unwrap();
        fs::write(&pack, b"pack").unwrap();
        let m = cf::Mod { id: 5, name: "Terra".into(), ..Default::default() };
        let f = cf::File { id: 9, file_name: "Terra-1.0.zip".into(), ..Default::default() };
        {
            let _row = crate::actor::batch(&dir, crate::actor::Who::panel("sam"));
            crate::actor::note_pack_added(&dir, &pack, &m, &f, cf::CLASS_DATAPACKS);
        }
        let sets = crate::backups::history(&dir);
        let entry = &sets[0].files[0];
        assert_eq!((entry.change, entry.restore_to.as_str()), (Change::Added, "world/datapacks/Terra-1.0.zip"));
        assert_eq!(entry.who.as_ref().unwrap().name, "sam");
        let mut inst = Instance { root: dir.clone(), ..Default::default() };
        undo(&mut inst, entry).unwrap();
        assert!(!pack.exists());
        let after = crate::backups::history(&dir);
        assert!(after.iter().flat_map(|s| &s.files).all(|f| f.record.is_none()), "{after:?}");
        assert!(after.iter().flat_map(|s| &s.files).any(|f| f.restore_to == "world/datapacks/Terra-1.0.zip" && f.path.is_file()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn versions_from_file_names() {
        assert_eq!(version_of("jei-1.21.1-neoforge-19.21.0.247.jar"), "19.21.0.247");
        assert_eq!(version_of("appleskin-neoforge-mc1.21-3.0.9.jar"), "3.0.9");
        assert_eq!(version_of("JadeAddons-1.21.1-NeoForge-6.1.2.jar"), "6.1.2");
        assert_eq!(version_of("effortlessbuilding-4.2.37+neoforge-1.21.1.jar"), "4.2.37");
        assert_eq!(version_of("forgified-fabric-api-0.116.15+2.3.6+1.21.1.jar"), "0.116.15-2.3.6");
        assert_eq!(version_of("create-1.21.1.jar"), "1.21.1");
        assert_eq!(version_of("ExtendedAE-Plus-1.6.3.jar.disabled"), "1.6.3");
        assert_eq!(version_of("Jade_15.10.4.jar"), "15.10.4");
        assert_eq!(version_of("nothing.jar"), "nothing");
    }

    /// Undoing the removal of an old copy left off (TNP-LL8's doubles, 2026-11)
    /// puts it back beside the copy that's on; undoing an update of a mod
    /// that's off still swaps the files.
    #[test]
    fn an_old_copy_goes_back_beside_the_one_on() {
        let dir = std::env::temp_dir().join(format!("hopper-undo-beside-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("mods")).unwrap();
        let addon = |f: &str, on: bool| Addon { file_name: f.into(), project_id: 7, file_id: 1, enabled: on, class_id: cf::CLASS_MODS, ..Default::default() };
        let mut inst = Instance { root: dir.clone(), ..Default::default() };
        fs::write(dir.join("mods/x-2.jar"), b"new").unwrap();
        inst.addons = vec![addon("x-2.jar", true)];
        let tmp = dir.join("mods/x-1.jar.hopper-tmp");
        fs::write(&tmp, b"old").unwrap();
        put_entry(&mut inst, addon("x-1.jar", false), &tmp, false).unwrap();
        assert!(dir.join("mods/x-2.jar").is_file(), "the copy that's on stays");
        assert!(dir.join("mods/x-1.jar.disabled").is_file(), "the old copy is back, off");
        assert_eq!(inst.addons.len(), 2);

        // Both off: an update of a turned-off mod being undone.
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("mods")).unwrap();
        fs::write(dir.join("mods/x-2.jar.disabled"), b"new").unwrap();
        inst.addons = vec![addon("x-2.jar", false)];
        fs::write(&tmp, b"old").unwrap();
        put_entry(&mut inst, addon("x-1.jar", false), &tmp, false).unwrap();
        assert!(!dir.join("mods/x-2.jar.disabled").exists());
        assert!(dir.join("mods/x-1.jar.disabled").is_file());
        assert_eq!(inst.addons.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A server folder whose `mods/a.jar` ("old") was removed to History.
    fn removed_jar(tag: &str) -> (Instance, PathBuf) {
        let dir = std::env::temp_dir().join(format!("hopper-undo-standing-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("mods")).unwrap();
        let jar = dir.join("mods/a.jar");
        fs::write(&jar, "old").unwrap();
        crate::sync::backup_into(&dir, &jar).unwrap().unwrap();
        (Instance { name: "s".into(), root: dir.clone(), ..Default::default() }, jar)
    }

    fn first(inst: &Instance) -> Saved {
        crate::backups::list(&inst.root).remove(0).files.remove(0)
    }

    /// A jar removed and then uploaded again as the very same file: Undo
    /// has nothing to put back and says so; the stale entry goes.
    #[test]
    fn undo_of_a_removal_finds_the_same_jar_already_there() {
        let (mut inst, jar) = removed_jar("same");
        fs::write(&jar, "old").unwrap();
        let f = first(&inst);
        let e = undo(&mut inst, &f).unwrap_err();
        assert_eq!(e.downcast_ref::<AlreadyThere>().map(|a| a.name.as_str()), Some("a.jar"));
        assert_eq!(fs::read_to_string(&jar).unwrap(), "old");
        assert!(crate::backups::list(&inst.root).is_empty(), "the stale entry is dropped");
        let _ = fs::remove_dir_all(&inst.root);
    }

    /// A different jar of that name took its place: it is not overwritten,
    /// nothing is set aside, and the entry stays for later.
    #[test]
    fn undo_of_a_removal_never_overwrites_a_different_jar() {
        let (mut inst, jar) = removed_jar("different");
        fs::write(&jar, "newer bytes").unwrap();
        let f = first(&inst);
        let e = undo(&mut inst, &f).unwrap_err();
        assert!(e.downcast_ref::<AlreadyThere>().is_none());
        assert!(e.to_string().contains("different a.jar"), "{e}");
        assert_eq!(fs::read_to_string(&jar).unwrap(), "newer bytes");
        assert_eq!(crate::backups::list(&inst.root).len(), 1);
        assert_eq!(fs::read_dir(inst.root.join(crate::sync::BACKUP_DIR)).unwrap().count(), 1, "nothing new set aside");
        // The twin that is turned off counts as standing there too.
        fs::rename(&jar, inst.root.join("mods/a.jar.disabled")).unwrap();
        let f = first(&inst);
        let e = undo(&mut inst, &f).unwrap_err();
        assert!(e.to_string().contains("different a.jar"), "{e}");
        assert!(!jar.exists());
        let _ = fs::remove_dir_all(&inst.root);
    }

    /// A replacement under the same name is meant to swap the file: its Undo
    /// puts the old jar back and sets the new one aside.
    #[test]
    fn undo_of_a_replacement_swaps_the_jar_back() {
        let (mut inst, jar) = removed_jar("replaced");
        fs::write(&jar, "new").unwrap();
        crate::backups::note_replaced(&first(&inst), "a.jar");
        let f = first(&inst);
        assert_eq!((f.change, f.now.as_deref()), (crate::backups::Change::Replaced, Some("a.jar")));
        undo(&mut inst, &f).unwrap();
        assert_eq!(fs::read_to_string(&jar).unwrap(), "old");
        let kept: Vec<String> = crate::backups::list(&inst.root).into_iter().flat_map(|s| s.files).map(|f| fs::read_to_string(f.path).unwrap()).collect();
        assert_eq!(kept, ["new"], "the jar that was swapped out is in History");
        let _ = fs::remove_dir_all(&inst.root);
    }

    fn file(id: u64, date: &str) -> cf::File {
        cf::File { id, file_date: date.into(), ..Default::default() }
    }

    fn pack_ref(file_id: u64, version: &str) -> crate::instances::PackRef {
        crate::instances::PackRef { project_id: 77, file_id, name: "TNP Limitless 8".into(), version: version.into(), ..Default::default() }
    }

    /// An instance on pack version 1.81.0 (file 200) that was on 1.80.0
    /// (file 100) before the update, with the mark the update left.
    fn updated_instance(tag: &str) -> (Instance, crate::backups::PackMark, PathBuf) {
        use crate::backups::{PackBefore, PackMark};
        let dir = std::env::temp_dir().join(format!("hopper-undo-pack-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        // One set-aside config, so there is a History folder to mark.
        let cfg = dir.join(crate::sync::BACKUP_DIR).join("5000").join("config");
        fs::create_dir_all(&cfg).unwrap();
        fs::write(cfg.join("a.toml"), "x").unwrap();
        let mut inst = Instance {
            name: "TNP".into(),
            root: dir.clone(),
            game_version: "1.21.1".into(),
            loader: "neoforge-21.1.256".into(),
            pack: Some(pack_ref(100, "1.80.0")),
            ..Default::default()
        };
        fs::write(dir.join("manifest.json"), "old list").unwrap();
        let before = PackBefore::of_instance(&inst);
        fs::write(dir.join("manifest.json"), "new list").unwrap();
        inst.pack = Some(pack_ref(200, "1.81.0"));
        inst.loader = "neoforge-21.1.300".into();
        inst.game_version = "1.21.4".into();
        inst.save().unwrap();
        let mark = PackMark { before: Some(before), file_id: 200, ..PackMark::new("TNP Limitless 8".into(), "1.81.0".into()) };
        (inst, mark, dir)
    }

    /// Undo all on a Minecraft change puts the version and loader back
    /// with the mods, as History's Undo (a group copy's friends follow it);
    /// its own row then reads as the change put back, and its Undo all goes
    /// forward again.
    #[test]
    fn undo_all_of_a_minecraft_change_puts_the_version_back() {
        use crate::backups::McMark;
        use crate::synccore::{Key, Value, Why, local};
        crate::actor::record_in_tests();
        let dir = std::env::temp_dir().join(format!("hopper-undo-mc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let aside = dir.join(crate::sync::BACKUP_DIR).join("5000");
        fs::create_dir_all(&aside).unwrap();
        fs::write(aside.join("a-1.jar"), "a").unwrap();
        let mut inst = Instance { name: "T".into(), root: dir.clone(), game_version: "1.21.4".into(), loader: "neoforge-21.4.90".into(), ..Default::default() };
        inst.save().unwrap();
        local::watch(&dir);
        let mark = McMark { to: "1.21.4".into(), to_loader: "neoforge-21.4.90".into(), from: "1.21.1".into(), from_loader: "neoforge-21.1.200".into(), ..Default::default() };
        assert_eq!(restore_minecraft(&mut inst, &mark, 5000).unwrap(), PackRestore::Restored { version: "1.21.1".into() });
        let now = crate::instances::load(&dir).unwrap();
        assert_eq!((now.game_version.as_str(), now.loader.as_str()), ("1.21.1", "neoforge-21.1.200"));
        // The friends get it as the player's undo.
        let edits = local::take(&dir);
        let mut got: Vec<(Key, Value, Why)> = edits.into_iter().map(|e| (e.key, e.now, e.why)).collect();
        got.sort_by_key(|(k, ..)| format!("{k:?}"));
        assert_eq!(
            got,
            vec![
                (Key::Game, Value::Text("1.21.1".into()), Why::undo_of_last()),
                (Key::Loader, Value::Text("neoforge-21.1.200".into()), Why::undo_of_last()),
            ]
        );
        // The row reads as the change put back; its Undo all moves on again.
        let put = crate::backups::list(&dir)[0].minecraft.clone().unwrap();
        assert_eq!(put, mark.flipped());
        assert!(put.undone);
        let mut inst = crate::instances::load(&dir).unwrap();
        assert_eq!(restore_minecraft(&mut inst, &put, 5000).unwrap(), PackRestore::Restored { version: "1.21.4".into() });
        let now = crate::instances::load(&dir).unwrap();
        assert_eq!((now.game_version.as_str(), now.loader.as_str()), ("1.21.4", "neoforge-21.4.90"));
        assert!(!crate::backups::list(&dir)[0].minecraft.clone().unwrap().undone);
        // Changed again since: the version stays.
        let later = McMark { to: "1.21.5".into(), ..mark.clone() };
        let mut inst = crate::instances::load(&dir).unwrap();
        assert_eq!(restore_minecraft(&mut inst, &later, 5000).unwrap(), PackRestore::Moved { version: "1.21.4".into() });
        // A mark from before Hopper kept the old version: nothing to put back.
        let old = McMark { to: "1.21.4".into(), ..Default::default() };
        assert_eq!(restore_minecraft(&mut inst, &old, 5000).unwrap(), PackRestore::Unknown);
        assert_eq!(crate::instances::load(&dir).unwrap().game_version, "1.21.4");
        local::unwatch(&dir);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A Minecraft change's turned-off mod is noted when Undo all turns it
    /// on again, in one row with the rest: redo turns it off again, or it
    /// stayed on for a version it wasn't made for.
    #[test]
    fn a_put_back_notes_the_mods_it_switched_on_again() {
        use crate::actor::{Who, batch};
        use crate::backups::Change;
        crate::actor::record_in_tests();
        let dir = std::env::temp_dir().join(format!("hopper-undo-mc-on-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("mods")).unwrap();
        fs::write(dir.join("mods/create.jar"), "jar").unwrap();
        let addon = crate::instances::Addon { project_id: 7, file_id: 9, file_name: "create.jar".into(), name: "Create".into(), enabled: true, ..Default::default() };
        let mut inst = Instance { name: "T".into(), root: dir.clone(), game_version: "1.21.4".into(), addons: vec![addon], ..Default::default() };
        inst.save().unwrap();
        {
            let _row = batch(&dir, Who::you());
            crate::install::set_enabled(&mut inst, 0, false).unwrap();
        }
        let off = |root: &Path| crate::backups::history(root).into_iter().flat_map(|s| s.files).collect::<Vec<_>>();
        // Undo all of it, then of the row that leaves (redo), then again.
        for (on, label) in [(true, Change::TurnedOn), (false, Change::TurnedOff), (true, Change::TurnedOn)] {
            let was = off(&dir);
            let _row = batch(&dir, Who::you());
            for f in &was {
                undo(&mut inst, f).unwrap();
            }
            assert_eq!(crate::instances::load(&dir).unwrap().addons[0].enabled, on);
            let now = off(&dir);
            assert_eq!(now.iter().map(|f| f.change).collect::<Vec<_>>(), vec![label]);
            assert!(!now[0].batch.is_empty());
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_all_puts_the_pack_record_back() {
        let (mut inst, mark, dir) = updated_instance("back");
        let r = restore_pack(&mut inst, &mark, 5000).unwrap();
        assert_eq!(r, PackRestore::Restored { version: "1.80.0".into() });
        // On disk, not only in memory: the header and the update offer read it.
        let now = crate::instances::load(&dir).unwrap();
        let p = now.pack.unwrap();
        assert_eq!((p.file_id, p.version.as_str(), p.project_id), (100, "1.80.0", 77));
        assert_eq!(now.loader, "neoforge-21.1.256");
        assert_eq!(now.game_version, "1.21.1");
        let list = || fs::read_to_string(dir.join("manifest.json")).unwrap();
        assert_eq!(list(), "old list");
        // What the undo set aside reads as the update put back, and undoing
        // that moves the pack on again.
        let sets = crate::backups::list(&dir);
        let put = sets[0].pack.clone().unwrap();
        assert!(put.undone && put.goes_back());
        assert_eq!((put.version.as_str(), put.file_id), ("1.80.0", 100));
        let mut inst = crate::instances::load(&dir).unwrap();
        assert_eq!(restore_pack(&mut inst, &put, 5000).unwrap(), PackRestore::Restored { version: "1.81.0".into() });
        let now = crate::instances::load(&dir).unwrap();
        assert_eq!((now.pack.unwrap().file_id, now.loader.as_str(), now.game_version.as_str()), (200, "neoforge-21.1.300", "1.21.4"));
        assert_eq!(list(), "new list");
        // Undoing a rollback goes forward: never "Rolled back pack".
        let redo = crate::backups::list(&dir).into_iter().filter_map(|s| s.pack).find(|p| p.file_id == 200).unwrap();
        assert!(redo.undone && !redo.goes_back());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pack_updated_again_is_left_alone() {
        let (mut inst, mark, dir) = updated_instance("moved");
        inst.pack = Some(pack_ref(300, "1.82.0"));
        inst.save().unwrap();
        let r = restore_pack(&mut inst, &mark, 5000).unwrap();
        assert_eq!(r, PackRestore::Moved { version: "1.82.0".into() });
        let now = crate::instances::load(&dir).unwrap();
        assert_eq!(now.pack.unwrap().file_id, 300);
        assert_eq!(now.loader, "neoforge-21.1.300");
        // Nothing was marked as put back.
        assert!(crate::backups::list(&dir)[0].pack.is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_mark_from_before_the_record_was_kept_changes_nothing() {
        let (mut inst, mut mark, dir) = updated_instance("old");
        mark.before = None;
        assert_eq!(restore_pack(&mut inst, &mark, 5000).unwrap(), PackRestore::Unknown);
        assert_eq!(crate::instances::load(&dir).unwrap().pack.unwrap().file_id, 200);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_server_gets_its_pack_record_and_link_back() {
        use crate::backups::{PackBefore, PackMark};
        use crate::hosting::pack_link::{self, PackLink};
        use crate::server_pack_update as spu;
        let dir = std::env::temp_dir().join(format!("hopper-undo-pack-server-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cfg = dir.join(crate::sync::BACKUP_DIR).join("5000").join("config");
        fs::create_dir_all(&cfg).unwrap();
        fs::write(cfg.join("a.toml"), "x").unwrap();
        let link = |f: &str| PackLink { source: "curseforge".into(), project: "77".into(), file: f.into() };
        let marker = |pack: u64| spu::Marker { project_id: 77, pack_file_id: pack, server_pack_file_id: pack + 1, server_pack: "server.zip".into() };
        spu::record(&dir, &marker(100)).unwrap();
        pack_link::write(&dir, &link("100"));
        let before = PackBefore::of_server(&dir);
        spu::record(&dir, &marker(200)).unwrap();
        pack_link::write(&dir, &link("200"));
        let mark = PackMark { before: Some(before), file_id: 200, ..PackMark::new("TNP".into(), "1.81.0".into()) };
        let mut inst = Instance { name: "TNP".into(), root: dir.clone(), ..Default::default() };
        restore_pack(&mut inst, &mark, 5000).unwrap();
        assert_eq!(spu::recorded(&dir), Some(marker(100)));
        assert_eq!(pack_link::read(&dir), Some(link("100")));
        // The server had no hopper.json and none is made for it.
        assert!(!dir.join(crate::instances::HOPPER_FILE).exists());

        // A server that had no pack record: it is gone again.
        let blank = PackBefore { server: Some(spu::Marker::default()), ..Default::default() };
        spu::record(&dir, &marker(200)).unwrap();
        let mark = PackMark { before: Some(blank), file_id: 200, ..PackMark::new("TNP".into(), "1.81.0".into()) };
        restore_pack(&mut inst, &mark, 5000).unwrap();
        assert!(spu::recorded(&dir).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn closest_is_the_newest_not_newer() {
        let files = [file(30, "2026-03"), file(20, "2026-02"), file(10, "2026-01")];
        let mut r = Ref { project_id: 1, file_id: 25, file_name: "a.jar".into(), sha1: String::new(), size: 0, mr_version: String::new(), mr_project: String::new(), name: String::new(), addon: None };
        // No date: by file id.
        assert_eq!(closest(&r, &files), 1);
        r.addon = Some(Addon { file_date: "2026-02-15".into(), ..Default::default() });
        assert_eq!(closest(&r, &files), 1);
        r.addon = Some(Addon { file_date: "2025-12".into(), ..Default::default() });
        assert_eq!(closest(&r, &files), 2);
    }

    /// An instance with one tracked resource pack, `p.zip`, in its own
    /// folder and in Paxi's.
    fn pack_instance(tag: &str) -> Instance {
        let dir = std::env::temp_dir().join(format!("hopper-undo-rp-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for d in ["resourcepacks", "config/paxi/resourcepacks", "mods"] {
            fs::create_dir_all(dir.join(d)).unwrap();
            fs::write(dir.join(d).join(if d == "mods" { "m.jar" } else { "p.zip" }), d).unwrap();
        }
        let a = |f: &str, pid: u64, class_id: u32| Addon {
            file_name: f.into(),
            project_id: pid,
            file_id: pid * 10,
            name: format!("Name {pid}"),
            author: "Someone".into(),
            date_added: "2026-09-07T08:52:31Z".into(),
            enabled: true,
            class_id,
            ..Default::default()
        };
        let inst = Instance { name: "rp".into(), root: dir, addons: vec![a("m.jar", 1, cf::CLASS_MODS), a("p.zip", 5, cf::CLASS_RESOURCE_PACKS)], ..Default::default() };
        inst.save().unwrap();
        inst
    }

    /// History's entry that puts back `rel` (relative to the instance).
    fn saved_for(inst: &Instance, rel: &str) -> Saved {
        crate::backups::list(&inst.root).into_iter().flat_map(|s| s.files).find(|f| f.restore_to == rel).unwrap()
    }

    /// A pack removed with its row (the Packs tab's Remove: Paxi's copy set
    /// aside first, then the instance's with its entry) comes back from
    /// History as the same row, whichever copy goes back first, and once.
    #[test]
    fn a_removed_pack_comes_back_with_its_entry() {
        let mut inst = pack_instance("removed");
        let paxi = inst.root.join("config/paxi/resourcepacks/p.zip");
        crate::sync::backup_into(&inst.root, &paxi).unwrap().unwrap();
        crate::install::remove_many(&mut inst, &["p.zip".to_string()], &mut Vec::new()).unwrap();
        assert!(inst.addon_by_file("p.zip").is_none());

        // History names it from the entry, for both copies.
        let own = saved_for(&inst, "resourcepacks/p.zip");
        assert_eq!(own.src.as_ref().and_then(|r| r.addon.as_ref()).map(|a| a.name.as_str()), Some("Name 5"));
        let copy = saved_for(&inst, "config/paxi/resourcepacks/p.zip");
        assert!(copy.src.is_some());

        // Paxi's copy first: the row is back whole.
        undo(&mut inst, &copy).unwrap();
        assert!(paxi.is_file());
        let a = inst.addon_by_file("p.zip").expect("the entry is back");
        assert_eq!((a.name.as_str(), a.author.as_str(), a.project_id, a.date_added.as_str()), ("Name 5", "Someone", 5, "2026-09-07T08:52:31Z"));
        assert!(crate::instances::load(&inst.root).unwrap().addon_by_file("p.zip").is_some(), "and saved");
        // Then the instance's own: the file, no second entry.
        let own = saved_for(&inst, "resourcepacks/p.zip");
        undo(&mut inst, &own).unwrap();
        assert!(inst.root.join("resourcepacks/p.zip").is_file());
        assert_eq!(inst.addons.iter().filter(|a| a.project_id == 5).count(), 1);
        let _ = fs::remove_dir_all(&inst.root);
    }

    /// An update's Undo puts the old zip back in place of the newer one, file
    /// and entry, and that can be undone too. A config never carries one.
    #[test]
    fn a_pack_entry_never_doubles_and_configs_have_none() {
        let mut inst = pack_instance("updated");
        let old = inst.root.join("resourcepacks/p.zip");
        crate::sync::backup_into(&inst.root, &old).unwrap().unwrap();
        // The update's new file has the entry now.
        inst.addons[1].file_name = "p-2.zip".into();
        fs::write(inst.root.join("resourcepacks/p-2.zip"), "new").unwrap();
        inst.save().unwrap();
        let own = saved_for(&inst, "resourcepacks/p.zip");
        undo(&mut inst, &own).unwrap();
        let names = |inst: &Instance| inst.addons.iter().filter(|a| a.project_id == 5).map(|a| a.file_name.clone()).collect::<Vec<_>>();
        let newer = inst.root.join("resourcepacks/p-2.zip");
        assert!(old.is_file() && !newer.exists());
        assert_eq!(names(&inst), ["p.zip"]);
        let back = saved_for(&inst, "resourcepacks/p-2.zip");
        undo(&mut inst, &back).unwrap();
        assert!(newer.is_file() && !old.exists());
        assert_eq!(names(&inst), ["p-2.zip"]);

        // Fabulously Optimized's packs keep one name for every version: the
        // old one was overwritten and Undo left the newer in place.
        let (zip, tmp) = (newer, inst.root.join("dl"));
        let at = inst.addons.iter().position(|a| a.project_id == 5).unwrap();
        inst.addons[at].file_id = 100;
        inst.save().unwrap();
        let before = fs::read(&zip).unwrap();
        fs::write(&tmp, "newest").unwrap();
        let old = inst.addons.remove(at);
        crate::install::replace_addon(&mut inst, Some(old.clone()), Addon { file_id: 200, ..old }, &tmp).unwrap();
        inst.save().unwrap();
        assert_eq!(fs::read(&zip).unwrap(), b"newest");
        let file_of = |inst: &Instance| inst.addons.iter().filter(|a| a.project_id == 5).map(|a| a.file_id).collect::<Vec<_>>();
        for (bytes, id) in [(before.as_slice(), 100), (b"newest", 200)] {
            let was = saved_for(&inst, "resourcepacks/p-2.zip");
            undo(&mut inst, &was).unwrap();
            assert_eq!((fs::read(&zip).unwrap().as_slice(), file_of(&inst)), (bytes, vec![id]));
        }

        fs::create_dir_all(inst.root.join("config")).unwrap();
        let cfg = inst.root.join("config/p.zip.toml");
        fs::write(&cfg, "x").unwrap();
        assert!(crate::backups::ids_for(&inst.root, &cfg).is_none());
        let _ = fs::remove_dir_all(&inst.root);
    }
}
