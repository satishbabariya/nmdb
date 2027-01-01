//! The functions of `include/nmdb.h`, which Swift calls. All that they do is in `nmdb-bridge`.

#![deny(unsafe_op_in_unsafe_fn, clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use core::ffi::c_void;
use core::ptr;
use std::sync::Arc;

use nmdb_bridge::handles::{self, guarded};
use nmdb_bridge::{Answer, Error, Result, Writer};

/// Bytes that the caller owns. It gives them back to [`nmdb_free`].
#[repr(C)]
pub struct Bytes {
    data: *mut u8,
    len: usize,
}

impl From<Vec<u8>> for Bytes {
    fn from(bytes: Vec<u8>) -> Self {
        let bytes = Box::leak(bytes.into_boxed_slice());
        Bytes { data: bytes.as_mut_ptr(), len: bytes.len() }
    }
}

/// # Safety
///
/// `data` must have `len` bytes that nothing changes during `'a`. It can be null if there are none.
unsafe fn slice<'a>(data: *const u8, len: usize) -> &'a [u8] {
    if len == 0 {
        return &[];
    }
    // SAFETY: the caller guarantees it.
    unsafe { core::slice::from_raw_parts(data, len) }
}

/// Runs `body`, and stores what it returns or its error. True if there was none.
///
/// # Safety
///
/// `answer` must be valid for a write.
unsafe fn answer(answer: *mut Bytes, body: impl FnOnce() -> Result<Vec<u8>>) -> bool {
    let result = guarded(body);
    let is_ok = result.is_ok();
    // SAFETY: the caller guarantees it.
    unsafe { answer.write(result.unwrap_or_else(|error| error.to_bytes()).into()) };
    is_ok
}

/// # Safety
///
/// `settings` must have `len` bytes. `database` and `out` must be valid for a write.
#[no_mangle]
pub unsafe extern "C" fn nmdb_open(settings: *const u8, len: usize, database: *mut u64, out: *mut Bytes) -> bool {
    let open = || {
        // SAFETY: the caller guarantees it.
        let number = handles::open(unsafe { slice(settings, len) })?;
        // SAFETY: the caller guarantees it.
        unsafe { database.write(number) };
        Ok(Vec::new())
    };
    // SAFETY: the caller guarantees it.
    unsafe { answer(out, open) }
}

#[no_mangle]
pub extern "C" fn nmdb_close(database: u64) {
    let _ = guarded(|| {
        handles::close(database);
        Ok(())
    });
}

/// # Safety
///
/// `request` must have `len` bytes. `out` must be valid for a write.
#[no_mangle]
pub unsafe extern "C" fn nmdb_read(database: u64, request: *const u8, len: usize, out: *mut Bytes) -> bool {
    // SAFETY: the caller guarantees it.
    unsafe { answer(out, || handles::get(database)?.read(slice(request, len)).map(Answer::into_bytes)) }
}

/// # Safety
///
/// `body` must be sound to call with `context` and a transaction, which it must not use after it returns or in another thread. `out` must be
/// valid for a write.
#[no_mangle]
pub unsafe extern "C" fn nmdb_write(
    database: u64,
    body: unsafe extern "C" fn(*mut c_void, *mut Writer<'static, 'static>) -> bool,
    context: *mut c_void,
    out: *mut Bytes,
) -> bool {
    let write = || {
        handles::get(database)?.write(|writer| {
            // SAFETY: the caller guarantees it. `body` cannot keep the pointer, so the lifetimes do not matter, and nothing else uses the
            // transaction during the call.
            let is_done = unsafe { body(context, ptr::from_mut(writer).cast()) };
            if is_done { Ok(()) } else { Err(Error::new(nmdb_bridge::ErrorKind::Other, "The function did not finish the transaction")) }
        })?;
        Ok(Vec::new())
    };
    // SAFETY: the caller guarantees it.
    unsafe { answer(out, write) }
}

/// # Safety
///
/// `writer` must be a transaction that [`nmdb_write`] gave to the caller, which has not returned yet, and the call must be in the same
/// thread. `request` must have `len` bytes. `out` must be
/// valid for a write.
#[no_mangle]
pub unsafe extern "C" fn nmdb_writer_read(writer: *const Writer<'static, 'static>, request: *const u8, len: usize, out: *mut Bytes) -> bool {
    // SAFETY: the caller guarantees it.
    unsafe { answer(out, || (*writer).read(slice(request, len)).map(Answer::into_bytes)) }
}

/// # Safety
///
/// As [`nmdb_writer_read`].
#[no_mangle]
pub unsafe extern "C" fn nmdb_writer_apply(writer: *mut Writer<'static, 'static>, command: *const u8, len: usize, out: *mut Bytes) -> bool {
    // SAFETY: the caller guarantees it.
    unsafe { answer(out, || (*writer).apply(slice(command, len))) }
}

type Deliver = unsafe extern "C" fn(*mut c_void, bool, *const u8, usize);

/// What gets the changes.
struct Receiver {
    deliver: Deliver,
    release: unsafe extern "C" fn(*mut c_void),
    context: *mut c_void,
}

// SAFETY: the caller of `nmdb_watch` guarantees that another thread can call the functions with the context.
unsafe impl Send for Receiver {}

impl Receiver {
    fn deliver(&self, is_ok: bool, bytes: &[u8]) {
        // SAFETY: the caller of `nmdb_watch` guarantees that the call is sound, and the context is not released yet.
        unsafe { (self.deliver)(self.context, is_ok, bytes.as_ptr(), bytes.len()) }
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        // SAFETY: as in `deliver`. This is the only call.
        unsafe { (self.release)(self.context) }
    }
}

/// # Safety
///
/// `request` must have `len` bytes. `deliver` and `release` must be sound to call with `context` from any thread, until `release` was called.
#[no_mangle]
pub unsafe extern "C" fn nmdb_watch(
    database: u64,
    request: *const u8,
    len: usize,
    deliver: Deliver,
    release: unsafe extern "C" fn(*mut c_void),
    context: *mut c_void,
) -> u64 {
    let receiver = Receiver { deliver, release, context };
    let watch = || {
        let deliver = Box::new(move |answer: core::result::Result<&Arc<Answer>, &Error>| match answer {
            Ok(bytes) => receiver.deliver(true, bytes),
            Err(error) => receiver.deliver(false, &error.to_bytes()),
        });
        match handles::get(database) {
            // SAFETY: the caller guarantees it.
            Ok(store) => Ok(store.watch(unsafe { slice(request, len) }, deliver)),
            Err(error) => {
                deliver(Err(&error));
                Err(error)
            }
        }
    };
    guarded(watch).unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn nmdb_forget(database: u64, watch: u64) {
    let _ = guarded(|| {
        handles::get(database)?.forget(watch);
        Ok(())
    });
}

/// # Safety
///
/// `bytes` must come from one of these functions, and not have been here before.
#[no_mangle]
pub unsafe extern "C" fn nmdb_free(bytes: Bytes) {
    // SAFETY: the caller guarantees it, and `Bytes::from` made them from a box.
    drop(unsafe { Box::from_raw(ptr::slice_from_raw_parts_mut(bytes.data, bytes.len)) });
}
