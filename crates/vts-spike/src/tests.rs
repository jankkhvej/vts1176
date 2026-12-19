//! The same byte streams through both engines, checked against what xterm
//! shows (xterm ctlseqs and ECMA-48 for the expected results).

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use vts_core::screen::{self, Screen};

use crate::{Alacritty, Avt};

fn engines(cols: u16, rows: u16) -> [(&'static str, Box<dyn Screen>); 2] {
    [
        ("alacritty", Box::new(Alacritty::new(cols, rows, (8, 16)))),
        ("avt", Box::new(Avt::new(cols, rows))),
    ]
}

/// Visible text, one string per row, trailing blanks removed.
fn text(s: &dyn Screen) -> Vec<String> {
    let (cols, rows) = s.size();
    (0..rows)
        .map(|r| {
            let line: String = (0..cols).map(|c| s.cell(c, r).ch).collect();
            String::from(line.trim_end())
        })
        .collect()
}

fn reply(s: &mut dyn Screen) -> Vec<u8> {
    let mut buf = [0u8; 64];
    let n = s.take_reply(&mut buf);
    buf[..n].to_vec()
}

/// Feed `input` to both engines, one byte at a time and as one block, and
/// check the visible text against `expected`.
fn check(cols: u16, rows: u16, input: &[u8], expected: &[&str]) {
    for split in [false, true] {
        for (name, mut s) in engines(cols, rows) {
            if split {
                for b in input {
                    s.feed(core::slice::from_ref(b));
                }
            } else {
                s.feed(input);
            }
            assert_eq!(text(&*s), expected, "{name}, split bytes: {split}");
        }
    }
}

#[test]
fn prints_wraps_and_scrolls() {
    check(4, 2, b"ab\r\ncdefg", &["cdef", "g"]);
}

#[test]
fn utf8_split_across_reads() {
    check(6, 1, "zażółć".as_bytes(), &["zażółć"]);
    check(4, 1, "Київ".as_bytes(), &["Київ"]);
}

#[test]
fn cursor_movement_and_erase() {
    // CUP to row 2 col 3, write, EL to the end of the line from col 1.
    check(
        6,
        3,
        b"xxxxxx\x1b[2;3Hab\x1b[1;2H\x1b[K",
        &["x", "  ab", ""],
    );
    // ED 2 clears everything, the cursor stays.
    check(4, 2, b"abcd\x1b[2Jz", &["", "z"]);
}

#[test]
fn scroll_region() {
    // DECSTBM 2..3, then a line feed at the bottom margin scrolls only it.
    check(
        3,
        4,
        b"1\r\n2\r\n3\r\n4\x1b[2;3r\x1b[3;1H\nx",
        &["1", "3", "x", "4"],
    );
}

#[test]
fn alternate_screen_restores_primary() {
    check(5, 2, b"main\x1b[?1049hALT\x1b[?1049l", &["main", ""]);
}

#[test]
fn colours_and_attributes() {
    for (name, mut s) in engines(8, 1) {
        s.feed(b"\x1b[31ma\x1b[1mb\x1b[0;7mc\x1b[38;5;196md\x1b[0;38;2;1;2;3me");
        let cells: Vec<_> = (0..5).map(|c| s.cell(c, 0)).collect();
        assert_eq!(cells[0].fg, screen::palette(1), "{name}: SGR 31");
        assert_eq!(
            cells[1].fg,
            screen::palette(9),
            "{name}: bold red is bright"
        );
        assert_eq!(
            (cells[2].fg, cells[2].bg),
            (screen::DEFAULT_BG, screen::DEFAULT_FG),
            "{name}: inverse"
        );
        assert_eq!(
            cells[3].bg,
            screen::palette(196),
            "{name}: inverse 256-colour"
        );
        assert_eq!(
            cells[4].fg,
            vts_core::Rgb { r: 1, g: 2, b: 3 },
            "{name}: truecolor"
        );
    }
}

#[test]
fn decckm_and_cursor_visibility() {
    for (name, mut s) in engines(4, 2) {
        assert!(!s.key_modes().app_cursor, "{name}");
        s.feed(b"\x1b[?1h\x1b[?25l");
        assert!(s.key_modes().app_cursor, "{name}: DECCKM set");
        assert_eq!(s.cursor(), None, "{name}: cursor hidden");
        s.feed(b"\x1b[?1l\x1b[?25h\x1b[2;3H");
        assert!(!s.key_modes().app_cursor, "{name}: DECCKM reset");
        assert_eq!(s.cursor(), Some((2, 1)), "{name}");
    }
}

#[test]
fn answers_queries() {
    for (name, mut s) in engines(10, 5) {
        s.feed(b"\x1b[3;4H\x1b[6n");
        assert_eq!(reply(&mut *s), b"\x1b[3;4R", "{name}: CPR");
        s.feed(b"\x1b[c");
        assert_eq!(reply(&mut *s), b"\x1b[?6c", "{name}: DA1");
        s.feed(b"\x1b[5n");
        assert_eq!(reply(&mut *s), b"\x1b[0n", "{name}: DSR 5");
    }
}

#[test]
fn resize_keeps_text() {
    for (name, mut s) in engines(6, 2) {
        s.feed(b"hello");
        s.resize(10, 3);
        assert_eq!(s.size(), (10, 3), "{name}");
        assert_eq!(text(&*s)[0], "hello", "{name}");
    }
}
