//! Linux, Android and Apple systems.

#![deny(unsafe_op_in_unsafe_fn)]
#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use core::mem::MaybeUninit;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicUsize, Ordering};
use std::ffi::{CString, OsStr};
use std::fs::{DirBuilder, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt};
use std::path::Path;

use libc::{MAP_ANON, MAP_FAILED, MAP_FIXED, MAP_PRIVATE, MAP_SHARED, PROT_READ, PROT_WRITE};

/// The numbers of the errors.
pub(crate) use libc as errno;

/// The error with the number that the engine looks for, if the system has several for the same mistake.
pub(crate) fn normal_errno(errno: i32) -> i32 {
    errno
}

// --- Paths and files -----------------------------------------------------------------------------------------------

/// A path with these bytes.
pub(crate) fn path_of(bytes: &[u8]) -> &Path {
    Path::new(OsStr::from_bytes(bytes))
}

pub(crate) fn is_absolute(path: &[u8]) -> bool {
    path.starts_with(b"/")
}

/// Gives a new file the usual permissions.
pub(crate) fn set_mode(options: &mut OpenOptions) {
    options.mode(0o644);
}

pub(crate) fn create_dir(path: &Path) -> io::Result<()> {
    DirBuilder::new().mode(0o755).create(path)
}

pub(crate) fn read_at(file: &File, data: &mut [u8], pos: u64) -> io::Result<usize> {
    file.read_at(data, pos)
}

pub(crate) fn write_all_at(file: &File, data: &[u8], pos: u64) -> io::Result<()> {
    file.write_all_at(data, pos)
}

pub(crate) fn page_size() -> usize {
    // SAFETY: `sysconf` takes any name.
    unsafe { libc::sysconf(libc::_SC_PAGESIZE) as usize }
}

/// The free bytes of the file system that has this path.
pub(crate) fn free_space(path: &Path) -> io::Result<u64> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    let mut stats = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: the path is a C string, and `statvfs` writes the struct when it succeeds.
    let stats = unsafe {
        if libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error());
        }
        stats.assume_init()
    };
    // The types of these fields are not the same on all systems. The number of blocks is for the size `f_frsize`, but C++ uses this one.
    Ok((stats.f_bavail as u64).wrapping_mul(stats.f_bsize as u64))
}

/// Makes the file larger, with space on the disk for all of it. `None` if the system or the file system has no function for it.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) fn allocate(file: &File, size: u64) -> Option<io::Result<()>> {
    loop {
        // SAFETY: this only passes numbers.
        match unsafe { libc::posix_fallocate(file.as_raw_fd(), 0, size as _) } {
            0 => return Some(Ok(())),
            libc::EINTR => {}
            libc::EINVAL | libc::EPERM | libc::EOPNOTSUPP => return None,
            err => return Some(Err(io::Error::from_raw_os_error(err))),
        }
    }
}
#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub(crate) fn allocate(_: &File, _: u64) -> Option<io::Result<()>> {
    None
}

pub(crate) fn unlock(file: &File) -> io::Result<()> {
    file.unlock()
}

/// Makes the disk write in the order of the program, but does not wait. False if the file system cannot do that.
pub(crate) fn barrier(file: &File) -> bool {
    #[cfg(target_vendor = "apple")]
    // SAFETY: this only passes numbers.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_BARRIERFSYNC) } == 0 {
        return true;
    }
    let _ = file;
    false
}

// --- Memory --------------------------------------------------------------------------------------------------------

/// Pages of memory that this owns. It only gives away their address: who uses that must know that the pages are there, and what
/// others do with them.
pub(crate) struct Memory {
    /// The start of a page.
    addr: *mut u8,
    size: usize,
    /// Where the part starts that is only reserved.
    end: AtomicUsize,
}

/// `munmap()`. It can only fail for a wrong address.
impl Drop for Memory {
    fn drop(&mut self) {
        // SAFETY: this owns the pages, which are not used again.
        let result = unsafe { libc::munmap(self.addr.cast(), self.size) };
        debug_assert_eq!(result, 0);
    }
}

/// `mmap` with a new address.
fn new_memory(size: usize, protection: i32, flags: i32, fd: i32, offset: u64) -> io::Result<Memory> {
    // SAFETY: a new mapping affects no other memory.
    let addr = unsafe { libc::mmap(null_mut(), size, protection, flags, fd, offset as _) };
    if addr == MAP_FAILED {
        return Err(io::Error::last_os_error());
    }
    Ok(Memory { addr: addr.cast(), size, end: AtomicUsize::new(size) })
}

fn protection(writable: bool) -> i32 {
    if writable {
        PROT_READ | PROT_WRITE
    } else {
        PROT_READ
    }
}

impl Memory {
    /// A part of a file, which is shared with others that map it. `offset` must be the start of a page.
    pub(crate) fn of_file(file: &File, writable: bool, size: usize, offset: u64) -> io::Result<Self> {
        new_memory(size, protection(writable), MAP_SHARED, file.as_raw_fd(), offset)
    }

    /// Memory with zeros, which belongs to no file.
    pub(crate) fn anonymous(size: usize) -> io::Result<Self> {
        new_memory(size, PROT_READ | PROT_WRITE, MAP_ANON | MAP_PRIVATE, -1, 0)
    }

    /// Addresses without memory. [`map_file`](Self::map_file) or [`map_anonymous`](Self::map_anonymous) makes it usable.
    pub(crate) fn reserved(size: usize) -> io::Result<Self> {
        let memory = new_memory(size, libc::PROT_NONE, MAP_PRIVATE | MAP_ANON, -1, 0)?;
        memory.end.store(0, Ordering::Relaxed);
        Ok(memory)
    }

    pub(crate) fn addr(&self) -> *mut u8 {
        self.addr
    }

    /// Maps something in place of the first reserved pages, which must start at `start`. Returns whether that worked.
    fn replace(&self, start: usize, size: usize, protection: i32, flags: i32, fd: i32, offset: u64) -> bool {
        // The end of a file, and so the start of what comes next, can be in a page.
        if !start.is_multiple_of(crate::file::page_size()) || start > self.size || size > self.size - start {
            return false;
        }
        // Only one thread gets these pages.
        if self.end.compare_exchange(start, start + size, Ordering::Relaxed, Ordering::Relaxed).is_err() {
            return false;
        }
        let addr = self.addr.wrapping_add(start).cast();
        // SAFETY: this owns the pages. Nothing uses them, because they were only reserved until now.
        let is_mapped = unsafe { libc::mmap(addr, size, protection, flags | MAP_FIXED, fd, offset as _) == addr };
        if !is_mapped {
            self.end.store(start, Ordering::Relaxed);
        }
        is_mapped
    }

    /// A part of a file in place of the first reserved pages, which must start at `start`. Returns whether that worked.
    pub(crate) fn map_file(&self, start: usize, size: usize, file: &File, writable: bool, offset: u64) -> bool {
        self.replace(start, size, protection(writable), MAP_SHARED, file.as_raw_fd(), offset)
    }

    /// As [`map_file`](Self::map_file), but with zeros that belong to no file.
    pub(crate) fn map_anonymous(&self, start: usize, size: usize) -> bool {
        self.replace(start, size, PROT_READ | PROT_WRITE, MAP_ANON | MAP_PRIVATE, -1, 0)
    }

    /// The system sees the changes in the memory.
    pub(crate) fn written(&self, _start: usize, _len: usize) {}

    pub(crate) fn flush(&self) -> io::Result<()> {
        Ok(())
    }

    /// Waits until the first `size` bytes, which this must have, are in the file.
    pub(crate) fn sync(&self, size: usize) -> io::Result<()> {
        assert!(size <= self.size);
        // SAFETY: this owns the pages.
        match unsafe { libc::msync(self.addr.cast(), size, libc::MS_SYNC) } {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }
}
