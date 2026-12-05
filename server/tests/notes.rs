//! `note`: the architect (or any session) sends text to the session that holds an item. The note
//! is stored (migration 9) and delivered exactly once through the holder's open connection, or
//! when it next runs `hold`, `wait` or `register`.

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use drtasks_server::app::{router, AppState};
use drtasks_server::db::{Db, DbError, HoldEnd, HoldState};
use drtasks_types::{NewTask, Task, TaskEvent};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

fn work(title: &str) -> NewTask {
    NewTask { ready: true, owner_role: Some("architect".into()), project: "p1".into(), title: title.into(), assignee_role: "dev".into(), points: Some(1.0), ..Default::default() }
}

fn tmp_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("drtasks-notes-{tag}-{}-{nanos}.db", std::process::id()))
}

fn cleanup(path: &PathBuf) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

/// Sessions dev-1, dev-2 (dev) and rev-1 (reviewer) in project p1.
fn setup(tag: &str) -> (Db, PathBuf) {
    let path = tmp_path(tag);
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    for (name, role) in [("dev-1", "dev"), ("dev-2", "dev"), ("rev-1", "reviewer")] {
        db.register(Some(name), "p1", role).unwrap();
    }
    (db, path)
}

/// An item that dev-1 holds and has confirmed.
fn held_by_dev1(db: &mut Db) -> Task {
    let t = db.create_task(work("A")).unwrap();
    db.claim_for("dev-1").unwrap().unwrap();
    db.start(&t.id, "dev-1", "master", "/w").unwrap();
    t
}

fn events(db: &Db, id: &str) -> Vec<TaskEvent> {
    db.get_task(id).unwrap().1
}

fn notes_of(db: &Db, id: &str) -> Vec<TaskEvent> {
    events(db, id).into_iter().filter(|e| e.kind == "note").collect()
}

// ---------- sending ----------

#[test]
fn a_note_goes_to_the_holder_and_is_an_event_with_text_sender_and_recipient() {
    let (mut db, path) = setup("basic");
    let t = held_by_dev1(&mut db);
    let sent = db.send_note(&t.id, None, "  Use **option A**.\n\nSee the design.  ").unwrap();
    assert_eq!(sent.to, "dev-1");
    let notes = notes_of(&db, &t.id);
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].text.as_deref(), Some("Use **option A**.\n\nSee the design."));
    assert_eq!(notes[0].session, None, "sent by the person: no session");
    assert_eq!(notes[0].to.as_deref(), Some("dev-1"));
    assert_eq!(notes[0].delivery.as_deref(), Some("queued"));
    assert_eq!(notes[0].delivered_at, None);
    cleanup(&path);
}

#[test]
fn a_session_can_send_a_note_and_is_recorded_as_the_sender() {
    let (mut db, path) = setup("sender");
    let t = held_by_dev1(&mut db);
    db.send_note(&t.id, Some("rev-1"), "ping").unwrap();
    assert_eq!(notes_of(&db, &t.id)[0].session.as_deref(), Some("rev-1"));
    cleanup(&path);
}

#[test]
fn the_reviewer_gets_the_note_while_reviewing() {
    let (mut db, path) = setup("reviewer");
    let mut new = work("R");
    new.reviewer_role = Some("reviewer".into());
    let t = db.create_task(new).unwrap();
    db.claim_for("dev-1").unwrap();
    db.start(&t.id, "dev-1", "master", "/w").unwrap();
    db.complete(&t.id, "dev-1", "ok").unwrap();
    db.claim_for("rev-1").unwrap().unwrap();
    let sent = db.send_note(&t.id, None, "look at the tests too").unwrap();
    assert_eq!(sent.to, "rev-1", "the reviewer, not the implementer");
    assert!(db.take_notes("dev-1").unwrap().is_empty());
    assert_eq!(db.take_notes("rev-1").unwrap().len(), 1);
    cleanup(&path);
}

#[test]
fn the_sender_has_to_be_a_registered_session() {
    let (mut db, path) = setup("unknown-sender");
    let t = held_by_dev1(&mut db);
    assert!(matches!(db.send_note(&t.id, Some("nobody"), "hi").unwrap_err(), DbError::NotFound(_)));
    assert!(notes_of(&db, &t.id).is_empty());
    cleanup(&path);
}

#[test]
fn text_is_required() {
    let (mut db, path) = setup("empty");
    let t = held_by_dev1(&mut db);
    for bad in ["", "  ", "\n"] {
        assert!(matches!(db.send_note(&t.id, None, bad).unwrap_err(), DbError::Invalid(ref m) if m.contains("text")), "{bad:?}");
    }
    assert!(notes_of(&db, &t.id).is_empty());
    cleanup(&path);
}

#[test]
fn a_note_is_refused_for_done_cancelled_unheld_unpinned_and_container_items() {
    let (mut db, path) = setup("refused");
    // done
    let done = db.create_task(work("done")).unwrap();
    db.claim_for("dev-1").unwrap();
    db.start(&done.id, "dev-1", "master", "/w").unwrap();
    db.complete(&done.id, "dev-1", "f").unwrap();
    db.approve(&done.id, None).unwrap();
    let e = db.send_note(&done.id, None, "late").unwrap_err();
    assert!(matches!(e, DbError::Conflict(ref m) if m.contains("done")), "{e}");
    // cancelled
    let gone = db.create_task(work("gone")).unwrap();
    db.cancel(&gone.id, None, "x").unwrap();
    let e = db.send_note(&gone.id, None, "late").unwrap_err();
    assert!(matches!(e, DbError::Conflict(ref m) if m.contains("cancelled")), "{e}");
    // in the queue, nobody holds it and it is not pinned
    let queued = db.create_task(work("queued")).unwrap();
    let e = db.send_note(&queued.id, None, "hello").unwrap_err();
    assert!(matches!(e, DbError::Conflict(ref m) if m.contains("not held") && m.contains("pinned")), "{e}");
    // a container
    let epic = db
        .create_task(NewTask { ready: true, owner_role: Some("architect".into()), project: "p1".into(), title: "E".into(), kind: Some("epic".into()), ..Default::default() })
        .unwrap();
    assert!(db.send_note(&epic.id, None, "hello").is_err());
    assert!(matches!(db.send_note("T-999", None, "x").unwrap_err(), DbError::NotFound(_)));
    for id in [&done.id, &gone.id, &queued.id, &epic.id] {
        assert!(notes_of(&db, id).is_empty(), "{id}: a refused note leaves no event");
    }
    cleanup(&path);
}

#[test]
fn an_item_nobody_holds_but_that_is_pinned_takes_the_note_for_the_pinned_session() {
    let (mut db, path) = setup("pinned");
    let mut new = work("pinned");
    new.agent = Some("dev-2".into());
    let t = db.create_task(new).unwrap();
    let sent = db.send_note(&t.id, None, "when you pick it up: mind the cache").unwrap();
    assert_eq!(sent.to, "dev-2");
    assert!(db.take_notes("dev-1").unwrap().is_empty());
    let got = db.take_notes("dev-2").unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].task, t.id);
    cleanup(&path);
}

// ---------- delivery ----------

#[test]
fn a_note_is_delivered_exactly_once_oldest_first_and_only_to_its_recipient() {
    let (mut db, path) = setup("once");
    let t = held_by_dev1(&mut db);
    db.send_note(&t.id, None, "first").unwrap();
    db.send_note(&t.id, Some("rev-1"), "second").unwrap();
    assert!(!db.has_notes("dev-2").unwrap());
    assert!(db.has_notes("dev-1").unwrap());
    let got = db.take_notes("dev-1").unwrap();
    assert_eq!(got.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), vec!["first", "second"]);
    assert_eq!(got[0].from, None);
    assert_eq!(got[1].from.as_deref(), Some("rev-1"));
    assert_eq!(got[0].task, t.id);
    assert!(db.take_notes("dev-1").unwrap().is_empty(), "never twice");
    assert!(!db.has_notes("dev-1").unwrap());
    let notes = notes_of(&db, &t.id);
    assert!(notes.iter().all(|n| n.delivery.as_deref() == Some("delivered") && n.delivered_at.is_some()));
    cleanup(&path);
}

#[test]
fn a_note_does_not_change_how_a_hold_ended() {
    let (mut db, path) = setup("hold-state");
    let mut new = work("pinned");
    new.agent = Some("dev-1".into());
    let t = db.create_task(new).unwrap();
    db.claim_for("dev-1").unwrap();
    db.start(&t.id, "dev-1", "master", "/w").unwrap();
    db.release(&t.id, "dev-1").unwrap();
    db.send_note(&t.id, None, "for later").unwrap(); // pinned to dev-1: queued
    assert_eq!(db.hold_state("dev-1", &t.id).unwrap(), HoldState::Ended(HoldEnd::Released));
    cleanup(&path);
}

#[test]
fn a_cancel_drops_the_notes_that_were_not_delivered() {
    let (mut db, path) = setup("cancel");
    let t = held_by_dev1(&mut db);
    db.send_note(&t.id, None, "never read").unwrap();
    db.cancel(&t.id, None, "dropped").unwrap();
    assert!(db.take_notes("dev-1").unwrap().is_empty());
    assert_eq!(notes_of(&db, &t.id)[0].delivery.as_deref(), Some("dropped"));
    cleanup(&path);
}

#[test]
fn a_cancel_of_a_container_drops_the_notes_of_the_items_below_it() {
    let (mut db, path) = setup("cancel-container");
    let e = db.create_task(NewTask { ready: true, owner_role: Some("architect".into()), project: "p1".into(), title: "E".into(), kind: Some("epic".into()), ..Default::default() }).unwrap();
    let f = db.create_task(NewTask { ready: true, owner_role: Some("architect".into()), project: "p1".into(), title: "F".into(), kind: Some("feature".into()), parent: Some(e.id.clone()), ..Default::default() }).unwrap();
    let s = db.create_task(NewTask { ready: true, owner_role: Some("architect".into()), project: "p1".into(), title: "S".into(), kind: Some("story".into()), parent: Some(f.id.clone()), ..Default::default() }).unwrap();
    let mut new = work("a");
    new.parent = Some(s.id.clone());
    let a = db.create_task(new).unwrap();
    db.claim_for("dev-1").unwrap();
    db.start(&a.id, "dev-1", "master", "/w").unwrap();
    db.send_note(&a.id, None, "x").unwrap();
    db.cancel(&e.id, None, "all of it").unwrap();
    assert!(db.take_notes("dev-1").unwrap().is_empty());
    cleanup(&path);
}

#[test]
fn a_reassignment_drops_the_notes_that_were_not_delivered() {
    let (mut db, path) = setup("reassign");
    let mut new = work("pinned");
    new.agent = Some("dev-2".into());
    let t = db.create_task(new).unwrap();
    db.send_note(&t.id, None, "for dev-2").unwrap();
    // pinned to somebody else now: the note is not for dev-2 any more
    db.assign(&t.id, Some(Some("dev-1")), None).unwrap();
    assert!(db.take_notes("dev-2").unwrap().is_empty());
    assert!(db.take_notes("dev-1").unwrap().is_empty(), "and it is not handed to the new session either");
    assert_eq!(notes_of(&db, &t.id)[0].delivery.as_deref(), Some("dropped"));
    cleanup(&path);
}

// ---------- the migration ----------

#[test]
fn a_database_made_by_migration_8_gets_the_notes_table_and_keeps_its_data() {
    let path = tmp_path("migrate");
    {
        let mut db = Db::open(&path.to_string_lossy()).unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        db.create_task(work("old item")).unwrap();
        db.claim_for("dev-1").unwrap();
    }
    {
        // make it look like what migration 8 left behind: no notes table, version 8
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "DROP TABLE task_notes;
             DROP TABLE IF EXISTS work_segments; DROP TABLE IF EXISTS attachments; DROP TABLE IF EXISTS attachment_blobs;
                          DROP TRIGGER IF EXISTS task_search_insert; DROP TRIGGER IF EXISTS task_search_update;
             DROP TRIGGER IF EXISTS task_search_feedback; DROP TRIGGER IF EXISTS task_search_review;
             DROP TRIGGER IF EXISTS task_search_cancel; DROP TRIGGER IF EXISTS task_search_note;
             DROP TRIGGER IF EXISTS task_search_progress;
             DROP TABLE task_search; ALTER TABLE tasks DROP COLUMN issue;",
        )
        .unwrap();
        common::strip_identity_migration(&conn).unwrap();
        for sql in ["ALTER TABLE tasks DROP COLUMN owner_role", "ALTER TABLE tasks DROP COLUMN created_by", "ALTER TABLE sessions DROP COLUMN limited_until", "ALTER TABLE sessions DROP COLUMN limit_reported_at", "ALTER TABLE sessions DROP COLUMN codex_thread", "ALTER TABLE sessions DROP COLUMN codex_seen_at", "ALTER TABLE sessions DROP COLUMN account_id", "ALTER TABLE tasks DROP COLUMN acked_at", "ALTER TABLE tasks DROP COLUMN pin_wait_since", "ALTER TABLE tasks DROP COLUMN reviewer_required", "ALTER TABLE tasks DROP COLUMN reviewer_defaulted", "ALTER TABLE sessions DROP COLUMN model", "ALTER TABLE sessions DROP COLUMN model_updated_at", "ALTER TABLE sessions DROP COLUMN effort", "ALTER TABLE sessions DROP COLUMN effort_updated_at", "ALTER TABLE tasks DROP COLUMN blocked"] {
            let _ = conn.execute(sql, []); // migration 14 will add them again
        }
        conn.pragma_update(None, "user_version", 8).unwrap();
    }
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    let version: i64 = Connection::open(&path).unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    assert_eq!(version, 25, "migrations 9 to 25 all ran");
    let (task, ev) = db.get_task("T-1").unwrap();
    assert_eq!(task.title, "old item");
    assert!(ev.iter().all(|e| e.kind != "note" && e.delivery.is_none()), "old events are untouched");
    db.start("T-1", "dev-1", "master", "/w").unwrap();
    assert_eq!(db.send_note("T-1", None, "works after the migration").unwrap().to, "dev-1");
    cleanup(&path);
}

// ---------- the API ----------

const TOKEN: &str = "test-token";

fn app() -> axum::Router {
    let db = Db::open(":memory:").unwrap();
    router(AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent"), Duration::from_millis(400)))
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

async fn post(app: &axum::Router, uri: &str, body: Value) -> (StatusCode, Value) {
    call(app, Method::POST, uri, Some(body)).await
}

/// dev-1 registered, holding and having confirmed T-1.
async fn held_app() -> axum::Router {
    let app = app();
    post(&app, "/api/register", json!({"name": "dev-1", "project": "p1", "role": "dev"})).await;
    post(&app, "/api/tasks", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "assignee_role": "dev", "points": 1.0})).await;
    let (_, v) = call(&app, Method::GET, "/api/wait?name=dev-1", None).await;
    assert_eq!(v["task"]["id"], "T-1", "{v}");
    post(&app, "/api/tasks/T-1/start", json!({"name": "dev-1", "branch": "master", "folder": "/w"})).await;
    app
}

#[tokio::test]
async fn the_api_sends_a_note_and_says_queued_when_the_session_has_no_connection() {
    let app = held_app().await;
    let (s, v) = post(&app, "/api/tasks/T-1/note", json!({"text": "answer: use A"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["to"], "dev-1");
    assert_eq!(v["delivered"], false, "{v}");
    assert_eq!(v["task"]["id"], "T-1");

    for (body, want) in [(json!({"text": "  "}), StatusCode::BAD_REQUEST), (json!({}), StatusCode::UNPROCESSABLE_ENTITY)] {
        let (s, _) = post(&app, "/api/tasks/T-1/note", body).await;
        assert!(s == want || s == StatusCode::BAD_REQUEST, "{s}");
    }
    let (s, _) = post(&app, "/api/tasks/T-99/note", json!({"text": "x"})).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // it shows in the history with its delivery state
    let (_, shown) = call(&app, Method::GET, "/api/tasks/T-1", None).await;
    let last = shown["events"].as_array().unwrap().iter().rev().find(|e| e["kind"] == "note").unwrap().clone();
    assert_eq!(last["delivery"], "queued");
    assert_eq!(last["to"], "dev-1");
    assert!(last.get("delivered_at").map_or(true, Value::is_null));
    // and the read-only UI API shows the same
    let (_, ui) = call(&app, Method::GET, "/ui/api/tasks/T-1", None).await;
    assert!(ui["events"].as_array().unwrap().iter().any(|e| e["kind"] == "note" && e["delivery"] == "queued"));
}

#[tokio::test]
async fn an_open_hold_ends_at_once_with_the_note_and_the_sender_sees_delivered() {
    let app = held_app().await;
    post(&app, "/api/register", json!({"name": "rev-1", "project": "p1", "role": "reviewer"})).await;
    let holding = {
        let app = app.clone();
        tokio::spawn(common::within(async move { call(&app, Method::GET, "/api/hold?name=dev-1&task=T-1", None).await }))
    };
    tokio::time::sleep(Duration::from_millis(300)).await; // the hold is open now
    let started = std::time::Instant::now();
    let (s, sent) = post(&app, "/api/tasks/T-1/note", json!({"text": "use **A**", "name": "rev-1"})).await;
    assert_eq!(s, StatusCode::OK, "{sent}");
    assert_eq!(sent["delivered"], true, "{sent}");
    let (s, hold) = holding.await.unwrap();
    assert_eq!(s, StatusCode::OK);
    assert!(started.elapsed() < Duration::from_secs(3), "it ends at once, not at the next poll");
    assert_eq!(hold["notes"][0]["text"], "use **A**", "{hold}");
    assert_eq!(hold["notes"][0]["from"], "rev-1");
    assert_eq!(hold["notes"][0]["task"], "T-1");
    // a new hold has nothing more to say: it ends for its own reasons (here: the item is completed)
    post(&app, "/api/tasks/T-1/complete", json!({"name": "dev-1", "feedback": "f"})).await;
    let (_, again) = call(&app, Method::GET, "/api/hold?name=dev-1&task=T-1", None).await;
    assert!(again.get("notes").is_none(), "{again}");
    assert_eq!(again["ended"], "completed");
}

#[tokio::test]
async fn a_queued_note_is_delivered_when_the_session_next_runs_hold() {
    let app = held_app().await;
    let (_, sent) = post(&app, "/api/tasks/T-1/note", json!({"text": "read this first"})).await;
    assert_eq!(sent["delivered"], false);
    let (_, hold) = call(&app, Method::GET, "/api/hold?name=dev-1&task=T-1", None).await;
    assert_eq!(hold["notes"][0]["text"], "read this first", "{hold}");
    assert_eq!(hold["notes"][0]["from"], "architect", "no sender: the architect");
    let (_, shown) = call(&app, Method::GET, "/api/tasks/T-1", None).await;
    let note = shown["events"].as_array().unwrap().iter().find(|e| e["kind"] == "note").unwrap().clone();
    assert_eq!(note["delivery"], "delivered");
    assert!(note["delivered_at"].is_string());
}

#[tokio::test]
async fn wait_prints_the_notes_before_any_new_task_and_register_delivers_too() {
    let app = held_app().await;
    // dev-1 is busy with T-1 and confirmed: wait gives the continuation, with the note first
    post(&app, "/api/tasks/T-1/note", json!({"text": "note for the wait"})).await;
    let (_, w) = call(&app, Method::GET, "/api/wait?name=dev-1", None).await;
    assert_eq!(w["notes"][0]["text"], "note for the wait", "{w}");
    assert_eq!(w["continuation"], true);
    let (_, w2) = call(&app, Method::GET, "/api/wait?name=dev-1", None).await;
    assert!(w2.get("notes").is_none(), "exactly once: {w2}");

    // a note that waits for the next register
    post(&app, "/api/tasks/T-1/note", json!({"text": "note for the register"})).await;
    let (_, r) = post(&app, "/api/register", json!({"name": "dev-1", "project": "p1", "role": "dev"})).await;
    assert_eq!(r["notes"][0]["text"], "note for the register", "{r}");
    let (_, r2) = post(&app, "/api/register", json!({"name": "dev-1", "project": "p1", "role": "dev"})).await;
    assert!(r2.get("notes").is_none() || r2["notes"].as_array().unwrap().is_empty(), "{r2}");
}

#[tokio::test]
async fn a_wait_with_no_work_ends_with_the_notes_alone() {
    let app = app();
    post(&app, "/api/register", json!({"name": "dev-2", "project": "p1", "role": "dev"})).await;
    post(&app, "/api/tasks", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "P", "assignee_role": "dev", "agent": "dev-2"})).await;
    // pinned and unheld: the note is queued for dev-2; wait hands over the task and the note
    post(&app, "/api/tasks/T-1/note", json!({"text": "mind the cache"})).await;
    let (_, w) = call(&app, Method::GET, "/api/wait?name=dev-2", None).await;
    assert_eq!(w["notes"][0]["text"], "mind the cache", "{w}");
    assert_eq!(w["task"]["id"], "T-1", "{w}");
}

#[tokio::test]
async fn a_done_item_refuses_the_note_over_the_api() {
    let app = held_app().await;
    post(&app, "/api/tasks/T-1/complete", json!({"name": "dev-1", "feedback": "f"})).await;
    post(&app, "/api/tasks/T-1/approve", json!({})).await;
    let (s, v) = post(&app, "/api/tasks/T-1/note", json!({"text": "late"})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
}
