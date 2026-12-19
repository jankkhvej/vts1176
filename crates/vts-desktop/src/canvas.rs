//! Drawing cells with the packed font into a 0RGB pixel buffer, shared by
//! the window and the headless script mode.

use vts_core::font::PackedFont;
use vts_core::{Cell, Display, Rgb};

/// Draw one cell into `pixels` (`width` pixels per line). The caller
/// checks that the cell is inside the grid.
pub fn draw_glyph(
    pixels: &mut [u32],
    width: usize,
    font: &PackedFont<'_>,
    col: u16,
    row: u16,
    cell: &Cell,
) {
    let (cw, ch) = (font.width() as usize, font.height() as usize);
    let (x0, y0) = (col as usize * cw, row as usize * ch);
    let (fg, bg) = (pixel(cell.fg), pixel(cell.bg));
    let bitmap = font.glyph_or_replacement(cell.ch);
    let row_bytes = font.bytes_per_row();
    for gy in 0..ch {
        let line = &mut pixels[(y0 + gy) * width + x0..][..cw];
        match bitmap {
            Some(b) => {
                let bits = &b[gy * row_bytes..(gy + 1) * row_bytes];
                for (gx, px) in line.iter_mut().enumerate() {
                    let on = bits[gx / 8] & (0x80 >> (gx % 8)) != 0;
                    *px = if on { fg } else { bg };
                }
            }
            None => line.fill(bg),
        }
    }
}

pub fn pixel(c: Rgb) -> u32 {
    (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32
}

/// An off-screen [`Display`]: the same pixels the window would show.
pub struct Canvas {
    font: PackedFont<'static>,
    pub pixels: Vec<u32>,
    pub width: usize,
    pub height: usize,
    cols: u16,
    rows: u16,
}

impl Canvas {
    pub fn new(font: PackedFont<'static>, cols: u16, rows: u16) -> Self {
        let width = cols as usize * font.width() as usize;
        let height = rows as usize * font.height() as usize;
        Canvas {
            font,
            pixels: vec![0; width * height],
            width,
            height,
            cols,
            rows,
        }
    }
}

impl Display for Canvas {
    fn size(&self) -> (u16, u16) {
        (self.cols, self.rows)
    }

    fn draw_cell(&mut self, col: u16, row: u16, cell: &Cell) {
        if col < self.cols && row < self.rows {
            draw_glyph(&mut self.pixels, self.width, &self.font, col, row, cell);
        }
    }

    fn present(&mut self) {}
}
