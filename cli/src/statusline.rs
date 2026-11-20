//! The Claude Code status line (T-94): the 5-hour and weekly usage that Claude Code passes to the status
//! line command on stdin, reported to the server for the session's provider account, and printed as a short
//! text for the status bar. Everything here is a plain function (the reading, the text, the throttle); the
//! command itself never fails and never prints an error: a status line must not break Claude Code.

use serde_json::Value;

/// The throttle: the same values within this many seconds are reported once.
pub const THROTTLE_SECS: f64 = 60.0;

/// One window of the reading: `5h` or `weekly`, the used percent, and when the window resets (UTC, ISO).
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub window: &'static str,
    pub used: f64,
    pub resets_at: Option<String>,
}

/// What the status line JSON says: the session it is for, and the windows that are present.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub session_id: String,
    pub windows: Vec<Window>,
}

/// Reads the status line JSON. A window that is absent, or whose values are not numbers in range, is left out
/// (never sent as 0). `None` when the JSON is not an object with a session id, or when no window is usable.
pub fn parse(json: &str) -> Option<Reading> {
    let v: Value = serde_json::from_str(json).ok()?;
    let session_id = v.get("session_id")?.as_str()?.trim().to_string();
    if session_id.is_empty() {
        return None;
    }
    let limits = v.get("rate_limits")?;
    let mut windows = Vec::new();
    for (key, name) in [("five_hour", "5h"), ("seven_day", "weekly")] {
        let Some(w) = limits.get(key) else { continue };
        let Some(used) = w.get("used_percentage").and_then(Value::as_f64) else { continue };
        if !(0.0..=100.0).contains(&used) || !used.is_finite() {
            continue;
        }
        let resets_at = w.get("resets_at").and_then(Value::as_f64).filter(|s| s.is_finite()).map(|s| iso_from_epoch(s as i64));
        windows.push(Window { window: name, used, resets_at });
    }
    if windows.is_empty() {
        return None;
    }
    Some(Reading { session_id, windows })
}

/// The status bar text: `5h 23% · wk 41%` (only the windows that are there). Empty when there are none.
pub fn short_text(windows: &[Window]) -> String {
    windows
        .iter()
        .map(|w| {
            let label = if w.window == "5h" { "5h" } else { "wk" };
            format!("{label} {}%", w.used.round() as i64)
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Whether a reading is posted now. The same values posted less than `THROTTLE_SECS` ago are not posted again;
/// a changed value is posted at once; the same values after the throttle are posted again (a fresh time).
pub fn should_post(last: Option<&Sent>, now: f64, windows: &[Window]) -> bool {
    match last {
        None => true,
        Some(sent) => sent.values != values_of(windows) || now - sent.at >= THROTTLE_SECS,
    }
}

/// What was last posted for a session: the values and when.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Sent {
    pub values: Vec<(String, i64, Option<String>)>,
    pub at: f64,
}

/// The values to compare: the window, the used percent (rounded to a tenth), and the reset time.
pub fn values_of(windows: &[Window]) -> Vec<(String, i64, Option<String>)> {
    windows.iter().map(|w| (w.window.to_string(), (w.used * 10.0).round() as i64, w.resets_at.clone())).collect()
}

/// An epoch time in seconds as the UTC ISO time the server reads (`2026-11-20T18:00:00Z`).
pub fn iso_from_epoch(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // civil from days (Howard Hinnant's algorithm)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, (rem % 3600) / 60, rem % 60)
}

/// The state file of the throttle: the last values posted, per session id.
fn state_path() -> Option<std::path::PathBuf> {
    let base = std::env::var("XDG_STATE_HOME").ok().filter(|d| !d.trim().is_empty()).map(std::path::PathBuf::from).or_else(|| {
        std::env::var("HOME").ok().filter(|h| !h.trim().is_empty()).map(|h| std::path::PathBuf::from(h).join(".local/state"))
    })?;
    Some(base.join("drtasks").join("statusline.json"))
}

fn load_sent(path: &std::path::Path) -> std::collections::HashMap<String, Sent> {
    std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save_sent(path: &std::path::Path, sent: &std::collections::HashMap<String, Sent>) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(text) = serde_json::to_string(sent) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

fn now_secs() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// `drtasks statusline`: reads the status line JSON of Claude Code on stdin, reports the windows that are
/// there for the session's account (throttled), and prints the short text. It never fails and never prints
/// an error: with no data, a bad input, an unknown session, no token or an unreachable server it prints nothing
/// and exits 0.
pub fn run() {
    use std::io::Read;
    let mut input = String::new();
    if std::io::stdin().take(64 * 1024).read_to_string(&mut input).is_err() {
        return;
    }
    let Some(reading) = parse(&input) else { return };
    let Ok(cfg) = crate::config::load() else { return };
    let client = crate::client::Client::new(&cfg, std::time::Duration::from_secs(5));
    let path = state_path();
    let mut sent = path.as_deref().map(load_sent).unwrap_or_default();
    let now = now_secs();
    if should_post(sent.get(&reading.session_id), now, &reading.windows) {
        // the account of the session: the one it has, else the label of DRTASKS_ACCOUNT (the server keeps the
        // reading under it and links the session); with neither, the server drops the reading and says so
        let account = std::env::var("DRTASKS_ACCOUNT").ok().map(|a| a.trim().to_string()).filter(|a| !a.is_empty());
        let windows: Vec<Value> = reading
            .windows
            .iter()
            .map(|w| serde_json::json!({"window": w.window, "used_percent": w.used, "resets_at": w.resets_at}))
            .collect();
        let body = serde_json::json!({"session_key": reading.session_id, "account": account, "source": "claude_statusline", "windows": windows});
        if client.post("/api/statusline", body).is_err() {
            return; // unknown session, no server: nothing is printed
        }
        if let Some(path) = path.as_deref() {
            sent.insert(reading.session_id.clone(), Sent { values: values_of(&reading.windows), at: now });
            save_sent(path, &sent);
        }
    }
    let text = short_text(&reading.windows);
    if !text.is_empty() {
        println!("{text}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOTH: &str = r#"{"session_id":"abc-1","rate_limits":{"five_hour":{"used_percentage":23.5,"resets_at":1763658000},"seven_day":{"used_percentage":41,"resets_at":1764154800}}}"#;

    #[test]
    fn both_windows_are_read_with_their_reset_times() {
        let r = parse(BOTH).unwrap();
        assert_eq!(r.session_id, "abc-1");
        assert_eq!(r.windows.len(), 2);
        assert_eq!((r.windows[0].window, r.windows[0].used), ("5h", 23.5));
        assert_eq!(r.windows[0].resets_at.as_deref(), Some("2025-11-20T17:00:00Z"));
        assert_eq!((r.windows[1].window, r.windows[1].used), ("weekly", 41.0));
    }

    #[test]
    fn an_absent_window_is_skipped_never_sent_as_zero() {
        let only_week = r#"{"session_id":"s","rate_limits":{"seven_day":{"used_percentage":7,"resets_at":1764154800}}}"#;
        let r = parse(only_week).unwrap();
        assert_eq!(r.windows.iter().map(|w| w.window).collect::<Vec<_>>(), vec!["weekly"]);
    }

    #[test]
    fn no_rate_limits_no_session_or_a_bad_value_gives_nothing() {
        assert!(parse(r#"{"session_id":"s"}"#).is_none(), "no rate limits");
        assert!(parse(r#"{"session_id":"s","rate_limits":{}}"#).is_none());
        assert!(parse(r#"{"rate_limits":{"five_hour":{"used_percentage":5}}}"#).is_none(), "no session id");
        assert!(parse(r#"{"session_id":"  ","rate_limits":{"five_hour":{"used_percentage":5}}}"#).is_none());
        assert!(parse(r#"{"session_id":"s","rate_limits":{"five_hour":{"used_percentage":150}}}"#).is_none(), "above 100");
        assert!(parse(r#"{"session_id":"s","rate_limits":{"five_hour":{"used_percentage":"12"}}}"#).is_none(), "not a number");
        assert!(parse("not json").is_none());
        assert!(parse("[1,2]").is_none());
    }

    #[test]
    fn the_status_bar_text_shows_the_windows_that_are_there() {
        let r = parse(BOTH).unwrap();
        assert_eq!(short_text(&r.windows), "5h 24% · wk 41%");
        assert_eq!(short_text(&[]), "");
    }

    #[test]
    fn the_same_values_within_a_minute_post_once_and_a_changed_value_posts_at_once() {
        let w = parse(BOTH).unwrap().windows;
        let sent = Sent { values: values_of(&w), at: 1000.0 };
        assert!(should_post(None, 1000.0, &w), "nothing sent yet");
        assert!(!should_post(Some(&sent), 1000.0, &w), "the same values, at once");
        assert!(!should_post(Some(&sent), 1059.9, &w), "the same values, inside the minute");
        assert!(should_post(Some(&sent), 1060.0, &w), "the same values after the throttle: a fresh time");
        let mut changed = w.clone();
        changed[0].used = 30.0;
        assert!(should_post(Some(&sent), 1001.0, &changed), "a changed value posts at once");
    }

    #[test]
    fn a_reset_time_is_an_iso_utc_time() {
        assert_eq!(iso_from_epoch(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_from_epoch(951_782_400), "2000-02-29T00:00:00Z", "a leap day");
        assert_eq!(iso_from_epoch(1_763_658_000), "2025-11-20T17:00:00Z");
    }
}
