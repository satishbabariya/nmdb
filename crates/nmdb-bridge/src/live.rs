//! Finds changes, and tells those who asked for them.

use core::future::Future;
use core::pin::pin;
use core::task::{Context, Poll};
use std::collections::BTreeMap;
use std::sync::Arc;

use nmdb::{Changes, Database, ErrorKind, Watch};

use crate::request;
use crate::store::Shared;
use crate::{Answer, Error};

/// Gets each new answer to a request. The store keeps it until the next, so whoever needs it for longer should not copy it. It is called in the thread of the store, so it should not take long.
pub type Deliver = Box<dyn FnMut(core::result::Result<&Arc<Answer>, &Error>) + Send>;

pub(crate) enum Order {
    Watch { id: u64, request: Vec<u8>, deliver: Deliver },
    Forget(u64),
}

struct Live {
    request: Vec<u8>,
    deliver: Deliver,
    /// `None` if it does not see all changes that the answer can have. The answer is made again for each version then.
    watch: Option<Watch<Changes>>,
    /// The last one, or `None` if that was an error.
    answer: Option<Arc<Answer>>,
}

/// The answers that the lives keep, in bytes.
#[derive(Default)]
struct Kept(usize);

impl Live {
    /// Delivers the first answer. `None` if that is an error, which stays the only answer then.
    fn start(database: &Database, shared: &Shared, kept: &mut Kept, request: Vec<u8>, mut deliver: Deliver) -> Option<Self> {
        let watch = match shared.classes.limits.max_time {
            // The engine would run the query again to find the changes, and nothing would stop it.
            Some(_) => Ok(None),
            None => request::watch(database, &shared.classes, &request),
        };
        match watch {
            Ok(watch) => {
                let mut live = Live { request, deliver, watch, answer: None };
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
        if self.watch.as_mut().is_none_or(|watch| !watch.changes().is_empty()) {
            self.answer(database, shared, kept);
        }
    }

    fn answer(&mut self, database: &Database, shared: &Shared, kept: &mut Kept) {
        let others = kept.0 - self.kept();
        let limits = &shared.classes.limits;
        let answer = limits.in_time(|| request::read(database, &shared.classes, &self.request)).and_then(|answer| {
            if others.saturating_add(answer.len()) > limits.max_answer {
                return Err(Error::new(ErrorKind::TooLarge, "The results of all live queries together are too large"));
            }
            Ok(answer)
        });
        match answer {
            Ok(answer) if self.answer.as_ref().is_some_and(|old| ***old == *answer) => {}
            Ok(answer) => (self.deliver)(Ok(self.answer.insert(Arc::new(answer)))),
            Err(error) => {
                self.answer = None;
                (self.deliver)(Err(&error));
            }
        }
        kept.0 = others + self.kept();
    }

    fn kept(&self) -> usize {
        self.answer.as_ref().map_or(0, |answer| answer.len())
    }
}

/// All live requests of a store, and the database that finds out when their answers can be other ones.
pub(crate) struct Lives {
    database: Database,
    lives: BTreeMap<u64, Live>,
    kept: Kept,
    /// The version of the database is newer than the published one, because there was an error between the two.
    is_late: bool,
}

/// What comes after [`Lives::turn`].
pub(crate) enum Next {
    /// The next order or the next version, which wakes the context.
    Wait,
    /// There can be a newer version already. Orders come first, because otherwise a program that always writes can keep them waiting.
    GoOn,
    /// Such as when there is no memory left. The next try is later, or after an order.
    TryAgain(#[cfg_attr(not(target_os = "wasi"), expect(dead_code, reason = "a thread tries again by itself"))] Error),
}

impl Lives {
    pub fn new(database: Database) -> Self {
        Lives { database, lives: BTreeMap::new(), kept: Kept::default(), is_late: false }
    }

    pub fn follow(&mut self, shared: &Shared, order: Order) {
        match order {
            Order::Watch { id, request, deliver } => {
                // The program can have read a newer version than the one of this thread, and must not go back to an older one.
                // Without memory for that, the first answer is of the older version, and the next one follows.
                let was_late = self.is_late;
                let result = shared.publish(&mut self.database);
                self.is_late = result.is_err();
                if result.is_ok_and(|is_new| is_new || was_late) {
                    self.update(shared);
                }
                if let Some(live) = Live::start(&self.database, shared, &mut self.kept, request, deliver) {
                    self.lives.insert(id, live);
                }
            }
            Order::Forget(id) => self.kept.0 -= self.lives.remove(&id).map_or(0, |live| live.kept()),
        }
    }

    /// Goes to the newest version, and delivers what is new.
    pub fn turn(&mut self, shared: &Shared, context: &mut Context) -> Next {
        let changed = pin!(self.database.changed()).poll(context);
        let result = match changed {
            Poll::Pending if self.is_late => shared.publish(&mut self.database),
            Poll::Pending => return Next::Wait,
            Poll::Ready(result) => result.map_err(Error::from).and_then(|()| shared.publish(&mut self.database)),
        };
        self.is_late = result.is_err();
        if let Err(error) = result {
            return Next::TryAgain(error);
        }
        self.update(shared);
        Next::GoOn
    }

    /// Tells all that their answers can be old, where nothing tries again by itself.
    #[cfg(target_os = "wasi")]
    pub fn fail(&mut self, error: &Error) {
        for live in self.lives.values_mut() {
            live.answer = None;
            (live.deliver)(Err(error));
        }
        self.kept = Kept::default();
    }

    fn update(&mut self, shared: &Shared) {
        self.lives.values_mut().for_each(|live| live.update(&self.database, shared, &mut self.kept));
    }

    pub fn close(mut self) {
        let closed = Error::new(ErrorKind::NotAllowed, "The database is closed");
        self.lives.values_mut().for_each(|live| (live.deliver)(Err(&closed)));
    }
}
