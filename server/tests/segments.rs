//! Cost per task: work segments (migration 13). One row per period in which a session worked or
//! reviewed an item; the CLI reports the token counts it reads from its own transcript, the server
//! stores them (NULL = unknown) and sums them when read.

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use drtasks_server::app::{router, AppState};
use drtasks_server::db::{Db, DbError, RegisterOptions};
use drtasks_types::{Cost, NewTask, Segment, Task, UsageReport};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

fn item(title: &str) -> NewTask {
    NewTask { ready: true, owner_role: Some("architect".into()), project: "p1".into(), title: title.into(), assignee_role: "dev".into(), points: Some(1.0), reviewer_role: Some("reviewer".into()), ..Default::default() }
}

fn container(kind: &str, parent: Option<&str>) -> NewTask {
    NewTask { ready: true, owner_role: Some("architect".into()), project: "p1".into(), title: kind.into(), kind: Some(kind.into()), parent: parent.map(String::from), ..Default::default() }
}

fn under(mut n: NewTask, parent: &str) -> NewTask {
    n.parent = Some(parent.into());
    n
}

fn tmp_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("drtasks-seg-{tag}-{}-{nanos}.db", std::process::id()))
}

fn cleanup(path: &PathBuf) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

/// Sessions dev-1, dev-2 (dev), rev-1, rev-2 (reviewer).
fn setup(tag: &str) -> (Db, PathBuf) {
    let path = tmp_path(tag);
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    for (name, role) in [("dev-1", "dev"), ("dev-2", "dev"), ("rev-1", "reviewer"), ("rev-2", "reviewer")] {
        db.register(Some(name), "p1", role).unwrap();
    }
    (db, path)
}

fn u(output: i64, input: i64, cache_write: i64, cache_read: i64) -> UsageReport {
    UsageReport { output: Some(output), input: Some(input), cache_write: Some(cache_write), cache_read: Some(cache_read), model: Some("claude-test-1".into()) }
}

fn get(db: &Db, id: &str) -> Task {
    db.get_task(id).unwrap().0
}

fn cost(db: &Db, id: &str) -> Cost {
    get(db, id).cost.expect("every item has a cost")
}

fn four(t: &drtasks_types::Tokens) -> [Option<i64>; 4] {
    [t.output, t.input, t.cache_write, t.cache_read]
}

fn raw_rows(path: &PathBuf) -> Vec<(i64, String, Option<i64>, Option<i64>, String)> {
    let conn = Connection::open(path).unwrap();
    let mut stmt = conn.prepare("SELECT task_num, kind, start_output, last_output, state FROM work_segments ORDER BY id").unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).unwrap().map(|x| x.unwrap()).collect()
}

fn seg(c: &Cost, i: usize) -> &Segment {
    &c.segments[i]
}

/// An item that `who` picked.
fn picked(db: &mut Db, title: &str, who: &str) -> String {
    let t = db.create_task(item(title)).unwrap();
    assert_eq!(db.claim_for(who).unwrap().unwrap().id, t.id);
    t.id
}

fn invalid<T: std::fmt::Debug>(r: Result<T, DbError>) -> String {
    match r {
        Err(DbError::Invalid(m)) => m,
        other => panic!("expected Invalid, got {other:?}"),
    }
}
fn conflict<T: std::fmt::Debug>(r: Result<T, DbError>) -> String {
    match r {
        Err(DbError::Conflict(m)) => m,
        other => panic!("expected Conflict, got {other:?}"),
    }
}

// ---------- the migration ----------

#[test]
fn a_database_made_by_migration_12_gets_the_table_and_keeps_its_data() {
    let path = tmp_path("migrate");
    {
        let mut db = Db::open(&path.to_string_lossy()).unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        db.create_task(item("Old item")).unwrap();
        db.claim_for("dev-1").unwrap();
        db.start("T-1", "dev-1", "master", "/w").unwrap();
        db.progress("T-1", "dev-1", "old progress").unwrap();
    }
    {
        let conn = Connection::open(&path).unwrap();
        common::strip_identity_migration(&conn).unwrap();
        conn.execute_batch("DROP TABLE work_segments;").unwrap();
        for sql in ["ALTER TABLE tasks DROP COLUMN owner_role", "ALTER TABLE tasks DROP COLUMN created_by", "ALTER TABLE sessions DROP COLUMN limited_until", "ALTER TABLE sessions DROP COLUMN limit_reported_at", "ALTER TABLE sessions DROP COLUMN codex_thread", "ALTER TABLE sessions DROP COLUMN codex_seen_at", "ALTER TABLE sessions DROP COLUMN account_id", "ALTER TABLE tasks DROP COLUMN acked_at", "ALTER TABLE tasks DROP COLUMN pin_wait_since", "ALTER TABLE tasks DROP COLUMN reviewer_required", "ALTER TABLE tasks DROP COLUMN reviewer_defaulted", "ALTER TABLE sessions DROP COLUMN model", "ALTER TABLE sessions DROP COLUMN model_updated_at", "ALTER TABLE sessions DROP COLUMN effort", "ALTER TABLE sessions DROP COLUMN effort_updated_at", "ALTER TABLE tasks DROP COLUMN blocked"] {
            let _ = conn.execute(sql, []); // migration 14 will add them again
        }
        conn.pragma_update(None, "user_version", 12).unwrap();
    }
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    let version: i64 = Connection::open(&path).unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    assert_eq!(version, 26);
    let t = get(&db, "T-1");
    assert_eq!((t.title.as_str(), t.status.as_str()), ("Old item", "in_progress"));
    assert_eq!(db.get_task("T-1").unwrap().1.iter().filter(|e| e.kind == "progress").count(), 1);
    // an old item stays n/a: it was picked, no segment exists, so what it cost is unknown
    let c = t.cost.unwrap();
    assert!(c.segments.is_empty());
    assert_eq!(four(&c.total), [None; 4], "n/a, never 0");
    assert!(c.partial, "it was picked before segments existed");
    // the columns are the ones of the design, every count nullable
    let conn = Connection::open(&path).unwrap();
    let cols: Vec<(String, i64)> = conn
        .prepare("SELECT name, \"notnull\" FROM pragma_table_info('work_segments')")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(|x| x.unwrap())
        .collect();
    let names: Vec<&str> = cols.iter().map(|c| c.0.as_str()).collect();
    for want in [
        "id", "task_num", "session", "kind", "round", "started_at", "ended_at", "end_reason", "start_output", "start_input", "start_cache_write",
        "start_cache_read", "last_output", "last_input", "last_cache_write", "last_cache_read", "last_changed_at", "state", "model",
    ] {
        assert!(names.contains(&want), "{want} in {names:?}");
    }
    for (name, notnull) in &cols {
        if name.starts_with("start_") || name.starts_with("last_") && name != "last_changed_at" {
            assert_eq!(*notnull, 0, "{name} is nullable: NULL is unknown");
        }
    }
    // and an old database works on: the next pick opens a segment
    db.release("T-1", "dev-1").unwrap();
    assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, "T-1");
    assert_eq!(cost(&db, "T-1").segments.len(), 1);
    drop(db);
    Connection::open(&path).unwrap().pragma_update(None, "user_version", 27).unwrap();
    assert!(Db::open(&path.to_string_lossy()).is_err(), "a newer database is still refused");
    cleanup(&path);
}

// ---------- opening a segment ----------

#[test]
fn a_pick_opens_a_work_segment_with_unknown_counts_and_nothing_else_does() {
    let (mut db, path) = setup("open");
    let t = db.create_task(item("A")).unwrap();
    assert!(cost(&db, &t.id).segments.is_empty(), "a todo item has no segment");
    assert!(!cost(&db, &t.id).partial, "nothing was picked: nothing is missing");
    assert_eq!(four(&cost(&db, &t.id).total), [None; 4]);
    db.claim_for("dev-1").unwrap().unwrap();
    let c = cost(&db, &t.id);
    assert_eq!(c.segments.len(), 1);
    let s = seg(&c, 0);
    assert_eq!((s.kind.as_str(), s.session.as_str(), s.round, s.state.as_str()), ("work", "dev-1", 1, "unknown"));
    assert!(s.ended_at.is_none() && s.end_reason.is_none() && s.last_changed_at.is_none() && s.model.is_none());
    assert!(!s.started_at.is_empty());
    assert_eq!(four(&s.tokens), [None; 4], "unknown until the CLI reports");
    assert!(c.partial && c.unknown_segments == 1);
    assert_eq!(raw_rows(&path), vec![(1, "work".to_string(), None, None, "unknown".to_string())], "NULL in storage");
    // confirming, progress and a repeated wait (the item is delivered again) open nothing new
    db.start(&t.id, "dev-1", "m", "/w").unwrap();
    db.progress(&t.id, "dev-1", "going").unwrap();
    assert_eq!(db.claim_for("dev-1").unwrap().map(|x| x.id), None); // busy: nothing new
    assert_eq!(cost(&db, &t.id).segments.len(), 1);
    cleanup(&path);
}

#[test]
fn a_review_pick_opens_a_review_segment_for_the_reviewer_with_the_current_round() {
    let (mut db, path) = setup("openreview");
    let id = picked(&mut db, "A", "dev-1");
    db.start(&id, "dev-1", "m", "/w").unwrap();
    db.complete(&id, "dev-1", "done").unwrap();
    assert_eq!(db.claim_for("rev-1").unwrap().unwrap().id, id);
    let c = cost(&db, &id);
    assert_eq!(c.segments.len(), 2);
    assert_eq!((seg(&c, 1).kind.as_str(), seg(&c, 1).session.as_str(), seg(&c, 1).round), ("review", "rev-1", 1));
    assert!(seg(&c, 1).ended_at.is_none());
    cleanup(&path);
}

// ---------- the snapshots ----------

#[test]
fn the_start_snapshot_fills_the_start_once_and_a_repeat_changes_nothing() {
    let (mut db, path) = setup("start");
    let id = picked(&mut db, "A", "dev-1");
    let r = db.segment_start(&id, "dev-1", &u(100, 5, 1000, 20000)).unwrap();
    assert!(r.changed);
    assert_eq!(r.segment.state, "ok");
    assert_eq!(four(&r.segment.tokens), [Some(0), Some(0), Some(0), Some(0)], "nothing spent yet: 0 is KNOWN here");
    assert_eq!(r.segment.model.as_deref(), Some("claude-test-1"));
    assert_eq!(raw_rows(&path)[0].2, Some(100));
    // identical again: idempotent
    let again = db.segment_start(&id, "dev-1", &u(100, 5, 1000, 20000)).unwrap();
    assert!(!again.changed);
    // a different start later never moves it (the start of a period is the start)
    let other = db.segment_start(&id, "dev-1", &u(5000, 50, 9000, 90000)).unwrap();
    assert!(!other.changed);
    assert_eq!(raw_rows(&path)[0].2, Some(100));
    assert_eq!(four(&cost(&db, &id).segments[0].tokens), [Some(0); 4]);
    cleanup(&path);
}

#[test]
fn updates_only_go_up_per_kind_and_the_total_is_last_minus_start_computed_when_read() {
    let (mut db, path) = setup("monotonic");
    let id = picked(&mut db, "A", "dev-1");
    db.segment_start(&id, "dev-1", &u(100, 5, 1000, 20000)).unwrap();
    let r = db.segment_update(&id, "dev-1", &u(150, 6, 1200, 30000)).unwrap();
    assert!(r.changed);
    assert_eq!(four(&r.segment.tokens), [Some(50), Some(1), Some(200), Some(10000)]);
    let stamp = r.segment.last_changed_at.clone().expect("the change is stamped");
    // the same snapshot again: nothing changes, not even the stamp
    let same = db.segment_update(&id, "dev-1", &u(150, 6, 1200, 30000)).unwrap();
    assert!(!same.changed);
    assert_eq!(same.segment.last_changed_at.as_deref(), Some(stamp.as_str()));
    // lower values are ignored, kind by kind: output goes up, cache_read would go down
    let mixed = db.segment_update(&id, "dev-1", &u(400, 6, 1200, 25000)).unwrap();
    assert!(mixed.changed);
    assert_eq!(four(&mixed.segment.tokens), [Some(300), Some(1), Some(200), Some(10000)]);
    let lower = db.segment_update(&id, "dev-1", &u(1, 1, 1, 1)).unwrap();
    assert!(!lower.changed, "every kind is lower");
    assert_eq!(four(&lower.segment.tokens), [Some(300), Some(1), Some(200), Some(10000)]);
    // what is stored is the two absolute snapshots, never the difference
    let conn = Connection::open(&path).unwrap();
    let (start, last): (i64, i64) = conn.query_row("SELECT start_output, last_output FROM work_segments", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!((start, last), (100, 400));
    // a value under the start is not a count of this period either
    let under = db.segment_update(&id, "dev-1", &u(50, 5, 1000, 20000)).unwrap();
    assert!(!under.changed);
    assert_eq!(four(&under.segment.tokens)[0], Some(300));
    cleanup(&path);
}

#[test]
fn a_partial_report_updates_only_the_kinds_it_has() {
    let (mut db, path) = setup("partialreport");
    let id = picked(&mut db, "A", "dev-1");
    db.segment_start(&id, "dev-1", &u(0, 0, 0, 0)).unwrap();
    let r = db.segment_update(&id, "dev-1", &UsageReport { output: Some(10), ..Default::default() }).unwrap();
    assert!(r.changed);
    assert_eq!(four(&r.segment.tokens), [Some(10), Some(0), Some(0), Some(0)]);
    cleanup(&path);
}

#[test]
fn an_update_without_a_start_keeps_the_total_unknown_and_never_turns_null_into_zero() {
    let (mut db, path) = setup("nostart");
    let id = picked(&mut db, "A", "dev-1");
    // the CLI never filled the start in: the last counts are stored but the period is unknown
    let r = db.segment_update(&id, "dev-1", &u(500, 5, 600, 70000)).unwrap();
    assert!(r.changed);
    assert_eq!(r.segment.state, "unknown");
    assert_eq!(four(&r.segment.tokens), [None; 4], "last - NULL is unknown, not 500");
    let c = cost(&db, &id);
    assert_eq!(four(&c.work), [None; 4]);
    assert_eq!(four(&c.total), [None; 4]);
    assert!(c.partial);
    let rows = raw_rows(&path);
    assert_eq!((rows[0].2, rows[0].3), (None, Some(500)), "start stays NULL; never 0 and never -1");
    // a later start snapshot can still fill the start in (it is unknown no more)
    let late = db.segment_start(&id, "dev-1", &u(200, 2, 100, 5000)).unwrap();
    assert!(late.changed);
    assert_eq!(late.segment.state, "ok");
    assert_eq!(four(&late.segment.tokens), [Some(300), Some(3), Some(500), Some(65000)]);
    cleanup(&path);
}

#[test]
fn bad_reports_are_refused_and_a_report_needs_the_open_segment_of_that_session() {
    let (mut db, path) = setup("badreport");
    let id = picked(&mut db, "A", "dev-1");
    db.segment_start(&id, "dev-1", &u(10, 1, 1, 1)).unwrap();
    assert!(invalid(db.segment_update(&id, "dev-1", &UsageReport { output: Some(-1), ..Default::default() })).contains("negative"));
    assert!(matches!(db.segment_update(&id, "dev-1", &UsageReport { output: Some(-5), ..Default::default() }), Err(DbError::Invalid(_))));
    assert!(matches!(db.segment_update(&id, "dev-1", &UsageReport::default()), Err(DbError::Invalid(_))), "nothing to record");
    assert!(matches!(db.segment_update(&id, "dev-1", &UsageReport { model: Some("x".repeat(300)), output: Some(11), ..Default::default() }), Err(DbError::Invalid(_))));
    let m = conflict(db.segment_update(&id, "dev-2", &u(20, 2, 2, 2)));
    assert!(m.contains("dev-2") && m.contains(&id), "{m}");
    assert!(matches!(db.segment_update("T-99", "dev-1", &u(1, 1, 1, 1)), Err(DbError::NotFound(_))));
    assert!(matches!(db.segment_update(&id, "ghost", &u(1, 1, 1, 1)), Err(DbError::Conflict(_)) | Err(DbError::NotFound(_))));
    assert_eq!(four(&cost(&db, &id).segments[0].tokens), [Some(0); 4], "nothing was applied");
    cleanup(&path);
}

// ---------- closing ----------

#[test]
fn a_work_review_round_trip_with_one_rejection_is_four_segments_in_two_rounds() {
    let (mut db, path) = setup("roundtrip");
    let id = picked(&mut db, "A", "dev-1");
    db.segment_start(&id, "dev-1", &u(0, 0, 0, 0)).unwrap();
    db.start(&id, "dev-1", "m", "/w").unwrap();
    db.segment_update(&id, "dev-1", &u(100, 1, 200, 3000)).unwrap();
    db.complete(&id, "dev-1", "done").unwrap();
    // the work segment is closed by the completion, with its last counts
    let c = cost(&db, &id);
    let w1 = seg(&c, 0);
    assert_eq!((w1.end_reason.as_deref(), w1.ended_at.is_some()), (Some("completed"), true));
    assert_eq!(four(&w1.tokens), [Some(100), Some(1), Some(200), Some(3000)]);
    // a closed segment accepts no more updates
    let m = conflict(db.segment_update(&id, "dev-1", &u(999, 9, 999, 9999)));
    assert!(m.contains("no open segment") || m.contains("closed"), "{m}");
    // review round 1
    assert_eq!(db.claim_for("rev-1").unwrap().unwrap().id, id);
    db.segment_start(&id, "rev-1", &u(5000, 50, 7000, 90000)).unwrap();
    db.segment_update(&id, "rev-1", &u(5400, 55, 7100, 95000)).unwrap();
    db.reject_as(&id, Some("rev-1"), "fix this").unwrap();
    // round 2: the next pick (another session may take it) opens a new work segment
    assert_eq!(db.claim_for("dev-2").unwrap().unwrap().id, id);
    db.segment_start(&id, "dev-2", &u(10, 0, 10, 100)).unwrap();
    db.segment_update(&id, "dev-2", &u(60, 2, 40, 1100)).unwrap();
    db.complete(&id, "dev-2", "fixed").unwrap();
    assert_eq!(db.claim_for("rev-2").unwrap().unwrap().id, id);
    db.segment_start(&id, "rev-2", &u(0, 0, 0, 0)).unwrap();
    db.segment_update(&id, "rev-2", &u(40, 1, 30, 2000)).unwrap();
    db.approve_as(&id, Some("rev-2"), None).unwrap();

    let c = cost(&db, &id);
    assert_eq!(c.segments.len(), 4);
    let summary: Vec<(&str, i64, &str, &str)> = c.segments.iter().map(|s| (s.kind.as_str(), s.round, s.session.as_str(), s.end_reason.as_deref().unwrap_or("open"))).collect();
    assert_eq!(summary, [("work", 1, "dev-1", "completed"), ("review", 1, "rev-1", "completed"), ("work", 2, "dev-2", "completed"), ("review", 2, "rev-2", "completed")]);
    assert!(c.segments.iter().all(|s| s.ended_at.is_some() && s.state == "ok"));
    assert_eq!(four(&c.work), [Some(150), Some(3), Some(230), Some(4000)], "100+50 out, 1+2 in, 200+30 cw, 3000+1000 cr");
    assert_eq!(four(&c.review), [Some(440), Some(6), Some(130), Some(7000)]);
    assert_eq!(four(&c.total), [Some(590), Some(9), Some(360), Some(11000)]);
    assert!(!c.partial && c.unknown_segments == 0);
    assert_eq!(get(&db, &id).status, "done");
    cleanup(&path);
}

#[test]
fn a_hold_that_ends_for_a_ping_and_starts_again_stays_in_one_segment() {
    let (mut db, path) = setup("ping");
    db.set_ping_after_secs(60);
    let id = picked(&mut db, "A", "dev-1");
    db.segment_start(&id, "dev-1", &u(0, 0, 0, 0)).unwrap();
    db.start(&id, "dev-1", "m", "/w").unwrap();
    db.segment_update(&id, "dev-1", &u(10, 1, 1, 100)).unwrap();
    db.clock().advance(120.0);
    let pings = db.send_due_pings().unwrap();
    assert_eq!(pings.len(), 1, "the holder is pinged");
    db.progress(&id, "dev-1", "still here").unwrap(); // the answer; hold is started again
    db.segment_update(&id, "dev-1", &u(25, 2, 5, 300)).unwrap();
    let c = cost(&db, &id);
    assert_eq!(c.segments.len(), 1, "one segment, not two");
    assert!(c.segments[0].ended_at.is_none());
    assert_eq!(four(&c.segments[0].tokens), [Some(25), Some(2), Some(5), Some(300)]);
    cleanup(&path);
}

#[test]
fn release_closes_with_released_and_the_next_pick_is_a_new_segment_of_the_same_round() {
    let (mut db, path) = setup("release");
    let id = picked(&mut db, "A", "dev-1");
    db.segment_start(&id, "dev-1", &u(0, 0, 0, 0)).unwrap();
    db.segment_update(&id, "dev-1", &u(30, 1, 2, 400)).unwrap();
    db.release(&id, "dev-1").unwrap();
    let c = cost(&db, &id);
    assert_eq!(seg(&c, 0).end_reason.as_deref(), Some("released"));
    assert_eq!(four(&seg(&c, 0).tokens), [Some(30), Some(1), Some(2), Some(400)]);
    assert_eq!(db.claim_for("dev-2").unwrap().unwrap().id, id);
    let c = cost(&db, &id);
    assert_eq!(c.segments.len(), 2);
    assert_eq!((seg(&c, 1).session.as_str(), seg(&c, 1).round), ("dev-2", 1), "a release is not a rejection: still round 1");
    cleanup(&path);
}

#[test]
fn release_review_closes_the_review_segment_with_released() {
    let (mut db, path) = setup("relreview");
    let id = picked(&mut db, "A", "dev-1");
    db.start(&id, "dev-1", "m", "/w").unwrap();
    db.complete(&id, "dev-1", "done").unwrap();
    db.claim_for("rev-1").unwrap();
    db.segment_start(&id, "rev-1", &u(0, 0, 0, 0)).unwrap();
    db.segment_update(&id, "rev-1", &u(5, 0, 0, 50)).unwrap();
    db.review_start(&id, "rev-1", "b", "/f").unwrap();
    db.release_review(&id, "rev-1").unwrap();
    let c = cost(&db, &id);
    let r = c.segments.iter().find(|s| s.kind == "review").unwrap();
    assert_eq!((r.end_reason.as_deref(), r.round), (Some("released"), 1));
    assert_eq!(four(&r.tokens)[0], Some(5));
    assert_eq!(db.claim_for("rev-2").unwrap().unwrap().id, id);
    let c = cost(&db, &id);
    assert_eq!(c.segments.iter().filter(|s| s.kind == "review").count(), 2);
    cleanup(&path);
}

#[test]
fn the_architects_approve_and_reject_close_an_open_review_with_the_last_known_counts() {
    let (mut db, path) = setup("override");
    let mut ids = Vec::new();
    for title in ["A", "B"] {
        let id = picked(&mut db, title, "dev-1");
        db.start(&id, "dev-1", "m", "/w").unwrap();
        db.complete(&id, "dev-1", "done").unwrap();
        db.claim_for(if title == "A" { "rev-1" } else { "rev-2" }).unwrap();
        ids.push(id);
    }
    db.segment_start(&ids[0], "rev-1", &u(0, 0, 0, 0)).unwrap();
    db.segment_update(&ids[0], "rev-1", &u(7, 0, 0, 70)).unwrap();
    db.approve(&ids[0], None).unwrap(); // the architect, no session
    db.reject(&ids[1], "no").unwrap();
    for id in &ids {
        let c = cost(&db, id);
        let r = c.segments.iter().find(|s| s.kind == "review").unwrap();
        assert_eq!(r.end_reason.as_deref(), Some("completed"), "{id}");
    }
    assert_eq!(four(&cost(&db, &ids[0]).review)[0], Some(7), "the last known counts");
    assert_eq!(four(&cost(&db, &ids[1]).review), [None; 4], "that review never reported: n/a");
    cleanup(&path);
}

#[test]
fn cancel_closes_every_open_segment_with_cancelled_also_below_a_container() {
    let (mut db, path) = setup("cancel");
    let story = db.create_task(container("story", None)).unwrap();
    let a = db.create_task(under(item("A"), &story.id)).unwrap();
    let b = db.create_task(under(item("B"), &story.id)).unwrap();
    db.claim_for("dev-1").unwrap();
    db.claim_for("dev-2").unwrap();
    db.segment_start(&a.id, "dev-1", &u(0, 0, 0, 0)).unwrap();
    db.segment_update(&a.id, "dev-1", &u(9, 1, 1, 90)).unwrap();
    db.cancel(&story.id, None, "dropped").unwrap();
    for id in [&a.id, &b.id] {
        let c = cost(&db, id);
        assert_eq!(c.segments.len(), 1);
        assert_eq!(seg(&c, 0).end_reason.as_deref(), Some("cancelled"), "{id}");
        assert!(seg(&c, 0).ended_at.is_some());
    }
    assert_eq!(four(&cost(&db, &a.id).work)[0], Some(9), "the last known counts");
    assert_eq!(four(&cost(&db, &b.id).work), [None; 4], "never reported: n/a");
    assert!(matches!(db.segment_update(&a.id, "dev-1", &u(99, 9, 9, 99)), Err(DbError::Conflict(_))));
    cleanup(&path);
}

#[test]
fn an_orphan_open_segment_is_closed_as_crashed_when_the_item_is_picked_again() {
    let (mut db, path) = setup("crashed");
    let id = picked(&mut db, "A", "dev-1");
    db.segment_start(&id, "dev-1", &u(0, 0, 0, 0)).unwrap();
    db.segment_update(&id, "dev-1", &u(12, 1, 1, 120)).unwrap();
    // the session is gone and the hold was lost without anything closing the segment: the item is
    // back in the queue with the old segment still open
    Connection::open(&path)
        .unwrap()
        .execute_batch("UPDATE tasks SET status = 'todo', holder = NULL, held_since = NULL WHERE num = 1;")
        .unwrap();
    assert_eq!(db.claim_for("dev-2").unwrap().unwrap().id, id);
    let c = cost(&db, &id);
    assert_eq!(c.segments.len(), 2);
    assert_eq!((seg(&c, 0).end_reason.as_deref(), seg(&c, 0).state.as_str()), (Some("crashed"), "ok"));
    assert_eq!(four(&seg(&c, 0).tokens)[0], Some(12), "its last counts stay");
    assert!(seg(&c, 1).ended_at.is_none());
    cleanup(&path);
}

#[test]
fn two_open_segments_of_one_session_are_marked_shared_and_the_delta_is_split_evenly() {
    let (mut db, path) = setup("shared");
    let first = picked(&mut db, "A", "dev-1");
    db.segment_start(&first, "dev-1", &u(0, 0, 0, 0)).unwrap();
    // something left the first item's segment open although the session no longer holds it (the
    // item is not in the queue and nobody holds it)
    Connection::open(&path).unwrap().execute_batch("UPDATE tasks SET status = 'done', holder = NULL, held_since = NULL WHERE num = 1;").unwrap();
    let second = db.create_task(item("B")).unwrap();
    assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, second.id);
    db.segment_start(&second.id, "dev-1", &u(0, 0, 0, 0)).unwrap();
    // both are marked, and the session's counts since the start are split between them
    for id in [&first, &second.id] {
        let c = cost(&db, id);
        assert_eq!(seg(&c, 0).state, "shared", "{id}");
    }
    db.segment_update(&first, "dev-1", &u(1000, 10, 100, 10000)).unwrap();
    db.segment_update(&second.id, "dev-1", &u(1000, 10, 100, 10000)).unwrap();
    for id in [&first, &second.id] {
        assert_eq!(four(&cost(&db, id).segments[0].tokens), [Some(500), Some(5), Some(50), Some(5000)], "{id}: half each");
        assert_eq!(seg(&cost(&db, id), 0).state, "shared", "it stays marked");
    }
    // a segment that overlaps nothing is not split
    db.release(&second.id, "dev-1").unwrap();
    let third = db.create_task(item("C")).unwrap();
    assert_eq!(db.claim_for("dev-2").unwrap().unwrap().id, second.id);
    let _ = third;
    assert_eq!(seg(&cost(&db, &second.id), 1).state, "unknown", "a fresh pick is its own segment");
    cleanup(&path);
}

// ---------- the sums ----------

#[test]
fn sums_add_only_what_is_known_and_say_partial_and_never_turn_unknown_into_zero() {
    let (mut db, path) = setup("sums");
    let story = db.create_task(container("story", None)).unwrap();
    // A: fully known; B: picked, start never reported (unknown); C: not picked; D: picked before segments existed
    let a = db.create_task(under(item("A"), &story.id)).unwrap();
    let b = db.create_task(under(item("B"), &story.id)).unwrap();
    let c_ = db.create_task(under(item("C"), &story.id)).unwrap();
    db.claim_for("dev-1").unwrap();
    db.segment_start(&a.id, "dev-1", &u(0, 0, 0, 0)).unwrap();
    db.segment_update(&a.id, "dev-1", &u(100, 2, 300, 4000)).unwrap();
    db.start(&a.id, "dev-1", "m", "/w").unwrap();
    db.claim_for("dev-2").unwrap();
    db.segment_update(&b.id, "dev-2", &u(900, 9, 900, 9000)).unwrap(); // last only, no start
    let ca = cost(&db, &a.id);
    assert_eq!(four(&ca.total), [Some(100), Some(2), Some(300), Some(4000)]);
    assert!(!ca.partial);
    let cb = cost(&db, &b.id);
    assert_eq!(four(&cb.total), [None; 4]);
    assert!(cb.partial);
    let cc = cost(&db, &c_.id);
    assert_eq!((four(&cc.total), cc.partial, cc.segments.len()), ([None; 4], false, 0), "an unpicked item is not partial");
    // the container: the sum of what is known below it, and partial because B is unknown
    let cs = cost(&db, &story.id);
    assert!(cs.segments.is_empty(), "a container has no segments of its own");
    assert_eq!(four(&cs.total), [Some(100), Some(2), Some(300), Some(4000)], "B adds nothing, it does not add a 0 or a -1 either");
    assert_eq!(four(&cs.work), four(&cs.total));
    assert_eq!(four(&cs.review), [None; 4]);
    assert!(cs.partial);
    assert_eq!(cs.unknown_segments, 1);
    // an item picked before segments existed (no row at all) also makes the container partial
    Connection::open(&path).unwrap().execute_batch("DELETE FROM work_segments WHERE task_num = 2;").unwrap();
    let cs = cost(&db, &story.id);
    assert!(cs.partial, "B has been picked but has no segment: unknown");
    // when every child is known the container is complete
    let (mut db2, path2) = setup("sums2");
    let story = db2.create_task(container("story", None)).unwrap();
    let a = db2.create_task(under(item("A"), &story.id)).unwrap();
    db2.claim_for("dev-1").unwrap();
    db2.segment_start(&a.id, "dev-1", &u(1, 1, 1, 1)).unwrap();
    db2.segment_update(&a.id, "dev-1", &u(11, 2, 3, 41)).unwrap();
    let cs = cost(&db2, &story.id);
    assert_eq!(four(&cs.total), [Some(10), Some(1), Some(2), Some(40)]);
    assert!(!cs.partial);
    cleanup(&path);
    cleanup(&path2);
}

#[test]
fn a_container_sums_the_work_items_at_every_depth_and_its_own_total_is_never_stored() {
    let (mut db, path) = setup("depth");
    let epic = db.create_task(container("epic", None)).unwrap();
    let feature = db.create_task(container("feature", Some(&epic.id))).unwrap();
    let story = db.create_task(container("story", Some(&feature.id))).unwrap();
    let a = db.create_task(under(item("A"), &story.id)).unwrap();
    db.claim_for("dev-1").unwrap();
    db.segment_start(&a.id, "dev-1", &u(0, 0, 0, 0)).unwrap();
    db.segment_update(&a.id, "dev-1", &u(50, 1, 2, 300)).unwrap();
    for id in [&story.id, &feature.id, &epic.id] {
        assert_eq!(four(&cost(&db, id).total)[0], Some(50), "{id}");
    }
    db.segment_update(&a.id, "dev-1", &u(80, 1, 2, 300)).unwrap();
    assert_eq!(four(&cost(&db, &epic.id).total)[0], Some(80), "computed when read");
    assert_eq!(raw_rows(&path).len(), 1, "one row, for the work item only");
    // the list payload agrees
    let listed = db.list_tasks(None, None).unwrap();
    for id in [&story.id, &feature.id, &epic.id, &a.id] {
        assert_eq!(listed.iter().find(|t| &t.id == id).unwrap().cost.as_ref().unwrap().total.output, Some(80), "{id}");
    }
    cleanup(&path);
}

#[test]
fn the_model_is_the_last_model_seen() {
    let (mut db, path) = setup("model");
    let id = picked(&mut db, "A", "dev-1");
    db.segment_start(&id, "dev-1", &u(0, 0, 0, 0)).unwrap();
    let mut r = u(5, 0, 0, 0);
    r.model = Some("claude-other-2".into());
    let c = db.segment_update(&id, "dev-1", &r).unwrap();
    assert_eq!(c.segment.model.as_deref(), Some("claude-other-2"));
    let none = UsageReport { output: Some(6), ..Default::default() };
    assert_eq!(db.segment_update(&id, "dev-1", &none).unwrap().segment.model.as_deref(), Some("claude-other-2"), "no model given: it stays");
    cleanup(&path);
}

#[test]
fn the_old_task_without_cost_still_parses() {
    let v = json!({"id": "T-1", "project": "p", "title": "t", "description": "", "acceptance": "", "assignee_role": "dev",
        "points": null, "status": "todo", "holder": null, "worker": null, "branch": null, "folder": null,
        "created_at": "x", "updated_at": "x"});
    let t: Task = serde_json::from_value(v).unwrap();
    assert!(t.cost.is_none());
}

// ---------- the API ----------

const TOKEN: &str = "test-token";

fn app() -> axum::Router {
    let mut db = Db::open(":memory:").unwrap();
    for (name, role) in [("dev-1", "dev"), ("rev-1", "reviewer")] {
        db.register(Some(name), "p1", role).unwrap();
    }
    db.create_task(item("A")).unwrap();
    router(AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent"), Duration::from_millis(200)))
}

fn app_with_native_reviewer() -> axum::Router {
    let mut db = Db::open(":memory:").unwrap();
    db.register(Some("dev-1"), "p1", "dev").unwrap();
    db.register_with(
        Some("rev-1"),
        "p1",
        "reviewer",
        &RegisterOptions {
            session_key: Some("native-review-key".into()),
            ..RegisterOptions::default()
        },
    )
    .unwrap();
    db.create_task(item("A")).unwrap();
    db.create_task(item("B")).unwrap();
    router(AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent"), Duration::from_millis(200)))
}

async fn call(app: &axum::Router, method: Method, uri: &str, token: bool, body: Option<Value>) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    if token {
        req = req.header("authorization", format!("Bearer {TOKEN}"));
    }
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
async fn the_api_lists_starts_and_updates_segments_and_the_payloads_carry_the_cost() {
    let app = app();
    let (s, v) = call(&app, Method::GET, "/api/wait?name=dev-1", true, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, v) = call(&app, Method::GET, "/api/tasks/T-1/segments", true, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["segments"].as_array().unwrap().len(), 1);
    assert_eq!(v["segments"][0]["state"], "unknown");
    assert!(v["segments"][0]["tokens"]["output"].is_null());
    assert_eq!(v["partial"], true);
    let (s, v) = call(&app, Method::POST, "/api/tasks/T-1/segments/start", true, Some(json!({"name": "dev-1", "usage": {"output": 10, "input": 1, "cache_write": 2, "cache_read": 300, "model": "claude-test-1"}}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["changed"], true);
    assert_eq!(v["segment"]["tokens"]["output"], 0);
    let (s, v) = call(&app, Method::POST, "/api/tasks/T-1/segments/update", true, Some(json!({"name": "dev-1", "usage": {"output": 40, "input": 2, "cache_write": 5, "cache_read": 900}}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["segment"]["tokens"]["output"], 30);
    assert_eq!(v["segment"]["tokens"]["cache_read"], 600);
    let (_, again) = call(&app, Method::POST, "/api/tasks/T-1/segments/update", true, Some(json!({"name": "dev-1", "usage": {"output": 40, "input": 2, "cache_write": 5, "cache_read": 900}}))).await;
    assert_eq!(again["changed"], false);
    for uri in ["/api/tasks/T-1", "/ui/api/tasks/T-1"] {
        let (_, shown) = call(&app, Method::GET, uri, uri.starts_with("/api"), None).await;
        assert_eq!(shown["task"]["cost"]["total"]["output"], 30, "{uri}");
        assert_eq!(shown["task"]["cost"]["partial"], false, "{uri}");
        assert_eq!(shown["task"]["cost"]["segments"][0]["kind"], "work", "{uri}");
    }
    for uri in ["/api/tasks", "/ui/api/tasks"] {
        let (_, all) = call(&app, Method::GET, uri, uri.starts_with("/api"), None).await;
        assert_eq!(all[0]["cost"]["total"]["cache_read"], 600, "{uri}");
    }
    // the read route of the UI answers without the token
    let (s, ui) = call(&app, Method::GET, "/ui/api/tasks/T-1/segments", false, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(ui["total"]["output"], 30);
}

#[tokio::test]
async fn the_api_refuses_what_it_should_and_the_ui_has_no_write_route() {
    let app = app();
    call(&app, Method::GET, "/api/wait?name=dev-1", true, None).await;
    let body = json!({"name": "dev-1", "usage": {"output": 1}});
    for (m, uri) in [(Method::POST, "/api/tasks/T-1/segments/start"), (Method::POST, "/api/tasks/T-1/segments/update"), (Method::GET, "/api/tasks/T-1/segments")] {
        let (s, _) = call(&app, m, uri, false, Some(body.clone())).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{uri}");
    }
    let (s, v) = call(&app, Method::POST, "/api/tasks/T-1/segments/update", true, Some(json!({"name": "rev-1", "usage": {"output": 1}}))).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    let (s, _) = call(&app, Method::POST, "/api/tasks/T-9/segments/update", true, Some(body.clone())).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, v) = call(&app, Method::POST, "/api/tasks/T-1/segments/update", true, Some(json!({"name": "dev-1", "usage": {"output": -3}}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, _) = call(&app, Method::POST, "/api/tasks/T-1/segments/update", true, Some(json!({"name": "dev-1", "usage": {}}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    for uri in ["/ui/api/tasks/T-1/segments"] {
        for m in [Method::POST, Method::PUT, Method::DELETE, Method::PATCH] {
            let (s, _) = call(&app, m.clone(), uri, false, Some(body.clone())).await;
            assert!(matches!(s, StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED), "{m} {uri}: {s}");
        }
    }
    let (s, _) = call(&app, Method::POST, "/ui/api/tasks/T-1/segments/update", false, Some(body)).await;
    assert!(matches!(s, StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED), "no write route under /ui: {s}");
}

#[tokio::test]
async fn complete_release_approve_and_reject_take_a_last_report_before_they_close() {
    let app = app();
    call(&app, Method::GET, "/api/wait?name=dev-1", true, None).await;
    call(&app, Method::POST, "/api/tasks/T-1/segments/start", true, Some(json!({"name": "dev-1", "usage": {"output": 100, "input": 1, "cache_write": 1, "cache_read": 1}}))).await;
    call(&app, Method::POST, "/api/tasks/T-1/start", true, Some(json!({"name": "dev-1", "branch": "m", "folder": "/w"}))).await;
    let (s, v) = call(&app, Method::POST, "/api/tasks/T-1/complete", true, Some(json!({"name": "dev-1", "feedback": "done", "usage": {"output": 700, "input": 3, "cache_write": 9, "cache_read": 5000}}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (_, c) = call(&app, Method::GET, "/api/tasks/T-1/segments", true, None).await;
    assert_eq!(c["segments"][0]["end_reason"], "completed");
    assert_eq!(c["segments"][0]["tokens"]["output"], 600, "the last report came before the close");
    assert_eq!(c["segments"][0]["tokens"]["cache_read"], 4999);
    // a review: the reviewer's approve carries its last report too
    call(&app, Method::GET, "/api/wait?name=rev-1", true, None).await;
    call(&app, Method::POST, "/api/tasks/T-1/segments/start", true, Some(json!({"name": "rev-1", "usage": {"output": 0, "input": 0, "cache_write": 0, "cache_read": 0}}))).await;
    call(&app, Method::POST, "/api/tasks/T-1/review-start", true, Some(json!({"name": "rev-1", "branch": "b", "folder": "/f"}))).await;
    let (s, v) = call(&app, Method::POST, "/api/tasks/T-1/approve", true, Some(json!({"name": "rev-1", "comment": "ok", "usage": {"output": 40, "input": 1, "cache_write": 1, "cache_read": 800}}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (_, c) = call(&app, Method::GET, "/api/tasks/T-1/segments", true, None).await;
    assert_eq!(c["segments"][1]["kind"], "review");
    assert_eq!(c["segments"][1]["end_reason"], "completed");
    assert_eq!(c["segments"][1]["tokens"]["output"], 40);
    assert_eq!(c["total"]["output"], 640);
    // a report that cannot be applied (no open segment any more) never stops the action itself
    let (s, _) = call(&app, Method::POST, "/api/tasks/T-1/segments/update", true, Some(json!({"name": "rev-1", "usage": {"output": 5000}}))).await;
    assert_eq!(s, StatusCode::CONFLICT, "a closed segment accepts no more updates");
}

#[tokio::test]
async fn unnamed_mcp_review_decision_applies_final_usage_only_to_the_matching_native_session() {
    let app = app_with_native_reviewer();
    call(&app, Method::GET, "/api/wait?name=dev-1", true, None).await;
    call(&app, Method::POST, "/api/tasks/T-1/start", true, Some(json!({"name": "dev-1", "branch": "m", "folder": "/w"}))).await;
    call(&app, Method::POST, "/api/tasks/T-1/complete", true, Some(json!({"name": "dev-1", "feedback": "done"}))).await;
    call(&app, Method::GET, "/api/wait?name=dev-1", true, None).await;
    call(&app, Method::POST, "/api/tasks/T-2/start", true, Some(json!({"name": "dev-1", "branch": "m", "folder": "/w"}))).await;
    call(&app, Method::POST, "/api/tasks/T-2/complete", true, Some(json!({"name": "dev-1", "feedback": "done"}))).await;
    call(&app, Method::GET, "/api/wait?name=rev-1", true, None).await;
    call(&app, Method::POST, "/api/tasks/T-1/segments/start", true, Some(json!({"name": "rev-1", "usage": {"output": 10, "input": 2, "cache_write": 3, "cache_read": 100}}))).await;
    call(&app, Method::POST, "/api/tasks/T-1/review-start", true, Some(json!({"name": "rev-1", "branch": "b", "folder": "/f"}))).await;

    // An MCP approval has no reviewer name. The native key lets the server safely find the
    // segment owner; a key for any other session must not change this segment.
    let (status, mismatch) = call(&app, Method::POST, "/api/tasks/T-1/approve", true, Some(json!({
        "usage": {"output": 100, "input": 10, "cache_write": 20, "cache_read": 1000, "model": "claude-sonnet-test"},
        "session_key": "some-other-session"
    }))).await;
    assert_eq!(status, StatusCode::OK, "{mismatch}");
    let (_, still_open) = call(&app, Method::GET, "/api/tasks/T-1/segments", true, None).await;
    assert_eq!(still_open["segments"][1]["tokens"]["output"], 0, "mismatched identity did not alter the segment");

    call(&app, Method::GET, "/api/wait?name=rev-1", true, None).await;
    call(&app, Method::POST, "/api/tasks/T-2/segments/start", true, Some(json!({"name": "rev-1", "usage": {"output": 10, "input": 2, "cache_write": 3, "cache_read": 100}}))).await;
    call(&app, Method::POST, "/api/tasks/T-2/review-start", true, Some(json!({"name": "rev-1", "branch": "b", "folder": "/f"}))).await;
    let (status, success) = call(&app, Method::POST, "/api/tasks/T-2/approve", true, Some(json!({
        "usage": {"output": 100, "input": 10, "cache_write": 20, "cache_read": 1000, "model": "claude-sonnet-test"},
        "session_key": "native-review-key"
    }))).await;
    assert_eq!(status, StatusCode::OK, "{success}");
    let (_, final_segments) = call(&app, Method::GET, "/api/tasks/T-2/segments", true, None).await;
    assert_eq!(final_segments["segments"][1]["tokens"]["output"], 90, "matching native identity applies the final report before close");
    assert_eq!(final_segments["segments"][1]["tokens"]["cache_read"], 900);
}

// ---------- partial is decided per pick (T-58) ----------

/// Delete the segments of one kind of an item, as if the picks had happened before the table existed.
fn forget_segments(path: &PathBuf, num: i64, kind: &str) {
    Connection::open(path).unwrap().execute("DELETE FROM work_segments WHERE task_num = ?1 AND kind = ?2", rusqlite::params![num, kind]).unwrap();
}

#[test]
fn a_work_pick_without_a_segment_makes_the_item_partial_even_when_a_review_segment_exists() {
    let (mut db, path) = setup("t58-work");
    let id = picked(&mut db, "A", "dev-1");
    db.start(&id, "dev-1", "m", "/w").unwrap();
    db.complete(&id, "dev-1", "done").unwrap();
    assert_eq!(db.claim_for("rev-1").unwrap().unwrap().id, id);
    db.segment_start(&id, "rev-1", &u(0, 0, 0, 0)).unwrap();
    db.segment_update(&id, "rev-1", &u(6400, 3, 100, 900_000)).unwrap();
    // the work was picked before the segment table existed: an `assigned` event and no segment row
    forget_segments(&path, 1, "work");
    let c = cost(&db, &id);
    assert_eq!(c.segments.len(), 1, "only the review segment is left");
    assert_eq!(four(&c.review), [Some(6400), Some(3), Some(100), Some(900_000)], "what is known is still shown");
    assert!(c.partial, "one pick has no segment: the sums are 'at least'");
    assert_eq!((c.uncounted_work, c.uncounted_review, c.unknown_segments), (1, 0, 0));
    cleanup(&path);
}

#[test]
fn a_review_pick_without_a_segment_makes_the_item_partial_too() {
    let (mut db, path) = setup("t58-review");
    let id = picked(&mut db, "A", "dev-1");
    db.segment_start(&id, "dev-1", &u(0, 0, 0, 0)).unwrap();
    db.segment_update(&id, "dev-1", &u(100, 1, 1, 1)).unwrap();
    db.start(&id, "dev-1", "m", "/w").unwrap();
    db.complete(&id, "dev-1", "done").unwrap();
    db.claim_for("rev-1").unwrap();
    forget_segments(&path, 1, "review");
    let c = cost(&db, &id);
    assert!(c.partial);
    assert_eq!((c.uncounted_work, c.uncounted_review), (0, 1));
    assert_eq!(four(&c.work)[0], Some(100));
    cleanup(&path);
}

#[test]
fn a_release_and_a_new_pick_are_two_picks_with_two_segments_and_a_redelivery_is_no_pick() {
    let (mut db, path) = setup("t58-normal");
    let id = picked(&mut db, "A", "dev-1");
    // the same pick delivered again (wait before the item is confirmed): no new event, no new segment
    assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, id);
    assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, id);
    db.segment_start(&id, "dev-1", &u(0, 0, 0, 0)).unwrap();
    assert_eq!(cost(&db, &id).segments.len(), 1);
    assert!(!cost(&db, &id).partial);
    // a release followed by a new pick is a second `assigned` event and a second segment
    db.release(&id, "dev-1").unwrap();
    assert_eq!(db.claim_for("dev-2").unwrap().unwrap().id, id);
    db.segment_start(&id, "dev-2", &u(0, 0, 0, 0)).unwrap();
    let c = cost(&db, &id);
    assert_eq!(c.segments.len(), 2);
    assert!(!c.partial, "two picks, two segments");
    assert_eq!((c.uncounted_work, c.uncounted_review), (0, 0));
    // a two-round item with four segments is not flagged (see also the round trip above)
    db.start(&id, "dev-2", "m", "/w").unwrap();
    db.complete(&id, "dev-2", "x").unwrap();
    db.claim_for("rev-1").unwrap();
    db.segment_start(&id, "rev-1", &u(0, 0, 0, 0)).unwrap();
    db.reject_as(&id, Some("rev-1"), "again").unwrap();
    db.claim_for("dev-1").unwrap();
    db.segment_start(&id, "dev-1", &u(0, 0, 0, 0)).unwrap();
    let c = cost(&db, &id);
    assert_eq!(c.segments.len(), 4);
    assert!(!c.partial);
    cleanup(&path);
}

#[test]
fn the_old_partial_cases_are_still_partial_and_an_unpicked_item_is_not() {
    let (mut db, path) = setup("t58-old");
    // no segment at all for a picked item (the old rule): still partial, now said per pick
    let id = picked(&mut db, "A", "dev-1");
    forget_segments(&path, 1, "work");
    let c = cost(&db, &id);
    assert!(c.partial);
    assert_eq!((c.uncounted_work, c.segments.len()), (1, 0));
    // an unknown segment: partial, counted as before
    let b = picked(&mut db, "B", "dev-2");
    let c = cost(&db, &b);
    assert!(c.partial);
    assert_eq!((c.unknown_segments, c.uncounted_work), (1, 0));
    // an item nobody picked is not partial
    let n = db.create_task(item("C")).unwrap();
    let c = cost(&db, &n.id);
    assert!(!c.partial);
    assert_eq!((c.uncounted_work, c.uncounted_review), (0, 0));
    cleanup(&path);
}

#[test]
fn a_container_adds_up_the_uncounted_picks_of_the_items_below_it() {
    let (mut db, path) = setup("t58-container");
    let story = db.create_task(container("story", None)).unwrap();
    let a = db.create_task(under(item("A"), &story.id)).unwrap();
    db.claim_for("dev-1").unwrap();
    db.segment_start(&a.id, "dev-1", &u(0, 0, 0, 0)).unwrap();
    db.segment_update(&a.id, "dev-1", &u(10, 1, 1, 1)).unwrap();
    db.start(&a.id, "dev-1", "m", "/w").unwrap();
    db.complete(&a.id, "dev-1", "x").unwrap();
    db.claim_for("rev-1").unwrap();
    db.segment_start(&a.id, "rev-1", &u(0, 0, 0, 0)).unwrap();
    db.segment_update(&a.id, "rev-1", &u(5, 0, 0, 0)).unwrap();
    assert!(!cost(&db, &story.id).partial, "complete so far");
    forget_segments(&path, 1 + 1, "work"); // T-2 is the item
    let cs = cost(&db, &story.id);
    assert!(cs.partial);
    assert_eq!((cs.uncounted_work, cs.uncounted_review), (1, 0));
    assert_eq!(four(&cs.total)[0], Some(5), "the known part is summed");
    cleanup(&path);
}

#[test]
fn an_older_cost_without_the_per_pick_fields_still_parses() {
    let c: Cost = serde_json::from_value(json!({"segments": [], "work": {}, "review": {}, "total": {}, "partial": true, "unknown_segments": 0})).unwrap();
    assert_eq!((c.uncounted_work, c.uncounted_review), (0, 0));
}

#[tokio::test]
async fn the_payloads_carry_the_per_pick_counts() {
    let path = tmp_path("t58-api");
    {
        let mut db = Db::open(&path.to_string_lossy()).unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        db.create_task(item("A")).unwrap();
        db.claim_for("dev-1").unwrap();
    }
    Connection::open(&path).unwrap().execute_batch("DELETE FROM work_segments;").unwrap();
    let db = Db::open(&path.to_string_lossy()).unwrap();
    let app = router(AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent"), Duration::from_millis(200)));
    for uri in ["/api/tasks/T-1", "/ui/api/tasks/T-1"] {
        let (_, v) = call(&app, Method::GET, uri, uri.starts_with("/api"), None).await;
        assert_eq!(v["task"]["cost"]["partial"], true, "{uri}");
        assert_eq!(v["task"]["cost"]["uncounted_work"], 1, "{uri}");
        assert_eq!(v["task"]["cost"]["uncounted_review"], 0, "{uri}");
    }
    let (_, v) = call(&app, Method::GET, "/ui/api/tasks/T-1/segments", false, None).await;
    assert_eq!(v["uncounted_work"], 1);
    cleanup(&path);
}
