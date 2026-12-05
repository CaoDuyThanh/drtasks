//! `GET /ui/api/dashboard`: every section for a seeded database, the `project` and `days` options,
//! the per-day series that adds up to the totals, unknown costs counted and never shown as 0, and
//! the change stream announcing the changes the dashboard reads.


use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use drtasks_server::app::{router, AppState};
use drtasks_server::db::{Db, RegisterOptions};
use drtasks_types::{NewTask, UsageReport};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

const TOKEN: &str = "test-token";

fn state() -> AppState {
    let db = Db::open(":memory:").unwrap();
    AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent-prompts-dir"), Duration::from_millis(100))
}

fn item(project: &str, title: &str) -> NewTask {
    NewTask {
        ready: true,
        owner_role: Some("architect".into()),
        project: project.into(),
        title: title.into(),
        assignee_role: "dev".into(),
        points: Some(1.0),
        reviewer_role: Some("reviewer".into()),
        ..Default::default()
    }
}

fn u(output: i64, input: i64, cache_write: i64, cache_read: i64) -> UsageReport {
    UsageReport {
        output: Some(output),
        input: Some(input),
        cache_write: Some(cache_write),
        cache_read: Some(cache_read),
        model: Some("claude-test-1".into()),
    }
}

/// The seeded database (through the database API, the same calls the routes make):
///
/// - T-1 done by dev-1 (known counts: 100 output, 10 input, 50 cache write, 1000 cache read),
/// - T-2 in progress with dev-1 and no counts reported (unknown),
/// - T-3 in review, known counts, dev-2 completed it,
/// - T-4 todo and blocked by T-2,
/// - T-5 in backlog (created without `ready`),
/// - T-6 done in project p2 by dev-9,
/// - T-7 cancelled.
fn seeded() -> AppState {
    let state = state();
    {
        let mut db = state.db.lock().unwrap();
        for (name, project, role) in [("dev-1", "p1", "dev"), ("dev-2", "p1", "dev"), ("rev-1", "p1", "reviewer"), ("dev-9", "p2", "dev")] {
            db.register(Some(name), project, role).unwrap();
        }
        // T-1: picked, counted, completed and approved
        db.create_task(item("p1", "First")).unwrap();
        db.claim_for("dev-1").unwrap();
        db.start("T-1", "dev-1", "master", "/w").unwrap();
        db.segment_start("T-1", "dev-1", &u(0, 0, 0, 0)).unwrap();
        db.segment_update("T-1", "dev-1", &u(100, 10, 50, 1000)).unwrap();
        db.complete("T-1", "dev-1", "done").unwrap();
        db.approve_as("T-1", None, None).unwrap();
        // T-2: picked with no counts ever reported
        db.create_task(item("p1", "Second")).unwrap();
        db.claim_for("dev-1").unwrap();
        db.start("T-2", "dev-1", "master", "/w").unwrap();
        // T-3: counted, completed, waiting for review
        db.create_task(item("p1", "Third")).unwrap();
        db.claim_for("dev-2").unwrap();
        db.start("T-3", "dev-2", "master", "/w").unwrap();
        db.segment_start("T-3", "dev-2", &u(0, 0, 0, 0)).unwrap();
        db.segment_update("T-3", "dev-2", &u(40, 4, 8, 400)).unwrap();
        db.complete("T-3", "dev-2", "done").unwrap();
        // T-4: depends on T-2, which is not done
        db.create_task(item("p1", "Fourth")).unwrap();
        db.update_deps("T-4", &["T-2".to_string()], &[]).unwrap();
        // T-5: in backlog
        db.create_task(NewTask { ready: false, ..item("p1", "Fifth") }).unwrap();
        // T-6: the other project, done with known counts
        db.create_task(item("p2", "Other project")).unwrap();
        db.claim_for("dev-9").unwrap();
        db.start("T-6", "dev-9", "master", "/w").unwrap();
        db.segment_start("T-6", "dev-9", &u(0, 0, 0, 0)).unwrap();
        db.segment_update("T-6", "dev-9", &u(7, 1, 2, 3)).unwrap();
        db.complete("T-6", "dev-9", "done").unwrap();
        db.approve_as("T-6", None, None).unwrap();
        // T-7: cancelled, counted nowhere
        db.create_task(item("p1", "Dropped")).unwrap();
        db.cancel("T-7", None, "not needed").unwrap();
    }
    state
}

fn app(state: &AppState) -> Router {
    router(state.clone())
}

async fn get_json(app: &Router, uri: &str) -> (StatusCode, Value) {
    let req = Request::builder().method(Method::GET).uri(uri).body(Body::empty()).unwrap();
    let resp = crate::common::within(app.clone().oneshot(req)).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn post_json(app: &Router, uri: &str, body: Value) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = crate::common::within(app.clone().oneshot(req)).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn count(v: &Value, key: &str) -> i64 {
    v[key].as_i64().unwrap_or_else(|| panic!("{key} is not a number: {v}"))
}

// ---------- every section, and the options ----------

#[tokio::test]
async fn the_dashboard_has_every_section_for_a_seeded_database() {
    let app = app(&seeded());
    let (status, d) = get_json(&app, "/ui/api/dashboard").await;
    assert_eq!(status, StatusCode::OK, "{d}");
    for key in ["status_counts", "attention", "agents", "activity", "tokens", "from", "to", "days", "generated_at", "project"] {
        assert!(d.get(key).is_some(), "{key} is missing: {d}");
    }

    // status counts: the six statuses; the cancelled item is left out
    let c = &d["status_counts"];
    assert_eq!(
        (count(c, "backlog"), count(c, "todo"), count(c, "blocked"), count(c, "in_progress"), count(c, "in_review"), count(c, "done")),
        (1, 0, 1, 1, 1, 2),
        "{c}"
    );
    assert!(c.get("cancelled").is_none(), "{c}");

    // needs attention: the review waiting, the blocked item, nothing stalled, nothing limited
    let a = &d["attention"];
    assert_eq!(a["reviews_waiting"].as_array().unwrap().len(), 1, "{a}");
    assert_eq!(a["reviews_waiting"][0]["id"], "T-3");
    assert!(a["reviews_waiting"][0]["age_secs"].is_i64(), "{a}");
    assert_eq!(a["blocked"][0]["id"], "T-4");
    assert_eq!(a["blocked"][0]["blocked_by"], json!(["T-2"]));
    assert!(a["stalled"].as_array().unwrap().is_empty(), "{a}");
    assert!(a["limited"].as_array().unwrap().is_empty(), "{a}");

    // agents: dev-1 holds T-2 (busy), the others hold nothing and are not connected
    let agents = d["agents"].as_array().unwrap();
    let state_of = |name: &str| agents.iter().find(|x| x["name"] == name).unwrap()["state"].as_str().unwrap().to_string();
    assert_eq!(state_of("dev-1"), "busy");
    assert_eq!(state_of("dev-2"), "offline");
    assert_eq!(state_of("rev-1"), "offline");
    let dev1 = agents.iter().find(|x| x["name"] == "dev-1").unwrap();
    assert_eq!(dev1["holds"][0]["id"], "T-2", "{dev1}");

    // recent activity: the last ten history events, newest first, with the title of the item
    let activity = d["activity"].as_array().unwrap();
    assert!(!activity.is_empty() && activity.len() <= 10, "{d}");
    assert!(activity[0]["title"].is_string() && activity[0]["at"].is_string(), "{d}");

    // tokens: the totals of the done and the in-review items with known counts
    let t = &d["tokens"];
    assert_eq!(t["totals"]["work"]["output"], 100 + 40 + 7, "T-1, T-3 and T-6: {t}");
    assert_eq!(t["totals"]["work"]["cache_read"], 1000 + 400 + 3, "{t}");
    assert_eq!(t["without_cost"], 1, "T-2 has no counts: {t}");
    assert_eq!(t["top"][0]["id"], "T-1", "{t}");
    assert_eq!(t["series"].as_array().unwrap().len(), 7, "{t}");
}

#[tokio::test]
async fn days_and_project_are_honoured() {
    let app = app(&seeded());

    // a longer range has one entry per day, the last one today
    let (_, d30) = get_json(&app, "/ui/api/dashboard?days=30").await;
    let series = d30["tokens"]["series"].as_array().unwrap();
    assert_eq!(series.len(), 30);
    assert_eq!(series.last().unwrap()["date"], d30["to"]);
    assert_eq!(series[0]["date"], d30["from"]);
    let (_, d90) = get_json(&app, "/ui/api/dashboard?days=90").await;
    assert_eq!(d90["tokens"]["series"].as_array().unwrap().len(), 90);
    assert_eq!(d90["days"], 90);

    // any other range is refused with a message
    let (status, body) = get_json(&app, "/ui/api/dashboard?days=12").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body["error"].as_str().unwrap_or("").contains("7, 30 or 90") || body.to_string().contains("7, 30 or 90"), "{body}");

    // one project: only its items, its sessions and its events
    let (_, p2) = get_json(&app, "/ui/api/dashboard?project=p2").await;
    assert_eq!(p2["project"], "p2");
    assert_eq!(count(&p2["status_counts"], "done"), 1, "{p2}");
    assert_eq!(count(&p2["status_counts"], "in_review"), 0, "{p2}");
    assert_eq!(count(&p2["status_counts"], "backlog"), 0, "{p2}");
    let names: Vec<&str> = p2["agents"].as_array().unwrap().iter().map(|a| a["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["dev-9"]);
    assert!(p2["activity"].as_array().unwrap().iter().all(|e| e["task"] == "T-6"), "{p2}");
    assert_eq!(p2["tokens"]["totals"]["work"]["output"], 7, "{p2}");

    // an empty project filter is all projects
    let (_, all) = get_json(&app, "/ui/api/dashboard?project=").await;
    assert!(all["project"].is_null());
    assert_eq!(count(&all["status_counts"], "done"), 2);
}

// ---------- the series adds up; unknown costs are counted, not zeroed ----------

#[tokio::test]
async fn the_per_day_series_sums_to_the_totals_and_unknown_costs_are_counted_not_zeroed() {
    let app = app(&seeded());
    let (_, d) = get_json(&app, "/ui/api/dashboard?days=7").await;
    let t = &d["tokens"];
    let series = t["series"].as_array().unwrap();
    for kind in ["output", "input", "cache_write", "cache_read", "billable"] {
        let work: i64 = series.iter().map(|day| day["work"][kind].as_i64().unwrap()).sum();
        let review: i64 = series.iter().map(|day| day["review"][kind].as_i64().unwrap()).sum();
        assert_eq!(work, t["totals"]["work"][kind].as_i64().unwrap(), "work {kind}");
        assert_eq!(review, t["totals"]["review"][kind].as_i64().unwrap(), "review {kind}");
    }
    let completed: i64 = series.iter().map(|day| day["completed"].as_i64().unwrap()).sum();
    assert_eq!(completed, count(&t["totals"], "completed"));
    assert_eq!(completed, 2, "T-1 and T-6 are done; T-3 is still in review");

    // the item with unknown counts is left out of every sum, and is not a zero anywhere
    assert_eq!(t["without_cost"], 1);
    let top: Vec<&str> = t["top"].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap()).collect();
    assert!(!top.contains(&"T-2"), "{t}");
    assert_eq!(t["totals"]["work"]["billable"], 100 + 10 + 50 + 40 + 4 + 8 + 7 + 1 + 2, "{t}");
    // the day's average of a completed task with known counts is its billable tokens, never 0 for unknown
    let today = series.last().unwrap();
    assert_eq!(today["completed"], 2);
    assert_eq!(today["avg_billable_per_completed"], (160 + 10 + 1) / 2, "T-1 = 160 and T-6 = 10, rounded: {today}");
}

#[tokio::test]
async fn a_range_with_no_work_shows_zero_work_and_null_averages() {
    let state = state();
    let app = app(&state);
    let (status, d) = get_json(&app, "/ui/api/dashboard").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(d["tokens"]["totals"]["completed"], 0);
    assert_eq!(d["tokens"]["without_cost"], 0);
    assert!(d["tokens"]["top"].as_array().unwrap().is_empty());
    assert!(d["tokens"]["series"].as_array().unwrap().iter().all(|day| day["avg_billable_per_completed"].is_null()));
}

// ---------- the change stream ----------

#[tokio::test]
async fn a_change_moves_the_version_the_stream_sends_and_the_dashboard_shows_it() {
    let state = seeded();
    let app = app(&state);
    let (_, before) = get_json(&app, "/ui/api/dashboard").await;
    let version_before = *state.changes.borrow();

    // a listener on the change stream: the `hello` first, then a `change` for the next write
    let resp = crate::common::within(app.clone().oneshot(Request::builder().uri("/ui/events").body(Body::empty()).unwrap()))
        .await
        .unwrap();
    let mut stream = resp.into_body().into_data_stream();
    let mut seen = String::new();
    let (status, created) = post_json(&app, "/api/tasks", json!({"ready": false, "owner_role": "architect", "project": "p1", "title": "Sixth", "assignee_role": "dev"})).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert!(*state.changes.borrow() > version_before, "the write moved the version");
    tokio::time::timeout(Duration::from_secs(5), async {
        while !seen.contains("event: change") {
            let chunk = stream.next().await.expect("the stream ended").expect("stream error");
            seen.push_str(std::str::from_utf8(&chunk).unwrap());
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no change event after the write; got {seen:?}"));

    // the page refetches and sees the new item in backlog
    let (_, after) = get_json(&app, "/ui/api/dashboard").await;
    assert_eq!(count(&after["status_counts"], "backlog"), count(&before["status_counts"], "backlog") + 1);
}

#[tokio::test]
async fn the_dashboard_is_read_only_and_needs_no_token() {
    let app = app(&seeded());
    let req = Request::builder().method(Method::POST).uri("/ui/api/dashboard").body(Body::empty()).unwrap();
    let resp = crate::common::within(app.clone().oneshot(req)).await.unwrap();
    assert_ne!(resp.status(), StatusCode::OK, "no write route here");
    let (status, _) = get_json(&app, "/ui/api/dashboard").await;
    assert_eq!(status, StatusCode::OK, "no token needed");
}

#[tokio::test]
async fn a_stalled_item_counts_as_in_progress_and_its_holder_shows_stalled_and_a_limited_agent_limited() {
    let state = state();
    {
        let mut db = state.db.lock().unwrap();
        let key = |k: &str| RegisterOptions { session_key: Some(k.into()), ..Default::default() };
        db.register_with(Some("dev-1"), "p1", "dev", &key("key-dev-1")).unwrap();
        db.register_with(Some("dev-3"), "p1", "dev", &key("key-dev-3")).unwrap();
        db.create_task(item("p1", "Long job")).unwrap();
        db.claim_for("dev-1").unwrap();
        db.start("T-1", "dev-1", "master", "/w").unwrap();
        // dev-1 does not answer the server's ping: the ping, then the timeout (the defaults: 3600 s, 600 s)
        db.clock().advance(3601.0);
        assert_eq!(db.send_due_pings().unwrap().len(), 1);
        db.clock().advance(603.0);
        assert_eq!(db.get_task("T-1").unwrap().0.status, "stalled");
        // dev-3 reached its usage limit
        db.report_limit("key-dev-3", Some("2100-01-01T00:00:00.000Z")).unwrap();
    }
    let app = app(&state);
    let (_, d) = get_json(&app, "/ui/api/dashboard").await;
    assert_eq!(count(&d["status_counts"], "in_progress"), 1, "a stalled item is still in progress: {d}");
    assert_eq!(d["attention"]["stalled"][0]["id"], "T-1", "{d}");
    assert_eq!(d["attention"]["stalled"][0]["holder"], "dev-1", "{d}");
    let agents = d["agents"].as_array().unwrap();
    let state_of = |name: &str| agents.iter().find(|x| x["name"] == name).unwrap()["state"].as_str().unwrap().to_string();
    assert_eq!(state_of("dev-1"), "stalled");
    assert_eq!(state_of("dev-3"), "limited");
    assert!(agents.iter().find(|x| x["name"] == "dev-3").unwrap()["limited_until"].is_string(), "{d}");
}
