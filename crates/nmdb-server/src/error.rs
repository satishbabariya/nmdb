//! [`Error`]: what a client gets if a request fails.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use nmdb::ErrorKind;
use serde_json::json;

#[derive(Clone, Debug)]
pub struct Error {
    pub status: StatusCode,
    /// A name for programs. The message is for people, and can change.
    pub kind: String,
    pub message: String,
}

pub type Result<T> = core::result::Result<T, Error>;

impl Error {
    pub fn new(status: StatusCode, kind: &str, message: impl Into<String>) -> Self {
        Error { status, kind: kind.into(), message: message.into() }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalidRequest", message)
    }

    /// The message can have paths and other things that are not for the client, so only the log gets it.
    pub fn internal(message: impl core::fmt::Display) -> Self {
        eprintln!("error: {message}");
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", "The server has a problem. Its log says more")
    }

    /// Says where in the request the problem is.
    pub fn at(mut self, place: impl core::fmt::Display) -> Self {
        if self.status != StatusCode::INTERNAL_SERVER_ERROR {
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
            NotFound => StatusCode::NOT_FOUND,
            DuplicateKey => StatusCode::CONFLICT,
            Query | NoSuchClass | NoSuchProperty | TypeMismatch | OutOfBounds | TooLarge | InvalidArgument | NotAllowed => {
                StatusCode::BAD_REQUEST
            }
            // Not a status that says to try again, because the same query takes as long the next time.
            TimedOut => StatusCode::BAD_REQUEST,
            OutOfMemory => return Self::new(StatusCode::SERVICE_UNAVAILABLE, "busy", error.message),
            _ => return Self::internal(error.message),
        };
        let mut kind = format!("{:?}", error.kind);
        kind[..1].make_ascii_lowercase();
        Error { status, kind, message: error.message }
    }
}

impl From<nmdb::Error> for Error {
    fn from(error: nmdb::Error) -> Self {
        nmdb_bridge::Error::from(error).into()
    }
}

impl From<tokio::task::JoinError> for Error {
    fn from(error: tokio::task::JoinError) -> Self {
        Self::internal(error)
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": { "kind": self.kind, "message": self.message } }))).into_response()
    }
}
