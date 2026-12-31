//! The bytes that the languages send each other.
//!
//! Numbers are little-endian. A text is its length as a `u32` and its bytes in UTF-8.
//!
//! A value starts with one of the [tags](tag):
//!
//! | Tag | What follows |
//! |---|---|
//! | `NULL` | nothing |
//! | `INT` | `i64` |
//! | `BOOL` | `u8` |
//! | `FLOAT` | `f32` |
//! | `DOUBLE` | `f64` |
//! | `STRING`, `BINARY`, `DECIMAL` | a text, or bytes as a text |
//! | `TIMESTAMP` | the seconds since 1970 as `i64`, and the nanoseconds as `i32`, with the same sign |
//! | `OBJECT_ID`, `UUID` | 12 or 16 bytes |
//! | `LIST` (also for a set) | `u32` elements, each a value |
//! | `MAP` | `u32` elements, each a text and a value |
//! | `PART` | the values of the properties |
//!
//! An object is the values of its properties, in the order in which the class was declared. A link is the primary key of the object that it
//! is to.
//!
//! ## To open a database
//!
//! The path as a text; `u8` that is 1 if the data stays in memory; `u8` that is 1 if a key with 64 bytes follows; `u64` for the version of the
//! classes; `u16` classes. A class is its name; `u8` that is 1 for a part; `u16` properties. A property is its name; its old name, or an empty
//! text; `u8` for the [type](kind); `u8` for the [flags](flag); `u8` for the [collection](collection); the name of the class of a link or a part,
//! or an empty text.
//!
//! ## To read
//!
//! One of the [requests](request):
//!
//! | Request | What follows | The answer |
//! |---|---|---|
//! | `ROWS` | a query | `u32` objects |
//! | `COUNT` | a query | `u64` |
//! | `FIND` | `u16` for the class, and the primary key as a value | `u32` objects: 0 or 1 |
//! | `MIN`, `MAX`, `SUM`, `AVERAGE` | the name of a property, and a query | a value |
//!
//! A query is `u16` for the class; the text of the condition and the order; `u16` arguments, each a value; `u32` for the objects to skip at
//! the start; `u32` for the objects to return at most. In the text, a name of a property has backticks around it: a property can have a name that
//! the language of queries also has.
//!
//! ## To write
//!
//! One of the [commands](command):
//!
//! | Command | What follows | The answer |
//! |---|---|---|
//! | `INSERT`, `UPDATE`, `PUT` | `u16` for the class, and an object | `u8` that is 1 if the object is new |
//! | `DELETE` | `u16` for the class, and the primary key as a value | `u8` that is 1 if there was one |
//! | `DELETE_WHERE` | a query, which has no limit | `u64` for the number of objects |
//!
//! `INSERT` fails if there is an object with this key, `UPDATE` fails if there is none, and `PUT` takes both.

use nmdb::dynamic::Value;
use nmdb::ErrorKind;

use crate::{Error, Result};

pub mod tag {
    pub const NULL: u8 = 0;
    pub const INT: u8 = 1;
    pub const BOOL: u8 = 2;
    pub const FLOAT: u8 = 3;
    pub const DOUBLE: u8 = 4;
    pub const STRING: u8 = 5;
    pub const BINARY: u8 = 6;
    pub const TIMESTAMP: u8 = 7;
    pub const OBJECT_ID: u8 = 8;
    pub const UUID: u8 = 9;
    pub const DECIMAL: u8 = 10;
    pub const LIST: u8 = 11;
    pub const MAP: u8 = 12;
    pub const PART: u8 = 13;
}

/// The types of properties. The first ten are the tags of their values.
pub mod kind {
    pub const LINK: u8 = 11;
    pub const PART: u8 = 12;
}

pub mod flag {
    pub const OPTIONAL: u8 = 1;
    pub const INDEX: u8 = 2;
    pub const FULL_TEXT: u8 = 4;
    pub const KEY: u8 = 8;
}

pub mod collection {
    pub const NONE: u8 = 0;
    pub const LIST: u8 = 1;
    pub const SET: u8 = 2;
    pub const MAP: u8 = 3;
}

pub mod request {
    pub const ROWS: u8 = 1;
    pub const COUNT: u8 = 2;
    pub const FIND: u8 = 3;
    pub const MIN: u8 = 4;
    pub const MAX: u8 = 5;
    pub const SUM: u8 = 6;
    pub const AVERAGE: u8 = 7;
}

pub mod command {
    pub const INSERT: u8 = 1;
    pub const UPDATE: u8 = 2;
    pub const PUT: u8 = 3;
    pub const DELETE: u8 = 4;
    pub const DELETE_WHERE: u8 = 5;
}

pub(crate) fn invalid(message: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidArgument, message)
}

pub(crate) fn too_large() -> Error {
    Error::new(ErrorKind::TooLarge, "The result is too large. A query can have a limit")
}

/// Takes the parts of a message from its start.
#[derive(Clone)]
pub struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Reader(bytes)
    }

    pub fn slice(&mut self, len: usize) -> Result<&'a [u8]> {
        let (slice, rest) = self.0.split_at_checked(len).ok_or_else(|| invalid("A message between the languages is too short"))?;
        self.0 = rest;
        Ok(slice)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.slice(N)?.try_into().expect("the slice has this length"))
    }

    pub fn u8(&mut self) -> Result<u8> {
        self.array().map(|[byte]| byte)
    }

    pub fn u16(&mut self) -> Result<u16> {
        self.array().map(u16::from_le_bytes)
    }

    pub fn u32(&mut self) -> Result<u32> {
        self.array().map(u32::from_le_bytes)
    }

    pub fn u64(&mut self) -> Result<u64> {
        self.array().map(u64::from_le_bytes)
    }

    pub fn bytes(&mut self) -> Result<&'a [u8]> {
        let len = self.u32()?;
        self.slice(len as usize)
    }

    pub fn text(&mut self) -> Result<&'a str> {
        core::str::from_utf8(self.bytes()?).map_err(|_| invalid("A text is not valid UTF-8"))
    }

    /// What was not taken yet.
    pub fn rest(&self) -> &'a [u8] {
        self.0
    }

    pub fn end(&self) -> Result<()> {
        if self.0.is_empty() { Ok(()) } else { Err(invalid("A message between the languages is too long")) }
    }

    /// A value that is not a list, a map or a part.
    pub fn value(&mut self) -> Result<Value<'a>> {
        Ok(match self.u8()? {
            tag::NULL => Value::Null,
            tag::INT => Value::Int(self.array().map(i64::from_le_bytes)?),
            tag::BOOL => Value::Bool(self.u8()? != 0),
            tag::FLOAT => Value::Float(self.array().map(f32::from_le_bytes)?),
            tag::DOUBLE => Value::Double(self.array().map(f64::from_le_bytes)?),
            tag::STRING => Value::String(self.text()?),
            tag::BINARY => Value::Binary(self.bytes()?),
            tag::TIMESTAMP => {
                let seconds = self.array().map(i64::from_le_bytes)?;
                let nanoseconds = self.array().map(i32::from_le_bytes)?;
                let has_one_sign = seconds == 0 || nanoseconds == 0 || (seconds < 0) == (nanoseconds < 0);
                if nanoseconds.unsigned_abs() >= 1_000_000_000 || !has_one_sign {
                    return Err(invalid("A time has nanoseconds that are not valid"));
                }
                Value::Timestamp(seconds, nanoseconds)
            }
            tag::OBJECT_ID => Value::ObjectId(self.array()?),
            tag::UUID => Value::Uuid(self.array()?),
            tag::DECIMAL => Value::Decimal(self.text()?.parse()?),
            other => return Err(invalid(format!("There is no simple value with the tag {other}"))),
        })
    }
}

/// Adds the parts of a message to its end.
#[derive(Default)]
pub struct Message(pub Vec<u8>);

impl Message {
    pub fn u8(&mut self, value: u8) {
        self.0.push(value);
    }

    pub fn u16(&mut self, value: u16) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    pub fn u32(&mut self, value: u32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    pub fn u64(&mut self, value: u64) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    /// A number of elements or bytes.
    pub fn len(&mut self, len: usize) -> Result<()> {
        self.u32(len.try_into().map_err(|_| too_large())?);
        Ok(())
    }

    pub fn bytes(&mut self, bytes: &[u8]) -> Result<()> {
        self.len(bytes.len())?;
        self.0.extend_from_slice(bytes);
        Ok(())
    }

    /// The value must not be a link, a list or a dictionary.
    pub fn value(&mut self, value: Value) -> Result<()> {
        match value {
            Value::Null => self.u8(tag::NULL),
            Value::Int(value) => {
                self.u8(tag::INT);
                self.0.extend_from_slice(&value.to_le_bytes());
            }
            Value::Bool(value) => self.0.extend_from_slice(&[tag::BOOL, value.into()]),
            Value::Float(value) => {
                self.u8(tag::FLOAT);
                self.0.extend_from_slice(&value.to_le_bytes());
            }
            Value::Double(value) => {
                self.u8(tag::DOUBLE);
                self.0.extend_from_slice(&value.to_le_bytes());
            }
            Value::String(text) => {
                self.u8(tag::STRING);
                self.bytes(text.as_bytes())?;
            }
            Value::Binary(bytes) => {
                self.u8(tag::BINARY);
                self.bytes(bytes)?;
            }
            Value::Timestamp(seconds, nanoseconds) => {
                self.u8(tag::TIMESTAMP);
                self.0.extend_from_slice(&seconds.to_le_bytes());
                self.0.extend_from_slice(&nanoseconds.to_le_bytes());
            }
            Value::ObjectId(id) => {
                self.u8(tag::OBJECT_ID);
                self.0.extend_from_slice(&id);
            }
            Value::Uuid(id) => {
                self.u8(tag::UUID);
                self.0.extend_from_slice(&id);
            }
            Value::Decimal(value) => {
                self.u8(tag::DECIMAL);
                self.bytes(value.to_string().as_bytes())?;
            }
            other => return Err(Error::new(ErrorKind::TypeMismatch, format!("{other:?} is not a simple value"))),
        }
        Ok(())
    }
}
