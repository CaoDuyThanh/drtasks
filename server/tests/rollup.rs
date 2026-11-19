//! Rollup: container progress and status are computed at read time from the work items below.

use drtasks_server::db::Db;
use drtasks_types::{NewTask, Progress, Task};
use rusqlite::Connection;
use std::path::PathBuf;

fn container(kind: &str, title: &str, parent: Option<&str>) -> NewTask {
    NewTask { ready: true,
        project: "p1".into(),
        title: title.into(),
        description: String::new(),
        acceptance: String::new(),
        assignee_role: String::new(),
        points: None,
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

fn work(kind: &str, title: &str, parent: &str, points: Option<f64>) -> NewTask {
    NewTask { ready: true,
        project: "p1".into(),
        title: title.into(),
        description: String::new(),
        acceptance: String::new(),
        assignee_role: "dev".into(),
        points,
        kind: Some(kind.into()),
        parent: Some(parent.into()),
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

fn tmp_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("drtasks-roll-{tag}-{}-{nanos}.db", std::process::id()))
}

fn cleanup(path: &PathBuf) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

fn set_status(path: &PathBuf, id: &str, status: &str) {
    let num: i64 = id.trim_start_matches("T-").parse().unwrap();
    Connection::open(path)
        .unwrap()
        .execute("UPDATE tasks SET status = ?1 WHERE num = ?2", rusqlite::params![status, num])
        .unwrap();
}

fn stored_status(path: &PathBuf, id: &str) -> String {
    let num: i64 = id.trim_start_matches("T-").parse().unwrap();
    Connection::open(path)
        .unwrap()
        .query_row("SELECT status FROM tasks WHERE num = ?1", [num], |r| r.get(0))
        .unwrap()
}

fn progress(t: &Task) -> (f64, f64, u32) {
    let p = t.progress.as_ref().unwrap_or_else(|| panic!("{} has no progress", t.id));
    (p.done_points, p.total_points, p.unpointed)
}

/// Assert the exact rollup of container `id`, both from `get_task` and from the list.
fn check(db: &Db, id: &str, done: f64, total: f64, unpointed: u32, status: &str) {
    let t = db.get_task(id).unwrap().0;
    assert_eq!(progress(&t), (done, total, unpointed), "{id} progress");
    assert_eq!(t.status, status, "{id} status");
    let listed = db
        .list_tasks(None, None)
        .unwrap()
        .into_iter()
        .find(|x| x.id == id)
        .unwrap();
    assert_eq!(listed, t, "{id}: the list must agree with get_task");
}

#[test]
fn rollup_is_exact_at_every_level() {
    let path = tmp_path("exact");
    let p = path.to_string_lossy().to_string();
    let mut db = Db::open(&p).unwrap();

    // epic -> feature F -> stories S1, S2; epic -> feature F2 -> stories S3, S4 (empty), S5
    let e = db.create_task(container("epic", "E", None)).unwrap().id;
    let f = db.create_task(container("feature", "F", Some(&e))).unwrap().id;
    let f2 = db.create_task(container("feature", "F2", Some(&e))).unwrap().id;
    let s1 = db.create_task(container("story", "S1", Some(&f))).unwrap().id;
    let s2 = db.create_task(container("story", "S2", Some(&f))).unwrap().id;
    let s3 = db.create_task(container("story", "S3", Some(&f2))).unwrap().id;
    let s4 = db.create_task(container("story", "S4", Some(&f2))).unwrap().id; // stays empty
    let s5 = db.create_task(container("story", "S5", Some(&f2))).unwrap().id;

    // S1: done 2 + in progress 3 + done bug 1 + todo without points
    let a = db.create_task(work("task", "a", &s1, Some(2.0))).unwrap().id;
    let b = db.create_task(work("task", "b", &s1, Some(3.0))).unwrap().id;
    let c = db.create_task(work("bug", "c", &s1, Some(1.0))).unwrap().id;
    let d = db.create_task(work("task", "d", &s1, None)).unwrap().id;
    // S2: everything done, one without points
    let e5 = db.create_task(work("task", "e", &s2, Some(5.0))).unwrap().id;
    let f6 = db.create_task(work("bug", "f", &s2, None)).unwrap().id;
    // S3: one todo task. S5: one picked (not confirmed), one in review
    let g = db.create_task(work("task", "g", &s3, Some(4.0))).unwrap().id;
    let h = db.create_task(work("task", "h", &s5, Some(1.0))).unwrap().id;
    let i = db.create_task(work("bug", "i", &s5, Some(2.5))).unwrap().id;

    for (id, st) in [
        (&a, "done"),
        (&b, "in_progress"),
        (&c, "done"),
        (&e5, "done"),
        (&f6, "done"),
        (&h, "in_progress"),
        (&i, "in_review"),
    ] {
        set_status(&path, id, st);
    }

    //                     done  total unpointed status
    check(&db, &s1, 3.0, 6.0, 1, "in_progress"); // some done, some not
    check(&db, &s2, 5.0, 5.0, 1, "done"); // all done, null points count as 0
    check(&db, &s3, 0.0, 4.0, 0, "todo");
    check(&db, &s4, 0.0, 0.0, 0, "todo"); // empty container
    check(&db, &s5, 0.0, 3.5, 0, "in_progress"); // picked + in review, nothing done
    check(&db, &f, 8.0, 11.0, 2, "in_progress");
    check(&db, &f2, 0.0, 7.5, 0, "in_progress"); // one story is active
    check(&db, &e, 8.0, 18.5, 2, "in_progress"); // sums over every level below

    // work items are unchanged and have no progress
    for id in [&a, &b, &c, &d, &e5, &f6, &g, &h, &i] {
        assert_eq!(db.get_task(id).unwrap().0.progress, None, "{id}");
    }
    assert_eq!(db.get_task(&a).unwrap().0.status, "done");
    assert_eq!(db.get_task(&g).unwrap().0.status, "todo");

    // never stored: the stored status of every container is still the original 'todo'
    for id in [&e, &f, &f2, &s1, &s2, &s3, &s4, &s5] {
        assert_eq!(stored_status(&path, id), "todo", "{id} must not be stored");
    }

    // an item with a done child that is todo again flips the container back (read-time only)
    set_status(&path, &b, "done");
    set_status(&path, &d, "done");
    check(&db, &s1, 6.0, 6.0, 1, "done");
    check(&db, &f, 11.0, 11.0, 2, "done");
    check(&db, &e, 11.0, 18.5, 2, "in_progress"); // F2 is still open
    set_status(&path, &d, "todo");
    check(&db, &s1, 6.0, 6.0, 1, "in_progress");
    check(&db, &f, 11.0, 11.0, 2, "in_progress");
    drop(db);
    cleanup(&path);
}

#[test]
fn an_empty_container_is_todo_with_zero_progress_and_a_new_one_too() {
    let mut db = Db::open(":memory:").unwrap();
    for (kind, parent) in [("epic", None), ("feature", Some("T-1")), ("story", Some("T-2"))] {
        let t = db.create_task(container(kind, kind, parent)).unwrap();
        assert_eq!(t.status, "todo", "{kind} as returned by create");
        assert_eq!(t.progress, Some(Progress { done_points: 0.0, total_points: 0.0, unpointed: 0 }));
        check(&db, &t.id, 0.0, 0.0, 0, "todo");
    }
    // a container with only empty containers below it has no work items: still todo
    check(&db, "T-1", 0.0, 0.0, 0, "todo");
}

/// Register dev-1, build epic > feature > story and put the given tasks under the story.
fn build(db: &mut Db, points: &[f64]) -> (Vec<String>, Vec<String>) {
    db.register(Some("dev-1"), "p1", "dev").unwrap();
    let e = db.create_task(container("epic", "E", None)).unwrap().id;
    let f = db.create_task(container("feature", "F", Some(&e))).unwrap().id;
    let s = db.create_task(container("story", "S", Some(&f))).unwrap().id;
    let tasks = points
        .iter()
        .map(|p| db.create_task(work("task", "t", &s, Some(*p))).unwrap().id)
        .collect();
    (vec![s, f, e], tasks)
}

fn run_to_review(db: &mut Db, id: &str) {
    let got = db.claim_for("dev-1").unwrap().unwrap();
    assert_eq!(got.id, id);
    db.start(id, "dev-1", "master", "/w").unwrap();
    db.complete(id, "dev-1", "done").unwrap();
}

#[test]
fn approving_the_last_open_item_flips_every_level_in_the_same_read() {
    let mut db = Db::open(":memory:").unwrap();
    let (levels, tasks) = build(&mut db, &[2.0, 3.0]);

    run_to_review(&mut db, &tasks[0]);
    db.approve(&tasks[0], None).unwrap();
    for id in &levels {
        check(&db, id, 2.0, 5.0, 0, "in_progress"); // one done, one still todo
    }

    run_to_review(&mut db, &tasks[1]); // the last open item is in review
    for id in &levels {
        check(&db, id, 2.0, 5.0, 0, "in_progress");
    }
    db.approve(&tasks[1], Some("ok")).unwrap();
    for id in &levels {
        check(&db, id, 5.0, 5.0, 0, "done"); // story, feature and epic in the very next read
    }
}

#[test]
fn rejecting_the_last_item_flips_the_levels_back() {
    let mut db = Db::open(":memory:").unwrap();
    let (levels, tasks) = build(&mut db, &[2.0, 3.0]);
    run_to_review(&mut db, &tasks[0]);
    db.approve(&tasks[0], None).unwrap();
    run_to_review(&mut db, &tasks[1]);

    // reject: the task goes back to todo, the done points stay
    db.reject(&tasks[1], "fix it").unwrap();
    for id in &levels {
        check(&db, id, 2.0, 5.0, 0, "in_progress");
    }
    // do it again properly: now everything is done
    run_to_review(&mut db, &tasks[1]);
    db.approve(&tasks[1], None).unwrap();
    for id in &levels {
        check(&db, id, 5.0, 5.0, 0, "done");
    }
}

#[test]
fn a_single_rejected_item_takes_the_whole_chain_back_to_todo() {
    let mut db = Db::open(":memory:").unwrap();
    let (levels, tasks) = build(&mut db, &[4.0]);
    for id in &levels {
        check(&db, id, 0.0, 4.0, 0, "todo");
    }
    run_to_review(&mut db, &tasks[0]);
    for id in &levels {
        check(&db, id, 0.0, 4.0, 0, "in_progress");
    }
    db.reject(&tasks[0], "no").unwrap();
    for id in &levels {
        check(&db, id, 0.0, 4.0, 0, "todo");
    }
}

#[test]
fn status_filters_use_the_computed_status_of_containers() {
    let mut db = Db::open(":memory:").unwrap();
    let (levels, tasks) = build(&mut db, &[1.0]);
    let ids = |db: &Db, status: &str| -> Vec<String> {
        db.list_tasks_filtered(None, Some(status), Some("story"))
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect()
    };
    assert_eq!(ids(&db, "todo"), vec![levels[0].clone()]);
    assert!(ids(&db, "done").is_empty());
    run_to_review(&mut db, &tasks[0]);
    assert!(ids(&db, "todo").is_empty());
    assert_eq!(ids(&db, "in_progress"), vec![levels[0].clone()]);
    db.approve(&tasks[0], None).unwrap();
    assert_eq!(ids(&db, "done"), vec![levels[0].clone()]);
    // the work item itself is filtered by its own stored status as before
    let done_all = db.list_tasks(None, Some("done")).unwrap();
    assert_eq!(done_all.len(), 4, "the task and its story, feature and epic");
}

#[test]
fn rollup_works_across_unrelated_projects_and_unparented_items() {
    let mut db = Db::open(":memory:").unwrap();
    db.register(Some("dev-1"), "p1", "dev").unwrap();
    // a loose task outside any container does not count anywhere
    db.create_task(NewTask { ready: true, parent: None, ..work("task", "loose", "T-0", Some(9.0)) }).unwrap();
    let e = db.create_task(container("epic", "E", None)).unwrap().id;
    let f = db.create_task(container("feature", "F", Some(&e))).unwrap().id;
    let s = db.create_task(container("story", "S", Some(&f))).unwrap().id;
    db.create_task(work("task", "t", &s, Some(1.5))).unwrap();
    check(&db, &e, 0.0, 1.5, 0, "todo");
}
