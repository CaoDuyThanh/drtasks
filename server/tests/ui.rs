//! The web UI platform: token-free read-only JSON under `/ui/api`, the change stream under
//! `/ui/events`, and static serving of the built UI with an SPA fallback.

mod common;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use drtasks_server::app::{router, AppState};
use drtasks_server::db::Db;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tower::ServiceExt;

const TOKEN: &str = "test-token";

fn state_with_ui(ui_dir: &Path) -> AppState {
    let db = Db::open(":memory:").unwrap();
    let mut state = AppState::new(
        db,
        TOKEN.to_string(),
        PathBuf::from("/nonexistent-prompts-dir"),
        Duration::from_millis(100),
    );
    state.ui_dir = ui_dir.to_path_buf();
    state
}

fn app() -> Router {
    router(state_with_ui(Path::new("/nonexistent-ui-dir")))
}

/// A fresh directory with a tiny built UI: `index.html` and one hashed asset.
fn built_ui(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("drtasks-ui-test-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    std::fs::write(dir.join("index.html"), "<!doctype html><title>drtasks ui</title>").unwrap();
    std::fs::write(dir.join("assets/app-abc123.js"), "console.log('hi')").unwrap();
    std::fs::write(dir.join("assets/app-abc123.css"), "body{}").unwrap();
    std::fs::write(dir.join("favicon.svg"), "<svg xmlns='http://www.w3.org/2000/svg'/>").unwrap();
    dir
}

async fn send(app: &Router, method: Method, uri: &str, token: Option<&str>, body: Option<Value>) -> Response {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        req = req.header("authorization", format!("Bearer {t}"));
    }
    let body = match body {
        Some(v) => {
            req = req.header("content-type", "application/json");
            Body::from(serde_json::to_vec(&v).unwrap())
        }
        None => Body::empty(),
    };
    common::within(app.clone().oneshot(req.body(body).unwrap())).await.unwrap()
}

async fn text_of(resp: Response) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn json_of(app: &Router, method: Method, uri: &str, token: Option<&str>, body: Option<Value>) -> (StatusCode, Value) {
    let resp = send(app, method, uri, token, body).await;
    let status = resp.status();
    let text = text_of(resp).await;
    (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

async fn api_get(app: &Router, uri: &str) -> (StatusCode, Value) {
    json_of(app, Method::GET, uri, Some(TOKEN), None).await
}

async fn ui_get(app: &Router, uri: &str) -> (StatusCode, Value) {
    json_of(app, Method::GET, uri, None, None).await
}

#[tokio::test]
async fn dashboard_sessions_api_carries_stable_id_and_readable_name() {
    let mut db = Db::open(":memory:").unwrap();
    let session = db.register(Some("dev-live"), "p1", "dev").unwrap();
    let app = router(AppState::new(db, TOKEN.into(), PathBuf::from("/nonexistent"), Duration::from_millis(100)));

    let (api_status, api) = api_get(&app, "/api/sessions").await;
    let (ui_status, ui) = ui_get(&app, "/ui/api/sessions").await;
    assert_eq!(api_status, StatusCode::OK);
    assert_eq!(ui_status, StatusCode::OK);
    for payload in [api, ui] {
        let row = payload.as_array().unwrap().iter().find(|row| row["name"] == "dev-live").unwrap();
        assert_eq!(row["id"], session.id);
        assert_eq!(row["name"], "dev-live");
    }
}

async fn api_post(app: &Router, uri: &str, body: Value) -> (StatusCode, Value) {
    json_of(app, Method::POST, uri, Some(TOKEN), Some(body)).await
}

async fn create(app: &Router, project: &str, title: &str, points: Option<f64>, tags: &[&str]) -> Value {
    let (s, v) = api_post(
        app,
        "/api/tasks",
        json!({"ready": true, "owner_role": "architect", "project": project, "title": title, "description": "d", "acceptance": "a",
               "assignee_role": "dev", "points": points, "tags": tags}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    v
}

/// Seed: two projects, a few tasks in different states, a session, tags.
async fn seeded() -> Router {
    let app = app();
    api_post(&app, "/api/register", json!({"name": "dev-1", "project": "p1", "role": "dev"})).await;
    create(&app, "p1", "one", Some(3.0), &["ui", "backend"]).await;
    create(&app, "p1", "two", Some(2.0), &["ui"]).await;
    create(&app, "p1", "three", None, &[]).await;
    create(&app, "p2", "other project", Some(5.0), &[]).await;
    // T-1 (the oldest) goes through the whole flow and is done
    let (s, v) = json_of(&app, Method::GET, "/api/wait?name=dev-1", Some(TOKEN), None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["task"]["id"], "T-1", "{v}");
    api_post(&app, "/api/tasks/T-1/start", json!({"name": "dev-1", "branch": "b", "folder": "f"})).await;
    api_post(&app, "/api/tasks/T-1/complete", json!({"name": "dev-1", "feedback": "ok"})).await;
    api_post(&app, "/api/tasks/T-2/assign", json!({"agent": "dev-1"})).await;
    let (s, v) = api_post(&app, "/api/tasks/T-1/approve", json!({"comment": "good"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    app
}

// ---------- read-only JSON ----------

#[tokio::test]
async fn ui_api_returns_the_same_data_as_api_without_a_token() {
    let app = seeded().await;
    for uri in [
        "/tasks",
        "/tasks?project=p1",
        "/tasks?status=done",
        "/tasks?kind=task&project=p2",
        "/tasks?tag=ui",
        "/tasks?tag=ui&tag=backend",
        "/tasks?agent=dev-1",
        "/tasks/T-1",
        "/tasks/T-2",
        "/sessions",
        "/tags",
    ] {
        let (sa, a) = api_get(&app, &format!("/api{uri}")).await;
        let (su, u) = ui_get(&app, &format!("/ui/api{uri}")).await;
        assert_eq!(sa, StatusCode::OK, "{uri}: {a}");
        assert_eq!(su, StatusCode::OK, "{uri}: {u}");
        assert_eq!(a, u, "{uri}");
    }
    // the filters really filter
    let (_, v) = ui_get(&app, "/ui/api/tasks?tag=ui&tag=backend").await;
    assert_eq!(v.as_array().unwrap().len(), 1);
    let (_, v) = ui_get(&app, "/ui/api/tasks?status=done").await;
    assert_eq!(v.as_array().unwrap()[0]["id"], "T-1");
    let (_, v) = ui_get(&app, "/ui/api/tasks?agent=dev-1").await;
    assert_eq!(v.as_array().unwrap().len(), 1);
    assert_eq!(v[0]["id"], "T-2");
    // the show answer carries task, events and children
    let (_, v) = ui_get(&app, "/ui/api/tasks/T-1").await;
    assert_eq!(v["task"]["id"], "T-1");
    assert!(v["events"].as_array().unwrap().len() >= 3);
    assert!(v["children"].as_array().unwrap().is_empty());
    let (s, _) = ui_get(&app, "/ui/api/tasks/T-999").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn overview_sums_work_items_and_counts_by_status() {
    let app = seeded().await;
    // a container does not count: only task and bug do
    api_post(&app, "/api/tasks", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "epic", "kind": "epic"})).await;

    let (s, v) = ui_get(&app, "/ui/api/overview").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["projects"], json!(["p1", "p2"]));
    // T-1 3 pts done, T-2 2 pts todo, T-3 no points todo, T-4 5 pts todo
    assert_eq!(v["totals"], json!({"done_points": 3.0, "total_points": 10.0, "unpointed": 1}));
    assert_eq!(v["by_status"], json!({"todo": 3, "done": 1}));

    let (_, v) = ui_get(&app, "/ui/api/overview?project=p1").await;
    assert_eq!(v["projects"], json!(["p1", "p2"]), "the project list is not narrowed by the filter");
    assert_eq!(v["totals"], json!({"done_points": 3.0, "total_points": 5.0, "unpointed": 1}));
    assert_eq!(v["by_status"], json!({"todo": 2, "done": 1}));

    let (_, v) = ui_get(&app, "/ui/api/overview?project=nope").await;
    assert_eq!(v["totals"], json!({"done_points": 0.0, "total_points": 0.0, "unpointed": 0}));
    assert_eq!(v["by_status"], json!({}));
}

#[tokio::test]
async fn the_review_rounds_route_is_gone_because_the_tasks_carry_review_rounds() {
    let app = app();
    api_post(&app, "/api/register", json!({"name": "dev-1", "project": "p1", "role": "dev"})).await;
    create(&app, "p1", "sent back", Some(1.0), &[]).await;
    json_of(&app, Method::GET, "/api/wait?name=dev-1", Some(TOKEN), None).await;
    api_post(&app, "/api/tasks/T-1/start", json!({"name": "dev-1", "branch": "b", "folder": "f"})).await;
    api_post(&app, "/api/tasks/T-1/complete", json!({"name": "dev-1", "feedback": "x"})).await;
    api_post(&app, "/api/tasks/T-1/reject", json!({"comment": "again"})).await;

    // the number is in the task JSON, so there is no separate route for it any more
    let (s, v) = ui_get(&app, "/ui/api/tasks/T-1").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["task"]["review_rounds"], 1);
    let (s, _) = ui_get(&app, "/ui/api/review-rounds").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn held_since_tells_when_the_holder_started_each_item_it_works() {
    let app = app();
    api_post(&app, "/api/register", json!({"name": "dev-1", "project": "p1", "role": "dev"})).await;
    create(&app, "p1", "first", Some(1.0), &[]).await;
    create(&app, "p1", "second", Some(1.0), &[]).await;

    let (s, v) = ui_get(&app, "/ui/api/held-since").await;
    assert_eq!((s, &v), (StatusCode::OK, &json!({})), "nothing is held yet");

    // handed out but not started: the person has not confirmed yet, so not "working since"
    json_of(&app, Method::GET, "/api/wait?name=dev-1", Some(TOKEN), None).await;
    let (_, v) = ui_get(&app, "/ui/api/held-since").await;
    assert_eq!(v, json!({}));

    api_post(&app, "/api/tasks/T-1/start", json!({"name": "dev-1", "branch": "b", "folder": "f"})).await;
    let (_, v) = ui_get(&app, "/ui/api/held-since").await;
    let started = v["T-1"].as_str().expect("T-1 is held since its start").to_string();
    assert_eq!(v.as_object().unwrap().len(), 1);
    // the time is the one of the `started` event
    let (_, detail) = ui_get(&app, "/ui/api/tasks/T-1").await;
    let event_at = detail["events"].as_array().unwrap().iter().rev().find(|e| e["kind"] == "started").unwrap()["at"].clone();
    assert_eq!(started, event_at.as_str().unwrap());

    // finished work is not held any more
    api_post(&app, "/api/tasks/T-1/complete", json!({"name": "dev-1", "feedback": "x"})).await;
    let (_, v) = ui_get(&app, "/ui/api/held-since").await;
    assert_eq!(v, json!({}));
}

#[tokio::test]
async fn pings_tells_when_a_stalled_item_was_pinged_and_forgets_it_when_the_agent_answers() {
    let state = state_with_ui(Path::new("/nonexistent-ui-dir"));
    let app = router(state.clone());
    let advance = |secs: f64| state.db.lock().unwrap().clock().advance(secs);
    api_post(&app, "/api/register", json!({"name": "dev-1", "project": "p1", "role": "dev"})).await;
    create(&app, "p1", "quiet", Some(1.0), &[]).await;
    create(&app, "p1", "chatty", Some(1.0), &[]).await;

    json_of(&app, Method::GET, "/api/wait?name=dev-1", Some(TOKEN), None).await;
    api_post(&app, "/api/tasks/T-1/start", json!({"name": "dev-1", "branch": "b", "folder": "f"})).await;

    let (s, v) = ui_get(&app, "/ui/api/pings").await;
    assert_eq!((s, &v), (StatusCode::OK, &json!({})), "nothing is stalled yet");

    // an hour of silence: the server pings; ten more minutes without an answer: stalled
    advance(3601.0);
    assert_eq!(state.ping_tick(), 1);
    let (_, v) = ui_get(&app, "/ui/api/pings").await;
    assert_eq!(v, json!({}), "a ping is not stalled yet");
    advance(601.0);
    let (_, tasks) = ui_get(&app, "/ui/api/tasks").await;
    assert_eq!(tasks[0]["status"], "stalled", "{tasks}");

    let (_, v) = ui_get(&app, "/ui/api/pings").await;
    let pinged = v["T-1"].as_str().expect("the stalled item says when it was pinged").to_string();
    assert_eq!(v.as_object().unwrap().len(), 1);
    // it is the time of the `ping` event
    let (_, detail) = ui_get(&app, "/ui/api/tasks/T-1").await;
    let event_at = detail["events"].as_array().unwrap().iter().find(|e| e["kind"] == "ping").unwrap()["at"].clone();
    assert_eq!(pinged, event_at.as_str().unwrap());

    // a later ping of the same silence does not move it: the stalled time counts from the first
    advance(3601.0);
    state.ping_tick();
    let (_, v) = ui_get(&app, "/ui/api/pings").await;
    assert_eq!(v["T-1"].as_str().unwrap(), pinged);

    // any answer of the agent clears it at once
    let (s, _) = api_post(&app, "/api/tasks/T-1/progress", json!({"name": "dev-1", "note": "still here"})).await;
    assert_eq!(s, StatusCode::OK);
    let (_, v) = ui_get(&app, "/ui/api/pings").await;
    assert_eq!(v, json!({}));
}

#[tokio::test]
async fn ui_api_has_no_write_route() {
    let app = seeded().await;
    let paths = [
        "/ui/api/tasks",
        "/ui/api/tasks/T-1",
        "/ui/api/tasks/T-1/start",
        "/ui/api/tasks/T-1/approve",
        "/ui/api/tasks/T-1/tags",
        "/ui/api/tasks/T-1/cancel",
        "/ui/api/tasks/T-1/note",
        "/ui/api/search",
        "/ui/api/register",
        "/ui/api/sessions",
        "/ui/api/tags",
        "/ui/api/overview",
        "/ui/api/held-since",
        "/ui/api/pings",
        "/ui/api/does-not-exist",
        "/ui/events",
    ];
    for path in paths {
        for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
            for token in [None, Some(TOKEN)] {
                let resp = send(&app, method.clone(), path, token, Some(json!({"title": "x"}))).await;
                let status = resp.status();
                assert!(
                    status == StatusCode::NOT_FOUND || status == StatusCode::METHOD_NOT_ALLOWED,
                    "{method} {path} (token: {}) gave {status}",
                    token.is_some()
                );
            }
        }
    }
    // nothing was written
    let (_, v) = api_get(&app, "/api/tasks").await;
    assert_eq!(v.as_array().unwrap().len(), 4);
}

#[tokio::test]
async fn every_api_route_still_requires_the_token() {
    let app = seeded().await;
    let routes: [(Method, &str); 23] = [
        (Method::POST, "/api/register"),
        (Method::GET, "/api/wait?name=dev-1"),
        (Method::GET, "/api/hold?name=dev-1&task=T-1"),
        (Method::POST, "/api/tasks"),
        (Method::GET, "/api/tasks"),
        (Method::GET, "/api/tasks/T-1"),
        (Method::POST, "/api/tasks/T-1/start"),
        (Method::POST, "/api/tasks/T-1/complete"),
        (Method::POST, "/api/tasks/T-1/release"),
        (Method::POST, "/api/tasks/T-1/approve"),
        (Method::POST, "/api/tasks/T-1/reject"),
        (Method::POST, "/api/tasks/T-1/tags"),
        (Method::POST, "/api/tasks/T-1/assign"),
        (Method::POST, "/api/tasks/T-1/deps"),
        (Method::POST, "/api/tasks/T-1/review-start"),
        (Method::POST, "/api/tasks/T-1/release-review"),
        (Method::GET, "/api/tags"),
        (Method::GET, "/api/sessions"),
        (Method::GET, "/api/tasks?project=p1"),
        (Method::GET, "/api/tasks/T-2"),
        (Method::GET, "/api/search?q=x"),
        (Method::POST, "/api/tasks/T-1/cancel"),
        (Method::POST, "/api/tasks/T-1/note"),
    ];
    for (method, uri) in routes {
        for token in [None, Some("wrong")] {
            let (s, _) = json_of(&app, method.clone(), uri, token, Some(json!({}))).await;
            assert_eq!(s, StatusCode::UNAUTHORIZED, "{method} {uri} with token {token:?}");
        }
    }
    // and the token still works
    let (s, _) = api_get(&app, "/api/tasks").await;
    assert_eq!(s, StatusCode::OK);
}

// ---------- change stream ----------

/// Read from the stream until `needle` shows up (the chunks may be split or merged).
async fn read_until<S>(stream: &mut S, seen: &mut String, needle: &str)
where
    S: futures_util::Stream<Item = Result<axum::body::Bytes, axum::Error>> + Unpin,
{
    let fut = async {
        while !seen.contains(needle) {
            let chunk = stream.next().await.expect("the stream ended").expect("stream error");
            seen.push_str(std::str::from_utf8(&chunk).unwrap());
        }
    };
    tokio::time::timeout(Duration::from_secs(5), fut)
        .await
        .unwrap_or_else(|_| panic!("no {needle:?} within 5 s; got: {seen:?}"));
}

#[tokio::test]
async fn events_send_hello_then_change_after_create_and_approve() {
    let app = app();
    let resp = send(&app, Method::GET, "/ui/events", None, None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let ct = resp.headers()[header::CONTENT_TYPE].to_str().unwrap().to_string();
    assert!(ct.starts_with("text/event-stream"), "{ct}");
    assert_eq!(resp.headers()[header::CACHE_CONTROL], "no-cache");
    let mut stream = resp.into_body().into_data_stream();
    let mut seen = String::new();
    read_until(&mut stream, &mut seen, "event: hello\ndata: 0\n\n").await;
    assert!(!seen.contains("event: change"), "no change before anything happened: {seen:?}");

    api_post(&app, "/api/register", json!({"name": "dev-1", "project": "p1", "role": "dev"})).await;
    let created = create(&app, "p1", "one", Some(1.0), &[]).await;
    let id = created["id"].as_str().unwrap().to_string();
    read_until(&mut stream, &mut seen, "event: change\ndata: ").await;
    seen.clear();

    // a read never counts as a change; an approve does
    api_get(&app, "/api/tasks").await;
    json_of(&app, Method::GET, "/api/wait?name=dev-1", Some(TOKEN), None).await;
    api_post(&app, &format!("/api/tasks/{id}/start"), json!({"name": "dev-1", "branch": "b", "folder": "f"})).await;
    api_post(&app, &format!("/api/tasks/{id}/complete"), json!({"name": "dev-1", "feedback": "x"})).await;
    let (s, _) = api_post(&app, &format!("/api/tasks/{id}/approve"), json!({})).await;
    assert_eq!(s, StatusCode::OK);
    // the version only goes up; the last event carries the newest one
    let mut last = 0u64;
    let fut = async {
        loop {
            while let Some(i) = seen.find("event: change\ndata: ") {
                let rest = &seen[i + "event: change\ndata: ".len()..];
                if let Some(end) = rest.find("\n\n") {
                    let v: u64 = rest[..end].parse().expect("the payload is only the version number");
                    assert!(v >= last, "versions never go down");
                    last = v;
                    seen = rest[end + 2..].to_string();
                } else {
                    break;
                }
            }
            if last >= 6 {
                return;
            }
            let chunk = stream.next().await.unwrap().unwrap();
            seen.push_str(std::str::from_utf8(&chunk).unwrap());
        }
    };
    tokio::time::timeout(Duration::from_secs(5), fut)
        .await
        .expect("the change events for start, complete and approve arrive");
}

#[tokio::test]
async fn a_failed_write_is_not_a_change_and_tags_are() {
    let app = app();
    let resp = send(&app, Method::GET, "/ui/events", None, None).await;
    let mut stream = resp.into_body().into_data_stream();
    let mut seen = String::new();
    read_until(&mut stream, &mut seen, "event: hello").await;
    // a refused and a failing write
    json_of(&app, Method::POST, "/api/tasks", None, Some(json!({}))).await;
    let (s, _) = api_post(&app, "/api/tasks/T-99/approve", json!({})).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // a tag change is a visible change even though it wakes nobody
    create(&app, "p1", "one", None, &[]).await; // version 1
    api_post(&app, "/api/tasks/T-1/tags", json!({"add": ["x"]})).await; // version 2
    read_until(&mut stream, &mut seen, "event: change\ndata: 2\n\n").await;
}

// ---------- static files ----------

#[tokio::test]
async fn static_files_and_the_spa_fallback() {
    let dir = built_ui("static");
    let app = router(state_with_ui(&dir));

    let resp = send(&app, Method::GET, "/", None, None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp.headers()[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/html"));
    assert_eq!(resp.headers()[header::CACHE_CONTROL], "no-cache");
    assert!(text_of(resp).await.contains("<title>drtasks ui</title>"));

    // an unknown client-side route gets index.html too
    for path in ["/tasks/T-1", "/board", "/some/deep/route", "/index.html"] {
        let resp = send(&app, Method::GET, path, None, None).await;
        assert_eq!(resp.status(), StatusCode::OK, "{path}");
        assert!(text_of(resp).await.contains("<title>drtasks ui</title>"), "{path}");
    }

    // a hashed asset: right type, cached for a long time
    let resp = send(&app, Method::GET, "/assets/app-abc123.js", None, None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp.headers()[header::CONTENT_TYPE].to_str().unwrap().contains("javascript"));
    assert_eq!(resp.headers()[header::CACHE_CONTROL], "public, max-age=31536000, immutable");
    assert_eq!(text_of(resp).await, "console.log('hi')");
    let resp = send(&app, Method::GET, "/assets/app-abc123.css", None, None).await;
    assert!(resp.headers()[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/css"));
    let resp = send(&app, Method::GET, "/favicon.svg", None, None).await;
    assert_eq!(resp.headers()[header::CONTENT_TYPE], "image/svg+xml");

    // a missing file under assets/ is a 404, not index.html (the page would try to run it)
    let resp = send(&app, Method::GET, "/assets/missing-123.js", None, None).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // HEAD works, other methods are refused
    let resp = send(&app, Method::HEAD, "/", None, None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = send(&app, Method::POST, "/", None, None).await;
    assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED);

    // API-looking paths never fall back to the page
    for path in ["/api/nothing-here", "/ui/api/nothing-here"] {
        let resp = send(&app, Method::GET, path, Some(TOKEN), None).await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{path}");
        assert!(!text_of(resp).await.contains("<title>"), "{path}");
    }
    // health still answers
    let resp = send(&app, Method::GET, "/health", None, None).await;
    assert_eq!(text_of(resp).await, "ok");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn static_serving_cannot_leave_the_ui_directory() {
    let dir = built_ui("traversal");
    std::fs::write(dir.parent().unwrap().join("drtasks-secret.txt"), "secret").unwrap();
    let app = router(state_with_ui(&dir));
    for path in [
        "/../drtasks-secret.txt",
        "/%2e%2e/drtasks-secret.txt",
        "/assets/../../drtasks-secret.txt",
        "/assets/%2e%2e/%2e%2e/drtasks-secret.txt",
        "/%2e%2e%2fdrtasks-secret.txt",
        "//etc/passwd",
        "/assets/%00",
    ] {
        let resp = send(&app, Method::GET, path, None, None).await;
        let status = resp.status();
        let body = text_of(resp).await;
        assert!(!body.contains("secret") && !body.contains("root:"), "{path} leaked: {body}");
        assert!(
            status == StatusCode::OK && body.contains("<title>drtasks ui</title>")
                || status == StatusCode::NOT_FOUND
                || status == StatusCode::BAD_REQUEST,
            "{path} gave {status}"
        );
    }
    let _ = std::fs::remove_file(dir.parent().unwrap().join("drtasks-secret.txt"));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_missing_ui_directory_gives_a_plain_page() {
    let app = app();
    for path in ["/", "/tasks/T-1"] {
        let resp = send(&app, Method::GET, path, None, None).await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert!(resp.headers()[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/plain"));
        assert!(resp.headers().contains_key("content-security-policy"));
        assert!(text_of(resp).await.contains("UI is not built"));
    }
    // the JSON API does not care
    let (s, _) = ui_get(&app, "/ui/api/tasks").await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn ui_responses_carry_the_security_headers() {
    let dir = built_ui("headers");
    let app = router(state_with_ui(&dir));
    for path in ["/", "/assets/app-abc123.js", "/tasks/T-1", "/ui/api/tasks", "/ui/api/overview", "/ui/events"] {
        let resp = send(&app, Method::GET, path, None, None).await;
        let h = resp.headers();
        assert_eq!(
            h["content-security-policy"],
            "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'",
            "{path}"
        );
        assert_eq!(h["x-content-type-options"], "nosniff", "{path}");
        assert_eq!(h["referrer-policy"], "no-referrer", "{path}");
    }
    // the token API is not a UI response
    let resp = send(&app, Method::GET, "/api/tasks", Some(TOKEN), None).await;
    assert!(!resp.headers().contains_key("content-security-policy"));
    let _ = std::fs::remove_dir_all(dir);
}
