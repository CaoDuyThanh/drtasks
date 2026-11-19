//! Why a review waits (T-60): a reviewer is reachable while it has an open `wait` or `hold`. A
//! connected reviewer that is busy with other work keeps the review waiting without alarm; a review
//! that nobody can take says why (no reviewer connected, the pinned agent is not connected, or the
//! only eligible reviewer is the implementer). The reason goes as soon as a reviewer starts listening.

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use drtasks_server::app::{router, AppState};
use drtasks_server::db::{Db, RegisterOptions};
use drtasks_types::{NewTask, Task};
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

const TOKEN: &str = "test-token";

/// Sessions: dev-1 and rev-1, rev-2 in project p1 (dev, reviewer, reviewer); dev-9 alone in p2 (dev).
fn setup() -> Db {
    let mut db = Db::open(":memory:").unwrap();
    for (name, project, role) in [("dev-1", "p1", "dev"), ("rev-1", "p1", "reviewer"), ("rev-2", "p1", "reviewer"), ("dev-9", "p2", "dev")] {
        db.register_with(
            Some(name),
            project,
            role,
            &RegisterOptions { session_key: Some(format!("key-{name}")), ..Default::default() },
        )
        .unwrap();
    }
    db
}

fn item(project: &str, title: &str, reviewer_role: &str) -> NewTask {
    NewTask { ready: true,
        owner_role: Some("architect".into()),
        project: project.into(),
        title: title.into(),
        assignee_role: "dev".into(),
        points: Some(1.0),
        reviewer_role: Some(reviewer_role.into()),
        ..Default::default()
    }
}

/// The implementer takes the oldest item of its queue, works it and completes it: it is in review.
fn finish(db: &mut Db, implementer: &str) -> Task {
    let got = db.claim_for(implementer).unwrap().expect("an item for the implementer");
    db.start(&got.id, implementer, "m", "/w").unwrap();
    db.complete(&got.id, implementer, "done").unwrap();
    db.get_task(&got.id).unwrap().0
}

/// The computed reason of an item: (reason, pinned agent).
fn reason(db: &Db, id: &str) -> Option<(String, Option<String>)> {
    db.get_task(id).unwrap().0.waiting.map(|w| (w.reason, w.agent))
}

fn pair(reason: &str, agent: Option<&str>) -> Option<(String, Option<String>)> {
    Some((reason.to_string(), agent.map(str::to_string)))
}

#[test]
fn with_no_reviewer_connected_the_review_says_so_and_the_reason_goes_when_one_starts_listening() {
    let mut db = setup();
    let t = db.create_task(item("p1", "A", "reviewer")).unwrap();
    assert_eq!(finish(&mut db, "dev-1").status, "in_review");
    let w = db.get_task(&t.id).unwrap().0.waiting.expect("it waits");
    assert_eq!((w.reason.as_str(), w.role.as_str(), w.agent), ("no_reviewer_connected", "reviewer", None));
    // rev-1 starts listening: the reason is gone and the review is handed to it
    let live = db.live();
    let guard = live.wait_guard("rev-1");
    assert!(reason(&db, &t.id).is_none(), "a listening reviewer will take it");
    let got = db.claim_for_listening("rev-1", &live.waiting()).unwrap().expect("handed out");
    assert_eq!(got.id, t.id);
    drop(guard);
}

#[test]
fn the_list_and_the_task_payload_carry_the_review_reason_and_the_api_serves_it() {
    let mut db = setup();
    let t = db.create_task(item("p1", "A", "reviewer")).unwrap();
    finish(&mut db, "dev-1");
    let listed = db.list_tasks(None, None).unwrap();
    let w = listed.iter().find(|x| x.id == t.id).unwrap().waiting.clone().unwrap();
    assert_eq!((w.reason.as_str(), w.role.as_str()), ("no_reviewer_connected", "reviewer"));
    let payload = serde_json::to_value(db.get_task(&t.id).unwrap().0).unwrap();
    assert_eq!(payload["waiting"]["reason"], "no_reviewer_connected");
    assert_eq!(payload["waiting"]["role"], "reviewer");
}

// ---------- the HTTP payloads that the CLI, MCP and the web UI read ----------

async fn call(app: &axum::Router, uri: &str, token: bool) -> (StatusCode, Value) {
    let mut req = Request::builder().method(Method::GET).uri(uri);
    if token {
        req = req.header("authorization", format!("Bearer {TOKEN}"));
    }
    let resp = common::within(app.clone().oneshot(req.body(Body::empty()).unwrap())).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn the_api_payloads_of_a_waiting_review_carry_its_reason() {
    let mut db = setup();
    let t = db.create_task(item("p1", "A", "reviewer")).unwrap();
    finish(&mut db, "dev-1");
    let state = AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent"), Duration::from_millis(200));
    let app = router(state);
    for uri in ["/api/tasks", "/ui/api/tasks"] {
        let (s, list) = call(&app, uri, uri.starts_with("/api")).await;
        assert_eq!(s, StatusCode::OK, "{uri}");
        let row = list.as_array().unwrap().iter().find(|x| x["id"] == t.id.as_str()).unwrap();
        assert_eq!(row["waiting"]["reason"], "no_reviewer_connected", "{uri}");
        assert_eq!(row["waiting"]["role"], "reviewer", "{uri}");
    }
}
