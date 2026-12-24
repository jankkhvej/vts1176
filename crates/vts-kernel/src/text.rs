//! Text drawing on the framebuffer with a packed bitmap font, the
//! built-in fonts, and a fixed-size line buffer for formatting.

use core::fmt::Write;

use crate::surface::Surface;
use vts_core::font::PackedFont;

static FONT_8X16: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/font_8x16.bin"));
static FONT_16X32: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/font_16x32.bin"));
static FONT_8X16_BOLD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/font_8x16_bold.bin"));
static FONT_16X32_BOLD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/font_16x32_bold.bin"));

/// Terminus 8x16, built in.
#[expect(clippy::expect_used, reason = "built in, and the same at every boot")]
pub(crate) fn small_font() -> PackedFont<'static> {
    PackedFont::new(FONT_8X16).expect("built-in 8x16 font")
}

/// Terminus 16x32, built in.
#[expect(clippy::expect_used, reason = "built in, and the same at every boot")]
pub(crate) fn large_font() -> PackedFont<'static> {
    PackedFont::new(FONT_16X32).expect("built-in 16x32 font")
}

/// Terminus 8x16 and 16x32 bold, built in, for the terminal.
#[expect(clippy::expect_used, reason = "built in, and the same at every boot")]
pub(crate) fn bold_font(large: bool) -> PackedFont<'static> {
    let data = if large {
        FONT_16X32_BOLD
    } else {
        FONT_8X16_BOLD
    };
    PackedFont::new(data).expect("built-in bold font")
}

/// The font for plain text on a surface: 16x32 on big screens (at least
/// 1600 logical pixels wide), so it can be read on the iPad panel, else
/// 8x16.
pub(crate) fn font_for(surface: &Surface<'_>) -> PackedFont<'static> {
    if surface.width() >= 1600 {
        large_font()
    } else {
        small_font()
    }
}

/// Small fixed-size string buffer for formatted lines. Text past its end
/// is dropped, whole characters only.
pub struct Line {
    buf: [u8; 256],
    len: usize,
}

impl Line {
    pub const fn new() -> Self {
        Line {
            buf: [0; 256],
            len: 0,
        }
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }
}

impl Write for Line {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for ch in s.chars() {
            let n = ch.len_utf8();
            if self.len + n > self.buf.len() {
                break;
            }
            ch.encode_utf8(&mut self.buf[self.len..self.len + n]);
            self.len += n;
        }
        Ok(())
    }
}

pub(crate) struct Painter<'a> {
    pub surface: Surface<'a>,
    pub font: PackedFont<'static>,
    /// Integer pixel scale (1 = native glyph size).
    pub scale: u32,
}

impl Painter<'_> {
    pub(crate) fn cell_width(&self) -> u32 {
        self.font.width() * self.scale
    }

    pub(crate) fn cell_height(&self) -> u32 {
        self.font.height() * self.scale
    }

    /// Grid size in cells: (columns, rows).
    pub(crate) fn grid(&self) -> (u32, u32) {
        (
            self.surface.width() / self.cell_width(),
            self.surface.height() / self.cell_height(),
        )
    }

    /// Draw `s` with its top-left corner at cell (col, row). Characters
    /// past the right edge are dropped. Returns the number of cells used.
    pub(crate) fn text(&self, col: u32, row: u32, s: &str, fg: u16, bg: u16) -> u32 {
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

    /// Draw `s` from cell (0, row), continuing on the next rows when it is
    /// wider than the grid. Returns the number of rows used (at least 1),
    /// counting rows below the grid that were not drawn.
    pub(crate) fn wrapped(&self, row: u32, s: &str, fg: u16, bg: u16) -> u32 {
        let (cols, _) = self.grid();
        let cols = cols.max(1) as usize;
        let mut used = 0;
        let mut rest = s;
        loop {
            let cut = rest.char_indices().nth(cols).map_or(rest.len(), |(i, _)| i);
            let (now, later) = rest.split_at(cut);
            self.text(0, row + used, now, fg, bg);
            used += 1;
            rest = later;
            if rest.is_empty() {
                return used;
            }
        }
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
