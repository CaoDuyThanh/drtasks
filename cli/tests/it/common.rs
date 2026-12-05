#![allow(dead_code)] // each test program uses a different part of this module
//! Shared by the CLI integration test crate. No test may wait forever for a spawned
//! `drtasks` process: a `wait` or `hold` whose task never comes, or a hung child, makes the test
//! FAIL after `DEADLINE` with the command line it was waiting for, and the child is killed.

/// The shared start rule (retry on ETXTBSY) and the fake-script writer: the same file as the CLI uses.
#[allow(dead_code)]
#[path = "../../src/launch.rs"]
pub mod launch;

use std::io::Read;
use std::ops::{Deref, DerefMut};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::path::PathBuf;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use drtasks_server::app::{router, AppState};
use drtasks_server::db::Db;

/// The longest a test waits for one spawned `drtasks` command to end.
pub const DEADLINE: Duration = Duration::from_secs(20);

/// The command line, for a message: the program's file name and its arguments.
fn describe(cmd: &Command) -> String {
    let mut s = cmd.get_program().to_string_lossy().rsplit('/').next().unwrap_or("").to_string();
    for a in cmd.get_args() {
        s.push(' ');
        s.push_str(&a.to_string_lossy());
    }
    s
}

pub fn last_line(s: &str) -> &str {
    s.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("")
}

pub struct TestServer {
    pub url: String,
    pub state_home: PathBuf,
    pub clock: std::sync::Arc<drtasks_server::clock::Clock>,
    pub state: AppState,
}

pub fn start_server(token: &str, wait_ms: u64) -> TestServer {
    start_server_with_db_factory(|| Db::open(":memory:").unwrap(), token, wait_ms)
}

pub fn start_server_with_db(db: Db, token: &str, wait_ms: u64) -> TestServer {
    start_server_with_db_factory(move || db, token, wait_ms)
}

fn start_server_with_db_factory(
    make_db: impl FnOnce() -> Db + Send + 'static,
    token: &str,
    wait_ms: u64,
) -> TestServer {
    let token = token.to_string();
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let db = make_db();
            let clock = db.clock();
            let state = AppState::new(
                db,
                token,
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
    TestServer {
        state_home: state_home(&url),
        url,
        clock,
        state,
    }
}

pub fn state_home(url: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "drtasks-cli-test-state-{}-{}",
        std::process::id(),
        url.rsplit(':').next().unwrap_or("server")
    ))
}

impl Drop for TestServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.state_home);
    }
}

impl TestServer {
    /// Wait for an open wait/hold connection before checking server-side state.
    pub fn wait_connected(&self, name: &str) {
        for _ in 0..1000 {
            if !self.state.live.connected().is_empty() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("{name} never opened its connection");
    }

    /// Advance the server clock and run one ping check.
    pub fn pass(&self, secs: f64) -> usize {
        self.clock.advance(secs);
        self.state.ping_tick()
    }
}

fn drain<R: Read + Send + 'static>(mut pipe: R) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = pipe.read_to_end(&mut buf);
        buf
    })
}

/// Waits for a child that has piped stdout and stderr, at most `DEADLINE`. At the deadline the
/// child is killed and the test fails, naming the command and what it printed so far.
fn collect(mut child: Child, what: &str) -> Output {
    let out = drain(child.stdout.take().expect("stdout is piped"));
    let err = drain(child.stderr.take().expect("stderr is piped"));
    let started = Instant::now();
    let status = loop {
        match child.try_wait().expect("try_wait") {
            Some(status) => break status,
            None if started.elapsed() >= DEADLINE => {
                let _ = child.kill();
                let _ = child.wait();
                let stdout = String::from_utf8_lossy(&out.join().unwrap_or_default()).into_owned();
                let stderr = String::from_utf8_lossy(&err.join().unwrap_or_default()).into_owned();
                panic!(
                    "`{what}` did not end within {} s and was killed: it was waiting for an \
                     answer that never came (a wait or hold for a task that was never handed out, or a \
                     hung command).\nstdout so far: {stdout:?}\nstderr so far: {stderr:?}",
                    DEADLINE.as_secs()
                );
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    Output {
        status,
        stdout: out.join().expect("stdout reader"),
        stderr: err.join().expect("stderr reader"),
    }
}

/// `Command::output`, with the deadline. Use it for every `drtasks` command a test runs to the end.
pub trait CommandWithin {
    fn output_within(&mut self) -> Output;
    /// Spawn it; the process is killed when the guard is dropped, even if the test fails first.
    fn spawn_guarded(&mut self) -> Spawned;
}

impl CommandWithin for Command {
    fn output_within(&mut self) -> Output {
        let what = describe(self);
        let child = launch::spawn(self.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()))
            .unwrap_or_else(|e| panic!("cannot start `{what}`: {e}"));
        collect(child, &what)
    }

    fn spawn_guarded(&mut self) -> Spawned {
        let what = describe(self);
        // stdout and stderr are always piped, so that `output_within` can collect them
        let child = launch::spawn(self.stdout(Stdio::piped()).stderr(Stdio::piped()))
            .unwrap_or_else(|e| panic!("cannot start `{what}`: {e}"));
        Spawned { child: Some(child), what }
    }
}

/// A spawned process, killed and reaped on drop. It has the methods of `Child` (through `Deref`).
pub struct Spawned {
    child: Option<Child>,
    what: String,
}

impl Spawned {
    /// Waits for the process to end (at most `DEADLINE`) and returns what it printed. The process
    /// must have been spawned with piped stdout and stderr (`stdout(piped)` and `stderr(piped)`).
    pub fn output_within(mut self) -> Output {
        let child = self.child.take().expect("not yet waited for");
        collect(child, &self.what)
    }

    /// Waits for the process to end, at most `DEADLINE`, and returns its status.
    pub fn wait_within(&mut self) -> ExitStatus {
        let started = Instant::now();
        let child = self.child.as_mut().expect("not yet waited for");
        loop {
            if let Some(status) = child.try_wait().expect("try_wait") {
                return status;
            }
            if started.elapsed() >= DEADLINE {
                let _ = child.kill();
                let _ = child.wait();
                panic!("`{}` did not end within {} s and was killed", self.what, DEADLINE.as_secs());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Deref for Spawned {
    type Target = Child;
    fn deref(&self) -> &Child {
        self.child.as_ref().expect("not yet waited for")
    }
}

impl DerefMut for Spawned {
    fn deref_mut(&mut self) -> &mut Child {
        self.child.as_mut().expect("not yet waited for")
    }
}

impl Drop for Spawned {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
