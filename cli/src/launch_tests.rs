//! The retry rule of `launch::retry_busy` (T-107): only ETXTBSY is retried, and only up to the limit.

use crate::launch::{retry_busy, ETXTBSY};
use std::cell::Cell;
use std::io;
use std::time::Duration;

fn busy() -> io::Error {
    io::Error::from_raw_os_error(ETXTBSY)
}

#[test]
fn a_busy_file_is_retried_until_the_start_works() {
    let calls = Cell::new(0);
    let r = retry_busy(5, Duration::ZERO, || {
        calls.set(calls.get() + 1);
        if calls.get() < 3 { Err(busy()) } else { Ok("started") }
    });
    assert_eq!(r.unwrap(), "started");
    assert_eq!(calls.get(), 3, "two failures, then the start works");
}

#[test]
fn a_busy_file_is_retried_at_most_the_limit_and_the_last_error_is_returned() {
    let calls = Cell::new(0);
    let r: io::Result<()> = retry_busy(4, Duration::ZERO, || {
        calls.set(calls.get() + 1);
        Err(busy())
    });
    assert_eq!(calls.get(), 4, "exactly the limit, no more");
    assert_eq!(r.unwrap_err().raw_os_error(), Some(ETXTBSY));
}

#[test]
fn a_limit_of_one_means_no_retry() {
    let calls = Cell::new(0);
    let r: io::Result<()> = retry_busy(1, Duration::ZERO, || {
        calls.set(calls.get() + 1);
        Err(busy())
    });
    assert!(r.is_err());
    assert_eq!(calls.get(), 1);
}

#[test]
fn any_other_error_is_not_retried() {
    let calls = Cell::new(0);
    let r: io::Result<()> = retry_busy(10, Duration::ZERO, || {
        calls.set(calls.get() + 1);
        Err(io::Error::new(io::ErrorKind::NotFound, "no such file"))
    });
    assert_eq!(r.unwrap_err().kind(), io::ErrorKind::NotFound);
    assert_eq!(calls.get(), 1, "a missing program is reported at once");
}

#[test]
fn a_success_is_not_retried() {
    let calls = Cell::new(0);
    let r = retry_busy(10, Duration::ZERO, || {
        calls.set(calls.get() + 1);
        Ok(7)
    });
    assert_eq!(r.unwrap(), 7);
    assert_eq!(calls.get(), 1);
}
