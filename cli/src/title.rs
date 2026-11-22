//! Finds the Claude Code session title of the running session, so a session can be shown under
//! the readable name the person gave it (`/rename`) and follow it when it changes.
//!
//! Claude Code appends the title to the session transcript, `<config dir>/projects/<project
//! folder>/<session id>.jsonl`, as lines such as
//! `{"type":"custom-title","sessionId":"...","customTitle":"Dev"}` (set with `/rename` or `--name`),
//! `{"type":"agent-name","agentName":"Dev",...}` and `{"type":"ai-title","aiTitle":"...",...}`
//! (generated). The file is append-only and grows with every turn, so it is read once and then
//! only the newly appended bytes. Every failure is silent: no title is just no title.

use crate::client::Client;
use crate::config::Config;
use serde_json::{Value, json};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const MAX_TITLE_CHARS: usize = 80;
/// Never read more than this from the end of a transcript on the first read.
const MAX_FIRST_READ: u64 = 64 * 1024 * 1024;

/// The Claude Code config folder: `CLAUDE_CONFIG_DIR`, else `<home>/.claude`.
pub fn config_dir_from(env_config: Option<String>, home: Option<String>) -> Option<PathBuf> {
    let non_empty = |v: Option<String>| v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    non_empty(env_config)
        .map(PathBuf::from)
        .or_else(|| non_empty(home).map(|h| PathBuf::from(h).join(".claude")))
}

/// `<config dir>/projects/*/<session id>.jsonl`, whatever the folder of the project is called.
pub fn find_transcript(config_dir: &Path, session_id: &str) -> Option<PathBuf> {
    if session_id.is_empty() || session_id.contains(['/', '\\']) || session_id.contains("..") {
        return None;
    }
    for entry in std::fs::read_dir(config_dir.join("projects"))
        .ok()?
        .flatten()
    {
        let candidate = entry.path().join(format!("{session_id}.jsonl"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn fork_parent(record: &Value) -> Option<&str> {
    if record["type"] == "derived-from" && record["via"] == "fork" {
        return record["id"].as_str().filter(|id| !id.trim().is_empty());
    }
    for key in ["derived-from", "derived_from"] {
        let Some(value) = record.get(key) else {
            continue;
        };
        if value["via"] == "fork" {
            if let Some(id) = value["id"].as_str().filter(|id| !id.trim().is_empty()) {
                return Some(id);
            }
        }
    }
    if let Some(entries) = record["sessions"].as_array() {
        if let Some(parent) = entries.iter().find_map(|entry| {
            (entry["via"] == "fork")
                .then(|| entry["id"].as_str())
                .flatten()
                .filter(|id| !id.trim().is_empty())
        }) {
            return Some(parent);
        }
    }
    record.as_object()?.values().find_map(fork_parent)
}

/// The parent native session recorded in Claude's fork transcript, when this CLI runs inside a
/// real child session. MCP server startup IDs are intentionally excluded by the caller.
pub fn fork_parent_from_env() -> Option<String> {
    let session_id = crate::config::session_key()?;
    let config_dir = config_dir_from(
        std::env::var("CLAUDE_CONFIG_DIR").ok(),
        std::env::var("HOME").ok(),
    )?;
    let path = find_transcript(&config_dir, &session_id)?;
    fork_parent_from_transcript(&path)
}

fn fork_parent_from_transcript(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().rev().find_map(|line| {
        let record: Value = serde_json::from_str(line).ok()?;
        fork_parent(&record).map(str::to_string)
    })
}

/// Make a title fit for a display name: control characters become spaces, runs of white space
/// one space, at most 80 characters. `None` when nothing is left.
pub fn clean_title(raw: &str) -> Option<String> {
    let spaced: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let one_line = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let shortened: String = one_line.chars().take(MAX_TITLE_CHARS).collect();
    let shortened = shortened.trim().to_string();
    if shortened.is_empty() {
        None
    } else {
        Some(shortened)
    }
}

/// Follows the title of one session. `current` is cheap to call often: it looks at the file only
/// when its modification time or size changed, and then reads only what was appended.
pub struct TitleReader {
    config_dir: PathBuf,
    session_id: String,
    path: Option<PathBuf>,
    mtime: Option<SystemTime>,
    len: u64,
    /// bytes consumed so far: everything before this offset was processed, whole lines only
    offset: u64,
    custom: Option<String>,
    agent: Option<String>,
    ai: Option<String>,
}

impl TitleReader {
    pub fn new(config_dir: PathBuf, session_id: String) -> TitleReader {
        TitleReader {
            config_dir,
            session_id,
            path: None,
            mtime: None,
            len: 0,
            offset: 0,
            custom: None,
            agent: None,
            ai: None,
        }
    }

    fn best(&self) -> Option<String> {
        self.custom
            .clone()
            .or_else(|| self.agent.clone())
            .or_else(|| self.ai.clone())
    }

    fn reset(&mut self) {
        self.mtime = None;
        self.len = 0;
        self.offset = 0;
        self.custom = None;
        self.agent = None;
        self.ai = None;
    }

    /// The current title: the last `custom-title` entry, else the last `agent-name`, else the
    /// last `ai-title`. The last known title is kept while the file cannot be read.
    pub fn current(&mut self) -> Option<String> {
        if self.path.is_none() {
            self.path = find_transcript(&self.config_dir, &self.session_id);
        }
        let Some(path) = self.path.clone() else {
            return self.best();
        };
        let Ok(meta) = std::fs::metadata(&path) else {
            self.path = None; // maybe moved: look again next time
            return self.best();
        };
        let (mtime, len) = (meta.modified().ok(), meta.len());
        if mtime == self.mtime && len == self.len {
            return self.best();
        }
        if len < self.offset {
            self.reset(); // replaced by a shorter file: start over
        }
        if let Err(()) = self.read_new_bytes(&path, len) {
            return self.best();
        }
        self.mtime = mtime;
        self.len = len;
        self.best()
    }

    fn read_new_bytes(&mut self, path: &Path, len: u64) -> Result<(), ()> {
        let mut file = std::fs::File::open(path).map_err(|_| ())?;
        let mut start = self.offset;
        let mut skip_first_line = false;
        if start == 0 && len > MAX_FIRST_READ {
            start = len - MAX_FIRST_READ; // a huge file: only its end
            skip_first_line = true;
        }
        file.seek(SeekFrom::Start(start)).map_err(|_| ())?;
        let mut buf = Vec::with_capacity((len - start.min(len)) as usize);
        file.take(len - start.min(len))
            .read_to_end(&mut buf)
            .map_err(|_| ())?;
        // only whole lines: a half-written last line is read again next time
        let complete = match buf.iter().rposition(|b| *b == b'\n') {
            Some(i) => i + 1,
            None => 0,
        };
        let mut lines = buf[..complete].split(|b| *b == b'\n');
        if skip_first_line {
            lines.next();
        }
        for line in lines {
            self.take_line(line);
        }
        self.offset = start + complete as u64;
        Ok(())
    }

    fn take_line(&mut self, line: &[u8]) {
        let contains = |needle: &[u8]| line.windows(needle.len()).any(|w| w == needle);
        if !(contains(b"\"custom-title\"")
            || contains(b"\"agent-name\"")
            || contains(b"\"ai-title\""))
        {
            return;
        }
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            return;
        };
        let title = |key: &str| v[key].as_str().and_then(clean_title);
        match v["type"].as_str() {
            Some("custom-title") => {
                if let Some(t) = title("customTitle") {
                    self.custom = Some(t);
                }
            }
            Some("agent-name") => {
                if let Some(t) = title("agentName") {
                    self.agent = Some(t);
                }
            }
            Some("ai-title") => {
                if let Some(t) = title("aiTitle") {
                    self.ai = Some(t);
                }
            }
            _ => {}
        }
    }
}

/// The reader for the session this process runs in (`CLAUDE_CODE_SESSION_ID`), if there is one.
pub fn reader_from_env() -> Option<TitleReader> {
    let id = crate::config::session_key()?;
    let dir = config_dir_from(
        std::env::var("CLAUDE_CONFIG_DIR").ok(),
        std::env::var("HOME").ok(),
    )?;
    Some(TitleReader::new(dir, id))
}

/// Percent-encode a session name for use as one path segment of a URL.
pub fn encode_segment(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// While `wait` or `hold` block, look at the title now and then in a background thread and send
/// CHANGES to the server, so a `/rename` shows up without anybody registering again. The first
/// read is only the baseline (`register` already sent the title, and an explicit `drtasks rename`
/// must not be undone by an unchanged title). Everything is silent.
pub fn spawn_watcher(cfg: Config, name: String, session_key: String, poll: Duration) {
    let Some(mut reader) = reader_from_env() else {
        return;
    };
    std::thread::spawn(move || {
        let client = Client::new(&cfg, Duration::from_secs(30));
        let mut last = reader.current();
        loop {
            std::thread::sleep(poll);
            let now = reader.current();
            if now != last {
                if let Some(title) = &now {
                    let _ = client.post(
                        &format!("/api/sessions/{}/display", encode_segment(&name)),
                        json!({"display_name": title, "session_key": session_key}),
                    );
                }
                last = now;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::{Path, PathBuf};

    const ID: &str = "f5f4aa8f-ecef-4539-a877-951d0b840b58";

    fn scratch(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!(
            "drtasks-title-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    /// `<config dir>/projects/<folder>/<id>.jsonl` with the given lines; returns (config dir, file).
    fn transcript(root: &Path, lines: &[&str]) -> (PathBuf, PathBuf) {
        let cfg = root.join(".claude");
        let dir = cfg.join("projects/-media-thanh-data-Projects-demo");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(format!("{ID}.jsonl"));
        std::fs::write(
            &file,
            lines.iter().map(|l| format!("{l}\n")).collect::<String>(),
        )
        .unwrap();
        (cfg, file)
    }

    fn append(file: &Path, text: &str) {
        let mut f = std::fs::OpenOptions::new().append(true).open(file).unwrap();
        f.write_all(text.as_bytes()).unwrap();
        // make the modification time differ even on a coarse file system clock
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        let _ = f.set_modified(later);
    }

    fn custom(t: &str) -> String {
        format!(r#"{{"type":"custom-title","sessionId":"{ID}","customTitle":"{t}"}}"#)
    }

    fn reader(cfg: &Path) -> TitleReader {
        TitleReader::new(cfg.to_path_buf(), ID.to_string())
    }

    #[test]
    fn finds_the_transcript_of_a_session_in_any_project_folder() {
        let root = scratch("find");
        let (cfg, file) = transcript(&root, &[&custom("Dev")]);
        assert_eq!(find_transcript(&cfg, ID), Some(file));
        assert_eq!(
            find_transcript(&cfg, "00000000-0000-0000-0000-000000000000"),
            None
        );
        assert_eq!(find_transcript(&root.join("nothing"), ID), None);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn reads_claude_fork_parent_from_derived_from_transcript_record() {
        let root = scratch("fork-parent");
        let (cfg, file) = transcript(
            &root,
            &[
                r#"{"type":"derived-from","sessions":[{"type":"claude_code_session","id":"parent-native-id","via":"fork"},{"type":"claude_code_session","id":"child-native-id","via":"new"}]}"#,
            ],
        );
        assert_eq!(find_transcript(&cfg, ID), Some(file.clone()));
        assert_eq!(
            fork_parent_from_transcript(&file).as_deref(),
            Some("parent-native-id")
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_config_dir_comes_from_claude_config_dir_else_home() {
        assert_eq!(
            config_dir_from(Some("/x/cfg".into()), Some("/home/u".into())),
            Some(PathBuf::from("/x/cfg"))
        );
        assert_eq!(
            config_dir_from(None, Some("/home/u".into())),
            Some(PathBuf::from("/home/u/.claude"))
        );
        assert_eq!(
            config_dir_from(Some("".into()), Some("/home/u".into())),
            Some(PathBuf::from("/home/u/.claude"))
        );
        assert_eq!(config_dir_from(None, None), None);
    }

    #[test]
    fn the_last_custom_title_wins() {
        let root = scratch("last");
        let (cfg, _) = transcript(
            &root,
            &[
                &custom("First"),
                r#"{"type":"user","message":"hi"}"#,
                &custom("Second"),
                &custom("Second"),
            ],
        );
        assert_eq!(reader(&cfg).current().as_deref(), Some("Second"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn without_a_custom_title_the_agent_name_then_the_ai_title_is_used() {
        let root = scratch("fallback");
        let ai = format!(r#"{{"type":"ai-title","aiTitle":"Auto title","sessionId":"{ID}"}}"#);
        let agent =
            format!(r#"{{"type":"agent-name","agentName":"Agent Name","sessionId":"{ID}"}}"#);
        let (cfg, _) = transcript(&root, &[&ai]);
        assert_eq!(reader(&cfg).current().as_deref(), Some("Auto title"));
        let (cfg, _) = transcript(&root, &[&ai, &agent]);
        assert_eq!(
            reader(&cfg).current().as_deref(),
            Some("Agent Name"),
            "agent-name beats ai-title"
        );
        let (cfg, _) = transcript(&root, &[&custom("Custom"), &ai, &agent]);
        assert_eq!(
            reader(&cfg).current().as_deref(),
            Some("Custom"),
            "a custom title beats later lines of the others"
        );
        let (cfg, _) = transcript(&root, &[&custom(""), &agent]);
        assert_eq!(
            reader(&cfg).current().as_deref(),
            Some("Agent Name"),
            "an empty custom title does not count"
        );
        let (cfg, _) = transcript(&root, &[r#"{"type":"user"}"#]);
        assert_eq!(reader(&cfg).current(), None);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn only_real_title_entries_count_not_text_that_mentions_them() {
        let root = scratch("lookalike");
        let tricky = r#"{"type":"assistant","message":{"content":"the line {\"type\":\"custom-title\",\"customTitle\":\"Fake\"} is stored"}}"#;
        let (cfg, _) = transcript(
            &root,
            &[
                &custom("Real"),
                tricky,
                "not json at all custom-title",
                "{broken json custom-title",
            ],
        );
        assert_eq!(reader(&cfg).current().as_deref(), Some("Real"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_rename_appended_to_the_file_is_picked_up_without_rereading_everything() {
        let root = scratch("rename");
        let (cfg, file) = transcript(&root, &[&custom("Before")]);
        let mut r = reader(&cfg);
        assert_eq!(r.current().as_deref(), Some("Before"));
        assert_eq!(
            r.current().as_deref(),
            Some("Before"),
            "unchanged file: same answer"
        );
        append(&file, &format!("{}\n", custom("After")));
        assert_eq!(r.current().as_deref(), Some("After"));
        append(&file, r#"{"type":"user","message":"more work"}"#);
        append(&file, "\n");
        assert_eq!(r.current().as_deref(), Some("After"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_half_written_last_line_is_not_taken_until_it_is_complete() {
        let root = scratch("partial");
        let (cfg, file) = transcript(&root, &[&custom("Before")]);
        let mut r = reader(&cfg);
        assert_eq!(r.current().as_deref(), Some("Before"));
        let full = custom("After");
        let (head, tail) = full.split_at(full.len() / 2);
        append(&file, head); // the writer is in the middle of the line
        assert_eq!(r.current().as_deref(), Some("Before"));
        append(&file, &format!("{tail}\n"));
        assert_eq!(r.current().as_deref(), Some("After"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_replaced_shorter_file_is_read_again_from_the_start() {
        let root = scratch("replaced");
        let (cfg, file) = transcript(
            &root,
            &[
                &custom("A long first title that makes the file long"),
                r#"{"type":"user","message":"filler filler filler filler"}"#,
            ],
        );
        let mut r = reader(&cfg);
        assert_eq!(
            r.current().as_deref(),
            Some("A long first title that makes the file long")
        );
        std::fs::write(&file, format!("{}\n", custom("Short"))).unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        let _ = std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(later);
        assert_eq!(r.current().as_deref(), Some("Short"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_missing_file_is_silent_and_found_when_it_appears() {
        let root = scratch("missing");
        let cfg = root.join(".claude");
        let mut r = reader(&cfg);
        assert_eq!(r.current(), None);
        assert_eq!(r.current(), None);
        let (_, _) = transcript(&root, &[&custom("Late")]);
        assert_eq!(r.current().as_deref(), Some("Late"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_title_far_from_the_end_of_a_big_file_is_still_found() {
        let root = scratch("big");
        let filler = format!(r#"{{"type":"assistant","message":"{}"}}"#, "x".repeat(2000));
        let mut lines: Vec<String> = vec![custom("Old but valid")];
        lines.extend(std::iter::repeat(filler).take(2500)); // ~5 MB after the title
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let (cfg, _) = transcript(&root, &refs);
        assert_eq!(reader(&cfg).current().as_deref(), Some("Old but valid"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn titles_are_cleaned_and_shortened() {
        assert_eq!(clean_title("  Dev  ").as_deref(), Some("Dev"));
        assert_eq!(
            clean_title("two\nlines\tand\u{7}bell").as_deref(),
            Some("two lines and bell")
        );
        assert_eq!(clean_title("   "), None);
        assert_eq!(clean_title(""), None);
        let long = "é".repeat(200);
        assert_eq!(clean_title(&long).unwrap().chars().count(), 80);
    }
}
