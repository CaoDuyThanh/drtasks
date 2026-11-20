//! Quota per provider account (T-93): the rules that decide what a reading of an account's 5-hour or
//! weekly window says now. Plain functions over numbers: the database and the clock are outside.
//!
//! A reading is pushed from the host (numbers only); it is `fresh` while it is younger than the stale
//! setting, `stale` once it is older, `reset` once the window's `resets_at` has passed (the old percent is
//! then not shown as current), and `unknown` when there is no reading at all. Unknown is never 0.

/// The windows an account has: the five-hour window and the weekly one.
pub const WINDOWS: [&str; 2] = ["5h", "weekly"];

/// What a reading says now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    Fresh,
    Stale,
    Reset,
    Unknown,
}

impl Freshness {
    pub fn as_str(self) -> &'static str {
        match self {
            Freshness::Fresh => "fresh",
            Freshness::Stale => "stale",
            Freshness::Reset => "reset",
            Freshness::Unknown => "unknown",
        }
    }
}

/// A stored reading of one window, in epoch seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    /// When it was taken (or pushed).
    pub updated_at: f64,
    /// When the window resets, when the source says so.
    pub resets_at: Option<f64>,
}

/// The state of a reading at `now`. Reset wins over stale: once the window has reset, the old percent
/// means nothing, however old the reading. A reading exactly `stale_secs` old is still fresh; older is stale.
pub fn freshness(reading: Option<Reading>, now: f64, stale_secs: f64) -> Freshness {
    let Some(r) = reading else { return Freshness::Unknown };
    if r.resets_at.is_some_and(|reset| now >= reset) {
        return Freshness::Reset;
    }
    if now - r.updated_at > stale_secs {
        return Freshness::Stale;
    }
    Freshness::Fresh
}

/// A window name as the person types it: `5h` or `weekly`.
pub fn window_ok(window: &str) -> bool {
    WINDOWS.contains(&window)
}

/// A percentage of the window that was used: a number from 0 to 100, both included.
pub fn percent_ok(used: f64) -> bool {
    used.is_finite() && (0.0..=100.0).contains(&used)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STALE: f64 = 900.0;
    const NOW: f64 = 1_000_000.0;

    fn reading(age: f64, resets_in: Option<f64>) -> Option<Reading> {
        Some(Reading { updated_at: NOW - age, resets_at: resets_in.map(|s| NOW + s) })
    }

    #[test]
    fn no_reading_is_unknown_never_zero() {
        assert_eq!(freshness(None, NOW, STALE), Freshness::Unknown);
        assert_eq!(Freshness::Unknown.as_str(), "unknown");
    }

    #[test]
    fn a_recent_reading_is_fresh() {
        assert_eq!(freshness(reading(0.0, None), NOW, STALE), Freshness::Fresh);
        assert_eq!(freshness(reading(60.0, Some(3600.0)), NOW, STALE), Freshness::Fresh);
    }

    #[test]
    fn the_stale_boundary_is_fresh_one_second_later_is_stale() {
        assert_eq!(freshness(reading(STALE, None), NOW, STALE), Freshness::Fresh, "exactly the setting is still fresh");
        assert_eq!(freshness(reading(STALE + 1.0, None), NOW, STALE), Freshness::Stale);
        assert_eq!(freshness(reading(STALE + 1.0, None), NOW, STALE).as_str(), "stale");
    }

    #[test]
    fn a_passed_reset_is_reset_at_the_boundary_and_beyond_however_old_the_reading() {
        assert_eq!(freshness(reading(10.0, Some(0.0)), NOW, STALE), Freshness::Reset, "resets_at equal to now has passed");
        assert_eq!(freshness(reading(10.0, Some(-1.0)), NOW, STALE), Freshness::Reset);
        assert_eq!(freshness(reading(5000.0, Some(-1.0)), NOW, STALE), Freshness::Reset, "reset beats stale");
        assert_eq!(freshness(reading(10.0, Some(1.0)), NOW, STALE), Freshness::Fresh, "one second before the reset");
        assert_eq!(freshness(reading(10.0, Some(1.0)), NOW, STALE).as_str(), "fresh");
    }

    #[test]
    fn windows_and_percentages_are_checked() {
        assert!(window_ok("5h") && window_ok("weekly"));
        assert!(!window_ok("monthly") && !window_ok("5H") && !window_ok(""));
        assert!(percent_ok(0.0) && percent_ok(100.0) && percent_ok(42.5));
        assert!(!percent_ok(-0.1) && !percent_ok(100.1) && !percent_ok(f64::NAN) && !percent_ok(f64::INFINITY));
    }
}
