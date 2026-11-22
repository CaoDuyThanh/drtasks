//! The owner role of an item (T-53): every item has an owner role, given on create or inherited from
//! its parent (evaluated at read time), else the role of the creating session. Existing items have
//! none and keep working.

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use drtasks_server::app::{router, AppState};
use drtasks_server::db::{Db, DbError, SearchFilters};
use drtasks_types::{EditTask, NewTask, Task};
use rusqlite::Connection;
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

/// A new item of project p1 with a title; the caller sets the kind, parent or owner.
fn item(title: &str) -> NewTask {
    NewTask { ready: true, project: "p1".into(), title: title.into(), assignee_role: "dev".into(), points: Some(1.0), ..Default::default() }
}

fn epic(title: &str, owner: Option<&str>) -> NewTask {
    NewTask { ready: true, kind: Some("epic".into()), owner_role: owner.map(Into::into), ..NewTask { ready: true, project: "p1".into(), title: title.into(), ..Default::default() } }
}

/// An item of any kind under `parent`; containers take no points.
fn under(title: &str, kind: &str, parent: &str) -> NewTask {
    let points = if matches!(kind, "task" | "bug") { Some(1.0) } else { None };
    NewTask { ready: true, kind: Some(kind.into()), parent: Some(parent.into()), points, ..item(title) }
}

/// dev-1 (dev), arch-1 (architect) and architect-2 (architect) in project p1.
fn setup() -> Db {
    let mut db = Db::open(":memory:").unwrap();
    for (name, role) in [("dev-1", "dev"), ("arch-1", "architect"), ("architect-2", "architect")] {
        db.register(Some(name), "p1", role).unwrap();
    }
    db
}

fn edited_events(db: &Db, id: &str) -> usize {
    db.get_task(id).unwrap().1.iter().filter(|e| e.kind == "edited").count()
}

fn ids(tasks: &[Task]) -> Vec<String> {
    tasks.iter().map(|t| t.id.clone()).collect()
}

// ---------- criterion 1: stored on create, inherited by the children ----------

#[test]
fn an_owner_given_on_an_epic_is_stored_and_a_child_without_one_inherits_it_from_the_epic() {
    let mut db = setup();
    let e = db.create_task(epic("x", Some("lead"))).unwrap();
    assert_eq!(e.id, "T-1");
    assert_eq!(e.owner_role.as_deref(), Some("lead"));
    assert_eq!(e.owner_from, None, "its own owner");

    let feature = db.create_task(under("F", "feature", "T-1")).unwrap();
    assert_eq!(feature.owner_role.as_deref(), Some("lead"));
    assert_eq!(feature.owner_from.as_deref(), Some("T-1"), "shown as inherited from the epic");

    // a story under the feature inherits from the nearest ancestor that has one
    let story = db.create_task(under("S", "story", &feature.id)).unwrap();
    let (shown, _) = db.get_task(&story.id).unwrap();
    assert_eq!(shown.owner_role.as_deref(), Some("lead"));
    assert_eq!(shown.owner_from.as_deref(), Some("T-1"));
}

// ---------- criterion 2: the creating session's role, else refused ----------

#[test]
fn an_item_created_by_a_session_without_any_owner_takes_the_role_of_the_session() {
    let mut db = setup();
    let t = db.create_task(NewTask { ready: true, name: Some("architect-2".into()), ..item("A") }).unwrap();
    assert_eq!(t.owner_role.as_deref(), Some("architect"));
    assert_eq!(t.owner_from, None);
    assert_eq!(t.created_by.as_deref(), Some("architect-2"));
}

#[test]
fn an_explicit_owner_wins_over_the_session_and_the_session_is_still_recorded() {
    let mut db = setup();
    let t = db.create_task(NewTask { ready: true, name: Some("architect-2".into()), owner_role: Some("qa".into()), ..item("A") }).unwrap();
    assert_eq!(t.owner_role.as_deref(), Some("qa"));
    assert_eq!(t.created_by.as_deref(), Some("architect-2"));
}

#[test]
fn an_item_with_no_owner_anywhere_and_no_session_is_refused_with_a_message() {
    let mut db = setup();
    let err = db.create_task(item("A")).unwrap_err();
    assert!(matches!(&err, DbError::Invalid(m) if m.contains("no owner role") && m.contains("--name")), "{err}");
    assert!(db.list_tasks(None, None).unwrap().is_empty(), "a refused create leaves nothing behind");
}

#[test]
fn a_child_without_an_owner_and_without_a_session_is_fine_when_its_parent_has_one() {
    let mut db = setup();
    db.create_task(epic("x", Some("lead"))).unwrap();
    assert!(db.create_task(under("F", "feature", "T-1")).is_ok());
}

#[test]
fn an_unknown_creating_session_is_not_found() {
    let mut db = setup();
    let err = db.create_task(NewTask { ready: true, name: Some("ghost".into()), ..item("A") }).unwrap_err();
    assert!(matches!(err, DbError::NotFound(_)), "{err}");
}

// ---------- criterion 3: edit writes one `edited` event; the list filters on the owner ----------

#[test]
fn an_edit_changes_the_owner_writes_one_edited_event_and_the_list_filters_on_it() {
    let mut db = setup();
    let e = db.create_task(epic("x", Some("architect"))).unwrap();
    let feature = db.create_task(under("F", "feature", &e.id)).unwrap();
    assert_eq!(edited_events(&db, &e.id), 0);

    let edit = |owner: &str| EditTask { owner_role: Some(owner.into()), ..Default::default() };
    db.edit_task(&e.id, &edit("qa")).unwrap();
    assert_eq!(edited_events(&db, &e.id), 1, "one edited event for the change");
    let (shown, events) = db.get_task(&e.id).unwrap();
    assert_eq!(shown.owner_role.as_deref(), Some("qa"));
    let text = events.iter().rev().find(|ev| ev.kind == "edited").unwrap().text.clone().unwrap();
    assert!(text.contains("owner_role") && text.contains("architect") && text.contains("qa"), "{text}");

    // the same value again changes nothing and writes nothing
    db.edit_task(&e.id, &edit("qa")).unwrap();
    assert_eq!(edited_events(&db, &e.id), 1);

    // the feature inherits qa; a filter on qa finds the epic and the feature
    let qa = SearchFilters { owner_role: Some("qa".into()), ..Default::default() };
    assert_eq!(ids(&db.filter_tasks(&qa).unwrap()), [e.id.clone(), feature.id.clone()]);

    // the feature gets its own owner: it leaves the qa list
    db.edit_task(&feature.id, &edit("lead")).unwrap();
    assert_eq!(ids(&db.filter_tasks(&qa).unwrap()), [e.id.clone()]);
    let lead = SearchFilters { owner_role: Some("lead".into()), ..Default::default() };
    assert_eq!(ids(&db.filter_tasks(&lead).unwrap()), [feature.id.clone()]);
}

#[test]
fn an_empty_owner_is_refused() {
    let mut db = setup();
    let t = db.create_task(NewTask { ready: true, name: Some("arch-1".into()), ..item("A") }).unwrap();
    let err = db.edit_task(&t.id, &EditTask { owner_role: Some("  ".into()), ..Default::default() }).unwrap_err();
    assert!(matches!(err, DbError::Invalid(_)), "{err}");
}

// ---------- criterion 4: the fields in the payloads ----------

#[tokio::test]
async fn the_owner_and_the_creator_are_in_the_task_payload_of_the_api_and_the_ui() {
    let mut db = setup();
    let e = db.create_task(NewTask { ready: true, name: Some("arch-1".into()), ..epic("x", None) }).unwrap();
    db.create_task(under("F", "feature", &e.id)).unwrap();
    let app = router(AppState::new(db, "test-token".to_string(), PathBuf::from("/nonexistent"), Duration::from_millis(300)));

    let get = |uri: &'static str| {
        let app = app.clone();
        async move {
            let req = Request::builder().method(Method::GET).uri(uri).header("authorization", "Bearer test-token").body(Body::empty()).unwrap();
            let resp = common::within(app.oneshot(req)).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK, "{uri}");
            let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice::<Value>(&bytes).unwrap()
        }
    };
    // the token API, and the read-only UI API without a token (the same payload)
    let shown = get("/api/tasks/T-2").await;
    assert_eq!(shown["task"]["owner_role"], "architect", "{shown}");
    assert_eq!(shown["task"]["owner_from"], "T-1", "{shown}");
    assert_eq!(shown["task"]["created_by"], Value::Null, "the feature was created without a session");
    let epic_json = get("/api/tasks/T-1").await;
    assert_eq!(epic_json["task"]["created_by"], "arch-1", "{epic_json}");
    assert_eq!(epic_json["task"]["owner_from"], Value::Null);
    let list = get("/api/tasks?owner_role=architect").await;
    assert_eq!(list.as_array().unwrap().len(), 2, "{list}");
    let ui = get("/ui/api/tasks/T-2").await;
    assert_eq!(ui["task"]["owner_from"], "T-1", "{ui}");
}

#[test]
fn the_task_struct_serialises_the_owner_fields_for_mcp_and_json_output() {
    let mut db = setup();
    let t = db.create_task(NewTask { ready: true, name: Some("arch-1".into()), ..item("A") }).unwrap();
    let json = serde_json::to_value(&t).unwrap();
    assert_eq!(json["owner_role"], "architect");
    assert_eq!(json["owner_from"], Value::Null);
    assert_eq!(json["created_by"], "arch-1");
}

// ---------- criterion 5: a database from schema version 14 with items keeps working ----------

fn tmp_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("drtasks-owner-{tag}-{}-{nanos}.db", std::process::id()))
}

fn cleanup(path: &PathBuf) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

#[test]
fn a_database_from_schema_version_14_gets_the_owner_columns_and_keeps_its_items_without_an_owner() {
    let path = tmp_path("v14");
    {
        let mut db = Db::open(&path.to_string_lossy()).unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        db.register(Some("arch-1"), "p1", "architect").unwrap();
        db.create_task(NewTask { ready: true, name: Some("arch-1".into()), ..item("old item") }).unwrap();
    }
    {
        // what version 14 left behind: no owner columns, the items have no owner
        let conn = Connection::open(&path).unwrap();
        common::strip_identity_migration(&conn).unwrap();
        conn.execute_batch("ALTER TABLE tasks DROP COLUMN blocked; ALTER TABLE tasks DROP COLUMN owner_role; ALTER TABLE tasks DROP COLUMN created_by; ALTER TABLE tasks DROP COLUMN reviewer_required; ALTER TABLE tasks DROP COLUMN reviewer_defaulted; ALTER TABLE sessions DROP COLUMN codex_thread; ALTER TABLE sessions DROP COLUMN codex_seen_at; ALTER TABLE sessions DROP COLUMN account_id; ALTER TABLE sessions DROP COLUMN model; ALTER TABLE sessions DROP COLUMN model_updated_at; ALTER TABLE sessions DROP COLUMN effort; ALTER TABLE sessions DROP COLUMN effort_updated_at;").unwrap();
        conn.pragma_update(None, "user_version", 14).unwrap();
    }
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    let version: i64 = Connection::open(&path).unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    assert_eq!(version, 24, "migrations 15 to 24 ran");

    let (old, _) = db.get_task("T-1").unwrap();
    assert_eq!(old.title, "old item", "the data is kept");
    assert_eq!(old.owner_role, None, "an existing item has no owner and keeps today's behaviour");
    assert_eq!(old.created_by, None);
    assert_eq!(old.owner_from, None);

    // and the new items work on the migrated database
    let new = db.create_task(NewTask { ready: true, name: Some("arch-1".into()), ..item("new item") }).unwrap();
    assert_eq!(new.owner_role.as_deref(), Some("architect"));
    cleanup(&path);
}
