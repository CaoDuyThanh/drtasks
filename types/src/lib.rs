//! Shared serde types used by the drtasks server and CLI.

use serde::{Deserialize, Serialize};

/// The item kinds, top of the hierarchy first. Epic, feature and story are containers; task and
/// bug are work items that get routed to sessions.
pub const KINDS: [&str; 5] = ["epic", "feature", "story", "task", "bug"];

fn default_kind() -> String {
    "task".to_string()
}

/// Progress of a container (epic, feature, story), rolled up from the work items (task, bug) below
/// it at any depth. Computed when it is read, never stored.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Progress {
    /// Sum of the points of the descendant work items that are `done`.
    pub done_points: f64,
    /// Sum of the points of all descendant work items; no points counts as 0.
    pub total_points: f64,
    /// Number of descendant work items that have no points.
    pub unpointed: u32,
}

/// An item: a container (epic, feature, story) or a work item (task, bug) routed to a session.
/// `id` is the string `T-<n>`.
/// `status` is one of: `todo`, `in_progress`, `in_review`, `reviewing`, `done`, `cancelled`, plus
/// the computed `blocked` and `stalled` (and, for containers, the rolled-up status). A picked item
/// is `in_progress` (a picked review `reviewing`) at once; see `confirmed`. `cancelled` is final:
/// the item was dropped with a reason (`cancel_reason`) and no longer counts for anything.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Task {
    pub id: String,
    /// One of `KINDS`. Older servers did not send it; it then reads as `task`.
    #[serde(default = "default_kind")]
    pub kind: String,
    /// Id (`T-<n>`) of the parent item, if any.
    #[serde(default)]
    pub parent: Option<String>,
    /// Rolled-up progress for a container; `null` for task and bug. For a container `status` is
    /// computed too (see the server): `done`, `in_progress` or `todo`.
    #[serde(default)]
    pub progress: Option<Progress>,
    /// Free-form labels, lowercase, sorted. Labels only: they never affect routing, status or
    /// points and are not inherited by children. Older servers did not send them.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Name of the one session this task is pinned to; only that session may receive it.
    /// `null` means any session of the right role and project.
    #[serde(default)]
    pub agent: Option<String>,
    /// Stable session identity for `agent`; `agent` remains the display-name snapshot.
    #[serde(default)]
    pub agent_id: Option<String>,
    /// Higher first; breaks ties that creation order gets wrong. Default 0.
    #[serde(default)]
    pub priority: i64,
    /// Ids (`T-<n>`) of the work items this item depends on, oldest first. Only task and bug
    /// have dependencies.
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// The dependencies that are not `done` yet. An item whose stored status is `todo` and that
    /// has any is reported with the computed status `blocked`; an item that is already running
    /// keeps its status and is only listed here, so a UI can flag it.
    #[serde(default)]
    pub blocked_by: Vec<String>,
    /// The owner role: the role that is responsible for the item. It is the effective owner: the
    /// item's own owner, else its nearest ancestor's (see `owner_from`). `null` when neither has one.
    #[serde(default)]
    pub owner_role: Option<String>,
    /// `T-<n>` of the ancestor the owner role is inherited from; `null` when the item has its own
    /// owner or none.
    #[serde(default)]
    pub owner_from: Option<String>,
    /// The session that created the item; `null` for the person (or for items created before this
    /// was recorded).
    #[serde(default)]
    pub created_by: Option<String>,
    #[serde(default)]
    pub created_by_id: Option<String>,
    /// Role of the sessions that review this item once it is completed. `null`: manual review
    /// (the architect approves or rejects with the CLI, as before).
    #[serde(default)]
    pub reviewer_role: Option<String>,
    /// Pins the review to one session by name.
    #[serde(default)]
    pub reviewer_agent: Option<String>,
    #[serde(default)]
    pub reviewer_agent_id: Option<String>,
    /// The reviewer role was not given when the item was created: it is the owner role (default).
    #[serde(default)]
    pub reviewer_defaulted: bool,
    /// The session that holds the review (the item is `reviewing`).
    #[serde(default)]
    pub reviewer: Option<String>,
    #[serde(default)]
    pub reviewer_id: Option<String>,
    /// Stable target identity for a rejected item's return route.
    #[serde(default)]
    pub return_to_id: Option<String>,
    /// Branch and folder the reviewer confirmed with the person.
    #[serde(default)]
    pub review_branch: Option<String>,
    #[serde(default)]
    pub review_folder: Option<String>,
    /// For a bug found during a review: the item it was found in (`T-<n>`).
    #[serde(default)]
    pub found_in: Option<String>,
    /// One optional link to the problem this item tracks in an outside system (a GitHub issue, a
    /// Jira ticket, ...): an absolute http or https URL. Only a label with a link: drtasks never
    /// calls that system and never syncs a status. Not inherited; no effect on anything else.
    #[serde(default)]
    pub issue: Option<String>,
    /// A short label for `issue`, computed by the server: `org/repo#123` (GitHub), `group/project#12`
    /// (GitLab), `KEY-123` (Jira), otherwise the host name. `null` without an issue.
    #[serde(default)]
    pub issue_label: Option<String>,
    /// Why the item waits in the queue (computed, never stored): see `Waiting`. `null` while a
    /// session that could take it is listening.
    #[serde(default)]
    pub waiting: Option<Waiting>,
    /// While the session that works on the item is limited by its Claude usage limit: when the
    /// limit ends (UTC, ISO). The status stays `in_progress` (or `reviewing`); no ping is sent and
    /// the item is not `stalled` while the limit lasts.
    #[serde(default)]
    pub paused_until: Option<String>,
    /// What the item cost in tokens, from its work segments (see `Cost`): computed when read, never
    /// stored; for a container the sum of the work items below it. Older servers did not send it.
    #[serde(default)]
    pub cost: Option<Cost>,
    /// The files and images attached to this item (`drtasks attach`), oldest first; never their
    /// bytes. Older servers did not send them.
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    /// When the session that holds this item (the implementer, or the reviewer during a review)
    /// last gave an agent response: an explicit call that carries its name (register, start,
    /// progress, complete, ...). The silent ticks of `wait` and `hold` do not count. `null` when
    /// nobody holds it. For a UI; see `status` `stalled`.
    #[serde(default)]
    pub holder_seen_at: Option<String>,
    /// Whether the person confirmed branch and folder (`drtasks start` / `review-start`) for the
    /// current hold. An item that is held but not confirmed is delivered again by `wait`.
    #[serde(default)]
    pub confirmed: bool,
    /// First explicit acknowledgement by the holder that a queued delivery reached the thread.
    #[serde(default)]
    pub received_at: Option<String>,
    /// The last note the holder reported with `drtasks progress`, and when.
    #[serde(default)]
    pub last_progress: Option<ProgressNote>,
    /// Timeline of a work item (task, bug), derived from its history, never stored: the time of
    /// the FIRST `assigned` event (the first time an agent picked it; later picks after a
    /// rejection or a release do not move it). `null` if never picked, and for containers.
    #[serde(default)]
    pub first_started_at: Option<String>,
    /// The time of the `approved` event while the item is `done`; `null` otherwise.
    #[serde(default)]
    pub finished_at: Option<String>,
    /// The time of the `cancelled` event while the item is `cancelled`; `null` otherwise. A
    /// container whose status is only rolled up from cancelled children has none.
    #[serde(default)]
    pub cancelled_at: Option<String>,
    /// The reason given with `drtasks cancel` (markdown), while the item is `cancelled`.
    #[serde(default)]
    pub cancel_reason: Option<String>,
    /// The time of the last `edited` event (`drtasks edit`), derived from the history; `null` if the
    /// item was never edited. Older servers did not send it.
    #[serde(default)]
    pub edited_at: Option<String>,
    /// How many times a review sent the item back (the number of `rejected` events).
    #[serde(default)]
    pub review_rounds: u32,
    /// The implementer handed the item in as blocked: it waits in review for an answer to its question
    /// (the feedback), not for a review of finished work. Only while it is `in_review` or `reviewing`.
    #[serde(default)]
    pub blocked: bool,
    /// Whole seconds from `created_at` to `first_started_at`, or to now while the item is still
    /// unpicked (the queue time). `null` for containers.
    #[serde(default)]
    pub wait_seconds: Option<i64>,
    /// For a container (epic, feature, story): the time span of the work items below it.
    /// `null` for task and bug.
    #[serde(default)]
    pub span: Option<Span>,
    pub project: String,
    pub title: String,
    pub description: String,
    pub acceptance: String,
    pub assignee_role: String,
    pub points: Option<f64>,
    /// Whole-number rating on a completed task or bug; containers carry a computed average.
    #[serde(default)]
    pub rating: Option<f64>,
    /// Optional comment stored with a work item's rating; never inherited by containers.
    #[serde(default)]
    pub rating_comment: Option<String>,
    /// Number of rated descendant tasks and bugs used for a container average.
    #[serde(default)]
    pub rating_count: Option<u32>,
    pub status: String,
    pub holder: Option<String>,
    #[serde(default)]
    pub holder_id: Option<String>,
    pub worker: Option<String>,
    #[serde(default)]
    pub worker_id: Option<String>,
    pub branch: Option<String>,
    pub folder: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// The small server payload the Codex bridge re-reads before queuing a delivery.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct TaskDeliveryState {
    pub status: String,
    #[serde(default)]
    pub holder_id: Option<String>,
    #[serde(default)]
    pub reviewer_id: Option<String>,
    #[serde(default)]
    pub received_at: Option<String>,
}

impl TaskDeliveryState {
    pub fn is_held_by(&self, session_id: &str) -> bool {
        match self.status.as_str() {
            "in_progress" => self.holder_id.as_deref() == Some(session_id),
            "reviewing" => self.reviewer_id.as_deref() == Some(session_id),
            _ => false,
        }
    }
}

/// Token counts, four kinds kept apart (over 99% of the volume is a session re-reading its context,
/// so one total would mostly measure how long it ran). `None` is UNKNOWN (shown as n/a), never 0.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Tokens {
    /// Tokens the model wrote.
    #[serde(default)]
    pub output: Option<i64>,
    /// Fresh input tokens (not read from the cache).
    #[serde(default)]
    pub input: Option<i64>,
    /// Tokens written to the prompt cache.
    #[serde(default)]
    pub cache_write: Option<i64>,
    /// Tokens read from the prompt cache.
    #[serde(default)]
    pub cache_read: Option<i64>,
}

/// One period in which a session worked on an item (`work`) or reviewed it (`review`). `tokens` is
/// what the session spent in that period: its last reported counts minus its start counts (each
/// `None` while one of them is unknown). `state` is `ok`, `unknown` (a count is missing) or `shared`
/// (the session had two open segments at once: the delta is split evenly).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Segment {
    pub id: i64,
    /// The review round: 1 for the first pass, one more after each rejection.
    pub round: i64,
    pub kind: String,
    /// Stable internal identity; `session` remains the historical label snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub session: String,
    pub state: String,
    pub started_at: String,
    /// `null` while the segment is open.
    #[serde(default)]
    pub ended_at: Option<String>,
    /// `completed`, `released`, `cancelled` or `crashed`; `null` while open.
    #[serde(default)]
    pub end_reason: Option<String>,
    /// The last model the session was seen using in this segment.
    #[serde(default)]
    pub model: Option<String>,
    /// When the counts last changed.
    #[serde(default)]
    pub last_changed_at: Option<String>,
    pub tokens: Tokens,
}

/// The cost of an item: its segments and the sums. A sum is `None` when no segment contributes a
/// known value. `partial` is true when any segment of the item (or, for a container, of the work
/// items below it) has unknown counts, or a PICK has no segment (more `assigned` events than work
/// segments, or more `review_assigned` events than review segments: picked before segments
/// existed): the sums are then "at least". No money estimate: only token counts.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Cost {
    pub segments: Vec<Segment>,
    pub work: Tokens,
    pub review: Tokens,
    pub total: Tokens,
    pub partial: bool,
    /// How many segments have unknown counts (for a container: below it).
    #[serde(default)]
    pub unknown_segments: i64,
    /// How many work picks (`assigned` events) have no work segment: picked before the cost was
    /// counted. Decided per pick, not per item (for a container: below it).
    #[serde(default)]
    pub uncounted_work: i64,
    /// The same for review picks (`review_assigned` events without a review segment).
    #[serde(default)]
    pub uncounted_review: i64,
}

/// What a session reports about its own token use (counted by the CLI from its Claude Code
/// transcript, never by the agent). Every count is optional; `model` is the last model seen.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct UsageReport {
    #[serde(default)]
    pub output: Option<i64>,
    #[serde(default)]
    pub input: Option<i64>,
    #[serde(default)]
    pub cache_write: Option<i64>,
    #[serde(default)]
    pub cache_read: Option<i64>,
    #[serde(default)]
    pub model: Option<String>,
}

/// A file attached to an item. The bytes stay on the server (`GET /ui/files/<id>`). `kind` is
/// `image` (png, jpeg, gif or webp, detected from the bytes) or `file` (everything else, always a
/// download); `mime` is the detected type: the image type for an image, a label for a file that
/// is never used to serve it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Attachment {
    pub id: i64,
    pub name: String,
    pub size: i64,
    pub mime: String,
    pub kind: String,
    pub created_at: String,
    /// The session that attached it; `null` for the person.
    #[serde(default)]
    pub by: Option<String>,
}

/// The actual time span of a container, from the work items below it at any depth. Computed when
/// it is read, never stored.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Span {
    /// The earliest `first_started_at` of a descendant work item; `null` while none was picked.
    pub start: Option<String>,
    /// The latest `finished_at` of the descendant work items, once ALL of them are done (and there
    /// is at least one); `null` otherwise.
    pub end: Option<String>,
    /// `true` while `end` is `null`: the bar runs to "now".
    pub open: bool,
}

/// A note reported with `drtasks progress`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ProgressNote {
    pub note: String,
    pub at: String,
}

/// One entry of a task's history (`created`, `assigned`, `started`, `progress`, `ping`,
/// `completed`, `rejected`, `approved`, `released`, `cancelled`, `note`, `issue`, `edited`). An
/// `edited` event's `text` is a JSON object with one entry per changed field: `{"title": {"old":
/// "...", "new": "..."}}` (fields: title, description, acceptance, points, role, reviewer_role,
/// priority, kind, parent).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TaskEvent {
    pub at: String,
    pub kind: String,
    pub session: Option<String>,
    /// Stable internal identity; `session` remains the historical label snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub text: Option<String>,
    /// Only on a `note` event: the session the note is for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_id: Option<String>,
    /// Only on a `note` event: `queued` (not delivered yet), `delivered` or `dropped` (the item
    /// was cancelled or reassigned before the note was delivered).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<String>,
    /// Only on a delivered `note` event: when the recipient got it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_at: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Session {
    /// Stable server-issued identity. Names are display labels and can change.
    #[serde(default)]
    pub id: String,
    /// Whether this old identity was replaced after its label was reused.
    #[serde(default)]
    pub retired: bool,
    /// Parent session identity for a fork.
    #[serde(default)]
    pub derived_from: Option<String>,
    pub name: String,
    pub project: String,
    pub role: String,
    pub last_seen: String,
    /// The Codex thread this session works in (`register --codex-thread`); `null` for a Claude session.
    #[serde(default)]
    pub codex_thread: Option<String>,
    /// A Codex session is reachable while the host bridge heartbeats for it, within the heartbeat
    /// timeout: a stored thread id alone is not reachability.
    #[serde(default)]
    pub codex_reachable: bool,
    /// The model the session runs on, and when it was last set (`register --model`, `sessions set`).
    /// `null` when unknown: never guessed.
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub model_updated_at: Option<String>,
    /// The reasoning effort of the session, and when it was last set (`register --effort`, `sessions set`).
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub effort_updated_at: Option<String>,
    /// A value set more than 24 hours ago is flagged stale.
    #[serde(default)]
    pub model_stale: bool,
    #[serde(default)]
    pub effort_stale: bool,
    /// A readable name for the session: the one it was registered or renamed with, else the
    /// Claude Code session title it reported, else its name. Empty from an older server.
    #[serde(default)]
    pub display_name: String,
    /// When the Claude usage limit of this session ends (UTC, ISO), while it lasts; `null` otherwise.
    /// A limited session is never offered a task or a review. Older servers did not send it.
    #[serde(default)]
    pub limited_until: Option<String>,
    /// The provider account the session is linked to (`register --account`, `sessions set --account`): its
    /// label and its provider. `null` when it is not linked to one.
    #[serde(default)]
    pub account_label: Option<String>,
    #[serde(default)]
    pub account_provider: Option<String>,
}

/// Why an item that is waiting for a session has not been handed out (computed, never stored).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Waiting {
    /// `limited` (every session that could take it is limited by its Claude usage limit),
    /// `not_listening` (no session of the role has an open `wait`), `pinned_limited` (it is pinned to
    /// `agent`, which is limited: the pin is dropped after `DRTASKS_PIN_WAIT_SECS`) or
    /// `pinned_not_listening` (pinned to `agent`, which is not listening).
    /// For a review (`in_review`) the reasons are: `no_reviewer_connected` (no session of the reviewer
    /// role has an open `wait` or `hold`), `all_reviewers_busy` (they are connected, but busy with other
    /// work: no alarm), `pinned_not_connected` / `pinned_busy` (pinned to `agent`, which is not connected
    /// / busy) and `only_implementer` (the only eligible session is the implementer, `agent`).
    pub reason: String,
    /// The role whose sessions it waits for.
    pub role: String,
    /// The pinned agent, for the two pinned reasons.
    #[serde(default)]
    pub agent: Option<String>,
    /// For `limited` and `pinned_limited`: the earliest end of a limit that matters (UTC, ISO).
    #[serde(default)]
    pub first_reset: Option<String>,
    /// For `pinned_limited`: when the pin will be dropped if the agent is still limited (UTC, ISO).
    #[serde(default)]
    pub pin_drops_at: Option<String>,
}

/// Input for creating an item. Older clients omit `kind` and `parent` (a plain task); containers
/// may omit `assignee_role`, `description` and `acceptance`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct NewTask {
    pub project: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub acceptance: String,
    /// Required for task and bug; ignored (not stored) for epic, feature and story.
    #[serde(default)]
    pub assignee_role: String,
    /// Must be absent for containers: their points roll up from their children.
    #[serde(default)]
    pub points: Option<f64>,
    /// One of `KINDS`; defaults to `task`.
    #[serde(default)]
    pub kind: Option<String>,
    /// Id (`T-<n>`) of the parent item.
    #[serde(default)]
    pub parent: Option<String>,
    /// Tags to put on the new item (normalised by the server: trimmed, lowercased, deduplicated).
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    /// Pin the task to one session by name (task and bug only).
    #[serde(default)]
    pub agent: Option<String>,
    /// Routing priority, higher first; default 0 (task and bug only).
    #[serde(default)]
    pub priority: Option<i64>,
    /// Ids of work items of the same project the new item depends on (task and bug only).
    #[serde(default)]
    pub depends_on: Option<Vec<String>>,
    /// Role of the sessions that review the item after completion (task and bug only). Without it the
    /// owner role is the reviewer role; a task or bug always keeps one.
    #[serde(default)]
    pub reviewer_role: Option<String>,
    /// Pin the review to one session by name; needs `reviewer_role`.
    #[serde(default)]
    pub reviewer_agent: Option<String>,
    /// The item (same project) this bug was found in, for example during a review.
    #[serde(default)]
    pub found_in: Option<String>,
    /// A link to the issue this item tracks in an outside system (http or https).
    #[serde(default)]
    pub issue: Option<String>,
    /// The owner role. Without it the item inherits its parent's owner, else takes the role of the
    /// creating session (`name`); with none of these the item is refused.
    #[serde(default)]
    pub owner_role: Option<String>,
    /// The creating session's name: its role is the owner when nothing else gives one, and it is
    /// recorded as `created_by`. Without it the person creates the item.
    #[serde(default)]
    pub name: Option<String>,
    /// Release the item straight to `todo`, ready for the sessions of its role. Without it the item
    /// starts in `backlog` and is released later with `ready`.
    #[serde(default)]
    pub ready: bool,
}

/// Input for editing an item (`PATCH /api/tasks/:id`): every field is optional, at least one must
/// be given. Tags, dependencies, pins and the issue link have their own calls.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct EditTask {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub acceptance: Option<String>,
    /// Work items only (a container's points roll up from its children).
    #[serde(default)]
    pub points: Option<f64>,
    /// The role that does the item; work items only, and not while the item is in progress or in
    /// review.
    #[serde(default)]
    pub assignee_role: Option<String>,
    #[serde(default)]
    pub reviewer_role: Option<String>,
    /// The owner role of the item (its own, not the inherited one). Containers too.
    #[serde(default)]
    pub owner_role: Option<String>,
    #[serde(default)]
    pub priority: Option<i64>,
    /// `task` or `bug`: work items only switch between these two.
    #[serde(default)]
    pub kind: Option<String>,
    /// Move the item under this parent (`T-<n>`).
    #[serde(default)]
    pub parent: Option<String>,
    /// Move the item to the top level (cannot be combined with `parent`).
    #[serde(default)]
    pub no_parent: bool,
    /// Who edits: a session name; without it the person (the architect).
    #[serde(default)]
    pub name: Option<String>,
}

/// One hit of `GET /api/search`: the item, and, when the search had text, the field that matched
/// and a short excerpt with the match in `[brackets]`. The excerpt is plain text taken from what
/// people wrote: show it as text, never as markup.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SearchHit {
    pub id: String,
    pub kind: String,
    pub status: String,
    pub title: String,
    pub project: String,
    /// The task's quality rating, or a computed average for a container.
    #[serde(default)]
    pub rating: Option<f64>,
    /// Comment stored with an item rating; containers have none.
    #[serde(default)]
    pub rating_comment: Option<String>,
    /// Rated descendant task and bug count for a container.
    #[serde(default)]
    pub rating_count: Option<u32>,
    /// `title`, `description`, `acceptance`, `feedback`, `review`, `cancel`, `note` or `progress`;
    /// `null` for a search without text.
    #[serde(default)]
    pub field: Option<String>,
    #[serde(default)]
    pub excerpt: Option<String>,
    /// The ranking score of a word search (lower is better); `null` otherwise.
    #[serde(default)]
    pub score: Option<f64>,
}

/// The answer of `GET /api/search`: the best `shown` hits of `total`, best first.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct SearchResult {
    /// How many items matched in all.
    pub total: usize,
    /// How many are in `hits` (at most `limit`).
    pub shown: usize,
    pub limit: usize,
    /// A regex search stopped scanning at the size cap: there may be more matches.
    #[serde(default)]
    pub partial: bool,
    pub hits: Vec<SearchHit>,
}

/// One entry of `GET /api/tags`: a tag and how many items carry it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TagCount {
    pub tag: String,
    pub count: u32,
}
