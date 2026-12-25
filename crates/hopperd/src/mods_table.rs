//! The Mods table's extras, as in Hopper desktop's Mods tab: every newer
//! version's changelog at once, the mods that need (or are needed by) the
//! ones being switched, bulk on / off / lock / remove, and switching a mod
//! between CurseForge and Modrinth.

use crate::App;
use crate::api::{ApiResult, bad, not_found, require, require_owner};
use crate::servers::Entry;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Method};
use axum::routing::{get, post};
use axum::{Json, Router};
use hopper_core::instances::Instance;
use hopper_core::{install, richtext, source, version_list};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/v1/servers/{id}/mods/changelogs", get(changelogs))
        .route("/api/v1/servers/{id}/mods/files-changes", get(files_changes))
        .route("/api/v1/settings/files-changes", get(files_setting).put(set_files_setting))
        .route("/api/v1/servers/{id}/mods/toggle-many", post(toggle_many))
        .route("/api/v1/servers/{id}/mods/remove-many", post(remove_many))
        .route("/api/v1/servers/{id}/mods/lock-many", post(lock_many))
        .route("/api/v1/servers/{id}/mods/switch", post(switch))
}

fn entry(app: &App, headers: &HeaderMap, method: &Method, id: &str) -> ApiResult<Arc<Entry>> {
    require(app, headers, method)?;
    app.servers.get(id).ok_or_else(|| not_found("server"))
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> ApiResult<T> {
    tokio::task::spawn_blocking(f).await.map_err(bad)?.map_err(|e| bad(format!("{e:#}")))
}

fn same_file(a: &str, b: &str) -> bool {
    a.trim_end_matches(".disabled").eq_ignore_ascii_case(b.trim_end_matches(".disabled"))
}

// ---- categories ------------------------------------------------------------

static CATS_RUNNING: AtomicBool = AtomicBool::new(false);

/// The categories known for these addons, by file name. Ones not looked up
/// yet are fetched in the background (one lookup at a time); `true` when
/// that started, so the list asks again shortly.
pub fn categories(inst: &Instance) -> (HashMap<String, Vec<String>>, bool) {
    let known = hopper_core::modmeta::load();
    let mut out = HashMap::new();
    let mut want = Vec::new();
    for a in &inst.addons {
        let Some(k) = hopper_core::modmeta::key(a) else { continue };
        match known.get(&k) {
            Some(c) => {
                out.insert(a.file_name.to_lowercase(), c.clone());
            }
            None => want.push(k),
        }
    }
    want.sort_unstable();
    want.dedup();
    let started = !want.is_empty() && !CATS_RUNNING.swap(true, Ordering::SeqCst);
    if started {
        std::thread::spawn(move || {
            for chunk in want.chunks(200) {
                let found = hopper_core::modmeta::fetch(chunk);
                hopper_core::modmeta::save(&found);
            }
            CATS_RUNNING.store(false, Ordering::SeqCst);
        });
    }
    (out, started || CATS_RUNNING.load(Ordering::SeqCst))
}

// ---- versions and changelogs ------------------------------------------------

/// Every version of a mod for this Minecraft and loader, newest first. The
/// ones after the installed one up to the update on offer, and the installed
/// one, come with their changelog (`notes`); the page asks for an older one's
/// (`/mods/changelog`) once it scrolls into view. `to`: a file the list was
/// opened on (the beta flag), listed even when the source leaves it out.
async fn changelogs(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let file = q.get("file").cloned().unwrap_or_default();
    let to: Option<u64> = q.get("to").and_then(|t| t.parse().ok());
    let sid = id.clone();
    let files_on = app.cfg.read().unwrap().files_changes;
    let v = blocking(move || {
        let inst = crate::mods_api::instance_of(&e)?;
        let a = inst
            .addons
            .iter()
            .find(|a| same_file(&a.file_name, &file))
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("Hopper doesn't know where {file} is from yet. Identify it first."))?;
        anyhow::ensure!(a.project_id != 0, "Hopper doesn't know where {file} is from yet. Identify it first.");
        // The update on offer, from the last check.
        let offer: Option<u64> = crate::mods_api::cached_updates(&sid).and_then(|ups| {
            ups.iter()
                .find(|u| u["project_id"].as_str() == Some(a.project_id.to_string().as_str()))
                .and_then(|u| u["file_id"].as_str()?.parse().ok())
        });
        let update = offer.and_then(|f| source::file(a.project_id, f).ok());
        // The last check can lag a fresh file: the newest fitting one wins.
        let (entries, mut all, update) = install::changelogs_for_offer(&inst, a.project_id, a.file_id, update.as_ref(), false)?;
        all.retain(|f| f.is_server_pack != Some(true));
        // A newer file than the list names goes into it: the table, the
        // count and Update then agree with this view.
        let list_changed = crate::mods_api::note_offer(&sid, &inst, a.project_id, &all);
        let asked = to.filter(|t| !all.iter().any(|f| f.id == *t)).and_then(|t| source::file(a.project_id, t).ok());
        let files = version_list::with_missing(all, entries.iter().map(|e| e.file.clone()).chain(asked));
        // File ids only order CurseForge files: GitHub and Modrinth files
        // are told apart by release tag and date (hopper_core::file_age).
        let have = hopper_core::file_age::Age::installed(&inst, a.project_id, a.file_id, &files);
        let mut md_seen: Vec<(String, String)> = Vec::new();
        let mut notes: HashMap<u64, Value> = HashMap::new();
        for en in &entries {
            let md = richtext::to_markdown(&en.blocks);
            // The same text as a newer version: say so, don't repeat it.
            let same = hopper_core::changelog_trim::same_notes(&md, md_seen.iter().map(|(n, m)| (n.as_str(), m.as_str())));
            // Nothing to read (the "No changelog" placeholder, blank markup): send none, the page says so.
            let md = if hopper_core::changelog_trim::has_visible_text(&md) { md } else { String::new() };
            md_seen.push((en.name.clone(), md.clone()));
            notes.insert(
                en.file.id,
                json!({
                    "markdown": if same.is_some() { String::new() } else { md }, "same_as": same,
                    // The part the installed version already had, cut from `markdown`.
                    "earlier": if same.is_some() { "" } else { en.earlier.as_str() },
                    "earlier_count": if same.is_some() { 0 } else { en.earlier_count },
                }),
            );
        }
        let versions: Vec<Value> = files
            .iter()
            .zip(version_list::titles(&files))
            .map(|(f, title)| {
                json!({
                    "file_id": f.id.to_string(), "title": title, "name": f.display_name, "version": version_list::label(f),
                    "date": f.file_date, "release": f.release_name(), "many_versions": f.many_versions_text(),
                    "installed": f.id == a.file_id, "older": have.newer_than(&f.age()), "notes": notes.remove(&f.id),
                })
            })
            .collect();
        let behind = version_list::behind(&inst, a.project_id, a.file_id, false, &files);
        Ok(json!({
            "project_id": a.project_id.to_string(), "locked": a.locked,
            "behind": version_list::behind_text(behind),
            "list_changed": list_changed,
            "files_changes": files_on,
            // The update on offer: the one filled button.
            "offer": update.map(|f| f.id.to_string()),
            "versions": versions,
        }))
    })
    .await?;
    Ok(Json(v))
}

// ---- changes in the files -------------------------------------------------

/// What one mod version changed in its jar, for a version whose author wrote
/// no changelog: compares it with the version before (the installed jar and
/// History first, a download only for what's missing). Does nothing unless
/// the owner turned "Changes in the files" on.
async fn files_changes(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    if !app.cfg.read().unwrap().files_changes {
        return Err(bad("Changes in the files is off. The owner can turn it on in Settings."));
    }
    let file = q.get("file").cloned().unwrap_or_default();
    let version: u64 = q.get("version").and_then(|v| v.parse().ok()).ok_or_else(|| bad("Which version?"))?;
    let v = blocking(move || {
        let inst = crate::mods_api::instance_of(&e)?;
        let a = inst
            .addons
            .iter()
            .find(|a| same_file(&a.file_name, &file))
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("{file} isn't on this server."))?;
        anyhow::ensure!(a.project_id != 0, "Hopper doesn't know where {file} is from yet.");
        let mut all = source::files(a.project_id, &inst.game_version, install::loader_of(&inst))?;
        if !all.iter().any(|f| f.id == version) {
            all.push(source::file(a.project_id, version)?);
        }
        let new = all.iter().find(|f| f.id == version).cloned().ok_or_else(|| anyhow::anyhow!("That version isn't listed."))?;
        // The oldest version Hopper knows of: nothing to compare it with (no markdown, not an error).
        let Some(old) = hopper_core::changelog_files::previous_of(&all, &new) else {
            return Ok(json!({ "markdown": null }));
        };
        let installed = Some((a.file_id, inst.addon_path(&a)));
        let ch = hopper_core::changelog_files::scan_versions(
            Some(&inst.root),
            a.project_id,
            installed.as_ref().map(|(i, p)| (*i, p.as_path())),
            old,
            &new,
        )?;
        Ok(json!({ "markdown": ch.to_markdown() }))
    })
    .await?;
    Ok(Json(v))
}

async fn files_setting(State(app): State<Arc<App>>, headers: HeaderMap, method: Method) -> ApiResult<Json<Value>> {
    require(&app, &headers, &method)?;
    Ok(Json(json!({ "on": app.cfg.read().unwrap().files_changes })))
}

#[derive(Deserialize)]
struct FilesSettingBody {
    on: bool,
}

/// The owner's setting, panel-wide.
async fn set_files_setting(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Json(b): Json<FilesSettingBody>,
) -> ApiResult<Json<Value>> {
    require_owner(&app, &headers, &method)?;
    let mut cfg = app.cfg.write().unwrap();
    cfg.files_changes = b.on;
    cfg.save(&app.data_dir).map_err(|e| bad(format!("{e:#}")))?;
    Ok(Json(json!({ "ok": true })))
}


// ---- bulk -----------------------------------------------------------------------

#[derive(Deserialize)]
struct ManyBody {
    files: Vec<String>,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    locked: bool,
}

async fn toggle_many(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<ManyBody>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let running = e.server.state().is_alive();
    log::info!("{}: turning {} {} mods", e.name, if b.enabled { "on" } else { "off" }, b.files.len());
    let by = crate::mods_api::changer(&app, &headers, &method);
    let n = blocking(move || {
        // All of them are one History row.
        let _by = hopper_core::actor::batch(&e.root, by);
        let mut inst = crate::mods_api::instance_of(&e)?;
        let mut n = 0;
        for f in &b.files {
            install::list_jar(&mut inst, f)?;
            let i = crate::mods_api::index_of(&mut inst, f)?;
            // A jar the running server holds switches on its next start; one
            // already as asked still goes through, to drop such a switch.
            let changes = inst.addons[i].enabled != b.enabled;
            install::set_enabled_later(&mut inst, i, b.enabled)?;
            n += usize::from(changes);
        }
        Ok(n)
    })
    .await?;
    Ok(Json(json!({ "changed": n, "restart_needed": running && n > 0 })))
}

async fn remove_many(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<ManyBody>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    crate::mods_api::drop_updates_for(&id, &b.files);
    let running = e.server.state().is_alive();
    log::info!("{}: removing {} mods", e.name, b.files.len());
    let sid = id.clone();
    let by = crate::mods_api::changer(&app, &headers, &method);
    let (files, undo, error) = blocking(move || {
        let _by = hopper_core::actor::batch(&e.root, by);
        let mut inst = crate::mods_api::instance_of(&e)?;
        let since = crate::parity_mods::undo_since();
        // The mods Hopper already listed: Undo puts their entries back. A
        // loose jar `index_of` lists here comes back as a loose jar.
        let listed: std::collections::HashSet<String> = inst.addons.iter().map(|a| a.file_name.clone()).collect();
        // Where each jar was, its entry and where History keeps it, for the
        // toast's Undo.
        let mut gone = Vec::new();
        let mut done = Vec::new();
        let mut err = None;
        for f in &b.files {
            // Indexes move as entries go: look each one up again.
            let r = crate::mods_api::index_of(&mut inst, f).and_then(|i| {
                let a = inst.addons[i].clone();
                let mut kept = Vec::new();
                install::remove_many(&mut inst, std::slice::from_ref(&a.file_name), &mut kept).map_err(install::explain_locked)?;
                let entry = listed.contains(&a.file_name).then_some(a);
                gone.extend(kept.into_iter().map(|(path, copy)| (path, copy, entry.clone())));
                Ok(())
            });
            match r {
                Ok(()) => done.push(f.clone()),
                Err(e) => {
                    err = Some(e);
                    break;
                }
            }
        }
        let undo = crate::parity_mods::remember_removed(&sid, gone, since);
        // With some gone, the answer carries the error beside their Undo.
        let error = match err {
            Some(e) if done.is_empty() => return Err(e),
            Some(e) => Some(format!("{:#}", e.context(format!("removed {} before this one", done.len())))),
            None => None,
        };
        Ok((done, undo, error))
    })
    .await?;
    let n = files.len();
    Ok(Json(json!({ "removed": n, "files": files, "error": error, "restart_needed": running && n > 0, "undo": undo })))
}

async fn lock_many(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<ManyBody>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    let root = e.root.clone();
    let n = blocking(move || {
        crate::mods_api::instance_of(&e)?;
        let mut n = 0;
        Instance::update_on_disk(&root, |inst| {
            for a in inst.addons.iter_mut().filter(|a| a.project_id != 0 && b.files.iter().any(|f| same_file(&a.file_name, f))) {
                if a.locked != b.locked {
                    a.locked = b.locked;
                    n += 1;
                }
            }
        })?;
        Ok(n)
    })
    .await?;
    // Locked mods' offers stay in the check (the table hides them); one
    // unlocked may not have been checked, so that check starts over.
    if !b.locked && n > 0 {
        crate::mods_api::forget_updates(&id);
    }
    Ok(Json(json!({ "changed": n })))
}

// ---- switch source ----------------------------------------------------------------

#[derive(Deserialize)]
struct SwitchBody {
    file: String,
}

/// The same mod from the other site (CurseForge ↔ Modrinth); the old jar
/// goes to `.hopper-backups`.
async fn switch(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<SwitchBody>,
) -> ApiResult<Json<Value>> {
    let e = entry(&app, &headers, &method, &id)?;
    crate::mods_api::drop_updates_for(&id, std::slice::from_ref(&b.file));
    let by = crate::mods_api::changer(&app, &headers, &method);
    let job = crate::pack_api::spawn(&app, format!("Switching a mod's source on {}", e.name), move |job| {
        let _by = hopper_core::actor::batch(&e.root, by);
        let mut inst = crate::mods_api::instance_of(&e)?;
        let file = inst
            .addons
            .iter()
            .find(|a| same_file(&a.file_name, &b.file))
            .map(|a| a.file_name.clone())
            .ok_or_else(|| anyhow::anyhow!("{} isn't in mods/", b.file))?;
        let msg = install::switch_source(&mut inst, &file, job)?;
        log::info!("{}: {msg}", e.name);
        Ok(json!({ "message": msg }))
    });
    Ok(Json(json!({ "job": job })))
}

#[cfg(test)]
mod tests {
    use crate::cross_origin_tests::{OWN, T, body, call, cookie_login, panel_with};
    use hopper_core::instances::{Addon, Instance};
    use serde_json::{Value, json};

    async fn send(t: &T, cookie: &str, path: &str, json: Value) -> Value {
        let url = format!("/api/v1/servers/{}/mods/{path}", t.server);
        let (_, _, b) = call("POST", url).origin(OWN).h("cookie", format!("hopperd_session={cookie}")).h("x-hopperd", "1").json(json).send(t).await;
        body(&b)
    }

    /// A bulk remove that stops partway still offers Undo for what went,
    /// and Undo brings a pack's own jar back with its pack mark.
    #[tokio::test]
    async fn a_remove_that_stops_partway_can_be_undone() {
        let t = panel_with(crate::TlsInfo { fingerprint: "AA:BB".into(), ca_pem: String::new() });
        let root = t.app.servers.get(&t.server).unwrap().root.clone();
        std::fs::create_dir_all(root.join("mods")).unwrap();
        std::fs::write(root.join("mods/pack.jar"), "pack").unwrap();
        let pack = Addon { file_name: "pack.jar".into(), from_pack: true, class_id: hopper_core::cf::CLASS_MODS, enabled: true, ..Default::default() };
        Instance { name: "S".into(), root: root.clone(), format: hopper_core::instances::FORMAT, game_version: "1.21.1".into(), addons: vec![pack], ..Default::default() }.save().unwrap();
        let cookie = cookie_login(&t).await;

        let v = send(&t, &cookie, "remove-many", json!({ "files": ["pack.jar", "gone.jar"] })).await;
        assert_eq!((v["removed"].as_u64(), v["files"].clone()), (Some(1), json!(["pack.jar"])), "{v}");
        assert!(v["error"].as_str().is_some_and(|e| e.contains("gone.jar")), "{v}");
        assert!(!root.join("mods/pack.jar").exists());

        let u = send(&t, &cookie, "undo-remove", json!({ "token": v["undo"] })).await;
        assert_eq!(u["restored"].as_u64(), Some(1), "{u}");
        let inst = hopper_core::instances::load(&root).unwrap();
        assert!(root.join("mods/pack.jar").is_file() && inst.addons.iter().any(|a| a.file_name == "pack.jar" && a.from_pack));
    }
}
