//! A server's mods, managed like an instance's: Hopper keeps a `hopper.json`
//! in the server folder (as in an instance), so identifying jars, searching,
//! installing with dependencies, turning mods on and off, removing and
//! updating all use hopper-core's instance code.
//!
//! Pack mods stay with the pack: jars that were there when the server was
//! first identified (on a server made from a server pack) are marked as the
//! pack's: Update all and the update count are for mods added on top, and
//! a pack mod updates only when the owner asks for that one mod (the
//! server then differs from players' copies until the pack catches up).

use crate::api::{ApiResult, bad, blocking, not_found, require};
use crate::servers::Entry;
use crate::App;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Method};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use hopper_core::cf;
use hopper_core::instances::{Addon, Instance};
use hopper_core::modpack::PackMods;
use hopper_core::{install, modrinth};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

/// Mod ids go to the browser as strings: Modrinth ids are mapped to 64-bit
/// numbers, which JavaScript rounds (it's exact only up to 2^53).
fn id_str(id: u64) -> String {
    id.to_string()
}

/// Takes a mod id as a string or a number.
fn de_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Id {
        N(u64),
        S(String),
    }
    match Id::deserialize(d)? {
        Id::N(n) => Ok(n),
        Id::S(s) => s.trim().parse().map_err(serde::de::Error::custom),
    }
}

fn de_ids<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<u64>, D::Error> {
    #[derive(Deserialize)]
    struct W(#[serde(deserialize_with = "de_id")] u64);
    Ok(Vec::<W>::deserialize(d)?.into_iter().map(|w| w.0).collect())
}

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/v1/servers/{id}/mods/list", get(list))
        .route("/api/v1/servers/{id}/mods/restart-changes", get(restart_changes))
        .route("/api/v1/servers/{id}/mods/meta", put(set_meta))
        .route("/api/v1/servers/{id}/mods/identify", post(identify))
        .route("/api/v1/servers/{id}/mods/records", put(put_records))
        .route("/api/v1/servers/{id}/mods/toggle", post(toggle))
        .route("/api/v1/servers/{id}/mods/remove", post(remove))
        .route("/api/v1/servers/{id}/mods/search", get(search))
        .route("/api/v1/servers/{id}/mods/install", post(install_mod))
        .route("/api/v1/servers/{id}/mods/install-needed", post(install_needed))
        .route("/api/v1/servers/{id}/mods/for-ids", get(for_ids))
        .route("/api/v1/servers/{id}/mods/updates", get(updates))
        .route("/api/v1/servers/{id}/mods/update", post(update))
        .route("/api/v1/settings/curseforge", get(cf_key_status).put(set_cf_key))
}

pub(crate) fn entry(app: &App, headers: &HeaderMap, method: &Method, id: &str) -> ApiResult<Arc<Entry>> {
    require(app, headers, method)?;
    app.servers.get(id).ok_or_else(|| not_found("server"))
}

/// Who History names on what this request changes: the signed-in panel
/// user, "Owner", or a paired desktop ("Hopper on FOX", the name it paired
/// with) when the panel has people besides the owner; "You" when it's only
/// ever the owner. It only reads who is asking; access is checked as before.
pub(crate) fn changer(app: &App, headers: &HeaderMap, method: &Method) -> hopper_core::actor::Who {
    use crate::auth::Who as By;
    // A change a main asked for always names who on which main.
    if let Some(By::Main { main, user, .. }) = crate::relay::relayed() {
        let main = if main.is_empty() { "the main".to_string() } else { main };
        return hopper_core::actor::Who::panel(&format!("{user} via {main}"));
    }
    if !names_people(app) {
        return hopper_core::actor::Who::you();
    }
    match require(app, headers, method) {
        Ok(By::User { name, .. } | By::Device { name, .. } | By::Token { name, .. }) => hopper_core::actor::Who::panel(&name),
        Ok(By::Owner) => hopper_core::actor::Who::panel("Owner"),
        Ok(By::Main { user, .. }) => hopper_core::actor::Who::panel(&user),
        Err(_) => hopper_core::actor::Who::you(),
    }
}

/// Whether more than the owner can change this panel's servers (users or
/// paired desktops), so History names who did what.
pub(crate) fn names_people(app: &App) -> bool {
    !app.auth.users().is_empty() || !app.auth.devices().is_empty()
}

/// The server as an instance, made the first time.
/// Mod files are picked by Minecraft version; without one the newest file
/// would be picked, whatever version it's for.
fn known_version(inst: &Instance) -> anyhow::Result<()> {
    anyhow::ensure!(
        !inst.game_version.is_empty(),
        "Hopper doesn't know this server's Minecraft version yet. Start it once, or set the version in the Mods tab."
    );
    Ok(())
}

/// The server as an instance (for the other mod routes).
/// A mod icon the browser can show: web links as they are; a logo read
/// from a jar (a file in Hopper's cache) inline, so it needs no route.
pub(crate) fn icon_url(icon: &str) -> String {
    use base64::Engine;
    if icon.is_empty() || icon.starts_with("http") || !hopper_core::sources::looks::is_jar_logo(icon) {
        return if icon.starts_with("http") { icon.to_string() } else { String::new() };
    }
    match std::fs::read(icon) {
        Ok(b) => format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(b)),
        Err(_) => String::new(),
    }
}

pub(crate) fn instance_of(e: &Entry) -> anyhow::Result<Instance> {
    instance(e)
}

/// Each server's last update check: when (unix seconds) and the offers.
/// Kept in the data folder too, so a restart doesn't mean a new check (it
/// takes a while on a big pack).
type Checks = HashMap<String, (u64, Vec<Value>)>;
static UPDATES: std::sync::Mutex<Option<Checks>> = std::sync::Mutex::new(None);
/// Per server, the newer betas found by the last check. Kept apart from the
/// offers: nothing that installs updates may take one.
static BETAS: std::sync::Mutex<Option<HashMap<String, Vec<Value>>>> = std::sync::Mutex::new(None);

/// Whether a check of this server has run since hopperd started: the cached
/// offers outlive a restart, the betas found beside them do not.
fn betas_known(id: &str) -> bool {
    BETAS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|m| m.contains_key(id))
}

fn betas_of(id: &str) -> Vec<Value> {
    BETAS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(id)).cloned().unwrap_or_default()
}

static UPDATES_FILE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
const UPDATES_FOR: u64 = 6 * 3600;

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Where the checks are saved; set once at start.
pub fn keep_updates_in(data_dir: &std::path::Path) {
    let _ = UPDATES_FILE.set(data_dir.join("update-checks.json"));
}

fn checks() -> std::sync::MutexGuard<'static, Option<Checks>> {
    let mut g = UPDATES.lock().unwrap();
    if g.is_none() {
        *g = Some(
            UPDATES_FILE
                .get()
                .and_then(|f| std::fs::read(f).ok())
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default(),
        );
    }
    g
}

fn save_checks(m: &Checks) {
    if let Some(f) = UPDATES_FILE.get()
        && let Ok(b) = serde_json::to_vec(m)
    {
        let _ = std::fs::write(f, b);
    }
}

/// Drops a server's update check (after its mods changed).
pub(crate) fn forget_updates(id: &str) {
    let mut g = checks();
    if let Some(m) = g.as_mut()
        && m.remove(id).is_some()
    {
        save_checks(m);
    }
}

/// Drops the offers for these files from a server's update check (they were
/// removed, updated or switched), keeping the rest: a new check takes long
/// on a big pack.
pub(crate) fn drop_updates_for(id: &str, files: &[String]) {
    let mut g = checks();
    let Some(m) = g.as_mut() else { return };
    if let Some((_, v)) = m.get_mut(id) {
        v.retain(|u| {
            let f = u["from_file"].as_str().unwrap_or("");
            !files.iter().any(|x| x.trim_end_matches(".disabled").eq_ignore_ascii_case(f.trim_end_matches(".disabled")))
        });
        save_checks(m);
    }
}

/// A mod went to another file (rolled back, or switched to some other
/// version): its offer from the last check follows it while the new file
/// is still older than the offered one, so the update stays listed without
/// a new check. Updated to the offer or past it, the offer goes. A mod
/// rolled back from its newest file has an update no offer names yet, so
/// the last check is dropped and the next one asks the sites.
pub(crate) fn follow_switch(id: &str, old_file: &str, before: &[Addon], inst: &Instance) {
    let key = |f: &str| f.trim_end_matches(".disabled").to_lowercase();
    let mut g = checks();
    let Some(m) = g.as_mut() else { return };
    let Some((_, v)) = m.get_mut(id) else { return };
    let old = v.clone();
    v.retain_mut(|u| {
        if key(u["from_file"].as_str().unwrap_or("")) != key(old_file) {
            return true;
        }
        let pid = u["project_id"].as_str().and_then(|p| p.parse::<u64>().ok()).unwrap_or(0);
        let Some(a) = inst.addons.iter().find(|a| a.project_id == pid && !a.locked) else { return false };
        let file_id = u["file_id"].as_str().and_then(|f| f.parse::<u64>().ok()).unwrap_or(0);
        let to_file = u["file"].as_str().unwrap_or("").to_string();
        if a.file_name == to_file || !hopper_core::update_list::older_than(a, file_id, u["date"].as_str().unwrap_or("")) {
            return false;
        }
        // The version labels, read as the check reads them.
        let offer = install::Update {
            project_id: pid,
            name: a.name.clone(),
            from: a.file_name.clone(),
            file: cf::File { id: file_id, file_name: to_file, file_date: u["date"].as_str().unwrap_or("").to_string(), ..Default::default() },
        };
        let (from, to) = offer.versions();
        u["from_file"] = json!(a.file_name);
        u["from"] = json!(from);
        u["to"] = json!(to);
        true
    });
    let offers: Vec<install::Update> = v
        .iter()
        .filter_map(|u| {
            Some(install::Update {
                project_id: u["project_id"].as_str()?.parse().ok()?,
                name: String::new(),
                from: u["from_file"].as_str()?.to_string(),
                file: cf::File::default(),
            })
        })
        .collect();
    if hopper_core::update_list::rolled_back_unlisted(before, &inst.addons, Some(&offers)) {
        m.remove(id);
        save_checks(m);
    } else if *v != old {
        save_checks(m);
    }
}

/// The Versions view read a project's fresh file list: a newer file the last
/// check missed joins the server's list, so its row, the update count and
/// Update all name it (as desktop's `note_update`). True when the list changed.
pub(crate) fn note_offer(id: &str, inst: &Instance, project_id: u64, files: &[cf::File]) -> bool {
    let pid = id_str(project_id);
    // Only into a list there is: one made here would read as a finished
    // check that found nothing else.
    let Some(listed) = checks().as_ref().and_then(|m| m.get(id)).map(|(_, v)| {
        v.iter().find(|u| u["project_id"].as_str() == Some(pid.as_str())).map(|u| cf::File {
            id: u["file_id"].as_str().and_then(|f| f.parse().ok()).unwrap_or(0),
            file_date: u["date"].as_str().unwrap_or("").to_string(),
            ..Default::default()
        })
    }) else {
        return false;
    };
    let Some(new) = hopper_core::update_list::missed_offer(inst, project_id, files, listed.as_ref()) else { return false };
    let Some(a) = inst.addons.iter().find(|a| a.file_name == new.from) else { return false };
    if new.same_file() {
        return false;
    }
    // Built outside the lock: it may ask a site for a missing mod's name.
    let offer = offer_json(inst, a, &new, pack_mod(&PackMods::of(inst), a));
    let mut g = checks();
    let Some(m) = g.as_mut() else { return false };
    let Some((_, v)) = m.get_mut(id) else { return false };
    v.retain(|u| u["project_id"].as_str() != Some(pid.as_str()));
    v.push(offer);
    save_checks(m);
    true
}

/// Adds to a new check's offers what the last list had and the check lacks:
/// a stale cached copy of a project hides a fresh file, so what an earlier
/// check (or [`note_offer`]) found stays listed until installed, and the
/// newer of two offers wins (as desktop does).
fn keep_found(inst: &Instance, new: &mut Vec<Value>, last: &[Value]) {
    let jar = |f: &str| f.trim_end_matches(".disabled").to_lowercase();
    for old in last {
        let (Some(pid), Some(from)) = (old["project_id"].as_str(), old["from_file"].as_str()) else { continue };
        let Some(a) = inst.addons.iter().find(|a| !a.locked && id_str(a.project_id) == pid && jar(&a.file_name) == jar(from)) else { continue };
        let have = hopper_core::file_age::Age::of_addon(a);
        let age = |u: &Value| have.offer_like(u["file_id"].as_str().and_then(|f| f.parse().ok()).unwrap_or(0), u["date"].as_str().unwrap_or(""));
        if !age(old).newer_than(&have) {
            continue;
        }
        match new.iter_mut().find(|n| n["project_id"].as_str() == Some(pid)) {
            Some(n) if age(old).newer_than(&age(n)) => *n = old.clone(),
            Some(_) => {}
            None => new.push(old.clone()),
        }
    }
}

fn keep_updates(id: &str, v: Vec<Value>) {
    let mut g = checks();
    let m = g.get_or_insert_with(HashMap::new);
    m.insert(id.to_string(), (now_secs(), v));
    save_checks(m);
}

/// Projects with an archived installed file, by server, as the last check
/// found them (memory only: an old answer is looked up again).
fn archived_cache() -> std::sync::MutexGuard<'static, HashMap<String, (u64, Vec<String>)>> {
    static C: std::sync::OnceLock<std::sync::Mutex<HashMap<String, (u64, Vec<String>)>>> = std::sync::OnceLock::new();
    C.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// The project ids (as strings) whose installed file the author archived.
fn archived_ids(inst: &Instance) -> Vec<String> {
    match install::archived_projects(inst) {
        Ok(set) => {
            let mut v: Vec<u64> = set.into_iter().collect();
            v.sort_unstable();
            v.into_iter().map(id_str).collect()
        }
        Err(e) => {
            log::warn!("archived files of {}: {e:#}", inst.name);
            Vec::new()
        }
    }
}

pub(crate) fn cached_updates(id: &str) -> Option<Vec<Value>> {
    let g = checks();
    let (at, v) = g.as_ref()?.get(id)?;
    (now_secs().saturating_sub(*at) < UPDATES_FOR).then(|| v.clone())
}

pub(crate) fn instance(e: &Entry) -> anyhow::Result<Instance> {
    let (i, healed) = hopper_core::server_mods::load(&e.root, &e.name, &e.server.tracker().version)?;
    if healed {
        forget_updates(&e.id);
    }
    Ok(i)
}

/// What changed since the server started, for its "Restart to load" chip:
/// one row per mod or pack. Asked when the chip's popover opens, not with
/// the server list, because it reads History to name who.
async fn restart_changes(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    // Not "by you": the page's own user did that.
    let me = changer(&app, &headers, &method).name;
    let rows = blocking(move || Ok(e.server.changes_since_start())).await?;
    let rows: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "kind": r.kind.label(), "name": r.name, "file": r.file, "icon": icon_url(&r.icon),
                "project_id": id_str(r.project), "from": r.from, "to": r.to,
                "by": r.by.filter(|n| *n != me),
            })
        })
        .collect();
    Ok(Json(json!({ "rows": rows })))
}

fn side_label(env: &str) -> &str {
    match env {
        "client" => "client",
        "server" => "server",
        "both" => "both",
        _ => "",
    }
}

async fn list(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let v = blocking(move || {
        let inst = instance(&e)?;
        let dir = inst.mods_dir();
        // The last update check's results, by project id.
        // By the file each offer is for: a mod in twice (an old jar kept
        // off beside the new one) gets it on the right row only.
        let ups: HashMap<String, Value> = cached_updates(&e.id)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|u| Some((u["from_file"].as_str()?.trim_end_matches(".disabled").to_lowercase(), u)))
            .collect();
        // What the jars say about themselves (name, version, side).
        let scanned: HashMap<String, hopper_core::model::ModInfo> = if dir.is_dir() {
            hopper_core::scan::scan_folder(&dir)?.into_iter().map(|m| (m.file_name.to_lowercase(), m)).collect()
        } else {
            HashMap::new()
        };
        let (cats, cats_pending) = crate::mods_table::categories(&inst);
        // Where untagged mods run, from Modrinth: asked in the background,
        // the list asks again while it runs.
        let sides_pending = hopper_core::modsides::look_up_in_background(&inst);
        let pack = PackMods::of(&inst);
        // A pack whose mod list can't be had (no CurseForge key, pack file
        // gone): nothing tells the pack's mods from yours, so none show as
        // "Your mods" (same as the desktop table).
        let no_list = inst.pack.is_some() && pack.is_none();
        let mut rows: Vec<Value> = Vec::new();
        let mut known = std::collections::HashSet::new();
        // The jars in mods/ (on or off), by name without ".disabled".
        let on_disk: std::collections::HashSet<String> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|f| f.file_name().to_string_lossy().to_lowercase().trim_end_matches(".disabled").to_string())
            .collect();
        // A mod in twice with one copy on: one row, the old copies listed on
        // it (the web UI and desktop offer to remove them).
        let present: Vec<Addon> = inst
            .addons
            .iter()
            .filter(|a| on_disk.contains(a.file_name.to_lowercase().trim_end_matches(".disabled")))
            .cloned()
            .collect();
        let extra = install::off_copies(&present);
        let hidden: std::collections::HashSet<&String> = extra.values().flatten().collect();
        for a in &inst.addons {
            if a.folder() != "mods" {
                continue;
            }
            if hidden.contains(&a.file_name) {
                known.insert(a.file_name.to_lowercase());
                continue;
            }
            // An entry whose jar is gone isn't a mod on the server (and
            // would count as a second copy of the one that is).
            if !on_disk.contains(a.file_name.to_lowercase().trim_end_matches(".disabled")) {
                continue;
            }
            known.insert(a.file_name.to_lowercase());
            let s = scanned.get(&a.file_name.to_lowercase());
            // CurseForge's tag, else the jar's own word, else Modrinth's, else
            // what the jar's dependencies declare.
            let (side, side_from) = match (side_label(&a.env), s.map(|s| s.side.as_str()).filter(|v| !v.is_empty())) {
                ("", Some(own)) => (own.to_string(), ""),
                ("", None) => match hopper_core::modsides::side_of(a) {
                    Some(r) if r.from == hopper_core::modsides::From::Modrinth => (r.side, "modrinth"),
                    Some(r) if r.from == hopper_core::modsides::From::Jar => (r.side, "jar"),
                    _ => (String::new(), ""),
                },
                (cf, _) => (cf.to_string(), ""),
            };
            rows.push(json!({
                "file": a.file_name, "name": if a.name.is_empty() { s.map(|s| s.mod_name.clone()).unwrap_or_default() } else { a.name.clone() },
                "version": s.map(|s| s.version.clone()).unwrap_or_default(), "icon": icon_url(&a.icon), "enabled": a.enabled,
                "side": side, "side_from": side_from,
                "project_id": id_str(a.project_id), "source": if a.source.is_some() { "link" } else if a.project_id == 0 { "" } else if modrinth::is_mr(a.project_id) { "modrinth" } else { "curseforge" },
                // From GitHub or another link: its chip and page.
                "src_label": a.source.as_ref().map(|s| s.kind.label()), "src_page": a.source.as_ref().map(|s| s.page()),
                // Came with a sync or pack and not confirmed here yet: no updates until it is.
                "src_trusted": a.source.as_ref().map(hopper_core::sources::trusted), "src_publisher": a.source.as_ref().map(|s| s.publisher.clone()),
                "from_pack": no_list || pack_mod(&pack, a), "page": a.page, "author": a.author,
                // Not from "from_pack": with no list of the pack's that says yes to every mod.
                "unknown": hopper_core::packjar::is_unknown(inst.pack.as_ref(), &Addon { from_pack: pack_mod(&pack, a), ..a.clone() }),
                // No Modrinth tag on a jar a CurseForge pack ships.
                "cf_shipped": hopper_core::instances::ships_with_cf_pack(inst.pack.as_ref(), pack_mod(&pack, a)),
                "locked": a.locked, "file_id": id_str(a.file_id), "release_type": a.release_type,
                // Added though its own metadata says it may not run here.
                "doubt": a.doubt,
                // A mod the pack ships gets its offer as `pack_update`
                // (its row's own Update), never `update` (Update all).
                "update": ups.get(&a.file_name.trim_end_matches(".disabled").to_lowercase()).filter(|u| !pack_offer(u)).cloned(),
                "pack_update": ups.get(&a.file_name.trim_end_matches(".disabled").to_lowercase()).filter(|u| pack_offer(u)).cloned(),
                "date_added": a.date_added, "file_date": a.file_date,
                "categories": cats.get(&a.file_name.to_lowercase()).cloned().unwrap_or_default(),
                "requires": a.requires.iter().map(|r| id_str(*r)).collect::<Vec<_>>(),
                // Desktop's version chip, its Browse link and a locked-out offer.
                "short_version": hopper_core::scan::short_version(&a.file_name),
                "mr_project": if !a.mr_project.is_empty() { a.mr_project.clone() } else if modrinth::is_mr(a.project_id) { modrinth::real_id(a.project_id).unwrap_or_default() } else { String::new() },
                "locked_version": a.locked_version,
                // A pack's own override jar has no project (so nothing updates
                // or syncs it) but shows as the pack's entry for the mod: its
                // page and Browse link. Display only; "project_id" stays "0".
                "shown_as": id_str(a.shown_as),
                "shown_source": if a.shown_as == 0 { "" } else if modrinth::is_mr(a.shown_as) { "modrinth" } else { "curseforge" },
                "shown_mr": if modrinth::is_mr(a.shown_as) { modrinth::real_id(a.shown_as).unwrap_or_default() } else { String::new() },
                "extra_files": extra.get(&a.file_name).cloned().unwrap_or_default(),
            }));
        }
        // Jars Hopper doesn't know yet.
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let lower = name.to_lowercase();
            let enabled = lower.ends_with(".jar");
            if !(enabled || lower.ends_with(".jar.disabled")) {
                continue;
            }
            let base = name.trim_end_matches(".disabled").to_string();
            if known.contains(&base.to_lowercase()) {
                continue;
            }
            // A jar there both on and off: one row (the table keys rows by file).
            known.insert(base.to_lowercase());
            let s = scanned.get(&base.to_lowercase());
            // Its own logo and authors (else its GitHub owner's picture).
            let looks = hopper_core::sources::looks::loose(&dir.join(&name));
            let packs = pack.as_ref().is_some_and(|p| p.ships(&base));
            rows.push(json!({
                "file": base, "name": s.map(|s| s.mod_name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| base.clone()),
                "version": s.map(|s| s.version.clone()).unwrap_or_default(), "icon": icon_url(&looks.icon), "enabled": enabled,
                "side": s.map(|s| s.side.clone()).unwrap_or_default(), "project_id": "0", "source": "", "from_pack": packs, "unknown": !packs, "page": "", "author": looks.authors,
                "short_version": hopper_core::scan::short_version(&base),
            }));
        }
        hopper_core::sources::looks::save();
        rows.sort_by_key(|r| r["name"].as_str().unwrap_or("").to_lowercase());
        Ok(json!({
            "game_version": inst.game_version, "loader": inst.loader,
            "pack": inst.pack.as_ref().map(|p| p.name.clone()),
            // The pack's newer version, for "Pack mods can update separately
            // (N) · pack v8.6 is out"; none while the pack is current.
            "pack_newer": crate::pack_api::newer_label(&e),
            "curseforge": cf::api_key().is_some(),
            "categories_pending": cats_pending,
            "sides_pending": sides_pending,
            "mods": rows,
            // The desktop's "in twice" notes, from the same code.
            "duplicates": duplicate_rows(&inst, &pack, no_list),
        }))
    })
    .await?;
    Ok(Json(v))
}

/// [`install::duplicates`] for the web UI: the desktop's wording and its
/// rule for what is worth saying (nothing when every copy came with the
/// pack). `removable` lists the copies that may be offered for removal:
/// never one the pack lists, and never the copy that loads.
fn duplicate_rows(inst: &Instance, pack: &Option<PackMods>, no_list: bool) -> Vec<Value> {
    // A server made from a server pack has no marks: the note reads them.
    let mut marked = inst.clone();
    marked.addons.iter_mut().for_each(|a| a.from_pack = pack_mod(pack, a));
    // Nor has a jar of the pack's that nothing has a record of yet.
    for f in install::loose_jars(inst).into_iter().filter(|f| pack.as_ref().is_some_and(|p| p.ships(f))) {
        let name = hopper_core::deps::own_ids(&inst.mods_dir().join(&f)).1;
        marked.addons.push(Addon { file_name: f.trim_end_matches(".disabled").into(), name, enabled: !f.ends_with(".disabled"), from_pack: true, ..Default::default() });
    }
    install::duplicates(&marked)
        .into_iter()
        .filter(|d| d.is_shown())
        .map(|d| {
            let packed = |f: &str| no_list || marked.addon_by_file(f).is_some_and(|a| a.from_pack);
            // The copy that loads stays (when the game won't start with both,
            // either may go), and never one the pack lists.
            let mut removable: Vec<&String> = d.files.iter().enumerate().filter(|(i, f)| (*i > 0 || d.is_problem()) && !packed(f)).map(|(_, f)| f).collect();
            // Both copies are the player's and neither loads (Fabric): one stays.
            if removable.len() == d.files.len() {
                removable.remove(0);
            }
            json!({
                "name": d.name, "note": d.note(), "files": d.files, "loads": d.loads,
                "problem": d.is_problem(), "all_from_pack": d.all_from_pack,
                "removable": removable,
            })
        })
        .collect()
}

#[derive(Deserialize)]
struct MetaBody {
    game_version: String,
    loader: String,
}

async fn set_meta(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<MetaBody>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    // They become part of the addresses mods are looked up at.
    let ok = |v: &str| v.is_empty() || hopper_core::hosting::create::valid_version(v);
    if !ok(b.game_version.trim()) || !ok(b.loader.trim()) {
        return Err(bad("That isn't a version."));
    }
    blocking(move || {
        instance(&e)?;
        Instance::update_on_disk(&e.root, |i| {
            i.game_version = b.game_version.trim().to_string();
            i.loader = b.loader.trim().to_lowercase();
        })?;
        Ok(())
    })
    .await?;
    Ok(Json(json!({ "ok": true })))
}

/// Names jars by their CurseForge fingerprint (with a key), then Modrinth's
/// SHA-1 for the rest. On a server made from a pack, the jars found the
/// first time are the pack's.
async fn identify(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let sid = id.clone();
    let job = crate::pack_api::spawn(&app, format!("Identifying {}'s mods", e.name), move |job| {
        let mut inst = instance(&e)?;
        let first = inst.addons.is_empty();
        let before = inst.addons.len();
        // CurseForge by fingerprint, then Modrinth by SHA-1 for the rest
        // (hopper-core's identify, as desktop does it: a jar swapped for a
        // newer one takes over the old one's entry instead of adding one).
        // It runs here on the server: say so, since desktop shows the same
        // message and a timeout means the server's connection, not the PC's.
        let found = install::identify_loose(&mut inst, job)
            .map_err(|err| anyhow::anyhow!("The server couldn't look its jars up. {err:#}"))?;
        // On a CurseForge pack, mods named on Modrinth earlier (say while
        // the key didn't work) move to CurseForge where it has them.
        let moved = install::prefer_curseforge(&mut inst, job).unwrap_or_else(|err| {
            log::warn!("{}: checking Modrinth mods on CurseForge: {err:#}", e.name);
            0
        });
        if first && inst.pack.is_some() {
            for a in &mut inst.addons {
                a.from_pack = true;
            }
        }
        inst.save()?;
        // Newly known mods need checking; nothing new keeps the last check.
        if found > 0 || moved > 0 || inst.addons.len() != before {
            forget_updates(&sid);
        }
        Ok(json!({ "identified": found, "moved_to_curseforge": moved, "unknown": install::unnamed_jars(&inst).len() }))
    });
    Ok(Json(json!({ "job": job })))
}

#[derive(Deserialize)]
struct RecordsBody {
    records: Vec<hopper_core::sources::carry::IdPin>,
}

/// CurseForge / Modrinth records that came along with jars a desktop just
/// synced here, so they show as those mods instead of bare jars. Each is
/// attached only to a jar with its sha256 that has no record yet.
async fn put_records(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<RecordsBody>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let sid = id.clone();
    let attached = blocking(move || {
        instance(&e)?;
        let mut n = 0;
        Instance::update_on_disk(&e.root, |i| n = hopper_core::sources::carry::attach_ids(i, &b.records))?;
        Ok(n)
    })
    .await?;
    if attached > 0 {
        forget_updates(&sid);
    }
    Ok(Json(json!({ "attached": attached })))
}

#[derive(Deserialize)]
struct FileBody {
    file: String,
    #[serde(default)]
    enabled: bool,
}

/// The mod's index in the instance, adding an unknown jar as a bare entry
/// so it can be turned off or removed too. `file` comes from the request:
/// only a plain file name, or it would reach outside `mods/`.
pub(crate) fn index_of(inst: &mut Instance, file: &str) -> anyhow::Result<usize> {
    anyhow::ensure!(hopper_core::instances::is_plain_name(file), "{file} isn't in mods/");
    if let Some(i) = inst.addons.iter().position(|a| a.file_name.eq_ignore_ascii_case(file) && a.folder() == "mods") {
        return Ok(i);
    }
    let on = inst.mods_dir().join(file).is_file();
    let off = inst.mods_dir().join(format!("{file}.disabled")).is_file();
    anyhow::ensure!(on || off, "{file} isn't in mods/");
    inst.addons.push(Addon {
        file_name: file.to_string(),
        name: file.to_string(),
        enabled: on,
        class_id: cf::CLASS_MODS,
        found: true,
        ..Default::default()
    });
    Ok(inst.addons.len() - 1)
}

async fn toggle(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<FileBody>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let by = changer(&app, &headers, &method);
    let running = e.server.state().is_alive();
    blocking(move || {
        let _by = hopper_core::actor::batch(&e.root, by);
        let mut inst = instance(&e)?;
        install::list_jar(&mut inst, &b.file)?;
        let i = index_of(&mut inst, &b.file)?;
        // A jar the running server holds switches on its next start.
        install::set_enabled_later(&mut inst, i, b.enabled)
    })
    .await?;
    Ok(Json(json!({ "ok": true, "restart_needed": running })))
}

async fn remove(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<FileBody>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    drop_updates_for(&id, std::slice::from_ref(&b.file));
    let running = e.server.state().is_alive();
    log::info!("{}: removing {}", e.name, b.file);
    let by = changer(&app, &headers, &method);
    blocking(move || {
        let _by = hopper_core::actor::batch(&e.root, by);
        let mut inst = instance(&e)?;
        let i = index_of(&mut inst, &b.file)?;
        install::remove(&mut inst, i).map_err(install::explain_locked)
    })
    .await?;
    Ok(Json(json!({ "ok": true, "restart_needed": running })))
}

async fn search(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let text = q.get("q").cloned().unwrap_or_default();
    let use_mr = q.get("source").is_none_or(|s| s != "curseforge");
    let page: u32 = q.get("page").and_then(|p| p.parse().ok()).unwrap_or(0);
    let v = blocking(move || {
        if !use_mr && cf::api_key().is_none() {
            anyhow::bail!("CurseForge needs an API key: add one in Settings › Mod sources, or search Modrinth.");
        }
        let inst = instance(&e)?;
        let s = cf::Search {
            class_id: cf::CLASS_MODS,
            text,
            game_version: inst.game_version.clone(),
            loader: install::loader_of(&inst),
            index: page * 20,
            ..Default::default()
        };
        let (mods, _) = hopper_core::source::search(&s, use_mr)?;
        let have: std::collections::HashSet<u64> = inst.addons.iter().map(|a| a.project_id).collect();
        Ok(json!(mods
            .iter()
            .map(|m| json!({
                "id": id_str(m.id), "name": m.name, "summary": m.summary, "downloads": m.download_count,
                "icon": m.icon().unwrap_or_default(),
                "author": m.authors.first().map(|a| a.name.clone()).unwrap_or_default(),
                "installed": have.contains(&m.id),
            }))
            .collect::<Vec<_>>()))
    })
    .await?;
    Ok(Json(json!({ "results": v })))
}

#[derive(Deserialize)]
struct InstallBody {
    #[serde(deserialize_with = "de_id")]
    project_id: u64,
    /// The version picked (Browse › Files); none takes the newest that fits.
    #[serde(default)]
    file: Option<String>,
}

async fn install_mod(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<InstallBody>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let picked: Option<u64> = b.file.as_deref().map(|f| f.trim().parse().map_err(|_| bad("Which version?"))).transpose()?;
    forget_updates(&id);
    let by = changer(&app, &headers, &method);
    let job = crate::pack_api::spawn(&app, format!("Adding a mod to {}", e.name), move |job| {
        let _by = hopper_core::actor::batch(&e.root, by);
        let mut inst = instance(&e)?;
        known_version(&inst)?;
        let m = hopper_core::source::get_mod(b.project_id)?;
        job.detail(format!("Finding {} for Minecraft {}", m.name, inst.game_version));
        let file = match picked {
            Some(f) => hopper_core::source::file(m.id, f)?,
            None => install::best_file(m.id, m.class_id, &inst)?
                .ok_or_else(|| anyhow::anyhow!("{} has no file for Minecraft {} with this loader.", m.name, inst.game_version))?,
        };
        let added = install::install(&mut inst, &m, &file, job)?;
        log::info!("{}: added {}", e.name, added.join(", "));
        Ok(json!({ "added": added, "file": file.file_name }))
    });
    Ok(Json(json!({ "job": job })))
}

/// A mod id as jars write it: letters, digits, `_`, `-` and `.`, not long.
fn is_mod_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

#[derive(Deserialize)]
struct NeededBody {
    /// The mod id a crash report says is missing ("watermedia").
    mod_id: String,
}

/// The crash card's Install: the mod a crash says is missing, found by its
/// mod id on Modrinth or CurseForge and added with what it needs, as the
/// desktop's crash card does.
async fn install_needed(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<NeededBody>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let wanted = b.mod_id.trim().to_string();
    if !is_mod_id(&wanted) {
        return Err(bad("That isn't a mod id."));
    }
    if hopper_core::crashdetect::is_loader_id(&wanted) {
        return Err(bad("That is the game or its loader, not a mod. Change it in the server's settings."));
    }
    forget_updates(&id);
    let by = changer(&app, &headers, &method);
    let job = crate::pack_api::spawn(&app, format!("Adding {wanted} to {}", e.name), move |job| {
        let _by = hopper_core::actor::batch(&e.root, by);
        let mut inst = instance(&e)?;
        known_version(&inst)?;
        let added = install::install_mod_id(&mut inst, &wanted, job)?;
        log::info!("{}: added {}", e.name, added.join(", "));
        Ok(json!({ "added": added }))
    });
    Ok(Json(json!({ "job": job })))
}

/// How long a site's answer for a mod id is kept: a project that was found
/// stays found; one that wasn't is asked again sooner (the site may have been
/// down), as every open of the crash card would otherwise search again.
const ID_FOUND_FOR: std::time::Duration = std::time::Duration::from_secs(60 * 60);
const ID_MISSED_FOR: std::time::Duration = std::time::Duration::from_secs(2 * 60);
/// Most ids one ask may carry (a crash names a few).
const MOST_IDS: usize = 12;

type IdAnswers = HashMap<(String, String, String), (std::time::Instant, Option<hopper_core::modref::ProjectRef>)>;
static ID_PROJECTS: std::sync::Mutex<Option<IdAnswers>> = std::sync::Mutex::new(None);

/// The project a site lists under a mod id, for this server's game and loader.
fn cached_project(inst: &Instance, id: &str) -> Option<hopper_core::modref::ProjectRef> {
    let key = (inst.game_version.clone(), inst.loader.clone(), id.to_string());
    let hit = ID_PROJECTS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).get(&key).cloned();
    if let Some((at, p)) = hit
        && at.elapsed() < if p.is_some() { ID_FOUND_FOR } else { ID_MISSED_FOR }
    {
        return p;
    }
    let p = hopper_core::modref::project_for_id(inst, id);
    ID_PROJECTS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(key, (std::time::Instant::now(), p.clone()));
    p
}

/// What mod ids a crash names stand for here (`?ids=a,b`): the jar this
/// server has, the game or loader, or the project a mod site lists, so the
/// crash card can show a mod's name and icon instead of its id. Read access,
/// like the crash it belongs to; nothing changes.
async fn for_ids(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let mut ids: Vec<String> = Vec::new();
    for i in q.get("ids").map(String::as_str).unwrap_or("").split(',').map(str::trim).filter(|i| !i.is_empty()) {
        if !is_mod_id(i) {
            return Err(bad("That isn't a mod id."));
        }
        if !ids.iter().any(|x| x == i) {
            ids.push(i.to_string());
        }
    }
    if ids.len() > MOST_IDS {
        return Err(bad("Too many mods at once."));
    }
    let found = blocking(move || {
        let inst = instance(&e)?;
        Ok(hopper_core::modref::resolve(&inst, &ids, cached_project))
    })
    .await?;
    Ok(Json(json!({ "ids": found })))
}

/// A mod the paired pack ships: the pack sets its version (updating it
/// alone leaves the server out of step with players' copies), so Update
/// all never touches it and it isn't counted with the other updates; only
/// the owner asking for that one mod updates it. Without the pack's list,
/// the marks Hopper made.
fn pack_mod(pack: &Option<PackMods>, a: &Addon) -> bool {
    pack.as_ref().map_or(a.from_pack, |p| p.has(a))
}

/// An offer from the last check for a mod the pack ships.
pub(crate) fn pack_offer(u: &Value) -> bool {
    u["pack"].as_bool() == Some(true)
}

/// Sets each offer's "breaks" from the mods folder as it is now (see
/// `updates`, which keeps offers from the last check for a while).
fn refresh_breaks(inst: &Instance, v: &mut [Value]) {
    let dir = inst.mods_dir();
    for u in v {
        let (Some(file), Some(from), Some(to)) = (u["from_file"].as_str(), u["from"].as_str(), u["to"].as_str()) else { continue };
        let breaks: Vec<Value> = hopper_core::deps::broken_by(&dir, file, from, to)
            .into_iter()
            .map(|(name, needs)| json!({ "name": name, "needs": needs }))
            .collect();
        u["breaks"] = json!(breaks);
    }
}

/// The last check's offers without the pack's own mods: the ones Update
/// all, Browse and a crash card's "Update X" may act on.
pub(crate) fn own_updates(id: &str) -> Option<Vec<Value>> {
    cached_updates(id).map(|mut v| {
        v.retain(|u| !pack_offer(u));
        v
    })
}

/// The updates worth offering, each with the entry it was checked for
/// (by file: a mod can be in twice) and whether the pack ships it: every
/// mod whose jar isn't already the offered file.
fn offered<'a>(inst: &'a Instance, pack: &Option<PackMods>, ups: &'a [install::Update]) -> Vec<(&'a install::Update, &'a Addon, bool)> {
    ups.iter()
        .filter_map(|u| {
            let a = inst.addons.iter().find(|a| a.file_name == u.from).or_else(|| inst.addons.iter().find(|a| a.project_id == u.project_id))?;
            (!u.same_file()).then_some((u, a, pack_mod(pack, a)))
        })
        .collect()
}

/// The pack's own mods asked for by an update request: only one, named on
/// its own with `pack: true`, so Update all (any list of ids) never
/// changes one.
fn pack_allowed(b: &UpdateBody) -> anyhow::Result<Option<u64>> {
    if !b.pack {
        return Ok(None);
    }
    anyhow::ensure!(b.project_ids.len() == 1, "Mods the pack ships update one at a time.");
    Ok(b.project_ids.first().copied())
}

async fn updates(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let force = q.get("force").is_some_and(|f| f == "1");
    // `pack=1`: the pack's own mods too, marked `pack`. A client that
    // doesn't ask (an older desktop) gets the list it always had, so its
    // counts and Update all stay as they were.
    let with_pack = q.get("pack").is_some_and(|f| f == "1");
    if !force && betas_known(&id) && let Some(v) = cached_updates(&id) {
        let known = archived_cache().get(&id).filter(|(at, _)| now_secs().saturating_sub(*at) < UPDATES_FOR).map(|(_, a)| a.clone());
        let archived = match known {
            Some(a) => a,
            None => {
                let a = blocking({
                    let e = e.clone();
                    move || Ok(archived_ids(&instance(&e)?))
                })
                .await?;
                archived_cache().insert(id.clone(), (now_secs(), a.clone()));
                a
            }
        };
        // "breaks" depends on every other mod's current jar, not on the
        // offers: a mod updated since the check may now ask for this one's
        // new version. Read it again from the folder as it is now.
        let v = blocking({
            let e = e.clone();
            move || {
                let mut v = v;
                refresh_breaks(&instance(&e)?, &mut v);
                Ok(v)
            }
        })
        .await?;
        let v = shown_offers(v, with_pack);
        return Ok(Json(json!({ "updates": v, "betas": betas_of(&id), "archived": archived, "cached": true, "curseforge": cf::api_key().is_some(), "github_paused": hopper_core::sources::http::pause().map(|p| p.paused_note()) })));
    }
    let title = format!("Checking {} for mod updates", e.name);
    let work = move || {
        let root = e.root.clone();
        let c = CHECKS.one_at_a_time(&e.id, force, || hopper_core::server::mods_stamp(&root), || run_check(&e, force))?;
        Ok(json!({ "updates": shown_offers(c.offers, with_pack), "betas": c.betas, "archived": c.archived, "cached": false, "curseforge": cf::api_key().is_some(), "github_paused": hopper_core::sources::http::pause().map(|p| p.paused_note()) }))
    };
    // `job=1`: a check of a big pack takes longer than a client waits for an
    // answer, so it follows a job. One that doesn't ask (an older desktop)
    // waits for the answer as before; giving up loses nothing, since the
    // check saves what it found itself.
    if q.get("job").is_some_and(|f| f == "1") {
        let job = crate::pack_api::spawn(&app, title, move |_| work());
        return Ok(Json(json!({ "job": job })));
    }
    Ok(Json(blocking(work).await?))
}

/// What a check found: every offer (the pack's own too), the betas and the
/// projects with an archived file.
#[derive(Clone)]
struct Checked {
    offers: Vec<Value>,
    archived: Vec<String>,
    betas: Vec<Value>,
}

/// The checks under way, by server.
static CHECKS: std::sync::LazyLock<Running<Checked>> = std::sync::LazyLock::new(Default::default);

struct Running<T>(std::sync::Mutex<HashMap<String, Arc<Run<T>>>>);

struct Run<T> {
    force: bool,
    /// The mods folder's fingerprint when it began.
    stamp: Option<u64>,
    done: std::sync::Mutex<Option<Result<T, String>>>,
    ended: std::sync::Condvar,
}

impl<T> Default for Running<T> {
    fn default() -> Self {
        Running(Default::default())
    }
}

impl<T: Clone> Running<T> {
    /// Runs `work` for server `id`, or waits for the one already running and
    /// takes its answer. One that began with other mods, or without `force`
    /// when this asks for it, is waited out first: two never run at once.
    fn one_at_a_time(&self, id: &str, force: bool, stamp: impl Fn() -> Option<u64>, work: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
        let all = || self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mine = loop {
            let now = stamp();
            let other = match all().entry(id.to_string()) {
                std::collections::hash_map::Entry::Occupied(o) => o.get().clone(),
                std::collections::hash_map::Entry::Vacant(v) => {
                    let run = Run { force, stamp: now, done: Default::default(), ended: Default::default() };
                    break v.insert(Arc::new(run)).clone();
                }
            };
            let done = other.done.lock().unwrap_or_else(|e| e.into_inner());
            let done = other.ended.wait_while(done, |d| d.is_none()).unwrap_or_else(|e| e.into_inner());
            if (other.force || !force) && other.stamp == now {
                return done.clone().unwrap_or_else(|| Err(STOPPED.into())).map_err(anyhow::Error::msg);
            }
        };
        // A panic in `work` must not leave the others waiting for good.
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|_| Err(anyhow::anyhow!(STOPPED)));
        all().remove(id);
        *mine.done.lock().unwrap_or_else(|e| e.into_inner()) = Some(r.as_ref().map(T::clone).map_err(|e| format!("{e:#}")));
        mine.ended.notify_all();
        r
    }
}

const STOPPED: &str = "The update check stopped. Try again.";

/// Looks for updates to a server's mods and saves what it found.
fn run_check(e: &Entry, force: bool) -> anyhow::Result<Checked> {
    let start = std::time::Instant::now();
    let mut last_stage = start;
    let mut stages = String::new();
    let mut stage = |name: &str| {
        let now = std::time::Instant::now();
        stages += &format!(", {name} {} ms", now.duration_since(last_stage).as_millis());
        last_stage = now;
    };
    // A pack's own jar matched to a stranger's re-upload gets its real
    // name first, as on desktop: no update may come from the stranger.
    if cf::api_key().is_some()
        && let Err(err) = hopper_core::modpack::recheck_override_matches(&e.root)
    {
        log::warn!("{}: pack jar names: {err:#}", e.name);
    }
    stage("pack jar names");
    let inst = instance(e)?;
    stage("mod list");
    let archived = archived_ids(&inst);
    stage("archived files");
    let pack = PackMods::of(&inst);
    // `force=1` is the player pressing the check button (or a change they
    // just made): GitHub is asked again. Without it, an answer from the
    // last few minutes may stand.
    let ups = install::check_updates(&inst, if force { hopper_core::sources::Check::Manual } else { hopper_core::sources::Check::Auto })?;
    stage("newer files");
    let mut list = offered(&inst, &pack, &ups)
        .into_iter()
        .map(|(u, a, pack)| offer_json(&inst, a, u, pack))
        .collect::<Vec<_>>();
    stage("offers and what they break");
    let last = checks().as_ref().and_then(|m| m.get(&e.id)).map(|(_, v)| v.clone()).unwrap_or_default();
    keep_found(&inst, &mut list, &last);
    refresh_breaks(&inst, &mut list);
    stage("what they break, again");
    let betas = install::check_betas(&inst, &ups).unwrap_or_else(|err| {
        log::warn!("beta check for {}: {err:#}", e.name);
        Vec::new()
    });
    let betas: Vec<Value> = betas
        .iter()
        .map(|u| {
            json!({
                "project_id": id_str(u.project_id), "name": u.name, "from_file": u.from, "to": u.versions().1,
                "file": u.file.file_name, "file_id": id_str(u.file.id), "date": u.file.file_date,
            })
        })
        .collect();
    stage("betas");
    keep_updates(&e.id, list.clone());
    archived_cache().insert(e.id.clone(), (now_secs(), archived.clone()));
    BETAS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().insert(e.id.clone(), betas.clone());
    log::info!("update check of {}: {} ms for {} mods and {} offers{stages}", e.name, start.elapsed().as_millis(), inst.addons.len(), list.len());
    Ok(Checked { offers: list, archived, betas })
}

/// One offer as the update list keeps it and the web UI reads it. `names`
/// holds required mods already looked up.
fn offer_json(inst: &Instance, a: &Addon, u: &install::Update, pack: bool) -> Value {
    let (from, to) = u.versions();
    let risk = install::Risk::of(u);
    let issues = install::load_problems(inst, &u.file);
    // The turned-on mods this update would stop loading (desktop's
    // "breaks X" chip): each needs this mod at a range the new
    // version leaves.
    let breaks: Vec<Value> = hopper_core::deps::broken_by(&inst.mods_dir(), &a.file_name, &from, &to)
        .into_iter()
        .map(|(name, needs)| json!({ "name": name, "needs": needs }))
        .collect();
    json!({
        "project_id": id_str(u.project_id), "name": u.name, "from": from, "to": to, "file": u.file.file_name,
        "breaks": breaks,
        "file_id": id_str(u.file.id), "date": u.file.file_date, "release_type": u.file.release_type,
        "from_file": a.file_name,
        "risk": risk.key(), "issues": issues,
        // A test version in place of a release starts unticked.
        "pre_skip": risk == install::Risk::Pre && a.release_type <= 1,
        // From GitHub or a link: its file changed under the same
        // release. Shown, never installed by Update all.
        "changed": u.file.source.as_ref().is_some_and(|s| s.changed),
        // The pack ships this mod: offered on its own row only,
        // never in Update all or the update count.
        "pack": pack,
    })
}

/// Whether an update request may change this entry: a mod added on top,
/// or the one pack mod the owner named on its own.
fn may_change(pack: &Option<PackMods>, a: &Addon, allow_pack: Option<u64>) -> bool {
    !pack_mod(pack, a) || allow_pack == Some(a.project_id)
}

/// The asked-for mods an update request changes, each with the entry it's
/// for and the file the last check offered (`None`: not in that check, so
/// it's checked again). The pack's own mods are left out unless allowed.
fn wanted<'a>(
    inst: &'a Instance,
    pack: &Option<PackMods>,
    cached: &[Value],
    ids: &[u64],
    allow_pack: Option<u64>,
) -> Vec<(u64, &'a Addon, Option<u64>)> {
    ids.iter()
        .filter_map(|pid| {
            let offer = cached.iter().find(|u| u["project_id"].as_str() == Some(id_str(*pid).as_str()));
            let a = offer
                .and_then(|u| u["from_file"].as_str())
                .and_then(|f| inst.addons.iter().find(|a| a.file_name == f))
                .or_else(|| inst.addons.iter().find(|a| a.project_id == *pid))?;
            // A locked mod stays, whichever button or newer offer asks.
            (!a.locked && may_change(pack, a, allow_pack)).then(|| (*pid, a, offer.and_then(|u| u["file_id"].as_str()?.parse::<u64>().ok())))
        })
        .collect()
}

/// The offers a reply shows: the pack's own mods only when asked for.
fn shown_offers(mut v: Vec<Value>, with_pack: bool) -> Vec<Value> {
    if !with_pack {
        v.retain(|u| !pack_offer(u));
    }
    v
}

#[derive(Deserialize)]
struct UpdateBody {
    #[serde(deserialize_with = "de_ids")]
    project_ids: Vec<u64>,
    /// The owner asked for this one mod the pack ships (its row's Update,
    /// after the "server will differ" confirm). Only with exactly one id.
    #[serde(default)]
    pack: bool,
}

async fn update(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<UpdateBody>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let allow_pack = pack_allowed(&b).map_err(|e| bad(format!("{e:#}")))?;
    let sid = id.clone();
    let by = changer(&app, &headers, &method);
    let job = crate::pack_api::spawn(&app, format!("Updating {}'s mods", e.name), move |job| {
        // One History row for the whole run.
        let _by = hopper_core::actor::batch(&e.root, by);
        let mut inst = instance(&e)?;
        let pack = PackMods::of(&inst);
        // The offers the last check found; only a mod it didn't cover is
        // checked again (a whole check takes long on a big pack).
        let cached = cached_updates(&sid).unwrap_or_default();
        let mut ups: Vec<install::Update> = Vec::new();
        let mut unknown = Vec::new();
        for (pid, a, file_id) in wanted(&inst, &pack, &cached, &b.project_ids, allow_pack) {
            match file_id.and_then(|f| hopper_core::source::file(pid, f).ok()) {
                Some(file) => ups.push(install::Update { project_id: pid, name: a.name.clone(), from: a.file_name.clone(), file }),
                None => unknown.push(pid),
            }
        }
        if !unknown.is_empty() {
            ups.extend(install::check_updates(&inst, hopper_core::sources::Check::Auto)?.into_iter().filter(|u| {
                unknown.contains(&u.project_id)
                    && !u.same_file()
                    && inst.addons.iter().any(|a| a.file_name == u.from && may_change(&pack, a, allow_pack))
            }));
        }
        // Website-only files go to the download list (not here).
        let inst_before = inst.clone();
        // A mod that has to move with one of these comes along.
        let spare = |pid: u64| {
            let (_, a, file_id) = wanted(&inst_before, &pack, &cached, &[pid], allow_pack).into_iter().next()?;
            let file = hopper_core::source::file(pid, file_id?).ok()?;
            Some(install::Update { project_id: pid, name: a.name.clone(), from: a.file_name.clone(), file })
        };
        let applied = install::apply_updates_pulling(&mut inst, &ups, &spare, job, &|_, _| {})?;
        let asked = ups.len();
        ups.extend(applied.taken);
        // What changed, read back: an update that failed left its file.
        let (mut updated, mut updated_ids, mut froms, mut failed) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut brought: Vec<String> = applied.added.iter().map(|a| a.name.clone()).collect();
        for (i, u) in ups.iter().enumerate() {
            let now = inst.addons.iter().any(|a| a.project_id == u.project_id && a.file_name == u.file.file_name);
            if now {
                if i < asked {
                    updated.push(u.name.clone());
                } else {
                    brought.push(u.name.clone());
                }
                updated_ids.push(id_str(u.project_id));
                froms.push(u.from.clone());
            } else {
                failed.push(u.name.clone());
            }
        }
        // Only updates whose new file is in place leave the list; a failed
        // or website-only one is still waiting, so it stays offered.
        drop_updates_for(&sid, &froms);
        // Why each held one waits, and the mod to go and get.
        let notes = job.notes();
        let held: Vec<Value> = applied
            .needs
            .iter()
            .filter_map(|n| {
                let u = ups.iter().find(|u| u.project_id == n.for_project)?;
                // No name when it isn't published: there is nothing to find.
                if let Some(why) = &n.not_out {
                    return Some(json!({ "mod": u.name, "why": why }));
                }
                let why = install::held_reason(&notes, &u.name)?;
                Some(json!({ "mod": u.name, "why": why, "name": n.name, "search": n.search }))
            })
            .collect();
        Ok(json!({ "updated": updated, "updated_ids": updated_ids, "brought": brought, "held": held, "failed": failed, "web": applied.pages.len() }))
    });
    Ok(Json(json!({ "job": job })))
}

#[derive(Deserialize)]
struct KeyBody {
    key: String,
}

/// The CurseForge key the panel uses (kept in hopperd.toml).
/// Whether the panel has a CurseForge key (never the key itself).
async fn cf_key_status(State(app): State<Arc<App>>, headers: HeaderMap, method: Method) -> ApiResult<Json<Value>> {
    crate::api::require(&app, &headers, &method)?;
    let saved = !app.cfg.read().unwrap().curseforge_key.trim().is_empty();
    Ok(Json(json!({ "set": cf::api_key().is_some(), "saved": saved })))
}

async fn set_cf_key(State(app): State<Arc<App>>, headers: HeaderMap, method: Method, Json(b): Json<KeyBody>) -> ApiResult<Json<Value>> {
    crate::api::require_owner(&app, &headers, &method)?;
    let key = b.key.trim().to_string();
    if !key.is_empty() {
        blocking({
            let k = key.clone();
            move || cf::test_key(&k)
        })
        .await?;
    }
    {
        let mut cfg = app.cfg.write().unwrap();
        cfg.curseforge_key = key.clone();
        cfg.save(&app.data_dir).map_err(|e| bad(format!("{e:#}")))?;
    }
    cf::set_session_key(&key);
    Ok(Json(json!({ "ok": true })))
}

#[cfg(test)]
mod tests {
    use hopper_core::server_mods::mc_for_neoforge;
    use super::is_mod_id;

    #[test]
    fn one_update_check_of_a_server_at_a_time() {
        use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
        use std::sync::mpsc::channel;
        let (all, now, most, runs) = (super::Running::<u32>::default(), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0));
        let work = |hold: std::time::Duration| {
            most.fetch_max(now.fetch_add(1, SeqCst) + 1, SeqCst);
            std::thread::sleep(hold);
            now.fetch_sub(1, SeqCst);
            Ok(runs.fetch_add(1, SeqCst) + 1)
        };
        let ms = std::time::Duration::from_millis;
        // (force of the first, force and fingerprint of the second) -> runs.
        for (first, second, stamp, want) in [(true, true, 1, 1), (true, false, 1, 1), (false, true, 1, 2), (true, true, 2, 2)] {
            runs.store(0, SeqCst);
            let (tx, rx) = channel();
            std::thread::scope(|s| {
                let one = s.spawn(|| {
                    all.one_at_a_time("a", first, || Some(1), || {
                        tx.send(()).unwrap();
                        work(ms(150))
                    })
                });
                rx.recv().unwrap();
                assert_eq!(all.one_at_a_time("a", second, || Some(stamp), || work(ms(1))).unwrap(), want);
                assert_eq!(one.join().unwrap().unwrap(), 1);
            });
            assert_eq!(runs.load(SeqCst), want);
        }
        assert_eq!(most.load(SeqCst), 1);
        // A failure, or a panic, ends its check: the next one runs.
        assert!(all.one_at_a_time("a", true, || None, || anyhow::bail!("no")).is_err());
        assert!(all.one_at_a_time("a", true, || None, || panic!("made up")).is_err());
        assert_eq!(all.one_at_a_time("a", true, || None, || Ok(7)).unwrap(), 7);
    }

    /// A new desktop follows a job, an older one and the web page wait for
    /// the answer; both get the same one, and it's kept either way.
    #[tokio::test]
    async fn an_update_check_answers_as_a_job_or_at_once() {
        use crate::cross_origin_tests::{OWN, body, call, cookie_login, panel_with};
        let t = panel_with(crate::TlsInfo { fingerprint: "AA:BB".into(), ca_pem: String::new() });
        // A server of its own: saved checks go by id and are shared by every
        // test, and the others all drop the one for "test-server".
        let servers = t.app.servers.get(&t.server).unwrap().root.parent().unwrap().to_path_buf();
        let root = servers.join("Update Check");
        std::fs::create_dir_all(root.join("mods")).unwrap();
        std::fs::write(root.join("server.properties"), "server-port=1\n").unwrap();
        t.app.servers.scan(Some(&servers), &[]);
        let id = t.app.servers.list().iter().find(|s| s.root == root).unwrap().id.clone();
        let cookie = cookie_login(&t).await;
        let get = async |path: String| {
            let (s, _, b) = call("GET", path).origin(OWN).h("cookie", format!("hopperd_session={cookie}")).send(&t).await;
            assert!(s.is_success(), "{s}");
            body(&b)
        };
        let at = format!("/api/v1/servers/{}/mods/updates?force=1&pack=1", id);
        let plain = get(at.clone()).await;
        assert!(plain["job"].is_null() && plain["updates"].is_array(), "{plain}");
        super::forget_updates(&id);
        let job = get(format!("{at}&job=1")).await["job"].as_u64().unwrap();
        let done = loop {
            let v = get(format!("/api/v1/jobs/{job}")).await;
            if v["done"] == true {
                break v;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        };
        assert_eq!(done["result"], plain);
        assert!(super::cached_updates(&id).is_some());
        // Known already: no job for it.
        assert_eq!(get(at.replace("force=1&", "") + "&job=1").await["cached"], true);
    }

    /// Switching off a jar Hopper didn't know lists it first: that isn't
    /// adding it, or History's Undo would take the file off the server.
    #[test]
    fn switching_an_unknown_jar_is_not_adding_it() {
        use hopper_core::instances::Instance;
        let root = std::env::temp_dir().join(format!("hopperd-loose-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mods")).unwrap();
        std::fs::write(root.join("mods/mine.jar"), "x").unwrap();
        Instance { name: "S".into(), root: root.clone(), format: hopper_core::instances::FORMAT, ..Default::default() }.save().unwrap();
        let mut inst = hopper_core::instances::load(&root).unwrap();
        hopper_core::install::list_jar(&mut inst, "mine.jar").unwrap();
        let i = super::index_of(&mut inst, "mine.jar").unwrap();
        hopper_core::install::set_enabled_later(&mut inst, i, false).unwrap();
        let rows = hopper_core::backups::history(&root);
        let changes: Vec<_> = rows.iter().flat_map(|s| &s.files).map(|f| f.change).collect();
        assert_eq!(changes, [hopper_core::backups::Change::TurnedOff]);
        assert!(root.join("mods/mine.jar.disabled").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A file name from a request can't reach outside `mods/`, not even
    /// through an entry planted in hopper.json.
    #[test]
    fn only_plain_file_names_are_mods() {
        use hopper_core::instances::{Addon, Instance};
        let root = std::env::temp_dir().join(format!("hopperd-outside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("srv/mods/sub")).unwrap();
        let outside = root.join("x.txt");
        std::fs::write(&outside, "x").unwrap();
        std::fs::write(root.join("srv/x.txt"), "x").unwrap();
        std::fs::write(root.join("srv/mods/sub/a.jar"), "x").unwrap();
        let srv = root.join("srv");
        let planted = Addon { file_name: "../x.txt".into(), ..Default::default() };
        Instance { name: "S".into(), root: srv.clone(), format: hopper_core::instances::FORMAT, addons: vec![planted], ..Default::default() }.save().unwrap();
        let mut inst = hopper_core::instances::load(&srv).unwrap();
        assert!(inst.addons.is_empty(), "the planted entry is dropped");
        let absolute = outside.to_string_lossy().into_owned();
        for bad in ["../x.txt", "..\\x.txt", "../../x.txt", "sub/a.jar", "..", ".", "", absolute.as_str()] {
            assert!(super::index_of(&mut inst, bad).is_err(), "{bad:?}");
        }
        assert!(inst.addons.is_empty() && outside.is_file() && srv.join("x.txt").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A kept offer's "breaks" follows the folder: Flora asks for Cookery
    /// below 1.7 until Flora is updated to ask for 1.7 or newer.
    #[test]
    fn kept_offers_breaks_follow_the_folder_as_it_is_now() {
        use std::io::Write;
        let root = std::env::temp_dir().join(format!("hopperd-brk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mods")).unwrap();
        let jar = |name: &str, id: &str, deps: &str| {
            let mut z = zip::ZipWriter::new(std::fs::File::create(root.join("mods").join(name)).unwrap());
            z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
            z.write_all(format!("modLoader=\"javafml\"\n[[mods]]\nmodId=\"{id}\"\nversion=\"1.0\"\n{deps}").as_bytes()).unwrap();
            z.finish().unwrap();
        };
        let dep = |range: &str| {
            format!("[[dependencies.flora]]\nmodId=\"cookery\"\ntype=\"required\"\nversionRange=\"{range}\"\nside=\"BOTH\"\n")
        };
        jar("cookery-1.6.0.jar", "cookery", "");
        jar("flora.jar", "flora", &dep("[1.0,1.7)"));
        let inst = hopper_core::instances::Instance { root: root.clone(), ..Default::default() };
        let mut v = vec![serde_json::json!({ "from_file": "cookery-1.6.0.jar", "from": "1.6.0", "to": "1.7.0", "breaks": [] })];
        super::refresh_breaks(&inst, &mut v);
        assert_eq!(v[0]["breaks"].as_array().map(Vec::len), Some(1));
        jar("flora.jar", "flora", &dep("[1.7.0,)"));
        super::refresh_breaks(&inst, &mut v);
        assert_eq!(v[0]["breaks"].as_array().map(Vec::len), Some(0));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn only_mod_ids_are_looked_up() {
        for ok in ["watermedia", "cloth-config", "ae2_wtlib", "mod.id"] {
            assert!(is_mod_id(ok), "{ok}");
        }
        for bad in ["", " ", "a b", "../x", "x/y", "a;b", &"a".repeat(65)] {
            assert!(!is_mod_id(bad), "{bad}");
        }
    }

    #[test]
    fn neoforge_to_minecraft() {
        assert_eq!(mc_for_neoforge("21.1.259").as_deref(), Some("1.21.1"));
        assert_eq!(mc_for_neoforge("21.0.167").as_deref(), Some("1.21"));
        assert_eq!(mc_for_neoforge("20.4.237").as_deref(), Some("1.20.4"));
        assert_eq!(mc_for_neoforge("26.3.0.95").as_deref(), Some("26.3"));
        assert_eq!(mc_for_neoforge("26.1.2.5").as_deref(), Some("26.1.2"));
        assert_eq!(mc_for_neoforge("x"), None);
    }

    #[test]
    fn heals_jars_that_are_off_tracked_twice() {
        use hopper_core::cf;
        use hopper_core::instances::{Addon, Instance};
        let dir = std::env::temp_dir().join(format!("hopperd-heal-{}", std::process::id()));
        let mods = dir.join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        std::fs::write(mods.join("dh-3.2.0.jar.disabled"), b"x").unwrap();
        std::fs::write(mods.join("jei.jar"), b"x").unwrap();
        let mk = |file: &str, id: u64, on: bool| Addon { file_name: file.into(), project_id: id, enabled: on, class_id: cf::CLASS_MODS, ..Default::default() };
        let mut i = Instance {
            root: dir.clone(),
            // As an older panel saved it, then identify added the jar again.
            addons: vec![mk("dh-3.2.0.jar.disabled", 1, true), mk("dh-3.2.0.jar", 2, false), mk("jei.jar", 3, true)],
            ..Default::default()
        };
        assert!(hopper_core::server_mods::heal(&mut i));
        let files: Vec<(&str, u64, bool)> = i.addons.iter().map(|a| (a.file_name.as_str(), a.project_id, a.enabled)).collect();
        assert_eq!(files, vec![("dh-3.2.0.jar", 1, false), ("jei.jar", 3, true)]);
        assert!(!hopper_core::server_mods::heal(&mut i));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ATM10's CC: Tweaked in twice: 1.113.1 from the manifest, another
    /// version beside it. As the desktop: nothing when both are the pack's,
    /// the loaded-version note when the player added one, and a copy the
    /// pack lists is never offered for removal.
    #[test]
    fn duplicates_follow_the_desktop_and_never_offer_pack_copies() {
        use hopper_core::instances::{Addon, Instance};
        use std::io::Write;
        let jar = |path: &std::path::Path, version: &str| {
            let mut z = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
            z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
            write!(z, "[[mods]]
modId=\"computercraft\"
version=\"{version}\"
").unwrap();
            z.finish().unwrap();
        };
        let root = std::env::temp_dir().join(format!("hopperd-dups-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mods = root.join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        jar(&mods.join("cc-tweaked-1.113.1.jar"), "1.113.1");
        jar(&mods.join("cc-tweaked-1.120.2.jar"), "1.120.2");
        let add = |file: &str, project, from_pack| Addon {
            file_name: file.into(),
            name: "CC: Tweaked".into(),
            project_id: project,
            enabled: true,
            from_pack,
            ..Default::default()
        };
        let mut inst = Instance {
            root: root.clone(),
            loader: "neoforge-21.1.200".into(),
            game_version: "1.21.1".into(),
            addons: vec![add("cc-tweaked-1.113.1.jar", 282001, true), add("cc-tweaked-1.120.2.jar", 0, true)],
            ..Default::default()
        };
        // Both from the pack: it ships it that way on purpose.
        assert!(super::duplicate_rows(&inst, &None, false).is_empty());
        // The newer one is the player's: the note, and the pack's copy stays.
        inst.addons[1] = add("cc-tweaked-1.120.2.jar", 1676502, false);
        let rows = super::duplicate_rows(&inst, &None, false);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["note"], "CC: Tweaked is in twice. Only 1.120.2 loads; the modpack's own copy stays and does nothing.");
        assert_eq!(rows[0]["problem"], false);
        assert_eq!(rows[0]["removable"], serde_json::json!([]), "the other copy is the pack's");
        // The pack's copy loads and the player's is the dead one: it may go.
        // Distinct length from "1.120.2" so the (len, mtime) jar cache never
        // collides when both writes land in the same filesystem timestamp tick.
        jar(&mods.join("cc-tweaked-1.120.2.jar"), "1.100.0.0");
        let rows = super::duplicate_rows(&inst, &None, false);
        assert_eq!(rows[0]["loads"], "1.113.1");
        assert_eq!(rows[0]["removable"], serde_json::json!(["cc-tweaked-1.120.2.jar"]));
        // A pack whose list can't be had: nothing says what is the player's.
        assert_eq!(super::duplicate_rows(&inst, &None, true)[0]["removable"], serde_json::json!([]));
        // Fabric refuses the pair: a problem, still never the pack's copy.
        inst.loader = "fabric-0.16.0".into();
        let rows = super::duplicate_rows(&inst, &None, false);
        assert_eq!(rows[0]["problem"], true);
        assert_eq!(rows[0]["removable"], serde_json::json!(["cc-tweaked-1.120.2.jar"]), "the player's copy goes, the pack's stays");
        // Neither is the pack's: one stays.
        inst.addons[0] = add("cc-tweaked-1.113.1.jar", 5, false);
        assert_eq!(super::duplicate_rows(&inst, &None, false)[0]["removable"].as_array().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A server set up from a server pack has no marks, only the pack's own
    /// list: a jar the pack ships loose is the pack's there too, in the
    /// "in twice" note, its removal offer and Update all.
    #[test]
    fn a_jar_the_pack_ships_loose_is_the_packs_on_an_unmarked_server() {
        use hopper_core::instances::{Addon, Instance};
        use hopper_core::modpack::PackMods;
        use std::io::Write;
        let root = std::env::temp_dir().join(format!("hopperd-shipped-loose-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mods")).unwrap();
        for v in ["1.2.0", "1.3.0"] {
            let mut z = zip::ZipWriter::new(std::fs::File::create(root.join(format!("mods/gadgets-{v}.jar"))).unwrap());
            z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
            write!(z, "[[mods]]\nmodId=\"gadgets\"\nversion=\"{v}\"\n").unwrap();
            z.finish().unwrap();
        }
        let pack = Some(PackMods::Files { projects: [7].into(), jars: ["mods/gadgets-1.2.0.jar".to_string()].into() });
        // No site knows it, or Modrinth matched it by its checksum.
        for project in [0, hopper_core::modrinth::num_id("GADGET01")] {
            let add = |file: &str| Addon { file_name: file.into(), name: "Gadgets".into(), project_id: project, enabled: true, ..Default::default() };
            let inst = Instance {
                root: root.clone(),
                loader: "neoforge-21.1.200".into(),
                game_version: "1.21.1".into(),
                addons: vec![add("gadgets-1.2.0.jar"), add("gadgets-1.3.0.jar")],
                ..Default::default()
            };
            assert!(super::pack_mod(&pack, &inst.addons[0]) && !super::pack_mod(&pack, &inst.addons[1]));
            let rows = super::duplicate_rows(&inst, &pack, false);
            assert_eq!(rows[0]["note"], "Gadgets is in twice. Only 1.3.0 loads; the modpack's own copy stays and does nothing.");
            assert_eq!(rows[0]["removable"], serde_json::json!([]));
        }
        // The pack lists the older one and ships the newer, which nothing has
        // a record of: both are the pack's, so there is nothing to say.
        let pack = Some(PackMods::Files { projects: [7].into(), jars: ["mods/gadgets-1.3.0.jar".to_string()].into() });
        let listed = Addon { file_name: "gadgets-1.2.0.jar".into(), name: "Gadgets".into(), project_id: 7, enabled: true, ..Default::default() };
        let inst = Instance { root: root.clone(), loader: "neoforge-21.1.200".into(), game_version: "1.21.1".into(), addons: vec![listed], ..Default::default() };
        assert!(super::duplicate_rows(&inst, &pack, false).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pack_mods_are_offered_marked_as_the_packs() {
        use hopper_core::cf::File;
        use hopper_core::install::Update;
        use hopper_core::instances::{Addon, Instance};
        use hopper_core::modpack::PackMods;
        let a = |id: u64, f: &str, from_pack: bool| Addon { project_id: id, file_name: f.into(), from_pack, ..Default::default() };
        let up = |id: u64, from: &str, to: &str| Update { project_id: id, name: String::new(), from: from.into(), file: File { file_name: to.into(), ..Default::default() } };
        let ups = [
            up(1, "pack-1.0.jar", "pack-1.1.jar"),
            up(2, "pack2-2.0.jar", "pack2-2.1.jar"),
            up(3, "mine-1.0.jar", "mine-1.1.jar"),
            // Hopper's note of the file is old, the jar isn't.
            up(4, "same-3.0.jar", "same-3.0.jar"),
        ];
        let ids = |o: Vec<(&Update, &Addon, bool)>| o.iter().map(|(u, _, pack)| (u.project_id, *pack)).collect::<Vec<_>>();
        // A server made from a server pack: nothing marked, the manifest lists 1 and 2.
        let mut inst = Instance {
            addons: vec![a(1, "pack-1.0.jar", false), a(2, "pack2-2.0.jar", false), a(3, "mine-1.0.jar", false), a(4, "same-3.0.jar", false)],
            ..Default::default()
        };
        assert_eq!(ids(super::offered(&inst, &Some(PackMods::Listed([1, 2].into_iter().collect())), &ups)), [(1, true), (2, true), (3, false)]);
        // A pack mod switched to another version is still the pack's.
        let switched = Instance { addons: vec![a(1, "pack-0.9.jar", false)], ..Default::default() };
        let ups_sw = [up(1, "pack-0.9.jar", "pack-1.1.jar")];
        assert_eq!(ids(super::offered(&switched, &Some(PackMods::Listed([1].into_iter().collect())), &ups_sw)), [(1, true)]);
        // Marked when Hopper installed the pack.
        inst.addons[0].from_pack = true;
        inst.addons[1].from_pack = true;
        assert_eq!(ids(super::offered(&inst, &Some(PackMods::Marked), &ups)), [(1, true), (2, true), (3, false)]);
        // No pack list and no marks: every mod is the player's.
        inst.addons[0].from_pack = false;
        inst.addons[1].from_pack = false;
        assert_eq!(ids(super::offered(&inst, &None, &ups)), [(1, false), (2, false), (3, false)]);
    }

    /// The last check as the panel keeps it: mods 1 and 2 are the pack's.
    fn checked() -> (hopper_core::instances::Instance, Option<hopper_core::modpack::PackMods>, Vec<serde_json::Value>) {
        use hopper_core::instances::{Addon, Instance};
        use hopper_core::modpack::PackMods;
        let a = |id: u64, f: &str| Addon { project_id: id, file_name: f.into(), ..Default::default() };
        let inst = Instance { addons: vec![a(1, "pack-1.0.jar"), a(2, "pack2-2.0.jar"), a(3, "mine-1.0.jar")], ..Default::default() };
        let pack = Some(PackMods::Listed([1, 2].into_iter().collect()));
        let offer = |id: u64, from: &str, pack: bool| serde_json::json!({ "project_id": id.to_string(), "from_file": from, "file_id": (id * 10).to_string(), "pack": pack });
        (inst, pack, vec![offer(1, "pack-1.0.jar", true), offer(2, "pack2-2.0.jar", true), offer(3, "mine-1.0.jar", false)])
    }

    /// A server with one CurseForge mod on 8.5, and files of it by id.
    fn behind() -> (hopper_core::instances::Instance, impl Fn(u64) -> hopper_core::cf::File) {
        use hopper_core::instances::{Addon, Instance};
        let a = Addon { project_id: 1, file_id: 85, name: "Mod".into(), file_name: "mod-8.5.jar".into(), release_type: 1, ..Default::default() };
        let file = |id: u64| hopper_core::cf::File { id, mod_id: 1, file_name: format!("mod-{}.{}.jar", id / 10, id % 10), release_type: 1, ..Default::default() };
        (Instance { addons: vec![a], ..Default::default() }, file)
    }

    fn offer(pid: u64, file_id: u64) -> serde_json::Value {
        serde_json::json!({ "project_id": pid.to_string(), "from_file": "mod-8.5.jar", "file_id": file_id.to_string(), "to": format!("8.{}", file_id % 10) })
    }

    fn listed(v: &[serde_json::Value]) -> Vec<(&str, &str)> {
        v.iter().map(|u| (u["project_id"].as_str().unwrap(), u["file_id"].as_str().unwrap())).collect()
    }

    #[test]
    fn a_newer_file_seen_in_versions_joins_the_list() {
        let (inst, file) = behind();
        let files = [file(86), file(87)];
        // No list yet: none is made up.
        assert!(!super::note_offer("fresh-none", &inst, 1, &files));
        assert!(super::cached_updates("fresh-none").is_none());
        // The check offered 8.6: the row now offers 8.7, which Update installs.
        super::keep_updates("fresh-old", vec![offer(1, 86), offer(2, 20)]);
        assert!(super::note_offer("fresh-old", &inst, 1, &files));
        let v = super::cached_updates("fresh-old").unwrap();
        assert_eq!(listed(&v), [("2", "20"), ("1", "87")]);
        assert_eq!((v[1]["to"].as_str(), v[1]["from_file"].as_str()), (Some("8.7"), Some("mod-8.5.jar")));
        assert_eq!(super::wanted(&inst, &None, &v, &[1], None)[0].2, Some(87));
        // Opening it again changes nothing.
        assert!(!super::note_offer("fresh-old", &inst, 1, &files));
        // The check missed the mod altogether.
        super::keep_updates("fresh-missed", Vec::new());
        assert!(super::note_offer("fresh-missed", &inst, 1, &files));
        assert_eq!(listed(&super::cached_updates("fresh-missed").unwrap()), [("1", "87")]);
    }

    #[test]
    fn a_later_check_keeps_what_was_found_until_installed() {
        let (mut inst, _) = behind();
        let last = [offer(1, 87)];
        let after = |inst: &hopper_core::instances::Instance, mut new: Vec<serde_json::Value>| {
            super::keep_found(inst, &mut new, &last);
            new.iter().map(|u| u["file_id"].as_str().unwrap().to_string()).collect::<Vec<_>>()
        };
        // The stale answer: nothing, or the older file.
        assert_eq!(after(&inst, Vec::new()), ["87"]);
        assert_eq!(after(&inst, vec![offer(1, 86)]), ["87"]);
        // A newer answer wins.
        assert_eq!(after(&inst, vec![offer(1, 88)]), ["88"]);
        // Locked, installed, or removed: it goes.
        inst.addons[0].locked = true;
        assert!(after(&inst, Vec::new()).is_empty());
        inst.addons[0].locked = false;
        inst.addons[0].file_id = 87;
        inst.addons[0].file_name = "mod-8.7.jar".into();
        assert!(after(&inst, Vec::new()).is_empty());
        inst.addons.clear();
        assert!(after(&inst, Vec::new()).is_empty());
    }

    fn body(ids: &[u64], pack: bool) -> super::UpdateBody {
        super::UpdateBody { project_ids: ids.to_vec(), pack }
    }

    fn picked(b: &super::UpdateBody) -> Vec<(u64, Option<u64>)> {
        let (inst, pack, cached) = checked();
        let allow = super::pack_allowed(b).unwrap();
        super::wanted(&inst, &pack, &cached, &b.project_ids, allow).into_iter().map(|(p, _, f)| (p, f)).collect()
    }

    #[test]
    fn update_all_never_touches_pack_mods() {
        // What Update all sends: every offered id, the pack's too.
        assert_eq!(picked(&body(&[1, 2, 3], false)), [(3, Some(30))]);
        // A pack mod named on its own without `pack` is still left alone.
        assert!(picked(&body(&[1], false)).is_empty());
        // `pack` with several ids is refused, so it can't become Update all.
        assert!(super::pack_allowed(&body(&[1, 3], true)).is_err());
        assert!(super::pack_allowed(&body(&[1, 2], true)).is_err());
        assert!(super::pack_allowed(&body(&[], true)).is_err());
    }

    #[test]
    fn one_pack_mod_updates_when_asked_for_on_its_own() {
        assert_eq!(picked(&body(&[1], true)), [(1, Some(10))]);
        // A mod added on top updates the same either way.
        assert_eq!(picked(&body(&[3], true)), [(3, Some(30))]);
        // Only the named one: the other pack mod stays the pack's.
        let (inst, pack, _) = checked();
        let a2 = &inst.addons[1];
        assert!(!super::may_change(&pack, a2, Some(1)));
        assert!(super::may_change(&pack, a2, Some(2)));
        // A body from an older client (no `pack`) reads as false.
        let old: super::UpdateBody = serde_json::from_str(r#"{"project_ids":["1","3"]}"#).unwrap();
        assert!(!old.pack);
    }

    #[test]
    fn older_clients_get_no_pack_offers() {
        let (_, _, cached) = checked();
        let ids = |v: Vec<serde_json::Value>| v.iter().map(|u| u["project_id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(ids(super::shown_offers(cached.clone(), false)), ["3"]);
        assert_eq!(ids(super::shown_offers(cached, true)), ["1", "2", "3"]);
    }
}
