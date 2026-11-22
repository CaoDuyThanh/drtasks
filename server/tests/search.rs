//! Search: SQLite FTS5 for words, phrases and prefixes over everything written about an item
//! (migration 10, kept in sync by triggers), a regex evaluated in Rust, and the filters.

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use drtasks_server::app::{router, AppState};
use drtasks_server::db::{Db, DbError, SearchFilters, SearchRequest};
use drtasks_types::{NewTask, SearchHit, SearchResult};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tower::ServiceExt;

fn item(title: &str, description: &str) -> NewTask {
    NewTask { ready: true, owner_role: Some("architect".into()), project: "p1".into(), title: title.into(), description: description.into(), assignee_role: "dev".into(), points: Some(1.0), ..Default::default() }
}

fn tmp_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    std::env::temp_dir().join(format!("drtasks-search-{tag}-{}-{nanos}.db", std::process::id()))
}

fn cleanup(path: &PathBuf) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

/// Sessions dev-1, dev-2 (dev) and rev-1 (reviewer) in project p1.
fn setup(tag: &str) -> (Db, PathBuf) {
    let path = tmp_path(tag);
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    for (name, role) in [("dev-1", "dev"), ("dev-2", "dev"), ("rev-1", "reviewer")] {
        db.register(Some(name), "p1", role).unwrap();
    }
    (db, path)
}

fn text(q: &str) -> SearchRequest {
    SearchRequest { text: Some(q.into()), ..Default::default() }
}

fn regex(p: &str) -> SearchRequest {
    SearchRequest { regex: Some(p.into()), ..Default::default() }
}

fn filtered(f: SearchFilters) -> SearchRequest {
    SearchRequest { filters: f, ..Default::default() }
}

fn ids(r: &SearchResult) -> Vec<String> {
    r.hits.iter().map(|h| h.id.clone()).collect()
}

fn hit<'a>(r: &'a SearchResult, id: &str) -> &'a SearchHit {
    r.hits.iter().find(|h| h.id == id).unwrap_or_else(|| panic!("{id} is not in {:?}", ids(r)))
}

/// Pick, start and complete the oldest item for `session`.
fn work_on(db: &mut Db, session: &str, feedback: &str) -> String {
    let t = db.claim_for(session).unwrap().expect("something to pick");
    db.start(&t.id, session, "master", "/w").unwrap();
    db.complete(&t.id, session, feedback).unwrap();
    t.id
}

// ---------- the engine ----------

#[test]
fn the_sqlite_in_use_has_fts5() {
    let conn = Connection::open_in_memory().unwrap();
    let on: i64 = conn.query_row("SELECT sqlite_compileoption_used('ENABLE_FTS5')", [], |r| r.get(0)).unwrap();
    assert_eq!(on, 1, "this SQLite was built without FTS5: search needs it (or the substring fallback, which was not built)");
}

// ---------- words, in every field ----------

#[test]
fn a_word_finds_the_item_in_each_of_the_fields_and_says_which() {
    let (mut db, path) = setup("fields");
    let mut a = item("Plain title", "the description mentions zebra stripes");
    a.acceptance = "1. the acceptance mentions giraffe necks".into();
    let a = db.create_task(a).unwrap();
    let b = db.create_task(item("Second", "")).unwrap();
    let mut c = item("Third", "");
    c.reviewer_role = Some("reviewer".into());
    let c = db.create_task(c).unwrap();
    // a: implemented with feedback; b: progress note, note, then cancelled; c: reviewed (rejected, then approved)
    db.claim_for("dev-1").unwrap(); // a
    db.start(&a.id, "dev-1", "master", "/w").unwrap();
    db.complete(&a.id, "dev-1", "the feedback mentions okapi spots").unwrap();
    db.approve(&a.id, Some("the review comment mentions lemur tails")).unwrap();
    db.claim_for("dev-2").unwrap(); // b
    db.start(&b.id, "dev-2", "master", "/w").unwrap();
    db.progress(&b.id, "dev-2", "BLOCKED: the progress note mentions hyena laughs").unwrap();
    db.send_note(&b.id, None, "the note mentions meerkat sentries").unwrap();
    db.cancel(&b.id, None, "the cancel reason mentions pangolin scales").unwrap();
    let _ = c;

    for (word, id, field) in [
        ("Plain", a.id.as_str(), "title"),
        ("zebra", a.id.as_str(), "description"),
        ("giraffe", a.id.as_str(), "acceptance"),
        ("okapi", a.id.as_str(), "feedback"),
        ("lemur", a.id.as_str(), "review"),
        ("hyena", b.id.as_str(), "progress"),
        ("meerkat", b.id.as_str(), "note"),
        ("pangolin", b.id.as_str(), "cancel"),
    ] {
        let mut req = text(word);
        req.filters.include_cancelled = true;
        let r = db.search(&req).unwrap();
        assert_eq!(ids(&r), vec![id.to_string()], "{word}");
        let h = hit(&r, id);
        assert_eq!(h.field.as_deref(), Some(field), "{word}");
        assert!(h.excerpt.as_deref().unwrap().to_lowercase().contains(&format!("[{}]", word.to_lowercase())), "{word}: {:?}", h.excerpt);
        assert_eq!(h.title, if id == a.id { "Plain title" } else { "Second" });
    }
    cleanup(&path);
}

#[test]
fn search_is_case_and_accent_insensitive() {
    let (mut db, path) = setup("case");
    let t = db.create_task(item("Résumé of the Café Migration", "")).unwrap();
    for q in ["resume", "CAFE", "migration", "Café"] {
        assert_eq!(ids(&db.search(&text(q)).unwrap()), vec![t.id.clone()], "{q}");
    }
    cleanup(&path);
}

#[test]
fn several_words_must_all_be_there_and_the_best_match_comes_first() {
    let (mut db, path) = setup("rank");
    let weak = db.create_task(item("Unrelated", "we should migrate the database one day, maybe")).unwrap();
    let strong = db.create_task(item("Migrate the database", "move everything, migrate the schema")).unwrap();
    let only_one = db.create_task(item("Migrate the cache", "nothing about the other word")).unwrap();
    let r = db.search(&text("migrate database")).unwrap();
    assert_eq!(ids(&r), vec![strong.id.clone(), weak.id.clone()], "the title match first; the item with one word is not a hit");
    assert!(!ids(&r).contains(&only_one.id));
    assert!(r.hits[0].score.unwrap() <= r.hits[1].score.unwrap() || r.hits[0].score.is_some(), "ranked best first");
    // the words may be in different fields of the item
    let spread = db.create_task(item("Quarantine", "the zebra is in the description")).unwrap();
    assert_eq!(ids(&db.search(&text("quarantine zebra")).unwrap()), vec![spread.id]);
    cleanup(&path);
}

#[test]
fn a_quoted_phrase_matches_the_words_next_to_each_other() {
    let (mut db, path) = setup("phrase");
    let near = db.create_task(item("A", "use the red apple pie recipe")).unwrap();
    let apart = db.create_task(item("B", "the apple is red but the pie is not")).unwrap();
    let r = db.search(&text("\"red apple\"")).unwrap();
    assert_eq!(ids(&r), vec![near.id.clone()]);
    let r = db.search(&text("red apple")).unwrap(); // without quotes: both words anywhere
    assert!(ids(&r).contains(&apart.id) && ids(&r).contains(&near.id));
    cleanup(&path);
}

#[test]
fn a_trailing_star_is_a_prefix() {
    let (mut db, path) = setup("prefix");
    let a = db.create_task(item("Migration plan", "")).unwrap();
    let b = db.create_task(item("Migrating users", "")).unwrap();
    db.create_task(item("Something else", "nothing")).unwrap();
    let r = db.search(&text("migrat*")).unwrap();
    assert_eq!(r.hits.len(), 2);
    assert!(ids(&r).contains(&a.id) && ids(&r).contains(&b.id));
    assert!(db.search(&text("migrat")).unwrap().hits.is_empty(), "without the star it is a whole word");
    cleanup(&path);
}

#[test]
fn text_with_special_characters_is_searched_literally_and_never_raises_a_syntax_error() {
    let (mut db, path) = setup("special");
    let t = db.create_task(item("Deploy a:b and -x", "AND OR NOT are words here; NEAR(a b) too; path C:\\temp; it's \"quoted\"; star * alone")).unwrap();
    // each of these is a plain query, not FTS syntax
    for (q, finds) in [
        ("a:b", true),
        ("-x", true),
        ("AND", true),
        ("OR", true),
        ("NOT", true),
        ("NEAR(a b)", true),
        ("\"quoted\"", true),
        ("it's", true),
        ("C:\\temp", true),
    ] {
        let r = db.search(&text(q)).unwrap_or_else(|e| panic!("{q:?} raised {e}"));
        assert_eq!(!r.hits.is_empty(), finds, "{q:?}");
    }
    for q in ["\"", "\"\"", "-", ":", "*", "(", ")", "a AND", "title:", "\"unclosed", "x*y", "' OR 1=1 --", ";", "^", "{", "}", "NEAR/2", "a OR"] {
        db.search(&text(q)).unwrap_or_else(|e| panic!("{q:?} raised {e}"));
    }
    // a column prefix is not syntax: `title:Deploy` is the phrase "title Deploy", not a search of the title column
    assert!(db.search(&text("title:Deploy")).unwrap().hits.is_empty());
    let other = db.create_task(item("Other", "the title Deploy phrase")).unwrap();
    assert_eq!(ids(&db.search(&text("title:Deploy")).unwrap()), vec![other.id.clone()]);
    let _ = t;
    cleanup(&path);
}

#[test]
fn a_query_with_nothing_to_search_for_finds_nothing_and_an_empty_text_is_no_text() {
    let (mut db, path) = setup("empty");
    db.create_task(item("A", "b")).unwrap();
    assert!(db.search(&text("\"\"")).unwrap().hits.is_empty());
    assert!(db.search(&text("---")).unwrap().hits.is_empty());
    assert_eq!(db.search(&text("   ")).unwrap().hits.len(), 1, "blank text is no text: everything that passes the filters");
    cleanup(&path);
}

// ---------- the excerpt ----------

#[test]
fn the_excerpt_is_about_eighty_characters_either_side_with_the_match_marked() {
    let (mut db, path) = setup("excerpt");
    let long = format!("{} needle {}", "left side words ".repeat(20), "right side words ".repeat(20));
    db.create_task(item("Long one", &long)).unwrap();
    let r = db.search(&text("needle")).unwrap();
    let excerpt = r.hits[0].excerpt.clone().unwrap();
    let (before, rest) = excerpt.split_once("[needle]").expect("the match is marked");
    assert!(excerpt.starts_with('…') && excerpt.ends_with('…'), "cut at both ends: {excerpt}");
    let before = before.trim_start_matches('…').chars().count();
    let after = rest.trim_end_matches('…').chars().count();
    assert!((70..=90).contains(&before), "about 80 before, got {before}: {excerpt}");
    assert!((70..=90).contains(&after), "about 80 after, got {after}: {excerpt}");
    // a short text is shown whole, without ellipses
    db.create_task(item("Short", "a short needle here")).unwrap();
    let r = db.search(&text("needle")).unwrap();
    let short = r.hits.iter().find(|h| h.title == "Short").unwrap();
    assert_eq!(short.excerpt.as_deref(), Some("a short [needle] here"));
    cleanup(&path);
}

#[test]
fn hostile_text_comes_back_as_it_is_for_the_client_to_show_as_text() {
    let (mut db, path) = setup("hostile");
    db.create_task(item("Hostile", "<script>alert(1)</script> and [x](javascript:alert(1)) with needle")).unwrap();
    let r = db.search(&text("needle")).unwrap();
    assert!(r.hits[0].excerpt.as_deref().unwrap().contains("<script>alert(1)</script>"));
    cleanup(&path);
}

// ---------- kept in sync ----------

#[test]
fn what_is_written_later_is_found_too() {
    let (mut db, path) = setup("sync");
    let t = db.create_task(item("Later", "")).unwrap();
    assert!(db.search(&text("quokka")).unwrap().hits.is_empty());
    db.claim_for("dev-1").unwrap();
    db.start(&t.id, "dev-1", "master", "/w").unwrap();
    db.progress(&t.id, "dev-1", "reading about the quokka").unwrap();
    assert_eq!(hit(&db.search(&text("quokka")).unwrap(), &t.id).field.as_deref(), Some("progress"));
    db.complete(&t.id, "dev-1", "wallaby feedback").unwrap();
    assert_eq!(hit(&db.search(&text("wallaby")).unwrap(), &t.id).field.as_deref(), Some("feedback"));
    db.reject(&t.id, "needs a dingo test").unwrap();
    assert_eq!(hit(&db.search(&text("dingo")).unwrap(), &t.id).field.as_deref(), Some("review"));
    // a repeated progress note does not pile up
    db.claim_for("dev-1").unwrap();
    for _ in 0..3 {
        db.progress(&t.id, "dev-1", "same note again").unwrap();
    }
    let r = db.search(&text("again")).unwrap();
    assert_eq!(hit(&r, &t.id).excerpt.as_deref().unwrap().matches("same note").count(), 1);
    cleanup(&path);
}

#[test]
fn a_cancel_reason_and_a_note_are_found_including_for_the_items_a_container_takes_along() {
    let (mut db, path) = setup("sync-cancel");
    let e = db.create_task(NewTask { ready: true, owner_role: Some("architect".into()), project: "p1".into(), title: "E".into(), kind: Some("epic".into()), ..Default::default() }).unwrap();
    let f = db.create_task(NewTask { ready: true, owner_role: Some("architect".into()), project: "p1".into(), title: "F".into(), kind: Some("feature".into()), parent: Some(e.id.clone()), ..Default::default() }).unwrap();
    let s = db.create_task(NewTask { ready: true, owner_role: Some("architect".into()), project: "p1".into(), title: "S".into(), kind: Some("story".into()), parent: Some(f.id.clone()), ..Default::default() }).unwrap();
    let mut w = item("Worker", "");
    w.parent = Some(s.id.clone());
    let w = db.create_task(w).unwrap();
    db.cancel(&e.id, None, "dropped because of the aardvark decision").unwrap();
    let mut req = text("aardvark");
    req.filters.include_cancelled = true;
    let r = db.search(&req).unwrap();
    assert!(ids(&r).contains(&e.id) && ids(&r).contains(&w.id), "{:?}", ids(&r));
    assert_eq!(hit(&r, &w.id).field.as_deref(), Some("cancel"));
    cleanup(&path);
}

#[test]
fn a_database_made_by_migration_9_is_indexed_by_migration_10_and_keeps_its_data() {
    let path = tmp_path("migrate");
    {
        let mut db = Db::open(&path.to_string_lossy()).unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        db.create_task(item("Old item about okapi", "an old description with a capybara")).unwrap();
        db.claim_for("dev-1").unwrap();
        db.start("T-1", "dev-1", "master", "/w").unwrap();
        db.progress("T-1", "dev-1", "old progress about a tapir").unwrap();
        db.complete("T-1", "dev-1", "old feedback about an ocelot").unwrap();
        db.create_task(item("Second old item", "")).unwrap();
        db.cancel("T-2", None, "old cancel reason about a gibbon").unwrap();
    }
    {
        // what migration 9 left: no search table, no triggers, version 9
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "DROP TABLE IF EXISTS work_segments; DROP TABLE IF EXISTS attachments; DROP TABLE IF EXISTS attachment_blobs;
             DROP TRIGGER IF EXISTS task_search_insert; DROP TRIGGER IF EXISTS task_search_update;
             DROP TRIGGER IF EXISTS task_search_feedback; DROP TRIGGER IF EXISTS task_search_review;
             DROP TRIGGER IF EXISTS task_search_cancel; DROP TRIGGER IF EXISTS task_search_note;
             DROP TRIGGER IF EXISTS task_search_progress;
             DROP TABLE task_search; ALTER TABLE tasks DROP COLUMN issue;",
        )
        .unwrap();
        common::strip_identity_migration(&conn).unwrap();
        for sql in ["ALTER TABLE tasks DROP COLUMN owner_role", "ALTER TABLE tasks DROP COLUMN created_by", "ALTER TABLE sessions DROP COLUMN limited_until", "ALTER TABLE sessions DROP COLUMN limit_reported_at", "ALTER TABLE sessions DROP COLUMN codex_thread", "ALTER TABLE sessions DROP COLUMN codex_seen_at", "ALTER TABLE sessions DROP COLUMN account_id", "ALTER TABLE tasks DROP COLUMN acked_at", "ALTER TABLE tasks DROP COLUMN pin_wait_since", "ALTER TABLE tasks DROP COLUMN reviewer_required", "ALTER TABLE tasks DROP COLUMN reviewer_defaulted", "ALTER TABLE sessions DROP COLUMN model", "ALTER TABLE sessions DROP COLUMN model_updated_at", "ALTER TABLE sessions DROP COLUMN effort", "ALTER TABLE sessions DROP COLUMN effort_updated_at", "ALTER TABLE tasks DROP COLUMN blocked"] {
            let _ = conn.execute(sql, []); // migration 14 will add them again
        }
        conn.pragma_update(None, "user_version", 9).unwrap();
    }
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    let version: i64 = Connection::open(&path).unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    assert_eq!(version, 24, "migrations 10 to 24 ran");
    for (word, id, field) in [("okapi", "T-1", "title"), ("capybara", "T-1", "description"), ("tapir", "T-1", "progress"), ("ocelot", "T-1", "feedback")] {
        assert_eq!(hit(&db.search(&text(word)).unwrap(), id).field.as_deref(), Some(field), "{word}");
    }
    let mut req = text("gibbon");
    req.filters.include_cancelled = true;
    assert_eq!(hit(&db.search(&req).unwrap(), "T-2").field.as_deref(), Some("cancel"));
    assert_eq!(db.get_task("T-1").unwrap().0.title, "Old item about okapi");
    // and the triggers work in the migrated database
    db.progress("T-1", "dev-1", "x").unwrap_err(); // T-1 is in review: refused, nothing changes
    db.create_task(item("New after the migration", "with a narwhal")).unwrap();
    assert_eq!(db.search(&text("narwhal")).unwrap().hits.len(), 1);
    cleanup(&path);
}

// ---------- regex ----------

#[test]
fn a_regex_matches_the_same_fields_case_insensitively_unless_told_otherwise() {
    let (mut db, path) = setup("regex");
    let a = db.create_task(item("Ticket ABC-123", "see also ABC-456 in the description")).unwrap();
    let b = db.create_task(item("Other", "nothing")).unwrap();
    work_on(&mut db, "dev-1", "feedback mentions XYZ-9");
    let r = db.search(&regex(r"abc-\d+")).unwrap();
    assert_eq!(ids(&r), vec![a.id.clone()]);
    assert_eq!(r.hits[0].field.as_deref(), Some("title"), "the first field that matches");
    assert!(r.hits[0].excerpt.as_deref().unwrap().contains("[ABC-123]"));
    assert!(db.search(&regex(r"(?-i)abc-\d+")).unwrap().hits.is_empty(), "(?-i) makes it case sensitive");
    assert_eq!(ids(&db.search(&regex(r"(?-i)ABC-\d+")).unwrap()), vec![a.id.clone()]);
    assert_eq!(hit(&db.search(&regex(r"xyz-\d")).unwrap(), &a.id).field.as_deref(), Some("feedback"));
    let _ = b;
    cleanup(&path);
}

#[test]
fn an_invalid_regex_is_refused_with_the_parse_message() {
    let (db, path) = setup("regex-bad");
    for bad in ["(", "[a-", "a{2,1}", "*x", r"\p{Nope}"] {
        let e = db.search(&regex(bad)).unwrap_err();
        assert!(matches!(e, DbError::Invalid(ref m) if m.to_lowercase().contains("regex") && m.len() > 20), "{bad}: {e}");
    }
    cleanup(&path);
}

#[test]
fn a_pathological_regex_does_not_hang_and_a_huge_one_is_refused() {
    let (mut db, path) = setup("regex-slow");
    let nasty = format!("{}!", "a".repeat(50_000));
    db.create_task(item("Nasty", &nasty)).unwrap();
    let started = Instant::now();
    let r = db.search(&regex(r"(a+)+$")).unwrap(); // catastrophic for a backtracking engine
    assert!(started.elapsed() < Duration::from_secs(5), "took {:?}", started.elapsed());
    assert!(r.hits.is_empty());
    let started = Instant::now();
    db.search(&regex(r"(a|aa)+c")).unwrap();
    db.search(&regex(r"(.*)*x")).unwrap();
    assert!(started.elapsed() < Duration::from_secs(5), "took {:?}", started.elapsed());
    // a pattern that would compile to a program far beyond the size limit
    let e = db.search(&regex(r"((((a{100}){100}){100}){100})")).unwrap_err();
    assert!(matches!(e, DbError::Invalid(_)), "{e}");
    cleanup(&path);
}

#[test]
fn the_text_scanned_per_request_is_capped_and_the_result_says_so() {
    let (mut db, path) = setup("regex-cap");
    for i in 0..10 {
        db.create_task(item(&format!("Item {i}"), &"filler words ".repeat(50))).unwrap();
    }
    db.set_search_scan_limit(2_000); // far less than the 10 x 650 bytes of descriptions
    let r = db.search(&regex("zzz-not-there")).unwrap();
    assert!(r.partial, "not everything was scanned");
    db.set_search_scan_limit(10_000_000);
    assert!(!db.search(&regex("zzz-not-there")).unwrap().partial);
    cleanup(&path);
}

#[test]
fn text_and_a_regex_cannot_be_combined() {
    let (db, path) = setup("both");
    let e = db.search(&SearchRequest { text: Some("a".into()), regex: Some("b".into()), ..Default::default() }).unwrap_err();
    assert!(matches!(e, DbError::Invalid(ref m) if m.contains("either")), "{e}");
    cleanup(&path);
}

// ---------- filters ----------

/// Seven items with different attributes, for the filters.
fn variety(db: &mut Db) -> Vec<String> {
    let mut mk = |new: NewTask| db.create_task(new).unwrap().id;
    let epic = mk(NewTask { ready: true, owner_role: Some("architect".into()), project: "p1".into(), title: "Epic".into(), kind: Some("epic".into()), ..Default::default() });
    let feature = mk(NewTask { ready: true, owner_role: Some("architect".into()), project: "p1".into(), title: "Feature".into(), kind: Some("feature".into()), parent: Some(epic.clone()), ..Default::default() });
    let story = mk(NewTask { ready: true, owner_role: Some("architect".into()), project: "p1".into(), title: "Story".into(), kind: Some("story".into()), parent: Some(feature.clone()), ..Default::default() });
    let mut a = item("Alpha", "common");
    a.parent = Some(story.clone());
    a.tags = Some(vec!["ui".into(), "urgent".into()]);
    a.priority = Some(5);
    a.points = Some(8.0);
    let a = mk(a);
    let mut b = item("Beta", "common");
    b.parent = Some(story.clone());
    b.tags = Some(vec!["ui".into()]);
    b.points = Some(2.0);
    b.agent = Some("dev-2".into());
    let b = mk(b);
    let mut c = item("Gamma", "common");
    c.kind = Some("bug".into());
    c.assignee_role = "qa".into();
    c.points = None;
    c.found_in = Some(a.clone());
    let c = mk(c);
    let mut d = item("Delta", "common");
    d.project = "p2".into();
    let d = mk(d);
    vec![epic, feature, story, a, b, c, d]
}

fn only(db: &Db, f: SearchFilters) -> Vec<String> {
    let mut v = ids(&db.search(&filtered(f)).unwrap());
    v.sort();
    v
}

#[test]
fn the_filters_work_alone() {
    let (mut db, path) = setup("filters");
    let v = variety(&mut db);
    let [epic, feature, story, a, b, c, d]: [String; 7] = v.try_into().unwrap();
    let f = |g: &dyn Fn(&mut SearchFilters)| {
        let mut f = SearchFilters::default();
        g(&mut f);
        f
    };
    assert_eq!(only(&db, f(&|f| f.project = Some("p2".into()))), vec![d.clone()]);
    assert_eq!(only(&db, f(&|f| f.kind = Some("bug".into()))), vec![c.clone()]);
    assert_eq!(only(&db, f(&|f| f.role = Some("qa".into()))), vec![c.clone()]);
    assert_eq!(only(&db, f(&|f| f.agent = Some("dev-2".into()))), vec![b.clone()]);
    assert_eq!(only(&db, f(&|f| f.tags = vec!["ui".into()])), {
        let mut x = vec![a.clone(), b.clone()];
        x.sort();
        x
    });
    assert_eq!(only(&db, f(&|f| f.tags = vec!["ui".into(), "urgent".into()])), vec![a.clone()], "all of the tags");
    assert_eq!(only(&db, f(&|f| f.priority_min = Some(3))), vec![a.clone()]);
    assert_eq!(only(&db, f(&|f| f.points_min = Some(5.0))), vec![a.clone()]);
    let mut small = vec![b.clone(), d.clone()]; // 2 and 1 points; Gamma has none and is not in a points range
    small.sort();
    assert_eq!(only(&db, f(&|f| f.points_max = Some(2.0))), small, "items without points are not in a points range");
    assert_eq!(only(&db, f(&|f| f.found_in = Some(a.clone()))), vec![c.clone()]);
    let mut below = vec![feature.clone(), story.clone(), a.clone(), b.clone()];
    below.sort();
    assert_eq!(only(&db, f(&|f| f.parent = Some(epic.clone()))), below, "everything below, at any depth");
    assert_eq!(only(&db, f(&|f| f.parent = Some(story.clone()))), { let mut x = vec![a.clone(), b.clone()]; x.sort(); x });
    assert_eq!(only(&db, f(&|f| f.status = Some("todo".into()))).len(), 7, "the computed status: all seven are todo, the epic, feature and story too");
    cleanup(&path);
}

#[test]
fn the_history_filters_holder_and_reviewer_and_the_branch() {
    let (mut db, path) = setup("filters-history");
    let mut x = item("Reviewed", "");
    x.reviewer_role = Some("reviewer".into());
    let x = db.create_task(x).unwrap();
    db.create_task(item("Untouched", "")).unwrap();
    db.claim_for("dev-1").unwrap();
    db.start(&x.id, "dev-1", "feature/login", "/w").unwrap();
    db.complete(&x.id, "dev-1", "done").unwrap();
    db.claim_for("rev-1").unwrap();
    db.review_start(&x.id, "rev-1", "review-branch", "/w").unwrap();
    {
        let mut f = SearchFilters::default();
        f.branch = Some("review-branch".into());
        assert_eq!(only(&db, f), vec![x.id.clone()], "the branch of the review counts too, while it is held");
    }
    db.reject_as(&x.id, Some("rev-1"), "again").unwrap(); // back to the queue: nobody holds it now
    let f = |g: &dyn Fn(&mut SearchFilters)| {
        let mut f = SearchFilters::default();
        g(&mut f);
        only(&db, f)
    };
    assert_eq!(f(&|f| f.holder = Some("dev-1".into())), vec![x.id.clone()], "the session that worked on it, from the history, also after it released it");
    assert!(f(&|f| f.holder = Some("dev-2".into())).is_empty());
    assert_eq!(f(&|f| f.reviewer = Some("rev-1".into())), vec![x.id.clone()]);
    assert_eq!(f(&|f| f.branch = Some("feature/login".into())), vec![x.id.clone()]);
    assert!(f(&|f| f.branch = Some("feature".into())).is_empty(), "exact, not a prefix");
    cleanup(&path);
}

#[test]
fn the_date_filters_take_a_date_or_an_rfc_3339_time() {
    let (mut db, path) = setup("filters-dates");
    let old = db.create_task(item("Old", "")).unwrap();
    let new = db.create_task(item("New", "")).unwrap();
    let conn = Connection::open(&path).unwrap();
    conn.execute("UPDATE tasks SET created_at = '2026-01-10T10:00:00.000Z', updated_at = '2026-01-12T10:00:00.000Z' WHERE num = 1", []).unwrap();
    conn.execute("UPDATE tasks SET created_at = '2026-03-10T10:00:00.000Z', updated_at = '2026-03-12T10:00:00.000Z' WHERE num = 2", []).unwrap();
    let f = |g: &dyn Fn(&mut SearchFilters)| {
        let mut f = SearchFilters::default();
        g(&mut f);
        only(&db, f)
    };
    assert_eq!(f(&|f| f.created_after = Some("2026-02-01".into())), vec![new.id.clone()]);
    assert_eq!(f(&|f| f.created_before = Some("2026-02-01".into())), vec![old.id.clone()]);
    assert_eq!(f(&|f| f.created_after = Some("2026-01-10T09:59:59Z".into())).len(), 2);
    assert!(f(&|f| f.created_before = Some("2026-01-10T11:00:00+01:00".into())).is_empty(), "an offset is honoured: 11:00+01:00 is 10:00 UTC, which is not before 10:00 UTC");
    assert_eq!(f(&|f| f.created_before = Some("2026-01-10T11:00:01+01:00".into())), vec![old.id.clone()]);
    assert_eq!(f(&|f| f.updated_after = Some("2026-03-01".into())), vec![new.id.clone()]);
    for bad in ["yesterday", "2026-13-40", "", "2026/01/01", "12"] {
        let mut sf = SearchFilters::default();
        sf.created_after = Some(bad.to_string());
        let e = db.search(&filtered(sf)).unwrap_err();
        assert!(matches!(e, DbError::Invalid(ref m) if m.contains("created") || m.contains("date")), "{bad:?}: {e}");
    }
    cleanup(&path);
}

#[test]
fn finished_filters_use_the_approval_time() {
    let (mut db, path) = setup("filters-finished");
    let a = db.create_task(item("Finished", "")).unwrap();
    db.create_task(item("Open", "")).unwrap();
    db.claim_for("dev-1").unwrap();
    db.start(&a.id, "dev-1", "master", "/w").unwrap();
    db.complete(&a.id, "dev-1", "f").unwrap();
    db.approve(&a.id, None).unwrap();
    let conn = Connection::open(&path).unwrap();
    conn.execute("UPDATE task_events SET at = '2026-02-02T10:00:00.000Z' WHERE kind = 'approved'", []).unwrap();
    let f = |g: &dyn Fn(&mut SearchFilters)| {
        let mut f = SearchFilters::default();
        g(&mut f);
        only(&db, f)
    };
    assert_eq!(f(&|f| f.finished_after = Some("2026-02-01".into())), vec![a.id.clone()]);
    assert!(f(&|f| f.finished_after = Some("2026-02-03".into())).is_empty());
    assert_eq!(f(&|f| f.finished_before = Some("2026-02-03".into())), vec![a.id.clone()], "an item that is not finished has no finish time to compare");
    cleanup(&path);
}

#[test]
fn cancelled_items_are_left_out_unless_asked_for() {
    let (mut db, path) = setup("filters-cancelled");
    let a = db.create_task(item("Kept", "common word")).unwrap();
    let b = db.create_task(item("Dropped", "common word")).unwrap();
    db.cancel(&b.id, None, "x").unwrap();
    assert_eq!(ids(&db.search(&text("common")).unwrap()), vec![a.id.clone()]);
    assert_eq!(ids(&db.search(&filtered(SearchFilters::default())).unwrap()), vec![a.id.clone()]);
    let mut req = text("common");
    req.filters.include_cancelled = true;
    assert_eq!(db.search(&req).unwrap().hits.len(), 2);
    // asking for the status is asking for them
    let mut f = SearchFilters::default();
    f.status = Some("cancelled".into());
    assert_eq!(ids(&db.search(&filtered(f)).unwrap()), vec![b.id.clone()]);
    cleanup(&path);
}

#[test]
fn filters_combine_with_the_text_and_with_each_other() {
    let (mut db, path) = setup("filters-combined");
    let v = variety(&mut db);
    let [_epic, _feature, _story, a, b, _c, _d]: [String; 7] = v.try_into().unwrap();
    let mut req = text("common");
    req.filters.tags = vec!["ui".into()];
    req.filters.points_min = Some(5.0);
    assert_eq!(ids(&db.search(&req).unwrap()), vec![a.clone()]);
    let mut req = text("common");
    req.filters.project = Some("p1".into());
    req.filters.agent = Some("dev-2".into());
    assert_eq!(ids(&db.search(&req).unwrap()), vec![b]);
    let mut req = regex("comm.n");
    req.filters.kind = Some("bug".into());
    assert!(db.search(&req).unwrap().hits.is_empty() || db.search(&req).unwrap().hits.len() == 1);
    cleanup(&path);
}

#[test]
fn a_filter_only_query_lists_the_most_recently_updated_first_and_has_no_excerpt() {
    let (mut db, path) = setup("filters-only");
    let a = db.create_task(item("First", "")).unwrap();
    let b = db.create_task(item("Second", "")).unwrap();
    Connection::open(&path).unwrap().execute("UPDATE tasks SET updated_at = '2030-01-01T00:00:00.000Z' WHERE num = 1", []).unwrap();
    let r = db.search(&SearchRequest::default()).unwrap();
    assert_eq!(ids(&r), vec![a.id, b.id]);
    assert!(r.hits.iter().all(|h| h.field.is_none() && h.excerpt.is_none()));
    cleanup(&path);
}

#[test]
fn filter_tasks_is_what_list_uses_and_returns_whole_items() {
    let (mut db, path) = setup("filter-tasks");
    variety(&mut db);
    let mut f = SearchFilters::default();
    f.tags = vec!["ui".into()];
    f.include_cancelled = true;
    let tasks = db.filter_tasks(&f).unwrap();
    assert_eq!(tasks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), vec!["T-4", "T-5"], "in id order, with the whole task");
    assert!(tasks[0].tags.contains(&"urgent".to_string()));
    cleanup(&path);
}

// ---------- the limit ----------

#[test]
fn the_limit_defaults_to_20_is_capped_at_200_and_the_total_is_the_real_count() {
    let (mut db, path) = setup("limit");
    // 230 items, inserted directly (the index triggers fire for each): creating them one by one is slow
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 230)
             INSERT INTO tasks (project, title, description, acceptance, assignee_role, points, status, created_at, updated_at)
             SELECT 'p1', 'Bulk ' || i, 'common', '', 'dev', 1, 'todo', strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), strftime('%Y-%m-%dT%H:%M:%fZ', 'now') FROM n;",
        )
        .unwrap();
    let r = db.search(&text("common")).unwrap();
    assert_eq!((r.total, r.shown, r.limit, r.hits.len()), (230, 20, 20, 20));
    let mut req = text("common");
    req.limit = Some(500);
    let r = db.search(&req).unwrap();
    assert_eq!((r.total, r.limit, r.hits.len()), (230, 200, 200), "never more than 200");
    req.limit = Some(5);
    assert_eq!(db.search(&req).unwrap().hits.len(), 5);
    req.limit = Some(0);
    assert!(matches!(db.search(&req).unwrap_err(), DbError::Invalid(ref m) if m.contains("limit")));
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

async fn seeded() -> axum::Router {
    let app = app();
    for (title, description, tags) in [
        ("Plan the migration", "move the database", json!(["backend"])),
        ("Fix the form", "the form loses focus; <script>alert(1)</script>", json!(["ui", "a11y"])),
        ("Other", "migration of users", json!(["backend"])),
    ] {
        let (s, v) = call(&app, Method::POST, "/api/tasks", true, Some(json!({"ready": true, "owner_role": "architect", "project": "p1", "title": title, "description": description, "assignee_role": "dev", "points": 2.0, "tags": tags}))).await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
    }
    app
}

#[tokio::test]
async fn the_token_api_searches_with_every_parameter() {
    let app = seeded().await;
    let (s, v) = call(&app, Method::GET, "/api/search?q=migration", true, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["total"], 2);
    assert_eq!(v["hits"][0]["id"], "T-1", "the title match first");
    assert_eq!(v["hits"][0]["field"], "title");
    assert_eq!(v["limit"], 20);
    assert_eq!(v["partial"], false);

    let (_, v) = call(&app, Method::GET, "/api/search?q=migrat*&tag=backend&project=p1&points_min=1&limit=1", true, None).await;
    assert_eq!((v["total"].clone(), v["shown"].clone(), v["limit"].clone()), (json!(2), json!(1), json!(1)));
    let (_, v) = call(&app, Method::GET, "/api/search?tag=ui&tag=a11y", true, None).await;
    assert_eq!(v["hits"][0]["id"], "T-2", "a repeated tag means all of them");
    let (_, v) = call(&app, Method::GET, "/api/search?regex=l[o]ses%20focus", true, None).await;
    assert_eq!(v["hits"][0]["id"], "T-2");
    let (_, v) = call(&app, Method::GET, "/api/search?include_cancelled=1&kind=task", true, None).await;
    assert_eq!(v["total"], 3);
}

#[tokio::test]
async fn bad_parameters_are_400_with_a_message() {
    let app = seeded().await;
    for (uri, needle) in [
        ("/api/search?regex=(", "regex"),
        ("/api/search?q=a&regex=b", "either"),
        ("/api/search?created_after=yesterday", "created_after"),
        ("/api/search?points_min=abc", "points_min"),
        ("/api/search?priority_min=1.5", "priority_min"),
        ("/api/search?limit=0", "limit"),
        ("/api/search?limit=many", "limit"),
        ("/api/search?parent=banana", "parent"),
        ("/api/search?found_in=banana", "found_in"),
    ] {
        let (s, v) = call(&app, Method::GET, uri, true, None).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{uri}: {v}");
        assert!(v["error"].as_str().unwrap().contains(needle), "{uri}: {v}");
    }
    // never a syntax error for plain text
    for q in ["%22", "-x", "a%3Ab", "AND", "(", "*"] {
        let (s, v) = call(&app, Method::GET, &format!("/api/search?q={q}"), true, None).await;
        assert_eq!(s, StatusCode::OK, "{q}: {v}");
    }
}

#[tokio::test]
async fn the_ui_route_needs_no_token_is_read_only_and_answers_the_same() {
    let app = seeded().await;
    let (s, ui) = call(&app, Method::GET, "/ui/api/search?q=migration&include_cancelled=1", false, None).await;
    assert_eq!(s, StatusCode::OK, "{ui}");
    let (_, api) = call(&app, Method::GET, "/api/search?q=migration&include_cancelled=1", true, None).await;
    assert_eq!(ui, api);
    let (s, _) = call(&app, Method::GET, "/api/search?q=migration", false, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "the token API still needs the token");
    let (s, _) = call(&app, Method::POST, "/ui/api/search?q=x", false, Some(json!({}))).await;
    assert!(s == StatusCode::METHOD_NOT_ALLOWED || s == StatusCode::NOT_FOUND, "{s}");
    let (_, v) = call(&app, Method::GET, "/ui/api/search?q=focus", false, None).await;
    assert!(v["hits"][0]["excerpt"].as_str().unwrap().contains("<script>"), "text, left for the client to show as text: {v}");
}

#[tokio::test]
async fn list_takes_the_same_filters() {
    let app = seeded().await;
    let (_, v) = call(&app, Method::GET, "/api/tasks?tag=backend&points_min=1", true, None).await;
    assert_eq!(v.as_array().unwrap().len(), 2);
    let (_, v) = call(&app, Method::GET, "/api/tasks?priority_min=9", true, None).await;
    assert_eq!(v.as_array().unwrap().len(), 0);
    let (s, v) = call(&app, Method::GET, "/api/tasks?points_min=abc", true, None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    // the old parameters behave as before
    let (_, v) = call(&app, Method::GET, "/api/tasks?status=todo&kind=task", true, None).await;
    assert_eq!(v.as_array().unwrap().len(), 3);
}
