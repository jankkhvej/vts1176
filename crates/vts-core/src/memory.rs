//! Keeping the heap under its limit while host output arrives.
//!
//! The heap holds the terminal's grids and scrollback (and, later,
//! glyphs). Host output decides how much the scrollback uses: plain lines
//! cost a fixed amount each, but combining characters and hyperlinks add
//! memory per cell. A line limit alone cannot bound that, so the main loop
//! also checks the heap's bytes in use after each slice of host output
//! ([`enforce`]) and, above the budget, drops the oldest half of the
//! scrollback. The heap's own size stays the hard limit that is never
//! reached; the budget leaves room below it for the visible screens, a
//! resize and the growth within one slice.

use crate::screen::Screen;

/// The scrollback budget for a heap of `heap_size` bytes: half of it. The
/// other half is for everything else on the heap and for headroom.
pub const fn scrollback_budget(heap_size: usize) -> usize {
    heap_size / 2
}

/// How many of the `lines` of scrollback to drop when `in_use` bytes of
/// the heap are in use against a budget of `budget`: none while within
/// the budget, else the older half (rounded up, so one line goes too).
/// Repeated checks converge: each one halves what is left.
pub const fn lines_to_drop(in_use: usize, budget: usize, lines: usize) -> usize {
    if in_use <= budget {
        0
    } else {
        lines.div_ceil(2)
    }
}

/// Apply [`lines_to_drop`] to `screen`. Call after each slice of host
/// output, with the heap's current bytes in use. Returns the lines
/// dropped (to count on the status screen).
pub fn enforce(screen: &mut dyn Screen, in_use: usize, budget: usize) -> usize {
    let n = lines_to_drop(in_use, budget, screen.scrollback_lines());
    if n == 0 { 0 } else { screen.drop_scrollback(n) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_dropped_within_budget() {
        assert_eq!(lines_to_drop(0, 100, 1000), 0);
        assert_eq!(lines_to_drop(100, 100, 1000), 0);
    }

    #[test]
    fn older_half_dropped_above_budget() {
        assert_eq!(lines_to_drop(101, 100, 1000), 500);
        assert_eq!(lines_to_drop(101, 100, 7), 4);
        assert_eq!(lines_to_drop(101, 100, 1), 1);
        assert_eq!(lines_to_drop(101, 100, 0), 0);
    }

    #[test]
    fn budget_is_half_the_heap() {
        assert_eq!(scrollback_budget(176 << 20), 88 << 20);
    }
}
