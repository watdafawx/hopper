//! The change log: every file a sync copied or removed, with undo and redo.
//! Ported from mod-sync's change log. Undo restores from the backup taken
//! when the change ran; nothing is undone without one. On a Hopper Server
//! that backup is in the server's trash.

use crate::model::{SyncOp, SyncResult};
use anyhow::Context as _;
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
    /// When (unix seconds); 0 for one undone before Hopper noted it.
    #[serde(default)]
    pub undone_at: i64,
    /// A file on a Hopper Server whose `backup` says what was there before
    /// (`None`: nothing). Entries from before this can't be undone there.
    #[serde(default)]
    pub server_kept: bool,
}

impl Change {
    /// "Undone 14:05", once it is ([`crate::undone::Undone::says`]).
    pub fn undone_says(&self) -> Option<String> {
        let at = crate::undone::Undone { at: self.undone_at, ..Default::default() };
        self.undone.then(|| if self.undone_at == 0 { "Undone".into() } else { at.says() })
    }

    /// The file this change wrote or removed.
    fn target(&self) -> Option<&Path> {
        match self.action {
            Action::Copied => self.to.as_deref(),
            Action::Removed => self.from.as_deref(),
        }
    }

    fn on_hopper_server(&self) -> bool {
        self.target().is_some_and(crate::hopperd::is_remote_root)
    }

    /// Why Undo can't put this back; `None` when it can.
    pub fn blocked(&self) -> Option<&'static str> {
        if !self.on_hopper_server() {
            return (self.action == Action::Removed && self.backup.is_none()).then_some("No copy of it was kept.");
        }
        if !self.server_kept {
            return Some("Synced before Undo worked on a Hopper Server. The old file may be in the server's trash.");
        }
        let named = match &self.backup {
            Some(b) => crate::hopperd::trash_id(b).is_some(),
            None => self.action == Action::Copied,
        };
        (!named).then_some("The server didn't say where it kept the old file. Look in the server's trash.")
    }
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
    let mut log: Log = path()
        .and_then(|p| fs::read(p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    unmark_false_undos(&mut log.changes);
    log
}

/// Hopper used to mark Hopper Server entries undone without changing
/// anything on the server: they're as the sync left them.
fn unmark_false_undos(changes: &mut [Change]) {
    for c in changes.iter_mut().filter(|c| c.undone && !c.server_kept) {
        if c.on_hopper_server() {
            c.undone = false;
        }
    }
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
    if !results.iter().any(|r| r.ok) {
        return;
    }
    with(|log| {
        log.next += 1;
        let batch = log.next;
        for mut c in entries(server, side, root, results) {
            log.next += 1;
            (c.id, c.batch) = (log.next, batch);
            log.changes.insert(0, c);
        }
        log.changes.truncate(KEEP);
    });
}

/// The entries [`record`] makes for one sync run, in the order it ran; it
/// numbers them.
pub fn entries(server: &Path, side: &str, root: &Path, results: &[SyncResult]) -> Vec<Change> {
    let time = crate::time::now_iso();
    let mut out = Vec::new();
    for r in results.iter().filter(|r| r.ok) {
        let (action, from, to, shown) = match &r.op {
            SyncOp::Copy { src, dst } => {
                (Action::Copied, Some(src.clone()), Some(dst.clone()), dst)
            }
            SyncOp::Delete { path } | SyncOp::Retire { path, .. } => (Action::Removed, Some(path.clone()), None, path),
            // A jar turned off or on stays where it was: nothing to undo
            // here (it's switched back like any other mod).
            SyncOp::Disable { .. } | SyncOp::Enable { .. } => continue,
        };
        out.push(Change {
            id: 0,
            batch: 0,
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
            undone_at: 0,
            server_kept: crate::hopperd::is_remote_root(shown),
        });
    }
    out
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
    /// "Undone 14:05", with `redo`.
    pub undone: Option<String>,
    /// Why Undo can't work here, when it can't.
    pub blocked: Option<&'static str>,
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
    let undo: Vec<u64> = batch.iter().filter(|c| !c.undone && c.blocked().is_none()).map(|c| c.id).collect();
    // Redo once everything that can be undone is.
    let redo = if undo.is_empty() { batch.iter().filter(|c| c.undone).map(|c| c.id).collect() } else { Vec::new() };
    let blocked = batch.iter().find_map(Change::blocked);
    let undone = batch.iter().filter(|_| !redo.is_empty()).max_by_key(|c| c.undone_at).and_then(Change::undone_says);
    Recent { what, names: names.join(", "), time: batch.first().map(|c| c.time.clone()).unwrap_or_default(), undo, redo, undone, blocked }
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

/// Why a removed file can't go back where it was.
const TAKEN: &str = "there's a file with that name again. Move or rename it, then undo";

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
            } else if kept.is_none() {
                anyhow::bail!("it isn't there any more");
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
            // Someone's newer file: Redo couldn't give it back.
            if from.exists() {
                anyhow::bail!(TAKEN);
            }
            crate::backups::materialize(b)?;
            copy_over(b, from)?;
        }
    }
    c.undone = true;
    c.undone_at = crate::time::now();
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

/// [`apply`] without the SFTP / FTP push.
fn apply_here(ids: &[u64], undo: bool) -> Vec<String> {
    // Not under the log's lock: a Hopper Server answers over the network,
    // and the History views read the log as they draw.
    let mut todo: Vec<Change> = read(|log| log.changes.iter().filter(|c| ids.contains(&c.id) && c.undone != undo).cloned().collect());
    if !undo {
        todo.reverse();
    }
    let (mut done, mut errors) = (Vec::new(), Vec::new());
    for mut c in todo {
        match turn(&mut c, undo) {
            Ok(()) => done.push(c),
            Err(e) => errors.push(format!("{}: {e:#}", c.label)),
        }
    }
    with(|log| {
        for new in done {
            if let Some(c) = log.changes.iter_mut().find(|c| c.id == new.id) {
                *c = new;
            }
        }
    });
    errors
}

/// Undoes or redoes one entry, wherever its file is. It's only marked when a
/// file changed.
fn turn(c: &mut Change, undo: bool) -> anyhow::Result<()> {
    if undo && let Some(why) = c.blocked() {
        anyhow::bail!(why);
    }
    if !c.on_hopper_server() {
        return if undo { undo_one(c) } else { redo_one(c) };
    }
    let (client, id, rel) = c
        .target()
        .and_then(crate::hopperd::locate)
        .context("Hopper can't reach this Hopper Server right now. Open the server and try again.")??;
    turn_on_server(&client, &id, &rel, c, undo)
}

/// Undo or redo of one file on a Hopper Server: the file there goes to the
/// server's trash and the kept one comes back out of it.
pub fn turn_on_server(client: &crate::hopperd::Client, id: &str, rel: &str, c: &mut Change, undo: bool) -> anyhow::Result<()> {
    use crate::hopperd::{trash_id, trash_path};
    // The trash item that goes back to `rel`: none when an added file is
    // undone or a removal redone.
    let back = match (c.action, undo) {
        (Action::Copied, false) => Some(c.from.as_deref().and_then(trash_id).context("The server didn't keep that file. Sync again instead.")?),
        (Action::Removed, false) => None,
        (_, true) => c.backup.as_deref().and_then(trash_id),
    }
    .map(str::to_string);
    if let Some(back) = &back
        && !client.trash_items(id)?.iter().any(|t| t.id == *back)
    {
        anyhow::bail!("its copy was cleaned up from the server's trash");
    }
    let there = client.file_there(id, rel)?;
    if !there && back.is_none() {
        anyhow::bail!("it isn't on the server any more");
    }
    if there && undo && c.action == Action::Removed {
        anyhow::bail!(TAKEN);
    }
    let moved = if there { client.trash(id, &[rel.to_string()])?.into_iter().next() } else { None };
    if let Some(back) = &back
        && let Err(e) = client.trash_restore(id, back)
    {
        // Nothing changes: what was there goes back.
        if let Some(moved) = &moved
            && let Err(e) = client.trash_restore(id, moved)
        {
            log::warn!("{rel}: left in the server's trash: {e:#}");
        }
        return Err(e);
    }
    let kept = there.then(|| trash_path(&c.backup_root, moved.as_deref()));
    match (c.action, undo) {
        // The synced copy, for Redo.
        (Action::Copied, true) => c.from = kept,
        (_, false) => c.backup = kept,
        (Action::Removed, true) => {}
    }
    c.undone = undo;
    c.undone_at = crate::time::now();
    Ok(())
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
            undone_at: 0,
            server_kept: false,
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
            undone_at: 0,
            server_kept: false,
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
            undone_at: 0,
            server_kept: false,
        };
        undo_one(&mut c).unwrap();
        assert!(!dst.exists());
        redo_one(&mut c).unwrap();
        assert_eq!(fs::read_to_string(&dst).unwrap(), "x");
        let _ = fs::remove_dir_all(&root);
    }

    fn on_server(action: Action, backup: Option<PathBuf>, server_kept: bool) -> Change {
        let root = crate::hopperd::panel_root("p", "srv");
        let file = root.join("mods").join("a.jar");
        Change {
            id: 1,
            batch: 1,
            time: String::new(),
            action,
            side: "server".into(),
            label: "mods/a.jar".into(),
            from: Some(file.clone()),
            to: (action == Action::Copied).then_some(file),
            backup,
            backup_root: root.clone(),
            server: root,
            undone: false,
            undone_at: 0,
            server_kept,
        }
    }

    #[test]
    fn a_hopper_server_entry_offers_undo_only_when_it_can_work() {
        let root = crate::hopperd::panel_root("p", "srv");
        let kept = crate::hopperd::trash_path(&root, Some("12-ab"));
        assert_eq!(crate::hopperd::trash_id(&kept), Some("12-ab"));
        let unnamed = crate::hopperd::trash_path(&root, None);
        assert_eq!(crate::hopperd::trash_id(&unnamed), None);
        // Added, replaced and removed, as this Hopper records them.
        assert!(on_server(Action::Copied, None, true).blocked().is_none());
        assert!(on_server(Action::Copied, Some(kept.clone()), true).blocked().is_none());
        assert!(on_server(Action::Removed, Some(kept), true).blocked().is_none());
        assert!(on_server(Action::Copied, Some(unnamed), true).blocked().unwrap().contains("didn't say"));
        assert!(on_server(Action::Removed, None, true).blocked().is_some());
        // As an older Hopper left them: replaced reads the same as added.
        let old = on_server(Action::Copied, None, false);
        assert!(old.blocked().unwrap().contains("before Undo"));
        let r = summarize(&[old]);
        assert!(r.undo.is_empty() && r.redo.is_empty());
    }

    #[test]
    fn nothing_is_marked_undone_when_no_file_changed() {
        // No way to reach the server: it says so and the entry stays.
        let mut c = on_server(Action::Copied, None, true);
        c.from = None;
        c.to = Some(crate::hopperd::panel_root("p", "never-registered").join("mods").join("a.jar"));
        assert!(turn(&mut c, true).unwrap_err().to_string().contains("can't reach"));
        assert!(!c.undone);
        // Too old to undo.
        let mut c = on_server(Action::Copied, None, false);
        assert!(turn(&mut c, true).is_err() && !c.undone);
        // An added file that's gone already.
        let root = tmp("gone");
        let mut c = on_server(Action::Copied, None, false);
        c.to = Some(root.join("mods/a.jar"));
        c.backup_root = root.clone();
        assert!(turn(&mut c, true).unwrap_err().to_string().contains("isn't there"));
        assert!(!c.undone);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_false_undone_mark_from_an_older_hopper_is_cleared() {
        let mut old = on_server(Action::Copied, None, false);
        old.undone = true;
        let mut new = on_server(Action::Copied, None, true);
        new.undone = true;
        let mut here = on_server(Action::Copied, None, false);
        here.to = Some(PathBuf::from("mods/a.jar"));
        here.undone = true;
        let mut all = [old, new, here];
        unmark_false_undos(&mut all);
        assert_eq!(all.map(|c| c.undone), [false, true, true]);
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
            undone_at: 0,
            server_kept: false,
        };
        undo_one(&mut c).unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap(), "old");
        redo_one(&mut c).unwrap();
        assert!(!f.exists());
        // Someone put another file there since: it stays, and nothing is
        // marked undone. Once it's out of the way, Undo works.
        fs::write(&f, "mine").unwrap();
        let e = undo_one(&mut c).unwrap_err().to_string();
        assert!(e.contains("a file with that name"), "{e}");
        assert!(!c.undone);
        assert_eq!(fs::read_to_string(&f).unwrap(), "mine");
        fs::remove_file(&f).unwrap();
        undo_one(&mut c).unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap(), "old");
        redo_one(&mut c).unwrap();
        // Its copy pruned from backups: undo says so and changes nothing.
        fs::remove_dir_all(root.join("server").join(crate::sync::BACKUP_DIR)).unwrap();
        let e = undo_one(&mut c).unwrap_err().to_string();
        assert!(e.contains("cleaned up"), "{e}");
        assert!(!c.undone && !f.exists());
        let _ = fs::remove_dir_all(&root);
    }
}
