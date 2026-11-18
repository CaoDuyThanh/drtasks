//! The clock of the ping rules. It is the real clock plus an offset that only tests move
//! forward (`advance`), so that "an hour without an answer" can be tested without waiting.

use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Default)]
pub struct Clock {
    offset_ms: AtomicI64,
    /// Tests: the real time (whole seconds, in ms) at which the clock stopped; 0 = it runs.
    frozen_ms: AtomicI64,
}

impl Clock {
    /// Seconds since the Unix epoch, with the offset added.
    pub fn now_epoch(&self) -> f64 {
        let frozen = self.frozen_ms.load(Ordering::Relaxed);
        let real = if frozen != 0 {
            frozen as f64 / 1000.0
        } else {
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64()
        };
        real + self.offset_ms.load(Ordering::Relaxed) as f64 / 1000.0
    }

    /// Stop the clock at the current whole second (tests only): from now on it moves only by
    /// `advance`, so a test needs no real-time margins.
    pub fn freeze(&self) {
        let secs = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
        self.frozen_ms.store(secs * 1000, Ordering::Relaxed);
    }

    /// Move the clock forward by `secs` (tests only; the server never calls this).
    pub fn advance(&self, secs: f64) {
        self.offset_ms.fetch_add((secs * 1000.0).round() as i64, Ordering::Relaxed);
    }
}
