//! Output that survives a closed pipe.
//!
//! `println!` panics when stdout is closed early (`drtasks wait ... | head -1`). A closed pipe only
//! means the reader is gone, so we stop printing and let the command finish with the status it
//! would have had. Every other write error is still reported.

use std::cell::RefCell;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

static STDOUT_CLOSED: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// While `Some`, `line` collects the text instead of printing it: `drtasks mcp` runs the CLI
    /// commands in-process and returns their output as the tool result, and its stdout must carry
    /// nothing but protocol messages.
    static CAPTURE: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// From now on `line` collects text instead of writing to stdout (on this thread).
pub fn capture_start() {
    CAPTURE.with(|c| *c.borrow_mut() = Some(String::new()));
}

/// Stop capturing and return what was collected.
pub fn capture_take() -> String {
    CAPTURE.with(|c| c.borrow_mut().take().unwrap_or_default())
}

/// Whether output is being captured (the process is serving MCP: stdin and stdout are the protocol).
pub fn capturing() -> bool {
    CAPTURE.with(|c| c.borrow().is_some())
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Written,
    /// The reader of the pipe is gone (EPIPE).
    PipeClosed,
    /// Any other write error, with its message.
    Failed(String),
}

/// Write `text` and a newline, then flush.
pub fn emit(w: &mut dyn Write, text: &str) -> Outcome {
    let result = w
        .write_all(text.as_bytes())
        .and_then(|_| w.write_all(b"\n"))
        .and_then(|_| w.flush());
    match result {
        Ok(()) => Outcome::Written,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Outcome::PipeClosed,
        Err(e) => Outcome::Failed(e.to_string()),
    }
}

/// Print a line to stdout. After the pipe closed, further lines are dropped silently.
pub fn line(text: &str) {
    let captured = CAPTURE.with(|c| match c.borrow_mut().as_mut() {
        Some(buf) => {
            buf.push_str(text);
            buf.push('\n');
            true
        }
        None => false,
    });
    if captured {
        return;
    }
    if STDOUT_CLOSED.load(Ordering::Relaxed) {
        return;
    }
    match emit(&mut io::stdout().lock(), text) {
        Outcome::Written => {}
        Outcome::PipeClosed => STDOUT_CLOSED.store(true, Ordering::Relaxed),
        Outcome::Failed(msg) => {
            err_line(&format!("error: cannot write to stdout: {msg}"));
            std::process::exit(1);
        }
    }
}

/// Print a line to stderr. Never panics; a stderr that cannot be written has no better channel.
pub fn err_line(text: &str) {
    let _ = emit(&mut io::stderr().lock(), text);
}

/// `println!` replacement: `outln!()` or `outln!("format {}", args)`.
macro_rules! outln {
    () => {
        $crate::out::line("")
    };
    ($($arg:tt)*) => {
        $crate::out::line(&format!($($arg)*))
    };
}

/// `eprintln!` replacement.
macro_rules! errln {
    ($($arg:tt)*) => {
        $crate::out::err_line(&format!($($arg)*))
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FailWith(io::ErrorKind);
    impl Write for FailWith {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(self.0, "boom"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::new(self.0, "boom"))
        }
    }

    #[test]
    fn writes_text_and_newline_unchanged() {
        let mut buf: Vec<u8> = Vec::new();
        assert_eq!(emit(&mut buf, "a\nb ✓"), Outcome::Written);
        assert_eq!(buf, "a\nb ✓\n".as_bytes());
        let mut buf: Vec<u8> = Vec::new();
        assert_eq!(emit(&mut buf, ""), Outcome::Written);
        assert_eq!(buf, b"\n");
    }

    #[test]
    fn broken_pipe_is_not_an_error() {
        assert_eq!(
            emit(&mut FailWith(io::ErrorKind::BrokenPipe), "x"),
            Outcome::PipeClosed
        );
    }

    #[test]
    fn other_write_errors_are_still_reported() {
        match emit(&mut FailWith(io::ErrorKind::PermissionDenied), "x") {
            Outcome::Failed(msg) => assert!(msg.contains("boom"), "{msg}"),
            other => panic!("expected Failed, got {other:?}"),
        }
    }
}
