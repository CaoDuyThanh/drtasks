//! T-66: a Codex session is reachable while the host bridge heartbeats for it. A stored thread id is
//! not reachability; a heartbeat that stops makes the session unreachable after the timeout; a new
//! heartbeat restores it without registering again. A reachable Codex session counts as a connected
//! reviewer for the review reasons, an unreachable one does not.

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use drtasks_server::app::{router, AppState};
use drtasks_server::db::{Db, DbError, RegisterOptions};
use drtasks_types::NewTask;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

const TOKEN: &str = "test-token";
const THREAD: &str = "01a1f450-17d9-72d0-9a32-ceb4fb9804a7";

/// dev-1 (dev) and codex-1 (reviewer, a Codex session in thread THREAD) in project p1.
fn setup() -> Db {
    let mut db = Db::open(":memory:").unwrap();
    db.clock().freeze();
    db.register_with(Some("dev-1"), "p1", "dev", &RegisterOptions { session_key: Some("key-dev-1".into()), ..Default::default() }).unwrap();
    db.register_with(
        Some("codex-1"),
        "p1",
        "reviewer",
        &RegisterOptions { codex_thread: Some(THREAD.into()), ..Default::default() },
    )
    .unwrap();
    db
}

fn session(db: &Db, name: &str) -> drtasks_types::Session {
    db.list_sessions().unwrap().into_iter().find(|s| s.name == name).unwrap()
}

fn review_item(db: &mut Db) -> String {
    let t = db
        .create_task(NewTask { ready: true,
            owner_role: Some("architect".into()),
            project: "p1".into(),
            title: "A".into(),
            assignee_role: "dev".into(),
            points: Some(1.0),
            reviewer_role: Some("reviewer".into()),
            ..Default::default()
        })
        .unwrap();
    let claimed = db.claim_for("dev-1").unwrap().unwrap();
    assert_eq!(claimed.id, t.id);
    db.start(&t.id, "dev-1", "master", "/w").unwrap();
    db.complete(&t.id, "dev-1", "done").unwrap();
    t.id
}

fn review_reason(db: &Db, id: &str) -> Option<String> {
    db.get_task(id).unwrap().0.waiting.map(|w| w.reason)
}

#[test]
fn a_stored_thread_is_not_reachability_until_a_heartbeat_arrives() {
    let mut db = setup();
    let s = session(&db, "codex-1");
    assert_eq!(s.codex_thread.as_deref(), Some(THREAD), "the thread is stored and shown");
    assert!(!s.codex_reachable, "a saved thread id alone is never reachability");
    assert!(session(&db, "dev-1").codex_thread.is_none(), "a Claude session has no Codex thread");

    let beat = db.codex_heartbeat("codex-1", None).unwrap();
    assert!(beat.codex_reachable);
    assert!(session(&db, "codex-1").codex_reachable, "reachable while the heartbeat is recent");
}

#[test]
fn a_reachable_codex_session_cannot_be_replaced_by_a_different_thread() {
    let mut db = setup();
    let original = session(&db, "codex-1");
    db.codex_heartbeat("codex-1", None).unwrap();

    let replacement = RegisterOptions { codex_thread: Some("different-thread".into()), ..Default::default() };
    let error = db.register_with(Some("codex-1"), "p1", "reviewer", &replacement).unwrap_err();

    assert!(matches!(error, DbError::Conflict(ref message) if message.contains("in use") && message.contains("--takeover")), "{error}");
    let sessions = db.list_sessions().unwrap();
    let current = sessions.iter().find(|s| s.id == original.id).unwrap();
    assert!(!current.retired, "a reachable session must stay active");
    assert_eq!(current.codex_thread.as_deref(), Some(THREAD));
    assert_eq!(sessions.iter().filter(|s| !s.retired).count(), 2);
}

#[test]
fn the_reachability_ends_when_the_heartbeat_stops_and_a_new_one_restores_it_without_registering() {
    let mut db = setup();
    let timeout = db.codex_settings().heartbeat_timeout_secs;
    db.codex_heartbeat("codex-1", None).unwrap();
    db.clock().advance(timeout - 1.0);
    assert!(session(&db, "codex-1").codex_reachable, "still inside the timeout");
    db.clock().advance(2.0);
    assert!(!session(&db, "codex-1").codex_reachable, "unreachable once the timeout has passed");

    // the bridge runs again: a heartbeat restores it; the session was never registered again
    db.codex_heartbeat("codex-1", None).unwrap();
    let s = session(&db, "codex-1");
    assert!(s.codex_reachable);
    assert_eq!(s.codex_thread.as_deref(), Some(THREAD));
}

#[test]
fn a_heartbeat_needs_a_session_with_a_codex_thread_and_a_valid_name() {
    let mut db = setup();
    let DbError::Invalid(m) = db.codex_heartbeat("dev-1", None).unwrap_err() else { panic!("a session without a thread is refused") };
    assert!(m.contains("--codex-thread"), "{m}");
    assert!(matches!(db.codex_heartbeat("nobody", None), Err(DbError::NotFound(_))));
    // a session registered with a key refuses a heartbeat with another one, like wait and hold do
    db.register_with(
        Some("codex-3"),
        "p1",
        "reviewer",
        &RegisterOptions { codex_thread: Some("thread-3".into()), session_key: Some("key-3".into()), ..Default::default() },
    )
    .unwrap();
    assert!(matches!(db.codex_heartbeat("codex-3", Some("other-key")), Err(DbError::Conflict(_))));
    assert!(db.codex_heartbeat("codex-3", Some("key-3")).unwrap().codex_reachable);
}

#[test]
fn a_bad_thread_id_is_refused_and_a_register_without_one_keeps_the_stored_thread() {
    let mut db = setup();
    let err = db
        .register_with(Some("codex-2"), "p1", "reviewer", &RegisterOptions { codex_thread: Some("bad id; rm".into()), ..Default::default() })
        .unwrap_err();
    assert!(matches!(err, DbError::Invalid(_)), "{err:?}");
    assert!(db.list_sessions().unwrap().iter().all(|s| s.name != "codex-2"), "a refused register leaves nothing behind");

    // registering again without a thread keeps the one stored
    db.register_with(Some("codex-1"), "p1", "reviewer", &RegisterOptions::default()).unwrap();
    assert_eq!(session(&db, "codex-1").codex_thread.as_deref(), Some(THREAD));
}

#[test]
fn a_reachable_codex_reviewer_is_connected_and_an_unreachable_one_is_not() {
    let mut db = setup();
    let t = review_item(&mut db);
    // the codex session is registered but not reachable: no reviewer is connected
    assert_eq!(review_reason(&db, &t).as_deref(), Some("no_reviewer_connected"));
    // its bridge reaches it: connected (busy until delivery exists), so not "not connected"
    db.codex_heartbeat("codex-1", None).unwrap();
    assert_eq!(review_reason(&db, &t).as_deref(), Some("all_reviewers_busy"));
    // the heartbeat stops: not connected again
    let timeout = db.codex_settings().heartbeat_timeout_secs;
    db.clock().advance(timeout + 1.0);
    assert_eq!(review_reason(&db, &t).as_deref(), Some("no_reviewer_connected"));
}

// ---------- the HTTP route and the sessions payload ----------

fn app(db: Db) -> axum::Router {
    router(AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent"), Duration::from_millis(50)))
}

async fn call(app: &axum::Router, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(uri).header("authorization", format!("Bearer {TOKEN}"));
    let body = match body {
        Some(v) => {
            req = req.header("content-type", "application/json");
            Body::from(serde_json::to_vec(&v).unwrap())
        }
        None => Body::empty(),
    };
    let resp = common::within(app.clone().oneshot(req.body(body).unwrap())).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn the_heartbeat_route_makes_the_session_reachable_in_the_sessions_payload() {
    let app = app(setup());
    let (s, v) = call(&app, Method::GET, "/api/sessions", None).await;
    assert_eq!(s, StatusCode::OK);
    let codex = v.as_array().unwrap().iter().find(|x| x["name"] == "codex-1").unwrap();
    let codex_id = codex["id"].as_str().expect("session API includes its stable id").to_string();
    assert_eq!(codex["name"], "codex-1");
    assert_eq!((codex["codex_thread"].clone(), codex["codex_reachable"].clone()), (json!(THREAD), json!(false)));

    let (s, v) = call(&app, Method::POST, "/api/codex/heartbeat", Some(json!({"name": "codex-1"}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["name"].clone(), v["reachable"].clone()), (json!("codex-1"), json!(true)));
    assert_eq!(v["id"], codex_id);
    assert_eq!(v["id"], codex["id"]);
    assert_eq!(v["heartbeat_timeout_secs"], 30.0);

    let (_, v) = call(&app, Method::GET, "/api/sessions", None).await;
    let codex = v.as_array().unwrap().iter().find(|x| x["name"] == "codex-1").unwrap();
    assert_eq!(codex["codex_reachable"], true);

    // an unknown name is 404; a Claude session has no Codex thread: 400 with the next step in the message
    let (s, _) = call(&app, Method::POST, "/api/codex/heartbeat", Some(json!({"name": "nobody"}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, v) = call(&app, Method::POST, "/api/codex/heartbeat", Some(json!({"name": "dev-1"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"].as_str().unwrap().contains("--codex-thread"), "{v}");
    // no token: refused
    let req = Request::builder().method(Method::POST).uri("/api/codex/heartbeat").header("content-type", "application/json").body(Body::from(r#"{"name":"codex-1"}"#)).unwrap();
    let resp = common::within(app.clone().oneshot(req)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}
