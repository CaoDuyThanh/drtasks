//! Session identity (a stable key per Claude Code session) and the display name.

use drtasks_server::db::{Db, DbError, RegisterOptions};
use rusqlite::Connection;
use std::path::PathBuf;

fn opts(key: Option<&str>) -> RegisterOptions {
    RegisterOptions {
        session_key: key.map(String::from),
        ..Default::default()
    }
}

fn register(db: &mut Db, name: &str, key: Option<&str>) -> Result<drtasks_types::Session, DbError> {
    db.register_with(Some(name), "p1", "dev", &opts(key))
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

fn tmp_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("drtasks-ident-{tag}-{}-{nanos}.db", std::process::id()))
}

fn cleanup(path: &PathBuf) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

fn stored_key(path: &PathBuf, name: &str) -> Option<String> {
    Connection::open(path)
        .unwrap()
        .query_row("SELECT session_key FROM sessions WHERE name = ?1", [name], |r| r.get(0))
        .unwrap()
}

// ---------- the conflict rule ----------

#[test]
fn a_live_session_with_another_key_is_refused_unless_it_is_a_takeover() {
    let path = tmp_path("conflict");
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    let dev = register(&mut db, "dev-1", Some("key-A")).unwrap();
    assert_eq!(stored_key(&path, "dev-1").as_deref(), Some("key-A"));

    // key-A is listening: another session with key-B cannot take the name
    let _wait = db.live().wait_guard(&dev.id);
    let m = conflict(register(&mut db, "dev-1", Some("key-B")));
    assert_eq!(m, "dev-1 is in use by another live session; pick another name or pass --takeover");
    assert_eq!(stored_key(&path, "dev-1").as_deref(), Some("key-A"), "a refused registration changes nothing");

    // the same key is the normal re-registration, also while live
    assert!(register(&mut db, "dev-1", Some("key-A")).is_ok());
    // no key at all (a client outside Claude Code): cannot tell, allowed, the stored key stays
    assert!(register(&mut db, "dev-1", None).is_ok());
    assert_eq!(stored_key(&path, "dev-1").as_deref(), Some("key-A"));

    // --takeover allows it and replaces the key
    let take = RegisterOptions { session_key: Some("key-B".into()), takeover: true, ..Default::default() };
    assert!(db.register_with(Some("dev-1"), "p1", "dev", &take).is_ok());
    assert_eq!(stored_key(&path, "dev-1").as_deref(), Some("key-B"));
    cleanup(&path);
}

#[test]
fn a_dead_old_session_can_be_replaced_and_a_hold_counts_as_live() {
    let path = tmp_path("dead");
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    register(&mut db, "dev-1", Some("key-A")).unwrap();
    // no open connection: the old session is not live, another key is the normal re-registration
    let dev = register(&mut db, "dev-1", Some("key-B")).unwrap();
    assert_eq!(stored_key(&path, "dev-1").as_deref(), Some("key-B"));
    {
        let _hold = db.live().hold_guard(&dev.id);
        conflict(register(&mut db, "dev-1", Some("key-C")));
    }
    // the hold is gone with its guard: allowed again
    assert!(register(&mut db, "dev-1", Some("key-C")).is_ok());
    // another name is not affected by dev-1's connections
    let _wait = db.live().wait_guard(&dev.id);
    assert!(register(&mut db, "dev-2", Some("key-D")).is_ok());
    cleanup(&path);
}

#[test]
fn an_old_registration_without_a_key_adopts_the_first_key_it_sees() {
    let path = tmp_path("adopt");
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    let dev = db.register(Some("dev-1"), "p1", "dev").unwrap(); // registered by an old client: no key
    assert_eq!(stored_key(&path, "dev-1"), None);
    let _wait = db.live().wait_guard(&dev.id);
    assert!(register(&mut db, "dev-1", Some("key-A")).is_ok(), "there is no other key to conflict with");
    assert_eq!(stored_key(&path, "dev-1").as_deref(), Some("key-A"));
    // wait and hold carry the key too: adopted when none is stored, refused when it differs
    db.register(Some("dev-2"), "p1", "dev").unwrap();
    assert!(db.check_session_key("dev-2", Some("key-X")).is_ok());
    assert_eq!(stored_key(&path, "dev-2").as_deref(), Some("key-X"));
    assert!(db.check_session_key("dev-2", Some("key-X")).is_ok());
    assert!(db.check_session_key("dev-2", None).is_ok());
    let m = conflict(db.check_session_key("dev-2", Some("key-Y")));
    assert!(m.contains("dev-2") && m.contains("another session"), "{m}");
    assert!(matches!(db.check_session_key("ghost", Some("k")), Err(DbError::NotFound(_))));
    cleanup(&path);
}

#[test]
fn a_folder_fallback_id_owned_by_a_native_session_is_not_adopted() {
    let mut db = Db::open(":memory:").unwrap();
    let native = db.register_with(Some("claude-a"), "p1", "dev", &RegisterOptions {
        session_key: Some("native-a".into()), ..Default::default()
    }).unwrap();

    let plain = db.register_with(Some("plain-client"), "p1", "dev", &RegisterOptions {
        session_id: Some(native.id.clone()), ..Default::default()
    }).unwrap();

    assert_ne!(plain.id, native.id, "a per-folder fallback must not alias a native session");
    assert_eq!(db.list_sessions().unwrap().iter().filter(|s| !s.retired).count(), 2);
}

#[test]
fn a_folder_fallback_cannot_re_register_a_native_session_without_its_native_id() {
    let mut db = Db::open(":memory:").unwrap();
    let native = db.register_with(Some("claude-a"), "p1", "dev", &RegisterOptions {
        session_key: Some("native-a".into()), ..Default::default()
    }).unwrap();

    let error = db.register_with(Some("claude-a"), "p1", "dev", &RegisterOptions {
        session_id: Some(native.id.clone()), ..Default::default()
    }).unwrap_err();

    assert!(matches!(error, DbError::Conflict(ref message) if message.contains("provider-native id")), "{error}");
    assert_eq!(db.list_sessions().unwrap().len(), 1);
}

#[test]
fn a_folder_fallback_id_owned_by_another_live_name_is_not_adopted() {
    let mut db = Db::open(":memory:").unwrap();
    let original = db.register(Some("plain-a"), "p1", "dev").unwrap();
    let _wait = db.live().wait_guard(&original.id);

    let other = db.register_with(Some("plain-b"), "p1", "dev", &RegisterOptions {
        session_id: Some(original.id.clone()), ..Default::default()
    }).unwrap();

    assert_ne!(other.id, original.id);
    assert_eq!(db.list_sessions().unwrap().iter().filter(|s| !s.retired).count(), 2);
}

// ---------- the display name ----------

#[test]
fn the_display_name_is_the_given_one_else_the_session_name_and_survives_re_registration() {
    let mut db = Db::open(":memory:").unwrap();
    // nothing given: the session name
    let s = register(&mut db, "dev-1", None).unwrap();
    assert_eq!(s.display_name, "dev-1");
    // given at register
    let given = RegisterOptions { display_name: Some("  Backend dev  ".into()), ..Default::default() };
    let s = db.register_with(Some("dev-1"), "p1", "dev", &given).unwrap();
    assert_eq!(s.display_name, "Backend dev", "trimmed");
    // registering again without one keeps it
    let s = register(&mut db, "dev-1", None).unwrap();
    assert_eq!(s.display_name, "Backend dev");
    assert_eq!(db.list_sessions().unwrap()[0].display_name, "Backend dev");
    // generated names work too and show themselves
    let g = db.register_with(None, "p1", "dev", &Default::default()).unwrap();
    assert_eq!((g.name.as_str(), g.display_name.as_str()), ("dev-2", "dev-2"), "dev-1 exists: the next free name");
    let g2 = db.register_with(None, "p1", "reviewer", &Default::default()).unwrap();
    assert_eq!((g2.name.as_str(), g2.display_name.as_str()), ("reviewer-1", "reviewer-1"));
}

#[test]
fn set_display_name_validates_checks_the_key_and_the_session() {
    let mut db = Db::open(":memory:").unwrap();
    register(&mut db, "dev-1", Some("key-A")).unwrap();
    let s = db.set_display_name("dev-1", "New title", Some("key-A")).unwrap();
    assert_eq!(s.display_name, "New title");
    assert_eq!(db.set_display_name("dev-1", "No key given", None).unwrap().display_name, "No key given");
    let m = conflict(db.set_display_name("dev-1", "Hijack", Some("key-B")));
    assert!(m.contains("another session"), "{m}");
    assert_eq!(db.list_sessions().unwrap()[0].display_name, "No key given");
    assert!(invalid(db.set_display_name("dev-1", "   ", None)).contains("empty"));
    assert!(invalid(db.set_display_name("dev-1", &"x".repeat(81), None)).contains("80"));
    assert!(invalid(db.set_display_name("dev-1", "tab\there", None)).contains("control"));
    assert!(db.set_display_name("dev-1", &"é".repeat(80), None).is_ok(), "80 characters, not bytes");
    assert!(matches!(db.set_display_name("ghost", "x", None), Err(DbError::NotFound(_))));
    // the registration with a bad display name is refused as a whole
    let bad = RegisterOptions { display_name: Some("".into()), ..Default::default() };
    assert!(matches!(db.register_with(Some("dev-9"), "p1", "dev", &bad), Err(DbError::Invalid(_))));
    assert_eq!(db.list_sessions().unwrap().len(), 1);
}

// ---------- stable internal ids and provider-native identity ----------

fn native_opts(key: &str) -> RegisterOptions {
    RegisterOptions { session_key: Some(key.into()), ..Default::default() }
}

#[test]
fn the_same_native_id_renames_the_existing_session_when_the_new_name_is_free() {
    let mut db = Db::open(":memory:").unwrap();
    let first = db.register_with(Some("dev-old"), "p1", "dev", &native_opts("claude-A")).unwrap();
    let renamed = db.register_with(Some("dev-new"), "p1", "dev", &native_opts("claude-A")).unwrap();
    assert_eq!(first.id, renamed.id, "native identity preserves the server id");
    assert_eq!(renamed.name, "dev-new");
    assert_eq!(db.list_sessions().unwrap().len(), 1, "one native id never creates a second row");
    assert_eq!(db.session_by_key("claude-A").unwrap().unwrap().0, "dev-new", "hook lookup is exact and follows the stable identity");
    assert!(db.session_by_key("claude-unknown").unwrap().is_none());
    assert!(matches!(db.session_by_name("dev-old"), Err(DbError::NotFound(_))));
}

#[test]
fn renaming_a_native_session_to_a_name_taken_by_another_session_is_refused() {
    let mut db = Db::open(":memory:").unwrap();
    let first = db.register_with(Some("dev-one"), "p1", "dev", &native_opts("claude-A")).unwrap();
    let second = db.register_with(Some("dev-two"), "p1", "dev", &native_opts("claude-B")).unwrap();
    let error = conflict(db.register_with(Some("dev-two"), "p1", "dev", &native_opts("claude-A")));
    assert!(error.contains("dev-two") && error.contains("already used"), "{error}");
    assert_eq!(db.session_by_name("dev-one").unwrap().id, first.id);
    assert_eq!(db.session_by_name("dev-two").unwrap().id, second.id);
}

#[test]
fn a_different_native_id_retires_a_non_live_name_without_moving_its_references() {
    let mut db = Db::open(":memory:").unwrap();
    let old = db.register_with(Some("dev-1"), "p1", "dev", &native_opts("claude-A")).unwrap();
    let new = db.register_with(Some("dev-1"), "p1", "dev", &native_opts("claude-B")).unwrap();
    assert_ne!(old.id, new.id);
    assert_eq!(new.name, "dev-1");
    let old_row = db.session_by_id(&old.id).unwrap();
    assert!(old_row.retired, "the old id remains archived");
    assert!(old_row.name.starts_with("dev-1 [retired "), "the unique label makes room for the new session: {}", old_row.name);
}

#[test]
fn a_fork_is_a_new_session_linked_to_its_parent_and_subagent_registration_is_refused() {
    let mut db = Db::open(":memory:").unwrap();
    let parent = db.register_with(Some("dev-1"), "p1", "dev", &native_opts("claude-A")).unwrap();
    let fork_opts = RegisterOptions { session_key: Some("claude-fork".into()), derived_from: Some("claude-A".into()), ..Default::default() };
    let fork = db.register_with(Some("dev-2"), "p1", "dev", &fork_opts).unwrap();
    assert_ne!(parent.id, fork.id);
    assert_eq!(fork.derived_from.as_deref(), Some(parent.id.as_str()));

    let subagent = RegisterOptions { codex_thread: Some("thread-child".into()), subagent: true, ..Default::default() };
    assert!(matches!(db.register_with(Some("codex-child"), "p1", "dev", &subagent), Err(DbError::Conflict(m)) if m.contains("subagent")));
    assert_eq!(db.list_sessions().unwrap().len(), 2, "subagent thread is ignored as a session");
}

#[test]
fn a_client_without_a_native_id_reuses_its_server_issued_id() {
    let mut db = Db::open(":memory:").unwrap();
    let first = db.register_with(Some("cli-1"), "p1", "cli", &RegisterOptions::default()).unwrap();
    let second = db.register_with(Some("cli-1"), "p1", "cli", &RegisterOptions { session_id: Some(first.id.clone()), ..Default::default() }).unwrap();
    assert_eq!(first.id, second.id);
    assert_eq!(db.list_sessions().unwrap().len(), 1);
}

#[test]
fn task_routes_keep_label_snapshots_and_expose_internal_reference_ids() {
    let mut db = Db::open(":memory:").unwrap();
    let dev = db.register_with(Some("dev-label"), "p1", "dev", &native_opts("claude-A")).unwrap();
    let task = drtasks_types::NewTask {
        ready: true,
        project: "p1".into(), title: "identity refs".into(), description: String::new(), acceptance: String::new(),
        assignee_role: "dev".into(), points: Some(1.0), kind: None, parent: None, tags: None,
        agent: Some("dev-label".into()), priority: None, depends_on: None, reviewer_role: None,
        reviewer_agent: None, found_in: None, issue: None, owner_role: Some("architect".into()), name: None,
    };
    let created = db.create_task(task).unwrap();
    assert_eq!(created.agent.as_deref(), Some("dev-label"));
    assert_eq!(created.agent_id.as_deref(), Some(dev.id.as_str()));
    let renamed = db.register_with(Some("dev-renamed"), "p1", "dev", &native_opts("claude-A")).unwrap();
    let current = db.get_task(&created.id).unwrap().0;
    assert_eq!(renamed.id, dev.id);
    assert_eq!(current.agent.as_deref(), Some("dev-renamed"));
    assert_eq!(current.agent_id.as_deref(), Some(dev.id.as_str()));
}

#[test]
fn held_and_pinned_routes_follow_the_session_id_even_if_name_snapshots_are_stale() {
    let path = tmp_path("routing-id-authority");
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    let dev = db.register_with(Some("dev-label"), "p1", "dev", &native_opts("claude-A")).unwrap();
    let live = db.live();
    let _hold = live.hold_guard(&dev.id);
    let pinned = drtasks_types::NewTask {
        ready: true,
        project: "p1".into(), title: "pinned by id".into(), description: String::new(), acceptance: String::new(),
        assignee_role: "dev".into(), points: Some(1.0), kind: None, parent: None, tags: None,
        agent: Some("dev-label".into()), priority: None, depends_on: None, reviewer_role: None,
        reviewer_agent: None, found_in: None, issue: None, owner_role: Some("architect".into()), name: None,
    };
    let pinned = db.create_task(pinned).unwrap();
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute("UPDATE tasks SET agent='stale-pin-label' WHERE num=?1", [1]).unwrap();
    }
    assert_eq!(db.claim_for("dev-label").unwrap().unwrap().id, pinned.id, "the pin is the stable id, not its display snapshot");
    let renamed = db.register_with(Some("dev-renamed"), "p1", "dev", &native_opts("claude-A")).unwrap();
    assert_eq!(renamed.id, dev.id);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute("UPDATE tasks SET holder='stale-holder-label', worker='stale-worker-label' WHERE num=?1", [1]).unwrap();
    }
    assert!(db.start(&pinned.id, "dev-renamed", "master", "/work").is_ok(), "the held item remains owned by the same id");
    db.send_note(&pinned.id, None, "route this note by id").unwrap();
    assert!(db.has_notes("dev-renamed").unwrap(), "the recipient lookup follows the session ID");
    assert_eq!(db.take_notes("dev-renamed").unwrap().len(), 1);
    let events = db.get_task(&pinned.id).unwrap().1;
    assert_eq!(events.last().unwrap().to_id.as_deref(), Some(dev.id.as_str()));
    cleanup(&path);
}

#[test]
fn rename_keeps_an_open_wait_and_reviewer_pin_on_the_same_session_id() {
    let mut db = Db::open(":memory:").unwrap();
    let _dev = db.register_with(Some("dev-1"), "p1", "dev", &native_opts("claude-dev")).unwrap();
    let reviewer = db.register_with(Some("review-1"), "p1", "reviewer", &native_opts("claude-reviewer")).unwrap();
    let task = db.create_task(drtasks_types::NewTask {
        ready: true, project: "p1".into(), title: "review pin identity".into(), description: String::new(), acceptance: String::new(),
        assignee_role: "dev".into(), points: Some(1.0), kind: None, parent: None, tags: None,
        agent: None, priority: None, depends_on: None, reviewer_role: Some("reviewer".into()), reviewer_agent: Some("review-1".into()),
        found_in: None, issue: None, owner_role: Some("architect".into()), name: None,
    }).unwrap();
    let claimed = db.claim_for("dev-1").unwrap().unwrap();
    db.complete(&claimed.id, "dev-1", "ready for review").unwrap();
    let live = db.live();
    let _wait = live.wait_guard(&reviewer.id);
    let renamed = db.register_with(Some("review-renamed"), "p1", "reviewer", &native_opts("claude-reviewer")).unwrap();
    assert_eq!(renamed.id, reviewer.id);
    assert!(live.waiting().contains(&reviewer.id), "waiters are keyed by the stable ID across a label rename");
    let review = db.claim_for_listening("review-renamed", &live.waiting()).unwrap().unwrap();
    assert_eq!(review.id, task.id);
    assert_eq!(review.reviewer_id.as_deref(), Some(reviewer.id.as_str()));
}

#[test]
fn a_name_reused_by_a_new_session_does_not_inherit_the_retired_sessions_pin() {
    let mut db = Db::open(":memory:").unwrap();
    let old = db.register_with(Some("dev-1"), "p1", "dev", &native_opts("claude-old")).unwrap();
    let pinned = db.create_task(drtasks_types::NewTask {
        ready: true, project: "p1".into(), title: "old pin".into(), description: String::new(), acceptance: String::new(),
        assignee_role: "dev".into(), points: Some(1.0), kind: None, parent: None, tags: None,
        agent: Some("dev-1".into()), priority: None, depends_on: None, reviewer_role: None, reviewer_agent: None,
        found_in: None, issue: None, owner_role: Some("architect".into()), name: None,
    }).unwrap();
    let new = db.register_with(Some("dev-1"), "p1", "dev", &native_opts("claude-new")).unwrap();
    assert_ne!(old.id, new.id);
    assert_eq!(pinned.agent_id.as_deref(), Some(old.id.as_str()));
    assert!(db.claim_for("dev-1").unwrap().is_none(), "the replacement identity cannot inherit the old pin");
}

#[test]
fn two_sessions_can_swap_labels_through_a_free_temporary_name_without_swapping_ids() {
    let mut db = Db::open(":memory:").unwrap();
    let a = db.register_with(Some("dev-a"), "p1", "dev", &native_opts("claude-A")).unwrap();
    let b = db.register_with(Some("dev-b"), "p1", "dev", &native_opts("claude-B")).unwrap();
    let temp = db.register_with(Some("dev-temp"), "p1", "dev", &native_opts("claude-A")).unwrap();
    let b_at_a = db.register_with(Some("dev-a"), "p1", "dev", &native_opts("claude-B")).unwrap();
    let a_at_b = db.register_with(Some("dev-b"), "p1", "dev", &native_opts("claude-A")).unwrap();
    assert_eq!(temp.id, a.id);
    assert_eq!(b_at_a.id, b.id);
    assert_eq!(a_at_b.id, a.id);
    assert_eq!(db.session_by_name("dev-a").unwrap().id, b.id);
    assert_eq!(db.session_by_name("dev-b").unwrap().id, a.id);
}

// ---------- migration: a database from the previous schema version ----------

fn build_v6_file(path: &PathBuf) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "CREATE TABLE sessions (name TEXT PRIMARY KEY, project TEXT NOT NULL, role TEXT NOT NULL, last_seen TEXT NOT NULL);
         CREATE TABLE tasks (
             num INTEGER PRIMARY KEY AUTOINCREMENT, project TEXT NOT NULL, title TEXT NOT NULL,
             description TEXT NOT NULL, acceptance TEXT NOT NULL, assignee_role TEXT NOT NULL, points REAL,
             status TEXT NOT NULL, holder TEXT, worker TEXT, branch TEXT, folder TEXT,
             created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
             kind TEXT NOT NULL DEFAULT 'task', parent_num INTEGER REFERENCES tasks(num),
             agent TEXT, priority INTEGER NOT NULL DEFAULT 0,
             reviewer_role TEXT, reviewer_agent TEXT, reviewer TEXT, review_branch TEXT, review_folder TEXT,
             found_in INTEGER REFERENCES tasks(num), return_to TEXT
         );
         CREATE INDEX tasks_queue ON tasks (status, project, assignee_role, num);
         CREATE TABLE task_events (id INTEGER PRIMARY KEY AUTOINCREMENT, task_num INTEGER NOT NULL REFERENCES tasks(num),
             at TEXT NOT NULL, kind TEXT NOT NULL, session TEXT, text TEXT);
         CREATE TABLE task_tags (task_num INTEGER NOT NULL REFERENCES tasks(num), tag TEXT NOT NULL, PRIMARY KEY (task_num, tag));
         CREATE TABLE task_deps (task_num INTEGER NOT NULL REFERENCES tasks(num), depends_on_num INTEGER NOT NULL REFERENCES tasks(num), PRIMARY KEY (task_num, depends_on_num));
         INSERT INTO sessions VALUES ('dev-1','p1','dev','2026-11-17T00:00:00.000Z'),('rev-1','p1','reviewer','2026-11-17T00:00:00.000Z');
         INSERT INTO tasks (num, project, title, description, acceptance, assignee_role, points, status, holder, worker,
                            created_at, updated_at)
         VALUES (1,'p1','old held','','','dev',1.0,'awaiting_confirmation','dev-1','dev-1','2026-11-17T00:00:00.000Z','2026-11-17T00:00:01.000Z');
         INSERT INTO task_events (task_num, at, kind) VALUES (1,'2026-11-17T00:00:00.000Z','created');",
    )
    .unwrap();
    for sql in ["ALTER TABLE tasks DROP COLUMN owner_role", "ALTER TABLE tasks DROP COLUMN created_by", "ALTER TABLE sessions DROP COLUMN limited_until", "ALTER TABLE sessions DROP COLUMN limit_reported_at", "ALTER TABLE sessions DROP COLUMN codex_thread", "ALTER TABLE sessions DROP COLUMN codex_seen_at", "ALTER TABLE sessions DROP COLUMN account_id", "ALTER TABLE tasks DROP COLUMN acked_at", "ALTER TABLE tasks DROP COLUMN pin_wait_since", "ALTER TABLE tasks DROP COLUMN reviewer_required", "ALTER TABLE tasks DROP COLUMN reviewer_defaulted", "ALTER TABLE sessions DROP COLUMN model", "ALTER TABLE sessions DROP COLUMN model_updated_at", "ALTER TABLE sessions DROP COLUMN effort", "ALTER TABLE sessions DROP COLUMN effort_updated_at", "ALTER TABLE tasks DROP COLUMN blocked"] {
        let _ = conn.execute(sql, []); // migration 14 will add them again
    }
    conn.pragma_update(None, "user_version", 6).unwrap();
}

#[test]
fn a_version_6_database_gets_the_identity_columns_and_old_sessions_keep_working() {
    let path = tmp_path("v6");
    build_v6_file(&path);
    let p = path.to_string_lossy().to_string();
    {
        let mut db = Db::open(&p).unwrap();
        let sessions = db.list_sessions().unwrap();
        assert_eq!(sessions.iter().map(|s| (s.name.as_str(), s.display_name.as_str())).collect::<Vec<_>>(), [("dev-1", "dev-1"), ("rev-1", "rev-1")], "old rows show their name");
        assert!(sessions.iter().all(|s| !s.id.is_empty()), "migration backfills stable ids");
        assert_eq!(stored_key(&path, "dev-1"), None);
        // an old session is re-delivered its held task and can be registered again with a key
        assert_eq!(db.claim_for("dev-1").unwrap().map(|t| t.id), Some("T-1".into()));
        let s = register(&mut db, "dev-1", Some("key-A")).unwrap();
        assert_eq!(s.display_name, "dev-1");
        assert_eq!(db.held_by("dev-1").unwrap().len(), 1, "the held item stays with the session");
    }
    let conn = Connection::open(&path).unwrap();
    let ver: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    assert_eq!(ver, 25);
    let cols: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('sessions')")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for c in ["session_key", "display_name", "session_id", "derived_from", "retired_at"] {
        assert!(cols.contains(&c.to_string()), "{c} missing in {cols:?}");
    }
    drop(conn);
    {
        let db = Db::open(&p).unwrap(); // a second open changes nothing
        assert_eq!(db.list_sessions().unwrap().len(), 2);
    }
    cleanup(&path);
}
