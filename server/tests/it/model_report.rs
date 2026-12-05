//! A session reports its model on `wait` and `hold` (T-75): the server stores it with its time. An
//! absent, empty or invalid model leaves the stored one alone, and never fails the request.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use drtasks_server::app::{router, AppState};
use drtasks_server::db::Db;
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

const TOKEN: &str = "test-token";

fn app() -> axum::Router {
    let mut db = Db::open(":memory:").unwrap();
    db.register(Some("dev-1"), "p1", "dev").unwrap();
    router(AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent"), Duration::from_millis(300)))
}

async fn get(app: &axum::Router, uri: &str) -> (StatusCode, Value) {
    let req = Request::builder().method(Method::GET).uri(uri).header("authorization", format!("Bearer {TOKEN}")).body(Body::empty()).unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// The model and its time as the sessions list shows them.
async fn model_of(app: &axum::Router, name: &str) -> (Value, Value) {
    let (_, list) = get(app, "/api/sessions").await;
    let s = list.as_array().unwrap().iter().find(|s| s["name"] == name).unwrap().clone();
    (s["model"].clone(), s["model_updated_at"].clone())
}

#[tokio::test]
async fn a_wait_with_the_model_stores_it_with_its_time() {
    let app = app();
    assert_eq!(model_of(&app, "dev-1").await.0, Value::Null, "nothing reported yet");
    let (status, _) = get(&app, "/api/wait?name=dev-1&model=claude-opus-test&secs=1").await;
    assert_eq!(status, StatusCode::OK);
    let (model, at) = model_of(&app, "dev-1").await;
    assert_eq!(model, "claude-opus-test");
    assert!(at.is_string(), "the time of the report is kept: {at}");
}

#[tokio::test]
async fn a_hold_with_the_model_stores_it_too_even_when_the_hold_ends_at_once() {
    let app = app();
    // T-1 does not exist: the hold ends at once, and the model is reported before that
    let (_, _) = get(&app, "/api/hold?name=dev-1&task=T-1&model=claude-hold-test").await;
    assert_eq!(model_of(&app, "dev-1").await.0, "claude-hold-test");
}

#[tokio::test]
async fn no_model_or_an_invalid_one_leaves_the_stored_model_alone() {
    let app = app();
    get(&app, "/api/wait?name=dev-1&model=claude-keep&secs=1").await;
    let (_, before) = model_of(&app, "dev-1").await;

    get(&app, "/api/wait?name=dev-1&secs=1").await; // no model
    get(&app, "/api/wait?name=dev-1&model=&secs=1").await; // empty
    let too_long = "m".repeat(41);
    let (status, _) = get(&app, &format!("/api/wait?name=dev-1&model={too_long}&secs=1")).await;
    assert_eq!(status, StatusCode::OK, "an invalid model never fails the wait");

    let (model, after) = model_of(&app, "dev-1").await;
    assert_eq!(model, "claude-keep");
    assert_eq!(after, before, "and its time is not moved either");
}

