//! Modpack updates for a server, run here next to the server's files as
//! jobs: `/servers/{id}/pack/plan`, `/servers/{id}/pack/apply`, then
//! `/jobs/{job}` for progress and the result.
//!
//! Two kinds of callers:
//! - Hopper desktop sends the instance and the pack file, and gets the
//!   whole [`ServerPlan`] back to review and send to `apply`. Only the
//!   file's id is used: its record is looked up here.
//! - The web panel asks `/servers/{id}/pack/check` which pack the server
//!   runs and which versions are newer, then plans with just a file id.
//!   The plan stays here; the browser gets a summary, picks the files
//!   both sides changed, and applies it by the plan job's id.
//!
//! Which pack a server runs comes from the server pack record Hopper
//! writes when it builds or updates a server from one, else from the
//! [`LINK`] written when the panel makes a server from a pack without
//! one, else from the server's `hopper.json`.

use crate::api::{ApiError, ApiResult, bad, not_found, require};
use crate::servers::Entry;
use crate::App;
use axum::extract::{DefaultBodyLimit, FromRequest, Path, Query, Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use hopper_core::cf;
use hopper_core::instances::{self, Addon, Instance, PackRef};
use hopper_core::packdiff::FileAction;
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
        .route("/api/v1/servers/{id}/pack/put-back", post(put_back))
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
fn look_up(link: &PackLink, channel: u32) -> anyhow::Result<Value> {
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
    // The one a chip and an Update button name, if any.
    let offer = hopper_core::instance_ops::pack_offer(&newer, &mc_of(&current.game_versions), channel);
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
        "offer": offer.map(|f| f.id.to_string()),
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
    let channel = instances::load(&e.root).map_or(0, |i| i.settings.release_channel);
    match look_up(&link, channel) {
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
                if let Some(n) = v["newer"].as_array()
                    && let Some(offer) = n.iter().find(|f| f["id"] == v["offer"])
                {
                    out.insert(e.id.clone(), json!({ "from": v["pack"]["current"]["name"], "to": offer["name"], "count": n.len() }));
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

/// The plan kept for `server` (there is one at most).
fn kept_for(server: &str) -> Option<ServerPlan> {
    let g = PLANS.lock().unwrap();
    g.as_ref()?.values().find(|(s, _)| s == server).map(|(_, p)| p.clone())
}

/// The update `sent` asks for, rebuilt from the panel's own comparison. A
/// plan names files to move and write, so none of its paths are taken from
/// a client: `sent` only says which of `kept`'s mod changes to make.
fn chosen(mut kept: ServerPlan, sent: &ServerPlan) -> Option<ServerPlan> {
    if kept.plan.file.id != sent.plan.file.id {
        return None;
    }
    let wanted: HashSet<_> = sent.plan.mods.iter().map(|m| (m.from.as_str(), m.to.as_str())).collect();
    let asked = |from: &str, to: &str| wanted.contains(&(from, to));
    let (held, own): (Vec<_>, Vec<_>) = std::mem::take(&mut kept.kept_versions).into_iter().partition(|m| asked(&m.from, &m.to));
    kept.kept_versions = own;
    kept.plan.mods.retain(|m| asked(&m.from, &m.to));
    kept.plan.mods.extend(held);
    Some(kept)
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

/// The instance a desktop sends with a plan. It sends all of it; these are
/// the pack it runs (ids) and what the plan calls the mods.
#[derive(Deserialize)]
struct SentInstance {
    #[serde(default)]
    pack: Option<PackRef>,
    #[serde(default)]
    addons: Vec<Addon>,
}

/// The pack file a desktop sends. It sends the whole record; anything but
/// the id is left unread, as a download address from a client could be any
/// address, saved as that pack's file for every later update.
#[derive(Deserialize)]
struct SentFile {
    id: u64,
}

#[derive(Deserialize)]
struct PlanBody {
    /// Desktop: the instance the server runs and the pack file.
    #[serde(default)]
    inst: Option<SentInstance>,
    #[serde(default)]
    pack: Option<SentFile>,
    /// Web: the pack file id to update to (the server's own pack).
    #[serde(default)]
    file: Option<String>,
    /// Compare with the server's changes. On unless said otherwise, desktop
    /// and web alike: an uncompared plan lists every file that differs from
    /// the pack as an edit, which a clean update's page would then call the
    /// server's.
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

/// CurseForge's own record of `file`, a version of pack `pid` to update to.
fn pack_file(pid: u64, file: u64, job: &hopper_core::jobs::Job) -> anyhow::Result<cf::File> {
    job.detail("Looking the pack up");
    let pack = cf::file(pid, file)?;
    updates_from(pid, &pack)?;
    Ok(pack)
}

fn updates_from(pid: u64, pack: &cf::File) -> anyhow::Result<()> {
    anyhow::ensure!(pack.mod_id == pid, "That file isn't from this server's pack.");
    anyhow::ensure!(
        pack.server_pack_file_id.is_some_and(|i| i != 0),
        "The author of {} didn't publish a server pack for it, so Hopper can't update the server from it.",
        pack.display_name
    );
    Ok(())
}

/// Why a pack can't be planned at all, before a job starts.
fn plannable(modrinth: bool) -> ApiResult<()> {
    if modrinth {
        return Err(bad("Modrinth packs don't publish server packs, so Hopper can't update this server in place."));
    }
    if cf::api_key().is_none() {
        return Err(bad("CurseForge needs an API key: add one in Settings › Mod sources."));
    }
    Ok(())
}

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
    let compare = b.compare.unwrap_or(true);
    let title = format!("Comparing {} with its pack's update", e.name);
    if let (Some(sent), Some(SentFile { id: file })) = (b.inst, b.pack) {
        let from = sent.pack.unwrap_or_default();
        let pid = from.project_id;
        if pid == 0 || file == 0 {
            return Err(bad("Which pack version?"));
        }
        plannable(modrinth::is_mr(pid))?;
        let inst = Instance {
            pack: Some(PackRef { project_id: pid, server_pack_file_id: from.server_pack_file_id, ..Default::default() }),
            addons: sent.addons,
            ..Default::default()
        };
        let job = spawn(&app, title, move |job| {
            let pack = pack_file(pid, file, job)?;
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
    plannable(link.mr())?;
    let job = spawn(&app, title, move |job| {
        let (pid, cur) = link.ids()?;
        let pack = pack_file(pid, file, job)?;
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
        let p = spu::plan(&server, &inst, &pack, compare, job)?;
        hopper_core::modpack::prune_packs_older_than(keep_days);
        let out = summary(job.id(), &p);
        keep_plan(job.id(), &e.id, p);
        Ok(out)
    });
    Ok(Json(json!({ "job": job })))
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
        // A clean update's picks: every differing file takes the pack's
        // (a file the pack dropped is removed).
        "clean_take": p.plan.clean_take(),
        // The server's edits a clean update replaces or removes, in plan
        // order: what the page lists before the update.
        "clean_replaced": p.plan.replaced_edits(&p.plan.clean_take()),
        // Keep my changes, laid out as desktop does: settings, pack content
        // folded into folders, and (compared) the files only the pack changed.
        "sections": sections,
        "pack_only": &pack_only,
        "pack_only_line": hopper_core::packsections::breakdown(&pack_only),
        "keep_local": p.plan.conflicts().filter(|f| hopper_core::packdiff::keep_local(&f.rel)).map(|f| &f.rel).collect::<Vec<_>>(),
        // Each listed file's name as words: every file a pick or a clean
        // update can replace, not only the conflicts. (Only conflicts have a
        // mod in `owners`: the others show this name.)
        "names": p.plan.files.iter().filter(|f| matches!(f.action, FileAction::Conflict | FileAction::KeepYours | FileAction::Merge | FileAction::KeepDropped)).map(|f| &f.rel)
            .chain(pack_only.iter().flat_map(|g| &g.rels))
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
        (Some(p), _) => kept_for(&id).and_then(|k| chosen(k, &p)).ok_or_else(|| bad("That comparison is gone (Hopper Server restarted since?): compare again."))?,
        // Never another plan in its place: a retry applies what was reviewed.
        (None, Some(job)) => plan_of(job, &id).ok_or_else(|| bad("That comparison is gone (Hopper Server restarted since?): compare again."))?,
        (None, None) => return Err(bad("Which update?")),
    };
    let picks = spu::Picks { take: b.take, keep: b.keep, reset_versions: b.reset_versions, carry: b.carry };
    log::info!("{}: updating from {}", e.name, plan.plan.file.display_name);
    let title = format!("{} → {}", e.name, plan.pack.display_name);
    let keep_days = b.keep_days.unwrap_or(KEEP_DAYS);
    let by = crate::mods_api::changer(&app, &headers, &method);
    let job = spawn(&app, title, move |job| {
        let _by = hopper_core::actor::batch(&e.root, by);
        let server = hopper_core::server::load(&e.root);
        // The server's own edits this update replaces or removes (conflicts,
        // merges, dropped files, edited ones only the server touched), for
        // the web panel's "Put back".
        let replaced = plan.plan.replaced_edits(&picks.take);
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
        let (stamp, replaced) = replaced_files(&e.root, r.backups.as_deref(), &replaced);
        Ok(json!({
            "summary": r.summary(), "mods": r.mods, "files": r.files, "removed": r.removed,
            "loader": r.loader.as_ref().map(|(from, to)| json!({ "from": from, "to": to })),
            "stamp": stamp, "replaced": replaced,
            "backups": backups, "version": plan.pack.display_name,
            "headline": hopper_core::jobs::pack_done_title(&e.name, &plan.pack.display_name, plan.from_file_id, plan.plan.file.id),
        }))
    });
    Ok(Json(json!({ "job": job })))
}

// ---- putting the server's edits back --------------------------------------------------------

/// What the update set aside of the server's own edits (`wanted`), as the
/// web panel puts it back: the History folder's name, and each file with
/// the hash of what the update wrote in its place (so a later edit shows).
/// A file the update removed has nothing there to hash: it is marked
/// `removed`, and comes back only while nothing new is at its path.
fn replaced_files(root: &FsPath, backups: Option<&FsPath>, wanted: &[String]) -> (String, Vec<Value>) {
    let Some(dir) = backups else { return (String::new(), Vec::new()) };
    let stamp = dir.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let files = wanted
        .iter()
        .filter(|rel| dir.join(rel).is_file())
        .filter_map(|rel| {
            let now = root.join(rel);
            match hopper_core::javadl::sha256_file(&now) {
                Ok(hash) => Some(json!({ "rel": rel, "hash": hash })),
                Err(_) if !now.exists() => Some(json!({ "rel": rel, "hash": "", "removed": true })),
                // Still there but unreadable: nothing to compare later.
                Err(_) => None,
            }
        })
        .collect();
    (stamp, files)
}

#[derive(Deserialize)]
struct PutBackBody {
    /// The update's folder in History (`.hopper-backups/<stamp>`).
    stamp: String,
    files: Vec<PutBackFile>,
}

#[derive(Deserialize)]
struct PutBackFile {
    rel: String,
    /// What the update wrote there: a file that has changed since stays.
    #[serde(default)]
    hash: String,
    /// The update removed it (the pack dropped it): it comes back only
    /// while nothing is at its path.
    #[serde(default)]
    removed: bool,
}

/// What [`put_back_files`] did, file by file.
#[derive(Debug, Default, PartialEq, serde::Serialize)]
struct PutBack {
    restored: Vec<String>,
    /// Edited again after the update: left as it is.
    changed: Vec<String>,
    /// A removed file whose place has something new in it: left as it is.
    appeared: Vec<String>,
    /// History doesn't have the copy any more.
    missing: Vec<String>,
    failed: Vec<Value>,
}

/// Puts the server's own copies of `files` back from what update `stamp`
/// set aside. History's own undo does each one: what is there now goes to
/// History first, so this can be undone too. Every path is checked to stay
/// inside the server folder before anything is touched.
fn put_back_files(inst: &mut Instance, stamp: &str, files: &[PutBackFile]) -> anyhow::Result<PutBack> {
    use hopper_core::hosting::files::{is_internal, resolve};
    let root = inst.root.clone();
    anyhow::ensure!(stamp.parse::<u64>().is_ok_and(|n| n.to_string() == stamp), "That update isn't in History.");
    let stash = root.join(hopper_core::sync::BACKUP_DIR).join(stamp).join("server-pack-update");
    anyhow::ensure!(stash.is_dir(), "That update's copies aren't in History any more.");
    let mut work = Vec::new();
    for f in files {
        let rel = f.rel.replace('\\', "/");
        let first = rel.trim_start_matches('/').split('/').next().unwrap_or_default();
        anyhow::ensure!(!is_internal(first) && first != hopper_core::sync::BACKUP_DIR, "{rel} isn't a file the update replaced.");
        work.push((resolve(&stash, &rel)?, resolve(&root, &rel)?, rel, f.hash.as_str(), f.removed));
    }
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let mut out = PutBack::default();
    for (src, dest, rel, was, removed) in work {
        if !src.is_file() {
            out.missing.push(rel);
            continue;
        }
        // The update took this file away: only an empty place gets it back.
        if removed && dest.exists() {
            out.appeared.push(rel);
            continue;
        }
        if dest.is_file() && !was.is_empty() && hopper_core::javadl::sha256_file(&dest).is_ok_and(|now| now != was) {
            out.changed.push(rel);
            continue;
        }
        let saved = hopper_core::backups::Saved {
            name: src.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            size: src.metadata().map_or(0, |m| m.len()),
            path: src,
            restore_to: rel.clone(),
            download: false,
            src: None,
            change: hopper_core::backups::Change::Removed,
            now: None,
            now_site: "",
            reason: String::new(),
            who: None,
            batch: String::new(),
            via: String::new(),
            put_back: false,
            record: None,
        };
        match hopper_core::undo::undo(inst, &saved) {
            Ok(_) => out.restored.push(rel),
            Err(err) => out.failed.push(json!({ "rel": rel, "error": format!("{err:#}") })),
        }
    }
    // What the put back set aside reads as such in History.
    if !out.restored.is_empty() {
        hopper_core::backups::mark_reason(&root, since, "Put back after the update");
    }
    Ok(out)
}

/// "Put back ticked" after a clean update: the server's own copies of the
/// ticked files come back from History.
async fn put_back(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<PutBackBody>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    if b.files.is_empty() {
        return Err(bad("Tick the files to put back."));
    }
    let running = e.server.state().is_alive();
    let by = crate::mods_api::changer(&app, &headers, &method);
    let done = blocking(move || {
        let _by = hopper_core::actor::batch(&e.root, by);
        let mut inst = crate::mods_api::instance_of(&e)?;
        put_back_files(&mut inst, &b.stamp, &b.files)
    })
    .await?;
    let mut v = serde_json::to_value(done).map_err(bad)?;
    v["restart_needed"] = json!(running);
    Ok(Json(v))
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

    // ---- the web panel's clean update, and putting the server's edits back ----

    use crate::cross_origin_tests::{OWN, T, body, call, cookie_login, panel_with, user_cookie};
    use axum::http::StatusCode;

    const OLD: [(&str, &str); 4] = [("config/a.toml", "server's a\n"), ("config/b.toml", "server's b\n"), ("config/c.toml", "server's c\n"), ("config/sub/d.toml", "server's d\n")];

    /// Every test panel's server has the same id, and kept plans are one per
    /// server: these tests take turns.
    static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn panel() -> T {
        panel_with(crate::TlsInfo { fingerprint: "AA:BB".into(), ca_pem: String::new() })
    }

    fn sha(path: &FsPath) -> String {
        hopper_core::javadl::sha256_file(path).unwrap()
    }

    /// A server with four edited config files, and a kept plan (made as the
    /// web panel's compare would) that takes the pack's copy of all four
    /// and adds one file. The pack is a real zip, so `apply` really runs.
    fn updating(t: &T, plan_job: u64) -> std::path::PathBuf {
        let root = t.app.servers.get(&t.server).unwrap().root.clone();
        std::fs::write(root.join("server.properties"), "server-port=1\nlevel-name=world\n").unwrap();
        for (rel, text) in OLD {
            std::fs::create_dir_all(root.join(rel).parent().unwrap()).unwrap();
            std::fs::write(root.join(rel), text).unwrap();
        }
        let zip = t.dir.join(format!("pack-{plan_job}.zip"));
        let mut w = zip::ZipWriter::new(std::fs::File::create(&zip).unwrap());
        for (rel, _) in OLD {
            w.start_file(rel, zip::write::SimpleFileOptions::default()).unwrap();
            std::io::Write::write_all(&mut w, format!("pack's {rel}\n").as_bytes()).unwrap();
        }
        w.start_file("config/new.toml", zip::write::SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(&mut w, b"new\n").unwrap();
        w.finish().unwrap();
        let mut up = hopper_core::packdiff::UpdatePlan::sample(0, 0);
        up.mods.clear();
        up.files = OLD
            .iter()
            .map(|(rel, _)| hopper_core::packdiff::FileChange { rel: rel.to_string(), action: FileAction::Conflict })
            .chain([hopper_core::packdiff::FileChange { rel: "config/new.toml".into(), action: FileAction::Add }])
            .collect();
        let pack = up.file.clone();
        let p = ServerPlan { pack, plan: up, loader: None, base: None, base_assumed: false, mods_note: None, kept: Default::default(), kept_versions: Vec::new(), from_file_id: 0, plan_id: None };
        // The zip's place is private to hopper-core: set it through the plan's JSON.
        let mut v = serde_json::to_value(&p).unwrap();
        v["plan"]["new_zip"] = json!(zip);
        v["plan"]["prefixes"] = json!([""]);
        keep_plan(plan_job, &t.server, serde_json::from_value(v).unwrap());
        root
    }

    /// A whole plan from a client only picks among the panel's own mod
    /// changes: its paths and its pack zip are never used.
    #[test]
    fn a_sent_plan_brings_no_paths_of_its_own() {
        use hopper_core::packdiff::{ModChange, UpdatePlan};
        let change = |from: &str, to: &str| ModChange { from: from.into(), to: to.into(), ..Default::default() };
        let mut up = UpdatePlan::sample(1, 0);
        up.mods = vec![change("a-1.jar", "a-2.jar"), change("b.jar", "")];
        let pack = up.file.clone();
        let kept = ServerPlan { pack, plan: up, loader: None, base: None, base_assumed: false, mods_note: None, kept: Default::default(), kept_versions: vec![change("c-1.jar", "c-2.jar")], from_file_id: 0, plan_id: None };
        let mut sent = kept.clone();
        sent.plan.mods = vec![change("a-1.jar", "a-2.jar"), change("c-1.jar", "c-2.jar"), change("../x", "")];
        sent.plan.files = vec![hopper_core::packdiff::FileChange { rel: "../x".into(), action: FileAction::Remove }];
        let got = chosen(kept.clone(), &sent).unwrap();
        assert_eq!(got.plan.mods.iter().map(|m| m.from.as_str()).collect::<Vec<_>>(), ["a-1.jar", "c-1.jar"]);
        assert!(got.plan.files.iter().all(|f| f.rel != "../x"));
        sent.plan.file.id += 1;
        assert!(chosen(kept, &sent).is_none(), "another pack file's comparison");
    }

    async fn send(t: &T, cookie: &str, method: &'static str, path: String, json: Value) -> (StatusCode, Value) {
        let (s, _, b) = call(method, path).origin(OWN).h("cookie", format!("hopperd_session={cookie}")).h("x-hopperd", "1").json(json).send(t).await;
        (s, body(&b))
    }

    async fn finished(t: &T, cookie: &str, job: u64) -> Value {
        for _ in 0..500 {
            let (_, _, b) = call("GET", format!("/api/v1/jobs/{job}")).origin(OWN).h("cookie", format!("hopperd_session={cookie}")).send(t).await;
            let v = body(&b);
            if v["done"] == true {
                return v;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("the update didn't finish");
    }

    /// What a desktop of any version sends: the whole instance and record.
    fn sent_plan(url: &str, project: u64, file: u64) -> Value {
        let inst = Instance {
            pack: Some(PackRef { project_id: project, file_id: 7, server_pack_file_id: 8, ..Default::default() }),
            addons: vec![Addon { file_name: "a.jar".into(), name: "A".into(), ..Default::default() }],
            ..Default::default()
        };
        let pack = cf::File {
            id: file,
            mod_id: project,
            display_name: "sent name".into(),
            file_name: "../../x.zip".into(),
            download_url: Some(url.into()),
            server_pack_file_id: Some(9),
            ..Default::default()
        };
        json!({ "inst": inst, "pack": pack, "compare": true, "cf_key": "", "keep_days": 30 })
    }

    #[test]
    fn a_plan_reads_only_ids_from_a_sent_record() {
        let b: PlanBody = serde_json::from_value(sent_plan("http://127.0.0.1:1/x.zip", 5, 6)).unwrap();
        // No room for an address: the type holds nothing else.
        let SentFile { id } = b.pack.unwrap();
        let inst = b.inst.unwrap();
        let from = inst.pack.unwrap();
        assert_eq!((id, from.project_id, from.server_pack_file_id, inst.addons.len()), (6, 5, 8, 1));
    }

    #[test]
    fn only_a_file_of_the_pack_with_server_files_is_planned() {
        let f = |mod_id, sp| cf::File { mod_id, server_pack_file_id: sp, ..Default::default() };
        assert!(updates_from(5, &f(5, Some(9))).is_ok());
        assert!(updates_from(5, &f(6, Some(9))).is_err());
        assert!(updates_from(5, &f(5, Some(0))).is_err() && updates_from(5, &f(5, None)).is_err());
    }

    /// The address in a sent record is never asked, whoever sends it, and
    /// planning takes at least an Admin.
    #[tokio::test]
    async fn a_plan_never_asks_a_sent_address() {
        use crate::auth::Role;
        let _turn = TURN.lock().await;
        let t = panel();
        let path = || format!("/api/v1/servers/{}/pack/plan", t.server);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/x.zip", listener.local_addr().unwrap());
        // Ids CurseForge has nothing for.
        let sent = || sent_plan(&url, 4_000_000_001, 4_000_000_002);

        let (s, _, _) = call("POST", path()).origin(OWN).h("x-hopperd", "1").json(sent()).send(&t).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        for (name, role) in [("vi", Role::Viewer), ("op", Role::Operator)] {
            t.app.auth.user_create(name, "userpass12", role, vec![]).unwrap();
            let c = user_cookie(&t, name, "userpass12").await;
            assert_eq!(send(&t, &c, "POST", path(), sent()).await.0, StatusCode::FORBIDDEN, "{name}");
        }

        let owner = cookie_login(&t).await;
        // No pack, or a Modrinth one: refused before any lookup.
        assert_eq!(send(&t, &owner, "POST", path(), sent_plan(&url, 0, 6)).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(send(&t, &owner, "POST", path(), sent_plan(&url, 1 << 63 | 5, 6)).await.0, StatusCode::BAD_REQUEST);
        // Without a CurseForge key on this PC it's refused at once; with
        // one, the lookup finds nothing.
        let (s, v) = send(&t, &owner, "POST", path(), sent()).await;
        if s == StatusCode::OK {
            let job = v["job"].as_u64().or_else(|| v["job"].as_str()?.parse().ok()).unwrap();
            let v = finished(&t, &owner, job).await;
            assert!(v["error"].as_str().is_some_and(|e| !e.is_empty()), "{v}");
            assert!(plan_of(job, &t.server).is_none());
        } else {
            assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
        }
        assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock, "the sent address was asked");
    }

    /// The whole clean update through the router, then "Put back ticked":
    /// exactly the ticked files come back, a file edited again since stays,
    /// a copy History lost is named, and the put back is in History.
    #[tokio::test]
    async fn a_clean_update_then_put_back_restores_exactly_the_ticked_files() {
        let _turn = TURN.lock().await;
        let t = panel();
        let root = updating(&t, 9_100_001);
        let cookie = cookie_login(&t).await;
        let was: Vec<String> = OLD.iter().map(|(rel, _)| sha(&root.join(rel))).collect();
        let take: Vec<&str> = OLD.iter().map(|(rel, _)| *rel).collect();
        let (s, b) = send(&t, &cookie, "POST", format!("/api/v1/servers/{}/pack/apply", t.server), json!({ "plan_id": "9100001", "take": take })).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let done = finished(&t, &cookie, b["job"].as_u64().unwrap()).await;
        assert!(done["error"].is_null(), "{done}");
        let r = &done["result"];
        // The pack's copies are in place, with the hashes the panel reports.
        let packs: Vec<String> = OLD.iter().map(|(rel, _)| sha(&root.join(rel))).collect();
        assert!(packs.iter().zip(&was).all(|(a, b)| a != b));
        assert_eq!(std::fs::read_to_string(root.join("config/a.toml")).unwrap(), "pack's config/a.toml\n");
        assert_eq!(std::fs::read_to_string(root.join("config/new.toml")).unwrap(), "new\n");
        let replaced = r["replaced"].as_array().unwrap();
        assert_eq!(replaced.len(), 4, "{r}");
        for (f, pack) in replaced.iter().zip(&packs) {
            assert_eq!(f["hash"], pack.as_str());
        }
        assert!(r["stamp"].as_str().is_some_and(|s| s.parse::<u64>().is_ok()), "{r}");
        let stamp = r["stamp"].as_str().unwrap().to_string();

        // b was edited again after the update; c isn't ticked.
        std::fs::write(root.join("config/b.toml"), "edited again\n").unwrap();
        let ticked = json!({ "stamp": stamp, "files": [
            { "rel": "config/a.toml", "hash": packs[0] },
            { "rel": "config/b.toml", "hash": packs[1] },
            { "rel": "config/gone.toml", "hash": "" },
        ] });
        let (s, b) = send(&t, &cookie, "POST", format!("/api/v1/servers/{}/pack/put-back", t.server), ticked).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!((b["restored"].clone(), b["changed"].clone(), b["missing"].clone()), (json!(["config/a.toml"]), json!(["config/b.toml"]), json!(["config/gone.toml"])));
        assert_eq!(sha(&root.join("config/a.toml")), was[0], "the server's own copy, byte for byte");
        assert_eq!(std::fs::read_to_string(root.join("config/b.toml")).unwrap(), "edited again\n", "left alone");
        assert_eq!(sha(&root.join("config/c.toml")), packs[2], "not ticked: still the pack's");
        // The pack's copy it replaced is in History, to put back in turn.
        let set = hopper_core::backups::history(&root);
        let put = set.iter().flat_map(|s| &s.files).filter(|f| f.restore_to == "config/a.toml" && std::fs::read(&f.path).ok().as_deref() == Some(b"pack's config/a.toml\n".as_slice())).count();
        assert_eq!(put, 1, "the replaced pack copy is in History");
    }

    /// The files a compared plan sorts differently: both sides edited
    /// (Conflict), only the server edited (KeepYours), only rewritten by a
    /// mod (KeepYours, not an edit), merged (Merge) and dropped by the pack
    /// but edited here (KeepDropped).
    const MIXED: [(&str, FileAction, &str); 5] = [
        ("config/both.toml", FileAction::Conflict, "server's both\n"),
        ("config/only.toml", FileAction::KeepYours, "server's only\n"),
        ("config/rewritten.toml", FileAction::KeepYours, "rewritten\n"),
        ("config/merged.toml", FileAction::Merge, "server's merged\n"),
        ("config/dropped.toml", FileAction::KeepDropped, "server's dropped\n"),
    ];

    /// A server with those files, and a kept, compared plan for it (as the
    /// panel's compare makes it) over a real zip.
    fn updating_mixed(t: &T, plan_job: u64, base_known: bool) -> std::path::PathBuf {
        let root = t.app.servers.get(&t.server).unwrap().root.clone();
        std::fs::write(root.join("server.properties"), "server-port=1\nlevel-name=world\n").unwrap();
        std::fs::create_dir_all(root.join("config")).unwrap();
        let zip = t.dir.join(format!("pack-{plan_job}.zip"));
        let mut w = zip::ZipWriter::new(std::fs::File::create(&zip).unwrap());
        for (rel, action, text) in MIXED {
            std::fs::write(root.join(rel), text).unwrap();
            if action != FileAction::KeepDropped {
                w.start_file(rel, zip::write::SimpleFileOptions::default()).unwrap();
                std::io::Write::write_all(&mut w, format!("pack's {rel}\n").as_bytes()).unwrap();
            }
        }
        w.finish().unwrap();
        let mut up = hopper_core::packdiff::UpdatePlan::sample(0, 0);
        up.mods.clear();
        up.base_known = base_known;
        up.compared = true;
        up.files = MIXED.iter().map(|(rel, action, _)| hopper_core::packdiff::FileChange { rel: rel.to_string(), action: *action }).collect();
        let pack = up.file.clone();
        let p = ServerPlan { pack, plan: up, loader: None, base: None, base_assumed: false, mods_note: None, kept: Default::default(), kept_versions: Vec::new(), from_file_id: 0, plan_id: None };
        let mut v = serde_json::to_value(&p).unwrap();
        v["plan"]["new_zip"] = json!(zip);
        v["plan"]["prefixes"] = json!([""]);
        v["plan"]["your_edits"] = json!(["config/only.toml"]);
        v["plan"]["merged"] = json!({ "config/merged.toml": "merged\n".as_bytes() });
        keep_plan(plan_job, &t.server, serde_json::from_value(v).unwrap());
        root
    }

    /// A clean update takes the pack's copy of the files only the server
    /// edited, of merges, and drops a file the pack dropped: what the page
    /// lists beforehand is what it reports afterwards, and Put back brings
    /// each one back (the dropped one too, unless something new is there).
    #[tokio::test]
    async fn a_clean_update_lists_replaces_and_puts_back_kept_merged_and_dropped_files() {
        let _turn = TURN.lock().await;
        let t = panel();
        let root = updating_mixed(&t, 9_100_004, true);
        let cookie = cookie_login(&t).await;
        let was = |rel: &str| sha(&root.join(rel));
        let before: Vec<String> = MIXED.iter().map(|(rel, _, _)| was(rel)).collect();
        // What the page shows before the update.
        let (plan, take) = with_plan(9_100_004, &t.server, |p| (summary(9_100_004, p), p.plan.clean_take())).unwrap();
        let listed = ["config/both.toml", "config/only.toml", "config/merged.toml", "config/dropped.toml"];
        assert_eq!(plan["clean_replaced"], json!(listed), "a file a mod only rewrote isn't an edit");
        assert_eq!(plan["clean_take"].as_array().unwrap().len(), 5);
        for (rel, ..) in MIXED {
            assert!(plan["names"][rel].is_string(), "{rel} has a name for the page");
        }
        let take: Vec<String> = take.into_iter().collect();
        let (s, b) = send(&t, &cookie, "POST", format!("/api/v1/servers/{}/pack/apply", t.server), json!({ "plan_id": "9100004", "take": take })).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let done = finished(&t, &cookie, b["job"].as_u64().unwrap()).await;
        assert!(done["error"].is_null(), "{done}");
        let r = &done["result"];
        let read = |rel: &str| std::fs::read_to_string(root.join(rel)).ok();
        for rel in ["config/both.toml", "config/only.toml", "config/rewritten.toml", "config/merged.toml"] {
            assert_eq!(read(rel).unwrap(), format!("pack's {rel}\n"), "{rel}");
        }
        assert_eq!(read("config/dropped.toml"), None, "the pack dropped it: removed");
        let replaced: Vec<&str> = r["replaced"].as_array().unwrap().iter().map(|f| f["rel"].as_str().unwrap()).collect();
        assert_eq!(replaced, listed, "{r}");
        let dropped = &r["replaced"][3];
        assert_eq!((dropped["removed"].clone(), dropped["hash"].clone()), (json!(true), json!("")), "a removed file is listed, marked");
        let stamp = r["stamp"].as_str().unwrap().to_string();
        // Something new at the dropped file's path by now: it is left alone.
        std::fs::write(root.join("config/dropped.toml"), "something new\n").unwrap();
        let (s, b) = send(&t, &cookie, "POST", format!("/api/v1/servers/{}/pack/put-back", t.server), json!({ "stamp": stamp, "files": [r["replaced"][3]] })).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!((b["appeared"].clone(), b["restored"].clone()), (json!(["config/dropped.toml"]), json!([])), "{b}");
        assert_eq!(read("config/dropped.toml").unwrap(), "something new\n");
        std::fs::remove_file(root.join("config/dropped.toml")).unwrap();
        // The rest comes back byte for byte.
        let (s, b) = send(&t, &cookie, "POST", format!("/api/v1/servers/{}/pack/put-back", t.server), json!({ "stamp": stamp, "files": r["replaced"] })).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["restored"].as_array().unwrap().len(), 4, "{b}");
        for (i, (rel, ..)) in MIXED.iter().enumerate() {
            if *rel == "config/rewritten.toml" {
                assert_eq!(read(rel).unwrap(), format!("pack's {rel}\n"), "not listed, so not put back");
            } else {
                assert_eq!(was(rel), before[i], "{rel} is the server's own copy again");
            }
        }
    }

    /// A removed file whose copy History kept comes back to an empty place
    /// the same way (the page's "removed" flag), and one edited after the
    /// update still stays put.
    #[tokio::test]
    async fn a_removed_file_that_is_listed_without_a_hash_comes_back_only_to_an_empty_place() {
        let _turn = TURN.lock().await;
        let t = panel();
        let root = updating_mixed(&t, 9_100_005, false);
        let cookie = cookie_login(&t).await;
        // Without a base nobody knows who edited what: the plan says so.
        assert_eq!(with_plan(9_100_005, &t.server, |p| summary(9_100_005, p)).unwrap()["base_known"], false);
        let (s, b) = send(&t, &cookie, "POST", format!("/api/v1/servers/{}/pack/apply", t.server), json!({ "plan_id": "9100005", "take": ["config/dropped.toml"] })).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let r = finished(&t, &cookie, b["job"].as_u64().unwrap()).await["result"].clone();
        assert_eq!(r["replaced"], json!([{ "rel": "config/dropped.toml", "hash": "", "removed": true }]), "{r}");
        assert!(!root.join("config/dropped.toml").exists());
        let (s, b) = send(&t, &cookie, "POST", format!("/api/v1/servers/{}/pack/put-back", t.server), json!({ "stamp": r["stamp"], "files": r["replaced"] })).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["restored"], json!(["config/dropped.toml"]), "{b}");
        assert_eq!(std::fs::read_to_string(root.join("config/dropped.toml")).unwrap(), "server's dropped\n");
    }

    /// A partial failure is reported file by file: what couldn't be put
    /// back says why, and the rest still comes back.
    #[tokio::test]
    async fn a_put_back_that_fails_for_one_file_still_puts_back_the_rest() {
        let _turn = TURN.lock().await;
        let t = panel();
        let root = updating(&t, 9_100_002);
        let cookie = cookie_login(&t).await;
        let take: Vec<&str> = OLD.iter().map(|(rel, _)| rel.to_owned()).collect();
        let (_, b) = send(&t, &cookie, "POST", format!("/api/v1/servers/{}/pack/apply", t.server), json!({ "plan_id": "9100002", "take": take })).await;
        let r = finished(&t, &cookie, b["job"].as_u64().unwrap()).await["result"].clone();
        let stamp = r["stamp"].as_str().unwrap();
        // A file where d's folder belongs: that one can't be written.
        std::fs::remove_dir_all(root.join("config/sub")).unwrap();
        std::fs::write(root.join("config/sub"), "in the way").unwrap();
        let (s, b) = send(&t, &cookie, "POST", format!("/api/v1/servers/{}/pack/put-back", t.server), json!({ "stamp": stamp, "files": r["replaced"] })).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["restored"].as_array().unwrap().len(), 3, "{b}");
        let failed = b["failed"].as_array().unwrap();
        assert_eq!(failed.len(), 1, "{b}");
        assert_eq!(failed[0]["rel"], "config/sub/d.toml");
        assert!(failed[0]["error"].as_str().is_some_and(|e| !e.is_empty()));
        assert_eq!(std::fs::read_to_string(root.join("config/c.toml")).unwrap(), "server's c\n");
        assert_eq!(std::fs::read_to_string(root.join("config/sub")).unwrap(), "in the way");
    }

    /// Put back is only for someone signed in who may change the server,
    /// and only inside the server's folder.
    #[tokio::test]
    async fn put_back_checks_the_sign_in_the_role_and_every_path() {
        let _turn = TURN.lock().await;
        let t = panel();
        let root = updating(&t, 9_100_003);
        let stash = root.join(hopper_core::sync::BACKUP_DIR).join("1700000000").join("server-pack-update").join("config");
        std::fs::create_dir_all(&stash).unwrap();
        std::fs::write(stash.join("a.toml"), "kept copy").unwrap();
        let path = format!("/api/v1/servers/{}/pack/put-back", t.server);
        let good = json!({ "stamp": "1700000000", "files": [{ "rel": "config/a.toml" }] });
        // No sign-in.
        let (s, _, b) = call("POST", &path).json(good.clone()).send(&t).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        assert_eq!(body(&b)["error"], "Sign in first.");
        // A viewer and an operator may not change files.
        t.app.auth.user_create("vi", "vipass123", crate::auth::Role::Viewer, vec![]).unwrap();
        t.app.auth.user_create("op", "oppass123", crate::auth::Role::Operator, vec![]).unwrap();
        for (name, pass) in [("vi", "vipass123"), ("op", "oppass123")] {
            let c = user_cookie(&t, name, pass).await;
            let (s, _) = send(&t, &c, "POST", path.clone(), good.clone()).await;
            assert_eq!(s, StatusCode::FORBIDDEN, "{name}");
        }
        assert_eq!(std::fs::read_to_string(root.join("config/a.toml")).unwrap(), OLD[0].1, "nothing moved");
        // Paths outside the server folder, and what isn't a file the update replaced.
        let cookie = cookie_login(&t).await;
        std::fs::write(t.dir.join("outside.txt"), "not yours").unwrap();
        std::fs::write(stash.parent().unwrap().parent().unwrap().join("outside.txt"), "x").unwrap();
        for rel in ["../outside.txt", "config/../../outside.txt", "..\\..\\outside.txt", "C:/Windows/win.ini", ".hopper-backups/1700000000/server-pack-update/config/a.toml", ".hopper-trash/x"] {
            let (s, b) = send(&t, &cookie, "POST", path.clone(), json!({ "stamp": "1700000000", "files": [{ "rel": rel }] })).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{rel}: {b}");
        }
        // A leading slash is read as inside the server folder, never as the system's.
        let (s, b) = send(&t, &cookie, "POST", path.clone(), json!({ "stamp": "1700000000", "files": [{ "rel": "/etc/passwd" }] })).await;
        assert_eq!((s, b["missing"].clone()), (StatusCode::OK, json!(["/etc/passwd"])));
        for stamp in ["../1700000000", "17000000x0", "01700000000", ""] {
            let (s, _) = send(&t, &cookie, "POST", path.clone(), json!({ "stamp": stamp, "files": [{ "rel": "config/a.toml" }] })).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{stamp}");
        }
        assert_eq!(std::fs::read_to_string(t.dir.join("outside.txt")).unwrap(), "not yours");
        assert_eq!(std::fs::read_to_string(root.join("config/a.toml")).unwrap(), OLD[0].1);
        // And the same body from the owner works.
        let (s, b) = send(&t, &cookie, "POST", path.clone(), good).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(std::fs::read_to_string(root.join("config/a.toml")).unwrap(), "kept copy");
        let (s, _) = send(&t, &cookie, "POST", path, json!({ "stamp": "1700000000", "files": [] })).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "no files ticked");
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
