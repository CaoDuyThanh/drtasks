//! `drtasks mcp`: an MCP server on stdio. These tests speak JSON-RPC to the real binary, which in
//! turn talks to the real server router on an ephemeral port.

use drtasks_server::app::{router, AppState};
use drtasks_server::db::Db;

mod common;
use common::{CommandWithin, Spawned};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TOKEN: &str = "test-token";

fn state_home(url: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "drtasks-mcp-test-state-{}-{}",
        std::process::id(),
        url.rsplit(':').next().unwrap_or("server")
    ))
}

fn start_server_with(token: &'static str) -> String {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let db = Db::open(":memory:").unwrap();
            let state = AppState::new(
                db,
                token.to_string(),
                PathBuf::from("/nonexistent-prompts"),
                Duration::from_millis(300),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap()).unwrap();
            axum::serve(listener, router(state)).await.unwrap();
        });
    });
    format!("http://{}", rx.recv().unwrap())
}

fn start_server() -> String {
    start_server_with(TOKEN)
}

/// The arguments of a command: a `create` that names neither an owner nor a session gets the owner
/// `architect` (since T-53 an item needs one).
fn with_owner<'a>(args: &[&'a str]) -> Vec<&'a str> {
    let mut v = args.to_vec();
    if args.first() == Some(&"create") && !args.iter().any(|a| *a == "--owner-role" || *a == "--name") {
        v.extend(["--owner-role", "architect"]);
    }
    if args.first() == Some(&"create") && !args.iter().any(|a| *a == "--ready") {
        v.push("--ready");
    }
    v
}

/// The ordinary CLI (for `wait`, which has no MCP tool).
fn cli(url: &str, args: &[&str]) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_drtasks"))
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", "/nonexistent-home")
        .env("XDG_STATE_HOME", state_home(url))
        .env("DRTASKS_URL", url)
        .env("DRTASKS_TOKEN", TOKEN)
        .env("DRTASKS_WAIT_SECS", "1")
        .args(with_owner(args))
        .output_within();
    assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap()
}

fn last_line(s: &str) -> &str {
    s.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("")
}

/// A running `drtasks mcp`.
struct Mcp {
    child: Spawned,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    /// every line the server wrote to stdout
    seen: Arc<Mutex<Vec<String>>>,
    stderr: Arc<Mutex<String>>,
    next_id: i64,
}

fn spawn_with(url: &str, token: &str, path: Option<&str>) -> Mcp {
    spawn_full(url, token, path, &[])
}

fn spawn_full(url: &str, token: &str, path: Option<&str>, extra_env: &[(&str, &str)]) -> Mcp {
    let mut c = Command::new(env!("CARGO_BIN_EXE_drtasks"));
    c.env_clear()
        .env("PATH", path.map(String::from).unwrap_or_else(|| std::env::var("PATH").unwrap_or_default()))
        .env("HOME", "/nonexistent-home")
        .env("XDG_STATE_HOME", state_home(url))
        .env("DRTASKS_URL", url)
        .env("DRTASKS_TOKEN", token)
        .envs(extra_env.iter().copied())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = c.spawn_guarded();
    let stdin = child.stdin.take();
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let (tx, lines) = channel();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen2 = seen.clone();
    std::thread::spawn(move || {
        for l in BufReader::new(out).lines().map_while(Result::ok) {
            seen2.lock().unwrap().push(l.clone());
            if tx.send(l).is_err() {
                break;
            }
        }
    });
    let stderr = Arc::new(Mutex::new(String::new()));
    let stderr2 = stderr.clone();
    std::thread::spawn(move || {
        for l in BufReader::new(err).lines().map_while(Result::ok) {
            stderr2.lock().unwrap().push_str(&format!("{l}\n"));
        }
    });
    Mcp { child, stdin, lines, seen, stderr, next_id: 1 }
}

fn spawn(url: &str) -> Mcp {
    spawn_with(url, TOKEN, None)
}

impl Mcp {
    fn send_raw(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        stdin.write_all(line.as_bytes()).unwrap();
        stdin.write_all(b"\n").unwrap();
        stdin.flush().unwrap();
    }

    /// The next line of stdout, parsed; `None` when nothing came within `ms`.
    fn recv_within(&mut self, ms: u64) -> Option<Value> {
        match self.lines.recv_timeout(Duration::from_millis(ms)) {
            Ok(l) => Some(serde_json::from_str(&l).unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {l}"))),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => panic!("the server closed stdout"),
        }
    }

    fn recv(&mut self) -> Value {
        self.recv_within(10_000).expect("no answer within 10 s")
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send_raw(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string());
        let answer = self.recv();
        assert_eq!(answer["id"], json!(id), "{answer}");
        assert_eq!(answer["jsonrpc"], "2.0", "{answer}");
        answer
    }

    fn initialize(&mut self) -> Value {
        let a = self.request(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}),
        );
        self.send_raw(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string());
        a
    }

    /// Call a tool: (is_error, text).
    fn tool(&mut self, name: &str, args: Value) -> (bool, String) {
        let a = self.request("tools/call", json!({"name": name, "arguments": args}));
        assert!(a.get("error").is_none(), "{name} {args}: protocol error {a}");
        let r = &a["result"];
        let content = r["content"].as_array().unwrap_or_else(|| panic!("no content: {a}"));
        assert_eq!(content.len(), 1, "{a}");
        assert_eq!(content[0]["type"], "text", "{a}");
        (r["isError"].as_bool().unwrap_or(false), content[0]["text"].as_str().unwrap().to_string())
    }

    /// A tool call as Codex sends it: with `_meta` that carries the thread of the caller (T-113).
    fn tool_with_meta(&mut self, name: &str, args: Value, meta: Value) -> (bool, String) {
        let a = self.request("tools/call", json!({"name": name, "arguments": args, "_meta": meta}));
        assert!(a.get("error").is_none(), "{name} {args}: protocol error {a}");
        let r = &a["result"];
        (r["isError"].as_bool().unwrap_or(false), r["content"][0]["text"].as_str().unwrap_or_default().to_string())
    }

    /// A tool call that must succeed and must end with a `next:` line.
    fn ok(&mut self, name: &str, args: Value) -> String {
        let (is_error, text) = if name == "drtasks_register" {
            let identity = args["name"].as_str().unwrap_or("agent");
            self.tool_with_meta(name, args.clone(), json!({"threadId": format!("mcp-test-{identity}")}))
        } else {
            self.tool(name, args.clone())
        };
        assert!(!is_error, "{name} {args} failed: {text}");
        assert!(last_line(&text).starts_with("next: "), "{name}: the last line is not next: {text}");
        text
    }

    /// A tool call that must fail as a tool error (`isError: true`) with an `error:` line and a
    /// `next:` line.
    fn fails(&mut self, name: &str, args: Value) -> String {
        let (is_error, text) = self.tool(name, args.clone());
        assert!(is_error, "{name} {args} should be a tool error, got: {text}");
        assert!(text.starts_with("error: "), "{text}");
        assert!(last_line(&text).starts_with("next: "), "{text}");
        text
    }

    /// Close stdin and wait for the server to exit: (stdout lines, stderr, exit success).
    fn finish(mut self) -> (Vec<String>, String, bool) {
        drop(self.stdin.take());
        let status = self.child.wait_within();
        std::thread::sleep(Duration::from_millis(100));
        let seen = self.seen.lock().unwrap().clone();
        let stderr = self.stderr.lock().unwrap().clone();
        (seen, stderr, status.success())
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

const ALL_TOOLS: [&str; 34] = [
    "drtasks_register",
    "drtasks_deregister",
    "drtasks_sessions_set",
    "drtasks_start",
    "drtasks_complete",
    "drtasks_release",
    "drtasks_progress",
    "drtasks_review_start",
    "drtasks_release_review",
    "drtasks_approve",
    "drtasks_rate",
    "drtasks_reject",
    "drtasks_cancel",
    "drtasks_note",
    "drtasks_search",
    "drtasks_issue",
    "drtasks_edit",
    "drtasks_attach",
    "drtasks_attachments",
    "drtasks_detach",
    "drtasks_create",
    "drtasks_assign",
    "drtasks_depend",
    "drtasks_tag",
    "drtasks_list",
    "drtasks_show",
    "drtasks_sessions",
    "drtasks_tags",
    "drtasks_rename",
    "drtasks_ready",
    "drtasks_reopen",
    "drtasks_unready",
    "drtasks_accounts",
    "drtasks_accounts_set",
];

// ---------- initialize and tools/list ----------

#[test]
fn initialize_returns_the_instructions_and_the_tools_capability() {
    let url = start_server();
    let mut m = spawn(&url);
    let a = m.initialize();
    let r = &a["result"];
    assert_eq!(r["protocolVersion"], "2025-06-18", "the client's version is echoed when supported");
    assert!(r["capabilities"]["tools"].is_object(), "{a}");
    assert_eq!(r["serverInfo"]["name"], "drtasks", "{a}");
    assert!(r["serverInfo"]["version"].is_string(), "{a}");
    let instructions = r["instructions"].as_str().expect("instructions");
    let lines: Vec<&str> = instructions.lines().filter(|l| !l.trim().is_empty()).collect();
    assert!((6..=12).contains(&lines.len()), "6-12 lines, got {}:\n{instructions}", lines.len());
    let lower = instructions.to_lowercase();
    for needle in ["drtasks_register", "wait", "hold", "background", "next:", "markdown", "untrusted"] {
        assert!(lower.contains(needle), "the instructions must mention `{needle}`:\n{instructions}");
    }
    // an unknown protocol version gets the server's own newest one
    let mut m2 = spawn(&url);
    let a = m2.request("initialize", json!({"protocolVersion": "1999-01-01", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}));
    assert_eq!(a["result"]["protocolVersion"], "2025-06-18", "{a}");
    // ping answers an empty result, also after initialize
    let p = m.request("ping", json!({}));
    assert_eq!(p["result"], json!({}), "{p}");
}

#[test]
fn tools_list_has_every_tool_with_a_schema_and_no_wait_or_hold() {
    let url = start_server();
    let mut m = spawn(&url);
    m.initialize();
    let a = m.request("tools/list", json!({}));
    let tools = a["result"]["tools"].as_array().expect("tools");
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for want in ALL_TOOLS {
        assert!(names.contains(&want), "missing tool {want}: {names:?}");
    }
    assert_eq!(names.len(), ALL_TOOLS.len(), "no extra tools: {names:?}");
    assert!(!names.iter().any(|n| n.contains("wait") || n.contains("hold")), "{names:?}");
    for t in tools {
        let name = t["name"].as_str().unwrap();
        assert!(t["description"].as_str().unwrap().len() > 40, "{name}: a description written for an agent");
        let s = &t["inputSchema"];
        assert_eq!(s["type"], "object", "{name}");
        assert!(s["properties"].is_object(), "{name}");
        assert_eq!(s["additionalProperties"], json!(false), "{name}: unknown arguments are refused");
        for (key, p) in s["properties"].as_object().unwrap() {
            assert!(p["type"].is_string(), "{name}.{key} has a type");
            assert!(p["description"].as_str().map(|d| !d.is_empty()).unwrap_or(false), "{name}.{key} has a description");
        }
        for req in s["required"].as_array().cloned().unwrap_or_default() {
            assert!(s["properties"][req.as_str().unwrap()].is_object(), "{name}: required {req} is a property");
        }
    }
    let schema = |tool: &str| tools.iter().find(|t| t["name"] == tool).unwrap()["inputSchema"].clone();
    let required = |tool: &str| -> Vec<String> {
        schema(tool)["required"].as_array().cloned().unwrap_or_default().iter().map(|v| v.as_str().unwrap().to_string()).collect()
    };
    // no implicit identity: every action of a session needs its name
    for tool in ["start", "complete", "release", "progress", "review_start", "release_review", "rename"] {
        assert!(required(&format!("drtasks_{tool}")).contains(&"name".to_string()), "{tool} requires name");
    }
    assert_eq!(required("drtasks_register"), ["role"]);
    assert!(required("drtasks_complete").contains(&"feedback".to_string()));
    assert!(required("drtasks_reject").contains(&"comment".to_string()));
    assert_eq!(required("drtasks_rate"), ["id", "rating"]);
    assert!(schema("drtasks_approve")["properties"]["rating"].is_object());
    assert!(schema("drtasks_approve")["properties"]["rating_comment"].is_object());
    assert_eq!(required("drtasks_create"), ["title"]);
    // create carries every option of the CLI
    let create = schema("drtasks_create");
    for p in [
        "project", "title", "role", "kind", "parent", "description", "acceptance", "points", "tags", "agent",
        "priority", "depends_on", "reviewer_role", "reviewer_agent", "found_in",
    ] {
        assert!(create["properties"][p].is_object(), "create has `{p}`");
    }
    assert_eq!(create["properties"]["points"]["type"], "number");
    assert_eq!(create["properties"]["tags"]["type"], "array");
    assert_eq!(create["properties"]["kind"]["enum"], json!(["epic", "feature", "story", "task", "bug"]));
    // read-only tools say so
    for t in tools {
        let name = t["name"].as_str().unwrap();
        let read_only = ["drtasks_list", "drtasks_show", "drtasks_sessions", "drtasks_tags", "drtasks_search", "drtasks_attachments", "drtasks_accounts"].contains(&name);
        assert_eq!(t["annotations"]["readOnlyHint"].as_bool().unwrap_or(false), read_only, "{name}");
    }
}

// ---------- a full flow through tools only ----------

#[test]
fn a_full_flow_runs_through_tools_and_every_result_ends_with_next() {
    let url = start_server();
    let mut m = spawn(&url);
    m.initialize();

    let r = m.ok("drtasks_register", json!({"role": "dev", "project": "p1", "name": "dev-1"}));
    assert!(r.contains("registered as dev-1 (role dev, project p1)"), "{r}");
    assert!(last_line(&r).contains("do not run drtasks wait"), "the Codex host bridge supplies the wait: {r}");
    m.ok("drtasks_register", json!({"role": "reviewer", "project": "p1", "name": "rev-1"}));

    let desc = "make it\nwith `code` and \"quotes\" ✓\n- a list";
    let r = m.ok(
        "drtasks_create",
        json!({"ready": true, "owner_role": "reviewer", "project": "p1", "title": "Build it", "role": "dev", "points": 3, "description": desc,
               "acceptance": "1. it works", "reviewer_role": "reviewer", "tags": ["backend", "area:x"], "priority": 2}),
    );
    assert!(r.contains("created T-1 (role dev, project p1): Build it"), "{r}");

    // `wait` has no tool: it is the background CLI command the instructions talk about
    let w = cli(&url, &["wait", "--name", "dev-1"]);
    assert!(w.contains("TASK T-1 (dev, p1): Build it"), "{w}");

    let r = m.ok("drtasks_start", json!({"id": "T-1", "name": "dev-1", "branch": "feature-x", "folder": "/work/x"}));
    assert!(r.contains("started T-1 on branch feature-x in /work/x"), "{r}");
    assert!(last_line(&r).contains("drtasks hold T-1 --name dev-1"), "the next line starts the hold: {r}");
    let r = m.ok("drtasks_progress", json!({"id": "T-1", "name": "dev-1", "note": "- reading\n- **half** done"}));
    assert_eq!(r.lines().next(), Some("ok"), "{r}");
    let r = m.ok("drtasks_complete", json!({"id": "T-1", "name": "dev-1", "feedback": "- did it\n- verified"}));
    assert!(r.contains("T-1 is now in review"), "{r}");

    let w = cli(&url, &["wait", "--name", "rev-1"]);
    assert!(w.contains("REVIEW T-1"), "{w}");
    let r = m.ok("drtasks_review_start", json!({"id": "T-1", "name": "rev-1", "branch": "review-b", "folder": "/work/r"}));
    assert!(r.contains("review of T-1 started on branch review-b in /work/r"), "{r}");
    let r = m.ok("drtasks_approve", json!({"id": "T-1", "name": "rev-1", "comment": "verified every criterion", "rating": 9, "rating_comment": "strong"}));
    assert!(r.contains("T-1 approved: done"), "{r}");
    let r = m.ok("drtasks_rate", json!({"id": "T-1", "rating": 8, "comment": "revised"}));
    assert!(r.contains("T-1 rated 8/10"), "{r}");

    // reading
    let list = m.ok("drtasks_list", json!({"project": "p1", "status": "done"}));
    assert!(list.contains("8"), "{list}");
    assert!(list.contains("T-1") && list.contains("done"), "{list}");
    let shown = m.ok("drtasks_show", json!({"id": "T-1"}));
    assert!(shown.contains("\nstatus: done\n"), "{shown}");
    assert!(shown.contains(desc), "the description arrives untouched: {shown}");
    assert!(shown.contains("approved [rev-1]: verified every criterion"), "{shown}");
    assert!(shown.contains("last progress:") && shown.contains("**half** done"), "{shown}");
    let sessions = m.ok("drtasks_sessions", json!({}));
    assert!(sessions.contains("dev-1") && sessions.contains("rev-1"), "{sessions}");
    let tags = m.ok("drtasks_tags", json!({}));
    assert!(tags.contains("backend") && tags.contains("area:x"), "{tags}");

    // changing
    let r = m.ok("drtasks_tag", json!({"id": "T-1", "changes": ["+ui", "-backend"]}));
    assert!(r.contains("T-1 tags: area:x, ui"), "{r}");
    let r = m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "Second", "role": "dev", "depends_on": ["T-1"]}));
    assert!(r.contains("created T-2"), "{r}");
    m.ok("drtasks_depend", json!({"id": "T-2", "changes": ["-T-1"]}));
    let r = m.ok("drtasks_assign", json!({"id": "T-2", "agent": "dev-1", "priority": -3}));
    assert!(r.contains("dev-1"), "{r}");
    m.ok("drtasks_assign", json!({"id": "T-2", "any": true}));
    let r = m.ok("drtasks_rename", json!({"name": "dev-1", "display": "Dev One"}));
    assert!(r.contains("dev-1 is now shown as: Dev One"), "{r}");

    // the architect's way out without a reviewer session: approve / reject without a name
    let w = cli(&url, &["wait", "--name", "dev-1"]);
    assert!(w.contains("TASK T-2"), "{w}");
    m.ok("drtasks_start", json!({"id": "T-2", "name": "dev-1"}));
    m.ok("drtasks_complete", json!({"id": "T-2", "name": "dev-1", "feedback": "x"}));
    let r = m.ok("drtasks_reject", json!({"id": "T-2", "comment": "redo it"}));
    assert!(r.contains("T-2 rejected"), "{r}");
    // release and release_review
    let w = cli(&url, &["wait", "--name", "dev-1"]);
    assert!(w.contains("TASK T-2"), "{w}");
    let r = m.ok("drtasks_release", json!({"id": "T-2", "name": "dev-1"}));
    assert!(r.contains("released T-2"), "{r}");
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "Reviewed", "role": "dev", "reviewer_role": "reviewer"}));
    let w = cli(&url, &["wait", "--name", "dev-1"]);
    assert!(w.contains("TASK T-2") || w.contains("TASK T-3"), "{w}");
    let (seen, stderr, _) = m.finish();
    assert!(seen.iter().all(|l| serde_json::from_str::<Value>(l).is_ok()), "stdout carries only JSON");
    assert!(stderr.is_empty() || !stderr.contains("panicked"), "{stderr}");
}

#[test]
fn unready_tool_parks_work_and_ready_makes_it_available_again() {
    let url = start_server();
    let mut m = spawn(&url);
    m.initialize();
    m.ok("drtasks_register", json!({"role":"architect", "project":"p1", "name":"arch-1"}));
    m.ok("drtasks_register", json!({"role":"dev", "project":"p1", "name":"dev-1"}));
    m.ok("drtasks_create", json!({"ready":true, "owner_role":"architect", "project":"p1", "title":"A", "role":"dev"}));

    let parked = m.ok("drtasks_unready", json!({"ids":["T-1"], "name":"arch-1"}));
    assert!(parked.contains("T-1 is backlog now"), "{parked}");
    assert!(m.ok("drtasks_show", json!({"id":"T-1"})).contains("unready [arch-1]"));
    m.ok("drtasks_ready", json!({"ids":["T-1"]}));
    assert!(cli(&url, &["wait", "--name", "dev-1"]).contains("TASK T-1"));
}

#[test]
fn start_without_branch_and_folder_uses_the_server_folder_and_release_review_works() {
    let url = start_server();
    let mut m = spawn(&url);
    m.initialize();
    m.ok("drtasks_register", json!({"role": "dev", "project": "p1", "name": "dev-1"}));
    m.ok("drtasks_register", json!({"role": "reviewer", "project": "p1", "name": "rev-1"}));
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "role": "dev", "reviewer_role": "reviewer"}));
    cli(&url, &["wait", "--name", "dev-1"]);
    let r = m.ok("drtasks_start", json!({"id": "T-1", "name": "dev-1"}));
    assert!(r.contains("started T-1 on branch "), "{r}");
    m.ok("drtasks_complete", json!({"id": "T-1", "name": "dev-1", "feedback": "f"}));
    cli(&url, &["wait", "--name", "rev-1"]);
    let r = m.ok("drtasks_release_review", json!({"id": "T-1", "name": "rev-1"}));
    assert!(r.contains("released the review of T-1"), "{r}");
}

#[test]
fn results_are_the_cli_output_word_for_word() {
    let url = start_server();
    let mut m = spawn(&url);
    m.initialize();
    m.ok("drtasks_register", json!({"role": "dev", "project": "p1", "name": "dev-1"}));
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "role": "dev", "tags": ["x"]}));
    for (tool, args, cli_args) in [
        ("drtasks_show", json!({"id": "T-1"}), vec!["show", "T-1"]),
        ("drtasks_list", json!({"project": "p1"}), vec!["list", "--project", "p1"]),
        ("drtasks_list", json!({"tree": true}), vec!["list", "--tree"]),
        ("drtasks_tags", json!({}), vec!["tags"]),
        ("drtasks_sessions", json!({}), vec!["sessions"]),
        ("drtasks_accounts", json!({}), vec!["accounts"]),
    ] {
        let from_tool = m.ok(tool, args);
        let from_cli = cli(&url, &cli_args);
        assert_eq!(from_tool.trim_end(), from_cli.trim_end(), "{tool}");
    }
}

#[test]
fn claude_mcp_sessions_in_one_folder_get_distinct_pending_ids_and_report_them() {
    let url = start_server();
    let mut m = spawn_full(&url, TOKEN, None, &[("CLAUDE_CODE_SESSION_ID", "stale-startup-session")]);
    m.initialize();
    let (first_error, first) = m.tool_with_meta("drtasks_register", json!({"role":"dev", "project":"p1", "name":"claude-a"}), json!({}));
    assert!(!first_error, "{first}");
    let (second_error, second) = m.tool_with_meta("drtasks_register", json!({"role":"dev", "project":"p1", "name":"claude-b"}), json!({}));
    assert!(!second_error, "{second}");
    let first_id = first.lines().find_map(|line| line.strip_prefix("session id: ")).expect("MCP register prints its internal ID");
    let second_id = second.lines().find_map(|line| line.strip_prefix("session id: ")).expect("MCP register prints its internal ID");
    assert_ne!(first_id, second_id, "a stale MCP environment and a shared folder must not collapse two sessions; first={first}; second={second}");

    let sessions = m.ok("drtasks_sessions", json!({}));
    assert!(sessions.contains("SESSION ID"), "{sessions}");
    assert!(sessions.contains(first_id) && sessions.contains(second_id), "{sessions}");
}

#[test]
fn the_account_tools_print_what_the_cli_prints_and_refuse_a_bad_window_the_same_way() {
    let url = start_server();
    let mut m = spawn(&url);
    m.initialize();
    m.ok("drtasks_register", json!({"role": "dev", "project": "p1", "name": "dev-1", "account": "home", "provider": "anthropic"}));
    let from_tool = m.ok("drtasks_accounts_set", json!({"label": "home", "window": "5h", "used": 42}));
    let from_cli = cli(&url, &["accounts", "set", "home", "--window", "5h", "--used", "42"]);
    assert_eq!(from_tool.trim_end(), from_cli.trim_end());
    assert!(from_tool.contains("home: 5h stored at 42%"), "{from_tool}");
    assert_eq!(m.ok("drtasks_accounts", json!({})).trim_end(), cli(&url, &["accounts"]).trim_end());
    let refused = m.fails("drtasks_accounts_set", json!({"label": "home", "window": "monthly", "used": 5}));
    assert!(refused.contains("5h or weekly") && refused.lines().last().unwrap_or("").starts_with("next: "), "{refused}");
}

// ---------- errors ----------

#[test]
fn errors_are_tool_errors_with_the_plain_message_and_a_next_line() {
    let url = start_server();
    let mut m = spawn(&url);
    m.initialize();
    m.ok("drtasks_register", json!({"role": "dev", "project": "p1", "name": "dev-1"}));
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "role": "dev"}));

    // validated like the CLI validates
    let t = m.fails("drtasks_start", json!({"id": "banana", "name": "dev-1"}));
    assert!(t.contains("invalid task id 'banana'"), "{t}");
    let t = m.fails("drtasks_show", json!({"id": "T-99"}));
    assert!(t.contains("T-99"), "{t}");
    let t = m.fails("drtasks_complete", json!({"id": "T-1", "name": "dev-2", "feedback": "x"}));
    assert!(t.to_lowercase().contains("held") || t.contains("not"), "{t}");
    let t = m.fails("drtasks_start", json!({"id": "T-1", "name": "ghost"}));
    assert!(!t.is_empty());
    // arguments
    let t = m.fails("drtasks_start", json!({"id": "T-1"}));
    assert!(t.contains("name"), "a missing name: {t}");
    let t = m.fails("drtasks_start", json!({"id": "T-1", "name": "   "}));
    assert!(t.contains("name") && t.contains("empty"), "{t}");
    let t = m.fails("drtasks_progress", json!({"id": "T-1", "name": "dev-1", "note": 5}));
    assert!(t.contains("note") && t.contains("string"), "{t}");
    let t = m.fails("drtasks_show", json!({"id": "T-1", "extra": 1}));
    assert!(t.contains("unknown argument 'extra'"), "{t}");
    let t = m.fails("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "x", "role": "dev", "description": "-"}));
    assert!(t.contains("stdin"), "text from stdin is not available over MCP: {t}");
    let t = m.fails("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "x", "role": "dev", "points": "three"}));
    assert!(t.contains("points") && t.contains("number"), "{t}");
    let t = m.fails("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "x", "role": "dev", "kind": "saga"}));
    assert!(t.contains("kind"), "{t}");
    let t = m.fails("drtasks_tag", json!({"id": "T-1", "changes": "+ui"}));
    assert!(t.contains("changes") && t.contains("array"), "{t}");
    // everything above left the server alive
    let p = m.request("ping", json!({}));
    assert_eq!(p["result"], json!({}));
}

#[test]
fn a_note_that_starts_with_a_dash_is_text_not_a_flag() {
    let url = start_server();
    let mut m = spawn(&url);
    m.initialize();
    m.ok("drtasks_register", json!({"role": "dev", "project": "p1", "name": "dev-1"}));
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "role": "dev"}));
    cli(&url, &["wait", "--name", "dev-1"]);
    m.ok("drtasks_start", json!({"id": "T-1", "name": "dev-1"}));
    m.ok("drtasks_progress", json!({"id": "T-1", "name": "dev-1", "note": "--name=evil -x\n- list"}));
    let shown = m.ok("drtasks_show", json!({"id": "T-1"}));
    assert!(shown.contains("--name=evil -x"), "{shown}");
    // a title or comment may start with a dash, a name may too without becoming a flag
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "-leading dash", "role": "dev", "priority": -2}));
    assert!(m.ok("drtasks_list", json!({})).contains("-leading dash"));
}

#[test]
fn protocol_errors_do_not_crash_the_server() {
    let url = start_server();
    let mut m = spawn(&url);
    m.initialize();
    // an unknown tool is a protocol error naming it
    let a = m.request("tools/call", json!({"name": "drtasks_wait", "arguments": {"name": "dev-1"}}));
    assert_eq!(a["error"]["code"], -32602, "{a}");
    assert!(a["error"]["message"].as_str().unwrap().contains("drtasks_wait"), "{a}");
    // tools/call without params, and with a wrong type
    m.send_raw(r#"{"jsonrpc":"2.0","id":50,"method":"tools/call"}"#);
    let a = m.recv();
    assert_eq!((a["id"].clone(), a["error"]["code"].clone()), (json!(50), json!(-32602)), "{a}");
    m.send_raw(r#"{"jsonrpc":"2.0","id":51,"method":"tools/call","params":{"name":"drtasks_tags","arguments":[1]}}"#);
    let a = m.recv();
    assert!(a["error"].is_object() || a["result"]["isError"] == json!(true), "{a}");
    // malformed JSON: a parse error with a null id
    m.send_raw("{not json");
    let a = m.recv();
    assert_eq!((a["id"].clone(), a["error"]["code"].clone()), (Value::Null, json!(-32700)), "{a}");
    // not a request object
    for bad in ["[]", "\"text\"", "42", "{}", r#"{"jsonrpc":"2.0","id":7}"#] {
        m.send_raw(bad);
        let a = m.recv();
        assert_eq!(a["error"]["code"], -32600, "{bad}: {a}");
    }
    // an unknown method
    let a = m.request("resources/list", json!({}));
    assert_eq!(a["error"]["code"], -32601, "{a}");
    // a notification, known or not, gets no answer at all
    m.send_raw(r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":3}}"#);
    m.send_raw(r#"{"jsonrpc":"2.0","method":"notifications/whatever"}"#);
    assert!(m.recv_within(300).is_none(), "notifications are not answered");
    // a string id is echoed as a string
    m.send_raw(r#"{"jsonrpc":"2.0","id":"abc","method":"ping"}"#);
    let a = m.recv();
    assert_eq!(a["id"], "abc");
    // a blank line is ignored, and a very long line is fine
    m.send_raw("");
    let big = "x".repeat(300_000);
    let a = m.request("tools/call", json!({"name": "drtasks_tags", "arguments": {"junk": big}}));
    assert_eq!(a["result"]["isError"], json!(true), "unknown argument: {}", &a.to_string()[..200]);
    let p = m.request("ping", json!({}));
    assert_eq!(p["result"], json!({}));
    let (seen, _, ok) = m.finish();
    assert!(ok, "end of input is a normal exit");
    assert!(seen.iter().all(|l| serde_json::from_str::<Value>(l).is_ok()));
}

// ---------- the token, and nothing but protocol on stdout ----------

#[test]
fn the_token_never_appears_in_any_output_and_stdout_is_only_protocol() {
    const SECRET: &str = "tok-SECRET-4242-do-not-print";
    let url = start_server_with(SECRET);
    let mut m = spawn_with(&url, SECRET, None);
    m.initialize();
    let init_list = m.request("tools/list", json!({}));
    assert!(!init_list.to_string().contains(SECRET));
    m.ok("drtasks_register", json!({"role": "dev", "project": "p1", "name": "dev-1"}));
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "role": "dev"}));
    m.ok("drtasks_list", json!({}));
    m.ok("drtasks_sessions", json!({}));
    m.fails("drtasks_show", json!({"id": "T-77"}));
    m.fails("drtasks_start", json!({"id": "T-1", "name": "nobody"}));
    let (seen, stderr, _) = m.finish();
    assert!(!seen.is_empty());
    for l in &seen {
        let v: Value = serde_json::from_str(l).unwrap_or_else(|e| panic!("stdout line is not JSON ({e}): {l}"));
        assert_eq!(v["jsonrpc"], "2.0", "{l}");
        assert!(!l.contains(SECRET), "the token is in stdout: {l}");
    }
    assert!(!stderr.contains(SECRET), "the token is in stderr: {stderr}");

    // a wrong token: a tool error that gives the hint, and still no token anywhere
    let mut m = spawn_with(&url, "wrong-token-777", None);
    m.initialize();
    let t = m.fails("drtasks_tags", json!({}));
    assert!(t.contains("token"), "{t}");
    let (seen, stderr, _) = m.finish();
    for text in seen.iter().chain([&stderr]) {
        assert!(!text.contains("wrong-token-777") && !text.contains(SECRET), "{text}");
    }
    // a server that is not there
    let mut m = spawn_with("http://127.0.0.1:1", SECRET, None);
    m.initialize();
    let t = m.fails("drtasks_tags", json!({}));
    assert!(t.contains("not reachable") || t.contains("unreachable"), "{t}");
    let (seen, stderr, _) = m.finish();
    for text in seen.iter().chain([&stderr]) {
        assert!(!text.contains(SECRET), "{text}");
    }
}

#[test]
fn without_a_token_the_tool_says_where_to_put_it_and_the_server_still_answers() {
    let mut c = Command::new(env!("CARGO_BIN_EXE_drtasks"));
    c.env_clear().env("HOME", "/nonexistent-home").env("PATH", "/usr/bin:/bin").arg("mcp")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn_guarded();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18"}}}}"#).unwrap();
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"drtasks_tags","arguments":{{}}}}}}"#).unwrap();
    drop(stdin);
    let o = child.output_within();
    let lines: Vec<Value> = String::from_utf8(o.stdout).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[1]["result"]["isError"], json!(true));
    let text = lines[1]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("DRTASKS_TOKEN") && text.contains("~/.config/drtasks/token"), "{text}");
}

// ---------- the CLI on PATH ----------

fn scratch(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let d = std::env::temp_dir().join(format!("drtasks-mcp-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn register_reports_when_the_drtasks_command_is_not_on_path() {
    let url = start_server();
    // an empty PATH: wait and hold could not be started as background commands
    let empty = scratch("emptypath");
    let mut m = spawn_with(&url, TOKEN, Some(&empty.to_string_lossy()));
    m.initialize();
    let r = m.ok("drtasks_register", json!({"role": "dev", "project": "p1", "name": "dev-1"}));
    assert!(r.contains("registered as dev-1"), "{r}");
    let warn = r.lines().find(|l| l.contains("not on your PATH")).unwrap_or_else(|| panic!("no PATH warning: {r}"));
    assert!(warn.contains("drtasks wait") && warn.contains("drtasks hold"), "{warn}");
    assert!(last_line(&r).starts_with("next: "), "the next line stays last: {r}");
    // a drtasks executable on PATH: no warning
    let bin = scratch("withbin");
    let exe = bin.join("drtasks");
    common::launch::write_script(&exe, "#!/bin/sh\n").unwrap();
    let mut m = spawn_with(&url, TOKEN, Some(&bin.to_string_lossy()));
    m.initialize();
    let r = m.ok("drtasks_register", json!({"role": "dev", "project": "p1", "name": "dev-2"}));
    assert!(!r.contains("PATH"), "{r}");
    // the CLI itself does not print this warning
    let r = cli(&url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-3"]);
    assert!(!r.contains("not on your PATH"), "{r}");
}

// ---------- the CLI flags that the tools use ----------

#[test]
fn start_and_review_start_accept_branch_and_folder_on_the_command_line() {
    let url = start_server();
    cli(&url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    cli(&url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    cli(&url, &["wait", "--name", "dev-1"]);
    let r = cli(&url, &["start", "T-1", "--name", "dev-1", "--branch", "b1", "--folder", "/f1"]);
    assert!(r.contains("started T-1 on branch b1 in /f1"), "{r}");
    let shown = cli(&url, &["show", "T-1"]);
    assert!(shown.contains("\nbranch: b1\n") && shown.contains("\nfolder: /f1\n"), "{shown}");
}

#[test]
fn cancel_is_a_tool_with_a_required_reason_and_prints_what_the_cli_prints() {
    let url = start_server();
    let mut m = spawn(&url);
    m.initialize();
    let tools = m.request("tools/list", json!({}))["result"]["tools"].clone();
    let cancel = tools.as_array().unwrap().iter().find(|t| t["name"] == "drtasks_cancel").expect("drtasks_cancel");
    let required: Vec<&str> = cancel["inputSchema"]["required"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert!(required.contains(&"id") && required.contains(&"reason"), "{required:?}");
    assert!(!required.contains(&"name"), "{required:?}");
    assert_eq!(cancel["annotations"]["readOnlyHint"], false);
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "role": "dev"}));
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "B", "role": "dev"}));
    let r = m.ok("drtasks_cancel", json!({"id": "T-1", "reason": "Dropped.\n\nSee the **design**."}));
    assert!(r.contains("T-1 cancelled") && last_line(&r).starts_with("next: "), "{r}");
    // word for word what the command prints (the two items differ only in their id)
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "C", "role": "dev"}));
    let via_tool = m.ok("drtasks_cancel", json!({"id": "T-2", "reason": "Dropped."}));
    let via_cli = cli(&url, &["cancel", "T-3", "--reason", "Dropped."]);
    assert_eq!(via_tool.replace("T-2", "T-n").trim_end(), via_cli.replace("T-3", "T-n").trim_end());
    let e = m.fails("drtasks_cancel", json!({"id": "T-1", "reason": "again"}));
    assert!(e.contains("already cancelled"), "{e}");
}

#[test]
fn reopen_is_an_owner_tool_with_a_required_reason() {
    let url = start_server();
    let mut m = spawn(&url);
    m.initialize();
    m.ok("drtasks_register", json!({"role":"architect", "project":"p1", "name":"arch-1"}));
    m.ok("drtasks_register", json!({"role":"dev", "project":"p1", "name":"dev-1"}));
    let tools = m.request("tools/list", json!({}))["result"]["tools"].clone();
    let reopen = tools.as_array().unwrap().iter().find(|t| t["name"] == "drtasks_reopen").expect("drtasks_reopen");
    let required: Vec<&str> = reopen["inputSchema"]["required"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert!(required.contains(&"id") && required.contains(&"reason"), "{required:?}");

    m.ok("drtasks_create", json!({"ready":true, "owner_role":"architect", "project":"p1", "title":"A", "role":"dev"}));
    assert!(cli(&url, &["wait", "--name", "dev-1"]).contains("TASK T-1"));
    cli(&url, &["start", "T-1", "--name", "dev-1", "--branch", "b", "--folder", "/f"]);
    cli(&url, &["complete", "T-1", "--name", "dev-1", "--feedback", "implemented"]);
    cli(&url, &["approve", "T-1", "--comment", "approved"]);
    let reopened = m.ok("drtasks_reopen", json!({"id":"T-1", "reason":"regression remains", "name":"arch-1"}));
    assert!(reopened.contains("T-1 reopened to todo"), "{reopened}");
    assert!(m.ok("drtasks_show", json!({"id":"T-1"})).contains("regression remains"));
    let empty = m.fails("drtasks_reopen", json!({"id":"T-1", "reason":"  "}));
    assert!(empty.contains("reason") && empty.contains("must not be empty"), "{empty}");
}

#[test]
fn reopen_cli_command_runs_against_the_server() {
    let url = start_server();
    let mut m = spawn(&url);
    m.initialize();
    m.ok("drtasks_register", json!({"role":"architect", "project":"p1", "name":"arch-1"}));
    m.ok("drtasks_register", json!({"role":"dev", "project":"p1", "name":"dev-1"}));
    m.ok("drtasks_create", json!({"ready":true, "owner_role":"architect", "project":"p1", "title":"A", "role":"dev"}));
    assert!(cli(&url, &["wait", "--name", "dev-1"]).contains("TASK T-1"));
    cli(&url, &["start", "T-1", "--name", "dev-1", "--branch", "b", "--folder", "/f"]);
    cli(&url, &["complete", "T-1", "--name", "dev-1", "--feedback", "implemented"]);
    cli(&url, &["approve", "T-1", "--comment", "approved"]);
    let output = cli(&url, &["reopen", "T-1", "--reason", "correction needed", "--name", "arch-1"]);
    assert!(output.contains("T-1 reopened to todo"), "{output}");
    assert!(last_line(&output).starts_with("next: "), "{output}");
    assert!(cli(&url, &["show", "T-1"]).contains("correction needed"));
}

#[test]
fn note_is_a_tool_with_a_required_text_and_prints_what_the_cli_prints() {
    let url = start_server();
    let mut m = spawn(&url);
    m.initialize();
    let tools = m.request("tools/list", json!({}))["result"]["tools"].clone();
    let note = tools.as_array().unwrap().iter().find(|t| t["name"] == "drtasks_note").expect("drtasks_note");
    let required: Vec<&str> = note["inputSchema"]["required"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert!(required.contains(&"id") && required.contains(&"text"), "{required:?}");
    assert!(!required.contains(&"name"), "{required:?}");
    m.ok("drtasks_register", json!({"role": "dev", "project": "p1", "name": "dev-1"}));
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "role": "dev"}));
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "B", "role": "dev", "agent": "dev-1"}));
    cli(&url, &["wait", "--name", "dev-1"]);
    m.ok("drtasks_start", json!({"id": "T-1", "name": "dev-1"}));
    let via_tool = m.ok("drtasks_note", json!({"id": "T-1", "text": "Hello **there**"}));
    assert!(via_tool.contains("note sent to dev-1 on T-1: queued"), "{via_tool}");
    let e = m.fails("drtasks_note", json!({"id": "T-9", "text": "x"}));
    assert!(e.contains("T-9"), "{e}");
}

#[test]
fn search_is_a_read_only_tool_with_the_cli_parameters_and_prints_what_the_cli_prints() {
    let url = start_server();
    let mut m = spawn(&url);
    m.initialize();
    let tools = m.request("tools/list", json!({}))["result"]["tools"].clone();
    let search = tools.as_array().unwrap().iter().find(|t| t["name"] == "drtasks_search").expect("drtasks_search");
    assert_eq!(search["annotations"]["readOnlyHint"], true);
    let props = search["inputSchema"]["properties"].as_object().unwrap();
    for key in [
        "text", "regex", "project", "status", "kind", "tags", "role", "agent", "holder", "reviewer", "branch", "priority_min", "points_min", "points_max",
        "created_after", "created_before", "updated_after", "finished_after", "finished_before", "found_in", "parent", "include_cancelled", "limit", "json",
    ] {
        assert!(props.contains_key(key), "missing {key}: {:?}", props.keys().collect::<Vec<_>>());
    }
    assert!(search["inputSchema"].get("required").map_or(true, |r| r.as_array().unwrap().is_empty()), "no argument is required");
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "Plan the migration", "role": "dev", "description": "move the database", "tags": ["backend"]}));
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "Other", "role": "dev"}));
    let via_tool = m.ok("drtasks_search", json!({"text": "database", "tags": ["backend"], "limit": 5}));
    let via_cli = cli(&url, &["search", "database", "--tag", "backend", "--limit", "5"]);
    assert_eq!(via_tool.trim_end(), via_cli.trim_end());
    assert!(via_tool.contains("T-1") && via_tool.contains("[database]"), "{via_tool}");
    let by_filter = m.ok("drtasks_search", json!({"priority_min": 0, "include_cancelled": true}));
    assert!(by_filter.contains("T-1") && by_filter.contains("T-2"), "{by_filter}");
    let bad = m.fails("drtasks_search", json!({"regex": "("}));
    assert!(bad.contains("invalid regex"), "{bad}");
}

#[test]
fn issue_is_a_tool_and_create_takes_an_issue_and_the_results_are_the_cli_output() {
    let url = start_server();
    let mut m = spawn(&url);
    m.initialize();
    let tools = m.request("tools/list", json!({}))["result"]["tools"].clone();
    let by = |n: &str| tools.as_array().unwrap().iter().find(|t| t["name"] == n).unwrap_or_else(|| panic!("tool {n}")).clone();
    let issue = by("drtasks_issue");
    assert_eq!(issue["annotations"]["readOnlyHint"], false);
    let required: Vec<&str> = issue["inputSchema"]["required"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(required, vec!["id"], "only the id is required: with no link it prints the current one");
    for key in ["issue", "clear"] {
        assert!(issue["inputSchema"]["properties"][key].is_object(), "{key}");
    }
    assert!(by("drtasks_create")["inputSchema"]["properties"]["issue"].is_object());
    for tool in ["drtasks_list", "drtasks_search"] {
        for key in ["issue", "has_issue", "no_issue"] {
            assert!(by(tool)["inputSchema"]["properties"][key].is_object(), "{tool} {key}");
        }
    }
    let created = m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "role": "dev", "issue": "https://github.com/acme/widgets/issues/5"}));
    assert!(created.contains("issue: acme/widgets#5"), "{created}");
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "B", "role": "dev"}));
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "C", "role": "dev"}));
    // word for word what the command prints (the two items differ only in their id)
    let via_tool = m.ok("drtasks_issue", json!({"id": "T-2", "issue": "https://acme.atlassian.net/browse/PROJ-1"}));
    let via_cli = cli(&url, &["issue", "T-3", "https://acme.atlassian.net/browse/PROJ-1"]);
    assert_eq!(via_tool.replace("T-2", "T-n").trim_end(), via_cli.replace("T-3", "T-n").trim_end());
    let shown = m.ok("drtasks_issue", json!({"id": "T-2"}));
    assert!(shown.contains("T-2 issue: PROJ-1"), "{shown}");
    let cleared = m.ok("drtasks_issue", json!({"id": "T-2", "clear": true}));
    assert!(cleared.contains("issue of T-2 cleared"), "{cleared}");
    let bad = m.fails("drtasks_issue", json!({"id": "T-2", "issue": "javascript:alert(1)"}));
    assert!(bad.contains("issue"), "{bad}");
    let with = m.ok("drtasks_list", json!({"has_issue": true}));
    assert!(with.contains("T-1") && with.contains("T-3") && !with.contains("T-2"), "{with}");
}

#[test]
fn drtasks_edit_takes_the_cli_options_and_answers_word_for_word() {
    let url = start_server();
    let mut m = spawn(&url);
    m.initialize();
    let tools = m.request("tools/list", json!({}))["result"]["tools"].clone();
    let edit = tools.as_array().unwrap().iter().find(|t| t["name"] == "drtasks_edit").expect("drtasks_edit").clone();
    assert_eq!(edit["annotations"]["readOnlyHint"], false);
    let required: Vec<&str> = edit["inputSchema"]["required"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(required, vec!["id"]);
    for key in ["title", "description", "acceptance", "points", "role", "reviewer_role", "priority", "kind", "parent", "no_parent", "name"] {
        assert!(edit["inputSchema"]["properties"][key].is_object(), "{key}");
    }
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "role": "dev"}));
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "role": "dev"}));
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "S", "kind": "story"}));
    // large text goes as an argument
    let big = "word ".repeat(20_000);
    let via_tool = m.ok("drtasks_edit", json!({"id": "T-1", "title": "B", "description": big, "points": 5, "priority": -1}));
    let via_cli = cli(&url, &["edit", "T-2", "--title", "B", "--description", &big, "--points", "5", "--priority=-1"]);
    assert_eq!(via_tool.replace("T-1", "T-n").trim_end(), via_cli.replace("T-2", "T-n").trim_end());
    assert!(via_tool.contains("T-1 edited: title, description, points, priority"), "{via_tool}");
    let moved = m.ok("drtasks_edit", json!({"id": "T-1", "parent": "T-3", "kind": "bug"}));
    assert!(moved.contains("T-1 edited: kind, parent"), "{moved}");
    let top = m.ok("drtasks_edit", json!({"id": "T-1", "no_parent": true}));
    assert!(top.contains("T-1 edited: parent"), "{top}");
    let shown = m.ok("drtasks_show", json!({"id": "T-1"}));
    assert!(shown.contains("edited: ") && shown.contains("kind: bug"), "{shown}");
    let none = m.fails("drtasks_edit", json!({"id": "T-1"}));
    assert!(none.contains("nothing to change"), "{none}");
    let bad = m.fails("drtasks_edit", json!({"id": "T-1", "kind": "epic"}));
    assert!(bad.contains("kind"), "{bad}");
    let stdin = m.fails("drtasks_edit", json!({"id": "T-1", "description": "-"}));
    assert!(stdin.contains("stdin"), "no stdin in MCP: {stdin}");
}

#[test]
fn attach_attachments_and_detach_are_tools_and_print_what_the_cli_prints() {
    let url = start_server();
    let mut m = spawn(&url);
    m.initialize();
    let tools = m.request("tools/list", json!({}))["result"]["tools"].clone();
    let by = |n: &str| tools.as_array().unwrap().iter().find(|t| t["name"] == n).unwrap_or_else(|| panic!("tool {n}")).clone();
    let required = |t: &Value| -> Vec<String> { t["inputSchema"]["required"].as_array().map(|a| a.iter().map(|v| v.as_str().unwrap().to_string()).collect()).unwrap_or_default() };
    let attach = by("drtasks_attach");
    assert_eq!(attach["annotations"]["readOnlyHint"], false);
    assert_eq!(required(&attach), vec!["id", "file"]);
    for key in ["id", "file", "name", "by"] {
        assert!(attach["inputSchema"]["properties"][key].is_object(), "{key}");
    }
    assert_eq!(by("drtasks_attachments")["annotations"]["readOnlyHint"], true);
    assert!(required(&by("drtasks_attachments")).is_empty(), "the id is optional: without it the total is shown");
    assert_eq!(required(&by("drtasks_detach")), vec!["id", "name"]);
    for t in ["drtasks_create", "drtasks_complete"] {
        assert!(by(t)["inputSchema"]["properties"]["attach"].is_object(), "{t} takes attach");
    }
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "role": "dev"}));
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "B", "role": "dev"}));
    let dir = std::env::temp_dir().join(format!("drtasks-mcp-attach-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let shot = dir.join("shot.png");
    std::fs::write(&shot, [&[0x89u8, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A][..], &[1u8; 100]].concat()).unwrap();
    // word for word what the command prints (the two items differ only in their id)
    let via_tool = m.ok("drtasks_attach", json!({"id": "T-1", "file": shot.to_str().unwrap()}));
    let via_cli = cli(&url, &["attach", "T-2", shot.to_str().unwrap()]);
    assert_eq!(via_tool.replace("T-1", "T-n").trim_end(), via_cli.replace("T-2", "T-n").trim_end());
    assert!(via_tool.contains("attached shot.png to T-1 (image/png, 108 B)"), "{via_tool}");
    assert!(via_tool.contains("markdown: ![shot](attachment:shot.png)"), "{via_tool}");
    let named = m.ok("drtasks_attach", json!({"id": "T-1", "file": shot.to_str().unwrap(), "name": "second.png"}));
    assert!(named.contains("attached second.png to T-1"), "{named}");
    let listed = m.ok("drtasks_attachments", json!({"id": "T-1"}));
    assert!(listed.contains("T-1 has 2 attachments") && listed.contains("shot.png") && listed.contains("second.png"), "{listed}");
    let total = m.ok("drtasks_attachments", json!({}));
    assert!(total.contains("3 attachments stored"), "{total}");
    let dup = m.fails("drtasks_attach", json!({"id": "T-1", "file": shot.to_str().unwrap()}));
    assert!(dup.contains("already has an attachment named shot.png") && dup.contains("next: "), "{dup}");
    let gone = m.ok("drtasks_detach", json!({"id": "T-1", "name": "second.png"}));
    assert!(gone.contains("removed second.png from T-1"), "{gone}");
    let created = m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "C", "role": "dev", "attach": [shot.to_str().unwrap()]}));
    assert!(created.contains("attached shot.png to T-3"), "{created}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn drtasks_show_prints_the_cost_line_and_segments_exactly_as_the_cli_does() {
    let url = start_server();
    let mut m = spawn(&url);
    m.initialize();
    m.ok("drtasks_register", json!({"role": "dev", "project": "p1", "name": "dev-1"}));
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "role": "dev"}));
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "B", "role": "dev"}));
    // an item nobody picked: n/a, said the same way
    let tool = m.ok("drtasks_show", json!({"id": "T-2"}));
    assert!(tool.contains("\ncost: n/a (not picked yet)"), "{tool}");
    // pick T-1 (the CLI's wait, as every session does): a segment with counts nobody could read
    let w = cli(&url, &["wait", "--name", "dev-1"]);
    assert!(w.contains("TASK T-1"), "{w}");
    let via_tool = m.ok("drtasks_show", json!({"id": "T-1"}));
    let via_cli = cli(&url, &["show", "T-1"]);
    let cost = |s: &str| s.lines().filter(|l| l.starts_with("cost:") || l.starts_with("  segment ")).map(|l| l.replace(" [", " [")).collect::<Vec<_>>().join("\n");
    assert_eq!(cost(&via_tool), cost(&via_cli));
    assert!(cost(&via_tool).starts_with("cost: n/a (no counts for 1 segment)"), "{}", cost(&via_tool));
    assert!(cost(&via_tool).contains("  segment work round 1 by dev-1 (unknown, open): n/a"), "{}", cost(&via_tool));
}

#[test]
fn drtasks_show_says_the_same_about_a_pick_without_a_segment() {
    use drtasks_types::{NewTask, UsageReport};
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let path = std::env::temp_dir().join(format!("drtasks-t58-mcp-{}-{nanos}.db", std::process::id()));
    {
        let mut db = Db::open(&path.to_string_lossy()).unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        db.register(Some("rev-1"), "p1", "reviewer").unwrap();
        db.create_task(NewTask { ready: true, owner_role: Some("architect".into()), project: "p1".into(), title: "A".into(), assignee_role: "dev".into(), reviewer_role: Some("reviewer".into()), ..Default::default() }).unwrap();
        db.claim_for("dev-1").unwrap();
        db.start("T-1", "dev-1", "m", "/w").unwrap();
        db.complete("T-1", "dev-1", "done").unwrap();
        db.claim_for("rev-1").unwrap();
        let zero = UsageReport { output: Some(0), input: Some(0), cache_write: Some(0), cache_read: Some(0), model: None };
        db.segment_start("T-1", "rev-1", &zero).unwrap();
        db.segment_update("T-1", "rev-1", &UsageReport { output: Some(6400), input: Some(3), cache_write: Some(100), cache_read: Some(900_000), model: None }).unwrap();
    }
    rusqlite::Connection::open(&path).unwrap().execute_batch("DELETE FROM work_segments WHERE kind = 'work';").unwrap();
    let (tx, rx) = channel();
    let p = path.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let db = Db::open(&p.to_string_lossy()).unwrap();
            let state = AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent-prompts"), Duration::from_millis(300));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap()).unwrap();
            axum::serve(listener, router(state)).await.unwrap();
        });
    });
    let url = format!("http://{}", rx.recv().unwrap());
    let mut m = spawn(&url);
    m.initialize();
    let via_tool = m.ok("drtasks_show", json!({"id": "T-1"}));
    let via_cli = cli(&url, &["show", "T-1"]);
    let cost = |s: &str| s.lines().filter(|l| l.starts_with("cost:") || l.starts_with("  segment ")).collect::<Vec<_>>().join("\n");
    assert_eq!(cost(&via_tool), cost(&via_cli));
    assert!(cost(&via_tool).starts_with("cost: at least review 6.4K out"), "{}", cost(&via_tool));
    assert!(cost(&via_tool).contains("n/a for the work picked before the cost was counted"), "{}", cost(&via_tool));
}

/// `show` output with the relative age of the holder replaced: it depends on when the text was printed.
fn without_age(text: &str) -> String {
    text.trim_end()
        .lines()
        .map(|l| if l.starts_with("holder last seen: ") { "holder last seen: <age>" } else { l })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn show_prints_the_limit_markers_through_the_tool_like_the_cli() {
    let url = start_server();
    let mut m = spawn(&url);
    m.initialize();
    // dev-1 has a Claude session key, so the hook can find it
    let o = Command::new(env!("CARGO_BIN_EXE_drtasks"))
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", "/nonexistent-home")
        .env("XDG_STATE_HOME", state_home(&url))
        .env("DRTASKS_URL", &url)
        .env("DRTASKS_TOKEN", TOKEN)
        .env("CLAUDE_CODE_SESSION_ID", "claude-key-1")
        .args(["register", "--role", "dev", "--project", "p1", "--name", "dev-1"])
        .output_within();
    assert!(o.status.success());
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "A", "role": "dev"}));
    m.ok("drtasks_create", json!({"ready": true, "owner_role": "architect", "project": "p1", "title": "B", "role": "dev"}));
    cli(&url, &["wait", "--name", "dev-1"]); // picks T-1
    m.ok("drtasks_start", json!({"id": "T-1", "name": "dev-1", "branch": "m", "folder": "/w"}));
    let mut hook = Command::new(env!("CARGO_BIN_EXE_drtasks"))
        .env_clear()
        .env("HOME", "/nonexistent-home")
        .env("XDG_STATE_HOME", state_home(&url))
        .env("DRTASKS_URL", &url)
        .env("DRTASKS_TOKEN", TOKEN)
        .args(["hook", "limit"])
        .stdin(Stdio::piped())
        .spawn_guarded();
    hook.stdin.take().unwrap().write_all(br#"{"session_id":"claude-key-1","error":"rate_limit","last_assistant_message":"You've hit your session limit"}"#).unwrap();
    assert!(hook.wait_within().success());
    for id in ["T-1", "T-2"] {
        let from_tool = m.ok("drtasks_show", json!({"id": id}));
        let from_cli = cli(&url, &["show", id]);
        // the holder's age is printed relative to the moment of each call ("0s ago", then "1s ago" a second later):
        // it is the one line that is not compared (T-107)
        assert_eq!(without_age(&from_tool), without_age(&from_cli), "{id}");
        if id == "T-1" {
            assert!(from_tool.contains("paused by limit until "), "{from_tool}");
        } else {
            assert!(from_tool.contains("waiting: every dev session is limited, first reset "), "{from_tool}");
        }
    }
}

/// T-113: a registration through the MCP tool that names no thread gets the one Codex sends with the call;
/// an explicit thread wins; a client that sends none (Claude) registers without a thread.
#[test]
fn drtasks_register_takes_the_thread_codex_sends_with_the_call() {
    let url = start_server();
    let state = std::env::temp_dir().join(format!("drtasks-t113-bridge-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&state);
    let mut m = spawn_full(&url, TOKEN, None, &[("DRTASKS_BRIDGE_STATE", state.to_str().unwrap())]);
    m.initialize();
    let meta = json!({"callId": "exec-1", "threadId": "thread-from-codex", "x-codex-turn-metadata": {"thread_id": "thread-from-codex"}});
    let (err, text) = m.tool_with_meta("drtasks_register", json!({"role": "dev", "project": "p", "name": "codex-a"}), meta.clone());
    assert!(!err, "{text}");
    assert!(text.contains("codex thread thread-from-codex stored"), "{text}");
    let (err, text) = m.tool_with_meta("drtasks_register", json!({"role": "dev", "project": "p", "name": "codex-b", "codex_thread": "explicit-thread"}), meta);
    assert!(!err, "{text}");
    assert!(text.contains("codex thread explicit-thread stored"), "an explicit thread wins: {text}");
    let (err, text) = m.tool("drtasks_register", json!({"role": "dev", "project": "p", "name": "claude-a"}));
    assert!(!err, "{text}");
    assert!(!text.contains("codex thread"), "no thread without Codex: {text}");
    let sessions = m.ok("drtasks_sessions", json!({}));
    assert!(sessions.contains("thread-from-codex") && sessions.contains("explicit-thread"), "{sessions}");
    let claude_line = sessions.lines().find(|l| l.starts_with("claude-a")).unwrap_or_default();
    assert!(!claude_line.contains("codex thread"), "{claude_line}");
    drop(m);
    let _ = std::fs::remove_file(&state);
}
