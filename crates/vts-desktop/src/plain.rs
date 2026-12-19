//! A deliberately minimal screen model, only to prove the harness plumbing
//! (window, keyboard, PTY) end to end. It understands printable UTF-8, CR,
//! LF, BS, TAB and BEL, and skips escape sequences without acting on them.
//!
//! Temporary: the terminal-core spike (alacritty_terminal fork versus avt)
//! replaces it, and it is deleted then.

use vts_core::{Cell, Display};

pub struct PlainScreen {
    cols: usize,
    rows: usize,
    cells: Vec<Cell>,
    dirty: Vec<bool>,
    col: usize,
    row: usize,
    /// Cursor cell drawn last, to redraw it un-inverted when it moves.
    drawn_cursor: (usize, usize),
    esc: Esc,
    utf8: Utf8,
}

/// Escape sequence skipping: just enough to keep ANSI colour codes and
/// window titles off the screen.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Esc {
    None,
    /// After ESC.
    Start,
    /// Inside CSI, until a final byte 0x40..=0x7e.
    Csi,
    /// Inside OSC, until BEL or ESC \.
    Osc,
    /// ESC seen inside OSC: maybe the start of ST (`ESC \`).
    StStart,
}

/// Incremental UTF-8 decoding across reads.
#[derive(Clone, Copy, Default)]
struct Utf8 {
    code: u32,
    remaining: u8,
}

impl PlainScreen {
    pub fn new(cols: u16, rows: u16) -> Self {
        let (cols, rows) = (cols as usize, rows as usize);
        PlainScreen {
            cols,
            rows,
            cells: vec![Cell::default(); cols * rows],
            dirty: vec![true; cols * rows],
            col: 0,
            row: 0,
            drawn_cursor: (0, 0),
            esc: Esc::None,
            utf8: Utf8::default(),
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.byte(b);
        }
    }

    fn byte(&mut self, b: u8) {
        match self.esc {
            Esc::None => {}
            Esc::Start => {
                self.esc = match b {
                    b'[' => Esc::Csi,
                    b']' => Esc::Osc,
                    _ => Esc::None,
                };
                return;
            }
            Esc::Csi => {
                if (0x40..=0x7e).contains(&b) {
                    self.esc = Esc::None;
                }
                return;
            }
            Esc::Osc => {
                match b {
                    0x07 => self.esc = Esc::None,
                    0x1b => self.esc = Esc::StStart,
                    _ => {}
                }
                return;
            }
            Esc::StStart => {
                self.esc = if b == b'\\' { Esc::None } else { Esc::Osc };
                return;
            }
        }
        match b {
            0x1b => self.esc = Esc::Start,
            b'\r' => self.col = 0,
            b'\n' => self.line_feed(),
            0x08 => self.col = self.col.saturating_sub(1),
            b'\t' => self.col = ((self.col / 8 + 1) * 8).min(self.cols - 1),
            0x00..=0x1f | 0x7f => {}
            0x20..=0x7e => self.put(b as char),
            _ => self.utf8_byte(b),
        }
    }

    fn utf8_byte(&mut self, b: u8) {
        let u = &mut self.utf8;
        if u.remaining > 0 && b & 0xc0 == 0x80 {
            u.code = (u.code << 6) | (b & 0x3f) as u32;
            u.remaining -= 1;
            if u.remaining == 0 {
                let ch = char::from_u32(u.code).unwrap_or(char::REPLACEMENT_CHARACTER);
                self.put(ch);
            }
            return;
        }
        let (code, remaining) = match b {
            0xc2..=0xdf => (b & 0x1f, 1),
            0xe0..=0xef => (b & 0x0f, 2),
            0xf0..=0xf4 => (b & 0x07, 3),
            _ => {
                self.utf8 = Utf8::default();
                self.put(char::REPLACEMENT_CHARACTER);
                return;
            }
        };
        self.utf8 = Utf8 {
            code: code as u32,
            remaining,
        };
    }

    fn put(&mut self, ch: char) {
        if self.col >= self.cols {
            self.col = 0;
            self.line_feed();
        }
        let i = self.row * self.cols + self.col;
        self.cells[i].ch = ch;
        self.dirty[i] = true;
        self.col += 1;
    }

    fn line_feed(&mut self) {
        if self.row + 1 < self.rows {
            self.row += 1;
            return;
        }
        self.cells.copy_within(self.cols.., 0);
        let last = (self.rows - 1) * self.cols;
        self.cells[last..].fill(Cell::default());
        self.dirty.fill(true);
    }

    /// Draw changed cells and the cursor. Returns whether anything was
    /// drawn.
    pub fn render(&mut self, display: &mut impl Display) -> bool {
        let cursor = (self.col.min(self.cols - 1), self.row);
        if cursor != self.drawn_cursor {
            let (c, r) = self.drawn_cursor;
            self.dirty[r * self.cols + c] = true;
        }
        let cursor_i = cursor.1 * self.cols + cursor.0;
        self.dirty[cursor_i] = true;

        let mut drew = false;
        for (i, dirty) in self.dirty.iter_mut().enumerate() {
            if !*dirty {
                continue;
            }
            *dirty = false;
            let mut cell = self.cells[i];
            if i == cursor_i {
                core::mem::swap(&mut cell.fg, &mut cell.bg);
            }
            display.draw_cell((i % self.cols) as u16, (i / self.cols) as u16, &cell);
            drew = true;
        }
        self.drawn_cursor = cursor;
        drew
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &PlainScreen, row: usize) -> String {
        let line = &s.cells[row * s.cols..(row + 1) * s.cols];
        line.iter()
            .map(|c| c.ch)
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[test]
    fn prints_wraps_and_scrolls() {
        let mut s = PlainScreen::new(4, 2);
        s.feed(b"ab\r\ncdefg");
        assert_eq!(text(&s, 0), "cdef");
        assert_eq!(text(&s, 1), "g");
    }

    #[test]
    fn skips_escape_sequences_and_decodes_utf8() {
        let mut s = PlainScreen::new(10, 1);
        s.feed(b"\x1b[1;31mx\x1b]0;title\x07y");
        s.feed("ż".as_bytes()[..1].as_ref());
        s.feed("ż".as_bytes()[1..].as_ref());
        assert_eq!(text(&s, 0), "xyż");
    }
}
