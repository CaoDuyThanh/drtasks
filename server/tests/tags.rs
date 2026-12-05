//! Tags: free-form labels on any item (normalisation, limits, history, filters, migration).

use drtasks_server::db::{Db, DbError};
use drtasks_types::NewTask;
use rusqlite::Connection;
use std::path::PathBuf;

fn new_item(title: &str, tags: Option<Vec<&str>>) -> NewTask {
    NewTask { ready: true,
        project: "p1".into(),
        title: title.into(),
        description: String::new(),
        acceptance: String::new(),
        assignee_role: "dev".into(),
        points: Some(1.0),
        kind: None,
        parent: None,
        tags: tags.map(|t| t.into_iter().map(String::from).collect()),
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

fn container(kind: &str, title: &str, parent: Option<&str>, tags: Option<Vec<&str>>) -> NewTask {
    NewTask { ready: true,
        assignee_role: String::new(),
        points: None,
        kind: Some(kind.into()),
        parent: parent.map(String::from),
        ..new_item(title, tags)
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

fn tags_of(db: &Db, id: &str) -> Vec<String> {
    db.get_task(id).unwrap().0.tags
}

// ---------- normalisation and limits ----------

#[test]
fn tags_are_trimmed_lowercased_sorted_and_deduplicated() {
    let mut db = Db::open(":memory:").unwrap();
    let t = db
        .create_task(new_item("x", Some(vec!["  UI ", "Backend", "ui", "Area:Auth", "sprint-1", "a.b_c-d:e", "UI"])))
        .unwrap();
    assert_eq!(t.tags, s(&["a.b_c-d:e", "area:auth", "backend", "sprint-1", "ui"]));
    assert_eq!(tags_of(&db, &t.id), t.tags);
    // no tags at all is an empty list, whether omitted or empty
    let none = db.create_task(new_item("y", None)).unwrap();
    assert!(none.tags.is_empty());
    let empty = db.create_task(new_item("z", Some(vec![]))).unwrap();
    assert!(empty.tags.is_empty());
}

#[test]
fn bad_characters_and_empty_tags_are_rejected_with_a_plain_message() {
    let mut db = Db::open(":memory:").unwrap();
    for bad in ["has space", "tab\there", "ü", "É", "a/b", "#x", "x!", "x,y", "a*b", "", "   "] {
        let m = invalid(db.create_task(new_item("x", Some(vec![bad]))));
        assert!(m.to_lowercase().contains("tag"), "{bad:?}: {m}");
    }
    let m = invalid(db.create_task(new_item("x", Some(vec!["fine", "bad tag"]))));
    assert!(m.contains("bad tag"), "{m}");
    // the message tells which characters are allowed
    assert!(m.contains("a-z") && m.contains("40"), "{m}");
    assert!(db.list_tasks(None, None).unwrap().is_empty(), "nothing was created by failed calls");
}

#[test]
fn tag_length_40_is_fine_and_41_is_rejected() {
    let mut db = Db::open(":memory:").unwrap();
    let ok40 = "a".repeat(40);
    let t = db.create_task(new_item("x", Some(vec![ok40.as_str()]))).unwrap();
    assert_eq!(t.tags, vec![ok40.clone()]);
    let too_long = "a".repeat(41);
    let m = invalid(db.create_task(new_item("y", Some(vec![too_long.as_str()]))));
    assert!(m.contains("40"), "{m}");
    // 40 after trimming and lowercasing counts, not before
    let padded = format!("  {}  ", "B".repeat(40));
    assert!(db.create_task(new_item("z", Some(vec![padded.as_str()]))).is_ok());
    // one character tags are fine
    assert!(db.create_task(new_item("w", Some(vec!["x"]))).is_ok());
}

#[test]
fn twenty_tags_are_fine_and_twenty_one_are_rejected() {
    let mut db = Db::open(":memory:").unwrap();
    let twenty: Vec<String> = (1..=20).map(|i| format!("t{i}")).collect();
    let twenty_ref: Vec<&str> = twenty.iter().map(String::as_str).collect();
    let t = db.create_task(new_item("x", Some(twenty_ref.clone()))).unwrap();
    assert_eq!(t.tags.len(), 20);

    let mut twenty_one = twenty_ref.clone();
    twenty_one.push("t21");
    let m = invalid(db.create_task(new_item("y", Some(twenty_one))));
    assert!(m.contains("20"), "{m}");

    // duplicates collapse first: 60 inputs that are 3 distinct tags are fine
    let many: Vec<&str> = (0..60).map(|i| ["a", "B", " c "][i % 3]).collect();
    let t = db.create_task(new_item("z", Some(many))).unwrap();
    assert_eq!(t.tags, s(&["a", "b", "c"]));

    // the limit holds for later additions too, and a failed call changes nothing
    let m = invalid(db.update_tags(&t.id, &s(&["x"; 1]), &[]).and_then(|_| {
        let more: Vec<String> = (1..=20).map(|i| format!("n{i}")).collect();
        db.update_tags(&t.id, &more, &[])
    }));
    assert!(m.contains("20"), "{m}");
    assert_eq!(tags_of(&db, &t.id), s(&["a", "b", "c", "x"]), "the failed call must not add any");
    // adding and removing in one call counts the result, not the input
    let mut full = db.create_task(new_item("full", Some(twenty_ref))).unwrap();
    full = db.update_tags(&full.id, &s(&["new"]), &s(&["t1"])).unwrap();
    assert_eq!(full.tags.len(), 20);
}

// ---------- changes, history and atomicity ----------

#[test]
fn changes_are_recorded_as_tagged_and_untagged_events() {
    let mut db = Db::open(":memory:").unwrap();
    let t = db.create_task(new_item("x", Some(vec!["backend", "ui"]))).unwrap();
    let t = db.update_tags(&t.id, &s(&["Security", "ui"]), &s(&["backend", "never-had"])).unwrap();
    assert_eq!(t.tags, s(&["security", "ui"]));

    let events = db.get_task(&t.id).unwrap().1;
    let tagged: Vec<(String, String)> = events
        .iter()
        .filter(|e| e.kind == "tagged" || e.kind == "untagged")
        .map(|e| (e.kind.clone(), e.text.clone().unwrap()))
        .collect();
    // creation recorded backend and ui; the change recorded only the real differences
    assert_eq!(
        tagged,
        vec![
            ("tagged".to_string(), "backend".to_string()),
            ("tagged".to_string(), "ui".to_string()),
            ("tagged".to_string(), "security".to_string()),
            ("untagged".to_string(), "backend".to_string()),
        ]
    );
    assert_eq!(events[0].kind, "created");
    assert!(events.iter().all(|e| e.session.is_none() || e.kind != "tagged"));
}

#[test]
fn a_tag_added_and_removed_in_one_call_is_invalid_and_nothing_changes() {
    let mut db = Db::open(":memory:").unwrap();
    let t = db.create_task(new_item("x", Some(vec!["keep"]))).unwrap();
    let m = invalid(db.update_tags(&t.id, &s(&["new", "ui"]), &s(&["UI"])));
    assert!(m.contains("ui"), "{m}");
    assert_eq!(tags_of(&db, &t.id), s(&["keep"]));
    // an invalid tag anywhere in the call rejects the whole call
    invalid(db.update_tags(&t.id, &s(&["good", "bad tag"]), &[]));
    invalid(db.update_tags(&t.id, &[], &s(&["bad tag"])));
    assert_eq!(tags_of(&db, &t.id), s(&["keep"]));
    assert_eq!(db.get_task(&t.id).unwrap().1.len(), 2, "created + tagged keep, no new events");
    // unknown ids
    assert!(matches!(db.update_tags("T-99", &s(&["a"]), &[]), Err(DbError::NotFound(_))));
    assert!(matches!(db.update_tags("nonsense", &s(&["a"]), &[]), Err(DbError::NotFound(_))));
}

#[test]
fn an_empty_change_is_a_no_op() {
    let mut db = Db::open(":memory:").unwrap();
    let t = db.create_task(new_item("x", Some(vec!["a"]))).unwrap();
    let again = db.update_tags(&t.id, &[], &[]).unwrap();
    assert_eq!(again, t);
    let same = db.update_tags(&t.id, &s(&["a"]), &s(&["zzz"])).unwrap();
    assert_eq!(same.tags, s(&["a"]));
    assert_eq!(db.get_task(&t.id).unwrap().1.len(), 2);
}

#[test]
fn tags_are_not_inherited_and_do_not_affect_routing_or_points() {
    let mut db = Db::open(":memory:").unwrap();
    db.register(Some("dev-1"), "p1", "dev").unwrap();
    let epic = db.create_task(container("epic", "E", None, Some(vec!["area:auth"]))).unwrap();
    let feature = db.create_task(container("feature", "F", Some(&epic.id), None)).unwrap();
    let story = db.create_task(container("story", "S", Some(&feature.id), Some(vec!["ui"]))).unwrap();
    let mut work = new_item("T", Some(vec!["backend"]));
    work.kind = Some("task".into());
    work.parent = Some(story.id.clone());
    work.points = Some(3.0);
    let work = db.create_task(work).unwrap();

    assert_eq!(tags_of(&db, &epic.id), s(&["area:auth"]));
    assert!(tags_of(&db, &feature.id).is_empty());
    assert_eq!(tags_of(&db, &story.id), s(&["ui"]));
    assert_eq!(tags_of(&db, &work.id), s(&["backend"]));

    // the tagged work item is routed as usual and the rollup ignores tags
    let got = db.claim_for("dev-1").unwrap().unwrap();
    assert_eq!(got.id, work.id);
    assert_eq!(got.tags, s(&["backend"]), "the delivered task carries its tags");
    let epic_now = db.get_task(&epic.id).unwrap().0;
    assert_eq!(epic_now.progress.unwrap().total_points, 3.0);
    // containers can be tagged and untagged later
    let t = db.update_tags(&feature.id, &s(&["sprint-1"]), &[]).unwrap();
    assert_eq!(t.tags, s(&["sprint-1"]));
    assert_eq!(t.kind, "feature");
}

// ---------- filters and counts ----------

#[test]
fn filtering_by_one_or_several_tags_requires_all_of_them() {
    let mut db = Db::open(":memory:").unwrap();
    let a = db.create_task(new_item("a", Some(vec!["ui", "backend"]))).unwrap().id;
    let b = db.create_task(new_item("b", Some(vec!["ui"]))).unwrap().id;
    let c = db.create_task(new_item("c", Some(vec!["backend", "sprint-1", "ui"]))).unwrap().id;
    let _d = db.create_task(new_item("d", None)).unwrap().id;
    let ids = |tags: &[&str]| -> Vec<String> {
        db.list_tasks_with_tags(None, None, None, &s(tags))
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect()
    };
    assert_eq!(ids(&["ui"]), vec![a.clone(), b.clone(), c.clone()]);
    assert_eq!(ids(&["UI", "backend"]), vec![a.clone(), c.clone()], "all must match; input is normalised");
    assert_eq!(ids(&["ui", "backend", "sprint-1"]), vec![c.clone()]);
    assert!(ids(&["ui", "nothing"]).is_empty());
    assert_eq!(ids(&[]).len(), 4, "no tag filter = everything");
    // combines with the other filters
    let only_story = db.list_tasks_with_tags(Some("p1"), Some("todo"), Some("task"), &s(&["backend"])).unwrap();
    assert_eq!(only_story.len(), 2);
    // a bad tag in the filter is Invalid, not an empty result
    invalid(db.list_tasks_with_tags(None, None, None, &s(&["bad tag"])));
    // list_tasks_filtered (no tag filter) still returns the tags of every item
    let all = db.list_tasks_filtered(None, None, None).unwrap();
    assert_eq!(all[0].tags, s(&["backend", "ui"]));
    assert!(all[3].tags.is_empty());
}

#[test]
fn tag_counts_list_every_tag_with_its_item_count() {
    let mut db = Db::open(":memory:").unwrap();
    db.create_task(new_item("a", Some(vec!["ui", "backend"]))).unwrap();
    let b = db.create_task(new_item("b", Some(vec!["ui"]))).unwrap().id;
    db.create_task(new_item("c", Some(vec!["backend", "sprint-1", "ui"]))).unwrap();
    assert_eq!(
        db.list_tags().unwrap(),
        vec![("backend".to_string(), 2), ("sprint-1".to_string(), 1), ("ui".to_string(), 3)]
    );
    db.update_tags(&b, &[], &s(&["ui"])).unwrap();
    db.update_tags(&b, &s(&["sprint-1"]), &[]).unwrap();
    assert_eq!(
        db.list_tags().unwrap(),
        vec![("backend".to_string(), 2), ("sprint-1".to_string(), 2), ("ui".to_string(), 2)]
    );
    assert!(Db::open(":memory:").unwrap().list_tags().unwrap().is_empty());
}

// ---------- migration: a database from the previous schema version ----------

fn tmp_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("drtasks-tags-{tag}-{}-{nanos}.db", std::process::id()))
}

fn cleanup(path: &PathBuf) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

/// A database exactly as the kinds and parents task left it: schema version 2, no task_tags.
fn build_v2_file(path: &PathBuf) {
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
         INSERT INTO tasks (num, project, title, description, acceptance, assignee_role, points, status,
                            created_at, updated_at, kind, parent_num)
         VALUES (1,'p1','an epic','','','',NULL,'todo','2026-11-17T00:00:00.000Z','2026-11-17T00:00:00.000Z','epic',NULL),
                (2,'p1','old task','d','a','dev',2.0,'done','2026-11-17T00:00:01.000Z','2026-11-17T00:00:02.000Z','task',1);
         INSERT INTO task_events (task_num, at, kind) VALUES (1,'2026-11-17T00:00:00.000Z','created'),
                                                              (2,'2026-11-17T00:00:01.000Z','created');",
    )
    .unwrap();
    for sql in ["ALTER TABLE tasks DROP COLUMN owner_role", "ALTER TABLE tasks DROP COLUMN created_by", "ALTER TABLE sessions DROP COLUMN limited_until", "ALTER TABLE sessions DROP COLUMN limit_reported_at", "ALTER TABLE sessions DROP COLUMN codex_thread", "ALTER TABLE sessions DROP COLUMN codex_seen_at", "ALTER TABLE sessions DROP COLUMN account_id", "ALTER TABLE tasks DROP COLUMN acked_at", "ALTER TABLE tasks DROP COLUMN pin_wait_since", "ALTER TABLE tasks DROP COLUMN reviewer_required", "ALTER TABLE tasks DROP COLUMN reviewer_defaulted", "ALTER TABLE sessions DROP COLUMN model", "ALTER TABLE sessions DROP COLUMN model_updated_at", "ALTER TABLE sessions DROP COLUMN effort", "ALTER TABLE sessions DROP COLUMN effort_updated_at", "ALTER TABLE tasks DROP COLUMN blocked"] {
        let _ = conn.execute(sql, []); // migration 14 will add them again
    }
    conn.pragma_update(None, "user_version", 2).unwrap();
}

fn user_version(path: &PathBuf) -> i64 {
    Connection::open(path).unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap()
}

#[test]
fn a_version_2_database_gets_the_tags_table_and_keeps_its_rows() {
    let path = tmp_path("v2");
    build_v2_file(&path);
    let p = path.to_string_lossy().to_string();

    {
        let mut db = Db::open(&p).unwrap();
        let (epic, ev) = db.get_task("T-1").unwrap();
        assert_eq!((epic.kind.as_str(), epic.title.as_str()), ("epic", "an epic"));
        assert!(epic.tags.is_empty());
        let (task, _) = db.get_task("T-2").unwrap();
        assert_eq!((task.parent.as_deref(), task.status.as_str(), task.points), (Some("T-1"), "done", Some(2.0)));
        assert_eq!(ev.len(), 1);
        assert_eq!(db.list_tasks(None, None).unwrap().len(), 2);
        // the new table works on the upgraded file
        let t = db.update_tags("T-2", &s(&["old", "UI"]), &[]).unwrap();
        assert_eq!(t.tags, s(&["old", "ui"]));
    }
    assert_eq!(user_version(&path), 25);
    let conn = Connection::open(&path).unwrap();
    let table: String = conn
        .query_row("SELECT name FROM sqlite_master WHERE type='table' AND name='task_tags'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(table, "task_tags");
    let index: i64 = conn
        .query_row("SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND tbl_name='task_tags' AND sql LIKE '%tag%'", [], |r| r.get(0))
        .unwrap();
    assert!(index >= 1, "an index on tag");
    drop(conn);

    // a second open changes nothing
    {
        let db = Db::open(&p).unwrap();
        assert_eq!(db.get_task("T-2").unwrap().0.tags, s(&["old", "ui"]));
        assert_eq!(db.list_tags().unwrap(), vec![("old".to_string(), 1), ("ui".to_string(), 1)]);
    }
    assert_eq!(user_version(&path), 25);
    cleanup(&path);
}

#[test]
fn the_primary_key_stops_duplicate_tags_at_the_database_level() {
    let path = tmp_path("pk");
    let p = path.to_string_lossy().to_string();
    {
        let mut db = Db::open(&p).unwrap();
        db.create_task(new_item("x", Some(vec!["a"]))).unwrap();
    }
    let conn = Connection::open(&path).unwrap();
    let dup = conn.execute("INSERT INTO task_tags (task_num, tag) VALUES (1, 'a')", []);
    assert!(dup.is_err(), "(task_num, tag) is the primary key");
    cleanup(&path);
}
