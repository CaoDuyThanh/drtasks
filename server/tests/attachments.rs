//! Attachments: files and images that belong to an item, stored in the database (migration 12),
//! typed from their bytes, served inline only when they are images and as a download otherwise.

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use drtasks_server::app::{router, AppState};
use drtasks_server::db::{Db, DbError};
use drtasks_server::settings::{AttachmentLimits, AttachmentSettings};
use drtasks_types::{Attachment, NewTask, Task};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

fn item(title: &str) -> NewTask {
    NewTask { ready: true, owner_role: Some("architect".into()), project: "p1".into(), title: title.into(), assignee_role: "dev".into(), points: Some(1.0), ..Default::default() }
}

fn container(kind: &str) -> NewTask {
    NewTask { ready: true, owner_role: Some("architect".into()), project: "p1".into(), title: kind.into(), kind: Some(kind.into()), ..Default::default() }
}

fn tmp_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("drtasks-attach-{tag}-{}-{nanos}.db", std::process::id()))
}

fn cleanup(path: &PathBuf) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

fn setup(tag: &str) -> (Db, PathBuf) {
    let path = tmp_path(tag);
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    db.register(Some("dev-1"), "p1", "dev").unwrap();
    (db, path)
}

fn get(db: &Db, id: &str) -> Task {
    db.get_task(id).unwrap().0
}

/// The first bytes of each kind of file, then `rest`.
fn png(rest: &[u8]) -> Vec<u8> {
    [&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A][..], rest].concat()
}
fn jpeg(rest: &[u8]) -> Vec<u8> {
    [&[0xFF, 0xD8, 0xFF, 0xE0][..], rest].concat()
}
fn gif(rest: &[u8]) -> Vec<u8> {
    [&b"GIF89a"[..], rest].concat()
}
fn webp(rest: &[u8]) -> Vec<u8> {
    [&b"RIFF\x24\x00\x00\x00WEBPVP8 "[..], rest].concat()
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
fn too_large<T: std::fmt::Debug>(r: Result<T, DbError>) -> String {
    match r {
        Err(DbError::TooLarge(m)) => m,
        other => panic!("expected TooLarge, got {other:?}"),
    }
}

fn counts(path: &PathBuf) -> (i64, i64) {
    let conn = Connection::open(path).unwrap();
    (
        conn.query_row("SELECT COUNT(*) FROM attachments", [], |r| r.get(0)).unwrap(),
        conn.query_row("SELECT COUNT(*) FROM attachment_blobs", [], |r| r.get(0)).unwrap(),
    )
}

// ---------- types from the bytes ----------

#[test]
fn the_type_comes_from_the_bytes_and_only_four_formats_are_images() {
    let (mut db, path) = setup("types");
    let t = db.create_task(item("A")).unwrap();
    let cases: Vec<(&str, Vec<u8>, &str, &str)> = vec![
        ("a.png", png(b"x"), "image", "image/png"),
        ("b.jpg", jpeg(b"x"), "image", "image/jpeg"),
        ("c.gif", gif(b"x"), "image", "image/gif"),
        ("d.webp", webp(b"x"), "image", "image/webp"),
        ("e.pdf", b"%PDF-1.7\n...".to_vec(), "file", "application/pdf"),
        ("f.txt", b"just text\n".to_vec(), "file", "text/plain"),
        ("g.zip", b"PK\x03\x04rest".to_vec(), "file", "application/zip"),
        ("h.html", b"<html><script>alert(1)</script></html>".to_vec(), "file", "text/plain"),
        ("i.svg", b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>".to_vec(), "file", "text/plain"),
        ("j.exe", b"MZ\x90\x00\x03\x00\x00\x00".to_vec(), "file", "application/octet-stream"),
        ("k.elf", b"\x7fELF\x02\x01\x01".to_vec(), "file", "application/octet-stream"),
        ("l.bin", vec![0, 1, 2, 3, 255, 254], "file", "application/octet-stream"),
        // the name says one thing, the bytes another
        ("really-a-png.html", png(b"x"), "image", "image/png"),
        ("not-a-png.png", b"this is text, not an image".to_vec(), "file", "text/plain"),
        ("not-a-jpeg.jpg", b"<svg></svg>".to_vec(), "file", "text/plain"),
        ("truncated.png", vec![0x89, b'P', b'N'], "file", "application/octet-stream"),
        ("riff-but-wav.webp", b"RIFF\x24\x00\x00\x00WAVEfmt ".to_vec(), "file", "application/octet-stream"),
    ];
    for (name, bytes, kind, mime) in cases {
        let a = db.add_attachment(&t.id, name, &bytes, None).unwrap();
        assert_eq!((a.kind.as_str(), a.mime.as_str()), (kind, mime), "{name}");
        assert_eq!(a.size, bytes.len() as i64, "{name}");
    }
    cleanup(&path);
}

#[test]
fn an_empty_file_is_refused() {
    let (mut db, path) = setup("empty");
    let t = db.create_task(item("A")).unwrap();
    let m = invalid(db.add_attachment(&t.id, "empty.txt", b"", None));
    assert!(m.contains("empty"), "{m}");
    assert!(get(&db, &t.id).attachments.is_empty());
    cleanup(&path);
}

// ---------- names ----------

#[test]
fn names_are_one_to_120_characters_without_slashes_control_characters_or_a_leading_dot() {
    let (mut db, path) = setup("names");
    let t = db.create_task(item("A")).unwrap();
    let ok = ["a", "login screen.png", "ünï ✓.txt", &"x".repeat(120), "a.b.c", "x-y", "(1) [x].log", "-dash", "name with  two spaces.txt"];
    for name in ok {
        let a = db.add_attachment(&t.id, name, b"data", None).unwrap_or_else(|e| panic!("{name:?}: {e}"));
        assert_eq!(a.name, name.trim());
    }
    for bad in ["", "   ", &"x".repeat(121), "a/b", "/abs", "a\\b", ".hidden", "..", ".", "tab\there", "new\nline", "nul\0", "bell\x07", "esc\x1b[0m", "del\x7f"] {
        let m = invalid(db.add_attachment(&t.id, bad, b"data", None));
        assert!(m.contains("name"), "{bad:?}: {m}");
    }
    // surrounding spaces are trimmed, not stored
    let a = db.add_attachment(&t.id, "  padded.txt \n", b"data", None).unwrap();
    assert_eq!(a.name, "padded.txt");
    cleanup(&path);
}

#[test]
fn a_name_that_exists_is_refused_with_a_message_that_says_what_to_do() {
    let (mut db, path) = setup("dup");
    let t = db.create_task(item("A")).unwrap();
    let u = db.create_task(item("B")).unwrap();
    db.add_attachment(&t.id, "shot.png", &png(b"1"), None).unwrap();
    let m = conflict(db.add_attachment(&t.id, "shot.png", &png(b"2"), None));
    assert!(m.contains("shot.png") && m.contains("--name") && m.contains("detach"), "{m}");
    // no silent overwrite: the first file is still the one stored
    let list = db.list_attachments(&t.id).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(db.attachment_file(list[0].id).unwrap().unwrap().data, png(b"1"));
    // names are unique per item, not globally; the check is exact (case matters)
    db.add_attachment(&u.id, "shot.png", &png(b"3"), None).unwrap();
    db.add_attachment(&t.id, "SHOT.png", &png(b"4"), None).unwrap();
    cleanup(&path);
}

// ---------- attach, list, detach, history ----------

#[test]
fn attach_list_and_detach_with_history_events_and_the_payload_without_bytes() {
    let (mut db, path) = setup("flow");
    let t = db.create_task(item("A")).unwrap();
    assert!(get(&db, &t.id).attachments.is_empty());
    let a = db.add_attachment(&t.id, "login.png", &png(&[7; 100]), Some("dev-1")).unwrap();
    assert_eq!(a.by.as_deref(), Some("dev-1"));
    assert!(a.id > 0 && !a.created_at.is_empty());
    let b = db.add_attachment(&t.id, "run.log", b"line 1\nline 2\n", None).unwrap();
    assert_eq!(b.by, None, "the person");
    let task = get(&db, &t.id);
    assert_eq!(task.attachments, vec![a.clone(), b.clone()], "in the order they were attached");
    assert_eq!(db.list_attachments(&t.id).unwrap(), task.attachments);
    assert!(db.list_tasks(None, None).unwrap().iter().find(|x| x.id == t.id).unwrap().attachments.len() == 2, "the list has them too");
    let json = serde_json::to_value(&task).unwrap();
    let first = &json["attachments"][0];
    for key in ["id", "name", "size", "mime", "kind", "created_at", "by"] {
        assert!(first.get(key).is_some(), "{key}");
    }
    assert_eq!(first.as_object().unwrap().len(), 7, "nothing else, above all no bytes: {first}");

    let events = db.get_task(&t.id).unwrap().1;
    let attached: Vec<_> = events.iter().filter(|e| e.kind == "attached").collect();
    assert_eq!(attached.len(), 2);
    assert_eq!(attached[0].session.as_deref(), Some("dev-1"));
    assert!(attached[0].text.as_deref().unwrap().contains("login.png") && attached[0].text.as_deref().unwrap().contains("image/png"), "{:?}", attached[0].text);

    let removed = db.remove_attachment(&t.id, "login.png", Some("dev-1")).unwrap();
    assert_eq!(removed.name, "login.png");
    assert_eq!(get(&db, &t.id).attachments, vec![b.clone()]);
    let events = db.get_task(&t.id).unwrap().1;
    let gone: Vec<_> = events.iter().filter(|e| e.kind == "removed").collect();
    assert_eq!(gone.len(), 1);
    assert!(gone[0].text.as_deref().unwrap().contains("login.png"));
    assert_eq!(gone[0].session.as_deref(), Some("dev-1"));
    assert_eq!(events.iter().filter(|e| e.kind == "attached").count(), 2, "the history keeps what was attached");
    assert!(db.attachment_file(a.id).unwrap().is_none(), "gone");
    assert!(matches!(db.remove_attachment(&t.id, "login.png", None), Err(DbError::NotFound(_))));
    // the name is free again
    db.add_attachment(&t.id, "login.png", &png(b"new"), None).unwrap();
    cleanup(&path);
}

#[test]
fn every_kind_and_every_status_can_have_attachments() {
    let (mut db, path) = setup("anystatus");
    let epic = db.create_task(container("epic")).unwrap();
    let todo = db.create_task(item("todo")).unwrap();
    let held = db.create_task(item("held")).unwrap();
    db.claim_for("dev-1").unwrap().unwrap();
    db.start(&todo.id, "dev-1", "m", "/w").unwrap();
    assert_eq!(get(&db, &todo.id).status, "in_progress");
    db.complete(&todo.id, "dev-1", "f").unwrap();
    assert_eq!(get(&db, &todo.id).status, "in_review");
    db.approve(&todo.id, None).unwrap();
    assert_eq!(get(&db, &todo.id).status, "done");
    let cancelled = db.create_task(item("gone")).unwrap();
    db.cancel(&cancelled.id, None, "no").unwrap();
    for id in [&epic.id, &todo.id, &held.id, &cancelled.id] {
        db.add_attachment(id, "evidence.txt", b"proof", Some("dev-1")).unwrap_or_else(|e| panic!("{id}: {e}"));
        assert_eq!(get(&db, id).attachments.len(), 1, "{id}");
    }
    // an attachment changes nothing else about the item
    assert_eq!(get(&db, &cancelled.id).status, "cancelled");
    assert_eq!(get(&db, &todo.id).status, "done");
    assert!(matches!(db.add_attachment("T-99", "x.txt", b"x", None), Err(DbError::NotFound(_))));
    assert!(matches!(db.add_attachment("nope", "x.txt", b"x", None), Err(DbError::NotFound(_))));
    // the attacher must be a registered session
    assert!(matches!(db.add_attachment(&epic.id, "y.txt", b"x", Some("ghost")), Err(DbError::NotFound(_))));
    cleanup(&path);
}

// ---------- limits ----------

#[test]
fn the_size_of_one_file_is_limited_and_a_file_of_exactly_the_limit_fits() {
    let (mut db, path) = setup("limit-file");
    db.set_attachment_limits(AttachmentLimits { max_file_bytes: 100, max_per_item: 20, max_total_bytes: 1 << 30 });
    let t = db.create_task(item("A")).unwrap();
    db.add_attachment(&t.id, "exact.bin", &[1; 100], None).unwrap();
    let m = too_large(db.add_attachment(&t.id, "over.bin", &[2; 101], None));
    assert!(m.contains("100") && m.contains("DRTASKS_MAX_ATTACHMENT_BYTES"), "{m}");
    assert_eq!(get(&db, &t.id).attachments.len(), 1);
    cleanup(&path);
}

#[test]
fn the_number_of_files_per_item_is_limited_and_detaching_frees_a_place() {
    let (mut db, path) = setup("limit-count");
    db.set_attachment_limits(AttachmentLimits { max_file_bytes: 1000, max_per_item: 3, max_total_bytes: 1 << 30 });
    let t = db.create_task(item("A")).unwrap();
    let u = db.create_task(item("B")).unwrap();
    for i in 0..3 {
        db.add_attachment(&t.id, &format!("f{i}.txt"), format!("x{i}").as_bytes(), None).unwrap();
    }
    let m = conflict(db.add_attachment(&t.id, "f3.txt", b"x3", None));
    assert!(m.contains("3") && m.contains("DRTASKS_MAX_ATTACHMENTS_PER_ITEM") && m.contains("detach"), "{m}");
    db.add_attachment(&u.id, "f0.txt", b"y", None).unwrap(); // another item has its own count
    db.remove_attachment(&t.id, "f0.txt", None).unwrap();
    db.add_attachment(&t.id, "f3.txt", b"x3", None).unwrap();
    cleanup(&path);
}

#[test]
fn everything_the_server_stores_is_limited_and_detaching_frees_the_space() {
    let (mut db, path) = setup("limit-total");
    db.set_attachment_limits(AttachmentLimits { max_file_bytes: 1000, max_per_item: 20, max_total_bytes: 250 });
    let t = db.create_task(item("A")).unwrap();
    let u = db.create_task(item("B")).unwrap();
    db.add_attachment(&t.id, "a.bin", &[1; 100], None).unwrap();
    db.add_attachment(&u.id, "b.bin", &[2; 100], None).unwrap();
    let m = too_large(db.add_attachment(&t.id, "c.bin", &[3; 100], None));
    assert!(m.contains("250") && m.contains("DRTASKS_MAX_ATTACHMENT_TOTAL_BYTES") && m.contains("detach"), "{m}");
    db.add_attachment(&t.id, "d.bin", &[4; 50], None).unwrap(); // exactly 250
    assert_eq!(db.attachment_stats().unwrap().bytes, 250);
    too_large(db.add_attachment(&t.id, "e.bin", &[5; 1], None));
    db.remove_attachment(&u.id, "b.bin", None).unwrap();
    assert_eq!(db.attachment_stats().unwrap().bytes, 150);
    db.add_attachment(&t.id, "e.bin", &[5; 100], None).unwrap();
    // identical bytes are stored once, so they use no new room
    db.add_attachment(&u.id, "again.bin", &[5; 100], None).unwrap();
    assert_eq!(db.attachment_stats().unwrap().bytes, 250);
    cleanup(&path);
}

// ---------- storage ----------

#[test]
fn identical_bytes_are_stored_once_and_deleted_with_the_last_attachment() {
    let (mut db, path) = setup("dedupe");
    let t = db.create_task(item("A")).unwrap();
    let u = db.create_task(item("B")).unwrap();
    let bytes = png(&[9; 5000]);
    let a = db.add_attachment(&t.id, "one.png", &bytes, None).unwrap();
    let b = db.add_attachment(&t.id, "two.png", &bytes, None).unwrap();
    let c = db.add_attachment(&u.id, "three.png", &bytes, None).unwrap();
    assert_eq!(counts(&path), (3, 1), "three attachments, one stored copy");
    assert_ne!(a.id, b.id);
    for x in [&a, &b, &c] {
        assert_eq!(db.attachment_file(x.id).unwrap().unwrap().data, bytes);
    }
    let stats = db.attachment_stats().unwrap();
    assert_eq!((stats.count, stats.bytes), (3, 5008), "the stored bytes count once");
    db.remove_attachment(&t.id, "one.png", None).unwrap();
    assert_eq!(counts(&path), (2, 1), "the copy stays while another attachment uses it");
    assert_eq!(db.attachment_file(b.id).unwrap().unwrap().data, bytes);
    db.remove_attachment(&t.id, "two.png", None).unwrap();
    db.remove_attachment(&u.id, "three.png", None).unwrap();
    assert_eq!(counts(&path), (0, 0), "the bytes are deleted with the last attachment");
    cleanup(&path);
}

#[test]
fn sha256_and_size_are_stored_and_the_bytes_never_come_with_a_task_query() {
    let (mut db, path) = setup("sha");
    let t = db.create_task(item("A")).unwrap();
    let a = db.add_attachment(&t.id, "hello.txt", b"hello", None).unwrap();
    let conn = Connection::open(&path).unwrap();
    let (sha, size): (String, i64) = conn.query_row("SELECT sha256, size FROM attachment_blobs", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(sha, "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824");
    assert_eq!(size, 5);
    let file = db.attachment_file(a.id).unwrap().unwrap();
    assert_eq!((file.sha256.as_str(), file.name.as_str(), file.kind.as_str()), (sha.as_str(), "hello.txt", "file"));
    cleanup(&path);
}

#[test]
fn the_stats_count_attachments_and_stored_bytes() {
    let (mut db, path) = setup("stats");
    let s = db.attachment_stats().unwrap();
    assert_eq!((s.count, s.bytes), (0, 0));
    let t = db.create_task(item("A")).unwrap();
    db.add_attachment(&t.id, "a.txt", b"12345", None).unwrap();
    db.add_attachment(&t.id, "b.txt", b"123456789", None).unwrap();
    let s = db.attachment_stats().unwrap();
    assert_eq!((s.count, s.bytes), (2, 14));
    cleanup(&path);
}

// ---------- the migration ----------

#[test]
fn a_database_made_by_migration_11_gets_the_tables_and_keeps_its_data() {
    let path = tmp_path("migrate");
    {
        let mut db = Db::open(&path.to_string_lossy()).unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        db.create_task(item("Old item")).unwrap();
        db.claim_for("dev-1").unwrap();
        db.start("T-1", "dev-1", "master", "/w").unwrap();
        db.progress("T-1", "dev-1", "old progress").unwrap();
    }
    {
        let conn = Connection::open(&path).unwrap();
        common::strip_identity_migration(&conn).unwrap();
        conn.execute_batch("DROP TABLE work_segments; DROP TABLE attachments; DROP TABLE attachment_blobs;").unwrap();
        for sql in ["ALTER TABLE tasks DROP COLUMN owner_role", "ALTER TABLE tasks DROP COLUMN created_by", "ALTER TABLE sessions DROP COLUMN limited_until", "ALTER TABLE sessions DROP COLUMN limit_reported_at", "ALTER TABLE sessions DROP COLUMN codex_thread", "ALTER TABLE sessions DROP COLUMN codex_seen_at", "ALTER TABLE sessions DROP COLUMN account_id", "ALTER TABLE tasks DROP COLUMN acked_at", "ALTER TABLE tasks DROP COLUMN pin_wait_since", "ALTER TABLE tasks DROP COLUMN reviewer_required", "ALTER TABLE tasks DROP COLUMN reviewer_defaulted", "ALTER TABLE sessions DROP COLUMN model", "ALTER TABLE sessions DROP COLUMN model_updated_at", "ALTER TABLE sessions DROP COLUMN effort", "ALTER TABLE sessions DROP COLUMN effort_updated_at", "ALTER TABLE tasks DROP COLUMN blocked", "ALTER TABLE tasks DROP COLUMN received_at"] {
            let _ = conn.execute(sql, []); // migration 14 will add them again
        }
        conn.pragma_update(None, "user_version", 11).unwrap();
    }
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    let version: i64 = Connection::open(&path).unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    assert_eq!(version, 25);
    let t = get(&db, "T-1");
    assert_eq!((t.title.as_str(), t.status.as_str(), t.attachments.len()), ("Old item", "in_progress", 0));
    assert_eq!(db.get_task("T-1").unwrap().1.iter().filter(|e| e.kind == "progress").count(), 1);
    db.add_attachment("T-1", "after.png", &png(b"x"), None).unwrap();
    assert_eq!(get(&db, "T-1").attachments.len(), 1);
    // and a newer database is still refused, as before
    drop(db);
    Connection::open(&path).unwrap().pragma_update(None, "user_version", 26).unwrap();
    assert!(Db::open(&path.to_string_lossy()).is_err());
    cleanup(&path);
}

// ---------- the settings ----------

fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let map: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    move |k| map.get(k).cloned()
}

#[test]
fn the_limits_have_defaults_and_read_three_variables() {
    let d = AttachmentSettings::from_env(env(&[])).unwrap().limits;
    assert_eq!((d.max_file_bytes, d.max_per_item, d.max_total_bytes), (10 * 1024 * 1024, 20, 1024 * 1024 * 1024));
    assert_eq!(AttachmentLimits::default(), d);
    let s = AttachmentSettings::from_env(env(&[
        ("DRTASKS_MAX_ATTACHMENT_BYTES", "2048"),
        ("DRTASKS_MAX_ATTACHMENTS_PER_ITEM", "5"),
        ("DRTASKS_MAX_ATTACHMENT_TOTAL_BYTES", "99999"),
    ]))
    .unwrap()
    .limits;
    assert_eq!((s.max_file_bytes, s.max_per_item, s.max_total_bytes), (2048, 5, 99999));
    // an empty value is the default
    assert_eq!(AttachmentSettings::from_env(env(&[("DRTASKS_MAX_ATTACHMENT_BYTES", "  ")])).unwrap().limits, d);
    for (name, bad) in [("DRTASKS_MAX_ATTACHMENT_BYTES", "0"), ("DRTASKS_MAX_ATTACHMENTS_PER_ITEM", "-3"), ("DRTASKS_MAX_ATTACHMENT_TOTAL_BYTES", "ten"), ("DRTASKS_MAX_ATTACHMENT_BYTES", "1.5")] {
        let e = AttachmentSettings::from_env(env(&[(name, bad)])).unwrap_err();
        assert!(e.contains(name), "{e}");
    }
}

// ---------- the API and the files ----------

const TOKEN: &str = "test-token";

fn app_with(limits: AttachmentLimits) -> axum::Router {
    let mut db = Db::open(":memory:").unwrap();
    db.set_attachment_limits(limits);
    db.register(Some("dev-1"), "p1", "dev").unwrap();
    db.create_task(item("A")).unwrap();
    router(AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent"), Duration::from_millis(200)))
}

fn app() -> axum::Router {
    app_with(AttachmentLimits::default())
}

async fn raw(app: &axum::Router, method: Method, uri: &str, token: bool, body: Vec<u8>, headers: &[(&str, &str)]) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut req = Request::builder().method(method).uri(uri);
    if token {
        req = req.header("authorization", format!("Bearer {TOKEN}"));
    }
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let resp = common::within(app.clone().oneshot(req.body(Body::from(body)).unwrap())).await.unwrap();
    let status = resp.status();
    let h = resp.headers().clone();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap().to_vec();
    (status, h, bytes)
}

async fn json_call(app: &axum::Router, method: Method, uri: &str, token: bool, body: Option<Value>) -> (StatusCode, Value) {
    let (data, headers) = match &body {
        Some(v) => (serde_json::to_vec(v).unwrap(), vec![("content-type", "application/json")]),
        None => (Vec::new(), vec![]),
    };
    let (s, _, b) = raw(app, method, uri, token, data, &headers).await;
    (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

async fn upload(app: &axum::Router, id: &str, name: &str, bytes: Vec<u8>) -> (StatusCode, Value) {
    let enc: String = url_encode(name);
    json_from(raw(app, Method::POST, &format!("/api/tasks/{id}/attachments?name={enc}"), true, bytes, &[("content-type", "application/octet-stream")]).await)
}

fn json_from((s, _, b): (StatusCode, axum::http::HeaderMap, Vec<u8>)) -> (StatusCode, Value) {
    (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

fn url_encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

#[tokio::test]
async fn the_api_uploads_lists_and_deletes_and_the_payloads_carry_the_list() {
    let app = app();
    let (s, v) = upload(&app, "T-1", "login screen.png", png(b"pixels")).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!((v["name"].as_str(), v["kind"].as_str(), v["mime"].as_str()), (Some("login screen.png"), Some("image"), Some("image/png")));
    assert_eq!(v["size"], 14);
    assert!(v["id"].as_i64().unwrap() > 0 && v["by"].is_null());
    // `by` records the session
    let (s, v2) = json_from(raw(&app, Method::POST, "/api/tasks/T-1/attachments?name=run.log&by=dev-1", true, b"log line\n".to_vec(), &[]).await);
    assert_eq!(s, StatusCode::CREATED, "{v2}");
    assert_eq!(v2["by"], "dev-1");
    let (s, list) = json_call(&app, Method::GET, "/api/tasks/T-1/attachments", true, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(list.as_array().unwrap().len(), 2);
    assert_eq!(list[0]["name"], "login screen.png");
    for uri in ["/api/tasks/T-1", "/ui/api/tasks/T-1"] {
        let (_, shown) = json_call(&app, Method::GET, uri, uri.starts_with("/api"), None).await;
        assert_eq!(shown["task"]["attachments"].as_array().unwrap().len(), 2, "{uri}");
        assert!(shown["events"].as_array().unwrap().iter().any(|e| e["kind"] == "attached" && e["text"].as_str().unwrap().contains("login screen.png")), "{uri}");
    }
    for uri in ["/api/tasks", "/ui/api/tasks"] {
        let (_, all) = json_call(&app, Method::GET, uri, uri.starts_with("/api"), None).await;
        assert_eq!(all[0]["attachments"].as_array().unwrap().len(), 2, "{uri}");
        assert_eq!(all[0]["attachments"][0].as_object().unwrap().len(), 7, "no bytes in a list: {uri}");
    }
    // a name with a space and a slash-looking percent escape
    let (s, v) = json_from(raw(&app, Method::POST, "/api/tasks/T-1/attachments?name=a%2Fb.txt", true, b"x".to_vec(), &[]).await);
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    // delete, by the percent-encoded name
    let (s, v) = json_call(&app, Method::DELETE, "/api/tasks/T-1/attachments/login%20screen.png", true, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["name"], "login screen.png");
    let (s, _) = json_call(&app, Method::DELETE, "/api/tasks/T-1/attachments/login%20screen.png", true, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (_, list) = json_call(&app, Method::GET, "/api/tasks/T-1/attachments", true, None).await;
    assert_eq!(list.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn the_api_refuses_with_the_right_status_and_a_message() {
    let app = app_with(AttachmentLimits { max_file_bytes: 1000, max_per_item: 2, max_total_bytes: 1 << 30 });
    let (s, v) = upload(&app, "T-1", "empty.txt", vec![]).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains("empty"), "{v}");
    let (s, v) = json_from(raw(&app, Method::POST, "/api/tasks/T-1/attachments", true, b"x".to_vec(), &[]).await);
    assert_eq!(s, StatusCode::BAD_REQUEST, "no name given");
    assert!(v["error"].as_str().unwrap().contains("name"), "{v}");
    let (s, v) = upload(&app, "T-1", ".hidden", b"x".to_vec()).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, v) = upload(&app, "T-1", "big.bin", vec![1; 1001]).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
    let msg = v["error"].as_str().unwrap();
    assert!(msg.contains("1000") && msg.contains("DRTASKS_MAX_ATTACHMENT_BYTES"), "a plain message, not a bare 413: {v}");
    // far over the limit: refused before the body is read, with the same message
    let (s, v) = upload(&app, "T-1", "huge.bin", vec![1; 5_000_000]).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(v["error"].as_str().unwrap().contains("DRTASKS_MAX_ATTACHMENT_BYTES"), "{v}");
    assert_eq!(upload(&app, "T-1", "a.txt", b"a".to_vec()).await.0, StatusCode::CREATED);
    let (s, v) = upload(&app, "T-1", "a.txt", b"b".to_vec()).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(v["error"].as_str().unwrap().contains("--name"), "{v}");
    assert_eq!(upload(&app, "T-1", "b.txt", b"b".to_vec()).await.0, StatusCode::CREATED);
    let (s, v) = upload(&app, "T-1", "c.txt", b"c".to_vec()).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert!(v["error"].as_str().unwrap().contains("DRTASKS_MAX_ATTACHMENTS_PER_ITEM"), "{v}");
    assert_eq!(upload(&app, "T-9", "a.txt", b"a".to_vec()).await.0, StatusCode::NOT_FOUND);
    let (s, _) = json_from(raw(&app, Method::POST, "/api/tasks/T-1/attachments?name=x.txt&by=ghost", true, b"x".to_vec(), &[]).await);
    assert_eq!(s, StatusCode::NOT_FOUND, "an unknown session");
    // the token is required on the token API
    let (s, _, _) = raw(&app, Method::POST, "/api/tasks/T-1/attachments?name=z.txt", false, b"x".to_vec(), &[]).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _, _) = raw(&app, Method::GET, "/api/tasks/T-1/attachments", false, vec![], &[]).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _, _) = raw(&app, Method::DELETE, "/api/tasks/T-1/attachments/a.txt", false, vec![], &[]).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // and the UI is read-only: no upload there
    let (s, _, _) = raw(&app, Method::POST, "/ui/api/tasks/T-1/attachments?name=z.txt", false, b"x".to_vec(), &[]).await;
    assert!(matches!(s, StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED), "{s}");
}

#[tokio::test]
async fn only_the_upload_route_takes_a_big_body_and_the_other_routes_keep_their_limit() {
    let app = app(); // 10 MiB per file by default
    let (s, v) = upload(&app, "T-1", "five-mib.bin", vec![7; 5 * 1024 * 1024]).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let big_title = "x".repeat(3 * 1024 * 1024);
    let (s, _) = json_call(&app, Method::POST, "/api/tasks", true, Some(json!({"ready": true, "owner_role": "architect", "project": "p1", "title": big_title, "assignee_role": "dev"}))).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE, "a 3 MiB JSON body is still refused by the other routes");
    // exactly the limit passes, one byte over does not
    let (s, v) = upload(&app, "T-1", "exact.bin", vec![8; 10 * 1024 * 1024]).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let (s, _) = upload(&app, "T-1", "over.bin", vec![9; 10 * 1024 * 1024 + 1]).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn the_stored_total_and_the_limits_are_in_the_attachments_overview_and_the_ui_overview() {
    let app = app_with(AttachmentLimits { max_file_bytes: 5000, max_per_item: 7, max_total_bytes: 90000 });
    upload(&app, "T-1", "a.bin", vec![1; 300]).await;
    upload(&app, "T-1", "b.bin", vec![2; 200]).await;
    let (s, v) = json_call(&app, Method::GET, "/api/attachments", true, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v, json!({"count": 2, "total_bytes": 500, "max_file_bytes": 5000, "max_per_item": 7, "max_total_bytes": 90000}));
    let (_, o) = json_call(&app, Method::GET, "/ui/api/overview", false, None).await;
    assert_eq!(o["attachments"]["count"], 2);
    assert_eq!(o["attachments"]["total_bytes"], 500);
    assert_eq!(o["attachments"]["max_total_bytes"], 90000);
}

fn header<'a>(h: &'a axum::http::HeaderMap, name: &str) -> &'a str {
    h.get(name).unwrap_or_else(|| panic!("no {name} header in {h:?}")).to_str().unwrap()
}

/// Upload and return the id of the attachment.
async fn put(app: &axum::Router, name: &str, bytes: Vec<u8>) -> i64 {
    let (s, v) = upload(app, "T-1", name, bytes).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    v["id"].as_i64().unwrap()
}

const CSP: &str = "default-src 'none'; sandbox";

#[tokio::test]
async fn an_image_is_served_inline_with_its_detected_type_and_every_hardening_header() {
    let app = app();
    let bytes = png(b"pixels pixels");
    let id = put(&app, "login screen.png", bytes.clone()).await;
    // no token: the UI reads it
    let (s, h, body) = raw(&app, Method::GET, &format!("/ui/files/{id}"), false, vec![], &[]).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body, bytes);
    assert_eq!(header(&h, "content-type"), "image/png");
    assert!(header(&h, "content-disposition").starts_with("inline"), "{h:?}");
    assert_eq!(header(&h, "x-content-type-options"), "nosniff");
    assert_eq!(header(&h, "content-security-policy"), CSP, "not the CSP of the pages");
    let etag = header(&h, "etag").to_string();
    assert!(etag.starts_with('"') && etag.len() == 66, "the sha256 as the ETag: {etag}");
    let cache = header(&h, "cache-control");
    assert!(cache.contains("immutable") && cache.contains("max-age=31536000") && cache.contains("public"), "{cache}");
    assert_eq!(header(&h, "content-length"), bytes.len().to_string());
    // the ETag is the sha256 of the bytes
    let (_, _, again) = raw(&app, Method::GET, &format!("/ui/files/{id}"), false, vec![], &[]).await;
    assert_eq!(again, bytes);
    // a conditional request answers 304 with no body and the same headers
    let (s, h, body) = raw(&app, Method::GET, &format!("/ui/files/{id}"), false, vec![], &[("if-none-match", etag.as_str())]).await;
    assert_eq!(s, StatusCode::NOT_MODIFIED);
    assert!(body.is_empty());
    assert_eq!(header(&h, "etag"), etag);
    assert_eq!(header(&h, "x-content-type-options"), "nosniff");
    // a HEAD request works too
    let (s, _, body) = raw(&app, Method::HEAD, &format!("/ui/files/{id}"), false, vec![], &[]).await;
    assert_eq!(s, StatusCode::OK);
    assert!(body.is_empty());
    for (name, bytes, mime) in [("a.jpg", jpeg(b"j"), "image/jpeg"), ("b.gif", gif(b"g"), "image/gif"), ("c.webp", webp(b"w"), "image/webp")] {
        let id = put(&app, name, bytes).await;
        let (_, h, _) = raw(&app, Method::GET, &format!("/ui/files/{id}"), false, vec![], &[]).await;
        assert_eq!(header(&h, "content-type"), mime, "{name}");
        assert!(header(&h, "content-disposition").starts_with("inline"), "{name}");
    }
}

#[tokio::test]
async fn html_and_svg_and_every_other_file_is_only_ever_a_download() {
    let app = app();
    let evil_html = b"<!doctype html><html><body><script>fetch('/api/tasks')</script></body></html>".to_vec();
    let evil_svg = b"<svg xmlns='http://www.w3.org/2000/svg' onload='alert(1)'><script>alert(document.cookie)</script></svg>".to_vec();
    for (name, bytes) in [
        ("page.html", evil_html.clone()),
        ("image.svg", evil_svg.clone()),
        ("looks-like-an-image.png", evil_svg.clone()),
        ("notes.txt", b"plain text".to_vec()),
        ("doc.pdf", b"%PDF-1.4 ...".to_vec()),
        ("run.exe", b"MZ\x90\x00".to_vec()),
        ("archive.zip", b"PK\x03\x04..".to_vec()),
        ("script.js", b"alert(1)".to_vec()),
        ("data.json", b"{}".to_vec()),
        ("noext", b"???".to_vec()),
    ] {
        let id = put(&app, name, bytes.clone()).await;
        let (s, h, body) = raw(&app, Method::GET, &format!("/ui/files/{id}"), false, vec![], &[]).await;
        assert_eq!(s, StatusCode::OK, "{name}");
        assert_eq!(body, bytes, "{name}: the bytes are served as they are");
        assert_eq!(header(&h, "content-type"), "application/octet-stream", "{name}");
        let cd = header(&h, "content-disposition");
        assert!(cd.starts_with("attachment;") && cd.contains("filename*=UTF-8''"), "{name}: {cd}");
        assert!(!cd.contains("inline"), "{name}: {cd}");
        assert_eq!(header(&h, "x-content-type-options"), "nosniff", "{name}");
        assert_eq!(header(&h, "content-security-policy"), CSP, "{name}");
    }
    // the same bytes as an image with a misleading name are still an image, and an html-named png too
    let id = put(&app, "really-a-png.html", png(b"x")).await;
    let (_, h, _) = raw(&app, Method::GET, &format!("/ui/files/{id}"), false, vec![], &[]).await;
    assert_eq!(header(&h, "content-type"), "image/png");
    assert!(header(&h, "content-disposition").starts_with("inline"));
}

#[tokio::test]
async fn the_download_name_is_encoded_and_cannot_break_out_of_the_header() {
    let app = app();
    let id = put(&app, "r\u{e9}sum\u{e9} \"final\"; x=y\u{2713}.txt", b"text".to_vec()).await;
    let (_, h, _) = raw(&app, Method::GET, &format!("/ui/files/{id}"), false, vec![], &[]).await;
    let cd = header(&h, "content-disposition");
    assert!(cd.contains("filename*=UTF-8''r%C3%A9sum%C3%A9%20%22final%22%3B%20x%3Dy%E2%9C%93.txt"), "{cd}");
    assert!(cd.is_ascii(), "{cd}");
    // the fallback filename has no quote, semicolon or backslash that could end the value early
    let fallback = cd.split("filename=\"").nth(1).and_then(|r| r.split('"').next()).unwrap_or("");
    assert!(!fallback.contains(['"', ';', '\\', '\n', '\r']), "{cd}");
}

#[tokio::test]
async fn an_unknown_or_removed_file_is_a_404_that_is_still_hardened_and_a_bad_id_is_not_a_page() {
    let app = app();
    let id = put(&app, "gone.png", png(b"x")).await;
    json_call(&app, Method::DELETE, "/api/tasks/T-1/attachments/gone.png", true, None).await;
    for uri in [format!("/ui/files/{id}"), "/ui/files/999999".to_string(), "/ui/files/abc".to_string(), "/ui/files/-1".to_string(), "/ui/files/1.5".to_string(), "/ui/files/".to_string()] {
        let (s, h, body) = raw(&app, Method::GET, &uri, false, vec![], &[]).await;
        assert!(matches!(s, StatusCode::NOT_FOUND | StatusCode::BAD_REQUEST), "{uri}: {s}");
        assert!(!String::from_utf8_lossy(&body).contains("<html"), "{uri}: not the index page");
        assert!(h.get("x-content-type-options").is_some(), "{uri}");
    }
    // only GET and HEAD
    let (s, _, _) = raw(&app, Method::DELETE, "/ui/files/1", false, vec![], &[]).await;
    assert!(matches!(s, StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_FOUND), "{s}");
    let (s, _, _) = raw(&app, Method::POST, "/ui/files/1", false, vec![], &[]).await;
    assert!(matches!(s, StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_FOUND), "{s}");
}

#[tokio::test]
async fn the_pages_keep_their_own_csp_and_the_files_get_the_sandbox_one() {
    let app = app();
    let id = put(&app, "a.png", png(b"x")).await;
    let (_, h, _) = raw(&app, Method::GET, "/ui/api/overview", false, vec![], &[]).await;
    assert!(header(&h, "content-security-policy").contains("default-src 'self'"), "the UI keeps its policy");
    assert!(header(&h, "content-security-policy").contains("img-src 'self'"), "and may load the images it serves");
    let (_, h, _) = raw(&app, Method::GET, &format!("/ui/files/{id}"), false, vec![], &[]).await;
    assert_eq!(header(&h, "content-security-policy"), CSP);
}

#[test]
fn the_old_task_without_attachments_still_parses() {
    let v = json!({"id": "T-1", "project": "p", "title": "t", "description": "", "acceptance": "", "assignee_role": "dev",
        "points": null, "status": "todo", "holder": null, "worker": null, "branch": null, "folder": null,
        "created_at": "x", "updated_at": "x"});
    let t: Task = serde_json::from_value(v).unwrap();
    assert!(t.attachments.is_empty());
    let a: Attachment = serde_json::from_value(json!({"id": 1, "name": "n", "size": 2, "mime": "image/png", "kind": "image", "created_at": "x", "by": null})).unwrap();
    assert_eq!(a.kind, "image");
}
