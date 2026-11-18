//! `drtasks hook limit`: the Claude Code `StopFailure` hook that tells the server a session reached
//! its usage limit.
//!
//! Claude Code runs the command with a JSON object on stdin: `session_id`, `transcript_path`,
//! `cwd`, `hook_event_name`, `error` (for a usage limit `rate_limit`) and `last_assistant_message`
//! (the short system text, for example `You've hit your session limit · resets 6:10pm
//! (Asia/Ho_Chi_Minh)`). Its output and exit code are ignored by Claude Code, and it must never
//! hold the session up: this module never prints, never fails, and gives up after about two
//! seconds when the server is down or the input is garbage.
//!
//! The end of the limit is read, in this order of trust, from the transcript (the line of the error
//! carries `quotaLimits.resetsAt`, the exact moment) and from the text (the NEXT such clock time in
//! the named IANA zone). If neither gives one, the server uses `DRTASKS_LIMIT_DEFAULT_SECS`.

use chrono::{DateTime, Days, NaiveTime, SecondsFormat, TimeZone, Utc};
use chrono_tz::Tz;
use serde_json::Value;
use std::io::{Read, Seek, SeekFrom};

/// What the hook reports.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    /// The Claude Code session id (the server finds its session by it).
    pub session_key: String,
    /// The end of the limit, UTC ISO; `None` when it could not be found.
    pub until: Option<String>,
}

/// How much of the end of the transcript is looked at.
const TRANSCRIPT_TAIL: u64 = 1024 * 1024;

fn iso(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `7pm`, `11:40am`, `6:10 pm`, `18:10`: the time and the rest of the text. A bare number is no time.
fn clock(text: &str) -> Option<(NaiveTime, &str)> {
    let t = text.trim_start();
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 || digits > 2 {
        return None;
    }
    let hour: u32 = t[..digits].parse().ok()?;
    let mut rest = &t[digits..];
    let mut minute = 0u32;
    let mut has_minutes = false;
    if let Some(after) = rest.strip_prefix(':') {
        let m = after.chars().take_while(char::is_ascii_digit).count();
        if m != 2 {
            return None;
        }
        minute = after[..m].parse().ok()?;
        has_minutes = true;
        rest = &after[m..];
    }
    let spaced = rest.trim_start();
    let lower = spaced.get(..2).map(str::to_ascii_lowercase);
    let (meridiem, after) = match lower.as_deref() {
        Some("am") | Some("pm") => (lower.clone(), &spaced[2..]),
        _ => (None, rest),
    };
    let hour24 = match meridiem.as_deref() {
        Some(m) => {
            if !(1..=12).contains(&hour) {
                return None;
            }
            match (m, hour) {
                ("am", 12) => 0,
                ("am", h) => h,
                (_, 12) => 12,
                (_, h) => h + 12,
            }
        }
        None => {
            if !has_minutes || hour > 23 {
                return None; // a 24-hour clock is written with its minutes
            }
            hour
        }
    };
    Some((NaiveTime::from_hms_opt(hour24, minute, 0)?, after))
}

/// The NEXT moment (after `now`) that the clock in the zone shows `time`.
fn next_occurrence(time: NaiveTime, zone: Tz, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let today = now.with_timezone(&zone).date_naive();
    for add in 0..3u64 {
        let day = today.checked_add_days(Days::new(add))?;
        // a time that does not exist (the hour skipped by the clock change) is tried on the next day
        if let Some(local) = zone.from_local_datetime(&day.and_time(time)).earliest() {
            let utc = local.with_timezone(&Utc);
            if utc > now {
                return Some(utc);
            }
        }
    }
    None
}

/// The end of a limit from the system text, `... resets 6:10pm (Asia/Ho_Chi_Minh)`: the next such
/// clock time in that zone, as UTC. `None` when the text has no time, or no zone that is known.
pub fn reset_from_text(text: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let lower = text.to_ascii_lowercase();
    let at = lower.find("resets ")? + "resets ".len();
    let rest = text.get(at..)?.trim_start();
    let rest = rest.strip_prefix("at ").unwrap_or(rest);
    let (time, after) = clock(rest)?;
    let after = after.trim_start();
    let zone_name = after.strip_prefix('(')?.split(')').next()?.trim();
    let zone: Tz = zone_name.parse().ok()?;
    next_occurrence(time, zone, now)
}

/// The exact end of the limit from the transcript: the latest `rate_limit` line carries
/// `quotaLimits.resetsAt` (seconds since the epoch). A moment that has passed is not an end (the
/// line of this very error may not be written yet): `None`.
pub fn reset_from_transcript(path: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(TRANSCRIPT_TAIL);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.take(TRANSCRIPT_TAIL).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    for line in text.lines().rev() {
        if !line.contains("rate_limit") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if v["error"].as_str() != Some("rate_limit") {
            continue;
        }
        let secs = v["quotaLimits"]["resetsAt"].as_f64()?;
        let end = DateTime::from_timestamp(secs as i64, 0)?;
        return (end > now).then_some(end);
    }
    None
}

/// What to report for a hook input, or `None` when there is nothing to report: not JSON, not a
/// `rate_limit` error (authentication, billing, server errors and the rest are ignored), or no
/// session id.
pub fn decide(input: &str, now: DateTime<Utc>) -> Option<Report> {
    let v: Value = serde_json::from_str(input.trim()).ok()?;
    if v["error"].as_str() != Some("rate_limit") {
        return None;
    }
    let session_key = v["session_id"].as_str()?.trim().to_string();
    if session_key.is_empty() {
        return None;
    }
    let end = v["transcript_path"]
        .as_str()
        .and_then(|p| reset_from_transcript(p, now))
        .or_else(|| v["last_assistant_message"].as_str().and_then(|t| reset_from_text(t, now)));
    Some(Report { session_key, until: end.map(iso) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
    }

    fn parsed(text: &str, now: &str) -> Option<String> {
        reset_from_text(text, at(now)).map(iso)
    }

    #[test]
    fn a_twelve_hour_clock_time_in_the_named_zone_is_the_next_such_time_as_utc() {
        // 18:10 in Ho Chi Minh (UTC+7) is 11:10 UTC
        assert_eq!(
            parsed("You've hit your session limit · resets 6:10pm (Asia/Ho_Chi_Minh)", "2026-11-18T08:00:00Z").as_deref(),
            Some("2026-11-18T11:10:00.000Z")
        );
        assert_eq!(parsed("resets 7pm (Asia/Ho_Chi_Minh)", "2026-11-18T08:00:00Z").as_deref(), Some("2026-11-18T12:00:00.000Z"));
        assert_eq!(parsed("resets 11:40am (Asia/Ho_Chi_Minh)", "2026-11-18T00:00:00Z").as_deref(), Some("2026-11-18T04:40:00.000Z"));
        // case and a space before the am/pm
        assert_eq!(parsed("Resets 6:10 PM (Asia/Ho_Chi_Minh)", "2026-11-18T08:00:00Z").as_deref(), Some("2026-11-18T11:10:00.000Z"));
    }

    #[test]
    fn twelve_am_is_midnight_and_twelve_pm_is_noon() {
        assert_eq!(parsed("resets 12am (UTC)", "2026-11-18T08:00:00Z").as_deref(), Some("2026-11-19T00:00:00.000Z"));
        assert_eq!(parsed("resets 12pm (UTC)", "2026-11-18T08:00:00Z").as_deref(), Some("2026-11-18T12:00:00.000Z"));
        assert_eq!(parsed("resets 12:30am (UTC)", "2026-11-18T08:00:00Z").as_deref(), Some("2026-11-19T00:30:00.000Z"));
    }

    #[test]
    fn a_time_that_has_passed_today_is_tomorrow_even_across_the_date_of_utc() {
        // 9:40am in Ho Chi Minh is 02:40 UTC; at 04:00 UTC (11:00 local) the next one is tomorrow
        assert_eq!(parsed("resets 9:40am (Asia/Ho_Chi_Minh)", "2026-11-18T04:00:00Z").as_deref(), Some("2026-11-19T02:40:00.000Z"));
        // 1am local is 18:00 UTC of the day before: at 20:00 UTC on the 18th it is 03:00 local of the 19th
        assert_eq!(parsed("resets 1am (Asia/Ho_Chi_Minh)", "2026-11-18T20:00:00Z").as_deref(), Some("2026-11-19T18:00:00.000Z"));
        // exactly now is not the next one
        assert_eq!(parsed("resets 11:00am (UTC)", "2026-11-18T11:00:00Z").as_deref(), Some("2026-11-19T11:00:00.000Z"));
    }

    #[test]
    fn the_zone_rules_apply_including_a_zone_with_daylight_saving() {
        // New York in January is UTC-5, in July UTC-4
        assert_eq!(parsed("resets 3pm (America/New_York)", "2026-01-15T12:00:00Z").as_deref(), Some("2026-01-15T20:00:00.000Z"));
        assert_eq!(parsed("resets 3pm (America/New_York)", "2026-07-15T12:00:00Z").as_deref(), Some("2026-07-15T19:00:00.000Z"));
        // 2:30am on the day the clocks go forward (2026-03-08) does not exist: the next day's is used
        assert_eq!(parsed("resets 2:30am (America/New_York)", "2026-03-08T04:00:00Z").as_deref(), Some("2026-03-09T06:30:00.000Z"));
    }

    #[test]
    fn a_24_hour_time_with_minutes_is_understood_too() {
        assert_eq!(parsed("resets 18:10 (Asia/Ho_Chi_Minh)", "2026-11-18T08:00:00Z").as_deref(), Some("2026-11-18T11:10:00.000Z"));
    }

    #[test]
    fn text_that_cannot_be_parsed_gives_nothing() {
        let now = "2026-11-18T08:00:00Z";
        for text in [
            "",
            "You've hit your limit",
            "resets soon (Asia/Ho_Chi_Minh)",
            "resets 6:10pm",                       // no zone
            "resets 6:10pm (Mars/Olympus_Mons)",   // an unknown zone
            "resets 25pm (UTC)",
            "resets 13pm (UTC)",
            "resets 0am (UTC)",
            "resets 7 (UTC)",                      // a bare number
            "resets 6:1pm (UTC)",                  // minutes need two digits
            "resets 18:61 (UTC)",
            "resets 24:00 (UTC)",
        ] {
            assert_eq!(parsed(text, now), None, "{text}");
        }
    }

    fn transcript(lines: &[&str]) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("drtasks-limit-{}-{nanos}.jsonl", std::process::id()));
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        path
    }

    #[test]
    fn the_transcript_gives_the_exact_end_of_the_latest_rate_limit_line() {
        let path = transcript(&[
            r#"{"type":"user","message":{"content":"hi"}}"#,
            r#"{"error":"rate_limit","quotaLimits":{"resetsAt":1794916800}}"#,
            r#"{"type":"assistant","message":{"content":"back"}}"#,
            r#"{"error":"rate_limit","quotaLimits":{"resetsAt":1794976800,"status":"rejected"}}"#,
            r#"{"type":"user","message":{"content":"again"}}"#,
        ]);
        let now = DateTime::from_timestamp(1794900000, 0).unwrap();
        assert_eq!(reset_from_transcript(&path.to_string_lossy(), now).map(iso).as_deref(), Some("2026-11-18T04:40:00.000Z"));
        // a moment that has passed is no end
        let later = DateTime::from_timestamp(1794980000, 0).unwrap();
        assert_eq!(reset_from_transcript(&path.to_string_lossy(), later), None);
        assert_eq!(reset_from_transcript("/nonexistent/transcript.jsonl", now), None);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_transcript_with_a_broken_line_and_no_quota_gives_nothing_and_never_fails() {
        let path = transcript(&["{not json rate_limit", r#"{"error":"rate_limit"}"#, r#"{"error":"rate_limit","quotaLimits":{}}"#]);
        assert_eq!(reset_from_transcript(&path.to_string_lossy(), at("2026-11-18T08:00:00Z")), None);
        let _ = std::fs::remove_file(path);
    }

    fn payload(error: &str, text: &str, transcript: Option<&str>) -> String {
        serde_json::json!({
            "session_id": "abc-123",
            "transcript_path": transcript,
            "cwd": "/x",
            "hook_event_name": "StopFailure",
            "error": error,
            "last_assistant_message": text,
        })
        .to_string()
    }

    #[test]
    fn only_rate_limit_is_reported_every_other_error_and_garbage_is_ignored() {
        let now = at("2026-11-18T08:00:00Z");
        let text = "You've hit your session limit · resets 6:10pm (Asia/Ho_Chi_Minh)";
        let r = decide(&payload("rate_limit", text, None), now).unwrap();
        assert_eq!(r, Report { session_key: "abc-123".into(), until: Some("2026-11-18T11:10:00.000Z".into()) });
        for other in ["authentication_failed", "billing_error", "server_error", "invalid_request", "unknown", "max_output_tokens", ""] {
            assert_eq!(decide(&payload(other, text, None), now), None, "{other}");
        }
        for garbage in ["", "   ", "not json", "{", "[]", "null", "42", "{\"error\":\"rate_limit\"}", "{\"error\":\"rate_limit\",\"session_id\":\"\"}", "\u{0}\u{1}"] {
            assert_eq!(decide(garbage, now), None, "{garbage:?}");
        }
    }

    #[test]
    fn a_limit_whose_end_is_not_found_is_still_reported_without_an_end() {
        let now = at("2026-11-18T08:00:00Z");
        let r = decide(&payload("rate_limit", "something else entirely", None), now).unwrap();
        assert_eq!(r, Report { session_key: "abc-123".into(), until: None });
    }

    #[test]
    fn the_transcript_wins_over_the_text() {
        let path = transcript(&[r#"{"error":"rate_limit","quotaLimits":{"resetsAt":1794976800}}"#]);
        let now = DateTime::from_timestamp(1794900000, 0).unwrap();
        let r = decide(&payload("rate_limit", "resets 1am (UTC)", Some(&path.to_string_lossy())), now).unwrap();
        assert_eq!(r.until.as_deref(), Some("2026-11-18T04:40:00.000Z"));
        // a transcript whose line is not written yet (an old end) falls back to the text
        let old = DateTime::from_timestamp(1794990000, 0).unwrap(); // after that resetsAt
        let r = decide(&payload("rate_limit", "resets 9:30pm (UTC)", Some(&path.to_string_lossy())), old).unwrap();
        assert_eq!(r.until.as_deref(), Some("2026-11-18T21:30:00.000Z"));
        let _ = std::fs::remove_file(path);
    }
}
