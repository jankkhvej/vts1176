//! Bounded queue of answers to host queries.

use alloc::collections::VecDeque;

use crate::REPLY_LIMIT;

#[derive(Default)]
pub struct Replies {
    queue: VecDeque<u8>,
    /// Answers dropped whole because the queue was full.
    pub dropped: u64,
}

impl Replies {
    /// Queue one complete answer, or drop it whole if it does not fit: a
    /// partial escape sequence would confuse the host.
    pub fn push(&mut self, bytes: &[u8]) {
        if self.queue.len() + bytes.len() > REPLY_LIMIT {
            self.dropped += 1;
            return;
        }
        self.queue.extend(bytes);
    }

    pub fn take(&mut self, buf: &mut [u8]) -> usize {
        let n = buf.len().min(self.queue.len());
        for (dst, src) in buf.iter_mut().zip(self.queue.drain(..n)) {
            *dst = src;
        }
        n
    }
}
