//! `POST /api/tasks/:id/owner-note` (T-67): the bridge tells the owner role of an item, once per
//! sessions of that role in the item's project. Nobody else gets it, and an item without an owner or
//! a role with no session is answered plainly.

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use drtasks_server::app::{router, AppState};
use drtasks_server::db::Db;
use drtasks_types::NewTask;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

const TOKEN: &str = "test-token";

fn state() -> AppState {
    let mut db = Db::open(":memory:").unwrap();
    db.register(Some("arch-1"), "p1", "architect").unwrap();
    db.register(Some("arch-2"), "p1", "architect").unwrap();
    db.register(Some("arch-9"), "p2", "architect").unwrap(); // another project
    db.register(Some("dev-1"), "p1", "dev").unwrap();
    db.create_task(NewTask {
        ready: true,
        owner_role: Some("architect".into()),
        project: "p1".into(),
        title: "Owned".into(),
        assignee_role: "dev".into(),
        ..Default::default()
    })
    .unwrap();
    AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent"), Duration::from_millis(100))
}

async fn post(app: &Router, uri: &str, body: Value) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn the_owner_role_of_the_item_in_its_project_gets_the_note_and_nobody_else() {
    let state = state();
    let app = router(state.clone());
    let (status, v) = post(&app, "/api/tasks/T-1/owner-note", json!({"text": "dev-1 never started T-1"})).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["to"], json!(["arch-1", "arch-2"]), "both architects of p1, not the one of p2 nor the dev");
}

#[tokio::test]
async fn a_role_with_no_session_in_the_project_gets_an_empty_answer_not_an_error() {
    // a note nobody could take is an empty answer, not an error
    let mut db = Db::open(":memory:").unwrap();
    db.create_task(NewTask { ready: true, owner_role: Some("qa".into()), project: "p1".into(), title: "Q".into(), assignee_role: "dev".into(), ..Default::default() }).unwrap();
    let app = router(AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent"), Duration::from_millis(100)));
    let (status, v) = post(&app, "/api/tasks/T-1/owner-note", json!({"text": "x"})).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["to"], json!([]));
}

#[tokio::test]
async fn an_empty_note_is_refused() {
    let app = router(state());
    let (status, _) = post(&app, "/api/tasks/T-1/owner-note", json!({"text": "   "})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}
