//! Dependencies between work items and the computed `blocked` status.

use drtasks_server::db::{Db, DbError};
use drtasks_types::NewTask;
use rusqlite::Connection;
use std::path::PathBuf;

fn item(project: &str, title: &str, deps: &[&str]) -> NewTask {
    NewTask { ready: true,
        project: project.into(),
        title: title.into(),
        description: String::new(),
        acceptance: String::new(),
        assignee_role: "dev".into(),
        points: Some(1.0),
        kind: None,
        parent: None,
        tags: None,
        agent: None,
        priority: None,
        depends_on: if deps.is_empty() { None } else { Some(deps.iter().map(|d| d.to_string()).collect()) },
        reviewer_role: None,
        reviewer_agent: None,
        found_in: None,
        owner_role: Some("architect".into()),
        name: None,
        issue: None,
    }
}

fn container(kind: &str, parent: Option<&str>) -> NewTask {
    NewTask { ready: true,
        assignee_role: String::new(),
        points: None,
        kind: Some(kind.into()),
        parent: parent.map(String::from),
        ..item("p1", "c", &[])
    }
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

fn invalid(r: Result<impl std::fmt::Debug, DbError>) -> String {
    match r {
        Err(DbError::Invalid(m)) => m,
        other => panic!("expected Invalid, got {other:?}"),
    }
}

fn conflict(r: Result<impl std::fmt::Debug, DbError>) -> String {
    match r {
        Err(DbError::Conflict(m)) => m,
        other => panic!("expected Conflict, got {other:?}"),
    }
}

fn claim(db: &mut Db, who: &str) -> Option<String> {
    db.claim_for(who).unwrap().map(|t| t.id)
}

fn finish(db: &mut Db, who: &str, id: &str) {
    db.start(id, who, "master", "/w").unwrap();
    db.complete(id, who, "f").unwrap();
    db.approve(id, None).unwrap();
}

fn status(db: &Db, id: &str) -> String {
    db.get_task(id).unwrap().0.status
}

fn blocked_by(db: &Db, id: &str) -> Vec<String> {
    db.get_task(id).unwrap().0.blocked_by
}

// ---------- blocked status and routing ----------

#[test]
fn an_item_with_open_dependencies_is_blocked_and_never_claimed_until_they_are_done() {
    let mut db = Db::open(":memory:").unwrap();
    db.register(Some("dev-1"), "p1", "dev").unwrap();
    let a = db.create_task(item("p1", "A", &[])).unwrap();
    let b = db.create_task(item("p1", "B depends on A", &[&a.id])).unwrap();
    assert_eq!(b.status, "blocked", "as returned by create");
    assert_eq!(b.depends_on, s(&[&a.id]));
    assert_eq!(b.blocked_by, s(&[&a.id]));
    assert!(a.depends_on.is_empty() && a.blocked_by.is_empty());

    // an idle session gets A only; B waits even though it is the next in line
    assert_eq!(claim(&mut db, "dev-1"), Some(a.id.clone()));
    db.start(&a.id, "dev-1", "master", "/w").unwrap();
    assert_eq!(claim(&mut db, "dev-1"), None);
    db.complete(&a.id, "dev-1", "f").unwrap();
    assert_eq!((status(&db, &b.id).as_str(), blocked_by(&db, &b.id)), ("blocked", s(&[&a.id])), "in review is not done");
    db.approve(&a.id, None).unwrap();

    // A is done: B is todo again and is handed out
    let b_now = db.get_task(&b.id).unwrap().0;
    assert_eq!((b_now.status.as_str(), b_now.blocked_by.len()), ("todo", 0));
    assert_eq!(b_now.depends_on, s(&[&a.id]), "the dependency stays recorded");
    assert_eq!(claim(&mut db, "dev-1"), Some(b.id));
}

#[test]
fn a_blocked_item_is_not_claimed_even_when_it_is_the_only_one_and_the_session_is_idle() {
    let mut db = Db::open(":memory:").unwrap();
    db.register(Some("dev-1"), "p1", "dev").unwrap();
    // A is pinned to somebody else, so dev-1 can never take it; B waits for A
    let mut a = item("p1", "A", &[]);
    a.agent = Some("dev-9".into());
    let a = db.create_task(a).unwrap();
    db.create_task(item("p1", "B", &[&a.id])).unwrap();
    for _ in 0..3 {
        assert_eq!(claim(&mut db, "dev-1"), None);
    }
}

#[test]
fn all_dependencies_must_be_done_and_blocked_by_shrinks() {
    let mut db = Db::open(":memory:").unwrap();
    db.register(Some("dev-1"), "p1", "dev").unwrap();
    let a1 = db.create_task(item("p1", "A1", &[])).unwrap().id;
    let a2 = db.create_task(item("p1", "A2", &[])).unwrap().id;
    let b = db.create_task(item("p1", "B", &[&a2, &a1, &a1])).unwrap(); // duplicates collapse, order by id
    assert_eq!(b.depends_on, s(&[&a1, &a2]));
    assert_eq!(b.blocked_by, s(&[&a1, &a2]));

    finish_in_order(&mut db, &a1);
    assert_eq!((status(&db, &b.id).as_str(), blocked_by(&db, &b.id)), ("blocked", s(&[&a2])));
    finish_in_order(&mut db, &a2);
    assert_eq!((status(&db, &b.id).as_str(), blocked_by(&db, &b.id)), ("todo", vec![]));
}

/// Claim the oldest claimable task for dev-1 (it must be `id`) and take it to done.
fn finish_in_order(db: &mut Db, id: &str) {
    assert_eq!(claim(db, "dev-1").as_deref(), Some(id));
    finish(db, "dev-1", id);
}

#[test]
fn reopening_a_done_dependency_blocks_dependents_that_have_not_started_and_flags_running_ones() {
    // There is no command that reopens a done item yet, so the test puts the dependency back into
    // review through a second connection and rejects it, which is the path the task describes.
    let path = tmp_path("reopen");
    let p = path.to_string_lossy().to_string();
    let mut db = Db::open(&p).unwrap();
    db.register(Some("dev-1"), "p1", "dev").unwrap();
    db.register(Some("dev-2"), "p1", "dev").unwrap();
    let d = db.create_task(item("p1", "D", &[])).unwrap().id;
    let running = db.create_task(item("p1", "running dependent", &[&d])).unwrap().id;
    let waiting = db.create_task(item("p1", "not started dependent", &[&d])).unwrap().id;
    finish_in_order(&mut db, &d); // D done
    assert_eq!(status(&db, &waiting), "todo");

    assert_eq!(claim(&mut db, "dev-2"), Some(running.clone()));
    db.start(&running, "dev-2", "master", "/w").unwrap(); // in progress

    // D is reopened and rejected back to todo
    Connection::open(&path)
        .unwrap()
        .execute("UPDATE tasks SET status = 'in_review' WHERE num = ?1", [d.trim_start_matches("T-").parse::<i64>().unwrap()])
        .unwrap();
    db.reject(&d, "needs more work").unwrap();
    assert_eq!(db.get_task(&d).unwrap().0.status, "todo");

    // the one that has not started is blocked again and cannot be claimed
    let w = db.get_task(&waiting).unwrap().0;
    assert_eq!((w.status.as_str(), w.blocked_by.clone()), ("blocked", s(&[&d])));
    assert_eq!(claim(&mut db, "dev-1"), Some(d.clone()), "only the reopened dependency is claimable");
    db.release(&d, "dev-1").unwrap();
    // the one already running keeps running, flagged with what it is blocked by
    let r = db.get_task(&running).unwrap().0;
    assert_eq!((r.status.as_str(), r.holder.as_deref(), r.blocked_by.clone()), ("in_progress", Some("dev-2"), s(&[&d])));
    db.complete(&running, "dev-2", "f").unwrap(); // it can still be finished
    assert_eq!(status(&db, &running), "in_review");
    drop(db);
    cleanup(&path);
}

#[test]
fn blocked_items_count_as_todo_in_the_rollup() {
    let mut db = Db::open(":memory:").unwrap();
    db.register(Some("dev-1"), "p1", "dev").unwrap();
    let e = db.create_task(container("epic", None)).unwrap().id;
    let f = db.create_task(container("feature", Some(&e))).unwrap().id;
    let st = db.create_task(container("story", Some(&f))).unwrap().id;
    let mut a = item("p1", "A", &[]);
    a.parent = Some(st.clone());
    a.points = Some(2.0);
    let a = db.create_task(a).unwrap().id;
    let mut b = item("p1", "B", &[&a]);
    b.parent = Some(st.clone());
    b.points = Some(3.0);
    let b = db.create_task(b).unwrap().id;
    assert_eq!(status(&db, &b), "blocked");

    // nothing started, one blocked: the containers are todo, with all points counted
    for id in [&st, &f, &e] {
        let c = db.get_task(id).unwrap().0;
        assert_eq!(c.status, "todo", "{id}: blocked counts like todo");
        let p = c.progress.unwrap();
        assert_eq!((p.done_points, p.total_points, p.unpointed), (0.0, 5.0, 0));
    }
    // A done, B (no longer blocked) todo: some done and some not
    finish_in_order(&mut db, &a);
    for id in [&st, &f, &e] {
        let c = db.get_task(id).unwrap().0;
        assert_eq!((c.status.as_str(), c.progress.unwrap().done_points), ("in_progress", 2.0), "{id}");
    }
    finish_in_order(&mut db, &b);
    for id in [&st, &f, &e] {
        assert_eq!(status(&db, id), "done", "{id}");
    }
}

#[test]
fn the_status_filter_uses_the_computed_blocked_status() {
    let mut db = Db::open(":memory:").unwrap();
    let a = db.create_task(item("p1", "A", &[])).unwrap().id;
    let b = db.create_task(item("p1", "B", &[&a])).unwrap().id;
    let c = db.create_task(item("p1", "C", &[&b])).unwrap().id;
    let ids = |db: &Db, st: &str| -> Vec<String> {
        db.list_tasks(None, Some(st)).unwrap().into_iter().map(|t| t.id).collect()
    };
    assert_eq!(ids(&db, "blocked"), vec![b.clone(), c.clone()]);
    assert_eq!(ids(&db, "todo"), vec![a.clone()], "blocked items are not todo");
    // every listed item carries depends_on and blocked_by
    let all = db.list_tasks(None, None).unwrap();
    assert_eq!(all[2].depends_on, s(&[&b]));
    assert_eq!(all[2].blocked_by, s(&[&b]));
}

// ---------- validation ----------

#[test]
fn self_dependencies_and_cycles_are_rejected_with_a_message_naming_the_cycle() {
    let mut db = Db::open(":memory:").unwrap();
    let t1 = db.create_task(item("p1", "one", &[])).unwrap().id;
    let t2 = db.create_task(item("p1", "two", &[&t1])).unwrap().id;
    let t3 = db.create_task(item("p1", "three", &[&t2])).unwrap().id;

    // self
    let m = invalid(db.update_deps(&t1, &s(&[&t1]), &[]));
    assert!(m.contains("T-1 -> T-1") && m.contains("itself"), "{m}");
    // direct cycle: T-1 would depend on T-2 which depends on T-1
    let m = invalid(db.update_deps(&t1, &s(&[&t2]), &[]));
    assert!(m.contains("T-1 -> T-2 -> T-1"), "{m}");
    // a longer cycle: T-1 -> T-3 -> T-2 -> T-1
    let m = invalid(db.update_deps(&t1, &s(&[&t3]), &[]));
    assert!(m.contains("T-1 -> T-3 -> T-2 -> T-1"), "{m}");
    assert!(m.to_lowercase().contains("cycle"), "{m}");
    // nothing was recorded by the failed calls
    assert!(db.get_task(&t1).unwrap().0.depends_on.is_empty());
    assert_eq!(db.get_task(&t1).unwrap().1.len(), 1, "no depends events for rejected changes");
    // a diamond is not a cycle
    let t4 = db.create_task(item("p1", "four", &[&t2, &t3])).unwrap();
    assert_eq!(t4.depends_on, s(&[&t2, &t3]));
}

#[test]
fn a_cycle_inside_one_call_is_found_and_the_whole_call_changes_nothing() {
    let mut db = Db::open(":memory:").unwrap();
    let a = db.create_task(item("p1", "A", &[])).unwrap().id;
    let b = db.create_task(item("p1", "B", &[])).unwrap().id;
    let c = db.create_task(item("p1", "C", &[])).unwrap().id;
    // A -> B and B -> A in one call: the second edge closes a cycle
    let m = invalid(db.update_deps(&a, &s(&[&b]), &[]).and_then(|_| db.update_deps(&b, &s(&[&a]), &[])));
    assert!(m.contains("T-2 -> T-1 -> T-2"), "{m}");
    // one valid and one cyclic addition in a single call: neither is recorded
    db.update_deps(&c, &s(&[&a]), &[]).unwrap(); // C depends on A (A depends on B)
    let before = db.get_task(&a).unwrap().0;
    let m = invalid(db.update_deps(&a, &s(&[&c]), &[]));
    assert!(m.contains("cycle"), "{m}");
    assert_eq!(db.get_task(&a).unwrap().0, before);
    // removing an edge and adding the reverse in one call is fine
    let t = db.update_deps(&a, &s(&[&c]), &s(&[&b])).err();
    assert!(matches!(t, Some(DbError::Invalid(_))), "A -> C closes a cycle through C -> A: {t:?}");
}

#[test]
fn cross_project_container_unknown_and_malformed_dependencies_are_rejected() {
    let mut db = Db::open(":memory:").unwrap();
    let other = db.create_task(item("p2", "other project", &[])).unwrap().id;
    let epic = db.create_task(container("epic", None)).unwrap().id;
    let ok = db.create_task(item("p1", "ok", &[])).unwrap().id;

    let m = invalid(db.create_task(item("p1", "x", &[&other])));
    assert!(m.contains("p2") && m.contains("p1") && m.contains(&other), "{m}");
    let m = invalid(db.create_task(item("p1", "x", &[&epic])));
    assert!(m.contains(&epic) && m.contains("epic"), "{m}");
    let m = invalid(db.create_task(item("p1", "x", &["T-99"])));
    assert!(m.contains("T-99") && m.contains("does not exist"), "{m}");
    let m = invalid(db.create_task(item("p1", "x", &["banana"])));
    assert!(m.contains("banana"), "{m}");
    // a container cannot have dependencies, on create or later
    let mut c = container("story", None);
    c.depends_on = Some(s(&[&ok]));
    assert!(invalid(db.create_task(c)).contains("story"));
    assert!(invalid(db.update_deps(&epic, &s(&[&ok]), &[])).contains("epic"));
    // the same checks apply to update_deps
    assert!(invalid(db.update_deps(&ok, &s(&[&other]), &[])).contains("p2"));
    assert!(invalid(db.update_deps(&ok, &s(&["T-99"]), &[])).contains("T-99"));
    assert!(matches!(db.update_deps("T-99", &s(&[&ok]), &[]), Err(DbError::NotFound(_))));
    // failed creates leave nothing behind
    assert_eq!(db.list_tasks(None, None).unwrap().len(), 3);
}

// ---------- update_deps ----------

#[test]
fn update_deps_adds_removes_and_records_depends_and_undepends_events() {
    let mut db = Db::open(":memory:").unwrap();
    let a = db.create_task(item("p1", "A", &[])).unwrap().id;
    let b = db.create_task(item("p1", "B", &[])).unwrap().id;
    let c = db.create_task(item("p1", "C", &[&a])).unwrap().id;
    assert_eq!(status(&db, &c), "blocked");

    let t = db.update_deps(&c, &s(&[&b]), &s(&[&a])).unwrap();
    assert_eq!((t.depends_on.clone(), t.blocked_by.clone()), (s(&[&b]), s(&[&b])));
    let t = db.update_deps(&c, &[], &s(&[&b, "T-77"])).unwrap(); // removing something absent is a no-op
    assert!(t.depends_on.is_empty());
    assert_eq!(t.status, "todo", "no dependencies left: claimable again");
    // adding one that is already there is a no-op
    db.update_deps(&c, &s(&[&a]), &[]).unwrap();
    let before = db.get_task(&c).unwrap();
    assert_eq!(db.update_deps(&c, &s(&[&a]), &[]).unwrap(), before.0);
    assert_eq!(db.get_task(&c).unwrap().1.len(), before.1.len());

    let seen: Vec<(String, String)> = db
        .get_task(&c)
        .unwrap()
        .1
        .into_iter()
        .filter(|e| e.kind == "depends" || e.kind == "undepends")
        .map(|e| (e.kind, e.text.unwrap()))
        .collect();
    let ev = |k: &str, t: &str| (k.to_string(), t.to_string());
    assert_eq!(
        seen,
        // creation, then call 1 (removals before additions), call 2, call 3
        vec![ev("depends", "T-1"), ev("undepends", "T-1"), ev("depends", "T-2"), ev("undepends", "T-2"), ev("depends", "T-1")]
    );
    // the same id in add and remove is an error
    assert!(invalid(db.update_deps(&c, &s(&[&b]), &s(&[&b]))).contains(&b));
}

#[test]
fn dependencies_can_only_change_while_the_item_is_todo_or_blocked() {
    let mut db = Db::open(":memory:").unwrap();
    db.register(Some("dev-1"), "p1", "dev").unwrap();
    let dep = db.create_task(item("p1", "dep", &[])).unwrap().id;
    let other = db.create_task(item("p1", "other", &[])).unwrap().id;
    let t = db.create_task(item("p1", "t", &[])).unwrap().id;
    // blocked is fine
    db.update_deps(&other, &s(&[&dep]), &[]).unwrap();
    assert!(db.update_deps(&other, &[], &s(&[&dep])).is_ok());
    // dev-1 takes `dep` first (oldest), then `other`, then t: use an explicit pin-free order
    assert_eq!(claim(&mut db, "dev-1"), Some(dep.clone()));
    let m = conflict(db.update_deps(&dep, &s(&[&t]), &[]));
    assert!(m.contains("held by dev-1"), "{m}");
    db.start(&dep, "dev-1", "master", "/w").unwrap();
    conflict(db.update_deps(&dep, &s(&[&t]), &[]));
    db.complete(&dep, "dev-1", "f").unwrap();
    let m = conflict(db.update_deps(&dep, &s(&[&t]), &[]));
    assert!(m.contains("in_review") && m.contains("todo"), "{m}");
    db.approve(&dep, None).unwrap();
    let m = conflict(db.update_deps(&dep, &s(&[&t]), &[]));
    assert!(m.contains("done"), "{m}");
    assert!(db.get_task(&dep).unwrap().0.depends_on.is_empty(), "rejected changes change nothing");
}

#[test]
fn creating_an_item_records_depends_events_and_assign_still_works_on_a_blocked_item() {
    let mut db = Db::open(":memory:").unwrap();
    let a = db.create_task(item("p1", "A", &[])).unwrap().id;
    let b = db.create_task(item("p1", "B", &[&a])).unwrap().id;
    let kinds: Vec<(String, Option<String>)> = db.get_task(&b).unwrap().1.into_iter().map(|e| (e.kind, e.text)).collect();
    assert_eq!(kinds, vec![("created".to_string(), None), ("depends".to_string(), Some(a.clone()))]);
    // a blocked item is todo underneath: it can be pinned and prioritised
    assert_eq!(status(&db, &b), "blocked");
    let t = db.assign(&b, Some(Some("dev-2")), Some(5)).unwrap();
    assert_eq!((t.agent.as_deref(), t.priority, t.status.as_str()), (Some("dev-2"), 5, "blocked"));
    // and a blocked item has no holder, so it cannot be started or completed
    assert!(matches!(db.start(&b, "dev-1", "m", "/f"), Err(DbError::Conflict(_))));
}

// ---------- migration: a database from the previous schema version ----------

fn tmp_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("drtasks-deps-{tag}-{}-{nanos}.db", std::process::id()))
}

fn cleanup(path: &PathBuf) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

/// A database exactly as the routing task left it: schema version 4, no task_deps.
fn build_v4_file(path: &PathBuf) {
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
         CREATE TABLE task_events (
             id INTEGER PRIMARY KEY AUTOINCREMENT, task_num INTEGER NOT NULL REFERENCES tasks(num),
             at TEXT NOT NULL, kind TEXT NOT NULL, session TEXT, text TEXT
         );
         CREATE INDEX task_events_task ON task_events (task_num, id);
         CREATE TABLE task_tags (task_num INTEGER NOT NULL REFERENCES tasks(num), tag TEXT NOT NULL, PRIMARY KEY (task_num, tag));
         CREATE INDEX task_tags_tag ON task_tags (tag);
         INSERT INTO sessions VALUES ('dev-1','p1','dev','2026-11-17T00:00:00.000Z');
         INSERT INTO tasks (num, project, title, description, acceptance, assignee_role, points, status,
                            created_at, updated_at, kind, parent_num, agent, priority)
         VALUES (1,'p1','old todo','','','dev',1.0,'todo','2026-11-17T00:00:00.000Z','2026-11-17T00:00:00.000Z','task',NULL,NULL,0),
                (2,'p1','old done','','','dev',2.0,'done','2026-11-17T00:00:01.000Z','2026-11-17T00:00:02.000Z','task',NULL,'dev-1',3);
         INSERT INTO task_events (task_num, at, kind) VALUES (1,'2026-11-17T00:00:00.000Z','created'),(2,'2026-11-17T00:00:01.000Z','created');
         INSERT INTO task_tags VALUES (2, 'old-tag');",
    )
    .unwrap();
    for sql in ["ALTER TABLE tasks DROP COLUMN owner_role", "ALTER TABLE tasks DROP COLUMN created_by", "ALTER TABLE sessions DROP COLUMN limited_until", "ALTER TABLE sessions DROP COLUMN limit_reported_at", "ALTER TABLE sessions DROP COLUMN codex_thread", "ALTER TABLE sessions DROP COLUMN codex_seen_at", "ALTER TABLE sessions DROP COLUMN account_id", "ALTER TABLE tasks DROP COLUMN acked_at", "ALTER TABLE tasks DROP COLUMN pin_wait_since", "ALTER TABLE tasks DROP COLUMN reviewer_required", "ALTER TABLE tasks DROP COLUMN reviewer_defaulted", "ALTER TABLE sessions DROP COLUMN model", "ALTER TABLE sessions DROP COLUMN model_updated_at", "ALTER TABLE sessions DROP COLUMN effort", "ALTER TABLE sessions DROP COLUMN effort_updated_at", "ALTER TABLE tasks DROP COLUMN blocked"] {
        let _ = conn.execute(sql, []); // migration 14 will add them again
    }
    conn.pragma_update(None, "user_version", 4).unwrap();
}

fn user_version(path: &PathBuf) -> i64 {
    Connection::open(path).unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap()
}

#[test]
fn a_version_4_database_gets_the_dependencies_table_and_old_rows_keep_working() {
    let path = tmp_path("v4");
    build_v4_file(&path);
    let p = path.to_string_lossy().to_string();
    {
        let mut db = Db::open(&p).unwrap();
        let old = db.get_task("T-1").unwrap().0;
        assert_eq!((old.status.as_str(), old.depends_on.len(), old.blocked_by.len()), ("todo", 0, 0));
        let done = db.get_task("T-2").unwrap().0;
        assert_eq!((done.agent.as_deref(), done.priority, done.tags.clone()), (Some("dev-1"), 3, s(&["old-tag"])));
        // old rows are routed as before, and new dependencies work on top of them
        let n = db.create_task(item("p1", "new, after the old done one", &["T-2"])).unwrap();
        assert_eq!((n.id.as_str(), n.status.as_str()), ("T-3", "todo"), "its dependency is already done");
        let m = db.create_task(item("p1", "waits for the old todo", &["T-1"])).unwrap();
        assert_eq!(m.status, "blocked");
        db.register(Some("dev-2"), "p1", "dev").unwrap();
        assert_eq!(claim(&mut db, "dev-2"), Some("T-1".into()));
    }
    assert_eq!(user_version(&path), 26);
    let conn = Connection::open(&path).unwrap();
    let table: String = conn
        .query_row("SELECT name FROM sqlite_master WHERE type='table' AND name='task_deps'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(table, "task_deps");
    drop(conn);
    {
        let db = Db::open(&p).unwrap(); // a second open changes nothing
        assert_eq!(db.get_task("T-4").unwrap().0.depends_on, s(&["T-1"]));
    }
    assert_eq!(user_version(&path), 26);
    cleanup(&path);
}

#[test]
fn the_primary_key_stops_duplicate_dependency_rows() {
    let path = tmp_path("pk");
    let p = path.to_string_lossy().to_string();
    {
        let mut db = Db::open(&p).unwrap();
        let a = db.create_task(item("p1", "A", &[])).unwrap().id;
        db.create_task(item("p1", "B", &[&a])).unwrap();
    }
    let conn = Connection::open(&path).unwrap();
    assert!(conn.execute("INSERT INTO task_deps (task_num, depends_on_num) VALUES (2, 1)", []).is_err());
    cleanup(&path);
}
