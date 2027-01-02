//! Byte streams through the engine, checked against what the DEC manuals,
//! ECMA-48 and xterm ctlseqs specify.

use alloc::string::String;
use alloc::vec::Vec;
use std::format;

use vts_core::mouseselect::{Place, Unit};
use vts_core::screen::{self, Damage, Screen};
use vts_core::{Attrs, Cell};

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

/// With semicolons, as most programs write it, and with colons (ITU T.416), with and without the
/// place for a colour space.
#[test]
fn direct_colours_in_every_spelling() {
    let colour = vts_core::Rgb { r: 1, g: 2, b: 3 };
    for (fg, bg) in [
        ("38;2;1;2;3", "48;2;1;2;3"),
        ("38:2:1:2:3", "48:2:1:2:3"),
        ("38:2::1:2:3", "48:2::1:2:3"),
    ] {
        let mut s = engine(2, 1);
        s.feed(std::format!("\x1b[{fg}ma\x1b[0;{bg}mb").as_bytes());
        assert_eq!((s.cell(0, 0).fg, s.cell(1, 0).bg), (colour, colour), "{fg}");
    }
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
fn drawing_attributes() {
    let mut s = engine(8, 1);
    // SGR 4, 4:2 (double underline), 4:3 (curly), 9, 5, 6, then 25 and 1;2.
    // vte 0.15 reads SGR 21 as "not bold", not as ECMA-48's double underline.
    s.feed(b"\x1b[4ma\x1b[0;4:2mb\x1b[0;4:3mc\x1b[0;9md\x1b[0;5me\x1b[0;6mf\x1b[25mg\x1b[0;1;2mh");
    let attrs: Vec<_> = (0..8).map(|c| s.cell(c, 0).attrs).collect();
    assert_eq!(attrs[0], Attrs(Attrs::UNDERLINE));
    assert_eq!(attrs[1], Attrs(Attrs::DOUBLE_UNDERLINE));
    assert_eq!(attrs[2], Attrs(Attrs::UNDERLINE), "curly drawn as single");
    assert_eq!(attrs[3], Attrs(Attrs::STRIKE));
    assert_eq!(attrs[4], Attrs(Attrs::BLINK));
    assert_eq!(attrs[5], Attrs(Attrs::BLINK), "rapid blink");
    assert_eq!(attrs[6], Attrs::default(), "SGR 25 ends blink");
    assert_eq!(attrs[7], Attrs(Attrs::BOLD));
    assert_ne!(s.cell(7, 0).fg, screen::DEFAULT_FG, "dim");
}

fn damage(s: &mut dyn Screen) -> Vec<Damage> {
    let mut out = Vec::new();
    s.take_damage(&mut |d| out.push(d));
    out
}

#[test]
fn scrolls_of_most_of_the_screen_are_counted() {
    let mut s = Alacritty::new(10, 6, (8, 16));
    s.feed(b"1\r\n2\r\n3\r\n4\r\n5\r\n6");
    assert_eq!(s.take_scrolled(), 0);
    s.feed(b"\r\n7\r\n8");
    assert_eq!(s.take_scrolled(), 2);
    assert_eq!(s.take_scrolled(), 0);
    // A region of all rows but the last, up by 3 and down by 1.
    s.feed(b"\x1b[1;5r\x1b[3S\x1b[T");
    assert_eq!(s.take_scrolled(), 2);
    // Half the screen or less does not count.
    s.feed(b"\x1b[1;3r\x1b[2S");
    assert_eq!(s.take_scrolled(), 0);
}

#[test]
fn damage_is_reported_once() {
    let mut s = engine(10, 3);
    assert_eq!(damage(&mut s), [Damage::All], "new screen");
    assert!(
        damage(&mut s)
            .iter()
            .all(|d| matches!(d, Damage::Span { row: 0, .. }))
    );
    s.feed(b"\x1b[2;3Hxy");
    let d = damage(&mut s);
    assert!(
        d.contains(&Damage::Span {
            row: 1,
            left: 2,
            right: 4
        }),
        "{d:?}"
    );
    // DECSCNM changes every cell.
    s.feed(b"\x1b[?5h");
    assert_eq!(damage(&mut s), [Damage::All]);
}

#[test]
fn bell_is_heard_once() {
    let mut s = engine(4, 1);
    // The end of a title is no bell.
    s.feed(b"\x1b]0;title\x07");
    assert!(!s.take_bell());
    s.feed(b"a\x07\x07b");
    assert!(s.take_bell());
    assert!(!s.take_bell());
    assert_eq!(s.cell(1, 0).ch, 'b');
}

#[test]
fn background_follows_reverse_screen() {
    let mut s = engine(4, 1);
    assert_eq!(s.background(), screen::DEFAULT_BG);
    s.feed(b"\x1b[?5h");
    assert_eq!(s.background(), screen::DEFAULT_FG);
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

/// DECSTR (VT510 manual, table 5-9), with autowrap on as in xterm.
#[test]
fn soft_reset() {
    // Margins, origin mode, insert mode and character sets.
    let set = b"\x1b[2;3r\x1b[?6h\x1b[4h\x1b(0";
    check(
        4,
        4,
        &[set, &b"\x1b[!p\x1b[1;1Hqq\x1b[1;1Hx\x1b[4;1H\nz"[..]].concat(),
        &["", "", "", "z"],
    );
    check(
        4,
        2,
        &[set, &b"\x1b[!p\x1b[1;1Hqq\x1b[1;1Hx"[..]].concat(),
        &["xq", ""],
    );
    // Shifted out to G1, and no autowrap.
    check(3, 2, b"\x1b)0\x0e\x1b[?7l\x1b[!pqqqq", &["qqq", "q"]);

    let mut s = engine(8, 2);
    s.feed(b"ab\x1b[1;4;7;31m\x1b[?25l\x1b[?1h\x1b[4 q\x1b7\x1b[!p");
    assert_eq!(s.cursor(), Some((2, 0)), "shown, and not moved");
    assert!(!s.key_modes().app_cursor);
    assert_eq!(s.cursor_style(), engine(8, 2).cursor_style());
    s.feed(b"c");
    let plain = Cell {
        ch: 'c',
        ..engine(8, 2).cell(0, 0)
    };
    assert_eq!(s.cell(2, 0), plain, "attributes");
    s.feed(b"\x1b8");
    assert_eq!(s.cursor(), Some((0, 0)), "the saved cursor is at home");
    assert_eq!(text(&s), ["abc", ""], "the text stays");
}

/// Insert mode moves cells that are reported only when it ends.
#[test]
fn soft_reset_reports_what_insert_mode_moved() {
    let mut s = engine(8, 2);
    s.feed(b"abcdef");
    damage(&mut s);
    s.feed(b"\x1b[1;1H\x1b[4hX\x1b[!p");
    assert_eq!(text(&s), ["Xabcdef", ""]);
    assert!(damage(&mut s).contains(&Damage::All));
}

#[test]
fn column_mode_does_nothing_until_it_is_allowed() {
    // What `tput init` sends for xterm-256color.
    let init = b"\x1b[!p\x1b[?3;4l\x1b[4l\x1b>";
    check(6, 2, &[b"keep", &init[..], b"!"].concat(), &["keep!", ""]);
    check(6, 2, b"keep\x1b[?3h!", &["keep!", ""]);
    // Mode 40 allows it. The width stays; the screen is cleared.
    check(6, 2, b"gone\x1b[?40h\x1b[?3l!", &["!", ""]);
    check(6, 2, b"keep\x1b[?40h\x1b[?40l\x1b[?3l!", &["keep!", ""]);
    check(6, 2, b"\x1b[?40h\x1bckeep\x1b[?3l!", &["keep!", ""]);

    let mut s = engine(6, 2);
    s.feed(b"\x1b[?40$p\x1b[?40h\x1b[?40$p");
    assert_eq!(reply(&mut s), b"\x1b[?40;2$y\x1b[?40;1$y");
}

#[test]
fn older_alternate_screen_modes() {
    // The cursor goes along, both ways.
    check(8, 2, b"main\x1b[?47hALT\x1b[?47lx", &["main   x", ""]);
    check(6, 2, b"ab\x1b[?47hc", &["  c", ""]);
    // 47 keeps the alternate screen, 1047 clears it on the way out.
    check(4, 1, b"\x1b[?47hAB\x1b[?47l\x1b[?47h", &["AB"]);
    check(4, 1, b"\x1b[?1047hAB\x1b[?1047l\x1b[?1047h", &[""]);
    // Twice is the same as once.
    check(4, 1, b"ab\x1b[?47h\x1b[?47hX\x1b[?47l\x1b[?47l", &["ab"]);
    // 1048 is DECSC and DECRC.
    check(
        6,
        2,
        b"ab\x1b[?1048h\x1b[2;5Hc\x1b[?1048ld",
        &["abd", "    c"],
    );
    // As in old terminfo entries: the cursor saved before is the normal screen's.
    check(
        6,
        2,
        b"ab\x1b7\x1b[?47h\x1b[2;2HALT\x1b[2J\x1b[?47l\x1b8c",
        &["abc", ""],
    );
    // 1049 starts with a clear screen, whatever 47 has left there.
    check(4, 1, b"\x1b[?47hAB\x1b[?47l\x1b[?1049h", &[""]);

    // Also when the alternate screen is there already.
    check(4, 1, b"\x1b[?47hAB\x1b[?1049h", &[""]);

    let mut s = engine(6, 2);
    s.feed(b"\x1b[?47$p\x1b[?1047h\x1b[?1047$p");
    assert_eq!(reply(&mut s), b"\x1b[?47;2$y\x1b[?1047;1$y");
}

#[test]
fn newline_mode_reaches_the_keyboard() {
    let mut s = engine(4, 2);
    assert!(!s.key_modes().newline);
    s.feed(b"\x1b[20h");
    assert!(s.key_modes().newline);
    s.feed(b"\x1b[20l");
    assert!(!s.key_modes().newline);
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

/// Text of a line by grid index (negative: scrollback).
fn grid_line(s: &Alacritty, line: i32) -> String {
    use vts_alacritty::grid::Dimensions;
    use vts_alacritty::index::{Column, Line};
    let grid = s.grid();
    let line: String = (0..grid.columns())
        .map(|c| grid[Line(line)][Column(c)].c)
        .collect();
    String::from(line.trim_end())
}

fn numbered_lines(s: &mut Alacritty, n: usize) {
    for i in 0..n {
        s.feed(alloc::format!("line {i}\r\n").as_bytes());
    }
}

#[test]
fn scrollback_is_counted_and_dropped_oldest_first() {
    let mut s = engine(20, 4);
    numbered_lines(&mut s, 100);
    // 100 lines and an empty cursor line on a 4-line screen.
    assert_eq!(s.scrollback_lines(), 97);
    assert_eq!(grid_line(&s, -97), "line 0");
    let before = text(&s);
    assert_eq!(s.drop_scrollback(40), 40);
    assert_eq!(s.scrollback_lines(), 57);
    assert_eq!(grid_line(&s, -57), "line 40");
    assert_eq!(text(&s), before, "the screen is untouched");
    // More than there is: all of it goes.
    assert_eq!(s.drop_scrollback(1000), 57);
    assert_eq!(s.scrollback_lines(), 0);
    // And it fills again.
    numbered_lines(&mut s, 10);
    assert_eq!(s.scrollback_lines(), 10);
}

#[test]
fn scrollback_dropped_while_alternate_screen_is_on() {
    let mut s = engine(20, 4);
    numbered_lines(&mut s, 50);
    s.feed(b"\x1b[?1049h");
    assert_eq!(s.scrollback_lines(), 47);
    assert_eq!(s.drop_scrollback(7), 7);
    s.feed(b"\x1b[?1049l");
    assert_eq!(s.scrollback_lines(), 40);
    assert_eq!(grid_line(&s, -40), "line 7");
}

#[test]
fn memory_budget_halves_the_scrollback() {
    let mut s = engine(20, 4);
    numbered_lines(&mut s, 100);
    assert_eq!(vts_core::memory::enforce(&mut s, 100, 100), 0);
    assert_eq!(vts_core::memory::enforce(&mut s, 101, 100), 49);
    assert_eq!(s.scrollback_lines(), 48);
}

/// The memory of dropped lines goes in steps, and no more lines are dropped until it is gone.
/// New lines are blank also while the old ones are still there.
#[test]
fn dropped_lines_are_freed_in_steps() {
    let mut s = engine(20, 4);
    numbered_lines(&mut s, 1000);
    assert!(!s.free_dropped());
    let lines = s.scrollback_lines();
    assert_eq!(
        vts_core::memory::enforce(&mut s, 101, 100),
        lines.div_ceil(2)
    );
    let lines = s.scrollback_lines();
    let mut steps = 0;
    while vts_core::memory::enforce(&mut s, 101, 100) == 0 {
        assert_eq!(s.scrollback_lines(), lines);
        steps += 1;
    }
    assert!(steps > 50, "{steps}");

    // On the alternate screen, too.
    s.feed(b"\x1b[?1049h");
    assert!(s.free_dropped());
    s.feed(b"\x1b[?1049l\x1bc");
    assert!(s.free_dropped());
    s.feed(&b"\n".repeat(300));
    assert_eq!(s.scrollback_lines(), 297);
    for line in -297..4 {
        assert_eq!(grid_line(&s, line), "", "{line}");
    }
    while s.free_dropped() {}
    assert_eq!(grid_line(&s, -297), "");
}

/// A few bytes that change a whole row each: the main loop looks at the clock after some of them.
#[test]
fn feeding_stops_after_some_rows_of_work() {
    let mut s = engine(20, 4);
    for piece in [
        "\n", "\x0b", "\x1bD", "\x1bE", "\x1bM", "\x1b[K", "\x1b[P", "\x1b[@", "\x1b[X", "\x1b[2b",
    ] {
        s.feed(b"x");
        let bytes = piece.repeat(100);
        let (used, ended) = s.feed_to_update_end(bytes.as_bytes());
        assert_eq!((used, ended), (8 * piece.len(), false), "{piece:?}");
    }
    // Ordinary text goes in one piece.
    let text = "a word or two\r\n".repeat(7);
    assert_eq!(s.feed_to_update_end(text.as_bytes()), (text.len(), false));
}

#[test]
fn combining_marks_per_cell_are_capped() {
    let mut s = engine(10, 2);
    s.feed("e".as_bytes());
    for _ in 0..1000 {
        s.feed("\u{301}".as_bytes());
    }
    use vts_alacritty::index::{Column, Line};
    let cell = &s.grid()[Line(0)][Column(0)];
    assert_eq!(cell.c, 'e');
    assert_eq!(
        cell.zerowidth().map(<[char]>::len),
        Some(vts_alacritty::term::cell::MAX_ZEROWIDTH)
    );
}

#[test]
fn one_column_screen_takes_wide_characters() {
    let mut s = engine(1, 2);
    assert_eq!(s.size(), (2, 2));
    s.feed("中中a".as_bytes());
    s.resize(1, 1);
    assert_eq!(s.size(), (2, 1));
    s.feed("中".as_bytes());
}

#[test]
fn cursor_style_follows_decscusr_and_mode_12() {
    use vts_core::{CursorShape, CursorStyle};
    let style = |shape, blinking| CursorStyle { shape, blinking };
    let mut s = engine(10, 3);
    assert_eq!(
        s.cursor_style(),
        style(CursorShape::Block, true),
        "VT220 default"
    );
    for (seq, expected) in [
        (&b"\x1b[2 q"[..], style(CursorShape::Block, false)),
        (b"\x1b[3 q", style(CursorShape::Underline, true)),
        (b"\x1b[4 q", style(CursorShape::Underline, false)),
        (b"\x1b[5 q", style(CursorShape::Bar, true)),
        (b"\x1b[6 q", style(CursorShape::Bar, false)),
        (b"\x1b[?12h", style(CursorShape::Bar, true)),
        (b"\x1b[?12l", style(CursorShape::Bar, false)),
        (b"\x1b[0 q", style(CursorShape::Block, true)),
    ] {
        s.feed(seq);
        assert_eq!(s.cursor_style(), expected, "{seq:?}");
    }
}

#[test]
fn another_default_cursor() {
    use vts_core::{CursorShape, CursorStyle};
    let mine = CursorStyle {
        shape: CursorShape::Bar,
        blinking: false,
    };
    let mut s = engine(10, 3);
    s.feed(b"1\r\n2\r\n3\r\n4");
    s.set_cursor(mine, true);
    assert_eq!(s.cursor_style(), mine);
    // Nothing else changes.
    assert_eq!((s.scrollback_lines(), s.cell(0, 2).ch), (1, '4'));
    // The host's choice goes first until it gives it up.
    s.feed(b"\x1b[3 q");
    s.set_cursor(mine, true);
    assert_eq!(s.cursor_style().shape, CursorShape::Underline);
    s.feed(b"\x1b[0 q");
    assert_eq!(s.cursor_style(), mine);
}

#[test]
fn what_the_host_leaves_alone_stays_the_users() {
    use vts_core::{CursorShape, CursorStyle};
    let style = |shape, blinking| CursorStyle { shape, blinking };
    // What `tput cnorm` and tmux send, and the question about mode 12: neither is about the shape.
    for seq in [&b"\x1b[?12l\x1b[?25h"[..], b"\x1b[?12h", b"\x1b[?12$p"] {
        let mut s = engine(10, 3);
        s.feed(seq);
        s.set_cursor(style(CursorShape::Bar, true), true);
        assert_eq!(s.cursor_style().shape, CursorShape::Bar, "{seq:?}");
    }
    // A question changes nothing at all.
    let mut s = engine(10, 3);
    s.feed(b"\x1b[?12$p");
    s.set_cursor(style(CursorShape::Underline, false), true);
    assert_eq!(s.cursor_style(), style(CursorShape::Underline, false));
    // Mode 12 is about blinking only, until DECSCUSR 0 gives it up.
    s.feed(b"\x1b[?12h");
    s.set_cursor(style(CursorShape::Bar, false), true);
    assert_eq!(s.cursor_style(), style(CursorShape::Bar, true));
    s.feed(b"\x1b[0 q");
    assert_eq!(s.cursor_style(), style(CursorShape::Bar, false));
    // A shape alone (OSC 50) is not about blinking.
    s.feed(b"\x1b]50;CursorShape=2\x07");
    s.set_cursor(style(CursorShape::Block, true), true);
    assert_eq!(s.cursor_style(), style(CursorShape::Underline, true));
}

#[test]
fn the_users_cursor_alone_when_the_host_may_not_change_it() {
    use vts_core::{CursorShape, CursorStyle};
    let mine = CursorStyle {
        shape: CursorShape::Bar,
        blinking: true,
    };
    let mut s = engine(10, 3);
    s.set_cursor(mine, false);
    for seq in [&b"\x1b[?12l"[..], b"\x1b[2 q", b"\x1b]50;CursorShape=2\x07"] {
        s.feed(seq);
        assert_eq!(s.cursor_style(), mine, "{seq:?}");
    }
    // The answer is about what is shown.
    s.feed(b"\x1b[?12$p");
    assert_eq!(reply(&mut s), b"\x1b[?12;1$y");
    // Hiding is another matter.
    s.feed(b"\x1b[?25l");
    assert_eq!(s.cursor(), None);
    // What the host has asked for counts again once it may.
    s.set_cursor(mine, true);
    assert_eq!(s.cursor_style().shape, CursorShape::Underline);
    assert!(!s.cursor_style().blinking);
}

#[test]
fn demo_page_fits_and_ends_at_the_prompt() {
    let mut s = engine(128, 48);
    vts_core::sample::demo_page(128, &mut |b| s.feed(b));
    let rows = text(&s);
    assert!(
        rows[0].starts_with("VTS1176 main loop demo"),
        "{:?}",
        rows[0]
    );
    let (col, row) = s.cursor().unwrap();
    assert!(
        rows[row as usize].ends_with("VT220: $"),
        "{:?}",
        rows[row as usize]
    );
    assert_eq!(col as usize, rows[row as usize].chars().count() + 1);
    assert!(row < vts_core::sample::DEMO_PAGE_ROWS);
    // Bold title, then a double-underlined word.
    assert!(s.cell(0, 0).attrs.has(Attrs::BOLD));
    let attrs = rows[2].find("double").map(|i| s.cell(i as u16, 2).attrs);
    assert_eq!(attrs, Some(Attrs(Attrs::DOUBLE_UNDERLINE)));
}

/// A row read at once is the same as its cells read one by one, whatever
/// colours and attributes change along it.
#[test]
fn cells_match_single_cells() {
    let mut s = Alacritty::new(20, 3, (8, 16));
    s.feed(b"ab\x1b[31mcd\x1b[1mef\x1b[7mgh\x1b[0mi\tj\x1b[8mkl\x1b[0m\r\n");
    s.feed("\x1b[4;38;5;100mx\x1b[48;2;1;2;3my\x1b[24mz\x1b[0m\u{4e2d}\x1b[5;9mq".as_bytes());
    s.feed(b"\x1b[2;21mw\x1b]4;1;rgb:12/34/56\x1b\\");
    for reverse in [&b""[..], b"\x1b[?5h"] {
        s.feed(reverse);
        // Past the right edge and below the last row too.
        for row in 0..5 {
            for col in 0..23 {
                let mut cells = [Cell {
                    ch: '!',
                    ..Cell::default()
                }; 21];
                s.cells(col, row, &mut cells);
                for (i, cell) in cells.iter().enumerate() {
                    assert_eq!(*cell, s.cell(col + i as u16, row), "{col}+{i},{row}");
                }
            }
        }
    }
}

#[test]
fn a_theme_is_drawn_and_told_to_hosts() {
    let rgb = |v| vts_core::Rgb { r: v, g: v, b: v };
    let mut theme = screen::Theme::DEFAULT;
    (theme.foreground, theme.background) = (rgb(0x11), rgb(0x22));
    theme.ansi[1] = rgb(0x33);
    let mut s = Alacritty::new(10, 2, (8, 16));
    s.set_theme(theme);
    s.feed(b"a\x1b[31mb");
    assert_eq!((s.cell(0, 0).fg, s.cell(0, 0).bg), (rgb(0x11), rgb(0x22)));
    assert_eq!(s.cell(1, 0).fg, rgb(0x33));
    assert_eq!(s.background(), rgb(0x22));
    // Colours that the host asks for, sets and resets.
    let mut buf = [0; 200];
    s.feed(b"\x1b]10;?\x07\x1b]11;?\x07\x1b]4;1;?\x07");
    let len = s.take_reply(&mut buf);
    let said = core::str::from_utf8(&buf[..len]).unwrap();
    for wanted in ["10;rgb:1111/", "11;rgb:2222/", "4;1;rgb:3333/"] {
        assert!(said.contains(wanted), "{said:?}");
    }
    s.feed(b"\x1b]11;#444444\x07");
    assert_eq!(s.background(), rgb(0x44));
    s.feed(b"\x1b]111\x07");
    assert_eq!(s.background(), rgb(0x22));
}

/// Programs set a colour and ask for it, to put it back later or to see whether that worked.
#[test]
fn colours_that_the_host_has_set_are_told() {
    let rgb = |v| vts_core::Rgb { r: v, g: v, b: v };
    let mut s = Alacritty::new(10, 2, (8, 16));
    let mut theme = screen::Theme::DEFAULT;
    (theme.foreground, theme.background) = (rgb(0x11), rgb(0x22));
    s.set_theme(theme);
    let mut buf = [0; 100];
    let mut ask = |s: &mut Alacritty, query: &str| {
        s.feed(format!("\x1b]{query};?\x07").as_bytes());
        let len = s.take_reply(&mut buf);
        String::from_utf8(buf[..len].to_vec()).unwrap()
    };
    for (query, set, reset, default) in [
        ("10", "10;#444444", "110", "1111/1111/1111"),
        ("11", "11;#444444", "111", "2222/2222/2222"),
        ("12", "12;#444444", "112", "1111/1111/1111"),
        ("4;200", "4;200;#444444", "104;200", "ffff/0000/d7d7"),
    ] {
        let answer = |c: &str| format!("\x1b]{query};rgb:{c}\x07");
        assert_eq!(ask(&mut s, query), answer(default));
        s.feed(format!("\x1b]{set}\x07").as_bytes());
        assert_eq!(ask(&mut s, query), answer("4444/4444/4444"));
        s.feed(format!("\x1b]{reset}\x07").as_bytes());
        assert_eq!(ask(&mut s, query), answer(default));
    }
}

/// As in xterm, both resets bring back the 256 colours, but not the default ones.
#[test]
fn a_reset_brings_back_the_palette() {
    let grey = vts_core::Rgb {
        r: 0x44,
        g: 0x44,
        b: 0x44,
    };
    for reset in ["\x1bc", "\x1b[!p"] {
        let mut s = Alacritty::new(4, 1, (8, 16));
        for index in ["1", "200", "255"] {
            let text = format!("\x1b[H\x1b[38;5;{index}mx");
            s.feed(text.as_bytes());
            let before = s.cell(0, 0).fg;
            s.feed(format!("\x1b]4;{index};#444444\x07\x1b]11;#444444\x07").as_bytes());
            assert_eq!(s.cell(0, 0).fg, grey, "{index}");
            // The soft reset leaves the text, so the renderer has to draw it again.
            damage(&mut s);
            s.feed(reset.as_bytes());
            assert!(damage(&mut s).contains(&Damage::All), "{reset:?}");
            s.feed(text.as_bytes());
            assert_eq!(s.cell(0, 0).fg, before, "{index} {reset:?}");
            assert_eq!(s.background(), grey, "{reset:?}");
        }
    }
}

/// Synchronized updates (mode 2026): nothing waits for the end but the picture.
#[test]
fn a_synchronized_update_is_open_until_its_end() {
    let mut s = Alacritty::new(10, 2, (8, 16));
    let mut buf = [0; 40];
    let mut mode = |s: &mut Alacritty| {
        s.feed(b"\x1b[?2026$p");
        let len = s.take_reply(&mut buf);
        buf[..len].to_vec()
    };
    assert!(!s.is_updating());
    assert_eq!(mode(&mut s), b"\x1b[?2026;2$y");
    s.feed(b"\x1b[?2026ha");
    assert!(s.is_updating());
    assert_eq!(s.cell(0, 0).ch, 'a');
    assert_eq!(mode(&mut s), b"\x1b[?2026;1$y");
    s.feed(b"\x1b[?2026l");
    assert!(!s.is_updating());
    assert_eq!(mode(&mut s), b"\x1b[?2026;2$y");
    // It took too long, or the terminal was reset.
    s.feed(b"\x1b[?2026h");
    s.end_update();
    assert!(!s.is_updating());
    s.feed(b"\x1b[?2026h\x1bc");
    assert!(!s.is_updating());
}

#[test]
fn bracketed_paste_is_on_while_the_host_wants_it() {
    let mut s = Alacritty::new(10, 2, (8, 16));
    assert!(!s.bracketed_paste());
    s.feed(b"\x1b[?2004h");
    assert!(s.bracketed_paste());
    s.feed(b"\x1b[?2004l");
    assert!(!s.bracketed_paste());
}

#[test]
fn what_the_host_wants_of_the_mouse() {
    use vts_core::mousereport::{Encoding, Tracking};
    let mut s = engine(10, 2);
    let modes = |s: &mut Alacritty, on: &str| {
        s.feed(std::format!("\x1b[?{on}").as_bytes());
        s.mouse_modes()
    };
    for (on, tracking) in [
        ("0h", Tracking::Off),
        ("1000h", Tracking::Clicks),
        ("1002h", Tracking::Drag),
        ("1003h", Tracking::All),
        ("1003l", Tracking::Off),
    ] {
        assert_eq!(modes(&mut s, on).tracking, tracking, "{on}");
    }
    for (on, encoding) in [
        ("0h", Encoding::Bytes),
        ("1005h", Encoding::Utf8),
        ("1006h", Encoding::Sgr),
        ("1006l", Encoding::Bytes),
    ] {
        assert_eq!(modes(&mut s, on).encoding, encoding, "{on}");
    }
    assert!(!s.mouse_modes().wheel_keys);
    assert!(modes(&mut s, "1049h").wheel_keys);
    assert!(!modes(&mut s, "1007l").wheel_keys);
    assert!(modes(&mut s, "1007h").wheel_keys);
    assert!(!s.mouse_modes().app_cursor);
    assert!(modes(&mut s, "1h").app_cursor);
    assert!(!modes(&mut s, "1049l").wheel_keys);
}

/// It may stop before that, but gets on each time.
fn to_update_end(s: &mut Alacritty, bytes: &[u8]) -> (usize, bool) {
    let mut used = 0;
    while used < bytes.len() {
        let (n, ended) = s.feed_to_update_end(&bytes[used..]);
        assert!(n > 0);
        used += n;
        if ended {
            return (used, true);
        }
    }
    (used, false)
}

#[test]
fn feeding_stops_where_an_update_ends() {
    let mut s = Alacritty::new(10, 2, (8, 16));
    let text = b"a\x1b[?2026hb\x1b[?2026hc\x1b[?2026l\x1b[?2026hd\x1b[?2026l\x1b[?2026le";
    assert_eq!(to_update_end(&mut s, text), (27, true));
    assert_eq!((s.cell(2, 0).ch, s.cell(3, 0).ch), ('c', ' '));
    assert_eq!(to_update_end(&mut s, &text[27..]), (17, true));
    assert_eq!((s.cell(3, 0).ch, s.cell(4, 0).ch), ('d', ' '));
    // An end without a beginning is nothing to stop for.
    assert_eq!(to_update_end(&mut s, &text[44..]), (9, false));
    assert_eq!(s.cell(4, 0).ch, 'e');
    // The sequence can come in two parts, and with another mode.
    assert_eq!(to_update_end(&mut s, b"\x1b[?2026h\x1b[?20"), (13, false));
    assert_eq!(to_update_end(&mut s, b"26;25lf"), (6, true));
}

/// The caller looks at the clock after each of them. A few hundred bytes would otherwise be
/// work for seconds, until the watchdog restarts the board.
#[test]
fn feeding_stops_after_much_work() {
    for unit in [
        &b"\x1b[65535b"[..],
        b"\x1b#8",
        b"\x1bc",
        b"\x1b[J",
        b"\x1b[3J",
        b"\x1b[99S",
        b"\x1b[99T",
        b"\x1b[99L",
        b"\x1b[99M",
        b"\x1b[?1049h",
        b"\x1b[?25;1049l",
        b"\x1b[?3h",
        b"\x1b[22t",
        b"\x1b[23t",
    ] {
        let mut s = engine(80, 24);
        s.feed(b"x");
        let used = s.feed_to_update_end(&unit.repeat(3));
        assert_eq!(used, (unit.len(), false), "{}", unit.escape_ascii());
    }
    // What programs send all the time does not stop it.
    let mut s = engine(20, 5);
    let text = b"\x1b[?25lx\x1b[10b\x1b[K\x1b[31m\x1b[5;1H\n\x1b[?25h\x1b[?1h";
    assert_eq!(s.feed_to_update_end(text), (text.len(), false));
}

#[test]
fn a_character_is_repeated_for_one_screen_at_most() {
    let mut s = engine(20, 5);
    s.feed(b"x\x1b[65535b");
    let full = "x".repeat(20);
    assert_eq!(text(&s), [&full, &full, &full, &full, "x"]);
    assert_eq!(s.scrollback_lines(), 1);
    check(6, 2, b"ab\x1b[3b\x1b[b", &["abbbbb", ""]);
}

#[test]
fn deleting_more_than_there_is_keeps_what_is_left_of_the_cursor() {
    check(8, 1, b"abcdefgh\x1b[1;5H\x1b[7P", &["abcd"]);
    check(8, 1, b"abcdefgh\x1b[1;5H\x1b[2P", &["abcdgh"]);
    check(8, 1, b"abcdefgh\x1b[1;8H\x1b[P", &["abcdefg"]);
    check(8, 1, b"abcdefgh\x1b[1;1H\x1b[99P", &[""]);
}

/// Half of one would be worse than none.
#[test]
fn answers_are_taken_whole() {
    let mut s = engine(20, 5);
    s.feed(&b"\x1b[5n".repeat(3));
    let mut buf = [0; 10];
    assert_eq!(s.take_reply(&mut buf[..3]), 0);
    assert_eq!(s.take_reply(&mut buf), 8);
    assert_eq!(buf[..8], *b"\x1b[0n\x1b[0n");
    assert_eq!(s.take_reply(&mut buf), 4);
    assert_eq!(s.take_reply(&mut buf), 0);
}

/// What `take_damage` reports, as (row, left, right).
fn spans(s: &mut Alacritty) -> Vec<(u16, u16, u16)> {
    let mut spans = Vec::new();
    s.take_damage(&mut |d| match d {
        Damage::Span { row, left, right } => spans.push((row, left, right)),
        Damage::All => panic!("only a part has changed"),
    });
    spans
}

/// A character over the right half of a wide one clears the left half, too.
#[test]
fn half_a_wide_character_is_damage() {
    let mut s = engine(6, 1);
    s.feed("a漢\x1b[3G".as_bytes());
    s.take_damage(&mut |_| {});
    s.feed(b"b");
    assert_eq!(text(&s), ["a b"]);
    assert_eq!(spans(&mut s), [(0, 1, 3)]);
}

#[test]
fn erased_characters_are_damage_and_no_more() {
    for (input, right) in [(&b"\x1b[2X"[..], 3), (b"\x1b[9X", 5), (b"\x1b[0X", 2)] {
        let mut s = engine(6, 1);
        s.feed(b"abcdef\x1b[3G");
        s.take_damage(&mut |_| {});
        s.feed(input);
        assert_eq!(spans(&mut s), [(0, 2, right)]);
    }
}

/// Below the scroll region the last line does not scroll: a long text goes on in its first column.
#[test]
fn text_that_wraps_on_the_last_line_is_damage() {
    let mut s = engine(6, 3);
    s.feed(b"\x1b[1;2r\x1b[3;4H");
    s.take_damage(&mut |_| {});
    s.feed(b"abcd");
    assert_eq!(text(&s), ["", "", "d  abc"]);
    assert_eq!(spans(&mut s), [(2, 0, 5)]);
}

fn place(col: u16, row: u16, right: bool) -> Place {
    Place {
        at: (col, row),
        right,
    }
}

/// Select from the left of one cell to the right of another.
fn select(s: &mut Alacritty, unit: Unit, from: (u16, u16), to: (u16, u16)) -> Option<String> {
    s.select(unit, place(from.0, from.1, false));
    s.select_to(place(to.0, to.1, true));
    s.selected_text()
}

#[test]
fn selected_text() {
    let mut s = engine(12, 4);
    s.feed("one two  \r\nżółw a\u{301} 漢字\r\n(a (b) c)".as_bytes());
    let mut take = |unit, from, to| select(&mut s, unit, from, to);
    assert_eq!(take(Unit::Cells, (1, 0), (1, 0)).as_deref(), Some("n"));
    let two = take(Unit::Cells, (4, 0), (3, 1));
    assert_eq!(two.as_deref(), Some("two\nżółw"));
    // Backwards: from the left of the w to the right of the first t.
    let back = take(Unit::Cells, (5, 0), (3, 0));
    assert_eq!(back.as_deref(), Some("t"));
    assert_eq!(take(Unit::Words, (5, 0), (5, 0)).as_deref(), Some("two"));
    let words = take(Unit::Words, (5, 0), (1, 1));
    assert_eq!(words.as_deref(), Some("two\nżółw"));
    let all = take(Unit::Words, (0, 2), (0, 2));
    assert_eq!(all.as_deref(), Some("(a (b) c)"));
    // Half of a wide character is all of it.
    assert_eq!(take(Unit::Cells, (8, 1), (9, 1)).as_deref(), Some("漢字"));
    // A line without its end.
    let line = take(Unit::Lines, (3, 1), (3, 1));
    assert_eq!(line.as_deref(), Some("żółw a\u{301} 漢字"));
    assert_eq!(take(Unit::Lines, (0, 3), (0, 3)), None);
    // Off the screen.
    assert_eq!(take(Unit::Cells, (99, 99), (99, 99)), None);

    // A click alone selects nothing.
    s.select(Unit::Cells, place(1, 0, false));
    assert_eq!(s.selected_text(), None);
}

/// Lines that go on in the next one are one.
#[test]
fn selected_text_that_wraps() {
    let mut s = engine(5, 4);
    s.feed("abcdefgh\r\nab漢字".as_bytes());
    let line = select(&mut s, Unit::Lines, (1, 1), (1, 1));
    assert_eq!(line.as_deref(), Some("abcdefgh"));
    let word = select(&mut s, Unit::Words, (4, 0), (4, 0));
    assert_eq!(word.as_deref(), Some("abcdefgh"));
    // The cell before a wide character that had no room stands for it.
    assert_eq!(text(&s), ["abcde", "fgh", "ab漢", "字"]);
    let wide = select(&mut s, Unit::Cells, (0, 2), (4, 2));
    assert_eq!(wide.as_deref(), Some("ab漢字"));
}

#[test]
fn the_second_half_of_a_wide_character_alone() {
    let mut s = engine(6, 1);
    s.feed("漢x\x1b[1;1H\x1b[P".as_bytes());
    let line = select(&mut s, Unit::Lines, (0, 0), (0, 0));
    assert_eq!(line.as_deref(), Some("x"));
    assert_eq!(marked(&mut s), ["######"]);
}

/// The cells that are drawn as selected, one string per row.
fn marked(s: &mut Alacritty) -> Vec<String> {
    s.take_damage(&mut |_| {});
    let (cols, rows) = s.size();
    let mark = |col, row| {
        let cell = s.cell(col, row);
        assert_ne!(cell.fg, cell.bg);
        if cell.bg == s.background() { '.' } else { '#' }
    };
    let row = |row| (0..cols).map(|col| mark(col, row)).collect();
    (0..rows).map(row).collect()
}

#[test]
fn the_selection_is_drawn() {
    let mut s = engine(6, 3);
    s.feed("abcdef\r\na漢b\r\nc".as_bytes());
    s.take_damage(&mut |_| {});
    // The cursor's cell counts as changed each time.
    let spans = |s: &mut Alacritty| {
        let mut spans = spans(s);
        assert_eq!(spans.remove(0), (2, 1, 1));
        spans
    };
    assert_eq!(spans(&mut s), []);
    s.select(Unit::Cells, place(4, 0, false));
    assert_eq!(spans(&mut s), []);
    s.select_to(place(1, 1, true));
    // Both halves of the wide character.
    assert_eq!(spans(&mut s), [(0, 4, 5), (1, 0, 2)]);
    assert_eq!(marked(&mut s), ["....##", "###...", "......"]);
    // Only the rows where it changes.
    s.select_to(place(3, 1, true));
    assert_eq!(spans(&mut s), [(1, 0, 2), (1, 0, 3)]);
    s.select(Unit::Cells, place(0, 2, false));
    assert_eq!(spans(&mut s), [(0, 4, 5), (1, 0, 3)]);
    assert_eq!(marked(&mut s), ["......"; 3]);
    // From the right half on.
    select(&mut s, Unit::Cells, (2, 1), (3, 1));
    assert_eq!(marked(&mut s), ["......", ".###..", "......"]);
}

#[test]
fn the_selection_follows_its_text() {
    let mut s = engine(6, 3);
    s.feed(b"one\r\ntwo\r\nend");
    select(&mut s, Unit::Words, (0, 1), (0, 1));
    assert_eq!(marked(&mut s), ["......", "###...", "......"]);
    s.feed(b"\r\n");
    assert_eq!(marked(&mut s), ["###...", "......", "......"]);
    s.feed(b"more\r\n");
    assert_eq!(marked(&mut s), ["......"; 3]);
    assert_eq!(s.selected_text().as_deref(), Some("two"));
}

#[test]
fn the_selection_goes_when_its_text_changes() {
    for (input, stays) in [
        (&b"x"[..], false),
        (b"\x1b[3;1Hx", true),
        (b"\x1b[2;5Hx", false),
        (b"\x1b[2;4H\xcc\x81", false),
        (b"\x1b[@", false),
        (b"\x1b[P", false),
        (b"\x1b[X", false),
        (b"\x1b[K", false),
        (b"\x1b[J", false),
        (b"\x1b#8", false),
        (b"\x1b[?1049h", false),
        (b"\x1bc", false),
        // Over the end of the line before, a wide character that has no room there.
        (b"\x1b[1;6H\xe6\xbc\xa2", false),
        (b"\x1b[3;1H\x1b[K\x1b[31m", true),
        (b"\x1b[1;1H", true),
    ] {
        let mut s = engine(6, 3);
        s.feed(b"one\r\ntwo\r\nend\x1b[2;1H");
        select(&mut s, Unit::Words, (0, 1), (0, 1));
        s.feed(input);
        assert_eq!(s.selected_text().is_some(), stays, "{input:?}");
        let marks = marked(&mut s).concat().contains('#');
        assert_eq!(marks, stays, "{input:?}");
    }
}

#[test]
fn the_title() {
    let mut s = engine(20, 2);
    assert_eq!(s.title(), "");
    s.feed("\x1b]0;żółw: mc\x07".as_bytes());
    assert_eq!(s.title(), "żółw: mc");
    s.feed(b"\x1b]2;a;b\x1b\\");
    assert_eq!(s.title(), "a;b");
    // Only the icon's name.
    s.feed(b"\x1b]1;icon\x07");
    assert_eq!(s.title(), "a;b");
    // Kept by a program that sets its own, and brought back.
    s.feed(b"\x1b[22;0t\x1b]2;vim\x07");
    assert_eq!(s.title(), "vim");
    s.feed(b"\x1b[23;0t");
    assert_eq!(s.title(), "a;b");
    // A host that asks for it gets no answer.
    s.feed(b"\x1b[21t\x1b[20t\x1b]2;?\x07");
    assert_eq!(s.take_reply(&mut [0; 64]), 0);

    // No more than ten are kept, the last ones.
    for i in 0..30 {
        s.feed(format!("\x1b]2;{i}\x07\x1b[22t").as_bytes());
    }
    for i in (20..30).rev() {
        s.feed(b"\x1b[23t");
        assert_eq!(s.title(), format!("{i}"));
    }
    s.feed(b"\x1b[23t");
    assert_eq!(s.title(), "20");
    s.feed(&[&b"\x1b]2;"[..], &[b'x'; 100_000], b"\x07"].concat());
    assert!(s.title().len() <= 1024);
    s.feed(b"\x1bc");
    assert_eq!(s.title(), "");
}

/// OSC 52: whole texts only, no answer to a host that wants to read, and one buffer for all the
/// names that xterm has.
#[test]
fn the_host_fills_the_clipboard() {
    let mut s = engine(20, 2);
    assert_eq!(s.take_copied(), None);
    for name in ["c", "p", "s", ""] {
        s.feed(std::format!("\x1b]52;{name};xbzFgsSHIGFiYwo=\x07").as_bytes());
        assert_eq!(s.take_copied().as_deref(), Some("żłć abc\n"), "{name}");
        assert_eq!(s.take_copied(), None);
    }
    s.feed(b"\x1b]52;c;\x1b\\");
    assert_eq!(s.take_copied().as_deref(), Some(""));
    // Not base64, not UTF-8, and a question.
    for wrong in ["a", "%%%%", "/w==", "?"] {
        s.feed(std::format!("\x1b]52;c;{wrong}\x07").as_bytes());
        assert_eq!(s.take_copied(), None, "{wrong}");
    }
    let mut buf = [0; 100];
    assert_eq!(s.take_reply(&mut buf), 0);

    if cfg!(miri) {
        return; // It would take minutes.
    }
    // "aaa" in base64.
    let long = |groups| ["\x1b]52;c;", &"YWFh".repeat(groups), "\x07"].concat();
    s.feed(long(21_845).as_bytes());
    assert_eq!(s.take_copied().map(|t| t.len()), Some(65_535));
    s.feed(long(22_000).as_bytes());
    assert_eq!(s.take_copied(), None);
    // A question at the end of a long text, and a mistake in it.
    for wrong in ["?", "%%%%"] {
        s.feed(
            ["\x1b]52;c;", &"YWFh".repeat(1000), wrong, "\x07"]
                .concat()
                .as_bytes(),
        );
        assert_eq!(s.take_copied(), None, "{wrong}");
    }
    // With this name all of the text but the question mark has gone ahead.
    s.feed(
        ["\x1b]52;cc;", &"YWFh".repeat(255), "?\x07"]
            .concat()
            .as_bytes(),
    );
    assert_eq!(s.take_copied(), None);
    // Nothing of them is left for the next one.
    s.feed(long(1000).as_bytes());
    assert_eq!(s.take_copied().map(|t| t.len()), Some(3000));
    assert_eq!(s.cursor(), Some((0, 0)), "nothing of it is text");
}
