//! The mouse: what it reports, and a pointer on the screen.
//!
//! The pointer is a cell in inverse video, as text consoles have it, so nothing is drawn between
//! cells and the renderer needs to know nothing about it. It is a [`Layer`] over the screen.

use crate::Cell;
use crate::layer::Layer;
use crate::mouseselect::Place;
use crate::screen::Damage;

/// The left button in [`MouseEvent::buttons`].
pub const LEFT: u8 = 1 << 0;
/// The right button.
pub const RIGHT: u8 = 1 << 1;
/// The middle button, or the wheel pressed.
pub const MIDDLE: u8 = 1 << 2;

/// Up to this speed one step of the mouse is one pixel: steps in a millisecond, in 256ths.
const SLOW: u32 = 256;
/// Pixels for a step of the fastest movement, in 256ths.
const MAX_GAIN: u32 = 4 * 256;
/// The time that a movement took if nothing came before it: about a frame.
const FIRST_US: u64 = 16_000;
/// After such a time without movement the next one is a new one.
const PAUSE_US: u64 = 50_000;
/// Two movements closer than this say little about the speed.
const SHORTEST_US: u64 = 8_000;

/// What a mouse has done.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MouseEvent {
    /// The buttons that are down now, a bit for each.
    pub buttons: u8,
    /// Movement to the right, in the mouse's steps.
    pub dx: i16,
    /// Movement towards the user, which is down on the screen.
    pub dy: i16,
    /// Notches of the wheel, positive away from the user, which is up.
    pub wheel: i16,
}

/// Where the mouse points.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pointer {
    /// In pixels from the top left of the grid.
    x: u32,
    y: u32,
    /// What is left of a pixel, in 256ths.
    rest: (u8, u8),
    /// When the mouse last moved, and the pixels for a step then, in 256ths.
    last: Option<(u64, u32)>,
    /// The grid's last pixels.
    max: (u32, u32),
    cell_px: (u16, u16),
    shown: bool,
    /// The cell that the renderer knows of.
    drawn: Option<(u16, u16)>,
}

impl Pointer {
    /// The screen has so many columns and rows of so many pixels now. The pointer stays where it
    /// is if there is still a screen; the first time it is in the middle.
    pub fn resize(&mut self, (cols, rows): (u16, u16), cell_px: (u16, u16)) {
        let last = |cells: u16, px: u16| (u32::from(cells) * u32::from(px)).saturating_sub(1);
        let first = self.max == (0, 0);
        self.max = (last(cols, cell_px.0), last(rows, cell_px.1));
        self.cell_px = cell_px;
        if first {
            (self.x, self.y) = (self.max.0 / 2, self.max.1 / 2);
        }
        self.x = self.x.min(self.max.0);
        self.y = self.y.min(self.max.1);
    }

    /// The mouse has moved, or a button: show the pointer. Fast movement goes further.
    pub fn moved(&mut self, event: &MouseEvent, now_us: u64) {
        self.shown = true;
        if (event.dx, event.dy) == (0, 0) {
            return;
        }
        let gain = self.gain(event, now_us);
        self.last = Some((now_us, gain));
        let go = |at: &mut u32, rest: &mut u8, steps: i16, max: u32| {
            let way = i32::from(steps) * gain.cast_signed() + i32::from(*rest);
            [*rest, ..] = way.to_le_bytes();
            *at = at.saturating_add_signed(way >> 8).min(max);
        };
        go(&mut self.x, &mut self.rest.0, event.dx, self.max.0);
        go(&mut self.y, &mut self.rest.1, event.dy, self.max.1);
    }

    /// Pixels for a step, in 256ths: one for slow movement, and half a pixel more for each step
    /// in a millisecond above that.
    fn gain(&self, event: &MouseEvent, now_us: u64) -> u32 {
        let time = match self.last {
            // Movement and a click between two frames.
            Some((last, gain)) if last == now_us => return gain,
            Some((last, _)) if now_us.saturating_sub(last) < PAUSE_US => {
                now_us.saturating_sub(last).max(SHORTEST_US)
            }
            _ => FIRST_US,
        };
        let square = |d: i16| u32::from(d.unsigned_abs()).pow(2);
        let way = (square(event.dx) + square(event.dy)).isqrt();
        let speed = u32::try_from(u64::from(way) * 256 * 1000 / time).unwrap_or(u32::MAX);
        (256 + speed.saturating_sub(SLOW) / 2).min(MAX_GAIN)
    }

    /// The user types, or the mouse is gone.
    pub fn hide(&mut self) {
        self.shown = false;
    }

    /// The cell under the pointer (column and row), also while it is hidden.
    pub fn at(&self) -> (u16, u16) {
        let cell = |at: u32, px: u16| u16::try_from(at / u32::from(px.max(1))).unwrap_or(u16::MAX);
        (cell(self.x, self.cell_px.0), cell(self.y, self.cell_px.1))
    }

    /// The place under the pointer for a selection.
    pub fn place(&self) -> Place {
        let width = u32::from(self.cell_px.0.max(1));
        Place {
            at: self.at(),
            right: self.x % width >= width / 2,
        }
    }

    fn cell(&self) -> Option<(u16, u16)> {
        self.shown.then(|| self.at())
    }
}

impl Layer for Pointer {
    fn draw(&self, _: (u16, u16), col: u16, row: u16, cells: &mut [Cell]) {
        if let Some((at, r)) = self.cell()
            && r == row
            && let Some(i) = at.checked_sub(col)
            && let Some(cell) = cells.get_mut(usize::from(i))
        {
            *cell = cell.inverse();
        }
    }

    fn take_damage(&mut self, (cols, rows): (u16, u16), mark: &mut dyn FnMut(Damage)) {
        let now = self.cell();
        if now != self.drawn {
            for (col, row) in [self.drawn, now].into_iter().flatten() {
                // The screen may be smaller now.
                if col < cols && row < rows {
                    mark(Damage::Span {
                        row,
                        left: col,
                        right: col,
                    });
                }
            }
            self.drawn = now;
        }
    }

    /// The pointer covers the cursor: both in inverse video would be neither.
    fn cursor(&self, _: (u16, u16), below: Option<(u16, u16)>) -> Option<(u16, u16)> {
        below.filter(|c| self.cell() != Some(*c))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Rgb;
    use crate::keyboard::KeyModes;
    use crate::screen::Screen;
    use alloc::vec::Vec;

    /// One time for all: they get the speed of the first movement.
    const NOW: u64 = 0;

    /// Black on white, the cursor in the first cell.
    struct Page(u16, u16);

    impl Screen for Page {
        fn feed(&mut self, _: &[u8]) {}
        fn size(&self) -> (u16, u16) {
            (self.0, self.1)
        }
        fn resize(&mut self, _: u16, _: u16) {}
        fn cell(&self, _: u16, _: u16) -> Cell {
            Cell {
                ch: 'x',
                fg: Rgb::default(),
                bg: Rgb::default().inverse(),
                ..Cell::default()
            }
        }
        fn take_damage(&mut self, _: &mut dyn FnMut(Damage)) {}
        fn background(&self) -> Rgb {
            Rgb::default()
        }
        fn cursor(&self) -> Option<(u16, u16)> {
            Some((0, 0))
        }
        fn key_modes(&self) -> KeyModes {
            KeyModes::default()
        }
        fn take_reply(&mut self, _: &mut [u8]) -> usize {
            0
        }
    }

    fn by(dx: i16, dy: i16) -> MouseEvent {
        MouseEvent {
            dx,
            dy,
            ..MouseEvent::default()
        }
    }

    fn damage(pointer: &mut Pointer, page: &mut Page) -> Vec<(u16, u16)> {
        let mut out = Vec::new();
        pointer.over(page).take_damage(&mut |d| match d {
            Damage::Span { row, left, right } => {
                assert_eq!(left, right);
                out.push((left, row));
            }
            Damage::All => panic!(),
        });
        out
    }

    #[test]
    fn it_moves_within_the_screen() {
        let mut p = Pointer::default();
        p.resize((10, 4), (8, 16));
        assert_eq!(p.at(), (4, 1));
        p.moved(&by(8, 16), NOW);
        assert_eq!(p.at(), (5, 2));
        p.moved(&by(i16::MIN, i16::MIN), NOW);
        assert_eq!(p.at(), (0, 0));
        p.moved(&by(7, 15), NOW);
        assert_eq!(p.at(), (0, 0));
        p.moved(&by(1, 1), NOW);
        assert_eq!(p.at(), (1, 1));
        let place = |right| Place { at: (1, 1), right };
        assert_eq!(p.place(), place(false));
        p.moved(&by(3, 0), NOW);
        assert_eq!(p.place(), place(false));
        p.moved(&by(1, 0), NOW);
        assert_eq!(p.place(), place(true));
        p.moved(&by(i16::MAX, i16::MAX), NOW);
        assert_eq!(p.at(), (9, 3));
        // A smaller screen, and a larger font.
        p.resize((5, 2), (8, 16));
        assert_eq!(p.at(), (4, 1));
        p.resize((5, 2), (16, 32));
        assert_eq!(p.at(), (2, 0));
    }

    /// Where 100 frames of the same movement end, from the left edge.
    fn after(steps: i16, frame_us: u64) -> u32 {
        let mut p = Pointer::default();
        p.resize((60_000, 1), (1, 16));
        p.moved(&by(i16::MIN, 0), 0);
        for frame in 1..=100 {
            p.moved(&by(steps, 0), 1_000_000 + frame * frame_us);
        }
        p.x
    }

    #[test]
    fn fast_movement_goes_further() {
        // To one step in a millisecond it is exact.
        assert_eq!([1, 7, 16].map(|s| after(s, 16_000)), [100, 700, 1600]);
        // Two, three and five: one and a half pixels, two, three.
        assert_eq!([32, 48, 80].map(|s| after(s, 16_000)), [4800, 9600, 24000]);
        // Seven is the end, 25 steps in a millisecond get no more.
        assert_eq!([112, 140].map(|s| after(s, 16_000)), [44_800, 56_000]);
        // The speed counts and not the size of the report: a frame may take longer. Only the
        // first movement passes for a faster one, 64 steps in 16 ms.
        assert_eq!(after(64, 32_000), 2 * after(32, 16_000) + 64);
        // Never slower for a faster hand.
        let ways = [1, 10, 15, 16, 17, 18, 20, 30, 60, 100].map(|s| after(s, 16_000));
        assert!(ways.is_sorted_by(|a, b| a < b));
    }

    /// 48 steps to the right, down, or 30 and 40 at a right angle for 50: the same speed rules.
    #[test]
    fn every_direction() {
        let go = |dx, dy| {
            let mut p = Pointer::default();
            p.resize((1000, 1000), (1, 1));
            let (x, y) = (p.x, p.y);
            p.moved(&by(dx, dy), NOW);
            (p.x - x, p.y - y)
        };
        assert_eq!((go(48, 0), go(0, 48)), ((96, 0), (0, 96)));
        // 3.125 steps in a millisecond: 2.0625 pixels each.
        assert_eq!(go(30, 40), (61, 82));
    }

    #[test]
    fn there_and_back() {
        let mut p = Pointer::default();
        p.resize((1000, 1000), (1, 1));
        let start = (p.x, p.y);
        for (frame, way) in (0u64..).zip([21, 33, 40, -40, -33, -21]) {
            p.moved(&by(way, -way), 1_000_000 + frame * 16_000);
        }
        assert_eq!((p.x, p.y), start);
    }

    /// The first movement after a pause has the time of a frame, not that of the pause, and a
    /// click in the same frame does not change the speed.
    #[test]
    fn a_new_movement() {
        let mut p = Pointer::default();
        p.resize((10_000, 1), (1, 16));
        p.moved(&by(i16::MIN, 0), 0);
        p.moved(&by(48, 0), 5_000_000);
        assert_eq!(p.x, 96);
        p.moved(&by(0, 0), 5_000_000);
        p.moved(&by(1, 0), 5_000_000);
        assert_eq!(p.x, 98);
        // Slow at once.
        p.moved(&by(1, 0), 5_016_000);
        assert_eq!(p.x, 99);
        // The clock is not trusted.
        p.moved(&by(1, 0), 4_000_000);
        assert_eq!(p.x, 100);
    }

    #[test]
    fn one_cell_in_inverse_video() {
        let mut page = Page(10, 4);
        let mut p = Pointer::default();
        p.resize((10, 4), (8, 16));
        assert_eq!(damage(&mut p, &mut page), []);
        p.moved(&by(0, 0), NOW);
        assert_eq!(damage(&mut p, &mut page), [(4, 1)]);
        p.moved(&by(-1, 0), NOW);
        assert_eq!(damage(&mut p, &mut page), [], "the same cell");
        p.moved(&by(8, 0), NOW);
        assert_eq!(damage(&mut p, &mut page), [(4, 1), (5, 1)]);

        let shown = p.over(&mut page);
        for row in 0..4 {
            for from in 0..10 {
                let mut cells = [Cell::default(); 7];
                shown.cells(from, row, &mut cells);
                for (col, cell) in (from..10).zip(cells) {
                    assert_eq!(cell, shown.cell(col, row));
                    let is_dark = cell.bg == Rgb::default();
                    assert_eq!(is_dark, (col, row) == (5, 1));
                }
            }
        }
        p.hide();
        assert_eq!(damage(&mut p, &mut page), [(5, 1)]);
        assert_eq!(damage(&mut p, &mut page), []);
    }

    #[test]
    fn it_covers_the_cursor() {
        let mut page = Page(10, 4);
        let mut p = Pointer::default();
        p.resize((10, 4), (8, 16));
        p.moved(&by(-100, -100), NOW);
        assert_eq!(p.over(&mut page).cursor(), None);
        p.hide();
        assert_eq!(p.over(&mut page).cursor(), Some((0, 0)));
    }

    #[test]
    fn a_smaller_screen_forgets_the_old_cell() {
        let mut p = Pointer::default();
        p.resize((10, 4), (8, 16));
        p.moved(&by(100, 100), NOW);
        assert_eq!(damage(&mut p, &mut Page(10, 4)), [(9, 3)]);
        p.resize((5, 2), (8, 16));
        assert_eq!(damage(&mut p, &mut Page(5, 2)), [(4, 1)]);
    }

    #[test]
    fn it_shows_on_a_cell_of_one_colour() {
        let grey = Rgb { r: 9, g: 9, b: 9 };
        let cell = Cell {
            fg: grey,
            bg: grey,
            ..Cell::default()
        };
        assert_ne!(cell.inverse().bg, grey);
    }
}
