//! Looking at what has scrolled away, and copying text with the keyboard.
//!
//! Shift+Page Up and the wheel look back, as in xterm: the first other key goes back to the end
//! and to the host. In copy mode the arrows move a cursor of its own through the screen and the
//! scrollback, Space begins a selection, Enter copies it and Escape leaves.
//!
//! A text with line ends is pasted only after a question, unless the program on the host can tell
//! what is pasted: a shell would run the lines, and what is with the host cannot be taken back.
//!
//! The host goes on meanwhile. What is looked at stays where it is as long as the scrollback has
//! room for it.

use alloc::format;
use alloc::string::String;

use vts_core::layer::Layer;
use vts_core::mouseselect::{Place, Unit};
use vts_core::screen::{Damage, Screen, palette};
use vts_core::{Attrs, Cell};

use crate::Alacritty;

/// Lines for a notch of the wheel.
const WHEEL_LINES: i32 = 3;
/// The longest notice, in cells.
const NOTICE: usize = 80;
const LINE_ENDS: [char; 2] = ['\r', '\n'];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    /// The screen as the host has it.
    #[default]
    Off,
    /// Looking back.
    Back,
    /// Copy mode.
    Copy,
}

/// What became of a key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    /// It is for the host.
    Host,
    /// It was for the view.
    Taken,
    /// It has copied this text.
    Copied(String),
    /// It was the yes to pasting this text.
    Paste(String),
}

/// What the terminal shows of its screen and scrollback.
#[derive(Default)]
pub struct View {
    mode: Mode,
    /// Copy mode's cursor: column and row on the display.
    cursor: (u16, u16),
    selecting: bool,
    /// The alternate screen was shown when the view was opened.
    alt: bool,
    /// The text that the user is asked about, and how many lines it has. Kept here, because the
    /// host can change the clipboard before the answer.
    question: Option<(String, usize)>,
    notice: Notice,
}

/// A line of text at the right end of the first row, or of the last one.
struct Notice {
    cells: [Cell; NOTICE],
    len: usize,
    below: bool,
    /// Where the renderer knows it: cells and row.
    drawn: Option<(u16, u16)>,
    changed: bool,
}

impl Default for Notice {
    fn default() -> Self {
        Notice {
            cells: [Cell::default(); NOTICE],
            len: 0,
            below: false,
            drawn: None,
            changed: false,
        }
    }
}

impl View {
    /// Something else than the end of the host's text may be shown, or copy mode is on.
    pub fn is_open(&self) -> bool {
        self.mode != Mode::Off
    }

    /// Copy mode is on, so all keys are for [`typed`](Self::typed) and have to come as without
    /// modes of the host.
    pub fn is_copying(&self) -> bool {
        self.mode == Mode::Copy
    }

    /// Copy mode, from what is shown now.
    pub fn copy(&mut self, screen: &mut Alacritty) {
        if self.mode == Mode::Copy {
            return;
        }
        let (cols, rows) = screen.size();
        // Where the host's cursor is, if it is to be seen, else in the last row.
        self.cursor = screen
            .cursor_place()
            .map_or((0, rows - 1), |(col, row)| (col.min(cols - 1), row));
        self.open(Mode::Copy, screen);
    }

    fn open(&mut self, mode: Mode, screen: &mut Alacritty) {
        if self.mode == Mode::Off {
            self.alt = screen.is_alternate();
            screen.hold_view();
        }
        self.mode = mode;
        self.selecting = false;
        self.question = None;
    }

    /// Before a text is pasted, which ends looking back. True: go on. False: the user is asked
    /// first, because each line end would be an Enter for the program on the host.
    pub fn may_paste(&mut self, text: &str, screen: &mut Alacritty) -> bool {
        self.close(screen);
        let ask = text.contains(LINE_ENDS) && !screen.bracketed_paste();
        self.question = ask.then(|| (String::from(text), lines(text)));
        !ask
    }

    /// A question waits for its answer.
    pub fn is_asking(&self) -> bool {
        self.question.is_some()
    }

    /// The session is over, and the question with it.
    pub fn drop_question(&mut self) {
        self.question = None;
    }

    /// Back to the end of the host's text, without a question. A selection stays.
    pub fn close(&mut self, screen: &mut Alacritty) {
        self.question = None;
        if self.is_open() {
            screen.release_view();
            (self.mode, self.selecting) = (Mode::Off, false);
        }
    }

    /// The host has sent something. If its program has changed to the other screen, there is
    /// nothing left to look at.
    pub fn follow(&mut self, screen: &mut Alacritty) -> bool {
        let close = self.is_open() && screen.is_alternate() != self.alt;
        if close {
            self.close(screen);
        }
        close
    }

    /// The wheel was turned, up if positive.
    pub fn wheel(&mut self, notches: i16, screen: &mut Alacritty) {
        self.look(i32::from(notches) * WHEEL_LINES, screen);
        self.extend(screen);
    }

    /// Scroll back by so many lines. Only copy mode stays when the end is reached.
    fn look(&mut self, lines: i32, screen: &mut Alacritty) {
        if self.mode == Mode::Off {
            if lines <= 0 || screen.is_alternate() || screen.scrollback_lines() == 0 {
                return;
            }
            self.open(Mode::Back, screen);
        }
        screen.scroll_view(lines);
        if self.mode == Mode::Back && lines < 0 && screen.view_lines() == 0 {
            self.close(screen);
        }
    }

    /// A key, as the bytes for a host that has set no modes.
    pub fn typed(&mut self, key: &[u8], screen: &mut Alacritty) -> Key {
        if let Some((text, _)) = self.question.take() {
            // The key at the place of Y or N on the Ukrainian layout, too.
            match core::str::from_utf8(key) {
                Ok("y" | "Y" | "н" | "Н") => return Key::Paste(text),
                Ok("n" | "N" | "т" | "Т" | "\x1b") => return Key::Taken,
                // Whoever types on has not meant to paste. Nothing of that is lost.
                _ => {}
            }
        }
        let page = i32::from(screen.size().1.saturating_sub(1).max(1));
        if self.mode != Mode::Copy {
            match key {
                // On the alternate screen there is no scrollback, so these are the program's.
                b"\x1b[5;2~" if !screen.is_alternate() => self.look(page, screen),
                b"\x1b[6;2~" if !screen.is_alternate() => self.look(-page, screen),
                b"\x1b" if self.is_open() => self.close(screen),
                _ => {
                    self.close(screen);
                    return Key::Host;
                }
            }
            return Key::Taken;
        }
        let last = screen.size().0 - 1;
        match key {
            b"\x1b[A" => self.move_by(-1, screen),
            b"\x1b[B" => self.move_by(1, screen),
            b"\x1b[C" => self.cursor.0 = (self.cursor.0 + 1).min(last),
            b"\x1b[D" => self.cursor.0 = self.cursor.0.saturating_sub(1),
            b"\x1b[H" => self.cursor.0 = 0,
            b"\x1b[F" => self.cursor.0 = last,
            b"\x1b[5~" | b"\x1b[5;2~" => self.move_by(-page, screen),
            b"\x1b[6~" | b"\x1b[6;2~" => self.move_by(page, screen),
            // To the first line of the scrollback and to the end.
            b"\x1b[1;5H" => {
                self.move_by(i32::MIN / 2, screen);
                self.cursor.0 = 0;
            }
            b"\x1b[1;5F" => self.move_by(i32::MAX / 2, screen),
            b" " => {
                screen.select(Unit::Cells, self.place());
                self.selecting = true;
            }
            b"\r" => {
                let text = self.selecting.then(|| screen.selected_text()).flatten();
                self.close(screen);
                return text.map_or(Key::Taken, Key::Copied);
            }
            b"\x1b" | b"\x03" => {
                self.close(screen);
                return Key::Taken;
            }
            _ => {}
        }
        self.extend(screen);
        Key::Taken
    }

    fn place(&self) -> Place {
        Place {
            at: self.cursor,
            right: false,
        }
    }

    /// The selection goes to the cursor, whose cell is a part of it.
    fn extend(&mut self, screen: &mut Alacritty) {
        if self.selecting {
            screen.select_to(self.place());
            screen.select_whole_cells();
        }
    }

    /// Move the cursor up (negative) or down, and the view where the display ends.
    fn move_by(&mut self, lines: i32, screen: &mut Alacritty) {
        let last = i32::from(screen.size().1 - 1);
        let to = i32::from(self.cursor.1) + lines;
        let row = to.clamp(0, last);
        screen.scroll_view(row - to);
        self.cursor.1 = u16::try_from(row).unwrap_or(0);
    }

    /// Bring the notice up to date: how far back this is, and in copy mode what the keys do
    /// (`keys`), or the question before pasting (`ask`). Before each picture.
    pub fn update(&mut self, screen: &Alacritty, keys: &str, ask: &str) {
        if let Some((_, lines)) = &self.question {
            let below = screen.cursor().is_some_and(|(_, row)| row == 0);
            self.notice.set(&format!(" {ask} {lines} "), below);
            return;
        }
        let position = format!(" {}/{} ", screen.view_lines(), screen.scrollback_lines());
        let text = match self.mode {
            Mode::Off => String::new(),
            Mode::Back => position,
            Mode::Copy => {
                let all = format!("{position} {keys} ");
                let room = usize::from(screen.size().0).min(NOTICE);
                if all.chars().count() <= room {
                    all
                } else {
                    position
                }
            }
        };
        // Not over the cursor.
        let below = self.mode == Mode::Copy && self.cursor.1 == 0;
        self.notice.set(&text, below);
    }
}

/// How many lines a text has. As it is pasted, CR LF is one line end.
fn lines(text: &str) -> usize {
    let ends = text.matches(LINE_ENDS).count() - text.matches("\r\n").count();
    ends + usize::from(!text.ends_with(LINE_ENDS))
}

impl Notice {
    fn set(&mut self, text: &str, below: bool) {
        let mut cells = [Cell::default(); NOTICE];
        let mut len = 0;
        for (cell, ch) in cells.iter_mut().zip(text.chars()) {
            *cell = Cell {
                ch,
                fg: palette(231),
                bg: palette(25),
                attrs: Attrs(Attrs::BOLD),
            };
            len += 1;
        }
        self.changed |= (&cells, len, below) != (&self.cells, self.len, self.below);
        (self.cells, self.len, self.below) = (cells, len, below);
    }

    fn row(&self, rows: u16) -> u16 {
        if self.below { rows - 1 } else { 0 }
    }

    /// The notice's cell at a position of the screen.
    fn cell(&self, (cols, rows): (u16, u16), col: u16, row: u16) -> Option<Cell> {
        if row != self.row(rows) {
            return None;
        }
        let from_right = usize::from(cols.checked_sub(col)?);
        let at = self.len.checked_sub(from_right)?;
        self.cells.get(..self.len)?.get(at).copied()
    }
}

impl Layer for View {
    fn draw(&self, size: (u16, u16), col: u16, row: u16, cells: &mut [Cell]) {
        if self.notice.len == 0 || row != self.notice.row(size.1) {
            return;
        }
        for (col, cell) in (col..).zip(cells) {
            if let Some(c) = self.notice.cell(size, col, row) {
                *cell = c;
            }
        }
    }

    fn take_damage(&mut self, (cols, rows): (u16, u16), mark: &mut dyn FnMut(Damage)) {
        if !core::mem::take(&mut self.notice.changed) {
            return;
        }
        let len = u16::try_from(self.notice.len).unwrap_or(cols).min(cols);
        let now = (len > 0).then_some((len, self.notice.row(rows)));
        for (len, row) in [self.notice.drawn, now].into_iter().flatten() {
            if row < rows {
                mark(Damage::Span {
                    row,
                    left: cols.saturating_sub(len),
                    right: cols - 1,
                });
            }
        }
        self.notice.drawn = now;
    }

    fn cursor(&self, size: (u16, u16), below: Option<(u16, u16)>) -> Option<(u16, u16)> {
        if self.mode == Mode::Copy {
            return Some(self.cursor);
        }
        below.filter(|&(col, row)| self.notice.cell(size, col, row).is_none())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    /// Six rows, the last lines of `lines` numbered ones, and the cursor below them.
    fn engine(lines: u32) -> Alacritty {
        let mut s = Alacritty::new(50, 6, (8, 16));
        for i in 1..=lines {
            s.feed(format!("{i}\r\n").as_bytes());
        }
        s
    }

    /// The first rows as they are drawn, without the notice in the first one.
    fn rows(s: &Alacritty) -> Vec<String> {
        let row = |row| (0..10).map(|col| s.cell(col, row).ch).collect::<String>();
        (0..6).map(|r| String::from(row(r).trim_end())).collect()
    }

    /// Give several keys, none of which is for the host or copies.
    fn take(v: &mut View, s: &mut Alacritty, keys: &[&[u8]]) {
        for key in keys {
            assert_eq!(v.typed(key, s), Key::Taken, "{key:?}");
        }
    }

    const UP: &[u8] = b"\x1b[A";
    const DOWN: &[u8] = b"\x1b[B";
    const RIGHT: &[u8] = b"\x1b[C";
    const LEFT: &[u8] = b"\x1b[D";
    const HOME: &[u8] = b"\x1b[H";
    const END: &[u8] = b"\x1b[F";
    const PAGE_UP: &[u8] = b"\x1b[5~";
    const PAGE_DOWN: &[u8] = b"\x1b[6~";
    const BACK: &[u8] = b"\x1b[5;2~";
    const FORTH: &[u8] = b"\x1b[6;2~";
    const TOP: &[u8] = b"\x1b[1;5H";
    const BOTTOM: &[u8] = b"\x1b[1;5F";

    #[test]
    fn looking_back() {
        let (mut s, mut v) = (engine(20), View::default());
        assert_eq!(rows(&s), ["16", "17", "18", "19", "20", ""]);
        take(&mut v, &mut s, &[BACK]);
        assert_eq!(rows(&s), ["11", "12", "13", "14", "15", "16"]);
        // The host goes on, and the text stays.
        s.feed(b"21\r\n22\r\n");
        assert_eq!(rows(&s)[0], "11");
        take(&mut v, &mut s, &[BACK, BACK, BACK]);
        assert_eq!(rows(&s)[0], "1");
        take(&mut v, &mut s, &[FORTH]);
        assert_eq!(rows(&s)[0], "6");
        // Any other key goes to the host, and the view to the end.
        assert_eq!(v.typed(b"a", &mut s), Key::Host);
        assert!(!v.is_open());
        assert_eq!(rows(&s), ["18", "19", "20", "21", "22", ""]);

        take(&mut v, &mut s, &[BACK, b"\x1b"]);
        assert!(!v.is_open());
        assert_eq!(v.typed(b"\x1b", &mut s), Key::Host);
        // At the end it closes itself.
        take(&mut v, &mut s, &[BACK, FORTH]);
        assert!(!v.is_open());
        s.feed(b"23\r\n");
        assert_eq!(rows(&s)[0], "19");
    }

    #[test]
    fn the_wheel() {
        let (mut s, mut v) = (engine(20), View::default());
        v.wheel(-1, &mut s);
        assert!(!v.is_open());
        v.wheel(2, &mut s);
        assert_eq!(rows(&s)[0], "10");
        v.wheel(-1, &mut s);
        assert_eq!(rows(&s)[0], "13");
        v.wheel(-5, &mut s);
        assert!(!v.is_open());
        // In copy mode the end is no reason to leave.
        v.copy(&mut s);
        v.wheel(-1, &mut s);
        assert!(v.is_copying());
    }

    #[test]
    fn nothing_to_look_back_at() {
        let (mut s, mut v) = (engine(3), View::default());
        for key in [BACK, FORTH] {
            take(&mut v, &mut s, &[key]);
            assert!(!v.is_open());
        }
        // The programs of the alternate screen get these keys.
        let mut s = engine(20);
        s.feed(b"\x1b[?1049h");
        v.wheel(1, &mut s);
        assert!(!v.is_open());
        assert_eq!(v.typed(BACK, &mut s), Key::Host);
        assert_eq!(v.typed(FORTH, &mut s), Key::Host);
        assert!(!v.is_open());
    }

    fn copied(v: &mut View, s: &mut Alacritty, keys: &[&[u8]]) -> String {
        v.copy(s);
        take(v, s, keys);
        let key = v.typed(b"\r", s);
        assert!(!v.is_open());
        match key {
            Key::Copied(text) => text,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn copying() {
        let (mut s, mut v) = (engine(20), View::default());
        s.feed(b"\x1b[1;1Hone two\x1b[2;1Hthree\x1b[1;5H");
        let space = b" ";
        // From the host's cursor on. The cell under the cursor is a part of it.
        assert_eq!(copied(&mut v, &mut s, &[space]), "t");
        assert_eq!(copied(&mut v, &mut s, &[space, RIGHT, RIGHT]), "two");
        assert_eq!(copied(&mut v, &mut s, &[space, LEFT, LEFT]), "e t");
        assert_eq!(copied(&mut v, &mut s, &[space, DOWN]), "two\nthree");
        assert_eq!(copied(&mut v, &mut s, &[HOME, space, END]), "one two");
        // Space again begins anew.
        assert_eq!(copied(&mut v, &mut s, &[space, HOME, space]), "o");
        // Into the scrollback and back.
        assert_eq!(copied(&mut v, &mut s, &[UP, HOME, space, END]), "15");
        assert_eq!(copied(&mut v, &mut s, &[TOP, space, DOWN, END]), "1\n2");
        let all = [PAGE_UP, PAGE_DOWN, HOME, space, END];
        assert_eq!(copied(&mut v, &mut s, &all), "one two");
        assert_eq!(
            copied(&mut v, &mut s, &[BOTTOM, UP, HOME, space, END]),
            "20"
        );

        // Without a selection there is nothing to copy. An old one is not meant.
        v.copy(&mut s);
        assert_eq!(v.typed(b"\r", &mut s), Key::Taken);
        assert!(!v.is_open());
        v.copy(&mut s);
        take(&mut v, &mut s, &[b"x", b"\t", b"\x1bOP", space, b"\x1b"]);
        assert!(!v.is_open());
    }

    #[test]
    fn the_host_goes_on_while_text_is_copied() {
        let (mut s, mut v) = (engine(20), View::default());
        v.copy(&mut s);
        take(&mut v, &mut s, &[UP, b" "]);
        s.feed(b"21\r\n22\r\n");
        v.follow(&mut s);
        assert_eq!(rows(&s), ["16", "17", "18", "19", "20", "21"]);
        take(&mut v, &mut s, &[END]);
        assert_eq!(v.typed(b"\r", &mut s), Key::Copied("20".into()));
        assert_eq!(rows(&s)[4], "22");

        // The selected text changes: there is no selection any more.
        v.copy(&mut s);
        take(&mut v, &mut s, &[b" "]);
        s.feed(b"new");
        assert_eq!(v.typed(b"\r", &mut s), Key::Taken);

        // Another program's screen.
        v.copy(&mut s);
        s.feed(b"\x1b[?1049h");
        v.follow(&mut s);
        assert!(!v.is_open());
        s.feed(b"\x1b[?1049l\r\n\n23\r\n");
        assert_eq!(rows(&s)[4], "23", "the view follows the host again");
        s.feed(b"\x1b[?1049h");
        v.copy(&mut s);
        s.feed(b"\x1b[?1049l");
        v.follow(&mut s);
        assert!(!v.is_open());
    }

    /// How far the renderer can move its picture instead of drawing it.
    #[test]
    fn how_far_it_scrolls() {
        let (mut s, mut v) = (engine(20), View::default());
        s.take_scrolled();
        take(&mut v, &mut s, &[BACK]);
        assert_eq!(s.take_scrolled(), -5);
        s.feed(b"21\r\n");
        assert_eq!(s.take_scrolled(), 0, "the view stays");
        take(&mut v, &mut s, &[b"\x1b"]);
        assert_eq!(s.take_scrolled(), 6);
        s.feed(b"22\r\n");
        assert_eq!(s.take_scrolled(), 1);
    }

    /// The first and the last row's right end, the cursor, and the rows that are to be drawn.
    fn drawn(v: &mut View, s: &mut Alacritty) -> ([String; 2], Option<(u16, u16)>, Vec<u16>) {
        v.update(s, "keys", "paste?");
        s.take_damage(&mut |_| {});
        let mut rows = Vec::new();
        v.take_damage((50, 6), &mut |d| match d {
            Damage::Span { row, .. } => rows.push(row),
            Damage::All => panic!(),
        });
        let over = v.over(s);
        let ends = [0, 5].map(|row| {
            let mut cells = [Cell::default(); 50];
            over.cells(0, row, &mut cells);
            for (col, cell) in (0..).zip(&cells) {
                assert_eq!(*cell, over.cell(col, row));
            }
            let text: String = cells[10..].iter().map(|c| c.ch).collect();
            String::from(text.trim())
        });
        (ends, over.cursor(), rows)
    }

    #[test]
    fn the_notice() {
        let (mut s, mut v) = (engine(20), View::default());
        let none = String::new;
        assert_eq!(
            drawn(&mut v, &mut s),
            ([none(), none()], Some((0, 5)), [].into())
        );
        take(&mut v, &mut s, &[BACK]);
        let back = ["5/15".into(), none()];
        assert_eq!(drawn(&mut v, &mut s), (back.clone(), None, [0].into()));
        assert_eq!(drawn(&mut v, &mut s), (back, None, [].into()));
        v.copy(&mut s);
        let copy = ["5/15  keys".into(), none()];
        assert_eq!(drawn(&mut v, &mut s), (copy, Some((0, 5)), [0, 0].into()));
        // It makes room for the cursor.
        take(&mut v, &mut s, &[PAGE_UP]);
        let below = [none(), "5/15  keys".into()];
        assert_eq!(drawn(&mut v, &mut s), (below, Some((0, 0)), [0, 5].into()));
        take(&mut v, &mut s, &[b"\x1b"]);
        assert_eq!(
            drawn(&mut v, &mut s),
            ([none(), none()], Some((0, 5)), [5].into())
        );

        // Only the position on a narrow screen.
        let mut s = Alacritty::new(8, 6, (8, 16));
        v.copy(&mut s);
        v.update(&s, "keys and more", "");
        let over = v.over(&mut s);
        let text: String = (0..8).map(|col| over.cell(col, 5).ch).collect();
        assert_eq!(text, "    0/0 ");
    }

    #[test]
    fn lines_of_a_text() {
        for (text, n) in [
            ("a", 1),
            ("a\n", 1),
            ("a\nb", 2),
            ("a\r\nb\rc\n\n", 4),
            ("\n", 1),
        ] {
            assert_eq!(lines(text), n, "{text:?}");
        }
    }

    #[test]
    fn asks_before_lines_are_pasted() {
        let (mut s, mut v) = (engine(20), View::default());
        // One line does not run by itself.
        assert!(v.may_paste("ls\tx", &mut s));
        assert_eq!(v.typed(b"y", &mut s), Key::Host);
        for text in ["ls\n", "a\rb"] {
            for yes in ["y", "Y", "н", "Н"] {
                assert!(!v.may_paste(text, &mut s));
                assert_eq!(v.typed(yes.as_bytes(), &mut s), Key::Paste(text.into()));
                assert_eq!(v.typed(yes.as_bytes(), &mut s), Key::Host, "asked once");
            }
        }
        for no in ["n", "N", "т", "Т", "\x1b"] {
            assert!(!v.may_paste("a\nb", &mut s));
            assert_eq!(v.typed(no.as_bytes(), &mut s), Key::Taken);
            assert_eq!(v.typed(b"y", &mut s), Key::Host);
        }
        // Other keys are for the host, Enter and Ctrl+C, too, and end the question.
        for key in [&b"x"[..], b"\r", b"\x03", UP] {
            assert!(!v.may_paste("a\nb", &mut s));
            assert_eq!(v.typed(key, &mut s), Key::Host);
            assert_eq!(v.typed(b"y", &mut s), Key::Host);
        }
        // Programs that know what is pasted decide themselves, however long it is.
        s.feed(b"\x1b[?2004h");
        assert!(v.may_paste(&"a\n".repeat(30_000), &mut s));
        assert_eq!(v.typed(b"y", &mut s), Key::Host);
    }

    #[test]
    fn what_ends_the_question() {
        let (mut s, mut v) = (engine(20), View::default());
        assert!(!v.may_paste("a\nb", &mut s));
        v.drop_question();
        assert_eq!(v.typed(b"y", &mut s), Key::Host);
        assert!(!v.may_paste("a\nb", &mut s));
        v.close(&mut s);
        assert_eq!(v.typed(b"y", &mut s), Key::Host);
        assert!(!v.may_paste("a\nb", &mut s));
        v.wheel(1, &mut s);
        assert_eq!(v.typed(b"y", &mut s), Key::Host);
        assert!(!v.may_paste("a\nb", &mut s));
        v.copy(&mut s);
        take(&mut v, &mut s, &[b"y", b"\x1b"]);
        // Another text takes the place of the first one, one without line ends, too.
        assert!(!v.may_paste("a\nb", &mut s));
        assert!(!v.may_paste("c\nd", &mut s));
        assert_eq!(v.typed(b"y", &mut s), Key::Paste("c\nd".into()));
        assert!(!v.may_paste("a\nb", &mut s));
        assert!(v.may_paste("a", &mut s));
        assert_eq!(v.typed(b"y", &mut s), Key::Host);
        // Output of the host does not, and looking back ends before it.
        take(&mut v, &mut s, &[BACK]);
        assert!(!v.may_paste("a\nb", &mut s));
        assert!(!v.is_open());
        s.feed(b"21\r\n\x1b[?1049h");
        v.follow(&mut s);
        assert_eq!(v.typed(b"y", &mut s), Key::Paste("a\nb".into()));
    }

    #[test]
    fn the_question_on_the_screen() {
        let (mut s, mut v) = (engine(20), View::default());
        assert!(!v.may_paste("a\nb\n", &mut s));
        let asked = ["paste? 2".into(), String::new()];
        assert_eq!(drawn(&mut v, &mut s), (asked, Some((0, 5)), [0].into()));
        // Not over the host's cursor.
        s.feed(b"\x1b[H");
        let below = [String::new(), "paste? 2".into()];
        assert_eq!(drawn(&mut v, &mut s), (below, Some((0, 0)), [0, 5].into()));
        assert_eq!(v.typed(b"n", &mut s), Key::Taken);
        let none = [String::new(), String::new()];
        assert_eq!(drawn(&mut v, &mut s), (none, Some((0, 0)), [5].into()));
    }

    /// With the largest number of lines that OSC 52 can bring.
    #[test]
    fn the_question_fits_in_all_languages() {
        for locale in vts_core::strings::Locale::ALL {
            let text = format!(" {} 65536 ", locale.strings().ask_paste);
            assert!(text.chars().count() <= NOTICE, "{text}");
        }
    }
}
