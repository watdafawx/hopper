//! Servers whose files Hopper reaches over SFTP or FTP(S) rather than a
//! shared folder (rented hosts, Pterodactyl's SFTP, a PC with an SSH server).
//!
//! Hopper keeps a small local copy ("mirror") of the parts of each such
//! server that sync, config compare and crash scans read: `mods`, `config`,
//! the start scripts and so on. Refreshing it fetches only files whose size
//! or time changed. Sync then runs on the mirror as on any folder, and every
//! change it made is played back on the server: replaced and removed files
//! are first moved into the server's own `.hopper-backups/<time>/`, uploads
//! go to `name.part` and are renamed into place, so an interrupted upload
//! never leaves half a jar.

mod ftp;
mod sftp;

use crate::model::{SyncOp, SyncResult};
use crate::settings::FileSite;
use anyhow::{Context as _, bail};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// A file or folder on the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub size: u64,
    /// Seconds since 1970, as the server says.
    pub mtime: u64,
}

/// A connection to a server's files. Paths are the server's, `/`-separated.
pub trait Remote: Send {
    fn list(&mut self, dir: &str) -> anyhow::Result<Vec<Entry>>;
    fn get(&mut self, path: &str, local: &Path) -> anyhow::Result<()>;
    /// Writes `path` from `local`, through `path.part` and a rename.
    fn put(&mut self, local: &Path, path: &str) -> anyhow::Result<()>;
    fn rename(&mut self, from: &str, to: &str) -> anyhow::Result<()>;
    fn mkdirs(&mut self, dir: &str) -> anyhow::Result<()>;
    /// The server's SSH key ("SHA256:…"), for pinning.
    fn host_key(&self) -> Option<String> {
        None
    }
}

/// Fails for a server reached over SFTP / FTP: installers and loader
/// changes run on the server's own PC, which Hopper can't do from here.
pub fn local_only(root: &Path, what: &str) -> anyhow::Result<()> {
    if mirror_of(root).is_some() {
        bail!("{what} runs on the server's own PC, and Hopper reaches this server over SFTP or FTP. Do it in its panel; Sync still copies mods and configs.");
    }
    Ok(())
}

/// The port a protocol uses unless set.
pub fn default_port(proto: &str) -> u16 {
    if proto == "sftp" { 22 } else { 21 }
}

/// Where a site's password (or key passphrase) is kept in Credential Manager.
pub fn secret_name(id: &str) -> String {
    format!("files_secret.{id}")
}

pub fn secret(id: &str) -> Option<String> {
    crate::secrets::get(&secret_name(id))
}

pub fn set_secret(id: &str, value: &str) -> anyhow::Result<()> {
    crate::secrets::set(&secret_name(id), value)
}

/// Connects to `site` (as `user` when given, for Pterodactyl's per-server
/// names).
pub fn connect(site: &FileSite) -> anyhow::Result<Box<dyn Remote>> {
    if site.host.trim().is_empty() || site.user.trim().is_empty() {
        bail!("Add the server's address and user name first.");
    }
    let pass = secret(&site.id).unwrap_or_default();
    let port = if site.port == 0 { default_port(&site.proto) } else { site.port };
    Ok(match site.proto.as_str() {
        "sftp" => Box::new(sftp::Sftp::connect(site.host.trim(), port, site.user.trim(), &pass, site.key_file.trim(), &site.host_key)?),
        "ftp" => Box::new(ftp::Ftp::connect(site.host.trim(), port, site.user.trim(), &pass, None)?),
        _ => Box::new(ftp::Ftp::connect(site.host.trim(), port, site.user.trim(), &pass, Some(&ftp::Tls::of(site)))?),
    })
}

/// The certificate an FTPS `site` answers with, found before anything is
/// sent (no user name, no password). None: an authority signs it for that
/// address, so there's nothing to trust.
pub fn probe_cert(site: &FileSite) -> anyhow::Result<Option<String>> {
    let port = if site.port == 0 { default_port(&site.proto) } else { site.port };
    ftp::probe_cert(site.host.trim(), port)
}

/// `a/b`, without doubled or trailing slashes.
pub fn join(a: &str, b: &str) -> String {
    let a = a.trim_end_matches('/');
    let b = b.trim_start_matches('/');
    match (a.is_empty(), b.is_empty()) {
        (true, _) => format!("/{b}").replace("//", "/"),
        (_, true) => a.to_string(),
        _ => format!("{a}/{b}"),
    }
}

/// The server folders in a site's folder: the folder itself when it holds
/// `server.properties`, else each folder in it that does.
pub fn servers(r: &mut dyn Remote, folder: &str) -> anyhow::Result<Vec<String>> {
    // Empty: the folder the server signs you in to.
    let folder = if folder.trim().is_empty() { "." } else { folder.trim() };
    let top = r.list(folder).with_context(|| format!("listing {folder}"))?;
    if top.iter().any(|e| !e.dir && e.name == "server.properties") {
        return Ok(vec![folder.to_string()]);
    }
    let mut out = Vec::new();
    for d in top.iter().filter(|e| e.dir && !e.name.starts_with('.')) {
        let path = join(folder, &d.name);
        if r.list(&path).is_ok_and(|l| l.iter().any(|e| !e.dir && e.name == "server.properties")) {
            out.push(path);
        }
    }
    out.sort_by_key(|p| p.to_lowercase());
    Ok(out)
}

// ---- the mirror ----------------------------------------------------------------

const INDEX: &str = ".hopper-remote.json";

/// A local copy of a server's files, and where they live.
#[derive(Clone, Debug, PartialEq)]
pub struct Mirror {
    pub root: PathBuf,
    pub site: FileSite,
    /// The server's folder on the site.
    pub folder: String,
}

static MIRRORS: std::sync::LazyLock<Mutex<Vec<(Mirror, Option<Instant>)>>> = std::sync::LazyLock::new(Default::default);

/// Where the local copy of `folder` on site `site` lives.
pub fn mirror_root(site: &str, folder: &str) -> PathBuf {
    let name = folder.trim_end_matches('/').rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("server");
    let safe: String = name.chars().map(|c| if c.is_alphanumeric() || "-_. ".contains(c) { c } else { '_' }).collect();
    crate::paths::dirs()
        .map(|d| d.data_dir().to_path_buf())
        .unwrap_or_else(std::env::temp_dir)
        .join("remote-files")
        .join(site)
        .join(safe.trim())
}

pub fn register(m: &Mirror) {
    let mut all = MIRRORS.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|(x, _)| x.root != m.root);
    all.push((m.clone(), None));
}

/// The mirror `p` is in (or is).
pub fn mirror_of(p: &Path) -> Option<Mirror> {
    MIRRORS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(m, _)| p.starts_with(&m.root))
        .map(|(m, _)| m.clone())
}

/// Brings the mirror that holds `p` up to date, unless that happened in the
/// last few seconds. Does nothing for other paths. Returns how many files
/// came down.
pub fn refresh_path(p: &Path) -> anyhow::Result<usize> {
    let due = {
        let all = MIRRORS.lock().unwrap_or_else(|e| e.into_inner());
        all.iter()
            .find(|(m, _)| p.starts_with(&m.root))
            .filter(|(_, at)| at.is_none_or(|t| t.elapsed() > Duration::from_secs(10)))
            .map(|(m, _)| m.clone())
    };
    match due {
        Some(m) => refresh(&m),
        None => Ok(0),
    }
}

/// What the mirror keeps, by path inside the server folder.
pub fn wanted(rel: &str, dir: bool, size: u64) -> bool {
    let parts: Vec<&str> = rel.split('/').collect();
    let first = parts[0];
    if first.starts_with('.') {
        return false;
    }
    if parts.len() == 1 {
        if dir {
            return matches!(first, "mods" | "config" | "defaultconfigs" | "kubejs" | "crash-reports" | "logs");
        }
        let ext = first.rsplit_once('.').map(|x| x.1.to_ascii_lowercase()).unwrap_or_default();
        return size <= 1 << 20 && matches!(ext.as_str(), "properties" | "json" | "txt" | "bat" | "sh" | "cmd" | "toml");
    }
    match first {
        // Jars only, not their own sub-folders (like mods/.connector).
        "mods" => parts.len() == 2 && !dir && !parts[1].starts_with('.') && (rel.ends_with(".jar") || rel.ends_with(".jar.disabled")),
        "logs" => parts.len() == 2 && parts[1] == "latest.log",
        "crash-reports" => parts.len() == 2 && size <= 4 << 20,
        _ => dir || size <= 16 << 20,
    }
}

fn load_index(root: &Path) -> BTreeMap<String, (u64, u64)> {
    std::fs::read(root.join(INDEX)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save_index(root: &Path, idx: &BTreeMap<String, (u64, u64)>) {
    if let Ok(b) = serde_json::to_vec(idx) {
        let _ = std::fs::write(root.join(INDEX), b);
    }
}

/// Every wanted file under the server folder: path inside it → (size, time).
/// `light`: only the files at the top (properties, scripts), for listing.
fn walk(r: &mut dyn Remote, folder: &str, light: bool) -> anyhow::Result<BTreeMap<String, (u64, u64)>> {
    let mut out = BTreeMap::new();
    let mut todo = vec![String::new()];
    while let Some(rel) = todo.pop() {
        let entries = match r.list(&join(folder, &rel)) {
            Ok(e) => e,
            Err(e) if rel.is_empty() => return Err(e),
            Err(_) => continue,
        };
        for e in entries {
            if e.name == "." || e.name == ".." || e.name.ends_with(".part") {
                continue;
            }
            let p = if rel.is_empty() { e.name.clone() } else { format!("{rel}/{}", e.name) };
            if !wanted(&p, e.dir, e.size) {
                continue;
            }
            if e.dir {
                if !light {
                    todo.push(p);
                }
            } else {
                out.insert(p, (e.size, e.mtime));
            }
        }
    }
    Ok(out)
}

/// Held while a mirror is fetched, edited or sent, so a refresh from another
/// thread never looks like part of an edit.
static BUSY: Mutex<()> = Mutex::new(());

thread_local! {
    /// This thread holds [`BUSY`]: what the edit calls doesn't lock again.
    static HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn held<T>(f: impl FnOnce() -> T) -> T {
    if HELD.get() {
        return f();
    }
    let _busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    // Cleared on the way out, a panic included.
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            HELD.set(false);
        }
    }
    HELD.set(true);
    let _clear = Clear;
    f()
}

/// Fetches what changed on the server into the mirror (and removes what's
/// gone there). Returns how many files came down.
pub fn refresh(m: &Mirror) -> anyhow::Result<usize> {
    let mut r = connect(&m.site)?;
    refresh_with(&mut *r, m)
}

pub fn refresh_with(r: &mut dyn Remote, m: &Mirror) -> anyhow::Result<usize> {
    // Mid-edit the mirror was just fetched, and a second fetch would undo it.
    if HELD.get() {
        return Ok(0);
    }
    held(|| fetch(r, m, false))
}

fn fetch(r: &mut dyn Remote, m: &Mirror, light: bool) -> anyhow::Result<usize> {
    std::fs::create_dir_all(&m.root)?;
    let theirs = walk(r, &m.folder, light)?;
    let mut idx = load_index(&m.root);
    let mut got = 0;
    for (rel, stamp) in &theirs {
        let local = m.root.join(rel);
        if idx.get(rel) == Some(stamp) && local.is_file() {
            continue;
        }
        if let Some(dir) = local.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let part = part_of(&local);
        r.get(&join(&m.folder, rel), &part).with_context(|| format!("downloading {rel}"))?;
        std::fs::rename(&part, &local)?;
        idx.insert(rel.clone(), *stamp);
        got += 1;
        // Saved as it goes, so a dropped connection keeps what came down.
        if got % 25 == 0 {
            save_index(&m.root, &idx);
        }
    }
    // A light fetch only knows the top level.
    let gone: Vec<String> = idx.keys().filter(|k| !theirs.contains_key(*k) && (!light || !k.contains('/'))).cloned().collect();
    for rel in gone {
        let _ = std::fs::remove_file(m.root.join(&rel));
        idx.remove(&rel);
    }
    save_index(&m.root, &idx);
    if !light {
        let mut all = MIRRORS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(x) = all.iter_mut().find(|(x, _)| x.root == m.root) {
            x.1 = Some(Instant::now());
        }
    }
    Ok(got)
}

fn part_of(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

/// `p` inside the mirror, as a path inside the server folder.
fn rel_in(m: &Mirror, p: &Path) -> Option<String> {
    let rel = p.strip_prefix(&m.root).ok()?;
    let s = rel.to_string_lossy().replace('\\', "/");
    (!s.is_empty() && !s.starts_with(crate::sync::BACKUP_DIR)).then_some(s)
}

const NOT_SENT: &str = "Changed in Hopper's copy but not on the server: ";

/// Runs `edit`, a change to one file or the top files (settings, start
/// scripts) of the server folder at `root`. For a server reached over SFTP
/// or FTP it then sends what changed, the way Sync does: the old file is
/// kept, History lists it, and a failed upload is an error that leaves
/// Hopper's copy as the server has it. `file` is the path `edit` writes;
/// `None` means any of the top files.
pub fn edit_sent<T>(root: &Path, file: Option<&str>, edit: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
    let Some(m) = mirror_of(root) else { return edit() };
    let mut r = connect(&m.site).context("Couldn't save on the server")?;
    let (out, results) = held(|| edit_with(&mut *r, &m, file, edit))?;
    crate::history::record(&m.root, "server", &m.root, &results);
    match results.iter().find(|x| !x.ok) {
        Some(x) => bail!("Couldn't save on the server: {}", x.error.as_deref().unwrap_or_default().trim_start_matches(NOT_SENT)),
        None => Ok(out),
    }
}

fn edited_files(root: &Path, file: Option<&str>) -> BTreeMap<String, Vec<u8>> {
    let names: Vec<String> = match file {
        Some(f) => vec![f.replace('\\', "/").trim_start_matches('/').to_string()],
        None => std::fs::read_dir(root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.metadata().is_ok_and(|m| m.is_file() && wanted(&e.file_name().to_string_lossy(), false, m.len())))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect(),
    };
    names.into_iter().filter_map(|n| std::fs::read(root.join(&n)).ok().map(|b| (n, b))).collect()
}

/// [`edit_sent`] over an open connection: what was sent, and how it went.
fn edit_with<T>(
    r: &mut dyn Remote,
    m: &Mirror,
    file: Option<&str>,
    edit: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<(T, Vec<SyncResult>)> {
    // Changed on top of what the server has now, not an old copy of it.
    fetch(r, m, true).context("Couldn't read the server's files")?;
    let before = edited_files(&m.root, file);
    let out = edit()?;
    let changed: Vec<(String, Vec<u8>)> = edited_files(&m.root, file).into_iter().filter(|(n, b)| before.get(n) != Some(b)).collect();
    if changed.is_empty() {
        return Ok((out, Vec::new()));
    }
    // Put back as it was, then changed like any synced file, so the old one
    // is kept and History can show it.
    let staged = m.root.join(crate::sync::BACKUP_DIR).join(format!("upload-{}", std::process::id()));
    let restore = |name: &str| match before.get(name) {
        Some(b) => std::fs::write(m.root.join(name), b),
        None => std::fs::remove_file(m.root.join(name)),
    };
    let mut ops = Vec::new();
    for (name, bytes) in &changed {
        let src = staged.join(name);
        std::fs::create_dir_all(src.parent().unwrap_or(&staged))?;
        std::fs::write(&src, bytes)?;
        restore(name)?;
        ops.push(SyncOp::Copy { src, dst: m.root.join(name) });
    }
    let mut results = crate::sync::execute_local(ops, &m.root);
    push_with(r, m, &mut results);
    for ((name, _), x) in changed.iter().zip(&results) {
        if !x.ok {
            restore(name)?;
        }
    }
    let _ = std::fs::remove_dir_all(&staged);
    Ok((out, results))
}

/// Runs `edit`, any change to Hopper's copy of the server that holds `path`
/// which keeps its own History (an Undo, a crash fix, a config save, a
/// deleted log), then does the same on the server: exactly the files `edit`
/// added, changed, removed or turned off and on. The server's old files go to
/// its `.hopper-backups`, as with Sync. When any of it can't be sent, the
/// server and Hopper's copy (its History too) are put back as they were.
/// Just runs `edit` for any other path.
pub fn synced<T>(path: &Path, edit: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
    let Some(m) = mirror_of(path) else { return edit() };
    if HELD.get() {
        return edit();
    }
    let mut r = connect(&m.site).context("Couldn't save on the server")?;
    synced_with(&mut *r, &m, edit)
}

fn synced_with<T>(r: &mut dyn Remote, m: &Mirror, edit: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
    held(|| {
        // Changed on top of what the server has now, not an old copy of it.
        fetch(r, m, false).context("Couldn't save on the server: couldn't read its files")?;
        let snap = Snapshot::take(&m.root).context("Couldn't save on the server")?;
        let out = match edit() {
            Ok(out) => out,
            Err(e) => {
                snap.restore()?;
                return Err(e);
            }
        };
        let (copies, rest) = snap.changes()?;
        let mut results = send(r, m, copies);
        // Nothing goes away there unless every new file arrived.
        if results.iter().all(|x| x.ok) {
            results.extend(send(r, m, rest));
        }
        let Some(why) = results.iter().find(|x| !x.ok).map(|x| x.error.clone().unwrap_or_default()) else { return Ok(out) };
        let why = why.trim_start_matches(NOT_SENT);
        // Back as it was: Hopper's copy first, then what did reach the server.
        snap.restore()?;
        let back: Vec<SyncOp> = results
            .iter()
            .filter(|x| x.ok)
            .map(|x| match &x.op {
                SyncOp::Copy { dst, .. } if dst.is_file() => SyncOp::Copy { src: dst.clone(), dst: dst.clone() },
                SyncOp::Copy { dst, .. } => SyncOp::Delete { path: dst.clone() },
                SyncOp::Delete { path } | SyncOp::Retire { path, .. } => SyncOp::Copy { src: path.clone(), dst: path.clone() },
                SyncOp::Disable { path } => SyncOp::Enable { path: path.clone() },
                SyncOp::Enable { path } => SyncOp::Disable { path: path.clone() },
            })
            .collect();
        let undone = send(r, m, back);
        // Read again next time, whatever the server ended up with.
        let mut idx = load_index(&m.root);
        for x in &results {
            if let Some(rel) = server_rel(m, &x.op) {
                idx.entry(rel).and_modify(|s| *s = STALE);
            }
        }
        save_index(&m.root, &idx);
        if undone.iter().any(|x| !x.ok) {
            bail!("Couldn't save on the server: {why}. Some of the change did reach it, so check the server's files.");
        }
        bail!("Couldn't save on the server: {why}");
    })
}

/// A stamp no file has: still listed as on the server, fetched again.
const STALE: (u64, u64) = (u64::MAX, 0);

fn send(r: &mut dyn Remote, m: &Mirror, ops: Vec<SyncOp>) -> Vec<SyncResult> {
    let mut results: Vec<SyncResult> = ops.into_iter().map(|op| SyncResult { op, ok: true, error: None, backup: None }).collect();
    if !results.is_empty() {
        push_with(r, m, &mut results);
    }
    results
}

/// The mirror before an edit: every file, kept aside to compare with and to
/// put back.
struct Snapshot {
    root: PathBuf,
    kept: PathBuf,
    files: BTreeMap<String, (u64, Option<SystemTime>)>,
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.kept);
    }
}

/// Every file under `root` but the mirror's own index, by `/` path.
fn local_files(root: &Path) -> anyhow::Result<BTreeMap<String, (u64, Option<SystemTime>)>> {
    let mut out = BTreeMap::new();
    let mut todo = vec![String::new()];
    while let Some(rel) = todo.pop() {
        for e in std::fs::read_dir(root.join(&rel))? {
            let e = e?;
            let name = e.file_name().to_string_lossy().into_owned();
            let p = if rel.is_empty() { name } else { format!("{rel}/{name}") };
            let meta = e.metadata()?;
            if meta.is_dir() {
                todo.push(p);
            } else if p != INDEX && !p.ends_with(".part") {
                out.insert(p, (meta.len(), meta.modified().ok()));
            }
        }
    }
    Ok(out)
}

fn is_jar(rel: &str) -> bool {
    rel.ends_with(".jar") || rel.ends_with(".jar.disabled")
}

impl Snapshot {
    fn take(root: &Path) -> anyhow::Result<Self> {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let kept = root.with_file_name(format!(".before-{name}-{}-{n}", std::process::id()));
        let snap = Snapshot { root: root.to_path_buf(), kept, files: local_files(root)? };
        for rel in snap.files.keys() {
            let to = snap.kept.join(rel);
            if let Some(d) = to.parent() {
                std::fs::create_dir_all(d)?;
            }
            // Jars are only ever moved or replaced, never written into.
            if !(is_jar(rel) && std::fs::hard_link(root.join(rel), &to).is_ok()) {
                std::fs::copy(root.join(rel), &to)?;
            }
        }
        Ok(snap)
    }

    fn differs(&self, rel: &str, now: &(u64, Option<SystemTime>)) -> bool {
        match self.files.get(rel) {
            None => true,
            Some(was) if was == now => false,
            // Saved again with the same bytes isn't a change.
            Some(was) => was.0 != now.0 || is_jar(rel) || std::fs::read(self.kept.join(rel)).ok() != std::fs::read(self.root.join(rel)).ok(),
        }
    }

    /// What the edit did to the server's files: what to write first, then
    /// what to turn off or on and what to remove.
    fn changes(&self) -> anyhow::Result<(Vec<SyncOp>, Vec<SyncOp>)> {
        let now = local_files(&self.root)?;
        // Hopper's own folders (History, trash) stay on this PC.
        let server = |rel: &str| !rel.starts_with(".hopper");
        let mut added: Vec<&String> = now.iter().filter(|(rel, s)| server(rel) && self.differs(rel, s)).map(|x| x.0).collect();
        let mut gone: Vec<&String> = self.files.keys().filter(|rel| server(rel) && !now.contains_key(*rel)).collect();
        let mut rest = Vec::new();
        // A jar renamed to or from `.disabled` is a rename there too.
        gone.retain(|rel| {
            let off = format!("{rel}.disabled");
            let (other, op) = match rel.strip_suffix(".disabled") {
                Some(on) => (on.to_string(), SyncOp::Enable { path: self.root.join(on) }),
                None => (off, SyncOp::Disable { path: self.root.join(rel) }),
            };
            let renamed = is_jar(rel) && !self.files.contains_key(&other) && now.get(&other).is_some_and(|s| s.0 == self.files[*rel].0);
            if renamed {
                added.retain(|a| **a != other);
                rest.push(op);
            }
            !renamed
        });
        rest.extend(gone.into_iter().map(|rel| SyncOp::Delete { path: self.root.join(rel) }));
        let copies = added.into_iter().map(|rel| SyncOp::Copy { src: self.root.join(rel), dst: self.root.join(rel) }).collect();
        Ok((copies, rest))
    }

    fn restore(&self) -> anyhow::Result<()> {
        let now = local_files(&self.root)?;
        for (rel, s) in &now {
            if !self.files.contains_key(rel) || self.differs(rel, s) {
                std::fs::remove_file(self.root.join(rel))?;
            }
        }
        for rel in self.files.keys() {
            let to = self.root.join(rel);
            if !to.is_file() {
                if let Some(d) = to.parent() {
                    std::fs::create_dir_all(d)?;
                }
                std::fs::copy(self.kept.join(rel), &to)?;
            }
        }
        Ok(())
    }
}

/// Plays the sync's changes to the mirror back on the server. A result whose
/// change didn't reach the server is marked failed and says so.
pub fn push(m: &Mirror, results: &mut [SyncResult]) {
    let touches = results.iter().any(|x| x.ok && server_rel(m, &x.op).is_some());
    if !touches {
        return;
    }
    let mut r = match connect(&m.site) {
        Ok(r) => r,
        Err(e) => {
            fail_all(m, results, &format!("{e:#}"));
            return;
        }
    };
    held(|| push_with(&mut *r, m, results));
}

/// The path on the server a sync result changed, when it changed the server.
fn server_rel(m: &Mirror, op: &SyncOp) -> Option<String> {
    match op {
        SyncOp::Copy { dst, .. } => rel_in(m, dst),
        SyncOp::Delete { path } | SyncOp::Retire { path, .. } | SyncOp::Disable { path } | SyncOp::Enable { path } => rel_in(m, path),
    }
}

fn fail_all(m: &Mirror, results: &mut [SyncResult], why: &str) {
    for x in results.iter_mut().filter(|x| x.ok && server_rel(m, &x.op).is_some()) {
        x.ok = false;
        x.error = Some(format!("{NOT_SENT}{why}"));
    }
}

pub fn push_with(r: &mut dyn Remote, m: &Mirror, results: &mut [SyncResult]) {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let backups = join(&m.folder, &format!("{}/{stamp}", crate::sync::BACKUP_DIR));
    let mut idx = load_index(&m.root);
    let mut made_backups = false;
    let mut touched_dirs: Vec<String> = Vec::new();
    for i in 0..results.len() {
        // The new jar didn't get there: the old one stays there too.
        let kept = crate::sync::keeps_old(&results[i].op, &results[..i]);
        let x = &mut results[i];
        if !x.ok {
            continue;
        }
        if kept {
            x.ok = false;
            x.error = Some(crate::sync::KEPT_OLD.into());
            continue;
        }
        let Some(rel) = server_rel(m, &x.op) else { continue };
        let remote = join(&m.folder, &rel);
        let dir = rel.rsplit_once('/').map(|d| d.0.to_string()).unwrap_or_default();
        // Where the old file went, to take it back if the new one doesn't arrive.
        let mut aside = None;
        let step = (|| -> anyhow::Result<()> {
            // Turned off: the jar stays, renamed; an old `.disabled` copy in
            // the way goes to the backups.
            if let SyncOp::Disable { .. } = &x.op {
                let off = format!("{rel}.disabled");
                if idx.contains_key(&off) {
                    if !made_backups {
                        r.mkdirs(&backups)?;
                        made_backups = true;
                    }
                    r.rename(&join(&m.folder, &off), &join(&backups, &off.replace('/', "_"))).with_context(|| format!("keeping a backup of {off}"))?;
                    idx.remove(&off);
                }
                r.rename(&remote, &join(&m.folder, &off)).with_context(|| format!("turning off {rel}"))?;
                idx.remove(&rel);
                return Ok(());
            }
            // Turned on: the `.disabled` copy is renamed back, unless a copy
            // that's on is there already (the off one is then a leftover).
            if let SyncOp::Enable { .. } = &x.op {
                let off = format!("{rel}.disabled");
                if idx.contains_key(&rel) {
                    if !made_backups {
                        r.mkdirs(&backups)?;
                        made_backups = true;
                    }
                    r.rename(&join(&m.folder, &off), &join(&backups, &off.replace('/', "_"))).with_context(|| format!("keeping a backup of {off}"))?;
                } else {
                    r.rename(&join(&m.folder, &off), &remote).with_context(|| format!("turning on {rel}"))?;
                }
                idx.remove(&off);
                return Ok(());
            }
            // What's there now goes to the server's backups first. The
            // mirror doesn't follow every folder, so those are asked.
            let followed = rel.split_once('/').is_none_or(|(top, _)| wanted(top, true, 0));
            let there = idx.contains_key(&rel)
                || (!followed && {
                    let name = rel.rsplit('/').next().unwrap_or(&rel);
                    r.list(&join(&m.folder, &dir)).is_ok_and(|l| l.iter().any(|e| !e.dir && e.name == name))
                });
            if there {
                if !made_backups {
                    r.mkdirs(&backups)?;
                    made_backups = true;
                }
                let name = rel.replace('/', "_");
                let mut kept = join(&backups, &name);
                // Changed twice in one second: the name is taken there.
                if r.rename(&remote, &kept).is_err() {
                    kept = join(&backups, &format!("2-{name}"));
                    r.rename(&remote, &kept).with_context(|| format!("keeping a backup of {rel}"))?;
                }
                aside = Some((kept, idx.remove(&rel)));
            }
            if let SyncOp::Copy { dst, .. } = &x.op {
                if !dir.is_empty() {
                    r.mkdirs(&join(&m.folder, &dir))?;
                }
                r.put(dst, &remote).with_context(|| format!("uploading {rel}"))?;
            }
            Ok(())
        })();
        match step {
            Ok(()) => {
                if !touched_dirs.contains(&dir) {
                    touched_dirs.push(dir);
                }
            }
            Err(e) => {
                if matches!(x.op, SyncOp::Copy { .. })
                    && let Some((old, stamp)) = aside
                    && r.rename(&old, &remote).is_ok()
                    && let Some(stamp) = stamp
                {
                    idx.insert(rel.clone(), stamp);
                }
                x.ok = false;
                x.error = Some(format!("{NOT_SENT}{e:#}"));
            }
        }
    }
    // The new files' sizes and times as the server has them, so the next
    // refresh doesn't fetch them back.
    for dir in touched_dirs {
        let Ok(list) = r.list(&join(&m.folder, &dir)) else { continue };
        for e in list.into_iter().filter(|e| !e.dir) {
            let rel = if dir.is_empty() { e.name.clone() } else { format!("{dir}/{}", e.name) };
            if m.root.join(&rel).is_file() && wanted(&rel, false, e.size) {
                idx.insert(rel, (e.size, e.mtime));
            }
        }
    }
    save_index(&m.root, &idx);
    if made_backups {
        log::info!("{}: replaced and removed files kept in {backups} on the server", m.site.host);
    }
}

/// The servers on `site`, each with a local copy of its top-level files
/// (server.properties, start scripts), and the SSH key seen when the site
/// has none pinned yet. Mods and configs come down when they're compared.
pub fn discover(site: &FileSite) -> anyhow::Result<(Vec<crate::server::ServerInfo>, Option<String>)> {
    let mut r = connect(site)?;
    let mut out = Vec::new();
    for folder in servers(&mut *r, &site.folder)? {
        let m = Mirror { root: mirror_root(&site.id, &folder), site: site.clone(), folder };
        register(&m);
        held(|| fetch(&mut *r, &m, true))?;
        out.push(crate::server::load(&m.root));
    }
    let key = r.host_key().filter(|_| site.host_key.is_empty());
    Ok((out, key))
}

/// Tries a site: connects and lists its folder. Returns the servers found
/// and the SSH key seen (for pinning).
pub fn test(site: &FileSite) -> anyhow::Result<(Vec<String>, Option<String>)> {
    let mut r = connect(site)?;
    let found = servers(&mut *r, &site.folder)?;
    Ok((found, r.host_key()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// A server held in memory.
    #[derive(Default)]
    struct Fake {
        files: HashMap<String, (Vec<u8>, u64)>,
        dirs: std::collections::HashSet<String>,
        clock: u64,
        log: Vec<String>,
        fail_put: bool,
        /// Only puts of this path fail.
        fail_path: String,
    }

    impl Fake {
        fn add(&mut self, path: &str, body: &str) {
            self.clock += 1;
            self.files.insert(path.into(), (body.as_bytes().to_vec(), self.clock));
            let mut d = path.rsplit_once('/').map(|x| x.0).unwrap_or("");
            while !d.is_empty() {
                self.dirs.insert(d.to_string());
                d = d.rsplit_once('/').map(|x| x.0).unwrap_or("");
            }
        }
    }

    impl Remote for Fake {
        fn list(&mut self, dir: &str) -> anyhow::Result<Vec<Entry>> {
            let dir = dir.trim_end_matches('/');
            if !self.dirs.contains(dir) {
                bail!("no such folder {dir}");
            }
            let mut out = Vec::new();
            for (p, (b, t)) in &self.files {
                if let Some(name) = p.strip_prefix(&format!("{dir}/")).filter(|n| !n.contains('/')) {
                    out.push(Entry { name: name.into(), dir: false, size: b.len() as u64, mtime: *t });
                }
            }
            for d in &self.dirs {
                if let Some(name) = d.strip_prefix(&format!("{dir}/")).filter(|n| !n.contains('/')) {
                    out.push(Entry { name: name.into(), dir: true, size: 0, mtime: 0 });
                }
            }
            Ok(out)
        }
        fn get(&mut self, path: &str, local: &Path) -> anyhow::Result<()> {
            self.log.push(format!("get {path}"));
            std::fs::write(local, &self.files.get(path).context("missing")?.0)?;
            Ok(())
        }
        fn put(&mut self, local: &Path, path: &str) -> anyhow::Result<()> {
            self.log.push(format!("put {path}"));
            anyhow::ensure!(!self.fail_put && path != self.fail_path, "disk full");
            let body = std::fs::read_to_string(local)?;
            self.add(path, &body);
            Ok(())
        }
        fn rename(&mut self, from: &str, to: &str) -> anyhow::Result<()> {
            self.log.push(format!("rename {from} -> {to}"));
            let f = self.files.remove(from).context("missing")?;
            self.files.insert(to.into(), f);
            Ok(())
        }
        fn mkdirs(&mut self, dir: &str) -> anyhow::Result<()> {
            let mut d = dir.to_string();
            while !d.is_empty() {
                self.dirs.insert(d.clone());
                d = d.rsplit_once('/').map(|x| x.0.to_string()).unwrap_or_default();
            }
            Ok(())
        }
    }

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hopper-remotefs-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    /// Against a real server: `HOPPER_FILES_TEST=sftp|ftp|ftps,host,port,user,pass,folder`
    /// (a throwaway server with a server folder in `folder`). Lists it, copies
    /// it, uploads a jar, replaces it and removes it again, then checks the
    /// server's backups folder has the old ones.
    #[test]
    #[ignore]
    fn against_a_real_server() {
        let spec = std::env::var("HOPPER_FILES_TEST").expect("HOPPER_FILES_TEST");
        let p: Vec<&str> = spec.split(',').collect();
        let site = FileSite {
            id: format!("test{}", std::process::id()),
            proto: p[0].into(),
            host: p[1].into(),
            port: p[2].parse().unwrap(),
            user: p[3].into(),
            folder: p[5].into(),
            self_signed: true,
            ..Default::default()
        };
        set_secret(&site.id, p[4]).unwrap();
        let started = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let run = || -> anyhow::Result<()> {
            let (found, key) = test(&site)?;
            println!("servers: {found:?}, key: {key:?}");
            let folder = found.first().context("no server found")?.clone();
            let mut r = connect(&site)?;
            let m = Mirror { root: temp("real"), site: site.clone(), folder: folder.clone() };
            register(&m);
            let n = refresh_with(&mut *r, &m)?;
            println!("fetched {n}");
            assert_eq!(refresh_with(&mut *r, &m)?, 0, "a second refresh fetches nothing");
            let inst = temp("real-inst");
            std::fs::create_dir_all(&inst)?;
            std::fs::write(inst.join("hopper-test-1.jar"), "one")?;
            std::fs::write(inst.join("hopper-test-2.jar"), "two")?;
            let mods = m.root.join("mods");
            // Add, then replace, then remove: each a sync run.
            for ops in [
                vec![SyncOp::Copy { src: inst.join("hopper-test-1.jar"), dst: mods.join("hopper-test-1.jar") }],
                vec![
                    SyncOp::Delete { path: mods.join("hopper-test-1.jar") },
                    SyncOp::Copy { src: inst.join("hopper-test-2.jar"), dst: mods.join("hopper-test-2.jar") },
                ],
                vec![SyncOp::Delete { path: mods.join("hopper-test-2.jar") }],
            ] {
                let res = crate::sync::execute(ops, &m.root);
                assert!(res.iter().all(|x| x.ok), "{res:?}");
                assert_eq!(refresh_with(&mut *r, &m)?, 0, "uploads are known");
                std::thread::sleep(Duration::from_millis(1100));
            }
            let names: Vec<String> = r.list(&join(&folder, "mods"))?.into_iter().map(|e| e.name).collect();
            assert!(!names.iter().any(|n| n.starts_with("hopper-test")), "{names:?}");
            let backups = r.list(&join(&folder, crate::sync::BACKUP_DIR))?;
            println!("backups: {:?}", backups.iter().map(|e| &e.name).collect::<Vec<_>>());
            // Only this run's backups (a re-run on the same server has older ones).
            let kept: usize = backups
                .iter()
                .filter(|b| b.dir && b.name.parse::<u64>().is_ok_and(|t| t >= started))
                .map(|b| r.list(&join(&folder, &format!("{}/{}", crate::sync::BACKUP_DIR, b.name))).map_or(0, |l| l.iter().filter(|e| e.name.contains("hopper-test")).count()))
                .sum();
            assert_eq!(kept, 2, "both test jars kept in the server's backups");

            // A settings save, then an edit like Undo's, then a half-failed one.
            let read = |r: &mut Box<dyn Remote>, rel: &str| -> anyhow::Result<String> {
                let to = temp("real-read");
                r.get(&join(&folder, rel), &to)?;
                let t = std::fs::read_to_string(&to)?;
                std::fs::remove_file(&to)?;
                Ok(t)
            };
            let has = |r: &mut Box<dyn Remote>, dir: &str, name: &str| r.list(&join(&folder, dir)).is_ok_and(|l| l.iter().any(|e| e.name == name));
            let props = m.root.join("server.properties");
            edit_sent(&m.root, None, || Ok(std::fs::write(&props, "motd=hopper-test\n")?))?;
            assert_eq!(read(&mut r, "server.properties")?, "motd=hopper-test\n");
            std::thread::sleep(Duration::from_millis(1100));
            synced(&m.root, || {
                std::fs::create_dir_all(m.root.join("config"))?;
                std::fs::write(m.root.join("config/hopper-test-a.toml"), "a=1")?;
                std::fs::create_dir_all(&mods)?;
                Ok(std::fs::write(mods.join("hopper-test-3.jar"), "three")?)
            })?;
            assert_eq!(read(&mut r, "config/hopper-test-a.toml")?, "a=1");
            synced(&m.root, || Ok(std::fs::rename(mods.join("hopper-test-3.jar"), mods.join("hopper-test-3.jar.disabled"))?))?;
            assert!(has(&mut r, "mods", "hopper-test-3.jar.disabled") && !has(&mut r, "mods", "hopper-test-3.jar"));
            std::thread::sleep(Duration::from_millis(1100));
            // A folder where the upload's part file goes: that one can't be sent.
            r.mkdirs(&join(&folder, "config/hopper-test-b.toml.part"))?;
            let e = synced(&m.root, || {
                std::fs::write(m.root.join("config/hopper-test-a.toml"), "a=2")?;
                std::fs::write(m.root.join("config/hopper-test-b.toml"), "b=1")?;
                Ok(std::fs::remove_file(mods.join("hopper-test-3.jar.disabled"))?)
            })
            .unwrap_err();
            println!("failed as expected: {e:#}");
            assert_eq!(read(&mut r, "config/hopper-test-a.toml")?, "a=1");
            assert!(has(&mut r, "mods", "hopper-test-3.jar.disabled"), "nothing goes when an upload fails");
            assert_eq!(std::fs::read_to_string(m.root.join("config/hopper-test-a.toml"))?, "a=1");
            assert!(mods.join("hopper-test-3.jar.disabled").is_file());
            std::thread::sleep(Duration::from_millis(1100));
            synced(&m.root, || {
                std::fs::remove_file(m.root.join("config/hopper-test-a.toml"))?;
                Ok(std::fs::remove_file(mods.join("hopper-test-3.jar.disabled"))?)
            })?;
            assert!(!has(&mut r, "config", "hopper-test-a.toml") && !has(&mut r, "mods", "hopper-test-3.jar.disabled"));
            assert_eq!(refresh_with(&mut *r, &m)?, 0, "the mirror knows the server");
            let _ = std::fs::remove_dir_all(&m.root);
            let _ = std::fs::remove_dir_all(&inst);
            Ok(())
        };
        let r = run();
        let _ = set_secret(&site.id, "");
        r.unwrap();
    }

    #[test]
    fn keeps_only_what_sync_reads() {
        assert!(wanted("mods", true, 0));
        assert!(wanted("mods/create-6.0.jar", false, 30 << 20));
        assert!(!wanted("mods/.connector/x.jar", false, 1));
        assert!(wanted("config/create-common.toml", false, 100));
        assert!(wanted("server.properties", false, 100));
        assert!(wanted("run.bat", false, 100));
        assert!(!wanted("world", true, 0));
        assert!(!wanted("libraries", true, 0));
        assert!(!wanted("server.jar", false, 100));
        assert!(wanted("logs/latest.log", false, 100));
        assert!(!wanted("logs/2026-10-01-1.log.gz", false, 100));
        assert!(!wanted(".hopper-backups", true, 0));
    }

    #[test]
    fn finds_servers_in_a_folder() {
        let mut f = Fake::default();
        f.add("/home/mc/servers/TNP/server.properties", "x");
        f.add("/home/mc/servers/ATM/server.properties", "x");
        f.add("/home/mc/servers/junk/readme.txt", "x");
        assert_eq!(servers(&mut f, "/home/mc/servers").unwrap(), vec!["/home/mc/servers/ATM", "/home/mc/servers/TNP"]);
        assert_eq!(servers(&mut f, "/home/mc/servers/TNP/").unwrap(), vec!["/home/mc/servers/TNP/"]);
        assert_eq!(join("/", "a"), "/a");
        assert_eq!(join("/srv/", "/mods/x.jar"), "/srv/mods/x.jar");
    }

    #[test]
    fn mirror_fetches_only_changes_and_pushes_back_with_backups() {
        let mut f = Fake::default();
        f.add("/srv/server.properties", "server-port=25565");
        f.add("/srv/mods/a-1.jar", "A1");
        f.add("/srv/mods/b-1.jar", "B1");
        f.add("/srv/world/level.dat", "big");
        let root = temp("mirror");
        let site = FileSite { id: "s1".into(), proto: "sftp".into(), ..Default::default() };
        let m = Mirror { root: root.clone(), site, folder: "/srv".into() };
        assert_eq!(refresh_with(&mut f, &m).unwrap(), 3);
        assert!(!root.join("world").exists());
        assert_eq!(std::fs::read_to_string(root.join("mods/b-1.jar")).unwrap(), "B1");
        // Nothing changed: nothing comes down.
        f.log.clear();
        assert_eq!(refresh_with(&mut f, &m).unwrap(), 0);
        assert!(f.log.is_empty());
        // One changed on the server, one went.
        f.add("/srv/mods/a-1.jar", "A1 again");
        f.files.remove("/srv/mods/b-1.jar");
        assert_eq!(refresh_with(&mut f, &m).unwrap(), 1);
        assert!(!root.join("mods/b-1.jar").exists());

        // A sync on the mirror: a-1 replaced by a-2, plus a new c-1.
        let inst = temp("inst");
        std::fs::create_dir_all(&inst).unwrap();
        std::fs::write(inst.join("a-2.jar"), "A2").unwrap();
        std::fs::write(inst.join("c-1.jar"), "C1").unwrap();
        let ops = vec![
            SyncOp::Delete { path: root.join("mods/a-1.jar") },
            SyncOp::Copy { src: inst.join("a-2.jar"), dst: root.join("mods/a-2.jar") },
            SyncOp::Copy { src: inst.join("c-1.jar"), dst: root.join("mods/c-1.jar") },
        ];
        let mut results = crate::sync::execute_local(ops, &root);
        assert!(results.iter().all(|r| r.ok));
        f.log.clear();
        push_with(&mut f, &m, &mut results);
        assert!(results.iter().all(|r| r.ok), "{results:?}");
        assert!(!f.files.contains_key("/srv/mods/a-1.jar"));
        assert!(f.files.keys().any(|k| k.starts_with("/srv/.hopper-backups/") && k.ends_with("mods_a-1.jar")));
        assert_eq!(f.files["/srv/mods/a-2.jar"].0, b"A2");
        assert_eq!(f.files["/srv/mods/c-1.jar"].0, b"C1");
        // The uploads are known: the next refresh fetches nothing.
        f.log.clear();
        assert_eq!(refresh_with(&mut f, &m).unwrap(), 0);
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&inst);
    }

    /// A mod off on the server and on in the pack: syncing renames it back
    /// there too, and the mirror knows it.
    #[test]
    fn mirror_turns_a_jar_back_on() {
        let mut f = Fake::default();
        f.add("/srv/mods/magic-1.jar.disabled", "M1");
        let root = temp("mirror-on");
        let site = FileSite { id: "s2".into(), proto: "sftp".into(), ..Default::default() };
        let m = Mirror { root: root.clone(), site, folder: "/srv".into() };
        assert_eq!(refresh_with(&mut f, &m).unwrap(), 1);
        let mut results = crate::sync::execute_local(vec![SyncOp::Enable { path: root.join("mods/magic-1.jar") }], &root);
        assert!(results.iter().all(|r| r.ok), "{results:?}");
        assert!(root.join("mods/magic-1.jar").is_file());
        push_with(&mut f, &m, &mut results);
        assert!(results.iter().all(|r| r.ok), "{results:?}");
        assert_eq!(f.files["/srv/mods/magic-1.jar"].0, b"M1");
        assert!(!f.files.contains_key("/srv/mods/magic-1.jar.disabled"));
        f.log.clear();
        assert_eq!(refresh_with(&mut f, &m).unwrap(), 0, "the renamed jar is known");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_saved_setting_reaches_the_server_and_a_failed_one_is_put_back() {
        let base = std::env::temp_dir().join(format!("hopper-remotefs-edit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let m = Mirror { root: base.clone(), site: FileSite::default(), folder: "/srv".into() };
        let mut r = Fake::default();
        r.add("/srv/server.properties", "motd=old\n");
        r.add("/srv/eula.txt", "eula=true\n");
        let file = m.root.join("server.properties");

        let (_, results) = edit_with(&mut r, &m, None, || Ok(std::fs::write(&file, "motd=new\n")?)).unwrap();
        assert!(results.len() == 1 && results[0].ok, "{:?}", results.iter().map(|x| &x.error).collect::<Vec<_>>());
        assert_eq!(r.files["/srv/server.properties"].0, b"motd=new\n");
        let kept = std::fs::read_to_string(results[0].backup.as_ref().unwrap()).unwrap();
        assert_eq!(kept, "motd=old\n");
        assert!(!r.log.iter().any(|l| l == "put /srv/eula.txt"));

        r.fail_put = true;
        let (_, results) = edit_with(&mut r, &m, None, || Ok(std::fs::write(&file, "motd=lost\n")?)).unwrap();
        assert!(!results[0].ok);
        assert_eq!(r.files["/srv/server.properties"].0, b"motd=new\n");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "motd=new\n");
        let _ = std::fs::remove_dir_all(&base);
    }

    fn text(p: PathBuf) -> String {
        std::fs::read_to_string(p).unwrap_or_default()
    }

    /// An edit that keeps its own History (Undo, a crash fix, a log delete):
    /// the server gets exactly what it changed.
    #[test]
    fn an_edit_of_the_mirror_reaches_the_server() {
        let root = temp("synced");
        let m = Mirror { root: root.clone(), site: FileSite::default(), folder: "/srv".into() };
        let mut f = Fake::default();
        f.add("/srv/mods/a.jar", "A");
        f.add("/srv/mods/b.jar", "B");
        f.add("/srv/config/x.toml", "x=1");
        f.add("/srv/logs/latest.log", "log");
        f.add("/srv/world/level.dat", "big");
        synced_with(&mut f, &m, || {
            std::fs::rename(root.join("mods/a.jar"), root.join("mods/a.jar.disabled"))?;
            std::fs::remove_file(root.join("mods/b.jar"))?;
            std::fs::write(root.join("mods/c.jar"), "C")?;
            std::fs::write(root.join("config/x.toml"), "x=2")?;
            std::fs::create_dir_all(root.join(".hopper-backups/1"))?;
            std::fs::write(root.join(".hopper-backups/1/x.toml"), "x=1")?;
            Ok(())
        })
        .unwrap();
        assert_eq!(f.files["/srv/mods/a.jar.disabled"].0, b"A");
        assert_eq!(f.files["/srv/mods/c.jar"].0, b"C");
        assert_eq!(f.files["/srv/config/x.toml"].0, b"x=2");
        assert!(!f.files.contains_key("/srv/mods/a.jar") && !f.files.contains_key("/srv/mods/b.jar"));
        // The old ones are kept on the server; nothing of Hopper's own goes up.
        let kept: Vec<&String> = f.files.keys().filter(|k| k.starts_with("/srv/.hopper-backups/")).collect();
        assert_eq!(kept.len(), 2, "{kept:?}");
        assert!(f.files.contains_key("/srv/world/level.dat") && f.files.contains_key("/srv/logs/latest.log"));
        assert_eq!(refresh_with(&mut f, &m).unwrap(), 0, "what was sent is known");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// One upload fails: nothing is lost, the server and Hopper's copy
    /// (History too) are as before.
    #[test]
    fn a_half_sent_edit_is_put_back() {
        let root = temp("synced-fail");
        let m = Mirror { root: root.clone(), site: FileSite::default(), folder: "/srv".into() };
        let mut f = Fake::default();
        f.add("/srv/mods/old.jar", "OLD");
        f.add("/srv/config/a.toml", "a=1");
        f.add("/srv/config/b.toml", "b=1");
        refresh_with(&mut f, &m).unwrap();
        std::fs::create_dir_all(root.join(".hopper-backups/1")).unwrap();
        std::fs::write(root.join(".hopper-backups/1/entry"), "history").unwrap();
        f.fail_path = "/srv/config/b.toml".into();
        let e = synced_with(&mut f, &m, || {
            std::fs::write(root.join("config/a.toml"), "a=2")?;
            std::fs::write(root.join("config/b.toml"), "b=2")?;
            std::fs::write(root.join("mods/new.jar"), "NEW")?;
            std::fs::remove_file(root.join("mods/old.jar"))?;
            std::fs::remove_file(root.join(".hopper-backups/1/entry"))?;
            Ok(())
        })
        .unwrap_err();
        assert!(e.to_string().starts_with("Couldn't save on the server: "), "{e}");
        assert_eq!(f.files["/srv/config/a.toml"].0, b"a=1");
        assert_eq!(f.files["/srv/config/b.toml"].0, b"b=1");
        assert_eq!(f.files["/srv/mods/old.jar"].0, b"OLD");
        assert!(!f.files.contains_key("/srv/mods/new.jar"));
        assert_eq!(text(root.join("config/a.toml")), "a=1");
        assert_eq!(text(root.join("config/b.toml")), "b=1");
        assert_eq!(text(root.join("mods/old.jar")), "OLD");
        assert!(!root.join("mods/new.jar").exists());
        assert_eq!(text(root.join(".hopper-backups/1/entry")), "history");
        let _ = std::fs::remove_dir_all(&root);
    }
}
