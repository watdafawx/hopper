//! Routes added to bring the panel's console area closer to Hopper desktop.
//!
//! The console's "Whole log file" view (desktop's Live / Whole log file
//! switch): this run's `logs/latest.log`, read from the start and then
//! followed by byte offset. Who may read it: the guard middleware checks
//! the signed-in account sees this server (`/api/v1/servers/{id}/…`).

use crate::App;
use crate::api::{ApiResult, bad, not_found, require};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Method};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub fn routes() -> Router<Arc<App>> {
    Router::new().route("/api/v1/servers/{id}/console/log", get(log_file))
}

#[derive(Deserialize)]
struct From {
    /// Where the last read ended (0: from the start).
    #[serde(default)]
    from: u64,
}

/// `{ text, end, reset, cut, missing }`: a
/// [`hopper_core::hosting::logshare::Tail`].
async fn log_file(State(app): State<Arc<App>>, headers: HeaderMap, method: Method, Path(id): Path<String>, Query(q): Query<From>) -> ApiResult<Json<Value>> {
    require(&app, &headers, &method)?;
    let e = app.servers.get(&id).ok_or_else(|| not_found("server"))?;
    let root = e.root.clone();
    let v = tokio::task::spawn_blocking(move || hopper_core::hosting::logshare::tail(&root, q.from))
        .await
        .map_err(bad)?
        .map_err(|e| bad(format!("{e:#}")))?;
    Ok(Json(json!(v)))
}
