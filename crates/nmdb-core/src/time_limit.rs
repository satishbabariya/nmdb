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

thread_local! {
    static END: Cell<Option<Instant>> = const { Cell::new(None) };
    /// The steps until the next look at the clock. It is not together with the end, because each step changes it.
    static LEFT: Cell<usize> = const { Cell::new(usize::MAX) };
}

/// Runs `body`. The queries in it fail when this time is over. A limit from outside of this still holds.
pub(crate) fn with_time_limit<R>(limit: Duration, body: impl FnOnce() -> R) -> R {
    // A limit that is too large for the clock is none.
    with_end(Instant::now().checked_add(limit).into_iter().chain(END.get()).min(), body)
}

/// Runs `body`, which is not for the one who set the limit, and must not fail because of it.
pub(crate) fn without_time_limit<R>(body: impl FnOnce() -> R) -> R {
    with_end(None, body)
}

fn with_end<R>(end: Option<Instant>, body: impl FnOnce() -> R) -> R {
    struct Restore(Option<Instant>);
    impl Drop for Restore {
        fn drop(&mut self) {
            END.set(self.0);
            // The next step finds out how many there are.
            LEFT.set(0);
        }
    }
    let _restore = Restore(END.get());
    END.set(end);
    LEFT.set(0);
    body()
}

/// Whether the time of this thread is over.
pub(crate) fn is_over() -> bool {
    END.get().is_some_and(|end| Instant::now() >= end)
}

/// A query did this much work. Throws if its time is over.
#[inline]
pub(crate) fn step(work: usize) {
    match LEFT.get().checked_sub(work) {
        Some(left) => LEFT.set(left),
        None => look(), // Throws
    }
}

#[cold]
fn look() {
    if is_over() {
        Error::new(Class::RuntimeError, code::ExecutionTimeLimitExceeded, b"The query takes too long").throw();
    }
    LEFT.set(if END.get().is_some() { STEPS } else { usize::MAX });
}

/// A query looks at a text or binary of this length. A short one does not count: it is one of many in something that does.
#[inline]
pub(crate) fn step_bytes(len: usize) {
    if len >= BYTES {
        step(len / BYTES); // Throws
    }
}

/// Whether a search for something of `len` bytes in a text can take long, so that it has to count its steps. For most texts it is faster not to.
#[inline]
pub(crate) fn is_long_search(text: &[u8], len: usize) -> bool {
    text.len().saturating_mul(len) >= STEPS * BYTES
}

/// A query compares two values, which can be many times as many as there are in the database.
#[cfg(not(test))]
#[inline]
pub(crate) fn step_values(a: &Mixed, b: &Mixed) {
    let len = |value: &Mixed| match value {
        Mixed::String(bytes) | Mixed::Binary(bytes) => bytes.len(),
        _ => 0,
    };
    step(1 + len(a).min(len(b)) / BYTES); // Throws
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
            assert!(without_time_limit(work).is_ok());
            work().unwrap_err()
        });
        assert_eq!(error.code(), code::ExecutionTimeLimitExceeded);
        assert!(!is_over() && work().is_ok());
        assert!(with_time_limit(Duration::MAX, work).is_ok());
        assert!(attempt(|| with_time_limit(Duration::ZERO, || step(1))).is_err());
        assert!(work().is_ok());
    }
}
