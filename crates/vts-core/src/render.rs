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
//! Rotated glyphs drawn recently are kept in a small buffer of the
//! caller's; there is no rotated copy of the whole font.
//!
//! On a display that shows a window of a larger buffer
//! ([`Renderer::use_buffer`]) the buffer holds two pages. A new screen
//! state is drawn on the page that is not shown, then the window moves
//! there, so rows of two states are never seen together. Each page has a
//! few spare rows: after a scroll the window moves down its page by as many
//! rows, and the rows drawn there before are used again. The shadow
//! describes the buffer, not the screen, so whatever the scroll hint says,
//! every cell is compared with what is really in its place.

use crate::font::PackedFont;
use crate::screen::{Damage, Screen};
use crate::{Attrs, Cell, CursorShape, Display, Rgb};

/// Screen rotation, clockwise, as the firmware's `display_hdmi_rotate`:
/// with 90, the logical top-left corner appears at the physical top-right.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rotation {
    /// Not rotated.
    #[default]
    R0,
    /// By 90 degrees.
    R90,
    /// By 180 degrees.
    R180,
    /// By 270 degrees.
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

    /// The rotation in degrees.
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
    /// For all text that is not bold, and for all if there is no other font.
    pub normal: PackedFont<'a>,
    /// For bold text.
    pub bold: Option<PackedFont<'a>>,
}

/// Grid size in cells that fits a display of physical size `size`.
pub fn grid_size(size: (u32, u32), rotation: Rotation, font: &PackedFont<'_>) -> (u16, u16) {
    let (w, h) = rotation.logical(size);
    let cols = (w / font.width()).min(u32::from(u16::MAX)) as u16;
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
    /// Nothing was drawn because the page to draw on may still be on the
    /// screen: call again soon.
    pub waiting: bool,
}

/// One full screen in the display's buffer, with spare rows below it.
#[derive(Clone, Copy)]
struct Page {
    /// The row of the page the screen's first row is drawn at.
    top: u16,
    /// Lines scrolled since this page was last drawn on.
    scrolled: i32,
    /// Changed columns per screen row, `left..=right`; clean when
    /// left > right.
    spans: [(u16, u16); MAX_ROWS],
    /// Where the cursor was last drawn.
    cursor: Option<(u16, u16)>,
    /// The blink phase its cells were drawn in.
    blink_on: bool,
    /// Colour the margins were last filled with.
    margin: Option<Rgb>,
}

impl Page {
    const NEW: Page = Page {
        top: 0,
        scrolled: 0,
        spans: [CLEAN; MAX_ROWS],
        cursor: None,
        blink_on: true,
        margin: None,
    };

    fn mark(&mut self, row: u16, left: u16, right: u16) {
        let s = &mut self.spans[row as usize];
        *s = (s.0.min(left), s.1.max(right));
    }
}

/// Draws a screen; keeps what it drew in the caller's shadow buffer.
pub struct Renderer<'a> {
    fonts: Fonts<'a>,
    cell_w: u32,
    cell_h: u32,
    rotation: Rotation,
    /// Physical display size.
    display: (u32, u32),
    /// Physical size of the buffer the display shows a window of; the
    /// display's size if there is only one page.
    buffer: (u32, u32),
    /// Logical position of the grid's top-left corner in its page.
    origin: (u32, u32),
    cols: u16,
    rows: u16,
    shadow: &'a mut [Cell],
    /// The second page is used only with a larger buffer.
    pages: [Page; 2],
    two_pages: bool,
    /// Rows each page has beyond the screen's.
    spare: u16,
    /// The page on the screen.
    shown: usize,
    /// The other page is being drawn on, and is shown when done.
    drawing_hidden: bool,
    /// When the other page is surely off the screen.
    hidden_free_at: u64,
    /// The row the next call starts at, so that when time runs out every
    /// row still gets its turn, not only the top ones.
    next_row: u16,
    /// All colours are inverse.
    flash: bool,
    /// Glyph rows (bit mask, bit n = row n) of underline, double underline
    /// and strike lines.
    underline: u64,
    double_underline: u64,
    strike: u64,
    /// Glyph rows of the underline cursor, and the bar cursor's width in
    /// pixels.
    cursor_underline: u64,
    cursor_bar: u32,
    glyphs: &'a mut [Glyph],
}

/// Suggested number of [`Glyph`] slots: twice the ASCII range, so normal
/// and bold text fit side by side (33 KB).
pub const GLYPH_SLOTS: usize = 256;

/// The physical lines of a glyph drawn before, as bit masks (the first
/// word of a [`LineMask`]).
#[derive(Clone, Copy)]
pub struct Glyph {
    /// [`Glyph::key`] of the character; 0 if the slot is empty.
    key: u32,
    lines: [u32; 32],
}

impl Glyph {
    /// An empty slot: all zeros, so a static buffer can sit in .bss.
    pub const EMPTY: Glyph = Glyph {
        key: 0,
        lines: [0; 32],
    };

    fn key(ch: char, bold: bool) -> u32 {
        (ch as u32 + 1) | u32::from(bold) << 31
    }
}

/// Cells read from the screen at once.
const CHUNK: usize = 64;

const CLEAN: (u16, u16) = (u16::MAX, 0);

/// Marks a shadow cell as not matching what is on the display, so it is
/// drawn again. Never set in a cell a screen returns.
const STALE: u8 = 1 << 7;

impl<'a> Renderer<'a> {
    /// A renderer for a grid of `cols` x `rows` cells on a display of
    /// physical size `display`, centred, with even margins. The grid is
    /// cut to what fits. `shadow` needs one entry per cell; returns `None`
    /// if it is too small or not even one cell fits. `glyphs` keeps glyphs
    /// ready to draw ([`GLYPH_SLOTS`] is a good size, a power of two
    /// uses every slot); it may be empty.
    pub fn new(
        fonts: Fonts<'a>,
        rotation: Rotation,
        display: (u32, u32),
        cols: u16,
        rows: u16,
        shadow: &'a mut [Cell],
        glyphs: &'a mut [Glyph],
    ) -> Option<Self> {
        glyphs.fill(Glyph::EMPTY);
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
            (w - u32::from(cols) * cell_w) / 2,
            (h - u32::from(rows) * cell_h) / 2,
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
            buffer: display,
            origin,
            cols,
            rows,
            shadow,
            pages: [Page::NEW; 2],
            two_pages: false,
            spare: 0,
            shown: 0,
            drawing_hidden: false,
            hidden_free_at: 0,
            next_row: 0,
            flash: false,
            underline,
            double_underline: underline | underline >> (2 * thickness),
            strike: glyph_rows(&font, '-').unwrap_or(1 << (cell_h / 2)),
            cursor_underline: all_rows & !(all_rows >> cursor_rows),
            cursor_bar: (cell_w / 8).max(1),
            glyphs,
        };
        r.invalidate();
        Some(r)
    }

    /// The shadow and the glyph slots, for another renderer in place of this one.
    pub fn into_buffers(self) -> (&'a mut [Cell], &'a mut [Glyph]) {
        (self.shadow, self.glyphs)
    }

    /// Grid size in cells: (columns, rows).
    pub fn size(&self) -> (u16, u16) {
        (self.cols, self.rows)
    }

    /// Draw on two pages of a buffer of physical size `buffer`, of which
    /// `display` shows a window ([`Display::move_window`]). Takes effect
    /// only if two screens fit into the buffer and the shadow and the
    /// window moves; otherwise returns false and everything stays as it
    /// was, for a display that shows the buffer's top-left corner.
    pub fn use_buffer<D: Display>(&mut self, buffer: (u32, u32), display: &mut D) -> bool {
        let (w, h) = self.rotation.logical(self.display);
        let (buffer_w, buffer_h) = self.rotation.logical(buffer);
        let cells = self.shadow.len() / 2 / self.cols as usize;
        if self.two_pages || buffer_w != w || buffer_h / 2 < h || cells < self.rows as usize {
            return false;
        }
        // With margins above and below the grid, rows further down the
        // page would show in them: no spare rows then.
        let spare = if h == u32::from(self.rows) * self.cell_h {
            let fit = (buffer_h / 2 / self.cell_h).min(cells as u32);
            (fit - u32::from(self.rows)).min(u32::from(u16::MAX)) as u16
        } else {
            0
        };
        let before = (self.buffer, self.spare);
        (self.buffer, self.spare) = (buffer, spare);
        // Start with the second page on the screen, so the first state is
        // drawn on the first one and then shown.
        let (x, y) = self.window(1);
        let Some(free_at) = display.move_window(x, y) else {
            (self.buffer, self.spare) = before;
            return false;
        };
        self.two_pages = true;
        self.shown = 1;
        self.hidden_free_at = free_at;
        self.invalidate();
        true
    }

    /// Spare rows per page, if the renderer draws on two pages.
    pub fn spare_rows(&self) -> Option<u16> {
        self.two_pages.then_some(self.spare)
    }

    /// Logical position of page `p`'s first pixel row in the buffer.
    fn page_y(&self, p: usize) -> u32 {
        p as u32 * self.page_height()
    }

    fn page_height(&self) -> u32 {
        self.rotation.logical(self.display).1 + u32::from(self.spare) * self.cell_h
    }

    /// Where the display's window starts in the buffer to show page `p`.
    fn window(&self, p: usize) -> (u32, u32) {
        let (w, h) = self.rotation.logical(self.display);
        let y = self.page_y(p) + u32::from(self.pages[p].top) * self.cell_h;
        let (x, y, _, _) = self.rotation.rect(self.buffer, (0, y, w, h));
        (x, y)
    }

    /// The shadow of page `p`, spare rows included, starts here.
    fn shadow_start(&self, p: usize) -> usize {
        p * self.page_cells()
    }

    fn page_cells(&self) -> usize {
        self.cols as usize * (self.rows as usize + self.spare as usize)
    }

    /// Forget what is on the display: the next calls draw every cell and
    /// the margins again (after something else drew over them).
    pub fn invalidate(&mut self) {
        // A window that got stuck may still show the second page.
        let pages = 1 + usize::from(self.two_pages || self.shown == 1);
        let n = pages * self.page_cells();
        for cell in &mut self.shadow[..n] {
            cell.attrs.0 |= STALE;
        }
        for p in 0..pages {
            self.mark_all(p);
            self.pages[p].margin = None;
        }
    }

    /// Draw all colours inverse from now on, or no longer (the visual bell). Only between
    /// two states: when the last call was done.
    pub fn set_flash(&mut self, on: bool) {
        if self.flash != on {
            self.flash = on;
            self.mark_all(0);
            self.mark_all(1);
        }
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
        let bg = if self.flash {
            screen.background().inverse()
        } else {
            screen.background()
        };
        let blink_on = (now_us / BLINK_HALF_PERIOD_US) % 2 == 0;
        let cursor = screen.cursor();
        let style = screen.cursor_style();
        let cursor_shown = !style.blinking || blink_on;

        self.note_changes(screen);
        self.update_page(self.shown, blink_on, cursor);
        if self.two_pages && !self.drawing_hidden && !self.fits_in_place(bg) {
            if now_us < self.hidden_free_at {
                return Rendered {
                    drew: false,
                    done: true,
                    waiting: true,
                };
            }
            self.drawing_hidden = true;
            self.next_row = 0;
            self.follow_scroll(self.shown ^ 1);
        }
        let p = if self.drawing_hidden {
            self.update_page(self.shown ^ 1, blink_on, cursor);
            self.shown ^ 1
        } else {
            self.shown
        };

        let mut drew = false;
        if self.pages[p].margin != Some(bg) {
            self.fill_margins(display, p, bg);
            self.pages[p].margin = Some(bg);
            drew = true;
        }

        let mut quads = Quads::new(display);
        let mut done = true;
        let top = self.pages[p].top;
        let shadow = self.shadow_start(p);
        let start = self.next_row.min(self.rows.saturating_sub(1));
        for k in 0..self.rows {
            let row = (start + k) % self.rows;
            let (left, right) = self.pages[p].spans[row as usize];
            if left > right {
                continue;
            }
            self.pages[p].spans[row as usize] = CLEAN;
            let end = right.min(self.cols - 1) + 1;
            for left in (left..end).step_by(CHUNK) {
                let mut cells = [Cell::default(); CHUNK];
                let cells = &mut cells[..CHUNK.min((end - left) as usize)];
                screen.cells(left, row, cells);
                if let Some((col, _)) = cursor.filter(|c| cursor_shown && c.1 == row)
                    && let Some(cell) = cells.get_mut(col.wrapping_sub(left) as usize)
                {
                    draw_cursor(cell, style.shape);
                }
                if self.flash {
                    for cell in cells.iter_mut() {
                        (cell.fg, cell.bg) = (cell.fg.inverse(), cell.bg.inverse());
                    }
                }
                let i = shadow + (top + row) as usize * self.cols as usize + left as usize;
                let mut k = 0;
                // Most cells are the same: find the next one that is not.
                while let Some(same) = cells[k..]
                    .iter()
                    .zip(&self.shadow[i + k..])
                    .position(|(new, old)| new != old)
                {
                    k += same;
                    self.shadow[i + k] = cells[k];
                    self.draw_cell(display, &mut quads, p, left + k as u16, row, &cells[k]);
                    drew = true;
                    k += 1;
                }
            }
            if !more() {
                self.next_row = (row + 1) % self.rows;
                done = self.pages[p].spans[..self.rows as usize]
                    .iter()
                    .all(|&(l, r)| l > r);
                break;
            }
        }
        if self.drawing_hidden && done {
            self.drawing_hidden = false;
            drew = true;
            // The page must be complete in memory before it is shown.
            display.present();
            let (x, y) = self.window(p);
            match display.move_window(x, y) {
                Some(free_at) => {
                    self.hidden_free_at = free_at;
                    self.shown = p;
                }
                None => {
                    // The window is stuck: go on with the page it shows.
                    self.two_pages = false;
                    self.pages[self.shown].scrolled = 0;
                    self.mark_all(self.shown);
                    done = false;
                }
            }
        }
        Rendered {
            drew,
            done,
            waiting: false,
        }
    }

    /// Add what changed on the screen since the last call to every page.
    fn note_changes(&mut self, screen: &mut dyn Screen) {
        let scrolled = screen.take_scrolled();
        let (cols, rows) = (self.cols, self.rows);
        let pages = &mut self.pages;
        for page in pages.iter_mut() {
            page.scrolled = page.scrolled.saturating_add(scrolled);
        }
        screen.take_damage(&mut |d| {
            for page in pages.iter_mut() {
                match d {
                    Damage::All => page.spans[..rows as usize].fill((0, cols - 1)),
                    Damage::Span { row, left, right } if row < rows => page.mark(row, left, right),
                    Damage::Span { .. } => {}
                }
            }
        });
    }

    /// Mark the cells of page `p` that change without damage: blinking
    /// text in a new phase, and the cursor's old and new cells.
    fn update_page(&mut self, p: usize, blink_on: bool, cursor: Option<(u16, u16)>) {
        if self.pages[p].blink_on != blink_on {
            self.pages[p].blink_on = blink_on;
            self.stale_blinking(p);
        }
        for (col, row) in [self.pages[p].cursor, cursor].into_iter().flatten() {
            if row < self.rows && col < self.cols {
                self.pages[p].mark(row, col, col);
            }
        }
        self.pages[p].cursor = cursor;
    }

    /// Whether the page on the screen can be brought up to date where it
    /// is: no scroll, and changes of at most an eighth of the screen (typing,
    /// the cursor, a status line), which are drawn faster than anyone sees.
    fn fits_in_place(&self, bg: Rgb) -> bool {
        let page = &self.pages[self.shown];
        let changed: u32 = page.spans[..self.rows as usize]
            .iter()
            .filter(|(left, right)| left <= right)
            .map(|&(left, right)| u32::from(right - left) + 1)
            .sum();
        page.scrolled == 0
            && page.margin == Some(bg)
            && changed <= u32::from(self.cols) * u32::from(self.rows) / 8
    }

    /// Move the screen's place on page `p` by the lines scrolled since the
    /// page was last drawn on, so the rows still on the screen are already
    /// there. Past the end of the page, start again at the other end.
    fn follow_scroll(&mut self, p: usize) {
        let page = &mut self.pages[p];
        let scrolled = core::mem::take(&mut page.scrolled);
        if scrolled == 0 {
            return;
        }
        let top = i32::from(page.top).saturating_add(scrolled);
        page.top = match u16::try_from(top) {
            Ok(top) if top <= self.spare => top,
            _ if scrolled > 0 => 0,
            _ => self.spare,
        };
        self.mark_all(p);
    }

    fn mark_all(&mut self, p: usize) {
        self.pages[p].spans[..self.rows as usize].fill((0, self.cols - 1));
    }

    /// Blinking text changes phase: its cells must be drawn again. Those
    /// in spare rows too, for when the screen gets there.
    fn stale_blinking(&mut self, p: usize) {
        let (cols, start) = (self.cols as usize, self.shadow_start(p));
        let page = &mut self.pages[p];
        for (i, cell) in self.shadow[start..].iter_mut().enumerate() {
            let slot = i / cols;
            if slot >= self.rows as usize + self.spare as usize {
                break;
            }
            if cell.attrs.has(Attrs::BLINK) {
                cell.attrs.0 |= STALE;
                let (top, col) = (page.top as usize, (i % cols) as u16);
                if (top..top + self.rows as usize).contains(&slot) {
                    page.mark((slot - top) as u16, col, col);
                }
            }
        }
    }

    fn draw_cell<D: Display>(
        &mut self,
        display: &mut D,
        quads: &mut Quads<D::Pixel>,
        p: usize,
        col: u16,
        row: u16,
        cell: &Cell,
    ) {
        let (cw, ch) = (self.cell_w, self.cell_h);
        let logical = (
            self.origin.0 + u32::from(col) * cw,
            self.page_y(p) + self.origin.1 + u32::from(self.pages[p].top + row) * ch,
            cw,
            ch,
        );
        let (x0, y0, pw, ph) = self.rotation.rect(self.buffer, logical);
        quads.set(display, cell.fg, cell.bg);

        // Text without lines through it, in cells of at most 32x32: the
        // physical lines are kept from the last time the glyph was drawn.
        if !cell.attrs.has(!Attrs::BOLD) && pw <= 32 && ph <= 32 && !self.glyphs.is_empty() {
            let bold = cell.attrs.has(Attrs::BOLD);
            let key = Glyph::key(cell.ch, bold);
            // Bold ASCII falls into the other half of the slots.
            // The mask keeps `i` below the length, whatever that is.
            let i = (cell.ch as usize ^ usize::from(bold) << 7) & (self.glyphs.len() - 1);
            if self.glyphs[i].key != key {
                let mut lines = [[0; 2]; MAX_HEIGHT];
                let lines = &mut lines[..ph.next_multiple_of(8) as usize];
                self.cell_lines(cell, true, lines);
                let slot = &mut self.glyphs[i];
                slot.key = key;
                for (kept, line) in slot.lines.iter_mut().zip(lines) {
                    *kept = line[0];
                }
            }
            let mut line = Aligned([quads.pixels[0]; 8]);
            // `line` starts as background only: the mask of an empty line.
            let mut drawn = 0;
            for (y, &mask) in (y0..y0 + ph).zip(&self.glyphs[i].lines) {
                // Lines often repeat (blank cells, straight strokes): the
                // pixels of the last one are still there.
                if mask != drawn {
                    quads.expand(mask, &mut line.0);
                    drawn = mask;
                }
                display.write_span(x0, y, &Four::flat(&line.0)[..pw as usize]);
            }
            return;
        }

        let mut lines = [[0; 2]; MAX_HEIGHT];
        let lines = &mut lines[..ph.next_multiple_of(8) as usize];
        self.cell_lines(cell, self.pages[p].blink_on, lines);
        let mut line = Aligned([quads.pixels[0]; SPAN / 4]);
        for (y, mask) in (y0..y0 + ph).zip(lines) {
            quads.expand(mask[0], &mut line.0[..8]);
            quads.expand(mask[1], &mut line.0[8..]);
            display.write_span(x0, y, &Four::flat(&line.0)[..pw as usize]);
        }
    }

    /// The physical lines of a cell: its glyph with underline, strike and
    /// cursor lines, in blink phase `blink_on`. `out` as for
    /// [`physical_lines`].
    fn cell_lines(&self, cell: &Cell, blink_on: bool, out: &mut [LineMask]) {
        let (cw, ch) = (self.cell_w, self.cell_h);
        // Glyph rows in logical orientation, leftmost pixel in bit cw - 1.
        let mut bits = [0u32; MAX_HEIGHT];
        let bits = &mut bits[..ch as usize];
        let all = if cw == 32 { u32::MAX } else { (1 << cw) - 1 };
        let hidden = cell.attrs.has(Attrs::BLINK) && !blink_on;
        let mut lines = 0u64;
        if !hidden {
            let font = match self.fonts.bold {
                Some(bold) if cell.attrs.has(Attrs::BOLD) => bold,
                _ => self.fonts.normal,
            };
            if let Some(glyph) = font.glyph_or_replacement(cell.ch) {
                let row_bytes = font.bytes_per_row();
                for (gy, bits) in bits.iter_mut().enumerate() {
                    let row = &glyph[gy * row_bytes..(gy + 1) * row_bytes];
                    let v = row.iter().fold(0u32, |acc, &b| acc << 8 | u32::from(b));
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
        for (gy, bits) in bits.iter_mut().enumerate() {
            if lines >> gy & 1 != 0 {
                *bits = all;
            }
            *bits |= bar;
        }
        physical_lines(self.rotation, bits, cw, out);
    }

    /// Fill page `p` outside the grid (and its spare rows) with `colour`.
    fn fill_margins<D: Display>(&self, display: &mut D, p: usize, colour: Rgb) {
        let (w, h) = (self.rotation.logical(self.display).0, self.page_height());
        let y = self.page_y(p);
        let (gx, gy) = self.origin;
        let gw = u32::from(self.cols) * self.cell_w;
        let gh = u32::from(self.rows + self.spare) * self.cell_h;
        let pixel = display.pixel(colour);
        for r in [
            (0, y, w, gy),
            (0, y + gy + gh, w, h - gy - gh),
            (0, y + gy, gx, gh),
            (gx + gw, y + gy, w - gx - gw, gh),
        ] {
            fill(display, self.rotation.rect(self.buffer, r), pixel);
        }
    }
}

const MAX_HEIGHT: usize = crate::font::MAX_HEIGHT as usize;

/// Longest span written at once: a rotated cell of the tallest glyph.
const SPAN: usize = crate::font::MAX_HEIGHT as usize;

/// Span buffers start on a 32-byte boundary (a cache line), so a display
/// can copy them with word or burst stores.
#[repr(C, align(32))]
struct Aligned<T>(T);

/// Four pixels, aligned so that they are copied as whole words.
#[derive(Clone, Copy)]
#[repr(C, align(8))]
struct Four<P>([P; 4]);

impl<P: Copy> Four<P> {
    /// The pixels of `fours` as one slice.
    #[expect(unsafe_code, reason = "the only unsafe code in this crate")]
    fn flat(fours: &[Four<P>]) -> &[P] {
        const { assert!(size_of::<Four<P>>() == 4 * size_of::<P>()) };
        // SAFETY: Four<P> is repr(C) around [P; 4] and, by the assertion
        // above, has no padding, so N of them are 4 * N pixels in a row.
        unsafe { core::slice::from_raw_parts(fours.as_ptr().cast(), fours.len() * 4) }
    }
}

/// Four pixels for each 4-bit pattern (most significant bit first) in one
/// pair of colours. Kept from cell to cell, as neighbours mostly share
/// their colours.
struct Quads<P> {
    fg: Rgb,
    bg: Rgb,
    pixels: [Four<P>; 16],
}

impl<P: Copy> Quads<P> {
    fn new<D: Display<Pixel = P>>(display: &D) -> Self {
        let black = Rgb { r: 0, g: 0, b: 0 };
        Quads {
            fg: black,
            bg: black,
            pixels: [Four([display.pixel(black); 4]); 16],
        }
    }

    fn set<D: Display<Pixel = P>>(&mut self, display: &D, fg: Rgb, bg: Rgb) {
        if (self.fg, self.bg) == (fg, bg) {
            return;
        }
        (self.fg, self.bg) = (fg, bg);
        let (fg, bg) = (display.pixel(fg), display.pixel(bg));
        for (n, quad) in self.pixels.iter_mut().enumerate() {
            for (k, p) in quad.0.iter_mut().enumerate() {
                *p = if n >> (3 - k) & 1 != 0 { fg } else { bg };
            }
        }
    }

    /// The 32 pixels of `mask`, most significant bit first.
    /// A call of its own: inlined into the drawing loop it runs short of
    /// registers and takes more instructions, not fewer.
    #[inline(never)]
    fn expand(&self, mut mask: u32, out: &mut [Four<P>]) {
        for four in out {
            mask = mask.rotate_left(4);
            *four = self.pixels[(mask & 0xf) as usize];
        }
    }
}

/// One physical line of a cell: pixel i from the left is bit 31 - i % 32
/// of word i / 32.
type LineMask = [u32; 2];

/// The glyph rows in `bits` (`cw` pixels each, leftmost in bit cw - 1) as
/// the cell's physical lines, top to bottom. `out` is all zeros and has a
/// whole number of blocks of 8 lines, enough for the cell; lines past the
/// cell are not meaningful. `bits` may be reordered.
fn physical_lines(rotation: Rotation, bits: &mut [u32], cw: u32, out: &mut [LineMask]) {
    match rotation {
        Rotation::R0 => {
            for (line, &b) in out.iter_mut().zip(bits.iter()) {
                line[0] = b << (32 - cw);
            }
        }
        Rotation::R180 => {
            for (line, &b) in out.iter_mut().zip(bits.iter().rev()) {
                line[0] = b.reverse_bits();
            }
        }
        // Glyph rows become columns, row 0 on the left; line k is the
        // glyph's column k from the right.
        Rotation::R270 => transpose(bits, out),
        // As 270, with rows and lines in the opposite order.
        Rotation::R90 => {
            bits.reverse();
            transpose(bits, out);
            out[..cw as usize].reverse();
        }
    }
}

/// Turn rows of bits into lines: bit k of row i becomes pixel i of line k.
/// Works on blocks of 8x8 bits; `out` is all zeros.
fn transpose(rows: &[u32], out: &mut [LineMask]) {
    for (i, r) in rows.chunks(8).enumerate() {
        let shift = 24 - 8 * (i % 4);
        for (b, lines) in out.as_chunks_mut::<8>().0.iter_mut().enumerate() {
            let (mut top, mut bottom) = (0, 0);
            for n in 0..4 {
                top = top << 8 | r.get(n).map_or(0, |v| v >> (8 * b) & 0xff);
                bottom = bottom << 8 | r.get(n + 4).map_or(0, |v| v >> (8 * b) & 0xff);
            }
            if top | bottom == 0 {
                continue;
            }
            let (mut top, mut bottom) = transpose8(top, bottom);
            for k in 0..4 {
                lines[4 + k][i / 4] |= (top & 0xff) << shift;
                lines[k][i / 4] |= (bottom & 0xff) << shift;
                top >>= 8;
                bottom >>= 8;
            }
        }
    }
}

/// Transpose an 8x8 bit matrix, one row per byte, first row and leftmost
/// column in the most significant bits: swap bits across the diagonal in
/// blocks of 1, 2 and 4.
fn transpose8(mut top: u32, mut bottom: u32) -> (u32, u32) {
    for v in [&mut top, &mut bottom] {
        let t = (*v ^ *v >> 7) & 0x00aa_00aa;
        *v ^= t ^ t << 7;
        let t = (*v ^ *v >> 14) & 0x0000_cccc;
        *v ^= t ^ t << 14;
    }
    (
        top & 0xf0f0_f0f0 | bottom >> 4 & 0x0f0f_0f0f,
        top << 4 & 0xf0f0_f0f0 | bottom & 0x0f0f_0f0f,
    )
}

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

/// Put the cursor on `cell`.
fn draw_cursor(cell: &mut Cell, shape: CursorShape) {
    // On concealed text (SGR 8) or text in its own background colour, the
    // cursor would vanish: draw it in the background's opposite instead.
    if cell.fg == cell.bg {
        cell.fg = opposite(cell.bg);
    }
    match shape {
        CursorShape::Block => core::mem::swap(&mut cell.fg, &mut cell.bg),
        CursorShape::Underline => cell.attrs.0 |= Attrs::CURSOR_UNDERLINE,
        CursorShape::Bar => cell.attrs.0 |= Attrs::CURSOR_BAR,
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
            u32::from(c.r) << 16 | u32::from(c.g) << 8 | u32::from(c.b)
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
        scrolled: i32,
    }

    impl Grid {
        fn new(cols: u16, rows: u16) -> Self {
            Grid {
                cols,
                cells: vec![Cell::default(); cols as usize * rows as usize],
                cursor: None,
                style: CursorStyle::default(),
                damage: vec![Damage::All],
                scrolled: 0,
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
        fn take_scrolled(&mut self) -> i32 {
            core::mem::take(&mut self.scrolled)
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
        let mut glyphs = [Glyph::EMPTY; 8];
        let mut r =
            Renderer::new(fonts, rotation, physical, 3, 2, &mut shadow, &mut glyphs).unwrap();
        let mut fb = Fb::new(physical.0, physical.1);
        r.render(grid, &mut fb, 0);
        fb
    }

    #[test]
    fn a_flash_is_the_picture_in_inverse_colours() {
        let normal = font(false);
        let fonts = Fonts {
            normal: PackedFont::new(&normal).unwrap(),
            bold: None,
        };
        let mut shadow = vec![Cell::default(); 6];
        let mut r =
            Renderer::new(fonts, Rotation::R0, (14, 14), 3, 2, &mut shadow, &mut []).unwrap();
        let mut g = sample();
        g.cursor = Some((1, 1));
        let mut fb = Fb::new(14, 14);
        r.render(&mut g, &mut fb, 0);
        let plain = fb.px.clone();
        // Nothing else has changed. The margins and the cursor are part of it.
        for on in [true, true, false] {
            r.set_flash(on);
            r.render(&mut g, &mut fb, 0);
            let same = |(a, b): (&u32, &u32)| a ^ b == if on { 0xffffff } else { 0 };
            assert!(plain.iter().zip(&fb.px).all(same), "{on}");
        }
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
    fn physical_lines_match_single_pixels() {
        for (cw, ch) in [(4u32, 6u32), (8, 16), (12, 24), (16, 32), (32, 64)] {
            // Rows of pseudo-random bits.
            let mut seed = 0x1234_5678u32;
            let mut bits = [0u32; MAX_HEIGHT];
            for b in &mut bits[..ch as usize] {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *b = seed >> (32 - cw);
            }
            for rot in [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270] {
                let mut lines = [[0; 2]; MAX_HEIGHT];
                let len = if matches!(rot, Rotation::R0 | Rotation::R180) {
                    ch
                } else {
                    cw
                };
                physical_lines(
                    rot,
                    &mut { bits }[..ch as usize],
                    cw,
                    &mut lines[..len.next_multiple_of(8) as usize],
                );
                let size = match rot {
                    Rotation::R0 | Rotation::R180 => (cw, ch),
                    _ => (ch, cw),
                };
                for gy in 0..ch {
                    for gx in 0..cw {
                        let (x, y, _, _) = rot.rect(size, (gx, gy, 1, 1));
                        let got = lines[y as usize][x as usize / 32] >> (31 - x % 32) & 1;
                        let want = bits[gy as usize] >> (cw - 1 - gx) & 1;
                        assert_eq!(got, want, "{rot:?} {cw}x{ch} at {gx},{gy}");
                    }
                }
            }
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

    /// Cells that share a glyph slot, repeat a glyph in other colours or
    /// add lines to it look the same as without kept glyphs.
    #[test]
    fn kept_glyphs_draw_the_same_picture() {
        let (normal, bold) = (font(false), font(true));
        let fonts = Fonts {
            normal: PackedFont::new(&normal).unwrap(),
            bold: PackedFont::new(&bold),
        };
        let red = Rgb { r: 255, g: 0, b: 0 };
        for rotation in [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270] {
            let pictures = [0, 1, 2, 3, 64].map(|slots| {
                let mut g = Grid::new(3, 2);
                g.set(0, 0, a(0));
                g.set(1, 0, a(Attrs::BOLD));
                g.set(2, 0, Cell { fg: red, ..a(0) });
                g.set(0, 1, a(Attrs::UNDERLINE));
                g.set(1, 1, Cell { ch: '_', ..a(0) });
                g.set(2, 1, Cell { bg: red, ..a(0) });
                let mut shadow = vec![Cell::default(); 6];
                let mut glyphs = vec![Glyph::EMPTY; slots];
                let mut r =
                    Renderer::new(fonts, rotation, (12, 12), 3, 2, &mut shadow, &mut glyphs)
                        .unwrap();
                let mut fb = Fb::new(12, 12);
                r.render(&mut g, &mut fb, 0);
                // Again, now from the kept glyphs.
                r.invalidate();
                r.render(&mut g, &mut fb, 0);
                fb.px
            });
            assert!(pictures.iter().all(|p| *p == pictures[0]), "{rotation:?}");
        }
    }

    #[test]
    fn redraws_only_changes_and_cursor() {
        let normal = font(false);
        let fonts = Fonts {
            normal: PackedFont::new(&normal).unwrap(),
            bold: None,
        };
        let mut shadow = vec![Cell::default(); 6];
        let mut glyphs = [Glyph::EMPTY; 8];
        let mut r = Renderer::new(
            fonts,
            Rotation::R0,
            (12, 12),
            3,
            2,
            &mut shadow,
            &mut glyphs,
        )
        .unwrap();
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
        let mut glyphs = [Glyph::EMPTY; 8];
        let mut r = Renderer::new(
            fonts,
            Rotation::R0,
            (12, 12),
            3,
            2,
            &mut shadow,
            &mut glyphs,
        )
        .unwrap();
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
        let mut glyphs = [Glyph::EMPTY; 8];
        let r = Renderer::new(
            fonts,
            Rotation::R90,
            (12, 9),
            10,
            10,
            &mut shadow,
            &mut glyphs,
        )
        .unwrap();
        // Logical 9x12: 2 columns of 4, 2 rows of 6.
        assert_eq!(r.size(), (2, 2));
        let mut small = vec![Cell::default(); 5];
        assert!(Renderer::new(fonts, Rotation::R0, (12, 12), 3, 2, &mut small, &mut []).is_none());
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
            let mut glyphs = [Glyph::EMPTY; 8];
            let mut r = Renderer::new(
                fonts,
                Rotation::R0,
                (12, 12),
                3,
                2,
                &mut shadow,
                &mut glyphs,
            )
            .unwrap();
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
        let mut glyphs = [Glyph::EMPTY; 8];
        let mut r = Renderer::new(
            fonts,
            Rotation::R0,
            (12, 18),
            3,
            3,
            &mut shadow,
            &mut glyphs,
        )
        .unwrap();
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
                done: true,
                waiting: false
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
        let mut glyphs = [Glyph::EMPTY; 8];
        let mut r = Renderer::new(
            fonts,
            Rotation::R0,
            (14, 14),
            3,
            2,
            &mut shadow,
            &mut glyphs,
        )
        .unwrap();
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
        let mut glyphs = [Glyph::EMPTY; 8];
        assert!(
            Renderer::new(fonts, Rotation::R0, (3, 12), 3, 2, &mut shadow, &mut glyphs).is_none()
        );
    }

    /// A display showing a window of a larger buffer. The window moves at
    /// once, but its old place counts as visible for `DELAY` longer.
    struct Windowed {
        fb: Fb,
        window: (u32, u32),
        size: (u32, u32),
        old: Option<(u32, u32)>,
        now: u64,
        free_at: u64,
        moves: u32,
        stuck: bool,
        /// Pixels written where they could be seen since the last reset.
        seen: usize,
    }

    const DELAY: u64 = 10;

    impl Windowed {
        fn new(size: (u32, u32), buffer: (u32, u32)) -> Self {
            Windowed {
                fb: Fb::new(buffer.0, buffer.1),
                window: (0, 0),
                size,
                old: None,
                now: 0,
                free_at: 0,
                moves: 0,
                stuck: false,
                seen: 0,
            }
        }
        /// What is on the screen.
        fn picture(&self) -> Vec<u32> {
            let ((x0, y0), (w, h)) = (self.window, self.size);
            (0..w * h)
                .map(|i| self.fb.at(x0 + i % w, y0 + i / w))
                .collect()
        }
    }

    impl Display for Windowed {
        type Pixel = u32;
        fn size(&self) -> (u32, u32) {
            self.size
        }
        fn pixel(&self, c: Rgb) -> u32 {
            self.fb.pixel(c)
        }
        fn write_span(&mut self, x: u32, y: u32, pixels: &[u32]) {
            let old = self.old.filter(|_| self.now < self.free_at);
            for (wx, wy) in [Some(self.window), old].into_iter().flatten() {
                let (w, h) = self.size;
                if x < wx + w && x + pixels.len() as u32 > wx && (wy..wy + h).contains(&y) {
                    self.seen += pixels.len();
                }
            }
            self.fb.write_span(x, y, pixels);
        }
        fn present(&mut self) {}
        fn move_window(&mut self, x: u32, y: u32) -> Option<u64> {
            if self.stuck {
                return None;
            }
            assert!(x + self.size.0 <= self.fb.w && y + self.size.1 <= self.fb.h);
            self.old = Some(self.window);
            self.window = (x, y);
            self.free_at = self.now + DELAY;
            self.moves += 1;
            Some(self.free_at)
        }
    }

    /// Scroll all rows of `g` but the last `keep` up by `n` (negative:
    /// down).
    fn scroll(g: &mut Grid, keep: usize, n: i32) {
        let cols = g.cols as usize;
        let end = g.cells.len() - keep * cols;
        let by = (n.unsigned_abs() as usize * cols).min(end);
        let region = &mut g.cells[..end];
        if n > 0 {
            region.rotate_left(by);
            region[end - by..].fill(Cell::default());
        } else {
            region.rotate_right(by);
            region[..by].fill(Cell::default());
        }
        g.scrolled += n;
        g.damage.push(Damage::All);
    }

    const COLS: u16 = 4;
    const ROWS: u16 = 8;

    /// Random typing, scrolling, blinking and cursor moves on two pages:
    /// the window always shows what a new renderer draws, and rows of a
    /// state drawn on the hidden page are never seen before it is done.
    #[test]
    fn two_pages_show_the_same_picture() {
        let (normal, bold) = (font(false), font(true));
        let fonts = Fonts {
            normal: PackedFont::new(&normal).unwrap(),
            bold: PackedFont::new(&bold),
        };
        // Without margins (3 spare rows) and with (none).
        for (margin, spare) in [(0, 3), (2, 0)] {
            for rotation in [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270] {
                let logical = (u32::from(COLS) * 4 + margin, u32::from(ROWS) * 6 + margin);
                let size = rotation.logical(logical);
                let buffer = rotation.logical((logical.0, 2 * logical.1 + 2 * 3 * 6 + 5));
                let mut shadow = vec![Cell::default(); 4 * 8 * 4];
                let mut glyphs = [Glyph::EMPTY; 8];
                let mut r =
                    Renderer::new(fonts, rotation, size, COLS, ROWS, &mut shadow, &mut glyphs)
                        .unwrap();
                let mut d = Windowed::new(size, buffer);
                assert!(r.use_buffer(buffer, &mut d));
                assert_eq!(r.spare_rows(), Some(spare));
                let mut g = Grid::new(COLS, ROWS);
                g.cursor = Some((0, 0));
                let mut seed = 0x1234_5678u32;
                let mut random = |n: u32| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (seed >> 8) % n
                };
                let mut now = 0;
                let mut flash = false;
                for step in 0..600 {
                    flash ^= random(12) == 0;
                    r.set_flash(flash);
                    match random(5) {
                        0 | 1 => {
                            let attrs = [0, Attrs::BLINK, Attrs::BOLD, Attrs::UNDERLINE];
                            let cell = a(attrs[random(4) as usize]);
                            g.set(random(4) as u16, random(8) as u16, cell);
                        }
                        2 => scroll(&mut g, random(2) as usize, random(3).cast_signed() + 1),
                        3 => scroll(&mut g, 1, -random(3).cast_signed() - 1),
                        _ => g.cursor = Some((random(4) as u16, random(8) as u16)),
                    }
                    if random(10) == 0 {
                        now += BLINK_HALF_PERIOD_US;
                    }
                    // Draw a few rows per call until the state is shown.
                    let before = d.moves;
                    d.seen = 0;
                    loop {
                        now += 4;
                        d.now = now;
                        let mut left = 3;
                        let out = r.render_until(&mut g, &mut d, now, &mut || {
                            left -= 1;
                            left > 0
                        });
                        if out.done && !out.waiting {
                            break;
                        }
                    }
                    if d.moves > before {
                        assert_eq!(d.seen, 0, "{rotation:?} step {step}: drawn in sight");
                    }
                    let mut shadow = vec![Cell::default(); 32];
                    let mut one =
                        Renderer::new(fonts, rotation, size, COLS, ROWS, &mut shadow, &mut [])
                            .unwrap();
                    let mut fb = Fb::new(size.0, size.1);
                    g.damage.push(Damage::All);
                    one.set_flash(flash);
                    one.render(&mut g, &mut fb, now);
                    assert!(d.picture() == fb.px, "{rotation:?} step {step}");
                }
                assert!(d.moves > 100);
            }
        }
    }

    #[test]
    fn a_scroll_draws_only_new_rows() {
        let normal = font(false);
        let fonts = Fonts {
            normal: PackedFont::new(&normal).unwrap(),
            bold: None,
        };
        let mut shadow = vec![Cell::default(); 4 * 12 * 2];
        let (size, buffer) = ((16, 48), (16, 144));
        let mut r =
            Renderer::new(fonts, Rotation::R0, size, COLS, ROWS, &mut shadow, &mut []).unwrap();
        let mut d = Windowed::new(size, buffer);
        assert!(r.use_buffer(buffer, &mut d));
        assert_eq!(r.spare_rows(), Some(4));
        let mut g = Grid::new(COLS, ROWS);
        // Every row different, so a row in the wrong place is redrawn.
        let row = |g: &mut Grid, row: u16, n: usize| {
            for col in 0..COLS {
                let ch = if n >> col & 1 != 0 { 'A' } else { '-' };
                g.set(col, row, Cell { ch, ..a(0) });
            }
        };
        for n in 0..ROWS {
            row(&mut g, n, n as usize);
        }
        let mut now = 0;
        let mut writes = Vec::new();
        for n in 8..14 {
            d.fb.writes = 0;
            now += DELAY;
            d.now = now;
            assert!(r.render(&mut g, &mut d, now));
            writes.push(d.fb.writes / (COLS as usize * 6));
            scroll(&mut g, 0, 1);
            row(&mut g, 7, n);
        }
        // Both pages in full, then the two lines new since each page was
        // last drawn on, until its four spare rows run out.
        assert_eq!(writes[0], 8);
        assert_eq!(writes[1], 8);
        assert_eq!(writes[2..5], [2, 2, 2]);
        assert!(writes[5] > 2);
    }

    #[test]
    fn small_changes_stay_on_the_page() {
        let normal = font(false);
        let fonts = Fonts {
            normal: PackedFont::new(&normal).unwrap(),
            bold: None,
        };
        let mut shadow = vec![Cell::default(); 64];
        let (size, buffer) = ((16, 48), (16, 96));
        let mut r =
            Renderer::new(fonts, Rotation::R0, size, COLS, ROWS, &mut shadow, &mut []).unwrap();
        let mut d = Windowed::new(size, buffer);
        assert!(r.use_buffer(buffer, &mut d));
        let mut g = Grid::new(COLS, ROWS);
        // The page to draw on may still be seen: wait.
        let out = r.render_until(&mut g, &mut d, DELAY - 1, &mut || true);
        assert!(out.waiting && !out.drew);
        d.now = DELAY;
        assert!(r.render(&mut g, &mut d, DELAY));
        let moves = d.moves;
        // Right after a move, a typed character does not wait.
        g.set(0, 0, a(0));
        assert!(r.render(&mut g, &mut d, DELAY + 1));
        assert_eq!(d.moves, moves);
        assert_eq!(d.picture()[1], 0xffffff);
        // A window that no longer moves: drawing goes on in place.
        d.stuck = true;
        scroll(&mut g, 0, 1);
        g.set(3, 7, a(0));
        let now = 3 * DELAY;
        d.now = now;
        while !r.render_until(&mut g, &mut d, now, &mut || true).done {}
        assert_eq!(r.spare_rows(), None);
        assert_eq!(d.picture()[1], 0);
        assert_eq!(d.picture()[7 * 6 * 16 + 13], 0xffffff);
    }

    #[test]
    fn a_window_stuck_on_the_second_page_is_drawn_again_in_full() {
        let normal = font(false);
        let fonts = Fonts {
            normal: PackedFont::new(&normal).unwrap(),
            bold: None,
        };
        let mut shadow = vec![Cell::default(); 64];
        let (size, buffer) = ((16, 48), (16, 96));
        let mut r =
            Renderer::new(fonts, Rotation::R0, size, COLS, ROWS, &mut shadow, &mut []).unwrap();
        let mut d = Windowed::new(size, buffer);
        assert!(r.use_buffer(buffer, &mut d));
        let mut g = Grid::new(COLS, ROWS);
        g.set(0, 0, a(0));
        // The first move fails, so the second page stays.
        d.stuck = true;
        d.now = DELAY;
        while !r.render_until(&mut g, &mut d, DELAY, &mut || true).done {}
        let drawn = d.picture();
        // Something else draws over it, as the setup menu does.
        for y in 0..buffer.1 {
            d.write_span(0, y, &[0x0012_3456; 16]);
        }
        r.invalidate();
        while !r.render_until(&mut g, &mut d, DELAY, &mut || true).done {}
        assert_eq!(d.picture(), drawn);
    }

    #[test]
    fn a_buffer_too_small_for_two_pages_is_not_used() {
        let normal = font(false);
        let fonts = Fonts {
            normal: PackedFont::new(&normal).unwrap(),
            bold: None,
        };
        let size = (16, 48);
        for (cells, buffer, stuck) in [
            (64, (16, 95), false),
            (64, (32, 96), false),
            (63, (16, 96), false),
            (64, (16, 96), true),
        ] {
            let mut shadow = vec![Cell::default(); cells];
            let mut r =
                Renderer::new(fonts, Rotation::R0, size, COLS, ROWS, &mut shadow, &mut []).unwrap();
            let mut d = Windowed::new(size, buffer);
            d.stuck = stuck;
            assert!(!r.use_buffer(buffer, &mut d));
            r.render(&mut sample_large(), &mut d, 0);
            assert_eq!(d.picture()[1], 0xffffff, "drawn in the corner");
        }
    }

    fn sample_large() -> Grid {
        let mut g = Grid::new(COLS, ROWS);
        g.set(0, 0, a(0));
        g
    }
}
