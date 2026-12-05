//! `scripts/codex-setup.sh apply` (T-108) with a FAKE codex on a temporary PATH and a temporary CODEX_HOME. It
//! registers the MCP server only when `codex mcp get drtasks` fails, skips with a line when there is no codex,
//! turns a failed add into a warning, and never writes AGENTS.md. The real codex and the real ~/.codex are never
//! touched. (`scripts/codex-setup-test.sh` checks the same decision in shell.)

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

mod common;
use common::launch;
use common::CommandWithin;

/// A fake `codex`: records its arguments; mcp get/add operate on the temporary config file.
fn fake_codex(dir: &Path) -> PathBuf {
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let codex = bin.join("codex");
    let body = "#!/bin/sh\n\
        echo \"$*\" >> \"$FAKE_LOG\"\n\
        config=\"$CODEX_HOME/config.toml\"\n\
        case \"$1 $2\" in\n\
          \"mcp get\") [ -f \"$config\" ] && grep -Fq '[mcp_servers.drtasks]' \"$config\" ;;\n\
          \"mcp add\")\n\
            if [ \"${FAKE_ADD_EXIT:-0}\" != 0 ]; then exit 1; fi\n\
            mkdir -p \"$CODEX_HOME\"\n\
            printf '\\n[mcp_servers.drtasks]\\ncommand = \\\"/x/drtasks\\\"\\nargs = [\\\"mcp\\\"]\\n' >> \"$config\" ;;\n\
          *) exit 0 ;;\n\
        esac\n";
    launch::write_script(&codex, body).unwrap();
    bin
}

const TOOLS: [&str; 12] = [
    "drtasks_register", "drtasks_start", "drtasks_progress", "drtasks_complete", "drtasks_release", "drtasks_note",
    "drtasks_show", "drtasks_list", "drtasks_sessions", "drtasks_search", "drtasks_tags", "drtasks_attachments",
];

fn approvals() -> String {
    TOOLS
        .iter()
        .map(|tool| format!("\n[mcp_servers.drtasks.tools.{tool}]\napproval_mode = \"approve\"\n"))
        .collect()
}

fn config_with_server(register_only: bool, unrelated: bool) -> String {
    let mut text = "[mcp_servers.drtasks]\ncommand = \"/x/drtasks\"\nargs = [\"mcp\"]\n".to_string();
    if register_only {
        text.push_str("\n[mcp_servers.drtasks.tools.drtasks_register]\napproval_mode = \"approve\"\n");
    } else {
        text.push_str(&approvals());
    }
    if unrelated {
        text.push_str("\n[mcp_servers.other]\ncommand = \"other\"\nargs = [\"serve\"]\n");
    }
    text
}

fn table_block(config: &str, table: &str) -> String {
    let mut found = false;
    let mut lines = Vec::new();
    for line in config.lines() {
        if line.starts_with('[') {
            if found {
                break;
            }
            found = line == table;
        }
        if found {
            lines.push(line);
        }
    }
    lines.join("\n")
}

fn scratch(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("drtasks-codex-setup-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(dir.join("codex-home")).unwrap();
    std::fs::create_dir_all(dir.join("state")).unwrap();
    dir
}

/// `scripts/codex-setup.sh apply /x/drtasks`, with a clean environment; `codex_on_path` puts the fake first.
fn apply(dir: &Path, codex_on_path: bool, add_exit: u8) -> Output {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/codex-setup.sh");
    let path = if codex_on_path {
        format!("{}:/usr/bin:/bin", fake_codex(dir).display())
    } else {
        "/usr/bin:/bin".to_string()
    };
    Command::new("bash")
        .arg(&script)
        .args(["apply", "/x/drtasks"])
        .env_clear()
        .env("PATH", path)
        .env("HOME", dir)
        .env("CODEX_HOME", dir.join("codex-home"))
        .env("FAKE_LOG", dir.join("calls.log"))
        .env("FAKE_ADD_EXIT", add_exit.to_string())
        .output_within()
}

fn calls(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("calls.log")).unwrap_or_default()
}

#[test]
fn an_unregistered_server_gets_the_official_command_once_and_no_agents_note() {
    let dir = scratch("add");
    let o = apply(&dir, true, 0);
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(calls(&dir).contains("mcp add drtasks -- /x/drtasks mcp"), "{}", calls(&dir));
    assert!(out.contains("registered the MCP server drtasks"), "{out}");
    let config = std::fs::read_to_string(dir.join("codex-home/config.toml")).unwrap();
    for tool in TOOLS {
        assert!(config.contains(&format!("[mcp_servers.drtasks.tools.{tool}]\napproval_mode = \"approve\"")), "missing approval for {tool}: {config}");
    }
    assert!(std::fs::read_dir(dir.join("codex-home")).unwrap().any(|entry| entry.unwrap().file_name().to_string_lossy().starts_with("config.toml.drtasks-backup-")));
    for tool in ["drtasks_cancel", "drtasks_edit", "drtasks_assign", "drtasks_create", "drtasks_ready", "drtasks_unready", "drtasks_reopen", "drtasks_approve", "drtasks_reject", "drtasks_review_start", "drtasks_release_review", "drtasks_deregister", "drtasks_rename", "drtasks_depend", "drtasks_tag", "drtasks_attach", "drtasks_detach", "drtasks_issue"] {
        assert!(!config.contains(&format!("[mcp_servers.drtasks.tools.{tool}]")), "destructive tool {tool} must not be pre-approved");
    }
    // the second run finds it registered: no second add
    let o = apply(&dir, true, 0);
    assert!(o.status.success());
    assert_eq!(calls(&dir).matches("mcp add").count(), 1, "{}", calls(&dir));
    assert!(String::from_utf8_lossy(&o.stdout).contains("already set"));
    // the instructions are never written
    assert!(!dir.join("codex-home/AGENTS.md").exists(), "no note is added to AGENTS.md");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_already_registered_server_is_left_alone() {
    let dir = scratch("kept");
    let config = config_with_server(false, true);
    std::fs::write(dir.join("codex-home/config.toml"), &config).unwrap();
    let o = apply(&dir, true, 0);
    assert!(o.status.success());
    assert!(!calls(&dir).contains("mcp add"), "{}", calls(&dir));
    assert_eq!(std::fs::read_to_string(dir.join("codex-home/config.toml")).unwrap(), config, "already-set config is byte-identical");
    assert!(!std::fs::read_dir(dir.join("codex-home")).unwrap().any(|entry| entry.unwrap().file_name().to_string_lossy().starts_with("config.toml.drtasks-backup-")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_register_only_config_gets_the_allowlist_and_keeps_other_servers_unchanged() {
    let dir = scratch("register-only");
    let original = config_with_server(true, true);
    std::fs::write(dir.join("codex-home/config.toml"), &original).unwrap();
    let o = apply(&dir, true, 0);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let config = std::fs::read_to_string(dir.join("codex-home/config.toml")).unwrap();
    for tool in TOOLS {
        assert!(config.contains(&format!("[mcp_servers.drtasks.tools.{tool}]\napproval_mode = \"approve\"")), "missing approval for {tool}: {config}");
    }
    assert_eq!(table_block(&config, "[mcp_servers.other]"), "[mcp_servers.other]\ncommand = \"other\"\nargs = [\"serve\"]\n", "other server remains byte-identical");
    let backup = std::fs::read_dir(dir.join("codex-home")).unwrap().map(|entry| entry.unwrap().path()).find(|p| p.file_name().unwrap().to_string_lossy().starts_with("config.toml.drtasks-backup-")).expect("backup exists");
    assert_eq!(std::fs::read_to_string(backup).unwrap(), original, "backup contains the prior config");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_failed_edit_is_a_warning_and_does_not_stop_setup() {
    let dir = scratch("edit-failure");
    std::fs::write(dir.join("codex-home/config.toml"), config_with_server(true, false)).unwrap();
    let config_dir = dir.join("codex-home");
    let mut permissions = std::fs::metadata(&config_dir).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&config_dir, permissions).unwrap();
    let o = apply(&dir, true, 0);
    let mut permissions = std::fs::metadata(&config_dir).unwrap().permissions();
    permissions.set_readonly(false);
    std::fs::set_permissions(&config_dir, permissions).unwrap();
    assert!(o.status.success(), "edit failure is not a stop");
    assert!(String::from_utf8_lossy(&o.stderr).contains("warning: could not update Codex tool approvals"), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(std::fs::read_to_string(config_dir.join("config.toml")).unwrap(), config_with_server(true, false));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn without_codex_it_skips_with_a_line_and_calls_nothing() {
    let dir = scratch("nocodex");
    let o = apply(&dir, false, 0);
    assert!(o.status.success());
    assert!(String::from_utf8_lossy(&o.stdout).contains("not installed"), "{}", String::from_utf8_lossy(&o.stdout));
    assert!(calls(&dir).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_failed_add_is_a_warning_and_the_script_still_exits_zero() {
    let dir = scratch("failed");
    let o = apply(&dir, true, 1);
    assert!(o.status.success(), "a failed add is not a stop");
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(err.contains("codex mcp add failed") && err.contains("codex mcp add drtasks -- /x/drtasks mcp"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}
