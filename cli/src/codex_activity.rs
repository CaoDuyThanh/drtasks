//! Bounded activity signal for a Codex rollout. We only inspect a short tail; thread content is never
//! read or searched for delivery markers.

use serde_json::Value;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    Running,
    Idle,
    Unknown,
}

const TAIL_BYTES: u64 = 16 * 1024;

pub fn activity_from_tail(text: &str) -> Activity {
    let mut latest = None;
    for line in text.lines() {
        let Ok(record) = serde_json::from_str::<Value>(line) else { continue };
        if record.get("type").and_then(Value::as_str) != Some("event_msg") { continue; }
        match record.pointer("/payload/type").and_then(Value::as_str) {
            Some("task_started") => latest = Some(Activity::Running),
            Some("task_complete") => latest = Some(Activity::Idle),
            _ => {}
        }
    }
    latest.unwrap_or(Activity::Unknown)
}

/// Read only the final 16 KiB of the rollout file for this thread. An incomplete first line is
/// dropped because the read may begin in the middle of a record.
pub fn read_activity(thread: &str, codex_home: &Path) -> Result<Activity, String> {
    let path = find_rollout(thread, codex_home).ok_or_else(|| "no rollout file for this thread".to_string())?;
    let mut file = std::fs::File::open(&path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let length = file.metadata().map_err(|e| format!("cannot stat {}: {e}", path.display()))?.len();
    let start = length.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).map_err(|e| format!("cannot seek {}: {e}", path.display()))?;
    let mut bytes = Vec::with_capacity((length - start) as usize);
    file.read_to_end(&mut bytes).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    let complete = if start == 0 { text.as_ref() } else { text.split_once('\n').map(|(_, rest)| rest).unwrap_or("") };
    Ok(activity_from_tail(complete))
}

fn find_rollout(thread: &str, codex_home: &Path) -> Option<PathBuf> {
    if thread.trim().is_empty() || thread.contains(['/', '\\']) || thread.contains("..") { return None; }
    let suffix = format!("-{thread}.jsonl");
    let mut dirs = vec![codex_home.join("sessions")];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).ok()?.flatten() {
            let path = entry.path();
            if entry.file_type().ok()?.is_dir() { dirs.push(path); continue; }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("rollout-") && name.ends_with(&suffix) { return Some(path); }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_uses_the_last_complete_turn_event_in_a_rollout_tail() {
        let tail = concat!(
            "{\"timestamp\":\"2026-11-22T00:00:00Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\",\"turn_id\":\"fake-turn\"}}\n",
            "{\"timestamp\":\"2026-11-22T00:00:01Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"task_complete\",\"turn_id\":\"fake-turn\"}}\n"
        );
        assert_eq!(activity_from_tail(tail), Activity::Idle);
        assert_eq!(activity_from_tail(tail.lines().next().unwrap()), Activity::Running);
    }

    #[test]
    fn incomplete_and_unrecognized_tail_is_unknown() {
        assert_eq!(activity_from_tail(""), Activity::Unknown);
        assert_eq!(activity_from_tail("{\"type\":"), Activity::Unknown);
        assert_eq!(activity_from_tail("{\"type\":\"event_msg\",\"payload\":{\"type\":\"other\"}}\n"), Activity::Unknown);
    }

    #[test]
    fn a_large_rollout_is_read_from_its_tail_instead_of_loading_its_history() {
        use std::io::Write;
        let root = std::env::temp_dir().join(format!("drtasks-activity-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let day = root.join("sessions/2026/11/22");
        std::fs::create_dir_all(&day).unwrap();
        let path = day.join("rollout-fake-fake-thread.jsonl");
        let mut file = std::fs::File::create(&path).unwrap();
        file.set_len(90 * 1024 * 1024).unwrap();
        file.seek(SeekFrom::End(-256)).unwrap();
        file.write_all(b"\n{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\",\"turn_id\":\"fake-turn\"}}\n").unwrap();
        assert_eq!(read_activity("fake-thread", &root).unwrap(), Activity::Running);
        std::fs::remove_dir_all(root).unwrap();
    }
}
