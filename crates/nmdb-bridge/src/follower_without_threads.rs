//! What a store has in place of a thread where there are none: it follows the changes after each write.

use core::cell::RefCell;
use core::task::{Context, Waker};
use std::sync::Arc;

use nmdb::Config;

use crate::live::{Lives, Order};
use crate::store::Shared;
use crate::Result;

pub(crate) struct Follower(RefCell<Option<Lives>>);

impl Follower {
    pub fn start(config: &Config, shared: &Arc<Shared>) -> Result<Self> {
        let mut database = config.open()?;
        shared.publish(&mut database)?;
        Ok(Follower(RefCell::new(Some(Lives::new(database)))))
    }

    /// Follows the order at once. A function that gets an answer must not use the store.
    pub fn send(&self, shared: &Shared, order: Order) {
        if let Some(lives) = &mut *self.0.borrow_mut() {
            lives.follow(shared, order);
        }
        self.wake(shared);
    }

    /// Delivers the answers that a write changed. After an error, the next call tries again.
    pub fn wake(&self, shared: &Shared) {
        if let Some(lives) = &mut *self.0.borrow_mut() {
            let _ = lives.turn(shared, &mut Context::from_waker(Waker::noop()));
        }
    }
}

impl Drop for Follower {
    fn drop(&mut self) {
        if let Some(lives) = self.0.take() {
            lives.close();
        }
    }
}
