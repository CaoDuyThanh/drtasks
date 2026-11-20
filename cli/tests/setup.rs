//! `drtasks setup`: the usage-limit hook in the user's Claude settings. Every test runs the real
//! binary with HOME and CLAUDE_CONFIG_DIR pointing into a temporary folder and a PATH without a
//! `claude` command: nothing here ever touches the real ~/.claude.

use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

mod common;
use common::CommandWithin;

struct Env {
    root: PathBuf,
    config: PathBuf,
    bin: PathBuf,
}

fn env(tag: &str) -> Env {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("drtasks-setup-{tag}-{}-{nanos}", std::process::id()));
    let config = root.join("claude-config");
    let bin = root.join("bin"); // a PATH with nothing in it: no `claude`
    std::fs::create_dir_all(&bin).unwrap();
    Env { root, config, bin }
}

impl Env {
    fn settings(&self) -> PathBuf {
        self.config.join("settings.json")
    }
    fn run(&self, args: &[&str]) -> Output {
        self.run_with_path(args, self.bin.to_string_lossy().as_ref())
    }
    fn run_with_path(&self, args: &[&str], path: &str) -> Output {
        Command::new(env!("CARGO_BIN_EXE_drtasks"))
            .env_clear()
            .env("PATH", path)
            .env("HOME", self.root.join("home"))
            .env("CLAUDE_CONFIG_DIR", &self.config)
            .arg("setup")
            .args(args)
            .output_within()
    }
    fn write(&self, text: &str) {
        std::fs::create_dir_all(&self.config).unwrap();
        std::fs::write(self.settings(), text).unwrap();
    }
    fn read(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.settings()).unwrap()).unwrap()
    }
    fn backups(&self) -> Vec<PathBuf> {
        let Ok(rd) = std::fs::read_dir(&self.config) else { return Vec::new() };
        let mut v: Vec<PathBuf> = rd.map(|e| e.unwrap().path()).filter(|p| p.file_name().unwrap().to_string_lossy().contains(".drtasks-backup-")).collect();
        v.sort();
        v
    }
    fn files(&self) -> Vec<String> {
        let Ok(rd) = std::fs::read_dir(&self.config) else { return Vec::new() };
        let mut v: Vec<String> = rd.map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
        v.sort();
        v
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).to_string()
}
fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).to_string()
}
fn last_line(s: &str) -> &str {
    s.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("")
}
fn exe() -> String {
    env!("CARGO_BIN_EXE_drtasks").to_string()
}
fn hook() -> Value {
    json!({"matcher": "rate_limit", "hooks": [{"type": "command", "command": format!("{} hook limit", exe())}]})
}
/// The status line that setup adds when there is none: `<this binary> statusline` (T-94).
fn statusline() -> Value {
    json!({"type": "command", "command": format!("{} statusline", exe())})
}
fn is_plain_path(p: &str) -> bool {
    Path::new(p).is_absolute()
}

#[test]
fn a_dry_run_prints_what_it_would_do_and_writes_nothing() {
    let e = env("dry");
    // nothing there: no file and no folder is created
    let o = e.run(&[]);
    assert!(o.status.success(), "{}", err(&o));
    let text = out(&o);
    assert!(text.contains("dry run: nothing is written"), "{text}");
    assert!(text.contains("hooks.StopFailure") && text.contains("rate_limit") && text.contains(&format!("{} hook limit", exe())), "{text}");
    assert!(text.contains("(does not exist yet)"), "{text}");
    assert!(last_line(&text).starts_with("next: ") && last_line(&text).contains("drtasks setup --apply"), "{text}");
    assert!(!e.config.exists(), "a dry run creates nothing");
    // an existing file stays byte for byte as it is, and no backup is made
    let original = "{\n  \"model\": \"opus\"\n}\n";
    e.write(original);
    let o = e.run(&["--allow-tools"]);
    assert!(o.status.success());
    assert!(out(&o).contains("mcp__drtasks"), "{}", out(&o));
    assert_eq!(std::fs::read_to_string(e.settings()).unwrap(), original);
    assert!(e.backups().is_empty());
}

#[test]
fn apply_creates_a_missing_file_and_folder_with_the_hook_and_an_absolute_command() {
    let e = env("missing");
    let o = e.run(&["--apply"]);
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(e.read(), json!({"hooks": {"StopFailure": [hook()]}, "statusLine": statusline()}));
    let command = e.read()["hooks"]["StopFailure"][0]["hooks"][0]["command"].as_str().unwrap().to_string();
    assert!(is_plain_path(command.strip_suffix(" hook limit").unwrap()), "{command}");
    assert!(command.ends_with("drtasks hook limit"));
    let text = out(&o);
    assert!(text.contains("installed:") && !text.contains("backup of the old file"), "no old file, no backup: {text}");
    assert!(last_line(&text).starts_with("next: "), "{text}");
    assert!(e.backups().is_empty());
    assert_eq!(e.files(), ["settings.json"], "no temp file is left behind");
    // the mode of a new file is an ordinary 0644
    assert_eq!(std::fs::metadata(e.settings()).unwrap().permissions().mode() & 0o777, 0o644);
}

#[test]
fn apply_on_an_empty_object_and_on_an_empty_file() {
    for (tag, content) in [("obj", "{}"), ("empty", ""), ("blank", "  \n")] {
        let e = env(tag);
        e.write(content);
        let o = e.run(&["--apply"]);
        assert!(o.status.success(), "{tag}: {}", err(&o));
        assert_eq!(e.read(), json!({"hooks": {"StopFailure": [hook()]}, "statusLine": statusline()}), "{tag}");
        assert_eq!(e.backups().len(), 1, "{tag}: the old file was backed up");
        assert_eq!(std::fs::read_to_string(&e.backups()[0]).unwrap(), content);
    }
}

#[test]
fn apply_keeps_everything_else_in_the_same_order_and_backs_the_old_file_up() {
    let e = env("merge");
    let original = r#"{
  "zeta": 1,
  "model": "opus",
  "env": {"A": "1"},
  "hooks": {
    "Stop": [{"hooks": [{"type": "command", "command": "echo done"}]}],
    "StopFailure": [
      {"matcher": "authentication_failed", "hooks": [{"type": "command", "command": "notify-me"}]},
      {"hooks": [{"type": "command", "command": "log-everything"}]}
    ]
  },
  "permissions": {"allow": ["Bash(ls:*)"], "deny": ["Read(.env)"], "defaultMode": "plan"},
  "alpha": [1, 2, 3]
}
"#;
    e.write(original);
    let o = e.run(&["--apply"]);
    assert!(o.status.success(), "{}", err(&o));
    let new = e.read();
    let old: Value = serde_json::from_str(original).unwrap();
    // every other key is unchanged and the order of the keys is the person's order
    let keys: Vec<&String> = new.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["zeta", "model", "env", "hooks", "permissions", "alpha", "statusLine"]);
    for k in ["zeta", "model", "env", "permissions", "alpha"] {
        assert_eq!(new[k], old[k], "{k}");
    }
    assert_eq!(new["hooks"]["Stop"], old["hooks"]["Stop"]);
    let stop = new["hooks"]["StopFailure"].as_array().unwrap();
    assert_eq!(stop.len(), 3);
    assert_eq!(stop[0], old["hooks"]["StopFailure"][0]);
    assert_eq!(stop[1], old["hooks"]["StopFailure"][1]);
    assert_eq!(stop[2], hook());
    // the backup is the old file, byte for byte, with a timestamp in its name
    let backups = e.backups();
    assert_eq!(backups.len(), 1);
    assert_eq!(std::fs::read_to_string(&backups[0]).unwrap(), original);
    let name = backups[0].file_name().unwrap().to_string_lossy().to_string();
    assert!(name.starts_with("settings.json.drtasks-backup-20") && name.ends_with('Z'), "{name}");
    assert!(out(&o).contains(&format!("backup of the old file: {}", backups[0].display())), "{}", out(&o));
    // the other settings are never printed
    let text = out(&o);
    for secret in ["notify-me", "log-everything", "Read(.env)", "opus"] {
        assert!(!text.contains(secret), "{secret} was printed: {text}");
    }
}

#[test]
fn a_second_apply_changes_nothing_and_says_so() {
    let e = env("twice");
    e.write("{\"model\":\"x\"}");
    assert!(e.run(&["--apply"]).status.success());
    let after_first = std::fs::read(e.settings()).unwrap();
    let backups = e.backups();
    let o = e.run(&["--apply"]);
    assert!(o.status.success());
    assert!(out(&o).contains("nothing to change: the hook is already installed"), "{}", out(&o));
    assert_eq!(std::fs::read(e.settings()).unwrap(), after_first, "the file is untouched");
    assert_eq!(e.backups(), backups, "no new backup when nothing changed");
    assert_eq!(e.read()["hooks"]["StopFailure"].as_array().unwrap().len(), 1);
    // the dry run says the same
    assert!(out(&e.run(&[])).contains("nothing to change"));
}

#[test]
fn a_hook_installed_with_another_path_is_updated_in_place() {
    let e = env("update");
    e.write(r#"{"hooks": {"StopFailure": [{"matcher": "rate_limit", "hooks": [{"type": "command", "command": "/old/place/drtasks hook limit"}]}]}}"#);
    let o = e.run(&["--apply"]);
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(e.read(), json!({"hooks": {"StopFailure": [hook()]}, "statusLine": statusline()}));
    assert!(out(&o).contains("update the drtasks hook") || out(&o).contains("installed:"), "{}", out(&o));
    assert_eq!(e.backups().len(), 1);
}

#[test]
fn allow_tools_adds_the_rule_once_and_only_when_asked() {
    let e = env("allow");
    e.write(r#"{"permissions": {"allow": ["Bash(ls:*)"]}}"#);
    assert!(e.run(&["--apply"]).status.success());
    assert_eq!(e.read()["permissions"]["allow"], json!(["Bash(ls:*)"]), "a permission grant is never made unless asked");
    assert!(e.run(&["--apply", "--allow-tools"]).status.success());
    assert_eq!(e.read()["permissions"]["allow"], json!(["Bash(ls:*)", "mcp__drtasks"]));
    let o = e.run(&["--apply", "--allow-tools"]);
    assert!(out(&o).contains("nothing to change"), "{}", out(&o));
    assert_eq!(e.read()["permissions"]["allow"], json!(["Bash(ls:*)", "mcp__drtasks"]), "no duplicate");
    // on an empty object it creates permissions.allow
    let e2 = env("allow2");
    e2.write("{}");
    assert!(e2.run(&["--apply", "--allow-tools"]).status.success());
    assert_eq!(e2.read(), json!({"hooks": {"StopFailure": [hook()]}, "permissions": {"allow": ["mcp__drtasks"]}, "statusLine": statusline()}));
}

#[test]
fn remove_takes_out_only_what_setup_added() {
    let e = env("remove");
    let original = json!({
        "model": "opus",
        "hooks": {"StopFailure": [{"matcher": "authentication_failed", "hooks": [{"type": "command", "command": "notify-me"}]}]},
        "permissions": {"allow": ["Bash(ls:*)"]}
    });
    e.write(&original.to_string());
    assert!(e.run(&["--apply", "--allow-tools"]).status.success());
    // a dry run of the removal writes nothing
    let before = std::fs::read(e.settings()).unwrap();
    let o = e.run(&["--remove"]);
    assert!(out(&o).contains("dry run") && out(&o).contains("remove the drtasks hook"), "{}", out(&o));
    assert_eq!(std::fs::read(e.settings()).unwrap(), before);
    // the hook goes, the rule stays unless --allow-tools is given too
    assert!(e.run(&["--remove", "--apply"]).status.success());
    let mid = e.read();
    assert_eq!(mid["hooks"], original["hooks"]);
    assert_eq!(mid["permissions"]["allow"], json!(["Bash(ls:*)", "mcp__drtasks"]));
    assert!(e.run(&["--remove", "--apply", "--allow-tools"]).status.success());
    assert_eq!(e.read(), original, "back to what the person had");
    // removing again says there is nothing to remove and writes nothing
    let o = e.run(&["--remove", "--apply", "--allow-tools"]);
    assert!(out(&o).contains("nothing to remove"), "{}", out(&o));
    // a file without anything of ours, and a missing file, are fine too
    let e2 = env("remove2");
    assert!(e2.run(&["--remove", "--apply"]).status.success());
    assert!(!e2.settings().exists(), "removing from nothing creates nothing");
}

#[test]
fn a_file_that_is_not_json_is_left_alone_and_the_lines_to_add_are_printed() {
    let e = env("invalid");
    let broken = "{ \"model\": \"opus\", // a comment\n";
    e.write(broken);
    let o = e.run(&["--apply", "--allow-tools"]);
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(std::fs::read_to_string(e.settings()).unwrap(), broken, "nothing was written");
    assert!(e.backups().is_empty());
    assert_eq!(e.files(), ["settings.json"]);
    let text = out(&o);
    assert!(text.contains("\"matcher\": \"rate_limit\"") && text.contains(&format!("{} hook limit", exe())) && text.contains("mcp__drtasks"), "{text}");
    assert!(err(&o).contains("was not changed") && err(&o).contains("not valid JSON"), "{}", err(&o));
    assert!(last_line(&text).starts_with("next: "), "{text}");
    assert!(!text.contains("opus") && !err(&o).contains("opus"), "the contents are never printed");
}

#[test]
fn a_wrong_shape_is_left_alone_with_a_clear_message() {
    for (tag, content, what) in [
        ("array", "[1,2]", "not a JSON object"),
        ("hooks", r#"{"hooks": []}"#, "`hooks`"),
        ("stop", r#"{"hooks": {"StopFailure": {"a": 1}}}"#, "`hooks.StopFailure`"),
        ("entry", r#"{"hooks": {"StopFailure": [{"hooks": "x"}]}}"#, "`hooks.StopFailure[].hooks`"),
        ("perm", r#"{"permissions": "all"}"#, "`permissions`"),
        ("allow", r#"{"permissions": {"allow": "all"}}"#, "`permissions.allow`"),
    ] {
        let e = env(tag);
        e.write(content);
        let o = e.run(&["--apply", "--allow-tools"]);
        assert_eq!(o.status.code(), Some(1), "{tag}: {}", out(&o));
        assert_eq!(std::fs::read_to_string(e.settings()).unwrap(), content, "{tag}: nothing was written");
        assert!(e.backups().is_empty(), "{tag}");
        assert!(err(&o).contains(what), "{tag}: {}", err(&o));
        assert!(out(&o).contains("\"matcher\": \"rate_limit\""), "{tag}: the lines to add by hand are printed: {}", out(&o));
    }
}

#[test]
fn the_file_mode_is_kept_and_a_symlinked_settings_file_stays_a_link() {
    let e = env("mode");
    e.write("{\"model\":\"x\"}");
    std::fs::set_permissions(e.settings(), std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(e.run(&["--apply"]).status.success());
    assert_eq!(std::fs::metadata(e.settings()).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(std::fs::metadata(&e.backups()[0]).unwrap().permissions().mode() & 0o777, 0o600, "the backup is as private as the file");
    // a link into a dotfiles folder: the real file is edited, the link stays a link
    let e2 = env("link");
    let real = e2.root.join("dotfiles").join("claude-settings.json");
    std::fs::create_dir_all(real.parent().unwrap()).unwrap();
    std::fs::write(&real, "{\"model\":\"x\"}").unwrap();
    std::fs::create_dir_all(&e2.config).unwrap();
    std::os::unix::fs::symlink(&real, e2.settings()).unwrap();
    assert!(e2.run(&["--apply"]).status.success());
    assert!(std::fs::symlink_metadata(e2.settings()).unwrap().file_type().is_symlink(), "the link is still a link");
    assert_eq!(serde_json::from_str::<Value>(&std::fs::read_to_string(&real).unwrap()).unwrap()["hooks"]["StopFailure"][0], hook());
}

#[test]
fn it_only_reports_whether_the_mcp_server_is_registered_and_never_registers_it() {
    let e = env("mcp");
    // a fake `claude` that records what it was asked and says "registered"
    let log = e.root.join("claude-calls");
    let script = format!("#!/bin/sh\necho \"$@\" >> {}\n[ \"$1 $2 $3\" = \"mcp get drtasks\" ] && exit 0\nexit 1\n", log.display());
    let fake = e.bin.join("claude");
    common::launch::write_script(&fake, &script).unwrap();
    let o = e.run(&["--apply"]);
    assert!(out(&o).contains("the drtasks MCP server is registered"), "{}", out(&o));
    // not registered
    common::launch::write_script(&fake, &("#!/bin/sh\necho \"$@\" >> ".to_string() + &log.display().to_string() + "\nexit 1\n")).unwrap();
    let o = e.run(&["--apply"]);
    assert!(out(&o).contains("NOT registered"), "{}", out(&o));
    // only `mcp get` was ever called: nothing was registered or removed
    for line in std::fs::read_to_string(&log).unwrap().lines() {
        assert_eq!(line, "mcp get drtasks");
    }
    // without a claude command it says nothing about it
    let e2 = env("mcp2");
    assert!(!out(&e2.run(&["--apply"])).contains("MCP"));
}

#[test]
fn it_needs_neither_a_server_nor_a_token_and_help_describes_it() {
    let e = env("help");
    let o = Command::new(env!("CARGO_BIN_EXE_drtasks")).env_clear().env("PATH", &e.bin).args(["setup", "--help"]).output_within();
    let h = out(&o);
    for word in ["--apply", "--remove", "--allow-tools", "dry run", "backup", "mcp__drtasks", "DRTASKS_SKIP_SETUP", "StopFailure"] {
        assert!(h.to_lowercase().contains(&word.to_lowercase()), "setup --help mentions {word}: {h}");
    }
    // no CLAUDE_CONFIG_DIR and no HOME: a clear message, nothing written
    let o = Command::new(env!("CARGO_BIN_EXE_drtasks")).env_clear().env("PATH", &e.bin).arg("setup").output_within();
    assert_eq!(o.status.code(), Some(1));
    assert!(err(&o).contains("CLAUDE_CONFIG_DIR") && last_line(&out(&o)).starts_with("next: "));
}
