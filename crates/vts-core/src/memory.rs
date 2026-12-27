//! Keeping the heap under its limit while host output arrives.
//!
//! The heap holds the terminal's grids and scrollback (and, later,
//! glyphs). Host output decides how much the scrollback uses: plain lines
//! cost a fixed amount each, but combining characters and hyperlinks add
//! memory per cell. A line limit alone cannot bound that, so the main loop
//! also checks the heap's bytes in use after each slice of host output
//! ([`enforce`]) and, above [`heap_limit`], drops the oldest half of the
//! scrollback. To free its memory takes long, so that goes in steps
//! ([`Screen::free_dropped`]): one after each slice while the heap is above
//! the limit, and more when there is time. New lines use the rows that are
//! still there first, so the heap hardly grows meanwhile.
//!
//! The limit is for the whole heap, not for the scrollback alone: the
//! heap counts only bytes in use, and the scrollback is the one user that
//! can give memory back. Everything else on the heap (the visible screens,
//! later the glyph cache with its own cap) is small next to the limit, so
//! in normal use only a large scrollback gets there. If something else
//! ever does, the scrollback yields until it is empty, which is the right
//! order: losing old lines is better than running out of heap. The heap's
//! own size stays the hard limit that is never reached; the quarter above
//! the limit is headroom for a resize and the growth within one slice.

use crate::screen::Screen;

/// The limit on the heap's bytes in use for a heap of `heap_size` bytes:
/// three quarters of it. The last quarter is headroom.
pub const fn heap_limit(heap_size: usize) -> usize {
    heap_size - heap_size / 4
}

/// How many of the `lines` of scrollback to drop when `in_use` bytes of
/// the heap are in use against a limit of `limit`: none while within the
/// limit, else the older half (rounded up, so one line goes too).
/// Repeated checks converge: each one halves what is left.
pub const fn lines_to_drop(in_use: usize, limit: usize, lines: usize) -> usize {
    if in_use <= limit {
        0
    } else {
        lines.div_ceil(2)
    }
}

/// Bring the heap nearer to its limit: free memory of lines that are gone
/// already, and if there is none, apply [`lines_to_drop`] to `screen`. Call after each slice of host
/// output, with the heap's current bytes in use and [`heap_limit`].
/// Returns the lines dropped (to count on the status screen).
pub fn enforce(screen: &mut dyn Screen, in_use: usize, limit: usize) -> usize {
    if in_use <= limit || screen.free_dropped() {
        return 0;
    }
    let n = lines_to_drop(in_use, limit, screen.scrollback_lines());
    if n == 0 { 0 } else { screen.drop_scrollback(n) }
}

/// One slice of host output: feed `bytes` to `screen`, then [`enforce`]
/// the limit with the heap's bytes in use as `in_use` reports them after
/// the feed. This is what the main loop calls for every slice. Returns
/// the scrollback lines dropped.
pub fn feed(
    screen: &mut dyn Screen,
    bytes: &[u8],
    limit: usize,
    in_use: impl FnOnce() -> usize,
) -> usize {
    screen.feed(bytes);
    enforce(screen, in_use(), limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_dropped_within_limit() {
        assert_eq!(lines_to_drop(0, 100, 1000), 0);
        assert_eq!(lines_to_drop(100, 100, 1000), 0);
    }

    #[test]
    fn older_half_dropped_above_limit() {
        assert_eq!(lines_to_drop(101, 100, 1000), 500);
        assert_eq!(lines_to_drop(101, 100, 7), 4);
        assert_eq!(lines_to_drop(101, 100, 1), 1);
        assert_eq!(lines_to_drop(101, 100, 0), 0);
    }

    /// A screen that only counts: fed bytes become scrollback lines.
    #[derive(Default)]
    struct Counter {
        fed: usize,
        lines: usize,
    }

    impl Screen for Counter {
        fn feed(&mut self, bytes: &[u8]) {
            self.fed += bytes.len();
            self.lines += bytes.len();
        }
        fn size(&self) -> (u16, u16) {
            (1, 1)
        }
        fn resize(&mut self, _: u16, _: u16) {}
        fn cell(&self, _: u16, _: u16) -> crate::Cell {
            crate::Cell::default()
        }
        fn take_damage(&mut self, _: &mut dyn FnMut(crate::screen::Damage)) {}
        fn background(&self) -> crate::Rgb {
            crate::Rgb::default()
        }
        fn cursor(&self) -> Option<(u16, u16)> {
            None
        }
        fn key_modes(&self) -> crate::keyboard::KeyModes {
            crate::keyboard::KeyModes::default()
        }
        fn take_reply(&mut self, _: &mut [u8]) -> usize {
            0
        }
        fn scrollback_lines(&self) -> usize {
            self.lines
        }
        fn drop_scrollback(&mut self, lines: usize) -> usize {
            let n = lines.min(self.lines);
            self.lines -= n;
            n
        }
    }

    #[test]
    fn feed_checks_the_heap_after_the_slice() {
        let mut s = Counter::default();
        // Within the limit: nothing dropped.
        assert_eq!(feed(&mut s, &[0; 10], 100, || 100), 0);
        assert_eq!((s.fed, s.lines), (10, 10));
        // The heap is read after the bytes went in: 11 lines, 6 dropped.
        let mut seen = 0;
        let dropped = feed(&mut s, &[0; 1], 100, || {
            seen = 1;
            101
        });
        assert_eq!((seen, dropped, s.lines), (1, 6, 5));
    }

    #[test]
    fn limit_is_three_quarters_of_the_heap() {
        assert_eq!(heap_limit(240 << 20), 180 << 20);
        assert_eq!(heap_limit(0), 0);
        assert_eq!(heap_limit(usize::MAX), usize::MAX - usize::MAX / 4);
    }
}
