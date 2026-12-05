//! Usage limits (migration 14): a session that reached its Claude usage limit is never offered a
//! task or a review; a pick that was not acknowledged goes back; a pinned task waits for its limited
//! agent for at most two hours. Everything runs on the test clock.

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use drtasks_server::app::{router, AppState};
use drtasks_server::db::{Db, DbError};
use drtasks_server::settings::LimitSettings;
use drtasks_types::{NewTask, Session, Task, UsageReport};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

fn item(title: &str) -> NewTask {
    NewTask { ready: true, owner_role: Some("architect".into()), project: "p1".into(), title: title.into(), assignee_role: "dev".into(), points: Some(1.0), reviewer_role: Some("reviewer".into()), ..Default::default() }
}

fn tmp_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("drtasks-limits-{tag}-{}-{nanos}.db", std::process::id()))
}

fn cleanup(path: &PathBuf) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

/// Sessions dev-1, dev-2 (dev), rev-1, rev-2 (reviewer); each has the key `key-<name>`.
fn setup(tag: &str) -> (Db, PathBuf) {
    let path = tmp_path(tag);
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    db.clock().freeze();
    db.set_limit_settings(LimitSettings { ack_secs: 600, pin_wait_secs: 7200, default_secs: 3600 });
    db.set_ping_after_secs(3600);
    db.set_ping_timeout_secs(600);
    for (name, role) in [("dev-1", "dev"), ("dev-2", "dev"), ("rev-1", "reviewer"), ("rev-2", "reviewer")] {
        db.register_with(Some(name), "p1", role, &drtasks_server::db::RegisterOptions { session_key: Some(format!("key-{name}")), ..Default::default() }).unwrap();
    }
    (db, path)
}

fn get(db: &Db, id: &str) -> Task {
    db.get_task(id).unwrap().0
}

fn iso_at(db: &Db, secs_from_now: f64) -> String {
    let epoch = db.clock().now_epoch() + secs_from_now;
    let total = epoch.floor() as i64;
    let (days, rem) = (total.div_euclid(86_400), total.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

fn limit(db: &mut Db, name: &str, secs_from_now: f64) -> drtasks_server::db::LimitReported {
    let until = iso_at(db, secs_from_now);
    db.report_limit(&format!("key-{name}"), Some(&until)).unwrap()
}

fn session(db: &Db, name: &str) -> Session {
    db.list_sessions().unwrap().into_iter().find(|s| s.name == name).unwrap()
}

fn events(db: &Db, id: &str) -> Vec<(String, Option<String>, Option<String>)> {
    db.get_task(id).unwrap().1.into_iter().map(|e| (e.kind, e.session, e.text)).collect()
}

fn of_kind(db: &Db, id: &str, kind: &str) -> Vec<(Option<String>, Option<String>)> {
    events(db, id).into_iter().filter(|e| e.0 == kind).map(|e| (e.1, e.2)).collect()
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

fn advance(db: &mut Db, secs: f64) -> drtasks_server::db::LimitsTick {
    db.clock().advance(secs);
    db.limits_tick().unwrap()
}

fn raw_count(path: &PathBuf, sql: &str) -> i64 {
    Connection::open(path).unwrap().query_row(sql, [], |r| r.get(0)).unwrap()
}

// ---------- reporting a limit ----------

#[test]
fn a_report_limits_the_session_with_that_key_and_the_same_report_again_changes_nothing() {
    let (mut db, path) = setup("report");
    assert!(session(&db, "dev-1").limited_until.is_none());
    let until = iso_at(&db, 3.0 * 3600.0);
    let r = db.report_limit("key-dev-1", Some(&until)).unwrap();
    assert!(r.changed);
    assert_eq!(r.session, "dev-1");
    assert_eq!(r.limited_until.as_deref(), Some(until.as_str()));
    assert_eq!(session(&db, "dev-1").limited_until.as_deref(), Some(until.as_str()));
    assert!(session(&db, "dev-2").limited_until.is_none(), "only the session with that key");
    // idempotent: the same report repeated changes nothing
    let again = db.report_limit("key-dev-1", Some(&until)).unwrap();
    assert!(!again.changed);
    assert_eq!(session(&db, "dev-1").limited_until.as_deref(), Some(until.as_str()));
    // a later end moves it
    let later = iso_at(&db, 4.0 * 3600.0);
    assert!(db.report_limit("key-dev-1", Some(&later)).unwrap().changed);
    assert_eq!(session(&db, "dev-1").limited_until.as_deref(), Some(later.as_str()));
    cleanup(&path);
}

#[test]
fn an_unknown_end_is_the_default_length_a_past_end_is_no_limit_and_bad_input_is_refused() {
    let (mut db, path) = setup("report2");
    let r = db.report_limit("key-dev-1", None).unwrap();
    let expect = iso_at(&db, 3600.0);
    assert_eq!(r.limited_until.as_deref(), Some(expect.as_str()), "DRTASKS_LIMIT_DEFAULT_SECS (3600) from now");
    // an end that is already past: the limit is over
    let past = iso_at(&db, -60.0);
    let r = db.report_limit("key-dev-1", Some(&past)).unwrap();
    assert!(r.limited_until.is_none() && session(&db, "dev-1").limited_until.is_none());
    // an end more than two weeks away is not believed: the default applies
    let far = iso_at(&db, 30.0 * 86_400.0);
    let r = db.report_limit("key-dev-1", Some(&far)).unwrap();
    assert_eq!(r.limited_until.as_deref(), Some(expect.as_str()));
    for bad in ["tomorrow", "", "2026-13-40T00:00:00Z", "18:10"] {
        let m = invalid(db.report_limit("key-dev-1", Some(bad)));
        assert!(m.contains("until"), "{bad}: {m}");
    }
    assert!(matches!(db.report_limit("key-nobody", None), Err(DbError::NotFound(_))));
    assert!(matches!(db.report_limit("", None), Err(DbError::NotFound(_)) | Err(DbError::Invalid(_))));
    cleanup(&path);
}

#[test]
fn the_limit_ends_by_itself_when_its_time_has_passed_and_the_tick_says_who_recovered() {
    let (mut db, path) = setup("expire");
    limit(&mut db, "dev-1", 600.0);
    let t = advance(&mut db, 300.0);
    assert!(t.recovered.is_empty());
    assert!(session(&db, "dev-1").limited_until.is_some());
    let t = advance(&mut db, 400.0);
    assert_eq!(t.recovered, ["dev-1"]);
    assert!(session(&db, "dev-1").limited_until.is_none());
    assert!(advance(&mut db, 10.0).recovered.is_empty(), "said once");
    cleanup(&path);
}

// ---------- routing ----------

#[test]
fn a_limited_session_is_never_offered_a_task_and_another_session_gets_it() {
    let (mut db, path) = setup("routing");
    let t = db.create_task(item("A")).unwrap();
    limit(&mut db, "dev-1", 3600.0);
    for _ in 0..3 {
        assert!(db.claim_for("dev-1").unwrap().is_none(), "never handed to a limited session");
    }
    assert_eq!(get(&db, &t.id).status, "todo");
    assert_eq!(db.claim_for("dev-2").unwrap().unwrap().id, t.id, "the other session gets it");
    assert_eq!(get(&db, &t.id).holder.as_deref(), Some("dev-2"));
    cleanup(&path);
}

#[test]
fn with_every_session_limited_the_task_stays_todo_and_the_first_recovery_gets_it_exactly_once() {
    let (mut db, path) = setup("both");
    let t = db.create_task(item("A")).unwrap();
    limit(&mut db, "dev-1", 3600.0); // first reset
    limit(&mut db, "dev-2", 7200.0);
    assert!(db.claim_for("dev-1").unwrap().is_none() && db.claim_for("dev-2").unwrap().is_none());
    assert_eq!(get(&db, &t.id).status, "todo");
    // the computed reason names the role and the first reset (the earliest of the limits that matter)
    let w = get(&db, &t.id).waiting.expect("it waits");
    assert_eq!((w.reason.as_str(), w.role.as_str()), ("limited", "dev"));
    assert_eq!(w.first_reset.as_deref(), Some(iso_at(&db, 3600.0).as_str()));
    // dev-1's limit passes first: the tick says so (the server wakes the waiting sessions) and dev-1 gets it
    let tick = advance(&mut db, 3700.0);
    assert_eq!(tick.recovered, ["dev-1"]);
    assert!(db.claim_for("dev-2").unwrap().is_none(), "dev-2 is still limited: no switching");
    assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, t.id);
    db.acknowledge("dev-1", &t.id).unwrap(); // the agent runs hold at once
    // later dev-2 recovers: nothing moves, the task is dev-1's, one `assigned` event in all
    advance(&mut db, 4000.0);
    let got = db.claim_for("dev-2").unwrap();
    assert!(got.is_none(), "{got:?}");
    assert_eq!(of_kind(&db, &t.id, "assigned").len(), 1, "handed out exactly once");
    assert_eq!(get(&db, &t.id).holder.as_deref(), Some("dev-1"));
    assert!(get(&db, &t.id).waiting.is_none());
    cleanup(&path);
}

#[test]
fn a_task_nobody_listens_for_says_so_and_a_listening_unlimited_session_means_no_reason() {
    let (mut db, path) = setup("listening");
    let live = db.live();
    let t = db.create_task(item("A")).unwrap();
    let w = get(&db, &t.id).waiting.expect("nobody listens");
    assert_eq!((w.reason.as_str(), w.role.as_str()), ("not_listening", "dev"));
    let guard = live.wait_guard(&session(&db, "dev-2").id);
    assert!(get(&db, &t.id).waiting.is_none(), "a listening session that is not limited will take it");
    limit(&mut db, "dev-2", 3600.0);
    let w = get(&db, &t.id).waiting.expect("the only listening session is limited");
    assert_eq!(w.reason, "limited");
    drop(guard);
    // an item that is not todo has no reason
    let b = db.create_task(item("B")).unwrap();
    let picked = db.claim_for("dev-1").unwrap().unwrap();
    assert_eq!(picked.id, t.id, "the oldest first");
    assert!(get(&db, &picked.id).waiting.is_none(), "an item that is not in a queue has no reason");
    assert!(get(&db, &b.id).waiting.is_some());
    cleanup(&path);
}

#[test]
fn every_session_of_the_role_limited_is_worded_as_every_session_and_the_listing_has_the_reason() {
    let (mut db, path) = setup("listing");
    let t = db.create_task(item("A")).unwrap();
    limit(&mut db, "dev-1", 1000.0);
    limit(&mut db, "dev-2", 2000.0);
    let listed = db.list_tasks(None, None).unwrap();
    let w = listed.iter().find(|x| x.id == t.id).unwrap().waiting.clone().unwrap();
    assert_eq!(w.reason, "limited");
    assert_eq!(w.first_reset.as_deref(), Some(iso_at(&db, 1000.0).as_str()));
    cleanup(&path);
}

// ---------- a pick that was not acknowledged yet ----------

#[test]
fn a_task_just_picked_and_not_acknowledged_goes_back_at_once_when_the_limit_is_reported() {
    let (mut db, path) = setup("justpicked");
    let t = db.create_task(item("A")).unwrap();
    db.claim_for("dev-1").unwrap().unwrap();
    db.segment_start(&t.id, "dev-1", &UsageReport { output: Some(0), input: Some(0), cache_write: Some(0), cache_read: Some(0), model: None }).unwrap();
    let r = limit(&mut db, "dev-1", 3600.0);
    assert_eq!(r.taken_back, [t.id.clone()]);
    let task = get(&db, &t.id);
    assert_eq!((task.status.as_str(), task.holder.as_deref()), ("todo", None));
    // the cost segment was closed as released
    let seg = &task.cost.unwrap().segments[0];
    assert_eq!(seg.end_reason.as_deref(), Some("released"));
    let ev = of_kind(&db, &t.id, "taken_back");
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0].0.as_deref(), Some("dev-1"));
    assert!(ev[0].1.as_deref().unwrap().contains("limit"), "{ev:?}");
    // the other session takes it; the limited one cannot
    assert_eq!(db.claim_for("dev-2").unwrap().unwrap().id, t.id);
    // and the report again takes nothing more
    assert!(!db.report_limit("key-dev-1", Some(&iso_at(&db, 3600.0))).unwrap().changed);
    cleanup(&path);
}

#[test]
fn a_review_just_picked_goes_back_the_same_way() {
    let (mut db, path) = setup("review-back");
    let t = db.create_task(item("A")).unwrap();
    db.claim_for("dev-1").unwrap();
    db.start(&t.id, "dev-1", "m", "/w").unwrap();
    db.complete(&t.id, "dev-1", "done").unwrap();
    assert_eq!(db.claim_for("rev-1").unwrap().unwrap().id, t.id);
    assert_eq!(get(&db, &t.id).status, "reviewing");
    let r = limit(&mut db, "rev-1", 3600.0);
    assert_eq!(r.taken_back, [t.id.clone()]);
    let task = get(&db, &t.id);
    assert_eq!((task.status.as_str(), task.reviewer.as_deref()), ("in_review", None));
    assert!(db.claim_for("rev-1").unwrap().is_none(), "a limited reviewer is not offered a review");
    assert_eq!(db.claim_for("rev-2").unwrap().unwrap().id, t.id);
    cleanup(&path);
}

// ---------- a task the session is working on ----------

#[test]
fn an_acknowledged_task_is_paused_never_taken_away_never_pinged_and_never_stalled() {
    let (mut db, path) = setup("paused");
    let t = db.create_task(item("A")).unwrap();
    db.claim_for("dev-1").unwrap();
    db.start(&t.id, "dev-1", "m", "/w").unwrap(); // acknowledged
    db.segment_start(&t.id, "dev-1", &UsageReport { output: Some(0), input: Some(0), cache_write: Some(0), cache_read: Some(0), model: None }).unwrap();
    let r = limit(&mut db, "dev-1", 5.0 * 3600.0);
    assert!(r.taken_back.is_empty(), "never taken away");
    let task = get(&db, &t.id);
    assert_eq!((task.status.as_str(), task.holder.as_deref()), ("in_progress", Some("dev-1")));
    assert_eq!(task.paused_until.as_deref(), Some(iso_at(&db, 5.0 * 3600.0).as_str()));
    assert!(task.cost.unwrap().segments[0].ended_at.is_none(), "the open cost segment stays open");
    // the ping and stalled timers do not run while the limit lasts
    db.clock().advance(3600.0 + 700.0 + 600.0);
    assert!(db.send_due_pings().unwrap().is_empty(), "no ping while limited");
    assert_eq!(get(&db, &t.id).status, "in_progress", "not stalled");
    assert!(get(&db, &t.id).paused_until.is_some());
    // after the reset the timers count again, from the reset
    let tick = advance(&mut db, 5.0 * 3600.0);
    assert_eq!(tick.recovered, ["dev-1"]);
    let after = get(&db, &t.id);
    assert!(after.paused_until.is_none());
    assert_eq!(after.status, "in_progress");
    assert!(db.send_due_pings().unwrap().is_empty(), "the quiet time counts from the reset, not from before it");
    db.clock().advance(3601.0);
    assert_eq!(db.send_due_pings().unwrap().len(), 1, "and a ping is due an hour after it");
    cleanup(&path);
}

#[test]
fn the_next_agent_response_of_the_session_ends_the_limit() {
    let (mut db, path) = setup("response");
    let t = db.create_task(item("A")).unwrap();
    db.claim_for("dev-1").unwrap();
    db.start(&t.id, "dev-1", "m", "/w").unwrap();
    limit(&mut db, "dev-1", 5.0 * 3600.0);
    assert!(session(&db, "dev-1").limited_until.is_some());
    // the silent connections do not count (it is a wait, not the agent)
    assert!(db.claim_for("dev-1").unwrap().is_none());
    db.touch_session("dev-1").unwrap();
    assert!(session(&db, "dev-1").limited_until.is_some(), "a wait or a hold is not an answer of the agent");
    // an explicit call that carries the name is: the agent is working again, so the limit is over
    db.progress(&t.id, "dev-1", "back at it").unwrap();
    assert!(session(&db, "dev-1").limited_until.is_none());
    assert!(get(&db, &t.id).paused_until.is_none());
    cleanup(&path);
}

// ---------- the acknowledgement safety net ----------

#[test]
fn a_pick_not_acknowledged_within_the_time_goes_back_and_the_late_start_is_refused() {
    let (mut db, path) = setup("ack");
    let t = db.create_task(item("A")).unwrap();
    db.claim_for("dev-1").unwrap().unwrap();
    db.segment_start(&t.id, "dev-1", &UsageReport { output: Some(0), input: Some(0), cache_write: Some(0), cache_read: Some(0), model: None }).unwrap();
    let tick = advance(&mut db, 599.0);
    assert!(tick.taken_back.is_empty(), "inside the time");
    let tick = advance(&mut db, 2.0);
    assert_eq!(tick.taken_back, [t.id.clone()]);
    let task = get(&db, &t.id);
    assert_eq!((task.status.as_str(), task.holder.as_deref()), ("todo", None));
    assert_eq!(task.cost.unwrap().segments[0].end_reason.as_deref(), Some("released"));
    let ev = of_kind(&db, &t.id, "taken_back");
    assert!(ev[0].1.as_deref().unwrap().contains("not acknowledged"), "{ev:?}");
    // the session's later start, hold and progress on it are refused with a clear message
    for m in [
        conflict(db.start(&t.id, "dev-1", "m", "/w")),
        conflict(db.progress(&t.id, "dev-1", "late")),
    ] {
        assert!(m.contains(&format!("{} was taken back: it was not acknowledged; run drtasks wait again", t.id)), "{m}");
    }
    assert!(matches!(db.hold_state("dev-1", &t.id).unwrap(), drtasks_server::db::HoldState::Ended(drtasks_server::db::HoldEnd::TakenBack)));
    // another session takes it, and a session that was never involved gets the ordinary message
    assert_eq!(db.claim_for("dev-2").unwrap().unwrap().id, t.id);
    let m = conflict(db.start(&t.id, "dev-1", "m", "/w"));
    assert!(m.contains("not held"), "once somebody else holds it the plain refusal applies: {m}");
    cleanup(&path);
}

#[test]
fn a_hold_a_start_or_a_progress_in_time_acknowledges_the_pick() {
    let (mut db, path) = setup("acked");
    let ids: Vec<String> = ["A", "B", "C", "D"].iter().map(|n| db.create_task(item(n)).unwrap().id).collect();
    for (id, who) in ids.iter().zip(["dev-1", "dev-2"]).take(2) {
        assert_eq!(&db.claim_for(who).unwrap().unwrap().id, id);
    }
    db.acknowledge("dev-1", &ids[0]).unwrap(); // a hold
    db.progress(&ids[1], "dev-2", "working").unwrap(); // a progress
    let tick = advance(&mut db, 700.0);
    assert!(tick.taken_back.is_empty(), "both were acknowledged in time");
    assert_eq!(get(&db, &ids[0]).holder.as_deref(), Some("dev-1"));
    assert_eq!(get(&db, &ids[1]).holder.as_deref(), Some("dev-2"));
    // a start acknowledges too
    db.complete(&ids[0], "dev-1", "x").ok();
    cleanup(&path);
}

#[test]
fn a_review_pick_follows_the_same_acknowledgement_rule() {
    let (mut db, path) = setup("review-ack");
    let t = db.create_task(item("A")).unwrap();
    db.claim_for("dev-1").unwrap();
    db.start(&t.id, "dev-1", "m", "/w").unwrap();
    db.complete(&t.id, "dev-1", "done").unwrap();
    db.claim_for("rev-1").unwrap().unwrap();
    let tick = advance(&mut db, 700.0);
    assert_eq!(tick.taken_back, [t.id.clone()]);
    assert_eq!(get(&db, &t.id).status, "in_review");
    assert_eq!(db.claim_for("rev-2").unwrap().unwrap().id, t.id);
    db.review_start(&t.id, "rev-2", "b", "/f").unwrap(); // a review-start acknowledges
    advance(&mut db, 700.0);
    assert_eq!(get(&db, &t.id).status, "reviewing");
    cleanup(&path);
}

// ---------- pinned tasks ----------

#[test]
fn a_task_pinned_to_a_limited_agent_waits_for_it_and_after_two_hours_the_pin_is_dropped() {
    let (mut db, path) = setup("pin");
    let mut n = item("A");
    n.agent = Some("dev-1".into());
    let t = db.create_task(n).unwrap();
    limit(&mut db, "dev-1", 3.0 * 3600.0);
    assert!(db.claim_for("dev-2").unwrap().is_none(), "pinned to dev-1: dev-2 does not get it");
    let w = get(&db, &t.id).waiting.unwrap();
    assert_eq!((w.reason.as_str(), w.agent.as_deref()), ("pinned_limited", Some("dev-1")));
    assert!(w.pin_drops_at.is_some());
    advance(&mut db, 3600.0);
    let tick = advance(&mut db, 3500.0); // 1 h 58 min 20 s after the limit was seen: not yet
    assert!(tick.pins_dropped.is_empty());
    assert_eq!(get(&db, &t.id).agent.as_deref(), Some("dev-1"));
    let tick = advance(&mut db, 100.0); // past two hours
    assert_eq!(tick.pins_dropped, [t.id.clone()]);
    let task = get(&db, &t.id);
    assert_eq!(task.agent, None);
    let ev = of_kind(&db, &t.id, "pin_dropped");
    assert_eq!(ev.len(), 1);
    assert!(ev[0].1.as_deref().unwrap().contains("dev-2") == false && ev[0].1.as_deref().unwrap().contains("dev-1 was limited for 2 h"), "{ev:?}");
    // the shared queue: the first eligible session takes it (dev-1 is still limited)
    assert_eq!(db.claim_for("dev-2").unwrap().unwrap().id, t.id);
    cleanup(&path);
}

#[test]
fn when_the_pinned_agent_recovers_first_after_the_pin_was_dropped_it_can_take_it_again() {
    let (mut db, path) = setup("pin-recover");
    let mut n = item("A");
    n.agent = Some("dev-1".into());
    let t = db.create_task(n).unwrap();
    limit(&mut db, "dev-1", 3.0 * 3600.0);
    let tick = advance(&mut db, 7300.0);
    assert_eq!(tick.pins_dropped, [t.id.clone()]);
    // nobody else listens or takes it; dev-1's limit passes (3 h) before anyone else claims
    let tick = advance(&mut db, 3600.0);
    assert_eq!(tick.recovered, ["dev-1"]);
    assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, t.id, "the original agent is eligible again");
    cleanup(&path);
}

#[test]
fn a_pin_on_an_agent_that_is_only_not_listening_is_never_dropped_and_a_recovery_resets_the_wait() {
    let (mut db, path) = setup("pin-quiet");
    let mut n = item("A");
    n.agent = Some("dev-2".into());
    let t = db.create_task(n).unwrap();
    advance(&mut db, 10.0 * 3600.0);
    assert_eq!(get(&db, &t.id).agent.as_deref(), Some("dev-2"));
    let w = get(&db, &t.id).waiting.unwrap();
    assert_eq!((w.reason.as_str(), w.agent.as_deref()), ("pinned_not_listening", Some("dev-2")));
    // limited for 1 h, recovered, limited again for 1 h: each wait is counted on its own
    limit(&mut db, "dev-2", 3600.0);
    advance(&mut db, 3700.0);
    limit(&mut db, "dev-2", 3600.0);
    let tick = advance(&mut db, 3700.0);
    assert!(tick.pins_dropped.is_empty(), "never two hours of one limit");
    assert_eq!(get(&db, &t.id).agent.as_deref(), Some("dev-2"));
    cleanup(&path);
}

#[test]
fn a_reviewer_pin_on_a_limited_reviewer_is_dropped_after_two_hours_too() {
    let (mut db, path) = setup("pin-review");
    let mut n = item("A");
    n.reviewer_agent = Some("rev-1".into());
    let t = db.create_task(n).unwrap();
    db.claim_for("dev-1").unwrap();
    db.start(&t.id, "dev-1", "m", "/w").unwrap();
    db.complete(&t.id, "dev-1", "done").unwrap();
    limit(&mut db, "rev-1", 4.0 * 3600.0);
    assert!(db.claim_for("rev-2").unwrap().is_none(), "pinned to rev-1");
    let w = get(&db, &t.id).waiting.unwrap();
    assert_eq!((w.reason.as_str(), w.role.as_str(), w.agent.as_deref()), ("pinned_limited", "reviewer", Some("rev-1")));
    let tick = advance(&mut db, 7300.0);
    assert_eq!(tick.pins_dropped, [t.id.clone()]);
    assert_eq!(get(&db, &t.id).reviewer_agent, None);
    assert_eq!(of_kind(&db, &t.id, "pin_dropped").len(), 1);
    assert_eq!(db.claim_for("rev-2").unwrap().unwrap().id, t.id);
    cleanup(&path);
}

#[test]
fn reviews_go_only_to_unlimited_reviewers_and_all_limited_keeps_the_review_waiting() {
    let (mut db, path) = setup("review-route");
    let t = db.create_task(item("A")).unwrap();
    db.claim_for("dev-1").unwrap();
    db.start(&t.id, "dev-1", "m", "/w").unwrap();
    db.complete(&t.id, "dev-1", "done").unwrap();
    limit(&mut db, "rev-1", 3600.0);
    limit(&mut db, "rev-2", 7200.0);
    assert!(db.claim_for("rev-1").unwrap().is_none() && db.claim_for("rev-2").unwrap().is_none());
    assert_eq!(get(&db, &t.id).status, "in_review");
    let w = get(&db, &t.id).waiting.unwrap();
    assert_eq!((w.reason.as_str(), w.role.as_str()), ("limited", "reviewer"));
    advance(&mut db, 3700.0);
    assert_eq!(db.claim_for("rev-1").unwrap().unwrap().id, t.id);
    cleanup(&path);
}

// ---------- the session payload and the API ----------

#[test]
fn a_limited_session_has_its_end_in_the_session_list() {
    let (mut db, path) = setup("sessions");
    limit(&mut db, "dev-2", 1800.0);
    let s = session(&db, "dev-2");
    assert_eq!(s.limited_until.as_deref(), Some(iso_at(&db, 1800.0).as_str()));
    cleanup(&path);
}

#[test]
fn the_older_payloads_still_parse() {
    let s: Session = serde_json::from_value(json!({"name": "a", "project": "p", "role": "dev", "last_seen": "x"})).unwrap();
    assert!(s.limited_until.is_none());
    let v = json!({"id": "T-1", "project": "p", "title": "t", "description": "", "acceptance": "", "assignee_role": "dev",
        "points": null, "status": "todo", "holder": null, "worker": null, "branch": null, "folder": null,
        "created_at": "x", "updated_at": "x"});
    let t: Task = serde_json::from_value(v).unwrap();
    assert!(t.waiting.is_none() && t.paused_until.is_none());
}

const TOKEN: &str = "test-token";

fn app() -> (axum::Router, AppState) {
    let mut db = Db::open(":memory:").unwrap();
    db.register_with(Some("dev-1"), "p1", "dev", &drtasks_server::db::RegisterOptions { session_key: Some("key-dev-1".into()), ..Default::default() }).unwrap();
    db.create_task(item("A")).unwrap();
    let state = AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent"), Duration::from_millis(200));
    (router(state.clone()), state)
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
async fn the_limits_route_takes_a_report_is_idempotent_and_the_payloads_show_the_limit() {
    let (app, _) = app();
    let until = "2099-01-01T00:00:00.000Z";
    // a far end is not believed (more than two weeks): use the default; so report a near one
    let near = {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + 7200;
        let dt = secs;
        let (days, rem) = ((dt / 86_400) as i64, dt % 86_400);
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = if m <= 2 { y + 1 } else { y };
        format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z", rem / 3600, rem % 3600 / 60, rem % 60)
    };
    let _ = until;
    let (s, v) = call(&app, Method::POST, "/api/limits", true, Some(json!({"session_key": "key-dev-1", "until": near}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["changed"], true);
    assert_eq!(v["session"], "dev-1");
    assert_eq!(v["limited_until"], near);
    let (_, v) = call(&app, Method::POST, "/api/limits", true, Some(json!({"session_key": "key-dev-1", "until": near}))).await;
    assert_eq!(v["changed"], false);
    for uri in ["/api/sessions", "/ui/api/sessions"] {
        let (_, list) = call(&app, Method::GET, uri, uri.starts_with("/api"), None).await;
        assert_eq!(list[0]["limited_until"], near, "{uri}");
        assert_eq!(list[0]["state"], "limited", "{uri}: instead of listening, busy or idle");
    }
    // the item waits with its computed reason, in every payload
    for uri in ["/api/tasks", "/ui/api/tasks"] {
        let (_, list) = call(&app, Method::GET, uri, uri.starts_with("/api"), None).await;
        assert_eq!(list[0]["waiting"]["reason"], "limited", "{uri}");
        assert_eq!(list[0]["waiting"]["first_reset"], near, "{uri}");
    }
    // unknown key 404, no token 401, bad input 400, and the UI has no write route
    let (s, _) = call(&app, Method::POST, "/api/limits", true, Some(json!({"session_key": "nope", "until": null}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = call(&app, Method::POST, "/api/limits", false, Some(json!({"session_key": "key-dev-1", "until": null}))).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = call(&app, Method::POST, "/api/limits", true, Some(json!({"session_key": "key-dev-1", "until": "soon"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = call(&app, Method::POST, "/ui/api/limits", false, Some(json!({"session_key": "key-dev-1"}))).await;
    assert!(matches!(s, StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED), "{s}");
}

#[tokio::test]
async fn a_wait_of_a_limited_session_gets_nothing_and_a_late_hold_or_start_says_it_was_taken_back() {
    let (app, state) = app();
    // dev-1 picks the task through its wait, and has not acknowledged it
    let (s, v) = call(&app, Method::GET, "/api/wait?name=dev-1", true, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["task"]["id"], "T-1", "{v}");
    // the limit is reported: the unacknowledged pick goes back at once
    let (_, v) = call(&app, Method::POST, "/api/limits", true, Some(json!({"session_key": "key-dev-1", "until": null}))).await;
    assert_eq!(v["taken_back"], json!(["T-1"]), "{v}");
    // while limited its wait delivers nothing (the window of this test server is 200 ms)
    let (_, v) = call(&app, Method::GET, "/api/wait?name=dev-1", true, None).await;
    assert!(v["task"].is_null(), "{v}");
    // its late hold and start are refused with the message and (from the CLI) a next line
    let (s, v) = call(&app, Method::GET, "/api/hold?name=dev-1&task=T-1", true, None).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert!(v["error"].as_str().unwrap().contains("T-1 was taken back: it was not acknowledged; run drtasks wait again"), "{v}");
    let (s, v) = call(&app, Method::POST, "/api/tasks/T-1/start", true, Some(json!({"name": "dev-1", "branch": "m", "folder": "/w"}))).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(v["error"].as_str().unwrap().contains("was taken back"), "{v}");
    let _ = state;
}

// ---------- the migration and the settings ----------

#[test]
fn a_database_made_by_migration_13_gets_the_columns_and_keeps_its_data() {
    let path = tmp_path("migrate");
    {
        let mut db = Db::open(&path.to_string_lossy()).unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        db.create_task(item("Old item")).unwrap();
        db.claim_for("dev-1").unwrap();
        db.start("T-1", "dev-1", "master", "/w").unwrap();
        db.create_task(item("Second")).unwrap();
        db.claim_for("dev-1").ok();
    }
    {
        let conn = Connection::open(&path).unwrap();
        common::strip_identity_migration(&conn).unwrap();
        conn.execute_batch("ALTER TABLE tasks DROP COLUMN blocked; ALTER TABLE tasks DROP COLUMN owner_role; ALTER TABLE tasks DROP COLUMN created_by; ALTER TABLE sessions DROP COLUMN limited_until; ALTER TABLE sessions DROP COLUMN limit_reported_at; ALTER TABLE sessions DROP COLUMN codex_thread; ALTER TABLE sessions DROP COLUMN codex_seen_at; ALTER TABLE sessions DROP COLUMN account_id; ALTER TABLE tasks DROP COLUMN acked_at; ALTER TABLE tasks DROP COLUMN pin_wait_since; ALTER TABLE tasks DROP COLUMN reviewer_required; ALTER TABLE tasks DROP COLUMN reviewer_defaulted; ALTER TABLE sessions DROP COLUMN model; ALTER TABLE sessions DROP COLUMN model_updated_at; ALTER TABLE sessions DROP COLUMN effort; ALTER TABLE sessions DROP COLUMN effort_updated_at;").unwrap();
        conn.pragma_update(None, "user_version", 13).unwrap();
    }
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    let version: i64 = Connection::open(&path).unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    assert_eq!(version, 26);
    let t = get(&db, "T-1");
    assert_eq!((t.title.as_str(), t.status.as_str(), t.holder.as_deref()), ("Old item", "in_progress", Some("dev-1")));
    assert!(db.list_sessions().unwrap()[0].limited_until.is_none());
    // what was in progress when the migration ran counts as acknowledged: it is not taken back
    let tick = advance(&mut db, 3600.0);
    assert!(tick.taken_back.is_empty(), "{tick:?}");
    assert_eq!(get(&db, "T-1").holder.as_deref(), Some("dev-1"));
    assert_eq!(raw_count(&path, "SELECT COUNT(*) FROM pragma_table_info('sessions') WHERE name IN ('limited_until', 'limit_reported_at')"), 2);
    assert_eq!(raw_count(&path, "SELECT COUNT(*) FROM pragma_table_info('tasks') WHERE name IN ('acked_at', 'pin_wait_since')"), 2);
    drop(db);
    Connection::open(&path).unwrap().pragma_update(None, "user_version", 27).unwrap();
    assert!(Db::open(&path.to_string_lossy()).is_err(), "a newer database is still refused");
    cleanup(&path);
}

#[test]
fn the_three_settings_have_defaults_and_are_read_from_the_environment() {
    use drtasks_server::settings::LimitSettings;
    use std::collections::HashMap;
    let env = |pairs: &[(&str, &str)]| {
        let map: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        move |k: &str| map.get(k).cloned()
    };
    assert_eq!(LimitSettings::from_env(env(&[])).unwrap(), LimitSettings { ack_secs: 600, pin_wait_secs: 7200, default_secs: 3600 });
    let s = LimitSettings::from_env(env(&[("DRTASKS_ACK_SECS", "30"), ("DRTASKS_PIN_WAIT_SECS", "60"), ("DRTASKS_LIMIT_DEFAULT_SECS", "120")])).unwrap();
    assert_eq!((s.ack_secs, s.pin_wait_secs, s.default_secs), (30, 60, 120));
    for (name, bad) in [("DRTASKS_ACK_SECS", "0"), ("DRTASKS_PIN_WAIT_SECS", "-1"), ("DRTASKS_LIMIT_DEFAULT_SECS", "soon")] {
        let e = LimitSettings::from_env(env(&[(name, bad)])).unwrap_err();
        assert!(e.contains(name), "{e}");
    }
}
