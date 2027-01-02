//! The `alacritty_terminal` fork behind [`Screen`].

use alloc::rc::Rc;
use alloc::string::String;
use core::cell::RefCell;
use core::time::Duration;

use vts_alacritty::event::{Event, EventListener, WindowSize};
use vts_alacritty::grid::{Dimensions, Scroll};
use vts_alacritty::index::{Column, Line, Point, Side};
use vts_alacritty::selection::{Selection, SelectionRange, SelectionType};
use vts_alacritty::term::cell::Flags;
use vts_alacritty::term::color::Colors;
use vts_alacritty::term::{self, Config, Osc52, Term, TermDamage, TermMode};
use vts_alacritty::vte::ansi::{self, NamedColor, Processor, Timeout};
use vts_core::keyboard::KeyModes;
use vts_core::mousereport::{Encoding, MouseModes, Tracking};
use vts_core::mouseselect::{Place, Unit};
use vts_core::screen::{self, Color, Damage, Screen, Style, Theme};
use vts_core::{Cell, CursorShape, CursorStyle, Rgb};

use crate::reply::Replies;

/// Lines of scrollback kept by the engine.
const SCROLLBACK: usize = 1000;

/// Rows freed in one step. With combining marks in each cell a row takes long.
const FREE_ROWS: usize = 4;

/// The terminal engine: takes the host's bytes and knows what the screen shows.
pub struct Alacritty {
    term: Term<Listener>,
    parser: Processor<NoSync>,
    shared: Rc<RefCell<Shared>>,
    theme: Theme,
    /// The selection as [`Screen::take_damage`] has last seen it, which is what is drawn.
    selected: Option<SelectionRange>,
    /// The view stays at its text (see [`Alacritty::hold_view`]).
    held: bool,
    /// How far the view has moved itself, for [`Screen::take_scrolled`].
    moved: i32,
}

/// State the event listener writes and the adapter reads. The listener only
/// gets `&self`, hence the `RefCell`.
#[derive(Default)]
struct Shared {
    replies: Replies,
    /// Cell size in pixels, for text-area size reports (CSI 14 t).
    cell_px: (u16, u16),
    size: (u16, u16),
    /// For hosts that ask for a colour.
    theme: Theme,
    bell: bool,
    /// What the host has put into the clipboard (OSC 52).
    copied: Option<String>,
}

struct Listener(Rc<RefCell<Shared>>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let mut s = self.0.borrow_mut();
        match event {
            Event::PtyWrite(text) => s.replies.push(text.as_bytes()),
            Event::TextAreaSizeRequest(format) => {
                let text = format(WindowSize {
                    num_cols: s.size.0,
                    num_lines: s.size.1,
                    cell_width: s.cell_px.0,
                    cell_height: s.cell_px.1,
                });
                s.replies.push(text.as_bytes());
            }
            Event::ColorRequest(index, format) => {
                let c = match index {
                    0..=255 => s.theme.palette(index as u8),
                    257 => s.theme.background,
                    // The text's colour, and the cursor's: a cell in inverse.
                    _ => s.theme.foreground,
                };
                let text = format(ansi::Rgb {
                    r: c.r,
                    g: c.g,
                    b: c.b,
                });
                s.replies.push(text.as_bytes());
            }
            Event::Bell => s.bell = true,
            // There is one buffer for the clipboard and the selections of X11.
            Event::ClipboardStore(_, text) => s.copied = Some(text),
            // The title is read when it is needed; the rest is not used.
            _ => {}
        }
    }
}

/// Synchronized updates (mode 2026) are not buffered: everything is
/// processed at once, and the main loop draws no new picture until the
/// update ends ([`Screen::is_updating`], `vts_core::hold`).
#[derive(Default)]
struct NoSync;

impl Timeout for NoSync {
    fn set_timeout(&mut self, _: Duration) {}
    fn clear_timeout(&mut self) {}
    fn pending_timeout(&self) -> bool {
        false
    }
}

struct Size(u16, u16);

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.1 as usize
    }
    fn screen_lines(&self) -> usize {
        self.1 as usize
    }
    fn columns(&self) -> usize {
        self.0 as usize
    }
}

/// The engine's smallest screen: a wide character needs two columns
/// (`MIN_COLUMNS`); with one, writing one indexes past the row.
fn clamp_size(cols: u16, rows: u16) -> (u16, u16) {
    use vts_alacritty::term::{MIN_COLUMNS, MIN_SCREEN_LINES};
    (
        cols.max(MIN_COLUMNS as u16),
        rows.max(MIN_SCREEN_LINES as u16),
    )
}

/// `cursor` is the one that DECSCUSR 0 returns to; without `from_host` it is the only one.
fn config(cursor: CursorStyle, from_host: bool) -> Config {
    Config {
        scrolling_history: SCROLLBACK,
        // A host can fill the clipboard. It cannot read it, because what is there may come from
        // elsewhere.
        osc52: Osc52::OnlyCopy,
        default_cursor_style: ansi::CursorStyle {
            shape: match cursor.shape {
                CursorShape::Block => ansi::CursorShape::Block,
                CursorShape::Underline => ansi::CursorShape::Underline,
                CursorShape::Bar => ansi::CursorShape::Beam,
            },
            blinking: cursor.blinking,
        },
        cursor_from_host: from_host,
        ..Config::default()
    }
}

impl Alacritty {
    /// A screen of `cols` x `rows` cells; `cell_px` is the cell size in
    /// pixels (width, height), reported to hosts that ask.
    pub fn new(cols: u16, rows: u16, cell_px: (u16, u16)) -> Self {
        let (cols, rows) = clamp_size(cols, rows);
        let shared = Rc::new(RefCell::new(Shared {
            cell_px,
            size: (cols, rows),
            ..Default::default()
        }));
        let config = config(CursorStyle::default(), true);
        let term = Term::new(config, &Size(cols, rows), Listener(Rc::clone(&shared)));
        Alacritty {
            term,
            parser: Processor::new(),
            shared,
            theme: Theme::DEFAULT,
            selected: None,
            held: false,
            moved: 0,
        }
    }

    /// Other colours than the default ones. What has been drawn already does
    /// not count as changed ([`Screen::take_damage`]).
    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
        self.shared.borrow_mut().theme = theme;
    }

    /// Has the host sent a bell since the last call?
    pub fn take_bell(&mut self) -> bool {
        core::mem::take(&mut self.shared.borrow_mut().bell)
    }

    /// What the host has put into the clipboard since the last call. An empty text empties it.
    pub fn take_copied(&mut self) -> Option<String> {
        self.shared.borrow_mut().copied.take()
    }

    /// Begin a new selection. It follows its text when that scrolls, and goes away when it changes.
    pub fn select(&mut self, unit: Unit, place: Place) {
        let kind = match unit {
            Unit::Cells => SelectionType::Simple,
            Unit::Words => SelectionType::Semantic,
            Unit::Lines => SelectionType::Lines,
        };
        let (point, side) = self.point(place);
        self.term.selection = Some(Selection::new(kind, point, side));
    }

    /// The selection goes to this place now.
    pub fn select_to(&mut self, place: Place) {
        let (point, side) = self.point(place);
        if let Some(selection) = &mut self.term.selection {
            selection.update(point, side);
        }
    }

    /// The selected text, if there is any. A line comes without its end, so that pasting it into
    /// a shell does not run it.
    pub fn selected_text(&self) -> Option<String> {
        let mut text = self.term.selection_to_string()?;
        if text.ends_with('\n') {
            text.pop();
        }
        Some(text).filter(|t| !t.is_empty())
    }

    /// The selection has its first and its last cell whole, whatever half it was to end at.
    pub fn select_whole_cells(&mut self) {
        if let Some(selection) = &mut self.term.selection {
            selection.include_all();
        }
    }

    /// The alternate screen is shown, which has no scrollback.
    pub fn is_alternate(&self) -> bool {
        self.term.mode().contains(TermMode::ALT_SCREEN)
    }

    /// From now on the same text stays on the display when the host sends more, as long as the
    /// scrollback has room for it.
    pub fn hold_view(&mut self) {
        self.held = true;
        self.term.hold_display(true);
    }

    /// Show the end of the host's text again and stay there.
    pub fn release_view(&mut self) {
        self.moved = self.moved.saturating_add(self.view_offset());
        self.held = false;
        self.term.hold_display(false);
    }

    /// Show text from so many lines further up (negative: down), as far as there is any.
    pub fn scroll_view(&mut self, lines: i32) {
        let before = self.view_offset();
        self.term.scroll_display(Scroll::Delta(lines));
        self.moved = self.moved.saturating_add(before - self.view_offset());
    }

    /// How many lines the view is above the end of the host's text.
    pub fn view_lines(&self) -> usize {
        self.term.grid().display_offset()
    }

    /// Where the host's cursor is on the display, also if it is hidden.
    pub fn cursor_place(&self) -> Option<(u16, u16)> {
        let p = self.term.grid().cursor.point;
        let row = usize::try_from(p.line.0).ok()? + self.view_lines();
        let row = u16::try_from(row).ok().filter(|r| *r < self.size().1)?;
        Some((p.column.0 as u16, row))
    }

    fn view_offset(&self) -> i32 {
        i32::try_from(self.view_lines()).unwrap_or(i32::MAX)
    }

    /// The engine's line in a row of the display.
    fn line(&self, row: u16) -> Line {
        Line(i32::from(row) - self.view_offset())
    }

    fn point(&self, place: Place) -> (Point, Side) {
        let (cols, rows) = self.size();
        let (col, row) = place.at;
        let line = self.line(row.min(rows - 1));
        let side = if place.right { Side::Right } else { Side::Left };
        (Point::new(line, Column(col.min(cols - 1).into())), side)
    }

    /// The first and the last selected cell of a row. Of a wide character both.
    fn selected_cells(&self, range: Option<SelectionRange>, row: u16) -> Option<(u16, u16)> {
        let SelectionRange { start, end, .. } = range?;
        let line = self.line(row);
        let last = self.term.last_column();
        if line < start.line || line > end.line {
            return None;
        }
        // The screen may be narrower than it was.
        let mut from = if line == start.line {
            start.column.min(last)
        } else {
            Column(0)
        };
        let mut to = if line == end.line {
            end.column.min(last)
        } else {
            last
        };
        let cells = &self.term.grid()[line];
        if from.0 > 0 && cells[from].flags.contains(Flags::WIDE_CHAR_SPACER) {
            from -= 1;
        }
        if to < last && cells[to].flags.contains(Flags::WIDE_CHAR) {
            to += 1;
        }
        Some((from.0 as u16, to.0 as u16))
    }

    /// The window title that the host has set (OSC 0 and 2). It may have any characters in it,
    /// also ones that control a terminal. Hosts cannot ask for it: the answer would be typed into
    /// the program that runs there.
    pub fn title(&self) -> &str {
        self.term.title().unwrap_or_default()
    }

    /// The size of a cell in pixels has changed (another font).
    pub fn set_cell_px(&mut self, cell_px: (u16, u16)) {
        self.shared.borrow_mut().cell_px = cell_px;
    }

    /// The cursor until the host asks for another one, and what DECSCUSR 0 returns to. The
    /// default is the VT220's: a blinking block. Without `from_host` the host's wishes about its
    /// shape and blinking are kept but not shown.
    pub fn set_cursor(&mut self, cursor: CursorStyle, from_host: bool) {
        self.term.set_options(config(cursor, from_host));
    }

    /// The engine's grid, for tests that look past the `Screen` trait
    /// (scrollback, combining characters).
    #[cfg(test)]
    pub(crate) fn grid(&self) -> &vts_alacritty::Grid<term::cell::Cell> {
        self.term.grid()
    }

    /// Answers dropped because the reply queue was full.
    pub fn dropped_replies(&self) -> u64 {
        self.shared.borrow().replies.dropped
    }
}

fn color(c: ansi::Color, colors: &Colors) -> Color {
    let indexed = |i: usize| match colors[i] {
        Some(c) => Color::Rgb(Rgb {
            r: c.r,
            g: c.g,
            b: c.b,
        }),
        None if i < 256 => Color::Indexed(i as u8),
        None => Color::Default,
    };
    match c {
        ansi::Color::Spec(c) => Color::Rgb(Rgb {
            r: c.r,
            g: c.g,
            b: c.b,
        }),
        ansi::Color::Indexed(i) => indexed(i as usize),
        ansi::Color::Named(n) => match n {
            NamedColor::Foreground
            | NamedColor::Background
            | NamedColor::BrightForeground
            | NamedColor::DimForeground
            | NamedColor::Cursor => indexed(n as usize),
            // Dim colours are drawn at normal intensity for now.
            n if (n as usize) >= NamedColor::DimBlack as usize => {
                indexed(n as usize - NamedColor::DimBlack as usize)
            }
            n => indexed(n as usize),
        },
    }
}

/// The character to draw for a cell.
fn shown_char(c: &term::cell::Cell) -> char {
    let blank = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER | Flags::HIDDEN;
    // Tabs leave a '\t' in the cell they jump from (for copying text).
    if c.c == '\t' || c.flags.intersects(blank) {
        ' '
    } else {
        c.c
    }
}

impl Alacritty {
    /// A cell of the engine with its colours resolved for drawing.
    fn resolve(&self, c: &term::cell::Cell) -> Cell {
        // Curly, dotted and dashed underlines are drawn as single ones.
        let single =
            Flags::UNDERLINE | Flags::UNDERCURL | Flags::DOTTED_UNDERLINE | Flags::DASHED_UNDERLINE;
        let style = Style {
            bold: c.flags.contains(Flags::BOLD),
            dim: c.flags.contains(Flags::DIM),
            inverse: c.flags.contains(Flags::INVERSE),
            hidden: c.flags.contains(Flags::HIDDEN),
            underline: c.flags.intersects(single),
            double_underline: c.flags.contains(Flags::DOUBLE_UNDERLINE),
            strike: c.flags.contains(Flags::STRIKEOUT),
            blink: c.flags.contains(Flags::BLINK),
            reverse_screen: self.term.mode().contains(TermMode::REVERSE_SCREEN),
        };
        let colors = self.term.colors();
        let (fg, bg) = (color(c.fg, colors), color(c.bg, colors));
        screen::resolve(shown_char(c), fg, bg, style, &self.theme)
    }
}

impl Screen for Alacritty {
    fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
    }

    fn feed_to_update_end(&mut self, bytes: &[u8]) -> (usize, bool) {
        let mut used = 0;
        while used < bytes.len() {
            let updating = self.is_updating();
            used += self.parser.advance_to_sync(&mut self.term, &bytes[used..]);
            match (updating, self.is_updating()) {
                (true, false) => return (used, true),
                (false, true) => {}
                // After a sequence that was much work.
                _ => return (used, false),
            }
        }
        (used, false)
    }

    fn is_updating(&self) -> bool {
        self.term.mode().contains(TermMode::SYNC_UPDATE)
    }

    fn bracketed_paste(&self) -> bool {
        self.term.mode().contains(TermMode::BRACKETED_PASTE)
    }

    fn mouse_modes(&self) -> MouseModes {
        let mode = self.term.mode();
        MouseModes {
            tracking: if mode.contains(TermMode::MOUSE_MOTION) {
                Tracking::All
            } else if mode.contains(TermMode::MOUSE_DRAG) {
                Tracking::Drag
            } else if mode.contains(TermMode::MOUSE_REPORT_CLICK) {
                Tracking::Clicks
            } else {
                Tracking::Off
            },
            encoding: if mode.contains(TermMode::SGR_MOUSE) {
                Encoding::Sgr
            } else if mode.contains(TermMode::UTF8_MOUSE) {
                Encoding::Utf8
            } else {
                Encoding::Bytes
            },
            wheel_keys: mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL),
            app_cursor: mode.contains(TermMode::APP_CURSOR),
        }
    }

    fn end_update(&mut self) {
        self.term.end_sync_update();
    }

    fn size(&self) -> (u16, u16) {
        (self.term.columns() as u16, self.term.screen_lines() as u16)
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        let (cols, rows) = clamp_size(cols, rows);
        self.shared.borrow_mut().size = (cols, rows);
        self.term.resize(Size(cols, rows));
    }

    fn cell(&self, col: u16, row: u16) -> Cell {
        let (cols, rows) = self.size();
        if col >= cols || row >= rows {
            return Cell::default();
        }
        let c = &self.term.grid()[self.line(row)][Column(col as usize)];
        let cell = self.resolve(c);
        match self.selected_cells(self.selected, row) {
            Some((from, to)) if (from..=to).contains(&col) => cell.inverse(),
            _ => cell,
        }
    }

    fn cells(&self, col: u16, row: u16, out: &mut [Cell]) {
        let (cols, rows) = self.size();
        let n = out.len().min(cols.saturating_sub(col) as usize);
        let (inside, outside) = out.split_at_mut(if row < rows { n } else { 0 });
        outside.fill(Cell::default());
        if inside.is_empty() {
            return;
        }
        let from = Column(col as usize);
        let line = &self.term.grid()[self.line(row)][from..from + inside.len()];
        // Neighbours mostly share colours and flags: resolve those only
        // when they change, and take the last result otherwise.
        let mut last = &line[0];
        let mut resolved = self.resolve(last);
        for (c, out) in line.iter().zip(inside.iter_mut()) {
            if c.fg != last.fg || c.bg != last.bg || c.flags != last.flags {
                resolved = self.resolve(c);
                last = c;
            }
            *out = Cell {
                ch: shown_char(c),
                ..resolved
            };
        }
        if let Some((from, to)) = self.selected_cells(self.selected, row) {
            for (_, cell) in (col..).zip(inside).filter(|(c, _)| (from..=to).contains(c)) {
                *cell = cell.inverse();
            }
        }
    }

    fn take_damage(&mut self, mark: &mut dyn FnMut(Damage)) {
        match self.term.damage() {
            TermDamage::Full => mark(Damage::All),
            TermDamage::Partial(lines) => {
                for d in lines {
                    mark(Damage::Span {
                        row: d.line as u16,
                        left: d.left as u16,
                        right: d.right as u16,
                    });
                }
            }
        }
        self.term.reset_damage();
        let selection = self.term.selection.as_ref();
        let now = selection.and_then(|s| s.to_range(&self.term));
        if now == self.selected {
            return;
        }
        // Where text has scrolled, everything is damaged already.
        for row in 0..self.size().1 {
            let was = self.selected_cells(self.selected, row);
            let is = self.selected_cells(now, row);
            if was != is {
                for (left, right) in [was, is].into_iter().flatten() {
                    mark(Damage::Span { row, left, right });
                }
            }
        }
        self.selected = now;
    }

    fn take_scrolled(&mut self) -> i32 {
        // Text that moves below a view that stays does not move the picture.
        let scrolled = self.term.take_scrolled();
        let moved = core::mem::take(&mut self.moved);
        if self.held {
            moved
        } else {
            moved.saturating_add(scrolled)
        }
    }

    fn background(&self) -> Rgb {
        let bg = color(
            ansi::Color::Named(NamedColor::Background),
            self.term.colors(),
        );
        let style = Style {
            reverse_screen: self.term.mode().contains(TermMode::REVERSE_SCREEN),
            ..Style::default()
        };
        screen::resolve(' ', Color::Default, bg, style, &self.theme).bg
    }

    fn cursor(&self) -> Option<(u16, u16)> {
        if !self.term.mode().contains(TermMode::SHOW_CURSOR) {
            return None;
        }
        self.cursor_place()
    }

    fn cursor_style(&self) -> CursorStyle {
        let style = self.term.cursor_style();
        let shape = match style.shape {
            ansi::CursorShape::Underline => CursorShape::Underline,
            ansi::CursorShape::Beam => CursorShape::Bar,
            // Hollow and hidden come only from the vi mode, which is not
            // used.
            _ => CursorShape::Block,
        };
        CursorStyle {
            shape,
            blinking: style.blinking,
        }
    }

    fn key_modes(&self) -> KeyModes {
        KeyModes {
            app_cursor: self.term.mode().contains(TermMode::APP_CURSOR),
            newline: self.term.mode().contains(TermMode::LINE_FEED_NEW_LINE),
        }
    }

    fn take_reply(&mut self, buf: &mut [u8]) -> usize {
        self.shared.borrow_mut().replies.take(buf)
    }

    fn scrollback_lines(&self) -> usize {
        self.term.history_lines()
    }

    fn free_dropped(&mut self) -> bool {
        self.term.free_dropped(FREE_ROWS)
    }

    fn drop_scrollback(&mut self, lines: usize) -> usize {
        self.term.drop_history(lines)
    }
}
