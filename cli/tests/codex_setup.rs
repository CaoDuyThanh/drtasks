//! `scripts/codex-setup.sh apply` (T-108) with a FAKE codex on a temporary PATH and a temporary CODEX_HOME. It
//! registers the MCP server only when `codex mcp get drtasks` fails, skips with a line when there is no codex,
//! turns a failed add into a warning, and never writes AGENTS.md. The real codex and the real ~/.codex are never
//! touched. (`scripts/codex-setup-test.sh` checks the same decision in shell.)

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

mod common;
use common::launch;
use common::CommandWithin;

/// A fake `codex`: records its arguments; `mcp get` succeeds only when the server is registered; `mcp add`
/// registers it, or fails when FAKE_ADD_EXIT is set.
fn fake_codex(dir: &Path) -> PathBuf {
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let codex = bin.join("codex");
    let body = "#!/bin/sh\n\
        echo \"$*\" >> \"$FAKE_LOG\"\n\
        case \"$1 $2\" in\n\
          \"mcp get\") [ -e \"$FAKE_STATE/registered\" ] ;;\n\
          \"mcp add\")\n\
            if [ \"${FAKE_ADD_EXIT:-0}\" != 0 ]; then exit 1; fi\n\
            : > \"$FAKE_STATE/registered\" ;;\n\
          *) exit 0 ;;\n\
        esac\n";
    launch::write_script(&codex, body).unwrap();
    bin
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
        .env("FAKE_STATE", dir.join("state"))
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
    // the second run finds it registered: no second add
    let o = apply(&dir, true, 0);
    assert!(o.status.success());
    assert_eq!(calls(&dir).matches("mcp add").count(), 1, "{}", calls(&dir));
    assert!(String::from_utf8_lossy(&o.stdout).contains("left as it is"));
    // the instructions are never written
    assert!(!dir.join("codex-home/AGENTS.md").exists(), "no note is added to AGENTS.md");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_already_registered_server_is_left_alone() {
    let dir = scratch("kept");
    std::fs::write(dir.join("state/registered"), "").unwrap();
    let o = apply(&dir, true, 0);
    assert!(o.status.success());
    assert!(!calls(&dir).contains("mcp add"), "{}", calls(&dir));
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
