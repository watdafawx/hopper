//! Whole-instance actions: duplicate, delete, repair, worlds, screenshots,
//! and checking a pack for a newer version.

use crate::cf;
use crate::instances::{Instance, PackRef};
use crate::jobs::Job;
use anyhow::Context;
use std::fs;
use std::path::{Path, PathBuf};

/// Copies an instance folder to a new one named "<name> (copy)".
pub fn duplicate(inst: &Instance, job: &Job) -> anyhow::Result<PathBuf> {
    let parent = inst
        .root
        .parent()
        .context("instance has no parent folder")?;
    copy_to(inst, parent, &format!("{} (copy)", inst.name), job)
}

/// Copies another launcher's instance into Hopper's instances folder, as an
/// instance of Hopper's own.
pub fn copy_into(inst: &Instance, instances_root: &Path, job: &Job) -> anyhow::Result<PathBuf> {
    copy_to(inst, instances_root, &inst.name, job)
}

fn copy_to(inst: &Instance, parent: &Path, name: &str, job: &Job) -> anyhow::Result<PathBuf> {
    let name = name.to_string();
    let mut dest = parent.join(Instance::folder_name(&name));
    let mut n = 2;
    while dest.exists() {
        dest = parent.join(Instance::folder_name(&format!("{name} ({n})")));
        n += 1;
    }
    let files = walk(&inst.root);
    for (i, f) in files.iter().enumerate() {
        let rel = f.strip_prefix(&inst.root)?;
        // Backups and caches are per instance; don't carry them over.
        if rel.starts_with(crate::sync::BACKUP_DIR)
            || rel.starts_with("cache")
            || rel.starts_with("logs")
            // Another save's, gone in a moment and not readable.
            || rel == Path::new(crate::instances::SAVE_LOCK)
        {
            continue;
        }
        let out = dest.join(rel);
        fs::create_dir_all(out.parent().unwrap_or(&dest))?;
        fs::copy(f, &out).with_context(|| format!("copying {}", f.display()))?;
        if i % 50 == 0 {
            job.progress(i, files.len());
            job.detail(format!("Copied {i} of {} files", files.len()));
        }
    }
    // A copy of another launcher's instance has no Hopper file yet when it
    // was never saved; write the original's.
    if !dest.join(crate::instances::HOPPER_FILE).exists() {
        let mut own = inst.clone();
        own.root = dest.clone();
        own.save()?;
    }
    let mut copy = crate::instances::load(&dest).context("the copy is not a readable instance")?;
    copy.name = name;
    copy.source.clear();
    // An icon kept in the original's folder is now the copy's own file.
    if let Some(rel) = copy.icon.as_ref().and_then(|i| Path::new(i).strip_prefix(&inst.root).ok()) {
        copy.icon = Some(dest.join(rel).to_string_lossy().into_owned());
    }
    // A copy is another instance: shares and follows keep the original.
    copy.id = crate::instances::new_id();
    copy.save()?;
    Ok(dest)
}

/// Where a deleted instance went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeleteOutcome {
    /// In Recently deleted, beside it on its own drive (this entry), for
    /// [`crate::recently_deleted::KEEP_DAYS`] days.
    RecentlyDeleted(PathBuf),
    /// Gone for good ("Delete for good now").
    Deleted,
}

/// Folder older builds moved deleted things on network drives to; the
/// Library still skips it.
pub const HOPPER_TRASH: &str = ".hopper-trash";

/// Moves the instance folder to Recently deleted.
pub fn delete(inst: &Instance) -> anyhow::Result<()> {
    delete_instance(inst, false, None).map(|_| ())
}

/// [`delete`], saying where the folder went so the UI can word it.
/// `permanent` deletes it for good instead. `settings` (what Hopper's
/// settings held for it: its group, paired servers) waits with it, to be
/// put back on restore.
pub fn delete_instance(inst: &Instance, permanent: bool, settings: Option<serde_json::Value>) -> anyhow::Result<DeleteOutcome> {
    if permanent {
        remove_for_good(&inst.root)?;
        return Ok(DeleteOutcome::Deleted);
    }
    use crate::recently_deleted as rd;
    let meta = rd::Meta::new(rd::Kind::Instance, &inst.name, &inst.root).settings(settings);
    let e = rd::move_in(&inst.root, &rd::places_for(&inst.root), meta)?;
    Ok(DeleteOutcome::RecentlyDeleted(e.dir))
}

/// Deletes a file or folder outright, without the Recycle Bin. Read-only
/// files (git packs, some mods) are made writable first, or Windows refuses.
pub fn remove_for_good(path: &Path) -> anyhow::Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let r = if meta.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) };
    if r.is_err() {
        clear_readonly(path);
        if meta.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) }
            .with_context(|| format!("deleting {}", path.display()))?;
    }
    Ok(())
}

#[allow(clippy::permissions_set_readonly_false)]
fn clear_readonly(path: &Path) {
    let Ok(m) = fs::symlink_metadata(path) else {
        return;
    };
    let mut perm = m.permissions();
    if perm.readonly() {
        perm.set_readonly(false);
        let _ = fs::set_permissions(path, perm);
    }
    if m.is_dir() {
        for e in fs::read_dir(path).into_iter().flatten().flatten() {
            clear_readonly(&e.path());
        }
    }
}

/// Whether `path` is on a network drive (a mapped drive or a UNC path).
/// The Recycle Bin doesn't cover those.
#[cfg(windows)]
pub fn is_remote_drive(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Component, Prefix};
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let root = match abs.components().next() {
        Some(Component::Prefix(p)) => match p.kind() {
            Prefix::UNC(..) | Prefix::VerbatimUNC(..) => return true,
            Prefix::Disk(d) | Prefix::VerbatimDisk(d) => format!("{}:\\", d as char),
            _ => return false,
        },
        _ => return false,
    };
    let wide: Vec<u16> = std::ffi::OsStr::new(&root)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call.
    let kind = unsafe {
        windows::Win32::Storage::FileSystem::GetDriveTypeW(windows::core::PCWSTR(wide.as_ptr()))
    };
    // DRIVE_REMOTE (in WindowsProgramming, not worth another feature).
    kind == 4
}

#[cfg(not(windows))]
pub fn is_remote_drive(_path: &Path) -> bool {
    false
}

/// Re-downloads tracked files that are missing from disk, and puts back
/// the jars the modpack itself ships that are gone.
pub fn repair(inst: &Instance, job: &Job) -> anyhow::Result<usize> {
    // First, so a jar put back from the pack isn't also looked for on
    // CurseForge (an override jar can be matched to someone else's upload).
    let mut fixed = crate::modpack::restore_shipped_jars(&inst.root, job).unwrap_or_else(|e| {
        job.note(format!("Couldn't put back the modpack's own mods: {e:#}"));
        0
    });
    let missing: Vec<&crate::instances::Addon> = inst
        .addons
        .iter()
        .filter(|a| a.project_id != 0 && !inst.addon_path(a).exists())
        .collect();
    // Modrinth files come straight from their version.
    for a in missing.iter().filter(|a| !a.mr_version.is_empty()) {
        job.detail(format!("Downloading {}", a.file_name));
        let v = crate::modrinth::version(&a.mr_version)?;
        if let Some(url) = crate::modrinth::version_to_file(&v).download_url {
            cf::download(&url, &inst.addon_path(a), |_| {})?;
            fixed += 1;
        }
    }
    let missing: Vec<&crate::instances::Addon> = missing
        .into_iter()
        .filter(|a| a.mr_version.is_empty())
        .collect();
    if missing.is_empty() {
        return Ok(fixed);
    }
    let files = cf::get_files(&missing.iter().map(|a| a.file_id).collect::<Vec<_>>())?;
    // Files whose authors only allow website downloads: listed as pending,
    // so Hopper's download window gets them, as for installs and updates.
    let mut website = Vec::new();
    for (i, a) in missing.iter().enumerate() {
        job.progress(i, missing.len());
        let Some(f) = files.iter().find(|f| f.id == a.file_id) else {
            continue;
        };
        job.detail(format!("Downloading {}", f.file_name));
        match cf::download_url(f) {
            Ok(url) => {
                cf::download(&url, &inst.addon_path(a), |_| {})?;
                fixed += 1;
            }
            Err(_) => {
                let expect = f.expect();
                website.push(crate::modpack::Pending {
                    name: a.name.clone(),
                    file_name: a.file_name.clone(),
                    folder: a.folder().to_string(),
                    project_id: a.project_id,
                    file_id: a.file_id,
                    url: format!("{}/download/{}", a.page.trim_end_matches('/'), a.file_id),
                    reason: "The author only allows downloads from the CurseForge website".into(),
                    size: expect.len,
                    sha1: expect.sha1,
                    addon: Some((*a).clone()),
                    replaces: String::new(),
                    asked: None,
                    via: String::new(),
                });
            }
        }
    }
    if !website.is_empty() {
        crate::modpack::add_pending(&inst.root, &website)?;
    }
    Ok(fixed)
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.push(p);
            }
        }
    }
    out
}

#[derive(Clone, Debug)]
pub struct World {
    pub name: String,
    pub dir: PathBuf,
    /// `icon.png`, when the world has one.
    pub icon: Option<PathBuf>,
    /// Seconds since the epoch: `level.dat`'s mtime (an instance's), or
    /// its LastPlayed (a server's).
    pub last_played: i64,
    /// A server's world that `level-name` points at (the one it loads).
    pub active: bool,
    /// Bytes, its dimension folders included. Servers only (0 elsewhere:
    /// walking every save on each look at the tab would be slow).
    pub size: u64,
    pub seed: Option<String>,
    /// False for a server world made in Hopper and not started yet.
    pub created: bool,
}

/// A server folder rather than an instance: worlds sit in the folder
/// itself, named by `level-name`, not in `saves/`.
pub fn is_server_dir(root: &Path) -> bool {
    root.join("server.properties").is_file()
}

/// The folder worlds live in: `saves/` in an instance, the server's own
/// folder for a server.
pub fn worlds_dir(root: &Path) -> PathBuf {
    if is_server_dir(root) { root.to_path_buf() } else { root.join("saves") }
}

/// Worlds in `saves/`, most recently played first.
pub fn worlds(inst: &Instance) -> Vec<World> {
    worlds_at(&inst.root)
}

/// The worlds in an instance or server folder: an instance's newest
/// first, a server's active one first.
pub fn worlds_at(root: &Path) -> Vec<World> {
    if is_server_dir(root) {
        return crate::hosting::worlds::list(root)
            .into_iter()
            .map(|w| {
                let dir = root.join(&w.name);
                World {
                    icon: Some(dir.join("icon.png")).filter(|p| p.exists()),
                    last_played: w.last_played as i64,
                    active: w.active,
                    size: w.size,
                    seed: w.seed,
                    created: w.created,
                    name: w.name,
                    dir,
                }
            })
            .collect();
    }
    let mut out: Vec<World> = fs::read_dir(root.join("saves"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("level.dat").exists())
        .map(|dir| World {
            name: dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            icon: Some(dir.join("icon.png")).filter(|p| p.exists()),
            last_played: fs::metadata(dir.join("level.dat"))
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs() as i64),
            active: false,
            size: 0,
            seed: None,
            created: true,
            dir,
        })
        .collect();
    out.sort_by_key(|w| std::cmp::Reverse(w.last_played));
    out
}

/// Saves a modpack's server pack (the zip a dedicated server runs) to `dest`.
pub fn download_server_pack(
    project: u64,
    server_file: u64,
    dest: &Path,
    job: &Job,
) -> anyhow::Result<()> {
    let f = cf::file(project, server_file)?;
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

/// Downloads a file to a temp path, or explains how to get it by hand.
fn fetch(m: &cf::Mod, f: &cf::File, job: &Job) -> anyhow::Result<PathBuf> {
    // A pack from GitHub or a link: built or downloaded, then checked.
    if let Some(s) = &f.source {
        return crate::sources::packs::fetch(f, s, job);
    }
    let url = cf::download_url(f).map_err(|_| {
        anyhow::anyhow!(
            "The author blocks downloads from other apps; get it from {}",
            f.manual_url(&cf::full_project(m))
        )
    })?;
    let dir = crate::paths::temp_dir().join("hopper-downloads");
    fs::create_dir_all(&dir)?;
    let dest = dir.join(&f.file_name);
    let total = f.file_length;
    job.detail(format!("Downloading {}", f.file_name));
    cf::download(&url, &dest, |n| {
        if total > 0 {
            job.progress(n as usize, total as usize);
        }
    })?;
    Ok(dest)
}

/// A folder name in `parent` based on `name` that isn't taken yet.
fn free_name(parent: &Path, name: &str) -> PathBuf {
    let base = Instance::folder_name(name);
    let mut p = parent.join(&base);
    let mut n = 2;
    while p.exists() {
        p = parent.join(format!("{base} ({n})"));
        n += 1;
    }
    p
}

/// Unpacks a world zip into a new folder in `saves/`. The world is the
/// folder in the zip that holds `level.dat` (often the zip's only folder).
pub fn install_world(
    inst: &Instance,
    m: &cf::Mod,
    f: &cf::File,
    job: &Job,
) -> anyhow::Result<PathBuf> {
    let zip_path = fetch(m, f, job)?;
    let r = extract_world(&zip_path, &inst.root.join("saves"), &m.name);
    let _ = fs::remove_file(&zip_path);
    r
}

/// A world zip from disk (dropped on Hopper) into a new folder in `saves/`.
pub fn import_world_zip(inst: &Instance, zip_path: &Path) -> anyhow::Result<PathBuf> {
    let name = zip_path
        .file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "World".into());
    extract_world(zip_path, &inst.root.join("saves"), &name)
}

fn extract_world(zip_path: &Path, saves: &Path, name: &str) -> anyhow::Result<PathBuf> {
    let mut z = zip::ZipArchive::new(fs::File::open(zip_path)?)?;
    let level = (0..z.len())
        .filter_map(|i| z.by_index(i).ok().map(|e| e.name().to_string()))
        .filter(|n| n == "level.dat" || n.ends_with("/level.dat"))
        .min_by_key(|n| n.matches('/').count())
        .ok_or_else(|| anyhow::anyhow!("that download has no level.dat; it isn't a world"))?;
    let prefix = level.trim_end_matches("level.dat").to_string();
    let world_name = prefix
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(name)
        .to_string();
    fs::create_dir_all(saves)?;
    let dest = free_name(saves, &world_name);
    for i in 0..z.len() {
        let mut e = z.by_index(i)?;
        let Some(rel) = e.name().strip_prefix(&prefix).map(str::to_string) else {
            continue;
        };
        if rel.is_empty() || !crate::configdiff::safe_rel(rel.trim_end_matches('/')) {
            continue;
        }
        let out = dest.join(&rel);
        if e.is_dir() {
            fs::create_dir_all(&out)?;
        } else {
            if let Some(p) = out.parent() {
                fs::create_dir_all(p)?;
            }
            std::io::copy(&mut e, &mut fs::File::create(&out)?)?;
        }
    }
    Ok(dest)
}

/// Folders that load data packs into every world, by the mod that reads
/// them. Shown when the folder exists or the mod is installed.
pub const GLOBAL_DATAPACK_DIRS: &[(&str, &str, &str)] = &[
    ("config/paxi/datapacks", "Paxi", "paxi"),
    ("config/openloader/data", "OpenLoader", "openloader"),
    ("global_packs/required_data", "Global Packs", "globalpacks"),
];

/// Where a data pack can go: global loader folders first, then each
/// world's `datapacks/`. (label, folder relative to the instance)
pub fn datapack_targets(inst: &Instance) -> Vec<(String, String)> {
    let jars: Vec<String> = fs::read_dir(inst.mods_dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_lowercase())
        .collect();
    let mut out: Vec<(String, String)> = GLOBAL_DATAPACK_DIRS
        .iter()
        .filter(|(dir, _, jar)| {
            inst.root.join(dir).is_dir() || jars.iter().any(|j| j.contains(jar))
        })
        .map(|(dir, name, _)| (format!("{name}: every world ({dir})"), dir.to_string()))
        .collect();
    for w in worlds(inst) {
        out.push((
            format!("World: {}", w.name),
            w.dir.join("datapacks").strip_prefix(&inst.root).map_or_else(
                |_| format!("saves/{}/datapacks", w.name),
                |r| r.to_string_lossy().replace('\\', "/"),
            ),
        ));
    }
    out
}

/// Folders whose resource packs load for every world (and are forced on),
/// by the mod that reads them.
pub const GLOBAL_RESOURCEPACK_DIRS: &[(&str, &str, &str)] = &[
    ("config/paxi/resourcepacks", "Paxi", "paxi"),
    ("config/openloader/resources", "OpenLoader", "openloader"),
    (
        "global_packs/required_resources",
        "Global Packs",
        "globalpacks",
    ),
];

/// Global resource pack folders present in the instance (or whose mod is).
pub fn global_resourcepack_dirs(inst: &Instance) -> Vec<(&'static str, &'static str)> {
    let jars: Vec<String> = fs::read_dir(inst.mods_dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_lowercase())
        .collect();
    GLOBAL_RESOURCEPACK_DIRS
        .iter()
        .filter(|(dir, _, jar)| {
            inst.root.join(dir).is_dir() || jars.iter().any(|j| j.contains(jar))
        })
        .map(|(dir, name, _)| (*dir, *name))
        .collect()
}

/// Where a resource pack can go: the instance's own folder (tracked, gets
/// updates), then global loader folders.
pub fn resourcepack_targets(inst: &Instance) -> Vec<(String, String)> {
    let mut out = vec![(
        "This instance (resourcepacks, gets updates)".to_string(),
        "resourcepacks".to_string(),
    )];
    for (dir, name) in global_resourcepack_dirs(inst) {
        out.push((format!("{name}: always on ({dir})"), dir.to_string()));
    }
    out
}

/// Where a pack file put in a loose folder went.
#[derive(Clone, Debug, PartialEq)]
pub enum Placed {
    /// Downloaded to this path.
    File(PathBuf),
    /// The author allows downloads from the CurseForge website only: the
    /// file is on the instance's pending list for that folder, and Hopper's
    /// download window gets it from this page.
    Pending(String),
}

/// Puts a pack into `dir` of the instance at `root` (a world's
/// `datapacks/`, a loader's folder such as Paxi's, or the instance's own
/// pack folder). `replaces` is the old file it takes the place of, which
/// goes to backups once the new one is in (now, or when a website-only
/// file arrives).
pub fn put_pack(
    root: &Path,
    dir: &Path,
    m: &cf::Mod,
    f: &cf::File,
    replaces: Option<&Path>,
    job: &Job,
) -> anyhow::Result<Placed> {
    if cf::download_url(f).is_err() {
        let p = loose_pending(root, dir, &cf::full_project(m), f, replaces)?;
        let url = p.url.clone();
        crate::modpack::add_pending(root, &[p])?;
        return Ok(Placed::Pending(url));
    }
    let tmp = fetch(m, f, job)?;
    fs::create_dir_all(dir)?;
    // A pack that was switched off (x.zip.disabled) stays off.
    let was = replaces.and_then(|o| o.file_name()).map(|n| n.to_string_lossy().into_owned());
    let name = crate::pack_follow::landing_name(was.as_deref(), &f.file_name);
    let dest = dir.join(&name);
    if fs::rename(&tmp, &dest).is_err() {
        fs::copy(&tmp, &dest)?;
        let _ = fs::remove_file(&tmp);
    }
    if let (Some(old), Some(was)) = (replaces.filter(|o| *o != dest), was) {
        // What lists the old file as on (the game's pack list, the shader
        // pick, Paxi's order) lists the new one in its place.
        if let Ok(rel) = dir.strip_prefix(root) {
            crate::pack_follow::follow(root, &rel.to_string_lossy(), &was, &name);
        }
        if old.exists() {
            crate::sync::backup_into(root, old)?;
            // History says what took its place, so Undo can put the names back.
            let at = |file_name: &str| crate::instances::Addon { file_name: file_name.into(), project_id: m.id, ..Default::default() };
            crate::backups::note_swap(root, &at(&was), &at(&name));
        }
    }
    // Remembered by name and hash, so it's known wherever it's moved.
    if let Some(s) = &f.source {
        crate::sources::packs::record(&dest, &s.source, &m.name, &f.file_date)?;
    }
    Ok(Placed::File(dest))
}

/// The pending entry for a website-only pack file headed for `dir`: its
/// folder relative to the instance, so the download watcher puts it back
/// where the old one was (not in `resourcepacks/`).
fn loose_pending(
    root: &Path,
    dir: &Path,
    m: &cf::Mod,
    f: &cf::File,
    replaces: Option<&Path>,
) -> anyhow::Result<crate::modpack::Pending> {
    let folder = dir
        .strip_prefix(root)
        .ok()
        .map(|r| r.to_string_lossy().replace('\\', "/"))
        .filter(|r| crate::configdiff::safe_rel(r))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "The author blocks downloads from other apps; get it from {}",
                f.manual_url(m)
            )
        })?;
    let e = f.expect();
    Ok(crate::modpack::Pending {
        name: m.name.clone(),
        file_name: f.file_name.clone(),
        folder,
        project_id: m.id,
        file_id: f.id,
        url: f.manual_url(m),
        reason: "The author only allows downloads from the CurseForge website".into(),
        size: e.len,
        sha1: e.sha1,
        addon: None,
        replaces: replaces
            .filter(|o| o.parent() == Some(dir))
            .and_then(|o| o.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        asked: None,
        via: String::new(),
    })
}

/// Puts a data pack into `dir` (a world's `datapacks/` or a global folder)
/// of the instance at `root`.
pub fn install_datapack(
    root: &Path,
    dir: &Path,
    m: &cf::Mod,
    f: &cf::File,
    job: &Job,
) -> anyhow::Result<Placed> {
    let had = dir.join(&f.file_name).exists();
    let placed = put_pack(root, dir, m, f, None, job)?;
    if let Placed::File(p) = &placed
        && !had
    {
        crate::actor::note_pack_added(root, p, m, f, m.class_id.unwrap_or(cf::CLASS_DATAPACKS));
    }
    Ok(placed)
}

/// Data packs in a folder (zips, jars and folders).
pub fn datapacks(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            // Switched off (Paxi skips "x.zip.disabled") still counts.
            let n = p.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
            let n = n.trim_end_matches(".disabled");
            p.is_dir() || n.ends_with(".zip") || n.ends_with(".jar")
        })
        .collect();
    out.sort();
    out
}

/// Resource pack files the game has switched on (options.txt's
/// `file/<name>` entries), lowercased.
pub fn active_resourcepacks(inst: &Instance) -> std::collections::HashSet<String> {
    let text = fs::read_to_string(inst.root.join("options.txt")).unwrap_or_default();
    let Some(list) = text.lines().find_map(|l| l.strip_prefix("resourcePacks:")) else {
        return Default::default();
    };
    serde_json::from_str::<Vec<String>>(list)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|e| e.strip_prefix("file/").map(str::to_lowercase))
        .collect()
}

/// The shader pack Iris or Oculus has selected, when shaders are on.
pub fn active_shader(inst: &Instance) -> Option<String> {
    ["iris.properties", "oculus.properties"]
        .iter()
        .find_map(|f| {
            let text = fs::read_to_string(inst.root.join("config").join(f)).ok()?;
            let get = |k: &str| {
                text.lines()
                    .find_map(|l| l.strip_prefix(&format!("{k}=")))
                    .map(|v| crate::pack_follow::props_unescape(v.trim()))
            };
            if get("enableShaders").as_deref() == Some("false") {
                return None;
            }
            get("shaderPack").filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("(internal)"))
        })
}

/// Whether a shader loader (Iris, Oculus) is installed and enabled.
/// Whether the shaderpacks folder holds a pack (a zip or a folder; the
/// `.txt` option files Iris and Oculus write beside them don't count).
pub fn has_shader_packs(inst: &Instance) -> bool {
    fs::read_dir(inst.root.join("shaderpacks"))
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            let n = e.file_name().to_string_lossy().to_lowercase();
            !n.ends_with(".txt") && (n.ends_with(".zip") || e.path().is_dir())
        })
}

pub fn has_shader_loader(inst: &Instance) -> bool {
    fs::read_dir(inst.mods_dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_lowercase())
        .any(|n| n.ends_with(".jar") && (n.starts_with("iris") || n.starts_with("oculus")))
}

/// Projects (CurseForge ids and Modrinth `num_id`s) whose files sit in the
/// global pack folders (Paxi, OpenLoader, Global Packs), mapped to the
/// loader's name. Found by fingerprint and sha1, like CurseForge's scan.
pub fn global_pack_projects(inst: &Instance) -> std::collections::HashMap<u64, &'static str> {
    global_pack_matches(inst).into_iter().map(|(_, id, name)| (id, name)).collect()
}

/// Cheap fingerprint of the global pack folders (names, sizes, times), to
/// tell whether they changed without reading the files.
pub fn global_packs_stamp(inst: &Instance) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for (dir, _, _) in GLOBAL_RESOURCEPACK_DIRS.iter().chain(GLOBAL_DATAPACK_DIRS) {
        let mut entries: Vec<_> = fs::read_dir(inst.root.join(dir))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| {
                let m = e.metadata().ok();
                (e.file_name(), m.as_ref().map(|m| m.len()), m.and_then(|m| m.modified().ok()))
            })
            .collect();
        entries.sort();
        dir.hash(&mut h);
        entries.hash(&mut h);
    }
    h.finish()
}

/// Like [`global_pack_projects`], with the file each project was found
/// by, so a deleted file can drop its project without asking again.
pub fn global_pack_matches(inst: &Instance) -> Vec<(PathBuf, u64, &'static str)> {
    use std::collections::HashMap;
    let mut by_fp: HashMap<u32, (&'static str, PathBuf)> = HashMap::new();
    let mut by_sha: HashMap<String, (&'static str, PathBuf)> = HashMap::new();
    for (dir, name, _) in GLOBAL_RESOURCEPACK_DIRS.iter().chain(GLOBAL_DATAPACK_DIRS) {
        for p in datapacks(&inst.root.join(dir)) {
            if p.is_dir() {
                continue;
            }
            let Ok(bytes) = fs::read(&p) else { continue };
            by_fp.insert(cf::fingerprint(&bytes), (name, p.clone()));
            by_sha.insert(crate::modrinth::sha1(&bytes), (name, p));
        }
    }
    let mut out = Vec::new();
    if by_fp.is_empty() {
        return out;
    }
    if let Ok(matches) = cf::match_fingerprints(&by_fp.keys().copied().collect::<Vec<_>>()) {
        for m in matches {
            if let Some((n, p)) = by_fp.get(&(m.file.file_fingerprint as u32)) {
                out.push((p.clone(), m.id, *n));
            }
        }
    }
    if let Ok(versions) =
        crate::modrinth::versions_by_sha1(&by_sha.keys().cloned().collect::<Vec<_>>())
    {
        for (sha, v) in versions {
            if let Some((n, p)) = by_sha.get(&sha) {
                out.push((p.clone(), crate::modrinth::num_id(&v.project_id), *n));
            }
        }
    }
    out
}

/// A resource or data pack on disk, with what its pack.mcmeta says.
#[derive(Clone, Debug, Default)]
pub struct PackFile {
    pub path: PathBuf,
    /// File name with Minecraft's § formatting codes removed.
    pub name: String,
    pub description: String,
    /// pack.png, copied out of the zip into the cache.
    pub icon: Option<PathBuf>,
    pub size: u64,
    pub modified: i64,
}

/// Removes Minecraft's `§x` formatting codes.
pub fn strip_formatting(s: &str) -> String {
    let mut out = String::new();
    let mut skip = false;
    for c in s.chars() {
        if skip {
            skip = false;
        } else if c == '§' {
            skip = true;
        } else {
            out.push(c);
        }
    }
    out
}

/// A run of Minecraft text in one style (see [`mc_spans`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McSpan {
    pub text: String,
    /// The `§` color as 0xRRGGBB; None: the default color.
    pub color: Option<u32>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
}

/// The sixteen `§0`–`§f` colors, as Minecraft draws them.
const MC_COLORS: [u32; 16] = [
    0x000000, 0x0000AA, 0x00AA00, 0x00AAAA, 0xAA0000, 0xAA00AA, 0xFFAA00, 0xAAAAAA,
    0x555555, 0x5555FF, 0x55FF55, 0x55FFFF, 0xFF5555, 0xFF55FF, 0xFFFF55, 0xFFFFFF,
];

/// Undoes Java properties escapes (`§`, `\n`, `\:`…): server.properties
/// keeps the MOTD's `§` and line break written that way.
pub fn unescape_property(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => {}
            Some('u') => {
                let hex: String = it.clone().take(4).collect();
                match u32::from_str_radix(&hex, 16).ok().filter(|_| hex.len() == 4).and_then(char::from_u32) {
                    Some(ch) => {
                        out.push(ch);
                        for _ in 0..4 {
                            it.next();
                        }
                    }
                    None => out.push_str("\\u"),
                }
            }
            Some(o) => out.push(o),
            None => out.push('\\'),
        }
    }
    out
}

/// Minecraft formatted text (`§6Gold §lbold`) split into styled runs, the
/// way the multiplayer list draws a MOTD. A color code resets the styles,
/// `§r` resets everything; unknown codes are dropped. Line breaks stay in
/// the text.
pub fn mc_spans(s: &str) -> Vec<McSpan> {
    let mut out: Vec<McSpan> = Vec::new();
    let mut cur = McSpan { text: String::new(), color: None, bold: false, italic: false, underline: false, strike: false };
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '§' {
            cur.text.push(c);
            continue;
        }
        let Some(code) = it.next() else { break };
        let mut next = McSpan { text: String::new(), ..cur.clone() };
        match code.to_ascii_lowercase() {
            d @ ('0'..='9' | 'a'..='f') => {
                let i = d.to_digit(16).unwrap_or(15) as usize;
                next = McSpan { text: String::new(), color: Some(MC_COLORS[i]), bold: false, italic: false, underline: false, strike: false };
            }
            'l' => next.bold = true,
            'o' => next.italic = true,
            'n' => next.underline = true,
            'm' => next.strike = true,
            'r' => next = McSpan { text: String::new(), color: None, bold: false, italic: false, underline: false, strike: false },
            // §k (obfuscated) and anything else: no change.
            _ => continue,
        }
        if !cur.text.is_empty() {
            out.push(std::mem::replace(&mut cur, next));
        } else {
            cur = next;
        }
    }
    if !cur.text.is_empty() {
        out.push(cur);
    }
    out
}

fn mcmeta_description(v: &serde_json::Value) -> String {
    fn text(v: &serde_json::Value) -> String {
        match v {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Array(a) => a.iter().map(text).collect(),
            serde_json::Value::Object(o) => {
                o.get("text").map(text).unwrap_or_default()
                    + &o.get("extra").map(text).unwrap_or_default()
            }
            _ => String::new(),
        }
    }
    strip_formatting(&text(&v["pack"]["description"]))
}

/// `path` as it is when switched on ("x.zip" for "x.zip.disabled"): what
/// a pack is known by, so turning it off or on keeps what it was found to be.
pub fn enabled_path(path: &Path) -> PathBuf {
    match path.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".disabled")) {
        Some(on) => path.with_file_name(on),
        None => path.to_path_buf(),
    }
}

/// Packs in a folder with their names, descriptions and icons.
pub fn pack_files(dir: &Path) -> Vec<PackFile> {
    use std::io::Read;
    let cache = crate::paths::temp_dir().join("hopper-packicons");
    let _ = fs::create_dir_all(&cache);
    let mut out: Vec<PackFile> = datapacks(dir)
        .into_iter()
        .map(|path| {
            let md = fs::metadata(&path).ok();
            let modified = md
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs() as i64);
            let size = md.as_ref().map_or(0, |m| m.len());
            let (mut description, mut icon) = (String::new(), None);
            if path.is_dir() {
                if let Ok(t) = fs::read_to_string(path.join("pack.mcmeta")) {
                    description = mcmeta_description(&serde_json::from_str(&t).unwrap_or_default());
                }
                icon = Some(path.join("pack.png")).filter(|p| p.exists());
            } else if let Ok(mut z) = fs::File::open(&path)
                .map_err(anyhow::Error::from)
                .and_then(|f| Ok(zip::ZipArchive::new(f)?))
            {
                if let Ok(mut e) = z.by_name("pack.mcmeta") {
                    let mut t = String::new();
                    let _ = e.read_to_string(&mut t);
                    description = mcmeta_description(&serde_json::from_str(&t).unwrap_or_default());
                }
                let key = sha1_smol::Sha1::from(format!("{}|{size}|{modified}", enabled_path(&path).display()))
                    .hexdigest();
                let png = cache.join(format!("{key}.png"));
                if png.exists() {
                    icon = Some(png);
                } else if let Ok(mut e) = z.by_name("pack.png") {
                    let mut b = Vec::new();
                    if e.read_to_end(&mut b).is_ok() && fs::write(&png, b).is_ok() {
                        icon = Some(png);
                    }
                }
            }
            let file = path.file_name().unwrap_or_default().to_string_lossy();
            let name = strip_formatting(file.trim_end_matches(".disabled").trim_end_matches(".zip"));
            PackFile {
                path,
                name,
                description,
                icon,
                size,
                modified,
            }
        })
        .collect();
    out.sort_by_key(|p| p.name.to_lowercase());
    out
}

/// Zips a world into `<instance>/.hopper-backups/worlds/`.
pub fn backup_world(inst: &Instance, world: &World, job: &Job) -> anyhow::Result<PathBuf> {
    use std::io::Write;
    let dir = inst.root.join(crate::sync::BACKUP_DIR).join("worlds");
    fs::create_dir_all(&dir)?;
    let stamp = crate::time::now_iso().replace([':', '.'], "-");
    let out = dir.join(format!(
        "{}-{stamp}.zip",
        Instance::folder_name(&world.name)
    ));
    let files = walk(&world.dir);
    let mut z = zip::ZipWriter::new(fs::File::create(&out)?);
    let opts = zip::write::SimpleFileOptions::default();
    for (i, f) in files.iter().enumerate() {
        // The lock file is held open while the world is loaded.
        if f.file_name().is_some_and(|n| n == "session.lock") {
            continue;
        }
        let rel = f
            .strip_prefix(&world.dir)?
            .to_string_lossy()
            .replace('\\', "/");
        z.start_file(format!("{}/{rel}", world.name), opts)?;
        z.write_all(&fs::read(f)?)?;
        job.progress(i, files.len());
    }
    z.finish()?;
    Ok(out)
}

/// `screenshots/*.png`, newest first.
pub fn screenshots(inst: &Instance) -> Vec<PathBuf> {
    let mut out: Vec<(std::time::SystemTime, PathBuf)> =
        fs::read_dir(inst.root.join("screenshots"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("png") || x.eq_ignore_ascii_case("jpg"))
            })
            .map(|p| {
                (
                    fs::metadata(&p)
                        .and_then(|m| m.modified())
                        .unwrap_or(std::time::UNIX_EPOCH),
                    p,
                )
            })
            .collect();
    out.sort_by_key(|a| std::cmp::Reverse(a.0));
    out.into_iter().map(|(_, p)| p).collect()
}

/// The projects of `packs` to ask CurseForge about: not Modrinth's, and none
/// without a key (asking would fail, and Modrinth's packs need no key).
fn curseforge_packs(packs: &[(PackRef, String, u32)], has_key: bool) -> Vec<u64> {
    packs.iter().map(|(p, _, _)| p.project_id).filter(|&id| has_key && id != 0 && !crate::modrinth::is_mr(id)).collect()
}

/// The newer file for each of `packs` (an instance's pack, Minecraft version
/// and release channel), in their order: two instances of one pack can be
/// offered different files.
pub fn pack_updates(packs: &[(PackRef, String, u32)]) -> anyhow::Result<Vec<Option<cf::File>>> {
    // A failed CurseForge lookup mustn't hide the Modrinth offers below. The
    // caller keeps the offers it had for packs that get no answer here.
    let mods = cf::get_mods(&curseforge_packs(packs, cf::api_key().is_some())).unwrap_or_else(|e| {
        log::warn!("CurseForge pack updates: {e:#}");
        Vec::new()
    });
    let mut newest = Vec::new();
    let mut out: Vec<Option<cf::File>> = vec![None; packs.len()];
    for (i, (p, game_version, channel)) in packs.iter().enumerate() {
        let Some(m) = mods.iter().find(|m| m.id == p.project_id) else {
            continue;
        };
        // The project's own copy lags a fresh file by weeks: "latest files"
        // there still names 8.6 when 8.7 is out. The newest files list is
        // current, so it decides; the copy is only the fallback.
        if p.file_id != 0
            && let Ok(listed) = cf::newest_files(p.project_id, game_version)
        {
            let have = crate::file_age::Age::of_id_in(p.file_id, &listed);
            out[i] = crate::install::newest_offer(&listed, &have, (*channel).max(1), game_version, None);
            continue;
        }
        let best = m
            .latest_files_indexes
            .iter()
            .filter(|ix| game_version.is_empty() || &ix.game_version == game_version)
            .filter(|ix| ix.release_type <= (*channel).max(1))
            .map(|ix| ix.file_id)
            .max();
        if let Some(b) = best
            && b > p.file_id
            && p.file_id != 0
        {
            newest.push((i, b));
        }
    }
    let files = cf::get_files(&newest.iter().map(|(_, f)| *f).collect::<Vec<_>>()).unwrap_or_else(|e| {
        log::warn!("CurseForge pack files: {e:#}");
        Vec::new()
    });
    for (i, id) in newest {
        out[i] = files.iter().find(|f| f.id == id && f.is_server_pack != Some(true)).cloned();
    }
    // Modrinth packs: a version listed before the installed one is newer.
    for (i, (p, game_version, channel)) in packs
        .iter()
        .enumerate()
        .filter(|(_, (p, _, _))| crate::modrinth::is_mr(p.project_id))
    {
        let Ok(list) = crate::source::files(p.project_id, game_version, cf::Loader::Any) else {
            continue;
        };
        let Some(installed_at) = list.iter().position(|f| f.id == p.file_id) else {
            continue;
        };
        out[i] = list[..installed_at]
            .iter()
            .find(|f| f.release_type <= (*channel).max(1))
            .cloned();
    }
    Ok(out)
}

/// Bytes taken by everything under `dir` (links are not followed).
pub fn folder_size(dir: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            let Ok(t) = e.file_type() else { continue };
            if t.is_dir() {
                stack.push(e.path());
            } else if t.is_file() {
                total += e.metadata().map_or(0, |m| m.len());
            }
        }
    }
    total
}

/// "18.4 GB", "512 MB", "12 KB".
pub fn human_bytes(b: u64) -> String {
    const K: f64 = 1024.0;
    let b = b as f64;
    if b >= K * K * K {
        format!("{:.1} GB", b / (K * K * K))
    } else if b >= K * K {
        format!("{:.0} MB", b / (K * K))
    } else {
        format!("{:.0} KB", b / K)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motd_escapes_and_colors() {
        let raw = r"§6Cozy §l§aTest§r plain\nline two \: ok";
        let s = unescape_property(raw);
        assert_eq!(s, "§6Cozy §l§aTest§r plain\nline two : ok");
        let spans = mc_spans(&s);
        assert_eq!(spans.len(), 3);
        assert_eq!((spans[0].text.as_str(), spans[0].color), ("Cozy ", Some(0xFFAA00)));
        // A color after §l resets bold, as in Minecraft.
        assert_eq!((spans[1].text.as_str(), spans[1].color, spans[1].bold), ("Test", Some(0x55FF55), false));
        assert_eq!((spans[2].text.as_str(), spans[2].color), (" plain\nline two : ok", None));
        let b = mc_spans("§aGo §lfast");
        assert_eq!((b[1].text.as_str(), b[1].color, b[1].bold), ("fast", Some(0x55FF55), true));
        // Unknown codes and a trailing § vanish; bad \u stays as typed.
        assert_eq!(mc_spans("a§zb§")[0].text, "ab");
        assert_eq!(unescape_property(r"\uZZ"), r"\uZZ");
        assert!(mc_spans("").is_empty());
    }

    #[test]
    fn global_pack_stamp_changes_when_a_pack_comes_or_goes() {
        let root = std::env::temp_dir().join(format!("hopper-gstamp-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("config/paxi/resourcepacks");
        fs::create_dir_all(&dir).unwrap();
        let inst = Instance { root: root.clone(), name: "t".into(), ..Default::default() };
        let empty = global_packs_stamp(&inst);
        assert_eq!(empty, global_packs_stamp(&inst));
        fs::write(dir.join("a.zip"), [0u8; 10]).unwrap();
        let with = global_packs_stamp(&inst);
        assert_ne!(empty, with);
        fs::remove_file(dir.join("a.zip")).unwrap();
        assert_eq!(empty, global_packs_stamp(&inst));
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn shader_packs_count_zips_and_folders_not_option_files() {
        let root = std::env::temp_dir().join(format!("hopper-shaderpacks-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let inst = Instance { root: root.clone(), name: "t".into(), ..Default::default() };
        assert!(!has_shader_packs(&inst));
        let dir = root.join("shaderpacks");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("BSL.zip.txt"), "x").unwrap();
        assert!(!has_shader_packs(&inst));
        fs::write(dir.join("BSL.zip"), "x").unwrap();
        assert!(has_shader_packs(&inst));
        fs::remove_file(dir.join("BSL.zip")).unwrap();
        fs::create_dir_all(dir.join("Complementary")).unwrap();
        assert!(has_shader_packs(&inst));
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn sizes_add_up_and_read_well() {
        let root = std::env::temp_dir().join(format!("hopper-size-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::write(root.join("x"), [0u8; 100]).unwrap();
        fs::write(root.join("a/b/y"), [0u8; 50]).unwrap();
        assert_eq!(folder_size(&root), 150);
        fs::remove_dir_all(&root).ok();
        assert_eq!(human_bytes(3 * 1024 * 1024 * 1024 / 2), "1.5 GB");
        assert_eq!(human_bytes(512 * 1024 * 1024), "512 MB");
        assert_eq!(human_bytes(2048), "2 KB");
    }

    #[test]
    fn duplicate_skips_backups_and_renames() {
        let root = std::env::temp_dir().join(format!("hopper-dup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let inst = crate::modpack::create(&root, "Orig", "1.21.1", "").unwrap();
        fs::write(inst.root.join("mods/a.jar"), "a").unwrap();
        fs::create_dir_all(inst.root.join(".hopper-backups")).unwrap();
        fs::write(inst.root.join(".hopper-backups/old.jar"), "x").unwrap();
        let jobs = crate::jobs::Jobs::default();
        let dest = duplicate(&inst, &jobs.start("dup")).unwrap();
        assert!(dest.join("mods/a.jar").exists());
        assert!(!dest.join(".hopper-backups").exists());
        assert_eq!(crate::instances::load(&dest).unwrap().name, "Orig (copy)");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn remote_drives() {
        // The temp folder is local.
        assert!(!is_remote_drive(&std::env::temp_dir()));
        #[cfg(windows)]
        assert!(is_remote_drive(Path::new(r"\\server\share\Instances\Pack")));
    }

    #[test]
    fn worlds_and_backup() {
        let root = std::env::temp_dir().join(format!("hopper-world-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let inst = crate::modpack::create(&root, "W", "1.21.1", "").unwrap();
        let w = inst.root.join("saves/My World");
        fs::create_dir_all(w.join("region")).unwrap();
        fs::write(w.join("level.dat"), "lvl").unwrap();
        fs::write(w.join("region/r.0.0.mca"), "r").unwrap();
        fs::write(w.join("session.lock"), "").unwrap();
        let list = worlds(&inst);
        assert_eq!(list.len(), 1);
        let jobs = crate::jobs::Jobs::default();
        let zip = backup_world(&inst, &list[0], &jobs.start("b")).unwrap();
        let z = zip::ZipArchive::new(fs::File::open(zip).unwrap()).unwrap();
        let names: Vec<_> = z.file_names().collect();
        assert!(names.contains(&"My World/region/r.0.0.mca"));
        assert!(!names.iter().any(|n| n.ends_with("session.lock")));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extracts_a_world_from_its_folder_in_the_zip() {
        use std::io::Write;
        let root = std::env::temp_dir().join(format!("hopper-worldzip-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let zp = root.join("w.zip");
        let mut z = zip::ZipWriter::new(fs::File::create(&zp).unwrap());
        for (n, b) in [
            ("readme.txt", "hi"),
            ("Skyblock/level.dat", "x"),
            ("Skyblock/region/r.0.0.mca", "r"),
        ] {
            z.start_file::<_, ()>(n, Default::default()).unwrap();
            z.write_all(b.as_bytes()).unwrap();
        }
        z.finish().unwrap();
        let saves = root.join("saves");
        let a = extract_world(&zp, &saves, "Sky").unwrap();
        assert_eq!(a, saves.join("Skyblock"));
        assert!(a.join("region/r.0.0.mca").exists());
        assert!(!a.join("readme.txt").exists());
        // A second copy gets its own folder.
        assert_eq!(
            extract_world(&zp, &saves, "Sky").unwrap(),
            saves.join("Skyblock (2)")
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    #[ignore = "network: downloads a world and a data pack from CurseForge"]
    fn real_world_and_datapack() {
        crate::env::load(std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../.env"
        )));
        let root = std::env::temp_dir().join(format!("hopper-realworld-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let inst = Instance {
            root: root.clone(),
            game_version: "1.21.1".into(),
            ..Default::default()
        };
        let jobs = crate::jobs::Jobs::new(crate::waker::noop());
        let pick = |class: u32, text: &str| {
            let (hits, _) = crate::source::search(
                &cf::Search {
                    class_id: class,
                    text: text.into(),
                    game_version: "1.21.1".into(),
                    loader: cf::Loader::Any,
                    category: None,
                    sort: cf::SortField::Popularity,
                    index: 0,
                    min_downloads: 0,
                },
                false,
            )
            .unwrap();
            hits.into_iter()
                .find_map(|m| {
                    let f = crate::install::best_file(m.id, Some(class), &inst).ok()??;
                    (f.file_length < 30 << 20 && cf::download_url(&f).is_ok()).then_some((m, f))
                })
                .expect("a small downloadable project")
        };
        let (m, f) = pick(cf::CLASS_WORLDS, "parkour");
        let w = install_world(&inst, &m, &f, &jobs.start("w")).unwrap();
        println!("world {} -> {}", m.name, w.display());
        assert!(w.join("level.dat").exists());
        let (dm, df) = pick(cf::CLASS_DATAPACKS, "");
        let Placed::File(d) = install_datapack(&inst.root, &w.join("datapacks"), &dm, &df, &jobs.start("d")).unwrap() else {
            panic!("a downloadable data pack went to the pending list")
        };
        println!("datapack {} -> {}", dm.name, d.display());
        assert_eq!(datapacks(&w.join("datapacks")), [d]);
        let _ = fs::remove_dir_all(&root);
    }
}

/// What to search for a pack by: its file name without versions
/// ("ExtraDataModels-1.21-4.3" → "ExtraDataModels").
pub fn pack_search_name(file: &str) -> String {
    // A pack switched off is the same pack.
    let file = file.strip_suffix(".disabled").unwrap_or(file);
    let stem = file
        .strip_suffix(".zip")
        .or_else(|| file.strip_suffix(".jar"))
        .unwrap_or(file);
    let stem = strip_formatting(stem);
    stem.split(['-', '_', ' ', '+', '(', ')', '[', ']'])
        .filter(|w| !w.is_empty())
        .take_while(|w| {
            let w = w.trim_start_matches(['v', 'V']);
            !w.starts_with(|c: char| c.is_ascii_digit())
                && !w.eq_ignore_ascii_case("mc")
        })
        .map(split_camel)
        .collect::<Vec<_>>()
        .join(" ")
}

/// "ExtraDataModels" → "Extra Data Models": sites search by words.
fn split_camel(w: &str) -> String {
    let mut out = String::new();
    let mut prev: Option<char> = None;
    for c in w.chars() {
        if c.is_uppercase() && prev.is_some_and(|p| p.is_lowercase()) {
            out.push(' ');
        }
        out.push(c);
        prev = Some(c);
    }
    out
}

/// Lowercase letters and digits only, for comparing names.
fn squash(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// A pack file found on CurseForge or Modrinth.
#[derive(Clone, Debug)]
pub struct PackMatch {
    pub project: cf::Mod,
    /// The file it is: known when found by its hash; else looked for by
    /// name among the project's files (see [`loose_pack_versions`]).
    pub file: Option<cf::File>,
}

/// A pack neither site knows by its hash (a folder, a repacked zip), looked
/// for by a search for its name that must match a project's name or slug,
/// among projects of `class` (or mods: some data packs are published as
/// mods, for Modrinth's datapack loader). `Err` when no search answered,
/// so a miss then may be there after all. Hashes first: see
/// [`crate::pack_ident`].
pub fn pack_by_name(path: &Path, class: u32) -> anyhow::Result<Option<PackMatch>> {
    let file = path.file_name().unwrap_or_default().to_string_lossy();
    let name = pack_search_name(&file);
    let want = squash(&name);
    if want.len() < 4 {
        return Ok(None);
    }
    let same = |m: &cf::Mod| squash(&m.name) == want || squash(&m.slug) == want;
    // A project named differently from its files ("The Brazilian
    // Project [1.21.1-1.3.0].zip" of "The Brazilian Localization
    // Project") is still the one when it published a file of exactly
    // this name: a repacked copy of that file, so its hash misses.
    let by_file = |v: &[cf::Mod]| {
        v.iter().take(3).find_map(|m| {
            let files = crate::source::files(m.id, "", cf::Loader::Any).ok()?;
            let f = file_named(&files, &file)?;
            Some(PackMatch { project: m.clone(), file: Some(f) })
        })
    };
    let look_in = |v: Vec<cf::Mod>| match v.iter().find(|m| same(m)) {
        Some(m) => Some(PackMatch { project: m.clone(), file: None }),
        None => by_file(&v),
    };
    // Both sites, the pack's class then mods, side by side; the first in
    // that order that matches wins.
    let tries = [(class, true), (class, false), (cf::CLASS_MODS, true), (cf::CLASS_MODS, false)];
    let results: Vec<anyhow::Result<Option<PackMatch>>> = std::thread::scope(|sc| {
        let handles: Vec<_> = tries
            .iter()
            .map(|&(class_id, curseforge)| {
                let (name, look) = (&name, &look_in);
                sc.spawn(move || {
                    let s = cf::Search { class_id, text: name.clone(), ..Default::default() };
                    let (v, _) = if curseforge { cf::search(&s)? } else { crate::modrinth::search(&s)? };
                    Ok(look(v))
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap_or_else(|_| Err(anyhow::anyhow!("search failed")))).collect()
    });
    let answered = results.iter().any(|r| r.is_ok());
    let mut last_err = None;
    for r in results {
        match r {
            Ok(Some(m)) => return Ok(Some(m)),
            Ok(None) => {}
            Err(e) => last_err = Some(e),
        }
    }
    match last_err {
        // One site answered and one didn't: the other may have it.
        Some(e) if !answered || cf::api_key().is_some() => Err(e),
        _ => Ok(None),
    }
}

/// The file of `files` named `file` (switched off or not), ignoring case.
fn file_named(files: &[cf::File], file: &str) -> Option<cf::File> {
    let file = file.strip_suffix(".disabled").unwrap_or(file);
    files.iter().find(|f| f.file_name.eq_ignore_ascii_case(file)).cloned()
}

/// A found pack's installed file and the newer one for the instance's
/// Minecraft version, when there is one. A pack found by name is matched
/// to a file of its project by file name; one that matches none has no
/// known version, so nothing is offered for it.
#[derive(Clone, Debug, Default)]
pub struct PackVersion {
    pub installed: Option<cf::File>,
    pub update: Option<cf::File>,
}

/// [`PackVersion`]s of found packs (path → match), read eight at a time.
pub fn loose_pack_versions(
    inst: &Instance,
    found: &[(PathBuf, PackMatch)],
) -> std::collections::HashMap<PathBuf, PackVersion> {
    let chunk = found.len().div_ceil(8).max(1);
    std::thread::scope(|s| {
        let parts: Vec<_> = found
            .chunks(chunk)
            .map(|part| {
                s.spawn(move || {
                    part.iter()
                        .map(|(path, m)| (path.clone(), pack_version(inst, path, m)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        parts.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    })
}

fn pack_version(inst: &Instance, path: &Path, m: &PackMatch) -> PackVersion {
    let files = crate::source::files(m.project.id, &inst.game_version, crate::cf::Loader::Any).unwrap_or_default();
    let path = enabled_path(path);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let installed = m.file.clone().or_else(|| files.iter().find(|f| f.file_name == name).cloned());
    let best = files.iter().find(|f| f.release_type == 1).or(files.first());
    let update = match (&installed, best) {
        (Some(i), Some(b)) if b.id != i.id && b.file_date > i.file_date => Some(b.clone()),
        _ => None,
    };
    PackVersion { installed, update }
}

/// Replaces a pack with `file` of its project in the same folder; the old
/// one goes to the instance's backups.
pub fn update_pack(root: &Path, old: &Path, m: &cf::Mod, file: &cf::File, job: &Job) -> anyhow::Result<Placed> {
    let dir = old.parent().context("the pack has no folder")?;
    put_pack(root, dir, m, file, Some(old), job)
}

/// The version to show for a pack file: "3.1.0" of "Abibliophobia-3.1.0.zip".
pub fn pack_version_label(file_name: &str) -> String {
    let stem = file_name
        .strip_suffix(".zip")
        .or_else(|| file_name.strip_suffix(".mrpack"))
        .or_else(|| file_name.strip_suffix(".jar"))
        .unwrap_or(file_name);
    // The TNP "8-1.78.1" fix lives in `short_version`, shared with mod jars.
    let v = crate::scan::short_version(&format!("{stem}.jar"));
    // "v15.0.0" in the file name is the "15.0.0" the pack calls itself.
    match v.strip_prefix('v') {
        Some(n) if n.starts_with(|c: char| c.is_ascii_digit()) => n.to_string(),
        _ => v,
    }
}

/// [`pack_version_label`], else the version a spaced name ends in, else the
/// name: "1.8.3" of "Cobblemon Official Modpack [Fabric] 1.8.3.zip".
pub fn pack_version_or_name(file_name: &str) -> String {
    let stem = file_name.trim_end_matches(".zip").trim_end_matches(".mrpack");
    // Already a version: "15.0.0-beta.6" isn't a pack "15.0.0" at "beta.6".
    if let Some((v, tag)) = stem.split_once('-')
        && v.contains('.')
        && v.chars().all(|c| c.is_ascii_digit() || c == '.')
        && ["alpha", "beta", "rc", "pre"].iter().any(|t| tag.starts_with(t))
    {
        return stem.to_string();
    }
    let label = pack_version_label(file_name);
    if !label.is_empty() {
        return label;
    }
    let version = |s: &str| s.contains('.') && s.trim_start_matches('v').starts_with(|c: char| c.is_ascii_digit());
    // "14.1.2 for 26.2": the version, then the Minecraft one.
    let last = stem.split(" for ").next().and_then(|s| s.rsplit(' ').next()).unwrap_or_default();
    if !version(stem) && version(last) { last } else { stem }.to_string()
}

/// The pack version to offer a server as its update, of the `newer` ones
/// (newest first): the newest within its release channel (1 release, 2
/// beta, 3 alpha) for the Minecraft version it runs. A pack for another
/// game version, or a test one on "Release only", is picked by hand.
pub fn pack_offer<'a>(newer: &[&'a cf::File], mc: &str, channel: u32) -> Option<&'a cf::File> {
    newer.iter().copied().find(|f| f.release_type <= channel.max(1) && (mc.is_empty() || f.game_versions.iter().any(|g| g == mc)))
}

/// The version to name in "pack vX is out", from a Hopper Server's
/// `/pack/check` reply: its `offer` ([`pack_offer`]). A panel older than
/// that sends none: the newest for the server's Minecraft, else the newest.
pub fn newer_pack_label(check: &serde_json::Value) -> Option<String> {
    let newer = check["newer"].as_array()?;
    let mc = check["pack"]["current"]["mc_version"].as_str().unwrap_or_default();
    let n = match check.get("offer") {
        Some(offer) => newer.iter().find(|n| n["id"] == *offer)?,
        None => newer.iter().find(|n| !mc.is_empty() && n["mc_version"].as_str() == Some(mc)).or_else(|| newer.first())?,
    };
    let file = n["file_name"].as_str().unwrap_or_default();
    let label = if file.is_empty() { n["name"].as_str()?.to_string() } else { pack_version_label(file) };
    (!label.is_empty()).then_some(label)
}

#[cfg(test)]
mod pack_version_label_tests {
    use super::{pack_version_label, pack_version_or_name};

    #[test]
    fn names_with_spaces() {
        for (file, want) in [
            ("Cobblemon Official Modpack [Fabric] 1.8.3.zip", "1.8.3"),
            ("Server Files - Cobblemon Modpack [Fabric] 1.8.1.zip", "1.8.1"),
            ("ATM10-8.6.zip", "8.6"),
            ("My pack.zip", "My pack"),
            ("15.0.0-beta.6", "15.0.0-beta.6"),
            ("1.21.11-2.1", "2.1"),
            ("14.1.2 for 26.2", "14.1.2 for 26.2"),
            ("Optimized 14.1.2 for 26.2", "14.1.2"),
            ("", ""),
        ] {
            assert_eq!(pack_version_or_name(file), want, "{file}");
        }
    }

    #[test]
    fn real_pack_file_names() {
        for (file, want) in [
            ("TNP-Limitless-8-1.78.1.zip", "1.78.1"),
            ("TNP-Limitless-8-1.80.0.zip", "1.80.0"),
            ("All the Mods 10-8.6.zip", "8.6"),
            ("ATM10-8.6.zip", "8.6"),
            ("Fabulously.Optimized-13.6.0.zip", "13.6.0"),
            ("Create-Live-1.5.zip", "1.5"),
            ("RLCraft-v2.9.3.zip", "2.9.3"),
            ("Abibliophobia-3.1.0.zip", "3.1.0"),
            ("Server Optimization 1.21.11-2.1.mrpack", "2.1"),
            ("Fabulously.Optimized-v15.0.0-beta.6.mrpack", "15.0.0-beta.6"),
        ] {
            assert_eq!(pack_version_label(file), want, "{file}");
        }
    }

    // A Modrinth pack lists newer versions for every game version, newest
    // first: the label names the one for the server's own.
    #[test]
    fn newer_pack_label_prefers_the_servers_game_version() {
        use super::newer_pack_label;
        let v = |mc: &str, file: &str| serde_json::json!({"mc_version": mc, "file_name": file, "name": ""});
        let check = serde_json::json!({
            "pack": {"current": {"mc_version": "1.21.11"}},
            "newer": [v("26.3", "Server Optimization 26.3-1.0.mrpack"), v("1.21.11", "Server Optimization 1.21.11-2.1.mrpack")],
        });
        assert_eq!(newer_pack_label(&check).as_deref(), Some("2.1"));
        let other = serde_json::json!({"pack": {"current": {"mc_version": "1.20.1"}}, "newer": [v("26.3", "ATM10-8.6.zip")]});
        assert_eq!(newer_pack_label(&other).as_deref(), Some("8.6"));
        assert_eq!(newer_pack_label(&serde_json::json!({"newer": []})), None);
        let offered = |offer: serde_json::Value| serde_json::json!({"offer": offer, "newer": [{"id": "2", "file_name": "ATM10-8.6.zip"}]});
        assert_eq!(newer_pack_label(&offered("2".into())).as_deref(), Some("8.6"));
        assert_eq!(newer_pack_label(&offered(serde_json::Value::Null)), None);
    }

    #[test]
    fn a_server_is_offered_a_release_for_its_minecraft() {
        use super::{cf, pack_offer};
        let f = |id: u64, release_type: u32, mc: &str| cf::File { id, release_type, game_versions: vec!["NeoForge".into(), mc.into()], ..Default::default() };
        let (beta, other, fits) = (f(3, 2, "1.21.1"), f(2, 1, "1.21.4"), f(1, 1, "1.21.1"));
        let id = |n: &[&cf::File], channel| pack_offer(n, "1.21.1", channel).map(|f| f.id);
        assert_eq!(id(&[&beta, &other, &fits], 1), Some(1));
        assert_eq!(id(&[&beta, &other], 1), None);
        assert_eq!(id(&[&beta, &other, &fits], 2), Some(3));
    }
}

#[cfg(test)]
mod loose_pending_tests {
    use super::*;

    /// A website-only update of a pack in a loader's folder (Paxi's here)
    /// comes back to that folder, and the old version goes to backups.
    #[test]
    fn paxi_pack_round_trip() {
        let t = std::env::temp_dir().join(format!("hopper-paxi-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        let (root, dl) = (t.join("inst"), t.join("fetched"));
        for (dir, _, _) in GLOBAL_RESOURCEPACK_DIRS.iter().chain(GLOBAL_DATAPACK_DIRS) {
            let paxi = root.join(dir);
            fs::create_dir_all(&paxi).unwrap();
            fs::create_dir_all(&dl).unwrap();
            let old = paxi.join("IconsCompats-1.0.zip");
            fs::write(&old, b"old").unwrap();
            let body = b"new pack bytes".to_vec();
            let m = cf::Mod {
                id: 1577414,
                name: "Icons Compats".into(),
                slug: "icons-compats".into(),
                class_id: Some(cf::CLASS_RESOURCE_PACKS),
                ..Default::default()
            };
            let f = cf::File {
                id: 9383879,
                file_name: "IconsCompats-1.1.zip".into(),
                file_length: body.len() as u64,
                hashes: vec![cf::FileHash { value: crate::modrinth::sha1(&body), algo: 1 }],
                ..Default::default()
            };
            let p = loose_pending(&root, &paxi, &m, &f, Some(&old)).unwrap();
            assert_eq!(p.folder, *dir, "the folder it came from, not resourcepacks/");
            assert_eq!(p.replaces, "IconsCompats-1.0.zip");
            assert_eq!(p.url, "https://www.curseforge.com/minecraft/texture-packs/icons-compats/download/9383879");
            assert!(p.addon.is_none(), "loader folders aren't tracked");
            crate::modpack::add_pending(&root, &[p]).unwrap();
            // The download window saved it.
            fs::write(dl.join("IconsCompats-1.1.zip"), &body).unwrap();
            let mut inst = Instance { root: root.clone(), name: "t".into(), ..Default::default() };
            let placed = crate::modpack::place_downloads(&mut inst, &dl).unwrap();
            assert_eq!(placed, ["Icons Compats"]);
            assert_eq!(fs::read(paxi.join("IconsCompats-1.1.zip")).unwrap(), body);
            assert!(!old.exists(), "the old version left the folder");
            assert!(!root.join("resourcepacks/IconsCompats-1.1.zip").exists());
            let backed_up = walk(&root.join(crate::sync::BACKUP_DIR))
                .iter()
                .any(|b| b.file_name().is_some_and(|n| n == "IconsCompats-1.0.zip"));
            assert!(backed_up, "the old version is in .hopper-backups");
            assert!(crate::modpack::pending_downloads(&inst).is_empty());
            assert!(inst.addons.is_empty());
            let _ = fs::remove_dir_all(&root);
        }
        // A folder outside the instance has no pending entry to hold it.
        let m = cf::Mod { id: 1, slug: "x".into(), ..Default::default() };
        assert!(loose_pending(&root, &t.join("elsewhere"), &m, &cf::File::default(), None).is_err());
        let _ = fs::remove_dir_all(&t);
    }

    /// A website-only update of a loose resource pack that is on in the game
    /// keeps it on in the same place; Undo from History puts the old name
    /// back in the list; a pack that was off lands off.
    #[test]
    fn a_loose_resource_pack_stays_on_or_off_and_undo_puts_the_name_back() {
        let t = std::env::temp_dir().join(format!("hopper-loose-on-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        let (root, dl) = (t.join("inst"), t.join("fetched"));
        let dir = root.join("resourcepacks");
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(&dl).unwrap();
        let opts = |l: &str| format!("version:3955\nresourcePacks:[{l}]\nlang:en_us\n");
        fs::write(root.join("options.txt"), opts(r#""vanilla","file/Under.zip","file/Fancy-1.0.zip","mod_resources","file/Top.zip""#)).unwrap();
        let m = cf::Mod { id: 5, name: "Fancy".into(), slug: "fancy".into(), class_id: Some(cf::CLASS_RESOURCE_PACKS), ..Default::default() };
        let f = |name: &str| cf::File { id: 9, file_name: name.into(), file_length: 3, ..Default::default() };
        let mut inst = Instance { root: root.clone(), name: "t".into(), ..Default::default() };
        for (old, on) in [("Fancy-1.0.zip", true), ("Off-1.0.zip.disabled", false)] {
            fs::write(dir.join(old), b"old").unwrap();
            let new = old.replace("1.0", "1.1").replace(".disabled", "");
            let p = loose_pending(&root, &dir, &m, &f(&new), Some(&dir.join(old))).unwrap();
            crate::modpack::add_pending(&root, &[p]).unwrap();
            fs::write(dl.join(&new), b"new").unwrap();
            crate::modpack::place_downloads(&mut inst, &dl).unwrap();
            assert!(!dir.join(old).exists(), "{old} went to backups");
            assert_eq!(dir.join(&new).exists(), on, "{new} on: {on}");
            assert_eq!(dir.join(format!("{new}.disabled")).exists(), !on, "{new} off: {}", !on);
        }
        // On: the same place in the list, the others untouched.
        let now = fs::read_to_string(root.join("options.txt")).unwrap();
        assert_eq!(now, opts(r#""vanilla","file/Under.zip","file/Fancy-1.1.zip","mod_resources","file/Top.zip""#));
        // History knows what took its place, and Undo names the old file again.
        let sets = crate::backups::list(&root);
        let saved = sets.iter().flat_map(|s| s.files.iter()).find(|s| s.name == "Fancy-1.0.zip").unwrap().clone();
        assert_eq!((saved.change, saved.now.as_deref()), (crate::backups::Change::Updated, Some("Fancy-1.1.zip")));
        crate::undo::undo(&mut inst, &saved).unwrap();
        assert!(dir.join("Fancy-1.0.zip").exists());
        let back = fs::read_to_string(root.join("options.txt")).unwrap();
        assert_eq!(back, opts(r#""vanilla","file/Under.zip","file/Fancy-1.0.zip","mod_resources","file/Top.zip""#));
        let _ = fs::remove_dir_all(&t);
    }

    /// A loader's pack keeps its place in Paxi's load order when its update
    /// gets a new file name.
    #[test]
    fn paxi_load_order_keeps_the_place_of_an_updated_pack() {
        let t = std::env::temp_dir().join(format!("hopper-loose-paxi-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        let (root, dl) = (t.join("inst"), t.join("fetched"));
        let paxi = root.join("config/paxi/resourcepacks");
        fs::create_dir_all(&paxi).unwrap();
        fs::create_dir_all(&dl).unwrap();
        fs::write(root.join("config/paxi/resourcepack_load_order.json"), r#"{"loadOrder":["A.zip","Fancy-1.0.zip","Z.zip"]}"#).unwrap();
        fs::write(paxi.join("Fancy-1.0.zip"), b"old").unwrap();
        let m = cf::Mod { id: 5, name: "Fancy".into(), slug: "fancy".into(), class_id: Some(cf::CLASS_RESOURCE_PACKS), ..Default::default() };
        let f = cf::File { id: 9, file_name: "Fancy-1.1.zip".into(), file_length: 3, ..Default::default() };
        let p = loose_pending(&root, &paxi, &m, &f, Some(&paxi.join("Fancy-1.0.zip"))).unwrap();
        crate::modpack::add_pending(&root, &[p]).unwrap();
        fs::write(dl.join("Fancy-1.1.zip"), b"new").unwrap();
        let mut inst = Instance { root: root.clone(), name: "t".into(), ..Default::default() };
        crate::modpack::place_downloads(&mut inst, &dl).unwrap();
        assert_eq!(crate::pack_where::paxi_order(&inst, cf::CLASS_RESOURCE_PACKS).unwrap(), ["A.zip", "Fancy-1.1.zip", "Z.zip"]);
        let _ = fs::remove_dir_all(&t);
    }
}

#[cfg(test)]
mod pack_name_tests {
    use super::pack_search_name;

    #[test]
    fn drops_versions() {
        assert_eq!(pack_search_name("ExtraDataModels-1.21-4.3"), "Extra Data Models");
        assert_eq!(pack_search_name("AntiBlindnessDarkness-1.21_v2.zip"), "Anti Blindness Darkness");
        assert_eq!(pack_search_name("BotanyMinecolonies.zip"), "Botany Minecolonies");
        assert_eq!(pack_search_name("tnp_data"), "tnp data");
        assert_eq!(pack_search_name("Better Trades [1.21.1-1.3.0].zip"), "Better Trades");
    }

    /// A repacked pack is still known by the exact name of a file its
    /// project published.
    #[test]
    fn finds_file_by_exact_name() {
        use crate::cf::File;
        let f = |id: u64, n: &str| File { id, file_name: n.into(), ..Default::default() };
        let files = [f(1, "The Brazilian Project [1.21.1-1.5.2].zip"), f(2, "The Brazilian Project [1.21.1-1.3.0].zip")];
        let hit = |n: &str| super::file_named(&files, n).map(|x| x.id);
        assert_eq!(hit("The Brazilian Project [1.21.1-1.3.0].zip"), Some(2));
        assert_eq!(hit("The Brazilian Project [1.21.1-1.3.0].zip.disabled"), Some(2));
        assert_eq!(hit("the brazilian project [1.21.1-1.5.2].ZIP"), Some(1));
        assert_eq!(hit("The Brazilian Project [1.21.1-1.4.0].zip"), None);
    }

    /// A pack switched off (renamed to .disabled) is looked up and keyed
    /// as the same pack, so it keeps its icon, author and link.
    #[test]
    fn disabled_is_the_same_pack() {
        use super::enabled_path;
        use std::path::Path;
        assert_eq!(pack_search_name("Pretty X Smart Pipez.zip.disabled"), "Pretty X Smart Pipez");
        assert_eq!(pack_search_name("Pretty X Smart Pipez.zip.disabled"), pack_search_name("Pretty X Smart Pipez.zip"));
        let dir = Path::new("config/paxi/resourcepacks");
        assert_eq!(enabled_path(&dir.join("a b.zip.disabled")), dir.join("a b.zip"));
        assert_eq!(enabled_path(&dir.join("a b.zip")), dir.join("a b.zip"));
        assert_eq!(enabled_path(&dir.join("tnp_resources")), dir.join("tnp_resources"));
    }
}

#[cfg(test)]
mod pack_check_tests {
    use super::*;

    #[test]
    fn without_a_key_curseforge_packs_are_skipped_and_modrinth_ones_are_not_in_the_way() {
        let pack = |id| (PackRef { project_id: id, ..Default::default() }, "1.21.1".to_string(), 1);
        let packs = [pack(925200), pack(crate::modrinth::num_id("AABBCCDD")), pack(0)];
        assert_eq!(curseforge_packs(&packs, true), [925200]);
        // Nothing to ask CurseForge, so its missing key can't fail the check.
        assert!(curseforge_packs(&packs, false).is_empty());
    }
}
