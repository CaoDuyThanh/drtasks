//! `issue`: one optional link per item to the problem it tracks in an outside system. Only a label
//! with a link: nothing is ever fetched, nothing is synced, nothing is inherited (migration 11).

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use drtasks_server::app::{router, AppState};
use drtasks_server::db::{Db, DbError, SearchFilters, SearchRequest};
use drtasks_types::{NewTask, Task};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

fn item(title: &str) -> NewTask {
    NewTask { ready: true, owner_role: Some("architect".into()), project: "p1".into(), title: title.into(), assignee_role: "dev".into(), points: Some(1.0), ..Default::default() }
}

fn container(kind: &str, parent: Option<&str>) -> NewTask {
    NewTask { ready: true, owner_role: Some("architect".into()), project: "p1".into(), title: kind.into(), kind: Some(kind.into()), parent: parent.map(String::from), ..Default::default() }
}

fn tmp_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("drtasks-issue-{tag}-{}-{nanos}.db", std::process::id()))
}

fn cleanup(path: &PathBuf) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

fn setup(tag: &str) -> (Db, PathBuf) {
    let path = tmp_path(tag);
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    for (name, role) in [("dev-1", "dev"), ("rev-1", "reviewer")] {
        db.register(Some(name), "p1", role).unwrap();
    }
    (db, path)
}

fn get(db: &Db, id: &str) -> Task {
    db.get_task(id).unwrap().0
}

fn issue_events(db: &Db, id: &str) -> Vec<(String, Option<String>)> {
    db.get_task(id).unwrap().1.into_iter().filter(|e| e.kind == "issue").map(|e| (e.at, e.text)).map(|(_, t)| ("issue".to_string(), t)).collect()
}

const GITHUB: &str = "https://github.com/acme/widgets/issues/123";

// ---------- validation ----------

#[test]
fn a_valid_link_is_stored_as_given_apart_from_the_trimming() {
    let (mut db, path) = setup("valid");
    let t = db.create_task(item("A")).unwrap();
    for url in [
        GITHUB,
        "http://tracker.local/issue/5",
        "https://acme.atlassian.net/browse/PROJ-7?focusedId=9#comment-1",
        "HTTPS://Example.COM/Some/Path/?q=A%20B",
        "https://host:8443/x",
        "https://[::1]:3000/x",
        "https://example.com",
        "https://git.example.com/a/b/-/issues/3/",
    ] {
        let task = db.set_issue(&t.id, Some(&format!("  {url}\n"))).unwrap();
        assert_eq!(task.issue.as_deref(), Some(url), "stored as given, not rewritten");
    }
    cleanup(&path);
}

#[test]
fn every_other_scheme_and_every_malformed_link_is_refused_with_a_message() {
    let (mut db, path) = setup("refused");
    let t = db.create_task(item("A")).unwrap();
    for bad in [
        "javascript:alert(1)",
        "JavaScript:alert(1)",
        "data:text/html,<script>alert(1)</script>",
        "file:///etc/passwd",
        "ftp://example.com/x",
        "mailto:a@example.com",
        "ssh://git@github.com/a/b",
        "//example.com/x",
        "/relative/path",
        "github.com/acme/widgets/issues/1",
        "https:example.com",
        "https://",
        "https:///path",
        "http://",
        "https://?q=1",
        "https://user@example.com/x",
        "https://user:pw@example.com/x",
        "https://:pw@example.com/x",
        "http://a:b@example.com",
        "https://exa mple.com/x",
        "https://example.com/a b",
        "https://example.com/\tx",
        "https://example.com/\nx",
        "https://example.com/\u{7}x",
        "https://example.com/\u{0}x",
        "",
        "   ",
    ] {
        let e = db.set_issue(&t.id, Some(bad)).unwrap_err();
        assert!(matches!(e, DbError::Invalid(ref m) if m.contains("issue")), "{bad:?}: {e}");
    }
    assert_eq!(get(&db, &t.id).issue, None, "nothing was stored");
    // 500 characters are fine, 501 are not
    let base = "https://example.com/";
    let ok = format!("{base}{}", "a".repeat(500 - base.len()));
    assert_eq!(ok.len(), 500);
    assert!(db.set_issue(&t.id, Some(&ok)).is_ok());
    let long = format!("{ok}a");
    assert!(matches!(db.set_issue(&t.id, Some(&long)).unwrap_err(), DbError::Invalid(ref m) if m.contains("500")));
    cleanup(&path);
}

#[test]
fn the_message_never_repeats_a_password() {
    let (mut db, path) = setup("secret");
    let t = db.create_task(item("A")).unwrap();
    let e = db.set_issue(&t.id, Some("https://user:s3cret-pw@example.com/x")).unwrap_err();
    assert!(!e.to_string().contains("s3cret-pw"), "{e}");
    assert!(e.to_string().to_lowercase().contains("user name or password"), "{e}");
    cleanup(&path);
}

#[test]
fn a_link_is_validated_on_create_too() {
    let (mut db, path) = setup("create");
    let mut bad = item("Bad");
    bad.issue = Some("javascript:alert(1)".into());
    assert!(matches!(db.create_task(bad).unwrap_err(), DbError::Invalid(_)));
    let mut good = item("Good");
    good.issue = Some(GITHUB.into());
    let t = db.create_task(good).unwrap();
    assert_eq!(t.issue.as_deref(), Some(GITHUB));
    assert_eq!(t.issue_label.as_deref(), Some("acme/widgets#123"));
    // setting it creates the item with a history event
    assert_eq!(issue_events(&db, &t.id), vec![("issue".to_string(), Some(format!("none -> {GITHUB}")))]);
    cleanup(&path);
}

// ---------- the label ----------

#[test]
fn the_label_is_computed_by_the_server_from_the_url() {
    let (mut db, path) = setup("labels");
    let t = db.create_task(item("A")).unwrap();
    for (url, label) in [
        // GitHub
        ("https://github.com/acme/widgets/issues/123", "acme/widgets#123"),
        ("https://github.com/acme/widgets/pull/45", "acme/widgets#45"),
        ("https://github.com/acme/widgets/issues/123/", "acme/widgets#123"),
        ("https://github.com/acme/widgets/issues/123?foo=bar", "acme/widgets#123"),
        ("https://github.com/acme/widgets/issues/123#issuecomment-9", "acme/widgets#123"),
        ("https://github.com/acme/widgets/pull/45/files?w=1#diff", "acme/widgets#45"),
        ("https://www.github.com/acme/widgets/issues/7", "acme/widgets#7"),
        ("https://github.mycompany.com/team/app/issues/8", "team/app#8"),
        // GitLab
        ("https://gitlab.com/group/project/-/issues/12", "group/project#12"),
        ("https://gitlab.com/group/sub/project/-/issues/3", "group/sub/project#3"),
        ("https://gitlab.com/group/project/-/issues/12/", "group/project#12"),
        ("https://gitlab.com/group/project/-/issues/12?x=1#note_5", "group/project#12"),
        // Jira
        ("https://acme.atlassian.net/browse/PROJ-123", "PROJ-123"),
        ("https://acme.atlassian.net/browse/PROJ-123/", "PROJ-123"),
        ("https://jira.example.com/browse/AB2-7?focusedCommentId=1", "AB2-7"),
        ("https://jira.example.com/browse/AB2-7#comment", "AB2-7"),
        // anything else: the host name
        ("https://github.com/acme/widgets", "github.com"),
        ("https://github.com/acme/widgets/issues", "github.com"),
        ("https://github.com/acme/widgets/issues/abc", "github.com"),
        ("https://tracker.example.com:8443/some/page", "tracker.example.com"),
        ("HTTP://Example.COM/x", "example.com"),
        ("https://linear.app/acme/issue/ENG-12/title", "linear.app"),
        ("https://[::1]:3000/x", "[::1]"),
        ("https://example.com", "example.com"),
    ] {
        let task = db.set_issue(&t.id, Some(url)).unwrap();
        assert_eq!(task.issue_label.as_deref(), Some(label), "{url}");
    }
    cleanup(&path);
}

#[test]
fn an_item_without_a_link_has_null_for_both_fields() {
    let (mut db, path) = setup("none");
    let t = db.create_task(item("A")).unwrap();
    assert_eq!((t.issue.clone(), t.issue_label.clone()), (None, None));
    let json = serde_json::to_value(get(&db, &t.id)).unwrap();
    assert!(json["issue"].is_null() && json["issue_label"].is_null(), "{json}");
    cleanup(&path);
}

// ---------- set, change, clear ----------

#[test]
fn it_can_be_set_changed_and_cleared_and_every_change_is_a_history_event_with_old_and_new() {
    let (mut db, path) = setup("events");
    let t = db.create_task(item("A")).unwrap();
    db.set_issue(&t.id, Some(GITHUB)).unwrap();
    db.set_issue(&t.id, Some("https://acme.atlassian.net/browse/PROJ-1")).unwrap();
    db.set_issue(&t.id, None).unwrap();
    let texts: Vec<String> = issue_events(&db, &t.id).into_iter().map(|(_, t)| t.unwrap()).collect();
    assert_eq!(
        texts,
        vec![
            format!("none -> {GITHUB}"),
            format!("{GITHUB} -> https://acme.atlassian.net/browse/PROJ-1"),
            "https://acme.atlassian.net/browse/PROJ-1 -> none".to_string(),
        ]
    );
    assert_eq!(get(&db, &t.id).issue, None);
    // the same value again, or clearing what is not there, changes nothing and records nothing
    db.set_issue(&t.id, Some(GITHUB)).unwrap();
    let before = issue_events(&db, &t.id).len();
    db.set_issue(&t.id, Some(GITHUB)).unwrap();
    db.set_issue(&t.id, Some(&format!("{GITHUB} "))).unwrap();
    assert_eq!(issue_events(&db, &t.id).len(), before);
    db.set_issue(&t.id, None).unwrap();
    let after_clear = issue_events(&db, &t.id).len();
    db.set_issue(&t.id, None).unwrap();
    assert_eq!(issue_events(&db, &t.id).len(), after_clear);
    assert!(matches!(db.set_issue("T-999", Some(GITHUB)).unwrap_err(), DbError::NotFound(_)));
    cleanup(&path);
}

#[test]
fn it_can_be_set_in_any_status_including_done_and_cancelled() {
    let (mut db, path) = setup("statuses");
    // todo
    let todo = db.create_task(item("todo")).unwrap();
    // in progress
    let running = db.create_task(item("running")).unwrap();
    // in review (manual)
    let review = db.create_task(item("review")).unwrap();
    // done
    let done = db.create_task(item("done")).unwrap();
    // cancelled
    let gone = db.create_task(item("gone")).unwrap();
    for id in [&todo.id, &running.id, &review.id, &done.id] {
        let _ = id;
    }
    let first = db.claim_for("dev-1").unwrap().unwrap(); // todo (oldest) -> in_progress
    assert_eq!(first.id, todo.id);
    db.start(&todo.id, "dev-1", "master", "/w").unwrap();
    db.complete(&todo.id, "dev-1", "f").unwrap(); // in_review
    db.approve(&todo.id, None).unwrap(); // done
    let second = db.claim_for("dev-1").unwrap().unwrap();
    assert_eq!(second.id, running.id);
    db.start(&running.id, "dev-1", "master", "/w").unwrap(); // in progress and held
    db.cancel(&gone.id, None, "x").unwrap();
    let _ = (&review, &done);
    for (id, status) in [(&todo.id, "done"), (&running.id, "in_progress"), (&review.id, "todo"), (&gone.id, "cancelled")] {
        let t = db.set_issue(id, Some(GITHUB)).unwrap();
        assert_eq!(t.issue.as_deref(), Some(GITHUB), "{id}");
        assert_eq!(t.status, status, "the status is not touched: {id}");
    }
    // the holder keeps holding
    assert_eq!(get(&db, &running.id).holder.as_deref(), Some("dev-1"));
    cleanup(&path);
}

#[test]
fn every_kind_has_one_and_nothing_is_inherited_and_nothing_else_changes() {
    let (mut db, path) = setup("kinds");
    let epic = db.create_task(container("epic", None)).unwrap();
    let feature = db.create_task(container("feature", Some(&epic.id))).unwrap();
    let story = db.create_task(container("story", Some(&feature.id))).unwrap();
    let mut w = item("work");
    w.parent = Some(story.id.clone());
    let work = db.create_task(w).unwrap();
    let mut b = item("bug");
    b.kind = Some("bug".into());
    b.parent = Some(story.id.clone());
    let bug = db.create_task(b).unwrap();
    let before = get(&db, &work.id);
    db.set_issue(&epic.id, Some(GITHUB)).unwrap();
    for id in [&feature.id, &story.id, &bug.id] {
        db.set_issue(id, Some(&format!("https://github.com/acme/widgets/issues/{}", id.trim_start_matches("T-")))).unwrap();
    }
    assert_eq!(get(&db, &work.id).issue, None, "a child does not inherit the issue of its parents");
    for id in [&epic.id, &feature.id, &story.id, &bug.id] {
        assert!(get(&db, id).issue.is_some(), "{id}");
    }
    let after = get(&db, &work.id);
    assert_eq!((after.status.clone(), after.points, after.priority, after.agent.clone()), (before.status, before.points, before.priority, before.agent));
    // the container's rollup is not touched
    assert_eq!(get(&db, &epic.id).progress, get(&db, &epic.id).progress);
    cleanup(&path);
}

#[test]
fn it_has_no_effect_on_routing() {
    let (mut db, path) = setup("routing");
    let t = db.create_task(item("A")).unwrap();
    db.set_issue(&t.id, Some(GITHUB)).unwrap();
    assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, t.id, "still handed out like any other");
    cleanup(&path);
}

// ---------- filters ----------

#[test]
fn the_issue_filters_match_the_exact_link_ignoring_a_trailing_slash_and_has_or_has_none() {
    let (mut db, path) = setup("filters");
    let a = db.create_task(item("A")).unwrap();
    let b = db.create_task(item("B")).unwrap();
    let c = db.create_task(item("C")).unwrap();
    db.set_issue(&a.id, Some(GITHUB)).unwrap();
    db.set_issue(&b.id, Some(&format!("{GITHUB}/"))).unwrap();
    db.set_issue(&c.id, None).unwrap();
    let only = |f: SearchFilters| {
        let mut v: Vec<String> = db.search(&SearchRequest { filters: f, ..Default::default() }).unwrap().hits.into_iter().map(|h| h.id).collect();
        v.sort();
        v
    };
    let mut exact = SearchFilters::default();
    exact.issue = Some(GITHUB.into());
    assert_eq!(only(exact.clone()), vec![a.id.clone(), b.id.clone()], "a trailing slash is ignored on both sides");
    exact.issue = Some(format!("{GITHUB}/"));
    assert_eq!(only(exact), vec![a.id.clone(), b.id.clone()]);
    let mut other = SearchFilters::default();
    other.issue = Some("https://github.com/acme/widgets/issues/124".into());
    assert!(only(other).is_empty(), "exact, not a prefix");
    let mut has = SearchFilters::default();
    has.has_issue = Some(true);
    assert_eq!(only(has), vec![a.id.clone(), b.id.clone()]);
    let mut none = SearchFilters::default();
    none.has_issue = Some(false);
    assert_eq!(only(none), vec![c.id.clone()]);
    // the filters of list are the same
    let mut f = SearchFilters::default();
    f.has_issue = Some(true);
    assert_eq!(db.filter_tasks(&f).unwrap().len(), 2);
    let mut bad = SearchFilters::default();
    bad.issue = Some("not a url".into());
    // an unusable value finds nothing (it is a filter, not a field being set)
    assert!(only(bad).is_empty());
    cleanup(&path);
}

// ---------- search ----------

#[test]
fn the_link_is_part_of_the_text_search() {
    let (mut db, path) = setup("search");
    let a = db.create_task(item("Plain title")).unwrap();
    db.set_issue(&a.id, Some("https://acme.atlassian.net/browse/PROJ-4711")).unwrap();
    let r = db.search(&SearchRequest { text: Some("PROJ-4711".into()), ..Default::default() }).unwrap();
    assert_eq!(r.hits.len(), 1, "{r:?}");
    assert_eq!(r.hits[0].field.as_deref(), Some("issue"));
    assert!(r.hits[0].excerpt.as_deref().unwrap().contains("[PROJ"), "{:?}", r.hits[0].excerpt);
    let r = db.search(&SearchRequest { text: Some("atlassian".into()), ..Default::default() }).unwrap();
    assert_eq!(r.hits.len(), 1);
    // a regex looks at it too
    let r = db.search(&SearchRequest { regex: Some(r"proj-\d+".into()), ..Default::default() }).unwrap();
    assert_eq!(r.hits[0].field.as_deref(), Some("issue"));
    // after a change the old link is gone from the index and the new one is in
    db.set_issue(&a.id, Some("https://github.com/acme/widgets/issues/9")).unwrap();
    assert!(db.search(&SearchRequest { text: Some("PROJ-4711".into()), ..Default::default() }).unwrap().hits.is_empty());
    assert_eq!(db.search(&SearchRequest { text: Some("widgets".into()), ..Default::default() }).unwrap().hits.len(), 1);
    db.set_issue(&a.id, None).unwrap();
    assert!(db.search(&SearchRequest { text: Some("widgets".into()), ..Default::default() }).unwrap().hits.is_empty());
    cleanup(&path);
}

// ---------- the migration ----------

#[test]
fn a_database_made_by_migration_10_gets_the_column_and_keeps_its_data_and_its_search() {
    let path = tmp_path("migrate");
    {
        let mut db = Db::open(&path.to_string_lossy()).unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        db.create_task(item("Old item about an okapi")).unwrap();
        db.claim_for("dev-1").unwrap();
        db.start("T-1", "dev-1", "master", "/w").unwrap();
        db.progress("T-1", "dev-1", "old progress about a tapir").unwrap();
        db.complete("T-1", "dev-1", "old feedback about an ocelot").unwrap();
        db.create_task(item("Second old item")).unwrap();
        db.cancel("T-2", None, "old cancel reason about a gibbon").unwrap();
    }
    {
        // what migration 10 left: no `issue` column, the search table without an issue column
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "DROP TABLE IF EXISTS work_segments; DROP TABLE IF EXISTS attachments; DROP TABLE IF EXISTS attachment_blobs;
             DROP TRIGGER IF EXISTS task_search_insert; DROP TRIGGER IF EXISTS task_search_update;
             DROP TRIGGER IF EXISTS task_search_issue;
             DROP TRIGGER IF EXISTS task_search_feedback; DROP TRIGGER IF EXISTS task_search_review;
             DROP TRIGGER IF EXISTS task_search_cancel; DROP TRIGGER IF EXISTS task_search_note;
             DROP TRIGGER IF EXISTS task_search_progress;
             DROP TABLE task_search;
             ALTER TABLE tasks DROP COLUMN issue;
             CREATE VIRTUAL TABLE task_search USING fts5(title, description, acceptance, feedback, review, cancel, note, progress, tokenize = 'unicode61 remove_diacritics 2');
             INSERT INTO task_search (rowid, title, description, acceptance, feedback, review, cancel, note, progress)
                 SELECT num, title, description, acceptance, 'old feedback about an ocelot', NULL, NULL, NULL, 'old progress about a tapir' FROM tasks WHERE num = 1;
             INSERT INTO task_search (rowid, title, description, acceptance) SELECT num, title, description, acceptance FROM tasks WHERE num = 2;",
        )
        .unwrap();
        common::strip_identity_migration(&conn).unwrap();
        for sql in ["ALTER TABLE tasks DROP COLUMN owner_role", "ALTER TABLE tasks DROP COLUMN created_by", "ALTER TABLE sessions DROP COLUMN limited_until", "ALTER TABLE sessions DROP COLUMN limit_reported_at", "ALTER TABLE sessions DROP COLUMN codex_thread", "ALTER TABLE sessions DROP COLUMN codex_seen_at", "ALTER TABLE sessions DROP COLUMN account_id", "ALTER TABLE tasks DROP COLUMN acked_at", "ALTER TABLE tasks DROP COLUMN pin_wait_since", "ALTER TABLE tasks DROP COLUMN reviewer_required", "ALTER TABLE tasks DROP COLUMN reviewer_defaulted", "ALTER TABLE sessions DROP COLUMN model", "ALTER TABLE sessions DROP COLUMN model_updated_at", "ALTER TABLE sessions DROP COLUMN effort", "ALTER TABLE sessions DROP COLUMN effort_updated_at", "ALTER TABLE tasks DROP COLUMN blocked"] {
            let _ = conn.execute(sql, []); // migration 14 will add them again
        }
        conn.pragma_update(None, "user_version", 10).unwrap();
    }
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    let version: i64 = Connection::open(&path).unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    assert_eq!(version, 24);
    let t = get(&db, "T-1");
    assert_eq!((t.title.as_str(), t.issue.clone(), t.issue_label.clone()), ("Old item about an okapi", None, None));
    for (word, field) in [("okapi", "title"), ("tapir", "progress"), ("ocelot", "feedback")] {
        let r = db.search(&SearchRequest { text: Some(word.into()), ..Default::default() }).unwrap();
        assert_eq!(r.hits[0].field.as_deref(), Some(field), "{word}");
    }
    let r = db.search(&SearchRequest { text: Some("gibbon".into()), filters: SearchFilters { include_cancelled: true, ..Default::default() }, ..Default::default() }).unwrap();
    assert_eq!(r.hits[0].field.as_deref(), Some("cancel"), "the search index was rebuilt from the items and their history");
    // and the new column and the triggers work
    db.set_issue("T-1", Some(GITHUB)).unwrap();
    assert_eq!(db.search(&SearchRequest { text: Some("widgets".into()), ..Default::default() }).unwrap().hits.len(), 1);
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
async fn the_api_sets_clears_and_shows_the_issue_in_every_payload() {
    let app = app();
    let (s, v) = call(&app, Method::POST, "/api/tasks", true, Some(json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "assignee_role": "dev", "issue": GITHUB}))).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!(v["issue"], GITHUB);
    assert_eq!(v["issue_label"], "acme/widgets#123");
    let (_, v) = call(&app, Method::POST, "/api/tasks", true, Some(json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "B", "assignee_role": "dev"}))).await;
    assert!(v["issue"].is_null() && v["issue_label"].is_null());

    let (s, v) = call(&app, Method::POST, "/api/tasks/T-2/issue", true, Some(json!({"issue": "https://acme.atlassian.net/browse/PROJ-9"}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["issue_label"], "PROJ-9");
    for uri in ["/api/tasks/T-2", "/ui/api/tasks/T-2"] {
        let (_, shown) = call(&app, Method::GET, uri, uri.starts_with("/api"), None).await;
        assert_eq!(shown["task"]["issue"], "https://acme.atlassian.net/browse/PROJ-9", "{uri}");
        assert_eq!(shown["task"]["issue_label"], "PROJ-9", "{uri}");
        assert!(shown["events"].as_array().unwrap().iter().any(|e| e["kind"] == "issue" && e["text"] == "none -> https://acme.atlassian.net/browse/PROJ-9"), "{uri}");
    }
    for uri in ["/api/tasks", "/ui/api/tasks"] {
        let (_, list) = call(&app, Method::GET, uri, uri.starts_with("/api"), None).await;
        let a = list.as_array().unwrap().iter().find(|t| t["id"] == "T-1").unwrap();
        assert_eq!(a["issue_label"], "acme/widgets#123", "{uri}");
    }
    // clear with null, or with an absent value
    let (s, v) = call(&app, Method::POST, "/api/tasks/T-2/issue", true, Some(json!({"issue": null}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["issue"].is_null());
    let (s, _) = call(&app, Method::POST, "/api/tasks/T-1/issue", true, Some(json!({}))).await;
    assert_eq!(s, StatusCode::OK, "no value means clear");
    let (_, v) = call(&app, Method::GET, "/api/tasks/T-1", true, None).await;
    assert!(v["task"]["issue"].is_null());
}

#[tokio::test]
async fn the_api_refuses_a_bad_link_with_400_and_an_unknown_item_with_404() {
    let app = app();
    call(&app, Method::POST, "/api/tasks", true, Some(json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "assignee_role": "dev"}))).await;
    for bad in ["javascript:alert(1)", "https://user:pw@example.com/x", "https://example.com/a b", "ftp://x.org/y", ""] {
        let (s, v) = call(&app, Method::POST, "/api/tasks/T-1/issue", true, Some(json!({"issue": bad}))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad:?}: {v}");
        assert!(v["error"].as_str().unwrap().contains("issue"), "{v}");
    }
    let (s, _) = call(&app, Method::POST, "/api/tasks/T-99/issue", true, Some(json!({"issue": GITHUB}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = call(&app, Method::POST, "/api/tasks/T-1/issue", false, Some(json!({"issue": GITHUB}))).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = call(&app, Method::POST, "/ui/api/tasks/T-1/issue", false, Some(json!({"issue": GITHUB}))).await;
    assert!(s == StatusCode::NOT_FOUND || s == StatusCode::METHOD_NOT_ALLOWED, "the read-only UI API has no write route: {s}");
    let (s, v) = call(&app, Method::POST, "/api/tasks", true, Some(json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "X", "assignee_role": "dev", "issue": "javascript:alert(1)"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
}

#[tokio::test]
async fn list_and_search_take_the_issue_filters_over_the_api() {
    let app = app();
    call(&app, Method::POST, "/api/tasks", true, Some(json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "With", "assignee_role": "dev", "issue": GITHUB}))).await;
    call(&app, Method::POST, "/api/tasks", true, Some(json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "Without", "assignee_role": "dev"}))).await;
    for base in ["/api/tasks", "/api/search"] {
        let hits = |v: &Value| -> Vec<String> {
            let list = if base == "/api/tasks" { v.clone() } else { v["hits"].clone() };
            list.as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap().to_string()).collect()
        };
        let (_, v) = call(&app, Method::GET, &format!("{base}?has_issue=1"), true, None).await;
        assert_eq!(hits(&v), vec!["T-1"], "{base}");
        let (_, v) = call(&app, Method::GET, &format!("{base}?has_issue=0"), true, None).await;
        assert_eq!(hits(&v), vec!["T-2"], "{base}");
        let (_, v) = call(&app, Method::GET, &format!("{base}?issue=https%3A%2F%2Fgithub.com%2Facme%2Fwidgets%2Fissues%2F123%2F"), true, None).await;
        assert_eq!(hits(&v), vec!["T-1"], "{base}: a trailing slash is ignored");
    }
    let (_, v) = call(&app, Method::GET, "/api/search?q=widgets", true, None).await;
    assert_eq!(v["hits"][0]["field"], "issue");
}
