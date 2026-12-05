#![allow(dead_code)] // each test program uses a different part of this module
//! Shared by the server test programs that run requests in the background (`mod common;`). A
//! long-poll (`/api/wait`, `/api/hold`) that never answers fails its test after `DEADLINE` instead
//! of hanging the run.

use std::future::Future;
use std::time::Duration;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use serde_json::Value;
use tower::ServiceExt;
use std::path::PathBuf;
use std::time::SystemTime;

/// The longest a test waits for one background request to answer.
pub const DEADLINE: Duration = Duration::from_secs(20);

pub fn memory_app(db: drtasks_server::db::Db, token: &str, wait_window: Duration) -> Router {
    drtasks_server::app::router(drtasks_server::app::AppState::new(
        db,
        token.to_string(),
        PathBuf::from("/nonexistent"),
        wait_window,
    ))
}

pub fn memory_app_default(token: &str) -> Router {
    memory_app(
        drtasks_server::db::Db::open(":memory:").unwrap(),
        token,
        Duration::from_millis(200),
    )
}

pub fn memory_app_with_db_default(db: drtasks_server::db::Db, token: &str) -> Router {
    memory_app(db, token, Duration::from_millis(50))
}

pub fn tmp_path(prefix: &str, tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "drtasks-{prefix}-{tag}-{}-{nanos}.db",
        std::process::id()
    ))
}

/// Remove a temporary SQLite database and its journal files.
pub fn cleanup(path: &std::path::PathBuf) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

/// Return the task with all database fields populated.
pub fn get_task(db: &drtasks_server::db::Db, id: &str) -> drtasks_types::Task {
    db.get_task(id).unwrap().0
}

/// Read SQLite's user_version pragma.
pub fn user_version(path: &std::path::PathBuf) -> i64 {
    rusqlite::Connection::open(path)
        .unwrap()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap()
}

/// Remove the latest migration additions when a test starts from a current database and then
/// deliberately rewinds it to model an older schema version.
pub fn strip_identity_migration(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    conn.execute_batch("DROP TRIGGER IF EXISTS task_search_reopened; DROP TRIGGER IF EXISTS tasks_session_ids; DROP TRIGGER IF EXISTS tasks_session_ids_update; DROP TRIGGER IF EXISTS task_events_session_ids; DROP TRIGGER IF EXISTS work_segments_session_ids; DROP TRIGGER IF EXISTS task_notes_recipient_ids; DROP INDEX IF EXISTS tasks_holder_id; DROP INDEX IF EXISTS tasks_reviewer_id; DROP INDEX IF EXISTS tasks_agent_id; DROP INDEX IF EXISTS tasks_reviewer_agent_id; DROP INDEX IF EXISTS task_notes_recipient_id; DROP INDEX IF EXISTS task_events_session_id; DROP INDEX IF EXISTS work_segments_session_id; DROP INDEX IF EXISTS sessions_session_id; DROP INDEX IF EXISTS sessions_active; DROP TABLE IF EXISTS session_native_aliases; DROP TABLE IF EXISTS session_natives;")?;
    for (table, column) in [
        ("tasks", "holder_id"), ("tasks", "worker_id"), ("tasks", "reviewer_id"), ("tasks", "agent_id"),
        ("tasks", "reviewer_agent_id"), ("tasks", "return_to_id"), ("tasks", "created_by_id"),
        ("task_events", "session_id"), ("work_segments", "session_id"), ("task_notes", "recipient_id"),
        ("sessions", "retired_at"), ("sessions", "derived_from"), ("sessions", "session_id"),
        ("tasks", "received_at"), ("tasks", "rating_comment"), ("tasks", "rating"),
    ] {
        let exists: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)", [table], |r| r.get(0))?;
        if exists { conn.execute(&format!("ALTER TABLE {table} DROP COLUMN {column}"), [])?; }
    }
    Ok(())
}

/// `fut`, with the deadline: it panics, naming the deadline, when the request has not answered.
pub async fn within<F: Future>(fut: F) -> F::Output {
    match tokio::time::timeout(DEADLINE, fut).await {
        Ok(out) => out,
        Err(_) => panic!("a background request did not answer within {} s", DEADLINE.as_secs()),
    }
}

/// Send a JSON request with an optional bearer token and the standard test deadline.
pub async fn request_json_with_timeout(
    app: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        req = req.header("authorization", format!("Bearer {token}"));
    }
    let body = match body {
        Some(value) => {
            req = req.header("content-type", "application/json");
            Body::from(serde_json::to_vec(&value).unwrap())
        }
        None => Body::empty(),
    };
    let response = within(app.clone().oneshot(req.body(body).unwrap()))
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

pub async fn request_json_with_test_token(
    app: &Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    request_json_with_timeout(app, method, uri, Some("test-token"), body).await
}

pub async fn request_json_with_optional_test_token(
    app: &Router,
    method: Method,
    uri: &str,
    token: bool,
    body: Option<Value>,
) -> (StatusCode, Value) {
    request_json_with_timeout(app, method, uri, token.then_some("test-token"), body).await
}

pub async fn request_json_without_timeout(
    app: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        req = req.header("authorization", format!("Bearer {token}"));
    }
    let body = match body {
        Some(value) => {
            req = req.header("content-type", "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    let response = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

pub async fn request_json_without_timeout_with_test_token(
    app: &Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    request_json_without_timeout(app, method, uri, Some("test-token"), body).await
}

pub async fn request_json_without_timeout_with_optional_test_token(
    app: &Router,
    method: Method,
    uri: &str,
    token: bool,
    body: Option<Value>,
) -> (StatusCode, Value) {
    request_json_without_timeout(
        app,
        method,
        uri,
        token.then_some("test-token"),
        body,
    )
    .await
}

pub async fn get_json_with_test_token_timeout(
    app: &Router,
    uri: &str,
) -> (StatusCode, Value) {
    request_json_with_timeout(app, Method::GET, uri, Some("test-token"), None).await
}

pub async fn get_json_with_optional_test_token_timeout(
    app: &Router,
    uri: &str,
    token: bool,
) -> (StatusCode, Value) {
    request_json_with_timeout(
        app,
        Method::GET,
        uri,
        token.then_some("test-token"),
        None,
    )
    .await
}

pub async fn request_json_with_timeout_text_fallback(
    app: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        req = req.header("authorization", format!("Bearer {token}"));
    }
    let body = match body {
        Some(value) => {
            req = req.header("content-type", "application/json");
            Body::from(serde_json::to_vec(&value).unwrap())
        }
        None => Body::empty(),
    };
    let response = within(app.clone().oneshot(req.body(body).unwrap()))
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    (
        status,
        serde_json::from_str(&text).unwrap_or(Value::String(text)),
    )
}

pub async fn request_json_with_test_token_text_fallback(
    app: &Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    request_json_with_timeout_text_fallback(app, method, uri, Some("test-token"), body).await
}

pub async fn post_json_with_timeout(
    app: &Router,
    uri: &str,
    body: Value,
    token: &str,
) -> (StatusCode, Value) {
    request_json_with_timeout(app, Method::POST, uri, Some(token), Some(body)).await
}
