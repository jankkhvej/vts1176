//! Draws a [`Screen`] onto a [`Display`], touching only cells that changed.
//!
//! A copy of every cell as last drawn (cursor included) is kept and
//! compared, so the renderer works the same with any engine. Temporary:
//! step 2.4 replaces it with the renderer shared with the kernel.

use vts_core::screen::Screen;
use vts_core::{Cell, Display};

pub struct Renderer {
    cols: u16,
    rows: u16,
    drawn: Vec<Option<Cell>>,
}

impl Renderer {
    pub fn new(cols: u16, rows: u16) -> Self {
        Renderer {
            cols,
            rows,
            drawn: vec![None; cols as usize * rows as usize],
        }
    }

    /// Draw changed cells and the cursor (as an inverted cell). Returns
    /// whether anything was drawn.
    pub fn render(&mut self, screen: &dyn Screen, display: &mut impl Display) -> bool {
        let cursor = screen.cursor();
        let mut drew = false;
        for row in 0..self.rows {
            for col in 0..self.cols {
                let mut cell = screen.cell(col, row);
                if cursor == Some((col, row)) {
                    core::mem::swap(&mut cell.fg, &mut cell.bg);
                }
                let i = row as usize * self.cols as usize + col as usize;
                if self.drawn[i] != Some(cell) {
                    display.draw_cell(col, row, &cell);
                    self.drawn[i] = Some(cell);
                    drew = true;
                }
            }
        }
        drew
    }
}
