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
