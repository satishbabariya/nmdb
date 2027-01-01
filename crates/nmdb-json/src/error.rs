//! [`Error`]: why a query or a change failed.

use nmdb::ErrorKind;

#[derive(Clone, Debug)]
pub struct Error {
    /// The status of HTTP that fits. It is 500 for what is not a mistake in the request.
    pub status: u16,
    /// A name for programs. The message is for people, and can change.
    pub kind: String,
    pub message: String,
}

pub type Result<T> = core::result::Result<T, Error>;

const BAD_REQUEST: u16 = 400;
pub(crate) const NOT_FOUND: u16 = 404;
pub(crate) const CONFLICT: u16 = 409;
const INTERNAL: u16 = 500;
const BUSY: u16 = 503;

impl Error {
    pub fn new(status: u16, kind: &str, message: impl Into<String>) -> Self {
        Error { status, kind: kind.into(), message: message.into() }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(BAD_REQUEST, "invalidRequest", message)
    }

    pub fn internal(message: impl core::fmt::Display) -> Self {
        Self::new(INTERNAL, "internal", message.to_string())
    }

    pub fn is_internal(&self) -> bool {
        self.status == INTERNAL
    }

    /// Says where in the request the problem is.
    pub fn at(mut self, place: impl core::fmt::Display) -> Self {
        if !self.is_internal() {
            self.message = format!("{place}: {}", self.message);
        }
        self
    }
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl From<nmdb_bridge::Error> for Error {
    fn from(error: nmdb_bridge::Error) -> Self {
        use ErrorKind::*;
        let status = match error.kind {
            NotFound => NOT_FOUND,
            DuplicateKey => CONFLICT,
            Query | NoSuchClass | NoSuchProperty | TypeMismatch | OutOfBounds | TooLarge | InvalidArgument | NotAllowed => BAD_REQUEST,
            // Not a status that says to try again, because the same query takes as long the next time.
            TimedOut => BAD_REQUEST,
            OutOfMemory => return Self::new(BUSY, "busy", error.message),
            _ => INTERNAL,
        };
        let mut kind = format!("{:?}", error.kind);
        kind[..1].make_ascii_lowercase();
        Error { status, kind, message: error.message }
    }
}
