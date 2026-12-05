//! Search over everything written about an item, plus the filters.
//!
//! Words, phrases and prefixes go through SQLite FTS5 (the `task_search` table of migration 10, one
//! row per item, one column per kind of text). A regex is evaluated in Rust with the `regex` crate,
//! which has no backtracking, over a capped amount of text. Filters are applied to the whole
//! items (with their computed status) and combine with either.

use super::{normalize_tags, status_alias, DbError, Result, TaskFilter};
use crate::db::Db;
use drtasks_types::{SearchHit, SearchResult, Task};
use regex::{Regex, RegexBuilder};
use rusqlite::params;
use std::collections::{HashMap, HashSet};

/// How much text one regex search looks at (bytes), unless `set_search_scan_limit` says otherwise.
pub(super) const DEFAULT_SCAN_LIMIT: usize = 16 * 1024 * 1024;
/// A single field is cut here before a regex looks at it.
const MAX_FIELD_BYTES: usize = 256 * 1024;
/// Results: the default, and the most one request may ask for.
pub const DEFAULT_LIMIT: usize = 20;
pub const MAX_LIMIT: usize = 200;
/// An excerpt shows this many characters on each side of the match.
const EXCERPT_SIDE: usize = 80;
/// The compiled size of a regex may not exceed this (a pattern like `((a{100}){100}){100}` would).
const REGEX_SIZE_LIMIT: usize = 1 << 20;

/// The columns of `task_search`, with the name a hit gives the field and the weight of a match in
/// it for the ranking (a match in the title counts most).
const FIELDS: [(&str, f64); 9] = [
    ("title", 10.0),
    ("description", 3.0),
    ("acceptance", 3.0),
    ("feedback", 2.0),
    ("review", 2.0),
    ("cancel", 2.0),
    ("note", 2.0),
    ("progress", 1.0),
    ("issue", 2.0),
];

/// The filters of a search (and of `list`). Every field is optional; the dates are normalised by
/// `search`.
#[derive(Default, Clone, Debug)]
pub struct SearchFilters {
    pub project: Option<String>,
    /// The status as returned (computed for containers); an alias of an old status is accepted.
    pub status: Option<String>,
    pub kind: Option<String>,
    pub role: Option<String>,
    /// The effective owner role (an inherited owner counts), see `owner_role` of the item.
    pub owner_role: Option<String>,
    /// Pinned to this session.
    pub agent: Option<String>,
    /// A session that worked on it, from the history (`assigned`).
    pub holder: Option<String>,
    /// A session that reviewed it, from the history (`review_assigned`).
    pub reviewer: Option<String>,
    /// The branch, exactly (the implementer's or the reviewer's).
    pub branch: Option<String>,
    /// ALL of these tags.
    pub tags: Vec<String>,
    pub priority_min: Option<i64>,
    pub points_min: Option<f64>,
    pub points_max: Option<f64>,
    pub created_after: Option<String>,
    pub created_before: Option<String>,
    pub updated_after: Option<String>,
    pub finished_after: Option<String>,
    pub finished_before: Option<String>,
    /// Bugs found in this item.
    pub found_in: Option<String>,
    /// Everything below this item, at any depth.
    pub parent: Option<String>,
    /// Cancelled items are left out unless this is set (or the status asked for is `cancelled`).
    pub include_cancelled: bool,
    /// The issue link, exactly (a trailing slash is ignored).
    pub issue: Option<String>,
    /// Only items that have an issue (`true`) or that have none (`false`).
    pub has_issue: Option<bool>,
}

#[derive(Default, Clone, Debug)]
pub struct SearchRequest {
    /// Words, a quoted phrase, a trailing `*` for a prefix. Plain text: nothing in it is syntax.
    pub text: Option<String>,
    /// A regular expression (Rust `regex` syntax, case-insensitive unless `(?-i)`).
    pub regex: Option<String>,
    pub filters: SearchFilters,
    /// Default 20, at most 200.
    pub limit: Option<usize>,
}

// ---------- the text of the query ----------

/// The FTS5 query for plain text: every word or quoted phrase is a quoted string (so no operator,
/// column name or punctuation in the text is FTS syntax), a trailing `*` on a word or phrase makes
/// it a prefix, and all of them must match. `None` when there is nothing to search for.
pub(super) fn fts_query(text: &str) -> Option<String> {
    let mut terms: Vec<String> = Vec::new();
    let mut push = |raw: &str, prefix: bool| {
        // only text with a letter or digit in it can be matched (the tokenizer drops the rest)
        if !raw.chars().any(char::is_alphanumeric) {
            return;
        }
        let quoted = format!("\"{}\"", raw.replace('"', "\"\""));
        terms.push(if prefix { format!("{quoted}*") } else { quoted });
    };
    let mut chars = text.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c == '"' {
            chars.next();
            let mut phrase = String::new();
            for ch in chars.by_ref() {
                if ch == '"' {
                    break;
                }
                phrase.push(ch);
            }
            let prefix = chars.peek() == Some(&'*');
            if prefix {
                chars.next();
            }
            push(&phrase, prefix);
        } else {
            let mut word = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_whitespace() || ch == '"' {
                    break;
                }
                word.push(ch);
                chars.next();
            }
            let prefix = word.ends_with('*');
            push(word.trim_end_matches('*'), prefix);
        }
    }
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" "))
    }
}

/// `before [matched] after`, about `EXCERPT_SIDE` characters on each side, with `…` where the text
/// goes on, and white space (also line breaks) collapsed to single spaces.
fn make_excerpt(before: &str, matched: &str, after: &str) -> String {
    let squash = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let space_before = before.chars().last().map_or(false, char::is_whitespace);
    let space_after = after.chars().next().map_or(false, char::is_whitespace);
    let b: Vec<char> = squash(before).chars().collect();
    let a: Vec<char> = squash(after).chars().collect();
    let (cut_before, cut_after) = (b.len() > EXCERPT_SIDE, a.len() > EXCERPT_SIDE);
    let b: String = b[b.len().saturating_sub(EXCERPT_SIDE)..].iter().collect();
    let a: String = a[..a.len().min(EXCERPT_SIDE)].iter().collect();
    let mut out = String::new();
    if cut_before {
        out.push('…');
    }
    out.push_str(&b);
    if space_before && !b.is_empty() {
        out.push(' ');
    }
    out.push('[');
    out.push_str(&squash(matched));
    out.push(']');
    if space_after && !a.is_empty() {
        out.push(' ');
    }
    out.push_str(&a);
    if cut_after {
        out.push('…');
    }
    out
}

/// The excerpt around the first match marked in `marked` (`\u{1}` before it, `\u{2}` after it).
fn excerpt_from_marked(marked: &str) -> Option<String> {
    let start = marked.find('\u{1}')?;
    let end = marked[start..].find('\u{2}')? + start;
    let strip = |s: &str| s.replace(['\u{1}', '\u{2}'], "");
    Some(make_excerpt(&strip(&marked[..start]), &strip(&marked[start + 1..end]), &strip(&marked[end + 1..])))
}

/// The excerpt around the byte range `start..end` of `text`.
fn excerpt_around(text: &str, start: usize, end: usize) -> String {
    make_excerpt(&text[..start], &text[start..end], &text[end..])
}

// ---------- the dates ----------

/// `YYYY-MM-DD`, or an RFC 3339 time (`T` or a space, optional seconds and fraction, `Z` or an offset).
fn date_shape() -> Regex {
    Regex::new(r"^\d{4}-\d{2}-\d{2}([T ]\d{2}:\d{2}(:\d{2}(\.\d+)?)?(Z|[+-]\d{2}:\d{2})?)?$").expect("a fixed pattern")
}

impl Db {
    /// Change how many bytes of text one regex search scans at most (tests make it small).
    pub fn set_search_scan_limit(&mut self, bytes: usize) {
        self.search_scan_limit = bytes;
    }

    /// `value` as the stored timestamp format (UTC, milliseconds), or `Invalid` naming `flag`.
    fn normalize_date(&self, flag: &str, value: &str) -> Result<String> {
        let bad = || {
            DbError::Invalid(format!(
                "{flag}: '{value}' is not a date or an RFC 3339 time (for example 2026-11-01 or 2026-11-01T09:30:00Z)"
            ))
        };
        let v = value.trim();
        if !date_shape().is_match(v) {
            return Err(bad());
        }
        let normal: Option<String> =
            self.conn.query_row("SELECT strftime('%Y-%m-%dT%H:%M:%fZ', ?1)", params![v], |r| r.get(0))?;
        normal.ok_or_else(bad)
    }

    /// The filters with their dates normalised and their ids checked.
    fn prepare_filters(&self, f: &SearchFilters) -> Result<Prepared> {
        let date = |flag: &str, v: &Option<String>| v.as_deref().map(|x| self.normalize_date(flag, x)).transpose();
        let id_of = |flag: &str, v: &Option<String>| -> Result<Option<String>> {
            let Some(raw) = v.as_deref().map(str::trim).filter(|s| !s.is_empty()) else { return Ok(None) };
            match super::parse_num(raw) {
                Some(n) => Ok(Some(format!("T-{n}"))),
                None => Err(DbError::Invalid(format!("{flag}: '{raw}' is not an item id (expected the form T-<number>)"))),
            }
        };
        let parent = id_of("parent", &f.parent)?;
        if let Some(p) = &parent {
            super::load_task(&self.conn, p).map_err(|e| match e {
                DbError::NotFound(_) => DbError::Invalid(format!("parent {p} does not exist")),
                other => other,
            })?;
        }
        let tags: Vec<String> = normalize_tags(&f.tags)?.into_iter().collect();
        Ok(Prepared {
            created_after: date("created_after", &f.created_after)?,
            created_before: date("created_before", &f.created_before)?,
            updated_after: date("updated_after", &f.updated_after)?,
            finished_after: date("finished_after", &f.finished_after)?,
            finished_before: date("finished_before", &f.finished_before)?,
            found_in: id_of("found_in", &f.found_in)?,
            parent,
            tags,
        })
    }

    /// The numbers of the items that have an event of `kind` by `session`.
    fn items_with_event(&self, kind: &str, session: &str) -> Result<HashSet<i64>> {
        let mut stmt = self.conn.prepare("SELECT DISTINCT task_num FROM task_events WHERE kind = ?1 AND session_id = ?2")?;
        let rows = stmt.query_map(params![kind, session], |r| r.get::<_, i64>(0))?.collect::<rusqlite::Result<HashSet<_>>>()?;
        Ok(rows)
    }

    /// The items that pass the filters, whole, in id order (what `list` shows).
    pub fn filter_tasks(&self, f: &SearchFilters) -> Result<Vec<Task>> {
        let prepared = self.prepare_filters(f)?;
        self.filtered(f, &prepared)
    }

    fn filtered(&self, f: &SearchFilters, p: &Prepared) -> Result<Vec<Task>> {
        let all = self.list_tasks_query(&TaskFilter::default())?;
        let parent_of: HashMap<&str, &str> = all.iter().filter_map(|t| t.parent.as_deref().map(|par| (t.id.as_str(), par))).collect();
        let holder_id = f.holder.as_deref().map(|s| super::session_id_for_name(&self.conn, s)).transpose()?.flatten();
        let reviewer_id = f.reviewer.as_deref().map(|s| super::session_id_for_name(&self.conn, s)).transpose()?.flatten();
        let agent_id = f.agent.as_deref().map(|s| super::session_id_for_name(&self.conn, s)).transpose()?.flatten();
        let holders = holder_id.as_deref().map(|s| self.items_with_event("assigned", s)).transpose()?;
        let reviewers = reviewer_id.as_deref().map(|s| self.items_with_event("review_assigned", s)).transpose()?;
        let status = f.status.as_deref().map(status_alias);
        let wanted_cancelled = f.include_cancelled || status == Some("cancelled");
        let num = |t: &Task| super::parse_num(&t.id).unwrap_or(0);
        let kept = all
            .iter()
            .filter(|t| wanted_cancelled || t.status != "cancelled")
            .filter(|t| f.project.as_deref().map_or(true, |x| t.project == x))
            .filter(|t| status.map_or(true, |x| t.status == x))
            .filter(|t| f.kind.as_deref().map_or(true, |x| t.kind == x))
            .filter(|t| f.role.as_deref().map_or(true, |x| t.assignee_role == x))
            .filter(|t| f.owner_role.as_deref().map_or(true, |x| t.owner_role.as_deref() == Some(x)))
            .filter(|t| f.agent.is_none() || agent_id.as_deref().is_some_and(|id| t.agent_id.as_deref() == Some(id)))
            .filter(|t| f.holder.is_none() || holders.as_ref().is_some_and(|s| s.contains(&num(t))))
            .filter(|t| f.reviewer.is_none() || reviewers.as_ref().is_some_and(|s| s.contains(&num(t)) || t.reviewer_id == reviewer_id))
            .filter(|t| f.branch.as_deref().map_or(true, |b| t.branch.as_deref() == Some(b) || t.review_branch.as_deref() == Some(b)))
            .filter(|t| p.tags.iter().all(|tag| t.tags.contains(tag)))
            .filter(|t| f.priority_min.map_or(true, |m| t.priority >= m))
            .filter(|t| f.points_min.map_or(true, |m| t.points.map_or(false, |x| x >= m)))
            .filter(|t| f.points_max.map_or(true, |m| t.points.map_or(false, |x| x <= m)))
            .filter(|t| p.created_after.as_deref().map_or(true, |d| t.created_at.as_str() > d))
            .filter(|t| p.created_before.as_deref().map_or(true, |d| t.created_at.as_str() < d))
            .filter(|t| p.updated_after.as_deref().map_or(true, |d| t.updated_at.as_str() > d))
            .filter(|t| p.finished_after.as_deref().map_or(true, |d| t.finished_at.as_deref().map_or(false, |x| x > d)))
            .filter(|t| p.finished_before.as_deref().map_or(true, |d| t.finished_at.as_deref().map_or(false, |x| x < d)))
            .filter(|t| p.found_in.as_deref().map_or(true, |x| t.found_in.as_deref() == Some(x)))
            .filter(|t| f.issue.as_deref().map_or(true, |x| t.issue.as_deref().map_or(false, |i| crate::issue::same(i, x.trim()))))
            .filter(|t| f.has_issue.map_or(true, |want| t.issue.is_some() == want))
            .filter(|t| {
                p.parent.as_deref().map_or(true, |top| {
                    // walk up from the item: `top` is somewhere above it
                    let mut at = t.id.as_str();
                    while let Some(par) = parent_of.get(at) {
                        if *par == top {
                            return true;
                        }
                        at = par;
                    }
                    false
                })
            })
            .cloned()
            .collect();
        Ok(kept)
    }

    /// The numbers of the items an FTS5 query matches, best match first, with the score.
    fn fts_matches(&self, query: &str) -> Result<Vec<(i64, f64)>> {
        let weights = FIELDS.iter().map(|(_, w)| format!("{w:?}")).collect::<Vec<_>>().join(", ");
        let sql = format!("SELECT rowid, bm25(task_search, {weights}) AS score FROM task_search WHERE task_search MATCH ?1 ORDER BY score, rowid");
        let run = || -> rusqlite::Result<Vec<(i64, f64)>> {
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(params![query], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        };
        match run() {
            Ok(rows) => Ok(rows),
            // The query is built from quoted strings, so this should not happen; if FTS5 still
            // refuses a text, it is "no match", never an error for the person
            Err(rusqlite::Error::SqliteFailure(_, Some(m))) if m.contains("fts5") => Ok(Vec::new()),
            Err(e) => Err(e.into()),
        }
    }

    /// The field and the excerpt of the first field of item `num` in which the FTS5 query matches.
    fn fts_excerpt(&self, query: &str, num: i64) -> Result<Option<(String, String)>> {
        let cols = FIELDS.iter().enumerate().map(|(i, _)| format!("highlight(task_search, {i}, char(1), char(2))")).collect::<Vec<_>>().join(", ");
        let sql = format!("SELECT {cols} FROM task_search WHERE task_search MATCH ?1 AND rowid = ?2");
        let mut stmt = self.conn.prepare(&sql)?;
        let row: Option<Vec<Option<String>>> = stmt
            .query_row(params![query, num], |r| (0..FIELDS.len()).map(|i| r.get::<_, Option<String>>(i)).collect())
            .ok();
        let Some(row) = row else { return Ok(None) };
        for ((name, _), marked) in FIELDS.iter().zip(row) {
            if let Some(excerpt) = marked.as_deref().and_then(excerpt_from_marked) {
                return Ok(Some((name.to_string(), excerpt)));
            }
        }
        Ok(None)
    }

    /// Scan the fields of the items in `nums` (in that order) with `re`: the first field that
    /// matches, with its excerpt. Stops at the scan limit; the flag says it did.
    fn regex_matches(&self, re: &Regex, nums: &[i64]) -> Result<(Vec<(i64, String, String)>, bool)> {
        let cols = FIELDS.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ");
        let mut stmt = self.conn.prepare(&format!("SELECT {cols} FROM task_search WHERE rowid = ?1"))?;
        let (mut found, mut scanned, mut partial) = (Vec::new(), 0usize, false);
        'items: for &num in nums {
            let row: Option<Vec<Option<String>>> = stmt.query_row(params![num], |r| (0..FIELDS.len()).map(|i| r.get::<_, Option<String>>(i)).collect()).ok();
            let Some(row) = row else { continue };
            for ((name, _), text) in FIELDS.iter().zip(row) {
                let Some(mut text) = text.filter(|t| !t.is_empty()) else { continue };
                if text.len() > MAX_FIELD_BYTES {
                    let mut cut = MAX_FIELD_BYTES;
                    while !text.is_char_boundary(cut) {
                        cut -= 1;
                    }
                    text.truncate(cut);
                    partial = true;
                }
                if scanned + text.len() > self.search_scan_limit {
                    partial = true;
                    break 'items;
                }
                scanned += text.len();
                if let Some(m) = re.find(&text) {
                    found.push((num, name.to_string(), excerpt_around(&text, m.start(), m.end())));
                    continue 'items;
                }
            }
        }
        Ok((found, partial))
    }

    /// Search. With text: the items whose text matches, best match first, each with the field that
    /// matched and an excerpt; with a regex: the same fields, scanned in Rust; with neither: the
    /// items that pass the filters, most recently updated first. Filters apply to all three.
    pub fn search(&self, req: &SearchRequest) -> Result<SearchResult> {
        let text = req.text.as_deref().map(str::trim).filter(|t| !t.is_empty());
        let pattern = req.regex.as_deref().filter(|p| !p.is_empty());
        if text.is_some() && pattern.is_some() {
            return Err(DbError::Invalid("give either text or a regex, not both".into()));
        }
        let limit = match req.limit {
            None => DEFAULT_LIMIT,
            Some(0) => return Err(DbError::Invalid("limit must be at least 1".into())),
            Some(n) => n.min(MAX_LIMIT),
        };
        let re = pattern
            .map(|p| {
                RegexBuilder::new(p)
                    .case_insensitive(true)
                    .size_limit(REGEX_SIZE_LIMIT)
                    .dfa_size_limit(8 * REGEX_SIZE_LIMIT)
                    .nest_limit(100)
                    .build()
                    .map_err(|e| DbError::Invalid(format!("invalid regex: {e}")))
            })
            .transpose()?;

        let prepared = self.prepare_filters(&req.filters)?;
        let candidates = self.filtered(&req.filters, &prepared)?;
        let by_num: HashMap<i64, &Task> = candidates.iter().map(|t| (super::parse_num(&t.id).unwrap_or(0), t)).collect();
        let mut partial = false;
        // (item number, field, excerpt, score), best first
        let mut found: Vec<(i64, Option<String>, Option<String>, Option<f64>)> = Vec::new();
        let mut fts: Option<String> = None;

        if let Some(re) = &re {
            let mut nums: Vec<i64> = by_num.keys().copied().collect();
            nums.sort_unstable();
            let (matches, cut) = self.regex_matches(re, &nums)?;
            partial = cut;
            let rank = |f: &str| FIELDS.iter().position(|(n, _)| *n == f).unwrap_or(FIELDS.len());
            let mut matches = matches;
            matches.sort_by_key(|(num, field, _)| (rank(field), *num));
            found = matches.into_iter().map(|(n, f, e)| (n, Some(f), Some(e), None)).collect();
        } else if let Some(t) = text {
            match fts_query(t) {
                None => {} // nothing that can be matched in it
                Some(q) => {
                    found = self.fts_matches(&q)?.into_iter().filter(|(n, _)| by_num.contains_key(n)).map(|(n, score)| (n, None, None, Some(score))).collect();
                    fts = Some(q);
                }
            }
        } else {
            let mut all: Vec<&Task> = candidates.iter().collect();
            all.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| super::parse_num(&a.id).cmp(&super::parse_num(&b.id))));
            found = all.into_iter().map(|t| (super::parse_num(&t.id).unwrap_or(0), None, None, None)).collect();
        }

        let total = found.len();
        let mut hits = Vec::new();
        for (num, field, excerpt, score) in found.into_iter().take(limit) {
            let t = by_num[&num];
            let (field, excerpt) = match (&fts, field) {
                (Some(q), _) => match self.fts_excerpt(q, num)? {
                    Some((f, e)) => (Some(f), Some(e)),
                    None => (None, None),
                },
                (None, f) => (f, excerpt),
            };
            hits.push(SearchHit {
                id: t.id.clone(), kind: t.kind.clone(), status: t.status.clone(), title: t.title.clone(), project: t.project.clone(),
                rating: t.rating, rating_comment: t.rating_comment.clone(), rating_count: t.rating_count, field, excerpt, score,
            });
        }
        Ok(SearchResult { total, shown: hits.len(), limit, partial, hits })
    }
}

/// The filters after `prepare_filters`: dates in the stored format, ids in canonical form.
struct Prepared {
    created_after: Option<String>,
    created_before: Option<String>,
    updated_after: Option<String>,
    finished_after: Option<String>,
    finished_before: Option<String>,
    found_in: Option<String>,
    parent: Option<String>,
    tags: Vec<String>,
}
