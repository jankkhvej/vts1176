//! The renderer shared by the Pi kernel and the desktop harness: draws a
//! [`Screen`] onto a [`Display`], touching only cells that changed.
//!
//! The screen reports which spans changed ([`Screen::take_damage`]); only
//! those cells are read and compared with a copy of what was last drawn
//! (the shadow), and only cells that really differ are drawn. The shadow
//! is a buffer the caller owns, so the renderer needs no heap.
//!
//! Rotation is done while drawing: each cell's glyph is built in a small
//! buffer on the stack in logical orientation (with its underline and
//! strike lines), then written to the display one physical line at a time.
//! No rotated copy of the font is kept.

use crate::font::PackedFont;
use crate::screen::{Damage, Screen};
use crate::{Attrs, Cell, Display, Rgb};

/// Screen rotation, clockwise, as the firmware's `display_hdmi_rotate`:
/// with 90, the logical top-left corner appears at the physical top-right.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rotation {
    #[default]
    R0,
    R90,
    R180,
    R270,
}

impl Rotation {
    /// From degrees (0, 90, 180 or 270).
    pub fn from_degrees(degrees: u32) -> Option<Rotation> {
        match degrees {
            0 => Some(Rotation::R0),
            90 => Some(Rotation::R90),
            180 => Some(Rotation::R180),
            270 => Some(Rotation::R270),
            _ => None,
        }
    }

    pub fn degrees(self) -> u32 {
        match self {
            Rotation::R0 => 0,
            Rotation::R90 => 90,
            Rotation::R180 => 180,
            Rotation::R270 => 270,
        }
    }

    /// Logical size of a display with physical size `size`.
    pub fn logical(self, (w, h): (u32, u32)) -> (u32, u32) {
        match self {
            Rotation::R0 | Rotation::R180 => (w, h),
            Rotation::R90 | Rotation::R270 => (h, w),
        }
    }

    /// The physical rectangle (x, y, width, height) covered by a logical
    /// rectangle, on a display of physical size `size`.
    fn rect(self, (w, h): (u32, u32), (x, y, rw, rh): Rect) -> Rect {
        match self {
            Rotation::R0 => (x, y, rw, rh),
            Rotation::R90 => (w - y - rh, x, rh, rw),
            Rotation::R180 => (w - x - rw, h - y - rh, rw, rh),
            Rotation::R270 => (y, h - x - rw, rh, rw),
        }
    }
}

/// x, y, width, height in pixels.
type Rect = (u32, u32, u32, u32);

/// Most grid rows the renderer handles. Enough for 8x16 cells on a
/// 1920-pixel-high (rotated 1080p) screen, with room to spare.
pub const MAX_ROWS: usize = 256;

/// Blinking text is shown for this long, then hidden for as long.
pub const BLINK_HALF_PERIOD_US: u64 = 500_000;

/// The fonts cells are drawn with. A bold font of a different cell size
/// is not used.
#[derive(Clone, Copy)]
pub struct Fonts<'a> {
    pub normal: PackedFont<'a>,
    pub bold: Option<PackedFont<'a>>,
}

/// Grid size in cells that fits a display of physical size `size`.
pub fn grid_size(size: (u32, u32), rotation: Rotation, font: &PackedFont<'_>) -> (u16, u16) {
    let (w, h) = rotation.logical(size);
    let cols = (w / font.width()).min(u16::MAX as u32) as u16;
    let rows = (h / font.height()).min(MAX_ROWS as u32) as u16;
    (cols, rows)
}

/// Draws a screen; keeps what it drew in the caller's shadow buffer.
pub struct Renderer<'a> {
    fonts: Fonts<'a>,
    cell_w: u32,
    cell_h: u32,
    rotation: Rotation,
    /// Physical display size.
    display: (u32, u32),
    /// Logical position of the grid's top-left corner.
    origin: (u32, u32),
    cols: u16,
    rows: u16,
    shadow: &'a mut [Cell],
    /// Changed columns per row, `left..=right`; clean when left > right.
    spans: [(u16, u16); MAX_ROWS],
    /// The shadow is not valid: draw every cell.
    fresh: bool,
    /// The whole grid may have changed.
    full: bool,
    /// Where the cursor was last drawn.
    cursor: Option<(u16, u16)>,
    blink_on: bool,
    /// Colour the margins were last filled with.
    margin: Option<Rgb>,
    /// Glyph rows (bit mask, bit n = row n) of underline, double underline
    /// and strike lines.
    underline: u64,
    double_underline: u64,
    strike: u64,
}

const CLEAN: (u16, u16) = (u16::MAX, 0);

impl<'a> Renderer<'a> {
    /// A renderer for a grid of `cols` x `rows` cells on a display of
    /// physical size `display`, centred, with even margins. The grid is
    /// cut to what fits. `shadow` needs one entry per cell; returns `None`
    /// if it is too small.
    pub fn new(
        fonts: Fonts<'a>,
        rotation: Rotation,
        display: (u32, u32),
        cols: u16,
        rows: u16,
        shadow: &'a mut [Cell],
    ) -> Option<Self> {
        let font = fonts.normal;
        let (cell_w, cell_h) = (font.width(), font.height());
        let fonts = Fonts {
            normal: font,
            bold: fonts
                .bold
                .filter(|b| b.width() == cell_w && b.height() == cell_h),
        };
        let (max_cols, max_rows) = grid_size(display, rotation, &font);
        let (cols, rows) = (cols.min(max_cols), rows.min(max_rows));
        if shadow.len() < cols as usize * rows as usize {
            return None;
        }
        let (w, h) = rotation.logical(display);
        let origin = (
            (w - cols as u32 * cell_w) / 2,
            (h - rows as u32 * cell_h) / 2,
        );
        let underline = glyph_rows(&font, '_').unwrap_or(1 << (cell_h - 2));
        let thickness = underline.count_ones();
        Some(Renderer {
            fonts,
            cell_w,
            cell_h,
            rotation,
            display,
            origin,
            cols,
            rows,
            shadow,
            spans: [CLEAN; MAX_ROWS],
            fresh: true,
            full: true,
            cursor: None,
            blink_on: true,
            margin: None,
            underline,
            double_underline: underline | underline >> (2 * thickness),
            strike: glyph_rows(&font, '-').unwrap_or(1 << (cell_h / 2)),
        })
    }

    /// Grid size in cells: (columns, rows).
    pub fn size(&self) -> (u16, u16) {
        (self.cols, self.rows)
    }

    /// Draw everything that changed since the last call, the cursor as an
    /// inverted cell, and blinking text in its phase at `now_us`
    /// (microseconds from any fixed start). Returns whether anything was
    /// drawn; the caller then calls [`Display::present`].
    pub fn render<D: Display>(
        &mut self,
        screen: &mut dyn Screen,
        display: &mut D,
        now_us: u64,
    ) -> bool {
        let mut drew = false;

        let bg = screen.background();
        if self.margin != Some(bg) {
            self.fill_margins(display, bg);
            self.margin = Some(bg);
            drew = true;
        }

        let (spans, full, rows) = (&mut self.spans, &mut self.full, self.rows);
        screen.take_damage(&mut |d| match d {
            Damage::All => *full = true,
            Damage::Span { row, left, right } if row < rows => {
                let s = &mut spans[row as usize];
                *s = (s.0.min(left), s.1.max(right));
            }
            Damage::Span { .. } => {}
        });

        let cursor = screen.cursor();
        for pos in [self.cursor, cursor].into_iter().flatten() {
            self.mark(pos);
        }
        self.cursor = cursor;

        let blink_on = (now_us / BLINK_HALF_PERIOD_US) % 2 == 0;
        if blink_on != self.blink_on {
            self.blink_on = blink_on;
            if !self.fresh {
                drew |= self.redraw_blinking(display);
            }
        }

        for row in 0..self.rows {
            let (left, right) = if self.full || self.fresh {
                (0, self.cols - 1)
            } else {
                self.spans[row as usize]
            };
            self.spans[row as usize] = CLEAN;
            if left > right {
                continue;
            }
            for col in left..=right.min(self.cols - 1) {
                let mut cell = screen.cell(col, row);
                if cursor == Some((col, row)) {
                    core::mem::swap(&mut cell.fg, &mut cell.bg);
                }
                let i = row as usize * self.cols as usize + col as usize;
                if self.fresh || self.shadow[i] != cell {
                    self.shadow[i] = cell;
                    self.draw_cell(display, col, row, &cell);
                    drew = true;
                }
            }
        }
        self.fresh = false;
        self.full = false;
        drew
    }

    fn mark(&mut self, (col, row): (u16, u16)) {
        if row < self.rows && col < self.cols {
            let s = &mut self.spans[row as usize];
            *s = (s.0.min(col), s.1.max(col));
        }
    }

    fn redraw_blinking<D: Display>(&mut self, display: &mut D) -> bool {
        let mut drew = false;
        for i in 0..self.cols as usize * self.rows as usize {
            let cell = self.shadow[i];
            if cell.attrs.has(Attrs::BLINK) {
                let (col, row) = (i % self.cols as usize, i / self.cols as usize);
                self.draw_cell(display, col as u16, row as u16, &cell);
                drew = true;
            }
        }
        drew
    }

    fn draw_cell<D: Display>(&self, display: &mut D, col: u16, row: u16, cell: &Cell) {
        let (cw, ch) = (self.cell_w, self.cell_h);
        // Glyph rows in logical orientation, leftmost pixel in bit cw - 1.
        let mut bits = [0u32; crate::font::MAX_HEIGHT as usize];
        let hidden = cell.attrs.has(Attrs::BLINK) && !self.blink_on;
        if !hidden {
            let font = match self.fonts.bold {
                Some(bold) if cell.attrs.has(Attrs::BOLD) => bold,
                _ => self.fonts.normal,
            };
            if let Some(glyph) = font.glyph_or_replacement(cell.ch) {
                let row_bytes = font.bytes_per_row();
                for (gy, bits) in bits.iter_mut().take(ch as usize).enumerate() {
                    let row = &glyph[gy * row_bytes..(gy + 1) * row_bytes];
                    let v = row.iter().fold(0u32, |acc, &b| acc << 8 | b as u32);
                    *bits = v >> (row_bytes as u32 * 8 - cw);
                }
            }
            let mut lines = 0u64;
            if cell.attrs.has(Attrs::UNDERLINE) {
                lines |= self.underline;
            }
            if cell.attrs.has(Attrs::DOUBLE_UNDERLINE) {
                lines |= self.double_underline;
            }
            if cell.attrs.has(Attrs::STRIKE) {
                lines |= self.strike;
            }
            let all = if cw == 32 { u32::MAX } else { (1 << cw) - 1 };
            for (gy, bits) in bits.iter_mut().take(ch as usize).enumerate() {
                if lines >> gy & 1 != 0 {
                    *bits = all;
                }
            }
        }

        let (fg, bg) = (display.pixel(cell.fg), display.pixel(cell.bg));
        let logical = (
            self.origin.0 + col as u32 * cw,
            self.origin.1 + row as u32 * ch,
            cw,
            ch,
        );
        let (x0, y0, pw, ph) = self.rotation.rect(self.display, logical);
        let mut line = [D::Pixel::default(); SPAN];
        for j in 0..ph {
            for i in 0..pw {
                // Glyph pixel shown at physical offset (i, j) in the cell.
                let (gx, gy) = match self.rotation {
                    Rotation::R0 => (i, j),
                    Rotation::R90 => (j, ch - 1 - i),
                    Rotation::R180 => (cw - 1 - i, ch - 1 - j),
                    Rotation::R270 => (cw - 1 - j, i),
                };
                let on = bits[gy as usize] >> (cw - 1 - gx) & 1 != 0;
                line[i as usize] = if on { fg } else { bg };
            }
            display.write_span(x0, y0 + j, &line[..pw as usize]);
        }
    }

    /// Fill the display outside the grid with `colour`.
    fn fill_margins<D: Display>(&self, display: &mut D, colour: Rgb) {
        let grid = (
            self.origin.0,
            self.origin.1,
            self.cols as u32 * self.cell_w,
            self.rows as u32 * self.cell_h,
        );
        let (gx, gy, gw, gh) = self.rotation.rect(self.display, grid);
        let (w, h) = self.display;
        let p = display.pixel(colour);
        fill(display, (0, 0, w, gy), p);
        fill(display, (0, gy + gh, w, h - gy - gh), p);
        fill(display, (0, gy, gx, gh), p);
        fill(display, (gx + gw, gy, w - gx - gw, gh), p);
    }
}

/// Longest span written at once: a rotated cell of the tallest glyph.
const SPAN: usize = crate::font::MAX_HEIGHT as usize;

fn fill<D: Display>(display: &mut D, (x, y, w, h): Rect, p: D::Pixel) {
    let line = [p; SPAN];
    for yy in y..y + h {
        let mut xx = x;
        while xx < x + w {
            let n = (x + w - xx).min(SPAN as u32);
            display.write_span(xx, yy, &line[..n as usize]);
            xx += n;
        }
    }
}

/// The rows of `ch`'s glyph that have any pixel set, as a bit mask.
fn glyph_rows(font: &PackedFont<'_>, ch: char) -> Option<u64> {
    let glyph = font.glyph(ch)?;
    let row_bytes = font.bytes_per_row();
    let mask = glyph
        .chunks(row_bytes)
        .enumerate()
        .filter(|(_, row)| row.iter().any(|&b| b != 0))
        .fold(0u64, |acc, (y, _)| acc | 1 << y);
    (mask != 0).then_some(mask)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::font::pack_bdf;
    use crate::keyboard::KeyModes;
    use alloc::vec;
    use alloc::vec::Vec;

    /// A 4x6 font: 'A', '_' (row 5), '-' (row 2) and a bold 'A'.
    fn font(bold: bool) -> Vec<u8> {
        let a = if bold {
            "F0 F0 90 F0 90 00"
        } else {
            "60 90 F0 90 90 00"
        };
        let mut src = alloc::string::String::from("STARTFONT 2.1\nFONTBOUNDINGBOX 4 6 0 0\n");
        for (code, rows) in [
            (65, a),
            (95, "00 00 00 00 00 F0"),
            (45, "00 00 F0 00 00 00"),
        ] {
            src += &alloc::format!("STARTCHAR x\nENCODING {code}\nBBX 4 6 0 0\nBITMAP\n");
            for r in rows.split(' ') {
                src += r;
                src += "\n";
            }
            src += "ENDCHAR\n";
        }
        pack_bdf(&src).unwrap()
    }

    struct Fb {
        w: u32,
        h: u32,
        px: Vec<u32>,
        writes: usize,
    }

    impl Fb {
        fn new(w: u32, h: u32) -> Self {
            Fb {
                w,
                h,
                px: vec![0xdead; (w * h) as usize],
                writes: 0,
            }
        }
        fn at(&self, x: u32, y: u32) -> u32 {
            self.px[(y * self.w + x) as usize]
        }
    }

    impl Display for Fb {
        type Pixel = u32;
        fn size(&self) -> (u32, u32) {
            (self.w, self.h)
        }
        fn pixel(&self, c: Rgb) -> u32 {
            (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32
        }
        fn write_span(&mut self, x: u32, y: u32, pixels: &[u32]) {
            assert!(
                x + pixels.len() as u32 <= self.w && y < self.h,
                "span off screen"
            );
            let at = (y * self.w + x) as usize;
            self.px[at..at + pixels.len()].copy_from_slice(pixels);
            self.writes += 1;
        }
        fn present(&mut self) {}
    }

    struct Grid {
        cols: u16,
        cells: Vec<Cell>,
        cursor: Option<(u16, u16)>,
        damage: Vec<Damage>,
    }

    impl Grid {
        fn new(cols: u16, rows: u16) -> Self {
            Grid {
                cols,
                cells: vec![Cell::default(); cols as usize * rows as usize],
                cursor: None,
                damage: vec![Damage::All],
            }
        }
        fn set(&mut self, col: u16, row: u16, cell: Cell) {
            self.cells[row as usize * self.cols as usize + col as usize] = cell;
            self.damage.push(Damage::Span {
                row,
                left: col,
                right: col,
            });
        }
    }

    impl Screen for Grid {
        fn feed(&mut self, _: &[u8]) {}
        fn size(&self) -> (u16, u16) {
            (self.cols, (self.cells.len() / self.cols as usize) as u16)
        }
        fn resize(&mut self, _: u16, _: u16) {}
        fn cell(&self, col: u16, row: u16) -> Cell {
            self.cells[row as usize * self.cols as usize + col as usize]
        }
        fn take_damage(&mut self, mark: &mut dyn FnMut(Damage)) {
            self.damage.drain(..).for_each(mark);
        }
        fn background(&self) -> Rgb {
            crate::screen::DEFAULT_BG
        }
        fn cursor(&self) -> Option<(u16, u16)> {
            self.cursor
        }
        fn key_modes(&self) -> KeyModes {
            KeyModes::default()
        }
        fn take_reply(&mut self, _: &mut [u8]) -> usize {
            0
        }
    }

    const WHITE: Rgb = Rgb {
        r: 255,
        g: 255,
        b: 255,
    };

    fn a(attrs: u8) -> Cell {
        Cell {
            ch: 'A',
            fg: WHITE,
            bg: Rgb::default(),
            attrs: Attrs(attrs),
        }
    }

    /// Render a 3x2 grid (with margins) and return the framebuffer.
    fn draw(rotation: Rotation, physical: (u32, u32), grid: &mut Grid, bold: &[u8]) -> Fb {
        let normal = font(false);
        let fonts = Fonts {
            normal: PackedFont::new(&normal).unwrap(),
            bold: PackedFont::new(bold),
        };
        let mut shadow = vec![Cell::default(); 6];
        let mut r = Renderer::new(fonts, rotation, physical, 3, 2, &mut shadow).unwrap();
        let mut fb = Fb::new(physical.0, physical.1);
        r.render(grid, &mut fb, 0);
        fb
    }

    fn sample() -> Grid {
        let mut g = Grid::new(3, 2);
        g.set(0, 0, a(0));
        g.set(2, 1, a(Attrs::UNDERLINE | Attrs::BOLD));
        g.set(1, 1, a(Attrs::STRIKE));
        g
    }

    #[test]
    fn rotations_draw_the_same_picture() {
        let bold = font(true);
        // Logical 14x14: grid 12x12 with a 1-pixel margin.
        let base = draw(Rotation::R0, (14, 14), &mut sample(), &bold);
        for rot in [Rotation::R90, Rotation::R180, Rotation::R270] {
            let fb = draw(rot, (14, 14), &mut sample(), &bold);
            for y in 0..14 {
                for x in 0..14 {
                    let (px, py, _, _) = rot.rect((14, 14), (x, y, 1, 1));
                    assert_eq!(fb.at(px, py), base.at(x, y), "{rot:?} at {x},{y}");
                }
            }
            assert!(!fb.px.contains(&0xdead), "{rot:?} left pixels unset");
        }
    }

    #[test]
    fn glyphs_lines_bold_and_margin() {
        let bold = font(true);
        let fb = draw(Rotation::R0, (14, 14), &mut sample(), &bold);
        let on = |x, y| fb.at(x, y) == 0xffffff;
        // Margin of 1 pixel all round, background black.
        assert!((0..14).all(|i| fb.at(0, i) == 0 && fb.at(i, 13) == 0));
        // 'A' at cell (0,0): origin (1,1), top row is .XX.
        assert!(!on(1, 1) && on(2, 1) && on(3, 1) && !on(4, 1));
        // Strike on cell (1,1) fills glyph row 2 (pixel row 1 + 6 + 2).
        assert!((5..9).all(|x| on(x, 9)));
        // Cell (2,1) is bold (top row XXXX) and underlined (row 5).
        assert!((9..13).all(|x| on(x, 7) && on(x, 12)));
    }

    #[test]
    fn redraws_only_changes_and_cursor() {
        let normal = font(false);
        let fonts = Fonts {
            normal: PackedFont::new(&normal).unwrap(),
            bold: None,
        };
        let mut shadow = vec![Cell::default(); 6];
        let mut r = Renderer::new(fonts, Rotation::R0, (12, 12), 3, 2, &mut shadow).unwrap();
        let mut fb = Fb::new(12, 12);
        let mut g = sample();
        assert!(r.render(&mut g, &mut fb, 0));
        fb.writes = 0;
        assert!(!r.render(&mut g, &mut fb, 0));
        assert_eq!(fb.writes, 0);

        // Damage reported for an unchanged cell draws nothing.
        g.damage.push(Damage::All);
        assert!(!r.render(&mut g, &mut fb, 0));

        // The cursor appears: one cell (6 rows of pixels), inverted.
        g.cursor = Some((1, 0));
        assert!(r.render(&mut g, &mut fb, 0));
        assert_eq!(fb.writes, 6);
        assert_eq!(fb.at(4, 0), 0xc0c0c0);
        // It moves: old and new cell.
        fb.writes = 0;
        g.cursor = Some((2, 0));
        assert!(r.render(&mut g, &mut fb, 0));
        assert_eq!(fb.writes, 12);
        assert_eq!(fb.at(4, 0), 0);
    }

    #[test]
    fn blinking_text_hides_and_returns() {
        let normal = font(false);
        let fonts = Fonts {
            normal: PackedFont::new(&normal).unwrap(),
            bold: None,
        };
        let mut shadow = vec![Cell::default(); 6];
        let mut r = Renderer::new(fonts, Rotation::R0, (12, 12), 3, 2, &mut shadow).unwrap();
        let mut fb = Fb::new(12, 12);
        let mut g = Grid::new(3, 2);
        g.set(0, 0, a(Attrs::BLINK));
        r.render(&mut g, &mut fb, 0);
        assert_eq!(fb.at(1, 0), 0xffffff);
        assert!(r.render(&mut g, &mut fb, BLINK_HALF_PERIOD_US));
        assert_eq!(fb.at(1, 0), 0);
        assert!(!r.render(&mut g, &mut fb, BLINK_HALF_PERIOD_US + 1));
        assert!(r.render(&mut g, &mut fb, 2 * BLINK_HALF_PERIOD_US));
        assert_eq!(fb.at(1, 0), 0xffffff);
    }

    #[test]
    fn grid_is_cut_to_fit_and_shadow_checked() {
        let normal = font(false);
        let fonts = Fonts {
            normal: PackedFont::new(&normal).unwrap(),
            bold: None,
        };
        let mut shadow = vec![Cell::default(); 6];
        let r = Renderer::new(fonts, Rotation::R90, (12, 9), 10, 10, &mut shadow).unwrap();
        // Logical 9x12: 2 columns of 4, 2 rows of 6.
        assert_eq!(r.size(), (2, 2));
        let mut small = vec![Cell::default(); 5];
        assert!(Renderer::new(fonts, Rotation::R0, (12, 12), 3, 2, &mut small).is_none());
    }
}
