//! Everything the web UI needs from the server, all of it read-only:
//!
//! - `GET /ui/api/...`: the same data as the token API (`/api/tasks`, `/api/tasks/:id`,
//!   `/api/sessions`, `/api/tags`, produced by the very same handlers) plus `/ui/api/overview`.
//!   No token: the server listens on 127.0.0.1 only, and there is no write route here. Every
//!   change still goes through `/api/...` with the token.
//! - `GET /ui/events`: server-sent events. `hello` first, then a `change` event with the new data
//!   version whenever a state-changing route succeeded. The payload is only the version number;
//!   the page refetches what it shows.
//! - Everything else: the built UI from `DRTASKS_UI_DIR` (default `/ui`), with `index.html` as
//!   the fallback for client-side routes.

use crate::app::{self, ApiError, AppState};
use crate::dashboard::{self, ACTIVITY_LEN};
use crate::db::{DbError, TaskFilter};
use axum::{
    extract::{Query, State},
    http::{header, HeaderValue, Method, StatusCode, Uri},
    middleware,
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::get,
    Json, Router,
};
use axum::extract::Path;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::path::PathBuf;
use std::time::Duration;

const CSP: &str =
    "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'";

/// How often the change stream sends a `: ping` comment so proxies and browsers keep it open.
const PING_EVERY: Duration = Duration::from_secs(20);

/// The routes of the UI platform. They are merged into the main router; the security headers
/// apply to every response of these routes (the JSON, the stream and the static files).
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/ui/api/tasks", get(app::list_tasks))
        .route("/ui/api/tasks/:id", get(app::show_task))
        .route("/ui/api/tasks/:id/segments", get(app::list_segments))
        .route("/ui/api/search", get(app::search_tasks))
        .route("/ui/api/sessions", get(app::sessions))
        .route("/ui/api/tags", get(app::list_tags))
        .route("/ui/api/overview", get(overview))
        .route("/ui/api/dashboard", get(dashboard))
        .route("/ui/api/accounts", get(app::list_accounts))
        .route("/ui/api/held-since", get(held_since))
        .route("/ui/api/pings", get(pings))
        .route("/ui/events", get(events))
        .fallback(static_files)
        .layer(middleware::map_response(security_headers))
        // the files have their own, stricter headers: added after the layer above so it does not
        // replace them
        .merge(
            Router::new()
                .route("/ui/files/:id", get(file))
                .layer(middleware::map_response(file_headers)),
        )
}

async fn security_headers(mut resp: Response) -> Response {
    let h = resp.headers_mut();
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(CSP));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    resp
}

/// The headers of everything under `/ui/files`: the page policy does not apply (a file never gets to
/// load anything, and `sandbox` keeps a script out of it even if a browser were to render it).
async fn file_headers(mut resp: Response) -> Response {
    let h = resp.headers_mut();
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(FILE_CSP));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(
        header::HeaderName::from_static("cross-origin-resource-policy"),
        HeaderValue::from_static("same-origin"),
    );
    resp
}

const FILE_CSP: &str = "default-src 'none'; sandbox";
const FILE_CACHE: &str = "public, max-age=31536000, immutable";

/// `GET /ui/files/:id`: the bytes of an attachment, no token (like the other read-only UI routes).
/// An image (detected from its bytes) is served inline with its image type; EVERY other file is
/// `application/octet-stream` with `Content-Disposition: attachment`, so an uploaded html or svg
/// file can never run script on this origin. The ETag is the sha256 and the file is immutable.
async fn file(State(s): State<AppState>, Path(id): Path<String>, headers: axum::http::HeaderMap) -> Response {
    let Some(id) = id.parse::<i64>().ok().filter(|n| *n > 0) else {
        return plain(StatusCode::NOT_FOUND, "not found");
    };
    let stored = {
        let db = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db.attachment_file(id)
    };
    let file = match stored {
        Ok(Some(f)) => f,
        Ok(None) => return plain(StatusCode::NOT_FOUND, "not found"),
        Err(_) => return plain(StatusCode::INTERNAL_SERVER_ERROR, "internal error"),
    };
    let etag = format!("\"{}\"", file.sha256);
    let not_modified = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == "*" || t.trim().trim_start_matches("W/") == etag));
    let content_type = if file.kind == "image" { file.mime.as_str() } else { "application/octet-stream" };
    let disposition = crate::attachment::content_disposition(&file.kind, &file.name);
    let mut resp = if not_modified { StatusCode::NOT_MODIFIED.into_response() } else { file.data.into_response() };
    let h = resp.headers_mut();
    if !not_modified {
        if let Ok(v) = HeaderValue::from_str(content_type) {
            h.insert(header::CONTENT_TYPE, v);
        }
        if let Ok(v) = HeaderValue::from_str(&disposition) {
            h.insert(header::CONTENT_DISPOSITION, v);
        }
    }
    if let Ok(v) = HeaderValue::from_str(&etag) {
        h.insert(header::ETAG, v);
    }
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(FILE_CACHE));
    resp
}

// ---------- overview ----------

#[derive(Deserialize)]
struct OverviewQuery {
    project: Option<String>,
    range_start: Option<String>,
    range_end: Option<String>,
}

/// Select the date used by the summary: closed work by its finish/cancel date, open work by creation.
fn overview_date<'a>(status: &str, created: &'a str, finished: Option<&'a str>, cancelled: Option<&'a str>) -> &'a str {
    match status {
        "done" => finished.unwrap_or(created),
        "cancelled" => cancelled.unwrap_or(created),
        _ => created,
    }
}

fn overview_in_range(status: &str, created: &str, finished: Option<&str>, cancelled: Option<&str>, from: Option<&str>, to: Option<&str>) -> bool {
    if matches!((from, to), (Some(a), Some(b)) if a >= b) {
        return false;
    }
    let date = overview_date(status, created, finished, cancelled);
    from.map_or(true, |start| date >= start) && to.map_or(true, |end| date < end)
}

/// `{ projects, totals, by_status }` over the work items (task and bug) of one project, or of all
/// of them. `projects` is always the full list (from the items and the sessions), so a project
/// picker does not shrink when a project is selected. Containers are left out: their points are
/// the points of the work items below them, which would count twice.
async fn overview(
    State(s): State<AppState>,
    Query(q): Query<OverviewQuery>,
) -> Result<Json<Value>, ApiError> {
    let (all, sessions) = {
        let db = s.db.lock().unwrap_or_else(|e| e.into_inner());
        (db.list_tasks_query(&TaskFilter::default())?, db.list_sessions()?)
    };
    let attachments = app::attachment_summary(&s)?;
    let project = q.project.as_deref().filter(|p| !p.is_empty());
    let projects: BTreeSet<&str> = all
        .iter()
        .map(|t| t.project.as_str())
        .chain(sessions.iter().map(|x| x.project.as_str()))
        .collect();

    let (mut done_points, mut total_points, mut unpointed) = (0.0_f64, 0.0_f64, 0_u32);
    let mut by_status: BTreeMap<&str, u32> = BTreeMap::new();
    for t in all
        .iter()
        .filter(|t| t.kind == "task" || t.kind == "bug")
        .filter(|t| project.map_or(true, |p| t.project == p))
        .filter(|t| overview_in_range(&t.status, &t.created_at, t.finished_at.as_deref(), t.cancelled_at.as_deref(), q.range_start.as_deref(), q.range_end.as_deref()))
    {
        // a cancelled item is counted by status, but is not part of the points (and never done)
        if t.status != "cancelled" {
            match t.points {
                Some(p) => {
                    total_points += p;
                    if t.status == "done" {
                        done_points += p;
                    }
                }
                None => unpointed += 1,
            }
        }
        *by_status.entry(t.status.as_str()).or_default() += 1;
    }
    Ok(Json(json!({
        "projects": projects,
        "totals": { "done_points": done_points, "total_points": total_points, "unpointed": unpointed },
        "by_status": by_status,
        "attachments": attachments,
    })))
}

// ---------- held since ----------

/// `{ "T-5": "2026-11-17T09:00:00.000Z" }`: for each work item a session is working on right now
/// (in progress, stalled or being reviewed), when its holder started it (the time of its last
/// `started`, or `review_started` for a review). An item that was only handed out and not started
/// yet is left out. The sessions panel shows it as "since ...".
async fn held_since(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let db = s.db.lock().unwrap_or_else(|e| e.into_inner());
    let mut since: BTreeMap<String, String> = BTreeMap::new();
    for t in db.list_tasks_query(&TaskFilter::default())? {
        if t.kind != "task" && t.kind != "bug" {
            continue;
        }
        let event = match t.status.as_str() {
            "in_progress" => "started",
            "reviewing" => "review_started",
            "stalled" if t.holder.is_some() => "started",
            "stalled" => "review_started",
            _ => continue,
        };
        let (_, events) = db.get_task(&t.id)?;
        if let Some(e) = events.iter().rev().find(|e| e.kind == event) {
            since.insert(t.id, e.at.clone());
        }
    }
    Ok(Json(json!(since)))
}

// ---------- pings ----------

/// `{ "T-5": "2026-11-17T09:00:00.000Z" }`: for each `stalled` item, when the server first asked
/// its holder whether it is still working (the first `ping` event after the holder's last answer;
/// a later ping of the same silence only repeats the question). The task JSON does not carry the
/// ping time, and the UI says "no answer to the server's ping, sent 12 minutes ago".
async fn pings(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let db = s.db.lock().unwrap_or_else(|e| e.into_inner());
    let mut pinged: BTreeMap<String, String> = BTreeMap::new();
    for t in db.list_tasks_query(&TaskFilter::default())? {
        if t.status != "stalled" {
            continue;
        }
        let (_, events) = db.get_task(&t.id)?;
        let pings: Vec<&str> = events.iter().filter(|e| e.kind == "ping").map(|e| e.at.as_str()).collect();
        // times are ISO-8601 in one format, so they compare as text
        let first_unanswered = pings.iter().find(|at| t.holder_seen_at.as_deref().map_or(true, |seen| **at > seen));
        if let Some(at) = first_unanswered.or(pings.last()) {
            pinged.insert(t.id, at.to_string());
        }
    }
    Ok(Json(json!(pinged)))
}

#[derive(Deserialize)]
struct DashboardQuery {
    project: Option<String>,
    days: Option<u32>,
}

/// `GET /ui/api/dashboard?project=<p>&days=7|30|90`: the dashboard, read-only (see `dashboard`).
/// No project means all of them; `days` defaults to 7 and is refused when it is not one of the ranges.
/// The data is read in one lock, so the parts agree with each other.
async fn dashboard(
    State(s): State<AppState>,
    Query(q): Query<DashboardQuery>,
) -> Result<Json<Value>, ApiError> {
    let days = q.days.unwrap_or(7);
    if !dashboard::RANGES.contains(&days) {
        return Err(ApiError::from(DbError::Invalid("days must be 7, 30 or 90".into())));
    }
    let project = q.project.as_deref().filter(|p| !p.is_empty());
    let connected = s.live.connected();
    let db = s.db.lock().unwrap_or_else(|e| e.into_inner());
    let now = db.now_iso()?;
    let tasks = db.list_tasks_query(&TaskFilter::default())?;
    let sessions = db.list_sessions()?;
    let activity = db.recent_events(project, ACTIVITY_LEN as i64)?;
    drop(db);
    Ok(Json(dashboard::build(&dashboard::Input {
        now: &now,
        days,
        project,
        tasks: &tasks,
        sessions: &sessions,
        connected: &connected,
        activity: &activity,
    })))
}

// ---------- change stream ----------

async fn events(State(s): State<AppState>) -> impl IntoResponse {
    let mut rx = s.changes.subscribe();
    let version = *rx.borrow_and_update();
    let hello = Event::default().event("hello").data(version.to_string());
    let changes = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.changed().await.ok()?; // ends when the server shuts down
        let version = *rx.borrow_and_update();
        let event = Event::default().event("change").data(version.to_string());
        Some((Ok::<_, Infallible>(event), rx))
    });
    let stream = futures_util::stream::once(async move { Ok::<_, Infallible>(hello) }).chain(changes);
    Sse::new(stream).keep_alive(KeepAlive::new().interval(PING_EVERY).text("ping"))
}

// ---------- static files ----------

fn plain(status: StatusCode, text: &'static str) -> Response {
    (status, [(header::CONTENT_TYPE, "text/plain; charset=utf-8")], text).into_response()
}

/// Is this path one of the JSON or stream routes (so an unknown one is a 404, never the page)?
fn is_api_path(path: &str) -> bool {
    let under = |prefix: &str| path == prefix || path.starts_with(&format!("{prefix}/"));
    under("/api") || under("/ui")
}

/// Decode `%XX` escapes; `None` when the result is not UTF-8 or the escapes are malformed.
fn percent_decode(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The path segments of a request path, checked: no `.`/`..` segment, no NUL or backslash, so
/// the result can only name something below the UI directory. Empty segments (`//`) are dropped.
fn safe_segments(path: &str) -> Option<Vec<String>> {
    let decoded = percent_decode(path)?;
    if decoded.contains(['\0', '\\']) {
        return None;
    }
    let segments: Vec<String> = decoded.split('/').filter(|s| !s.is_empty()).map(String::from).collect();
    if segments.iter().any(|s| s == "." || s == "..") {
        return None;
    }
    Some(segments)
}

const ASSET_EXTENSIONS: [&str; 17] = [
    "js", "mjs", "css", "map", "png", "jpg", "jpeg", "gif", "svg", "ico", "webp", "woff", "woff2", "ttf",
    "json", "txt", "webmanifest",
];

fn extension(name: &str) -> Option<String> {
    name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())
}

fn content_type(ext: Option<&str>) -> &'static str {
    match ext {
        Some("html") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") | Some("map") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("ttf") => "font/ttf",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

async fn read_file(path: PathBuf) -> Option<Vec<u8>> {
    let meta = tokio::fs::metadata(&path).await.ok()?;
    if !meta.is_file() {
        return None;
    }
    tokio::fs::read(&path).await.ok()
}

fn file_response(body: Vec<u8>, ext: Option<&str>, cache: &'static str) -> Response {
    (
        [(header::CONTENT_TYPE, content_type(ext)), (header::CACHE_CONTROL, cache)],
        body,
    )
        .into_response()
}

/// Serve the built UI. A file that exists is served as it is (files under `assets/` have a
/// content hash in their name, so they are cached for a year; everything else must be
/// revalidated). An unknown path without a file extension is a client-side route and gets
/// `index.html`; a missing asset is a 404.
async fn static_files(State(s): State<AppState>, method: Method, uri: Uri) -> Response {
    let path = uri.path();
    if is_api_path(path) {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "not found" }))).into_response();
    }
    if method != Method::GET && method != Method::HEAD {
        let mut resp = plain(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        resp.headers_mut().insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
        return resp;
    }
    let Some(segments) = safe_segments(path) else {
        return plain(StatusCode::BAD_REQUEST, "bad path");
    };
    let index = read_file(s.ui_dir.join("index.html")).await;
    let Some(index) = index else {
        return plain(
            StatusCode::SERVICE_UNAVAILABLE,
            "UI is not built. Build it with `scripts/npm.sh run build` or rebuild the Docker image; the JSON API works without it.",
        );
    };

    let last = segments.last().map(String::as_str).unwrap_or("");
    let ext = extension(last);
    if !segments.is_empty() {
        let file = segments.iter().fold(s.ui_dir.clone(), |dir, seg| dir.join(seg));
        if let Some(body) = read_file(file).await {
            let cache = if segments.len() > 1 && segments[0] == "assets" {
                "public, max-age=31536000, immutable"
            } else {
                "no-cache"
            };
            return file_response(body, ext.as_deref(), cache);
        }
        if ext.as_deref().is_some_and(|e| ASSET_EXTENSIONS.contains(&e)) {
            return plain(StatusCode::NOT_FOUND, "not found");
        }
    }
    file_response(index, Some("html"), "no-cache")
}

#[cfg(test)]
mod overview_range_tests {
    use super::overview_in_range;

    const FROM: &str = "2026-03-08T00:00:00.000Z";
    const TO: &str = "2026-03-09T00:00:00.000Z";

    #[test]
    fn uses_finish_for_done_cancel_for_cancelled_and_creation_for_open_items() {
        assert!(overview_in_range("done", "2026-01-01T00:00:00.000Z", Some("2026-03-08T12:00:00.000Z"), None, Some(FROM), Some(TO)));
        assert!(overview_in_range("cancelled", "2026-01-01T00:00:00.000Z", None, Some("2026-03-08T12:00:00.000Z"), Some(FROM), Some(TO)));
        assert!(overview_in_range("in_progress", "2026-03-08T12:00:00.000Z", None, None, Some(FROM), Some(TO)));
        assert!(!overview_in_range("done", "2026-03-08T12:00:00.000Z", Some("2026-03-07T12:00:00.000Z"), None, Some(FROM), Some(TO)));
    }

    #[test]
    fn range_start_is_inclusive_end_is_exclusive_and_inverted_bounds_match_nothing() {
        assert!(overview_in_range("todo", FROM, None, None, Some(FROM), Some(TO)));
        assert!(!overview_in_range("todo", TO, None, None, Some(FROM), Some(TO)));
        assert!(!overview_in_range("todo", FROM, None, None, Some(TO), Some(FROM)));
    }
}
