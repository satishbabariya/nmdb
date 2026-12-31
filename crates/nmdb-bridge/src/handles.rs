//! Numbers for the stores, which other languages can keep.
//!
//! A number that is wrong or of a closed store gives an error. A pointer would be undefined behaviour then.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use nmdb::ErrorKind;

use crate::{Error, Result, Store};

/// The stores with their numbers, and the last number.
static STORES: Mutex<(BTreeMap<u64, Arc<Store>>, u64)> = Mutex::new((BTreeMap::new(), 0));

fn stores() -> MutexGuard<'static, (BTreeMap<u64, Arc<Store>>, u64)> {
    STORES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Opens a store, and returns its number.
pub fn open(message: &[u8]) -> Result<u64> {
    let store = Arc::new(Store::open(message)?);
    let (stores, last) = &mut *stores();
    *last += 1;
    stores.insert(*last, store);
    Ok(*last)
}

/// The store with a number.
pub fn get(number: u64) -> Result<Arc<Store>> {
    stores().0.get(&number).cloned().ok_or_else(|| Error::new(ErrorKind::NotAllowed, "The database is closed"))
}

/// Closes a store. If another thread reads or writes now, that goes on, and the file is closed after it.
pub fn close(number: u64) {
    // The store waits for its thread, which can need the lock.
    let store = stores().0.remove(&number);
    drop(store);
}

/// Runs `body`. A panic is an error, because it must not go on in another language.
pub fn guarded<T>(body: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)).unwrap_or_else(|panic| {
        let text = panic.downcast_ref::<String>().map(String::as_str).or_else(|| panic.downcast_ref::<&str>().copied());
        Err(Error::new(ErrorKind::Other, format!("There is a mistake in nmdb: {}", text.unwrap_or("it has no text"))))
    })
}
