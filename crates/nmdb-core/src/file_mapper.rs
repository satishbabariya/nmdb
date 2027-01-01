//! Port of `realm/util/file_mapper.cpp`: the mmap/munmap/msync wrappers the
//! allocator maps the database file through, plus the encryption hand-offs.
//!
//! Every trace maps, remaps and syncs its file through these, so the success
//! paths are on the gate. The error paths throw the same exception types with
//! the same `what()` text as the C++; `make unwind-check` compares those
//! strings between the oracle and the hybrid.

#![deny(unsafe_op_in_unsafe_fn)]
#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use crate::error::{Error, OrThrow};
use crate::file::Access;
use crate::throw::{format, Class};

use crate::abi::layout as L;
use crate::encrypted_file_mapping::EncryptedFileMapping;
use crate::file::{errno_of, page_size};
use crate::system::{errno, Memory};
use crate::types::Printable;

fn is_mmap_memory_error(err: i32) -> bool {
    err == errno::EAGAIN || err == errno::EMFILE || err == errno::ENOMEM
}

// --- messages --------------------------------------------------------------------

/// `code.message()` for an `errno`. All the categories that C++ uses have the text of `strerror`.
pub(crate) fn error_message(err: i32) -> Vec<u8> {
    let mut text = std::io::Error::from_raw_os_error(err).to_string();
    // Rust adds the number.
    if let Some(end) = text.rfind(" (os error ") {
        text.truncate(end);
    }
    text.into_bytes()
}

// --- exceptions ------------------------------------------------------------------

/// `AddressSpaceExhausted(msg)`:
/// `RuntimeError(ErrorCodes::AddressSpaceExhausted, msg)`.
fn address_space_exhausted(msg: Vec<u8>) -> Error {
    Error::new(Class::AddressSpaceExhausted, L::ErrorCodes_AddressSpaceExhausted, msg)
}

/// `SystemError(err_no, msg)`.
pub(crate) fn system_error(err_no: i32, msg: &[u8]) -> Error {
    let message = error_message(err_no);
    let args = [Printable::bytes(msg), Printable::bytes(&message), Printable::int(err_no.into())];
    Error::new(Class::SystemError, L::ErrorCodes_SystemError, format(c"%1: %2 (%3)", &args)).with_errno(err_no)
}

/// `std::system_error(err, std::system_category(), what)`:
/// `runtime_error(what + (": " + ec.message()))`, then `_M_code`.
pub(crate) fn std_system_error(err: i32, what: &[u8]) -> Error {
    Error::foreign(Class::StdRuntimeError, [what, b": ", &error_message(err)].concat())
}

// --- mappings --------------------------------------------------------------------

/// `size_t round_up_to_page_size(size_t) noexcept`.
pub fn round_up_to_page_size(size: usize) -> usize {
    let page_size = page_size();
    size.wrapping_add(page_size).wrapping_sub(1) & !page_size.wrapping_sub(1)
}

/// Pages of memory that this owns, with the errors of C++. It only gives away their address: who uses that must know that the pages
/// are there, and what others do with them.
pub(crate) struct Region(Memory);

impl Region {
    /// `mmap(file, size, offset, mapping)` for a file that is not encrypted: a part of a file, which is shared with others that map
    /// it. `offset` must be the start of a page.
    pub(crate) fn of_file(file: &std::sync::Arc<std::fs::File>, access: Access, size: usize, offset: u64) -> Result<Self, Error> {
        Memory::of_file(file, access == Access::ReadWrite, size, offset).map(Region).map_err(|error| {
            let err = errno_of(&error);
            let (size, offset) = (Printable::uint(size as u64), Printable::uint(offset));
            if is_mmap_memory_error(err) {
                let message = error_message(err);
                let values = [Printable::bytes(&message), size, offset];
                return address_space_exhausted(format(c"mmap() failed: %1 (size: %2, offset: %3)", &values));
            }
            system_error(err, &format(c"mmap() failed (size: %1, offset: %2", &[size, offset]))
        })
    }

    /// `mmap_anon(size)`: memory with zeros, which belongs to no file.
    pub(crate) fn anonymous(size: usize) -> Result<Self, Error> {
        Memory::anonymous(size).map(Region).map_err(|error| {
            let err = errno_of(&error);
            if is_mmap_memory_error(err) {
                let message = error_message(err);
                let values = [Printable::bytes(&message), Printable::uint(size as u64)];
                return address_space_exhausted(format(c"mmap() failed: %1 size: %2", &values));
            }
            let what = format(c"mmap() failed (size: %1, offset is 0)", &[Printable::uint(size as u64)]);
            std_system_error(err, &what)
        })
    }

    /// Addresses without memory. [`map_file`](Self::map_file) or [`map_anonymous`](Self::map_anonymous) makes it usable.
    pub(crate) fn reserved(size: usize) -> Option<Self> {
        Memory::reserved(size).map(Region).ok()
    }

    pub(crate) fn addr(&self) -> *mut u8 {
        self.0.addr()
    }

    /// `mmap_fixed(fd, addr + start, size, access, offset)`: a part of a file in place of the first reserved pages, which must start at
    /// `start`. Returns whether that worked.
    pub(crate) fn map_file(&self, start: usize, size: usize, file: &std::fs::File, access: Access, offset: u64) -> bool {
        self.0.map_file(start, size, file, access == Access::ReadWrite, offset)
    }

    /// As [`map_file`](Self::map_file), but with zeros that belong to no file.
    pub(crate) fn map_anonymous(&self, start: usize, size: usize) -> bool {
        self.0.map_anonymous(start, size)
    }

    /// Says that `len` bytes at `start` were changed. A system that maps files knows that itself.
    pub(crate) fn written(&self, start: usize, len: usize) {
        self.0.written(start, len);
    }

    /// Fails if one of the changes could not be written to the file.
    pub(crate) fn flush(&self) -> Result<(), Error> {
        self.0.flush().map_err(|error| std_system_error(errno_of(&error), b"writing to the file failed"))
    }

    /// `msync(fd, addr, size)`: waits until the first `size` bytes are in the file. Tries again after a signal, at most 1000 times.
    pub(crate) fn sync(&self, size: usize) -> Result<(), Error> {
        let mut retries_left = 1000;
        while let Err(error) = self.0.sync(size) {
            let err = errno_of(&error);
            if retries_left == 0 {
                return Err(std_system_error(err, b"msync() retries exhausted"));
            }
            retries_left -= 1;
            if err != errno::EINTR {
                return Err(std_system_error(err, b"msync() failed"));
            }
        }
        Ok(())
    }
}

/// `void do_encryption_read_barrier(const void*, size_t, EncryptedFileMapping*, bool)`.
///
/// # Safety
/// `mapping` must be valid, and the `size` bytes at `addr` part of it.
pub(crate) unsafe fn do_encryption_read_barrier(addr: *const u8, size: usize, mapping: *mut u8, to_modify: bool) {
    // SAFETY: same contract.
    let mapping = unsafe { EncryptedFileMapping::from_ptr(mapping) };
    mapping.read_barrier(addr, size, to_modify).or_throw()
}
