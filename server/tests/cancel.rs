//! Cancel: a terminal status `cancelled` with a mandatory reason. The stored status is plain text,
//! so no migration is needed; a database made before this feature must keep working.

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use drtasks_server::app::{router, AppState};
use drtasks_server::db::{Db, DbError, HoldEnd, HoldState};
use drtasks_types::{NewTask, Task};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

fn work(title: &str, points: Option<f64>) -> NewTask {
    NewTask { ready: true, owner_role: Some("architect".into()),
        project: "p1".into(),
        title: title.into(),
        assignee_role: "dev".into(),
        points,
        ..Default::default()
    }
}

fn under(kind: &str, title: &str, parent: &str, points: Option<f64>) -> NewTask {
    NewTask { ready: true, owner_role: Some("architect".into()),
        project: "p1".into(),
        title: title.into(),
        assignee_role: if matches!(kind, "task" | "bug") { "dev".into() } else { String::new() },
        points,
        kind: Some(kind.into()),
        parent: Some(parent.into()),
        ..Default::default()
    }
}

fn container(kind: &str, title: &str, parent: Option<&str>) -> NewTask {
    NewTask { ready: true, owner_role: Some("architect".into()),
        project: "p1".into(),
        title: title.into(),
        kind: Some(kind.into()),
        parent: parent.map(String::from),
        ..Default::default()
    }
}

fn tmp_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("drtasks-cancel-{tag}-{}-{nanos}.db", std::process::id()))
}

fn cleanup(path: &PathBuf) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

/// A database with the sessions dev-1, dev-2 (role dev) and rev-1 (role reviewer) in project p1.
fn setup(tag: &str) -> (Db, PathBuf) {
    let path = tmp_path(tag);
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    for (name, role) in [("dev-1", "dev"), ("dev-2", "dev"), ("rev-1", "reviewer")] {
        db.register(Some(name), "p1", role).unwrap();
    }
    (db, path)
}

fn id(t: &Task) -> String {
    t.id.clone()
}

fn get(db: &Db, id: &str) -> Task {
    db.get_task(id).unwrap().0
}

fn events(db: &Db, id: &str) -> Vec<(String, Option<String>, Option<String>)> {
    db.get_task(id).unwrap().1.into_iter().map(|e| (e.kind, e.session, e.text)).collect()
}

fn progress(t: &Task) -> (f64, f64, u32) {
    let p = t.progress.as_ref().expect("a container has progress");
    (p.done_points, p.total_points, p.unpointed)
}

/// Run a task to `done`: picked, completed, approved by the architect.
fn finish(db: &mut Db, session: &str) -> Task {
    let task = db.claim_for(session).unwrap().expect("something to pick");
    db.start(&task.id, session, "master", "/w").unwrap();
    db.complete(&task.id, session, "done it").unwrap();
    db.approve(&task.id, None).unwrap()
}

// ---------- the basics ----------

#[test]
fn cancelling_a_todo_item_makes_it_cancelled_and_records_the_reason_and_who() {
    let (mut db, path) = setup("basic");
    let t = db.create_task(work("A", Some(3.0))).unwrap();
    let r = db.cancel(&t.id, None, "  Not wanted any more.\n\nSee the **design**.  ").unwrap();
    assert_eq!(r.task.status, "cancelled");
    assert_eq!(r.cancelled, vec![t.id.clone()]);
    let task = get(&db, &t.id);
    assert_eq!(task.status, "cancelled");
    assert_eq!(task.cancel_reason.as_deref(), Some("Not wanted any more.\n\nSee the **design**."));
    assert!(task.cancelled_at.is_some());
    assert_eq!(task.finished_at, None, "cancelled work never counts as finished");
    let ev = events(&db, &t.id);
    let last = ev.last().unwrap();
    assert_eq!(last.0, "cancelled");
    assert_eq!(last.1, None, "cancelled by the person: no session");
    assert_eq!(last.2.as_deref(), Some("Not wanted any more.\n\nSee the **design**."));
    cleanup(&path);
}

#[test]
fn a_session_that_cancels_is_recorded_as_who_cancelled() {
    let (mut db, path) = setup("who");
    let t = db.create_task(work("A", None)).unwrap();
    db.cancel(&t.id, Some("rev-1"), "duplicate of T-9").unwrap();
    assert_eq!(events(&db, &t.id).last().unwrap().1.as_deref(), Some("rev-1"));
    cleanup(&path);
}

#[test]
fn the_reason_is_required() {
    let (mut db, path) = setup("reason");
    let t = db.create_task(work("A", None)).unwrap();
    for bad in ["", "   ", "\n\t"] {
        let e = db.cancel(&t.id, None, bad).unwrap_err();
        assert!(matches!(e, DbError::Invalid(ref m) if m.contains("reason")), "{e}");
    }
    assert_eq!(get(&db, &t.id).status, "todo", "nothing changed");
    cleanup(&path);
}

#[test]
fn a_done_or_cancelled_item_cannot_be_cancelled_and_the_message_says_why() {
    let (mut db, path) = setup("final");
    let done = db.create_task(work("done", None)).unwrap();
    finish(&mut db, "dev-1");
    let e = db.cancel(&done.id, None, "late").unwrap_err();
    assert!(matches!(e, DbError::Conflict(ref m) if m.contains("done") && m.contains("cannot be cancelled")), "{e}");
    let other = db.create_task(work("other", None)).unwrap();
    db.cancel(&other.id, None, "first").unwrap();
    let e = db.cancel(&other.id, None, "second").unwrap_err();
    assert!(matches!(e, DbError::Conflict(ref m) if m.contains("already cancelled")), "{e}");
    assert_eq!(get(&db, &other.id).cancel_reason.as_deref(), Some("first"), "the first reason stays");
    assert!(matches!(db.cancel("T-999", None, "x").unwrap_err(), DbError::NotFound(_)));
    cleanup(&path);
}

#[test]
fn every_not_done_state_can_be_cancelled() {
    let (mut db, path) = setup("states");
    // todo, blocked (an open dependency), in_progress, stalled, in_review, reviewing
    let dep = db.create_task(work("dep", None)).unwrap();
    let todo = db.create_task(work("todo", None)).unwrap();
    let mut blocked_new = work("blocked", None);
    blocked_new.depends_on = Some(vec![dep.id.clone()]);
    let blocked = db.create_task(blocked_new).unwrap();
    assert_eq!(get(&db, &blocked.id).status, "blocked");
    db.cancel(&blocked.id, None, "x").unwrap();
    db.cancel(&todo.id, None, "x").unwrap();

    // dep is picked by dev-1: in_progress, then stalled
    let picked = db.claim_for("dev-1").unwrap().unwrap();
    assert_eq!(picked.id, dep.id);
    db.clock().advance(3601.0);
    db.send_due_pings().unwrap();
    db.clock().advance(601.0);
    assert_eq!(get(&db, &dep.id).status, "stalled");
    db.cancel(&dep.id, None, "x").unwrap();
    assert_eq!(get(&db, &dep.id).status, "cancelled");

    // in_review (manual review) and reviewing
    let manual = db.create_task(work("manual", None)).unwrap();
    db.claim_for("dev-1").unwrap();
    db.start(&manual.id, "dev-1", "master", "/w").unwrap();
    db.complete(&manual.id, "dev-1", "ok").unwrap();
    assert_eq!(get(&db, &manual.id).status, "in_review");
    db.cancel(&manual.id, None, "x").unwrap();

    let mut reviewed = work("reviewed", None);
    reviewed.reviewer_role = Some("reviewer".into());
    let reviewed = db.create_task(reviewed).unwrap();
    db.claim_for("dev-1").unwrap();
    db.start(&reviewed.id, "dev-1", "master", "/w").unwrap();
    db.complete(&reviewed.id, "dev-1", "ok").unwrap();
    db.claim_for("rev-1").unwrap().unwrap();
    assert_eq!(get(&db, &reviewed.id).status, "reviewing");
    db.cancel(&reviewed.id, None, "x").unwrap();
    for t in [&blocked, &todo, &dep, &manual, &reviewed] {
        assert_eq!(get(&db, &t.id).status, "cancelled", "{}", t.id);
    }
    cleanup(&path);
}

// ---------- the holder ----------

#[test]
fn cancelling_a_held_item_ends_the_hold_and_tells_the_session() {
    let (mut db, path) = setup("held");
    let t = db.create_task(work("A", None)).unwrap();
    db.claim_for("dev-1").unwrap().unwrap();
    db.start(&t.id, "dev-1", "master", "/w").unwrap();
    assert_eq!(db.hold_state("dev-1", &t.id).unwrap(), HoldState::Held);
    db.cancel(&t.id, None, "the person changed their mind").unwrap();

    assert_eq!(db.hold_state("dev-1", &t.id).unwrap(), HoldState::Ended(HoldEnd::Cancelled));
    assert_eq!(HoldEnd::Cancelled.as_str(), "cancelled");
    let task = get(&db, &t.id);
    assert_eq!(task.holder, None);
    assert!(!task.confirmed);
    assert!(db.held_by("dev-1").unwrap().is_empty());
    assert!(db.continuation_for("dev-1").unwrap().is_none());
    // the session is free again: it gets the next item, never the cancelled one
    let next = db.create_task(work("B", None)).unwrap();
    assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, next.id);
    cleanup(&path);
}

#[test]
fn an_item_handed_out_but_not_started_is_not_delivered_again_after_the_cancel() {
    let (mut db, path) = setup("unstarted");
    let t = db.create_task(work("A", None)).unwrap();
    db.claim_for("dev-1").unwrap().unwrap();
    db.cancel(&t.id, None, "x").unwrap();
    assert!(db.claim_for("dev-1").unwrap().is_none(), "no re-delivery of a cancelled item");
    let e = db.start(&t.id, "dev-1", "master", "/w").unwrap_err();
    assert!(matches!(e, DbError::Conflict(ref m) if m.contains("cancelled")), "{e}");
    cleanup(&path);
}

#[test]
fn a_cancelled_item_is_never_handed_out_not_even_to_the_session_it_is_pinned_to() {
    let (mut db, path) = setup("pinned");
    let mut new = work("pinned", None);
    new.agent = Some("dev-2".into());
    let t = db.create_task(new).unwrap();
    db.cancel(&t.id, None, "x").unwrap();
    for s in ["dev-1", "dev-2"] {
        assert!(db.claim_for_listening(s, &HashSet::new()).unwrap().is_none(), "{s}");
    }
    cleanup(&path);
}

#[test]
fn a_review_in_progress_is_ended_the_same_way() {
    let (mut db, path) = setup("review");
    let mut new = work("A", None);
    new.reviewer_role = Some("reviewer".into());
    let t = db.create_task(new).unwrap();
    db.claim_for("dev-1").unwrap();
    db.start(&t.id, "dev-1", "master", "/w").unwrap();
    db.complete(&t.id, "dev-1", "ok").unwrap();
    db.claim_for("rev-1").unwrap().unwrap();
    db.review_start(&t.id, "rev-1", "master", "/w").unwrap();
    assert_eq!(db.hold_state("rev-1", &t.id).unwrap(), HoldState::Held);
    db.cancel(&t.id, None, "dropped").unwrap();
    assert_eq!(db.hold_state("rev-1", &t.id).unwrap(), HoldState::Ended(HoldEnd::Cancelled));
    let task = get(&db, &t.id);
    assert_eq!((task.reviewer, task.review_branch, task.review_folder), (None, None, None));
    assert!(db.held_by("rev-1").unwrap().is_empty());
    assert!(db.claim_for("rev-1").unwrap().is_none());
    cleanup(&path);
}

#[test]
fn a_cancelled_item_is_not_pinged() {
    let (mut db, path) = setup("ping");
    let t = db.create_task(work("A", None)).unwrap();
    db.claim_for("dev-1").unwrap();
    db.start(&t.id, "dev-1", "master", "/w").unwrap();
    db.cancel(&t.id, None, "x").unwrap();
    db.clock().advance(7200.0);
    assert!(db.send_due_pings().unwrap().is_empty());
    assert_eq!(get(&db, &t.id).status, "cancelled", "never stalled");
    cleanup(&path);
}

// ---------- final ----------

#[test]
fn cancelled_is_final_nothing_moves_it_on() {
    let (mut db, path) = setup("frozen");
    let t = db.create_task(work("A", None)).unwrap();
    db.cancel(&t.id, None, "x").unwrap();
    for e in [
        db.start(&t.id, "dev-1", "m", "/w").unwrap_err(),
        db.complete(&t.id, "dev-1", "f").unwrap_err(),
        db.release(&t.id, "dev-1").unwrap_err(),
        db.approve(&t.id, None).unwrap_err(),
        db.reject(&t.id, "c").unwrap_err(),
        db.release_review(&t.id, "rev-1").unwrap_err(),
    ] {
        assert!(matches!(e, DbError::Conflict(_)), "{e}");
    }
    assert_eq!(get(&db, &t.id).status, "cancelled");
    cleanup(&path);
}

#[test]
fn a_cancelled_item_takes_no_new_dependency_and_a_dependency_on_it_is_refused() {
    let (mut db, path) = setup("deps-final");
    let gone = db.create_task(work("gone", None)).unwrap();
    let live = db.create_task(work("live", None)).unwrap();
    db.cancel(&gone.id, None, "x").unwrap();
    let e = db.update_deps(&live.id, &[gone.id.clone()], &[]).unwrap_err();
    assert!(matches!(e, DbError::Invalid(ref m) if m.contains("cancelled")), "{e}");
    let mut dependent = work("dependent", None);
    dependent.depends_on = Some(vec![gone.id.clone()]);
    assert!(matches!(db.create_task(dependent).unwrap_err(), DbError::Invalid(_)));
    let e = db.update_deps(&gone.id, &[live.id.clone()], &[]).unwrap_err();
    assert!(matches!(e, DbError::Conflict(ref m) if m.contains("cancelled")), "{e}");
    cleanup(&path);
}

#[test]
fn nothing_can_be_created_under_a_cancelled_container() {
    let (mut db, path) = setup("no-children");
    let epic = db.create_task(container("epic", "E", None)).unwrap();
    db.cancel(&epic.id, None, "x").unwrap();
    let e = db.create_task(container("feature", "F", Some(&epic.id))).unwrap_err();
    assert!(matches!(e, DbError::Conflict(ref m) if m.contains("cancelled")), "{e}");
    cleanup(&path);
}

// ---------- dependents ----------

#[test]
fn dependents_of_a_cancelled_item_stay_blocked_until_the_architect_removes_the_dependency() {
    let (mut db, path) = setup("dependents");
    let dep = db.create_task(work("dep", None)).unwrap();
    let mut new = work("waits", None);
    new.depends_on = Some(vec![dep.id.clone()]);
    let waits = db.create_task(new).unwrap();
    db.cancel(&dep.id, None, "no longer needed").unwrap();

    let t = get(&db, &waits.id);
    assert_eq!(t.status, "blocked", "not silently unblocked");
    assert_eq!(t.blocked_by, vec![dep.id.clone()]);
    assert!(db.claim_for("dev-1").unwrap().is_none(), "not handed out");

    db.update_deps(&waits.id, &[], &[dep.id.clone()]).unwrap();
    let t = get(&db, &waits.id);
    assert_eq!(t.status, "todo");
    assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, waits.id);
    cleanup(&path);
}

#[test]
fn a_cancelled_item_is_not_blocked_by_anything() {
    let (mut db, path) = setup("not-blocked");
    let dep = db.create_task(work("dep", None)).unwrap();
    let mut new = work("waits", None);
    new.depends_on = Some(vec![dep.id.clone()]);
    let waits = db.create_task(new).unwrap();
    db.cancel(&waits.id, None, "x").unwrap();
    let t = get(&db, &waits.id);
    assert_eq!(t.status, "cancelled");
    assert!(t.blocked_by.is_empty());
    cleanup(&path);
}

// ---------- containers ----------

/// epic E > feature F > story S1 (a1 done 2pt, a2 todo 3pt, a3 in progress 5pt) and story S2 (b1 todo, no points)
fn tree(db: &mut Db) -> Vec<String> {
    let e = db.create_task(container("epic", "E", None)).unwrap();
    let f = db.create_task(container("feature", "F", Some(&e.id))).unwrap();
    let s1 = db.create_task(container("story", "S1", Some(&f.id))).unwrap();
    let s2 = db.create_task(container("story", "S2", Some(&f.id))).unwrap();
    let a1 = db.create_task(under("task", "a1", &s1.id, Some(2.0))).unwrap();
    finish(db, "dev-1"); // a1 is the only item that can be picked
    let a2 = db.create_task(under("task", "a2", &s1.id, Some(3.0))).unwrap();
    let a3 = db.create_task(under("bug", "a3", &s1.id, Some(5.0))).unwrap();
    let b1 = db.create_task(under("task", "b1", &s2.id, None)).unwrap();
    db.claim_for("dev-2").unwrap().unwrap(); // a2 (oldest): in progress
    [e, f, s1, s2, a1, a2, a3, b1].iter().map(id).collect()
}

#[test]
fn cancelling_a_container_cancels_every_not_done_descendant_with_the_same_reason_in_one_go() {
    let (mut db, path) = setup("container");
    let ids = tree(&mut db);
    let [e, f, s1, s2, a1, a2, a3, b1] = ids.as_slice() else { panic!() };
    assert_eq!(get(&db, a1).status, "done");
    assert_eq!(get(&db, a2).status, "in_progress");

    let r = db.cancel(f, Some("rev-1"), "the feature is dropped").unwrap();
    assert_eq!(r.task.status, "cancelled");
    let mut got = r.cancelled.clone();
    got.sort();
    let mut want = vec![f.clone(), a2.clone(), a3.clone(), b1.clone()];
    want.sort();
    assert_eq!(got, want, "the feature and the work items below it that were not done");

    assert_eq!(get(&db, a1).status, "done", "done work stays done");
    for x in [a2, a3, b1] {
        let t = get(&db, x);
        assert_eq!(t.status, "cancelled", "{x}");
        assert_eq!(t.cancel_reason.as_deref(), Some("the feature is dropped"), "{x}");
        let last = events(&db, x).into_iter().last().unwrap();
        assert_eq!((last.0.as_str(), last.1.as_deref()), ("cancelled", Some("rev-1")), "{x}");
    }
    assert_eq!(get(&db, f).status, "cancelled");
    assert_eq!(get(&db, f).cancel_reason.as_deref(), Some("the feature is dropped"));
    // the holder of a2 was told
    assert_eq!(db.hold_state("dev-2", a2).unwrap(), HoldState::Ended(HoldEnd::Cancelled));
    // what is above and beside is untouched by the command (the epic is computed from what remains)
    assert_ne!(get(&db, e).status, "cancelled");
    let _ = (s1, s2);
    cleanup(&path);
}

#[test]
fn a_container_that_is_done_cannot_be_cancelled() {
    let (mut db, path) = setup("done-container");
    let e = db.create_task(container("epic", "E", None)).unwrap();
    let f = db.create_task(container("feature", "F", Some(&e.id))).unwrap();
    let s = db.create_task(container("story", "S", Some(&f.id))).unwrap();
    db.create_task(under("task", "t", &s.id, Some(1.0))).unwrap();
    finish(&mut db, "dev-1");
    assert_eq!(get(&db, &s.id).status, "done");
    let err = db.cancel(&s.id, None, "x").unwrap_err();
    assert!(matches!(err, DbError::Conflict(ref m) if m.contains("done")), "{err}");
    cleanup(&path);
}

// ---------- points and rollup ----------

#[test]
fn cancelled_items_are_left_out_of_points_and_never_count_as_done() {
    let (mut db, path) = setup("points");
    let ids = tree(&mut db);
    let [e, f, s1, s2, _a1, a2, a3, b1] = ids.as_slice() else { panic!() };
    // before: a1 done 2, a2 3, a3 5; b1 has no points
    assert_eq!(progress(&get(&db, s1)), (2.0, 10.0, 0));
    assert_eq!(progress(&get(&db, s2)), (0.0, 0.0, 1));
    db.cancel(a3, None, "x").unwrap();
    assert_eq!(progress(&get(&db, s1)), (2.0, 5.0, 0), "total points lose the cancelled item");
    db.cancel(b1, None, "x").unwrap();
    assert_eq!(progress(&get(&db, s2)), (0.0, 0.0, 0), "also the unpointed count");
    assert_eq!(progress(&get(&db, f)), (2.0, 5.0, 0));
    assert_eq!(progress(&get(&db, e)), (2.0, 5.0, 0));
    db.cancel(a2, None, "x").unwrap();
    assert_eq!(progress(&get(&db, s1)), (2.0, 2.0, 0));
    cleanup(&path);
}

#[test]
fn a_container_whose_remaining_children_are_all_done_is_done() {
    let (mut db, path) = setup("remaining-done");
    let ids = tree(&mut db);
    let [_e, _f, s1, _s2, _a1, a2, a3, _b1] = ids.as_slice() else { panic!() };
    assert_eq!(get(&db, s1).status, "in_progress");
    db.cancel(a2, None, "x").unwrap();
    db.cancel(a3, None, "x").unwrap();
    let s = get(&db, s1);
    assert_eq!(s.status, "done", "a1 is done and the rest was cancelled");
    assert_eq!(progress(&s), (2.0, 2.0, 0));
    assert!(!s.span.as_ref().unwrap().open, "its span ends with the last finish");
    cleanup(&path);
}

#[test]
fn a_container_with_only_cancelled_children_shows_cancelled_and_one_with_work_left_does_not() {
    let (mut db, path) = setup("some-left");
    let ids = tree(&mut db);
    let [_e, _f, _s1, s2, _a1, _a2, _a3, b1] = ids.as_slice() else { panic!() };
    db.cancel(b1, None, "x").unwrap();
    // S2 had only b1: nothing remains below it
    assert_eq!(get(&db, s2).status, "cancelled");
    // S1 still has work that is not done
    assert_ne!(get(&db, &ids[2]).status, "cancelled");
    cleanup(&path);
}

#[test]
fn the_status_filter_finds_cancelled_items() {
    let (mut db, path) = setup("filter");
    let t = db.create_task(work("A", None)).unwrap();
    db.create_task(work("B", None)).unwrap();
    db.cancel(&t.id, None, "x").unwrap();
    let list = db.list_tasks(Some("p1"), Some("cancelled")).unwrap();
    assert_eq!(list.iter().map(|t| t.id.clone()).collect::<Vec<_>>(), vec![t.id.clone()]);
    assert!(list[0].cancelled_at.is_some());
    cleanup(&path);
}

#[test]
fn the_queue_time_of_an_item_nobody_picked_stops_at_the_cancel() {
    let (mut db, path) = setup("wait");
    let t = db.create_task(work("A", None)).unwrap();
    db.cancel(&t.id, None, "x").unwrap();
    // No real-time margin: the times of the history are fixed values far in the past (created, then
    // cancelled exactly two minutes later). Whatever the load, the queue time is those 120 s and
    // nothing else; had it run to "now" it would be months.
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "UPDATE tasks SET created_at = '2026-01-01T00:00:00.000Z' WHERE num = 1;
             UPDATE task_events SET at = '2026-01-01T00:02:00.000Z' WHERE task_num = 1 AND kind = 'cancelled';",
        )
        .unwrap();
    assert_eq!(get(&db, &t.id).wait_seconds, Some(120), "created_at to the cancel, exactly");
    assert_eq!(db.list_tasks(None, None).unwrap()[0].wait_seconds, Some(120), "list agrees");
    cleanup(&path);
}

// ---------- the API ----------

const TOKEN: &str = "test-token";

fn app() -> axum::Router {
    let db = Db::open(":memory:").unwrap();
    router(AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent"), Duration::from_millis(200)))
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

async fn create(app: &axum::Router, body: Value) -> Value {
    let (s, v) = call(app, Method::POST, "/api/tasks", Some(body)).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    v
}

#[tokio::test]
async fn the_api_cancels_with_a_reason_and_answers_with_the_item_and_everything_cancelled() {
    let app = app();
    let epic = create(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "E", "kind": "epic"})).await;
    let task = create(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "assignee_role": "dev", "points": 2.0})).await;
    let eid = epic["id"].as_str().unwrap();
    let tid = task["id"].as_str().unwrap();

    let (s, v) = call(&app, Method::POST, &format!("/api/tasks/{tid}/cancel"), Some(json!({"reason": "  "}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, _) = call(&app, Method::POST, &format!("/api/tasks/{tid}/cancel"), Some(json!({}))).await;
    assert!(s.is_client_error(), "the reason is required");

    let (s, v) = call(&app, Method::POST, &format!("/api/tasks/{tid}/cancel"), Some(json!({"reason": "not needed"}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["task"]["status"], "cancelled");
    assert_eq!(v["task"]["cancel_reason"], "not needed");
    assert_eq!(v["cancelled"], json!([tid]));

    let (s, v) = call(&app, Method::POST, &format!("/api/tasks/{tid}/cancel"), Some(json!({"reason": "again"}))).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    let (s, _) = call(&app, Method::POST, "/api/tasks/T-99/cancel", Some(json!({"reason": "x"}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // the epic has nothing below it that is not done: it is a container with no work left
    let (s, v) = call(&app, Method::POST, &format!("/api/tasks/{eid}/cancel"), Some(json!({"reason": "drop"}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["task"]["status"], "cancelled");

    // the same item through the read API and the read-only UI API
    let (_, shown) = call(&app, Method::GET, &format!("/api/tasks/{tid}"), None).await;
    assert_eq!(shown["task"]["status"], "cancelled");
    assert_eq!(shown["events"].as_array().unwrap().last().unwrap()["kind"], "cancelled");
    let (_, ui) = call(&app, Method::GET, "/ui/api/tasks", None).await;
    assert!(ui.as_array().unwrap().iter().any(|t| t["id"] == tid && t["status"] == "cancelled"));
}

#[tokio::test]
async fn the_overview_leaves_cancelled_items_out_of_the_points() {
    let app = app();
    let a = create(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "assignee_role": "dev", "points": 2.0})).await;
    create(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "B", "assignee_role": "dev", "points": 3.0})).await;
    create(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "C", "assignee_role": "dev"})).await;
    let (_, before) = call(&app, Method::GET, "/ui/api/overview", None).await;
    assert_eq!(before["totals"]["total_points"], 5.0);
    assert_eq!(before["totals"]["unpointed"], 1);
    let aid = a["id"].as_str().unwrap();
    call(&app, Method::POST, &format!("/api/tasks/{aid}/cancel"), Some(json!({"reason": "x"}))).await;
    let (_, after) = call(&app, Method::GET, "/ui/api/overview", None).await;
    assert_eq!(after["totals"]["total_points"], 3.0);
    assert_eq!(after["totals"]["done_points"], 0.0);
    assert_eq!(after["by_status"]["cancelled"], 1);
}

// ---------- a database from before this feature ----------

#[test]
fn a_database_from_before_still_works_and_needs_no_migration() {
    let path = tmp_path("old");
    {
        let mut db = Db::open(&path.to_string_lossy()).unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        db.create_task(work("old item", Some(1.0))).unwrap();
        db.create_task(work("old item 2", Some(2.0))).unwrap();
    }
    let version_before: i64 =
        Connection::open(&path).unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    let r = db.cancel("T-1", None, "old").unwrap();
    assert_eq!(r.task.status, "cancelled");
    assert_eq!(get(&db, "T-2").status, "todo", "other rows are intact");
    drop(db);
    let version_after: i64 =
        Connection::open(&path).unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    assert_eq!(version_after, version_before, "no schema change: the status is plain text");
    cleanup(&path);
}
