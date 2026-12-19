//! Byte streams through the engine, checked against what the DEC manuals,
//! ECMA-48 and xterm ctlseqs specify.

use alloc::string::String;
use alloc::vec::Vec;

use vts_core::screen::{self, Screen};

use crate::Alacritty;

fn engine(cols: u16, rows: u16) -> Alacritty {
    Alacritty::new(cols, rows, (8, 16))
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

/// Feed `input` one byte at a time and as one block, and check the visible
/// text against `expected`.
fn check(cols: u16, rows: u16, input: &[u8], expected: &[&str]) {
    for split in [false, true] {
        let mut s = engine(cols, rows);
        if split {
            for b in input {
                s.feed(core::slice::from_ref(b));
            }
        } else {
            s.feed(input);
        }
        assert_eq!(text(&s), expected, "split bytes: {split}");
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
    {
        let (name, mut s) = ("alacritty", engine(8, 1));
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
fn reverse_screen() {
    let mut s = engine(4, 1);
    s.feed(b"a\x1b[?5h");
    assert_eq!(
        (s.cell(0, 0).fg, s.cell(0, 0).bg),
        (screen::DEFAULT_BG, screen::DEFAULT_FG)
    );
    s.feed(b"\x1b[?5$p");
    let mut buf = [0u8; 32];
    let n = s.take_reply(&mut buf);
    assert_eq!(&buf[..n], b"\x1b[?5;1$y");
    s.feed(b"\x1b[?5l");
    assert_eq!(s.cell(0, 0).bg, screen::DEFAULT_BG);
}

#[test]
fn decckm_and_cursor_visibility() {
    {
        let (name, mut s) = ("alacritty", engine(4, 2));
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
    {
        let (name, mut s) = ("alacritty", engine(10, 5));
        s.feed(b"\x1b[3;4H\x1b[6n");
        assert_eq!(reply(&mut s), b"\x1b[3;4R", "{name}: CPR");
        s.feed(b"\x1b[c");
        assert_eq!(reply(&mut s), b"\x1b[?6c", "{name}: DA1");
        s.feed(b"\x1b[5n");
        assert_eq!(reply(&mut s), b"\x1b[0n", "{name}: DSR 5");
    }
}

#[test]
fn resize_keeps_text() {
    {
        let (name, mut s) = ("alacritty", engine(6, 2));
        s.feed(b"hello");
        s.resize(10, 3);
        assert_eq!(s.size(), (10, 3), "{name}");
        assert_eq!(text(&s)[0], "hello", "{name}");
    }
}

#[test]
fn vertical_moves_stop_at_margins() {
    // Region rows 2..=3 (1-based), cursor on row 3: CUU 5 stops at row 2,
    // then CUD 5 from row 2 stops at row 3 (DEC VT100 User Guide, CUU/CUD).
    check(
        8,
        5,
        b"\x1b[2;3r\x1b[3;1H\x1b[5AU\x1b[2;5H\x1b[5BD",
        &["", "U", "    D", "", ""],
    );
    // Origin mode: CUP 2;1 is region row 2 (screen row 4), CUU 1 goes to
    // screen row 3.
    check(
        8,
        8,
        b"\x1b[3;6r\x1b[?6h\x1b[2;1H\x1b[1AX",
        &["", "", "X", "", "", "", "", ""],
    );
}
