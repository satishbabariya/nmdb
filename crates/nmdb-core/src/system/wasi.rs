//! WebAssembly with the system interface WASI (preview 1), in a browser or another host. There is one thread and one process.
//!
//! No system maps files there, so a part of a file is a copy in memory. The parts of a file see each other's changes, as with `mmap`:
//! [`Memory::written`] writes a change to the file at once, and to each other copy. A new part inside of one that exists is the same memory.

#![deny(unsafe_op_in_unsafe_fn)]
#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use core::cell::Cell;
use core::mem::MaybeUninit;
use std::fs::{File, OpenOptions};
use std::io::{self, Error, ErrorKind};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

/// The numbers of the errors.
pub(crate) use libc as errno;

/// The error with the number that the engine looks for, if the system has several for the same mistake.
pub(crate) fn normal_errno(errno: i32) -> i32 {
    errno
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// --- Paths and files -----------------------------------------------------------------------------------------------

/// A path with these bytes. They come from a text, as all paths here do.
pub(crate) fn path_of(bytes: &[u8]) -> &Path {
    Path::new(core::str::from_utf8(bytes).expect("a path is a text"))
}

pub(crate) fn is_absolute(path: &[u8]) -> bool {
    path.starts_with(b"/")
}

pub(crate) fn set_mode(_: &mut OpenOptions) {}

pub(crate) fn create_dir(path: &Path) -> io::Result<()> {
    std::fs::create_dir(path)
}

pub(crate) fn read_at(file: &File, data: &mut [u8], pos: u64) -> io::Result<usize> {
    // SAFETY: `data` has room for as many bytes.
    let read = unsafe { libc::pread(file.as_raw_fd(), data.as_mut_ptr().cast(), data.len(), pos as i64) };
    usize::try_from(read).map_err(|_| Error::last_os_error())
}

pub(crate) fn write_all_at(file: &File, mut data: &[u8], mut pos: u64) -> io::Result<()> {
    let id = id_of(file)?;
    let mut changed = lock(&CHANGED);
    if !changed.contains(&id) {
        changed.push(id);
    }
    while !data.is_empty() {
        // SAFETY: `data` has as many bytes.
        let written = unsafe { libc::pwrite(file.as_raw_fd(), data.as_ptr().cast(), data.len(), pos as i64) };
        match usize::try_from(written) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(written) => (data, pos) = (&data[written..], pos + written as u64),
            Err(_) => return Err(Error::last_os_error()),
        }
    }
    Ok(())
}

/// The file grows in steps of this size, which is that of most other systems.
pub(crate) fn page_size() -> usize {
    4096
}

pub(crate) fn free_space(_: &Path) -> io::Result<u64> {
    Err(Error::from_raw_os_error(libc::ENOSYS))
}

pub(crate) fn allocate(_: &File, _: u64) -> Option<io::Result<()>> {
    None
}

/// Files have no locks here. [`claim`] is what keeps a database from being open twice.
pub(crate) fn unlock(_: &File) -> io::Result<()> {
    Ok(())
}

/// True if all changes are on the disk, so that no later one can come before them.
pub(crate) fn barrier(file: &File) -> bool {
    id_of(file).is_ok_and(|id| !lock(&CHANGED).contains(&id))
}

/// What makes a file another one than all others: the device, and the number there.
type FileId = (u64, u64);

fn id_of(file: &File) -> io::Result<FileId> {
    let mut stat = MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `fstat` writes the struct when it succeeds.
    let stat = unsafe {
        if libc::fstat(file.as_raw_fd(), stat.as_mut_ptr()) != 0 {
            return Err(Error::last_os_error());
        }
        stat.assume_init()
    };
    Ok((stat.st_dev, stat.st_ino))
}

/// The files with changes by [`write_all_at`] that may not be on the disk.
static CHANGED: Mutex<Vec<FileId>> = Mutex::new(Vec::new());

static CLAIMED: Mutex<Vec<FileId>> = Mutex::new(Vec::new());

/// Says that a file is in use, until it is dropped.
pub(crate) struct Claim(FileId);

impl Drop for Claim {
    fn drop(&mut self) {
        lock(&CLAIMED).retain(|id| *id != self.0);
    }
}

/// `None` if the program uses the file already, by another path.
pub(crate) fn claim(file: &File) -> io::Result<Option<Claim>> {
    let id = id_of(file)?;
    let mut claimed = lock(&CLAIMED);
    if claimed.contains(&id) {
        return Ok(None);
    }
    claimed.push(id);
    Ok(Some(Claim(id)))
}

// --- Memory --------------------------------------------------------------------------------------------------------

/// Words, because the nodes start at multiples of 8. Those who have the address change them.
type Words = Box<[Cell<u64>]>;

fn new_words(size: usize) -> io::Result<Words> {
    let mut words = Vec::new();
    let len = size.div_ceil(size_of::<u64>());
    words.try_reserve_exact(len).map_err(|_| Error::from_raw_os_error(libc::ENOMEM))?;
    words.resize(len, Cell::new(0));
    Ok(words.into())
}

/// A part of a file in memory.
struct Part {
    file: FileId,
    offset: u64,
    size: usize,
    words: Words,
}

// SAFETY: there is one thread.
unsafe impl Send for Part {}
// SAFETY: as above.
unsafe impl Sync for Part {}

impl Part {
    fn addr(&self) -> *mut u8 {
        self.words.as_ptr().cast_mut().cast()
    }

    /// Where this has the bytes `start..end` of the file, as far as it has them: the position in this, and in the file.
    fn overlap(&self, start: u64, end: u64) -> Option<(usize, core::ops::Range<u64>)> {
        let range = start.max(self.offset)..end.min(self.offset + self.size as u64);
        (!range.is_empty()).then(|| ((range.start - self.offset) as usize, range))
    }
}

/// All parts of files that are in memory.
static PARTS: Mutex<Vec<Weak<Part>>> = Mutex::new(Vec::new());

/// Memory that this owns, or shares. It only gives away the address: who uses that must know what others do with the memory.
pub(crate) struct Memory(Content);

enum Content {
    Anonymous(Words),
    File {
        part: Arc<Part>,
        /// Where this starts in the part.
        start: usize,
        size: usize,
        file: Arc<File>,
        /// Why a change is not in the file.
        error: Cell<Option<i32>>,
    },
}

// SAFETY: there is one thread.
unsafe impl Send for Memory {}
// SAFETY: as above.
unsafe impl Sync for Memory {}

impl Memory {
    pub(crate) fn of_file(file: &Arc<File>, _writable: bool, size: usize, offset: u64) -> io::Result<Self> {
        let id = id_of(file)?;
        let mut parts = lock(&PARTS);
        parts.retain(|part| part.strong_count() > 0);
        let end = offset + size as u64;
        let has_all = |part: &Arc<Part>| part.file == id && part.offset <= offset && end <= part.offset + part.size as u64;
        let part = match parts.iter().filter_map(Weak::upgrade).find(has_all) {
            Some(part) => part,
            None => {
                let mut words = new_words(size)?;
                // SAFETY: these are the bytes of the words, which nothing else uses yet.
                let mut bytes = unsafe { core::slice::from_raw_parts_mut(words.as_mut_ptr().cast::<u8>(), size) };
                let mut pos = offset;
                while !bytes.is_empty() {
                    match read_at(file, bytes, pos)? {
                        // The rest is after the end of the file.
                        0 => break,
                        read => (bytes, pos) = (&mut bytes[read..], pos + read as u64),
                    }
                }
                let part = Arc::new(Part { file: id, offset, size, words });
                parts.push(Arc::downgrade(&part));
                part
            }
        };
        let start = (offset - part.offset) as usize;
        Ok(Memory(Content::File { part, start, size, file: file.clone(), error: Cell::new(None) }))
    }

    /// Memory with zeros, which belongs to no file.
    pub(crate) fn anonymous(size: usize) -> io::Result<Self> {
        new_words(size).map(|words| Memory(Content::Anonymous(words)))
    }

    /// There are no addresses without memory.
    pub(crate) fn reserved(_: usize) -> io::Result<Self> {
        Err(ErrorKind::Unsupported.into())
    }

    pub(crate) fn addr(&self) -> *mut u8 {
        match &self.0 {
            Content::Anonymous(words) => words.as_ptr().cast_mut().cast(),
            Content::File { part, start, .. } => part.addr().wrapping_add(*start),
        }
    }

    pub(crate) fn map_file(&self, _: usize, _: usize, _: &File, _: bool, _: u64) -> bool {
        false
    }

    pub(crate) fn map_anonymous(&self, _: usize, _: usize) -> bool {
        false
    }

    /// Someone changed `len` bytes at `start`, which this must have. [`flush`](Self::flush) says if they could not be written.
    pub(crate) fn written(&self, start: usize, len: usize) {
        let Content::File { part, start: first, size, file, error } = &self.0 else { return };
        assert!(start <= *size && len <= size - start, "the change is not in this memory");
        let start = first + start;
        let pos = part.offset + start as u64;
        // SAFETY: the part has these bytes, and there is no other thread that could change them.
        let bytes = unsafe { core::slice::from_raw_parts(part.addr().add(start), len) };
        if let Err(failure) = write_all_at(file, bytes, pos) {
            error.set(Some(failure.raw_os_error().unwrap_or(libc::EIO)));
        }
        for other in lock(&PARTS).iter().filter_map(Weak::upgrade) {
            if other.file != part.file || Arc::ptr_eq(&other, part) {
                continue;
            }
            if let Some((to, range)) = other.overlap(pos, pos + len as u64) {
                let from = &bytes[(range.start - pos) as usize..(range.end - pos) as usize];
                // SAFETY: the other part has room for these bytes, and it is other memory.
                unsafe { other.addr().add(to).copy_from_nonoverlapping(from.as_ptr(), from.len()) };
            }
        }
    }

    /// Fails if a change could not be written to the file.
    pub(crate) fn flush(&self) -> io::Result<()> {
        match &self.0 {
            Content::File { error, .. } => error.get().map_or(Ok(()), |error| Err(Error::from_raw_os_error(error))),
            Content::Anonymous(_) => Ok(()),
        }
    }

    /// Waits until the changes are on the disk.
    pub(crate) fn sync(&self, _: usize) -> io::Result<()> {
        self.flush()?;
        if let Content::File { file, part, .. } = &self.0 {
            // This is for the whole file, so the other parts need no wait of their own.
            if lock(&CHANGED).contains(&part.file) {
                file.sync_data()?;
                lock(&CHANGED).retain(|id| *id != part.file);
            }
        }
        Ok(())
    }
}
