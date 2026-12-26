//! When the main loop's next frame begins.

/// The frame after the one that began at `began`: `period` later, or at once, at `now`, if the work
/// took longer than that. Lost time is not caught up.
///
/// It counts from when the frame really began, not from a plan. A timer that is due can start a
/// frame early, and with a plan each of these moved all later frames on by a whole period: one
/// left a gap of nearly two periods, two in a row of nearly three. All times are microseconds.
pub const fn next_frame(began: u64, now: u64, period: u64) -> u64 {
    let next = began + period;
    if next > now { next } else { now }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    const PERIOD: u64 = 16_000;
    const WORK: u64 = 500;

    /// The starts of all frames until `end`, with timers at these times, as the main loop does it.
    fn starts(timers: &[u64], end: u64) -> Vec<u64> {
        let mut starts = Vec::from([0]);
        loop {
            let began = starts[starts.len() - 1];
            let next = next_frame(began, began + WORK, PERIOD);
            // The timers that were due by then have had their turn in this frame.
            let timer = timers.iter().copied().filter(|t| *t > began + WORK).min();
            let wake = timer.map_or(next, |t| t.min(next));
            if wake > end {
                return starts;
            }
            starts.push(wake);
        }
    }

    #[test]
    fn frames_are_one_period_apart() {
        assert_eq!(starts(&[], 50_000), [0, 16_000, 32_000, 48_000]);
    }

    #[test]
    fn a_long_frame_is_followed_at_once_and_not_caught_up() {
        assert_eq!(next_frame(1_000, 40_000, PERIOD), 40_000);
        assert_eq!(next_frame(40_000, 40_500, PERIOD), 56_000);
        assert_eq!(next_frame(1_000, 17_000, PERIOD), 17_000);
    }

    #[test]
    fn a_timer_makes_no_later_frame_late() {
        assert_eq!(
            starts(&[21_000], 60_000),
            [0, 16_000, 21_000, 37_000, 53_000]
        );
        // Two and more in one period, at every distance.
        for first in (17_000..32_000).step_by(700) {
            for second in (first..48_000).step_by(700) {
                let starts = starts(&[first, second, second + 900], 200_000);
                assert!(
                    starts.windows(2).all(|w| w[1] - w[0] <= PERIOD),
                    "{starts:?}"
                );
                assert!(starts.contains(&first), "the timer is served in time");
            }
        }
    }
}
