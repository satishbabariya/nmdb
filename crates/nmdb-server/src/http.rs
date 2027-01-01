//! The requests of HTTP.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::header::{AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::Router;
use futures_util::StreamExt;
use nmdb_bridge::{Answer, ErrorKind, Memory, Reserved};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value as Json};
use tokio::task::spawn_blocking;
use tokio::time::timeout;
use tower_http::cors::CorsLayer;
use tower_http::services::ServeDir;

use nmdb_json::{Changes, Query};

use crate::databases::{Databases, MAX_ANSWER, ROWS};
use crate::error::{Error, Result};
use crate::live;
use crate::sending;
use crate::tokens::{Access, Tokens};

const MAX_BODY: usize = 24 << 20;

pub struct Server {
    pub tokens: Tokens,
    pub databases: Databases,
}

/// What a request does with a database.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Need {
    Read,
    Write,
    Admin,
}

pub fn app(server: Arc<Server>, web: Option<PathBuf>, origins: &[String]) -> core::result::Result<Router, Box<dyn std::error::Error>> {
    let mut app = Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/nmdb.js", get(|| async { ([(CONTENT_TYPE, "text/javascript; charset=utf-8")], include_str!("nmdb.js")) }))
        .route("/v1/token", delete(revoke))
        .route("/v1/databases/{database}/read", post(read))
        .route("/v1/databases/{database}/write", post(write))
        .route("/v1/databases/{database}/live", post(live))
        .route("/v1/databases/{database}/tokens", post(create_token).delete(revoke_all))
        .route("/v1/{*path}", axum::routing::any(|| async { Error::new(StatusCode::NOT_FOUND, "noSuchPath", "There is no such path") }))
        .with_state(server);
    if let Some(folder) = web {
        app = app.fallback_service(ServeDir::new(folder));
    }
    if !origins.is_empty() {
        let layer = CorsLayer::new().allow_methods([Method::POST, Method::DELETE]).allow_headers([AUTHORIZATION, CONTENT_TYPE]);
        app = app.layer(if origins.iter().any(|origin| origin == "*") {
            layer.allow_origin(tower_http::cors::Any)
        } else {
            layer.allow_origin(origins.iter().map(|origin| origin.parse()).collect::<core::result::Result<Vec<HeaderValue>, _>>()?)
        });
    }
    Ok(app)
}

fn token(headers: &HeaderMap) -> Result<String> {
    let value = headers.get(AUTHORIZATION).and_then(|value| value.to_str().ok());
    match value.and_then(|value| value.split_once(' ')) {
        Some((scheme, token)) if scheme.eq_ignore_ascii_case("bearer") => Ok(token.trim().into()),
        _ => Err(Error::new(StatusCode::UNAUTHORIZED, "noToken", "The request needs the header \"Authorization: Bearer <token>\"")),
    }
}

impl Server {
    pub async fn authorize(self: &Arc<Self>, token: &str, database: &str, need: Need) -> Result<()> {
        let (server, token) = (self.clone(), token.to_string());
        let access = spawn_blocking(move || server.tokens.find(&token)).await??;
        let is_allowed = match access {
            None => return Err(Error::new(StatusCode::UNAUTHORIZED, "invalidToken", "The token is not valid")),
            Some(Access::Admin) => true,
            Some(Access::Database { name, can_write }) => name == database && (need == Need::Read || need == Need::Write && can_write),
        };
        // It is the same error if there is no such database, so that nobody learns the names of the others.
        if is_allowed { Ok(()) } else { Err(Error::new(StatusCode::FORBIDDEN, "notAllowed", "The token is not for this")) }
    }
}

/// The error of a request that does not fit in the memory. The bridge says it for answers.
fn of_request(error: nmdb_bridge::Error) -> Error {
    match error.kind {
        ErrorKind::TooLarge => Error::new(StatusCode::PAYLOAD_TOO_LARGE, "tooLarge", "The request is too large. Send less at a time"),
        _ => error.into(),
    }
}

/// Gets the body of a request, which the caller allowed before. A slow client does not keep the memory for long.
async fn receive(body: Body, memory: &Arc<Memory>) -> Result<Answer> {
    let mut received = Answer::new(memory, MAX_BODY);
    let mut parts = body.into_data_stream();
    let receive_all = async {
        while let Some(part) = parts.next().await {
            let part = part.map_err(|error| Error::invalid(format!("The request did not arrive: {error}")))?;
            received.add(&part).map_err(of_request)?;
        }
        Ok::<_, Error>(())
    };
    let too_slow = |_| Error::new(StatusCode::REQUEST_TIMEOUT, "tooSlow", "The request did not arrive in time");
    timeout(sending::patience(MAX_BODY), receive_all).await.map_err(too_slow)??;
    Ok(received)
}

/// Reads JSON. What is made of it counts as used memory as long as the second value is there.
fn parse<T: DeserializeOwned>(body: Answer, memory: &Arc<Memory>) -> Result<(T, Reserved)> {
    /// More than what a value needs, first as JSON and then for the engine. The bytes of its text come to it.
    const VALUE: usize = 96;
    // Each value but the first comes after one of these. They can also be in a text, so the number can be too high.
    let values = 1 + body.iter().filter(|byte| matches!(byte, b',' | b':' | b'[' | b'{')).count();
    let mut used = Reserved::new(memory);
    used.add(body.len() + values * VALUE).map_err(of_request)?;
    Ok((serde_json::from_slice(&body).map_err(|error| Error::invalid(error.to_string()))?, used))
}

fn respond(text: Answer) -> Response {
    // The answers are private, and are old after the next write.
    ([(CONTENT_TYPE, "application/json"), (CACHE_CONTROL, "no-store")], sending::body(text)).into_response()
}

/// A small answer, or one that was counted before.
fn json_text(json: &Json, memory: &Arc<Memory>) -> Result<Answer> {
    let mut text = Answer::new(memory, MAX_ANSWER);
    text.add(json.to_string().as_bytes())?;
    Ok(text)
}

type Shared = State<Arc<Server>>;

async fn read(State(server): Shared, Path(database): Path<String>, headers: HeaderMap, body: Body) -> Result<Response> {
    server.authorize(&token(&headers)?, &database, Need::Read).await?;
    let open = server.databases.get(&database).await?;
    let body = receive(body, &open.memory).await?;
    let permit = open.reads.clone().acquire_owned().await.map_err(Error::internal)?;
    spawn_blocking(move || {
        let _permit = permit;
        let classes = &server.databases.classes;
        let (query, _used) = parse::<Query>(body, &open.memory)?;
        let (request, shape) = query.compile(classes, ROWS)?;
        let found = open.store.read(&request)?;
        let mut text = Answer::new(&open.memory, MAX_ANSWER);
        shape.to_json(&mut text, classes, &found)?;
        Ok::<_, Error>(text)
    })
    .await?
    .map(respond)
}

/// Makes all changes, or none.
async fn write(State(server): Shared, Path(database): Path<String>, headers: HeaderMap, body: Body) -> Result<Response> {
    server.authorize(&token(&headers)?, &database, Need::Write).await?;
    let open = server.databases.get(&database).await?;
    let body = receive(body, &open.memory).await?;
    let permit = open.writes.clone().acquire_owned().await.map_err(Error::internal)?;
    spawn_blocking(move || {
        let _permit = permit;
        let (Changes { changes }, _used) = parse(body, &open.memory)?;
        let mut results = Vec::with_capacity(changes.len());
        open.store.write(|writer| {
            for (index, change) in changes.iter().enumerate() {
                let result = change.apply(writer, &server.databases.classes);
                results.push(result.map_err(|error| error.at(format!("changes[{index}]")))?);
            }
            Ok::<_, Error>(())
        })?;
        json_text(&json!({ "results": results }), &open.memory)
    })
    .await?
    .map(respond)
}

async fn live(State(server): Shared, Path(database): Path<String>, headers: HeaderMap, body: Body) -> Result<Response> {
    let token = token(&headers)?;
    server.authorize(&token, &database, Need::Read).await?;
    let open = server.databases.get(&database).await?;
    let body = receive(body, &open.memory).await?;
    let (queries, _used) = parse(body, &open.memory)?;
    live::live(server, database, token, open, queries).await
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct NewToken {
    #[serde(default)]
    read_only: bool,
}

/// Makes a token for a database, and the database if there is none.
async fn create_token(State(server): Shared, Path(database): Path<String>, headers: HeaderMap, body: Body) -> Result<Response> {
    server.authorize(&token(&headers)?, &database, Need::Admin).await?;
    let memory = &server.databases.limits.memory;
    let body = receive(body, memory).await?;
    let NewToken { read_only } = if body.is_empty() { NewToken::default() } else { parse(body, memory)?.0 };
    spawn_blocking(move || {
        server.databases.create(&database)?;
        let token = server.tokens.create(&Access::Database { name: database, can_write: !read_only })?;
        json_text(&json!({ "token": token }), &server.databases.limits.memory)
    })
    .await?
    .map(respond)
}

async fn revoke_all(State(server): Shared, Path(database): Path<String>, headers: HeaderMap) -> Result<Response> {
    server.authorize(&token(&headers)?, &database, Need::Admin).await?;
    let revoked = spawn_blocking(move || Ok::<_, Error>((server.tokens.revoke_all(Some(&database))?, server))).await?;
    revoked.and_then(|(count, server)| json_text(&json!({ "revoked": count }), &server.databases.limits.memory)).map(respond)
}

/// Makes the token of the request itself invalid.
async fn revoke(State(server): Shared, headers: HeaderMap) -> Result<Response> {
    let token = token(&headers)?;
    let revoked = spawn_blocking(move || Ok::<_, Error>((server.tokens.revoke(&token)?, server))).await?;
    revoked.and_then(|(was_valid, server)| json_text(&json!({ "revoked": u8::from(was_valid) }), &server.databases.limits.memory)).map(respond)
}
