//! Modpack updates for a server, run here next to the server's files as
//! jobs: `/servers/{id}/pack/plan`, `/servers/{id}/pack/apply`, then
//! `/jobs/{job}` for progress and the result.
//!
//! Two kinds of callers:
//! - Hopper desktop sends the instance and the pack file itself, and gets
//!   the whole [`ServerPlan`] back to review and send to `apply`.
//! - The web panel asks `/servers/{id}/pack/check` which pack the server
//!   runs and which versions are newer, then plans with just a file id.
//!   The plan stays here; the browser gets a summary, picks the files
//!   both sides changed, and applies it by the plan job's id.
//!
//! Which pack a server runs comes from the server pack record Hopper
//! writes when it builds or updates a server from one, else from the
//! [`LINK`] written when the panel makes a server from a pack without
//! one, else from the server's `hopper.json`.

use crate::api::{ApiError, ApiResult, bad, not_found, require, require_owner};
use crate::servers::Entry;
use crate::App;
use axum::extract::{DefaultBodyLimit, FromRequest, Path, Query, Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use hopper_core::cf;
use hopper_core::instances::{self, Instance, PackRef};
use hopper_core::server_pack_update::{self as spu, ServerPlan};
use hopper_core::{modrinth, source};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path as FsPath;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/v1/servers/{id}/pack/check", get(check))
        .route("/api/v1/servers/{id}/pack/changelog", get(changelog))
        .route("/api/v1/servers/{id}/pack/plan", post(plan))
        .route("/api/v1/servers/{id}/pack/diff", get(diff))
        // A desktop older than plans kept by id sends the whole plan: a big
        // pack's is megabytes, past axum's 2 MB default.
        .route("/api/v1/servers/{id}/pack/apply", post(apply).layer(DefaultBodyLimit::max(APPLY_MAX_BODY)))
        .route("/api/v1/settings/pack-switch", get(switch_setting).put(set_switch_setting))
        .route("/api/v1/pack-updates", get(all_updates))
        .route("/api/v1/jobs/{job}", get(job))
        .route("/api/v1/jobs/{job}/cancel", post(cancel))
}

/// Uses the desktop's CurseForge key when this panel has none.
fn ensure_cf_key(key: &str) {
    if !key.is_empty() && cf::api_key().is_none() {
        cf::set_session_key(key);
    }
}

/// Runs `work` as a job; its result (as JSON) is kept for `/jobs/{id}`.
pub(crate) fn spawn<T: serde::Serialize>(
    app: &Arc<App>,
    title: String,
    work: impl FnOnce(&hopper_core::jobs::Job) -> anyhow::Result<T> + Send + 'static,
) -> u64 {
    let job = app.jobs.start(title);
    let id = job.id();
    if let Some(server) = crate::security::REQUEST_SERVER.try_with(|s| s.clone()).ok().flatten() {
        app.job_servers.note(id.to_string(), server);
    }
    let a = app.clone();
    std::thread::spawn(move || {
        let r = work(&job);
        if let Ok(v) = &r {
            a.results.lock().unwrap().insert(id, serde_json::to_value(v).unwrap_or(Value::Null));
        }
        if let Err(e) = &r {
            log::warn!("job {id}: {e:#}");
        }
        job.finish(&r);
    });
    id
}

/// Which server each job was started for: the server of the request that
/// started it, or for a node's job the server the main relayed it to. Read
/// by `security::job_refusal`, so someone limited to some servers follows
/// only their servers' jobs. The newest `MAX_NOTED` are kept (a job lives
/// minutes).
#[derive(Default)]
pub struct JobServers(Mutex<(HashMap<String, String>, std::collections::VecDeque<String>)>);
const MAX_NOTED: usize = 4096;

impl JobServers {
    pub(crate) fn note(&self, job: String, server: String) {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let (map, order) = &mut *g;
        if map.insert(job.clone(), server).is_none() {
            order.push_back(job);
        }
        while order.len() > MAX_NOTED {
            if let Some(old) = order.pop_front() {
                map.remove(&old);
            }
        }
    }

    pub(crate) fn of(&self, job: &str) -> Option<String> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).0.get(job).cloned()
    }
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> ApiResult<T> {
    tokio::task::spawn_blocking(f).await.map_err(bad)?.map_err(|e| bad(format!("{e:#}")))
}

fn entry(app: &App, headers: &HeaderMap, method: &Method, id: &str) -> ApiResult<Arc<Entry>> {
    require(app, headers, method)?;
    app.servers.get(id).ok_or_else(|| not_found("server"))
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

// ---- which pack a server runs ----------------------------------------------------------------

// The link file and its record live in hopper-core, so Hopper desktop
// writes the same one for servers it hosts.
pub use hopper_core::hosting::pack_link::{PackLink, link_new_server, read as read_link, write as write_link};

/// The pack `root` runs, newest record first: the server pack record
/// (updated by every server pack update), the panel's link, then the
/// pack in its hopper.json (made by the Mods tab, or by Hopper desktop).
fn pack_of(root: &FsPath) -> Option<PackLink> {
    if let Some(m) = spu::recorded(root).filter(|m| m.project_id != 0 && m.pack_file_id != 0 && !modrinth::is_mr(m.project_id)) {
        return Some(PackLink { source: "curseforge".into(), project: m.project_id.to_string(), file: m.pack_file_id.to_string() });
    }
    if let Some(l) = read_link(root) {
        return Some(l);
    }
    if !root.join(instances::HOPPER_FILE).is_file() {
        return None;
    }
    let p = instances::load(root)?.pack.filter(|p| p.project_id != 0 && p.file_id != 0)?;
    if modrinth::is_mr(p.project_id) {
        return (!p.mr_project.is_empty() && !p.mr_version.is_empty())
            .then(|| PackLink { source: "modrinth".into(), project: p.mr_project.clone(), file: p.mr_version.clone() });
    }
    Some(PackLink { source: "curseforge".into(), project: p.project_id.to_string(), file: p.file_id.to_string() })
}

// ---- checking for newer versions -------------------------------------------------------------

/// Each server's last check: (when, the pack file it was for, the answer).
static CHECKS: Mutex<Option<HashMap<String, (u64, String, Value)>>> = Mutex::new(None);
const CHECK_FOR: u64 = 6 * 3600;
/// A failed check is tried again sooner.
const FAILED_FOR: u64 = 1800;
/// A check of every server is running in the background.
static CHECKING_ALL: AtomicBool = AtomicBool::new(false);

fn cached(id: &str, link: &PackLink) -> Option<Value> {
    let g = CHECKS.lock().unwrap();
    let (at, file, v) = g.as_ref()?.get(id)?;
    let ttl = if v.get("error").is_some() { FAILED_FOR } else { CHECK_FOR };
    (file == &link.file && now_secs().saturating_sub(*at) < ttl).then(|| v.clone())
}

/// The pack's newer version ("8.6", picked and worded as desktop does) when
/// the last pack check found one newer than the server's. From the kept
/// check only: the Mods list never waits for the sites.
pub(crate) fn newer_label(e: &Entry) -> Option<String> {
    let link = pack_of(&e.root)?;
    hopper_core::instance_ops::newer_pack_label(&cached(&e.id, &link)?)
}

fn keep(id: &str, link: &PackLink, v: &Value) {
    CHECKS.lock().unwrap().get_or_insert_with(HashMap::new).insert(id.to_string(), (now_secs(), link.file.clone(), v.clone()));
}

pub(crate) fn forget(id: &str) {
    if let Some(m) = CHECKS.lock().unwrap().as_mut() {
        m.remove(id);
    }
}

/// Minecraft from a file's game versions ("1.21.1" among "NeoForge", ...).
fn mc_of(game_versions: &[String]) -> String {
    game_versions
        .iter()
        .find(|g| g.starts_with(|c: char| c.is_ascii_digit()) && g.contains('.'))
        .cloned()
        .unwrap_or_default()
}

fn version_json(f: &cf::File, mr: bool) -> Value {
    json!({
        "id": f.id.to_string(), "name": f.display_name, "file_name": f.file_name, "date": f.file_date,
        "type": f.release_name().to_lowercase(), "mc_version": mc_of(&f.game_versions),
        // Modrinth packs publish no server packs Hopper can update from.
        "server_files": !mr && f.server_pack_file_id.is_some_and(|i| i != 0),
    })
}

/// Looks the pack up: its name, the installed version and the newer ones
/// (newest first).
fn look_up(link: &PackLink) -> anyhow::Result<Value> {
    let mr = link.mr();
    if !mr && cf::api_key().is_none() {
        anyhow::bail!("CurseForge needs an API key to check for pack updates: add one in Settings › Mod sources.");
    }
    let (pid, fid) = link.ids()?;
    let m = source::get_mod(pid)?;
    let files: Vec<cf::File> = source::files(pid, "", cf::Loader::Any)?
        .into_iter()
        .filter(|f| f.is_server_pack != Some(true))
        .collect();
    let current = match files.iter().find(|f| f.id == fid) {
        Some(f) => f.clone(),
        None => source::file(pid, fid)?,
    };
    let mut newer: Vec<&cf::File> = files.iter().filter(|f| f.id != fid && f.file_date > current.file_date).collect();
    newer.sort_by(|a, b| b.file_date.cmp(&a.file_date));
    // Every version, for the Versions window (switching to an older one too).
    let mut all: Vec<&cf::File> = files.iter().collect();
    if !all.iter().any(|f| f.id == fid) {
        all.push(&current);
    }
    all.sort_by(|a, b| b.file_date.cmp(&a.file_date));
    let page = if !m.links.website_url.is_empty() {
        m.links.website_url.clone()
    } else if mr {
        format!("https://modrinth.com/modpack/{}", if m.slug.is_empty() { &link.project } else { &m.slug })
    } else {
        String::new()
    };
    Ok(json!({
        "pack": {
            "name": m.name, "icon": m.icon().unwrap_or_default(),
            "source": link.source, "project": link.project, "page": page,
            "current": version_json(&current, mr),
            // A server pack update needs CurseForge's server packs.
            "updatable": !mr,
        },
        "newer": newer.iter().map(|f| version_json(f, mr)).collect::<Vec<_>>(),
        "versions": all.iter().map(|f| version_json(f, mr)).collect::<Vec<_>>(),
        "checked": now_secs(),
    }))
}

/// One server's check, cached for a few hours (`force` looks again).
fn check_server(e: &Entry, force: bool) -> anyhow::Result<Value> {
    let Some(link) = pack_of(&e.root) else {
        return Ok(json!({ "pack": Value::Null, "newer": [] }));
    };
    if !force && let Some(v) = cached(&e.id, &link) {
        return match v.get("error").and_then(Value::as_str) {
            Some(err) => Err(anyhow::anyhow!("{err}")),
            None => Ok(v),
        };
    }
    match look_up(&link) {
        Ok(v) => {
            keep(&e.id, &link, &v);
            Ok(v)
        }
        Err(err) => {
            log::info!("{}: pack update check: {err:#}", e.name);
            keep(&e.id, &link, &json!({ "error": format!("{err:#}") }));
            Err(err)
        }
    }
}

async fn check(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let force = q.get("force").is_some_and(|f| f == "1");
    let mut v = blocking(move || check_server(&e, force)).await?;
    v["running"] = json!(app.servers.get(&id).is_some_and(|e| e.server.state().is_alive()));
    Ok(Json(v))
}

/// Servers with a newer pack version, from the cached checks: `{ id: {
/// from, to, count } }`. Servers whose check is old are checked in the
/// background, for the next call.
async fn all_updates(State(app): State<Arc<App>>, headers: HeaderMap, method: Method) -> ApiResult<Json<Value>> {
    let who = require(&app, &headers, &method)?;
    let mut out = serde_json::Map::new();
    let mut stale = Vec::new();
    // Only the servers this one may see (a scoped token or user).
    for e in app.servers.list().into_iter().filter(|e| who.sees(&e.id)) {
        let Some(link) = pack_of(&e.root) else { continue };
        match cached(&e.id, &link) {
            Some(v) => {
                if let Some(n) = v["newer"].as_array().filter(|n| !n.is_empty()) {
                    out.insert(e.id.clone(), json!({ "from": v["pack"]["current"]["name"], "to": n[0]["name"], "count": n.len() }));
                }
            }
            None => stale.push(e),
        }
    }
    if !stale.is_empty() && !CHECKING_ALL.swap(true, Ordering::SeqCst) {
        std::thread::spawn(move || {
            for e in stale {
                let _ = check_server(&e, false);
            }
            CHECKING_ALL.store(false, Ordering::SeqCst);
        });
    }
    Ok(Json(json!({ "servers": out })))
}

// ---- planning ---------------------------------------------------------------------------------

/// Plans made here, by job id: (server id, plan). One per server, the
/// newest. Kept until an update with it went through, so a retry after a
/// failed one applies the very same plan.
static PLANS: Mutex<Option<HashMap<u64, (String, ServerPlan)>>> = Mutex::new(None);

/// Most a desktop's apply sends: the whole plan, from desktops older than
/// plans kept by id.
const APPLY_MAX_BODY: usize = 32 << 20;

fn keep_plan(job: u64, server: &str, p: ServerPlan) {
    let mut g = PLANS.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    m.retain(|_, (s, _)| s != server);
    m.insert(job, (server.to_string(), p));
}

fn plan_of(job: u64, server: &str) -> Option<ServerPlan> {
    with_plan(job, server, ServerPlan::clone)
}

fn drop_plan(job: u64) {
    if let Some(m) = PLANS.lock().unwrap().as_mut() {
        m.remove(&job);
    }
}

fn with_plan<T>(job: u64, server: &str, f: impl FnOnce(&ServerPlan) -> T) -> Option<T> {
    let g = PLANS.lock().unwrap();
    let (s, p) = g.as_ref()?.get(&job)?;
    (s == server).then(|| f(p))
}

#[derive(Deserialize)]
struct PlanBody {
    /// Desktop: the instance the server runs and the pack file.
    #[serde(default)]
    inst: Option<Instance>,
    #[serde(default)]
    pack: Option<cf::File>,
    /// Web: the pack file id to update to (the server's own pack).
    #[serde(default)]
    file: Option<String>,
    /// Compare with the server's changes. Desktop: old desktops don't send
    /// it, and always compared. Web: off unless asked (a quick update, as
    /// desktop does by default).
    #[serde(default)]
    compare: Option<bool>,
    #[serde(default)]
    cf_key: String,
    /// The desktop's "keep downloaded packs" days, for this panel's cache.
    #[serde(default)]
    keep_days: Option<u32>,
}

/// Days a downloaded pack stays here when the desktop doesn't say.
const KEEP_DAYS: u32 = 30;

async fn plan(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<PlanBody>,
) -> ApiResult<Json<Value>> {
    require(&app, &headers, &method)?;
    let e = app.servers.get(&id).ok_or_else(|| not_found("server"))?;
    ensure_cf_key(&b.cf_key);
    let keep_days = b.keep_days.unwrap_or(KEEP_DAYS);
    let web_compare = b.compare.unwrap_or(false);
    let compare = b.compare.unwrap_or(true);
    if let (Some(inst), Some(pack)) = (b.inst, b.pack) {
        let title = format!("Comparing {} with {}", e.name, pack.display_name);
        let job = spawn(&app, title, move |job| {
            let server = hopper_core::server::load(&e.root);
            let r = spu::plan(&server, &inst, &pack, compare, job);
            hopper_core::modpack::prune_packs_older_than(keep_days);
            // Kept here too: the desktop applies it by this job's id.
            if let Ok(p) = &r {
                keep_plan(job.id(), &e.id, p.clone());
            }
            r
        });
        return Ok(Json(json!({ "job": job })));
    }
    let file: u64 = b.file.as_deref().map(str::trim).and_then(|f| f.parse().ok()).ok_or_else(|| bad("Which pack version?"))?;
    let link = pack_of(&e.root).ok_or_else(|| bad(format!("{} isn't linked to a modpack.", e.name)))?;
    if link.mr() {
        return Err(bad("Modrinth packs don't publish server packs, so Hopper can't update this server in place."));
    }
    if cf::api_key().is_none() {
        return Err(bad("CurseForge needs an API key: add one in Settings › Mod sources."));
    }
    let title = format!("Comparing {} with its pack's update", e.name);
    let job = spawn(&app, title, move |job| {
        let (pid, cur) = link.ids()?;
        job.detail("Looking the pack up");
        let pack = cf::file(pid, file)?;
        anyhow::ensure!(pack.mod_id == pid, "That file isn't from this server's pack.");
        anyhow::ensure!(
            pack.server_pack_file_id.is_some_and(|i| i != 0),
            "The author of {} didn't publish a server pack for it, so Hopper can't update the server from it.",
            pack.display_name
        );
        let mut inst = crate::mods_api::instance_of(&e)?;
        // The pack the server runs, as recorded (hopper.json may be older).
        let marker = spu::recorded(&e.root).filter(|m| m.project_id == pid && m.server_pack_file_id != 0);
        let server_pack = match marker {
            Some(m) => m.server_pack_file_id,
            None => cf::file(pid, cur).ok().and_then(|f| f.server_pack_file_id).unwrap_or(0),
        };
        let old = inst.pack.take().unwrap_or_default();
        inst.pack = Some(PackRef { project_id: pid, file_id: cur, server_pack_file_id: server_pack, ..old });
        let server = hopper_core::server::load(&e.root);
        let p = spu::plan(&server, &inst, &pack, web_compare, job)?;
        hopper_core::modpack::prune_packs_older_than(keep_days);
        let out = summary(job.id(), &p);
        keep_plan(job.id(), &e.id, p);
        Ok(out)
    });
    Ok(Json(json!({ "job": job })))
}

#[derive(Deserialize)]
struct SwitchQuery {
    #[serde(default)]
    server: Option<String>,
}

/// How switching a server's pack version treats its changes: the default
/// (clean or not) and, with `?server=`, that server's own choice.
async fn switch_setting(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<SwitchQuery>,
) -> ApiResult<Json<Value>> {
    require(&app, &headers, &method)?;
    let cfg = app.cfg.read().unwrap();
    let clean = q
        .server
        .as_deref()
        .and_then(|id| cfg.pack_update_clean.get(id).copied())
        .unwrap_or(cfg.clean_pack_updates);
    Ok(Json(json!({ "compare": cfg.compare_before_switch, "clean_default": cfg.clean_pack_updates, "clean": clean })))
}

#[derive(Deserialize)]
struct SwitchBody {
    #[serde(default)]
    compare: Option<bool>,
    /// The default for servers that haven't picked (owner only).
    #[serde(default)]
    clean_default: Option<bool>,
    /// One server's choice: `server` with `clean`.
    #[serde(default)]
    server: Option<String>,
    #[serde(default)]
    clean: Option<bool>,
}

async fn set_switch_setting(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Json(b): Json<SwitchBody>,
) -> ApiResult<Json<Value>> {
    // The defaults are the owner's; a server's own choice anyone who may
    // update it.
    if b.compare.is_some() || b.clean_default.is_some() {
        require_owner(&app, &headers, &method)?;
    } else {
        require(&app, &headers, &method)?;
    }
    if let Some(id) = &b.server
        && app.servers.get(id).is_none()
    {
        return Err(not_found("server"));
    }
    let mut cfg = app.cfg.write().unwrap();
    if let Some(c) = b.compare {
        cfg.compare_before_switch = c;
    }
    if let Some(c) = b.clean_default {
        cfg.clean_pack_updates = c;
    }
    if let (Some(id), Some(c)) = (b.server, b.clean) {
        cfg.pack_update_clean.insert(id, c);
    }
    cfg.save(&app.data_dir).map_err(|e| bad(format!("{e:#}")))?;
    Ok(Json(json!({ "ok": true })))
}

/// What the web panel shows of a plan.
fn summary(plan_id: u64, p: &ServerPlan) -> Value {
    let sections = hopper_core::packsections::Sections::of(&p.plan);
    let pack_only = if p.plan.base_known { hopper_core::packsections::pack_only(&p.plan) } else { Vec::new() };
    json!({
        "plan": plan_id.to_string(),
        "target": { "id": p.pack.id.to_string(), "name": p.pack.display_name },
        "server_pack": p.plan.file.file_name,
        "base": p.base, "base_assumed": p.base_assumed, "base_known": p.plan.base_known,
        "loader": p.loader.as_ref().map(|(from, to)| json!({ "from": from, "to": to })),
        "mods_note": p.mods_note,
        "kept": p.kept,
        "compared": p.plan.compared,
        // Something the defaults can't settle: an update without a
        // preview stops and shows the plan.
        "needs_say": p.plan.needs_say(),
        "mods": p.plan.mods.iter().map(mod_json).collect::<Vec<_>>(),
        // Mods on the server's own versions: kept unless the update resets them.
        "kept_versions": p.kept_versions.iter().map(mod_json).collect::<Vec<_>>(),
        "your_mods": p.plan.your_mods.iter().map(mod_json).collect::<Vec<_>>(),
        "your_files": p.plan.your_files,
        "mod_made": p.plan.mod_made,
        "needed": p.plan.needed.iter().map(|n| json!({
            "file": n.file, "name": n.name, "project": n.project.to_string(), "icon": n.icon,
            "by": n.by, "by_project": n.by_project.to_string(), "by_icon": n.by_icon,
        })).collect::<Vec<_>>(),
        "files": p.plan.files,
        // The mod each file to pick for belongs to, for its icon and page.
        "owners": p.plan.owners.iter().map(|(rel, o)| (rel.clone(), json!({
            "name": o.name, "icon": o.icon, "project": o.project.to_string(),
        }))).collect::<serde_json::Map<String, Value>>(),
        "take": p.plan.default_take(),
        // A clean update's picks: every differing file takes the pack's.
        "clean_take": p.plan.clean_take(),
        // Keep my changes, laid out as desktop does: settings, pack content
        // folded into folders, and (compared) the files only the pack changed.
        "sections": sections,
        "pack_only": &pack_only,
        "pack_only_line": hopper_core::packsections::breakdown(&pack_only),
        "keep_local": p.plan.conflicts().filter(|f| hopper_core::packdiff::keep_local(&f.rel)).map(|f| &f.rel).collect::<Vec<_>>(),
        // Each listed file's name as words.
        "names": p.plan.conflicts().map(|f| &f.rel).chain(pack_only.iter().flat_map(|g| &g.rels))
            .map(|r| (r.clone(), Value::from(hopper_core::packsections::friendly_name(r))))
            .collect::<serde_json::Map<String, Value>>(),
    })
}

fn mod_json(m: &hopper_core::packdiff::ModChange) -> Value {
    json!({
        "name": m.name, "from": m.from, "to": m.to, "action": m.action, "icon": m.icon,
        "project": m.project.to_string(),
    })
}

/// The changelogs of the versions an update to `file` brings (newest
/// first; the installed version's alone when it brings none), and the
/// pack author's advice on updating picked out of them.
async fn changelog(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let file: Option<u64> = q.get("file").and_then(|f| f.trim().parse().ok());
    let v = blocking(move || {
        let link = pack_of(&e.root).ok_or_else(|| anyhow::anyhow!("{} isn't linked to a modpack.", e.name))?;
        let (pid, cur) = link.ids()?;
        let inst = crate::mods_api::instance_of(&e)?;
        let update = match file {
            Some(f) if f != cur => Some(source::file(pid, f)?),
            _ => None,
        };
        let (entries, all) = hopper_core::install::changelogs(&inst, pid, cur, update.as_ref(), true)?;
        let new: Vec<_> = entries.iter().filter(|e| !e.installed).collect();
        let shown: Vec<_> = if new.is_empty() { entries.iter().collect() } else { new };
        let md: Vec<String> = shown.iter().map(|e| hopper_core::richtext::to_markdown(&e.blocks)).collect();
        let advice = hopper_core::richtext::advice(md.iter().map(String::as_str));
        Ok(json!({
            "advice": advice,
            // "lines" and "short" are what the web UI folds a long changelog by,
            // read here so it counts exactly as Hopper desktop does.
            "entries": shown.iter().zip(&md).map(|(e, md)| json!({
                "name": e.name, "date": e.date, "release": e.release,
                "lines": hopper_core::changelog_trim::text_lines(md),
                "short": hopper_core::changelog_trim::is_short(md),
                "server_files": all.iter().find(|f| f.display_name == e.name).is_some_and(|f| f.has_server_files()),
                "blocks": crate::browse_api::blocks_json(&e.blocks),
            })).collect::<Vec<_>>(),
        }))
    })
    .await?;
    Ok(Json(v))
}

/// A file both sides changed: a diff from the server's copy to the pack's.
async fn diff(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let plan: u64 = q.get("plan").and_then(|p| p.parse().ok()).ok_or_else(|| bad("Which plan?"))?;
    let rel = q.get("rel").cloned().ok_or_else(|| bad("Which file?"))?;
    let p = with_plan(plan, &id, |p| p.plan.clone()).ok_or_else(|| bad("That comparison is gone: compare again."))?;
    if !p.files.iter().any(|f| f.rel == rel) {
        return Err(bad("That file isn't in the update."));
    }
    let root = e.root.clone();
    let d = blocking(move || p.diff(&root, &rel)).await?;
    let d = d.map(|mut s| {
        if s.len() > 200_000 {
            let mut cut = 200_000;
            while !s.is_char_boundary(cut) {
                cut -= 1;
            }
            s.truncate(cut);
            s.push_str("\n… (cut short)");
        }
        s
    });
    Ok(Json(json!({ "diff": d })))
}

// ---- applying ---------------------------------------------------------------------------------

#[derive(Deserialize)]
struct ApplyBody {
    /// Desktops before plans kept by id: the whole plan, its mod choices
    /// made.
    #[serde(default)]
    plan: Option<ServerPlan>,
    /// The plan job's id: the web panel, and desktops since plans are kept.
    #[serde(default)]
    plan_id: Option<String>,
    /// Conflicting files where the pack's copy wins.
    #[serde(default)]
    take: HashSet<String>,
    /// Dropped mods one of the server's own mods needs, kept (their files).
    #[serde(default)]
    keep: HashSet<String>,
    /// Mods on the server's own versions go to the pack's too.
    #[serde(default)]
    reset_versions: bool,
    /// Desktop: the paired instance's picks for the server's files.
    #[serde(default)]
    carry: Vec<spu::CarryFile>,
    /// Desktop: answer with the full report, not the web panel's summary.
    #[serde(default)]
    report: bool,
    #[serde(default)]
    cf_key: String,
    #[serde(default)]
    keep_days: Option<u32>,
}

async fn apply(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    req: Request,
) -> ApiResult<Json<Value>> {
    // Signed in first: this route takes a large body, which nobody else
    // gets to send.
    require(&app, &headers, &method)?;
    let Json(b) = Json::<ApplyBody>::from_request(req, &()).await.map_err(|e| ApiError(e.status(), e.body_text()))?;
    let e = app.servers.get(&id).ok_or_else(|| not_found("server"))?;
    if e.server.state().is_alive() {
        return Err(ApiError(StatusCode::CONFLICT, format!("{} is running. Stop it first.", e.name)));
    }
    ensure_cf_key(&b.cf_key);
    // A desktop with the whole plan sends `report` too only since plans
    // are kept; older ones sent a plan alone.
    let web = !b.report && b.plan.is_none();
    let plan_job = b.plan_id.as_deref().and_then(|p| p.trim().parse::<u64>().ok());
    let plan = match (b.plan, plan_job) {
        (Some(p), _) => p,
        // Never another plan in its place: a retry applies what was reviewed.
        (None, Some(job)) => plan_of(job, &id).ok_or_else(|| bad("That comparison is gone (Hopper Server restarted since?): compare again."))?,
        (None, None) => return Err(bad("Which update?")),
    };
    let picks = spu::Picks { take: b.take, keep: b.keep, reset_versions: b.reset_versions, carry: b.carry };
    log::info!("{}: updating from {}", e.name, plan.plan.file.display_name);
    let title = format!("{} → {}", e.name, plan.pack.display_name);
    let keep_days = b.keep_days.unwrap_or(KEEP_DAYS);
    let job = spawn(&app, title, move |job| {
        let server = hopper_core::server::load(&e.root);
        // NeoForge's installer runs with the server's own Java.
        let java = server.java.clone().map(std::path::PathBuf::from).unwrap_or_else(|| "java".into());
        let r = spu::apply(&server, &plan, &picks, "127.0.0.1", &java, None, job);
        hopper_core::modpack::prune_packs_older_than(keep_days);
        let r = r?;
        // Done with: a failed update keeps it for the retry.
        if let Some(j) = plan_job {
            drop_plan(j);
        }
        after_update(&e, &plan);
        if !web {
            return Ok(serde_json::to_value(&r)?);
        }
        let backups = r.backups.as_ref().map(|b| b.strip_prefix(&e.root).unwrap_or(b).to_string_lossy().replace('\\', "/"));
        Ok(json!({
            "summary": r.summary(), "mods": r.mods, "files": r.files, "removed": r.removed,
            "loader": r.loader.as_ref().map(|(from, to)| json!({ "from": from, "to": to })),
            "backups": backups, "version": plan.pack.display_name,
            "headline": hopper_core::jobs::pack_done_title(&e.name, &plan.pack.display_name, plan.from_file_id, plan.plan.file.id),
        }))
    });
    Ok(Json(json!({ "job": job })))
}

/// After an update: the server's hopper.json and pack link name the new
/// version, and its checks start over.
fn after_update(e: &Entry, p: &ServerPlan) {
    if e.root.join(instances::HOPPER_FILE).is_file()
        && let Some(mut inst) = instances::load(&e.root)
    {
        let old = inst.pack.take().unwrap_or_default();
        inst.pack = Some(PackRef {
            project_id: p.pack.mod_id,
            file_id: p.pack.id,
            server_pack_file_id: p.plan.file.id,
            version: p.pack.display_name.clone(),
            file_name: p.pack.file_name.clone(),
            ..old
        });
        if let Err(err) = inst.save() {
            log::warn!("{}: saving hopper.json after the pack update: {err:#}", e.name);
        }
    }
    if let Some(mut l) = read_link(&e.root).filter(|l| !l.mr()) {
        l.file = p.pack.id.to_string();
        write_link(&e.root, &l);
    }
    forget(&e.id);
    crate::mods_api::forget_updates(&e.id);
}

// ---- jobs -------------------------------------------------------------------------------------

async fn job(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(job): Path<u64>,
) -> ApiResult<Json<Value>> {
    require(&app, &headers, &method)?;
    let st = app.jobs.snapshot().into_iter().find(|j| j.id == job).ok_or_else(|| not_found("job"))?;
    let result = if st.done { app.results.lock().unwrap().remove(&job) } else { None };
    if st.done {
        app.jobs.dismiss(job);
    }
    let mut v = json!({
        "id": st.id, "title": st.title, "detail": st.detail, "progress": st.progress,
        "done": st.done, "error": st.error, "cancelled": st.cancelled, "notes": st.notes, "result": result,
    });
    if let (Some(v), Value::Object(w)) = (v.as_object_mut(), st.wire()) {
        v.extend(w);
    }
    Ok(Json(v))
}

async fn cancel(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(job): Path<u64>,
) -> ApiResult<Json<Value>> {
    require(&app, &headers, &method)?;
    app.jobs.cancel(job);
    // A cancelled comparison's plan isn't wanted.
    if let Some(m) = PLANS.lock().unwrap().as_mut() {
        m.remove(&job);
    }
    Ok(Json(json!({ "ok": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The live test (2026-12-18): after a failed update the desktop's
    /// retry fell back to a quick plan and overwrote the server's edits. A
    /// kept plan stays until an update with it went through, for that
    /// server only, and a new comparison replaces it.
    #[test]
    fn a_plan_stays_until_its_update_went_through() {
        let up = hopper_core::packdiff::UpdatePlan::sample(1, 0);
        let p = ServerPlan {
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
        let (job, srv) = (9_000_001, "plans-test-a");
        keep_plan(job, srv, p.clone());
        assert!(plan_of(job, srv).is_some());
        // A failed try took a copy: it's still there for the next.
        assert!(plan_of(job, srv).is_some());
        assert!(plan_of(job, "plans-test-b").is_none(), "another server's id gets nothing");
        // A new comparison for the server replaces it.
        keep_plan(job + 1, srv, p);
        assert!(plan_of(job, srv).is_none());
        drop_plan(job + 1);
        assert!(plan_of(job + 1, srv).is_none());
    }

    #[test]
    fn an_apply_body_with_the_picks_parses() {
        let b: ApplyBody = serde_json::from_value(json!({
            "plan_id": "12", "take": ["config/a.toml"], "keep": ["x.jar"], "reset_versions": true,
            "carry": [{ "rel": "config/ae2-common.toml", "text": "a" }], "report": true,
        }))
        .unwrap();
        assert_eq!((b.plan_id.as_deref(), b.report, b.carry.len(), b.keep.len()), (Some("12"), true, 1, 1));
        // The web panel's body, as before.
        let w: ApplyBody = serde_json::from_value(json!({ "plan_id": "12", "take": [], "keep": [] })).unwrap();
        assert!(!w.report && w.plan.is_none());
    }

    #[test]
    fn pack_from_link_and_record() {
        let dir = std::env::temp_dir().join(format!("hopperd-packlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(pack_of(&dir).is_none());
        link_new_server(&dir, false, 925200, 5000001);
        let l = pack_of(&dir).unwrap();
        assert_eq!((l.source.as_str(), l.ids().unwrap()), ("curseforge", (925200, 5000001)));
        // A server pack record wins: it follows updates.
        spu::record(&dir, &spu::Marker { project_id: 925200, pack_file_id: 5000002, server_pack_file_id: 5000003, server_pack: "s.zip".into() }).unwrap();
        assert_eq!(pack_of(&dir).unwrap().ids().unwrap(), (925200, 5000002));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
