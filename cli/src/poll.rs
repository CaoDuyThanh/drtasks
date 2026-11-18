//! The retry rules of `wait` and `hold`: the CLI asks again and reconnects by itself, so the agent
//! is woken only for real work. A refused connection, a timeout, a dropped connection, an answer
//! that was cut off and a 5xx answer are an OUTAGE: retried silently with pauses of
//! `DRTASKS_RETRY_SECS` (10 s), three times that, then six times that (30 s, 60 s at most), until
//! `DRTASKS_GIVE_UP_SECS` (one hour) of continuous unreachability has passed. Any contact restarts
//! the clock. A 401 or another 4xx cannot be fixed by retrying and is never retried.

use crate::client::Error;
use std::time::{Duration, Instant};

/// Whether an error is an outage (worth retrying) rather than an answer to act on.
pub fn retryable(e: &Error) -> bool {
    match e {
        Error::Unreachable(_) => true,
        // an answer that could not be read: the connection broke while the server was answering
        Error::Other(_) => true,
        Error::Api { status, .. } => *status >= 500,
    }
}

/// Why a polling command ended without an answer.
pub enum Stop {
    /// The server was unreachable for the whole limit (the length of the outage).
    GaveUp(Duration),
    /// An answer that retrying cannot fix: a refusal to act on.
    Refused(Error),
    /// Nothing arrived and the prompt cache of the session is about to expire: end on purpose, so the
    /// agent is woken once and runs `wait` again (see `warm`).
    KeepWarm,
}

/// The pauses between attempts and the give-up clock of one command.
pub struct Backoff {
    base: Duration,
    give_up: Duration,
    first_failure: Option<Instant>,
    failures: u32,
}

impl Backoff {
    pub fn new(base: Duration, give_up: Duration) -> Backoff {
        Backoff { base, give_up, first_failure: None, failures: 0 }
    }

    pub fn from_env() -> Backoff {
        Backoff::new(crate::config::retry_delay(), crate::config::give_up())
    }

    /// The server answered: the clock and the pauses start again.
    pub fn contact(&mut self) {
        self.first_failure = None;
        self.failures = 0;
    }

    /// A failed attempt: `Ok(pause)` to sleep before the next one, `Err(duration)` when the server
    /// has been unreachable for the whole limit (the length of the outage).
    pub fn failure(&mut self) -> Result<Duration, Duration> {
        self.failure_at(Instant::now())
    }

    pub fn failure_at(&mut self, now: Instant) -> Result<Duration, Duration> {
        let first = *self.first_failure.get_or_insert(now);
        let outage = now.saturating_duration_since(first);
        if outage >= self.give_up {
            return Err(outage);
        }
        // 1x, 3x, then 6x the base (10 s, 30 s, 60 s); the last pause never runs past the limit
        let factor = [1u32, 3, 6][(self.failures as usize).min(2)];
        self.failures += 1;
        Ok((self.base * factor).min(self.give_up - outage))
    }
}

/// `1 h`, `1 h 5 min`, `12 min`, `45 s`: how long the server was unreachable.
pub fn outage_text(d: Duration) -> String {
    let secs = d.as_secs();
    if secs >= 3600 {
        let (h, m) = (secs / 3600, (secs % 3600) / 60);
        if m == 0 {
            format!("{h} h")
        } else {
            format!("{h} h {m} min")
        }
    } else if secs >= 60 {
        format!("{} min", secs / 60)
    } else {
        format!("{secs} s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn the_pauses_are_one_three_then_six_times_the_base() {
        let mut b = Backoff::new(Duration::from_secs(10), Duration::from_secs(3600));
        let t0 = Instant::now();
        let mut at = t0;
        let mut pauses = Vec::new();
        for _ in 0..6 {
            let p = b.failure_at(at).unwrap();
            pauses.push(p.as_secs());
            at += p;
        }
        assert_eq!(pauses, [10, 30, 60, 60, 60, 60], "10 s, 30 s, then 60 s at most");
    }

    #[test]
    fn it_gives_up_after_the_limit_of_continuous_failure_and_reports_the_length() {
        let mut b = Backoff::new(ms(100), ms(1000));
        let t0 = Instant::now();
        assert!(b.failure_at(t0).is_ok());
        assert!(b.failure_at(t0 + ms(999)).is_ok(), "just under the limit");
        let gave_up = b.failure_at(t0 + ms(1000)).unwrap_err();
        assert_eq!(gave_up, ms(1000));
        // later calls keep saying so, with the longer outage
        assert_eq!(b.failure_at(t0 + ms(1500)).unwrap_err(), ms(1500));
    }

    #[test]
    fn the_last_pause_is_cut_so_that_the_limit_is_not_overrun() {
        let mut b = Backoff::new(Duration::from_secs(60), Duration::from_secs(100));
        let t0 = Instant::now();
        assert_eq!(b.failure_at(t0).unwrap(), Duration::from_secs(60));
        let p = b.failure_at(t0 + Duration::from_secs(60)).unwrap();
        assert_eq!(p, Duration::from_secs(40), "180 s would pass the 100 s limit: only the rest is slept");
    }

    #[test]
    fn contact_restarts_the_clock_and_the_pauses() {
        let mut b = Backoff::new(ms(100), ms(1000));
        let t0 = Instant::now();
        b.failure_at(t0).unwrap();
        b.failure_at(t0 + ms(900)).unwrap();
        b.contact();
        // 900 ms of outage before the contact does not count any more
        assert_eq!(b.failure_at(t0 + ms(1500)).unwrap(), ms(100), "the first pause again");
        assert!(b.failure_at(t0 + ms(2400)).is_ok(), "900 ms since the new first failure");
        assert!(b.failure_at(t0 + ms(2500)).is_err());
    }

    #[test]
    fn what_is_an_outage_and_what_is_an_answer() {
        assert!(retryable(&Error::Unreachable("refused".into())));
        assert!(retryable(&Error::Other("unreadable answer".into())));
        for status in [500, 502, 503, 504] {
            assert!(retryable(&Error::Api { status, message: String::new() }), "{status}");
        }
        for status in [400, 401, 403, 404, 409, 413] {
            assert!(!retryable(&Error::Api { status, message: String::new() }), "{status}");
        }
    }

    #[test]
    fn the_outage_is_said_in_hours_minutes_or_seconds() {
        assert_eq!(outage_text(Duration::from_secs(3600)), "1 h");
        assert_eq!(outage_text(Duration::from_secs(3600 + 5 * 60 + 12)), "1 h 5 min");
        assert_eq!(outage_text(Duration::from_secs(7200)), "2 h");
        assert_eq!(outage_text(Duration::from_secs(12 * 60 + 3)), "12 min");
        assert_eq!(outage_text(Duration::from_secs(45)), "45 s");
        assert_eq!(outage_text(Duration::from_secs(2)), "2 s");
        assert_eq!(outage_text(Duration::from_millis(2300)), "2 s");
    }
}
