//! Tells the databases of a program that a file has a new version, where there is one thread and no other process.
//!
//! Who commits still has locks, so the databases hear of it later: when the program asks if there is a change.

use std::sync::{Arc, Mutex, PoisonError, Weak};

use crate::db::CommitListener;
use crate::error::Error;

type OnChange = Arc<dyn Fn() + Send + Sync>;

/// What to call, because of commits since the last call of [`deliver`].
static CHANGED: Mutex<Vec<Weak<dyn Fn() + Send + Sync>>> = Mutex::new(Vec::new());

fn take() -> Vec<Weak<dyn Fn() + Send + Sync>> {
    core::mem::take(&mut *CHANGED.lock().unwrap_or_else(PoisonError::into_inner))
}

/// Tells the databases of all commits until now.
pub(crate) fn deliver() {
    for on_change in take().iter().filter_map(Weak::upgrade) {
        on_change(); // Throws
    }
}

/// `util::normalize_dir(path)`: a path to which the name of a file can be appended.
pub(crate) fn normalize_dir(path: &[u8]) -> Vec<u8> {
    let slash: &[u8] = if path.is_empty() || path.ends_with(b"/") { b"" } else { b"/" };
    [path, slash].concat()
}

pub(crate) struct ExternalCommitHelper {
    on_change: OnChange,
}

impl ExternalCommitHelper {
    pub(crate) fn new(_path: &[u8], _fallback_path: &[u8], on_change: OnChange) -> Result<Self, Error> {
        Ok(ExternalCommitHelper { on_change })
    }

    pub(crate) fn notify_others(&self) {
        let mut changed = CHANGED.lock().unwrap_or_else(PoisonError::into_inner);
        // A program that only writes never asks for changes.
        changed.retain(|known| known.strong_count() > 0);
        let on_change = Arc::downgrade(&self.on_change);
        if !changed.iter().any(|known| known.ptr_eq(&on_change)) {
            changed.push(on_change);
        }
    }
}

impl CommitListener for ExternalCommitHelper {
    fn on_commit(&self) {
        self.notify_others();
    }
}
