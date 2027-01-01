//! Large texts on their way to a client. A slow one must not keep the memory of the server for long.

use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::body::{Body, Bytes};
use futures_util::stream;
use nmdb_bridge::Answer;
use tokio::task::AbortHandle;

/// The part that is copied for the network. These do not count as used memory: there is one for each connection.
const CHUNK: usize = 64 << 10;
/// Whoever is slower than this many bytes in a second does not get all.
const SLOWEST: usize = 128 << 10;

/// How long this many bytes can take on the network.
pub fn patience(len: usize) -> Duration {
    Duration::from_secs(30 + (len / SLOWEST) as u64)
}

/// A text that is gone after some time. The network asks for a part only after the client got others, so it is a timer that ends it.
pub struct Sending {
    text: Arc<Mutex<Option<Answer>>>,
    sent: usize,
    len: usize,
    timer: AbortHandle,
}

impl Sending {
    pub fn new(text: Answer) -> Self {
        let time = patience(text.len());
        Self::for_time(text, time)
    }

    fn for_time(text: Answer, time: Duration) -> Self {
        let len = text.len();
        let text = Arc::new(Mutex::new(Some(text)));
        let its_text = text.clone();
        let timer = tokio::spawn(async move {
            tokio::time::sleep(time).await;
            its_text.lock().unwrap_or_else(PoisonError::into_inner).take();
        });
        Sending { text, sent: 0, len, timer: timer.abort_handle() }
    }

    /// The next part. `None` at the end.
    pub fn next(&mut self) -> io::Result<Option<Bytes>> {
        if self.sent == self.len {
            return Ok(None);
        }
        let mut text = self.text.lock().unwrap_or_else(PoisonError::into_inner);
        let rest = &text.as_ref().ok_or_else(|| io::Error::other("the client is too slow"))?[self.sent..];
        let part = Bytes::copy_from_slice(&rest[..rest.len().min(CHUNK)]);
        self.sent += part.len();
        if self.sent == self.len {
            *text = None;
        }
        Ok(Some(part))
    }
}

impl Drop for Sending {
    fn drop(&mut self) {
        self.timer.abort();
    }
}

/// The body of a response.
pub fn body(text: Answer) -> Body {
    if text.len() <= CHUNK {
        return Body::from(text.to_vec());
    }
    let next = |mut sending: Sending| async { Ok::<_, io::Error>(sending.next()?.map(|part| (part, sending))) };
    Body::from_stream(stream::try_unfold(Sending::new(text), next))
}

#[cfg(test)]
mod tests {
    use nmdb_bridge::Memory;

    use super::*;

    #[tokio::test]
    async fn a_slow_client_does_not_keep_memory() {
        let memory = Memory::new(1 << 20);
        let text = || {
            let mut text = Answer::new(&memory, 1 << 20);
            text.add(&[b'a'; 2 * CHUNK + 1]).unwrap();
            text
        };
        let mut fast = Sending::new(text());
        for len in [CHUNK, CHUNK, 1] {
            assert!(memory.used() > 0);
            assert_eq!(fast.next().unwrap().unwrap().len(), len);
        }
        assert_eq!((fast.next().unwrap(), memory.used()), (None, 0));

        let mut slow = Sending::for_time(text(), Duration::from_millis(20));
        assert!(slow.next().unwrap().is_some());
        while memory.used() > 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert!(slow.next().is_err());

        // Without the timer, one that is gone has no memory either.
        drop(Sending::new(text()));
        while memory.used() > 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
}
