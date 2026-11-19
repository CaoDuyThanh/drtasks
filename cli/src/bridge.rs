//! The host-side bridge for Codex sessions (T-66). For each registered Codex session it checks that
//! the thread can be reached through the app-server, and reports each reachable one to the server
//! with a heartbeat. The server keeps a session reachable only while the heartbeats come; a saved
//! thread id alone is never reachability. The state file keeps the agents (name, project, thread),
//! so a restarted bridge needs no registration again.

use crate::codex::CodexLink;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A Codex session the bridge looks after.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Agent {
    pub name: String,
    pub project: String,
    pub thread: String,
}

/// The state file: the agents the bridge looks after.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BridgeState {
    #[serde(default)]
    pub agents: Vec<Agent>,
}

impl BridgeState {
    /// The state in `path`; a missing file is an empty state, a damaged one is an error that names it.
    pub fn load(path: &Path) -> Result<BridgeState, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{} is not a bridge state file: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BridgeState::default()),
            Err(e) => Err(format!("cannot read {}: {e}", path.display())),
        }
    }

    /// Writes the state to `path` (through a temporary file, so a crash never leaves half a file).
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())? + "\n";
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("cannot write {}: {e}", path.display()))
    }

    /// Adds the agent, or replaces the entry of the same name.
    pub fn remember(&mut self, agent: Agent) {
        match self.agents.iter_mut().find(|a| a.name == agent.name) {
            Some(a) => *a = agent,
            None => self.agents.push(agent),
        }
    }
}

/// `DRTASKS_BRIDGE_STATE`, else `~/.config/drtasks/bridge.json`.
pub fn default_state_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var("DRTASKS_BRIDGE_STATE").ok().filter(|p| !p.trim().is_empty()) {
        return Some(PathBuf::from(p));
    }
    let home = std::env::var("HOME").ok().filter(|h| !h.trim().is_empty())?;
    Some(PathBuf::from(home).join(".config/drtasks/bridge.json"))
}

/// Records a Codex session in the state file: `register --codex-thread` does this.
pub fn remember(path: &Path, agent: Agent) -> Result<(), String> {
    let mut state = BridgeState::load(path)?;
    state.remember(agent);
    state.save(path)
}

/// What one pass did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TickReport {
    /// reachable, and the heartbeat reached the server
    pub reported: Vec<String>,
    /// not reachable now: no heartbeat, so the server shows the session unreachable after its timeout
    pub unreachable: Vec<String>,
    /// reachable, but the heartbeat failed (the server is down or refused it)
    pub failed: Vec<(String, String)>,
}

/// One pass over the agents: a reachable thread gets a heartbeat, an unreachable one none.
pub fn tick(state: &BridgeState, link: &mut dyn CodexLink, heartbeat: &mut dyn FnMut(&str) -> Result<(), String>) -> TickReport {
    let mut report = TickReport::default();
    for agent in &state.agents {
        if link.reachable(&agent.thread) {
            match heartbeat(&agent.name) {
                Ok(()) => report.reported.push(agent.name.clone()),
                Err(e) => report.failed.push((agent.name.clone(), e)),
            }
        } else {
            report.unreachable.push(agent.name.clone());
        }
    }
    report
}

/// The loop of `drtasks bridge`: every pass reloads the state file (an agent registered meanwhile is
/// picked up), says what changed, and waits `every`. `passes` ends the loop after that many passes
/// (`None`: it runs until it is stopped).
pub fn run(
    state_path: &Path,
    link: &mut dyn CodexLink,
    heartbeat: &mut dyn FnMut(&str) -> Result<(), String>,
    every: Duration,
    passes: Option<usize>,
    say: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let mut last: HashMap<String, bool> = HashMap::new();
    let mut done = 0;
    loop {
        let state = BridgeState::load(state_path)?;
        let report = tick(&state, link, heartbeat);
        for name in &report.reported {
            if last.insert(name.clone(), true) != Some(true) {
                say(&format!("{name}: reachable, reported to the server"));
            }
        }
        for name in &report.unreachable {
            if last.insert(name.clone(), false) != Some(false) {
                say(&format!("{name}: not reachable; the server shows it unreachable after its heartbeat timeout"));
            }
        }
        for (name, e) in &report.failed {
            say(&format!("{name}: could not report to the server: {e}"));
        }
        done += 1;
        if passes.is_some_and(|p| done >= p) {
            return Ok(());
        }
        std::thread::sleep(every);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn temp(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        std::env::temp_dir().join(format!("drtasks-bridge-{tag}-{}-{nanos}", std::process::id())).join("bridge.json")
    }

    fn agent(name: &str, thread: &str) -> Agent {
        Agent { name: name.into(), project: "p1".into(), thread: thread.into() }
    }

    /// A link that can read exactly the threads it is given.
    struct FakeLink {
        readable: HashSet<String>,
    }

    impl CodexLink for FakeLink {
        fn reachable(&mut self, thread: &str) -> bool {
            self.readable.contains(thread)
        }
    }

    fn cleanup(path: &Path) {
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn the_agents_survive_a_restart_of_the_bridge() {
        let path = temp("restart");
        remember(&path, agent("codex-1", "t-1")).unwrap();
        remember(&path, agent("codex-2", "t-2")).unwrap();
        // a new process reads the same file: nothing has to register again
        let after_restart = BridgeState::load(&path).unwrap();
        assert_eq!(after_restart.agents, vec![agent("codex-1", "t-1"), agent("codex-2", "t-2")]);
        // a heartbeat from the restarted bridge goes out for both
        let mut link = FakeLink { readable: ["t-1".to_string(), "t-2".to_string()].into_iter().collect() };
        let mut beats = Vec::new();
        let mut hb = |name: &str| {
            beats.push(name.to_string());
            Ok(())
        };
        let report = tick(&after_restart, &mut link, &mut hb);
        assert_eq!(report.reported, vec!["codex-1", "codex-2"]);
        assert_eq!(beats, vec!["codex-1", "codex-2"]);
        cleanup(&path);
    }

    #[test]
    fn remembering_an_agent_again_replaces_its_entry_and_a_missing_file_is_empty() {
        let path = temp("upsert");
        assert_eq!(BridgeState::load(&path).unwrap(), BridgeState::default(), "no file: nothing to look after");
        remember(&path, agent("codex-1", "old")).unwrap();
        remember(&path, agent("codex-1", "new")).unwrap();
        let state = BridgeState::load(&path).unwrap();
        assert_eq!(state.agents, vec![agent("codex-1", "new")]);
        cleanup(&path);
    }

    #[test]
    fn a_damaged_state_file_is_an_error_that_names_it() {
        let path = temp("damaged");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{ not json").unwrap();
        let err = BridgeState::load(&path).unwrap_err();
        assert!(err.contains(&path.display().to_string()) && err.contains("not a bridge state file"), "{err}");
        cleanup(&path);
    }

    #[test]
    fn a_reachable_thread_gets_a_heartbeat_and_an_unreachable_one_gets_none() {
        let mut state = BridgeState::default();
        state.remember(agent("codex-1", "up"));
        state.remember(agent("codex-2", "down"));
        let mut link = FakeLink { readable: ["up".to_string()].into_iter().collect() };
        let mut beats = Vec::new();
        let mut hb = |name: &str| {
            beats.push(name.to_string());
            Ok(())
        };
        let report = tick(&state, &mut link, &mut hb);
        assert_eq!(report, TickReport { reported: vec!["codex-1".into()], unreachable: vec!["codex-2".into()], failed: vec![] });
        assert_eq!(beats, vec!["codex-1"], "no heartbeat for the unreachable session");
    }

    #[test]
    fn a_failed_heartbeat_is_reported_not_hidden() {
        let mut state = BridgeState::default();
        state.remember(agent("codex-1", "up"));
        let mut link = FakeLink { readable: ["up".to_string()].into_iter().collect() };
        let mut hb = |_: &str| Err("the server is down".to_string());
        let report = tick(&state, &mut link, &mut hb);
        assert_eq!(report.failed, vec![("codex-1".to_string(), "the server is down".to_string())]);
        assert!(report.reported.is_empty());
    }

    #[test]
    fn the_loop_reports_each_change_once_and_keeps_beating_after_a_restart() {
        let path = temp("loop");
        remember(&path, agent("codex-1", "up")).unwrap();
        let mut link = FakeLink { readable: ["up".to_string()].into_iter().collect() };
        let mut beats = Vec::new();
        let mut said = Vec::new();
        {
            let mut hb = |name: &str| {
                beats.push(name.to_string());
                Ok(())
            };
            run(&path, &mut link, &mut hb, Duration::ZERO, Some(3), &mut |l: &str| said.push(l.to_string())).unwrap();
        }
        assert_eq!(beats.len(), 3, "one heartbeat per pass");
        assert_eq!(said, vec!["codex-1: reachable, reported to the server"], "the same state is not said again");

        // the bridge stops (no more heartbeats) and runs again from the same file: beats resume
        let mut link = FakeLink { readable: HashSet::new() };
        let mut said = Vec::new();
        {
            let mut hb = |_: &str| panic!("no heartbeat while the thread is not reachable");
            run(&path, &mut link, &mut hb, Duration::ZERO, Some(1), &mut |l: &str| said.push(l.to_string())).unwrap();
        }
        assert_eq!(said, vec!["codex-1: not reachable; the server shows it unreachable after its heartbeat timeout"]);
        let mut link = FakeLink { readable: ["up".to_string()].into_iter().collect() };
        let mut beats = Vec::new();
        {
            let mut hb = |name: &str| {
                beats.push(name.to_string());
                Ok(())
            };
            run(&path, &mut link, &mut hb, Duration::ZERO, Some(1), &mut |_: &str| {}).unwrap();
        }
        assert_eq!(beats, vec!["codex-1"], "restored without registering again");
        cleanup(&path);
    }
}
