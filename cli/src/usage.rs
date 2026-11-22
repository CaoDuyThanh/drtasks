//! Counting tokens: how much a session spent, read from the Claude Code transcript of ITS OWN
//! session. Only the CLI counts, never the agent; the server (in Docker) cannot see the file and
//! must not.
//!
//! The transcript is `<config dir>/projects/<project folder>/<session id>.jsonl` (the session id is
//! `CLAUDE_CODE_SESSION_ID`, validated as a UUID, so no path can leave the `projects` folder). Its
//! lines are JSON; an assistant line carries `message.id`, `message.model` and `message.usage`
//! (`output_tokens`, `input_tokens`, `cache_creation_input_tokens`, `cache_read_input_tokens`).
//! One API message can be on several lines (one per content block) with identical usage, so each
//! `message.id` is counted once; `<synthetic>` messages (errors Claude Code made up) are skipped.
//! The work of sub-agents is written to `<session id>/subagents/agent-*.jsonl` in the same format
//! with message ids of their own, and is counted too. A context compaction adds lines of other
//! types and nothing else (the summarising call itself is not recorded as a message, so it is not
//! in the totals: they are a lower bound).
//!
//! Only the bytes added since the last read are read, and only complete lines (a line that is still
//! being written waits for its newline). If a file got shorter it is read again from the start.
//! Message content is parsed past and never kept, shown or logged. A missing or unreadable
//! transcript, an unknown format or no session id is `None`: UNKNOWN, never 0.

use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// The four kinds of tokens, kept apart: over 99% of the volume is the model re-reading its
/// context (cache reads), so one total would mostly measure how long a session ran.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Counts {
    pub output: u64,
    pub input: u64,
    pub cache_write: u64,
    pub cache_read: u64,
}

/// What a read found: the totals of the session so far and the last model seen.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub counts: Counts,
    pub model: Option<String>,
}

/// A session id is a UUID: 36 characters, hex digits and four dashes. Anything else (a path, `..`,
/// a different length) is refused before it can become part of a path.
pub fn valid_session_id(id: &str) -> bool {
    let b = id.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// The Claude Code config folder: `CLAUDE_CONFIG_DIR`, else `<home>/.claude`.
pub fn config_dir_for(env_config: Option<String>, home: Option<String>) -> Option<PathBuf> {
    crate::title::config_dir_from(env_config, home)
}

fn is_plain_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).map(|m| m.file_type().is_file()).unwrap_or(false)
}

/// `<config dir>/projects/*/<session id>.jsonl` for a valid id; a symlink is not a transcript.
pub fn find_transcript(config_dir: &Path, session_id: &str) -> Option<PathBuf> {
    if !valid_session_id(session_id) {
        return None;
    }
    for entry in std::fs::read_dir(config_dir.join("projects")).ok()?.flatten() {
        let candidate = entry.path().join(format!("{session_id}.jsonl"));
        if is_plain_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

#[derive(Deserialize)]
struct Line {
    timestamp: Option<String>,
    message: Option<Msg>,
}

#[derive(Deserialize)]
struct Msg {
    id: Option<String>,
    model: Option<String>,
    usage: Option<Usage>,
}

#[derive(Deserialize)]
struct Usage {
    output_tokens: Option<u64>,
    input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
    cache_creation: Option<CacheCreation>,
}

/// How much was written to the cache, by lifetime of the entry.
#[derive(Deserialize)]
struct CacheCreation {
    ephemeral_1h_input_tokens: Option<u64>,
    ephemeral_5m_input_tokens: Option<u64>,
}

/// What the transcript says about the prompt cache of the session (numbers only).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CacheState {
    /// Seconds an entry lives (3600 or 300), from the latest message that wrote to the cache.
    pub lifetime: Option<u64>,
    /// Epoch seconds of the latest model call of the session (its own, not a sub-agent's).
    pub last_call: Option<f64>,
}

/// `2026-11-18T10:29:57.720Z` as seconds since the epoch; `None` for anything else.
pub fn parse_iso_epoch(s: &str) -> Option<f64> {
    let (date, time) = s.split_once('T')?;
    let time = time.strip_suffix('Z')?;
    let mut d = date.split('-');
    let (y, m, day): (i64, i64, i64) = (d.next()?.parse().ok()?, d.next()?.parse().ok()?, d.next()?.parse().ok()?);
    if d.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&day) {
        return None;
    }
    let mut t = time.split(':');
    let (h, mi): (i64, i64) = (t.next()?.parse().ok()?, t.next()?.parse().ok()?);
    let sec: f64 = t.next()?.parse().ok()?;
    if t.next().is_some() || !(0..24).contains(&h) || !(0..60).contains(&mi) || !(0.0..61.0).contains(&sec) {
        return None;
    }
    // days since 1970-01-01 (the civil-from-days algorithm, inverted)
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some((days * 86_400 + h * 3600 + mi * 60) as f64 + sec)
}

/// Follows one session. Keep it for the life of the process: each `read` looks at what was
/// appended since the previous one.
pub struct Counter {
    config_dir: Option<PathBuf>,
    session_id: Option<String>,
    main: Option<PathBuf>,
    /// How far each file was read (always just after a newline).
    offsets: HashMap<PathBuf, u64>,
    seen: HashSet<String>,
    counts: Counts,
    model: Option<String>,
    /// Lines of the main file that look like JSON objects: none in a non-empty file means the format
    /// is not the one this module knows.
    json_lines: u64,
    /// The latest model call of the session and the lifetime of its prompt cache (main file only).
    last_call: Option<f64>,
    lifetime: Option<u64>,
}

impl fmt::Debug for Counter {
    // never a path, never text
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Counter").field("counts", &self.counts).field("model", &self.model).finish()
    }
}

impl Counter {
    pub fn new(config_dir: Option<PathBuf>, session_id: Option<String>) -> Counter {
        Counter {
            config_dir,
            session_id: session_id.filter(|id| valid_session_id(id)),
            main: None,
            offsets: HashMap::new(),
            seen: HashSet::new(),
            counts: Counts::default(),
            model: None,
            json_lines: 0,
            last_call: None,
            lifetime: None,
        }
    }

    /// The counter of the session this process runs in (`CLAUDE_CODE_SESSION_ID`, the config folder
    /// from `CLAUDE_CONFIG_DIR` or HOME).
    pub fn from_env() -> Counter {
        let env = |k: &str| std::env::var(k).ok();
        Counter::new(config_dir_for(env("CLAUDE_CONFIG_DIR"), env("HOME")), crate::config::session_key())
    }

    /// What the transcript says about the prompt cache (after a `read`).
    pub fn cache(&self) -> CacheState {
        CacheState { lifetime: self.lifetime, last_call: self.last_call }
    }

    #[cfg(test)]
    pub fn bytes_read(&self) -> u64 {
        self.offsets.values().sum()
    }

    fn reset(&mut self) {
        self.offsets.clear();
        self.seen.clear();
        self.counts = Counts::default();
        self.model = None;
        self.json_lines = 0;
        self.last_call = None;
        self.lifetime = None;
    }

    /// The totals of the session so far, or `None` when they cannot be known.
    pub fn read(&mut self) -> Option<Reading> {
        let session_id = self.session_id.clone()?;
        let config_dir = self.config_dir.clone()?;
        let main = match &self.main {
            Some(p) if is_plain_file(p) => p.clone(),
            _ => {
                let p = find_transcript(&config_dir, &session_id)?;
                self.main = Some(p.clone());
                p
            }
        };
        let mut files = vec![main.clone()];
        if let Some(dir) = main.parent() {
            if let Ok(entries) = std::fs::read_dir(dir.join(&session_id).join("subagents")) {
                let mut subs: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|e| e == "jsonl") && is_plain_file(p))
                    .collect();
                subs.sort();
                files.extend(subs);
            }
        }
        // a file that got shorter was rewritten: start the whole count again from the files as they are
        let shrunk = files.iter().any(|f| {
            let len = std::fs::metadata(f).map(|m| m.len()).unwrap_or(0);
            self.offsets.get(f).is_some_and(|off| len < *off)
        });
        if shrunk {
            self.reset();
        }
        let main_len = std::fs::metadata(&main).ok()?.len();
        for f in &files {
            if self.ingest(f, f == &main).is_none() && f == &main {
                return None; // the transcript cannot be read
            }
        }
        if main_len > 0 && self.json_lines == 0 {
            return None; // not a format this module knows
        }
        Some(Reading { counts: self.counts, model: self.model.clone() })
    }

    /// Read the complete lines added to `path` since the last time.
    fn ingest(&mut self, path: &Path, is_main: bool) -> Option<()> {
        let mut file = std::fs::File::open(path).ok()?;
        let offset = *self.offsets.get(path).unwrap_or(&0);
        file.seek(SeekFrom::Start(offset)).ok()?;
        let mut reader = BufReader::new(file);
        let mut pos = offset;
        let mut buf = Vec::new();
        loop {
            buf.clear();
            let n = reader.read_until(b'\n', &mut buf).ok()?;
            if n == 0 || buf.last() != Some(&b'\n') {
                break; // the end, or a line that is still being written
            }
            pos += n as u64;
            self.line(&buf, is_main);
        }
        self.offsets.insert(path.to_path_buf(), pos);
        Some(())
    }

    fn line(&mut self, raw: &[u8], is_main: bool) {
        let text = raw.trim_ascii();
        if text.is_empty() {
            return;
        }
        if is_main && text.first() == Some(&b'{') && text.last() == Some(&b'}') {
            self.json_lines += 1;
        }
        // cheap filter: most lines carry no usage
        if !contains(text, b"\"usage\"") {
            return;
        }
        let Ok(parsed) = serde_json::from_slice::<Line>(text) else { return };
        let Some(msg) = parsed.message else { return };
        let (Some(id), Some(u)) = (msg.id, msg.usage) else { return };
        if u.output_tokens.is_none() && u.input_tokens.is_none() && u.cache_creation_input_tokens.is_none() && u.cache_read_input_tokens.is_none() {
            return;
        }
        if msg.model.as_deref() == Some("<synthetic>") {
            return;
        }
        if is_main {
            // the prompt cache of the session itself (a sub-agent has its own): the latest call, and
            // the lifetime from the latest message that wrote to the cache (a message that only
            // read it says nothing about the tier). Every line counts here, a repeated message too.
            if let Some(t) = parsed.timestamp.as_deref().and_then(parse_iso_epoch) {
                self.last_call = Some(self.last_call.map_or(t, |old| old.max(t)));
            }
            if let Some(c) = &u.cache_creation {
                if c.ephemeral_1h_input_tokens.unwrap_or(0) > 0 {
                    self.lifetime = Some(3600);
                } else if c.ephemeral_5m_input_tokens.unwrap_or(0) > 0 {
                    self.lifetime = Some(300);
                }
            }
        }
        if !self.seen.insert(id) {
            return;
        }
        self.counts.output += u.output_tokens.unwrap_or(0);
        self.counts.input += u.input_tokens.unwrap_or(0);
        self.counts.cache_write += u.cache_creation_input_tokens.unwrap_or(0);
        self.counts.cache_read += u.cache_read_input_tokens.unwrap_or(0);
        if let Some(m) = msg.model.filter(|m| !m.is_empty()) {
            self.model = Some(m);
        }
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

// ---------- reporting to the server ----------

use crate::client::Client;
use crate::config::Config;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The body of a report: the four counts and the model, for `POST .../segments/...` and for the
/// `usage` field of `complete`, `release`, `progress`, `approve`, `reject` and `release-review`.
pub fn usage_json(r: &Reading) -> Value {
    json!({
        "output": r.counts.output,
        "input": r.counts.input,
        "cache_write": r.counts.cache_write,
        "cache_read": r.counts.cache_read,
        "model": r.model,
    })
}

/// The current counts of this session as a report, or `None` when they are unknown (then nothing is
/// sent: the server keeps NULL, shown as n/a).
pub fn current_usage() -> Option<Value> {
    if let Some((thread_id, home)) = CODEX_USAGE_SOURCE.with(|source| source.borrow().clone()) {
        return crate::codex_usage::read_thread(&thread_id, Some(&home)).map(|counts| counts.usage_json(None));
    }
    // The Codex bridge reports periodic absolute snapshots. A CLI action run from a Codex shell
    // also has the caller thread id, so its final action snapshot can include work since the last
    // bridge tick. The MCP process does not inherit this variable; its per-call thread context is
    // handled above instead.
    if let Some(thread_id) = std::env::var("CODEX_THREAD_ID").ok() {
        if let Some(counts) = crate::codex_usage::read_thread(&thread_id, None) {
            return Some(counts.usage_json(None));
        }
    }
    Counter::from_env().read().map(|r| usage_json(&r))
}

thread_local! {
    static CODEX_USAGE_SOURCE: std::cell::RefCell<Option<(String, PathBuf)>> = const { std::cell::RefCell::new(None) };
}

/// Run an MCP tool with its caller's Codex thread as the final usage source for task actions.
/// The thread is supplied per MCP call; the MCP process environment is not a trusted identity source.
pub fn with_codex_usage_source<T>(thread_id: Option<&str>, f: impl FnOnce() -> T) -> T {
    let home = thread_id
        .filter(|id| crate::codex_usage::valid_thread_id(id))
        .and_then(|_| crate::codex_usage::codex_home_from(std::env::var("CODEX_HOME").ok().as_deref(), std::env::var("HOME").ok().as_deref()));
    let source = thread_id.zip(home).map(|(id, home)| (id.to_string(), home));
    with_codex_usage_source_at(source, f)
}

fn with_codex_usage_source_at<T>(source: Option<(String, PathBuf)>, f: impl FnOnce() -> T) -> T {
    CODEX_USAGE_SOURCE.with(|cell| {
        let old = cell.replace(source);
        let result = f();
        cell.replace(old);
        result
    })
}

/// Final snapshot fields for an action that closes the current segment. An unnamed MCP owner
/// override carries the Claude native key so the server can match it to the open segment owner.
/// The server ignores a key that does not resolve to that segment's owner.
pub fn decision_usage_payload(name: Option<&str>, session_key: Option<&str>, reading: Option<&Reading>) -> Value {
    json!({
        "usage": reading.map(usage_json),
        "session_key": if name.is_none() { session_key } else { None },
    })
}

pub fn current_decision_usage(name: Option<&str>) -> Value {
    let reading = Counter::from_env().read();
    decision_usage_payload(name, crate::config::session_key().as_deref(), reading.as_ref())
}

/// What to send and when: the counts only when they changed since the last report the server
/// accepted (a report that failed stays due).
pub struct Reporting {
    counter: Counter,
    last_sent: Option<Counts>,
}

impl Reporting {
    pub fn new(counter: Counter) -> Reporting {
        Reporting { counter, last_sent: None }
    }

    /// Read the transcript; `Some` when there is something new to send.
    pub fn due(&mut self) -> Option<Reading> {
        let r = self.counter.read()?;
        if self.last_sent == Some(r.counts) {
            None
        } else {
            Some(r)
        }
    }

    /// The server took this report.
    pub fn sent(&mut self, r: &Reading) {
        self.last_sent = Some(r.counts);
    }
}

fn post_report(client: &Client, id: &str, name: &str, what: &str, r: &Reading) -> bool {
    client.post(&format!("/api/tasks/{id}/segments/{what}"), json!({"name": name, "usage": usage_json(r)})).is_ok()
}

/// Right after a pick (`wait`): the start snapshot of the segment the server just opened. Silent:
/// no transcript means no start, and the segment stays unknown (n/a).
pub fn report_start(client: &Client, id: &str, name: &str) {
    if let Some(r) = Counter::from_env().read() {
        let _ = post_report(client, id, name, "start", &r);
    }
}

/// Runs beside a `hold`: every `every` it sends the counts of the session if they changed, and
/// `finish` takes the final snapshot when the hold ends. Every failure is silent.
pub struct Reporter {
    state: Arc<Mutex<Reporting>>,
    client: Client,
    id: String,
    name: String,
}

pub fn spawn_reporter(cfg: &Config, id: &str, name: &str, every: Duration) -> Reporter {
    let state = Arc::new(Mutex::new(Reporting::new(Counter::from_env())));
    let thread_state = state.clone();
    let (cfg2, id2, name2) = (cfg.clone(), id.to_string(), name.to_string());
    std::thread::spawn(move || {
        let client = Client::new(&cfg2, Duration::from_secs(30));
        loop {
            std::thread::sleep(every);
            let mut st = thread_state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(r) = st.due() {
                if post_report(&client, &id2, &name2, "update", &r) {
                    st.sent(&r);
                }
            }
        }
    });
    Reporter { state, client: Client::new(cfg, Duration::from_secs(30)), id: id.to_string(), name: name.to_string() }
}

impl Reporter {
    /// The final snapshot of a hold that ends (a ping, a note, a completion, a timeout). When the
    /// segment is already closed the server refuses it and nothing happens.
    pub fn finish(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(r) = st.due() {
            if post_report(&self.client, &self.id, &self.name, "update", &r) {
                st.sent(&r);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::{Path, PathBuf};

    const ID: &str = "c75c631b-d925-40e4-b69b-264f807b1750";

    fn scratch(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let p = std::env::temp_dir().join(format!("drtasks-usage-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    /// One assistant line of a Claude Code transcript (only what counting needs, plus text that must
    /// never be read: the module may not keep or print it).
    fn line(id: &str, model: &str, out: u64, inp: u64, cw: u64, cr: u64) -> String {
        format!(
            r#"{{"type":"assistant","uuid":"u-{id}","message":{{"id":"{id}","model":"{model}","role":"assistant","content":[{{"type":"text","text":"SECRET-TEXT {id}"}}],"usage":{{"input_tokens":{inp},"cache_creation_input_tokens":{cw},"cache_read_input_tokens":{cr},"output_tokens":{out},"iterations":[{{"input_tokens":{inp}}}]}}}}}}"#
        )
    }

    /// `<config dir>/projects/<folder>/<id>.jsonl` with these lines (each ended by a newline).
    fn transcript(root: &Path, lines: &[String]) -> (PathBuf, PathBuf) {
        let cfg = root.join(".claude");
        let dir = cfg.join("projects/-media-thanh-data-Projects-demo");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(format!("{ID}.jsonl"));
        let mut f = std::fs::File::create(&file).unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
        (cfg, file)
    }

    fn append(file: &Path, text: &str) {
        let mut f = std::fs::OpenOptions::new().append(true).open(file).unwrap();
        f.write_all(text.as_bytes()).unwrap();
    }

    fn counts(r: &Reading) -> [u64; 4] {
        [r.counts.output, r.counts.input, r.counts.cache_write, r.counts.cache_read]
    }

    #[test]
    fn a_codex_mcp_action_gets_its_final_snapshot_from_the_callers_thread() {
        let root = scratch("codex-final");
        let thread = "c75c631b-d925-40e4-b69b-264f807b1751";
        let dir = root.join("sessions/2026/11/22");
        std::fs::create_dir_all(&dir).unwrap();
        let rollout = dir.join(format!("rollout-2026-11-22T000000-{thread}.jsonl"));
        std::fs::write(
            &rollout,
            format!("{}\n{}\n", serde_json::json!({"timestamp":"2026-11-22T00:00:00Z","type":"session_meta","payload":{"id":thread,"cwd":"/fake"}}), r#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":200,"cached_input_tokens":80,"cache_write_input_tokens":0,"output_tokens":30,"reasoning_output_tokens":12,"total_tokens":230}}}}"#),
        )
        .unwrap();
        let usage = with_codex_usage_source_at(Some((thread.into(), root.clone())), current_usage).unwrap();
        assert_eq!(usage["output"], 30);
        assert_eq!(usage["input"], 120);
        assert_eq!(usage["cache_write"], 0);
        assert_eq!(usage["cache_read"], 80);
        assert!(usage["model"].is_null(), "the bridge's app-server reading supplies the segment model");
        let _ = std::fs::remove_dir_all(root);
    }

    fn counter(cfg: &Path) -> Counter {
        Counter::new(Some(cfg.to_path_buf()), Some(ID.to_string()))
    }

    #[test]
    fn it_adds_the_four_kinds_of_every_message_and_reports_the_last_model() {
        let root = scratch("basic");
        let (cfg, _) = transcript(&root, &[line("m1", "claude-a", 10, 1, 100, 1000), line("m2", "claude-b", 20, 2, 200, 2000)]);
        let r = counter(&cfg).read().expect("known");
        assert_eq!(counts(&r), [30, 3, 300, 3000]);
        assert_eq!(r.model.as_deref(), Some("claude-b"));
    }

    #[test]
    fn a_message_that_is_on_several_lines_counts_once() {
        let root = scratch("dups");
        let l = line("m1", "claude-a", 10, 1, 100, 1000);
        let (cfg, _) = transcript(&root, &[l.clone(), l.clone(), line("m2", "claude-a", 5, 0, 0, 50), l]);
        assert_eq!(counts(&counter(&cfg).read().unwrap()), [15, 1, 100, 1050]);
    }

    #[test]
    fn a_synthetic_message_is_skipped_and_is_never_the_model() {
        let root = scratch("synthetic");
        let (cfg, _) = transcript(&root, &[line("m1", "claude-a", 10, 1, 100, 1000), line("m2", "<synthetic>", 7, 7, 7, 7)]);
        let r = counter(&cfg).read().unwrap();
        assert_eq!(counts(&r), [10, 1, 100, 1000]);
        assert_eq!(r.model.as_deref(), Some("claude-a"));
    }

    #[test]
    fn lines_that_are_not_messages_with_usage_are_ignored() {
        let root = scratch("other");
        let (cfg, _) = transcript(
            &root,
            &[
                r#"{"type":"user","message":{"role":"user","content":"hello"}}"#.to_string(),
                r#"{"type":"system","subtype":"compact_boundary","compactMetadata":{"preTokens":970997}}"#.to_string(),
                r#"{"type":"assistant","message":{"id":"x","model":"claude-a","usage":{}}}"#.to_string(), // no counts
                r#"{"type":"assistant","message":{"model":"claude-a","usage":{"output_tokens":5,"input_tokens":1,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}}"#.to_string(), // no id: cannot be deduplicated
                r#"{"type":"queue-operation","operation":"enqueue"}"#.to_string(),
                line("m1", "claude-a", 3, 1, 2, 4),
            ],
        );
        assert_eq!(counts(&counter(&cfg).read().unwrap()), [3, 1, 2, 4]);
    }

    #[test]
    fn a_compaction_changes_nothing_but_adds_the_messages_after_it() {
        let root = scratch("compact");
        let (cfg, file) = transcript(&root, &[line("m1", "claude-a", 10, 1, 100, 900_000), line("m2", "claude-a", 10, 1, 100, 950_000)]);
        let mut c = counter(&cfg);
        assert_eq!(counts(&c.read().unwrap()), [20, 2, 200, 1_850_000]);
        // the boundary and the summary are lines of other types; the next message reads a much
        // smaller context: its numbers are simply added, the totals never go down
        append(&file, "{\"type\":\"system\",\"subtype\":\"compact_boundary\",\"compactMetadata\":{\"preTokens\":968678,\"postTokens\":17073}}\n");
        append(&file, "{\"type\":\"user\",\"isCompactSummary\":true,\"message\":{\"role\":\"user\",\"content\":\"summary\"}}\n");
        append(&file, &format!("{}\n", line("m3", "claude-a", 3, 2, 27_322, 27_918)));
        let after = c.read().unwrap();
        assert_eq!(counts(&after), [23, 4, 27_522, 1_877_918]);
    }

    #[test]
    fn it_reads_only_the_new_bytes_and_gets_the_same_total_as_a_fresh_read() {
        let root = scratch("incremental");
        let (cfg, file) = transcript(&root, &[line("m1", "claude-a", 10, 1, 100, 1000)]);
        let mut c = counter(&cfg);
        assert_eq!(counts(&c.read().unwrap()), [10, 1, 100, 1000]);
        assert_eq!(c.read().unwrap().counts, c.read().unwrap().counts, "nothing new: the same");
        let offset_before = c.bytes_read();
        append(&file, &format!("{}\n{}\n", line("m2", "claude-a", 5, 0, 0, 10), line("m1", "claude-a", 10, 1, 100, 1000)));
        let r = c.read().unwrap();
        assert_eq!(counts(&r), [15, 1, 100, 1010], "m1 again is not counted again");
        assert!(c.bytes_read() > offset_before);
        assert_eq!(counts(&counter(&cfg).read().unwrap()), counts(&r));
    }

    #[test]
    fn a_line_that_is_still_being_written_is_not_counted_and_not_lost() {
        let root = scratch("truncated");
        let (cfg, file) = transcript(&root, &[line("m1", "claude-a", 10, 1, 100, 1000)]);
        let mut c = counter(&cfg);
        let full = line("m2", "claude-a", 5, 1, 1, 1);
        let (head, tail) = full.split_at(full.len() / 2);
        append(&file, head); // the writer is in the middle of the line: no newline yet
        assert_eq!(counts(&c.read().unwrap()), [10, 1, 100, 1000], "half a line counts as nothing");
        assert_eq!(counts(&c.read().unwrap()), [10, 1, 100, 1000]);
        append(&file, tail);
        append(&file, "\n");
        assert_eq!(counts(&c.read().unwrap()), [15, 2, 101, 1001], "once it is complete it is counted, once");
        // a truncated last line of a finished file stays uncounted, and a later fresh read agrees
        append(&file, "{\"type\":\"assistant\",\"message\":{\"id\":\"m9\",\"usage\":{\"output_to");
        assert_eq!(counts(&counter(&cfg).read().unwrap()), [15, 2, 101, 1001]);
    }

    #[test]
    fn a_file_that_shrinks_is_read_again_from_the_start() {
        let root = scratch("shrink");
        let (cfg, file) = transcript(&root, &[line("m1", "claude-a", 10, 1, 100, 1000), line("m2", "claude-a", 20, 2, 200, 2000), line("m3", "claude-a", 30, 3, 300, 3000)]);
        let mut c = counter(&cfg);
        assert_eq!(counts(&c.read().unwrap()), [60, 6, 600, 6000]);
        std::fs::write(&file, format!("{}\n", line("n1", "claude-a", 7, 1, 1, 1))).unwrap();
        assert_eq!(counts(&c.read().unwrap()), [7, 1, 1, 1], "the new content only: what was counted before is dropped with the old file");
    }

    #[test]
    fn a_missing_file_a_missing_or_bad_session_id_and_no_config_dir_are_unknown_never_zero() {
        let root = scratch("unknown");
        let cfg = root.join(".claude");
        std::fs::create_dir_all(cfg.join("projects/-x")).unwrap();
        assert!(counter(&cfg).read().is_none(), "no transcript yet");
        let (cfg, _) = transcript(&root, &[line("m1", "claude-a", 1, 1, 1, 1)]);
        assert!(Counter::new(Some(cfg.clone()), None).read().is_none(), "no session id");
        assert!(Counter::new(None, Some(ID.to_string())).read().is_none(), "no config dir");
        for bad in ["", "not-a-uuid", "../../etc/passwd", "c75c631b-d925-40e4-b69b-264f807b1750/../x", "c75c631b-d925-40e4-b69b-264f807b175", "c75c631b-d925-40e4-b69b-264f807b17500", "c75c631b_d925_40e4_b69b_264f807b1750", "g75c631b-d925-40e4-b69b-264f807b1750", "c75c631b-d925-40e4-b69b-264f807b1750\\0", "..", "c75c631b-d925-40e4-b69b-264f807b1750.jsonl"] {
            assert!(!valid_session_id(bad), "{bad:?}");
            assert!(Counter::new(Some(cfg.clone()), Some(bad.to_string())).read().is_none(), "{bad:?}");
        }
        assert!(valid_session_id(ID));
        assert!(valid_session_id(&ID.to_uppercase()));
        // a transcript made unreadable is unknown too
        let (cfg2, file) = transcript(&scratch("garbage"), &["this is not json at all".to_string(), "{{{{ nor this".to_string()]);
        assert!(counter(&cfg2).read().is_none(), "an unknown format is unknown, not 0");
        let _ = file;
    }

    #[test]
    fn a_transcript_with_no_usage_yet_is_a_known_zero_but_an_empty_unreadable_one_is_not() {
        let root = scratch("fresh");
        let (cfg, _) = transcript(&root, &[r#"{"type":"queue-operation","operation":"enqueue"}"#.to_string(), r#"{"type":"user","message":{"role":"user","content":"hi"}}"#.to_string()]);
        assert_eq!(counts(&counter(&cfg).read().unwrap()), [0; 4], "a session that has made no API call yet has spent nothing");
        let (cfg, _) = transcript(&scratch("empty"), &[]);
        assert_eq!(counts(&counter(&cfg).read().unwrap()), [0; 4], "an empty file: nothing yet");
    }

    #[test]
    fn a_path_is_only_ever_built_under_the_projects_folder_from_a_valid_id() {
        let root = scratch("paths");
        let (cfg, file) = transcript(&root, &[line("m1", "claude-a", 1, 1, 1, 1)]);
        assert_eq!(find_transcript(&cfg, ID).as_deref(), Some(file.as_path()));
        assert!(find_transcript(&cfg, "../x").is_none());
        // a symlink as the transcript is not followed
        let link_dir = cfg.join("projects/-linked");
        std::fs::create_dir_all(&link_dir).unwrap();
        let other = "11111111-2222-3333-4444-555555555555";
        std::os::unix::fs::symlink(&file, link_dir.join(format!("{other}.jsonl"))).unwrap();
        assert!(find_transcript(&cfg, other).is_none(), "a symlink is not a transcript");
    }

    #[test]
    fn the_work_of_sub_agents_is_counted_too_and_a_new_one_that_appears_later() {
        let root = scratch("subagents");
        let (cfg, file) = transcript(&root, &[line("m1", "claude-a", 10, 1, 100, 1000)]);
        let sub = file.parent().unwrap().join(ID).join("subagents");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("agent-aaa.jsonl"), format!("{}\n{}\n", line("s1", "claude-b", 100, 10, 1000, 10000), line("s1", "claude-b", 100, 10, 1000, 10000))).unwrap();
        std::fs::write(sub.join("agent-aaa.meta.json"), r#"{"agentType":"x"}"#).unwrap(); // not a transcript
        let mut c = counter(&cfg);
        let r = c.read().unwrap();
        assert_eq!(counts(&r), [110, 11, 1100, 11000], "s1 counts once; the meta file is not read");
        // a sub-agent that starts later, and more lines in the first one
        std::fs::write(sub.join("agent-bbb.jsonl"), format!("{}\n", line("t1", "claude-b", 1, 1, 1, 1))).unwrap();
        append(&sub.join("agent-aaa.jsonl"), &format!("{}\n", line("s2", "claude-b", 5, 0, 0, 5)));
        assert_eq!(counts(&c.read().unwrap()), [116, 12, 1101, 11006]);
        // the same message id in the main file and in a sub-agent file counts once
        append(&file, &format!("{}\n", line("t1", "claude-a", 1, 1, 1, 1)));
        assert_eq!(counts(&c.read().unwrap()), [116, 12, 1101, 11006]);
        // a fresh counter gets the same total
        assert_eq!(counts(&counter(&cfg).read().unwrap()), [116, 12, 1101, 11006]);
    }

    #[test]
    fn message_text_is_never_kept_or_shown() {
        let root = scratch("secret");
        let (cfg, _) = transcript(&root, &[line("m1", "claude-a", 1, 1, 1, 1)]);
        let mut c = counter(&cfg);
        let r = c.read().unwrap();
        let shown = format!("{r:?} {:?}", c);
        assert!(!shown.contains("SECRET-TEXT"), "{shown}");
        assert!(!shown.contains(root.to_str().unwrap()), "no path in what can be printed: {shown}");
    }

    #[test]
    fn the_session_id_and_the_config_dir_come_from_the_environment() {
        assert_eq!(config_dir_for(Some("/custom/claude".into()), Some("/home/x".into())).unwrap(), PathBuf::from("/custom/claude"));
        assert_eq!(config_dir_for(None, Some("/home/x".into())).unwrap(), PathBuf::from("/home/x/.claude"));
        assert!(config_dir_for(None, None).is_none());
    }

    #[test]
    fn reporting_is_due_only_when_the_counts_changed_since_the_last_accepted_report() {
        let root = scratch("reporting");
        let (cfg, file) = transcript(&root, &[line("m1", "claude-a", 10, 1, 100, 1000)]);
        let mut rep = Reporting::new(counter(&cfg));
        let first = rep.due().expect("never sent: due");
        assert_eq!(counts(&first), [10, 1, 100, 1000]);
        assert!(rep.due().is_some(), "not confirmed (the server did not take it): still due");
        rep.sent(&first);
        assert!(rep.due().is_none(), "nothing changed: nothing is sent");
        assert!(rep.due().is_none());
        append(&file, &format!("{}\n", line("m2", "claude-a", 5, 0, 0, 10)));
        let second = rep.due().expect("grew: due");
        assert_eq!(counts(&second), [15, 1, 100, 1010]);
        rep.sent(&second);
        assert!(rep.due().is_none());
        // a message that is only another line of a known one changes nothing
        append(&file, &format!("{}\n", line("m2", "claude-a", 5, 0, 0, 10)));
        assert!(rep.due().is_none());
        // unknown is never due: nothing to send
        let mut none = Reporting::new(Counter::new(None, None));
        assert!(none.due().is_none());
    }

    #[test]
    fn a_report_carries_the_four_kinds_and_the_model_and_nothing_else() {
        let r = Reading { counts: Counts { output: 1, input: 2, cache_write: 3, cache_read: 4 }, model: Some("claude-a".into()) };
        let v = usage_json(&r);
        assert_eq!(v, serde_json::json!({"output": 1, "input": 2, "cache_write": 3, "cache_read": 4, "model": "claude-a"}));
    }

    #[test]
    fn unnamed_mcp_review_decision_sends_the_sample_transcript_snapshot_and_native_key() {
        let root = scratch("mcp-final-decision");
        let (cfg, _) = transcript(&root, &[line("m1", "claude-sonnet-5-5", 100, 10, 20, 1000)]);
        let reading = counter(&cfg).read().unwrap();
        let payload = decision_usage_payload(None, Some(ID), Some(&reading));
        assert_eq!(payload["session_key"], ID);
        assert_eq!(payload["usage"]["output"], 100);
        assert_eq!(payload["usage"]["input"], 10);
        assert_eq!(payload["usage"]["cache_write"], 20);
        assert_eq!(payload["usage"]["cache_read"], 1000);
        assert_eq!(payload["usage"]["model"], "claude-sonnet-5-5");

        let named = decision_usage_payload(Some("rev-1"), Some(ID), Some(&reading));
        assert!(named["session_key"].is_null(), "named CLI decisions keep the existing name-based path");
        assert_eq!(named["usage"]["output"], 100);
    }

    fn line_at(id: &str, ts: &str, one_hour: u64, five_min: u64, cr: u64) -> String {
        format!(
            r#"{{"type":"assistant","timestamp":"{ts}","message":{{"id":"{id}","model":"claude-a","content":[{{"type":"text","text":"SECRET"}}],"usage":{{"input_tokens":1,"output_tokens":2,"cache_creation_input_tokens":{w},"cache_read_input_tokens":{cr},"cache_creation":{{"ephemeral_1h_input_tokens":{one_hour},"ephemeral_5m_input_tokens":{five_min}}}}}}}}}"#,
            w = one_hour + five_min
        )
    }

    #[test]
    fn the_lifetime_comes_from_the_latest_message_that_wrote_to_the_cache_and_the_call_time_from_the_latest_message() {
        let root = scratch("cachestate");
        let (cfg, file) = transcript(
            &root,
            &[
                line_at("m1", "2026-11-18T08:00:00.000Z", 0, 500, 10), // a 5-minute write
                line_at("m2", "2026-11-18T09:00:00.000Z", 700, 0, 20), // a 1-hour write: the lifetime is 1 h
                line_at("m3", "2026-11-18T09:30:00.250Z", 0, 0, 30),   // only reads: says nothing about the tier
            ],
        );
        let mut c = counter(&cfg);
        c.read().unwrap();
        let st = c.cache();
        assert_eq!(st.lifetime, Some(3600), "m3 only read the cache: m2 decides");
        assert_eq!(st.last_call, Some(parse_iso_epoch("2026-11-18T09:30:00.250Z").unwrap()));
        // a later 5-minute write changes the lifetime
        append(&file, &format!("{}\n", line_at("m4", "2026-11-18T09:40:00.000Z", 0, 900, 5)));
        c.read().unwrap();
        assert_eq!(c.cache().lifetime, Some(300));
        assert_eq!(c.cache().last_call, Some(parse_iso_epoch("2026-11-18T09:40:00.000Z").unwrap()));
    }

    #[test]
    fn no_cache_write_and_no_timestamp_are_unknown_not_a_guess() {
        let root = scratch("cacheunknown");
        let (cfg, _) = transcript(&root, &[line_at("m1", "2026-11-18T09:00:00.000Z", 0, 0, 10), line("m2", "claude-a", 1, 1, 1, 1)]);
        let mut c = counter(&cfg);
        c.read().unwrap();
        assert_eq!(c.cache().lifetime, None, "nothing was ever written to the cache in what was read");
        // `line` has no timestamp, line_at has: the call time is the one that has it
        assert_eq!(c.cache().last_call, Some(parse_iso_epoch("2026-11-18T09:00:00.000Z").unwrap()));
        let c2 = Counter::new(None, None);
        assert_eq!(c2.cache(), CacheState { lifetime: None, last_call: None });
    }

    #[test]
    fn synthetic_messages_and_sub_agents_do_not_move_the_cache_state() {
        let root = scratch("cachesub");
        let (cfg, file) = transcript(&root, &[line_at("m1", "2026-11-18T09:00:00.000Z", 100, 0, 1)]);
        let sub = file.parent().unwrap().join(ID).join("subagents");
        std::fs::create_dir_all(&sub).unwrap();
        // a sub-agent's later call is the sub-agent's own cache, not this session's
        std::fs::write(sub.join("agent-a.jsonl"), format!("{}\n", line_at("s1", "2026-11-18T10:00:00.000Z", 0, 100, 1))).unwrap();
        append(&file, &format!("{}\n", r#"{"type":"assistant","timestamp":"2026-11-18T11:00:00.000Z","message":{"id":"x","model":"<synthetic>","usage":{"output_tokens":0,"input_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}}"#));
        let mut c = counter(&cfg);
        c.read().unwrap();
        let st = c.cache();
        assert_eq!(st.lifetime, Some(3600));
        assert_eq!(st.last_call, Some(parse_iso_epoch("2026-11-18T09:00:00.000Z").unwrap()));
    }

    #[test]
    fn iso_timestamps_become_epoch_seconds() {
        assert_eq!(parse_iso_epoch("1970-01-01T00:00:00Z"), Some(0.0));
        assert_eq!(parse_iso_epoch("1970-01-02T00:00:01.500Z"), Some(86401.5));
        assert_eq!(parse_iso_epoch("2000-03-01T00:00:00.000Z"), Some(951_868_800.0));
        assert_eq!(parse_iso_epoch("2026-11-18T10:29:57.720Z"), Some(1_794_997_797.72));
        assert_eq!(parse_iso_epoch("2024-02-29T12:00:00Z"), Some(1_709_208_000.0), "a leap day");
        for bad in ["", "yesterday", "2026-13-01T00:00:00Z", "2026-11-18 10:00:00", "2026-11-18T25:00:00Z", "2026-11-18"] {
            assert_eq!(parse_iso_epoch(bad), None, "{bad:?}");
        }
    }
}
