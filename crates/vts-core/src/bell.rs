//! The visual bell: BEL shows the screen in inverse colours for a moment
//! ([`Renderer::set_flash`](crate::render::Renderer::set_flash)).
//!
//! A host can send as many bells as it likes. One flash costs two full redraws, and
//! fast flashing can harm people with photosensitive epilepsy (WCAG 2.3.1 allows three
//! flashes in a second), so there is at most one in [`PERIOD_US`]. Bells that come
//! too early are dropped, not kept for later.

/// How long the inverse screen stays after it was drawn to the end.
pub const FLASH_US: u64 = 100_000;
/// From the start of one flash to the next, at least.
pub const PERIOD_US: u64 = 1_000_000;

/// When to flash the screen.
#[derive(Default)]
pub struct Bell {
    flash: Flash,
    /// When the next bell counts.
    next: u64,
    /// Flashes so far.
    pub flashes: u32,
}

#[derive(Default)]
enum Flash {
    #[default]
    Off,
    /// To be drawn, or being drawn.
    Wanted,
    Until(u64),
}

impl Bell {
    /// The host has sent a bell.
    pub fn ring(&mut self, now_us: u64) {
        if now_us >= self.next {
            self.next = now_us + PERIOD_US;
            self.flash = Flash::Wanted;
            self.flashes = self.flashes.wrapping_add(1);
        }
    }

    /// Is the next screen state to be drawn in inverse colours?
    pub fn is_on(&mut self, now_us: u64) -> bool {
        if matches!(self.flash, Flash::Until(end) if now_us >= end) {
            self.flash = Flash::Off;
        }
        !matches!(self.flash, Flash::Off)
    }

    /// A state for which [`Bell::is_on`] said yes is on the display now, all of it.
    pub fn drawn(&mut self, now_us: u64) {
        if matches!(self.flash, Flash::Wanted) {
            self.flash = Flash::Until(now_us + FLASH_US);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_for_a_moment_however_long_drawing_takes() {
        let mut bell = Bell::default();
        assert!(!bell.is_on(0));
        bell.drawn(0);
        assert!(!bell.is_on(1));
        bell.ring(10);
        assert!(bell.is_on(10));
        assert!(bell.is_on(500_000));
        bell.drawn(500_000);
        // Later states of the same flash do not make it longer.
        bell.drawn(550_000);
        assert!(bell.is_on(500_000 + FLASH_US - 1));
        assert!(!bell.is_on(500_000 + FLASH_US));
        assert!(!bell.is_on(500_001));
    }

    #[test]
    fn many_bells_flash_once_a_second() {
        let mut bell = Bell::default();
        let mut on = 0;
        for ms in 0..10_000 {
            let now = ms * 1000;
            bell.ring(now);
            if bell.is_on(now) {
                bell.drawn(now);
                on += 1;
            }
        }
        assert_eq!((bell.flashes, on), (10, 1000));
        // The ones in between are forgotten.
        assert!(!bell.is_on(20_000_000));
    }
}
