//! Starting programs, and the fake scripts the tests write (T-107).
//!
//! Why: a test writes a script and runs it while another thread of the same process forks. The child of
//! that fork holds the script's write descriptor until it execs, and a file that is open for writing cannot
//! be executed: the exec fails with ETXTBSY ("Text file busy"). So every start goes through `output` or
//! `spawn` here, which retries while the error is ETXTBSY (a short, bounded wait); any other error is returned
//! at once. A test script is written by `write_script`: written, synced and closed before anything runs it.
//! The CLI and the integration tests both include this file, so there is one copy of the rule.

use std::io;
#[cfg(test)]
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Output};
use std::sync::{RwLock, RwLockReadGuard};
use std::time::Duration;

/// "Text file busy" on Linux and macOS.
pub const ETXTBSY: i32 = 26;
/// Starts tried in all, and the pause before the n-th retry (n × SPAWN_PAUSE): under one second in all.
pub const SPAWN_ATTEMPTS: u32 = 10;
pub const SPAWN_PAUSE: Duration = Duration::from_millis(20);

/// The starts of this process and the writes of fake scripts (T-107). A start forks, and the child of a fork
/// holds every descriptor the process has open at that moment, a script's write descriptor included, until
/// it execs. So a script is written only while no start is in progress, and no start begins while a script is
/// open for writing: the start of a script is never refused with ETXTBSY because of a sibling test's fork.
static STARTS: RwLock<()> = RwLock::new(());

/// Shared: a start is in progress. Taken by every start below.
fn start_guard() -> RwLockReadGuard<'static, ()> {
    STARTS.read().unwrap_or_else(|e| e.into_inner())
}

/// Calls `f` until it succeeds, fails with an error that is not ETXTBSY, or has been called `attempts` times
/// (the last error is returned then). Between two calls it sleeps `pause` times the number of calls so far.
pub fn retry_busy<T>(attempts: u32, pause: Duration, mut f: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut tried: u32 = 0;
    loop {
        tried += 1;
        match f() {
            Err(e) if e.raw_os_error() == Some(ETXTBSY) && tried < attempts => std::thread::sleep(pause * tried),
            other => return other,
        }
    }
}

/// `Command::output`, with the start retried while the program's file is busy.
pub fn output(cmd: &mut Command) -> io::Result<Output> {
    let _start = start_guard();
    retry_busy(SPAWN_ATTEMPTS, SPAWN_PAUSE, || cmd.output())
}

/// `Command::status`, with the start retried while the program's file is busy.
#[allow(dead_code)]
pub fn status(cmd: &mut Command) -> io::Result<ExitStatus> {
    let _start = start_guard();
    retry_busy(SPAWN_ATTEMPTS, SPAWN_PAUSE, || cmd.status())
}

/// `Command::spawn`, with the start retried while the program's file is busy (the integration tests use it).
#[allow(dead_code)]
pub fn spawn(cmd: &mut Command) -> io::Result<Child> {
    let _start = start_guard();
    retry_busy(SPAWN_ATTEMPTS, SPAWN_PAUSE, || cmd.spawn())
}

/// Writes a fake script and makes it executable. The file is closed before this returns, so no process
/// of this test holds it for writing when it is run.
#[cfg(test)]
pub fn write_script(path: &Path, text: &str) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    // exclusive: no start of this process may fork while the file is open for writing
    let _exclusive = STARTS.write().unwrap_or_else(|e| e.into_inner());
    let mut file = std::fs::File::create(path)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}
