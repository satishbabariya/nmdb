//! The requests of HTTP.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::Router;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value as Json};
use tokio::task::spawn_blocking;
use tower_http::cors::CorsLayer;
use tower_http::services::ServeDir;

use crate::databases::Databases;
use crate::error::{Error, Result};
use crate::live;
use crate::request::{Changes, Query};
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
        .layer(DefaultBodyLimit::max(MAX_BODY))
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

fn parse<T: DeserializeOwned>(body: &[u8]) -> Result<T> {
    serde_json::from_slice(body).map_err(|error| Error::invalid(error.to_string()))
}

fn answer(json: &Json) -> Response {
    // The answers are private, and are old after the next write.
    ([(CONTENT_TYPE, "application/json"), (axum::http::header::CACHE_CONTROL, "no-store")], json.to_string()).into_response()
}

type Shared = State<Arc<Server>>;

async fn read(State(server): Shared, Path(database): Path<String>, headers: HeaderMap, body: Bytes) -> Result<Response> {
    server.authorize(&token(&headers)?, &database, Need::Read).await?;
    let open = server.databases.get(&database).await?;
    let permit = open.reads.clone().acquire_owned().await.map_err(Error::internal)?;
    spawn_blocking(move || {
        let _permit = permit;
        let classes = &server.databases.classes;
        let (request, shape) = parse::<Query>(&body)?.compile(classes)?;
        Ok(answer(&shape.to_json(classes, &open.store.read(&request)?)?))
    })
    .await?
}

/// Makes all changes, or none.
async fn write(State(server): Shared, Path(database): Path<String>, headers: HeaderMap, body: Bytes) -> Result<Response> {
    server.authorize(&token(&headers)?, &database, Need::Write).await?;
    let open = server.databases.get(&database).await?;
    let permit = open.writes.clone().acquire_owned().await.map_err(Error::internal)?;
    spawn_blocking(move || {
        let _permit = permit;
        let changes = parse::<Changes>(&body)?.changes;
        let mut results = Vec::with_capacity(changes.len());
        open.store.write(|writer| {
            for (index, change) in changes.iter().enumerate() {
                let result = change.apply(writer, &server.databases.classes);
                results.push(result.map_err(|error| error.at(format!("changes[{index}]")))?);
            }
            Ok::<_, Error>(())
        })?;
        Ok(answer(&json!({ "results": results })))
    })
    .await?
}

async fn live(State(server): Shared, Path(database): Path<String>, headers: HeaderMap, body: Bytes) -> Result<Response> {
    let token = token(&headers)?;
    server.authorize(&token, &database, Need::Read).await?;
    live::live(server, database, token, parse(&body)?).await
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct NewToken {
    #[serde(default)]
    read_only: bool,
}

/// Makes a token for a database, and the database if there is none.
async fn create_token(State(server): Shared, Path(database): Path<String>, headers: HeaderMap, body: Bytes) -> Result<Response> {
    server.authorize(&token(&headers)?, &database, Need::Admin).await?;
    let NewToken { read_only } = if body.is_empty() { NewToken::default() } else { parse(&body)? };
    spawn_blocking(move || {
        server.databases.create(&database)?;
        let token = server.tokens.create(&Access::Database { name: database, can_write: !read_only })?;
        Ok(answer(&json!({ "token": token })))
    })
    .await?
}

async fn revoke_all(State(server): Shared, Path(database): Path<String>, headers: HeaderMap) -> Result<Response> {
    server.authorize(&token(&headers)?, &database, Need::Admin).await?;
    spawn_blocking(move || Ok(answer(&json!({ "revoked": server.tokens.revoke_all(Some(&database))? })))).await?
}

/// Makes the token of the request itself invalid.
async fn revoke(State(server): Shared, headers: HeaderMap) -> Result<Response> {
    let token = token(&headers)?;
    spawn_blocking(move || Ok(answer(&json!({ "revoked": u8::from(server.tokens.revoke(&token)?) })))).await?
}
