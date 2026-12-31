//! [`Error`]

use nmdb::ErrorKind;

/// Why an operation failed. The other language gets the number of the kind, and the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: String,
}

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Error { kind, message: message.into() }
    }

    /// The number of the kind. It never changes, because the other languages have a list of them.
    pub fn number(&self) -> u8 {
        use ErrorKind::*;
        match self.kind {
            FileNotFound => 1,
            FileExists => 2,
            PermissionDenied => 3,
            DiskFull => 4,
            Io => 5,
            InvalidFile => 6,
            WrongKey => 7,
            UnsupportedFile => 8,
            AlreadyOpen => 9,
            Schema => 10,
            Query => 11,
            NoSuchClass => 12,
            NoSuchProperty => 13,
            NotFound => 14,
            DuplicateKey => 15,
            TypeMismatch => 16,
            OutOfBounds => 17,
            TooLarge => 18,
            InvalidArgument => 19,
            NotAllowed => 20,
            _ => 0,
        }
    }

    /// The number of the kind, and the text.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = vec![self.number()];
        bytes.extend_from_slice(self.message.as_bytes());
        bytes
    }
}

impl From<nmdb::Error> for Error {
    fn from(error: nmdb::Error) -> Self {
        let message = match error.path() {
            Some(path) if !error.to_string().contains(&*path.to_string_lossy()) => format!("{error} ({})", path.display()),
            _ => error.to_string(),
        };
        Error { kind: error.kind(), message }
    }
}
