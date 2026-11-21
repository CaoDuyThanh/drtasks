//! Settings of the ping rules, read from the environment.
//!
//! - `DRTASKS_PING_AFTER_SECS` (default 3600): how long an item may run without an agent response
//!   before the server pings the holder, and the interval between repeated pings.
//!   `DRTASKS_STALL_SECS` is read as a deprecated alias when the new name is not set.
//! - `DRTASKS_PING_TIMEOUT_SECS` (default 600): how long a ping may stay unanswered before the
//!   item counts as `stalled`.
//! - `DRTASKS_PING_CHECK_SECS` (default 30): how often the background timer looks for due pings.
//! - `DRTASKS_MAX_ATTACHMENT_BYTES` (default 10 MiB): the largest file one attachment may be.
//! - `DRTASKS_MAX_ATTACHMENTS_PER_ITEM` (default 20): how many files one item may have.
//! - `DRTASKS_MAX_ATTACHMENT_TOTAL_BYTES` (default 1 GiB): everything the server stores as
//!   attachments (the data volume may be nearly full).
//! - `DRTASKS_ACK_SECS` (default 600): how long a picked task or review may stay without a `hold`,
//!   `start` or `progress` of its session before it goes back to the queue.
//! - `DRTASKS_PIN_WAIT_SECS` (default 7200): how long a task waits for its pinned agent while that
//!   agent is limited, before the pin is dropped.
//! - `DRTASKS_LIMIT_DEFAULT_SECS` (default 3600): how long a session is limited when the end of its
//!   limit is not known.
//! - `DRTASKS_REVIEW_WAIT_SECS` (default 1800, 0 = off): the first wait before the owner role gets
//!   a digest of unattended work (queued, stalled, blocked-answer and limited-agent items).
//! - `DRTASKS_REVIEW_BACKOFF_FACTOR` (default 2, at least 2): the whole-number multiplier for the next digest delay.
//! - `DRTASKS_REVIEW_BACKOFF_CAP_SECS` (default 86400): the maximum delay between digests.
//! - `DRTASKS_REVIEW_OVERRIDE` (default 1): 1 = the owner role may decide a review it does not hold,
//!   with `--override` and a comment; 0 = only the reviewer that holds a review decides it.

#[derive(Debug, Clone, PartialEq)]
pub struct PingSettings {
    pub after_secs: i64,
    pub timeout_secs: i64,
    pub check_secs: u64,
    /// Set when the deprecated `DRTASKS_STALL_SECS` was used: a line for the server log.
    pub deprecation_notice: Option<String>,
}

fn number(get: &impl Fn(&str) -> Option<String>, name: &str) -> Result<Option<i64>, String> {
    match get(name).map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) {
        None => Ok(None),
        Some(v) => match v.parse::<i64>() {
            Ok(n) if n >= 1 => Ok(Some(n)),
            _ => Err(format!("{name} must be a whole number of seconds, at least 1")),
        },
    }
}

impl PingSettings {
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<PingSettings, String> {
        let mut deprecation_notice = None;
        let after_secs = match number(&get, "DRTASKS_PING_AFTER_SECS")? {
            Some(n) => n,
            None => match number(&get, "DRTASKS_STALL_SECS")? {
                Some(n) => {
                    deprecation_notice = Some(
                        "DRTASKS_STALL_SECS is deprecated: it is used as DRTASKS_PING_AFTER_SECS; \
                         rename it in the environment or the compose file"
                            .to_string(),
                    );
                    n
                }
                None => 3600,
            },
        };
        Ok(PingSettings {
            after_secs,
            timeout_secs: number(&get, "DRTASKS_PING_TIMEOUT_SECS")?.unwrap_or(600),
            check_secs: number(&get, "DRTASKS_PING_CHECK_SECS")?.unwrap_or(30) as u64,
            deprecation_notice,
        })
    }
}

/// The limits of attachments.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AttachmentLimits {
    pub max_file_bytes: u64,
    pub max_per_item: u64,
    pub max_total_bytes: u64,
}

impl Default for AttachmentLimits {
    fn default() -> Self {
        AttachmentLimits { max_file_bytes: 10 * 1024 * 1024, max_per_item: 20, max_total_bytes: 1024 * 1024 * 1024 }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AttachmentSettings {
    pub limits: AttachmentLimits,
}

fn count(get: &impl Fn(&str) -> Option<String>, name: &str, default: u64) -> Result<u64, String> {
    match get(name).map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) {
        None => Ok(default),
        Some(v) => match v.parse::<u64>() {
            Ok(n) if n >= 1 => Ok(n),
            _ => Err(format!("{name} must be a whole number, at least 1")),
        },
    }
}

impl AttachmentSettings {
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<AttachmentSettings, String> {
        let d = AttachmentLimits::default();
        Ok(AttachmentSettings {
            limits: AttachmentLimits {
                max_file_bytes: count(&get, "DRTASKS_MAX_ATTACHMENT_BYTES", d.max_file_bytes)?,
                max_per_item: count(&get, "DRTASKS_MAX_ATTACHMENTS_PER_ITEM", d.max_per_item)?,
                max_total_bytes: count(&get, "DRTASKS_MAX_ATTACHMENT_TOTAL_BYTES", d.max_total_bytes)?,
            },
        })
    }
}

/// The rules for usage limits (see the README, "Usage limits").
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LimitSettings {
    pub ack_secs: i64,
    pub pin_wait_secs: i64,
    pub default_secs: i64,
}

impl Default for LimitSettings {
    fn default() -> Self {
        LimitSettings { ack_secs: 600, pin_wait_secs: 7200, default_secs: 3600 }
    }
}

impl LimitSettings {
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<LimitSettings, String> {
        let d = LimitSettings::default();
        Ok(LimitSettings {
            ack_secs: number(&get, "DRTASKS_ACK_SECS")?.unwrap_or(d.ack_secs),
            pin_wait_secs: number(&get, "DRTASKS_PIN_WAIT_SECS")?.unwrap_or(d.pin_wait_secs),
            default_secs: number(&get, "DRTASKS_LIMIT_DEFAULT_SECS")?.unwrap_or(d.default_secs),
        })
    }
}

/// How long a Codex session stays reachable after its last heartbeat (DRTASKS_CODEX_HEARTBEAT_SECS).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CodexSettings {
    /// Seconds after the last heartbeat of the host bridge that the session still counts as reachable.
    pub heartbeat_timeout_secs: f64,
}

impl Default for CodexSettings {
    fn default() -> Self {
        CodexSettings { heartbeat_timeout_secs: 30.0 }
    }
}

impl CodexSettings {
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<CodexSettings, String> {
        let d = CodexSettings::default();
        let heartbeat_timeout_secs = match get("DRTASKS_CODEX_HEARTBEAT_SECS").map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) {
            None => d.heartbeat_timeout_secs,
            Some(v) => match v.parse::<f64>() {
                Ok(n) if n.is_finite() && n > 0.0 && n <= 3600.0 => n,
                _ => return Err("DRTASKS_CODEX_HEARTBEAT_SECS must be a number of seconds above 0 and at most 3600".to_string()),
            },
        };
        Ok(CodexSettings { heartbeat_timeout_secs })
    }
}

/// The rules for a review that no reviewer can take (see the README, "Reviewer availability").
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReviewSettings {
    /// Seconds a review may wait for a reviewer before its owner-role digest. 0: off.
    pub wait_secs: i64,
    /// Whole-number multiplier for the next digest delay.
    pub backoff_factor: i64,
    /// Maximum seconds between repeated digests.
    pub backoff_cap_secs: i64,
    /// Whether the owner role may decide a review it does not hold, with `--override` (DRTASKS_REVIEW_OVERRIDE).
    pub override_allowed: bool,
}

impl Default for ReviewSettings {
    fn default() -> Self {
        ReviewSettings { wait_secs: 1800, backoff_factor: 2, backoff_cap_secs: 86_400, override_allowed: true }
    }
}

impl ReviewSettings {
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<ReviewSettings, String> {
        let d = ReviewSettings::default();
        let wait_secs = match get("DRTASKS_REVIEW_WAIT_SECS").map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) {
            None => d.wait_secs,
            Some(v) => match v.parse::<i64>() {
                Ok(n) if n >= 0 => n,
                _ => return Err("DRTASKS_REVIEW_WAIT_SECS must be a whole number of seconds, 0 or more".to_string()),
            },
        };
        let backoff_factor = match number(&get, "DRTASKS_REVIEW_BACKOFF_FACTOR")? {
            None => d.backoff_factor,
            Some(n) if n >= 2 => n,
            Some(_) => return Err("DRTASKS_REVIEW_BACKOFF_FACTOR must be a whole number of at least 2".to_string()),
        };
        let backoff_cap_secs = match number(&get, "DRTASKS_REVIEW_BACKOFF_CAP_SECS")? {
            None => d.backoff_cap_secs,
            Some(n) => n,
        };
        if wait_secs > 0 && backoff_cap_secs < wait_secs {
            return Err("DRTASKS_REVIEW_BACKOFF_CAP_SECS must be at least DRTASKS_REVIEW_WAIT_SECS".to_string());
        }
        let override_allowed = match get("DRTASKS_REVIEW_OVERRIDE").map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) {
            None => d.override_allowed,
            Some(v) if v == "1" => true,
            Some(v) if v == "0" => false,
            Some(_) => return Err("DRTASKS_REVIEW_OVERRIDE must be 0 or 1".to_string()),
        };
        Ok(ReviewSettings { wait_secs, backoff_factor, backoff_cap_secs, override_allowed })
    }
}

/// Plain unit tests of the settings parsing (T-80): no server, no process.
#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> + 'static {
        move |k: &str| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
    }

    #[test]
    fn the_review_settings_are_read_from_the_environment_with_their_defaults() {
        let none = |_: &str| None::<String>;
        assert_eq!(ReviewSettings::from_env(none).unwrap(), ReviewSettings { wait_secs: 1800, backoff_factor: 2, backoff_cap_secs: 86_400, override_allowed: true });
        assert_eq!(ReviewSettings::from_env(env(&[("DRTASKS_REVIEW_WAIT_SECS", "0")])).unwrap().wait_secs, 0);
        let s = ReviewSettings::from_env(env(&[("DRTASKS_REVIEW_WAIT_SECS", "90"), ("DRTASKS_REVIEW_BACKOFF_FACTOR", "3"), ("DRTASKS_REVIEW_BACKOFF_CAP_SECS", "900")])).unwrap();
        assert_eq!(s, ReviewSettings { wait_secs: 90, backoff_factor: 3, backoff_cap_secs: 900, override_allowed: true });
        assert!(ReviewSettings::from_env(env(&[("DRTASKS_REVIEW_WAIT_SECS", "-1")])).is_err());
        assert!(ReviewSettings::from_env(env(&[("DRTASKS_REVIEW_WAIT_SECS", "soon")])).is_err());
        assert!(ReviewSettings::from_env(env(&[("DRTASKS_REVIEW_BACKOFF_FACTOR", "1")])).is_err());
        assert!(ReviewSettings::from_env(env(&[("DRTASKS_REVIEW_BACKOFF_CAP_SECS", "89")])).is_err(), "cap cannot be below a nonzero first wait");
    }

    #[test]
    fn the_codex_heartbeat_timeout_is_read_from_the_environment() {
        assert_eq!(CodexSettings::from_env(|_| None).unwrap().heartbeat_timeout_secs, 30.0);
        let s = CodexSettings::from_env(env(&[("DRTASKS_CODEX_HEARTBEAT_SECS", "12.5")])).unwrap();
        assert_eq!(s.heartbeat_timeout_secs, 12.5);
        for bad in ["0", "-3", "soon", "9999"] {
            let r = CodexSettings::from_env(|k| (k == "DRTASKS_CODEX_HEARTBEAT_SECS").then(|| bad.to_string()));
            assert!(r.is_err(), "{bad} is refused");
        }
    }
}
