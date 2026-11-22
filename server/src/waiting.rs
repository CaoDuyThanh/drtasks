//! Why a queued item is not handed out (T-80): the rules as a plain function of values. No database,
//! no clock, no server: the caller reads the sessions and what is listening or connected, and gets back
//! the reason (or none). The database read in `db.rs` only gathers these inputs.

use drtasks_types::Waiting;
use std::collections::HashSet;

/// Whether a session is shown as listening or connected (T-111). A Claude session is when it has an open
/// `wait` or `hold`. A Codex session is listened for by the host bridge, so it also needs the bridge to reach
/// its thread now (a client has it open): a wait that is still running for a thread that was just closed
/// does not make it listening.
pub fn shows_open(has_codex_thread: bool, codex_reachable: bool, has_open_connection: bool) -> bool {
    has_open_connection && (!has_codex_thread || codex_reachable)
}

/// A registered session, as the rules see it. `limited_until` is set only while the limit lasts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sess {
    pub id: String,
    pub name: String,
    pub project: String,
    pub role: String,
    pub limited_until: Option<String>,
}

/// A queued item: a to-do task (its assignee role and pinned agent) or a review (its reviewer role and
/// pinned reviewer), with the implementer that must never review its own work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Queued<'a> {
    pub review: bool,
    pub project: &'a str,
    /// the role whose sessions it waits for
    pub role: &'a str,
    /// the pinned session (agent, or reviewer agent for a review)
    pub pin: Option<&'a str>,
    /// the implementer of a review (the session that completed the work)
    pub worker: Option<&'a str>,
}

/// What the rules are told about the sessions.
pub struct Snapshot<'a> {
    pub sessions: &'a [Sess],
    /// sessions with an open `wait`: free to take work
    pub listening: &'a HashSet<String>,
    /// sessions with an open `wait` or `hold` (and reachable Codex sessions): reachable, maybe busy
    pub connected: &'a HashSet<String>,
}

fn reason(reason: &str, role: &str, agent: Option<&str>, first_reset: Option<String>) -> Waiting {
    Waiting {
        reason: reason.into(),
        role: role.into(),
        agent: agent.map(str::to_string),
        first_reset,
        pin_drops_at: None,
    }
}

/// The earliest end of the limits that matter: the sessions the item could go to.
fn first_reset<'a>(eligible: impl Iterator<Item = &'a Sess>) -> Option<String> {
    eligible.filter_map(|s| s.limited_until.clone()).min()
}

/// The reason the queued item is not handed out, or `None` when a session can take it now.
pub fn waiting_reason(q: &Queued, s: &Snapshot) -> Option<Waiting> {
    match q.pin {
        Some(agent) => pinned_reason(q, s, agent),
        None => unpinned_reason(q, s),
    }
}

fn pinned_reason(q: &Queued, s: &Snapshot, agent: &str) -> Option<Waiting> {
    match s.sessions.iter().find(|x| x.id == agent) {
        Some(x) if q.review && q.worker == Some(agent) => Some(reason("only_implementer", q.role, Some(&x.name), None)),
        Some(x) if x.limited_until.is_some() => Some(reason("pinned_limited", q.role, Some(&x.name), x.limited_until.clone())),
        Some(x) if s.listening.contains(&x.id) => None,
        Some(x) if q.review && s.connected.contains(&x.id) => Some(reason("pinned_busy", q.role, Some(&x.name), None)),
        Some(x) if q.review => Some(reason("pinned_not_connected", q.role, Some(&x.name), None)),
        Some(x) => Some(reason("pinned_not_listening", q.role, Some(&x.name), None)),
        None if q.review => Some(reason("pinned_not_connected", q.role, Some(agent), None)),
        None => Some(reason("pinned_not_listening", q.role, Some(agent), None)),
    }
}

fn unpinned_reason(q: &Queued, s: &Snapshot) -> Option<Waiting> {
    let eligible: Vec<&Sess> = s
        .sessions
        .iter()
        .filter(|x| x.project == q.project && x.role == q.role && !(q.review && q.worker == Some(x.id.as_str())))
        .collect();
    let listening: Vec<&&Sess> = eligible.iter().filter(|x| s.listening.contains(&x.id)).collect();
    if listening.iter().any(|x| x.limited_until.is_none()) {
        return None;
    }
    let all_limited = !eligible.is_empty() && eligible.iter().all(|x| x.limited_until.is_some());
    if !listening.is_empty() || all_limited {
        return Some(reason("limited", q.role, None, first_reset(eligible.iter().copied())));
    }
    if !q.review {
        return Some(reason("not_listening", q.role, None, None));
    }
    // nobody can take the review now: say why
    if eligible.is_empty() {
        // the implementer is the only session of the role on this project
        let worker = q.worker.and_then(|w| {
            s.sessions.iter().find(|x| x.name == w && x.project == q.project && x.role == q.role)
        });
        return Some(match worker {
            Some(w) => reason("only_implementer", q.role, Some(w.name.as_str()), None),
            None => reason("no_reviewer_connected", q.role, None, None),
        });
    }
    if eligible.iter().any(|x| s.connected.contains(&x.id)) {
        // connected, holding other work: no alarm
        return Some(reason("all_reviewers_busy", q.role, None, None));
    }
    Some(reason("no_reviewer_connected", q.role, None, None))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_codex_session_shows_open_only_while_its_thread_is_reachable() {
        assert!(shows_open(false, false, true), "a Claude session: an open connection is enough");
        assert!(!shows_open(false, false, false), "no connection");
        assert!(shows_open(true, true, true), "Codex, reachable, bridge wait open");
        assert!(!shows_open(true, false, true), "Codex, thread not open any more: the last wait does not count");
        assert!(!shows_open(true, true, false), "Codex, reachable but nothing listens");
    }

    use super::*;

    fn sess(name: &str, project: &str, role: &str) -> Sess {
        Sess { id: name.into(), name: name.into(), project: project.into(), role: role.into(), limited_until: None }
    }

    fn limited(mut s: Sess, until: &str) -> Sess {
        s.limited_until = Some(until.into());
        s
    }

    fn set(names: &[&str]) -> HashSet<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    fn todo<'a>(role: &'a str, pin: Option<&'a str>) -> Queued<'a> {
        Queued { review: false, project: "p1", role, pin, worker: None }
    }

    fn review<'a>(role: &'a str, pin: Option<&'a str>, worker: Option<&'a str>) -> Queued<'a> {
        Queued { review: true, project: "p1", role, pin, worker }
    }

    fn reason_of(q: &Queued, sessions: &[Sess], listening: &[&str], connected: &[&str]) -> Option<(String, Option<String>)> {
        let (l, c) = (set(listening), set(connected));
        let snap = Snapshot { sessions, listening: &l, connected: &c };
        waiting_reason(q, &snap).map(|w| (w.reason, w.agent))
    }

    fn pair(r: &str, agent: Option<&str>) -> Option<(String, Option<String>)> {
        Some((r.to_string(), agent.map(str::to_string)))
    }

    // ---------- to-do items ----------

    #[test]
    fn a_todo_item_with_nobody_listening_says_not_listening() {
        let sessions = [sess("dev-1", "p1", "dev")];
        assert_eq!(reason_of(&todo("dev", None), &sessions, &[], &[]), pair("not_listening", None));
    }

    #[test]
    fn a_listening_unlimited_session_means_no_reason() {
        let sessions = [sess("dev-1", "p1", "dev"), sess("dev-2", "p1", "dev")];
        assert_eq!(reason_of(&todo("dev", None), &sessions, &["dev-2"], &[]), None);
    }

    #[test]
    fn when_the_only_listening_session_is_limited_the_first_reset_is_named() {
        let sessions = [limited(sess("dev-1", "p1", "dev"), "2026-11-19T20:00:00.000Z")];
        let (l, c) = (set(&["dev-1"]), set(&[]));
        let snap = Snapshot { sessions: &sessions, listening: &l, connected: &c };
        let w = waiting_reason(&todo("dev", None), &snap).unwrap();
        assert_eq!((w.reason.as_str(), w.first_reset.as_deref()), ("limited", Some("2026-11-19T20:00:00.000Z")));
    }

    #[test]
    fn every_session_of_the_role_limited_names_the_earliest_reset() {
        let sessions = [
            limited(sess("dev-1", "p1", "dev"), "2026-11-19T21:00:00.000Z"),
            limited(sess("dev-2", "p1", "dev"), "2026-11-19T20:00:00.000Z"),
        ];
        let (l, c) = (set(&[]), set(&[]));
        let snap = Snapshot { sessions: &sessions, listening: &l, connected: &c };
        let w = waiting_reason(&todo("dev", None), &snap).unwrap();
        assert_eq!((w.reason.as_str(), w.first_reset.as_deref()), ("limited", Some("2026-11-19T20:00:00.000Z")));
    }

    #[test]
    fn sessions_of_another_role_or_project_are_not_eligible() {
        let sessions = [sess("qa-1", "p1", "qa"), sess("dev-9", "p2", "dev")];
        assert_eq!(reason_of(&todo("dev", None), &sessions, &["dev-9", "qa-1"], &[]), pair("not_listening", None));
    }

    #[test]
    fn a_pinned_todo_item_waits_for_its_agent() {
        let sessions = [sess("dev-1", "p1", "dev"), sess("dev-2", "p1", "dev")];
        assert_eq!(reason_of(&todo("dev", Some("dev-1")), &sessions, &["dev-2"], &[]), pair("pinned_not_listening", Some("dev-1")));
        assert_eq!(reason_of(&todo("dev", Some("dev-1")), &sessions, &["dev-1"], &[]), None);
    }

    #[test]
    fn a_pin_to_a_limited_agent_says_so_and_carries_its_reset() {
        let sessions = [limited(sess("dev-1", "p1", "dev"), "2026-11-19T20:00:00.000Z")];
        let (l, c) = (set(&["dev-1"]), set(&[]));
        let snap = Snapshot { sessions: &sessions, listening: &l, connected: &c };
        let w = waiting_reason(&todo("dev", Some("dev-1")), &snap).unwrap();
        assert_eq!((w.reason.as_str(), w.agent.as_deref(), w.first_reset.as_deref()), ("pinned_limited", Some("dev-1"), Some("2026-11-19T20:00:00.000Z")));
    }

    // ---------- reviews ----------

    #[test]
    fn with_no_reviewer_connected_the_review_says_so() {
        let sessions = [sess("dev-1", "p1", "dev"), sess("rev-1", "p1", "reviewer")];
        assert_eq!(reason_of(&review("reviewer", None, Some("dev-1")), &sessions, &[], &[]), pair("no_reviewer_connected", None));
    }

    #[test]
    fn a_listening_reviewer_means_no_reason() {
        let sessions = [sess("dev-1", "p1", "dev"), sess("rev-1", "p1", "reviewer")];
        assert_eq!(reason_of(&review("reviewer", None, Some("dev-1")), &sessions, &["rev-1"], &["rev-1"]), None);
    }

    #[test]
    fn a_connected_but_busy_reviewer_is_busy_without_alarm() {
        let sessions = [sess("dev-1", "p1", "dev"), sess("rev-1", "p1", "reviewer"), sess("rev-2", "p1", "reviewer")];
        assert_eq!(reason_of(&review("reviewer", None, Some("dev-1")), &sessions, &[], &["rev-1"]), pair("all_reviewers_busy", None));
    }

    #[test]
    fn a_review_pinned_to_a_session_that_is_not_connected_says_so_even_when_another_reviewer_listens() {
        let sessions = [sess("dev-1", "p1", "dev"), sess("rev-1", "p1", "reviewer"), sess("rev-2", "p1", "reviewer")];
        let q = review("reviewer", Some("rev-2"), Some("dev-1"));
        assert_eq!(reason_of(&q, &sessions, &["rev-1"], &["rev-1"]), pair("pinned_not_connected", Some("rev-2")));
    }

    #[test]
    fn a_review_pinned_to_a_connected_busy_session_is_busy_and_a_listening_one_is_free() {
        let sessions = [sess("dev-1", "p1", "dev"), sess("rev-2", "p1", "reviewer")];
        let q = review("reviewer", Some("rev-2"), Some("dev-1"));
        assert_eq!(reason_of(&q, &sessions, &[], &["rev-2"]), pair("pinned_busy", Some("rev-2")));
        assert_eq!(reason_of(&q, &sessions, &["rev-2"], &["rev-2"]), None);
    }

    #[test]
    fn a_review_pinned_to_its_implementer_says_it_is_the_only_reviewer() {
        let sessions = [sess("dev-9", "p2", "dev")];
        let q = Queued { review: true, project: "p2", role: "dev", pin: Some("dev-9"), worker: Some("dev-9") };
        assert_eq!(reason_of(&q, &sessions, &["dev-9"], &["dev-9"]), pair("only_implementer", Some("dev-9")));
    }

    #[test]
    fn a_review_whose_only_eligible_reviewer_is_the_implementer_says_so_even_when_it_listens() {
        let sessions = [sess("dev-9", "p2", "dev")];
        let q = Queued { review: true, project: "p2", role: "dev", pin: None, worker: Some("dev-9") };
        assert_eq!(reason_of(&q, &sessions, &["dev-9"], &["dev-9"]), pair("only_implementer", Some("dev-9")));
    }

    #[test]
    fn a_review_with_no_session_of_its_role_says_no_reviewer_connected() {
        // dev-1 implemented it and there is no reviewer session at all in the project
        let sessions = [sess("dev-1", "p1", "dev")];
        assert_eq!(reason_of(&review("reviewer", None, Some("dev-1")), &sessions, &["dev-1"], &["dev-1"]), pair("no_reviewer_connected", None));
    }

    #[test]
    fn a_review_with_eligible_reviewers_all_limited_is_limited_with_their_reset() {
        let sessions = [limited(sess("rev-1", "p1", "reviewer"), "2026-11-19T20:00:00.000Z"), sess("dev-1", "p1", "dev")];
        let (l, c) = (set(&[]), set(&["rev-1"]));
        let snap = Snapshot { sessions: &sessions, listening: &l, connected: &c };
        let w = waiting_reason(&review("reviewer", None, Some("dev-1")), &snap).unwrap();
        assert_eq!((w.reason.as_str(), w.first_reset.as_deref()), ("limited", Some("2026-11-19T20:00:00.000Z")));
    }
}
