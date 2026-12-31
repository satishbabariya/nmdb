//! Answers that follow the data: the client gets each new one as a server-sent event.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::stream;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{watch, Notify, OwnedSemaphorePermit};
use tokio::task::spawn_blocking;

use crate::databases::Open;
use crate::error::{Error, Result};
use crate::http::{Need, Server};
use crate::request::{Query, Shape};

/// How often a client gets a sign of life. A connection that is gone is noticed by it, and so is a token that is not valid any more.
const PAUSE: Duration = Duration::from_secs(15);
const MAX_QUERIES: usize = 100;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Queries {
    queries: Vec<Query>,
}

/// Only the newest answer is kept, so a slow client does not fill the memory.
type Newest = Option<core::result::Result<Arc<Vec<u8>>, nmdb_bridge::Error>>;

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
    _permit: OwnedSemaphorePermit,
}

impl Drop for Live {
    fn drop(&mut self) {
        self.answers.iter().for_each(|(id, ..)| self.open.store.forget(*id));
    }
}

/// Answers when each query has its first answer, so that a mistake in one of them is an error of the request.
pub async fn live(server: Arc<Server>, database: String, token: String, queries: Queries) -> Result<Response> {
    if queries.queries.is_empty() || queries.queries.len() > MAX_QUERIES {
        return Err(Error::invalid(format!("There must be 1 to {MAX_QUERIES} queries")));
    }
    let open = server.databases.get(&database).await?;
    let permit = open.streams.clone().try_acquire_owned().map_err(|_| {
        Error::new(axum::http::StatusCode::TOO_MANY_REQUESTS, "tooManyStreams", "Too many clients wait for changes of this database")
    })?;
    let mut live = Live { server, database, token, open, answers: Vec::new(), turn: 0, news: Arc::default(), _permit: permit };
    for (index, query) in queries.queries.iter().enumerate() {
        let (request, shape) = query.compile(&live.server.databases.classes).map_err(|error| error.at(format!("queries[{index}]")))?;
        let (sender, receiver) = watch::channel(None);
        let news = live.news.clone();
        let deliver = move |answer: core::result::Result<&[u8], &nmdb_bridge::Error>| {
            sender.send_replace(Some(answer.map(|bytes| Arc::new(bytes.to_vec())).map_err(Clone::clone)));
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
            Ok(event) => Some((Ok::<_, Infallible>(event), Some(live))),
            Err(error) => {
                let data = json!({ "error": { "kind": error.kind, "message": error.message } });
                Some((Ok(Event::default().event("error").data(data.to_string())), None))
            }
        }
    });
    // Without the header, some proxies would keep the events until there are more.
    Ok(([("x-accel-buffering", "no")], Sse::new(events)).into_response())
}

impl Live {
    async fn next(&mut self) -> Result<Event> {
        loop {
            for offset in 0..self.answers.len() {
                let index = (self.turn + offset) % self.answers.len();
                let (_, _, receiver) = &mut self.answers[index];
                match receiver.has_changed() {
                    Ok(true) => return self.event(index).await,
                    Ok(false) => {}
                    Err(_) => {
                        self.server.databases.forget(&self.database);
                        return Err(Error::internal("the thread of a database ended"));
                    }
                }
            }
            if tokio::time::timeout(PAUSE, self.news.notified()).await.is_err() {
                self.check().await?;
                return Ok(Event::default().comment(""));
            }
        }
    }

    async fn event(&mut self, index: usize) -> Result<Event> {
        self.check().await?;
        self.turn = index + 1;
        let (_, shape, receiver) = &mut self.answers[index];
        let answer = receiver.borrow_and_update().clone().expect("there was a first answer")?;
        let classes = self.server.databases.classes.clone();
        let shape = shape.clone();
        let make = move || Ok::<_, Error>(json!({ "query": index, "answer": shape.to_json(&classes, &answer)? }).to_string());
        Ok(Event::default().data(spawn_blocking(make).await??))
    }

    async fn check(&self) -> Result<()> {
        self.server.authorize(&self.token, &self.database, Need::Read).await
    }
}
