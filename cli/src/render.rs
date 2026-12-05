//! Text output of the CLI. Every command ends with a `next:` line (see `next`).

use drtasks_types::{Attachment, SearchResult, Task, TaskEvent, Tokens};
use serde_json::Value;

/// The final line of every command: what the agent must run (or do) next.
pub fn next(line: &str) -> String {
    format!("next: {line}")
}

fn points(p: Option<f64>) -> String {
    match p {
        Some(p) => format!("{p}"),
        None => "none".to_string(),
    }
}

/// The task as the agent sees it when a task is delivered. Description and acceptance are verbatim.
pub fn task_block(t: &Task) -> String {
    // containers have no role: show their kind instead
    let who = if t.assignee_role.is_empty() { &t.kind } else { &t.assignee_role };
    let mut output = format!(
        "TASK {} ({}, {}): {}\npoints: {}\ndescription:\n{}\nacceptance:\n{}",
        t.id,
        who,
        t.project,
        t.title,
        points(t.points),
        t.description,
        t.acceptance
    );
    if let Some(rating) = t.rating {
        output.push_str(&format!("\nrating: {}/10", rating_text(rating)));
        if let Some(count) = t.rating_count {
            output.push_str(&format!(" (based on {count} rated tasks and bugs)"));
        }
        if let Some(comment) = t.rating_comment.as_deref() {
            output.push_str(&format!("\nrating comment: {comment}"));
        }
    }
    output
}

fn rating_text(rating: f64) -> String {
    if rating.fract() == 0.0 { format!("{rating:.0}") } else { format!("{rating:.1}") }
}

/// `3`, `2.5`: points without a trailing `.0`.
fn num(v: f64) -> String {
    format!("{v}")
}

/// Percentage of done points, 0 when there are no points at all.
pub fn percent(done: f64, total: f64) -> u32 {
    if total <= 0.0 {
        return 0;
    }
    ((done / total * 100.0).round() as i64).clamp(0, 100) as u32
}

/// The POINTS cell: `done/total pts` for a container, the own points (or `-`) for a work item.
pub fn points_cell(t: &Task) -> String {
    match &t.progress {
        Some(p) => format!("{}/{} pts", num(p.done_points), num(p.total_points)),
        None => t.points.map(num).unwrap_or_else(|| "-".to_string()),
    }
}

/// `progress:` line of a container: done of total points, the percentage, items without points.
fn progress_line(t: &Task) -> Option<String> {
    let p = t.progress.as_ref()?;
    let mut line = format!(
        "progress: {}/{} points done ({}%)",
        num(p.done_points),
        num(p.total_points),
        percent(p.done_points, p.total_points)
    );
    if p.unpointed > 0 {
        let noun = if p.unpointed == 1 { "item" } else { "items" };
        line.push_str(&format!("; {} {noun} without points", p.unpointed));
    }
    Some(line)
}

/// Lines for `show` on a container: a count per status, then one row per direct child.
fn children_summary(children: &[Task]) -> Vec<String> {
    let mut counts = Vec::new();
    for status in ["done", "in_review", "reviewing", "in_progress", "stalled", "todo", "cancelled"] {
        let n = children.iter().filter(|c| c.status == status).count();
        if n > 0 {
            counts.push(format!("{n} {status}"));
        }
    }
    let mut lines = vec![format!("children summary: {} ({})", children.len(), counts.join(", "))];
    for c in children {
        lines.push(format!(
            "  {:<6} {:<8} {:<22} {:<12} {}",
            c.id,
            c.kind,
            c.status,
            if c.progress.is_some() || c.points.is_some() {
                let cell = points_cell(c);
                if c.progress.is_some() { cell } else { format!("{cell} pts") }
            } else {
                "-".to_string()
            },
            c.title
        ));
    }
    lines
}

/// The TAGS cell: the tags joined by commas, or a dash.
fn tags_cell(t: &Task) -> String {
    if t.tags.is_empty() {
        "-".to_string()
    } else {
        t.tags.join(",")
    }
}

/// ` #ui #backend` appended to a tree row, nothing when there are no tags.
fn tags_suffix(t: &Task) -> String {
    t.tags.iter().map(|g| format!(" #{g}")).collect::<String>()
}

/// Seconds since 1970-01-01 of an ISO timestamp like `2026-11-17T09:35:17.505Z` (UTC).
fn epoch_secs(ts: &str) -> Option<i64> {
    let (date, time) = ts.split_once('T')?;
    let mut d = date.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let mut t = time.trim_end_matches('Z').split(':');
    let hour = t.next()?.parse::<i64>().ok()?;
    let min = t.next()?.parse::<i64>().ok()?;
    let sec = t.next()?.split('.').next()?.parse::<i64>().ok()?;
    // days since the epoch for a civil date (proleptic Gregorian calendar)
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + hour * 3600 + min * 60 + sec)
}

/// The current time as seconds since 1970-01-01.
pub fn now_epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// How long before `now` a timestamp was: `5s ago`, `3m ago`, `2h ago`, `4d ago`.
pub fn ago(ts: &str, now: i64) -> Option<String> {
    let d = (now - epoch_secs(ts)?).max(0);
    Some(if d < 60 {
        format!("{d}s ago")
    } else if d < 3600 {
        format!("{}m ago", d / 60)
    } else if d < 86400 {
        format!("{}h ago", d / 3600)
    } else {
        format!("{}d ago", d / 86400)
    })
}

/// `2026-11-18 11:10 UTC` of an ISO timestamp (the CLI prints UTC; the web UI shows local time).
pub fn utc_text(iso: &str) -> String {
    if iso.len() >= 16 && iso.is_char_boundary(10) && iso.is_char_boundary(16) {
        format!("{} {} UTC", &iso[..10], &iso[11..16])
    } else {
        iso.to_string()
    }
}

/// The short time of the same, `11:10 UTC`.
fn short_utc(iso: &str) -> String {
    if iso.len() >= 16 && iso.is_char_boundary(11) && iso.is_char_boundary(16) {
        format!("{} UTC", &iso[11..16])
    } else {
        iso.to_string()
    }
}

/// Why an item sits in its queue although nobody works on it, or that it is paused: the computed
/// `waiting` reason and `paused_until` of the server, as one sentence (the line of `show`).
pub fn limit_sentence(t: &Task) -> Option<String> {
    if let Some(until) = &t.paused_until {
        return Some(format!("paused by limit until {}", utc_text(until)));
    }
    let w = t.waiting.as_ref()?;
    let agent = w.agent.as_deref().unwrap_or("?");
    Some(match w.reason.as_str() {
        "limited" => format!(
            "waiting: every {} session is limited, first reset {}",
            w.role,
            w.first_reset.as_deref().map(utc_text).unwrap_or_else(|| "unknown".into())
        ),
        "not_listening" => format!("waiting: no {} session is listening", w.role),
        "pinned_limited" => format!(
            "waiting: pinned to {agent}, which is limited until {}{}",
            w.first_reset.as_deref().map(utc_text).unwrap_or_else(|| "unknown".into()),
            w.pin_drops_at.as_deref().map(|d| format!("; the pin is dropped at {}", utc_text(d))).unwrap_or_default()
        ),
        "pinned_not_listening" => format!("waiting: pinned to {agent}, which is not listening"),
        "no_reviewer_connected" => format!("waiting: no reviewer of role {} is connected", w.role),
        "all_reviewers_busy" => format!("waiting: all reviewers of role {} are busy", w.role),
        "pinned_not_connected" => format!("waiting: pinned agent {agent} is not connected"),
        "pinned_busy" => format!("waiting: pinned agent {agent} is busy"),
        "only_implementer" => format!("waiting: only reviewer is the implementer ({agent})"),
        other => format!("waiting: {other}"),
    })
}

/// The STATUS cell of `list`. `waiting` marks a todo task whose pinned agent is not listening, so
/// the cell says who it is waiting for.
pub fn status_cell(t: &Task, waiting: bool) -> String {
    if t.blocked {
        return format!("{} (blocked: needs an answer)", t.status);
    }
    if t.status == "stalled" {
        // a silent holder: say when it was last heard from
        if let Some(seen) = t.holder_seen_at.as_deref().and_then(|ts| ago(ts, now_epoch())) {
            return format!("stalled (seen {seen})");
        }
    }
    if let Some(until) = &t.paused_until {
        return format!("{} (paused until {})", t.status, short_utc(until));
    }
    if let Some(w) = &t.waiting {
        match w.reason.as_str() {
            "limited" | "pinned_limited" => {
                if let Some(reset) = &w.first_reset {
                    return format!("{} (limited until {})", t.status, short_utc(reset));
                }
            }
            "no_reviewer_connected" => return format!("{} (no reviewer connected)", t.status),
            "all_reviewers_busy" => return format!("{} (reviewers busy)", t.status),
            "pinned_not_connected" => return format!("{} (waiting for {}, not connected)", t.status, w.agent.as_deref().unwrap_or("?")),
            "pinned_busy" => return format!("{} (waiting for {}, busy)", t.status, w.agent.as_deref().unwrap_or("?")),
            "only_implementer" => return format!("{} (only the implementer)", t.status),
            _ => {}
        }
    }
    match (&t.agent, waiting) {
        (Some(agent), true) => format!("{} (waiting for {agent})", t.status),
        _ => t.status.clone(),
    }
}

/// Width of the STATUS column: at least 22, wider when a cell needs it, so the other columns
/// stay aligned.
pub fn status_width(cells: &[String]) -> usize {
    cells.iter().map(|c| c.chars().count()).max().unwrap_or(0).max(22)
}

/// The header line of `list` for a STATUS column of `status_width`.
pub fn list_header(status_width: usize) -> String {
    format!(
        "{:<6} {:<8} {:<status_width$} {:<12} {:<8} {:<10} {:<10} {:<12} {:<8} {:<10} {:<5} {:<18} TITLE",
        "ID", "KIND", "STATUS", "POINTS", "RATING", "ROLE", "OWNER", "PROJECT", "HOLDER", "AGENT", "PRIO", "TAGS"
    )
}

/// The owner of an item: `owner: lead`, or `owner: lead (from T-3)` when it is inherited from the
/// ancestor T-3; `owner: -` when the item and its ancestors have none.
pub fn owner_line(t: &Task) -> String {
    match (t.owner_role.as_deref(), t.owner_from.as_deref()) {
        (Some(role), Some(from)) => format!("owner: {role} (from {from})"),
        (Some(role), None) => format!("owner: {role}"),
        (None, _) => "owner: -".to_string(),
    }
}

/// A review as the reviewer sees it when it is delivered: the task, where it was implemented and
/// what the implementer reported.
pub fn review_block(t: &Task, feedback: &str) -> String {
    let mut out = task_block(t).replacen("TASK ", "REVIEW ", 1);
    if t.blocked {
        // the implementer stopped on a question: it is not finished work and it is not a review round
        out.push_str(
            "\nBLOCKED, NEEDS AN ANSWER: the implementer stopped on a question and did not finish the work. \
             Answer the question (its text is the implementer feedback below); do not review it as finished work.",
        );
    }
    out.push_str(&format!(
        "\nimplemented by: {} on branch {} in {}\nimplementer feedback:\n{}",
        t.worker.as_deref().unwrap_or("(unknown)"),
        t.branch.as_deref().unwrap_or("(unknown)"),
        t.folder.as_deref().unwrap_or("(unknown)"),
        if feedback.is_empty() { "(none)" } else { feedback }
    ));
    out
}

/// One line per task for `list`, padded for a STATUS column of `status_width`.
pub fn task_row_with(t: &Task, waiting: bool, status_width: usize) -> String {
    let status = status_cell(t, waiting);
    format!(
        "{:<6} {:<8} {:<status_width$} {:<12} {:<8} {:<10} {:<10} {:<12} {:<8} {:<10} {:<5} {:<18} {}",
        t.id,
        t.kind,
        status,
        points_cell(t),
        t.rating.map(rating_text).unwrap_or_else(|| "-".to_string()),
        if t.assignee_role.is_empty() { "-" } else { &t.assignee_role },
        t.owner_role.as_deref().unwrap_or("-"),
        t.project,
        t.holder.as_deref().unwrap_or("-"),
        t.agent.as_deref().unwrap_or("-"),
        t.priority,
        tags_cell(t),
        t.title
    )
}

/// `512 B`, `1.5 KiB`, `10.0 MiB`: a size in bytes for people.
pub fn human_size(bytes: i64) -> String {
    let b = bytes.max(0) as f64;
    if b < 1024.0 {
        format!("{} B", bytes.max(0))
    } else if b < 1024.0 * 1024.0 {
        format!("{:.1} KiB", b / 1024.0)
    } else if b < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} MiB", b / (1024.0 * 1024.0))
    } else {
        format!("{:.1} GiB", b / (1024.0 * 1024.0 * 1024.0))
    }
}

/// Percent-encode a name for the destination of a markdown link (`attachment:<name>`): everything
/// but the unreserved characters, so a space or a bracket cannot end the link early.
pub fn md_name(name: &str) -> String {
    let mut out = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The markdown to refer to an attachment: an image to show inline, a link for any other file.
pub fn attachment_markdown(a: &Attachment) -> String {
    let dest = format!("attachment:{}", md_name(&a.name));
    if a.kind == "image" {
        let stem = a.name.rsplit_once('.').map_or(a.name.as_str(), |(s, _)| s);
        let alt: String = stem.chars().filter(|c| !matches!(c, '[' | ']' | '\\')).collect();
        format!("![{alt}]({dest})")
    } else {
        let text: String = a.name.chars().filter(|c| !matches!(c, '[' | ']' | '\\')).collect();
        format!("[{text}]({dest})")
    }
}

/// The `attachments:` line of `show`: `-` or `name (kind, size), ...`.
fn attachments_line(t: &Task) -> String {
    if t.attachments.is_empty() {
        return "-".to_string();
    }
    t.attachments
        .iter()
        .map(|a| format!("{} ({}, {})", a.name, a.kind, human_size(a.size)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The lines of `drtasks attachments <id>`: one per file with its name, kind, type, size, who,
/// when, and the address it is downloaded from.
pub fn attachment_lines(list: &[Attachment], base_url: &str) -> Vec<String> {
    let width = list.iter().map(|a| a.name.chars().count()).max().unwrap_or(0);
    list.iter()
        .map(|a| {
            format!(
                "  {:<width$}  {:<5}  {:<24}  {:>9}  {:<10}  {}  {}/ui/files/{}",
                a.name,
                a.kind,
                a.mime,
                human_size(a.size),
                a.by.as_deref().unwrap_or("the person"),
                a.created_at,
                base_url.trim_end_matches('/'),
                a.id,
                width = width
            )
        })
        .collect()
}

/// `512`, `1.2K`, `340.5K`, `1.2M`, `368.0M`, `1.4B`: a token count for people. Under 1,000 the exact
/// number; then one decimal and the unit K (thousand), M (million) or B (billion). Whole integer
/// arithmetic (half up), so a count that rounds up to 1000 of a unit moves to the next unit:
/// 999,960 is `1.0M`, not `1000.0K`. The web UI follows the same rule and the same table of cases
/// (`ui/src/lib/tokenCases.json`).
pub fn human_tokens(n: i64) -> String {
    let n = n.max(0) as i128;
    if n < 1000 {
        return n.to_string();
    }
    for (unit, name) in [(1_000_i128, "K"), (1_000_000, "M"), (1_000_000_000, "B")] {
        let tenths = (n * 10 + unit / 2) / unit; // the count in tenths of this unit, half up
        if tenths < 10_000 || name == "B" {
            return format!("{}.{}{name}", tenths / 10, tenths % 10);
        }
    }
    unreachable!("the last unit always returns")
}

fn token_part(v: Option<i64>, what: &str) -> String {
    match v {
        Some(n) => format!("{} {what}", human_tokens(n)),
        None => format!("n/a {what}"),
    }
}

/// The four kinds in a row, `n/a` for the ones that are unknown (never 0 for them).
fn tokens_text(t: &Tokens) -> String {
    [
        token_part(t.output, "out"),
        token_part(t.input, "in"),
        token_part(t.cache_write, "cache write"),
        token_part(t.cache_read, "cache read"),
    ]
    .join(", ")
}

fn any_known(t: &Tokens) -> bool {
    t.output.is_some() || t.input.is_some() || t.cache_write.is_some() || t.cache_read.is_some()
}

/// The `cost:` line of `show` and, for a work item, one line per segment. Only token counts (four
/// kinds, kept apart); a total that includes an unknown segment is `at least`, and what is unknown
/// is `n/a`, never 0. Empty for a server that sends no cost.
pub fn cost_block(t: &Task) -> String {
    let Some(c) = &t.cost else { return String::new() };
    let known = any_known(&c.total);
    let unknown = if c.unknown_segments > 0 {
        format!("n/a for {} segment{}", c.unknown_segments, if c.unknown_segments == 1 { "" } else { "s" })
    } else {
        String::new()
    };
    let mut line = String::from("\ncost: ");
    if !known {
        if c.segments.is_empty() && !c.partial {
            line.push_str("n/a (not picked yet)");
        } else if c.segments.is_empty() {
            line.push_str("n/a (picked before the cost was counted)");
        } else {
            line.push_str(&format!("n/a (no counts for {} segment{})", c.unknown_segments.max(1), if c.unknown_segments == 1 { "" } else { "s" }));
        }
    } else {
        if c.partial {
            line.push_str("at least ");
        }
        let has = |kind: &str| c.segments.iter().any(|s| s.kind == kind);
        let mut parts = Vec::new();
        if any_known(&c.work) || has("work") {
            parts.push(format!("work {}", if any_known(&c.work) { tokens_text(&c.work) } else { "n/a".into() }));
        }
        if any_known(&c.review) || has("review") {
            parts.push(format!("review {}", if any_known(&c.review) { tokens_text(&c.review) } else { "n/a".into() }));
        }
        // what is unknown, said per pick: segments without counts, and picks that have no segment at
        // all (picked before the cost was counted), work and review apart
        if !unknown.is_empty() {
            parts.push(unknown);
        }
        for (n, what) in [(c.uncounted_work, "work"), (c.uncounted_review, "review")] {
            if n == 1 {
                parts.push(format!("n/a for the {what} picked before the cost was counted"));
            } else if n > 1 {
                parts.push(format!("n/a for the {n} {what} picks made before the cost was counted"));
            }
        }
        if parts.len() == usize::from(any_known(&c.work) || has("work")) + usize::from(any_known(&c.review) || has("review")) && c.partial {
            // an older server that says "partial" without saying why
            parts.push("n/a for items picked before the cost was counted".to_string());
        }
        line.push_str(&parts.join("; "));
    }
    for s in &c.segments {
        line.push_str(&format!(
            "\n  segment {} round {} by {} ({}, {}): {}{}",
            s.kind,
            s.round,
            s.session,
            s.state,
            s.end_reason.as_deref().unwrap_or("open"),
            if any_known(&s.tokens) { tokens_text(&s.tokens) } else { "n/a".to_string() },
            s.model.as_deref().map(|m| format!(" [{m}]")).unwrap_or_default()
        ));
    }
    line
}

/// `45s`, `2m 5s`, `1h 3m`, `2d 4h`: a duration in whole seconds, two units at most.
pub fn duration(secs: i64) -> String {
    let s = secs.max(0);
    let (d, h, m, sec) = (s / 86400, s % 86400 / 3600, s % 3600 / 60, s % 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else if m > 0 {
        format!("{m}m {sec}s")
    } else {
        format!("{sec}s")
    }
}

/// The timing lines of `show`: for a work item when it was first picked, when it finished, how
/// long it waited and how often a review sent it back; for a container the span of its work items.
fn timing_lines(t: &Task) -> String {
    // a cancelled item says when and why; a multi-line reason is indented under its first line
    let cancelled = match (&t.cancelled_at, &t.cancel_reason) {
        (Some(at), Some(reason)) => {
            let mut lines = reason.lines();
            let mut s = format!("\ncancelled: {at}\ncancel reason: {}", lines.next().unwrap_or(""));
            for l in lines {
                s.push_str(&format!("\n  {l}"));
            }
            s
        }
        (Some(at), None) => format!("\ncancelled: {at}"),
        _ => String::new(),
    };
    if let Some(span) = &t.span {
        return cancelled
            + &match (&span.start, &span.end) {
                (None, _) => "\nspan: not started".to_string(),
                (Some(start), Some(end)) => format!("\nspan: start {start} to {end}"),
                (Some(start), None) => format!("\nspan: start {start}, still open (runs to now)"),
            };
    }
    if t.assignee_role.is_empty() {
        return cancelled; // an older server that sends no timing
    }
    cancelled
        + &format!(
        "\nfirst started: {}\nfinished: {}\nwaited: {}\nreview rounds: {}",
        t.first_started_at.as_deref().unwrap_or("-"),
        t.finished_at.as_deref().unwrap_or("-"),
        match t.wait_seconds {
            Some(w) => format!("{} ({w} s){}", duration(w), if t.first_started_at.is_none() { ", still waiting" } else { "" }),
            None => "-".to_string(),
        },
        t.review_rounds
    )
}

/// The fields an `edited` event changed, in the order of the event (empty for any other event or a
/// text that is not the expected JSON).
pub fn edited_fields(e: &TaskEvent) -> Vec<String> {
    if e.kind != "edited" {
        return Vec::new();
    }
    let Some(v) = e.text.as_deref().and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok()) else {
        return Vec::new();
    };
    let Some(map) = v.as_object() else { return Vec::new() };
    let mut fields: Vec<String> = map.keys().cloned().collect();
    let order = ["title", "description", "acceptance", "points", "role", "reviewer_role", "priority", "kind", "parent"];
    fields.sort_by_key(|f| order.iter().position(|o| o == f).unwrap_or(order.len()));
    fields
}

/// One value of an `edited` event for the history: `none` for null, a text in quotes cut to its
/// first line (and 60 characters) with the number of lines it has.
fn edited_value(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Null => "none".to_string(),
        serde_json::Value::String(s) => {
            let first = s.lines().next().unwrap_or("");
            let cut: String = first.chars().take(60).collect();
            let more = if first.chars().count() > 60 || s.lines().count() > 1 {
                format!("... ({} chars, {} lines)", s.chars().count(), s.lines().count())
            } else {
                String::new()
            };
            format!("\"{cut}{more}\"")
        }
        other => other.to_string(),
    }
}

/// The lines under an `edited` event of the history: the field, its old value and its new one.
fn edited_lines(e: &TaskEvent) -> Vec<String> {
    let Some(v) = e.text.as_deref().and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok()) else {
        return Vec::new();
    };
    edited_fields(e)
        .into_iter()
        .map(|f| format!("      {f}: {} -> {}", edited_value(&v[&f]["old"]), edited_value(&v[&f]["new"])))
        .collect()
}

/// A task with its state and history for `show`.
pub fn task_detail(
    t: &Task,
    events: &[TaskEvent],
    children: &[String],
    child_tasks: &[Task],
    dependencies: &[(String, String)],
    dependents: &[String],
) -> String {
    let mut out = task_block(t);
    // when the session that holds the item was last heard from
    let mut seen = match t.holder_seen_at.as_deref() {
        Some(ts) => format!(
            "\nholder seen at: {ts}\nholder last seen: {}",
            ago(ts, now_epoch()).unwrap_or_else(|| "unknown".to_string())
        ),
        None => String::new(),
    };
    // whether the person confirmed branch and folder, for an item somebody is working on
    if matches!(t.status.as_str(), "in_progress" | "reviewing" | "stalled") {
        let delivery = if t.confirmed { "started" } else if t.received_at.is_some() { "received, waiting for your confirmation" } else { "queued in the thread, not received yet" };
        seen.push_str(&format!("\ndelivery: {delivery}"));
    }
    // the last note of `drtasks progress`, and when
    if let Some(p) = &t.last_progress {
        seen.push_str(&format!(
            "\nlast progress: {} ({}): {}",
            p.at,
            ago(&p.at, now_epoch()).unwrap_or_else(|| "unknown".to_string()),
            p.note
        ));
    }
    // the review routing and the item this one was found in
    let reviewer_role = match t.reviewer_role.as_deref() {
        Some(role) if t.reviewer_defaulted => format!("{role} (default: owner)"),
        Some(role) => role.to_string(),
        None => "-".to_string(),
    };
    let mut reviewing = format!(
        "\n{}\ncreated by: {}\nreviewer role: {}\nreviewer agent: {}\nreviewer: {}\nfound in: {}\nissue: {}\nattachments: {}",
        owner_line(t),
        t.created_by.as_deref().unwrap_or("-"),
        reviewer_role,
        t.reviewer_agent.as_deref().unwrap_or("-"),
        t.reviewer.as_deref().unwrap_or("-"),
        t.found_in.as_deref().unwrap_or("-"),
        match (t.issue_label.as_deref(), t.issue.as_deref()) {
            (Some(label), Some(url)) => format!("{label} ({url})"),
            (None, Some(url)) => url.to_string(), // an older server that sends no label
            _ => "-".to_string(),
        },
        attachments_line(t)
    );
    if let (Some(b), Some(f)) = (&t.review_branch, &t.review_folder) {
        reviewing.push_str(&format!("\nreview on: branch {b}, folder {f}"));
    }
    // dependencies with their statuses, what blocks the item, and who waits for it
    let mut deps = format!(
        "\ndepends on: {}",
        if dependencies.is_empty() {
            "-".to_string()
        } else {
            dependencies.iter().map(|(d, s)| format!("{d} ({s})")).collect::<Vec<_>>().join(", ")
        }
    );
    if !t.blocked_by.is_empty() {
        deps.push_str(&format!("\nblocked by: {}", t.blocked_by.join(", ")));
    }
    // a cancelled dependency never gets done: the dependent waits until the architect removes it
    for (d, _) in dependencies.iter().filter(|(_, s)| s == "cancelled") {
        if t.status != "cancelled" {
            deps.push_str(&format!(
                "\ndependency {d} was cancelled; remove it with: drtasks depend {} -{d}",
                t.id
            ));
        }
    }
    deps.push_str(&format!(
        "\ndepended on by: {}",
        if dependents.is_empty() { "-".to_string() } else { dependents.join(", ") }
    ));
    // a container also shows its rolled-up progress and a summary of its direct children
    let mut rollup = String::new();
    if let Some(line) = progress_line(t) {
        rollup.push_str(&format!("\n{line}"));
        if !child_tasks.is_empty() {
            for l in children_summary(child_tasks) {
                rollup.push_str(&format!("\n{l}"));
            }
        }
    }
    let timing = timing_lines(t) + &cost_block(t);
    // when the item was last edited, and which fields that edit changed
    let edited = match events.iter().rev().find(|e| e.kind == "edited") {
        Some(e) => {
            let fields = edited_fields(e);
            format!("\nedited: {} ({})", t.edited_at.as_deref().unwrap_or(&e.at), fields.join(", "))
        }
        None => String::new(),
    };
    // notes that nobody has received yet
    let waiting: Vec<&TaskEvent> = events.iter().filter(|e| e.delivery.as_deref() == Some("queued")).collect();
    let mut queued = String::new();
    if !waiting.is_empty() {
        queued.push_str(&format!("\nqueued notes (not delivered yet): {}", waiting.len()));
        for e in waiting {
            queued.push_str(&format!(
                "\n  {} from {} to {}: {}",
                e.at,
                e.session.as_deref().unwrap_or("architect"),
                e.to.as_deref().unwrap_or("?"),
                e.text.as_deref().unwrap_or("").lines().next().unwrap_or("")
            ));
        }
    }
    let limit_line = limit_sentence(t).map(|l| format!("\n{l}")).unwrap_or_default();
    // a hand-in that asks a question says so in the status (the reviewer answers it, not reviews it)
    let status = if t.blocked { format!("{} (blocked: needs an answer)", t.status) } else { t.status.clone() };
    out.push_str(&format!(
        "\nstatus: {status}{limit_line}\nkind: {}\nparent: {}\ntags: {}\nagent: {}\npriority: {}{reviewing}{deps}\nchildren: {}{rollup}\nholder: {}{seen}{timing}\nworker: {}\nbranch: {}\nfolder: {}\ncreated: {}\nupdated: {}{edited}{queued}\nhistory:",
        t.kind,
        t.parent.as_deref().unwrap_or("-"),
        if t.tags.is_empty() { "-".to_string() } else { t.tags.join(", ") },
        t.agent.as_deref().unwrap_or("-"),
        t.priority,
        if children.is_empty() { "-".to_string() } else { children.join(", ") },
        t.holder.as_deref().unwrap_or("-"),
        t.worker.as_deref().unwrap_or("-"),
        t.branch.as_deref().unwrap_or("-"),
        t.folder.as_deref().unwrap_or("-"),
        t.created_at,
        t.updated_at
    ));
    for e in events {
        // a note says who it was for and what became of it
        let kind = if e.kind == "note" {
            let state = match (e.delivery.as_deref(), e.delivered_at.as_deref()) {
                (Some("delivered"), Some(at)) => format!("delivered {at}"),
                (Some(d), _) => d.to_string(),
                (None, _) => "?".to_string(),
            };
            format!("note to {} ({state})", e.to.as_deref().unwrap_or("?"))
        } else if matches!(e.kind.as_str(), "approved" | "rejected") && e.text.as_deref().is_some_and(|t| t.starts_with("(override)")) {
            // the owner role decided a review it did not hold: say so in the kind
            format!("{} (override)", e.kind)
        } else {
            e.kind.clone()
        };
        if e.kind == "edited" && !edited_fields(e).is_empty() {
            // the fields, then one line each with the old and the new value (the full old text stays
            // in the history of the server; the web UI shows it as "Previous version")
            out.push_str(&format!(
                "\n  {} edited{}: {}",
                e.at,
                e.session.as_deref().map(|s| format!(" [{s}]")).unwrap_or_default(),
                edited_fields(e).join(", ")
            ));
            for l in edited_lines(e) {
                out.push('\n');
                out.push_str(&l);
            }
            continue;
        }
        out.push_str(&format!(
            "\n  {} {}{}",
            e.at,
            kind,
            match (&e.session, &e.text) {
                (Some(s), Some(x)) => format!(" [{s}]: {x}"),
                (Some(s), None) => format!(" [{s}]"),
                (None, Some(x)) => format!(": {x}"),
                (None, None) => String::new(),
            }
        ));
    }
    out
}

/// What a field of a hit is called.
fn field_label(field: &str) -> &str {
    match field {
        "acceptance" => "acceptance criteria",
        "review" => "review comment or reopen reason",
        "cancel" => "cancel reason",
        "progress" => "progress note",
        "issue" => "issue link",
        "owner_role" => "owner role",
        other => other,
    }
}

/// The lines of a search result: one per hit (id, status, title), the field that matched and its
/// excerpt under it, and a line that says when only part of the result is shown.
pub fn search_lines(r: &SearchResult) -> Vec<String> {
    if r.hits.is_empty() {
        return vec!["no items match".to_string()];
    }
    let mut lines = Vec::new();
    for h in &r.hits {
        lines.push(format!("{:<6} {:<12} {}", h.id, h.status, h.title));
        if let (Some(field), Some(excerpt)) = (&h.field, &h.excerpt) {
            lines.push(format!("       {}: {}", field_label(field), excerpt));
        }
    }
    if r.total > r.shown {
        let raise = if r.limit < 200 { ", or raise --limit" } else { "" };
        lines.push(format!("showing {} of {}, narrow it with --status or --tag{raise}", r.shown, r.total));
    }
    if r.partial {
        lines.push("the regex scan stopped at its size limit, so there may be more matches: narrow it with a filter".to_string());
    }
    lines
}

/// The `next:` text after a search.
pub fn search_next(r: &SearchResult, regex: bool) -> String {
    match r.hits.first() {
        Some(h) => format!("read one with: drtasks show {}", h.id),
        None if regex => "check the pattern, loosen a filter, or add --include-cancelled to look at dropped items too".to_string(),
        None => "try fewer or different words, a prefix (migrat*), --regex, or --include-cancelled to look at dropped items too".to_string(),
    }
}

/// The kind that normally goes one level below `kind`, if `kind` is a container.
pub fn child_kind(kind: &str) -> Option<&'static str> {
    match kind {
        "epic" => Some("feature"),
        "feature" => Some("story"),
        "story" => Some("task"),
        _ => None,
    }
}

/// One line of the tree view (indentation is added by the caller).
fn tree_row(t: &Task) -> String {
    if let Some(p) = &t.progress {
        // containers end with their rolled-up progress, for example `2/5 pts 40%`
        return format!(
            "{}  {:<8} {:<22} {}  {} {}%{}",
            t.id,
            t.kind,
            t.status,
            t.title,
            points_cell(t),
            percent(p.done_points, p.total_points),
            tags_suffix(t)
        );
    }
    let holder = t.holder.as_deref().map(|h| format!("  [{h}]")).unwrap_or_default();
    format!("{}  {:<8} {:<22} {}{}{}", t.id, t.kind, t.status, t.title, holder, tags_suffix(t))
}

/// The hierarchy as indented lines, children under their parent in creation order. Items with
/// no parent, or whose parent is not in `tasks` (for example filtered out), are top level.
pub fn tree_rows(tasks: &[Task]) -> Vec<String> {
    use std::collections::{HashMap, HashSet};
    let ids: HashSet<&str> = tasks.iter().map(|t| t.id.as_str()).collect();
    let mut children: HashMap<&str, Vec<&Task>> = HashMap::new();
    let mut roots: Vec<&Task> = Vec::new();
    for t in tasks {
        match t.parent.as_deref().filter(|p| ids.contains(p)) {
            Some(p) => children.entry(p).or_default().push(t),
            None => roots.push(t),
        }
    }
    fn walk(t: &Task, depth: usize, children: &HashMap<&str, Vec<&Task>>, out: &mut Vec<String>) {
        out.push(format!("{}{}", "  ".repeat(depth), tree_row(t)));
        if depth < 32 {
            for c in children.get(t.id.as_str()).into_iter().flatten() {
                walk(c, depth + 1, children, out);
            }
        }
    }
    let mut out = Vec::new();
    for r in roots {
        walk(r, 0, &children, &mut out);
    }
    out
}

/// `sessions` rows: the server sends a `state` field next to the stored session fields.
/// Width of the DISPLAY column of `sessions`: the longest display name, at least 7, at most 40.
pub fn display_width(rows: &[Value]) -> usize {
    rows.iter()
        .map(|r| r["display_name"].as_str().unwrap_or("-").chars().count())
        .max()
        .unwrap_or(0)
        .clamp(7, 40)
}

/// Shorten a long text to `width` characters, ending with `…`.
fn shorten(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        text.to_string()
    } else {
        let kept: String = text.chars().take(width.saturating_sub(1)).collect();
        format!("{kept}…")
    }
}

/// The MODEL or EFFORT cell of `sessions`: the value with the time it was set (`high (2 h ago)`),
/// `unknown` when it was never set, and `stale` after 24 hours. Pure: the time is passed in.
pub fn value_cell(value: Option<&str>, updated_at: Option<&str>, stale: bool, now: i64) -> String {
    let Some(v) = value else { return "unknown".to_string() };
    let when = match updated_at.and_then(epoch_secs).map(|t| (now - t).max(0)) {
        Some(d) if d < 60 => "just now".to_string(),
        Some(d) if d < 3600 => format!("{} min ago", d / 60),
        Some(d) if d < 86400 => format!("{} h ago", d / 3600),
        Some(d) => format!("{} d ago", d / 86400),
        None => "time unknown".to_string(),
    };
    if stale {
        format!("{v} ({when}, stale)")
    } else {
        format!("{v} ({when})")
    }
}

pub fn session_row(v: &Value, display_width: usize) -> String {
    let s = |k: &str| v[k].as_str().unwrap_or("-").to_string();
    let held: Vec<&str> = v["held"]
        .as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
        .unwrap_or_default();
    let now = now_epoch();
    let model = value_cell(v["model"].as_str(), v["model_updated_at"].as_str(), v["model_stale"] == Value::Bool(true), now);
    let effort = value_cell(v["effort"].as_str(), v["effort_updated_at"].as_str(), v["effort_stale"] == Value::Bool(true), now);
    format!(
        "{:<14} {:<32} {:<display_width$} {:<10} {:<12} {:<10} {:<12} {:<24} {:<24} {}",
        s("name"),
        s("id"),
        shorten(&v["display_name"].as_str().filter(|d| !d.is_empty()).unwrap_or_else(|| v["name"].as_str().unwrap_or("-")).to_string(), display_width),
        s("role"),
        s("project"),
        s("state"),
        if held.is_empty() { "-".to_string() } else { held.join(",") },
        model,
        effort,
        s("last_seen")
    ) + &v["limited_until"].as_str().map(|u| format!(" (limit reached, resets {})", utc_text(u))).unwrap_or_default()
        + &v["codex_thread"].as_str().map(|t| {
            let up = if v["codex_reachable"] == Value::Bool(true) { "reachable" } else { "unreachable" };
            format!(" (codex thread {t}, {up})")
        }).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use drtasks_types::Task;

    fn task(points: Option<f64>) -> Task {
        Task {
            id: "T-3".into(),
            kind: "task".into(),
            parent: None,
            progress: None,
            tags: vec![],
            agent: None,
            agent_id: None,
            priority: 0,
            depends_on: vec![],
            blocked_by: vec![],
            reviewer_role: None,
            reviewer_agent: None,
            reviewer_agent_id: None,
            reviewer: None,
            reviewer_id: None,
            return_to_id: None,
            review_branch: None,
            review_folder: None,
            found_in: None,
            issue: None,
            issue_label: None,
            owner_role: None,
            owner_from: None,
            created_by: None,
            created_by_id: None,
            holder_seen_at: None,
            confirmed: false,
            received_at: None,
            last_progress: None,
            first_started_at: None,
            finished_at: None,
            cancelled_at: None,
            cancel_reason: None,
            edited_at: None,
            attachments: Vec::new(),
            cost: None,
            waiting: None,
            paused_until: None,
            reviewer_defaulted: false,
            review_rounds: 0,
            wait_seconds: None,
            span: None,
            blocked: false,
            project: "drtasks".into(),
            title: "Do the thing".into(),
            description: "line1\nline2 \"q\" ✓".into(),
            acceptance: "a1\n\na3".into(),
            assignee_role: "dev".into(),
            points,
            status: "todo".into(),
            holder: None,
            holder_id: None,
            worker: None,
            worker_id: None,
            branch: None,
            folder: None,
            created_at: "2026-11-17T00:00:00.000Z".into(),
            updated_at: "2026-11-17T00:00:00.000Z".into(),
            rating: None,
            rating_comment: None,
            rating_count: None,
        }
    }

    #[test]
    fn a_model_or_effort_cell_says_unknown_just_now_hours_and_stale() {
        let now = epoch_secs("2026-11-19T12:00:00.000Z").unwrap();
        assert_eq!(value_cell(None, None, false, now), "unknown");
        assert_eq!(value_cell(Some("high"), Some("2026-11-19T12:00:00.000Z"), false, now), "high (just now)");
        assert_eq!(value_cell(Some("high"), Some("2026-11-19T10:00:00.000Z"), false, now), "high (2 h ago)");
        assert_eq!(value_cell(Some("high"), Some("2026-11-19T11:30:00.000Z"), false, now), "high (30 min ago)");
        assert_eq!(value_cell(Some("high"), Some("2026-11-16T12:00:00.000Z"), true, now), "high (3 d ago, stale)");
        assert_eq!(value_cell(Some("high"), None, false, now), "high (time unknown)");
    }

    #[test]
    fn show_says_when_the_reviewer_role_is_the_owner_default() {
        let mut t = task(None);
        t.reviewer_role = Some("architect".into());
        t.reviewer_defaulted = true;
        assert!(task_detail(&t, &[], &[], &[], &[], &[]).contains("\nreviewer role: architect (default: owner)\n"));
        t.reviewer_defaulted = false;
        assert!(task_detail(&t, &[], &[], &[], &[], &[]).contains("\nreviewer role: architect\n"));
    }

    fn waiting_task(reason: &str, role: &str, agent: Option<&str>) -> Task {
        let mut t = task(None);
        t.status = "in_review".into();
        t.waiting = Some(drtasks_types::Waiting {
            reason: reason.into(),
            role: role.into(),
            agent: agent.map(str::to_string),
            first_reset: None,
            pin_drops_at: None,
        });
        t
    }

    #[test]
    fn a_review_reason_is_one_sentence_in_show_and_a_short_cell_in_list() {
        let cases = [
            ("no_reviewer_connected", None, "waiting: no reviewer of role qa is connected", "in_review (no reviewer connected)"),
            ("all_reviewers_busy", None, "waiting: all reviewers of role qa are busy", "in_review (reviewers busy)"),
            ("pinned_not_connected", Some("rev-1"), "waiting: pinned agent rev-1 is not connected", "in_review (waiting for rev-1, not connected)"),
            ("pinned_busy", Some("rev-1"), "waiting: pinned agent rev-1 is busy", "in_review (waiting for rev-1, busy)"),
            ("only_implementer", Some("dev-1"), "waiting: only reviewer is the implementer (dev-1)", "in_review (only the implementer)"),
        ];
        for (reason, agent, sentence, cell) in cases {
            let t = waiting_task(reason, "qa", agent);
            assert_eq!(limit_sentence(&t).as_deref(), Some(sentence), "{reason}");
            assert_eq!(status_cell(&t, false), cell, "{reason}");
        }
    }

    #[test]
    fn next_always_prefixed() {
        assert_eq!(next("run drtasks wait --name dev-1"), "next: run drtasks wait --name dev-1");
        assert!(next("").starts_with("next: "));
    }

    #[test]
    fn task_block_contains_all_fields() {
        let b = task_block(&task(Some(3.0)));
        assert_eq!(b.lines().next().unwrap(), "TASK T-3 (dev, drtasks): Do the thing");
        assert!(b.contains("\npoints: 3\n"), "{b}");
        // description and acceptance appear verbatim, newlines included
        assert!(b.contains("description:\nline1\nline2 \"q\" ✓\n"), "{b}");
        assert!(b.contains("acceptance:\na1\n\na3"), "{b}");
    }

    fn item(id: &str, kind: &str, parent: Option<&str>) -> Task {
        let mut t = task(None);
        t.id = id.into();
        t.kind = kind.into();
        t.parent = parent.map(String::from);
        t.assignee_role = if matches!(kind, "task" | "bug") { "dev".into() } else { String::new() };
        t.title = format!("title {id}");
        t
    }

    #[test]
    fn tree_indents_children_under_their_parent_in_order() {
        let tasks = vec![
            item("T-1", "epic", None),
            item("T-2", "feature", Some("T-1")),
            item("T-3", "story", Some("T-2")),
            item("T-4", "task", Some("T-3")),
            item("T-5", "feature", Some("T-1")),
            item("T-6", "task", None),
        ];
        let rows = tree_rows(&tasks);
        let ids: Vec<&str> = rows.iter().map(|r| r.trim_start().split_whitespace().next().unwrap()).collect();
        assert_eq!(ids, ["T-1", "T-2", "T-3", "T-4", "T-5", "T-6"]);
        let depth = |r: &String| (r.len() - r.trim_start().len()) / 2;
        assert_eq!(rows.iter().map(depth).collect::<Vec<_>>(), [0, 1, 2, 3, 1, 0]);
        assert!(rows[2].contains("story") && rows[2].contains("title T-3"), "{}", rows[2]);
    }

    #[test]
    fn tree_puts_items_whose_parent_is_not_listed_at_the_top() {
        let tasks = vec![item("T-4", "task", Some("T-3")), item("T-5", "task", Some("T-3"))];
        let rows = tree_rows(&tasks);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| !r.starts_with(' ')), "{rows:?}");
    }

    #[test]
    fn containers_show_their_kind_instead_of_a_role() {
        let b = task_block(&item("T-1", "epic", None));
        assert_eq!(b.lines().next().unwrap(), "TASK T-1 (epic, drtasks): title T-1");
        let row = task_row_with(&item("T-1", "epic", None), false, 22);
        assert!(row.contains("epic") && row.contains(" - "), "{row}");
        assert_eq!(child_kind("epic"), Some("feature"));
        assert_eq!(child_kind("task"), None);
    }

    #[test]
    fn detail_lists_kind_parent_and_children() {
        let d = task_detail(&item("T-2", "feature", Some("T-1")), &[], &["T-3".into(), "T-4".into()], &[], &[], &[]);
        assert!(d.contains("\nkind: feature\n"), "{d}");
        assert!(d.contains("\nparent: T-1\n"), "{d}");
        assert!(d.contains("\nchildren: T-3, T-4\n"), "{d}");
    }

    fn container_with(kind: &str, id: &str, done: f64, total: f64, unpointed: u32, status: &str) -> Task {
        let mut t = item(id, kind, None);
        t.status = status.into();
        t.progress = Some(drtasks_types::Progress { done_points: done, total_points: total, unpointed });
        t
    }

    #[test]
    fn percent_rounds_and_is_zero_for_no_points() {
        assert_eq!(percent(2.0, 5.0), 40);
        assert_eq!(percent(1.0, 3.0), 33);
        assert_eq!(percent(2.0, 3.0), 67);
        assert_eq!(percent(5.0, 5.0), 100);
        assert_eq!(percent(0.0, 0.0), 0, "no points at all is 0, not NaN");
        assert_eq!(percent(3.0, 0.0), 0);
    }

    #[test]
    fn points_cell_and_progress_line_wording() {
        let e = container_with("epic", "T-1", 2.5, 8.0, 0, "in_progress");
        assert_eq!(points_cell(&e), "2.5/8 pts");
        assert_eq!(progress_line(&e).unwrap(), "progress: 2.5/8 points done (31%)");
        let one = container_with("story", "T-2", 0.0, 0.0, 1, "todo");
        assert_eq!(progress_line(&one).unwrap(), "progress: 0/0 points done (0%); 1 item without points");
        let two = container_with("story", "T-3", 1.0, 2.0, 2, "todo");
        assert!(progress_line(&two).unwrap().ends_with("; 2 items without points"));
        // work items: own points or a dash, and no progress line
        let mut w = item("T-4", "task", Some("T-3"));
        w.points = Some(3.0);
        assert_eq!(points_cell(&w), "3");
        w.points = None;
        assert_eq!(points_cell(&w), "-");
        assert!(progress_line(&w).is_none());
    }

    #[test]
    fn tree_row_of_a_container_ends_with_progress_and_percentage() {
        let rows = tree_rows(&[
            container_with("epic", "T-1", 2.0, 5.0, 0, "in_progress"),
            container_with("feature", "T-2", 0.0, 0.0, 0, "todo"),
        ]);
        assert!(rows[0].ends_with("2/5 pts 40%"), "{}", rows[0]);
        assert!(rows[1].ends_with("0/0 pts 0%"), "{}", rows[1]);
    }

    #[test]
    fn children_summary_counts_statuses_and_lists_each_child() {
        let mut a = item("T-4", "task", Some("T-3"));
        a.status = "done".into();
        a.points = Some(2.0);
        let b = item("T-5", "bug", Some("T-3"));
        let lines = children_summary(&[a, b]);
        assert_eq!(lines[0], "children summary: 2 (1 done, 1 todo)");
        assert!(lines[1].trim_start().starts_with("T-4") && lines[1].contains("2 pts"), "{}", lines[1]);
        assert!(lines[2].contains("bug") && lines[2].contains(" - "), "{}", lines[2]);
    }

    #[test]
    fn tags_show_in_rows_tree_rows_and_detail() {
        let mut t = item("T-7", "task", None);
        assert!(task_row_with(&t, false, 22).contains(" - "), "no tags: a dash");
        assert!(!tree_rows(&[t.clone()])[0].contains('#'));
        assert!(task_detail(&t, &[], &[], &[], &[], &[]).contains("\ntags: -\n"));

        t.tags = vec!["area:auth".into(), "ui".into()];
        assert!(task_row_with(&t, false, 22).contains("area:auth,ui"), "{}", task_row_with(&t, false, 22));
        assert!(tree_rows(&[t.clone()])[0].ends_with(" #area:auth #ui"), "{}", tree_rows(&[t.clone()])[0]);
        assert!(task_detail(&t, &[], &[], &[], &[], &[]).contains("\ntags: area:auth, ui\n"));
        // a container keeps its progress text before the tags
        let mut c = container_with("epic", "T-1", 2.0, 5.0, 0, "in_progress");
        c.tags = vec!["x".into()];
        assert!(tree_rows(&[c])[0].ends_with("2/5 pts 40% #x"));
    }

    #[test]
    fn a_waiting_note_widens_the_status_column_and_keeps_columns_aligned() {
        let mut pinned = item("T-1", "task", None);
        pinned.agent = Some("dev-2".into());
        pinned.priority = 5;
        let plain = item("T-2", "task", None);
        let cells = vec![status_cell(&pinned, true), status_cell(&plain, false)];
        assert_eq!(cells[0], "todo (waiting for dev-2)");
        assert_eq!(cells[1], "todo");
        let width = status_width(&cells);
        assert_eq!(width, 24, "wider than the 22 default");
        assert_eq!(status_width(&[status_cell(&plain, false)]), 22, "the default stays 22");
        let (header, a, b) = (list_header(width), task_row_with(&pinned, true, width), task_row_with(&plain, false, width));
        // every column starts at the same offset in the header and in every row
        for col in ["POINTS", "ROLE", "AGENT", "PRIO", "TAGS", "TITLE"] {
            let at = header.find(col).unwrap();
            let words = |s: &str| s[..at].chars().count();
            assert_eq!(words(&header), words(&header[..at]), "sanity");
            assert!(a[..at].ends_with(' ') && b[..at].ends_with(' '), "{col}: misaligned\n{header}\n{a}\n{b}");
        }
        assert!(a.contains("waiting for dev-2") && a.contains("dev-2") && a.split_whitespace().any(|w| w == "5"), "{a}");
        // a task that is not waiting shows its plain status even when pinned
        assert!(task_row_with(&pinned, false, 22).contains("todo "), "{}", task_row_with(&pinned, false, 22));
        assert!(!task_row_with(&pinned, false, 22).contains("waiting"));
    }

    #[test]
    fn task_block_without_points_says_so() {
        let b = task_block(&task(None));
        assert!(b.contains("\npoints: none\n"), "{b}");
        let b = task_block(&task(Some(2.5)));
        assert!(b.contains("\npoints: 2.5\n"), "{b}");
    }

    /// The display rule shared with the web UI: the same table, written once in
    /// `ui/src/lib/tokenCases.json`, is tested there too.
    #[test]
    fn human_tokens_follows_the_shared_table() {
        let cases: Vec<(i64, String)> = serde_json::from_str(include_str!("../../ui/src/lib/tokenCases.json")).unwrap();
        assert!(cases.len() >= 15);
        for (n, want) in cases {
            assert_eq!(human_tokens(n), want, "{n}");
        }
        // below zero is never shown as a negative count
        assert_eq!(human_tokens(-5), "0");
    }

    fn cost_task(c: drtasks_types::Cost) -> Task {
        let mut t = task(Some(1.0));
        t.cost = Some(c);
        t
    }

    fn tokens(o: i64, i: i64, cw: i64, cr: i64) -> Tokens {
        Tokens { output: Some(o), input: Some(i), cache_write: Some(cw), cache_read: Some(cr) }
    }

    fn review_segment() -> drtasks_types::Segment {
        drtasks_types::Segment {
            id: 2,
            round: 1,
            kind: "review".into(),
            session_id: None,
            session: "rev-1".into(),
            state: "ok".into(),
            started_at: "2026-11-18T09:00:00.000Z".into(),
            ended_at: Some("2026-11-18T10:00:00.000Z".into()),
            end_reason: Some("completed".into()),
            model: None,
            last_changed_at: None,
            tokens: tokens(6400, 3, 100, 900_000),
        }
    }

    #[test]
    fn a_pick_without_a_segment_is_said_per_pick_in_the_cost_line() {
        // the case found on T-57: a work pick that has no segment and a review segment that exists
        let c = drtasks_types::Cost {
            segments: vec![review_segment()],
            review: tokens(6400, 3, 100, 900_000),
            total: tokens(6400, 3, 100, 900_000),
            partial: true,
            uncounted_work: 1,
            ..Default::default()
        };
        let line = cost_block(&cost_task(c));
        let first = line.lines().nth(1).unwrap();
        assert_eq!(first, "cost: at least review 6.4K out, 3 in, 100 cache write, 900.0K cache read; n/a for the work picked before the cost was counted");
        // the review pick without a segment, and several picks
        let c = drtasks_types::Cost {
            segments: vec![review_segment()],
            review: tokens(1, 1, 1, 1),
            total: tokens(1, 1, 1, 1),
            partial: true,
            uncounted_work: 2,
            uncounted_review: 1,
            unknown_segments: 1,
            ..Default::default()
        };
        let first = cost_block(&cost_task(c)).lines().nth(1).unwrap().to_string();
        assert!(first.contains("n/a for 1 segment"), "{first}");
        assert!(first.contains("n/a for the 2 work picks made before the cost was counted"), "{first}");
        assert!(first.contains("n/a for the review picked before the cost was counted"), "{first}");
    }

    #[test]
    fn a_complete_item_is_not_at_least() {
        let c = drtasks_types::Cost { segments: vec![review_segment()], review: tokens(1, 1, 1, 1), total: tokens(1, 1, 1, 1), ..Default::default() };
        let first = cost_block(&cost_task(c)).lines().nth(1).unwrap().to_string();
        assert!(!first.contains("at least") && !first.contains("n/a for"), "{first}");
    }

    #[test]
    fn an_item_whose_every_pick_lacks_a_segment_is_n_a_with_the_reason() {
        let c = drtasks_types::Cost { partial: true, uncounted_work: 1, ..Default::default() };
        let first = cost_block(&cost_task(c)).lines().nth(1).unwrap().to_string();
        assert_eq!(first, "cost: n/a (picked before the cost was counted)");
    }
}
