//! A legacy item (created before every task had a reviewer role) has no reviewer role: it goes to
//! review as a manual review, is listed by `list --status in_review`, and nothing announces it (the
//! T-10 stopgap that did is gone). A task with a reviewer role keeps its routing.

use drtasks_server::db::Db;
use drtasks_types::NewTask;
use rusqlite::Connection;
use std::path::PathBuf;

fn tmp_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("drtasks-legacy-{tag}-{}-{nanos}.db", std::process::id()))
}

#[test]
fn a_legacy_item_without_a_reviewer_role_reaches_review_is_listed_and_nothing_announces_it() {
    let path = tmp_path("legacy");
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    for (name, role) in [("dev-1", "dev"), ("arch-1", "architect")] {
        db.register(Some(name), "p1", role).unwrap();
    }
    let t = db
        .create_task(NewTask { ready: true,
            project: "p1".into(),
            title: "legacy".into(),
            assignee_role: "dev".into(),
            points: Some(1.0),
            owner_role: Some("architect".into()),
            ..Default::default()
        })
        .unwrap();
    // what a task from before the reviewer rule looks like: no reviewer role, not required
    Connection::open(&path)
        .unwrap()
        .execute("UPDATE tasks SET reviewer_role = NULL, reviewer_required = 0 WHERE num = 1", [])
        .unwrap();

    assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, t.id);
    db.start(&t.id, "dev-1", "master", "/w").unwrap();
    let done = db.complete(&t.id, "dev-1", "done").unwrap();
    assert_eq!(done.status, "in_review");
    assert_eq!(done.reviewer_role, None, "still a manual review");

    let listed = db.list_tasks(None, Some("in_review")).unwrap();
    assert_eq!(listed.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), [t.id.as_str()]);
    assert!(db.take_notes("arch-1").unwrap().is_empty(), "nothing announces it");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_task_with_a_reviewer_role_is_routed_to_that_role_and_not_announced() {
    let mut db = Db::open(":memory:").unwrap();
    for (name, role) in [("dev-1", "dev"), ("rev-1", "reviewer"), ("arch-1", "architect")] {
        db.register(Some(name), "p1", role).unwrap();
    }
    let t = db
        .create_task(NewTask { ready: true,
            project: "p1".into(),
            title: "routed".into(),
            assignee_role: "dev".into(),
            points: Some(1.0),
            owner_role: Some("architect".into()),
            reviewer_role: Some("reviewer".into()),
            ..Default::default()
        })
        .unwrap();
    db.claim_for("dev-1").unwrap();
    db.start(&t.id, "dev-1", "master", "/w").unwrap();
    db.complete(&t.id, "dev-1", "done").unwrap();
    assert_eq!(db.claim_for("rev-1").unwrap().unwrap().id, t.id, "the reviewer role gets the review");
    assert!(db.take_notes("arch-1").unwrap().is_empty());
}
