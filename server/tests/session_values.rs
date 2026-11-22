//! T-74: a session's model and effort, each with the time it was last set. Missing stays unknown;
//! a value set more than 24 hours ago is stale (checked with the test clock). The validation and the
//! trimming are plain unit tests in `db.rs`; these tests cover the database wiring and the HTTP route.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use drtasks_server::app::{router, AppState};
use drtasks_server::db::{Db, DbError, RegisterOptions};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;
use tower::ServiceExt;

const TOKEN: &str = "test-token";

fn setup() -> Db {
    let mut db = Db::open(":memory:").unwrap();
    db.clock().freeze();
    db.register_with(
        Some("dev-1"),
        "p1",
        "dev",
        &RegisterOptions { model: Some("m1".into()), effort: Some("high".into()), session_key: Some("key-dev-1".into()), ..Default::default() },
    )
    .unwrap();
    db.register_with(Some("dev-2"), "p1", "dev", &RegisterOptions::default()).unwrap();
    db
}

fn session(db: &Db, name: &str) -> drtasks_types::Session {
    db.list_sessions().unwrap().into_iter().find(|s| s.name == name).unwrap()
}

#[test]
fn register_stores_the_model_and_the_effort_with_their_times_and_missing_stays_unknown() {
    let db = setup();
    let s = session(&db, "dev-1");
    assert_eq!((s.model.as_deref(), s.effort.as_deref()), (Some("m1"), Some("high")));
    assert!(s.model_updated_at.is_some() && s.effort_updated_at.is_some(), "each value has its time");
    assert!(!s.model_stale && !s.effort_stale);
    let unknown = session(&db, "dev-2");
    assert_eq!((unknown.model, unknown.effort), (None, None), "never guessed");
    assert_eq!((unknown.model_updated_at, unknown.effort_updated_at), (None, None));
}

#[test]
fn a_register_without_the_values_keeps_the_stored_ones() {
    let mut db = setup();
    db.register_with(Some("dev-1"), "p1", "dev", &RegisterOptions::default()).unwrap();
    let s = session(&db, "dev-1");
    assert_eq!((s.model.as_deref(), s.effort.as_deref()), (Some("m1"), Some("high")));
}

#[test]
fn sessions_set_changes_one_value_and_its_time_and_leaves_the_other_untouched() {
    let mut db = setup();
    let before = session(&db, "dev-1");
    db.clock().advance(120.0);
    let after = db.set_values("dev-1", None, Some("low"), Some("key-dev-1")).unwrap();
    assert_eq!(after.effort.as_deref(), Some("low"));
    assert_ne!(after.effort_updated_at, before.effort_updated_at, "the effort's time moved");
    assert_eq!((after.model.as_deref(), after.model_updated_at), (before.model.as_deref(), before.model_updated_at), "the model is untouched");
    assert!(matches!(db.set_values("dev-1", None, None, None), Err(DbError::Invalid(_))), "nothing to set is refused");
    assert!(matches!(db.set_values("dev-1", None, Some("low"), Some("another-key")), Err(DbError::Conflict(_))), "a wrong key is refused");
}

#[test]
fn session_value_and_account_routes_accept_the_stable_identity() {
    let mut db = setup();
    let id = session(&db, "dev-1").id;
    let updated = db.set_values(&id, Some("m2"), None, None).unwrap();
    assert_eq!(updated.id, id);
    assert_eq!(updated.model.as_deref(), Some("m2"));
    let linked = db.set_account(&id, "codex-team", Some("openai"), None).unwrap();
    assert_eq!(linked.id, id);
    assert_eq!(linked.account_label.as_deref(), Some("codex-team"));
    let renamed = db.set_display_name(&id, "Developer One", None).unwrap();
    assert_eq!(renamed.id, id);
    assert_eq!(renamed.display_name, "Developer One");
}

#[test]
fn a_value_older_than_24_hours_is_stale_by_the_test_clock_and_setting_it_again_makes_it_fresh() {
    let mut db = setup();
    db.clock().advance(23.0 * 3600.0);
    assert!(!session(&db, "dev-1").effort_stale, "23 hours is not stale");
    db.clock().advance(2.0 * 3600.0);
    let s = session(&db, "dev-1");
    assert!(s.effort_stale && s.model_stale, "25 hours is stale");
    db.set_values("dev-1", None, Some("high"), None).unwrap();
    let s = session(&db, "dev-1");
    assert!(!s.effort_stale, "set again: fresh");
    assert!(s.model_stale, "the model was not set again: still stale");
}

// ---------- the HTTP route and the payload ----------

fn app(db: Db) -> axum::Router {
    router(AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent"), Duration::from_millis(50)))
}

async fn call(app: &axum::Router, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(uri).header("authorization", format!("Bearer {TOKEN}"));
    let body = match body {
        Some(v) => {
            req = req.header("content-type", "application/json");
            Body::from(serde_json::to_vec(&v).unwrap())
        }
        None => Body::empty(),
    };
    let resp = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn the_values_route_sets_one_value_and_the_payload_carries_them() {
    let app = app(setup());
    let (s, v) = call(&app, Method::POST, "/api/sessions/dev-1/values", Some(json!({"model": "m2", "session_key": "key-dev-1"}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["model"].clone(), v["effort"].clone()), (json!("m2"), json!("high")));
    let (_, list) = call(&app, Method::GET, "/api/sessions", None).await;
    let row = list.as_array().unwrap().iter().find(|x| x["name"] == "dev-1").unwrap();
    assert_eq!((row["model"].clone(), row["effort"].clone(), row["effort_stale"].clone()), (json!("m2"), json!("high"), json!(false)));
    assert!(row["model_updated_at"].is_string() && row["effort_updated_at"].is_string());
    // no values to set: refused with a message
    let (s, v) = call(&app, Method::POST, "/api/sessions/dev-1/values", Some(json!({}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
}
