//! A blocked hand-in over HTTP (T-118): the developer hands its item in as blocked with its question; the reviewer
//! is woken with the item marked as blocked; the reviewer's reject sends the item back to the same developer, and the
//! history says `answered`, not `rejected`, so no review round is counted. One test, with the shared deadline.


use crate::common::request_json_without_timeout_with_test_token as call;
use axum::http::{Method, StatusCode};
use crate::common::within;
use drtasks_server::app::{router, AppState};
use drtasks_server::db::Db;
use serde_json::{json};
use std::path::PathBuf;
use std::time::Duration;

const TOKEN: &str = "test-token";

#[tokio::test]
async fn a_blocked_question_goes_to_the_reviewer_and_the_answer_goes_back_to_the_same_developer() {
    let mut db = Db::open(":memory:").unwrap();
    db.register(Some("dev-1"), "p1", "dev").unwrap();
    db.register(Some("rev-1"), "p1", "reviewer").unwrap();
    let app = router(AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent"), Duration::from_secs(10)));

    let (status, created) = call(
        &app,
        Method::POST,
        "/api/tasks",
        Some(json!({"ready": true, "owner_role": "architect", "reviewer_role": "reviewer", "project": "p1", "title": "one", "assignee_role": "dev"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_string();

    // the developer takes it and hands it in as blocked, with the question as the feedback
    let (_, got) = within(call(&app, Method::GET, "/api/wait?name=dev-1&secs=1", None)).await;
    assert_eq!(got["task"]["id"], id, "{got}");
    let (status, _) = call(&app, Method::POST, &format!("/api/tasks/{id}/start"), Some(json!({"name": "dev-1", "branch": "master", "folder": "/w"}))).await;
    assert_eq!(status, StatusCode::OK);
    let (status, handed) = call(
        &app,
        Method::POST,
        &format!("/api/tasks/{id}/complete"),
        Some(json!({"name": "dev-1", "feedback": "which table do I use?", "blocked": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{handed}");
    assert_eq!(handed["status"], "in_review");
    assert_eq!(handed["blocked"], true, "{handed}");

    // the reviewer is woken with it, marked as blocked
    let (_, review) = within(call(&app, Method::GET, "/api/wait?name=rev-1&secs=1", None)).await;
    assert_eq!(review["task"]["id"], id, "{review}");
    assert_eq!(review["task"]["status"], "reviewing", "{review}");
    assert_eq!(review["task"]["blocked"], true, "{review}");

    // the reviewer answers: the item goes back to the same developer, and no review round is counted
    let (status, answered) =
        call(&app, Method::POST, &format!("/api/tasks/{id}/reject"), Some(json!({"name": "rev-1", "comment": "use the users table"}))).await;
    assert_eq!(status, StatusCode::OK, "{answered}");
    assert_eq!(answered["status"], "todo");
    assert_eq!(answered["blocked"], false);
    let (_, back) = within(call(&app, Method::GET, "/api/wait?name=dev-1&secs=1", None)).await;
    assert_eq!(back["task"]["id"], id, "{back}");
    let (_, detail) = call(&app, Method::GET, &format!("/api/tasks/{id}"), None).await;
    let kinds: Vec<&str> = detail["events"].as_array().unwrap().iter().map(|e| e["kind"].as_str().unwrap()).collect();
    assert!(kinds.contains(&"blocked") && kinds.contains(&"answered"), "{kinds:?}");
    assert!(!kinds.contains(&"rejected"), "an answer is not a rejection: {kinds:?}");
}
