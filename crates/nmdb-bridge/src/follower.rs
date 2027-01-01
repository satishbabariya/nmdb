//! The thread of a store, which follows the changes of the database.

use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::task::{Context, Wake, Waker};
use std::thread::{self, JoinHandle, Thread};
use std::time::Duration;

use nmdb::{Config, Database, ErrorKind};

use crate::live::{Lives, Next, Order};
use crate::store::Shared;
use crate::{Error, Result};

pub(crate) struct Follower {
    /// `None` when the store closes: that ends the thread.
    orders: Option<Sender<Order>>,
    thread: Option<JoinHandle<()>>,
}

impl Follower {
    /// Returns when the database is open, and its newest version is published.
    pub fn start(config: &Config, shared: &Arc<Shared>) -> Result<Self> {
        let (orders, received) = channel();
        let (opened, result) = channel();
        // A database is for one thread, so that thread opens it.
        let (config, shared) = (config.clone(), shared.clone());
        let main = move || {
            let open = || -> Result<Database> {
                let mut database = config.open()?;
                shared.publish(&mut database)?;
                Ok(database)
            };
            match open() {
                Ok(database) => {
                    let _ = opened.send(Ok(()));
                    run(Lives::new(database), &shared, &received);
                }
                Err(error) => {
                    let _ = opened.send(Err(error));
                }
            }
        };
        let failed = |error: std::io::Error| Error::new(ErrorKind::Io, format!("The database has no thread: {error}"));
        let thread = thread::Builder::new().name("nmdb".into()).spawn(main).map_err(failed)?;
        let follower = Follower { orders: Some(orders), thread: Some(thread) };
        result.recv().map_err(|_| Error::new(ErrorKind::Other, "The thread of the database ended"))??;
        Ok(follower)
    }

    pub fn send(&self, _: &Shared, order: Order) {
        if let (Some(orders), Some(thread)) = (&self.orders, &self.thread) {
            // It fails if the thread has ended by a panic. There are no more changes then.
            let _ = orders.send(order);
            thread.thread().unpark();
        }
    }

    /// There is a new version. The database tells its thread that itself.
    pub fn wake(&self, _: &Shared) {}
}

impl Drop for Follower {
    /// Waits until the thread has closed the file.
    fn drop(&mut self) {
        self.orders = None;
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            // A function that gets changes can be the one that closes the store.
            if thread.thread().id() != thread::current().id() {
                let _ = thread.join();
            }
        }
    }
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Runs until the sender of the orders is gone. Whoever sends an order wakes the thread.
fn run(mut lives: Lives, shared: &Shared, orders: &Receiver<Order>) {
    let waker = Waker::from(Arc::new(Unpark(thread::current())));
    let mut context = Context::from_waker(&waker);
    loop {
        loop {
            match orders.try_recv() {
                Ok(order) => lives.follow(shared, order),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return lives.close(),
            }
        }
        match lives.turn(shared, &mut context) {
            Next::Wait => thread::park(),
            Next::GoOn => {}
            Next::TryAgain(_) => thread::park_timeout(Duration::from_secs(1)),
        }
    }
}
