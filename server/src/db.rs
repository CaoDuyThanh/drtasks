//! SQLite-backed storage for sessions, tasks and task events.
//!
//! All state changes go through transactions so a task can never be lost or
//! given to two sessions, and everything is persisted so a server restart
//! re-delivers a held task to the same session.

mod search;
pub use search::{SearchFilters, SearchRequest};

use drtasks_types::{Attachment, Cost, Waiting, EditTask, NewTask, Progress, ProgressNote, Segment, Session, Span, Task, TaskDeliveryState, TaskEvent, Tokens, UsageReport, KINDS};
use crate::clock::Clock;
use crate::settings::{AttachmentLimits, CodexSettings, LimitSettings, ReviewSettings};
use crate::live::LiveSessions;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::fmt;

/// Errors with a plain, human-readable `Display` message.
#[derive(Debug)]
pub enum DbError {
    /// Unknown task id or session name (the payload is that id or name).
    NotFound(String),
    /// Wrong holder or wrong state for the requested change.
    Conflict(String),
    /// Bad input (for example an empty title).
    Invalid(String),
    /// A file or the stored total is over a limit (attachments).
    TooLarge(String),
    Sql(rusqlite::Error),
}

impl fmt::Display for DbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DbError::NotFound(what) => write!(f, "not found: {what}"),
            DbError::Conflict(msg) | DbError::Invalid(msg) | DbError::TooLarge(msg) => write!(f, "{msg}"),
            DbError::Sql(e) => write!(f, "database error: {e}"),
        }
    }
}

impl std::error::Error for DbError {}

impl From<rusqlite::Error> for DbError {
    fn from(e: rusqlite::Error) -> Self {
        DbError::Sql(e)
    }
}

type Result<T> = std::result::Result<T, DbError>;

const NOW: &str = "strftime('%Y-%m-%dT%H:%M:%fZ','now')";
const TASK_COLS: &str = "num, project, title, description, acceptance, assignee_role, points, \
                         status, holder, worker, branch, folder, created_at, updated_at, \
                         kind, parent_num, agent, priority, reviewer_role, reviewer_agent, reviewer, \
                         review_branch, review_folder, found_in, confirmed_at, issue, owner_role, created_by, \
                         reviewer_defaulted, (blocked = 1 AND status IN ('in_review', 'reviewing')) AS blocked, \
                         holder_id, worker_id, reviewer_id, agent_id, reviewer_agent_id, created_by_id, return_to_id, received_at, rating, rating_comment";

/// Schema migrations. Entry `i` upgrades the database from `PRAGMA user_version` = `i` to `i + 1`.
/// Never edit an entry that has shipped; append a new one.
const MIGRATIONS: [&str; 26] = [
    // 1: the schema of the first slice (a database created back then has user_version 0 but
    //    already holds these tables, hence IF NOT EXISTS)
    "CREATE TABLE IF NOT EXISTS sessions (
         name      TEXT PRIMARY KEY,
         project   TEXT NOT NULL,
         role      TEXT NOT NULL,
         last_seen TEXT NOT NULL
     );
     CREATE TABLE IF NOT EXISTS tasks (
         num           INTEGER PRIMARY KEY AUTOINCREMENT,
         project       TEXT NOT NULL,
         title         TEXT NOT NULL,
         description   TEXT NOT NULL,
         acceptance    TEXT NOT NULL,
         assignee_role TEXT NOT NULL,
         points        REAL,
         status        TEXT NOT NULL,
         holder        TEXT,
         worker        TEXT,
         branch        TEXT,
         folder        TEXT,
         created_at    TEXT NOT NULL,
         updated_at    TEXT NOT NULL
     );
     CREATE INDEX IF NOT EXISTS tasks_queue ON tasks (status, project, assignee_role, num);
     CREATE TABLE IF NOT EXISTS task_events (
         id       INTEGER PRIMARY KEY AUTOINCREMENT,
         task_num INTEGER NOT NULL REFERENCES tasks(num),
         at       TEXT NOT NULL,
         kind     TEXT NOT NULL,
         session  TEXT,
         text     TEXT
     );
     CREATE INDEX IF NOT EXISTS task_events_task ON task_events (task_num, id);",
    // 2: item kinds and parent links; existing rows become plain tasks without a parent
    "ALTER TABLE tasks ADD COLUMN kind TEXT NOT NULL DEFAULT 'task';
     ALTER TABLE tasks ADD COLUMN parent_num INTEGER REFERENCES tasks(num);
     CREATE INDEX IF NOT EXISTS tasks_parent ON tasks (parent_num, num);",
    // 3: tags (free-form labels on any item)
    "CREATE TABLE IF NOT EXISTS task_tags (
         task_num INTEGER NOT NULL REFERENCES tasks(num),
         tag      TEXT NOT NULL,
         PRIMARY KEY (task_num, tag)
     );
     CREATE INDEX IF NOT EXISTS task_tags_tag ON task_tags (tag);",
    // 4: routing controls: pin a task to one session, order by priority
    "ALTER TABLE tasks ADD COLUMN agent TEXT;
     ALTER TABLE tasks ADD COLUMN priority INTEGER NOT NULL DEFAULT 0;
     CREATE INDEX IF NOT EXISTS tasks_route ON tasks (project, assignee_role, status, priority, num);",
    // 5: dependencies between work items
    "CREATE TABLE IF NOT EXISTS task_deps (
         task_num       INTEGER NOT NULL REFERENCES tasks(num),
         depends_on_num INTEGER NOT NULL REFERENCES tasks(num),
         PRIMARY KEY (task_num, depends_on_num)
     );
     CREATE INDEX IF NOT EXISTS task_deps_on ON task_deps (depends_on_num);",
    // 6: reviews are routed work. `reviewer_role` / `reviewer_agent` say who may review,
    //    `reviewer` holds the session, `review_branch` / `review_folder` what it confirmed,
    //    `found_in` links a bug to the item it was found in, and `return_to` remembers the
    //    session that implemented a rejected item so it can be offered to it first.
    "ALTER TABLE tasks ADD COLUMN reviewer_role TEXT;
     ALTER TABLE tasks ADD COLUMN reviewer_agent TEXT;
     ALTER TABLE tasks ADD COLUMN reviewer TEXT;
     ALTER TABLE tasks ADD COLUMN review_branch TEXT;
     ALTER TABLE tasks ADD COLUMN review_folder TEXT;
     ALTER TABLE tasks ADD COLUMN found_in INTEGER REFERENCES tasks(num);
     ALTER TABLE tasks ADD COLUMN return_to TEXT;
     CREATE INDEX IF NOT EXISTS tasks_review ON tasks (status, project, reviewer_role, priority, num);",
    // 7: session identity (the Claude Code session id a name was registered with) and a display
    //    name that follows the Claude Code session title
    "ALTER TABLE sessions ADD COLUMN session_key TEXT;
     ALTER TABLE sessions ADD COLUMN display_name TEXT;",
    // 8: status and stalled v2. A picked item is `in_progress` (a picked review `reviewing`) at
    //    once; the moment the person confirmed branch and folder is `confirmed_at`. `held_since`
    //    is when the current hold began; `ping_sent_at` is the first ping of the current silence
    //    (what `stalled` counts from) and `last_ping_at` the latest ping (what the next ping counts
    //    from). `agent_seen_at` is the last explicit call of a session: its agent response.
    //    Rows in the old awaiting states become working and unconfirmed; rows that were already
    //    working count as confirmed.
    "ALTER TABLE tasks ADD COLUMN confirmed_at TEXT;
     ALTER TABLE tasks ADD COLUMN held_since TEXT;
     ALTER TABLE tasks ADD COLUMN ping_sent_at TEXT;
     ALTER TABLE tasks ADD COLUMN last_ping_at TEXT;
     ALTER TABLE sessions ADD COLUMN agent_seen_at TEXT;
     UPDATE tasks SET confirmed_at = updated_at WHERE status IN ('in_progress', 'reviewing');
     UPDATE tasks SET status = 'in_progress', confirmed_at = NULL WHERE status = 'awaiting_confirmation';
     UPDATE tasks SET status = 'reviewing', confirmed_at = NULL WHERE status = 'awaiting_review_confirmation';
     UPDATE tasks SET held_since = strftime('%Y-%m-%dT%H:%M:%fZ','now')
         WHERE status IN ('in_progress', 'reviewing');
     UPDATE sessions SET agent_seen_at = strftime('%Y-%m-%dT%H:%M:%fZ','now');",
    // 9: notes to the session that holds an item (`drtasks note`). The text and the sender are the
    //    `note` event of the history; this table says who it is for and whether it was delivered
    //    (`delivered_at`) or dropped (`dropped_at`: the item was cancelled or reassigned first).
    "CREATE TABLE IF NOT EXISTS task_notes (
         event_id     INTEGER PRIMARY KEY REFERENCES task_events(id),
         task_num     INTEGER NOT NULL REFERENCES tasks(num),
         recipient    TEXT NOT NULL,
         delivered_at TEXT,
         dropped_at   TEXT
     );
     CREATE INDEX IF NOT EXISTS task_notes_recipient ON task_notes (recipient, delivered_at, dropped_at);
     CREATE INDEX IF NOT EXISTS task_notes_task ON task_notes (task_num);",
    // 10: search. One row per item in an FTS5 table, one column per kind of text written about it
    //     (the title, the description, the acceptance criteria, the implementer's feedback, review
    //     comments, the cancel reason, notes and progress notes); rowid = the item's number.
    //     Triggers keep it in sync; the backfill indexes what is already there.
    "CREATE VIRTUAL TABLE IF NOT EXISTS task_search USING fts5(
         title, description, acceptance, feedback, review, cancel, note, progress,
         tokenize = 'unicode61 remove_diacritics 2'
     );
     INSERT INTO task_search (rowid, title, description, acceptance, feedback, review, cancel, note, progress)
     SELECT t.num, t.title, t.description, t.acceptance,
            (SELECT group_concat(x.text, char(10)) FROM (SELECT text FROM task_events e WHERE e.task_num = t.num AND e.kind = 'completed' AND e.text IS NOT NULL ORDER BY e.id) x),
            (SELECT group_concat(x.text, char(10)) FROM (SELECT text FROM task_events e WHERE e.task_num = t.num AND e.kind IN ('rejected', 'approved') AND e.text IS NOT NULL ORDER BY e.id) x),
            (SELECT group_concat(x.text, char(10)) FROM (SELECT text FROM task_events e WHERE e.task_num = t.num AND e.kind = 'cancelled' AND e.text IS NOT NULL ORDER BY e.id) x),
            (SELECT group_concat(x.text, char(10)) FROM (SELECT text FROM task_events e WHERE e.task_num = t.num AND e.kind = 'note' AND e.text IS NOT NULL ORDER BY e.id) x),
            (SELECT group_concat(x.text, char(10)) FROM (SELECT text FROM task_events e WHERE e.task_num = t.num AND e.kind = 'progress' AND e.text IS NOT NULL GROUP BY text ORDER BY MIN(e.id)) x)
     FROM tasks t;
     CREATE TRIGGER IF NOT EXISTS task_search_insert AFTER INSERT ON tasks BEGIN
         INSERT INTO task_search (rowid, title, description, acceptance) VALUES (new.num, new.title, new.description, new.acceptance);
     END;
     CREATE TRIGGER IF NOT EXISTS task_search_update AFTER UPDATE OF title, description, acceptance ON tasks BEGIN
         UPDATE task_search SET title = new.title, description = new.description, acceptance = new.acceptance WHERE rowid = new.num;
     END;
     CREATE TRIGGER IF NOT EXISTS task_search_feedback AFTER INSERT ON task_events
     WHEN new.kind = 'completed' AND new.text IS NOT NULL BEGIN
         UPDATE task_search SET feedback = CASE WHEN COALESCE(feedback, '') = '' THEN new.text ELSE feedback || char(10) || new.text END WHERE rowid = new.task_num;
     END;
     CREATE TRIGGER IF NOT EXISTS task_search_review AFTER INSERT ON task_events
     WHEN new.kind IN ('rejected', 'approved') AND new.text IS NOT NULL BEGIN
         UPDATE task_search SET review = CASE WHEN COALESCE(review, '') = '' THEN new.text ELSE review || char(10) || new.text END WHERE rowid = new.task_num;
     END;
     CREATE TRIGGER IF NOT EXISTS task_search_cancel AFTER INSERT ON task_events
     WHEN new.kind = 'cancelled' AND new.text IS NOT NULL BEGIN
         UPDATE task_search SET cancel = CASE WHEN COALESCE(cancel, '') = '' THEN new.text ELSE cancel || char(10) || new.text END WHERE rowid = new.task_num;
     END;
     CREATE TRIGGER IF NOT EXISTS task_search_note AFTER INSERT ON task_events
     WHEN new.kind = 'note' AND new.text IS NOT NULL BEGIN
         UPDATE task_search SET note = CASE WHEN COALESCE(note, '') = '' THEN new.text ELSE note || char(10) || new.text END WHERE rowid = new.task_num;
     END;
     CREATE TRIGGER IF NOT EXISTS task_search_progress AFTER INSERT ON task_events
     WHEN new.kind = 'progress' AND new.text IS NOT NULL
          AND instr(COALESCE((SELECT progress FROM task_search WHERE rowid = new.task_num), ''), new.text) = 0 BEGIN
         UPDATE task_search SET progress = CASE WHEN COALESCE(progress, '') = '' THEN new.text ELSE progress || char(10) || new.text END WHERE rowid = new.task_num;
     END;",
    // 11: the issue of an item (`drtasks issue`): one optional link to the problem it tracks in an
    //     outside system. The link is part of the text that search looks through, and FTS5 cannot add
    //     a column, so the search table is made again with an `issue` column, its triggers with it,
    //     and filled from the items and their history (the same backfill as migration 10).
    "ALTER TABLE tasks ADD COLUMN issue TEXT;
     DROP TRIGGER IF EXISTS task_search_insert; DROP TRIGGER IF EXISTS task_search_update;
     DROP TRIGGER IF EXISTS task_search_feedback; DROP TRIGGER IF EXISTS task_search_review;
     DROP TRIGGER IF EXISTS task_search_cancel; DROP TRIGGER IF EXISTS task_search_note;
     DROP TRIGGER IF EXISTS task_search_progress;
     DROP TABLE IF EXISTS task_search;
     CREATE VIRTUAL TABLE task_search USING fts5(
         title, description, acceptance, feedback, review, cancel, note, progress, issue,
         tokenize = 'unicode61 remove_diacritics 2'
     );
     INSERT INTO task_search (rowid, title, description, acceptance, feedback, review, cancel, note, progress, issue)
     SELECT t.num, t.title, t.description, t.acceptance,
            (SELECT group_concat(x.text, char(10)) FROM (SELECT text FROM task_events e WHERE e.task_num = t.num AND e.kind = 'completed' AND e.text IS NOT NULL ORDER BY e.id) x),
            (SELECT group_concat(x.text, char(10)) FROM (SELECT text FROM task_events e WHERE e.task_num = t.num AND e.kind IN ('rejected', 'approved') AND e.text IS NOT NULL ORDER BY e.id) x),
            (SELECT group_concat(x.text, char(10)) FROM (SELECT text FROM task_events e WHERE e.task_num = t.num AND e.kind = 'cancelled' AND e.text IS NOT NULL ORDER BY e.id) x),
            (SELECT group_concat(x.text, char(10)) FROM (SELECT text FROM task_events e WHERE e.task_num = t.num AND e.kind = 'note' AND e.text IS NOT NULL ORDER BY e.id) x),
            (SELECT group_concat(x.text, char(10)) FROM (SELECT text FROM task_events e WHERE e.task_num = t.num AND e.kind = 'progress' AND e.text IS NOT NULL GROUP BY text ORDER BY MIN(e.id)) x),
            t.issue
     FROM tasks t;
     CREATE TRIGGER task_search_insert AFTER INSERT ON tasks BEGIN
         INSERT INTO task_search (rowid, title, description, acceptance, issue) VALUES (new.num, new.title, new.description, new.acceptance, new.issue);
     END;
     CREATE TRIGGER task_search_update AFTER UPDATE OF title, description, acceptance, issue ON tasks BEGIN
         UPDATE task_search SET title = new.title, description = new.description, acceptance = new.acceptance, issue = new.issue WHERE rowid = new.num;
     END;
     CREATE TRIGGER task_search_feedback AFTER INSERT ON task_events
     WHEN new.kind = 'completed' AND new.text IS NOT NULL BEGIN
         UPDATE task_search SET feedback = CASE WHEN COALESCE(feedback, '') = '' THEN new.text ELSE feedback || char(10) || new.text END WHERE rowid = new.task_num;
     END;
     CREATE TRIGGER task_search_review AFTER INSERT ON task_events
     WHEN new.kind IN ('rejected', 'approved') AND new.text IS NOT NULL BEGIN
         UPDATE task_search SET review = CASE WHEN COALESCE(review, '') = '' THEN new.text ELSE review || char(10) || new.text END WHERE rowid = new.task_num;
     END;
     CREATE TRIGGER task_search_cancel AFTER INSERT ON task_events
     WHEN new.kind = 'cancelled' AND new.text IS NOT NULL BEGIN
         UPDATE task_search SET cancel = CASE WHEN COALESCE(cancel, '') = '' THEN new.text ELSE cancel || char(10) || new.text END WHERE rowid = new.task_num;
     END;
     CREATE TRIGGER task_search_note AFTER INSERT ON task_events
     WHEN new.kind = 'note' AND new.text IS NOT NULL BEGIN
         UPDATE task_search SET note = CASE WHEN COALESCE(note, '') = '' THEN new.text ELSE note || char(10) || new.text END WHERE rowid = new.task_num;
     END;
     CREATE TRIGGER task_search_progress AFTER INSERT ON task_events
     WHEN new.kind = 'progress' AND new.text IS NOT NULL
          AND instr(COALESCE((SELECT progress FROM task_search WHERE rowid = new.task_num), ''), new.text) = 0 BEGIN
         UPDATE task_search SET progress = CASE WHEN COALESCE(progress, '') = '' THEN new.text ELSE progress || char(10) || new.text END WHERE rowid = new.task_num;
     END;",
    // 12: attachments. The bytes live in `attachment_blobs`, one row per distinct content (the sha256
    //     is unique, so identical bytes are stored once); `attachments` names a blob for an item.
    //     Task queries never touch `data`.
    "CREATE TABLE attachment_blobs (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         sha256 TEXT NOT NULL UNIQUE,
         size INTEGER NOT NULL,
         mime TEXT NOT NULL,
         kind TEXT NOT NULL,
         data BLOB NOT NULL
     );
     CREATE TABLE attachments (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         task_num INTEGER NOT NULL REFERENCES tasks(num),
         name TEXT NOT NULL,
         blob_id INTEGER NOT NULL REFERENCES attachment_blobs(id),
         created_at TEXT NOT NULL,
         created_by TEXT,
         UNIQUE (task_num, name)
     );
     CREATE INDEX attachments_blob ON attachments (blob_id);",
    // 13: cost per task. One row per period in which a session worked on (`work`) or reviewed
    //     (`review`) an item. The CLI reports the token counts it reads from its own Claude Code
    //     transcript: `start_*` when the item was picked, `last_*` while it works. NULL is UNKNOWN
    //     (shown as n/a), never 0; a total is last - start, computed when read, never stored.
    "CREATE TABLE work_segments (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         task_num INTEGER NOT NULL REFERENCES tasks(num),
         session TEXT NOT NULL,
         kind TEXT NOT NULL,
         round INTEGER NOT NULL,
         started_at TEXT NOT NULL,
         ended_at TEXT,
         end_reason TEXT,
         start_output INTEGER, start_input INTEGER, start_cache_write INTEGER, start_cache_read INTEGER,
         last_output INTEGER, last_input INTEGER, last_cache_write INTEGER, last_cache_read INTEGER,
         last_changed_at TEXT,
         state TEXT NOT NULL DEFAULT 'unknown',
         model TEXT
     );
     CREATE INDEX work_segments_task ON work_segments (task_num);
     CREATE INDEX work_segments_open ON work_segments (session, ended_at);",
    // 14: usage limits. A session that reached its Claude usage limit has `limited_until` (UTC
    //     ISO; the hook reports it, the server clears it when the time has passed or the session
    //     answers again); `limit_reported_at` is when it was first seen. `acked_at` is when the
    //     session acknowledged a pick (hold, start or progress); a pick that stays without it goes
    //     back. `pin_wait_since` is when a pinned item started to wait for a limited agent. What
    //     is in progress or under review now counts as acknowledged.
    "ALTER TABLE sessions ADD COLUMN limited_until TEXT;
     ALTER TABLE sessions ADD COLUMN limit_reported_at TEXT;
     ALTER TABLE tasks ADD COLUMN acked_at TEXT;
     ALTER TABLE tasks ADD COLUMN pin_wait_since TEXT;
     UPDATE tasks SET acked_at = strftime('%Y-%m-%dT%H:%M:%fZ','now')
         WHERE status IN ('in_progress', 'reviewing');",
    // 15: the owner role of an item and the session that created it. `owner_role` is the item's
    //     own owner (NULL: it inherits its parent's, see `owner_role` in the read path); existing
    //     items have none and keep today's behaviour. `created_by` is the creating session's name
    //     (NULL for the person, or for items created before this was recorded).
    "ALTER TABLE tasks ADD COLUMN owner_role TEXT;
     ALTER TABLE tasks ADD COLUMN created_by TEXT;",
    // 16: a task or bug created under the rule that it always has a reviewer role. `reviewer_required`
    //     marks such an item (rows from before keep NULL reviewer roles, the manual review, and may clear
    //     them); `reviewer_defaulted` marks a reviewer role that was taken from the owner role.
    "ALTER TABLE tasks ADD COLUMN reviewer_required INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE tasks ADD COLUMN reviewer_defaulted INTEGER NOT NULL DEFAULT 0;",
    // 17: Codex sessions. `codex_thread` is the thread a session works in (`register --codex-thread`);
    //     `codex_seen_at` is the last heartbeat of the host bridge for it: reachable while it is recent.
    "ALTER TABLE sessions ADD COLUMN codex_thread TEXT;
     ALTER TABLE sessions ADD COLUMN codex_seen_at TEXT;",
    // 18: the `backlog` status, before `todo`, for tasks and bugs. The status is free text (no CHECK),
    //     so no column changes: existing rows keep their status; new items start in `backlog` unless they
    //     are created ready (see `ready`). Containers show `backlog` while all their work items are.
    "SELECT 1;",
    // 19: the model and the effort of a session, each with the time it was last set (`register --model`
    //     and `--effort`, `sessions set`). NULL: unknown, never guessed.
    "ALTER TABLE sessions ADD COLUMN model TEXT;
     ALTER TABLE sessions ADD COLUMN model_updated_at TEXT;
     ALTER TABLE sessions ADD COLUMN effort TEXT;
     ALTER TABLE sessions ADD COLUMN effort_updated_at TEXT;",
    // 20: quota per provider account (T-93). An account is a label (shared by the sessions that name it)
    //     and its provider; each window (`5h`, `weekly`) has one reading, replaced by the next one. The
    //     percent is never guessed: a missing reading is no row. A session links to its account by id.
    "CREATE TABLE IF NOT EXISTS accounts (
         id          INTEGER PRIMARY KEY AUTOINCREMENT,
         provider    TEXT NOT NULL,
         label       TEXT NOT NULL UNIQUE,
         external_id TEXT
     );
     CREATE TABLE IF NOT EXISTS account_limits (
         account_id   INTEGER NOT NULL REFERENCES accounts(id),
         window       TEXT NOT NULL,
         used_percent REAL NOT NULL,
         resets_at    TEXT,
         updated_at   TEXT NOT NULL,
         source       TEXT NOT NULL,
         PRIMARY KEY (account_id, window)
     );
     ALTER TABLE sessions ADD COLUMN account_id INTEGER;",
    // 21: a blocked hand-in (T-118). A developer that cannot go on without an answer hands the item in as
    //     `blocked`: the history event is `blocked` (not `completed`) and `tasks.blocked` marks it while it
    //     waits in review. The reviewer's answer (`reject`) is an `answered` event. Neither is a review
    //     round. The search triggers read both kinds: the question is feedback, the answer a review text.
    "ALTER TABLE tasks ADD COLUMN blocked INTEGER NOT NULL DEFAULT 0;
     DROP TRIGGER IF EXISTS task_search_feedback;
     CREATE TRIGGER task_search_feedback AFTER INSERT ON task_events
     WHEN new.kind IN ('completed', 'blocked') AND new.text IS NOT NULL BEGIN
         UPDATE task_search SET feedback = CASE WHEN COALESCE(feedback, '') = '' THEN new.text ELSE feedback || char(10) || new.text END WHERE rowid = new.task_num;
     END;
     DROP TRIGGER IF EXISTS task_search_review;
     CREATE TRIGGER task_search_review AFTER INSERT ON task_events
     WHEN new.kind IN ('rejected', 'approved', 'answered') AND new.text IS NOT NULL BEGIN
         UPDATE task_search SET review = CASE WHEN COALESCE(review, '') = '' THEN new.text ELSE review || char(10) || new.text END WHERE rowid = new.task_num;
     END;",
    // 22: stable server identities. Names remain unique, readable labels; provider-native ids map
    // to the identity. Duplicate legacy keys keep their extra owners as aliases.
    "ALTER TABLE sessions ADD COLUMN session_id TEXT;
     ALTER TABLE sessions ADD COLUMN derived_from TEXT;
     ALTER TABLE sessions ADD COLUMN retired_at TEXT;
     UPDATE sessions SET session_id = lower(hex(randomblob(16))) WHERE session_id IS NULL;
     CREATE UNIQUE INDEX sessions_session_id ON sessions(session_id);
     CREATE TABLE session_natives (
         native_id TEXT PRIMARY KEY,
         provider TEXT NOT NULL,
         session_id TEXT NOT NULL REFERENCES sessions(session_id)
     );
     CREATE TABLE session_native_aliases (
         native_id TEXT NOT NULL,
         provider TEXT NOT NULL,
         session_id TEXT NOT NULL REFERENCES sessions(session_id),
         PRIMARY KEY(native_id, provider, session_id)
     );
     INSERT INTO session_natives(native_id, provider, session_id)
         SELECT session_key, 'claude', session_id FROM sessions
         WHERE session_key IS NOT NULL AND session_key != '' ORDER BY rowid
         ON CONFLICT(native_id) DO NOTHING;
     INSERT INTO session_native_aliases(native_id, provider, session_id)
         SELECT s.session_key, 'claude', s.session_id FROM sessions s
         WHERE s.session_key IS NOT NULL AND s.session_key != ''
           AND EXISTS (SELECT 1 FROM session_natives n WHERE n.native_id = s.session_key AND n.session_id != s.session_id);
     INSERT INTO session_natives(native_id, provider, session_id)
         SELECT codex_thread, 'codex', session_id FROM sessions
         WHERE codex_thread IS NOT NULL AND codex_thread != '' ORDER BY rowid
         ON CONFLICT(native_id) DO NOTHING;
     INSERT INTO session_native_aliases(native_id, provider, session_id)
         SELECT s.codex_thread, 'codex', s.session_id FROM sessions s
         WHERE s.codex_thread IS NOT NULL AND s.codex_thread != ''
           AND EXISTS (SELECT 1 FROM session_natives n WHERE n.native_id = s.codex_thread AND n.session_id != s.session_id);
     CREATE INDEX sessions_active ON sessions(retired_at, name);
     ALTER TABLE tasks ADD COLUMN holder_id TEXT;
     ALTER TABLE tasks ADD COLUMN worker_id TEXT;
     ALTER TABLE tasks ADD COLUMN reviewer_id TEXT;
     ALTER TABLE tasks ADD COLUMN agent_id TEXT;
     ALTER TABLE tasks ADD COLUMN reviewer_agent_id TEXT;
     ALTER TABLE tasks ADD COLUMN return_to_id TEXT;
     ALTER TABLE tasks ADD COLUMN created_by_id TEXT;
     UPDATE tasks SET holder_id=(SELECT session_id FROM sessions WHERE name=holder), worker_id=(SELECT session_id FROM sessions WHERE name=worker), reviewer_id=(SELECT session_id FROM sessions WHERE name=reviewer), agent_id=(SELECT session_id FROM sessions WHERE name=agent), reviewer_agent_id=(SELECT session_id FROM sessions WHERE name=reviewer_agent), return_to_id=(SELECT session_id FROM sessions WHERE name=return_to), created_by_id=(SELECT session_id FROM sessions WHERE name=created_by);
     ALTER TABLE task_events ADD COLUMN session_id TEXT;
     UPDATE task_events SET session_id=(SELECT session_id FROM sessions WHERE name=task_events.session);
     ALTER TABLE work_segments ADD COLUMN session_id TEXT;
     UPDATE work_segments SET session_id=(SELECT session_id FROM sessions WHERE name=work_segments.session);
     ALTER TABLE task_notes ADD COLUMN recipient_id TEXT;
     UPDATE task_notes SET recipient_id=(SELECT session_id FROM sessions WHERE name=task_notes.recipient);
     CREATE TRIGGER tasks_session_ids AFTER INSERT ON tasks BEGIN
         UPDATE tasks SET holder_id=(SELECT session_id FROM sessions WHERE name=NEW.holder), worker_id=(SELECT session_id FROM sessions WHERE name=NEW.worker), reviewer_id=(SELECT session_id FROM sessions WHERE name=NEW.reviewer), agent_id=(SELECT session_id FROM sessions WHERE name=NEW.agent), reviewer_agent_id=(SELECT session_id FROM sessions WHERE name=NEW.reviewer_agent), return_to_id=(SELECT session_id FROM sessions WHERE name=NEW.return_to), created_by_id=(SELECT session_id FROM sessions WHERE name=NEW.created_by) WHERE num=NEW.num;
     END;
     CREATE TRIGGER tasks_session_ids_update AFTER UPDATE OF holder, worker, reviewer, agent, reviewer_agent, return_to, created_by ON tasks BEGIN
         UPDATE tasks SET holder_id=(SELECT session_id FROM sessions WHERE name=NEW.holder), worker_id=(SELECT session_id FROM sessions WHERE name=NEW.worker), reviewer_id=(SELECT session_id FROM sessions WHERE name=NEW.reviewer), agent_id=(SELECT session_id FROM sessions WHERE name=NEW.agent), reviewer_agent_id=(SELECT session_id FROM sessions WHERE name=NEW.reviewer_agent), return_to_id=(SELECT session_id FROM sessions WHERE name=NEW.return_to), created_by_id=(SELECT session_id FROM sessions WHERE name=NEW.created_by) WHERE num=NEW.num;
     END;
     CREATE TRIGGER task_events_session_ids AFTER INSERT ON task_events BEGIN UPDATE task_events SET session_id=(SELECT session_id FROM sessions WHERE name=NEW.session) WHERE id=NEW.id; END;
     CREATE TRIGGER work_segments_session_ids AFTER INSERT ON work_segments BEGIN UPDATE work_segments SET session_id=(SELECT session_id FROM sessions WHERE name=NEW.session) WHERE id=NEW.id; END;
     CREATE TRIGGER task_notes_recipient_ids AFTER INSERT ON task_notes BEGIN UPDATE task_notes SET recipient_id=(SELECT session_id FROM sessions WHERE name=NEW.recipient) WHERE event_id=NEW.event_id; END;",
    // 23: ID references are authoritative; the legacy text columns are display/history snapshots.
    // Remove name-to-ID triggers so an old snapshot can never redirect a pin or hold.
    "DROP TRIGGER IF EXISTS tasks_session_ids;
     DROP TRIGGER IF EXISTS tasks_session_ids_update;
     DROP TRIGGER IF EXISTS task_events_session_ids;
     DROP TRIGGER IF EXISTS work_segments_session_ids;
     DROP TRIGGER IF EXISTS task_notes_recipient_ids;
     CREATE INDEX tasks_holder_id ON tasks(holder_id, status);
     CREATE INDEX tasks_reviewer_id ON tasks(reviewer_id, status);
     CREATE INDEX tasks_agent_id ON tasks(agent_id, status);
     CREATE INDEX tasks_reviewer_agent_id ON tasks(reviewer_agent_id, status);
     CREATE INDEX task_notes_recipient_id ON task_notes(recipient_id, delivered_at, dropped_at);
     CREATE INDEX task_events_session_id ON task_events(session_id, task_num, id);
     CREATE INDEX work_segments_session_id ON work_segments(session_id, ended_at);",
    // 24: when a holder first responds to a queued delivery. This is separate from branch/folder
    // confirmation (`confirmed_at`) so the UI can distinguish an undelivered item from one received.
    "ALTER TABLE tasks ADD COLUMN received_at TEXT;",
    // 25: one optional quality rating for a completed work item, never per worker.
    "ALTER TABLE tasks ADD COLUMN rating INTEGER CHECK (rating BETWEEN 1 AND 10);
     ALTER TABLE tasks ADD COLUMN rating_comment TEXT;",
    // 26: index the reason on a reopened item using the existing review search field.
    "CREATE TRIGGER task_search_reopened AFTER INSERT ON task_events
     WHEN new.kind = 'reopened' AND new.text IS NOT NULL BEGIN
         UPDATE task_search SET review = CASE WHEN COALESCE(review, '') = '' THEN new.text ELSE review || char(10) || new.text END
         WHERE rowid = new.task_num;
     END;",
];

const MAX_DISPLAY_LEN: usize = 80;

/// Trim a display name and check it: 1-80 characters, no control characters.
fn normalize_display(raw: &str) -> Result<String> {
    let d = raw.trim();
    if d.is_empty() {
        return Err(DbError::Invalid("a display name must not be empty".into()));
    }
    if d.chars().count() > MAX_DISPLAY_LEN {
        return Err(DbError::Invalid(format!(
            "a display name is at most {MAX_DISPLAY_LEN} characters"
        )));
    }
    if d.chars().any(char::is_control) {
        return Err(DbError::Invalid(
            "a display name must not contain control characters".into(),
        ));
    }
    Ok(d.to_string())
}

const MAX_RATING_COMMENT: usize = 500;

fn normalize_rating_comment(comment: Option<&str>) -> Result<Option<String>> {
    let Some(comment) = comment.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    if comment.chars().count() > MAX_RATING_COMMENT {
        return Err(DbError::Invalid(format!("a rating comment is at most {MAX_RATING_COMMENT} characters")));
    }
    Ok(Some(comment.to_string()))
}

fn check_rating(rating: i64) -> Result<()> {
    if !(1..=10).contains(&rating) {
        return Err(DbError::Invalid("a rating must be a whole number from 1 to 10".into()));
    }
    Ok(())
}

fn check_rating_authority(conn: &Connection, task: &Task, session: Option<&str>) -> Result<()> {
    let Some(name) = session else { return Ok(()); };
    let by = session_by_name(conn, name)?;
    if by.project != task.project {
        return Err(DbError::Conflict(format!(
            "{name} is in project {}, not {}; only a same-project owner-role session may rate {} (or the person, without --name)",
            by.project, task.project, task.id
        )));
    }
    if task.owner_role.as_deref() != Some(by.role.as_str()) {
        return Err(DbError::Conflict(format!(
            "{name} is not the owner role ({}) of {}: only the owner role may rate it (or the person, without --name)",
            task.owner_role.as_deref().unwrap_or("none"), task.id
        )));
    }
    Ok(())
}

/// What `deregister` gave back (T-112): the items and reviews the session held (now in the queue), its Codex
/// thread if it had one (now cleared), and its role and project for the answer.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Deregistered {
    pub released: Vec<String>,
    pub released_reviews: Vec<String>,
    pub codex_thread: Option<String>,
    pub role: String,
    pub project: String,
}

/// What a registration may carry besides name, project and role.
#[derive(Default, Clone, Debug)]
pub struct RegisterOptions {
    /// The Claude Code session id of the registering session, when it knows it.
    pub session_key: Option<String>,
    /// A readable name; without one an existing display name is kept, else the session name is used.
    pub display_name: Option<String>,
    /// Take the name over from another live session that was registered with a different key.
    pub takeover: bool,
    /// The Codex thread the session works in (`register --codex-thread`); kept when not given again.
    pub codex_thread: Option<String>,
    /// The model and the reasoning effort (`register --model`, `--effort`); kept when not given again.
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The provider account (`register --account`): its label, created on first use with `provider`.
    /// Kept when not given again.
    pub account: Option<String>,
    pub provider: Option<String>,
    /// Parent session id when this registration is a fork.
    pub derived_from: Option<String>,
    /// Explicitly marks a spawned subagent thread, which must not become a session.
    pub subagent: bool,
    /// Stable id retained by a client without a provider-native identity.
    pub session_id: Option<String>,
}

/// A model or an effort as the person types it: trimmed, 1 to 40 characters, no control characters.
/// Nothing else is checked: the values are shown, not interpreted.
fn normalize_value(what: &str, raw: &str) -> Result<String> {
    let v = raw.trim();
    if v.is_empty() || v.chars().count() > 40 || v.chars().any(char::is_control) {
        return Err(DbError::Invalid(format!("{what} must be 1 to 40 characters with no control characters")));
    }
    Ok(v.to_string())
}

/// A value set more than this many seconds ago is stale (24 hours).
pub const STALE_AFTER_SECS: i64 = 24 * 3600;

const MAX_CODEX_THREAD_LEN: usize = 200;

/// A Codex thread id as the app-server names it (a UUID): trimmed, letters, digits, `-` and `_` only.
fn normalize_codex_thread(raw: &str) -> Result<String> {
    let t = raw.trim();
    let valid = !t.is_empty()
        && t.chars().count() <= MAX_CODEX_THREAD_LEN
        && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !valid {
        return Err(DbError::Invalid(
            "a Codex thread id is the id of the thread (letters, digits, '-' and '_', at most 200 characters)".into(),
        ));
    }
    Ok(t.to_string())
}

fn session_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Session> {
    Ok(Session {
        id: r.get(16)?,
        retired: r.get::<_, i64>(17)? != 0,
        derived_from: r.get(18)?,
        account_label: r.get(14)?,
        account_provider: r.get(15)?,
        name: r.get(0)?,
        project: r.get(1)?,
        role: r.get(2)?,
        last_seen: r.get(3)?,
        display_name: r.get(4)?,
        limited_until: r.get(5)?,
        codex_thread: r.get(6)?,
        codex_reachable: r.get::<_, i64>(7)? != 0,
        model: r.get(8)?,
        model_updated_at: r.get(9)?,
        effort: r.get(10)?,
        effort_updated_at: r.get(11)?,
        model_stale: r.get::<_, i64>(12)? != 0,
        effort_stale: r.get::<_, i64>(13)? != 0,
    })
}

fn session_by_name(conn: &Connection, name: &str) -> Result<Session> {
    match session_by_id(conn, name) {
        Ok(session) => return Ok(session),
        Err(DbError::NotFound(_)) => {},
        Err(error) => return Err(error),
    }
    conn.query_row(
        "SELECT name, project, role, last_seen, COALESCE(display_name, name), limited_until, codex_thread, 0, \
                model, model_updated_at, effort, effort_updated_at, 0, 0, \
                accounts.label, accounts.provider, sessions.session_id, sessions.retired_at IS NOT NULL, sessions.derived_from \
         FROM sessions LEFT JOIN accounts ON accounts.id = sessions.account_id WHERE sessions.name = ?1",
        params![name],
        session_from_row,
    )
    .optional()?
    .ok_or_else(|| DbError::NotFound(name.to_string()))
}

fn session_by_id(conn: &Connection, id: &str) -> Result<Session> {
    conn.query_row(
        "SELECT name, project, role, last_seen, COALESCE(display_name, name), limited_until, codex_thread, 0, \
                model, model_updated_at, effort, effort_updated_at, 0, 0, \
                accounts.label, accounts.provider, sessions.session_id, sessions.retired_at IS NOT NULL, sessions.derived_from \
         FROM sessions LEFT JOIN accounts ON accounts.id = sessions.account_id WHERE sessions.session_id = ?1",
        params![id], session_from_row,
    ).optional()?.ok_or_else(|| DbError::NotFound(id.to_string()))
}

fn session_is_reachable(
    tx: &rusqlite::Transaction<'_>,
    live: &LiveSessions,
    session_id: &str,
    now: &str,
    codex_timeout_secs: f64,
) -> Result<bool> {
    if live.is_connected(session_id) {
        return Ok(true);
    }
    let age_secs: Option<f64> = tx.query_row(
        "SELECT (julianday(?2) - julianday(codex_seen_at)) * 86400.0 FROM sessions WHERE session_id = ?1",
        params![session_id, now],
        |row| row.get(0),
    )?;
    Ok(age_secs.is_some_and(|age| age <= codex_timeout_secs))
}

/// Resolve the CLI/MCP label once at the database boundary. All durable routing and liveness
/// decisions use this ID; the name remains a readable snapshot for output and history.
fn session_id_for_name(conn: &Connection, name: &str) -> Result<Option<String>> {
    let by_id: Option<String> = conn
        .query_row("SELECT session_id FROM sessions WHERE session_id = ?1 AND retired_at IS NULL", params![name], |r| r.get(0))
        .optional()?;
    if by_id.is_some() {
        return Ok(by_id);
    }
    Ok(conn.query_row("SELECT session_id FROM sessions WHERE name = ?1 AND retired_at IS NULL", params![name], |r| r.get(0)).optional()?)
}

fn require_session_id(conn: &Connection, name: &str) -> Result<String> {
    session_id_for_name(conn, name)?.ok_or_else(|| DbError::NotFound(name.to_string()))
}

fn session_name_for_id(conn: &Connection, id: &str) -> Result<Option<String>> {
    Ok(conn.query_row(
        "SELECT name FROM sessions WHERE session_id = ?1 AND retired_at IS NULL",
        params![id],
        |r| r.get(0),
    ).optional()?)
}

/// Keep current task routing labels aligned with a session's stable id. Historical events, notes
/// and work segments keep their original snapshots; these columns describe the current route.
fn relabel_task_references(conn: &Connection, id: &str, label: &str) -> Result<()> {
    conn.execute(
        "UPDATE tasks SET \
            holder = CASE WHEN holder_id = ?1 THEN ?2 ELSE holder END, \
            worker = CASE WHEN worker_id = ?1 THEN ?2 ELSE worker END, \
            reviewer = CASE WHEN reviewer_id = ?1 THEN ?2 ELSE reviewer END, \
            agent = CASE WHEN agent_id = ?1 THEN ?2 ELSE agent END, \
            reviewer_agent = CASE WHEN reviewer_agent_id = ?1 THEN ?2 ELSE reviewer_agent END, \
            return_to = CASE WHEN return_to_id = ?1 THEN ?2 ELSE return_to END, \
            created_by = CASE WHEN created_by_id = ?1 THEN ?2 ELSE created_by END \
         WHERE holder_id = ?1 OR worker_id = ?1 OR reviewer_id = ?1 OR agent_id = ?1 \
            OR reviewer_agent_id = ?1 OR return_to_id = ?1 OR created_by_id = ?1",
        params![id, label],
    )?;
    conn.execute(
        "UPDATE task_notes SET recipient = ?2 WHERE recipient_id = ?1 AND delivered_at IS NULL AND dropped_at IS NULL",
        params![id, label],
    )?;
    Ok(())
}

fn another_session(name: &str) -> DbError {
    DbError::Conflict(format!(
        "{name} belongs to another session now; register under another name or pass --takeover"
    ))
}

/// Check a reviewer pin for an item of `project` whose reviews need `reviewer_role`: a valid
/// session name, and if a session with that name is registered in the same project its role
/// must be the reviewer role. An unregistered agent is accepted: it may join later.
fn check_reviewer_agent(conn: &Connection, agent: &str, project: &str, reviewer_role: &str) -> Result<()> {
    validate_agent_name(agent)?;
    let registered: Option<(String, String)> = conn
        .query_row(
            "SELECT project, role FROM sessions WHERE name = ?1",
            params![agent],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((session_project, session_role)) = registered {
        if session_project == project && session_role != reviewer_role {
            return Err(DbError::Invalid(format!(
                "agent {agent} has role {session_role}, the review needs role {reviewer_role}"
            )));
        }
    }
    Ok(())
}

/// Check the item a bug was found in: a well-formed id of an existing item of the same project.
fn check_found_in(conn: &Connection, raw: &str, project: &str) -> Result<i64> {
    let id = raw.trim();
    let num = parse_num(id).ok_or_else(|| {
        DbError::Invalid(format!(
            "found-in '{id}' is not an item id (expected the form T-<number>)"
        ))
    })?;
    let target = match load_task(conn, id) {
        Ok(t) => t,
        Err(DbError::NotFound(_)) => {
            return Err(DbError::Invalid(format!("found-in {id} does not exist")))
        }
        Err(e) => return Err(e),
    };
    if target.project != project {
        return Err(DbError::Invalid(format!(
            "found-in {id} belongs to project '{}', not '{project}'",
            target.project
        )));
    }
    Ok(num)
}

/// What `assign` may change. An absent field is left alone; `Some(None)` clears it.
#[derive(Default, Clone, Debug)]
pub struct AssignChange {
    pub agent: Option<Option<String>>,
    pub priority: Option<i64>,
    pub reviewer_role: Option<Option<String>>,
    pub reviewer_agent: Option<Option<String>>,
    /// The session that makes the change (an owner-role session reassigns a waiting review); `None`
    /// is the person. The history records it.
    pub by: Option<String>,
}

/// The dependencies of one item with their stored status, oldest first.
fn deps_of(conn: &Connection, num: i64) -> Result<Vec<(i64, String)>> {
    let mut stmt = conn.prepare(
        "SELECT d.depends_on_num, t.status FROM task_deps d \
         JOIN tasks t ON t.num = d.depends_on_num \
         WHERE d.task_num = ?1 ORDER BY d.depends_on_num",
    )?;
    let rows = stmt
        .query_map(params![num], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn all_deps(conn: &Connection) -> Result<HashMap<i64, Vec<(i64, String)>>> {
    let mut stmt = conn.prepare(
        "SELECT d.task_num, d.depends_on_num, t.status FROM task_deps d \
         JOIN tasks t ON t.num = d.depends_on_num ORDER BY d.task_num, d.depends_on_num",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut map: HashMap<i64, Vec<(i64, String)>> = HashMap::new();
    for (task, dep, status) in rows {
        map.entry(task).or_default().push((dep, status));
    }
    Ok(map)
}

/// Fill `depends_on` and `blocked_by` and compute the `blocked` status: a work item whose stored
/// status is `todo` and that has a dependency which is not `done` is `blocked`. Never stored.
fn apply_deps(task: &mut Task, deps: &[(i64, String)]) {
    task.depends_on = deps.iter().map(|(n, _)| format!("T-{n}")).collect();
    if matches!(task.status.as_str(), "done" | "cancelled") {
        return; // finished or dropped work is not blocked by anything any more
    }
    task.blocked_by = deps
        .iter()
        .filter(|(_, status)| status != "done")
        .map(|(n, _)| format!("T-{n}"))
        .collect();
    if task.status == "todo" && !task.blocked_by.is_empty() {
        task.status = "blocked".to_string();
    }
}

/// Parse a list of dependency ids (`T-<n>`) into a sorted set of numbers.
fn parse_dep_ids(ids: &[String]) -> Result<BTreeSet<i64>> {
    ids.iter()
        .map(|raw| {
            let id = raw.trim();
            parse_num(id).ok_or_else(|| {
                DbError::Invalid(format!(
                    "dependency '{id}' is not an item id (expected the form T-<number>)"
                ))
            })
        })
        .collect()
}

/// Check that `dep` can be a dependency of an item of `project`: it exists, is a task or bug
/// and is in the same project.
fn check_dep_target(conn: &Connection, dep: i64, project: &str) -> Result<()> {
    let id = format!("T-{dep}");
    let target = match load_task(conn, &id) {
        Ok(t) => t,
        Err(DbError::NotFound(_)) => {
            return Err(DbError::Invalid(format!("dependency {id} does not exist")))
        }
        Err(e) => return Err(e),
    };
    if is_container(&target.kind) {
        return Err(DbError::Invalid(format!(
            "dependency {id} is {}; dependencies are only between tasks and bugs",
            with_article(&target.kind)
        )));
    }
    if target.project != project {
        return Err(DbError::Invalid(format!(
            "dependency {id} belongs to project '{}', not '{project}'",
            target.project
        )));
    }
    if target.status == "cancelled" {
        return Err(DbError::Invalid(format!(
            "dependency {id} is cancelled and will never be done; depend on its replacement instead"
        )));
    }
    Ok(())
}

/// A path along `depends on` edges from `from` to `to` (both included), shortest first.
fn dependency_path(conn: &Connection, from: i64, to: i64) -> Result<Option<Vec<i64>>> {
    use std::collections::VecDeque;
    let mut parent: HashMap<i64, i64> = HashMap::new();
    let mut queue = VecDeque::from([from]);
    let mut seen: BTreeSet<i64> = BTreeSet::from([from]);
    let mut stmt = conn
        .prepare("SELECT depends_on_num FROM task_deps WHERE task_num = ?1 ORDER BY depends_on_num")?;
    while let Some(node) = queue.pop_front() {
        if node == to {
            let mut path = vec![to];
            let mut cur = to;
            while let Some(&p) = parent.get(&cur) {
                path.push(p);
                cur = p;
            }
            path.reverse();
            return Ok(Some(path));
        }
        let next = stmt
            .query_map(params![node], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for n in next {
            if seen.insert(n) {
                parent.insert(n, node);
                queue.push_back(n);
            }
        }
    }
    Ok(None)
}

/// Reject `task` depending on `dep` when that would be a self-dependency or close a cycle; the
/// message names the cycle (`T-3 -> T-5 -> T-3`).
fn check_no_cycle(conn: &Connection, task: i64, dep: i64) -> Result<()> {
    if task == dep {
        return Err(DbError::Invalid(format!(
            "T-{task} cannot depend on itself (T-{task} -> T-{task})"
        )));
    }
    if let Some(path) = dependency_path(conn, dep, task)? {
        let chain: Vec<String> = std::iter::once(task)
            .chain(path)
            .map(|n| format!("T-{n}"))
            .collect();
        return Err(DbError::Invalid(format!("dependency cycle: {}", chain.join(" -> "))));
    }
    Ok(())
}

const MAX_AGENT_LEN: usize = 40;

/// An agent is a session name: 1-40 characters from `a-z A-Z 0-9 - _ .` (case is kept).
fn validate_agent_name(name: &str) -> Result<()> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    if name.is_empty() || name.chars().count() > MAX_AGENT_LEN || !name.chars().all(allowed) {
        let shown: String = name.chars().take(50).collect();
        return Err(DbError::Invalid(format!(
            "agent name '{shown}' is not valid: use 1 to {MAX_AGENT_LEN} characters from a-z, A-Z, 0-9, - _ ."
        )));
    }
    Ok(())
}

/// Check an agent for a task of `project` and `role`: a valid name, and if a session with that
/// name is registered in the same project its role must match. An agent that has not registered
/// yet (or is registered in another project) is accepted: it may join later.
fn check_agent(conn: &Connection, agent: &str, project: &str, role: &str) -> Result<()> {
    validate_agent_name(agent)?;
    let registered: Option<(String, String)> = conn
        .query_row(
            "SELECT project, role FROM sessions WHERE name = ?1",
            params![agent],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((session_project, session_role)) = registered {
        if session_project == project && session_role != role {
            return Err(DbError::Invalid(format!(
                "agent {agent} has role {session_role}, the task needs role {role}"
            )));
        }
    }
    Ok(())
}

/// Filters for listing items; every field is optional.
#[derive(Default, Clone, Copy)]
pub struct TaskFilter<'a> {
    pub project: Option<&'a str>,
    pub status: Option<&'a str>,
    pub kind: Option<&'a str>,
    /// Only items that carry ALL of these tags (normalised first).
    pub tags: &'a [String],
    /// Only items pinned to this agent.
    pub agent: Option<&'a str>,
}

const MAX_TAGS_PER_ITEM: usize = 20;
const MAX_TAG_LEN: usize = 40;

/// Trim and lowercase a tag and check it: 1-40 characters from `a-z 0-9 - _ : .`.
fn normalize_tag(raw: &str) -> Result<String> {
    let tag = raw.trim().to_lowercase();
    if tag.is_empty() {
        return Err(DbError::Invalid("a tag must not be empty".into()));
    }
    let allowed = |c: char| matches!(c, 'a'..='z' | '0'..='9' | '-' | '_' | ':' | '.');
    if tag.chars().count() > MAX_TAG_LEN || !tag.chars().all(allowed) {
        let shown: String = raw.trim().chars().take(50).collect();
        return Err(DbError::Invalid(format!(
            "tag '{shown}' is not valid: use 1 to {MAX_TAG_LEN} characters from a-z, 0-9, - _ : ."
        )));
    }
    Ok(tag)
}

/// The owner role as given: trimmed, and it must not be empty when it is given at all.
fn normalize_owner(raw: Option<&str>) -> Result<Option<String>> {
    match raw {
        None => Ok(None),
        Some(r) if r.trim().is_empty() => Err(DbError::Invalid("owner role must not be empty".into())),
        Some(r) => Ok(Some(r.trim().to_string())),
    }
}

/// Normalise a list of tags into a set (duplicates collapse). Every tag must be valid.
fn normalize_tags(raw: &[String]) -> Result<BTreeSet<String>> {
    raw.iter().map(|t| normalize_tag(t)).collect()
}

fn too_many_tags(n: usize) -> DbError {
    DbError::Invalid(format!(
        "an item can have at most {MAX_TAGS_PER_ITEM} tags (this would give {n})"
    ))
}

fn tags_of(conn: &Connection, num: i64) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT tag FROM task_tags WHERE task_num = ?1 ORDER BY tag")?;
    let tags = stmt
        .query_map(params![num], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(tags)
}

fn all_tags(conn: &Connection) -> Result<HashMap<i64, Vec<String>>> {
    let mut stmt = conn.prepare("SELECT task_num, tag FROM task_tags ORDER BY task_num, tag")?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut map: HashMap<i64, Vec<String>> = HashMap::new();
    for (num, tag) in rows {
        map.entry(num).or_default().push(tag);
    }
    Ok(map)
}

/// Bring the database up to the latest schema, one transaction per step. A database written by
/// a newer server is refused and left untouched.
fn migrate(conn: &mut Connection) -> Result<()> {
    let latest = MIGRATIONS.len() as i64;
    loop {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version > latest {
            return Err(DbError::Invalid(format!(
                "the database is at schema version {version}, which is newer than this server \
                 understands (version {latest}); upgrade the server"
            )));
        }
        if version == latest {
            drop(tx);
            return Ok(());
        }
        tx.execute_batch(MIGRATIONS[version as usize])?;
        tx.pragma_update(None, "user_version", version + 1)?;
        tx.commit()?;
    }
}

fn is_container(kind: &str) -> bool {
    matches!(kind, "epic" | "feature" | "story")
}

/// What is known about the work items below one container.
#[derive(Default, Clone)]
struct Rollup {
    done_points: f64,
    total_points: f64,
    unpointed: u32,
    /// number of descendant work items that were not cancelled, how many of them are done, how
    /// many are being worked on; cancelled work items are counted apart and count for nothing
    /// else (not for points, not as done)
    work: u32,
    done: u32,
    active: u32,
    cancelled: u32,
    /// work items in `backlog` (not released yet); a container is in backlog when all of its work items are
    backlog: u32,
    /// the latest cancel time among the cancelled work items
    last_cancel: Option<String>,
    /// the earliest first pick, and the latest finish of a done item, among the work items
    first_start: Option<String>,
    last_finish: Option<String>,
    rating_sum: u32,
    rating_count: u32,
}

impl Rollup {
    fn add_work_item(&mut self, points: Option<f64>, status: &str, rating: Option<i64>, reopened: bool, line: Option<&Timeline>) {
        if let Some(l) = line {
            self.first_start = earlier(self.first_start.take(), l.first.clone());
            if status == "done" {
                self.last_finish = later(self.last_finish.take(), l.finished.clone());
            }
            if status == "cancelled" {
                self.last_cancel = later(self.last_cancel.take(), l.cancelled.clone());
            }
        }
        if status == "cancelled" {
            self.cancelled += 1;
            return;
        }
        if let Some(rating) = rating {
            self.rating_sum += rating as u32;
            self.rating_count += 1;
        }
        self.work += 1;
        self.total_points += points.unwrap_or(0.0);
        if points.is_none() {
            self.unpointed += 1;
        }
        match status {
            "done" => {
                self.done += 1;
                self.done_points += points.unwrap_or(0.0);
            }
            "in_progress" | "in_review" | "reviewing" => self.active += 1,
            "todo" if reopened => self.active += 1,
            "backlog" => self.backlog += 1,
            _ => {}
        }
    }

    fn merge(&mut self, other: &Rollup) {
        self.done_points += other.done_points;
        self.total_points += other.total_points;
        self.unpointed += other.unpointed;
        self.work += other.work;
        self.done += other.done;
        self.active += other.active;
        self.cancelled += other.cancelled;
        self.backlog += other.backlog;
        self.last_cancel = later(self.last_cancel.take(), other.last_cancel.clone());
        self.first_start = earlier(self.first_start.take(), other.first_start.clone());
        self.last_finish = later(self.last_finish.take(), other.last_finish.clone());
        self.rating_sum += other.rating_sum;
        self.rating_count += other.rating_count;
    }

    /// The span of the container: it ends once there is at least one work item and all are done,
    /// or, when everything below it was cancelled, at the last cancel.
    fn span(&self) -> Span {
        let end = if self.work > 0 && self.done == self.work {
            self.last_finish.clone()
        } else if self.work == 0 && self.cancelled > 0 {
            self.last_cancel.clone()
        } else {
            None
        };
        Span { start: self.first_start.clone(), open: end.is_none(), end }
    }

    /// `done` when there is at least one work item that was not cancelled and all of those are
    /// done; `in_progress` when any is being worked on or some are done and some are not;
    /// `cancelled` when every work item below it was cancelled; otherwise `todo` (also with no
    /// children).
    fn status(&self) -> &'static str {
        if self.work > 0 && self.backlog == self.work {
            "backlog"
        } else if self.work > 0 && self.done == self.work {
            "done"
        } else if self.active > 0 || self.done > 0 {
            "in_progress"
        } else if self.work == 0 && self.cancelled > 0 {
            "cancelled"
        } else {
            "todo"
        }
    }
}

fn earlier(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, None) | (None, x) => x,
    }
}

fn later(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (x, None) | (None, x) => x,
    }
}

/// What the history says about the timing of one work item.
struct Timeline {
    /// time of the first `assigned` event
    first: Option<String>,
    /// time of the (last) `approved` event; only meaningful while the item is `done`
    finished: Option<String>,
    /// number of `rejected` events
    rounds: u32,
    /// whole seconds from creation to the first pick, or (never picked) to the cancel, or to now
    waited: i64,
    /// time and reason of the last `cancelled` event; only meaningful while the item is `cancelled`
    cancelled: Option<String>,
    cancel_reason: Option<String>,
    /// time of the last `edited` event
    edited: Option<String>,
}

/// The timelines of every item (or of the one `only`), from the history events in one query.
fn timelines(conn: &Connection, only: Option<i64>) -> Result<HashMap<i64, Timeline>> {
    let mut stmt = conn.prepare(
        "SELECT t.num, e.first, e.finished, COALESCE(e.rounds, 0), \
                CAST(ROUND(MAX(0.0, (julianday(COALESCE(e.first, e.cancelled, strftime('%Y-%m-%dT%H:%M:%fZ','now'))) \
                                     - julianday(t.created_at)) * 86400.0)) AS INTEGER), \
                e.cancelled, \
                (SELECT c.text FROM task_events c WHERE c.task_num = t.num AND c.kind = 'cancelled' \
                 ORDER BY c.id DESC LIMIT 1), \
                e.edited \
         FROM tasks t LEFT JOIN ( \
             SELECT task_num, \
                    MIN(CASE WHEN kind = 'assigned' THEN at END) AS first, \
                    MAX(CASE WHEN kind = 'approved' THEN at END) AS finished, \
                    MAX(CASE WHEN kind = 'cancelled' THEN at END) AS cancelled, \
                    MAX(CASE WHEN kind = 'edited' THEN at END) AS edited, \
                    SUM(kind = 'rejected') AS rounds \
             FROM task_events GROUP BY task_num) e ON e.task_num = t.num \
         WHERE (?1 IS NULL OR t.num = ?1)",
    )?;
    let rows = stmt
        .query_map(params![only], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                Timeline {
                    first: r.get(1)?,
                    finished: r.get(2)?,
                    rounds: r.get::<_, i64>(3)? as u32,
                    waited: r.get(4)?,
                    cancelled: r.get(5)?,
                    cancel_reason: r.get(6)?,
                    edited: r.get(7)?,
                },
            ))
        })?
        .collect::<rusqlite::Result<HashMap<_, _>>>()?;
    Ok(rows)
}

/// Put the timeline of a work item on `task` (containers get their span from the rollup), and for
/// any cancelled item the time and reason of its cancel.
fn apply_timeline(task: &mut Task, line: Option<&Timeline>) {
    let Some(l) = line else { return };
    task.edited_at = l.edited.clone();
    // an explicitly cancelled item (a container too) says when and why; a container that is only
    // rolled up as cancelled from its children has no event of its own
    if task.status == "cancelled" {
        task.cancelled_at = l.cancelled.clone();
        task.cancel_reason = l.cancel_reason.clone();
    }
    if is_container(&task.kind) {
        return;
    }
    task.first_started_at = l.first.clone();
    task.finished_at = if task.status == "done" { l.finished.clone() } else { None };
    task.review_rounds = l.rounds;
    task.wait_seconds = Some(l.waited);
}

/// The rollup of every container, computed from the whole table at read time (no caching).
/// A child is always created after its parent (`num` is larger), so walking the rows from the
/// newest to the oldest sees every child before its parent and can add it up the chain.
fn rollups(conn: &Connection) -> Result<HashMap<i64, Rollup>> {
    let mut stmt = conn.prepare(
        "SELECT t.num, t.parent_num, t.kind, t.points, t.status, t.rating,
                COALESCE((SELECT e.kind FROM task_events e WHERE e.task_num = t.num AND e.kind IN ('reopened', 'approved') ORDER BY e.id DESC LIMIT 1), '') = 'reopened'
         FROM tasks t ORDER BY t.num DESC",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<f64>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<i64>>(5)?,
                r.get::<_, bool>(6)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let lines = timelines(conn, None)?;
    let mut pending: HashMap<i64, Rollup> = HashMap::new();
    let mut containers: HashMap<i64, Rollup> = HashMap::new();
    for (num, parent, kind, points, status, rating, reopened) in rows {
        let mut own = pending.remove(&num).unwrap_or_default();
        if !is_container(&kind) {
            own.add_work_item(points, &status, rating, reopened, lines.get(&num));
        }
        if let Some(p) = parent {
            pending.entry(p).or_default().merge(&own);
        }
        if is_container(&kind) {
            containers.insert(num, own);
        }
    }
    Ok(containers)
}

/// For a container, replace the stored status by the computed one and attach its progress.
fn apply_rollup(task: &mut Task, rollup: Option<&Rollup>) {
    if !is_container(&task.kind) {
        return;
    }
    let r = rollup.cloned().unwrap_or_default();
    task.span = Some(r.span());
    // a container that was cancelled itself stays cancelled; any other is computed
    if task.status != "cancelled" {
        task.status = r.status().to_string();
    }
    task.progress = Some(Progress {
        done_points: r.done_points,
        total_points: r.total_points,
        unpointed: r.unpointed,
    });
    task.rating_count = Some(r.rating_count);
    task.rating = (r.rating_count > 0).then(|| {
        ((r.rating_sum as f64 / r.rating_count as f64) * 10.0).round() / 10.0
    });
    task.rating_comment = None;
}

/// The kind a parent must have, per kind; `None` means the kind cannot have a parent.
fn parent_kind_for(kind: &str) -> Option<&'static str> {
    match kind {
        "feature" => Some("epic"),
        "story" => Some("feature"),
        "task" | "bug" => Some("story"),
        _ => None,
    }
}

fn with_article(kind: &str) -> String {
    let article = if kind.starts_with(['a', 'e', 'i', 'o', 'u']) { "an" } else { "a" };
    format!("{article} {kind}")
}

/// Default time a working item may run without an agent response before the holder is pinged
/// (and the interval between repeated pings).
pub const DEFAULT_PING_AFTER_SECS: i64 = 3600;

/// Default time a ping may stay unanswered before the item counts as `stalled`.
pub const DEFAULT_PING_TIMEOUT_SECS: i64 = 600;
/// A reading of an account window older than this is `stale` (`DRTASKS_ACCOUNT_STALE_SECS`).
pub const DEFAULT_ACCOUNT_STALE_SECS: f64 = 900.0;
/// An account window at or above this percent is a warning (`DRTASKS_QUOTA_WARN_PERCENT`).
pub const DEFAULT_QUOTA_WARN_PERCENT: f64 = 90.0;

/// One history event of an item, as the dashboard's activity list shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct RecentEvent {
    pub task: String,
    pub at: String,
    pub kind: String,
    pub session: Option<String>,
    pub session_id: Option<String>,
    pub text: Option<String>,
}

/// What `send_note` did: the item, the session the note is for, and the id of the note (the id of
/// its history event).
#[derive(Debug, Clone)]
pub struct NoteSent {
    pub task: Task,
    pub to: String,
    pub to_id: Option<String>,
    pub note_id: i64,
}

/// A note handed to its recipient: `from` is the sending session, `None` for the person (the
/// architect).
#[derive(Debug, Clone, PartialEq)]
pub struct PendingNote {
    pub id: i64,
    pub task: String,
    pub from: Option<String>,
    pub text: String,
    pub at: String,
}

/// The session an edit told, and the id of the note (see `NoteSent`).
#[derive(Debug, Clone, PartialEq)]
pub struct Told {
    pub to: String,
    pub to_id: Option<String>,
    pub note_id: i64,
}

/// What `edit_task` did: the item as it is now, the fields that really changed (empty: the edit
/// changed nothing and wrote no event) and the session that was told, if any.
#[derive(Debug, Clone)]
pub struct Edited {
    pub task: Task,
    pub changed: Vec<String>,
    pub told: Option<Told>,
}

/// What `cancel` did: the item as it is now, and every item that was cancelled (the item itself
/// first, then, for a container, the work items below it that were not done).
#[derive(Debug, Clone)]
pub struct Cancelled {
    pub task: Task,
    pub cancelled: Vec<String>,
}

/// What `reopen` did: the reopened item and dependents that remain active and unchanged.
#[derive(Debug, Clone)]
pub struct Reopened {
    pub task: Task,
    pub unchanged_dependents: Vec<UnchangedDependent>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct UnchangedDependent {
    pub id: String,
    pub status: String,
}

/// A ping the server has just recorded: `holder` is asked whether it still works on `task`.
#[derive(Debug, Clone, PartialEq)]
pub struct Ping {
    pub task: String,
    pub holder: String,
    pub holder_id: String,
}

/// What happens to an item when it stops being held (completed, released, rejected, approved):
/// the hold bookkeeping is cleared.
const CLEAR_HOLD: &str =
    "confirmed_at = NULL, received_at = NULL, held_since = NULL, ping_sent_at = NULL, last_ping_at = NULL, acked_at = NULL";

/// The notes of an item that nobody has received are dropped: the item was cancelled, or
/// reassigned to another session. The history keeps them, marked `dropped`.
fn drop_notes(conn: &Connection, num: i64) -> Result<()> {
    conn.execute(
        &format!(
            "UPDATE task_notes SET dropped_at = {NOW} \
             WHERE task_num = ?1 AND delivered_at IS NULL AND dropped_at IS NULL"
        ),
        params![num],
    )?;
    Ok(())
}

/// Whether a `hold` on an item goes on, and why it ended when it did.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HoldState {
    /// The session still holds the item and is working on it (or about to).
    Held,
    Ended(HoldEnd),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HoldEnd {
    /// The session completed the item, or decided its review.
    Completed,
    /// The session gave the item back.
    Released,
    /// The item was cancelled (by the person, or with its container): the hold is over and the
    /// session is to wait for new work.
    Cancelled,
    /// The session does not hold the item (any more): never did, or somebody else took over.
    NotHeld,
    /// The server took the pick back (not acknowledged in time, or the session's limit was reached
    /// before it acknowledged it).
    TakenBack,
}

impl HoldEnd {
    pub fn as_str(self) -> &'static str {
        match self {
            HoldEnd::Completed => "completed",
            HoldEnd::Released => "released",
            HoldEnd::Cancelled => "cancelled",
            HoldEnd::NotHeld => "not_held",
            HoldEnd::TakenBack => "taken_back",
        }
    }
}

/// A limit more than this far away is not believed (two weeks).
const MAX_LIMIT_SECS: f64 = 14.0 * 86_400.0;

/// What `report_limit` did.
#[derive(Debug, Clone, PartialEq)]
pub struct LimitReported {
    pub session: String,
    /// False when the session was limited until exactly that time already.
    pub changed: bool,
    /// The end of the limit now; `None` when there is none (the reported end had passed).
    pub limited_until: Option<String>,
    /// Picks the session had not acknowledged, which went back to the queue.
    pub taken_back: Vec<String>,
}

/// What `limits_tick` did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LimitsTick {
    /// Sessions whose limit has passed.
    pub recovered: Vec<String>,
    /// Picks that went back because they were not acknowledged in time.
    pub taken_back: Vec<String>,
    /// Items whose pin on a limited agent was dropped.
    pub pins_dropped: Vec<String>,
}

/// `YYYY-MM-DDTHH:MM:SS.mmmZ` of a moment given as seconds since the epoch.
fn iso_of(conn: &Connection, epoch: f64) -> Result<String> {
    Ok(conn.query_row(
        "SELECT strftime('%Y-%m-%dT%H:%M:%fZ', ?1, 'unixepoch')",
        params![epoch],
        |r| r.get(0),
    )?)
}

/// The moment of an ISO timestamp (with `Z` or an offset) as seconds since the epoch; `Invalid`
/// for anything that is not a full date and time.
fn parse_until(conn: &Connection, text: &str) -> Result<Option<f64>> {
    let bad = || DbError::Invalid(format!("until must be a date and time like 2026-01-31T18:10:00Z, not {text:?}"));
    let t = text.trim();
    let b = t.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || !(b[10] == b'T' || b[10] == b' ') || !b[..4].iter().all(u8::is_ascii_digit) {
        return Err(bad());
    }
    let epoch: Option<f64> = conn.query_row(
        "SELECT (julianday(?1) - 2440587.5) * 86400.0",
        params![t],
        |r| r.get(0),
    )?;
    match epoch {
        Some(e) => Ok(Some((e * 1000.0).round() / 1000.0)),
        None => Err(bad()),
    }
}

/// "10 min", "2 h", "90 s".
fn duration_text(secs: i64) -> String {
    if secs >= 3600 && secs % 3600 == 0 {
        format!("{} h", secs / 3600)
    } else if secs >= 60 && secs % 60 == 0 {
        format!("{} min", secs / 60)
    } else {
        format!("{secs} s")
    }
}

/// Put an item the session holds back in its queue because the server took the pick back.
fn take_back(conn: &Connection, num: i64, status: &str, session: &str, why: &str) -> Result<()> {
    if status == "in_progress" {
        conn.execute(
            &format!("UPDATE tasks SET status = 'todo', holder = NULL, holder_id = NULL, {CLEAR_HOLD}, updated_at = {NOW} WHERE num = ?1"),
            params![num],
        )?;
        close_segments(conn, num, Some("work"), "released")?;
    } else {
        conn.execute(
            &format!(
                "UPDATE tasks SET status = 'in_review', reviewer = NULL, reviewer_id = NULL, review_branch = NULL, \
                 review_folder = NULL, {CLEAR_HOLD}, updated_at = {NOW} WHERE num = ?1"
            ),
            params![num],
        )?;
        close_segments(conn, num, Some("review"), "released")?;
    }
    add_event(conn, num, "taken_back", Some(session), Some(&format!("taken back: {why}")))
}

/// After a limit: the ping and stalled timers of what the session works on count from `now` again.
fn restart_timers(conn: &Connection, session_id: &str, now: &str) -> Result<()> {
    conn.execute(
        "UPDATE tasks SET held_since = ?1, ping_sent_at = NULL, last_ping_at = NULL \
         WHERE (holder_id = ?2 AND status = 'in_progress') OR (reviewer_id = ?2 AND status = 'reviewing')",
        params![now, session_id],
    )?;
    Ok(())
}

/// The wait for a limited pinned agent is over (it recovered): a later limit counts anew.
fn clear_pin_waits(conn: &Connection, session_id: &str) -> Result<()> {
    conn.execute(
        "UPDATE tasks SET pin_wait_since = NULL WHERE (status = 'todo' AND agent_id = ?1) OR (status = 'in_review' AND reviewer_agent_id = ?1)",
        params![session_id],
    )?;
    Ok(())
}

pub struct Db {
    conn: Connection,
    live: Arc<LiveSessions>,
    clock: Arc<Clock>,
    ping_after: i64,
    ping_timeout: i64,
    /// Seconds after which a reading of an account window is stale (`DRTASKS_ACCOUNT_STALE_SECS`).
    account_stale: f64,
    /// The percent from which an account's window is a warning (`DRTASKS_QUOTA_WARN_PERCENT`).
    quota_warn: f64,
    /// How many bytes of text one regex search scans at most (see `search`).
    search_scan_limit: usize,
    attachment_limits: AttachmentLimits,
    limits: LimitSettings,
    review: ReviewSettings,
    /// How long a Codex session stays reachable after its last heartbeat.
    codex: CodexSettings,
    /// When each unattended state began; kept in memory so a restart starts its first wait again.
    attention_watch: HashMap<i64, AttentionWatch>,
    /// The reminder schedule for each owner role and project; a restart starts it again.
    attention_digest_watch: HashMap<(String, String), AttentionDigestSchedule>,
}

/// What the server remembers of one unattended state. It is deliberately in memory so a server
/// restart starts the first-wait schedule again.
#[derive(Debug, Clone)]
struct AttentionWatch {
    signature: String,
    waiting_since: f64,
}

/// The reminder schedule for one owner-role and project pair. Pending note rows are the durable
/// replacement key; this clock state is not persisted and restarts from the first wait.
#[derive(Debug, Clone, Default)]
struct AttentionDigestSchedule {
    next_due_at: Option<f64>,
    interval_secs: f64,
    sent_items: HashSet<(i64, u64)>,
}

#[derive(Debug, Clone)]
struct AttentionDigestItem {
    num: i64,
    id: String,
    section: &'static str,
    waiting_since: f64,
    reason: String,
}

/// Decide whether one digest is due for a group. A newly waiting review triggers once when it has
/// itself crossed the first wait; otherwise reminders follow the capped exponential schedule.
fn attention_digest_due(
    schedule: &mut AttentionDigestSchedule,
    now: f64,
    wait_secs: i64,
    backoff_factor: i64,
    cap_secs: i64,
    items: &[AttentionDigestItem],
) -> bool {
    if wait_secs <= 0 || items.is_empty() {
        *schedule = AttentionDigestSchedule::default();
        return false;
    }
    let active: HashSet<(i64, u64)> = items.iter().map(|item| (item.num, item.waiting_since.to_bits())).collect();
    schedule.sent_items.retain(|item| active.contains(item));
    let eligible: Vec<(i64, u64)> = items
        .iter()
        .filter(|item| now - item.waiting_since >= wait_secs as f64)
        .map(|item| (item.num, item.waiting_since.to_bits()))
        .collect();
    let new_waiting_item = eligible.iter().any(|item| !schedule.sent_items.contains(item));
    let repeat_due = schedule.next_due_at.is_some_and(|due| now >= due);
    if !new_waiting_item && !repeat_due {
        return false;
    }
    schedule.sent_items.extend(eligible);
    let next_interval = if schedule.interval_secs == 0.0 {
        (wait_secs as f64 * backoff_factor as f64).min(cap_secs as f64)
    } else {
        (schedule.interval_secs * backoff_factor as f64).min(cap_secs as f64)
    };
    schedule.interval_secs = next_interval;
    schedule.next_due_at = Some(now + next_interval);
    true
}

fn attention_digest_prefix(project: &str, owner_role: &str) -> String {
    format!("Attention digest for owner role {owner_role} in project {project}:\n")
}

fn waiting_reason_text(waiting: &Waiting) -> String {
    let agent = waiting.agent.as_deref().unwrap_or("?");
    match waiting.reason.as_str() {
        "no_reviewer_connected" => format!("no reviewer of role {} is connected", waiting.role),
        "all_reviewers_busy" => format!("reviewers of role {} are connected but busy", waiting.role),
        "pinned_not_connected" => format!("pinned reviewer {agent} is not connected"),
        "pinned_busy" => format!("pinned reviewer {agent} is busy"),
        "only_implementer" => format!("the only reviewer is the implementer ({agent})"),
        "not_listening" => format!("no {} session is listening", waiting.role),
        "pinned_not_listening" => format!("pinned agent {agent} is not listening"),
        "limited" => waiting.first_reset.as_deref().map_or_else(
            || format!("all sessions of role {} are limited", waiting.role),
            |until| format!("all sessions of role {} are limited until {until}", waiting.role),
        ),
        "pinned_limited" => waiting.first_reset.as_deref().map_or_else(
            || format!("pinned agent {agent} is limited"),
            |until| format!("pinned agent {agent} is limited until {until}"),
        ),
        other => other.replace('_', " "),
    }
}

/// The mutually exclusive sections in an owner digest. Dependency-blocked work is deliberately
/// excluded: it has no unanswered agent signal. A blocked hand-in is an in-review question.
fn attention_section(status: &str, blocked: bool, waiting_reason: Option<&str>, paused: bool) -> Option<&'static str> {
    if status == "in_review" && blocked {
        Some("Blocked hand-ins")
    } else if paused || matches!(waiting_reason, Some("limited" | "pinned_limited")) {
        Some("Waiting on a limited agent")
    } else {
        match status {
            "stalled" => Some("Stalled work"),
            "in_review" if waiting_reason.is_some() => Some("Reviews waiting"),
            "todo" if waiting_reason.is_some() => Some("Todo not picked up"),
            _ => None,
        }
    }
}

fn attention_reason(section: &str, waiting: Option<&Waiting>, holder: Option<&str>, paused_until: Option<&str>) -> String {
    match section {
        "Blocked hand-ins" => waiting.map_or_else(
            || "blocked hand-in is waiting for an answer".to_string(),
            |w| format!("blocked hand-in is waiting for an answer; {}", waiting_reason_text(w)),
        ),
        "Waiting on a limited agent" => waiting.map_or_else(
            || format!("{} is paused by its agent's limit", paused_until.unwrap_or("work")),
            waiting_reason_text,
        ),
        "Stalled work" => format!("{} has not answered the ping", holder.unwrap_or("the holder")),
        _ => waiting.map_or_else(|| "waiting for an agent".to_string(), waiting_reason_text),
    }
}

fn attention_digest_text(project: &str, owner_role: &str, now: f64, items: &[AttentionDigestItem]) -> String {
    let mut oldest_first = items.to_vec();
    let section_order = |section: &str| match section {
        "Reviews waiting" => 0,
        "Todo not picked up" => 1,
        "Stalled work" => 2,
        "Blocked hand-ins" => 3,
        "Waiting on a limited agent" => 4,
        _ => 5,
    };
    oldest_first.sort_by(|a, b| {
        section_order(a.section)
            .cmp(&section_order(b.section))
            .then_with(|| a.waiting_since.total_cmp(&b.waiting_since))
            .then_with(|| a.num.cmp(&b.num))
    });
    let mut text = format!("{}{n} items need attention:\n", attention_digest_prefix(project, owner_role), n = oldest_first.len());
    let mut current_section = None;
    for item in oldest_first {
        if current_section != Some(item.section) {
            current_section = Some(item.section);
            text.push_str(&format!("\n{}:\n", item.section));
        }
        let waited = (now - item.waiting_since).max(0.0) as i64;
        text.push_str(&format!("- {} (waited {}): {}\n", item.id, duration_text(waited), item.reason));
    }
    text
}

/// Select pending digest notes to drop: replace an unread digest for one group, or clear notes
/// for groups that no longer have unattended work. `notes` contains only unread, undropped rows.
fn attention_digest_notes_to_drop(notes: &[(i64, String)], active_prefixes: &[String], replacing: Option<&str>) -> Vec<i64> {
    notes
        .iter()
        .filter_map(|(id, text)| {
            let group = active_prefixes.iter().find(|prefix| text.starts_with(prefix.as_str()));
            if group.is_none() || group.is_some_and(|prefix| Some(prefix.as_str()) == replacing) { Some(*id) } else { None }
        })
        .collect()
}

fn drop_pending_attention_digests_tx(
    tx: &rusqlite::Transaction<'_>,
    active_prefixes: &[String],
    replacing: Option<&str>,
) -> rusqlite::Result<()> {
    let notes: Vec<(i64, String)> = {
        let mut stmt = tx.prepare(
            "SELECT n.event_id, COALESCE(e.text, '') \
             FROM task_notes n JOIN task_events e ON e.id = n.event_id \
             WHERE n.delivered_at IS NULL AND n.dropped_at IS NULL AND e.session = ?1 \
               AND (e.text LIKE 'Attention digest for owner role %' OR e.text LIKE 'Review digest for owner role %' OR e.text LIKE 'T-% waits in review and %')",
        )?;
        let rows = stmt.query_map([NOTICE_SENDER], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };
    for id in attention_digest_notes_to_drop(&notes, active_prefixes, replacing) {
        tx.execute(&format!("UPDATE task_notes SET dropped_at = {NOW} WHERE event_id = ?1"), params![id])?;
    }
    Ok(())
}

/// A digest note that `review_tick` sent to every session in one owner role and project.
#[derive(Debug, Clone, PartialEq)]
pub struct ReviewNotice {
    pub project: String,
    pub owner_role: String,
    pub tasks: Vec<String>,
    /// The sessions of the owner role (same project) that got the note.
    pub to: Vec<String>,
}

fn task_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Task> {
    let num: i64 = r.get(0)?;
    let issue: Option<String> = r.get(25)?;
    Ok(Task {
        id: format!("T-{num}"),
        project: r.get(1)?,
        title: r.get(2)?,
        description: r.get(3)?,
        acceptance: r.get(4)?,
        assignee_role: r.get(5)?,
        points: r.get(6)?,
        rating: r.get(38)?,
        rating_comment: r.get(39)?,
        rating_count: None,
        status: r.get(7)?,
        holder: r.get(8)?,
        worker: r.get(9)?,
        branch: r.get(10)?,
        folder: r.get(11)?,
        created_at: r.get(12)?,
        updated_at: r.get(13)?,
        kind: r.get(14)?,
        parent: r.get::<_, Option<i64>>(15)?.map(|n| format!("T-{n}")),
        progress: None,
        tags: Vec::new(),
        agent: r.get(16)?,
        agent_id: r.get(33)?,
        priority: r.get(17)?,
        holder_seen_at: None,
        depends_on: Vec::new(),
        blocked_by: Vec::new(),
        // the effective owner is worked out by `apply_owners`, which knows the ancestors
        owner_role: r.get(26)?,
        owner_from: None,
        created_by: r.get(27)?,
        created_by_id: r.get(35)?,
        reviewer_defaulted: r.get::<_, i64>(28)? != 0,
        reviewer_role: r.get(18)?,
        reviewer_agent: r.get(19)?,
        reviewer_agent_id: r.get(34)?,
        reviewer: r.get(20)?,
        reviewer_id: r.get(32)?,
        review_branch: r.get(21)?,
        review_folder: r.get(22)?,
        found_in: r.get::<_, Option<i64>>(23)?.map(|n| format!("T-{n}")),
        issue_label: issue.as_deref().map(crate::issue::label),
        issue,
        confirmed: r.get::<_, Option<String>>(24)?.is_some(),
        received_at: r.get(37)?,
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
        review_rounds: 0,
        wait_seconds: None,
        span: None,
        blocked: r.get::<_, i64>(29)? != 0,
        holder_id: r.get(30)?,
        worker_id: r.get(31)?,
        return_to_id: r.get(36)?,
    })
}

fn parse_num(id: &str) -> Option<i64> {
    id.strip_prefix("T-")?.parse::<i64>().ok().filter(|n| *n > 0)
}

/// Every item's own owner role and its parent, to work out the owner an item inherits.
type OwnerChain = HashMap<i64, (Option<String>, Option<i64>)>;

fn owner_chain(conn: &Connection) -> Result<OwnerChain> {
    let mut stmt = conn.prepare("SELECT num, owner_role, parent_num FROM tasks")?;
    let chain = stmt
        .query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, (r.get::<_, Option<String>>(1)?, r.get::<_, Option<i64>>(2)?)))
        })?
        .collect::<rusqlite::Result<OwnerChain>>()?;
    Ok(chain)
}

/// Whether an item was created under the rule that a task or bug always has a reviewer role.
fn required_reviewer(conn: &Connection, num: i64) -> Result<bool> {
    let flag: i64 = conn.query_row("SELECT reviewer_required FROM tasks WHERE num = ?1", params![num], |r| r.get(0))?;
    Ok(flag != 0)
}

/// The owner of an item, evaluated at read time: its own owner role, else its nearest ancestor's
/// (`owner_from` names that ancestor). An item with neither has no owner.
fn apply_owners(task: &mut Task, chain: &OwnerChain) {
    let Some(num) = parse_num(&task.id) else { return };
    let (owner, from) = inherited_owner(chain, num);
    task.owner_role = owner;
    task.owner_from = from;
}

/// The reviewer role of a new task or bug: the one given, else its effective owner (a default that
/// `show` marks). `(role, defaulted)`.
fn reviewer_for_new(given: Option<&str>, owner: Option<&str>) -> (Option<String>, bool) {
    match given {
        Some(role) => (Some(role.to_string()), false),
        None => (owner.map(str::to_string), owner.is_some()),
    }
}

fn inherited_owner(chain: &OwnerChain, num: i64) -> (Option<String>, Option<String>) {
    let mut cur = Some(num);
    let mut steps = 0;
    while let Some(n) = cur {
        let Some((own, parent)) = chain.get(&n) else { break };
        if let Some(role) = own {
            return (Some(role.clone()), (n != num).then(|| format!("T-{n}")));
        }
        // the hierarchy is never a cycle (an edit refuses it); stop anyway rather than loop
        steps += 1;
        if steps > chain.len() {
            break;
        }
        cur = *parent;
    }
    (None, None)
}

/// Load one item. A container comes back with its computed status and progress.
fn load_task(conn: &Connection, id: &str) -> Result<Task> {
    let num = parse_num(id).ok_or_else(|| DbError::NotFound(id.to_string()))?;
    let mut task = conn
        .query_row(
            &format!("SELECT {TASK_COLS} FROM tasks WHERE num = ?1"),
            params![num],
            task_from_row,
        )
        .optional()?
        .ok_or_else(|| DbError::NotFound(id.to_string()))?;
    if is_container(&task.kind) {
        apply_rollup(&mut task, rollups(conn)?.get(&num));
    }
    apply_owners(&mut task, &owner_chain(conn)?);
    apply_timeline(&mut task, timelines(conn, Some(num))?.get(&num));
    task.tags = tags_of(conn, num)?;
    let deps = deps_of(conn, num)?;
    apply_deps(&mut task, &deps);
    task.last_progress = last_progress_of(conn, num)?;
    task.attachments = attachments_of(conn, num)?;
    task.cost = all_costs(conn)?.remove(&num);
    Ok(task)
}

fn attachment_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Attachment> {
    Ok(Attachment {
        id: r.get(0)?,
        name: r.get(1)?,
        size: r.get(2)?,
        mime: r.get(3)?,
        kind: r.get(4)?,
        created_at: r.get(5)?,
        by: r.get(6)?,
    })
}

/// What an attachment query selects: never the bytes.
const ATTACHMENT_COLS: &str = "a.id, a.name, b.size, b.mime, b.kind, a.created_at, a.created_by";

/// The attachments of one item, oldest first.
fn attachments_of(conn: &Connection, num: i64) -> Result<Vec<Attachment>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {ATTACHMENT_COLS} FROM attachments a JOIN attachment_blobs b ON b.id = a.blob_id \
         WHERE a.task_num = ?1 ORDER BY a.id"
    ))?;
    let rows = stmt.query_map(params![num], attachment_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The attachments of every item that has any.
fn all_attachments(conn: &Connection) -> Result<HashMap<i64, Vec<Attachment>>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT a.task_num, {ATTACHMENT_COLS} FROM attachments a JOIN attachment_blobs b ON b.id = a.blob_id \
         ORDER BY a.id"
    ))?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                Attachment {
                    id: r.get(1)?,
                    name: r.get(2)?,
                    size: r.get(3)?,
                    mime: r.get(4)?,
                    kind: r.get(5)?,
                    created_at: r.get(6)?,
                    by: r.get(7)?,
                },
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut map: HashMap<i64, Vec<Attachment>> = HashMap::new();
    for (num, a) in rows {
        map.entry(num).or_default().push(a);
    }
    Ok(map)
}

/// A stored file with its bytes, for serving.
#[derive(Debug, Clone)]
pub struct StoredFile {
    pub id: i64,
    pub name: String,
    pub mime: String,
    pub kind: String,
    pub sha256: String,
    pub size: i64,
    pub data: Vec<u8>,
}

/// What the server stores as attachments: how many, and how many bytes (identical contents count
/// once, as they are stored once).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AttachmentStats {
    pub count: i64,
    pub bytes: i64,
}

// ---------- cost per task: work segments ----------

const COUNT_KINDS: [&str; 4] = ["output", "input", "cache_write", "cache_read"];
const MAX_MODEL_LEN: usize = 100;

/// A row of `work_segments`: the two absolute snapshots (NULL = unknown), in the order of
/// `COUNT_KINDS`.
struct SegRow {
    id: i64,
    task_num: i64,
    session: String,
    kind: String,
    session_id: Option<String>,
    round: i64,
    started_at: String,
    ended_at: Option<String>,
    end_reason: Option<String>,
    last_changed_at: Option<String>,
    state: String,
    model: Option<String>,
    start: [Option<i64>; 4],
    last: [Option<i64>; 4],
}

const SEG_COLS: &str = "id, task_num, session, kind, round, started_at, ended_at, end_reason, last_changed_at, state, model, \
     start_output, start_input, start_cache_write, start_cache_read, last_output, last_input, last_cache_write, last_cache_read, session_id";

fn seg_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<SegRow> {
    Ok(SegRow {
        id: r.get(0)?,
        task_num: r.get(1)?,
        session: r.get(2)?,
        kind: r.get(3)?,
        round: r.get(4)?,
        started_at: r.get(5)?,
        ended_at: r.get(6)?,
        end_reason: r.get(7)?,
        last_changed_at: r.get(8)?,
        state: r.get(9)?,
        model: r.get(10)?,
        start: [r.get(11)?, r.get(12)?, r.get(13)?, r.get(14)?],
        last: [r.get(15)?, r.get(16)?, r.get(17)?, r.get(18)?],
        session_id: r.get(19)?,
    })
}

fn all_segment_rows(conn: &Connection) -> Result<Vec<SegRow>> {
    let mut stmt = conn.prepare(&format!("SELECT {SEG_COLS} FROM work_segments ORDER BY id"))?;
    let rows = stmt.query_map([], seg_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn open_segment_for_session_id(conn: &Connection, num: i64, session_id: &str) -> Result<Option<SegRow>> {
    Ok(conn
        .query_row(
            &format!("SELECT {SEG_COLS} FROM work_segments WHERE task_num = ?1 AND session_id = ?2 AND ended_at IS NULL ORDER BY id DESC LIMIT 1"),
            params![num, session_id],
            seg_from_row,
        )
        .optional()?)
}

#[derive(Clone, Copy)]
enum SegmentIdentity<'a> {
    Name(&'a str),
    ClaudeNative(&'a str),
}

/// The review round of an item now: 1 plus the number of times a review sent it back.
fn review_round(conn: &Connection, num: i64) -> Result<i64> {
    let rejected: i64 =
        conn.query_row("SELECT COUNT(*) FROM task_events WHERE task_num = ?1 AND kind = 'rejected'", params![num], |r| r.get(0))?;
    Ok(rejected + 1)
}

/// Open a segment for `session` on item `num` (a work pick or a review pick), with unknown counts:
/// the CLI fills the start in right after. Anything still open on the item is a leftover of a
/// session that vanished and is closed as `crashed` with its last counts. A session that has another
/// open segment gets both marked `shared`.
fn open_segment(conn: &Connection, num: i64, session: &str, kind: &str) -> Result<()> {
    let session_id = require_session_id(conn, session)?;
    let session_name = session_name_for_id(conn, &session_id)?.unwrap_or_else(|| session.to_string());
    conn.execute(
        &format!("UPDATE work_segments SET ended_at = {NOW}, end_reason = 'crashed' WHERE task_num = ?1 AND ended_at IS NULL"),
        params![num],
    )?;
    let others: i64 = conn.query_row(
        "SELECT COUNT(*) FROM work_segments WHERE session_id = ?1 AND ended_at IS NULL",
        params![session_id],
        |r| r.get(0),
    )?;
    let round = review_round(conn, num)?;
    let state = if others > 0 { "shared" } else { "unknown" };
    if others > 0 {
        conn.execute("UPDATE work_segments SET state = 'shared' WHERE session_id = ?1 AND ended_at IS NULL", params![session_id])?;
    }
    conn.execute(
        &format!(
            "INSERT INTO work_segments (task_num, session, session_id, kind, round, started_at, state) VALUES (?1, ?2, ?3, ?4, ?5, {NOW}, ?6)"
        ),
        params![num, session_name, session_id, kind, round, state],
    )?;
    Ok(())
}

/// Close the open segments of item `num` (of one kind, or all) with the reason; their last counts
/// are what they are.
fn close_segments(conn: &Connection, num: i64, kind: Option<&str>, reason: &str) -> Result<()> {
    conn.execute(
        &format!(
            "UPDATE work_segments SET ended_at = {NOW}, end_reason = ?2 \
             WHERE task_num = ?1 AND ended_at IS NULL AND (?3 IS NULL OR kind = ?3)"
        ),
        params![num, reason, kind],
    )?;
    Ok(())
}

fn sub_known(last: Option<i64>, start: Option<i64>) -> Option<i64> {
    Some(last? - start?)
}

/// How many segments of the same session overlap this shared one in time, itself included: its
/// counts are split that many ways.
fn share_count(row: &SegRow, all: &[SegRow]) -> i64 {
    if row.state != "shared" {
        return 1;
    }
    let end = |r: &SegRow| r.ended_at.clone().unwrap_or_else(|| "9999".to_string());
    let n = all
        .iter()
        .filter(|o| o.session_id == row.session_id && o.state == "shared")
        .filter(|o| o.started_at <= end(row) && row.started_at <= end(o))
        .count() as i64;
    n.max(1)
}

/// What the segment spent: last minus start, each kind unknown while one of the two is.
fn seg_tokens(row: &SegRow, all: &[SegRow]) -> Tokens {
    let share = share_count(row, all);
    let t = |i: usize| sub_known(row.last[i], row.start[i]).map(|d| d / share);
    Tokens { output: t(0), input: t(1), cache_write: t(2), cache_read: t(3) }
}

fn to_segment(row: &SegRow, all: &[SegRow]) -> Segment {
    Segment {
        id: row.id,
        round: row.round,
        kind: row.kind.clone(),
        session_id: row.session_id.clone(),
        session: row.session.clone(),
        state: row.state.clone(),
        started_at: row.started_at.clone(),
        ended_at: row.ended_at.clone(),
        end_reason: row.end_reason.clone(),
        model: row.model.clone(),
        last_changed_at: row.last_changed_at.clone(),
        tokens: seg_tokens(row, all),
    }
}

fn add_opt(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x + y),
        (x, None) | (None, x) => x,
    }
}

fn add_tokens(a: &Tokens, b: &Tokens) -> Tokens {
    Tokens {
        output: add_opt(a.output, b.output),
        input: add_opt(a.input, b.input),
        cache_write: add_opt(a.cache_write, b.cache_write),
        cache_read: add_opt(a.cache_read, b.cache_read),
    }
}

fn unknown_tokens(t: &Tokens) -> bool {
    t.output.is_none() || t.input.is_none() || t.cache_write.is_none() || t.cache_read.is_none()
}

/// The cost of every item, computed from the segments when read: a work item from its own, a
/// container as the sum of the work items below it. Nothing here is stored.
fn all_costs(conn: &Connection) -> Result<HashMap<i64, Cost>> {
    let rows = all_segment_rows(conn)?;
    let mut by_task: HashMap<i64, Vec<&SegRow>> = HashMap::new();
    for r in &rows {
        by_task.entry(r.task_num).or_default().push(r);
    }
    let mut stmt = conn.prepare("SELECT num, parent_num, kind FROM tasks")?;
    let tasks = stmt
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, String>(2)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    // the picks of every item: each `assigned` event is a work pick and each `review_assigned` event a
    // review pick, and every pick opens exactly one segment (a pick delivered again is no event)
    let mut stmt = conn.prepare(
        "SELECT task_num, kind, COUNT(*) FROM task_events WHERE kind IN ('assigned', 'review_assigned') GROUP BY task_num, kind",
    )?;
    let mut picks: HashMap<(i64, bool), i64> = HashMap::new(); // (item, is review) -> picks
    for row in stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))? {
        let (num, kind, n) = row?;
        picks.insert((num, kind == "review_assigned"), n);
    }
    let parent: HashMap<i64, Option<i64>> = tasks.iter().map(|(n, p, _)| (*n, *p)).collect();

    let mut costs: HashMap<i64, Cost> = HashMap::new();
    for (num, _, kind) in &tasks {
        if is_container(kind) {
            costs.insert(*num, Cost::default());
            continue;
        }
        let mine = by_task.get(num).cloned().unwrap_or_default();
        let segments: Vec<Segment> = mine.iter().map(|r| to_segment(r, &rows)).collect();
        let mut c = Cost::default();
        for sg in &segments {
            let bucket = if sg.kind == "review" { &mut c.review } else { &mut c.work };
            *bucket = add_tokens(bucket, &sg.tokens);
            c.total = add_tokens(&c.total, &sg.tokens);
            if unknown_tokens(&sg.tokens) {
                c.unknown_segments += 1;
            }
        }
        // a pick without a segment (picked before segments existed) is unknown too: decided per pick, so
        // a review segment that exists later does not hide a work pick that has none
        let work_segments = segments.iter().filter(|s| s.kind == "work").count() as i64;
        let review_segments = segments.iter().filter(|s| s.kind == "review").count() as i64;
        c.uncounted_work = (picks.get(&(*num, false)).copied().unwrap_or(0) - work_segments).max(0);
        c.uncounted_review = (picks.get(&(*num, true)).copied().unwrap_or(0) - review_segments).max(0);
        c.partial = c.unknown_segments > 0 || c.uncounted_work > 0 || c.uncounted_review > 0;
        c.segments = segments;
        costs.insert(*num, c);
    }
    // a container is the sum of the work items below it, at any depth
    let leaf: Vec<(i64, Cost)> = tasks
        .iter()
        .filter(|(_, _, k)| !is_container(k))
        .filter_map(|(n, _, _)| costs.get(n).map(|c| (*n, c.clone())))
        .collect();
    for (num, c) in leaf {
        let mut up = parent.get(&num).copied().flatten();
        while let Some(p) = up {
            if let Some(sum) = costs.get_mut(&p) {
                sum.work = add_tokens(&sum.work, &c.work);
                sum.review = add_tokens(&sum.review, &c.review);
                sum.total = add_tokens(&sum.total, &c.total);
                sum.partial |= c.partial;
                sum.unknown_segments += c.unknown_segments;
                sum.uncounted_work += c.uncounted_work;
                sum.uncounted_review += c.uncounted_review;
            }
            up = parent.get(&p).copied().flatten();
        }
    }
    Ok(costs)
}

/// What `segment_start` and `segment_update` did: whether any count changed, and the segment now.
#[derive(Debug, Clone)]
pub struct SegmentChange {
    pub changed: bool,
    pub segment: Segment,
}

fn check_usage(usage: &UsageReport) -> Result<[Option<i64>; 4]> {
    let counts = [usage.output, usage.input, usage.cache_write, usage.cache_read];
    if counts.iter().all(Option::is_none) {
        return Err(DbError::Invalid("nothing to record: give at least one count (output, input, cache_write, cache_read)".into()));
    }
    for (kind, v) in COUNT_KINDS.iter().zip(counts) {
        if v.is_some_and(|n| n < 0) {
            return Err(DbError::Invalid(format!("the {kind} count must not be negative")));
        }
    }
    if usage.model.as_deref().is_some_and(|m| m.chars().count() > MAX_MODEL_LEN) {
        return Err(DbError::Invalid(format!("the model name is at most {MAX_MODEL_LEN} characters")));
    }
    Ok(counts)
}

fn progress_note(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProgressNote> {
    Ok(ProgressNote { at: r.get(0)?, note: r.get::<_, Option<String>>(1)?.unwrap_or_default() })
}

/// The last `progress` note of an item.
fn last_progress_of(conn: &Connection, num: i64) -> Result<Option<ProgressNote>> {
    Ok(conn
        .query_row(
            "SELECT at, text FROM task_events WHERE task_num = ?1 AND kind = 'progress' \
             ORDER BY id DESC LIMIT 1",
            params![num],
            progress_note,
        )
        .optional()?)
}

/// The last `progress` note of every item that has one.
fn all_last_progress(conn: &Connection) -> Result<HashMap<i64, ProgressNote>> {
    let mut stmt = conn.prepare(
        "SELECT task_num, at, text FROM task_events WHERE id IN \
         (SELECT MAX(id) FROM task_events WHERE kind = 'progress' GROUP BY task_num)",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                ProgressNote { at: r.get(1)?, note: r.get::<_, Option<String>>(2)?.unwrap_or_default() },
            ))
        })?
        .collect::<rusqlite::Result<HashMap<_, _>>>()?;
    Ok(rows)
}

/// `YYYY-MM-DDTHH:MM:SS.mmmZ` of the clock's now (the same format as every other timestamp).
fn clock_iso(conn: &Connection, clock: &Clock) -> Result<String> {
    Ok(conn.query_row(
        "SELECT strftime('%Y-%m-%dT%H:%M:%fZ', ?1, 'unixepoch')",
        params![clock.now_epoch()],
        |r| r.get(0),
    )?)
}

/// Record an agent response of `session`: an explicit call that carries its name. Not called for
/// the silent ticks of `wait` and `hold`.
fn touch_agent(conn: &Connection, session: &str, now: &str) -> Result<()> {
    let Some(session_id) = session_id_for_name(conn, session)? else { return Ok(()); };
    // the session answers, so its usage limit is over (it could not answer otherwise)
    conn.execute(
        "UPDATE sessions SET agent_seen_at = ?1, limited_until = NULL, limit_reported_at = NULL WHERE session_id = ?2",
        params![now, session_id],
    )?;
    Ok(())
}

/// The old names of the two states that were folded into the working states.
fn status_alias(status: &str) -> &str {
    match status {
        "awaiting_confirmation" => "in_progress",
        "awaiting_review_confirmation" => "reviewing",
        other => other,
    }
}

/// What the ping rules need to know about one working item.
struct Working {
    num: i64,
    holder: String,
    holder_id: String,
    /// The holder's last agent response.
    seen_at: Option<String>,
    /// Seconds since the later of the pick and the holder's last agent response.
    quiet_for: f64,
    /// Seconds since the latest ping.
    since_last_ping: Option<f64>,
    /// Seconds since the first unanswered ping; `None` when there is none.
    unanswered_for: Option<f64>,
    /// The end of the holder's usage limit while it lasts: nothing is pinged or stalled meanwhile.
    limited_until: Option<String>,
}

/// Record contact of a session. Returns how many sessions matched (0 for an unknown name).
fn touch(conn: &Connection, session: &str) -> Result<usize> {
    let Some(session_id) = session_id_for_name(conn, session)? else { return Ok(0); };
    Ok(conn.execute(
        &format!("UPDATE sessions SET last_seen = {NOW} WHERE session_id = ?1"),
        params![session_id],
    )?)
}

fn add_event(
    conn: &Connection,
    num: i64,
    kind: &str,
    session: Option<&str>,
    text: Option<&str>,
) -> Result<()> {
    let (session_snapshot, session_id) = match session {
        Some(reference) => match session_name_for_id(conn, reference)? {
            Some(name) => (Some(name), Some(reference.to_string())),
            None => match session_id_for_name(conn, reference)? {
                Some(id) => (Some(reference.to_string()), Some(id)),
                None => (Some(reference.to_string()), None),
            },
        },
        None => (None, None),
    };
    conn.execute(
        &format!(
            "INSERT INTO task_events (task_num, at, kind, session, session_id, text) \
             VALUES (?1, {NOW}, ?2, ?3, ?4, ?5)"
        ),
        params![num, kind, session_snapshot, session_id, text],
    )?;
    Ok(())
}

/// Who may decide a review, and whether it is an override. The reviewer that holds the review decides
/// it; the person (no session) decides as the architect. The owner role of the item decides a review
/// it does not hold only with `override_review`, a non-empty comment, and while `DRTASKS_REVIEW_OVERRIDE`
/// allows it. Returns true for such an override; every other refusal is a plain message.
fn decide_by(
    conn: &Connection,
    allowed: bool,
    task: &Task,
    session: Option<&str>,
    comment: Option<&str>,
    override_review: bool,
    action: &str,
) -> Result<bool> {
    let Some(name) = session else {
        Db::check_decider(task, None, action)?;
        return Ok(false);
    };
    let session_id = require_session_id(conn, name)?;
    if task.status == "reviewing" && task.reviewer_id.as_deref() == Some(session_id.as_str()) {
        Db::check_decider(task, Some(&session_id), action)?;
        return Ok(false);
    }
    let id = &task.id;
    if !override_review {
        let holder = match (task.status.as_str(), task.reviewer.as_deref()) {
            ("reviewing", Some(r)) => format!("it is under review by {r}"),
            _ => "it is waiting for its reviewer".to_string(),
        };
        return Err(DbError::Conflict(format!(
            "{name} does not hold the review of {id}: {holder}; the owner role decides it only with --override and --comment"
        )));
    }
    if !allowed {
        return Err(DbError::Conflict(format!(
            "{id}: the owner override is off (DRTASKS_REVIEW_OVERRIDE=0); only the reviewer that holds the review decides it"
        )));
    }
    if comment.map_or(true, |c| c.trim().is_empty()) {
        return Err(DbError::Invalid(format!(
            "--override needs a --comment: say why the owner role decides the review of {id}"
        )));
    }
    let deciding = session_by_name(conn, name)?;
    if task.owner_role.is_none() || task.owner_role.as_deref() != Some(deciding.role.as_str()) || deciding.project != task.project {
        return Err(DbError::Conflict(format!(
            "{name} is not the owner role ({}) of {id}: only the owner role decides a review it does not hold",
            task.owner_role.as_deref().unwrap_or("none")
        )));
    }
    if !matches!(task.status.as_str(), "in_review" | "reviewing") {
        return Err(wrong_state(task, action));
    }
    Ok(true)
}

/// The text of a decision in the history: an override is marked `(override)` before the comment.
fn override_text(by_override: bool, comment: Option<&str>) -> Option<String> {
    if by_override {
        Some(format!("(override) {}", comment.unwrap_or("").trim()))
    } else {
        comment.map(str::to_string)
    }
}

/// The sender shown on the notice that the server writes itself (not a session, not the person).
const NOTICE_SENDER: &str = "drtasks";

/// The error for acting on an item that was cancelled: the holder (or reviewer) is told to stop.
fn cancelled_error(task: &Task) -> DbError {
    let reason = task.cancel_reason.as_deref().and_then(|r| r.lines().next()).unwrap_or("");
    DbError::Conflict(format!(
        "{} was cancelled ({reason}); it is final: stop working on it and wait for new work",
        task.id
    ))
}

/// The error for a session that acts on an item the server took back from it (a pick that was not
/// acknowledged in time, or whose session reached its usage limit first), when nobody holds it
/// since: the last event of the item says so.
fn taken_back_error(conn: &Connection, task: &Task, session: &str) -> Result<Option<DbError>> {
    let Some(num) = parse_num(&task.id) else { return Ok(None) };
    let Some(session_id) = session_id_for_name(conn, session)? else { return Ok(None) };
    let last: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT kind, session_id FROM task_events WHERE task_num = ?1 AND kind != 'note' \
             ORDER BY id DESC LIMIT 1",
            params![num],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(match last {
        Some((kind, who)) if kind == "taken_back" && who.as_deref() == Some(session_id.as_str()) => {
            Some(DbError::Conflict(format!(
                "{} was taken back: it was not acknowledged; run drtasks wait again",
                task.id
            )))
        }
        _ => None,
    })
}

fn require_holder(conn: &Connection, task: &Task, session: &str, action: &str) -> Result<()> {
    if task.status == "cancelled" {
        return Err(cancelled_error(task));
    }
    if task.status != "in_progress" {
        if session_id_for_name(conn, session)?.is_some() {
            if let Some(e) = taken_back_error(conn, task, session)? {
                return Err(e);
            }
        }
        return Err(wrong_state(task, action));
    }
    let session_id = require_session_id(conn, session)?;
    let held_by = task.holder_id.as_deref();
    if held_by != Some(session_id.as_str()) {
        if let Some(e) = taken_back_error(conn, task, session)? {
            return Err(e);
        }
        return Err(DbError::Conflict(format!(
            "{} is not held by session {session}; cannot {action}",
            task.id
        )));
    }
    Ok(())
}

fn wrong_state(task: &Task, action: &str) -> DbError {
    if task.status == "cancelled" {
        return cancelled_error(task);
    }
    DbError::Conflict(format!(
        "{} is {}; cannot {action}",
        task.id, task.status
    ))
}

impl Db {
    /// Open (and create if needed) the database. `":memory:"` gives a private in-memory db.
    pub fn open(path: &str) -> Result<Db> {
        let mut conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;",
        )?;
        migrate(&mut conn)?;
        conn.execute_batch("PRAGMA journal_mode = WAL;")?;
        Ok(Db {
            conn,
            live: Arc::new(LiveSessions::default()),
            clock: Arc::new(Clock::default()),
            ping_after: DEFAULT_PING_AFTER_SECS,
            ping_timeout: DEFAULT_PING_TIMEOUT_SECS,
            account_stale: DEFAULT_ACCOUNT_STALE_SECS,
            quota_warn: DEFAULT_QUOTA_WARN_PERCENT,
            search_scan_limit: search::DEFAULT_SCAN_LIMIT,
            attachment_limits: AttachmentLimits::default(),
            limits: LimitSettings::default(),
            review: ReviewSettings::default(),
            codex: CodexSettings::default(),
            attention_watch: HashMap::new(),
            attention_digest_watch: HashMap::new(),
        })
    }

    /// The clock of the ping rules (tests move it forward).
    pub fn clock(&self) -> Arc<Clock> {
        self.clock.clone()
    }

    fn now(&self) -> Result<String> {
        clock_iso(&self.conn, &self.clock)
    }

    /// The open `wait` and `hold` connections (the server registers them; shared with the db,
    /// which needs them for the takeover rule; a ping goes through the open `hold`).
    pub fn live(&self) -> Arc<LiveSessions> {
        self.live.clone()
    }

    /// The start snapshot of the session's open segment on an item: the counts at the moment the
    /// item was picked. It fills in what is still unknown and nothing else (a start never moves), and
    /// the last counts start there too, so a segment that has spent nothing yet is 0, which is known.
    /// A repeated snapshot changes nothing.
    pub fn segment_start(&mut self, id: &str, session: &str, usage: &UsageReport) -> Result<SegmentChange> {
        self.segment_report(id, SegmentIdentity::Name(session), usage, true)
    }

    /// The latest counts of the session's open segment: a count is taken only if it is the same or
    /// higher than what is stored (a lower one is ignored, kind by kind), and a count under the start
    /// is not a count of this period. A closed segment accepts nothing; a repeated snapshot changes
    /// nothing. `model` is the last model seen.
    pub fn segment_update(&mut self, id: &str, session: &str, usage: &UsageReport) -> Result<SegmentChange> {
        self.segment_report(id, SegmentIdentity::Name(session), usage, false)
    }

    /// Final report from a Claude MCP decision that has no drtasks session name. The native key
    /// resolves to the registered session, and only that session's open segment can be updated.
    pub fn segment_update_from_claude_session(&mut self, id: &str, native_key: &str, usage: &UsageReport) -> Result<SegmentChange> {
        self.segment_report(id, SegmentIdentity::ClaudeNative(native_key), usage, false)
    }

    fn segment_report(&mut self, id: &str, identity: SegmentIdentity<'_>, usage: &UsageReport, start: bool) -> Result<SegmentChange> {
        let counts = check_usage(usage)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        load_task(&tx, id)?; // NotFound for an unknown id
        let num = parse_num(id).expect("validated by load_task");
        let session_id = match identity {
            SegmentIdentity::Name(name) => require_session_id(&tx, name)?,
            SegmentIdentity::ClaudeNative(key) => tx
                .query_row(
                    "SELECT session_id FROM session_natives WHERE native_id = ?1 AND provider = 'claude'",
                    params![key],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
                .ok_or_else(|| DbError::Conflict(format!("no registered Claude session has native key {key}")))?,
        };
        let Some(row) = open_segment_for_session_id(&tx, num, &session_id)? else {
            let session = match identity {
                SegmentIdentity::Name(name) => name.to_string(),
                SegmentIdentity::ClaudeNative(_) => session_name_for_id(&tx, &session_id)?.unwrap_or_else(|| session_id.clone()),
            };
            return Err(DbError::Conflict(format!(
                "{id} has no open segment for {session} (the item is not held by it, or the segment is closed): nothing to record"
            )));
        };
        let mut start_v = row.start;
        let mut last_v = row.last;
        let mut changed = false;
        for (i, v) in counts.iter().enumerate() {
            let Some(v) = *v else { continue };
            if start {
                if start_v[i].is_none() {
                    start_v[i] = Some(v);
                    changed = true;
                    if last_v[i].is_none() {
                        last_v[i] = Some(v);
                    }
                }
            } else if start_v[i].is_some_and(|s| v < s) {
                // under the start: not a count of this period
            } else if last_v[i].map_or(true, |l| v > l) {
                last_v[i] = Some(v);
                changed = true;
            }
        }
        let known = start_v.iter().chain(last_v.iter()).all(Option::is_some);
        let state = if row.state == "shared" { "shared" } else if known { "ok" } else { "unknown" };
        let model = usage.model.as_deref().map(str::trim).filter(|m| !m.is_empty());
        let model_changed = model.is_some_and(|m| row.model.as_deref() != Some(m));
        if changed || model_changed || state != row.state {
            tx.execute(
                &format!(
                    "UPDATE work_segments SET start_output = ?1, start_input = ?2, start_cache_write = ?3, start_cache_read = ?4, \
                     last_output = ?5, last_input = ?6, last_cache_write = ?7, last_cache_read = ?8, state = ?9, \
                     model = COALESCE(?10, model), last_changed_at = CASE WHEN ?11 THEN {NOW} ELSE last_changed_at END WHERE id = ?12"
                ),
                params![
                    start_v[0], start_v[1], start_v[2], start_v[3], last_v[0], last_v[1], last_v[2], last_v[3], state, model, changed, row.id
                ],
            )?;
        }
        let rows = all_segment_rows(&tx)?;
        let now_row = rows.iter().find(|r| r.id == row.id).expect("the segment exists");
        let segment = to_segment(now_row, &rows);
        tx.commit()?;
        Ok(SegmentChange { changed, segment })
    }

    /// The cost of an item: its segments and the sums (see `Cost`).
    pub fn cost_of(&self, id: &str) -> Result<Cost> {
        load_task(&self.conn, id)?
            .cost
            .ok_or_else(|| DbError::NotFound(id.to_string()))
    }

    /// Set the limits of attachments (the server reads them from the environment at start).
    pub fn set_attachment_limits(&mut self, limits: AttachmentLimits) {
        self.attachment_limits = limits;
    }

    pub fn attachment_limits(&self) -> AttachmentLimits {
        self.attachment_limits
    }

    /// How many attachments there are and how many bytes they take in all.
    pub fn attachment_stats(&self) -> Result<AttachmentStats> {
        let count: i64 = self.conn.query_row("SELECT COUNT(*) FROM attachments", [], |r| r.get(0))?;
        let bytes: i64 = self.conn.query_row("SELECT COALESCE(SUM(size), 0) FROM attachment_blobs", [], |r| r.get(0))?;
        Ok(AttachmentStats { count, bytes })
    }

    /// The attachments of an item, oldest first (no bytes).
    pub fn list_attachments(&self, id: &str) -> Result<Vec<Attachment>> {
        load_task(&self.conn, id)?; // NotFound for an unknown id
        attachments_of(&self.conn, parse_num(id).expect("validated by load_task"))
    }

    /// Attach a file to an item of any kind and in any status. The name (default is the caller's
    /// business) is checked (`attachment::validate_name`) and must be new for the item; the type
    /// comes from the bytes; an empty file and a file over a limit are refused; identical bytes
    /// that are already stored are not stored again. Records an `attached` event (`by` is the
    /// session, none for the person).
    pub fn add_attachment(&mut self, id: &str, name: &str, data: &[u8], by: Option<&str>) -> Result<Attachment> {
        let name = crate::attachment::validate_name(name).map_err(DbError::Invalid)?;
        if data.is_empty() {
            return Err(DbError::Invalid("the file is empty: there is nothing to attach".into()));
        }
        let limits = self.attachment_limits;
        if data.len() as u64 > limits.max_file_bytes {
            return Err(DbError::TooLarge(format!(
                "the file is {} bytes; one attachment is at most {} bytes (DRTASKS_MAX_ATTACHMENT_BYTES)",
                data.len(),
                limits.max_file_bytes
            )));
        }
        let now = self.now()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = load_task(&tx, id)?;
        let num = parse_num(id).expect("validated by load_task");
        if let Some(session) = by {
            session_by_name(&tx, session)?; // NotFound for a name nobody registered
        }
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM attachments WHERE task_num = ?1 AND name = ?2)",
            params![num, name],
            |r| r.get(0),
        )?;
        if exists {
            return Err(DbError::Conflict(format!(
                "{id} already has an attachment named {name}: pick another name with --name, or remove the old one with `drtasks detach {id} {name}`"
            )));
        }
        let have: i64 = tx.query_row("SELECT COUNT(*) FROM attachments WHERE task_num = ?1", params![num], |r| r.get(0))?;
        if have as u64 >= limits.max_per_item {
            return Err(DbError::Conflict(format!(
                "{id} already has {have} attachments, the most an item may have is {} (DRTASKS_MAX_ATTACHMENTS_PER_ITEM): remove one with `drtasks detach {id} <name>`",
                limits.max_per_item
            )));
        }
        let sha = crate::attachment::sha256_hex(data);
        let blob: Option<i64> = tx
            .query_row("SELECT id FROM attachment_blobs WHERE sha256 = ?1", params![sha], |r| r.get(0))
            .optional()?;
        let detected = crate::attachment::detect(data);
        let blob_id = match blob {
            Some(b) => b, // the same bytes are already stored: no new room is needed
            None => {
                let stored: i64 = tx.query_row("SELECT COALESCE(SUM(size), 0) FROM attachment_blobs", [], |r| r.get(0))?;
                if stored as u64 + data.len() as u64 > limits.max_total_bytes {
                    return Err(DbError::TooLarge(format!(
                        "the server stores {stored} bytes of attachments and this file adds {}, over the most it stores, {} bytes (DRTASKS_MAX_ATTACHMENT_TOTAL_BYTES): free room with `drtasks detach <id> <name>`",
                        data.len(),
                        limits.max_total_bytes
                    )));
                }
                tx.execute(
                    "INSERT INTO attachment_blobs (sha256, size, mime, kind, data) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![sha, data.len() as i64, detected.mime, detected.kind, data],
                )?;
                tx.last_insert_rowid()
            }
        };
        tx.execute(
            "INSERT INTO attachments (task_num, name, blob_id, created_at, created_by) \
             VALUES (?1, ?2, ?3, strftime('%Y-%m-%dT%H:%M:%fZ','now'), ?4)",
            params![num, name, blob_id, by],
        )?;
        let attachment_id = tx.last_insert_rowid();
        add_event(
            &tx,
            num,
            "attached",
            by,
            Some(&format!("{name} ({}, {} bytes)", detected.mime, data.len())),
        )?;
        if let Some(session) = by {
            touch(&tx, session)?;
            touch_agent(&tx, session, &now)?;
        }
        let _ = task; // the item exists and any status is fine
        let a = tx.query_row(
            &format!("SELECT {ATTACHMENT_COLS} FROM attachments a JOIN attachment_blobs b ON b.id = a.blob_id WHERE a.id = ?1"),
            params![attachment_id],
            attachment_from_row,
        )?;
        tx.commit()?;
        Ok(a)
    }

    /// Remove an attachment by name. The stored bytes are deleted with the last attachment that
    /// uses them; the history keeps the `attached` event and gets a `removed` one.
    pub fn remove_attachment(&mut self, id: &str, name: &str, by: Option<&str>) -> Result<Attachment> {
        let now = self.now()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        load_task(&tx, id)?;
        let num = parse_num(id).expect("validated by load_task");
        if let Some(session) = by {
            session_by_name(&tx, session)?;
        }
        let found: Option<(Attachment, i64)> = tx
            .query_row(
                &format!(
                    "SELECT {ATTACHMENT_COLS}, a.blob_id FROM attachments a JOIN attachment_blobs b ON b.id = a.blob_id \
                     WHERE a.task_num = ?1 AND a.name = ?2"
                ),
                params![num, name.trim()],
                |r| Ok((attachment_from_row(r)?, r.get(7)?)),
            )
            .optional()?;
        let Some((attachment, blob_id)) = found else {
            return Err(DbError::NotFound(format!("attachment {name} of {id}")));
        };
        tx.execute("DELETE FROM attachments WHERE id = ?1", params![attachment.id])?;
        let left: i64 = tx.query_row("SELECT COUNT(*) FROM attachments WHERE blob_id = ?1", params![blob_id], |r| r.get(0))?;
        if left == 0 {
            tx.execute("DELETE FROM attachment_blobs WHERE id = ?1", params![blob_id])?;
        }
        add_event(&tx, num, "removed", by, Some(&attachment.name))?;
        if let Some(session) = by {
            touch(&tx, session)?;
            touch_agent(&tx, session, &now)?;
        }
        tx.commit()?;
        Ok(attachment)
    }

    /// The stored file behind an attachment id, with its bytes; `None` for an id that does not
    /// exist (any more).
    pub fn attachment_file(&self, attachment_id: i64) -> Result<Option<StoredFile>> {
        Ok(self
            .conn
            .query_row(
                "SELECT a.id, a.name, b.mime, b.kind, b.sha256, b.size, b.data \
                 FROM attachments a JOIN attachment_blobs b ON b.id = a.blob_id WHERE a.id = ?1",
                params![attachment_id],
                |r| {
                    Ok(StoredFile {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        mime: r.get(2)?,
                        kind: r.get(3)?,
                        sha256: r.get(4)?,
                        size: r.get(5)?,
                        data: r.get(6)?,
                    })
                },
            )
            .optional()?)
    }

    // ---------- usage limits ----------

    /// Settings of the limit rules (the server reads them from the environment at start).
    pub fn set_codex_settings(&mut self, codex: CodexSettings) {
        self.codex = codex;
    }

    pub fn set_review_settings(&mut self, review: ReviewSettings) {
        self.review = review;
        self.attention_watch.clear();
        self.attention_digest_watch.clear();
    }

    pub fn set_limit_settings(&mut self, limits: LimitSettings) {
        self.limits = limits;
    }

    pub fn limit_settings(&self) -> LimitSettings {
        self.limits
    }

    /// `YYYY-MM-DDTHH:MM:SS.mmmZ` of the clock's now.
    pub fn now_iso(&self) -> Result<String> {
        self.now()
    }

    /// Is the session limited right now (its usage limit was reported and has not passed)?
    pub fn is_limited(&self, session_ref: &str) -> Result<bool> {
        let Some(session_id) = session_id_for_name(&self.conn, session_ref)? else { return Ok(false); };
        let now = self.now()?;
        Ok(self
            .conn
            .query_row(
                "SELECT limited_until IS NOT NULL AND limited_until > ?2 FROM sessions WHERE session_id = ?1",
                params![session_id, now],
                |r| r.get::<_, Option<bool>>(0),
            )
            .optional()?
            .flatten()
            .unwrap_or(false))
    }

    /// The session acknowledges an item it holds (`hold`): a pick that is not acknowledged within
    /// `DRTASKS_ACK_SECS` goes back to the queue. Not an agent response.
    pub fn acknowledge(&self, session: &str, id: &str) -> Result<()> {
        let session_id = require_session_id(&self.conn, session)?;
        let num = parse_num(id).ok_or_else(|| DbError::NotFound(id.to_string()))?;
        let now = self.now()?;
        self.conn.execute(
            "UPDATE tasks SET acked_at = COALESCE(acked_at, ?1) WHERE num = ?2 \
               AND ((holder_id = ?3 AND status = 'in_progress') OR (reviewer_id = ?3 AND status = 'reviewing'))",
            params![now, num, session_id],
        )?;
        Ok(())
    }

    /// A session reached its Claude usage limit (the hook reports it with the session's key).
    /// `until` is the end of the limit, `None` when it is not known (then `default_secs` from now).
    /// An end in the past means there is no limit. The same report again changes nothing.
    /// What the session picked and did not acknowledge yet goes back to the queue at once; what it
    /// works on stays its own (it shows as paused).
    pub fn report_limit(&mut self, session_key: &str, until: Option<&str>) -> Result<LimitReported> {
        let key = session_key.trim();
        let now_epoch = self.clock.now_epoch();
        let now = self.now()?;
        let target_epoch: Option<Option<f64>> = match until {
            None => None,
            Some(u) => Some(parse_until(&self.conn, u)?),
        };
        let default_end = now_epoch + self.limits.default_secs as f64;
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let found: Option<(String, String, Option<String>)> = if key.is_empty() {
            None
        } else {
            tx.query_row(
                "SELECT sessions.session_id, sessions.name, sessions.limited_until FROM session_natives \
                 JOIN sessions ON sessions.session_id = session_natives.session_id \
                 WHERE session_natives.native_id = ?1 AND session_natives.provider = 'claude'",
                params![key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
        };
        let Some((session_id, name, old)) = found else {
            return Err(DbError::NotFound("no session has that key".to_string()));
        };
        let old_active = old.filter(|o| o.as_str() > now.as_str());
        let target: Option<String> = match target_epoch {
            // the end is not known: a limit that is on stays as it is, else the default length
            None => match &old_active {
                Some(o) => Some(o.clone()),
                None => Some(iso_of(&tx, default_end)?),
            },
            Some(None) => None,
            Some(Some(e)) if e <= now_epoch => None, // it has passed already
            // more than two weeks away is not believed
            Some(Some(e)) if e > now_epoch + MAX_LIMIT_SECS => Some(iso_of(&tx, default_end)?),
            Some(Some(e)) => Some(iso_of(&tx, e)?),
        };
        let changed = old_active != target;
        let mut taken_back = Vec::new();
        match &target {
            Some(t) => {
                if changed {
                    tx.execute(
                        "UPDATE sessions SET limited_until = ?1, \
                         limit_reported_at = CASE WHEN ?3 THEN ?2 ELSE limit_reported_at END WHERE session_id = ?4",
                        params![t, now, old_active.is_none(), session_id],
                    )?;
                }
                // what it picked and did not acknowledge yet goes back at once
                let unacked: Vec<(i64, String)> = {
                    let mut stmt = tx.prepare(
                        "SELECT num, status FROM tasks WHERE acked_at IS NULL AND \
                         ((holder_id = ?1 AND status = 'in_progress') OR (reviewer_id = ?1 AND status = 'reviewing')) \
                         ORDER BY num",
                    )?;
                    let rows = stmt
                        .query_map(params![session_id], |r| Ok((r.get(0)?, r.get(1)?)))?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    rows
                };
                for (num, status) in unacked {
                    take_back(&tx, num, &status, &name, &format!("{name} reached its usage limit before it acknowledged it"))?;
                    taken_back.push(format!("T-{num}"));
                }
                // an item pinned to this session starts to wait for it
                tx.execute(
                    "UPDATE tasks SET pin_wait_since = ?1 WHERE pin_wait_since IS NULL AND \
                     ((status = 'todo' AND agent_id = ?2) OR (status = 'in_review' AND reviewer_agent_id = ?2))",
                    params![now, session_id],
                )?;
            }
            None => {
                if changed {
                    tx.execute(
                        "UPDATE sessions SET limited_until = NULL, limit_reported_at = NULL WHERE session_id = ?1",
                        params![session_id],
                    )?;
                    restart_timers(&tx, &session_id, &now)?;
                    clear_pin_waits(&tx, &session_id)?;
                }
            }
        }
        tx.commit()?;
        Ok(LimitReported { session: name, changed, limited_until: target, taken_back })
    }

    /// The periodic check of the limit rules: sessions whose limit has passed recover (their
    /// ping timers count again from now), picks that were not acknowledged in time go back, and a
    /// pin on a limited agent is dropped once the item has waited for it long enough.
    pub fn limits_tick(&mut self) -> Result<LimitsTick> {
        let now_epoch = self.clock.now_epoch();
        let now = self.now()?;
        let ack_before = iso_of(&self.conn, now_epoch - self.limits.ack_secs as f64)?;
        let pin_before = iso_of(&self.conn, now_epoch - self.limits.pin_wait_secs as f64)?;
        let (ack_secs, pin_secs) = (self.limits.ack_secs, self.limits.pin_wait_secs);
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut tick = LimitsTick::default();

        // 1. limits that have passed
        let recovered: Vec<(String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT session_id, name FROM sessions WHERE limited_until IS NOT NULL AND limited_until <= ?1 ORDER BY rowid",
            )?;
            let rows = stmt.query_map(params![now], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        for (session_id, _) in &recovered {
            tx.execute(
                "UPDATE sessions SET limited_until = NULL, limit_reported_at = NULL WHERE session_id = ?1",
                params![session_id],
            )?;
            restart_timers(&tx, session_id, &now)?;
            clear_pin_waits(&tx, session_id)?;
        }
        tick.recovered = recovered.into_iter().map(|(_, name)| name).collect();

        // 2. picks that were not acknowledged in time
        let late: Vec<(i64, String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT num, status, CASE status WHEN 'in_progress' THEN holder_id ELSE reviewer_id END FROM tasks \
                 WHERE status IN ('in_progress', 'reviewing') AND acked_at IS NULL \
                   AND held_since IS NOT NULL AND held_since <= ?1 ORDER BY num",
            )?;
            let rows = stmt
                .query_map(params![ack_before], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get::<_, Option<String>>(2)?.unwrap_or_default()))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        for (num, status, who) in late {
            take_back(&tx, num, &status, &who, &format!("it was not acknowledged by {who} within {}", duration_text(ack_secs)))?;
            tick.taken_back.push(format!("T-{num}"));
        }

        // 3. pins on a limited agent
        let pinned: Vec<(i64, String, String, Option<String>, bool)> = {
            let mut stmt = tx.prepare(
                "SELECT t.num, t.status, CASE t.status WHEN 'todo' THEN t.agent ELSE t.reviewer_agent END, t.pin_wait_since, \
                        COALESCE(s.limited_until > ?1, 0) \
                 FROM tasks t LEFT JOIN sessions s ON s.session_id = CASE t.status WHEN 'todo' THEN t.agent_id ELSE t.reviewer_agent_id END \
                 WHERE t.kind IN ('task', 'bug') \
                   AND ((t.status = 'todo' AND t.agent_id IS NOT NULL) OR (t.status = 'in_review' AND t.reviewer_agent_id IS NOT NULL)) \
                 ORDER BY t.num",
            )?;
            let rows = stmt
                .query_map(params![now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        for (num, status, agent, since, limited) in pinned {
            if !limited {
                if since.is_some() {
                    tx.execute("UPDATE tasks SET pin_wait_since = NULL WHERE num = ?1", params![num])?;
                }
                continue;
            }
            match since {
                None => {
                    tx.execute("UPDATE tasks SET pin_wait_since = ?1 WHERE num = ?2", params![now, num])?;
                }
                Some(s) if s <= pin_before => {
                    let column = if status == "todo" { "agent" } else { "reviewer_agent" };
                    let id_column = if status == "todo" { "agent_id" } else { "reviewer_agent_id" };
                    tx.execute(
                        &format!("UPDATE tasks SET {column} = NULL, {id_column} = NULL, pin_wait_since = NULL, updated_at = {NOW} WHERE num = ?1"),
                        params![num],
                    )?;
                    drop_notes(&tx, num)?;
                    add_event(
                        &tx,
                        num,
                        "pin_dropped",
                        None,
                        Some(&format!("pin dropped: {agent} was limited for {}", duration_text(pin_secs))),
                    )?;
                    tick.pins_dropped.push(format!("T-{num}"));
                }
                Some(_) => {}
            }
        }
        tx.commit()?;
        Ok(tick)
    }

    /// An item as a read shows it: with the computed `waiting` reason and liveness.
    fn decorate(&self, task: Task) -> Result<Task> {
        let mut one = [task];
        self.apply_liveness(&mut one)?;
        let [task] = one;
        Ok(task)
    }

    /// Computed `waiting` reason of the items that sit in a queue (`todo`, `in_review`) and cannot
    /// be handed out because of the sessions: every session that could take it is limited, or
    /// none listens, or the session it is pinned to is limited or not listening. Never stored.
    fn apply_waiting(&self, tasks: &mut [Task]) -> Result<()> {
        let queued = |t: &Task| {
            matches!(t.kind.as_str(), "task" | "bug")
                && t.blocked_by.is_empty()
                && ((t.status == "todo") || (t.status == "in_review" && t.reviewer_role.is_some()))
        };
        if !tasks.iter().any(queued) {
            return Ok(());
        }
        let now = self.now()?;
        struct S {
            id: String,
            name: String,
            project: String,
            role: String,
            limited_until: Option<String>,
            /// a Codex session whose bridge heartbeat is recent
            codex_up: bool,
        }
        let window = self.codex_window();
        let sessions: Vec<S> = {
            let mut stmt = self.conn.prepare(
                "SELECT session_id, name, project, role, CASE WHEN limited_until > ?1 THEN limited_until END, \
                        codex_seen_at IS NOT NULL AND codex_seen_at > strftime('%Y-%m-%dT%H:%M:%fZ', ?1, ?2) \
                 FROM sessions ORDER BY rowid",
            )?;
            let rows = stmt
                .query_map(params![now, window], |r| {
                    Ok(S {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        project: r.get(2)?,
                        role: r.get(3)?,
                        limited_until: r.get(4)?,
                        codex_up: r.get::<_, i64>(5)? != 0,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        let waits: HashMap<i64, String> = {
            let mut stmt = self.conn.prepare("SELECT num, pin_wait_since FROM tasks WHERE pin_wait_since IS NOT NULL")?;
            let rows = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<HashMap<i64, String>>>()?;
            rows
        };
        let listening = self.live.waiting();
        // connected: an open wait or hold, or a Codex session the bridge can still reach
        let mut connected = self.live.connected();
        connected.extend(sessions.iter().filter(|s| s.codex_up).map(|s| s.id.clone()));
        // the decision is the plain rule in `waiting.rs`; this function only reads its inputs
        let rules: Vec<crate::waiting::Sess> = sessions
            .iter()
            .map(|s| crate::waiting::Sess {
                id: s.id.clone(),
                name: s.name.clone(),
                project: s.project.clone(),
                role: s.role.clone(),
                limited_until: s.limited_until.clone(),
            })
            .collect();
        let snapshot = crate::waiting::Snapshot { sessions: &rules, listening: &listening, connected: &connected };
        for t in tasks.iter_mut().filter(|t| queued(t)) {
            let review = t.status == "in_review";
            let role = if review { t.reviewer_role.clone().unwrap_or_default() } else { t.assignee_role.clone() };
            let pin = if review { t.reviewer_agent_id.clone() } else { t.agent_id.clone() };
            let item = crate::waiting::Queued {
                review,
                project: &t.project,
                role: &role,
                pin: pin.as_deref(),
                worker: t.worker_id.as_deref(),
            };
            let mut waiting = crate::waiting::waiting_reason(&item, &snapshot);
            if let Some(w) = waiting.as_mut().filter(|w| w.reason == "pinned_limited") {
                // when the pin is dropped, if the agent is still limited then (the pin-wait rule)
                w.pin_drops_at = parse_num(&t.id).and_then(|n| waits.get(&n)).and_then(|since| {
                    self.conn
                        .query_row(
                            "SELECT strftime('%Y-%m-%dT%H:%M:%fZ', ?1, ?2)",
                            params![since, format!("+{} seconds", self.limits.pin_wait_secs)],
                            |r| r.get::<_, Option<String>>(0),
                        )
                        .ok()
                        .flatten()
                });
            }
            t.waiting = waiting;
        }
        Ok(())
    }

    /// Send one scheduled owner-role and project digest for work that has not been picked up or
    /// answered. The schedule and start times are in memory, so a restart begins a fresh first
    /// wait; unread digest notes are replaced, not piled up.
    pub fn review_tick(&mut self) -> Result<Vec<ReviewNotice>> {
        if self.review.wait_secs == 0 {
            self.attention_watch.clear();
            self.attention_digest_watch.clear();
            self.drop_pending_attention_digests(&[], None)?;
            return Ok(Vec::new());
        }
        let now = self.clock.now_epoch();
        let tasks = self.list_tasks_query(&TaskFilter::default())?;
        let mut groups: BTreeMap<(String, String), Vec<AttentionDigestItem>> = BTreeMap::new();
        let mut active = HashSet::new();
        for t in &tasks {
            let num = parse_num(&t.id).expect("ids are T-<n>");
            let waiting_reason = t.waiting.as_ref().map(|waiting| waiting.reason.as_str());
            let Some(section) = attention_section(&t.status, t.blocked, waiting_reason, t.paused_until.is_some()) else { continue };
            let Some(owner_role) = t.owner_role.as_deref() else { continue };
            active.insert(num);
            let signature = format!("{section}|{}|{}", t.status, t.updated_at);
            let watch = self.attention_watch.entry(num).or_insert_with(|| AttentionWatch { signature: signature.clone(), waiting_since: now });
            if watch.signature != signature {
                *watch = AttentionWatch { signature, waiting_since: now };
            }
            groups.entry((t.project.clone(), owner_role.to_string())).or_default().push(AttentionDigestItem {
                num,
                id: t.id.clone(),
                section,
                waiting_since: watch.waiting_since,
                reason: attention_reason(section, t.waiting.as_ref(), t.holder.as_deref(), t.paused_until.as_deref()),
            });
        }
        self.attention_watch.retain(|num, _| active.contains(num));
        let active_prefixes: Vec<String> = groups.keys().map(|(project, role)| attention_digest_prefix(project, role)).collect();
        self.drop_pending_attention_digests(&active_prefixes, None)?;
        self.attention_digest_watch.retain(|key, _| groups.contains_key(key));
        let mut notices = Vec::new();
        for ((project, role), items) in groups {
            let recipients = self.owner_recipients(&project, &role)?;
            if recipients.is_empty() {
                continue;
            }
            let key = (project.clone(), role.clone());
            let due = {
                let schedule = self.attention_digest_watch.entry(key).or_default();
                attention_digest_due(
                    schedule,
                    now,
                    self.review.wait_secs,
                    self.review.backoff_factor,
                    self.review.backoff_cap_secs,
                    &items,
                )
            };
            if due {
                notices.push(self.notify_owner(&project, &role, &items, now, recipients)?);
            }
        }
        Ok(notices)
    }

    /// A note from the bridge to every session of the item's owner role in its project (the note of the
    /// review timer, with the text given). Returns the sessions that got it; none when no session of the
    /// role is registered.
    pub fn owner_note(&mut self, id: &str, text: &str) -> Result<Vec<String>> {
        let mut task = load_task(&self.conn, id)?;
        let owners = owner_chain(&self.conn)?;
        apply_owners(&mut task, &owners);
        let num = parse_num(id).expect("validated by load_task");
        let Some(role) = task.owner_role.clone() else {
            return Err(DbError::Conflict(format!("{id} has no owner role, so there is no one to tell")));
        };
        let recipients: Vec<String> = {
            let mut stmt = self.conn.prepare("SELECT name FROM sessions WHERE project = ?1 AND role = ?2 ORDER BY name")?;
            let rows = stmt
                .query_map(params![task.project, role], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        if recipients.is_empty() {
            return Ok(recipients);
        }
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for name in &recipients {
            add_event(&tx, num, "note", Some(NOTICE_SENDER), Some(text))?;
            let event_id = tx.last_insert_rowid();
            let recipient_id = session_id_for_name(&tx, name)?;
            tx.execute("INSERT INTO task_notes (event_id, task_num, recipient, recipient_id) VALUES (?1, ?2, ?3, ?4)", params![event_id, num, name, recipient_id])?;
        }
        tx.commit()?;
        Ok(recipients)
    }

    /// The sessions to receive the digest for this owner role and project.
    fn owner_recipients(&self, project: &str, role: &str) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare("SELECT name FROM sessions WHERE project = ?1 AND role = ?2 ORDER BY name")?;
        let rows = stmt.query_map(params![project, role], |r| r.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Store one digest on the oldest item, with a copy queued for each session in the owner role.
    fn notify_owner(
        &mut self,
        project: &str,
        role: &str,
        items: &[AttentionDigestItem],
        now: f64,
        recipients: Vec<String>,
    ) -> Result<ReviewNotice> {
        let mut oldest_first = items.to_vec();
        oldest_first.sort_by(|a, b| a.waiting_since.total_cmp(&b.waiting_since).then_with(|| a.num.cmp(&b.num)));
        let carrier = oldest_first.first().expect("a digest has at least one review");
        let text = attention_digest_text(project, role, now, items);
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        drop_pending_attention_digests_tx(&tx, &[attention_digest_prefix(project, role)], Some(&attention_digest_prefix(project, role)))?;
        for name in &recipients {
            add_event(&tx, carrier.num, "note", Some(NOTICE_SENDER), Some(&text))?;
            let event_id = tx.last_insert_rowid();
            let recipient_id = session_id_for_name(&tx, name)?;
            tx.execute(
                "INSERT INTO task_notes (event_id, task_num, recipient, recipient_id) VALUES (?1, ?2, ?3, ?4)",
                params![event_id, carrier.num, name, recipient_id],
            )?;
        }
        tx.commit()?;
        Ok(ReviewNotice {
            project: project.to_string(),
            owner_role: role.to_string(),
            tasks: oldest_first.into_iter().map(|item| item.id).collect(),
            to: recipients,
        })
    }

    /// Replace unread digests for inactive groups, including rows left by a previous server process.
    fn drop_pending_attention_digests(&mut self, active_prefixes: &[String], replacing: Option<&str>) -> Result<()> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        drop_pending_attention_digests_tx(&tx, active_prefixes, replacing)?;
        tx.commit()?;
        Ok(())
    }

    /// Seconds an item may run without an agent response of its holder before the holder is
    /// pinged; also the interval between repeated pings. Default 3600.
    pub fn set_ping_after_secs(&mut self, secs: i64) {
        self.ping_after = secs;
    }

    /// Seconds a ping may stay unanswered before the item is reported as `stalled`. Default 600.
    pub fn set_ping_timeout_secs(&mut self, secs: i64) {
        self.ping_timeout = secs;
    }

    /// Record that `name` was heard from just now (the hold connection does this regularly).
    pub fn touch_session(&self, name: &str) -> Result<()> {
        let n = touch(&self.conn, name)?;
        if n == 0 {
            return Err(DbError::NotFound(name.to_string()));
        }
        Ok(())
    }

    /// The working items (`in_progress`, `reviewing`) with what the ping rules need.
    fn working_items(&self) -> Result<Vec<Working>> {
        let now = self.now()?;
        let mut stmt = self.conn.prepare(
            "SELECT t.num, \
                    CASE t.status WHEN 'in_progress' THEN t.holder ELSE t.reviewer END, \
                    CASE t.status WHEN 'in_progress' THEN t.holder_id ELSE t.reviewer_id END, \
                    s.agent_seen_at, t.ping_sent_at, \
                    (julianday(?1) - julianday(t.held_since)) * 86400.0, \
                    (julianday(?1) - julianday(s.agent_seen_at)) * 86400.0, \
                    (julianday(?1) - julianday(t.last_ping_at)) * 86400.0, \
                    (julianday(?1) - julianday(t.ping_sent_at)) * 86400.0, \
                    CASE WHEN s.limited_until > ?1 THEN s.limited_until END \
             FROM tasks t LEFT JOIN sessions s \
               ON s.session_id = CASE t.status WHEN 'in_progress' THEN t.holder_id ELSE t.reviewer_id END \
             WHERE t.status IN ('in_progress', 'reviewing') \
             ORDER BY t.num",
        )?;
        let rows = stmt
            .query_map(params![now], |r| {
                let seen_at: Option<String> = r.get(3)?;
                let ping_sent_at: Option<String> = r.get(4)?;
                let (since_pick, since_seen, since_last_ping, since_first_ping): (
                    Option<f64>,
                    Option<f64>,
                    Option<f64>,
                    Option<f64>,
                ) = (r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?);
                // the later of the pick and the last response is the smaller age
                let quiet_for = match (since_pick, since_seen) {
                    (Some(a), Some(b)) => a.min(b),
                    (Some(a), None) | (None, Some(a)) => a,
                    (None, None) => 0.0,
                };
                // a ping is answered once the holder responded at or after it
                let answered = match (&seen_at, &ping_sent_at) {
                    (Some(seen), Some(ping)) => seen >= ping,
                    _ => false,
                };
                let unanswered_for = if ping_sent_at.is_some() && !answered { since_first_ping } else { None };
                Ok(Working {
                    num: r.get(0)?,
                    holder: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    holder_id: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    seen_at,
                    quiet_for,
                    since_last_ping,
                    unanswered_for,
                    limited_until: r.get(9)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Decorate items for a read: `holder_seen_at` is the holder's last agent response, the last
    /// progress note, and the computed status `stalled`: a working item whose ping was not
    /// answered within the timeout. Computed, never stored.
    fn apply_liveness(&self, tasks: &mut [Task]) -> Result<()> {
        self.apply_waiting(tasks)?;
        if !tasks.iter().any(|t| matches!(t.status.as_str(), "in_progress" | "reviewing")) {
            return Ok(());
        }
        let working: HashMap<i64, Working> =
            self.working_items()?.into_iter().map(|w| (w.num, w)).collect();
        for t in tasks.iter_mut() {
            let Some(w) = parse_num(&t.id).and_then(|n| working.get(&n)) else { continue };
            if !matches!(t.status.as_str(), "in_progress" | "reviewing") {
                continue;
            }
            t.holder_seen_at = w.seen_at.clone();
            if w.limited_until.is_some() {
                t.paused_until = w.limited_until.clone(); // paused, never stalled
                continue;
            }
            if matches!(w.unanswered_for, Some(secs) if secs >= self.ping_timeout as f64) {
                t.status = "stalled".to_string();
            }
        }
        Ok(())
    }

    /// Record the pings that are due now and return them. An item that is `in_progress` or
    /// `reviewing` is pinged once it has been quiet (no agent response by its holder since the
    /// pick, the last response or the last ping) for the ping interval. The first ping of a
    /// silence is what `stalled` counts from; later pings only repeat the question.
    pub fn send_due_pings(&mut self) -> Result<Vec<Ping>> {
        let due: Vec<Working> = self
            .working_items()?
            .into_iter()
            .filter(|w| w.limited_until.is_none())
            .filter(|w| w.quiet_for.min(w.since_last_ping.unwrap_or(f64::MAX)) >= self.ping_after as f64)
            .collect();
        if due.is_empty() {
            return Ok(Vec::new());
        }
        let now = self.now()?;
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut sent = Vec::new();
        for w in due {
            tx.execute(
                "UPDATE tasks SET last_ping_at = ?1, \
                     ping_sent_at = CASE WHEN ?2 THEN ping_sent_at ELSE ?1 END WHERE num = ?3",
                params![now, w.unanswered_for.is_some(), w.num],
            )?;
            add_event(
                &tx,
                w.num,
                "ping",
                None,
                Some(&format!("asked {} whether it is still working on it", w.holder)),
            )?;
            sent.push(Ping { task: format!("T-{}", w.num), holder: w.holder, holder_id: w.holder_id });
        }
        tx.commit()?;
        Ok(sent)
    }

    /// The items `name` holds: its implementation (`in_progress`) and its review (`reviewing`),
    /// confirmed or not, with the computed status.
    pub fn held_by(&self, name: &str) -> Result<Vec<Task>> {
        let Some(session_id) = session_id_for_name(&self.conn, name)? else { return Ok(Vec::new()); };
        let nums: Vec<i64> = {
            let mut stmt = self.conn.prepare(
                "SELECT num FROM tasks \
                 WHERE (holder_id = ?1 AND status = 'in_progress') \
                    OR (reviewer_id = ?1 AND status = 'reviewing') \
                 ORDER BY num",
            )?;
            let rows = stmt
                .query_map(params![session_id], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        let mut tasks = nums
            .into_iter()
            .map(|n| load_task(&self.conn, &format!("T-{n}")))
            .collect::<Result<Vec<_>>>()?;
        self.apply_liveness(&mut tasks)?;
        Ok(tasks)
    }

    /// The item a session still works on (`in_progress` or `reviewing`) and has confirmed with the
    /// person, if any: what a resumed session gets from `wait` as a continuation instead of
    /// nothing. An item that is not confirmed yet is delivered again by `claim_for` instead.
    pub fn continuation_for(&self, name: &str) -> Result<Option<Task>> {
        let session_id = require_session_id(&self.conn, name)?;
        let num: Option<i64> = self
            .conn
            .query_row(
                "SELECT num FROM tasks \
                 WHERE ((holder_id = ?1 AND status = 'in_progress') OR (reviewer_id = ?1 AND status = 'reviewing')) \
                   AND confirmed_at IS NOT NULL \
                 ORDER BY num LIMIT 1",
                params![session_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(num) = num else { return Ok(None) };
        if self.is_limited(&session_id)? {
            return Ok(None); // a limited session is not woken with work either
        }
        let mut tasks = vec![load_task(&self.conn, &format!("T-{num}"))?];
        self.apply_liveness(&mut tasks)?;
        Ok(tasks.pop())
    }

    /// Is `session` still holding `id`? If not, how did its hold end: it completed (or decided its
    /// review), released, or never held it / somebody else has it now. The last event of the item
    /// tells which of the first two, and only counts when it was the session's own.
    pub fn hold_state(&self, session: &str, id: &str) -> Result<HoldState> {
        let session_id = require_session_id(&self.conn, session)?;
        let task = load_task(&self.conn, id)?;
        let held = match task.status.as_str() {
            "in_progress" => task.holder_id.as_deref() == Some(session_id.as_str()),
            "reviewing" => task.reviewer_id.as_deref() == Some(session_id.as_str()),
            _ => false,
        };
        if held {
            return Ok(HoldState::Held);
        }
        let num = parse_num(id).expect("validated by load_task");
        let last: Option<(String, Option<String>)> = self
            .conn
            .query_row(
                "SELECT kind, session_id FROM task_events WHERE task_num = ?1 AND kind != 'note' \
                 ORDER BY id DESC LIMIT 1",
                params![num],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(HoldState::Ended(match last {
            // cancelling is not the session's own act: whoever asks learns that the item was dropped
            Some((kind, _)) if kind == "cancelled" => HoldEnd::Cancelled,
            Some((kind, who)) if who.as_deref() == Some(session_id.as_str()) => match kind.as_str() {
                "completed" | "blocked" | "approved" | "rejected" | "answered" => HoldEnd::Completed,
                "released" | "review_released" => HoldEnd::Released,
                "taken_back" => HoldEnd::TakenBack,
                _ => HoldEnd::NotHeld,
            },
            _ => HoldEnd::NotHeld,
        }))
    }

    /// Register a session. Without a name, the first unused `<role>-<n>` is used.
    /// Registering the same name again updates project/role and keeps any held task.
    pub fn register(&mut self, name: Option<&str>, project: &str, role: &str) -> Result<Session> {
        self.register_with(name, project, role, &RegisterOptions::default())
    }

    /// `register` with an identity key and a display name.
    ///
    /// A name that is registered again with a DIFFERENT key while the old session is live (it has
    /// an open `wait` or `hold`, or a reachable Codex heartbeat) is refused with a `Conflict`, unless `takeover` is set; the same
    /// key, no key, an old registration without a key, or an old session that is not live are the
    /// normal re-registration. The key is stored (a new key replaces the old one).
    pub fn register_with(
        &mut self,
        name: Option<&str>,
        project: &str,
        role: &str,
        opts: &RegisterOptions,
    ) -> Result<Session> {
        if project.trim().is_empty() {
            return Err(DbError::Invalid("project must not be empty".into()));
        }
        if role.trim().is_empty() {
            return Err(DbError::Invalid("role must not be empty".into()));
        }
        if matches!(name, Some(n) if n.trim().is_empty()) {
            return Err(DbError::Invalid("name must not be empty".into()));
        }
        let mut display = match opts.display_name.as_deref() {
            Some(d) => Some(normalize_display(d)?),
            None => None,
        };
        let key = opts.session_key.as_deref().map(str::trim).filter(|k| !k.is_empty());
        let codex = match opts.codex_thread.as_deref() {
            Some(raw) => Some(normalize_codex_thread(raw)?),
            None => None,
        };
        let model = match opts.model.as_deref() {
            Some(raw) => Some(normalize_value("the model", raw)?),
            None => None,
        };
        let effort = match opts.effort.as_deref() {
            Some(raw) => Some(normalize_value("the effort", raw)?),
            None => None,
        };
        let now = self.now()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if opts.subagent {
            return Err(DbError::Conflict("subagent threads must not register as sessions".into()));
        }
        let name = match name {
            Some(n) => n.to_string(),
            None => {
                let mut n = 1;
                loop {
                    let candidate = format!("{role}-{n}");
                    let taken: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM sessions WHERE name = ?1)",
                        params![candidate],
                        |r| r.get(0),
                    )?;
                    if !taken {
                        break candidate;
                    }
                    n += 1;
                }
            }
        };
        let native = key.map(|v| ("claude", v)).or_else(|| codex.as_deref().map(|v| ("codex", v)));
        let native_session: Option<(String, String)> = if let Some((provider, native_id)) = native {
            tx.query_row(
                "SELECT provider, session_id FROM session_natives WHERE native_id = ?1",
                params![native_id], |r| Ok((r.get(0)?, r.get(1)?)),
            ).optional()?
            .map(|(stored_provider, id)| {
                if stored_provider != provider {
                    Err(DbError::Conflict(format!("native session id {native_id} is already registered by provider {stored_provider}")))
                } else { Ok((stored_provider, id)) }
            }).transpose()?
        } else { None };
        let derived_from = opts.derived_from.as_deref().map(|parent| {
            let by_id: Option<String> = tx.query_row("SELECT session_id FROM sessions WHERE session_id = ?1", params![parent], |r| r.get(0)).optional()?;
            if let Some(id) = by_id { return Ok::<_, DbError>(Some(id)); }
            tx.query_row("SELECT session_id FROM session_natives WHERE native_id = ?1", params![parent], |r| r.get(0))
                .optional().map_err(DbError::from)?.ok_or_else(|| DbError::NotFound(parent.to_string())).map(Some)
        }).transpose()?;
        let requested_id = opts.session_id.as_deref().filter(|v| !v.trim().is_empty());
        let requested_id = if let Some(requested_id) = requested_id {
            let owner: Option<(String, bool, bool)> = tx
                .query_row(
                    "SELECT name, EXISTS(SELECT 1 FROM session_natives WHERE session_id = sessions.session_id), retired_at IS NOT NULL \
                     FROM sessions WHERE session_id = ?1",
                    params![requested_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            match owner {
                None => Some(requested_id),
                Some((owner_name, true, _)) if owner_name == name => {
                    return Err(DbError::Conflict(format!(
                        "the per-folder identity for {name} belongs to a session with a provider-native id; register with that native id or choose another name"
                    )))
                }
                Some((owner_name, false, false)) if owner_name == name => Some(requested_id),
                Some((_, false, false)) if !self.live.is_connected(requested_id) => {
                    let target_taken: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM sessions WHERE name = ?1 AND session_id != ?2)",
                        params![name, requested_id],
                        |row| row.get(0),
                    )?;
                    if target_taken {
                        None
                    } else {
                        tx.execute("UPDATE sessions SET name = ?1 WHERE session_id = ?2", params![name, requested_id])?;
                        relabel_task_references(&tx, requested_id, &name)?;
                        Some(requested_id)
                    }
                }
                // A per-folder fallback is only a hint for a client with no native identity. It
                // cannot claim a provider-backed identity or an identity currently used under
                // another label; let this registration receive a fresh server-issued ID instead.
                Some(_) => None,
            }
        } else {
            None
        };
        let stable_id = if let Some((_, id)) = &native_session {
            let current_name: String = tx.query_row("SELECT name FROM sessions WHERE session_id = ?1", params![id], |r| r.get(0))?;
            if current_name != name {
                let occupied: Option<String> = tx.query_row("SELECT session_id FROM sessions WHERE name = ?1", params![name], |r| r.get(0)).optional()?;
                if occupied.as_deref().is_some_and(|other| other != id) {
                    return Err(DbError::Conflict(format!("name {name} is already used by another session")));
                }
                tx.execute("UPDATE sessions SET name = ?1 WHERE session_id = ?2", params![name, id])?;
                relabel_task_references(&tx, id, &name)?;
            }
            Some(id.clone())
        } else { requested_id.map(str::to_string) };
        let current_id: Option<String> = tx.query_row("SELECT session_id FROM sessions WHERE name = ?1 AND retired_at IS NULL", params![name], |r| r.get(0)).optional()?.flatten();
        let live_session_id = native_session.as_ref().map(|(_, id)| id.as_str()).or(current_id.as_deref());
        let old_key: Option<Option<String>> = tx
            .query_row(
                "SELECT session_key FROM sessions WHERE name = ?1",
                params![name],
                |r| r.get(0),
            )
            .optional()?;
        let session_is_live = match live_session_id {
            Some(id) => session_is_reachable(&tx, &self.live, id, &now, self.codex.heartbeat_timeout_secs)?,
            None => false,
        };
        if let (Some(Some(old)), Some(new)) = (&old_key, key) {
            if old != new && !opts.takeover && session_is_live {
                return Err(DbError::Conflict(format!(
                    "{name} is in use by another live session; pick another name or pass --takeover"
                )));
            }
        }
        let current_native: Option<String> = current_id.as_deref().map(|id| tx.query_row("SELECT native_id FROM session_natives WHERE session_id = ?1 ORDER BY native_id LIMIT 1", params![id], |r| r.get(0)).optional()).transpose()?.flatten();
        let new_native_id = native.map(|(_, native_id)| native_id);
        let replacing_native = native_session.is_none() && new_native_id.is_some() && current_native.as_deref().is_some_and(|old| Some(old) != new_native_id);
        if replacing_native && !opts.takeover && session_is_live {
            return Err(DbError::Conflict(format!("{name} is in use by another live session; pick another name or pass --takeover")));
        }
        if replacing_native {
            if let Some(id) = current_id.as_deref() {
                if opts.takeover && display.is_none() {
                    display = tx.query_row("SELECT display_name FROM sessions WHERE session_id = ?1", params![id], |r| r.get(0)).optional()?.flatten();
                }
                let retired_name = format!("{} [retired {}]", name, &id[..id.len().min(8)]);
                tx.execute("UPDATE sessions SET name = ?1, retired_at = ?2 WHERE session_id = ?3", params![retired_name, now, id])?;
                relabel_task_references(&tx, id, &retired_name)?;
            }
        } else if native_session.is_none() {
            if let (Some(Some(old)), Some(new)) = (&old_key, key) {
                if old != new && !opts.takeover && session_is_live {
                    return Err(DbError::Conflict(format!("{name} is in use by another live session; pick another name or pass --takeover")));
                }
                if old != new {
                    if let Some(id) = current_id.as_deref() {
                        let retired_name = format!("{} [retired {}]", name, &id[..id.len().min(8)]);
                        tx.execute("UPDATE sessions SET name = ?1, retired_at = ?2 WHERE session_id = ?3", params![retired_name, now, id])?;
                        relabel_task_references(&tx, id, &retired_name)?;
                    }
                }
            }
        }
        tx.execute(
            &format!(
                "INSERT INTO sessions (name, project, role, last_seen, session_key, display_name, agent_seen_at, codex_thread, \
                                       session_id, derived_from, \
                                       model, model_updated_at, effort, effort_updated_at) \
                 VALUES (?1, ?2, ?3, {NOW}, ?4, ?5, ?6, ?7, COALESCE(?8, lower(hex(randomblob(16)))), ?9, ?10, CASE WHEN ?10 IS NULL THEN NULL ELSE ?6 END, ?11, CASE WHEN ?11 IS NULL THEN NULL ELSE ?6 END) \
                 ON CONFLICT(name) DO UPDATE SET \
                 project = excluded.project, role = excluded.role, last_seen = excluded.last_seen, \
                 agent_seen_at = excluded.agent_seen_at, \
                 session_key = COALESCE(excluded.session_key, sessions.session_key), \
                 display_name = COALESCE(excluded.display_name, sessions.display_name), \
                 codex_thread = COALESCE(excluded.codex_thread, sessions.codex_thread), \
                 model = COALESCE(excluded.model, sessions.model), \
                 model_updated_at = CASE WHEN excluded.model IS NULL THEN sessions.model_updated_at ELSE excluded.model_updated_at END, \
                 effort = COALESCE(excluded.effort, sessions.effort), \
                 effort_updated_at = CASE WHEN excluded.effort IS NULL THEN sessions.effort_updated_at ELSE excluded.effort_updated_at END, \
                 derived_from = COALESCE(excluded.derived_from, sessions.derived_from)"
            ),
            params![name, project, role, key, display, now, codex, stable_id, derived_from, model, effort],
        )?;
        if let Some((provider, native_id)) = native {
            let id: String = tx.query_row("SELECT session_id FROM sessions WHERE name = ?1", params![name], |r| r.get(0))?;
            tx.execute("INSERT INTO session_natives(native_id, provider, session_id) VALUES (?1, ?2, ?3) ON CONFLICT(native_id) DO UPDATE SET provider = excluded.provider, session_id = excluded.session_id", params![native_id, provider, id])?;
        }
        if let Some(label) = opts.account.as_deref() {
            let label = normalize_label(label)?;
            let account = ensure_account(&tx, &label, opts.provider.as_deref())?;
            tx.execute("UPDATE sessions SET account_id = ?1 WHERE name = ?2", params![account, name])?;
        }
        let session = session_by_name(&tx, &name)?;
        tx.commit()?;
        Ok(session)
    }

    /// For `wait` and `hold`: the key the request carries must be the one the name was registered
    /// with. A name registered without a key adopts the first key it sees; no key in the request,
    /// or the same key, is fine; a different key is a `Conflict` (the name was taken over).
    pub fn check_session_key(&self, name: &str, key: Option<&str>) -> Result<()> {
        let retired: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE session_id = ?1 AND retired_at IS NOT NULL)",
            params![name], |r| r.get(0),
        )?;
        if retired { return Err(another_session(name)); }
        let stored: Option<(Option<String>, String)> = self
            .conn
            .query_row(
                "SELECT session_key, session_id FROM sessions WHERE (name = ?1 OR session_id = ?1) AND retired_at IS NULL",
                params![name],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some(stored) = stored else {
            return Err(DbError::NotFound(name.to_string()));
        };
        let key = key.map(str::trim).filter(|k| !k.is_empty());
        let (stored_key, session_id) = stored;
        match (stored_key, key) {
            (_, None) => Ok(()),
            (None, Some(k)) => {
                let owner: Option<String> = self.conn.query_row("SELECT session_id FROM session_natives WHERE native_id = ?1", params![k], |r| r.get(0)).optional()?;
                if owner.as_deref().is_some_and(|id| id != session_id) { return Err(another_session(name)); }
                self.conn.execute(
                    "UPDATE sessions SET session_key = ?1 WHERE session_id = ?2 AND session_key IS NULL",
                    params![k, session_id],
                )?;
                self.conn.execute("INSERT INTO session_natives(native_id, provider, session_id) VALUES (?1, 'claude', ?2) ON CONFLICT(native_id) DO NOTHING", params![k, session_id])?;
                Ok(())
            }
            (Some(old), Some(k)) if old == k => {
                // A legacy database can contain duplicate session_key values. Migration keeps
                // only the first session as the primary native-id owner and records the rest as
                // aliases. Never authenticate an alias owner as though it were the primary.
                let owner: Option<String> = self.conn.query_row(
                    "SELECT session_id FROM session_natives WHERE native_id = ?1 AND provider = 'claude'",
                    params![k], |r| r.get(0),
                ).optional()?;
                if owner.as_deref().is_some_and(|id| id != session_id) {
                    return Err(another_session(name));
                }
                if owner.is_none() {
                    self.conn.execute("INSERT INTO session_natives(native_id, provider, session_id) VALUES (?1, 'claude', ?2)", params![k, session_id])?;
                }
                Ok(())
            },
            (Some(_), Some(_)) => Err(another_session(name)),
        }
    }

    /// Set the display name of a session explicitly (`drtasks rename`, or the title watcher of a
    /// running `wait` / `hold`). A key that differs from the registered one is a `Conflict`.
    pub fn set_display_name(&mut self, name: &str, display: &str, key: Option<&str>) -> Result<Session> {
        let display = normalize_display(display)?;
        self.check_session_key(name, key)?;
        let session_id = require_session_id(&self.conn, name)?;
        self.conn.execute(
            "UPDATE sessions SET display_name = ?1 WHERE session_id = ?2",
            params![display, session_id],
        )?;
        session_by_name(&self.conn, name)
    }

    /// Create an item. Kinds, parents and the container rules are checked here and reported as
    /// `Invalid` with a plain message:
    /// - kind is epic, feature, story, task or bug (default task);
    /// - the parent, if given, exists, is in the same project and has the right kind
    ///   (feature -> epic, story -> feature, task and bug -> story, epic -> none);
    /// - containers (epic, feature, story) take no points and ignore the role, work items
    ///   (task, bug) need a role.
    pub fn create_task(&mut self, new: NewTask) -> Result<Task> {
        let kind = new
            .kind
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .unwrap_or("task")
            .to_string();
        if !KINDS.contains(&kind.as_str()) {
            return Err(DbError::Invalid(format!(
                "unknown kind '{kind}': it must be one of {}",
                KINDS.join(", ")
            )));
        }
        if new.title.trim().is_empty() {
            return Err(DbError::Invalid("title must not be empty".into()));
        }
        if new.project.trim().is_empty() {
            return Err(DbError::Invalid("project must not be empty".into()));
        }
        let tags = normalize_tags(new.tags.as_deref().unwrap_or(&[]))?;
        if tags.len() > MAX_TAGS_PER_ITEM {
            return Err(too_many_tags(tags.len()));
        }
        let container = is_container(&kind);
        let dep_nums = parse_dep_ids(new.depends_on.as_deref().unwrap_or(&[]))?;
        if container && !dep_nums.is_empty() {
            return Err(DbError::Invalid(format!(
                "{} cannot have dependencies",
                with_article(&kind)
            )));
        }
        let issue: Option<String> = new.issue.as_deref().map(|raw| crate::issue::validate(raw).map_err(DbError::Invalid)).transpose()?;
        let priority = new.priority.unwrap_or(0);
        let reviewer_role: Option<String> = new
            .reviewer_role
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .map(String::from);
        if container {
            if reviewer_role.is_some() || new.reviewer_agent.is_some() {
                return Err(DbError::Invalid(format!(
                    "{} cannot have a reviewer role",
                    with_article(&kind)
                )));
            }
            if new.found_in.is_some() {
                return Err(DbError::Invalid(format!(
                    "{} cannot have a found-in reference",
                    with_article(&kind)
                )));
            }
        }
        if new.reviewer_agent.is_some() && reviewer_role.is_none() {
            return Err(DbError::Invalid(
                "a reviewer agent needs a reviewer role".to_string(),
            ));
        }
        if container {
            if new.agent.is_some() {
                return Err(DbError::Invalid(format!(
                    "{} cannot be pinned to an agent",
                    with_article(&kind)
                )));
            }
            if priority != 0 {
                return Err(DbError::Invalid(format!(
                    "{} cannot have a priority",
                    with_article(&kind)
                )));
            }
        }
        let assignee_role = if container {
            if new.points.is_some() {
                return Err(DbError::Invalid(format!(
                    "{} cannot have points: its points roll up from its children",
                    with_article(&kind)
                )));
            }
            String::new() // a role given for a container is ignored
        } else {
            if new.assignee_role.trim().is_empty() {
                return Err(DbError::Invalid(
                    "assignee role must not be empty (it is required for task and bug)".into(),
                ));
            }
            new.assignee_role.clone()
        };

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut parent_has_owner = false;
        let parent_num: Option<i64> = match new.parent.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
            None => None,
            Some(pid) => {
                let num = parse_num(pid).ok_or_else(|| {
                    DbError::Invalid(format!(
                        "parent '{pid}' is not an item id (expected the form T-<number>)"
                    ))
                })?;
                let parent = match load_task(&tx, pid) {
                    Ok(p) => p,
                    Err(DbError::NotFound(_)) => {
                        return Err(DbError::Invalid(format!("parent {pid} does not exist")))
                    }
                    Err(e) => return Err(e),
                };
                if parent.cancelled_at.is_some() {
                    return Err(DbError::Conflict(format!(
                        "{pid} is cancelled; nothing can be added under it (create the item under another parent)"
                    )));
                }
                if parent.project != new.project {
                    return Err(DbError::Invalid(format!(
                        "parent {pid} belongs to project '{}', not '{}'",
                        parent.project, new.project
                    )));
                }
                // `owner_role` is the parent's effective owner, its own or inherited
                parent_has_owner = parent.owner_role.is_some();
                match parent_kind_for(&kind) {
                    None => {
                        return Err(DbError::Invalid(format!(
                            "{} cannot have a parent",
                            with_article(&kind)
                        )))
                    }
                    Some(want) if want != parent.kind => {
                        return Err(DbError::Invalid(format!(
                            "{} must be under {}, but {pid} is {}",
                            with_article(&kind),
                            with_article(want),
                            with_article(&parent.kind)
                        )))
                    }
                    Some(_) => {}
                }
                Some(num)
            }
        };

        if let Some(agent) = new.agent.as_deref() {
            check_agent(&tx, agent, &new.project, &assignee_role)?;
        }
        for dep in &dep_nums {
            check_dep_target(&tx, *dep, &new.project)?;
        }
        if let (Some(agent), Some(role)) = (new.reviewer_agent.as_deref(), reviewer_role.as_deref()) {
            check_reviewer_agent(&tx, agent, &new.project, role)?;
        }
        let found_in: Option<i64> = match new.found_in.as_deref() {
            Some(raw) => Some(check_found_in(&tx, raw, &new.project)?),
            None => None,
        };
        // The owner: the one given; else nothing is stored when the parent has one (it is
        // inherited at read time); else the role of the creating session; else refused.
        let given_owner = normalize_owner(new.owner_role.as_deref())?;
        let creator = match new.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            Some(name) => Some(session_by_name(&tx, name)?),
            None => None,
        };
        let created_by = creator.as_ref().map(|s| s.name.clone());
        let agent_id = new.agent.as_deref().map(|n| session_id_for_name(&tx, n)).transpose()?.flatten();
        let reviewer_agent_id = new.reviewer_agent.as_deref().map(|n| session_id_for_name(&tx, n)).transpose()?.flatten();
        let created_by_id = creator.as_ref().map(|s| s.id.clone());
        // a new item waits in backlog, unless it is created ready (then it is todo at once)
        let status = if new.ready { "todo" } else { "backlog" };
        let owner_role: Option<String> = match (given_owner, parent_has_owner, &creator) {
            (Some(role), _, _) => Some(role),
            (None, true, _) => None,
            (None, false, Some(session)) => Some(session.role.clone()),
            (None, false, None) => {
                return Err(DbError::Invalid(format!(
                    "no owner role for the new {kind}: give --owner-role <role>, or --name <your session> \
                     to take the owner from its role (no parent has an owner to inherit)"
                )))
            }
        };
        tx.execute(
            &format!(
                "INSERT INTO tasks (project, title, description, acceptance, assignee_role, \
                 points, status, created_at, updated_at, kind, parent_num, agent, priority, \
                 reviewer_role, reviewer_agent, found_in, issue, owner_role, created_by, agent_id, reviewer_agent_id, created_by_id) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?17, {NOW}, {NOW}, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?18, ?19, ?20)"
            ),
            params![
                new.project,
                new.title,
                new.description,
                new.acceptance,
                assignee_role,
                new.points,
                kind,
                parent_num,
                new.agent,
                priority,
                reviewer_role,
                new.reviewer_agent,
                found_in,
                issue,
                owner_role,
                created_by,
                status,
                agent_id,
                reviewer_agent_id,
                created_by_id,
            ],
        )?;
        let num = tx.last_insert_rowid();
        add_event(&tx, num, "created", None, None)?;
        if !container {
            // a task or bug always has a reviewer role: the one given, else the owner role (the owner
            // may be inherited, so it is worked out with the ancestors)
            let owner = inherited_owner(&owner_chain(&tx)?, num).0;
            let (role, defaulted) = reviewer_for_new(reviewer_role.as_deref(), owner.as_deref());
            tx.execute(
                "UPDATE tasks SET reviewer_role = ?1, reviewer_required = 1, reviewer_defaulted = ?2 WHERE num = ?3",
                params![role, defaulted, num],
            )?;
        }
        if let Some(url) = issue.as_deref() {
            add_event(&tx, num, "issue", None, Some(&format!("none -> {url}")))?;
        }
        if let Some(agent) = new.agent.as_deref() {
            add_event(&tx, num, "pinned", None, Some(agent))?;
        }
        if priority != 0 {
            add_event(&tx, num, "priority", None, Some(&priority.to_string()))?;
        }
        for dep in &dep_nums {
            tx.execute(
                "INSERT INTO task_deps (task_num, depends_on_num) VALUES (?1, ?2)",
                params![num, dep],
            )?;
            add_event(&tx, num, "depends", None, Some(&format!("T-{dep}")))?;
        }
        for tag in &tags {
            tx.execute(
                "INSERT INTO task_tags (task_num, tag) VALUES (?1, ?2)",
                params![num, tag],
            )?;
            add_event(&tx, num, "tagged", None, Some(tag))?;
        }
        let task = load_task(&tx, &format!("T-{num}"))?;
        tx.commit()?;
        self.decorate(task)
    }

    /// Set, change or (with `None`) clear the issue of an item, in any status: a link to the problem
    /// it tracks in an outside system. The link is checked (see `issue::validate`) and stored as
    /// given, trimmed. A real change is a history event (`issue`) with the old and the new value;
    /// the same value again changes nothing. Nothing else about the item is touched.
    pub fn set_issue(&mut self, id: &str, issue: Option<&str>) -> Result<Task> {
        let new: Option<String> = issue.map(|raw| crate::issue::validate(raw).map_err(DbError::Invalid)).transpose()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = load_task(&tx, id)?;
        if task.issue == new {
            return Ok(task);
        }
        let num = parse_num(id).expect("validated by load_task");
        tx.execute(
            &format!("UPDATE tasks SET issue = ?1, updated_at = {NOW} WHERE num = ?2"),
            params![new, num],
        )?;
        add_event(
            &tx,
            num,
            "issue",
            None,
            Some(&format!("{} -> {}", task.issue.as_deref().unwrap_or("none"), new.as_deref().unwrap_or("none"))),
        )?;
        let task = load_task(&tx, id)?;
        tx.commit()?;
        self.decorate(task)
    }

    /// Edit an item of any kind in any status: title, description, acceptance criteria, points, role,
    /// reviewer role, priority, kind (task <-> bug only) and place in the hierarchy. Tags,
    /// dependencies, pins and the issue link have their own calls. The checks are those of
    /// `create_task` (a container takes no role, points, priority or reviewer role; the parent kind
    /// rules; nothing under a cancelled parent) plus: the role of an item that is in progress or in
    /// review cannot change, and nothing can become its own ancestor. Nothing is applied unless
    /// everything passes.
    ///
    /// One call is one `edited` event whose text is a JSON object with the old and the new value of
    /// each changed field, so no earlier version is ever lost; an edit that changes nothing writes
    /// no event. `edit.name` is who edits (a registered session; none is the person). The session
    /// that works on the item (the holder, the reviewer, or the session an unheld item is pinned to)
    /// gets a note through the notes of `send_note`, unless it is the editor.
    pub fn edit_task(&mut self, id: &str, edit: &EditTask) -> Result<Edited> {
        if edit.parent.as_deref().map(str::trim).is_some_and(|p| !p.is_empty()) && edit.no_parent {
            return Err(DbError::Invalid("give either a parent or no_parent, not both".into()));
        }
        let now = self.now()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = load_task(&tx, id)?;
        let num = parse_num(id).expect("validated by load_task");
        let given_parent = edit.parent.as_deref().map(str::trim).filter(|p| !p.is_empty());
        if edit.title.is_none()
            && edit.description.is_none()
            && edit.acceptance.is_none()
            && edit.points.is_none()
            && edit.assignee_role.is_none()
            && edit.reviewer_role.is_none()
            && edit.owner_role.is_none()
            && edit.priority.is_none()
            && edit.kind.is_none()
            && given_parent.is_none()
            && !edit.no_parent
        {
            return Err(DbError::Invalid(
                "nothing to change: give at least one of title, description, acceptance, points, role, \
                 reviewer role, owner role, priority, kind, parent"
                    .into(),
            ));
        }
        let editor = edit.name.as_deref();
        if let Some(name) = editor {
            session_by_name(&tx, name)?; // NotFound for a name nobody registered
        }
        let article = with_article(&task.kind);
        let container = is_container(&task.kind);
        // (field, column, old, new), in the order of the history
        let mut changes: Vec<(&'static str, &'static str, serde_json::Value, serde_json::Value)> = Vec::new();
        let text_change = |field: &'static str, old: &str, new: &str| {
            (field, field, serde_json::json!(old), serde_json::json!(new))
        };

        if let Some(t) = edit.title.as_deref() {
            if t.trim().is_empty() {
                return Err(DbError::Invalid("title must not be empty".into()));
            }
            if t != task.title {
                changes.push(text_change("title", &task.title, t));
            }
        }
        if let Some(d) = edit.description.as_deref() {
            if d != task.description {
                changes.push(text_change("description", &task.description, d));
            }
        }
        if let Some(a) = edit.acceptance.as_deref() {
            if a != task.acceptance {
                changes.push(text_change("acceptance", &task.acceptance, a));
            }
        }
        if let Some(p) = edit.points {
            if container {
                return Err(DbError::Invalid(format!(
                    "{article} cannot have points: its points roll up from its children"
                )));
            }
            if !p.is_finite() || p < 0.0 {
                return Err(DbError::Invalid("points must be a number of 0 or more".into()));
            }
            if task.points != Some(p) {
                changes.push(("points", "points", serde_json::json!(task.points), serde_json::json!(p)));
            }
        }
        if let Some(raw) = edit.assignee_role.as_deref() {
            if container {
                return Err(DbError::Invalid(format!(
                    "{article} has no role: only a task and a bug are done by a role"
                )));
            }
            let role = raw.trim();
            if role.is_empty() {
                return Err(DbError::Invalid("role must not be empty (it is required for task and bug)".into()));
            }
            if role != task.assignee_role {
                if matches!(task.status.as_str(), "in_progress" | "in_review" | "reviewing") {
                    let what = if task.status == "in_progress" { "in progress" } else { "in review" };
                    return Err(DbError::Conflict(format!(
                        "{id} is {what}: its role cannot be changed (release or cancel it first)"
                    )));
                }
                if let Some(agent) = task.agent.as_deref() {
                    check_agent(&tx, agent, &task.project, role)?;
                }
                changes.push(("role", "assignee_role", serde_json::json!(task.assignee_role), serde_json::json!(role)));
            }
        }
        if let Some(raw) = edit.reviewer_role.as_deref() {
            if container {
                return Err(DbError::Invalid(format!("{article} cannot have a reviewer role")));
            }
            let role = raw.trim();
            if role.is_empty() {
                return Err(DbError::Invalid("reviewer role must not be empty".into()));
            }
            if task.reviewer_role.as_deref() != Some(role) {
                if let Some(agent) = task.reviewer_agent.as_deref() {
                    check_reviewer_agent(&tx, agent, &task.project, role)?;
                }
                changes.push((
                    "reviewer_role",
                    "reviewer_role",
                    serde_json::json!(task.reviewer_role),
                    serde_json::json!(role),
                ));
            }
        }
        if let Some(role) = normalize_owner(edit.owner_role.as_deref())? {
            // compared with the item's own owner: setting the inherited value still stores it
            let own: Option<String> = tx.query_row(
                "SELECT owner_role FROM tasks WHERE num = ?1",
                params![num],
                |r| r.get(0),
            )?;
            if own.as_deref() != Some(role.as_str()) {
                changes.push((
                    "owner_role",
                    "owner_role",
                    serde_json::json!(own),
                    serde_json::json!(role),
                ));
            }
        }
        if let Some(p) = edit.priority {
            if container {
                return Err(DbError::Invalid(format!("{article} cannot have a priority")));
            }
            if p != task.priority {
                changes.push(("priority", "priority", serde_json::json!(task.priority), serde_json::json!(p)));
            }
        }
        let mut kind = task.kind.clone();
        if let Some(raw) = edit.kind.as_deref() {
            let k = raw.trim();
            if container {
                return Err(DbError::Invalid(format!(
                    "{article} cannot change its kind: only a task and a bug switch to each other (task <-> bug)"
                )));
            }
            if k != "task" && k != "bug" {
                return Err(DbError::Invalid(format!(
                    "kind '{k}': a work item can only be switched between task and bug"
                )));
            }
            if k != task.kind {
                kind = k.to_string();
                changes.push(("kind", "kind", serde_json::json!(task.kind), serde_json::json!(k)));
            }
        }
        if given_parent.is_some() || edit.no_parent {
            let new_parent: Option<i64> = match given_parent {
                None => None,
                Some(pid) => {
                    let pnum = parse_num(pid).ok_or_else(|| {
                        DbError::Invalid(format!("parent '{pid}' is not an item id (expected the form T-<number>)"))
                    })?;
                    if pnum == num {
                        return Err(DbError::Invalid(format!(
                            "{id} cannot be moved under itself: an item cannot become its own ancestor"
                        )));
                    }
                    let parent = match load_task(&tx, pid) {
                        Ok(p) => p,
                        Err(DbError::NotFound(_)) => {
                            return Err(DbError::Invalid(format!("parent {pid} does not exist")))
                        }
                        Err(e) => return Err(e),
                    };
                    // nothing becomes its own ancestor: the new parent must not be below the item
                    let mut up = parent.parent.as_deref().and_then(parse_num);
                    while let Some(n) = up {
                        if n == num {
                            return Err(DbError::Invalid(format!(
                                "{id} cannot be moved under {pid}: {pid} is below {id}, and an item cannot become its own ancestor"
                            )));
                        }
                        up = tx
                            .query_row("SELECT parent_num FROM tasks WHERE num = ?1", params![n], |r| r.get::<_, Option<i64>>(0))
                            .optional()?
                            .flatten();
                    }
                    if parent.cancelled_at.is_some() || parent.status == "cancelled" {
                        return Err(DbError::Conflict(format!(
                            "{pid} is cancelled; nothing can be moved under it (pick another parent)"
                        )));
                    }
                    if parent.project != task.project {
                        return Err(DbError::Invalid(format!(
                            "parent {pid} belongs to project '{}', not '{}'",
                            parent.project, task.project
                        )));
                    }
                    match parent_kind_for(&kind) {
                        None => {
                            return Err(DbError::Invalid(format!(
                                "{} cannot have a parent",
                                with_article(&kind)
                            )))
                        }
                        Some(want) if want != parent.kind => {
                            return Err(DbError::Invalid(format!(
                                "{} must be under {}, but {pid} is {}",
                                with_article(&kind),
                                with_article(want),
                                with_article(&parent.kind)
                            )))
                        }
                        Some(_) => {}
                    }
                    Some(pnum)
                }
            };
            let old_parent = task.parent.as_deref().and_then(parse_num);
            if new_parent != old_parent {
                changes.push((
                    "parent",
                    "parent_num",
                    serde_json::json!(task.parent),
                    serde_json::json!(new_parent.map(|n| format!("T-{n}"))),
                ));
            }
        }

        if changes.is_empty() {
            return Ok(Edited { task, changed: Vec::new(), told: None });
        }
        for (field, column, _, new) in &changes {
            let sql = format!("UPDATE tasks SET {column} = ?1 WHERE num = ?2");
            match (*field, new) {
                ("parent", v) => {
                    let n = v.as_str().and_then(parse_num);
                    tx.execute(&sql, params![n, num])?;
                }
                (_, serde_json::Value::String(s)) => {
                    tx.execute(&sql, params![s, num])?;
                }
                (_, serde_json::Value::Number(n)) if *field == "priority" => {
                    tx.execute(&sql, params![n.as_i64(), num])?;
                }
                (_, serde_json::Value::Number(n)) => {
                    tx.execute(&sql, params![n.as_f64(), num])?;
                }
                (_, other) => unreachable!("an edit never sets {field} to {other}"),
            }
        }
        tx.execute(&format!("UPDATE tasks SET updated_at = {NOW} WHERE num = ?1"), params![num])?;
        let mut record = serde_json::Map::new();
        let mut changed: Vec<String> = Vec::new();
        for (field, _, old, new) in &changes {
            record.insert((*field).to_string(), serde_json::json!({ "old": old, "new": new }));
            changed.push((*field).to_string());
        }
        add_event(&tx, num, "edited", editor, Some(&serde_json::Value::Object(record).to_string()))?;

        // tell the session that works on the item (or the one it is pinned to), unless it is the editor
        let to = if container {
            None
        } else {
            match task.status.as_str() {
                "done" | "cancelled" => None,
                "in_progress" => task.holder.clone(),
                "reviewing" => task.reviewer.clone(),
                "in_review" => task.reviewer_agent.clone(),
                _ => task.agent.clone(), // todo, blocked
            }
        };
        let mut told = None;
        if let Some(to) = to.filter(|to| Some(to.as_str()) != editor) {
            let who = editor.unwrap_or("the person");
            let mut text = format!("{id} was edited by {who}: {}", changed.join(", "));
            if let Some(a) = changes.iter().find(|c| c.0 == "acceptance") {
                text.push_str("\n\nNew acceptance criteria:\n\n");
                text.push_str(a.3.as_str().unwrap_or_default());
            }
            text.push_str(&format!("\n\nRead the item again with: drtasks show {id}"));
            add_event(&tx, num, "note", editor, Some(&text))?;
            let note_id = tx.last_insert_rowid();
            let to_id = match task.status.as_str() {
                "in_progress" => task.holder_id.as_deref(),
                "reviewing" => task.reviewer_id.as_deref(),
                "in_review" => task.reviewer_agent_id.as_deref(),
                _ => task.agent_id.as_deref(),
            };
            tx.execute(
                "INSERT INTO task_notes (event_id, task_num, recipient, recipient_id) VALUES (?1, ?2, ?3, ?4)",
                params![note_id, num, to, to_id],
            )?;
            told = Some(Told { to, to_id: to_id.map(str::to_string), note_id });
        }
        if let Some(name) = editor {
            touch(&tx, name)?;
            touch_agent(&tx, name, &now)?;
        }
        let task = load_task(&tx, id)?;
        tx.commit()?;
        let task = self.decorate(task)?;
        Ok(Edited { task, changed, told })
    }

    /// Add and remove dependencies of a work item that is still `todo` or `blocked`.
    /// Dependencies are task or bug items of the same project; an item cannot depend on itself
    /// or close a cycle (the message names it). Only real changes are recorded (`depends` /
    /// `undepends` with the dependency id as text) and a request that changes nothing succeeds.
    /// A held, reviewed or finished item is a `Conflict`.
    pub fn update_deps(&mut self, id: &str, add: &[String], remove: &[String]) -> Result<Task> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = load_task(&tx, id)?;
        let num = parse_num(id).expect("validated by load_task");
        if is_container(&task.kind) {
            return Err(DbError::Invalid(format!(
                "{} cannot have dependencies",
                with_article(&task.kind)
            )));
        }
        let add = parse_dep_ids(add)?;
        let remove = parse_dep_ids(remove)?;
        if let Some(both) = add.intersection(&remove).next() {
            return Err(DbError::Invalid(format!(
                "T-{both} is both added and removed in one call"
            )));
        }
        for dep in &add {
            check_dep_target(&tx, *dep, &task.project)?;
        }
        let current: BTreeSet<i64> = deps_of(&tx, num)?.into_iter().map(|(n, _)| n).collect();
        let to_add: Vec<i64> = add.iter().copied().filter(|d| !current.contains(d)).collect();
        let to_remove: Vec<i64> = remove.iter().copied().filter(|d| current.contains(d)).collect();
        if to_add.is_empty() && to_remove.is_empty() {
            return Ok(task);
        }
        if task.status != "todo" && task.status != "blocked" {
            return Err(DbError::Conflict(match &task.holder {
                Some(holder) => format!(
                    "{id} is held by {holder}; dependencies can only be changed while it is todo or blocked"
                ),
                None => format!(
                    "{id} is {}; dependencies can only be changed while it is todo or blocked",
                    task.status
                ),
            }));
        }
        // removals first, then the additions one by one, each checked against the graph so far
        for dep in &to_remove {
            tx.execute(
                "DELETE FROM task_deps WHERE task_num = ?1 AND depends_on_num = ?2",
                params![num, dep],
            )?;
            add_event(&tx, num, "undepends", None, Some(&format!("T-{dep}")))?;
        }
        for dep in &to_add {
            check_no_cycle(&tx, num, *dep)?;
            tx.execute(
                "INSERT INTO task_deps (task_num, depends_on_num) VALUES (?1, ?2)",
                params![num, dep],
            )?;
            add_event(&tx, num, "depends", None, Some(&format!("T-{dep}")))?;
        }
        tx.execute(
            &format!("UPDATE tasks SET updated_at = {NOW} WHERE num = ?1"),
            params![num],
        )?;
        let task = load_task(&tx, id)?;
        tx.commit()?;
        self.decorate(task)
    }

    /// Change the routing of a task or bug that is still `todo`: pin it to one session
    /// (`agent`: `None` leaves it, `Some(None)` clears the pin, `Some(Some(name))` sets it) and/or
    /// set its `priority`. Records `pinned`, `unpinned` and `priority` events for real changes; a
    /// request that changes nothing succeeds and changes nothing. A held, reviewed or finished
    /// task is a `Conflict`. Containers have no routing.
    pub fn assign(
        &mut self,
        id: &str,
        agent: Option<Option<&str>>,
        priority: Option<i64>,
    ) -> Result<Task> {
        self.assign_with(
            id,
            &AssignChange {
                agent: agent.map(|a| a.map(String::from)),
                priority,
                ..Default::default()
            },
        )
    }

    /// `assign` plus the review routing: the reviewer role and the reviewer pin. Clearing the
    /// reviewer role clears the reviewer pin too; a pin needs a role. Records `reviewer_role` and
    /// `reviewer_agent` events (the new value, or `none`) for real changes.
    pub fn assign_with(&mut self, id: &str, change: &AssignChange) -> Result<Task> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = load_task(&tx, id)?;
        let num = parse_num(id).expect("validated by load_task");
        if task.status == "cancelled" {
            return Err(wrong_state(&task, "change its routing"));
        }
        if is_container(&task.kind) {
            if matches!(change.agent, Some(Some(_))) {
                return Err(DbError::Invalid(format!(
                    "{} cannot be pinned to an agent",
                    with_article(&task.kind)
                )));
            }
            if matches!(change.priority, Some(p) if p != 0) {
                return Err(DbError::Invalid(format!(
                    "{} cannot have a priority",
                    with_article(&task.kind)
                )));
            }
            if matches!(change.reviewer_role, Some(Some(_))) || matches!(change.reviewer_agent, Some(Some(_))) {
                return Err(DbError::Invalid(format!(
                    "{} cannot have a reviewer role",
                    with_article(&task.kind)
                )));
            }
            drop(tx);
            return self.decorate(task);
        }
        let new_agent: Option<String> = match &change.agent {
            None => task.agent.clone(),
            Some(a) => a.clone(),
        };
        let new_priority = change.priority.unwrap_or(task.priority);
        let new_reviewer_role: Option<String> = match &change.reviewer_role {
            None => task.reviewer_role.clone(),
            Some(None) if task.reviewer_role.is_some() && required_reviewer(&tx, num)? => {
                return Err(DbError::Invalid(format!(
                    "{id} needs a reviewer role: a new task or bug always has one (the owner role by default); \
                     give another one with --reviewer-role <role>"
                )))
            }
            Some(None) => None,
            Some(Some(r)) => {
                let r = r.trim();
                if r.is_empty() {
                    return Err(DbError::Invalid("the reviewer role must not be empty".into()));
                }
                Some(r.to_string())
            }
        };
        if new_reviewer_role.is_none() && matches!(change.reviewer_agent, Some(Some(_))) {
            return Err(DbError::Invalid("a reviewer agent needs a reviewer role".to_string()));
        }
        // clearing the role clears the pin that went with it
        let new_reviewer_agent: Option<String> = if new_reviewer_role.is_none() {
            None
        } else {
            match &change.reviewer_agent {
                None => task.reviewer_agent.clone(),
                Some(a) => a.clone(),
            }
        };
        let agent_changed = new_agent != task.agent;
        let priority_changed = new_priority != task.priority;
        let role_changed = new_reviewer_role != task.reviewer_role;
        let ragent_changed = new_reviewer_agent != task.reviewer_agent;
        if !agent_changed && !priority_changed && !role_changed && !ragent_changed {
            drop(tx);
            return self.decorate(task);
        }
        if agent_changed {
            if let Some(name) = new_agent.as_deref() {
                check_agent(&tx, name, &task.project, &task.assignee_role)?;
            }
        }
        if ragent_changed || role_changed {
            if let (Some(name), Some(role)) = (new_reviewer_agent.as_deref(), new_reviewer_role.as_deref()) {
                check_reviewer_agent(&tx, name, &task.project, role)?;
            }
        }
        if let Some(by) = change.by.as_deref() {
            // an owner-role session reassigns a review that waits, and only that
            let session = session_by_name(&tx, by)?;
            if task.owner_role.is_none() || task.owner_role.as_deref() != Some(session.role.as_str()) || session.project != task.project {
                return Err(DbError::Conflict(format!(
                    "{by} is not the owner role ({}) of {id}: only the owner role reassigns its review (or the person, without --name)",
                    task.owner_role.as_deref().unwrap_or("none")
                )));
            }
            if agent_changed || priority_changed {
                return Err(DbError::Conflict(format!(
                    "{by} can reassign the review of {id} only: the pin and the priority are the person's to set"
                )));
            }
            if task.status != "in_review" {
                return Err(DbError::Conflict(format!(
                    "{id} is {}; a session can reassign only a review that waits (in review and not held)",
                    task.status
                )));
            }
        }
        // a review that waits (in review, nobody holds it) can be given to another reviewer, by the
        // owner role or the person; the pin and the priority change only while it is todo
        let review_waits = task.status == "in_review" && !agent_changed && !priority_changed;
        if task.status != "todo" && task.status != "blocked" && task.status != "backlog" && !review_waits {
            return Err(match &task.holder {
                Some(holder) => DbError::Conflict(format!(
                    "{id} is held by {holder}; the holder must release it first"
                )),
                None => DbError::Conflict(format!(
                    "{id} is {}; its routing can only be changed while it is todo",
                    task.status
                )),
            });
        }
        let new_agent_id = new_agent.as_deref().map(|n| session_id_for_name(&tx, n)).transpose()?.flatten();
        let new_reviewer_agent_id = new_reviewer_agent.as_deref().map(|n| session_id_for_name(&tx, n)).transpose()?.flatten();
        tx.execute(
            &format!(
                "UPDATE tasks SET agent = ?1, agent_id = ?6, priority = ?2, reviewer_role = ?3, \
                 reviewer_agent = ?4, reviewer_agent_id = ?7, updated_at = {NOW} WHERE num = ?5"
            ),
            params![new_agent, new_priority, new_reviewer_role, new_reviewer_agent, num, new_agent_id, new_reviewer_agent_id],
        )?;
        if agent_changed || ragent_changed {
            drop_notes(&tx, num)?; // a note was for the session it was pinned to
        }
        if agent_changed {
            match new_agent.as_deref() {
                Some(name) => add_event(&tx, num, "pinned", None, Some(name))?,
                // the text of `unpinned` is the agent that was released
                None => add_event(&tx, num, "unpinned", None, task.agent.as_deref())?,
            }
        }
        if priority_changed {
            add_event(&tx, num, "priority", None, Some(&new_priority.to_string()))?;
        }
        if role_changed {
            add_event(&tx, num, "reviewer_role", change.by.as_deref(), Some(new_reviewer_role.as_deref().unwrap_or("none")))?;
        }
        if ragent_changed {
            add_event(&tx, num, "reviewer_agent", change.by.as_deref(), Some(new_reviewer_agent.as_deref().unwrap_or("none")))?;
        }
        let task = load_task(&tx, id)?;
        tx.commit()?;
        self.decorate(task)
    }

    /// Add and remove tags on an item in one step. Tags are normalised; a tag in both lists, an
    /// invalid tag, or a result of more than 20 tags rejects the whole call and changes nothing.
    /// Only real changes are recorded in the history (`tagged` / `untagged` with the tag as text).
    pub fn update_tags(&mut self, id: &str, add: &[String], remove: &[String]) -> Result<Task> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        load_task(&tx, id)?; // NotFound for an unknown id
        let num = parse_num(id).expect("validated by load_task");
        let add = normalize_tags(add)?;
        let remove = normalize_tags(remove)?;
        if let Some(both) = add.intersection(&remove).next() {
            return Err(DbError::Invalid(format!(
                "tag '{both}' is both added and removed in one call"
            )));
        }
        let current: BTreeSet<String> = tags_of(&tx, num)?.into_iter().collect();
        let to_add: Vec<&String> = add.iter().filter(|t| !current.contains(*t)).collect();
        let to_remove: Vec<&String> = remove.iter().filter(|t| current.contains(*t)).collect();
        let result = current.len() + to_add.len() - to_remove.len();
        if result > MAX_TAGS_PER_ITEM {
            return Err(too_many_tags(result));
        }
        for tag in &to_add {
            tx.execute(
                "INSERT INTO task_tags (task_num, tag) VALUES (?1, ?2)",
                params![num, tag],
            )?;
            add_event(&tx, num, "tagged", None, Some(tag))?;
        }
        for tag in &to_remove {
            tx.execute(
                "DELETE FROM task_tags WHERE task_num = ?1 AND tag = ?2",
                params![num, tag],
            )?;
            add_event(&tx, num, "untagged", None, Some(tag))?;
        }
        if !to_add.is_empty() || !to_remove.is_empty() {
            tx.execute(
                &format!("UPDATE tasks SET updated_at = {NOW} WHERE num = ?1"),
                params![num],
            )?;
        }
        let task = load_task(&tx, id)?;
        tx.commit()?;
        self.decorate(task)
    }

    /// Every tag with the number of items that carry it, sorted by tag.
    pub fn list_tags(&self) -> Result<Vec<(String, i64)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT tag, COUNT(*) FROM task_tags GROUP BY tag ORDER BY tag")?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Hand a task to `session`. Same as `claim_for_listening` with nobody known to be listening.
    pub fn claim_for(&mut self, session: &str) -> Result<Option<Task>> {
        self.claim_for_listening(session, &HashSet::new())
    }

    /// Hand work to `session`; `listening` are the sessions that currently have a `wait` open.
    ///
    /// - the session's own `in_progress` task, or its own `reviewing` review, that the person
    ///   has not confirmed yet is returned again (re-delivery);
    /// - a session with a confirmed task or review gets `None` (that is a continuation);
    /// - otherwise a review comes first: the best `in_review` item whose reviewer role is the
    ///   session's role in its project, that the session did not implement itself and that is not
    ///   pinned to another reviewer; it becomes `reviewing` at once;
    /// - otherwise the best `todo` task or bug of the same project and role is assigned: highest
    ///   priority first, oldest first among equals. A task pinned to another session is not
    ///   eligible, nor is one with an open dependency, and a rejected item is left to its
    ///   implementer while that session is listening. A picked task is `in_progress` at once.
    ///   Containers are never handed out.
    pub fn claim_for_listening(
        &mut self,
        session: &str,
        listening: &HashSet<String>,
    ) -> Result<Option<Task>> {
        let now = self.now()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let session_id = require_session_id(&tx, session)?;
        let session_name = session_name_for_id(&tx, &session_id)?.unwrap_or_else(|| session.to_string());
        let (project, role): (String, String) = tx
            .query_row(
                "SELECT project, role FROM sessions WHERE session_id = ?1 AND retired_at IS NULL",
                params![session_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| DbError::NotFound(session.to_string()))?;
        tx.execute(
            &format!("UPDATE sessions SET last_seen = {NOW} WHERE session_id = ?1"),
            params![session_id],
        )?;
        // a session that reached its usage limit is offered nothing, not even a re-delivery
        let limited: bool = tx.query_row(
            "SELECT limited_until IS NOT NULL AND limited_until > ?2 FROM sessions WHERE session_id = ?1",
            params![session_id, now],
            |r| r.get(0),
        )?;
        if limited {
            tx.commit()?;
            return Ok(None);
        }

        let own: Option<i64> = tx
            .query_row(
                "SELECT num FROM tasks \
                 WHERE ((holder_id = ?1 AND status = 'in_progress') OR (reviewer_id = ?1 AND status = 'reviewing')) \
                   AND confirmed_at IS NULL \
                 ORDER BY num LIMIT 1",
                params![session_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(num) = own {
            let task = load_task(&tx, &format!("T-{num}"))?; // with its tags
            tx.commit()?;
            return Ok(Some(task));
        }

        let busy: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE \
                 (holder_id = ?1 AND status = 'in_progress') OR (reviewer_id = ?1 AND status = 'reviewing'))",
            params![session_id],
            |r| r.get(0),
        )?;
        if busy {
            tx.commit()?;
            return Ok(None);
        }

        // finish work in flight before starting new work: reviews first
        let review: Option<i64> = tx
            .query_row(
                "SELECT num FROM tasks \
                 WHERE status = 'in_review' AND kind IN ('task', 'bug') \
                   AND project = ?1 AND reviewer_role = ?2 \
                   AND (worker_id IS NULL OR worker_id != ?3) \
                   AND ((reviewer_agent IS NULL AND reviewer_agent_id IS NULL) OR reviewer_agent_id = ?3) \
                 ORDER BY priority DESC, num ASC LIMIT 1",
                params![project, role, session_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(num) = review {
            tx.execute(
                &format!(
                    "UPDATE tasks SET status = 'reviewing', reviewer = ?1, reviewer_id = ?4, {CLEAR_HOLD}, \
                     held_since = ?3, updated_at = {NOW} WHERE num = ?2"
                ),
                params![session_name, num, now, session_id],
            )?;
            add_event(&tx, num, "review_assigned", Some(session), None)?;
            open_segment(&tx, num, session, "review")?;
            let task = load_task(&tx, &format!("T-{num}"))?;
            tx.commit()?;
            return Ok(Some(task));
        }

        let candidates: Vec<(i64, Option<String>, bool)> = {
            let mut stmt = tx.prepare(
                "SELECT num, return_to_id, EXISTS( \
                     SELECT 1 FROM sessions previous \
                     WHERE previous.session_id = tasks.return_to_id \
                       AND previous.retired_at IS NULL \
                       AND previous.project = tasks.project \
                       AND previous.role = tasks.assignee_role \
                       AND (tasks.agent_id IS NULL OR tasks.agent_id = previous.session_id) \
                       AND (previous.limited_until IS NULL OR previous.limited_until <= ?4) \
                       AND NOT EXISTS ( \
                           SELECT 1 FROM tasks active \
                           WHERE (active.holder_id = previous.session_id AND active.status = 'in_progress') \
                              OR (active.reviewer_id = previous.session_id AND active.status = 'reviewing') \
                       ) \
                 ) FROM tasks \
                 WHERE status = 'todo' AND project = ?1 AND assignee_role = ?2 \
                   AND kind IN ('task', 'bug') AND ((agent IS NULL AND agent_id IS NULL) OR agent_id = ?3) \
                   AND NOT EXISTS (SELECT 1 FROM task_deps d \
                                   JOIN tasks dep ON dep.num = d.depends_on_num \
                                   WHERE d.task_num = tasks.num AND dep.status != 'done') \
                 ORDER BY priority DESC, num ASC",
            )?;
            let rows = stmt
                .query_map(params![project, role, session_id, now], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        // a rejected item is offered first to the session that implemented it, while that
        // session is still an eligible, idle listener for this task; an ineligible, limited
        // or busy implementer must not block an explicit pin or another worker of the role.
        let next = candidates.into_iter().find(|(_, return_to, implementer_eligible)| {
            match return_to {
                Some(implementer) => {
                    implementer == &session_id || !implementer_eligible || !listening.contains(implementer)
                }
                None => true,
            }
        });
        let Some((num, _, _)) = next else {
            tx.commit()?;
            return Ok(None);
        };
        tx.execute(
            &format!(
                "UPDATE tasks SET status = 'in_progress', holder = ?1, holder_id = ?4, worker = ?1, worker_id = ?4, \
                 return_to = NULL, return_to_id = NULL, {CLEAR_HOLD}, held_since = ?3, updated_at = {NOW} WHERE num = ?2"
            ),
            params![session_name, num, now, session_id],
        )?;
        add_event(&tx, num, "assigned", Some(session), None)?;
        open_segment(&tx, num, session, "work")?;
        let task = load_task(&tx, &format!("T-{num}"))?;
        tx.commit()?;
        Ok(Some(task))
    }

    /// The holder confirmed branch and folder with the person. The status stays `in_progress`
    /// (picking already set it); the branch, the folder and the moment of the confirmation are
    /// recorded. It is an agent response. Confirming again records the new branch and folder.
    pub fn start(&mut self, id: &str, session: &str, branch: &str, folder: &str) -> Result<Task> {
        let now = self.now()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = load_task(&tx, id)?;
        require_holder(&tx, &task, session, "start it")?;
        if task.status != "in_progress" {
            return Err(wrong_state(&task, "start it"));
        }
        let num = parse_num(id).expect("validated by load_task");
        tx.execute(
            &format!(
                "UPDATE tasks SET branch = ?1, folder = ?2, confirmed_at = ?3, received_at = COALESCE(received_at, ?3), \
                 acked_at = COALESCE(acked_at, ?3), updated_at = {NOW} WHERE num = ?4"
            ),
            params![branch, folder, now, num],
        )?;
        add_event(
            &tx,
            num,
            "started",
            Some(session),
            Some(&format!("branch {branch}, folder {folder}")),
        )?;
        touch(&tx, session)?;
        touch_agent(&tx, session, &now)?;
        let task = load_task(&tx, id)?;
        tx.commit()?;
        Ok(task)
    }

    /// Report progress on an item the session holds (implementation or review): a note in the
    /// history. It is an agent response: it answers a ping and restarts the ping clock.
    pub fn progress(&mut self, id: &str, session: &str, note: &str) -> Result<Task> {
        let note = note.trim();
        if note.is_empty() {
            return Err(DbError::Invalid("a progress note must not be empty".into()));
        }
        let now = self.now()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = load_task(&tx, id)?;
        if task.status == "cancelled" {
            return Err(cancelled_error(&task));
        }
        let session_id = require_session_id(&tx, session)?;
        let holder = match task.status.as_str() {
            "in_progress" => task.holder_id.as_deref(),
            "reviewing" => task.reviewer_id.as_deref(),
            _ => None,
        };
        if holder != Some(session_id.as_str()) {
            if let Some(e) = taken_back_error(&tx, &task, session)? {
                return Err(e);
            }
            return Err(DbError::Conflict(format!(
                "{} is not being worked on by session {session} (status {}); nothing to report progress on",
                task.id, task.status
            )));
        }
        let num = parse_num(id).expect("validated by load_task");
        add_event(&tx, num, "progress", Some(session), Some(note))?;
        // Bridge keepalive progress is a transport acknowledgement, not proof that the agent
        // read the queued delivery. Its prefix is deliberately stable and not user-authored.
        if !note.starts_with("queued in the Codex thread ") {
            tx.execute(
                "UPDATE tasks SET received_at = COALESCE(received_at, ?1), acked_at = COALESCE(acked_at, ?1) WHERE num = ?2",
                params![now, num],
            )?;
        } else {
            tx.execute(
                "UPDATE tasks SET acked_at = COALESCE(acked_at, ?1) WHERE num = ?2",
                params![now, num],
            )?;
        }
        touch(&tx, session)?;
        touch_agent(&tx, session, &now)?;
        let task = load_task(&tx, id)?;
        tx.commit()?;
        Ok(task)
    }

    /// `in_progress` → `in_review`; the holder is cleared and the feedback stored.
    pub fn complete(&mut self, id: &str, session: &str, feedback: &str) -> Result<Task> {
        self.hand_in(id, session, feedback, false)
    }

    /// `complete`, or with `blocked` a hand-in that waits for an answer: the feedback is the question. The
    /// item still goes to review (the reviewer answers with `reject`), but it is marked as blocked, its
    /// history event is `blocked`, and it is not a review round.
    pub fn complete_with(&mut self, id: &str, session: &str, feedback: &str, blocked: bool) -> Result<Task> {
        self.hand_in(id, session, feedback, blocked)
    }

    fn hand_in(&mut self, id: &str, session: &str, feedback: &str, blocked: bool) -> Result<Task> {
        let now = self.now()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = load_task(&tx, id)?;
        require_holder(&tx, &task, session, "complete it")?;
        if task.status != "in_progress" {
            return Err(wrong_state(&task, "complete it"));
        }
        let num = parse_num(id).expect("validated by load_task");
        tx.execute(
            &format!(
                "UPDATE tasks SET status = 'in_review', holder = NULL, holder_id = NULL, {CLEAR_HOLD}, blocked = ?2, \
                 updated_at = {NOW} WHERE num = ?1"
            ),
            params![num, blocked as i64],
        )?;
        add_event(&tx, num, if blocked { "blocked" } else { "completed" }, Some(session), Some(feedback))?;
        close_segments(&tx, num, Some("work"), "completed")?;
        touch(&tx, session)?;
        touch_agent(&tx, session, &now)?;
        let task = load_task(&tx, id)?;
        tx.commit()?;
        Ok(task)
    }

    /// `backlog` → `todo`: the item is released to the sessions of its role. As the owner role of the
    /// item (`session`, same project) or as the person (`None`). Only a backlog task or bug can be
    /// released; a history event `ready` records who did it.
    pub fn ready(&mut self, id: &str, session: Option<&str>) -> Result<Task> {
        let now = self.now()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = load_task(&tx, id)?;
        if is_container(&task.kind) {
            return Err(DbError::Invalid(format!(
                "{id} is {}: ready the tasks and bugs below it; {} is in backlog while all of them are",
                with_article(&task.kind),
                task.id
            )));
        }
        if task.status == "cancelled" {
            return Err(cancelled_error(&task));
        }
        if task.status != "backlog" {
            return Err(DbError::Conflict(format!(
                "{id} is {}; only an item in backlog is released with ready",
                task.status
            )));
        }
        if let Some(name) = session {
            let by = session_by_name(&tx, name)?;
            if task.owner_role.is_none() || task.owner_role.as_deref() != Some(by.role.as_str()) || by.project != task.project {
                return Err(DbError::Conflict(format!(
                    "{name} is not the owner role ({}) of {id}: only the owner role releases its backlog (or the person, without --name)",
                    task.owner_role.as_deref().unwrap_or("none")
                )));
            }
        }
        let num = parse_num(id).expect("validated by load_task");
        tx.execute(
            &format!("UPDATE tasks SET status = 'todo', updated_at = {NOW} WHERE num = ?1"),
            params![num],
        )?;
        add_event(&tx, num, "ready", session, None)?;
        if let Some(name) = session {
            touch(&tx, name)?;
            touch_agent(&tx, name, &now)?;
        }
        let task = load_task(&tx, id)?;
        tx.commit()?;
        self.decorate(task)
    }

    /// `todo` → `backlog`: return an unheld, never-started task or bug to the backlog. As the
    /// owner role of the item (`session`, same project) or as the person (`None`). The state
    /// check and update share an Immediate transaction so a concurrent pickup cannot be stolen.
    pub fn unready(&mut self, id: &str, session: Option<&str>) -> Result<Task> {
        let now = self.now()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = load_task(&tx, id)?;
        if is_container(&task.kind) {
            return Err(DbError::Invalid(format!(
                "{id} is {}: return the tasks and bugs below it to the backlog; containers follow their work items",
                with_article(&task.kind)
            )));
        }
        if task.status == "cancelled" {
            return Err(cancelled_error(&task));
        }
        if task.status == "done" {
            return Err(DbError::Conflict(format!("{id} is done and cannot be returned to the backlog")));
        }
        if task.status == "backlog" {
            return Err(DbError::Conflict(format!("{id} is already in backlog")));
        }
        if task.status == "in_progress" {
            return Err(DbError::Conflict(format!(
                "{id} is held by {}; release it before returning it to the backlog",
                task.holder.as_deref().unwrap_or("an unknown session")
            )));
        }
        if matches!(task.status.as_str(), "in_review" | "reviewing") {
            return Err(DbError::Conflict(format!(
                "{id} is {} and cannot be returned to the backlog",
                if task.status == "reviewing" { "being reviewed" } else { "in review" }
            )));
        }
        if !matches!(task.status.as_str(), "todo" | "blocked") {
            return Err(DbError::Conflict(format!(
                "{id} is {}; only an unstarted todo item can be returned to the backlog",
                task.status
            )));
        }
        let num = parse_num(id).expect("validated by load_task");
        let started: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM task_events WHERE task_num = ?1 AND kind IN ('started', 'completed', 'blocked'))",
            params![num],
            |row| row.get(0),
        )?;
        if started {
            return Err(DbError::Conflict(format!(
                "{id} was previously started and cannot be returned to the backlog"
            )));
        }
        if let Some(name) = session {
            let by = session_by_name(&tx, name)?;
            if task.owner_role.is_none() || task.owner_role.as_deref() != Some(by.role.as_str()) || by.project != task.project {
                return Err(DbError::Conflict(format!(
                    "{name} is not the owner role ({}) of {id}: only the owner role returns its todo items to backlog (or the person, without --name)",
                    task.owner_role.as_deref().unwrap_or("none")
                )));
            }
        }
        tx.execute(
            &format!("UPDATE tasks SET status = 'backlog', pin_wait_since = NULL, updated_at = {NOW} WHERE num = ?1"),
            params![num],
        )?;
        add_event(&tx, num, "unready", session, None)?;
        if let Some(name) = session {
            touch(&tx, name)?;
            touch_agent(&tx, name, &now)?;
        }
        let task = load_task(&tx, id)?;
        tx.commit()?;
        self.decorate(task)
    }

    /// Reopen a completed task or bug. The owner role in the same project (or the person)
    /// may return it to `todo` or `backlog`. The transition and event are atomic.
    pub fn reopen(&mut self, id: &str, reason: &str, to_backlog: bool, session: Option<&str>) -> Result<Reopened> {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(DbError::Invalid("a reopen reason is required: say what corrective work is needed".into()));
        }
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = load_task(&tx, id)?;
        if is_container(&task.kind) {
            return Err(DbError::Invalid(format!("{id} is a container; reopen its done tasks or bugs; containers follow their work items")));
        }
        if !matches!(task.kind.as_str(), "task" | "bug") {
            return Err(DbError::Invalid(format!("{id} is {}; only a done task or bug can be reopened", task.kind)));
        }
        if task.status == "cancelled" {
            return Err(DbError::Conflict(format!("{id} is cancelled and cancellation is final")));
        }
        if task.status != "done" {
            return Err(DbError::Conflict(format!("{id} is {}; only a done task or bug can be reopened", task.status)));
        }
        if let Some(name) = session {
            let by = session_by_name(&tx, name)?;
            if task.owner_role.as_deref() != Some(by.role.as_str()) || by.project != task.project {
                return Err(DbError::Conflict(format!(
                    "{name} is not the owner role ({}) of {id}: only the owner role reopens done items (or the person, without --name)",
                    task.owner_role.as_deref().unwrap_or("none")
                )));
            }
        }

        let num = parse_num(id).expect("validated by load_task");
        let mut stmt = tx.prepare(
            "SELECT num, status FROM tasks WHERE num IN \
             (SELECT task_num FROM task_deps WHERE depends_on_num = ?1) \
             AND status IN ('in_progress', 'in_review', 'reviewing', 'done') ORDER BY num",
        )?;
        let unchanged_dependents = stmt.query_map(params![num], |r| {
            let dependent_num: i64 = r.get(0)?;
            Ok(UnchangedDependent { id: format!("T-{dependent_num}"), status: r.get(1)? })
        })?.collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);

        let status = if to_backlog { "backlog" } else { "todo" };
        tx.execute(
            &format!("UPDATE tasks SET status = ?2, return_to = worker, return_to_id = worker_id, blocked = 0, \
                      review_branch = NULL, review_folder = NULL, {CLEAR_HOLD}, updated_at = {NOW} WHERE num = ?1"),
            params![num, status],
        )?;
        let event_text = format!("{reason}\n\n{} active dependents left unchanged.", unchanged_dependents.len());
        add_event(&tx, num, "reopened", session, Some(&event_text))?;
        tx.commit()?;
        Ok(Reopened { task: load_task(&self.conn, id)?, unchanged_dependents })
    }

    /// Set the one overall rating of a completed task or bug. As with `ready` and `unready`,
    /// the person may act without a session, otherwise the same-project owner role is required.
    pub fn rate(&mut self, id: &str, rating: i64, comment: Option<&str>, session: Option<&str>) -> Result<Task> {
        check_rating(rating)?;
        let comment = normalize_rating_comment(comment)?;
        let now = self.now()?;
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = load_task(&tx, id)?;
        if is_container(&task.kind) {
            return Err(DbError::Invalid(format!("{id} is a container; its rating is computed from rated tasks and bugs below it")));
        }
        if task.status == "cancelled" {
            return Err(DbError::Conflict(format!("{id} is cancelled and cannot be rated")));
        }
        if task.status != "done" {
            return Err(DbError::Conflict(format!("{id} is {}; only a done task or bug can be rated", task.status)));
        }
        check_rating_authority(&tx, &task, session)?;
        let num = parse_num(id).expect("validated by load_task");
        let old: Option<i64> = tx.query_row("SELECT rating FROM tasks WHERE num = ?1", params![num], |r| r.get(0))?;
        tx.execute(
            "UPDATE tasks SET rating = ?2, rating_comment = ?3, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE num = ?1",
            params![num, rating, comment],
        )?;
        let event = serde_json::json!({ "old": old, "new": rating, "by": session.unwrap_or("person") }).to_string();
        add_event(&tx, num, "rated", session, Some(&event))?;
        if let Some(name) = session {
            touch(&tx, name)?;
            touch_agent(&tx, name, &now)?;
        }
        let task = load_task(&tx, id)?;
        tx.commit()?;
        self.decorate(task)
    }

    /// Give a held task (`in_progress`, confirmed or not) back to the queue.
    pub fn release(&mut self, id: &str, session: &str) -> Result<Task> {
        let now = self.now()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = load_task(&tx, id)?;
        require_holder(&tx, &task, session, "release it")?;
        if task.status != "in_progress" {
            return Err(wrong_state(&task, "release it"));
        }
        let num = parse_num(id).expect("validated by load_task");
        tx.execute(
            &format!(
                "UPDATE tasks SET status = 'todo', holder = NULL, holder_id = NULL, {CLEAR_HOLD}, \
                 updated_at = {NOW} WHERE num = ?1"
            ),
            params![num],
        )?;
        add_event(&tx, num, "released", Some(session), None)?;
        close_segments(&tx, num, Some("work"), "released")?;
        touch(&tx, session)?;
        touch_agent(&tx, session, &now)?;
        let task = load_task(&tx, id)?;
        tx.commit()?;
        Ok(task)
    }

    /// `drtasks deregister` (T-112): the session leaves drtasks on purpose. What it holds goes back to the queue, as
    /// `release` and `release_review` put it there, its Codex thread is cleared, and the row stays, so the list
    /// shows it idle until it registers again. Calling it again is not an error: nothing is held then and nothing
    /// is cleared. An unknown session is `NotFound`.
    pub fn deregister(&mut self, name: &str, session_key: Option<&str>) -> Result<Deregistered> {
        self.check_session_key(name, session_key)?;
        let session_id = require_session_id(&self.conn, name)?;
        let (role, project, thread): (String, String, Option<String>) = self.conn.query_row(
            "SELECT role, project, codex_thread FROM sessions WHERE session_id = ?1",
            params![session_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let mut out = Deregistered { role, project, codex_thread: thread.clone(), ..Deregistered::default() };
        for task in self.held_by(name)? {
            match task.status.as_str() {
                "in_progress" => {
                    self.release(&task.id, name)?;
                    out.released.push(task.id);
                }
                "reviewing" => {
                    self.release_review(&task.id, name)?;
                    out.released_reviews.push(task.id);
                }
                _ => {}
            }
        }
        if thread.is_some() {
            self.conn.execute(
                "UPDATE sessions SET codex_thread = NULL, codex_seen_at = NULL WHERE session_id = ?1",
                params![session_id],
            )?;
        }
        Ok(out)
    }

    /// The architect's `approve` (no session): an item that is in review, with or without a
    /// reviewer role, at any stage of its review, becomes `done`.
    pub fn approve(&mut self, id: &str, comment: Option<&str>) -> Result<Task> {
        self.approve_as(id, None, comment)
    }

    /// The architect's `reject` (no session): the item goes back to `todo`.
    pub fn reject(&mut self, id: &str, comment: &str) -> Result<Task> {
        self.reject_as(id, None, comment)
    }

    /// Check who may decide a review. Without a session (the architect's override) any item that
    /// is in review is fine. With a session, only the reviewer that holds the item (it is
    /// `reviewing`) may decide; everything else is a `Conflict`.
    fn check_decider(task: &Task, session_id: Option<&str>, action: &str) -> Result<()> {
        let in_review_stage = matches!(task.status.as_str(), "in_review" | "reviewing");
        let Some(session_id) = session_id else {
            return if in_review_stage { Ok(()) } else { Err(wrong_state(task, action)) };
        };
        let id = &task.id;
        if task.reviewer_role.is_none() {
            return Err(DbError::Conflict(format!(
                "{id} has no reviewer role; the architect decides it without --name"
            )));
        }
        match (task.status.as_str(), task.reviewer_id.as_deref()) {
            ("reviewing", Some(r)) if r == session_id => Ok(()),
            ("reviewing", Some(_)) => Err(DbError::Conflict(format!(
                "{id} is under review by {}, not this session", task.reviewer.as_deref().unwrap_or("another session")
            ))),
            _ => Err(DbError::Conflict(format!(
                "{id} is {}; this session does not hold its review",
                task.status
            ))),
        }
    }

    /// `approve` as `session` (the reviewer, with `Some`) or as the architect (`None`): `done`.
    pub fn approve_as(&mut self, id: &str, session: Option<&str>, comment: Option<&str>) -> Result<Task> {
        self.approve_as_with(id, session, comment, false)
    }

    /// `approve` as `session` or the architect; with `override_review` the owner role of the item may
    /// approve a review it does not hold (see `decide_by`). The history says it was an override.
    pub fn approve_as_with(&mut self, id: &str, session: Option<&str>, comment: Option<&str>, override_review: bool) -> Result<Task> {
        self.approve_as_with_rating(id, session, comment, override_review, None, None)
    }

    /// Approve and optionally set the task's quality rating in the same transaction.
    pub fn approve_as_with_rating(
        &mut self,
        id: &str,
        session: Option<&str>,
        comment: Option<&str>,
        override_review: bool,
        rating: Option<i64>,
        rating_comment: Option<&str>,
    ) -> Result<Task> {
        let rating_comment = match rating {
            Some(value) => {
                check_rating(value)?;
                normalize_rating_comment(rating_comment)?
            }
            None if rating_comment.map(str::trim).filter(|value| !value.is_empty()).is_some() => {
                return Err(DbError::Invalid("a rating comment needs a rating".into()));
            }
            None => None,
        };
        let now = self.now()?;
        let allowed = self.review.override_allowed;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = load_task(&tx, id)?;
        let by_override = decide_by(&tx, allowed, &task, session, comment, override_review, "approve it")?;
        if rating.is_some() {
            check_rating_authority(&tx, &task, session)?;
        }
        let num = parse_num(id).expect("validated by load_task");
        tx.execute(
            &format!("UPDATE tasks SET status = 'done', blocked = 0, {CLEAR_HOLD}, updated_at = {NOW} WHERE num = ?1"),
            params![num],
        )?;
        let text = override_text(by_override, comment);
        add_event(&tx, num, "approved", session, text.as_deref())?;
        if let Some(rating) = rating {
            tx.execute(
                "UPDATE tasks SET rating = ?2, rating_comment = ?3 WHERE num = ?1",
                params![num, rating, rating_comment],
            )?;
            let event = serde_json::json!({ "old": null, "new": rating, "by": session.unwrap_or("person") }).to_string();
            add_event(&tx, num, "rated", session, Some(&event))?;
        }
        close_segments(&tx, num, Some("review"), "completed")?;
        if let Some(name) = session {
            touch(&tx, name)?;
            touch_agent(&tx, name, &now)?;
        }
        let task = load_task(&tx, id)?;
        tx.commit()?;
        Ok(task)
    }

    /// `reject` as `session` (the reviewer) or as the architect (`None`): back to `todo`, the
    /// review is over and the item is remembered as the implementer's to take back first.
    pub fn reject_as(&mut self, id: &str, session: Option<&str>, comment: &str) -> Result<Task> {
        self.reject_as_with(id, session, comment, false)
    }

    /// `reject` as `session` or the architect; with `override_review` the owner role of the item may
    /// reject a review it does not hold (see `decide_by`). The history says it was an override.
    pub fn reject_as_with(&mut self, id: &str, session: Option<&str>, comment: &str, override_review: bool) -> Result<Task> {
        let now = self.now()?;
        let allowed = self.review.override_allowed;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = load_task(&tx, id)?;
        let by_override = decide_by(&tx, allowed, &task, session, Some(comment), override_review, "reject it")?;
        let num = parse_num(id).expect("validated by load_task");
        tx.execute(
            &format!(
                "UPDATE tasks SET status = 'todo', holder = NULL, holder_id = NULL, reviewer = NULL, reviewer_id = NULL, \
                 review_branch = NULL, review_folder = NULL, return_to = worker, return_to_id = worker_id, blocked = 0, {CLEAR_HOLD}, \
                 updated_at = {NOW} WHERE num = ?1"
            ),
            params![num],
        )?;
        // an answer to a blocked hand-in is not a review round: it has its own event
        let text = override_text(by_override, Some(comment));
        let kind = if task.blocked { "answered" } else { "rejected" };
        add_event(&tx, num, kind, session, text.as_deref())?;
        close_segments(&tx, num, Some("review"), "completed")?;
        if let Some(name) = session {
            touch(&tx, name)?;
            touch_agent(&tx, name, &now)?;
        }
        let task = load_task(&tx, id)?;
        tx.commit()?;
        Ok(task)
    }

    /// The reviewer confirmed branch and folder with the person. The status stays `reviewing`
    /// (picking already set it); the review branch, folder and the moment of the confirmation are
    /// recorded. It is an agent response.
    pub fn review_start(&mut self, id: &str, session: &str, branch: &str, folder: &str) -> Result<Task> {
        let now = self.now()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = load_task(&tx, id)?;
        if task.status == "cancelled" {
            return Err(cancelled_error(&task));
        }
        let session_id = require_session_id(&tx, session)?;
        if task.reviewer_id.as_deref() != Some(session_id.as_str()) {
            if let Some(e) = taken_back_error(&tx, &task, session)? {
                return Err(e);
            }
            return Err(DbError::Conflict(format!(
                "{id} is not assigned to {session} for review"
            )));
        }
        if task.status != "reviewing" {
            return Err(wrong_state(&task, "start its review"));
        }
        let num = parse_num(id).expect("validated by load_task");
        tx.execute(
            &format!(
                "UPDATE tasks SET review_branch = ?1, review_folder = ?2, confirmed_at = ?3, received_at = COALESCE(received_at, ?3), \
                 acked_at = COALESCE(acked_at, ?3), updated_at = {NOW} WHERE num = ?4"
            ),
            params![branch, folder, now, num],
        )?;
        add_event(
            &tx,
            num,
            "review_started",
            Some(session),
            Some(&format!("branch {branch}, folder {folder}")),
        )?;
        touch(&tx, session)?;
        touch_agent(&tx, session, &now)?;
        let task = load_task(&tx, id)?;
        tx.commit()?;
        Ok(task)
    }

    /// Give a review (`reviewing`, confirmed or not) back to the queue (`in_review`) so another
    /// reviewer can take it.
    pub fn release_review(&mut self, id: &str, session: &str) -> Result<Task> {
        let now = self.now()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = load_task(&tx, id)?;
        if task.status == "cancelled" {
            return Err(cancelled_error(&task));
        }
        let session_id = require_session_id(&tx, session)?;
        if task.reviewer_id.as_deref() != Some(session_id.as_str()) || task.status != "reviewing" {
            return Err(DbError::Conflict(format!(
                "{id} is not under review by {session}; nothing to release"
            )));
        }
        let num = parse_num(id).expect("validated by load_task");
        tx.execute(
            &format!(
                "UPDATE tasks SET status = 'in_review', reviewer = NULL, reviewer_id = NULL, review_branch = NULL, \
                 review_folder = NULL, {CLEAR_HOLD}, updated_at = {NOW} WHERE num = ?1"
            ),
            params![num],
        )?;
        add_event(&tx, num, "review_released", Some(session), None)?;
        close_segments(&tx, num, Some("review"), "released")?;
        touch(&tx, session)?;
        touch_agent(&tx, session, &now)?;
        let task = load_task(&tx, id)?;
        tx.commit()?;
        Ok(task)
    }

    /// Send a note (markdown text) to the session that works on `id`: the implementer of an
    /// `in_progress` item, the reviewer of a `reviewing` one. An item nobody holds yet takes the note
    /// for the session it is pinned to (`agent`, or `reviewer_agent` while it waits for review).
    /// Refused for a container, a done or cancelled item, and an item that nobody holds and that is
    /// not pinned. The note is an event of the history (`session` = who sent it, none for the
    /// person) and is stored for the recipient until `take_notes` delivers it.
    pub fn send_note(&mut self, id: &str, sender: Option<&str>, text: &str) -> Result<NoteSent> {
        let text = text.trim();
        if text.is_empty() {
            return Err(DbError::Invalid("a note needs text".into()));
        }
        let now = self.now()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = load_task(&tx, id)?;
        if is_container(&task.kind) {
            return Err(DbError::Invalid(format!(
                "{id} is {}: containers are not worked on; send the note to a task or bug",
                with_article(&task.kind)
            )));
        }
        let (to, to_id) = match task.status.as_str() {
            "done" => {
                return Err(DbError::Conflict(format!("{id} is done; nobody works on it any more")))
            }
            "cancelled" => return Err(cancelled_error(&task)),
            "in_progress" => (task.holder.clone(), task.holder_id.clone()),
            "reviewing" => (task.reviewer.clone(), task.reviewer_id.clone()),
            "in_review" => (task.reviewer_agent.clone(), task.reviewer_agent_id.clone()),
            _ => (task.agent.clone(), task.agent_id.clone()), // todo, blocked
        };
        let Some(to) = to else {
            return Err(DbError::Conflict(format!(
                "{id} is not held by any session and is not pinned to one, so nobody can receive a note; \
                 pin it with `drtasks assign {id} --agent <session>` or wait until a session picks it up"
            )));
        };
        if let Some(name) = sender {
            session_by_name(&tx, name)?; // NotFound for a name nobody registered
        }
        let num = parse_num(id).expect("validated by load_task");
        add_event(&tx, num, "note", sender, Some(text))?;
        let note_id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO task_notes (event_id, task_num, recipient, recipient_id) VALUES (?1, ?2, ?3, ?4)",
            params![note_id, num, to, to_id],
        )?;
        if let Some(name) = sender {
            touch(&tx, name)?;
            touch_agent(&tx, name, &now)?;
        }
        let task = load_task(&tx, id)?;
        tx.commit()?;
        Ok(NoteSent { task, to, to_id, note_id })
    }

    /// Whether `session` has a note that was neither delivered nor dropped.
    pub fn has_notes(&self, session: &str) -> Result<bool> {
        let session_id = require_session_id(&self.conn, session)?;
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM task_notes \
                           WHERE recipient_id = ?1 AND delivered_at IS NULL AND dropped_at IS NULL)",
            params![session_id],
            |r| r.get(0),
        )?)
    }

    /// Hand `session` every note that is waiting for it, oldest first, and mark them delivered:
    /// a note is never handed out twice. Called by `wait` and `register`.
    pub fn take_notes(&mut self, session: &str) -> Result<Vec<PendingNote>> {
        self.take_notes_matching(session, true)
    }

    /// Digests are reminders for the owner's next wait and must not end the work hold. Other
    /// notes keep their existing hold-delivery behavior.
    pub fn take_hold_notes(&mut self, session: &str) -> Result<Vec<PendingNote>> {
        self.take_notes_matching(session, false)
    }

    fn take_notes_matching(&mut self, session: &str, include_attention_digests: bool) -> Result<Vec<PendingNote>> {
        let session_id = require_session_id(&self.conn, session)?;
        let has_notes: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM task_notes WHERE recipient_id = ?1 AND delivered_at IS NULL AND dropped_at IS NULL)",
            params![session_id], |r| r.get(0),
        )?;
        if !has_notes {
            return Ok(Vec::new());
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let digest_filter = if include_attention_digests {
            ""
        } else {
            "AND e.text NOT LIKE 'Attention digest for owner role %' \
             AND e.text NOT LIKE 'Review digest for owner role %' \
             AND e.text NOT LIKE 'T-% waits in review and %'"
        };
        let notes: Vec<PendingNote> = {
            let mut stmt = tx.prepare(&format!(
                "SELECT n.event_id, n.task_num, e.session, e.text, e.at \
                 FROM task_notes n JOIN task_events e ON e.id = n.event_id \
                 WHERE n.recipient_id = ?1 AND n.delivered_at IS NULL AND n.dropped_at IS NULL \
                 {digest_filter} ORDER BY n.event_id"
            ))?;
            let rows = stmt
                .query_map(params![session_id], |r| {
                    Ok(PendingNote {
                        id: r.get(0)?,
                        task: format!("T-{}", r.get::<_, i64>(1)?),
                        from: r.get(2)?,
                        text: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                        at: r.get(4)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        for n in &notes {
            tx.execute(
                &format!("UPDATE task_notes SET delivered_at = {NOW} WHERE event_id = ?1"),
                params![n.id],
            )?;
        }
        tx.commit()?;
        Ok(notes)
    }

    /// Whether the note with this id (see `NoteSent`) has been delivered.
    pub fn note_delivered(&self, note_id: i64) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT delivered_at IS NOT NULL FROM task_notes WHERE event_id = ?1",
            params![note_id],
            |r| r.get(0),
        )?)
    }

    /// Drop an item for good, with a reason (required). Any item that is not done (todo, blocked,
    /// in progress, stalled, in review, being reviewed) becomes `cancelled`, which is final; a
    /// done or already cancelled item is refused. A session that holds the item (or its review)
    /// loses the hold and learns it from its `hold`; the item is never handed out again. For a
    /// container (epic, feature, story) the container and every work item below it that is not
    /// done is cancelled, all with the same reason, in one transaction. `session` is who cancels:
    /// `None` is the person (like the architect's `approve`).
    pub fn cancel(&mut self, id: &str, session: Option<&str>, reason: &str) -> Result<Cancelled> {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(DbError::Invalid(
                "a cancel reason is required: say why the item is dropped".into(),
            ));
        }
        let now = self.now()?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = load_task(&tx, id)?;
        match task.status.as_str() {
            "cancelled" => return Err(DbError::Conflict(format!("{id} is already cancelled"))),
            "done" => {
                return Err(DbError::Conflict(format!("{id} is done and cannot be cancelled")))
            }
            _ => {}
        }
        let num = parse_num(id).expect("validated by load_task");
        // the item itself, then the work items below it that are not done (stored status)
        let mut targets = vec![num];
        if is_container(&task.kind) {
            let mut stmt = tx.prepare(
                "WITH RECURSIVE below(num) AS ( \
                     SELECT num FROM tasks WHERE parent_num = ?1 \
                     UNION ALL SELECT t.num FROM tasks t JOIN below b ON t.parent_num = b.num) \
                 SELECT t.num FROM tasks t JOIN below b ON b.num = t.num \
                 WHERE t.kind IN ('task', 'bug') AND t.status NOT IN ('done', 'cancelled') \
                 ORDER BY t.num",
            )?;
            let nums = stmt
                .query_map(params![num], |r| r.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            drop(stmt);
            targets.extend(nums);
        }
        for n in &targets {
            tx.execute(
                &format!(
                    "UPDATE tasks SET status = 'cancelled', holder = NULL, holder_id = NULL, reviewer = NULL, reviewer_id = NULL, \
                     review_branch = NULL, review_folder = NULL, return_to = NULL, return_to_id = NULL, {CLEAR_HOLD}, \
                     updated_at = {NOW} WHERE num = ?1"
                ),
                params![n],
            )?;
            add_event(&tx, *n, "cancelled", session, Some(reason))?;
            close_segments(&tx, *n, None, "cancelled")?;
            drop_notes(&tx, *n)?; // the holder is told by the end of its hold; what was queued is moot
        }
        if let Some(name) = session {
            touch(&tx, name)?;
            touch_agent(&tx, name, &now)?;
        }
        let task = load_task(&tx, id)?;
        tx.commit()?;
        Ok(Cancelled { task, cancelled: targets.iter().map(|n| format!("T-{n}")).collect() })
    }

    pub fn list_tasks(&self, project: Option<&str>, status: Option<&str>) -> Result<Vec<Task>> {
        self.list_tasks_filtered(project, status, None)
    }

    /// Like `list_tasks`, optionally restricted to one kind. The status filter applies to the
    /// status as returned, which for a container is the computed one.
    pub fn list_tasks_filtered(
        &self,
        project: Option<&str>,
        status: Option<&str>,
        kind: Option<&str>,
    ) -> Result<Vec<Task>> {
        self.list_tasks_with_tags(project, status, kind, &[])
    }

    /// Like `list_tasks_filtered`, and only items that carry ALL of `tags` (normalised first; an
    /// invalid tag is `Invalid`). Every returned item has its tags.
    pub fn list_tasks_with_tags(
        &self,
        project: Option<&str>,
        status: Option<&str>,
        kind: Option<&str>,
        tags: &[String],
    ) -> Result<Vec<Task>> {
        self.list_tasks_query(&TaskFilter { project, status, kind, tags, agent: None })
    }

    /// List items matching `filter`. The status filter applies to the status as returned (the
    /// computed one for containers); every returned item has its tags and rollup.
    pub fn list_tasks_query(&self, filter: &TaskFilter) -> Result<Vec<Task>> {
        let wanted = normalize_tags(filter.tags)?;
        let agent_id = filter.agent.as_deref().map(|name| session_id_for_name(&self.conn, name)).transpose()?.flatten();
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {TASK_COLS} FROM tasks \
             WHERE (?1 IS NULL OR project = ?1) AND (?2 IS NULL OR kind = ?2) \
               AND (?3 IS NULL OR agent_id = ?3) \
             ORDER BY num"
        ))?;
        let mut tasks = stmt
            .query_map(params![filter.project, filter.kind, agent_id], task_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let rollups = rollups(&self.conn)?;
        let mut tag_map = all_tags(&self.conn)?;
        let mut dep_map = all_deps(&self.conn)?;
        let mut progress_map = all_last_progress(&self.conn)?;
        let mut attachment_map = all_attachments(&self.conn)?;
        let mut cost_map = all_costs(&self.conn)?;
        let lines = timelines(&self.conn, None)?;
        let owners = owner_chain(&self.conn)?;
        for t in &mut tasks {
            let num = parse_num(&t.id).expect("ids are T-<n>");
            apply_owners(t, &owners);
            apply_rollup(t, rollups.get(&num));
            apply_timeline(t, lines.get(&num));
            t.tags = tag_map.remove(&num).unwrap_or_default();
            apply_deps(t, &dep_map.remove(&num).unwrap_or_default());
            t.last_progress = progress_map.remove(&num);
            t.attachments = attachment_map.remove(&num).unwrap_or_default();
            t.cost = cost_map.remove(&num);
        }
        self.apply_liveness(&mut tasks)?;
        if let Some(status) = filter.status {
            // the two old awaiting names mean the working states they were folded into
            let status = status_alias(status);
            tasks.retain(|t| t.status == status);
        }
        if !wanted.is_empty() {
            tasks.retain(|t| wanted.iter().all(|w| t.tags.contains(w)));
        }
        Ok(tasks)
    }

    /// Ids of the direct children of `id`, oldest first.
    pub fn children(&self, id: &str) -> Result<Vec<String>> {
        load_task(&self.conn, id)?; // NotFound for an unknown id
        let num = parse_num(id).expect("validated by load_task");
        let mut stmt = self
            .conn
            .prepare("SELECT num FROM tasks WHERE parent_num = ?1 ORDER BY num")?;
        let ids = stmt
            .query_map(params![num], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(ids.into_iter().map(|n| format!("T-{n}")).collect())
    }

    pub fn get_task(&self, id: &str) -> Result<(Task, Vec<TaskEvent>)> {
        let task = load_task(&self.conn, id)?;
        let mut one = [task];
        self.apply_liveness(&mut one)?;
        let [task] = one;
        let num = parse_num(id).expect("validated by load_task");
        let mut stmt = self.conn.prepare(
            "SELECT e.at, e.kind, e.session, e.text, n.recipient, n.delivered_at, e.session_id, n.recipient_id, \
                    CASE WHEN n.event_id IS NULL THEN NULL \
                         WHEN n.dropped_at IS NOT NULL THEN 'dropped' \
                         WHEN n.delivered_at IS NOT NULL THEN 'delivered' \
                         ELSE 'queued' END \
             FROM task_events e LEFT JOIN task_notes n ON n.event_id = e.id \
             WHERE e.task_num = ?1 ORDER BY e.id",
        )?;
        let events = stmt
            .query_map(params![num], |r| {
                Ok(TaskEvent {
                    at: r.get(0)?,
                    kind: r.get(1)?,
                    session: r.get(2)?,
                    text: r.get(3)?,
                    to: r.get(4)?,
                    delivered_at: r.get(5)?,
                    delivery: r.get(8)?,
                    session_id: r.get(6)?,
                    to_id: r.get(7)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok((task, events))
    }

    /// The bridge's lightweight per-delivery check; unlike `get_task`, this reads no event history,
    /// token rollups, children or attachments.
    pub fn task_delivery_state(&self, id: &str) -> Result<TaskDeliveryState> {
        let num = parse_num(id).ok_or_else(|| DbError::NotFound(id.to_string()))?;
        self.conn
            .query_row(
                "SELECT status, holder_id, reviewer_id, received_at FROM tasks WHERE num = ?1",
                params![num],
                |row| {
                    Ok(TaskDeliveryState {
                        status: row.get(0)?,
                        holder_id: row.get(1)?,
                        reviewer_id: row.get(2)?,
                        received_at: row.get(3)?,
                    })
                },
            )
            .optional()?
            .ok_or_else(|| DbError::NotFound(id.to_string()))
    }

    /// `-N seconds`: the window back from now in which a heartbeat keeps a Codex session reachable.
    fn codex_window(&self) -> String {
        format!("-{} seconds", self.codex.heartbeat_timeout_secs)
    }

    /// The settings of the Codex sessions (the heartbeat timeout).
    pub fn codex_settings(&self) -> CodexSettings {
        self.codex
    }

    /// A heartbeat of the host bridge for the Codex session `name`: it stays reachable until the
    /// heartbeat timeout passes without another one. A session without a Codex thread is refused.
    pub fn codex_heartbeat(&mut self, name: &str, session_key: Option<&str>) -> Result<Session> {
        self.check_session_key(name, session_key)?;
        let session_id = require_session_id(&self.conn, name)?;
        let thread: Option<String> = self.conn.query_row(
            "SELECT codex_thread FROM sessions WHERE session_id = ?1",
            params![session_id],
            |r| r.get(0),
        )?;
        if thread.is_none() {
            return Err(DbError::Invalid(format!(
                "{name} has no Codex thread: register it with --codex-thread <thread id>"
            )));
        }
        let now = self.now()?;
        self.conn.execute(
            "UPDATE sessions SET codex_seen_at = ?1 WHERE session_id = ?2",
            params![now, session_id],
        )?;
        let mut session = session_by_name(&self.conn, name)?;
        session.codex_reachable = true;
        Ok(session)
    }

    /// The last `limit` history events of the items of `project` (all projects when `None`), newest
    /// first. Read-only; the dashboard's activity list.
    pub fn recent_events(&self, project: Option<&str>, limit: i64) -> Result<Vec<RecentEvent>> {
        let mut stmt = self.conn.prepare(
            "SELECT t.num, e.at, e.kind, e.session, e.text, e.session_id FROM task_events e \
             JOIN tasks t ON t.num = e.task_num \
             WHERE (?1 IS NULL OR t.project = ?1) \
             ORDER BY e.id DESC LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![project, limit], |r| {
                Ok(RecentEvent {
                    task: format!("T-{}", r.get::<_, i64>(0)?),
                    at: r.get(1)?,
                    kind: r.get(2)?,
                    session: r.get(3)?,
                    text: r.get(4)?,
                    session_id: r.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// The sessions with their values, and whether each set value is stale (set more than
    /// `STALE_AFTER_SECS` ago).
    pub fn list_sessions(&self) -> Result<Vec<Session>> {
        let now = self.now()?;
        let window = self.codex_window();
        let stale_before = format!("-{STALE_AFTER_SECS} seconds");
        let mut stmt = self.conn.prepare(
            "SELECT name, project, role, last_seen, COALESCE(display_name, name), \
                    CASE WHEN limited_until > ?1 THEN limited_until END, codex_thread, \
                    codex_seen_at IS NOT NULL AND codex_seen_at > strftime('%Y-%m-%dT%H:%M:%fZ', ?1, ?2), \
                    model, model_updated_at, effort, effort_updated_at, \
                    model_updated_at IS NOT NULL AND model_updated_at < strftime('%Y-%m-%dT%H:%M:%fZ', ?1, ?3), \
                    effort_updated_at IS NOT NULL AND effort_updated_at < strftime('%Y-%m-%dT%H:%M:%fZ', ?1, ?3), \
                    accounts.label, accounts.provider, sessions.session_id, sessions.retired_at IS NOT NULL, sessions.derived_from \
             FROM sessions LEFT JOIN accounts ON accounts.id = sessions.account_id WHERE sessions.retired_at IS NULL ORDER BY sessions.rowid",
        )?;
        let rows = stmt.query_map(params![now, window, stale_before], session_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn session_by_name(&self, name: &str) -> Result<Session> {
        session_by_name(&self.conn, name)
    }

    pub fn session_by_id(&self, id: &str) -> Result<Session> {
        session_by_id(&self.conn, id)
    }

    /// `sessions set`: change the model and/or the effort of a session, each with the time it was set.
    /// The other value is untouched. Nothing to set is refused.
    pub fn set_values(&mut self, name: &str, model: Option<&str>, effort: Option<&str>, session_key: Option<&str>) -> Result<Session> {
        self.check_session_key(name, session_key)?;
        if model.is_none() && effort.is_none() {
            return Err(DbError::Invalid("nothing to set: give --effort <level> or --model <name>".into()));
        }
        let session_id = require_session_id(&self.conn, name)?;
        let model = model.map(|m| normalize_value("the model", m)).transpose()?;
        let effort = effort.map(|e| normalize_value("the effort", e)).transpose()?;
        let now = self.now()?;
        self.conn.execute(
            "UPDATE sessions SET \
                 model = COALESCE(?1, model), \
                 model_updated_at = CASE WHEN ?1 IS NULL THEN model_updated_at ELSE ?3 END, \
                 effort = COALESCE(?2, effort), \
                 effort_updated_at = CASE WHEN ?2 IS NULL THEN effort_updated_at ELSE ?3 END \
             WHERE session_id = ?4",
            params![model, effort, now, session_id],
        )?;
        session_by_name(&self.conn, name)
    }
}

/// An account label as the person types it: trimmed, 1 to 40 characters, no control characters.
fn normalize_label(raw: &str) -> Result<String> {
    let v = raw.trim();
    if v.is_empty() || v.chars().count() > 40 || v.chars().any(char::is_control) {
        return Err(DbError::Invalid("an account label must be 1 to 40 characters with no control characters".into()));
    }
    Ok(v.to_string())
}

/// A provider as the person types it (`anthropic`, `openai`, ...): the same rule as a label.
fn normalize_provider(raw: &str) -> Result<String> {
    normalize_label(raw).map_err(|_| DbError::Invalid("a provider must be 1 to 40 characters with no control characters".into()))
}

/// The id of the account with this label, created on first use. The provider of an account that exists is
/// not changed by a later name; a new account without one is `unknown`.
fn ensure_account(conn: &Connection, label: &str, provider: Option<&str>) -> Result<i64> {
    let provider = match provider {
        Some(p) => normalize_provider(p)?,
        None => "unknown".to_string(),
    };
    conn.execute(
        "INSERT INTO accounts (provider, label) VALUES (?1, ?2) ON CONFLICT(label) DO NOTHING",
        params![provider, label],
    )?;
    Ok(conn.query_row("SELECT id FROM accounts WHERE label = ?1", params![label], |r| r.get(0))?)
}

/// One reading of an account window, as the person or the host sends it.
#[derive(Debug, Clone, PartialEq)]
pub struct LimitInput {
    /// `5h` or `weekly`.
    pub window: String,
    /// 0 to 100.
    pub used_percent: f64,
    /// When the window resets (UTC, `2026-11-20T14:00:00.000Z` or without the milliseconds), when known.
    pub resets_at: Option<String>,
    /// Where the reading came from: `statusline`, `bridge` or `manual`.
    pub source: String,
}

/// An account and its windows, as the overview shows them. Each window is always there: a window with no
/// reading has `used_percent` null and state `unknown`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct AccountView {
    pub label: String,
    pub provider: String,
    pub sessions: i64,
    /// The percent from which a window is a warning (the same for every account).
    pub warn_percent: f64,
    pub windows: Vec<WindowView>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct WindowView {
    pub window: String,
    pub used_percent: Option<f64>,
    pub resets_at: Option<String>,
    pub updated_at: Option<String>,
    pub source: Option<String>,
    pub state: String,
    pub age_secs: Option<i64>,
}

impl Db {
    /// How old a reading of an account window may be before it is stale (`DRTASKS_ACCOUNT_STALE_SECS`).
    pub fn set_account_stale_secs(&mut self, secs: f64) {
        self.account_stale = secs;
    }

    /// The percent from which an account window is shown as a warning (`DRTASKS_QUOTA_WARN_PERCENT`).
    pub fn set_quota_warn_percent(&mut self, percent: f64) {
        self.quota_warn = percent;
    }

    /// The session registered with this Claude Code session id (`session_key`), with its account label when it
    /// has one. `None` when no session has that key.
    pub fn session_by_key(&self, session_key: &str) -> Result<Option<(String, Option<String>)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT sessions.name, accounts.label FROM session_natives \
                 JOIN sessions ON sessions.session_id = session_natives.session_id \
                 LEFT JOIN accounts ON accounts.id = sessions.account_id \
                 WHERE session_natives.native_id = ?1 AND session_natives.provider = 'claude'",
                params![session_key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    /// `sessions set --account`: link a session to an account (created on first use). The session must be
    /// the one it was registered with when a key is kept (see `check_session_key`).
    pub fn set_account(&mut self, name: &str, label: &str, provider: Option<&str>, session_key: Option<&str>) -> Result<Session> {
        self.check_session_key(name, session_key)?;
        let session_id = require_session_id(&self.conn, name)?;
        let label = normalize_label(label)?;
        let account = ensure_account(&self.conn, &label, provider)?;
        self.conn.execute("UPDATE sessions SET account_id = ?1 WHERE session_id = ?2", params![account, session_id])?;
        session_by_name(&self.conn, name)
    }

    /// `POST /api/accounts/:label/limits`: store one reading per window (a reading of a window replaces the
    /// one before). Nothing is stored when any window is refused: an unknown window, a percent outside 0 to
    /// 100, a reset time that is not a UTC time. Returns the account's windows after the change.
    pub fn post_account_limits(&mut self, label: &str, provider: Option<&str>, windows: &[LimitInput]) -> Result<AccountView> {
        let label = normalize_label(label)?;
        if windows.is_empty() {
            return Err(DbError::Invalid("give at least one window: window (5h or weekly), used_percent (0 to 100)".into()));
        }
        let mut checked = Vec::new();
        for w in windows {
            if !crate::account::window_ok(&w.window) {
                return Err(DbError::Invalid(format!("the window must be 5h or weekly, not {}", w.window)));
            }
            if !crate::account::percent_ok(w.used_percent) {
                return Err(DbError::Invalid(format!("the used percent must be a number from 0 to 100, not {}", w.used_percent)));
            }
            if let Some(at) = w.resets_at.as_deref() {
                if crate::dashboard::epoch_secs(at).is_none() {
                    return Err(DbError::Invalid(format!("the reset time must be a UTC time like 2026-11-20T14:00:00Z, not {at}")));
                }
            }
            let source = w.source.trim();
            if source.is_empty() || source.chars().count() > 40 {
                return Err(DbError::Invalid("the source of a reading must be 1 to 40 characters".into()));
            }
            checked.push((w, source.to_string()));
        }
        let now = self.now()?;
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let account = ensure_account(&tx, &label, provider)?;
        for (w, source) in &checked {
            tx.execute(
                "INSERT INTO account_limits (account_id, window, used_percent, resets_at, updated_at, source) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                 ON CONFLICT(account_id, window) DO UPDATE SET used_percent = excluded.used_percent, \
                     resets_at = excluded.resets_at, updated_at = excluded.updated_at, source = excluded.source",
                params![account, w.window, w.used_percent, w.resets_at, now, source],
            )?;
        }
        tx.commit()?;
        self.account_view(&label)
    }

    /// The accounts with their windows and states at the current time, and how many sessions use each.
    pub fn accounts(&self) -> Result<Vec<AccountView>> {
        let labels: Vec<String> = {
            let mut stmt = self.conn.prepare("SELECT label FROM accounts ORDER BY label")?;
            let rows = stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        labels.iter().map(|l| self.account_view(l)).collect()
    }

    fn account_view(&self, label: &str) -> Result<AccountView> {
        let now = self.now()?;
        let now_secs = crate::dashboard::epoch_secs(&now).unwrap_or(0) as f64;
        let (id, provider): (i64, String) = self.conn.query_row(
            "SELECT id, provider FROM accounts WHERE label = ?1",
            params![label],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let sessions: i64 = self.conn.query_row("SELECT COUNT(*) FROM sessions WHERE account_id = ?1", params![id], |r| r.get(0))?;
        let mut windows = Vec::new();
        for window in crate::account::WINDOWS {
            let row: Option<(f64, Option<String>, String, String)> = self
                .conn
                .query_row(
                    "SELECT used_percent, resets_at, updated_at, source FROM account_limits WHERE account_id = ?1 AND window = ?2",
                    params![id, window],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            let reading = row.as_ref().and_then(|(_, resets, at, _)| {
                let updated = crate::dashboard::epoch_secs(at)? as f64;
                let resets_at = match resets {
                    Some(r) => Some(crate::dashboard::epoch_secs(r)? as f64),
                    None => None,
                };
                Some(crate::account::Reading { updated_at: updated, resets_at })
            });
            let state = crate::account::freshness(reading, now_secs, self.account_stale).as_str().to_string();
            let (used, resets, at, source) = match row {
                Some((u, r, at, src)) => (Some(u), r, Some(at), Some(src)),
                None => (None, None, None, None),
            };
            let age_secs = reading.map(|r| (now_secs - r.updated_at).max(0.0) as i64);
            // a reset window shows no percent as current: the old one is kept in the database, not shown
            let used_percent = if state == "reset" { None } else { used };
            windows.push(WindowView { window: window.to_string(), used_percent, resets_at: resets, updated_at: at, source, state, age_secs });
        }
        Ok(AccountView { label: label.to_string(), provider, sessions, warn_percent: self.quota_warn, windows })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drtasks_types::NewTask;
    use serde_json::Value;

    fn nt(project: &str, title: &str, role: &str) -> NewTask {
        NewTask {
            ready: true,
            project: project.into(),
            title: title.into(),
            description: format!("desc of {title}"),
            acceptance: format!("accept {title}"),
            assignee_role: role.into(),
            points: Some(3.0),
            kind: None,
            parent: None,
            tags: None,
            agent: None,
            priority: None,
            depends_on: None,
            reviewer_role: None,
            reviewer_agent: None,
            found_in: None,
            issue: None,
            owner_role: Some("architect".into()),
            name: None,
        }
    }

    fn temp_db_path(tag: &str) -> String {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir()
            .join(format!("drtasks-test-{tag}-{}-{nanos}.db", std::process::id()))
            .to_string_lossy()
            .into_owned()
    }

    #[test]
    fn rating_is_done_only_authorized_and_records_each_change() {
        let mut db = Db::open(":memory:").unwrap();
        let item = db.create_task(nt("p1", "Done item", "dev")).unwrap();
        let mut bug_input = nt("p1", "Done bug", "dev");
        bug_input.kind = Some("bug".into());
        let bug = db.create_task(bug_input).unwrap();
        db.conn.execute("UPDATE tasks SET status='done' WHERE num=1", []).unwrap();
        db.conn.execute("UPDATE tasks SET status='done' WHERE num=2", []).unwrap();
        db.register(Some("architect-1"), "p1", "architect").unwrap();
        db.register(Some("reviewer-1"), "p1", "reviewer").unwrap();
        db.register(Some("architect-other"), "p2", "architect").unwrap();

        assert_eq!(db.rate(&item.id, 8, Some("solid"), None).unwrap().rating, Some(8.0));
        assert_eq!(db.rate(&bug.id, 6, None, None).unwrap().rating, Some(6.0));
        assert_eq!(db.rate(&item.id, 9, Some("excellent"), Some("architect-1")).unwrap().rating, Some(9.0));
        for session in ["reviewer-1", "architect-other"] {
            assert!(matches!(db.rate(&item.id, 7, None, Some(session)), Err(DbError::Conflict(_))));
        }
        assert!(matches!(db.rate(&item.id, 11, None, None), Err(DbError::Invalid(_))));
        let (_, events) = db.get_task(&item.id).unwrap();
        let ratings: Vec<_> = events.iter().filter(|event| event.kind == "rated").collect();
        assert_eq!(ratings.len(), 2);
        assert_eq!(serde_json::from_str::<Value>(ratings[0].text.as_deref().unwrap()).unwrap()["old"], Value::Null);
        assert_eq!(serde_json::from_str::<Value>(ratings[1].text.as_deref().unwrap()).unwrap()["old"], 8);
        assert_eq!(ratings[1].session.as_deref(), Some("architect-1"));
    }

    #[test]
    fn rating_refuses_open_cancelled_and_container_items_without_writes() {
        let mut db = Db::open(":memory:").unwrap();
        let open = db.create_task(nt("p1", "Open", "dev")).unwrap();
        let cancelled = db.create_task(nt("p1", "Cancelled", "dev")).unwrap();
        let mut container = nt("p1", "Epic", "dev");
        container.kind = Some("epic".into());
        container.points = None;
        let container = db.create_task(container).unwrap();
        db.conn.execute("UPDATE tasks SET status='cancelled' WHERE num=2", []).unwrap();
        for id in [&open.id, &cancelled.id, &container.id] {
            assert!(db.rate(id, 8, None, None).is_err());
            assert_eq!(db.get_task(id).unwrap().0.rating, None);
        }
        assert!(matches!(db.rate(&open.id, 8, Some(&"x".repeat(MAX_RATING_COMMENT + 1)), None), Err(DbError::Invalid(_))));
    }

    #[test]
    fn nested_container_rating_averages_only_rated_non_cancelled_work() {
        let mut db = Db::open(":memory:").unwrap();
        let mut epic = nt("p1", "Epic", "dev");
        epic.kind = Some("epic".into());
        epic.points = None;
        let epic = db.create_task(epic).unwrap();
        let mut feature = nt("p1", "Feature", "dev");
        feature.kind = Some("feature".into());
        feature.points = None;
        feature.parent = Some(epic.id.clone());
        let feature = db.create_task(feature).unwrap();
        let mut story = nt("p1", "Story", "dev");
        story.kind = Some("story".into());
        story.points = None;
        story.parent = Some(feature.id.clone());
        let story = db.create_task(story).unwrap();
        let mut first = nt("p1", "First", "dev");
        first.parent = Some(story.id.clone());
        let first = db.create_task(first).unwrap();
        let mut second = nt("p1", "Second", "dev");
        second.parent = Some(story.id.clone());
        let second = db.create_task(second).unwrap();
        let mut cancelled = nt("p1", "Cancelled", "dev");
        cancelled.parent = Some(story.id.clone());
        let cancelled = db.create_task(cancelled).unwrap();
        let mut unrated = nt("p1", "Unrated", "dev");
        unrated.parent = Some(story.id.clone());
        let unrated = db.create_task(unrated).unwrap();
        db.conn.execute("UPDATE tasks SET status='done', rating=8 WHERE num=?1", params![parse_num(&first.id).unwrap()]).unwrap();
        db.conn.execute("UPDATE tasks SET status='done', rating=9 WHERE num=?1", params![parse_num(&second.id).unwrap()]).unwrap();
        db.conn.execute("UPDATE tasks SET status='cancelled', rating=10 WHERE num=?1", params![parse_num(&cancelled.id).unwrap()]).unwrap();
        db.conn.execute("UPDATE tasks SET status='done' WHERE num=?1", params![parse_num(&unrated.id).unwrap()]).unwrap();

        let (rolled_up, _) = db.get_task(&epic.id).unwrap();
        assert_eq!(rolled_up.rating, Some(8.5));
        assert_eq!(rolled_up.rating_count, Some(2));
        assert_eq!(rolled_up.rating_comment, None);
        let stored: Option<i64> = db.conn.query_row("SELECT rating FROM tasks WHERE num=?1", params![parse_num(&epic.id).unwrap()], |row| row.get(0)).unwrap();
        assert_eq!(stored, None, "container averages are never persisted");
    }

    #[test]
    fn approve_rating_is_atomic_when_validation_fails_and_records_when_valid() {
        let mut db = Db::open(":memory:").unwrap();
        let item = db.create_task(nt("p1", "Review me", "dev")).unwrap();
        db.conn.execute("UPDATE tasks SET status='in_review' WHERE num=1", []).unwrap();
        assert!(matches!(db.approve_as_with_rating(&item.id, None, None, false, Some(0), None), Err(DbError::Invalid(_))));
        let (still_review, _) = db.get_task(&item.id).unwrap();
        assert_eq!(still_review.status, "in_review");
        assert_eq!(still_review.rating, None);

        let approved = db.approve_as_with_rating(&item.id, None, None, false, Some(9), Some("verified" )).unwrap();
        assert_eq!(approved.status, "done");
        assert_eq!(approved.rating, Some(9.0));
        assert_eq!(approved.rating_comment.as_deref(), Some("verified"));
        let (_, events) = db.get_task(&item.id).unwrap();
        assert_eq!(events.iter().filter(|event| event.kind == "rated").count(), 1);
    }

    #[test]
    fn migration_25_preserves_existing_tasks_as_unrated() {
        let path = temp_db_path("rating-migration");
        let mut db = Db::open(&path).unwrap();
        let item = db.create_task(nt("p1", "Legacy row", "dev")).unwrap();
        db.conn.execute_batch("ALTER TABLE tasks DROP COLUMN rating_comment; ALTER TABLE tasks DROP COLUMN rating; DROP TRIGGER task_search_reopened; PRAGMA user_version=24;").unwrap();
        drop(db);

        let migrated = Db::open(&path).unwrap();
        let (task, _) = migrated.get_task(&item.id).unwrap();
        assert_eq!(task.title, "Legacy row");
        assert_eq!(task.rating, None);
        assert_eq!(task.rating_comment, None);
        drop(migrated);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn migration_26_installs_reopened_reason_search_trigger() {
        let path = temp_db_path("reopen-search-migration");
        let mut db = Db::open(&path).unwrap();
        let item = db.create_task(nt("p1", "Legacy completed item", "dev")).unwrap();
        db.conn.execute("UPDATE tasks SET status = 'done' WHERE num = ?1", [parse_num(&item.id).unwrap()]).unwrap();
        db.conn.execute_batch("DROP TRIGGER task_search_reopened; PRAGMA user_version=25;").unwrap();
        drop(db);

        let mut migrated = Db::open(&path).unwrap();
        assert_eq!(migrated.reopen(&item.id, "searchable corrective reason", false, None).unwrap().task.status, "todo");
        let indexed: bool = migrated.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM task_search WHERE rowid = ?1 AND review MATCH 'corrective')",
            [parse_num(&item.id).unwrap()],
            |row| row.get(0),
        ).unwrap();
        assert!(indexed, "migration 26 installed the reopen search trigger");
        drop(migrated);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_duplicate_legacy_native_id_authenticates_only_its_primary_session() {
        let mut db = Db::open(":memory:").unwrap();
        let first = db.register_with(Some("dev-1"), "p1", "dev", &RegisterOptions {
            session_key: Some("duplicate-key".into()), ..Default::default()
        }).unwrap();
        let second = db.register(Some("dev-2"), "p1", "dev").unwrap();
        // Model a legacy duplicate: the second row retained the key, but migration mapped
        // the unique native id to the first row and recorded the second as an alias.
        db.conn.execute("UPDATE sessions SET session_key = 'duplicate-key' WHERE session_id = ?1", [&second.id]).unwrap();
        db.conn.execute("INSERT INTO session_native_aliases(native_id, provider, session_id) VALUES ('duplicate-key','claude',?1)", [&second.id]).unwrap();
        assert!(db.check_session_key(&first.name, Some("duplicate-key")).is_ok());
        assert!(matches!(db.check_session_key(&second.name, Some("duplicate-key")), Err(DbError::Conflict(_))));
    }

    #[test]
    fn claim_is_fifo_per_role_and_project() {
        let mut db = Db::open(":memory:").unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        let a = db.create_task(nt("p1", "A", "dev")).unwrap();
        let b = db.create_task(nt("p1", "B", "dev")).unwrap();
        let _c = db.create_task(nt("p2", "C", "dev")).unwrap();

        let got = db.claim_for("dev-1").unwrap().unwrap();
        assert_eq!(got.id, a.id);
        db.start(&a.id, "dev-1", "master", "/w").unwrap();
        db.complete(&a.id, "dev-1", "done A").unwrap();

        let got = db.claim_for("dev-1").unwrap().unwrap();
        assert_eq!(got.id, b.id);
        db.start(&b.id, "dev-1", "master", "/w").unwrap();
        db.complete(&b.id, "dev-1", "done B").unwrap();

        // C belongs to project p2 and must never be given to a p1 session
        assert!(db.claim_for("dev-1").unwrap().is_none());
    }

    #[test]
    fn session_holding_a_task_gets_nothing_more() {
        let mut db = Db::open(":memory:").unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        let t1 = db.create_task(nt("p1", "one", "dev")).unwrap();
        let _t2 = db.create_task(nt("p1", "two", "dev")).unwrap();

        let first = db.claim_for("dev-1").unwrap().unwrap();
        assert_eq!(first.id, t1.id);
        assert_eq!(first.status, "in_progress");
        assert!(!first.confirmed);
        // re-delivery of the same task, not the second one
        let again = db.claim_for("dev-1").unwrap().unwrap();
        assert_eq!(again.id, t1.id);

        db.start(&t1.id, "dev-1", "master", "/w").unwrap();
        // in progress: nothing more, even though T-2 is waiting
        assert!(db.claim_for("dev-1").unwrap().is_none());
    }

    #[test]
    fn unready_moves_an_unstarted_blocked_item_back_without_losing_its_metadata() {
        let mut db = Db::open(":memory:").unwrap();
        db.register(Some("arch-1"), "p1", "architect").unwrap();
        db.register_with(Some("dev-1"), "p1", "dev", &RegisterOptions {
            session_key: Some("key-dev-1".into()), ..Default::default()
        }).unwrap();
        db.register(Some("rev-1"), "p1", "reviewer").unwrap();
        let epic = db.create_task(NewTask {
            project: "p1".into(), title: "epic".into(), kind: Some("epic".into()),
            owner_role: Some("architect".into()), ..Default::default()
        }).unwrap();
        let feature = db.create_task(NewTask {
            project: "p1".into(), title: "feature".into(), kind: Some("feature".into()),
            parent: Some(epic.id.clone()), ..Default::default()
        }).unwrap();
        let story = db.create_task(NewTask {
            project: "p1".into(), title: "story".into(), kind: Some("story".into()),
            parent: Some(feature.id.clone()), ..Default::default()
        }).unwrap();
        let dep = db.create_task(NewTask { ready: false, ..nt("p1", "dependency", "dev") }).unwrap();
        let item = db.create_task(NewTask {
            parent: Some(story.id.clone()), depends_on: Some(vec![dep.id.clone()]),
            tags: Some(vec!["backend".into()]), agent: Some("dev-1".into()),
            priority: Some(7), reviewer_role: Some("reviewer".into()),
            reviewer_agent: Some("rev-1".into()), ..nt("p1", "park me", "dev")
        }).unwrap();
        let num = parse_num(&item.id).unwrap();
        db.report_limit("key-dev-1", Some("2099-01-01T00:00:00.000Z")).unwrap();
        let pin_wait_since: Option<String> = db.conn.query_row("SELECT pin_wait_since FROM tasks WHERE num = ?1", [num], |row| row.get(0)).unwrap();
        assert!(pin_wait_since.is_some(), "a pinned limited agent starts the wait clock");
        assert_eq!(db.get_task(&item.id).unwrap().0.status, "blocked");
        assert!(db.claim_for("dev-1").unwrap().is_none());
        let original_history: Vec<_> = db.get_task(&item.id).unwrap().1.into_iter()
            .map(|event| (event.kind, event.session, event.text)).collect();

        let parked = db.unready(&item.id, Some("arch-1")).unwrap();

        assert_eq!(parked.status, "backlog");
        assert_eq!(parked.title, item.title);
        assert_eq!(parked.parent, item.parent);
        assert_eq!(parked.depends_on, item.depends_on);
        assert_eq!(parked.tags, item.tags);
        assert_eq!(parked.agent, item.agent);
        assert_eq!(parked.priority, item.priority);
        assert_eq!(parked.reviewer_role, item.reviewer_role);
        assert_eq!(parked.reviewer_agent, item.reviewer_agent);
        assert_eq!(db.get_task(&story.id).unwrap().0.status, "backlog");
        let pin_wait_since: Option<String> = db.conn.query_row("SELECT pin_wait_since FROM tasks WHERE num = ?1", [num], |row| row.get(0)).unwrap();
        assert_eq!(pin_wait_since, None);
        let (_, events) = db.get_task(&item.id).unwrap();
        let preserved_history: Vec<_> = events.iter().take(original_history.len())
            .map(|event| (event.kind.clone(), event.session.clone(), event.text.clone())).collect();
        assert_eq!(preserved_history, original_history);
        let event = events.iter().rev().find(|event| event.kind == "unready").unwrap();
        assert_eq!(event.session.as_deref(), Some("arch-1"));
        assert!(db.claim_for("dev-1").unwrap().is_none());
    }

    #[test]
    fn unready_accepts_a_picked_then_released_item_before_start() {
        let mut db = Db::open(":memory:").unwrap();
        db.register(Some("arch-1"), "p1", "architect").unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        let item = db.create_task(nt("p1", "picked then returned", "dev")).unwrap();
        assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, item.id);
        db.release(&item.id, "dev-1").unwrap();

        assert_eq!(db.unready(&item.id, None).unwrap().status, "backlog");
        assert!(db.claim_for("dev-1").unwrap().is_none());
    }

    #[test]
    fn unready_does_not_hand_a_pinned_item_to_its_eligible_agent_until_ready() {
        let mut db = Db::open(":memory:").unwrap();
        db.register(Some("arch-1"), "p1", "architect").unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        let item = db.create_task(NewTask { agent: Some("dev-1".into()), ..nt("p1", "pinned", "dev") }).unwrap();

        assert_eq!(db.unready(&item.id, None).unwrap().status, "backlog");
        assert!(db.claim_for("dev-1").unwrap().is_none(), "the pinned eligible agent cannot take backlog work");
        db.ready(&item.id, None).unwrap();
        assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, item.id);
    }

    #[test]
    fn unready_refuses_a_picked_item_and_keeps_its_holder() {
        let mut db = Db::open(":memory:").unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        let item = db.create_task(nt("p1", "picked", "dev")).unwrap();
        db.claim_for("dev-1").unwrap();

        let error = db.unready(&item.id, None).unwrap_err();

        assert!(format!("{error}").contains("dev-1"));
        let held = db.get_task(&item.id).unwrap().0;
        assert_eq!(held.status, "in_progress");
        assert_eq!(held.holder.as_deref(), Some("dev-1"));
    }

    #[test]
    fn unready_accepts_a_bug_as_the_person_and_refuses_wrong_owner_sessions() {
        let mut db = Db::open(":memory:").unwrap();
        db.register(Some("arch-1"), "p1", "architect").unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        db.register(Some("arch-p2"), "p2", "architect").unwrap();
        let bug = db.create_task(NewTask { kind: Some("bug".into()), ..nt("p1", "bug", "dev") }).unwrap();
        let before = db.get_task(&bug.id).unwrap().1.len();

        let wrong_role = db.unready(&bug.id, Some("dev-1")).unwrap_err();
        assert!(format!("{wrong_role}").contains("not the owner role"));
        let wrong_project = db.unready(&bug.id, Some("arch-p2")).unwrap_err();
        assert!(format!("{wrong_project}").contains("not the owner role"));
        assert_eq!(db.get_task(&bug.id).unwrap().1.len(), before, "refusals write no history");
        assert_eq!(db.unready(&bug.id, None).unwrap().status, "backlog");
    }

    #[test]
    fn unready_refuses_backlog_cancelled_containers_done_and_reviews_with_clear_reasons() {
        let mut db = Db::open(":memory:").unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        db.register(Some("arch-1"), "p1", "architect").unwrap();
        db.register(Some("rev-1"), "p1", "reviewer").unwrap();

        let backlog = db.create_task(NewTask { ready: false, ..nt("p1", "backlog", "dev") }).unwrap();
        assert!(format!("{}", db.unready(&backlog.id, None).unwrap_err()).contains("already in backlog"));
        let cancelled = db.create_task(nt("p1", "cancelled", "dev")).unwrap();
        db.cancel(&cancelled.id, None, "drop").unwrap();
        assert!(format!("{}", db.unready(&cancelled.id, None).unwrap_err()).contains("cancelled"));
        let epic = db.create_task(NewTask { kind: Some("epic".into()), project: "p1".into(), title: "epic".into(), owner_role: Some("architect".into()), ..Default::default() }).unwrap();
        assert!(format!("{}", db.unready(&epic.id, None).unwrap_err()).contains("containers follow their work items"));

        let done = db.create_task(nt("p1", "done", "dev")).unwrap();
        db.claim_for("dev-1").unwrap();
        db.start(&done.id, "dev-1", "main", "/w").unwrap();
        db.complete(&done.id, "dev-1", "done").unwrap();
        db.approve(&done.id, None).unwrap();
        assert!(format!("{}", db.unready(&done.id, None).unwrap_err()).contains("done"));

        let review = db.create_task(NewTask { reviewer_role: Some("reviewer".into()), ..nt("p1", "review", "dev") }).unwrap();
        db.claim_for("dev-1").unwrap();
        db.start(&review.id, "dev-1", "main", "/w").unwrap();
        db.complete(&review.id, "dev-1", "done").unwrap();
        assert!(format!("{}", db.unready(&review.id, None).unwrap_err()).contains("in review"));

        db.claim_for("rev-1").unwrap();
        assert_eq!(db.get_task(&review.id).unwrap().0.status, "reviewing");
        assert!(format!("{}", db.unready(&review.id, None).unwrap_err()).contains("being reviewed"));
    }

    #[test]
    fn unready_refuses_started_rejected_and_answered_items() {
        let mut db = Db::open(":memory:").unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        db.register(Some("arch-1"), "p1", "architect").unwrap();
        let started = db.create_task(nt("p1", "started then released", "dev")).unwrap();
        db.claim_for("dev-1").unwrap();
        db.start(&started.id, "dev-1", "main", "/w").unwrap();
        db.release(&started.id, "dev-1").unwrap();
        assert!(format!("{}", db.unready(&started.id, None).unwrap_err()).contains("previously started"));
        db.conn.execute("UPDATE tasks SET status = 'backlog' WHERE num = ?1", [parse_num(&started.id).unwrap()]).unwrap();

        let rejected = db.create_task(nt("p1", "rejected", "dev")).unwrap();
        db.claim_for("dev-1").unwrap();
        db.start(&rejected.id, "dev-1", "main", "/w").unwrap();
        db.complete(&rejected.id, "dev-1", "done").unwrap();
        db.reject(&rejected.id, "fix").unwrap();
        assert!(format!("{}", db.unready(&rejected.id, None).unwrap_err()).contains("previously started"));
        db.conn.execute("UPDATE tasks SET status = 'backlog' WHERE num = ?1", [parse_num(&rejected.id).unwrap()]).unwrap();

        let answered = db.create_task(nt("p1", "answered", "dev")).unwrap();
        db.claim_for("dev-1").unwrap();
        db.start(&answered.id, "dev-1", "main", "/w").unwrap();
        db.complete_with(&answered.id, "dev-1", "question", true).unwrap();
        db.reject(&answered.id, "answer").unwrap();
        assert!(format!("{}", db.unready(&answered.id, None).unwrap_err()).contains("previously started"));
    }

    #[test]
    fn two_sessions_one_task_only_one_gets_it() {
        let mut db = Db::open(":memory:").unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        db.register(Some("dev-2"), "p1", "dev").unwrap();
        db.create_task(nt("p1", "only", "dev")).unwrap();

        let r1 = db.claim_for("dev-1").unwrap();
        let r2 = db.claim_for("dev-2").unwrap();
        assert_eq!(r1.is_some() as u8 + r2.is_some() as u8, 1);
    }

    #[test]
    fn redelivery_after_reopen() {
        let path = temp_db_path("redeliver");
        let (id, holder) = {
            let mut db = Db::open(&path).unwrap();
            db.register(Some("dev-1"), "p1", "dev").unwrap();
            db.register(Some("dev-2"), "p1", "dev").unwrap();
            db.create_task(nt("p1", "x", "dev")).unwrap();
            let t = db.claim_for("dev-1").unwrap().unwrap();
            (t.id, t.holder)
            // db dropped here (simulates a server restart)
        };
        let mut db = Db::open(&path).unwrap();
        let t = db.claim_for("dev-1").unwrap().unwrap();
        assert_eq!(t.id, id);
        assert_eq!(t.holder, holder);
        assert_eq!(t.holder.as_deref(), Some("dev-1"));
        // never given to another session
        assert!(db.claim_for("dev-2").unwrap().is_none());
        drop(db);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn only_holder_can_start_complete_release() {
        let mut db = Db::open(":memory:").unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        db.register(Some("dev-2"), "p1", "dev").unwrap();
        let t = db.create_task(nt("p1", "x", "dev")).unwrap();
        db.claim_for("dev-1").unwrap().unwrap();

        // wrong session on a task that is picked but not confirmed yet
        assert!(matches!(
            db.start(&t.id, "dev-2", "b", "/f"),
            Err(DbError::Conflict(_))
        ));
        assert!(matches!(
            db.release(&t.id, "dev-2"),
            Err(DbError::Conflict(_))
        ));
        assert_eq!(db.get_task(&t.id).unwrap().0.status, "in_progress");
        assert_eq!(db.get_task(&t.id).unwrap().0.holder.as_deref(), Some("dev-1"));

        // wrong state: an item that is not held cannot be completed
        db.release(&t.id, "dev-1").unwrap();
        assert!(matches!(
            db.complete(&t.id, "dev-1", "fb"),
            Err(DbError::Conflict(_))
        ));
        db.claim_for("dev-1").unwrap().unwrap();

        db.start(&t.id, "dev-1", "master", "/w").unwrap();
        assert!(matches!(
            db.complete(&t.id, "dev-2", "fb"),
            Err(DbError::Conflict(_))
        ));
        assert!(matches!(
            db.release(&t.id, "dev-2"),
            Err(DbError::Conflict(_))
        ));
        let cur = db.get_task(&t.id).unwrap().0;
        assert_eq!(cur.status, "in_progress");
        assert_eq!(cur.holder.as_deref(), Some("dev-1"));

        // release by the holder returns it to the queue
        let back = db.release(&t.id, "dev-1").unwrap();
        assert_eq!(back.status, "todo");
        assert_eq!(back.holder, None);
    }

    #[test]
    fn a_blocked_hand_in_waits_in_review_marked_and_is_no_review_round() {
        let mut db = Db::open(":memory:").unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        let t = db.create_task(nt("p1", "x", "dev")).unwrap();
        db.claim_for("dev-1").unwrap().unwrap();
        db.start(&t.id, "dev-1", "master", "/w").unwrap();

        let q = db.complete_with(&t.id, "dev-1", "which table do I use?", true).unwrap();
        assert_eq!(q.status, "in_review");
        assert!(q.blocked, "the hand-in is marked as blocked");
        assert_eq!(q.holder, None);
        let (_, events) = db.get_task(&t.id).unwrap();
        assert!(events.iter().any(|e| e.kind == "blocked" && e.text.as_deref() == Some("which table do I use?")));
        assert!(!events.iter().any(|e| e.kind == "completed"), "a blocked hand-in is not a completion");
        let num = parse_num(&t.id).unwrap();
        assert_eq!(review_round(&db.conn, num).unwrap(), 1, "a blocked hand-in is not a review round");
    }

    #[test]
    fn an_answer_returns_the_task_to_its_implementer_and_is_no_review_round() {
        let mut db = Db::open(":memory:").unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        let t = db.create_task(nt("p1", "x", "dev")).unwrap();
        db.claim_for("dev-1").unwrap().unwrap();
        db.start(&t.id, "dev-1", "master", "/w").unwrap();
        db.complete_with(&t.id, "dev-1", "which table?", true).unwrap();

        let back = db.reject(&t.id, "use users").unwrap();
        assert_eq!(back.status, "todo");
        assert!(!back.blocked, "the answer clears the mark");
        let (_, events) = db.get_task(&t.id).unwrap();
        assert!(events.iter().any(|e| e.kind == "answered" && e.text.as_deref() == Some("use users")));
        assert!(!events.iter().any(|e| e.kind == "rejected"), "an answer is not a rejection");
        let num = parse_num(&t.id).unwrap();
        assert_eq!(review_round(&db.conn, num).unwrap(), 1);

        // the same implementer gets the task back, and a second blocked hand-in works
        let again = db.claim_for("dev-1").unwrap().unwrap();
        assert_eq!(again.id, t.id);
        db.start(&t.id, "dev-1", "master", "/w").unwrap();
        let second = db.complete_with(&t.id, "dev-1", "and the index?", true).unwrap();
        assert!(second.blocked);
        db.reject(&t.id, "add one").unwrap();
        assert_eq!(review_round(&db.conn, num).unwrap(), 1);

        // a normal hand-in is not blocked, and approve still works
        db.claim_for("dev-1").unwrap().unwrap();
        db.start(&t.id, "dev-1", "master", "/w").unwrap();
        let done_work = db.complete(&t.id, "dev-1", "all done").unwrap();
        assert!(!done_work.blocked);
        assert_eq!(db.approve(&t.id, Some("ok")).unwrap().status, "done");
    }

    #[test]
    fn review_cycle() {
        let mut db = Db::open(":memory:").unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        let t = db.create_task(nt("p1", "x", "dev")).unwrap();

        db.claim_for("dev-1").unwrap().unwrap();
        let s = db.start(&t.id, "dev-1", "master", "/w").unwrap();
        assert_eq!(s.status, "in_progress");
        assert_eq!(s.branch.as_deref(), Some("master"));
        assert_eq!(s.folder.as_deref(), Some("/w"));

        let c = db.complete(&t.id, "dev-1", "first try").unwrap();
        assert_eq!(c.status, "in_review");
        assert_eq!(c.holder, None);

        let r = db.reject(&t.id, "fix x").unwrap();
        assert_eq!(r.status, "todo");
        let (_, events) = db.get_task(&t.id).unwrap();
        assert!(events
            .iter()
            .any(|e| e.kind == "rejected" && e.text.as_deref() == Some("fix x")));

        let again = db.claim_for("dev-1").unwrap().unwrap();
        assert_eq!(again.id, t.id);
        db.start(&t.id, "dev-1", "master", "/w").unwrap();
        db.complete(&t.id, "dev-1", "second try").unwrap();
        let done = db.approve(&t.id, Some("looks good")).unwrap();
        assert_eq!(done.status, "done");

        let (_, events) = db.get_task(&t.id).unwrap();
        let kinds: Vec<&str> = events.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(kinds.first(), Some(&"created"));
        assert!(kinds.contains(&"completed"));
        assert_eq!(kinds.last(), Some(&"approved"));

        // approve/reject need in_review
        assert!(matches!(db.approve(&t.id, None), Err(DbError::Conflict(_))));
        assert!(matches!(db.reject(&t.id, "no"), Err(DbError::Conflict(_))));
    }

    #[test]
    fn unknown_ids_and_empty_fields() {
        let mut db = Db::open(":memory:").unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();

        match db.get_task("T-99") {
            Err(DbError::NotFound(m)) => assert!(m.contains("T-99")),
            other => panic!("expected NotFound, got {other:?}"),
        }
        assert!(matches!(
            db.start("T-99", "dev-1", "b", "/f"),
            Err(DbError::NotFound(_))
        ));
        assert!(matches!(db.approve("T-99", None), Err(DbError::NotFound(_))));
        assert!(matches!(
            db.claim_for("ghost"),
            Err(DbError::NotFound(_))
        ));

        assert!(matches!(
            db.create_task(nt("p1", "", "dev")),
            Err(DbError::Invalid(_))
        ));
        assert!(matches!(
            db.create_task(nt("", "t", "dev")),
            Err(DbError::Invalid(_))
        ));
        assert!(matches!(
            db.create_task(nt("p1", "t", "")),
            Err(DbError::Invalid(_))
        ));
        // nothing was created by the failed calls
        assert!(db.list_tasks(None, None).unwrap().is_empty());
    }

    /// `deregister` (T-112): the held item goes back to the queue, the Codex thread is cleared, the row stays
    /// (idle, listed), a second call changes nothing, and an unknown session is refused.
    #[test]
    fn deregister_gives_the_held_item_back_clears_the_thread_and_is_idempotent() {
        let mut db = Db::open(":memory:").unwrap();
        db.register(Some("codex-1"), "p1", "dev").unwrap();
        db.conn
            .execute(
                "UPDATE sessions SET codex_thread = 'thr-1', codex_seen_at = '2026-11-20T10:00:00.000Z' WHERE name = 'codex-1'",
                [],
            )
            .unwrap();
        let t = db.create_task(nt("p1", "held", "dev")).unwrap();
        assert_eq!(db.claim_for("codex-1").unwrap().unwrap().id, t.id);

        let out = db.deregister("codex-1", None).unwrap();
        assert_eq!(out.released, vec![t.id.clone()]);
        assert!(out.released_reviews.is_empty());
        assert_eq!(out.codex_thread.as_deref(), Some("thr-1"));
        assert_eq!((out.role.as_str(), out.project.as_str()), ("dev", "p1"));
        let back = super::load_task(&db.conn, &t.id).unwrap();
        assert_eq!(back.status, "todo", "the item is back in the queue");
        assert_ne!(back.holder.as_deref(), Some("codex-1"), "the session no longer holds it");

        let thread: Option<String> = db
            .conn
            .query_row("SELECT codex_thread FROM sessions WHERE name = 'codex-1'", [], |r| r.get(0))
            .unwrap();
        assert!(thread.is_none(), "the Codex thread is cleared");
        let listed = db.list_sessions().unwrap();
        let row = listed.iter().find(|s| s.name == "codex-1").expect("the session stays in the list");
        assert!(row.codex_thread.is_none(), "and it is idle: no thread, nothing held");

        let again = db.deregister("codex-1", None).unwrap();
        assert!(again.released.is_empty() && again.codex_thread.is_none(), "deregistering twice is not an error");
        assert!(matches!(db.deregister("nobody", None), Err(DbError::NotFound(_))));
    }

    #[test]
    fn register_same_name_keeps_held_task() {
        let mut db = Db::open(":memory:").unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        let t = db.create_task(nt("p1", "x", "dev")).unwrap();
        db.claim_for("dev-1").unwrap().unwrap();

        let s = db.register(Some("dev-1"), "p1", "dev").unwrap();
        assert_eq!(s.name, "dev-1");
        let cur = db.get_task(&t.id).unwrap().0;
        assert_eq!(cur.holder.as_deref(), Some("dev-1"));
        assert_eq!(cur.status, "in_progress");
        // and it is re-delivered to the same name
        assert_eq!(db.claim_for("dev-1").unwrap().unwrap().id, t.id);
        assert_eq!(db.list_sessions().unwrap().len(), 1);
    }

    #[test]
    fn holder_progress_records_delivery_receipt_but_transport_keepalive_does_not() {
        let mut db = Db::open(":memory:").unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        let task = db.create_task(nt("p1", "delivery", "dev")).unwrap();
        db.claim_for("dev-1").unwrap().unwrap();
        let keepalive = db.progress(&task.id, "dev-1", "queued in the Codex thread dev-1, waiting for it to start").unwrap();
        assert_eq!(keepalive.received_at, None);
        let received = db.progress(&task.id, "dev-1", "received").unwrap();
        assert!(received.received_at.is_some());
        assert!(!received.confirmed, "receipt does not stand in for the person's folder/branch confirmation");
    }

    #[test]
    fn schema_23_migration_adds_receipt_without_losing_existing_task_data() {
        let mut conn = Connection::open_in_memory().unwrap();
        for (i, sql) in MIGRATIONS[..23].iter().enumerate() {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", (i + 1) as i64).unwrap();
        }
        conn.execute(
            "INSERT INTO tasks(project,title,description,acceptance,assignee_role,status,created_at,updated_at) VALUES ('p1','legacy','d','a','dev','in_progress','2026-11-22T00:00:00Z','2026-11-22T00:00:00Z')",
            [],
        ).unwrap();
        migrate(&mut conn).unwrap();
        let (title, receipt): (String, Option<String>) = conn.query_row("SELECT title, received_at FROM tasks WHERE num=1", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(title, "legacy");
        assert_eq!(receipt, None, "the old schema cannot claim an agent receipt it never recorded");
    }

    /// A database written by schema version 19 (before the accounts) keeps its sessions and gets the
    /// account tables and the column, through migration 20, with no data lost.
    #[test]
    fn a_database_from_schema_version_19_gets_the_accounts_and_keeps_its_data() {
        let mut conn = Connection::open_in_memory().unwrap();
        for (i, sql) in MIGRATIONS[..19].iter().enumerate() {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", (i + 1) as i64).unwrap();
        }
        conn.execute(
            "INSERT INTO sessions (name, project, role, last_seen, model, model_updated_at, codex_thread) \
             VALUES ('dev-1', 'p1', 'dev', '2026-11-20T10:00:00.000Z', 'claude-old', '2026-11-20T10:00:00.000Z', 'thr-1')",
            [],
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(version, MIGRATIONS.len() as i64);
        let (model, thread): (Option<String>, Option<String>) = conn
            .query_row("SELECT model, codex_thread FROM sessions WHERE name = 'dev-1'", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!((model.as_deref(), thread.as_deref()), (Some("claude-old"), Some("thr-1")), "the session keeps its data");
        let accounts: i64 = conn.query_row("SELECT COUNT(*) FROM accounts", [], |r| r.get(0)).unwrap();
        assert_eq!(accounts, 0, "the new tables are empty");
        let account_col: i64 = conn
            .query_row("SELECT COUNT(*) FROM pragma_table_info('sessions') WHERE name = 'account_id'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(account_col, 1, "the session has its account column, unset");
    }

    #[test]
    fn identity_migration_backfills_ids_and_preserves_duplicate_native_keys_as_aliases() {
        let mut conn = Connection::open_in_memory().unwrap();
        for (index, sql) in MIGRATIONS[..21].iter().enumerate() {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", (index + 1) as i64).unwrap();
        }
        conn.execute_batch("INSERT INTO sessions(name, project, role, last_seen, session_key) VALUES
            ('dev-a','p','dev','2026-01-01T00:00:00Z','duplicate'),
            ('dev-b','p','dev','2026-01-01T00:00:00Z','duplicate');").unwrap();
        migrate(&mut conn).unwrap();
        let ids: Vec<String> = conn.prepare("SELECT session_id FROM sessions ORDER BY rowid").unwrap()
            .query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1]);
        let primary: String = conn.query_row("SELECT session_id FROM session_natives WHERE native_id='duplicate'", [], |r| r.get(0)).unwrap();
        assert_eq!(primary, ids[0], "the first old owner remains the primary mapping");
        let alias: String = conn.query_row("SELECT session_id FROM session_native_aliases WHERE native_id='duplicate'", [], |r| r.get(0)).unwrap();
        assert_eq!(alias, ids[1], "the duplicate identity is preserved as an alias");
    }

    #[test]
    fn register_without_name_generates_role_numbered_names() {
        let mut db = Db::open(":memory:").unwrap();
        let a = db.register(None, "p1", "dev").unwrap();
        let b = db.register(None, "p1", "dev").unwrap();
        let c = db.register(None, "p1", "reviewer").unwrap();
        assert_eq!(a.name, "dev-1");
        assert_eq!(b.name, "dev-2");
        assert_eq!(c.name, "reviewer-1");
    }
}

/// Plain unit tests of the review timer and the owner and reviewer-role rules (T-80): no database,
/// no server, no clock but the numbers passed in.
#[cfg(test)]
mod rule_tests {
    use super::*;

    fn nt(project: &str, title: &str, role: &str) -> NewTask {
        NewTask {
            ready: true,
            project: project.into(),
            title: title.into(),
            description: format!("desc of {title}"),
            acceptance: format!("accept {title}"),
            assignee_role: role.into(),
            points: Some(3.0),
            kind: None,
            parent: None,
            tags: None,
            agent: None,
            priority: None,
            depends_on: None,
            reviewer_role: None,
            reviewer_agent: None,
            found_in: None,
            issue: None,
            owner_role: Some("architect".into()),
            name: None,
        }
    }

    fn digest_item(num: i64, id: &str, section: &'static str, since: f64, reason: &str) -> AttentionDigestItem {
        AttentionDigestItem {
            num,
            id: id.into(),
            section,
            waiting_since: since,
            reason: reason.into(),
        }
    }

    #[test]
    fn review_digest_schedule_uses_the_first_wait_then_backoff_up_to_the_cap() {
        let mut schedule = AttentionDigestSchedule::default();
        let items = [digest_item(1, "T-1", "Reviews waiting", 0.0, "no reviewer connected")];
        assert!(!attention_digest_due(&mut schedule, 9.0, 10, 2, 40, &items));
        assert!(attention_digest_due(&mut schedule, 10.0, 10, 2, 40, &items));
        assert!(!attention_digest_due(&mut schedule, 29.0, 10, 2, 40, &items));
        assert!(attention_digest_due(&mut schedule, 30.0, 10, 2, 40, &items), "first repeat after 2x wait");
        assert!(!attention_digest_due(&mut schedule, 69.0, 10, 2, 40, &items));
        assert!(attention_digest_due(&mut schedule, 70.0, 10, 2, 40, &items), "the next interval is capped at 40");
        assert!(!attention_digest_due(&mut schedule, 109.0, 10, 2, 40, &items));
        assert!(attention_digest_due(&mut schedule, 110.0, 10, 2, 40, &items), "the cap stays in effect");
    }

    #[test]
    fn a_new_review_is_announced_when_it_reaches_the_first_wait_before_the_group_repeat() {
        let mut schedule = AttentionDigestSchedule::default();
        let first = [digest_item(1, "T-1", "Reviews waiting", 0.0, "reviewers busy")];
        assert!(attention_digest_due(&mut schedule, 10.0, 10, 2, 100, &first));
        let both = [
            digest_item(1, "T-1", "Reviews waiting", 0.0, "reviewers busy"),
            digest_item(2, "T-2", "Todo not picked up", 11.0, "no developer connected"),
        ];
        assert!(attention_digest_due(&mut schedule, 21.0, 10, 2, 100, &both), "the new item crossed its first wait before the group repeat");
        assert!(!attention_digest_due(&mut schedule, 22.0, 10, 2, 100, &both), "one digest covers the new item");
    }

    #[test]
    fn no_waiting_reviews_stops_and_resets_the_group_schedule() {
        let mut schedule = AttentionDigestSchedule::default();
        let items = [digest_item(1, "T-1", "Reviews waiting", 0.0, "pinned reviewer busy")];
        assert!(attention_digest_due(&mut schedule, 10.0, 10, 2, 40, &items));
        assert!(!attention_digest_due(&mut schedule, 11.0, 10, 2, 40, &[]));
        assert!(schedule.next_due_at.is_none());
        assert!(schedule.sent_items.is_empty());
    }

    #[test]
    fn attention_digest_text_has_sections_and_sorts_oldest_first() {
        let items = [
            digest_item(2, "T-2", "Todo not picked up", 4800.0, "no developer connected"),
            digest_item(1, "T-1", "Reviews waiting", 0.0, "no reviewer connected"),
        ];
        let text = attention_digest_text("p1", "architect", 7200.0, &items);
        assert!(text.contains("2 items need attention"), "{text}");
        assert!(text.contains("Reviews waiting:") && text.contains("Todo not picked up:"), "{text}");
        assert!(text.find("T-1").unwrap() < text.find("T-2").unwrap(), "oldest first: {text}");
        assert!(text.contains("T-1 (waited 2 h): no reviewer connected"), "{text}");
        assert!(text.contains("T-2 (waited 40 min): no developer connected"), "{text}");
    }

    #[test]
    fn replacement_drops_only_the_unread_digest_for_the_same_group() {
        let p1 = attention_digest_prefix("p1", "architect");
        let p2 = attention_digest_prefix("p2", "architect");
        let pending = vec![
            (1, format!("{p1}old digest")),
            (2, format!("{p2}other group")),
            (3, "T-3 waits in review and nobody can take it".into()),
        ];
        let active = vec![p1.clone(), p2.clone()];
        assert_eq!(attention_digest_notes_to_drop(&pending, &active, Some(&p1)), [1, 3]);
        assert_eq!(attention_digest_notes_to_drop(&pending, &active, None), [3], "the old one-item notice is folded into the digest");
        assert_eq!(attention_digest_notes_to_drop(&pending, &[p2], None), [1, 3], "drop a digest for a group with no waiting work");
    }

    #[test]
    fn each_unanswered_case_uses_the_shared_schedule_with_an_injected_clock() {
        let cases = [
            ("in_review", false, Some("all_reviewers_busy"), false, Some("Reviews waiting")),
            ("todo", false, Some("not_listening"), false, Some("Todo not picked up")),
            ("stalled", false, None, false, Some("Stalled work")),
            ("in_review", true, None, false, Some("Blocked hand-ins")),
            ("todo", false, Some("limited"), false, Some("Waiting on a limited agent")),
            ("in_progress", false, None, true, Some("Waiting on a limited agent")),
            ("blocked", false, None, false, None),
            ("in_progress", false, None, false, None),
        ];
        for (index, (status, blocked, reason, paused, expected)) in cases.into_iter().enumerate() {
            let section = attention_section(status, blocked, reason, paused);
            assert_eq!(section, expected, "status={status}, reason={reason:?}");
            if let Some(section) = section {
                let mut schedule = AttentionDigestSchedule::default();
                let item = [digest_item(index as i64, "T-1", section, 50.0, "reason")];
                assert!(!attention_digest_due(&mut schedule, 59.0, 10, 2, 40, &item), "{section} before first wait");
                assert!(attention_digest_due(&mut schedule, 60.0, 10, 2, 40, &item), "{section} at first wait");
            }
        }
    }

    #[test]
    fn blocked_and_limited_digest_reasons_are_explicit() {
        let waiting = Waiting { reason: "pinned_limited".into(), role: "reviewer".into(), agent: Some("rev-1".into()), ..Default::default() };
        assert!(attention_reason("Blocked hand-ins", Some(&waiting), None, None).contains("blocked hand-in is waiting for an answer"));
        assert!(attention_reason("Waiting on a limited agent", Some(&waiting), None, None).contains("pinned agent rev-1 is limited"));
        assert!(attention_reason("Stalled work", None, Some("dev-1"), None).contains("dev-1 has not answered the ping"));
    }

    type Chain = HashMap<i64, (Option<String>, Option<i64>)>;

    fn chain(entries: &[(i64, Option<&str>, Option<i64>)]) -> Chain {
        entries.iter().map(|(n, own, parent)| (*n, (own.map(str::to_string), *parent))).collect()
    }

    #[test]
    fn an_items_own_owner_wins_over_its_ancestors() {
        let c = chain(&[(3, Some("qa"), Some(2)), (2, Some("lead"), None)]);
        assert_eq!(inherited_owner(&c, 3), (Some("qa".into()), None));
    }

    #[test]
    fn an_inherited_owner_comes_from_the_nearest_ancestor_and_is_named() {
        let c = chain(&[(4, None, Some(3)), (3, None, Some(2)), (2, Some("lead"), Some(1)), (1, Some("root"), None)]);
        assert_eq!(inherited_owner(&c, 4), (Some("lead".into()), Some("T-2".into())));
    }

    #[test]
    fn an_item_with_no_owner_on_its_chain_has_none() {
        let c = chain(&[(2, None, Some(1)), (1, None, None)]);
        assert_eq!(inherited_owner(&c, 2), (None, None));
    }

    #[test]
    fn a_cycle_in_the_chain_stops_instead_of_looping() {
        let c = chain(&[(1, None, Some(2)), (2, None, Some(1))]);
        assert_eq!(inherited_owner(&c, 1), (None, None));
    }

    #[test]
    fn a_model_or_effort_is_trimmed_and_limited_in_length_and_characters() {
        assert_eq!(normalize_value("the effort", "  high ").unwrap(), "high");
        assert_eq!(normalize_value("the model", &"m".repeat(40)).unwrap().len(), 40);
        assert!(normalize_value("the model", &"m".repeat(41)).is_err());
        assert!(normalize_value("the model", "   ").is_err());
        assert!(normalize_value("the effort", "hi\nthere").is_err(), "no control characters");
    }

    #[test]
    fn a_new_items_reviewer_role_is_the_given_one_or_else_its_owner_marked_as_a_default() {
        assert_eq!(reviewer_for_new(Some("qa"), Some("lead")), (Some("qa".into()), false));
        assert_eq!(reviewer_for_new(None, Some("lead")), (Some("lead".into()), true));
        assert_eq!(reviewer_for_new(None, None), (None, false));
    }

    #[test]
    fn reopen_preserves_history_rating_and_metadata_and_routes_back_to_last_worker() {
        let mut db = Db::open(":memory:").unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        db.register(Some("arch-1"), "p1", "architect").unwrap();
        let mut item = nt("p1", "Fix regression", "dev");
        item.tags = Some(vec!["urgent".into()]);
        item.agent = Some("dev-1".into());
        item.reviewer_role = Some("architect".into());
        item.reviewer_agent = Some("arch-1".into());
        let item = db.create_task(item).unwrap();
        db.claim_for("dev-1").unwrap();
        db.start(&item.id, "dev-1", "main", "/work").unwrap();
        db.complete(&item.id, "dev-1", "first implementation").unwrap();
        db.reject(&item.id, "needs one more correction").unwrap();
        db.claim_for("dev-1").unwrap();
        db.start(&item.id, "dev-1", "main", "/work").unwrap();
        db.complete(&item.id, "dev-1", "corrected implementation").unwrap();
        db.approve_as_with_rating(&item.id, None, Some("approved"), false, Some(8), Some("good" )).unwrap();
        let segments_before_reopen = db.get_task(&item.id).unwrap().0.cost.as_ref().unwrap().segments.len();

        let reopened = db.reopen(&item.id, "regression remains", false, Some("arch-1")).unwrap();
        assert_eq!(reopened.task.status, "todo");
        assert_eq!(reopened.task.title, item.title);
        assert_eq!(reopened.task.description, item.description);
        assert_eq!(reopened.task.acceptance, item.acceptance);
        assert_eq!(reopened.task.points, item.points);
        assert_eq!(reopened.task.assignee_role, item.assignee_role);
        assert_eq!(reopened.task.tags, item.tags);
        assert_eq!(reopened.task.agent_id, item.agent_id);
        assert_eq!(reopened.task.reviewer_agent_id, item.reviewer_agent_id);
        assert!(reopened.task.return_to_id.is_some());
        assert_eq!(reopened.task.rating, Some(8.0));
        assert_eq!(reopened.task.review_rounds, 1);
        assert_eq!(reopened.task.cost.as_ref().unwrap().segments.len(), segments_before_reopen);
        assert!(reopened.task.finished_at.is_none());
        let (_, events) = db.get_task(&item.id).unwrap();
        assert_eq!(events.iter().filter(|e| e.kind == "reopened").count(), 1);
        assert!(events.iter().any(|e| e.kind == "completed" && e.text.as_deref() == Some("first implementation")));
        assert!(events.last().unwrap().text.as_deref().unwrap().starts_with("regression remains"));
        let indexed: bool = db.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM task_search WHERE task_search MATCH 'regression' AND rowid = ?1)",
            [parse_num(&item.id).unwrap()],
            |r| r.get(0),
        ).unwrap();
        assert!(indexed, "reopen reasons remain searchable");
        db.claim_for("dev-1").unwrap();
        db.start(&item.id, "dev-1", "main", "/work").unwrap();
        db.complete(&item.id, "dev-1", "corrected implementation").unwrap();
        let approved_again = db.approve_as_with_rating(&item.id, None, Some("approved again"), false, None, None).unwrap();
        assert_eq!(approved_again.status, "done");
        assert_eq!(approved_again.rating, Some(8.0));
        assert_eq!(approved_again.review_rounds, 1);
        assert!(approved_again.finished_at.is_some());
    }

    #[test]
    fn reopen_to_backlog_requires_a_reason_and_refuses_ineligible_items() {
        let mut db = Db::open(":memory:").unwrap();
        let done = db.create_task(nt("p1", "Done", "dev")).unwrap();
        db.conn.execute("UPDATE tasks SET status = 'done' WHERE num = ?1", [parse_num(&done.id).unwrap()]).unwrap();
        let reopened = db.reopen(&done.id, "", true, None).unwrap_err();
        assert!(reopened.to_string().contains("reason"));
        assert_eq!(db.reopen(&done.id, "needs more work", true, None).unwrap().task.status, "backlog");

        let cancelled = db.create_task(nt("p1", "Cancelled", "dev")).unwrap();
        db.conn.execute("UPDATE tasks SET status = 'cancelled' WHERE num = ?1", [parse_num(&cancelled.id).unwrap()]).unwrap();
        assert!(db.reopen(&cancelled.id, "again", false, None).unwrap_err().to_string().contains("final"));
        for status in ["todo", "backlog", "blocked", "in_progress", "in_review", "reviewing", "stalled"] {
            let item = db.create_task(nt("p1", status, "dev")).unwrap();
            db.conn.execute("UPDATE tasks SET status = ?2 WHERE num = ?1", params![parse_num(&item.id).unwrap(), status]).unwrap();
            let error = db.reopen(&item.id, "again", false, None).unwrap_err().to_string();
            assert!(error.contains(status) && error.contains("done"), "{status}: {error}");
        }

        for kind in ["epic", "feature", "story"] {
            let mut container = nt("p1", kind, "dev");
            container.kind = Some(kind.into());
            container.points = None;
            let container = db.create_task(container).unwrap();
            db.conn.execute("UPDATE tasks SET status = 'done' WHERE num = ?1", [parse_num(&container.id).unwrap()]).unwrap();
            assert!(db.reopen(&container.id, "again", false, None).unwrap_err().to_string().contains("container"));
        }
    }

    #[test]
    fn reopen_authorizes_person_or_same_project_owner_role_and_lists_active_dependents() {
        let mut db = Db::open(":memory:").unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        db.register(Some("arch-1"), "p1", "architect").unwrap();
        db.register(Some("arch-p2"), "p2", "architect").unwrap();
        db.register(Some("reviewer-1"), "p1", "reviewer").unwrap();
        let done = db.create_task(nt("p1", "Done", "dev")).unwrap();
        db.conn.execute("UPDATE tasks SET status = 'done' WHERE num = ?1", [parse_num(&done.id).unwrap()]).unwrap();
        let mut waiting = nt("p1", "Waiting", "dev");
        waiting.depends_on = Some(vec![done.id.clone()]);
        let waiting = db.create_task(waiting).unwrap();
        let mut active = Vec::new();
        for (index, status) in ["in_progress", "in_review", "reviewing", "done"].into_iter().enumerate() {
            let mut dependent = nt("p1", &format!("Already {status} {index}"), "dev");
            dependent.depends_on = Some(vec![done.id.clone()]);
            let dependent = db.create_task(dependent).unwrap();
            db.conn
                .execute(
                    "UPDATE tasks SET status = ?2, holder = 'dev-1', worker = 'dev-1' WHERE num = ?1",
                    params![parse_num(&dependent.id).unwrap(), status],
                )
                .unwrap();
            active.push((dependent.id, status));
        }

        assert!(db.reopen(&done.id, "reason", false, Some("reviewer-1")).unwrap_err().to_string().contains("owner role"));
        assert!(db.reopen(&done.id, "reason", false, Some("arch-p2")).unwrap_err().to_string().contains("owner role"));
        let reopened = db.reopen(&done.id, "reason", false, Some("arch-1")).unwrap();
        assert_eq!(reopened.task.status, "todo");
        assert_eq!(reopened.unchanged_dependents.len(), active.len());
        for (id, status) in &active {
            assert!(reopened.unchanged_dependents.iter().any(|d| &d.id == id && d.status == *status));
        }
        assert_eq!(db.get_task(&waiting.id).unwrap().0.status, "blocked");
        let (_, events) = db.get_task(&done.id).unwrap();
        assert!(events.last().unwrap().text.as_deref().unwrap().contains("4 active dependents"));
    }

    #[test]
    fn reopening_a_child_recomputes_container_rollup_until_it_is_approved_again() {
        let mut db = Db::open(":memory:").unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        let mut story = nt("p1", "Story", "dev");
        story.kind = Some("story".into());
        story.points = None;
        let story = db.create_task(story).unwrap();
        let mut child = nt("p1", "Child", "dev");
        child.parent = Some(story.id.clone());
        let child = db.create_task(child).unwrap();
        db.conn.execute("UPDATE tasks SET status = 'done' WHERE num = ?1", [parse_num(&child.id).unwrap()]).unwrap();
        assert_eq!(db.get_task(&story.id).unwrap().0.status, "done");

        db.reopen(&child.id, "corrective work", false, None).unwrap();
        assert_eq!(db.get_task(&story.id).unwrap().0.status, "in_progress");
        db.claim_for("dev-1").unwrap();
        db.start(&child.id, "dev-1", "main", "/work").unwrap();
        db.complete(&child.id, "dev-1", "fixed").unwrap();
        assert_eq!(db.approve(&child.id, None).unwrap().status, "done");
        assert_eq!(db.get_task(&story.id).unwrap().0.status, "done");
    }

    #[test]
    fn reopened_work_prefers_its_last_worker_and_falls_back_when_they_are_busy() {
        let mut db = Db::open(":memory:").unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        db.register(Some("dev-2"), "p1", "dev").unwrap();
        let item = db.create_task(nt("p1", "Done", "dev")).unwrap();
        db.conn.execute("UPDATE tasks SET status = 'done', worker = 'dev-1' WHERE num = ?1", [parse_num(&item.id).unwrap()]).unwrap();
        let reopened = db.reopen(&item.id, "again", false, None).unwrap();
        let picked = db.claim_for("dev-1").unwrap().unwrap();
        assert_eq!(picked.id, reopened.task.id);

        let mut db = Db::open(":memory:").unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        db.register(Some("dev-2"), "p1", "dev").unwrap();
        let item = db.create_task(nt("p1", "Done", "dev")).unwrap();
        db.conn.execute("UPDATE tasks SET status = 'done', worker = 'dev-1' WHERE num = ?1", [parse_num(&item.id).unwrap()]).unwrap();
        db.reopen(&item.id, "again", false, None).unwrap();
        let busy = db.create_task(nt("p1", "Busy", "dev")).unwrap();
        db.conn.execute("UPDATE tasks SET status = 'in_progress', holder = 'dev-1' WHERE num = ?1", [parse_num(&busy.id).unwrap()]).unwrap();
        let picked = db.claim_for("dev-2").unwrap().unwrap();
        assert_eq!(picked.id, item.id);
    }

    #[test]
    fn concurrent_reopen_and_rating_leave_one_consistent_state() {
        let path = std::env::temp_dir().join(format!(
            "drtasks-reopen-race-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let path = path.to_string_lossy().into_owned();
        let mut seed = Db::open(&path).unwrap();
        let item = seed.create_task(nt("p1", "Done", "dev")).unwrap();
        seed.conn.execute("UPDATE tasks SET status = 'done' WHERE num = ?1", [parse_num(&item.id).unwrap()]).unwrap();
        drop(seed);

        let mut left = Db::open(&path).unwrap();
        let mut right = Db::open(&path).unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(3));
        let (tx, rx) = std::sync::mpsc::channel();
        let reopen_barrier = barrier.clone();
        let reopen_tx = tx.clone();
        let id = item.id.clone();
        let rate_id = item.id.clone();
        let reopen_thread = std::thread::spawn(move || {
            reopen_barrier.wait();
            reopen_tx.send(("reopen", left.reopen(&id, "corrective work", false, None).map(|r| r.task.status).map_err(|e| e.to_string()))).unwrap();
        });
        let rate_barrier = barrier.clone();
        let rate_thread = std::thread::spawn(move || {
            rate_barrier.wait();
            tx.send(("rate", right.rate(&rate_id, 8, None, None).map(|t| t.rating.map(|r| r.to_string()).unwrap_or_else(|| "None".into())).map_err(|e| e.to_string()))).unwrap();
        });
        barrier.wait();
        let mut outcomes = Vec::new();
        outcomes.push(rx.recv_timeout(std::time::Duration::from_secs(10)).expect("reopen/rate operation timed out"));
        outcomes.push(rx.recv_timeout(std::time::Duration::from_secs(10)).expect("reopen/rate operation timed out"));
        reopen_thread.join().unwrap();
        rate_thread.join().unwrap();
        assert!(outcomes.iter().any(|(operation, result)| *operation == "reopen" && result.as_deref() == Ok("todo")), "{outcomes:?}");
        let check = Db::open(&path).unwrap();
        let task = check.get_task(&item.id).unwrap().0;
        assert_eq!(task.status, "todo");
        let rating_succeeded = outcomes.iter().any(|(operation, result)| *operation == "rate" && result.as_deref() == Ok("8"));
        assert_eq!(task.rating == Some(8.0), rating_succeeded);
        drop(check);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{path}-wal"));
        let _ = std::fs::remove_file(format!("{path}-shm"));
    }
}
