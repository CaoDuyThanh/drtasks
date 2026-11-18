//! Keep the prompt cache of an idle session warm (decision of the person). A wake-up of an idle
//! session is a cheap cache read while its prompt cache is alive and a full rewrite of the context
//! (about twice the normal price) after it expired. So an idle `wait` ends ON PURPOSE with one line,
//! shortly before the cache of ITS OWN session expires, and the agent runs `wait` again.
//!
//! The remaining time comes from the session's own transcript, numbers only: the lifetime from the
//! cache-write split of the latest message that wrote to the cache (`ephemeral_1h_input_tokens`
//! above 0 is 3600 s, `ephemeral_5m_input_tokens` is 300 s, anything else unknown) and the time of
//! the latest model call from its `timestamp`; remaining = lifetime - (now - that time). It is off
//! when the lifetime is 5 minutes (it would cost more than it saves) or unknown, with
//! `DRTASKS_WARM=0`, and after `DRTASKS_WARM_MAX_IDLE_SECS` (8 hours) without any work for the
//! session, which is kept in a small state file (see `idle_since`).

use crate::usage::CacheState;
use std::path::PathBuf;

/// What `wait` prints when it ends on purpose. Not an error and not worth telling the person.
pub const KEEP_WARM_LINE: &str = "keep-warm: nothing arrived; run drtasks wait again (this only keeps your prompt cache warm)";

/// The tier that is worth keeping warm: only an hour-long cache. A 5-minute one would be woken so
/// often that it costs more than it saves.
const WORTH_IT_ABOVE_SECS: u64 = 300;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WarmSettings {
    pub enabled: bool,
    /// Wake the session when at most this many seconds of the cache are left.
    pub margin: f64,
    /// Stop waking it after this many seconds without any work.
    pub max_idle: f64,
}

impl WarmSettings {
    pub fn from_config() -> WarmSettings {
        let s = crate::settings::global();
        WarmSettings { enabled: s.flag("DRTASKS_WARM"), margin: s.float("DRTASKS_WARM_MARGIN_SECS"), max_idle: s.float("DRTASKS_WARM_MAX_IDLE_SECS") }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Plan {
    /// Keep waiting. `window_secs`: ask the server for a window of at most this long, so the next look
    /// is at the margin (`None`: the server's own window).
    Normal { window_secs: Option<u64> },
    /// End the wait now with the keep-warm line.
    KeepWarm,
}

/// What an idle `wait` does now. `now` is a parameter so the rule can be tested without waiting.
pub fn plan(s: &WarmSettings, cache: &CacheState, idle_secs: f64, now: f64) -> Plan {
    let normal = Plan::Normal { window_secs: None };
    if !s.enabled || idle_secs >= s.max_idle {
        return normal;
    }
    let (Some(lifetime), Some(last_call)) = (cache.lifetime, cache.last_call) else { return normal };
    if lifetime <= WORTH_IT_ABOVE_SECS {
        return normal;
    }
    let age = (now - last_call).max(0.0); // a clock a little off: a call in the future is a call just now
    let remaining = lifetime as f64 - age;
    if remaining <= 0.0 {
        return normal; // already expired: a wake-up would pay the full rewrite anyway
    }
    if remaining <= s.margin {
        return Plan::KeepWarm;
    }
    Plan::Normal { window_secs: Some(((remaining - s.margin).ceil() as u64).max(1)) }
}

// ---------- the idle time, kept across the restarts of wait ----------

/// `$XDG_STATE_HOME/drtasks` or `~/.local/state/drtasks`.
pub fn state_dir() -> Option<PathBuf> {
    let env = |k: &str| std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    env("XDG_STATE_HOME").map(|d| PathBuf::from(d).join("drtasks")).or_else(|| env("HOME").map(|h| PathBuf::from(h).join(".local/state/drtasks")))
}

fn idle_file(dir: &Option<PathBuf>, name: &str) -> Option<PathBuf> {
    let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' }).collect();
    let safe = safe.trim_matches('.').to_string();
    if safe.is_empty() {
        return None;
    }
    dir.as_ref().map(|d| d.join(format!("{safe}.idle")))
}

fn now_epoch() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub fn idle_since_in(dir: &Option<PathBuf>, name: &str, now: f64) -> f64 {
    let Some(file) = idle_file(dir, name) else { return now };
    if let Some(t) = std::fs::read_to_string(&file).ok().and_then(|t| t.trim().parse::<f64>().ok()).filter(|t| t.is_finite()) {
        return t;
    }
    mark_work_in(dir, name, now); // the first time: the idle time starts now and is remembered
    now
}

pub fn mark_work_in(dir: &Option<PathBuf>, name: &str, now: f64) {
    let Some(file) = idle_file(dir, name) else { return };
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(file, format!("{now}"));
}

/// The moment the session last had work: its last delivered item, hold or registration. The server
/// does not know when a session last registered, so this is kept in a small file per session
/// (`<state dir>/<name>.idle`, the time as a number), which survives the restarts of `wait`; a
/// missing or unreadable file starts the clock now.
pub fn idle_since(name: &str) -> f64 {
    idle_since_in(&state_dir(), name, now_epoch())
}

/// The session has work (an item or a note was delivered, a hold ended, it registered): the idle
/// time starts again.
pub fn mark_work(name: &str) {
    mark_work_in(&state_dir(), name, now_epoch());
}

pub fn now() -> f64 {
    now_epoch()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::CacheState;

    const NOW: f64 = 1_800_000_000.0;

    fn settings() -> WarmSettings {
        WarmSettings { enabled: true, margin: 600.0, max_idle: 28800.0 }
    }

    fn state(lifetime: Option<u64>, last_call_ago: Option<f64>) -> CacheState {
        CacheState { lifetime, last_call: last_call_ago.map(|a| NOW - a) }
    }

    fn plan_of(s: &WarmSettings, c: &CacheState, idle: f64) -> Plan {
        plan(s, c, idle, NOW)
    }

    #[test]
    fn an_hour_lifetime_with_the_last_call_55_minutes_ago_wakes_the_session() {
        assert_eq!(plan_of(&settings(), &state(Some(3600), Some(55.0 * 60.0)), 1000.0), Plan::KeepWarm);
        // exactly at the margin
        assert_eq!(plan_of(&settings(), &state(Some(3600), Some(3000.0)), 1000.0), Plan::KeepWarm);
    }

    #[test]
    fn twenty_minutes_ago_it_does_not_and_the_next_poll_is_cut_to_end_at_the_margin() {
        // remaining 2400 s, margin 600: ask the server for a window of 1800 s so that the next look is at the margin
        assert_eq!(plan_of(&settings(), &state(Some(3600), Some(1200.0)), 1000.0), Plan::Normal { window_secs: Some(1800) });
        // a fraction is rounded up, never to 0
        assert_eq!(plan_of(&settings(), &state(Some(3600), Some(3000.0 - 0.4)), 1000.0), Plan::Normal { window_secs: Some(1) });
        assert_eq!(plan_of(&settings(), &state(Some(3600), Some(1199.8)), 1000.0), Plan::Normal { window_secs: Some(1801) });
    }

    #[test]
    fn a_five_minute_lifetime_never_wakes_it_because_that_would_cost_more_than_it_saves() {
        for ago in [0.0, 100.0, 250.0, 290.0] {
            assert_eq!(plan_of(&settings(), &state(Some(300), Some(ago)), 10.0), Plan::Normal { window_secs: None }, "{ago}");
        }
    }

    #[test]
    fn an_unknown_lifetime_or_call_time_never_wakes_it() {
        assert_eq!(plan_of(&settings(), &state(None, Some(3000.0)), 10.0), Plan::Normal { window_secs: None });
        assert_eq!(plan_of(&settings(), &state(Some(3600), None), 10.0), Plan::Normal { window_secs: None });
        assert_eq!(plan_of(&settings(), &state(None, None), 10.0), Plan::Normal { window_secs: None });
    }

    #[test]
    fn beyond_the_maximum_idle_time_it_stays_silent_and_lets_the_cache_expire() {
        let c = state(Some(3600), Some(3300.0));
        assert_eq!(plan_of(&settings(), &c, 28799.0), Plan::KeepWarm);
        assert_eq!(plan_of(&settings(), &c, 28800.0), Plan::Normal { window_secs: None });
        assert_eq!(plan_of(&settings(), &c, 100_000.0), Plan::Normal { window_secs: None });
    }

    #[test]
    fn an_expired_cache_is_not_worth_a_wake_up_and_warm_off_is_silent() {
        // the cache is already gone: a wake-up would pay the full rewrite anyway
        assert_eq!(plan_of(&settings(), &state(Some(3600), Some(3700.0)), 10.0), Plan::Normal { window_secs: None });
        let off = WarmSettings { enabled: false, ..settings() };
        assert_eq!(plan_of(&off, &state(Some(3600), Some(3300.0)), 10.0), Plan::Normal { window_secs: None });
    }

    #[test]
    fn a_call_in_the_future_or_a_huge_margin_do_not_break_it() {
        // a clock that is a little off: the last call "in the future" is a call just now
        assert_eq!(plan_of(&settings(), &state(Some(3600), Some(-30.0)), 10.0), Plan::Normal { window_secs: Some(3000) });
        let wide = WarmSettings { margin: 100_000.0, ..settings() };
        assert_eq!(plan_of(&wide, &state(Some(3600), Some(5.0)), 10.0), Plan::KeepWarm);
    }

    #[test]
    fn the_line_the_agent_sees_says_it_is_not_an_error() {
        assert_eq!(KEEP_WARM_LINE, "keep-warm: nothing arrived; run drtasks wait again (this only keeps your prompt cache warm)");
    }

    #[test]
    fn the_idle_file_is_per_session_and_a_missing_one_starts_the_clock_now() {
        let dir = std::env::temp_dir().join(format!("drtasks-warm-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let state_dir = Some(dir.clone());
        assert_eq!(idle_since_in(&state_dir, "dev-1", NOW), NOW, "first time: idle since now, and it is remembered");
        assert_eq!(idle_since_in(&state_dir, "dev-1", NOW + 500.0), NOW, "the next wait finds the same moment");
        mark_work_in(&state_dir, "dev-1", NOW + 900.0);
        assert_eq!(idle_since_in(&state_dir, "dev-1", NOW + 1000.0), NOW + 900.0, "work resets it");
        assert_eq!(idle_since_in(&state_dir, "dev-2", NOW + 1000.0), NOW + 1000.0, "another session has its own");
        // a name that is not a file name is made one, never a path
        mark_work_in(&state_dir, "../evil/name", NOW);
        assert!(std::fs::read_dir(&dir).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().contains('/')));
        assert!(!dir.parent().unwrap().join("evil").exists());
        // garbage in the file is a missing file
        std::fs::write(dir.join("dev-3.idle"), "not a number").unwrap();
        assert_eq!(idle_since_in(&state_dir, "dev-3", NOW), NOW);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
