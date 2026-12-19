//! `avt` behind [`Screen`].
//!
//! avt parses text (`&str`), not bytes, and does not answer host queries.
//! This adapter adds both: UTF-8 decoding across reads, and a small scanner
//! that answers the queries vttest and common programs send (DA1, DA2,
//! DSR 5 and 6). Anything else a host asks goes unanswered.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use vts_core::keyboard::KeyModes;
use vts_core::screen::{self, Color, Screen, Style};
use vts_core::{Cell, Rgb};

use crate::reply::Replies;

/// Lines of scrollback kept by the engine (not shown yet).
const SCROLLBACK: usize = 1000;

pub struct Avt {
    term: avt::Terminal,
    /// Bytes of an incomplete UTF-8 character at the end of the last read.
    pending: Vec<u8>,
    scan: Scan,
    replies: Replies,
}

/// Where the query scanner is inside a control sequence.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scan {
    Ground,
    Esc,
    /// Inside CSI: intermediate/private marker seen so far (`>`, `?` or
    /// none), and the parameter value (only single numbers matter).
    Csi {
        marker: u8,
        param: u16,
    },
}

/// A query found in the byte stream, answered after the bytes up to it
/// have gone through the engine.
enum Query {
    /// DA1: CSI c / CSI 0 c.
    PrimaryAttributes,
    /// DA2: CSI > c / CSI > 0 c.
    SecondaryAttributes,
    /// DSR 5: CSI 5 n.
    Status,
    /// DSR 6: CSI 6 n.
    CursorPosition,
}

impl Avt {
    pub fn new(cols: u16, rows: u16) -> Self {
        let (cols, rows) = (cols.max(1) as usize, rows.max(1) as usize);
        let term = avt::Terminal::with_scrollback(cols, rows, Some(SCROLLBACK))
            .expect("size is at least 1x1");
        Avt {
            term,
            pending: Vec::new(),
            scan: Scan::Ground,
            replies: Replies::default(),
        }
    }

    /// Answers dropped because the reply queue was full.
    pub fn dropped_replies(&self) -> u64 {
        self.replies.dropped
    }

    /// Advance the query scanner by one byte.
    fn scan(&mut self, b: u8) -> Option<Query> {
        let (next, query) = match (self.scan, b) {
            (_, 0x1b) => (Scan::Esc, None),
            (Scan::Esc, b'[') => (
                Scan::Csi {
                    marker: 0,
                    param: 0,
                },
                None,
            ),
            (
                Scan::Csi {
                    marker: 0,
                    param: 0,
                },
                b'>' | b'?',
            ) => (
                Scan::Csi {
                    marker: b,
                    param: 0,
                },
                None,
            ),
            (Scan::Csi { marker, param }, b'0'..=b'9') => {
                let param = param.saturating_mul(10).saturating_add((b - b'0') as u16);
                (Scan::Csi { marker, param }, None)
            }
            // Other parameter and intermediate bytes: a sequence we do not
            // answer, but keep scanning to its final byte.
            (Scan::Csi { .. }, 0x20..=0x3f) => (
                Scan::Csi {
                    marker: 0xff,
                    param: 0,
                },
                None,
            ),
            (Scan::Csi { marker, param }, b'c') => match (marker, param) {
                (0, 0) => (Scan::Ground, Some(Query::PrimaryAttributes)),
                (b'>', 0) => (Scan::Ground, Some(Query::SecondaryAttributes)),
                _ => (Scan::Ground, None),
            },
            (
                Scan::Csi {
                    marker: 0,
                    param: 5,
                },
                b'n',
            ) => (Scan::Ground, Some(Query::Status)),
            (
                Scan::Csi {
                    marker: 0,
                    param: 6,
                },
                b'n',
            ) => (Scan::Ground, Some(Query::CursorPosition)),
            _ => (Scan::Ground, None),
        };
        self.scan = next;
        query
    }

    fn answer(&mut self, query: Query) {
        let mut text = String::with_capacity(16);
        let _ = match query {
            // VT102, the same answer the alacritty fork gives.
            Query::PrimaryAttributes => write!(text, "\x1b[?6c"),
            Query::SecondaryAttributes => write!(text, "\x1b[>0;0;1c"),
            Query::Status => write!(text, "\x1b[0n"),
            Query::CursorPosition => {
                let c = self.term.cursor();
                write!(text, "\x1b[{};{}R", c.row + 1, c.col + 1)
            }
        };
        self.replies.push(text.as_bytes());
    }

    /// Decode UTF-8 (keeping an incomplete character for the next call) and
    /// hand the text to avt. Invalid bytes become U+FFFD.
    fn feed_text(&mut self, bytes: &[u8]) {
        let mut data = core::mem::take(&mut self.pending);
        data.extend_from_slice(bytes);
        let mut rest = &data[..];
        while !rest.is_empty() {
            match core::str::from_utf8(rest) {
                Ok(text) => {
                    self.term.feed(text);
                    rest = &[];
                }
                Err(e) => {
                    let (valid, after) = rest.split_at(e.valid_up_to());
                    // Everything before valid_up_to is UTF-8: this cannot fail.
                    self.term
                        .feed(core::str::from_utf8(valid).unwrap_or_default());
                    match e.error_len() {
                        Some(n) => {
                            self.term.feed(char::REPLACEMENT_CHARACTER);
                            rest = &after[n..];
                        }
                        None => {
                            self.pending.extend_from_slice(after);
                            rest = &[];
                        }
                    }
                }
            }
        }
    }
}

fn color(c: Option<avt::Color>) -> Color {
    match c {
        None => Color::Default,
        Some(avt::Color::Indexed(i)) => Color::Indexed(i),
        Some(avt::Color::RGB(c)) => Color::Rgb(Rgb {
            r: c.r,
            g: c.g,
            b: c.b,
        }),
    }
}

impl Screen for Avt {
    fn feed(&mut self, bytes: &[u8]) {
        let mut start = 0;
        for i in 0..bytes.len() {
            if let Some(query) = self.scan(bytes[i]) {
                self.feed_text(&bytes[start..=i]);
                start = i + 1;
                self.answer(query);
            }
        }
        self.feed_text(&bytes[start..]);
    }

    fn size(&self) -> (u16, u16) {
        let (cols, rows) = self.term.size();
        (cols as u16, rows as u16)
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        self.term.resize(cols.max(1) as usize, rows.max(1) as usize);
    }

    fn cell(&self, col: u16, row: u16) -> Cell {
        let Some(c) = self
            .term
            .screen()
            .row(row as usize)
            .and_then(|r| r.cells().get(col as usize))
        else {
            return Cell::default();
        };
        // The tail of a wide character has width 0 and is drawn blank.
        let ch = if c.width() == 0 { ' ' } else { c.char() };
        let pen = c.pen();
        // avt has no concealed (SGR 8) attribute.
        let style = Style {
            bold: pen.is_bold(),
            inverse: pen.is_inverse(),
            hidden: false,
        };
        screen::resolve(ch, color(pen.foreground()), color(pen.background()), style)
    }

    fn cursor(&self) -> Option<(u16, u16)> {
        let c = self.term.cursor();
        c.visible.then_some((c.col as u16, c.row as u16))
    }

    fn key_modes(&self) -> KeyModes {
        KeyModes {
            app_cursor: self.term.cursor_key_app_mode(),
        }
    }

    fn take_reply(&mut self, buf: &mut [u8]) -> usize {
        self.replies.take(buf)
    }
}
