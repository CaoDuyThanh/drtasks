//! Codex rollout token counts. These are cumulative thread snapshots, so reporting the absolute
//! values lets the server subtract the pick-time baseline and safely accept the same snapshot again.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TokenCounts {
    pub output: u64,
    pub input: u64,
    pub cache_write: u64,
    pub cache_read: u64,
}

impl TokenCounts {
    fn from_codex_usage(usage: &Value) -> Option<Self> {
        let input_total = usage.get("input_tokens")?.as_u64()?;
        let cache_read = usage.get("cached_input_tokens")?.as_u64()?;
        let output = usage.get("output_tokens")?.as_u64()?;
        let cache_write = usage
            .get("cache_write_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let input = input_total.checked_sub(cache_read)?;
        if let Some(total) = usage.get("total_tokens").and_then(Value::as_u64) {
            if input_total.checked_add(output)? != total {
                return None;
            }
        }
        // `reasoning_output_tokens` is already included in `output_tokens` (`total_tokens` is
        // input + output), so adding it would count the same generated tokens twice.
        Some(Self {
            output,
            input,
            cache_write,
            cache_read,
        })
    }

    pub fn usage_json(self, model: Option<&str>) -> Value {
        json!({"output": self.output, "input": self.input, "cache_write": self.cache_write, "cache_read": self.cache_read, "model": model})
    }

    pub fn growth_since(self, start: Self) -> Option<Self> {
        Some(Self {
            output: self.output.checked_sub(start.output)?,
            input: self.input.checked_sub(start.input)?,
            cache_write: self.cache_write.checked_sub(start.cache_write)?,
            cache_read: self.cache_read.checked_sub(start.cache_read)?,
        })
    }
}

/// State saved in the bridge file for a picked Codex task. Counts are absolute thread snapshots;
/// the server owns the baseline and computes this segment's growth.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SegmentReport {
    pub task: String,
    pub start: Option<TokenCounts>,
    pub last: Option<TokenCounts>,
    pub last_reported_at: Option<u64>,
    pub start_sent: bool,
}

impl SegmentReport {
    pub fn should_update(&self, current: TokenCounts, now: u64, every: u64) -> bool {
        let (Some(start), Some(last), Some(last_at)) =
            (self.start, self.last, self.last_reported_at)
        else {
            return false;
        };
        self.start_sent
            && now.saturating_sub(last_at) >= every
            && current.growth_since(start).is_some()
            && current.growth_since(last).is_some_and(|g| {
                g.output > 0 || g.input > 0 || g.cache_write > 0 || g.cache_read > 0
            })
    }
}

/// Latest cumulative Codex thread usage in rollout lines, or `None` when the format/counts are unknown.
#[cfg(test)]
pub fn parse_rollout_lines(lines: &str) -> Option<TokenCounts> {
    let mut latest = None;
    for line in lines.lines() {
        if let Some(snapshot) = snapshot_record(line) {
            latest = snapshot;
        }
    }
    latest
}

/// `None` means an unrelated record; `Some(None)` means a token record with unusable counts.
fn snapshot_record(line: &str) -> Option<Option<TokenCounts>> {
    let value: Value = serde_json::from_str(line).ok()?;
    let payload = &value["payload"];
    match value["type"].as_str()? {
        "event_msg" if payload["type"] == "token_count" => Some(TokenCounts::from_codex_usage(
            &payload["info"]["total_token_usage"],
        )),
        "token_usage_record" => Some(TokenCounts::from_codex_usage(
            &payload["thread_token_usage"],
        )),
        _ => None,
    }
}

pub fn valid_thread_id(id: &str) -> bool {
    let b = id.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

pub fn codex_home_from(env_home: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    env_home
        .filter(|p| !p.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            home.filter(|p| !p.trim().is_empty())
                .map(|p| PathBuf::from(p).join(".codex"))
        })
}

fn find_rollout(codex_home: &Path, thread_id: &str) -> Option<PathBuf> {
    if !valid_thread_id(thread_id) {
        return None;
    }
    let suffix = format!("-{thread_id}.jsonl");
    let mut dirs = vec![codex_home.join("sessions")];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                dirs.push(path);
            } else if kind.is_file() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.starts_with("rollout-") && name.ends_with(&suffix) {
                    return Some(path);
                }
            }
        }
    }
    None
}

/// An incremental reader for one Codex thread. A bridge restart scans the file once to recover the
/// latest cumulative snapshot; re-reading the same snapshot is harmless because the server stores absolutes.
#[derive(Debug)]
pub struct Reader {
    thread_id: String,
    codex_home: PathBuf,
    path: Option<PathBuf>,
    offset: u64,
    latest: Option<TokenCounts>,
}

impl Reader {
    pub fn new(thread_id: impl Into<String>, codex_home: PathBuf) -> Reader {
        Reader {
            thread_id: thread_id.into(),
            codex_home,
            path: None,
            offset: 0,
            latest: None,
        }
    }

    pub fn read(&mut self) -> Option<TokenCounts> {
        if !valid_thread_id(&self.thread_id) {
            return None;
        }
        let path = match &self.path {
            Some(path) if path.is_file() => path.clone(),
            _ => {
                let path = find_rollout(&self.codex_home, &self.thread_id)?;
                self.path = Some(path.clone());
                path
            }
        };
        let len = std::fs::metadata(&path).ok()?.len();
        if len < self.offset {
            self.offset = 0;
            self.latest = None;
        }
        let mut file = std::fs::File::open(path).ok()?;
        file.seek(SeekFrom::Start(self.offset)).ok()?;
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        let mut offset = self.offset;
        loop {
            line.clear();
            let n = reader.read_until(b'\n', &mut line).ok()?;
            if n == 0 || line.last() != Some(&b'\n') {
                break;
            }
            offset += n as u64;
            if let Ok(text) = std::str::from_utf8(&line) {
                if let Some(snapshot) = snapshot_record(text.trim()) {
                    self.latest = snapshot;
                }
            }
        }
        self.offset = offset;
        self.latest
    }
}

pub fn read_thread(thread_id: &str, codex_home: Option<&Path>) -> Option<TokenCounts> {
    let home = codex_home.map(Path::to_path_buf).or_else(|| {
        codex_home_from(
            std::env::var("CODEX_HOME").ok().as_deref(),
            std::env::var("HOME").ok().as_deref(),
        )
    })?;
    Reader::new(thread_id, home).read()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Sanitized numeric fixtures copied from real Codex `event_msg/token_count` and
    // `token_usage_record` entries; IDs and timestamps are synthetic.
    const TOKEN_COUNT: &str = r#"{"timestamp":"2026-11-22T00:00:00Z","ordinal":1,"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":19261,"cached_input_tokens":6784,"cache_write_input_tokens":0,"output_tokens":140,"reasoning_output_tokens":79,"total_tokens":19401},"total_token_usage":{"input_tokens":19261,"cached_input_tokens":6784,"cache_write_input_tokens":0,"output_tokens":140,"reasoning_output_tokens":79,"total_tokens":19401},"model_context_window":258400}}}"#;
    const TOKEN_USAGE_RECORD: &str = r#"{"timestamp":"2026-11-22T00:00:01Z","ordinal":2,"type":"token_usage_record","payload":{"thread_id":"fake-thread","turn_id":"fake-turn","usage":{"input_tokens":29069,"cached_input_tokens":6784,"cache_write_input_tokens":0,"output_tokens":39,"reasoning_output_tokens":10,"total_tokens":29108},"turn_token_usage":{"input_tokens":1169900,"cached_input_tokens":1109120,"cache_write_input_tokens":0,"output_tokens":4874,"reasoning_output_tokens":2810,"total_tokens":1174774},"thread_token_usage":{"input_tokens":48330,"cached_input_tokens":13568,"cache_write_input_tokens":0,"output_tokens":179,"reasoning_output_tokens":89,"total_tokens":48509}}}"#;

    fn counts(output: u64, input: u64, cache_write: u64, cache_read: u64) -> TokenCounts {
        TokenCounts {
            output,
            input,
            cache_write,
            cache_read,
        }
    }

    #[test]
    fn rollout_snapshots_use_cumulative_thread_usage_and_map_four_token_kinds() {
        let text = format!("{TOKEN_COUNT}\n{TOKEN_USAGE_RECORD}\n");
        let snapshot = parse_rollout_lines(&text).expect("a cumulative thread snapshot");
        assert_eq!(snapshot, counts(179, 34_762, 0, 13_568));
        assert_eq!(
            snapshot.usage_json(Some("codex-model")),
            json!({"output":179,"input":34762,"cache_write":0,"cache_read":13568,"model":"codex-model"})
        );
        let start = parse_rollout_lines(TOKEN_COUNT).unwrap();
        assert_eq!(
            snapshot.growth_since(start),
            Some(counts(39, 22_285, 0, 6_784))
        );
    }

    #[test]
    fn empty_unknown_or_incomplete_rollouts_stay_unknown_not_zero() {
        assert_eq!(parse_rollout_lines(""), None);
        assert_eq!(
            parse_rollout_lines("{\"type\":\"event_msg\",\"payload\":{\"type\":\"other\"}}\n"),
            None
        );
        assert_eq!(
            parse_rollout_lines(
                "{\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"total_token_usage\":{\"input_tokens\":10}}}}\n"
            ),
            None
        );
    }

    #[test]
    fn persisted_absolute_snapshots_make_a_bridge_restart_idempotent() {
        let start = counts(100, 200, 0, 300);
        let last = counts(110, 220, 0, 330);
        let report = SegmentReport {
            task: "T-1".into(),
            start: Some(start),
            last: Some(last),
            last_reported_at: Some(100),
            start_sent: true,
        };
        let after_restart: SegmentReport =
            serde_json::from_value(serde_json::to_value(&report).unwrap()).unwrap();
        assert!(
            !after_restart.should_update(last, 200, 60),
            "the same absolute snapshot is not growth"
        );
        assert!(after_restart.should_update(counts(111, 221, 0, 331), 200, 60));
        assert!(
            !after_restart.should_update(counts(111, 221, 0, 331), 159, 60),
            "the minute has not elapsed"
        );
        assert_eq!(
            counts(99, 220, 0, 331).growth_since(start),
            None,
            "a lower/replaced file cannot count backward"
        );
        let unknown = SegmentReport {
            task: "T-2".into(),
            start: None,
            last: None,
            last_reported_at: None,
            start_sent: false,
        };
        assert!(
            !unknown.should_update(counts(1, 1, 0, 1), 1000, 60),
            "no pick snapshot must stay unknown, never zero"
        );
    }

    #[test]
    fn rollout_reader_waits_for_complete_lines_and_restarts_from_the_cumulative_snapshot() {
        let root = std::env::temp_dir().join(format!(
            "drtasks-codex-usage-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let day = root.join("sessions/2026/11/22");
        std::fs::create_dir_all(&day).unwrap();
        let thread = "c75c631b-d925-40e4-b69b-264f807b1752";
        let file = day.join(format!("rollout-2026-11-22T000000-{thread}.jsonl"));
        std::fs::write(&file, format!("{TOKEN_COUNT}\n")).unwrap();
        let mut reader = Reader::new(thread, root.clone());
        let first = reader.read().unwrap();
        assert_eq!(first, counts(140, 12_477, 0, 6_784));
        use std::io::Write;
        let mut append = std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap();
        write!(append, "{TOKEN_USAGE_RECORD}").unwrap();
        assert_eq!(reader.read(), Some(first), "an unfinished line is ignored");
        writeln!(append).unwrap();
        let second = reader.read().unwrap();
        assert_eq!(second, counts(179, 34_762, 0, 13_568));
        assert_eq!(
            Reader::new(thread, root.clone()).read(),
            Some(second),
            "a restart recovers the same absolute snapshot"
        );
        assert_eq!(
            Reader::new("not-a-uuid", root.clone()).read(),
            None,
            "invalid IDs never cause a directory scan"
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
