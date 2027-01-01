//! Port of `upstream/src/realm/util/file.cpp`.
//!
//! - A [`File`] is a file of the standard library, with the lock that it holds, the [`EncryptedFile`] if it is encrypted, and the
//!   path. Paths are byte slices. The system gets them up to the first zero byte, as `c_str()` did.
//! - **Errors** use `format_errno(fmt, err, args...)`: the message of `err` is `%1`.
//! - **Reading and writing an encrypted file** goes through a [`MapBase`] of the range.
//! - **`prealloc`** tries `posix_fallocate`, and writes zeros if the file system does not have that.

#![deny(unsafe_op_in_unsafe_fn)]
#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use core::ffi::CStr;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::fs;
use std::io::{self, ErrorKind, Seek};
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use crate::abi::layout as L;
use crate::db::WriteMonitor;
use crate::encrypted_file_mapping::{
    data_size_to_encrypted_size, encrypted_size_to_data_size, EncryptedFile, EncryptedFileMapping, PageWords,
};
use crate::error::{noexcept, Class, Error, OrThrow};
use crate::error_codes::code;
use crate::file_mapper::{error_message, round_up_to_page_size, system_error, Region};
use crate::shared_cell::SharedCell;
use crate::system::{self, errno};
use crate::terminate::terminate;
use crate::throw::file_access_error;
use crate::to_string::format;
use crate::types::Printable;

/// The number of an error of the operating system.
pub(crate) fn errno_of(error: &io::Error) -> i32 {
    // The standard library finds a few mistakes itself, which the system calls `EINVAL`.
    error.raw_os_error().map_or(errno::EINVAL, system::normal_errno)
}

/// What `path.c_str()` reads: the bytes up to the first zero.
pub(crate) fn c_str_bytes(path: &[u8]) -> &[u8] {
    &path[..path.iter().position(|&b| b == 0).unwrap_or(path.len())]
}

pub(crate) fn as_path(path: &[u8]) -> &Path {
    system::path_of(c_str_bytes(path))
}

/// Calls the system again after a signal.
pub(crate) fn retry<T>(mut call: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    loop {
        match call() {
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            result => return result,
        }
    }
}

// --- errors --------------------------------------------------------------------

const FILE_CPP: &str = cpp_file!("/util/file.cpp");

/// `REALM_ASSERT_RELEASE` failure: `util::terminate("Assertion failed: ...",
/// __FILE__, __LINE__, {})`.
#[cold]
#[track_caller]
fn assert_failed(msg: &CStr, line: i64) -> ! {
    terminate(msg, FILE_CPP, line)
}

/// `format_errno(fmt, err, args...)`: `%1` is the message of `err`, and `%2` the first of `args`.
pub(crate) fn format_errno(fmt: &CStr, err: i32, args: &[Printable]) -> Vec<u8> {
    let message = error_message(err);
    format(fmt, &[&[Printable::bytes(&message)], args].concat())
}

/// A `FileAccessError`. In the format, `%1` is the text for the error, and `%2` the path.
pub(crate) fn file_error(code: i32, fmt: &CStr, err: i32, path: &[u8]) -> Error {
    file_access_error(code, &format_errno(fmt, err, &[Printable::bytes(path)]), path, err)
}

/// `OutOfDiskSpace` if that is the error, and else a `SystemError`.
fn write_error(fmt: &CStr, err: i32) -> Error {
    let msg = format_errno(fmt, err, &[]);
    if err == errno::ENOSPC || err == errno::EDQUOT {
        return Error::new(Class::OutOfDiskSpace, code::OutOfDiskSpace, msg).with_errno(err);
    }
    system_error(err, &msg)
}

/// The error code for a failure to change or remove something. `denied` are the errors that
/// mean that permission is denied.
fn failure_code(err: i32, denied: &[i32]) -> i32 {
    if denied.contains(&err) {
        L::ErrorCodes_PermissionDenied
    } else {
        L::ErrorCodes_FileOperationFailed
    }
}

// --- Directories -------------------------------------------------------------------

/// `bool try_make_dir(const std::string& path)`: false if there is something already.
pub(crate) fn try_make_dir(path: &[u8]) -> Result<bool, Error> {
    match system::create_dir(as_path(path)) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(false),
        Err(error) => {
            let err = errno_of(&error);
            let code = failure_code(err, &[errno::EACCES, errno::EROFS]);
            Err(file_error(code, c"Failed to create directory at '%2': %1", err, path))
        }
    }
}

/// `bool try_remove_dir(const std::string& path)`: false if there is none.
fn try_remove_dir(path: &[u8]) -> Result<bool, Error> {
    match fs::remove_dir(as_path(path)) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => {
            let err = errno_of(&error);
            let denied = [errno::EACCES, errno::EROFS, errno::EBUSY, errno::EPERM, errno::EEXIST, errno::ENOTEMPTY];
            Err(file_error(failure_code(err, &denied), c"Failed to remove directory '%2': %1", err, path))
        }
    }
}

/// `bool try_remove_dir_recursive(const std::string& path)`: false if there is none.
pub(crate) fn try_remove_dir_recursive(path: &[u8]) -> Result<bool, Error> {
    let entries = match fs::read_dir(as_path(path)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return try_remove_dir(path),
        Err(error) => {
            let err = errno_of(&error);
            return Err(file_error(failure_code(err, &[errno::EACCES]), c"opendir() failed: %1", err, path));
        }
    };
    for entry in entries {
        let entry = entry.map_err(|error| system_error(errno_of(&error), b"readdir() failed"))?;
        let subpath = resolve(entry.file_name().as_encoded_bytes(), path);
        if file_is_dir(&subpath)? {
            try_remove_dir_recursive(&subpath)?;
        } else {
            file_remove(&subpath)?;
        }
    }
    try_remove_dir(path)
}

/// `size_t page_size()`
pub(crate) fn page_size() -> usize {
    static PAGE_SIZE: AtomicUsize = AtomicUsize::new(0);
    let known = PAGE_SIZE.load(Ordering::Relaxed);
    if known != 0 {
        return known;
    }
    let size = system::page_size();
    PAGE_SIZE.store(size, Ordering::Relaxed);
    size
}

// --- File --------------------------------------------------------------------------

/// `File::AccessMode`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Access {
    ReadOnly,
    ReadWrite,
}

/// `File::CreateMode`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Create {
    /// Create the file if it does not exist.
    Auto,
    /// Fail if the file does not exist.
    Never,
    /// Fail if the file exists.
    Must,
}

/// `File::Mode`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Read only, and the file must exist.
    Read,
    /// Read and write at the end, and the file is created if needed.
    Append,
}

/// `realm::util::File`.
pub(crate) struct File {
    /// `None` when the file is not open.
    handle: SharedCell<Option<Arc<fs::File>>>,
    have_lock: AtomicBool,
    encryption: SharedCell<Option<Arc<EncryptedFile>>>,
    path: Vec<u8>,
}

/// `~File()`
impl Drop for File {
    fn drop(&mut self) {
        noexcept(|| self.close().or_throw())
    }
}

impl File {
    /// `File()`: not open.
    pub(crate) const fn new() -> Self {
        File {
            handle: SharedCell::new(None),
            have_lock: AtomicBool::new(false),
            encryption: SharedCell::new(None),
            path: Vec::new(),
        }
    }

    /// `File(path, mode)`
    pub(crate) fn open_new(path: &[u8], mode: Mode) -> Result<Self, Error> {
        let mut file = Self::new();
        let (access, create, append) = match mode {
            Mode::Read => (Access::ReadOnly, Create::Never, false),
            Mode::Append => (Access::ReadWrite, Create::Auto, true),
        };
        file.open_internal(path, access, create, append)?;
        Ok(file)
    }

    /// `get_path()`: the path it was last opened with.
    pub(crate) fn path(&self) -> &[u8] {
        &self.path
    }

    pub(crate) fn is_attached(&self) -> bool {
        self.handle.with(Option::is_some)
    }

    /// The open file.
    #[track_caller]
    fn handle(&self, line: i64) -> Arc<fs::File> {
        self.handle.get().unwrap_or_else(|| assert_failed(c"Assertion failed: is_attached()", line))
    }

    fn is_encrypted(&self) -> bool {
        self.encryption.with(Option::is_some)
    }

    /// The `EncryptedFile`, if the file is encrypted.
    pub(crate) fn encryption(&self) -> Option<Arc<EncryptedFile>> {
        self.encryption.get()
    }

    /// `open(path, access, create)`
    pub(crate) fn open(&mut self, path: &[u8], access: Access, create: Create) -> Result<(), Error> {
        self.open_internal(path, access, create, false)
    }

    /// `open_internal`
    fn open_internal(&mut self, path: &[u8], access: Access, create: Create, append: bool) -> Result<(), Error> {
        self.try_open(path, access, create, append)?.map_err(|error| open_error(path, errno_of(&error), create))
    }

    /// `open_internal`. The inner error is that of the system.
    fn try_open(&mut self, path: &[u8], access: Access, create: Create, append: bool) -> Result<io::Result<()>, Error> {
        if self.is_attached() {
            assert_failed(c"Assertion failed: !is_attached()", 473);
        }
        self.path.clear();
        self.path.extend_from_slice(path);

        let mut options = fs::OpenOptions::new();
        options.read(true).write(access == Access::ReadWrite).append(append);
        system::set_mode(&mut options);
        options.create(create == Create::Auto).create_new(create == Create::Must);
        Ok(options.open(as_path(path)).map(|file| self.handle.set(Some(Arc::new(file)))))
    }

    /// `open(path, bool& was_created)`: returns `was_created`.
    fn open_was_created(&mut self, path: &[u8]) -> Result<bool, Error> {
        loop {
            for (create, other) in [(Create::Must, ErrorKind::AlreadyExists), (Create::Never, ErrorKind::NotFound)] {
                match self.try_open(path, Access::ReadWrite, create, false)? {
                    Ok(()) => return Ok(create == Create::Must),
                    Err(error) if error.kind() == other => {}
                    Err(error) => return Err(open_error(path, errno_of(&error), create)),
                }
            }
        }
    }

    /// `close()`. The system closes the file when its mappings are gone too, but the lock is free after this.
    pub(crate) fn close(&self) -> Result<(), Error> {
        self.encryption.set(None);
        self.release_lock()?;
        self.handle.set(None);
        Ok(())
    }

    fn release_lock(&self) -> Result<(), Error> {
        if self.have_lock.load(Ordering::Relaxed) {
            retry(|| system::unlock(&self.handle(1216)))
                .map_err(|error| system_error(errno_of(&error), b"File::unlock() has failed"))?;
            self.have_lock.store(false, Ordering::Relaxed);
        }
        Ok(())
    }

    /// `read(pos, data)`: returns the number of bytes that are read, which is less than the
    /// size of `data` only at the end of the file.
    pub(crate) fn read(&self, pos: i64, data: &mut [u8]) -> Result<usize, Error> {
        let handle = self.handle(677);
        if !self.is_encrypted() {
            return read_at(&handle, pos, data);
        }
        let mut map = MapBase::new();
        map.map(self, Access::ReadOnly, data.len(), pos)?;
        map.read_barrier()?;
        // SAFETY: the map has as many bytes as `data`.
        unsafe { data.as_mut_ptr().copy_from_nonoverlapping(map.addr(), data.len()) };
        Ok(data.len())
    }

    /// `write(pos, data)`
    pub(crate) fn write(&self, pos: i64, data: &[u8]) -> Result<(), Error> {
        let handle = self.handle(746);
        if !self.is_encrypted() {
            return write_at(&handle, pos, data);
        }
        let mut map = MapBase::new();
        map.map(self, Access::ReadWrite, data.len(), pos)?;
        map.read_barrier()?;
        // SAFETY: the map has room for the data.
        unsafe { map.addr().copy_from_nonoverlapping(data.as_ptr(), data.len()) };
        map.write_barrier();
        map.flush()
    }
}

/// The errors of `open_internal`.
fn open_error(path: &[u8], err: i32, create: Create) -> Error {
    let args = [Printable::bytes(path)];
    let mut msg = format_errno(c"Failed to open file at path '%2': %1", err, &args);
    let code = match err {
        errno::EACCES | errno::EPERM | errno::EROFS | errno::ETXTBSY => L::ErrorCodes_PermissionDenied,
        errno::ENOENT => {
            if create != Create::Never {
                let fmt = c"Failed to open file at path '%1': parent directory does not exist";
                msg = format(fmt, &args);
            }
            L::ErrorCodes_FileNotFound
        }
        errno::EEXIST => return file_access_error(L::ErrorCodes_FileAlreadyExists, &msg, path, 0),
        errno::ENOTDIR => {
            msg = format(c"Failed to open file at path '%1': parent path is not a directory", &args);
            L::ErrorCodes_FileOperationFailed
        }
        _ => L::ErrorCodes_FileOperationFailed,
    };
    file_access_error(code, &msg, path, err)
}

/// Reads what is in the file, also if that is encrypted. Returns how much it read.
pub(crate) fn read_raw(file: &File, pos: i64, data: &mut [u8]) -> Result<usize, Error> {
    read_at(&file.handle(1029), pos, data)
}

/// `read_static(fd, pos, data, size)`: returns the number of bytes, which is less than the size of `data` only at the end.
pub(crate) fn read_at(file: &fs::File, pos: i64, data: &mut [u8]) -> Result<usize, Error> {
    let mut done = 0;
    while done < data.len() {
        let read = retry(|| system::read_at(file, &mut data[done..], pos.wrapping_add(done as i64) as u64));
        match read.map_err(|error| system_error(errno_of(&error), b"read() failed"))? {
            0 => break,
            n => done += n,
        }
    }
    Ok(done)
}

/// `write_static(fd, pos, data, size)`
pub(crate) fn write_at(file: &fs::File, pos: i64, data: &[u8]) -> Result<(), Error> {
    system::write_all_at(file, data, pos as u64).map_err(|error| write_error(c"write() failed: %1", errno_of(&error)))
}

/// `get_size_static(fd)`: the size of the file itself, also if it is encrypted.
pub(crate) fn size_of(file: &fs::File) -> Result<i64, Error> {
    match file.metadata() {
        Ok(metadata) => Ok(metadata.len() as i64),
        Err(error) => Err(system_error(errno_of(&error), b"fstat() failed")),
    }
}

/// `SizeType get_file_pos()`.
pub(crate) fn get_file_pos(this: &File) -> Result<i64, Error> {
    match (&*this.handle(1029)).stream_position() {
        Ok(position) => Ok(position as i64),
        Err(error) => Err(system_error(errno_of(&error), b"lseek() failed")),
    }
}

/// `static SizeType get_size_static(const std::string& path)`
pub(crate) fn get_size_static_path(path: &[u8]) -> Result<i64, Error> {
    get_size(&File::open_new(path, Mode::Read)?)
}

/// `SizeType get_size() const`.
pub(crate) fn get_size(this: &File) -> Result<i64, Error> {
    let size = size_of(&this.handle(816))?;
    Ok(if this.is_encrypted() { encrypted_size_to_data_size(size) } else { size })
}

/// `void resize(SizeType size)`.
pub(crate) fn resize(this: &File, size: i64) -> Result<(), Error> {
    let handle = this.handle(828);
    let size = if this.is_encrypted() { data_size_to_encrypted_size(size) } else { size };
    handle.set_len(size as u64).map_err(|error| write_error(c"ftruncate() failed: %1", errno_of(&error)))
}

/// `void prealloc(SizeType size)`.
pub(crate) fn prealloc(this: &File, size: i64) -> Result<(), Error> {
    let handle = this.handle(866);
    if size <= get_size(this)? {
        return Ok(());
    }
    let new_size = if this.is_encrypted() { data_size_to_encrypted_size(size) } else { size };
    if let Some(result) = system::allocate(&handle, new_size as u64) {
        return result.map_err(|error| write_error(c"posix_fallocate() failed: %1", errno_of(&error)));
    }
    // manually_consume_space()
    const CHUNK_SIZE: usize = 4096;
    let mut write_pos = size_of(&handle)?;
    while write_pos < new_size {
        let n = (new_size - write_pos).min(CHUNK_SIZE as i64);
        write_at(&handle, write_pos, &[0; CHUNK_SIZE][..n as usize])?;
        write_pos += n;
    }
    Ok(())
}

/// `void seek(SizeType position)`.
pub(crate) fn seek(this: &File, position: i64) -> Result<(), Error> {
    match (&*this.handle(1029)).seek(io::SeekFrom::Start(position as u64)) {
        Ok(_) => Ok(()),
        Err(error) => Err(system_error(errno_of(&error), b"lseek() failed")),
    }
}

/// `void sync()`.
pub(crate) fn file_sync(this: &File) -> Result<(), Error> {
    sync_all_of(&this.handle(1063))
}

/// Writes the file and its size to the disk.
fn sync_all_of(file: &fs::File) -> Result<(), Error> {
    retry(|| file.sync_all()).map_err(|error| system_error(errno_of(&error), b"fsync() failed"))
}

/// Writes to the disk what this and other processes have changed in the first page of the file, also through a mapping, and what they have
/// written to the file.
pub(crate) fn sync_header(this: &File) -> Result<(), Error> {
    // Windows only promises this for a page that is mapped, and the process that changed it can be dead.
    if cfg!(windows) && !this.is_encrypted() {
        let mut map = MapBase::new();
        map.map(this, Access::ReadWrite, 1, 0)?;
        map.sync()?;
    }
    sync_data_of(&this.handle(1063))
}

/// Writes to the disk what was written to the file, but for its times.
pub(crate) fn sync_data_of(file: &fs::File) -> Result<(), Error> {
    if cfg!(target_vendor = "apple") {
        return barrier_of(file);
    }
    retry(|| file.sync_data()).map_err(|error| system_error(errno_of(&error), b"fdatasync() failed"))
}

/// `void barrier()`: what was written before this gets to the disk before what is written after it. On Apple systems, a real sync
/// takes much longer, so there the last commits before a power failure can be lost, as in C++. The file is whole in any case.
pub(crate) fn barrier(this: &File) -> Result<(), Error> {
    barrier_of(&this.handle(1063))
}

/// As [`barrier`].
pub(crate) fn barrier_of(file: &fs::File) -> Result<(), Error> {
    if system::barrier(file) {
        return Ok(());
    }
    sync_all_of(file)
}

/// `bool rw_lock(bool exclusive, bool non_blocking)`: false if another has the lock and this must not wait.
pub(crate) fn rw_lock(this: &File, exclusive: bool, non_blocking: bool) -> Result<bool, Error> {
    let handle = this.handle(1216);
    if this.have_lock.load(Ordering::Relaxed) {
        assert_failed(c"Assertion failed: !m_have_lock", 1217);
    }
    if cfg!(target_os = "wasi") {
        // There are no other processes, and no locks on files.
        this.have_lock.store(true, Ordering::Relaxed);
        return Ok(true);
    }
    let locked = retry(|| {
        let result = match (exclusive, non_blocking) {
            (true, false) => return handle.lock().map(|()| true),
            (false, false) => return handle.lock_shared().map(|()| true),
            (true, true) => handle.try_lock(),
            (false, true) => handle.try_lock_shared(),
        };
        match result {
            Ok(()) => Ok(true),
            Err(fs::TryLockError::WouldBlock) => Ok(false),
            Err(fs::TryLockError::Error(error)) => Err(error),
        }
    });
    let locked = locked.map_err(|error| system_error(errno_of(&error), b"flock() failed"))?;
    this.have_lock.store(locked, Ordering::Relaxed);
    Ok(locked)
}

/// `None` if the program uses the file already, by another path.
#[cfg(target_os = "wasi")]
pub(crate) fn claim(this: &File) -> Result<Option<system::Claim>, Error> {
    system::claim(&this.handle(1216)).map_err(|error| system_error(errno_of(&error), b"fstat() failed"))
}

/// `void rw_unlock() noexcept`
pub(crate) fn rw_unlock(this: &File) {
    noexcept(|| this.release_lock().or_throw())
}

/// The metadata of what is at a path, or `None` if there is nothing or this may not see it.
fn metadata_at(path: &[u8]) -> Result<Option<fs::Metadata>, i32> {
    match fs::metadata(as_path(path)).map_err(|error| errno_of(&error)) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(errno::EACCES | errno::ENOENT | errno::ENOTDIR) => Ok(None),
        Err(err) => Err(err),
    }
}

/// `static bool exists(const std::string& path)`.
pub(crate) fn file_exists(path: &[u8]) -> Result<bool, Error> {
    match metadata_at(path) {
        Ok(metadata) => Ok(metadata.is_some()),
        Err(err) => Err(system_error(err, b"access() failed")),
    }
}

/// `static bool is_dir(const std::string& path)`.
pub(crate) fn file_is_dir(path: &[u8]) -> Result<bool, Error> {
    match metadata_at(path) {
        Ok(metadata) => Ok(metadata.is_some_and(|metadata| metadata.is_dir())),
        Err(err) => Err(system_error(err, b"stat() failed")),
    }
}

/// `static void remove(const std::string& path)`.
pub(crate) fn file_remove(path: &[u8]) -> Result<(), Error> {
    if !file_try_remove(path)? {
        return Err(file_error(L::ErrorCodes_FileNotFound, c"Failed to delete file at '%2': %1", errno::ENOENT, path));
    }
    Ok(())
}

/// `static bool try_remove(const std::string& path)`: false if there is none.
pub(crate) fn file_try_remove(path: &[u8]) -> Result<bool, Error> {
    match fs::remove_file(as_path(path)) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => {
            let err = errno_of(&error);
            let code = failure_code(err, &[errno::EACCES, errno::EROFS, errno::ETXTBSY, errno::EBUSY, errno::EPERM]);
            Err(file_error(code, c"Failed to delete file at '%2': %1", err, path))
        }
    }
}

/// `static void move(const std::string& old_path, const std::string& new_path)`.
pub(crate) fn file_move(old_path: &[u8], new_path: &[u8]) -> Result<(), Error> {
    let Err(error) = fs::rename(as_path(old_path), as_path(new_path)) else { return Ok(()) };
    let err = errno_of(&error);
    let args = [old_path, new_path].map(Printable::bytes);
    let msg = format_errno(c"Failed to rename file from '%2' to '%3': %1", err, &args);
    let code = if err == errno::ENOENT {
        L::ErrorCodes_FileNotFound
    } else {
        failure_code(
            err,
            &[errno::EACCES, errno::EROFS, errno::ETXTBSY, errno::EBUSY, errno::EPERM, errno::EEXIST, errno::ENOTEMPTY],
        )
    };
    Err(file_access_error(code, &msg, old_path, err))
}

/// `static bool copy(const std::string& origin, const std::string& target,
/// bool overwrite_existing)`.
pub(crate) fn file_copy(origin: &[u8], target: &[u8], overwrite_existing: bool) -> Result<bool, Error> {
    const BUFFER_SIZE: usize = 4096;
    let origin = File::open_new(origin, Mode::Read)?;
    let mut copy = File::new();
    let did_create = copy.open_was_created(target)?;
    if !did_create && !overwrite_existing {
        return Ok(false);
    }
    let mut buffer = vec![0; BUFFER_SIZE];
    let mut pos: i64 = 0;
    loop {
        let n = origin.read(pos, &mut buffer)?;
        copy.write(pos, &buffer[..n])?;
        pos += n as i64;
        if n < BUFFER_SIZE {
            return Ok(true);
        }
    }
}

/// `static std::string resolve(const std::string& path, const std::string& base_dir)`.
pub(crate) fn resolve(path: &[u8], base_dir: &[u8]) -> Vec<u8> {
    if system::is_absolute(path) {
        return path.to_vec();
    }
    let path: &[u8] = if path.is_empty() { b"." } else { path };
    let mut resolved = base_dir.to_vec();
    if !resolved.is_empty() && !resolved.ends_with(b"/") {
        resolved.push(b'/');
    }
    resolved.extend_from_slice(path);
    resolved
}

/// `void set_encryption_key(const char* key)`
pub(crate) fn set_encryption_key(this: &File, key: Option<&[u8; 64]>) {
    this.encryption.set(key.map(|key| Arc::new(EncryptedFile::new(key, this.handle(1216)))));
}

/// `static std::time_t last_write_time(const std::string& path)`.
pub(crate) fn last_write_time(path: &[u8]) -> Result<i64, Error> {
    let time = fs::metadata(as_path(path)).and_then(|metadata| metadata.modified());
    let time = time.map_err(|error| system_error(errno_of(&error), b"stat() failed"))?;
    Ok(match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(after) => after.as_secs() as i64,
        Err(before) => -(before.duration().as_nanos().div_ceil(1_000_000_000) as i64),
    })
}

/// `static SizeType get_free_space(const std::string& path)`.
pub(crate) fn get_free_space(path: &[u8]) -> Result<i64, Error> {
    let free = system::free_space(as_path(path));
    free.map(|free| free as i64).map_err(|error| system_error(errno_of(&error), b"statvfs() failed"))
}

// --- File::MapBase -----------------------------------------------------------------

/// `File::MapBase`: a part of a file in memory.
pub(crate) struct MapBase {
    /// Is dropped before the memory, which it writes to the file.
    encrypted_mapping: Option<Box<EncryptedFileMapping>>,
    memory: Option<Region>,
    /// Where the part starts in the memory.
    start: usize,
    size: usize,
    /// How large `size` can become.
    reservation_size: usize,
    offset: u64,
    access_mode: Access,
    /// The file to map more of, if this can grow.
    file: Option<Arc<fs::File>>,
}

impl MapBase {
    pub(crate) const fn new() -> Self {
        MapBase {
            encrypted_mapping: None,
            memory: None,
            start: 0,
            size: 0,
            reservation_size: 0,
            offset: 0,
            access_mode: Access::ReadOnly,
            file: None,
        }
    }

    /// `unmap()`
    pub(crate) fn unmap(&mut self) {
        *self = Self::new();
    }

    /// The first `size` bytes of some memory as the pages of an encrypted mapping.
    ///
    /// # Safety
    /// The memory must be there for this size, as long as the mapping exists that gets the pages.
    unsafe fn pages(memory: &Region, size: usize) -> &'static [PageWords] {
        // SAFETY: same contract. The words are only used as atomic ones, or by a reader of what does not change.
        unsafe { core::slice::from_raw_parts(memory.addr().cast(), size / core::mem::size_of::<PageWords>()) }
    }

    /// `map(file, access, size, offset)`. Nothing may be mapped yet.
    pub(crate) fn map(&mut self, file: &File, access: Access, size: usize, offset: i64) -> Result<(), Error> {
        let handle = file.handle(1216);
        let offset = offset as u64;
        let mut map = Self::new();
        let memory;
        if let Some(encryption) = file.encryption() {
            map.start = (offset % page_size() as u64) as usize;
            let size = round_up_to_page_size(size.wrapping_add(map.start));
            memory = Region::anonymous(size)?;
            // SAFETY: the memory has this size. The mapping is dropped before it.
            let pages = unsafe { Self::pages(&memory, size) };
            map.encrypted_mapping = Some(encryption.add_mapping(offset as i64 - map.start as i64, pages, access));
        } else {
            memory = Region::of_file(&handle, access, size, offset)?;
        }
        map.memory = Some(memory);
        map.size = size;
        map.reservation_size = size;
        map.offset = offset;
        map.access_mode = access;
        *self = map;
        Ok(())
    }

    /// The address of the memory, or null if nothing is mapped.
    pub(crate) fn addr(&self) -> *mut u8 {
        self.memory.as_ref().map_or(null_mut(), |memory| memory.addr().wrapping_add(self.start))
    }

    /// `get_size()`: 0 if nothing is mapped.
    pub(crate) fn len(&self) -> usize {
        self.size
    }

    /// `get_encrypted_mapping()`: none if the file is not encrypted.
    pub(crate) fn encryption(&self) -> Option<&EncryptedFileMapping> {
        self.encrypted_mapping.as_deref()
    }

    /// `flush()`
    pub(crate) fn flush(&self) -> Result<(), Error> {
        match (&self.encrypted_mapping, &self.memory) {
            (Some(mapping), _) => mapping.flush(),
            (None, memory) => memory.as_ref().map_or(Ok(()), Region::flush),
        }
    }

    /// `try_reserve(file, access, size, offset)`: gets memory, but maps nothing yet.
    pub(crate) fn try_reserve(&mut self, file: &File, access: Access, size: usize, offset: i64) -> bool {
        let Some(memory) = Region::reserved(size) else { return false };
        // SAFETY: the mapping has no pages yet, and is dropped before the memory.
        let pages = unsafe { Self::pages(&memory, 0) };
        *self = MapBase {
            encrypted_mapping: file.encryption().map(|encryption| encryption.add_mapping(offset, pages, access)),
            memory: Some(memory),
            start: 0,
            size: 0,
            reservation_size: size,
            offset: offset as u64,
            access_mode: access,
            file: Some(file.handle(1216)),
        };
        true
    }

    /// Lets an encrypted mapping find out about writes of others.
    fn set_observer(&self, monitor: Option<&Arc<WriteMonitor>>) {
        if let Some(mapping) = &self.encrypted_mapping {
            mapping.set_observer(monitor);
        }
    }

    /// `try_extend_to(size)`: maps more of the memory that is reserved.
    pub(crate) fn try_extend_to(&mut self, size: usize) -> bool {
        let (Some(file), Some(memory)) = (&self.file, &self.memory) else { return false };
        if size > self.reservation_size {
            return false;
        }
        let (start, extension) = (self.size, size.wrapping_sub(self.size));
        if let Some(mapping) = &self.encrypted_mapping {
            if !memory.map_anonymous(start, extension) {
                return false;
            }
            // SAFETY: the memory has these pages now. The mapping is dropped before it.
            unsafe { mapping.extend_to(Self::pages(memory, round_up_to_page_size(size))) };
        } else {
            let offset = self.offset.wrapping_add(start as u64);
            if !memory.map_file(start, extension, file, self.access_mode, offset) {
                return false;
            }
        }
        self.size = size;
        true
    }

    /// `sync()`
    pub(crate) fn sync(&self) -> Result<(), Error> {
        match (&self.encrypted_mapping, &self.memory) {
            (Some(mapping), _) => mapping.sync(),
            (None, Some(memory)) => memory.sync(self.size),
            (None, None) => Ok(()),
        }
    }

    /// Decrypts the pages, so that they can be read, and also written if the map allows that.
    pub(crate) fn read_barrier(&self) -> Result<(), Error> {
        self.read_barrier_at(0, self.size)
    }

    /// As [`Self::read_barrier`], for `size` bytes at `offset`.
    pub(crate) fn read_barrier_at(&self, offset: usize, size: usize) -> Result<(), Error> {
        if let Some(mapping) = &self.encrypted_mapping {
            let to_modify = self.access_mode == Access::ReadWrite;
            mapping.read_barrier(self.addr().wrapping_add(offset), size, to_modify)?;
        }
        Ok(())
    }

    /// Marks the pages as changed.
    pub(crate) fn write_barrier(&self) {
        self.write_barrier_at(self.addr(), self.size);
    }

    /// As [`Self::write_barrier`], for `size` bytes at `addr`, which must be in this map.
    pub(crate) fn write_barrier_at(&self, addr: *const u8, size: usize) {
        match (&self.encrypted_mapping, &self.memory) {
            (Some(mapping), _) => mapping.write_barrier(addr, size),
            (None, Some(memory)) => memory.written(addr.addr().wrapping_sub(self.addr().addr()), size),
            (None, None) => {}
        }
    }
}

/// `void map(const File&, AccessMode, size_t size, SizeType offset, WriteObserver*)`.
pub(crate) fn mapbase_map(
    this: &mut MapBase,
    file: &File,
    access: Access,
    size: usize,
    offset: i64,
    observer: Option<&Arc<WriteMonitor>>,
) -> Result<(), Error> {
    this.map(file, access, size, offset)?;
    this.set_observer(observer);
    Ok(())
}

/// `bool try_reserve(const File&, AccessMode, size_t size, SizeType offset, WriteObserver*)`.
pub(crate) fn mapbase_try_reserve(
    this: &mut MapBase,
    file: &File,
    access: Access,
    size: usize,
    offset: i64,
    observer: Option<&Arc<WriteMonitor>>,
) -> bool {
    let reserved = this.try_reserve(file, access, size, offset);
    if reserved {
        this.set_observer(observer)
    }
    reserved
}
