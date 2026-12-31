//! A limit for the time that queries take. C++ has none.
//!
//! What a query does many times calls [`step`]. That only counts down, and looks at the clock now and then. Without a limit, as in the
//! C API, nothing else happens.

use std::cell::Cell;
use std::time::{Duration, Instant};

use crate::error::{Class, Error};
use crate::error_codes::code;
#[cfg(not(test))]
use crate::types::Mixed;

/// How many steps there are between two looks at the clock. A step is less than a microsecond.
const STEPS: usize = 1 << 12;
/// How many bytes of a text or binary count as a step.
const BYTES: usize = 256;

#[derive(Clone, Copy)]
struct Limit {
    end: Option<Instant>,
    /// The steps until the next look at the clock
    left: usize,
}

thread_local! {
    static LIMIT: Cell<Limit> = const { Cell::new(Limit { end: None, left: usize::MAX }) };
}

/// Runs `body`. The queries in it fail when this time is over. A limit from outside of this still holds.
pub(crate) fn with_time_limit<R>(limit: Duration, body: impl FnOnce() -> R) -> R {
    struct Restore(Limit);
    impl Drop for Restore {
        fn drop(&mut self) {
            LIMIT.set(self.0);
        }
    }
    let outer = LIMIT.get();
    // A limit that is too large for the clock is none.
    let end = Instant::now().checked_add(limit).into_iter().chain(outer.end).min();
    let _restore = Restore(outer);
    LIMIT.set(Limit { end, left: 0 });
    body()
}

/// Whether the time of this thread is over.
pub(crate) fn is_over() -> bool {
    LIMIT.get().end.is_some_and(|end| Instant::now() >= end)
}

/// A query did this much work. Throws if its time is over.
#[inline]
pub(crate) fn step(work: usize) {
    let limit = LIMIT.get();
    match limit.left.checked_sub(work) {
        Some(left) => LIMIT.set(Limit { left, ..limit }),
        None => look(limit), // Throws
    }
}

#[cold]
fn look(limit: Limit) {
    if is_over() {
        Error::new(Class::RuntimeError, code::ExecutionTimeLimitExceeded, b"The query takes too long").throw();
    }
    LIMIT.set(Limit { left: if limit.end.is_some() { STEPS } else { usize::MAX }, ..limit });
}

/// A query looks at a text or binary of this length.
#[inline]
pub(crate) fn step_bytes(len: usize) {
    step(1 + len / BYTES); // Throws
}

/// A query compares two values.
#[cfg(not(test))]
#[inline]
pub(crate) fn step_values(a: &Mixed, b: &Mixed) {
    let len = |value: &Mixed| match value {
        Mixed::String(bytes) | Mixed::Binary(bytes) => bytes.len(),
        _ => 0,
    };
    step_bytes(len(a).min(len(b))); // Throws
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::attempt;

    fn work() -> Result<(), Error> {
        attempt(|| (0..10 * STEPS).for_each(|_| step(1)))
    }

    #[test]
    fn a_limit_ends_with_its_body() {
        assert!(work().is_ok());
        let error = with_time_limit(Duration::ZERO, || {
            // One from inside does not give more time.
            with_time_limit(Duration::MAX, || assert!(work().is_err()));
            work().unwrap_err()
        });
        assert_eq!(error.code(), code::ExecutionTimeLimitExceeded);
        assert!(!is_over() && work().is_ok());
        assert!(with_time_limit(Duration::MAX, work).is_ok());
        assert!(attempt(|| with_time_limit(Duration::ZERO, || step(1))).is_err());
        assert!(work().is_ok());
    }
}
