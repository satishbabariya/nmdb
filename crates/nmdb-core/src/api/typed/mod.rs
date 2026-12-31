//! Objects as structs of the program: `#[derive(Model)]` makes a class of a struct, and with it the functions of
//! [`View`](super::View) and [`Transaction`](super::Transaction) know the types of all properties.
//!
//! This is a layer on the functions that take names, so it has nothing to do with the file.

#![forbid(unsafe_code)]

mod collections;
mod condition;
mod field;
mod model;
mod query;

pub use collections::{List, ListMut, Map, MapMut, Set, SetMut};
pub use condition::{Column, Comparable, Condition, Number, Order, Ordered, Text};
pub use field::{Element, Field, Key, Scalar};
pub use model::{Embedded, Entity, Keyed, Model, Models};
pub use query::{Query, Results};
