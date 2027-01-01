//! Windows 10, version 1803, and later.

#![deny(unsafe_op_in_unsafe_fn)]
#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use core::ffi::c_void;
use core::mem::MaybeUninit;
use core::ptr::{null, null_mut};
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::FileExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FlushViewOfFile, MapViewOfFile3, UnmapViewOfFile, VirtualAlloc2, VirtualFree,
    MEMORY_MAPPED_VIEW_ADDRESS, MEM_COMMIT, MEM_PRESERVE_PLACEHOLDER, MEM_RELEASE, MEM_REPLACE_PLACEHOLDER,
    MEM_RESERVE, MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
};
use windows_sys::Win32::System::SystemInformation::GetSystemInfo;

/// The numbers of the errors, with the names of Unix. [`normal_errno`] gives one of these for others that mean the same.
#[allow(non_upper_case_globals)]
pub(crate) mod errno {
    use windows_sys::Win32::Foundation as f;

    pub(crate) const EACCES: i32 = f::ERROR_ACCESS_DENIED as i32;
    pub(crate) const EAGAIN: i32 = f::ERROR_NO_SYSTEM_RESOURCES as i32;
    pub(crate) const EBUSY: i32 = f::ERROR_USER_MAPPED_FILE as i32;
    pub(crate) const EDQUOT: i32 = f::ERROR_DISK_QUOTA_EXCEEDED as i32;
    pub(crate) const EEXIST: i32 = f::ERROR_FILE_EXISTS as i32;
    pub(crate) const EINTR: i32 = f::ERROR_OPERATION_ABORTED as i32;
    pub(crate) const EINVAL: i32 = f::ERROR_INVALID_PARAMETER as i32;
    pub(crate) const EMFILE: i32 = f::ERROR_TOO_MANY_OPEN_FILES as i32;
    pub(crate) const ENOENT: i32 = f::ERROR_FILE_NOT_FOUND as i32;
    pub(crate) const ENOMEM: i32 = f::ERROR_NOT_ENOUGH_MEMORY as i32;
    pub(crate) const ENOSPC: i32 = f::ERROR_DISK_FULL as i32;
    pub(crate) const ENOTDIR: i32 = f::ERROR_DIRECTORY as i32;
    pub(crate) const ENOTEMPTY: i32 = f::ERROR_DIR_NOT_EMPTY as i32;
    pub(crate) const EPERM: i32 = f::ERROR_PRIVILEGE_NOT_HELD as i32;
    pub(crate) const EROFS: i32 = f::ERROR_WRITE_PROTECT as i32;
    pub(crate) const ETXTBSY: i32 = f::ERROR_SHARING_VIOLATION as i32;
}

/// The error with the number that the engine looks for, if the system has several for the same mistake.
pub(crate) fn normal_errno(errno: i32) -> i32 {
    use windows_sys::Win32::Foundation as f;
    match errno as u32 {
        f::ERROR_PATH_NOT_FOUND => errno::ENOENT,
        f::ERROR_ALREADY_EXISTS => errno::EEXIST,
        f::ERROR_HANDLE_DISK_FULL => errno::ENOSPC,
        f::ERROR_OUTOFMEMORY | f::ERROR_COMMITMENT_LIMIT => errno::ENOMEM,
        f::ERROR_LOCK_VIOLATION => errno::ETXTBSY,
        _ => errno,
    }
}

// --- Paths and files -----------------------------------------------------------------------------------------------

/// A path with these bytes, which must be UTF-8. No file can have the name for other bytes, so they give an error of the system.
pub(crate) fn path_of(bytes: &[u8]) -> &Path {
    Path::new(core::str::from_utf8(bytes).unwrap_or("?"))
}

pub(crate) fn is_absolute(path: &[u8]) -> bool {
    path_of(path).has_root()
}

/// A new file gets the permissions of its directory.
pub(crate) fn set_mode(_: &mut OpenOptions) {}

pub(crate) fn create_dir(path: &Path) -> io::Result<()> {
    std::fs::create_dir(path)
}

pub(crate) fn read_at(file: &File, data: &mut [u8], pos: u64) -> io::Result<usize> {
    file.seek_read(data, pos)
}

pub(crate) fn write_all_at(file: &File, mut data: &[u8], mut pos: u64) -> io::Result<()> {
    while !data.is_empty() {
        match file.seek_write(data, pos)? {
            0 => return Err(ErrorKind::WriteZero.into()),
            written => {
                data = &data[written..];
                pos += written as u64;
            }
        }
    }
    Ok(())
}

pub(crate) fn page_size() -> usize {
    let mut info = MaybeUninit::uninit();
    // SAFETY: the function writes the struct.
    unsafe {
        GetSystemInfo(info.as_mut_ptr());
        info.assume_init().dwPageSize as usize
    }
}

/// The name of a directory for a function of the system. It can be longer than 260 characters, because it has the prefix `\\?\`.
pub(crate) fn name_of(directory: &Path) -> Vec<u16> {
    let full = directory.canonicalize();
    full.as_deref().unwrap_or(directory).as_os_str().encode_wide().chain([0]).collect()
}

/// The free bytes of the file system that has this path.
pub(crate) fn free_space(path: &Path) -> io::Result<u64> {
    // The function wants a directory.
    let directory = if path.is_dir() {
        path
    } else {
        path.parent().filter(|path| !path.as_os_str().is_empty()).unwrap_or(Path::new("."))
    };
    let name = name_of(directory);
    let mut free = 0;
    // SAFETY: the name ends with a zero, and the function writes the number.
    check(unsafe { GetDiskFreeSpaceExW(name.as_ptr(), &mut free, null_mut(), null_mut()) })?;
    Ok(free)
}

/// Makes the file larger, with space on the disk for all of it. A lock on the file does not prevent this, as it does for a write.
pub(crate) fn allocate(file: &File, size: u64) -> Option<io::Result<()>> {
    Some(file.set_len(size))
}

pub(crate) fn unlock(file: &File) -> io::Result<()> {
    // The standard library unlocks twice, until nothing is locked. Wine has another number for the error of the second time.
    file.unlock().or_else(|error| match error.raw_os_error() {
        Some(errno) if errno == windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION as i32 => Ok(()),
        _ => Err(error),
    })
}

/// Windows can only wait for the disk.
pub(crate) fn barrier(_: &File) -> bool {
    false
}

/// The result of a system call that returns 0 for an error.
fn check(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

// --- Memory --------------------------------------------------------------------------------------------------------

/// Pages of memory that this owns. It only gives away their address: who uses that must know that the pages are there, and what
/// others do with them.
///
/// Memory that can grow starts as addresses that are only reserved, which Windows calls a placeholder. A part of a file or some memory
/// takes the place of the first of them that are still reserved.
pub(crate) struct Memory {
    /// The start of a page.
    start: *mut u8,
    /// How much of the start is only there because a view cannot start at every page of a file.
    skipped: usize,
    /// A multiple of the size of a page.
    size: usize,
    pieces: Mutex<Pieces>,
}

/// Where a view can start in a file if it takes the place of no placeholder. It is the same on every Windows.
const ALLOCATION_GRANULARITY: u64 = 0x1_0000;

struct Pieces {
    /// Where each piece starts, its size, and if it is a file. They have no gaps.
    list: Vec<(usize, usize, bool)>,
    /// Where the reserved part starts.
    end: usize,
}

impl Drop for Memory {
    fn drop(&mut self) {
        let pieces = self.pieces.get_mut().unwrap_or_else(PoisonError::into_inner);
        for &(start, _, is_file) in &pieces.list {
            let addr = self.start.wrapping_add(start).cast::<c_void>();
            // SAFETY: this owns the pages, which are not used again.
            let result = unsafe {
                if is_file {
                    UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: addr })
                } else {
                    VirtualFree(addr, 0, MEM_RELEASE)
                }
            };
            debug_assert_ne!(result, 0);
        }
        if pieces.end < self.size {
            // SAFETY: as above, for the part that is still reserved.
            let result = unsafe { VirtualFree(self.start.wrapping_add(pieces.end).cast(), 0, MEM_RELEASE) };
            debug_assert_ne!(result, 0);
        }
    }
}

fn round_up(size: usize) -> io::Result<usize> {
    let page_size = crate::file::page_size();
    // Nothing can be that large, or have no bytes.
    size.checked_next_multiple_of(page_size)
        .filter(|size| *size != 0)
        .ok_or_else(|| io::Error::from_raw_os_error(errno::EINVAL))
}

fn protection(writable: bool) -> u32 {
    if writable {
        PAGE_READWRITE
    } else {
        PAGE_READONLY
    }
}

impl Memory {
    /// A part of a file, which is shared with others that map it. `offset` must be the start of a page. The part can end in the last page
    /// of the file, where zeros follow the end of the file.
    pub(crate) fn of_file(file: &File, writable: bool, size: usize, offset: u64) -> io::Result<Self> {
        let page_size = crate::file::page_size();
        if !offset.is_multiple_of(page_size as u64) {
            return Err(io::Error::from_raw_os_error(errno::EINVAL));
        }
        // The view starts before the part if it must.
        let skipped = (offset % ALLOCATION_GRANULARITY) as usize;
        let offset = offset - skipped as u64;
        let whole_pages = round_up(size)? + skipped;
        // It must also end with the file, but the memory has all of the last page.
        let rest = usize::try_from(file.metadata()?.len().saturating_sub(offset)).unwrap_or(usize::MAX);
        let size = if rest > whole_pages - page_size { rest.min(skipped + size) } else { skipped + size };
        let section = section_of(file, writable)?;
        let section = section.as_raw_handle();
        // SAFETY: a new view affects no other memory.
        let view = unsafe {
            MapViewOfFile3(section, null_mut(), null(), offset, size, 0, protection(writable), null_mut(), 0)
        };
        if view.Value.is_null() {
            return Err(io::Error::last_os_error());
        }
        let pieces = Mutex::new(Pieces { list: vec![(0, size, true)], end: whole_pages });
        Ok(Memory { start: view.Value.cast(), size: whole_pages, skipped, pieces })
    }

    /// Memory with zeros, which belongs to no file.
    pub(crate) fn anonymous(size: usize) -> io::Result<Self> {
        let memory = Self::reserved(size)?;
        memory.try_map(0, size, None)?;
        Ok(memory)
    }

    /// Addresses without memory. [`map_file`](Self::map_file) or [`map_anonymous`](Self::map_anonymous) makes it usable.
    pub(crate) fn reserved(size: usize) -> io::Result<Self> {
        let size = round_up(size)?;
        let kind = MEM_RESERVE | MEM_RESERVE_PLACEHOLDER;
        // SAFETY: new addresses affect no other memory.
        let addr = unsafe { VirtualAlloc2(null_mut(), null(), size, kind, PAGE_NOACCESS, null_mut(), 0) };
        if addr.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Memory { start: addr.cast(), skipped: 0, size, pieces: Mutex::new(Pieces { list: Vec::new(), end: 0 }) })
    }

    pub(crate) fn addr(&self) -> *mut u8 {
        self.start.wrapping_add(self.skipped)
    }

    /// Puts a part of a file, or else new memory, in the place of the first reserved pages, which must start at `start`.
    fn try_map(&self, start: usize, size: usize, file: Option<(&File, bool, u64)>) -> io::Result<()> {
        let size = round_up(size)?;
        let mut pieces = self.pieces.lock().unwrap_or_else(PoisonError::into_inner);
        if start != pieces.end || size > self.size - start {
            return Err(io::Error::from_raw_os_error(errno::EINVAL));
        }
        let section = file.map(|(file, writable, _)| section_of(file, writable)).transpose()?;
        let addr = self.start.wrapping_add(start).cast::<c_void>();
        // SAFETY: this owns the pages. Nothing uses them, because they are only reserved. The sizes are multiples of the page size.
        unsafe {
            let is_split = size < self.size - start;
            if is_split {
                check(VirtualFree(addr, size, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER))?;
            }
            let mapped = match (&section, file) {
                (Some(section), Some((_, writable, offset))) => {
                    let section = section.as_raw_handle();
                    let protection = protection(writable);
                    MapViewOfFile3(
                        section,
                        null_mut(),
                        addr,
                        offset,
                        size,
                        MEM_REPLACE_PLACEHOLDER,
                        protection,
                        null_mut(),
                        0,
                    )
                    .Value
                }
                _ => {
                    let kind = MEM_RESERVE | MEM_COMMIT | MEM_REPLACE_PLACEHOLDER;
                    VirtualAlloc2(null_mut(), addr, size, kind, PAGE_READWRITE, null_mut(), 0)
                }
            };
            if mapped != addr {
                let error = io::Error::last_os_error();
                if is_split {
                    // The two parts become one again.
                    let _ = VirtualFree(addr, self.size - start, MEM_RELEASE | MEM_COALESCE_PLACEHOLDERS);
                }
                return Err(error);
            }
        }
        pieces.list.push((start, size, file.is_some()));
        pieces.end = start + size;
        Ok(())
    }

    /// A part of a file in place of the first reserved pages, which must start at `start`. Returns whether that worked.
    pub(crate) fn map_file(&self, start: usize, size: usize, file: &File, writable: bool, offset: u64) -> bool {
        self.try_map(start, size, Some((file, writable, offset))).is_ok()
    }

    /// As [`map_file`](Self::map_file), but with zeros that belong to no file.
    pub(crate) fn map_anonymous(&self, start: usize, size: usize) -> bool {
        self.try_map(start, size, None).is_ok()
    }

    /// The system sees the changes in the memory.
    pub(crate) fn written(&self, _start: usize, _len: usize) {}

    pub(crate) fn flush(&self) -> io::Result<()> {
        Ok(())
    }

    /// Gives the first `size` bytes, which this must have, to the file. A sync of the file must follow, because this does not wait for
    /// the disk.
    pub(crate) fn sync(&self, size: usize) -> io::Result<()> {
        let pieces = self.pieces.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(size <= self.size - self.skipped);
        let size = self.skipped + size;
        for &(start, len, is_file) in &pieces.list {
            if is_file && start < size {
                // SAFETY: this owns the pages.
                check(unsafe { FlushViewOfFile(self.start.wrapping_add(start).cast(), len.min(size - start)) })?;
            }
        }
        Ok(())
    }
}

/// Is missing in `windows_sys`.
const MEM_COALESCE_PLACEHOLDERS: u32 = 1;

/// All of the file as an object that can be mapped. The parts that are mapped keep it.
fn section_of(file: &File, writable: bool) -> io::Result<OwnedHandle> {
    // SAFETY: the file is open, and there is no name.
    let section = unsafe { CreateFileMappingW(file.as_raw_handle(), null(), protection(writable), 0, 0, null()) };
    if section.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: this is a new handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(section) })
}
