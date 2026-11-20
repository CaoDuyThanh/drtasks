//! The Codex account's usage (T-95): the host bridge reads the account's rate limits from the app-server
//! (read-only, so it needs no writer slot), posts the windows for the account, and links the Codex sessions
//! of this bridge to it. The rules (the mapping of a snapshot to windows, the label of the account, the
//! schedule) are plain functions; `step` is the one call the bridge loop makes, and it only reads through
//! `CodexLink` and writes through `Server`, so the tests use fakes for both.
//!
//! A failed read posts nothing: the stored reading stays and goes stale (nothing is ever deleted).

use crate::bridge::Server;
use crate::codex::CodexLink;
use serde_json::Value;
use std::collections::HashSet;

/// The provider of a Codex account.
pub const PROVIDER: &str = "openai";
/// The source a reading from the app-server is stored under.
pub const SOURCE: &str = "codex_app_server";

/// A window the account has, as the server stores it (`5h` or `weekly`).
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub window: &'static str,
    pub used_percent: f64,
    /// UTC, `2026-11-20T14:00:00Z`; `None` when the source gives no reset time.
    pub resets_at: Option<String>,
}

/// A window of another length. It is not stored yet (the T-95 question to the architect is open).
#[derive(Debug, Clone, PartialEq)]
pub struct OtherWindow {
    pub minutes: i64,
    pub used_percent: f64,
    pub resets_at: Option<String>,
}

/// One window of a snapshot, mapped by its length.
#[derive(Debug, Clone, PartialEq)]
pub enum Mapped {
    Known(Window),
    Other(OtherWindow),
}

/// The reading to post for an account.
#[derive(Debug, Clone, PartialEq)]
pub struct Post {
    pub label: String,
    pub provider: String,
    pub windows: Vec<Window>,
}

/// About 300 minutes is the five-hour window (within 30 minutes); about 10080 is the weekly one (within 720).
pub fn window_name(minutes: i64) -> Option<&'static str> {
    if (minutes - 300).abs() <= 30 {
        Some("5h")
    } else if (minutes - 10080).abs() <= 720 {
        Some("weekly")
    } else {
        None
    }
}

/// An epoch-seconds reset time as UTC text, the form the server reads.
pub fn reset_text(epoch_secs: i64) -> Option<String> {
    chrono::DateTime::from_timestamp(epoch_secs, 0).map(|t| t.format("%Y-%m-%dT%H:%M:%SZ").to_string())
}

/// A window of a snapshot: its length decides its name. A window whose length is not a number is skipped
/// (its length is unknown); a null reset is kept as `None`; a percent that is not a number is skipped.
pub fn map_window(w: &Value) -> Option<Mapped> {
    let minutes = w.get("windowDurationMins")?.as_f64()?.round() as i64;
    let used_percent = w.get("usedPercent")?.as_f64()?;
    let resets_at = w.get("resetsAt").and_then(Value::as_i64).and_then(reset_text);
    Some(match window_name(minutes) {
        Some(window) => Mapped::Known(Window { window, used_percent, resets_at }),
        None => Mapped::Other(OtherWindow { minutes, used_percent, resets_at }),
    })
}

/// The windows of a snapshot (`rateLimits`): the primary and the secondary one, each mapped.
pub fn windows_of(rate_limits: &Value) -> Vec<Mapped> {
    ["primary", "secondary"].iter().filter_map(|key| rate_limits.get(*key).and_then(map_window)).collect()
}

/// The label the account is created with from the Codex `accountId` (at most 40 characters).
pub fn account_label(account_id: &str) -> String {
    format!("codex-{}", account_id.chars().take(34).collect::<String>())
}

/// What to post for an account from a snapshot: the windows we store. `None` when there is none to store.
pub fn plan(account_id: &str, rate_limits: &Value) -> Option<Post> {
    let windows: Vec<Window> = windows_of(rate_limits)
        .into_iter()
        .filter_map(|m| match m {
            Mapped::Known(w) => Some(w),
            Mapped::Other(_) => None,
        })
        .collect();
    if windows.is_empty() {
        return None;
    }
    Some(Post { label: account_label(account_id), provider: PROVIDER.to_string(), windows })
}

/// The periodic read: due at once, then every `period` seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Schedule {
    pub period: f64,
    pub next_at: f64,
}

impl Schedule {
    pub fn new(period: f64, now: f64) -> Schedule {
        Schedule { period, next_at: now }
    }

    /// Whether a read is due now; a read that is due moves the next one a period on.
    pub fn due(&mut self, now: f64) -> bool {
        if now >= self.next_at {
            self.next_at = now + self.period;
            true
        } else {
            false
        }
    }
}

/// What the quota keeps between passes of the bridge loop.
#[derive(Debug, Clone, Default)]
pub struct QuotaState {
    pub schedule: Option<Schedule>,
    /// the account the app-server reported (learnt from the first read)
    pub account_id: Option<String>,
    /// the sessions already linked to the account
    pub linked: HashSet<String>,
}

/// One pass of the quota: reads on start and at each period, posts each notification at once, and links the
/// sessions of this bridge that have no account yet. A failed read or post is said and changes nothing stored.
pub fn step(
    state: &mut QuotaState,
    link: &mut dyn CodexLink,
    server: &mut dyn Server,
    sessions: &[String],
    period: f64,
    now: f64,
    say: &mut dyn FnMut(&str),
) {
    let due = state.schedule.get_or_insert_with(|| Schedule::new(period, now)).due(now);
    if due || state.account_id.is_none() {
        match link.read_limits() {
            Some(answer) => {
                if let Some(id) = answer.get("accountId").and_then(Value::as_str) {
                    state.account_id = Some(id.to_string());
                }
                if let (Some(id), Some(limits)) = (state.account_id.clone(), answer.get("rateLimits")) {
                    post(server, &id, limits, say);
                }
            }
            None => say("could not read the Codex account's rate limits: the stored reading goes stale"),
        }
    }
    // a notification carries the snapshot of the account the read told us about, so it is posted at once
    for limits in link.limit_updates() {
        match state.account_id.clone() {
            Some(id) => post(server, &id, &limits, say),
            None => say("a rate-limit notification came before the account was known: the next read posts it"),
        }
    }
    link_sessions(state, server, sessions, say);
}

fn post(server: &mut dyn Server, account_id: &str, limits: &Value, say: &mut dyn FnMut(&str)) {
    let Some(post) = plan(account_id, limits) else { return };
    if let Err(e) = server.post_limits(&post) {
        say(&format!("could not post the Codex account's limits: {e}"));
    }
}

fn link_sessions(state: &mut QuotaState, server: &mut dyn Server, sessions: &[String], say: &mut dyn FnMut(&str)) {
    let Some(id) = state.account_id.clone() else { return };
    let label = account_label(&id);
    let todo: Vec<String> = sessions.iter().filter(|s| !state.linked.contains(*s)).cloned().collect();
    if todo.is_empty() {
        return;
    }
    let without = match server.sessions_without_account(&todo) {
        Ok(names) => names,
        Err(e) => {
            say(&format!("could not read the sessions' accounts: {e}"));
            return;
        }
    };
    for name in &without {
        match server.link_session(name, &label, PROVIDER) {
            Ok(()) => {
                state.linked.insert(name.clone());
            }
            Err(e) => say(&format!("{name}: could not link the session to its Codex account: {e}")),
        }
    }
    // the sessions that already have an account are not asked again
    for name in todo.iter().filter(|s| !without.contains(s)) {
        state.linked.insert(name.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::Server;
    use serde_json::json;

    fn snapshot(primary: Value, secondary: Value) -> Value {
        json!({"primary": primary, "secondary": secondary, "planType": "plus"})
    }

    #[test]
    fn a_five_hour_and_a_weekly_window_are_mapped_to_their_names_with_their_reset() {
        let s = snapshot(
            json!({"usedPercent": 40, "windowDurationMins": 300, "resetsAt": 1795118261}),
            json!({"usedPercent": 7, "windowDurationMins": 10080, "resetsAt": 1795448923}),
        );
        let plan = plan("acc-1", &s).unwrap();
        assert_eq!(plan.provider, "openai");
        assert_eq!(plan.label, "codex-acc-1");
        assert_eq!(
            plan.windows,
            vec![
                Window { window: "5h", used_percent: 40.0, resets_at: reset_text(1795118261) },
                Window { window: "weekly", used_percent: 7.0, resets_at: reset_text(1795448923) },
            ]
        );
    }

    #[test]
    fn one_window_alone_is_posted_and_a_null_reset_stays_unknown() {
        let s = json!({"primary": null, "secondary": {"usedPercent": 12.5, "windowDurationMins": 10080, "resetsAt": null}});
        let plan = plan("acc-1", &s).unwrap();
        assert_eq!(plan.windows, vec![Window { window: "weekly", used_percent: 12.5, resets_at: None }]);
    }

    #[test]
    fn a_window_of_another_length_is_kept_under_its_minutes_and_not_stored_as_five_hours() {
        let windows = windows_of(&snapshot(
            json!({"usedPercent": 3, "windowDurationMins": 60, "resetsAt": null}),
            json!({"usedPercent": 9, "windowDurationMins": 10080, "resetsAt": null}),
        ));
        assert_eq!(windows[0], Mapped::Other(OtherWindow { minutes: 60, used_percent: 3.0, resets_at: None }));
        // only the windows we store are posted
        let posted = plan("acc-1", &snapshot(json!({"usedPercent": 3, "windowDurationMins": 60, "resetsAt": null}), json!(null))).is_none();
        assert!(posted, "a snapshot with only another length posts nothing");
    }

    #[test]
    fn a_window_with_an_unknown_length_or_percent_is_skipped() {
        assert_eq!(map_window(&json!({"usedPercent": 1, "windowDurationMins": null})), None);
        assert_eq!(map_window(&json!({"windowDurationMins": 300})), None);
        assert_eq!(window_name(295), Some("5h"));
        assert_eq!(window_name(10000), Some("weekly"));
        assert_eq!(window_name(1000), None);
    }

    #[test]
    fn the_schedule_is_due_at_once_and_then_every_period() {
        let mut s = Schedule::new(300.0, 1000.0);
        assert!(s.due(1000.0), "due on start");
        assert!(!s.due(1299.0), "not yet");
        assert!(s.due(1300.0), "due one period later");
    }

    /// The app-server as the quota needs it: the answer to the read, the notifications, and the reads it got.
    #[derive(Default)]
    struct FakeLink {
        read: Option<Value>,
        updates: Vec<Value>,
        reads: usize,
    }

    impl CodexLink for FakeLink {
        fn reachable(&mut self, _thread: &str) -> bool {
            false
        }
        fn read_limits(&mut self) -> Option<Value> {
            self.reads += 1;
            self.read.clone()
        }
        fn limit_updates(&mut self) -> Vec<Value> {
            std::mem::take(&mut self.updates)
        }
    }

    /// The server as the quota needs it: what was posted and what was linked.
    #[derive(Default)]
    struct FakeQuotaServer {
        posts: Vec<Post>,
        links: Vec<(String, String, String)>,
        has_account: Vec<String>,
    }

    impl crate::bridge::Waits for FakeQuotaServer {
        fn sync(&mut self, _agents: &[(String, bool)]) {}
        fn arrived(&mut self) -> Vec<crate::bridge::Arrival> {
            Vec::new()
        }
    }

    impl Server for FakeQuotaServer {
        fn heartbeat(&mut self, _name: &str) -> Result<(), String> {
            Ok(())
        }
        fn holders(&mut self) -> Result<std::collections::HashSet<String>, String> {
            Ok(std::collections::HashSet::new())
        }
        fn progress(&mut self, _task: &str, _name: &str, _note: &str) -> Result<(), String> {
            Ok(())
        }
        fn owner_note(&mut self, _task: &str, _text: &str) -> Result<usize, String> {
            Ok(0)
        }
        fn post_limits(&mut self, post: &Post) -> Result<(), String> {
            self.posts.push(post.clone());
            Ok(())
        }
        fn sessions_without_account(&mut self, names: &[String]) -> Result<Vec<String>, String> {
            Ok(names.iter().filter(|n| !self.has_account.contains(n)).cloned().collect())
        }
        fn link_session(&mut self, name: &str, label: &str, provider: &str) -> Result<(), String> {
            self.links.push((name.into(), label.into(), provider.into()));
            Ok(())
        }
    }

    fn account_snapshot() -> Value {
        json!({
            "accountId": "acc-1",
            "rateLimits": snapshot(
                json!({"usedPercent": 40, "windowDurationMins": 300, "resetsAt": 1795118261}),
                json!({"usedPercent": 7, "windowDurationMins": 10080, "resetsAt": 1795448923})
            )
        })
    }

    fn step_once(q: &mut QuotaState, link: &mut FakeLink, server: &mut FakeQuotaServer, now: f64, said: &mut Vec<String>) {
        let sessions = vec!["dev-1".to_string()];
        step(q, link, server, &sessions, 300.0, now, &mut |l: &str| said.push(l.to_string()));
    }

    #[test]
    fn on_start_the_account_is_read_its_windows_are_posted_and_the_session_is_linked_to_it() {
        let mut link = FakeLink { read: Some(account_snapshot()), ..Default::default() };
        let mut server = FakeQuotaServer::default();
        let mut q = QuotaState::default();
        let mut said = Vec::new();
        step_once(&mut q, &mut link, &mut server, 0.0, &mut said);
        assert_eq!(server.posts.len(), 1);
        assert_eq!(server.posts[0].label, "codex-acc-1");
        assert_eq!(server.posts[0].windows.iter().map(|w| w.window).collect::<Vec<_>>(), vec!["5h", "weekly"]);
        assert_eq!(server.links, vec![("dev-1".to_string(), "codex-acc-1".to_string(), "openai".to_string())]);
        assert!(said.is_empty(), "{said:?}");
        // linked once: a later pass does not link it again
        step_once(&mut q, &mut link, &mut server, 1.0, &mut said);
        assert_eq!(server.links.len(), 1);
    }

    #[test]
    fn a_session_that_already_has_an_account_is_not_linked_again() {
        let mut link = FakeLink { read: Some(account_snapshot()), ..Default::default() };
        let mut server = FakeQuotaServer { has_account: vec!["dev-1".into()], ..Default::default() };
        let mut q = QuotaState::default();
        let mut said = Vec::new();
        step_once(&mut q, &mut link, &mut server, 0.0, &mut said);
        assert!(server.links.is_empty());
    }

    #[test]
    fn a_notification_is_posted_at_once_and_the_periodic_read_runs_at_the_interval() {
        let mut link = FakeLink { read: Some(account_snapshot()), ..Default::default() };
        let mut server = FakeQuotaServer::default();
        let mut q = QuotaState::default();
        let mut said = Vec::new();
        step_once(&mut q, &mut link, &mut server, 0.0, &mut said);
        assert_eq!(link.reads, 1);
        // a notification arrives between two reads: posted in this pass, with no read
        link.updates = vec![json!({"primary": {"usedPercent": 55, "windowDurationMins": 300, "resetsAt": null}, "secondary": null})];
        step_once(&mut q, &mut link, &mut server, 10.0, &mut said);
        assert_eq!(server.posts.len(), 2, "the notification was posted at once");
        assert_eq!(server.posts[1].windows, vec![Window { window: "5h", used_percent: 55.0, resets_at: None }]);
        assert_eq!(link.reads, 1, "no read between the reads");
        // the periodic read runs when its interval has passed
        step_once(&mut q, &mut link, &mut server, 299.0, &mut said);
        assert_eq!(link.reads, 1, "not yet");
        step_once(&mut q, &mut link, &mut server, 300.0, &mut said);
        assert_eq!(link.reads, 2, "the periodic read runs at the interval");
    }

    #[test]
    fn a_failing_read_posts_nothing_and_keeps_the_account_it_knew() {
        let mut link = FakeLink { read: Some(account_snapshot()), ..Default::default() };
        let mut server = FakeQuotaServer::default();
        let mut q = QuotaState::default();
        let mut said = Vec::new();
        step_once(&mut q, &mut link, &mut server, 0.0, &mut said);
        assert_eq!(server.posts.len(), 1);
        // the daemon is down at the next periodic read: nothing is posted, the account stays, the reading goes stale
        link.read = None;
        step_once(&mut q, &mut link, &mut server, 300.0, &mut said);
        assert_eq!(server.posts.len(), 1, "a failed read posts nothing");
        assert_eq!(q.account_id.as_deref(), Some("acc-1"));
        assert!(said.iter().any(|l| l.contains("could not read the Codex account's rate limits")), "{said:?}");
    }

    #[test]
    fn a_window_of_another_length_alone_posts_nothing_yet() {
        let other = json!({"accountId": "acc-1", "rateLimits": snapshot(
            json!({"usedPercent": 3, "windowDurationMins": 60, "resetsAt": null}), json!(null))});
        let mut link = FakeLink { read: Some(other), ..Default::default() };
        let mut server = FakeQuotaServer::default();
        let mut q = QuotaState::default();
        let mut said = Vec::new();
        step_once(&mut q, &mut link, &mut server, 0.0, &mut said);
        assert!(server.posts.is_empty());
        assert_eq!(q.account_id.as_deref(), Some("acc-1"), "the account is still learnt");
    }

    #[test]
    fn a_session_link_uses_a_label_no_longer_than_forty_characters() {
        assert!(account_label(&"x".repeat(80)).chars().count() <= 40);
        assert_eq!(account_label("abc"), "codex-abc");
    }
}
