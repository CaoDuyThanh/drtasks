//! T-25: a `wait` or `hold` connection that opens or closes is announced on the UI change stream
//! (the version counter behind `/ui/events`), debounced so a flurry cannot flood it.

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use drtasks_server::app::{router, AppState};
use drtasks_server::db::Db;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

const TOKEN: &str = "test-token";

fn state() -> AppState {
    let db = Db::open(":memory:").unwrap();
    AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent-prompts-dir"), Duration::from_secs(30))
}

fn version(s: &AppState) -> u64 {
    *s.changes.borrow()
}

async fn until(s: &AppState, what: &str, ok: impl Fn(u64) -> bool) -> u64 {
    for _ in 0..200 {
        let v = version(s);
        if ok(v) {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{what}: the version stayed at {}", version(s));
}

async fn call(app: &Router, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(uri).header("authorization", format!("Bearer {TOKEN}"));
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

/// Read the event stream until `seen` contains `needle` (5 s at most).
async fn read_until<S>(stream: &mut S, seen: &mut String, needle: &str)
where
    S: futures_util::Stream<Item = Result<axum::body::Bytes, axum::Error>> + Unpin,
{
    tokio::time::timeout(Duration::from_secs(5), async {
        while !seen.contains(needle) {
            let chunk = stream.next().await.unwrap().unwrap();
            seen.push_str(std::str::from_utf8(&chunk).unwrap());
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {needle:?} within 5 s; got {seen:?}"));
}

async fn register(app: &Router, name: &str) {
    let (s, _) = call(app, Method::POST, "/api/register", Some(json!({"name": name, "project": "p1", "role": "dev"}))).await;
    assert_eq!(s, StatusCode::OK);
}

/// dev-1 registered and holding T-1 (picked and confirmed), set up directly in the database so
/// that no route (and no bump) is involved.
fn dev_holding_a_task(s: &AppState) {
    let mut db = s.db.lock().unwrap();
    db.register(Some("dev-1"), "p1", "dev").unwrap();
    db.create_task(drtasks_types::NewTask { ready: true, owner_role: Some("architect".into()),
        project: "p1".into(),
        title: "A".into(),
        assignee_role: "dev".into(),
        ..Default::default()
    })
    .unwrap();
    db.claim_for("dev-1").unwrap().unwrap();
    db.start("T-1", "dev-1", "m", "/w").unwrap();
}

#[tokio::test]
async fn opening_and_closing_a_wait_bumps_the_version() {
    let s = state();
    let app = router(s.clone());
    register(&app, "dev-1").await;
    tokio::time::sleep(Duration::from_millis(300)).await; // let the register bump settle
    let v0 = version(&s);

    let wait = {
        let app = app.clone();
        tokio::spawn(common::within(async move { call(&app, Method::GET, "/api/wait?name=dev-1", None).await }))
    };
    let v1 = until(&s, "opening a wait", |v| v > v0).await;
    assert!(s.live.waiting().contains("dev-1"));

    tokio::time::sleep(Duration::from_millis(300)).await; // outside the debounce window
    wait.abort();
    let _ = wait.await;
    let v2 = until(&s, "closing a wait", |v| v > v1).await;
    assert!(v2 > v1);
    assert!(!s.live.waiting().contains("dev-1"), "the guard dropped with the connection");
}

#[tokio::test]
async fn opening_and_closing_a_hold_bumps_the_version() {
    let s = state();
    let app = router(s.clone());
    dev_holding_a_task(&s);
    let v0 = version(&s);

    let hold = {
        let app = app.clone();
        tokio::spawn(common::within(async move { call(&app, Method::GET, "/api/hold?name=dev-1&task=T-1", None).await }))
    };
    let v1 = until(&s, "opening a hold", |v| v > v0).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    hold.abort();
    let _ = hold.await;
    until(&s, "closing a hold", |v| v > v1).await;
}

#[tokio::test]
async fn a_wait_that_ends_by_itself_is_announced_too() {
    // a wait that times out closes its connection as well
    let db = Db::open(":memory:").unwrap();
    let s = AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent"), Duration::from_millis(200));
    let app = router(s.clone());
    register(&app, "dev-1").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let v0 = version(&s);
    let (st, v) = call(&app, Method::GET, "/api/wait?name=dev-1", None).await;
    assert_eq!((st, v), (StatusCode::OK, json!({"timeout": true})), "the long-poll answer is unchanged");
    assert!(version(&s) > v0, "open and close of a finished wait were announced");
}

#[tokio::test]
async fn a_burst_of_opens_and_closes_makes_a_small_bounded_number_of_bumps() {
    let s = state();
    let v0 = version(&s);
    let started = std::time::Instant::now();
    for i in 0..100 {
        let g = s.live.wait_guard(&format!("s-{}", i % 3));
        let h = s.live.hold_guard("s-h");
        drop(h);
        drop(g);
    }
    let burst = started.elapsed();
    let after_burst = version(&s);
    assert!(after_burst > v0, "the first event is announced at once");
    tokio::time::sleep(Duration::from_millis(700)).await;
    let end = version(&s);
    // normally the whole burst is inside one 250 ms window: a leading and a trailing bump. A
    // descheduled test process may stretch it over more windows; the bound grows with them.
    let windows = burst.as_millis() as u64 / 250 + 1;
    assert!(end - v0 <= 2 * windows + 1, "400 events in {burst:?} produced {} bumps", end - v0);
    if burst < Duration::from_millis(200) {
        assert!(end > after_burst, "the end of the burst is announced too, after the window (a trailing bump)");
    }
    // nothing more happens afterwards
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(version(&s), end);
}

#[tokio::test]
async fn bumps_are_at_most_one_per_window_over_a_longer_flurry() {
    let s = state();
    let v0 = version(&s);
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_millis(1000) {
        drop(s.live.wait_guard("a"));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let flurry = start.elapsed();
    tokio::time::sleep(Duration::from_millis(400)).await;
    let bumps = version(&s) - v0;
    // At most one bump per 250 ms window (and the edge ones): the bound follows the time the flurry
    // REALLY took (a busy machine stretches it), not a fixed 1 s. At least the leading and the
    // trailing bump are always there.
    let windows = flurry.as_millis() as u64 / 250 + 1;
    assert!(bumps >= 2, "{bumps} bumps for a flurry of {flurry:?}");
    assert!(bumps <= 2 * windows + 1, "{bumps} bumps for a flurry of {flurry:?} ({windows} windows)");
}

#[tokio::test]
async fn an_sse_client_receives_a_change_when_a_session_starts_listening() {
    let s = state();
    let app = router(s.clone());
    register(&app, "dev-1").await;
    tokio::time::sleep(Duration::from_millis(300)).await;

    let resp = app
        .clone()
        .oneshot(Request::builder().uri("/ui/events").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let mut stream = resp.into_body().into_data_stream();
    let mut seen = String::new();
    read_until(&mut stream, &mut seen, "event: hello\n").await;
    assert!(!seen.contains("event: change"), "nothing changed yet: {seen:?}");

    // a session starts listening: no state-changing route was called
    let waiter = {
        let app = app.clone();
        tokio::spawn(common::within(async move { call(&app, Method::GET, "/api/wait?name=dev-1", None).await }))
    };
    read_until(&mut stream, &mut seen, "event: change\ndata: ").await;
    seen.clear();
    // and when it stops
    tokio::time::sleep(Duration::from_millis(300)).await;
    waiter.abort();
    let _ = waiter.await;
    read_until(&mut stream, &mut seen, "event: change\ndata: ").await;
    // the payload is still only the version number
    let data = seen.split("data: ").nth(1).unwrap().split("\n\n").next().unwrap().to_string();
    assert!(data.parse::<u64>().is_ok(), "{data:?}");
}

#[test]
fn without_a_runtime_and_without_receivers_nothing_panics() {
    // no tokio runtime here, and nobody subscribed to the change stream
    let s = state();
    let v0 = version(&s);
    for _ in 0..50 {
        drop(s.live.wait_guard("a"));
        drop(s.live.hold_guard("b"));
    }
    assert!(version(&s) > v0, "without a runtime to time a trailing bump the changes are announced at once");
}

#[tokio::test]
async fn a_second_session_name_counts_per_connection_not_per_name() {
    // two connections of one session: both opens and both closes are events, and the guards still
    // keep the session counted as connected until the last one is gone
    let s = state();
    let g1 = s.live.wait_guard("a");
    let g2 = s.live.wait_guard("a");
    drop(g1);
    assert!(s.live.waiting().contains("a"));
    drop(g2);
    assert!(!s.live.waiting().contains("a"));
}
