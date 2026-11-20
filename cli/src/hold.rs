//! The bridge holds an item on a Codex agent's behalf (T-97): what the server's `hold` answers, when a ping
//! is answered, and what a cancelled or lost item tells the agent. Plain functions; the threads and the
//! HTTP calls are outside. A Codex agent cannot be woken by a finished background command, so the bridge
//! keeps the hold open for it, and delivers what the hold returns through the same queue path as the work.

use crate::bridge::{Arrival, Work};
use crate::codex::ThreadView;
use serde_json::Value;

/// What one answer of the server's `hold` says.
#[derive(Debug, Clone, PartialEq)]
pub enum HoldAnswer {
    /// notes for the agent, in order: each is delivered as its own message
    Notes(Vec<String>),
    /// the server asks whether the agent is still working on the item
    Ping,
    /// the hold ended for this reason (`completed`, `released`, `cancelled`, `not_held` or `timeout`)
    Ended(String),
    /// an answer the bridge does not know: the hold is opened again
    Other,
}

/// The answer of `GET /api/hold` as the bridge reads it.
pub fn hold_answer(v: &Value) -> HoldAnswer {
    if let Some(notes) = v.get("notes").and_then(Value::as_array) {
        let texts = notes.iter().filter_map(|n| n.get("text").and_then(Value::as_str)).map(str::to_string).collect();
        return HoldAnswer::Notes(texts);
    }
    if v.get("ping").and_then(Value::as_bool) == Some(true) {
        return HoldAnswer::Ping;
    }
    match v.get("ended").and_then(Value::as_str) {
        Some(why) => HoldAnswer::Ended(why.to_string()),
        None => HoldAnswer::Other,
    }
}

/// A ping is answered with a progress note only when the thread shows life: a turn runs now, or one
/// finished within `window` seconds (read-only). Otherwise the item is allowed to stall, as it should.
pub fn answer_ping(view: &ThreadView, now: f64, window: f64) -> bool {
    view.busy || view.last_turn_end.is_some_and(|end| now - end <= window)
}

/// The message queued to the agent when its item was cancelled or is no longer its to hold; `None` for the
/// endings that the agent itself caused (completed, released) and for the timeout (the hold is opened again).
pub fn ended_text(task: &str, why: &str) -> Option<String> {
    match why {
        "cancelled" => Some(format!("{task} was cancelled by the person: stop working on it and do not complete it.")),
        "not_held" => Some(format!("{task} is no longer held by you (it was given to someone else or taken back): stop working on it.")),
        _ => None,
    }
}

/// The progress note the bridge sends for a ping when the thread shows life.
pub const PING_NOTE: &str = "still working on it (answer to a ping: the Codex thread shows a turn running or recently finished)";

/// How long after a turn ended the thread still counts as alive for a ping: the server's ping interval.
pub const PING_WINDOW_SECS: f64 = 3600.0;

/// The hold of one item for one agent: the agent, the item it holds and its Codex thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watch {
    pub name: String,
    pub task: String,
    pub thread: String,
}

/// What the hold loop talks to: the server's hold, the thread view, the progress notes, and the clock.
pub struct HoldIo<'a> {
    /// `GET /api/hold` for (agent, item): the answer, which may take as long as the server allows.
    pub hold: &'a mut dyn FnMut(&str, &str) -> Result<Value, String>,
    /// The read-only view of a thread.
    pub view: &'a mut dyn FnMut(&str) -> Result<ThreadView, String>,
    /// A progress note of the agent on the item.
    pub progress: &'a mut dyn FnMut(&str, &str, &str) -> Result<(), String>,
    pub now: &'a dyn Fn() -> f64,
}

/// The hold of one item for one agent (T-97), until the item is over for the agent, the watch is stopped, or the
/// server refuses the hold. Notes and the end message go out as work (each its own message, acknowledged by its
/// marker only); a ping is answered only when the thread shows life. `Err` is a failed call: the caller starts
/// the hold again on its next pass, so nothing is lost.
pub fn hold_loop(w: &Watch, stop: &std::sync::atomic::AtomicBool, tx: &std::sync::mpsc::Sender<Arrival>, io: &mut HoldIo) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    while !stop.load(Ordering::Relaxed) {
        let answer = match (io.hold)(&w.name, &w.task) {
            Ok(v) => v,
            // the server took the pick back: this hold is over, and the item is not the agent's any more
            Err(e) if e.contains("was taken back") => return Ok(()),
            Err(e) => return Err(e),
        };
        match hold_answer(&answer) {
            HoldAnswer::Notes(texts) => {
                let works = texts.into_iter().map(|text| Work { task: w.task.clone(), ack: false, text }).collect();
                let _ = tx.send(Arrival::Work(w.name.clone(), works));
            }
            HoldAnswer::Ping => {
                let now = (io.now)();
                if let Ok(view) = (io.view)(&w.thread) {
                    if answer_ping(&view, now, PING_WINDOW_SECS) {
                        (io.progress)(&w.name, &w.task, PING_NOTE)?;
                    }
                }
            }
            HoldAnswer::Ended(why) if why == "timeout" => {}
            HoldAnswer::Ended(why) => {
                if let Some(text) = ended_text(&w.task, &why) {
                    let _ = tx.send(Arrival::Work(w.name.clone(), vec![Work { task: w.task.clone(), ack: false, text }]));
                }
                return Ok(());
            }
            HoldAnswer::Other => {}
        }
    }
    Ok(())
}

/// The running holds, one per (agent, item). A hold whose thread ended (on an error, or when the item is over)
/// is started again by the next `sync` while it is still wanted.
pub struct HoldWatches {
    running: std::collections::HashMap<(String, String), Running>,
    tx: std::sync::mpsc::Sender<Arrival>,
    rx: std::sync::mpsc::Receiver<Arrival>,
}

struct Running {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    finished: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Default for HoldWatches {
    fn default() -> Self {
        Self::new()
    }
}

impl HoldWatches {
    pub fn new() -> HoldWatches {
        let (tx, rx) = std::sync::mpsc::channel();
        HoldWatches { running: std::collections::HashMap::new(), tx, rx }
    }

    /// Makes the running holds match `wanted`: a new one is started through `start`, one no longer wanted is
    /// stopped, and one whose thread ended while still wanted is started again.
    pub fn sync(
        &mut self,
        wanted: &[Watch],
        start: &mut dyn FnMut(Watch, std::sync::mpsc::Sender<Arrival>, std::sync::Arc<std::sync::atomic::AtomicBool>, std::sync::Arc<std::sync::atomic::AtomicBool>),
    ) {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        self.running.retain(|_, r| !r.finished.load(Ordering::Relaxed));
        let wanted_keys: std::collections::HashSet<(String, String)> = wanted.iter().map(|w| (w.name.clone(), w.task.clone())).collect();
        self.running.retain(|key, r| {
            let keep = wanted_keys.contains(key);
            if !keep {
                r.stop.store(true, Ordering::Relaxed);
            }
            keep
        });
        for w in wanted {
            let key = (w.name.clone(), w.task.clone());
            if self.running.contains_key(&key) {
                continue;
            }
            let stop = Arc::new(AtomicBool::new(false));
            let finished = Arc::new(AtomicBool::new(false));
            self.running.insert(key, Running { stop: stop.clone(), finished: finished.clone() });
            start(w.clone(), self.tx.clone(), stop, finished);
        }
    }

    /// What the holds brought since the last call (notes and end messages), in the order they came.
    pub fn arrived(&mut self) -> Vec<Arrival> {
        self.rx.try_iter().collect()
    }
}

/// Starts the hold of an item on its own thread, with its own client and read-only link to the app-server.
pub fn spawn_hold(
    w: Watch,
    tx: std::sync::mpsc::Sender<Arrival>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    finished: std::sync::Arc<std::sync::atomic::AtomicBool>,
    socket: std::path::PathBuf,
) {
    std::thread::spawn(move || {
        let result = (|| -> Result<(), String> {
            let cfg = crate::config::load()?;
            let client = crate::client::Client::new(&cfg, crate::config::wait_http_timeout());
            let mut link = crate::codex::AppServerLink::new(socket);
            let mut hold = |name: &str, task: &str| client.hold(name, task, None, None).map_err(|e| e.to_string());
            let mut view = |thread: &str| link.read_view(thread);
            let mut progress = |name: &str, task: &str, note: &str| {
                client
                    .post(&format!("/api/tasks/{task}/progress"), serde_json::json!({"name": name, "note": note}))
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            };
            let now = || crate::bridge::now_secs();
            let mut io = HoldIo { hold: &mut hold, view: &mut view, progress: &mut progress, now: &now };
            hold_loop(&w, &stop, &tx, &mut io)
        })();
        if let Err(e) = result {
            let _ = tx.send(Arrival::Error(w.name.clone(), format!("the hold of {}: {e}", w.task)));
        }
        finished.store(true, std::sync::atomic::Ordering::Relaxed);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_notes_of_a_hold_answer_come_in_order_and_each_is_its_own_text() {
        let a = hold_answer(&json!({"notes": [{"task": "T-1", "text": "the answer is 42"}, {"task": "T-1", "text": "and one more"}], "task": "T-1"}));
        assert_eq!(a, HoldAnswer::Notes(vec!["the answer is 42".into(), "and one more".into()]));
    }

    #[test]
    fn a_ping_and_an_end_are_read_and_anything_else_is_kept_for_the_next_hold() {
        assert_eq!(hold_answer(&json!({"ping": true, "task": "T-1"})), HoldAnswer::Ping);
        assert_eq!(hold_answer(&json!({"ended": "cancelled", "task": "T-1"})), HoldAnswer::Ended("cancelled".into()));
        assert_eq!(hold_answer(&json!({"ended": "timeout", "task": "T-1"})), HoldAnswer::Ended("timeout".into()));
        assert_eq!(hold_answer(&json!({"surprise": 1})), HoldAnswer::Other);
    }

    #[test]
    fn a_ping_is_answered_only_while_the_thread_shows_life() {
        let window = 3600.0;
        let now = 10_000.0;
        // a turn runs now: alive
        assert!(answer_ping(&ThreadView { busy: true, user_messages: vec![], last_turn_end: None }, now, window));
        // a turn finished within the window: alive
        assert!(answer_ping(&ThreadView { busy: false, user_messages: vec![], last_turn_end: Some(now - 3000.0) }, now, window));
        // the last turn finished before the window: not alive, so the item may stall
        assert!(!answer_ping(&ThreadView { busy: false, user_messages: vec![], last_turn_end: Some(now - 3601.0) }, now, window));
        // no turn at all: not alive
        assert!(!answer_ping(&ThreadView::default(), now, window));
    }

    use crate::bridge::Arrival;
    use std::cell::{Cell, RefCell};
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc::channel;

    fn watch() -> Watch {
        Watch { name: "codex-1".into(), task: "T-1".into(), thread: "th-1".into() }
    }

    /// A hold that answers from a script, one answer per call; a view and a clock that the test sets.
    fn run_loop(answers: Vec<Result<Value, String>>, view: ThreadView, now: f64) -> (Result<(), String>, Vec<Arrival>, Vec<(String, String, String)>, usize) {
        let script = RefCell::new(answers.into_iter());
        let calls = Cell::new(0usize);
        let progress = RefCell::new(Vec::new());
        let (tx, rx) = channel();
        let stop = AtomicBool::new(false);
        let mut hold = |_: &str, _: &str| -> Result<Value, String> {
            calls.set(calls.get() + 1);
            script.borrow_mut().next().unwrap_or(Ok(json!({"ended": "completed"})))
        };
        let mut view_fn = |_: &str| -> Result<ThreadView, String> { Ok(view.clone()) };
        let mut progress_fn = |name: &str, task: &str, note: &str| -> Result<(), String> {
            progress.borrow_mut().push((name.to_string(), task.to_string(), note.to_string()));
            Ok(())
        };
        let clock = move || now;
        let mut io = HoldIo { hold: &mut hold, view: &mut view_fn, progress: &mut progress_fn, now: &clock };
        let result = hold_loop(&watch(), &stop, &tx, &mut io);
        drop(io);
        let arrivals: Vec<Arrival> = rx.try_iter().collect();
        (result, arrivals, progress.into_inner(), calls.get())
    }

    #[test]
    fn the_notes_of_a_hold_are_queued_as_work_that_the_marker_acknowledges_and_the_cancel_is_told_once() {
        let answers = vec![
            Ok(json!({"notes": [{"task": "T-1", "text": "a note"}, {"task": "T-1", "text": "another"}], "task": "T-1"})),
            Ok(json!({"ended": "cancelled", "task": "T-1"})),
        ];
        let (result, arrivals, _, calls) = run_loop(answers, ThreadView::default(), 0.0);
        assert_eq!(result, Ok(()));
        assert_eq!(calls, 2, "the hold is opened again after the notes, and stops at the cancel");
        let Arrival::Work(name, works) = &arrivals[0] else { panic!("{arrivals:?}") };
        assert_eq!(name, "codex-1");
        assert_eq!(works.iter().map(|w| (w.task.as_str(), w.ack, w.text.as_str())).collect::<Vec<_>>(), vec![("T-1", false, "a note"), ("T-1", false, "another")]);
        let Arrival::Work(_, cancel) = &arrivals[1] else { panic!("{arrivals:?}") };
        assert!(cancel[0].text.contains("cancelled") && !cancel[0].ack);
        assert_eq!(arrivals.len(), 2);
    }

    #[test]
    fn a_ping_is_answered_with_a_progress_note_only_while_the_thread_shows_life() {
        let alive = ThreadView { busy: true, user_messages: vec![], last_turn_end: None };
        let (_, _, progress, _) = run_loop(vec![Ok(json!({"ping": true, "task": "T-1"})), Ok(json!({"ended": "completed"}))], alive, 1000.0);
        assert_eq!(progress, vec![("codex-1".to_string(), "T-1".to_string(), PING_NOTE.to_string())]);

        let quiet = ThreadView { busy: false, user_messages: vec![], last_turn_end: Some(0.0) };
        let (_, _, progress, _) = run_loop(vec![Ok(json!({"ping": true, "task": "T-1"})), Ok(json!({"ended": "completed"}))], quiet, 1000.0 + PING_WINDOW_SECS * 2.0);
        assert!(progress.is_empty(), "no evidence of life: the item may stall");
    }

    #[test]
    fn a_taken_back_pick_ends_the_hold_quietly_and_a_failed_call_is_an_error_for_the_next_pass() {
        let (result, arrivals, _, _) = run_loop(vec![Err("T-1 was taken back: it was not acknowledged".into())], ThreadView::default(), 0.0);
        assert_eq!(result, Ok(()));
        assert!(arrivals.is_empty());
        let (result, _, _, _) = run_loop(vec![Err("the server is down".into())], ThreadView::default(), 0.0);
        assert_eq!(result, Err("the server is down".to_string()));
    }

    #[test]
    fn a_timeout_opens_the_hold_again_and_a_completed_item_ends_it_without_a_message() {
        let (result, arrivals, _, calls) = run_loop(vec![Ok(json!({"ended": "timeout"})), Ok(json!({"ended": "completed"}))], ThreadView::default(), 0.0);
        assert_eq!(result, Ok(()));
        assert_eq!(calls, 2);
        assert!(arrivals.is_empty(), "completing is the agent's own doing: nothing is queued");
    }

    #[test]
    fn the_holds_start_once_per_agent_and_item_restart_when_they_ended_and_stop_when_no_longer_wanted() {
        let mut watches = HoldWatches::new();
        let started = RefCell::new(Vec::new());
        let mut start = |w: Watch, _: std::sync::mpsc::Sender<Arrival>, stop: std::sync::Arc<AtomicBool>, finished: std::sync::Arc<AtomicBool>| {
            started.borrow_mut().push((w.name.clone(), w.task.clone()));
            // the test thread stands in for the hold: it keeps the flags it was given
            std::mem::forget((stop, finished));
        };
        watches.sync(&[watch()], &mut start);
        watches.sync(&[watch()], &mut start);
        assert_eq!(started.borrow().len(), 1, "one hold per agent and item");
        watches.sync(&[], &mut start);
        watches.sync(&[watch()], &mut start);
        assert_eq!(started.borrow().len(), 2, "a hold that is no longer wanted and wanted again starts again");
        assert!(watches.arrived().is_empty());
    }

    #[test]
    fn a_cancelled_or_lost_item_tells_the_agent_and_the_other_endings_do_not() {
        assert!(ended_text("T-1", "cancelled").unwrap().contains("cancelled"));
        assert!(ended_text("T-1", "not_held").unwrap().contains("no longer held"));
        assert_eq!(ended_text("T-1", "completed"), None);
        assert_eq!(ended_text("T-1", "released"), None);
        assert_eq!(ended_text("T-1", "timeout"), None);
    }
}
