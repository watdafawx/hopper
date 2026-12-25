//! Updating a server from its pack's server pack, previewed like a modpack
//! update ([`crate::packdiff`]): which mods the new server pack adds,
//! updates and drops, and a three-way merge of its other files (config,
//! scripts) against the server pack the server came from.
//!
//! The server pack the server came from is recorded in [`MARKER`] when
//! Hopper builds or updates a server from one. Without that record the
//! instance's installed pack version is assumed. That old server pack is
//! never downloaded whole: its file list (with CRCs) comes from the zip's
//! central directory, and only files both sides changed are read from it.
//!
//! World folders and server state (ops, whitelist, bans) are never touched.

use crate::cf;
use crate::hosting::server_pack::{self as sp, Action, ModSource};
use crate::instances::Instance;
use crate::jobs::Job;
use crate::modpack;
use crate::packdiff::{self, FileAction, ModAction, ModChange, UpdatePlan};
use crate::serverpack::{self, ZipEntry};
use crate::server::{self, ServerInfo, Status};
use anyhow::{Context as _, bail};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

/// In the server folder: which server pack it was built or last updated
/// from.
pub const MARKER: &str = ".hopper-server-pack.json";

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Marker {
    pub project_id: u64,
    /// The (client) pack file this server pack belongs to.
    pub pack_file_id: u64,
    pub server_pack_file_id: u64,
    /// The server pack's file name.
    pub server_pack: String,
}

/// What `root` records about its server pack.
pub fn recorded(root: &Path) -> Option<Marker> {
    serde_json::from_slice(&fs::read(root.join(MARKER)).ok()?).ok()
}

/// [`recorded`] for a server anywhere: its folder, or through its Hopper
/// Server.
pub fn recorded_on(server: &crate::server::ServerInfo) -> Option<Marker> {
    match &server.remote {
        Some(r) => {
            let text = crate::hopperd::Client::for_remote(r).ok()?.read_text(&r.id, MARKER).ok()?;
            serde_json::from_str(&text).ok()
        }
        None => recorded(&server.root),
    }
}

pub fn record(root: &Path, m: &Marker) -> anyhow::Result<()> {
    fs::write(root.join(MARKER), serde_json::to_vec_pretty(m)?)?;
    Ok(())
}

/// Server state a server pack must never overwrite.
const STATE_FILES: [&str; 5] = [
    "ops.json",
    "whitelist.json",
    "banned-players.json",
    "banned-ips.json",
    "usercache.json",
];

/// The folder in a History entry that holds an update's files by their
/// place in the server folder.
pub(crate) const HISTORY_DIR: &str = "server-pack-update";

/// Whether a server pack file at `rel` is the pack's to update: not the
/// world (`level` is the server's level-name) and not server state.
fn updatable(rel: &str, level: &str) -> bool {
    let low = rel.to_ascii_lowercase();
    let top = low.split('/').next().unwrap_or("");
    if low.contains('/') && (top == level.to_ascii_lowercase() || top.starts_with("world")) {
        return false;
    }
    !STATE_FILES.contains(&low.as_str()) && !low.starts_with(".hopper")
}

/// A jar directly under mods/: its file name.
fn mod_jar(rel: &str) -> Option<&str> {
    let name = rel.strip_prefix("mods/").or_else(|| rel.strip_prefix("MODS/"))?;
    (!name.contains('/') && name.to_ascii_lowercase().ends_with(".jar")).then_some(name)
}

fn key(crc: u32, size: u64) -> String {
    format!("{crc:08x}-{size}")
}

/// [`key`] of a file on disk.
fn file_key(path: &Path) -> Option<String> {
    let b = fs::read(path).ok()?;
    let mut c = flate2::Crc::new();
    c.update(&b);
    Some(key(c.sum(), b.len() as u64))
}

/// One side of the comparison: a server pack's files and jars.
#[derive(Default)]
struct Side {
    /// Non-jar files by path in the server folder → [`key`].
    files: HashMap<String, String>,
    /// Jars under mods/ by file name → size.
    jars: HashMap<String, u64>,
    /// Remote entries by path, for the old server pack.
    remote: HashMap<String, ZipEntry>,
    mods_included: bool,
}

/// Splits a server pack's entries into [`Side`]. `entry(i)` gives the
/// (crc, size) of entry `i`.
fn side(
    names: &[String],
    level: &str,
    mut entry: impl FnMut(usize) -> anyhow::Result<(u32, u64)>,
) -> anyhow::Result<(Side, String)> {
    let plan = sp::plan(names);
    let prefix = sp::wrapper_prefix(names);
    let mut s = Side {
        mods_included: matches!(plan.mods, ModSource::Included(_)),
        ..Default::default()
    };
    for (i, a) in plan.actions.iter().enumerate() {
        let Action::Copy(rel) = a else { continue };
        if !updatable(rel, level) {
            continue;
        }
        let (crc, size) = entry(i)?;
        match mod_jar(rel) {
            Some(j) => {
                s.jars.insert(j.to_string(), size);
            }
            None => {
                s.files.insert(rel.clone(), key(crc, size));
            }
        }
    }
    Ok((s, prefix))
}

/// Everything a server pack update would do, before it does it.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct ServerPlan {
    /// The changes, as for a modpack update: `plan.file` is the new server
    /// pack, `plan.kept_mods` the server's mods that aren't the pack's.
    pub plan: UpdatePlan,
    /// The pack version the server pack belongs to.
    pub pack: cf::File,
    /// (on the server, the pack's) NeoForge, when they differ.
    pub loader: Option<(String, String)>,
    /// The server pack compared against, by file name.
    pub base: Option<String>,
    /// `base` is a guess: the server has no record of its server pack.
    pub base_assumed: bool,
    /// Why the server's mods aren't compared, when they aren't.
    pub mods_note: Option<String>,
    /// Server mods that stay as they are.
    pub kept: KeptMods,
    /// Updates left out because the server runs the version the instance
    /// has (you updated it past, or back from, the pack's): they move the
    /// server to the pack's version only when you choose to reset to it
    /// ([`ServerPlan::reset_versions`]).
    #[serde(default)]
    pub kept_versions: Vec<ModChange>,
    /// The server pack file the server is on now, from its record (0: no
    /// record). Only for the toast: it says "reinstalled" or "rolled back"
    /// instead of "updated".
    #[serde(default)]
    pub from_file_id: u64,
    /// Made on a Hopper Server, which keeps it under this id: applying it
    /// sends the id and the picks, not the plan back (a big pack's plan is
    /// megabytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
}

impl ServerPlan {
    /// Puts the mods [`Self::kept_versions`] holds back to the pack's
    /// versions too.
    pub fn reset_versions(&mut self) {
        self.plan.mods.append(&mut self.kept_versions);
        self.kept.yours = 0;
    }

    /// A plan around `plan`, for tests.
    #[cfg(test)]
    pub(crate) fn of(plan: UpdatePlan) -> ServerPlan {
        ServerPlan {
            pack: plan.file.clone(),
            plan,
            loader: None,
            base: None,
            base_assumed: false,
            mods_note: None,
            kept: KeptMods::default(),
            kept_versions: Vec::new(),
            from_file_id: 0,
            plan_id: None,
        }
    }

    /// The plan with `picks`' mod choices made: mods on your versions
    /// reset when asked, dropped mods kept.
    pub fn picked(&self, picks: &Picks) -> ServerPlan {
        let mut p = self.clone();
        if picks.reset_versions {
            p.reset_versions();
        }
        if !picks.keep.is_empty() {
            let keep: HashSet<String> = picks.keep.iter().map(|k| k.to_lowercase()).collect();
            p.plan.mods.retain(|m| !(m.action == ModAction::Remove && keep.contains(&m.from.to_lowercase())));
        }
        p
    }
}

/// What the person picked in a server pack update, sent with the plan (or
/// its id) to [`apply`].
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Picks {
    /// Conflicting files where the pack's copy wins.
    pub take: HashSet<String>,
    /// Dropped mods one of the server's own mods needs, kept (file names).
    pub keep: HashSet<String>,
    /// Mods on the server's own versions go to the pack's too.
    pub reset_versions: bool,
    /// The paired instance's own copies of files its update kept (see
    /// [`note_picks`]): the server gets them too, unless it has its own edit.
    pub carry: Vec<CarryFile>,
}

/// One file the instance's update kept as the player's, with its text.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct CarryFile {
    pub rel: String,
    pub text: String,
}

/// In an instance: the files its last pack update kept as the player's that
/// a server needs too, for that pack file.
pub const PICKS_FILE: &str = ".hopper-pack-picks.json";

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
struct PickRecord {
    pack_file_id: u64,
    files: Vec<String>,
    /// Servers updated to that version without the files: Server sync
    /// offers to send them ([`left_out`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    left_out: Vec<String>,
}

/// Picks larger than this stay home: settings files and scripts are small.
const CARRY_MAX: usize = 4 << 20;

/// Whether a player's copy of `rel` matters for joining a server or for
/// how the server plays: server and common configs, default configs,
/// server and startup scripts, global data packs. Client settings
/// (`*-client.toml`, options.txt, client scripts) never go, nor does
/// `fml.toml`: the loader's own settings for each machine.
pub fn join_relevant(rel: &str) -> bool {
    if !crate::configdiff::safe_rel(rel) || crate::configdiff::is_noise(rel) || crate::packpicks::player_own(rel) {
        return false;
    }
    let l = rel.replace('\\', "/").to_ascii_lowercase();
    let Some((top, rest)) = l.split_once('/') else { return false };
    if l == "config/fml.toml" {
        return false;
    }
    match top {
        "kubejs" => ["server_scripts/", "startup_scripts/", "data/"].iter().any(|p| rest.starts_with(p)),
        "config" | "defaultconfigs" | "global_packs" | "openloader" | "scripts" => {
            !crate::configdiff::client_side(top, rest)
        }
        _ => false,
    }
}

/// Notes in instance `root` which files its update to `pack_file_id` kept
/// as the player's ([`crate::modpack::Overrides::carry`]); the ones a server
/// needs go along when its server is updated to the same version.
pub fn note_picks(root: &Path, pack_file_id: u64, kept: &[String]) {
    let mut files: Vec<String> = kept.iter().filter(|r| join_relevant(r)).cloned().collect();
    files.sort();
    files.dedup();
    if files.is_empty() {
        let _ = fs::remove_file(root.join(PICKS_FILE));
        return;
    }
    write_record(root, &PickRecord { pack_file_id, files, left_out: Vec::new() });
}

fn read_record(inst_root: &Path) -> Option<PickRecord> {
    serde_json::from_slice(&fs::read(inst_root.join(PICKS_FILE)).ok()?).ok()
}

fn write_record(root: &Path, r: &PickRecord) {
    if let Err(e) = serde_json::to_vec_pretty(r).map_err(anyhow::Error::from).and_then(|b| Ok(fs::write(root.join(PICKS_FILE), b)?)) {
        log::warn!("noting pack picks in {}: {e:#}", root.display());
    }
}

/// Whether `server` was updated to the instance's version without the
/// player's kept files, and they weren't sent or turned down since.
pub fn left_out(inst_root: &Path, server: &Path, pack_file_id: u64) -> bool {
    let s = server.to_string_lossy();
    read_record(inst_root).is_some_and(|r| r.pack_file_id == pack_file_id && r.left_out.iter().any(|l| *l == s))
}

/// Notes (`out`) or clears [`left_out`]. Nothing to note when the update to
/// this version kept no files.
pub fn set_left_out(inst_root: &Path, server: &Path, pack_file_id: u64, out: bool) {
    let Some(mut r) = read_record(inst_root).filter(|r| r.pack_file_id == pack_file_id) else { return };
    let s = server.to_string_lossy().into_owned();
    let had = r.left_out.contains(&s);
    if had == out {
        return;
    }
    r.left_out.retain(|l| *l != s);
    if out {
        r.left_out.push(s);
    }
    write_record(inst_root, &r);
}

/// The instance's picks to carry to its server updated to `pack_file_id`:
/// the files [`note_picks`] noted for that version, as they are now. None
/// when the server goes to another version.
pub fn carry_for(inst_root: &Path, pack_file_id: u64) -> Vec<CarryFile> {
    let Some(r) = read_record(inst_root).filter(|r| r.pack_file_id == pack_file_id) else {
        return Vec::new();
    };
    let mut size = 0;
    let mut out = Vec::new();
    for rel in r.files.into_iter().filter(|r| join_relevant(r)) {
        // Text only: these are settings and scripts.
        let Ok(text) = fs::read_to_string(inst_root.join(&rel)) else { continue };
        size += text.len();
        if size > CARRY_MAX {
            log::warn!("pack picks: over {CARRY_MAX} bytes, {rel} and later stay home");
            break;
        }
        out.push(CarryFile { rel, text });
    }
    out
}

/// What a carried file does on the server after its update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Carry {
    /// The server has the pack's copy (or none): the player's goes there.
    Write,
    /// Already the same.
    Same,
    /// The server has its own edit of it: that stays.
    KeepServer,
}

/// Where the player's copy of `rel` (`mine`) stands against the server's
/// file after the update (`server`): the server's own edits — kept files,
/// merges, conflicts where the pack's copy wasn't taken, or a file the
/// server pack doesn't ship — stay the server's.
fn carry_verdict(plan: &UpdatePlan, take: &HashSet<String>, rel: &str, server: Option<&[u8]>, mine: &[u8]) -> Carry {
    let Some(have) = server else { return Carry::Write };
    if have == mine {
        return Carry::Same;
    }
    if servers_own(plan, take, rel) { Carry::KeepServer } else { Carry::Write }
}

/// The player's copy of a file against the server's, before the update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnServer {
    Missing,
    Same,
    Differs,
}

/// How `files` compare with the server's copies now.
pub fn on_server(server: &ServerInfo, files: &[CarryFile]) -> anyhow::Result<HashMap<String, OnServer>> {
    if files.is_empty() {
        return Ok(HashMap::new());
    }
    let rels: Vec<String> = files.iter().map(|f| f.rel.clone()).collect();
    let have: HashMap<String, String> = match &server.remote {
        Some(r) => crate::hopperd::Client::for_remote(r)?.hashes(&r.id, &rels)?,
        None => rels
            .iter()
            .filter_map(|r| {
                let path = server.root.join(r);
                match fs::read(&path) {
                    Ok(b) => Some((r.clone(), sha1(&b))),
                    // Open in another program: there, and not known to match.
                    Err(_) => path.is_file().then(|| (r.clone(), String::new())),
                }
            })
            .collect(),
    };
    Ok(files
        .iter()
        .map(|f| {
            let on = match have.get(&f.rel) {
                None => OnServer::Missing,
                Some(h) if *h == sha1(f.text.as_bytes()) => OnServer::Same,
                Some(_) => OnServer::Differs,
            };
            (f.rel.clone(), on)
        })
        .collect())
}

fn sha1(b: &[u8]) -> String {
    sha1_smol::Sha1::from(b).hexdigest()
}

/// [`carry_verdict`] before the update, from how the file stands now: one
/// the update writes takes the player's copy whatever is there.
pub(crate) fn forecast(plan: &UpdatePlan, take: &HashSet<String>, rel: &str, on: OnServer) -> Carry {
    let rewritten = plan.files.iter().find(|f| f.rel == rel).is_some_and(|f| match f.action {
        FileAction::Add | FileAction::Update | FileAction::Remove => true,
        // Taken: the pack's copy, whoever edited it.
        FileAction::Conflict | FileAction::KeepYours | FileAction::Merge | FileAction::KeepDropped => take.contains(rel),
    });
    match on {
        _ if rewritten => Carry::Write,
        OnServer::Missing => Carry::Write,
        OnServer::Same => Carry::Same,
        OnServer::Differs if servers_own(plan, take, rel) => Carry::KeepServer,
        OnServer::Differs => Carry::Write,
    }
}

/// Whether the server's copy of `rel` is its own edit, which the player's
/// copy never replaces unless picked (`take`).
fn servers_own(plan: &UpdatePlan, take: &HashSet<String>, rel: &str) -> bool {
    match plan.files.iter().find(|f| f.rel == rel) {
        Some(f) => match f.action {
            // One a mod only wrote out again holds nobody's edit.
            FileAction::KeepYours => !take.contains(rel) && plan.your_edits.iter().any(|e| e == rel),
            FileAction::KeepDropped | FileAction::Merge | FileAction::Conflict => !take.contains(rel),
            FileAction::Add | FileAction::Update | FileAction::Remove => false,
        },
        // Unchanged on both sides: the server has the pack's copy.
        None => !plan.same.iter().any(|s| s == rel),
    }
}

/// Whether a clean update of `server` needs a plan that wasn't compared:
/// its Hopper Server leaves the files only it edited as they are otherwise.
pub fn clean_needs_quick(server: &ServerInfo) -> bool {
    server.remote.as_ref().is_some_and(|r| {
        crate::hopperd::Client::for_remote(r).is_ok_and(|c| !c.can(crate::hopperd::PACK_CLEAN_COMPARED))
    })
}

/// The pack's author has no server pack for the version asked for: only the
/// mods can be synced.
#[derive(Debug)]
pub struct NoServerPack(String);

impl std::fmt::Display for NoServerPack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NoServerPack {}

/// The pack versions a server could be updated to: the newer one first
/// (when `latest` is set), then the instance's. Only versions with a
/// server pack.
pub fn targets(inst: &Instance, latest: Option<cf::File>) -> anyhow::Result<Vec<cf::File>> {
    let Some(p) = inst.pack.as_ref().filter(|p| p.project_id != 0) else {
        bail!("{} wasn't installed from a modpack.", inst.name);
    };
    if crate::modrinth::is_mr(p.project_id) {
        bail!("Modrinth packs don't publish server packs.");
    }
    let installed = cf::file(p.project_id, p.file_id).context("looking up the pack on CurseForge")?;
    let installed_id = installed.id;
    let mut out: Vec<cf::File> = latest
        .into_iter()
        .filter(|f| f.id != installed_id)
        .chain([installed])
        .filter(|f| f.server_pack_file_id.is_some_and(|id| id != 0))
        .collect();
    out.dedup_by_key(|f| f.id);
    if out.is_empty() {
        let name = if p.name.is_empty() { &inst.name } else { &p.name };
        bail!(NoServerPack(format!("The author of {name} didn't publish a server pack for this version.")));
    }
    Ok(out)
}

/// Downloads `pack`'s server pack and works out what updating `server` to
/// it would do. `inst` is the instance the server runs. Mods are always
/// compared with the old server pack (its file list is cheap to read).
/// Other files only with `compare`; without, the server pack's copy of
/// every file that differs is the default, like the CurseForge app.
pub fn plan(
    server: &ServerInfo,
    inst: &Instance,
    pack: &cf::File,
    compare: bool,
    job: &Job,
) -> anyhow::Result<ServerPlan> {
    // A server on a Hopper Server: the panel plans it next to the files.
    if let Some(r) = &server.remote {
        return crate::hopperd::Client::for_remote(r)?.pack_plan(&r.id, inst, pack, compare, job);
    }
    let pid = inst.pack.as_ref().map_or(0, |p| p.project_id);
    let sp_id = pack.server_pack_file_id.filter(|id| *id != 0).ok_or_else(|| {
        anyhow::anyhow!("{} has no server pack.", pack.display_name)
    })?;
    let level = server
        .properties
        .get("level-name")
        .cloned()
        .unwrap_or_else(|| "world".into());

    job.detail("Reading the pack's loader");
    let manifest = modpack::read_manifest(&modpack::fetch_pack_zip(pack, job)?)?;
    // A finished download's 100% isn't the next step's.
    job.progress(0, 0);
    let loader = match (
        manifest.loader().strip_prefix("neoforge-").map(str::to_string),
        crate::server_update::server_neoforge(&server.root),
    ) {
        (Some(want), Some(have)) if want != have => Some((have, want)),
        _ => None,
    };

    let file = cf::file(pid, sp_id).context("looking up the server pack on CurseForge")?;
    let new_zip = modpack::fetch_pack_zip(&file, job)?;
    job.check_cancelled()?;
    job.detail("Reading the server pack");
    job.progress(0, 0);
    let names = sp::zip_names(&new_zip)?;
    let mut z = zip::ZipArchive::new(fs::File::open(&new_zip)?)?;
    let (new, prefix) = side(&names, &level, |i| {
        let e = z.by_index_raw(i)?;
        Ok((e.crc32(), e.size()))
    })?;

    // The server pack the server came from.
    let marker = recorded(&server.root).filter(|m| m.project_id == pid && m.server_pack_file_id != 0);
    let base_assumed = marker.is_none();
    let base_id = base_server_pack(
        marker.as_ref().map(|m| m.server_pack_file_id),
        inst.pack.as_ref().map_or(0, |p| p.server_pack_file_id),
        file.id,
    );
    let mut base_name = None;
    let mut base_url = None;
    let mut base_prefix = prefix.clone();
    let base: Option<Side> = if base_id == 0 {
        None
    } else if base_id == file.id {
        base_name = Some(file.file_name.clone());
        let mut z = zip::ZipArchive::new(fs::File::open(&new_zip)?)?;
        side(&names, &level, |i| {
            let e = z.by_index_raw(i)?;
            Ok((e.crc32(), e.size()))
        })
        .ok()
        .map(|(s, _)| s)
    } else {
        job.detail("Reading the old server pack's file list");
        (|| -> anyhow::Result<Side> {
            let f = cf::file(pid, base_id)?;
            let url = cf::download_url(&f)?;
            let entries = serverpack::remote_zip_entries(&url, f.file_length)?;
            let names: Vec<String> = entries.iter().map(|e| e.name.clone()).collect();
            let (mut s, p) = side(&names, &level, |i| Ok((entries[i].crc32, entries[i].size)))?;
            let plan = sp::plan(&names);
            for (i, a) in plan.actions.iter().enumerate() {
                if let Action::Copy(rel) = a
                    && s.files.contains_key(rel)
                {
                    s.remote.insert(rel.clone(), entries[i].clone());
                }
            }
            base_name = Some(f.file_name.clone());
            base_url = Some(url);
            base_prefix = p;
            Ok(s)
        })()
        .inspect_err(|e| log::warn!("old server pack: {e:#}"))
        .ok()
    };

    // Config and other files.
    job.detail("Comparing files");
    let file_base = base.as_ref().filter(|_| compare);
    let (mut files, same) =
        packdiff::plan_files_by(file_base.map(|b| &b.files), &new.files, &server.root, file_key);
    // Files that differ from the new server pack but aren't the server's
    // edits: the old server pack's copy (its file list is read even for a
    // quick update), or only spacing and comments apart from the new one.
    // They take the pack's copy without asking.
    let quiet = {
        let mut z = zip::ZipArchive::new(fs::File::open(&new_zip)?)?;
        packdiff::settle_unedited(&mut files, |rel| {
            let path = server.root.join(rel);
            if base.as_ref().and_then(|b| b.files.get(rel)).is_some_and(|k| file_key(&path).as_ref() == Some(k)) {
                return packdiff::Edited::Untouched;
            }
            let (Ok(yours), Some(theirs)) = (fs::read(&path), read(&mut z, &packdiff::entry_name(&prefix, rel))) else {
                return packdiff::Edited::Yours;
            };
            packdiff::edited(rel, None, &yours, &theirs)
        })
    };
    // The server's own edits among the files the pack left alone. A quest
    // file can't be told from one FTB Quests saved again: it counts as one.
    let your_edits: Vec<String> = {
        let mut z = zip::ZipArchive::new(fs::File::open(&new_zip)?)?;
        files
            .iter()
            .filter(|f| f.action == FileAction::KeepYours)
            .filter(|f| {
                packdiff::quest_file(&f.rel)
                    || match (fs::read(server.root.join(&f.rel)), read(&mut z, &packdiff::entry_name(&prefix, &f.rel))) {
                        (Ok(have), Some(pack)) => packdiff::really_edited(&f.rel, &have, &pack),
                        // Can't tell: the server's copy stays.
                        _ => true,
                    }
            })
            .map(|f| f.rel.clone())
            .collect()
    };
    let mut merged = HashMap::new();
    let (mut leave, mut stayed) = (Vec::new(), Vec::new());
    let mut quiet = quiet;
    if let Some(b) = file_base {
        job.detail("Merging what you and the pack both changed");
        stayed = packdiff::left_out(&mut files, &b.files, &new.files, &server.root, &mut leave);
        let z = std::cell::RefCell::new(zip::ZipArchive::new(fs::File::open(&new_zip)?)?);
        let s = packdiff::settle(
            &mut files,
            |c, rel| match c {
                packdiff::Copy::Base => match (&base_url, b.remote.get(rel)) {
                    (Some(url), Some(e)) => serverpack::remote_zip_read(url, e).ok(),
                    (None, _) => read(&mut z.borrow_mut(), &packdiff::entry_name(&base_prefix, rel)),
                    _ => None,
                },
                packdiff::Copy::Theirs => read(&mut z.borrow_mut(), &packdiff::entry_name(&prefix, rel)),
                packdiff::Copy::Yours => fs::read(server.root.join(rel)).ok(),
            },
            |_| false,
        );
        job.check_cancelled()?;
        merged = s.merged;
        quiet.extend(s.quiet);
        stayed.extend(s.stayed);
        stayed.extend(your_edits.iter().filter(|r| packdiff::script(r)).map(|r| packdiff::Stayed { rel: r.clone(), why: packdiff::Why::Script, settings: Vec::new() }));
        stayed.sort_by(|a, b| a.rel.cmp(&b.rel));
    }

    // Mods.
    let mut added = Vec::new();
    let mut kept_versions = Vec::new();
    let (mods, kept, mods_note) = if new.mods_included {
        let (m, mut k, a) = mod_changes(&server.mods_dir(), &new.jars, base.as_ref().map(|b| &b.jars));
        added = a;
        let dir = server.mods_dir();
        let (mut m, held) = split_versions(m, |jar| own_version(&dir, base.as_ref().map(|b| &b.jars), inst, jar));
        k.yours = held.len();
        kept_versions = held;
        // The instance knows these mods: their projects and icons.
        for c in m.iter_mut().chain(kept_versions.iter_mut()) {
            let jar = if c.to.is_empty() { &c.from } else { &c.to };
            let stem = serverpack::jar_stem(jar);
            if let Some(a) = inst
                .addons
                .iter()
                .find(|a| a.file_name.eq_ignore_ascii_case(jar) || (!stem.is_empty() && serverpack::jar_stem(&a.file_name) == stem))
            {
                c.project = a.project_id;
                c.icon = a.icon.clone();
                if !a.name.is_empty() {
                    c.name = a.name.clone();
                }
            }
        }
        (m, k, None)
    } else {
        (
            Vec::new(),
            KeptMods::default(),
            Some(format!(
                "{} doesn't include its mods (it downloads them at first start), so only its other files are compared. Server sync brings the mods over from the instance.",
                file.file_name
            )),
        )
    };

    // Mods the server pack drops that the server's own mods need.
    let dropped: Vec<(String, String, u64, String)> = mods
        .iter()
        .filter(|m| m.action == ModAction::Remove)
        .map(|m| (m.from.clone(), m.name.clone(), m.project, m.icon.clone()))
        .collect();
    let added_low: HashSet<String> = added.iter().map(|a| a.to_ascii_lowercase()).collect();
    let addon_of = |jar: &str| {
        let stem = serverpack::jar_stem(jar);
        inst.addons
            .iter()
            .find(|a| a.file_name.eq_ignore_ascii_case(jar) || (!stem.is_empty() && serverpack::jar_stem(&a.file_name) == stem))
    };
    let needed = packdiff::needed_by_yours(&server.mods_dir(), &dropped, |jar| {
        added_low
            .contains(&jar.to_ascii_lowercase())
            .then(|| addon_of(jar).map(|a| (a.name.clone(), a.project_id, a.icon.clone())).unwrap_or_default())
    });
    let your_mods = added
        .iter()
        .map(|jar| {
            let a = addon_of(jar);
            ModChange {
                name: a.filter(|a| !a.name.is_empty()).map_or_else(|| serverpack::jar_stem(jar), |a| a.name.clone()),
                from: jar.clone(),
                project: a.map_or(0, |a| a.project_id),
                icon: a.map(|a| a.icon.clone()).unwrap_or_default(),
                ..Default::default()
            }
        })
        .collect();
    let mut skip_rels: HashSet<String> = new.files.keys().cloned().collect();
    if let Some(b) = &base {
        skip_rels.extend(b.files.keys().cloned());
    }
    let mut your_files = packdiff::your_files(&server.root, new.files.keys().map(String::as_str), &skip_rels);
    // The world and server state aren't "your files": they're never touched.
    your_files.retain(|r| updatable(r, &level));
    let your_ids = packdiff::mod_ids(&server.mods_dir(), added.iter().map(String::as_str));
    let (your_files, mod_made) = packdiff::split_made(your_files, &your_ids);
    let owners = crate::configowner::folder_file_owners(
        &server.root,
        &server.mods_dir(),
        Some(inst),
        files.iter().filter(|f| f.action == FileAction::Conflict).map(|f| f.rel.as_str()),
    );

    Ok(ServerPlan {
        plan: UpdatePlan {
            file,
            mods,
            files,
            kept_mods: kept.added,
            off: Vec::new(),
            off_old: HashMap::new(),
            removed: Vec::new(),
            updated: Vec::new(),
            still_off: Vec::new(),
            base_known: file_base.is_some(),
            compared: compare,
            needed,
            your_mods,
            your_files,
            mod_made,
            new_zip,
            prefixes: vec![prefix],
            same,
            merged,
            settings: Default::default(),
            settings_merged: Default::default(),
            quiet,
            your_edits,
            owners,
            stayed,
            leave,
            seen: Default::default(),
        },
        pack: pack.clone(),
        loader,
        base: base_name,
        base_assumed,
        mods_note,
        kept,
        kept_versions,
        from_file_id: marker.as_ref().map_or(0, |m| m.server_pack_file_id),
        plan_id: None,
    })
}

/// Splits off the updates that would move a server mod off a version of its
/// own (`own(jar)`, see [`own_version`]): the server keeps those unless you
/// reset to the pack's versions. Additions, removals, and same-name
/// refreshes stay in.
fn split_versions(mods: Vec<ModChange>, own: impl Fn(&str) -> bool) -> (Vec<ModChange>, Vec<ModChange>) {
    mods.into_iter().partition(|m| {
        let renamed = !m.from.trim_end_matches(".disabled").eq_ignore_ascii_case(&m.to);
        !(m.action == ModAction::Update && renamed && own(&m.from))
    })
}

/// Whether the server's `jar` (in `dir`) is a version someone chose: the
/// instance runs it, and the installed server pack (`base`, when it could be
/// read) didn't ship that file. Hopper Server's instance is the server folder
/// itself, so being in the instance alone says nothing there.
fn own_version(dir: &Path, base: Option<&HashMap<String, u64>>, inst: &Instance, jar: &str) -> bool {
    let name = jar.trim_end_matches(".disabled");
    let size = fs::metadata(dir.join(jar)).map(|m| m.len()).ok();
    let shipped = base.is_some_and(|b| b.iter().any(|(k, v)| k.eq_ignore_ascii_case(name) && Some(*v) == size));
    !shipped && inst.addons.iter().any(|a| a.file_name.trim_end_matches(".disabled").eq_ignore_ascii_case(name))
}

/// The server pack to compare against (0: none): the recorded one, else the
/// instance's version as a guess. A guess that's the version being
/// installed (the instance updated first) would say the server has this
/// pack already, so every mod it added reads as left off and every config
/// change as yours: no base then, and differences are listed to choose.
fn base_server_pack(recorded: Option<u64>, instance_sp: u64, target: u64) -> u64 {
    match recorded {
        Some(id) => id,
        None if instance_sp == target => 0,
        None => instance_sp,
    }
}

fn read(z: &mut zip::ZipArchive<fs::File>, name: &str) -> Option<Vec<u8>> {
    let mut e = z.by_name(name).ok()?;
    if e.size() > 16 << 20 {
        return None;
    }
    let mut b = Vec::new();
    e.read_to_end(&mut b).ok()?;
    Some(b)
}

/// Jars in `dir`, by file name → size.
fn jars_in(dir: &Path) -> HashMap<String, u64> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let md = e.metadata().ok()?;
            (md.is_file() && name.to_ascii_lowercase().ends_with(".jar")).then(|| (name, md.len()))
        })
        .collect()
}

/// Turned-off jars in `dir` (`foo.jar.disabled`), by the name without
/// `.disabled` → (file name on disk, size).
fn disabled_in(dir: &Path) -> HashMap<String, (String, u64)> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let base = name.strip_suffix(".disabled").filter(|b| b.to_ascii_lowercase().ends_with(".jar"))?;
            let md = e.metadata().ok()?;
            md.is_file().then(|| (base.to_string(), (name.clone(), md.len())))
        })
        .collect()
}

/// The file name a pack jar is written under: off stays off.
fn dest_name(m: &ModChange) -> String {
    if m.from.to_ascii_lowercase().ends_with(".disabled") {
        format!("{}.disabled", m.to)
    } else {
        m.to.clone()
    }
}

/// Server mods that stay as they are, by why.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct KeptMods {
    /// Not the pack's: you added them.
    pub added: usize,
    /// Pack mods where the server runs the instance's version, not the
    /// pack's: kept unless you reset to the pack's versions.
    pub yours: usize,
    /// No longer set: every pack mod the server lacks is added.
    pub left_off: usize,
}

/// The server's mods against the new server pack's jars. Like the
/// CurseForge app, the server ends up with every mod the server pack
/// ships, in the pack's version. Same name and size is the same file; a
/// jar with the same name stem is another version of the mod.
///
/// - a pack jar the server lacks is added, even one an older server pack
///   had too (a missed or failed update must not keep it off for good);
/// - a pack jar the server has in another version is replaced by it;
/// - a jar the old server pack (`base`) shipped and the new one drops is
///   removed when the server has that exact file;
/// - a pack mod you turned off (`.jar.disabled`) stays off: it isn't
///   added again, and a new version arrives turned off (`from` is the
///   `.disabled` file);
/// - every other server jar is yours and stays.
///
/// Without `base` nothing is removed.
fn mod_changes(
    dir: &Path,
    new: &HashMap<String, u64>,
    base: Option<&HashMap<String, u64>>,
) -> (Vec<ModChange>, KeptMods, Vec<String>) {
    let have = jars_in(dir);
    let low = |s: &str| s.to_ascii_lowercase();
    let off: HashMap<String, (String, u64)> =
        disabled_in(dir).into_iter().map(|(k, v)| (low(&k), v)).collect();
    let mut off_stems: Vec<(String, &(String, u64))> =
        off.iter().map(|(k, v)| (serverpack::jar_stem(k), v)).collect();
    off_stems.sort_by(|a, b| a.1.0.cmp(&b.1.0));
    let mut off_used: HashSet<String> = HashSet::new();
    let have_low: HashMap<String, &String> = have.keys().map(|k| (low(k), k)).collect();
    let new_low: HashSet<String> = new.keys().map(|k| low(k)).collect();
    let base_low: Option<HashMap<String, u64>> =
        base.map(|b| b.iter().map(|(k, v)| (low(k), *v)).collect());
    let mut by_stem: HashMap<String, Vec<&String>> = HashMap::new();
    let mut have_sorted: Vec<&String> = have.keys().collect();
    have_sorted.sort();
    for h in have_sorted {
        by_stem.entry(serverpack::jar_stem(h)).or_default().push(h);
    }
    let mut used: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    let mut kept = KeptMods::default();
    let mut added = Vec::new();
    let mut new_sorted: Vec<(&String, &u64)> = new.iter().collect();
    new_sorted.sort();
    for (name, &size) in new_sorted {
        let stem = serverpack::jar_stem(name);
        let update = |from: &String| ModChange {
            name: stem.clone(),
            from: from.clone(),
            to: name.clone(),
            action: ModAction::Update,
            ..Default::default()
        };
        if let Some(h) = have_low.get(&low(name)) {
            used.insert(low(h));
            if have[*h] != size {
                out.push(update(h));
            }
            continue;
        }
        // You turned this exact jar off: it stays off.
        if let Some((file, s)) = off.get(&low(name)) {
            off_used.insert(low(file));
            if *s != size {
                out.push(update(file));
            }
            continue;
        }
        let other = by_stem.get(&stem).and_then(|v| {
            v.iter()
                .find(|h| !used.contains(&low(h)) && !new_low.contains(&low(h)))
                .copied()
        });
        match other {
            Some(h) => {
                used.insert(low(h));
                out.push(update(h));
            }
            None => {
                // Another version you turned off: the new one arrives off.
                let off_other = off_stems
                    .iter()
                    .find(|(s, (f, _))| *s == stem && !off_used.contains(&low(f)))
                    .map(|(_, v)| v.0.clone());
                match off_other {
                    Some(file) => {
                        off_used.insert(low(&file));
                        out.push(update(&file));
                    }
                    None => out.push(ModChange {
                        name: stem,
                        from: String::new(),
                        to: name.clone(),
                        action: ModAction::Add,
                        ..Default::default()
                    }),
                }
            }
        }
    }
    let mut gone: Vec<&String> = have
        .keys()
        .filter(|h| !used.contains(&low(h)) && !new_low.contains(&low(h)))
        .collect();
    gone.sort();
    for h in gone {
        if base_low.as_ref().is_some_and(|b| b.get(&low(h)) == Some(&have[h])) {
            out.push(ModChange {
                name: serverpack::jar_stem(h),
                from: h.clone(),
                to: String::new(),
                action: ModAction::Remove,
                ..Default::default()
            });
        } else {
            kept.added += 1;
            added.push(h.clone());
        }
    }
    (out, kept, added)
}

/// The pack version a server runs, for its page: from its server pack
/// record (`marker`, which every update from a server pack writes), else
/// the pack its own hopper.json names (`own`). Never the paired instance's
/// version on its own word: the instance updates first and the server can
/// stay behind. `paired` only names a version both are on.
pub fn server_version(own: Option<&crate::instances::PackRef>, marker: Option<&Marker>, paired: Option<&crate::instances::PackRef>) -> Option<String> {
    let pid = paired.map_or(0, |p| p.project_id);
    let same_pack = |id: u64| pid == 0 || id == pid;
    let named = |p: &crate::instances::PackRef| Some(p.version.trim().to_string()).filter(|v| !v.is_empty());
    if let Some(m) = marker.filter(|m| m.pack_file_id != 0 && same_pack(m.project_id)) {
        if let Some(v) = [paired, own].into_iter().flatten().find(|p| p.file_id == m.pack_file_id).and_then(named) {
            return Some(v);
        }
        let label = crate::instance_ops::pack_version_label(&m.server_pack);
        return Some(if label.is_empty() { m.server_pack.clone() } else { label }).filter(|v| !v.is_empty());
    }
    own.filter(|p| same_pack(p.project_id)).and_then(named)
}

/// The instance update dialog's line about its paired server `name`.
pub fn paired_line(name: &str) -> String {
    format!("{name} gets this update too when you sync it.")
}

/// After a server pack update, when `n` mods on the server are older than
/// the pack's own (server packs are sometimes built from an older list).
pub fn behind_note(n: usize) -> Option<String> {
    (n > 0).then(|| {
        format!(
            "The server pack has older versions of {} than the pack you play. Server sync updates {}.",
            crate::words::count(n, "mod"),
            if n == 1 { "it" } else { "them" }
        )
    })
}

/// What [`apply`] did.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Report {
    pub loader: Option<(String, String)>,
    pub mods: [usize; 3],
    pub files: usize,
    pub removed: usize,
    pub panel: Option<String>,
    pub backups: Option<PathBuf>,
    /// The instance's picks written to the server ([`Picks::carry`]).
    #[serde(default)]
    pub carried: Vec<String>,
    /// Picks not written: the server has its own edit of the file.
    #[serde(default)]
    pub kept_server: Vec<String>,
}

/// "a.toml, b.json and c.toml", from paths: four names still read as a
/// sentence, a long list says how many more.
pub fn file_names(rels: &[String]) -> String {
    let names: Vec<String> = rels.iter().map(|r| r.rsplit('/').next().unwrap_or(r).to_string()).collect();
    if names.len() > 4 { crate::words::names(&names, 3) } else { crate::groupdeps::and_list(&names) }
}

impl Report {
    /// What happened to the instance's picks, for a note: `None` when
    /// none were sent.
    pub fn picks_note(&self) -> Option<String> {
        let list = file_names;
        let mut out = Vec::new();
        if !self.carried.is_empty() {
            out.push(format!("Your picks for {} went to the server too.", list(&self.carried)));
        }
        if !self.kept_server.is_empty() {
            let it = if self.kept_server.len() == 1 { "it was" } else { "they were" };
            out.push(format!("Kept the server's own {}: {it} changed on the server too.", list(&self.kept_server)));
        }
        (!out.is_empty()).then(|| out.join(" "))
    }

    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if let Some((from, to)) = &self.loader {
            parts.push(format!("NeoForge {from} » {to}"));
        }
        let [a, u, r] = self.mods;
        parts.push(format!("mods: {a} added, {u} updated, {r} removed"));
        parts.push(format!("{} written, {} removed", crate::words::count(self.files, "file"), self.removed));
        if let Some(p) = &self.panel {
            parts.push(p.clone());
        }
        parts.join(" · ")
    }
}

/// Updates `server` as `p` with `picks` says. Refuses while the server
/// answers a ping. Replaced and removed files go to
/// `.hopper-backups/<time>/server-pack-update/`.
pub fn apply(
    server: &ServerInfo,
    p: &ServerPlan,
    picks: &Picks,
    host: &str,
    java: &Path,
    panel: Option<&dyn crate::panel::ServerPanel>,
    job: &Job,
) -> anyhow::Result<Report> {
    // A server on a Hopper Server: the panel updates its own files.
    if let Some(r) = &server.remote {
        return crate::hopperd::Client::for_remote(r)?.pack_apply(&r.id, p, picks, job);
    }
    let p = &p.picked(picks);
    let take = &picks.take;
    crate::remotefs::local_only(&server.root, "Updating the server's pack")?;
    if matches!(server::ping(host, server.port()), Status::Online { .. }) {
        bail!("{} is running. Stop it first.", server.name);
    }
    let root = &server.root;
    let mut report = Report::default();
    // What the server records before this changes it: Undo all puts it back
    // with the files. No server pack record yet is a blank one.
    let mut before = crate::backups::PackBefore::of_server(root);
    before.server.get_or_insert_with(Marker::default);

    if let Some((have, want)) = &p.loader {
        crate::server_update::install_neoforge_server(root, want, java, job)?;
        crate::server_update::rewrite_run_scripts(root, have, want)?;
        report.loader = p.loader.clone();
    }
    if let (Some(want), Some(panel)) = (
        p.loader
            .as_ref()
            .map(|(_, w)| w.clone())
            .or_else(|| crate::server_update::server_neoforge(root)),
        panel,
    ) {
        report.panel = crate::server_update::point_panel(server, &want, panel, job);
    }

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let backups = root
        .join(crate::sync::BACKUP_DIR)
        .join(stamp.to_string())
        .join(HISTORY_DIR);
    crate::retention::schedule(root);
    let went = std::cell::RefCell::new(Vec::new());
    let stash = |rel: &str, keep: bool| -> anyhow::Result<()> {
        let src = root.join(rel);
        if !src.is_file() {
            return Ok(());
        }
        let dest = backups.join(rel);
        // Written twice (the pack's copy, then the player's): History keeps
        // what was there before the update.
        if keep && dest.is_file() {
            return Ok(());
        }
        fs::create_dir_all(dest.parent().unwrap_or(&backups))?;
        if keep {
            fs::copy(&src, &dest).with_context(|| format!("setting aside {rel}"))?;
        } else {
            fs::rename(&src, &dest)
                .or_else(|_| fs::copy(&src, &dest).and_then(|_| fs::remove_file(&src)))
                .with_context(|| format!("setting aside {rel}"))?;
            went.borrow_mut().push(rel.to_string());
        }
        Ok(())
    };

    let plan = &p.plan;
    let prefix = plan.prefixes.first().cloned().unwrap_or_default();
    let mut z = zip::ZipArchive::new(fs::File::open(&plan.new_zip)?)?;
    // What the update adds: Undo all takes it out again. From the plan and
    // not the folder, where a first try that failed may have put some.
    let mut came: Vec<String> = (plan.mods.iter())
        .filter(|m| !m.to.is_empty() && m.to != m.from)
        .map(|m| format!("mods/{}", dest_name(m)))
        .chain(plan.files.iter().filter(|f| f.action == FileAction::Add).map(|f| f.rel.clone()))
        .collect();
    // `rel` in the server pack, written to `dest_rel` in the server folder.
    let mut extract = |rel: &str, dest_rel: &str| -> anyhow::Result<()> {
        let mut e = z
            .by_name(&packdiff::entry_name(&prefix, rel))
            .with_context(|| format!("{rel} isn't in the server pack"))?;
        let dest = root.join(dest_rel);
        fs::create_dir_all(dest.parent().unwrap_or(root))?;
        let mut f = fs::File::create(&dest).with_context(|| format!("writing {}", dest.display()))?;
        std::io::copy(&mut e, &mut f).with_context(|| format!("extracting {rel}"))?;
        Ok(())
    };

    // Mods.
    let total = plan.mods.len();
    if total >= 2 {
        job.expect(total, crate::jobs::Unit::Mods, 0);
    }
    for (i, m) in plan.mods.iter().enumerate() {
        job.check_cancelled()?;
        if i % 20 == 0 {
            job.detail(format!("Updating mods ({i}/{total})"));
            job.progress(i, total);
        }
        if !m.from.is_empty() && m.action != ModAction::Add {
            stash(&format!("mods/{}", m.from), false)?;
        }
        if !m.to.is_empty() {
            extract(&format!("mods/{}", m.to), &format!("mods/{}", dest_name(m)))?;
        }
        report.mods[match m.action {
            ModAction::Add => 0,
            ModAction::Update => 1,
            ModAction::Remove => 2,
        }] += 1;
        job.file_done(0);
    }

    // Files.
    job.detail("Updating files");
    let mut o = plan.decisions(take);
    // A compared clean update: files only the server edited give way too.
    plan.take_packs(take, &mut o);
    for rel in &o.backup {
        stash(rel, true)?;
    }
    for rel in &o.remove {
        stash(rel, false)?;
        report.removed += 1;
    }
    for f in &plan.files {
        job.check_cancelled()?;
        let write = match f.action {
            FileAction::Add | FileAction::Update => true,
            FileAction::Conflict | FileAction::KeepYours | FileAction::Merge => take.contains(&f.rel),
            _ => false,
        };
        if write {
            // Nobody's edit, but Undo all needs the old version's copy.
            if f.action == FileAction::Update {
                stash(&f.rel, true)?;
            }
            extract(&f.rel, &f.rel)?;
            report.files += 1;
        }
    }
    for (rel, bytes) in &o.write {
        let out = root.join(rel);
        fs::create_dir_all(out.parent().unwrap_or(root))?;
        fs::write(out, bytes).with_context(|| format!("writing {rel}"))?;
        report.files += 1;
    }
    // The paired instance's picks, where the server hasn't its own edit.
    let level = server.properties.get("level-name").cloned().unwrap_or_else(|| "world".into());
    for c in &picks.carry {
        // Sent by a client: only server folders' settings and scripts.
        if !join_relevant(&c.rel) || !updatable(&c.rel, &level) {
            continue;
        }
        let path = root.join(&c.rel);
        let have = fs::read(&path).ok();
        match carry_verdict(plan, take, &c.rel, have.as_deref(), c.text.as_bytes()) {
            Carry::Same => {}
            Carry::KeepServer => report.kept_server.push(c.rel.clone()),
            Carry::Write => {
                if have.is_none() {
                    came.push(c.rel.clone());
                }
                stash(&c.rel, true)?;
                fs::create_dir_all(path.parent().unwrap_or(root))?;
                fs::write(&path, &c.text).with_context(|| format!("writing {}", c.rel))?;
                report.carried.push(c.rel.clone());
            }
        }
    }
    job.progress(total, total);

    record(
        root,
        &Marker {
            project_id: p.pack.mod_id,
            pack_file_id: p.pack.id,
            server_pack_file_id: plan.file.id,
            server_pack: plan.file.file_name.clone(),
        },
    )?;
    // History shows what it set aside as one pack update, like an instance's.
    let version = crate::instance_ops::pack_version_label(&p.pack.file_name);
    let version = if version.is_empty() { crate::instance_ops::pack_version_or_name(&p.pack.display_name) } else { version };
    // Only CurseForge file ids grow with time.
    let was = before.server.as_ref().map_or(0, |m| m.pack_file_id);
    let mark = crate::backups::PackMark {
        back: (was != 0 && !crate::modrinth::is_mr(p.pack.mod_id)).then_some(p.pack.id < was),
        before: Some(before),
        file_id: p.pack.id,
        came,
        swaps: plan.mods.iter().filter(|m| m.action == ModAction::Update && dest_name(m) != m.from).map(|m| (m.from.clone(), dest_name(m))).collect(),
        went: went.take().into_iter().filter(|r| !root.join(r).exists()).collect(),
        ..crate::backups::PackMark::new(server.name.clone(), version)
    };
    crate::backups::mark_pack(root, stamp, &mark);
    if backups.is_dir() {
        report.backups = Some(backups);
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worlds_and_state_stay() {
        assert!(!updatable("world/level.dat", "world"));
        assert!(!updatable("MyWorld/region/r.0.0.mca", "myworld"));
        assert!(!updatable("ops.json", "world"));
        assert!(updatable("config/foo.toml", "world"));
        assert!(updatable("kubejs/server_scripts/a.js", "world"));
        assert_eq!(mod_jar("mods/a-1.0.jar"), Some("a-1.0.jar"));
        assert_eq!(mod_jar("mods/sub/a.jar"), None);
        assert_eq!(mod_jar("config/a.jar"), None);
    }

    fn jars(list: &[(&str, u64)]) -> HashMap<String, u64> {
        list.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    fn server_dir(tag: &str, list: &[(&str, u64)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hopper-spu-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        for (n, size) in list {
            fs::write(dir.join(n), vec![0u8; *size as usize]).unwrap();
        }
        dir
    }

    fn by_action(ch: &[ModChange], a: ModAction) -> Vec<(String, String)> {
        let mut v: Vec<_> = ch
            .iter()
            .filter(|c| c.action == a)
            .map(|c| (c.from.clone(), c.to.clone()))
            .collect();
        v.sort();
        v
    }

    #[test]
    fn three_way_mods() {
        let dir = server_dir(
            "3w",
            &[
                ("same-1.0.jar", 1),
                ("jei-neoforge-1.21.1-19.0.jar", 1), // pack updates it
                ("mine-2.0.jar", 1),                 // you updated it, pack didn't
                ("dropped-1.0.jar", 1),              // pack drops it
                ("tweaked-1.0.jar", 2),              // pack drops it, you changed it
                ("extra-1.0.jar", 1),                // yours alone
            ],
        );
        let base = jars(&[
            ("same-1.0.jar", 1),
            ("jei-neoforge-1.21.1-19.0.jar", 1),
            ("mine-1.0.jar", 1),
            ("dropped-1.0.jar", 1),
            ("tweaked-1.0.jar", 1),
            ("offmod-1.0.jar", 1), // you left it off
        ]);
        let new = jars(&[
            ("same-1.0.jar", 1),
            ("jei-neoforge-1.21.1-19.5.jar", 1),
            ("mine-1.0.jar", 1),
            ("offmod-1.0.jar", 1),
            ("added-2.0.jar", 1),
        ]);
        let (ch, kept, _) = mod_changes(&dir, &new, Some(&base));
        // Like CurseForge: every pack mod ends up on the server.
        assert_eq!(
            by_action(&ch, ModAction::Add),
            vec![(String::new(), "added-2.0.jar".into()), (String::new(), "offmod-1.0.jar".into())]
        );
        assert_eq!(
            by_action(&ch, ModAction::Update),
            vec![
                ("jei-neoforge-1.21.1-19.0.jar".into(), "jei-neoforge-1.21.1-19.5.jar".into()),
                ("mine-2.0.jar".into(), "mine-1.0.jar".into()),
            ]
        );
        assert_eq!(by_action(&ch, ModAction::Remove), vec![("dropped-1.0.jar".into(), String::new())]);
        assert_eq!(kept, KeptMods { added: 2, yours: 0, left_off: 0 });
        let _ = fs::remove_dir_all(&dir);
    }

    /// TNP-LL8 (2026-10-28): a broken 1.78.0 update recorded 1.78.0's
    /// server pack without adding its new mods; the 1.78.1 update then
    /// read them as left off and skipped Create Aeronautics and others.
    /// A pack mod the server lacks is added, whatever the old pack had.
    #[test]
    fn missed_mods_from_an_older_pack_are_added() {
        let dir = server_dir("miss", &[("create-6.0.jar", 1), ("mine.jar", 1)]);
        let base = jars(&[("create-6.0.jar", 1), ("aeronautics-1.3.2.jar", 1), ("sable-2.0.6.jar", 1)]);
        let new = jars(&[("create-6.0.jar", 1), ("aeronautics-1.3.2.jar", 1), ("sable-2.0.6.jar", 1)]);
        let (ch, kept, _) = mod_changes(&dir, &new, Some(&base));
        assert_eq!(
            by_action(&ch, ModAction::Add),
            vec![(String::new(), "aeronautics-1.3.2.jar".into()), (String::new(), "sable-2.0.6.jar".into())]
        );
        assert!(by_action(&ch, ModAction::Update).is_empty());
        assert_eq!(kept.added, 1, "mine.jar stays");
        let _ = fs::remove_dir_all(&dir);
    }

    /// TNP-LL8 (2026-10-27): no record on the server, the instance already
    /// on 1.78.0, updating to 1.78.0's server pack added none of its six
    /// new mods. A guess equal to the target is no base.
    #[test]
    fn guessed_base_equal_to_target_is_none() {
        assert_eq!(base_server_pack(None, 9324083, 9324083), 0);
        assert_eq!(base_server_pack(None, 9300000, 9324083), 9300000);
        assert_eq!(base_server_pack(Some(9324083), 9324083, 9324083), 9324083);
        assert_eq!(base_server_pack(None, 0, 9324083), 0);
    }

    /// A pack mod you turned off on the server stays off: not added again,
    /// and a new version arrives as `.disabled`.
    #[test]
    fn turned_off_mods_stay_off() {
        let dir = server_dir(
            "off",
            &[("same-1.0.jar.disabled", 1), ("old-1.0.jar.disabled", 1), ("changed-1.0.jar.disabled", 1)],
        );
        let new = jars(&[("same-1.0.jar", 1), ("old-2.0.jar", 1), ("changed-1.0.jar", 5)]);
        let (ch, _, _) = mod_changes(&dir, &new, None);
        assert!(by_action(&ch, ModAction::Add).is_empty(), "nothing turned back on");
        assert_eq!(
            by_action(&ch, ModAction::Update),
            vec![
                ("changed-1.0.jar.disabled".into(), "changed-1.0.jar".into()),
                ("old-1.0.jar.disabled".into(), "old-2.0.jar".into()),
            ]
        );
        for c in &ch {
            assert!(dest_name(c).ends_with(".jar.disabled"), "{} arrives off", c.to);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// A server mod on the instance's version (GeOre 6.2.4 while the pack
    /// ships 6.2.3) stays unless you reset; other updates and additions go
    /// ahead either way.
    #[test]
    fn instance_versions_stay_unless_reset() {
        let ch = |from: &str, to: &str, a| ModChange { from: from.into(), to: to.into(), action: a, ..Default::default() };
        let mods = vec![
            ch("GeOre-1.21.1-6.2.4.jar", "GeOre-1.21.1-6.2.3.jar", ModAction::Update),
            ch("old-1.0.jar", "old-2.0.jar", ModAction::Update),
            ch("same-1.0.jar", "same-1.0.jar", ModAction::Update),
            ch("off-1.0.jar.disabled", "off-2.0.jar", ModAction::Update),
            ch("", "new-1.0.jar", ModAction::Add),
        ];
        let client = ["geore-1.21.1-6.2.4.jar", "same-1.0.jar", "off-1.0.jar"];
        let (go, held) = split_versions(mods, |j| client.contains(&j.trim_end_matches(".disabled").to_lowercase().as_str()));
        let froms = |v: &[ModChange]| v.iter().map(|m| m.from.clone()).collect::<Vec<_>>();
        assert_eq!(froms(&held), ["GeOre-1.21.1-6.2.4.jar", "off-1.0.jar.disabled"]);
        assert_eq!(froms(&go), ["old-1.0.jar", "same-1.0.jar", ""]);
    }

    #[test]
    fn what_the_installed_pack_shipped_is_not_the_servers_own_version() {
        // An untouched server read as its own instance, as Hopper Server does.
        let dir = server_dir("own", &[("a-1.0.jar", 1), ("b-1.5.jar", 1), ("c-1.0.jar", 2), ("d-1.0.jar.disabled", 1)]);
        let inst = Instance {
            addons: ["a-1.0.jar", "b-1.5.jar", "c-1.0.jar", "d-1.0.jar"]
                .into_iter()
                .map(|f| crate::instances::Addon { file_name: f.into(), ..Default::default() })
                .collect(),
            ..Default::default()
        };
        let base = jars(&[("a-1.0.jar", 1), ("b-1.0.jar", 1), ("c-1.0.jar", 1), ("D-1.0.jar", 1)]);
        let new = jars(&[("a-2.0.jar", 1), ("b-2.0.jar", 1), ("c-2.0.jar", 1), ("d-2.0.jar", 1)]);
        let (ch, _, _) = mod_changes(&dir, &new, Some(&base));
        let (go, held) = split_versions(ch, |j| own_version(&dir, Some(&base), &inst, j));
        let froms = |v: &[ModChange]| v.iter().map(|m| m.from.clone()).collect::<Vec<_>>();
        // Shipped by the installed pack (on or off): updated.
        assert_eq!(froms(&go), ["a-1.0.jar", "d-1.0.jar.disabled"]);
        // Another version, or the same name with other bytes: the server's.
        assert_eq!(froms(&held), ["b-1.5.jar", "c-1.0.jar"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn without_a_base_the_pack_wins() {
        let dir = server_dir("nb", &[("a-1.0.jar", 1), ("b-1.0.jar", 1), ("mine.jar", 1)]);
        let new = jars(&[("a-1.0.jar", 3), ("b-2.0.jar", 1), ("c-1.0.jar", 1)]);
        let (ch, kept, _) = mod_changes(&dir, &new, None);
        assert_eq!(by_action(&ch, ModAction::Add), vec![(String::new(), "c-1.0.jar".into())]);
        assert_eq!(
            by_action(&ch, ModAction::Update),
            vec![("a-1.0.jar".into(), "a-1.0.jar".into()), ("b-1.0.jar".into(), "b-2.0.jar".into())]
        );
        assert!(by_action(&ch, ModAction::Remove).is_empty());
        assert_eq!(kept.added, 1);
        let _ = fs::remove_dir_all(&dir);
    }
}

/// Plans and applies TNP-LL8's server pack to a scratch server that
/// records an older server pack, so the old side comes from CurseForge's
/// file list by range. Nothing of the user's is touched.
/// `cargo test real_server_pack_update -- --ignored --nocapture`
#[cfg(test)]
#[test]
#[ignore]
fn real_server_pack_update() {
    let inst = crate::instances::load(Path::new(r"G:\Games\Minecraft\Curse\Instances\TNP Limitless 8")).unwrap();
    let pack = inst.pack.clone().unwrap();
    let installed = cf::file(pack.project_id, pack.file_id).unwrap();
    let older = cf::files(pack.project_id, "", cf::Loader::Any)
        .unwrap()
        .into_iter()
        .filter(|f| f.is_server_pack != Some(true) && f.server_pack_file_id.is_some_and(|i| i != 0))
        .find(|f| f.id != installed.id && f.file_date < installed.file_date)
        .unwrap();
    println!("old: {}  new: {}", older.display_name, installed.display_name);

    let root = std::env::temp_dir().join("hopper-spu-real");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("mods")).unwrap();
    fs::create_dir_all(root.join("world")).unwrap();
    fs::write(root.join("world/level.dat"), "keep").unwrap();
    fs::write(root.join("ops.json"), "[]").unwrap();
    fs::write(root.join("server.properties"), "server-port=1\nlevel-name=world\n").unwrap();
    let nf = inst.loader.strip_prefix("neoforge-").unwrap();
    fs::write(
        root.join("run.bat"),
        format!("java @user_jvm_args.txt @libraries/net/neoforged/neoforge/{nf}/win_args.txt nogui %*\r\n"),
    )
    .unwrap();
    fs::write(root.join("mods/my-own-mod-1.0.jar"), "mine").unwrap();
    record(
        &root,
        &Marker {
            project_id: pack.project_id,
            pack_file_id: older.id,
            server_pack_file_id: older.server_pack_file_id.unwrap(),
            server_pack: older.display_name.clone(),
        },
    )
    .unwrap();
    let server = crate::server::discover(&std::env::temp_dir())
        .into_iter()
        .find(|s| s.root == root)
        .unwrap();

    // Seed the server as the old server pack left it: its jars (by size),
    // and three config files the pack changed: one as shipped, one with
    // your line on top, one rewritten.
    let old_sp = cf::file(pack.project_id, older.server_pack_file_id.unwrap()).unwrap();
    let url = cf::download_url(&old_sp).unwrap();
    let entries = serverpack::remote_zip_entries(&url, old_sp.file_length).unwrap();
    let names: Vec<String> = entries.iter().map(|e| e.name.clone()).collect();
    let old_plan = sp::plan(&names);
    let mut old_files = HashMap::new();
    for (i, a) in old_plan.actions.iter().enumerate() {
        let Action::Copy(rel) = a else { continue };
        match mod_jar(rel) {
            Some(j) => fs::File::create(root.join("mods").join(j))
                .unwrap()
                .set_len(entries[i].size)
                .unwrap(),
            None => {
                old_files.insert(rel.clone(), entries[i].clone());
            }
        }
    }
    let new_sp = cf::file(pack.project_id, installed.server_pack_file_id.unwrap()).unwrap();
    let new_zip = modpack::fetch_pack_zip(&new_sp, &crate::jobs::Jobs::default().start("dl")).unwrap();
    let new_names = sp::zip_names(&new_zip).unwrap();
    let new_prefix = sp::wrapper_prefix(&new_names);
    let mut z = zip::ZipArchive::new(fs::File::open(&new_zip).unwrap()).unwrap();
    let mut changed: Vec<String> = old_files
        .iter()
        .filter(|(rel, e)| {
            rel.ends_with(".toml")
                && z.by_name(&packdiff::entry_name(&new_prefix, rel))
                    .is_ok_and(|n| n.crc32() != e.crc32 && n.size() < 200_000)
        })
        .map(|(rel, _)| rel.clone())
        .collect();
    changed.sort();
    println!("{} .toml files the pack changed", changed.len());
    assert!(changed.len() >= 3, "need 3 changed config files");
    for (k, rel) in changed.iter().take(3).enumerate() {
        let base = serverpack::remote_zip_read(&url, &old_files[rel]).unwrap();
        let dest = root.join(rel);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        let body = match k {
            0 => base,
            1 => [b"# mine\n".as_slice(), &base].concat(),
            _ => b"totally = \"different\"\n".to_vec(),
        };
        fs::write(dest, body).unwrap();
    }

    let jobs = crate::jobs::Jobs::default();
    let job = jobs.start("test");
    let p = plan(&server, &inst, &installed, true, &job).unwrap();
    let action = |rel: &str| p.plan.files.iter().find(|f| f.rel == rel).map(|f| f.action);
    println!("seeded: {:?}", changed.iter().take(3).map(|r| (r, action(r))).collect::<Vec<_>>());
    assert_eq!(action(&changed[0]), Some(FileAction::Update));
    assert!(matches!(action(&changed[1]), Some(FileAction::Merge | FileAction::Conflict)));
    assert_eq!(action(&changed[2]), Some(FileAction::Conflict));
    println!(
        "base {:?} (assumed {}), loader {:?}",
        p.base, p.base_assumed, p.loader
    );
    println!(
        "mods +{} ~{} -{}  kept {:?}",
        p.plan.mod_count(ModAction::Add),
        p.plan.mod_count(ModAction::Update),
        p.plan.mod_count(ModAction::Remove),
        p.kept
    );
    for a in [FileAction::Add, FileAction::Update, FileAction::Conflict, FileAction::Merge, FileAction::Remove] {
        println!("files {a:?}: {}", p.plan.count(a));
    }
    assert!(p.plan.base_known && !p.base_assumed);
    assert!(p.loader.is_none());
    assert_eq!(p.kept.added, 1, "my-own-mod stays");

    let r = apply(&server, &p, &Picks::default(), "127.0.0.1", Path::new("java"), None, &job).unwrap();
    println!("{}", r.summary());
    assert_eq!(fs::read_to_string(root.join("world/level.dat")).unwrap(), "keep");
    assert_eq!(fs::read_to_string(root.join("ops.json")).unwrap(), "[]");
    assert!(root.join("mods/my-own-mod-1.0.jar").is_file());
    for m in &p.plan.mods {
        if !m.to.is_empty() {
            assert!(root.join("mods").join(&m.to).is_file(), "{} installed", m.to);
        }
        if m.action == ModAction::Remove || (m.action == ModAction::Update && m.from != m.to) {
            assert!(!root.join("mods").join(&m.from).exists(), "{} gone", m.from);
        }
    }
    assert!(r.backups.as_ref().is_some_and(|b| b.join("mods").is_dir()));
    if let Some(m) = p.plan.merged.get(&changed[1]) {
        assert_eq!(&fs::read(root.join(&changed[1])).unwrap(), m);
        assert!(m.starts_with(b"# mine"));
    }
    assert_eq!(fs::read(root.join(&changed[2])).unwrap(), b"totally = \"different\"\n", "conflict keeps yours");
    let written = p
        .plan
        .files
        .iter()
        .find(|f| f.action == FileAction::Add)
        .map(|f| root.join(&f.rel))
        .unwrap();
    assert!(written.is_file(), "{} written", written.display());
    assert_eq!(recorded(&root).unwrap().server_pack_file_id, p.plan.file.id);
    let _ = fs::remove_dir_all(&root);
}

#[cfg(test)]
mod picks_tests {
    use super::*;
    use crate::packdiff::FileChange;

    fn plan(files: &[(&str, FileAction)], same: &[&str]) -> UpdatePlan {
        let mut p = UpdatePlan::sample(0, 0);
        p.mods.clear();
        p.files = files.iter().map(|(r, a)| FileChange { rel: r.to_string(), action: *a }).collect();
        p.same = same.iter().map(|s| s.to_string()).collect();
        p
    }

    #[test]
    fn only_files_a_server_uses_are_carried() {
        for rel in [
            "config/ae2-common.toml",
            "config/mekanism/general.toml",
            "defaultconfigs/ftbultimine-server.snbt",
            "kubejs/server_scripts/recipes.js",
            "kubejs/startup_scripts/items.js",
            "kubejs/data/tnp/recipes/x.json",
            "scripts/crafttweaker.zs",
        ] {
            assert!(join_relevant(rel), "{rel}");
        }
        for rel in [
            "options.txt",
            "config/jei-client.toml",
            "config/fml.toml",
            "config/ae2-client.toml",
            "kubejs/client_scripts/tooltips.js",
            "kubejs/assets/x/lang/en_us.json",
            "resourcepacks/x.zip",
            "config/../server.properties",
            "/etc/passwd",
            "C:/Windows/x.toml",
            "config",
        ] {
            assert!(!join_relevant(rel), "{rel}");
        }
    }

    /// The live test (2026-12-18): the admin's own ftbultimine-server.snbt
    /// was overwritten. The player's pick for a file the server edited
    /// itself never replaces the server's: it stays and is reported.
    #[test]
    fn a_pick_writes_over_the_pack_copy_but_never_over_the_servers_edit() {
        let mut p = plan(
            &[
                ("config/kept-by-server.toml", FileAction::KeepYours),
                ("config/rewritten.toml", FileAction::KeepYours),
                ("config/merged.toml", FileAction::Merge),
                ("config/conflict-kept.toml", FileAction::Conflict),
                ("config/conflict-taken.toml", FileAction::Conflict),
                ("config/updated.toml", FileAction::Update),
            ],
            &["config/same.toml"],
        );
        p.your_edits = vec!["config/kept-by-server.toml".into()];
        let take: HashSet<String> = ["config/conflict-taken.toml".to_string()].into();
        let v = |rel: &str, have: Option<&[u8]>| carry_verdict(&p, &take, rel, have, b"mine");
        assert_eq!(v("config/kept-by-server.toml", Some(b"admin")), Carry::KeepServer);
        // A mod on the server wrote its settings out again: no admin edit.
        assert_eq!(v("config/rewritten.toml", Some(b"pack, reordered")), Carry::Write);
        assert_eq!(v("config/merged.toml", Some(b"merged")), Carry::KeepServer);
        assert_eq!(v("config/conflict-kept.toml", Some(b"admin")), Carry::KeepServer);
        assert_eq!(v("config/conflict-taken.toml", Some(b"pack")), Carry::Write);
        assert_eq!(v("config/updated.toml", Some(b"pack")), Carry::Write);
        assert_eq!(v("config/same.toml", Some(b"pack")), Carry::Write);
        // Not in the server pack and the server has its own copy: its own.
        assert_eq!(v("kubejs/server_scripts/admin.js", Some(b"admin")), Carry::KeepServer);
        assert_eq!(v("kubejs/server_scripts/new.js", None), Carry::Write);
        assert_eq!(v("config/kept-by-server.toml", Some(b"mine")), Carry::Same);
    }

    #[test]
    fn picks_noted_for_a_version_go_with_that_version_only() {
        let dir = std::env::temp_dir().join(format!("hopper-picks-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("config")).unwrap();
        fs::create_dir_all(dir.join("kubejs/server_scripts")).unwrap();
        fs::write(dir.join("config/ae2-common.toml"), "mine = true").unwrap();
        fs::write(dir.join("kubejs/server_scripts/a.js"), "// mine").unwrap();
        fs::write(dir.join("options.txt"), "fov:90").unwrap();
        let kept = ["config/ae2-common.toml", "kubejs/server_scripts/a.js", "options.txt"].map(String::from);
        note_picks(&dir, 87, &kept);
        let c = carry_for(&dir, 87);
        let rels: Vec<&str> = c.iter().map(|f| f.rel.as_str()).collect();
        assert_eq!(rels, ["config/ae2-common.toml", "kubejs/server_scripts/a.js"], "client settings stay home");
        assert_eq!(c[0].text, "mine = true");
        assert!(carry_for(&dir, 85).is_empty(), "another version gets none");
        // A clean server update leaves them out until they're sent.
        let srv = Path::new("G:/srv");
        set_left_out(&dir, srv, 87, true);
        assert!(left_out(&dir, srv, 87) && !left_out(&dir, Path::new("G:/other"), 87) && !left_out(&dir, srv, 88));
        assert_eq!(carry_for(&dir, 87).len(), 2, "the files stay noted");
        set_left_out(&dir, srv, 87, false);
        assert!(!left_out(&dir, srv, 87));
        // An update that kept nothing clears the note.
        note_picks(&dir, 88, &[]);
        assert!(!dir.join(PICKS_FILE).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn picks_make_the_mod_choices_on_the_plan() {
        let mut up = plan(&[], &[]);
        up.mods = vec![
            ModChange { name: "a".into(), from: "Needed-1.0.jar".into(), action: ModAction::Remove, ..Default::default() },
            ModChange { name: "b".into(), from: "gone-1.0.jar".into(), action: ModAction::Remove, ..Default::default() },
        ];
        let mut sp = ServerPlan::of(up);
        sp.kept_versions = vec![ModChange { name: "c".into(), from: "c-2.jar".into(), to: "c-1.jar".into(), action: ModAction::Update, ..Default::default() }];
        let none = sp.picked(&Picks::default());
        assert_eq!(none.plan.mods.len(), 2);
        let p = sp.picked(&Picks { keep: ["needed-1.0.jar".to_string()].into(), reset_versions: true, ..Default::default() });
        let froms: Vec<&str> = p.plan.mods.iter().map(|m| m.from.as_str()).collect();
        assert_eq!(froms, ["gone-1.0.jar", "c-2.jar"]);
        // Applying the picked plan again changes nothing more.
        assert_eq!(p.picked(&Picks::default()).plan.mods.len(), 2);
    }

    #[test]
    fn the_report_says_where_the_picks_went() {
        let r = Report {
            carried: vec!["config/ae2-common.toml".into(), "kubejs/server_scripts/a.js".into()],
            kept_server: vec!["defaultconfigs/ftbultimine-server.snbt".into()],
            ..Default::default()
        };
        assert_eq!(
            r.picks_note().unwrap(),
            "Your picks for ae2-common.toml and a.js went to the server too. Kept the server's own ftbultimine-server.snbt: it was changed on the server too."
        );
        let many = Report { carried: (1..=8).map(|i| format!("config/m{i}.toml")).collect(), ..Default::default() };
        assert_eq!(many.picks_note().unwrap(), "Your picks for m1.toml, m2.toml, m3.toml and 5 more went to the server too.");
        assert_eq!(Report::default().picks_note(), None);
        assert_eq!(behind_note(0), None);
        assert_eq!(behind_note(3).unwrap(), "The server pack has older versions of 3 mods than the pack you play. Server sync updates them.");
    }

    /// The live test (2026-12-18): the server page said v8.7 (the
    /// instance's) while the server's files were still 8.5.
    #[test]
    fn the_server_page_names_the_servers_own_version() {
        use crate::instances::PackRef;
        let pr = |file_id: u64, version: &str| PackRef { project_id: 7, file_id, version: version.into(), ..Default::default() };
        let inst = pr(870, "8.7");
        let m = |pack_file_id: u64, server_pack: &str| Marker { project_id: 7, pack_file_id, server_pack_file_id: 1, server_pack: server_pack.into() };
        // Behind: the record's server pack names it.
        assert_eq!(server_version(None, Some(&m(850, "ServerFiles-8.5.zip")), Some(&inst)).as_deref(), Some("8.5"));
        // Its own hopper.json, on the same file as the record.
        assert_eq!(server_version(Some(&pr(850, "8.5")), Some(&m(850, "x.zip")), Some(&inst)).as_deref(), Some("8.5"));
        // Caught up: the pack's own name for the version.
        assert_eq!(server_version(None, Some(&m(870, "ServerFiles-8.7.zip")), Some(&inst)).as_deref(), Some("8.7"));
        // No record: its hopper.json, never the instance's word.
        assert_eq!(server_version(Some(&pr(850, "8.5")), None, Some(&inst)).as_deref(), Some("8.5"));
        assert_eq!(server_version(None, None, Some(&inst)), None);
        // Another pack's record or hopper.json doesn't count.
        let other = PackRef { project_id: 9, file_id: 1, version: "1.0".into(), ..Default::default() };
        assert_eq!(server_version(Some(&other), None, Some(&inst)), None);
    }

    /// A compared clean update takes the pack's copy of every file, also
    /// those only the server edited; the same plan with nothing taken keeps
    /// them. History holds the server's own copy, even where the player's
    /// copy went over the pack's, and its undo puts it back in place.
    #[test]
    fn a_compared_clean_update_replaces_the_servers_edits_and_history_has_them() {
        let dir = std::env::temp_dir().join(format!("hopper-spu-clean-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let files = [
            ("config/only-server.toml", FileAction::KeepYours),
            ("config/rewritten.toml", FileAction::KeepYours),
            ("config/both.toml", FileAction::Conflict),
            ("config/merged.toml", FileAction::Merge),
            ("config/dropped.toml", FileAction::KeepDropped),
        ];
        fs::create_dir_all(&dir).unwrap();
        let zip = dir.join("pack.zip");
        let mut w = zip::ZipWriter::new(fs::File::create(&zip).unwrap());
        for (rel, a) in &files {
            if *a != FileAction::KeepDropped {
                w.start_file(*rel, zip::write::SimpleFileOptions::default()).unwrap();
                std::io::Write::write_all(&mut w, b"pack").unwrap();
            }
        }
        w.finish().unwrap();
        let mut up = plan(&files, &[]);
        up.base_known = true;
        up.compared = true;
        up.new_zip = zip;
        up.prefixes = vec![String::new()];
        up.your_edits = vec!["config/only-server.toml".into()];
        up.merged.insert("config/merged.toml".into(), b"merged".to_vec());
        let sp = ServerPlan {
            pack: up.file.clone(),
            plan: up,
            loader: None,
            base: None,
            base_assumed: false,
            mods_note: None,
            kept: Default::default(),
            kept_versions: Vec::new(),
            from_file_id: 0,
            plan_id: None,
        };
        let run = |tag: &str, picks: &Picks| {
            let root = dir.join(tag);
            fs::create_dir_all(root.join("config")).unwrap();
            // Port 1: nothing answers there.
            fs::write(root.join("server.properties"), "server-port=1\nlevel-name=world\n").unwrap();
            for (rel, _) in &files {
                fs::write(root.join(rel), format!("server's {rel}")).unwrap();
            }
            let job = crate::jobs::Jobs::default().start("test");
            let r = apply(&crate::server::load(&root), &sp, picks, "127.0.0.1", Path::new("java"), None, &job).unwrap();
            (root, r)
        };
        let read = |root: &Path, rel: &str| fs::read_to_string(root.join(rel)).ok();

        let (root, _) = run("keep", &Picks::default());
        assert_eq!(read(&root, files[0].0).unwrap(), "server's config/only-server.toml");
        assert_eq!(read(&root, "config/merged.toml").unwrap(), "merged");
        assert!(read(&root, "config/dropped.toml").is_some());

        let take = sp.plan.clean_take();
        assert_eq!(
            sp.plan.replaced_edits(&take),
            ["config/only-server.toml", "config/both.toml", "config/merged.toml", "config/dropped.toml"],
            "a file a mod only wrote out again is nobody's edit"
        );
        let carry = vec![CarryFile { rel: "config/both.toml".into(), text: "the player's".into() }];
        let (root, r) = run("clean", &Picks { take, carry, ..Default::default() });
        for rel in ["config/only-server.toml", "config/rewritten.toml", "config/merged.toml"] {
            assert_eq!(read(&root, rel).unwrap(), "pack", "{rel}");
        }
        assert_eq!(read(&root, "config/both.toml").unwrap(), "the player's");
        assert_eq!(read(&root, "config/dropped.toml"), None);
        let kept = r.backups.unwrap();
        for (rel, _) in &files {
            assert_eq!(fs::read_to_string(kept.join(rel)).unwrap(), format!("server's {rel}"), "{rel} in History");
        }
        let mut back: Vec<String> = crate::backups::list(&root).iter().flat_map(|s| &s.files).map(|f| f.restore_to.clone()).collect();
        back.sort();
        let mut want = files.map(|(rel, _)| rel);
        want.sort();
        assert_eq!(back, want, "Undo puts each back where it was");
        let _ = fs::remove_dir_all(&dir);
    }

    /// Undo all on a server's update: the jars it added go, the old ones and
    /// the old pack files are back; and undoing that undo brings the new
    /// version back without leaving both.
    #[test]
    fn undo_all_takes_the_added_files_out_again() {
        let dir = std::env::temp_dir().join(format!("hopper-spu-undo-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let root = dir.join("server");
        fs::create_dir_all(root.join("mods")).unwrap();
        fs::create_dir_all(root.join("config")).unwrap();
        let zip = dir.join("pack.zip");
        let mut w = zip::ZipWriter::new(fs::File::create(&zip).unwrap());
        for rel in ["mods/a-2.jar", "mods/new-1.jar", "config/pack.toml", "config/new.toml"] {
            w.start_file(rel, zip::write::SimpleFileOptions::default()).unwrap();
            std::io::Write::write_all(&mut w, b"8.7").unwrap();
        }
        w.finish().unwrap();
        for rel in ["mods/a-1.jar", "mods/gone-1.jar", "mods/proxy-1.jar", "config/pack.toml"] {
            fs::write(root.join(rel), "8.5").unwrap();
        }
        // Left by a first try that failed.
        fs::write(root.join("mods/new-1.jar"), "8.7").unwrap();
        fs::write(root.join("server.properties"), "server-port=1\nlevel-name=world\n").unwrap();
        let ch = |from: &str, to: &str, action| ModChange { from: from.into(), to: to.into(), action, ..Default::default() };
        let mods = [ch("a-1.jar", "a-2.jar", ModAction::Update), ch("", "new-1.jar", ModAction::Add), ch("gone-1.jar", "", ModAction::Remove)];
        let mut up = plan(&[("config/pack.toml", FileAction::Update), ("config/new.toml", FileAction::Add)], &[]);
        up.mods = mods.to_vec();
        (up.base_known, up.compared, up.new_zip, up.prefixes) = (true, true, zip, vec![String::new()]);
        let sp = ServerPlan {
            pack: cf::File { id: 87, ..up.file.clone() },
            plan: up,
            loader: None,
            base: None,
            base_assumed: false,
            mods_note: None,
            kept: Default::default(),
            kept_versions: Vec::new(),
            from_file_id: 0,
            plan_id: None,
        };
        let old = Marker { project_id: 7, pack_file_id: 85, ..Default::default() };
        record(&root, &old).unwrap();
        let carry = vec![CarryFile { rel: "config/mine.toml".into(), text: "mine".into() }];
        let job = crate::jobs::Jobs::default().start("test");
        apply(&crate::server::load(&root), &sp, &Picks { carry, ..Default::default() }, "127.0.0.1", Path::new("java"), None, &job).unwrap();

        let files = || {
            let mut v: Vec<String> = ["mods", "config"]
                .iter()
                .flat_map(|d| fs::read_dir(root.join(d)).unwrap().flatten())
                .map(|e| format!("{} {}", e.file_name().to_string_lossy(), fs::read_to_string(e.path()).unwrap()))
                .collect();
            v.sort();
            v
        };
        let new = files();
        use crate::backups::Change;
        let counts = || crate::backups::history(&root)[0].pack_counts();
        assert_eq!(counts(), [(Change::Updated, 1), (Change::Removed, 1), (Change::Added, 1)]);
        assert_eq!(new, ["a-2.jar 8.7", "mine.toml mine", "new-1.jar 8.7", "new.toml 8.7", "pack.toml 8.7", "proxy-1.jar 8.5"]);
        // As History's Undo all does it, here and on a Hopper Server.
        let undo_all = || {
            let sets = crate::backups::list(&root);
            let mark = sets.iter().find_map(|s| s.pack.clone()).unwrap();
            let dirs: Vec<PathBuf> = sets.iter().map(|s| s.dir.clone()).collect();
            let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
            let mut inst = crate::instances::Instance { root: root.clone(), ..Default::default() };
            for f in sets.iter().flat_map(|s| &s.files) {
                crate::undo::undo(&mut inst, f).unwrap();
            }
            assert!(matches!(crate::undo::restore_pack(&mut inst, &mark, since).unwrap(), crate::undo::PackRestore::Restored { .. }));
            (mark, dirs)
        };
        undo_all();
        assert_eq!(files(), ["a-1.jar 8.5", "gone-1.jar 8.5", "pack.toml 8.5", "proxy-1.jar 8.5"]);
        assert_eq!(recorded(&root), Some(old));
        assert_eq!(counts(), [(Change::RolledBack, 1), (Change::Removed, 1), (Change::Added, 1)]);
        undo_all();
        assert_eq!(files(), new);
        assert_eq!(recorded(&root).unwrap().pack_file_id, 87);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_instance_dialog_names_its_paired_server() {
        assert_eq!(paired_line("DrunkGamblers"), "DrunkGamblers gets this update too when you sync it.");
    }
}
