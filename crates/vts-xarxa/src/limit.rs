// A limit on the answers that anybody on the network can ask for. Written for VTS1176;
// upstream answers everything. RFC 4443 §2.4 (f) asks for one on ICMPv6 errors and
// recommends a token bucket.

use crate::config::ANSWERS_PER_SECOND;
use crate::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_millis(1000 / ANSWERS_PER_SECOND);

/// The kinds of answers. Each has its own limit, so that a flood of one kind does not
/// use up the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    /// Echo replies.
    Echo,
    /// ICMP errors about packets from the network.
    Error,
    /// ARP replies and neighbor advertisements.
    Neighbor,
    /// TCP resets for segments that no connection takes.
    Reset,
}

#[derive(Debug, Clone, Copy)]
struct Bucket {
    left: u32,
    /// Up to when `left` has been filled.
    filled: Instant,
}

#[derive(Debug)]
pub(crate) struct Limits {
    now: Instant,
    buckets: [Bucket; 4],
}

impl Limits {
    pub(crate) fn new() -> Self {
        let full = Bucket {
            left: ANSWERS_PER_SECOND,
            filled: Instant::ZERO,
        };
        Limits {
            now: Instant::ZERO,
            buckets: [full; 4],
        }
    }

    /// The time of this poll. Fills the buckets.
    pub(crate) fn advance(&mut self, now: Instant) {
        self.now = now;
        for b in &mut self.buckets {
            // A full bucket starts to fill when something is taken out. So does one whose
            // time is ahead of the clock: the instants wrap around.
            let new = (now - b.filled).as_millis() / INTERVAL.as_millis();
            if b.filled > now || b.left.saturating_add(new) >= ANSWERS_PER_SECOND {
                *b = Bucket {
                    left: ANSWERS_PER_SECOND,
                    filled: now,
                };
            } else {
                b.left += new;
                b.filled += INTERVAL * new;
            }
        }
    }

    /// Whether one more answer of this kind may go out. If so, it counts.
    pub(crate) fn take(&mut self, answer: Answer) -> bool {
        let b = &mut self.buckets[answer as usize];
        if b.left == 0 {
            trace!("too many answers, dropping {:?}", answer);
            return false;
        }
        b.left -= 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How many of `tries` go out.
    fn burst(l: &mut Limits, answer: Answer, tries: u32) -> u32 {
        (0..tries).filter(|_| l.take(answer)).count() as u32
    }

    #[test]
    fn a_burst_and_then_the_rate() {
        let mut l = Limits::new();
        l.advance(Instant::from_millis(5000));
        assert_eq!(burst(&mut l, Answer::Echo, 100), ANSWERS_PER_SECOND);
        // The other kinds have their own.
        assert_eq!(burst(&mut l, Answer::Neighbor, 100), ANSWERS_PER_SECOND);

        // Polled at an interval that does not divide the limit's.
        let mut sent = 0;
        for t in (5007..=15000).step_by(7) {
            l.advance(Instant::from_millis(t));
            sent += burst(&mut l, Answer::Echo, 100);
        }
        assert_eq!(sent, 10 * ANSWERS_PER_SECOND - 1); // The last poll is at 14,996.
    }

    #[test]
    fn a_pause_allows_no_more_than_a_burst() {
        let mut l = Limits::new();
        l.advance(Instant::from_millis(0));
        burst(&mut l, Answer::Reset, 100);
        l.advance(Instant::from_secs(3600));
        assert_eq!(burst(&mut l, Answer::Reset, 100), ANSWERS_PER_SECOND);
    }

    #[test]
    fn the_clock_wraps_around() {
        let mut l = Limits::new();
        let start = Instant::from_millis(u32::MAX - 49);
        l.advance(start);
        assert_eq!(burst(&mut l, Answer::Error, 100), ANSWERS_PER_SECOND);
        l.advance(start + Duration::from_millis(99));
        assert_eq!(burst(&mut l, Answer::Error, 100), 0);
        l.advance(start + Duration::from_millis(100));
        assert_eq!(burst(&mut l, Answer::Error, 100), 1);
    }
}
