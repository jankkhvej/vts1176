//! Shows a keyboard layout switch at the right end of the screen's last
//! row: the new layout's name for a second, or, while GUI is held, the list
//! to choose from.
//!
//! The bar is drawn over the screen and is never part of it: [`Overlay`]
//! gives the renderer the screen's cells with the bar's in place of those
//! below. When the bar goes, the screen's own cells are drawn again.

use crate::keyboard::{KeyEncoder, KeyModes, Layout, MAX_LAYOUTS};
use crate::screen::{Damage, Screen, palette};
use crate::{Attrs, Cell, CursorStyle, Rgb};

/// How long the name stays after a switch.
pub const NAME_US: u64 = 1_000_000;
/// Only the name is shown when GUI is held no longer than this, so a tap
/// does not flash the whole list.
pub const LIST_DELAY_US: u64 = 200_000;

/// A name (two letters) with a space on each side.
const NAME_CELLS: usize = 4;
const MAX_CELLS: usize = MAX_LAYOUTS * NAME_CELLS;

/// A switch in progress, as last seen.
#[derive(Clone, Copy)]
struct Choosing {
    since: u64,
    at: usize,
    /// The whole list is shown.
    list: bool,
}

/// The names of the layouts, shown for a moment when they change.
pub struct LayoutBar {
    cells: [Cell; MAX_CELLS],
    len: usize,
    /// The widest the bar was since the renderer last asked what changed;
    /// 0 if nothing did.
    changed: usize,
    /// The active layout, as last seen.
    layout: Option<Layout>,
    choosing: Option<Choosing>,
    hide_at: Option<u64>,
}

impl Default for LayoutBar {
    fn default() -> Self {
        LayoutBar {
            cells: [Cell::default(); MAX_CELLS],
            len: 0,
            changed: 0,
            layout: None,
            choosing: None,
            hide_at: None,
        }
    }
}

impl LayoutBar {
    /// Follow the encoder. Call after its key events, and at least a few
    /// times a second. The layout at the first call is not announced.
    pub fn update(&mut self, now_us: u64, keys: &KeyEncoder) {
        let mut cells = [Cell::default(); MAX_CELLS];
        let mut len = 0;
        if let Some((layouts, at)) = keys.choosing() {
            let mut c = self.choosing.unwrap_or(Choosing {
                since: now_us,
                at,
                list: false,
            });
            c.list |= c.at != at || now_us >= c.since + LIST_DELAY_US;
            c.at = at;
            self.choosing = Some(c);
            self.hide_at = None;
            for (i, layout) in layouts.enumerate() {
                if c.list || i == at {
                    len = put(&mut cells, len, layout, i == at);
                }
            }
        } else {
            let switched = self.layout.is_some_and(|l| l != keys.layout());
            // A list left where it began just closes, as with Escape.
            if switched {
                self.hide_at = Some(now_us + NAME_US);
            }
            self.choosing = None;
            self.layout = Some(keys.layout());
            if self.hide_at.is_some_and(|t| now_us < t) {
                len = put(&mut cells, 0, keys.layout(), true);
            } else {
                self.hide_at = None;
            }
        }
        if cells[..len] != self.cells[..self.len] {
            self.changed = self.changed.max(self.len).max(len);
            (self.cells, self.len) = (cells, len);
        }
    }

    /// The screen with the bar over it.
    pub fn over<'a>(&'a mut self, screen: &'a mut dyn Screen) -> Overlay<'a> {
        Overlay { bar: self, screen }
    }
}

/// Add a layout's name. White on blue stands out on a dark screen as well
/// as on the light or green status lines of other programs.
fn put(cells: &mut [Cell; MAX_CELLS], len: usize, layout: Layout, chosen: bool) -> usize {
    let (fg, bg, attrs) = if chosen {
        (palette(231), palette(25), Attrs(Attrs::BOLD))
    } else {
        (palette(250), palette(237), Attrs::default())
    };
    let name = [" ", layout.code(), " "];
    let mut end = len;
    for ch in name.iter().flat_map(|s| s.chars()) {
        if let Some(cell) = cells.get_mut(end) {
            *cell = Cell { ch, fg, bg, attrs };
            end += 1;
        }
    }
    end
}

/// A [`Screen`] with a [`LayoutBar`] over its last row.
pub struct Overlay<'a> {
    bar: &'a mut LayoutBar,
    screen: &'a mut dyn Screen,
}

impl Overlay<'_> {
    /// The bar's cell at a position of the screen, if it is there. A
    /// screen narrower than the bar shows its right end.
    fn bar_cell(&self, col: u16, row: u16) -> Option<Cell> {
        let (cols, rows) = self.screen.size();
        if row + 1 != rows || col >= cols {
            return None;
        }
        let from_right = usize::from(cols - col);
        let i = self.bar.len.checked_sub(from_right)?;
        Some(self.bar.cells[i])
    }
}

impl Screen for Overlay<'_> {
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
        self.bar_cell(col, row)
            .unwrap_or_else(|| self.screen.cell(col, row))
    }

    fn cells(&self, col: u16, row: u16, out: &mut [Cell]) {
        self.screen.cells(col, row, out);
        if self.bar.len > 0 && row + 1 == self.screen.size().1 {
            for (i, cell) in out.iter_mut().enumerate() {
                if let Some(c) = self.bar_cell(col.saturating_add(i as u16), row) {
                    *cell = c;
                }
            }
        }
    }

    fn take_damage(&mut self, mark: &mut dyn FnMut(Damage)) {
        self.screen.take_damage(mark);
        let changed = core::mem::take(&mut self.bar.changed) as u16;
        let (cols, rows) = self.screen.size();
        if changed > 0 {
            mark(Damage::Span {
                row: rows - 1,
                left: cols.saturating_sub(changed),
                right: cols - 1,
            });
        }
    }

    fn take_scrolled(&mut self) -> i32 {
        self.screen.take_scrolled()
    }

    fn background(&self) -> Rgb {
        self.screen.background()
    }

    /// The bar covers the cursor.
    fn cursor(&self) -> Option<(u16, u16)> {
        self.screen
            .cursor()
            .filter(|&(col, row)| self.bar_cell(col, row).is_none())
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
    use crate::keyboard::{SwitchKey, usage};
    use crate::{KeyEvent, Modifiers};
    use alloc::string::String;
    use alloc::vec::Vec;

    /// A screen full of dots.
    struct Dots(u16, u16);

    impl Screen for Dots {
        fn feed(&mut self, _: &[u8]) {}
        fn size(&self) -> (u16, u16) {
            (self.0, self.1)
        }
        fn resize(&mut self, _: u16, _: u16) {}
        fn cell(&self, _: u16, _: u16) -> Cell {
            Cell {
                ch: '.',
                ..Cell::default()
            }
        }
        fn take_damage(&mut self, _: &mut dyn FnMut(Damage)) {}
        fn background(&self) -> Rgb {
            Rgb::default()
        }
        fn cursor(&self) -> Option<(u16, u16)> {
            Some((self.0 - 1, self.1 - 1))
        }
        fn key_modes(&self) -> KeyModes {
            KeyModes::default()
        }
        fn take_reply(&mut self, _: &mut [u8]) -> usize {
            0
        }
    }

    struct Test {
        keys: KeyEncoder,
        bar: LayoutBar,
        screen: Dots,
    }

    impl Test {
        fn new(cols: u16) -> Test {
            let mut t = Test {
                keys: KeyEncoder::new(&Layout::ALL, SwitchKey::GuiSpace),
                bar: LayoutBar::default(),
                screen: Dots(cols, 2),
            };
            t.at(0);
            t
        }

        fn key(&mut self, usage: u8, pressed: bool, modifiers: u8) {
            let ev = KeyEvent {
                usage,
                pressed,
                modifiers: Modifiers(modifiers),
            };
            self.keys.encode(&ev, KeyModes::default());
        }

        fn space(&mut self) {
            self.key(usage::SPACE, true, Modifiers::LEFT_GUI);
            self.key(usage::SPACE, false, Modifiers::LEFT_GUI);
        }

        fn gui_up(&mut self) {
            self.key(usage::LEFT_GUI, false, 0);
        }

        /// The last row at `now`, chosen name in brackets.
        fn at(&mut self, now: u64) -> String {
            self.bar.update(now, &self.keys);
            let (cols, rows) = self.screen.size();
            let over = self.bar.over(&mut self.screen);
            let mut row = Vec::new();
            row.resize(usize::from(cols), Cell::default());
            over.cells(0, rows - 1, &mut row);
            for (i, c) in row.iter().enumerate() {
                assert_eq!(*c, over.cell(i as u16, rows - 1));
                assert_eq!(over.cell(i as u16, 0).ch, '.');
            }
            let covered = row.last().is_some_and(|c| c.ch != '.');
            assert_eq!(over.cursor().is_none(), covered);
            let mark = |c: &Cell| match (c.ch, c.attrs.has(Attrs::BOLD)) {
                (' ', true) => '|',
                (ch, _) => ch,
            };
            row.iter().map(mark).collect()
        }

        fn damage(&mut self) -> Vec<Damage> {
            let mut out = Vec::new();
            let mut over = self.bar.over(&mut self.screen);
            over.take_damage(&mut |d| out.push(d));
            out
        }
    }

    #[test]
    fn a_tap_shows_the_name_for_a_second() {
        let mut t = Test::new(20);
        assert_eq!(t.at(5), "....................");
        assert!(t.damage().is_empty());
        t.space();
        assert_eq!(t.at(10), "................|uk|");
        let span = |left| Damage::Span {
            row: 1,
            left,
            right: 19,
        };
        assert_eq!(t.damage(), [span(16)]);
        t.gui_up();
        assert_eq!(t.at(20), "................|uk|");
        assert!(t.damage().is_empty());
        assert_eq!(t.at(20 + NAME_US - 1), "................|uk|");
        assert_eq!(t.at(20 + NAME_US), "....................");
        assert_eq!(t.damage(), [span(16)]);
    }

    #[test]
    fn holding_gui_shows_the_list() {
        let mut t = Test::new(20);
        t.space();
        t.at(0);
        t.damage();
        assert_eq!(t.at(LIST_DELAY_US), ".... us |uk| ua  pl ");
        // Straight away with a second Space, the last used first.
        t.space();
        t.gui_up();
        t.at(LIST_DELAY_US + 1);
        t.space();
        assert_eq!(t.at(LIST_DELAY_US + 2), "................|us|");
        t.space();
        assert_eq!(t.at(LIST_DELAY_US + 3), ".... ua  us |uk| pl ");
        t.gui_up();
        assert_eq!(t.at(LIST_DELAY_US + 4), "................|uk|");
        // The list was there in between: all of it is drawn again.
        let left = 4;
        assert!(matches!(t.damage()[..], [Damage::Span { left: l, .. }] if l == left));
    }

    #[test]
    fn escape_closes_the_list_at_once() {
        let mut t = Test::new(20);
        t.space();
        t.at(LIST_DELAY_US);
        t.key(usage::ESCAPE, true, Modifiers::LEFT_GUI);
        assert_eq!(t.at(LIST_DELAY_US + 1), "....................");
        t.gui_up();
        assert_eq!(t.at(LIST_DELAY_US + 2), "....................");
    }

    #[test]
    fn narrow_screens_cut_the_bar() {
        let mut t = Test::new(6);
        t.space();
        t.at(0);
        assert_eq!(t.at(LIST_DELAY_US), "a  pl ");
        let whole = Damage::Span {
            row: 1,
            left: 0,
            right: 5,
        };
        assert_eq!(t.damage(), [whole]);
        assert_eq!(Test::new(1).at(0), ".");
    }
}
