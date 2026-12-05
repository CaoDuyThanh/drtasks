//! HTTP API: JSON routes, bearer-token auth and the long-poll `wait`.

use crate::db::{AssignChange, Db, DbError, HoldState, PendingNote, RegisterOptions, SearchFilters, SearchRequest};
use crate::live::LiveSessions;
use crate::prompts;
use axum::{
    body::Bytes,
    extract::{Path, Query, Request, State},
    http::{header::AUTHORIZATION, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use drtasks_types::{EditTask, NewTask, UsageReport};
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{watch, Notify};
use tokio::time::Instant;

/// How often a waiting request re-checks the queue even without a notification.
const POLL_EVERY: Duration = Duration::from_secs(5);

/// Opening and closing `wait` and `hold` connections bump the UI change counter at most this often.
const CONNECTION_BUMP_WINDOW: Duration = Duration::from_millis(250);

#[derive(Clone)]
pub struct AppState {
    pub db: Arc<Mutex<Db>>,
    pub notify: Arc<Notify>,
    pub token: String,
    pub prompts_dir: PathBuf,
    pub wait_timeout: Duration,
    /// The sessions with an open `wait` or `hold` connection (shared with the database, which
    /// needs it for the takeover rule; the ping goes through the open `hold`).
    pub live: Arc<LiveSessions>,
    /// Version counter of the data: bumped by every state-changing route, watched by the UI's
    /// change stream (`/ui/events`).
    pub changes: Arc<watch::Sender<u64>>,
    /// The built web UI that is served at `/` (`DRTASKS_UI_DIR`, default `/ui`).
    pub ui_dir: PathBuf,
    /// How many items were `stalled` at the last ping check (stalling is computed, so the timer
    /// tells the UI when it changes).
    stalled_seen: Arc<AtomicUsize>,
}

impl AppState {
    pub fn new(db: Db, token: String, prompts_dir: PathBuf, wait_timeout: Duration) -> AppState {
        let live = db.live();
        let changes = Arc::new(watch::channel(0).0);
        // a session that starts or stops listening is a visible change although no route changed
        // anything: announce it on the UI change stream, at most once per CONNECTION_BUMP_WINDOW
        let stream = changes.clone();
        live.on_connection_change(CONNECTION_BUMP_WINDOW, move || stream.send_modify(|v| *v += 1));
        AppState {
            db: Arc::new(Mutex::new(db)),
            notify: Arc::new(Notify::new()),
            token,
            prompts_dir,
            wait_timeout,
            live,
            changes,
            ui_dir: PathBuf::from(
                std::env::var("DRTASKS_UI_DIR").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "/ui".into()),
            ),
            stalled_seen: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Look for items that need a ping, record the pings and hand each to the open `hold` of its
    /// holder (a holder without an open `hold` simply does not receive it). Returns how many pings
    /// were sent. The database lock is held only inside this synchronous function.
    pub fn ping_tick(&self) -> usize {
        let (due, stalled, limits_changed, notices) = {
            let mut db = self.db();
            let limits = match db.limits_tick() {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("limit check failed: {e}");
                    Default::default()
                }
            };
            let limits_changed = !(limits.recovered.is_empty() && limits.taken_back.is_empty() && limits.pins_dropped.is_empty());
            let due = match db.send_due_pings() {
                Ok(due) => due,
                Err(e) => {
                    eprintln!("ping check failed: {e}");
                    return 0;
                }
            };
            // owner roles receive one scheduled digest for unanswered or unclaimed work
            let notices = match db.review_tick() {
                Ok(notices) => notices,
                Err(e) => {
                    eprintln!("attention digest check failed: {e}");
                    Vec::new()
                }
            };
            let stalled = db.list_tasks(None, Some("stalled")).map(|t| t.len()).unwrap_or(0);
            (due, stalled, limits_changed, notices)
        };
        for ping in &due {
            self.live.deliver_ping(&ping.holder_id, &ping.task);
        }
        let stalled_changed = self.stalled_seen.swap(stalled, Ordering::Relaxed) != stalled;
        if limits_changed || !notices.is_empty() {
            self.wake_waiters(); // a recovered session's wait looks at the queue; an owner has a note
        } else if !due.is_empty() {
            self.wake_waiters(); // the open holds look for their ping
        } else if stalled_changed {
            self.bump();
        }
        due.len()
    }

    /// Run `ping_tick` every `every` in the background (the server uses 30 s).
    pub fn spawn_ping_timer(&self, every: Duration) {
        let state = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(every);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            ticker.tick().await; // the first tick is immediate: skip it
            loop {
                ticker.tick().await;
                state.ping_tick(); // synchronous: no lock is held across an await
            }
        });
    }

    /// Lock the database. Never hold the guard across an `.await`.
    fn db(&self) -> MutexGuard<'_, Db> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Called after every successful state change: wakes the waiting sessions and tells the UI.
    fn wake_waiters(&self) {
        self.notify.notify_waiters();
        self.bump();
    }

    /// A visible change that wakes nobody (tags, a task handed out by `wait`).
    fn bump(&self) {
        self.changes.send_modify(|v| *v += 1);
    }
}

// ---------- errors ----------

pub struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, message: impl Into<String>) -> ApiError {
        ApiError {
            status,
            message: message.into(),
        }
    }
}

impl From<DbError> for ApiError {
    fn from(e: DbError) -> ApiError {
        match &e {
            DbError::NotFound(_) => ApiError::new(StatusCode::NOT_FOUND, e.to_string()),
            DbError::Conflict(_) => ApiError::new(StatusCode::CONFLICT, e.to_string()),
            DbError::Invalid(_) => ApiError::new(StatusCode::BAD_REQUEST, e.to_string()),
            DbError::TooLarge(_) => ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, e.to_string()),
            DbError::Sql(inner) => {
                eprintln!("database error: {inner}");
                ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal database error")
            }
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

type ApiResult<T> = Result<T, ApiError>;

// ---------- auth ----------

fn tokens_equal(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn auth(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let ok = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(|t| tokens_equal(t, &state.token))
        .unwrap_or(false);
    if ok {
        next.run(req).await
    } else {
        ApiError::new(StatusCode::UNAUTHORIZED, "missing or wrong token").into_response()
    }
}

// ---------- router ----------

pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/register", post(register))
        .route("/wait", get(wait))
        .route("/hold", get(hold))
        .route("/tasks", post(create_task).get(list_tasks))
        .route("/tasks/:id/delivery", get(task_delivery_state))
        .route("/tasks/:id", get(show_task).patch(edit_task))
        .route("/tasks/:id/start", post(start_task))
        .route("/tasks/:id/progress", post(progress_task))
        .route("/tasks/:id/complete", post(complete_task))
        .route("/tasks/:id/release", post(release_task))
        .route("/tasks/:id/approve", post(approve_task))
        .route("/tasks/:id/rate", post(rate_task))
        .route("/tasks/:id/reject", post(reject_task))
        .route("/tasks/:id/tags", post(change_tags))
        .route("/tasks/:id/assign", post(assign_task))
        .route("/tasks/:id/deps", post(change_deps))
        .route("/tasks/:id/review-start", post(review_start_task))
        .route("/tasks/:id/release-review", post(release_review_task))
        .route("/tasks/:id/cancel", post(cancel_task))
        .route("/tasks/:id/ready", post(ready_task))
        .route("/tasks/:id/unready", post(unready_task))
        .route("/tasks/:id/reopen", post(reopen_task))
        .route("/tasks/:id/note", post(note_task))
        .route("/tasks/:id/owner-note", post(owner_note_task))
        .route("/tasks/:id/issue", post(issue_task))
        .route("/tasks/:id/segments", get(list_segments))
        .route("/tasks/:id/segments/start", post(segment_start))
        .route("/tasks/:id/segments/update", post(segment_update))
        .route("/tasks/:id/attachments", post(attach_file).get(list_attachments))
        .route("/tasks/:id/attachments/:name", delete(detach_file))
        .route("/attachments", get(attachment_overview))
        .route("/search", get(search_tasks))
        .route("/tags", get(list_tags))
        .route("/sessions", get(sessions))
        .route("/codex/heartbeat", post(codex_heartbeat))
        .route("/limits", post(report_limit))
        .route("/sessions/:name/display", post(set_display))
        .route("/sessions/:name/values", post(set_values))
        .route("/sessions/:name/account", post(set_session_account))
        .route("/sessions/:name/deregister", post(deregister_session))
        .route("/accounts", get(list_accounts))
        .route("/statusline", post(statusline_report))
        .route("/accounts/:label/limits", post(post_account_limits))
        .layer(middleware::from_fn_with_state(state.clone(), auth));
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .nest("/api", api)
        .merge(crate::ui::routes())
        .with_state(state)
}

// ---------- handlers ----------

#[derive(Deserialize)]
struct RegisterReq {
    name: Option<String>,
    project: String,
    role: String,
    /// The Claude Code session id of the registering session, when it knows it.
    #[serde(default)]
    session_key: Option<String>,
    /// A readable name (the Claude Code session title, or what the person chose).
    #[serde(default)]
    display_name: Option<String>,
    /// Take the name over from another live session with a different key.
    #[serde(default)]
    takeover: bool,
    /// The Codex thread the session works in (`register --codex-thread`).
    #[serde(default)]
    codex_thread: Option<String>,
    /// The model and the reasoning effort of the session (`register --model`, `--effort`).
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    /// The provider account of the session (`register --account`) and its provider (`--provider`).
    #[serde(default)]
    account: Option<String>,
    #[serde(default)]
    provider: Option<String>,
    /// Parent session id when this is a fork.
    #[serde(default)]
    derived_from: Option<String>,
    /// A spawned Codex subagent thread is not a session.
    #[serde(default)]
    subagent: bool,
    /// Stable client-side identity for registrations without a native id.
    #[serde(default)]
    session_id: Option<String>,
}

async fn register(
    State(s): State<AppState>,
    Json(req): Json<RegisterReq>,
) -> ApiResult<Json<Value>> {
    let session = s.db().register_with(
        req.name.as_deref(),
        &req.project,
        &req.role,
        &RegisterOptions {
            session_key: req.session_key,
            display_name: req.display_name,
            takeover: req.takeover,
            codex_thread: req.codex_thread,
            model: req.model,
            effort: req.effort,
            account: req.account,
            provider: req.provider,
            derived_from: req.derived_from,
            subagent: req.subagent,
            session_id: req.session_id,
        },
    )?;
    // a session that deregistered may wait and take work again once it registers
    s.live.rejoin(&session.id);
    // a taken-over session's open wait notices the new key and ends
    s.wake_waiters();
    // a session with a Codex thread is listened for by the host bridge: it gets the Codex prompt
    let prompt = prompts::prompt_for_session(
        &s.prompts_dir,
        &session.role,
        &session.name,
        &session.project,
        session.codex_thread.as_deref(),
    );
    // registering again under the same name reattaches to the items the session still holds
    let held = s.db().held_by(&session.name)?;
    // notes that were sent while the session had no connection are delivered now
    let notes = s.db().take_notes(&session.name)?;
    let mut body = json!({
        "id": session.id,
        "name": session.name,
        "project": session.project,
        "role": session.role,
        "display_name": session.display_name,
        "prompt": prompt,
        "held": held,
    });
    if !notes.is_empty() {
        s.bump();
        body["notes"] = notes_json(&notes);
    }
    Ok(Json(body))
}

#[derive(Deserialize)]
struct CodexBeatReq {
    name: String,
    #[serde(default)]
    session_key: Option<String>,
}

/// The host bridge reports that it can reach the Codex thread of `name`: the session is reachable
/// until the heartbeat timeout passes without another heartbeat.
async fn codex_heartbeat(
    State(s): State<AppState>,
    Json(req): Json<CodexBeatReq>,
) -> ApiResult<Json<Value>> {
    let (session, timeout) = {
        let mut db = s.db();
        let session = db.codex_heartbeat(&req.name, req.session_key.as_deref())?;
        (session, db.codex_settings().heartbeat_timeout_secs)
    };
    s.bump(); // the UI shows the reachability at once
    Ok(Json(json!({
        "id": session.id,
        "name": session.name,
        "codex_thread": session.codex_thread,
        "reachable": session.codex_reachable,
        "heartbeat_timeout_secs": timeout,
    })))
}

#[derive(Deserialize)]
struct ValuesReq {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    session_key: Option<String>,
}

/// The accounts with their windows and states (`drtasks accounts`, `GET /api/accounts`).
pub(crate) async fn list_accounts(State(s): State<AppState>) -> ApiResult<Json<Value>> {
    let accounts = s.db().accounts()?;
    Ok(Json(json!(accounts)))
}

/// One window of a reading as the body of `POST /api/accounts/:label/limits` gives it.
#[derive(Deserialize)]
struct AccountWindowReq {
    window: String,
    used_percent: f64,
    #[serde(default)]
    resets_at: Option<String>,
    #[serde(default)]
    source: Option<String>,
}

#[derive(Deserialize)]
struct AccountLimitsReq {
    /// The provider, when the account is created by this call (`anthropic`, `openai`, ...).
    #[serde(default)]
    provider: Option<String>,
    /// Several windows in one call; a single window may also be given at the top level.
    #[serde(default)]
    windows: Option<Vec<AccountWindowReq>>,
    #[serde(flatten)]
    single: Option<AccountWindowReq>,
}

/// Store the readings of an account (T-93): numbers only, pushed by the host. Answers with the account.
async fn post_account_limits(
    State(s): State<AppState>,
    Path(label): Path<String>,
    Json(req): Json<AccountLimitsReq>,
) -> ApiResult<Json<Value>> {
    let windows = match (req.windows, req.single) {
        (Some(list), _) => list,
        (None, Some(one)) => vec![one],
        (None, None) => return Err(ApiError::from(crate::db::DbError::Invalid("give the window: window (5h or weekly), used_percent (0 to 100), or windows: [...]".into()))),
    };
    let inputs: Vec<crate::db::LimitInput> = windows
        .into_iter()
        .map(|w| crate::db::LimitInput {
            window: w.window,
            used_percent: w.used_percent,
            resets_at: w.resets_at,
            source: w.source.unwrap_or_else(|| "manual".to_string()),
        })
        .collect();
    let account = s.db().post_account_limits(&label, req.provider.as_deref(), &inputs)?;
    Ok(Json(json!(account)))
}

#[derive(Deserialize)]
struct SessionAccountReq {
    account: String,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    session_key: Option<String>,
}

/// The body of a status line report: the session's Claude Code id, the account label to use when the session
/// has none (`DRTASKS_ACCOUNT`), and the windows that are present.
#[derive(Deserialize)]
struct StatuslineReq {
    session_key: String,
    #[serde(default)]
    account: Option<String>,
    #[serde(default)]
    source: Option<String>,
    windows: Vec<AccountWindowReq>,
}

/// `drtasks statusline` (T-94): the 5-hour and weekly readings of the session's account. The session is found by
/// its Claude Code id; a session with no account takes the label given (and is linked to it), and without any
/// label the reading is dropped with a hint, so nothing is guessed. An unknown session is 404.
async fn statusline_report(
    State(s): State<AppState>,
    Json(req): Json<StatuslineReq>,
) -> ApiResult<Json<Value>> {
    let key = req.session_key.trim().to_string();
    let found = s.db().session_by_key(&key)?;
    let Some((name, account)) = found else {
        return Err(ApiError::from(crate::db::DbError::NotFound("no session has this status line session id".into())));
    };
    let had_account = account.is_some();
    let label = match account {
        Some(label) => Some(label),
        None => req.account.clone().map(|a| a.trim().to_string()).filter(|a| !a.is_empty()),
    };
    let Some(label) = label else {
        return Ok(Json(json!({
            "stored": false,
            "account": null,
            "hint": "this session has no account: give one with drtasks register --account <label> (or set DRTASKS_ACCOUNT), and the next status line reports it",
        })));
    };
    if !had_account {
        // the session takes the label it was given (a provider guessed as anthropic, as `register` does)
        s.db().set_account(&name, &label, Some("anthropic"), None)?;
    }
    let source = req.source.unwrap_or_else(|| "claude_statusline".to_string());
    let inputs: Vec<crate::db::LimitInput> = req
        .windows
        .into_iter()
        .map(|w| crate::db::LimitInput {
            window: w.window,
            used_percent: w.used_percent,
            resets_at: w.resets_at,
            source: source.clone(),
        })
        .collect();
    if inputs.is_empty() {
        return Ok(Json(json!({"stored": false, "account": label, "hint": "no window in the status line"})));
    }
    s.db().post_account_limits(&label, None, &inputs)?;
    s.wake_waiters();
    Ok(Json(json!({"stored": true, "account": label})))
}

/// `sessions set --account`: link a session to a provider account (created on first use).
async fn set_session_account(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(req): Json<SessionAccountReq>,
) -> ApiResult<Json<Value>> {
    let session = s.db().set_account(&name, &req.account, req.provider.as_deref(), req.session_key.as_deref())?;
    s.wake_waiters();
    Ok(Json(json!({"name": session.name, "account": session.account_label, "provider": session.account_provider})))
}

#[derive(Deserialize, Default)]
struct DeregisterReq {
    #[serde(default)]
    session_key: Option<String>,
}

/// `drtasks deregister` (T-112): the session leaves drtasks on purpose. Its open waits end with `deregistered`, what
/// it holds goes back to the queue and its Codex thread is cleared (see `Db::deregister`). Deregistering twice is
/// not an error.
async fn deregister_session(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(req): Json<DeregisterReq>,
) -> ApiResult<Json<Value>> {
    // the key is checked before the session is marked as left: a wrong key must not end a live session's wait
    s.db().check_session_key(&name, req.session_key.as_deref())?;
    // marked before the items are released: a wait that is open now cannot claim one of them back
    let session_id = s.db().session_by_name(&name)?.id;
    s.live.leave(&session_id);
    let out = s.db().deregister(&name, req.session_key.as_deref())?;
    s.wake_waiters();
    Ok(Json(json!({
        "name": name,
        "role": out.role,
        "project": out.project,
        "released": out.released,
        "released_reviews": out.released_reviews,
        "codex_thread_cleared": out.codex_thread.is_some(),
    })))
}

/// `sessions set`: the model and/or the effort of a session, each with the time it was set.
async fn set_values(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(req): Json<ValuesReq>,
) -> ApiResult<Json<Value>> {
    let session = s.db().set_values(&name, req.model.as_deref(), req.effort.as_deref(), req.session_key.as_deref())?;
    s.bump(); // the UI shows the new values at once
    Ok(Json(json!({
        "name": session.name,
        "model": session.model,
        "model_updated_at": session.model_updated_at,
        "effort": session.effort,
        "effort_updated_at": session.effort_updated_at,
    })))
}

#[derive(Deserialize)]
struct DisplayReq {
    display_name: String,
    #[serde(default)]
    session_key: Option<String>,
}

/// Set the display name of a session (`drtasks rename`, and the title watcher of a running wait or hold).
async fn set_display(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(req): Json<DisplayReq>,
) -> ApiResult<Json<Value>> {
    let session = s
        .db()
        .set_display_name(&name, &req.display_name, req.session_key.as_deref())?;
    Ok(Json(json!(session)))
}

#[derive(Deserialize)]
struct HoldQuery {
    name: String,
    task: String,
    #[serde(default)]
    session_key: Option<String>,
    /// The model the session reports from its own transcript (see `report_model`); absent when it cannot be read.
    #[serde(default)]
    model: Option<String>,
}

/// How long one `hold` request may stay open at most.
const HOLD_MAX: Duration = Duration::from_secs(24 * 3600);

/// The model a session reports on `wait` and `hold`, read from its Claude transcript by the CLI. Only a
/// name the server accepts is stored (see `Db::set_values`): an absent, empty or invalid one leaves the
/// stored model alone, and it never fails the request.
fn report_model(s: &AppState, name: &str, model: Option<&str>, session_key: Option<&str>) {
    let Some(model) = model.map(str::trim).filter(|m| !m.is_empty()) else { return };
    if s.db().set_values(name, Some(model), None, session_key).is_ok() {
        s.bump(); // the agents and the sessions show it at once
    }
}

/// The heartbeat of a session that works an item: a silent long connection. It ends by itself,
/// with one JSON answer saying why (`completed`, `released`, `not_held`, `timeout`), when the item
/// is no longer held by the session, or with `{"ping": true, "task": ...}` when the server asks
/// whether the agent still works on it (the agent answers with `drtasks progress`). The silent
/// ticks of an open hold are not an agent response: they only prove that the process lives.
async fn hold(State(s): State<AppState>, Query(q): Query<HoldQuery>) -> ApiResult<Json<Value>> {
    report_model(&s, &q.name, q.model.as_deref(), q.session_key.as_deref());
    let session_id = s.db().session_by_name(&q.name)?.id;
    let first = {
        let db = s.db();
        db.check_session_key(&session_id, q.session_key.as_deref())?;
        let state = db.hold_state(&session_id, &q.task)?; // 404 for an unknown session or item
        if state == HoldState::Held {
            db.acknowledge(&session_id, &q.task)?; // the hold is the acknowledgement of the pick
        }
        state
    };
    if let HoldState::Ended(why) = first {
        return ended_answer(&q.task, why);
    }
    let _holding = s.live.hold_guard(&session_id);
    let deadline = Instant::now() + HOLD_MAX;
    loop {
        // enable the notification before looking, so a change in between cannot be missed
        let notified = s.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        let state = {
            let db = s.db();
            db.check_session_key(&session_id, q.session_key.as_deref())?;
            db.touch_session(&session_id)?;
            db.hold_state(&session_id, &q.task)?
        };
        if let HoldState::Ended(why) = state {
            return ended_answer(&q.task, why);
        }
        // regular notes end the hold; owner digests stay queued until the session waits again
        let notes = { s.db().take_hold_notes(&session_id)? };
        if !notes.is_empty() {
            s.bump(); // the UI shows the note as delivered
            return Ok(Json(json!({ "notes": notes_json(&notes), "task": q.task })));
        }
        if s.live.take_ping(&session_id, &q.task) {
            return Ok(Json(json!({ "ping": true, "task": q.task })));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(Json(json!({ "ended": "timeout", "task": q.task })));
        }
        tokio::select! {
            _ = &mut notified => {}
            _ = tokio::time::sleep(remaining.min(POLL_EVERY)) => {}
        }
    }
}

/// The answer of a `hold` that ended. A pick the server took back is refused, not ended: the
/// session must not go on as if it still held the item.
fn ended_answer(task: &str, why: crate::db::HoldEnd) -> ApiResult<Json<Value>> {
    if why == crate::db::HoldEnd::TakenBack {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!("{task} was taken back: it was not acknowledged; run drtasks wait again"),
        ));
    }
    Ok(Json(json!({ "ended": why.as_str(), "task": task })))
}

#[derive(Deserialize)]
struct LimitReq {
    session_key: String,
    #[serde(default)]
    until: Option<String>,
}

/// The `StopFailure` hook reports that a session reached its usage limit (`drtasks hook limit`).
/// Idempotent: the same report again changes nothing. `until` null means the end is not known.
async fn report_limit(State(s): State<AppState>, Json(req): Json<LimitReq>) -> ApiResult<Json<Value>> {
    let done = s.db().report_limit(&req.session_key, req.until.as_deref())?;
    if done.changed || !done.taken_back.is_empty() {
        s.wake_waiters(); // what went back to the queue goes to another session
    }
    Ok(Json(json!({
        "session": done.session,
        "changed": done.changed,
        "limited_until": done.limited_until,
        "taken_back": done.taken_back,
    })))
}

#[derive(Deserialize)]
struct WaitQuery {
    name: String,
    #[serde(default)]
    session_key: Option<String>,
    /// The model the session reports from its own transcript (see `report_model`); absent when it cannot be read.
    #[serde(default)]
    model: Option<String>,
    /// Ask for a window shorter than the server's (never longer; 0 or absent is the server's own):
    /// the CLI ends an idle wait at a moment of its own choosing this way, without abandoning a
    /// connection the server may already be handing a task or a note to.
    #[serde(default)]
    secs: Option<u64>,
}

async fn wait(
    State(s): State<AppState>,
    Query(q): Query<WaitQuery>,
) -> ApiResult<Json<Value>> {
    s.db().check_session_key(&q.name, q.session_key.as_deref())?; // 404 / 409 before listening
    let session_id = s.db().session_by_name(&q.name)?.id;
    report_model(&s, &q.name, q.model.as_deref(), q.session_key.as_deref());
    let _listening = s.live.wait_guard(&session_id);
    let window = match q.secs {
        Some(secs) if secs > 0 => s.wait_timeout.min(Duration::from_secs(secs)),
        _ => s.wait_timeout,
    };
    let deadline = Instant::now() + window;
    // notes that were taken for this session; printed before any task
    let mut pending: Vec<PendingNote> = Vec::new();
    let with_notes = |mut body: Value, pending: &[PendingNote]| {
        if !pending.is_empty() {
            body["notes"] = notes_json(pending);
        }
        body
    };
    loop {
        // a session that deregistered (T-112) takes no work and waits no longer: its answer says so
        if s.live.has_left(&session_id) {
            return Ok(Json(json!({ "deregistered": true })));
        }
        // Create and enable the Notified future BEFORE looking at the queue, so a task created
        // between the check and the select! below cannot be missed.
        let notified = s.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        // sessions with an open wait (this one included): a rejected item is left to its
        // implementer while it is listening
        let mut listening_now: HashSet<String> = s.live.waiting();
        let claimed = {
            let mut db = s.db();
            // a limited session cannot take the item that was rejected to it
            listening_now.retain(|id| !db.is_limited(id).unwrap_or(false));
            // a session whose name was taken over by another one must not receive work any more
            db.check_session_key(&session_id, q.session_key.as_deref())?;
            let taken = db.take_notes(&session_id)?;
            if !taken.is_empty() {
                s.bump();
            }
            pending.extend(taken);
            db.claim_for_listening(&session_id, &listening_now)
        };
        match claimed {
            Ok(Some(task)) => {
                s.bump();
                return Ok(Json(with_notes(json!({ "task": task }), &pending)));
            }
            Ok(None) => {
                // A resumed session that still works an item learns about it: it gets the item
                // back as a continuation instead of waiting for new work.
                let work = { s.db().continuation_for(&session_id)? };
                if let Some(task) = work {
                    return Ok(Json(with_notes(json!({ "task": task, "continuation": true }), &pending)));
                }
                // nothing to do, but a note is news: the wait ends with it
                if !pending.is_empty() {
                    return Ok(Json(with_notes(json!({}), &pending)));
                }
            }
            Err(DbError::NotFound(_)) => {
                return Err(ApiError::new(
                    StatusCode::NOT_FOUND,
                    format!("unknown session {}; register it first", q.name),
                ))
            }
            Err(e) => return Err(e.into()),
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(Json(json!({ "timeout": true })));
        }
        tokio::select! {
            _ = &mut notified => {}
            _ = tokio::time::sleep(remaining.min(POLL_EVERY)) => {}
        }
    }
}

async fn create_task(
    State(s): State<AppState>,
    Json(new): Json<NewTask>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let task = s.db().create_task(new)?;
    s.wake_waiters();
    Ok((StatusCode::CREATED, Json(json!(task))))
}

/// The filters of `list` and `search` from a query string read as a list of pairs (`tag` may be
/// repeated: all of them must match). Empty values mean "no filter"; a number or a date that does
/// not parse is a 400 naming the parameter.
fn filters_from(pairs: &[(String, String)], include_cancelled: bool) -> Result<SearchFilters, ApiError> {
    let first = |key: &str| pairs.iter().find(|(k, v)| k == key && !v.is_empty()).map(|(_, v)| v.clone());
    let number = |key: &str| -> Result<Option<f64>, ApiError> {
        first(key)
            .map(|v| v.parse::<f64>().ok().filter(|n| n.is_finite()).ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, format!("{key}: '{v}' is not a number"))))
            .transpose()
    };
    let priority_min = first("priority_min")
        .map(|v| v.parse::<i64>().map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, format!("priority_min: '{v}' is not a whole number"))))
        .transpose()?;
    // `include_cancelled=0` or `false` switches it off, any other value on; absent keeps the default
    let include = match first("include_cancelled").as_deref() {
        None => include_cancelled,
        Some("0" | "false" | "no") => false,
        Some(_) => true,
    };
    Ok(SearchFilters {
        project: first("project"),
        status: first("status"),
        kind: first("kind"),
        role: first("role"),
        owner_role: first("owner_role"),
        agent: first("agent"),
        holder: first("holder"),
        reviewer: first("reviewer"),
        branch: first("branch"),
        tags: pairs.iter().filter(|(k, v)| k == "tag" && !v.is_empty()).map(|(_, v)| v.clone()).collect(),
        priority_min,
        points_min: number("points_min")?,
        points_max: number("points_max")?,
        created_after: first("created_after"),
        created_before: first("created_before"),
        updated_after: first("updated_after"),
        finished_after: first("finished_after"),
        finished_before: first("finished_before"),
        found_in: first("found_in"),
        parent: first("parent"),
        include_cancelled: include,
        issue: first("issue"),
        has_issue: match first("has_issue").as_deref() {
            None => None,
            Some("1" | "true" | "yes") => Some(true),
            Some("0" | "false" | "no") => Some(false),
            Some(v) => return Err(ApiError::new(StatusCode::BAD_REQUEST, format!("has_issue: '{v}' is not 1 or 0"))),
        },
    })
}

/// `GET /api/tasks?project=&status=&kind=&tag=&tag=&role=&agent=&holder=&reviewer=&branch=&...`: the
/// filters of `search` without the text. Cancelled items are listed unless `include_cancelled=0`.
pub(crate) async fn list_tasks(
    State(s): State<AppState>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> ApiResult<Json<Value>> {
    let filters = filters_from(&pairs, true)?;
    let tasks = s.db().filter_tasks(&filters)?;
    Ok(Json(json!(tasks)))
}

/// `GET /api/search?q=&regex=&limit=` and the filters of `list`: the items whose title,
/// description, acceptance criteria, feedback, review comments, cancel reason, notes or progress
/// notes match, best first, with the field that matched and an excerpt. Cancelled items are left
/// out unless `include_cancelled` is set. The read-only UI has the same route without the token.
pub(crate) async fn search_tasks(
    State(s): State<AppState>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> ApiResult<Json<Value>> {
    let first = |key: &str| pairs.iter().find(|(k, v)| k == key && !v.is_empty()).map(|(_, v)| v.clone());
    let limit = first("limit")
        .map(|v| v.parse::<usize>().map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, format!("limit: '{v}' is not a whole number"))))
        .transpose()?;
    let req = SearchRequest { text: first("q"), regex: first("regex"), filters: filters_from(&pairs, false)?, limit };
    let result = s.db().search(&req)?;
    Ok(Json(json!(result)))
}

/// A JSON key that is present, with a value or `null`: `Some(Some(v))` / `Some(None)`; an absent
/// key stays `None` through `#[serde(default)]`.
fn present<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

#[derive(Deserialize, Default)]
struct AssignReq {
    /// absent = unchanged, `null` = clear the pin, a string = pin to that session
    #[serde(default, deserialize_with = "present")]
    agent: Option<Option<String>>,
    #[serde(default)]
    priority: Option<i64>,
    /// absent = unchanged, `null` = manual review, a string = the role that reviews the item
    #[serde(default, deserialize_with = "present")]
    reviewer_role: Option<Option<String>>,
    /// absent = unchanged, `null` = any reviewer session, a string = pin the review to that session
    #[serde(default, deserialize_with = "present")]
    reviewer_agent: Option<Option<String>>,
    /// The session that reassigns a waiting review (the owner role); absent = the person.
    #[serde(default)]
    name: Option<String>,
}

/// Pin changes, priority changes and reviewer changes alter what a waiting session may receive,
/// so they wake the waiting sessions.
async fn assign_task(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<AssignReq>,
) -> ApiResult<Json<Value>> {
    let task = s.db().assign_with(
        &id,
        &AssignChange {
            agent: req.agent,
            priority: req.priority,
            reviewer_role: req.reviewer_role,
            reviewer_agent: req.reviewer_agent,
            by: req.name,
        },
    )?;
    s.wake_waiters();
    Ok(Json(json!(task)))
}

#[derive(Deserialize, Default)]
struct DepsReq {
    #[serde(default)]
    add: Vec<String>,
    #[serde(default)]
    remove: Vec<String>,
}

/// Changing dependencies can unblock an item, so it wakes the waiting sessions.
async fn change_deps(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<DepsReq>,
) -> ApiResult<Json<Value>> {
    let task = s.db().update_deps(&id, &req.add, &req.remove)?;
    s.wake_waiters();
    Ok(Json(json!(task)))
}

#[derive(Deserialize, Default)]
struct TagsReq {
    #[serde(default)]
    add: Vec<String>,
    #[serde(default)]
    remove: Vec<String>,
}

/// Tags are labels only: they never wake waiting sessions because they never change routing.
async fn change_tags(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<TagsReq>,
) -> ApiResult<Json<Value>> {
    let task = s.db().update_tags(&id, &req.add, &req.remove)?;
    s.bump();
    Ok(Json(json!(task)))
}

pub(crate) async fn list_tags(State(s): State<AppState>) -> ApiResult<Json<Value>> {
    let tags = s.db().list_tags()?;
    let out: Vec<Value> = tags
        .into_iter()
        .map(|(tag, count)| json!({ "tag": tag, "count": count }))
        .collect();
    Ok(Json(json!(out)))
}

pub(crate) async fn show_task(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let (task, events, children) = {
        let db = s.db();
        let (task, events) = db.get_task(&id)?;
        let children = db.children(&id)?;
        (task, events, children)
    };
    Ok(Json(json!({ "task": task, "events": events, "children": children })))
}

/// The host bridge's compact, read-only check before it queues a Codex message.
async fn task_delivery_state(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    Ok(Json(json!(s.db().task_delivery_state(&id)?)))
}

#[derive(Deserialize)]
struct StartReq {
    name: String,
    branch: String,
    folder: String,
}

async fn start_task(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<StartReq>,
) -> ApiResult<Json<Value>> {
    let task = s.db().start(&id, &req.name, &req.branch, &req.folder)?;
    s.wake_waiters();
    Ok(Json(json!(task)))
}

#[derive(Deserialize)]
struct ProgressReq {
    name: String,
    note: String,
    /// The session's token counts at this moment, read by the CLI from its own transcript.
    #[serde(default)]
    usage: Option<UsageReport>,
}

/// An agent response: records a note and answers a pending ping.
/// A report that comes with an action (complete, release, approve, reject, release-review,
/// progress): the last counts of the session's open segment, taken before the action closes it. A
/// report that cannot be applied never stops the action itself.
fn apply_usage(s: &AppState, id: &str, name: Option<&str>, session_key: Option<&str>, usage: Option<&UsageReport>) {
    if let (Some(name), Some(usage)) = (name, usage) {
        let _ = s.db().segment_update(id, name, usage);
    } else if let (Some(session_key), Some(usage)) = (session_key, usage) {
        let _ = s.db().segment_update_from_claude_session(id, session_key, usage);
    }
}

async fn progress_task(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<ProgressReq>,
) -> ApiResult<Json<Value>> {
    apply_usage(&s, &id, Some(&req.name), None, req.usage.as_ref());
    let task = s.db().progress(&id, &req.name, &req.note)?;
    s.bump(); // visible to the UI; nobody waiting needs to wake up
    Ok(Json(json!(task)))
}

#[derive(Deserialize)]
struct CompleteReq {
    name: String,
    feedback: String,
    /// The hand-in is a question: the item waits in review for an answer (see `complete_with`).
    #[serde(default)]
    blocked: bool,
    /// The session's token counts at this moment, read by the CLI from its own transcript.
    #[serde(default)]
    usage: Option<UsageReport>,
}

async fn complete_task(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<CompleteReq>,
) -> ApiResult<Json<Value>> {
    apply_usage(&s, &id, Some(&req.name), None, req.usage.as_ref());
    let task = s.db().complete_with(&id, &req.name, &req.feedback, req.blocked)?;
    s.wake_waiters();
    Ok(Json(json!(task)))
}

#[derive(Deserialize)]
struct ReleaseReq {
    name: String,
    /// The session's token counts at this moment, read by the CLI from its own transcript.
    #[serde(default)]
    usage: Option<UsageReport>,
}

async fn release_task(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<ReleaseReq>,
) -> ApiResult<Json<Value>> {
    apply_usage(&s, &id, Some(&req.name), None, req.usage.as_ref());
    let task = s.db().release(&id, &req.name)?;
    s.wake_waiters();
    Ok(Json(json!(task)))
}

#[derive(Deserialize, Default)]
struct ApproveReq {
    comment: Option<String>,
    /// The reviewer deciding its review. Without a name the call is the architect's override.
    name: Option<String>,
    /// `--override`: the owner role decides a review it does not hold (needs a comment; see DRTASKS_REVIEW_OVERRIDE).
    #[serde(default, rename = "override")]
    override_review: bool,
    /// The session's token counts at this moment, read by the CLI from its own transcript.
    #[serde(default)]
    usage: Option<UsageReport>,
    /// Claude's native caller id for an unnamed MCP owner override. It must resolve to the open
    /// segment owner; arbitrary keys cannot change another session's segment.
    #[serde(default)]
    session_key: Option<String>,
    #[serde(default)]
    rating: Option<i64>,
    #[serde(default)]
    rating_comment: Option<String>,
}

async fn approve_task(
    State(s): State<AppState>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    // The body is optional: empty means "no comment".
    let req: ApproveReq = if body.iter().all(|b| b.is_ascii_whitespace()) {
        ApproveReq::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid JSON body: {e}")))?
    };
    apply_usage(&s, &id, req.name.as_deref(), req.session_key.as_deref(), req.usage.as_ref());
    let task = s.db().approve_as_with_rating(&id, req.name.as_deref(), req.comment.as_deref(), req.override_review, req.rating, req.rating_comment.as_deref())?;
    s.wake_waiters();
    Ok(Json(json!(task)))
}

#[derive(Deserialize)]
struct RateReq {
    rating: i64,
    #[serde(default)]
    comment: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

async fn rate_task(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<RateReq>,
) -> ApiResult<Json<Value>> {
    let task = s.db().rate(&id, req.rating, req.comment.as_deref(), req.name.as_deref())?;
    Ok(Json(json!(task)))
}

#[derive(Deserialize)]
struct RejectReq {
    comment: String,
    /// The reviewer deciding its review. Without a name the call is the architect's override.
    #[serde(default)]
    name: Option<String>,
    /// `--override`: the owner role decides a review it does not hold (needs a comment; see DRTASKS_REVIEW_OVERRIDE).
    #[serde(default, rename = "override")]
    override_review: bool,
    /// The session's token counts at this moment, read by the CLI from its own transcript.
    #[serde(default)]
    usage: Option<UsageReport>,
    /// Claude's native caller id for an unnamed MCP owner override.
    #[serde(default)]
    session_key: Option<String>,
}

async fn reject_task(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<RejectReq>,
) -> ApiResult<Json<Value>> {
    apply_usage(&s, &id, req.name.as_deref(), req.session_key.as_deref(), req.usage.as_ref());
    let task = s.db().reject_as_with(&id, req.name.as_deref(), &req.comment, req.override_review)?;
    s.wake_waiters();
    Ok(Json(json!(task)))
}

#[derive(Deserialize)]
struct ReviewStartReq {
    name: String,
    branch: String,
    folder: String,
}

async fn review_start_task(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<ReviewStartReq>,
) -> ApiResult<Json<Value>> {
    let task = s.db().review_start(&id, &req.name, &req.branch, &req.folder)?;
    s.wake_waiters();
    Ok(Json(json!(task)))
}

#[derive(Deserialize)]
struct ReleaseReviewReq {
    name: String,
    /// The session's token counts at this moment, read by the CLI from its own transcript.
    #[serde(default)]
    usage: Option<UsageReport>,
}

async fn release_review_task(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<ReleaseReviewReq>,
) -> ApiResult<Json<Value>> {
    apply_usage(&s, &id, Some(&req.name), None, req.usage.as_ref());
    let task = s.db().release_review(&id, &req.name)?;
    s.wake_waiters();
    Ok(Json(json!(task)))
}

/// The notes as the CLI prints them: `from` is the sending session, `architect` for the person.
fn notes_json(notes: &[PendingNote]) -> Value {
    json!(notes
        .iter()
        .map(|n| json!({
            "task": n.task,
            "from": n.from.clone().unwrap_or_else(|| "architect".to_string()),
            "text": n.text,
            "at": n.at,
        }))
        .collect::<Vec<_>>())
}

#[derive(Deserialize)]
struct NoteReq {
    text: String,
    /// Who sends it: a session name. Without a name the note is the person's (the architect's).
    #[serde(default)]
    name: Option<String>,
}

/// A note to every session of the item's owner role (the bridge uses it when a Codex agent does not
/// start the work it was handed). Answers with the sessions that got it; an empty list when none is
/// registered for the role.
async fn owner_note_task(State(s): State<AppState>, Path(id): Path<String>, Json(req): Json<OwnerNoteReq>) -> ApiResult<Json<Value>> {
    let text = req.text.trim();
    if text.is_empty() {
        return Err(ApiError::from(DbError::Invalid("the note is empty".into())));
    }
    let to = s.db().owner_note(&id, text)?;
    if !to.is_empty() {
        s.wake_waiters();
    }
    Ok(Json(json!({ "to": to })))
}

#[derive(Deserialize)]
struct OwnerNoteReq {
    text: String,
}

/// Send a note to the session that holds the item. Answers with the item, the session it is for
/// and whether it was delivered at once (that session has a connection open and took it) or is
/// queued until its next `hold`, `wait` or `register`.
async fn note_task(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<NoteReq>,
) -> ApiResult<Json<Value>> {
    let sent = s.db().send_note(&id, req.name.as_deref(), &req.text)?;
    s.wake_waiters(); // the open hold or wait of the recipient takes it now
    let mut delivered = false;
    if sent.to_id.as_deref().is_some_and(|id| s.live.is_connected(id)) {
        for _ in 0..40 {
            if s.db().note_delivered(sent.note_id)? {
                delivered = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    Ok(Json(json!({ "task": sent.task, "to": sent.to, "delivered": delivered })))
}

/// Edit an item (any kind, any status): see `Db::edit_task`. Answers with the item, the fields that
/// changed (empty when nothing differed) and, when a session was told, `{to, delivered}`: whether
/// it took the note at once through an open connection or gets it when it next runs `hold`, `wait`
/// or `register`.
async fn edit_task(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<EditTask>,
) -> ApiResult<Json<Value>> {
    let done = s.db().edit_task(&id, &req)?;
    if done.changed.is_empty() {
        return Ok(Json(json!({ "task": done.task, "changed": done.changed, "told": null })));
    }
    s.wake_waiters(); // the open hold or wait of the session that is told takes the note now
    let mut told = Value::Null;
    if let Some(t) = &done.told {
        let mut delivered = false;
        if t.to_id.as_deref().is_some_and(|id| s.live.is_connected(id)) {
            for _ in 0..40 {
                if s.db().note_delivered(t.note_id)? {
                    delivered = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        told = json!({ "to": t.to, "delivered": delivered });
    }
    Ok(Json(json!({ "task": done.task, "changed": done.changed, "told": told })))
}

#[derive(Deserialize)]
struct SegmentReq {
    /// The session that reports: the one whose open segment on this item it is.
    name: String,
    usage: UsageReport,
}

/// The cost of an item: its segments and the sums. Read-only (also under `/ui/api`).
pub(crate) async fn list_segments(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let cost = s.db().cost_of(&id)?;
    Ok(Json(json!(cost)))
}

/// The start snapshot of the session's open segment (filled in right after a pick, by `wait`).
async fn segment_start(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<SegmentReq>,
) -> ApiResult<Json<Value>> {
    let done = s.db().segment_start(&id, &req.name, &req.usage)?;
    if done.changed {
        s.bump();
    }
    Ok(Json(json!({ "changed": done.changed, "segment": done.segment })))
}

/// The latest counts of the session's open segment (`hold`, once a minute and only when they changed).
async fn segment_update(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<SegmentReq>,
) -> ApiResult<Json<Value>> {
    let done = s.db().segment_update(&id, &req.name, &req.usage)?;
    if done.changed {
        s.bump();
    }
    Ok(Json(json!({ "changed": done.changed, "segment": done.segment })))
}

#[derive(Deserialize, Default)]
struct AttachQuery {
    /// The name of the attachment (the CLI sends the base name of the file, or `--name`).
    #[serde(default)]
    name: Option<String>,
    /// The session that attaches or removes; without it the person (the architect).
    #[serde(default)]
    by: Option<String>,
}

fn too_big(limit: u64) -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        format!("the file is larger than the most one attachment may be, {limit} bytes (DRTASKS_MAX_ATTACHMENT_BYTES)"),
    )
}

/// Attach a file to an item: the raw request body is the file, `?name=` its name, `?by=` the
/// session. The body limit is the attachment limit and applies to this route only (the other routes
/// keep the default limit of their extractors); the database checks every limit again. Answers 201
/// with the attachment (no bytes).
async fn attach_file(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<AttachQuery>,
    headers: axum::http::HeaderMap,
    body: axum::body::Body,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let limit = s.db().attachment_limits().max_file_bytes;
    let name = q.name.as_deref().ok_or_else(|| {
        ApiError::new(StatusCode::BAD_REQUEST, "the attachment name is missing: send it as ?name=<name>")
    })?;
    // refuse by the declared length before reading anything
    let declared = headers.get(axum::http::header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|len| len > limit) {
        return Err(too_big(limit));
    }
    let max = usize::try_from(limit).unwrap_or(usize::MAX);
    let bytes = axum::body::to_bytes(body, max)
        .await
        .map_err(|_| too_big(limit))?;
    let attachment = s.db().add_attachment(&id, name, &bytes, q.by.as_deref())?;
    s.bump();
    Ok((StatusCode::CREATED, Json(json!(attachment))))
}

async fn list_attachments(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let list = s.db().list_attachments(&id)?;
    Ok(Json(json!(list)))
}

/// Remove an attachment by name; the stored bytes go with the last attachment that uses them.
async fn detach_file(
    State(s): State<AppState>,
    Path((id, name)): Path<(String, String)>,
    Query(q): Query<AttachQuery>,
) -> ApiResult<Json<Value>> {
    let attachment = s.db().remove_attachment(&id, &name, q.by.as_deref())?;
    s.bump();
    Ok(Json(json!(attachment)))
}

/// How much the server stores as attachments, and the limits.
async fn attachment_overview(State(s): State<AppState>) -> ApiResult<Json<Value>> {
    Ok(Json(attachment_summary(&s)?))
}

pub(crate) fn attachment_summary(s: &AppState) -> Result<Value, DbError> {
    let db = s.db();
    let stats = db.attachment_stats()?;
    let limits = db.attachment_limits();
    Ok(json!({
        "count": stats.count,
        "total_bytes": stats.bytes,
        "max_file_bytes": limits.max_file_bytes,
        "max_per_item": limits.max_per_item,
        "max_total_bytes": limits.max_total_bytes,
    }))
}

#[derive(Deserialize, Default)]
struct IssueReq {
    /// The link, or `null` / absent to clear it.
    #[serde(default)]
    issue: Option<String>,
}

/// Set, change or clear the issue of an item (any status): a link to the problem it tracks in an
/// outside system. Answers with the item.
async fn issue_task(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<IssueReq>,
) -> ApiResult<Json<Value>> {
    let task = s.db().set_issue(&id, req.issue.as_deref())?;
    s.bump(); // visible to the UI; nobody waiting needs to wake up
    Ok(Json(json!(task)))
}

#[derive(Deserialize)]
struct CancelReq {
    reason: String,
    /// Who cancels: a session name. Without a name the call is the person's (the architect's).
    #[serde(default)]
    name: Option<String>,
}

/// Drop an item with a reason; a container takes the work items below it along. Answers with the
/// item and the ids of everything that was cancelled.
async fn cancel_task(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<CancelReq>,
) -> ApiResult<Json<Value>> {
    let done = s.db().cancel(&id, req.name.as_deref(), &req.reason)?;
    s.wake_waiters(); // a session that holds one of them ends its hold; the others may go on
    Ok(Json(json!({ "task": done.task, "cancelled": done.cancelled })))
}

pub(crate) async fn sessions(State(s): State<AppState>) -> ApiResult<Json<Value>> {
    let (sessions, tasks) = {
        let db = s.db();
        (db.list_sessions()?, db.list_tasks(None, None)?)
    };
    // What each session holds: an implementer its task, a reviewer the review it was assigned or
    // is carrying out. A held item that is `stalled` makes its holder `stalled`.
    let mut held: HashMap<String, Vec<String>> = HashMap::new();
    let mut stalled: HashSet<String> = HashSet::new();
    for t in &tasks {
        let holder = match t.status.as_str() {
            "in_progress" => t.holder_id.clone(),
            "reviewing" => t.reviewer_id.clone(),
            "stalled" => t.holder_id.clone().or_else(|| t.reviewer_id.clone()),
            _ => None,
        };
        if let Some(h) = holder {
            if t.status == "stalled" {
                stalled.insert(h.clone());
            }
            held.entry(h).or_default().push(t.id.clone());
        }
    }
    let listening = s.live.waiting();
    let out: Vec<Value> = sessions
        .into_iter()
        .map(|sess| {
            let state = if sess.limited_until.is_some() {
                "limited"
            } else if crate::waiting::shows_open(sess.codex_thread.is_some(), sess.codex_reachable, listening.contains(&sess.id)) {
                "listening"
            } else if stalled.contains(&sess.id) {
                "stalled"
            } else if held.contains_key(&sess.id) {
                "busy"
            } else {
                "idle"
            };
            json!({
                "id": sess.id,
                "name": sess.name,
                "derived_from": sess.derived_from,
                "project": sess.project,
                "role": sess.role,
                "display_name": sess.display_name,
                "last_seen": sess.last_seen,
                "limited_until": sess.limited_until,
                "codex_thread": sess.codex_thread,
                "codex_reachable": sess.codex_reachable,
                "model": sess.model,
                "model_updated_at": sess.model_updated_at,
                "model_stale": sess.model_stale,
                "effort": sess.effort,
                "effort_updated_at": sess.effort_updated_at,
                "effort_stale": sess.effort_stale,
                "account": sess.account_label.as_ref().map(|label| json!({"label": label, "provider": sess.account_provider})),
                "state": state,
                "held": held.get(&sess.id).cloned().unwrap_or_default(),
            })
        })
        .collect();
    Ok(Json(json!(out)))
}

#[derive(Deserialize, Default)]
struct ReadyReq {
    /// The owner-role session that releases the item; absent = the person.
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize)]
struct ReopenReq {
    reason: String,
    #[serde(default)]
    backlog: bool,
    name: Option<String>,
}

/// `done` → `todo` (or `backlog`): reopen corrective work, preserving the item history.
async fn reopen_task(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<ReopenReq>,
) -> ApiResult<Json<Value>> {
    let reopened = s.db().reopen(&id, &req.reason, req.backlog, req.name.as_deref())?;
    s.wake_waiters();
    Ok(Json(json!({ "task": reopened.task, "unchanged_dependents": reopened.unchanged_dependents })))
}

/// `backlog` → `todo`: release an item to the sessions of its role (see `Db::ready`).
async fn ready_task(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<ReadyReq>,
) -> ApiResult<Json<Value>> {
    let task = s.db().ready(&id, req.name.as_deref())?;
    s.wake_waiters();
    Ok(Json(json!(task)))
}

/// `todo` → `backlog`: return an unstarted item to the backlog (see `Db::unready`).
async fn unready_task(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<ReadyReq>,
) -> ApiResult<Json<Value>> {
    let task = s.db().unready(&id, req.name.as_deref())?;
    s.wake_waiters();
    Ok(Json(json!(task)))
}
