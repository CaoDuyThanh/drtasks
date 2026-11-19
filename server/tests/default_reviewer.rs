//! T-54: a new task or bug always has a reviewer role. Without `--reviewer-role` it is the owner
//! role the item has (its own, or the one it inherits from its ancestors), and its review goes to
//! a session of that role through `wait`. A row from before this rule has no reviewer role and keeps
//! the manual review; only such a row may clear its reviewer role.

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use drtasks_server::app::{router, AppState};
use drtasks_server::db::{AssignChange, Db, DbError};
use drtasks_types::NewTask;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

const TOKEN: &str = "test-token";

fn item(owner: Option<&str>, reviewer: Option<&str>) -> NewTask {
    NewTask { ready: true,
        owner_role: owner.map(Into::into),
        project: "p1".into(),
        title: "A".into(),
        description: "d".into(),
        acceptance: "a".into(),
        assignee_role: "dev".into(),
        points: Some(1.0),
        reviewer_role: reviewer.map(Into::into),
        ..Default::default()
    }
}

/// dev-1 (dev), lead-1 (lead) and qa-1 (qa) in project p1.
fn register_all(db: &mut Db) {
    for (name, role) in [("dev-1", "dev"), ("lead-1", "lead"), ("qa-1", "qa")] {
        db.register(Some(name), "p1", role).unwrap();
    }
}

fn setup() -> Db {
    let mut db = Db::open(":memory:").unwrap();
    register_all(&mut db);
    db
}

fn tmp_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("drtasks-default-reviewer-{tag}-{}-{nanos}.db", std::process::id()))
}

fn cleanup(path: &PathBuf) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

/// Clears the reviewer role of an item the way a row from before this rule has it.
fn make_legacy(path: &PathBuf, id: &str) {
    let num: i64 = id.trim_start_matches("T-").parse().unwrap();
    rusqlite::Connection::open(path)
        .unwrap()
        .execute(
            "UPDATE tasks SET reviewer_role = NULL, reviewer_agent = NULL, reviewer_required = 0, reviewer_defaulted = 0 WHERE num = ?1",
            [num],
        )
        .unwrap();
}

/// The implementer takes the oldest item of its queue and completes it: the item is in review.
fn complete_by_dev1(db: &mut Db, id: &str) {
    let claimed = db.claim_for("dev-1").unwrap().unwrap();
    assert_eq!(claimed.id, id);
    db.start(id, "dev-1", "master", "/w").unwrap();
    db.complete(id, "dev-1", "done").unwrap();
}

fn get(db: &Db, id: &str) -> drtasks_types::Task {
    db.get_task(id).unwrap().0
}

#[test]
fn a_new_item_without_a_reviewer_role_takes_its_owner_role_and_a_given_role_is_kept() {
    let mut db = setup();
    let defaulted = db.create_task(item(Some("lead"), None)).unwrap();
    assert_eq!(defaulted.reviewer_role.as_deref(), Some("lead"));
    assert!(defaulted.reviewer_defaulted, "the role came from the owner");
    let given = db.create_task(item(Some("lead"), Some("qa"))).unwrap();
    assert_eq!(given.reviewer_role.as_deref(), Some("qa"));
    assert!(!given.reviewer_defaulted, "a role given by the person is not a default");
}

#[tokio::test]
async fn a_new_review_goes_to_an_idle_session_of_the_reviewer_role_through_wait() {
    let mut db = setup();
    let t = db.create_task(item(Some("lead"), None)).unwrap();
    complete_by_dev1(&mut db, &t.id);
    let state = AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent"), Duration::from_millis(200));
    let app = router(state);

    // a session of another role gets nothing
    let (s, v) = call(&app, "/api/wait?name=qa-1").await;
    assert_eq!(s, StatusCode::OK);
    assert!(v["task"].is_null(), "{v}");

    // the session of the reviewer role gets the review, reserved for it
    let (s, v) = call(&app, "/api/wait?name=lead-1").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["task"]["id"], t.id.as_str(), "{v}");
    assert_eq!((v["task"]["status"].clone(), v["task"]["reviewer"].clone()), (json!("reviewing"), json!("lead-1")));
}

#[test]
fn a_legacy_item_keeps_no_reviewer_role_and_may_clear_its_reviewer_role() {
    let path = tmp_path("legacy");
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    register_all(&mut db);
    let t = db.create_task(item(Some("lead"), None)).unwrap();
    make_legacy(&path, &t.id);
    let legacy = get(&db, &t.id);
    assert_eq!((legacy.reviewer_role.clone(), legacy.reviewer_defaulted), (None, false));
    complete_by_dev1(&mut db, &t.id);
    assert_eq!(get(&db, &t.id).status, "in_review");
    // no reviewer role: a session of the owner role does not get it, the person decides by approve
    assert!(db.claim_for("lead-1").unwrap().is_none(), "a legacy review without a role is not routed");
    db.approve(&t.id, Some("ok")).unwrap();
    assert_eq!(get(&db, &t.id).status, "done");

    // another legacy item: it has a role set, then clears it (allowed for a legacy item)
    let u = db.create_task(item(Some("lead"), None)).unwrap();
    make_legacy(&path, &u.id);
    db.assign_with(&u.id, &AssignChange { reviewer_role: Some(Some("qa".into())), ..Default::default() }).unwrap();
    let cleared = db.assign_with(&u.id, &AssignChange { reviewer_role: Some(None), ..Default::default() }).unwrap();
    assert_eq!(cleared.reviewer_role, None, "a legacy item may clear its reviewer role");
    cleanup(&path);
}

#[test]
fn clearing_the_reviewer_role_of_a_new_item_is_refused_with_a_message_and_leaves_it_unchanged() {
    let mut db = setup();
    let t = db.create_task(item(Some("lead"), None)).unwrap();
    let err = db.assign_with(&t.id, &AssignChange { reviewer_role: Some(None), ..Default::default() }).unwrap_err();
    let DbError::Invalid(message) = err else { panic!("expected a refusal, got {err:?}") };
    assert!(message.contains("needs a reviewer role"), "{message}");
    assert!(message.contains("--reviewer-role <role>"), "the message names the option: {message}");
    assert_eq!(get(&db, &t.id).reviewer_role.as_deref(), Some("lead"), "nothing changed");
    // a role can still be changed to another role
    let changed = db.assign_with(&t.id, &AssignChange { reviewer_role: Some(Some("qa".into())), ..Default::default() }).unwrap();
    assert_eq!(changed.reviewer_role.as_deref(), Some("qa"));
}

#[tokio::test]
async fn the_api_refuses_clearing_a_new_items_reviewer_role_with_400() {
    let mut db = setup();
    let id = db.create_task(item(Some("lead"), None)).unwrap().id;
    let state = AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent"), Duration::from_millis(50));
    let app = router(state);
    let (s, v) = call_post(&app, &format!("/api/tasks/{id}/assign"), json!({"reviewer_role": null})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"].as_str().unwrap().contains("needs a reviewer role"), "{v}");
    let (_, v) = call(&app, &format!("/api/tasks/{id}")).await;
    assert_eq!(v["task"]["reviewer_role"], "lead", "{v}");
}

// ---------- HTTP helpers ----------

async fn call(app: &axum::Router, uri: &str) -> (StatusCode, Value) {
    let req = Request::builder().method(Method::GET).uri(uri).header("authorization", format!("Bearer {TOKEN}")).body(Body::empty()).unwrap();
    let resp = common::within(app.clone().oneshot(req)).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn call_post(app: &axum::Router, uri: &str, body: Value) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap();
    let resp = common::within(app.clone().oneshot(req)).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}
