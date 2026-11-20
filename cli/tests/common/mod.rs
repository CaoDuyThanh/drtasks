#![allow(dead_code)] // each test program uses a different part of this module
//! Shared by the CLI test programs (`mod common;`). No test may wait forever for a spawned
//! `drtasks` process: a `wait` or `hold` whose task never comes, or a hung child, makes the test
//! FAIL after `DEADLINE` with the command line it was waiting for, and the child is killed.

/// The shared start rule (retry on ETXTBSY) and the fake-script writer: the same file as the CLI uses.
#[allow(dead_code)]
#[path = "../../src/launch.rs"]
pub mod launch;

use std::io::Read;
use std::ops::{Deref, DerefMut};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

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
