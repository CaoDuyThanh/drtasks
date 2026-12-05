//! The `backlog` status (T-56): a new task or bug waits in backlog and is not handed out until it is
//! released with `ready` (by its owner role, or the person). A container is in backlog while all its
//! work items are. Existing items keep their status.

mod common;

use axum::{body::Body, http::{Method, Request, StatusCode}};
use drtasks_server::app::{router, AppState};
use drtasks_server::db::{Db, DbError, SearchFilters};
use drtasks_types::NewTask;
use rusqlite::Connection;
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

fn setup() -> Db {
    let mut db = Db::open(":memory:").unwrap();
    for (name, project, role) in [
        ("dev-1", "p1", "dev"),
        ("dev-2", "p1", "dev"),
        ("arch-1", "p1", "architect"),
        ("arch-p2", "p2", "architect"),
    ] {
        db.register(Some(name), project, role).unwrap();
    }
    db
}

/// A task of project p1 owned by the architect role; `ready` releases it straight to todo.
fn task(title: &str, ready: bool) -> NewTask {
    NewTask {
        project: "p1".into(),
        title: title.into(),
        assignee_role: "dev".into(),
        points: Some(1.0),
        owner_role: Some("architect".into()),
        ready,
        ..Default::default()
    }
}

fn container(kind: &str, title: &str, parent: Option<&str>) -> NewTask {
    NewTask {
        project: "p1".into(),
        title: title.into(),
        kind: Some(kind.into()),
        parent: parent.map(Into::into),
        owner_role: Some("architect".into()),
        ..Default::default()
    }
}

fn status(db: &Db, id: &str) -> String {
    db.get_task(id).unwrap().0.status
}

fn refusal(e: DbError) -> String {
    match e {
        DbError::Conflict(m) | DbError::Invalid(m) => m,
        other => panic!("expected a refusal with a message, got {other}"),
    }
}

// ---------- criterion 1: the default is backlog; --ready (ready: true) is todo ----------

#[test]
fn a_new_task_starts_in_backlog_and_a_ready_one_starts_in_todo() {
    let mut db = setup();
    assert_eq!(db.create_task(task("A", false)).unwrap().status, "backlog");
    assert_eq!(db.create_task(task("B", true)).unwrap().status, "todo");
}

// ---------- criterion 2: a listening dev is never handed a backlog item ----------

#[test]
fn a_backlog_item_is_never_handed_out_until_it_is_readied() {
    let mut db = setup();
    let live = db.live();
    let guard = live.wait_guard(&db.session_by_name("dev-1").unwrap().id);
    let t = db.create_task(task("A", false)).unwrap();
    assert!(db.claim_for("dev-1").unwrap().is_none(), "backlog is never handed out");
    db.ready(&t.id, None).unwrap();
    assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, t.id, "after ready it is handed out");
    drop(guard);
}

// ---------- criterion 3: ready by the owner role works; other roles and other statuses are refused ----------

#[test]
fn the_owner_role_readies_its_backlog_and_the_event_records_who() {
    let mut db = setup();
    let t = db.create_task(task("A", false)).unwrap();
    let released = db.ready(&t.id, Some("arch-1")).unwrap();
    assert_eq!(released.status, "todo");
    let (_, events) = db.get_task(&t.id).unwrap();
    let ev = events.iter().rev().find(|e| e.kind == "ready").unwrap();
    assert_eq!(ev.session.as_deref(), Some("arch-1"));
}

#[test]
fn the_person_readies_without_a_name() {
    let mut db = setup();
    let t = db.create_task(task("A", false)).unwrap();
    assert_eq!(db.ready(&t.id, None).unwrap().status, "todo");
}

#[test]
fn another_role_or_another_project_cannot_ready_and_says_so() {
    let mut db = setup();
    let t = db.create_task(task("A", false)).unwrap();
    let m = refusal(db.ready(&t.id, Some("dev-2")).unwrap_err());
    assert!(m.contains("not the owner role (architect)"), "{m}");
    let m = refusal(db.ready(&t.id, Some("arch-p2")).unwrap_err());
    assert!(m.contains("not the owner role"), "{m}");
    assert_eq!(status(&db, &t.id), "backlog", "a refusal changes nothing");
}

#[test]
fn ready_is_refused_on_any_status_other_than_backlog() {
    let mut db = setup();
    let t = db.create_task(task("A", true)).unwrap();
    let m = refusal(db.ready(&t.id, None).unwrap_err());
    assert!(m.contains("only an item in backlog"), "{m}");
    db.cancel(&t.id, None, "dropped").unwrap();
    let m = refusal(db.ready(&t.id, None).unwrap_err());
    assert!(m.contains("cancelled"), "{m}");
}

#[test]
fn a_container_is_not_released_it_is_in_backlog_while_its_work_is() {
    let mut db = setup();
    let epic = db.create_task(container("epic", "E", None)).unwrap();
    let m = refusal(db.ready(&epic.id, None).unwrap_err());
    assert!(m.contains("ready the tasks and bugs below it"), "{m}");
}

// ---------- criterion 4: a container shows backlog while all its children are backlog ----------

#[test]
fn a_container_is_backlog_while_all_its_work_is_and_todo_once_one_child_is_released() {
    let mut db = setup();
    let epic = db.create_task(container("epic", "E", None)).unwrap();
    let feature = db.create_task(container("feature", "F", Some(&epic.id))).unwrap();
    let story = db.create_task(container("story", "S", Some(&feature.id))).unwrap();
    let t1 = db.create_task(NewTask { parent: Some(story.id.clone()), ..task("T1", false) }).unwrap();
    let t2 = db.create_task(NewTask { parent: Some(story.id.clone()), ..task("T2", false) }).unwrap();

    assert_eq!(status(&db, &story.id), "backlog");
    assert_eq!(status(&db, &feature.id), "backlog");
    assert_eq!(status(&db, &epic.id), "backlog");

    db.ready(&t1.id, None).unwrap();
    assert_eq!(status(&db, &story.id), "todo", "one child is todo now");
    assert_eq!(status(&db, &feature.id), "todo");
    assert_eq!(status(&db, &epic.id), "todo");
    assert_eq!(status(&db, &t2.id), "backlog", "the other child is still backlog");
}

// ---------- dependencies keep working: a released item with an open dependency is blocked ----------

#[test]
fn a_released_item_with_an_open_dependency_is_blocked_not_handed_out() {
    let mut db = setup();
    let first = db.create_task(task("first", true)).unwrap();
    let second = db
        .create_task(NewTask { depends_on: Some(vec![first.id.clone()]), ..task("second", false) })
        .unwrap();
    assert_eq!(status(&db, &second.id), "backlog");
    let released = db.ready(&second.id, None).unwrap();
    assert_eq!(released.status, "blocked", "todo with an open dependency is blocked");
    assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, first.id, "the blocked one is not handed out");
}

// ---------- the list, the search and cancel know the status ----------

#[test]
fn list_and_search_find_backlog_items_and_cancel_works_on_them() {
    let mut db = setup();
    let back = db.create_task(task("A", false)).unwrap();
    let ready = db.create_task(task("B", true)).unwrap();
    let listed = db.list_tasks(None, Some("backlog")).unwrap();
    assert_eq!(listed.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), [back.id.as_str()]);
    let found = db.filter_tasks(&SearchFilters { status: Some("backlog".into()), ..Default::default() }).unwrap();
    assert_eq!(found.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), [back.id.as_str()]);
    assert!(found.iter().all(|t| t.id != ready.id));
    db.cancel(&back.id, None, "not wanted").unwrap();
    assert_eq!(status(&db, &back.id), "cancelled");
}

// ---------- criterion 5: a database from the previous schema version keeps its statuses ----------

fn tmp_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("drtasks-backlog-{tag}-{}-{nanos}.db", std::process::id()))
}

#[test]
fn a_database_from_schema_version_17_keeps_its_items_and_their_statuses() {
    let path = tmp_path("v17");
    {
        let mut db = Db::open(&path.to_string_lossy()).unwrap();
        db.register(Some("arch-1"), "p1", "architect").unwrap();
        db.create_task(task("released", true)).unwrap(); // todo
        db.create_task(task("waiting", true)).unwrap();
        db.create_task(task("parked", true)).unwrap();
        db.cancel("T-3", None, "old").unwrap();
    }
    {
        let conn = Connection::open(&path).unwrap();
        common::strip_identity_migration(&conn).unwrap();
        // the release before backlog: the session value columns of migration 19 do not exist yet
        conn.execute_batch("ALTER TABLE tasks DROP COLUMN blocked; ALTER TABLE sessions DROP COLUMN model; ALTER TABLE sessions DROP COLUMN model_updated_at; ALTER TABLE sessions DROP COLUMN effort; ALTER TABLE sessions DROP COLUMN effort_updated_at; ALTER TABLE sessions DROP COLUMN account_id;").unwrap();
        conn.pragma_update(None, "user_version", 17).unwrap(); // the release before backlog
    }
    let db = Db::open(&path.to_string_lossy()).unwrap();
    let version: i64 = Connection::open(&path).unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    assert_eq!(version, 24, "migration 18 onward ran");
    assert_eq!(status(&db, "T-1"), "todo", "existing rows keep their status");
    assert_eq!(status(&db, "T-2"), "todo");
    assert_eq!(status(&db, "T-3"), "cancelled");
    // and new items start in backlog on the migrated database
    let mut db = db;
    assert_eq!(db.create_task(task("new", false)).unwrap().status, "backlog");
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn post_unready_returns_the_item_to_backlog_and_records_the_event() {
    let mut db = setup();
    let item = db.create_task(task("A", true)).unwrap();
    let app = router(AppState::new(db, "test-token".into(), PathBuf::from("/nonexistent"), Duration::from_secs(1)));
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/tasks/{}/unready", item.id))
        .header("authorization", "Bearer test-token")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"name":"arch-1"}"#))
        .unwrap();
    let response = common::within(app.clone().oneshot(request)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let item: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(item["status"], "backlog");
    let request = Request::builder()
        .uri(format!("/api/tasks/{}", item["id"].as_str().unwrap()))
        .header("authorization", "Bearer test-token")
        .body(Body::empty())
        .unwrap();
    let response = common::within(app.oneshot(request)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let detail: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let event = detail["events"].as_array().unwrap().iter().find(|event| event["kind"] == "unready").unwrap();
    assert_eq!(event["session"], "arch-1");
}
