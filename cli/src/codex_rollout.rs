//! Shared lookup for live Codex rollout files.
//!
//! A resumed thread's rollout filename may have an extra `_...` suffix after its thread id. We
//! choose the newest live `.jsonl` candidate whose first-line header confirms the thread id. The
//! compressed `.zst` siblings are archives and are never used for live activity or token reads.

use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

type CacheKey = (PathBuf, String);

static FOUND: OnceLock<Mutex<HashMap<CacheKey, PathBuf>>> = OnceLock::new();

/// Find and cache the newest matching rollout for a thread. A cached path is re-found only after
/// that file disappears. Unreadable directories, candidates and headers are skipped.
pub fn find_rollout(codex_home: &Path, thread_id: &str) -> Option<PathBuf> {
    if thread_id.trim().is_empty() || thread_id.contains(['/', '\\']) || thread_id.contains("..") {
        return None;
    }
    let key = (codex_home.to_path_buf(), thread_id.to_string());
    let cache = FOUND.get_or_init(|| Mutex::new(HashMap::new()));
    let mut cache = cache.lock().ok()?;
    if let Some(path) = cache.get(&key) {
        if path.is_file() {
            return Some(path.clone());
        }
        cache.remove(&key);
    }
    let path = find_newest(codex_home, thread_id)?;
    cache.insert(key, path.clone());
    Some(path)
}

fn has_thread_name(name: &str, thread_id: &str) -> bool {
    let Some(stem) = name.strip_suffix(".jsonl") else { return false };
    let Some(rest) = stem.strip_prefix("rollout-") else { return false };
    let needle = format!("-{thread_id}");
    let Some(at) = rest.find(&needle) else { return false };
    let suffix = &rest[at + needle.len()..];
    suffix.is_empty() || suffix.starts_with('_')
}

fn header_matches(path: &Path, thread_id: &str) -> bool {
    let Ok(file) = std::fs::File::open(path) else { return false };
    let mut first_line = String::new();
    if BufReader::new(file).read_line(&mut first_line).is_err() { return false; }
    let Ok(record) = serde_json::from_str::<Value>(&first_line) else { return false };
    record.pointer("/payload/id").and_then(Value::as_str) == Some(thread_id)
}

fn find_newest(codex_home: &Path, thread_id: &str) -> Option<PathBuf> {
    let mut dirs = vec![codex_home.join("sessions")];
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                dirs.push(path);
                continue;
            }
            if !kind.is_file() || !has_thread_name(&entry.file_name().to_string_lossy(), thread_id) {
                continue;
            }
            if !header_matches(&path, thread_id) { continue; }
            let modified = entry.metadata().ok().and_then(|m| m.modified().ok()).unwrap_or(SystemTime::UNIX_EPOCH);
            let replace = newest.as_ref().is_none_or(|(time, old_path)| {
                modified > *time || (modified == *time && path > *old_path)
            });
            if replace { newest = Some((modified, path)); }
        }
    }
    newest.map(|(_, path)| path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const THREAD: &str = "01a17dd5-0579-71f3-a25d-bc7cb4a3aa98";
    const OTHER: &str = "01a1a167-2819-70f0-a2d5-9245e12899da";

    fn root(case: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "drtasks-rollout-lookup-{case}-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(path.join("sessions/2026/11/03")).unwrap();
        path
    }

    fn rollout(root: &Path, name: &str, header_id: &str) -> PathBuf {
        let path = root.join("sessions/2026/11/03").join(name);
        let header = serde_json::json!({"timestamp":"2026-11-03T19:34:14Z","type":"session_meta","payload":{"id":header_id,"cwd":"/fake"}});
        std::fs::write(&path, format!("{header}\n{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"task_complete\"}}}}\n")).unwrap();
        path
    }

    #[test]
    fn finds_plain_and_optional_suffix_names_and_ignores_zst_siblings() {
        let root = root("suffix");
        let plain = rollout(&root, &format!("rollout-2026-11-03T19-34-14-{THREAD}.jsonl"), THREAD);
        let suffix = rollout(&root, &format!("rollout-2026-11-03T19-34-15-{THREAD}_{OTHER}.jsonl"), THREAD);
        std::fs::write(format!("{}.zst", suffix.display()), b"compressed archive").unwrap();
        assert!(has_thread_name(&plain.file_name().unwrap().to_string_lossy(), THREAD));
        assert!(has_thread_name(&suffix.file_name().unwrap().to_string_lossy(), THREAD));
        assert!(!has_thread_name(&format!("{}.zst", suffix.file_name().unwrap().to_string_lossy()), THREAD));
        assert_eq!(find_rollout(&root, THREAD), Some(suffix));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn newest_header_match_wins_over_a_newer_wrong_header_candidate() {
        let root = root("candidates");
        let old = rollout(&root, &format!("rollout-2026-11-03T19-34-14-{THREAD}_{OTHER}.jsonl"), THREAD);
        std::thread::sleep(std::time::Duration::from_millis(20));
        let newest = rollout(&root, &format!("rollout-2026-11-03T19-34-16-{THREAD}_01a1fc25-0000-7000-8000-000000000000.jsonl"), THREAD);
        rollout(&root, &format!("rollout-2026-11-03T19-34-17-{THREAD}_01a1fc2d-0000-7000-8000-000000000000.jsonl"), OTHER);
        assert!(std::fs::metadata(&newest).unwrap().modified().unwrap() >= std::fs::metadata(&old).unwrap().modified().unwrap());
        assert_eq!(find_rollout(&root, THREAD), Some(newest));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn no_candidate_or_mismatched_header_returns_none() {
        let root = root("none");
        assert_eq!(find_rollout(&root, THREAD), None);
        rollout(&root, &format!("rollout-2026-11-03T19-34-14-{THREAD}_{OTHER}.jsonl"), OTHER);
        assert_eq!(find_rollout(&root, THREAD), None);
        assert_eq!(find_rollout(&root, "../invalid"), None);
        let _ = std::fs::remove_dir_all(root);
    }
}
