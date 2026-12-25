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
use hopper_core::hosting::motd;
use hopper_core::hosting::properties::{self, PropKind, Properties};
use hopper_core::hosting::{self, JvmArgs, JvmPreset, Schedule};
use hopper_core::java::Side;
use hopper_core::jvm_advice;
use hopper_core::jvm_args::{self, Options, Pick, Target};
use hopper_core::jvm_editor;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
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

fn spec_json(s: &properties::PropSpec) -> Value {
    let (kind, options, min, max) = match s.kind {
        PropKind::Bool => ("bool", None, None, None),
        PropKind::Int { min, max } => ("int", None, Some(min), Some(max)),
        PropKind::Enum(o) => ("enum", Some(o), None, None),
        PropKind::String => ("string", None, None, None),
    };
    json!({ "key": s.key, "label": s.label, "kind": kind, "options": options, "min": min, "max": max,
            "description": s.description, "default": s.default })
}

async fn get_props(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let (e, who) = entry_who(&app, &headers, &method, &id)?;
    // The message as a template ({pack_version}…), with the values its
    // variables have now for the preview.
    let (p, motd, vars) = blocking(move || {
        Ok((Properties::load(&e.root.join("server.properties"))?, motd::template(&e.root), crate::motd_live::vars(&e)))
    })
    .await?;
    let mut values: BTreeMap<&str, &str> = p.entries().collect();
    // Passwords only for those who may change the server's files; the rest
    // get the settings without them (and can't save, so nothing is lost).
    if !who.sees_secrets() {
        values.retain(|k, _| !crate::secrets::is_secret_key(k));
    }
    if values.contains_key("motd") || !motd.is_empty() {
        values.insert("motd", &motd);
    }
    Ok(Json(json!({
        "values": values,
        "specs": properties::COMMON.iter().map(spec_json).collect::<Vec<_>>(),
        "motd_vars": vars,
        // Keys the relay set while the server checks accounts through it.
        "locked": crate::vps::forward::locked_keys(&app, &id),
    })))
}

#[derive(Deserialize)]
struct PropsBody {
    values: BTreeMap<String, String>,
}

/// Changes keys (others stay as they are, comments too). Known keys are
/// checked first; nothing is written when one is wrong. A key left out
/// keeps its value, so a page that wasn't shown a password never wipes it.
async fn put_props(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<PropsBody>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    for (k, v) in &b.values {
        // The message has two lines; nothing else may break a line.
        let lines_ok = k == "motd" && v.lines().count() <= 2 && !v.contains('\r');
        if k.trim().is_empty() || k.contains(['=', '\n', '\r']) || (!lines_ok && v.contains(['\n', '\r'])) {
            return Err(bad(format!("\"{k}\" can't be saved")));
        }
        if let Some(s) = properties::spec(k) {
            s.validate(v).map_err(bad)?;
        }
    }
    let running = e.server.state().is_alive();
    let name = e.name.clone();
    let sid = e.id.clone();
    let mut values = b.values;
    let motd_text = values.remove("motd");
    let locked = crate::vps::forward::locked_keys(&app, &sid);
    blocking(move || {
        let path = e.root.join("server.properties");
        let mut p = Properties::load(&path)?;
        // A key the relay set stays as it is (sending it unchanged is fine).
        for (k, v) in &values {
            if let Some(why) = locked.get(k.as_str())
                && p.get(k).map(str::trim) != Some(v.trim())
            {
                anyhow::bail!("{k} can't be changed now. {why} Stop using the relay on this server, or play at home, to change it.");
            }
        }
        for (k, v) in values {
            p.set(&k, v.trim());
        }
        p.save(&path)?;
        // After the rest: {difficulty} and the like fill in from the new values.
        if let Some(t) = motd_text {
            motd::save(&e.root, &t)?;
        }
        Ok(())
    })
    .await?;
    crate::motd_live::forget(&sid);
    log::info!("{name}: server.properties saved");
    app.refresh.notify_one();
    Ok(Json(json!({ "ok": true, "restart_needed": running })))
}

// ---- Java memory and flags -------------------------------------------------------

/// The Java the server starts with (what the start script says, or the
/// one Hopper puts in place of a plain `java`), and its major version.
fn java_of(e: &Entry) -> (Option<String>, Option<u32>) {
    let (java, install) = java_install(e);
    (java, install.map(|j| j.major))
}

/// The Java the server starts with and what it is, when it can be run.
fn java_install(e: &Entry) -> (Option<String>, Option<hopper_core::java::JavaInstall>) {
    let java = hopper_core::hosting::script::launch_command(&e.root)
        .ok()
        .map(|l| l.java.to_string_lossy().into_owned())
        .or_else(|| hopper_core::server::load(&e.root).java);
    let install = java.as_deref().and_then(|j| hopper_core::java::inspect(std::path::Path::new(j)));
    (java, install)
}

/// The Java the generator writes flags for: the server's, else Java 21
/// (what a server Hopper makes gets).
fn target_of(install: Option<&hopper_core::java::JavaInstall>) -> Target {
    install.map(Target::of).unwrap_or(Target { major: Some(21), ..Target::default() })
}

/// What the Memory & Java page shows for these arguments: the generator's
/// rows, the flags it doesn't cover and how the server would start (script
/// line and args file). The problems are for the box's text, as the editor
/// shows it. Desktop shows the same rows and problems.
fn jvm_view(e: &Entry, a: &JvmArgs, target: Target) -> Value {
    let line = a.args().iter().map(|f| hosting::jvm::quote(f)).collect::<Vec<_>>().join(" ");
    let o = Options::parse(&jvm_args::without_memory(&line));
    // The script's own line and the args file apart, as the files hold
    // them, so the flags don't look written into both.
    let start = hosting::script::start_preview(&e.root, a).ok();
    json!({
        "rows": o.rows(target), "extra": o.extra,
        "problems": jvm_editor::problems(&a.flags.iter().map(|f| quote_arg(f)).collect::<Vec<_>>().join("\n"), target, jvm_editor::Memory::Dropped),
        "advice": jvm_advice::advice(&line, target, Side::Server),
        "start": start,
        "target": { "major": target.major, "graalvm": target.graalvm, "oracle": target.oracle },
    })
}

/// An argument as a line of the box: quoted when it has spaces (`flagsToText` in the page).
fn quote_arg(f: &str) -> String {
    if f.chars().any(char::is_whitespace) { format!("\"{f}\"") } else { f.to_string() }
}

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

/// The files that decide how the server starts and that exist: start
/// scripts and the JVM arguments file.
fn start_files(e: &Entry) -> Vec<&'static str> {
    hopper_core::hosting::script::SCRIPTS
        .into_iter()
        .chain([hopper_core::hosting::jvm::ARGS_FILE])
        .filter(|f| e.root.join(f).is_file())
        .collect()
}

async fn get_jvm(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let total = app.host.read().unwrap().mem_total;
    let v = blocking(move || {
        let a = JvmArgs::load(&e.root)?;
        let (java, install) = java_install(&e);
        let major = install.as_ref().map(|j| j.major);
        let view = jvm_view(&e, &a, target_of(install.as_ref()));
        let files = start_files(&e);
        let major_n = major.unwrap_or(21);
        let presets: Vec<Value> = [JvmPreset::Aikar, JvmPreset::Zgc, JvmPreset::Plain]
            .into_iter()
            .map(|p| json!({ "id": format!("{p:?}").to_lowercase(), "label": p.label(), "supported": p.supported(major_n) }))
            .collect();
        // The heap the server starts with: the last -Xmx on its command
        // line, from user_jvm_args.txt or the start script (BCG's start.bat
        // says -Xmx8G and has no args file). None: the JVM's default.
        let memory = hopper_core::hosting::script::start_info(&e.root).max_memory_mb.or(a.xmx_mb);
        let mut v = json!({
            "memory_mb": memory, "preset": format!("{:?}", a.preset()).to_lowercase(), "flags": a.flags,
            "presets": presets, "java": java, "java_major": major, "host_memory_mb": total / (1024 * 1024),
            "files": files, "xms_mb": a.xms_mb, "xmx_mb": a.xmx_mb,
            "memory_max_mb": jvm_args::memory_max_mb(total / (1024 * 1024)),
            "catalog": jvm_args::catalog().iter().map(|(t, d)| json!({ "insert": t, "detail": d })).collect::<Vec<_>>(),
        });
        if let (Value::Object(v), Value::Object(more)) = (&mut v, view) {
            v.extend(more);
        }
        Ok(v)
    })
    .await?;
    Ok(Json(v))
}

#[derive(Deserialize)]
struct JvmBody {
    memory_mb: Option<u32>,
    preset: Option<String>,
    /// The Java flags, one or more per line, replacing every flag in
    /// user_jvm_args.txt. An -Xmx / -Xms in it sets memory too.
    flags_text: Option<String>,
    /// -Xms on its own (a two-thumb slider), applied last: 0 leaves it
    /// out, above -Xmx it becomes -Xmx.
    xms_mb: Option<u32>,
}

async fn put_jvm(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<JvmBody>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let running = e.server.state().is_alive();
    blocking(move || {
        let mut a = JvmArgs::load(&e.root)?;
        if let Some(mb) = b.memory_mb {
            anyhow::ensure!((512..=262_144).contains(&mb), "Memory must be between 512 MB and 256 GB.");
            a.set_memory(mb);
            // A start script with its own -Xmx (start.bat packs) gets it too.
            hopper_core::hosting::script::set_script_memory(&e.root, mb)?;
        }
        if let Some(p) = b.preset {
            let preset = match p.as_str() {
                "aikar" => JvmPreset::Aikar,
                "zgc" => JvmPreset::Zgc,
                "plain" => JvmPreset::Plain,
                other => anyhow::bail!("Unknown preset {other}"),
            };
            let major = java_of(&e).1.unwrap_or(21);
            anyhow::ensure!(preset.supported(major), "{} needs a newer Java than this server's (Java {major}).", preset.label());
            a.set_preset(preset, major);
        }
        if let Some(t) = b.flags_text {
            let p = JvmArgs::parse(&t);
            a.flags = p.flags;
            if p.xmx_mb.is_some() {
                a.xmx_mb = p.xmx_mb;
            }
            if p.xms_mb.is_some() {
                a.xms_mb = p.xms_mb;
            }
        }
        if let Some(xms) = b.xms_mb {
            let xmx = a.xmx_mb.unwrap_or(xms.max(1024));
            a.set_memory_range(Some(xms), xmx);
        }
        // Java won't start with a minimum heap above the maximum.
        if let (Some(min), Some(max)) = (a.xms_mb, a.xmx_mb) {
            if min > max {
                a.xms_mb = Some(max);
            }
        }
        a.save(&e.root)
    })
    .await?;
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
        let (_, install) = java_install(&e);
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
        let mut v = jvm_view(&e, &a, target);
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
    let props = Properties::load(&e.root.join("server.properties")).unwrap_or_default();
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
    use hopper_core::hosting::create;
    require(&app, &headers, &method)?;
    // It becomes part of the lists' addresses.
    if !create::valid_version(&mc) {
        return Err(bad("That isn't a Minecraft version."));
    }
    // The mod loaders' lists, Paper's and Purpur's builds and Forge's
    // recommended version, fetched at once. A list that fails is left out
    // (old Minecraft versions have no NeoForge, Paper starts at 1.8...).
    let (list, paper, purpur, forge_pick) = blocking(move || {
        Ok(std::thread::scope(|s| {
            let l = s.spawn(|| hopper_core::cf::loader_versions(&mc).unwrap_or_default());
            let p = s.spawn(|| create::paper_builds(&mc).unwrap_or_default());
            let u = s.spawn(|| create::purpur_builds(&mc).unwrap_or_default());
            let f = s.spawn(|| create::forge_promoted(&mc));
            (
                l.join().unwrap_or_default(),
                p.join().unwrap_or_default(),
                u.join().unwrap_or_default(),
                f.join().ok().flatten(),
            )
        }))
    })
    .await?;
    let mut by: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for l in list {
        if let Some((kind, v)) = l.name.split_once('-') {
            by.entry(kind.to_string()).or_default().push(v.to_string());
        }
    }
    for (kind, builds) in [("paper", paper), ("purpur", purpur)] {
        if !builds.is_empty() {
            by.insert(kind.to_string(), builds);
        }
    }
    let mut recommended = serde_json::Map::new();
    // Forge's recommended version goes first, so forms pick it by default.
    if let (Some(pick), Some(forge)) = (forge_pick, by.get_mut("forge"))
        && let Some(i) = forge.iter().position(|v| *v == pick)
    {
        let v = forge.remove(i);
        forge.insert(0, v.clone());
        recommended.insert("forge".into(), json!(v));
    }
    for kind in ["paper", "purpur"] {
        if let Some(first) = by.get(kind).and_then(|b| b.first()) {
            recommended.insert(kind.into(), json!(first));
        }
    }
    Ok(Json(json!({ "loaders": by, "recommended": recommended })))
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

/// A Java that runs `mc`'s server: an installed one, else Temurin downloaded.
pub(crate) fn java_for(mc: &str, job: &hopper_core::jobs::Job) -> anyhow::Result<PathBuf> {
    use hopper_core::java;
    job.detail("Finding Java");
    let installs = java::detect(std::path::Path::new(""));
    if let Some(r) = java::best(&installs, mc, java::Side::Server) {
        return Ok(hopper_core::hosting::script::console_java(&r.install.exe));
    }
    let need = java::recommended_major(mc);
    hopper_core::javadl::install_temurin(need, hopper_core::javadl::Package::Jdk, job)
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
        let java = java_for(&b.mc_version, job)?;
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
