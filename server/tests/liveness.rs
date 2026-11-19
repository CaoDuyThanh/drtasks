//! Liveness: held items, continuation and hold state, and `stalled` in the rollup. The ping rules
//! themselves (when an item is pinged and when it is stalled) are in `ping.rs`.

use drtasks_server::db::{Db, HoldEnd, HoldState};
use drtasks_types::NewTask;
use std::path::PathBuf;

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
    std::env::temp_dir().join(format!("drtasks-live-{tag}-{}-{nanos}.db", std::process::id()))
}

fn cleanup(path: &PathBuf) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

/// A file database (so the test can change `last_seen` through a second connection) with the
/// sessions dev-1, dev-2 (role dev) and rev-1 (role reviewer) in project p1.
fn setup(tag: &str) -> (Db, PathBuf) {
    let path = tmp_path(tag);
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    for (name, role) in [("dev-1", "dev"), ("dev-2", "dev"), ("rev-1", "reviewer")] {
        db.register(Some(name), "p1", role).unwrap();
    }
    (db, path)
}

/// The item of `holder` ran for an hour without an answer to its ping, and the timeout passed.
fn stall(db: &mut Db) {
    db.clock().advance(3601.0);
    db.send_due_pings().unwrap();
    db.clock().advance(601.0);
}

fn status(db: &Db, id: &str) -> String {
    db.get_task(id).unwrap().0.status
}

fn claim(db: &mut Db, who: &str) -> Option<String> {
    db.claim_for(who).unwrap().map(|t| t.id)
}

/// dev-1 holds `id` in progress.
fn start_work(db: &mut Db, id: &str) {
    assert_eq!(claim(db, "dev-1").as_deref(), Some(id));
    db.start(id, "dev-1", "master", "/w").unwrap();
}

// ---------- stalled in the rollup ----------

#[test]
fn stalled_counts_as_active_in_the_rollup() {
    let (mut db, path) = setup("rollup");
    let e = db.create_task(container("epic", None)).unwrap().id;
    let f = db.create_task(container("feature", Some(&e))).unwrap().id;
    let s = db.create_task(container("story", Some(&f))).unwrap().id;
    let mut under = work("A", None);
    under.parent = Some(s.clone());
    let a = db.create_task(under).unwrap().id;
    start_work(&mut db, &a);
    stall(&mut db);
    assert_eq!(status(&db, &a), "stalled");
    for id in [&s, &f, &e] {
        assert_eq!(status(&db, id), "in_progress", "{id}");
    }
    cleanup(&path);
}

// ---------- holder_seen_at, held items, continuation, hold state ----------

#[test]
fn held_by_lists_what_a_session_holds_in_every_working_state() {
    let (mut db, path) = setup("held");
    let a = db.create_task(work("A", Some("reviewer"))).unwrap().id;
    let b = db.create_task(work("B", None)).unwrap().id;
    assert!(db.held_by("dev-1").unwrap().is_empty());
    assert_eq!(claim(&mut db, "dev-1").as_deref(), Some(a.as_str()));
    let held = db.held_by("dev-1").unwrap();
    assert_eq!(held.iter().map(|t| (t.id.as_str(), t.status.as_str(), t.confirmed)).collect::<Vec<_>>(), [(a.as_str(), "in_progress", false)]);
    db.start(&a, "dev-1", "master", "/w").unwrap();
    assert_eq!(db.held_by("dev-1").unwrap()[0].status, "in_progress");
    assert!(db.held_by("dev-1").unwrap()[0].confirmed);
    stall(&mut db);
    assert_eq!(db.held_by("dev-1").unwrap()[0].status, "stalled", "the computed status");
    assert!(db.held_by("dev-2").unwrap().is_empty());
    db.complete(&a, "dev-1", "done").unwrap();
    assert!(db.held_by("dev-1").unwrap().is_empty());
    // a reviewer holds a review
    assert_eq!(claim(&mut db, "rev-1").as_deref(), Some(a.as_str()));
    assert_eq!(db.held_by("rev-1").unwrap()[0].status, "reviewing");
    assert!(!db.held_by("rev-1").unwrap()[0].confirmed);
    db.review_start(&a, "rev-1", "master", "/w").unwrap();
    assert_eq!(db.held_by("rev-1").unwrap()[0].status, "reviewing");
    let _ = b;
    cleanup(&path);
}

#[test]
fn continuation_is_the_in_progress_item_or_review_a_session_still_holds() {
    let (mut db, path) = setup("continue");
    let a = db.create_task(work("A", Some("reviewer"))).unwrap().id;
    assert_eq!(db.continuation_for("dev-1").unwrap(), None);
    assert_eq!(claim(&mut db, "dev-1").as_deref(), Some(a.as_str()));
    assert_eq!(db.continuation_for("dev-1").unwrap(), None, "unconfirmed is re-delivered by claim, not a continuation");
    db.start(&a, "dev-1", "master", "/w").unwrap();
    let c = db.continuation_for("dev-1").unwrap().expect("in progress");
    assert_eq!((c.id.as_str(), c.status.as_str()), (a.as_str(), "in_progress"));
    stall(&mut db);
    assert_eq!(db.continuation_for("dev-1").unwrap().unwrap().status, "stalled");
    assert_eq!(db.continuation_for("dev-2").unwrap(), None);
    db.complete(&a, "dev-1", "done").unwrap();
    assert_eq!(db.continuation_for("dev-1").unwrap(), None);
    assert_eq!(claim(&mut db, "rev-1").as_deref(), Some(a.as_str()));
    assert_eq!(db.continuation_for("rev-1").unwrap(), None);
    db.review_start(&a, "rev-1", "master", "/w").unwrap();
    assert_eq!(db.continuation_for("rev-1").unwrap().unwrap().status, "reviewing");
    assert!(matches!(db.continuation_for("ghost"), Err(drtasks_server::db::DbError::NotFound(_))));
    cleanup(&path);
}

#[test]
fn hold_state_says_held_or_why_the_hold_ended() {
    let (mut db, path) = setup("holdstate");
    let a = db.create_task(work("A", Some("reviewer"))).unwrap().id;
    let b = db.create_task(work("B", None)).unwrap().id;
    // not held at all yet
    assert_eq!(db.hold_state("dev-1", &a).unwrap(), HoldState::Ended(HoldEnd::NotHeld));
    assert_eq!(claim(&mut db, "dev-1").as_deref(), Some(a.as_str()));
    assert_eq!(db.hold_state("dev-1", &a).unwrap(), HoldState::Held);
    assert_eq!(db.hold_state("dev-2", &a).unwrap(), HoldState::Ended(HoldEnd::NotHeld), "held by somebody else");
    db.start(&a, "dev-1", "master", "/w").unwrap();
    assert_eq!(db.hold_state("dev-1", &a).unwrap(), HoldState::Held);
    // completing ends it
    db.complete(&a, "dev-1", "done").unwrap();
    assert_eq!(db.hold_state("dev-1", &a).unwrap(), HoldState::Ended(HoldEnd::Completed));
    // releasing ends it
    assert_eq!(claim(&mut db, "dev-1").as_deref(), Some(b.as_str()));
    db.start(&b, "dev-1", "master", "/w").unwrap();
    db.release(&b, "dev-1").unwrap();
    assert_eq!(db.hold_state("dev-1", &b).unwrap(), HoldState::Ended(HoldEnd::Released));
    // a reviewer's hold: held while reviewing, completed by a decision, released by release-review
    assert_eq!(claim(&mut db, "rev-1").as_deref(), Some(a.as_str()));
    db.review_start(&a, "rev-1", "master", "/w").unwrap();
    assert_eq!(db.hold_state("rev-1", &a).unwrap(), HoldState::Held);
    db.release_review(&a, "rev-1").unwrap();
    assert_eq!(db.hold_state("rev-1", &a).unwrap(), HoldState::Ended(HoldEnd::Released));
    assert_eq!(claim(&mut db, "rev-1").as_deref(), Some(a.as_str()));
    db.review_start(&a, "rev-1", "master", "/w").unwrap();
    db.approve_as(&a, Some("rev-1"), Some("ok")).unwrap();
    assert_eq!(db.hold_state("rev-1", &a).unwrap(), HoldState::Ended(HoldEnd::Completed));
    // the architect's override is not the session's own end
    let mut urgent = work("C", Some("reviewer"));
    urgent.priority = Some(5); // ahead of the released B that is back in the queue
    let c = db.create_task(urgent).unwrap().id;
    assert_eq!(claim(&mut db, "dev-1").as_deref(), Some(c.as_str()));
    db.start(&c, "dev-1", "master", "/w").unwrap();
    db.complete(&c, "dev-1", "done").unwrap();
    assert_eq!(claim(&mut db, "rev-1").as_deref(), Some(c.as_str()));
    db.review_start(&c, "rev-1", "master", "/w").unwrap();
    db.approve(&c, None).unwrap();
    assert_eq!(db.hold_state("rev-1", &c).unwrap(), HoldState::Ended(HoldEnd::NotHeld));
    assert_eq!(HoldEnd::Completed.as_str(), "completed");
    assert_eq!(HoldEnd::Released.as_str(), "released");
    assert_eq!(HoldEnd::NotHeld.as_str(), "not_held");
    // unknown ids
    assert!(matches!(db.hold_state("dev-1", "T-99"), Err(drtasks_server::db::DbError::NotFound(_))));
    assert!(matches!(db.hold_state("ghost", &a), Err(drtasks_server::db::DbError::NotFound(_))));
    cleanup(&path);
}

#[test]
fn an_unregistered_session_name_is_not_found_everywhere() {
    let (db, path) = setup("ghost");
    assert!(matches!(db.touch_session("ghost"), Err(drtasks_server::db::DbError::NotFound(_))));
    assert!(db.held_by("ghost").unwrap().is_empty());
    cleanup(&path);
}
