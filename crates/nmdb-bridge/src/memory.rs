//! A limit for the memory that answers use.

use core::ops::Deref;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use nmdb::dynamic::Value;
use nmdb::ErrorKind;

use crate::wire::{too_large, Message};
use crate::{Error, Result};

/// How many bytes something can use, and uses now.
pub struct Memory {
    used: AtomicUsize,
    max: usize,
    /// What this is a part of
    whole: Option<Arc<Memory>>,
}

impl Memory {
    pub fn new(max: usize) -> Arc<Self> {
        Arc::new(Memory { used: AtomicUsize::new(0), max, whole: None })
    }

    /// One with a limit of its own, whose bytes count for `self` too.
    pub fn part(self: &Arc<Self>, max: usize) -> Arc<Self> {
        Arc::new(Memory { used: AtomicUsize::new(0), max: max.min(self.max), whole: Some(self.clone()) })
    }

    pub fn used(&self) -> usize {
        self.used.load(Ordering::Relaxed)
    }

    fn take(&self, bytes: usize) -> Result<()> {
        if bytes > self.max {
            return Err(too_large());
        }
        let add = |used: usize| used.checked_add(bytes).filter(|used| *used <= self.max);
        self.used.try_update(Ordering::Relaxed, Ordering::Relaxed, add).map_err(|_| {
            Error::new(ErrorKind::OutOfMemory, "Other answers use the memory now. Try again later")
        })?;
        let result = self.whole.as_ref().map_or(Ok(()), |whole| whole.take(bytes));
        if result.is_err() {
            self.used.fetch_sub(bytes, Ordering::Relaxed);
        }
        result
    }

    fn give(&self, bytes: usize) {
        self.used.fetch_sub(bytes, Ordering::Relaxed);
        if let Some(whole) = &self.whole {
            whole.give(bytes);
        }
    }
}

/// A part of a [`Memory`] that something uses, until it is dropped.
pub struct Reserved {
    memory: Arc<Memory>,
    bytes: usize,
}

impl Reserved {
    pub fn new(memory: &Arc<Memory>) -> Self {
        Reserved { memory: memory.clone(), bytes: 0 }
    }

    /// Takes more bytes. It fails at once if others use too many now, and takes nothing then.
    pub fn add(&mut self, bytes: usize) -> Result<()> {
        // What this has already counts too, so that an answer that can never fit does not look like one for a better time.
        if self.bytes.saturating_add(bytes) > self.memory.max {
            return Err(too_large());
        }
        self.memory.take(bytes)?;
        self.bytes += bytes;
        Ok(())
    }

    /// Has at least this many bytes after it.
    pub fn grow_to(&mut self, bytes: usize) -> Result<()> {
        self.add(bytes.saturating_sub(self.bytes))
    }

    /// Has at most this many bytes after it.
    pub fn shrink_to(&mut self, bytes: usize) {
        let rest = self.bytes.saturating_sub(bytes);
        self.memory.give(rest);
        self.bytes -= rest;
    }
}

impl Drop for Reserved {
    fn drop(&mut self) {
        self.memory.give(self.bytes);
    }
}

/// Bytes that count as used memory.
pub struct Answer {
    pub(crate) message: Message,
    reserved: Reserved,
    /// The most bytes that it can have
    max: usize,
}

impl Answer {
    pub fn new(memory: &Arc<Memory>, max: usize) -> Self {
        Answer { message: Message::default(), reserved: Reserved::new(memory), max }
    }

    /// Makes room for this many bytes more. Whoever adds bytes calls it first.
    pub fn room(&mut self, more: usize) -> Result<()> {
        let bytes = &mut self.message.0;
        let needed = bytes.len().saturating_add(more);
        if needed > self.max {
            return Err(too_large());
        }
        if needed > bytes.capacity() {
            let capacity = needed.max((2 * bytes.capacity()).min(self.max)).max(64);
            self.reserved.grow_to(capacity)?;
            bytes.reserve_exact(capacity - bytes.len());
        }
        Ok(())
    }

    pub fn add(&mut self, bytes: &[u8]) -> Result<()> {
        self.room(bytes.len())?;
        self.message.0.extend_from_slice(bytes);
        Ok(())
    }

    /// Adds a value that is not a link, a list or a dictionary.
    pub(crate) fn value(&mut self, value: Value) -> Result<()> {
        self.room(match value {
            Value::String(text) => 5 + text.len(),
            Value::Binary(bytes) => 5 + bytes.len(),
            Value::Decimal(_) => 64,
            _ => 17,
        })?;
        self.message.value(value)
    }

    /// Gives the room back that it does not need, when it has all its bytes.
    pub fn end(&mut self) {
        let bytes = &mut self.message.0;
        bytes.shrink_to_fit();
        self.reserved.shrink_to(bytes.capacity());
    }

    /// The bytes, which do not count any more.
    pub fn into_bytes(self) -> Vec<u8> {
        self.message.0
    }
}

impl Deref for Answer {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.message.0
    }
}

impl core::fmt::Debug for Answer {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "an answer of {} bytes", self.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_bytes_count() {
        let whole = Memory::new(1000);
        let (first, second) = (whole.part(700), whole.part(5000));
        let mut a = Reserved::new(&first);
        a.add(400).unwrap();
        a.grow_to(300).unwrap();
        assert_eq!((first.used(), whole.used()), (400, 400));
        let kind = |result: Result<()>| result.unwrap_err().kind;
        // It never fits.
        assert_eq!(kind(a.add(301)), ErrorKind::TooLarge);
        assert_eq!(kind(Reserved::new(&second).add(1001)), ErrorKind::TooLarge);
        // It does not fit now: there is no room in the part, or in the whole.
        assert_eq!(kind(Reserved::new(&first).add(301)), ErrorKind::OutOfMemory);
        let mut b = Reserved::new(&second);
        assert_eq!(kind(b.add(601)), ErrorKind::OutOfMemory);
        b.add(600).unwrap();
        assert_eq!((first.used(), second.used(), whole.used()), (400, 600, 1000));
        drop(a);
        b.add(400).unwrap();
        drop(b);
        assert_eq!((first.used(), second.used(), whole.used()), (0, 0, 0));
    }

    #[test]
    fn an_answer_counts_before_it_grows() {
        let memory = Memory::new(1000);
        let mut answer = Answer::new(&memory, 600);
        for _ in 0..6 {
            answer.add(&[0; 100]).unwrap();
            assert!(memory.used() >= answer.message.0.capacity());
        }
        assert_eq!((answer.add(&[0]).unwrap_err().kind, answer.len(), memory.used()), (ErrorKind::TooLarge, 600, 600));
        assert_eq!(Answer::new(&memory, 600).room(500).unwrap_err().kind, ErrorKind::OutOfMemory);
        let mut other = Answer::new(&memory, 600);
        (0..3).for_each(|_| other.add(&[0; 65]).unwrap());
        other.end();
        assert_eq!(memory.used(), 600 + 195);
        drop((answer, other));
        assert_eq!(memory.used(), 0);
    }
}
