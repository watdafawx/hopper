//! Applying a diff to a server folder. Ported from mod-sync's `sync.go` and
//! `backup.go`: nothing is overwritten or deleted without a backup first.

use crate::model::{DiffAction, DiffEntry, SyncOp, SyncResult};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Backups live inside the server folder, so moving a file there is a rename
/// on the same volume (fast over the `Q:` share) instead of a copy.
pub const BACKUP_DIR: &str = ".hopper-backups";

pub fn plan(diff: &[DiffEntry], client_mods: &Path, server_mods: &Path) -> Vec<SyncOp> {
    let mut ops = Vec::new();
    for d in diff {
        match d.action {
            DiffAction::Skip => {}
            DiffAction::CopyToServer => {
                let Some(c) = &d.client else { continue };
                let src = client_mods.join(&c.file_name);
                let src = if c.off { disabled_path(&src) } else { src };
                // The server's copy is turned off: the new file goes on or
                // off as it is in the pack, and the old one goes (History
                // keeps it), so no older copy stays beside the new one.
                if let Some(s) = d.server.as_ref().filter(|s| s.off) {
                    let dst = server_mods.join(&c.file_name);
                    let same_name = s.file_name.eq_ignore_ascii_case(&c.file_name);
                    ops.push(SyncOp::Copy { src, dst: dst.clone() });
                    if c.off {
                        ops.push(SyncOp::Disable { path: dst.clone() });
                    }
                    // Turned off, the same name: the turn-off already set the old file aside.
                    if !(c.off && same_name) {
                        ops.push(SyncOp::Retire { path: disabled_path(&server_mods.join(&s.file_name)), by: dst });
                    }
                    continue;
                }
                let dst = server_mods.join(&c.file_name);
                ops.push(SyncOp::Copy { src, dst: dst.clone() });
                // A version swap removes the old server file as well.
                if let Some(s) = &d.server
                    && !s.file_name.eq_ignore_ascii_case(&c.file_name)
                {
                    ops.push(SyncOp::Retire { path: server_mods.join(&s.file_name), by: dst });
                }
            }
            DiffAction::DeleteFromServer => {
                if let Some(s) = &d.server {
                    ops.push(SyncOp::Delete {
                        path: server_mods.join(&s.file_name),
                    });
                }
            }
            DiffAction::DisableOnServer => {
                if let Some(s) = &d.server {
                    ops.push(SyncOp::Disable {
                        path: server_mods.join(&s.file_name),
                    });
                }
            }
            DiffAction::EnableOnServer => {
                if let Some(s) = &d.server {
                    ops.push(SyncOp::Enable {
                        path: server_mods.join(&s.file_name),
                    });
                }
            }
        }
    }
    ops
}

/// `server_root` holds the backup folder; one timestamped subfolder per run.
pub fn execute(ops: Vec<SyncOp>, server_root: &Path) -> Vec<SyncResult> {
    execute_with(ops, server_root, &|_, _| {})
}

/// How much of a sync's progress `op` is: a file copied counts its bytes,
/// anything else one, so a big upload moves the bar while it's sent
/// instead of jumping at the end.
pub fn op_weight(op: &SyncOp) -> u64 {
    match op {
        SyncOp::Copy { src, .. } => fs::metadata(src).map_or(1, |m| m.len().max(1)),
        _ => 1,
    }
}

/// Where a sync run is, for [`execute_watch`]: operation `index` (from 0)
/// of `count` is under way (or, with `ended`, just finished), `done` of
/// `total` [`op_weight`]s are through. `op` is `None` once it all ended.
/// A Hopper Server downloads several files at once, so operations don't end
/// in order.
pub struct Step<'a> {
    pub index: usize,
    pub count: usize,
    pub op: Option<&'a SyncOp>,
    pub done: u64,
    pub total: u64,
    /// A Hopper Server is downloading the file itself, from here
    /// ("Modrinth"); `None` while Hopper sends it (or for anything else).
    pub from: Option<&'static str>,
    /// How much of this operation's own [`op_weight`] is through.
    pub part: u64,
    /// Operations finished so far, this one included once it `ended`.
    pub finished: usize,
    /// This operation just finished: `Some(Some(why))` when it failed.
    pub ended: Option<Option<&'a str>>,
}

impl<'a> Step<'a> {
    /// The run is over.
    pub(crate) fn over(count: usize, total: u64) -> Step<'a> {
        Step { index: count, count, op: None, done: total, total, from: None, part: 0, finished: count, ended: None }
    }
}

/// [`execute`], telling `progress` (done, total in [`op_weight`]s) as it goes.
pub fn execute_with(ops: Vec<SyncOp>, server_root: &Path, progress: &dyn Fn(u64, u64)) -> Vec<SyncResult> {
    execute_watch(ops, server_root, &|s| progress(s.done, s.total))
}

/// [`execute`], telling `watch` each operation as it starts (and, for an
/// upload to a Hopper Server, the bytes as they go), and once more at the end.
pub fn execute_watch(ops: Vec<SyncOp>, server_root: &Path, watch: &dyn Fn(Step)) -> Vec<SyncResult> {
    execute_links(ops, server_root, &Default::default(), watch)
}

/// [`execute_watch`]; a Hopper Server downloads the files that have a link
/// in `links` (by source path) itself, see [`crate::modfetch`].
pub fn execute_links(
    ops: Vec<SyncOp>,
    server_root: &Path,
    links: &std::collections::HashMap<PathBuf, crate::modfetch::Link>,
    watch: &dyn Fn(Step),
) -> Vec<SyncResult> {
    // A server on a Hopper Server: its side goes over the panel's API.
    let remote = ops.iter().find_map(|op| match op {
        SyncOp::Copy { src, dst } => crate::hopperd::remote_of(dst).or_else(|| crate::hopperd::remote_of(src)),
        SyncOp::Delete { path } | SyncOp::Retire { path, .. } | SyncOp::Disable { path } | SyncOp::Enable { path } => crate::hopperd::remote_of(path),
    });
    if let Some((root, r)) = remote {
        // Local backups (a pull replacing a client file) stay local.
        let local = if crate::hopperd::is_remote_root(server_root) {
            std::env::temp_dir()
        } else {
            server_root.to_path_buf()
        };
        return crate::hopperd::execute(ops, &r, &root, &local, links, watch);
    }
    let weights: Vec<u64> = ops.iter().map(op_weight).collect();
    let (count, total) = (ops.len(), weights.iter().sum());
    let before = |i: usize| weights[..i].iter().sum::<u64>();
    let each = |i: usize, op: &SyncOp, ended: Option<Option<&str>>| {
        let part = if ended.is_some() { weights[i] } else { 0 };
        watch(Step { index: i, count, op: Some(op), done: before(i) + part, total, from: None, part, finished: i + usize::from(ended.is_some()), ended });
    };
    // A server reached over SFTP / FTP: change Hopper's copy, then the server.
    let results = if let Some(m) = crate::remotefs::mirror_of(server_root) {
        // Nothing has arrived until the push is through.
        let mut results = execute_local_watch(ops, server_root, &|i, op, ended| {
            if ended.is_none() {
                each(i, op, None)
            }
        });
        crate::remotefs::push(&m, &mut results);
        results
    } else {
        execute_local_watch(ops, server_root, &each)
    };
    watch(Step::over(count, total));
    results
}

/// [`execute`] for operations on this PC's disks only.
pub fn execute_local(ops: Vec<SyncOp>, server_root: &Path) -> Vec<SyncResult> {
    execute_local_watch(ops, server_root, &|_, _, _| {})
}

/// The file `op` sets aside, when it sets one aside.
fn set_aside(op: &SyncOp) -> Option<PathBuf> {
    Some(match op {
        SyncOp::Copy { dst, .. } => dst.clone(),
        SyncOp::Delete { path } | SyncOp::Retire { path, .. } => path.clone(),
        SyncOp::Disable { path } | SyncOp::Enable { path } => disabled_path(path),
    })
}

/// [`execute_local`], telling `each` the operation it starts (by index) and,
/// with `ended`, how it went.
fn execute_local_watch(ops: Vec<SyncOp>, server_root: &Path, each: &dyn Fn(usize, &SyncOp, Option<Option<&str>>)) -> Vec<SyncResult> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let backup_dir = server_root.join(BACKUP_DIR).join(stamp.to_string());
    crate::retention::schedule(server_root);
    // A pack update sets hundreds of files aside: History's notes once.
    let _notes = crate::backups::batch_notes();
    let mut out: Vec<SyncResult> = Vec::with_capacity(ops.len());
    for (i, op) in ops.into_iter().enumerate() {
        each(i, &op, None);
        let r = match &op {
            _ if keeps_old(&op, &out) => Err(anyhow::anyhow!(KEPT_OLD)),
            SyncOp::Copy { src, dst } => copy(src, dst, &backup_dir),
            SyncOp::Delete { path } | SyncOp::Retire { path, .. } => backup(path, &backup_dir),
            SyncOp::Disable { path } => disable(path, &backup_dir),
            SyncOp::Enable { path } => enable(path, &backup_dir),
        };
        // Where it came from and who did it, as any file set aside: History
        // named nobody for these and guessed where they go back to.
        if let (Ok(Some(saved)), Some(from)) = (&r, set_aside(&op).as_deref().and_then(|p| p.strip_prefix(server_root).ok())) {
            crate::backups::record(&backup_dir, saved, &from.to_string_lossy());
        }
        let done = match r {
            Ok(backup) => SyncResult { op, ok: true, error: None, backup },
            Err(e) => SyncResult { op, ok: false, error: Some(format!("{e:#}")), backup: None },
        };
        each(i, &done.op, Some(done.error.as_deref()));
        out.push(done);
    }
    out
}

pub(crate) const KEPT_OLD: &str = "kept, as the new file didn't arrive";

/// Whether `op` retires an old jar whose replacement failed in `done`.
pub(crate) fn keeps_old(op: &SyncOp, done: &[SyncResult]) -> bool {
    let SyncOp::Retire { by, .. } = op else { return false };
    done.iter().any(|r| !r.ok && matches!(&r.op, SyncOp::Copy { dst, .. } if dst == by))
}

/// Moves `path` into a timestamped folder under `<root>/.hopper-backups`.
pub fn backup_into(root: &Path, path: &Path) -> anyhow::Result<Option<PathBuf>> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let dir = root.join(BACKUP_DIR).join(stamp.to_string());
    let saved = backup(path, &dir)?;
    if saved.is_some() {
        crate::retention::schedule(root);
    }
    // Where it came from, so it can go back there.
    if let Some(s) = &saved
        && let Ok(rel) = path.strip_prefix(root)
    {
        crate::backups::record(&dir, s, &rel.to_string_lossy());
    }
    Ok(saved)
}

/// Moves `path` into `backup_dir`. `None` when there was nothing to move.
fn backup(path: &Path, backup_dir: &Path) -> anyhow::Result<Option<PathBuf>> {
    if !path.exists() {
        return Ok(None);
    }
    fs::create_dir_all(backup_dir)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // Config folders repeat names (many `common.toml`s) within one run.
    let mut dest = backup_dir.join(&*name);
    let mut n = 1;
    while crate::backups::exists(&dest) {
        n += 1;
        dest = backup_dir.join(format!("{n}-{name}"));
    }
    // Every file moves into History as it is (a rename, no download, no
    // site asked). A jar CurseForge or Modrinth knows gets its ids noted
    // beside it: the background slim (`backups::slim`) later swaps it for a
    // note when the site hands it out again byte for byte, and keeps it
    // when only a website has it. Asking the site here would cost a request
    // per jar in the middle of a big update.
    let ids = backup_dir.parent().and_then(Path::parent).and_then(|root| crate::backups::ids_for(root, path));
    if let Err(e) = fs::rename(path, &dest) {
        // In use (a running game): copying would only leave a second copy.
        if crate::locked::io_locked(&e) {
            return Err(e.into());
        }
        // Different volume: copy, then remove. Fail closed if the copy fails.
        fs::copy(path, &dest)?;
        if let Err(e) = fs::remove_file(path) {
            let _ = fs::remove_file(&dest);
            return Err(e.into());
        }
    }
    if let Some(c) = &ids {
        // A pack's zip stays a copy, as it always did: its ids are only
        // there for History's name and Undo's entry.
        crate::backups::note_ids(&dest, c, !crate::backups::is_jar(&dest.file_name().unwrap_or_default().to_string_lossy()));
    }
    Ok(Some(dest))
}

/// Copies through a temp file and a rename, so a crash never leaves a
/// half-written jar in `mods`.
/// `<jar>.disabled` path for a jar.
pub fn disabled_path(path: &Path) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(".disabled");
    PathBuf::from(p)
}

/// Renames a jar to `<jar>.disabled`; an older `.disabled` copy in the way
/// goes to the backups. Nothing to back up for the jar itself: it stays.
fn disable(path: &Path, backup_dir: &Path) -> anyhow::Result<Option<PathBuf>> {
    let to = disabled_path(path);
    let saved = backup(&to, backup_dir)?;
    fs::rename(path, &to)?;
    Ok(saved)
}

/// Renames `<jar>.disabled` back to the jar. A copy that's on already
/// wins: the off one is then a leftover and goes to the backups.
fn enable(path: &Path, backup_dir: &Path) -> anyhow::Result<Option<PathBuf>> {
    let off = disabled_path(path);
    if path.exists() {
        return backup(&off, backup_dir);
    }
    fs::rename(&off, path)?;
    Ok(None)
}

fn copy(src: &Path, dst: &Path, backup_dir: &Path) -> anyhow::Result<Option<PathBuf>> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut tmp = dst.as_os_str().to_owned();
    tmp.push(".hopper-tmp");
    let tmp = PathBuf::from(tmp);
    fs::copy(src, &tmp)?;
    let saved = match backup(dst, backup_dir) {
        Ok(saved) => saved,
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
    };
    if let Err(e) = fs::rename(&tmp, dst) {
        let _ = fs::remove_file(&tmp);
        if let Some(saved) = &saved {
            let _ = fs::rename(saved, dst);
        }
        return Err(e.into());
    }
    Ok(saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What copying over from a server replaces is noted as any file set
    /// aside: History read "Rolled back" with nobody's name.
    #[test]
    fn a_synced_files_old_copy_names_who_and_where() {
        let root = std::env::temp_dir().join(format!("hopper-sync-named-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (pack, server) = (root.join("pack"), root.join("server"));
        fs::create_dir_all(pack.join("mods")).unwrap();
        fs::create_dir_all(server.join("config")).unwrap();
        fs::write(server.join("config/x.jar"), "new").unwrap();
        fs::create_dir_all(pack.join("config")).unwrap();
        fs::write(pack.join("config/x.jar"), "old").unwrap();
        fs::write(pack.join("mods/gone.jar"), "gone").unwrap();
        let ops = vec![
            SyncOp::Copy { src: server.join("config/x.jar"), dst: pack.join("config/x.jar") },
            SyncOp::Delete { path: pack.join("mods/gone.jar") },
        ];
        assert!(execute_local(ops, &pack).iter().all(|r| r.ok));
        let files: Vec<_> = crate::backups::list(&pack).into_iter().flat_map(|s| s.files).collect();
        let mut got: Vec<_> = files.iter().map(|f| (f.restore_to.as_str(), f.who.as_ref().is_some_and(|w| w.is_you()))).collect();
        got.sort();
        assert_eq!(got, [("config/x.jar", true), ("mods/gone.jar", true)]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn copy_backs_up_the_file_it_replaces() {
        let root = std::env::temp_dir().join(format!("hopper-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (client, server) = (root.join("client"), root.join("server/mods"));
        fs::create_dir_all(&client).unwrap();
        fs::create_dir_all(&server).unwrap();
        fs::write(client.join("a.jar"), b"new").unwrap();
        fs::write(server.join("a.jar"), b"old").unwrap();

        let r = execute(
            vec![SyncOp::Copy {
                src: client.join("a.jar"),
                dst: server.join("a.jar"),
            }],
            &root.join("server"),
        );
        assert!(r[0].ok, "{:?}", r[0].error);
        assert_eq!(fs::read(server.join("a.jar")).unwrap(), b"new");
        assert_eq!(fs::read(r[0].backup.as_ref().unwrap()).unwrap(), b"old");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn progress_counts_bytes_copied_and_ends_full() {
        let root = std::env::temp_dir().join(format!("hopper-test-progress-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (client, server) = (root.join("client"), root.join("server/mods"));
        fs::create_dir_all(&client).unwrap();
        fs::create_dir_all(&server).unwrap();
        fs::write(client.join("big.jar"), vec![0u8; 5000]).unwrap();
        fs::write(server.join("old.jar"), b"x").unwrap();
        let ops = vec![
            SyncOp::Copy { src: client.join("big.jar"), dst: server.join("big.jar") },
            SyncOp::Delete { path: server.join("old.jar") },
        ];
        // A big file weighs its bytes, anything else one.
        assert_eq!(ops.iter().map(op_weight).collect::<Vec<_>>(), vec![5000, 1]);
        let seen = std::cell::RefCell::new(Vec::new());
        let r = execute_with(ops, &root.join("server"), &|d, t| seen.borrow_mut().push((d, t)));
        assert!(r.iter().all(|r| r.ok));
        assert_eq!(seen.into_inner().last(), Some(&(5001, 5001)));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn disable_renames_the_jar_and_keeps_an_old_off_copy() {
        let root = std::env::temp_dir().join(format!("hopper-test-off-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mods = root.join("mods");
        fs::create_dir_all(&mods).unwrap();
        fs::write(mods.join("a.jar"), b"now").unwrap();
        fs::write(mods.join("a.jar.disabled"), b"older").unwrap();
        let r = execute(vec![SyncOp::Disable { path: mods.join("a.jar") }], &root);
        assert!(r[0].ok, "{:?}", r[0].error);
        assert!(!mods.join("a.jar").exists());
        assert_eq!(fs::read(mods.join("a.jar.disabled")).unwrap(), b"now");
        assert_eq!(fs::read(r[0].backup.as_ref().unwrap()).unwrap(), b"older");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn enable_renames_the_off_jar_back() {
        let root = std::env::temp_dir().join(format!("hopper-test-on-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mods = root.join("mods");
        fs::create_dir_all(&mods).unwrap();
        fs::write(mods.join("a.jar.disabled"), b"off").unwrap();
        let r = execute(vec![SyncOp::Enable { path: mods.join("a.jar") }], &root);
        assert!(r[0].ok, "{:?}", r[0].error);
        assert!(!mods.join("a.jar.disabled").exists());
        assert_eq!(fs::read(mods.join("a.jar")).unwrap(), b"off");
        assert!(r[0].backup.is_none());
        // Already on beside a leftover off copy: the jar that's on stays, the
        // off copy goes to the backups.
        fs::write(mods.join("b.jar"), b"on").unwrap();
        fs::write(mods.join("b.jar.disabled"), b"old").unwrap();
        let r = execute(vec![SyncOp::Enable { path: mods.join("b.jar") }], &root);
        assert!(r[0].ok, "{:?}", r[0].error);
        assert_eq!(fs::read(mods.join("b.jar")).unwrap(), b"on");
        assert!(!mods.join("b.jar.disabled").exists());
        assert_eq!(fs::read(r[0].backup.as_ref().unwrap()).unwrap(), b"old");
        let _ = fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod swap_keeps_tests {
    use super::*;

    #[test]
    fn a_swap_whose_new_file_fails_keeps_the_old_one() {
        let root = std::env::temp_dir().join(format!("hopper-test-swap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mods = root.join("mods");
        fs::create_dir_all(&mods).unwrap();
        fs::write(mods.join("a-1.jar"), b"old").unwrap();
        fs::write(mods.join("gone.jar"), b"x").unwrap();
        let r = execute(
            vec![
                SyncOp::Copy { src: root.join("missing.jar"), dst: mods.join("a-2.jar") },
                SyncOp::Retire { path: mods.join("a-1.jar"), by: mods.join("a-2.jar") },
                // A plain removal after a failed copy still happens.
                SyncOp::Delete { path: mods.join("gone.jar") },
            ],
            &root,
        );
        assert_eq!(r.iter().map(|r| r.ok).collect::<Vec<_>>(), [false, false, true]);
        assert_eq!(fs::read(mods.join("a-1.jar")).unwrap(), b"old");
        assert!(!mods.join("gone.jar").exists());
        let _ = fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod row_track_tests {
    use super::*;
    use crate::rigsync::{RowStep, RowTrack};

    #[test]
    fn rows_end_when_all_their_files_did_in_any_order() {
        let copy = |n: &str| SyncOp::Copy { src: n.into(), dst: n.into() };
        let ops = vec![copy("a"), SyncOp::Retire { path: "a-old".into(), by: "a".into() }, copy("b")];
        // Row 0 swaps a jar, row 1 adds one.
        let mut t = RowTrack::new(&ops, vec![Some(0), Some(0), Some(1)]);
        let step = |i: usize, from, ended| Step { index: i, count: 3, op: Some(&ops[i]), done: 0, total: 3, from, part: 0, finished: 0, ended };
        // Both downloads at once; the second lands first.
        assert!(matches!(t.step(&step(0, Some("Modrinth"), None)), Some((0, RowStep::Moving { server: true, .. }))));
        assert!(matches!(t.step(&step(2, Some("Modrinth"), None)), Some((1, RowStep::Moving { server: true, .. }))));
        assert_eq!(t.step(&step(2, Some("Modrinth"), Some(None))), Some((1, RowStep::Finished(Ok(())))));
        assert!(matches!(t.step(&step(0, Some("Modrinth"), Some(None))), Some((0, RowStep::Moving { server: false, .. }))));
        assert_eq!(t.step(&step(1, None, Some(Some("in use")))), Some((0, RowStep::Finished(Err("in use".into())))));
        assert_eq!(t.step(&Step::over(3, 3)), None);
    }
}
