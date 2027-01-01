//! Comparing a pack with the rig server that runs it, independent of any UI:
//! which instance a server runs, the comparison and its filters, and the
//! file operations a sync performs.

use crate::instances::Instance;
use crate::model::{DiffAction, DiffEntry, DiffStatus, ModInfo, SyncOp, SyncResult};
use crate::serverpack::Annotation;
use crate::server::ServerInfo;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

// ---- pairing -----------------------------------------------------------

fn words(s: &str) -> HashSet<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && !matches!(*w, "the" | "of" | "and" | "a"))
        .map(str::to_lowercase)
        .collect()
}

/// Best name match with at least one shared word, if it is unambiguous.
pub fn guess_pairing<'a>(server: &str, instances: &'a [Instance]) -> Option<&'a Instance> {
    let sw = words(server);
    let mut scored: Vec<(usize, &Instance)> = instances
        .iter()
        .map(|i| (words(&i.name).intersection(&sw).count(), i))
        .filter(|(n, _)| *n > 0)
        .collect();
    scored.sort_by_key(|s| std::cmp::Reverse(s.0));
    match scored.as_slice() {
        [(a, i), (b, _), ..] if a > b => Some(i),
        [(_, i)] => Some(i),
        _ => None,
    }
}

/// The pack a server runs: the saved pairing (server root → instance
/// root). A name that looks alike never counts: see [`suggested`].
pub fn paired<'a>(
    pairings: &HashMap<String, String>,
    server: &ServerInfo,
    instances: &'a [Instance],
) -> Option<&'a Instance> {
    // An empty value is an unpaired server: no pack.
    let inst = pairings.get(server.root.to_string_lossy().as_ref()).filter(|i| !i.is_empty())?;
    instances.iter().find(|i| i.root.to_string_lossy() == *inst)
}

/// A pack this server's name looks like, to offer to the player: nothing may
/// act on it until they accept. `None` once they paired or unpaired it.
pub fn suggested<'a>(
    pairings: &HashMap<String, String>,
    server: &ServerInfo,
    instances: &'a [Instance],
) -> Option<&'a Instance> {
    if pairings.contains_key(server.root.to_string_lossy().as_ref()) {
        return None;
    }
    guess_pairing(&server.name, instances)
}

/// Every server paired with the instance at `inst_root`, in the order of
/// `servers`: one pack can run on several servers, each compared and synced
/// on its own.
pub fn servers_of<'a>(
    pairings: &HashMap<String, String>,
    servers: &'a [ServerInfo],
    instances: &[Instance],
    inst_root: &Path,
) -> Vec<&'a ServerInfo> {
    servers
        .iter()
        .filter(|s| paired(pairings, s, instances).is_some_and(|i| i.root == inst_root))
        .collect()
}

/// The one of an instance's servers its page shows: the one picked last
/// (`picked`, a server root) while it is still paired, else the first.
pub fn shown_server<'a>(list: &[&'a ServerInfo], picked: Option<&str>) -> Option<&'a ServerInfo> {
    picked
        .and_then(|p| list.iter().find(|s| s.root.to_string_lossy() == p))
        .or(list.first())
        .copied()
}

/// Takes a server off its pack. It is kept with an empty pack rather than
/// removed, so a server whose name shares words with the pack isn't
/// suggested for it again.
pub fn unpair(pairings: &mut HashMap<String, String>, shown: &mut HashMap<String, String>, server_root: &Path) {
    let key = server_root.to_string_lossy().into_owned();
    pairings.insert(key.clone(), String::new());
    shown.retain(|_, s| *s != key);
}

/// A deleted server: its pairing and its "shown" picks go with it.
pub fn forget_server(pairings: &mut HashMap<String, String>, shown: &mut HashMap<String, String>, server_root: &Path) {
    let key = server_root.to_string_lossy();
    pairings.remove(key.as_ref());
    shown.retain(|_, s| *s != key);
}

/// A removed instance: its pairings and its pick go with it.
pub fn forget_instance(pairings: &mut HashMap<String, String>, shown: &mut HashMap<String, String>, inst_root: &Path) {
    let key = inst_root.to_string_lossy();
    pairings.retain(|_, v| *v != key);
    shown.remove(key.as_ref());
}

/// Pairs a server with a pack and shows it on the pack's page (it was just
/// picked there).
pub fn pair(pairings: &mut HashMap<String, String>, shown: &mut HashMap<String, String>, server_root: &Path, inst_root: &Path) {
    let (s, i) = (server_root.to_string_lossy().into_owned(), inst_root.to_string_lossy().into_owned());
    pairings.insert(s.clone(), i.clone());
    shown.insert(i, s);
}

// ---- comparison --------------------------------------------------------

/// Scans both mods folders and compares them, marking what shouldn't sync.
pub fn compare(
    inst: &Instance,
    server: &ServerInfo,
    sync_anyway: &HashSet<u64>,
) -> Result<(Vec<DiffEntry>, Annotation), String> {
    compare_full(inst, server, sync_anyway).map_err(|e| format!("{e:#}"))
}

/// [`compare`], keeping the error itself: a Hopper Server asking to slow
/// down (429) stays readable with `hopperd::Refused::slow_down`, so the
/// Sync tab can wait and ask again instead of calling it unreachable.
pub fn compare_full(
    inst: &Instance,
    server: &ServerInfo,
    sync_anyway: &HashSet<u64>,
) -> anyhow::Result<(Vec<DiffEntry>, Annotation)> {
    use anyhow::Context as _;
    // The pack's side (jar reads, Modrinth lookups) and the server's (its
    // folder or a Hopper Server's answer) don't depend on each other: they
    // run at the same time. The client's error still wins when both fail.
    let (client, theirs) = std::thread::scope(|s| {
        let theirs = s.spawn(|| server_mods_with_off(server));
        let client = crate::synctiming::time("pack scan", "", 0, || client_mods(inst, sync_anyway));
        (client, theirs.join().unwrap_or_else(|_| Err(anyhow::anyhow!("the server scan stopped"))))
    });
    let (client, note) = client.context("client")?;
    let theirs = theirs.context("server")?;
    let diff = crate::synctiming::time("diff", "", 0, || diff_mods(&client, &theirs));
    Ok((diff, note))
}

/// The jars in `dir`, on and off: an off one (`foo.jar.disabled`) is listed
/// as `foo.jar` with `off` set, unless the same jar is there on too.
pub fn same_mod_jars<'a>(have: &'a [ModInfo], file_name: &'a str, mod_id: &'a str) -> impl Iterator<Item = &'a ModInfo> {
    have.iter().filter(move |m| m.file_name.eq_ignore_ascii_case(file_name) || (!mod_id.is_empty() && m.mod_id == mod_id))
}

pub fn mods_with_off(dir: &Path) -> anyhow::Result<Vec<ModInfo>> {
    let mut mods = crate::scan::scan_folder(dir)?;
    let mut on: HashSet<String> = mods.iter().map(|m| m.file_name.to_ascii_lowercase()).collect();
    let mut off: Vec<(std::path::PathBuf, String)> = Vec::new();
    for e in std::fs::read_dir(dir)?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(jar) = name.strip_suffix(".disabled").filter(|j| j.to_ascii_lowercase().ends_with(".jar")) else { continue };
        // Both copies there: the one that's on wins.
        if on.contains(&jar.to_ascii_lowercase()) || !e.path().is_file() {
            continue;
        }
        on.insert(jar.to_ascii_lowercase());
        off.push((e.path(), jar.to_string()));
    }
    // Turned-off jars aren't in the scan cache; opening them one by one was
    // slow with a few hundred. Same order as the folder listing.
    let scanned = crate::synctiming::time("turned-off jar scan", "jars", off.len() as u64, || {
        crate::configindex::par_map(&off, |(path, _)| crate::scan::scan_file(path))
    });
    if scanned.len() == off.len() {
        for ((_, jar), mut m) in off.iter().zip(scanned) {
            m.file_name = jar.clone();
            if m.mod_name.is_empty() || m.mod_name.to_ascii_lowercase().contains(".disabled") {
                m.mod_name = crate::scan::strip_version_suffix(jar);
            }
            m.off = true;
            mods.push(m);
        }
    }
    Ok(mods)
}

/// Why a mod turned off in the pack stays off the server.
pub const TURNED_OFF: &str = "Turned off in this pack";

/// The pack's mods, the ones turned off included (`off`, held back from the
/// server), marked with what shouldn't sync.
pub fn client_mods(inst: &Instance, sync_anyway: &HashSet<u64>) -> anyhow::Result<(Vec<ModInfo>, Annotation)> {
    let mut client = mods_with_off(&inst.mods_dir())?;
    let note = crate::synctiming::time("side tagging (includes the sha1 and Modrinth stages)", "mods", client.len() as u64, || {
        crate::serverpack::annotate(&mut client, inst, sync_anyway)
    });
    fill_jar_icons(&mut client, &inst.mods_dir());
    // What Modrinth and the jars say about mods CurseForge doesn't tag
    // (cached, so mostly free after the annotation above).
    crate::modsides::look_up(inst);
    let mut tagged = settle_sides(&mut client, inst, sync_anyway);
    tagged.extend(note.tagged.iter().cloned());
    // The jar says client too: then it isn't only the site's word.
    tagged.retain(|f| crate::modsides::jar_side(&inst.mods_dir().join(f)) != "client");
    for m in client.iter_mut().filter(|m| m.off) {
        m.wont_sync = Some(TURNED_OFF.into());
    }
    keep_needed(&mut client, &inst.mods_dir(), &tagged);
    Ok((client, note))
}

/// The side a list tags a mod with ([`crate::modsides::side_of`]) is the one
/// the sync goes by: a mod shown as "Client only" is kept off the server,
/// not listed to be added. A "Sync anyway" override stands. Returns the files
/// whose "client" is only a site's tag, which [`keep_needed`] may overrule.
fn settle_sides(mods: &mut [ModInfo], inst: &Instance, sync_anyway: &HashSet<u64>) -> HashSet<String> {
    use crate::modsides::From;
    let mut tagged = HashSet::new();
    for m in mods.iter_mut().filter(|m| m.side.is_empty()) {
        let Some(a) = inst.addon_by_file(&m.file_name).filter(|a| !sync_anyway.contains(&a.project_id)) else { continue };
        let Some(s) = crate::modsides::side_of(a) else { continue };
        if s.is("client") && m.wont_sync.is_none() {
            m.wont_sync = Some(match s.from {
                From::CurseForge => "Tagged client-only on CurseForge",
                From::Modrinth => "Client-only on Modrinth",
                From::Jar => crate::serverpack::FROM_JAR,
            }.into());
        }
        if s.is("client") && s.from != From::Jar {
            tagged.insert(m.file_name.clone());
        }
        m.side = s.side;
    }
    tagged
}

/// A mod another synced mod needs goes to the server too, whatever held it
/// back: without it the server doesn't start. A server pack lists a renamed
/// library under its old file name, so it looked left out by the pack's
/// author. A CurseForge or Modrinth "client" tag (`tagged`) gives way too:
/// authors get it wrong. Jars that say client and turned-off mods stay.
fn keep_needed(mods: &mut [ModInfo], mods_dir: &Path, tagged: &HashSet<String>) {
    let files = |held: bool| -> Vec<String> {
        mods.iter()
            .filter(|m| !m.off && (m.side != "client" || tagged.contains(&m.file_name)) && (m.wont_sync.is_some() || m.side == "client") == held)
            .map(|m| m.file_name.clone())
            .collect()
    };
    let needed = crate::deps::needed_from(mods_dir, &files(false), &files(true));
    for m in mods.iter_mut().filter(|m| needed.contains(&m.file_name)) {
        m.wont_sync = None;
        if tagged.contains(&m.file_name) {
            m.side = "both".into();
        }
    }
}

/// Compares the pack's mods ([`client_mods`]) with the server's. The
/// server follows the pack's on / off state too. A mod turned off in the
/// pack that the server still runs isn't "only on the server": its row
/// asks to turn the server's copy off too. A mod the server has turned off
/// while the pack has it on is out of step the same way: the same file
/// gets a row that turns it on there ([`is_on_here`]); a different file of
/// it replaces the server's off copy (an Update row whose server side is
/// the off copy), put there on or off as it is in the pack, so no older
/// copy is left beside a new one. Mods that stay off the server anyway
/// (client-only, left out) are left alone.
pub fn diff_mods(client: &[ModInfo], server: &[ModInfo]) -> Vec<DiffEntry> {
    let (server_off, server_on): (Vec<&ModInfo>, Vec<&ModInfo>) = server.iter().partition(|m| m.off);
    let server: Vec<ModInfo> = server_on.into_iter().cloned().collect();
    let mut diff = diff_on(client, &server);
    for d in &mut diff {
        let Some(c) = d.client.as_ref().filter(|_| d.status == DiffStatus::OnlyClient) else { continue };
        let stem = crate::serverpack::jar_stem(&c.file_name);
        // The same mod by its id, else by its file name minus the version.
        let same_mod = |o: &&&ModInfo| {
            (!c.mod_id.is_empty() && o.mod_id.eq_ignore_ascii_case(&c.mod_id)) || crate::serverpack::jar_stem(&o.file_name) == stem
        };
        let Some(o) = server_off
            .iter()
            .filter(same_mod)
            .max_by_key(|o| o.file_name.eq_ignore_ascii_case(&c.file_name))
            .copied()
        else {
            continue;
        };
        let same_name = o.file_name.eq_ignore_ascii_case(&c.file_name);
        let wanted = !c.off && d.skip_reason.is_none() && c.wont_sync.is_none();
        // Another upload under the name, and the server should have the mod
        // on: it replaces the off copy, as a new name would.
        if same_name && !(wanted && crate::diff::other_size(c, o)) {
            // The very file is already there, off. Off in the pack too, or
            // kept off the server anyway (client-only): nothing to do. On in
            // the pack: turn it on there.
            if wanted {
                d.server = Some(o.clone());
                d.action = DiffAction::EnableOnServer;
            }
            continue;
        }
        let (cv, sv) = if !c.version.is_empty() && !o.version.is_empty() && c.version != o.version {
            (c.version.clone(), o.version.clone())
        } else {
            (crate::scan::version_from_file_name(&c.file_name), crate::scan::version_from_file_name(&o.file_name))
        };
        d.status = if !same_name && !cv.is_empty() && !sv.is_empty() && crate::scan::compare_versions(&cv, &sv).is_lt() {
            DiffStatus::ServerNewer
        } else {
            DiffStatus::ClientNewer
        };
        d.server = Some(o.clone());
        d.action = DiffAction::CopyToServer;
        d.skip_reason = None;
    }
    diff
}

fn diff_on(client: &[ModInfo], server: &[ModInfo]) -> Vec<DiffEntry> {
    // A turned-off jar whose mod another jar that's on provides (the pack's
    // copy swapped for a player's own build) isn't turned off: the mod still
    // runs, so the server is compared with the jar that's on. Matched by the
    // jar's mod id, since a fork has another project and file name.
    let on_ids: HashSet<String> = client.iter().filter(|m| !m.off && !m.mod_id.is_empty()).map(|m| m.mod_id.to_lowercase()).collect();
    let client: Vec<ModInfo> = client.iter().filter(|m| !(m.off && on_ids.contains(&m.mod_id.to_lowercase()))).cloned().collect();
    let mut diff = crate::diff::compute_diff(&client, server);
    for d in &mut diff {
        if d.client.as_ref().is_some_and(|c| c.off) && d.server.is_some() {
            d.mod_name = d.client.as_ref().map_or(d.mod_name.clone(), |c| c.mod_name.clone());
            d.client = None;
            d.status = DiffStatus::OnlyServer;
            d.action = DiffAction::DisableOnServer;
            d.skip_reason = Some(TURNED_OFF.into());
        }
    }
    diff
}

/// A server mod the pack has turned off: syncing turns it off there too.
pub fn is_off_here(d: &DiffEntry) -> bool {
    d.action == DiffAction::DisableOnServer
}

/// A pack mod that's on while the server has the same file turned off:
/// syncing turns it on there.
pub fn is_on_here(d: &DiffEntry) -> bool {
    d.action == DiffAction::EnableOnServer
}

/// An update whose server copy is turned off while the pack has the mod
/// on: the new file goes there on.
pub fn turns_on(d: &DiffEntry) -> bool {
    matches!(d.status, DiffStatus::ClientNewer | DiffStatus::ServerNewer)
        && d.client.as_ref().is_some_and(|c| !c.off)
        && d.server.as_ref().is_some_and(|s| s.off)
}

/// A mod only the server has, on purpose: tagged server-only, or a proxy mod.
/// The pack never has it, so it is neither "missing" nor in the way of
/// joining, and syncing leaves it be.
pub fn is_server_side(d: &DiffEntry) -> bool {
    d.status == DiffStatus::OnlyServer && !is_off_here(d) && d.server.as_ref().is_some_and(|m| m.side == "server" || crate::diff::known_server_only(m))
}

/// A proxy-forwarding mod on the server alone
/// ([`crate::diff::known_server_only`]): taking it off locks everyone out, so
/// its row offers nothing.
pub fn is_proxy_mod(d: &DiffEntry) -> bool {
    is_server_side(d) && d.server.as_ref().is_some_and(crate::diff::known_server_only)
}

/// The row's state in a few words: [`status_label`], or what differs in
/// whether the mod is on.
pub fn row_label(d: &DiffEntry) -> &'static str {
    if is_on_here(d) {
        "Off on server"
    } else if is_off_here(d) {
        "Off in pack"
    } else if is_server_side(d) {
        "Server only"
    } else {
        status_label(d.status)
    }
}

/// The mod's name for a sentence: the pack's name for it, else the file.
fn mod_title(d: &DiffEntry) -> String {
    let m = d.client.as_ref().or(d.server.as_ref());
    m.map(|m| if m.mod_name.is_empty() { m.file_name.clone() } else { m.mod_name.clone() })
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| d.mod_name.clone())
}

/// What syncing does to the server for this row, as a sentence for a
/// player ("Turn on Mekanism Magic on the server"). `None` for rows that
/// change nothing there.
pub fn row_change(d: &DiffEntry) -> Option<String> {
    let name = mod_title(d);
    Some(match Group::of(d) {
        Group::TurnOn => format!("Turn on {name} on the server"),
        Group::TurnOff => format!("Turn off {name} on the server"),
        Group::Update if turns_on(d) => format!("Update {name} on the server and turn it on"),
        Group::Update => format!("Update {name} on the server"),
        Group::Add => format!("Add {name} to the server"),
        Group::ServerOnly => format!("Remove {name} from the server"),
        Group::ServerSide | Group::KeptOff | Group::InSync => return None,
    })
}

/// [`server_mods`] with the jars turned off there (`off` set), so Sync
/// knows what the server has turned off. An older Hopper Server sends only
/// the ones that are on.
pub fn server_mods_with_off(server: &ServerInfo) -> anyhow::Result<Vec<crate::model::ModInfo>> {
    match &server.remote {
        // One request to the Hopper Server, which reads its jars itself: the
        // time is the wait for it, the entries are what came back.
        Some(r) => {
            let t = std::time::Instant::now();
            let got = crate::hopperd::Client::for_remote(r).and_then(|c| c.mods_with_off(&r.id));
            crate::synctiming::add("server fetch (1 request to Hopper Server)", "entries", t.elapsed(), got.as_ref().map_or(0, |m| m.len() as u64), got.is_err());
            got.inspect(|mods| mods.iter().for_each(ModInfo::teach_ids))
        }
        None => crate::synctiming::time("server scan", "", 0, || {
            crate::remotefs::refresh_path(&server.root)?;
            let mut mods = mods_with_off(&server.mods_dir())?;
            fill_from_records(&mut mods, &server.root);
            Ok(mods)
        }),
    }
}

/// A jar no record gives an icon shows its own logo, as on the Mods tab.
fn fill_jar_icons(mods: &mut [ModInfo], dir: &Path) {
    let mut read = false;
    for m in mods.iter_mut().filter(|m| m.icon.is_empty()) {
        let on = dir.join(&m.file_name);
        let path = if on.is_file() { on } else { dir.join(format!("{}.disabled", m.file_name)) };
        m.icon = crate::sources::looks::loose(&path).icon;
        read = true;
    }
    if read {
        crate::sources::looks::save();
    }
}

/// Gives a server's jars the name, icon, source and side from the server's
/// own records, so a mod the pack no longer has still shows as that mod.
pub fn fill_from_records(mods: &mut [ModInfo], root: &Path) {
    fill_records(mods, root);
    fill_jar_icons(mods, &root.join("mods"));
}

fn fill_records(mods: &mut [ModInfo], root: &Path) {
    // Only a folder Hopper keeps records in: loading any other would import it.
    if !root.join(crate::instances::HOPPER_FILE).is_file() {
        return;
    }
    let Some(inst) = crate::instances::load(root) else { return };
    let records: HashMap<String, &crate::instances::Addon> = inst
        .addons
        .iter()
        // A bare entry says nothing; a pack's own jar still shows as its mod.
        .filter(|a| a.folder() == "mods" && crate::packjar::is_named(a))
        .map(|a| (a.file_name.trim_end_matches(".disabled").to_lowercase(), a))
        .collect();
    for m in mods {
        let Some(a) = records.get(&m.file_name.to_lowercase()) else { continue };
        m.take_record(a);
        if m.side.is_empty() {
            m.side = crate::modsides::env_of(a);
        }
    }
}

/// The server's mods; a Hopper Server reads its own jars and sends the
/// list.
pub fn server_mods(server: &ServerInfo) -> anyhow::Result<Vec<crate::model::ModInfo>> {
    match &server.remote {
        Some(r) => crate::hopperd::Client::for_remote(r)?.mods(&r.id),
        None => {
            // Over SFTP / FTP: fetch what changed into Hopper's copy first.
            crate::remotefs::refresh_path(&server.root)?;
            crate::scan::scan_folder(&server.mods_dir())
        }
    }
}

/// What one row's chip does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RowAct {
    Push,
    Pull,
    Remove,
}

pub fn row_action(s: DiffStatus) -> Option<RowAct> {
    match s {
        DiffStatus::OnlyClient | DiffStatus::ClientNewer | DiffStatus::ServerNewer => {
            Some(RowAct::Push)
        }
        DiffStatus::OnlyServer => Some(RowAct::Pull),
        DiffStatus::ServerStale => Some(RowAct::Remove),
        DiffStatus::Same => None,
    }
}

/// A row's identity across rescans.
pub fn row_key(d: &DiffEntry) -> String {
    d.client
        .as_ref()
        .or(d.server.as_ref())
        .map(|m| m.file_name.to_lowercase())
        .unwrap_or_else(|| d.mod_name.clone())
}

/// Picks outlive a new comparison only while their row still has something to
/// do: once any sync has dealt with a mod, it isn't picked any more.
pub fn keep_picks(selected: &mut HashSet<String>, rows: &[DiffEntry]) {
    if selected.is_empty() {
        return;
    }
    let open: HashSet<String> = rows.iter().filter(|d| Group::of(d).pickable()).map(row_key).collect();
    selected.retain(|k| open.contains(k));
}

pub fn status_label(s: DiffStatus) -> &'static str {
    match s {
        DiffStatus::OnlyClient => "Not on server",
        DiffStatus::OnlyServer => "Not in pack",
        DiffStatus::ServerStale => "Old on server",
        DiffStatus::ClientNewer => "Update",
        DiffStatus::ServerNewer => "Downgrade",
        DiffStatus::Same => "In sync",
    }
}

/// Both sides have the mod under one version number (an update row then means
/// the files differ): the numbers alone would read as no change.
pub fn same_version(d: &DiffEntry) -> bool {
    matches!((&d.client, &d.server), (Some(c), Some(s)) if !c.version.is_empty() && c.version == s.version)
}

/// What a row's state means and what its chip does.
pub fn explain(d: &DiffEntry) -> String {
    let v = |m: &Option<ModInfo>| m.as_ref().map_or("?".to_string(), |m| m.version.clone());
    match d.status {
        DiffStatus::OnlyClient if is_on_here(d) => "On in this pack but turned off on the server. Turn it on there too, so both match.".into(),
        DiffStatus::OnlyClient => "In the pack but not on the server. Click to copy it to the server.".into(),
        _ if turns_on(d) => format!(
            "Client is v{} and on, the server has v{} turned off. Pushing puts the client's file there turned on and removes the old one.",
            v(&d.client),
            v(&d.server)
        ),
        DiffStatus::OnlyServer if is_off_here(d) => "Turned off in this pack but still on on the server. Turn it off there too, so both match.".into(),
        DiffStatus::OnlyServer if is_proxy_mod(d) => "Only the server needs this: it lets players join through a proxy.".into(),
        DiffStatus::OnlyServer if is_server_side(d) => "Only the server needs this, so syncing leaves it there.".into(),
        DiffStatus::OnlyServer => "On the server but not in the pack. Click to copy it down to the pack, or select it and Remove.".into(),
        DiffStatus::ServerStale => "An older copy left on the server; the client has this mod under a newer file. Click the chip to remove the leftover.".into(),
        DiffStatus::ClientNewer | DiffStatus::ServerNewer if same_version(d) => format!(
            "The pack and the server have different files with the same version ({}). Pushing puts the pack's file on the server.",
            v(&d.client)
        ),
        DiffStatus::ServerNewer => format!(
            "The server has v{}, the pack has v{}. Update the pack to match, or downgrade the server. Sync leaves it alone.",
            v(&d.server),
            v(&d.client)
        ),
        DiffStatus::ClientNewer => format!(
            "Client is v{}, server is v{}. Pushing copies the client's file over and removes the server's old one.",
            v(&d.client),
            v(&d.server)
        ),
        DiffStatus::Same => "Client and server already match.".into(),
    }
}

/// A pack mod that stays off the server (client-only, or flagged).
pub fn is_wont(d: &DiffEntry) -> bool {
    d.client.as_ref().is_some_and(|c| c.wont_sync.is_some())
        || (d.status == DiffStatus::OnlyClient && d.skip_reason.is_some())
}

/// Where a row goes in the changeset: what would happen on the server.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Group {
    /// In the pack, missing on the server.
    Add,
    /// The server has another build.
    Update,
    /// On in the pack, turned off on the server.
    TurnOn,
    /// Turned off in the pack, still on on the server.
    TurnOff,
    /// Only the server has it (or an old copy left behind).
    ServerOnly,
    /// Only the server has it, and should: a proxy mod. Nothing to do.
    ServerSide,
    /// Missing on the server on purpose: client-only or left out.
    KeptOff,
    /// Same on both.
    InSync,
}

impl Group {
    pub const ALL: [Group; 8] = [
        Group::Add,
        Group::Update,
        Group::TurnOn,
        Group::TurnOff,
        Group::ServerOnly,
        Group::ServerSide,
        Group::KeptOff,
        Group::InSync,
    ];

    pub fn of(d: &DiffEntry) -> Group {
        match d.status {
            DiffStatus::OnlyClient if is_on_here(d) => Group::TurnOn,
            DiffStatus::OnlyClient if is_wont(d) => Group::KeptOff,
            DiffStatus::OnlyClient => Group::Add,
            DiffStatus::ClientNewer | DiffStatus::ServerNewer => Group::Update,
            DiffStatus::OnlyServer if is_off_here(d) => Group::TurnOff,
            DiffStatus::OnlyServer if is_server_side(d) => Group::ServerSide,
            DiffStatus::OnlyServer | DiffStatus::ServerStale => Group::ServerOnly,
            DiffStatus::Same => Group::InSync,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Group::Add => "Will be added",
            Group::Update => "Updates",
            Group::TurnOn => "Turned off on the server",
            Group::TurnOff => "Turned off in the pack",
            Group::ServerOnly => "Only on the server",
            Group::ServerSide => "Server only",
            Group::KeptOff => "Kept off the server",
            Group::InSync => "In sync",
        }
    }

    /// The summary card's wording, after its count.
    pub fn short(self) -> &'static str {
        match self {
            Group::Add => "to add",
            Group::Update => "updates",
            Group::TurnOn => "to turn on",
            Group::TurnOff => "to turn off",
            Group::ServerOnly => "only on server",
            Group::ServerSide => "server only",
            Group::KeptOff => "kept off",
            Group::InSync => "in sync",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Group::Add => "In the pack, not on the server",
            Group::Update => "The server has another version",
            Group::TurnOn => "On in the pack",
            Group::TurnOff => "Still on on the server",
            Group::ServerOnly => "Not in the pack",
            Group::ServerSide => "Only the server needs these, so they stay",
            Group::KeptOff => "Client-only, turned off in the pack, or left out by its author",
            Group::InSync => "Same file on both",
        }
    }

    /// Whether its rows can be picked for Apply.
    pub fn pickable(self) -> bool {
        matches!(self, Group::Add | Group::Update | Group::TurnOn | Group::TurnOff | Group::ServerOnly)
    }
}

/// The server runs a newer version than the pack's. No sync of several mods
/// sends the older one: only the row's own Downgrade does. A turned-off copy
/// isn't what runs there, so turning the mod on is no downgrade.
pub fn newer_there(d: &DiffEntry) -> bool {
    d.status == DiffStatus::ServerNewer && !d.server.as_ref().is_some_and(|s| s.off)
}

/// What Apply does with picked rows: copy adds and updates up, delete
/// server-only files (kept in .hopper-backups).
pub fn apply_ops(rows: &[DiffEntry], inst: &Instance, server: &ServerInfo) -> Ops {
    let sent: Vec<DiffEntry> = rows.iter().filter(|d| !newer_there(d)).cloned().collect();
    let mut up = push(&sent, inst, server);
    up.extend(remove(rows, server));
    Ops {
        up,
        down: Vec::new(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum StatusFilter {
    #[default]
    All,
    Client,
    Updates,
    Server,
    InSync,
}

impl StatusFilter {
    pub const ALL: [StatusFilter; 5] = [
        StatusFilter::All,
        StatusFilter::Client,
        StatusFilter::Updates,
        StatusFilter::Server,
        StatusFilter::InSync,
    ];

    pub fn label(self) -> &'static str {
        match self {
            StatusFilter::All => "All",
            StatusFilter::Client => "Not on server",
            StatusFilter::Updates => "Updates",
            StatusFilter::Server => "Not in pack",
            StatusFilter::InSync => "In sync",
        }
    }

    pub fn matches(self, s: DiffStatus) -> bool {
        match self {
            StatusFilter::All => true,
            StatusFilter::Client => s == DiffStatus::OnlyClient,
            StatusFilter::Updates => matches!(s, DiffStatus::ClientNewer | DiffStatus::ServerNewer),
            StatusFilter::Server => matches!(s, DiffStatus::OnlyServer | DiffStatus::ServerStale),
            StatusFilter::InSync => s == DiffStatus::Same,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum EnvFilter {
    #[default]
    Any,
    Client,
    Server,
    Both,
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum SourceFilter {
    #[default]
    Any,
    Pack,
    Added,
}

/// What the comparison shows.
#[derive(Clone, Default, Debug)]
pub struct Filters {
    pub text: String,
    pub status: StatusFilter,
    pub env: EnvFilter,
    pub source: SourceFilter,
    pub wont_only: bool,
    pub hide_wont: bool,
}

impl Filters {
    pub fn passes(&self, d: &DiffEntry, blacklist: &HashSet<String>) -> bool {
        let m = d.client.as_ref().or(d.server.as_ref());
        if is_hidden(d, blacklist) {
            return false;
        }
        let env = m.map_or("", |m| m.side.as_str());
        let ok_env = match self.env {
            EnvFilter::Any => true,
            EnvFilter::Client => env == "client" || d.skip_reason.is_some(),
            EnvFilter::Server => env == "server",
            EnvFilter::Both => env == "both" || env.is_empty(),
        };
        let from_pack = d.client.as_ref().is_some_and(|c| c.from_pack);
        let ok_source = match self.source {
            SourceFilter::Any => true,
            SourceFilter::Pack => from_pack,
            SourceFilter::Added => d.client.is_some() && !from_pack,
        };
        let wont = is_wont(d);
        let ok_wont = if self.wont_only {
            wont
        } else {
            !(self.hide_wont && wont)
        };
        let ok_text = match m {
            Some(m) => crate::fuzzy::words_match(&self.text, &[&d.mod_name, &m.file_name, &m.mod_id]),
            None => crate::fuzzy::words_match(&self.text, &[&d.mod_name]),
        };
        self.status.matches(d.status) && ok_env && ok_source && ok_wont && ok_text
    }
}

/// The mod is on the "Never sync" list (by mod id or file name).
pub fn mod_hidden(m: &crate::model::ModInfo, blacklist: &HashSet<String>) -> bool {
    blacklist.contains(&m.mod_id.to_lowercase()) || blacklist.contains(&m.file_name.to_lowercase())
}

/// A row whose mod is on the "Never sync" list, on either side: syncing
/// leaves both copies alone.
pub fn is_hidden(d: &DiffEntry, blacklist: &HashSet<String>) -> bool {
    [d.client.as_ref(), d.server.as_ref()].into_iter().flatten().any(|m| mod_hidden(m, blacklist))
}

/// The key a blacklist entry uses for a row's mod.
pub fn blacklist_key(d: &DiffEntry) -> Option<String> {
    let m = d.client.as_ref().or(d.server.as_ref())?;
    Some(if m.mod_id.is_empty() {
        m.file_name.to_lowercase()
    } else {
        m.mod_id.to_lowercase()
    })
}

/// Every "Never sync" entry that leaves this row out (the mod's id or file
/// name, on either side). Removing all of them is what allows the mod again:
/// removing only [`blacklist_key`] would leave a file-name entry behind.
pub fn hidden_keys(d: &DiffEntry, blacklist: &HashSet<String>) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for m in [d.client.as_ref(), d.server.as_ref()].into_iter().flatten() {
        for k in [m.mod_id.to_lowercase(), m.file_name.to_lowercase()] {
            if !k.is_empty() && blacklist.contains(&k) && !keys.contains(&k) {
                keys.push(k);
            }
        }
    }
    keys
}

/// A mod the "Never sync" list leaves out of a comparison, for the footer
/// that says so.
#[derive(Clone, Debug, PartialEq)]
pub struct HiddenMod {
    pub name: String,
    /// The pack's jar, else the server's: names the mod's icon.
    pub file_name: String,
    pub icon: String,
    pub project_id: u64,
    /// How the two sides stand, in the words the comparison would use.
    pub state: String,
    /// The list entries that hide it (all go when it is allowed again).
    pub keys: Vec<String>,
}

/// The rows of a comparison that "Never sync" leaves out, by name. They are
/// not counted anywhere (differences, "in sync", Sync), so the Compare page
/// lists them apart.
pub fn hidden_mods(diff: &[DiffEntry], blacklist: &HashSet<String>) -> Vec<HiddenMod> {
    let mut out: Vec<HiddenMod> = diff
        .iter()
        .filter(|d| is_hidden(d, blacklist))
        .filter_map(|d| {
            let m = d.client.as_ref().or(d.server.as_ref())?;
            let ver = |m: &Option<ModInfo>| {
                m.as_ref().map(|m| if m.version.is_empty() { m.file_name.clone() } else { m.version.clone() })
            };
            let state = match (ver(&d.client), ver(&d.server)) {
                _ if d.status == DiffStatus::Same => "Same on both".to_string(),
                (Some(c), Some(s)) if c != s => format!("{}: {c} here, {s} on the server", row_label(d)),
                _ => row_label(d).to_string(),
            };
            Some(HiddenMod {
                name: if m.mod_name.is_empty() { d.mod_name.clone() } else { m.mod_name.clone() },
                file_name: m.file_name.clone(),
                icon: m.icon.clone(),
                project_id: d.client.as_ref().map(|c| c.shown_project()).filter(|p| *p != 0).unwrap_or(m.shown_project()),
                state,
                keys: hidden_keys(d, blacklist),
            })
        })
        .collect();
    out.sort_by_key(|h| h.name.to_lowercase());
    out
}

/// The Mods table's marks: each row of a comparison under the pack's jar
/// it is about (lower-cased file name, without `.disabled`). A mod turned
/// off in the pack that the server still runs has no pack side in its row
/// (the row is about the server's copy), so it is found again through the
/// turned-off jar of that mod, else through the server's file name.
pub fn mark_keys(diff: Vec<DiffEntry>, client: &[ModInfo]) -> Vec<(String, DiffEntry)> {
    let mut out = Vec::with_capacity(diff.len());
    for d in diff {
        if let Some(c) = &d.client {
            out.push((c.file_name.to_lowercase(), d));
            continue;
        }
        let mut keys: Vec<String> = client
            .iter()
            .filter(|c| c.off && (c.mod_name == d.mod_name || (!c.mod_id.is_empty() && d.server.as_ref().is_some_and(|s| s.mod_id.eq_ignore_ascii_case(&c.mod_id)))))
            .map(|c| c.file_name.to_lowercase())
            .collect();
        if let Some(s) = &d.server {
            let k = s.file_name.to_lowercase();
            if !keys.contains(&k) {
                keys.push(k);
            }
        }
        for k in keys {
            out.push((k, d.clone()));
        }
    }
    out
}

/// [`compare`] for the Mods table's Server column: [`mark_keys`] of the rows.
pub fn compare_marks(inst: &Instance, server: &ServerInfo, sync_anyway: &HashSet<u64>) -> Result<Vec<(String, DiffEntry)>, String> {
    let run = || -> anyhow::Result<Vec<(String, DiffEntry)>> {
        use anyhow::Context as _;
        let (client, theirs) = std::thread::scope(|s| {
            let theirs = s.spawn(|| server_mods_with_off(server));
            let client = client_mods(inst, sync_anyway);
            (client, theirs.join().unwrap_or_else(|_| Err(anyhow::anyhow!("the server scan stopped"))))
        });
        let (client, _) = client.context("client")?;
        let theirs = theirs.context("server")?;
        Ok(mark_keys(diff_mods(&client, &theirs), &client))
    };
    run().map_err(|e| format!("{e:#}"))
}

// ---- before joining ----------------------------------------------------

/// What would keep this pack from joining its server: a different
/// NeoForge, and mods on only one side or at other versions. Mods that
/// belong on one side only (client-only, server-only, flagged) and the
/// "Never sync" list don't count.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct JoinCheck {
    /// (the pack's, the server's) NeoForge, when they differ.
    pub loader: Option<(String, String)>,
    /// Mods in the pack the server lacks (names).
    pub only_pack: Vec<String>,
    /// Mods on the server the pack lacks (names).
    pub only_server: Vec<String>,
    /// Mods turned off in the pack the server still runs (names).
    pub off_here: Vec<String>,
    /// Mods on in the pack the server has turned off (names).
    pub off_there: Vec<String>,
    /// (name, the pack's version, the server's).
    pub versions: Vec<(String, String, String)>,
}

impl JoinCheck {
    pub fn is_empty(&self) -> bool {
        self.loader.is_none()
            && self.only_pack.is_empty()
            && self.only_server.is_empty()
            && self.off_here.is_empty()
            && self.off_there.is_empty()
            && self.versions.is_empty()
    }

    /// How many things differ (a different NeoForge counts as one), for a
    /// short "3 differ" next to a server's name.
    pub fn count(&self) -> usize {
        usize::from(self.loader.is_some())
            + self.only_pack.len()
            + self.only_server.len()
            + self.off_here.len()
            + self.off_there.len()
            + self.versions.len()
    }

    /// The one-line summary, for the banner.
    pub fn summary(&self) -> String {
        let n = |k: usize, one: &str, many: &str| if k == 1 { format!("1 {one}") } else { format!("{k} {many}") };
        let mut parts = Vec::new();
        if let Some((p, s)) = &self.loader {
            parts.push(format!("the server runs NeoForge {s}, this pack {p}"));
        }
        if !self.only_pack.is_empty() {
            parts.push(format!("{} only in the pack", n(self.only_pack.len(), "mod", "mods")));
        }
        if !self.only_server.is_empty() {
            parts.push(format!("{} only on the server", n(self.only_server.len(), "mod", "mods")));
        }
        if !self.off_here.is_empty() {
            parts.push(format!("{} turned off here but on on the server", n(self.off_here.len(), "mod", "mods")));
        }
        if !self.off_there.is_empty() {
            parts.push(format!("{} on here but turned off on the server", n(self.off_there.len(), "mod", "mods")));
        }
        if !self.versions.is_empty() {
            parts.push(format!("{} at another version", n(self.versions.len(), "mod", "mods")));
        }
        let mut s = parts.join(", ");
        if let Some(c) = s.get(..1) {
            s = c.to_uppercase() + &s[1..];
        }
        s
    }

    /// A short, stable fingerprint, so a closed banner stays closed until
    /// something else differs.
    pub fn signature(&self) -> String {
        let mut s = format!("{:?}|{}|{}|{}|{}", self.loader, self.only_pack.join(","), self.only_server.join(","), self.off_here.join(","), self.versions.iter().map(|v| format!("{}:{}:{}", v.0, v.1, v.2)).collect::<Vec<_>>().join(","));
        // Added at the end, so a closed banner from before stays closed.
        if !self.off_there.is_empty() {
            s.push_str(&format!("|on:{}", self.off_there.join(",")));
        }
        s
    }
}

/// [`JoinCheck`] from a comparison and both NeoForge builds (`None` when a
/// side doesn't run NeoForge or it isn't known).
pub fn join_check(diff: &[DiffEntry], blacklist: &HashSet<String>, pack_nf: Option<&str>, server_nf: Option<&str>) -> JoinCheck {
    let mut c = JoinCheck::default();
    if let (Some(p), Some(s)) = (pack_nf, server_nf)
        && p != s
    {
        c.loader = Some((p.to_string(), s.to_string()));
    }
    let name = |d: &DiffEntry| {
        let m = d.client.as_ref().or(d.server.as_ref());
        m.map(|m| if m.mod_name.is_empty() { m.file_name.clone() } else { m.mod_name.clone() }).filter(|n| !n.is_empty()).unwrap_or_else(|| d.mod_name.clone())
    };
    let side = |m: &Option<ModInfo>| m.as_ref().map_or("", |m| m.side.as_str()).to_string();
    for d in diff {
        if is_hidden(d, blacklist) || is_wont(d) {
            continue;
        }
        // On in the pack, off on the server: the server doesn't load it at
        // all (whatever its version), so joining asks for it.
        if is_on_here(d) || (turns_on(d) && side(&d.client) != "client") {
            c.off_there.push(name(d));
            continue;
        }
        // Any other mod turned off on the server isn't a version mismatch there.
        if d.server.as_ref().is_some_and(|s| s.off) {
            continue;
        }
        match d.status {
            DiffStatus::OnlyServer if is_off_here(d) => c.off_here.push(name(d)),
            DiffStatus::OnlyClient if side(&d.client) != "client" => c.only_pack.push(name(d)),
            DiffStatus::OnlyServer if blocks_join(d, blacklist) => c.only_server.push(name(d)),
            DiffStatus::ClientNewer | DiffStatus::ServerNewer if side(&d.client) != "client" => {
                let v = |m: &Option<ModInfo>| m.as_ref().map_or(String::new(), |m| m.version.clone());
                c.versions.push((name(d), v(&d.client), v(&d.server)));
            }
            _ => {}
        }
    }
    c.only_pack.sort();
    c.only_server.sort();
    c.off_here.sort();
    c.off_there.sort();
    c.versions.sort();
    c
}

/// A server-only mod that keeps the pack from joining (what the banner calls
/// "only on the server"): not one that belongs there ([`is_server_side`]), not on
/// "Never sync".
pub fn blocks_join(d: &DiffEntry, blacklist: &HashSet<String>) -> bool {
    d.status == DiffStatus::OnlyServer
        && !is_off_here(d)
        && !is_server_side(d)
        && !is_hidden(d, blacklist)
}

/// Everything a [`join_check`] is worked out from, short of reading the
/// mods: when any of it changes, the last answer may be wrong.
#[derive(Clone, Debug, Default)]
pub struct JoinInputs<'a> {
    pub inst: Option<&'a Instance>,
    pub server_root: Option<&'a Path>,
    /// Bumped by the app whenever it changed the server's files (a sync, an
    /// update, a pushed config) or read its server list again.
    pub server_rev: u64,
    /// The server's mods folder fingerprint, from panels that send one
    /// ([`crate::server::mods_stamp`]): changes made elsewhere, like Hopper
    /// Server's web page.
    pub mods_stamp: Option<u64>,
    /// Bumped by the app whenever the pack's mods folder changed on disk
    /// (such as loose jars that aren't in `inst.addons`).
    pub pack_rev: u64,
    /// Running and starting: a restart can change what the server loads.
    pub running: (bool, bool),
    pub blacklist: Option<&'a HashSet<String>>,
    pub sync_anyway: Option<&'a HashSet<u64>>,
}

impl JoinInputs<'_> {
    pub fn key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.server_root.hash(&mut h);
        (self.server_rev, self.mods_stamp, self.pack_rev, self.running).hash(&mut h);
        if let Some(i) = self.inst {
            i.root.hash(&mut h);
            i.loader.hash(&mut h);
            for a in &i.addons {
                (&a.file_name, a.enabled, a.file_id).hash(&mut h);
            }
        }
        let mut hidden: Vec<&String> = self.blacklist.into_iter().flatten().collect();
        hidden.sort();
        hidden.hash(&mut h);
        let mut anyway: Vec<&u64> = self.sync_anyway.into_iter().flatten().collect();
        anyway.sort();
        anyway.hash(&mut h);
        h.finish()
    }
}

/// One pack's comparison with its server, kept current: the last answer
/// stays until a new one lands, and a new one is asked for as soon as what
/// it depends on ([`JoinInputs::key`]) changes, not on a timer. Only one
/// runs at a time; one that ends after its inputs moved on is followed by
/// another.
#[derive(Clone, Debug)]
pub struct JoinWatch<T> {
    /// The last answer and the key it was worked out for.
    done: Option<(u64, std::time::Instant, T)>,
    /// The key of the comparison running now.
    running: Option<u64>,
}

impl<T> Default for JoinWatch<T> {
    fn default() -> Self {
        JoinWatch { done: None, running: None }
    }
}

impl<T> JoinWatch<T> {
    /// Whether to start a comparison for `key` now (it is then counted as
    /// running). Also when the last answer is older than `max_age`: a server
    /// read over a share or SFTP sends no fingerprint.
    pub fn want(&mut self, key: u64, max_age: std::time::Duration) -> bool {
        if self.running.is_some() {
            return false;
        }
        if let Some((k, at, _)) = &self.done
            && *k == key
            && at.elapsed() < max_age
        {
            return false;
        }
        self.running = Some(key);
        true
    }

    /// A comparison for `key` ended. The caller asks [`Self::want`] again
    /// with today's key, in case it changed while this one ran.
    pub fn finish(&mut self, key: u64, value: T) {
        self.running = None;
        self.done = Some((key, std::time::Instant::now(), value));
    }

    pub fn value(&self) -> Option<&T> {
        self.done.as_ref().map(|d| &d.2)
    }

    /// The answer shown is for other inputs than `key`: a new one is on its
    /// way, so its numbers shouldn't be trusted.
    pub fn stale(&self, key: u64) -> bool {
        self.done.as_ref().is_some_and(|d| d.0 != key)
    }
}

/// Decides how a server comparison panel responds to a store update.
/// Returns `(rescan_now, next_rescan_held, start_echo)`.
/// A server-only revision bump inside `echo_active` is ignored as the echo of
/// a sync that just ended; changes to the pack (`pack_moved`) or explicit
/// server mod edits made in another view (`server_files_moved`) are never
/// echoes and always compare again.
pub fn rescan_on_store_change(
    rev_changed: bool,
    pack_moved: bool,
    server_files_moved: bool,
    syncing: bool,
    rescan_held: bool,
    echo_active: bool,
) -> (bool, bool, bool) {
    if rev_changed {
        if syncing {
            (false, true, false)
        } else if pack_moved || server_files_moved || !echo_active {
            (true, false, false)
        } else {
            (false, rescan_held, false)
        }
    } else if rescan_held && !syncing {
        (true, false, true)
    } else {
        (false, rescan_held, false)
    }
}

/// What an automatic rescan request should do right now, given whether a
/// comparison is already in flight and whether Hopper Server asked us to
/// slow down (429). Never starts overlapping scans or hammers a slowed panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoRescan {
    /// Wait out the panel's 429 cooldown; its own timer rescans afterwards.
    SkipSlowed,
    /// A scan is already running; remember to run one trailing scan when it ends.
    DeferPending,
    /// Debounce briefly so rapid store bursts collapse into one scan.
    Debounce,
}

pub fn plan_auto_rescan(comparing: bool, slowed: bool) -> AutoRescan {
    if slowed {
        AutoRescan::SkipSlowed
    } else if comparing {
        AutoRescan::DeferPending
    } else {
        AutoRescan::Debounce
    }
}

// ---- operations --------------------------------------------------------

/// File operations for rows: (to the server, to the client).
#[derive(Default, Debug, Clone)]
pub struct Ops {
    pub up: Vec<SyncOp>,
    pub down: Vec<SyncOp>,
}

impl Ops {
    pub fn is_empty(&self) -> bool {
        self.up.is_empty() && self.down.is_empty()
    }

    /// The mods from GitHub and other links these operations copy (their
    /// pins on the side they come from), for the ask before a sync.
    pub fn source_pins(&self, server_root: &Path, inst_root: &Path) -> Vec<crate::sources::carry::Pin> {
        let jars = |ops: &[SyncOp]| -> Vec<String> {
            ops.iter()
                .filter_map(|o| match o {
                    SyncOp::Copy { src, .. } => Some(src.file_name()?.to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect()
        };
        let mut pins = crate::sources::carry::pins_for(inst_root, &jars(&self.up));
        pins.extend(crate::sources::carry::pins_for(server_root, &jars(&self.down)));
        pins
    }

    /// The operations without the copies of the jars in `skip` (the player
    /// skipped mods from other sources).
    pub fn without(mut self, skip: &[crate::sources::carry::Pin]) -> Ops {
        let keep = |o: &SyncOp| match o {
            SyncOp::Copy { src, .. } => {
                let name = src.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                !skip.iter().any(|p| p.file.to_lowercase() == name.trim_end_matches(".disabled"))
            }
            _ => true,
        };
        self.up.retain(keep);
        self.down.retain(keep);
        self
    }
}

/// Copies client files over (replacing the server's old builds), and turns
/// on the server's off copy of a mod that's on in the pack.
pub fn push(rows: &[DiffEntry], inst: &Instance, server: &ServerInfo) -> Vec<SyncOp> {
    let rows: Vec<DiffEntry> = rows
        .iter()
        .filter(|d| d.client.as_ref().is_some_and(|c| !c.off || d.server.as_ref().is_some_and(|s| s.off)) && row_action(d.status) == Some(RowAct::Push))
        .cloned()
        .map(|mut d| {
            if !is_on_here(&d) {
                d.action = DiffAction::CopyToServer;
            }
            d
        })
        .collect();
    crate::sync::plan(&rows, &inst.mods_dir(), &server.mods_dir())
}

/// The pack's mods the server lacks that a sync would copy there, for the
/// "Add to server" button on the instance's notice: it copies just these and
/// removes nothing. Mods that belong on the client only (by side, the
/// built-in list or a flag), turned-off copies and the "Never sync" list are
/// left out, as a sync leaves them out.
pub fn to_add(diff: &[DiffEntry], blacklist: &HashSet<String>) -> Vec<DiffEntry> {
    diff.iter()
        .filter(|d| {
            d.status == DiffStatus::OnlyClient
                && d.action == DiffAction::CopyToServer
                && !is_wont(d)
                && !is_hidden(d, blacklist)
                && d.client.as_ref().is_some_and(|c| !c.off)
        })
        .cloned()
        .collect()
}

/// Copies server files down to the client: server-only jars, and the
/// server's build of a mod both sides have in another version (the
/// client's old file is removed when its name differs).
pub fn pull(rows: &[DiffEntry], inst: &Instance, server: &ServerInfo) -> Vec<SyncOp> {
    let mut ops = Vec::new();
    for d in rows {
        let Some(s) = &d.server else { continue };
        let dst = inst.mods_dir().join(&s.file_name);
        let mut old = None;
        // A turned-off server copy isn't what runs there: nothing to take down.
        if s.off {
            continue;
        }
        match d.status {
            DiffStatus::OnlyServer if is_off_here(d) || is_proxy_mod(d) => continue,
            DiffStatus::OnlyServer => {}
            DiffStatus::ServerNewer | DiffStatus::ClientNewer => {
                if let Some(c) = &d.client
                    && !c.file_name.eq_ignore_ascii_case(&s.file_name)
                {
                    old = Some(inst.mods_dir().join(&c.file_name));
                }
            }
            _ => continue,
        }
        ops.push(SyncOp::Copy { src: server.mods_dir().join(&s.file_name), dst: dst.clone() });
        if let Some(path) = old {
            ops.push(SyncOp::Retire { path, by: dst });
        }
    }
    ops
}

/// The file a server mod is stored as: a turned-off one ends in `.disabled`.
fn server_file(server: &ServerInfo, m: &ModInfo) -> std::path::PathBuf {
    let p = server.mods_dir().join(&m.file_name);
    if m.off { crate::sync::disabled_path(&p) } else { p }
}

/// Deletes server-only and leftover files from the server (a proxy mod stays).
pub fn remove(rows: &[DiffEntry], server: &ServerInfo) -> Vec<SyncOp> {
    rows.iter()
        .filter(|d| matches!(d.status, DiffStatus::OnlyServer | DiffStatus::ServerStale) && !is_proxy_mod(d))
        .filter_map(|d| Some((d, d.server.as_ref()?)))
        .map(|(d, m)| {
            let path = server_file(server, m);
            if is_off_here(d) { SyncOp::Disable { path } } else { SyncOp::Delete { path } }
        })
        .collect()
}

/// What one row's chip does, as operations.
pub fn chip_ops(act: RowAct, d: &DiffEntry, inst: &Instance, server: &ServerInfo) -> Ops {
    let one = std::slice::from_ref(d);
    match act {
        RowAct::Push => Ops {
            up: push(one, inst, server),
            down: Vec::new(),
        },
        RowAct::Pull => Ops {
            up: Vec::new(),
            down: pull(one, inst, server),
        },
        RowAct::Remove => Ops {
            up: remove(one, server),
            down: Vec::new(),
        },
    }
}

/// What can be done to one of the instance's mods on its paired server.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ModAct {
    /// Take the server's newer file into the pack.
    Pull,
    /// Copy the client's file up (new on the server, or replacing its build).
    Push,
    /// Delete the server's copy.
    RemoveFromServer,
}

/// The server actions that make sense for a mod's row, most useful first.
pub fn mod_acts(d: &DiffEntry) -> Vec<ModAct> {
    let mut acts = Vec::new();
    if d.client.is_some() && newer_there(d) {
        acts.push(ModAct::Pull);
    }
    if d.client.is_some()
        && matches!(
            d.status,
            DiffStatus::OnlyClient | DiffStatus::ClientNewer | DiffStatus::ServerNewer
        )
    {
        acts.push(ModAct::Push);
    }
    if d.server.is_some() {
        acts.push(ModAct::RemoveFromServer);
    }
    acts
}

/// A mod action as operations.
pub fn mod_ops(act: ModAct, d: &DiffEntry, inst: &Instance, server: &ServerInfo) -> Ops {
    match act {
        ModAct::Pull => chip_ops(RowAct::Pull, d, inst, server),
        ModAct::Push => chip_ops(RowAct::Push, d, inst, server),
        ModAct::RemoveFromServer => Ops {
            up: d
                .server
                .iter()
                .map(|m| SyncOp::Delete {
                    path: server_file(server, m),
                })
                .collect(),
            down: Vec::new(),
        },
    }
}

/// Runs the operations and records them in the server's history (pulls
/// back up into the client, so their backups go there).
pub fn run(ops: Ops, server_root: &Path, inst_root: &Path) -> Vec<SyncResult> {
    run_report(ops, server_root, inst_root).0
}

/// [`run`] plus how the mods' sources went along ([`crate::sources::carry::CarryReport`]).
pub fn run_report(ops: Ops, server_root: &Path, inst_root: &Path) -> (Vec<SyncResult>, crate::sources::carry::CarryReport) {
    let mut results = crate::sync::execute(ops.up, server_root);
    crate::history::record(server_root, "server", server_root, &results);
    // Mods from GitHub and other links keep their source on the other side.
    let mut report = crate::sources::carry::carry(inst_root, server_root, &crate::sources::carry::copied_jars(&results, server_root));
    let pulled = crate::sync::execute(ops.down, inst_root);
    crate::history::record(server_root, "client", inst_root, &pulled);
    report.merge(crate::sources::carry::carry(server_root, inst_root, &crate::sources::carry::copied_jars(&pulled, inst_root)));
    results.extend(pulled);
    (results, report)
}

/// Like [`run`], for any server: a server on a Hopper Server syncs over its
/// API (replaced and removed files land in the panel's trash; pulls keep
/// local backups as usual).
pub fn run_on(ops: Ops, server: &ServerInfo, inst_root: &Path) -> Vec<SyncResult> {
    run_on_report(ops, server, inst_root).0
}

/// [`run_on`] plus the carry report.
pub fn run_on_report(ops: Ops, server: &ServerInfo, inst_root: &Path) -> (Vec<SyncResult>, crate::sources::carry::CarryReport) {
    if let Some(r) = &server.remote {
        crate::hopperd::register(&server.root, r);
    }
    run_report(ops, &server.root, inst_root)
}

/// How one row of [`run_rows`] is going.
#[derive(Clone, Debug, PartialEq)]
pub enum RowStep {
    /// Under way: `done` of `total` (bytes for a copy, else one per file).
    /// `server`: a Hopper Server is downloading it itself, so how far it is
    /// isn't known.
    Moving { done: u64, total: u64, server: bool },
    /// Through: `Err` with the first failure's reason.
    Finished(Result<(), String>),
}

/// [`run_on_report`] for several list rows, telling `each` how each row (by
/// its index in `rows`) is going, so every row can show its own progress.
/// `line` gets the step under way ("Hopper Server is downloading mods · 1 of
/// 7 files"). It is still one sync: one History entry for it all, and the
/// mods' sources go along once at the end.
pub fn run_rows(
    rows: Vec<Ops>,
    server: &ServerInfo,
    inst: &Instance,
    each: &dyn Fn(usize, RowStep),
    line: &dyn Fn(String),
) -> (Vec<SyncResult>, crate::sources::carry::CarryReport) {
    if let Some(r) = &server.remote {
        crate::hopperd::register(&server.root, r);
    }
    let (server_root, inst_root) = (&server.root, inst.root.as_path());
    // As Sync to server does: a Hopper Server downloads the jars that have a
    // public link itself.
    let links = if server.remote.is_some() {
        let jars: Vec<PathBuf> = rows
            .iter()
            .flat_map(|r| &r.up)
            .filter_map(|op| match op {
                SyncOp::Copy { src, .. } => Some(src.clone()),
                _ => None,
            })
            .collect();
        if jars.is_empty() {
            Default::default()
        } else {
            line("Looking up where the server can download the mods".to_string());
            crate::modfetch::links(inst, &jars)
        }
    } else {
        Default::default()
    };
    let remote = server.remote.is_some() || crate::remotefs::mirror_of(server_root).is_some();
    let (mut up, down) = run_rows_only(rows, server_root, inst_root, &links, remote, each, line);
    crate::history::record(server_root, "server", server_root, &up);
    let mut report = crate::sources::carry::carry(inst_root, server_root, &crate::sources::carry::copied_jars(&up, server_root));
    crate::history::record(server_root, "client", inst_root, &down);
    report.merge(crate::sources::carry::carry(server_root, inst_root, &crate::sources::carry::copied_jars(&down, inst_root)));
    up.extend(down);
    (up, report)
}

/// [`run_rows`]' file work, without History: (the server side's results,
/// the client side's). The server side of every row goes as one run, so a
/// Hopper Server can download several at once; then each row's pulls.
fn run_rows_only(
    rows: Vec<Ops>,
    server_root: &Path,
    inst_root: &Path,
    links: &std::collections::HashMap<PathBuf, crate::modfetch::Link>,
    remote: bool,
    each: &dyn Fn(usize, RowStep),
    line: &dyn Fn(String),
) -> (Vec<SyncResult>, Vec<SyncResult>) {
    let of: Vec<usize> = rows.iter().enumerate().flat_map(|(i, r)| std::iter::repeat_n(i, r.up.len())).collect();
    let all: Vec<SyncOp> = rows.iter().flat_map(|r| r.up.clone()).collect();
    let track = std::cell::RefCell::new(RowTrack::new(&all, of.iter().map(|&i| Some(i)).collect()));
    let lines = std::cell::RefCell::new(crate::server_update::StepLines::new(&all, remote));
    // Rows that were already told how they ended.
    let told = std::cell::RefCell::new(vec![false; rows.len()]);
    let up = crate::sync::execute_links(all, server_root, links, &|s| {
        if let Some((row, step)) = track.borrow_mut().step(&s) {
            // A row with pulls of its own isn't done yet.
            if !matches!(step, RowStep::Finished(Ok(()))) || rows[row].down.is_empty() {
                let ended = matches!(step, RowStep::Finished(_));
                if !told.borrow()[row] {
                    each(row, step);
                }
                told.borrow_mut()[row] |= ended;
            }
        }
        if let Some(l) = lines.borrow_mut().line(&s) {
            line(l);
        }
    });
    // How each row ended (what the sync said along the way can't know a
    // failed push to an SFTP server, nor a row's pulls).
    let mut down = Vec::new();
    let told = told.into_inner();
    let mut at = up.iter();
    for (i, ops) in rows.into_iter().enumerate() {
        let n = ops.up.len();
        let mine: Vec<&SyncResult> = at.by_ref().take(n).collect();
        if !ops.down.is_empty() && !told[i] {
            each(i, RowStep::Moving { done: 0, total: 1, server: false });
        }
        let d = crate::sync::execute(ops.down, inst_root);
        let failed = mine.iter().copied().chain(&d).find(|r| !r.ok).map(|r| r.error.clone().unwrap_or_else(|| "It didn't go through.".into()));
        if !told[i] {
            each(i, RowStep::Finished(failed.map_or(Ok(()), Err)));
        }
        down.extend(d);
    }
    (up, down)
}

/// Turns a sync's [`crate::sync::Step`]s into each list row's progress: a
/// row is moving while any of its files is, and done when they all are.
pub(crate) struct RowTrack {
    /// By operation: the row it belongs to.
    of: Vec<Option<usize>>,
    weight: Vec<u64>,
    /// By operation: how much of it is through.
    through: Vec<u64>,
    ended: Vec<bool>,
    failed: std::collections::HashMap<usize, String>,
}

impl RowTrack {
    pub(crate) fn new(ops: &[SyncOp], of: Vec<Option<usize>>) -> Self {
        let weight: Vec<u64> = ops.iter().map(crate::sync::op_weight).collect();
        RowTrack { through: vec![0; ops.len()], ended: vec![false; ops.len()], of, weight, failed: Default::default() }
    }

    pub(crate) fn step(&mut self, s: &crate::sync::Step) -> Option<(usize, RowStep)> {
        s.op?;
        let row = (*self.of.get(s.index)?)?;
        self.through[s.index] = s.part;
        if let Some(why) = s.ended {
            self.ended[s.index] = true;
            if let Some(why) = why {
                self.failed.entry(row).or_insert_with(|| why.to_string());
            }
        }
        let mine = || (0..self.of.len()).filter(|&i| self.of[i] == Some(row));
        if mine().all(|i| self.ended[i]) {
            return Some((row, RowStep::Finished(self.failed.get(&row).map_or(Ok(()), |e| Err(e.clone())))));
        }
        let (done, total) = (mine().map(|i| self.through[i]).sum(), mine().map(|i| self.weight[i]).sum());
        Some((row, RowStep::Moving { done, total, server: s.from.is_some() && s.ended.is_none() }))
    }
}

/// "Done: 12 files; 3 kept in .hopper-backups." or the failures.
pub fn summary(results: &[SyncResult]) -> Result<String, Vec<String>> {
    let failed: Vec<String> = results
        .iter()
        .filter(|r| !r.ok)
        .map(|r| r.error.clone().unwrap_or_default())
        .collect();
    if !failed.is_empty() {
        return Err(failed);
    }
    let kept = results.iter().filter(|r| r.backup.is_some()).count();
    let remote = results.iter().any(|r| r.backup.as_deref().is_some_and(crate::hopperd::is_remote_root));
    let place = if remote { "the server's trash" } else { ".hopper-backups" };
    Ok(format!(
        "Done: {} files; {kept} replaced or removed jars kept in {place}.",
        results.len()
    ))
}

/// A Sync button's label for what it will do: `push` jars copied to the
/// server (added or updated) and `remove` taken off it. Only removals:
/// "Remove 2 from server"; only pushes: "Push 3 to server"; both:
/// "Sync 5 (push 3, remove 2)". `None` when there is nothing to do.
pub fn sync_label(push: usize, remove: usize) -> Option<String> {
    match (push, remove) {
        (0, 0) => None,
        (0, r) => Some(format!("Remove {r} from server")),
        (p, r) => Some(format!("Sync {} {}", p + r, if p + r == 1 { "mod" } else { "mods" })),
    }
}

/// A mod version as the comparison shows it: without the loader and game
/// version that file names add ("1.21.1-2.0.2" → "2.0.2", "1.14-neoforge" →
/// "1.14").
pub fn short_version(v: &str, game: &str) -> String {
    let mut s = v.split_once('+').map_or(v, |(head, _)| head);
    if !game.is_empty() {
        for prefix in [format!("mc{game}-"), format!("{game}-")] {
            s = s.strip_prefix(&prefix).filter(|r| !r.is_empty()).unwrap_or(s);
        }
        for suffix in [format!("-mc{game}"), format!("-{game}")] {
            s = s.strip_suffix(&suffix).filter(|r| !r.is_empty()).unwrap_or(s);
        }
    }
    for suffix in ["-neoforge", "-forge", "-fabric", "-quilt"] {
        s = s.strip_suffix(suffix).filter(|r| !r.is_empty()).unwrap_or(s);
    }
    s.to_string()
}

/// What a Sync button does, naming only the actions it will take; `kept_in`
/// is where replaced and removed jars go.
pub fn sync_help(add: usize, update: usize, remove: usize, kept_in: &str) -> String {
    let jars = |n: usize| if n == 1 { "jar" } else { "jars" };
    let mut push = Vec::new();
    if add > 0 {
        push.push(format!("{add} new"));
    }
    if update > 0 {
        push.push(format!("{update} updated"));
    }
    let n_push = add + update;
    let push = push.join(" and ");
    match (n_push, remove) {
        (0, 0) => "Tick mods to choose what to sync.".to_string(),
        (_, 0) if update > 0 => format!("Copies {push} {} to the server. Replaced jars are kept in {kept_in}.", jars(n_push)),
        (_, 0) => format!("Copies {push} {} to the server.", jars(n_push)),
        (0, r) => format!("Removes {r} {} the server no longer needs. They are kept in {kept_in}.", jars(r)),
        (_, r) => format!(
            "Copies {push} {} to the server and removes {r} it no longer needs. Replaced and removed jars are kept in {kept_in}.",
            jars(n_push)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jar(path: &std::path::Path, id: &str, version: &str, pad: usize) {
        use std::io::Write;
        let mut z = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        z.start_file("META-INF/neoforge.mods.toml", o).unwrap();
        write!(z, "[[mods]]\nmodId=\"{id}\"\nversion=\"{version}\"\ndisplayName=\"Mod {id}\"\n").unwrap();
        z.start_file("pad.bin", o).unwrap();
        z.write_all(&vec![7u8; pad]).unwrap();
        z.finish().unwrap();
    }

    #[test]
    fn mods_with_off_lists_on_and_off_jars_and_sees_changes() {
        let dir = std::env::temp_dir().join(format!("hopper-modsoff-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        jar(&dir.join("a-1.0.jar"), "a", "1.0", 10);
        jar(&dir.join("b-1.0.jar"), "b", "1.0", 10);
        jar(&dir.join("b-1.0.jar.disabled"), "b", "1.0", 10); // on wins
        for i in 0..30 {
            jar(&dir.join(format!("off{i:02}-2.{i}.jar.disabled")), &format!("off{i:02}"), &format!("2.{i}"), 10 + i);
        }
        std::fs::write(dir.join("notes.txt.disabled"), b"x").unwrap();

        let got = mods_with_off(&dir).unwrap();
        let on: Vec<&str> = got.iter().filter(|m| !m.off).map(|m| m.file_name.as_str()).collect();
        assert_eq!(on, ["a-1.0.jar", "b-1.0.jar"]);
        let mut off: Vec<(&str, &str, &str)> =
            got.iter().filter(|m| m.off).map(|m| (m.file_name.as_str(), m.mod_id.as_str(), m.version.as_str())).collect();
        off.sort();
        assert_eq!(off.len(), 30);
        assert_eq!(off[0], ("off00-2.0.jar", "off00", "2.0"));
        assert_eq!(off[29], ("off29-2.29.jar", "off29", "2.29"));

        // A jar rewritten with another size is read again, not served from
        // the cache.
        jar(&dir.join("a-1.0.jar"), "a", "9.9", 5000);
        let again = mods_with_off(&dir).unwrap();
        assert_eq!(again.iter().find(|m| m.file_name == "a-1.0.jar").unwrap().version, "9.9");
        assert_eq!(again.len(), got.len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pick_goes_once_its_row_is_in_sync_or_gone() {
        let row = |name: &str, status| DiffEntry {
            mod_name: name.into(),
            client: None,
            server: None,
            status,
            action: DiffAction::Skip,
            skip_reason: None,
        };
        let mut picks: HashSet<String> = ["synced", "waiting", "gone"].map(String::from).into();
        keep_picks(&mut picks, &[row("synced", DiffStatus::Same), row("waiting", DiffStatus::ClientNewer)]);
        assert_eq!(picks, HashSet::from(["waiting".to_string()]));
    }

    #[test]
    fn rows_run_one_after_another_and_each_says_how_it_went() {
        let dir = std::env::temp_dir().join(format!("hopper-runrows-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (pack, srv) = (dir.join("pack/mods"), dir.join("srv"));
        std::fs::create_dir_all(&pack).unwrap();
        std::fs::create_dir_all(srv.join("mods")).unwrap();
        std::fs::write(pack.join("a.jar"), vec![1u8; 300]).unwrap();
        std::fs::write(pack.join("c.jar"), vec![2u8; 50]).unwrap();
        let copy = |name: &str| Ops { up: vec![SyncOp::Copy { src: pack.join(name), dst: srv.join("mods").join(name) }], down: Vec::new() };
        // The middle row's jar is gone from the pack: that row fails, the others go on.
        let rows = vec![copy("a.jar"), copy("missing.jar"), copy("c.jar")];
        let seen = std::sync::Mutex::new(Vec::new());
        let (up, down) = run_rows_only(rows, &srv, &dir.join("pack"), &Default::default(), false, &|i, s| seen.lock().unwrap().push((i, s)), &|_| {});
        let seen = seen.into_inner().unwrap();
        assert_eq!((up.len(), down.len()), (3, 0));
        assert!(srv.join("mods/a.jar").is_file() && srv.join("mods/c.jar").is_file());
        // Every row ends once, in order; the failed one says why.
        let ends: Vec<(usize, bool)> = seen.iter().filter_map(|(i, s)| match s {
            RowStep::Finished(r) => Some((*i, r.is_ok())),
            _ => None,
        }).collect();
        assert_eq!(ends, [(0, true), (1, false), (2, true)]);
        assert!(matches!(&seen.iter().find(|(i, s)| *i == 1 && matches!(s, RowStep::Finished(_))).unwrap().1, RowStep::Finished(Err(e)) if !e.is_empty()));
        // A row's progress is its own: its total is its jar's size, and it
        // comes before that row ends.
        let first = seen.iter().position(|(i, s)| *i == 0 && matches!(s, RowStep::Moving { .. })).unwrap();
        let end0 = seen.iter().position(|(i, s)| *i == 0 && matches!(s, RowStep::Finished(_))).unwrap();
        assert!(first < end0);
        assert!(seen.iter().any(|(i, s)| *i == 0 && *s == RowStep::Moving { done: 0, total: 300, server: false }), "{seen:?}");
        assert!(seen.iter().any(|(i, s)| *i == 2 && matches!(s, RowStep::Moving { total: 50, .. })), "{seen:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn never_sync_mods_drop_out_of_a_full_sync() {
        use crate::model::ModInfo;
        let m = |id: &str, file: &str| ModInfo { mod_id: id.into(), file_name: file.into(), ..Default::default() };
        let client = vec![m("ibp", "InteractiveBlockPrompt-1.0.jar"), m("jei", "jei-1.jar")];
        let server = vec![m("oldhidden", "OldHidden-2.jar")];
        let hidden: HashSet<String> = ["ibp".to_string(), "oldhidden-2.jar".to_string()].into();
        let mut diff = crate::diff::compute_diff(&client, &server);
        diff.retain(|d| !is_hidden(d, &hidden));
        let names: Vec<_> = diff.iter().filter_map(|d| d.client.as_ref().or(d.server.as_ref())).map(|m| m.mod_id.as_str()).collect();
        assert_eq!(names, ["jei"]);
    }

    #[test]
    fn to_add_keeps_just_the_mods_the_server_needs() {
        use crate::model::ModInfo;
        let m = |id: &str, file: &str, side: &str| ModInfo {
            mod_id: id.into(),
            mod_name: id.into(),
            file_name: file.into(),
            side: side.into(),
            ..Default::default()
        };
        let mut off = m("offmod", "OffMod-1.jar", "both");
        off.off = true;
        let mut flagged = m("flagged", "flagged-1.jar", "both");
        flagged.wont_sync = Some("Marked client-side".into());
        let client = vec![
            m("handsondelight", "HandsOnDelight-1.2.jar", "both"),
            m("diegesis", "diegesis-0.4.jar", ""),
            m("sodium", "sodium-0.6.jar", "client"),
            m("iris", "iris-1.8.jar", ""),
            m("hidden", "hidden-1.jar", "both"),
            m("old", "old-1.jar", "both"),
            m("onserver", "onserver-2.jar", "both"),
            off,
            flagged,
        ];
        let server = vec![m("onserver", "onserver-1.jar", "both")];
        let diff = crate::diff::compute_diff(&client, &server);
        let hidden: HashSet<String> = ["hidden".to_string()].into();
        let mut ids: Vec<String> = to_add(&diff, &hidden).iter().map(|d| d.client.as_ref().unwrap().mod_id.clone()).collect();
        ids.sort();
        // Client-only (side or built-in list), Never sync, flagged, off and
        // already there in another build: left out.
        assert_eq!(ids, ["diegesis", "handsondelight", "old"]);
    }

    /// A proxy mod only on the server isn't in the way of joining, isn't
    /// removed by Update or Sync, and sits in its own quiet group; a plain
    /// server-only mod next to it still blocks, and still goes.
    #[test]
    fn proxy_mod_only_on_the_server_stays_and_never_blocks_joining() {
        use crate::model::ModInfo;
        let m = |id: &str, file: &str, side: &str| ModInfo {
            mod_id: id.into(),
            mod_name: id.into(),
            file_name: file.into(),
            version: "1".into(),
            side: side.into(),
            ..Default::default()
        };
        let client = vec![m("jei", "jei-19.jar", "both")];
        let server = vec![
            m("jei", "jei-19.jar", "both"),
            // Proxy Compatible Forge calls itself "both" and has the id "pcf".
            m("pcf", "proxy-compatible-forge-1.3.1.jar", "both"),
            m("fabricproxy-lite", "FabricProxy-Lite-2.12.0.jar", ""),
            // The live test (2026-12-18): PCF's side came back "client", and
            // Update took it off a proxied server, so nobody could join.
            m("proxy_compatible_forge", "ProxyCompatibleForge-1.1.7.jar", "client"),
            m("waystones", "waystones-21.jar", "both"),
        ];
        let diff = diff_mods(&client, &server);
        let none = HashSet::new();

        let c = join_check(&diff, &none, None, None);
        assert_eq!(c.only_server, ["waystones"], "{c:?}");

        // What Update does (see server_update): rows that block joining go.
        let mut plan_rows = diff.clone();
        for d in &mut plan_rows {
            if blocks_join(d, &none) {
                d.action = DiffAction::DeleteFromServer;
            }
        }
        let ops = crate::sync::plan(&plan_rows, Path::new("pack/mods"), Path::new("srv/mods"));
        let deleted: Vec<String> = ops
            .iter()
            .filter_map(|op| match op {
                SyncOp::Delete { path } | SyncOp::Retire { path, .. } => path.file_name().map(|f| f.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect();
        assert_eq!(deleted, ["waystones-21.jar"]);

        // Sync all / a picked Remove: the proxy mods are rows nobody can pick, and
        // `remove` leaves them if one is handed over anyway.
        let removed = remove(&diff, &srv("S", "srv"));
        assert_eq!(removed.len(), 1, "{removed:?}");
        let proxies: Vec<&DiffEntry> = diff
            .iter()
            .filter(|d| d.mod_name.starts_with("pcf") || d.mod_name.starts_with("proxy") || d.mod_name.starts_with("fabricproxy"))
            .collect();
        assert_eq!(proxies.len(), 3);
        for d in proxies {
            assert_eq!(Group::of(d), Group::ServerSide);
            assert!(!Group::of(d).pickable());
            assert_eq!(row_label(d), "Server only");
            assert_eq!(explain(d), "Only the server needs this: it lets players join through a proxy.");
        }
        let way = diff.iter().find(|d| d.mod_name == "waystones").unwrap();
        assert_eq!(Group::of(way), Group::ServerOnly);
        assert_eq!(row_label(way), "Not in pack");
    }

    /// The list offered to remove mods tagged server-only that a sync then
    /// skipped, so the button did nothing.
    #[test]
    fn a_mod_tagged_server_only_is_not_a_difference() {
        let m = crate::model::ModInfo { mod_id: "lithosphere".into(), mod_name: "Lithosphere".into(), file_name: "lithosphere-1.6.jar".into(), side: "server".into(), ..Default::default() };
        let diff = diff_mods(&[], &[m]);
        let row = &diff[0];
        assert_eq!(Group::of(row), Group::ServerSide);
        assert!(!Group::of(row).pickable());
        assert_eq!(row_change(row), None);
        assert!(crate::server_update::removals(&diff, &HashSet::new()).is_empty());
        // Its own Remove still takes it off.
        assert!(!is_proxy_mod(row));
        assert_eq!(remove(&diff, &srv("S", "srv")).len(), 1);
    }

    #[test]
    fn proxy_mod_list_matches_ids_and_jar_names_only_as_whole_words() {
        use crate::diff::known_server_only;
        use crate::model::ModInfo;
        let on = |file: &str, id: &str, side: &str| known_server_only(&ModInfo { file_name: file.into(), mod_id: id.into(), side: side.into(), ..Default::default() });
        assert!(on("proxy-compatible-forge-1.3.1.jar", "pcf", "both"));
        assert!(on("ProxyCompatibleForge-1.2.0.jar", "", ""));
        assert!(on("FabricProxy-Lite-2.12.0.jar", "fabricproxy-lite", "server"));
        assert!(on("FabricProxy-1.4.10.jar", "fabricproxy", ""));
        assert!(on("neovelocity-1.2.6+1.21.1-1.21.5.jar", "neovelocity", ""));
        assert!(on("forgepluginmessage-1.0.1.jar", "forgepluginmessage", ""));
        assert!(!on("waystones-21.jar", "waystones", "both"));
        assert!(!on("pcfx-1.0.jar", "pcfx", ""));
        // The sites list Proxy Compatible Forge as client-only: it still is one.
        assert!(on("ProxyCompatibleForge-1.1.7.jar", "proxy_compatible_forge", "client"));
        assert!(on("fabricproxy-1.0.jar", "fabricproxy", "client"));
    }

    #[test]
    fn join_check_leaves_out_one_sided_and_never_sync_mods() {
        use crate::model::ModInfo;
        let m = |id: &str, file: &str, ver: &str, side: &str| ModInfo {
            mod_id: id.into(),
            mod_name: id.into(),
            file_name: file.into(),
            version: ver.into(),
            side: side.into(),
            ..Default::default()
        };
        let client = vec![
            m("create", "create-6.0.4.jar", "6.0.4", "both"),
            m("jei", "jei-19.jar", "19", "both"),
            m("sodium", "sodium-0.6.jar", "0.6", "client"),
            m("extra", "extra-1.jar", "1", ""),
            m("hidden", "hidden-1.jar", "1", ""),
        ];
        let server = vec![
            m("create", "create-6.0.3.jar", "6.0.3", "both"),
            m("jei", "jei-19.jar", "19", "both"),
            m("spark_srv", "serveronly-1.jar", "1", "server"),
            m("waystones", "waystones-21.jar", "21", "both"),
        ];
        let diff = crate::diff::compute_diff(&client, &server);
        let hidden: HashSet<String> = ["hidden".to_string()].into();
        let c = join_check(&diff, &hidden, Some("21.1.215"), Some("21.1.77"));
        assert_eq!(c.loader, Some(("21.1.215".into(), "21.1.77".into())));
        assert_eq!(c.only_pack, ["extra"]);
        assert_eq!(c.only_server, ["waystones"]);
        assert_eq!(c.versions.len(), 1, "{:?}", c.versions);
        assert_eq!(c.versions[0].0, "create");
        // NeoForge, one only in the pack, one only on the server, one version.
        assert_eq!(c.count(), 4);
        assert!(c.summary().starts_with("The server runs NeoForge 21.1.77, this pack 21.1.215"), "{}", c.summary());
        // Same NeoForge and the same mods: nothing to say.
        let same = crate::diff::compute_diff(&server, &server);
        assert!(join_check(&same, &HashSet::new(), Some("21.1.77"), Some("21.1.77")).is_empty());
    }

    fn tmod(id: &str, name: &str, file: &str, ver: &str, off: bool) -> ModInfo {
        ModInfo {
            mod_id: id.into(),
            mod_name: name.into(),
            file_name: file.into(),
            version: ver.into(),
            side: "both".into(),
            file_size: 1000,
            off,
            wont_sync: off.then(|| TURNED_OFF.into()),
            ..Default::default()
        }
    }

    #[test]
    fn server_jars_take_their_looks_from_the_servers_records() {
        use crate::instances::Addon;
        let root = std::env::temp_dir().join(format!("hopper-records-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let record = Addon {
            file_name: "Nei-1.4.jar".into(),
            name: "NEI Features".into(),
            icon: "https://x/nei.png".into(),
            env: "client".into(),
            project_id: 7,
            class_id: crate::cf::CLASS_MODS,
            ..Default::default()
        };
        Instance { root: root.clone(), addons: vec![record], ..Default::default() }.save().unwrap();
        let jar = |f: &str| ModInfo { file_name: f.into(), mod_name: "from the jar".into(), ..Default::default() };
        let mut mods = vec![jar("nei-1.4.jar"), jar("other.jar")];
        fill_from_records(&mut mods, &root);
        let m = &mods[0];
        assert_eq!((m.project_id, m.mod_name.as_str(), m.icon.as_str(), m.side.as_str()), (7, "NEI Features", "https://x/nei.png", "client"));
        assert_eq!((mods[1].project_id, mods[1].mod_name.as_str()), (0, "from the jar"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn server_jars_keep_where_they_are_from() {
        use crate::instances::Addon;
        let root = std::env::temp_dir().join(format!("hopper-record-source-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mr = Addon {
            file_name: "mr-1.0.jar".into(),
            name: "From Modrinth".into(),
            mr_project: "AABBCCDD".into(),
            project_id: crate::modrinth::num_id("AABBCCDD"),
            class_id: crate::cf::CLASS_MODS,
            ..Default::default()
        };
        let gh = Addon {
            file_name: "gh-1.0.jar".into(),
            name: "From GitHub".into(),
            source: Some(crate::sources::ModSource { kind: crate::sources::Kind::GitHub, ..Default::default() }),
            project_id: 1 << 62,
            class_id: crate::cf::CLASS_MODS,
            ..Default::default()
        };
        let shown = Addon { file_name: "own-1.0.jar".into(), name: "Pack's own".into(), shown_as: 42, class_id: crate::cf::CLASS_MODS, ..Default::default() };
        Instance { root: root.clone(), addons: vec![mr, gh, shown], ..Default::default() }.save().unwrap();
        let jar = |f: &str| ModInfo { file_name: f.into(), ..Default::default() };
        let mut mods = vec![jar("mr-1.0.jar"), jar("gh-1.0.jar"), jar("own-1.0.jar")];
        fill_from_records(&mut mods, &root);
        assert_eq!(mods[0].mr_project, "AABBCCDD");
        assert_eq!(mods[1].source.as_ref().map(|s| s.kind), Some(crate::sources::Kind::GitHub));
        assert_eq!((mods[2].project_id, mods[2].shown_project()), (0, 42));
        // And it all survives the panel's answer.
        let sent: ModInfo = serde_json::from_value(serde_json::to_value(&mods[0]).unwrap()).unwrap();
        assert_eq!(sent.mr_project, "AABBCCDD");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn never_sync_rows_are_listed_apart_and_all_their_keys_found() {
        let client = [
            tmod("distanthorizons", "Distant Horizons", "DistantHorizons-3.4.0.jar", "3.4.0", false),
            tmod("jei", "JEI", "jei-19.jar", "19", false),
            tmod("zeta", "Zeta", "zeta-1.jar", "1", false),
        ];
        let server = [
            tmod("distanthorizons", "Distant Horizons", "DistantHorizons-3.3.3.jar", "3.3.3", false),
            tmod("jei", "JEI", "jei-19.jar", "19", false),
        ];
        let diff = diff_mods(&client, &server);
        // One entry by mod id, one by the server's file name: both hide the row.
        let list: HashSet<String> = ["distanthorizons".to_string(), "zeta-1.jar".to_string(), "other".to_string()].into();
        let hidden = hidden_mods(&diff, &list);
        let names: Vec<&str> = hidden.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["Distant Horizons", "Zeta"]);
        assert_eq!(hidden[0].state, "Update: 3.4.0 here, 3.3.3 on the server");
        assert_eq!(hidden[1].state, "Not on server");
        assert_eq!(hidden[0].keys, ["distanthorizons"]);
        // The rows the filters keep don't include them.
        let kept: Vec<&DiffEntry> = diff.iter().filter(|d| Filters::default().passes(d, &list)).collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].mod_name, "JEI");
        // Allowing a mod means taking out every entry that hides it.
        let both: HashSet<String> = ["distanthorizons".to_string(), "distanthorizons-3.3.3.jar".to_string()].into();
        let d = diff.iter().find(|d| d.mod_name == "Distant Horizons").unwrap();
        assert_eq!(hidden_keys(d, &both), ["distanthorizons", "distanthorizons-3.3.3.jar"]);
        assert!(hidden_mods(&diff, &HashSet::new()).is_empty());
    }

    #[test]
    fn marks_find_a_turned_off_mod_by_its_own_jar() {
        // The pack's copy is off and an older one is on on the server.
        let client = [tmod("somemod", "Some Mod", "somemod-2.0.jar", "2.0", true), tmod("jei", "JEI", "jei-19.jar", "19", false)];
        let server = [tmod("somemod", "Some Mod", "somemod-1.0.jar", "1.0", false), tmod("jei", "JEI", "jei-19.jar", "19", false)];
        let diff = diff_mods(&client, &server);
        let row = diff.iter().find(|d| d.mod_name == "Some Mod").unwrap();
        // The row has no pack side, so keying it by that gave a turned-off
        // mod no mark and its card said "Comparing…" for good.
        assert!(row.client.is_none() && is_off_here(row), "{row:?}");
        let by_client: HashMap<String, DiffEntry> =
            diff.iter().filter_map(|e| Some((e.client.as_ref()?.file_name.to_lowercase(), e.clone()))).collect();
        assert!(!by_client.contains_key("somemod-2.0.jar"), "the old keying misses it");
        let marks: HashMap<String, DiffEntry> = mark_keys(diff, &client).into_iter().collect();
        let off = marks.get("somemod-2.0.jar").expect("found by the pack's turned-off jar");
        assert!(is_off_here(off));
        // The server's own file name finds it too.
        assert!(marks.contains_key("somemod-1.0.jar"));
        // Mods with a pack side are keyed as before.
        assert_eq!(marks.get("jei-19.jar").map(|e| e.status), Some(DiffStatus::Same));
    }

    #[test]
    fn join_check_is_asked_again_after_a_sync() {
        use std::time::Duration;
        let long = Duration::from_secs(3600);
        let mut pack = inst("TNP");
        pack.addons.push(crate::instances::Addon { file_name: "ae2wcwt-1.3.11.jar".into(), enabled: true, ..Default::default() });
        let root = Path::new("srv");
        let inputs = |pack: &Instance, rev: u64, stamp: Option<u64>, running: (bool, bool)| {
            JoinInputs { inst: Some(pack), server_root: Some(root), server_rev: rev, mods_stamp: stamp, running, ..Default::default() }.key()
        };
        let mut w: JoinWatch<&str> = JoinWatch::default();
        let k1 = inputs(&pack, 1, Some(7), (true, false));
        assert!(w.want(k1, long));
        // One at a time.
        assert!(!w.want(k1, long));
        w.finish(k1, "AE2 WCWT differs");
        assert!(!w.want(k1, long), "nothing changed: no new comparison");
        assert!(!w.stale(k1));

        // A sync to the server bumps its revision: compare again at once,
        // and the old answer counts as stale until the new one lands.
        let k2 = inputs(&pack, 2, Some(7), (true, false));
        assert_ne!(k1, k2);
        assert!(w.stale(k2));
        assert!(w.want(k2, long));
        w.finish(k2, "");
        assert!(!w.stale(k2));
        assert_eq!(w.value(), Some(&""));

        // Changes made elsewhere (the server's own page), a restart, a loose
        // jar change in the pack's mods folder, and a tracked mod toggle each
        // count too.
        assert_ne!(inputs(&pack, 2, Some(8), (true, false)), k2);
        assert_ne!(inputs(&pack, 2, Some(7), (true, true)), k2);
        let loose_changed = JoinInputs {
            inst: Some(&pack),
            server_root: Some(root),
            server_rev: 2,
            mods_stamp: Some(7),
            pack_rev: 1,
            running: (true, false),
            ..Default::default()
        }
        .key();
        assert_ne!(loose_changed, k2);
        pack.addons[0].enabled = false;
        assert_ne!(inputs(&pack, 2, Some(7), (true, false)), k2);
    }

    #[test]
    fn join_check_started_before_a_sync_is_followed_by_another() {
        use std::time::Duration;
        let long = Duration::from_secs(3600);
        let mut w: JoinWatch<u32> = JoinWatch::default();
        assert!(w.want(1, long));
        // The sync ends while the first comparison still runs.
        assert!(!w.want(2, long));
        w.finish(1, 5);
        // Its answer is for the old server: stale, and asked again.
        assert!(w.stale(2));
        assert!(w.want(2, long));
        w.finish(2, 0);
        assert!(!w.stale(2));
        // An old answer is refreshed even when nothing says it changed.
        assert!(w.want(2, Duration::ZERO));
    }

    /// A mod turned off in the pack isn't "only on the server": while the
    /// server still runs it, it's to turn off there (and syncing turns it
    /// off, not deletes it); once it's off there, it's kept off.
    #[test]
    fn mod_turned_off_in_the_pack_is_turned_off_on_the_server() {
        use crate::model::ModInfo;
        let root = std::env::temp_dir().join(format!("hopper-test-offpack-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let pack = Instance { name: "P".into(), root: root.join("pack"), ..Default::default() };
        std::fs::create_dir_all(pack.mods_dir()).unwrap();
        std::fs::write(pack.mods_dir().join("MysticalAgriculturePlus-2.0.2.jar.disabled"), b"x").unwrap();
        let (client, _) = client_mods(&pack, &HashSet::new()).unwrap();
        let off = client.iter().find(|m| m.off).expect("the turned-off jar is listed");
        assert_eq!(off.file_name, "MysticalAgriculturePlus-2.0.2.jar");
        assert_eq!(off.wont_sync.as_deref(), Some(TURNED_OFF));

        let m = |file: &str| ModInfo { file_name: file.into(), mod_name: file.into(), side: "both".into(), ..Default::default() };
        let server_info = ServerInfo {
            name: "S".into(),
            root: root.join("srv"),
            manager: crate::server::Manager::Unknown,
            properties: Default::default(),
            loader: None,
            java: None,
            max_memory: None,
            remote: None,
        };
        // Still on on the server.
        let diff = diff_mods(&client, &[m("MysticalAgriculturePlus-2.0.2.jar")]);
        let row = diff.iter().find(|d| d.server.as_ref().is_some_and(|s| s.file_name.starts_with("Mystical"))).unwrap();
        assert_eq!(Group::of(row), Group::TurnOff);
        assert!(Group::of(row).pickable());
        let c = join_check(&diff, &HashSet::new(), None, None);
        assert!(c.only_server.is_empty(), "{c:?}");
        assert_eq!(c.off_here.len(), 1);
        assert!(!c.is_empty());
        let rows = std::slice::from_ref(row);
        assert!(matches!(&remove(rows, &server_info)[..], [SyncOp::Disable { path }] if path.ends_with("MysticalAgriculturePlus-2.0.2.jar")));
        assert!(pull(rows, &pack, &server_info).is_empty());
        assert!(push(rows, &pack, &server_info).is_empty());
        assert!(matches!(&crate::sync::plan(&diff, &pack.mods_dir(), &server_info.mods_dir())[..], [SyncOp::Disable { .. }]));

        // Turned off there too: kept off, nothing to do, nothing to send.
        let diff = diff_mods(&client, &[]);
        let row = diff.iter().find(|d| d.client.as_ref().is_some_and(|c| c.off)).unwrap();
        assert_eq!(Group::of(row), Group::KeptOff);
        assert!(join_check(&diff, &HashSet::new(), None, None).is_empty());
        assert!(crate::sync::plan(&diff, &pack.mods_dir(), &server_info.mods_dir()).is_empty());
        assert!(push(&diff, &pack, &server_info).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The pack's copy turned off and the player's own build of the same mod
    /// (same mod id, other file) turned on: the mod isn't turned off, and the
    /// server is compared with the build that's on.
    #[test]
    fn turned_off_mod_replaced_by_a_fork_is_not_turned_off() {
        use crate::model::ModInfo;
        let m = |file: &str, id: &str, version: &str, off: bool| ModInfo {
            file_name: file.into(),
            mod_id: id.into(),
            mod_name: "Effortless Building".into(),
            version: version.into(),
            side: "both".into(),
            off,
            wont_sync: off.then(|| TURNED_OFF.into()),
            ..Default::default()
        };
        let client = [
            m("effortlessbuilding-1.21.1-4.0.2-all.jar", "effortlessbuilding", "4.0.2", true),
            m("EffortlessBuilding-fork-4.2.37.jar", "effortlessbuilding", "4.2.37", false),
        ];

        // The server runs the fork: in sync, nothing to turn off.
        let diff = diff_mods(&client, &[m("EffortlessBuilding-fork-4.2.37.jar", "effortlessbuilding", "4.2.37", false)]);
        assert!(diff.iter().all(|d| !is_off_here(d)), "{diff:?}");
        assert_eq!(diff.len(), 1, "{diff:?}");
        assert_eq!(Group::of(&diff[0]), Group::InSync);
        assert!(join_check(&diff, &HashSet::new(), None, None).is_empty());

        // The server runs another build of the fork: an update, not a turn-off.
        let diff = diff_mods(&client, &[m("EffortlessBuilding-fork-4.2.30.jar", "effortlessbuilding", "4.2.30", false)]);
        assert!(diff.iter().all(|d| !is_off_here(d)), "{diff:?}");
        assert_eq!(diff.len(), 1, "{diff:?}");
        assert_eq!(Group::of(&diff[0]), Group::Update);
        assert_eq!(diff[0].client.as_ref().unwrap().version, "4.2.37");
        let c = join_check(&diff, &HashSet::new(), None, None);
        assert!(c.off_here.is_empty() && c.versions.len() == 1, "{c:?}");

        // Without the fork, the turned-off copy still asks to turn it off.
        let diff = diff_mods(&client[..1], &[m("EffortlessBuilding-fork-4.2.37.jar", "effortlessbuilding", "4.2.37", false)]);
        assert!(diff.iter().any(is_off_here), "{diff:?}");
    }

    /// TNP-LL8, 2026-11-06: Advancement Frames was off on the server; Sync
    /// added the pack's newer version on beside the old copy left off. Now
    /// the newer file takes the off copy's place (one file per mod), on or
    /// off as it is in the pack.
    #[test]
    fn a_mod_off_on_the_server_gets_the_new_file_not_a_second_copy() {
        use crate::model::ModInfo;
        let m = |file: &str, version: &str, off: bool| ModInfo {
            file_name: file.into(),
            mod_id: "advancementframes".into(),
            mod_name: "Advancement Frames".into(),
            version: version.into(),
            side: "both".into(),
            off,
            ..Default::default()
        };
        let client = [m("advancementframes-1.21-2.3.2-neoforge.jar", "2.3.2", false)];
        let diff = diff_mods(&client, &[m("advancementframes-1.21-2.3.0-neoforge.jar", "2.3.0", true)]);
        assert_eq!(diff.len(), 1, "{diff:?}");
        assert_eq!(diff[0].action, DiffAction::CopyToServer);
        assert_eq!(diff[0].status, DiffStatus::ClientNewer);
        assert_eq!(Group::of(&diff[0]), Group::Update);
        assert!(diff[0].server.as_ref().unwrap().off);
        assert!(turns_on(&diff[0]));
        assert_eq!(row_change(&diff[0]).as_deref(), Some("Update Advancement Frames on the server and turn it on"));
        // Off there and on here: the join banner says it's off there, not
        // that the versions differ (the server doesn't load it at all).
        let c = join_check(&diff, &HashSet::new(), None, None);
        assert!(c.versions.is_empty(), "{c:?}");
        assert_eq!(c.off_there, ["Advancement Frames"]);
        let srv = Path::new("srv").join("mods");
        let ops = crate::sync::plan(&diff, Path::new("pack/mods"), &srv);
        assert!(
            matches!(&ops[..], [SyncOp::Copy { dst, .. }, SyncOp::Retire { path, .. }]
                if dst.ends_with("advancementframes-1.21-2.3.2-neoforge.jar") && path.ends_with("advancementframes-1.21-2.3.0-neoforge.jar.disabled")),
            "{ops:?}"
        );
        // The very file turned off there: turn it on, nothing to copy.
        let diff = diff_mods(&client, &[m("advancementframes-1.21-2.3.2-neoforge.jar", "2.3.2", true)]);
        assert_eq!(diff.len(), 1, "{diff:?}");
        assert_eq!(diff[0].action, DiffAction::EnableOnServer);
        assert_eq!(Group::of(&diff[0]), Group::TurnOn);
        assert!(Group::TurnOn.pickable());
        assert_eq!(row_label(&diff[0]), "Off on server");
        assert_eq!(row_change(&diff[0]).as_deref(), Some("Turn on Advancement Frames on the server"));
        let c = join_check(&diff, &HashSet::new(), None, None);
        assert_eq!(c.off_there, ["Advancement Frames"]);
        assert_eq!(c.count(), 1, "a mod on here and off on the server counts as differing");
        assert!(c.summary().contains("1 mod on here but turned off on the server"), "{}", c.summary());
        let ops = crate::sync::plan(&diff, Path::new("pack/mods"), &srv);
        assert!(matches!(&ops[..], [SyncOp::Enable { path }] if path.ends_with("advancementframes-1.21-2.3.2-neoforge.jar")), "{ops:?}");
        // Not there at all: added as before.
        let diff = diff_mods(&client, &[]);
        assert_eq!(diff[0].action, DiffAction::CopyToServer, "{diff:?}");
        assert!(diff[0].server.is_none());
    }

    /// FastValus again: a new upload keeps the file name and the version, so
    /// only the file itself tells. Server on or off, the pack's goes there.
    #[test]
    fn a_new_upload_under_the_same_name_reaches_the_server() {
        use crate::model::ModInfo;
        let m = |size: u64, off: bool| ModInfo {
            file_name: "fastvalus-neoforge-1.21.1-22.0.1.jar".into(),
            mod_id: "fastvalus".into(),
            mod_name: "FastValus".into(),
            version: "22.0.1".into(),
            side: "both".into(),
            file_size: size,
            off,
            ..Default::default()
        };
        let srv = Path::new("srv").join("mods");
        let plan = |d: &[DiffEntry]| crate::sync::plan(d, Path::new("pack/mods"), &srv);
        let diff = diff_mods(&[m(20, false)], &[m(10, false)]);
        assert_eq!(Group::of(&diff[0]), Group::Update, "{diff:?}");
        assert!(explain(&diff[0]).contains("same version"), "{}", explain(&diff[0]));
        assert!(matches!(&plan(&diff)[..], [SyncOp::Copy { .. }]));
        // The server's old one turned off: the new file replaces it, on,
        // rather than the old one being turned back on.
        let diff = diff_mods(&[m(20, false)], &[m(10, true)]);
        assert_eq!(Group::of(&diff[0]), Group::Update, "{diff:?}");
        assert!(turns_on(&diff[0]));
        assert!(matches!(&plan(&diff)[..], [SyncOp::Copy { .. }, SyncOp::Retire { path, .. }] if path.ends_with("fastvalus-neoforge-1.21.1-22.0.1.jar.disabled")));
        // The very same file there, off: only turned on.
        assert_eq!(diff_mods(&[m(20, false)], &[m(20, true)])[0].action, DiffAction::EnableOnServer);
    }

    /// The whole sync on throwaway folders: what the server's mods folder
    /// holds after it, for a mod that is off on the server (the pack has it
    /// on, or off too), one that is on, one that is new, and one the server
    /// has but the pack dropped.
    #[test]
    fn a_sync_leaves_one_file_per_mod_and_keeps_it_off_or_on() {
        let root = std::env::temp_dir().join(format!("hopper-test-offsync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let pack = Instance { name: "P".into(), root: root.join("pack"), ..Default::default() };
        let server = ServerInfo {
            name: "S".into(),
            root: root.join("srv"),
            manager: crate::server::Manager::Unknown,
            properties: Default::default(),
            loader: None,
            java: None,
            max_memory: None,
            remote: None,
        };
        for d in [pack.mods_dir(), server.mods_dir()] {
            std::fs::create_dir_all(d).unwrap();
        }
        let (cm, sm) = (pack.mods_dir(), server.mods_dir());
        // armor: off on the server, newer and on in the pack.
        jar(&sm.join("armor-1.0.jar.disabled"), "armor", "1.0", 10);
        jar(&cm.join("armor-2.0.jar"), "armor", "2.0", 20);
        // frames: off on the server and off in the pack, a newer file there.
        jar(&sm.join("frames-1.0.jar.disabled"), "frames", "1.0", 10);
        jar(&cm.join("frames-2.0.jar.disabled"), "frames", "2.0", 20);
        // lib: on both sides, a newer file in the pack.
        jar(&sm.join("lib-1.0.jar"), "lib", "1.0", 10);
        jar(&cm.join("lib-2.0.jar"), "lib", "2.0", 20);
        // fresh: only in the pack.
        jar(&cm.join("fresh-1.0.jar"), "fresh", "1.0", 10);
        // magic: the same file, off on the server and turned on in the pack
        // (TNP-LL8, 2026-11-11: Mekanism Magic).
        jar(&sm.join("magic-1.0.jar.disabled"), "magic", "1.0", 10);
        jar(&cm.join("magic-1.0.jar"), "magic", "1.0", 10);
        // yours: only on the server, not in the pack: not part of a push.
        jar(&sm.join("yours-1.0.jar"), "yours", "1.0", 10);

        let (client, _) = client_mods(&pack, &HashSet::new()).unwrap();
        let theirs = mods_with_off(&sm).unwrap();
        let diff = diff_mods(&client, &theirs);
        let magic = diff.iter().find(|d| d.client.as_ref().is_some_and(|c| c.file_name == "magic-1.0.jar")).unwrap();
        assert_eq!(Group::of(magic), Group::TurnOn);
        let rows: Vec<DiffEntry> = diff.into_iter().filter(|d| Group::of(d).pickable() && d.client.is_some()).collect();
        assert_eq!(rows.len(), 5, "{rows:?}");
        let ops = push(&rows, &pack, &server);
        let results = crate::sync::execute_local(ops, &server.root);
        assert!(results.iter().all(|r| r.ok), "{results:?}");

        let mut files: Vec<String> = std::fs::read_dir(&sm).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        files.sort();
        assert_eq!(
            files,
            ["armor-2.0.jar", "frames-2.0.jar.disabled", "fresh-1.0.jar", "lib-2.0.jar", "magic-1.0.jar", "yours-1.0.jar"],
            "one file per mod, each on or off as in the pack"
        );
        // The old files are in the server's backups, so History can undo it.
        let backups = std::fs::read_dir(server.root.join(crate::sync::BACKUP_DIR)).map(|d| d.count()).unwrap_or(0);
        assert!(backups > 0);
        // And a second look finds nothing left to do for them.
        let again = diff_mods(&client_mods(&pack, &HashSet::new()).unwrap().0, &mods_with_off(&sm).unwrap());
        assert!(again.iter().all(|d| d.client.is_none() || matches!(d.status, DiffStatus::Same | DiffStatus::OnlyClient) && d.action == DiffAction::Skip), "{again:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    fn inst(n: &str) -> Instance {
        Instance {
            name: n.into(),
            ..Default::default()
        }
    }

    #[test]
    fn guesses_pairings_by_shared_words() {
        let list = vec![inst("All the Mods 10"), inst("TNP Limitless 8"), inst("Craft to Exile 2")];
        assert_eq!(guess_pairing("ATM10 - All Mods", &list).unwrap().name, "All the Mods 10");
        assert_eq!(guess_pairing("tnp-limitless", &list).unwrap().name, "TNP Limitless 8");
        assert!(guess_pairing("vanilla", &list).is_none());
    }

    fn srv(name: &str, root: &str) -> ServerInfo {
        ServerInfo {
            name: name.into(),
            root: root.into(),
            manager: crate::server::Manager::Unknown,
            properties: Default::default(),
            loader: None,
            java: None,
            max_memory: None,
            remote: None,
        }
    }

    fn inst_at(n: &str, root: &str) -> Instance {
        Instance { name: n.into(), root: root.into(), ..Default::default() }
    }

    fn map(v: &[(&str, &str)]) -> HashMap<String, String> {
        v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn one_pack_runs_on_several_servers_in_list_order() {
        let insts = vec![inst_at("All the Mods 10 - ATM10", "I/atm10"), inst_at("Other", "I/other")];
        let servers = vec![srv("DrunkGamblers", "S/dg-local"), srv("Lobby", "S/lobby"), srv("dg", "hopperd:vm/dg")];
        // The settings format is unchanged: server -> pack, so two servers name one pack.
        let p = map(&[("S/dg-local", "I/atm10"), ("hopperd:vm/dg", "I/atm10"), ("S/lobby", "I/other")]);
        let names: Vec<&str> = servers_of(&p, &servers, &insts, Path::new("I/atm10")).iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["DrunkGamblers", "dg"]);
        assert_eq!(servers_of(&p, &servers, &insts, Path::new("I/other")).len(), 1);
        assert!(servers_of(&p, &servers, &insts, Path::new("I/none")).is_empty());
        // A name guess is only an offer, never a pairing.
        let guessed = vec![srv("ATM10 survival", "S/guess")];
        assert!(servers_of(&HashMap::new(), &guessed, &insts, Path::new("I/atm10")).is_empty(), "a name alike is no pairing");
    }

    #[test]
    fn the_shown_server_is_the_picked_one_while_it_is_paired() {
        let (a, b) = (srv("A", "S/a"), srv("B", "S/b"));
        let list = vec![&a, &b];
        assert_eq!(shown_server(&list, None).unwrap().name, "A");
        assert_eq!(shown_server(&list, Some("S/b")).unwrap().name, "B");
        // Picked, then unpaired or deleted: back to the first.
        assert_eq!(shown_server(&list, Some("S/gone")).unwrap().name, "A");
        assert!(shown_server(&[], Some("S/a")).is_none());
    }

    #[test]
    fn unpairing_stops_the_name_guess_and_drops_the_pick() {
        let insts = vec![inst_at("All the Mods 10", "I/atm10")];
        let s = srv("All the Mods 10 server", "S/atm");
        let mut p = HashMap::new();
        let mut shown = HashMap::new();
        assert!(paired(&p, &s, &insts).is_none(), "a name alike is no pairing");
        assert_eq!(suggested(&p, &s, &insts).map(|i| i.name.as_str()), Some("All the Mods 10"));
        pair(&mut p, &mut shown, &s.root, Path::new("I/atm10"));
        assert_eq!(shown.get("I/atm10").map(String::as_str), Some("S/atm"));
        unpair(&mut p, &mut shown, &s.root);
        assert!(paired(&p, &s, &insts).is_none());
        assert!(suggested(&p, &s, &insts).is_none(), "an unpaired server isn't offered again");
        assert!(shown.is_empty());
        // Pairing again works.
        pair(&mut p, &mut shown, &s.root, Path::new("I/atm10"));
        assert!(paired(&p, &s, &insts).is_some());
        assert!(suggested(&p, &s, &insts).is_none(), "nothing to offer once paired");
    }

    #[test]
    fn a_library_wrongly_tagged_client_still_goes_with_the_mod_that_needs_it() {
        use std::io::Write;
        let tmp = tempfile::tempdir().unwrap();
        for (id, toml) in [("user", "[[dependencies.user]]\nmodId=\"lib\"\ntype=\"required\"\n"), ("lib", ""), ("shade", "")] {
            let mut z = zip::ZipWriter::new(std::fs::File::create(tmp.path().join(format!("{id}.jar"))).unwrap());
            z.start_file("META-INF/neoforge.mods.toml", zip::write::SimpleFileOptions::default()).unwrap();
            write!(z, "modLoader=\"javafml\"\n[[mods]]\nmodId=\"{id}\"\nversion=\"1.0\"\n{toml}").unwrap();
            z.finish().unwrap();
        }
        let mut mods: Vec<ModInfo> = ["user", "lib", "shade"]
            .map(|id| ModInfo { file_name: format!("{id}.jar"), ..Default::default() })
            .into();
        let tagged: HashSet<String> = ["lib.jar".to_string(), "shade.jar".to_string()].into();
        for m in mods.iter_mut().filter(|m| tagged.contains(&m.file_name)) {
            m.side = "client".into();
            m.wont_sync = Some("Tagged client-only on CurseForge".into());
        }
        keep_needed(&mut mods, tmp.path(), &tagged);
        assert_eq!((mods[1].wont_sync.as_deref(), mods[1].side.as_str()), (None, "both"));
        assert_eq!((mods[2].wont_sync.is_some(), mods[2].side.as_str()), (true, "client"), "nothing needs it");
    }

    /// The whole way, from the mods folder: added mods whose CurseForge file
    /// is tagged client get their side while they're looked up.
    #[test]
    fn a_needed_library_a_site_tags_client_is_synced_from_the_folder() {
        use std::io::Write;
        let tmp = tempfile::tempdir().unwrap();
        let mut pack = inst_at("Pack", "");
        pack.root = tmp.path().to_path_buf();
        std::fs::create_dir_all(pack.mods_dir()).unwrap();
        let needs = |ids: &[&str]| ids.iter().map(|d| format!("[[dependencies.user]]\nmodId=\"{d}\"\ntype=\"required\"\n")).collect::<String>();
        let client_jar = "[[dependencies.jarclient]]\nmodId=\"minecraft\"\ntype=\"required\"\nside=\"CLIENT\"\n".to_string();
        for (i, (id, file, env, toml)) in [
            ("user", "user.jar", "both", needs(&["lib", "jarclient", "offlib", "neverlib"])),
            ("lib", "lib.jar", "client", String::new()),
            ("shade", "shade.jar", "client", String::new()),
            ("jarclient", "jarclient.jar", "client", client_jar),
            ("offlib", "offlib.jar.disabled", "client", String::new()),
            ("neverlib", "neverlib.jar", "client", String::new()),
        ]
        .into_iter()
        .enumerate()
        {
            let mut z = zip::ZipWriter::new(std::fs::File::create(pack.mods_dir().join(file)).unwrap());
            z.start_file("META-INF/neoforge.mods.toml", zip::write::SimpleFileOptions::default()).unwrap();
            write!(z, "modLoader=\"javafml\"\n[[mods]]\nmodId=\"{id}\"\nversion=\"1.0\"\n{toml}").unwrap();
            z.finish().unwrap();
            pack.addons.push(crate::instances::Addon {
                project_id: 9_400_001 + i as u64,
                file_name: file.trim_end_matches(".disabled").into(),
                name: id.into(),
                env: env.into(),
                enabled: !file.ends_with(".disabled"),
                class_id: crate::cf::CLASS_MODS,
                ..Default::default()
            });
        }
        let (mods, _) = client_mods(&pack, &HashSet::new()).unwrap();
        let diff = crate::server_update::sync_diff(&mods, &[], &HashSet::from(["neverlib".to_string()]));
        let mut sent: Vec<&str> = diff.iter().filter(|d| d.action == DiffAction::CopyToServer).filter_map(|d| Some(d.client.as_ref()?.file_name.as_str())).collect();
        sent.sort();
        // Not the one nothing needs, the one whose jar says client, the one
        // turned off, or the one on "Never sync".
        assert_eq!(sent, ["lib.jar", "user.jar"], "{mods:?}");
    }

    #[test]
    fn a_mod_tagged_client_only_is_kept_off_not_added() {
        let mut pack = inst_at("Pack", "I/pack");
        pack.addons = [(1, "shade.jar", "client"), (2, "mine.jar", "client"), (3, "ore.jar", "both")]
            .map(|(id, file, env)| crate::instances::Addon { project_id: id, file_name: file.into(), env: env.into(), from_pack: true, ..Default::default() })
            .into();
        // The scan and the server pack left the side open.
        let mut mods: Vec<ModInfo> = pack.addons.iter().map(|a| ModInfo { file_name: a.file_name.clone(), ..Default::default() }).collect();
        settle_sides(&mut mods, &pack, &HashSet::from([2]));
        let diff = diff_mods(&mods, &[]);
        let group = |file: &str| Group::of(diff.iter().find(|d| d.client.as_ref().is_some_and(|c| c.file_name == file)).unwrap());
        assert_eq!(group("shade.jar"), Group::KeptOff);
        assert_eq!(mods[0].side, "client");
        assert_eq!(group("mine.jar"), Group::Add, "the player said to sync it anyway");
        assert_eq!(group("ore.jar"), Group::Add);
    }

    #[test]
    fn deleted_servers_and_instances_take_their_pairings_with_them() {
        let mut p = map(&[("S/a", "I/x"), ("S/b", "I/x"), ("S/c", "I/y")]);
        let mut shown = map(&[("I/x", "S/b"), ("I/y", "S/c")]);
        forget_server(&mut p, &mut shown, Path::new("S/b"));
        assert_eq!(p, map(&[("S/a", "I/x"), ("S/c", "I/y")]));
        assert_eq!(shown, map(&[("I/y", "S/c")]));
        forget_instance(&mut p, &mut shown, Path::new("I/y"));
        assert_eq!(p, map(&[("S/a", "I/x")]));
        assert!(shown.is_empty());
    }

    #[test]
    fn old_settings_with_one_map_still_read() {
        // Saved before "shown_server" existed: pairings load, the pick is empty.
        let s: crate::settings::Settings = serde_json::from_str(r#"{"pairings":{"S/a":"I/x","S/b":"I/x"}}"#).unwrap();
        assert_eq!(s.pairings.len(), 2);
        assert!(s.shown_server.is_empty());
    }

    fn entry(status: DiffStatus, side: &str, from_pack: bool) -> DiffEntry {
        let m = ModInfo {
            file_name: "a.jar".into(),
            mod_id: "a".into(),
            mod_name: "A".into(),
            side: side.into(),
            from_pack,
            ..Default::default()
        };
        DiffEntry {
            mod_name: "A".into(),
            client: (status != DiffStatus::OnlyServer).then(|| m.clone()),
            server: (status != DiffStatus::OnlyClient).then_some(m),
            status,
            action: DiffAction::Skip,
            skip_reason: None,
        }
    }

    #[test]
    fn filters_combine() {
        let none = HashSet::new();
        let d = entry(DiffStatus::OnlyClient, "client", false);
        let mut f = Filters::default();
        assert!(f.passes(&d, &none));
        f.status = StatusFilter::Server;
        assert!(!f.passes(&d, &none));
        f.status = StatusFilter::Client;
        f.source = SourceFilter::Pack;
        assert!(!f.passes(&d, &none));
        f.source = SourceFilter::Added;
        f.env = EnvFilter::Client;
        assert!(f.passes(&d, &none));
        let black: HashSet<String> = ["a".to_string()].into();
        assert!(!f.passes(&d, &black));
    }

    #[test]
    fn groups_say_what_happens_on_the_server() {
        assert_eq!(Group::of(&entry(DiffStatus::OnlyClient, "both", false)), Group::Add);
        let mut kept = entry(DiffStatus::OnlyClient, "client", false);
        kept.skip_reason = Some("Client-only".into());
        assert_eq!(Group::of(&kept), Group::KeptOff);
        // Already on the server: a won't-sync claim doesn't move it.
        let mut on = entry(DiffStatus::Same, "both", true);
        on.client.as_mut().unwrap().wont_sync = Some("left out".into());
        assert_eq!(Group::of(&on), Group::InSync);
        assert_eq!(Group::of(&entry(DiffStatus::ServerNewer, "both", false)), Group::Update);
        assert_eq!(Group::of(&entry(DiffStatus::ServerStale, "both", false)), Group::ServerOnly);
        assert!(Group::Add.pickable() && !Group::KeptOff.pickable());
    }

    #[test]
    fn only_downgrade_sends_an_older_version() {
        let d = entry(DiffStatus::ServerNewer, "both", false);
        let server = ServerInfo {
            name: "S".into(),
            root: "S".into(),
            manager: crate::server::Manager::Unknown,
            properties: Default::default(),
            loader: None,
            java: None,
            max_memory: None,
            remote: None,
        };
        let i = inst("I");
        assert!(newer_there(&d));
        assert!(apply_ops(std::slice::from_ref(&d), &i, &server).is_empty());
        assert!(!chip_ops(RowAct::Push, &d, &i, &server).up.is_empty());
        assert_eq!(mod_acts(&d), vec![ModAct::Pull, ModAct::Push, ModAct::RemoveFromServer]);
        // A whole sync leaves it too.
        let none = HashSet::new();
        assert!(crate::server_update::removals(std::slice::from_ref(&d), &none).is_empty());
        let old = ModInfo { file_name: "a-1.jar".into(), mod_id: "a".into(), version: "1.0".into(), side: "both".into(), ..Default::default() };
        let new = ModInfo { file_name: "a-2.jar".into(), version: "2.0".into(), ..old.clone() };
        let diff = crate::server_update::sync_diff(std::slice::from_ref(&old), std::slice::from_ref(&new), &none);
        assert!(crate::sync::plan(&diff, Path::new("pack"), Path::new("srv")).is_empty(), "{diff:?}");
        // A turned-off copy isn't what runs there.
        let mut off = d.clone();
        off.server.as_mut().unwrap().off = true;
        assert!(!newer_there(&off));
    }

    #[test]
    fn mod_actions_follow_status() {
        use ModAct::*;
        assert_eq!(mod_acts(&entry(DiffStatus::OnlyClient, "both", false)), vec![Push]);
        assert_eq!(
            mod_acts(&entry(DiffStatus::ClientNewer, "both", false)),
            vec![Push, RemoveFromServer]
        );
        assert_eq!(mod_acts(&entry(DiffStatus::Same, "both", false)), vec![RemoveFromServer]);
        let server = ServerInfo {
            name: "S".into(),
            root: "S".into(),
            manager: crate::server::Manager::Unknown,
            properties: Default::default(),
            loader: None,
            java: None,
            max_memory: None,
            remote: None,
        };
        let ops = mod_ops(RemoveFromServer, &entry(DiffStatus::Same, "both", false), &inst("I"), &server);
        assert!(matches!(&ops.up[..], [SyncOp::Delete { path }] if path.ends_with("a.jar")));
        assert!(ops.down.is_empty());
    }

    #[test]
    fn pull_takes_the_servers_build() {
        let server = ServerInfo {
            name: "S".into(),
            root: "S".into(),
            manager: crate::server::Manager::Unknown,
            properties: Default::default(),
            loader: None,
            java: None,
            max_memory: None,
            remote: None,
        };
        let mut d = entry(DiffStatus::ServerNewer, "both", false);
        d.server.as_mut().unwrap().file_name = "a-2.jar".into();
        let ops = pull(std::slice::from_ref(&d), &inst("I"), &server);
        assert!(matches!(&ops[..], [
            SyncOp::Copy { src, dst },
            SyncOp::Retire { path, .. },
        ] if path.ends_with("mods/a.jar") && src.ends_with("S/mods/a-2.jar") && dst.ends_with("mods/a-2.jar")));
        // Same name: overwritten in place, nothing deleted.
        let same = entry(DiffStatus::ClientNewer, "both", false);
        assert!(matches!(&pull(&[same], &inst("I"), &server)[..], [SyncOp::Copy { .. }]));
        assert!(pull(&[entry(DiffStatus::Same, "both", false)], &inst("I"), &server).is_empty());
    }

    #[test]
    fn row_actions_follow_status() {
        assert_eq!(row_action(DiffStatus::OnlyServer), Some(RowAct::Pull));
        assert_eq!(row_action(DiffStatus::ServerStale), Some(RowAct::Remove));
        assert_eq!(row_action(DiffStatus::Same), None);
    }

    #[test]
    fn sync_label_says_what_it_does() {
        assert_eq!(sync_label(0, 0), None);
        assert_eq!(sync_label(0, 2).as_deref(), Some("Remove 2 from server"));
        assert_eq!(sync_label(3, 0).as_deref(), Some("Sync 3 mods"));
        assert_eq!(sync_label(3, 2).as_deref(), Some("Sync 5 mods"));
    }

    #[test]
    fn short_version_drops_loader_and_game() {
        let s = |v| super::short_version(v, "1.21.1");
        assert_eq!(s("1.21.1-2.0.2"), "2.0.2");
        assert_eq!(s("1.14-neoforge"), "1.14");
        assert_eq!(s("5.29.0+mc1.21.1"), "5.29.0");
        assert_eq!(s("2101.1.17"), "2101.1.17");
        assert_eq!(s("1.0.0-beta.2"), "1.0.0-beta.2");
        assert_eq!(s("1.21.1"), "1.21.1");
    }

    #[test]
    fn sync_help_names_only_present_actions() {
        let k = ".hopper-backups";
        assert_eq!(sync_help(0, 0, 2, k), "Removes 2 jars the server no longer needs. They are kept in .hopper-backups.");
        assert_eq!(sync_help(3, 0, 0, k), "Copies 3 new jars to the server.");
        assert_eq!(sync_help(3, 1, 0, k), "Copies 3 new and 1 updated jars to the server. Replaced jars are kept in .hopper-backups.");
        // A disabled client mod (still on on the server) and a client/server
        // version mismatch on a "both" mod both need syncing and both show in
        // join_check.
        assert_eq!(sync_help(1, 0, 1, k), "Copies 1 new jar to the server and removes 1 it no longer needs. Replaced and removed jars are kept in .hopper-backups.");
    }

    #[test]
    fn disabled_client_mod_and_version_mismatch_both_need_sync() {
        use crate::model::ModInfo;
        let m = |id: &str, name: &str, file: &str, ver: &str, off: bool| ModInfo {
            mod_id: id.into(),
            mod_name: name.into(),
            file_name: file.into(),
            version: ver.into(),
            side: "both".into(),
            file_size: 1000,
            off,
            wont_sync: off.then(|| TURNED_OFF.into()),
            ..Default::default()
        };
        let client = [
            m("distanthorizons", "Distant Horizons", "DistantHorizons-3.4.0-a-1.21.1-fabric-neoforge.jar", "3.4.0-a", false),
            m("somemod", "Some Mod", "somemod-1.0.jar", "1.0", true),
        ];
        let server = [
            m("distanthorizons", "Distant Horizons", "DistantHorizons-3.3.3-a-1.21.1-fabric-neoforge.jar", "3.3.3-a", false),
            m("somemod", "Some Mod", "somemod-1.0.jar", "1.0", false),
        ];
        let diff = diff_mods(&client, &server);
        let groups: Vec<Group> = diff.iter().map(Group::of).collect();
        assert!(groups.contains(&Group::Update), "version mismatch must be Group::Update: {diff:?}");
        assert!(groups.contains(&Group::TurnOff), "disabled client mod must be Group::TurnOff: {diff:?}");
        assert!(diff.iter().all(|d| Group::of(d).pickable()));
        let check = join_check(&diff, &HashSet::new(), None, None);
        assert_eq!(check.versions, vec![("Distant Horizons".into(), "3.4.0-a".into(), "3.3.3-a".into())]);
        assert_eq!(check.off_here, vec!["Some Mod".to_string()]);
        assert_eq!(check.count(), 2);
        assert!(!check.is_empty());
    }

    #[test]
    fn rescan_on_store_change_ignores_echo_but_not_pack_or_explicit_server_edits() {
        // Pure server echo within the echo window: ignored.
        assert_eq!(rescan_on_store_change(true, false, false, false, false, true), (false, false, false));
        // A pack change (mod disabled, loose jar changed, sync_anyway toggled)
        // bypasses the echo window.
        assert_eq!(rescan_on_store_change(true, true, false, false, false, true), (true, false, false));
        // An explicit server mod edit from another view (e.g. removing a mod on
        // the server's Mods tab) also bypasses the echo window.
        assert_eq!(rescan_on_store_change(true, false, true, false, false, true), (true, false, false));
        // Outside the echo window, any server change rescans.
        assert_eq!(rescan_on_store_change(true, false, false, false, false, false), (true, false, false));
        // Mid-sync changes are held and run once syncing ends.
        assert_eq!(rescan_on_store_change(true, false, false, true, false, false), (false, true, false));
        assert_eq!(rescan_on_store_change(false, false, false, false, true, false), (true, false, true));
    }

    #[test]
    fn plan_auto_rescan_coalesces_in_flight_and_respects_cooldown() {
        assert_eq!(plan_auto_rescan(false, false), AutoRescan::Debounce);
        assert_eq!(plan_auto_rescan(true, false), AutoRescan::DeferPending);
        assert_eq!(plan_auto_rescan(false, true), AutoRescan::SkipSlowed);
        assert_eq!(plan_auto_rescan(true, true), AutoRescan::SkipSlowed);
    }
}
