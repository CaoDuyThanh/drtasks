#![allow(dead_code)] // each test program uses a different part of this module
//! Shared by the server test programs that run requests in the background (`mod common;`). A
//! long-poll (`/api/wait`, `/api/hold`) that never answers fails its test after `DEADLINE` instead
//! of hanging the run.

use std::future::Future;
use std::time::Duration;

/// The longest a test waits for one background request to answer.
pub const DEADLINE: Duration = Duration::from_secs(20);

/// `fut`, with the deadline: it panics, naming the deadline, when the request has not answered.
pub async fn within<F: Future>(fut: F) -> F::Output {
    match tokio::time::timeout(DEADLINE, fut).await {
        Ok(out) => out,
        Err(_) => panic!("a background request did not answer within {} s", DEADLINE.as_secs()),
    }
}
