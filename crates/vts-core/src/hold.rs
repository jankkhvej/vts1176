//! How long a new picture waits for the end of a synchronized update (mode 2026).
//!
//! An application puts `CSI ? 2026 h` and `CSI ? 2026 l` around the output that changes its
//! screen from one state to the next, for example clearing a menu and drawing it again. The
//! output is processed as it comes, but the display keeps the last picture until the end.
//!
//! An update that takes longer than usual is shown as far as it is, again and again, but goes
//! on. tmux needs that: when the terminal cannot keep up with a fast pane, it throws away what
//! it has not sent, sometimes the end of an update, too, waits for 100 ms and draws all anew
//! within the same update. Some bytes come all the time, so silence does not show it.

/// So long a picture waits: three frames of the main loop, a little less because they do not
/// begin to the microsecond.
pub const LIMIT_US: u64 = 47_000;
/// The end of an update that is open for so long will not come.
pub const OPEN_US: u64 = 1_000_000;

/// What to do with a picture that is due.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Not now.
    Wait,
    /// Draw it. The update, if there is one, goes on.
    Draw,
    /// Draw it and take the update for ended.
    End,
}

/// The picture that waits, if there is one.
#[derive(Default)]
pub struct Hold {
    /// When the picture that waits was due.
    since: Option<u64>,
    /// When the first picture was due in this update.
    open: Option<u64>,
}

impl Hold {
    /// Call when a new picture is due; `updating`: the host is in the middle of an update.
    pub fn next(&mut self, updating: bool, now: u64) -> Next {
        if !updating {
            *self = Hold::default();
            return Next::Draw;
        }
        if now.saturating_sub(*self.open.get_or_insert(now)) >= OPEN_US {
            *self = Hold::default();
            return Next::End;
        }
        if now.saturating_sub(*self.since.get_or_insert(now)) >= LIMIT_US {
            self.since = None;
            return Next::Draw;
        }
        Next::Wait
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_when_there_is_no_update() {
        let mut hold = Hold::default();
        assert_eq!(hold.next(false, 0), Next::Draw);
        assert_eq!(hold.next(false, OPEN_US * 5), Next::Draw);
    }

    #[test]
    fn waits_for_the_end_but_shows_a_long_update() {
        let mut hold = Hold::default();
        assert_eq!(hold.next(true, 1000), Next::Wait);
        assert_eq!(hold.next(true, 999 + LIMIT_US), Next::Wait);
        assert_eq!(hold.next(true, 1000 + LIMIT_US), Next::Draw);
        // The rest of the update waits as long.
        assert_eq!(hold.next(true, 2000 + LIMIT_US), Next::Wait);
        assert_eq!(hold.next(true, 1999 + 2 * LIMIT_US), Next::Wait);
        assert_eq!(hold.next(true, 2000 + 2 * LIMIT_US), Next::Draw);
    }

    #[test]
    fn an_end_that_does_not_come() {
        let mut hold = Hold::default();
        let shown = (0..OPEN_US)
            .step_by(16_000)
            .filter(|&now| match hold.next(true, now) {
                Next::Wait => false,
                Next::Draw => true,
                Next::End => panic!("too early"),
            })
            .count();
        assert_eq!(shown, 15);
        assert_eq!(hold.next(true, OPEN_US), Next::End);
        // The next update has all its time again.
        assert_eq!(hold.next(true, OPEN_US + 1), Next::Wait);
        assert_eq!(hold.next(true, OPEN_US + LIMIT_US), Next::Wait);
    }

    #[test]
    fn a_picture_in_between_starts_the_time_anew() {
        let mut hold = Hold::default();
        assert_eq!(hold.next(true, 0), Next::Wait);
        assert_eq!(hold.next(false, LIMIT_US - 1), Next::Draw);
        assert_eq!(hold.next(true, LIMIT_US), Next::Wait);
        assert_eq!(hold.next(true, 2 * LIMIT_US - 1), Next::Wait);
        assert_eq!(hold.next(false, OPEN_US - 1), Next::Draw);
        assert_eq!(hold.next(true, OPEN_US), Next::Wait);
    }
}
