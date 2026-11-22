//! Which sessions have a long connection open right now: a `wait` (listening for work) or a
//! `hold` (the heartbeat of a session that is working an item). A connection is represented by a
//! guard that lives as long as the request: when the client goes away the request future is
//! dropped, the guard drops with it, and the session is no longer counted as connected.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Runs an action at most once per `window`, and never loses the last event: the first event runs
/// the action at once; events inside the window are folded into ONE more run at the end of the
/// window (a trailing run, timed by a task on the tokio runtime, not by a sleep in the caller).
/// Without a runtime (plain unit tests) a trailing run cannot be timed, so such events run the
/// action at once instead of being dropped.
pub struct Debounce {
    window: Duration,
    action: Box<dyn Fn() + Send + Sync>,
    state: Mutex<DebounceState>,
}

#[derive(Default)]
struct DebounceState {
    last_run: Option<Instant>,
    /// a trailing run is already waiting for the end of the window
    scheduled: bool,
}

impl Debounce {
    pub fn new(window: Duration, action: impl Fn() + Send + Sync + 'static) -> Arc<Debounce> {
        Arc::new(Debounce { window, action: Box::new(action), state: Mutex::new(DebounceState::default()) })
    }

    /// Something happened: run the action now, or fold it into the trailing run.
    pub fn poke(self: &Arc<Self>) {
        let mut st = lock(&self.state);
        if st.scheduled {
            return; // the trailing run covers this event
        }
        let now = Instant::now();
        if let Some(last) = st.last_run {
            let since = now.duration_since(last);
            if since < self.window {
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    st.scheduled = true;
                    drop(st);
                    let me = self.clone();
                    let wait = self.window - since;
                    handle.spawn(async move {
                        tokio::time::sleep(wait).await;
                        me.run_trailing();
                    });
                    return;
                }
            }
        }
        st.last_run = Some(now);
        drop(st); // the lock is not held while the action runs
        (self.action)();
    }

    fn run_trailing(&self) {
        {
            let mut st = lock(&self.state);
            st.scheduled = false;
            st.last_run = Some(Instant::now());
        }
        (self.action)();
    }
}

#[derive(Default)]
pub struct LiveSessions {
    waiting: Mutex<HashMap<String, usize>>,
    holding: Mutex<HashMap<String, usize>>,
    /// Pings handed to an open `hold` and not yet taken by it: (session ID, task).
    pings: Mutex<HashSet<(String, String)>>,
    /// Told (debounced) whenever a connection opens or closes: the UI change stream.
    listener: Mutex<Option<Arc<Debounce>>>,
    /// The sessions that deregistered (T-112) and have not registered again: their waits end with
    /// `deregistered` and they take no work.
    left: Mutex<HashSet<String>>,
}

#[derive(Clone, Copy)]
enum Kind {
    Wait,
    Hold,
}

/// Keeps one open connection of a session counted. Dropping it ends the count.
pub struct ConnectionGuard {
    live: Arc<LiveSessions>,
    session_id: String,
    kind: Kind,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl LiveSessions {
    fn open(self: &Arc<Self>, session_id: &str, kind: Kind) -> ConnectionGuard {
        let map = match kind {
            Kind::Wait => &self.waiting,
            Kind::Hold => &self.holding,
        };
        let mut counts = lock(map);
        *counts.entry(session_id.to_string()).or_insert(0) += 1;
        if matches!(kind, Kind::Hold) {
            // a new hold starts clean: a ping that an earlier hold never took is not delivered to it
            // (the counts lock is still held, so a ping delivered from now on is kept)
            lock(&self.pings).retain(|(id, _)| id != session_id);
        }
        drop(counts);
        self.announce();
        ConnectionGuard {
            live: self.clone(),
            session_id: session_id.to_string(),
            kind,
        }
    }

    /// Call `f` whenever a `wait` or `hold` connection opens or closes, at most once per `window`
    /// (see `Debounce`). The server uses it to tell the UI that a session started or stopped
    /// listening, which no state-changing route announces.
    pub fn on_connection_change(&self, window: Duration, f: impl Fn() + Send + Sync + 'static) {
        *lock(&self.listener) = Some(Debounce::new(window, f));
    }

    fn announce(&self) {
        let listener = lock(&self.listener).clone(); // no lock is held while it runs
        if let Some(d) = listener {
            d.poke();
        }
    }

    /// A session left drtasks on purpose (`deregister`): its waits end, keyed by stable ID.
    pub fn leave(&self, session_id: &str) {
        lock(&self.left).insert(session_id.to_string());
    }

    /// Whether this session ID left drtasks and has not registered again since.
    pub fn has_left(&self, session_id: &str) -> bool {
        lock(&self.left).contains(session_id)
    }

    /// This session ID registered again: it may wait and take work again.
    pub fn rejoin(&self, session_id: &str) {
        lock(&self.left).remove(session_id);
    }

    /// A `wait` request of `session_id` is open while the guard lives.
    pub fn wait_guard(self: &Arc<Self>, session_id: &str) -> ConnectionGuard {
        self.open(session_id, Kind::Wait)
    }

    /// A `hold` request of `session_id` is open while the guard lives.
    pub fn hold_guard(self: &Arc<Self>, session_id: &str) -> ConnectionGuard {
        self.open(session_id, Kind::Hold)
    }

    /// The sessions with an open `wait`.
    pub fn waiting(&self) -> HashSet<String> {
        lock(&self.waiting).keys().cloned().collect()
    }

    /// The sessions with an open `wait` or `hold`: reachable, whether free to take work or busy
    /// with other work.
    pub fn connected(&self) -> HashSet<String> {
        let mut all: HashSet<String> = lock(&self.waiting).keys().cloned().collect();
        all.extend(lock(&self.holding).keys().cloned());
        all
    }

    /// Hand a ping to the open `hold` of a session ID on `task`. False when it has no open `hold`:
    /// the ping is then not delivered and is not kept for a later hold.
    pub fn deliver_ping(&self, session_id: &str, task: &str) -> bool {
        let holding = lock(&self.holding);
        if !holding.contains_key(session_id) {
            return false;
        }
        lock(&self.pings).insert((session_id.to_string(), task.to_string()));
        true
    }

    /// Take the ping waiting for this session ID on `task`, if any (the hold then ends with it).
    pub fn take_ping(&self, session_id: &str, task: &str) -> bool {
        lock(&self.pings).remove(&(session_id.to_string(), task.to_string()))
    }

    /// Whether this session ID has an open `wait` or `hold`.
    pub fn is_connected(&self, session_id: &str) -> bool {
        lock(&self.waiting).contains_key(session_id) || lock(&self.holding).contains_key(session_id)
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        let map = match self.kind {
            Kind::Wait => &self.live.waiting,
            Kind::Hold => &self.live.holding,
        };
        {
            let mut map = lock(map);
            if let Some(n) = map.get_mut(&self.session_id) {
                *n -= 1;
                if *n == 0 {
                    map.remove(&self.session_id);
                    if matches!(self.kind, Kind::Hold) {
                        lock(&self.live.pings).retain(|(id, _)| *id != self.session_id);
                    }
                }
            }
        }
        self.live.announce();
    }
}

#[cfg(test)]
mod leave_tests {
    use super::LiveSessions;

    /// A session that left stays left until it registers again; leaving twice and rejoining an unknown
    /// session are not errors (T-112).
    #[test]
    fn leaving_is_kept_until_the_session_registers_again_and_is_idempotent() {
        let live = LiveSessions::default();
        assert!(!live.has_left("dev-1"));
        live.leave("dev-1");
        live.leave("dev-1");
        assert!(live.has_left("dev-1"));
        assert!(!live.has_left("dev-2"), "only the session that left");
        live.rejoin("dev-1");
        assert!(!live.has_left("dev-1"), "registering again clears it");
        live.rejoin("never-left");
        assert!(!live.has_left("never-left"));
    }
}
