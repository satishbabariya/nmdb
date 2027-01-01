//! Queries, changes and objects as JSON. The server and the version for web browsers have the same.
//!
//! This makes the messages of [`nmdb_bridge::wire`] of JSON, and JSON of the answers. The README of `nmdb-server` describes the JSON.

#![forbid(unsafe_code)]

mod classes;
mod error;
mod request;
mod values;

pub use classes::Classes;
pub use error::{Error, Result};
pub use request::{Changes, Limits, Query, Shape};
pub use values::hex;
