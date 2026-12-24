//! How long a new picture waits for the end of a synchronized update (mode 2026).
//!
//! An application puts `CSI ? 2026 h` and `CSI ? 2026 l` around the output that changes its
//! screen from one state to the next, for example clearing a menu and drawing it again. The
//! output is processed as it comes, but the display keeps the last picture until the end.

/// An update that takes longer is shown unfinished: its end may never come.
pub const LIMIT_US: u64 = 150_000;

/// The picture that waits, if there is one.
#[derive(Default)]
pub struct Hold {
    /// When the picture that waits was due.
    since: Option<u64>,
}

impl Hold {
    /// Call when a new picture is due; `updating`: the host is in the middle of an update.
    /// True: not now. False: draw, and end the update if it is still open.
    pub fn wait(&mut self, updating: bool, now: u64) -> bool {
        let wait = updating && now.saturating_sub(*self.since.get_or_insert(now)) < LIMIT_US;
        if !wait {
            self.since = None;
        }
        wait
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_when_there_is_no_update() {
        let mut hold = Hold::default();
        assert!(!hold.wait(false, 0));
        assert!(!hold.wait(false, LIMIT_US * 5));
    }

    #[test]
    fn waits_for_the_end_but_not_for_ever() {
        let mut hold = Hold::default();
        assert!(hold.wait(true, 1000));
        assert!(hold.wait(true, 999 + LIMIT_US));
        assert!(!hold.wait(true, 1000 + LIMIT_US));
        // The next update has all its time again.
        assert!(hold.wait(true, 2000 + LIMIT_US));
        assert!(hold.wait(true, 1999 + 2 * LIMIT_US));
    }

    #[test]
    fn a_picture_in_between_starts_the_time_anew() {
        let mut hold = Hold::default();
        assert!(hold.wait(true, 0));
        assert!(!hold.wait(false, LIMIT_US - 1));
        assert!(hold.wait(true, LIMIT_US));
        assert!(hold.wait(true, 2 * LIMIT_US - 1));
    }
}
