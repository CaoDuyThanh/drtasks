//! The owner role is told when a review waits with no reachable reviewer (T-61,
//! `DRTASKS_REVIEW_WAIT_SECS` and `DRTASKS_REVIEW_TIMER_RESET`). Everything runs on the test clock:
//! the tests move it with `advance` and call `review_tick`, the server's ping timer does that every
//! 30 seconds.

use drtasks_server::db::{Db, PendingNote};
use drtasks_server::settings::ReviewSettings;
use drtasks_types::{NewTask, Task};

/// dev-1 (dev, the implementer), rev-1 (reviewer), arch-1 and arch-2 (architect, project p1) and
/// arch-p2 (architect, project p2). The reviews are given to the architect role.
fn setup(wait_secs: i64, timer_reset: bool) -> Db {
    let mut db = Db::open(":memory:").unwrap();
    for (name, project, role) in [
        ("dev-1", "p1", "dev"),
        ("rev-1", "p1", "reviewer"),
        ("arch-1", "p1", "architect"),
        ("arch-2", "p1", "architect"),
        ("arch-p2", "p2", "architect"),
    ] {
        db.register(Some(name), project, role).unwrap();
    }
    db.set_review_settings(ReviewSettings { wait_secs, timer_reset, override_allowed: true });
    db.clock().freeze();
    db
}

/// A task that waits for a review by `reviewer_role`, owned by the architect role.
fn review(db: &mut Db, reviewer_role: &str) -> Task {
    db.create_task(NewTask { ready: true,
        project: "p1".into(),
        title: "A".into(),
        assignee_role: "dev".into(),
        points: Some(1.0),
        owner_role: Some("architect".into()),
        reviewer_role: Some(reviewer_role.into()),
        ..Default::default()
    })
    .unwrap()
}

/// dev-1 takes the next task, starts it and completes it: it goes to review.
fn complete_by_dev1(db: &mut Db, id: &str) {
    assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, id);
    db.start(id, "dev-1", "master", "/w").unwrap();
    db.complete(id, "dev-1", "done").unwrap();
}

fn notes(db: &mut Db, session: &str) -> Vec<PendingNote> {
    db.take_notes(session).unwrap()
}

// ---------- criterion 1: the owner role is told once, after the delay ----------

#[test]
fn with_no_reviewer_connected_the_owner_role_gets_exactly_one_note_naming_the_item_and_the_reason() {
    let mut db = setup(10, true);
    let t = review(&mut db, "reviewer");
    complete_by_dev1(&mut db, &t.id);

    assert!(db.review_tick().unwrap().is_empty(), "the timer starts now");
    db.clock().advance(5.0);
    assert!(db.review_tick().unwrap().is_empty(), "not yet: 5 of 10 seconds");
    db.clock().advance(6.0);
    let sent = db.review_tick().unwrap();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].task, t.id);
    assert_eq!(sent[0].owner_role, "architect");
    assert_eq!(sent[0].to, ["arch-1", "arch-2"], "every architect of the project, not the other project");
    assert_eq!(sent[0].reason, "no_reviewer_connected");

    for architect in ["arch-1", "arch-2"] {
        let got = notes(&mut db, architect);
        assert_eq!(got.len(), 1, "{architect}: exactly one note");
        assert_eq!(got[0].task, t.id);
        assert_eq!(got[0].from.as_deref(), Some("drtasks"));
        assert!(got[0].text.contains("T-1 waits in review"), "{}", got[0].text);
        assert!(got[0].text.contains("no reviewer of role reviewer is connected"), "{}", got[0].text);
        assert!(got[0].text.contains("drtasks show T-1"), "{}", got[0].text);
    }
    assert!(notes(&mut db, "arch-p2").is_empty(), "another project hears nothing");
    assert!(notes(&mut db, "rev-1").is_empty(), "the reviewer role is not the owner");

    // announced once: later ticks say nothing
    db.clock().advance(100.0);
    assert!(db.review_tick().unwrap().is_empty());
    assert!(notes(&mut db, "arch-1").is_empty());
}

// ---------- criterion 2: a reviewer that connects in time prevents it; a drop restarts or not ----------

// ---------- criterion 3: a busy reviewer, and wait 0, trigger nothing ----------

#[test]
fn a_wait_of_zero_switches_the_feature_off() {
    let mut db = setup(0, true);
    let t = review(&mut db, "reviewer");
    complete_by_dev1(&mut db, &t.id);
    db.clock().advance(10_000.0);
    assert!(db.review_tick().unwrap().is_empty(), "DRTASKS_REVIEW_WAIT_SECS=0 triggers none");
    assert!(notes(&mut db, "arch-1").is_empty());
}

// ---------- criterion 4: the only reviewer is the implementer: the owner is told at once ----------

// ---------- a review again (rejected, completed again) is announced again ----------

#[test]
fn a_task_rejected_and_completed_again_is_announced_again() {
    let mut db = setup(10, true);
    let t = review(&mut db, "reviewer");
    complete_by_dev1(&mut db, &t.id);
    db.review_tick().unwrap();
    db.clock().advance(11.0);
    assert_eq!(db.review_tick().unwrap().len(), 1);
    assert_eq!(notes(&mut db, "arch-1").len(), 1);

    db.reject(&t.id, "- fix A").unwrap(); // the architect's override sends it back
    assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, t.id);
    db.start(&t.id, "dev-1", "master", "/w").unwrap();
    db.complete(&t.id, "dev-1", "fixed").unwrap(); // a new review
    db.review_tick().unwrap();
    db.clock().advance(11.0);
    assert_eq!(db.review_tick().unwrap().len(), 1, "a new review, a new notice");
    assert_eq!(notes(&mut db, "arch-1").len(), 1);
}

// ---------- the settings ----------

