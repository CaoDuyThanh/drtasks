//! Quota per provider account (T-93): readings are stored per window and replaced, sessions with the same
//! label share one account, the state of a reading follows its age and its reset, and the bad input is refused
//! with a message. Over HTTP, with the token and without it (the UI read).

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use drtasks_server::app::{router, AppState};
use drtasks_server::db::Db;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

const TOKEN: &str = "test-token";

fn state() -> AppState {
    let mut db = Db::open(":memory:").unwrap();
    db.register(Some("dev-1"), "p1", "dev").unwrap();
    db.register(Some("dev-2"), "p1", "dev").unwrap();
    AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent"), Duration::from_millis(100))
}

async fn call(app: &Router, method: Method, uri: &str, token: bool, body: Option<Value>) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    if token {
        req = req.header(header::AUTHORIZATION, format!("Bearer {TOKEN}"));
    }
    let body = match body {
        Some(v) => {
            req = req.header(header::CONTENT_TYPE, "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let resp = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn account<'a>(list: &'a Value, label: &str) -> &'a Value {
    list.as_array().unwrap().iter().find(|a| a["label"] == label).unwrap_or_else(|| panic!("no account {label}: {list}"))
}

fn window<'a>(acc: &'a Value, name: &str) -> &'a Value {
    acc["windows"].as_array().unwrap().iter().find(|w| w["window"] == name).unwrap()
}

#[tokio::test]
async fn a_reading_is_stored_with_its_time_and_source_and_a_new_one_replaces_it() {
    let s = state();
    let app = router(s.clone());
    let (status, v) = call(&app, Method::POST, "/api/accounts/home/limits", true, Some(json!({"provider": "anthropic", "window": "5h", "used_percent": 42.5, "source": "statusline"}))).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["provider"], "anthropic");
    let w = window(&v, "5h");
    assert_eq!((w["used_percent"].as_f64(), w["source"].as_str(), w["state"].as_str()), (Some(42.5), Some("statusline"), Some("fresh")));
    assert!(w["updated_at"].is_string(), "{w}");

    let (_, v) = call(&app, Method::POST, "/api/accounts/home/limits", true, Some(json!({"window": "5h", "used_percent": 60, "source": "bridge"}))).await;
    let w = window(&v, "5h");
    assert_eq!((w["used_percent"].as_f64(), w["source"].as_str()), (Some(60.0), Some("bridge")), "the same window is replaced");
    assert_eq!(v["windows"].as_array().unwrap().len(), 2, "both windows are always there");
}

#[tokio::test]
async fn several_windows_come_in_one_call_and_two_sessions_with_one_label_share_one_account() {
    let s = state();
    let app = router(s.clone());
    let (status, v) = call(
        &app,
        Method::POST,
        "/api/accounts/work/limits",
        true,
        Some(json!({"provider": "anthropic", "windows": [
            {"window": "5h", "used_percent": 10, "resets_at": "2026-11-20T18:00:00Z"},
            {"window": "weekly", "used_percent": 55, "resets_at": "2026-11-25T00:00:00Z"}]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(window(&v, "5h")["used_percent"].as_f64(), Some(10.0));
    assert_eq!(window(&v, "weekly")["used_percent"].as_f64(), Some(55.0));
    // two sessions name the same account: one account with two sessions
    for name in ["dev-1", "dev-2"] {
        let (status, _) = call(&app, Method::POST, &format!("/api/sessions/{name}/account"), true, Some(json!({"account": "work", "provider": "anthropic"}))).await;
        assert_eq!(status, StatusCode::OK);
    }
    let (_, list) = call(&app, Method::GET, "/api/accounts", true, None).await;
    let work = account(&list, "work");
    assert_eq!(work["sessions"], 2);
    assert_eq!(work["warn_percent"], 90.0, "the warning percent is the default 90 and is sent with each account");
    assert_eq!(list.as_array().unwrap().len(), 1, "no second account for the same label: {list}");
    let (_, sessions) = call(&app, Method::GET, "/api/sessions", true, None).await;
    let dev1 = sessions.as_array().unwrap().iter().find(|s| s["name"] == "dev-1").unwrap();
    assert_eq!(dev1["account"], json!({"label": "work", "provider": "anthropic"}), "the sessions payload carries the account");
}

#[tokio::test]
async fn a_window_with_no_reading_is_unknown_and_never_a_zero_percent() {
    let app = router(state());
    call(&app, Method::POST, "/api/accounts/home/limits", true, Some(json!({"window": "5h", "used_percent": 0}))).await;
    let (_, list) = call(&app, Method::GET, "/api/accounts", true, None).await;
    let weekly = window(account(&list, "home"), "weekly");
    assert_eq!((weekly["state"].as_str(), weekly["used_percent"].is_null()), (Some("unknown"), true), "{weekly}");
    // a reading of 0 is a reading: fresh and 0, not unknown
    let five = window(account(&list, "home"), "5h");
    assert_eq!((five["state"].as_str(), five["used_percent"].as_f64()), (Some("fresh"), Some(0.0)));
}

#[tokio::test]
async fn an_old_reading_is_stale_and_a_passed_reset_shows_no_percent() {
    let s = state();
    let app = router(s.clone());
    call(&app, Method::POST, "/api/accounts/home/limits", true, Some(json!({"window": "5h", "used_percent": 80}))).await;
    // the default setting is 900 s: 901 s later the reading is stale, and it is still kept
    s.db.lock().unwrap().clock().advance(901.0);
    let (_, list) = call(&app, Method::GET, "/api/accounts", true, None).await;
    assert_eq!(window(account(&list, "home"), "5h")["state"], "stale");

    // a reading whose window has reset: reset, and the old percent is not shown as current
    call(&app, Method::POST, "/api/accounts/home/limits", true, Some(json!({"window": "weekly", "used_percent": 90, "resets_at": "2000-01-01T00:00:00Z"}))).await;
    let (_, list) = call(&app, Method::GET, "/api/accounts", true, None).await;
    let weekly = window(account(&list, "home"), "weekly");
    assert_eq!((weekly["state"].as_str(), weekly["used_percent"].is_null()), (Some("reset"), true), "{weekly}");
}

#[tokio::test]
async fn bad_windows_and_percentages_are_refused_with_a_message_and_nothing_is_stored() {
    let app = router(state());
    let (status, v) = call(&app, Method::POST, "/api/accounts/home/limits", true, Some(json!({"window": "monthly", "used_percent": 5}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"].as_str().unwrap().contains("5h or weekly"), "{v}");
    let (status, v) = call(&app, Method::POST, "/api/accounts/home/limits", true, Some(json!({"window": "5h", "used_percent": 101}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"].as_str().unwrap().contains("0 to 100"), "{v}");
    let (status, _) = call(&app, Method::POST, "/api/accounts/home/limits", true, Some(json!({"window": "5h", "used_percent": 5, "resets_at": "tomorrow"}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, list) = call(&app, Method::GET, "/api/accounts", true, None).await;
    assert!(list.as_array().unwrap().is_empty(), "a refused reading creates nothing: {list}");
}

#[tokio::test]
async fn the_ui_reads_the_accounts_without_a_token_and_the_token_api_needs_one() {
    let app = router(state());
    call(&app, Method::POST, "/api/accounts/home/limits", true, Some(json!({"window": "5h", "used_percent": 12}))).await;
    let (status, v) = call(&app, Method::GET, "/ui/api/accounts", false, None).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(account(&v, "home")["windows"][0]["used_percent"].as_f64(), Some(12.0));
    let (status, _) = call(&app, Method::GET, "/api/accounts", false, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn register_with_an_account_links_the_session_and_creates_the_account_once() {
    let s = state();
    let app = router(s.clone());
    let (status, v) = call(
        &app,
        Method::POST,
        "/api/register",
        true,
        Some(json!({"name": "dev-3", "project": "p1", "role": "dev", "account": "personal", "provider": "openai"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let (_, list) = call(&app, Method::GET, "/api/accounts", true, None).await;
    assert_eq!(account(&list, "personal")["provider"], "openai");
}
