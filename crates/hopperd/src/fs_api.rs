//! `/api/v1/fs/{server}/...`: the file manager's routes. The work is in
//! [`crate::files`]; this file is HTTP: auth, streaming, ranges, limits.

use crate::api::{ApiError, ApiResult, bad, not_found, require};
use crate::files::{self, Op};
use crate::servers::Entry;
use crate::App;
use axum::body::{Body, Bytes};
use axum::extract::rejection::BytesRejection;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use tower_http::compression::CompressionLayer;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{Seek as _, SeekFrom};
use std::sync::Arc;

/// Largest upload chunk accepted. The UI sends 8 MB.
pub const MAX_CHUNK: usize = 32 * 1024 * 1024;

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        // JSON replies compress well (a 10k-file folder: 685 KB → ~60 KB);
        // file downloads stay as they are so ranges keep working.
        .route("/api/v1/fs/{id}/list", get(list).layer(CompressionLayer::new()))
        .route("/api/v1/fs/{id}/file", get(download))
        .route("/api/v1/fs/{id}/zip", get(zip))
        // A link keeps its paths in memory for a minute: its request stays small.
        .route("/api/v1/fs/{id}/link", post(link).layer(DefaultBodyLimit::max(LINK_MAX_BODY)))
        .route("/api/v1/fs/{id}/text", get(read_text).put(write_text).layer(CompressionLayer::new()))
        .route("/api/v1/fs/{id}/ops", post(ops))
        .route("/api/v1/fs/{id}/walk", get(walk).layer(CompressionLayer::new()))
        .route("/api/v1/fs/{id}/hashes", post(hashes).layer(CompressionLayer::new()))
        .route("/api/v1/fs/{id}/texts", post(texts).layer(CompressionLayer::new()))
        .route("/api/v1/fs/{id}/dirs", get(dirs))
        .route("/api/v1/fs/{id}/trash", get(trash_list))
        .route("/api/v1/fs/{id}/history", get(history))
        .route("/api/v1/fs/{id}/diff", get(diff).layer(CompressionLayer::new()))
        .route("/api/v1/fs/{id}/search", get(search).layer(CompressionLayer::new()))
        .route("/api/v1/fs/{id}/trash/restore", post(trash_restore))
        .route("/api/v1/fs/{id}/trash/purge", post(trash_purge))
        .route("/api/v1/fs/{id}/uploads", post(upload_start))
        .route("/api/v1/fs/{id}/fetch", post(fetch))
        .route(
            "/api/v1/fs/{id}/uploads/{up}",
            get(upload_status).put(upload_chunk).delete(upload_cancel),
        )
        .layer(DefaultBodyLimit::max(MAX_CHUNK))
}

/// Checks auth and finds the server.
fn server(app: &App, headers: &HeaderMap, method: &Method, id: &str) -> ApiResult<Arc<Entry>> {
    server_who(app, headers, method, id).map(|(e, _)| e)
}

/// The server and who asked. The guard already refuses servers someone
/// doesn't have; checked here again so a route can't lose it.
fn server_who(app: &App, headers: &HeaderMap, method: &Method, id: &str) -> ApiResult<(Arc<Entry>, crate::auth::Who)> {
    let who = require(app, headers, method)?;
    let e = app.servers.get(id).filter(|_| who.sees(id)).ok_or_else(|| not_found("server"))?;
    Ok((e, who))
}

/// Runs blocking file work off the async threads; errors become 400s.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> ApiResult<T> {
    tokio::task::spawn_blocking(f).await.map_err(bad)?.map_err(|e| bad(format!("{e:#}")))
}

fn path_q(q: &HashMap<String, String>) -> String {
    q.get("path").cloned().unwrap_or_default()
}

async fn list(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let e = server(&app, &headers, &method, &id)?;
    let rel = path_q(&q);
    let entries = blocking(move || files::list(&e.root, &rel)).await?;
    Ok(Json(json!({ "entries": entries })))
}

/// `attachment; filename*=UTF-8''...`
pub(crate) fn disposition(name: &str, inline: bool) -> HeaderValue {
    let enc: String = name
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    let kind = if inline { "inline" } else { "attachment" };
    HeaderValue::from_str(&format!("{kind}; filename*=UTF-8''{enc}")).unwrap_or(HeaderValue::from_static("attachment"))
}

/// `bytes=a-b` / `bytes=a-` / `bytes=-n` within `len`.
fn parse_range(h: &str, len: u64) -> Option<(u64, u64)> {
    let r = h.strip_prefix("bytes=")?;
    if r.contains(',') {
        return None;
    }
    let (a, b) = r.split_once('-')?;
    let (start, end) = match (a.trim(), b.trim()) {
        ("", n) => {
            let n: u64 = n.parse().ok()?;
            (len.saturating_sub(n), len.checked_sub(1)?)
        }
        (a, "") => (a.parse().ok()?, len.checked_sub(1)?),
        (a, b) => (a.parse().ok()?, b.parse::<u64>().ok()?.min(len.checked_sub(1)?)),
    };
    (start <= end && end < len).then_some((start, end))
}

/// A file, resumable (Range requests), streamed in 256 KB pieces.
async fn download(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Response> {
    let e = server(&app, &headers, &method, &id)?;
    send_file(&e, &path_q(&q), &headers, q.contains_key("inline")).await
}

/// The file download itself, for [`download`] and one-use links. The path
/// goes through `files::resolve` (the server-folder check) here.
async fn send_file(e: &Entry, rel: &str, headers: &HeaderMap, inline: bool) -> ApiResult<Response> {
    let p = files::resolve(&e.root, rel).map_err(bad)?;
    let meta = tokio::fs::metadata(&p).await.map_err(|_| not_found("file"))?;
    if meta.is_dir() {
        return Err(bad("That's a folder; download it as a zip."));
    }
    let len = meta.len();
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|h| parse_range(h, len).ok_or(()));
    let (start, end, status) = match range {
        None => (0, len.saturating_sub(1), StatusCode::OK),
        Some(Ok((s, e))) => (s, e, StatusCode::PARTIAL_CONTENT),
        Some(Err(())) => {
            return Ok((StatusCode::RANGE_NOT_SATISFIABLE, [(header::CONTENT_RANGE, format!("bytes */{len}"))]).into_response());
        }
    };
    let count = if len == 0 { 0 } else { end - start + 1 };
    let mut file = std::fs::File::open(&p).map_err(|e| bad(format!("can't open {rel}: {e}")))?;
    file.seek(SeekFrom::Start(start)).map_err(bad)?;
    let body = Body::from_stream(tokio_util::io::ReaderStream::with_capacity(
        tokio::io::AsyncReadExt::take(tokio::fs::File::from_std(file), count),
        256 * 1024,
    ));
    let mut r = Response::builder()
        .status(status)
        .header(header::CONTENT_LENGTH, count)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_DISPOSITION, disposition(&name, inline))
        .header(header::CONTENT_TYPE, if inline { inline_type(&name) } else { "application/octet-stream" })
        // A file from a server folder never runs as a page of the panel.
        .header(header::CONTENT_SECURITY_POLICY, "sandbox; default-src 'none'; img-src 'self'")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CACHE_CONTROL, "no-store");
    if status == StatusCode::PARTIAL_CONTENT {
        r = r.header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{len}"));
    }
    r.body(body).map_err(bad)
}

/// What a file may be shown inline as: text or a raster image. Never HTML
/// or SVG, which could run script with the panel's origin.
fn inline_type(name: &str) -> &'static str {
    match crate::ui::mime(name) {
        t @ ("image/png" | "image/jpeg" | "image/gif" | "image/webp") => t,
        _ => "text/plain; charset=utf-8",
    }
}

/// Sends what's written to it down a channel, in 256 KB pieces.
pub(crate) struct ChanWriter {
    pub(crate) tx: tokio::sync::mpsc::Sender<Result<Bytes, std::io::Error>>,
    pub(crate) buf: Vec<u8>,
}

impl ChanWriter {
    fn send(&mut self) -> std::io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let chunk = Bytes::from(std::mem::replace(&mut self.buf, Vec::with_capacity(256 * 1024)));
        self.tx
            .blocking_send(Ok(chunk))
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "download cancelled"))
    }
}

impl std::io::Write for ChanWriter {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(b);
        if self.buf.len() >= 256 * 1024 {
            self.send()?;
        }
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.send()
    }
}

/// Folders and files as one zip, streamed while it's made.
async fn zip(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Query(q): Query<Vec<(String, String)>>,
) -> ApiResult<Response> {
    let (e, who) = server_who(&app, &headers, &method, &id)?;
    let paths: Vec<String> = q.iter().filter(|(k, _)| k == "path").map(|(_, v)| v.clone()).collect();
    let name = q.iter().find(|(k, _)| k == "name").map(|(_, v)| v.clone());
    send_zip(&e, &paths, name, !who.sees_secrets())
}

/// The zip download itself, for [`zip`] and one-use links. Every path goes
/// through `files::resolve` (the server-folder check) here. `hide` leaves
/// out server.properties and Hopper's own folders (`crate::secrets`).
fn send_zip(e: &Entry, paths: &[String], name: Option<String>, hide: bool) -> ApiResult<Response> {
    let mut items = Vec::new();
    for p in paths {
        items.push(files::resolve(&e.root, p).map_err(bad)?);
    }
    if items.is_empty() {
        items.push(e.root.clone());
    }
    // Entries are named relative to the folder the items are in.
    let base = items[0].parent().map(|p| p.to_path_buf()).unwrap_or_else(|| e.root.clone());
    let base = if items.len() == 1 && items[0] == e.root { e.root.clone() } else { base };
    let name = name
        .unwrap_or_else(|| match (items.len(), items[0].file_name()) {
            (1, Some(n)) if items[0] != e.root => format!("{}.zip", n.to_string_lossy()),
            _ => format!("{}.zip", e.name),
        });
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    let root = e.root.clone();
    let at_root = base == root;
    tokio::task::spawn_blocking(move || {
        let w = ChanWriter { tx: tx.clone(), buf: Vec::with_capacity(256 * 1024) };
        let skip = move |n: &str| ((at_root || hide) && files::is_internal(n)) || (hide && crate::secrets::is_secret_file(n));
        let res = if items.len() == 1 && items[0] == root {
            let kids: Vec<_> = std::fs::read_dir(&root).map(|rd| rd.flatten().map(|d| d.path()).collect()).unwrap_or_default();
            crate::zipstream::zip_paths(w, &root, &kids, &skip)
        } else {
            crate::zipstream::zip_paths(w, &base, &items, &skip)
        };
        if let Err(err) = res
            && err.kind() != std::io::ErrorKind::BrokenPipe
        {
            log::warn!("zip download: {err}");
            let _ = tx.blocking_send(Err(err));
        }
    });
    Response::builder()
        .header(header::CONTENT_TYPE, "application/zip")
        .header(header::CONTENT_DISPOSITION, disposition(&name, false))
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from_stream(tokio_stream::wrappers::ReceiverStream::new(rx)))
        .map_err(bad)
}

// ---- one-use file links (design/multi-panel.md, B1) ------------------------------

/// Most paths one zip link may name.
const LINK_MAX_PATHS: usize = 1000;
/// Largest link request: 1000 ordinary paths fit easily.
const LINK_MAX_BODY: usize = 256 * 1024;

#[derive(Deserialize)]
struct LinkBody {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    zip: bool,
    #[serde(default)]
    inline: bool,
    #[serde(default)]
    name: Option<String>,
    /// One entry inside the zip or jar at `path` (the Files tab's zip view).
    #[serde(default)]
    entry: Option<String>,
    /// One of the server's backups, by its name in the Backups tab.
    #[serde(default)]
    backup: Option<String>,
}

/// Longest name of an entry inside a zip a link may hold.
const LINK_MAX_ENTRY: usize = 4096;

/// A one-use link (60 s) to download or preview files of this server, for
/// a page that signs in with a bearer token and so can't use a plain
/// `<a href>` (design/multi-panel.md, B1). Bound to the asking session,
/// this server and these exact paths; the paths are checked now and again
/// when the link is used.
async fn link(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<LinkBody>,
) -> ApiResult<Json<Value>> {
    let e = server(&app, &headers, &method, &id)?;
    let cred = crate::auth::hash_token(&crate::api::token(&headers).0);
    let acct = app.auth.account_key(&cred).unwrap_or_else(|| cred.clone());
    let issue = |purpose| -> ApiResult<Json<Value>> {
        let k = app.grants.issue(purpose, &cred, &acct, crate::api::origin_of(&headers)).map_err(|m| ApiError(StatusCode::TOO_MANY_REQUESTS, m.into()))?;
        // The secret goes in the query: the panel's logs record paths only.
        Ok(Json(json!({ "url": format!("/api/v1/link?k={k}"), "expires_in": crate::grants::LINK_TTL.as_secs() })))
    };
    // A backup is named, not a path: the same check as its download.
    if let Some(name) = b.backup {
        if b.path.is_some() || !b.paths.is_empty() || b.zip || b.inline || b.entry.is_some() {
            return Err(bad("Ask for a backup on its own."));
        }
        crate::backups_api::backup_exists(&e, &name)?;
        return issue(crate::grants::Purpose::Backup { server: id, name });
    }
    if let Some(en) = &b.entry
        && (b.zip || en.is_empty() || en.len() > LINK_MAX_ENTRY)
    {
        return Err(bad("Name one entry of one zip."));
    }
    let mut paths = b.paths;
    if let Some(p) = b.path {
        paths.insert(0, p);
    }
    if paths.len() > LINK_MAX_PATHS {
        return Err(bad(format!("At most {LINK_MAX_PATHS} files in one download.")));
    }
    if !b.zip && paths.len() != 1 {
        return Err(bad("Name one file, or ask for a zip."));
    }
    // Kept as the tidy path inside the folder, so padding like `./././`
    // that the folder check skips doesn't sit in memory with the link.
    for p in paths.iter_mut() {
        let full = files::resolve(&e.root, p).map_err(bad)?;
        if !full.exists() {
            return Err(not_found("file"));
        }
        if !b.zip && full.is_dir() {
            return Err(bad("That's a folder; download it as a zip."));
        }
        *p = files::rel_of(&e.root, &full);
    }
    let name = b.name.map(|n| n.chars().filter(|c| !c.is_control() && !matches!(c, '/' | '\\')).take(200).collect::<String>()).filter(|n| !n.is_empty());
    issue(crate::grants::Purpose::File { server: id, paths, zip: b.zip, inline: b.inline && !b.zip, name, entry: b.entry })
}

/// Uses a one-use file link. It's gone after the first try. The session
/// that asked must still be signed in, and its role and server access are
/// checked again as a read of that server's files.
pub(crate) async fn redeem_link(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> ApiResult<Response> {
    let expired = || ApiError(StatusCode::UNAUTHORIZED, "This link has expired or was already used. Ask for the file again.".into());
    let g = app.grants.take(q.get("k").map_or("", String::as_str)).ok_or_else(expired)?;
    let who = app.auth.check_hash(&g.cred, g.origin.as_deref()).ok_or_else(expired)?;
    // Checked as the same read on the panel's own page would be.
    let (id, route) = match &g.purpose {
        crate::grants::Purpose::File { server, entry: Some(_), .. } => (server.clone(), format!("/api/v1/fs/{server}/zip-entry")),
        crate::grants::Purpose::File { server, .. } => (server.clone(), format!("/api/v1/fs/{server}/file")),
        crate::grants::Purpose::Backup { server, name } => (server.clone(), format!("/api/v1/servers/{server}/backups/{name}/download")),
        crate::grants::Purpose::Live => return Err(expired()),
    };
    if let Some(msg) = crate::security::refusal(&who, &Method::GET, &route) {
        return Err(ApiError(StatusCode::FORBIDDEN, msg.into()));
    }
    let e = app.servers.get(&id).ok_or_else(|| not_found("server"))?;
    let hide = !who.sees_secrets();
    let secret = match &g.purpose {
        crate::grants::Purpose::File { paths, entry, .. } => crate::secrets::link_refusal(&who, &e.root, paths, entry.as_deref(), false),
        _ => crate::secrets::link_refusal(&who, &e.root, &[], None, true),
    };
    if let Some(msg) = secret {
        return Err(ApiError(StatusCode::FORBIDDEN, msg.into()));
    }
    match g.purpose {
        crate::grants::Purpose::Backup { name, .. } => crate::backups_api::send_backup(&e, name).await,
        crate::grants::Purpose::File { paths, entry: Some(entry), inline, .. } => crate::fs_zip::send_entry(&e, &paths[0], entry, inline).await,
        crate::grants::Purpose::File { paths, zip: true, name, .. } => send_zip(&e, &paths, name, hide),
        crate::grants::Purpose::File { paths, inline, .. } => send_file(&e, &paths[0], &headers, inline).await,
        crate::grants::Purpose::Live => Err(expired()),
    }
}

/// Every file under a folder, as (path inside it, size, modified time),
/// for Hopper's config compare.
async fn walk(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let e = server(&app, &headers, &method, &id)?;
    let rel = path_q(&q);
    let files = blocking(move || {
        let dir = files::resolve(&e.root, &rel)?;
        Ok(if dir.is_dir() { hopper_core::configdiff::walk_stats(&dir) } else { Vec::new() })
    })
    .await?;
    Ok(Json(json!({ "files": files })))
}

#[derive(Deserialize)]
struct HashesBody {
    paths: Vec<String>,
}

/// Content hashes of files, the way Hopper's deep compare makes them.
async fn hashes(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<HashesBody>,
) -> ApiResult<Json<Value>> {
    let e = server(&app, &headers, &method, &id)?;
    let out = blocking(move || {
        let mut out = serde_json::Map::new();
        for rel in b.paths {
            let p = files::resolve(&e.root, &rel)?;
            if let Some(h) = hopper_core::configdiff::file_hash(&p) {
                out.insert(rel, Value::String(h));
            }
        }
        Ok(out)
    })
    .await?;
    Ok(Json(json!({ "hashes": out })))
}

/// Most files one `texts` request reads, and most bytes of text it sends
/// back: a big pack's differing configs fit, a whole server folder doesn't.
const TEXTS_MAX_FILES: usize = 400;
const TEXTS_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// Many files' text in one request (the configs Hopper compares), instead
/// of one `text` request per file: a big pack's compare made hundreds and
/// ran into the rate limit. Every path gets the same checks as `text`; a
/// file that can't be read is listed in `errors`, and files past the byte
/// cap in `skipped`, so the caller can ask for those again.
async fn texts(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<HashesBody>,
) -> ApiResult<Json<Value>> {
    let (e, who) = server_who(&app, &headers, &method, &id)?;
    if b.paths.len() > TEXTS_MAX_FILES {
        return Err(bad(format!("At most {TEXTS_MAX_FILES} files at a time.")));
    }
    // The guard's secret check reads a GET's query; these paths come in
    // the body, so they get the same check here.
    if let Some(msg) = crate::secrets::link_refusal(&who, &e.root, &b.paths, None, false) {
        return Err(ApiError(StatusCode::FORBIDDEN, msg.into()));
    }
    let out = blocking(move || {
        let (mut texts, mut errors, mut skipped) = (serde_json::Map::new(), serde_json::Map::new(), Vec::new());
        let mut bytes = 0u64;
        for rel in b.paths {
            if texts.contains_key(&rel) || errors.contains_key(&rel) {
                continue;
            }
            match files::read_text(&e.root, &rel) {
                Ok(_) if bytes >= TEXTS_MAX_BYTES => skipped.push(Value::String(rel)),
                Ok(t) => {
                    bytes += t.size;
                    texts.insert(rel, Value::String(t.content));
                }
                Err(err) => {
                    errors.insert(rel, Value::String(format!("{err:#}")));
                }
            }
        }
        Ok(json!({ "texts": texts, "errors": errors, "skipped": skipped }))
    })
    .await?;
    Ok(Json(out))
}

/// Which of the named folders exist in the server folder.
async fn dirs(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let e = server(&app, &headers, &method, &id)?;
    let names: Vec<String> = q.get("names").map(|n| n.split(',').map(str::to_string).collect()).unwrap_or_default();
    let dirs: Vec<String> = names
        .into_iter()
        .filter(|n| files::resolve(&e.root, n).is_ok_and(|p| p.is_dir()))
        .collect();
    Ok(Json(json!({ "dirs": dirs })))
}

async fn read_text(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<files::Text>> {
    let e = server(&app, &headers, &method, &id)?;
    let rel = path_q(&q);
    Ok(Json(blocking(move || files::read_text(&e.root, &rel)).await?))
}

#[derive(Deserialize)]
struct SaveBody {
    path: String,
    content: String,
    /// The modified time the editor loaded; absent for a new file.
    modified: Option<u64>,
    #[serde(default)]
    force: bool,
}

async fn write_text(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<SaveBody>,
) -> ApiResult<Json<files::SaveResult>> {
    let e = server(&app, &headers, &method, &id)?;
    log::info!("{}: saving {}", e.name, b.path);
    Ok(Json(blocking(move || files::write_text(&e.root, &b.path, &b.content, b.modified, b.force)).await?))
}

#[derive(Deserialize)]
struct OpsBody {
    ops: Vec<Op>,
}

/// Runs operations in order, stopping at the first that fails.
async fn ops(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<OpsBody>,
) -> ApiResult<Json<Value>> {
    let e = server(&app, &headers, &method, &id)?;
    let name = e.name.clone();
    let (done, trashed) = blocking(move || {
        let (mut done, mut trashed) = (Vec::new(), Vec::new());
        for op in b.ops {
            log::info!("{name}: {op:?}");
            let (d, t) = files::run_traced(&e.root, op)?;
            done.push(d);
            trashed.extend(t);
        }
        Ok((done, trashed))
    })
    .await?;
    // `trashed`: what went to the trash, each with the id that puts it back.
    Ok(Json(json!({ "done": done, "trashed": trashed })))
}

async fn trash_list(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let e = server(&app, &headers, &method, &id)?;
    let items = blocking(move || files::list_trash(&e.root)).await?;
    Ok(Json(json!({ "items": items })))
}

/// Earlier versions of one file (saved over, or deleted), newest first.
async fn history(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let e = server(&app, &headers, &method, &id)?;
    let rel = path_q(&q).trim_matches('/').replace('\\', "/");
    let items = blocking(move || Ok(files::list_trash(&e.root)?.into_iter().filter(|t| t.path == rel && !t.dir).collect::<Vec<_>>())).await?;
    Ok(Json(json!({ "versions": items })))
}

/// A version against the file as it is now, line by line.
async fn diff(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let e = server(&app, &headers, &method, &id)?;
    let rel = path_q(&q);
    let version = q.get("version").cloned().unwrap_or_default();
    let lines = blocking(move || {
        let old = files::trash_text(&e.root, &version)?;
        let now = files::read_text(&e.root, &rel).map(|t| t.content.replace("\r\n", "\n")).unwrap_or_default();
        Ok(hopper_core::configdiff::line_diff(&old, &now)
            .into_iter()
            .map(|l| {
                let k = match l.kind {
                    hopper_core::configdiff::LineKind::Same => "same",
                    hopper_core::configdiff::LineKind::Del => "del",
                    hopper_core::configdiff::LineKind::Add => "add",
                    hopper_core::configdiff::LineKind::Change => "change",
                };
                json!({ "k": k, "old": l.server, "new": l.client, "on": l.server_no.map(|n| n + 1), "nn": l.client_no.map(|n| n + 1) })
            })
            .collect::<Vec<_>>())
    })
    .await?;
    Ok(Json(json!({ "lines": lines })))
}

/// Text in files and names, under a folder.
async fn search(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let (e, who) = server_who(&app, &headers, &method, &id)?;
    let rel = path_q(&q);
    let query = q.get("q").cloned().unwrap_or_default();
    if query.trim().len() < 2 {
        return Err(bad("Search for at least 2 characters."));
    }
    let regex = q.get("regex").is_some_and(|v| v == "1" || v == "true");
    let (mut hits, more) = blocking(move || files::search(&e.root, &rel, &query, regex, 500)).await?;
    // A search reads inside files: not server.properties for those who may not open it.
    hits.retain(|h| crate::secrets::shows(&who, &h.path));
    Ok(Json(json!({ "hits": hits, "more": more })))
}

#[derive(Deserialize)]
struct RestoreBody {
    id: String,
}

async fn trash_restore(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<RestoreBody>,
) -> ApiResult<Json<Value>> {
    let e = server(&app, &headers, &method, &id)?;
    let to = blocking(move || files::restore(&e.root, &b.id)).await?;
    Ok(Json(json!({ "path": to })))
}

#[derive(Deserialize)]
struct PurgeBody {
    #[serde(default)]
    ids: Vec<String>,
}

async fn trash_purge(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<PurgeBody>,
) -> ApiResult<Json<Value>> {
    let e = server(&app, &headers, &method, &id)?;
    log::info!("{}: emptying {} trash item(s)", e.name, if b.ids.is_empty() { "all".into() } else { b.ids.len().to_string() });
    let n = blocking(move || files::purge(&e.root, &b.ids)).await?;
    Ok(Json(json!({ "removed": n })))
}

#[derive(Deserialize)]
struct StartBody {
    path: String,
    size: u64,
    #[serde(default)]
    overwrite: bool,
}

async fn upload_start(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<StartBody>,
) -> ApiResult<Response> {
    let e = server(&app, &headers, &method, &id)?;
    let path = b.path.clone();
    match blocking(move || files::upload_start(&e.root, &b.path, b.size, b.overwrite)).await {
        Ok(up) => Ok(Json(json!({ "id": up.id, "offset": 0, "path": up.path })).into_response()),
        Err(ApiError(_, msg)) if msg.ends_with("already exists.") => {
            Ok((StatusCode::CONFLICT, Json(json!({ "error": msg, "exists": path })))
                .into_response())
        }
        Err(err) => Err(err),
    }
}

#[derive(Deserialize)]
struct FetchBody {
    path: String,
    url: String,
    size: u64,
    sha1: String,
}

/// Puts a file at `path` by downloading it here from a mod host, instead
/// of Hopper uploading it (see `files::fetch_into`: the hosts, the sha1
/// check, the replaced file going to the trash). The same access as an
/// upload.
async fn fetch(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Json(b): Json<FetchBody>,
) -> ApiResult<Json<Value>> {
    let e = server(&app, &headers, &method, &id)?;
    let path = b.path.clone();
    let r = blocking(move || files::fetch_into(&e.root, &b.path, &b.url, b.size, &b.sha1)).await;
    if let Err(err) = &r {
        log::warn!("fetch {path} for server {id}: {}", err.1);
    }
    r?;
    Ok(Json(json!({ "path": path })))
}

async fn upload_status(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path((id, up)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let e = server(&app, &headers, &method, &id)?;
    let (u, have, done) = blocking(move || files::upload_status(&e.root, &up)).await?;
    Ok(Json(json!({ "id": u.id, "path": u.path, "size": u.size, "offset": have, "done": done })))
}

async fn upload_chunk(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path((id, up)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Response> {
    let e = server(&app, &headers, &method, &id)?;
    write_chunk(format!("server {id}"), e.root.clone(), up, &q, body).await
}

/// Writes one chunk of an upload in `dir` (a server's folder, or the
/// incoming folder). Every refusal is logged with its reason: a client on a
/// slow or dropping link otherwise only shows a bare 400 in the audit log.
pub(crate) async fn write_chunk(
    place: String,
    dir: std::path::PathBuf,
    up: String,
    q: &HashMap<String, String>,
    body: Result<Bytes, BytesRejection>,
) -> ApiResult<Response> {
    let offset: u64 = q.get("offset").and_then(|o| o.parse().ok()).ok_or_else(|| {
        log::warn!("upload {up} to {place}: refused a chunk without an offset");
        bad("offset is required")
    })?;
    // Axum's own answer here is a plain-text 400 nobody logs; the usual
    // cause is the connection dropping while the chunk was on its way.
    let body = body.map_err(|r| {
        log::warn!("upload {up} to {place}: the chunk at {offset} didn't arrive whole ({}): {}", r.status(), r.body_text());
        let msg = if r.status() == StatusCode::PAYLOAD_TOO_LARGE {
            format!("That chunk is bigger than Hopper Server takes ({} MB at most).", MAX_CHUNK >> 20)
        } else {
            "The chunk didn't arrive whole (the connection dropped while sending it). Send it again.".to_string()
        };
        ApiError(r.status(), msg)
    })?;
    let len = body.len();
    let (u, p) = (up.clone(), place.clone());
    match blocking(move || files::upload_chunk(&dir, &u, offset, &body)).await {
        Ok(Ok(r)) => Ok(Json(r).into_response()),
        // Past where the upload stands: say where to go on.
        Ok(Err(have)) => {
            log::info!("upload {up} to {p}: a chunk at {offset} came after the {have} bytes that arrived; told the client");
            Ok((StatusCode::CONFLICT, Json(json!({ "error": "offset mismatch", "offset": have }))).into_response())
        }
        Err(err) => {
            log::warn!("upload {up} to {p}: refused {len} bytes at {offset}: {}", err.1);
            Err(err)
        }
    }
}

async fn upload_cancel(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    method: Method,
    Path((id, up)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let e = server(&app, &headers, &method, &id)?;
    blocking(move || files::upload_cancel(&e.root, &up)).await?;
    Ok(Json(json!({ "ok": true })))
}

#[cfg(test)]
mod tests {
    use super::{inline_type, parse_range};

    #[test]
    fn inline_never_html_or_svg() {
        assert_eq!(inline_type("x.html"), "text/plain; charset=utf-8");
        assert_eq!(inline_type("x.svg"), "text/plain; charset=utf-8");
        assert_eq!(inline_type("x.js"), "text/plain; charset=utf-8");
        assert_eq!(inline_type("icon.png"), "image/png");
    }

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-99", 1000), Some((0, 99)));
        assert_eq!(parse_range("bytes=500-", 1000), Some((500, 999)));
        assert_eq!(parse_range("bytes=-100", 1000), Some((900, 999)));
        assert_eq!(parse_range("bytes=900-5000", 1000), Some((900, 999)));
        assert_eq!(parse_range("bytes=1000-", 1000), None);
        assert_eq!(parse_range("bytes=5-1", 1000), None);
        assert_eq!(parse_range("bytes=0-1,5-6", 1000), None);
        assert_eq!(parse_range("items=0-1", 1000), None);
        assert_eq!(parse_range("bytes=0-", 0), None);
    }
}
