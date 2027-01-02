//! Something of the terminal's own that is drawn over the screen: the mouse pointer, the names
//! of the layouts, the notice about what has scrolled away and the cursor of copy mode. The old
//! text itself is no layer: it comes from the grid.
//!
//! It is never part of the screen. [`Layered`] gives the renderer the screen's cells with those
//! of the [`Layer`] in place of the ones below, and when the layer goes, the screen's own cells
//! are drawn again.

use crate::keyboard::KeyModes;
use crate::mousereport::MouseModes;
use crate::screen::{Damage, Screen};
use crate::{Cell, CursorStyle, Rgb};

/// Cells over the screen. `size` is the screen's: columns and rows.
pub trait Layer {
    /// Change what is different in the cells of `row` from column `col` on.
    fn draw(&self, size: (u16, u16), col: u16, row: u16, cells: &mut [Cell]);

    /// Report the cells that the layer has changed since the last call.
    fn take_damage(&mut self, size: (u16, u16), mark: &mut dyn FnMut(Damage));

    /// Where the cursor is shown, if `below` is where the screen has it.
    fn cursor(&self, size: (u16, u16), below: Option<(u16, u16)>) -> Option<(u16, u16)>;

    /// The screen with the layer over it.
    fn over<'a>(&'a mut self, screen: &'a mut dyn Screen) -> Layered<'a>
    where
        Self: Sized,
    {
        Layered {
            layer: self,
            screen,
        }
    }
}

/// A [`Screen`] with a [`Layer`] over it.
pub struct Layered<'a> {
    layer: &'a mut dyn Layer,
    screen: &'a mut dyn Screen,
}

impl Screen for Layered<'_> {
    fn feed(&mut self, bytes: &[u8]) {
        self.screen.feed(bytes);
    }

    fn feed_to_update_end(&mut self, bytes: &[u8]) -> (usize, bool) {
        self.screen.feed_to_update_end(bytes)
    }

    fn is_updating(&self) -> bool {
        self.screen.is_updating()
    }

    fn bracketed_paste(&self) -> bool {
        self.screen.bracketed_paste()
    }

    fn mouse_modes(&self) -> MouseModes {
        self.screen.mouse_modes()
    }

    fn end_update(&mut self) {
        self.screen.end_update();
    }

    fn size(&self) -> (u16, u16) {
        self.screen.size()
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        self.screen.resize(cols, rows);
    }

    fn cell(&self, col: u16, row: u16) -> Cell {
        let mut cell = [self.screen.cell(col, row)];
        self.layer.draw(self.screen.size(), col, row, &mut cell);
        cell[0]
    }

    fn cells(&self, col: u16, row: u16, out: &mut [Cell]) {
        self.screen.cells(col, row, out);
        self.layer.draw(self.screen.size(), col, row, out);
    }

    fn take_damage(&mut self, mark: &mut dyn FnMut(Damage)) {
        self.screen.take_damage(mark);
        self.layer.take_damage(self.screen.size(), mark);
    }

    fn take_scrolled(&mut self) -> i32 {
        self.screen.take_scrolled()
    }

    fn background(&self) -> Rgb {
        self.screen.background()
    }

    fn cursor(&self) -> Option<(u16, u16)> {
        self.layer.cursor(self.screen.size(), self.screen.cursor())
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

    fn free_dropped(&mut self) -> bool {
        self.screen.free_dropped()
    }

    fn drop_scrollback(&mut self, lines: usize) -> usize {
        self.screen.drop_scrollback(lines)
    }
}
