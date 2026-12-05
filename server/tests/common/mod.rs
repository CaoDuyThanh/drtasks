#![allow(dead_code)] // each test program uses a different part of this module
//! Shared by the server test programs that run requests in the background (`mod common;`). A
//! long-poll (`/api/wait`, `/api/hold`) that never answers fails its test after `DEADLINE` instead
//! of hanging the run.

use std::future::Future;
use std::time::Duration;

/// The longest a test waits for one background request to answer.
pub const DEADLINE: Duration = Duration::from_secs(20);

/// Remove the latest migration additions when a test starts from a current database and then
/// deliberately rewinds it to model an older schema version.
pub fn strip_identity_migration(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    conn.execute_batch("DROP TRIGGER IF EXISTS task_search_reopened; DROP TRIGGER IF EXISTS tasks_session_ids; DROP TRIGGER IF EXISTS tasks_session_ids_update; DROP TRIGGER IF EXISTS task_events_session_ids; DROP TRIGGER IF EXISTS work_segments_session_ids; DROP TRIGGER IF EXISTS task_notes_recipient_ids; DROP INDEX IF EXISTS tasks_holder_id; DROP INDEX IF EXISTS tasks_reviewer_id; DROP INDEX IF EXISTS tasks_agent_id; DROP INDEX IF EXISTS tasks_reviewer_agent_id; DROP INDEX IF EXISTS task_notes_recipient_id; DROP INDEX IF EXISTS task_events_session_id; DROP INDEX IF EXISTS work_segments_session_id; DROP INDEX IF EXISTS sessions_session_id; DROP INDEX IF EXISTS sessions_active; DROP TABLE IF EXISTS session_native_aliases; DROP TABLE IF EXISTS session_natives;")?;
    for (table, column) in [
        ("tasks", "holder_id"), ("tasks", "worker_id"), ("tasks", "reviewer_id"), ("tasks", "agent_id"),
        ("tasks", "reviewer_agent_id"), ("tasks", "return_to_id"), ("tasks", "created_by_id"),
        ("task_events", "session_id"), ("work_segments", "session_id"), ("task_notes", "recipient_id"),
        ("sessions", "retired_at"), ("sessions", "derived_from"), ("sessions", "session_id"),
        ("tasks", "received_at"), ("tasks", "rating_comment"), ("tasks", "rating"),
    ] {
        let exists: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)", [table], |r| r.get(0))?;
        if exists { conn.execute(&format!("ALTER TABLE {table} DROP COLUMN {column}"), [])?; }
    }
    Ok(())
}

/// `fut`, with the deadline: it panics, naming the deadline, when the request has not answered.
pub async fn within<F: Future>(fut: F) -> F::Output {
    match tokio::time::timeout(DEADLINE, fut).await {
        Ok(out) => out,
        Err(_) => panic!("a background request did not answer within {} s", DEADLINE.as_secs()),
    }
}
