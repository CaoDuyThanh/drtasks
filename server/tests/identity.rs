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
    register(&mut db, "dev-1", Some("key-A")).unwrap();
    assert_eq!(stored_key(&path, "dev-1").as_deref(), Some("key-A"));

    // key-A is listening: another session with key-B cannot take the name
    let _wait = db.live().wait_guard("dev-1");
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
    assert!(register(&mut db, "dev-1", Some("key-B")).is_ok());
    assert_eq!(stored_key(&path, "dev-1").as_deref(), Some("key-B"));
    {
        let _hold = db.live().hold_guard("dev-1");
        conflict(register(&mut db, "dev-1", Some("key-C")));
    }
    // the hold is gone with its guard: allowed again
    assert!(register(&mut db, "dev-1", Some("key-C")).is_ok());
    // another name is not affected by dev-1's connections
    let _wait = db.live().wait_guard("dev-1");
    assert!(register(&mut db, "dev-2", Some("key-D")).is_ok());
    cleanup(&path);
}

#[test]
fn an_old_registration_without_a_key_adopts_the_first_key_it_sees() {
    let path = tmp_path("adopt");
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    db.register(Some("dev-1"), "p1", "dev").unwrap(); // registered by an old client: no key
    assert_eq!(stored_key(&path, "dev-1"), None);
    let _wait = db.live().wait_guard("dev-1");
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
        assert_eq!(stored_key(&path, "dev-1"), None);
        // an old session is re-delivered its held task and can be registered again with a key
        assert_eq!(db.claim_for("dev-1").unwrap().map(|t| t.id), Some("T-1".into()));
        let s = register(&mut db, "dev-1", Some("key-A")).unwrap();
        assert_eq!(s.display_name, "dev-1");
        assert_eq!(db.held_by("dev-1").unwrap().len(), 1, "the held item stays with the session");
    }
    let conn = Connection::open(&path).unwrap();
    let ver: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    assert_eq!(ver, 21);
    let cols: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('sessions')")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for c in ["session_key", "display_name"] {
        assert!(cols.contains(&c.to_string()), "{c} missing in {cols:?}");
    }
    drop(conn);
    {
        let db = Db::open(&p).unwrap(); // a second open changes nothing
        assert_eq!(db.list_sessions().unwrap().len(), 2);
    }
    cleanup(&path);
}
