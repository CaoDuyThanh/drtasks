//! `drtasks setup`: install the usage-limit hook into the USER settings file of Claude Code.
//!
//! The file (`$CLAUDE_CONFIG_DIR/settings.json`, else `~/.claude/settings.json`) is the person's
//! own, so this is careful: a dry run unless `--apply`, an idempotent merge that keeps every other
//! key, hook, matcher and rule (and their order), a timestamped backup next to the file before it is
//! written, an atomic write (temp file in the same folder, then rename) that keeps the file mode, and
//! a clean undo (`--remove`). The contents of the file are never printed; a file that is not valid
//! JSON or has an unexpected shape is left alone and the lines to add by hand are printed instead.
//! The MCP server is never registered or removed here (`scripts/init.sh` does that); the command only
//! reports whether it is registered when the `claude` command is found.

use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

/// The matcher of the hook: only the usage-limit error type.
pub const MATCHER: &str = "rate_limit";
/// The permission rule that `--allow-tools` adds (every tool of the drtasks MCP server).
pub const TOOLS_RULE: &str = "mcp__drtasks";
/// What the command of our hook ends with (the quotes of a quoted path are ignored).
const COMMAND_TAIL: &str = "drtasks hook limit";
/// What the command of our status line ends with (T-94).
const STATUSLINE_TAIL: &str = "drtasks statusline";

#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    pub apply: bool,
    pub remove: bool,
    pub allow_tools: bool,
}

/// Why the file cannot be merged safely: nothing is written.
#[derive(Debug, PartialEq)]
pub struct Unsafe(pub String);

/// The settings file: `$CLAUDE_CONFIG_DIR/settings.json`, else `$HOME/.claude/settings.json`.
pub fn settings_path(config_dir: Option<String>, home: Option<String>) -> Result<PathBuf, String> {
    let dir = config_dir.map(|d| d.trim().to_string()).filter(|d| !d.is_empty());
    if let Some(d) = dir {
        return Ok(PathBuf::from(d).join("settings.json"));
    }
    match home.map(|h| h.trim().to_string()).filter(|h| !h.is_empty()) {
        Some(h) => Ok(PathBuf::from(h).join(".claude").join("settings.json")),
        None => Err("cannot find the Claude settings folder: neither CLAUDE_CONFIG_DIR nor HOME is set".to_string()),
    }
}

/// The command of the hook for the binary at `exe`; a path with spaces or shell characters is quoted.
pub fn hook_command(exe: &Path) -> String {
    let p = exe.to_string_lossy();
    let plain = p.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+@:,=%".contains(c));
    if plain {
        format!("{p} hook limit")
    } else {
        format!("'{}' hook limit", p.replace('\'', "'\\''"))
    }
}

/// Is this the command of a drtasks usage-limit hook (ours, whatever path it was installed with)?
pub fn is_ours(command: &str) -> bool {
    let plain: String = command.chars().filter(|c| *c != '\'' && *c != '"').collect();
    plain.trim_end().ends_with(COMMAND_TAIL)
}

/// The command of the status line for the binary at `exe` (`<path> statusline`), quoted like the hook command.
pub fn statusline_command(exe: &Path) -> String {
    let p = exe.to_string_lossy();
    let plain = p.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+@:,=%".contains(c));
    if plain {
        format!("{p} statusline")
    } else {
        format!("'{}' statusline", p.replace('\'', "'\\''"))
    }
}

/// Is this the command of a drtasks status line (ours, whatever path it was installed with)?
pub fn is_ours_statusline(command: &str) -> bool {
    let plain: String = command.chars().filter(|c| *c != '\'' && *c != '"').collect();
    plain.trim_end().ends_with(STATUSLINE_TAIL)
}

/// The `statusLine` entry of the settings: installed only when there is none. A status line that is ours is
/// updated to `command` or removed (`remove`); a status line of anything else is never changed. `Err` when the
/// entry is not an object.
pub fn merge_statusline(root: &mut Value, command: &str, opts: Options) -> Result<Vec<String>, Unsafe> {
    let Some(root) = root.as_object_mut() else {
        return Err(Unsafe("the settings file is not a JSON object".into()));
    };
    let mut changes = Vec::new();
    match root.get_mut("statusLine") {
        None => {
            if !opts.remove {
                root.insert("statusLine".into(), json!({"type": "command", "command": command}));
                changes.push(format!("set statusLine to run: {command}"));
            }
        }
        Some(entry) => {
            let Some(obj) = entry.as_object_mut() else { return Err(shape("statusLine", "an object")) };
            let ours = obj.get("command").and_then(Value::as_str).is_some_and(is_ours_statusline);
            if !ours {
                return Ok(changes); // someone else's status line: never touched
            }
            if opts.remove {
                root.remove("statusLine");
                changes.push("remove the drtasks statusLine".to_string());
            } else if obj.get("command").and_then(Value::as_str) != Some(command) {
                obj.insert("type".into(), json!("command"));
                obj.insert("command".into(), json!(command));
                changes.push(format!("update the drtasks statusLine to run: {command}"));
            }
        }
    }
    Ok(changes)
}

/// What to tell the person when a status line of their own is set: it is left alone, and how to chain the
/// usage report after it. `None` when there is no status line or it is ours.
pub fn statusline_note(root: &Value, command: &str) -> Option<String> {
    let entry = root.get("statusLine")?.as_object()?;
    let theirs = entry.get("command").and_then(Value::as_str)?;
    if is_ours_statusline(theirs) {
        return None;
    }
    Some(format!(
        "a status line of your own is set ({theirs}), so it is left untouched. To report the usage too, make that command a \
         wrapper that feeds the same input to both, for example: input=$(cat); printf '%s' \"$input\" | {command} >/dev/null; \
         printf '%s' \"$input\" | {theirs}"
    ))
}

fn shape(path: &str, want: &str) -> Unsafe {
    Unsafe(format!("`{path}` in the settings file is not {want}"))
}

/// Every hook object (`{"type": ..., "command": ...}`) of `StopFailure` that is ours.
fn ours_mut(stop: &mut [Value]) -> Result<Vec<&mut Map<String, Value>>, Unsafe> {
    let mut found = Vec::new();
    for entry in stop.iter_mut() {
        let Some(entry) = entry.as_object_mut() else {
            return Err(shape("hooks.StopFailure[]", "an object"));
        };
        let Some(hooks) = entry.get_mut("hooks") else { continue };
        let Some(hooks) = hooks.as_array_mut() else {
            return Err(shape("hooks.StopFailure[].hooks", "a list"));
        };
        for h in hooks.iter_mut() {
            let Some(h) = h.as_object_mut() else {
                return Err(shape("hooks.StopFailure[].hooks[]", "an object"));
            };
            if h.get("command").and_then(Value::as_str).is_some_and(is_ours) {
                found.push(h);
            }
        }
    }
    Ok(found)
}

/// Apply the change to the parsed settings (in memory) and describe it, one line per change; an
/// empty list means there is nothing to do. `Err` means the shape is not safe to edit.
pub fn merge(root: &mut Value, command: &str, opts: Options) -> Result<Vec<String>, Unsafe> {
    let Some(root) = root.as_object_mut() else {
        return Err(Unsafe("the settings file is not a JSON object".into()));
    };
    let mut changes = Vec::new();
    if opts.remove {
        remove_hook(root, &mut changes)?;
        if opts.allow_tools {
            remove_rule(root, &mut changes)?;
        }
    } else {
        add_hook(root, command, &mut changes)?;
        if opts.allow_tools {
            add_rule(root, &mut changes)?;
        }
    }
    Ok(changes)
}

fn add_hook(root: &mut Map<String, Value>, command: &str, changes: &mut Vec<String>) -> Result<(), Unsafe> {
    let hooks = root.entry("hooks").or_insert_with(|| json!({}));
    let Some(hooks) = hooks.as_object_mut() else { return Err(shape("hooks", "an object")) };
    let stop = hooks.entry("StopFailure").or_insert_with(|| json!([]));
    let Some(stop) = stop.as_array_mut() else { return Err(shape("hooks.StopFailure", "a list")) };
    let existing = ours_mut(stop)?;
    if existing.is_empty() {
        stop.push(json!({"matcher": MATCHER, "hooks": [{"type": "command", "command": command}]}));
        changes.push(format!("add to hooks.StopFailure a hook with matcher {MATCHER} that runs: {command}"));
        return Ok(());
    }
    for h in existing {
        let same = h.get("command").and_then(Value::as_str) == Some(command) && h.get("type").and_then(Value::as_str) == Some("command");
        if !same {
            h.insert("type".into(), json!("command"));
            h.insert("command".into(), json!(command));
            changes.push(format!("update the drtasks hook in hooks.StopFailure to run: {command}"));
        }
    }
    Ok(())
}

fn remove_hook(root: &mut Map<String, Value>, changes: &mut Vec<String>) -> Result<(), Unsafe> {
    let Some(hooks) = root.get_mut("hooks") else { return Ok(()) };
    let Some(hooks_obj) = hooks.as_object_mut() else { return Err(shape("hooks", "an object")) };
    let Some(stop) = hooks_obj.get_mut("StopFailure") else { return Ok(()) };
    let Some(stop_list) = stop.as_array_mut() else { return Err(shape("hooks.StopFailure", "a list")) };
    let before = stop_list.len();
    let mut removed = 0;
    let mut kept: Vec<Value> = Vec::new();
    for mut entry in std::mem::take(stop_list) {
        let Some(obj) = entry.as_object_mut() else { return Err(shape("hooks.StopFailure[]", "an object")) };
        if let Some(list) = obj.get_mut("hooks") {
            let Some(list) = list.as_array_mut() else { return Err(shape("hooks.StopFailure[].hooks", "a list")) };
            let n = list.len();
            list.retain(|h| !h.get("command").and_then(Value::as_str).is_some_and(is_ours));
            let gone = n - list.len();
            removed += gone;
            if gone > 0 && list.is_empty() {
                continue; // the entry only held our hook
            }
        }
        kept.push(entry);
    }
    *stop_list = kept;
    if removed == 0 {
        return Ok(());
    }
    changes.push(format!("remove the drtasks hook from hooks.StopFailure ({removed} found)"));
    if stop_list.is_empty() && before > 0 {
        hooks_obj.remove("StopFailure");
        if hooks_obj.is_empty() {
            root.remove("hooks");
        }
    }
    Ok(())
}

fn add_rule(root: &mut Map<String, Value>, changes: &mut Vec<String>) -> Result<(), Unsafe> {
    let perms = root.entry("permissions").or_insert_with(|| json!({}));
    let Some(perms) = perms.as_object_mut() else { return Err(shape("permissions", "an object")) };
    let allow = perms.entry("allow").or_insert_with(|| json!([]));
    let Some(allow) = allow.as_array_mut() else { return Err(shape("permissions.allow", "a list")) };
    if !allow.iter().any(|r| r.as_str() == Some(TOOLS_RULE)) {
        allow.push(json!(TOOLS_RULE));
        changes.push(format!("add the permission rule {TOOLS_RULE} to permissions.allow"));
    }
    Ok(())
}

fn remove_rule(root: &mut Map<String, Value>, changes: &mut Vec<String>) -> Result<(), Unsafe> {
    let Some(perms) = root.get_mut("permissions") else { return Ok(()) };
    let Some(perms_obj) = perms.as_object_mut() else { return Err(shape("permissions", "an object")) };
    let Some(allow) = perms_obj.get_mut("allow") else { return Ok(()) };
    let Some(list) = allow.as_array_mut() else { return Err(shape("permissions.allow", "a list")) };
    let n = list.len();
    list.retain(|r| r.as_str() != Some(TOOLS_RULE));
    if list.len() == n {
        return Ok(());
    }
    changes.push(format!("remove the permission rule {TOOLS_RULE} from permissions.allow"));
    if list.is_empty() {
        perms_obj.remove("allow");
        if perms_obj.is_empty() {
            root.remove("permissions");
        }
    }
    Ok(())
}

/// The lines to add by hand when the file cannot be edited safely.
pub fn by_hand(command: &str, opts: Options) -> String {
    let mut out = String::new();
    if opts.remove {
        out.push_str(&format!(
            "remove by hand from hooks.StopFailure the hook whose command ends with `{COMMAND_TAIL}`{}",
            if opts.allow_tools { format!(", and {TOOLS_RULE} from permissions.allow") } else { String::new() }
        ));
        return out;
    }
    out.push_str("add this to your Claude settings file (merge it with what is there; do not replace the file):\n");
    let mut snippet = json!({"hooks": {"StopFailure": [{"matcher": MATCHER, "hooks": [{"type": "command", "command": command}]}]}});
    if opts.allow_tools {
        snippet["permissions"] = json!({"allow": [TOOLS_RULE]});
    }
    out.push_str(&serde_json::to_string_pretty(&snippet).unwrap_or_default());
    out
}

/// A timestamp for the backup name, UTC: `20261118T140102Z`.
fn stamp() -> String {
    chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string()
}

/// Copy the existing file to `<file>.drtasks-backup-<stamp>` (never over an older backup).
fn backup(target: &Path) -> std::io::Result<PathBuf> {
    let name = target.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "settings.json".into());
    let dir = target.parent().unwrap_or_else(|| Path::new("."));
    let base = format!("{name}.drtasks-backup-{}", stamp());
    for n in 0..1000 {
        let candidate = dir.join(if n == 0 { base.clone() } else { format!("{base}-{n}") });
        if !candidate.exists() {
            std::fs::copy(target, &candidate)?; // keeps the permissions of the original
            return Ok(candidate);
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "too many backups with the same name"))
}

/// Write `data` to `target` atomically: a temp file in the same folder, then a rename. An existing
/// file keeps its mode; a new one is created with 0644 (the folder too, if it is missing).
fn write_atomic(target: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let dir = target.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mode = std::fs::metadata(target).map(|m| m.permissions().mode() & 0o7777).unwrap_or(0o644);
    let name = target.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let tmp = dir.join(format!(".{name}.drtasks-tmp-{}", std::process::id()));
    let result = (|| {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))?;
        std::fs::rename(&tmp, target)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// What `run` did, for the caller to print.
pub struct Outcome {
    pub lines: Vec<String>,
    pub next: String,
}

/// A failure that has lines to show before the error (the lines to add by hand).
#[derive(Debug)]
pub struct Failure {
    pub lines: Vec<String>,
    pub message: String,
    pub next: String,
}

fn parse(text: &str) -> Result<Value, Unsafe> {
    if text.trim().is_empty() {
        return Ok(json!({})); // an empty file is an empty settings object
    }
    serde_json::from_str::<Value>(text).map_err(|e| Unsafe(format!("the settings file is not valid JSON ({e})")))
}

/// Run the command for the settings file `file` and the hook `command`. `mcp` says whether the
/// drtasks MCP server is registered (`None`: the `claude` command was not found).
pub fn run(file: &Path, command: &str, statusline: &str, opts: Options, mcp: Option<bool>) -> Result<Outcome, Failure> {
    // a symlinked settings file (dotfile managers) is edited where it really lives
    let target = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    let fail = |why: String| Failure {
        lines: by_hand(command, opts).lines().map(String::from).collect(),
        message: format!("{} was not changed: {why}", file.display()),
        next: "make the change by hand with the lines above, or fix the file and run drtasks setup again".to_string(),
    };
    let exists = target.exists();
    let text = if exists {
        match std::fs::read(&target) {
            Ok(bytes) => String::from_utf8(bytes).map_err(|_| fail("it is not valid UTF-8 text".into()))?,
            Err(e) => return Err(fail(format!("it cannot be read ({e})"))),
        }
    } else {
        String::new()
    };
    let mut root = parse(&text).map_err(|u| fail(u.0))?;
    let mut changes = merge(&mut root, command, opts).map_err(|u| fail(u.0))?;
    changes.extend(merge_statusline(&mut root, statusline, opts).map_err(|u| fail(u.0))?);
    let note = statusline_note(&root, statusline);
    let verb = if opts.remove { "removed" } else { "installed" };
    let mut lines = vec![format!("settings file: {}{}", file.display(), if exists { "" } else { " (does not exist yet)" })];
    if changes.is_empty() {
        lines.push(if opts.remove {
            "nothing to remove: no drtasks hook (and no rule asked for) is in the settings file".to_string()
        } else {
            format!("nothing to change: the hook is already installed ({command}){}", if opts.allow_tools { " and the rule is there" } else { "" })
        });
    } else if !opts.apply {
        lines.push("dry run: nothing is written. It would:".to_string());
        lines.extend(changes.iter().map(|c| format!("  - {c}")));
    } else {
        let mut out = serde_json::to_string_pretty(&root).unwrap_or_default();
        out.push('\n');
        let mut saved = None;
        if exists {
            saved = Some(backup(&target).map_err(|e| Failure {
                lines: Vec::new(),
                message: format!("the backup of {} failed ({e}); the file was not changed", file.display()),
                next: "free some space or fix the permissions of the folder and run drtasks setup again".into(),
            })?);
        }
        write_atomic(&target, out.as_bytes()).map_err(|e| Failure {
            lines: Vec::new(),
            message: format!("{} could not be written ({e}); it was not changed", file.display()),
            next: "fix the permissions of the file or its folder and run drtasks setup again".into(),
        })?;
        lines.push(format!("{verb}: {}", changes.join("; ")));
        if let Some(b) = saved {
            lines.push(format!("backup of the old file: {}", b.display()));
        }
    }
    lines.extend(note);
    match mcp {
        Some(true) => lines.push("the drtasks MCP server is registered in Claude Code".into()),
        Some(false) => lines.push("the drtasks MCP server is NOT registered (scripts/init.sh registers it, or: claude mcp add --scope user drtasks -- <path of drtasks> mcp)".into()),
        None => {}
    }
    let next = if !opts.apply && !changes.is_empty() {
        format!("to do it, run: drtasks setup{}{} --apply", if opts.remove { " --remove" } else { "" }, if opts.allow_tools { " --allow-tools" } else { "" })
    } else if opts.remove {
        "the hook is not installed (install it again with: drtasks setup --apply)".to_string()
    } else {
        "start a new Claude Code session so that the hook is read; undo with: drtasks setup --remove --apply".to_string()
    };
    Ok(Outcome { lines, next })
}

/// Is the drtasks MCP server registered? `claude mcp get drtasks` says (a few seconds at most);
/// `None` when the `claude` command is not found or does not answer.
pub fn mcp_registered() -> Option<bool> {
    use std::process::{Command, Stdio};
    let mut child = Command::new("claude")
        .args(["mcp", "get", "drtasks"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status.success()),
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_file_is_in_the_config_dir_or_the_home() {
        assert_eq!(settings_path(Some("/c".into()), Some("/h".into())).unwrap(), PathBuf::from("/c/settings.json"));
        assert_eq!(settings_path(Some("  ".into()), Some("/h".into())).unwrap(), PathBuf::from("/h/.claude/settings.json"));
        assert_eq!(settings_path(None, Some("/h".into())).unwrap(), PathBuf::from("/h/.claude/settings.json"));
        assert!(settings_path(None, None).is_err());
        assert!(settings_path(Some(String::new()), Some(String::new())).is_err());
    }

    #[test]
    fn a_path_with_spaces_is_quoted_and_still_recognised() {
        assert_eq!(hook_command(Path::new("/home/a/.local/bin/drtasks")), "/home/a/.local/bin/drtasks hook limit");
        let quoted = hook_command(Path::new("/home/a b/it's/drtasks"));
        assert_eq!(quoted, "'/home/a b/it'\\''s/drtasks' hook limit");
        assert!(is_ours(&quoted));
        assert!(is_ours("/x/drtasks hook limit"));
        assert!(is_ours("  /x/drtasks hook limit  "));
        assert!(!is_ours("/x/drtasks hook other"));
        assert!(!is_ours("echo drtasks hook limit now"));
        assert!(!is_ours("/x/mydrtasks-tool"));
    }

    fn cmd() -> &'static str {
        "/b/drtasks hook limit"
    }

    #[test]
    fn merge_adds_once_and_a_second_merge_changes_nothing() {
        let mut v = json!({});
        let first = merge(&mut v, cmd(), Options::default()).unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(v["hooks"]["StopFailure"][0]["matcher"], "rate_limit");
        assert_eq!(v["hooks"]["StopFailure"][0]["hooks"][0], json!({"type": "command", "command": cmd()}));
        assert!(merge(&mut v, cmd(), Options::default()).unwrap().is_empty());
        assert_eq!(v["hooks"]["StopFailure"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn merge_updates_a_hook_of_another_path_in_place() {
        let mut v = json!({"hooks": {"StopFailure": [{"matcher": "rate_limit", "hooks": [{"type": "command", "command": "/old/drtasks hook limit", "timeout": 5}]}]}});
        let changes = merge(&mut v, cmd(), Options::default()).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(v["hooks"]["StopFailure"].as_array().unwrap().len(), 1);
        assert_eq!(v["hooks"]["StopFailure"][0]["hooks"][0]["command"], cmd());
        assert_eq!(v["hooks"]["StopFailure"][0]["hooks"][0]["timeout"], 5, "other fields of the hook stay");
    }

    #[test]
    fn merge_keeps_other_hooks_matchers_and_rules() {
        let original = json!({
            "model": "opus",
            "hooks": {
                "Stop": [{"hooks": [{"type": "command", "command": "echo stop"}]}],
                "StopFailure": [{"matcher": "authentication_failed", "hooks": [{"type": "command", "command": "notify-me"}]}]
            },
            "permissions": {"allow": ["Bash(ls:*)"], "deny": ["Read(.env)"]}
        });
        let mut v = original.clone();
        merge(&mut v, cmd(), Options { allow_tools: true, ..Default::default() }).unwrap();
        assert_eq!(v["model"], "opus");
        assert_eq!(v["hooks"]["Stop"], original["hooks"]["Stop"]);
        assert_eq!(v["hooks"]["StopFailure"][0], original["hooks"]["StopFailure"][0]);
        assert_eq!(v["hooks"]["StopFailure"].as_array().unwrap().len(), 2);
        assert_eq!(v["permissions"]["allow"], json!(["Bash(ls:*)", "mcp__drtasks"]));
        assert_eq!(v["permissions"]["deny"], original["permissions"]["deny"]);
    }

    #[test]
    fn merge_refuses_unexpected_shapes() {
        for bad in [
            json!([]),
            json!({"hooks": []}),
            json!({"hooks": "x"}),
            json!({"hooks": {"StopFailure": {}}}),
            json!({"hooks": {"StopFailure": ["x"]}}),
            json!({"hooks": {"StopFailure": [{"hooks": "x"}]}}),
            json!({"hooks": {"StopFailure": [{"hooks": ["x"]}]}}),
        ] {
            let mut v = bad.clone();
            assert!(merge(&mut v, cmd(), Options::default()).is_err(), "{bad}");
            assert_eq!(v, bad, "nothing is changed: {bad}");
        }
        for bad in [json!({"permissions": []}), json!({"permissions": {"allow": "x"}})] {
            assert!(merge(&mut bad.clone(), cmd(), Options { allow_tools: true, ..Default::default() }).is_err(), "{bad}");
        }
    }

    #[test]
    fn remove_takes_out_only_our_hook_and_the_containers_that_became_empty() {
        let mut v = json!({"hooks": {"StopFailure": [{"matcher": "rate_limit", "hooks": [{"type": "command", "command": cmd()}]}]}, "model": "x"});
        assert_eq!(merge(&mut v, cmd(), Options { remove: true, ..Default::default() }).unwrap().len(), 1);
        assert_eq!(v, json!({"model": "x"}));
        // another hook in the same entry, and another entry, stay
        let mut v = json!({"hooks": {"StopFailure": [
            {"matcher": "rate_limit", "hooks": [{"type": "command", "command": "mine"}, {"type": "command", "command": cmd()}]},
            {"matcher": "x", "hooks": [{"type": "command", "command": "other"}]}
        ]}});
        merge(&mut v, cmd(), Options { remove: true, ..Default::default() }).unwrap();
        assert_eq!(v["hooks"]["StopFailure"][0]["hooks"], json!([{"type": "command", "command": "mine"}]));
        assert_eq!(v["hooks"]["StopFailure"].as_array().unwrap().len(), 2);
        // nothing to remove: nothing changes, also an empty hooks object the person had
        let mut v = json!({"hooks": {}});
        assert!(merge(&mut v, cmd(), Options { remove: true, ..Default::default() }).unwrap().is_empty());
        assert_eq!(v, json!({"hooks": {}}));
    }

    #[test]
    fn the_permission_rule_is_removed_only_when_asked() {
        let mut v = json!({"permissions": {"allow": ["mcp__drtasks"]}, "hooks": {"StopFailure": [{"matcher": "rate_limit", "hooks": [{"type": "command", "command": cmd()}]}]}});
        merge(&mut v, cmd(), Options { remove: true, ..Default::default() }).unwrap();
        assert_eq!(v["permissions"]["allow"], json!(["mcp__drtasks"]), "a rule the person may have added is left");
        merge(&mut v, cmd(), Options { remove: true, allow_tools: true, ..Default::default() }).unwrap();
        assert_eq!(v, json!({}));
    }

    #[test]
    fn the_hand_made_lines_name_the_hook_and_the_rule() {
        let s = by_hand(cmd(), Options { allow_tools: true, ..Default::default() });
        assert!(s.contains("\"matcher\": \"rate_limit\"") && s.contains(cmd()) && s.contains("mcp__drtasks"), "{s}");
        assert!(!by_hand(cmd(), Options::default()).contains("mcp__drtasks"));
    }

    // ---------- the status line (T-94) ----------

    const SL: &str = "/opt/drtasks/drtasks statusline";

    #[test]
    fn the_status_line_is_installed_only_when_none_is_configured() {
        let mut v = json!({});
        assert_eq!(merge_statusline(&mut v, SL, Options::default()).unwrap().len(), 1);
        assert_eq!(v["statusLine"], json!({"type": "command", "command": SL}));
        // a second run changes nothing
        assert!(merge_statusline(&mut v, SL, Options::default()).unwrap().is_empty());
    }

    #[test]
    fn a_status_line_of_someone_else_is_never_touched_and_gets_a_chaining_hint() {
        let theirs = json!({"statusLine": {"type": "command", "command": "~/bin/my-line.sh"}});
        let mut v = theirs.clone();
        assert!(merge_statusline(&mut v, SL, Options::default()).unwrap().is_empty());
        assert_eq!(v, theirs, "unchanged, also with --remove");
        assert!(merge_statusline(&mut v.clone(), SL, Options { remove: true, ..Default::default() }).unwrap().is_empty());
        let note = statusline_note(&v, SL).expect("a hint");
        assert!(note.contains("~/bin/my-line.sh") && note.contains(SL) && note.contains("wrapper"), "{note}");
        assert!(statusline_note(&json!({}), SL).is_none());
    }

    #[test]
    fn our_status_line_is_updated_to_a_new_path_and_removed_only_when_it_is_ours() {
        let mut v = json!({"statusLine": {"type": "command", "command": "/old/drtasks statusline"}, "keep": 1});
        assert_eq!(merge_statusline(&mut v, SL, Options::default()).unwrap().len(), 1);
        assert_eq!(v["statusLine"]["command"], SL);
        assert_eq!(merge_statusline(&mut v, SL, Options { remove: true, ..Default::default() }).unwrap().len(), 1);
        assert!(v.get("statusLine").is_none());
        assert_eq!(v["keep"], 1, "everything else stays");
        assert!(statusline_note(&v, SL).is_none());
    }

    #[test]
    fn a_status_line_that_is_not_an_object_is_not_edited() {
        let mut v = json!({"statusLine": "echo hi"});
        assert!(merge_statusline(&mut v, SL, Options::default()).is_err());
        assert_eq!(v["statusLine"], "echo hi");
    }

    #[test]
    fn the_status_line_command_is_recognised_whatever_its_path_and_quoting() {
        assert!(is_ours_statusline(SL));
        assert!(is_ours_statusline("'/a b/drtasks' statusline"));
        assert!(is_ours_statusline("\"/x/drtasks\" statusline"));
        assert!(!is_ours_statusline("drtasks statusline --debug"));
        assert!(!is_ours_statusline("~/bin/my-line.sh"));
        assert_eq!(statusline_command(Path::new("/opt/drtasks")), "/opt/drtasks statusline");
        assert_eq!(statusline_command(Path::new("/a b/drtasks")), "'/a b/drtasks' statusline");
    }

    #[test]
    fn a_dry_run_writes_nothing_and_an_apply_writes_the_status_line_with_a_backup() {
        let dir = std::env::temp_dir().join(format!("drtasks-statusline-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.json");
        std::fs::write(&file, "{\n  \"theme\": \"dark\"\n}\n").unwrap();
        let dry = run(&file, "/opt/drtasks hook limit", SL, Options::default(), None).unwrap();
        assert!(dry.lines.iter().any(|l| l.contains("dry run")), "{:?}", dry.lines);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{\n  \"theme\": \"dark\"\n}\n", "a dry run writes nothing");
        run(&file, "/opt/drtasks hook limit", SL, Options { apply: true, ..Default::default() }, None).unwrap();
        let after: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(after["statusLine"]["command"], SL);
        assert_eq!(after["theme"], "dark", "the rest stays");
        let backups: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.starts_with("settings.json.drtasks-backup-"))
            .collect();
        assert_eq!(backups.len(), 1, "the old file is kept as a backup: {backups:?}");
        assert!(std::fs::read_to_string(dir.join(&backups[0])).unwrap().contains("dark"), "the backup has the old content");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
