//! The host-side bridge for Codex sessions (T-66, T-67). For each registered Codex session it checks
//! that the thread can be reached through the app-server, and reports each reachable one to the server
//! with a heartbeat. The server keeps a session reachable only while the heartbeats come; a saved
//! thread id alone is never reachability. The state file keeps the agents (name, project, thread) and
//! the delivery in progress for each, so a restarted bridge needs no registration again.
//!
//! Delivery (T-67): the bridge keeps a wait open for each Codex agent (the work arrives as for a Claude
//! session), turns the task into a message that starts with a marker line `[drtasks delivery <id>]`,
//! and queues it with `codex queue`. The marker is how it proves delivery: it is looked for in the
//! thread first (before any queueing, so a restart never queues twice), and the server is told once,
//! when the marker shows up. `decide` is the whole rule and is a plain function.

use crate::answer;
use crate::codex::{Codex, CodexLink, Reading};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A Codex session the bridge looks after.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Agent {
    pub name: String,
    pub project: String,
    pub thread: String,
    /// The deliveries in progress for this agent, in order: one message at a time, never a second one
    /// while the first is not started (a wait answer with notes and a task gives several).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deliveries: Vec<Delivery>,
    /// The tasks already delivered to this agent and not yet released by it (it holds them). A task that
    /// the server hands out again while the agent holds it is dropped, never delivered twice.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delivered: Vec<String>,
}

/// A task handed to a Codex agent through its thread, until the thread shows its marker.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Delivery {
    /// The delivery id: the marker line of the message is `[drtasks delivery <id>]`.
    pub id: String,
    /// The task (`T-n`) it carries.
    pub task: String,
    /// The whole message, marker included: the same text is queued again on a retry.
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
    /// Whether starting it is acknowledged on the server (a task is; a note is acknowledged by its marker alone).
    #[serde(default)]
    pub ack: bool,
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
        let before = self.agents.len();
        self.agents.retain(|a| a.name != name);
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
            .map(|f| match self.agents.iter().find(|a| a.name == f.name) {
                Some(mine) if mine.thread == f.thread => Agent { deliveries: mine.deliveries.clone(), delivered: mine.delivered.clone(), ..f.clone() },
                _ => f.clone(),
            })
            .collect();
        BridgeState { agents }
    }

    /// Adds the agent, or replaces the entry of the same name. A delivery in progress is kept when the
    /// thread stays the same (registering again must not lose a message that may be in the thread).
    pub fn remember(&mut self, agent: Agent) {
        match self.agents.iter_mut().find(|a| a.name == agent.name) {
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
    match server_threads.get(&agent.name) {
        Some(thread) if thread == &agent.thread => Route::Deliver,
        Some(_) => Route::Mismatch,
        None => Route::Unknown,
    }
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

/// Whether the bridge may deliver work into the thread of `name` (T-112): it is in the state file with a thread. A
/// session that deregistered is not in it, and one that registered again is.
pub fn delivering(state: &BridgeState, name: &str) -> bool {
    state.agents.iter().any(|a| a.name == name && !a.thread.is_empty())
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
            Some(reading) => match heartbeat(&agent.name) {
                Ok(()) => {
                    report.reported.push(agent.name.clone());
                    if reading != Reading::default() {
                        report.readings.push((agent.name.clone(), reading));
                    }
                }
                Err(e) => report.failed.push((agent.name.clone(), e)),
            },
            None => report.unreachable.push(agent.name.clone()),
        }
    }
    report
}

// ---------- delivery: the rule ----------

/// What the bridge knows when it decides the next step for a delivery.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Facts {
    /// The marker line of the delivery is in the thread (in a user message).
    pub marker_seen: bool,
    /// A turn is running in the thread right now.
    pub busy: bool,
    /// How many times the message was queued so far.
    pub attempts: u32,
    /// Seconds since the last queueing (0 when none).
    pub waited: f64,
    /// How long an idle thread may take to show the marker, after a queueing.
    pub timeout: f64,
    /// The owner role was already told.
    pub notified: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The marker shows: the server is told once, and the delivery is over.
    Ack,
    /// Queue the message (again, with the same id). `resume` is the retry for a thread nobody holds.
    Queue { resume: bool },
    /// Nothing to do yet: the message is queued (Codex runs it when the thread is free) or the wait for
    /// the marker goes on.
    Wait,
    /// The thread did not start it in time, twice: the owner role is told.
    Notify,
}

/// The rule for one delivery. The marker is looked for first (`marker_seen`), so a delivery that did
/// start is never queued again. A busy thread holds the queued message itself: it is queued once and
/// then only waited for, never retried. An idle thread gets one retry with the same id after the
/// timeout; a second timeout tells the owner role.
pub fn decide(f: Facts) -> Step {
    if f.marker_seen {
        return Step::Ack;
    }
    if f.notified {
        return Step::Wait;
    }
    if f.attempts == 0 {
        return Step::Queue { resume: false };
    }
    if f.busy || f.waited < f.timeout {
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

/// The marker line of a delivery.
pub fn marker(id: &str) -> String {
    format!("[drtasks delivery {id}]")
}

/// The message queued into the thread: the marker line, then the body (what a session gets from `wait`,
/// see `answer::work_text`).
/// What the agent is told about a repeat: the bridge queues the same message again (`Queue { resume: true }`)
/// when an idle thread did not show it, so the agent must ignore a copy of a delivery it already did (T-102).
pub const REPEAT_NOTE: &str = "The bridge may send this same message again (same delivery id). If this delivery id was already done in this thread, ignore the repeat: do not run the task again.";

pub fn message(id: &str, body: &str) -> String {
    format!("{}\n{REPEAT_NOTE}\n{body}", marker(id))
}

/// `DRTASKS_DELIVERY_TIMEOUT_SECS`, default 120: how long an idle thread may take to show the marker of a
/// message that was queued (a number above 0).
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


/// The settings of the delivery: how long an idle thread may take to show the marker.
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

impl Server for Remote<'_> {
    fn codex_threads(&mut self) -> Result<Option<HashMap<String, String>>, String> {
        let v = self.client.get("/api/sessions", &[]).map_err(|e| e.to_string())?;
        let mut threads = HashMap::new();
        for session in v.as_array().into_iter().flatten() {
            if let (Some(name), Some(thread)) = (session["name"].as_str(), session["codex_thread"].as_str()) {
                if !thread.trim().is_empty() {
                    threads.insert(name.to_string(), thread.to_string());
                }
            }
        }
        Ok(Some(threads))
    }

    fn sync_holds(&mut self, wanted: &[(String, String, String)]) {
        let Some(socket) = crate::codex::default_socket_path() else { return };
        let watches: Vec<crate::hold::Watch> =
            wanted.iter().map(|(name, task, thread)| crate::hold::Watch { name: name.clone(), task: task.clone(), thread: thread.clone() }).collect();
        self.holds.sync(&watches, &mut |w, tx, stop, finished| crate::hold::spawn_hold(w, tx, stop, finished, socket.clone()));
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
            .filter_map(|s| s["name"].as_str().map(String::from))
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

    fn sessions_without_account(&mut self, names: &[String]) -> Result<Vec<String>, String> {
        let v = self.client.get("/api/sessions", &[]).map_err(|e| e.to_string())?;
        Ok(v.as_array()
            .into_iter()
            .flatten()
            .filter(|s| s["account"].is_null())
            .filter_map(|s| s["name"].as_str().map(str::to_string))
            .filter(|name| names.contains(name))
            .collect())
    }

    fn link_session(&mut self, name: &str, label: &str, provider: &str) -> Result<(), String> {
        self.client
            .post(&format!("/api/sessions/{name}/account"), serde_json::json!({"account": label, "provider": provider}))
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn report_values(&mut self, name: &str, reading: &Reading) -> Result<(), String> {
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
        self.client.post(&format!("/api/sessions/{name}/values"), serde_json::Value::Object(body)).map(|_| ()).map_err(|e| e.to_string())
    }

    fn progress(&mut self, task: &str, name: &str, note: &str) -> Result<(), String> {
        self.client.post(&format!("/api/tasks/{task}/progress"), serde_json::json!({"name": name, "note": note})).map(|_| ()).map_err(|e| e.to_string())
    }

    fn owner_note(&mut self, task: &str, text: &str) -> Result<usize, String> {
        let v = self.client.post(&format!("/api/tasks/{task}/owner-note"), serde_json::json!({"text": text})).map_err(|e| e.to_string())?;
        Ok(v["to"].as_array().map_or(0, |a| a.len()))
    }
}

/// What the bridge asks of the server besides the work: the heartbeat of a reachable agent, a progress note
/// on a task (the acknowledgement), and a note to the owner role of a task.
pub trait Server: Waits {
    /// The server's Codex thread for each registered session. None is for non-production
    /// implementations that do not model Codex routing; production must return the server record.
    fn codex_threads(&mut self) -> Result<Option<HashMap<String, String>>, String> {
        Ok(None)
    }
    fn heartbeat(&mut self, name: &str) -> Result<(), String>;
    /// The account's rate-limit reading, posted for the account (T-95). The default does nothing.
    fn post_limits(&mut self, _post: &crate::quota::Post) -> Result<(), String> {
        Ok(())
    }
    /// Of the sessions named, the ones that have no account yet (T-95). The default says none.
    fn sessions_without_account(&mut self, _names: &[String]) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    /// Links a session to its Codex account (T-95). The default does nothing.
    fn link_session(&mut self, _name: &str, _label: &str, _provider: &str) -> Result<(), String> {
        Ok(())
    }
    /// The agents that hold a work item right now (their wait would hand them the item again).
    fn holders(&mut self) -> Result<std::collections::HashSet<String>, String>;
    /// The model and the effort a thread reports, stored by the server as they are known. The default
    /// does nothing.
    /// The holds that should run now: (agent, item, thread) for each agent that holds an item. The default does
    /// nothing; the production server starts and stops the holds (T-97).
    fn sync_holds(&mut self, _wanted: &[(String, String, String)]) {}
    fn report_values(&mut self, _name: &str, _reading: &Reading) -> Result<(), String> {
        Ok(())
    }
    /// A progress note of the agent on the task: it acknowledges the pick.
    fn progress(&mut self, task: &str, name: &str, note: &str) -> Result<(), String>;
    /// A note to every session of the owner role of the task; the number of sessions that got it.
    fn owner_note(&mut self, task: &str, text: &str) -> Result<usize, String>;
}

/// A task or a note the server handed out for an agent, as a part of its answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Work {
    /// The task (`T-n`) the part is about: the one acknowledged, and the one an owner is told about.
    pub task: String,
    /// Whether starting it is acknowledged on the server (a task is; a note is not).
    pub ack: bool,
    /// The text queued into the thread (without the marker): what `drtasks wait` prints for the part.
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
    }
}

fn deliver(agent: &mut Agent, now: f64, codex: &mut dyn Codex, server: &mut dyn Server, settings: Settings, say: &mut dyn FnMut(&str)) {
    let thread = agent.thread.clone();
    let name = agent.name.clone();
    // one message at a time: only the first delivery is worked on
    let Some(d) = agent.deliveries.first_mut() else { return };
    // the marker is looked for first, always: the thread may have it already
    let view = match codex.view(&thread) {
        Ok(v) => v,
        Err(e) => {
            say(&format!("{name}: the thread cannot be read now, delivery {} waits: {e}", d.id));
            return;
        }
    };
    let mark = marker(&d.id);
    let facts = Facts {
        marker_seen: view.user_messages.iter().any(|m| m.contains(&mark)),
        busy: view.busy,
        attempts: d.attempts,
        waited: d.queued_at.map_or(0.0, |q| (now - q).max(0.0)),
        timeout: settings.timeout,
        notified: d.notified,
    };
    match decide(facts) {
        Step::Ack => {
            if !d.ack {
                say(&format!("{name}: delivery {} started in the thread (a note on {})", d.id, d.task));
                agent.deliveries.remove(0);
                return;
            }
            match server.progress(&d.task, &name, &format!("the Codex thread {name} started delivery {}", d.id)) {
                Ok(()) => {
                    say(&format!("{name}: delivery {} started in the thread; {} acknowledged", d.id, d.task));
                    agent.deliveries.remove(0);
                }
                // not acknowledged: the marker stays seen, so the next pass tries the acknowledgement again
                Err(e) => say(&format!("{name}: delivery {} started, but the server did not take the acknowledgement: {e}", d.id)),
            }
        }
        Step::Queue { resume } => match codex.queue(&thread, &message(&d.id, &d.text), resume) {
            Ok(()) => {
                d.attempts += 1;
                d.queued_at = Some(now);
                d.resume = resume;
                d.refreshed_at = Some(now);
                let how = if resume { " (retry, with --resume: a thread nobody holds)" } else { "" };
                say(&format!("{name}: queued {} in the thread as delivery {}{how}", d.task, d.id));
            }
            Err(e) => say(&format!("{name}: could not queue delivery {}: {e}", d.id)),
        },
        Step::Wait => {
            // a long turn: the server is told now and then that the item is still waiting, so that its
            // acknowledgement time does not run out (only a task is acknowledged on the server)
            if d.ack && d.refreshed_at.is_none_or(|r| now - r >= REFRESH_SECS) {
                match server.progress(&d.task, &name, &format!("queued in the Codex thread {name}, waiting for it to start (delivery {})", d.id)) {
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
                                agent.name, agent.thread, threads[&agent.name]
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
                eligible.insert(agent.name.clone());
            }
        }
        let routed_state = BridgeState {
            agents: state.agents.iter().filter(|a| eligible.contains(&a.name)).cloned().collect(),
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
            let names: Vec<String> = routed_state.agents.iter().map(|a| a.name.clone()).collect();
            crate::quota::step(&mut quota, codex, server, &names, crate::config::bridge_quota().as_secs_f64(), now(), say);
        }
        for name in &report.reported {
            if last.insert(name.clone(), true) != Some(true) {
                say(&format!("{name}: reachable, reported to the server"));
            }
        }
        for name in &report.unreachable {
            if last.insert(name.clone(), false) != Some(false) {
                say(&format!("{name}: not reachable; the server shows it unreachable after its heartbeat timeout"));
            }
        }
        for (name, e) in &report.failed {
            say(&format!("{name}: could not report to the server: {e}"));
        }
        // what each agent holds now: while it holds something, no wait is open for it, and a task it was given
        // is not given again; once it holds nothing, it may take work again
        let holding: std::collections::HashSet<String> = match server.holders() {
            Ok(h) => h,
            Err(e) => {
                say(&format!("could not ask the server what the agents hold ({e}): no agent is offered work meanwhile"));
                routed_state.agents.iter().map(|a| a.name.clone()).collect()
            }
        };
        for agent in state.agents.iter_mut().filter(|a| eligible.contains(&a.name) && !holding.contains(&a.name)) {
            agent.delivered.clear();
        }
        // the holds the bridge keeps for the agents that hold an item (T-97): one per agent and item it holds
        if queue_ok {
            let wanted: Vec<(String, String, String)> = state
                .agents
                .iter()
                .filter(|a| eligible.contains(&a.name))
                .filter(|a| holding.contains(&a.name))
                .filter_map(|a| a.delivered.last().map(|t| (a.name.clone(), t.clone(), a.thread.clone())))
                .collect();
            server.sync_holds(&wanted);
        }
        // the work the long waits brought: each part is queued as a delivery of its own, in order. The file is read
        // again first: an agent that `deregister` removed meanwhile gets nothing queued (T-112).
        let fresh = BridgeState::load(state_path)?;
        state = state.merged_onto(&fresh);
        for arrival in server.arrived() {
            match arrival {
                Arrival::Work(name, works) if eligible.contains(&name) => match state.agents.iter_mut().find(|a| a.name == name && route_matches(a)) {
                    Some(agent) => {
                        for work in works {
                            if work.ack && agent.delivered.contains(&work.task) {
                                say(&format!("{name}: {} was already delivered and is still held: not delivered again", work.task));
                                continue;
                            }
                            counter += 1;
                            if work.ack {
                                agent.delivered.push(work.task.clone());
                            }
                            let delivery = start_delivery(work, new_delivery_id(counter));
                            say(&format!("{name}: {} for the Codex thread (delivery {})", delivery.task, delivery.id));
                            agent.deliveries.push(delivery);
                        }
                    }
                    // the agent was removed while its wait was open: the work is not delivered
                    None => say(&format!("{name}: work arrived for an agent that is no longer registered or its thread changed; it is dropped")),
                },
                Arrival::Work(name, _) => say(&format!("{name}: work arrived for an unverified session; it is dropped")),
                Arrival::Error(name, e) if eligible.contains(&name) => say(&format!("{name}: could not wait for work: {e}")),
                Arrival::Error(_, _) => {}
            }
        }
        // a wait is open for each reachable agent that may take work (none without queue)
        let free: Vec<(String, bool)> = if queue_ok {
            state
                .agents
                .iter()
                .filter(|a| eligible.contains(&a.name))
                .filter(|a| route_matches(a))
                .filter(|a| report.reported.contains(&a.name))
                .map(|a| (a.name.clone(), a.deliveries.is_empty() && !holding.contains(&a.name)))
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
                if !eligible.contains(&agent.name) || !report.reported.contains(&agent.name) || !delivering(&fresh, &agent.name) {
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
                                    agent.name, agent.thread, threads[&agent.name]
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
    use crate::codex::ThreadView;
    use std::cell::Cell;
    use std::collections::{HashMap, HashSet, VecDeque};

    fn temp(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        std::env::temp_dir().join(format!("drtasks-bridge-{tag}-{}-{nanos}", std::process::id())).join("bridge.json")
    }

    fn agent(name: &str, thread: &str) -> Agent {
        Agent { name: name.into(), project: "p1".into(), thread: thread.into(), deliveries: Vec::new(), delivered: Vec::new() }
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
        /// Reading the thread fails (it is reachable, but its history cannot be read now).
        view_fails: bool,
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
        fn view(&mut self, thread: &str) -> Result<ThreadView, String> {
            if self.view_fails || !self.readable.contains(thread) {
                return Err("the thread is not loaded".into());
            }
            Ok(ThreadView { busy: self.busy.contains(thread), user_messages: self.messages.get(thread).cloned().unwrap_or_default(), last_turn_end: None })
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
        owner_notes: Vec<(String, String)>,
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
        fn owner_note(&mut self, task: &str, text: &str) -> Result<usize, String> {
            self.owner_notes.push((task.into(), text.into()));
            Ok(1)
        }
    }

    fn work(task: &str) -> Work {
        Work { task: task.into(), ack: true, text: format!("TASK {task} (dev, p1): the job\npoints: 2\ndescription:\nd\nacceptance:\na") }
    }

    const SETTINGS: Settings = Settings { timeout: 120.0 };

    fn facts(marker_seen: bool, busy: bool, attempts: u32, waited: f64, notified: bool) -> Facts {
        Facts { marker_seen, busy, attempts, waited, timeout: 120.0, notified }
    }

    // ---------- the rule ----------

    #[test]
    fn a_delivery_whose_marker_shows_is_acknowledged_whatever_else_is_true() {
        assert_eq!(decide(facts(true, false, 1, 0.0, false)), Step::Ack);
        assert_eq!(decide(facts(true, true, 2, 999.0, true)), Step::Ack);
    }

    #[test]
    fn a_saved_codex_thread_is_usable_only_when_it_matches_the_server_record() {
        let agent = Agent {
            name: "dev-7".into(),
            project: "funny_sims".into(),
            thread: "thread-seven".into(),
            deliveries: Vec::new(),
            delivered: Vec::new(),
        };
        assert_eq!(route(&agent, &HashMap::from([("dev-7".into(), "thread-seven".into())])), Route::Deliver);
        assert_eq!(route(&agent, &HashMap::from([("dev-7".into(), "thread-eight".into())])), Route::Mismatch);
        assert_eq!(route(&agent, &HashMap::new()), Route::Unknown);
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
            Agent { name: "demo".into(), project: "drtasks".into(), thread: "codex-thread".into(), deliveries: Vec::new(), delivered: Vec::new() },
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
    fn an_idle_thread_gets_the_marker_within_the_timeout_or_one_retry_with_resume() {
        assert_eq!(decide(facts(false, false, 1, 119.0, false)), Step::Wait, "still inside the timeout");
        assert_eq!(decide(facts(false, false, 1, 120.0, false)), Step::Queue { resume: true }, "the one retry, with the same id");
    }

    #[test]
    fn a_marker_seen_twice_is_done_and_nothing_is_queued_again() {
        // the repeat got into the thread: the delivery is acknowledged, never queued a third time
        assert_eq!(decide(facts(true, false, 2, 500.0, false)), Step::Ack);
        assert_eq!(decide(facts(true, true, 2, 0.0, false)), Step::Ack);
    }

    #[test]
    fn a_second_timeout_tells_the_owner_once_and_nothing_more_is_queued() {
        assert_eq!(decide(facts(false, false, 2, 500.0, false)), Step::Notify);
        assert_eq!(decide(facts(false, false, 2, 500.0, true)), Step::Wait, "the owner was told: no repeat");
    }

    // ---------- the message ----------

    #[test]
    fn the_message_starts_with_the_marker_line_and_carries_the_task_block_and_the_next_steps() {
        let text = message("abc123", &work("T-7").text);
        assert!(text.starts_with("[drtasks delivery abc123]\n"), "{text}");
        assert!(text.contains(REPEAT_NOTE), "the repeat is named: {text}");
        assert!(text.contains("\nTASK T-7 (dev, p1): the job"), "{text}");
        assert_eq!(marker("abc123"), "[drtasks delivery abc123]");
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
    fn a_work_item_is_queued_once_and_acknowledged_once_when_its_marker_shows() {
        let path = temp("ack");
        state_with(&path, &[agent("codex-1", "t-1")]);
        let mut codex = FakeCodex::new().readable(&["t-1"]);
        codex.run_queued = true; // an idle thread that runs the queued message at once
        let mut server = FakeServer { work: VecDeque::from([work("T-1")]), ..Default::default() };
        let clock = Cell::new(0.0);
        run_passes(&path, &mut codex, &mut server, &clock, 4, 1.0);
        assert_eq!(codex.queued.len(), 1, "queued once: {:?}", codex.queued);
        let (thread, text, resume) = &codex.queued[0];
        assert_eq!(thread, "t-1");
        assert!(!resume, "the first queueing has no --resume");
        assert!(text.lines().next().unwrap().starts_with("[drtasks delivery "), "{text}");
        assert!(text.contains("TASK T-1 (dev, p1): the job"), "{text}");
        assert_eq!(server.progress.len(), 1, "the server is told once: {:?}", server.progress);
        assert_eq!(server.progress[0].0, "T-1");
        assert!(BridgeState::load(&path).unwrap().agents[0].deliveries.is_empty(), "the delivery is over");
        cleanup(&path);
    }

    #[test]
    fn a_busy_thread_gets_one_message_and_no_retry_until_its_marker_shows() {
        let path = temp("busy");
        state_with(&path, &[agent("codex-1", "t-1")]);
        let mut codex = FakeCodex::new().readable(&["t-1"]);
        codex.busy.insert("t-1".into());
        let mut server = FakeServer { work: VecDeque::from([work("T-1")]), ..Default::default() };
        let clock = Cell::new(0.0);
        // the turn runs for a long time: twenty minutes of passes
        run_passes(&path, &mut codex, &mut server, &clock, 30, 40.0);
        assert_eq!(codex.queued.len(), 1, "no second message on a busy thread");
        // the turn ends and the queued message runs: the marker shows
        codex.busy.clear();
        codex.messages.insert("t-1".into(), vec![codex.queued[0].1.clone()]);
        run_passes(&path, &mut codex, &mut server, &clock, 1, 1.0);
        assert_eq!(codex.queued.len(), 1);
        // three keep-alive notes in twenty minutes (one every 300 s), then the acknowledgement
        assert_eq!(server.progress.len(), 3 + 1, "{:?}", server.progress);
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
    fn after_a_restart_the_marker_is_looked_for_before_anything_is_queued_again() {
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
        }];
        state_with(&path, &[stored]);
        // the message did start before the bridge stopped
        let mut codex = FakeCodex::new().readable(&["t-1"]);
        codex.messages.insert("t-1".into(), vec!["[drtasks delivery d9]\nTASK T-1".into()]);
        let mut server = FakeServer::default();
        let clock = Cell::new(10.0);
        run_passes(&path, &mut codex, &mut server, &clock, 1, 1.0);
        assert!(codex.queued.is_empty(), "never queued a second time");
        assert_eq!(server.progress.len(), 1, "acknowledged once");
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
        // reachable, but its history cannot be read: the work is taken, and waits with the bridge
        let mut codex = FakeCodex::new().readable(&["t-1"]);
        codex.view_fails = true;
        let mut server = FakeServer { work: VecDeque::from([work("T-1")]), ..Default::default() };
        let clock = Cell::new(0.0);
        let said = run_passes(&path, &mut codex, &mut server, &clock, 2, 1.0);
        assert!(codex.queued.is_empty(), "nothing queued while the thread cannot be read: {said:?}");
        assert!(!BridgeState::load(&path).unwrap().agents[0].deliveries.is_empty(), "the delivery is kept");
        assert!(said.iter().any(|l| l.contains("cannot be read now")), "{said:?}");
        // the thread can be read again: the same delivery is queued, once
        codex.view_fails = false;
        run_passes(&path, &mut codex, &mut server, &clock, 1, 1.0);
        assert_eq!(codex.queued.len(), 1);
        cleanup(&path);
    }

    #[test]
    fn a_note_is_acknowledged_by_its_marker_alone_and_the_task_after_it_is_acknowledged_on_the_server() {
        let path = temp("note-first");
        state_with(&path, &[agent("codex-1", "t-1")]);
        let mut codex = FakeCodex::new().readable(&["t-1"]);
        codex.run_queued = true;
        let note = Work { task: "T-1".into(), ack: false, text: "note from architect-2 on T-1: use the table".into() };
        let mut server = FakeServer { batch: Some(vec![note, work("T-1")]), ..Default::default() };
        let clock = Cell::new(0.0);
        run_passes(&path, &mut codex, &mut server, &clock, 5, 1.0);
        assert_eq!(codex.queued.len(), 2, "the note first, then the task, one message at a time");
        assert!(codex.queued[0].1.contains("note from architect-2 on T-1"), "{}", codex.queued[0].1);
        assert!(codex.queued[1].1.contains("TASK T-1 (dev, p1): the job"), "{}", codex.queued[1].1);
        assert_ne!(codex.queued[0].1.lines().next(), codex.queued[1].1.lines().next(), "each has its own marker");
        assert_eq!(server.progress.len(), 1, "only the task is acknowledged on the server: {:?}", server.progress);
        assert_eq!(server.progress[0].0, "T-1");
        assert!(BridgeState::load(&path).unwrap().agents[0].deliveries.is_empty());
        cleanup(&path);
    }

    #[test]
    fn a_note_on_an_idle_thread_that_never_starts_is_reported_to_the_owner_of_its_task() {
        let path = temp("note-owner");
        state_with(&path, &[agent("codex-1", "t-1")]);
        let mut codex = FakeCodex::new().readable(&["t-1"]); // queued, never run
        let note = Work { task: "T-1".into(), ack: false, text: "note from architect-2 on T-1: use the table".into() };
        let mut server = FakeServer { batch: Some(vec![note]), ..Default::default() };
        let clock = Cell::new(0.0);
        run_passes(&path, &mut codex, &mut server, &clock, 6, 60.0);
        assert_eq!(server.owner_notes.len(), 1, "{:?}", server.owner_notes);
        assert!(server.owner_notes[0].1.contains("a note on T-1 was sent to the Codex agent codex-1"), "{}", server.owner_notes[0].1);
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
        // the server now says the agent holds T-1 (picked, not released); its marker shows and it is acknowledged
        server.holding.insert("codex-1".into());
        run_passes(&path, &mut codex, &mut server, &clock, 1, 1.0);
        assert_eq!(server.progress.len(), 1, "acknowledged once");
        // no wait is offered for N ticks while it holds the item
        let offers = server.offers;
        run_passes(&path, &mut codex, &mut server, &clock, 30, 10.0);
        assert_eq!(server.offers, offers, "no wait while the agent holds an item");
        assert_eq!(codex.queued.len(), 1, "no second message");
        assert_eq!(server.progress.len(), 1);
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
    fn when_the_agent_holds_nothing_again_the_waits_resume_and_a_released_task_may_come_again() {
        let path = temp("resume");
        state_with(&path, &[agent("codex-1", "t-1")]);
        let mut codex = FakeCodex::new().readable(&["t-1"]);
        codex.run_queued = true;
        let mut server = FakeServer { work: VecDeque::from([work("T-1")]), ..Default::default() };
        let clock = Cell::new(0.0);
        run_passes(&path, &mut codex, &mut server, &clock, 3, 1.0);
        server.holding.insert("codex-1".into());
        run_passes(&path, &mut codex, &mut server, &clock, 3, 1.0);
        let offers = server.offers;
        // the agent releases T-1 (it holds nothing): the waits are offered again, and the next task comes
        server.holding.clear();
        server.work.push_back(work("T-2"));
        server.work.push_back(work("T-1"));
        run_passes(&path, &mut codex, &mut server, &clock, 6, 1.0);
        assert!(server.offers > offers, "a wait is offered again");
        let queued: Vec<String> = codex.queued.iter().map(|q| q.1.clone()).collect();
        assert!(queued.iter().any(|t| t.contains("TASK T-2 ")), "{queued:?}");
        assert_eq!(queued.iter().filter(|t| t.contains("TASK T-1 ")).count(), 2, "T-1 again after its release: {queued:?}");
        cleanup(&path);
    }

    #[test]
    fn parsing_a_thread_finds_its_user_messages_and_whether_a_turn_runs() {
        let result = serde_json::json!({
            "thread": {
                "id": "t-1",
                "status": {"type": "active", "activeFlags": []},
                "turns": [{
                    "id": "turn-1",
                    "status": "completed",
                    "items": [
                        {"type": "userMessage", "id": "i1", "content": [{"type": "text", "text": "[drtasks delivery d1]\nTASK T-1"}]},
                        {"type": "agentMessage", "id": "i2", "text": "not a user message"}
                    ]
                }]
            }
        });
        let view = crate::codex::parse_thread_view(&result);
        assert!(view.busy);
        assert_eq!(view.user_messages, vec!["[drtasks delivery d1]\nTASK T-1".to_string()]);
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
        Agent { name: name.into(), project: "p1".into(), thread: thread.into(), deliveries: Vec::new(), delivered: Vec::new() }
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
