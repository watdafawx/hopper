//! World backups made by a backup mod (SimpleBackups, FTB Backups, Advanced
//! Backups, Textile Backup…): which one a server or instance has, where it
//! keeps its backups, and restoring a full one.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// A backup mod Hopper knows.
struct Known {
    /// Matched against jar names (lowercase, without `-`, `_` or spaces).
    jar: &'static str,
    name: &'static str,
    /// Its config file (in `config/`) and the key naming the folder.
    config: &'static str,
    key: &'static str,
    /// Where it backs up when the config doesn't say.
    default_dir: &'static str,
    /// The console command that backs up now (without the slash).
    command: Option<&'static str>,
}

/// Most specific first: `ftbbackups2` before `ftbbackups`.
const KNOWN: &[Known] = &[
    Known {
        jar: "simplebackups",
        name: "SimpleBackups",
        config: "simplebackups-common.toml",
        key: "outputPath",
        default_dir: "simplebackups",
        command: Some("simplebackups backup start"),
    },
    Known {
        jar: "ftbbackups3",
        name: "FTB Backups 3",
        config: "ftbbackups3.snbt",
        key: "backup_location",
        default_dir: "backups",
        command: None,
    },
    Known {
        jar: "ftbbackups2",
        name: "FTB Backups 2",
        config: "ftbbackups2.json",
        key: "backup_location",
        default_dir: "backups",
        command: Some("backup start"),
    },
    Known {
        jar: "ftbbackups",
        name: "FTB Backups",
        config: "ftbbackups.cfg",
        key: "folder",
        default_dir: "backups",
        command: None,
    },
    Known {
        jar: "advancedbackups",
        name: "Advanced Backups",
        config: "AdvancedBackups.properties",
        key: "config.advancedbackups.path",
        default_dir: "backups",
        command: Some("backup start"),
    },
    Known {
        jar: "textilebackup",
        name: "Textile Backup",
        config: "textile_backup.json5",
        key: "path",
        default_dir: "backup",
        command: Some("backup start"),
    },
    Known {
        jar: "aromabackup",
        name: "AromaBackup",
        config: "aromabackup.cfg",
        key: "backupFolder",
        default_dir: "backups",
        command: None,
    },
];

/// The folders backup mods write to when Hopper can't tell which mod it is
/// (its jar is gone with a pack update, or was renamed): the folder name says
/// what made it. "backup" is Textile Backup's.
const KNOWN_DIRS: &[(&str, &str)] = &[
    ("simplebackups", "SimpleBackups"),
    ("backups", "Backups folder"),
    ("backup", "Backup folder"),
];

/// A backup mod found in a server or instance, and its backups.
#[derive(Clone, Debug, PartialEq)]
pub struct ModBackups {
    /// "SimpleBackups".
    pub mod_name: String,
    /// Where it keeps backups (it may not exist yet).
    pub dir: PathBuf,
    /// Newest first.
    pub files: Vec<BackupFile>,
    /// The console command that backs up now, when Hopper knows it.
    pub command: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BackupFile {
    pub path: PathBuf,
    /// The path under the mod's folder, for showing.
    pub name: String,
    pub size: u64,
    /// Seconds since the epoch.
    pub modified: i64,
}

impl BackupFile {
    /// Only the files changed since an earlier backup: it can't be
    /// restored by itself.
    pub fn partial(&self) -> bool {
        let n = self.name.to_lowercase();
        ["partial", "incremental", "differential"].iter().any(|w| n.contains(w))
    }

    /// Hopper can restore zips; other archives are left to the mod.
    pub fn restorable(&self) -> bool {
        !self.partial() && self.name.to_lowercase().ends_with(".zip")
    }
}

/// The world folder a backup belongs to: the folder it sits in, when that
/// folder holds its zips (`simplebackups/world/…`). `None` when it lies
/// straight in the mod's folder.
pub fn world_of(file: &BackupFile) -> Option<&str> {
    let (head, _) = file.name.split_once('/')?;
    (!head.is_empty()).then_some(head)
}

/// The folder under `root` a restore of `file` replaces: the world it was
/// taken of, never whatever `level-name` points at now (another world by
/// then would be lost under this one's name).
pub fn world_dir(root: &Path, file: &BackupFile) -> Option<PathBuf> {
    world_of(file).map(|w| root.join(w))
}

impl ModBackups {
    /// The backups by the world folder they hold, newest first, in the order
    /// each world first shows (its newest backup); "" for those lying
    /// straight in the folder.
    pub fn by_world(&self) -> Vec<(String, Vec<&BackupFile>)> {
        let mut out: Vec<(String, Vec<&BackupFile>)> = Vec::new();
        for f in &self.files {
            let world = world_of(f).unwrap_or("").to_string();
            match out.iter_mut().find(|(w, _)| *w == world) {
                Some((_, list)) => list.push(f),
                None => out.push((world, vec![f])),
            }
        }
        out
    }
}

fn squash(s: &str) -> String {
    s.to_lowercase().replace(['-', '_', ' '], "")
}

/// The value of `key` in a TOML, JSON(5), SNBT or properties file.
fn config_value(text: &str, key: &str) -> Option<String> {
    for line in text.lines() {
        let l = line.trim().trim_start_matches('"');
        if l.starts_with('#') || l.starts_with("//") {
            continue;
        }
        let Some(rest) = l.strip_prefix(key) else { continue };
        let rest = rest.trim_start_matches('"').trim_start();
        let Some(rest) = rest.strip_prefix(['=', ':']) else { continue };
        let v = rest.trim().trim_end_matches(',').trim().trim_matches('"').trim();
        if !v.is_empty() {
            return Some(v.to_string());
        }
    }
    None
}

/// Archives under `dir` (a few folders deep), newest first.
fn archives(dir: &Path) -> Vec<BackupFile> {
    fn walk(base: &Path, dir: &Path, depth: u32, out: &mut Vec<BackupFile>) {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() {
                if depth < 3 {
                    walk(base, &p, depth + 1, out);
                }
                continue;
            }
            let lower = p.to_string_lossy().to_lowercase();
            let archive = [".zip", ".tar.gz", ".tgz", ".tar.zst", ".tar.xz", ".tar", ".7z"]
                .iter()
                .any(|x| lower.ends_with(x));
            if !archive || m.len() == 0 {
                continue;
            }
            out.push(BackupFile {
                name: p
                    .strip_prefix(base)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .replace('\\', "/"),
                size: m.len(),
                modified: m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs() as i64),
                path: p,
            });
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, 0, &mut out);
    out.sort_by_key(|f| std::cmp::Reverse(f.modified));
    out
}

/// A Hopper Server's `/backupmods` reply as [`ModBackups`]. Paths are
/// relative to the server folder there, for showing only.
pub fn from_reply(v: &serde_json::Value) -> Vec<ModBackups> {
    let s = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_string();
    v["mods"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| {
            let dir = PathBuf::from(s(&m["dir"]));
            let files = m["files"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|f| {
                    let name = s(&f["name"]);
                    BackupFile {
                        path: dir.join(&name),
                        size: f["size"].as_u64().unwrap_or(0),
                        modified: f["modified"].as_i64().unwrap_or(0),
                        name,
                    }
                })
                .collect();
            ModBackups { mod_name: s(&m["mod"]), command: m["command"].as_str().map(str::to_string), dir, files }
        })
        .collect()
}

/// The backup mods in `root` (a server or instance folder), with their
/// backups. A mod's own folder counts even with no jar to match (its jar is
/// gone after a pack update, or was renamed): the pack still has the zips.
pub fn detect(root: &Path) -> Vec<ModBackups> {
    let jars: Vec<String> = fs::read_dir(root.join("mods"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| squash(&e.file_name().to_string_lossy()))
        .filter(|n| n.ends_with(".jar"))
        .collect();
    let mut out: Vec<ModBackups> = Vec::new();
    for jar in &jars {
        let Some(k) = KNOWN.iter().find(|k| jar.contains(k.jar)) else { continue };
        if out.iter().any(|m| m.mod_name == k.name) {
            continue;
        }
        let configured = fs::read_to_string(root.join("config").join(k.config))
            .ok()
            .and_then(|t| config_value(&t, k.key));
        let dir = match configured {
            Some(c) if Path::new(&c).is_absolute() => PathBuf::from(c),
            Some(c) => root.join(c.trim_start_matches("./")),
            None => root.join(k.default_dir),
        };
        out.push(ModBackups {
            mod_name: k.name.to_string(),
            files: archives(&dir),
            dir,
            command: k.command.map(str::to_string),
        });
    }
    // Folders whose mod Hopper can't name: add them unless one already
    // points there.
    for (folder, name) in KNOWN_DIRS {
        let dir = root.join(folder);
        if !dir.is_dir() || out.iter().any(|m| m.dir == dir) {
            continue;
        }
        // An empty folder (or one no backup mod ever filled) says nothing.
        let files = archives(&dir);
        if files.is_empty() {
            continue;
        }
        out.push(ModBackups {
            mod_name: name.to_string(),
            files,
            dir,
            command: None,
        });
    }
    out
}

/// The backup `name` in the folder of the mod called `mod` under `root`:
/// what a panel or window asks for by name, so no path ever comes from one.
pub fn find(root: &Path, mod_name: &str, name: &str) -> Option<BackupFile> {
    detect(root)
        .into_iter()
        .find(|m| m.mod_name == mod_name)?
        .files
        .into_iter()
        .find(|f| f.name.replace('\\', "/") == name.replace('\\', "/"))
}

/// Removes a backup by moving it under `<root>/.hopper-backups/removed/`, so
/// it can still be found by hand (backups are big and often the only copy of
/// a world), and records the removal in History. Returns where it went.
pub fn remove(root: &Path, file: &BackupFile) -> anyhow::Result<PathBuf> {
    remove_by(root, file, &crate::actor::Who::you())
}

/// Like [`remove`], attributing the History entry to `who`.
pub fn remove_by(root: &Path, file: &BackupFile, who: &crate::actor::Who) -> anyhow::Result<PathBuf> {
    let dir = root.join(crate::sync::BACKUP_DIR).join("removed");
    fs::create_dir_all(&dir)?;
    let stamp = crate::time::now_iso().replace([':', '.'], "-");
    let base = file
        .name
        .replace('\\', "/")
        .replace('/', "-");
    let dest_name = format!("{stamp}-{base}");
    let dest = dir.join(&dest_name);
    if fs::rename(&file.path, &dest).is_err() {
        // Another drive (a mod configured to back up elsewhere): copy, then
        // drop the original.
        fs::copy(&file.path, &dest)?;
        fs::remove_file(&file.path)?;
    }
    let _ = crate::actor::note_backup(
        root,
        crate::actor::Did::BackupRemoved,
        &file.name,
        &format!("Kept in .hopper-backups/removed/{dest_name}."),
        who,
    );
    Ok(dest)
}

/// The folder in `zip` holding `level.dat` ("world/", or "" when the
/// world's files are at the top).
pub(crate) fn world_prefix(z: &mut zip::ZipArchive<fs::File>) -> Option<String> {
    (0..z.len())
        .filter_map(|i| z.name_for_index(i).map(str::to_string))
        .filter_map(|n| {
            let n = n.replace('\\', "/");
            let prefix = n.strip_suffix("level.dat")?;
            (prefix.is_empty() || prefix.ends_with('/')).then(|| prefix.to_string())
        })
        .min_by_key(|p| p.len())
}

/// Replaces `world` with the world in a full backup zip. The current world
/// is moved to `<root>/.hopper-backups/before-restore/` first, and the
/// restore is recorded in History. The server must be stopped.
pub fn restore(root: &Path, world: &Path, backup: &BackupFile) -> anyhow::Result<PathBuf> {
    restore_by(root, world, backup, &crate::actor::Who::you())
}

/// Like [`restore`], attributing the History entry to `who`.
pub fn restore_by(root: &Path, world: &Path, backup: &BackupFile, who: &crate::actor::Who) -> anyhow::Result<PathBuf> {
    if backup.partial() {
        anyhow::bail!(
            "{} only has the files changed since an earlier backup. Restore it with the mod.",
            backup.name
        );
    }
    let mut z = zip::ZipArchive::new(fs::File::open(&backup.path)?)?;
    let Some(prefix) = world_prefix(&mut z) else {
        anyhow::bail!("{} has no world in it (no level.dat).", backup.name);
    };
    let name = world
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "world".into());
    // Unpack next to the world first, so a failure leaves it untouched.
    let tmp = root.join(format!(".hopper-restore-{name}"));
    if tmp.exists() {
        fs::remove_dir_all(&tmp)?;
    }
    let r = (|| -> anyhow::Result<()> {
        for i in 0..z.len() {
            let mut f = z.by_index(i)?;
            let Some(rel) = f.enclosed_name() else { continue };
            let rel = rel.to_string_lossy().replace('\\', "/");
            let Some(rel) = rel.strip_prefix(&prefix) else { continue };
            if rel.is_empty() {
                continue;
            }
            let dest = tmp.join(rel);
            if f.is_dir() {
                fs::create_dir_all(&dest)?;
                continue;
            }
            if let Some(p) = dest.parent() {
                fs::create_dir_all(p)?;
            }
            let mut buf = Vec::with_capacity(f.size() as usize);
            f.read_to_end(&mut buf)?;
            fs::File::create(&dest)?.write_all(&buf)?;
        }
        Ok(())
    })();
    if let Err(e) = r {
        let _ = fs::remove_dir_all(&tmp);
        return Err(e);
    }
    let kept = if world.exists() {
        let stamp = crate::time::now_iso().replace([':', '.'], "-");
        let dir = root.join(crate::sync::BACKUP_DIR).join("before-restore");
        fs::create_dir_all(&dir)?;
        let kept = dir.join(format!("{name}-{stamp}"));
        fs::rename(world, &kept)?;
        Some(kept)
    } else {
        None
    };
    if let Err(e) = fs::rename(&tmp, world) {
        // Put the old world back.
        if let Some(k) = &kept {
            let _ = fs::rename(k, world);
        }
        return Err(e.into());
    }
    let note = match &kept {
        Some(k) => {
            let kname = k.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            format!("Restored from {}. Previous world kept in .hopper-backups/before-restore/{kname}.", backup.name)
        }
        None => format!("Restored from {}.", backup.name),
    };
    let _ = crate::actor::note_backup(root, crate::actor::Did::Restored, &name, &note, who);
    Ok(kept.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zip_with(path: &Path, files: &[&str]) {
        let mut z = zip::ZipWriter::new(fs::File::create(path).unwrap());
        for f in files {
            z.start_file(*f, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(f.as_bytes()).unwrap();
        }
        z.finish().unwrap();
    }

    #[test]
    fn a_backup_restores_over_its_own_world() {
        let f = |name: &str| BackupFile { path: PathBuf::new(), name: name.into(), size: 1, modified: 0 };
        let root = Path::new("srv");
        assert_eq!(world_dir(root, &f("old/2026.zip")), Some(root.join("old")));
        assert_eq!(world_dir(root, &f("2026.zip")), None, "nothing says which world");
    }

    #[test]
    fn reads_a_hopper_servers_list() {
        let v = serde_json::json!({ "mods": [{ "mod": "SimpleBackups", "dir": "simplebackups", "command": null,
            "files": [{ "name": "world/x.zip", "size": 7, "modified": 5 }] }] });
        let m = from_reply(&v);
        assert_eq!((m[0].mod_name.as_str(), m[0].command.as_deref()), ("SimpleBackups", None));
        let f = &m[0].files[0];
        assert_eq!((world_of(f), f.size, f.modified, f.restorable()), (Some("world"), 7, 5, true));
    }

    #[test]
    fn reads_config_values() {
        assert_eq!(config_value("#x\noutputPath = \"backups\"\n", "outputPath").as_deref(), Some("backups"));
        assert_eq!(
            config_value("{\n  \"backup_location\": \"G:/b\",\n}", "backup_location").as_deref(),
            Some("G:/b")
        );
        assert_eq!(
            config_value("config.advancedbackups.path=./backups\n", "config.advancedbackups.path").as_deref(),
            Some("./backups")
        );
        assert_eq!(config_value("# outputPath = \"x\"", "outputPath"), None);
    }

    #[test]
    fn finds_simplebackups_and_restores() {
        let root = std::env::temp_dir().join(format!("hopper-backupmods-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("mods")).unwrap();
        fs::create_dir_all(root.join("config")).unwrap();
        fs::write(root.join("mods/SimpleBackups-1.21-4.0.30.jar"), "").unwrap();
        fs::write(root.join("mods/jei.jar"), "").unwrap();
        fs::write(root.join("config/simplebackups-common.toml"), "outputPath = \"backups\"\n").unwrap();
        fs::create_dir_all(root.join("backups/world")).unwrap();
        let full = root.join("backups/world/world_2026-10-09_16-30-12.zip");
        zip_with(&full, &["world/level.dat", "world/region/r.0.0.mca"]);
        fs::write(root.join("backups/notes.txt"), "x").unwrap();

        let found = detect(&root);
        assert_eq!(found.len(), 1);
        let m = &found[0];
        assert_eq!(m.mod_name, "SimpleBackups");
        assert_eq!(m.dir, root.join("backups"));
        assert_eq!(m.files.len(), 1);
        assert_eq!(m.files[0].name, "world/world_2026-10-09_16-30-12.zip");
        assert!(m.files[0].restorable());

        let world = root.join("world");
        fs::create_dir_all(&world).unwrap();
        fs::write(world.join("level.dat"), "new").unwrap();
        let kept = restore(&root, &world, &m.files[0]).unwrap();
        assert_eq!(fs::read_to_string(world.join("level.dat")).unwrap(), "world/level.dat");
        assert!(world.join("region/r.0.0.mca").exists());
        assert_eq!(fs::read_to_string(kept.join("level.dat")).unwrap(), "new");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn finds_a_folder_with_no_jar_and_groups_by_world() {
        let root = std::env::temp_dir().join(format!("hopper-backupmods3-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("mods")).unwrap();
        // The pack updated and dropped the mod's jar: the zips stay.
        fs::create_dir_all(root.join("simplebackups/world")).unwrap();
        fs::create_dir_all(root.join("simplebackups/world_nether")).unwrap();
        let a = root.join("simplebackups/world/world_2026-10-09_16-30-12.zip");
        let b = root.join("simplebackups/world_nether/world_nether_2026-10-09_16-30-12.zip");
        zip_with(&a, &["world/level.dat"]);
        zip_with(&b, &["world_nether/level.dat"]);
        // A plain "backups" folder counts too, named for what it is.
        fs::create_dir_all(root.join("backups")).unwrap();
        let c = root.join("backups/2026-10-01.zip");
        zip_with(&c, &["world/level.dat"]);
        // An empty one says nothing and isn't listed.
        fs::create_dir_all(root.join("backup")).unwrap();

        let found = detect(&root);
        assert_eq!(found.len(), 2, "{found:#?}");
        let sb = found.iter().find(|m| m.mod_name == "SimpleBackups").unwrap();
        assert!(sb.command.is_none());
        assert_eq!(sb.files.len(), 2);
        let worlds: Vec<String> = sb.by_world().into_iter().map(|(w, _)| w).collect();
        assert_eq!(worlds.len(), 2);
        assert!(worlds.contains(&"world".to_string()) && worlds.contains(&"world_nether".to_string()));
        assert_eq!(world_of(&sb.files[0]).is_some(), true);
        assert!(found.iter().any(|m| m.mod_name == "Backups folder"));
        assert!(!found.iter().any(|m| m.mod_name == "Backup folder"));

        // By name only: no path comes from the caller.
        let f = find(&root, "SimpleBackups", "world/world_2026-10-09_16-30-12.zip").unwrap();
        assert_eq!(f.path, a);
        assert!(find(&root, "SimpleBackups", "../world/level.dat").is_none());

        // Deleting keeps it, under .hopper-backups/removed, and writes a History entry.
        let gone = remove(&root, &f).unwrap();
        assert!(gone.is_file() && !a.exists());
        assert!(gone.to_string_lossy().contains("before") == false);
        let hist = crate::backups::history(&root);
        assert!(hist.iter().flat_map(|s| &s.files).any(|e| {
            e.change == crate::backups::Change::BackupRemoved
                && e.name == "world/world_2026-10-09_16-30-12.zip"
                && e.restore_to.contains(".hopper-backups/removed/")
        }));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn restores_a_world_at_the_top_and_refuses_others() {
        let root = std::env::temp_dir().join(format!("hopper-backupmods2-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let top = root.join("2026-01-01.zip");
        zip_with(&top, &["level.dat", "DIM-1/x"]);
        let f = BackupFile { path: top, name: "2026-01-01.zip".into(), size: 1, modified: 0 };
        restore(&root, &root.join("world"), &f).unwrap();
        assert!(root.join("world/DIM-1/x").exists());
        let hist = crate::backups::history(&root);
        assert!(hist.iter().flat_map(|s| &s.files).any(|e| {
            e.change == crate::backups::Change::Restored
                && e.name == "world"
                && e.restore_to.contains("2026-01-01.zip")
        }));

        let none = root.join("none.zip");
        zip_with(&none, &["readme.txt"]);
        let f = BackupFile { path: none, name: "none.zip".into(), size: 1, modified: 0 };
        assert!(restore(&root, &root.join("world"), &f).is_err());
        assert!(root.join("world/level.dat").exists());

        let part = BackupFile {
            path: root.join("x.zip"),
            name: "world/incremental/x.zip".into(),
            size: 1,
            modified: 0,
        };
        assert!(!part.restorable());
        fs::remove_dir_all(&root).unwrap();
    }
}
