//! Time spent in each phase of the main loop, against its budget (brief,
//! Event loop and robustness, rule 4). The loop measures each phase with
//! the 1 MHz system timer and records it here; the status line and the
//! serial log show the result.

/// Timings of one phase.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhaseStats {
    /// The last run, in microseconds.
    pub last_us: u32,
    /// The longest run since the last [`PhaseStats::take_window`].
    pub max_us: u32,
    /// The longest run since the last [`PhaseStats::take_longest`].
    pub longest_us: u32,
    /// Runs and their total time since the last window, for the average.
    pub runs: u32,
    /// The total time of these runs, in microseconds.
    pub total_us: u64,
    /// Runs over budget since boot.
    pub overruns: u32,
}

/// A run may pass its budget by this much before it counts as an overrun:
/// a phase checks the clock between pieces of work (a grid row, a slice
/// of host output), so it always ends a little after its budget.
pub const SLACK_US: u32 = 1_000;

impl PhaseStats {
    /// Nothing has run yet.
    pub const fn new() -> Self {
        PhaseStats {
            last_us: 0,
            max_us: 0,
            longest_us: 0,
            runs: 0,
            total_us: 0,
            overruns: 0,
        }
    }

    /// Record a run that took `took_us`, with a budget of `budget_us`.
    pub fn record(&mut self, took_us: u32, budget_us: u32) {
        self.last_us = took_us;
        self.max_us = self.max_us.max(took_us);
        self.longest_us = self.longest_us.max(took_us);
        self.runs = self.runs.saturating_add(1);
        self.total_us += u64::from(took_us);
        if took_us > budget_us.saturating_add(SLACK_US) {
            self.overruns = self.overruns.saturating_add(1);
        }
    }

    /// Average run since the last window, in microseconds.
    pub fn average_us(&self) -> u32 {
        if self.runs == 0 {
            0
        } else {
            (self.total_us / u64::from(self.runs)) as u32
        }
    }

    /// The longest run since the last call, over all windows between: the serial log reports one
    /// window in five, and a long run in another one must not be missing.
    pub fn take_longest(&mut self) -> u32 {
        core::mem::take(&mut self.longest_us)
    }

    /// The stats so far; the next window starts with no runs and no
    /// maximum. Overruns keep counting from boot.
    pub fn take_window(&mut self) -> PhaseStats {
        let window = *self;
        self.max_us = 0;
        self.runs = 0;
        self.total_us = 0;
        window
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_last_max_average_and_overruns() {
        let mut s = PhaseStats::new();
        s.record(2_000, 8_000);
        s.record(9_000, 8_000);
        s.record(9_001, 8_000);
        s.record(1_000, 8_000);
        assert_eq!(s.last_us, 1_000);
        assert_eq!(s.max_us, 9_001);
        assert_eq!(s.average_us(), 5_250);
        assert_eq!(s.overruns, 1, "within the slack is no overrun");
    }

    #[test]
    fn window_resets_all_but_overruns() {
        let mut s = PhaseStats::new();
        s.record(20_000, 8_000);
        let w = s.take_window();
        assert_eq!((w.max_us, w.runs, w.overruns), (20_000, 1, 1));
        assert_eq!((s.max_us, s.runs, s.average_us(), s.overruns), (0, 0, 0, 1));
        assert_eq!(s.last_us, 20_000);
    }

    #[test]
    fn longest_run_is_kept_over_windows() {
        let mut s = PhaseStats::new();
        s.record(20_000, 8_000);
        s.take_window();
        s.record(1_000, 8_000);
        s.take_window();
        assert_eq!(s.take_longest(), 20_000);
        assert_eq!(s.take_longest(), 0);
    }
}
