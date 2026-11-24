//! Reviewer-role routing: a completed item with a reviewer role is handed to an idle reviewer.

use drtasks_server::db::{AssignChange, Db, DbError, RegisterOptions};
use drtasks_types::NewTask;
use rusqlite::Connection;
use std::collections::HashSet;
use std::path::PathBuf;

fn work(title: &str, reviewer_role: Option<&str>) -> NewTask {
    NewTask { ready: true,
        project: "p1".into(),
        title: title.into(),
        description: "d".into(),
        acceptance: "a".into(),
        assignee_role: "dev".into(),
        points: Some(1.0),
        kind: None,
        parent: None,
        tags: None,
        agent: None,
        priority: None,
        depends_on: None,
        reviewer_role: reviewer_role.map(String::from),
        reviewer_agent: None,
        found_in: None,
        owner_role: Some("architect".into()),
        name: None,
        issue: None,
    }
}

/// dev-1 and dev-2 (role dev), rev-1 and rev-2 (role reviewer), all in project p1.
fn setup() -> Db {
    let mut db = Db::open(":memory:").unwrap();
    for (name, role) in [("dev-1", "dev"), ("dev-2", "dev"), ("rev-1", "reviewer"), ("rev-2", "reviewer")] {
        db.register(Some(name), "p1", role).unwrap();
    }
    db
}

fn claim(db: &mut Db, who: &str) -> Option<String> {
    db.claim_for(who).unwrap().map(|t| t.id)
}

fn status(db: &Db, id: &str) -> String {
    db.get_task(id).unwrap().0.status
}

fn conflict(r: Result<impl std::fmt::Debug, DbError>) -> String {
    match r {
        Err(DbError::Conflict(m)) => m,
        other => panic!("expected Conflict, got {other:?}"),
    }
}

fn invalid(r: Result<impl std::fmt::Debug, DbError>) -> String {
    match r {
        Err(DbError::Invalid(m)) => m,
        other => panic!("expected Invalid, got {other:?}"),
    }
}

/// `who` implements the item: claim (must be `id`), start, complete.
fn implement(db: &mut Db, who: &str, id: &str) {
    assert_eq!(claim(db, who).as_deref(), Some(id), "{who} should be handed {id}");
    db.start(id, who, "feature-x", "/work/impl").unwrap();
    db.complete(id, who, "implemented").unwrap();
}

fn session_ids(db: &Db, v: &[&str]) -> HashSet<String> {
    v.iter().map(|name| db.session_by_name(name).unwrap().id).collect()
}

// ---------- routing of reviews ----------

#[test]
fn a_completed_item_with_a_reviewer_role_goes_only_to_an_idle_session_of_that_role_and_project() {
    let mut db = setup();
    db.register(Some("far-rev"), "p2", "reviewer").unwrap();
    let t = db.create_task(work("A", Some("reviewer"))).unwrap();
    assert_eq!(t.reviewer_role.as_deref(), Some("reviewer"));
    implement(&mut db, "dev-1", &t.id);
    let done_impl = db.get_task(&t.id).unwrap().0;
    assert_eq!((done_impl.status.as_str(), done_impl.reviewer.clone(), done_impl.holder.clone()), ("in_review", None, None));

    // sessions of another role, and a reviewer of another project, get nothing
    assert_eq!(claim(&mut db, "dev-2"), None);
    assert_eq!(claim(&mut db, "far-rev"), None);
    assert_eq!(status(&db, &t.id), "in_review");

    // an idle reviewer of the same project gets it, and it asks the person to confirm
    let got = db.claim_for("rev-1").unwrap().unwrap();
    assert_eq!(got.id, t.id);
    assert_eq!((got.status.as_str(), got.reviewer.as_deref()), ("reviewing", Some("rev-1")));
    assert!(!got.confirmed, "picked, not confirmed yet");
    let events = db.get_task(&t.id).unwrap().1;
    let assigned = events.iter().find(|e| e.kind == "review_assigned").expect("a review_assigned event");
    assert_eq!(assigned.session.as_deref(), Some("rev-1"));
    // asking again re-delivers the same review; nobody else gets it
    assert_eq!(claim(&mut db, "rev-1"), Some(t.id.clone()));
    assert_eq!(claim(&mut db, "rev-2"), None);
}

#[test]
fn a_session_never_reviews_what_it_implemented() {
    let mut db = setup();
    // the reviewer role is the dev role, so both devs are eligible reviewers in principle
    let t = db.create_task(work("A", Some("dev"))).unwrap();
    implement(&mut db, "dev-1", &t.id);
    assert_eq!(claim(&mut db, "dev-1"), None, "dev-1 implemented it");
    assert_eq!(status(&db, &t.id), "in_review");
    // a new implementation task is offered to dev-1, not the review it must not take
    let b = db.create_task(work("B", None)).unwrap();
    assert_eq!(claim(&mut db, "dev-1"), Some(b.id.clone()));
    // dev-2 prefers finishing the review in flight over starting new work
    assert_eq!(claim(&mut db, "dev-2"), Some(t.id.clone()));
    assert_eq!(status(&db, &t.id), "reviewing");
}

#[test]
fn two_reviewers_one_item_exactly_one_gets_it() {
    let mut db = setup();
    let t = db.create_task(work("A", Some("reviewer"))).unwrap();
    implement(&mut db, "dev-1", &t.id);
    let r1 = claim(&mut db, "rev-1");
    let r2 = claim(&mut db, "rev-2");
    assert_eq!(r1.is_some() as u8 + r2.is_some() as u8, 1, "{r1:?} {r2:?}");
}

#[test]
fn a_reviewer_pin_is_respected() {
    let mut db = setup();
    let mut n = work("A", Some("reviewer"));
    n.reviewer_agent = Some("rev-2".into());
    let t = db.create_task(n).unwrap();
    assert_eq!(t.reviewer_agent.as_deref(), Some("rev-2"));
    implement(&mut db, "dev-1", &t.id);
    assert_eq!(claim(&mut db, "rev-1"), None, "pinned to rev-2, even though rev-1 asks first");
    assert_eq!(claim(&mut db, "rev-2"), Some(t.id));
}

#[test]
fn a_busy_reviewer_holds_back_nobody_elses_items_but_pinned_ones_wait_for_it() {
    let mut db = setup();
    let a = db.create_task(work("A", Some("reviewer"))).unwrap().id;
    let b = db.create_task(work("B", Some("reviewer"))).unwrap().id;
    let mut pinned = work("C pinned to rev-1", Some("reviewer"));
    pinned.reviewer_agent = Some("rev-1".into());
    let c = db.create_task(pinned).unwrap().id;
    for id in [&a, &b, &c] {
        implement(&mut db, if id == &a { "dev-1" } else { "dev-2" }, id);
    }
    // rev-1 takes A and starts reviewing it: it is busy now
    assert_eq!(claim(&mut db, "rev-1"), Some(a.clone()));
    db.review_start(&a, "rev-1", "feature-x", "/work/review").unwrap();
    assert_eq!(claim(&mut db, "rev-1"), None, "a reviewer holding a review gets nothing more");
    // B is not held back: rev-2 gets it; C stays for rev-1 even though rev-2 is idle
    assert_eq!(claim(&mut db, "rev-2"), Some(b.clone()));
    db.release_review(&b, "rev-2").unwrap();
    assert_eq!(claim(&mut db, "rev-2"), Some(b));
    assert_eq!(status(&db, &c), "in_review");
}

#[test]
fn reviews_follow_priority_then_creation_order() {
    let mut db = setup();
    let mut low = work("low", Some("reviewer"));
    low.priority = Some(0);
    let mut high = work("high", Some("reviewer"));
    high.priority = Some(5);
    let mut mid = work("mid", Some("reviewer"));
    mid.priority = Some(0);
    let (low, high, mid) = (
        db.create_task(low).unwrap().id,
        db.create_task(high).unwrap().id,
        db.create_task(mid).unwrap().id,
    );
    // implementation honours the same order
    for id in [&high, &low, &mid] {
        implement(&mut db, "dev-1", id);
    }
    let mut order = Vec::new();
    for _ in 0..3 {
        let id = claim(&mut db, "rev-1").expect("a review");
        db.review_start(&id, "rev-1", "b", "/f").unwrap();
        db.approve_as(&id, Some("rev-1"), None).unwrap();
        order.push(id);
    }
    assert_eq!(order, vec![high, low, mid]);
}

// ---------- the review itself ----------

#[test]
fn review_start_then_approve_by_the_reviewer_finishes_the_item() {
    let mut db = setup();
    let t = db.create_task(work("A", Some("reviewer"))).unwrap().id;
    implement(&mut db, "dev-1", &t);
    assert_eq!(claim(&mut db, "rev-1"), Some(t.clone()));

    // a picked review is `reviewing` at once; review-start only records the confirmation
    assert_eq!(status(&db, &t), "reviewing");
    // only the assigned reviewer can start
    conflict(db.review_start(&t, "rev-2", "b", "/f"));
    let started = db.review_start(&t, "rev-1", "feature-x", "/work/review").unwrap();
    assert_eq!(started.status, "reviewing");
    assert_eq!(started.review_branch.as_deref(), Some("feature-x"));
    assert_eq!(started.review_folder.as_deref(), Some("/work/review"));
    assert_eq!(started.branch.as_deref(), Some("feature-x"), "the implementer's branch is kept");
    assert_eq!(db.review_start(&t, "rev-1", "feature-x", "/work/review").unwrap().status, "reviewing"); // confirming again is fine

    // another session cannot decide, with or without a reviewer role
    let m = conflict(db.approve_as(&t, Some("rev-2"), Some("ok")));
    assert!(m.contains("rev-1"), "{m}");
    conflict(db.reject_as(&t, Some("dev-1"), "no"));
    assert_eq!(status(&db, &t), "reviewing");

    let done = db.approve_as(&t, Some("rev-1"), Some("looks good")).unwrap();
    assert_eq!(done.status, "done");
    let events = db.get_task(&t).unwrap().1;
    let kinds: Vec<&str> = events.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(kinds, ["created", "assigned", "started", "completed", "review_assigned", "review_started", "review_started", "approved"]);
    let approved = events.last().unwrap();
    assert_eq!((approved.session.as_deref(), approved.text.as_deref()), (Some("rev-1"), Some("looks good")));
    assert_eq!(events[5].session.as_deref(), Some("rev-1"));
}

#[test]
fn reject_by_the_reviewer_returns_the_item_to_todo_for_the_implementer() {
    let mut db = setup();
    let t = db.create_task(work("A", Some("reviewer"))).unwrap().id;
    implement(&mut db, "dev-1", &t);
    claim(&mut db, "rev-1");
    db.review_start(&t, "rev-1", "b", "/f").unwrap();
    let back = db.reject_as(&t, Some("rev-1"), "- fix the tests\n- rename x").unwrap();
    assert_eq!((back.status.as_str(), back.reviewer.clone(), back.holder.clone()), ("todo", None, None));
    assert_eq!(back.worker.as_deref(), Some("dev-1"));
    assert_eq!(back.review_branch, None, "the review is over");
    let rejected = db.get_task(&t).unwrap().1.into_iter().find(|e| e.kind == "rejected").unwrap();
    assert_eq!((rejected.session.as_deref(), rejected.text.as_deref()), (Some("rev-1"), Some("- fix the tests\n- rename x")));
    // the reviewer is free again (the rejected item is back in the queue, so give B priority)
    let mut b = work("B", Some("reviewer"));
    b.priority = Some(5);
    let other = db.create_task(b).unwrap().id;
    implement(&mut db, "dev-2", &other);
    assert_eq!(claim(&mut db, "rev-1"), Some(other));
}

#[test]
fn release_review_gives_the_review_back_to_the_queue() {
    let mut db = setup();
    let t = db.create_task(work("A", Some("reviewer"))).unwrap().id;
    implement(&mut db, "dev-1", &t);
    claim(&mut db, "rev-1");
    conflict(db.release_review(&t, "rev-2")); // not the reviewer
    let back = db.release_review(&t, "rev-1").unwrap();
    assert_eq!((back.status.as_str(), back.reviewer), ("in_review", None));
    assert!(db.get_task(&t).unwrap().1.iter().any(|e| e.kind == "review_released" && e.session.as_deref() == Some("rev-1")));
    conflict(db.release_review(&t, "rev-1")); // not held any more
    // after review-start it can be released too, and rev-2 may take it
    assert_eq!(claim(&mut db, "rev-2"), Some(t.clone()));
    db.review_start(&t, "rev-2", "b", "/f").unwrap();
    db.release_review(&t, "rev-2").unwrap();
    assert_eq!(claim(&mut db, "rev-1"), Some(t));
}

#[test]
fn without_a_name_the_architect_override_works_with_and_without_a_reviewer_role() {
    let mut db = setup();
    // 1. manual review (no reviewer role): exactly as before
    let manual = db.create_task(work("manual", None)).unwrap().id;
    implement(&mut db, "dev-1", &manual);
    assert_eq!(claim(&mut db, "rev-1"), None, "no reviewer role: nobody is routed to it");
    conflict(db.approve_as(&manual, Some("rev-1"), None)); // a --name on a manual item is a conflict
    assert_eq!(db.approve(&manual, Some("fine")).unwrap().status, "done");

    // 2. with a reviewer role, at every point of the review
    // (stage, the reviewer confirmed with the person, the architect's decision)
    for (stage, confirmed, decision) in [
        ("in_review", false, "approve"),
        ("reviewing", false, "reject"),
        ("reviewing", true, "approve"),
    ] {
        let t = db.create_task(work(stage, Some("reviewer"))).unwrap().id;
        implement(&mut db, "dev-1", &t);
        if stage != "in_review" {
            assert_eq!(claim(&mut db, "rev-1"), Some(t.clone()));
        }
        if confirmed {
            db.review_start(&t, "rev-1", "b", "/f").unwrap();
        }
        assert_eq!(status(&db, &t), stage);
        let after = if decision == "approve" { db.approve(&t, None).unwrap() } else { db.reject(&t, "no").unwrap() };
        assert_eq!(after.status, if decision == "approve" { "done" } else { "todo" }, "{stage}");
        assert_eq!(after.reviewer.as_deref().filter(|_| decision == "reject"), None, "{stage}: reject clears the reviewer");
        if decision == "reject" {
            // the rejected item is back in the queue: finish it so the next stage starts clean
            implement(&mut db, "dev-1", &t);
            assert_eq!(db.approve(&t, None).unwrap().status, "done");
        }
    }
    // the reviewer that held a review the architect overrode is free again
    assert_eq!(claim(&mut db, "rev-1"), None);
    // approve on an item that is not in review stays a conflict
    let todo = db.create_task(work("todo", None)).unwrap().id;
    conflict(db.approve(&todo, None));
    conflict(db.reject(&todo, "x"));
}

// ---------- rejected items prefer the implementer ----------

#[test]
fn a_rejected_item_is_offered_first_to_its_listening_implementer() {
    let mut db = setup();
    let t = db.create_task(work("A", None)).unwrap().id;
    implement(&mut db, "dev-1", &t);
    db.reject(&t, "fix").unwrap();

    let both = session_ids(&db, &["dev-1", "dev-2"]);
    // dev-1 implemented it and is waiting: dev-2 does not get it, dev-1 does
    let dev1 = db.session_by_name("dev-1").unwrap().id;
    let dev2 = db.session_by_name("dev-2").unwrap().id;
    assert!(db.claim_for_listening(&dev2, &both).unwrap().is_none());
    assert_eq!(db.claim_for_listening(&dev1, &both).unwrap().map(|t| t.id), Some(t.clone()));
    db.release(&t, "dev-1").unwrap(); // a release is not a rejection: no preference any more
    assert_eq!(db.claim_for_listening(&dev2, &both).unwrap().map(|t| t.id), Some(t));
}

#[test]
fn a_rejected_item_goes_to_any_idle_session_when_the_implementer_is_not_listening() {
    let mut db = setup();
    let t = db.create_task(work("A", None)).unwrap().id;
    implement(&mut db, "dev-1", &t);
    db.reject(&t, "fix").unwrap();
    // dev-1 is not waiting (not in the listening set): dev-2 takes it
    let only_dev2 = session_ids(&db, &["dev-2"]);
    let dev2 = db.session_by_name("dev-2").unwrap().id;
    assert_eq!(db.claim_for_listening(&dev2, &only_dev2).unwrap().map(|t| t.id), Some(t.clone()));
    // and without any listening information the old behaviour holds
    db.release(&t, "dev-2").unwrap();
    assert_eq!(claim(&mut db, "dev-1"), Some(t));
}

#[test]
fn a_rejected_item_does_not_wait_for_its_implementer_after_their_role_changes() {
    let mut db = setup();
    let t = db.create_task(work("A", None)).unwrap().id;
    implement(&mut db, "dev-1", &t);
    db.reject(&t, "fix").unwrap();
    db.register(Some("dev-1"), "p1", "reviewer").unwrap();

    let waiting = db.get_task(&t).unwrap().0.waiting.unwrap();
    assert_eq!((waiting.reason.as_str(), waiting.role.as_str()), ("not_listening", "dev"));
    let both = session_ids(&db, &["dev-1", "dev-2"]);
    let dev2 = db.session_by_name("dev-2").unwrap().id;
    assert_eq!(db.claim_for_listening(&dev2, &both).unwrap().map(|task| task.id), Some(t));
}

#[test]
fn a_rejected_item_does_not_wait_for_its_implementer_after_they_change_projects() {
    let mut db = setup();
    let t = db.create_task(work("A", None)).unwrap().id;
    implement(&mut db, "dev-1", &t);
    db.reject(&t, "fix").unwrap();
    db.register(Some("dev-1"), "p2", "dev").unwrap();

    let both = session_ids(&db, &["dev-1", "dev-2"]);
    let dev2 = db.session_by_name("dev-2").unwrap().id;
    assert_eq!(db.claim_for_listening(&dev2, &both).unwrap().map(|task| task.id), Some(t));
}

#[test]
fn a_rejected_item_can_be_reassigned_to_its_pin_while_the_old_worker_listens() {
    let mut db = setup();
    let t = db.create_task(work("A", None)).unwrap().id;
    implement(&mut db, "dev-1", &t);
    db.reject(&t, "fix").unwrap();
    db.assign(&t, Some(Some("dev-2")), None).unwrap();

    let waiting = db.get_task(&t).unwrap().0.waiting.unwrap();
    assert_eq!((waiting.reason.as_str(), waiting.agent.as_deref()), ("pinned_not_listening", Some("dev-2")));
    let both = session_ids(&db, &["dev-1", "dev-2"]);
    let dev2 = db.session_by_name("dev-2").unwrap().id;
    assert_eq!(db.claim_for_listening(&dev2, &both).unwrap().map(|task| task.id), Some(t));
}

#[test]
fn a_limited_implementer_does_not_reserve_a_rejected_item() {
    let mut db = setup();
    db.register_with(
        Some("dev-1"),
        "p1",
        "dev",
        &RegisterOptions { session_key: Some("key-dev-1".into()), ..Default::default() },
    )
    .unwrap();
    let t = db.create_task(work("A", None)).unwrap().id;
    implement(&mut db, "dev-1", &t);
    db.reject(&t, "fix").unwrap();
    db.report_limit("key-dev-1", Some("2099-01-01T00:00:00.000Z")).unwrap();

    let both = session_ids(&db, &["dev-1", "dev-2"]);
    let dev2 = db.session_by_name("dev-2").unwrap().id;
    assert_eq!(db.claim_for_listening(&dev2, &both).unwrap().map(|task| task.id), Some(t));
}

#[test]
fn a_previous_worker_holding_work_does_not_reserve_a_rejected_item() {
    let mut db = setup();
    let rejected = db.create_task(work("Rejected", None)).unwrap().id;
    implement(&mut db, "dev-1", &rejected);
    db.reject(&rejected, "fix").unwrap();

    let busy = db.create_task(work("Current work", None)).unwrap().id;
    db.assign(&busy, None, Some(10)).unwrap();
    assert_eq!(claim(&mut db, "dev-1"), Some(busy));

    let both = session_ids(&db, &["dev-1", "dev-2"]);
    let dev2 = db.session_by_name("dev-2").unwrap().id;
    assert_eq!(db.claim_for_listening(&dev2, &both).unwrap().map(|task| task.id), Some(rejected));
}

#[test]
fn a_previous_worker_reviewing_another_item_does_not_reserve_a_rejected_item() {
    let mut db = setup();
    let rejected = db.create_task(work("Rejected", None)).unwrap().id;
    implement(&mut db, "dev-1", &rejected);

    let mut review = work("Current review", Some("dev"));
    review.agent = Some("dev-2".into());
    review.priority = Some(10);
    let review = db.create_task(review).unwrap().id;
    implement(&mut db, "dev-2", &review);
    assert_eq!(claim(&mut db, "dev-1"), Some(review));
    db.reject(&rejected, "fix").unwrap();

    let both = session_ids(&db, &["dev-1", "dev-2"]);
    let dev2 = db.session_by_name("dev-2").unwrap().id;
    assert_eq!(db.claim_for_listening(&dev2, &both).unwrap().map(|task| task.id), Some(rejected));
}

#[test]
fn the_preference_only_covers_rejected_items_and_the_latest_implementer() {
    let mut db = setup();
    let a = db.create_task(work("A", None)).unwrap().id;
    implement(&mut db, "dev-1", &a);
    db.reject(&a, "fix").unwrap();
    let b = db.create_task(work("B (unrelated, newer)", None)).unwrap().id;
    let both = session_ids(&db, &["dev-1", "dev-2"]);
    let dev1 = db.session_by_name("dev-1").unwrap().id;
    let dev2 = db.session_by_name("dev-2").unwrap().id;
    // dev-2 skips A (preferred for dev-1) and gets the unrelated B
    assert_eq!(db.claim_for_listening(&dev2, &both).unwrap().map(|t| t.id), Some(b.clone()));
    // dev-1 implemented A again? no: dev-2 does it after dev-1 stops listening, is rejected again,
    // and the preference moves to dev-2
    db.release(&b, "dev-2").unwrap();
    let only_dev2 = session_ids(&db, &["dev-2"]);
    assert_eq!(db.claim_for_listening(&dev2, &only_dev2).unwrap().map(|t| t.id), Some(a.clone()));
    db.start(&a, "dev-2", "b", "/f").unwrap();
    db.complete(&a, "dev-2", "again").unwrap();
    db.reject(&a, "still wrong").unwrap();
    assert!(db.claim_for_listening(&dev1, &both).unwrap().map(|t| t.id) != Some(a.clone()), "now dev-2 is preferred");
    assert_eq!(db.claim_for_listening(&dev2, &both).unwrap().map(|t| t.id), Some(a));
}

// ---------- re-delivery, rollup, status filter ----------

fn tmp_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("drtasks-review-{tag}-{}-{nanos}.db", std::process::id()))
}

fn cleanup(path: &PathBuf) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

#[test]
fn a_review_that_is_picked_but_not_confirmed_is_redelivered_after_a_restart() {
    let path = tmp_path("redeliver");
    let p = path.to_string_lossy().to_string();
    let id = {
        let mut db = Db::open(&p).unwrap();
        for (n, r) in [("dev-1", "dev"), ("rev-1", "reviewer"), ("rev-2", "reviewer")] {
            db.register(Some(n), "p1", r).unwrap();
        }
        let t = db.create_task(work("A", Some("reviewer"))).unwrap().id;
        implement(&mut db, "dev-1", &t);
        assert_eq!(claim(&mut db, "rev-1"), Some(t.clone()));
        t
        // db dropped here: a server restart
    };
    let mut db = Db::open(&p).unwrap();
    let again = db.claim_for("rev-1").unwrap().unwrap();
    assert_eq!((again.id.as_str(), again.status.as_str(), again.reviewer.as_deref()), (id.as_str(), "reviewing", Some("rev-1")));
    assert_eq!(claim(&mut db, "rev-2"), None, "never given to another reviewer");
    // and after review-start the review survives a restart as well
    db.review_start(&id, "rev-1", "b", "/f").unwrap();
    drop(db);
    let mut db = Db::open(&p).unwrap();
    assert_eq!(status(&db, &id), "reviewing");
    assert_eq!(claim(&mut db, "rev-1"), None, "a session in the middle of a review gets nothing new");
    assert_eq!(db.approve_as(&id, Some("rev-1"), None).unwrap().status, "done");
    drop(db);
    cleanup(&path);
}

#[test]
fn review_states_count_as_active_in_the_rollup_and_in_the_status_filter() {
    let mut db = setup();
    let container = |db: &mut Db, kind: &str, parent: Option<&str>| {
        let mut c = work(kind, None);
        c.kind = Some(kind.into());
        c.assignee_role = String::new();
        c.points = None;
        c.parent = parent.map(String::from);
        db.create_task(c).unwrap().id
    };
    let e = container(&mut db, "epic", None);
    let f = container(&mut db, "feature", Some(&e));
    let s = container(&mut db, "story", Some(&f));
    let mut under = work("B", Some("reviewer"));
    under.parent = Some(s.clone());
    let b = db.create_task(under).unwrap().id;
    for st in [&s, &f, &e] {
        assert_eq!(status(&db, st), "todo");
    }

    implement(&mut db, "dev-1", &b);
    for st in [&s, &f, &e] {
        assert_eq!(status(&db, st), "in_progress", "in_review counts as active: {st}");
    }
    assert_eq!(claim(&mut db, "rev-1"), Some(b.clone()));
    for st in [&s, &f, &e] {
        assert_eq!(status(&db, st), "in_progress", "a picked review is active: {st}");
    }
    let ids = |db: &Db, st: &str| -> Vec<String> { db.list_tasks(None, Some(st)).unwrap().into_iter().map(|t| t.id).collect() };
    assert_eq!(ids(&db, "awaiting_review_confirmation"), vec![b.clone()]);
    db.review_start(&b, "rev-1", "b", "/f").unwrap();
    for st in [&s, &f, &e] {
        assert_eq!(status(&db, st), "in_progress", "reviewing is active: {st}");
    }
    assert_eq!(ids(&db, "reviewing"), vec![b.clone()]);
    assert!(ids(&db, "in_review").is_empty());
    assert_eq!(ids(&db, "awaiting_review_confirmation"), vec![b.clone()], "the old name is an alias of reviewing");
    db.approve_as(&b, Some("rev-1"), None).unwrap();
    for st in [&s, &f, &e] {
        assert_eq!(status(&db, st), "done", "{st}");
    }
}

// ---------- validation, assign and found_in ----------

#[test]
fn reviewer_fields_are_validated_on_create() {
    let mut db = setup();
    // containers have no reviewer
    let mut c = work("E", Some("reviewer"));
    c.kind = Some("epic".into());
    c.assignee_role = String::new();
    c.points = None;
    assert!(invalid(db.create_task(c)).contains("epic"));
    // a reviewer pin needs a reviewer role
    let mut n = work("A", None);
    n.reviewer_agent = Some("rev-1".into());
    assert!(invalid(db.create_task(n)).contains("reviewer role"));
    // bad pin name, and a registered session with another role
    let mut n = work("A", Some("reviewer"));
    n.reviewer_agent = Some("bad name".into());
    assert!(invalid(db.create_task(n)).contains("agent"));
    let mut n = work("A", Some("reviewer"));
    n.reviewer_agent = Some("dev-2".into());
    assert_eq!(invalid(db.create_task(n)), "agent dev-2 has role dev, the review needs role reviewer");
    // a blank reviewer role is no reviewer role; an unregistered pin is accepted
    let blank = db.create_task(work("blank", Some("   "))).unwrap();
    assert_eq!(blank.reviewer_role.as_deref(), Some("architect"), "a blank role is no role: the owner role is the default");
    let mut n = work("later", Some("reviewer"));
    n.reviewer_agent = Some("rev-9".into());
    assert!(db.create_task(n).is_ok());
    assert_eq!(db.list_tasks(None, None).unwrap().len(), 2, "failed creates leave nothing behind");
}

#[test]
fn assign_can_set_and_clear_the_reviewer_role_and_pin_while_todo_only() {
    let mut db = setup();
    let t = db.create_task(work("A", None)).unwrap().id;
    let a = db.assign_with(&t, &AssignChange { reviewer_role: Some(Some("reviewer".into())), ..Default::default() }).unwrap();
    assert_eq!(a.reviewer_role.as_deref(), Some("reviewer"));
    let a = db.assign_with(&t, &AssignChange { reviewer_agent: Some(Some("rev-2".into())), ..Default::default() }).unwrap();
    assert_eq!(a.reviewer_agent.as_deref(), Some("rev-2"));
    let m = invalid(db.assign_with(&t, &AssignChange { reviewer_agent: Some(Some("dev-1".into())), ..Default::default() }));
    assert_eq!(m, "agent dev-1 has role dev, the review needs role reviewer");
    // a new task always keeps a reviewer role: clearing it is refused and the pin stays
    let m = invalid(db.assign_with(&t, &AssignChange { reviewer_role: Some(None), ..Default::default() }));
    assert!(m.contains("needs a reviewer role") && m.contains("--reviewer-role"), "{m}");
    assert_eq!(db.get_task(&t).unwrap().0.reviewer_agent.as_deref(), Some("rev-2"));
    let kinds: Vec<(String, Option<String>)> = db
        .get_task(&t)
        .unwrap()
        .1
        .into_iter()
        .filter(|e| e.kind.starts_with("reviewer_"))
        .map(|e| (e.kind, e.text))
        .collect();
    let ev = |k: &str, t: &str| (k.to_string(), Some(t.to_string()));
    assert_eq!(kinds, vec![ev("reviewer_role", "reviewer"), ev("reviewer_agent", "rev-2")]);
    // a held task cannot change them; the plain assign() wrapper still works for agent and priority
    db.assign(&t, None, Some(2)).unwrap();
    assert_eq!(claim(&mut db, "dev-1"), Some(t.clone()));
    let m = conflict(db.assign_with(&t, &AssignChange { reviewer_role: Some(Some("qa".into())), reviewer_agent: Some(None), ..Default::default() }));
    assert!(m.contains("held by dev-1"), "{m}");
    // containers cannot have one
    let mut c = work("E", None);
    c.kind = Some("epic".into());
    c.assignee_role = String::new();
    c.points = None;
    let e = db.create_task(c).unwrap().id;
    assert!(invalid(db.assign_with(&e, &AssignChange { reviewer_role: Some(Some("reviewer".into())), ..Default::default() })).contains("epic"));
}

#[test]
fn found_in_is_stored_and_validated_and_changes_no_behaviour() {
    let mut db = setup();
    let story_item = db.create_task(work("reviewed item", Some("reviewer"))).unwrap().id;
    let mut bug = work("bug found in review", None);
    bug.kind = Some("bug".into());
    bug.found_in = Some(story_item.clone());
    let bug = db.create_task(bug).unwrap();
    assert_eq!(bug.found_in.as_deref(), Some(story_item.as_str()));
    assert_eq!(db.get_task(&bug.id).unwrap().0.found_in.as_deref(), Some(story_item.as_str()));
    assert_eq!(db.list_tasks(None, None).unwrap()[1].found_in.as_deref(), Some(story_item.as_str()));
    assert_eq!(bug.status, "todo", "no behaviour change: no dependency, not blocked");

    let mut bad = work("x", None);
    bad.found_in = Some("T-99".into());
    assert!(invalid(db.create_task(bad)).contains("T-99"));
    let mut bad = work("x", None);
    bad.found_in = Some("banana".into());
    assert!(invalid(db.create_task(bad)).contains("banana"));
    db.register(Some("other"), "p2", "dev").unwrap();
    let other = db.create_task(NewTask { ready: true, project: "p2".into(), ..work("other project", None) }).unwrap().id;
    let mut bad = work("x", None);
    bad.found_in = Some(other);
    assert!(invalid(db.create_task(bad)).contains("p2"));
    let mut epic = work("E", None);
    epic.kind = Some("epic".into());
    epic.assignee_role = String::new();
    epic.points = None;
    epic.found_in = Some(story_item);
    assert!(invalid(db.create_task(epic)).contains("found-in"));
}

// ---------- migration: a database from the previous schema version ----------

fn build_v5_file(path: &PathBuf) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "CREATE TABLE sessions (name TEXT PRIMARY KEY, project TEXT NOT NULL, role TEXT NOT NULL, last_seen TEXT NOT NULL);
         CREATE TABLE tasks (
             num INTEGER PRIMARY KEY AUTOINCREMENT, project TEXT NOT NULL, title TEXT NOT NULL,
             description TEXT NOT NULL, acceptance TEXT NOT NULL, assignee_role TEXT NOT NULL, points REAL,
             status TEXT NOT NULL, holder TEXT, worker TEXT, branch TEXT, folder TEXT,
             created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
             kind TEXT NOT NULL DEFAULT 'task', parent_num INTEGER REFERENCES tasks(num),
             agent TEXT, priority INTEGER NOT NULL DEFAULT 0
         );
         CREATE INDEX tasks_queue ON tasks (status, project, assignee_role, num);
         CREATE INDEX tasks_parent ON tasks (parent_num, num);
         CREATE INDEX tasks_route ON tasks (project, assignee_role, status, priority, num);
         CREATE TABLE task_events (id INTEGER PRIMARY KEY AUTOINCREMENT, task_num INTEGER NOT NULL REFERENCES tasks(num),
             at TEXT NOT NULL, kind TEXT NOT NULL, session TEXT, text TEXT);
         CREATE INDEX task_events_task ON task_events (task_num, id);
         CREATE TABLE task_tags (task_num INTEGER NOT NULL REFERENCES tasks(num), tag TEXT NOT NULL, PRIMARY KEY (task_num, tag));
         CREATE INDEX task_tags_tag ON task_tags (tag);
         CREATE TABLE task_deps (task_num INTEGER NOT NULL REFERENCES tasks(num), depends_on_num INTEGER NOT NULL REFERENCES tasks(num), PRIMARY KEY (task_num, depends_on_num));
         CREATE INDEX task_deps_on ON task_deps (depends_on_num);
         INSERT INTO sessions VALUES ('dev-1','p1','dev','2026-11-17T00:00:00.000Z'),('rev-1','p1','reviewer','2026-11-17T00:00:00.000Z');
         INSERT INTO tasks (num, project, title, description, acceptance, assignee_role, points, status, worker,
                            created_at, updated_at)
         VALUES (1,'p1','waiting for review','','','dev',1.0,'in_review','dev-1','2026-11-17T00:00:00.000Z','2026-11-17T00:00:01.000Z'),
                (2,'p1','old todo','','','dev',2.0,'todo',NULL,'2026-11-17T00:00:02.000Z','2026-11-17T00:00:02.000Z'),
                (3,'p1','old done','','','dev',3.0,'done','dev-1','2026-11-17T00:00:03.000Z','2026-11-17T00:00:04.000Z');
         INSERT INTO task_events (task_num, at, kind) VALUES (1,'2026-11-17T00:00:00.000Z','created'),(2,'2026-11-17T00:00:02.000Z','created'),(3,'2026-11-17T00:00:03.000Z','created');",
    )
    .unwrap();
    for sql in ["ALTER TABLE tasks DROP COLUMN owner_role", "ALTER TABLE tasks DROP COLUMN created_by", "ALTER TABLE sessions DROP COLUMN limited_until", "ALTER TABLE sessions DROP COLUMN limit_reported_at", "ALTER TABLE sessions DROP COLUMN codex_thread", "ALTER TABLE sessions DROP COLUMN codex_seen_at", "ALTER TABLE sessions DROP COLUMN account_id", "ALTER TABLE tasks DROP COLUMN acked_at", "ALTER TABLE tasks DROP COLUMN pin_wait_since", "ALTER TABLE tasks DROP COLUMN reviewer_required", "ALTER TABLE tasks DROP COLUMN reviewer_defaulted", "ALTER TABLE sessions DROP COLUMN model", "ALTER TABLE sessions DROP COLUMN model_updated_at", "ALTER TABLE sessions DROP COLUMN effort", "ALTER TABLE sessions DROP COLUMN effort_updated_at", "ALTER TABLE tasks DROP COLUMN blocked"] {
        let _ = conn.execute(sql, []); // migration 14 will add them again
    }
    conn.pragma_update(None, "user_version", 5).unwrap();
}

fn user_version(path: &PathBuf) -> i64 {
    Connection::open(path).unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap()
}

#[test]
fn a_version_5_database_gets_the_review_columns_and_old_items_keep_no_reviewer_role() {
    let path = tmp_path("v5");
    build_v5_file(&path);
    let p = path.to_string_lossy().to_string();
    {
        let mut db = Db::open(&p).unwrap();
        for id in ["T-1", "T-2", "T-3"] {
            let t = db.get_task(id).unwrap().0;
            assert_eq!((t.reviewer_role.clone(), t.reviewer_agent.clone(), t.reviewer.clone(), t.found_in.clone()), (None, None, None, None), "{id}");
            assert_eq!((t.review_branch.clone(), t.review_folder.clone()), (None, None), "{id}");
        }
        // the old in_review item is manual review: a reviewer session is not routed to it ...
        assert_eq!(claim(&mut db, "rev-1"), None);
        assert_eq!(status(&db, "T-1"), "in_review");
        // ... and the architect's approve works exactly as before
        assert_eq!(db.approve("T-1", Some("ok")).unwrap().status, "done");
        // the rest of the old data keeps working
        assert_eq!(claim(&mut db, "dev-1"), Some("T-2".into()));
        // new items can use the new fields on top of the old rows
        let n = db.create_task(work("new reviewed", Some("reviewer"))).unwrap();
        assert_eq!(n.id, "T-4");
    }
    assert_eq!(user_version(&path), 24);
    let conn = Connection::open(&path).unwrap();
    let cols: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('tasks')")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for c in ["reviewer_role", "reviewer_agent", "reviewer", "review_branch", "review_folder", "found_in", "return_to"] {
        assert!(cols.contains(&c.to_string()), "{c} missing in {cols:?}");
    }
    drop(conn);
    {
        let db = Db::open(&p).unwrap(); // a second open changes nothing
        assert_eq!(db.get_task("T-4").unwrap().0.reviewer_role.as_deref(), Some("reviewer"));
    }
    assert_eq!(user_version(&path), 24);
    cleanup(&path);
}
