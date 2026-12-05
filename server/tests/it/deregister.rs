//! `drtasks deregister` over HTTP (T-112): a session that leaves gives its item back to the queue, its Codex thread
//! is cleared, its open wait ends with `deregistered` and its next wait gets no work, the row stays (idle) and a
//! second call is not an error. Registering again brings it back to work. One test, with the shared deadline.


use crate::common::request_json_without_timeout_with_test_token as call;
use axum::http::{Method, StatusCode};
use crate::common::within;
use drtasks_server::app::{router, AppState};
use drtasks_server::db::{Db, RegisterOptions};
use serde_json::{json};
use std::path::PathBuf;
use std::time::Duration;

const TOKEN: &str = "test-token";

#[tokio::test]
async fn a_session_that_deregisters_gives_its_item_back_and_its_waits_end_until_it_registers_again() {
    // a long window, so that an open wait can only end because the session left
    let mut db = Db::open(":memory:").unwrap();
    db.register_with(
        Some("codex-1"),
        "p1",
        "dev",
        &RegisterOptions { codex_thread: Some("thr-1".into()), ..RegisterOptions::default() },
    )
    .unwrap();
    // another project: the item that codex-1 gives back is not for this session to take
    db.register(Some("dev-2"), "p2", "dev").unwrap();
    let app = router(AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent"), Duration::from_secs(10)));

    // codex-1 takes an item
    let (status, t1) = call(&app, Method::POST, "/api/tasks", Some(json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "one", "assignee_role": "dev"}))).await;
    assert_eq!(status, StatusCode::CREATED, "{t1}");
    let id = t1["id"].as_str().unwrap().to_string();
    let (_, got) = within(call(&app, Method::GET, "/api/wait?name=codex-1&secs=1", None)).await;
    assert_eq!(got["task"]["id"], id, "{got}");

    // it leaves: the item is back in the queue, the thread is cleared, the answer names what was given back
    let (status, out) = call(&app, Method::POST, "/api/sessions/codex-1/deregister", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["released"], json!([id]));
    assert_eq!(out["codex_thread_cleared"], true);
    let (_, task) = call(&app, Method::GET, &format!("/api/tasks/{id}"), None).await;
    assert_eq!(task["task"]["status"], "todo", "{task}");
    let (_, sessions) = call(&app, Method::GET, "/api/sessions", None).await;
    let row = sessions.as_array().unwrap().iter().find(|s| s["name"] == "codex-1").expect("the row stays in the list");
    assert!(row["codex_thread"].is_null(), "idle: no thread: {row}");

    // its next wait gets no work and says so at once
    let (_, after) = within(call(&app, Method::GET, "/api/wait?name=codex-1&secs=1", None)).await;
    assert_eq!(after, json!({"deregistered": true}), "{after}");

    // an open wait of another session ends when it leaves, and it deregisters twice without an error
    let waiting = {
        let app = app.clone();
        tokio::spawn(async move { call(&app, Method::GET, "/api/wait?name=dev-2", None).await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    let (status, _) = call(&app, Method::POST, "/api/sessions/dev-2/deregister", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    let (_, ended) = within(async { waiting.await.unwrap() }).await;
    assert_eq!(ended, json!({"deregistered": true}), "the open wait ends with the answer: {ended}");
    let (status, again) = call(&app, Method::POST, "/api/sessions/dev-2/deregister", Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["released"], json!([]));

    // registering again brings codex-1 back: it takes the item that is in the queue
    let (status, _) = call(&app, Method::POST, "/api/register", Some(json!({"name": "codex-1", "project": "p1", "role": "dev", "codex_thread": "thr-1"}))).await;
    assert_eq!(status, StatusCode::OK);
    let (_, back) = within(call(&app, Method::GET, "/api/wait?name=codex-1&secs=1", None)).await;
    assert_eq!(back["task"]["id"], id, "{back}");
}
