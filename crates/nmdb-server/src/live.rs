//! Answers that follow the data: the client gets each new one as a server-sent event.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::header::{HeaderName, CACHE_CONTROL, CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use futures_util::stream;
use nmdb_bridge::Answer;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{watch, Notify, OwnedSemaphorePermit};
use tokio::task::spawn_blocking;

use nmdb_json::{Query, Shape};

use crate::databases::{Open, MAX_ANSWER, ROWS};
use crate::error::{Error, Result};
use crate::http::{Need, Server};
use crate::sending::Sending;

/// How often a client gets a sign of life. A connection that is gone is noticed by it, and so is a token that is not valid any more.
const PAUSE: Duration = Duration::from_secs(15);
const MAX_QUERIES: usize = 100;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Queries {
    queries: Vec<Query>,
}

/// Only the newest answer is kept, so a slow client does not fill the memory.
type Newest = Option<core::result::Result<Arc<Answer>, nmdb_bridge::Error>>;

struct Live {
    server: Arc<Server>,
    database: String,
    token: String,
    open: Arc<Open>,
    answers: Vec<(u64, Shape, watch::Receiver<Newest>)>,
    /// The query after the one of the last event. Each gets its turn, also if another one changes all the time.
    turn: usize,
    /// There is a new answer.
    news: Arc<Notify>,
    /// The event that the client gets now
    sending: Option<Sending>,
    _permit: OwnedSemaphorePermit,
}

impl Drop for Live {
    fn drop(&mut self) {
        self.answers.iter().for_each(|(id, ..)| self.open.store.forget(*id));
    }
}

/// Answers when each query has its first answer, so that a mistake in one of them is an error of the request.
pub async fn live(server: Arc<Server>, database: String, token: String, open: Arc<Open>, queries: Queries) -> Result<Response> {
    if queries.queries.is_empty() || queries.queries.len() > MAX_QUERIES {
        return Err(Error::invalid(format!("There must be 1 to {MAX_QUERIES} queries")));
    }
    let permit = open.streams.clone().try_acquire_owned().map_err(|_| {
        Error::new(axum::http::StatusCode::TOO_MANY_REQUESTS, "tooManyStreams", "Too many clients wait for changes of this database")
    })?;
    let mut live = Live { server, database, token, open, answers: Vec::new(), turn: 0, news: Arc::default(), sending: None, _permit: permit };
    for (index, query) in queries.queries.iter().enumerate() {
        let (request, shape) = query.compile(&live.server.databases.classes, ROWS).map_err(|error| error.at(format!("queries[{index}]")))?;
        let (sender, receiver) = watch::channel(None);
        let news = live.news.clone();
        let deliver = move |answer: core::result::Result<&Arc<Answer>, &nmdb_bridge::Error>| {
            sender.send_replace(Some(answer.cloned().map_err(Clone::clone)));
            news.notify_one();
        };
        let id = live.open.store.watch(&request, Box::new(deliver));
        live.answers.push((id, shape, receiver));
        // The next query comes only after this answer, so that a request with a mistake or with too much data ends early.
        let (_, _, receiver) = live.answers.last_mut().expect("it was added");
        let Ok(answer) = receiver.wait_for(Option::is_some).await else { return Err(Error::internal("the thread of a database ended")) };
        if let Some(Err(error)) = &*answer {
            return Err(Error::from(error.clone()).at(format!("queries[{index}]")));
        }
    }
    // `wait_for` has seen the answers, but the client has not.
    live.answers.iter_mut().for_each(|(_, _, receiver)| receiver.mark_changed());
    let events = stream::unfold(Some(live), |live| async {
        let mut live = live?;
        match live.next().await {
            Ok(part) => Some((part, Some(live))),
            Err(error) => {
                let data = json!({ "error": { "kind": error.kind, "message": error.message } });
                Some((Ok(format!("event: error\ndata: {data}\n\n").into()), None))
            }
        }
    });
    // Without the header, some proxies would keep the events until there are more.
    let headers = [(CONTENT_TYPE, "text/event-stream"), (CACHE_CONTROL, "no-store"), (HeaderName::from_static("x-accel-buffering"), "no")];
    Ok((headers, Body::from_stream(events)).into_response())
}

impl Live {
    /// The next part of an event. The error of the inner result ends the connection in the middle of one.
    async fn next(&mut self) -> Result<io::Result<Bytes>> {
        loop {
            match self.sending.as_mut().map_or(Ok(None), Sending::next) {
                Ok(Some(part)) => return Ok(Ok(part)),
                Ok(None) => self.sending = None,
                Err(error) => return Ok(Err(error)),
            }
            for offset in 0..self.answers.len() {
                let index = (self.turn + offset) % self.answers.len();
                let (_, _, receiver) = &mut self.answers[index];
                match receiver.has_changed() {
                    Ok(true) => {
                        self.sending = Some(self.event(index).await?);
                        break;
                    }
                    Ok(false) => {}
                    Err(_) => {
                        self.server.databases.forget(&self.database);
                        return Err(Error::internal("the thread of a database ended"));
                    }
                }
            }
            if self.sending.is_none() && tokio::time::timeout(PAUSE, self.news.notified()).await.is_err() {
                self.check().await?;
                return Ok(Ok(":\n\n".into()));
            }
        }
    }

    async fn event(&mut self, index: usize) -> Result<Sending> {
        self.check().await?;
        self.turn = index + 1;
        let (_, shape, receiver) = &mut self.answers[index];
        let answer = receiver.borrow_and_update().clone().expect("there was a first answer")?;
        let classes = self.server.databases.classes.clone();
        let shape = shape.clone();
        let mut text = Answer::new(&self.open.memory, MAX_ANSWER);
        let make = move || {
            text.add(format!("data: {{\"query\":{index},\"answer\":").as_bytes())?;
            shape.to_json(&mut text, &classes, &answer)?;
            text.add(b"}\n\n")?;
            Ok::<_, Error>(text)
        };
        Ok(Sending::new(spawn_blocking(make).await??))
    }

    async fn check(&self) -> Result<()> {
        self.server.authorize(&self.token, &self.database, Need::Read).await
    }
}
