mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use drtasks_server::app::{router, AppState};
use drtasks_server::db::Db;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

const TOKEN: &str = "test-token";

fn app_with(wait_ms: u64, prompts: PathBuf) -> Router {
    let db = Db::open(":memory:").unwrap();
    let state = AppState::new(db, TOKEN.to_string(), prompts, Duration::from_millis(wait_ms));
    router(state)
}

fn app(wait_ms: u64) -> Router {
    app_with(wait_ms, PathBuf::from("/nonexistent-prompts-dir"))
}

async fn call(
    app: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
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
    let resp = common::within(app.clone().oneshot(req.body(body).unwrap())).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    let value = serde_json::from_str(&text).unwrap_or(Value::String(text));
    (status, value)
}

async fn get(app: &Router, uri: &str) -> (StatusCode, Value) {
    call(app, Method::GET, uri, Some(TOKEN), None).await
}

async fn post(app: &Router, uri: &str, body: Value) -> (StatusCode, Value) {
    call(app, Method::POST, uri, Some(TOKEN), Some(body)).await
}

async fn register(app: &Router, name: &str, role: &str) {
    let (s, _) = post(
        app,
        "/api/register",
        json!({"name": name, "project": "p1", "role": role}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
}

fn new_task(title: &str) -> Value {
    json!({
        "ready": true, "owner_role": "architect", "project": "p1", "title": title, "description": "d", "acceptance": "a",
        "assignee_role": "dev", "points": 2.0
    })
}

async fn create(app: &Router, title: &str) -> Value {
    let (s, v) = post(app, "/api/tasks", new_task(title)).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    v
}

#[tokio::test]
async fn rating_route_and_approve_rating_return_rating_fields() {
    let app = app(1000);
    register(&app, "dev-1", "dev").await;
    let created = create(&app, "Rated over HTTP").await;
    let id = created["id"].as_str().unwrap();
    let (status, _) = get(&app, "/api/wait?name=dev-1").await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = post(&app, &format!("/api/tasks/{id}/start"), json!({"name":"dev-1","branch":"b","folder":"/f"})).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = post(&app, &format!("/api/tasks/{id}/complete"), json!({"name":"dev-1","feedback":"done"})).await;
    assert_eq!(status, StatusCode::OK);
    let (status, approved) = post(&app, &format!("/api/tasks/{id}/approve"), json!({"rating":9,"rating_comment":"good"})).await;
    assert_eq!(status, StatusCode::OK, "{approved}");
    assert_eq!(approved["rating"], json!(9.0));
    assert_eq!(approved["rating_comment"], "good");
    let (status, rated) = post(&app, &format!("/api/tasks/{id}/rate"), json!({"rating":8,"comment":"revised"})).await;
    assert_eq!(status, StatusCode::OK, "{rated}");
    assert_eq!(rated["rating"], json!(8.0));
    assert_eq!(rated["rating_comment"], "revised");
    let (status, shown) = get(&app, &format!("/api/tasks/{id}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(shown["task"]["rating"], json!(8.0));
    assert_eq!(shown["events"].as_array().unwrap().iter().filter(|e| e["kind"] == "rated").count(), 2);
    let (status, listed) = get(&app, "/api/tasks?status=done").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed[0]["rating_comment"], "revised");
    let (status, searched) = get(&app, "/api/search?q=Rated%20over%20HTTP").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(searched["hits"][0]["rating"], json!(8.0));
    assert_eq!(searched["hits"][0]["rating_comment"], "revised");
}

#[tokio::test]
async fn reopen_route_requires_reason_and_returns_reopened_task_and_dependents() {
    let app = app(1);
    register(&app, "dev-1", "dev").await;
    let (status, created) = post(
        &app,
        "/api/tasks",
        json!({"ready":true,"owner_role":"architect","project":"p1","title":"A","assignee_role":"dev","points":2.0}),
    ).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap();
    assert_eq!(get(&app, "/api/wait?name=dev-1").await.0, StatusCode::OK);
    assert_eq!(post(&app, &format!("/api/tasks/{id}/start"), json!({"name":"dev-1","branch":"b","folder":"/f"})).await.0, StatusCode::OK);
    assert_eq!(post(&app, &format!("/api/tasks/{id}/complete"), json!({"name":"dev-1","feedback":"implemented"})).await.0, StatusCode::OK);
    assert_eq!(post(&app, &format!("/api/tasks/{id}/approve"), json!({})).await.0, StatusCode::OK);

    let (status, response) = post(&app, &format!("/api/tasks/{id}/reopen"), json!({"reason":"bug remains"})).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["task"]["status"], "todo");
    assert!(response["unchanged_dependents"].as_array().unwrap().is_empty());
    let (_, shown) = get(&app, &format!("/api/tasks/{id}" )).await;
    assert_eq!(shown["task"]["finished_at"], Value::Null);
    assert_eq!(shown["events"].as_array().unwrap().last().unwrap()["kind"], "reopened");
    let (status, _) = post(&app, &format!("/api/tasks/{id}/reopen"), json!({"reason":"  "})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn health_is_open_and_api_needs_token() {
    let app = app(300);
    let (s, v) = call(&app, Method::GET, "/health", None, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v, Value::String("ok".into()));

    let (s, _) = call(&app, Method::GET, "/api/tasks", None, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = call(&app, Method::GET, "/api/tasks", Some("wrong"), None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = call(&app, Method::GET, "/api/tasks", Some(TOKEN), None).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn wait_returns_task_created_after_wait_started() {
    let app = app(3000);
    register(&app, "dev-1", "dev").await;

    let waiter = {
        let app = app.clone();
        tokio::spawn(common::within(async move { get(&app, "/api/wait?name=dev-1").await }))
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    create(&app, "late task").await;

    let (s, v) = waiter.await.unwrap();
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["task"]["id"], "T-1");
    assert_eq!(v["task"]["status"], "in_progress");
    assert_eq!(v["task"]["holder"], "dev-1");
}

#[tokio::test]
async fn wait_times_out_with_timeout_true() {
    let app = app(300);
    register(&app, "dev-1", "dev").await;
    let (s, v) = get(&app, "/api/wait?name=dev-1").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v, json!({"timeout": true}));
}

#[tokio::test]
async fn two_waiting_sessions_one_task_exactly_one_wins() {
    let app = app(1000);
    register(&app, "dev-1", "dev").await;
    register(&app, "dev-2", "dev").await;

    let spawn_wait = |name: &'static str| {
        let app = app.clone();
        tokio::spawn(common::within(async move { get(&app, &format!("/api/wait?name={name}")).await }))
    };
    let w1 = spawn_wait("dev-1");
    let w2 = spawn_wait("dev-2");
    tokio::time::sleep(Duration::from_millis(100)).await;
    create(&app, "only one").await;

    let (_, v1) = w1.await.unwrap();
    let (_, v2) = w2.await.unwrap();
    let got = [&v1, &v2]
        .iter()
        .filter(|v| v.get("task").is_some())
        .count();
    let timed_out = [&v1, &v2]
        .iter()
        .filter(|v| v.get("timeout") == Some(&json!(true)))
        .count();
    assert_eq!((got, timed_out), (1, 1), "{v1} / {v2}");
}

#[tokio::test]
async fn full_flow_over_http() {
    let app = app(300);
    register(&app, "dev-1", "dev").await;
    create(&app, "flow").await;

    let (_, v) = get(&app, "/api/wait?name=dev-1").await;
    assert_eq!(v["task"]["id"], "T-1");

    let (s, v) = post(
        &app,
        "/api/tasks/T-1/start",
        json!({"name": "dev-1", "branch": "master", "folder": "/w"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["status"], "in_progress");

    let (s, v) = post(
        &app,
        "/api/tasks/T-1/complete",
        json!({"name": "dev-1", "feedback": "first"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["status"], "in_review");

    let (s, v) = post(&app, "/api/tasks/T-1/reject", json!({"comment": "fix it"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["status"], "todo");

    let (_, v) = get(&app, "/api/wait?name=dev-1").await;
    assert_eq!(v["task"]["id"], "T-1");
    post(
        &app,
        "/api/tasks/T-1/start",
        json!({"name": "dev-1", "branch": "master", "folder": "/w"}),
    )
    .await;
    post(
        &app,
        "/api/tasks/T-1/complete",
        json!({"name": "dev-1", "feedback": "second"}),
    )
    .await;
    let (s, v) = post(&app, "/api/tasks/T-1/approve", json!({"comment": "ok"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["status"], "done");

    let (s, v) = get(&app, "/api/tasks/T-1").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["task"]["status"], "done");
    let kinds: Vec<&str> = v["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "created", "assigned", "started", "completed", "rejected", "assigned", "started",
            "completed", "approved"
        ]
    );

    let (s, v) = get(&app, "/api/tasks?project=p1&status=done").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v.as_array().unwrap().len(), 1);
    let (_, v) = get(&app, "/api/tasks?status=todo").await;
    assert_eq!(v.as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn conflict_and_not_found_codes() {
    let app = app(300);
    register(&app, "dev-1", "dev").await;
    register(&app, "dev-2", "dev").await;
    create(&app, "x").await;
    let (_, v) = get(&app, "/api/wait?name=dev-1").await;
    assert_eq!(v["task"]["id"], "T-1");

    // not the holder: 409, state unchanged
    let (s, v) = post(
        &app,
        "/api/tasks/T-1/complete",
        json!({"name": "dev-2", "feedback": "f"}),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(v["error"].as_str().unwrap().len() > 3);
    let (s, v) = post(
        &app,
        "/api/tasks/T-1/start",
        json!({"name": "dev-2", "branch": "b", "folder": "/f"}),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    let (_, v) = get(&app, "/api/tasks/T-1").await;
    assert_eq!(v["task"]["status"], "in_progress");
    assert_eq!(v["task"]["holder"], "dev-1");

    // wrong state: approve a task that is not in review
    let (s, _) = post(&app, "/api/tasks/T-1/approve", json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT);

    // unknown ids
    let (s, v) = get(&app, "/api/tasks/T-99").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert!(v["error"].as_str().unwrap().contains("T-99"));
    let (s, _) = post(
        &app,
        "/api/tasks/T-99/start",
        json!({"name": "dev-1", "branch": "b", "folder": "/f"}),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // empty title
    let mut bad = new_task("");
    bad["title"] = json!("");
    let (s, v) = post(&app, "/api/tasks", bad).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].is_string());
    let (_, v) = get(&app, "/api/tasks").await;
    assert_eq!(v.as_array().unwrap().len(), 1);

    // wait for an unknown session
    let (s, v) = get(&app, "/api/wait?name=ghost").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert!(v["error"].as_str().unwrap().contains("ghost"));
}

#[tokio::test]
async fn text_roundtrip_newlines_unicode_and_20kb() {
    let app = app(300);
    let description = format!("\"quote\"\nline2 ✓ {}", "x".repeat(20_000));
    let mut t = new_task("big");
    t["description"] = json!(description);
    t["acceptance"] = json!("tab\there\r\nnext ✓ \\ back");
    let (s, _) = post(&app, "/api/tasks", t).await;
    assert_eq!(s, StatusCode::CREATED);

    let (s, v) = get(&app, "/api/tasks/T-1").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["task"]["description"].as_str().unwrap(), description);
    assert_eq!(
        v["task"]["acceptance"].as_str().unwrap(),
        "tab\there\r\nnext ✓ \\ back"
    );
}

#[tokio::test]
async fn register_returns_prompt_with_name_substituted() {
    let dir = std::env::temp_dir().join(format!(
        "drtasks-prompts-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("dev.md"), "Hello {name}, project {project}.").unwrap();
    let app = app_with(300, dir.clone());

    let (s, v) = post(
        &app,
        "/api/register",
        json!({"name": "dev-1", "project": "drtasks", "role": "dev"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["name"], "dev-1");
    assert_eq!(v["prompt"], "Hello dev-1, project drtasks.");

    // a role without its own file falls back to the built-in default, still substituted
    let (_, v) = post(
        &app,
        "/api/register",
        json!({"ready": true, "owner_role": "architect", "project": "drtasks", "role": "tester"}),
    )
    .await;
    assert_eq!(v["name"], "tester-1");
    assert!(v["prompt"].as_str().unwrap().contains("tester-1"));

    let _ = std::fs::remove_dir_all(&dir);
}

/// T-111: `register` prints the Codex prompt for a session with a Codex thread, the role prompt otherwise
/// (the choice itself is a plain function in `prompts.rs`; this checks the wiring).
#[tokio::test]
async fn register_prints_the_codex_prompt_only_for_a_session_with_a_codex_thread() {
    let dir = std::env::temp_dir().join(format!("drtasks-prompts-codex-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("dev.md"), "DEV {name}").unwrap();
    std::fs::write(dir.join("codex.md"), "CODEX {name} in {project}").unwrap();
    let app = app_with(300, dir.clone());

    let (_, v) = post(&app, "/api/register", json!({"name": "dev-1", "project": "p", "role": "dev"})).await;
    assert_eq!(v["prompt"], "DEV dev-1");
    let (_, v) = post(&app, "/api/register", json!({"name": "codex-1", "project": "p", "role": "dev", "codex_thread": "019e0000-0000-7000-8000-000000000001"})).await;
    assert_eq!(v["prompt"], "CODEX codex-1 in p");
    // registering again without the flag keeps the stored thread, so it keeps the Codex prompt
    let (_, v) = post(&app, "/api/register", json!({"name": "codex-1", "project": "p", "role": "dev"})).await;
    assert_eq!(v["prompt"], "CODEX codex-1 in p");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn sessions_state() {
    let app = app(2000);
    register(&app, "dev-1", "dev").await;

    let state_of = |v: &Value| v[0]["state"].as_str().unwrap().to_string();
    let (_, v) = get(&app, "/api/sessions").await;
    assert_eq!(state_of(&v), "idle");

    let waiter = {
        let app = app.clone();
        tokio::spawn(common::within(async move { get(&app, "/api/wait?name=dev-1").await }))
    };
    tokio::time::sleep(Duration::from_millis(150)).await;
    let (_, v) = get(&app, "/api/sessions").await;
    assert_eq!(state_of(&v), "listening");
    assert_eq!(v[0]["name"], "dev-1");
    assert_eq!(v[0]["role"], "dev");

    create(&app, "x").await;
    let (_, got) = waiter.await.unwrap();
    assert_eq!(got["task"]["id"], "T-1");
    let (_, v) = get(&app, "/api/sessions").await;
    assert_eq!(state_of(&v), "busy");

    post(
        &app,
        "/api/tasks/T-1/start",
        json!({"name": "dev-1", "branch": "master", "folder": "/w"}),
    )
    .await;
    post(
        &app,
        "/api/tasks/T-1/complete",
        json!({"name": "dev-1", "feedback": "f"}),
    )
    .await;
    let (_, v) = get(&app, "/api/sessions").await;
    assert_eq!(state_of(&v), "idle");
}

#[tokio::test]
async fn dropped_wait_unmarks_listening() {
    // the client disconnecting (future dropped) must not leave the session "listening"
    let app = app(5000);
    register(&app, "dev-1", "dev").await;
    let waiter = {
        let app = app.clone();
        tokio::spawn(common::within(async move { get(&app, "/api/wait?name=dev-1").await }))
    };
    tokio::time::sleep(Duration::from_millis(150)).await;
    let (_, v) = get(&app, "/api/sessions").await;
    assert_eq!(v[0]["state"], "listening");

    waiter.abort();
    let _ = waiter.await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let (_, v) = get(&app, "/api/sessions").await;
    assert_eq!(v[0]["state"], "idle");
}

// ---------- item kinds and parent links ----------

async fn create_item(app: &Router, body: Value) -> (StatusCode, Value) {
    post(app, "/api/tasks", body).await
}

#[tokio::test]
async fn hierarchy_over_http() {
    let app = app(300);
    // epic -> feature -> story -> task, containers without role/points/description
    let (s, epic) = create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "E", "kind": "epic"})).await;
    assert_eq!(s, StatusCode::CREATED, "{epic}");
    assert_eq!(epic["id"], "T-1");
    assert_eq!(epic["kind"], "epic");
    assert_eq!(epic["parent"], Value::Null);
    assert_eq!(epic["assignee_role"], "");

    let (s, feature) = create_item(
        &app,
        json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "F", "kind": "feature", "parent": "T-1"}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{feature}");
    let (s, story) = create_item(
        &app,
        json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "S", "kind": "story", "parent": "T-2"}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{story}");
    let (s, task) = create_item(
        &app,
        json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "T", "kind": "task", "parent": "T-3",
               "assignee_role": "dev", "description": "d", "acceptance": "a", "points": 2.0}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{task}");
    let (s, bug) = create_item(
        &app,
        json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "B", "kind": "bug", "parent": "T-3", "assignee_role": "dev"}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{bug}");

    // read back: kind, parent and children
    let (_, v) = get(&app, "/api/tasks/T-1").await;
    assert_eq!(v["task"]["kind"], "epic");
    assert_eq!(v["task"]["parent"], Value::Null);
    assert_eq!(v["children"], json!(["T-2"]));
    let (_, v) = get(&app, "/api/tasks/T-3").await;
    assert_eq!(v["task"]["kind"], "story");
    assert_eq!(v["task"]["parent"], "T-2");
    assert_eq!(v["children"], json!(["T-4", "T-5"]));
    let (_, v) = get(&app, "/api/tasks/T-4").await;
    assert_eq!(v["task"]["kind"], "task");
    assert_eq!(v["task"]["parent"], "T-3");
    assert_eq!(v["children"], json!([]));

    // list: every task JSON has kind and parent; ?kind= filters
    let (_, all) = get(&app, "/api/tasks").await;
    assert_eq!(all.as_array().unwrap().len(), 5);
    assert!(all.as_array().unwrap().iter().all(|t| t.get("kind").is_some() && t.get("parent").is_some()));
    let (_, stories) = get(&app, "/api/tasks?kind=story").await;
    assert_eq!(stories.as_array().unwrap().len(), 1);
    assert_eq!(stories[0]["id"], "T-3");
    let (_, work) = get(&app, "/api/tasks?kind=bug&project=p1").await;
    assert_eq!(work.as_array().unwrap().len(), 1);
    let (_, none) = get(&app, "/api/tasks?kind=").await; // empty filter = no filter
    assert_eq!(none.as_array().unwrap().len(), 5);
}

#[tokio::test]
async fn hierarchy_rules_are_400_over_http_and_old_clients_still_work() {
    let app = app(300);
    // an old client sends no kind and no parent: it is a plain task
    let t = create(&app, "old client").await;
    assert_eq!(t["kind"], "task");
    assert_eq!(t["parent"], Value::Null);

    for (body, needle) in [
        (json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "x", "kind": "saga", "assignee_role": "dev"}), "saga"),
        (json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "x", "kind": "task", "assignee_role": "dev", "parent": "T-99"}), "T-99"),
        (json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "x", "kind": "epic", "points": 3.0}), "points"),
        (json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "x", "kind": "task"}), "role"),
        (json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "x", "kind": "feature", "parent": "T-1"}), "T-1"),
    ] {
        let (s, v) = create_item(&app, body.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body} -> {v}");
        assert!(v["error"].as_str().unwrap().contains(needle), "{body} -> {v}");
    }
    let (_, all) = get(&app, "/api/tasks").await;
    assert_eq!(all.as_array().unwrap().len(), 1, "failed creates leave nothing behind");
}

#[tokio::test]
async fn wait_never_delivers_containers() {
    let app = app(300);
    register(&app, "dev-1", "dev").await;
    // a container that even names the matching role
    let (s, _) = create_item(
        &app,
        json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "E", "kind": "epic", "assignee_role": "dev"}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let (_, v) = get(&app, "/api/wait?name=dev-1").await;
    assert_eq!(v, json!({"timeout": true}));

    for body in [
        json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "F", "kind": "feature", "parent": "T-1", "assignee_role": "dev"}),
        json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "S", "kind": "story", "parent": "T-2", "assignee_role": "dev"}),
    ] {
        let (s, v) = create_item(&app, body).await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
    }
    let (_, v) = get(&app, "/api/wait?name=dev-1").await;
    assert_eq!(v, json!({"timeout": true}), "feature and story are containers too");
    let (s, v) = create_item(
        &app,
        json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "T", "kind": "task", "parent": "T-3", "assignee_role": "dev"}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let (_, v) = get(&app, "/api/wait?name=dev-1").await;
    assert_eq!(v["task"]["id"], "T-4");
    assert_eq!(v["task"]["kind"], "task");
}

// ---------- rollup: computed progress and container status ----------

#[tokio::test]
async fn rollup_over_http() {
    let app = app(300);
    register(&app, "dev-1", "dev").await;
    for body in [
        json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "E", "kind": "epic"}),
        json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "F", "kind": "feature", "parent": "T-1"}),
        json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "S", "kind": "story", "parent": "T-2"}),
        json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "kind": "task", "parent": "T-3", "assignee_role": "dev", "points": 2.0}),
        json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "B", "kind": "task", "parent": "T-3", "assignee_role": "dev"}),
        json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "C", "kind": "bug", "parent": "T-3", "assignee_role": "dev", "points": 3.0}),
    ] {
        let (s, v) = create_item(&app, body).await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        // every create answer already carries the right shape: containers a progress, work items null
        assert_eq!(v["progress"].is_object(), v["kind"].as_str().map(|k| matches!(k, "epic" | "feature" | "story")).unwrap(), "{v}");
    }

    let progress = |v: &Value| (v["progress"]["done_points"].clone(), v["progress"]["total_points"].clone(), v["progress"]["unpointed"].clone());
    let (_, v) = get(&app, "/api/tasks/T-1").await;
    assert_eq!(progress(&v["task"]), (json!(0.0), json!(5.0), json!(1)));
    assert_eq!(v["task"]["status"], "todo");

    // finish A (2 pts): the containers are in progress, with 2 of 5 points done
    let (_, w) = get(&app, "/api/wait?name=dev-1").await;
    assert_eq!(w["task"]["id"], "T-4");
    post(&app, "/api/tasks/T-4/start", json!({"name": "dev-1", "branch": "m", "folder": "/w"})).await;
    post(&app, "/api/tasks/T-4/complete", json!({"name": "dev-1", "feedback": "f"})).await;
    let (_, v) = get(&app, "/api/tasks/T-1").await;
    assert_eq!(v["task"]["status"], "in_progress", "in review counts as active");
    post(&app, "/api/tasks/T-4/approve", json!({})).await;

    let (_, list) = get(&app, "/api/tasks").await;
    let by_id = |id: &str| list.as_array().unwrap().iter().find(|t| t["id"] == id).unwrap().clone();
    for id in ["T-1", "T-2", "T-3"] {
        let t = by_id(id);
        assert_eq!(progress(&t), (json!(2.0), json!(5.0), json!(1)), "{id}");
        assert_eq!(t["status"], "in_progress", "{id}");
    }
    assert_eq!(by_id("T-4")["status"], "done");
    assert_eq!(by_id("T-4")["progress"], Value::Null, "work items have no progress");

    // finish the rest: all containers are done in the next read
    for id in ["T-5", "T-6"] {
        let (_, w) = get(&app, "/api/wait?name=dev-1").await;
        assert_eq!(w["task"]["id"], id);
        post(&app, &format!("/api/tasks/{id}/start"), json!({"name": "dev-1", "branch": "m", "folder": "/w"})).await;
        post(&app, &format!("/api/tasks/{id}/complete"), json!({"name": "dev-1", "feedback": "f"})).await;
        post(&app, &format!("/api/tasks/{id}/approve"), json!({})).await;
    }
    let (_, v) = get(&app, "/api/tasks/T-1").await;
    assert_eq!(v["task"]["status"], "done");
    assert_eq!(progress(&v["task"]), (json!(5.0), json!(5.0), json!(1)));

    // the status filter sees the computed status
    let (_, done) = get(&app, "/api/tasks?status=done&kind=epic").await;
    assert_eq!(done.as_array().unwrap().len(), 1);
    let (_, todo) = get(&app, "/api/tasks?status=todo").await;
    assert_eq!(todo.as_array().unwrap().len(), 0);
}

// ---------- tags ----------

#[tokio::test]
async fn tags_over_http() {
    let app = app(300);
    // create with tags (normalised, sorted); an old client without tags gets an empty list
    let (s, a) = create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "assignee_role": "dev", "tags": ["UI", " backend ", "ui"]})).await;
    assert_eq!(s, StatusCode::CREATED, "{a}");
    assert_eq!(a["tags"], json!(["backend", "ui"]));
    let (_, b) = create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "B", "assignee_role": "dev", "tags": ["ui"]})).await;
    assert_eq!(b["tags"], json!(["ui"]));
    let (_, c) = create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "C", "assignee_role": "dev", "tags": ["backend", "sprint-1", "ui"]})).await;
    assert_eq!(c["id"], "T-3");
    let old = create(&app, "old client").await;
    assert_eq!(old["tags"], json!([]), "a client that sends no tags");
    // a container can be tagged too, and tags are not inherited
    let (s, e) = create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "E", "kind": "epic", "tags": ["area:auth"]})).await;
    assert_eq!(s, StatusCode::CREATED, "{e}");

    // add and remove through POST /api/tasks/:id/tags
    let (s, t) = post(&app, "/api/tasks/T-2/tags", json!({"add": ["Security", "backend"], "remove": ["ui", "never-had"]})).await;
    assert_eq!(s, StatusCode::OK, "{t}");
    assert_eq!(t["id"], "T-2");
    assert_eq!(t["tags"], json!(["backend", "security"]));
    let (s, t) = post(&app, "/api/tasks/T-2/tags", json!({"add": ["x"]})).await; // remove is optional
    assert_eq!(s, StatusCode::OK, "{t}");
    assert_eq!(t["tags"], json!(["backend", "security", "x"]));
    let (s, t) = post(&app, "/api/tasks/T-2/tags", json!({})).await; // nothing to do is fine
    assert_eq!(s, StatusCode::OK, "{t}");
    post(&app, "/api/tasks/T-2/tags", json!({"remove": ["x", "security"], "add": ["ui"]})).await;

    // history shows the changes
    let (_, v) = get(&app, "/api/tasks/T-2").await;
    assert_eq!(v["task"]["tags"], json!(["backend", "ui"]));
    let kinds: Vec<(String, String)> = v["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "tagged" || e["kind"] == "untagged")
        .map(|e| (e["kind"].as_str().unwrap().to_string(), e["text"].as_str().unwrap().to_string()))
        .collect();
    assert_eq!(
        kinds,
        // creation, then each call: additions (sorted) before removals (sorted), real changes only
        [("tagged", "ui"), ("tagged", "backend"), ("tagged", "security"), ("untagged", "ui"), ("tagged", "x"), ("tagged", "ui"), ("untagged", "security"), ("untagged", "x")]
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .to_vec()
    );

    // now: T-1 backend,ui ; T-2 backend,ui ; T-3 backend,sprint-1,ui ; T-5 area:auth
    let ids = |v: &Value| -> Vec<String> { v.as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap().to_string()).collect() };
    let (s, one) = get(&app, "/api/tasks?tag=ui").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(ids(&one), ["T-1", "T-2", "T-3"]);
    let (_, two) = get(&app, "/api/tasks?tag=ui&tag=sprint-1").await; // repeated parameter: all must match
    assert_eq!(ids(&two), ["T-3"]);
    let (_, upper) = get(&app, "/api/tasks?tag=UI&tag=Backend").await;
    assert_eq!(ids(&upper), ["T-1", "T-2", "T-3"], "the filter is normalised too");
    let (_, none) = get(&app, "/api/tasks?tag=ui&tag=area:auth").await;
    assert!(none.as_array().unwrap().is_empty(), "tags are not inherited: no item has both");
    let (_, mixed) = get(&app, "/api/tasks?tag=area:auth&kind=epic&project=p1").await;
    assert_eq!(ids(&mixed), ["T-5"]);
    let (_, all) = get(&app, "/api/tasks").await;
    assert_eq!(all.as_array().unwrap().len(), 4 + 1);
    assert_eq!(all[2]["tags"], json!(["backend", "sprint-1", "ui"]), "the list carries tags");

    // GET /api/tags: every tag with its item count
    let (s, tags) = get(&app, "/api/tags").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        tags,
        json!([{"tag": "area:auth", "count": 1}, {"tag": "backend", "count": 3}, {"tag": "sprint-1", "count": 1}, {"tag": "ui", "count": 3}])
    );
    // the token is required like for every /api route
    let (s, _) = call(&app, Method::GET, "/api/tags", None, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn tag_errors_are_400_and_404() {
    let app = app(300);
    create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "assignee_role": "dev", "tags": ["keep"]})).await;
    let twenty_one: Vec<String> = (1..=21).map(|i| format!("t{i}")).collect();
    for (body, needle) in [
        (json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "x", "assignee_role": "dev", "tags": ["bad tag"]}), "bad tag"),
        (json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "x", "assignee_role": "dev", "tags": [""]}), "tag"),
        (json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "x", "assignee_role": "dev", "tags": ["a".repeat(41)]}), "40"),
        (json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "x", "assignee_role": "dev", "tags": twenty_one}), "20"),
    ] {
        let (s, v) = create_item(&app, body.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body} -> {v}");
        assert!(v["error"].as_str().unwrap().contains(needle), "{body} -> {v}");
    }
    let (_, list) = get(&app, "/api/tasks").await;
    assert_eq!(list.as_array().unwrap().len(), 1, "failed creates leave nothing behind");

    for body in [json!({"add": ["bad tag"]}), json!({"remove": ["bad tag"]}), json!({"add": ["ui"], "remove": ["UI"]})] {
        let (s, v) = post(&app, "/api/tasks/T-1/tags", body.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body} -> {v}");
        assert!(v["error"].is_string());
    }
    let (_, v) = get(&app, "/api/tasks/T-1").await;
    assert_eq!(v["task"]["tags"], json!(["keep"]), "rejected changes change nothing");

    let (s, v) = post(&app, "/api/tasks/T-99/tags", json!({"add": ["a"]})).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    assert!(v["error"].as_str().unwrap().contains("T-99"));
    let (s, _) = get(&app, "/api/tasks?tag=bad%20tag").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn the_task_delivered_by_wait_carries_its_tags() {
    let app = app(300);
    register(&app, "dev-1", "dev").await;
    create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "assignee_role": "dev", "tags": ["ui"]})).await;
    let (_, w) = get(&app, "/api/wait?name=dev-1").await;
    assert_eq!(w["task"]["tags"], json!(["ui"]));
    // a re-delivery (same session asks again) has them too
    let (_, w) = get(&app, "/api/wait?name=dev-1").await;
    assert_eq!(w["task"]["tags"], json!(["ui"]));
}

// ---------- routing controls: agent pin and priority ----------

#[tokio::test]
async fn assign_over_http() {
    let app = app(300);
    register(&app, "dev-1", "dev").await;
    register(&app, "dev-2", "dev").await;
    register(&app, "fe-1", "frontend").await;

    // create with an agent and a priority; both come back, and old clients get null / 0
    let (s, t) = create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "assignee_role": "dev", "agent": "dev-2", "priority": 3})).await;
    assert_eq!(s, StatusCode::CREATED, "{t}");
    assert_eq!((t["agent"].clone(), t["priority"].clone()), (json!("dev-2"), json!(3)));
    let old = create(&app, "old client").await;
    assert_eq!((old["agent"].clone(), old["priority"].clone()), (Value::Null, json!(0)));

    // assign: an omitted key means unchanged, null clears the agent
    let (s, t) = post(&app, "/api/tasks/T-1/assign", json!({"agent": "dev-1"})).await;
    assert_eq!(s, StatusCode::OK, "{t}");
    assert_eq!((t["agent"].clone(), t["priority"].clone()), (json!("dev-1"), json!(3)));
    let (_, t) = post(&app, "/api/tasks/T-1/assign", json!({"priority": 9})).await;
    assert_eq!((t["agent"].clone(), t["priority"].clone()), (json!("dev-1"), json!(9)));
    let (_, t) = post(&app, "/api/tasks/T-1/assign", json!({})).await;
    assert_eq!((t["agent"].clone(), t["priority"].clone()), (json!("dev-1"), json!(9)), "empty body: unchanged");
    let (_, t) = post(&app, "/api/tasks/T-1/assign", json!({"agent": null})).await;
    assert_eq!((t["agent"].clone(), t["priority"].clone()), (Value::Null, json!(9)));
    let (_, t) = post(&app, "/api/tasks/T-1/assign", json!({"agent": "dev-2", "priority": 4})).await;
    assert_eq!((t["agent"].clone(), t["priority"].clone()), (json!("dev-2"), json!(4)));

    // history shows the changes
    let (_, v) = get(&app, "/api/tasks/T-1").await;
    let seen: Vec<(String, String)> = v["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| ["pinned", "unpinned", "priority"].contains(&e["kind"].as_str().unwrap()))
        .map(|e| (e["kind"].as_str().unwrap().to_string(), e["text"].as_str().unwrap().to_string()))
        .collect();
    let ev = |k: &str, t: &str| (k.to_string(), t.to_string());
    assert_eq!(
        seen,
        vec![ev("pinned", "dev-2"), ev("priority", "3"), ev("pinned", "dev-1"), ev("priority", "9"), ev("unpinned", "dev-1"), ev("pinned", "dev-2"), ev("priority", "4")]
    );

    // filter by agent
    create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "B", "assignee_role": "dev", "agent": "dev-1"})).await;
    let (_, mine) = get(&app, "/api/tasks?agent=dev-2").await;
    assert_eq!(mine.as_array().unwrap().len(), 1);
    assert_eq!(mine[0]["id"], "T-1");
    let (_, none) = get(&app, "/api/tasks?agent=nobody").await;
    assert!(none.as_array().unwrap().is_empty());

    // errors: 400 (name, role mismatch, container), 404, 409 (held)
    let (s, v) = post(&app, "/api/tasks/T-1/assign", json!({"agent": "bad name"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, v) = post(&app, "/api/tasks/T-1/assign", json!({"agent": "fe-1"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["error"], "agent fe-1 has role frontend, the task needs role dev");
    let (s, v) = create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "E", "kind": "epic", "agent": "dev-1"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, v) = create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "E", "kind": "epic", "priority": 2})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, v) = post(&app, "/api/tasks/T-99/assign", json!({"priority": 1})).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    let (s, _) = post(&app, "/api/tasks/T-1/assign", json!({"agent": 5})).await; // wrong JSON type
    assert!(s.is_client_error());

    let (_, w) = get(&app, "/api/wait?name=dev-2").await;
    assert_eq!(w["task"]["id"], "T-1");
    let (s, v) = post(&app, "/api/tasks/T-1/assign", json!({"agent": "dev-1"})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["error"], "T-1 is held by dev-2; the holder must release it first");
    let (_, v) = get(&app, "/api/tasks/T-1").await;
    assert_eq!(v["task"]["agent"], "dev-2", "a rejected change changes nothing");
}

#[tokio::test]
async fn a_pinned_task_is_only_delivered_to_its_agent_and_a_pin_change_wakes_waiters() {
    let app = app(4000);
    register(&app, "dev-1", "dev").await;
    register(&app, "dev-2", "dev").await;
    create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "assignee_role": "dev", "agent": "dev-1"})).await;

    // dev-2 waits; the task is pinned to dev-1 so dev-2 gets nothing yet
    let waiter = {
        let app = app.clone();
        tokio::spawn(common::within(async move { get(&app, "/api/wait?name=dev-2").await }))
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!waiter.is_finished(), "a task pinned to dev-1 must not be delivered to dev-2");

    // re-pin to dev-2: the waiting session wakes up at once (long before the 4 s timeout)
    let started = std::time::Instant::now();
    let (s, _) = post(&app, "/api/tasks/T-1/assign", json!({"agent": "dev-2"})).await;
    assert_eq!(s, StatusCode::OK);
    let (_, w) = waiter.await.unwrap();
    assert_eq!(w["task"]["id"], "T-1", "{w}");
    assert!(started.elapsed() < Duration::from_millis(2000), "woke after {:?}", started.elapsed());

    // clearing a pin and changing a priority also wake a waiting session
    create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "B", "assignee_role": "dev", "agent": "dev-2", "priority": 1})).await;
    post(&app, "/api/tasks/T-1/complete", json!({"name": "dev-2", "feedback": "f"})).await; // conflict: not started; ignore
    let waiter = {
        let app = app.clone();
        tokio::spawn(common::within(async move { get(&app, "/api/wait?name=dev-1").await }))
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!waiter.is_finished(), "T-2 is pinned to dev-2");
    // T-1 is held by dev-2, T-2 is pinned to dev-2: clear T-2's pin and dev-1 gets it
    let started = std::time::Instant::now();
    let (s, _) = post(&app, "/api/tasks/T-2/assign", json!({"agent": null})).await;
    assert_eq!(s, StatusCode::OK);
    let (_, w) = waiter.await.unwrap();
    assert_eq!(w["task"]["id"], "T-2", "{w}");
    assert!(started.elapsed() < Duration::from_millis(2000));
}

// ---------- dependencies and the computed blocked status ----------

#[tokio::test]
async fn dependencies_over_http() {
    let app = app(300);
    let (_, a) = create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "assignee_role": "dev"})).await;
    assert_eq!((a["depends_on"].clone(), a["blocked_by"].clone()), (json!([]), json!([])), "old clients: empty lists");
    let (s, b) = create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "B", "assignee_role": "dev", "depends_on": ["T-1"]})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(b["status"], "blocked");
    assert_eq!((b["depends_on"].clone(), b["blocked_by"].clone()), (json!(["T-1"]), json!(["T-1"])));
    let (_, c) = create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "C", "assignee_role": "dev", "depends_on": ["T-2", "T-1"]})).await;
    assert_eq!((c["depends_on"].clone(), c["status"].clone()), (json!(["T-1", "T-2"]), json!("blocked")));

    // the status filter uses the computed status
    let ids = |v: &Value| -> Vec<String> { v.as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap().to_string()).collect() };
    let (_, blocked) = get(&app, "/api/tasks?status=blocked").await;
    assert_eq!(ids(&blocked), ["T-2", "T-3"]);
    let (_, todo) = get(&app, "/api/tasks?status=todo").await;
    assert_eq!(ids(&todo), ["T-1"]);

    // change dependencies with POST /api/tasks/:id/deps
    let (s, t) = post(&app, "/api/tasks/T-3/deps", json!({"remove": ["T-2"]})).await;
    assert_eq!(s, StatusCode::OK, "{t}");
    assert_eq!((t["depends_on"].clone(), t["status"].clone()), (json!(["T-1"]), json!("blocked")));
    let (_, t) = post(&app, "/api/tasks/T-3/deps", json!({"remove": ["T-1"]})).await;
    assert_eq!((t["depends_on"].clone(), t["status"].clone()), (json!([]), json!("todo")));
    let (_, t) = post(&app, "/api/tasks/T-3/deps", json!({"add": ["T-2"]})).await;
    assert_eq!(t["status"], "blocked");
    let (s, _) = post(&app, "/api/tasks/T-3/deps", json!({})).await;
    assert_eq!(s, StatusCode::OK, "an empty body changes nothing");

    // history
    let (_, v) = get(&app, "/api/tasks/T-3").await;
    let seen: Vec<(String, String)> = v["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "depends" || e["kind"] == "undepends")
        .map(|e| (e["kind"].as_str().unwrap().to_string(), e["text"].as_str().unwrap().to_string()))
        .collect();
    let ev = |k: &str, t: &str| (k.to_string(), t.to_string());
    assert_eq!(seen, vec![ev("depends", "T-1"), ev("depends", "T-2"), ev("undepends", "T-2"), ev("undepends", "T-1"), ev("depends", "T-2")]);

    // errors: 400 (cycle naming it, self, cross-project, container, unknown, malformed), 404, 409
    let (s, v) = post(&app, "/api/tasks/T-1/deps", json!({"add": ["T-2"]})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"].as_str().unwrap().contains("T-1 -> T-2 -> T-1"), "{v}");
    let (s, v) = post(&app, "/api/tasks/T-1/deps", json!({"add": ["T-1"]})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p2", "title": "other", "assignee_role": "dev"})).await; // T-4
    let (s, v) = post(&app, "/api/tasks/T-1/deps", json!({"add": ["T-4"]})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "E", "kind": "epic"})).await; // T-5
    let (s, v) = post(&app, "/api/tasks/T-1/deps", json!({"add": ["T-5"]})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, v) = create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "x", "assignee_role": "dev", "depends_on": ["T-99"]})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, _) = post(&app, "/api/tasks/T-1/deps", json!({"add": ["banana"]})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, v) = post(&app, "/api/tasks/T-99/deps", json!({"add": ["T-1"]})).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");

    register(&app, "dev-1", "dev").await;
    let (_, w) = get(&app, "/api/wait?name=dev-1").await;
    assert_eq!(w["task"]["id"], "T-1", "T-2 and T-3 are blocked");
    let (s, v) = post(&app, "/api/tasks/T-1/deps", json!({"add": ["T-4"]})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "cross-project is checked before the state: {v}");
    create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "free", "assignee_role": "dev"})).await; // T-6
    let (s, v) = post(&app, "/api/tasks/T-1/deps", json!({"add": ["T-6"]})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert!(v["error"].as_str().unwrap().contains("held by dev-1"), "{v}");
}

#[tokio::test]
async fn finishing_the_last_dependency_wakes_a_waiting_session_and_blocked_items_are_never_delivered() {
    let app = app(4000);
    register(&app, "dev-1", "dev").await;
    register(&app, "dev-2", "dev").await;
    create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "assignee_role": "dev"})).await; // T-1
    create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "B", "assignee_role": "dev", "depends_on": ["T-1"]})).await; // T-2

    // dev-2 takes A and works on it
    let (_, w) = get(&app, "/api/wait?name=dev-2").await;
    assert_eq!(w["task"]["id"], "T-1");
    post(&app, "/api/tasks/T-1/start", json!({"name": "dev-2", "branch": "m", "folder": "/w"})).await;

    // dev-1 waits: B is blocked, so nothing is delivered
    let waiter = {
        let app = app.clone();
        tokio::spawn(common::within(async move { get(&app, "/api/wait?name=dev-1").await }))
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!waiter.is_finished(), "a blocked item must not be delivered");
    post(&app, "/api/tasks/T-1/complete", json!({"name": "dev-2", "feedback": "f"})).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!waiter.is_finished(), "in review is not done");

    // approving the last dependency wakes the waiting session at once
    let started = std::time::Instant::now();
    let (s, _) = post(&app, "/api/tasks/T-1/approve", json!({})).await;
    assert_eq!(s, StatusCode::OK);
    let (_, w) = waiter.await.unwrap();
    assert_eq!(w["task"]["id"], "T-2", "{w}");
    assert_eq!(w["task"]["status"], "in_progress");
    assert!(started.elapsed() < Duration::from_millis(2000), "woke after {:?}", started.elapsed());

    // removing the last dependency of a blocked item wakes a waiter too
    create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "C", "assignee_role": "dev", "depends_on": ["T-2"]})).await; // T-3 blocked by T-2
    let waiter = {
        let app = app.clone();
        tokio::spawn(common::within(async move { get(&app, "/api/wait?name=dev-2").await }))
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!waiter.is_finished());
    let started = std::time::Instant::now();
    post(&app, "/api/tasks/T-3/deps", json!({"remove": ["T-2"]})).await;
    let (_, w) = waiter.await.unwrap();
    assert_eq!(w["task"]["id"], "T-3", "{w}");
    assert!(started.elapsed() < Duration::from_millis(2000));
}

// ---------- reviewer-role routing ----------

async fn register_as(app: &Router, name: &str, role: &str) {
    let (s, _) = post(app, "/api/register", json!({"name": name, "project": "p1", "role": role})).await;
    assert_eq!(s, StatusCode::OK);
}

/// dev-1 implements `id` (claim, start, complete) through the API.
async fn implement_over_http(app: &Router, who: &str, id: &str) {
    let (_, w) = get(app, &format!("/api/wait?name={who}")).await;
    assert_eq!(w["task"]["id"], id, "{w}");
    post(app, &format!("/api/tasks/{id}/start"), json!({"name": who, "branch": "feature-x", "folder": "/work/impl"})).await;
    let (s, v) = post(app, &format!("/api/tasks/{id}/complete"), json!({"name": who, "feedback": "implemented"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn routed_review_over_http() {
    let app = app(300);
    register_as(&app, "dev-1", "dev").await;
    register_as(&app, "rev-1", "reviewer").await;
    register_as(&app, "rev-2", "reviewer").await;

    let (s, t) = create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "assignee_role": "dev", "reviewer_role": "reviewer"})).await;
    assert_eq!(s, StatusCode::CREATED, "{t}");
    assert_eq!((t["reviewer_role"].clone(), t["reviewer"].clone(), t["found_in"].clone()), (json!("reviewer"), Value::Null, Value::Null));
    let old = create(&app, "old client").await; // no reviewer fields: the owner role is the reviewer role
    assert_eq!((old["reviewer_role"].clone(), old["reviewer_defaulted"].clone()), (json!("architect"), json!(true)));

    implement_over_http(&app, "dev-1", "T-1").await;
    let (_, v) = get(&app, "/api/tasks/T-1").await;
    assert_eq!(v["task"]["status"], "in_review");

    // exactly one of the two reviewers gets it; the dev does not
    let (_, w1) = get(&app, "/api/wait?name=rev-1").await;
    assert_eq!(w1["task"]["id"], "T-1", "{w1}");
    assert_eq!((w1["task"]["status"].clone(), w1["task"]["reviewer"].clone()), (json!("reviewing"), json!("rev-1")));
    let (_, w2) = get(&app, "/api/wait?name=rev-2").await;
    assert_eq!(w2, json!({"timeout": true}));
    // the reviewer is busy while it holds the review
    let (_, sessions) = get(&app, "/api/sessions").await;
    let state = |name: &str| sessions.as_array().unwrap().iter().find(|s| s["name"] == name).unwrap()["state"].clone();
    assert_eq!(state("rev-1"), "busy");
    assert_eq!(state("rev-2"), "idle");

    // review-start by someone else: 409
    let (s, v) = post(&app, "/api/tasks/T-1/review-start", json!({"name": "rev-2", "branch": "b", "folder": "/f"})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    let (s, v) = post(&app, "/api/tasks/T-1/review-start", json!({"name": "rev-1", "branch": "feature-x", "folder": "/work/review"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["status"].clone(), v["review_branch"].clone(), v["review_folder"].clone()), (json!("reviewing"), json!("feature-x"), json!("/work/review")));

    // only the reviewer may decide when a name is given
    let (s, v) = post(&app, "/api/tasks/T-1/approve", json!({"name": "rev-2", "comment": "x"})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    let (s, v) = post(&app, "/api/tasks/T-1/reject", json!({"name": "dev-1", "comment": "x"})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    let (s, v) = post(&app, "/api/tasks/T-1/approve", json!({"name": "rev-1", "comment": "looks good"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["status"], "done");
    let (_, v) = get(&app, "/api/tasks/T-1").await;
    let kinds: Vec<&str> = v["events"].as_array().unwrap().iter().map(|e| e["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["created", "assigned", "started", "completed", "review_assigned", "review_started", "approved"]);
    let last = v["events"].as_array().unwrap().last().unwrap().clone();
    assert_eq!((last["session"].clone(), last["text"].clone()), (json!("rev-1"), json!("looks good")));
    let (_, sessions) = get(&app, "/api/sessions").await;
    assert_eq!(sessions.as_array().unwrap().iter().find(|s| s["name"] == "rev-1").unwrap()["state"], "idle");

    // the architect's override (no name) works on an item with a reviewer role, at any review stage
    create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "B", "assignee_role": "dev", "reviewer_role": "reviewer", "priority": 5})).await; // T-3, ahead of the old T-2
    implement_over_http(&app, "dev-1", "T-3").await;
    let (_, w) = get(&app, "/api/wait?name=rev-2").await;
    assert_eq!(w["task"]["id"], "T-3");
    let (s, v) = post(&app, "/api/tasks/T-3/reject", json!({"comment": "architect says no"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["status"].clone(), v["reviewer"].clone()), (json!("todo"), Value::Null));
    // the rejected item comes back to its implementer (priority 5 puts it ahead of the old T-2)
    let (_, w) = get(&app, "/api/wait?name=dev-1").await;
    assert_eq!(w["task"]["id"], "T-3", "{w}");
}

#[tokio::test]
async fn release_review_and_unknown_items_over_http() {
    let app = app(300);
    register_as(&app, "dev-1", "dev").await;
    register_as(&app, "rev-1", "reviewer").await;
    register_as(&app, "rev-2", "reviewer").await;
    create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "assignee_role": "dev", "reviewer_role": "reviewer"})).await;
    implement_over_http(&app, "dev-1", "T-1").await;
    get(&app, "/api/wait?name=rev-1").await;
    let (s, _) = post(&app, "/api/tasks/T-1/release-review", json!({"name": "rev-2"})).await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, v) = post(&app, "/api/tasks/T-1/release-review", json!({"name": "rev-1"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["status"].clone(), v["reviewer"].clone()), (json!("in_review"), Value::Null));
    let (_, w) = get(&app, "/api/wait?name=rev-2").await;
    assert_eq!(w["task"]["id"], "T-1", "the released review goes to the other reviewer: {w}");
    let (s, _) = post(&app, "/api/tasks/T-99/review-start", json!({"name": "rev-1", "branch": "b", "folder": "/f"})).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = post(&app, "/api/tasks/T-99/release-review", json!({"name": "rev-1"})).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn completing_an_item_wakes_a_waiting_reviewer() {
    let app = app(4000);
    register_as(&app, "dev-1", "dev").await;
    register_as(&app, "rev-1", "reviewer").await;
    create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "assignee_role": "dev", "reviewer_role": "reviewer"})).await;
    let (_, w) = get(&app, "/api/wait?name=dev-1").await;
    assert_eq!(w["task"]["id"], "T-1");
    post(&app, "/api/tasks/T-1/start", json!({"name": "dev-1", "branch": "b", "folder": "/w"})).await;

    let waiter = {
        let app = app.clone();
        tokio::spawn(common::within(async move { get(&app, "/api/wait?name=rev-1").await }))
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!waiter.is_finished(), "nothing to review yet");
    let started = std::time::Instant::now();
    post(&app, "/api/tasks/T-1/complete", json!({"name": "dev-1", "feedback": "f"})).await;
    let (_, w) = waiter.await.unwrap();
    assert_eq!(w["task"]["id"], "T-1", "{w}");
    assert_eq!(w["task"]["status"], "reviewing");
    assert!(started.elapsed() < Duration::from_millis(2000), "woke after {:?}", started.elapsed());
}

#[tokio::test]
async fn a_rejected_item_goes_to_its_listening_implementer_first() {
    let app = app(4000);
    register_as(&app, "dev-1", "dev").await;
    register_as(&app, "dev-2", "dev").await;
    create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "assignee_role": "dev"})).await;
    implement_over_http(&app, "dev-1", "T-1").await; // manual review

    // both developers wait; the architect rejects: the implementer gets it, the other keeps waiting
    let spawn_wait = |name: &'static str| {
        let app = app.clone();
        tokio::spawn(common::within(async move { get(&app, &format!("/api/wait?name={name}")).await }))
    };
    let w1 = spawn_wait("dev-1");
    let w2 = spawn_wait("dev-2");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (s, _) = post(&app, "/api/tasks/T-1/reject", json!({"comment": "fix it"})).await;
    assert_eq!(s, StatusCode::OK);
    let (_, got) = w1.await.unwrap();
    assert_eq!(got["task"]["id"], "T-1", "{got}");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!w2.is_finished(), "dev-2 must not take the rejected item while dev-1 is listening");
    w2.abort();

    // when the implementer is not waiting, any idle session of the role takes it
    post(&app, "/api/tasks/T-1/release", json!({"name": "dev-1"})).await;
    let (_, again) = get(&app, "/api/wait?name=dev-2").await;
    assert_eq!(again["task"]["id"], "T-1", "{again}");
    post(&app, "/api/tasks/T-1/start", json!({"name": "dev-2", "branch": "b", "folder": "/w"})).await;
    post(&app, "/api/tasks/T-1/complete", json!({"name": "dev-2", "feedback": "f"})).await;
    post(&app, "/api/tasks/T-1/reject", json!({"comment": "again"})).await; // dev-2 implemented it now
    let (_, to_dev1) = get(&app, "/api/wait?name=dev-1").await; // dev-2 is not listening: dev-1 may take it
    assert_eq!(to_dev1["task"]["id"], "T-1", "{to_dev1}");
}

#[tokio::test]
async fn assign_sets_the_reviewer_role_and_pin_and_found_in_is_stored() {
    let app = app(300);
    register_as(&app, "rev-2", "reviewer").await;
    create(&app, "A").await;
    let (s, t) = post(&app, "/api/tasks/T-1/assign", json!({"reviewer_role": "reviewer", "reviewer_agent": "rev-2"})).await;
    assert_eq!(s, StatusCode::OK, "{t}");
    assert_eq!((t["reviewer_role"].clone(), t["reviewer_agent"].clone()), (json!("reviewer"), json!("rev-2")));
    let (s, t) = post(&app, "/api/tasks/T-1/assign", json!({"reviewer_agent": null})).await;
    assert_eq!(s, StatusCode::OK, "{t}");
    assert_eq!((t["reviewer_role"].clone(), t["reviewer_agent"].clone()), (json!("reviewer"), Value::Null));
    let (_, t) = post(&app, "/api/tasks/T-1/assign", json!({"priority": 3})).await; // untouched reviewer fields
    assert_eq!(t["reviewer_role"], "reviewer");
    // a new task always keeps a reviewer role: clearing it is refused with a next step
    let (s, v) = post(&app, "/api/tasks/T-1/assign", json!({"reviewer_role": null})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"].as_str().unwrap().contains("needs a reviewer role"), "{v}");
    assert_eq!(get(&app, "/api/tasks/T-1").await.1["task"]["reviewer_role"], "reviewer");

    // found_in
    let (s, bug) = create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "bug", "kind": "bug", "assignee_role": "dev", "found_in": "T-1"})).await;
    assert_eq!(s, StatusCode::CREATED, "{bug}");
    assert_eq!(bug["found_in"], "T-1");
    let (_, v) = get(&app, "/api/tasks/T-2").await;
    assert_eq!(v["task"]["found_in"], "T-1");
    let (s, v) = create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "bug", "kind": "bug", "assignee_role": "dev", "found_in": "T-99"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
}

// ---------- liveness: hold and takeover (the ping rules are in ping.rs) ----------

/// An app on a file database (so a test could look at it) with the given ping interval.
fn app_live(wait_ms: u64, ping_after_secs: i64) -> (Router, PathBuf) {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let path = std::env::temp_dir().join(format!("drtasks-api-live-{}-{nanos}.db", std::process::id()));
    let mut db = Db::open(&path.to_string_lossy()).unwrap();
    db.set_ping_after_secs(ping_after_secs);
    let state = AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent-prompts-dir"), Duration::from_millis(wait_ms));
    (router(state), path)
}

fn cleanup_db(path: &PathBuf) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

async fn session_state(app: &Router, name: &str) -> Value {
    let (_, sessions) = get(app, "/api/sessions").await;
    sessions.as_array().unwrap().iter().find(|s| s["name"] == name).unwrap().clone()
}

#[tokio::test]
async fn hold_ends_by_itself_when_the_item_is_completed_or_released() {
    let (app, path) = app_live(300, 120);
    register(&app, "dev-1", "dev").await;
    create(&app, "A").await;
    create(&app, "B").await;
    let spawn_hold = |name: &'static str, id: &'static str| {
        let app = app.clone();
        tokio::spawn(common::within(async move { get(&app, &format!("/api/hold?name={name}&task={id}")).await }))
    };

    let (_, w) = get(&app, "/api/wait?name=dev-1").await;
    assert_eq!(w["task"]["id"], "T-1");
    post(&app, "/api/tasks/T-1/start", json!({"name": "dev-1", "branch": "m", "folder": "/w"})).await;
    let hold = spawn_hold("dev-1", "T-1");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!hold.is_finished());
    let started = std::time::Instant::now();
    post(&app, "/api/tasks/T-1/complete", json!({"name": "dev-1", "feedback": "f"})).await;
    let (s, v) = hold.await.unwrap();
    assert_eq!(s, StatusCode::OK);
    assert_eq!((v["ended"].clone(), v["task"].clone()), (json!("completed"), json!("T-1")), "{v}");
    assert!(started.elapsed() < Duration::from_millis(2000), "ended after {:?}", started.elapsed());

    // a hold on an item that is not (or no longer) held by the session ends at once
    let (_, v) = get(&app, "/api/hold?name=dev-1&task=T-1").await;
    assert_eq!(v["ended"], "completed");
    let (_, v) = get(&app, "/api/hold?name=dev-1&task=T-2").await;
    assert_eq!(v["ended"], "not_held", "T-2 was never held by dev-1: {v}");

    // release ends it too
    let (_, w) = get(&app, "/api/wait?name=dev-1").await;
    assert_eq!(w["task"]["id"], "T-2");
    post(&app, "/api/tasks/T-2/start", json!({"name": "dev-1", "branch": "m", "folder": "/w"})).await;
    let hold = spawn_hold("dev-1", "T-2");
    tokio::time::sleep(Duration::from_millis(300)).await;
    post(&app, "/api/tasks/T-2/release", json!({"name": "dev-1"})).await;
    let (_, v) = hold.await.unwrap();
    assert_eq!(v["ended"], "released", "{v}");

    // errors
    let (s, _) = get(&app, "/api/hold?name=ghost&task=T-1").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = get(&app, "/api/hold?name=dev-1&task=T-99").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = get(&app, "/api/hold?name=dev-1").await;
    assert!(s.is_client_error(), "task is required");
    let (s, _) = call(&app, Method::GET, "/api/hold?name=dev-1&task=T-1", None, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    cleanup_db(&path);
}

#[tokio::test]
async fn a_reviewers_hold_ends_when_it_decides() {
    let (app, path) = app_live(300, 120);
    register_as(&app, "dev-1", "dev").await;
    register_as(&app, "rev-1", "reviewer").await;
    create_item(&app, json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "assignee_role": "dev", "reviewer_role": "reviewer"})).await;
    implement_over_http(&app, "dev-1", "T-1").await;
    let (_, w) = get(&app, "/api/wait?name=rev-1").await;
    assert_eq!(w["task"]["status"], "reviewing");
    assert!(w.get("continuation").is_none() || w["continuation"] == false, "{w}");
    post(&app, "/api/tasks/T-1/review-start", json!({"name": "rev-1", "branch": "b", "folder": "/f"})).await;
    let hold = {
        let app = app.clone();
        tokio::spawn(common::within(async move { get(&app, "/api/hold?name=rev-1&task=T-1").await }))
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!hold.is_finished());
    // a review in progress is a continuation for a session that waits again after a crash
    let (_, w) = get(&app, "/api/wait?name=rev-1").await;
    assert_eq!((w["continuation"].clone(), w["task"]["status"].clone()), (json!(true), json!("reviewing")), "{w}");
    post(&app, "/api/tasks/T-1/approve", json!({"name": "rev-1", "comment": "ok"})).await;
    let (_, v) = hold.await.unwrap();
    assert_eq!(v["ended"], "completed", "{v}");
    cleanup_db(&path);
}

#[tokio::test]
async fn takeover_register_lists_held_items_and_wait_continues_in_progress_work() {
    let (app, path) = app_live(300, 120);
    let reg = |name: &'static str| {
        let app = app.clone();
        async move { post(&app, "/api/register", json!({"name": name, "project": "p1", "role": "dev"})).await.1 }
    };
    let r = reg("dev-1").await;
    assert_eq!(r["held"], json!([]), "a new session holds nothing");
    create(&app, "A").await;

    // picked but not confirmed: re-delivered as before, not a continuation
    let (_, w) = get(&app, "/api/wait?name=dev-1").await;
    assert_eq!(w["task"]["id"], "T-1");
    assert!(w.get("continuation").is_none() || w["continuation"] == false, "{w}");
    let r = reg("dev-1").await;
    assert_eq!(r["held"].as_array().unwrap().len(), 1);
    assert_eq!((r["held"][0]["id"].clone(), r["held"][0]["status"].clone()), (json!("T-1"), json!("in_progress")));

    // in progress: register says so and wait returns it as a continuation
    post(&app, "/api/tasks/T-1/start", json!({"name": "dev-1", "branch": "m", "folder": "/w"})).await;
    let r = reg("dev-1").await; // the session restarted and registers again under the same name
    assert_eq!((r["held"][0]["id"].clone(), r["held"][0]["status"].clone()), (json!("T-1"), json!("in_progress")));
    let (_, w) = get(&app, "/api/wait?name=dev-1").await;
    assert_eq!((w["task"]["id"].clone(), w["task"]["status"].clone(), w["continuation"].clone()), (json!("T-1"), json!("in_progress"), json!(true)), "{w}");
    // another session does not see it
    register(&app, "dev-2", "dev").await;
    let (_, w2) = get(&app, "/api/wait?name=dev-2").await;
    assert_eq!(w2, json!({"timeout": true}));
    // the holder is listed with what it holds
    let sess = session_state(&app, "dev-1").await;
    assert_eq!(sess["held"], json!(["T-1"]));
    assert_eq!(session_state(&app, "dev-2").await["held"], json!([]));

    // finished: nothing held, nothing to continue
    post(&app, "/api/tasks/T-1/complete", json!({"name": "dev-1", "feedback": "f"})).await;
    let r = reg("dev-1").await;
    assert_eq!(r["held"], json!([]));
    let (_, w) = get(&app, "/api/wait?name=dev-1").await;
    assert_eq!(w, json!({"timeout": true}));
    // the tokens: the register answer keeps its old fields
    assert!(r["prompt"].is_string() && r["name"] == "dev-1");
    cleanup_db(&path);
}

// ---------- session identity and the display name ----------

#[tokio::test]
async fn a_second_live_session_with_another_key_is_refused_unless_it_takes_over() {
    let app = app(4000);
    let reg = |key: Option<&'static str>, takeover: bool, display: Option<&'static str>| {
        let app = app.clone();
        async move {
            let mut body = json!({"name": "dev-1", "project": "p1", "role": "dev", "takeover": takeover});
            if let Some(k) = key {
                body["session_key"] = json!(k);
            }
            if let Some(d) = display {
                body["display_name"] = json!(d);
            }
            post(&app, "/api/register", body).await
        }
    };
    let (s, v) = reg(Some("key-A"), false, Some("Dev")).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["display_name"], "Dev");

    // key-A is listening
    let waiter = {
        let app = app.clone();
        tokio::spawn(common::within(async move { get(&app, "/api/wait?name=dev-1&session_key=key-A").await }))
    };
    tokio::time::sleep(Duration::from_millis(300)).await;

    let (s, v) = reg(Some("key-B"), false, None).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["error"], "dev-1 is in use by another live session; pick another name or pass --takeover");
    let (s, _) = reg(Some("key-A"), false, None).await; // the same key is the normal re-registration
    assert_eq!(s, StatusCode::OK);
    let (s, _) = reg(None, false, None).await; // no key: allowed
    assert_eq!(s, StatusCode::OK);
    assert!(!waiter.is_finished(), "the refused registrations did not disturb the live session");

    // a takeover replaces the key; the old session's open wait is ended with a conflict at once
    let started = std::time::Instant::now();
    let (s, v) = reg(Some("key-B"), true, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["display_name"], "Dev", "the display name survives a registration without one");
    let (s, v) = waiter.await.unwrap();
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert!(v["error"].as_str().unwrap().contains("another session"), "{v}");
    assert!(started.elapsed() < Duration::from_millis(2500), "ended after {:?}", started.elapsed());

    // the old key cannot wait or hold under that name any more; the new one can
    let (s, _) = get(&app, "/api/wait?name=dev-1&session_key=key-A").await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, _) = get(&app, "/api/hold?name=dev-1&task=T-1&session_key=key-A").await;
    assert!(s == StatusCode::CONFLICT || s == StatusCode::NOT_FOUND, "{s}");
    let (s, v) = get(&app, "/api/wait?name=dev-1&session_key=key-B").await;
    assert_eq!((s, v), (StatusCode::OK, json!({"timeout": true})));
}

#[tokio::test]
async fn the_display_name_is_listed_and_can_be_set_explicitly() {
    let app = app(300);
    post(&app, "/api/register", json!({"name": "dev-1", "project": "p1", "role": "dev", "session_key": "key-A"})).await;
    post(&app, "/api/register", json!({"name": "dev-2", "project": "p1", "role": "dev", "display_name": "Named at register"})).await;
    let (_, sessions) = get(&app, "/api/sessions").await;
    let display = |name: &str, sessions: &Value| sessions.as_array().unwrap().iter().find(|s| s["name"] == name).unwrap()["display_name"].clone();
    assert_eq!(display("dev-1", &sessions), "dev-1", "nothing given: the session name");
    assert_eq!(display("dev-2", &sessions), "Named at register");

    let (s, v) = post(&app, "/api/sessions/dev-1/display", json!({"display_name": "Backend dev", "session_key": "key-A"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["name"].clone(), v["display_name"].clone()), (json!("dev-1"), json!("Backend dev")));
    let (_, sessions) = get(&app, "/api/sessions").await;
    assert_eq!(display("dev-1", &sessions), "Backend dev");
    // no key is allowed (an explicit rename by the person); a different key is not
    let (s, _) = post(&app, "/api/sessions/dev-1/display", json!({"display_name": "By the person"})).await;
    assert_eq!(s, StatusCode::OK);
    let (s, v) = post(&app, "/api/sessions/dev-1/display", json!({"display_name": "Hijack", "session_key": "key-Z"})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    let (s, _) = post(&app, "/api/sessions/dev-1/display", json!({"display_name": "   "})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = post(&app, "/api/sessions/ghost/display", json!({"display_name": "x"})).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = post(&app, "/api/register", json!({"name": "dev-3", "project": "p1", "role": "dev", "display_name": ""})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (_, sessions) = get(&app, "/api/sessions").await;
    assert_eq!(display("dev-1", &sessions), "By the person");
    assert_eq!(sessions.as_array().unwrap().len(), 2, "the refused registration left nothing behind");
}
