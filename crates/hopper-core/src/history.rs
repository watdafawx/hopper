//! The change log: every file a sync copied or removed, with undo and redo.
//! Ported from mod-sync's change log. Undo restores from the backup taken
//! when the change ran; nothing is undone without one.

use crate::model::{SyncOp, SyncResult};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    /// Written to `to` from `from`; `backup` holds what `to` had before.
    Copied,
    /// `from` was removed; `backup` holds it.
    Removed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Change {
    pub id: u64,
    /// Changes made by one sync share a batch.
    pub batch: u64,
    pub time: String,
    pub action: Action,
    /// "server" or "client": the side that was written.
    pub side: String,
    /// The path shown, relative to the side's root.
    pub label: String,
    pub from: Option<PathBuf>,
    pub to: Option<PathBuf>,
    pub backup: Option<PathBuf>,
    /// Where undo and redo keep the files they replace.
    pub backup_root: PathBuf,
    /// The server the sync was for, to show its history.
    pub server: PathBuf,
    pub undone: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Log {
    next: u64,
    changes: Vec<Change>,
}

const KEEP: usize = 1000;

static LOG: Mutex<Option<Log>> = Mutex::new(None);

fn path() -> Option<PathBuf> {
    crate::paths::dirs().map(|d| d.data_dir().join("history.json"))
}

fn read<R>(f: impl FnOnce(&Log) -> R) -> R {
    let mut g = LOG.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(load))
}

fn load() -> Log {
    path()
        .and_then(|p| fs::read(p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Runs `f` on the log and saves it.
fn with<R>(f: impl FnOnce(&mut Log) -> R) -> R {
    let mut g = LOG.lock().unwrap_or_else(|e| e.into_inner());
    let log = g.get_or_insert_with(load);
    let r = f(log);
    if let Some(p) = path() {
        if let Some(dir) = p.parent() {
            let _ = fs::create_dir_all(dir);
        }
        if let Ok(b) = serde_json::to_vec(&*log) {
            let tmp = p.with_extension("json.tmp");
            if fs::write(&tmp, b).is_ok() {
                let _ = fs::rename(tmp, &p);
            }
        }
    }
    r
}

fn label(root: &Path, p: &Path) -> String {
    p.strip_prefix(root)
        .unwrap_or(p)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Records the successful results of one sync run. `root` is the side that
/// was written (it also holds the backups).
pub fn record(server: &Path, side: &str, root: &Path, results: &[SyncResult]) {
    let done: Vec<&SyncResult> = results.iter().filter(|r| r.ok).collect();
    if done.is_empty() {
        return;
    }
    with(|log| {
        log.next += 1;
        let batch = log.next;
        let time = crate::time::now_iso();
        for r in done {
            log.next += 1;
            let (action, from, to, shown) = match &r.op {
                SyncOp::Copy { src, dst } => {
                    (Action::Copied, Some(src.clone()), Some(dst.clone()), dst)
                }
                SyncOp::Delete { path } | SyncOp::Retire { path, .. } => (Action::Removed, Some(path.clone()), None, path),
                // A jar turned off or on stays where it was: nothing to undo
                // here (it's switched back like any other mod).
                SyncOp::Disable { .. } | SyncOp::Enable { .. } => continue,
            };
            log.changes.insert(
                0,
                Change {
                    id: log.next,
                    batch,
                    time: time.clone(),
                    action,
                    side: side.to_string(),
                    label: label(root, shown),
                    from,
                    to,
                    backup: r.backup.clone(),
                    backup_root: root.to_path_buf(),
                    server: server.to_path_buf(),
                    undone: false,
                },
            );
        }
        log.changes.truncate(KEEP);
    });
}

/// One sync, said in a line.
#[derive(Clone, Debug, PartialEq)]
pub struct Recent {
    /// "Updated 2 mods, removed 1 mod"
    pub what: String,
    /// "alpha, bravo, golf"
    pub names: String,
    pub time: String,
    /// What Undo takes back; empty once undone or when nothing was kept.
    pub undo: Vec<u64>,
    /// What Redo brings back, when the whole sync was undone.
    pub redo: Vec<u64>,
}

/// The last `n` syncs for one server, newest first.
pub fn recent(server: &Path, n: usize) -> Vec<Recent> {
    let changes = for_server(server);
    changes.chunk_by(|a, b| a.batch == b.batch).take(n).map(summarize).collect()
}

/// A mod update is two changes (old jar removed, new one copied): they count
/// as one "Updated".
fn summarize(batch: &[Change]) -> Recent {
    let file = |c: &Change| c.label.rsplit('/').next().unwrap_or_default().to_string();
    let jar = |c: &Change| c.label.starts_with("mods/");
    let name = |c: &Change| if jar(c) { crate::serverpack::jar_stem(&file(c)) } else { file(c) };
    // (verb, mods, files), in the order they read.
    let mut counts = [("added", 0, 0), ("updated", 0, 0), ("removed", 0, 0), ("sent", 0, 0), ("copied to your pack", 0, 0)];
    let mut names: Vec<String> = Vec::new();
    for c in batch {
        let twin = |a: Action| batch.iter().any(|o| o.id != c.id && o.action == a && o.side == c.side && jar(o) && name(o) == name(c));
        // The old jar of an update is told by its new one.
        if jar(c) && c.action == Action::Removed && twin(Action::Copied) {
            continue;
        }
        let verb = if c.side == "client" {
            4
        } else if c.action == Action::Removed {
            2
        } else if jar(c) && (c.backup.is_some() || twin(Action::Removed)) {
            1
        } else if jar(c) {
            0
        } else {
            3
        };
        if jar(c) {
            counts[verb].1 += 1;
        } else {
            counts[verb].2 += 1;
        }
        let n = name(c);
        if !names.contains(&n) {
            names.push(n);
        }
    }
    let many = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    let mut what = counts
        .iter()
        .filter(|(_, m, f)| m + f > 0)
        .map(|&(verb, m, f)| {
            let of: Vec<String> = [(m, "mod"), (f, "file")].iter().filter(|x| x.0 > 0).map(|&(n, w)| many(n, w)).collect();
            match verb {
                "copied to your pack" => format!("copied {} to your pack", of.join(" and ")),
                v => format!("{v} {}", of.join(" and ")),
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    if let Some(first) = what.get(..1) {
        what = first.to_uppercase() + &what[1..];
    }
    let undo = batch
        .iter()
        .filter(|c| !c.undone && (c.action == Action::Copied || c.backup.is_some()))
        .map(|c| c.id)
        .collect();
    let redo = if batch.iter().all(|c| c.undone) { batch.iter().map(|c| c.id).collect() } else { Vec::new() };
    Recent { what, names: names.join(", "), time: batch.first().map(|c| c.time.clone()).unwrap_or_default(), undo, redo }
}

/// Changes for one server, newest first.
pub fn for_server(server: &Path) -> Vec<Change> {
    read(|log| {
        log.changes
            .iter()
            .filter(|c| c.server == server)
            .cloned()
            .collect()
    })
}

pub fn clear(server: &Path) {
    with(|log| log.changes.retain(|c| c.server != server));
}

fn copy_over(src: &Path, dst: &Path) -> anyhow::Result<()> {
    if let Some(p) = dst.parent() {
        fs::create_dir_all(p)?;
    }
    fs::copy(src, dst)?;
    Ok(())
}

fn undo_one(c: &mut Change) -> anyhow::Result<()> {
    match c.action {
        Action::Copied => {
            let to =
                c.to.as_ref()
                    .ok_or_else(|| anyhow::anyhow!("no destination recorded"))?;
            // Its old copy may have been cleaned up (backup retention):
            // say so before touching anything.
            if let Some(b) = &c.backup {
                if !crate::backups::exists(b) {
                    anyhow::bail!("{}: its old copy was cleaned up from History", c.label);
                }
                crate::backups::materialize(b)?;
            }
            // Keep the synced copy so redo works even if the source changed.
            let kept = crate::sync::backup_into(&c.backup_root, to)?;
            if let Some(b) = &c.backup {
                copy_over(b, to)?;
            }
            // Redo restores the synced copy, not whatever the source is now.
            if let Some(k) = kept {
                c.from = Some(k);
            }
        }
        Action::Removed => {
            let b = c
                .backup
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("no copy was kept for {}", c.label))?;
            let from = c
                .from
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("original location unknown"))?;
            if !crate::backups::exists(b) {
                anyhow::bail!("{}: its copy was cleaned up from History", c.label);
            }
            crate::backups::materialize(b)?;
            copy_over(b, from)?;
        }
    }
    c.undone = true;
    Ok(())
}

fn redo_one(c: &mut Change) -> anyhow::Result<()> {
    match c.action {
        Action::Copied => {
            let (from, to) = c
                .from
                .clone()
                .zip(c.to.clone())
                .ok_or_else(|| anyhow::anyhow!("missing source or destination"))?;
            if !from.exists() {
                anyhow::bail!("{} is gone", from.display());
            }
            let kept = crate::sync::backup_into(&c.backup_root, &to)?;
            copy_over(&from, &to)?;
            if kept.is_some() {
                c.backup = kept;
            }
        }
        Action::Removed => {
            let from = c
                .from
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("original location unknown"))?;
            c.backup = crate::sync::backup_into(&c.backup_root, from)?.or(c.backup.take());
        }
    }
    c.undone = false;
    Ok(())
}

/// Undoes (or redoes) the given changes, newest first for undo and oldest
/// first for redo so a version swap unwinds in order. Returns the errors.
pub fn apply(ids: &[u64], undo: bool) -> Vec<String> {
    let before: Vec<Change> = read(|log| log.changes.iter().filter(|c| ids.contains(&c.id)).cloned().collect());
    // A server reached over SFTP / FTP: Hopper's copy changes, then the server.
    let mirrored = before.iter().find_map(|c| c.to.as_ref().or(c.from.as_ref()).filter(|p| crate::remotefs::mirror_of(p).is_some()));
    let Some(path) = mirrored else { return apply_here(ids, undo) };
    crate::remotefs::synced(path, || Ok(apply_here(ids, undo))).unwrap_or_else(|e| {
        // Nothing reached the server: the entries are as they were.
        with(|log| {
            for c in &mut log.changes {
                if let Some(was) = before.iter().find(|b| b.id == c.id) {
                    *c = was.clone();
                }
            }
        });
        vec![format!("{e:#}")]
    })
}

/// [`apply`] to the files on this PC.
fn apply_here(ids: &[u64], undo: bool) -> Vec<String> {
    with(|log| {
        let mut idx: Vec<usize> = log
            .changes
            .iter()
            .enumerate()
            .filter(|(_, c)| ids.contains(&c.id) && c.undone != undo)
            .map(|(i, _)| i)
            .collect();
        if !undo {
            idx.reverse();
        }
        let mut errors = Vec::new();
        for i in idx {
            let c = &mut log.changes[i];
            let r = if undo { undo_one(c) } else { redo_one(c) };
            if let Err(e) = r {
                errors.push(format!("{}: {e:#}", c.label));
            }
        }
        errors
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hopper-hist-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_sync_reads_as_one_line() {
        let c = |id: u64, action: Action, label: &str, undone: bool| Change {
            id,
            batch: 1,
            time: "t".into(),
            action,
            side: "server".into(),
            label: label.into(),
            from: None,
            to: None,
            backup: (action == Action::Removed || label.starts_with("config/")).then(|| PathBuf::from("b")),
            backup_root: PathBuf::new(),
            server: PathBuf::new(),
            undone,
        };
        let r = summarize(&[
            c(1, Action::Removed, "mods/alpha-2.0.2.jar", false),
            c(2, Action::Copied, "mods/alpha-2.0.3.jar", false),
            c(3, Action::Copied, "mods/charlie-3.0.0.jar", false),
            c(4, Action::Removed, "mods/golf-1.0.0.jar", false),
            c(7, Action::Removed, "mods/bravo-1.13-neoforge.jar", false),
            c(8, Action::Copied, "mods/bravo-1.14-neoforge.jar", false),
            c(5, Action::Copied, "config/a.toml", false),
        ]);
        assert_eq!(r.what, "Added 1 mod, updated 2 mods, removed 1 mod, sent 1 file");
        assert_eq!(r.names, "alpha, charlie, golf, bravo, a.toml");
        assert_eq!(r.undo, [1, 2, 3, 4, 7, 8, 5]);
        assert!(r.redo.is_empty());
        let gone = summarize(&[c(6, Action::Removed, "mods/x-1.0.jar", true)]);
        assert!(gone.undo.is_empty());
        assert_eq!(gone.redo, [6]);
    }

    #[test]
    fn undo_and_redo_a_copy_over_an_existing_file() {
        let root = tmp("copy");
        let (src, dst) = (root.join("client.toml"), root.join("server/config/a.toml"));
        fs::create_dir_all(dst.parent().unwrap()).unwrap();
        fs::write(&src, "new").unwrap();
        fs::write(&dst, "old").unwrap();
        let backup = crate::sync::backup_into(&root.join("server"), &dst).unwrap();
        fs::copy(&src, &dst).unwrap();
        let mut c = Change {
            id: 1,
            batch: 1,
            time: String::new(),
            action: Action::Copied,
            side: "server".into(),
            label: "config/a.toml".into(),
            from: Some(src.clone()),
            to: Some(dst.clone()),
            backup,
            backup_root: root.join("server"),
            server: root.join("server"),
            undone: false,
        };
        undo_one(&mut c).unwrap();
        assert_eq!(fs::read_to_string(&dst).unwrap(), "old");
        // The source changes after the undo; redo still restores the synced copy.
        fs::write(&src, "newer").unwrap();
        redo_one(&mut c).unwrap();
        assert_eq!(fs::read_to_string(&dst).unwrap(), "new");
        undo_one(&mut c).unwrap();
        assert_eq!(fs::read_to_string(&dst).unwrap(), "old");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn undo_a_copy_of_a_new_file_removes_it() {
        let root = tmp("new");
        let (src, dst) = (root.join("a.jar"), root.join("server/mods/a.jar"));
        fs::create_dir_all(dst.parent().unwrap()).unwrap();
        fs::write(&src, "x").unwrap();
        fs::copy(&src, &dst).unwrap();
        let mut c = Change {
            id: 1,
            batch: 1,
            time: String::new(),
            action: Action::Copied,
            side: "server".into(),
            label: "mods/a.jar".into(),
            from: Some(src),
            to: Some(dst.clone()),
            backup: None,
            backup_root: root.join("server"),
            server: root.join("server"),
            undone: false,
        };
        undo_one(&mut c).unwrap();
        assert!(!dst.exists());
        redo_one(&mut c).unwrap();
        assert_eq!(fs::read_to_string(&dst).unwrap(), "x");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn undo_a_removal_restores_it() {
        let root = tmp("rm");
        let f = root.join("server/mods/old.jar");
        fs::create_dir_all(f.parent().unwrap()).unwrap();
        fs::write(&f, "old").unwrap();
        let backup = crate::sync::backup_into(&root.join("server"), &f).unwrap();
        assert!(!f.exists());
        let mut c = Change {
            id: 1,
            batch: 1,
            time: String::new(),
            action: Action::Removed,
            side: "server".into(),
            label: "mods/old.jar".into(),
            from: Some(f.clone()),
            to: None,
            backup,
            backup_root: root.join("server"),
            server: root.join("server"),
            undone: false,
        };
        undo_one(&mut c).unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap(), "old");
        redo_one(&mut c).unwrap();
        assert!(!f.exists());
        // Its copy pruned from backups: undo says so and changes nothing.
        fs::remove_dir_all(root.join("server").join(crate::sync::BACKUP_DIR)).unwrap();
        let e = undo_one(&mut c).unwrap_err().to_string();
        assert!(e.contains("cleaned up"), "{e}");
        assert!(!c.undone && !f.exists());
        let _ = fs::remove_dir_all(&root);
    }
}
