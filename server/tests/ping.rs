//! T-19: picking means `in_progress` (reviews: `reviewing`); `stalled` only after a ping that the
//! agent did not answer. Everything runs on a controllable clock: no test sleeps for minutes.

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use drtasks_server::app::{router, AppState};
use drtasks_server::db::{Db, DbError};
use drtasks_server::settings::PingSettings;
use drtasks_types::NewTask;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

const AFTER: f64 = 3600.0;
const TIMEOUT: f64 = 600.0;

fn work(title: &str, reviewer_role: Option<&str>) -> NewTask {
    NewTask { ready: true, owner_role: Some("architect".into()),
        project: "p1".into(),
        title: title.into(),
        assignee_role: "dev".into(),
        points: Some(1.0),
        reviewer_role: reviewer_role.map(String::from),
        ..Default::default()
    }
}

/// An in-memory database with dev-1, dev-2 (role dev) and rev-1 (role reviewer) in p1.
fn setup() -> Db {
    let mut db = Db::open(":memory:").unwrap();
    for (name, role) in [("dev-1", "dev"), ("dev-2", "dev"), ("rev-1", "reviewer")] {
        db.register(Some(name), "p1", role).unwrap();
    }
    db
}

fn tmp_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("drtasks-ping-{tag}-{}-{nanos}.db", std::process::id()))
}

fn cleanup(path: &PathBuf) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

fn claim(db: &mut Db, who: &str) -> Option<String> {
    db.claim_for(who).unwrap().map(|t| t.id)
}

fn status(db: &Db, id: &str) -> String {
    db.get_task(id).unwrap().0.status
}

fn kinds(db: &Db, id: &str) -> Vec<String> {
    db.get_task(id).unwrap().1.into_iter().map(|e| e.kind).collect()
}

/// dev-1 picked the next task and confirmed it with the person.
fn start_work(db: &mut Db, id: &str) {
    assert_eq!(claim(db, "dev-1").as_deref(), Some(id));
    db.start(id, "dev-1", "master", "/w").unwrap();
}

fn pings(db: &mut Db) -> Vec<(String, String)> {
    db.send_due_pings().unwrap().into_iter().map(|p| (p.task, p.holder)).collect()
}

fn ping_events(db: &Db, id: &str) -> usize {
    kinds(db, id).iter().filter(|k| *k == "ping").count()
}

// ---------- 1. picking means in_progress ----------

#[test]
fn a_picked_item_is_in_progress_at_once_and_start_only_records_the_confirmation() {
    let mut db = setup();
    let a = db.create_task(work("A", None)).unwrap().id;
    let picked = db.claim_for("dev-1").unwrap().unwrap();
    assert_eq!(picked.status, "in_progress", "never awaiting_confirmation");
    assert!(!picked.confirmed);
    assert_eq!(picked.holder.as_deref(), Some("dev-1"));
    assert_eq!(status(&db, &a), "in_progress");
    assert_eq!(db.list_tasks(None, None).unwrap()[0].status, "in_progress");

    let started = db.start(&a, "dev-1", "feature-x", "/w/x").unwrap();
    assert_eq!(started.status, "in_progress", "start does not change the status");
    assert!(started.confirmed);
    assert_eq!((started.branch.as_deref(), started.folder.as_deref()), (Some("feature-x"), Some("/w/x")));
    assert_eq!(kinds(&db, &a), ["created", "assigned", "started"]);
    // the person's confirmation can be recorded again (a different branch, after a resume)
    let again = db.start(&a, "dev-1", "other", "/w/y").unwrap();
    assert_eq!((again.status.as_str(), again.branch.as_deref()), ("in_progress", Some("other")));
    // somebody else cannot confirm it
    assert!(matches!(db.start(&a, "dev-2", "x", "/x"), Err(DbError::Conflict(_))));
    // an item that is not held cannot be started
    let b = db.create_task(work("B", None)).unwrap().id;
    assert!(matches!(db.start(&b, "dev-1", "x", "/x"), Err(DbError::Conflict(_))));
}

#[test]
fn a_picked_review_is_reviewing_at_once_and_review_start_only_records_the_confirmation() {
    let mut db = setup();
    let a = db.create_task(work("A", Some("reviewer"))).unwrap().id;
    start_work(&mut db, &a);
    db.complete(&a, "dev-1", "done").unwrap();
    assert_eq!(status(&db, &a), "in_review");

    let picked = db.claim_for("rev-1").unwrap().unwrap();
    assert_eq!(picked.status, "reviewing", "never awaiting_review_confirmation");
    assert!(!picked.confirmed);
    assert_eq!(picked.reviewer.as_deref(), Some("rev-1"));
    let started = db.review_start(&a, "rev-1", "review-branch", "/r").unwrap();
    assert_eq!(started.status, "reviewing");
    assert!(started.confirmed);
    assert_eq!(
        (started.review_branch.as_deref(), started.review_folder.as_deref()),
        (Some("review-branch"), Some("/r"))
    );
    assert_eq!(kinds(&db, &a).last().map(String::as_str), Some("review_started"));
    // the reviewer decides as before
    assert_eq!(db.approve_as(&a, Some("rev-1"), Some("ok")).unwrap().status, "done");
}

#[test]
fn release_and_release_review_work_before_the_confirmation() {
    let mut db = setup();
    let a = db.create_task(work("A", Some("reviewer"))).unwrap().id;
    assert_eq!(claim(&mut db, "dev-1").as_deref(), Some(a.as_str()));
    let released = db.release(&a, "dev-1").unwrap();
    assert_eq!((released.status.as_str(), released.holder.clone(), released.confirmed), ("todo", None, false));
    // another session can take it
    assert_eq!(claim(&mut db, "dev-2").as_deref(), Some(a.as_str()));
    db.start(&a, "dev-2", "m", "/w").unwrap();
    db.complete(&a, "dev-2", "done").unwrap();
    // a review that was only picked goes back to the queue, and the next pick is unconfirmed again
    assert_eq!(claim(&mut db, "rev-1").as_deref(), Some(a.as_str()));
    assert_eq!(db.release_review(&a, "rev-1").unwrap().status, "in_review");
    let again = db.claim_for("rev-1").unwrap().unwrap();
    assert_eq!((again.status.as_str(), again.confirmed), ("reviewing", false));
}

#[test]
fn an_unconfirmed_held_item_is_delivered_again_and_a_confirmed_one_is_a_continuation() {
    let mut db = setup();
    let a = db.create_task(work("A", Some("reviewer"))).unwrap().id;
    let _b = db.create_task(work("B", None)).unwrap().id;
    assert_eq!(claim(&mut db, "dev-1").as_deref(), Some(a.as_str()));
    // not confirmed: the same item again as a normal delivery, never the second one
    assert_eq!(claim(&mut db, "dev-1").as_deref(), Some(a.as_str()));
    assert_eq!(kinds(&db, &a), ["created", "assigned"], "a re-delivery is not a new assignment");
    assert_eq!(db.continuation_for("dev-1").unwrap(), None, "unconfirmed is re-delivered by claim");
    // confirmed: nothing new, the item is the continuation
    db.start(&a, "dev-1", "master", "/w").unwrap();
    assert_eq!(claim(&mut db, "dev-1"), None);
    let c = db.continuation_for("dev-1").unwrap().expect("confirmed and in progress");
    assert_eq!((c.id.as_str(), c.status.as_str()), (a.as_str(), "in_progress"));
    // the same for a review
    db.complete(&a, "dev-1", "done").unwrap();
    assert_eq!(claim(&mut db, "rev-1").as_deref(), Some(a.as_str()));
    assert_eq!(claim(&mut db, "rev-1").as_deref(), Some(a.as_str()), "unconfirmed review again");
    assert_eq!(db.continuation_for("rev-1").unwrap(), None);
    db.review_start(&a, "rev-1", "master", "/w").unwrap();
    assert_eq!(claim(&mut db, "rev-1"), None);
    assert_eq!(db.continuation_for("rev-1").unwrap().unwrap().status, "reviewing");
}

#[test]
fn an_unconfirmed_item_is_delivered_again_after_a_server_restart() {
    let path = tmp_path("restart");
    let p = path.to_string_lossy().to_string();
    let a;
    {
        let mut db = Db::open(&p).unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        a = db.create_task(work("A", None)).unwrap().id;
        assert_eq!(claim(&mut db, "dev-1").as_deref(), Some(a.as_str()));
    }
    {
        let mut db = Db::open(&p).unwrap(); // the restart
        let again = db.claim_for("dev-1").unwrap().expect("re-delivered");
        assert_eq!((again.id.as_str(), again.status.as_str(), again.confirmed), (a.as_str(), "in_progress", false));
        db.start(&a, "dev-1", "master", "/w").unwrap();
    }
    {
        let mut db = Db::open(&p).unwrap(); // another restart: now it is a continuation
        assert_eq!(claim(&mut db, "dev-1"), None);
        let c = db.continuation_for("dev-1").unwrap().unwrap();
        assert!(c.confirmed);
    }
    cleanup(&path);
}

#[test]
fn completing_does_not_need_the_confirmation_step() {
    // the confirmation is a step between the agent and the person; the server only records it
    let mut db = setup();
    let a = db.create_task(work("A", None)).unwrap().id;
    assert_eq!(claim(&mut db, "dev-1").as_deref(), Some(a.as_str()));
    assert_eq!(db.complete(&a, "dev-1", "done").unwrap().status, "in_review");
}

#[test]
fn the_old_status_names_are_accepted_as_filter_aliases() {
    let mut db = setup();
    let a = db.create_task(work("A", Some("reviewer"))).unwrap().id;
    let b = db.create_task(work("B", Some("reviewer"))).unwrap().id;
    assert_eq!(claim(&mut db, "dev-1").as_deref(), Some(a.as_str()));
    let ids = |db: &Db, s: &str| -> Vec<String> {
        db.list_tasks(None, Some(s)).unwrap().into_iter().map(|t| t.id).collect()
    };
    assert_eq!(ids(&db, "in_progress"), [a.clone()]);
    assert_eq!(ids(&db, "awaiting_confirmation"), [a.clone()], "old name = in_progress");
    assert!(ids(&db, "reviewing").is_empty());
    db.start(&a, "dev-1", "m", "/w").unwrap();
    db.complete(&a, "dev-1", "x").unwrap();
    assert_eq!(claim(&mut db, "rev-1").as_deref(), Some(a.as_str()));
    assert_eq!(ids(&db, "reviewing"), [a.clone()]);
    assert_eq!(ids(&db, "awaiting_review_confirmation"), [a.clone()], "old name = reviewing");
    assert_eq!(ids(&db, "todo"), [b]);
    // an unknown name is still just an empty answer
    assert!(ids(&db, "no_such_status").is_empty());
}

// ---------- migration from version 7 ----------

fn build_v7_file(path: &PathBuf) {
    let conn = Connection::open(path).unwrap();
    let now = "strftime('%Y-%m-%dT%H:%M:%fZ','now')";
    conn.execute_batch(&format!(
        "CREATE TABLE sessions (name TEXT PRIMARY KEY, project TEXT NOT NULL, role TEXT NOT NULL,
             last_seen TEXT NOT NULL, session_key TEXT, display_name TEXT);
         CREATE TABLE tasks (
             num INTEGER PRIMARY KEY AUTOINCREMENT, project TEXT NOT NULL, title TEXT NOT NULL,
             description TEXT NOT NULL, acceptance TEXT NOT NULL, assignee_role TEXT NOT NULL, points REAL,
             status TEXT NOT NULL, holder TEXT, worker TEXT, branch TEXT, folder TEXT,
             created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
             kind TEXT NOT NULL DEFAULT 'task', parent_num INTEGER REFERENCES tasks(num),
             agent TEXT, priority INTEGER NOT NULL DEFAULT 0,
             reviewer_role TEXT, reviewer_agent TEXT, reviewer TEXT, review_branch TEXT, review_folder TEXT,
             found_in INTEGER REFERENCES tasks(num), return_to TEXT
         );
         CREATE TABLE task_events (
             id INTEGER PRIMARY KEY AUTOINCREMENT, task_num INTEGER NOT NULL REFERENCES tasks(num),
             at TEXT NOT NULL, kind TEXT NOT NULL, session TEXT, text TEXT
         );
         CREATE TABLE task_tags (task_num INTEGER NOT NULL REFERENCES tasks(num), tag TEXT NOT NULL, PRIMARY KEY (task_num, tag));
         CREATE TABLE task_deps (task_num INTEGER NOT NULL REFERENCES tasks(num),
             depends_on_num INTEGER NOT NULL REFERENCES tasks(num), PRIMARY KEY (task_num, depends_on_num));
         INSERT INTO sessions (name, project, role, last_seen) VALUES
             ('dev-1','p1','dev',{now}), ('dev-2','p1','dev',{now}),
             ('rev-1','p1','reviewer',{now}), ('rev-2','p1','reviewer',{now});
         INSERT INTO tasks (num, project, title, description, acceptance, assignee_role, points, status,
                            holder, worker, branch, folder, reviewer_role, reviewer, review_branch, review_folder,
                            created_at, updated_at) VALUES
           (1,'p1','old waiting','','','dev',1.0,'awaiting_confirmation','dev-1','dev-1',NULL,NULL,'reviewer',NULL,NULL,NULL,{now},{now}),
           (2,'p1','old working','','','dev',1.0,'in_progress','dev-2','dev-2','master','/w','reviewer',NULL,NULL,NULL,{now},{now}),
           (3,'p1','old review waiting','','','dev',1.0,'awaiting_review_confirmation',NULL,'dev-2','master','/w','reviewer','rev-1',NULL,NULL,{now},{now}),
           (4,'p1','old reviewing','','','dev',1.0,'reviewing',NULL,'dev-2','master','/w','reviewer','rev-2','master','/r',{now},{now}),
           (5,'p1','old todo','','','dev',1.0,'todo',NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,{now},{now}),
           (6,'p1','old done','','','dev',1.0,'done',NULL,'dev-2','master','/w',NULL,NULL,NULL,NULL,{now},{now});
         INSERT INTO task_events (task_num, at, kind, session) VALUES
           (1,{now},'assigned','dev-1'), (2,{now},'started','dev-2'), (3,{now},'review_assigned','rev-1');"
    ))
    .unwrap();
    for sql in ["ALTER TABLE tasks DROP COLUMN owner_role", "ALTER TABLE tasks DROP COLUMN created_by", "ALTER TABLE sessions DROP COLUMN limited_until", "ALTER TABLE sessions DROP COLUMN limit_reported_at", "ALTER TABLE sessions DROP COLUMN codex_thread", "ALTER TABLE sessions DROP COLUMN codex_seen_at", "ALTER TABLE sessions DROP COLUMN account_id", "ALTER TABLE tasks DROP COLUMN acked_at", "ALTER TABLE tasks DROP COLUMN pin_wait_since", "ALTER TABLE tasks DROP COLUMN reviewer_required", "ALTER TABLE tasks DROP COLUMN reviewer_defaulted", "ALTER TABLE sessions DROP COLUMN model", "ALTER TABLE sessions DROP COLUMN model_updated_at", "ALTER TABLE sessions DROP COLUMN effort", "ALTER TABLE sessions DROP COLUMN effort_updated_at", "ALTER TABLE tasks DROP COLUMN blocked"] {
        let _ = conn.execute(sql, []); // migration 14 will add them again
    }
    conn.pragma_update(None, "user_version", 7).unwrap();
}

fn user_version(path: &PathBuf) -> i64 {
    Connection::open(path).unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap()
}

#[test]
fn a_version_7_file_with_awaiting_rows_is_migrated() {
    let path = tmp_path("v7");
    build_v7_file(&path);
    let p = path.to_string_lossy().to_string();
    {
        let mut db = Db::open(&p).unwrap();
        let t = |id: &str| db.get_task(id).unwrap().0;
        // the rows in the old awaiting states are working, not yet confirmed
        let (t1, t3) = (t("T-1"), t("T-3"));
        assert_eq!((t1.status.as_str(), t1.confirmed), ("in_progress", false));
        assert_eq!((t3.status.as_str(), t3.confirmed), ("reviewing", false));
        // rows that were already confirmed are confirmed
        let (t2, t4) = (t("T-2"), t("T-4"));
        assert_eq!((t2.status.as_str(), t2.confirmed), ("in_progress", true));
        assert_eq!((t4.status.as_str(), t4.confirmed), ("reviewing", true));
        assert_eq!((t("T-5").status.as_str(), t("T-6").status.as_str()), ("todo", "done"));
        // old status names still filter
        let ids = |s: &str| -> Vec<String> {
            db.list_tasks(None, Some(s)).unwrap().into_iter().map(|t| t.id).collect()
        };
        assert_eq!(ids("awaiting_confirmation"), ["T-1", "T-2"]);
        assert_eq!(ids("awaiting_review_confirmation"), ["T-3", "T-4"]);
        // the unconfirmed ones are delivered again, the confirmed ones are continuations
        assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, "T-1");
        assert_eq!(db.claim_for("rev-1").unwrap().unwrap().id, "T-3");
        assert_eq!(db.claim_for("dev-2").unwrap(), None);
        assert_eq!(db.continuation_for("dev-2").unwrap().unwrap().id, "T-2");
        assert_eq!(db.continuation_for("rev-2").unwrap().unwrap().id, "T-4");
        // ping timers start from the migration: nothing is due at once, everything after the interval
        assert!(pings(&mut db).is_empty());
        db.clock().advance(AFTER + 1.0);
        let mut due: Vec<String> = pings(&mut db).into_iter().map(|(task, _)| task).collect();
        due.sort();
        assert_eq!(due, ["T-1", "T-2", "T-3", "T-4"]);
    }
    assert_eq!(user_version(&path), 26);
    let conn = Connection::open(&path).unwrap();
    let old: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM tasks WHERE status IN ('awaiting_confirmation','awaiting_review_confirmation')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(old, 0, "no old status is left in the file");
    drop(conn);
    {
        // a second open changes nothing
        let db = Db::open(&p).unwrap();
        assert_eq!(db.get_task("T-1").unwrap().0.status, "in_progress");
        assert!(db.get_task("T-2").unwrap().0.confirmed);
    }
    assert_eq!(user_version(&path), 26);
    cleanup(&path);
}

// ---------- 2. the ping ----------

#[test]
fn no_ping_before_the_threshold_then_exactly_one() {
    let mut db = setup();
    let a = db.create_task(work("A", None)).unwrap().id;
    start_work(&mut db, &a);
    let clock = db.clock();
    clock.advance(AFTER - 1.0);
    assert!(pings(&mut db).is_empty(), "not yet");
    clock.advance(2.0);
    assert_eq!(pings(&mut db), [(a.clone(), "dev-1".to_string())]);
    assert!(pings(&mut db).is_empty(), "exactly one");
    assert_eq!(ping_events(&db, &a), 1);
    assert_eq!(status(&db, &a), "in_progress", "a ping alone is not stalled");
    // other states are never pinged
    let b = db.create_task(work("B", None)).unwrap().id;
    clock.advance(10.0 * AFTER);
    assert!(pings(&mut db).iter().all(|(t, _)| *t != b), "a todo item is not pinged");
}

#[test]
fn the_threshold_counts_from_the_pick_not_from_an_old_response() {
    let mut db = setup();
    let clock = db.clock();
    clock.advance(5.0 * AFTER); // dev-1 has been idle for a long time
    let a = db.create_task(work("A", None)).unwrap().id;
    assert_eq!(claim(&mut db, "dev-1").as_deref(), Some(a.as_str()));
    assert!(pings(&mut db).is_empty(), "just picked: the idle time before does not count");
    clock.advance(AFTER - 1.0);
    assert!(pings(&mut db).is_empty());
    clock.advance(2.0);
    assert_eq!(pings(&mut db).len(), 1, "an unconfirmed item is pinged too");
}

#[test]
fn a_progress_call_answers_the_ping_and_resets_the_clock() {
    let mut db = setup();
    let a = db.create_task(work("A", None)).unwrap().id;
    start_work(&mut db, &a);
    let clock = db.clock();
    clock.advance(AFTER + 1.0);
    assert_eq!(pings(&mut db).len(), 1);
    let t = db.progress(&a, "dev-1", "**still** on it").unwrap();
    assert_eq!(t.status, "in_progress");
    clock.advance(AFTER - 1.0);
    assert!(pings(&mut db).is_empty(), "the clock restarted at the progress call");
    clock.advance(2.0);
    assert_eq!(pings(&mut db).len(), 1, "and the next ping comes one interval later");
    assert_eq!(ping_events(&db, &a), 2);
}

#[test]
fn background_wait_and_hold_ticks_are_not_a_response() {
    let mut db = setup();
    let a = db.create_task(work("A", None)).unwrap().id;
    start_work(&mut db, &a);
    let clock = db.clock();
    clock.advance(3000.0);
    db.touch_session("dev-1").unwrap(); // what an open hold does every few seconds
    assert_eq!(db.claim_for("dev-1").unwrap(), None); // what an open wait does (the item is confirmed)
    assert!(db.continuation_for("dev-1").unwrap().is_some());
    let seen = db.get_task(&a).unwrap().0.holder_seen_at;
    clock.advance(700.0);
    db.touch_session("dev-1").unwrap();
    assert_eq!(db.get_task(&a).unwrap().0.holder_seen_at, seen, "ticks do not move holder_seen_at");
    assert_eq!(pings(&mut db).len(), 1, "3700 s after the last real response");
}

#[test]
fn holder_seen_at_is_the_last_agent_response() {
    let mut db = setup();
    let a = db.create_task(work("A", None)).unwrap().id;
    assert_eq!(db.get_task(&a).unwrap().0.holder_seen_at, None, "nobody holds it");
    start_work(&mut db, &a);
    let first = db.get_task(&a).unwrap().0.holder_seen_at.expect("start is a response");
    db.clock().advance(10.0);
    db.progress(&a, "dev-1", "x").unwrap();
    let second = db.get_task(&a).unwrap().0.holder_seen_at.unwrap();
    assert!(second > first, "{second} should be after {first}");
    assert_eq!(db.list_tasks(None, None).unwrap()[0].holder_seen_at.as_deref(), Some(second.as_str()));
}

#[test]
fn an_unanswered_ping_makes_the_item_stalled_after_the_timeout() {
    let mut db = setup();
    let a = db.create_task(work("A", None)).unwrap().id;
    start_work(&mut db, &a);
    let clock = db.clock();
    clock.advance(AFTER + 1.0);
    assert_eq!(pings(&mut db).len(), 1);
    clock.advance(TIMEOUT - 2.0);
    assert_eq!(status(&db, &a), "in_progress", "the timeout has not passed");
    clock.advance(3.0);
    assert_eq!(status(&db, &a), "stalled");
    assert_eq!(db.list_tasks(None, None).unwrap()[0].status, "stalled");
    assert_eq!(db.list_tasks(None, Some("stalled")).unwrap().len(), 1);
    assert!(db.list_tasks(None, Some("in_progress")).unwrap().is_empty());
    // computed: history unchanged, the holder keeps the item, nobody else gets it
    assert_eq!(kinds(&db, &a), ["created", "assigned", "started", "ping"]);
    assert_eq!(db.get_task(&a).unwrap().0.holder.as_deref(), Some("dev-1"));
    assert_eq!(claim(&mut db, "dev-2"), None);
    // the person decides: release returns it to the queue
    db.release(&a, "dev-1").unwrap();
    assert_eq!(status(&db, &a), "todo");
}

#[test]
fn any_agent_response_clears_stalled_at_once() {
    let mut db = setup();
    let a = db.create_task(work("A", Some("reviewer"))).unwrap().id;
    start_work(&mut db, &a);
    let clock = db.clock();
    let stall = |db: &mut Db| {
        db.clock().advance(AFTER + 1.0);
        assert_eq!(db.send_due_pings().unwrap().len(), 1);
        db.clock().advance(TIMEOUT + 1.0);
        assert_eq!(status(db, "T-1"), "stalled");
    };
    stall(&mut db);
    db.progress(&a, "dev-1", "back").unwrap();
    assert_eq!(status(&db, &a), "in_progress", "progress");
    stall(&mut db);
    db.start(&a, "dev-1", "master", "/w").unwrap();
    assert_eq!(status(&db, &a), "in_progress", "start");
    stall(&mut db);
    db.register(Some("dev-1"), "p1", "dev").unwrap();
    assert_eq!(status(&db, &a), "in_progress", "register");
    // a response of somebody else does not help, nor do the silent ticks
    stall(&mut db);
    db.touch_session("dev-1").unwrap();
    assert_eq!(db.claim_for("dev-1").unwrap(), None);
    db.register(Some("dev-2"), "p1", "dev").unwrap();
    assert_eq!(status(&db, &a), "stalled");
    clock.advance(1.0);
    // complete and release also end it (the item leaves the working states)
    db.release(&a, "dev-1").unwrap();
    assert_eq!(status(&db, &a), "todo");
}

#[test]
fn a_ping_that_nobody_received_still_leads_to_stalled() {
    // the database records the ping when it is due; whether an open hold received it is the
    // server's business (see the HTTP tests below). The timeout counts from the ping either way.
    let mut db = setup();
    let a = db.create_task(work("A", None)).unwrap().id;
    start_work(&mut db, &a);
    db.clock().advance(AFTER + 1.0);
    assert_eq!(pings(&mut db).len(), 1);
    db.clock().advance(TIMEOUT + 1.0);
    assert_eq!(status(&db, &a), "stalled");
}

#[test]
fn pings_repeat_after_another_interval_and_the_item_stays_stalled() {
    let mut db = setup();
    let a = db.create_task(work("A", None)).unwrap().id;
    start_work(&mut db, &a);
    let clock = db.clock();
    clock.advance(AFTER + 1.0);
    assert_eq!(pings(&mut db).len(), 1);
    clock.advance(TIMEOUT + 1.0);
    assert_eq!(status(&db, &a), "stalled");
    clock.advance(AFTER - TIMEOUT - 3.0);
    assert!(pings(&mut db).is_empty(), "the second interval has not passed yet");
    assert_eq!(status(&db, &a), "stalled");
    clock.advance(4.0);
    assert_eq!(pings(&mut db).len(), 1, "a new ping one interval after the last");
    assert_eq!(ping_events(&db, &a), 2);
    assert_eq!(status(&db, &a), "stalled", "a repeated ping does not hide that the first one is unanswered");
}

#[test]
fn a_review_is_pinged_and_can_stall_like_an_implementation() {
    let mut db = setup();
    let a = db.create_task(work("A", Some("reviewer"))).unwrap().id;
    start_work(&mut db, &a);
    db.complete(&a, "dev-1", "done").unwrap();
    assert_eq!(claim(&mut db, "rev-1").as_deref(), Some(a.as_str()));
    db.review_start(&a, "rev-1", "master", "/w").unwrap();
    let clock = db.clock();
    clock.advance(AFTER + 1.0);
    assert_eq!(pings(&mut db), [(a.clone(), "rev-1".to_string())], "the reviewer is asked, not the implementer");
    clock.advance(TIMEOUT + 1.0);
    assert_eq!(status(&db, &a), "stalled");
    db.progress(&a, "rev-1", "reading the diff").unwrap();
    assert_eq!(status(&db, &a), "reviewing");
    // the implementer cannot answer for the reviewer
    assert!(matches!(db.progress(&a, "dev-1", "x"), Err(DbError::Conflict(_))));
}

// ---------- 3. progress ----------

#[test]
fn progress_records_a_note_and_shows_it_as_the_last_progress() {
    let mut db = setup();
    let a = db.create_task(work("A", None)).unwrap().id;
    assert!(db.get_task(&a).unwrap().0.last_progress.is_none());
    start_work(&mut db, &a);
    db.progress(&a, "dev-1", "  first note  ").unwrap();
    db.clock().advance(5.0);
    let t = db.progress(&a, "dev-1", "- second\n- note").unwrap();
    let lp = t.last_progress.expect("the returned task carries it");
    assert_eq!(lp.note, "- second\n- note");
    let shown = db.get_task(&a).unwrap().0.last_progress.unwrap();
    assert_eq!(shown.note, "- second\n- note");
    assert!(!shown.at.is_empty());
    assert_eq!(db.list_tasks(None, None).unwrap()[0].last_progress.as_ref().unwrap().note, "- second\n- note");
    // the history gets the events, in order, with the trimmed note as text
    let events = db.get_task(&a).unwrap().1;
    let notes: Vec<_> = events.iter().filter(|e| e.kind == "progress").collect();
    assert_eq!(notes.len(), 2);
    assert_eq!((notes[0].session.as_deref(), notes[0].text.as_deref()), (Some("dev-1"), Some("first note")));
}

#[test]
fn progress_needs_the_holder_a_working_item_and_a_note() {
    let mut db = setup();
    let a = db.create_task(work("A", None)).unwrap().id;
    assert!(matches!(db.progress(&a, "dev-1", "x"), Err(DbError::Conflict(_))), "todo");
    start_work(&mut db, &a);
    assert!(matches!(db.progress(&a, "dev-2", "x"), Err(DbError::Conflict(_))), "not the holder");
    assert!(matches!(db.progress(&a, "dev-1", "   "), Err(DbError::Invalid(_))), "empty note");
    assert!(matches!(db.progress("T-99", "dev-1", "x"), Err(DbError::NotFound(_))));
    assert!(matches!(db.progress(&a, "ghost", "x"), Err(DbError::NotFound(_)) | Err(DbError::Conflict(_))));
    db.complete(&a, "dev-1", "done").unwrap();
    assert!(matches!(db.progress(&a, "dev-1", "x"), Err(DbError::Conflict(_))), "no longer held");
}

// ---------- settings ----------

#[test]
fn ping_settings_have_defaults_and_the_old_stall_variable_is_a_deprecated_alias() {
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |k: &str| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
    };
    let d = PingSettings::from_env(env(&[])).unwrap();
    assert_eq!((d.after_secs, d.timeout_secs, d.check_secs), (3600, 600, 30));
    assert!(d.deprecation_notice.is_none());
    let s = PingSettings::from_env(env(&[
        ("DRTASKS_PING_AFTER_SECS", "5"),
        ("DRTASKS_PING_TIMEOUT_SECS", "7"),
        ("DRTASKS_PING_CHECK_SECS", "1"),
    ]))
    .unwrap();
    assert_eq!((s.after_secs, s.timeout_secs, s.check_secs), (5, 7, 1));
    // the old name still works when the new one is not set, and says so
    let old = PingSettings::from_env(env(&[("DRTASKS_STALL_SECS", "3600")])).unwrap();
    assert_eq!(old.after_secs, 3600);
    assert!(old.deprecation_notice.unwrap().contains("DRTASKS_PING_AFTER_SECS"));
    let old = PingSettings::from_env(env(&[("DRTASKS_STALL_SECS", "42")])).unwrap();
    assert_eq!(old.after_secs, 42);
    // the new name wins when both are set
    let both = PingSettings::from_env(env(&[("DRTASKS_STALL_SECS", "42"), ("DRTASKS_PING_AFTER_SECS", "9")])).unwrap();
    assert_eq!(both.after_secs, 9);
    // empty values count as not set; garbage is an error that names the variable
    assert_eq!(PingSettings::from_env(env(&[("DRTASKS_PING_AFTER_SECS", "")])).unwrap().after_secs, 3600);
    let e = PingSettings::from_env(env(&[("DRTASKS_PING_TIMEOUT_SECS", "soon")])).unwrap_err();
    assert!(e.contains("DRTASKS_PING_TIMEOUT_SECS"), "{e}");
}

// ---------- 4. HTTP: progress, the ping through hold, the timer ----------

const TOKEN: &str = "test-token";

fn state() -> AppState {
    let db = Db::open(":memory:").unwrap();
    AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent-prompts-dir"), Duration::from_millis(300))
}

async fn call(app: &Router, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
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
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

async fn get(app: &Router, uri: &str) -> (StatusCode, Value) {
    call(app, Method::GET, uri, None).await
}

async fn post(app: &Router, uri: &str, body: Value) -> (StatusCode, Value) {
    call(app, Method::POST, uri, Some(body)).await
}

/// dev-1 and rev-1 registered, T-1 created, picked by dev-1 and confirmed.
async fn http_setup(s: &AppState) -> Router {
    let app = router(s.clone());
    for (name, role) in [("dev-1", "dev"), ("rev-1", "reviewer")] {
        let (st, _) = post(&app, "/api/register", json!({"name": name, "project": "p1", "role": role})).await;
        assert_eq!(st, StatusCode::OK);
    }
    let (st, _) = post(
        &app,
        "/api/tasks",
        json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "description": "d", "acceptance": "a",
               "assignee_role": "dev", "points": 2.0, "reviewer_role": "reviewer"}),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, v) = get(&app, "/api/wait?name=dev-1").await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["task"]["id"], "T-1");
    assert_eq!(v["task"]["status"], "in_progress", "{v}");
    assert_eq!(v["task"]["confirmed"], false);
    let (st, v) = post(&app, "/api/tasks/T-1/start", json!({"name": "dev-1", "branch": "master", "folder": "/w"})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["status"], "in_progress");
    assert_eq!(v["confirmed"], true);
    app
}

/// Wait until `name` has an open `wait` or `hold` connection: a spawned request is only counted
/// once the runtime has polled it, which on a busy machine can take longer than any fixed sleep.
async fn connected(s: &AppState, name: &str) {
    let id = s.db.lock().unwrap().session_by_name(name).unwrap().id;
    for _ in 0..1000 {
        if s.live.is_connected(&id) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{name} never opened its connection");
}

fn advance(s: &AppState, secs: f64) {
    s.db.lock().unwrap().clock().advance(secs);
}

#[tokio::test]
async fn http_wait_delivers_an_in_progress_item_again_until_it_is_confirmed() {
    let s = state();
    let app = router(s.clone());
    post(&app, "/api/register", json!({"name": "dev-1", "project": "p1", "role": "dev"})).await;
    post(
        &app,
        "/api/tasks",
        json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "assignee_role": "dev", "points": 1.0}),
    )
    .await;
    let (_, first) = get(&app, "/api/wait?name=dev-1").await;
    assert_eq!((first["task"]["id"].clone(), first["task"]["status"].clone()), (json!("T-1"), json!("in_progress")));
    assert!(first.get("continuation").is_none());
    let (_, again) = get(&app, "/api/wait?name=dev-1").await;
    assert_eq!(again["task"]["id"], "T-1", "delivered again, not a continuation");
    assert!(again.get("continuation").is_none(), "{again}");
    post(&app, "/api/tasks/T-1/start", json!({"name": "dev-1", "branch": "m", "folder": "/w"})).await;
    let (_, cont) = get(&app, "/api/wait?name=dev-1").await;
    assert_eq!(cont["continuation"], true, "{cont}");
    // the old status names are accepted by the API filter
    let (st, v) = get(&app, "/api/tasks?status=awaiting_confirmation").await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn http_progress_records_a_note_and_answers_errors() {
    let s = state();
    let app = http_setup(&s).await;
    let (st, v) = post(&app, "/api/tasks/T-1/progress", json!({"name": "dev-1", "note": "reading the code"})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["last_progress"]["note"], "reading the code");
    assert!(v["last_progress"]["at"].is_string());
    let (_, v) = get(&app, "/api/tasks/T-1").await;
    assert_eq!(v["task"]["last_progress"]["note"], "reading the code");
    let kinds: Vec<&str> = v["events"].as_array().unwrap().iter().map(|e| e["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds.last(), Some(&"progress"));
    assert_eq!(post(&app, "/api/tasks/T-1/progress", json!({"name": "rev-1", "note": "x"})).await.0, StatusCode::CONFLICT);
    assert_eq!(post(&app, "/api/tasks/T-1/progress", json!({"name": "dev-1", "note": " "})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(post(&app, "/api/tasks/T-9/progress", json!({"name": "dev-1", "note": "x"})).await.0, StatusCode::NOT_FOUND);
    let (st, _) = call(&app, Method::POST, "/api/tasks/T-1/progress", None).await;
    assert!(st.is_client_error(), "a JSON body is required: {st}");
}

#[tokio::test]
async fn http_the_ping_ends_an_open_hold_with_a_ping_answer() {
    let s = state();
    let app = http_setup(&s).await;
    let hold = {
        let app = app.clone();
        tokio::spawn(common::within(async move { get(&app, "/api/hold?name=dev-1&task=T-1").await }))
    };
    connected(&s, "dev-1").await;
    assert!(!hold.is_finished(), "the hold is a long connection");

    // not yet due, and silent ticks of the hold do not count as a response
    advance(&s, 3000.0);
    s.notify.notify_waiters(); // makes the open hold run a tick
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(s.ping_tick(), 0);
    assert!(!hold.is_finished());
    advance(&s, 700.0); // 3700 s since the last real response
    assert_eq!(s.ping_tick(), 1);
    let (st, v) = tokio::time::timeout(Duration::from_secs(10), hold).await.expect("the ping ends the hold").unwrap();
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["ping"], true, "{v}");
    assert_eq!(v["task"], "T-1");
    assert!(v.get("ended").is_none(), "a ping is not an end: {v}");

    // the agent answers with progress and holds again; the new hold stays open
    let (st, _) = post(&app, "/api/tasks/T-1/progress", json!({"name": "dev-1", "note": "still here"})).await;
    assert_eq!(st, StatusCode::OK);
    let hold = {
        let app = app.clone();
        tokio::spawn(common::within(async move { get(&app, "/api/hold?name=dev-1&task=T-1").await }))
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!hold.is_finished(), "an answered ping is not delivered again");
    assert_eq!(s.ping_tick(), 0);
    // a hold of an agent that never answers gets the next ping one interval later, and the item stalls
    advance(&s, AFTER + 1.0);
    assert_eq!(s.ping_tick(), 1);
    let (_, v) = tokio::time::timeout(Duration::from_secs(10), hold).await.unwrap().unwrap();
    assert_eq!(v["ping"], true);
    advance(&s, TIMEOUT + 1.0);
    let (_, v) = get(&app, "/api/tasks/T-1").await;
    assert_eq!(v["task"]["status"], "stalled");
    let (_, sessions) = get(&app, "/api/sessions").await;
    let dev = sessions.as_array().unwrap().iter().find(|x| x["name"] == "dev-1").unwrap().clone();
    assert_eq!(dev["state"], "stalled");
    // any explicit call clears it
    post(&app, "/api/tasks/T-1/progress", json!({"name": "dev-1", "note": "back"})).await;
    let (_, v) = get(&app, "/api/tasks/T-1").await;
    assert_eq!(v["task"]["status"], "in_progress");
    let (_, sessions) = get(&app, "/api/sessions").await;
    let dev = sessions.as_array().unwrap().iter().find(|x| x["name"] == "dev-1").unwrap().clone();
    assert_eq!(dev["state"], "busy");
}

#[tokio::test]
async fn http_a_ping_without_an_open_hold_is_not_delivered_later_and_still_stalls() {
    let s = state();
    let app = http_setup(&s).await;
    advance(&s, AFTER + 1.0);
    assert_eq!(s.ping_tick(), 1, "the ping is recorded although nobody is holding");
    // a hold opened afterwards does not receive the old ping
    let hold = {
        let app = app.clone();
        tokio::spawn(common::within(async move { get(&app, "/api/hold?name=dev-1&task=T-1").await }))
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!hold.is_finished(), "an undelivered ping is not queued for a later hold");
    hold.abort();
    advance(&s, TIMEOUT + 1.0);
    let (_, v) = get(&app, "/api/tasks/T-1").await;
    assert_eq!(v["task"]["status"], "stalled");
}

#[tokio::test]
async fn http_a_ping_for_a_reviewer_goes_to_its_hold() {
    let s = state();
    let app = http_setup(&s).await;
    post(&app, "/api/tasks/T-1/complete", json!({"name": "dev-1", "feedback": "done"})).await;
    let (_, v) = get(&app, "/api/wait?name=rev-1").await;
    assert_eq!(v["task"]["status"], "reviewing", "{v}");
    post(&app, "/api/tasks/T-1/review-start", json!({"name": "rev-1", "branch": "m", "folder": "/w"})).await;
    let hold = {
        let app = app.clone();
        tokio::spawn(common::within(async move { get(&app, "/api/hold?name=rev-1&task=T-1").await }))
    };
    connected(&s, "rev-1").await;
    advance(&s, AFTER + 1.0);
    assert_eq!(s.ping_tick(), 1);
    let (_, v) = tokio::time::timeout(Duration::from_secs(10), hold).await.unwrap().unwrap();
    assert_eq!(v["ping"], true);
}

#[tokio::test]
async fn http_the_background_timer_sends_the_pings_by_itself() {
    let s = state();
    let app = http_setup(&s).await;
    let hold = {
        let app = app.clone();
        tokio::spawn(common::within(async move { get(&app, "/api/hold?name=dev-1&task=T-1").await }))
    };
    connected(&s, "dev-1").await;
    s.spawn_ping_timer(Duration::from_millis(50));
    advance(&s, AFTER + 1.0);
    let (_, v) = tokio::time::timeout(Duration::from_secs(10), hold).await.expect("the timer pings").unwrap();
    assert_eq!(v["ping"], true);
}
