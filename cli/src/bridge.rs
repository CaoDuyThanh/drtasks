//! The host-side bridge for Codex sessions (T-66, T-67). For each registered Codex session it checks
//! that the thread can be reached through the app-server, and reports each reachable one to the server
//! with a heartbeat. The server keeps a session reachable only while the heartbeats come; a saved
//! thread id alone is never reachability. The state file keeps the agents (name, project, thread) and
//! the delivery in progress for each, so a restarted bridge needs no registration again.
//!
//! Delivery (T-155): the first action in a queued task is an agent `received` progress call. The bridge
//! uses the server timestamp, timeouts and a bounded rollout-tail activity signal; it never reads thread
//! history or scans delivery markers. `decide` is the plain-function rule.

use crate::answer;
use crate::codex::{Codex, CodexLink, Reading};
use crate::codex_activity::Activity;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A Codex session the bridge looks after.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Agent {
    /// Stable drtasks session id; `name` remains the human-readable label.
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub project: String,
    pub thread: String,
    /// The deliveries in progress for this agent, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deliveries: Vec<Delivery>,
    /// The tasks already delivered to this agent and not yet released by it (it holds them). A task that
    /// the server hands out again while the agent holds it is dropped, never delivered twice.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delivered: Vec<String>,
    /// Absolute Codex-thread snapshots for this agent's currently held task segments. Persisted so a
    /// bridge restart resumes from the last accepted snapshot rather than counting growth twice.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub codex_segments: Vec<crate::codex_usage::SegmentReport>,
}

/// A task handed to a Codex agent through its thread, until the server records receipt or a timeout notice.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Delivery {
    /// The delivery id used by the repeat instruction and human-visible marker.
    pub id: String,
    /// The task (`T-n`) it carries.
    pub task: String,
    /// The whole message; the same text and delivery id are queued on retry.
    pub text: String,
    /// How many times it was queued (0: not yet).
    #[serde(default)]
    pub attempts: u32,
    /// When it was last queued (epoch seconds).
    #[serde(default)]
    pub queued_at: Option<f64>,
    /// Whether the last queueing used `--resume` (the retry, for a thread nobody held).
    #[serde(default)]
    pub resume: bool,
    /// Whether the owner role has been told that it does not start.
    #[serde(default)]
    pub notified: bool,
    /// When the server last got a progress note for it (it must not run out of its acknowledgement time).
    #[serde(default)]
    pub refreshed_at: Option<f64>,
    /// Whether this is a task pick that needs an agent receipt (notes are accepted when queueing succeeds).
    #[serde(default)]
    pub ack: bool,
    /// Last thread-read error, to log a failure only when its state changes.
    #[serde(default)]
    pub read_error: Option<String>,
}

type DeliveryState = drtasks_types::TaskDeliveryState;

fn delivery_state_from_payload(value: &serde_json::Value) -> Result<DeliveryState, String> {
    serde_json::from_value(value.clone()).map_err(|e| format!("the server sent an invalid task delivery state: {e}"))
}

/// The state file: the agents the bridge looks after.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BridgeState {
    #[serde(default)]
    pub agents: Vec<Agent>,
}

impl BridgeState {
    /// The state in `path`; a missing file is an empty state, a damaged one is an error that names it.
    pub fn load(path: &Path) -> Result<BridgeState, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{} is not a bridge state file: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BridgeState::default()),
            Err(e) => Err(format!("cannot read {}: {e}", path.display())),
        }
    }

    /// Writes the state to `path` (through a temporary file, so a crash never leaves half a file).
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())? + "\n";
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("cannot write {}: {e}", path.display()))
    }

    /// Removes the Codex session `name` (T-112): the bridge stops checking its thread, and its deliveries go with it.
    /// Whether it was there.
    pub fn forget(&mut self, name: &str) -> bool {
        let Some(session_id) = self.agents.iter().find(|a| a.name == name || identity_key(a) == name).map(|a| identity_key(a).to_string()) else {
            return false;
        };
        let before = self.agents.len();
        self.agents.retain(|a| identity_key(a) != session_id);
        before != self.agents.len()
    }

    /// The state to write after a pass (T-112): the agents of `fresh` (the file as it is now), each with what the
    /// pass did for it (its deliveries and the marks of what was delivered) when its thread is still the same. An
    /// agent that `fresh` lacks was removed meanwhile by `deregister` and is not written back; one that `fresh`
    /// has and `self` lacks was registered meanwhile and is kept.
    pub fn merged_onto(&self, fresh: &BridgeState) -> BridgeState {
        let agents = fresh
            .agents
            .iter()
            .map(|f| match self.agents.iter().find(|a| identity_key(a) == identity_key(f)) {
                Some(mine) if mine.thread == f.thread => Agent {
                    deliveries: mine.deliveries.clone(),
                    delivered: mine.delivered.clone(),
                    codex_segments: mine.codex_segments.clone(),
                    ..f.clone()
                },
                _ => f.clone(),
            })
            .collect();
        BridgeState { agents }
    }

    /// Adds the agent, or replaces the entry of the same name. A delivery in progress is kept when the
    /// thread stays the same (registering again must not lose a message that may be in the thread).
    pub fn remember(&mut self, agent: Agent) {
        match self.agents.iter_mut().find(|a| identity_key(a) == identity_key(&agent)) {
            Some(a) => {
                let (kept, kept_delivered) = if a.thread == agent.thread { (a.deliveries.clone(), a.delivered.clone()) } else { (Vec::new(), Vec::new()) };
                *a = agent;
                a.deliveries = kept;
                a.delivered = kept_delivered;
            }
            None => self.agents.push(agent),
        }
    }
}

fn identity_key(agent: &Agent) -> &str {
    if agent.id.is_empty() { &agent.name } else { &agent.id }
}

/// `DRTASKS_BRIDGE_STATE`, else `~/.config/drtasks/bridge.json`.
pub fn default_state_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var("DRTASKS_BRIDGE_STATE").ok().filter(|p| !p.trim().is_empty()) {
        return Some(PathBuf::from(p));
    }
    let home = std::env::var("HOME").ok().filter(|h| !h.trim().is_empty())?;
    Some(PathBuf::from(home).join(".config/drtasks/bridge.json"))
}

/// The host bridge uses the default server. An explicit state path selects an isolated bridge; a
/// registration against any other server must not add itself to the default host bridge state.
pub fn registration_state_path(server_url: &str, state_override: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    if let Some(path) = state_override.filter(|p| !p.trim().is_empty()) {
        return Some(PathBuf::from(path));
    }
    if server_url.trim_end_matches('/') != "http://127.0.0.1:8787" {
        return None;
    }
    let home = home.filter(|p| !p.trim().is_empty())?;
    Some(PathBuf::from(home).join(".config/drtasks/bridge.json"))
}

/// Whether a state entry is safe to use for this server session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Deliver,
    Mismatch,
    Unknown,
}

pub fn route(agent: &Agent, server_threads: &HashMap<String, String>) -> Route {
    match server_threads.get(identity_key(agent)) {
        Some(thread) if thread == &agent.thread => Route::Deliver,
        Some(_) => Route::Mismatch,
        None => Route::Unknown,
    }
}

/// Upgrade a name-keyed state file after proving each legacy entry still has the server's same
/// thread. The backup is written before the migrated state replaces the original.
pub fn migrate_legacy_state(path: &Path, state: &mut BridgeState, identities: &HashMap<String, (String, String)>) -> Result<bool, String> {
    let mut changed = false;
    for agent in &mut state.agents {
        if agent.id.is_empty() {
            if let Some((id, _thread)) = identities.get(&agent.name).filter(|(_, thread)| thread == &agent.thread) {
                agent.id = id.clone();
                changed = true;
            }
        }
    }
    if changed {
        let backup = path.with_extension("json.bak");
        if !backup.exists() { std::fs::copy(path, &backup).map_err(|e| format!("cannot back up {} to {}: {e}", path.display(), backup.display()))?; }
        state.save(path)?;
    }
    Ok(changed)
}

/// Removes the Codex session `name` from the state file (T-112), so the bridge stops checking its thread at its next
/// pass. Whether it was there. A missing file has nothing to remove (false, and no file is made); a damaged one is
/// an error that names it, and is left as it is.
pub fn forget(path: &Path, name: &str) -> Result<bool, String> {
    if !path.exists() {
        return Ok(false);
    }
    let mut state = BridgeState::load(path)?;
    let removed = state.forget(name);
    if removed {
        state.save(path)?;
    }
    Ok(removed)
}

/// Whether the bridge may deliver work into the thread of `session_id` (T-112): it is in the state file with a thread. A
/// session that deregistered is not in it, and one that registered again is.
pub fn delivering(state: &BridgeState, session_id: &str) -> bool {
    state.agents.iter().any(|a| identity_key(a) == session_id && !a.thread.is_empty())
}

/// Records a Codex session in the state file: `register --codex-thread` does this.
pub fn remember(path: &Path, agent: Agent) -> Result<(), String> {
    let mut state = BridgeState::load(path)?;
    state.remember(agent);
    state.save(path)
}

/// What one pass did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TickReport {
    /// reachable, and the heartbeat reached the server
    pub reported: Vec<String>,
    /// not reachable now: no heartbeat, so the server shows the session unreachable after its timeout
    pub unreachable: Vec<String>,
    /// reachable, but the heartbeat failed (the server is down or refused it)
    pub failed: Vec<(String, String)>,
    /// the model and effort a reachable thread reports, for the agents that report any (unknown values are
    /// not in the list, so the stored values stay as they are)
    pub readings: Vec<(String, Reading)>,
}

/// One pass over the agents: a reachable thread gets a heartbeat, an unreachable one none.
pub fn tick(state: &BridgeState, link: &mut dyn CodexLink, heartbeat: &mut dyn FnMut(&str) -> Result<(), String>) -> TickReport {
    let mut report = TickReport::default();
    for agent in &state.agents {
        match link.reading(&agent.thread) {
            Some(reading) => match heartbeat(identity_key(agent)) {
                Ok(()) => {
                    report.reported.push(identity_key(agent).to_string());
                    if reading != Reading::default() {
                        report.readings.push((identity_key(agent).to_string(), reading));
                    }
                }
                Err(e) => report.failed.push((identity_key(agent).to_string(), e)),
            },
            None => report.unreachable.push(identity_key(agent).to_string()),
        }
    }
    report
}

// ---------- delivery: the rule ----------

/// What the bridge knows when it decides the next step for a delivery.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Facts {
    /// The server recorded the holder's first call on this item.
    pub received: bool,
    /// A bounded rollout-tail read established that no turn is running.
    pub idle: bool,
    /// A turn is running; unknown activity is neither idle nor running.
    pub running: bool,
    /// How many times the message was queued so far.
    pub attempts: u32,
    /// Seconds since the last queueing (0 when none).
    pub waited: f64,
    /// How long an idle thread may take to report receipt, after a successful queue command.
    pub timeout: f64,
    /// The owner role was already told.
    pub notified: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Receipt is recorded: the queued message is done, with no retry or owner notice.
    Received,
    /// Queue the message (again, with the same id). `resume` is the retry for a thread nobody holds.
    Queue { resume: bool },
    /// Nothing to do yet: the message is queued or the wait for agent receipt goes on.
    Wait,
    /// The thread did not start it in time, twice: the owner role is told.
    Notify,
}

/// The rule for one delivery. A server receipt is final. Running or unknown activity waits; a known
/// idle thread gets one retry with the same id after timeout, then the owner role is told.
pub fn decide(f: Facts) -> Step {
    if f.received {
        return Step::Received;
    }
    if f.notified {
        return Step::Wait;
    }
    if f.attempts == 0 {
        return Step::Queue { resume: false };
    }
    if f.running || !f.idle || f.waited < f.timeout {
        return Step::Wait;
    }
    if f.attempts == 1 {
        return Step::Queue { resume: true };
    }
    Step::Notify
}

/// How often the server is told that a queued delivery is still waiting, so that its acknowledgement
/// time (`DRTASKS_ACK_SECS`, 600 s by default) does not run out while a long turn runs.
pub const REFRESH_SECS: f64 = 300.0;

/// A human-visible delivery identifier; it is never scanned from thread history.
pub fn marker(id: &str) -> String {
    format!("[drtasks delivery {id}]")
}

/// The message queued into the thread: the first-action receipt instruction, repeat id and body.
/// What the agent is told about a repeat: the bridge queues the same message again (`Queue { resume: true }`)
/// when an idle thread did not acknowledge it, so the agent must ignore a copy of a delivery it already did (T-102).
pub const REPEAT_NOTE: &str = "The bridge may send this same message again (same delivery id). If this delivery id was already done in this thread, ignore the repeat: do not run the task again.";

pub fn message(id: &str, task: &str, name: &str, body: &str, requires_receipt: bool) -> String {
    let prefix = if requires_receipt {
        format!("First action: call MCP tool `drtasks_progress` with `id: {task}`, `name: {name}`, and `note: received`. Do this before any other action.\n{REPEAT_NOTE}\n")
    } else {
        format!("{body}\n{REPEAT_NOTE}\n")
    };
    if requires_receipt { format!("{prefix}{}\n{body}", marker(id)) }
    else { format!("{prefix}{}", marker(id)) }
}

/// `DRTASKS_DELIVERY_TIMEOUT_SECS`, default 120: how long an idle, unreceived delivery waits before retry.
pub fn delivery_timeout() -> f64 {
    std::env::var("DRTASKS_DELIVERY_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or(120.0)
}

/// The clock of the bridge, in epoch seconds.
pub fn now_secs() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}


/// The settings of the delivery: how long an idle thread may take to report receipt.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    pub timeout: f64,
}

/// Work that arrived for an agent from its long wait.
#[derive(Debug, Clone, PartialEq)]
pub enum Arrival {
    /// The wait answered with work (notes, then the task or review), in the order to deliver it.
    Work(String, Vec<Work>),
    /// The wait failed (the server is down or refused it); it is tried again.
    Error(String, String),
}

/// The long waits, one per Codex agent that may take work now. `sync` gives the agents that should have a
/// wait open and whether each may take work at this moment (no delivery in progress); an agent that is not
/// in the list has its wait ended. `arrived` is what the waits brought since the last call.
pub trait Waits {
    fn sync(&mut self, agents: &[(String, bool)]);
    fn arrived(&mut self) -> Vec<Arrival>;
}

/// Where the work of one agent comes from, once per wait: the server's wait answer as work. A real one is
/// the HTTP client; a fake serves the tests.
pub trait WorkSource {
    fn next_work(&mut self, name: &str) -> Result<Vec<Work>, String>;
}

/// The real work source: the CLI's HTTP client with its wait timeout, and the implementer's feedback of
/// a review. The wait answer is read the way `drtasks wait` reads it (see `answer`).
pub struct HttpWork {
    pub client: crate::client::Client,
}

impl WorkSource for HttpWork {
    /// Everything the server's wait answer carries, in the CLI's order: the notes, then the work. Each part
    /// is a delivery of its own (its text is what `drtasks wait` prints for it).
    fn next_work(&mut self, name: &str) -> Result<Vec<Work>, String> {
        let v = self.client.wait(name, None, Some(WAIT_WINDOW_SECS), None).map_err(|e| e.to_string())?;
        if v.get("deregistered") == Some(&serde_json::Value::Bool(true)) {
            return Err(LEFT_BY_SERVER.to_string());
        }
        let mut works: Vec<Work> = v["notes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|n| Work { task: n["task"].as_str().unwrap_or_default().to_string(), ack: false, text: answer::note_text(n) })
            .collect();
        let Some(t) = v.get("task").filter(|t| t.is_object()) else { return Ok(works) };
        let task: drtasks_types::Task = serde_json::from_value(t.clone()).map_err(|e| format!("the server sent a task this CLI cannot read: {e}"))?;
        let continuation = v.get("continuation") == Some(&serde_json::Value::Bool(true));
        let events = if continuation { Vec::new() } else { self.history(&task.id) };
        let text = answer::work_text(&task, name, continuation, &events, &answer::current_branch(), &answer::current_folder());
        works.push(Work { task: task.id.clone(), ack: true, text });
        Ok(works)
    }
}

impl HttpWork {
    /// The item's history, for what a review shows and for an answer to a blocked question (empty when it cannot
    /// be read: the text then has neither).
    fn history(&self, task: &str) -> Vec<drtasks_types::TaskEvent> {
        self.client
            .get(&format!("/api/tasks/{task}"), &[])
            .ok()
            .and_then(|v| serde_json::from_value(v["events"].clone()).ok())
            .unwrap_or_default()
    }
}

/// One long wait per agent, each on its own thread: the wait is open while the agent may take work, and
/// the answer comes back to the loop through a channel. A thread ends when its agent is no longer listed
/// (its current wait ends with the server's window; work it brings after that is dropped) or the bridge stops.
pub struct ThreadWaits {
    make: std::sync::Arc<dyn Fn() -> Box<dyn WorkSource> + Send + Sync>,
    waits: std::collections::HashMap<String, AgentWait>,
}

struct AgentWait {
    free: std::sync::Arc<std::sync::atomic::AtomicBool>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    rx: std::sync::mpsc::Receiver<Arrival>,
}

impl ThreadWaits {
    /// `make` builds the work source; it runs on the thread of the wait (so it holds no shared client).
    pub fn new(make: impl Fn() -> Box<dyn WorkSource> + Send + Sync + 'static) -> ThreadWaits {
        ThreadWaits { make: std::sync::Arc::new(make), waits: std::collections::HashMap::new() }
    }
}

impl Waits for ThreadWaits {
    fn sync(&mut self, agents: &[(String, bool)]) {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        for (name, free) in agents {
            if let Some(w) = self.waits.get(name) {
                w.free.store(*free, Ordering::SeqCst);
                continue;
            }
            let free = Arc::new(AtomicBool::new(*free));
            let stop = Arc::new(AtomicBool::new(false));
            let (tx, rx) = std::sync::mpsc::channel();
            let (n, make, f, s) = (name.clone(), self.make.clone(), free.clone(), stop.clone());
            std::thread::spawn(move || wait_loop(n, make, tx, f, s));
            self.waits.insert(name.clone(), AgentWait { free, stop, rx });
        }
        let listed: std::collections::HashSet<&String> = agents.iter().map(|(n, _)| n).collect();
        self.waits.retain(|name, w| {
            let keep = listed.contains(name);
            if !keep {
                w.stop.store(true, Ordering::SeqCst);
            }
            keep
        });
    }

    fn arrived(&mut self) -> Vec<Arrival> {
        let mut out = Vec::new();
        let mut ended = Vec::new();
        for (name, w) in &self.waits {
            loop {
                match w.rx.try_recv() {
                    Ok(a) => out.push(a),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    // the thread ended (its session left): the next sync starts a wait again only for a listed agent
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        ended.push(name.clone());
                        break;
                    }
                }
            }
        }
        for name in ended {
            self.waits.remove(&name);
        }
        out
    }
}

use std::sync::atomic::Ordering;

/// The window of one wait of the bridge: short, so that a wait that must end (an agent removed, the bridge
/// stopped) ends within it, and the server sees the agent listening again at once after each window.
const WAIT_WINDOW_SECS: u64 = 30;

/// The error of a wait whose session deregistered (T-112): its wait ends and is not repeated.
pub const LEFT_BY_SERVER: &str = "the session left drtasks (deregistered)";

/// How long a failed wait waits before it is tried again.
const WAIT_RETRY: Duration = Duration::from_secs(2);

/// The body of one agent's wait: while the agent may take work, one wait after the other; the answer that
/// has work is sent on, and the agent is not free again until the loop says so.
fn wait_loop(
    name: String,
    make: std::sync::Arc<dyn Fn() -> Box<dyn WorkSource> + Send + Sync>,
    tx: std::sync::mpsc::Sender<Arrival>,
    free: std::sync::Arc<std::sync::atomic::AtomicBool>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    let mut source = make();
    while !stop.load(Ordering::SeqCst) {
        if !free.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        match source.next_work(&name) {
            // the session left drtasks: no wait is repeated for it (the thread ends, and so does its channel)
            Err(e) if e == LEFT_BY_SERVER => break,
            Ok(works) if works.is_empty() => {} // the server's window ended with nothing: wait again at once
            Ok(works) => {
                free.store(false, Ordering::SeqCst);
                if tx.send(Arrival::Work(name.clone(), works)).is_err() {
                    break;
                }
            }
            Err(e) => {
                if tx.send(Arrival::Error(name.clone(), e)).is_err() {
                    break;
                }
                std::thread::sleep(WAIT_RETRY); // a server that is down is tried again, not in a loop
            }
        }
    }
}

/// The server as the bridge uses it in production: the HTTP client for heartbeats, progress and owner notes,
/// and the thread waits for the work.
pub struct Remote<'a> {
    pub client: &'a crate::client::Client,
    pub waits: ThreadWaits,
    /// the holds the bridge keeps for the agents that hold an item (T-97)
    pub holds: crate::hold::HoldWatches,
}

impl Waits for Remote<'_> {
    fn sync(&mut self, agents: &[(String, bool)]) {
        self.waits.sync(agents)
    }
    fn arrived(&mut self) -> Vec<Arrival> {
        let mut arrivals = self.waits.arrived();
        arrivals.extend(self.holds.arrived());
        arrivals
    }
}

fn sessions_by_name(value: &serde_json::Value) -> HashMap<String, (String, String)> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|session| {
            let (Some(id), Some(name), Some(thread)) = (
                session["id"].as_str(),
                session["name"].as_str(),
                session["codex_thread"].as_str(),
            ) else { return None };
            (!thread.trim().is_empty()).then(|| (name.to_string(), (id.to_string(), thread.to_string())))
        })
        .collect()
}

fn codex_threads_by_session_id(value: &serde_json::Value) -> HashMap<String, String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|session| {
            let (Some(id), Some(thread)) = (session["id"].as_str(), session["codex_thread"].as_str()) else { return None };
            (!thread.trim().is_empty()).then(|| (id.to_string(), thread.to_string()))
        })
        .collect()
}

impl Server for Remote<'_> {
    fn session_ids(&mut self) -> Result<Option<HashMap<String, (String, String)>>, String> {
        let v = self.client.get("/api/sessions", &[]).map_err(|e| e.to_string())?;
        Ok(Some(sessions_by_name(&v)))
    }

    fn codex_threads(&mut self) -> Result<Option<HashMap<String, String>>, String> {
        let v = self.client.get("/api/sessions", &[]).map_err(|e| e.to_string())?;
        Ok(Some(codex_threads_by_session_id(&v)))
    }

    fn sync_holds(&mut self, wanted: &[(String, String, String)]) {
        let watches: Vec<crate::hold::Watch> =
            wanted.iter().map(|(name, task, thread)| crate::hold::Watch { name: name.clone(), task: task.clone(), thread: thread.clone() }).collect();
        self.holds.sync(&watches, &mut |w, tx, stop, finished| crate::hold::spawn_hold(w, tx, stop, finished));
    }

    fn heartbeat(&mut self, name: &str) -> Result<(), String> {
        self.client.post("/api/codex/heartbeat", serde_json::json!({"name": name})).map(|_| ()).map_err(|e| e.to_string())
    }

    fn holders(&mut self) -> Result<std::collections::HashSet<String>, String> {
        let v = self.client.get("/api/sessions", &[]).map_err(|e| e.to_string())?;
        Ok(v.as_array()
            .into_iter()
            .flatten()
            .filter(|s| s["held"].as_array().is_some_and(|h| !h.is_empty()))
            .filter_map(|s| s["id"].as_str().map(String::from))
            .collect())
    }

    fn post_limits(&mut self, post: &crate::quota::Post) -> Result<(), String> {
        let windows: Vec<serde_json::Value> = post
            .windows
            .iter()
            .map(|w| serde_json::json!({"window": w.window, "used_percent": w.used_percent, "resets_at": w.resets_at, "source": crate::quota::SOURCE}))
            .collect();
        self.client
            .post(&format!("/api/accounts/{}/limits", post.label), serde_json::json!({"provider": post.provider, "windows": windows}))
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn sessions_without_account(&mut self, session_ids: &[String]) -> Result<Vec<String>, String> {
        let v = self.client.get("/api/sessions", &[]).map_err(|e| e.to_string())?;
        Ok(v.as_array()
            .into_iter()
            .flatten()
            .filter(|s| s["account"].is_null())
            .filter_map(|s| s["id"].as_str().map(str::to_string))
            .filter(|id| session_ids.contains(id))
            .collect())
    }

    fn link_session(&mut self, session_id: &str, label: &str, provider: &str) -> Result<(), String> {
        self.client
            .post(&format!("/api/sessions/{session_id}/account"), serde_json::json!({"account": label, "provider": provider}))
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn report_values(&mut self, session_id: &str, reading: &Reading) -> Result<(), String> {
        // only the values the thread reports: an unknown one is not sent, so the stored one stays
        let mut body = serde_json::Map::new();
        if let Some(m) = &reading.model {
            body.insert("model".into(), serde_json::json!(m));
        }
        if let Some(e) = &reading.effort {
            body.insert("effort".into(), serde_json::json!(e));
        }
        if body.is_empty() {
            return Ok(());
        }
        self.client.post(&format!("/api/sessions/{session_id}/values"), serde_json::Value::Object(body)).map(|_| ()).map_err(|e| e.to_string())
    }

    fn segment_start(&mut self, task: &str, session_id: &str, usage: crate::codex_usage::TokenCounts, model: Option<&str>) -> Result<(), String> {
        self.client
            .post(
                &format!("/api/tasks/{task}/segments/start"),
                serde_json::json!({"name": session_id, "usage": usage.usage_json(model)}),
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn segment_update(&mut self, task: &str, session_id: &str, usage: crate::codex_usage::TokenCounts, model: Option<&str>) -> Result<(), String> {
        self.client
            .post(
                &format!("/api/tasks/{task}/segments/update"),
                serde_json::json!({"name": session_id, "usage": usage.usage_json(model)}),
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn progress(&mut self, task: &str, name: &str, note: &str) -> Result<(), String> {
        self.client.post(&format!("/api/tasks/{task}/progress"), serde_json::json!({"name": name, "note": note})).map(|_| ()).map_err(|e| e.to_string())
    }

    fn delivery_state(&mut self, task: &str) -> Result<DeliveryState, String> {
        let v = self.client.get(&format!("/api/tasks/{task}/delivery"), &[]).map_err(|e| e.to_string())?;
        delivery_state_from_payload(&v)
    }

    fn owner_note(&mut self, task: &str, text: &str) -> Result<usize, String> {
        let v = self.client.post(&format!("/api/tasks/{task}/owner-note"), serde_json::json!({"text": text})).map_err(|e| e.to_string())?;
        Ok(v["to"].as_array().map_or(0, |a| a.len()))
    }
}

/// What the bridge asks of the server besides the work: the heartbeat of a reachable agent, a progress note
/// on a task (the acknowledgement), and a note to the owner role of a task.
pub trait Server: Waits {
    fn session_ids(&mut self) -> Result<Option<HashMap<String, (String, String)>>, String> { Ok(None) }
    /// The server's Codex thread for each registered session, keyed by internal session ID. None is for non-production
    /// implementations that do not model Codex routing; production must return the server record.
    fn codex_threads(&mut self) -> Result<Option<HashMap<String, String>>, String> {
        Ok(None)
    }
    fn heartbeat(&mut self, session_id: &str) -> Result<(), String>;
    /// The account's rate-limit reading, posted for the account (T-95). The default does nothing.
    fn post_limits(&mut self, _post: &crate::quota::Post) -> Result<(), String> {
        Ok(())
    }
    /// Of the sessions identified, the ones that have no account yet (T-95). The default says none.
    fn sessions_without_account(&mut self, _session_ids: &[String]) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    /// Links a session to its Codex account (T-95). The default does nothing.
    fn link_session(&mut self, _session_id: &str, _label: &str, _provider: &str) -> Result<(), String> {
        Ok(())
    }
    /// The agents that hold a work item right now (their wait would hand them the item again).
    fn holders(&mut self) -> Result<std::collections::HashSet<String>, String>;
    /// The model and the effort a thread reports, stored by the server as they are known. The default
    /// does nothing.
    /// The holds that should run now: (agent, item, thread) for each agent that holds an item. The default does
    /// nothing; the production server starts and stops the holds (T-97).
    fn sync_holds(&mut self, _wanted: &[(String, String, String)]) {}
    fn report_values(&mut self, _session_id: &str, _reading: &Reading) -> Result<(), String> {
        Ok(())
    }
    fn segment_start(&mut self, _task: &str, _session_id: &str, _usage: crate::codex_usage::TokenCounts, _model: Option<&str>) -> Result<(), String> {
        Ok(())
    }
    fn segment_update(&mut self, _task: &str, _session_id: &str, _usage: crate::codex_usage::TokenCounts, _model: Option<&str>) -> Result<(), String> {
        Ok(())
    }
    /// A progress note of the agent on the task: it acknowledges the pick.
    fn progress(&mut self, task: &str, session_id: &str, note: &str) -> Result<(), String>;
    /// The current server state before any task delivery, retry, nudge or owner notice.
    fn delivery_state(&mut self, _task: &str) -> Result<DeliveryState, String> {
        Err("delivery state is unavailable".into())
    }
    /// A note to every session of the owner role of the task; the number of sessions that got it.
    fn owner_note(&mut self, task: &str, text: &str) -> Result<usize, String>;
}

/// A task or a note the server handed out for an agent, as a part of its answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Work {
    /// The task (`T-n`) the part is about: the one acknowledged, and the one an owner is told about.
    pub task: String,
    /// Whether this is an assignment that needs an agent receipt (notes only need queue acceptance).
    pub ack: bool,
    /// The text queued into the thread: what `drtasks wait` prints for the part.
    pub text: String,
}

/// A new delivery id: unique within this bridge (time and a counter), short, and never reused.
pub fn new_delivery_id(counter: u64) -> String {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{:x}{:x}{:x}", std::process::id(), nanos & 0xffff_ffff_ffff, counter)
}

fn start_delivery(work: Work, id: String) -> Delivery {
    Delivery {
        id,
        task: work.task,
        text: work.text,
        attempts: 0,
        queued_at: None,
        resume: false,
        notified: false,
        refreshed_at: None,
        ack: work.ack,
        read_error: None,
    }
}

/// Reconciles persisted delivery markers with the server before they can block a new wait.
/// A failed state read is omitted from `states`, so that record is retained until the server can
/// confirm whether it is still held.
fn prune_agent_deliveries(agent: &mut Agent, states: &HashMap<String, DeliveryState>) {
    let session_id = identity_key(agent).to_string();
    let still_held = |task: &str| states.get(task).is_none_or(|state| state.is_held_by(&session_id));
    agent.deliveries.retain(|delivery| {
        states.get(&delivery.task).is_none_or(|state| state.is_held_by(&session_id) && state.received_at.is_none())
    });
    agent.delivered.retain(|task| still_held(task));
}

/// Refreshes every task referenced by the bridge state, then removes finished/reassigned work and
/// already-received queue messages. Called on startup and each pass before the free-agent decision.
fn refresh_delivery_records(state: &mut BridgeState, server: &mut dyn Server, say: &mut dyn FnMut(&str)) {
    for agent in &mut state.agents {
        let mut tasks: HashSet<String> = agent.deliveries.iter().map(|d| d.task.clone()).collect();
        tasks.extend(agent.delivered.iter().cloned());
        let mut states = HashMap::new();
        for task in tasks {
            match server.delivery_state(&task) {
                Ok(status) => { states.insert(task, status); }
                Err(error) => say(&format!("{}: cannot validate its stored delivery yet: {error}", agent.name)),
            }
        }
        prune_agent_deliveries(agent, &states);
    }
}

/// Prevent two bridge processes from independently queueing the same server arrival. The lock is
/// tied to the state file; a crashed process leaves a pid marker that the next run can reclaim.
#[derive(Debug)]
struct RunLock {
    path: PathBuf,
    pid: u32,
}

impl RunLock {
    fn acquire(state_path: &Path) -> Result<Self, String> {
        let path = state_path.with_extension("lock");
        if let Some(parent) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| format!("cannot create bridge state directory {}: {e}", parent.display()))?;
        }
        let pid = std::process::id();
        for _ in 0..2 {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    use std::io::Write;
                    if let Err(error) = writeln!(file, "{pid}").and_then(|_| file.sync_all()) {
                        let _ = std::fs::remove_file(&path);
                        return Err(format!("cannot write bridge lock {}: {error}", path.display()));
                    }
                    return Ok(Self { path, pid });
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    let owner = std::fs::read_to_string(&path).ok().and_then(|text| text.trim().parse::<u32>().ok());
                    let running = owner.is_some_and(|owner| {
                        if Path::new("/proc").is_dir() { Path::new("/proc").join(owner.to_string()).exists() } else { true }
                    });
                    if running {
                        return Err(format!("another bridge process (pid {}) already uses {}", owner.unwrap(), state_path.display()));
                    }
                    std::fs::remove_file(&path).map_err(|e| format!("cannot remove stale bridge lock {}: {e}", path.display()))?;
                }
                Err(error) => return Err(format!("cannot create bridge lock {}: {error}", path.display())),
            }
        }
        Err(format!("cannot acquire bridge lock {}", path.display()))
    }
}

impl Drop for RunLock {
    fn drop(&mut self) {
        if std::fs::read_to_string(&self.path).is_ok_and(|text| text.trim() == self.pid.to_string()) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn deliver(agent: &mut Agent, now: f64, codex: &mut dyn Codex, server: &mut dyn Server, settings: Settings, say: &mut dyn FnMut(&str)) {
    let thread = agent.thread.clone();
    let name = agent.name.clone();
    let session_id = identity_key(agent).to_string();
    // one message at a time: only the first delivery is worked on
    let Some(pending) = agent.deliveries.first() else { return };
    let task = pending.task.clone();
    let id = pending.id.clone();
    let delivery_state = match server.delivery_state(&task) {
        Ok(state) => state,
        Err(e) => {
            say(&format!("{name}: could not check the current state of {task}: {e}"));
            return;
        }
    };
    if !delivery_state.is_held_by(&session_id) {
        say(&format!("{name}: dropping delivery {} for {} because it is no longer active with this session", id, task));
        agent.deliveries.remove(0);
        agent.delivered.retain(|item| item != &task);
        return;
    }
    if delivery_state.received_at.is_some() {
        say(&format!("{name}: {} receipt recorded; delivery {} is complete", task, id));
        agent.deliveries.remove(0);
        return;
    }
    let Some(d) = agent.deliveries.first_mut() else { return };
    let activity = if d.attempts == 0 {
        // The initial queue does not need an activity read: the first successful queue is the
        // transport handoff. Activity only gates retries after that.
        Activity::Unknown
    } else { match codex.activity(&thread) {
        Ok(v) => v,
        Err(e) => {
            if d.read_error.as_deref() != Some(&e) {
                say(&format!("{name}: the thread activity cannot be read now, delivery {} waits: {e}", d.id));
                d.read_error = Some(e);
            }
            return;
        }
    }};
    d.read_error = None;
    let facts = Facts {
        received: false,
        idle: activity == Activity::Idle,
        running: activity == Activity::Running,
        attempts: d.attempts,
        waited: d.queued_at.map_or(0.0, |q| (now - q).max(0.0)),
        timeout: settings.timeout,
        notified: d.notified,
    };
    match decide(facts) {
        Step::Received => {
            say(&format!("{name}: {} receipt recorded; delivery {} is complete", d.task, d.id));
            agent.deliveries.remove(0);
        }
        Step::Queue { resume } => match codex.queue(&thread, &message(&d.id, &d.task, &name, &d.text, d.ack), resume) {
            Ok(()) => {
                d.attempts += 1;
                d.queued_at = Some(now);
                d.resume = resume;
                d.refreshed_at = Some(now);
                let how = if resume { " (retry, with --resume: a thread nobody holds)" } else { "" };
                say(&format!("{name}: queued {} in the thread as delivery {}{how}", d.task, d.id));
                if !d.ack {
                    // Notes are transport deliveries, not task picks. Queue acceptance is their
                    // acknowledgement; task receipt comes from the holder's server call.
                    agent.deliveries.remove(0);
                }
            }
            Err(e) => say(&format!("{name}: could not queue delivery {}: {e}", d.id)),
        },
        Step::Wait => {
            // a long turn: the server is told now and then that the item is still waiting, so that its
            // acknowledgement time does not run out (only a task is acknowledged on the server)
            if d.ack && d.refreshed_at.is_none_or(|r| now - r >= REFRESH_SECS) {
                match server.progress(&d.task, &session_id, &format!("queued in the Codex thread {name}, waiting for it to start (delivery {})", d.id)) {
                    Ok(()) => d.refreshed_at = Some(now),
                    Err(e) => say(&format!("{name}: could not refresh {}: {e}", d.task)),
                }
            }
        }
        Step::Notify => {
            let text = not_started_text(&d.task, &name, &thread, &d.id, d.resume, facts.waited, d.ack);
            match server.owner_note(&d.task, &text) {
                Ok(0) => {
                    d.notified = true;
                    say(&format!("{name}: delivery {} did not start, and no session of the owner role is registered to tell", d.id));
                }
                Ok(n) => {
                    d.notified = true;
                    say(&format!("{name}: delivery {} did not start; the owner role was told ({n} session{})", d.id, if n == 1 { "" } else { "s" }));
                }
                Err(e) => say(&format!("{name}: could not tell the owner of {} yet: {e}", d.task)),
            }
        }
    }
}

pub fn not_started_text(task: &str, name: &str, thread: &str, id: &str, resume: bool, waited: f64, ack: bool) -> String {
    let held = if resume {
        "the message was queued twice, the second time with --resume: no client holds the thread, so the person must open it in Codex"
    } else {
        "the message was queued and no turn started"
    };
    let what = if ack { format!("{task} was handed to the Codex agent {name}") } else { format!("a note on {task} was sent to the Codex agent {name}") };
    format!(
        "{what} (thread {thread}), but it did not start (delivery {id}): {held}, {:.0} s after the last queueing. \
         Open the thread in Codex, or give the task to another session with drtasks assign or release it.",
        waited
    )
}

/// The loop of `drtasks bridge`: every pass reloads the state file (an agent registered meanwhile is
/// picked up), says what changed, and waits `every`. `passes` ends the loop after that many passes
/// (`None`: it runs until it is stopped). Codex must have `codex queue` (checked once, at the start): a
/// version without it shows every agent as unreachable, with the reason said.
pub fn run(
    state_path: &Path,
    codex: &mut dyn Codex,
    server: &mut dyn Server,
    settings: Settings,
    every: Duration,
    passes: Option<usize>,
    now: &dyn Fn() -> f64,
    say: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let _run_lock = RunLock::acquire(state_path)?;
    let queue_ok = match codex.version() {
        Ok(v) => {
            say(&format!("codex {v}"));
            if codex.has_queue() {
                true
            } else {
                say("codex queue is not available in this version: the Codex agents show as unreachable until it is");
                false
            }
        }
        Err(e) => {
            say(&format!("codex is not available ({e}): the Codex agents show as unreachable"));
            false
        }
    };
    let mut last: HashMap<String, bool> = HashMap::new();
    let mut route_warnings = HashSet::new();
    let mut server_warning = false;
    let mut counter = 0u64;
    let mut done = 0;
    let mut quota = crate::quota::QuotaState::default();
    loop {
        let mut state = BridgeState::load(state_path)?;
        if let Ok(Some(identities)) = server.session_ids() {
            if migrate_legacy_state(state_path, &mut state, &identities)? {
                say("migrated the name-keyed Codex bridge state to session ids; a .json.bak backup was kept");
            }
        }
        let server_threads = match server.codex_threads() {
            Ok(threads) => threads,
            Err(e) => {
                if !server_warning {
                    say(&format!("could not read the server's Codex session threads; no work will be delivered until they can be checked: {e}"));
                    server_warning = true;
                }
                Some(HashMap::new())
            }
        };
        // Reconcile persisted records before they can prevent a session from receiving new work.
        refresh_delivery_records(&mut state, server, say);
        let mut eligible = HashSet::new();
        let route_matches = |agent: &Agent| server_threads.as_ref().map_or(true, |threads| route(agent, threads) == Route::Deliver);
        for agent in &state.agents {
            let routed = match &server_threads {
                None => true,
                Some(threads) => match route(agent, threads) {
                    Route::Deliver => true,
                    Route::Mismatch => {
                        if route_warnings.insert(agent.name.clone()) {
                            say(&format!(
                                "{}: bridge thread {} does not match the server's thread {}; refusing delivery",
                                agent.name, agent.thread, threads[identity_key(agent)]
                            ));
                        }
                        false
                    }
                    Route::Unknown => {
                        if route_warnings.insert(agent.name.clone()) {
                            say(&format!("{}: the server has no Codex thread for this session (unknown session or no thread); ignoring this bridge entry", agent.name));
                        }
                        false
                    }
                },
            };
            if routed {
                eligible.insert(identity_key(agent).to_string());
            }
        }
        let routed_state = BridgeState {
            agents: state.agents.iter().filter(|a| eligible.contains(identity_key(a))).cloned().collect(),
        };
        let report = if queue_ok {
            tick(&routed_state, codex, &mut |name: &str| server.heartbeat(name))
        } else {
            TickReport { unreachable: routed_state.agents.iter().map(|a| a.name.clone()).collect(), ..Default::default() }
        };
        for (name, reading) in &report.readings {
            if let Err(e) = server.report_values(name, reading) {
                say(&format!("{name}: could not store its model and effort: {e}"));
            }
        }
        // the Codex account's rate limits (T-95): one call, after the threads were read
        if queue_ok {
            let session_ids: Vec<String> = routed_state.agents.iter().map(|a| identity_key(a).to_string()).collect();
            crate::quota::step(&mut quota, codex, server, &session_ids, crate::config::bridge_quota().as_secs_f64(), now(), say);
        }
        for session_id in &report.reported {
            if last.insert(session_id.clone(), true) != Some(true) {
                let label = state.agents.iter().find(|a| identity_key(a) == session_id).map_or(session_id, |a| &a.name);
                say(&format!("{label}: reachable, reported to the server"));
            }
        }
        for session_id in &report.unreachable {
            if last.insert(session_id.clone(), false) != Some(false) {
                let label = state.agents.iter().find(|a| identity_key(a) == session_id).map_or(session_id, |a| &a.name);
                say(&format!("{label}: not reachable; the server shows it unreachable after its heartbeat timeout"));
            }
        }
        for (session_id, e) in &report.failed {
            let label = state.agents.iter().find(|a| identity_key(a) == session_id).map_or(session_id, |a| &a.name);
            say(&format!("{label}: could not report to the server: {e}"));
        }
        // what each agent holds now: while it holds something, no wait is open for it, and a task it was given
        // is not given again; once it holds nothing, it may take work again
        let holding: std::collections::HashSet<String> = match server.holders() {
            Ok(h) => h,
            Err(e) => {
                say(&format!("could not ask the server what the agents hold ({e}): no agent is offered work meanwhile"));
                routed_state.agents.iter().map(|a| identity_key(a).to_string()).collect()
            }
        };
        for agent in state.agents.iter_mut().filter(|a| eligible.contains(identity_key(a)) && !holding.contains(identity_key(a))) {
            agent.delivered.clear();
            agent.codex_segments.clear();
        }
        // the holds the bridge keeps for the agents that hold an item (T-97): one per agent and item it holds
        if queue_ok {
            let wanted: Vec<(String, String, String)> = state
                .agents
                .iter()
                .filter(|a| eligible.contains(identity_key(a)))
                .filter(|a| holding.contains(identity_key(a)))
                .filter_map(|a| a.delivered.last().map(|t| (identity_key(a).to_string(), t.clone(), a.thread.clone())))
                .collect();
            server.sync_holds(&wanted);
        }
        // the work the long waits brought: each part is queued as a delivery of its own, in order. The file is read
        // again first: an agent that `deregister` removed meanwhile gets nothing queued (T-112).
        let fresh = BridgeState::load(state_path)?;
        state = state.merged_onto(&fresh);
        for arrival in server.arrived() {
            match arrival {
                Arrival::Work(session_id, works) if state.agents.iter().any(|a| identity_key(a) == session_id && eligible.contains(&session_id)) => match state.agents.iter_mut().find(|a| identity_key(a) == session_id && route_matches(a)) {
                    Some(agent) => {
                        for work in works {
                            if work.ack && (agent.delivered.contains(&work.task) || agent.deliveries.iter().any(|d| d.ack && d.task == work.task)) {
                                say(&format!("{}: {} was already delivered and is still held: not delivered again", agent.name, work.task));
                                continue;
                            }
                            counter += 1;
                            if work.ack {
                                agent.delivered.push(work.task.clone());
                                let session_id = identity_key(agent).to_string();
                                let snapshot = codex.token_usage(&agent.thread);
                                let model = report
                                    .readings
                                    .iter()
                                    .find(|(id, _)| id == &session_id)
                                    .and_then(|(_, r)| r.model.clone());
                                let mut segment = crate::codex_usage::SegmentReport {
                                    task: work.task.clone(),
                                    start: snapshot,
                                    last: snapshot,
                                    last_reported_at: None,
                                    start_sent: false,
                                };
                                if let Some(start) = snapshot {
                                    match server.segment_start(&work.task, &session_id, start, model.as_deref()) {
                                        Ok(()) => {
                                            segment.start_sent = true;
                                            segment.last_reported_at = Some(now().max(0.0) as u64);
                                        }
                                        Err(e) => say(&format!("{}: could not record the Codex token start for {}: {e}", agent.name, work.task)),
                                    }
                                }
                                agent.codex_segments.retain(|s| s.task != work.task);
                                agent.codex_segments.push(segment);
                            }
                            let delivery = start_delivery(work, new_delivery_id(counter));
                            say(&format!("{}: {} for the Codex thread (delivery {})", agent.name, delivery.task, delivery.id));
                            agent.deliveries.push(delivery);
                        }
                    }
                    // the agent was removed while its wait was open: the work is not delivered
                    None => say(&format!("{session_id}: work arrived for an agent that is no longer registered or its thread changed; it is dropped")),
                },
                Arrival::Work(session_id, _) => say(&format!("{session_id}: work arrived for an unverified session; it is dropped")),
                Arrival::Error(session_id, e) if state.agents.iter().any(|a| identity_key(a) == session_id && eligible.contains(&session_id)) => say(&format!("{session_id}: could not wait for work: {e}")),
                Arrival::Error(_, _) => {}
            }
        }
        // Counts are absolute thread snapshots. The server subtracts the saved pick-time start; a
        // repeated update after a bridge restart is therefore harmless and never counts growth twice.
        let report_every = crate::config::count_interval().as_secs().max(1);
        let reported_models: HashMap<String, Option<String>> = report
            .readings
            .iter()
            .map(|(id, reading)| (id.clone(), reading.model.clone()))
            .collect();
        for agent in state.agents.iter_mut().filter(|a| holding.contains(identity_key(a)) && eligible.contains(identity_key(a))) {
            let session_id = identity_key(agent).to_string();
            let model = reported_models.get(&session_id).and_then(|m| m.as_deref());
            for segment in &mut agent.codex_segments {
                let Some(start) = segment.start else { continue }; // unreadable at pick: remain n/a
                if !segment.start_sent {
                    match server.segment_start(&segment.task, &session_id, start, model) {
                        Ok(()) => {
                            segment.start_sent = true;
                            segment.last_reported_at = Some(now().max(0.0) as u64);
                        }
                        Err(e) => say(&format!("{}: could not record the Codex token start for {}: {e}", agent.name, segment.task)),
                    }
                    continue;
                }
                let Some(current) = codex.token_usage(&agent.thread) else { continue };
                let now_secs = now().max(0.0) as u64;
                if segment.should_update(current, now_secs, report_every) {
                    match server.segment_update(&segment.task, &session_id, current, model) {
                        Ok(()) => {
                            segment.last = Some(current);
                            segment.last_reported_at = Some(now_secs);
                        }
                        Err(e) => say(&format!("{}: could not update Codex tokens for {}: {e}", agent.name, segment.task)),
                    }
                }
            }
        }
        // a wait is open for each reachable agent that may take work (none without queue)
        let free: Vec<(String, bool)> = if queue_ok {
            state
                .agents
                .iter()
                .filter(|a| eligible.contains(identity_key(a)))
                .filter(|a| route_matches(a))
                .filter(|a| report.reported.contains(&identity_key(a).to_string()))
                .map(|a| (identity_key(a).to_string(), a.deliveries.is_empty() && !holding.contains(identity_key(a))))
                .collect()
        } else {
            Vec::new()
        };
        server.sync(&free);
        if queue_ok {
            let fresh = BridgeState::load(state_path)?;
            state = state.merged_onto(&fresh);
            let delivery_threads = match server.codex_threads() {
                Ok(threads) => threads,
                Err(e) => {
                    if !server_warning {
                        say(&format!("could not recheck the server's Codex session threads; no work will be delivered until they can be checked: {e}"));
                        server_warning = true;
                    }
                    Some(HashMap::new())
                }
            };
            let mut deliverable = HashSet::new();
            for agent in &state.agents {
                if !eligible.contains(identity_key(&agent)) || !report.reported.contains(&identity_key(&agent).to_string()) || !delivering(&fresh, identity_key(&agent)) {
                    continue;
                }
                let matches_server = match &delivery_threads {
                    None => true,
                    Some(threads) => match route(agent, threads) {
                        Route::Deliver => true,
                        Route::Mismatch => {
                            if route_warnings.insert(agent.name.clone()) {
                                say(&format!(
                                    "{}: bridge thread {} does not match the server's thread {}; refusing delivery",
                                    agent.name, agent.thread, threads[identity_key(&agent)]
                                ));
                            }
                            false
                        }
                        Route::Unknown => {
                            if route_warnings.insert(agent.name.clone()) {
                                say(&format!("{}: the server has no Codex thread for this session (unknown session or no thread); refusing delivery", agent.name));
                            }
                            false
                        }
                    },
                };
                if matches_server {
                    deliverable.insert(agent.name.clone());
                }
            }
            for agent in state.agents.iter_mut().filter(|a| deliverable.contains(&a.name)) {
                deliver(agent, now(), codex, server, settings, say);
            }
            state.save(state_path)?;
        }
        done += 1;
        if passes.is_some_and(|p| done >= p) {
            // the bridge stops: every wait is ended (each thread leaves after its current window)
            server.sync(&[]);
            return Ok(());
        }
        std::thread::sleep(every);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::collections::{HashMap, HashSet, VecDeque};

    fn temp(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        std::env::temp_dir().join(format!("drtasks-bridge-{tag}-{}-{nanos}", std::process::id())).join("bridge.json")
    }

    #[tokio::test]
    async fn bridge_parses_codex_ids_from_the_real_server_sessions_payload() {
        use axum::body::{to_bytes, Body};
        use axum::http::{Method, Request};
        use drtasks_server::app::{router, AppState};
        use drtasks_server::db::{Db, RegisterOptions};
        use tower::ServiceExt;

        let mut db = Db::open(":memory:").unwrap();
        let session = db.register_with(
            Some("codex-live"),
            "p1",
            "dev",
            &RegisterOptions { codex_thread: Some("real-thread".into()), ..Default::default() },
        ).unwrap();
        let app = router(AppState::new(db, "bridge-test-token".into(), PathBuf::from("/nonexistent"), Duration::from_secs(1)));
        let request = Request::builder()
            .method(Method::GET)
            .uri("/api/sessions")
            .header("authorization", "Bearer bridge-test-token")
            .body(Body::empty())
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let server_payload: serde_json::Value = serde_json::from_slice(&body).unwrap();

        assert_eq!(sessions_by_name(&server_payload).get("codex-live"), Some(&(session.id.clone(), "real-thread".into())));
        assert_eq!(codex_threads_by_session_id(&server_payload).get(&session.id).map(String::as_str), Some("real-thread"));
    }

    fn agent(name: &str, thread: &str) -> Agent {
        Agent { id: String::new(), name: name.into(), project: "p1".into(), thread: thread.into(), deliveries: Vec::new(), delivered: Vec::new(), codex_segments: Vec::new() }
    }

    fn cleanup(path: &Path) {
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// Codex as the tests need it: which threads can be read, which are busy, what their user
    /// messages say, and what was queued. `queue` may make the message appear in the thread (the way
    /// a running client starts it) or not.
    #[derive(Default)]
    struct FakeCodex {
        readable: HashSet<String>,
        busy: HashSet<String>,
        messages: HashMap<String, Vec<String>>,
        queued: Vec<(String, String, bool)>,
        /// A queued message shows up in the thread at once (an idle thread that its client runs).
        run_queued: bool,
        version: Option<String>,
        has_queue: bool,
        /// The bounded rollout activity signal cannot be read for now.
        activity_fails: bool,
        token_snapshots: HashMap<String, crate::codex_usage::TokenCounts>,
        models: HashMap<String, String>,
    }

    impl FakeCodex {
        fn new() -> FakeCodex {
            FakeCodex { version: Some("codex-cli 0.166.0".into()), has_queue: true, ..Default::default() }
        }
        fn readable(mut self, threads: &[&str]) -> FakeCodex {
            self.readable = threads.iter().map(|t| t.to_string()).collect();
            self
        }
    }

    impl CodexLink for FakeCodex {
        fn reachable(&mut self, thread: &str) -> bool {
            self.readable.contains(thread)
        }
        fn reading(&mut self, thread: &str) -> Option<Reading> {
            self.readable.contains(thread).then(|| Reading { model: self.models.get(thread).cloned(), effort: None })
        }
    }

    impl Codex for FakeCodex {
        fn version(&mut self) -> Result<String, String> {
            self.version.clone().ok_or_else(|| "no codex".to_string())
        }
        fn has_queue(&mut self) -> bool {
            self.has_queue
        }
        fn queue(&mut self, thread: &str, text: &str, resume: bool) -> Result<(), String> {
            self.queued.push((thread.into(), text.into(), resume));
            if self.run_queued {
                self.messages.entry(thread.into()).or_default().push(text.into());
            }
            Ok(())
        }
        fn activity(&mut self, thread: &str) -> Result<Activity, String> {
            if self.activity_fails || !self.readable.contains(thread) {
                return Err("the thread is not loaded".into());
            }
            Ok(if self.busy.contains(thread) { Activity::Running } else { Activity::Idle })
        }
        fn token_usage(&mut self, thread: &str) -> Option<crate::codex_usage::TokenCounts> {
            self.token_snapshots.get(thread).copied()
        }
    }

    /// The server as the tests need it: the heartbeats, the work it hands out, and what it was told.
    #[derive(Default)]
    struct FakeServer {
        threads: Option<HashMap<String, String>>,
        thread_reads: VecDeque<Option<HashMap<String, String>>>,
        beats: Vec<String>,
        work: VecDeque<Work>,
        /// One wait answer with several parts (notes, then the task), handed out once.
        batch: Option<Vec<Work>>,
        /// The agents that may take work now (from the last `sync`).
        free: Vec<String>,
        /// The agents that hold something (what `holders` answers).
        holding: std::collections::HashSet<String>,
        /// How many times a wait was offered (an agent listed as free by `sync`).
        offers: usize,
        /// An in-flight wait answers even though the agent is no longer free (the repeat case).
        answer_anyway: bool,
        progress: Vec<(String, String, String)>,
        received: HashSet<String>,
        delivery_states: HashMap<String, DeliveryState>,
        delivery_holder: Option<String>,
        owner_notes: Vec<(String, String)>,
        segment_starts: Vec<(String, String, crate::codex_usage::TokenCounts, Option<String>)>,
        segment_updates: Vec<(String, String, crate::codex_usage::TokenCounts, Option<String>)>,
    }

    impl Waits for FakeServer {
        /// The agents that may take work are the ones the loop lists as free.
        fn sync(&mut self, agents: &[(String, bool)]) {
            // an empty list is the end of a run: the free list of the last pass stays for the next run
            if !agents.is_empty() {
                self.free = agents.iter().filter(|(_, free)| *free).map(|(n, _)| n.clone()).collect();
                self.offers += self.free.len();
            }
        }
        /// One answer for each free agent, once: the next batch (or work) the test scripted.
        fn arrived(&mut self) -> Vec<Arrival> {
            let mut out = Vec::new();
            if self.answer_anyway {
                let name = "codex-1".to_string();
                if let Some(w) = self.work.pop_front() {
                    out.push(Arrival::Work(name, vec![w]));
                }
                return out;
            }
            for name in std::mem::take(&mut self.free) {
                if let Some(batch) = self.batch.take() {
                    out.push(Arrival::Work(name, batch));
                } else if let Some(w) = self.work.pop_front() {
                    out.push(Arrival::Work(name, vec![w]));
                }
            }
            out
        }
    }

    impl Server for FakeServer {
        fn codex_threads(&mut self) -> Result<Option<HashMap<String, String>>, String> {
            Ok(self.thread_reads.pop_front().unwrap_or_else(|| self.threads.clone()))
        }

        fn heartbeat(&mut self, name: &str) -> Result<(), String> {
            self.beats.push(name.into());
            Ok(())
        }
        fn holders(&mut self) -> Result<std::collections::HashSet<String>, String> {
            Ok(self.holding.clone())
        }
        fn progress(&mut self, task: &str, name: &str, note: &str) -> Result<(), String> {
            self.progress.push((task.into(), name.into(), note.into()));
            Ok(())
        }
        fn delivery_state(&mut self, task: &str) -> Result<DeliveryState, String> {
            let mut state = self.delivery_states.get(task).cloned().unwrap_or_else(|| DeliveryState {
                status: "in_progress".into(),
                holder_id: Some(self.delivery_holder.clone().unwrap_or_else(|| "codex-1".into())),
                reviewer_id: None,
                received_at: None,
            });
            if self.received.contains(task) {
                state.received_at = Some("2026-11-22T00:00:00Z".into());
            }
            Ok(state)
        }
        fn segment_start(&mut self, task: &str, session_id: &str, usage: crate::codex_usage::TokenCounts, model: Option<&str>) -> Result<(), String> {
            self.segment_starts.push((task.into(), session_id.into(), usage, model.map(str::to_string)));
            Ok(())
        }
        fn segment_update(&mut self, task: &str, session_id: &str, usage: crate::codex_usage::TokenCounts, model: Option<&str>) -> Result<(), String> {
            self.segment_updates.push((task.into(), session_id.into(), usage, model.map(str::to_string)));
            Ok(())
        }
        fn owner_note(&mut self, task: &str, text: &str) -> Result<usize, String> {
            self.owner_notes.push((task.into(), text.into()));
            Ok(1)
        }
    }

    fn work(task: &str) -> Work {
        Work { task: task.into(), ack: true, text: format!("TASK {task} (dev, p1): the job\npoints: 2\ndescription:\nd\nacceptance:\na") }
    }

    const SETTINGS: Settings = Settings { timeout: 120.0 };

    fn facts(received: bool, busy: bool, attempts: u32, waited: f64, notified: bool) -> Facts {
        Facts { received, idle: !busy, running: busy, attempts, waited, timeout: 120.0, notified }
    }

    #[test]
    fn startup_pruning_drops_finished_or_reassigned_records_but_keeps_a_received_active_marker() {
        let mut a = agent("codex-1", "t-1");
        a.deliveries = vec![
            start_delivery(work("T-1"), "active-received".into()),
            start_delivery(work("T-2"), "done".into()),
            start_delivery(work("T-3"), "reassigned".into()),
        ];
        a.delivered = vec!["T-1".into(), "T-2".into(), "T-3".into()];
        let states = HashMap::from([
            ("T-1".into(), DeliveryState { status: "in_progress".into(), holder_id: Some("codex-1".into()), reviewer_id: None, received_at: Some("now".into()) }),
            ("T-2".into(), DeliveryState { status: "done".into(), holder_id: None, reviewer_id: None, received_at: None }),
            ("T-3".into(), DeliveryState { status: "in_progress".into(), holder_id: Some("someone-else".into()), reviewer_id: None, received_at: None }),
        ]);
        prune_agent_deliveries(&mut a, &states);
        assert_eq!(a.deliveries, Vec::<Delivery>::new(), "received and stale queue messages are discarded");
        assert_eq!(a.delivered, vec!["T-1"], "only the active task marker remains to suppress a duplicate pick");
    }

    #[test]
    fn only_one_bridge_process_can_own_a_state_file_at_a_time() {
        let path = temp("run-lock");
        let first = RunLock::acquire(&path).unwrap();
        let second = RunLock::acquire(&path).unwrap_err();
        assert!(second.contains("another bridge process"), "{second}");
        drop(first);
        assert!(RunLock::acquire(&path).is_ok(), "the lock is released after the bridge stops");
        let _ = std::fs::remove_file(path.with_extension("lock"));
        cleanup(&path);
    }

    // ---------- the rule ----------

    #[test]
    fn a_server_receipt_stops_delivery_whatever_else_is_true() {
        assert_eq!(decide(facts(true, false, 1, 0.0, false)), Step::Received);
        assert_eq!(decide(facts(true, true, 2, 999.0, true)), Step::Received);
    }

    #[test]
    fn delivery_state_checks_the_active_holder_for_work_and_review() {
        let work = DeliveryState { status: "in_progress".into(), holder_id: Some("dev-id".into()), reviewer_id: None, received_at: None };
        assert!(work.is_held_by("dev-id"));
        assert!(!work.is_held_by("other"));
        let review = DeliveryState { status: "reviewing".into(), holder_id: None, reviewer_id: Some("review-id".into()), received_at: None };
        assert!(review.is_held_by("review-id"));
        for status in ["in_review", "done", "released", "cancelled", "todo"] {
            assert!(!DeliveryState { status: status.into(), holder_id: Some("dev-id".into()), reviewer_id: Some("dev-id".into()), received_at: None }.is_held_by("dev-id"), "{status}");
        }
    }

    async fn server_call(app: &axum::Router, method: &str, uri: &str, body: Option<serde_json::Value>) -> (axum::http::StatusCode, serde_json::Value) {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;
        let mut request = Request::builder().method(method).uri(uri).header("authorization", "Bearer bridge-test-token");
        let body = match body {
            Some(value) => {
                request = request.header("content-type", "application/json");
                Body::from(serde_json::to_vec(&value).unwrap())
            }
            None => Body::empty(),
        };
        let response = tokio::time::timeout(Duration::from_secs(20), app.clone().oneshot(request.body(body).unwrap()))
            .await
            .expect("server response within shared test deadline")
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value = serde_json::from_slice(&bytes).unwrap_or_else(|_| serde_json::Value::Null);
        (status, value)
    }

    #[tokio::test]
    async fn real_server_task_payload_stops_later_retry_and_drops_a_completed_ping_nudge() {
        use axum::http::StatusCode;
        use drtasks_server::app::{router, AppState};
        use drtasks_server::db::Db;

        let db = Db::open(":memory:").unwrap();
        let app = router(AppState::new(db, "bridge-test-token".into(), PathBuf::from("/no-prompts"), Duration::from_millis(10)));
        let (status, registered) = server_call(&app, "POST", "/api/register", Some(serde_json::json!({"name":"codex-1","project":"p1","role":"dev","codex_thread":"thread-1"}))).await;
        assert_eq!(status, StatusCode::OK, "{registered}");
        let session_id = registered["id"].as_str().unwrap().to_owned();
        let (status, created) = server_call(&app, "POST", "/api/tasks", Some(serde_json::json!({
            "project":"p1","title":"delivery regression","description":"d","acceptance":"a","assignee_role":"dev","owner_role":"architect","ready":true
        }))).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let task = created["id"].as_str().unwrap().to_owned();
        let (status, picked) = server_call(&app, "GET", "/api/wait?name=codex-1&secs=1", None).await;
        assert_eq!(status, StatusCode::OK, "{picked}");
        assert_eq!(picked["task"]["status"], "in_progress");
        assert_eq!(picked["task"]["holder_id"], session_id);

        let (status, received) = server_call(&app, "POST", &format!("/api/tasks/{task}/progress"), Some(serde_json::json!({"name":"codex-1","note":"received"}))).await;
        assert_eq!(status, StatusCode::OK, "{received}");
        let (status, full_task) = server_call(&app, "GET", &format!("/api/tasks/{task}"), None).await;
        assert_eq!(status, StatusCode::OK, "{full_task}");
        assert!(full_task.get("received_at").is_none(), "the full endpoint wraps fields under task: {full_task}");
        assert!(full_task["task"]["received_at"].is_string());
        let (status, payload_after_ack) = server_call(&app, "GET", &format!("/api/tasks/{task}/delivery"), None).await;
        assert_eq!(status, StatusCode::OK, "{payload_after_ack}");
        let ack_state = delivery_state_from_payload(&payload_after_ack).unwrap();
        assert!(ack_state.received_at.is_some(), "the compact server payload carries the receipt: {payload_after_ack}");
        assert!(ack_state.is_held_by(&session_id));

        let mut a = agent("codex-1", "thread-1");
        a.id = session_id.clone();
        a.delivered.push(task.clone());
        a.deliveries.push(Delivery { id: "delivery-ack".into(), task: task.clone(), text: "work".into(), attempts: 1, queued_at: Some(0.0), resume: false, notified: false, refreshed_at: Some(0.0), ack: true, read_error: None });
        let mut codex = FakeCodex::new().readable(&["thread-1"]);
        let mut server = FakeServer { delivery_states: HashMap::from([(task.clone(), ack_state)]), ..Default::default() };
        let mut say = Vec::new();
        deliver(&mut a, 600.0, &mut codex, &mut server, SETTINGS, &mut |line| say.push(line.to_owned()));
        assert!(a.deliveries.is_empty(), "receipt drops the bridge delivery: {a:?}");
        assert!(codex.queued.is_empty() && server.owner_notes.is_empty() && server.progress.is_empty(), "received items get no retry, notice or waiting refresh");

        let mut received_nudge_agent = agent("codex-1", "thread-1");
        received_nudge_agent.id = session_id.clone();
        received_nudge_agent.deliveries.push(Delivery { id: "received-ping".into(), task: task.clone(), text: "reply with drtasks_progress".into(), attempts: 0, queued_at: None, resume: false, notified: false, refreshed_at: None, ack: false, read_error: None });
        deliver(&mut received_nudge_agent, 610.0, &mut codex, &mut server, SETTINGS, &mut |line| say.push(line.to_owned()));
        assert!(received_nudge_agent.deliveries.is_empty() && codex.queued.is_empty(), "a ping nudge is also suppressed after the receipt");

        let (status, completed) = server_call(&app, "POST", &format!("/api/tasks/{task}/complete"), Some(serde_json::json!({"name":"codex-1","feedback":"done"}))).await;
        assert_eq!(status, StatusCode::OK, "{completed}");
        let (status, approved) = server_call(&app, "POST", &format!("/api/tasks/{task}/approve"), Some(serde_json::json!({}))).await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        let (status, payload_after_done) = server_call(&app, "GET", &format!("/api/tasks/{task}/delivery"), None).await;
        assert_eq!(status, StatusCode::OK, "{payload_after_done}");
        let done_state = delivery_state_from_payload(&payload_after_done).unwrap();
        assert_eq!(done_state.status, "done");
        let nudge = Delivery { id: "ping-nudge".into(), task: task.clone(), text: "ping".into(), attempts: 0, queued_at: None, resume: false, notified: false, refreshed_at: None, ack: false, read_error: None };
        let mut ping_agent = agent("codex-1", "thread-1");
        ping_agent.id = session_id;
        ping_agent.delivered.push(task.clone());
        ping_agent.deliveries.push(nudge.clone());
        server.delivery_states.insert(task, done_state);
        deliver(&mut ping_agent, 900.0, &mut codex, &mut server, SETTINGS, &mut |line| say.push(line.to_owned()));
        assert!(ping_agent.deliveries.is_empty() && ping_agent.delivered.is_empty(), "a completed task drops pending delivery and delivered marker");
        assert_eq!(codex.queued.len(), 0, "a ping nudge for completed work is never queued");
        assert!(server.owner_notes.is_empty());
    }

    #[test]
    fn a_saved_codex_thread_is_usable_only_when_it_matches_the_server_record() {
        let agent = Agent {
            id: String::new(),
            name: "dev-7".into(),
            project: "funny_sims".into(),
            thread: "thread-seven".into(),
            deliveries: Vec::new(),
            delivered: Vec::new(),
            codex_segments: Vec::new(),
        };
        assert_eq!(route(&agent, &HashMap::from([("dev-7".into(), "thread-seven".into())])), Route::Deliver);
        assert_eq!(route(&agent, &HashMap::from([("dev-7".into(), "thread-eight".into())])), Route::Mismatch);
        assert_eq!(route(&agent, &HashMap::new()), Route::Unknown);
    }

    #[test]
    fn old_name_keyed_bridge_state_gets_a_backup_before_id_migration() {
        let path = temp("bridge-id-migration");
        let mut state = BridgeState { agents: vec![agent("dev-1", "thread-1")] };
        state.save(&path).unwrap();
        let mappings = HashMap::from([("dev-1".to_string(), ("session-1".to_string(), "thread-1".to_string()))]);
        assert!(migrate_legacy_state(&path, &mut state, &mappings).unwrap());
        assert!(path.with_extension("json.bak").exists());
        assert_eq!(BridgeState::load(&path).unwrap().agents[0].id, "session-1");
        cleanup(&path);
    }

    #[test]
    fn registration_uses_an_explicit_isolated_bridge_state_and_skips_other_servers() {
        let home = temp("register-isolation");
        let isolated = home.join("tmp/bridge.json");
        assert_eq!(
            registration_state_path("http://127.0.0.1:8788", Some(isolated.to_str().unwrap()), Some(home.to_str().unwrap())),
            Some(isolated)
        );
        assert_eq!(registration_state_path("http://127.0.0.1:8788", None, Some(home.to_str().unwrap())), None);
        assert_eq!(
            registration_state_path("http://127.0.0.1:8787", None, Some(home.to_str().unwrap())),
            Some(home.join(".config/drtasks/bridge.json"))
        );
        let selected = registration_state_path(
            "http://127.0.0.1:8788",
            Some(home.join("tmp/bridge.json").to_str().unwrap()),
            Some(home.to_str().unwrap()),
        )
        .unwrap();
        remember(
            &selected,
            Agent { id: String::new(), name: "demo".into(), project: "drtasks".into(), thread: "codex-thread".into(), deliveries: Vec::new(), delivered: Vec::new(), codex_segments: Vec::new() },
        )
        .unwrap();
        assert!(selected.exists(), "an explicitly isolated bridge can store its own session");
        assert!(!home.join(".config/drtasks/bridge.json").exists(), "the default bridge file is untouched");
        cleanup(&home.join("dummy"));
    }

    #[test]
    fn the_first_queueing_is_the_same_for_a_busy_and_an_idle_thread() {
        assert_eq!(decide(facts(false, false, 0, 0.0, false)), Step::Queue { resume: false });
        assert_eq!(decide(facts(false, true, 0, 0.0, false)), Step::Queue { resume: false });
    }

    #[test]
    fn a_busy_thread_holds_the_message_and_is_never_retried_or_sent_a_second_one() {
        assert_eq!(decide(facts(false, true, 1, 10_000.0, false)), Step::Wait, "waited for, however long");
        assert_eq!(decide(facts(false, true, 2, 10_000.0, false)), Step::Wait);
    }

    #[test]
    fn an_idle_thread_gets_the_message_within_the_timeout_or_one_retry_with_resume() {
        assert_eq!(decide(facts(false, false, 1, 119.0, false)), Step::Wait, "still inside the timeout");
        assert_eq!(decide(facts(false, false, 1, 120.0, false)), Step::Queue { resume: true }, "the one retry, with the same id");
    }

    #[test]
    fn a_server_receipt_is_done_and_nothing_is_queued_again() {
        // the repeat got into the thread: the delivery is acknowledged, never queued a third time
        assert_eq!(decide(facts(true, false, 2, 500.0, false)), Step::Received);
        assert_eq!(decide(facts(true, true, 2, 0.0, false)), Step::Received);
    }

    #[test]
    fn a_second_timeout_tells_the_owner_once_and_nothing_more_is_queued() {
        assert_eq!(decide(facts(false, false, 2, 500.0, false)), Step::Notify);
        assert_eq!(decide(facts(false, false, 2, 500.0, true)), Step::Wait, "the owner was told: no repeat");
    }

    // ---------- the message ----------

    #[test]
    fn the_message_starts_with_its_delivery_id_and_carries_the_task_block_and_the_next_steps() {
        let text = message("abc123", "T-7", "codex-1", &work("T-7").text, true);
        assert!(text.starts_with("First action: call MCP tool `drtasks_progress` with `id: T-7`"), "{text}");
        assert!(text.contains("[drtasks delivery abc123]"), "{text}");
        assert!(text.contains(REPEAT_NOTE), "the repeat is named: {text}");
        assert!(text.contains("\nTASK T-7 (dev, p1): the job"), "{text}");
        assert_eq!(marker("abc123"), "[drtasks delivery abc123]");
        let nudge = message("ping", "T-7", "codex-1", &crate::hold::ping_nudge("T-7", "codex-1"), false);
        assert!(nudge.starts_with("First action: reply with `drtasks_progress`"), "{nudge}");
    }

    #[test]
    fn remembering_an_agent_keeps_its_delivery_only_for_the_same_thread() {
        let mut state = BridgeState::default();
        state.remember(agent("codex-1", "t-1"));
        state.agents[0].deliveries = vec![Delivery {
            id: "d1".into(),
            task: "T-1".into(),
            text: "x".into(),
            attempts: 1,
            queued_at: Some(5.0),
            resume: false,
            notified: false,
            refreshed_at: None,
            ack: true,
            read_error: None,
        }];
        state.remember(agent("codex-1", "t-1"));
        assert_eq!(state.agents[0].deliveries.len(), 1, "the same thread: the message may be in it");
        state.remember(agent("codex-1", "t-2"));
        assert!(state.agents[0].deliveries.is_empty(), "a new thread has no delivery");
    }

    // ---------- the loop, with fakes ----------

    /// Runs `passes` passes, the clock moving `step` seconds between them, from `start`.
    fn run_passes(path: &Path, codex: &mut FakeCodex, server: &mut FakeServer, clock: &Cell<f64>, passes: usize, step: f64) -> Vec<String> {
        let mut said = Vec::new();
        for _ in 0..passes {
            run(path, codex, server, SETTINGS, Duration::ZERO, Some(1), &|| clock.get(), &mut |l: &str| said.push(l.to_string())).unwrap();
            clock.set(clock.get() + step);
        }
        said
    }

    fn state_with(path: &Path, agents: &[Agent]) {
        let mut state = BridgeState::default();
        for a in agents {
            state.remember(a.clone());
        }
        state.save(path).unwrap();
    }

    #[test]
    fn a_work_item_is_queued_then_stops_only_after_server_receipt() {
        let path = temp("ack");
        state_with(&path, &[agent("codex-1", "t-1")]);
        let mut codex = FakeCodex::new().readable(&["t-1"]);
        codex.run_queued = true; // an idle thread that runs the queued message at once
        let mut server = FakeServer { work: VecDeque::from([work("T-1")]), ..Default::default() };
        let clock = Cell::new(0.0);
        run_passes(&path, &mut codex, &mut server, &clock, 2, 1.0);
        assert_eq!(codex.queued.len(), 1, "queued once: {:?}", codex.queued);
        let (thread, text, resume) = &codex.queued[0];
        assert_eq!(thread, "t-1");
        assert!(!resume, "the first queueing has no --resume");
        assert!(text.lines().next().unwrap().starts_with("First action: call MCP tool `drtasks_progress`"), "{text}");
        assert!(text.contains("TASK T-1 (dev, p1): the job"), "{text}");
        assert!(BridgeState::load(&path).unwrap().agents[0].deliveries.len() == 1, "delivery remains until receipt");
        server.received.insert("T-1".into());
        run_passes(&path, &mut codex, &mut server, &clock, 1, 1.0);
        assert!(BridgeState::load(&path).unwrap().agents[0].deliveries.is_empty(), "the delivery is over");
        cleanup(&path);
    }

    #[test]
    fn a_codex_pick_sets_the_thread_baseline_and_periodic_growth_survives_a_bridge_restart() {
        let path = temp("codex-cost");
        let mut a = agent("codex-label", "thread-1");
        a.id = "session-id-1".into();
        state_with(&path, &[a]);
        let start = crate::codex_usage::TokenCounts { output: 100, input: 200, cache_write: 0, cache_read: 300 };
        let current = crate::codex_usage::TokenCounts { output: 120, input: 240, cache_write: 0, cache_read: 360 };
        let mut codex = FakeCodex::new().readable(&["thread-1"]);
        codex.run_queued = true;
        codex.token_snapshots.insert("thread-1".into(), start);
        codex.models.insert("thread-1".into(), "codex-test-model".into());
        let mut server = FakeServer {
            threads: Some(HashMap::from([("session-id-1".into(), "thread-1".into())])),
            delivery_holder: Some("session-id-1".into()),
            work: VecDeque::from([work("T-1")]),
            ..Default::default()
        };
        let clock = Cell::new(0.0);
        // The first pass opens the wait; the next pass receives its answer.
        run_passes(&path, &mut codex, &mut server, &clock, 2, 1.0);
        assert_eq!(server.segment_starts, vec![("T-1".into(), "session-id-1".into(), start, Some("codex-test-model".into()))]);

        server.holding.insert("session-id-1".into());
        codex.token_snapshots.insert("thread-1".into(), current);
        clock.set(61.0);
        run_passes(&path, &mut codex, &mut server, &clock, 1, 1.0);
        assert_eq!(server.segment_updates, vec![("T-1".into(), "session-id-1".into(), current, Some("codex-test-model".into()))]);
        assert_eq!(current.growth_since(start), Some(crate::codex_usage::TokenCounts { output: 20, input: 40, cache_write: 0, cache_read: 60 }));

        // A new bridge process reloads the last absolute snapshot from the isolated state file.
        clock.set(122.0);
        run_passes(&path, &mut codex, &mut server, &clock, 1, 1.0);
        assert_eq!(server.segment_updates.len(), 1, "the same thread growth is not sent/count-added again");
        cleanup(&path);
    }

    #[test]
    fn a_busy_thread_gets_one_message_and_no_retry_until_receipt() {
        let path = temp("busy");
        state_with(&path, &[agent("codex-1", "t-1")]);
        let mut codex = FakeCodex::new().readable(&["t-1"]);
        codex.busy.insert("t-1".into());
        let mut server = FakeServer { work: VecDeque::from([work("T-1")]), ..Default::default() };
        let clock = Cell::new(0.0);
        // the turn runs for a long time: twenty minutes of passes
        run_passes(&path, &mut codex, &mut server, &clock, 30, 40.0);
        assert_eq!(codex.queued.len(), 1, "no second message on a busy thread");
        // the turn ends and the agent reports its receipt through the server
        codex.busy.clear();
        server.received.insert("T-1".into());
        run_passes(&path, &mut codex, &mut server, &clock, 1, 1.0);
        assert_eq!(codex.queued.len(), 1);
        assert_eq!(server.progress.len(), 3, "only transport keepalives are sent by the bridge");
        cleanup(&path);
    }

    #[test]
    fn an_idle_thread_that_never_starts_the_message_is_retried_once_then_the_owner_is_told() {
        let path = temp("idle");
        state_with(&path, &[agent("codex-1", "t-1")]);
        let mut codex = FakeCodex::new().readable(&["t-1"]); // queued, never run
        let mut server = FakeServer { work: VecDeque::from([work("T-1")]), ..Default::default() };
        let clock = Cell::new(0.0);
        run_passes(&path, &mut codex, &mut server, &clock, 6, 60.0); // six minutes
        assert_eq!(codex.queued.len(), 2, "queued, then retried once: {:?}", codex.queued.iter().map(|q| q.2).collect::<Vec<_>>());
        assert!(!codex.queued[0].2 && codex.queued[1].2, "the retry is the one with --resume");
        assert_eq!(codex.queued[0].1, codex.queued[1].1, "the same message, the same delivery id");
        assert_eq!(server.owner_notes.len(), 1, "the owner role is told once: {:?}", server.owner_notes);
        assert!(server.owner_notes[0].1.contains("T-1") && server.owner_notes[0].1.contains("--resume"), "{}", server.owner_notes[0].1);
        cleanup(&path);
    }

    #[test]
    fn after_a_restart_server_receipt_prevents_any_retry() {
        let path = temp("restart");
        let mut stored = agent("codex-1", "t-1");
        stored.deliveries = vec![Delivery {
            id: "d9".into(),
            task: "T-1".into(),
            text: "TASK T-1".into(),
            attempts: 1,
            queued_at: Some(0.0),
            resume: false,
            notified: false,
            refreshed_at: Some(0.0),
            ack: true,
            read_error: None,
        }];
        state_with(&path, &[stored]);
        // the holder's server call survived the bridge restart
        let mut codex = FakeCodex::new().readable(&["t-1"]);
        let mut server = FakeServer { received: HashSet::from(["T-1".into()]), ..Default::default() };
        let clock = Cell::new(10.0);
        run_passes(&path, &mut codex, &mut server, &clock, 1, 1.0);
        assert!(codex.queued.is_empty(), "never queued a second time");
        assert_eq!(server.progress.len(), 0, "receipt is the agent's own progress call");
        cleanup(&path);
    }

    #[test]
    fn a_codex_without_queue_shows_its_agents_unreachable_and_nothing_is_sent() {
        let path = temp("noqueue");
        state_with(&path, &[agent("codex-1", "t-1")]);
        let mut codex = FakeCodex::new().readable(&["t-1"]);
        codex.has_queue = false;
        let mut server = FakeServer { work: VecDeque::from([work("T-1")]), ..Default::default() };
        let clock = Cell::new(0.0);
        let said = run_passes(&path, &mut codex, &mut server, &clock, 1, 1.0);
        assert!(said.iter().any(|l| l.contains("codex queue is not available")), "{said:?}");
        assert!(server.beats.is_empty() && codex.queued.is_empty(), "no heartbeat and no message");
        cleanup(&path);
    }

    #[test]
    fn a_missing_codex_is_said_at_startup_and_the_agents_are_unreachable() {
        let path = temp("nocodex");
        state_with(&path, &[agent("codex-1", "t-1")]);
        let mut codex = FakeCodex::new().readable(&["t-1"]);
        codex.version = None;
        let mut server = FakeServer::default();
        let clock = Cell::new(0.0);
        let said = run_passes(&path, &mut codex, &mut server, &clock, 1, 1.0);
        assert!(said.iter().any(|l| l.starts_with("codex is not available")), "{said:?}");
        assert!(server.beats.is_empty());
        cleanup(&path);
    }

    #[test]
    fn a_thread_that_cannot_be_read_keeps_its_delivery_for_later() {
        let path = temp("unreadable");
        state_with(&path, &[agent("codex-1", "t-1")]);
        // reachable, but its bounded activity signal cannot be read: the work is taken, and waits with the bridge
        let mut codex = FakeCodex::new().readable(&["t-1"]);
        codex.activity_fails = true;
        let mut server = FakeServer { work: VecDeque::from([work("T-1")]), ..Default::default() };
        let clock = Cell::new(0.0);
        let said = run_passes(&path, &mut codex, &mut server, &clock, 6, 1.0);
        assert_eq!(codex.queued.len(), 1, "the first message is queued without reading history: {said:?}");
        assert!(!BridgeState::load(&path).unwrap().agents[0].deliveries.is_empty(), "the delivery is kept");
        assert!(said.iter().any(|l| l.contains("cannot be read now")), "{said:?}");
        assert_eq!(said.iter().filter(|l| l.contains("cannot be read now")).count(), 1, "same read failure is logged once per state: {said:?}");
        // the thread can be read again: the delivery can now use the idle timeout rule
        codex.activity_fails = false;
        run_passes(&path, &mut codex, &mut server, &clock, 1, 1.0);
        assert_eq!(codex.queued.len(), 1);
        cleanup(&path);
    }

    #[test]
    fn a_note_is_transport_accepted_and_task_receipt_comes_from_the_server() {
        let path = temp("note-first");
        state_with(&path, &[agent("codex-1", "t-1")]);
        let mut codex = FakeCodex::new().readable(&["t-1"]);
        codex.run_queued = true;
        let note = Work { task: "T-1".into(), ack: false, text: "note from architect-2 on T-1: use the table".into() };
        let mut server = FakeServer { batch: Some(vec![note, work("T-1")]), ..Default::default() };
        let clock = Cell::new(0.0);
        run_passes(&path, &mut codex, &mut server, &clock, 2, 1.0);
        assert_eq!(codex.queued.len(), 1, "the note is accepted by queueing");
        assert!(codex.queued[0].1.contains("note from architect-2 on T-1"), "{}", codex.queued[0].1);
        run_passes(&path, &mut codex, &mut server, &clock, 1, 1.0);
        assert_eq!(codex.queued.len(), 2, "then the task queues");
        assert!(codex.queued[1].1.contains("TASK T-1 (dev, p1): the job"), "{}", codex.queued[1].1);
        assert_ne!(codex.queued[0].1.lines().nth(2), codex.queued[1].1.lines().nth(2), "each has its own delivery id");
        assert!(server.progress.is_empty(), "the bridge does not synthesize agent acknowledgement");
        server.received.insert("T-1".into());
        run_passes(&path, &mut codex, &mut server, &clock, 1, 1.0);
        assert!(BridgeState::load(&path).unwrap().agents[0].deliveries.is_empty());
        cleanup(&path);
    }

    #[test]
    fn a_note_is_done_when_the_queue_accepts_it() {
        let path = temp("note-owner");
        state_with(&path, &[agent("codex-1", "t-1")]);
        let mut codex = FakeCodex::new().readable(&["t-1"]); // queued, never run
        let note = Work { task: "T-1".into(), ack: false, text: "note from architect-2 on T-1: use the table".into() };
        let mut server = FakeServer { batch: Some(vec![note]), ..Default::default() };
        let clock = Cell::new(0.0);
        run_passes(&path, &mut codex, &mut server, &clock, 6, 60.0);
        assert_eq!(codex.queued.len(), 1, "accepted note is not retried by scanning thread history");
        assert!(server.owner_notes.is_empty());
        assert!(server.progress.is_empty(), "a note is never acknowledged on the server");
        cleanup(&path);
    }

    #[test]
    fn a_held_task_is_not_waited_for_for_any_number_of_ticks_and_no_second_message_is_queued() {
        let path = temp("held");
        state_with(&path, &[agent("codex-1", "t-1")]);
        let mut codex = FakeCodex::new().readable(&["t-1"]);
        codex.run_queued = true;
        let mut server = FakeServer { work: VecDeque::from([work("T-1")]), ..Default::default() };
        let clock = Cell::new(0.0);
        // the first pass offers the wait; the task comes on the next and is queued
        run_passes(&path, &mut codex, &mut server, &clock, 2, 1.0);
        assert_eq!(codex.queued.len(), 1);
        // The holder receipt ends delivery; the bridge does not synthesize an agent call.
        server.holding.insert("codex-1".into());
        server.received.insert("T-1".into());
        run_passes(&path, &mut codex, &mut server, &clock, 1, 1.0);
        assert_eq!(server.progress.len(), 0);
        // no wait is offered for N ticks while it holds the item
        let offers = server.offers;
        run_passes(&path, &mut codex, &mut server, &clock, 30, 10.0);
        assert_eq!(server.offers, offers, "no wait while the agent holds an item");
        assert_eq!(codex.queued.len(), 1, "no second message");
        assert_eq!(server.progress.len(), 0, "the agent's receipt is the ack; no transport refresh after receipt");
        cleanup(&path);
    }

    #[test]
    fn a_wait_that_answers_with_a_task_already_delivered_and_still_held_is_dropped_with_one_line() {
        let path = temp("repeat");
        state_with(&path, &[agent("codex-1", "t-1")]);
        let mut codex = FakeCodex::new().readable(&["t-1"]);
        codex.run_queued = true;
        let mut server = FakeServer { work: VecDeque::from([work("T-1")]), ..Default::default() };
        let clock = Cell::new(0.0);
        run_passes(&path, &mut codex, &mut server, &clock, 2, 1.0);
        server.holding.insert("codex-1".into());
        run_passes(&path, &mut codex, &mut server, &clock, 1, 1.0);
        // a wait that was open when the agent started to hold answers with the same task again
        server.answer_anyway = true;
        server.work.push_back(work("T-1"));
        let said = run_passes(&path, &mut codex, &mut server, &clock, 1, 1.0);
        assert_eq!(codex.queued.len(), 1, "the repeat is not queued");
        assert_eq!(said.iter().filter(|l| l.contains("already delivered and is still held")).count(), 1, "{said:?}");
        cleanup(&path);
    }

    #[test]
    fn duplicate_task_arrivals_in_one_batch_make_exactly_one_delivery() {
        let path = temp("duplicate-arrivals");
        state_with(&path, &[agent("codex-1", "t-1")]);
        let mut codex = FakeCodex::new().readable(&["t-1"]);
        let mut server = FakeServer { batch: Some(vec![work("T-1"), work("T-1")]), ..Default::default() };
        let clock = Cell::new(0.0);
        let said = run_passes(&path, &mut codex, &mut server, &clock, 2, 1.0);
        assert_eq!(codex.queued.len(), 1, "duplicate arrivals must not create a second bridge delivery: {said:?}");
        assert_eq!(BridgeState::load(&path).unwrap().agents[0].delivered, vec!["T-1"]);
        cleanup(&path);
    }

    #[test]
    fn a_stale_persisted_delivery_is_pruned_before_it_can_block_the_next_wait() {
        let path = temp("startup-prune");
        let mut a = agent("codex-1", "t-1");
        a.deliveries.push(start_delivery(work("T-9"), "stale-delivery".into()));
        a.delivered.push("T-9".into());
        state_with(&path, &[a]);
        let mut codex = FakeCodex::new().readable(&["t-1"]);
        let mut server = FakeServer {
            delivery_states: HashMap::from([("T-9".into(), DeliveryState { status: "done".into(), holder_id: None, reviewer_id: None, received_at: None })]),
            ..Default::default()
        };
        let clock = Cell::new(0.0);
        run_passes(&path, &mut codex, &mut server, &clock, 1, 1.0);
        let saved = BridgeState::load(&path).unwrap();
        assert!(saved.agents[0].deliveries.is_empty() && saved.agents[0].delivered.is_empty());
        assert_eq!(server.offers, 1, "the stale delivery no longer blocks the free wait");
        assert!(codex.queued.is_empty(), "finished work is never queued");
        cleanup(&path);
    }

    #[test]
    fn when_the_agent_holds_nothing_again_the_waits_resume_and_a_released_task_may_come_again() {
        let path = temp("resume");
        state_with(&path, &[agent("codex-1", "t-1")]);
        let mut codex = FakeCodex::new().readable(&["t-1"]);
        codex.run_queued = true;
        let mut server = FakeServer { work: VecDeque::from([work("T-1")]), ..Default::default() };
        let clock = Cell::new(0.0);
        run_passes(&path, &mut codex, &mut server, &clock, 3, 1.0);
        server.received.insert("T-1".into());
        server.holding.insert("codex-1".into());
        run_passes(&path, &mut codex, &mut server, &clock, 3, 1.0);
        let offers = server.offers;
        // the agent releases T-1 (it holds nothing): the waits are offered again, and the next task comes
        server.holding.clear();
        server.received.clear();
        server.work.push_back(work("T-2"));
        server.work.push_back(work("T-1"));
        run_passes(&path, &mut codex, &mut server, &clock, 2, 1.0);
        server.received.insert("T-2".into());
        run_passes(&path, &mut codex, &mut server, &clock, 4, 1.0);
        assert!(server.offers > offers, "a wait is offered again");
        let queued: Vec<String> = codex.queued.iter().map(|q| q.1.clone()).collect();
        assert!(queued.iter().any(|t| t.contains("TASK T-2 ")), "{queued:?}");
        assert_eq!(queued.iter().filter(|t| t.contains("TASK T-1 ")).count(), 2, "T-1 again after its release: {queued:?}");
        cleanup(&path);
    }

    #[test]
    fn the_agents_survive_a_restart_of_the_bridge() {
        let path = temp("restart-agents");
        remember(&path, agent("codex-1", "t-1")).unwrap();
        remember(&path, agent("codex-2", "t-2")).unwrap();
        // a new process reads the same file: nothing has to register again
        let after_restart = BridgeState::load(&path).unwrap();
        assert_eq!(after_restart.agents, vec![agent("codex-1", "t-1"), agent("codex-2", "t-2")]);
        // a heartbeat from the restarted bridge goes out for both
        let mut link = FakeCodex::new().readable(&["t-1", "t-2"]);
        let mut beats = Vec::new();
        let mut hb = |name: &str| {
            beats.push(name.to_string());
            Ok(())
        };
        let report = tick(&after_restart, &mut link, &mut hb);
        assert_eq!(report.reported, vec!["codex-1", "codex-2"]);
        assert_eq!(beats, vec!["codex-1", "codex-2"]);
        cleanup(&path);
    }

    #[test]
    fn a_bridge_heartbeat_and_report_are_addressed_by_session_id() {
        let mut agent = agent("codex-label", "t-1");
        agent.id = "stable-session-id".into();
        let state = BridgeState { agents: vec![agent] };
        let mut link = FakeCodex::new().readable(&["t-1"]);
        let mut heartbeats = Vec::new();
        let mut heartbeat = |session_id: &str| {
            heartbeats.push(session_id.to_string());
            Ok(())
        };

        let report = tick(&state, &mut link, &mut heartbeat);

        assert_eq!(heartbeats, vec!["stable-session-id"]);
        assert_eq!(report.reported, vec!["stable-session-id"]);
    }

    #[test]
    fn remembering_an_agent_again_replaces_its_entry_and_a_missing_file_is_empty() {
        let path = temp("upsert");
        assert_eq!(BridgeState::load(&path).unwrap(), BridgeState::default(), "no file: nothing to look after");
        remember(&path, agent("codex-1", "old")).unwrap();
        remember(&path, agent("codex-1", "new")).unwrap();
        let state = BridgeState::load(&path).unwrap();
        assert_eq!(state.agents, vec![agent("codex-1", "new")]);
        cleanup(&path);
    }

    #[test]
    fn a_damaged_state_file_is_an_error_that_names_it() {
        let path = temp("damaged");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{ not json").unwrap();
        let err = BridgeState::load(&path).unwrap_err();
        assert!(err.contains(&path.display().to_string()) && err.contains("not a bridge state file"), "{err}");
        cleanup(&path);
    }

    /// A link that reads one thread and reports its model; the effort is unknown.
    struct ValuesLink;

    impl CodexLink for ValuesLink {
        fn reachable(&mut self, _thread: &str) -> bool {
            true
        }
        fn reading(&mut self, _thread: &str) -> Option<Reading> {
            Some(Reading { model: Some("m1".into()), effort: None })
        }
    }

    #[test]
    fn the_values_a_thread_reports_are_passed_on_and_a_thread_that_reports_none_passes_none() {
        let mut state = BridgeState::default();
        state.remember(agent("codex-1", "up"));
        let mut hb = |_: &str| -> Result<(), String> { Ok(()) };
        let mut values = ValuesLink;
        let report = tick(&state, &mut values, &mut hb);
        assert_eq!(report.readings, vec![("codex-1".to_string(), Reading { model: Some("m1".into()), effort: None })]);
        assert_eq!(report.reported, vec!["codex-1"], "the heartbeat still goes out");
        // a thread that reports no values adds no reading: the stored values stay as they are
        let mut link = FakeCodex::new().readable(&["up"]);
        let report = tick(&state, &mut link, &mut hb);
        assert!(report.readings.is_empty());
    }

    #[test]
    fn a_reachable_thread_gets_a_heartbeat_and_an_unreachable_one_gets_none() {
        let mut state = BridgeState::default();
        state.remember(agent("codex-1", "up"));
        state.remember(agent("codex-2", "down"));
        let mut link = FakeCodex::new().readable(&["up"]);
        let mut beats = Vec::new();
        let mut hb = |name: &str| {
            beats.push(name.to_string());
            Ok(())
        };
        let report = tick(&state, &mut link, &mut hb);
        assert_eq!(report, TickReport { reported: vec!["codex-1".into()], unreachable: vec!["codex-2".into()], failed: vec![], readings: vec![] });
        assert_eq!(beats, vec!["codex-1"], "no heartbeat for the unreachable session");
    }

    #[test]
    fn a_failed_heartbeat_is_reported_not_hidden() {
        let mut state = BridgeState::default();
        state.remember(agent("codex-1", "up"));
        let mut link = FakeCodex::new().readable(&["up"]);
        let mut hb = |_: &str| Err("the server is down".to_string());
        let report = tick(&state, &mut link, &mut hb);
        assert_eq!(report.failed, vec![("codex-1".to_string(), "the server is down".to_string())]);
        assert!(report.reported.is_empty());
    }

    #[test]
    fn the_loop_reports_each_change_once_and_keeps_beating_after_a_restart() {
        let path = temp("loop");
        remember(&path, agent("codex-1", "up")).unwrap();
        let clock = Cell::new(0.0);
        let mut codex = FakeCodex::new().readable(&["up"]);
        let mut server = FakeServer::default();
        let mut said = Vec::new();
        run(&path, &mut codex, &mut server, SETTINGS, Duration::ZERO, Some(3), &|| clock.get(), &mut |l: &str| said.push(l.to_string())).unwrap();
        assert_eq!(server.beats.len(), 3, "one heartbeat per pass");
        assert_eq!(said.iter().filter(|l| l.contains("reachable, reported")).count(), 1, "the same state is not said again: {said:?}");

        // the bridge stops (no more heartbeats) and runs again from the same file: beats resume
        let mut codex = FakeCodex::new().readable(&[]);
        let mut server = FakeServer::default();
        let mut said = Vec::new();
        run(&path, &mut codex, &mut server, SETTINGS, Duration::ZERO, Some(1), &|| clock.get(), &mut |l: &str| said.push(l.to_string())).unwrap();
        assert!(server.beats.is_empty(), "no heartbeat while the thread is not reachable");
        assert!(said.iter().any(|l| l == "codex-1: not reachable; the server shows it unreachable after its heartbeat timeout"), "{said:?}");
        let mut codex = FakeCodex::new().readable(&["up"]);
        let mut server = FakeServer::default();
        run(&path, &mut codex, &mut server, SETTINGS, Duration::ZERO, Some(1), &|| clock.get(), &mut |_: &str| {}).unwrap();
        assert_eq!(server.beats, vec!["codex-1"], "restored without registering again");
        cleanup(&path);
    }

    #[test]
    fn the_loop_warns_once_and_ignores_mismatched_and_unknown_server_sessions() {
        let path = temp("bad-route");
        remember(&path, agent("dev-7", "thread-seven")).unwrap();
        remember(&path, agent("ghost", "thread-ghost")).unwrap();
        let clock = Cell::new(0.0);
        let mut codex = FakeCodex::new().readable(&["thread-seven", "thread-ghost"]);
        let mut server = FakeServer {
            threads: Some(HashMap::from([("dev-7".into(), "thread-seven".into())])),
            thread_reads: VecDeque::from([
                Some(HashMap::from([("dev-7".into(), "thread-seven".into())])),
                Some(HashMap::from([("dev-7".into(), "thread-seven".into())])),
                Some(HashMap::from([("dev-7".into(), "thread-seven".into())])),
                Some(HashMap::from([("dev-7".into(), "thread-eight".into())])),
            ]),
            work: VecDeque::from([work("T-131")]),
            ..Default::default()
        };
        let mut said = Vec::new();
        run(&path, &mut codex, &mut server, SETTINGS, Duration::ZERO, Some(2), &|| clock.get(), &mut |line: &str| said.push(line.to_string())).unwrap();
        assert_eq!(server.beats, vec!["dev-7", "dev-7"], "the unknown session is never heartbeated");
        assert_eq!(server.offers, 1, "the unknown session is never offered work");
        assert!(codex.queued.is_empty(), "a thread that changed during the pass never receives the message");
        assert_eq!(said.iter().filter(|line| line.contains("does not match the server's thread")).count(), 1, "mismatch warned once: {said:?}");
        assert_eq!(said.iter().filter(|line| line.contains("unknown session or no thread")).count(), 1, "unknown warned once: {said:?}");
        cleanup(&path);
    }


    // ---------- the long waits (T-88): one per agent, on its own thread ----------

    /// A work source that answers from a script, and says how often it was asked.
    struct ScriptedSource {
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        script: std::sync::Arc<std::sync::Mutex<VecDeque<Result<Vec<Work>, String>>>>,
    }

    impl WorkSource for ScriptedSource {
        fn next_work(&mut self, _name: &str) -> Result<Vec<Work>, String> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match self.script.lock().unwrap().pop_front() {
                Some(answer) => answer,
                // the server's window ended with nothing: the wait goes on
                None => {
                    std::thread::sleep(Duration::from_millis(5));
                    Ok(Vec::new())
                }
            }
        }
    }

    /// Polls `waits` until `done` says the arrivals are enough (at most 10 s).
    fn arrivals_until(waits: &mut ThreadWaits, done: impl Fn(&[Arrival]) -> bool) -> Vec<Arrival> {
        let started = std::time::Instant::now();
        let mut seen = Vec::new();
        while !done(&seen) && started.elapsed() < Duration::from_secs(10) {
            seen.extend(waits.arrived());
            std::thread::sleep(Duration::from_millis(5));
        }
        seen
    }

    #[test]
    fn each_listed_agent_has_one_wait_and_an_agent_that_is_not_listed_has_none() {
        let made = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (m, a) = (made.clone(), asked.clone());
        let mut waits = ThreadWaits::new(move || {
            m.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::new(ScriptedSource { calls: a.clone(), script: Default::default() }) as Box<dyn WorkSource>
        });
        waits.sync(&[("codex-1".to_string(), true), ("codex-2".to_string(), true)]);
        waits.sync(&[("codex-1".to_string(), true), ("codex-2".to_string(), true)]);
        // the source is made on the thread of its wait: wait (at most 10 s) for both to start
        let started = std::time::Instant::now();
        while made.load(std::sync::atomic::Ordering::SeqCst) < 2 && started.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(made.load(std::sync::atomic::Ordering::SeqCst), 2, "one wait per agent, started once");
        assert_eq!(waits.waits.len(), 2);
        waits.sync(&[("codex-2".to_string(), true)]);
        assert_eq!(waits.waits.keys().cloned().collect::<Vec<_>>(), vec!["codex-2".to_string()], "the removed agent\'s wait is ended");
    }

    #[test]
    fn work_comes_back_as_an_arrival_and_an_error_is_reported_and_the_wait_goes_on() {
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let script = std::sync::Arc::new(std::sync::Mutex::new(VecDeque::from([
            Err("the server is down".to_string()),
            Ok(vec![work("T-9")]),
        ])));
        let (c, sc) = (calls.clone(), script.clone());
        let mut waits = ThreadWaits::new(move || Box::new(ScriptedSource { calls: c.clone(), script: sc.clone() }) as Box<dyn WorkSource>);
        waits.sync(&[("codex-1".to_string(), true)]);
        let seen = arrivals_until(&mut waits, |seen| seen.iter().any(|a| matches!(a, Arrival::Work(..))));
        assert_eq!(seen[0], Arrival::Error("codex-1".into(), "the server is down".into()), "the failure is reported");
        assert_eq!(seen[1], Arrival::Work("codex-1".into(), vec![work("T-9")]), "and the wait goes on to the work");
        assert!(calls.load(std::sync::atomic::Ordering::SeqCst) >= 2);
    }

    #[test]
    fn a_busy_agent_is_not_waited_for_until_it_is_free_again() {
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let script = std::sync::Arc::new(std::sync::Mutex::new(VecDeque::from([Ok(vec![work("T-1")]), Ok(vec![work("T-2")])])));
        let (c, sc) = (calls.clone(), script.clone());
        let mut waits = ThreadWaits::new(move || Box::new(ScriptedSource { calls: c.clone(), script: sc.clone() }) as Box<dyn WorkSource>);
        waits.sync(&[("codex-1".to_string(), false)]);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0, "no wait while a delivery is in progress");
        waits.sync(&[("codex-1".to_string(), true)]);
        let seen = arrivals_until(&mut waits, |seen| !seen.is_empty());
        assert_eq!(seen, vec![Arrival::Work("codex-1".into(), vec![work("T-1")])]);
        // after the arrival the agent is not free until the loop says so: no second wait answer is taken
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1, "one wait for one delivery");
        assert!(waits.arrived().is_empty());
    }
}

#[cfg(test)]
mod leave_tests {
    //! T-112: a session that deregisters leaves the bridge state, the bridge writes nothing back for it, delivers
    //! nothing to it, and its wait ends. Plain functions and a temporary state file; never the real one.
    use super::*;

    fn agent(name: &str, thread: &str) -> Agent {
        Agent { id: String::new(), name: name.into(), project: "p1".into(), thread: thread.into(), deliveries: Vec::new(), delivered: Vec::new(), codex_segments: Vec::new() }
    }

    fn temp_state(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        std::env::temp_dir().join(format!("drtasks-bridge-leave-{tag}-{}-{nanos}.json", std::process::id()))
    }

    #[test]
    fn forget_removes_only_that_session_and_says_whether_it_was_there() {
        let path = temp_state("forget");
        BridgeState { agents: vec![agent("codex-1", "thr-1"), agent("codex-2", "thr-2")] }.save(&path).unwrap();
        assert_eq!(forget(&path, "codex-1"), Ok(true));
        let left = BridgeState::load(&path).unwrap();
        assert_eq!(left.agents.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), vec!["codex-2"]);
        assert_eq!(forget(&path, "codex-1"), Ok(false), "a second forget is not an error");
        assert_eq!(forget(&path, "nobody"), Ok(false));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn forget_without_a_state_file_has_nothing_to_remove_and_makes_no_file() {
        let path = temp_state("missing");
        assert_eq!(forget(&path, "codex-1"), Ok(false));
        assert!(!path.exists(), "no file is made");
    }

    #[test]
    fn forget_of_a_damaged_file_is_an_error_that_names_it_and_leaves_it_as_it_is() {
        let path = temp_state("damaged");
        std::fs::write(&path, "{ not json").unwrap();
        let err = forget(&path, "codex-1").unwrap_err();
        assert!(err.contains(&path.display().to_string()), "{err}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_pass_writes_back_neither_a_session_that_deregistered_meanwhile_nor_drops_one_registered_meanwhile() {
        // what the pass had in memory: codex-1 with a delivery, codex-2 whose thread changed since
        let mut mine = agent("codex-1", "thr-1");
        mine.delivered.push("T-1".into());
        let mut moved = agent("codex-2", "old");
        moved.delivered.push("T-2".into());
        let memory = BridgeState { agents: vec![mine, moved] };
        // the file now: codex-1 has deregistered (gone), codex-2 has a new thread, codex-3 registered meanwhile
        let fresh = BridgeState { agents: vec![agent("codex-2", "new"), agent("codex-3", "thr-3")] };
        let merged = memory.merged_onto(&fresh);
        assert_eq!(merged.agents.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), vec!["codex-2", "codex-3"]);
        assert!(merged.agents[0].delivered.is_empty(), "a changed thread keeps no delivery of the old one");
        assert_eq!(merged.agents[0].thread, "new");
        let same = BridgeState { agents: vec![agent("codex-1", "thr-1")] }.merged_onto(&BridgeState { agents: vec![agent("codex-1", "thr-1")] });
        assert_eq!(same.agents.len(), 1);
    }

    #[test]
    fn a_pass_keeps_the_deliveries_of_a_session_whose_thread_is_the_same() {
        let mut mine = agent("codex-1", "thr-1");
        mine.delivered.push("T-1".into());
        let memory = BridgeState { agents: vec![mine.clone()] };
        let fresh = BridgeState { agents: vec![agent("codex-1", "thr-1")] };
        assert_eq!(memory.merged_onto(&fresh).agents[0].delivered, vec!["T-1".to_string()]);
    }

    /// Delivery is decided from the state file: registered with a thread (yes), deregistered (no, it is removed),
    /// registered again (yes), and an empty thread never (T-112).
    #[test]
    fn work_is_delivered_only_while_the_session_is_registered_with_a_thread() {
        let mut state = BridgeState { agents: vec![agent("codex-1", "thr-1")] };
        assert!(delivering(&state, "codex-1"), "registered: delivered");
        state.forget("codex-1");
        assert!(!delivering(&state, "codex-1"), "deregistered: nothing is delivered");
        state.remember(agent("codex-1", "thr-1"));
        assert!(delivering(&state, "codex-1"), "registered again: delivered again");
        assert!(!delivering(&BridgeState { agents: vec![agent("codex-1", "")] }, "codex-1"));
    }

    /// The wait of a session that left ends after its answer and is not repeated: one call, no delivery, and its
    /// channel ends (the thread is gone).
    #[test]
    fn a_wait_for_a_session_that_left_ends_and_is_not_repeated() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::{mpsc, Arc};
        struct Left(Arc<AtomicUsize>);
        impl WorkSource for Left {
            fn next_work(&mut self, _name: &str) -> Result<Vec<Work>, String> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Err(LEFT_BY_SERVER.to_string())
            }
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let make: Arc<dyn Fn() -> Box<dyn WorkSource> + Send + Sync> = Arc::new(move || Box::new(Left(c.clone())));
        let (tx, rx) = mpsc::channel();
        wait_loop("codex-1".into(), make, tx, Arc::new(AtomicBool::new(true)), Arc::new(AtomicBool::new(false)));
        assert_eq!(calls.load(Ordering::SeqCst), 1, "the wait is not repeated");
        assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected)), "nothing is delivered and the thread is gone");
    }
}
