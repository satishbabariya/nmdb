//! `object-store/impl/windows/external_commit_helper.cpp`: tells all processes that a file has a new version.
//!
//! Each database has an empty file in the directory `<database>.management`. Who commits changes the time of that file. One thread for each open
//! database waits until something in the directory changes. C++ has a condition variable in shared memory for this.

#![deny(unsafe_op_in_unsafe_fn)]
#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use core::ptr::null;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::sync::Arc;
use std::thread::{Builder, JoinHandle};
use std::time::SystemTime;

use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::Storage::FileSystem::{
    FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
    FILE_NOTIFY_CHANGE_LAST_WRITE,
};
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects, INFINITE};

use crate::db::{management_path, CommitListener};
use crate::error::{attempt, noexcept, Error};
use crate::error_codes::code;
use crate::file::{as_path, errno_of, file_error, try_make_dir};
use crate::system::name_of;

/// Called on the thread when there is a new version.
type OnChange = Arc<dyn Fn() + Send + Sync>;

/// `util::normalize_dir(path)`: a path to which the name of a file can be appended.
pub(crate) fn normalize_dir(path: &[u8]) -> Vec<u8> {
    let slash: &[u8] = if path.is_empty() || path.ends_with(b"/") || path.ends_with(b"\\") { b"" } else { b"\\" };
    [path, slash].concat()
}

/// Is signaled when the time of a file in a directory changes.
struct DirectoryChange(HANDLE);

// SAFETY: every thread can use a handle.
unsafe impl Send for DirectoryChange {}

impl DirectoryChange {
    fn of(directory: &Path) -> io::Result<Self> {
        let name = name_of(directory);
        // SAFETY: the name ends with a zero.
        let handle = unsafe { FindFirstChangeNotificationW(name.as_ptr(), 0, FILE_NOTIFY_CHANGE_LAST_WRITE) };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(DirectoryChange(handle))
    }

    /// Waits for the next change. False if `stop` was signaled. There is an error if the directory is deleted.
    fn wait(&self, stop: &OwnedHandle) -> io::Result<bool> {
        let handles = [stop.as_raw_handle(), self.0];
        // SAFETY: both handles are open.
        match unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) } {
            WAIT_OBJECT_0 => Ok(false),
            // A change from now on signals the handle again, so none is lost.
            // SAFETY: the handle is one for changes.
            n if n == WAIT_OBJECT_0 + 1 && unsafe { FindNextChangeNotification(self.0) } != 0 => Ok(true),
            _ => Err(io::Error::last_os_error()),
        }
    }
}

impl Drop for DirectoryChange {
    fn drop(&mut self) {
        // SAFETY: this owns the handle.
        unsafe { FindCloseChangeNotification(self.0) };
    }
}

/// `ExternalCommitHelper`: the file for the messages of a database, and the thread that waits for them.
pub(crate) struct ExternalCommitHelper {
    note: File,
    path: Box<[u8]>,
    /// Ends the thread.
    stop: Arc<OwnedHandle>,
    thread: Option<JoinHandle<()>>,
}

impl ExternalCommitHelper {
    /// `on_change` is called on another thread when there is a new version of the database at `path`. Every file system of Windows has
    /// the messages, so there is no need for another path.
    pub(crate) fn new(path: &[u8], _: &[u8], on_change: OnChange) -> Result<Self, Error> {
        let directory = management_path(path);
        try_make_dir(&directory)?;
        let directory = as_path(&directory);
        let open = || -> io::Result<Self> {
            let note =
                OpenOptions::new().write(true).create(true).truncate(false).open(directory.join("commits.note"))?;
            let change = DirectoryChange::of(directory)?;
            // SAFETY: this makes a new event without a name, and owns it if there is no error.
            let stop = unsafe {
                let event = CreateEventW(null(), 1, 0, null());
                if event.is_null() {
                    return Err(io::Error::last_os_error());
                }
                Arc::new(OwnedHandle::from_raw_handle(event))
            };
            let stopped = stop.clone();
            // The stack is as large as that of a C++ thread on Unix, because functions of the user can be called there.
            let thread = Builder::new().name(text!("nmdb-notifier").into()).stack_size(8 << 20);
            let thread = thread.spawn(move || noexcept(|| listen(&change, &stopped, &*on_change)))?;
            Ok(ExternalCommitHelper { note, path: path.into(), stop, thread: Some(thread) })
        };
        open().map_err(|error| commit_helper_error(&error, path))
    }

    /// `notify_others()`: tells all processes that there is a new version.
    pub(crate) fn notify_others(&self) {
        self.note
            .set_modified(SystemTime::now())
            .unwrap_or_else(|error| commit_helper_error(&error, &self.path).throw())
    }
}

/// The thread. An exception ends the process.
fn listen(change: &DirectoryChange, stop: &OwnedHandle, on_change: &dyn Fn()) {
    // A program can delete the directory while the database is open. Then no other process can commit any more, and the thread ends.
    while let Ok(true) = change.wait(stop) {
        if let Err(error) = attempt(on_change) {
            eprintln!("uncaught exception in notifier thread: {}", String::from_utf8_lossy(error.what()));
            error.throw() // Throws
        }
    }
}

fn commit_helper_error(error: &io::Error, path: &[u8]) -> Error {
    file_error(code::FileOperationFailed, c"Failed to create ExternalCommitHelper: %1", errno_of(error), path)
}

impl CommitListener for ExternalCommitHelper {
    fn on_commit(&self) {
        self.notify_others() // Throws
    }
}

impl Drop for ExternalCommitHelper {
    fn drop(&mut self) {
        // SAFETY: the event is open.
        unsafe { SetEvent(self.stop.as_raw_handle()) };
        // The function is not called any more after this.
        if let Some(thread) = self.thread.take() {
            if thread.thread().id() != std::thread::current().id() {
                let _ = thread.join();
            }
        }
    }
}
