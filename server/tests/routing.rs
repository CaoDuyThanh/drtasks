//! Routing controls: pin a task to one session (agent) and order by priority.

use drtasks_server::db::{Db, DbError};
use drtasks_types::NewTask;
use rusqlite::Connection;
use std::path::PathBuf;

fn task(title: &str, agent: Option<&str>, priority: Option<i64>) -> NewTask {
    NewTask { ready: true,
        project: "p1".into(),
        title: title.into(),
        description: String::new(),
        acceptance: String::new(),
        assignee_role: "dev".into(),
        points: Some(1.0),
        kind: None,
        parent: None,
        tags: None,
        agent: agent.map(String::from),
        priority,
        depends_on: None,
        reviewer_role: None,
        reviewer_agent: None,
        found_in: None,
        owner_role: Some("architect".into()),
        name: None,
        issue: None,
    }
}

fn container(kind: &str, agent: Option<&str>, priority: Option<i64>) -> NewTask {
    NewTask { ready: true,
        assignee_role: String::new(),
        points: None,
        kind: Some(kind.into()),
        ..task("c", agent, priority)
    }
}

fn two_devs() -> Db {
    let mut db = Db::open(":memory:").unwrap();
    db.register(Some("dev-1"), "p1", "dev").unwrap();
    db.register(Some("dev-2"), "p1", "dev").unwrap();
    db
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

/// Run a delivered task to `done` so the session is free for the next one.
fn finish(db: &mut Db, who: &str, id: &str) {
    db.start(id, who, "master", "/w").unwrap();
    db.complete(id, who, "f").unwrap();
    db.approve(id, None).unwrap();
}

// ---------- routing ----------

#[test]
fn a_pinned_task_goes_to_the_pinned_session_only_even_when_the_other_asks_first() {
    let mut db = two_devs();
    let t = db.create_task(task("pinned", Some("dev-2"), None)).unwrap();
    assert_eq!(t.agent.as_deref(), Some("dev-2"));
    assert_eq!(t.priority, 0);

    // dev-1 is idle and asks first: nothing for it
    assert_eq!(claim(&mut db, "dev-1"), None);
    assert_eq!(claim(&mut db, "dev-1"), None);
    // dev-2 gets it, and re-delivery works as before
    assert_eq!(claim(&mut db, "dev-2"), Some(t.id.clone()));
    assert_eq!(claim(&mut db, "dev-2"), Some(t.id.clone()));
    assert_eq!(claim(&mut db, "dev-1"), None);
}

#[test]
fn an_unpinned_task_still_goes_to_whoever_asks() {
    let mut db = two_devs();
    let t = db.create_task(task("free", None, None)).unwrap();
    assert_eq!(claim(&mut db, "dev-2"), Some(t.id.clone()));
    assert_eq!(claim(&mut db, "dev-1"), None, "already held by dev-2");
    // and the first asker wins the next one
    let u = db.create_task(task("free too", None, None)).unwrap();
    assert_eq!(claim(&mut db, "dev-1"), Some(u.id));
}

#[test]
fn a_pin_to_an_unknown_name_does_not_attach_to_a_later_session_with_that_label() {
    let mut db = Db::open(":memory:").unwrap();
    db.register(Some("dev-1"), "p1", "dev").unwrap();
    // the agent has not registered yet
    let t = db.create_task(task("for the future", Some("dev-9"), None)).unwrap();
    assert_eq!(claim(&mut db, "dev-1"), None);
    assert_eq!(db.get_task(&t.id).unwrap().0.status, "todo");
    assert_eq!(db.get_task(&t.id).unwrap().0.holder, None);

    // an unpinned task behind it is still delivered (the pin only blocks that one task)
    let free = db.create_task(task("free", None, None)).unwrap();
    assert_eq!(claim(&mut db, "dev-1"), Some(free.id.clone()));
    finish(&mut db, "dev-1", &free.id);

    // A later session with the same display name has a different ID, so it cannot inherit this pin.
    db.register(Some("dev-9"), "p1", "dev").unwrap();
    assert_eq!(claim(&mut db, "dev-1"), None);
    assert_eq!(claim(&mut db, "dev-9"), None);
    let task = db.get_task(&t.id).unwrap().0;
    assert_eq!(task.agent.as_deref(), Some("dev-9"));
    assert_eq!(task.status, "todo");
}

#[test]
fn a_pinned_agent_that_is_busy_does_not_release_the_task_to_an_idle_session() {
    let mut db = two_devs();
    let first = db.create_task(task("first", Some("dev-2"), None)).unwrap();
    let second = db.create_task(task("second", Some("dev-2"), None)).unwrap();
    assert_eq!(claim(&mut db, "dev-2"), Some(first.id.clone()));
    db.start(&first.id, "dev-2", "master", "/w").unwrap();
    // dev-2 is busy; dev-1 is idle and asks: the second pinned task still waits
    assert_eq!(claim(&mut db, "dev-1"), None);
    assert_eq!(claim(&mut db, "dev-2"), None, "busy sessions get nothing more");
    db.complete(&first.id, "dev-2", "f").unwrap();
    assert_eq!(claim(&mut db, "dev-1"), None);
    assert_eq!(claim(&mut db, "dev-2"), Some(second.id));
}

#[test]
fn priority_beats_creation_order_and_ties_fall_back_to_creation_order() {
    let mut db = two_devs();
    let low = db.create_task(task("low (oldest)", None, None)).unwrap().id;
    let tie_a = db.create_task(task("p5 first", None, Some(5))).unwrap().id;
    let tie_b = db.create_task(task("p5 second", None, Some(5))).unwrap().id;
    let top = db.create_task(task("p10 newest", None, Some(10))).unwrap().id;
    let negative = db.create_task(task("negative", None, Some(-3))).unwrap().id;

    let mut order = Vec::new();
    for _ in 0..5 {
        let id = claim(&mut db, "dev-1").expect("something to claim");
        finish(&mut db, "dev-1", &id);
        order.push(id);
    }
    assert_eq!(order, vec![top, tie_a, tie_b, low, negative]);
    assert_eq!(claim(&mut db, "dev-1"), None);
}

#[test]
fn priority_only_orders_what_the_session_is_eligible_for() {
    let mut db = two_devs();
    let pinned_high = db.create_task(task("pinned high", Some("dev-2"), Some(100))).unwrap().id;
    let free_low = db.create_task(task("free low", None, Some(1))).unwrap().id;
    let free_mid = db.create_task(task("free mid", None, Some(50))).unwrap().id;
    // dev-1 must not see the pinned one even though it has the highest priority
    assert_eq!(claim(&mut db, "dev-1"), Some(free_mid.clone()));
    finish(&mut db, "dev-1", &free_mid);
    assert_eq!(claim(&mut db, "dev-1"), Some(free_low));
    // dev-2 takes the pinned one first
    assert_eq!(claim(&mut db, "dev-2"), Some(pinned_high));
}

#[test]
fn a_held_task_is_redelivered_before_a_newer_higher_priority_task() {
    let mut db = two_devs();
    let first = db.create_task(task("first", None, None)).unwrap().id;
    assert_eq!(claim(&mut db, "dev-1"), Some(first.clone()));
    db.create_task(task("urgent", None, Some(99))).unwrap();
    // picked but not confirmed yet: the same task comes back, not the urgent one
    assert_eq!(claim(&mut db, "dev-1"), Some(first));
}

#[test]
fn pins_and_priorities_are_per_project_and_role() {
    let mut db = Db::open(":memory:").unwrap();
    db.register(Some("dev-1"), "p1", "dev").unwrap();
    db.register(Some("other"), "p2", "dev").unwrap();
    let t = NewTask { ready: true, project: "p2".into(), ..task("other project", Some("other"), Some(9)) };
    let t = db.create_task(t).unwrap();
    assert_eq!(claim(&mut db, "dev-1"), None);
    assert_eq!(claim(&mut db, "other"), Some(t.id));
}

// ---------- validation ----------

#[test]
fn agent_names_must_be_1_to_40_characters_of_letters_digits_dash_underscore_dot() {
    let mut db = Db::open(":memory:").unwrap();
    let too_long = "a".repeat(41);
    for bad in ["", "has space", "dev/1", "dev:1", "ü", "dev,1", too_long.as_str()] {
        let m = invalid(db.create_task(task("x", Some(bad), None)));
        assert!(m.to_lowercase().contains("agent"), "{bad:?}: {m}");
    }
    assert!(db.list_tasks(None, None).unwrap().is_empty(), "nothing was created");
    let ok40 = "A".repeat(40);
    for good in ["dev-1", "Dev_2", "a.b-c_D9", "x", ok40.as_str()] {
        let t = db.create_task(task("x", Some(good), None)).unwrap();
        assert_eq!(t.agent.as_deref(), Some(good), "names keep their case");
    }
}

#[test]
fn a_registered_agent_with_another_role_is_rejected_with_a_plain_message() {
    let mut db = Db::open(":memory:").unwrap();
    db.register(Some("dev-2"), "p1", "frontend").unwrap();
    let m = invalid(db.create_task(task("x", Some("dev-2"), None)));
    assert_eq!(m, "agent dev-2 has role frontend, the task needs role dev");
    // the same session registered in another project does not count: it may re-register here later
    db.register(Some("far"), "p2", "frontend").unwrap();
    assert!(db.create_task(task("x", Some("far"), None)).is_ok());
    // a registered agent with the right role, and one that is not registered yet, are accepted
    db.register(Some("ok-dev"), "p1", "dev").unwrap();
    assert!(db.create_task(task("x", Some("ok-dev"), None)).is_ok());
    assert!(db.create_task(task("x", Some("not-yet"), None)).is_ok());
}

#[test]
fn containers_cannot_have_an_agent_or_a_priority() {
    let mut db = Db::open(":memory:").unwrap();
    for kind in ["epic", "feature", "story"] {
        let m = invalid(db.create_task(container(kind, Some("dev-1"), None)));
        assert!(m.contains(kind) && m.contains("agent"), "{kind}: {m}");
        let m = invalid(db.create_task(container(kind, None, Some(5))));
        assert!(m.contains(kind) && m.contains("priority"), "{kind}: {m}");
        // priority 0 and no agent are fine
        let c = db.create_task(container(kind, None, Some(0))).unwrap();
        assert_eq!((c.agent, c.priority), (None, 0));
        let c = db.create_task(container(kind, None, None)).unwrap();
        assert_eq!((c.agent, c.priority), (None, 0));
    }
}

// ---------- assign ----------

#[test]
fn assign_changes_the_pin_and_priority_while_the_task_is_todo() {
    let mut db = two_devs();
    let t = db.create_task(task("x", None, None)).unwrap().id;

    let a = db.assign(&t, Some(Some("dev-2")), None).unwrap();
    assert_eq!((a.agent.as_deref(), a.priority), (Some("dev-2"), 0));
    let a = db.assign(&t, None, Some(7)).unwrap(); // priority only, the pin stays
    assert_eq!((a.agent.as_deref(), a.priority), (Some("dev-2"), 7));
    let a = db.assign(&t, Some(Some("dev-1")), Some(-1)).unwrap(); // both at once, re-pin
    assert_eq!((a.agent.as_deref(), a.priority), (Some("dev-1"), -1));
    let a = db.assign(&t, Some(None), None).unwrap(); // clear the pin, priority stays
    assert_eq!((a.agent, a.priority), (None, -1));

    // the routing follows: pinned to dev-2 means dev-1 gets nothing
    db.assign(&t, Some(Some("dev-2")), None).unwrap();
    assert_eq!(claim(&mut db, "dev-1"), None);
    assert_eq!(claim(&mut db, "dev-2"), Some(t.clone()));
}

#[test]
fn assign_records_pinned_unpinned_and_priority_events() {
    let mut db = two_devs();
    let t = db.create_task(task("x", Some("dev-1"), Some(2))).unwrap().id;
    db.assign(&t, Some(Some("dev-2")), None).unwrap();
    db.assign(&t, Some(None), Some(9)).unwrap();
    db.assign(&t, Some(Some("dev-1")), None).unwrap();
    let seen: Vec<(String, Option<String>)> = db
        .get_task(&t)
        .unwrap()
        .1
        .into_iter()
        .filter(|e| matches!(e.kind.as_str(), "pinned" | "unpinned" | "priority"))
        .map(|e| (e.kind, e.text))
        .collect();
    let ev = |k: &str, t: &str| (k.to_string(), Some(t.to_string()));
    assert_eq!(
        seen,
        vec![
            ev("pinned", "dev-1"),   // at creation
            ev("priority", "2"),     // at creation
            ev("pinned", "dev-2"),   // re-pinned
            ev("unpinned", "dev-2"), // cleared (text = the agent that was released)
            ev("priority", "9"),
            ev("pinned", "dev-1"),
        ]
    );
}

#[test]
fn assign_that_changes_nothing_records_nothing_and_never_fails_on_state() {
    let mut db = two_devs();
    let t = db.create_task(task("x", Some("dev-1"), Some(3))).unwrap();
    let before = db.get_task(&t.id).unwrap();
    let same = db.assign(&t.id, Some(Some("dev-1")), Some(3)).unwrap();
    assert_eq!(same, before.0);
    assert_eq!(db.assign(&t.id, None, None).unwrap(), before.0);
    assert_eq!(db.get_task(&t.id).unwrap().1.len(), before.1.len());
    // clearing a pin that is not there is a no-op too
    let free = db.create_task(task("y", None, None)).unwrap();
    assert_eq!(db.assign(&free.id, Some(None), None).unwrap(), free);
    // even once the task is held, a request that changes nothing is fine
    assert_eq!(claim(&mut db, "dev-1"), Some(t.id.clone()));
    assert!(db.assign(&t.id, Some(Some("dev-1")), Some(3)).is_ok());
}

#[test]
fn assign_is_a_conflict_unless_the_task_is_todo() {
    let mut db = two_devs();
    let t = db.create_task(task("x", None, None)).unwrap().id;
    assert_eq!(claim(&mut db, "dev-2"), Some(t.clone())); // picked by dev-2
    let m = conflict(db.assign(&t, Some(Some("dev-1")), None));
    assert_eq!(m, format!("{t} is held by dev-2; the holder must release it first"));
    conflict(db.assign(&t, None, Some(5)));
    db.start(&t, "dev-2", "master", "/w").unwrap(); // in progress
    conflict(db.assign(&t, None, Some(1)));
    db.complete(&t, "dev-2", "f").unwrap(); // in review: nobody holds it any more
    let m = conflict(db.assign(&t, None, Some(5)));
    assert!(m.contains("in_review") && m.contains("todo"), "{m}");
    db.approve(&t, None).unwrap();
    let m = conflict(db.assign(&t, Some(Some("dev-1")), None));
    assert!(m.contains("done"), "{m}");
    let task = db.get_task(&t).unwrap().0;
    assert_eq!((task.agent, task.priority), (None, 0), "rejected changes change nothing");

    // after a release the task is todo again and can be re-pinned
    let u = db.create_task(task_with("u")).unwrap().id;
    assert_eq!(claim(&mut db, "dev-1"), Some(u.clone()));
    db.release(&u, "dev-1").unwrap();
    assert!(db.assign(&u, Some(Some("dev-2")), None).is_ok());
}

fn task_with(title: &str) -> NewTask {
    task(title, None, None)
}

#[test]
fn assign_validates_like_create_and_rejects_unknown_items_and_containers() {
    let mut db = two_devs();
    db.register(Some("fe-1"), "p1", "frontend").unwrap();
    let t = db.create_task(task("x", None, None)).unwrap().id;
    let m = invalid(db.assign(&t, Some(Some("fe-1")), None));
    assert_eq!(m, "agent fe-1 has role frontend, the task needs role dev");
    invalid(db.assign(&t, Some(Some("bad name")), None));
    invalid(db.assign(&t, Some(Some("")), None));
    assert_eq!(db.get_task(&t).unwrap().0.agent, None, "failed calls change nothing");
    // unknown agents are accepted (they may join later)
    assert!(db.assign(&t, Some(Some("later-dev")), None).is_ok());

    assert!(matches!(db.assign("T-99", None, Some(1)), Err(DbError::NotFound(_))));
    assert!(matches!(db.assign("nonsense", None, Some(1)), Err(DbError::NotFound(_))));

    let e = db.create_task(container("epic", None, None)).unwrap().id;
    assert!(invalid(db.assign(&e, Some(Some("dev-1")), None)).contains("epic"));
    assert!(invalid(db.assign(&e, None, Some(4))).contains("priority"));
    assert!(db.assign(&e, Some(None), Some(0)).is_ok(), "clearing nothing on a container is harmless");
}

#[test]
fn list_can_filter_by_agent_and_every_task_carries_agent_and_priority() {
    let mut db = two_devs();
    let a = db.create_task(task("a", Some("dev-1"), Some(4))).unwrap().id;
    let _b = db.create_task(task("b", Some("dev-2"), None)).unwrap().id;
    let _c = db.create_task(task("c", None, None)).unwrap().id;
    let only = db.list_tasks_query(&drtasks_server::db::TaskFilter { agent: Some("dev-1"), ..Default::default() }).unwrap();
    assert_eq!(only.len(), 1);
    assert_eq!((only[0].id.as_str(), only[0].priority), (a.as_str(), 4));
    let all = db.list_tasks(None, None).unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(all[2].agent, None);
}

// ---------- migration: a database from the previous schema version ----------

fn tmp_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("drtasks-route-{tag}-{}-{nanos}.db", std::process::id()))
}

fn cleanup(path: &PathBuf) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

/// A database exactly as the tags task left it: schema version 3, no agent and no priority.
fn build_v3_file(path: &PathBuf) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "CREATE TABLE sessions (name TEXT PRIMARY KEY, project TEXT NOT NULL, role TEXT NOT NULL, last_seen TEXT NOT NULL);
         CREATE TABLE tasks (
             num INTEGER PRIMARY KEY AUTOINCREMENT, project TEXT NOT NULL, title TEXT NOT NULL,
             description TEXT NOT NULL, acceptance TEXT NOT NULL, assignee_role TEXT NOT NULL, points REAL,
             status TEXT NOT NULL, holder TEXT, worker TEXT, branch TEXT, folder TEXT,
             created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
             kind TEXT NOT NULL DEFAULT 'task', parent_num INTEGER REFERENCES tasks(num)
         );
         CREATE INDEX tasks_queue ON tasks (status, project, assignee_role, num);
         CREATE INDEX tasks_parent ON tasks (parent_num, num);
         CREATE TABLE task_events (
             id INTEGER PRIMARY KEY AUTOINCREMENT, task_num INTEGER NOT NULL REFERENCES tasks(num),
             at TEXT NOT NULL, kind TEXT NOT NULL, session TEXT, text TEXT
         );
         CREATE INDEX task_events_task ON task_events (task_num, id);
         CREATE TABLE task_tags (task_num INTEGER NOT NULL REFERENCES tasks(num), tag TEXT NOT NULL, PRIMARY KEY (task_num, tag));
         CREATE INDEX task_tags_tag ON task_tags (tag);
         INSERT INTO sessions VALUES ('dev-1','p1','dev','2026-11-17T00:00:00.000Z');
         INSERT INTO tasks (num, project, title, description, acceptance, assignee_role, points, status,
                            created_at, updated_at, kind, parent_num)
         VALUES (1,'p1','old todo A','','','dev',1.0,'todo','2026-11-17T00:00:00.000Z','2026-11-17T00:00:00.000Z','task',NULL),
                (2,'p1','old todo B','','','dev',2.0,'todo','2026-11-17T00:00:01.000Z','2026-11-17T00:00:01.000Z','task',NULL),
                (3,'p1','old done','','','dev',3.0,'done','2026-11-17T00:00:02.000Z','2026-11-17T00:00:03.000Z','task',NULL);
         INSERT INTO task_events (task_num, at, kind) VALUES (1,'2026-11-17T00:00:00.000Z','created'),
                (2,'2026-11-17T00:00:01.000Z','created'),(3,'2026-11-17T00:00:02.000Z','created');
         INSERT INTO task_tags VALUES (1, 'old-tag');",
    )
    .unwrap();
    for sql in ["ALTER TABLE tasks DROP COLUMN owner_role", "ALTER TABLE tasks DROP COLUMN created_by", "ALTER TABLE sessions DROP COLUMN limited_until", "ALTER TABLE sessions DROP COLUMN limit_reported_at", "ALTER TABLE sessions DROP COLUMN codex_thread", "ALTER TABLE sessions DROP COLUMN codex_seen_at", "ALTER TABLE sessions DROP COLUMN account_id", "ALTER TABLE tasks DROP COLUMN acked_at", "ALTER TABLE tasks DROP COLUMN pin_wait_since", "ALTER TABLE tasks DROP COLUMN reviewer_required", "ALTER TABLE tasks DROP COLUMN reviewer_defaulted", "ALTER TABLE sessions DROP COLUMN model", "ALTER TABLE sessions DROP COLUMN model_updated_at", "ALTER TABLE sessions DROP COLUMN effort", "ALTER TABLE sessions DROP COLUMN effort_updated_at", "ALTER TABLE tasks DROP COLUMN blocked"] {
        let _ = conn.execute(sql, []); // migration 14 will add them again
    }
    conn.pragma_update(None, "user_version", 3).unwrap();
}

fn user_version(path: &PathBuf) -> i64 {
    Connection::open(path).unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap()
}

#[test]
fn a_version_3_database_gets_agent_and_priority_and_old_rows_keep_working() {
    let path = tmp_path("v3");
    build_v3_file(&path);
    let p = path.to_string_lossy().to_string();
    {
        let mut db = Db::open(&p).unwrap();
        for id in ["T-1", "T-2", "T-3"] {
            let t = db.get_task(id).unwrap().0;
            assert_eq!((t.agent.clone(), t.priority), (None, 0), "{id}: NULL and 0 for old rows");
        }
        assert_eq!(db.get_task("T-1").unwrap().0.tags, vec!["old-tag".to_string()]);
        // old rows are routed as before: oldest first, then the pinned/prioritised new ones
        assert_eq!(claim(&mut db, "dev-1"), Some("T-1".into()));
        finish(&mut db, "dev-1", "T-1");
        let urgent = db.create_task(task("urgent", None, Some(5))).unwrap().id;
        assert_eq!(urgent, "T-4");
        assert_eq!(claim(&mut db, "dev-1"), Some("T-4".into()), "priority 5 beats the old T-2");
        finish(&mut db, "dev-1", "T-4");
        assert_eq!(claim(&mut db, "dev-1"), Some("T-2".into()));
        // an old row can be pinned and prioritised after the upgrade
        db.release("T-2", "dev-1").unwrap();
        let t = db.assign("T-2", Some(Some("dev-1")), Some(8)).unwrap();
        assert_eq!((t.agent.as_deref(), t.priority), (Some("dev-1"), 8));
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
    assert!(cols.contains(&"agent".to_string()) && cols.contains(&"priority".to_string()), "{cols:?}");
    drop(conn);
    // a second open changes nothing
    {
        let db = Db::open(&p).unwrap();
        assert_eq!(db.get_task("T-2").unwrap().0.agent.as_deref(), Some("dev-1"));
        assert_eq!(db.get_task("T-3").unwrap().0.priority, 0);
    }
    assert_eq!(user_version(&path), 24);
    cleanup(&path);
}
