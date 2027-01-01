//! Sharing a server's log or crash report on mclo.gs: the list of logs, a
//! preview of what gets hidden, and the upload. Uploads are public, so the
//! panel asks first and cleans the log (IPs, tokens, paths, user name).

use crate::App;
use crate::api::{ApiResult, bad, not_found, require};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Method};
use axum::routing::{get, post};
use axum::{Json, Router};
use hopper_core::hosting::logshare;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

/// Preview text sent to the browser at most.
const PREVIEW: usize = 256 << 10;

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/v1/servers/{id}/logs", get(list))
        .route("/api/v1/servers/{id}/logs/preview", get(preview))
        .route("/api/v1/servers/{id}/logs/share", post(share))
        .route("/api/v1/servers/{id}/logs/text", get(text))
        .route("/api/v1/servers/{id}/crashes", get(crashes))
        .route("/api/v1/servers/{id}/crashes/read", get(crash_read))
        .route("/api/v1/servers/{id}/crash/card", get(crash_card))
        .route("/api/v1/servers/{id}/crash/ai", post(crash_ai))
        .route("/api/v1/servers/{id}/crash/undo-changes", post(crash_undo))
        .route("/api/v1/servers/{id}/logs/delete", post(delete))
        .route("/api/v1/servers/{id}/logs/clear", post(clear))
}

/// A log's text: its last [`TAIL`] bytes (whole lines), or what was
/// written since `from` (a byte offset an earlier read returned as `to`),
/// for following it. A log that shrank (a new start) reads from the end.
#[derive(Deserialize)]
struct TextQ {
    path: String,
    #[serde(default)]
    from: u64,
}

const TAIL: u64 = 400 << 10;
const APPEND_MAX: u64 = 4 << 20;

async fn text(State(app): State<Arc<App>>, headers: HeaderMap, method: Method, Path(id): Path<String>, Query(q): Query<TextQ>) -> ApiResult<Json<Value>> {
    require(&app, &headers, &method)?;
    let e = app.servers.get(&id).ok_or_else(|| not_found("server"))?;
    let v = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        use std::io::{Read, Seek, SeekFrom};
        let rel = q.path.replace('\\', "/");
        if !logshare::list(&e.root).iter().any(|f| f.path == rel) {
            anyhow::bail!("That isn't one of this server's logs.");
        }
        if rel.ends_with(".gz") {
            let t = logshare::read(&e.root, &rel)?;
            let cut = t.len().saturating_sub(TAIL as usize);
            let shown = t[t.ceil_char_boundary(cut)..].to_string();
            return Ok(json!({ "text": shown, "to": 0, "size": t.len(), "reset": true }));
        }
        let mut f = std::fs::File::open(e.root.join(&rel))?;
        let size = f.metadata()?.len();
        let (start, reset) = if q.from == 0 || q.from > size || size - q.from > APPEND_MAX { (size.saturating_sub(TAIL), true) } else { (q.from, false) };
        f.seek(SeekFrom::Start(start))?;
        let mut buf = Vec::new();
        f.take(size - start).read_to_end(&mut buf)?;
        // Whole lines only: the rest comes with the next read.
        match buf.iter().rposition(|b| *b == b'\n') {
            Some(i) => buf.truncate(i + 1),
            None => buf.clear(),
        }
        let mut text = String::from_utf8_lossy(&buf).into_owned();
        // A tail starts mid-line: drop that part line.
        if reset && start > 0 && let Some(i) = text.find('\n') {
            text.drain(..=i);
        }
        Ok(json!({ "text": text, "to": start + buf.len() as u64, "size": size, "reset": reset }))
    })
    .await
    .map_err(bad)?
    .map_err(|e| bad(format!("{e:#}")))?;
    Ok(Json(v))
}

/// What the crash card shows the same way in both apps, worked out by the
/// engine so the web UI never picks its own lead: `lead` (its jar),
/// `headline`, `explain`, `rollback` (the lead's own update to undo, or
/// null), `offer` (the jars "Turn off" acts on), `story` (Details, with
/// `others` as `{file, name}`) and `title` (the list's verdict).
pub(crate) fn card(root: &std::path::Path, c: &hopper_core::crashdetect::Crash) -> Value {
    use hopper_core::crashdetect as cd;
    let mods = root.join("mods");
    let name = |f: &str| cd::jar_name(&mods, f);
    let lead = cd::lead(c);
    let story = cd::story(root, c, &name);
    let others: Vec<Value> = story.others.iter().map(|f| json!({ "file": f, "name": name(f) })).collect();
    json!({
        "lead": lead.map(|s| &s.file_name),
        "headline": cd::plain_headline(c, lead.map(|s| name(&s.file_name)).as_deref()),
        "explain": cd::plain_explain(c),
        "rollback": cd::lead_rollback(c),
        "offer": cd::turn_off_offer(c).iter().map(|s| &s.file_name).collect::<Vec<_>>(),
        "story": { "timeline": story.timeline, "others": others, "error": story.error },
        "title": hopper_core::crashgroup::row_verdict(&cd::verdict(c, &|s| name(&s.file_name))).title,
    })
}

/// `v`, a crash on its way to the browser, with each kept copy as its file
/// name instead of its full path on this machine: the pages only show
/// whether there is one, and putting it back goes by the jar's name. The
/// field stays, as desktops need it to read the answer.
pub(crate) fn hide_backup_paths(v: &mut Value) {
    match v {
        Value::Object(o) => {
            for (k, x) in o {
                match x {
                    Value::String(s) if k == "backup" => *s = s.rsplit(['/', '\\']).next().unwrap_or_default().to_string(),
                    x => hide_backup_paths(x),
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(hide_backup_paths),
        _ => {}
    }
}

/// Verdicts already worked out, by report and its size and time: a crash
/// report doesn't change once written. With each, the row's few words
/// beside its time ("after updating Large Meals"), and the crash card's case
/// ("sure", "narrowed", "unsure") with the words the row's chip says for it
/// ("Sure", "Most likely", "One of 3", "Not sure"), the same as the card.
type Verdicts = std::collections::HashMap<(std::path::PathBuf, u64, u64), (String, Option<String>, &'static str, String)>;
static VERDICTS: std::sync::LazyLock<std::sync::Mutex<Verdicts>> = std::sync::LazyLock::new(Default::default);

/// The case a card is in and what a list row's chip says for it.
/// Out of memory has none: the cause is known, and it's no mod.
fn row_chip(card: &hopper_core::crashdetect::Card) -> (&'static str, String) {
    use hopper_core::crashdetect::Verdict;
    match &card.verdict {
        _ if card.memory => ("", String::new()),
        Verdict::Sure { .. } => ("sure", "Sure".into()),
        Verdict::Narrowed { candidates, .. } if candidates.len() == 1 => ("narrowed", "Most likely".into()),
        Verdict::Narrowed { candidates, .. } => ("narrowed", format!("One of {}", candidates.len())),
        Verdict::Unsure => ("unsure", "Not sure".into()),
    }
}

/// How many of the newest reports get a verdict in the list.
const WITH_VERDICT: usize = 25;
/// New verdicts worked out per request: the list comes back at once and
/// says `pending` until the rest are done (the browser asks again).
const VERDICTS_PER_ASK: usize = 3;
/// Servers listed once already: their first list has no verdicts (the
/// first one reads every jar), so it shows at once.
static LISTED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<std::path::PathBuf>>> = std::sync::LazyLock::new(Default::default);

/// The server's crash reports, newest first, each with Hopper's one-line
/// verdict (the newest few; the rest by name and time).
async fn crashes(State(app): State<Arc<App>>, headers: HeaderMap, method: Method, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    require(&app, &headers, &method)?;
    let e = app.servers.get(&id).ok_or_else(|| not_found("server"))?;
    let list = tokio::task::spawn_blocking(move || {
        let mut files: Vec<logshare::LogFile> = logshare::list(&e.root).into_iter().filter(|f| f.crash).collect();
        files.sort_by(|a, b| b.modified.cmp(&a.modified).then(b.path.cmp(&a.path)));
        let mods = e.root.join("mods");
        let seen = !LISTED.lock().unwrap_or_else(|x| x.into_inner()).insert(e.root.clone());
        let mut budget = if seen { VERDICTS_PER_ASK } else { 0 };
        let mut pending = false;
        let list = files
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let p = e.root.join(&f.path);
                let key = (p.clone(), f.size, f.modified);
                let cached = VERDICTS.lock().unwrap_or_else(|x| x.into_inner()).get(&key).cloned();
                let (verdict, context, case, chip) = match cached {
                    Some((v, ctx, case, chip)) => (Some(v), ctx, case, chip),
                    None if i < WITH_VERDICT && budget == 0 => {
                        pending = true;
                        (None, None, "", String::new())
                    }
                    None if i < WITH_VERDICT => {
                        budget -= 1;
                        let v = hopper_core::crashdetect::server_report(&e.root, &p)
                            .map(|c| {
                                let v = hopper_core::crashdetect::verdict(&c, &|s| hopper_core::crashdetect::jar_name(&mods, &s.file_name));
                                let (case, chip) = row_chip(&hopper_core::crashdetect::card(&e.root, &c));
                                (v, hopper_core::crashdetect::row_context(&c), case, chip)
                            })
                            .unwrap_or_default();
                        VERDICTS.lock().unwrap_or_else(|x| x.into_inner()).insert(key, v.clone());
                        (Some(v.0), v.1, v.2, v.3)
                    }
                    None => (None, None, "", String::new()),
                };
                // Read from the report's own text (the verdict can't tell).
                let follow = i < WITH_VERDICT && f.path.ends_with(".txt") && hopper_core::crashgroup::is_follow_up_text(&hopper_core::logs::tail(&p, 2 << 20));
                json!({ "path": f.path, "size": f.size, "modified": f.modified, "verdict": verdict, "context": context, "case": case, "chip": chip, "follow": follow })
            })
            .collect::<Vec<_>>();
        // Follow-up reports (their error only came while the loader undid
        // the registries after the start's real one) and earlier times of
        // the same failure fold under one row: `lead` names that row, and
        // the row has `group` (what goes with it on delete), `times` and
        // `fold` ("3 earlier times · 4 follow-up reports").
        let mut list = list;
        let extra: Vec<(usize, Value)> = {
            use hopper_core::crashgroup::{Item, Role, fold_text, follow_up_title, group, times};
            let items: Vec<Item> = list
                .iter()
                .map(|v| Item { modified: v["modified"].as_i64().unwrap_or(0), follow_up: v["follow"].as_bool().unwrap_or(false), verdict: v["verdict"].as_str() })
                .collect();
            let roles = group(&items);
            roles
                .iter()
                .enumerate()
                .filter_map(|(i, r)| match r {
                    Role::Lead(f) => {
                        let first = f.iter().filter(|&&j| matches!(roles[j], Role::Repeat(_))).filter_map(|&j| list[j]["modified"].as_i64()).min();
                        Some((
                            i,
                            json!({
                                "group": f.iter().map(|&j| list[j]["path"].clone()).collect::<Vec<_>>(),
                                "times": times(&roles, i),
                                "first": first,
                                "fold": fold_text(&roles, i),
                            }),
                        ))
                    }
                    Role::FollowUp(lead) => Some((
                        i,
                        json!({
                            "follow_up": true,
                            "lead": lead.map(|j| list[j]["path"].clone()),
                            "title": follow_up_title(lead.and_then(|j| list[j]["verdict"].as_str())),
                        }),
                    )),
                    Role::Repeat(lead) => Some((i, json!({ "repeat": true, "lead": list[*lead]["path"].clone() }))),
                    Role::Plain => None,
                })
                .collect()
        };
        for (i, e) in extra {
            if let (Some(o), Some(add)) = (list[i].as_object_mut(), e.as_object()) {
                o.extend(add.clone());
            }
        }
        // The row's title and how sure, read from the verdict the same way
        // desktop's list does (crashgroup::row_verdict).
        for v in list.iter_mut() {
            let row = v["verdict"].as_str().map(hopper_core::crashgroup::row_verdict);
            // The chip says what the card says: "Sure" only for one mod it is sure of.
            let (case, chip) = (v["case"].as_str().unwrap_or("").to_string(), v["chip"].as_str().unwrap_or("").to_string());
            if let (Some(o), Some(r)) = (v.as_object_mut(), row) {
                let (certainty, word, dots) = match case.as_str() {
                    "sure" => (r.certainty.map(|c| json!(c)), r.certainty.map(|c| c.word().to_string()), r.certainty.map(|c| c.dots())),
                    "narrowed" if chip == "Most likely" => (Some(json!("Likely")), Some(chip), Some(2)),
                    "narrowed" | "unsure" => (Some(json!("Possible")), Some(chip), Some(1)),
                    _ => (None, None, None),
                };
                o.insert("row".into(), json!({ "title": r.title, "certainty": certainty, "word": word, "dots": dots }));
            }
        }
        (list, pending)
    })
    .await
    .map_err(bad)?;
    Ok(Json(json!({ "crashes": list.0, "pending": list.1 })))
}

/// One crash report, read like the crash card reads the last one: the
/// mods with how sure, why, and what to do. `names` gives each named jar's
/// name for people; `needs` says for each mod id a suspect needs whether it
/// is "installed" now, "loader" (the game, its loader, Java) or "missing".
async fn crash_read(State(app): State<Arc<App>>, headers: HeaderMap, method: Method, Path(id): Path<String>, Query(q): Query<PathQ>) -> ApiResult<Json<Value>> {
    require(&app, &headers, &method)?;
    let e = app.servers.get(&id).ok_or_else(|| not_found("server"))?;
    let v = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        let rel = q.path.replace('\\', "/");
        if !logshare::list(&e.root).iter().any(|f| f.crash && f.path == rel) {
            anyhow::bail!("That isn't one of this server's crash reports.");
        }
        let c = hopper_core::crashdetect::server_report(&e.root, &e.root.join(&rel));
        let mods = e.root.join("mods");
        let names = c.as_ref().map(|c| jar_names(&e.root, c)).unwrap_or_default();
        let lingered = c.as_ref().and_then(|c| c.lingered_note());
        let follow_note = c.as_ref().and_then(hopper_core::crashdetect::follow_up_note);
        // What each mod the crash says is missing is now: installed since, the game or its loader, or still missing.
        let needs = c.as_ref().map(|c| hopper_core::crashdetect::need_statuses(&mods, c)).unwrap_or_default();
        let mut v = json!({ "crash": c, "report": rel, "names": names, "needs": needs, "lingered": lingered, "follow_note": follow_note });
        if let (Some(Value::Object(extra)), Some(o)) = (c.as_ref().map(|c| card(&e.root, c)), v.as_object_mut()) {
            o.extend(extra);
        }
        hide_backup_paths(&mut v);
        Ok(v)
    })
    .await
    .map_err(bad)?
    .map_err(|e| bad(format!("{e:#}")))?;
    Ok(Json(v))
}

/// A name for people for each jar the crash names.
fn jar_names(root: &std::path::Path, c: &hopper_core::crashdetect::Crash) -> serde_json::Map<String, Value> {
    let mods = root.join("mods");
    let mut names = serde_json::Map::new();
    let files = c.suspects.iter().flat_map(|s| std::iter::once(s.file_name.clone()).chain(s.partner.iter().map(|p| p.file_name.clone())));
    for f in files.chain(c.stopped.iter().flat_map(|st| std::iter::once(st.file_name.clone()).chain(st.skipped.clone()))) {
        names.insert(f.clone(), json!(hopper_core::crashdetect::jar_name(&mods, &f)));
    }
    names
}

/// The crash a card is for: the one picked by its report's path under the
/// server folder (only a crash report the logs list knows), else the
/// server's last one.
fn crash_for(root: &std::path::Path, path: &str) -> anyhow::Result<Option<hopper_core::crashdetect::Crash>> {
    if path.is_empty() {
        return Ok(hopper_core::crashdetect::server(root));
    }
    let rel = path.replace('\\', "/");
    if !logshare::list(root).iter().any(|f| f.crash && f.path == rel) {
        anyhow::bail!("That isn't one of this server's crash reports.");
    }
    Ok(hopper_core::crashdetect::server_report(root, &root.join(&rel)))
}

/// A card as the browser gets it: the engine's JSON, with the report as a
/// path under the server folder; History's kept copies (absolute paths on the
/// machine) are left out, each change says `kept` instead (Undo can use it).
/// A verdict's mod carries its change too: there the copy is its file name.
fn card_json(root: &std::path::Path, card: &hopper_core::crashdetect::Card) -> Value {
    let mut v = serde_json::to_value(card).unwrap_or(Value::Null);
    if let Some(abs) = v["report"].as_str() {
        let p = std::path::Path::new(abs);
        let rel = p.strip_prefix(root).unwrap_or_else(|_| std::path::Path::new(p.file_name().unwrap_or_default()));
        v["report"] = json!(rel.to_string_lossy().replace('\\', "/"));
    }
    if let Some(Value::Array(entries)) = v.pointer_mut("/changes/entries") {
        for e in entries {
            if let Some(o) = e.as_object_mut() {
                let kept = o.remove("backup").is_some_and(|b| !b.is_null());
                o.insert("kept".into(), kept.into());
            }
        }
    }
    hide_backup_paths(&mut v);
    v
}

#[derive(Deserialize)]
struct CardQ {
    /// The crash report under the server folder; none = the last crash.
    #[serde(default)]
    path: String,
}

/// The crash card (design/crash-card.md): how sure Hopper is, how far the
/// start got, what changed, the error from the log, why, and what it took
/// down. `card` is null when the report can't be read. With it, what the
/// fixes need (the crash's own suspects with their missing mods and steps,
/// the config switches, the lead and its rollback: `crash_json`).
async fn crash_card(State(app): State<Arc<App>>, headers: HeaderMap, method: Method, Path(id): Path<String>, Query(q): Query<CardQ>) -> ApiResult<Json<Value>> {
    require(&app, &headers, &method)?;
    let e = app.servers.get(&id).ok_or_else(|| not_found("server"))?;
    let v = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        let Some(c) = crash_for(&e.root, &q.path)? else {
            return Ok(json!({ "card": null }));
        };
        let card = hopper_core::crashdetect::card(&e.root, &c);
        let stuck_line = c.stuck.then(|| hopper_core::crashdetect::stuck_line(&c.headline, "server"));
        let mut v = json!({ "when": c.when, "kind": c.kind, "advice": c.advice, "follow_note": hopper_core::crashdetect::follow_up_note(&c), "card": card_json(&e.root, &card), "names": jar_names(&e.root, &c), "stuck_line": stuck_line });
        if let (Value::Object(more), Some(o)) = (crate::api::crash_json(&id, &e.root, Some(c)), v.as_object_mut()) {
            o.extend(more);
        }
        Ok(v)
    })
    .await
    .map_err(bad)?
    .map_err(|e| bad(format!("{e:#}")))?;
    Ok(Json(v))
}

#[derive(Deserialize)]
struct AiBody {
    #[serde(default)]
    path: String,
    /// As Share: leave user folders and names in (IPs and secrets always go).
    #[serde(default)]
    keep_names: bool,
}

/// Prompts already made, by crash report and the names setting: a second
/// "Copy for AI" gives the same links instead of uploading the files again.
type Prompts = std::collections::HashMap<(std::path::PathBuf, bool), String>;
static PROMPTS: std::sync::LazyLock<std::sync::Mutex<Prompts>> = std::sync::LazyLock::new(Default::default);

/// "Copy for AI": the crash report and the log of its start go to mclo.gs
/// (made safe like Share), and the text to copy comes back: a short
/// neutral prompt with the two raw links. Public once uploaded, so the card
/// says so before the first use.
async fn crash_ai(State(app): State<Arc<App>>, headers: HeaderMap, method: Method, Path(id): Path<String>, Json(b): Json<AiBody>) -> ApiResult<Json<Value>> {
    require(&app, &headers, &method)?;
    let e = app.servers.get(&id).ok_or_else(|| not_found("server"))?;
    let name = e.name.clone();
    let prompt = tokio::task::spawn_blocking(move || -> anyhow::Result<String> {
        use hopper_core::crashdetect as cd;
        let c = crash_for(&e.root, &b.path)?.ok_or_else(|| anyhow::anyhow!("There is no crash to share."))?;
        let key = (c.source.clone(), b.keep_names);
        if let Some(p) = PROMPTS.lock().ok().and_then(|m| m.get(&key).cloned()) {
            return Ok(p);
        }
        let files = cd::ai_files(&e.root, &c, b.keep_names, None);
        // One file that didn't go leaves its line out; none is an error.
        let mut failed = None;
        let mut sent = |r: Option<anyhow::Result<String>>| match r {
            Some(Ok(u)) => Some(u),
            Some(Err(e)) => {
                failed = Some(e);
                None
            }
            None => None,
        };
        let report_url = sent(files.report.as_deref().map(hopper_core::mclogs::upload));
        let log_url = sent(files.log.as_deref().map(hopper_core::mclogs::upload));
        if report_url.is_none() && log_url.is_none() {
            anyhow::bail!("{}", failed.map_or_else(|| "There is nothing to share.".to_string(), |e| e.to_string()));
        }
        let prompt = cd::ai_prompt(true, report_url.as_deref(), log_url.as_deref());
        if let Ok(mut m) = PROMPTS.lock() {
            m.insert(key, prompt.clone());
        }
        Ok(prompt)
    })
    .await
    .map_err(bad)?
    .map_err(|e| bad(format!("{e:#}")))?;
    log::info!("{name}: shared a crash report and its log on mclo.gs for an AI to read");
    Ok(Json(json!({ "prompt": prompt })))
}

/// "Undo those changes" on a crash Hopper can't name a mod for: every
/// change since the server last worked is undone (older copies back, added
/// mods off, switched mods back), as one row in History. Only for a stopped
/// server's last crash, and only when it was seen to start fine before.
async fn crash_undo(State(app): State<Arc<App>>, headers: HeaderMap, method: Method, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    require(&app, &headers, &method)?;
    let e = app.servers.get(&id).ok_or_else(|| not_found("server"))?;
    if e.server.state().is_alive() {
        return Err(bad("Stop the server first."));
    }
    let by = crate::mods_api::changer(&app, &headers, &method);
    let name = e.name.clone();
    let v = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        let c = hopper_core::crashdetect::server(&e.root).ok_or_else(|| anyhow::anyhow!("The server's last start didn't crash."))?;
        let changes = hopper_core::crashdetect::card(&e.root, &c).changes;
        // Without a start that worked, "the two weeks before" can be hundreds
        // of changes that had nothing to do with it.
        anyhow::ensure!(changes.since.is_some(), "Hopper never saw this server start fine, so it can't tell which changes to undo.");
        anyhow::ensure!(!changes.entries.is_empty(), "No mods changed since the server last worked.");
        let mut inst = crate::mods_api::instance_of(&e)?;
        Ok(serde_json::to_value(hopper_core::crashdetect::undo_changes(&mut inst, &changes.entries, by))?)
    })
    .await
    .map_err(bad)?
    .map_err(|e| bad(format!("{e:#}")))?;
    log::info!("{name}: put back changes after a crash ({} done)", v["done"].as_array().map_or(0, Vec::len));
    crate::mods_api::forget_updates(&id);
    Ok(Json(v))
}

async fn list(State(app): State<Arc<App>>, headers: HeaderMap, method: Method, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    require(&app, &headers, &method)?;
    let e = app.servers.get(&id).ok_or_else(|| not_found("server"))?;
    let l = tokio::task::spawn_blocking(move || {
        let mut l = logshare::list(&e.root);
        // latest.log and debug.log are never older logs; don't touch them.
        for f in l.iter_mut().filter(|f| !f.crash && f.path != "logs/latest.log" && f.path != "logs/debug.log") {
            f.busy = hopper_core::crashfiles::held(&e.root.join(&f.path));
        }
        l
    })
    .await
    .map_err(bad)?;
    Ok(Json(json!({ "logs": l })))
}

#[derive(Deserialize)]
struct PathQ {
    path: String,
    /// Sharing: leave user folders and names in (IPs and secrets always go).
    #[serde(default)]
    keep_names: bool,
}

async fn preview(State(app): State<Arc<App>>, headers: HeaderMap, method: Method, Path(id): Path<String>, Query(q): Query<PathQ>) -> ApiResult<Json<Value>> {
    require(&app, &headers, &method)?;
    let e = app.servers.get(&id).ok_or_else(|| not_found("server"))?;
    let v = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        let text = logshare::read(&e.root, &q.path)?;
        let (clean, hidden) = logshare::redact_as(&text, Some(&e.root), q.keep_names);
        let cut = clean.len() > PREVIEW;
        let shown = if cut { clean[clean.ceil_char_boundary(clean.len() - PREVIEW)..].to_string() } else { clean };
        Ok(json!({ "hidden": hidden, "size": text.len(), "text": shown, "cut": cut }))
    })
    .await
    .map_err(bad)?
    .map_err(|e| bad(format!("{e:#}")))?;
    Ok(Json(v))
}

async fn share(State(app): State<Arc<App>>, headers: HeaderMap, method: Method, Path(id): Path<String>, Json(q): Json<PathQ>) -> ApiResult<Json<Value>> {
    require(&app, &headers, &method)?;
    let e = app.servers.get(&id).ok_or_else(|| not_found("server"))?;
    let name = e.name.clone();
    let path = q.path.clone();
    let (url, hidden) = tokio::task::spawn_blocking(move || -> anyhow::Result<(String, logshare::Hidden)> {
        let text = logshare::read(&e.root, &q.path)?;
        let (clean, hidden) = logshare::redact_as(&text, Some(&e.root), q.keep_names);
        Ok((hopper_core::mclogs::upload(&clean)?, hidden))
    })
    .await
    .map_err(bad)?
    .map_err(|e| bad(format!("{e:#}")))?;
    log::info!("{name}: shared {path} on mclo.gs ({url}); hid {} IPs, {} tokens", hidden.ips, hidden.tokens);
    Ok(Json(json!({ "url": url, "hidden": hidden })))
}

#[derive(Deserialize)]
struct DeleteBody {
    paths: Vec<String>,
}

/// Deletes crash reports or logs (to the server's trash): only plain files
/// directly in `crash-reports/` and `logs/`, and never the log a running
/// server is writing.
async fn delete(State(app): State<Arc<App>>, headers: HeaderMap, method: Method, Path(id): Path<String>, Json(b): Json<DeleteBody>) -> ApiResult<Json<Value>> {
    require(&app, &headers, &method)?;
    let e = app.servers.get(&id).ok_or_else(|| not_found("server"))?;
    let running = e.server.state().is_alive();
    let n = tokio::task::spawn_blocking(move || hopper_core::crashfiles::delete(&e.root, &b.paths, running))
        .await
        .map_err(bad)?
        .map_err(|e| bad(format!("{e:#}")))?;
    Ok(Json(json!({ "deleted": n })))
}

#[derive(Deserialize)]
struct ClearBody {
    /// "crashes" or "logs".
    what: String,
}

/// "Clear all": every crash report, or every log but the current
/// latest.log and debug.log.
async fn clear(State(app): State<Arc<App>>, headers: HeaderMap, method: Method, Path(id): Path<String>, Json(b): Json<ClearBody>) -> ApiResult<Json<Value>> {
    require(&app, &headers, &method)?;
    let e = app.servers.get(&id).ok_or_else(|| not_found("server"))?;
    let kind = hopper_core::crashfiles::Kind::parse(&b.what).ok_or_else(|| bad("Say what to clear: crashes or logs."))?;
    let n = tokio::task::spawn_blocking(move || hopper_core::crashfiles::clear(&e.root, kind))
        .await
        .map_err(bad)?
        .map_err(|e| bad(format!("{e:#}")))?;
    Ok(Json(json!({ "deleted": n })))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The browser gets the report under the server folder, and no path of
    /// History's kept copies.
    #[test]
    fn the_card_has_no_machine_paths() {
        let root = std::env::temp_dir().join("hopperd-card-paths");
        let report = root.join("crash-reports").join("crash-1-server.txt");
        let card: hopper_core::crashdetect::Card = serde_json::from_value(json!({
            "verdict": { "case": "unsure" },
            "stage": "mods",
            "server": true,
            "changes": { "since": null, "entries": [{
                "kind": "updated", "file_name": "a.jar", "name": "A", "from": "1", "to": "2", "when": 5,
                "backup": root.join(".hopper-backups").join("1").join("a.jar"), "involved": false
            }] },
            "excerpt": null,
            "evidence": [],
            "knock_ons": { "because_of": null, "failed": [], "nearby": [] },
            "report": report,
            "log_file": "logs/latest.log"
        }))
        .unwrap();
        let v = card_json(&root, &card);
        assert_eq!(v["report"], "crash-reports/crash-1-server.txt");
        assert!(v["changes"]["entries"][0].get("backup").is_none());
        assert_eq!(v["changes"]["entries"][0]["kept"], true);
        assert_eq!(v["changes"]["entries"][0]["name"], "A");
        assert_eq!(v["verdict"]["case"], "unsure");
    }

    /// The crash itself names the lead's kept copy too (the Undo offer):
    /// its name is enough for the page, and still finds the change.
    #[test]
    fn a_crash_says_which_copy_is_kept_but_not_where() {
        let root = std::env::temp_dir().join("hopperd-crash-paths");
        let kept = root.join(".hopper-backups").join("mods").join("1700000000").join("a-1.jar");
        let changed = json!({ "file_name": "a-2.jar", "name": "A", "from": "1", "to": "2", "when": 5, "backup": kept });
        let c: hopper_core::crashdetect::Crash = serde_json::from_value(json!({
            "when": 9, "source": root.join("crash-reports").join("crash-1-server.txt"), "headline": "Boom", "kind": "Mods",
            "suspects": [{ "file_name": "a-2.jar", "mod_id": "a", "name": "A", "certainty": "Certain", "why": "It failed.", "changed": changed }]
        }))
        .unwrap();
        assert_eq!(hopper_core::crashdetect::lead_rollback(&c).map(|ch| ch.backup.clone()), Some(kept));
        let mut v = crate::api::crash_json("none", &root, Some(c));
        // The strip's notice is added after, with the same change in it.
        v["notice"] = json!({ "rollback": changed });
        hide_backup_paths(&mut v);
        for at in ["/rollback", "/notice/rollback", "/crash/suspects/0/changed"] {
            let ch = v.pointer(at).unwrap_or_else(|| panic!("{at} in {v}"));
            assert_eq!(ch["backup"], "a-1.jar", "{at}");
            assert_eq!((&ch["file_name"], &ch["from"]), (&json!("a-2.jar"), &json!("1")), "{at}");
            // A paired desktop still reads it.
            assert!(serde_json::from_value::<hopper_core::crashdetect::Changed>(ch.clone()).is_ok(), "{at}");
        }
        assert!(!v.to_string().contains(".hopper-backups"), "{v}");
        // The other slash too, whatever this machine uses.
        let mut other = json!([{ "backup": "C:\\srv\\x.jar" }, { "backup": "/srv/y.jar" }, { "backup": null }]);
        hide_backup_paths(&mut other);
        assert_eq!(other, json!([{ "backup": "x.jar" }, { "backup": "y.jar" }, { "backup": null }]));
    }

    /// Every way a crash leaves the panel, on a server whose crashed mod has
    /// an older copy in History: none may say where that copy is.
    #[tokio::test]
    async fn no_crash_answer_says_where_the_kept_copy_is() {
        use crate::cross_origin_tests::{OWN, body, call, cookie_login, panel_with};
        use std::io::Write as _;
        let t = panel_with(crate::TlsInfo { fingerprint: "AA:BB".into(), ca_pem: String::new() });
        let root = t.dir.join("servers").join("Test Server");
        for d in ["mods", "logs", "crash-reports"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let jar = |p: &std::path::Path, id: &str, name: &str, ver: &str| {
            let mut z = zip::ZipWriter::new(std::fs::File::create(p).unwrap());
            z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
            write!(z, "modLoader=\"javafml\"\n[[mods]]\nmodId=\"{id}\"\nversion=\"{ver}\"\ndisplayName=\"{name}\"\n").unwrap();
            z.finish().unwrap();
        };
        jar(&root.join("mods").join("bigmod-2.0.jar"), "bigmod", "Big Mod", "2.0");
        jar(&root.join("mods").join("corelib-3.0.jar"), "corelib", "Core Lib", "3.0");
        let set = root.join(".hopper-backups").join((hopper_core::time::now() - 1200).to_string());
        std::fs::create_dir_all(&set).unwrap();
        // Kept copies of both: the card's mod itself (the verdict's change)
        // and the mod its error names (the crash's).
        for (file, id, name, ver) in [("bigmod-2.0.jar", "bigmod", "Big Mod", "1.0"), ("corelib-2.0.jar", "corelib", "Core Lib", "2.0")] {
            jar(&set.join(file), id, name, ver);
            hopper_core::backups::record(&set, &set.join(file), &format!("mods/{file}"));
        }
        let report = "crash-reports/crash-2026-10-31_12.00.00-server.txt";
        std::fs::write(
            root.join(report),
            "---- Minecraft Crash Report ----\nDescription: Mod loading error has occurred\n\njava.lang.RuntimeException: boom\n\n-- MOD bigmod --\nDetails:\n\tMod File: /server/mods/bigmod-2.0.jar\n\tFailure message: Big Mod (bigmod) failed to load: Core Lib is wrong\n",
        )
        .unwrap();
        std::fs::write(root.join("logs/latest.log"), format!("This crash report has been saved to: {report}\n")).unwrap();

        let session = cookie_login(&t).await;
        let id = &t.server;
        let mut answers = Vec::new();
        let routes = ["crash/card".to_string(), format!("crash/card?path={report}"), "crash".into(), "crashes".into(), format!("crashes/read?path={report}")];
        for r in routes {
            let (s, _, b) = call("GET", format!("/api/v1/servers/{id}/{r}")).h("cookie", format!("hopperd_session={session}")).send(&t).await;
            assert!(s.is_success(), "{r}: {s} {}", String::from_utf8_lossy(&b));
            answers.push((r, body(&b)));
        }
        let rpc = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "last_crash", "arguments": { "server": id } } });
        let (s, _, b) = call("POST", "/api/v1/mcp").h("cookie", format!("hopperd_session={session}")).h("x-hopperd", "1").origin(OWN).json(rpc).send(&t).await;
        assert!(s.is_success(), "mcp: {s} {}", String::from_utf8_lossy(&b));
        answers.push(("mcp last_crash".into(), body(&b)));

        for (r, v) in &answers {
            assert!(!v.to_string().contains(".hopper-backups"), "{r}: {v}");
        }
        // The answers did carry the change.
        assert_eq!(answers[0].1.pointer("/card/verdict/suspect/changed/backup"), Some(&json!("bigmod-2.0.jar")), "{}", answers[0].1);
        assert!(answers[5].1.to_string().contains("corelib-2.0.jar"), "{}", answers[5].1);
    }
}
