//! The settings of the CLI: every `DRTASKS_*` number can be set in the environment, in
//! `~/.config/drtasks/config` (`DRTASKS_CONFIG` names another file) or left at its default. The
//! environment wins over the file and the file over the default. The file is lines of `KEY=VALUE`;
//! `#` starts a comment and blank lines are fine. A line that is not understood, an unknown key or an
//! invalid value is reported once, with its line number, and ignored: the CLI never fails because of
//! the file. The token is never read from it (the environment or `~/.config/drtasks/token`).

use std::path::PathBuf;
use std::sync::OnceLock;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// A number of seconds (fractions allowed), at least `min`.
    Float { min: f64 },
    /// A whole number, at least `min`.
    Whole { min: u64 },
    /// `1`/`0`, `true`/`false`, `yes`/`no`, `on`/`off`.
    Flag,
    /// An http or https address.
    Url,
}

pub struct Spec {
    pub key: &'static str,
    pub default: &'static str,
    pub kind: Kind,
    pub about: &'static str,
}

/// Every setting of the CLI that can be put in the file, in the order `drtasks config` lists them.
pub const SPECS: &[Spec] = &[
    Spec { key: "DRTASKS_URL", default: "http://127.0.0.1:8787", kind: Kind::Url, about: "where the server is" },
    Spec { key: "DRTASKS_WAIT_SECS", default: "1500", kind: Kind::Whole { min: 1 }, about: "the server's wait window (the CLI adds 60 s to its HTTP timeout)" },
    Spec { key: "DRTASKS_RETRY_SECS", default: "10", kind: Kind::Float { min: 0.01 }, about: "the first pause while the server is unreachable (then 3 and 6 times as long)" },
    Spec { key: "DRTASKS_GIVE_UP_SECS", default: "3600", kind: Kind::Float { min: 0.1 }, about: "how long wait and hold retry an unreachable server before they give up" },
    Spec { key: "DRTASKS_COUNT_SECS", default: "60", kind: Kind::Float { min: 0.05 }, about: "how often hold sends the token counts of its session when they changed" },
    Spec { key: "DRTASKS_TITLE_POLL_SECS", default: "10", kind: Kind::Float { min: 0.05 }, about: "how often wait and hold look at the Claude Code session title" },
    Spec { key: "DRTASKS_BRIDGE_TICK_SECS", default: "10", kind: Kind::Float { min: 0.5 }, about: "how often drtasks bridge checks the Codex sessions and reports the reachable ones" },
    Spec { key: "DRTASKS_BRIDGE_QUOTA_SECS", default: "300", kind: Kind::Float { min: 10.0 }, about: "how often drtasks bridge reads the Codex account's rate limits (a backstop to the notifications)" },
    Spec { key: "DRTASKS_WARM", default: "1", kind: Kind::Flag, about: "wake an idle session shortly before its prompt cache expires (0 turns it off)" },
    Spec { key: "DRTASKS_WARM_MARGIN_SECS", default: "600", kind: Kind::Float { min: 0.0 }, about: "wake it when at most this many seconds of the prompt cache are left" },
    Spec { key: "DRTASKS_WARM_MAX_IDLE_SECS", default: "28800", kind: Kind::Float { min: 0.0 }, about: "stop waking it after this many seconds without any work (8 hours)" },
];

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Default,
    /// The line of the file.
    File(usize),
    Env,
}

#[derive(Debug)]
pub struct Settings {
    entries: Vec<(&'static str, String, Source)>,
    pub warnings: Vec<String>,
    pub file: Option<PathBuf>,
    pub file_found: bool,
}

/// The value as it is kept (trimmed, a flag as `1`/`0`, an address without a trailing slash), or why it is not valid.
pub fn check(kind: Kind, raw: &str) -> Result<String, String> {
    let v = raw.trim();
    match kind {
        Kind::Float { min } => match v.parse::<f64>() {
            Ok(n) if n.is_finite() && n >= min => Ok(v.to_string()),
            _ => Err(format!("'{v}' is not a number of seconds, at least {min}")),
        },
        Kind::Whole { min } => match v.parse::<u64>() {
            Ok(n) if n >= min => Ok(v.to_string()),
            _ => Err(format!("'{v}' is not a whole number, at least {min}")),
        },
        Kind::Flag => match v.to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Ok("1".to_string()),
            "0" | "false" | "no" | "off" => Ok("0".to_string()),
            _ => Err(format!("'{v}' is not 1/0, true/false, yes/no or on/off")),
        },
        Kind::Url => {
            let rest = v.strip_prefix("http://").or_else(|| v.strip_prefix("https://"));
            match rest {
                Some(r) if !r.trim_end_matches('/').is_empty() && !v.contains(char::is_whitespace) => Ok(v.trim_end_matches('/').to_string()),
                _ => Err(format!("'{v}' is not an http:// or https:// address")),
            }
        }
    }
}

fn unquote(v: &str) -> &str {
    let b = v.as_bytes();
    if b.len() >= 2 && ((b[0] == b'"' && b[b.len() - 1] == b'"') || (b[0] == b'\'' && b[b.len() - 1] == b'\'')) {
        &v[1..v.len() - 1]
    } else {
        v
    }
}

impl Settings {
    /// Resolve every setting: `env` is the environment, `file` the path of the file and its text
    /// (`None` text: there is no such file).
    pub fn build(env: &dyn Fn(&str) -> Option<String>, file: Option<(PathBuf, Option<String>)>) -> Settings {
        let (path, text) = match file {
            Some((p, t)) => (Some(p), t),
            None => (None, None),
        };
        let shown = path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "the config file".to_string());
        let mut warnings = Vec::new();
        // key -> (value, line): a later line wins
        let mut from_file: Vec<(&'static str, String, usize)> = Vec::new();
        for (i, raw) in text.as_deref().unwrap_or("").lines().enumerate() {
            let n = i + 1;
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let warn = |msg: String| format!("{shown} line {n}: {msg} (ignored)");
            let Some((key, value)) = line.split_once('=') else {
                warnings.push(warn("not understood, expected KEY=VALUE".to_string()));
                continue;
            };
            let key = key.trim();
            // a comment after the value: ` # ...` (a value never has a space and a hash in it)
            let value = value.split(" #").next().unwrap_or("").trim();
            let value = unquote(value);
            if key == "DRTASKS_TOKEN" {
                warnings.push(warn("DRTASKS_TOKEN is never read from this file (use the environment or ~/.config/drtasks/token)".to_string()));
                continue;
            }
            if key == "DRTASKS_CONFIG" {
                warnings.push(warn("DRTASKS_CONFIG says where the file is, so it cannot be set in it".to_string()));
                continue;
            }
            let Some(spec) = SPECS.iter().find(|s| s.key == key) else {
                warnings.push(if key.is_empty() { warn("not understood, expected KEY=VALUE".to_string()) } else { warn(format!("unknown setting {key}")) });
                continue;
            };
            match check(spec.kind, value) {
                Ok(v) => {
                    from_file.retain(|(k, _, _)| *k != spec.key);
                    from_file.push((spec.key, v, n));
                }
                Err(why) => warnings.push(warn(format!("{key}: {why}"))),
            }
        }
        let entries = SPECS
            .iter()
            .map(|spec| {
                let from_env = env(spec.key).map(|v| v.trim().to_string()).filter(|v| !v.is_empty()).and_then(|v| check(spec.kind, &v).ok());
                if let Some(v) = from_env {
                    return (spec.key, v, Source::Env);
                }
                if let Some((_, v, n)) = from_file.iter().find(|(k, _, _)| *k == spec.key) {
                    return (spec.key, v.clone(), Source::File(*n));
                }
                (spec.key, spec.default.to_string(), Source::Default)
            })
            .collect();
        Settings { entries, warnings, file_found: text.is_some(), file: path }
    }

    fn entry(&self, key: &str) -> &(&'static str, String, Source) {
        self.entries.iter().find(|e| e.0 == key).unwrap_or_else(|| panic!("{key} is not a setting"))
    }

    pub fn string(&self, key: &str) -> &str {
        &self.entry(key).1
    }

    #[cfg(test)]
    pub fn source(&self, key: &str) -> &Source {
        &self.entry(key).2
    }

    pub fn float(&self, key: &str) -> f64 {
        self.string(key).parse().unwrap_or(0.0)
    }

    pub fn whole(&self, key: &str) -> u64 {
        self.string(key).parse().unwrap_or(0)
    }

    pub fn flag(&self, key: &str) -> bool {
        self.string(key) == "1"
    }

    /// One line per setting for `drtasks config`: the value and where it comes from.
    pub fn listing(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|(key, value, source)| {
                let from = match source {
                    Source::Default => "default".to_string(),
                    Source::File(n) => format!("file, line {n}"),
                    Source::Env => "environment".to_string(),
                };
                format!("{key}={value}  ({from})")
            })
            .collect()
    }
}

/// The file the CLI reads: `DRTASKS_CONFIG`, else `~/.config/drtasks/config`.
pub fn config_path() -> Option<PathBuf> {
    let env = |k: &str| std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    env("DRTASKS_CONFIG").map(PathBuf::from).or_else(|| env("HOME").map(|h| PathBuf::from(h).join(".config/drtasks/config")))
}

static GLOBAL: OnceLock<Settings> = OnceLock::new();

/// The settings of this process, built once from the real environment and file. What is wrong in the
/// file is written to stderr once.
pub fn global() -> &'static Settings {
    GLOBAL.get_or_init(|| {
        let file = config_path().map(|p| {
            let text = std::fs::read_to_string(&p).ok();
            (p, text)
        });
        let s = Settings::build(&|k| std::env::var(k).ok(), file);
        for w in &s.warnings {
            eprintln!("drtasks: {w}");
        }
        s
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        move |k| map.get(k).cloned()
    }

    fn build(env_pairs: &[(&str, &str)], file: Option<&str>) -> Settings {
        Settings::build(&env(env_pairs), Some((PathBuf::from("/home/x/.config/drtasks/config"), file.map(String::from))))
    }

    #[test]
    fn every_setting_has_a_default_and_says_where_it_comes_from() {
        let s = build(&[], None);
        assert_eq!(s.string("DRTASKS_URL"), "http://127.0.0.1:8787");
        assert_eq!(s.float("DRTASKS_RETRY_SECS"), 10.0);
        assert_eq!(s.float("DRTASKS_GIVE_UP_SECS"), 3600.0);
        assert_eq!(s.float("DRTASKS_COUNT_SECS"), 60.0);
        assert_eq!(s.float("DRTASKS_TITLE_POLL_SECS"), 10.0);
        assert_eq!(s.whole("DRTASKS_WAIT_SECS"), 1500);
        assert!(s.flag("DRTASKS_WARM"));
        assert_eq!(s.float("DRTASKS_WARM_MARGIN_SECS"), 600.0);
        assert_eq!(s.float("DRTASKS_WARM_MAX_IDLE_SECS"), 28800.0);
        for spec in SPECS {
            assert_eq!(s.source(spec.key), &Source::Default, "{}", spec.key);
        }
        assert!(s.warnings.is_empty());
        assert!(!s.file_found);
    }

    #[test]
    fn the_file_wins_over_the_default_and_the_environment_wins_over_the_file() {
        let file = "# the numbers of this machine\n\nDRTASKS_RETRY_SECS=2\nDRTASKS_GIVE_UP_SECS = 7200\nDRTASKS_WARM_MARGIN_SECS=300\n";
        let s = build(&[("DRTASKS_GIVE_UP_SECS", "99")], Some(file));
        assert!(s.file_found);
        assert_eq!((s.float("DRTASKS_RETRY_SECS"), s.source("DRTASKS_RETRY_SECS")), (2.0, &Source::File(3)));
        assert_eq!((s.float("DRTASKS_GIVE_UP_SECS"), s.source("DRTASKS_GIVE_UP_SECS")), (99.0, &Source::Env), "the environment beats the file (line 4)");
        assert_eq!((s.float("DRTASKS_WARM_MARGIN_SECS"), s.source("DRTASKS_WARM_MARGIN_SECS")), (300.0, &Source::File(5)));
        assert_eq!(s.source("DRTASKS_COUNT_SECS"), &Source::Default);
        assert!(s.warnings.is_empty(), "{:?}", s.warnings);
    }

    #[test]
    fn comments_blank_lines_spaces_quotes_and_inline_comments_are_fine() {
        let file = "\n   # indented comment\n\nDRTASKS_URL = \"http://example.test:9000/\"   # my server\nDRTASKS_WARM=off\nDRTASKS_COUNT_SECS='30'\n\t\n";
        let s = build(&[], Some(file));
        assert!(s.warnings.is_empty(), "{:?}", s.warnings);
        assert_eq!(s.string("DRTASKS_URL"), "http://example.test:9000", "a trailing slash is dropped");
        assert!(!s.flag("DRTASKS_WARM"));
        assert_eq!(s.float("DRTASKS_COUNT_SECS"), 30.0);
    }

    #[test]
    fn a_line_that_is_not_understood_or_has_a_bad_value_is_reported_with_its_number_and_ignored() {
        let file = "DRTASKS_RETRY_SECS=fast\nthis is not a setting\nNOPE_SETTING=1\nDRTASKS_WARM=maybe\nDRTASKS_WAIT_SECS=0\nDRTASKS_GIVE_UP_SECS=-5\nDRTASKS_URL=ftp://x\n=5\nDRTASKS_COUNT_SECS=45\n";
        let s = build(&[], Some(file));
        // every bad line is ignored: the defaults are used, the good one still counts
        assert_eq!(s.float("DRTASKS_RETRY_SECS"), 10.0);
        assert_eq!(s.whole("DRTASKS_WAIT_SECS"), 1500);
        assert_eq!(s.float("DRTASKS_GIVE_UP_SECS"), 3600.0);
        assert!(s.flag("DRTASKS_WARM"));
        assert_eq!(s.string("DRTASKS_URL"), "http://127.0.0.1:8787");
        assert_eq!(s.float("DRTASKS_COUNT_SECS"), 45.0);
        let w = s.warnings.join("\n");
        for (line, needle) in [(1, "DRTASKS_RETRY_SECS"), (2, "KEY=VALUE"), (3, "unknown setting NOPE_SETTING"), (4, "DRTASKS_WARM"), (5, "DRTASKS_WAIT_SECS"), (6, "DRTASKS_GIVE_UP_SECS"), (7, "DRTASKS_URL"), (8, "KEY=VALUE")] {
            assert!(s.warnings.iter().any(|m| m.contains(&format!("line {line}")) && m.contains(needle)), "line {line} {needle}: {w}");
        }
        assert!(s.warnings.iter().all(|m| m.contains("/home/x/.config/drtasks/config") && m.ends_with("(ignored)")), "{w}");
        assert_eq!(s.warnings.len(), 8, "each bad line once: {w}");
    }

    #[test]
    fn the_token_is_never_read_from_the_file_and_the_config_path_cannot_be_set_in_it() {
        let file = "DRTASKS_TOKEN=s3cret-token-value\nDRTASKS_CONFIG=/elsewhere\n";
        let s = build(&[], Some(file));
        let w = s.warnings.join("\n");
        assert!(w.contains("line 1") && w.contains("never read from this file"), "{w}");
        assert!(!w.contains("s3cret-token-value"), "the value is never repeated: {w}");
        assert!(w.contains("line 2") && w.contains("DRTASKS_CONFIG"), "{w}");
        assert!(SPECS.iter().all(|sp| sp.key != "DRTASKS_TOKEN"));
    }

    #[test]
    fn a_later_line_wins_and_an_invalid_environment_value_falls_back_to_the_file() {
        let s = build(&[("DRTASKS_RETRY_SECS", "soon")], Some("DRTASKS_RETRY_SECS=1\nDRTASKS_RETRY_SECS=3\n"));
        assert_eq!((s.float("DRTASKS_RETRY_SECS"), s.source("DRTASKS_RETRY_SECS")), (3.0, &Source::File(2)));
    }

    #[test]
    fn fractions_are_allowed_where_seconds_are_and_whole_numbers_where_the_server_needs_them() {
        let s = build(&[("DRTASKS_RETRY_SECS", "0.1"), ("DRTASKS_GIVE_UP_SECS", "2.5"), ("DRTASKS_WAIT_SECS", "1.5")], None);
        assert_eq!(s.float("DRTASKS_RETRY_SECS"), 0.1);
        assert_eq!(s.float("DRTASKS_GIVE_UP_SECS"), 2.5);
        assert_eq!(s.whole("DRTASKS_WAIT_SECS"), 1500, "1.5 is not a whole number of seconds: ignored");
    }

    #[test]
    fn the_empty_environment_value_is_unset_and_an_unreadable_file_is_just_no_file() {
        let s = build(&[("DRTASKS_RETRY_SECS", "  ")], None);
        assert_eq!(s.source("DRTASKS_RETRY_SECS"), &Source::Default);
        let s = Settings::build(&env(&[]), Some((PathBuf::from("/nonexistent/config"), None)));
        assert!(!s.file_found && s.warnings.is_empty());
        let s = Settings::build(&env(&[]), None);
        assert!(!s.file_found);
    }

    #[test]
    fn the_listing_has_every_setting_in_order_with_its_source() {
        let s = build(&[("DRTASKS_COUNT_SECS", "5")], Some("DRTASKS_RETRY_SECS=2\n"));
        let lines = s.listing();
        assert_eq!(lines.len(), SPECS.len());
        assert!(lines.iter().any(|l| l == "DRTASKS_RETRY_SECS=2  (file, line 1)"), "{lines:?}");
        assert!(lines.iter().any(|l| l == "DRTASKS_COUNT_SECS=5  (environment)"), "{lines:?}");
        assert!(lines.iter().any(|l| l == "DRTASKS_URL=http://127.0.0.1:8787  (default)"), "{lines:?}");
    }
}
