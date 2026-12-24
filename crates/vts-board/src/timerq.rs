//! The timer queue: every wait in the main loop is an entry here, never a
//! busy loop (brief, Robustness rule 4).
//!
//! Fixed size, at most one entry per timer id (scheduling an id again
//! moves its deadline), and a full queue is reported to the caller, who
//! counts it: overflow is a bug. Times are microseconds on the 64-bit
//! system timer, which does not wrap in the life of the device.

/// A deadline for a timer id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry<T> {
    at: u64,
    id: T,
}

/// The queue was full; the entry was not added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Full;

/// Up to `N` pending timers, identified by `T` (usually a small enum).
pub struct TimerQueue<T, const N: usize> {
    entries: [Option<Entry<T>>; N],
}

impl<T: Copy + Eq, const N: usize> Default for TimerQueue<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Copy + Eq, const N: usize> TimerQueue<T, N> {
    /// No timer is pending.
    pub const fn new() -> Self {
        TimerQueue { entries: [None; N] }
    }

    /// Fire `id` at time `at`, replacing an earlier deadline of `id`.
    pub fn schedule(&mut self, id: T, at: u64) -> Result<(), Full> {
        let slot = match self.position(id) {
            Some(i) => i,
            None => self.entries.iter().position(Option::is_none).ok_or(Full)?,
        };
        self.entries[slot] = Some(Entry { at, id });
        Ok(())
    }

    /// Remove `id`. Returns whether it was pending.
    pub fn cancel(&mut self, id: T) -> bool {
        match self.position(id) {
            Some(i) => {
                self.entries[i] = None;
                true
            }
            None => false,
        }
    }

    /// Whether `id` is waiting for its time.
    pub fn is_pending(&self, id: T) -> bool {
        self.position(id).is_some()
    }

    /// The earliest deadline, if any timer is pending.
    pub fn next_deadline(&self) -> Option<u64> {
        self.entries.iter().flatten().map(|e| e.at).min()
    }

    /// Remove and return the earliest timer whose deadline is at or before
    /// `now`. Call until `None` to collect everything that is due.
    pub fn pop_expired(&mut self, now: u64) -> Option<T> {
        let (i, e) = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| e.map(|e| (i, e)))
            .filter(|(_, e)| e.at <= now)
            .min_by_key(|(_, e)| e.at)?;
        self.entries[i] = None;
        Some(e.id)
    }

    /// How many timers are pending.
    pub fn len(&self) -> usize {
        self.entries.iter().flatten().count()
    }

    /// No timer is pending.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn position(&self, id: T) -> Option<usize> {
        self.entries
            .iter()
            .position(|e| e.is_some_and(|e| e.id == id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Id {
        Blink,
        Repeat,
        Usb,
    }

    #[test]
    fn expires_in_deadline_order() {
        let mut q: TimerQueue<Id, 4> = TimerQueue::new();
        q.schedule(Id::Usb, 300).unwrap();
        q.schedule(Id::Blink, 100).unwrap();
        q.schedule(Id::Repeat, 200).unwrap();
        assert_eq!(q.next_deadline(), Some(100));
        assert_eq!(q.pop_expired(99), None);
        assert_eq!(q.pop_expired(250), Some(Id::Blink));
        assert_eq!(q.pop_expired(250), Some(Id::Repeat));
        assert_eq!(q.pop_expired(250), None);
        assert_eq!(q.next_deadline(), Some(300));
        assert_eq!(q.pop_expired(300), Some(Id::Usb));
        assert!(q.is_empty());
        assert_eq!(q.next_deadline(), None);
    }

    #[test]
    fn rescheduling_moves_the_deadline() {
        let mut q: TimerQueue<Id, 2> = TimerQueue::new();
        q.schedule(Id::Blink, 100).unwrap();
        q.schedule(Id::Blink, 500).unwrap();
        assert_eq!(q.len(), 1);
        assert_eq!(q.pop_expired(400), None);
        assert_eq!(q.pop_expired(500), Some(Id::Blink));
    }

    #[test]
    fn full_queue_is_reported_but_rescheduling_still_works() {
        let mut q: TimerQueue<Id, 2> = TimerQueue::new();
        q.schedule(Id::Blink, 1).unwrap();
        q.schedule(Id::Repeat, 2).unwrap();
        assert_eq!(q.schedule(Id::Usb, 3), Err(Full));
        assert_eq!(q.schedule(Id::Blink, 4), Ok(()));
        assert!(!q.is_pending(Id::Usb));
    }

    #[test]
    fn cancel() {
        let mut q: TimerQueue<Id, 2> = TimerQueue::new();
        q.schedule(Id::Repeat, 10).unwrap();
        assert!(q.is_pending(Id::Repeat));
        assert!(q.cancel(Id::Repeat));
        assert!(!q.cancel(Id::Repeat));
        assert_eq!(q.pop_expired(u64::MAX), None);
    }
}
