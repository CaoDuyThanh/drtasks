//! `GET /api/wait?secs=N`: a client may ask for a window shorter than the server's (never longer), so
//! the CLI can end an idle wait at a moment of its choosing without abandoning a connection that
//! the server may already be handing a task or a note to.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use drtasks_server::app::{router, AppState};
use drtasks_server::db::Db;
use serde_json::Value;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tower::ServiceExt;

const TOKEN: &str = "test-token";

fn app(window: Duration) -> axum::Router {
    let mut db = Db::open(":memory:").unwrap();
    db.register(Some("dev-1"), "p1", "dev").unwrap();
    router(AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent"), window))
}

async fn wait(app: &axum::Router, query: &str) -> (StatusCode, Value, Duration) {
    let started = Instant::now();
    let req = Request::builder().uri(format!("/api/wait?name=dev-1{query}")).header("authorization", format!("Bearer {TOKEN}")).body(Body::empty()).unwrap();
    let resp = common::within(app.clone().oneshot(req)).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null), started.elapsed())
}

#[tokio::test]
async fn a_shorter_window_than_the_servers_ends_the_wait_early_with_no_task() {
    let app = app(Duration::from_secs(30));
    let (s, v, took) = wait(&app, "&secs=1").await;
    assert_eq!(s, StatusCode::OK);
    assert!(v["task"].is_null(), "{v}");
    assert!(took < Duration::from_secs(10), "it did not wait for the 30 s window: {took:?}");
}

#[tokio::test]
async fn a_longer_window_than_the_servers_never_extends_it() {
    let app = app(Duration::from_millis(600));
    let (_, v, took) = wait(&app, "&secs=3600").await;
    assert!(v["task"].is_null());
    assert!(took < Duration::from_secs(10), "the server's own window is the limit: {took:?}");
}

#[tokio::test]
async fn a_missing_zero_or_garbage_secs_is_the_servers_window() {
    let app = app(Duration::from_millis(500));
    for q in ["", "&secs=0", "&secs=abc"] {
        let (s, v, took) = wait(&app, q).await;
        // `secs=abc` is a bad query (400); the others use the server's window
        if q == "&secs=abc" {
            assert_eq!(s, StatusCode::BAD_REQUEST, "{q}");
        } else {
            assert_eq!(s, StatusCode::OK, "{q}");
            assert!(v["task"].is_null(), "{q}: {v}");
            assert!(took >= Duration::from_millis(400), "{q}: the server's window applies: {took:?}");
        }
    }
}
