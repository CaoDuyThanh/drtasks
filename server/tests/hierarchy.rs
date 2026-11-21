//! Item kinds, parent links, rules and the migration runner (database level).

use drtasks_server::db::{Db, DbError};
use drtasks_types::NewTask;
use rusqlite::Connection;
use std::path::PathBuf;

const KINDS: [&str; 5] = ["epic", "feature", "story", "task", "bug"];

fn is_container(kind: &str) -> bool {
    matches!(kind, "epic" | "feature" | "story")
}

/// A valid new item of `kind` (work items get a role and points, containers neither).
fn item(kind: &str, project: &str, title: &str, parent: Option<&str>) -> NewTask {
    NewTask { ready: true,
        project: project.into(),
        title: title.into(),
        description: String::new(),
        acceptance: String::new(),
        assignee_role: if is_container(kind) { String::new() } else { "dev".into() },
        points: if is_container(kind) { None } else { Some(1.0) },
        kind: Some(kind.into()),
        parent: parent.map(String::from),
        tags: None,
        agent: None,
        priority: None,
        depends_on: None,
        reviewer_role: None,
        reviewer_agent: None,
        found_in: None,
        owner_role: Some("architect".into()),
        name: None,
        issue: None,
    }
}

fn mem() -> Db {
    Db::open(":memory:").unwrap()
}

fn tmp_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("drtasks-mig-{tag}-{}-{nanos}.db", std::process::id()))
}

fn cleanup(path: &PathBuf) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

/// The schema exactly as the first slice created it (no `user_version`, no kind/parent).
const V1_SCHEMA: &str = "
CREATE TABLE sessions (
    name TEXT PRIMARY KEY, project TEXT NOT NULL, role TEXT NOT NULL, last_seen TEXT NOT NULL
);
CREATE TABLE tasks (
    num INTEGER PRIMARY KEY AUTOINCREMENT,
    project TEXT NOT NULL, title TEXT NOT NULL, description TEXT NOT NULL,
    acceptance TEXT NOT NULL, assignee_role TEXT NOT NULL, points REAL,
    status TEXT NOT NULL, holder TEXT, worker TEXT, branch TEXT, folder TEXT,
    created_at TEXT NOT NULL, updated_at TEXT NOT NULL
);
CREATE INDEX tasks_queue ON tasks (status, project, assignee_role, num);
CREATE TABLE task_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    task_num INTEGER NOT NULL REFERENCES tasks(num),
    at TEXT NOT NULL, kind TEXT NOT NULL, session TEXT, text TEXT
);
CREATE INDEX task_events_task ON task_events (task_num, id);
";

/// Build an old database file with two tasks (one held, one done) and their events.
fn build_v1_file(path: &PathBuf, user_version: i64) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(V1_SCHEMA).unwrap();
    conn.execute_batch(
        "INSERT INTO sessions VALUES ('dev-1','p1','dev','2026-11-17T00:00:00.000Z');
         INSERT INTO tasks (num, project, title, description, acceptance, assignee_role, points,
                            status, holder, worker, branch, folder, created_at, updated_at)
         VALUES (1,'p1','old held','d1','a1','dev',2.5,'in_progress','dev-1','dev-1','master','/w',
                 '2026-11-17T00:00:01.000Z','2026-11-17T00:00:02.000Z'),
                (2,'p1','old done','d2','a2','dev',NULL,'done',NULL,'dev-1',NULL,NULL,
                 '2026-11-17T00:00:03.000Z','2026-11-17T00:00:04.000Z');
         INSERT INTO task_events (task_num, at, kind, session, text) VALUES
            (1,'2026-11-17T00:00:01.000Z','created',NULL,NULL),
            (1,'2026-11-17T00:00:01.500Z','assigned','dev-1',NULL),
            (1,'2026-11-17T00:00:02.000Z','started','dev-1','branch master, folder /w'),
            (2,'2026-11-17T00:00:03.000Z','created',NULL,NULL),
            (2,'2026-11-17T00:00:04.000Z','approved',NULL,'ok');",
    )
    .unwrap();
    for sql in ["ALTER TABLE tasks DROP COLUMN owner_role", "ALTER TABLE tasks DROP COLUMN created_by", "ALTER TABLE sessions DROP COLUMN limited_until", "ALTER TABLE sessions DROP COLUMN limit_reported_at", "ALTER TABLE sessions DROP COLUMN codex_thread", "ALTER TABLE sessions DROP COLUMN codex_seen_at", "ALTER TABLE sessions DROP COLUMN account_id", "ALTER TABLE tasks DROP COLUMN acked_at", "ALTER TABLE tasks DROP COLUMN pin_wait_since", "ALTER TABLE tasks DROP COLUMN reviewer_required", "ALTER TABLE tasks DROP COLUMN reviewer_defaulted", "ALTER TABLE sessions DROP COLUMN model", "ALTER TABLE sessions DROP COLUMN model_updated_at", "ALTER TABLE sessions DROP COLUMN effort", "ALTER TABLE sessions DROP COLUMN effort_updated_at", "ALTER TABLE tasks DROP COLUMN blocked"] {
        let _ = conn.execute(sql, []); // migration 14 will add them again
    }
    conn.pragma_update(None, "user_version", user_version).unwrap();
}

fn user_version(path: &PathBuf) -> i64 {
    Connection::open(path)
        .unwrap()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap()
}

// ---------- migrations ----------

fn check_upgrade(initial_user_version: i64, tag: &str) {
    let path = tmp_path(tag);
    build_v1_file(&path, initial_user_version);
    let p = path.to_string_lossy().to_string();

    let before = {
        let db = Db::open(&p).unwrap();
        let (t1, e1) = db.get_task("T-1").unwrap();
        assert_eq!(t1.kind, "task");
        assert_eq!(t1.parent, None);
        assert_eq!(t1.title, "old held");
        // held by dev-1 and working: the migration starts its ping clock at the upgrade, so it is
        // not stalled (and not pinged) just because the fixture is old
        assert_eq!(t1.status, "in_progress");
        assert!(t1.confirmed, "it was already running, so it counts as confirmed");
        assert!(t1.holder_seen_at.is_some());
        assert_eq!(t1.holder.as_deref(), Some("dev-1"));
        assert_eq!(t1.points, Some(2.5));
        let kinds: Vec<&str> = e1.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(kinds, ["created", "assigned", "started"]);
        assert_eq!(e1[2].text.as_deref(), Some("branch master, folder /w"));
        let (t2, e2) = db.get_task("T-2").unwrap();
        assert_eq!((t2.kind.as_str(), t2.parent.clone(), t2.status.as_str()), ("task", None, "done"));
        assert_eq!(e2.len(), 2);
        assert_eq!(db.list_sessions().unwrap().len(), 1);
        db.list_tasks(None, None).unwrap()
    };
    assert_eq!(user_version(&path), 21);

    // second open: nothing changes
    {
        let db = Db::open(&p).unwrap();
        assert_eq!(db.list_tasks(None, None).unwrap(), before);
        assert_eq!(db.get_task("T-1").unwrap().1.len(), 3);
    }
    assert_eq!(user_version(&path), 21);

    // the upgraded database accepts new items next to the old rows
    {
        let mut db = Db::open(&p).unwrap();
        let epic = db.create_task(item("epic", "p1", "new epic", None)).unwrap();
        assert_eq!(epic.id, "T-3");
        let story = db.create_task(item("story", "p1", "s", None)).unwrap();
        db.create_task(item("task", "p1", "child of a new story", Some(&story.id))).unwrap();
        assert_eq!(db.list_tasks(None, None).unwrap().len(), 5);
    }
    cleanup(&path);
}

#[test]
fn version_1_file_with_user_version_0_is_upgraded_in_place() {
    // the real database created by the first slice never set user_version
    check_upgrade(0, "v0");
}

#[test]
fn version_1_file_with_user_version_1_is_upgraded_in_place() {
    check_upgrade(1, "v1");
}

#[test]
fn fresh_database_is_at_the_latest_version_and_reopening_is_idempotent() {
    let path = tmp_path("fresh");
    let p = path.to_string_lossy().to_string();
    {
        let mut db = Db::open(&p).unwrap();
        db.create_task(item("task", "p1", "x", None)).unwrap();
    }
    assert_eq!(user_version(&path), 21);
    {
        let db = Db::open(&p).unwrap();
        assert_eq!(db.list_tasks(None, None).unwrap().len(), 1);
    }
    assert_eq!(user_version(&path), 21);
    cleanup(&path);
}

#[test]
fn a_database_from_a_newer_server_is_refused() {
    let path = tmp_path("newer");
    build_v1_file(&path, 99);
    let err = Db::open(&path.to_string_lossy()).err().expect("must refuse");
    assert!(err.to_string().contains("newer"), "{err}");
    assert_eq!(user_version(&path), 99, "must not touch it");
    cleanup(&path);
}

// ---------- rules ----------

fn allowed_parent(kind: &str) -> Option<&'static str> {
    match kind {
        "feature" => Some("epic"),
        "story" => Some("feature"),
        "task" | "bug" => Some("story"),
        _ => None, // epic: no parent
    }
}

#[test]
fn every_kind_and_parent_kind_pair() {
    let mut db = mem();
    // one valid item of each kind to use as a parent
    let epic = db.create_task(item("epic", "p1", "E", None)).unwrap();
    let feature = db.create_task(item("feature", "p1", "F", Some(&epic.id))).unwrap();
    let story = db.create_task(item("story", "p1", "S", Some(&feature.id))).unwrap();
    let task = db.create_task(item("task", "p1", "T", Some(&story.id))).unwrap();
    let bug = db.create_task(item("bug", "p1", "B", Some(&story.id))).unwrap();
    let parents = [
        ("epic", &epic.id),
        ("feature", &feature.id),
        ("story", &story.id),
        ("task", &task.id),
        ("bug", &bug.id),
    ];
    assert_eq!(task.kind, "task");
    assert_eq!(bug.kind, "bug");
    assert_eq!(task.parent.as_deref(), Some(story.id.as_str()));

    for kind in KINDS {
        for (pkind, pid) in parents {
            let result = db.create_task(item(kind, "p1", "child", Some(pid)));
            let should_work = allowed_parent(kind) == Some(pkind);
            match (should_work, result) {
                (true, Ok(t)) => {
                    assert_eq!(t.kind, kind);
                    assert_eq!(t.parent.as_deref(), Some(pid.as_str()));
                }
                (false, Err(DbError::Invalid(msg))) => {
                    assert!(msg.len() > 10, "message too short: {msg}");
                }
                (expected, other) => {
                    panic!("{kind} under {pkind}: expected ok={expected}, got {other:?}")
                }
            }
        }
    }
}

#[test]
fn parent_is_optional_for_every_kind() {
    let mut db = mem();
    for kind in KINDS {
        let t = db.create_task(item(kind, "p1", kind, None)).unwrap();
        assert_eq!(t.kind, kind);
        assert_eq!(t.parent, None);
    }
}

#[test]
fn kind_defaults_to_task_and_unknown_kinds_are_rejected() {
    let mut db = mem();
    let mut n = item("task", "p1", "x", None);
    n.kind = None;
    assert_eq!(db.create_task(n).unwrap().kind, "task");

    let mut n = item("task", "p1", "x", None);
    n.kind = Some("saga".into());
    match db.create_task(n) {
        Err(DbError::Invalid(m)) => assert!(m.contains("saga") && m.contains("epic"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(db.list_tasks(None, None).unwrap().len(), 1, "nothing created by the failed call");
}

#[test]
fn unknown_and_malformed_parents_are_rejected() {
    let mut db = mem();
    match db.create_task(item("task", "p1", "x", Some("T-99"))) {
        Err(DbError::Invalid(m)) => assert!(m.contains("T-99"), "{m}"),
        other => panic!("{other:?}"),
    }
    match db.create_task(item("task", "p1", "x", Some("banana"))) {
        Err(DbError::Invalid(m)) => assert!(m.contains("banana"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert!(db.list_tasks(None, None).unwrap().is_empty());
}

#[test]
fn parent_in_another_project_is_rejected() {
    let mut db = mem();
    let story = db.create_task(item("story", "p2", "S", None)).unwrap();
    match db.create_task(item("task", "p1", "x", Some(&story.id))) {
        Err(DbError::Invalid(m)) => assert!(m.contains("p2") && m.contains("p1"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert!(db.create_task(item("task", "p2", "ok", Some(&story.id))).is_ok());
}

#[test]
fn containers_reject_points_and_ignore_the_role() {
    let mut db = mem();
    for kind in ["epic", "feature", "story"] {
        let mut n = item(kind, "p1", "c", None);
        n.points = Some(3.0);
        match db.create_task(n) {
            Err(DbError::Invalid(m)) => assert!(m.contains("points"), "{kind}: {m}"),
            other => panic!("{kind}: {other:?}"),
        }
        // a role may be given but is ignored: it is not stored
        let mut n = item(kind, "p1", "c", None);
        n.assignee_role = "dev".into();
        let t = db.create_task(n).unwrap();
        assert_eq!(t.assignee_role, "", "{kind}");
        assert_eq!(t.points, None);
    }
}

#[test]
fn work_items_still_need_a_role() {
    let mut db = mem();
    for kind in ["task", "bug"] {
        let mut n = item(kind, "p1", "w", None);
        n.assignee_role = String::new();
        match db.create_task(n) {
            Err(DbError::Invalid(m)) => assert!(m.contains("role"), "{kind}: {m}"),
            other => panic!("{kind}: {other:?}"),
        }
    }
}

#[test]
fn containers_are_never_claimed_even_by_a_matching_session() {
    let mut db = mem();
    db.register(Some("dev-1"), "p1", "dev").unwrap();
    // containers first (oldest), each even carries the matching role in its input
    let mut e = item("epic", "p1", "E", None);
    e.assignee_role = "dev".into();
    let e = db.create_task(e).unwrap();
    let mut f = item("feature", "p1", "F", Some(&e.id));
    f.assignee_role = "dev".into();
    let f = db.create_task(f).unwrap();
    let mut s = item("story", "p1", "S", Some(&f.id));
    s.assignee_role = "dev".into();
    let s = db.create_task(s).unwrap();

    assert!(db.claim_for("dev-1").unwrap().is_none(), "containers must never be handed out");

    // work items under them are handed out, oldest first, and the containers are never held
    let t = db.create_task(item("task", "p1", "T", Some(&s.id))).unwrap();
    let b = db.create_task(item("bug", "p1", "B", Some(&s.id))).unwrap();
    let got = db.claim_for("dev-1").unwrap().unwrap();
    assert_eq!(got.id, t.id);
    db.start(&t.id, "dev-1", "master", "/w").unwrap();
    db.complete(&t.id, "dev-1", "done").unwrap();
    assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, b.id);
    for id in [&e.id, &f.id, &s.id] {
        let c = db.get_task(id).unwrap().0;
        // never held by anyone; the status is the computed one (a task is in review, a bug is
        // picked and in progress) and no longer the stored 'todo'
        assert_eq!((c.status.as_str(), c.holder), ("in_progress", None), "{id}");
    }

    // nobody can run work-flow steps on a container either
    assert!(matches!(db.start(&e.id, "dev-1", "b", "/f"), Err(DbError::Conflict(_))));
    assert!(matches!(db.approve(&e.id, None), Err(DbError::Conflict(_))));
}

#[test]
fn children_are_listed_in_creation_order_and_filters_work() {
    let mut db = mem();
    let epic = db.create_task(item("epic", "p1", "E", None)).unwrap();
    let f1 = db.create_task(item("feature", "p1", "F1", Some(&epic.id))).unwrap();
    let f2 = db.create_task(item("feature", "p1", "F2", Some(&epic.id))).unwrap();
    let _other = db.create_task(item("epic", "p1", "E2", None)).unwrap();
    assert_eq!(db.children(&epic.id).unwrap(), vec![f1.id.clone(), f2.id.clone()]);
    assert!(db.children(&f1.id).unwrap().is_empty());
    assert!(matches!(db.children("T-99"), Err(DbError::NotFound(_))));

    let features = db.list_tasks_filtered(None, None, Some("feature")).unwrap();
    assert_eq!(features.len(), 2);
    assert!(features.iter().all(|t| t.kind == "feature"));
    assert_eq!(db.list_tasks_filtered(None, None, None).unwrap().len(), 4);
    assert_eq!(db.list_tasks(None, None).unwrap().len(), 4);
}
