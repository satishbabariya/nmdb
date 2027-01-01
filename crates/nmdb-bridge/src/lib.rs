//! What the versions of nmdb for Swift and Kotlin have in common.
//!
//! A call from one language to another is slow, and each value that is passed needs code on both sides. So there are few functions here, and
//! each takes and returns bytes with everything: a whole object, or all that a query finds. [`wire`] describes the bytes.
//!
//! Objects are values there: a struct of Swift or a data class of Kotlin is a copy of the object, which stays as it is. A [`Store`] is for all
//! threads. A read uses the newest version of the data that this program knows, and a write has a transaction for one thread.

#![forbid(unsafe_code)]

mod data;
mod error;
#[cfg(not(target_os = "wasi"))]
pub mod handles;
#[cfg_attr(target_os = "wasi", path = "follower_without_threads.rs")]
mod follower;
mod live;
mod memory;
mod request;
mod schema;
mod store;
pub mod wire;

pub use error::Error;
pub use nmdb::ErrorKind;
pub use live::Deliver;
pub use memory::{Answer, Memory, Reserved};
pub use store::{Limits, Store, Writer};

pub type Result<T> = core::result::Result<T, Error>;
