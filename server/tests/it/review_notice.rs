//! Review digests use the in-memory test clock and an in-memory database; no real database or
//! background wait is involved.

use drtasks_server::db::{Db, PendingNote};
use drtasks_server::settings::ReviewSettings;
use drtasks_types::{NewTask, Task};

fn setup() -> Db {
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
    db.set_review_settings(ReviewSettings { wait_secs: 10, backoff_factor: 2, backoff_cap_secs: 100, override_allowed: true });
    db.clock().freeze();
    db
}

fn review(db: &mut Db, title: &str) -> Task {
    db.create_task(NewTask {
        ready: true,
        project: "p1".into(),
        title: title.into(),
        assignee_role: "dev".into(),
        points: Some(1.0),
        owner_role: Some("architect".into()),
        reviewer_role: Some("reviewer".into()),
        ..Default::default()
    })
    .unwrap()
}

fn complete_by_dev1(db: &mut Db, id: &str, feedback: &str) {
    assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, id);
    db.start(id, "dev-1", "master", "/w").unwrap();
    db.complete(id, "dev-1", feedback).unwrap();
}

fn notes(db: &mut Db, session: &str) -> Vec<PendingNote> {
    db.take_notes(session).unwrap()
}

#[test]
fn one_group_digest_covers_missing_and_busy_reviewers_replaces_unread_and_stops_when_clear() {
    let mut db = setup();
    let first = review(&mut db, "oldest");
    let second = review(&mut db, "next");
    complete_by_dev1(&mut db, &first.id, "done");
    complete_by_dev1(&mut db, &second.id, "done");

    assert!(db.review_tick().unwrap().is_empty(), "the first wait starts");
    db.clock().advance(10.0);
    let sent = db.review_tick().unwrap();
    assert_eq!(sent.len(), 1, "one digest for the owner role and project");
    assert_eq!(sent[0].tasks, [first.id.clone(), second.id.clone()]);
    assert_eq!(sent[0].to, ["arch-1", "arch-2"]);
    assert!(db.take_hold_notes("arch-1").unwrap().is_empty(), "a digest does not end a busy hold");
    assert!(db.has_notes("arch-1").unwrap(), "the digest stays queued for the next wait");
    let first_digest = notes(&mut db, "arch-1");
    assert_eq!(first_digest.len(), 1);
    assert!(first_digest[0].text.contains("2 items need attention"), "{}", first_digest[0].text);
    assert!(first_digest[0].text.contains("Reviews waiting:"), "{}", first_digest[0].text);
    assert!(first_digest[0].text.find(&first.id).unwrap() < first_digest[0].text.find(&second.id).unwrap());
    assert!(first_digest[0].text.contains("no reviewer of role reviewer is connected"), "{}", first_digest[0].text);
    assert!(notes(&mut db, "arch-p2").is_empty(), "another project is not notified");

    // A live hold means the reviewer is connected but busy. A new review's first-wait threshold
    // triggers an early group digest before the scheduled repeat, replacing arch-2's unread note.
    let _busy = db.live().hold_guard(&db.session_by_name("rev-1").unwrap().id);
    db.clock().advance(1.0);
    let third = review(&mut db, "new review");
    complete_by_dev1(&mut db, &third.id, "done");
    assert!(db.review_tick().unwrap().is_empty(), "the new review has not waited ten seconds");
    db.clock().advance(10.0);
    let sent = db.review_tick().unwrap();
    assert_eq!(sent.len(), 1, "the new review's first threshold is before the repeat");
    assert_eq!(sent[0].tasks, [first.id.clone(), second.id.clone(), third.id.clone()]);
    let second_digest = notes(&mut db, "arch-2");
    assert_eq!(second_digest.len(), 1, "the unread digest was replaced, not piled up");
    assert!(second_digest[0].text.contains("3 items need attention"), "{}", second_digest[0].text);
    assert!(second_digest[0].text.contains("reviewers of role reviewer are connected but busy"), "{}", second_digest[0].text);

    // Reject and complete the oldest item again: the new completion event starts a fresh review episode.
    db.reject(&first.id, "- fix").unwrap();
    complete_by_dev1(&mut db, &first.id, "fixed");
    assert!(db.review_tick().unwrap().is_empty(), "the new episode starts its own first wait");
    db.clock().advance(10.0);
    assert_eq!(db.review_tick().unwrap().len(), 1, "a rejected item that returns counts as a new review");
    let latest = notes(&mut db, "arch-2");
    assert_eq!(latest.len(), 1, "the next unread digest replaces the previous one");
    assert!(latest[0].text.contains("3 items need attention"), "{}", latest[0].text);

    db.set_review_settings(ReviewSettings { wait_secs: 0, ..ReviewSettings::default() });
    db.clock().advance(10_000.0);
    assert!(db.review_tick().unwrap().is_empty(), "zero turns reminders off");
    assert!(!db.has_notes("arch-1").unwrap());

    // A queued todo item that nobody can take joins the same owner-role digest.
    let unclaimed = review(&mut db, "unclaimed todo");
    // Once no review waits, the schedule stops and any unread digest is dropped.
    db.set_review_settings(ReviewSettings { wait_secs: 10, backoff_factor: 2, backoff_cap_secs: 100, override_allowed: true });
    assert!(db.review_tick().unwrap().is_empty(), "the restarted schedule begins its first wait");
    db.clock().advance(10.0);
    let sent = db.review_tick().unwrap();
    assert_eq!(sent.len(), 1, "todo and reviews share one digest");
    let todo_digest = notes(&mut db, "arch-1");
    assert_eq!(todo_digest.len(), 1);
    assert!(todo_digest[0].text.contains("Todo not picked up:"), "{}", todo_digest[0].text);
    assert!(todo_digest[0].text.contains("no dev session is listening"), "{}", todo_digest[0].text);
    db.cancel(&unclaimed.id, None, "test fixture cleanup").unwrap();
    db.reject(&first.id, "- fix").unwrap();
    db.reject(&second.id, "- fix").unwrap();
    db.reject(&third.id, "- fix").unwrap();
    db.cancel(&first.id, None, "test fixture cleanup").unwrap();
    db.cancel(&second.id, None, "test fixture cleanup").unwrap();
    db.cancel(&third.id, None, "test fixture cleanup").unwrap();
    assert!(db.review_tick().unwrap().is_empty());
    assert!(!db.has_notes("arch-2").unwrap(), "no stale digest remains queued");
}
