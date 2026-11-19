//! The owner role's override of a review (T-62): an owner-role session decides a review it does not
//! hold only with `--override` and a comment, and only while `DRTASKS_REVIEW_OVERRIDE` allows it; a
//! session of another role cannot. The owner role (or the person) can reassign a waiting review.

use drtasks_server::db::{Db, DbError};
use drtasks_server::settings::ReviewSettings;
use drtasks_types::{NewTask, Task, TaskEvent};
use drtasks_server::db::AssignChange;

/// dev-1 (the implementer), dev-2 (another dev), rev-1 (reviewer), rev-2 (reviewer), arch-1 (architect,
/// the owner role of the reviews below), arch-p2 (architect in another project).
fn setup() -> Db {
    let mut db = Db::open(":memory:").unwrap();
    for (name, project, role) in [
        ("dev-1", "p1", "dev"),
        ("dev-2", "p1", "dev"),
        ("rev-1", "p1", "reviewer"),
        ("rev-2", "p1", "reviewer"),
        ("arch-1", "p1", "architect"),
        ("arch-p2", "p2", "architect"),
    ] {
        db.register(Some(name), project, role).unwrap();
    }
    db
}

/// A task owned by the architect role, reviewed by the reviewer role, and in review (nobody holds it).
fn in_review(db: &mut Db) -> Task {
    let t = db
        .create_task(NewTask { ready: true,
            project: "p1".into(),
            title: "A".into(),
            assignee_role: "dev".into(),
            points: Some(1.0),
            owner_role: Some("architect".into()),
            reviewer_role: Some("reviewer".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, t.id);
    db.start(&t.id, "dev-1", "master", "/w").unwrap();
    db.complete(&t.id, "dev-1", "done").unwrap();
    t
}

fn history(db: &Db, id: &str) -> Vec<TaskEvent> {
    db.get_task(id).unwrap().1
}

fn conflict_text(e: DbError) -> String {
    match e {
        DbError::Conflict(m) | DbError::Invalid(m) => m,
        other => panic!("expected a refusal with a message, got {other}"),
    }
}

// ---------- criterion 1: the owner role approves with --override and a comment ----------

#[test]
fn an_owner_session_approves_a_waiting_review_with_override_and_comment_and_the_history_says_so() {
    let mut db = setup();
    let t = in_review(&mut db);

    let no_flag = conflict_text(db.approve_as(&t.id, Some("arch-1"), Some("ok")).unwrap_err());
    assert!(no_flag.contains("--override"), "{no_flag}");
    assert_eq!(db.get_task(&t.id).unwrap().0.status, "in_review", "a refusal changes nothing");

    let no_comment = conflict_text(db.approve_as_with(&t.id, Some("arch-1"), None, true).unwrap_err());
    assert!(no_comment.contains("--comment"), "{no_comment}");
    let blank = conflict_text(db.approve_as_with(&t.id, Some("arch-1"), Some("  "), true).unwrap_err());
    assert!(blank.contains("--comment"), "{blank}");

    let done = db.approve_as_with(&t.id, Some("arch-1"), Some("criteria checked by hand"), true).unwrap();
    assert_eq!(done.status, "done");
    let approved = history(&db, &t.id).into_iter().rev().find(|e| e.kind == "approved").unwrap();
    assert_eq!(approved.session.as_deref(), Some("arch-1"));
    assert_eq!(approved.text.as_deref(), Some("(override) criteria checked by hand"), "shown as an override");
}

#[test]
fn an_owner_session_rejects_with_override_too_and_the_history_says_so() {
    let mut db = setup();
    let t = in_review(&mut db);
    let back = db.reject_as_with(&t.id, Some("arch-1"), "- fix A", true).unwrap();
    assert_eq!(back.status, "todo");
    let rejected = history(&db, &t.id).into_iter().rev().find(|e| e.kind == "rejected").unwrap();
    assert_eq!(rejected.text.as_deref(), Some("(override) - fix A"));
    assert!(db.reject_as(&t.id, Some("arch-1"), "x").is_err(), "not in review any more");
}

#[test]
fn the_owner_overrides_a_review_that_another_reviewer_holds() {
    let mut db = setup();
    let t = in_review(&mut db);
    assert_eq!(db.claim_for("rev-1").unwrap().unwrap().id, t.id);
    let refused = conflict_text(db.approve_as(&t.id, Some("arch-1"), Some("ok")).unwrap_err());
    assert!(refused.contains("--override"), "{refused}");
    let done = db.approve_as_with(&t.id, Some("arch-1"), Some("rev-1 is away"), true).unwrap();
    assert_eq!(done.status, "done");
}

#[test]
fn the_reviewer_holding_the_review_decides_it_without_any_flag_as_before() {
    let mut db = setup();
    let t = in_review(&mut db);
    db.claim_for("rev-1").unwrap();
    db.review_start(&t.id, "rev-1", "master", "/w").unwrap();
    let done = db.approve_as(&t.id, Some("rev-1"), Some("ok")).unwrap();
    assert_eq!(done.status, "done");
    let approved = history(&db, &t.id).into_iter().rev().find(|e| e.kind == "approved").unwrap();
    assert_eq!(approved.text.as_deref(), Some("ok"), "not an override");
}

// ---------- criterion 2: DRTASKS_REVIEW_OVERRIDE=0 refuses the override ----------

#[test]
fn with_the_override_switched_off_the_owner_is_refused_with_a_clear_message() {
    let mut db = setup();
    db.set_review_settings(ReviewSettings { wait_secs: 1800, timer_reset: true, override_allowed: false });
    let t = in_review(&mut db);
    let m = conflict_text(db.approve_as_with(&t.id, Some("arch-1"), Some("ok"), true).unwrap_err());
    assert!(m.contains("DRTASKS_REVIEW_OVERRIDE=0"), "{m}");
    assert!(m.contains("only the reviewer"), "{m}");
    assert_eq!(db.get_task(&t.id).unwrap().0.status, "in_review");
    // the person (no session) is unaffected, and so is the reviewer that holds the review
    db.claim_for("rev-1").unwrap();
    db.review_start(&t.id, "rev-1", "master", "/w").unwrap();
    assert_eq!(db.approve_as(&t.id, Some("rev-1"), None).unwrap().status, "done");
}

#[test]
fn the_person_without_a_name_is_unaffected_by_the_switch() {
    let mut db = setup();
    db.set_review_settings(ReviewSettings { wait_secs: 1800, timer_reset: true, override_allowed: false });
    let t = in_review(&mut db);
    assert_eq!(db.approve_as_with(&t.id, None, None, true).unwrap().status, "done");
}

// ---------- criterion 3: a session of another role cannot override ----------

#[test]
fn a_session_of_another_role_cannot_override_even_with_the_flag_and_a_comment() {
    let mut db = setup();
    let t = in_review(&mut db);
    let m = conflict_text(db.approve_as_with(&t.id, Some("dev-2"), Some("ok"), true).unwrap_err());
    assert!(m.contains("not the owner role (architect)"), "{m}");
    let m = conflict_text(db.reject_as_with(&t.id, Some("rev-2"), "no", true).unwrap_err());
    assert!(m.contains("not the owner role"), "{m}");
    // the same role in another project is not the owner either
    let m = conflict_text(db.approve_as_with(&t.id, Some("arch-p2"), Some("ok"), true).unwrap_err());
    assert!(m.contains("not the owner role"), "{m}");
    assert_eq!(db.get_task(&t.id).unwrap().0.status, "in_review");
}

// ---------- criterion 4: the owner role reassigns a waiting review; the history says who ----------

#[test]
fn the_owner_session_reassigns_a_waiting_review_and_the_history_records_who() {
    let mut db = setup();
    let t = in_review(&mut db);
    let changed = db
        .assign_with(&t.id, &AssignChange { reviewer_role: Some(Some("qa".into())), by: Some("arch-1".into()), ..Default::default() })
        .unwrap();
    assert_eq!(changed.reviewer_role.as_deref(), Some("qa"));
    let ev = history(&db, &t.id).into_iter().rev().find(|e| e.kind == "reviewer_role").unwrap();
    assert_eq!(ev.session.as_deref(), Some("arch-1"), "who reassigned it");
    assert_eq!(ev.text.as_deref(), Some("qa"));

    // the reviewer pin: rev-2 gets it, recorded the same way
    let pinned = db
        .assign_with(&t.id, &AssignChange { reviewer_role: Some(Some("reviewer".into())), reviewer_agent: Some(Some("rev-2".into())), by: Some("arch-1".into()), ..Default::default() })
        .unwrap();
    assert_eq!(pinned.reviewer_agent.as_deref(), Some("rev-2"));
    let ev = history(&db, &t.id).into_iter().rev().find(|e| e.kind == "reviewer_agent").unwrap();
    assert_eq!(ev.session.as_deref(), Some("arch-1"));
}

#[test]
fn only_the_owner_role_or_the_person_reassigns_a_review_and_a_session_cannot_pin_or_prioritise() {
    let mut db = setup();
    let t = in_review(&mut db);
    let m = conflict_text(
        db.assign_with(&t.id, &AssignChange { reviewer_role: Some(Some("qa".into())), by: Some("dev-2".into()), ..Default::default() })
            .unwrap_err(),
    );
    assert!(m.contains("only the owner role reassigns"), "{m}");
    let m = conflict_text(
        db.assign_with(&t.id, &AssignChange { agent: Some(Some("dev-2".into())), by: Some("arch-1".into()), ..Default::default() })
            .unwrap_err(),
    );
    assert!(m.contains("the pin and the priority are the person's"), "{m}");
    // the person, without a name, may still reassign the waiting review
    let changed = db.assign_with(&t.id, &AssignChange { reviewer_role: Some(Some("qa".into())), ..Default::default() }).unwrap();
    assert_eq!(changed.reviewer_role.as_deref(), Some("qa"));
    assert_eq!(history(&db, &t.id).into_iter().rev().find(|e| e.kind == "reviewer_role").unwrap().session, None);
}

#[test]
fn a_review_that_is_held_cannot_be_reassigned_by_the_owner() {
    let mut db = setup();
    let t = in_review(&mut db);
    db.claim_for("rev-1").unwrap(); // reviewing: held
    let m = conflict_text(
        db.assign_with(&t.id, &AssignChange { reviewer_role: Some(Some("qa".into())), by: Some("arch-1".into()), ..Default::default() })
            .unwrap_err(),
    );
    assert!(m.contains("reassign only a review that waits"), "{m}");
}

// ---------- the setting ----------

#[test]
fn the_override_setting_is_read_from_the_environment() {
    let set = |v: &'static str| move |k: &str| (k == "DRTASKS_REVIEW_OVERRIDE").then(|| v.to_string());
    assert!(ReviewSettings::from_env(|_| None).unwrap().override_allowed, "on by default");
    assert!(!ReviewSettings::from_env(set("0")).unwrap().override_allowed);
    assert!(ReviewSettings::from_env(set("1")).unwrap().override_allowed);
    assert!(ReviewSettings::from_env(set("maybe")).is_err());
}
