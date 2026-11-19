//! T-22: the timing data a Gantt chart needs, derived from the history: `first_started_at`,
//! `finished_at`, `review_rounds`, `wait_seconds` on work items and `span` on containers.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use drtasks_server::app::{router, AppState};
use drtasks_server::db::Db;
use drtasks_types::{NewTask, Task};
use rusqlite::Connection;
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

fn work(title: &str, kind: &str, parent: Option<&str>) -> NewTask {
    NewTask { ready: true, owner_role: Some("architect".into()),
        project: "p1".into(),
        title: title.into(),
        assignee_role: "dev".into(),
        points: Some(1.0),
        kind: Some(kind.into()),
        parent: parent.map(String::from),
        ..Default::default()
    }
}

fn container(kind: &str, parent: Option<&str>) -> NewTask {
    NewTask { ready: true, owner_role: Some("architect".into()),
        project: "p1".into(),
        title: kind.into(),
        kind: Some(kind.into()),
        parent: parent.map(String::from),
        ..Default::default()
    }
}

fn tmp_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("drtasks-timeline-{tag}-{}-{nanos}.db", std::process::id()))
}

fn cleanup(path: &PathBuf) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

/// A file database (so a test can age timestamps through a second connection) with dev-1..dev-3.
fn setup(tag: &str) -> (Db, PathBuf) {
    let path = tmp_path(tag);
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    for n in ["dev-1", "dev-2", "dev-3"] {
        db.register(Some(n), "p1", "dev").unwrap();
    }
    (db, path)
}

fn task(db: &Db, id: &str) -> Task {
    db.get_task(id).unwrap().0
}

fn event_at(db: &Db, id: &str, kind: &str) -> Vec<String> {
    db.get_task(id).unwrap().1.into_iter().filter(|e| e.kind == kind).map(|e| e.at).collect()
}

/// `who` picks the next item, confirms it, finishes it.
fn implement(db: &mut Db, who: &str, id: &str) {
    assert_eq!(db.claim_for(who).unwrap().map(|t| t.id).as_deref(), Some(id));
    db.start(id, who, "master", "/w").unwrap();
    db.complete(id, who, "done").unwrap();
}

fn set_created(path: &PathBuf, id: &str, sql_modifier: &str) {
    // created_at = (the first assignment, else now) shifted by the modifier, e.g. '-90 seconds'
    let num: i64 = id.trim_start_matches("T-").parse().unwrap();
    Connection::open(path)
        .unwrap()
        .execute(
            "UPDATE tasks SET created_at = strftime('%Y-%m-%dT%H:%M:%fZ', \
               COALESCE((SELECT MIN(at) FROM task_events WHERE task_num = tasks.num AND kind = 'assigned'), 'now'), ?1) \
             WHERE num = ?2",
            rusqlite::params![sql_modifier, num],
        )
        .unwrap();
}

/// Seconds from `created_at` to now, by the clock the queue time itself uses.
fn age_seconds(path: &PathBuf, id: &str) -> f64 {
    let num: i64 = id.trim_start_matches("T-").parse().unwrap();
    Connection::open(path)
        .unwrap()
        .query_row(
            "SELECT (julianday(strftime('%Y-%m-%dT%H:%M:%fZ','now')) - julianday(created_at)) * 86400.0 FROM tasks WHERE num = ?1",
            rusqlite::params![num],
            |r| r.get(0),
        )
        .unwrap()
}

fn set_status(path: &PathBuf, id: &str, status: &str) {
    let num: i64 = id.trim_start_matches("T-").parse().unwrap();
    Connection::open(path)
        .unwrap()
        .execute("UPDATE tasks SET status = ?1 WHERE num = ?2", rusqlite::params![status, num])
        .unwrap();
}

// ---------- work items ----------

#[test]
fn first_started_at_is_the_first_assignment_and_survives_a_rejection_and_re_pick() {
    let (mut db, path) = setup("first");
    let a = db.create_task(work("A", "task", None)).unwrap().id;
    assert_eq!(task(&db, &a).first_started_at, None, "never picked");
    assert_eq!(db.claim_for("dev-1").unwrap().unwrap().first_started_at.is_some(), true, "a picked item carries it at once");
    let first = task(&db, &a).first_started_at.expect("picked");
    assert_eq!(event_at(&db, &a, "assigned"), [first.clone()], "it is the time of the assigned event");
    db.start(&a, "dev-1", "m", "/w").unwrap();
    db.complete(&a, "dev-1", "x").unwrap();
    std::thread::sleep(Duration::from_millis(15));
    db.reject(&a, "redo").unwrap();
    // picked again (after a rejection the implementer gets it back)
    assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, a);
    assert_eq!(event_at(&db, &a, "assigned").len(), 2, "two assignments in the history");
    assert_eq!(task(&db, &a).first_started_at.as_deref(), Some(first.as_str()), "the first one still counts");
    // a release and a pick by somebody else does not move it either
    db.release(&a, "dev-1").unwrap();
    assert_eq!(db.claim_for("dev-2").unwrap().unwrap().id, a);
    assert_eq!(task(&db, &a).first_started_at.as_deref(), Some(first.as_str()));
    assert_eq!(db.list_tasks(None, None).unwrap()[0].first_started_at.as_deref(), Some(first.as_str()), "list agrees");
    cleanup(&path);
}

#[test]
fn finished_at_appears_on_approve_and_disappears_when_the_item_leaves_done() {
    let (mut db, path) = setup("finished");
    let a = db.create_task(work("A", "task", None)).unwrap().id;
    assert_eq!(task(&db, &a).finished_at, None);
    implement(&mut db, "dev-1", &a);
    assert_eq!(task(&db, &a).finished_at, None, "in review is not finished");
    db.approve(&a, Some("ok")).unwrap();
    let t = task(&db, &a);
    assert_eq!(t.status, "done");
    assert_eq!(t.finished_at.as_deref(), event_at(&db, &a, "approved").last().map(String::as_str), "the time of the approved event");
    assert_eq!(db.list_tasks(None, None).unwrap()[0].finished_at, t.finished_at, "list agrees");
    // the item is reopened (here by hand: nothing in the API reopens a done item yet)
    set_status(&path, &a, "in_review");
    assert_eq!(task(&db, &a).finished_at, None, "not done: no finish time");
    set_status(&path, &a, "done");
    assert_eq!(task(&db, &a).finished_at, t.finished_at, "done again: the approve event is the finish");
    // a rejected item that was approved earlier in the history is not finished either
    let b = db.create_task(work("B", "task", None)).unwrap().id;
    implement(&mut db, "dev-1", &b);
    db.reject(&b, "no").unwrap();
    assert_eq!(task(&db, &b).finished_at, None);
    cleanup(&path);
}

#[test]
fn review_rounds_counts_the_rejections() {
    let (mut db, path) = setup("rounds");
    let a = db.create_task(work("A", "task", None)).unwrap().id;
    assert_eq!(task(&db, &a).review_rounds, 0);
    implement(&mut db, "dev-1", &a);
    assert_eq!(task(&db, &a).review_rounds, 0, "in review for the first time");
    db.reject(&a, "one").unwrap();
    assert_eq!(task(&db, &a).review_rounds, 1);
    implement(&mut db, "dev-1", &a);
    db.reject(&a, "two").unwrap();
    assert_eq!(task(&db, &a).review_rounds, 2);
    implement(&mut db, "dev-1", &a);
    db.approve(&a, None).unwrap();
    let t = task(&db, &a);
    assert_eq!(t.review_rounds, 2, "approving does not add a round");
    assert_eq!(db.list_tasks(None, None).unwrap()[0].review_rounds, 2);
    cleanup(&path);
}

#[test]
fn wait_seconds_runs_to_now_while_unpicked_and_stops_at_the_first_pick() {
    let (mut db, path) = setup("wait");
    let a = db.create_task(work("A", "task", None)).unwrap().id;
    // unpicked: from created_at to now; age the creation time by two minutes
    set_created(&path, &a, "-120 seconds");
    // (the helper counts from the first assignment, else from now)
    // No fixed window around 120 s: the age is measured by the same SQLite clock just before and just
    // after the read, and the queue time (rounded) has to lie between the two, however long the
    // read took.
    let before = age_seconds(&path, &a);
    let w = task(&db, &a).wait_seconds.expect("an unpicked item has a wait");
    let after = age_seconds(&path, &a);
    assert!(before >= 119.9, "the item was aged two minutes: {before}");
    assert!((before.round() as i64..=after.round() as i64).contains(&w), "{w} s is not between {before} and {after}");
    std::thread::sleep(Duration::from_millis(1100));
    let w2 = task(&db, &a).wait_seconds.unwrap();
    assert!(w2 >= w + 1, "it keeps growing while unpicked: {w} then {w2}");
    // picked: from created_at to the first assignment, fixed from then on
    assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, a);
    set_created(&path, &a, "-90 seconds"); // created 90 s before the pick
    let picked = task(&db, &a).wait_seconds.unwrap();
    assert_eq!(picked, 90, "created_at to the first assignment");
    std::thread::sleep(Duration::from_millis(1100));
    assert_eq!(task(&db, &a).wait_seconds, Some(90), "it no longer grows");
    assert_eq!(db.list_tasks(None, None).unwrap()[0].wait_seconds, Some(90), "list agrees");
    // a re-pick after a rejection does not change it
    db.start(&a, "dev-1", "m", "/w").unwrap();
    db.complete(&a, "dev-1", "x").unwrap();
    db.reject(&a, "no").unwrap();
    assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, a);
    assert_eq!(task(&db, &a).wait_seconds, Some(90));
    cleanup(&path);
}

// ---------- containers ----------

#[test]
fn a_container_has_a_span_from_its_work_items_and_work_items_have_none() {
    let (mut db, path) = setup("span");
    let e = db.create_task(container("epic", None)).unwrap().id;
    let f = db.create_task(container("feature", Some(&e))).unwrap().id;
    let s1 = db.create_task(container("story", Some(&f))).unwrap().id;
    let s2 = db.create_task(container("story", Some(&f))).unwrap().id;
    let empty = db.create_task(container("story", Some(&f))).unwrap().id;
    let a = db.create_task(work("A", "task", Some(&s1))).unwrap().id;
    let b = db.create_task(work("B", "bug", Some(&s1))).unwrap().id;
    let c = db.create_task(work("C", "task", Some(&s2))).unwrap().id;

    // nothing started: no start, no end, open
    for id in [&e, &f, &s1, &s2, &empty] {
        let sp = task(&db, id).span.unwrap_or_else(|| panic!("{id} is a container and has a span"));
        assert_eq!((sp.start.clone(), sp.end.clone(), sp.open), (None, None, true), "{id} before anything starts");
    }
    // work items carry no span, containers carry no item timestamps
    assert!(task(&db, &a).span.is_none());
    let t = task(&db, &e);
    assert_eq!((t.first_started_at, t.finished_at, t.wait_seconds, t.review_rounds), (None, None, None, 0));

    // A is picked first, then B, then C
    assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, a);
    std::thread::sleep(Duration::from_millis(15));
    assert_eq!(db.claim_for("dev-2").unwrap().unwrap().id, b);
    std::thread::sleep(Duration::from_millis(15));
    assert_eq!(db.claim_for("dev-3").unwrap().unwrap().id, c);
    let started_a = task(&db, &a).first_started_at.unwrap();
    for id in [&e, &f, &s1] {
        let sp = task(&db, id).span.unwrap();
        assert_eq!(sp.start.as_deref(), Some(started_a.as_str()), "{id}: the earliest start below it");
        assert_eq!((sp.end.clone(), sp.open), (None, true), "{id}: open");
    }
    let started_c = task(&db, &c).first_started_at.unwrap();
    assert_eq!(task(&db, &s2).span.unwrap().start.as_deref(), Some(started_c.as_str()));
    let sp = task(&db, &empty).span.unwrap();
    assert_eq!((sp.start, sp.end, sp.open), (None, None, true), "an empty container never starts");

    // finish B first, then A, then C: the end is the latest finish, only once everything is done
    for (who, id) in [("dev-2", &b), ("dev-1", &a)] {
        db.start(id, who, "m", "/w").unwrap();
        db.complete(id, who, "x").unwrap();
        std::thread::sleep(Duration::from_millis(15));
        db.approve(id, None).unwrap();
        std::thread::sleep(Duration::from_millis(15));
    }
    let sp = task(&db, &s1).span.unwrap();
    assert_eq!(sp.start.as_deref(), Some(started_a.as_str()));
    assert_eq!(sp.end, task(&db, &a).finished_at, "story 1 is done: its end is the later of its two finishes (A after B)");
    assert!(!sp.open);
    let sp = task(&db, &f).span.unwrap();
    assert_eq!((sp.end.clone(), sp.open), (None, true), "the feature still has C running (and an empty story)");
    db.start(&c, "dev-3", "m", "/w").unwrap();
    db.complete(&c, "dev-3", "x").unwrap();
    db.approve(&c, None).unwrap();
    let last = task(&db, &c).finished_at.unwrap();
    for id in [&e, &f, &s2] {
        let sp = task(&db, id).span.unwrap();
        assert_eq!(sp.start.as_deref(), Some(if *id == s2 { started_c.as_str() } else { started_a.as_str() }), "{id}");
        assert_eq!((sp.end.as_deref(), sp.open), (Some(last.as_str()), false), "{id}: everything below is done");
    }
    // the empty story is still open and unstarted; it does not hold the others back (it has no work items)
    let sp = task(&db, &empty).span.unwrap();
    assert_eq!((sp.start, sp.end, sp.open), (None, None, true));
    // list carries the same spans
    let listed = db.list_tasks(None, None).unwrap();
    let in_list = listed.iter().find(|t| t.id == e).unwrap();
    assert_eq!(in_list.span, task(&db, &e).span);
    assert!(listed.iter().find(|t| t.id == a).unwrap().span.is_none());
    cleanup(&path);
}

#[test]
fn a_container_with_a_reopened_item_is_open_again() {
    let (mut db, path) = setup("reopen");
    let s = db.create_task(container("story", None)).unwrap().id;
    let a = db.create_task(work("A", "task", Some(&s))).unwrap().id;
    implement(&mut db, "dev-1", &a);
    db.approve(&a, None).unwrap();
    assert!(!task(&db, &s).span.unwrap().open);
    set_status(&path, &a, "in_review");
    let sp = task(&db, &s).span.unwrap();
    assert_eq!((sp.end, sp.open), (None, true));
    assert!(sp.start.is_some(), "it did start");
    cleanup(&path);
}

// ---------- the API ----------

const TOKEN: &str = "test-token";

async fn http_get(app: &axum::Router, uri: &str, token: bool) -> (StatusCode, Value) {
    let mut req = Request::builder().uri(uri);
    if token {
        req = req.header("authorization", format!("Bearer {TOKEN}"));
    }
    let resp = common::within(app.clone().oneshot(req.body(Body::empty()).unwrap())).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn the_fields_are_in_the_token_api_and_the_ui_api() {
    let (mut db, path) = setup("http");
    let s = db.create_task(container("story", None)).unwrap().id;
    let a = db.create_task(work("A", "task", Some(&s))).unwrap().id;
    let _unpicked = db.create_task(work("B", "task", Some(&s))).unwrap().id;
    implement(&mut db, "dev-1", &a);
    db.reject(&a, "again").unwrap();
    let state = AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent"), Duration::from_millis(100));
    let app = router(state);

    for (uri, token) in [("/api/tasks", true), ("/ui/api/tasks", false)] {
        let (st, v) = http_get(&app, uri, token).await;
        assert_eq!(st, StatusCode::OK, "{uri}");
        let items = v.as_array().unwrap();
        let by = |id: &str| items.iter().find(|t| t["id"] == id).unwrap().clone();
        let a = by("T-2");
        assert!(a["first_started_at"].is_string(), "{uri}: {a}");
        assert_eq!(a["finished_at"], Value::Null, "{uri}");
        assert_eq!(a["review_rounds"], 1, "{uri}");
        assert!(a["wait_seconds"].is_i64() || a["wait_seconds"].is_u64(), "{uri}: whole seconds: {a}");
        assert_eq!(a["span"], Value::Null, "{uri}");
        let b = by("T-3");
        assert_eq!((b["first_started_at"].clone(), b["review_rounds"].clone()), (Value::Null, serde_json::json!(0)), "{uri}");
        assert!(b["wait_seconds"].is_number(), "{uri}: an unpicked item has a wait to now");
        let s = by("T-1");
        assert_eq!(s["span"]["start"], a["first_started_at"], "{uri}");
        assert_eq!((s["span"]["end"].clone(), s["span"]["open"].clone()), (Value::Null, serde_json::json!(true)), "{uri}");
        assert_eq!(s["wait_seconds"], Value::Null, "{uri}: a container has no wait");
    }
    for (uri, token) in [("/api/tasks/T-2", true), ("/ui/api/tasks/T-2", false), ("/api/tasks/T-1", true)] {
        let (st, v) = http_get(&app, uri, token).await;
        assert_eq!(st, StatusCode::OK, "{uri}");
        let t = &v["task"];
        assert!(t.get("first_started_at").is_some() && t.get("finished_at").is_some(), "{uri}: {t}");
        assert!(t.get("review_rounds").is_some() && t.get("wait_seconds").is_some() && t.get("span").is_some(), "{uri}: {t}");
    }
    // `review_rounds` is the number of `rejected` events, in the token API and in the UI API alike
    for (uri, token) in [("/api/tasks/T-2", true), ("/ui/api/tasks/T-2", false)] {
        let (st, v) = http_get(&app, uri, token).await;
        assert_eq!(st, StatusCode::OK, "{uri}");
        let rejected = v["events"].as_array().unwrap().iter().filter(|e| e["kind"] == "rejected").count();
        assert_eq!(rejected, 1, "{uri}: the item was rejected once");
        assert_eq!(v["task"]["review_rounds"], rejected, "{uri}: review_rounds equals the number of rejected events");
    }
    // the UI board used to ask a separate route for it (T-16, T-22); the number is in the task now
    // (T-26 removed the route)
    let (st, _) = http_get(&app, "/ui/api/review-rounds", false).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    cleanup(&path);
}

#[test]
fn old_clients_ignore_the_fields_and_new_clients_read_old_answers() {
    let (mut db, path) = setup("serde");
    let s = db.create_task(container("story", None)).unwrap().id;
    let a = db.create_task(work("A", "task", Some(&s))).unwrap().id;
    implement(&mut db, "dev-1", &a);
    let json = serde_json::to_value(task(&db, &a)).unwrap();
    // an old answer, without any of the new keys, still deserialises into the new type
    let mut old = json.clone();
    for k in ["first_started_at", "finished_at", "review_rounds", "wait_seconds", "span"] {
        old.as_object_mut().unwrap().remove(k).unwrap_or_else(|| panic!("the answer has `{k}`"));
    }
    let t: Task = serde_json::from_value(old).unwrap();
    assert_eq!((t.first_started_at, t.finished_at, t.review_rounds, t.wait_seconds, t.span), (None, None, 0, None, None));
    // and a container answer
    let mut oldc = serde_json::to_value(task(&db, &s)).unwrap();
    oldc.as_object_mut().unwrap().remove("span");
    assert!(serde_json::from_value::<Task>(oldc).unwrap().span.is_none());
    cleanup(&path);
}

#[test]
fn no_migration_was_needed() {
    let (db, path) = setup("nomig");
    drop(db);
    let version: i64 = Connection::open(&path).unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    // T-22 added no column and no migration: the schema is still the one of T-19 (migration 8) plus
    // the notes table (migration 9, T-32), the search index (migration 10, T-40) and the issue link
    // (migration 11, T-42) the attachments (migration 12, T-51) and the work segments (migration 13, T-56), and the derived fields below are not columns
    assert_eq!(version, 19);
    let cols: Vec<String> = Connection::open(&path)
        .unwrap()
        .prepare("SELECT name FROM pragma_table_info('tasks')")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for c in ["first_started_at", "finished_at", "review_rounds", "wait_seconds", "span"] {
        assert!(!cols.contains(&c.to_string()), "{c} is derived, not stored");
    }
    cleanup(&path);
}
