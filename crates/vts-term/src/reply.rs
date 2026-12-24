//! Bounded queue of answers to host queries.

use alloc::collections::VecDeque;

use crate::REPLY_LIMIT;

#[derive(Default)]
pub(crate) struct Replies {
    queue: VecDeque<u8>,
    /// The length of each answer in the queue.
    lens: VecDeque<usize>,
    /// Answers dropped whole because the queue was full.
    pub dropped: u64,
}

impl Replies {
    /// Queue one complete answer, or drop it whole if it does not fit: a
    /// partial escape sequence would confuse the host.
    pub(crate) fn push(&mut self, bytes: &[u8]) {
        if self.queue.len() + bytes.len() > REPLY_LIMIT {
            self.dropped += 1;
            return;
        }
        self.queue.extend(bytes);
        self.lens.push_back(bytes.len());
    }

    /// As many whole answers as there is room for.
    pub(crate) fn take(&mut self, buf: &mut [u8]) -> usize {
        let mut n = 0;
        while let Some(len) = self.lens.pop_front_if(|len| n + *len <= buf.len()) {
            n += len;
        }
        for (dst, src) in buf.iter_mut().zip(self.queue.drain(..n)) {
            *dst = src;
        }
        n
    }
}
