//! Text drawing on the framebuffer with a packed bitmap font.

use crate::surface::Surface;
use vts_core::font::PackedFont;

pub struct Painter<'a> {
    pub surface: Surface<'a>,
    pub font: PackedFont<'static>,
    /// Integer pixel scale (1 = native glyph size).
    pub scale: u32,
}

impl Painter<'_> {
    pub fn cell_width(&self) -> u32 {
        self.font.width() * self.scale
    }

    pub fn cell_height(&self) -> u32 {
        self.font.height() * self.scale
    }

    /// Grid size in cells: (columns, rows).
    pub fn grid(&self) -> (u32, u32) {
        (
            self.surface.width() / self.cell_width(),
            self.surface.height() / self.cell_height(),
        )
    }

    /// Draw `s` with its top-left corner at cell (col, row). Characters
    /// past the right edge are dropped. Returns the number of cells used.
    pub fn text(&self, col: u32, row: u32, s: &str, fg: u16, bg: u16) -> u32 {
        let (cols, rows) = self.grid();
        if row >= rows {
            return 0;
        }
        let mut c = col;
        for ch in s.chars() {
            if c >= cols {
                break;
            }
            self.glyph(c * self.cell_width(), row * self.cell_height(), ch, fg, bg);
            c += 1;
        }
        c - col
    }

    fn glyph(&self, x0: u32, y0: u32, ch: char, fg: u16, bg: u16) {
        let Some(bitmap) = self.font.glyph_or_replacement(ch) else {
            self.surface
                .fill_rect(x0, y0, self.cell_width(), self.cell_height(), bg);
            return;
        };
        let row_bytes = self.font.bytes_per_row();
        let s = self.scale;
        for gy in 0..self.font.height() {
            let row = &bitmap[gy as usize * row_bytes..(gy as usize + 1) * row_bytes];
            for gx in 0..self.font.width() {
                let on = row[(gx / 8) as usize] & (0x80 >> (gx % 8)) != 0;
                let colour = if on { fg } else { bg };
                for dy in 0..s {
                    for dx in 0..s {
                        self.surface.put(x0 + gx * s + dx, y0 + gy * s + dy, colour);
                    }
                }
            }
        }
    }
}
