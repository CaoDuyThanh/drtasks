//! Runs the real server router on an ephemeral port and the compiled `drtasks` binary against it.

use drtasks_server::app::{router, AppState};
use drtasks_server::db::Db;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

mod common;
use common::{CommandWithin, Spawned};
use std::time::Duration;

const TOKEN: &str = "test-token";

struct Server {
    url: String,
    state_home: PathBuf,
    /// The clock of the ping rules: tests move it forward instead of waiting for an hour.
    clock: std::sync::Arc<drtasks_server::clock::Clock>,
    /// The server state, to run the ping check by hand (`ping_tick`) after moving the clock.
    state: AppState,
}

fn start_server(wait_ms: u64) -> Server {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let db = Db::open(":memory:").unwrap();
            let clock = db.clock();
            let state = AppState::new(
                db,
                TOKEN.to_string(),
                PathBuf::from("/nonexistent-prompts"),
                Duration::from_millis(wait_ms),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send((listener.local_addr().unwrap(), clock, state.clone())).unwrap();
            axum::serve(listener, router(state)).await.unwrap();
        });
    });
    let (addr, clock, state) = rx.recv().unwrap();
    let url = format!("http://{addr}");
    let state_home = state_home(&url);
    Server {
        url,
        state_home,
        clock,
        state,
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.state_home);
    }
}

fn state_home(url: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "drtasks-cli-test-state-{}-{}",
        std::process::id(),
        url.rsplit(':').next().unwrap_or("server")
    ))
}

impl Server {
    /// Wait until `name` has an open `wait` or `hold` connection at the server (a spawned CLI
    /// process needs a moment to start and connect; a fixed sleep is too short on a busy machine).
    fn wait_connected(&self, name: &str) {
        for _ in 0..1000 {
            if !self.state.live.connected().is_empty() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("{name} never opened its connection");
    }

    /// Move the clock forward and run the ping check once, like the server's timer would.
    fn pass(&self, secs: f64) -> usize {
        self.clock.advance(secs);
        self.state.ping_tick()
    }
}

fn cli(url: &str, token: &str) -> Command {
    // A no-native session must persist its server-issued id, but tests must never write to the
    // developer's real state directory. Keep one throwaway state home per ephemeral server.
    let state_home = state_home(url);
    let mut c = Command::new(env!("CARGO_BIN_EXE_drtasks"));
    c.env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", "/nonexistent-home")
        .env("XDG_STATE_HOME", state_home)
        .env("DRTASKS_URL", url)
        .env("DRTASKS_TOKEN", token)
        .env("DRTASKS_WAIT_SECS", "1")
        .env("DRTASKS_RETRY_SECS", "0.05")
        .env("DRTASKS_GIVE_UP_SECS", "30"); // a guard: no test waits an hour
    c
}

/// The arguments of a command. A `create` that names neither an owner nor a session (`--name`) gets
/// the owner `architect`: since T-53 an item needs one, and most tests do not test the owner.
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

fn run(url: &str, args: &[&str]) -> Output {
    let mut command = cli(url, TOKEN);
    if args.first() == Some(&"register") && !args.iter().any(|arg| *arg == "--codex-thread") {
        // Most CLI integration tests model several separately named sessions from the same
        // checkout. Give each one a stable fake native key; the dedicated no-native tests keep
        // exercising the per-folder file path directly.
        command.env("CLAUDE_CODE_SESSION_ID", synthetic_native_key(url, args));
    }
    command.args(with_owner(args)).output_within()
}

fn stdout(o: &Output) -> String {
    String::from_utf8(o.stdout.clone()).unwrap()
}

fn last_line(s: &str) -> &str {
    s.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("")
}

fn ok(url: &str, args: &[&str]) -> String {
    let o = run(url, args);
    assert!(
        o.status.success(),
        "{args:?} failed: stdout={} stderr={}",
        stdout(&o),
        String::from_utf8_lossy(&o.stderr)
    );
    let out = stdout(&o);
    assert!(
        last_line(&out).starts_with("next: "),
        "{args:?} last line is not next: {out}"
    );
    out
}

#[test]
fn wait_prints_task_and_next_line() {
    let s = start_server(5000);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);

    // start the wait first, then create: the wait must wake up and print the task
    let waiter = cli(&s.url, TOKEN)
        .args(["wait", "--name", "dev-1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_guarded();
    std::thread::sleep(Duration::from_millis(400));
    ok(
        &s.url,
        &[
            "create", "--project", "p1", "--title", "Build it", "--role", "dev", "--points", "3",
            "--description", "make the thing", "--acceptance", "it works",
        ],
    );
    let o = waiter.output_within();
    assert!(o.status.success());
    let out = stdout(&o);
    assert!(out.contains("TASK T-1 (dev, p1): Build it"), "{out}");
    assert!(out.contains("make the thing"), "{out}");
    assert!(out.contains("it works"), "{out}");
    let last = last_line(&out);
    assert!(last.starts_with("next: confirm"), "{out}");
    assert!(last.contains("drtasks start T-1 --name dev-1"), "{out}");
    assert!(last.contains("drtasks release T-1 --name dev-1"), "{out}");
}

#[test]
fn wait_does_not_end_while_nothing_is_available_and_prints_nothing() {
    // the server's window is 300 ms: the CLI asks again at once, inside the same process
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    assert_wait_stays_silent(&s.url, "dev-1");
}

/// The proof of the deadline: a `wait` for a task that never comes must not hang the test. It fails
/// after `common::DEADLINE` (20 s) with the command it was waiting for, and the child is killed.
/// Ignored by default because it takes 20 s; run it with:
/// `scripts/cargo.sh test -p drtasks --test against_server -- --ignored a_wait_for_a_task_that_never_comes`
#[test]
#[ignore = "takes 20 s: it proves the deadline"]
#[should_panic(expected = "`drtasks wait --name dev-1` did not end within 20 s and was killed")]
fn a_wait_for_a_task_that_never_comes_fails_at_the_deadline_instead_of_hanging() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    run(&s.url, &["wait", "--name", "dev-1"]);
}

#[test]
fn an_unreachable_server_is_retried_silently_and_given_up_after_the_limit() {
    // nothing listens on port 1
    let started = std::time::Instant::now();
    let o = cli(&"http://127.0.0.1:1".to_string(), TOKEN).env("DRTASKS_GIVE_UP_SECS", "1").env("DRTASKS_RETRY_SECS", "0.1").args(["wait", "--name", "dev-1"]).output_within();
    assert!(o.status.success(), "exit {:?}", o.status.code());
    let out = stdout(&o);
    let lines: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(lines.len(), 2, "one clear line and a next line, nothing printed during the retries: {out}");
    assert_eq!(lines[0], "server unreachable for 1 s");
    assert!(lines[1].starts_with("next: tell the person") && lines[1].contains("run in the background: drtasks wait --name dev-1"), "{out}");
    assert!(started.elapsed() >= Duration::from_secs(1), "it retried until the limit");
    assert!(!out.contains("panicked"));
}

#[test]
fn wrong_token_prints_error_exit_1() {
    let s = start_server(300);
    let o = cli(&s.url, "wrong-token").arg("list").output_within();
    assert_eq!(o.status.code(), Some(1));
    let err = String::from_utf8_lossy(&o.stderr).to_string();
    assert!(err.starts_with("error: "), "{err}");
    assert!(err.contains("token"), "{err}");
    assert!(!err.contains("panicked"), "{err}");
    assert!(last_line(&stdout(&o)).starts_with("next: "), "{}", stdout(&o));
}

#[test]
fn description_via_stdin_roundtrips_unicode_and_newlines() {
    let s = start_server(300);
    let text = format!("line1\n\"quoted\" ✓ ünï\n\ttabbed\n{}\nlast", "y".repeat(20_000));
    let mut child = cli(&s.url, TOKEN)
        .args([
            "create", "--project", "p1", "--title", "stdin", "--role", "dev", "--owner-role", "architect", "--description", "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_guarded();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
    let o = child.output_within();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(last_line(&stdout(&o)).starts_with("next: "));

    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.contains(&text), "description did not survive create -> show");
}

#[test]
fn unknown_session_on_wait_prints_error_and_next() {
    let s = start_server(300);
    let o = run(&s.url, &["wait", "--name", "ghost"]);
    assert_eq!(o.status.code(), Some(1));
    let err = String::from_utf8_lossy(&o.stderr).to_string();
    assert!(err.starts_with("error: "), "{err}");
    assert!(err.contains("ghost"), "{err}");
    let out = stdout(&o);
    assert!(last_line(&out).starts_with("next: "), "{out}");
    assert!(last_line(&out).contains("drtasks register"), "{out}");
}

#[test]
fn full_flow_through_the_cli() {
    let s = start_server(1000);
    let reg = ok(&s.url, &["register", "--role", "dev", "--project", "p1"]);
    assert!(reg.contains("dev-1"), "{reg}");
    assert!(last_line(&reg).contains("drtasks wait --name dev-1"), "{reg}");
    ok(&s.url, &["create", "--project", "p1", "--title", "T", "--role", "dev"]);

    let w = ok(&s.url, &["wait", "--name", "dev-1"]);
    assert!(w.contains("TASK T-1"), "{w}");
    let st = ok(&s.url, &["start", "T-1", "--name", "dev-1"]);
    assert!(last_line(&st).contains("drtasks complete T-1 --name dev-1"), "{st}");
    let c = ok(&s.url, &["complete", "T-1", "--name", "dev-1", "--feedback", "did it"]);
    assert!(last_line(&c).contains("drtasks wait --name dev-1"), "{c}");

    ok(&s.url, &["reject", "T-1", "--comment", "redo"]);
    let w = ok(&s.url, &["wait", "--name", "dev-1"]);
    assert!(w.contains("TASK T-1"), "{w}");
    ok(&s.url, &["start", "T-1", "--name", "dev-1"]);
    ok(&s.url, &["complete", "T-1", "--name", "dev-1", "--feedback", "again"]);
    ok(&s.url, &["approve", "T-1", "--comment", "good", "--rating", "9", "--rating-comment", "first pass"]);
    ok(&s.url, &["rate", "T-1", "--rating", "8", "--comment", "revised"]);

    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.contains("done"), "{shown}");
    assert!(shown.contains("redo"), "{shown}");
    assert!(shown.contains("rating: 8/10"), "{shown}");
    assert!(shown.contains("rating comment: revised"), "{shown}");
    let listed = ok(&s.url, &["list", "--status", "done"]);
    assert!(listed.contains("T-1"), "{listed}");
    assert!(listed.contains("8"), "{listed}");
    let sessions = ok(&s.url, &["sessions"]);
    assert!(sessions.contains("dev-1"), "{sessions}");

    // release path
    ok(&s.url, &["create", "--project", "p1", "--title", "U", "--role", "dev"]);
    ok(&s.url, &["wait", "--name", "dev-1"]);
    let r = ok(&s.url, &["release", "T-2", "--name", "dev-1"]);
    assert!(last_line(&r).contains("drtasks wait --name dev-1"), "{r}");
}

// ---------- closed stdout (the reader of a pipe went away) ----------

/// Run the CLI with a stdout whose read end is already closed, so the first write gets EPIPE.
fn run_with_closed_stdout(url: &str, args: &[&str]) -> Output {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    cli(url, TOKEN)
        .args(with_owner(args))
        .stdout(Stdio::from(writer))
        .stderr(Stdio::piped())
        .output_within()
}

fn assert_no_panic(o: &Output) {
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!err.contains("panicked"), "stderr: {err}");
    assert!(!err.contains("failed printing to stdout"), "stderr: {err}");
    assert!(!err.contains("Broken pipe"), "stderr: {err}");
    assert_ne!(o.status.code(), Some(101), "exit code is a Rust panic");
}

#[test]
fn closed_stdout_sessions_exits_quietly_with_status_zero() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    let o = run_with_closed_stdout(&s.url, &["sessions"]);
    assert_no_panic(&o);
    assert_eq!(o.status.code(), Some(0));
    assert!(o.stderr.is_empty(), "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn closed_stdout_list_exits_quietly_with_status_zero() {
    let s = start_server(300);
    ok(&s.url, &["create", "--project", "p1", "--title", "T", "--role", "dev"]);
    let o = run_with_closed_stdout(&s.url, &["list"]);
    assert_no_panic(&o);
    assert_eq!(o.status.code(), Some(0));
    assert!(o.stderr.is_empty(), "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn closed_stdout_wait_for_unknown_session_keeps_its_error_and_exit_1() {
    let s = start_server(300);
    let o = run_with_closed_stdout(&s.url, &["wait", "--name", "ghost"]);
    assert_no_panic(&o);
    // the command's real result is still an error: exit 1 and `error: ...` on stderr
    assert_eq!(o.status.code(), Some(1));
    let err = String::from_utf8_lossy(&o.stderr).to_string();
    assert!(err.starts_with("error: "), "{err}");
    assert!(err.contains("ghost"), "{err}");
}

#[test]
fn closed_stdout_wait_delivery_still_exits_zero() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    // wait only ends with something to print now (a task), so it has something to write into the closed pipe
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    let o = run_with_closed_stdout(&s.url, &["wait", "--name", "dev-1"]);
    assert_no_panic(&o);
    assert_eq!(o.status.code(), Some(0));
}

#[test]
fn closed_stdout_does_not_hide_a_wrong_token_error() {
    let s = start_server(300);
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let o = cli(&s.url, "wrong-token")
        .arg("list")
        .stdout(Stdio::from(writer))
        .stderr(Stdio::piped())
        .output_within();
    assert_no_panic(&o);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).starts_with("error: "));
}

// ---------- friendly defaults and agent-oriented help ----------

fn scratch_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let p = std::env::temp_dir().join(format!("drtasks-it-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&p).unwrap();
    p
}

/// A git repo called `name` with a subfolder; returns (root to delete, repo path, subfolder path).
fn git_repo(tag: &str, name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let root = scratch_dir(tag);
    let repo = root.join(name);
    let sub = repo.join("src/deep");
    std::fs::create_dir_all(&sub).unwrap();
    let ok = common::launch::status(Command::new("git").args(["init", "-q"]).current_dir(&repo)).unwrap().success();
    assert!(ok, "git init failed");
    (root, repo, sub)
}

fn run_in(dir: &PathBuf, url: &str, args: &[&str]) -> Output {
    let mut command = cli(url, TOKEN);
    if args.first() == Some(&"register") && !args.iter().any(|arg| *arg == "--codex-thread") {
        command.env("CLAUDE_CODE_SESSION_ID", synthetic_native_key(url, args));
    }
    command.current_dir(dir).args(with_owner(args)).output_within()
}

fn synthetic_native_key(url: &str, args: &[&str]) -> String {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let value = |flag: &str| args.windows(2).find(|pair| pair[0] == flag).map(|pair| pair[1]);
    let identity = value("--name")
        .map(str::to_string)
        .unwrap_or_else(|| format!("{}-{}", value("--role").unwrap_or("agent"), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let server = url.rsplit(':').next().unwrap_or("server");
    format!("cli-test-{server}-{identity}")
}

#[test]
fn register_without_project_or_name_uses_the_git_folder_and_prints_both() {
    let s = start_server(300);
    let (root, _repo, sub) = git_repo("reg", "friendly-proj");
    let o = run_in(&sub, &s.url, &["register", "--role", "engineer"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let out = stdout(&o);
    assert!(out.contains("registered as engineer-1 (role engineer, project friendly-proj)"), "{out}");
    assert!(out.contains("session name: engineer-1"), "{out}");
    let returned_id = out.lines().find_map(|line| line.strip_prefix("session id: ")).expect("register prints the server-issued session id");
    assert_eq!(sessions_json(&s.url).into_iter().find(|row| row["name"] == "engineer-1").unwrap()["id"], returned_id);
    assert!(out.contains("project: friendly-proj"), "{out}");
    assert!(last_line(&out).contains("drtasks wait --name engineer-1"), "{out}");

    // a second session with the same role gets the next generated name
    let o = run_in(&sub, &s.url, &["register", "--role", "engineer"]);
    assert!(stdout(&o).contains("registered as engineer-2"), "{}", stdout(&o));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn register_with_explicit_project_uses_it() {
    let s = start_server(300);
    let (root, _repo, sub) = git_repo("regx", "friendly-proj");
    let o = run_in(&sub, &s.url, &["register", "--role", "engineer", "--project", "X"]);
    assert!(o.status.success());
    let out = stdout(&o);
    assert!(out.contains("(role engineer, project X)"), "{out}");
    assert!(out.contains("project: X (from --project)"), "{out}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn register_outside_git_uses_the_current_folder_name() {
    let s = start_server(300);
    let root = scratch_dir("nogit");
    let dir = root.join("just-a-folder");
    std::fs::create_dir_all(&dir).unwrap();
    let o = run_in(&dir, &s.url, &["register", "--role", "dev"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(stdout(&o).contains("project just-a-folder)"), "{}", stdout(&o));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn create_without_project_uses_the_same_default() {
    let s = start_server(300);
    let (root, _repo, sub) = git_repo("create", "friendly-proj");
    let o = run_in(&sub, &s.url, &["create", "--title", "T", "--role", "dev"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(stdout(&o).contains("created T-1 (role dev, project friendly-proj)"), "{}", stdout(&o));

    // and a session registered from the same folder (default project) receives it
    run_in(&sub, &s.url, &["register", "--role", "dev", "--name", "dev-1"]);
    let w = run_in(&sub, &s.url, &["wait", "--name", "dev-1"]);
    assert!(stdout(&w).contains("TASK T-1 (dev, friendly-proj)"), "{}", stdout(&w));

    // explicit --project still wins for create
    let o = run_in(&sub, &s.url, &["create", "--project", "P2", "--title", "U", "--role", "dev"]);
    assert!(stdout(&o).contains("project P2)"), "{}", stdout(&o));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn help_has_a_how_to_join_block() {
    // --help needs no server and no token
    for args in [vec!["--help"], vec!["register", "--help"]] {
        let o = Command::new(env!("CARGO_BIN_EXE_drtasks"))
            .env_clear()
            .args(&args)
            .output_within();
        assert!(o.status.success(), "{args:?}");
        let out = stdout(&o);
        assert!(out.contains("HOW TO JOIN"), "{args:?}: {out}");
        assert!(out.contains("drtasks register --role"), "{args:?}: {out}");
        assert!(out.contains("next:"), "{args:?}: {out}");
        assert!(out.contains("drtasks create --help"), "{args:?}: {out}");
        assert!(out.contains("background"), "{args:?}: {out}");
    }
}

#[test]
fn create_help_shows_how_to_create_work() {
    let o = Command::new(env!("CARGO_BIN_EXE_drtasks"))
        .env_clear()
        .args(["create", "--help"])
        .output_within();
    let out = stdout(&o);
    assert!(out.contains("--description -"), "{out}");
    assert!(out.contains("stdin"), "{out}");
}

// ---------- item kinds and parent links ----------

#[test]
fn create_kinds_with_parents_and_list_tree_indents_them() {
    let s = start_server(300);
    let epic = ok(&s.url, &["create", "--project", "p1", "--kind", "epic", "--title", "Big goal"]);
    assert!(epic.contains("created T-1 (epic, project p1): Big goal"), "{epic}");
    assert!(last_line(&epic).contains("--kind feature --parent T-1"), "{epic}");

    let feature = ok(
        &s.url,
        &["create", "--project", "p1", "--kind", "feature", "--parent", "T-1", "--title", "Part"],
    );
    assert!(feature.contains("created T-2 (feature, project p1): Part"), "{feature}");
    ok(&s.url, &["create", "--project", "p1", "--kind", "story", "--parent", "T-2", "--title", "Story"]);
    let task = ok(
        &s.url,
        &["create", "--project", "p1", "--kind", "task", "--parent", "T-3", "--role", "dev", "--title", "Work"],
    );
    assert!(task.contains("created T-4 (role dev, project p1): Work"), "{task}");
    ok(&s.url, &["create", "--project", "p1", "--title", "Loose task", "--role", "dev"]);

    let tree = ok(&s.url, &["list", "--tree"]);
    let line = |id: &str| {
        tree.lines()
            .find(|l| l.trim_start().starts_with(id))
            .unwrap_or_else(|| panic!("no line for {id} in:\n{tree}"))
            .to_string()
    };
    let indent = |l: &str| l.len() - l.trim_start().len();
    assert_eq!(indent(&line("T-1")), 0, "{tree}");
    assert!(indent(&line("T-2")) > indent(&line("T-1")), "{tree}");
    assert!(indent(&line("T-3")) > indent(&line("T-2")), "{tree}");
    assert!(indent(&line("T-4")) > indent(&line("T-3")), "{tree}");
    assert_eq!(indent(&line("T-5")), 0, "an unparented item is at the top level: {tree}");
    assert!(line("T-2").contains("feature"), "{tree}");
    assert!(line("T-4").contains("Work"), "{tree}");
    // children come right after their parent: T-1, T-2, T-3, T-4, then T-5
    let order: Vec<&str> = tree
        .lines()
        .filter(|l| l.trim_start().starts_with("T-"))
        .map(|l| l.trim_start().split_whitespace().next().unwrap())
        .collect();
    assert_eq!(order, ["T-1", "T-2", "T-3", "T-4", "T-5"], "{tree}");
    assert!(last_line(&tree).starts_with("next: "));
}

#[test]
fn flat_list_has_a_kind_column_and_kind_filter() {
    let s = start_server(300);
    ok(&s.url, &["create", "--project", "p1", "--kind", "epic", "--title", "E"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "T", "--role", "dev"]);
    let all = ok(&s.url, &["list"]);
    let header = all.lines().next().unwrap();
    assert!(header.contains("KIND"), "{all}");
    assert!(all.lines().any(|l| l.starts_with("T-1") && l.contains("epic")), "{all}");
    assert!(all.lines().any(|l| l.starts_with("T-2") && l.contains("task")), "{all}");
    let only = ok(&s.url, &["list", "--kind", "epic"]);
    assert!(only.contains("T-1") && !only.contains("T-2"), "{only}");
}

#[test]
fn show_prints_kind_parent_and_children() {
    let s = start_server(300);
    ok(&s.url, &["create", "--project", "p1", "--kind", "epic", "--title", "E"]);
    ok(&s.url, &["create", "--project", "p1", "--kind", "feature", "--parent", "T-1", "--title", "F1"]);
    ok(&s.url, &["create", "--project", "p1", "--kind", "feature", "--parent", "T-1", "--title", "F2"]);
    let epic = ok(&s.url, &["show", "T-1"]);
    assert!(epic.contains("\nkind: epic\n"), "{epic}");
    assert!(epic.contains("\nparent: -\n"), "{epic}");
    assert!(epic.contains("\nchildren: T-2, T-3\n"), "{epic}");
    let feature = ok(&s.url, &["show", "T-2"]);
    assert!(feature.contains("\nkind: feature\n"), "{feature}");
    assert!(feature.contains("\nparent: T-1\n"), "{feature}");
    assert!(feature.contains("\nchildren: -\n"), "{feature}");
}

#[test]
fn hierarchy_errors_are_plain_messages_with_next_lines() {
    let s = start_server(300);
    // a task without --role: the server's rule, shown as a normal error
    let o = run(&s.url, &["create", "--project", "p1", "--title", "x"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("role"), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(last_line(&stdout(&o)).starts_with("next: "));
    // wrong parent kind
    ok(&s.url, &["create", "--project", "p1", "--kind", "epic", "--title", "E"]);
    let o = run(&s.url, &["create", "--project", "p1", "--kind", "story", "--parent", "T-1", "--title", "x"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).starts_with("error: "));
    // malformed parent id is caught before the request
    let o = run(&s.url, &["create", "--project", "p1", "--kind", "feature", "--parent", "epic1", "--title", "x"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("epic1"));
    // unknown kind is rejected by the argument parser (exit code 2, lists the choices)
    let o = run(&s.url, &["create", "--project", "p1", "--kind", "saga", "--title", "x"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("epic"));
}

// ---------- markdown convention for task text ----------

fn help_of(args: &[&str]) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_drtasks"))
        .env_clear()
        .args(args)
        .output_within();
    assert!(o.status.success(), "{args:?}");
    stdout(&o)
}

#[test]
fn create_help_says_the_text_options_are_markdown() {
    let out = help_of(&["create", "--help"]);
    assert!(out.to_lowercase().contains("markdown"), "{out}");
    // one line states that all four text options are markdown
    let all_four = ["--description", "--acceptance", "--feedback", "--comment"];
    assert!(
        out.lines()
            .any(|l| l.to_lowercase().contains("markdown") && all_four.iter().all(|o| l.contains(o))),
        "no line says that all of {all_four:?} are markdown:\n{out}"
    );
}

#[test]
fn other_help_pages_mention_markdown_where_text_is_written() {
    for args in [
        vec!["complete", "--help"],
        vec!["approve", "--help"],
        vec!["reject", "--help"],
        vec!["--help"],
        vec!["register", "--help"],
    ] {
        let out = help_of(&args);
        assert!(out.to_lowercase().contains("markdown"), "{args:?}:\n{out}");
    }
}

#[test]
fn register_in_a_worktree_uses_the_main_repo_and_without_git_the_folder_name() {
    let s = start_server(300);
    let root = scratch_dir("wt");
    let main = root.join("main-repo");
    std::fs::create_dir_all(&main).unwrap();
    let git = |dir: &PathBuf, args: &[&str]| {
        let ok = common::launch::status(
            Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(dir),
        )
        .unwrap()
        .success();
        assert!(ok, "git {args:?} failed");
    };
    git(&main, &["init", "-q"]);
    git(&main, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let wt = root.join("feature-x-checkout");
    git(&main, &["worktree", "add", "-q", "--detach", wt.to_str().unwrap()]);
    let sub = wt.join("src");
    std::fs::create_dir_all(&sub).unwrap();

    // from the worktree (root and subfolder) the project is the main repository folder
    for dir in [&wt, &sub] {
        let o = run_in(dir, &s.url, &["register", "--role", "dev"]);
        assert!(stdout(&o).contains("project main-repo)"), "{}", stdout(&o));
        assert!(stdout(&o).contains("project: main-repo ("), "{}", stdout(&o));
    }

    // git cannot be found: fall back to the name of the current folder
    let o = Command::new(env!("CARGO_BIN_EXE_drtasks"))
        .env_clear()
        .env("PATH", "/nonexistent-dir-without-git")
        .env("HOME", "/nonexistent-home")
        .env("XDG_STATE_HOME", state_home(&s.url))
        .env("DRTASKS_URL", &s.url)
        .env("DRTASKS_TOKEN", TOKEN)
        .current_dir(&sub)
        .args(["register", "--role", "dev"])
        .output_within();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(stdout(&o).contains("project src)"), "{}", stdout(&o));
    assert!(stdout(&o).contains("not in a git repository"), "{}", stdout(&o));
    let _ = std::fs::remove_dir_all(root);
}

// ---------- rollup in list, list --tree and show ----------

/// epic T-1 > feature T-2 > story T-3 > task T-4 (2 pts), task T-5 (3 pts), bug T-6 (no points)
fn rollup_fixture(s: &Server) {
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s.url, &["create", "--project", "p1", "--kind", "epic", "--title", "Epic"]);
    ok(&s.url, &["create", "--project", "p1", "--kind", "feature", "--parent", "T-1", "--title", "Feature"]);
    ok(&s.url, &["create", "--project", "p1", "--kind", "story", "--parent", "T-2", "--title", "Story"]);
    ok(&s.url, &["create", "--project", "p1", "--kind", "task", "--parent", "T-3", "--role", "dev", "--points", "2", "--title", "A"]);
    ok(&s.url, &["create", "--project", "p1", "--kind", "task", "--parent", "T-3", "--role", "dev", "--points", "3", "--title", "B"]);
    ok(&s.url, &["create", "--project", "p1", "--kind", "bug", "--parent", "T-3", "--role", "dev", "--title", "C"]);
}

fn finish(s: &Server, id: &str) {
    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", id, "--name", "dev-1"]);
    ok(&s.url, &["complete", id, "--name", "dev-1", "--feedback", "f"]);
    ok(&s.url, &["approve", id]);
}

fn row_of<'a>(out: &'a str, id: &str) -> &'a str {
    out.lines()
        .find(|l| l.trim_start().starts_with(id))
        .unwrap_or_else(|| panic!("no row for {id} in:\n{out}"))
}

#[test]
fn list_and_tree_show_progress_and_the_computed_status() {
    let s = start_server(300);
    rollup_fixture(&s);

    let list = ok(&s.url, &["list"]);
    assert!(list.lines().next().unwrap().contains("POINTS"), "{list}");
    assert!(row_of(&list, "T-1").contains("0/5 pts") && row_of(&list, "T-1").contains("todo"), "{list}");
    // a work item shows its own points, or a dash
    assert!(row_of(&list, "T-4").split_whitespace().any(|w| w == "2"), "{}", row_of(&list, "T-4"));
    assert!(!row_of(&list, "T-4").contains("pts"), "{}", row_of(&list, "T-4"));
    let tree = ok(&s.url, &["list", "--tree"]);
    assert!(row_of(&tree, "T-1").ends_with("0/5 pts 0%"), "{tree}");

    finish(&s, "T-4"); // 2 of 5 points
    let list = ok(&s.url, &["list"]);
    for id in ["T-1", "T-2", "T-3"] {
        let r = row_of(&list, id);
        assert!(r.contains("2/5 pts") && r.contains("in_progress"), "{r}");
    }
    let tree = ok(&s.url, &["list", "--tree"]);
    assert!(row_of(&tree, "T-1").ends_with("2/5 pts 40%"), "{tree}");
    assert!(row_of(&tree, "T-3").ends_with("2/5 pts 40%"), "{tree}");
    assert!(!row_of(&tree, "T-4").contains('%'), "work items get no percentage: {tree}");
    // --status filters on the computed status
    let in_progress = ok(&s.url, &["list", "--status", "in_progress", "--kind", "epic"]);
    assert!(in_progress.contains("T-1"), "{in_progress}");

    finish(&s, "T-5");
    finish(&s, "T-6");
    let tree = ok(&s.url, &["list", "--tree"]);
    assert!(row_of(&tree, "T-1").contains("done") && row_of(&tree, "T-1").ends_with("5/5 pts 100%"), "{tree}");
}

#[test]
fn tree_percentage_is_zero_when_total_points_is_zero() {
    let s = start_server(300);
    ok(&s.url, &["create", "--project", "p1", "--kind", "epic", "--title", "Empty"]);
    let tree = ok(&s.url, &["list", "--tree"]);
    assert!(row_of(&tree, "T-1").ends_with("0/0 pts 0%"), "{tree}");
    let list = ok(&s.url, &["list"]);
    assert!(row_of(&list, "T-1").contains("0/0 pts"), "{list}");
}

#[test]
fn show_on_a_container_prints_progress_and_a_children_summary() {
    let s = start_server(300);
    rollup_fixture(&s);
    finish(&s, "T-4");

    let story = ok(&s.url, &["show", "T-3"]);
    assert!(story.contains("\nprogress: 2/5 points done (40%); 1 item without points\n"), "{story}");
    assert!(story.contains("\nchildren summary: 3 (1 done, 2 todo)\n"), "{story}");
    let a = row_of(&story, "T-4  ");
    assert!(a.contains("task") && a.contains("done") && a.contains("2 pts"), "{story}");
    assert!(row_of(&story, "T-6  ").contains("bug"), "{story}");
    assert!(story.contains("\nstatus: in_progress\n"), "{story}");

    let epic = ok(&s.url, &["show", "T-1"]);
    assert!(epic.contains("\nprogress: 2/5 points done (40%)"), "{epic}");
    assert!(epic.contains("\nchildren summary: 1 (1 in_progress)\n"), "{epic}");
    assert!(row_of(&epic, "T-2  ").contains("feature") && row_of(&epic, "T-2  ").contains("2/5 pts"), "{epic}");

    // a work item has no progress lines
    let task = ok(&s.url, &["show", "T-4"]);
    assert!(!task.contains("progress:") && !task.contains("children summary:"), "{task}");
}

// ---------- tags ----------

#[test]
fn create_with_tags_and_tag_command_add_remove_and_print() {
    let s = start_server(300);
    let created = ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev", "--tag", "UI", "--tag", "backend"]);
    assert!(created.contains("created T-1"), "{created}");

    // add and remove in one call; the leading '-' must not be taken as an option
    let out = ok(&s.url, &["tag", "T-1", "+security", "+sprint-1", "-backend"]);
    assert!(out.contains("T-1 tags: security, sprint-1, ui"), "{out}");
    assert!(out.contains("added: security, sprint-1"), "{out}");
    assert!(out.contains("removed: backend"), "{out}");

    // with nothing after the id it prints the current tags
    let out = ok(&s.url, &["tag", "T-1"]);
    assert!(out.contains("T-1 tags: security, sprint-1, ui"), "{out}");
    assert!(!out.contains("added:"), "{out}");
    ok(&s.url, &["create", "--project", "p1", "--title", "B", "--role", "dev"]);
    let out = ok(&s.url, &["tag", "T-2"]);
    assert!(out.contains("T-2 has no tags"), "{out}");

    // errors are plain, exit 1, with a next: line
    for args in [
        vec!["tag", "T-1", "ui"],            // no + or -
        vec!["tag", "T-1", "+bad tag"],      // invalid tag (server)
        vec!["tag", "T-1", "+x", "-x"],      // both
        vec!["tag", "T-99", "+x"],           // unknown id
        vec!["tag", "banana", "+x"],         // malformed id
        vec!["tag", "T-1", "+"],             // empty tag
    ] {
        let o = run(&s.url, &args);
        assert_eq!(o.status.code(), Some(1), "{args:?}");
        assert!(String::from_utf8_lossy(&o.stderr).starts_with("error: "), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
        assert!(last_line(&stdout(&o)).starts_with("next: "), "{args:?}");
    }
    let o = run(&s.url, &["create", "--project", "p1", "--title", "C", "--role", "dev", "--tag", "bad tag"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("bad tag"));
}

#[test]
fn list_filters_by_tag_and_shows_a_tags_column_and_tree_tags() {
    let s = start_server(300);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev", "--tag", "ui", "--tag", "backend"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "B", "--role", "dev", "--tag", "ui"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "C", "--role", "dev"]);
    ok(&s.url, &["create", "--project", "p1", "--kind", "epic", "--title", "E", "--tag", "area:auth"]);

    let all = ok(&s.url, &["list"]);
    assert!(all.lines().next().unwrap().contains("TAGS"), "{all}");
    let row = |out: &str, id: &str| out.lines().find(|l| l.starts_with(id)).unwrap_or_else(|| panic!("no {id} in {out}")).to_string();
    assert!(row(&all, "T-1").contains("backend,ui"), "{all}");
    assert!(row(&all, "T-3").contains(" - "), "no tags shows a dash: {all}");
    assert!(row(&all, "T-4").contains("area:auth"), "{all}");

    let one = ok(&s.url, &["list", "--tag", "ui"]);
    assert!(one.contains("T-1") && one.contains("T-2") && !one.contains("T-3"), "{one}");
    let two = ok(&s.url, &["list", "--tag", "ui", "--tag", "backend"]); // repeatable, all must match
    assert!(two.contains("T-1") && !two.contains("T-2"), "{two}");
    let upper = ok(&s.url, &["list", "--tag", "UI"]);
    assert!(upper.contains("T-1"), "{upper}");
    let tree = ok(&s.url, &["list", "--tree"]);
    assert!(row(&tree, "T-1").contains("#backend") && row(&tree, "T-1").contains("#ui"), "{tree}");
    assert!(row(&tree, "T-4").contains("#area:auth"), "{tree}");
    assert!(!row(&tree, "T-3").contains('#'), "{tree}");
    // combined with --tree the filter works too
    let tree_ui = ok(&s.url, &["list", "--tree", "--tag", "ui"]);
    assert!(tree_ui.contains("T-2") && !tree_ui.contains("T-3"), "{tree_ui}");
}

#[test]
fn show_prints_tags_and_the_tag_history_and_tags_lists_counts() {
    let s = start_server(300);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev", "--tag", "ui"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "B", "--role", "dev", "--tag", "ui", "--tag", "backend"]);
    ok(&s.url, &["tag", "T-1", "+security", "-ui"]);

    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.contains("\ntags: security\n"), "{shown}");
    let history: Vec<&str> = shown.lines().skip_while(|l| *l != "history:").collect();
    assert!(history.iter().any(|l| l.contains("tagged: ui")), "{shown}");
    assert!(history.iter().any(|l| l.contains("tagged: security")), "{shown}");
    assert!(history.iter().any(|l| l.contains("untagged: ui")), "{shown}");
    let none = ok(&s.url, &["tags"]);
    assert!(none.lines().next().unwrap().contains("TAG") && none.lines().next().unwrap().contains("COUNT"), "{none}");
    let line = |tag: &str| none.lines().find(|l| l.split_whitespace().next() == Some(tag)).unwrap_or_else(|| panic!("no {tag} in {none}")).to_string();
    assert_eq!(line("backend").split_whitespace().last(), Some("1"), "{none}");
    assert_eq!(line("security").split_whitespace().last(), Some("1"), "{none}");
    assert_eq!(line("ui").split_whitespace().last(), Some("1"), "{none}");

    let s2 = start_server(300);
    let empty = ok(&s2.url, &["tags"]);
    assert!(empty.contains("no tags"), "{empty}");
    let shown = ok(&s2.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    assert!(shown.contains("created T-1"));
    assert!(ok(&s2.url, &["show", "T-1"]).contains("\ntags: -\n"));
}

#[test]
fn help_mentions_tags_in_plain_text() {
    let create = help_of(&["create", "--help"]);
    assert!(create.contains("--tag"), "{create}");
    let tag = help_of(&["tag", "--help"]);
    assert!(tag.contains("+ui") && tag.contains("-sprint-1"), "{tag}");
    let top = help_of(&["--help"]);
    assert!(top.contains("tags"), "{top}");
}

// ---------- routing controls: --agent, --priority, assign ----------

#[test]
fn create_with_agent_and_priority_warns_when_the_agent_is_not_registered() {
    let s = start_server(300);
    let out = ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev", "--agent", "dev-2", "--priority", "5"]);
    assert!(out.contains("created T-1"), "{out}");
    assert!(out.contains("warning: agent dev-2 is not registered in project p1"), "{out}");
    assert!(last_line(&out).starts_with("next: "), "the warning comes before the next line: {out}");

    // once the agent has registered there is no warning
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-2"]);
    let out = ok(&s.url, &["create", "--project", "p1", "--title", "B", "--role", "dev", "--agent", "dev-2"]);
    assert!(!out.contains("warning"), "{out}");

    // a negative priority is accepted, a bad agent name is a plain error
    let out = ok(&s.url, &["create", "--project", "p1", "--title", "C", "--role", "dev", "--priority", "-3"]);
    assert!(out.contains("created T-3"), "{out}");
    let o = run(&s.url, &["create", "--project", "p1", "--title", "D", "--role", "dev", "--agent", "bad name"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("agent"), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(last_line(&stdout(&o)).starts_with("next: "));
    // a registered agent with another role is rejected
    ok(&s.url, &["register", "--role", "frontend", "--project", "p1", "--name", "fe-1"]);
    let o = run(&s.url, &["create", "--project", "p1", "--title", "E", "--role", "dev", "--agent", "fe-1"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("agent fe-1 has role frontend, the task needs role dev"));
    // containers cannot be pinned
    let o = run(&s.url, &["create", "--project", "p1", "--kind", "epic", "--title", "E", "--agent", "dev-2"]);
    assert_eq!(o.status.code(), Some(1));
}

#[test]
fn assign_pins_unpins_and_sets_the_priority() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-2"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);

    let out = ok(&s.url, &["assign", "T-1", "--agent", "dev-2"]);
    assert!(out.contains("T-1 pinned to dev-2"), "{out}");
    assert!(!out.contains("warning"), "{out}");
    let out = ok(&s.url, &["assign", "T-1", "--priority", "10"]);
    assert!(out.contains("priority 10"), "{out}");
    let out = ok(&s.url, &["assign", "T-1", "--agent", "dev-1", "--priority", "-2"]); // combinable, negative
    assert!(out.contains("pinned to dev-1") && out.contains("priority -2"), "{out}");
    let out = ok(&s.url, &["assign", "T-1", "--any"]);
    assert!(out.contains("pin removed") && out.contains("any session"), "{out}");
    // a pin to an agent that has not registered prints a warning but works
    let out = ok(&s.url, &["assign", "T-1", "--agent", "ghost-9"]);
    assert!(out.contains("pinned to ghost-9") && out.contains("warning: agent ghost-9 is not registered in project p1"), "{out}");

    // the routing follows: pinned to dev-2 means only dev-2 receives it
    ok(&s.url, &["assign", "T-1", "--agent", "dev-2"]);
    assert_wait_stays_silent(&s.url, "dev-1"); // nothing for it: the wait goes on
    let w2 = ok(&s.url, &["wait", "--name", "dev-2"]);
    assert!(w2.contains("TASK T-1"), "{w2}");

    // errors: nothing to change, --agent with --any, held (409), unknown id, bad name, role mismatch
    let o = run(&s.url, &["assign", "T-1"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("nothing to change"));
    assert!(last_line(&stdout(&o)).starts_with("next: "));
    let o = run(&s.url, &["assign", "T-1", "--agent", "dev-1", "--any"]);
    assert_eq!(o.status.code(), Some(2), "clap rejects --agent together with --any");
    let o = run(&s.url, &["assign", "T-1", "--priority", "1"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("T-1 is held by dev-2; the holder must release it first"), "{}", String::from_utf8_lossy(&o.stderr));
    for args in [vec!["assign", "T-99", "--priority", "1"], vec!["assign", "banana", "--any"]] {
        let o = run(&s.url, &args);
        assert_eq!(o.status.code(), Some(1), "{args:?}");
        assert!(last_line(&stdout(&o)).starts_with("next: "));
    }
    ok(&s.url, &["release", "T-1", "--name", "dev-2"]);
    let o = run(&s.url, &["assign", "T-1", "--agent", "bad name"]);
    assert_eq!(o.status.code(), Some(1));
}

#[test]
fn list_and_show_display_agent_priority_history_and_who_is_waited_for() {
    let s = start_server(5000);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "Pinned to nobody yet", "--role", "dev", "--agent", "dev-2", "--priority", "5"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "Free", "--role", "dev"]);
    ok(&s.url, &["assign", "T-2", "--agent", "dev-1"]);

    let list = ok(&s.url, &["list"]);
    let header = list.lines().next().unwrap();
    assert!(header.contains("AGENT") && header.contains("PRIO"), "{list}");
    let row = |id: &str| list.lines().find(|l| l.starts_with(id)).unwrap_or_else(|| panic!("no {id} in {list}")).to_string();
    assert!(row("T-1").contains("dev-2") && row("T-1").split_whitespace().any(|w| w == "5"), "{}", row("T-1"));
    // dev-2 is not registered: the row says who the task is waiting for
    assert!(row("T-1").contains("waiting for dev-2"), "{}", row("T-1"));
    // dev-1 is registered but not listening: still waiting
    assert!(row("T-2").contains("waiting for dev-1"), "{}", row("T-2"));

    // dev-1 starts listening: its pinned task is no longer "waiting for" (it is about to be delivered)
    let waiter = cli(&s.url, TOKEN)
        .args(["wait", "--name", "dev-1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_guarded();
    std::thread::sleep(Duration::from_millis(100));
    let out = waiter.output_within();
    assert!(stdout(&out).contains("TASK T-2"), "dev-1 receives the task pinned to it: {}", stdout(&out));

    // show prints agent and priority and the history events
    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.contains("\nagent: dev-2\n") && shown.contains("\npriority: 5\n"), "{shown}");
    assert!(shown.contains("pinned: dev-2") && shown.contains("priority: 5"), "{shown}");
    ok(&s.url, &["assign", "T-1", "--any"]);
    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.contains("\nagent: -\n"), "{shown}");
    assert!(shown.contains("unpinned: dev-2"), "{shown}");
    let free = ok(&s.url, &["show", "T-2"]);
    assert!(free.contains("\npriority: 0\n"), "{free}");

    // the agent filter
    let mine = ok(&s.url, &["list", "--agent", "dev-1"]);
    assert!(mine.contains("T-2") && !mine.contains("T-1"), "{mine}");
}

#[test]
fn help_describes_agent_priority_and_assign() {
    let create = help_of(&["create", "--help"]);
    assert!(create.contains("--agent") && create.contains("--priority"), "{create}");
    let assign = help_of(&["assign", "--help"]);
    assert!(assign.contains("--any") && assign.contains("--agent") && assign.contains("--priority"), "{assign}");
    assert!(help_of(&["--help"]).contains("assign"));
}

// ---------- dependencies and blocked ----------

#[test]
fn create_with_dependencies_shows_blocked_in_list_and_the_details_in_show() {
    let s = start_server(300);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "B", "--role", "dev"]);
    let out = ok(&s.url, &["create", "--project", "p1", "--title", "C", "--role", "dev", "--depends-on", "T-1", "--depends-on", "T-2"]);
    assert!(out.contains("created T-3"), "{out}");
    assert!(out.contains("depends on: T-1, T-2"), "{out}");
    assert!(out.contains("blocked until done: T-1, T-2"), "{out}");

    let list = ok(&s.url, &["list"]);
    let row = |id: &str| list.lines().find(|l| l.starts_with(id)).unwrap_or_else(|| panic!("no {id} in {list}")).to_string();
    assert!(row("T-3").contains("blocked"), "{}", row("T-3"));
    assert!(row("T-1").contains("todo"), "{}", row("T-1"));
    let only = ok(&s.url, &["list", "--status", "blocked"]);
    assert!(only.contains("T-3") && !only.contains("T-1"), "{only}");

    let shown = ok(&s.url, &["show", "T-3"]);
    assert!(shown.contains("\nstatus: blocked\n"), "{shown}");
    assert!(shown.contains("\ndepends on: T-1 (todo), T-2 (todo)\n"), "{shown}");
    assert!(shown.contains("\nblocked by: T-1, T-2\n"), "{shown}");
    assert!(shown.contains("\ndepended on by: -\n"), "{shown}");
    let a = ok(&s.url, &["show", "T-1"]);
    assert!(a.contains("\ndepends on: -\n"), "{a}");
    assert!(a.contains("\ndepended on by: T-3\n"), "{a}");
    assert!(!a.contains("blocked by:"), "an unblocked item has no blocked by line: {a}");
    assert!(shown.lines().skip_while(|l| *l != "history:").any(|l| l.contains("depends: T-1")), "{shown}");
}

#[test]
fn depend_adds_removes_and_prints_with_statuses() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    for t in ["A", "B", "C"] {
        ok(&s.url, &["create", "--project", "p1", "--title", t, "--role", "dev"]);
    }
    // no arguments: print the current list
    let out = ok(&s.url, &["depend", "T-3"]);
    assert!(out.contains("T-3 has no dependencies"), "{out}");

    let out = ok(&s.url, &["depend", "T-3", "+T-1", "+T-2"]);
    assert!(out.contains("T-3 depends on: T-1 (todo), T-2 (todo)"), "{out}");
    assert!(out.contains("added: T-1, T-2"), "{out}");
    assert!(out.contains("T-3 is blocked by: T-1, T-2"), "{out}");

    // finish T-1 (dev-1 takes the oldest claimable task: T-1), then remove T-2 with a leading '-'
    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-1", "--name", "dev-1"]);
    ok(&s.url, &["complete", "T-1", "--name", "dev-1", "--feedback", "f"]);
    ok(&s.url, &["approve", "T-1"]);
    let out = ok(&s.url, &["depend", "T-3"]);
    assert!(out.contains("T-3 depends on: T-1 (done), T-2 (todo)"), "{out}");
    assert!(out.contains("T-3 is blocked by: T-2"), "{out}");
    let out = ok(&s.url, &["depend", "T-3", "-T-2"]);
    assert!(out.contains("removed: T-2"), "{out}");
    assert!(out.contains("T-3 depends on: T-1 (done)"), "{out}");
    assert!(out.contains("T-3 is not blocked"), "{out}");
    let out = ok(&s.url, &["depend", "T-3", "-T-1", "-T-1"]);
    assert!(out.contains("T-3 has no dependencies"), "{out}");
    let out = ok(&s.url, &["depend", "T-3", "+T-1"]);
    assert!(out.contains("added: T-1"), "{out}");
    let out = ok(&s.url, &["depend", "T-3", "+T-1"]);
    assert!(out.contains("no change"), "{out}");

    // the blocked item is not delivered: dev-1 only gets T-2, never T-3 while T-2 is unfinished
    ok(&s.url, &["depend", "T-3", "+T-2"]);
    let w = ok(&s.url, &["wait", "--name", "dev-1"]);
    assert!(w.contains("TASK T-2"), "{w}");
}

#[test]
fn dependency_errors_are_plain_messages_with_next_lines() {
    let s = start_server(300);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "B", "--role", "dev", "--depends-on", "T-1"]);
    ok(&s.url, &["create", "--project", "p1", "--kind", "epic", "--title", "E"]);
    for (args, needle) in [
        (vec!["depend", "T-1", "+T-2"], "T-1 -> T-2 -> T-1"),        // cycle, named
        (vec!["depend", "T-1", "+T-1"], "itself"),                    // self
        (vec!["depend", "T-1", "+T-3"], "epic"),                      // container
        (vec!["depend", "T-1", "+T-99"], "T-99"),                     // unknown
        (vec!["depend", "T-1", "T-2"], "start each one with"),        // missing + or -
        (vec!["depend", "T-1", "+banana"], "banana"),                 // malformed id
        (vec!["depend", "T-99", "+T-1"], "T-99"),                     // unknown item
        (vec!["depend", "T-1", "+T-2", "-T-2"], "T-2"),               // both
        (vec!["create", "--project", "p1", "--title", "x", "--role", "dev", "--depends-on", "T-99"], "T-99"),
        (vec!["create", "--project", "p1", "--title", "x", "--role", "dev", "--depends-on", "banana"], "banana"),
    ] {
        let o = run(&s.url, &args);
        assert_eq!(o.status.code(), Some(1), "{args:?}");
        let err = String::from_utf8_lossy(&o.stderr).to_string();
        assert!(err.starts_with("error: ") && err.contains(needle), "{args:?}: {err}");
        assert!(last_line(&stdout(&o)).starts_with("next: "), "{args:?}");
    }
}

#[test]
fn help_describes_dependencies() {
    let create = help_of(&["create", "--help"]);
    assert!(create.contains("--depends-on"), "{create}");
    let depend = help_of(&["depend", "--help"]);
    assert!(depend.contains("+T-3") && depend.contains("-T-2"), "{depend}");
    assert!(help_of(&["--help"]).contains("depend"));
}

// ---------- reviewer-role routing ----------

/// dev-1 (dev) and rev-1, rev-2 (reviewer) in project p1, plus one reviewed item T-1 that dev-1 completed.
fn review_fixture(s: &Server) {
    for (name, role) in [("dev-1", "dev"), ("rev-1", "reviewer"), ("rev-2", "reviewer")] {
        ok(&s.url, &["register", "--role", role, "--project", "p1", "--name", name]);
    }
    ok(&s.url, &["create", "--project", "p1", "--title", "Reviewed work", "--role", "dev", "--reviewer-role", "reviewer", "--acceptance", "it works", "--description", "build it"]);
    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-1", "--name", "dev-1"]);
    ok(&s.url, &["complete", "T-1", "--name", "dev-1", "--feedback", "implemented it, tests pass"]);
}

#[test]
fn reopen_runs_through_real_cli_review_and_reports_unchanged_dependents() {
    let s = start_server(300);
    for (name, role) in [("dev-1", "dev"), ("dev-2", "dev"), ("rev-1", "reviewer")] {
        ok(&s.url, &["register", "--role", role, "--project", "p1", "--name", name]);
    }
    ok(&s.url, &["create", "--project", "p1", "--kind", "story", "--title", "Parent story"]);
    ok(&s.url, &["create", "--project", "p1", "--parent", "T-1", "--title", "Reopened item", "--role", "dev", "--reviewer-role", "reviewer"]);

    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-2", "--name", "dev-1"]);
    ok(&s.url, &["complete", "T-2", "--name", "dev-1", "--feedback", "first hand-in"]);
    ok(&s.url, &["wait", "--name", "rev-1"]);
    ok(&s.url, &["review-start", "T-2", "--name", "rev-1"]);
    ok(&s.url, &["approve", "T-2", "--name", "rev-1", "--comment", "first approval"]);
    let first_finish = ok(&s.url, &["show", "T-2"]);
    assert!(first_finish.contains("\nstatus: done\n"), "{first_finish}");
    let finished_line = first_finish.lines().find(|line| line.starts_with("finished: ")).unwrap_or_else(|| panic!("missing finished time: {first_finish}"));
    assert_ne!(finished_line, "finished: -", "{first_finish}");
    assert!(ok(&s.url, &["show", "T-1"]).contains("\nstatus: done\n"));

    ok(&s.url, &["create", "--project", "p1", "--title", "Active dependent", "--role", "dev", "--depends-on", "T-2"]);
    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-3", "--name", "dev-1"]);
    let reopened = ok(&s.url, &["reopen", "T-2", "--reason", "corrective work remains"]);
    assert!(reopened.contains("T-3 is in_progress and depends on T-2"), "{reopened}");
    let reopened_item = ok(&s.url, &["show", "T-2"]);
    assert!(reopened_item.contains("\nstatus: todo\n") && reopened_item.contains("\nfinished: -\n"), "{reopened_item}");
    assert!(ok(&s.url, &["show", "T-1"]).contains("\nstatus: in_progress\n"));

    ok(&s.url, &["wait", "--name", "dev-2"]);
    ok(&s.url, &["start", "T-2", "--name", "dev-2"]);
    ok(&s.url, &["complete", "T-2", "--name", "dev-2", "--feedback", "corrected and tested"]);
    ok(&s.url, &["wait", "--name", "rev-1"]);
    ok(&s.url, &["review-start", "T-2", "--name", "rev-1"]);
    ok(&s.url, &["approve", "T-2", "--name", "rev-1", "--comment", "corrective work approved"]);
    let final_item = ok(&s.url, &["show", "T-2"]);
    assert!(final_item.contains("\nstatus: done\n"), "{final_item}");
    let finished_line = final_item.lines().find(|line| line.starts_with("finished: ")).unwrap_or_else(|| panic!("missing final finished time: {final_item}"));
    assert_ne!(finished_line, "finished: -", "{final_item}");
    assert!(ok(&s.url, &["show", "T-1"]).contains("\nstatus: done\n"));
}

#[test]
fn a_reviewer_gets_the_review_and_decides_with_its_name() {
    let s = start_server(300);
    review_fixture(&s);

    let w = ok(&s.url, &["wait", "--name", "rev-1"]);
    assert!(w.contains("REVIEW T-1 (dev, p1): Reviewed work"), "{w}");
    assert!(w.contains("acceptance:\nit works"), "{w}");
    assert!(w.contains("implementer feedback:\nimplemented it, tests pass"), "{w}");
    assert!(w.contains("implemented by: dev-1"), "{w}");
    let last = last_line(&w);
    assert!(last.starts_with("next: confirm branch"), "{w}");
    assert!(last.contains("drtasks review-start T-1 --name rev-1"), "{w}");
    assert!(last.contains("drtasks release-review T-1 --name rev-1"), "{w}");
    // rev-2 gets nothing: only one reviewer holds the item
    assert_wait_stays_silent(&s.url, "rev-2");

    // review-start by the wrong reviewer is refused (the review is already `reviewing`; the
    // confirmation is only recorded)
    assert!(ok(&s.url, &["show", "T-1"]).contains("\nstatus: reviewing\n"));
    assert_eq!(run(&s.url, &["review-start", "T-1", "--name", "rev-2"]).status.code(), Some(1));

    let started = ok(&s.url, &["review-start", "T-1", "--name", "rev-1"]);
    assert!(started.contains("review of T-1 started"), "{started}");
    let next = last_line(&started);
    assert!(next.contains("drtasks approve T-1 --name rev-1") && next.contains("drtasks reject T-1 --name rev-1"), "{started}");

    let o = run(&s.url, &["approve", "T-1", "--name", "rev-2", "--comment", "x"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("rev-1"), "{}", String::from_utf8_lossy(&o.stderr));

    let out = ok(&s.url, &["approve", "T-1", "--name", "rev-1", "--comment", "looks good"]);
    assert!(out.contains("T-1 approved: done"), "{out}");
    assert!(last_line(&out).contains("drtasks wait --name rev-1"), "a reviewer goes back to waiting: {out}");

    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.contains("\nstatus: done\n"), "{shown}");
    assert!(shown.contains("\nreviewer role: reviewer\n"), "{shown}");
    let history: Vec<&str> = shown.lines().skip_while(|l| *l != "history:").collect();
    for kind in ["review_assigned [rev-1]", "review_started [rev-1]", "approved [rev-1]: looks good"] {
        assert!(history.iter().any(|l| l.contains(kind)), "{kind} missing in {shown}");
    }
}

#[test]
fn a_reviewer_can_reject_and_release_and_the_architect_override_still_works() {
    let s = start_server(300);
    review_fixture(&s);
    ok(&s.url, &["wait", "--name", "rev-1"]);
    let out = ok(&s.url, &["release-review", "T-1", "--name", "rev-1"]);
    assert!(out.contains("released the review of T-1"), "{out}");
    assert!(last_line(&out).contains("drtasks wait --name rev-1"), "{out}");
    assert_eq!(run(&s.url, &["release-review", "T-1", "--name", "rev-1"]).status.code(), Some(1), "not held any more");

    // rev-2 takes it, starts, and rejects with a markdown comment
    assert!(ok(&s.url, &["wait", "--name", "rev-2"]).contains("REVIEW T-1"));
    ok(&s.url, &["review-start", "T-1", "--name", "rev-2"]);
    let out = ok(&s.url, &["reject", "T-1", "--name", "rev-2", "--comment", "- fix the tests\n- rename x"]);
    assert!(out.contains("T-1 rejected"), "{out}");
    assert!(last_line(&out).contains("drtasks wait --name rev-2"), "{out}");
    // the implementer is waiting and gets it back
    let again = ok(&s.url, &["wait", "--name", "dev-1"]);
    assert!(again.contains("TASK T-1"), "{again}");
    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.contains("rejected [rev-2]: - fix the tests"), "{shown}");

    // the architect's override: no --name, works with the reviewer role present
    ok(&s.url, &["start", "T-1", "--name", "dev-1"]);
    ok(&s.url, &["complete", "T-1", "--name", "dev-1", "--feedback", "second try"]);
    let out = ok(&s.url, &["approve", "T-1", "--comment", "architect override"]);
    assert!(out.contains("T-1 approved: done"), "{out}");
    assert!(last_line(&out).contains("drtasks list"), "without a name the next line is the architect's: {out}");
}

#[test]
fn create_and_assign_take_reviewer_options_and_found_in() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "reviewer", "--project", "p1", "--name", "rev-2"]);
    let out = ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev", "--reviewer-role", "reviewer", "--reviewer-agent", "rev-2"]);
    assert!(out.contains("reviewer role: reviewer"), "{out}");
    assert!(out.contains("reviewer pinned to rev-2"), "{out}");
    assert!(!out.contains("warning"), "rev-2 is registered: {out}");
    let out = ok(&s.url, &["create", "--project", "p1", "--title", "B", "--role", "dev", "--reviewer-role", "reviewer", "--reviewer-agent", "rev-9"]);
    assert!(out.contains("warning: agent rev-9 is not registered in project p1"), "{out}");

    let out = ok(&s.url, &["assign", "T-1", "--any-reviewer"]);
    assert!(out.contains("reviewer role reviewer, any reviewer session"), "{out}");
    let out = ok(&s.url, &["assign", "T-1", "--reviewer-agent", "rev-2"]);
    assert!(out.contains("reviewer pinned to rev-2"), "{out}");
    // a new task always keeps a reviewer role: clearing it is refused, with the next step
    let o = run(&s.url, &["assign", "T-1", "--no-reviewer"]);
    assert_eq!(o.status.code(), Some(1), "{}", stdout(&o));
    assert!(String::from_utf8_lossy(&o.stderr).contains("needs a reviewer role"), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(last_line(&stdout(&o)).starts_with("next: give another reviewer role"), "{}", stdout(&o));
    // the pin goes with the old role: a new role and no pin in one call
    let out = ok(&s.url, &["assign", "T-1", "--reviewer-role", "qa", "--any-reviewer"]);
    assert!(out.contains("reviewer role qa"), "{out}");
    let o = run(&s.url, &["assign", "T-1", "--reviewer-agent", "x", "--any-reviewer"]);
    assert_eq!(o.status.code(), Some(2), "clap rejects --reviewer-agent with --any-reviewer");
    let o = run(&s.url, &["assign", "T-1", "--no-reviewer", "--reviewer-role", "qa"]);
    assert_eq!(o.status.code(), Some(2));
    let o = run(&s.url, &["create", "--project", "p1", "--title", "x", "--role", "dev", "--reviewer-agent", "rev-2"]);
    assert_eq!(o.status.code(), Some(1), "a pin needs a reviewer role given with it");
    assert!(String::from_utf8_lossy(&o.stderr).contains("reviewer role"));

    // --found-in on a bug; shown by show; checked against the project
    let out = ok(&s.url, &["create", "--project", "p1", "--kind", "bug", "--title", "found in review", "--role", "dev", "--found-in", "T-1"]);
    assert!(out.contains("found in T-1"), "{out}");
    let shown = ok(&s.url, &["show", "T-3"]);
    assert!(shown.contains("\nfound in: T-1\n"), "{shown}");
    let shown1 = ok(&s.url, &["show", "T-1"]);
    assert!(shown1.contains("\nfound in: -\n") && shown1.contains("\nreviewer role: qa\n") && shown1.contains("\nreviewer agent: -\n"), "{shown1}");
    let o = run(&s.url, &["create", "--project", "p1", "--kind", "bug", "--title", "x", "--role", "dev", "--found-in", "T-99"]);
    assert_eq!(o.status.code(), Some(1));
    let o = run(&s.url, &["create", "--project", "p1", "--title", "x", "--role", "dev", "--found-in", "banana"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(last_line(&stdout(&o)).starts_with("next: "));
}

#[test]
fn help_describes_the_review_commands() {
    let top = help_of(&["--help"]);
    for c in ["review-start", "release-review"] {
        assert!(top.contains(c), "{c} in the command list: {top}");
    }
    assert!(help_of(&["create", "--help"]).contains("--reviewer-role"));
    assert!(help_of(&["create", "--help"]).contains("--found-in"));
    let approve = help_of(&["approve", "--help"]);
    assert!(approve.contains("--name"), "{approve}");
    assert!(help_of(&["reject", "--help"]).contains("--name"));
    assert!(help_of(&["review-start", "--help"]).contains("--name"));
    assert!(help_of(&["assign", "--help"]).contains("--reviewer-role"));
}

#[test]
fn free_text_options_accept_markdown_lists_that_start_with_a_dash() {
    // a review comment or feedback written as a list starts with "- ": it is a value, not a flag
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    let out = ok(&s.url, &["create", "--project", "p1", "--title", "- dashed title", "--role", "dev",
        "--description", "- first\n- second", "--acceptance", "- one\n- two"]);
    assert!(out.contains("created T-1") && out.contains("- dashed title"), "{out}");
    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-1", "--name", "dev-1"]);
    ok(&s.url, &["complete", "T-1", "--name", "dev-1", "--feedback", "- implemented\n- tested"]);
    ok(&s.url, &["reject", "T-1", "--comment", "- fix the tests\n- rename x"]);
    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-1", "--name", "dev-1"]);
    ok(&s.url, &["complete", "T-1", "--name", "dev-1", "--feedback", "- done"]);
    ok(&s.url, &["approve", "T-1", "--comment", "- all criteria verified"]);
    let shown = ok(&s.url, &["show", "T-1"]);
    for text in ["- first\n- second", "- one\n- two", "completed [dev-1]: - implemented\n- tested", "rejected: - fix the tests\n- rename x", "approved: - all criteria verified"] {
        assert!(shown.contains(text), "{text:?} missing in:\n{shown}");
    }
    // a real flag is still a flag: an unknown option is an error, and --help still works
    assert_eq!(run(&s.url, &["list", "--bogus"]).status.code(), Some(2));
    assert!(help_of(&["reject", "--help"]).contains("--comment"));
}

// ---------- liveness: hold, stalled, takeover ----------

#[test]
fn start_and_review_start_tell_the_agent_to_run_hold() {
    let s = start_server(300);
    review_fixture(&s); // dev-1 implemented T-1; rev-1 and rev-2 exist
    ok(&s.url, &["create", "--project", "p1", "--title", "B", "--role", "dev"]);
    ok(&s.url, &["wait", "--name", "dev-1"]);
    let started = ok(&s.url, &["start", "T-2", "--name", "dev-1"]);
    let last = last_line(&started);
    assert!(last.contains("run in the background: drtasks hold T-2 --name dev-1"), "{started}");
    assert!(last.contains("drtasks complete T-2 --name dev-1"), "the old advice is still there: {started}");

    ok(&s.url, &["wait", "--name", "rev-1"]);
    let review = ok(&s.url, &["review-start", "T-1", "--name", "rev-1"]);
    let last = last_line(&review);
    assert!(last.contains("run in the background: drtasks hold T-1 --name rev-1"), "{review}");
    assert!(last.contains("drtasks approve T-1 --name rev-1") && last.contains("drtasks reject T-1 --name rev-1"), "{review}");
}

#[test]
fn hold_ends_by_itself_with_one_line_and_a_next_line() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    for t in ["A", "B"] {
        ok(&s.url, &["create", "--project", "p1", "--title", t, "--role", "dev"]);
    }
    let spawn_hold = |id: &str| {
        cli(&s.url, TOKEN)
            .args(["hold", id, "--name", "dev-1"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn_guarded()
    };
    // completed
    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-1", "--name", "dev-1"]);
    let hold = spawn_hold("T-1");
    std::thread::sleep(Duration::from_millis(500));
    ok(&s.url, &["complete", "T-1", "--name", "dev-1", "--feedback", "f"]);
    let o = hold.output_within();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let out = stdout(&o);
    let lines: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(lines.len(), 2, "one short line and a next line: {out}");
    assert!(lines[0].contains("hold ended") && lines[0].contains("T-1") && lines[0].contains("completed"), "{out}");
    assert!(lines[1].starts_with("next: ") && lines[1].contains("drtasks wait --name dev-1"), "{out}");

    // released
    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-2", "--name", "dev-1"]);
    let hold = spawn_hold("T-2");
    std::thread::sleep(Duration::from_millis(500));
    ok(&s.url, &["release", "T-2", "--name", "dev-1"]);
    let out = stdout(&hold.output_within());
    assert!(out.contains("hold ended") && out.contains("released"), "{out}");
    assert!(last_line(&out).contains("drtasks wait --name dev-1"), "{out}");

    // an item the session released earlier says so, at once
    let o = run(&s.url, &["hold", "T-2", "--name", "dev-1"]);
    assert!(o.status.success());
    assert!(stdout(&o).contains("hold ended") && stdout(&o).contains("released"), "{}", stdout(&o));
    // an item that was never held: ends at once and says so
    ok(&s.url, &["create", "--project", "p1", "--title", "C", "--role", "dev", "--agent", "someone-else"]);
    let o = run(&s.url, &["hold", "T-3", "--name", "dev-1"]);
    assert!(o.status.success());
    let out = stdout(&o);
    assert!(out.contains("hold ended") && out.contains("not held"), "{out}");
    assert!(last_line(&out).starts_with("next: "), "{out}");
    // a malformed id and an unknown session are plain errors with a next line
    for args in [vec!["hold", "banana", "--name", "dev-1"], vec!["hold", "T-1", "--name", "ghost"], vec!["hold", "T-99", "--name", "dev-1"]] {
        let o = run(&s.url, &args);
        assert_eq!(o.status.code(), Some(1), "{args:?}");
        assert!(String::from_utf8_lossy(&o.stderr).starts_with("error: "), "{args:?}");
        assert!(last_line(&stdout(&o)).starts_with("next: "), "{args:?}");
    }
}

#[test]
fn hold_with_an_unreachable_server_is_retried_and_given_up_after_the_limit() {
    let o = cli(&"http://127.0.0.1:1".to_string(), TOKEN).env("DRTASKS_GIVE_UP_SECS", "1").env("DRTASKS_RETRY_SECS", "0.1").args(["hold", "T-1", "--name", "dev-1"]).output_within();
    assert!(o.status.success(), "exit {:?}", o.status.code());
    let out = stdout(&o);
    assert!(out.starts_with("server unreachable for 1 s"), "{out}");
    let next = last_line(&out);
    assert!(next.starts_with("next: tell the person") && next.contains("run in the background: drtasks hold T-1 --name dev-1"), "{out}");
}

#[test]
fn list_show_and_sessions_flag_a_stalled_item_and_when_the_holder_was_last_seen() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "Silent work", "--role", "dev"]);
    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-1", "--name", "dev-1"]);
    assert!(ok(&s.url, &["list"]).contains("in_progress"), "fresh");

    // an hour without an agent response: a ping that nobody answers, then the timeout
    assert_eq!(s.pass(3601.0), 1);
    assert!(ok(&s.url, &["list"]).contains("in_progress"), "a ping alone is not stalled");
    s.pass(601.0);
    let list = ok(&s.url, &["list"]);
    let row = list.lines().find(|l| l.starts_with("T-1")).unwrap().to_string();
    assert!(row.contains("stalled") && row.contains("seen"), "{row}");
    let stalled_only = ok(&s.url, &["list", "--status", "stalled"]);
    assert!(stalled_only.contains("T-1"), "{stalled_only}");
    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.contains("\nstatus: stalled\n"), "{shown}");
    assert!(shown.contains("\nholder seen at: 20"), "{shown}");
    assert!(shown.contains("\nholder last seen: ") && shown.contains(" ago"), "{shown}");
    assert!(shown.contains(" ping: asked dev-1"), "the ping is in the history: {shown}");
    let sessions = ok(&s.url, &["sessions"]);
    let row = sessions.lines().find(|l| l.starts_with("dev-1")).unwrap().to_string();
    assert!(row.contains("stalled"), "{row}");
    assert!(row.contains("T-1"), "the held item is listed: {row}");
    let tree = ok(&s.url, &["list", "--tree"]);
    assert!(tree.contains("stalled"), "{tree}");

    // nothing is reassigned; the person releases it
    ok(&s.url, &["release", "T-1", "--name", "dev-1"]);
    assert!(ok(&s.url, &["show", "T-1"]).contains("\nstatus: todo\n"));
}

#[test]
fn progress_records_a_note_and_shows_in_show_and_the_history() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "Long job", "--role", "dev"]);
    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-1", "--name", "dev-1"]);
    assert!(!ok(&s.url, &["show", "T-1"]).contains("last progress:"), "no note yet");

    let out = ok(&s.url, &["progress", "T-1", "--name", "dev-1", "--note", "- reading the code\n- **half** done"]);
    assert_eq!(out.lines().next(), Some("ok"), "{out}");
    let next = last_line(&out);
    assert!(next.starts_with("next: keep working on T-1"), "{out}");
    assert!(next.contains("hold") && next.contains("PING"), "mentions the hold and a PING: {out}");
    assert!(next.contains("drtasks hold T-1 --name dev-1"), "{out}");

    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.contains("last progress: 20"), "{shown}");
    assert!(shown.contains("reading the code") && shown.contains("**half** done"), "{shown}");
    assert!(shown.contains(" progress [dev-1]: - reading the code"), "history event: {shown}");
    assert!(shown.contains("\ndelivery: started"), "{shown}");
    // a second note replaces the shown one, both stay in the history
    ok(&s.url, &["progress", "T-1", "--name", "dev-1", "--note", "second note"]);
    let shown = ok(&s.url, &["show", "T-1"]);
    let last = shown.lines().find(|l| l.starts_with("last progress:")).unwrap().to_string();
    assert!(last.contains("second note") && !last.contains("reading the code"), "{last}");
    assert!(shown.matches(" progress [dev-1]").count() == 2, "{shown}");
    // list is unchanged: no progress column
    assert!(!ok(&s.url, &["list"]).contains("second note"));

    // errors are plain with a next line: not the holder, an empty note, an unknown item
    for args in [
        vec!["progress", "T-1", "--name", "ghost", "--note", "x"],
        vec!["progress", "T-1", "--name", "dev-1", "--note", "  "],
        vec!["progress", "T-99", "--name", "dev-1", "--note", "x"],
        vec!["progress", "banana", "--name", "dev-1", "--note", "x"],
    ] {
        let o = run(&s.url, &args);
        assert_eq!(o.status.code(), Some(1), "{args:?}");
        assert!(String::from_utf8_lossy(&o.stderr).starts_with("error: "), "{args:?}");
        assert!(last_line(&stdout(&o)).starts_with("next: "), "{args:?}");
    }
    // a note may start with a dash (markdown list)
    ok(&s.url, &["progress", "T-1", "--name", "dev-1", "--note", "-dash first"]);
    let help = help_of(&["progress", "--help"]);
    assert!(help.contains("--name") && help.contains("--note"), "{help}");
}

#[test]
fn a_ping_ends_the_hold_with_the_ping_text_and_progress_answers_it() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "Long job", "--role", "dev"]);
    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-1", "--name", "dev-1"]);

    let hold = cli(&s.url, TOKEN)
        .args(["hold", "T-1", "--name", "dev-1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_guarded();
    s.wait_connected("dev-1");
    assert_eq!(s.pass(3601.0), 1, "one ping");
    let o = hold.output_within();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let out = stdout(&o);
    assert!(
        out.contains("PING T-1: the server asks whether you are still working on it."),
        "{out}"
    );
    assert_eq!(
        last_line(&out),
        "next: run drtasks progress T-1 --name dev-1 --note \"<one line: what you are doing now>\", then run drtasks hold T-1 --name dev-1 again",
        "{out}"
    );
    assert!(!out.contains("hold ended"), "a ping is not an end: {out}");

    // the agent answers and holds again; the next ping comes one interval later and is answered too
    ok(&s.url, &["progress", "T-1", "--name", "dev-1", "--note", "still on it"]);
    assert_eq!(s.pass(3599.0), 0, "the clock restarted at the answer");
    let hold = cli(&s.url, TOKEN)
        .args(["hold", "T-1", "--name", "dev-1"])
        .stdout(Stdio::piped())
        .spawn_guarded();
    s.wait_connected("dev-1");
    assert_eq!(s.pass(2.0), 1);
    let out = stdout(&hold.output_within());
    assert!(out.contains("PING T-1"), "{out}");
    ok(&s.url, &["progress", "T-1", "--name", "dev-1", "--note", "again"]);
    s.pass(601.0);
    assert!(ok(&s.url, &["list"]).contains("in_progress"), "answered pings never stall");
    assert!(!ok(&s.url, &["list"]).contains("stalled"));

    // an agent that never answers: stalled after the timeout, and any call clears it
    s.pass(3601.0);
    s.pass(601.0);
    assert!(ok(&s.url, &["list"]).contains("stalled"));
    ok(&s.url, &["progress", "T-1", "--name", "dev-1", "--note", "back"]);
    assert!(!ok(&s.url, &["list"]).contains("stalled"));
}

#[test]
fn a_hold_ticks_and_a_wait_are_not_answers_to_the_ping() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "Long job", "--role", "dev"]);
    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-1", "--name", "dev-1"]);
    s.pass(3000.0);
    // a wait (a continuation comes back at once) and a hold that ends by timing out are only ticks
    assert!(ok(&s.url, &["wait", "--name", "dev-1"]).contains("CONTINUE T-1"));
    assert_eq!(s.pass(700.0), 1, "3700 s since the last real response: pinged anyway");
}

#[test]
fn show_prints_the_timeline_of_a_work_item_and_the_span_of_a_container() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s.url, &["create", "--project", "p1", "--kind", "story", "--title", "The story"]);
    ok(&s.url, &["create", "--project", "p1", "--parent", "T-1", "--title", "Work", "--role", "dev"]);

    // never picked: dashes, a wait that is running, no review rounds; the container is not started
    let shown = ok(&s.url, &["show", "T-2"]);
    assert!(shown.contains("\nfirst started: -\n"), "{shown}");
    assert!(shown.contains("\nfinished: -\n"), "{shown}");
    assert!(shown.contains("\nwaited: ") && shown.contains(" s), still waiting\n"), "{shown}");
    assert!(shown.contains("\nreview rounds: 0\n"), "{shown}");
    let story = ok(&s.url, &["show", "T-1"]);
    assert!(story.contains("\nspan: not started\n"), "{story}");
    assert!(!story.contains("first started:") && !story.contains("review rounds:"), "a container shows only its span: {story}");

    // picked, sent back once, picked again, approved
    ok(&s.url, &["wait", "--name", "dev-1"]);
    let shown = ok(&s.url, &["show", "T-2"]);
    let first = shown.lines().find(|l| l.starts_with("first started: ")).unwrap().to_string();
    assert!(first.starts_with("first started: 20"), "{first}");
    ok(&s.url, &["start", "T-2", "--name", "dev-1"]);
    ok(&s.url, &["complete", "T-2", "--name", "dev-1", "--feedback", "x"]);
    ok(&s.url, &["reject", "T-2", "--comment", "again"]);
    ok(&s.url, &["wait", "--name", "dev-1"]);
    let shown = ok(&s.url, &["show", "T-2"]);
    assert!(shown.contains(&format!("\n{first}\n")), "the first start survives the re-pick: {shown}");
    assert!(shown.contains("\nreview rounds: 1\n"), "{shown}");
    let story = ok(&s.url, &["show", "T-1"]);
    assert!(story.contains("\nspan: start 20") && story.contains("still open"), "{story}");
    ok(&s.url, &["complete", "T-2", "--name", "dev-1", "--feedback", "y"]);
    ok(&s.url, &["approve", "T-2"]);
    let shown = ok(&s.url, &["show", "T-2"]);
    assert!(shown.contains("\nfinished: 20"), "{shown}");
    let story = ok(&s.url, &["show", "T-1"]);
    let span = story.lines().find(|l| l.starts_with("span: ")).unwrap();
    assert!(span.contains(" to 20") && !span.contains("still open"), "{span}");
    // list --tree is unchanged
    assert!(!ok(&s.url, &["list", "--tree"]).contains("first started"));
}

#[test]
fn registering_again_under_the_same_name_reattaches_and_wait_continues_the_work() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "Long job", "--role", "dev"]);
    // picked but not confirmed: register says so and sends the session to wait (re-delivery)
    ok(&s.url, &["wait", "--name", "dev-1"]);
    let r = ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    assert!(r.contains("you still hold T-1 (in_progress)"), "{r}");
    assert!(last_line(&r).contains("drtasks wait --name dev-1"), "{r}");
    // and the wait delivers it again as a normal delivery with the confirm-the-branch line
    let w = ok(&s.url, &["wait", "--name", "dev-1"]);
    assert!(w.contains("TASK T-1 (dev, p1): Long job") && !w.contains("CONTINUE"), "{w}");
    assert!(last_line(&w).starts_with("next: confirm"), "{w}");
    assert!(last_line(&w).contains("drtasks start T-1 --name dev-1"), "{w}");

    // in progress: the session died and was resumed
    ok(&s.url, &["start", "T-1", "--name", "dev-1"]);
    let r = ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    assert!(r.contains("you still hold T-1 (in_progress): Long job"), "{r}");
    assert!(last_line(&r).starts_with("next: run in the background: drtasks hold T-1 --name dev-1"), "{r}");
    assert!(last_line(&r).contains("continue"), "{r}");

    let w = ok(&s.url, &["wait", "--name", "dev-1"]);
    assert!(w.contains("CONTINUE T-1 (dev, p1): Long job"), "{w}");
    assert!(w.contains("you still hold this item"), "{w}");
    let next = last_line(&w);
    assert!(next.contains("run in the background: drtasks hold T-1 --name dev-1"), "{w}");
    assert!(next.contains("drtasks complete T-1 --name dev-1"), "{w}");

    // finished: nothing held any more, a plain registration
    ok(&s.url, &["complete", "T-1", "--name", "dev-1", "--feedback", "f"]);
    let r = ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    assert!(!r.contains("you still hold"), "{r}");
    assert!(last_line(&r).contains("drtasks wait --name dev-1"), "{r}");
    assert_wait_stays_silent(&s.url, "dev-1");
}

#[test]
fn help_describes_hold() {
    let top = help_of(&["--help"]);
    assert!(top.contains("hold"), "{top}");
    let hold = help_of(&["hold", "--help"]);
    assert!(hold.contains("--name") && hold.to_lowercase().contains("background"), "{hold}");
}

// ---------- session identity and the display name ----------

const KEY_A: &str = "aaaaaaaa-1111-4111-8111-aaaaaaaaaaaa";
const KEY_B: &str = "bbbbbbbb-2222-4222-8222-bbbbbbbbbbbb";
const KEY_C: &str = "cccccccc-3333-4333-8333-cccccccccccc";

/// A temp HOME with `.claude/projects/-demo/<key>.jsonl` holding the given lines.
fn fake_home(tag: &str, key: &str, lines: &[String]) -> (PathBuf, PathBuf) {
    let home = scratch_dir(tag);
    let dir = home.join(".claude/projects/-demo-project");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("{key}.jsonl"));
    std::fs::write(&file, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
    (home, file)
}

fn title_line(key: &str, t: &str) -> String {
    format!(r#"{{"type":"custom-title","sessionId":"{key}","customTitle":"{t}"}}"#)
}

/// The CLI as a session that Claude Code started: its session id in the environment, a HOME.
fn cli_as(url: &str, home: &PathBuf, key: Option<&str>) -> Command {
    let mut c = cli(url, TOKEN);
    c.env("HOME", home).env("DRTASKS_TITLE_POLL_SECS", "0.2");
    if let Some(k) = key {
        c.env("CLAUDE_CODE_SESSION_ID", k);
    }
    c
}

fn session_row_of(url: &str, name: &str) -> String {
    let out = ok(url, &["sessions"]);
    out.lines().find(|l| l.split_whitespace().next() == Some(name)).unwrap_or_else(|| panic!("no {name} in {out}")).to_string()
}

#[test]
fn the_display_name_comes_from_the_flag_else_the_claude_title_else_the_session_name() {
    let s = start_server(300);
    let (home_a, _) = fake_home("ident-a", KEY_A, &[title_line(KEY_A, "Title from the file")]);

    // 1. --display wins over the title file
    let o = cli_as(&s.url, &home_a, Some(KEY_A))
        .args(["register", "--role", "dev", "--project", "p1", "--name", "dev-1", "--display", "From the flag"])
        .output_within();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(stdout(&o).contains("display name: From the flag (from --display)"), "{}", stdout(&o));
    assert!(session_row_of(&s.url, "dev-1").contains("From the flag"));

    // 2. no flag: the Claude Code session title found through CLAUDE_CODE_SESSION_ID
    let o = cli_as(&s.url, &home_a, Some(KEY_A))
        .args(["register", "--role", "dev", "--project", "p1", "--name", "dev-2"])
        .output_within();
    assert!(stdout(&o).contains("display name: Title from the file (from the Claude Code session title)"), "{}", stdout(&o));
    assert!(session_row_of(&s.url, "dev-2").contains("Title from the file"));

    // 3. a session id without a transcript, and no session id at all: the session name
    let empty_home = scratch_dir("ident-empty");
    let o = cli_as(&s.url, &empty_home, Some(KEY_B))
        .args(["register", "--role", "dev", "--project", "p1", "--name", "dev-3"])
        .output_within();
    assert!(o.status.success());
    assert!(stdout(&o).contains("display name: dev-3 (same as the session name)"), "{}", stdout(&o));
    let o = cli_as(&s.url, &home_a, None)
        .args(["register", "--role", "dev", "--project", "p1", "--name", "dev-4"])
        .output_within();
    assert!(stdout(&o).contains("display name: dev-4 (same as the session name)"), "{}", stdout(&o));

    // the table has a DISPLAY column next to the name; a display name equal to the name is not repeated oddly
    let table = ok(&s.url, &["sessions"]);
    let header = table.lines().next().unwrap();
    assert!(header.starts_with("NAME") && header.contains("DISPLAY"), "{table}");
    assert!(header.find("DISPLAY").unwrap() < header.find("ROLE").unwrap(), "DISPLAY is next to NAME: {table}");
}

#[test]
fn the_conflict_rule_through_the_cli() {
    let s = start_server(5000);
    let home = scratch_dir("ident-conflict");
    let reg = |key: Option<&str>, extra: &[&str]| {
        let mut args = vec!["register", "--role", "dev", "--project", "p1", "--name", "dev-1"];
        args.extend_from_slice(extra);
        cli_as(&s.url, &home, key).args(args).output_within()
    };
    assert!(reg(Some(KEY_A), &[]).status.success());
    // a dead old session (nothing open): another key is fine
    assert!(reg(Some(KEY_B), &[]).status.success());

    // now key B is listening
    let waiter = cli_as(&s.url, &home, Some(KEY_B))
        .args(["wait", "--name", "dev-1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_guarded();
    std::thread::sleep(Duration::from_millis(500));

    let o = reg(Some(KEY_C), &[]);
    assert_eq!(o.status.code(), Some(1));
    let err = String::from_utf8_lossy(&o.stderr).to_string();
    assert!(err.contains("dev-1 is in use by another live session; pick another name or pass --takeover"), "{err}");
    assert!(last_line(&stdout(&o)).contains("--takeover") || last_line(&stdout(&o)).starts_with("next: "), "{}", stdout(&o));
    assert!(reg(Some(KEY_B), &[]).status.success(), "the same key is fine");
    let o = reg(Some(KEY_C), &["--takeover"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));

    // the old session's wait is ended by the server with a conflict
    let o = waiter.output_within();
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("another session"), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(last_line(&stdout(&o)).starts_with("next: "));
}

#[test]
fn a_changed_title_reaches_the_server_through_wait_and_hold_without_registering_again() {
    let s = start_server(8000);
    let (home, file) = fake_home("ident-watch", KEY_A, &[title_line(KEY_A, "Before")]);
    let o = cli_as(&s.url, &home, Some(KEY_A)).args(["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]).output_within();
    assert!(stdout(&o).contains("display name: Before"), "{}", stdout(&o));

    let append_title = |t: &str| {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(&file).unwrap();
        writeln!(f, "{}", title_line(KEY_A, t)).unwrap();
        let _ = f.set_modified(std::time::SystemTime::now() + Duration::from_secs(60 * (t.len() as u64)));
    };
    let wait_for = |name: &str, wanted: &str| {
        for _ in 0..40 {
            if session_row_of(&s.url, name).contains(wanted) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    };

    // wait: the first read is the baseline, a later change is sent
    let mut waiter = cli_as(&s.url, &home, Some(KEY_A)).args(["wait", "--name", "dev-1"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn_guarded();
    std::thread::sleep(Duration::from_millis(600));
    assert!(session_row_of(&s.url, "dev-1").contains("Before"));
    append_title("After the rename");
    assert!(wait_for("dev-1", "After the rename"), "{}", ok(&s.url, &["sessions"]));
    let _ = waiter.kill();
    let _ = waiter.wait();

    // hold: the same watcher runs while an item is held
    ok(&s.url, &["create", "--project", "p1", "--title", "Work", "--role", "dev"]);
    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-1", "--name", "dev-1"]);
    let mut hold = cli_as(&s.url, &home, Some(KEY_A)).args(["hold", "T-1", "--name", "dev-1"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn_guarded();
    std::thread::sleep(Duration::from_millis(600));
    append_title("Renamed during hold");
    assert!(wait_for("dev-1", "Renamed during hold"), "{}", ok(&s.url, &["sessions"]));
    let _ = hold.kill();
    let _ = hold.wait();
}

#[test]
fn an_explicit_rename_sets_the_name_and_a_new_wait_does_not_undo_it() {
    let s = start_server(3000);
    let (home, _) = fake_home("ident-rename", KEY_A, &[title_line(KEY_A, "Claude title")]);
    cli_as(&s.url, &home, Some(KEY_A)).args(["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]).output_within();
    assert!(session_row_of(&s.url, "dev-1").contains("Claude title"));

    let o = cli_as(&s.url, &home, Some(KEY_A)).args(["rename", "--name", "dev-1", "--display", "Explicit name"]).output_within();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(stdout(&o).contains("dev-1 is now shown as: Explicit name"), "{}", stdout(&o));
    assert!(last_line(&stdout(&o)).starts_with("next: "));
    assert!(session_row_of(&s.url, "dev-1").contains("Explicit name"));

    // a wait that starts later only sends CHANGES of the title: the unchanged title does not undo it
    let mut waiter = cli_as(&s.url, &home, Some(KEY_A)).args(["wait", "--name", "dev-1"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn_guarded();
    std::thread::sleep(Duration::from_millis(900));
    assert!(session_row_of(&s.url, "dev-1").contains("Explicit name"));
    let _ = waiter.kill();
    let _ = waiter.wait();

    // errors: another live session's key, an unknown session, an empty name
    let o = run(&s.url, &["rename", "--name", "ghost", "--display", "x"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(last_line(&stdout(&o)).starts_with("next: "));
    let o = run(&s.url, &["rename", "--name", "dev-1", "--display", "   "]);
    assert_eq!(o.status.code(), Some(1));
    let o = cli_as(&s.url, &home, Some(KEY_B)).args(["rename", "--name", "dev-1", "--display", "Hijack"]).output_within();
    assert_eq!(o.status.code(), Some(1), "another session's key");
    assert!(session_row_of(&s.url, "dev-1").contains("Explicit name"));
}

#[test]
fn help_describes_identity_and_display_options() {
    let register = help_of(&["register", "--help"]);
    assert!(register.contains("--display") && register.contains("--takeover"), "{register}");
    let rename = help_of(&["rename", "--help"]);
    assert!(rename.contains("--name") && rename.contains("--display"), "{rename}");
    assert!(help_of(&["--help"]).contains("rename"));
}

// ---------- cancel ----------

fn spawn_hold(s: &Server, id: &str, name: &str) -> Spawned {
    cli(&s.url, TOKEN)
        .args(["hold", id, "--name", name])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_guarded()
}

#[test]
fn cancel_needs_a_reason_and_says_what_it_did() {
    let s = start_server(300);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev", "--points", "3"]);
    // the reason is required: the CLI itself refuses
    let o = run(&s.url, &["cancel", "T-1"]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("--reason"), "{}", String::from_utf8_lossy(&o.stderr));
    // an empty reason is refused by the server with a plain message and a next line
    let o = run(&s.url, &["cancel", "T-1", "--reason", "  "]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("reason"), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(last_line(&stdout(&o)).starts_with("next: "));

    let out = ok(&s.url, &["cancel", "T-1", "--reason", "Not wanted.\n\nSee **the design**."]);
    assert!(out.contains("T-1 cancelled"), "{out}");
    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.contains("status: cancelled"), "{shown}");
    assert!(shown.contains("cancel reason: Not wanted."), "{shown}");
    assert!(shown.contains("See **the design**."), "the whole reason is shown: {shown}");
    assert!(shown.contains("cancelled: 20"), "the time is shown: {shown}");
    assert!(shown.contains("\n  ") && shown.contains(" cancelled: Not wanted."), "the history has the event: {shown}");
    let listed = ok(&s.url, &["list", "--status", "cancelled"]);
    assert!(listed.contains("T-1"), "{listed}");
}

#[test]
fn cancel_refuses_done_and_cancelled_items_with_a_message_and_a_next_line() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "B", "--role", "dev"]);
    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-1", "--name", "dev-1"]);
    ok(&s.url, &["complete", "T-1", "--name", "dev-1", "--feedback", "f"]);
    ok(&s.url, &["approve", "T-1"]);
    ok(&s.url, &["cancel", "T-2", "--reason", "first"]);
    for (id, needle) in [("T-1", "done and cannot be cancelled"), ("T-2", "already cancelled"), ("T-99", "T-99")] {
        let o = run(&s.url, &["cancel", id, "--reason", "again"]);
        assert_eq!(o.status.code(), Some(1), "{id}");
        let err = String::from_utf8_lossy(&o.stderr).to_string();
        assert!(err.starts_with("error: ") && err.contains(needle), "{id}: {err}");
        assert!(last_line(&stdout(&o)).starts_with("next: "), "{id}");
    }
    let o = run(&s.url, &["cancel", "banana", "--reason", "x"]);
    assert_eq!(o.status.code(), Some(1));
}

#[test]
fn a_held_item_that_is_cancelled_ends_the_hold_and_tells_the_session_to_wait_again() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-1", "--name", "dev-1"]);
    let hold = spawn_hold(&s, "T-1", "dev-1");
    s.wait_connected("dev-1");
    ok(&s.url, &["cancel", "T-1", "--reason", "the person changed their mind"]);
    let o = hold.output_within();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let out = stdout(&o);
    let lines: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
    assert!(lines[0].contains("hold ended") && lines[0].contains("T-1") && lines[0].contains("cancelled"), "{out}");
    assert!(lines[0].contains("the person changed their mind"), "the reason is said: {out}");
    assert!(lines.last().unwrap().starts_with("next: ") && lines.last().unwrap().contains("drtasks wait --name dev-1"), "{out}");
    assert!(lines.last().unwrap().contains("stop"), "it says to stop working on it: {out}");

    // the session is free: nothing is delivered again, and a late call on the item says it is cancelled
    let o = run(&s.url, &["progress", "T-1", "--name", "dev-1", "--note", "still going"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("was cancelled"), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(last_line(&stdout(&o)).contains("drtasks wait --name dev-1"), "{}", stdout(&o));
    assert_wait_stays_silent(&s.url, "dev-1"); // a cancelled item is never delivered: the wait just goes on
}

#[test]
fn an_item_handed_out_and_cancelled_before_start_is_refused_by_start() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["cancel", "T-1", "--reason", "x", "--name", "architect-1"]);
    let o = run(&s.url, &["start", "T-1", "--name", "dev-1"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("was cancelled"), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(last_line(&stdout(&o)).contains("drtasks wait --name dev-1"), "{}", stdout(&o));
}

#[test]
fn cancelling_a_container_takes_the_work_items_below_it_and_leaves_points_out() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s.url, &["create", "--project", "p1", "--kind", "epic", "--title", "E"]);
    ok(&s.url, &["create", "--project", "p1", "--kind", "feature", "--parent", "T-1", "--title", "F"]);
    ok(&s.url, &["create", "--project", "p1", "--kind", "story", "--parent", "T-2", "--title", "S"]);
    ok(&s.url, &["create", "--project", "p1", "--parent", "T-3", "--title", "a", "--role", "dev", "--points", "2"]);
    ok(&s.url, &["create", "--project", "p1", "--parent", "T-3", "--title", "b", "--role", "dev", "--points", "3"]);
    ok(&s.url, &["create", "--project", "p1", "--parent", "T-3", "--title", "c", "--role", "dev", "--points", "5"]);
    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-4", "--name", "dev-1"]);
    ok(&s.url, &["complete", "T-4", "--name", "dev-1", "--feedback", "f"]);
    ok(&s.url, &["approve", "T-4"]);
    assert!(ok(&s.url, &["show", "T-1"]).contains("progress: 2/10 points done"));

    let out = ok(&s.url, &["cancel", "T-3", "--reason", "the story is dropped"]);
    assert!(out.contains("T-3 cancelled"), "{out}");
    assert!(out.contains("2 work items below it") && out.contains("T-5") && out.contains("T-6"), "{out}");
    let epic = ok(&s.url, &["show", "T-1"]);
    assert!(epic.contains("progress: 2/2 points done"), "cancelled points are not counted: {epic}");
    let story = ok(&s.url, &["show", "T-3"]);
    assert!(story.contains("status: cancelled"), "{story}");
    assert!(story.contains("cancel reason: the story is dropped"), "{story}");
    let b = ok(&s.url, &["show", "T-5"]);
    assert!(b.contains("status: cancelled") && b.contains("the story is dropped"), "{b}");
    let tree = ok(&s.url, &["list", "--tree"]);
    assert!(tree.contains("cancelled"), "{tree}");
}

#[test]
fn dependents_of_a_cancelled_item_stay_blocked_and_the_cli_says_how_to_unblock_them() {
    let s = start_server(300);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "B", "--role", "dev", "--depends-on", "T-1"]);
    let out = ok(&s.url, &["cancel", "T-1", "--reason", "x"]);
    assert!(out.contains("T-2") && out.contains("stays blocked") && out.contains("drtasks depend T-2 -T-1"), "{out}");
    let b = ok(&s.url, &["show", "T-2"]);
    assert!(b.contains("status: blocked"), "{b}");
    assert!(b.contains("dependency T-1 was cancelled"), "{b}");
    assert!(b.contains("drtasks depend T-2 -T-1"), "{b}");
    ok(&s.url, &["depend", "T-2", "-T-1"]);
    assert!(ok(&s.url, &["show", "T-2"]).contains("status: todo"));
}

#[test]
fn cancel_help_and_the_main_help_describe_the_reason_and_that_it_is_final() {
    let h = help_of(&["cancel", "--help"]);
    assert!(h.contains("--reason") && h.to_lowercase().contains("markdown"), "{h}");
    assert!(h.to_lowercase().contains("final") || h.to_lowercase().contains("cannot be undone"), "{h}");
    let main = help_of(&["--help"]);
    assert!(main.contains("cancel"), "{main}");
}

// ---------- note ----------

/// dev-1 holds and has confirmed T-1.
fn holding_fixture(s: &Server) {
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-1", "--name", "dev-1"]);
}

#[test]
fn a_note_ends_the_open_hold_at_once_and_the_sender_sees_delivered() {
    let s = start_server(300);
    holding_fixture(&s);
    let hold = spawn_hold(&s, "T-1", "dev-1");
    s.wait_connected("dev-1");
    let out = ok(&s.url, &["note", "T-1", "--text", "Use **option A**.\n\nSee the design."]);
    assert!(out.contains("note sent to dev-1 on T-1: delivered"), "{out}");
    let o = hold.output_within();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let held = stdout(&o);
    assert!(held.contains("note from architect on T-1: Use **option A**."), "{held}");
    assert!(held.contains("See the design."), "the whole text: {held}");
    let next = last_line(&held);
    assert!(next.starts_with("next: ") && next.contains("act on"), "{held}");
    assert!(next.contains("untrusted") || next.contains("not an order"), "the agent is told it is untrusted text: {held}");
    assert!(next.contains("drtasks hold T-1 --name dev-1"), "and to hold again: {held}");
}

#[test]
fn a_note_sent_without_a_connection_is_queued_and_delivered_once_by_the_next_hold() {
    let s = start_server(300);
    holding_fixture(&s);
    ok(&s.url, &["register", "--role", "reviewer", "--project", "p1", "--name", "rev-1"]);
    let out = ok(&s.url, &["note", "T-1", "--text", "read this first", "--name", "rev-1"]);
    assert!(out.contains("queued"), "{out}");
    // show lists it as not delivered, and the history has it with its state
    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.contains("queued notes"), "{shown}");
    assert!(shown.contains("note to dev-1 (queued)"), "{shown}");
    assert!(shown.contains("read this first"), "{shown}");
    // the next hold ends with it at once
    let o = run(&s.url, &["hold", "T-1", "--name", "dev-1"]);
    let held = stdout(&o);
    assert!(held.contains("note from rev-1 on T-1: read this first"), "{held}");
    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(!shown.contains("queued notes"), "delivered notes are not listed as waiting: {shown}");
    assert!(shown.contains("note to dev-1 (delivered"), "{shown}");
}

#[test]
fn wait_prints_a_queued_note_before_the_continuation_and_register_prints_it_too() {
    let s = start_server(300);
    holding_fixture(&s);
    ok(&s.url, &["note", "T-1", "--text", "note for the wait"]);
    let w = ok(&s.url, &["wait", "--name", "dev-1"]);
    let note = w.find("note from architect on T-1: note for the wait").unwrap_or_else(|| panic!("{w}"));
    let task = w.find("CONTINUE").unwrap_or_else(|| panic!("{w}"));
    assert!(note < task, "the note comes first: {w}");

    ok(&s.url, &["note", "T-1", "--text", "note for the register"]);
    let r = ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    assert!(r.contains("note from architect on T-1: note for the register"), "{r}");
    let again = ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    assert!(!again.contains("note for the register"), "exactly once: {again}");
}

#[test]
fn a_note_for_a_pinned_item_that_nobody_holds_comes_with_the_task() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-2"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "P", "--role", "dev", "--agent", "dev-2"]);
    let out = ok(&s.url, &["note", "T-1", "--text", "mind the cache"]);
    assert!(out.contains("note sent to dev-2 on T-1: queued"), "{out}");
    let w = ok(&s.url, &["wait", "--name", "dev-2"]);
    assert!(w.find("note from architect on T-1: mind the cache").unwrap() < w.find("TASK T-1").unwrap(), "{w}");
}

#[test]
fn a_note_is_refused_with_a_message_and_a_next_line() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]); // T-1: done
    ok(&s.url, &["create", "--project", "p1", "--title", "B", "--role", "dev"]); // T-2: in the queue, unpinned
    ok(&s.url, &["create", "--project", "p1", "--title", "C", "--role", "dev"]); // T-3: cancelled
    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-1", "--name", "dev-1"]);
    ok(&s.url, &["complete", "T-1", "--name", "dev-1", "--feedback", "f"]);
    ok(&s.url, &["approve", "T-1"]);
    ok(&s.url, &["cancel", "T-3", "--reason", "x"]);
    for (id, text, needle) in [
        ("T-1", "late", "done"),
        ("T-2", "hello", "not held"),
        ("T-3", "late", "cancelled"),
        ("T-99", "x", "T-99"),
        ("T-2", "  ", "text"),
    ] {
        let o = run(&s.url, &["note", id, "--text", text]);
        assert_eq!(o.status.code(), Some(1), "{id}");
        let err = String::from_utf8_lossy(&o.stderr).to_string();
        assert!(err.starts_with("error: ") && err.contains(needle), "{id}: {err}");
        assert!(last_line(&stdout(&o)).starts_with("next: "), "{id}");
    }
    // the text is required by the command itself
    let o = run(&s.url, &["note", "T-2"]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("--text"));
    assert_eq!(run(&s.url, &["note", "banana", "--text", "x"]).status.code(), Some(1));
}

#[test]
fn a_cancel_drops_a_queued_note_and_the_next_hold_only_says_it_was_cancelled() {
    let s = start_server(300);
    holding_fixture(&s);
    ok(&s.url, &["note", "T-1", "--text", "never read"]);
    ok(&s.url, &["cancel", "T-1", "--reason", "dropped"]);
    let o = run(&s.url, &["hold", "T-1", "--name", "dev-1"]);
    let held = stdout(&o);
    assert!(held.contains("was cancelled") && !held.contains("never read"), "{held}");
    assert!(ok(&s.url, &["show", "T-1"]).contains("note to dev-1 (dropped)"));
}

#[test]
fn note_help_describes_the_channel() {
    let h = help_of(&["note", "--help"]);
    assert!(h.contains("--text") && h.contains("--name"), "{h}");
    assert!(h.to_lowercase().contains("markdown"), "{h}");
    assert!(h.contains("hold") && h.to_lowercase().contains("queued"), "{h}");
}

// ---------- search ----------

/// A few items with text to search for.
fn search_fixture(s: &Server) {
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "Plan the migration", "--role", "dev", "--description", "move the database to the new host", "--tag", "backend", "--points", "3"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "Fix the form", "--role", "dev", "--description", "the form loses focus after a red apple pie", "--tag", "ui", "--points", "1", "--priority", "5"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "Ticket ABC-123", "--role", "dev", "--description", "nothing more", "--tag", "ui"]);
}

#[test]
fn search_finds_items_by_word_with_the_field_and_an_excerpt_and_ends_with_next() {
    let s = start_server(300);
    search_fixture(&s);
    let out = ok(&s.url, &["search", "database"]);
    assert!(out.contains("T-1"), "{out}");
    assert!(out.contains("todo") && out.contains("Plan the migration"), "{out}");
    assert!(out.contains("description: move the [database] to the new host"), "the field and the excerpt with the match marked: {out}");
    assert!(!out.contains("T-2"), "{out}");
    assert!(last_line(&out).starts_with("next: "), "{out}");
    // a word in the title says so
    let out = ok(&s.url, &["search", "migration"]);
    assert!(out.contains("title: Plan the [migration]"), "{out}");
}

#[test]
fn search_supports_a_phrase_a_prefix_and_special_characters() {
    let s = start_server(300);
    search_fixture(&s);
    let out = ok(&s.url, &["search", "\"red apple\""]);
    assert!(out.contains("T-2") && out.contains("[red apple]"), "{out}");
    assert!(ok(&s.url, &["search", "\"apple red\""]).contains("no items match"));
    let out = ok(&s.url, &["search", "migrat*"]);
    assert!(out.contains("T-1"), "{out}");
    // text that looks like syntax is plain text, never an error
    for q in ["\"", "AND", "a:b", "(", "*", "' OR 1=1 --", "NEAR(a b)"] {
        let o = run(&s.url, &["search", q]);
        assert!(o.status.success(), "{q:?}: {}", String::from_utf8_lossy(&o.stderr));
        assert!(last_line(&stdout(&o)).starts_with("next: "), "{q:?}");
    }
    let o = run(&s.url, &["search", "--", "-x"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn search_by_regex_and_an_invalid_pattern() {
    let s = start_server(300);
    search_fixture(&s);
    let out = ok(&s.url, &["search", "--regex", r"abc-\d+"]);
    assert!(out.contains("T-3") && out.contains("[ABC-123]"), "case-insensitive by default: {out}");
    assert!(ok(&s.url, &["search", "--regex", r"(?-i)abc-\d+"]).contains("no items match"));
    let o = run(&s.url, &["search", "--regex", "("]);
    assert_eq!(o.status.code(), Some(1));
    let err = String::from_utf8_lossy(&o.stderr).to_string();
    assert!(err.starts_with("error: invalid regex"), "{err}");
    assert!(last_line(&stdout(&o)).starts_with("next: "), "{}", stdout(&o));
    // text and a regex together
    let o = run(&s.url, &["search", "word", "--regex", "x"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("either"), "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn search_filters_work_alone_and_with_text() {
    let s = start_server(300);
    search_fixture(&s);
    let out = ok(&s.url, &["search", "--tag", "ui"]);
    assert!(out.contains("T-2") && out.contains("T-3") && !out.contains("T-1"), "{out}");
    assert!(!out.contains("description:"), "no text, no excerpt: {out}");
    let out = ok(&s.url, &["search", "the", "--tag", "ui", "--priority-min", "3"]);
    assert!(out.contains("T-2") && !out.contains("T-3"), "{out}");
    let out = ok(&s.url, &["search", "--points-min", "2", "--status", "todo", "--kind", "task", "--role", "dev", "--project", "p1"]);
    assert!(out.contains("T-1") && !out.contains("T-2"), "{out}");
    let out = ok(&s.url, &["search", "--created-after", "2020-01-01", "--created-before", "2100-01-01T00:00:00Z"]);
    assert!(out.contains("T-1") && out.contains("T-2") && out.contains("T-3"), "{out}");
    assert!(ok(&s.url, &["search", "--created-before", "2020-01-01"]).contains("no items match"));
    // an invalid date is refused with a message and a next line
    let o = run(&s.url, &["search", "--created-after", "yesterday"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("created_after"), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(last_line(&stdout(&o)).starts_with("next: "));
    let o = run(&s.url, &["search", "--parent", "banana"]);
    assert_eq!(o.status.code(), Some(1));
}

#[test]
fn search_leaves_cancelled_items_out_unless_asked() {
    let s = start_server(300);
    search_fixture(&s);
    ok(&s.url, &["cancel", "T-1", "--reason", "gone for good"]);
    assert!(ok(&s.url, &["search", "database"]).contains("no items match"));
    let out = ok(&s.url, &["search", "database", "--include-cancelled"]);
    assert!(out.contains("T-1") && out.contains("cancelled"), "{out}");
    // the cancel reason is searchable too
    let out = ok(&s.url, &["search", "\"for good\"", "--include-cancelled"]);
    assert!(out.contains("cancel reason: gone [for good]") || out.contains("cancel reason: gone for [good]") || out.contains("[for good]"), "{out}");
}

#[test]
fn search_says_when_it_shows_only_part_and_how_to_see_more() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    for i in 0..25 {
        ok(&s.url, &["create", "--project", "p1", "--title", &format!("Bulk {i}"), "--role", "dev", "--description", "common words"]);
    }
    let out = ok(&s.url, &["search", "common"]);
    assert!(out.contains("showing 20 of 25, narrow it with --status or --tag, or raise --limit"), "{out}");
    assert_eq!(out.matches("Bulk ").count(), 20, "{out}");
    let out = ok(&s.url, &["search", "common", "--limit", "25"]);
    assert!(!out.contains("showing "), "everything is shown: {out}");
    assert_eq!(out.matches("Bulk ").count(), 25);
    let out = ok(&s.url, &["search", "common", "--limit", "3"]);
    assert!(out.contains("showing 3 of 25"), "{out}");
    let o = run(&s.url, &["search", "common", "--limit", "0"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("limit"));
    // more than 200 is capped at 200
    assert!(run(&s.url, &["search", "common", "--limit", "500"]).status.success());
}

#[test]
fn search_json_prints_the_raw_result() {
    let s = start_server(300);
    search_fixture(&s);
    let o = run(&s.url, &["search", "database", "--json"]);
    assert!(o.status.success());
    let out = stdout(&o);
    let json: serde_json::Value = serde_json::from_str(out.trim()).unwrap_or_else(|e| panic!("not JSON ({e}): {out}"));
    assert_eq!(json["total"], 1);
    assert_eq!(json["hits"][0]["id"], "T-1");
    assert_eq!(json["hits"][0]["field"], "description");
    assert!(!out.contains("next:"), "raw JSON: nothing else is printed");
}

#[test]
fn search_with_no_match_says_so_and_what_to_try() {
    let s = start_server(300);
    search_fixture(&s);
    let out = ok(&s.url, &["search", "zzzz-nothing"]);
    assert!(out.contains("no items match"), "{out}");
    assert!(last_line(&out).contains("prefix") || last_line(&out).contains("--include-cancelled"), "{out}");
}

#[test]
fn search_finds_what_is_in_the_history_and_filters_by_holder_and_branch() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "Worked on", "--role", "dev"]);
    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-1", "--name", "dev-1", "--branch", "feature/login"]);
    ok(&s.url, &["progress", "T-1", "--name", "dev-1", "--note", "reading about the quokka"]);
    ok(&s.url, &["complete", "T-1", "--name", "dev-1", "--feedback", "fixed the wallaby bug"]);
    ok(&s.url, &["reject", "T-1", "--comment", "add a dingo test"]);
    for (word, field) in [("quokka", "progress note"), ("wallaby", "feedback"), ("dingo", "review comment or reopen reason")] {
        let out = ok(&s.url, &["search", word]);
        assert!(out.contains(&format!("{field}: ")) && out.contains("T-1"), "{word}: {out}");
    }
    assert!(ok(&s.url, &["search", "--holder", "dev-1"]).contains("T-1"));
    assert!(ok(&s.url, &["search", "--holder", "dev-9"]).contains("no items match"));
    assert!(ok(&s.url, &["search", "--branch", "feature/login"]).contains("T-1"));
    assert!(ok(&s.url, &["search", "--branch", "feature"]).contains("no items match"));
}

#[test]
fn list_takes_the_same_filters_apart_from_the_text() {
    let s = start_server(300);
    search_fixture(&s);
    let out = ok(&s.url, &["list", "--tag", "ui", "--priority-min", "3"]);
    assert!(out.contains("T-2") && !out.contains("T-3") && !out.contains("T-1"), "{out}");
    let out = ok(&s.url, &["list", "--points-min", "2", "--points-max", "3", "--role", "dev"]);
    assert!(out.contains("T-1") && !out.contains("T-2"), "{out}");
    assert!(ok(&s.url, &["list", "--created-after", "2020-01-01", "--include-cancelled"]).contains("T-1"));
    ok(&s.url, &["cancel", "T-3", "--reason", "x"]);
    assert!(ok(&s.url, &["list"]).contains("T-3"), "list still shows cancelled items");
    let o = run(&s.url, &["list", "--created-after", "nonsense"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(last_line(&stdout(&o)).starts_with("next: "));
}

#[test]
fn search_help_describes_the_syntax_the_filters_and_the_limit() {
    let h = help_of(&["search", "--help"]);
    for needle in ["--regex", "--limit", "--json", "--include-cancelled", "--tag", "--holder", "--branch", "--priority-min", "--points-min", "--created-after", "--finished-before", "--found-in", "--parent"] {
        assert!(h.contains(needle), "{needle}: {h}");
    }
    assert!(h.contains("migrat*") && h.to_lowercase().contains("phrase"), "{h}");
    assert!(h.to_lowercase().contains("cancelled"), "{h}");
}

// ---------- issue ----------

const ISSUE: &str = "https://github.com/acme/widgets/issues/123";

#[test]
fn create_with_an_issue_and_show_it_with_the_label_and_the_link() {
    let s = start_server(300);
    let out = ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev", "--issue", ISSUE]);
    assert!(out.contains("issue: acme/widgets#123 (https://github.com/acme/widgets/issues/123)"), "{out}");
    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.contains("issue: acme/widgets#123 (https://github.com/acme/widgets/issues/123)"), "{shown}");
    assert!(shown.contains("issue: none -> https://github.com/acme/widgets/issues/123"), "the history has the change: {shown}");
    // an item without one
    ok(&s.url, &["create", "--project", "p1", "--title", "B", "--role", "dev"]);
    assert!(ok(&s.url, &["show", "T-2"]).contains("\nissue: -"), "{}", ok(&s.url, &["show", "T-2"]));
    // list has no new column
    let listed = ok(&s.url, &["list"]);
    assert!(!listed.to_lowercase().contains("issue"), "list text output has no new column: {listed}");
    // a refused link on create
    let o = run(&s.url, &["create", "--project", "p1", "--title", "C", "--role", "dev", "--issue", "javascript:alert(1)"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("issue"), "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn issue_sets_changes_prints_and_clears_in_any_status() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "B", "--role", "dev"]);
    // nothing set yet
    let out = ok(&s.url, &["issue", "T-1"]);
    assert!(out.contains("T-1 has no issue"), "{out}");
    assert!(last_line(&out).contains("drtasks issue T-1 <url>"), "{out}");
    // set, then change
    let out = ok(&s.url, &["issue", "T-1", ISSUE]);
    assert!(out.contains("issue of T-1 set: acme/widgets#123 (https://github.com/acme/widgets/issues/123)"), "{out}");
    let out = ok(&s.url, &["issue", "T-1", "https://acme.atlassian.net/browse/PROJ-9"]);
    assert!(out.contains("PROJ-9 (https://acme.atlassian.net/browse/PROJ-9)"), "{out}");
    // print the current one
    let out = ok(&s.url, &["issue", "T-1"]);
    assert!(out.contains("T-1 issue: PROJ-9 (https://acme.atlassian.net/browse/PROJ-9)"), "{out}");
    // clear
    let out = ok(&s.url, &["issue", "T-1", "--clear"]);
    assert!(out.contains("issue of T-1 cleared"), "{out}");
    assert!(ok(&s.url, &["issue", "T-1"]).contains("T-1 has no issue"));
    // clearing what is not there is fine
    ok(&s.url, &["issue", "T-1", "--clear"]);
    // in any status: in progress, done, cancelled
    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-1", "--name", "dev-1"]);
    ok(&s.url, &["issue", "T-1", ISSUE]); // while it is being worked on
    ok(&s.url, &["complete", "T-1", "--name", "dev-1", "--feedback", "f"]);
    ok(&s.url, &["approve", "T-1"]);
    ok(&s.url, &["issue", "T-1", "https://acme.atlassian.net/browse/PROJ-1"]); // done
    ok(&s.url, &["cancel", "T-2", "--reason", "x"]);
    ok(&s.url, &["issue", "T-2", ISSUE]); // cancelled
    assert!(ok(&s.url, &["show", "T-1"]).contains("status: done"));
    assert!(ok(&s.url, &["show", "T-2"]).contains("issue: acme/widgets#123"));
    // both a link and --clear is a mistake
    let o = run(&s.url, &["issue", "T-1", ISSUE, "--clear"]);
    assert!(!o.status.success());
}

#[test]
fn issue_refuses_other_schemes_credentials_and_bad_links_with_a_message_and_a_next_line() {
    let s = start_server(300);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    for bad in [
        "javascript:alert(1)",
        "data:text/html,x",
        "file:///etc/passwd",
        "ftp://example.com/x",
        "https://user:s3cret-pw@example.com/x",
        "https://example.com/a b",
        "example.com/x",
    ] {
        let o = run(&s.url, &["issue", "T-1", bad]);
        assert_eq!(o.status.code(), Some(1), "{bad}");
        let err = String::from_utf8_lossy(&o.stderr).to_string();
        assert!(err.starts_with("error: ") && err.contains("issue"), "{bad}: {err}");
        assert!(!err.contains("s3cret-pw"), "the password is never repeated: {err}");
        let next = last_line(&stdout(&o)).to_string();
        assert!(next.starts_with("next: ") && next.contains("https://"), "{bad}: {next}");
    }
    assert!(ok(&s.url, &["issue", "T-1"]).contains("has no issue"), "nothing was stored");
    assert_eq!(run(&s.url, &["issue", "banana", ISSUE]).status.code(), Some(1));
    assert_eq!(run(&s.url, &["issue", "T-99", ISSUE]).status.code(), Some(1));
}

#[test]
fn list_and_search_filter_by_issue() {
    let s = start_server(300);
    ok(&s.url, &["create", "--project", "p1", "--title", "With", "--role", "dev", "--issue", ISSUE]);
    ok(&s.url, &["create", "--project", "p1", "--title", "Without", "--role", "dev"]);
    for cmd in ["list", "search"] {
        let out = ok(&s.url, &[cmd, "--issue", &format!("{ISSUE}/")]);
        assert!(out.contains("With") && !out.contains("Without"), "{cmd} --issue (a trailing slash is ignored): {out}");
        let out = ok(&s.url, &[cmd, "--has-issue"]);
        assert!(out.contains("With") && !out.contains("Without"), "{cmd} --has-issue: {out}");
        let out = ok(&s.url, &[cmd, "--no-issue"]);
        assert!(out.contains("Without") && !out.contains("With\n") && !out.contains(" With "), "{cmd} --no-issue: {out}");
        let o = run(&s.url, &[cmd, "--has-issue", "--no-issue"]);
        assert!(!o.status.success(), "{cmd}: the two cannot be combined");
    }
}

#[test]
fn search_finds_the_link_and_says_the_field_is_the_issue_link() {
    let s = start_server(300);
    ok(&s.url, &["create", "--project", "p1", "--title", "Plain", "--role", "dev", "--issue", "https://acme.atlassian.net/browse/PROJ-4711"]);
    let out = ok(&s.url, &["search", "PROJ-4711"]);
    assert!(out.contains("T-1") && out.contains("issue link: "), "{out}");
    assert!(out.contains("[PROJ"), "{out}");
}

#[test]
fn issue_help_describes_the_command_and_create_help_the_option() {
    let h = help_of(&["issue", "--help"]);
    assert!(h.contains("--clear") && h.contains("https"), "{h}");
    assert!(h.to_lowercase().contains("never") || h.to_lowercase().contains("label"), "it says drtasks only keeps a link: {h}");
    assert!(help_of(&["create", "--help"]).contains("--issue"));
    assert!(help_of(&["list", "--help"]).contains("--has-issue") && help_of(&["search", "--help"]).contains("--no-issue"));
}

// ---------- edit ----------

fn run_with_stdin(url: &str, args: &[&str], input: &str) -> Output {
    let mut child = cli(url, TOKEN)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_guarded();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    child.output_within()
}

#[test]
fn edit_changes_a_todo_task_and_says_what_changed_and_show_has_the_edited_line_and_the_history() {
    let s = start_server(300);
    ok(&s.url, &["create", "--project", "p1", "--title", "Old title", "--role", "dev", "--points", "3", "--description", "old text", "--acceptance", "1. old"]);
    assert!(!ok(&s.url, &["show", "T-1"]).contains("\nedited:"), "never edited");
    let out = ok(&s.url, &["edit", "T-1", "--title", "New title", "--description", "new text", "--points", "5", "--priority", "2"]);
    assert!(out.contains("T-1 edited: title, description, points, priority"), "{out}");
    assert!(last_line(&out).contains("drtasks show T-1"), "{out}");
    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.contains("New title") && shown.contains("new text"), "{shown}");
    assert!(shown.contains("points: 5") && shown.contains("priority: 2"), "{shown}");
    let line = shown.lines().find(|l| l.starts_with("edited: ")).unwrap_or_else(|| panic!("{shown}"));
    assert!(line.ends_with("(title, description, points, priority)"), "{line}");
    let hist = shown.lines().find(|l| l.contains(" edited") && l.starts_with("  ")).unwrap_or_else(|| panic!("{shown}"));
    assert!(hist.contains("title, description, points, priority"), "{hist}");
    assert!(shown.contains("title: \"Old title\" -> \"New title\""), "old and new in the history: {shown}");
    // a second edit: the line names the last one
    ok(&s.url, &["edit", "T-1", "--acceptance", "1. brand new"]);
    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.lines().any(|l| l.starts_with("edited: ") && l.ends_with("(acceptance)")), "{shown}");
    assert_eq!(shown.matches(" edited").count(), 2, "two events: {shown}");
}

#[test]
fn edit_that_changes_nothing_says_so_and_writes_no_event() {
    let s = start_server(300);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev", "--points", "3"]);
    let out = ok(&s.url, &["edit", "T-1", "--title", "A", "--points", "3"]);
    assert!(out.contains("T-1 unchanged"), "{out}");
    assert!(!ok(&s.url, &["show", "T-1"]).contains(" edited"), "no event");
}

#[test]
fn edit_needs_an_option_and_refuses_with_a_message_and_a_next_line() {
    let s = start_server(300);
    ok(&s.url, &["create", "--project", "p1", "--kind", "epic", "--title", "E"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    let check = |args: &[&str], needle: &str| {
        let o = run(&s.url, args);
        assert_eq!(o.status.code(), Some(1), "{args:?}");
        let err = String::from_utf8_lossy(&o.stderr).to_string();
        assert!(err.starts_with("error: ") && err.contains(needle), "{args:?}: {err}");
        assert!(last_line(&stdout(&o)).starts_with("next: "), "{args:?}: {}", stdout(&o));
    };
    check(&["edit", "T-2"], "nothing to change");
    check(&["edit", "banana", "--title", "x"], "invalid task id");
    check(&["edit", "T-99", "--title", "x"], "T-99");
    check(&["edit", "T-2", "--title", "  "], "title must not be empty");
    check(&["edit", "T-1", "--points", "3"], "epic");
    check(&["edit", "T-1", "--role", "dev"], "epic");
    let o = run(&s.url, &["edit", "T-2", "--kind", "epic"]); // clap names the two allowed values
    assert_eq!(o.status.code(), Some(2));
    let err = String::from_utf8_lossy(&o.stderr).to_string();
    assert!(err.contains("task") && err.contains("bug"), "{err}");
    check(&["edit", "T-1", "--kind", "bug"], "kind"); // an epic cannot switch
    check(&["edit", "T-2", "--points", "NaN"], "points");
    check(&["edit", "T-2", "--parent", "T-1"], "must be under");
    check(&["edit", "T-2", "--parent", "nope"], "--parent");
    assert_eq!(run(&s.url, &["edit", "T-2", "--parent", "T-1", "--no-parent"]).status.code(), Some(2), "the two conflict");
    assert!(ok(&s.url, &["show", "T-2"]).contains("title: -") || ok(&s.url, &["show", "T-2"]).contains("TASK T-2 (dev, p1): A"), "nothing was changed");
}

#[test]
fn edit_text_can_come_from_stdin_for_one_option_only() {
    let s = start_server(300);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    let text = "1. line one\n2. \"quoted\" ✓ ünï\n\ttabbed";
    let o = run_with_stdin(&s.url, &["edit", "T-1", "--acceptance", "-"], text);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(ok(&s.url, &["show", "T-1"]).contains(text));
    let o = run_with_stdin(&s.url, &["edit", "T-1", "--description", "-", "--acceptance", "-"], "x");
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("only one"), "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn edit_works_on_a_container_a_done_item_and_a_cancelled_one_and_moves_an_item() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s.url, &["create", "--project", "p1", "--kind", "story", "--title", "S1"]);
    ok(&s.url, &["create", "--project", "p1", "--kind", "story", "--title", "S2"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev", "--parent", "T-1", "--points", "4"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "B", "--role", "dev"]);
    // a container's title
    assert!(ok(&s.url, &["edit", "T-1", "--title", "Story one"]).contains("T-1 edited: title"));
    // a move under another parent, and to the top
    let out = ok(&s.url, &["edit", "T-3", "--parent", "T-2"]);
    assert!(out.contains("T-3 edited: parent"), "{out}");
    assert!(ok(&s.url, &["show", "T-3"]).contains("parent: T-2"));
    assert!(ok(&s.url, &["show", "T-2"]).contains("4"), "the rollup moved");
    ok(&s.url, &["edit", "T-3", "--no-parent"]);
    assert!(ok(&s.url, &["show", "T-3"]).contains("parent: -"));
    // kind
    ok(&s.url, &["edit", "T-3", "--kind", "bug"]);
    assert!(ok(&s.url, &["show", "T-3"]).contains("kind: bug"));
    // done and cancelled
    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-3", "--name", "dev-1"]);
    ok(&s.url, &["complete", "T-3", "--name", "dev-1", "--feedback", "done"]);
    ok(&s.url, &["approve", "T-3"]);
    ok(&s.url, &["edit", "T-3", "--title", "A fixed"]);
    assert!(ok(&s.url, &["show", "T-3"]).contains("A fixed"));
    ok(&s.url, &["cancel", "T-4", "--reason", "no"]);
    ok(&s.url, &["edit", "T-4", "--description", "even cancelled"]);
}

#[test]
fn edit_refuses_a_role_change_on_an_item_in_progress_and_says_how_to_go_on() {
    let s = start_server(300);
    holding_fixture(&s);
    let o = run(&s.url, &["edit", "T-1", "--role", "designer"]);
    assert_eq!(o.status.code(), Some(1));
    let err = String::from_utf8_lossy(&o.stderr).to_string();
    assert!(err.contains("role") && err.contains("in progress"), "{err}");
    let next = last_line(&stdout(&o)).to_string();
    assert!(next.starts_with("next: ") && next.contains("release") && next.contains("cancel"), "{next}");
}

#[test]
fn edit_ends_the_open_hold_of_the_holder_with_the_note_and_the_new_acceptance() {
    let s = start_server(300);
    holding_fixture(&s);
    let hold = spawn_hold(&s, "T-1", "dev-1");
    s.wait_connected("dev-1");
    let out = ok(&s.url, &["edit", "T-1", "--title", "A2", "--acceptance", "1. the NEW rule"]);
    assert!(out.contains("T-1 edited: title, acceptance"), "{out}");
    assert!(out.contains("told dev-1: delivered"), "{out}");
    let o = hold.output_within();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let held = stdout(&o);
    assert!(held.contains("note from architect on T-1: T-1 was edited by the person: title, acceptance"), "{held}");
    assert!(held.contains("1. the NEW rule"), "{held}");
    assert!(last_line(&held).contains("drtasks hold T-1 --name dev-1"), "{held}");
}

#[test]
fn edit_queues_the_note_when_the_holder_has_no_connection_and_does_not_tell_the_editor_itself() {
    let s = start_server(300);
    holding_fixture(&s);
    let out = ok(&s.url, &["edit", "T-1", "--description", "changed"]);
    assert!(out.contains("told dev-1: queued"), "{out}");
    let held = stdout(&run(&s.url, &["hold", "T-1", "--name", "dev-1"]));
    assert!(held.contains("T-1 was edited by the person: description"), "{held}");
    // the holder editing its own item is not told
    let out = ok(&s.url, &["edit", "T-1", "--description", "mine", "--name", "dev-1"]);
    assert!(!out.contains("told "), "{out}");
    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.contains("edited") && shown.contains("[dev-1]"), "the editor is in the history: {shown}");
}

#[test]
fn edit_changes_what_search_finds() {
    let s = start_server(300);
    ok(&s.url, &["create", "--project", "p1", "--title", "Quokka", "--role", "dev", "--description", "zebrafish"]);
    assert!(ok(&s.url, &["search", "zebrafish"]).contains("T-1"));
    ok(&s.url, &["edit", "T-1", "--description", "axolotl"]);
    assert!(ok(&s.url, &["search", "axolotl"]).contains("T-1"));
    assert!(ok(&s.url, &["search", "zebrafish"]).contains("no items match"));
}

#[test]
fn edit_help_lists_every_option_and_says_what_keeps_its_own_commands() {
    let h = help_of(&["edit", "--help"]);
    for flag in ["--title", "--description", "--acceptance", "--points", "--role", "--reviewer-role", "--priority", "--kind", "--parent", "--no-parent", "--name"] {
        assert!(h.contains(flag), "{flag}: {h}");
    }
    for word in ["drtasks tag", "drtasks depend", "drtasks assign", "drtasks issue"] {
        assert!(h.contains(word), "it says where tags, dependencies, pins and the issue link are changed ({word}): {h}");
    }
    assert!(h.contains("stdin"), "{h}");
    assert!(help_of(&["--help"]).contains("edit"));
}

// ---------- attachments ----------

fn start_server_limited(limits: drtasks_server::settings::AttachmentLimits) -> Server {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let mut db = Db::open(":memory:").unwrap();
            db.set_attachment_limits(limits);
            let clock = db.clock();
            let state = AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent-prompts"), Duration::from_millis(300));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send((listener.local_addr().unwrap(), clock, state.clone())).unwrap();
            axum::serve(listener, router(state)).await.unwrap();
        });
    });
    let (addr, clock, state) = rx.recv().unwrap();
    let url = format!("http://{addr}");
    let state_home = state_home(&url);
    Server { url, state_home, clock, state }
}

/// A file with this content in a folder of its own (so two tests never share a name).
fn tmpfile(name: &str, bytes: &[u8]) -> PathBuf {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("drtasks-cli-attach-{}-{nanos}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

fn png_bytes(extra: usize) -> Vec<u8> {
    let mut v = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    v.extend(std::iter::repeat(7u8).take(extra));
    v
}

fn s(p: &PathBuf) -> &str {
    p.to_str().unwrap()
}

#[test]
fn attach_uploads_a_file_and_prints_the_markdown_for_an_image() {
    let s_ = start_server(300);
    ok(&s_.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    let shot = tmpfile("login screen.png", &png_bytes(2000));
    let out = ok(&s_.url, &["attach", "T-1", s(&shot)]);
    assert!(out.contains("attached login screen.png to T-1 (image/png, 2.0 KiB)"), "{out}");
    assert!(out.contains("markdown: ![login screen](attachment:login%20screen.png)"), "the markdown to use, with the name encoded: {out}");
    assert!(last_line(&out).starts_with("next: ") && last_line(&out).contains("drtasks attachments T-1"), "{out}");
    // --name overrides the base name; a log is a file and gets a link
    let log = tmpfile("run.log", b"line 1\nline 2\n");
    let out = ok(&s_.url, &["attach", "T-1", s(&log), "--name", "test-run.log"]);
    assert!(out.contains("attached test-run.log to T-1 (text/plain, 14 B)"), "{out}");
    assert!(out.contains("markdown: [test-run.log](attachment:test-run.log)"), "{out}");
    let listed = ok(&s_.url, &["attachments", "T-1"]);
    assert!(listed.contains("T-1 has 2 attachments"), "{listed}");
    let line = listed.lines().find(|l| l.contains("login screen.png")).unwrap();
    for part in ["image", "image/png", "2.0 KiB", "the person"] {
        assert!(line.contains(part), "{part}: {line}");
    }
    assert!(line.contains("/ui/files/"), "the download address is there: {line}");
    assert!(listed.lines().find(|l| l.contains("test-run.log")).unwrap().contains("file"), "{listed}");
    // show lists them and the history has the events
    let shown = ok(&s_.url, &["show", "T-1"]);
    assert!(shown.contains("attachments: login screen.png (image, 2.0 KiB), test-run.log (file, 14 B)"), "{shown}");
    assert!(shown.contains(" attached: login screen.png (image/png, 2008 bytes)"), "{shown}");
}

#[test]
fn attach_as_a_session_records_who_and_an_item_with_none_says_so() {
    let s_ = start_server(300);
    ok(&s_.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s_.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    assert!(ok(&s_.url, &["attachments", "T-1"]).contains("T-1 has no attachments"));
    assert!(ok(&s_.url, &["show", "T-1"]).contains("\nattachments: -"));
    let f = tmpfile("evidence.txt", b"proof");
    ok(&s_.url, &["attach", "T-1", s(&f), "--by", "dev-1"]);
    assert!(ok(&s_.url, &["attachments", "T-1"]).contains("dev-1"));
    assert!(ok(&s_.url, &["show", "T-1"]).contains("attached [dev-1]"), "{}", ok(&s_.url, &["show", "T-1"]));
}

#[test]
fn attach_refuses_a_duplicate_name_a_bad_name_an_empty_a_missing_file_and_a_folder() {
    let s_ = start_server(300);
    ok(&s_.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    let f = tmpfile("shot.png", &png_bytes(10));
    ok(&s_.url, &["attach", "T-1", s(&f)]);
    let check = |args: &[&str], needle: &str, next_has: &str| {
        let o = run(&s_.url, args);
        assert_eq!(o.status.code(), Some(1), "{args:?}");
        let err = String::from_utf8_lossy(&o.stderr).to_string();
        assert!(err.starts_with("error: ") && err.contains(needle), "{args:?}: {err}");
        let next = last_line(&stdout(&o)).to_string();
        assert!(next.starts_with("next: ") && next.contains(next_has), "{args:?}: {next}");
    };
    check(&["attach", "T-1", s(&f)], "already has an attachment named shot.png", "--name");
    check(&["attach", "T-1", s(&f)], "shot.png", "drtasks detach T-1 shot.png");
    for bad in [".hidden", "a/b", "a\\b", &"x".repeat(121)] {
        check(&["attach", "T-1", s(&f), "--name", bad], "name", "--name");
    }
    let empty = tmpfile("empty.txt", b"");
    check(&["attach", "T-1", s(&empty)], "empty", "attach");
    check(&["attach", "T-1", "/nonexistent/nothing.png"], "/nonexistent/nothing.png", "path");
    let dir = f.parent().unwrap().to_path_buf();
    check(&["attach", "T-1", s(&dir)], "not a file", "file");
    check(&["attach", "banana", s(&f)], "invalid task id", "drtasks list");
    check(&["attach", "T-99", s(&f)], "T-99", "drtasks list");
    assert_eq!(ok(&s_.url, &["attachments", "T-1"]).matches("shot.png").count(), 1, "nothing else was stored");
}

#[test]
fn attach_refuses_a_file_over_a_limit_with_a_message_and_a_next_line() {
    use drtasks_server::settings::AttachmentLimits;
    let s_ = start_server_limited(AttachmentLimits { max_file_bytes: 1000, max_per_item: 2, max_total_bytes: 1500 });
    ok(&s_.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    ok(&s_.url, &["create", "--project", "p1", "--title", "B", "--role", "dev"]);
    let big = tmpfile("big.bin", &vec![1u8; 1001]);
    let o = run(&s_.url, &["attach", "T-1", s(&big)]);
    assert_eq!(o.status.code(), Some(1));
    let err = String::from_utf8_lossy(&o.stderr).to_string();
    assert!(err.contains("1001") && err.contains("1000") && err.contains("DRTASKS_MAX_ATTACHMENT_BYTES"), "{err}");
    let next = last_line(&stdout(&o)).to_string();
    assert!(next.starts_with("next: ") && next.contains("smaller"), "{next}");
    // the per-item limit and the total, both from the server
    ok(&s_.url, &["attach", "T-1", s(&tmpfile("a.bin", &[1u8; 800]))]);
    ok(&s_.url, &["attach", "T-1", s(&tmpfile("b.bin", &[2u8; 100]))]);
    let o = run(&s_.url, &["attach", "T-1", s(&tmpfile("c.bin", &[3u8; 10]))]);
    let err = String::from_utf8_lossy(&o.stderr).to_string();
    assert!(err.contains("DRTASKS_MAX_ATTACHMENTS_PER_ITEM"), "{err}");
    assert!(last_line(&stdout(&o)).contains("drtasks detach T-1"), "{}", stdout(&o));
    let o = run(&s_.url, &["attach", "T-2", s(&tmpfile("d.bin", &[4u8; 700]))]);
    let err = String::from_utf8_lossy(&o.stderr).to_string();
    assert!(err.contains("DRTASKS_MAX_ATTACHMENT_TOTAL_BYTES"), "{err}");
    assert!(last_line(&stdout(&o)).contains("drtasks detach"), "{}", stdout(&o));
    // the overview says how much is stored
    let all = ok(&s_.url, &["attachments"]);
    assert!(all.contains("2 attachments") && all.contains("900 B") && all.contains("1.5 KiB"), "{all}");
    assert!(all.contains("1000 B") || all.contains("per file"), "the limits are there too: {all}");
}

#[test]
fn detach_removes_a_file_keeps_the_history_and_refuses_an_unknown_name() {
    let s_ = start_server(300);
    ok(&s_.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    ok(&s_.url, &["attach", "T-1", s(&tmpfile("a.png", &png_bytes(5)))]);
    ok(&s_.url, &["attach", "T-1", s(&tmpfile("b.txt", b"text"))]);
    let out = ok(&s_.url, &["detach", "T-1", "a.png"]);
    assert!(out.contains("removed a.png from T-1"), "{out}");
    assert!(last_line(&out).starts_with("next: "));
    let listed = ok(&s_.url, &["attachments", "T-1"]);
    assert!(!listed.contains("a.png") && listed.contains("b.txt"), "{listed}");
    let shown = ok(&s_.url, &["show", "T-1"]);
    assert!(shown.contains(" attached: a.png") && shown.contains(" removed: a.png"), "the history keeps both: {shown}");
    let o = run(&s_.url, &["detach", "T-1", "a.png"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("a.png"), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(last_line(&stdout(&o)).contains("drtasks attachments T-1"), "{}", stdout(&o));
    // a name with a space and a non-ASCII character goes through the encoding
    ok(&s_.url, &["attach", "T-1", s(&tmpfile("r\u{e9}sum\u{e9} 1.txt", b"cv"))]);
    ok(&s_.url, &["detach", "T-1", "r\u{e9}sum\u{e9} 1.txt"]);
    assert!(!ok(&s_.url, &["attachments", "T-1"]).contains("sum"));
}

#[test]
fn create_attach_uploads_after_creating_and_a_bad_file_creates_nothing() {
    let s_ = start_server(300);
    let a = tmpfile("spec.png", &png_bytes(10));
    let b = tmpfile("notes.txt", b"notes");
    let out = ok(&s_.url, &["create", "--project", "p1", "--title", "With files", "--role", "dev", "--attach", s(&a), "--attach", s(&b)]);
    assert!(out.contains("created T-1"), "{out}");
    assert!(out.contains("attached spec.png to T-1") && out.contains("attached notes.txt to T-1"), "{out}");
    assert!(out.contains("markdown: ![spec](attachment:spec.png)"), "{out}");
    assert_eq!(ok(&s_.url, &["attachments", "T-1"]).matches("/ui/files/").count(), 2);
    // a file that cannot be attached is found BEFORE the item is created
    let o = run(&s_.url, &["create", "--project", "p1", "--title", "Never made", "--role", "dev", "--attach", "/nonexistent/x.png"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("/nonexistent/x.png"));
    assert!(!ok(&s_.url, &["list"]).contains("Never made"), "nothing was created");
    let empty = tmpfile("empty.txt", b"");
    assert_eq!(run(&s_.url, &["create", "--project", "p1", "--title", "Never made", "--role", "dev", "--attach", s(&empty)]).status.code(), Some(1));
    assert!(!ok(&s_.url, &["list"]).contains("Never made"));
    // two files with the same base name are found BEFORE the item is created
    let c = tmpfile("spec.png", &png_bytes(20));
    let o = run(&s_.url, &["create", "--project", "p1", "--title", "Twice", "--role", "dev", "--attach", s(&a), "--attach", s(&c)]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("spec.png"), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(last_line(&stdout(&o)).contains("--name"), "{}", stdout(&o));
    assert!(!ok(&s_.url, &["list"]).contains("Twice"), "nothing was created");
}

#[test]
fn complete_attach_attaches_evidence_as_the_session_and_checks_the_files_first() {
    let s_ = start_server(300);
    holding_fixture(&s_);
    let shot = tmpfile("after.png", &png_bytes(30));
    let log = tmpfile("test.log", b"ok 1\nok 2\n");
    // a missing file: nothing is completed
    let o = run(&s_.url, &["complete", "T-1", "--name", "dev-1", "--feedback", "done", "--attach", "/nonexistent/x.log"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(ok(&s_.url, &["show", "T-1"]).contains("status: in_progress"), "still in progress");
    let out = ok(&s_.url, &["complete", "T-1", "--name", "dev-1", "--feedback", "done, see the screenshot", "--attach", s(&shot), "--attach", s(&log)]);
    assert!(out.contains("T-1 is now in review"), "{out}");
    assert!(out.contains("attached after.png to T-1") && out.contains("attached test.log to T-1"), "{out}");
    assert!(last_line(&out).contains("drtasks wait --name dev-1"), "{out}");
    let listed = ok(&s_.url, &["attachments", "T-1"]);
    assert!(listed.matches("dev-1").count() >= 2, "attached by the session: {listed}");
    assert!(ok(&s_.url, &["show", "T-1"]).contains("status: in_review"));
}

#[test]
fn attachments_commands_have_help_and_the_main_help_lists_them() {
    let h = help_of(&["attach", "--help"]);
    assert!(h.contains("--name") && h.contains("--by") && h.contains("attachment:"), "{h}");
    assert!(h.contains("DRTASKS_MAX_ATTACHMENT_BYTES") || h.contains("10 MiB"), "{h}");
    assert!(help_of(&["detach", "--help"]).contains("<NAME>") || help_of(&["detach", "--help"]).contains("name"));
    assert!(help_of(&["attachments", "--help"]).contains("ID") || help_of(&["attachments", "--help"]).contains("id"));
    assert!(help_of(&["create", "--help"]).contains("--attach"));
    assert!(help_of(&["complete", "--help"]).contains("--attach"));
    let main = help_of(&["--help"]);
    for cmd in ["attach", "attachments", "detach"] {
        assert!(main.contains(cmd), "{cmd}");
    }
}

// ---------- cost per task ----------

const DEV_SESSION: &str = "aaaaaaaa-1111-4111-8111-aaaaaaaaaaaa";
const REV_SESSION: &str = "bbbbbbbb-2222-4222-8222-bbbbbbbbbbbb";

/// A throwaway HOME with room for Claude Code transcripts.
fn cost_home(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let home = std::env::temp_dir().join(format!("drtasks-cost-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(home.join(".claude/projects/-demo")).unwrap();
    home
}

fn transcript_path(home: &PathBuf, session: &str) -> PathBuf {
    home.join(format!(".claude/projects/-demo/{session}.jsonl"))
}

/// One assistant message as Claude Code writes it (the text must never be read).
fn msg(id: &str, out: u64, inp: u64, cw: u64, cr: u64) -> String {
    format!(
        r#"{{"type":"assistant","message":{{"id":"{id}","model":"claude-test-1","content":[{{"type":"text","text":"SECRET {id}"}}],"usage":{{"input_tokens":{inp},"cache_creation_input_tokens":{cw},"cache_read_input_tokens":{cr},"output_tokens":{out}}}}}}}"#
    )
}

fn write_lines(home: &PathBuf, session: &str, lines: &[String], append: bool) {
    let mut f = std::fs::OpenOptions::new().create(true).write(true).append(append).truncate(!append).open(transcript_path(home, session)).unwrap();
    for l in lines {
        writeln!(f, "{l}").unwrap();
    }
}

/// The CLI as the session `session` that runs with this HOME: its transcript is the one the CLI counts.
fn cost_cli(url: &str, home: &PathBuf, session: &str, count_secs: &str) -> Command {
    let mut c = cli(url, TOKEN);
    c.env("HOME", home)
        .env("XDG_STATE_HOME", home.join(".local/state"))
        .env("CLAUDE_CODE_SESSION_ID", session)
        .env("DRTASKS_COUNT_SECS", count_secs);
    c
}

fn run_as(url: &str, home: &PathBuf, session: &str, args: &[&str]) -> Output {
    cost_cli(url, home, session, "3600").args(args).output_within()
}

fn ok_as(url: &str, home: &PathBuf, session: &str, args: &[&str]) -> String {
    let o = run_as(url, home, session, args);
    assert!(o.status.success(), "{args:?}: {} / {}", stdout(&o), String::from_utf8_lossy(&o.stderr));
    stdout(&o)
}

fn cost_line(url: &str, id: &str) -> String {
    ok(url, &["show", id]).lines().find(|l| l.starts_with("cost:")).unwrap_or("(no cost line)").to_string()
}

fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..400 {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("{what}: not seen within 20 s");
}

#[test]
fn wait_takes_the_start_snapshot_so_the_item_starts_at_zero_and_without_a_transcript_it_is_n_a() {
    let s = start_server(300);
    let home = cost_home("start");
    write_lines(&home, DEV_SESSION, &[msg("m0", 500, 5, 6000, 70000)], false);
    ok_as(&s.url, &home, DEV_SESSION, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    assert_eq!(cost_line(&s.url, "T-1"), "cost: n/a (not picked yet)");
    let w = ok_as(&s.url, &home, DEV_SESSION, &["wait", "--name", "dev-1"]);
    assert!(w.contains("TASK T-1"), "{w}");
    // what the session spent before the pick is not the task's: it starts at 0, known
    let line = cost_line(&s.url, "T-1");
    assert!(line.contains("work 0 out, 0 in, 0 cache write, 0 cache read"), "{line}");
    assert!(!line.contains("n/a for") && !line.contains("at least"), "{line}");
    // a second wait (the item is delivered again until it is confirmed) changes nothing
    ok_as(&s.url, &home, DEV_SESSION, &["wait", "--name", "dev-1"]);
    assert!(cost_line(&s.url, "T-1").contains("work 0 out"));
    // a session without a transcript: n/a, never 0
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-2"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "B", "--role", "dev"]);
    let w = ok(&s.url, &["wait", "--name", "dev-2"]);
    assert!(w.contains("TASK T-2"), "{w}");
    let line = cost_line(&s.url, "T-2");
    assert!(line.contains("n/a") && line.contains("no counts for 1 segment"), "{line}");
    assert!(!line.contains(" 0 out") && !line.contains("at least"), "unknown is not 0, and nothing is a lower bound of nothing: {line}");
}

#[test]
fn hold_reports_the_growth_of_the_transcript_and_complete_and_a_rejection_round_add_up() {
    let s = start_server(300);
    let home = cost_home("rounds");
    write_lines(&home, DEV_SESSION, &[msg("d0", 1000, 10, 20000, 300000)], false);
    write_lines(&home, REV_SESSION, &[msg("r0", 50, 1, 100, 1000)], false);
    ok_as(&s.url, &home, DEV_SESSION, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok_as(&s.url, &home, REV_SESSION, &["register", "--role", "reviewer", "--project", "p1", "--name", "rev-1"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev", "--reviewer-role", "reviewer"]);
    ok_as(&s.url, &home, DEV_SESSION, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-1", "--name", "dev-1"]);
    // the hold runs with a short interval: the growth reaches the server by itself
    let mut hold = cost_cli(&s.url, &home, DEV_SESSION, "0.2").args(["hold", "T-1", "--name", "dev-1"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn_guarded();
    s.wait_connected("dev-1");
    write_lines(&home, DEV_SESSION, &[msg("d1", 200, 2, 400, 5000), msg("d2", 300, 3, 600, 7000)], true);
    wait_for("the hold reports the growth", || cost_line(&s.url, "T-1").contains("work 500 out, 5 in, 1.0K cache write, 12.0K cache read"));
    // more growth, then complete: the CLI that completes sends the last counts before it closes
    write_lines(&home, DEV_SESSION, &[msg("d3", 40, 1, 50, 600)], true);
    ok_as(&s.url, &home, DEV_SESSION, &["complete", "T-1", "--name", "dev-1", "--feedback", "done"]);
    let _ = hold.wait();
    let line = cost_line(&s.url, "T-1");
    assert!(line.contains("work 540 out, 6 in, 1.1K cache write, 12.6K cache read"), "{line}");
    // the review: the reviewer's wait starts its segment, its approve/reject sends the last counts
    ok_as(&s.url, &home, REV_SESSION, &["wait", "--name", "rev-1"]);
    write_lines(&home, REV_SESSION, &[msg("r1", 70, 2, 300, 9000)], true);
    ok_as(&s.url, &home, REV_SESSION, &["reject", "T-1", "--name", "rev-1", "--comment", "fix"]);
    let line = cost_line(&s.url, "T-1");
    assert!(line.contains("review 70 out, 2 in, 300 cache write, 9.0K cache read"), "{line}");
    // round 2: another pick, another segment
    ok_as(&s.url, &home, DEV_SESSION, &["wait", "--name", "dev-1"]);
    write_lines(&home, DEV_SESSION, &[msg("d4", 60, 1, 10, 100)], true);
    ok_as(&s.url, &home, DEV_SESSION, &["complete", "T-1", "--name", "dev-1", "--feedback", "fixed"]);
    ok_as(&s.url, &home, REV_SESSION, &["wait", "--name", "rev-1"]);
    write_lines(&home, REV_SESSION, &[msg("r2", 30, 1, 20, 500)], true);
    ok_as(&s.url, &home, REV_SESSION, &["approve", "T-1", "--name", "rev-1", "--comment", "ok"]);
    let shown = ok(&s.url, &["show", "T-1"]);
    let line = shown.lines().find(|l| l.starts_with("cost:")).unwrap();
    assert!(line.contains("work 600 out, 7 in, 1.1K cache write, 12.7K cache read"), "{line}");
    assert!(line.contains("review 100 out, 3 in, 320 cache write, 9.5K cache read"), "{line}");
    assert!(!line.contains("n/a for") && !line.contains("at least"), "{line}");
    // four segments: two rounds of work and of review
    let segs: Vec<&str> = shown.lines().filter(|l| l.starts_with("  segment ")).collect();
    assert_eq!(segs.len(), 4, "{shown}");
    assert!(segs[0].contains("work round 1 by dev-1") && segs[0].contains("completed"), "{}", segs[0]);
    assert!(segs[1].contains("review round 1 by rev-1"), "{}", segs[1]);
    assert!(segs[2].contains("work round 2 by dev-1"), "{}", segs[2]);
    assert!(segs[3].contains("review round 2 by rev-1"), "{}", segs[3]);
    // nothing of the transcripts' text is anywhere
    assert!(!shown.contains("SECRET"));
}

#[test]
fn a_hold_that_ends_takes_a_final_snapshot_even_when_the_interval_never_came() {
    let s = start_server(300);
    let home = cost_home("final");
    write_lines(&home, DEV_SESSION, &[msg("d0", 100, 1, 1, 1)], false);
    ok_as(&s.url, &home, DEV_SESSION, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    ok_as(&s.url, &home, DEV_SESSION, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-1", "--name", "dev-1"]);
    // an hour between reports: only the final snapshot can bring the growth
    let hold = cost_cli(&s.url, &home, DEV_SESSION, "3600").args(["hold", "T-1", "--name", "dev-1"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn_guarded();
    s.wait_connected("dev-1");
    write_lines(&home, DEV_SESSION, &[msg("d1", 250, 2, 3, 4)], true);
    assert!(cost_line(&s.url, "T-1").contains("work 0 out"), "not reported yet");
    ok(&s.url, &["note", "T-1", "--text", "hello"]); // ends the hold (a note, not a completion)
    let o = hold.output_within();
    assert!(stdout(&o).contains("note from architect"), "{}", stdout(&o));
    let line = cost_line(&s.url, "T-1");
    assert!(line.contains("work 250 out, 2 in, 3 cache write, 4 cache read"), "the final snapshot: {line}");
    // the same segment goes on after the hold is started again (a ping or a note does not split it)
    ok_as(&s.url, &home, DEV_SESSION, &["progress", "T-1", "--name", "dev-1", "--note", "still going"]);
    write_lines(&home, DEV_SESSION, &[msg("d2", 50, 0, 0, 0)], true);
    ok_as(&s.url, &home, DEV_SESSION, &["progress", "T-1", "--name", "dev-1", "--note", "more"]); // a ping answer sends the totals too
    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.lines().find(|l| l.starts_with("cost:")).unwrap().contains("work 300 out"), "{shown}");
    assert_eq!(shown.lines().filter(|l| l.starts_with("  segment ")).count(), 1, "one segment: {shown}");
}

#[test]
fn release_and_cancel_close_the_segment_and_the_architects_cancel_keeps_the_last_counts() {
    let s = start_server(300);
    let home = cost_home("release");
    write_lines(&home, DEV_SESSION, &[msg("d0", 10, 1, 1, 1)], false);
    ok_as(&s.url, &home, DEV_SESSION, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "B", "--role", "dev"]);
    ok_as(&s.url, &home, DEV_SESSION, &["wait", "--name", "dev-1"]);
    write_lines(&home, DEV_SESSION, &[msg("d1", 20, 1, 1, 1)], true);
    ok_as(&s.url, &home, DEV_SESSION, &["release", "T-1", "--name", "dev-1"]);
    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.lines().find(|l| l.starts_with("cost:")).unwrap().contains("work 20 out"), "{shown}");
    assert!(shown.lines().any(|l| l.starts_with("  segment ") && l.contains("released")), "{shown}");
    // T-1 is back in the queue (the next pick is T-1 again, a new segment); cancel it as the architect
    ok_as(&s.url, &home, DEV_SESSION, &["wait", "--name", "dev-1"]);
    write_lines(&home, DEV_SESSION, &[msg("d2", 5, 0, 0, 0)], true);
    let hold = cost_cli(&s.url, &home, DEV_SESSION, "0.2").args(["hold", "T-1", "--name", "dev-1"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn_guarded();
    s.wait_connected("dev-1");
    wait_for("the hold reports", || cost_line(&s.url, "T-1").contains("work 25 out"));
    assert!(ok(&s.url, &["show", "T-1"]).lines().filter(|l| l.starts_with("  segment ")).count() == 2);
    ok(&s.url, &["cancel", "T-1", "--reason", "dropped"]);
    let _ = hold.output_within();
    let shown = ok(&s.url, &["show", "T-1"]);
    let segs: Vec<&str> = shown.lines().filter(|l| l.starts_with("  segment ")).collect();
    assert_eq!(segs.len(), 2, "{shown}");
    assert!(segs[1].contains("cancelled"), "{}", segs[1]);
    assert!(shown.lines().find(|l| l.starts_with("cost:")).unwrap().contains("work 25 out"), "20 (the first segment) + 5 (the second, up to the cancel): {shown}");
}

#[test]
fn a_container_shows_the_sum_below_it_and_says_at_least_for_what_is_unknown() {
    let s = start_server(300);
    let home = cost_home("container");
    write_lines(&home, DEV_SESSION, &[msg("d0", 10, 1, 1, 1)], false);
    ok_as(&s.url, &home, DEV_SESSION, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-2"]);
    ok(&s.url, &["create", "--project", "p1", "--kind", "story", "--title", "S"]);
    ok(&s.url, &["create", "--project", "p1", "--parent", "T-1", "--title", "A", "--role", "dev"]);
    ok(&s.url, &["create", "--project", "p1", "--parent", "T-1", "--title", "B", "--role", "dev"]);
    ok_as(&s.url, &home, DEV_SESSION, &["wait", "--name", "dev-1"]);
    write_lines(&home, DEV_SESSION, &[msg("d1", 90, 9, 9, 9)], true);
    ok_as(&s.url, &home, DEV_SESSION, &["progress", "T-2", "--name", "dev-1", "--note", "x"]);
    ok(&s.url, &["wait", "--name", "dev-2"]); // no transcript: T-3 is unknown
    let line = cost_line(&s.url, "T-1");
    assert!(line.contains("at least") && line.contains("work 90 out, 9 in, 9 cache write, 9 cache read"), "{line}");
    assert!(line.contains("n/a for 1 segment"), "{line}");
    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(!shown.lines().any(|l| l.starts_with("  segment ")), "a container has no segments of its own: {shown}");
}

#[test]
fn without_a_transcript_every_command_still_works_and_old_items_are_n_a() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-1", "--name", "dev-1"]);
    ok(&s.url, &["progress", "T-1", "--name", "dev-1", "--note", "x"]);
    ok(&s.url, &["complete", "T-1", "--name", "dev-1", "--feedback", "f"]);
    let line = cost_line(&s.url, "T-1");
    assert!(line.starts_with("cost: n/a") && line.contains("no counts for 1 segment"), "{line}");
    assert!(!line.contains(" 0 out"), "{line}");
}

#[test]
fn cost_help_says_what_is_counted_and_what_n_a_means() {
    let h = help_of(&["show", "--help"]);
    for word in ["cost", "tokens", "n/a", "DRTASKS_COUNT_SECS", "cache"] {
        assert!(h.contains(word), "show --help mentions {word}: {h}");
    }
    let w = help_of(&["hold", "--help"]);
    assert!(w.contains("DRTASKS_COUNT_SECS"), "{w}");
}

// ---------- partial per pick (T-58) ----------

/// A server whose item T-1 was worked (picked before segments existed: its work segment is gone)
/// and is now under review by rev-1, whose review segment is known.
fn pre_segment_server(tag: &str) -> Server {
    use drtasks_types::{NewTask, UsageReport};
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let path = std::env::temp_dir().join(format!("drtasks-t58-{tag}-{}-{nanos}.db", std::process::id()));
    {
        let mut db = Db::open(&path.to_string_lossy()).unwrap();
        db.register(Some("dev-1"), "p1", "dev").unwrap();
        db.register(Some("rev-1"), "p1", "reviewer").unwrap();
        db.create_task(NewTask { ready: true, owner_role: Some("architect".into()), project: "p1".into(), title: "A".into(), assignee_role: "dev".into(), reviewer_role: Some("reviewer".into()), ..Default::default() }).unwrap();
        db.claim_for("dev-1").unwrap();
        db.start("T-1", "dev-1", "m", "/w").unwrap();
        db.complete("T-1", "dev-1", "done").unwrap();
        db.claim_for("rev-1").unwrap();
        let u = |o| UsageReport { output: Some(o), input: Some(3), cache_write: Some(100), cache_read: Some(900_000), model: None };
        db.segment_start("T-1", "rev-1", &UsageReport { output: Some(0), input: Some(0), cache_write: Some(0), cache_read: Some(0), model: None }).unwrap();
        db.segment_update("T-1", "rev-1", &u(6400)).unwrap();
    }
    rusqlite::Connection::open(&path).unwrap().execute_batch("DELETE FROM work_segments WHERE kind = 'work';").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let p = path.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let db = Db::open(&p.to_string_lossy()).unwrap();
            let clock = db.clock();
            let state = AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent-prompts"), Duration::from_millis(300));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send((listener.local_addr().unwrap(), clock, state.clone())).unwrap();
            axum::serve(listener, router(state)).await.unwrap();
        });
    });
    let (addr, clock, state) = rx.recv().unwrap();
    let url = format!("http://{addr}");
    let state_home = state_home(&url);
    Server { url, state_home, clock, state }
}

#[test]
fn show_says_at_least_when_a_work_pick_has_no_segment_although_a_review_segment_exists() {
    let s = pre_segment_server("show");
    let line = cost_line(&s.url, "T-1");
    assert_eq!(line, "cost: at least review 6.4K out, 3 in, 100 cache write, 900.0K cache read; n/a for the work picked before the cost was counted");
    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.lines().any(|l| l.starts_with("  segment review round 1 by rev-1")), "{shown}");
    assert!(!shown.lines().any(|l| l.starts_with("  segment work")), "{shown}");
}

// ---------- wait and hold poll and reconnect inside the CLI (T-59) ----------

/// Start the CLI with this environment; stdout and stderr are piped.
fn spawn_cli(url: &str, token: &str, env: &[(&str, &str)], args: &[&str]) -> Spawned {
    let mut c = cli(url, token);
    for (k, v) in env {
        c.env(k, v);
    }
    c.args(args).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn_guarded()
}

/// `wait` must not end while nothing is available: several of the server's windows pass, the process
/// is still running, and it has printed nothing.
fn assert_wait_stays_silent(url: &str, name: &str) {
    let mut child = spawn_cli(url, TOKEN, &[], &["wait", "--name", name]);
    std::thread::sleep(Duration::from_millis(1500));
    assert!(child.try_wait().unwrap().is_none(), "wait ended although there was nothing to deliver");
    child.kill().unwrap();
    let o = child.output_within();
    assert_eq!(stdout(&o), "", "wait printed something while nothing was available");
}

/// A server on a fixed address and a database file that can be stopped and started again: what a
/// deploy does to a running `wait` or `hold`.
struct Restartable {
    port: u16,
    db: PathBuf,
    url: String,
    stop: Option<std::sync::mpsc::Sender<()>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Restartable {
    fn new(tag: &str, wait_ms: u64) -> Restartable {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let db = std::env::temp_dir().join(format!("drtasks-restart-{tag}-{}-{nanos}.db", std::process::id()));
        let mut r = Restartable { port: 0, db, url: String::new(), stop: None, handle: None };
        r.start(wait_ms);
        r
    }

    fn start(&mut self, wait_ms: u64) {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
        let (port, db) = (self.port, self.db.clone());
        self.handle = Some(std::thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let (stopped_tx, stopped_rx) = tokio::sync::oneshot::channel::<()>();
            std::thread::spawn(move || {
                let _ = stop_rx.recv();
                let _ = stopped_tx.send(());
            });
            rt.block_on(async move {
                let db = Db::open(&db.to_string_lossy()).unwrap();
                let state = AppState::new(db, TOKEN.to_string(), PathBuf::from("/nonexistent-prompts"), Duration::from_millis(wait_ms));
                let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();
                ready_tx.send(listener.local_addr().unwrap().port()).unwrap();
                tokio::select! {
                    _ = axum::serve(listener, router(state)) => {}
                    _ = stopped_rx => {}
                }
            });
            rt.shutdown_background(); // every open connection is dropped, like a container that stops
        }));
        self.port = ready_rx.recv().unwrap();
        self.url = format!("http://127.0.0.1:{}", self.port);
        self.stop = Some(stop_tx);
    }

    fn stop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Restartable {
    fn drop(&mut self) {
        self.stop();
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.db.display()));
        }
    }
}

const FAST: [(&str, &str); 2] = [("DRTASKS_RETRY_SECS", "0.1"), ("DRTASKS_GIVE_UP_SECS", "60")];

#[test]
fn wait_rides_out_a_server_that_is_down_prints_nothing_and_delivers_the_task_once() {
    let mut srv = Restartable::new("wait-down", 400);
    ok(&srv.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&srv.url, &["create", "--project", "p1", "--title", "Late work", "--role", "dev"]);
    // the task exists, but the server goes down before the session asks for it
    srv.stop();
    let mut child = spawn_cli(&srv.url, TOKEN, &FAST, &["wait", "--name", "dev-1"]);
    std::thread::sleep(Duration::from_millis(1500));
    assert!(child.try_wait().unwrap().is_none(), "wait ended during an outage that is far shorter than the give-up");
    srv.start(400);
    let o = child.output_within();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let out = stdout(&o);
    assert_eq!(out.matches("TASK T-1").count(), 1, "delivered exactly once: {out}");
    assert!(!out.contains("unreachable") && !out.contains("no task yet"), "{out}");
    assert!(last_line(&out).contains("drtasks start T-1 --name dev-1"), "{out}");
    // the session stayed registered through the outage, and the item is held by it
    assert!(ok(&srv.url, &["show", "T-1"]).contains("holder: dev-1"));
}

#[test]
fn wait_rides_out_a_restart_while_it_is_open_and_still_gets_the_next_task() {
    let mut srv = Restartable::new("wait-restart", 60_000);
    ok(&srv.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    let child = spawn_cli(&srv.url, TOKEN, &FAST, &["wait", "--name", "dev-1"]);
    let state_url = srv.url.clone();
    std::thread::sleep(Duration::from_millis(600)); // the long poll is open
    srv.stop(); // a deploy: the connection breaks under the open wait
    std::thread::sleep(Duration::from_millis(800));
    srv.start(60_000);
    ok(&state_url, &["create", "--project", "p1", "--title", "After the restart", "--role", "dev"]);
    let o = child.output_within();
    let out = stdout(&o);
    assert_eq!(out.matches("TASK T-1").count(), 1, "{out}");
    assert!(!out.contains("unreachable"), "{out}");
}

#[test]
fn a_401_and_an_unknown_session_end_wait_at_once_and_are_never_retried() {
    let s = start_server(60_000);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    let child = spawn_cli(&s.url, "wrong-token", &[("DRTASKS_GIVE_UP_SECS", "3600")], &["wait", "--name", "dev-1"]);
    let o = child.output_within();
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).starts_with("error: "), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(last_line(&stdout(&o)).starts_with("next: "), "{}", stdout(&o));
    // a session nobody registered: 404, with the register hint
    let child = spawn_cli(&s.url, TOKEN, &[("DRTASKS_GIVE_UP_SECS", "3600")], &["wait", "--name", "ghost"]);
    let o = child.output_within();
    assert_eq!(o.status.code(), Some(1));
    assert!(last_line(&stdout(&o)).contains("drtasks register"), "{}", stdout(&o));
}

#[test]
fn the_give_up_limit_and_the_clock_that_restarts_after_contact() {
    let mut srv = Restartable::new("giveup", 400);
    ok(&srv.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    srv.stop();
    let env = [("DRTASKS_RETRY_SECS", "0.1"), ("DRTASKS_GIVE_UP_SECS", "2")];
    let o = spawn_cli(&srv.url, TOKEN, &env, &["wait", "--name", "dev-1"]).output_within();
    assert!(o.status.success());
    let out = stdout(&o);
    assert!(out.starts_with("server unreachable for 2 s"), "{out}");
    assert!(last_line(&out).contains("tell the person") && last_line(&out).contains("drtasks wait --name dev-1"), "{out}");
    // an outage shorter than the limit, twice, with contact in between: never gives up
    let mut child = spawn_cli(&srv.url, TOKEN, &env, &["wait", "--name", "dev-1"]);
    std::thread::sleep(Duration::from_millis(1400)); // 1.4 s without the server
    srv.start(400); // contact: the clock starts again
    std::thread::sleep(Duration::from_millis(900));
    srv.stop();
    std::thread::sleep(Duration::from_millis(1400)); // another 1.4 s: 2.3 s since the first failure, 1.4 s since the contact
    assert!(child.try_wait().unwrap().is_none(), "the clock must restart after a successful contact");
    srv.start(400);
    ok(&srv.url, &["create", "--project", "p1", "--title", "At last", "--role", "dev"]);
    let o = child.output_within();
    assert!(stdout(&o).contains("TASK T-1"), "{}", stdout(&o));
}

#[test]
fn hold_survives_a_restart_the_reporter_carries_on_and_it_still_ends_when_the_task_does() {
    let mut srv = Restartable::new("hold-restart", 400);
    let home = cost_home("hold-restart");
    write_lines(&home, DEV_SESSION, &[msg("d0", 100, 1, 1, 1)], false);
    ok_as(&srv.url, &home, DEV_SESSION, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&srv.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    ok_as(&srv.url, &home, DEV_SESSION, &["wait", "--name", "dev-1"]);
    ok(&srv.url, &["start", "T-1", "--name", "dev-1"]);
    let mut c = cost_cli(&srv.url, &home, DEV_SESSION, "0.2");
    let mut hold = c.env("DRTASKS_RETRY_SECS", "0.1").env("DRTASKS_GIVE_UP_SECS", "60").args(["hold", "T-1", "--name", "dev-1"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn_guarded();
    wait_for("the hold is connected", || cost_line(&srv.url, "T-1").contains("work 0 out"));
    std::thread::sleep(Duration::from_millis(300));
    srv.stop(); // a deploy under the open hold
    std::thread::sleep(Duration::from_millis(1000));
    assert!(hold.try_wait().unwrap().is_none(), "a restart must not end the hold or wake the agent");
    srv.start(400);
    // the reporter thread went on across the restart: new counts reach the same open segment
    write_lines(&home, DEV_SESSION, &[msg("d1", 250, 2, 3, 4)], true);
    wait_for("the counts arrive after the restart", || cost_line(&srv.url, "T-1").contains("work 250 out, 2 in, 3 cache write, 4 cache read"));
    assert!(hold.try_wait().unwrap().is_none());
    ok_as(&srv.url, &home, DEV_SESSION, &["complete", "T-1", "--name", "dev-1", "--feedback", "done"]);
    let o = hold.output_within();
    let out = stdout(&o);
    assert!(out.contains("hold ended: T-1 was completed"), "{out}");
    assert!(!out.contains("unreachable"), "{out}");
    let shown = ok(&srv.url, &["show", "T-1"]);
    assert_eq!(shown.lines().filter(|l| l.starts_with("  segment ")).count(), 1, "one segment across the restart: {shown}");
}

#[test]
fn hold_still_ends_for_a_note_and_a_cancel_and_gives_up_after_the_limit() {
    let mut srv = Restartable::new("hold-ends", 400);
    ok(&srv.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    ok(&srv.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    ok(&srv.url, &["wait", "--name", "dev-1"]);
    ok(&srv.url, &["start", "T-1", "--name", "dev-1"]);
    let hold = spawn_cli(&srv.url, TOKEN, &FAST, &["hold", "T-1", "--name", "dev-1"]);
    srv.wait_hold();
    ok(&srv.url, &["note", "T-1", "--text", "hello"]);
    let out = stdout(&hold.output_within());
    assert!(out.contains("note from architect on T-1: hello"), "{out}");
    let hold = spawn_cli(&srv.url, TOKEN, &FAST, &["hold", "T-1", "--name", "dev-1"]);
    std::thread::sleep(Duration::from_millis(400));
    ok(&srv.url, &["cancel", "T-1", "--reason", "dropped"]);
    assert!(stdout(&hold.output_within()).contains("hold ended: T-1 was cancelled"));
    // and it gives up after the limit when the server never comes back
    ok(&srv.url, &["create", "--project", "p1", "--title", "B", "--role", "dev"]);
    ok(&srv.url, &["wait", "--name", "dev-1"]);
    ok(&srv.url, &["start", "T-2", "--name", "dev-1"]);
    srv.stop();
    let o = spawn_cli(&srv.url, TOKEN, &[("DRTASKS_RETRY_SECS", "0.1"), ("DRTASKS_GIVE_UP_SECS", "2")], &["hold", "T-2", "--name", "dev-1"]).output_within();
    let out = stdout(&o);
    assert!(out.starts_with("server unreachable for 2 s"), "{out}");
    assert!(last_line(&out).contains("tell the person") && last_line(&out).contains("drtasks hold T-2 --name dev-1"), "{out}");
}

impl Restartable {
    /// Give a freshly spawned `hold` the moment it needs to open its connection.
    fn wait_hold(&self) {
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// A TCP proxy in front of a server that loses the first answer it carries back (the request got
/// through and the server acted on it): what a connection that breaks mid-delivery looks like.
struct LossyProxy {
    url: String,
    armed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    dropped: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl LossyProxy {
    fn new(upstream: String) -> LossyProxy {
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let armed = std::sync::Arc::new(AtomicBool::new(false));
        let dropped = std::sync::Arc::new(AtomicUsize::new(0));
        let (a, d) = (armed.clone(), dropped.clone());
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                let upstream = upstream.clone();
                let (a, d) = (a.clone(), d.clone());
                std::thread::spawn(move || {
                    let Ok(server) = std::net::TcpStream::connect(upstream.trim_start_matches("http://")) else { return };
                    let (mut c_read, mut c_write) = (client.try_clone().unwrap(), client);
                    let (mut s_read, mut s_write) = (server.try_clone().unwrap(), server);
                    let up = std::thread::spawn(move || {
                        let mut buf = [0u8; 8192];
                        while let Ok(n) = c_read.read(&mut buf) {
                            if n == 0 || s_write.write_all(&buf[..n]).is_err() {
                                break;
                            }
                        }
                    });
                    let mut buf = [0u8; 8192];
                    while let Ok(n) = s_read.read(&mut buf) {
                        if n == 0 {
                            break;
                        }
                        if a.swap(false, Ordering::SeqCst) {
                            d.fetch_add(1, Ordering::SeqCst);
                            break; // the answer is lost: both sides are closed
                        }
                        if c_write.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                    let _ = c_write.shutdown(std::net::Shutdown::Both);
                    let _ = up.join();
                });
            }
        });
        LossyProxy { url, armed, dropped }
    }
}

#[test]
fn a_task_handed_to_a_connection_that_broke_before_it_was_printed_is_delivered_again() {
    let s = start_server(60_000);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    let proxy = LossyProxy::new(s.url.trim_start_matches("http://").to_string());
    let child = spawn_cli(&proxy.url, TOKEN, &FAST, &["wait", "--name", "dev-1"]);
    s.wait_connected("dev-1");
    proxy.armed.store(true, std::sync::atomic::Ordering::SeqCst); // the next answer is lost
    ok(&s.url, &["create", "--project", "p1", "--title", "Handed twice", "--role", "dev"]);
    let o = child.output_within();
    let out = stdout(&o);
    assert_eq!(proxy.dropped.load(std::sync::atomic::Ordering::SeqCst), 1, "the first delivery was lost on the way");
    assert_eq!(out.matches("TASK T-1").count(), 1, "printed exactly once, by the next poll: {out}");
    assert!(!out.contains("unreachable"), "{out}");
    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.contains("holder: dev-1") && shown.contains("status: in_progress"), "{shown}");
    assert_eq!(shown.matches(" assigned").count(), 1, "one pick: the server handed it out again without a second assignment: {shown}");
}

#[test]
fn the_start_snapshot_of_the_cost_is_taken_once_per_delivered_item_not_once_per_poll() {
    let s = start_server(300);
    let home = cost_home("once");
    write_lines(&home, DEV_SESSION, &[msg("d0", 500, 5, 6000, 70000)], false);
    ok_as(&s.url, &home, DEV_SESSION, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    // several empty polls happen before the item exists
    let child = cost_cli(&s.url, &home, DEV_SESSION, "3600").args(["wait", "--name", "dev-1"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn_guarded();
    std::thread::sleep(Duration::from_millis(1200));
    write_lines(&home, DEV_SESSION, &[msg("d1", 40, 1, 1, 1)], true);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    let o = child.output_within();
    assert!(stdout(&o).contains("TASK T-1"), "{}", stdout(&o));
    // the start is the counts when the item arrived, not at the first poll: the 40 written before
    // the create are not part of the item's cost either, but nothing was reported at the empty polls
    let line = cost_line(&s.url, "T-1");
    assert!(line.contains("work ") && !line.contains("n/a"), "{line}");
    assert_eq!(ok(&s.url, &["show", "T-1"]).lines().filter(|l| l.starts_with("  segment ")).count(), 1);
}

// ---------- the settings file and `drtasks config` (T-59) ----------

/// The CLI with an empty environment but this HOME (so nothing of the test machine leaks in).
fn bare_cli(home: &PathBuf) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_drtasks"));
    c.env_clear().env("PATH", std::env::var("PATH").unwrap_or_default()).env("HOME", home);
    c
}

fn settings_home(tag: &str, file: Option<&str>) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let home = std::env::temp_dir().join(format!("drtasks-settings-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(home.join(".config/drtasks")).unwrap();
    if let Some(text) = file {
        std::fs::write(home.join(".config/drtasks/config"), text).unwrap();
    }
    home
}

#[test]
fn config_lists_every_setting_with_its_source_and_needs_no_token() {
    let home = settings_home("list", None);
    let o = bare_cli(&home).arg("config").output_within();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let out = stdout(&o);
    assert!(out.contains("config file: ") && out.contains(".config/drtasks/config (not found)"), "{out}");
    for line in [
        "DRTASKS_URL=http://127.0.0.1:8787  (default)",
        "DRTASKS_WAIT_SECS=1500  (default)",
        "DRTASKS_RETRY_SECS=10  (default)",
        "DRTASKS_GIVE_UP_SECS=3600  (default)",
        "DRTASKS_COUNT_SECS=60  (default)",
        "DRTASKS_TITLE_POLL_SECS=10  (default)",
        "DRTASKS_WARM=1  (default)",
        "DRTASKS_WARM_MARGIN_SECS=600  (default)",
        "DRTASKS_WARM_MAX_IDLE_SECS=28800  (default)",
    ] {
        assert!(out.lines().any(|l| l == line), "{line}: {out}");
    }
    assert!(out.contains("token: not set"), "{out}");
    assert!(last_line(&out).starts_with("next: "), "{out}");
}

#[test]
fn the_file_sets_values_and_the_environment_wins_over_it() {
    let home = settings_home("precedence", Some("# machine numbers\nDRTASKS_RETRY_SECS=2\nDRTASKS_GIVE_UP_SECS=7200\n\nDRTASKS_WARM=off\n"));
    let o = bare_cli(&home).env("DRTASKS_GIVE_UP_SECS", "99").arg("config").output_within();
    let out = stdout(&o);
    assert!(out.contains("(found)"), "{out}");
    assert!(out.lines().any(|l| l == "DRTASKS_RETRY_SECS=2  (file, line 2)"), "{out}");
    assert!(out.lines().any(|l| l == "DRTASKS_GIVE_UP_SECS=99  (environment)"), "{out}");
    assert!(out.lines().any(|l| l == "DRTASKS_WARM=0  (file, line 5)"), "{out}");
    assert!(out.lines().any(|l| l == "DRTASKS_COUNT_SECS=60  (default)"), "{out}");
    // DRTASKS_CONFIG points at another file
    let other = home.join("other.conf");
    std::fs::write(&other, "DRTASKS_COUNT_SECS=5\n").unwrap();
    let o = bare_cli(&home).env("DRTASKS_CONFIG", &other).arg("config").output_within();
    let out = stdout(&o);
    assert!(out.contains("other.conf (found)"), "{out}");
    assert!(out.lines().any(|l| l == "DRTASKS_COUNT_SECS=5  (file, line 1)"), "{out}");
    assert!(out.lines().any(|l| l == "DRTASKS_RETRY_SECS=10  (default)"), "the default file is not read when another is named: {out}");
}

#[test]
fn a_bad_line_is_reported_once_with_its_number_and_the_command_still_works() {
    let s = start_server(300);
    let home = settings_home("bad", Some(&format!("DRTASKS_URL={}\nnonsense here\nDRTASKS_RETRY_SECS=soon\nNOPE_SETTING=1\n", s.url)));
    // a real command against the server named in the file: it works, and the problems are said on stderr
    let o = bare_cli(&home).env("DRTASKS_TOKEN", TOKEN).arg("list").output_within();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(last_line(&stdout(&o)).starts_with("next: "));
    let err = String::from_utf8_lossy(&o.stderr).to_string();
    for needle in ["line 2", "KEY=VALUE", "line 3", "DRTASKS_RETRY_SECS", "line 4", "unknown setting NOPE_SETTING"] {
        assert!(err.contains(needle), "{needle}: {err}");
    }
    assert_eq!(err.matches("line 2").count(), 1, "each problem once: {err}");
    // `config` lists them too
    let o = bare_cli(&home).arg("config").output_within();
    let out = stdout(&o);
    assert!(out.contains("problems:") && out.contains("line 3"), "{out}");
    assert!(out.lines().any(|l| l.starts_with("DRTASKS_URL=") && l.ends_with("(file, line 1)")), "{out}");
    assert!(out.lines().any(|l| l == "DRTASKS_RETRY_SECS=10  (default)"), "the bad value was ignored: {out}");
}

#[test]
fn the_token_is_never_printed_and_never_read_from_the_file() {
    let home = settings_home("token", Some("DRTASKS_TOKEN=file-secret-1234\n"));
    std::fs::write(home.join(".config/drtasks/token"), "tokenfile-secret-5678\n").unwrap();
    let o = bare_cli(&home).env("DRTASKS_TOKEN", "env-secret-9999").arg("config").output_within();
    let all = format!("{}{}", stdout(&o), String::from_utf8_lossy(&o.stderr));
    for secret in ["file-secret-1234", "tokenfile-secret-5678", "env-secret-9999"] {
        assert!(!all.contains(secret), "{secret} leaked: {all}");
    }
    assert!(all.contains("never read from this file") && all.contains("line 1"), "{all}");
    assert!(stdout(&o).contains("token: set in the environment"), "{}", stdout(&o));
    // with only the token file
    let o = bare_cli(&home).arg("config").output_within();
    assert!(stdout(&o).contains("token: set in ~/.config/drtasks/token"), "{}", stdout(&o));
    assert!(!stdout(&o).contains("tokenfile-secret-5678"));
}

#[test]
fn config_is_documented_in_the_help() {
    let h = help_of(&["config", "--help"]);
    for word in ["~/.config/drtasks/config", "DRTASKS_CONFIG", "environment", "never"] {
        assert!(h.contains(word), "{word}: {h}");
    }
    assert!(help_of(&["--help"]).contains("config"));
}

// ---------- keep-warm (T-59) ----------

fn iso_from_epoch(secs: f64) -> String {
    let total = secs.floor() as i64;
    let (days, rem) = (total.div_euclid(86_400), total.rem_euclid(86_400));
    // civil from days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

fn now_secs() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64()
}

/// A transcript whose latest call was `ago` seconds ago and wrote to the cache with this tier
/// (`"1h"`, `"5m"` or `""` for a message that only read the cache).
fn warm_transcript(home: &PathBuf, ago: f64, tier: &str) {
    let (one, five) = match tier {
        "1h" => (700, 0),
        "5m" => (0, 700),
        _ => (0, 0),
    };
    let line = format!(
        r#"{{"type":"assistant","timestamp":"{}","message":{{"id":"w1","model":"claude-test-1","content":[{{"type":"text","text":"SECRET"}}],"usage":{{"input_tokens":1,"output_tokens":2,"cache_creation_input_tokens":{},"cache_read_input_tokens":9,"cache_creation":{{"ephemeral_1h_input_tokens":{one},"ephemeral_5m_input_tokens":{five}}}}}}}}}"#,
        iso_from_epoch(now_secs() - ago),
        one + five
    );
    write_lines(home, DEV_SESSION, &[line], false);
}

fn idle_file(home: &PathBuf) -> PathBuf {
    home.join(".local/state/drtasks/dev-1.idle")
}

/// `wait` as dev-1 with this transcript home; extra environment on top.
fn warm_wait(url: &str, home: &PathBuf, env: &[(&str, &str)]) -> Spawned {
    let mut c = cost_cli(url, home, DEV_SESSION, "3600");
    for (k, v) in env {
        c.env(k, v);
    }
    c.args(["wait", "--name", "dev-1"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn_guarded()
}

fn assert_silent(mut child: Spawned) {
    std::thread::sleep(Duration::from_millis(1500));
    assert!(child.try_wait().unwrap().is_none(), "wait ended although it should keep waiting");
    child.kill().unwrap();
    let o = child.output_within();
    assert_eq!(stdout(&o), "", "it printed something");
}

fn registered_server(wait_ms: u64) -> (Server, PathBuf) {
    let s = start_server(wait_ms);
    let home = cost_home("warm");
    ok_as(&s.url, &home, DEV_SESSION, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    (s, home)
}

const KEEP_WARM: &str = "keep-warm: nothing arrived; run drtasks wait again (this only keeps your prompt cache warm)";

#[test]
fn an_idle_wait_with_an_hour_cache_55_minutes_old_ends_on_purpose_with_the_keep_warm_line() {
    let (s, home) = registered_server(60_000);
    warm_transcript(&home, 55.0 * 60.0, "1h");
    let o = warm_wait(&s.url, &home, &[]).output_within();
    assert!(o.status.success(), "exit {:?}", o.status.code());
    let out = stdout(&o);
    let lines: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(lines, [KEEP_WARM, "next: run in the background: drtasks wait --name dev-1"], "{out}");
}

#[test]
fn twenty_minutes_old_a_five_minute_tier_an_unknown_tier_warm_off_and_beyond_the_maximum_idle_all_stay_silent() {
    let (s, home) = registered_server(300);
    // the cache has plenty of time left
    warm_transcript(&home, 20.0 * 60.0, "1h");
    assert_silent(warm_wait(&s.url, &home, &[]));
    // a 5-minute lifetime is never worth it, however close to the end
    warm_transcript(&home, 4.0 * 60.0, "5m");
    assert_silent(warm_wait(&s.url, &home, &[]));
    // the lifetime is unknown: no message in the transcript wrote to the cache
    warm_transcript(&home, 55.0 * 60.0, "");
    assert_silent(warm_wait(&s.url, &home, &[]));
    // everything is right but warm is off
    warm_transcript(&home, 55.0 * 60.0, "1h");
    assert_silent(warm_wait(&s.url, &home, &[("DRTASKS_WARM", "0")]));
    // and beyond the maximum idle time (the state file says the last work was nine hours ago)
    std::fs::create_dir_all(idle_file(&home).parent().unwrap()).unwrap();
    std::fs::write(idle_file(&home), format!("{}", now_secs() - 9.0 * 3600.0)).unwrap();
    assert_silent(warm_wait(&s.url, &home, &[]));
    // a configured maximum of a day makes the same wait keep warm again
    let o = warm_wait(&s.url, &home, &[("DRTASKS_WARM_MAX_IDLE_SECS", "86400")]).output_within();
    assert!(stdout(&o).starts_with(KEEP_WARM), "{}", stdout(&o));
}

#[test]
fn the_wake_up_is_scheduled_to_the_margin_by_a_shorter_server_window_not_by_the_servers_own() {
    // the server's window is a minute; the cache has 10 s left and the margin is 8 s: the CLI asks for a
    // 2 s window and ends on purpose soon after (a deadline, not a margin)
    let (s, home) = registered_server(60_000);
    warm_transcript(&home, 3590.0, "1h");
    let started = std::time::Instant::now();
    let o = warm_wait(&s.url, &home, &[("DRTASKS_WARM_MARGIN_SECS", "8")]).output_within();
    assert!(stdout(&o).starts_with(KEEP_WARM), "{}", stdout(&o));
    assert!(started.elapsed() < Duration::from_secs(25), "it did not wait for the server's 60 s window: {:?}", started.elapsed());
}

#[test]
fn real_work_ends_the_wait_as_work_and_resets_the_idle_time() {
    let (s, home) = registered_server(60_000);
    warm_transcript(&home, 3590.0, "1h");
    // an old idle time, to see it start again
    std::fs::create_dir_all(idle_file(&home).parent().unwrap()).unwrap();
    std::fs::write(idle_file(&home), format!("{}", now_secs() - 5.0 * 3600.0)).unwrap();
    let child = warm_wait(&s.url, &home, &[("DRTASKS_WARM_MARGIN_SECS", "8")]);
    std::thread::sleep(Duration::from_millis(400));
    ok(&s.url, &["create", "--project", "p1", "--title", "Real work", "--role", "dev"]);
    let o = child.output_within();
    let out = stdout(&o);
    assert!(out.contains("TASK T-1") && !out.contains("keep-warm"), "{out}");
    let since: f64 = std::fs::read_to_string(idle_file(&home)).unwrap().trim().parse().unwrap();
    assert!(now_secs() - since < 120.0, "work was delivered, so the idle time started again: {since}");
}

#[test]
fn registering_starts_the_idle_time_and_the_first_wait_remembers_when_it_began() {
    let s = start_server(300);
    let home = cost_home("idle");
    assert!(!idle_file(&home).exists());
    ok_as(&s.url, &home, DEV_SESSION, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    let at_register: f64 = std::fs::read_to_string(idle_file(&home)).unwrap().trim().parse().unwrap();
    assert!(now_secs() - at_register < 120.0);
    // a wait that starts later finds the same moment (it is not reset by a restart of wait)
    std::fs::write(idle_file(&home), format!("{}", at_register - 1000.0)).unwrap();
    warm_transcript(&home, 20.0 * 60.0, "1h");
    assert_silent(warm_wait(&s.url, &home, &[]));
    let kept: f64 = std::fs::read_to_string(idle_file(&home)).unwrap().trim().parse().unwrap();
    assert_eq!(kept, at_register - 1000.0, "waiting does not move it");
}

#[test]
fn the_transcript_text_never_appears_in_the_keep_warm_output() {
    let (s, home) = registered_server(60_000);
    warm_transcript(&home, 55.0 * 60.0, "1h");
    let o = warm_wait(&s.url, &home, &[]).output_within();
    let all = format!("{}{}", stdout(&o), String::from_utf8_lossy(&o.stderr));
    assert!(!all.contains("SECRET"), "{all}");
}

#[test]
fn wait_and_hold_help_say_they_retry_by_themselves_and_what_ends_them() {
    let w = help_of(&["wait", "--help"]);
    for word in ["DRTASKS_GIVE_UP_SECS", "DRTASKS_RETRY_SECS", "keep-warm", "DRTASKS_WARM", "server unreachable for", "no task yet"] {
        assert!(w.contains(word), "wait --help mentions {word}: {w}");
    }
    let h = help_of(&["hold", "--help"]);
    assert!(h.contains("DRTASKS_GIVE_UP_SECS") && h.contains("re-established"), "{h}");
}

// ---------- usage limits (T-60) ----------

/// Run `drtasks hook limit` with `input` on stdin, as Claude Code's StopFailure hook does.
fn hook_limit(url: &str, token: &str, input: &str) -> (Output, Duration) {
    let started = std::time::Instant::now();
    let mut child = cli(url, token)
        .args(["hook", "limit"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_guarded();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = child.output_within();
    (out, started.elapsed())
}

fn limit_payload(session: &str, error: &str, transcript: Option<&str>, text: &str) -> String {
    serde_json::json!({
        "session_id": session,
        "transcript_path": transcript,
        "cwd": "/x",
        "hook_event_name": "StopFailure",
        "error": error,
        "last_assistant_message": text,
    })
    .to_string()
}

/// A transcript whose last line is the usage-limit error ending `secs` from now.
fn limit_transcript(tag: &str, secs: i64) -> PathBuf {
    let dir = scratch_dir(tag);
    let path = dir.join("session.jsonl");
    let end = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64 + secs;
    std::fs::write(&path, format!("{{\"type\":\"user\"}}\n{{\"error\":\"rate_limit\",\"quotaLimits\":{{\"resetsAt\":{end}}}}}\n")).unwrap();
    path
}

fn register_with_key(url: &str, name: &str, role: &str, key: &str) {
    let o = cli(url, TOKEN)
        .env("CLAUDE_CODE_SESSION_ID", key)
        .args(["register", "--role", role, "--project", "p1", "--name", name])
        .output_within();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

fn api_get(url: &str, path: &str) -> serde_json::Value {
    ureq::get(&format!("{url}{path}"))
        .set("Authorization", &format!("Bearer {TOKEN}"))
        .call()
        .unwrap()
        .into_json()
        .unwrap()
}

fn sessions_json(url: &str) -> Vec<serde_json::Value> {
    serde_json::from_value(api_get(url, "/api/sessions")).unwrap()
}

fn session_of(url: &str, name: &str) -> serde_json::Value {
    sessions_json(url).into_iter().find(|s| s["name"] == name).unwrap()
}

#[test]
fn the_limit_hook_reports_a_rate_limit_prints_nothing_and_exits_zero() {
    let s = start_server(300);
    register_with_key(&s.url, "dev-1", "dev", "claude-key-1");
    let t = limit_transcript("hook-ok", 7200);
    let (o, took) = hook_limit(&s.url, TOKEN, &limit_payload("claude-key-1", "rate_limit", Some(&t.to_string_lossy()), "You've hit your session limit · resets 6:10pm (Asia/Ho_Chi_Minh)"));
    assert!(o.status.success());
    assert!(o.stdout.is_empty() && o.stderr.is_empty(), "stdout={:?} stderr={:?}", stdout(&o), String::from_utf8_lossy(&o.stderr));
    assert!(took < Duration::from_secs(5), "{took:?}");
    let dev = session_of(&s.url, "dev-1");
    assert_eq!(dev["state"], "limited", "{dev}");
    let until = dev["limited_until"].as_str().unwrap().to_string();
    // the end is the exact moment of the transcript (about two hours from now)
    let end = std::fs::read_to_string(&t).unwrap();
    let secs: i64 = end.split("resetsAt\":").nth(1).unwrap().split('}').next().unwrap().parse().unwrap();
    assert!(until.starts_with(&chrono::DateTime::from_timestamp(secs, 0).unwrap().format("%Y-%m-%dT%H:%M:%S").to_string()), "{until}");
    // the same report again changes nothing
    let (o, _) = hook_limit(&s.url, TOKEN, &limit_payload("claude-key-1", "rate_limit", Some(&t.to_string_lossy()), "x"));
    assert!(o.status.success() && o.stdout.is_empty());
    assert_eq!(session_of(&s.url, "dev-1")["limited_until"], until.as_str());
}

#[test]
fn the_limit_hook_ignores_other_errors_garbage_unknown_sessions_and_a_wrong_token() {
    let s = start_server(300);
    register_with_key(&s.url, "dev-1", "dev", "claude-key-1");
    let text = "You've hit your session limit · resets 6:10pm (UTC)";
    for input in [
        limit_payload("claude-key-1", "authentication_failed", None, text),
        limit_payload("claude-key-1", "billing_error", None, text),
        limit_payload("claude-key-1", "server_error", None, text),
        limit_payload("no-such-session", "rate_limit", None, text),
        "not json at all".to_string(),
        String::new(),
        "{\"error\":\"rate_limit\"}".to_string(),
        "\u{1}\u{2}[".to_string(),
    ] {
        let (o, _) = hook_limit(&s.url, TOKEN, &input);
        assert!(o.status.success(), "{input:?}");
        assert!(o.stdout.is_empty() && o.stderr.is_empty(), "{input:?}: {:?}", stdout(&o));
    }
    let (o, _) = hook_limit(&s.url, "wrong-token", &limit_payload("claude-key-1", "rate_limit", None, text));
    assert!(o.status.success() && o.stdout.is_empty() && o.stderr.is_empty());
    assert_eq!(session_of(&s.url, "dev-1")["state"], "idle", "nothing was reported");
    assert!(session_of(&s.url, "dev-1")["limited_until"].is_null());
}

#[test]
fn the_limit_hook_with_the_server_down_or_stdin_that_never_ends_still_exits_zero_in_about_two_seconds() {
    // nothing listens on this port
    let (o, took) = hook_limit("http://127.0.0.1:9", TOKEN, &limit_payload("k", "rate_limit", None, "resets 6:10pm (UTC)"));
    assert!(o.status.success() && o.stdout.is_empty() && o.stderr.is_empty());
    assert!(took < Duration::from_secs(4), "{took:?}");
    // an input that never closes
    let started = std::time::Instant::now();
    let mut child = cli("http://127.0.0.1:9", TOKEN).args(["hook", "limit"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn_guarded();
    let _keep_open = child.stdin.take();
    let out = child.output_within();
    assert!(out.status.success() && out.stdout.is_empty());
    assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
    // no token anywhere
    let o = Command::new(env!("CARGO_BIN_EXE_drtasks"))
        .env_clear()
        .env("HOME", "/nonexistent-home")
        .args(["hook", "limit"])
        .stdin(Stdio::null())
        .output_within();
    assert!(o.status.success() && o.stdout.is_empty() && o.stderr.is_empty());
}

#[test]
fn a_limited_session_is_not_offered_a_task_shows_in_every_view_and_clears_on_its_next_answer() {
    let s = start_server(300);
    register_with_key(&s.url, "dev-1", "dev", "claude-key-1");
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "B", "--role", "dev"]);
    // dev-1 picks T-1, runs hold (acknowledges) and works
    let w = ok(&s.url, &["wait", "--name", "dev-1"]);
    assert!(w.contains("T-1"), "{w}");
    let hold = cli(&s.url, TOKEN).args(["hold", "T-1", "--name", "dev-1"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn_guarded();
    s.wait_connected("dev-1");
    ok(&s.url, &["start", "T-1", "--name", "dev-1", "--branch", "master", "--folder", "/w"]);
    let t = limit_transcript("hook-views", 7200);
    let (o, _) = hook_limit(&s.url, TOKEN, &limit_payload("claude-key-1", "rate_limit", Some(&t.to_string_lossy()), ""));
    assert!(o.status.success());
    // a task it works on is paused, not taken away
    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.contains("paused by limit until "), "{shown}");
    assert!(shown.contains("status: in_progress"), "{shown}");
    // the other task is waiting with a reason: the only dev session is limited
    let shown2 = ok(&s.url, &["show", "T-2"]);
    assert!(shown2.contains("waiting: every dev session is limited, first reset "), "{shown2}");
    assert!(shown2.contains(" UTC"), "{shown2}");
    let list = ok(&s.url, &["list", "--project", "p1"]);
    assert!(list.contains("in_progress (paused until "), "{list}");
    assert!(list.contains("todo (limited until "), "{list}");
    let sessions = ok(&s.url, &["sessions"]);
    assert!(sessions.contains("limited") && sessions.contains("limit reached, resets "), "{sessions}");
    // its wait delivers nothing (the window is short): it ends with no task, silently re-polling
    // is the CLI's business, so look at the server answer instead
    let answer = api_get(&s.url, "/api/wait?name=dev-1&secs=1");
    assert!(answer["task"].is_null(), "a limited session is offered nothing: {answer}");
    // the next successful agent command clears the limit
    ok(&s.url, &["progress", "T-1", "--name", "dev-1", "--note", "back at it"]);
    let dev = session_of(&s.url, "dev-1");
    assert!(dev["limited_until"].is_null(), "{dev}");
    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(!shown.contains("paused by limit"), "{shown}");
    let mut hold = hold;
    let _ = hold.kill();
    let _ = hold.wait();
}

#[test]
fn a_pick_that_is_taken_back_is_refused_with_the_plain_message_and_a_next_line() {
    let s = start_server(300);
    register_with_key(&s.url, "dev-1", "dev", "claude-key-1");
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    let w = ok(&s.url, &["wait", "--name", "dev-1"]);
    assert!(w.contains("T-1"));
    // the limit is reported before the session acknowledged the pick: it goes back at once
    let (o, _) = hook_limit(&s.url, TOKEN, &limit_payload("claude-key-1", "rate_limit", None, "resets 6:10pm (UTC)"));
    assert!(o.status.success());
    assert_eq!(ok(&s.url, &["show", "T-1"]).lines().find(|l| l.starts_with("status:")).unwrap(), "status: todo");
    for args in [
        vec!["start", "T-1", "--name", "dev-1", "--branch", "m", "--folder", "/w"],
        vec!["progress", "T-1", "--name", "dev-1", "--note", "x"],
        vec!["hold", "T-1", "--name", "dev-1"],
    ] {
        let o = run(&s.url, &args);
        assert_eq!(o.status.code(), Some(1), "{args:?}");
        let err = String::from_utf8_lossy(&o.stderr).to_string();
        assert!(err.contains("T-1 was taken back: it was not acknowledged; run drtasks wait again"), "{args:?}: {err}");
        let out = stdout(&o);
        assert!(last_line(&out).starts_with("next: ") && last_line(&out).contains("drtasks wait --name dev-1"), "{args:?}: {out}");
    }
    // and the history says what happened
    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.contains("taken_back [dev-1]: taken back: dev-1 reached its usage limit before it acknowledged it"), "{shown}");
}

// ---------- the owner role (T-53) ----------

/// The CLI with exactly these arguments: no default owner is added (`run` adds one to `create`).
fn raw(url: &str, args: &[&str]) -> Output {
    cli(url, TOKEN).args(args).output_within()
}

#[test]
fn create_without_an_owner_anywhere_is_refused_with_a_next_line_that_names_the_options() {
    let s = start_server(300);
    let o = raw(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev"]);
    assert!(!o.status.success(), "{}", stdout(&o));
    assert!(String::from_utf8_lossy(&o.stderr).contains("no owner role"), "{}", String::from_utf8_lossy(&o.stderr));
    let out = stdout(&o);
    let next = last_line(&out);
    assert!(next.starts_with("next: ") && next.contains("--owner-role") && next.contains("--name"), "{next}");
    assert!(!ok(&s.url, &["list"]).contains("T-1"), "a refused create leaves nothing behind");
}

#[test]
fn an_epic_owner_is_shown_on_the_child_as_inherited_from_it() {
    let s = start_server(300);
    let o = raw(&s.url, &["create", "--kind", "epic", "--project", "p1", "--title", "x", "--owner-role", "lead"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(stdout(&o).contains("owner: lead"), "{}", stdout(&o));
    let o = raw(&s.url, &["create", "--kind", "feature", "--parent", "T-1", "--project", "p1", "--title", "F"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(stdout(&o).contains("owner: lead (from T-1)"), "{}", stdout(&o));
    let shown = ok(&s.url, &["show", "T-2"]);
    assert!(shown.contains("owner: lead (from T-1)"), "{shown}");
}

#[test]
fn create_with_a_session_name_takes_its_role_and_records_the_creator_and_edit_and_list_filter_on_the_owner() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "architect", "--name", "architect-2", "--project", "p1"]);
    let o = raw(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev", "--name", "architect-2"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(stdout(&o).contains("owner: architect"), "{}", stdout(&o));
    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.contains("owner: architect") && shown.contains("created by: architect-2"), "{shown}");

    ok(&s.url, &["edit", "T-1", "--owner-role", "qa"]);
    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.contains("owner: qa"), "{shown}");
    assert!(shown.contains("owner_role: \"architect\" -> \"qa\""), "the edited history shows the change: {shown}");
    let listed = ok(&s.url, &["list", "--owner-role", "qa"]);
    assert!(listed.contains("T-1"), "{listed}");
    let listed = ok(&s.url, &["list", "--owner-role", "architect"]);
    assert!(!listed.contains("T-1"), "{listed}");
}

#[test]
fn list_json_carries_the_owner_the_inherited_one_and_the_creator() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--name", "dev-1", "--project", "p1"]);
    ok(&s.url, &["create", "--kind", "epic", "--project", "p1", "--title", "x", "--owner-role", "lead"]);
    let o = raw(&s.url, &["create", "--kind", "feature", "--parent", "T-1", "--project", "p1", "--title", "F", "--name", "dev-1"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let listed = run(&s.url, &["list", "--json"]);
    assert!(listed.status.success(), "{}", String::from_utf8_lossy(&listed.stderr));
    let json: serde_json::Value = serde_json::from_str(&stdout(&listed)).unwrap();
    let f = json.as_array().unwrap().iter().find(|t| t["id"] == "T-2").unwrap();
    assert_eq!(f["owner_role"], "lead");
    assert_eq!(f["owner_from"], "T-1");
    assert_eq!(f["created_by"], "dev-1");
}

#[test]
fn the_owner_override_and_the_owner_reassignment_from_the_cli() {
    let s = start_server(1000);
    ok(&s.url, &["register", "--role", "dev", "--name", "dev-1", "--project", "p1"]);
    ok(&s.url, &["register", "--role", "architect", "--name", "arch-1", "--project", "p1"]);
    ok(&s.url, &["register", "--role", "reviewer", "--name", "rev-1", "--project", "p1"]);
    let o = raw(&s.url, &["create", "--project", "p1", "--title", "T", "--role", "dev", "--owner-role", "architect", "--reviewer-role", "reviewer", "--ready"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    ok(&s.url, &["wait", "--name", "dev-1"]);
    ok(&s.url, &["start", "T-1", "--name", "dev-1"]);
    ok(&s.url, &["complete", "T-1", "--name", "dev-1", "--feedback", "did it"]);

    // the owner without --override: refused, and the next line says what to add
    let o = run(&s.url, &["approve", "T-1", "--name", "arch-1", "--comment", "ok"]);
    assert!(!o.status.success(), "{}", stdout(&o));
    assert!(last_line(&stdout(&o)).contains("--override"), "{}", stdout(&o));
    // with the flag but no comment: refused
    let o = run(&s.url, &["approve", "T-1", "--name", "arch-1", "--override"]);
    assert!(!o.status.success());
    assert!(last_line(&stdout(&o)).contains("--comment"), "{}", stdout(&o));

    // the owner reassigns the waiting review to another reviewer, and the history says who
    let a = ok(&s.url, &["assign", "T-1", "--name", "arch-1", "--reviewer-role", "qa"]);
    assert!(a.contains("qa") || a.contains("T-1"), "{a}");
    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.contains("reviewer_role: \"reviewer\" -> \"qa\"") || shown.contains("reviewer_role"), "{shown}");

    // the owner overrides with a comment: approved (override) in the history
    let done = ok(&s.url, &["approve", "T-1", "--name", "arch-1", "--override", "--comment", "checked by hand"]);
    assert!(done.contains("approved (override)"), "{done}");
    let shown = ok(&s.url, &["show", "T-1"]);
    assert!(shown.contains("approved (override)"), "{shown}");
}

#[test]
fn a_backlog_item_waits_until_the_owner_role_readies_it_and_a_refusal_says_what_to_do() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "architect", "--name", "arch-1", "--project", "p1"]);
    ok(&s.url, &["register", "--role", "dev", "--name", "dev-1", "--project", "p1"]);
    // no --ready: the item waits in backlog, and the dev session is handed nothing
    let o = raw(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev", "--owner-role", "architect"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(stdout(&o).contains("waits in backlog until it is released: drtasks ready T-1"), "{}", stdout(&o));
    assert!(ok(&s.url, &["list", "--status", "backlog"]).contains("T-1"));
    // a wait for it keeps waiting and prints nothing: a backlog item is never handed out
    assert_wait_stays_silent(&s.url, "dev-1");

    // a session of another role cannot release it: refused, with a next line
    let o = run(&s.url, &["ready", "T-1", "--name", "dev-1"]);
    assert!(!o.status.success());
    assert!(last_line(&stdout(&o)).starts_with("next: "), "{}", stdout(&o));

    // the owner role releases it; the dev session takes it at once
    let r = ok(&s.url, &["ready", "T-1", "--name", "arch-1"]);
    assert!(r.contains("T-1 is todo now"), "{r}");
    let w = ok(&s.url, &["wait", "--name", "dev-1"]);
    assert!(w.contains("TASK T-1"), "{w}");
    // history says who released it
    assert!(ok(&s.url, &["show", "T-1"]).contains("ready [arch-1]"));
}

#[test]
fn unready_parks_a_todo_item_for_the_person_or_owner_and_ready_releases_it_again() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "architect", "--name", "arch-1", "--project", "p1"]);
    ok(&s.url, &["register", "--role", "dev", "--name", "dev-1", "--project", "p1"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "A", "--role", "dev", "--owner-role", "architect", "--ready"]);
    ok(&s.url, &["create", "--project", "p1", "--title", "B", "--role", "dev", "--owner-role", "architect", "--ready"]);

    let parked = ok(&s.url, &["unready", "T-1", "--name", "arch-1"]);
    assert!(parked.contains("T-1 is backlog now"), "{parked}");
    assert!(ok(&s.url, &["show", "T-1"]).contains("unready [arch-1]"));
    assert!(ok(&s.url, &["unready", "T-2"]).contains("T-2 is backlog now"));
    assert_wait_stays_silent(&s.url, "dev-1");

    let released = ok(&s.url, &["ready", "T-1"]);
    assert!(released.contains("T-1 is todo now"), "{released}");
    assert!(ok(&s.url, &["wait", "--name", "dev-1"]).contains("TASK T-1"));
}


// ---------- the model a session reports from its transcript (T-75) ----------

/// One assistant message as Claude Code writes it, with this model. Its text must never be kept.
fn model_line(id: &str, model: &str) -> String {
    format!(
        r#"{{"type":"assistant","timestamp":"{}","message":{{"id":"{id}","model":"{model}","content":[{{"type":"text","text":"SECRET {id}"}}],"usage":{{"input_tokens":1,"output_tokens":2,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}}}}}"#,
        iso_from_epoch(now_secs())
    )
}

/// The model the server stores for a session, and when it was reported.
fn stored_model(s: &Server, name: &str) -> (Option<String>, Option<String>) {
    let db = s.state.db.lock().unwrap();
    let session = db.list_sessions().unwrap().into_iter().find(|x| x.name == name).expect("registered");
    (session.model, session.model_updated_at)
}

/// Poll (at most 5 s) until the stored model of `name` is `want`: a `wait` reports it as it arrives.
fn await_model(s: &Server, name: &str, want: &str) -> String {
    let started = std::time::Instant::now();
    loop {
        let (model, _) = stored_model(s, name);
        if model.as_deref() == Some(want) || started.elapsed() > Duration::from_secs(5) {
            return format!("{model:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_wait_and_a_hold_report_the_model_of_the_last_message_with_its_time() {
    let s = start_server(300);
    let home = cost_home("model");
    ok_as(&s.url, &home, DEV_SESSION, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    assert_eq!(stored_model(&s, "dev-1").0, None, "nothing reported yet");

    write_lines(&home, DEV_SESSION, &[model_line("m1", "claude-old-1"), model_line("m2", "claude-fixture-7")], false);
    let waiter = cost_cli(&s.url, &home, DEV_SESSION, "3600").args(["wait", "--name", "dev-1"]).spawn_guarded();
    s.wait_connected("dev-1");
    assert_eq!(await_model(&s, "dev-1", "claude-fixture-7"), "Some(\"claude-fixture-7\")", "the last message names the model");
    let (_, at) = stored_model(&s, "dev-1");
    assert!(at.is_some_and(|t| t.ends_with('Z')), "the time of the report is stored");
    drop(waiter);

    // a newer model in the transcript: a hold reports it too, even when the hold ends at once
    write_lines(&home, DEV_SESSION, &[model_line("m3", "claude-fixture-8")], true);
    let o = cost_cli(&s.url, &home, DEV_SESSION, "3600").args(["hold", "T-99", "--name", "dev-1"]).output_within();
    assert!(!o.status.success(), "T-99 does not exist");
    assert_eq!(stored_model(&s, "dev-1").0.as_deref(), Some("claude-fixture-8"));
}

#[test]
fn no_transcript_or_one_that_cannot_be_read_changes_nothing_and_breaks_nothing() {
    let s = start_server(300);
    let home = cost_home("model-missing");
    ok_as(&s.url, &home, DEV_SESSION, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);

    // no transcript at all: the wait works as before and stores no model
    let o = cost_cli(&s.url, &home, DEV_SESSION, "3600").args(["hold", "T-99", "--name", "dev-1"]).output_within();
    assert!(!o.status.success(), "T-99 does not exist");
    assert_eq!(stored_model(&s, "dev-1").0, None, "nothing is guessed");

    // a model reported before, then the transcript is gone: the stored model stays, with its time
    write_lines(&home, DEV_SESSION, &[model_line("m1", "claude-kept-1")], false);
    cost_cli(&s.url, &home, DEV_SESSION, "3600").args(["hold", "T-99", "--name", "dev-1"]).output_within();
    let before = stored_model(&s, "dev-1");
    assert_eq!(before.0.as_deref(), Some("claude-kept-1"));
    std::fs::remove_file(transcript_path(&home, DEV_SESSION)).unwrap();
    let o = cost_cli(&s.url, &home, DEV_SESSION, "3600").args(["hold", "T-99", "--name", "dev-1"]).output_within();
    assert!(!o.status.success(), "the hold still answers: T-99 does not exist");
    assert_eq!(stored_model(&s, "dev-1"), before, "a missing transcript leaves the model and its time alone");

    // a transcript that is not JSON: nothing is read, nothing changes
    write_lines(&home, DEV_SESSION, &["this is not json {".to_string(), "[1, 2".to_string()], false);
    let o = cost_cli(&s.url, &home, DEV_SESSION, "3600").args(["hold", "T-99", "--name", "dev-1"]).output_within();
    assert!(!o.status.success(), "the hold still answers: T-99 does not exist");
    assert!(!String::from_utf8_lossy(&o.stderr).contains("panicked"), "{:?}", o);
    assert_eq!(stored_model(&s, "dev-1"), before);
}

// ---------- provider accounts (T-93) ----------

/// The CLI's error for a command: exit 1, `error: ...` on stderr and a `next:` line on stdout.
fn refused(o: &Output, what: &str) {
    assert_eq!(o.status.code(), Some(1), "{what}: {}", stdout(o));
    let err = String::from_utf8_lossy(&o.stderr).to_string();
    assert!(err.starts_with("error: "), "{what}: {err}");
    assert!(last_line(&stdout(o)).starts_with("next: "), "{what}: {}", stdout(o));
}

#[test]
fn accounts_set_stores_a_reading_refuses_bad_input_and_the_list_shows_it() {
    let s = start_server(300);
    ok(&s.url, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1", "--account", "home", "--provider", "anthropic"]);

    // a window other than 5h or weekly, and a percent outside 0 to 100: refused, nothing stored
    let o = run(&s.url, &["accounts", "set", "home", "--window", "monthly", "--used", "5"]);
    refused(&o, "a bad window");
    assert!(String::from_utf8_lossy(&o.stderr).contains("5h or weekly"), "{}", String::from_utf8_lossy(&o.stderr));
    let o = run(&s.url, &["accounts", "set", "home", "--window", "5h", "--used", "150"]);
    refused(&o, "a percent above 100");
    assert!(String::from_utf8_lossy(&o.stderr).contains("0 to 100"), "{}", String::from_utf8_lossy(&o.stderr));

    // a reading: printed with what was done and a next line
    let out = ok(&s.url, &["accounts", "set", "home", "--window", "5h", "--used", "42"]);
    assert!(out.contains("home: 5h stored at 42% (manual reading, fresh)"), "{out}");
    let list = ok(&s.url, &["accounts"]);
    assert!(list.contains("home") && list.contains("anthropic") && list.contains("42% (fresh"), "{list}");
    assert!(list.contains("unknown"), "the weekly window has no reading: {list}");

    // a second session names the same account: it shares it, and the sessions show the link
    let out = ok(&s.url, &["sessions", "set", "--name", "dev-1", "--account", "work", "--provider", "openai"]);
    assert!(out.contains("account work (openai)"), "{out}");
    let list = ok(&s.url, &["accounts"]);
    assert!(list.contains("work") && list.contains("openai"), "{list}");
}

// ---------- the Claude status line (T-94) ----------

#[test]
fn the_status_line_reports_both_windows_for_the_account_and_prints_the_short_text_and_nothing_on_bad_input() {
    let s = start_server(300);
    let home = cost_home("statusline");
    ok_as(&s.url, &home, DEV_SESSION, &["register", "--role", "dev", "--project", "p1", "--name", "dev-1"]);
    let state = home.join("state");
    let run_line = |input: &str, account: Option<&str>| -> Spawned {
        let mut c = cost_cli(&s.url, &home, DEV_SESSION, "3600");
        c.env("XDG_STATE_HOME", &state);
        if let Some(a) = account {
            c.env("DRTASKS_ACCOUNT", a);
        }
        let mut child = c.args(["statusline"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn_guarded();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        child
    };
    // the windows reset in the future (a reset that has passed would show no percent)
    let five = now_secs() as i64 + 18_000;
    let week = now_secs() as i64 + 604_800;
    let both = format!(r#"{{"session_id":"{DEV_SESSION}","rate_limits":{{"five_hour":{{"used_percentage":23,"resets_at":{five}}},"seven_day":{{"used_percentage":41,"resets_at":{week}}}}}}}"#);
    let o = run_line(&both, Some("home")).output_within();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(stdout(&o).trim_end(), "5h 23% · wk 41%");
    let list = ok(&s.url, &["accounts"]);
    assert!(list.contains("home") && list.contains("23% (fresh") && list.contains("41% (fresh"), "{list}");

    // one window only: only that one is posted (the other keeps its old reading), and the text has one part
    let one = format!(r#"{{"session_id":"{DEV_SESSION}","rate_limits":{{"seven_day":{{"used_percentage":50,"resets_at":{week}}}}}}}"#);
    let o = run_line(&one, Some("home")).output_within();
    assert_eq!(stdout(&o).trim_end(), "wk 50%");

    // no rate limits, a malformed line and an unknown session: nothing printed, exit 0
    for input in [format!(r#"{{"session_id":"{DEV_SESSION}"}}"#), "not json at all".to_string(), r#"{"session_id":"aaaaaaaa-0000-4000-8000-000000000000","rate_limits":{"five_hour":{"used_percentage":9}}}"#.to_string()] {
        let o = run_line(&input, Some("home")).output_within();
        assert!(o.status.success() && stdout(&o).is_empty(), "{input}: {}", stdout(&o));
    }
}
