//! Running a server day to day: its server.properties, Java memory and
//! flags, players, backups and schedule; and making new servers.

use crate::api::{ApiError, ApiResult, bad, not_found, require};
use crate::servers::Entry;
use crate::App;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use hopper_core::hosting::backup;
use hopper_core::hosting::settings_api::{self, java_install, jvm_view, target_of};
use hopper_core::hosting::{self, JvmArgs, Schedule};
use hopper_core::java::Side;
use hopper_core::jvm_advice;
use hopper_core::jvm_args::{self, Pick, Target};
use hopper_core::jvm_editor;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/v1/servers/{id}/properties", get(get_props).put(put_props))
        .route("/api/v1/servers/{id}/jvm", get(get_jvm).put(put_jvm))
        .route("/api/v1/servers/{id}/jvm/preview", post(preview_jvm))
        .route("/api/v1/servers/{id}/players", get(players).post(player_action))
        .route("/api/v1/servers/{id}/schedule", get(get_schedule).put(put_schedule))
        .route("/api/v1/servers/create", post(create))
        .route("/api/v1/meta/minecraft", get(mc_versions))
        .route("/api/v1/meta/autopick", get(autopick))
        .route("/api/v1/meta/loaders/{mc}", get(loader_versions))
}

fn entry(app: &App, headers: &HeaderMap, method: &Method, id: &str) -> ApiResult<Arc<Entry>> {
    entry_who(app, headers, method, id).map(|(e, _)| e)
}

/// The server and who asked. The guard already refuses servers someone
/// doesn't have; checked here again so a route can't lose it.
fn entry_who(app: &App, headers: &HeaderMap, method: &Method, id: &str) -> ApiResult<(Arc<Entry>, crate::auth::Who)> {
    let who = require(app, headers, method)?;
    let e = app.servers.get(id).filter(|_| who.sees(id)).ok_or_else(|| not_found("server"))?;
    Ok((e, who))
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> ApiResult<T> {
    tokio::task::spawn_blocking(f).await.map_err(bad)?.map_err(|e| bad(format!("{e:#}")))
}

fn conflict(msg: impl Into<String>) -> ApiError {
    ApiError(StatusCode::CONFLICT, msg.into())
}

// ---- server.properties --------------------------------------------------------

async fn get_props(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let (e, who) = entry_who(&app, &headers, &method, &id)?;
    // Keys the relay set while the server checks accounts through it.
    let locked = crate::vps::forward::locked_keys(&app, &id);
    // Passwords only for those who may change the server's files; the rest
    // get the settings without them (and can't save, so nothing is lost).
    let all = who.sees_secrets();
    let v = blocking(move || settings_api::props(&e.root, crate::motd_live::vars(&e), &locked, |k| !all && crate::secrets::is_secret_key(k))).await?;
    Ok(Json(v))
}

#[derive(Deserialize)]
struct PropsBody {
    values: BTreeMap<String, String>,
}

async fn put_props(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<PropsBody>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let running = e.server.state().is_alive();
    let name = e.name.clone();
    let sid = e.id.clone();
    let locked = crate::vps::forward::locked_keys(&app, &sid);
    blocking(move || settings_api::save_props(&e.root, b.values, &locked)).await?;
    crate::motd_live::forget(&sid);
    log::info!("{name}: server.properties saved");
    app.refresh.notify_one();
    Ok(Json(json!({ "ok": true, "restart_needed": running })))
}

// ---- Java memory and flags -------------------------------------------------------

/// The Java arguments editor's marks for `text` (the box's lines): each
/// argument's parts, level, sentence and problems, from the same code as
/// desktop's editor. Offsets are in UTF-16 units, as the browser counts.
fn editor_spans(text: &str, target: Target) -> Value {
    let u16_at = |b: usize| text[..b].encode_utf16().count();
    let r = |r: &std::ops::Range<usize>| json!([u16_at(r.start), u16_at(r.end)]);
    let spans: Vec<Value> = jvm_editor::analyze(text, target, jvm_editor::Memory::Dropped)
        .iter()
        .map(|s| json!({
            "range": r(&s.range), "name": r(&s.name), "value": s.value.as_ref().map(r),
            "level": s.level, "explain": s.explain, "problems": s.problems,
        }))
        .collect();
    json!(spans)
}

async fn get_jvm(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let total = app.host.read().unwrap().mem_total;
    let v = blocking(move || settings_api::jvm(&e.root, total)).await?;
    Ok(Json(v))
}

async fn put_jvm(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<settings_api::JvmEdit>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let running = e.server.state().is_alive();
    blocking(move || settings_api::save_jvm(&e.root, b)).await?;
    Ok(Json(json!({ "ok": true, "restart_needed": running })))
}

#[derive(Deserialize)]
struct PreviewBody {
    /// What the page has now (nothing is saved): memory and the flags box.
    xms_mb: Option<u32>,
    xmx_mb: Option<u32>,
    #[serde(default)]
    flags_text: String,
    /// A generator pick to apply first: `{ "row": "gc", "index": 2 }` or
    /// `{ "row": "pre_touch", "on": true }`.
    pick: Option<PickBody>,
    /// An advice row to fix first (its `id`), or "all"; the answer's `text`
    /// is the flags box with it done.
    fix: Option<String>,
}

#[derive(Deserialize)]
struct PickBody {
    row: String,
    on: Option<bool>,
    index: Option<usize>,
}

/// The Memory & Java page as it would be with these values, without
/// saving: the generator (shared with desktop) applies a pick, and the
/// answer has the new flags, the rows, warnings and the command line.
async fn preview_jvm(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<PreviewBody>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let v = blocking(move || {
        let (_, install) = java_install(&e.root);
        let target = target_of(install.as_ref());
        let fixed = b.fix.as_deref().map(|f| {
            jvm_advice::fix(&b.flags_text, target, Side::Server, (f != "all").then_some(f))
        });
        let typed = JvmArgs::parse(fixed.as_deref().unwrap_or(&b.flags_text));
        let mut a = JvmArgs { flags: typed.flags, ..JvmArgs::default() };
        if let Some(xmx) = b.xmx_mb.or(typed.xmx_mb) {
            a.set_memory_range(b.xms_mb.or(typed.xms_mb), xmx);
        }
        if let Some(p) = b.pick {
            let pick = match (p.on, p.index) {
                (Some(on), _) => Pick::On(on),
                (None, Some(i)) => Pick::Index(i),
                (None, None) => anyhow::bail!("A pick needs \"on\" or \"index\"."),
            };
            let line = a.flags.iter().map(|f| hosting::jvm::quote(f)).collect::<Vec<_>>().join(" ");
            a.flags = JvmArgs::parse(&jvm_args::regenerate(&line, target, &p.row, pick)).flags;
        }
        let mut v = jvm_view(&e.root, &a, target);
        v["flags"] = json!(a.flags);
        if let Some(text) = fixed {
            v["text"] = json!(text);
        }
        // The editor's marks for the text as typed (before a pick rewrites it).
        v["spans"] = editor_spans(&b.flags_text, target);
        v["problems"] = json!(jvm_editor::problems(&b.flags_text, target, jvm_editor::Memory::Dropped));
        Ok(v)
    })
    .await?;
    Ok(Json(v))
}

// ---- players ------------------------------------------------------------------------

use hopper_core::hosting::players::names_in;

async fn players(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let props = hosting::Properties::load(&e.root.join("server.properties")).unwrap_or_default();
    let people = crate::player_ping::people(&app, &e).await;
    Ok(Json(json!({
        "online": e.server.players(),
        "people": people,
        "rcon": hopper_core::hosting::rcon::settings(&e.root).is_some(),
        "running": e.server.state().is_alive(),
        "ops": names_in(&e.root, "ops.json"),
        "whitelist": names_in(&e.root, "whitelist.json"),
        "banned": names_in(&e.root, "banned-players.json"),
        "whitelist_on": props.get("white-list").is_some_and(|v| v.trim() == "true"),
    })))
}

#[derive(Deserialize)]
struct PlayerBody {
    action: String,
    name: String,
    #[serde(default)]
    reason: String,
}


/// Ops, kicks, bans and the whitelist go through the server's own
/// commands, so it looks names up and writes its files itself.
async fn player_action(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<PlayerBody>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let cmd = hopper_core::hosting::players::command_for(&b.action, &b.name, &b.reason).map_err(|e| bad(format!("{e:#}")))?;
    if !e.server.state().is_alive() {
        return Err(conflict("Start the server to change players: it looks names up and saves the lists itself."));
    }
    e.server.command(cmd.trim()).map_err(|e| conflict(format!("{e:#}")))?;
    log::info!("{}: {}", e.name, cmd.trim());
    Ok(Json(json!({ "ok": true })))
}

// Backups: see backups_api.rs.

// ---- schedule ---------------------------------------------------------------------------

async fn get_schedule(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let s = Schedule::load(&e.root);
    let next = hopper_core::hosting::schedule::describe_next_restart(&s, hopper_core::hosting::schedule::LocalTime::now());
    let gave_up = app.scheduler.lock().unwrap().as_ref().and_then(|sc| sc.gave_up(&e.root));
    Ok(Json(json!({ "schedule": s, "next_restart": next, "gave_up": gave_up,
                    "last_backup": backup::last_scheduled(&e.root) })))
}

async fn put_schedule(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(mut s): Json<Schedule>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    if s.daily_restart.as_deref().is_some_and(|t| t.trim().is_empty()) {
        s.daily_restart = None;
    }
    s.validate().map_err(bad)?;
    s.warn_minutes.sort_unstable_by(|a, b| b.cmp(a));
    s.warn_minutes.dedup();
    s.save(&e.root).map_err(|e| bad(format!("{e:#}")))?;
    log::info!("{}: schedule saved", e.name);
    Ok(Json(json!({ "ok": true })))
}

// ---- new servers ----------------------------------------------------------------------------

async fn mc_versions(State(app): State<Arc<App>>, headers: HeaderMap, method: Method) -> ApiResult<Json<Value>> {
    require(&app, &headers, &method)?;
    let v = blocking(hopper_core::hosting::create::release_versions).await?;
    Ok(Json(json!({ "versions": v })))
}

/// The Minecraft version and mod system a new server starts with (the same
/// defaults as desktop's New instance).
/// Never fails: with no data it is the usual pick.
async fn autopick(State(app): State<Arc<App>>, headers: HeaderMap, method: Method) -> ApiResult<Json<Value>> {
    require(&app, &headers, &method)?;
    let p = blocking(|| Ok(hopper_core::autopick::auto_pick())).await?;
    Ok(Json(json!(p)))
}

async fn loader_versions(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(mc): Path<String>,
) -> ApiResult<Json<Value>> {
    require(&app, &headers, &method)?;
    Ok(Json(blocking(move || settings_api::loader_versions(&mc)).await?))
}

#[derive(Deserialize)]
struct CreateBody {
    name: String,
    mc_version: String,
    /// vanilla, paper, purpur, fabric, quilt, neoforge, forge.
    loader: String,
    #[serde(default)]
    loader_version: String,
    memory_mb: Option<u32>,
    port: Option<u16>,
    #[serde(default)]
    motd: String,
    /// Address players join it by ("survival.mc.example.com"); empty: none.
    #[serde(default)]
    address: String,
    /// The person creating it agreed to the Minecraft EULA in the form.
    accept_eula: bool,
    /// Start it once it's made.
    #[serde(default)]
    start: bool,
    /// The server's picture, base64 (from an instance in Hopper).
    #[serde(default)]
    icon: String,
}

/// A picture sent with a create request. Anything that isn't one is passed
/// over later, when the server gets its picture.
pub(crate) fn sent_icon(base64: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.decode(base64).ok().filter(|b| !b.is_empty())
}

/// The server type a create body asks for.
fn server_loader(kind: &str, version: &str) -> Result<hopper_core::hosting::ServerLoader, String> {
    use hopper_core::hosting::ServerLoader;
    if !version.is_empty() && !hosting::create::valid_version(version) {
        return Err(format!("{version} isn't a version."));
    }
    let opt = (!version.is_empty()).then(|| version.to_string());
    Ok(match kind {
        "vanilla" => ServerLoader::Vanilla,
        "paper" => ServerLoader::Paper(opt),
        "purpur" => ServerLoader::Purpur(opt),
        "fabric" => ServerLoader::Fabric(opt),
        "quilt" => ServerLoader::Quilt(opt),
        "neoforge" => ServerLoader::NeoForge(opt.ok_or("Pick a NeoForge version.")?),
        "forge" => ServerLoader::Forge(opt.ok_or("Pick a Forge version.")?),
        other => return Err(format!("Hopper Server can't make {other} servers.")),
    })
}

async fn create(State(app): State<Arc<App>>, headers: HeaderMap, method: Method, Json(b): Json<CreateBody>) -> ApiResult<Json<Value>> {
    use hopper_core::hosting::CreateOptions;
    require(&app, &headers, &method)?;
    if !b.accept_eula {
        return Err(bad("Agree to the Minecraft EULA to make a server."));
    }
    let Some(root) = app.cfg.read().unwrap().servers_root.clone() else {
        return Err(bad("Set the servers folder first (hopperd --servers-root)."));
    };
    let loader = server_loader(&b.loader, b.loader_version.trim()).map_err(bad)?;
    // Vanilla's is looked up in Mojang's list, where old snapshots have spaces.
    if b.loader != "vanilla" && !hosting::create::valid_version(&b.mc_version) {
        return Err(bad("That isn't a Minecraft version."));
    }
    let address = match b.address.trim() {
        "" => None,
        a => Some(hopper_core::hosting::router::clean_address(a).map_err(bad)?),
    };
    if let Some(a) = &address
        && let Some(other) = crate::router::taken_by(&app, a, None)
    {
        return Err(bad(format!("{other} already has {a}.")));
    }
    // Behind the router, a server needs a port other than the router's.
    let router_port = { let c = app.cfg.read().unwrap(); c.router.enabled.then_some(c.router.port) };
    let auto_port = match (b.port, router_port) {
        (None, Some(rp)) => crate::router::free_port(&app, None).filter(|_| hopper_core::hosting::suggest_port(&root) == rp),
        _ => None,
    };
    let title = format!("Making {}", b.name.trim());
    let a = app.clone();
    let job = crate::pack_api::spawn(&app, title, move |job| {
        let java = settings_api::java_for(&b.mc_version, job)?;
        let mut o = CreateOptions::new(b.name.trim(), &root, &b.mc_version, loader, &java);
        if let Some(m) = b.memory_mb {
            o.memory_mb = m;
        }
        if let Some(p) = b.port.or(auto_port) {
            o.port = p;
        }
        if !b.motd.trim().is_empty() {
            o.motd = b.motd.trim().to_string();
        }
        o.accept_eula = true;
        o.icon = sent_icon(&b.icon);
        let folder = hopper_core::hosting::create_server(&o, job)?;
        if let Some(addr) = address {
            hopper_core::hosting::router::RouteSettings { addresses: vec![addr], ..Default::default() }.save(&folder)?;
            a.router.changed();
        }
        a.rescan();
        a.refresh.notify_one();
        let id = a.servers.list().into_iter().find(|e| e.root == folder).map(|e| e.id.clone());
        log::info!("made {}", folder.display());
        job.detail("Ready");
        if b.start {
            crate::servers_admin::start_new(&a, &folder);
        }
        Ok(json!({ "id": id, "path": folder }))
    });
    Ok(Json(json!({ "job": job })))
}

#[cfg(test)]
mod tests {
    #[test]
    fn names() {
        assert!(hopper_core::hosting::players::valid_name("Steve") && hopper_core::hosting::players::valid_name("a_b_9"));
        assert!(!hopper_core::hosting::players::valid_name("x y") && !hopper_core::hosting::players::valid_name("Steve;op me") && !hopper_core::hosting::players::valid_name(""));
    }

    #[test]
    fn server_types() {
        use hopper_core::hosting::ServerLoader;
        assert_eq!(super::server_loader("paper", "").unwrap(), ServerLoader::Paper(None));
        assert_eq!(super::server_loader("purpur", "2329").unwrap(), ServerLoader::Purpur(Some("2329".into())));
        assert_eq!(super::server_loader("forge", "47.4.10").unwrap(), ServerLoader::Forge("47.4.10".into()));
        assert!(super::server_loader("forge", "").is_err());
        assert!(super::server_loader("forge", "47/../x").is_err());
        assert!(super::server_loader("neoforge", "..").is_err());
        assert!(super::server_loader("neoforge", "21.1.1\" & calc").is_err());
        assert!(super::server_loader("bukkit", "").is_err());
    }
}
