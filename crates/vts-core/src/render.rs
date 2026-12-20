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
use crate::{Attrs, Cell, CursorShape, Display, Rgb};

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

/// What one [`Renderer::render_until`] call did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rendered {
    /// Something was drawn; the caller then calls [`Display::present`].
    pub drew: bool,
    /// Every change is on the display. If not, the time ran out and the
    /// rest is drawn by the next calls.
    pub done: bool,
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
    /// The row the next call starts at, so that when time runs out every
    /// row still gets its turn, not only the top ones.
    next_row: u16,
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
    /// Glyph rows of the underline cursor, and the bar cursor's width in
    /// pixels.
    cursor_underline: u64,
    cursor_bar: u32,
}

const CLEAN: (u16, u16) = (u16::MAX, 0);

/// Marks a shadow cell as not matching what is on the display, so it is
/// drawn again. Never set in a cell a screen returns.
const STALE: u8 = 1 << 7;

impl<'a> Renderer<'a> {
    /// A renderer for a grid of `cols` x `rows` cells on a display of
    /// physical size `display`, centred, with even margins. The grid is
    /// cut to what fits. `shadow` needs one entry per cell; returns `None`
    /// if it is too small or not even one cell fits.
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
        if cols == 0 || rows == 0 || shadow.len() < cols as usize * rows as usize {
            return None;
        }
        let (w, h) = rotation.logical(display);
        let origin = (
            (w - cols as u32 * cell_w) / 2,
            (h - rows as u32 * cell_h) / 2,
        );
        let underline = glyph_rows(&font, '_').unwrap_or(1 << (cell_h - 2));
        let thickness = underline.count_ones();
        // The cursor's underline and bar: an eighth of the cell, at least
        // one pixel (4 rows and 2 columns at 16x32).
        let cursor_rows = (cell_h / 8).max(1);
        let all_rows = if cell_h == 64 {
            u64::MAX
        } else {
            (1 << cell_h) - 1
        };
        let mut r = Renderer {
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
            next_row: 0,
            cursor: None,
            blink_on: true,
            margin: None,
            underline,
            double_underline: underline | underline >> (2 * thickness),
            strike: glyph_rows(&font, '-').unwrap_or(1 << (cell_h / 2)),
            cursor_underline: all_rows & !(all_rows >> cursor_rows),
            cursor_bar: (cell_w / 8).max(1),
        };
        r.invalidate();
        Some(r)
    }

    /// Grid size in cells: (columns, rows).
    pub fn size(&self) -> (u16, u16) {
        (self.cols, self.rows)
    }

    /// Forget what is on the display: the next calls draw every cell and
    /// the margins again (after something else drew over them).
    pub fn invalidate(&mut self) {
        let n = self.cols as usize * self.rows as usize;
        for cell in &mut self.shadow[..n] {
            cell.attrs.0 |= STALE;
        }
        self.spans = [CLEAN; MAX_ROWS];
        self.mark_all();
        self.margin = None;
    }

    /// Draw everything that changed since the last call, with no time
    /// limit. See [`Renderer::render_until`]. Returns whether anything was
    /// drawn; the caller then calls [`Display::present`].
    pub fn render<D: Display>(
        &mut self,
        screen: &mut dyn Screen,
        display: &mut D,
        now_us: u64,
    ) -> bool {
        self.render_until(screen, display, now_us, &mut || true)
            .drew
    }

    /// Draw what changed since the last call: the cursor in its style,
    /// blinking text and a blinking cursor in their phase at `now_us`
    /// (microseconds from any fixed start). After each grid row that had
    /// something to draw, `more` says whether there is time left; when it
    /// says no, the remaining rows wait for the next call, which starts
    /// where this one stopped. Intermediate states of a row are never
    /// drawn: each row is read from the screen as it is when drawn.
    pub fn render_until<D: Display>(
        &mut self,
        screen: &mut dyn Screen,
        display: &mut D,
        now_us: u64,
        more: &mut dyn FnMut() -> bool,
    ) -> Rendered {
        let mut drew = false;

        let bg = screen.background();
        if self.margin != Some(bg) {
            self.fill_margins(display, bg);
            self.margin = Some(bg);
            drew = true;
        }

        let mut all = false;
        let (spans, rows) = (&mut self.spans, self.rows);
        screen.take_damage(&mut |d| match d {
            Damage::All => all = true,
            Damage::Span { row, left, right } if row < rows => {
                let s = &mut spans[row as usize];
                *s = (s.0.min(left), s.1.max(right));
            }
            Damage::Span { .. } => {}
        });
        if all {
            self.mark_all();
        }

        let blink_on = (now_us / BLINK_HALF_PERIOD_US) % 2 == 0;
        if blink_on != self.blink_on {
            self.blink_on = blink_on;
            self.stale_blinking();
        }

        let cursor = screen.cursor();
        for pos in [self.cursor, cursor].into_iter().flatten() {
            self.mark(pos);
        }
        self.cursor = cursor;
        let style = screen.cursor_style();
        let cursor_shown = !style.blinking || blink_on;

        let mut done = true;
        let start = self.next_row.min(self.rows.saturating_sub(1));
        for k in 0..self.rows {
            let row = (start + k) % self.rows;
            let (left, right) = self.spans[row as usize];
            if left > right {
                continue;
            }
            self.spans[row as usize] = CLEAN;
            for col in left..=right.min(self.cols - 1) {
                let mut cell = screen.cell(col, row);
                if cursor_shown && cursor == Some((col, row)) {
                    // On concealed text (SGR 8) or text in its own
                    // background colour, the cursor would vanish: draw it
                    // in the background's opposite instead.
                    if cell.fg == cell.bg {
                        cell.fg = opposite(cell.bg);
                    }
                    match style.shape {
                        CursorShape::Block => core::mem::swap(&mut cell.fg, &mut cell.bg),
                        CursorShape::Underline => cell.attrs.0 |= Attrs::CURSOR_UNDERLINE,
                        CursorShape::Bar => cell.attrs.0 |= Attrs::CURSOR_BAR,
                    }
                }
                let i = row as usize * self.cols as usize + col as usize;
                if self.shadow[i] != cell {
                    self.shadow[i] = cell;
                    self.draw_cell(display, col, row, &cell);
                    drew = true;
                }
            }
            if !more() {
                self.next_row = (row + 1) % self.rows;
                done = self.spans[..self.rows as usize].iter().all(|&(l, r)| l > r);
                break;
            }
        }
        Rendered { drew, done }
    }

    fn mark(&mut self, (col, row): (u16, u16)) {
        if row < self.rows && col < self.cols {
            let s = &mut self.spans[row as usize];
            *s = (s.0.min(col), s.1.max(col));
        }
    }

    fn mark_all(&mut self) {
        for s in &mut self.spans[..self.rows as usize] {
            *s = (0, self.cols - 1);
        }
    }

    /// Blinking text changes phase: its cells must be drawn again.
    fn stale_blinking(&mut self) {
        let cols = self.cols as usize;
        for i in 0..cols * self.rows as usize {
            if self.shadow[i].attrs.has(Attrs::BLINK) {
                self.shadow[i].attrs.0 |= STALE;
                self.mark(((i % cols) as u16, (i / cols) as u16));
            }
        }
    }

    fn draw_cell<D: Display>(&self, display: &mut D, col: u16, row: u16, cell: &Cell) {
        let (cw, ch) = (self.cell_w, self.cell_h);
        // Glyph rows in logical orientation, leftmost pixel in bit cw - 1.
        let mut bits = [0u32; MAX_HEIGHT];
        let all = if cw == 32 { u32::MAX } else { (1 << cw) - 1 };
        let hidden = cell.attrs.has(Attrs::BLINK) && !self.blink_on;
        let mut lines = 0u64;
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
            if cell.attrs.has(Attrs::UNDERLINE) {
                lines |= self.underline;
            }
            if cell.attrs.has(Attrs::DOUBLE_UNDERLINE) {
                lines |= self.double_underline;
            }
            if cell.attrs.has(Attrs::STRIKE) {
                lines |= self.strike;
            }
        }
        if cell.attrs.has(Attrs::CURSOR_UNDERLINE) {
            lines |= self.cursor_underline;
        }
        let bar = if cell.attrs.has(Attrs::CURSOR_BAR) {
            all & !(all >> self.cursor_bar)
        } else {
            0
        };
        for (gy, bits) in bits.iter_mut().take(ch as usize).enumerate() {
            if lines >> gy & 1 != 0 {
                *bits = all;
            }
            *bits |= bar;
        }

        // The same pixels as physical lines: bit pw - 1 - i of a line is
        // its pixel i from the left.
        let logical = (
            self.origin.0 + col as u32 * cw,
            self.origin.1 + row as u32 * ch,
            cw,
            ch,
        );
        let (x0, y0, pw, ph) = self.rotation.rect(self.display, logical);
        let mut phys = [0u64; MAX_HEIGHT];
        let rows = &bits[..ch as usize];
        match self.rotation {
            Rotation::R0 => {
                for (p, &b) in phys.iter_mut().zip(rows) {
                    *p = b as u64;
                }
            }
            Rotation::R180 => {
                for (p, &b) in phys.iter_mut().zip(rows.iter().rev()) {
                    *p = (b.reverse_bits() >> (32 - cw)) as u64;
                }
            }
            // Physical line j is glyph column cw - 1 - j (90) or j (270);
            // only set pixels are visited.
            Rotation::R90 => {
                for (gy, &b) in rows.iter().enumerate() {
                    let mut b = b;
                    while b != 0 {
                        let k = b.trailing_zeros();
                        phys[(cw - 1 - k) as usize] |= 1 << gy;
                        b &= b - 1;
                    }
                }
            }
            Rotation::R270 => {
                for (gy, &b) in rows.iter().enumerate() {
                    let mut b = b;
                    while b != 0 {
                        let k = b.trailing_zeros();
                        phys[k as usize] |= 1 << (ch - 1 - gy as u32);
                        b &= b - 1;
                    }
                }
            }
        }

        let (fg, bg) = (display.pixel(cell.fg), display.pixel(cell.bg));
        // Four pixels for each 4-bit pattern, most significant bit first.
        let mut quads = [[bg; 4]; 16];
        for (n, quad) in quads.iter_mut().enumerate() {
            for (k, p) in quad.iter_mut().enumerate() {
                if n >> (3 - k) & 1 != 0 {
                    *p = fg;
                }
            }
        }
        let mut line = Aligned([D::Pixel::default(); SPAN]);
        let line = &mut line.0;
        let n = pw as usize;
        for (j, &mask) in phys.iter().take(ph as usize).enumerate() {
            let mut i = 0;
            while i + 4 <= n {
                let quad = (mask >> (n - 4 - i)) as usize & 0xf;
                line[i..i + 4].copy_from_slice(&quads[quad]);
                i += 4;
            }
            while i < n {
                line[i] = if mask >> (n - 1 - i) & 1 != 0 { fg } else { bg };
                i += 1;
            }
            display.write_span(x0, y0 + j as u32, &line[..n]);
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

const MAX_HEIGHT: usize = crate::font::MAX_HEIGHT as usize;

/// Longest span written at once: a rotated cell of the tallest glyph.
const SPAN: usize = crate::font::MAX_HEIGHT as usize;

/// Span buffers start on a 32-byte boundary (a cache line), so a display
/// can copy them with word or burst stores.
#[repr(C, align(32))]
struct Aligned<T>(T);

fn fill<D: Display>(display: &mut D, (x, y, w, h): Rect, p: D::Pixel) {
    let line = Aligned([p; SPAN]);
    let line = &line.0;
    for yy in y..y + h {
        let mut xx = x;
        while xx < x + w {
            let n = (x + w - xx).min(SPAN as u32);
            display.write_span(xx, yy, &line[..n as usize]);
            xx += n;
        }
    }
}

/// A colour that stands out against `c`: each channel inverted.
fn opposite(c: Rgb) -> Rgb {
    Rgb {
        r: !c.r,
        g: !c.g,
        b: !c.b,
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
    use crate::CursorStyle;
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
        style: CursorStyle,
        damage: Vec<Damage>,
    }

    impl Grid {
        fn new(cols: u16, rows: u16) -> Self {
            Grid {
                cols,
                cells: vec![Cell::default(); cols as usize * rows as usize],
                cursor: None,
                style: CursorStyle::default(),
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
        fn cursor_style(&self) -> CursorStyle {
            self.style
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

    /// The sample with a steady cursor of `shape` on cell (1,0).
    fn with_cursor(shape: CursorShape) -> Grid {
        let mut g = sample();
        g.cursor = Some((1, 0));
        g.style = CursorStyle {
            shape,
            blinking: false,
        };
        g
    }

    #[test]
    fn rotations_draw_the_same_picture() {
        let bold = font(true);
        for shape in [CursorShape::Block, CursorShape::Underline, CursorShape::Bar] {
            same_in_every_rotation(&bold, || with_cursor(shape));
        }
        same_in_every_rotation(&bold, sample);
    }

    fn same_in_every_rotation(bold: &[u8], grid: impl Fn() -> Grid) {
        // Logical 14x14: grid 12x12 with a 1-pixel margin.
        let base = draw(Rotation::R0, (14, 14), &mut grid(), bold);
        for rot in [Rotation::R90, Rotation::R180, Rotation::R270] {
            let fb = draw(rot, (14, 14), &mut grid(), bold);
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

    #[test]
    fn cursor_shapes() {
        let bold = font(true);
        let on = |fb: &Fb, x, y| fb.at(x, y) == 0xc0c0c0;
        // Cell (1,0) covers pixels x 5..9, y 1..7; 4x6 font: 1-pixel
        // underline (an eighth of 6, at least 1) and a 1-pixel bar.
        let fb = draw(
            Rotation::R0,
            (14, 14),
            &mut with_cursor(CursorShape::Underline),
            &bold,
        );
        assert!((5..9).all(|x| on(&fb, x, 6)));
        assert!((5..9).all(|x| !on(&fb, x, 5)));
        let fb = draw(
            Rotation::R0,
            (14, 14),
            &mut with_cursor(CursorShape::Bar),
            &bold,
        );
        assert!((1..7).all(|y| on(&fb, 5, y) && !on(&fb, 6, y)));
        let fb = draw(
            Rotation::R0,
            (14, 14),
            &mut with_cursor(CursorShape::Block),
            &bold,
        );
        assert!((5..9).all(|x| (1..7).all(|y| on(&fb, x, y))));
    }

    #[test]
    fn blinking_cursor_hides_steady_one_stays() {
        let normal = font(false);
        let fonts = Fonts {
            normal: PackedFont::new(&normal).unwrap(),
            bold: None,
        };
        for blinking in [true, false] {
            let mut shadow = vec![Cell::default(); 6];
            let mut r = Renderer::new(fonts, Rotation::R0, (12, 12), 3, 2, &mut shadow).unwrap();
            let mut fb = Fb::new(12, 12);
            let mut g = Grid::new(3, 2);
            g.cursor = Some((0, 0));
            g.style.blinking = blinking;
            r.render(&mut g, &mut fb, 0);
            assert_eq!(fb.at(0, 0), 0xc0c0c0);
            r.render(&mut g, &mut fb, BLINK_HALF_PERIOD_US);
            let expect = if blinking { 0 } else { 0xc0c0c0 };
            assert_eq!(fb.at(0, 0), expect, "blinking {blinking}");
        }
    }

    #[test]
    fn time_limit_leaves_rows_for_the_next_call_in_turn() {
        let normal = font(false);
        let fonts = Fonts {
            normal: PackedFont::new(&normal).unwrap(),
            bold: None,
        };
        let mut shadow = vec![Cell::default(); 9];
        let mut r = Renderer::new(fonts, Rotation::R0, (12, 18), 3, 3, &mut shadow).unwrap();
        let mut fb = Fb::new(12, 18);
        let mut g = Grid::new(3, 3);
        // One row per call.
        let out = r.render_until(&mut g, &mut fb, 0, &mut || false);
        assert!(out.drew && !out.done);
        assert_eq!(fb.at(0, 0), 0, "row 0 drawn");
        assert_eq!(fb.at(0, 6), 0xdead, "row 1 waits");
        // Row 0 keeps changing, yet rows 1 and 2 get their turn.
        g.set(0, 0, a(0));
        let out = r.render_until(&mut g, &mut fb, 0, &mut || false);
        assert!(!out.done);
        assert_eq!(fb.at(0, 6), 0, "row 1 drawn");
        g.set(1, 0, a(0));
        r.render_until(&mut g, &mut fb, 0, &mut || false);
        assert_eq!(fb.at(0, 12), 0, "row 2 drawn");
        // Then row 0 with both changes, and nothing is left.
        let out = r.render_until(&mut g, &mut fb, 0, &mut || false);
        assert!(out.done);
        assert_eq!(fb.at(1, 0), 0xffffff);
        assert_eq!(fb.at(5, 0), 0xffffff);
        assert!(!fb.px.contains(&0xdead));
        let out = r.render_until(&mut g, &mut fb, 0, &mut || false);
        assert_eq!(
            out,
            Rendered {
                drew: false,
                done: true
            }
        );
    }

    #[test]
    fn invalidate_draws_everything_again() {
        let normal = font(false);
        let fonts = Fonts {
            normal: PackedFont::new(&normal).unwrap(),
            bold: None,
        };
        let mut shadow = vec![Cell::default(); 6];
        let mut r = Renderer::new(fonts, Rotation::R0, (14, 14), 3, 2, &mut shadow).unwrap();
        let mut fb = Fb::new(14, 14);
        let mut g = sample();
        r.render(&mut g, &mut fb, 0);
        fb.px.fill(0xdead);
        assert!(!r.render(&mut g, &mut fb, 0));
        r.invalidate();
        assert!(r.render(&mut g, &mut fb, 0));
        assert!(!fb.px.contains(&0xdead));
    }

    #[test]
    fn cursor_shows_on_concealed_text() {
        let bold = font(true);
        for shape in [CursorShape::Block, CursorShape::Underline, CursorShape::Bar] {
            let mut g = with_cursor(shape);
            // Concealed: foreground = background.
            g.set(
                1,
                0,
                Cell {
                    fg: Rgb::default(),
                    ..a(0)
                },
            );
            let fb = draw(Rotation::R0, (14, 14), &mut g, &bold);
            // Cell (1,0) covers x 5..9, y 1..7: some cursor pixel is white.
            let seen = (5..9).any(|x| (1..7).any(|y| fb.at(x, y) == 0xffffff));
            assert!(seen, "{shape:?} cursor invisible");
        }
    }

    #[test]
    fn no_renderer_without_a_cell() {
        let normal = font(false);
        let fonts = Fonts {
            normal: PackedFont::new(&normal).unwrap(),
            bold: None,
        };
        let mut shadow = vec![Cell::default(); 1];
        assert!(Renderer::new(fonts, Rotation::R0, (3, 12), 3, 2, &mut shadow).is_none());
    }
}
