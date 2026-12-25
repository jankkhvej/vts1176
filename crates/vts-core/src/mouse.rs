//! The mouse: what it reports, and a pointer on the screen.
//!
//! The pointer is a cell in inverse video, as text consoles have it, so nothing is drawn between
//! cells and the renderer needs to know nothing about it. It is never part of the screen:
//! [`Pointed`] gives the renderer the screen's cells with the pointer's in its place.

use crate::keyboard::KeyModes;
use crate::mouseselect::Place;
use crate::screen::{Damage, Screen};
use crate::{Cell, CursorStyle, Rgb};

/// The left button in [`MouseEvent::buttons`].
pub const LEFT: u8 = 1 << 0;
/// The right button.
pub const RIGHT: u8 = 1 << 1;
/// The middle button, or the wheel pressed.
pub const MIDDLE: u8 = 1 << 2;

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

    /// The mouse has moved, or a button: show the pointer.
    pub fn moved(&mut self, event: &MouseEvent) {
        self.x = self
            .x
            .saturating_add_signed(event.dx.into())
            .min(self.max.0);
        self.y = self
            .y
            .saturating_add_signed(event.dy.into())
            .min(self.max.1);
        self.shown = true;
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

    /// The screen with the pointer over it.
    pub fn over<'a>(&'a mut self, screen: &'a mut dyn Screen) -> Pointed<'a> {
        Pointed {
            pointer: self,
            screen,
        }
    }
}

/// A [`Screen`] with a [`Pointer`] over it.
pub struct Pointed<'a> {
    pointer: &'a mut Pointer,
    screen: &'a mut dyn Screen,
}

impl Screen for Pointed<'_> {
    fn feed(&mut self, bytes: &[u8]) {
        self.screen.feed(bytes);
    }

    fn size(&self) -> (u16, u16) {
        self.screen.size()
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        self.screen.resize(cols, rows);
    }

    fn cell(&self, col: u16, row: u16) -> Cell {
        let cell = self.screen.cell(col, row);
        if self.pointer.cell() == Some((col, row)) {
            cell.inverse()
        } else {
            cell
        }
    }

    fn cells(&self, col: u16, row: u16, out: &mut [Cell]) {
        self.screen.cells(col, row, out);
        if let Some((at, r)) = self.pointer.cell()
            && r == row
            && let Some(i) = at.checked_sub(col)
            && let Some(cell) = out.get_mut(usize::from(i))
        {
            *cell = cell.inverse();
        }
    }

    fn take_damage(&mut self, mark: &mut dyn FnMut(Damage)) {
        self.screen.take_damage(mark);
        let now = self.pointer.cell();
        if now != self.pointer.drawn {
            let (cols, rows) = self.screen.size();
            for (col, row) in [self.pointer.drawn, now].into_iter().flatten() {
                // The screen may be smaller now.
                if col < cols && row < rows {
                    mark(Damage::Span {
                        row,
                        left: col,
                        right: col,
                    });
                }
            }
            self.pointer.drawn = now;
        }
    }

    fn take_scrolled(&mut self) -> i32 {
        self.screen.take_scrolled()
    }

    fn background(&self) -> Rgb {
        self.screen.background()
    }

    /// The pointer covers the cursor: both in inverse video would be neither.
    fn cursor(&self) -> Option<(u16, u16)> {
        self.screen
            .cursor()
            .filter(|c| self.pointer.cell() != Some(*c))
    }

    fn cursor_style(&self) -> CursorStyle {
        self.screen.cursor_style()
    }

    fn key_modes(&self) -> KeyModes {
        self.screen.key_modes()
    }

    fn take_reply(&mut self, buf: &mut [u8]) -> usize {
        self.screen.take_reply(buf)
    }

    fn scrollback_lines(&self) -> usize {
        self.screen.scrollback_lines()
    }

    fn drop_scrollback(&mut self, lines: usize) -> usize {
        self.screen.drop_scrollback(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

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
        p.moved(&by(8, 16));
        assert_eq!(p.at(), (5, 2));
        p.moved(&by(i16::MIN, i16::MIN));
        assert_eq!(p.at(), (0, 0));
        p.moved(&by(7, 15));
        assert_eq!(p.at(), (0, 0));
        p.moved(&by(1, 1));
        assert_eq!(p.at(), (1, 1));
        let place = |right| Place { at: (1, 1), right };
        assert_eq!(p.place(), place(false));
        p.moved(&by(3, 0));
        assert_eq!(p.place(), place(false));
        p.moved(&by(1, 0));
        assert_eq!(p.place(), place(true));
        p.moved(&by(i16::MAX, i16::MAX));
        assert_eq!(p.at(), (9, 3));
        // A smaller screen, and a larger font.
        p.resize((5, 2), (8, 16));
        assert_eq!(p.at(), (4, 1));
        p.resize((5, 2), (16, 32));
        assert_eq!(p.at(), (2, 0));
    }

    #[test]
    fn one_cell_in_inverse_video() {
        let mut page = Page(10, 4);
        let mut p = Pointer::default();
        p.resize((10, 4), (8, 16));
        assert_eq!(damage(&mut p, &mut page), []);
        p.moved(&by(0, 0));
        assert_eq!(damage(&mut p, &mut page), [(4, 1)]);
        p.moved(&by(-1, 0));
        assert_eq!(damage(&mut p, &mut page), [], "the same cell");
        p.moved(&by(8, 0));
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
        p.moved(&by(-100, -100));
        assert_eq!(p.over(&mut page).cursor(), None);
        p.hide();
        assert_eq!(p.over(&mut page).cursor(), Some((0, 0)));
    }

    #[test]
    fn a_smaller_screen_forgets_the_old_cell() {
        let mut p = Pointer::default();
        p.resize((10, 4), (8, 16));
        p.moved(&by(100, 100));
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
