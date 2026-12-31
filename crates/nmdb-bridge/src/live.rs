//! The thread that waits for changes, and tells those who asked for them.

use core::future::Future;
use core::pin::pin;
use core::task::{Context, Poll, Waker};
use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::task::Wake;
use std::thread::{self, Thread};
use std::time::Duration;

use nmdb::{Changes, Database, ErrorKind, Watch};

use crate::request;
use crate::store::Shared;
use crate::Error;

/// Gets each new answer to a request. It is called in the thread of the store, so it should not take long.
pub type Deliver = Box<dyn FnMut(core::result::Result<&[u8], &Error>) + Send>;

pub(crate) enum Order {
    Watch { id: u64, request: Vec<u8>, deliver: Deliver },
    Forget(u64),
}

struct Live {
    request: Vec<u8>,
    deliver: Deliver,
    watch: Watch<Changes>,
    /// The watch does not see all changes that the answer can have.
    is_blind: bool,
    /// The last one, or `None` if that was an error.
    answer: Option<Vec<u8>>,
}

/// The answers that the lives keep, in bytes.
#[derive(Default)]
struct Kept(usize);

impl Live {
    /// Delivers the first answer. `None` if that is an error, which stays the only answer then.
    fn start(database: &Database, shared: &Shared, kept: &mut Kept, request: Vec<u8>, mut deliver: Deliver) -> Option<Self> {
        match request::watch(database, &shared.classes, &request) {
            Ok((watch, is_blind)) => {
                let mut live = Live { request, deliver, watch, is_blind, answer: None };
                live.answer(database, shared, kept);
                live.answer.is_some().then_some(live)
            }
            Err(error) => {
                deliver(Err(&error));
                None
            }
        }
    }

    /// Delivers the answer if it is another one now.
    fn update(&mut self, database: &Database, shared: &Shared, kept: &mut Kept) {
        // The first element has no changes, but the data can be newer than the first answer.
        if !self.watch.changes().is_empty() || self.is_blind {
            self.answer(database, shared, kept);
        }
    }

    fn answer(&mut self, database: &Database, shared: &Shared, kept: &mut Kept) {
        let others = kept.0 - self.kept();
        let answer = request::read(database, &shared.classes, &self.request).and_then(|answer| {
            if others.saturating_add(answer.len()) > shared.classes.max_answer {
                return Err(Error::new(ErrorKind::TooLarge, "The results of all live queries together are too large"));
            }
            Ok(answer)
        });
        match answer {
            Ok(answer) if self.answer.as_ref() == Some(&answer) => {}
            Ok(answer) => (self.deliver)(Ok(self.answer.insert(answer))),
            Err(error) => {
                self.answer = None;
                (self.deliver)(Err(&error));
            }
        }
        kept.0 = others + self.kept();
    }

    fn kept(&self) -> usize {
        self.answer.as_ref().map_or(0, Vec::len)
    }
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Runs until the sender of the orders is gone. Whoever sends an order wakes the thread.
pub(crate) fn run(mut database: Database, shared: &Shared, orders: &Receiver<Order>) {
    let waker = Waker::from(Arc::new(Unpark(thread::current())));
    let mut context = Context::from_waker(&waker);
    let mut lives: BTreeMap<u64, Live> = BTreeMap::new();
    let mut kept = Kept::default();
    // The version of the database is newer than the published one, because there was an error between the two.
    let mut is_late = false;
    loop {
        loop {
            match orders.try_recv() {
                Ok(Order::Watch { id, request, deliver }) => {
                    // The program can have read a newer version than the one of this thread, and must not go back to an older one.
                    // Without memory for that, the first answer is of the older version, and the next one follows.
                    is_late = shared.publish(&mut database).is_err();
                    if !is_late {
                        lives.values_mut().for_each(|live| live.update(&database, shared, &mut kept));
                    }
                    if let Some(live) = Live::start(&database, shared, &mut kept, request, deliver) {
                        lives.insert(id, live);
                    }
                }
                Ok(Order::Forget(id)) => kept.0 -= lives.remove(&id).map_or(0, |live| live.kept()),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    let closed = Error::new(ErrorKind::NotAllowed, "The database is closed");
                    lives.values_mut().for_each(|live| (live.deliver)(Err(&closed)));
                    return;
                }
            }
        }
        let changed = pin!(database.changed()).poll(&mut context);
        let result = match changed {
            Poll::Pending if is_late => shared.publish(&mut database),
            Poll::Pending => {
                thread::park();
                continue;
            }
            Poll::Ready(result) => result.map_err(Error::from).and_then(|()| shared.publish(&mut database)),
        };
        is_late = result.is_err();
        match result {
            Ok(()) => lives.values_mut().for_each(|live| live.update(&database, shared, &mut kept)),
            // Such as when there is no memory left. The next try is later, or after an order.
            Err(_) => thread::park_timeout(Duration::from_secs(1)),
        }
    }
}
