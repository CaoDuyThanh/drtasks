//! The data of the dashboard (`GET /ui/api/dashboard`): status counts, what needs attention, the
//! agents, the recent activity and the tokens of a range of days.
//!
//! Pure functions over what the database already computes (items with their computed status and
//! cost, sessions, the open `wait`/`hold` connections, the last history events). Nothing here reads
//! the database or the clock: the route passes `now` in, so every rule is tested without a server.
//!
//! Rules (decided in T-45): work items only (tasks and bugs, as the overview counts them); a
//! container is not counted. `cancelled` is left out of the status counts. Tokens are counted in
//! `billable` (output + fresh input + cache write) and `cache_read` is kept apart. A token count
//! that is unknown is never shown as 0: an item with an unknown count in the range is left out of the
//! sums and counted in `without_cost`.

use crate::db::RecentEvent;
use drtasks_types::{Segment, Session, Task, Tokens};
use serde_json::{json, Value};
use std::collections::HashSet;

/// The ranges the dashboard offers, in days.
pub const RANGES: [u32; 3] = [7, 30, 90];
/// How many history events the activity list shows.
pub const ACTIVITY_LEN: usize = 10;
/// How many items the top list shows.
pub const TOP_LEN: usize = 5;
/// The longest text of an activity event the dashboard sends (the full text is in the item).
const TEXT_LEN: usize = 200;

/// What the dashboard is built from. `tasks` are all items as the database returns them (with the
/// computed `blocked` and `stalled` statuses); `connected` are the sessions with an open `wait` or
/// `hold`; `activity` is already limited to the project and to `ACTIVITY_LEN`, newest first.
pub struct Input<'a> {
    /// The current time, ISO-8601 UTC (`2026-11-19T17:07:41.350Z`).
    pub now: &'a str,
    /// One of `RANGES`.
    pub days: u32,
    /// Only this project; `None` for all of them.
    pub project: Option<&'a str>,
    pub tasks: &'a [Task],
    pub sessions: &'a [Session],
    pub connected: &'a HashSet<String>,
    pub activity: &'a [RecentEvent],
}

/// The dashboard as JSON (the route's answer).
pub fn build(input: &Input) -> Value {
    let now_day = day_of(input.now).unwrap_or(0);
    let from_day = now_day - (input.days as i64 - 1);
    let items: Vec<&Task> = input
        .tasks
        .iter()
        .filter(|t| t.kind == "task" || t.kind == "bug")
        .filter(|t| input.project.map_or(true, |p| t.project == p))
        .collect();
    let title_of = |id: &str| -> String {
        items.iter().find(|t| t.id == id).map(|t| t.title.clone()).unwrap_or_default()
    };

    json!({
        "project": input.project,
        "days": input.days,
        "from": date_of(from_day),
        "to": date_of(now_day),
        "generated_at": input.now,
        "status_counts": status_counts(&items),
        "attention": attention(&items, input.now),
        "agents": agents(input, &items),
        "activity": activity(input.activity, &title_of),
        "tokens": tokens(&items, from_day, now_day, input.days),
    })
}

// ---------- status counts ----------

/// The six counted statuses, in board order. `stalled` (a working item whose holder does not answer)
/// is still in progress, `reviewing` (under review) counts with `in_review`, and `cancelled` is out.
const COUNTED: [&str; 6] = ["backlog", "todo", "blocked", "in_progress", "in_review", "done"];

fn status_counts(items: &[&Task]) -> Value {
    let mut counts = serde_json::Map::new();
    for s in COUNTED {
        counts.insert(s.to_string(), json!(0));
    }
    for t in items {
        let key = match t.status.as_str() {
            "stalled" => "in_progress",
            "reviewing" => "in_review",
            other => other,
        };
        if let Some(n) = counts.get_mut(key) {
            *n = json!(n.as_i64().unwrap_or(0) + 1);
        }
    }
    Value::Object(counts)
}

// ---------- needs attention ----------

fn attention(items: &[&Task], now: &str) -> Value {
    let mut reviews = Vec::new();
    let mut blocked = Vec::new();
    let mut stalled = Vec::new();
    let mut limited = Vec::new();
    for t in items {
        let waiting = t.waiting.as_ref();
        match t.status.as_str() {
            "in_review" => reviews.push(json!({
                "id": t.id,
                "title": t.title,
                "reason": waiting.map(|w| w.reason.as_str()),
                "role": waiting.map(|w| w.role.as_str()).or(t.reviewer_role.as_deref()),
                "since": t.updated_at,
                // when it entered review is not kept apart: the last change of the item is the age
                "age_secs": age_secs(now, &t.updated_at),
            })),
            "blocked" => blocked.push(json!({
                "id": t.id,
                "title": t.title,
                "blocked_by": t.blocked_by,
            })),
            "stalled" => stalled.push(json!({
                "id": t.id,
                "title": t.title,
                "holder": t.holder,
                "holder_seen_at": t.holder_seen_at,
                "age_secs": t.holder_seen_at.as_deref().and_then(|s| age_secs(now, s)),
            })),
            _ => {}
        }
        // an item waiting on a limited agent, or a working item paused by its holder's limit
        let limited_wait = waiting.filter(|w| w.reason == "limited" || w.reason == "pinned_limited");
        if limited_wait.is_some() || t.paused_until.is_some() {
            limited.push(json!({
                "id": t.id,
                "title": t.title,
                "reason": limited_wait.map_or("paused", |w| w.reason.as_str()),
                "agent": limited_wait.and_then(|w| w.agent.clone()).or_else(|| t.holder.clone()),
                "until": limited_wait.and_then(|w| w.first_reset.clone()).or_else(|| t.paused_until.clone()),
            }));
        }
    }
    reviews.sort_by_key(|v| std::cmp::Reverse(v["age_secs"].as_i64().unwrap_or(-1)));
    json!({
        "reviews_waiting": reviews,
        "blocked": blocked,
        "stalled": stalled,
        "limited": limited,
    })
}

// ---------- agents ----------

/// The state of an agent, the first that applies: `limited` (its usage limit has not passed),
/// `stalled` (it holds an item whose ping was not answered), `busy` (it holds an item),
/// `listening` (an open `wait` or `hold`), `offline` (none of these).
fn agents(input: &Input, items: &[&Task]) -> Value {
    let mut out: Vec<Value> = Vec::new();
    for s in input.sessions.iter().filter(|s| input.project.map_or(true, |p| s.project == p)) {
        let connected = |s: &Session| crate::waiting::shows_open(s.codex_thread.is_some(), s.codex_reachable, input.connected.contains(&s.id));
        let holds: Vec<&&Task> = items
            .iter()
            .filter(|t| {
                (t.holder_id.as_deref() == Some(s.id.as_str()) && matches!(t.status.as_str(), "in_progress" | "stalled"))
                    || (t.reviewer_id.as_deref() == Some(s.id.as_str()) && t.status == "reviewing")
            })
            .collect();
        let state = if s.limited_until.is_some() {
            "limited"
        } else if holds.iter().any(|t| t.status == "stalled") {
            "stalled"
        } else if !holds.is_empty() {
            "busy"
        } else if connected(s) {
            "listening"
        } else {
            "offline"
        };
        out.push(json!({
            "id": s.id,
            "name": s.name,
            "display_name": if s.display_name.is_empty() { s.name.as_str() } else { s.display_name.as_str() },
            "role": s.role,
            "project": s.project,
            "state": state,
            "connected": connected(s),
            "limited_until": s.limited_until,
            "holds": holds.iter().map(|t| json!({ "id": t.id, "title": t.title, "status": t.status })).collect::<Vec<_>>(),
            // the provider logo of the row: the account's provider, else Codex for a Codex thread (T-104)
            "account_provider": s.account_provider,
            "codex": s.codex_thread.is_some(),
            "model": s.model,
        }));
    }
    Value::Array(out)
}

// ---------- activity ----------

fn activity(events: &[RecentEvent], title_of: &dyn Fn(&str) -> String) -> Value {
    Value::Array(
        events
            .iter()
            .take(ACTIVITY_LEN)
            .map(|e| {
                let text: String = e.text.as_deref().unwrap_or("").chars().take(TEXT_LEN).collect();
                json!({
                    "at": e.at,
                    "task": e.task,
                    "title": title_of(&e.task),
                    "kind": e.kind,
                    "session": e.session,
                    "session_id": e.session_id,
                    "text": if text.is_empty() { Value::Null } else { json!(text) },
                })
            })
            .collect(),
    )
}

// ---------- tokens ----------

/// Four counts of one kind of tokens, summed. Every count is known (never `None` here: an unknown
/// item is left out before it gets here).
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Sum {
    pub output: i64,
    pub input: i64,
    pub cache_write: i64,
    pub cache_read: i64,
}

impl Sum {
    fn add(&mut self, t: &Tokens) {
        self.output += t.output.unwrap_or(0);
        self.input += t.input.unwrap_or(0);
        self.cache_write += t.cache_write.unwrap_or(0);
        self.cache_read += t.cache_read.unwrap_or(0);
    }

    /// The tokens that are billed as new: output, fresh input and cache writes.
    pub fn billable(&self) -> i64 {
        self.output + self.input + self.cache_write
    }

    fn json(&self) -> Value {
        json!({
            "output": self.output,
            "input": self.input,
            "cache_write": self.cache_write,
            "cache_read": self.cache_read,
            "billable": self.billable(),
        })
    }
}

fn known(t: &Tokens) -> bool {
    t.output.is_some() && t.input.is_some() && t.cache_write.is_some() && t.cache_read.is_some()
}

/// The day of a segment: the day its counts last changed (its end, or the last change while open).
fn segment_day(s: &Segment) -> Option<i64> {
    day_of(s.ended_at.as_deref().or(s.last_changed_at.as_deref()).unwrap_or(&s.started_at))
}

fn tokens(items: &[&Task], from_day: i64, now_day: i64, days: u32) -> Value {
    let mut work = Sum::default();
    let mut review = Sum::default();
    let mut without_cost = 0_i64;
    let mut per_day_work = vec![Sum::default(); days as usize];
    let mut per_day_review = vec![Sum::default(); days as usize];
    let mut ranked: Vec<(i64, Value)> = Vec::new();

    for t in items {
        let Some(cost) = t.cost.as_ref() else { continue };
        let in_range: Vec<(&Segment, i64)> = cost
            .segments
            .iter()
            .filter_map(|s| segment_day(s).map(|d| (s, d)))
            .filter(|(_, d)| *d >= from_day && *d <= now_day)
            .collect();
        if in_range.is_empty() {
            continue;
        }
        if in_range.iter().any(|(s, _)| !known(&s.tokens)) {
            without_cost += 1; // left out, never counted as 0
            continue;
        }
        let (mut item_work, mut item_review) = (Sum::default(), Sum::default());
        for (s, day) in &in_range {
            let index = (*day - from_day) as usize;
            if s.kind == "review" {
                review.add(&s.tokens);
                item_review.add(&s.tokens);
                per_day_review[index].add(&s.tokens);
            } else {
                work.add(&s.tokens);
                item_work.add(&s.tokens);
                per_day_work[index].add(&s.tokens);
            }
        }
        let total = item_work.billable() + item_review.billable();
        ranked.push((
            total,
            json!({
                "id": t.id,
                "title": t.title,
                "work": item_work.json(),
                "review": item_review.json(),
                "billable": total,
            }),
        ));
    }

    // the top items: the most billable tokens in the range, ties by id
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1["id"].as_str().cmp(&b.1["id"].as_str())));
    let top: Vec<Value> = ranked.into_iter().take(TOP_LEN).map(|(_, v)| v).collect();

    // completed tasks per day, and the average of the billable tokens of those with a known cost
    let mut series = Vec::with_capacity(days as usize);
    let mut completed_total = 0_i64;
    for index in 0..days as usize {
        let day = from_day + index as i64;
        let done: Vec<&&Task> = items
            .iter()
            .filter(|t| t.status == "done" && t.finished_at.as_deref().and_then(day_of) == Some(day))
            .collect();
        completed_total += done.len() as i64;
        let costs: Vec<i64> = done
            .iter()
            .filter_map(|t| t.cost.as_ref())
            .filter(|c| !c.partial && known(&c.total))
            .map(|c| c.total.output.unwrap_or(0) + c.total.input.unwrap_or(0) + c.total.cache_write.unwrap_or(0))
            .collect();
        let average = if costs.is_empty() {
            Value::Null
        } else {
            let n = costs.len() as i64;
            json!((costs.iter().sum::<i64>() + n / 2) / n)
        };
        series.push(json!({
            "date": date_of(day),
            "work": per_day_work[index].json(),
            "review": per_day_review[index].json(),
            "completed": done.len(),
            "avg_billable_per_completed": average,
        }));
    }

    json!({
        "totals": {
            "work": work.json(),
            "review": review.json(),
            "total": Sum {
                output: work.output + review.output,
                input: work.input + review.input,
                cache_write: work.cache_write + review.cache_write,
                cache_read: work.cache_read + review.cache_read,
            }.json(),
            "completed": completed_total,
        },
        "without_cost": without_cost,
        "top": top,
        "series": series,
    })
}

// ---------- dates ----------

/// The day number of an ISO date (`YYYY-MM-DD...`): days since 1970-01-01, proleptic Gregorian.
pub fn day_of(iso: &str) -> Option<i64> {
    let b = iso.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let y: i64 = iso.get(0..4)?.parse().ok()?;
    let m: i64 = iso.get(5..7)?.parse().ok()?;
    let d: i64 = iso.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12; // March is 0
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// The ISO date (`YYYY-MM-DD`) of a day number (see `day_of`).
pub fn date_of(day: i64) -> String {
    let z = day + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}

/// Whole seconds from an ISO time to `now` (never negative), `None` if either does not parse.
fn age_secs(now: &str, since: &str) -> Option<i64> {
    Some((epoch_secs(now)? - epoch_secs(since)?).max(0))
}

pub(crate) fn epoch_secs(iso: &str) -> Option<i64> {
    let day = day_of(iso)?;
    let h: i64 = iso.get(11..13)?.parse().ok()?;
    let m: i64 = iso.get(14..16)?.parse().ok()?;
    let s: i64 = iso.get(17..19)?.parse().ok()?;
    Some(day * 86_400 + h * 3600 + m * 60 + s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_round_trip_and_the_epoch_is_day_zero() {
        assert_eq!(day_of("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(day_of("2000-03-01"), Some(11_017));
        for iso in ["2024-02-29", "2026-11-19", "1999-12-31", "2100-03-01", "1600-02-29"] {
            assert_eq!(date_of(day_of(iso).unwrap()), iso, "{iso}");
        }
        // a range back from today crosses the month and year boundary
        let now = day_of("2027-01-02").unwrap();
        assert_eq!(date_of(now - 6), "2026-12-27");
        assert_eq!(day_of("2026-13-01"), None);
        assert_eq!(day_of("not a date"), None);
    }

    #[test]
    fn ages_are_whole_seconds_and_never_negative() {
        assert_eq!(age_secs("2026-11-19T10:00:30.000Z", "2026-11-19T10:00:00.000Z"), Some(30));
        assert_eq!(age_secs("2026-11-19T10:00:00.000Z", "2026-11-19T10:05:00.000Z"), Some(0));
        assert_eq!(age_secs("2026-11-19T10:00:00.000Z", "garbage"), None);
    }

    #[test]
    fn an_unknown_count_is_not_a_known_one() {
        let full = Tokens { output: Some(1), input: Some(2), cache_write: Some(3), cache_read: Some(4) };
        assert!(known(&full));
        assert!(!known(&Tokens { output: None, ..full.clone() }));
        assert!(!known(&Tokens { cache_read: None, ..full }));
    }

    #[test]
    fn billable_is_output_fresh_input_and_cache_writes_only() {
        let s = Sum { output: 10, input: 20, cache_write: 30, cache_read: 1000 };
        assert_eq!(s.billable(), 60);
    }
}
