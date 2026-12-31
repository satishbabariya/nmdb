//! What the engine needs from the operating system and the standard library does not have in the same way everywhere: memory for a
//! file, the numbers of errors, and some operations on files.

#[cfg(unix)]
#[path = "system/unix.rs"]
mod chosen;
#[cfg(windows)]
#[path = "system/windows.rs"]
mod chosen;
#[cfg(target_os = "wasi")]
#[path = "system/wasi.rs"]
mod chosen;

pub(crate) use chosen::*;
