//! `edit`: change an item after it was created, whatever its kind and status. Every call is one
//! `edited` event with the old and the new text of each changed field, so nothing is ever lost; the
//! session that works on the item is told through the notes of T-32; the search index follows.

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use drtasks_server::app::{router, AppState};
use drtasks_server::db::{Db, DbError, SearchRequest};
use drtasks_types::{EditTask, NewTask, Task, TaskEvent};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

fn work(title: &str) -> NewTask {
    NewTask { ready: true, owner_role: Some("architect".into()),
        project: "p1".into(),
        title: title.into(),
        description: format!("description of {title}"),
        acceptance: format!("1. acceptance of {title}"),
        assignee_role: "dev".into(),
        points: Some(2.0),
        ..Default::default()
    }
}

fn container(kind: &str, title: &str, parent: Option<&str>) -> NewTask {
    NewTask { ready: true, owner_role: Some("architect".into()), project: "p1".into(), title: title.into(), kind: Some(kind.into()), parent: parent.map(String::from), ..Default::default() }
}

fn under(mut n: NewTask, parent: &str) -> NewTask {
    n.parent = Some(parent.into());
    n
}

fn tmp_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("drtasks-edit-{tag}-{}-{nanos}.db", std::process::id()))
}

fn cleanup(path: &PathBuf) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

/// Sessions dev-1, dev-2 (dev), rev-1 (reviewer) and rev-2 (reviewer) in project p1.
fn setup(tag: &str) -> (Db, PathBuf) {
    let path = tmp_path(tag);
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    for (name, role) in [("dev-1", "dev"), ("dev-2", "dev"), ("rev-1", "reviewer"), ("rev-2", "reviewer")] {
        db.register(Some(name), "p1", role).unwrap();
    }
    (db, path)
}

fn get(db: &Db, id: &str) -> Task {
    db.get_task(id).unwrap().0
}

fn events(db: &Db, id: &str) -> Vec<TaskEvent> {
    db.get_task(id).unwrap().1
}

fn edited_events(db: &Db, id: &str) -> Vec<TaskEvent> {
    events(db, id).into_iter().filter(|e| e.kind == "edited").collect()
}

fn notes_of(db: &Db, id: &str) -> Vec<TaskEvent> {
    events(db, id).into_iter().filter(|e| e.kind == "note").collect()
}

fn changes(e: &TaskEvent) -> Value {
    serde_json::from_str(e.text.as_deref().unwrap()).unwrap()
}

fn title(t: &str) -> EditTask {
    EditTask { title: Some(t.into()), ..Default::default() }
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

/// An item that dev-1 holds and has confirmed.
fn held_by_dev1(db: &mut Db, new: NewTask) -> Task {
    let t = db.create_task(new).unwrap();
    db.claim_for("dev-1").unwrap().unwrap();
    db.start(&t.id, "dev-1", "master", "/w").unwrap();
    t
}

// ---------- what an edit changes ----------

#[test]
fn an_edit_changes_the_fields_and_is_one_edited_event_with_the_old_and_the_new_text() {
    let (mut db, path) = setup("fields");
    let t = db.create_task(work("A")).unwrap();
    assert_eq!(t.edited_at, None, "never edited");
    let done = db
        .edit_task(
            &t.id,
            &EditTask {
                title: Some("A better title".into()),
                description: Some("New **description**".into()),
                acceptance: Some("1. new".into()),
                points: Some(5.0),
                priority: Some(3),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(done.changed, ["title", "description", "acceptance", "points", "priority"]);
    let task = get(&db, &t.id);
    assert_eq!(task.title, "A better title");
    assert_eq!(task.description, "New **description**");
    assert_eq!(task.acceptance, "1. new");
    assert_eq!(task.points, Some(5.0));
    assert_eq!(task.priority, 3);
    assert_eq!(done.task, task, "the answer is the item as it is now");
    let ev = edited_events(&db, &t.id);
    assert_eq!(ev.len(), 1, "one event per call");
    assert_eq!(ev[0].session, None, "the person");
    let c = changes(&ev[0]);
    assert_eq!(c["title"], json!({"old": "A", "new": "A better title"}));
    assert_eq!(c["description"], json!({"old": "description of A", "new": "New **description**"}));
    assert_eq!(c["acceptance"], json!({"old": "1. acceptance of A", "new": "1. new"}));
    assert_eq!(c["points"], json!({"old": 2.0, "new": 5.0}));
    assert_eq!(c["priority"], json!({"old": 0, "new": 3}));
    assert_eq!(c.as_object().unwrap().len(), 5, "only what changed: {c}");
    assert_eq!(task.edited_at.as_deref(), Some(ev[0].at.as_str()), "edited_at is the time of the last edited event");
    cleanup(&path);
}

#[test]
fn every_old_version_stays_in_the_history_across_several_edits() {
    let (mut db, path) = setup("history");
    let t = db.create_task(work("v1")).unwrap();
    db.edit_task(&t.id, &title("v2")).unwrap();
    db.edit_task(&t.id, &title("v3")).unwrap();
    let ev = edited_events(&db, &t.id);
    assert_eq!(ev.len(), 2);
    assert_eq!(changes(&ev[0])["title"], json!({"old": "v1", "new": "v2"}));
    assert_eq!(changes(&ev[1])["title"], json!({"old": "v2", "new": "v3"}));
    assert_eq!(get(&db, &t.id).edited_at.as_deref(), Some(ev[1].at.as_str()), "the last one");
    cleanup(&path);
}

#[test]
fn the_text_is_kept_in_full_and_as_given_including_markdown_and_markup() {
    let (mut db, path) = setup("fulltext");
    let t = db.create_task(work("A")).unwrap();
    let big = "line\n".repeat(5000);
    let hostile = "<script>alert(1)</script> [x](javascript:alert(1)) **b**\n\n```\ncode\n```";
    db.edit_task(&t.id, &EditTask { description: Some(big.clone()), acceptance: Some(hostile.into()), ..Default::default() }).unwrap();
    let task = get(&db, &t.id);
    assert_eq!(task.description, big);
    assert_eq!(task.acceptance, hostile);
    db.edit_task(&t.id, &EditTask { description: Some("short".into()), ..Default::default() }).unwrap();
    let ev = edited_events(&db, &t.id);
    assert_eq!(changes(&ev[1])["description"]["old"], json!(big), "the previous version can be read back whole");
    cleanup(&path);
}

#[test]
fn an_edit_that_changes_nothing_says_so_and_writes_no_event() {
    let (mut db, path) = setup("nochange");
    let t = db.create_task(work("A")).unwrap();
    let before = get(&db, &t.id);
    let done = db
        .edit_task(&t.id, &EditTask { title: Some("A".into()), points: Some(2.0), priority: Some(0), assignee_role: Some("dev".into()), kind: Some("task".into()), ..Default::default() })
        .unwrap();
    assert!(done.changed.is_empty());
    assert!(done.told.is_none());
    assert!(edited_events(&db, &t.id).is_empty(), "no event");
    assert_eq!(get(&db, &t.id), before, "not even updated_at moves");
    assert_eq!(get(&db, &t.id).edited_at, None);
    cleanup(&path);
}

#[test]
fn a_call_without_any_field_is_refused() {
    let (mut db, path) = setup("empty");
    let t = db.create_task(work("A")).unwrap();
    let m = invalid(db.edit_task(&t.id, &EditTask::default()));
    assert!(m.contains("nothing to change"), "{m}");
    assert!(edited_events(&db, &t.id).is_empty());
    cleanup(&path);
}

#[test]
fn an_unknown_item_is_not_found() {
    let (mut db, path) = setup("unknown");
    assert!(matches!(db.edit_task("T-99", &title("x")), Err(DbError::NotFound(_))));
    assert!(matches!(db.edit_task("nope", &title("x")), Err(DbError::NotFound(_))));
    cleanup(&path);
}

#[test]
fn the_editor_is_recorded_and_must_be_a_registered_session() {
    let (mut db, path) = setup("who");
    let t = db.create_task(work("A")).unwrap();
    db.edit_task(&t.id, &EditTask { title: Some("B".into()), name: Some("rev-1".into()), ..Default::default() }).unwrap();
    assert_eq!(edited_events(&db, &t.id)[0].session.as_deref(), Some("rev-1"));
    assert!(matches!(
        db.edit_task(&t.id, &EditTask { title: Some("C".into()), name: Some("ghost".into()), ..Default::default() }),
        Err(DbError::NotFound(_))
    ));
    assert_eq!(get(&db, &t.id).title, "B", "a refused edit changes nothing");
    cleanup(&path);
}

// ---------- any kind, any status ----------

#[test]
fn any_status_can_be_edited_todo_held_in_review_done_and_cancelled() {
    let (mut db, path) = setup("statuses");
    // in progress (held)
    let held = held_by_dev1(&mut db, work("held"));
    db.edit_task(&held.id, &title("held 2")).unwrap();
    assert_eq!(get(&db, &held.id).status, "in_progress");
    assert_eq!(get(&db, &held.id).holder.as_deref(), Some("dev-1"), "the holder keeps it");
    // in review
    db.complete(&held.id, "dev-1", "done it").unwrap();
    assert_eq!(get(&db, &held.id).status, "in_review");
    db.edit_task(&held.id, &title("held 3")).unwrap();
    // done
    db.approve(&held.id, None).unwrap();
    assert_eq!(get(&db, &held.id).status, "done");
    db.edit_task(&held.id, &title("held 4")).unwrap();
    let t = get(&db, &held.id);
    assert_eq!((t.status.as_str(), t.title.as_str()), ("done", "held 4"), "a mistake in a done item is fixable");
    assert!(t.finished_at.is_some(), "still finished");
    // cancelled
    let gone = db.create_task(work("gone")).unwrap();
    db.cancel(&gone.id, None, "not wanted").unwrap();
    db.edit_task(&gone.id, &title("gone 2")).unwrap();
    let t = get(&db, &gone.id);
    assert_eq!((t.status.as_str(), t.title.as_str()), ("cancelled", "gone 2"));
    assert_eq!(t.cancel_reason.as_deref(), Some("not wanted"));
    // a review in progress
    let mut r = work("reviewed");
    r.reviewer_role = Some("reviewer".into());
    let reviewed = db.create_task(r).unwrap();
    db.claim_for("dev-2").unwrap().unwrap();
    db.start(&reviewed.id, "dev-2", "m", "/w").unwrap();
    db.complete(&reviewed.id, "dev-2", "f").unwrap();
    db.claim_for("rev-1").unwrap().unwrap();
    assert_eq!(get(&db, &reviewed.id).status, "reviewing");
    db.edit_task(&reviewed.id, &title("reviewed 2")).unwrap();
    assert_eq!(get(&db, &reviewed.id).title, "reviewed 2");
    // todo
    let todo = db.create_task(work("todo")).unwrap();
    db.edit_task(&todo.id, &title("todo 2")).unwrap();
    assert_eq!(get(&db, &todo.id).title, "todo 2");
    cleanup(&path);
}

#[test]
fn every_kind_can_be_edited_and_a_container_title_and_text_change_at_once() {
    let (mut db, path) = setup("kinds");
    let epic = db.create_task(container("epic", "Epic", None)).unwrap();
    let feature = db.create_task(container("feature", "Feature", Some(&epic.id))).unwrap();
    let story = db.create_task(container("story", "Story", Some(&feature.id))).unwrap();
    let task = db.create_task(under(work("Task"), &story.id)).unwrap();
    let mut b = under(work("Bug"), &story.id);
    b.kind = Some("bug".into());
    let bug = db.create_task(b).unwrap();
    for t in [&epic, &feature, &story, &task, &bug] {
        let done = db
            .edit_task(&t.id, &EditTask { title: Some(format!("{} renamed", t.title)), description: Some("d2".into()), acceptance: Some("a2".into()), ..Default::default() })
            .unwrap();
        assert_eq!(done.changed, ["title", "description", "acceptance"], "{}", t.kind);
        let now = get(&db, &t.id);
        assert_eq!(now.title, format!("{} renamed", t.title));
        assert!(now.edited_at.is_some(), "{}", t.kind);
        assert_eq!(edited_events(&db, &t.id).len(), 1, "{}", t.kind);
    }
    // an edit of the container does not touch what is under it
    assert_eq!(get(&db, &task.id).parent.as_deref(), Some(story.id.as_str()));
    cleanup(&path);
}

// ---------- validation ----------

#[test]
fn an_empty_title_is_refused_and_so_is_a_bad_number() {
    let (mut db, path) = setup("basic");
    let t = db.create_task(work("A")).unwrap();
    for bad in ["", "   ", "\n"] {
        let m = invalid(db.edit_task(&t.id, &title(bad)));
        assert!(m.contains("title must not be empty"), "{m}");
    }
    let m = invalid(db.edit_task(&t.id, &EditTask { points: Some(-1.0), ..Default::default() }));
    assert!(m.contains("points"), "{m}");
    let m = invalid(db.edit_task(&t.id, &EditTask { assignee_role: Some("  ".into()), ..Default::default() }));
    assert!(m.contains("role"), "{m}");
    assert!(edited_events(&db, &t.id).is_empty());
    assert_eq!(get(&db, &t.id).title, "A");
    cleanup(&path);
}

#[test]
fn a_container_takes_no_role_points_priority_or_reviewer_role() {
    let (mut db, path) = setup("containers");
    let epic = db.create_task(container("epic", "E", None)).unwrap();
    for (what, edit) in [
        ("points", EditTask { points: Some(3.0), ..Default::default() }),
        ("role", EditTask { assignee_role: Some("dev".into()), ..Default::default() }),
        ("reviewer role", EditTask { reviewer_role: Some("reviewer".into()), ..Default::default() }),
        ("priority", EditTask { priority: Some(1), ..Default::default() }),
    ] {
        let m = invalid(db.edit_task(&epic.id, &edit));
        assert!(m.contains("an epic"), "{what}: {m}");
        assert!(m.contains(what.split(' ').next().unwrap()), "{what}: {m}");
    }
    assert!(edited_events(&db, &epic.id).is_empty());
    cleanup(&path);
}

#[test]
fn the_kind_switches_only_between_task_and_bug() {
    let (mut db, path) = setup("kind");
    let story = db.create_task(container("story", "S", None)).unwrap();
    let t = db.create_task(under(work("T"), &story.id)).unwrap();
    let done = db.edit_task(&t.id, &EditTask { kind: Some("bug".into()), ..Default::default() }).unwrap();
    assert_eq!(done.changed, ["kind"]);
    assert_eq!(get(&db, &t.id).kind, "bug");
    assert_eq!(changes(&edited_events(&db, &t.id)[0])["kind"], json!({"old": "task", "new": "bug"}));
    db.edit_task(&t.id, &EditTask { kind: Some("task".into()), ..Default::default() }).unwrap();
    assert_eq!(get(&db, &t.id).kind, "task");
    // not into a container, not out of one, not an unknown one
    for kind in ["epic", "feature", "story", "nonsense"] {
        let m = invalid(db.edit_task(&t.id, &EditTask { kind: Some(kind.into()), ..Default::default() }));
        assert!(m.contains("task") && m.contains("bug"), "{kind}: {m}");
    }
    let m = invalid(db.edit_task(&story.id, &EditTask { kind: Some("task".into()), ..Default::default() }));
    assert!(m.contains("task") && m.contains("bug"), "{m}");
    assert_eq!(get(&db, &story.id).kind, "story");
    cleanup(&path);
}

#[test]
fn the_role_of_an_item_in_progress_or_in_review_cannot_change() {
    let (mut db, path) = setup("rolelock");
    let t = held_by_dev1(&mut db, work("A"));
    let change = EditTask { assignee_role: Some("designer".into()), ..Default::default() };
    for step in ["in_progress", "in_review"] {
        assert_eq!(get(&db, &t.id).status, step);
        let m = conflict(db.edit_task(&t.id, &change));
        assert!(m.contains("role") && m.contains("release or cancel"), "{step}: {m}");
        // the other fields of the same call are not applied either
        let m = conflict(db.edit_task(&t.id, &EditTask { title: Some("sneaky".into()), assignee_role: Some("designer".into()), ..Default::default() }));
        assert!(m.contains("role"), "{m}");
        assert_eq!(get(&db, &t.id).title, "A");
        if step == "in_progress" {
            db.complete(&t.id, "dev-1", "f").unwrap();
        }
    }
    // a review in progress too
    let mut n = work("B");
    n.reviewer_role = Some("reviewer".into());
    let b = db.create_task(n).unwrap();
    db.claim_for("dev-2").unwrap().unwrap();
    db.start(&b.id, "dev-2", "m", "/w").unwrap();
    db.complete(&b.id, "dev-2", "f").unwrap();
    db.claim_for("rev-1").unwrap().unwrap();
    assert_eq!(get(&db, &b.id).status, "reviewing");
    let m = conflict(db.edit_task(&b.id, &change));
    assert!(m.contains("role"), "{m}");
    // the same role is not a change, so it passes
    db.edit_task(&b.id, &EditTask { assignee_role: Some("dev".into()), title: Some("B2".into()), ..Default::default() }).unwrap();
    // todo, done and cancelled items can change role
    let todo = db.create_task(work("todo")).unwrap();
    db.edit_task(&todo.id, &change).unwrap();
    assert_eq!(get(&db, &todo.id).assignee_role, "designer");
    db.approve(&t.id, None).unwrap();
    db.edit_task(&t.id, &change).unwrap();
    assert_eq!(get(&db, &t.id).assignee_role, "designer", "a done item");
    cleanup(&path);
}

#[test]
fn a_new_role_must_fit_the_session_the_item_is_pinned_to() {
    let (mut db, path) = setup("pinrole");
    let mut n = work("A");
    n.agent = Some("dev-1".into());
    let t = db.create_task(n).unwrap();
    let m = invalid(db.edit_task(&t.id, &EditTask { assignee_role: Some("reviewer".into()), ..Default::default() }));
    assert!(m.contains("dev-1"), "{m}");
    assert_eq!(get(&db, &t.id).assignee_role, "dev");
    // and the reviewer role against the pinned reviewer
    let mut n = work("B");
    n.reviewer_role = Some("reviewer".into());
    n.reviewer_agent = Some("rev-1".into());
    let b = db.create_task(n).unwrap();
    let m = invalid(db.edit_task(&b.id, &EditTask { reviewer_role: Some("dev".into()), ..Default::default() }));
    assert!(m.contains("rev-1"), "{m}");
    db.edit_task(&b.id, &EditTask { reviewer_role: Some("reviewer".into()), title: Some("B2".into()), ..Default::default() }).unwrap();
    cleanup(&path);
}

#[test]
fn the_reviewer_role_can_be_changed() {
    let (mut db, path) = setup("reviewerrole");
    let t = db.create_task(work("A")).unwrap();
    assert_eq!(t.reviewer_role.as_deref(), Some("architect"), "a new item takes the owner role as its reviewer role");
    db.edit_task(&t.id, &EditTask { reviewer_role: Some("reviewer".into()), ..Default::default() }).unwrap();
    assert_eq!(get(&db, &t.id).reviewer_role.as_deref(), Some("reviewer"));
    assert_eq!(changes(&edited_events(&db, &t.id)[0])["reviewer_role"], json!({"old": "architect", "new": "reviewer"}));
    cleanup(&path);
}

// ---------- moving an item ----------

#[test]
fn an_item_moves_under_another_parent_or_to_the_top_and_the_rollups_follow() {
    let (mut db, path) = setup("move");
    let epic = db.create_task(container("epic", "E", None)).unwrap();
    let f1 = db.create_task(container("feature", "F1", Some(&epic.id))).unwrap();
    let f2 = db.create_task(container("feature", "F2", Some(&epic.id))).unwrap();
    let s1 = db.create_task(container("story", "S1", Some(&f1.id))).unwrap();
    let s2 = db.create_task(container("story", "S2", Some(&f2.id))).unwrap();
    let mut n = under(work("T"), &s1.id);
    n.points = Some(5.0);
    let t = db.create_task(n).unwrap();
    assert_eq!(get(&db, &f1.id).progress.unwrap().total_points, 5.0);
    assert_eq!(get(&db, &f2.id).progress.unwrap().total_points, 0.0);

    let done = db.edit_task(&t.id, &EditTask { parent: Some(s2.id.clone()), ..Default::default() }).unwrap();
    assert_eq!(done.changed, ["parent"]);
    assert_eq!(get(&db, &t.id).parent.as_deref(), Some(s2.id.as_str()));
    assert_eq!(changes(&edited_events(&db, &t.id)[0])["parent"], json!({"old": s1.id, "new": s2.id}));
    assert_eq!(get(&db, &f1.id).progress.unwrap().total_points, 0.0, "the old branch lost the points at once");
    assert_eq!(get(&db, &f2.id).progress.unwrap().total_points, 5.0, "the new branch has them");
    assert_eq!(get(&db, &epic.id).progress.unwrap().total_points, 5.0);
    assert_eq!(db.children(&s2.id).unwrap(), [t.id.clone()]);
    assert!(db.children(&s1.id).unwrap().is_empty());

    // a whole feature moves with what is under it
    db.edit_task(&s1.id, &EditTask { parent: Some(f2.id.clone()), ..Default::default() }).unwrap();
    assert_eq!(get(&db, &s1.id).parent.as_deref(), Some(f2.id.as_str()));

    // to the top level
    let done = db.edit_task(&t.id, &EditTask { no_parent: true, ..Default::default() }).unwrap();
    assert_eq!(done.changed, ["parent"]);
    assert_eq!(get(&db, &t.id).parent, None);
    assert_eq!(changes(&edited_events(&db, &t.id)[1])["parent"], json!({"old": s2.id, "new": null}));
    // already there: nothing to do
    assert!(db.edit_task(&t.id, &EditTask { no_parent: true, ..Default::default() }).unwrap().changed.is_empty());
    cleanup(&path);
}

#[test]
fn the_parent_kind_rules_of_create_apply_to_a_move() {
    let (mut db, path) = setup("moverules");
    let epic = db.create_task(container("epic", "E", None)).unwrap();
    let feature = db.create_task(container("feature", "F", Some(&epic.id))).unwrap();
    let story = db.create_task(container("story", "S", Some(&feature.id))).unwrap();
    let t = db.create_task(under(work("T"), &story.id)).unwrap();
    let other = db.create_task(work("loose")).unwrap();
    for (item, parent, wanted) in [
        (&t.id, &feature.id, "a story"),   // a task goes under a story
        (&t.id, &epic.id, "a story"),
        (&t.id, &other.id, "a story"),     // under another task
        (&story.id, &epic.id, "a feature"),
        (&feature.id, &story.id, "below"), // under its own story: an ancestor cycle
        (&feature.id, &other.id, "an epic"),
        (&epic.id, &other.id, "cannot have a parent"),
    ] {
        let m = invalid(db.edit_task(item, &EditTask { parent: Some(parent.clone()), ..Default::default() }));
        assert!(m.contains(wanted), "{item} under {parent}: {m}");
    }
    let m = invalid(db.edit_task(&t.id, &EditTask { parent: Some("T-999".into()), ..Default::default() }));
    assert!(m.contains("does not exist"), "{m}");
    let m = invalid(db.edit_task(&t.id, &EditTask { parent: Some("banana".into()), ..Default::default() }));
    assert!(m.contains("T-<number>"), "{m}");
    assert_eq!(get(&db, &t.id).parent.as_deref(), Some(story.id.as_str()));
    cleanup(&path);
}

#[test]
fn an_item_cannot_become_its_own_ancestor() {
    let (mut db, path) = setup("cycle");
    let epic = db.create_task(container("epic", "E", None)).unwrap();
    let feature = db.create_task(container("feature", "F", Some(&epic.id))).unwrap();
    let story = db.create_task(container("story", "S", Some(&feature.id))).unwrap();
    // under itself, and under something below it
    let m = invalid(db.edit_task(&epic.id, &EditTask { parent: Some(epic.id.clone()), ..Default::default() }));
    assert!(m.contains("itself") || m.contains("below"), "{m}");
    let m = invalid(db.edit_task(&feature.id, &EditTask { parent: Some(feature.id.clone()), ..Default::default() }));
    assert!(m.contains("itself"), "{m}");
    let m = invalid(db.edit_task(&feature.id, &EditTask { parent: Some(story.id.clone()), ..Default::default() }));
    assert!(m.contains("below") || m.contains("itself") || m.contains("an epic"), "{m}");
    assert_eq!(get(&db, &feature.id).parent.as_deref(), Some(epic.id.as_str()));
    cleanup(&path);
}

#[test]
fn nothing_moves_under_a_cancelled_container_or_into_another_project() {
    let (mut db, path) = setup("movecancel");
    let s1 = db.create_task(container("story", "S1", None)).unwrap();
    let s2 = db.create_task(container("story", "S2", None)).unwrap();
    let t = db.create_task(under(work("T"), &s1.id)).unwrap();
    db.cancel(&s2.id, None, "dropped").unwrap();
    let m = conflict(db.edit_task(&t.id, &EditTask { parent: Some(s2.id.clone()), ..Default::default() }));
    assert!(m.contains("cancelled") && m.contains(&s2.id), "{m}");
    assert_eq!(get(&db, &t.id).parent.as_deref(), Some(s1.id.as_str()));
    // another project
    db.register(Some("x-1"), "p2", "dev").unwrap();
    let foreign = db.create_task(NewTask { ready: true, owner_role: Some("architect".into()), project: "p2".into(), title: "S".into(), kind: Some("story".into()), ..Default::default() }).unwrap();
    let m = invalid(db.edit_task(&t.id, &EditTask { parent: Some(foreign.id.clone()), ..Default::default() }));
    assert!(m.contains("project"), "{m}");
    cleanup(&path);
}

#[test]
fn a_move_and_a_kind_change_in_one_call_are_checked_together() {
    let (mut db, path) = setup("movekind");
    let s = db.create_task(container("story", "S", None)).unwrap();
    let t = db.create_task(work("T")).unwrap();
    let done = db.edit_task(&t.id, &EditTask { parent: Some(s.id.clone()), kind: Some("bug".into()), title: Some("T2".into()), ..Default::default() }).unwrap();
    assert_eq!(done.changed, ["title", "kind", "parent"]);
    let now = get(&db, &t.id);
    assert_eq!((now.kind.as_str(), now.parent.as_deref(), now.title.as_str()), ("bug", Some(s.id.as_str()), "T2"));
    assert_eq!(edited_events(&db, &t.id).len(), 1, "one event for the whole call");
    cleanup(&path);
}

// ---------- telling the people involved ----------

#[test]
fn the_holder_gets_a_note_with_the_changed_fields_and_the_new_acceptance() {
    let (mut db, path) = setup("tellholder");
    let t = held_by_dev1(&mut db, work("A"));
    let done = db
        .edit_task(&t.id, &EditTask { title: Some("A2".into()), acceptance: Some("1. one\n2. two".into()), ..Default::default() })
        .unwrap();
    let told = done.told.expect("the holder is told");
    assert_eq!(told.to, "dev-1");
    let notes = notes_of(&db, &t.id);
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].to.as_deref(), Some("dev-1"));
    assert_eq!(notes[0].delivery.as_deref(), Some("queued"));
    assert_eq!(notes[0].session, None, "from the person");
    let text = notes[0].text.as_deref().unwrap();
    assert!(text.starts_with(&format!("{} was edited by the person: title, acceptance", t.id)), "{text}");
    assert!(text.contains("1. one\n2. two"), "the new acceptance criteria are in it: {text}");
    // the holder gets it once, through its hold
    let taken = db.take_notes("dev-1").unwrap();
    assert_eq!(taken.len(), 1);
    assert_eq!(taken[0].task, t.id);
    assert!(taken[0].text.contains("was edited by"), "{}", taken[0].text);
    assert!(db.take_notes("dev-1").unwrap().is_empty(), "never twice");
    assert_eq!(notes_of(&db, &t.id)[0].delivery.as_deref(), Some("delivered"));
    assert!(db.note_delivered(told.note_id).unwrap());
    cleanup(&path);
}

#[test]
fn the_note_names_the_editor_and_leaves_the_acceptance_out_when_it_did_not_change() {
    let (mut db, path) = setup("notetext");
    let t = held_by_dev1(&mut db, work("A"));
    db.edit_task(&t.id, &EditTask { points: Some(8.0), description: Some("more".into()), name: Some("rev-1".into()), ..Default::default() }).unwrap();
    let text = notes_of(&db, &t.id)[0].text.clone().unwrap();
    assert!(text.starts_with(&format!("{} was edited by rev-1: description, points", t.id)), "{text}");
    assert!(!text.contains("1. acceptance of A"), "the acceptance did not change, so it is not repeated: {text}");
    assert_eq!(notes_of(&db, &t.id)[0].session.as_deref(), Some("rev-1"));
    cleanup(&path);
}

#[test]
fn no_note_when_the_editor_is_the_holder_itself() {
    let (mut db, path) = setup("selfedit");
    let t = held_by_dev1(&mut db, work("A"));
    let done = db.edit_task(&t.id, &EditTask { title: Some("mine".into()), name: Some("dev-1".into()), ..Default::default() }).unwrap();
    assert!(done.told.is_none());
    assert!(notes_of(&db, &t.id).is_empty());
    assert!(!db.has_notes("dev-1").unwrap());
    assert_eq!(edited_events(&db, &t.id).len(), 1, "it is still in the history");
    cleanup(&path);
}

#[test]
fn a_review_in_progress_is_told_and_an_item_waiting_for_review_tells_the_pinned_reviewer() {
    let (mut db, path) = setup("tellreviewer");
    let mut n = work("A");
    n.reviewer_role = Some("reviewer".into());
    let t = db.create_task(n).unwrap();
    db.claim_for("dev-1").unwrap().unwrap();
    db.start(&t.id, "dev-1", "m", "/w").unwrap();
    db.complete(&t.id, "dev-1", "f").unwrap();
    // in review, nobody holds the review and it is not pinned: nobody to tell
    assert_eq!(get(&db, &t.id).status, "in_review");
    let done = db.edit_task(&t.id, &title("A1")).unwrap();
    assert!(done.told.is_none());
    assert!(notes_of(&db, &t.id).is_empty());
    // a reviewer picks the review: it is told now
    db.claim_for("rev-1").unwrap().unwrap();
    assert_eq!(get(&db, &t.id).status, "reviewing");
    let done = db.edit_task(&t.id, &EditTask { description: Some("changed".into()), ..Default::default() }).unwrap();
    assert_eq!(done.told.as_ref().map(|t| t.to.as_str()), Some("rev-1"), "the reviewer");
    assert_eq!(notes_of(&db, &t.id)[0].to.as_deref(), Some("rev-1"));
    db.take_notes("rev-1").unwrap();

    // waiting for a review that is pinned to rev-2 (and nobody has it yet)
    let mut n = work("B");
    n.reviewer_role = Some("reviewer".into());
    n.reviewer_agent = Some("rev-2".into());
    let b = db.create_task(n).unwrap();
    db.claim_for("dev-2").unwrap().unwrap();
    db.start(&b.id, "dev-2", "m", "/w").unwrap();
    db.complete(&b.id, "dev-2", "f").unwrap();
    assert_eq!(get(&db, &b.id).status, "in_review");
    let done = db.edit_task(&b.id, &title("B2")).unwrap();
    assert_eq!(done.told.as_ref().map(|t| t.to.as_str()), Some("rev-2"));
    cleanup(&path);
}

#[test]
fn an_unheld_item_that_is_pinned_tells_the_pinned_session_and_one_that_is_not_pinned_tells_nobody() {
    let (mut db, path) = setup("tellpinned");
    let mut n = work("pinned");
    n.agent = Some("dev-2".into());
    let pinned = db.create_task(n).unwrap();
    let done = db.edit_task(&pinned.id, &title("pinned 2")).unwrap();
    assert_eq!(done.told.as_ref().map(|t| t.to.as_str()), Some("dev-2"));
    assert!(db.has_notes("dev-2").unwrap());
    let loose = db.create_task(work("loose")).unwrap();
    let done = db.edit_task(&loose.id, &title("loose 2")).unwrap();
    assert!(done.told.is_none());
    assert!(notes_of(&db, &loose.id).is_empty());
    assert_eq!(get(&db, &loose.id).title, "loose 2", "the edit itself is not refused");
    cleanup(&path);
}

#[test]
fn done_cancelled_and_container_edits_tell_nobody() {
    let (mut db, path) = setup("tellnone");
    let s = db.create_task(container("story", "S", None)).unwrap();
    assert!(db.edit_task(&s.id, &title("S2")).unwrap().told.is_none());
    let t = held_by_dev1(&mut db, work("A"));
    db.complete(&t.id, "dev-1", "f").unwrap();
    db.approve(&t.id, None).unwrap();
    assert!(db.edit_task(&t.id, &title("A2")).unwrap().told.is_none());
    let c = db.create_task(work("gone")).unwrap();
    db.cancel(&c.id, None, "no").unwrap();
    assert!(db.edit_task(&c.id, &title("gone 2")).unwrap().told.is_none());
    assert!(notes_of(&db, &c.id).is_empty() && notes_of(&db, &t.id).is_empty() && notes_of(&db, &s.id).is_empty());
    cleanup(&path);
}

#[test]
fn a_note_for_a_holder_that_lost_the_item_is_dropped_like_any_other() {
    let (mut db, path) = setup("dropped");
    let t = held_by_dev1(&mut db, work("A"));
    db.edit_task(&t.id, &title("A2")).unwrap();
    db.cancel(&t.id, None, "never mind").unwrap();
    assert_eq!(notes_of(&db, &t.id)[0].delivery.as_deref(), Some("dropped"));
    assert!(db.take_notes("dev-1").unwrap().is_empty());
    cleanup(&path);
}

// ---------- the other views follow ----------

#[test]
fn the_search_finds_the_new_text_and_not_the_old() {
    let (mut db, path) = setup("search");
    let mut n = work("Quokka feature");
    n.description = "uses the zebrafish protocol".into();
    n.acceptance = "1. handles marmoset input".into();
    let t = db.create_task(n).unwrap();
    let find = |db: &Db, q: &str| -> Vec<String> {
        db.search(&SearchRequest { text: Some(q.into()), ..Default::default() }).unwrap().hits.into_iter().map(|h| h.id).collect()
    };
    for q in ["Quokka", "zebrafish", "marmoset"] {
        assert_eq!(find(&db, q), [t.id.clone()], "{q} before");
    }
    db.edit_task(
        &t.id,
        &EditTask {
            title: Some("Wombat feature".into()),
            description: Some("uses the axolotl protocol".into()),
            acceptance: Some("1. handles pangolin input".into()),
            ..Default::default()
        },
    )
    .unwrap();
    for q in ["Quokka", "zebrafish", "marmoset"] {
        assert!(find(&db, q).is_empty(), "the old text {q} is gone from the index (it stays in the history)");
    }
    for q in ["Wombat", "axolotl", "pangolin"] {
        assert_eq!(find(&db, q), [t.id.clone()], "{q} after");
    }
    // the old text is still in the history
    assert_eq!(changes(&edited_events(&db, &t.id)[0])["title"]["old"], "Quokka feature");
    // a regex search sees the new text too
    let r = db.search(&SearchRequest { regex: Some("pangol.n".into()), ..Default::default() }).unwrap();
    assert_eq!(r.total, 1);
    cleanup(&path);
}

#[test]
fn points_and_priority_and_role_show_at_once_in_the_lists_and_the_rollups() {
    let (mut db, path) = setup("rollup");
    let story = db.create_task(container("story", "S", None)).unwrap();
    let a = db.create_task(under(work("A"), &story.id)).unwrap();
    let _b = db.create_task(under(work("B"), &story.id)).unwrap();
    assert_eq!(get(&db, &story.id).progress.unwrap().total_points, 4.0);
    db.edit_task(&a.id, &EditTask { points: Some(10.0), ..Default::default() }).unwrap();
    assert_eq!(get(&db, &story.id).progress.unwrap().total_points, 12.0);
    let listed = db.list_tasks(None, None).unwrap();
    assert_eq!(listed.iter().find(|t| t.id == a.id).unwrap().points, Some(10.0));
    assert!(listed.iter().find(|t| t.id == a.id).unwrap().edited_at.is_some());
    assert!(listed.iter().find(|t| t.id == story.id).unwrap().edited_at.is_none());
    cleanup(&path);
}

#[test]
fn an_edit_does_not_touch_tags_dependencies_pins_the_issue_or_the_status() {
    let (mut db, path) = setup("untouched");
    let base = db.create_task(work("base")).unwrap();
    let mut n = work("A");
    n.tags = Some(vec!["x".into()]);
    n.depends_on = Some(vec![base.id.clone()]);
    n.agent = Some("dev-1".into());
    n.reviewer_role = Some("reviewer".into());
    n.reviewer_agent = Some("rev-1".into());
    n.issue = Some("https://github.com/acme/widgets/issues/1".into());
    let t = db.create_task(n).unwrap();
    let before = get(&db, &t.id);
    db.edit_task(&t.id, &EditTask { title: Some("A2".into()), points: Some(9.0), ..Default::default() }).unwrap();
    let after = get(&db, &t.id);
    assert_eq!(after.tags, before.tags);
    assert_eq!(after.depends_on, before.depends_on);
    assert_eq!(after.agent, before.agent);
    assert_eq!(after.reviewer_agent, before.reviewer_agent);
    assert_eq!(after.issue, before.issue);
    assert_eq!(after.status, before.status);
    assert_eq!(after.created_at, before.created_at);
    cleanup(&path);
}

// ---------- the API ----------

const TOKEN: &str = "test-token";

fn app() -> axum::Router {
    let db = Db::open(":memory:").unwrap();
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
async fn patch_edits_an_item_and_every_payload_shows_edited_at() {
    let app = app();
    let (s, _) = call(&app, Method::POST, "/api/tasks", true, Some(json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "assignee_role": "dev", "points": 2.0}))).await;
    assert_eq!(s, StatusCode::CREATED);
    let (s, v) = call(&app, Method::PATCH, "/api/tasks/T-1", true, Some(json!({"title": "A2", "points": 5.0, "acceptance": "1. x"}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["task"]["title"], "A2");
    assert_eq!(v["changed"], json!(["title", "acceptance", "points"]));
    assert!(v["task"]["edited_at"].is_string());
    assert!(v["told"].is_null(), "nobody holds or is pinned to it");
    for uri in ["/api/tasks/T-1", "/ui/api/tasks/T-1"] {
        let (_, shown) = call(&app, Method::GET, uri, uri.starts_with("/api"), None).await;
        assert!(shown["task"]["edited_at"].is_string(), "{uri}");
        let ev: Vec<&Value> = shown["events"].as_array().unwrap().iter().filter(|e| e["kind"] == "edited").collect();
        assert_eq!(ev.len(), 1, "{uri}");
        let c: Value = serde_json::from_str(ev[0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(c["title"], json!({"old": "A", "new": "A2"}), "{uri}");
    }
    for uri in ["/api/tasks", "/ui/api/tasks"] {
        let (_, list) = call(&app, Method::GET, uri, uri.starts_with("/api"), None).await;
        assert!(list[0]["edited_at"].is_string(), "{uri}");
    }
    // nothing changed
    let (s, v) = call(&app, Method::PATCH, "/api/tasks/T-1", true, Some(json!({"title": "A2"}))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["changed"], json!([]));
    // a parent can be removed with no_parent
    let (_, _) = call(&app, Method::POST, "/api/tasks", true, Some(json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "S", "kind": "story"}))).await;
    let (s, v) = call(&app, Method::PATCH, "/api/tasks/T-1", true, Some(json!({"parent": "T-2"}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["task"]["parent"], "T-2");
    let (s, v) = call(&app, Method::PATCH, "/api/tasks/T-1", true, Some(json!({"no_parent": true}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["task"]["parent"].is_null());
}

#[tokio::test]
async fn patch_answers_400_409_404_and_401_and_ui_api_cannot_patch() {
    let app = app();
    call(&app, Method::POST, "/api/tasks", true, Some(json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "assignee_role": "dev"}))).await;
    let (s, v) = call(&app, Method::PATCH, "/api/tasks/T-1", true, Some(json!({"title": " "}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains("title"), "{v}");
    let (s, _) = call(&app, Method::PATCH, "/api/tasks/T-1", true, Some(json!({}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = call(&app, Method::PATCH, "/api/tasks/T-9", true, Some(json!({"title": "x"}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = call(&app, Method::PATCH, "/api/tasks/T-1", false, Some(json!({"title": "x"}))).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // the UI is read-only
    let (s, _) = call(&app, Method::PATCH, "/ui/api/tasks/T-1", false, Some(json!({"title": "x"}))).await;
    assert!(s == StatusCode::METHOD_NOT_ALLOWED || s == StatusCode::NOT_FOUND || s == StatusCode::UNAUTHORIZED, "{s}");
    let (_, shown) = call(&app, Method::GET, "/api/tasks/T-1", true, None).await;
    assert_eq!(shown["task"]["title"], "A");
}

#[tokio::test]
async fn patch_tells_the_holder_through_its_hold() {
    let db_path = tmp_path("api-hold");
    let db = Db::open(&db_path.to_string_lossy()).unwrap();
    let app = router(AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent"), Duration::from_millis(200)));
    call(&app, Method::POST, "/api/register", true, Some(json!({"name": "dev-1", "project": "p1", "role": "dev"}))).await;
    call(&app, Method::POST, "/api/tasks", true, Some(json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "assignee_role": "dev"}))).await;
    let (s, v) = call(&app, Method::GET, "/api/wait?name=dev-1", true, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    call(&app, Method::POST, "/api/tasks/T-1/start", true, Some(json!({"name": "dev-1", "branch": "m", "folder": "/w"}))).await;
    let (s, v) = call(&app, Method::PATCH, "/api/tasks/T-1", true, Some(json!({"acceptance": "1. new rule"}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["told"]["to"], "dev-1");
    assert_eq!(v["told"]["delivered"], false, "dev-1 has no open connection: queued");
    let (s, v) = call(&app, Method::GET, "/api/hold?name=dev-1&task=T-1", true, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v.to_string().contains("was edited by"), "{v}");
    assert!(v.to_string().contains("1. new rule"), "{v}");
    cleanup(&db_path);
}

#[test]
fn the_old_server_task_without_edited_at_still_parses() {
    let v = json!({"id": "T-1", "project": "p", "title": "t", "description": "", "acceptance": "", "assignee_role": "dev",
        "points": null, "status": "todo", "holder": null, "worker": null, "branch": null, "folder": null,
        "created_at": "x", "updated_at": "x"});
    let t: Task = serde_json::from_value(v).unwrap();
    assert_eq!(t.edited_at, None);
}

#[tokio::test]
async fn an_edit_is_announced_on_the_ui_change_stream_and_one_that_changes_nothing_is_not() {
    let db = Db::open(":memory:").unwrap();
    let state = AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent"), Duration::from_millis(200));
    let app = router(state.clone());
    call(&app, Method::POST, "/api/tasks", true, Some(json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "assignee_role": "dev"}))).await;
    let before = *state.changes.borrow();
    let (s, _) = call(&app, Method::PATCH, "/api/tasks/T-1", true, Some(json!({"title": "A"}))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(*state.changes.borrow(), before, "nothing changed, nothing announced");
    let (s, _) = call(&app, Method::PATCH, "/api/tasks/T-1", true, Some(json!({"title": "B"}))).await;
    assert_eq!(s, StatusCode::OK);
    assert!(*state.changes.borrow() > before, "the backlog, board and Gantt refetch");
}
