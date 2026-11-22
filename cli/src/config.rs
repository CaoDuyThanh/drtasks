//! Where the CLI finds the server URL and the shared token.

use std::path::PathBuf;
use std::time::Duration;

pub const DEFAULT_URL: &str = "http://127.0.0.1:8787";

#[derive(Debug, Clone)]
pub struct Config {
    pub url: String,
    pub token: String,
}

fn non_empty(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// `~/.config/drtasks/token`, if HOME is known.
pub fn token_file_path() -> Option<PathBuf> {
    let home = non_empty(std::env::var("HOME").ok())?;
    Some(PathBuf::from(home).join(".config/drtasks/token"))
}

/// Pure resolution logic: the env token wins over the token file.
pub fn resolve(
    env_url: Option<String>,
    env_token: Option<String>,
    token_file: Option<PathBuf>,
) -> Result<Config, String> {
    let url = non_empty(env_url)
        .unwrap_or_else(|| DEFAULT_URL.to_string())
        .trim_end_matches('/')
        .to_string();
    let token = non_empty(env_token)
        .or_else(|| non_empty(token_file.and_then(|p| std::fs::read_to_string(p).ok())));
    match token {
        Some(token) => Ok(Config { url, token }),
        None => Err(
            "no token found: set the DRTASKS_TOKEN environment variable or put the token \
             in the file ~/.config/drtasks/token (scripts/init.sh creates it)"
                .to_string(),
        ),
    }
}

pub fn load() -> Result<Config, String> {
    resolve(
        Some(crate::settings::global().string("DRTASKS_URL").to_string()), // environment, file or default
        std::env::var("DRTASKS_TOKEN").ok(),
        token_file_path(),
    )
}

/// The Claude Code session id of the session this process runs in (`CLAUDE_CODE_SESSION_ID`):
/// the stable identity of the session, if Claude Code exposes it.
pub fn session_key() -> Option<String> {
    non_empty(std::env::var("CLAUDE_CODE_SESSION_ID").ok())
}

/// Per-folder identity file for clients that have no provider-native session id. It lives under
/// XDG state (or `~/.local/state`), never in the project tree or the CLI's real config directory.
pub fn folder_session_id_path(folder: &std::path::Path, state_home: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    let base = state_home.filter(|s| !s.trim().is_empty()).map(PathBuf::from)
        .or_else(|| home.filter(|s| !s.trim().is_empty()).map(|s| PathBuf::from(s).join(".local/state")))?;
    let canonical = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    let encoded = canonical.as_os_str().to_string_lossy().as_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>();
    Some(base.join("drtasks/session_ids").join(format!("{encoded}.id")))
}

pub fn read_folder_session_id(path: &std::path::Path) -> Option<String> {
    non_empty(std::fs::read_to_string(path).ok())
}

pub fn write_folder_session_id(path: &std::path::Path, id: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() { std::fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?; }
    std::fs::write(path, format!("{}\n", id.trim())).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn seconds(key: &str) -> Duration {
    Duration::from_secs_f64(crate::settings::global().float(key))
}

/// How often the host bridge checks the Codex sessions and reports the reachable ones
/// (`DRTASKS_BRIDGE_TICK_SECS`, default 10).
pub fn bridge_tick() -> Duration {
    seconds("DRTASKS_BRIDGE_TICK_SECS")
}

/// How often the host bridge reads the Codex account's rate limits as a backstop to the notifications
/// (`DRTASKS_BRIDGE_QUOTA_SECS`, default 300).
pub fn bridge_quota() -> Duration {
    seconds("DRTASKS_BRIDGE_QUOTA_SECS")
}

/// How often a running `wait` or `hold` looks at the Claude Code session title
/// (`DRTASKS_TITLE_POLL_SECS`, default 10, fractions allowed, at least 0.05).
pub fn title_poll() -> Duration {
    seconds("DRTASKS_TITLE_POLL_SECS")
}

/// How often a running `hold` re-reads the token counts of its session and sends them when they
/// changed (`DRTASKS_COUNT_SECS`, default 60, fractions allowed, at least 0.05).
pub fn count_interval() -> Duration {
    seconds("DRTASKS_COUNT_SECS")
}

/// HTTP timeout for `wait`: the server's wait time (`DRTASKS_WAIT_SECS`, default 1500) plus 60 s.
pub fn wait_http_timeout() -> Duration {
    Duration::from_secs(crate::settings::global().whole("DRTASKS_WAIT_SECS") + 60)
}

/// The first pause between attempts while the server is unreachable (`DRTASKS_RETRY_SECS`, default
/// 10, fractions allowed, at least 0.01); the next ones are three and six times as long.
pub fn retry_delay() -> Duration {
    seconds("DRTASKS_RETRY_SECS")
}

/// How long `wait` and `hold` keep retrying a server that cannot be reached before they give up and
/// wake the agent (`DRTASKS_GIVE_UP_SECS`, default 3600: one hour).
pub fn give_up() -> Duration {
    seconds("DRTASKS_GIVE_UP_SECS")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_file(tag: &str, content: Option<&str>) -> PathBuf {
        let p = std::env::temp_dir().join(format!("drtasks-cfg-{tag}-{}", std::process::id()));
        match content {
            Some(c) => std::fs::write(&p, c).unwrap(),
            None => {
                let _ = std::fs::remove_file(&p);
            }
        }
        p
    }

    #[test]
    fn no_native_session_ids_are_saved_under_per_folder_state_paths() {
        let root = std::env::temp_dir().join(format!("drtasks-identity-folder-{}", std::process::id()));
        let state = root.join("state-home");
        std::fs::create_dir_all(&root).unwrap();
        let first = folder_session_id_path(&root, Some(state.to_str().unwrap()), None).unwrap();
        let second = folder_session_id_path(&root.join("other"), Some(state.to_str().unwrap()), None).unwrap();
        assert_ne!(first, second);
        write_folder_session_id(&first, "server-id").unwrap();
        assert_eq!(read_folder_session_id(&first).as_deref(), Some("server-id"));
        assert!(first.starts_with(state.join("drtasks/session_ids")));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn env_wins_over_file() {
        let f = temp_file("envwins", Some("filetoken\n"));
        let c = resolve(None, Some("envtoken".into()), Some(f.clone())).unwrap();
        assert_eq!(c.token, "envtoken");
        let _ = std::fs::remove_file(f);
    }

    #[test]
    fn file_is_used_when_env_missing_and_trimmed() {
        let f = temp_file("filetoken", Some("  filetoken \n"));
        let c = resolve(None, None, Some(f.clone())).unwrap();
        assert_eq!(c.token, "filetoken");
        assert_eq!(c.url, "http://127.0.0.1:8787");
        let _ = std::fs::remove_file(f);
    }

    #[test]
    fn url_comes_from_env_without_trailing_slash() {
        let c = resolve(Some("http://localhost:9/".into()), Some("t".into()), None).unwrap();
        assert_eq!(c.url, "http://localhost:9");
    }

    #[test]
    fn missing_token_error_mentions_env_and_file() {
        let f = temp_file("missing", None);
        let e = resolve(None, None, Some(f)).unwrap_err();
        assert!(e.contains("DRTASKS_TOKEN"), "{e}");
        assert!(e.contains("~/.config/drtasks/token"), "{e}");
    }
}
