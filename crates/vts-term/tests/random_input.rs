//! Random output of a host against the terminal engine: text and control sequences, whole,
//! broken and with absurd numbers, split at random places, with changes of the screen's size.
//!
//! What `Screen` promises must hold: no panic, the same screen however the input is split,
//! every changed cell reported, a cursor inside the screen, and memory within its limits. All
//! is repeatable: a session depends only on its number.
//!
//! `VTS_SESSIONS=100000 cargo test --release -p vts-term --test random_input` runs more.

use vts_core::mouseselect::{Place, Unit};
use vts_core::screen::{Damage, Screen};
use vts_core::{Cell, CursorShape, CursorStyle};
use vts_term::{Alacritty, REPLY_LIMIT};

/// xorshift64*.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, end: usize) -> usize {
        ((self.next() >> 32) as usize) % end
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn of<T: Copy>(&mut self, list: &[T]) -> T {
        list[self.below(list.len())]
    }
}

/// A number in a control sequence: mostly near the screen's size, sometimes absurd.
fn number(r: &mut Random, out: &mut Vec<u8>) {
    let number = match r.below(12) {
        0 => return,
        1 => 0,
        2 => r.of(&[255, 256, 999, 32767, 32768, 65535, 65536]),
        3 => r.of(&[2_147_483_647, 4_294_967_295, 4_294_967_296, 99_999_999_999]),
        _ => r.below(40) as u64,
    };
    out.extend(number.to_string().bytes());
}

fn numbers(r: &mut Random, out: &mut Vec<u8>) {
    // More than the 32 that the parser keeps, now and then.
    let count = if r.one_in(30) { 40 } else { r.below(5) };
    for i in 0..count {
        if i > 0 {
            out.push(if r.one_in(6) { b':' } else { b';' });
        }
        number(r, out);
    }
}

/// Private modes that the engine knows, and some that it does not.
const MODES: [u16; 27] = [
    1, 3, 5, 6, 7, 12, 25, 40, 45, 47, 69, 1000, 1002, 1003, 1004, 1005, 1006, 1007, 1042, 1047,
    1048, 1049, 2004, 2026, 2027, 9999, 0,
];

/// Something that a host may send.
fn piece(r: &mut Random, out: &mut Vec<u8>) {
    match r.below(20) {
        0..=5 => {
            const LETTERS: [&str; 14] = [
                "a", "b", " ", "Z", "ż", "ї", "漢", "字", "🔑", "e\u{301}", "\u{200d}", "\u{fe0f}",
                "─", "\u{ad}",
            ];
            for _ in 0..r.below(60) {
                out.extend(r.of(&LETTERS).bytes());
            }
        }
        6 | 7 => {
            out.extend((0..=r.below(4)).map(|_| r.of(b"\r\n\n\n\x08\t\x07\x0b\x0c\x0e\x0f\0\x7f")));
        }
        8..=12 => {
            out.extend(b"\x1b[");
            if r.one_in(5) {
                out.push(r.of(b"?><=!"));
            }
            numbers(r, out);
            if r.one_in(6) {
                out.push(r.of(b" $\"'*!#"));
            }
            out.push(r.of(b"@ABCDEFGHIJKLMPSTXZ`abcdefghilmnpqrstuwxyz{|}~"));
        }
        13 | 14 => {
            let mode = r.of(&MODES);
            let set = r.of(b"hhlsr");
            out.extend(format!("\x1b[?{mode}{}", char::from(set)).bytes());
        }
        15 => {
            out.push(0x1b);
            out.extend(
                r.of(&[
                    "7", "8", "c", "D", "E", "H", "M", "Z", "=", ">", "#8", "#3", "(0", "(B", ")0",
                    "n", "o", "N", "O", "%G", "\\", "6", "9",
                ])
                .bytes(),
            );
        }
        16 => {
            out.extend(b"\x1b]");
            number(r, out);
            for _ in 0..r.below(4) {
                out.push(b';');
                out.extend(
                    r.of(&[
                        "?",
                        "rgb:ff/00/7f",
                        "#123456",
                        "#12",
                        "c",
                        "title",
                        "id=1",
                        "żó",
                        "1",
                        "300",
                    ])
                    .bytes(),
                );
            }
            out.extend(r.of(&["\x07", "\x1b\\", "", "\x18"]).bytes());
        }
        17 => {
            out.extend(b"\x1b");
            out.push(r.of(b"PX^_"));
            numbers(r, out);
            out.extend(r.of(&["$qm", "+q544e", "q", "|"]).bytes());
            out.extend((0..r.below(30)).map(|_| r.next() as u8));
            out.extend(r.of(&["\x1b\\", "", "\x1a"]).bytes());
        }
        18 => out.extend((0..r.below(40)).map(|_| r.next() as u8)),
        // A sequence that breaks off.
        _ => out.extend(
            r.of(&[
                "\x1b",
                "\x1b[",
                "\x1b[?",
                "\x1b[1;",
                "\x1b[38;5;",
                "\x1b]4;",
                "\x1bP",
                "\u{fffd}",
                "\x1b(",
                "\x1b#",
            ])
            .bytes(),
        ),
    }
    // Damage on the way.
    if r.one_in(10) && !out.is_empty() {
        let at = r.below(out.len());
        out[at] = r.next() as u8;
    }
}

fn size(r: &mut Random) -> (u16, u16) {
    match r.below(10) {
        0 => (r.below(4) as u16 + 1, r.below(4) as u16 + 1),
        1 => (240, 67),
        _ => (r.below(40) as u16 + 1, r.below(20) as u16 + 1),
    }
}

/// All that is on the screen, read row by row.
fn picture(s: &Alacritty) -> Vec<Vec<Cell>> {
    let (cols, rows) = s.size();
    let row = |row| {
        let mut cells = vec![Cell::default(); usize::from(cols)];
        s.cells(0, row, &mut cells);
        cells
    };
    (0..rows).map(row).collect()
}

/// What the renderer keeps: cells are read again only where the screen says that they changed.
///
/// Whether that was only a part of the screen.
fn follow(shown: &mut Vec<Vec<Cell>>, s: &mut Alacritty) -> bool {
    let (cols, rows) = s.size();
    let mut all = false;
    let mut spans = vec![];
    s.take_damage(&mut |damage| match damage {
        Damage::All => all = true,
        Damage::Span { row, left, right } => spans.push((row, left, right)),
    });
    if all {
        *shown = picture(s);
        return false;
    }
    for (row, left, right) in spans {
        assert!(
            row < rows && left <= right && right < cols,
            "span {row} {left} {right}"
        );
        for col in left..=right {
            shown[usize::from(row)][usize::from(col)] = s.cell(col, row);
        }
    }
    true
}

fn answers(s: &mut Alacritty) -> Vec<u8> {
    let mut all = vec![0; REPLY_LIMIT];
    let length = s.take_reply(&mut all);
    all.truncate(length);
    assert_eq!(s.take_reply(&mut [0; 64]), 0);
    all
}

/// What the sessions reached, all together. Without this a mistake in the test could leave the
/// screen empty, and it would still pass.
#[derive(Default, Debug)]
struct Seen {
    bytes: usize,
    answers: usize,
    scrollback: usize,
    partial: usize,
    held: usize,
    bells: usize,
    selected: usize,
    back: usize,
    freed: usize,
}

fn session(seed: u64, seen: &mut Seen) {
    let mut r = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let (cols, rows) = size(&mut r);
    // One takes all input at once, the other in pieces, as the main loop does it. Only the other
    // frees the memory of lines that are gone, now and then: that must not show.
    let mut whole = Alacritty::new(cols, rows, (8, 16));
    let mut split = Alacritty::new(cols, rows, (8, 16));
    let mut shown = picture(&split);
    split.take_damage(&mut |_| {});
    for _ in 0..r.below(12) + 1 {
        let mut input = vec![];
        // Too slow in Miri.
        if !cfg!(miri) && r.one_in(10) {
            // Enough lines that some must be freed when they go.
            for n in 0..r.below(400) {
                input.extend(format!("line {n}\r\n").bytes());
            }
        }
        for _ in 0..r.below(25) {
            piece(&mut r, &mut input);
        }
        seen.bytes += input.len();
        whole.feed(&input);
        let mut rest = &input[..];
        while !rest.is_empty() {
            let (now, later) = rest.split_at(1 + r.below(rest.len().min(100)));
            let mut now = now;
            while !now.is_empty() {
                let (used, _) = split.feed_to_update_end(now);
                assert!((1..=now.len()).contains(&used));
                now = &now[used..];
            }
            rest = later;
            if r.one_in(4) {
                seen.freed += usize::from(split.free_dropped());
            }
            if r.one_in(4) {
                seen.partial += usize::from(follow(&mut shown, &mut split));
            }
        }

        let before = split.size();
        follow(&mut shown, &mut split);
        assert_eq!(before.1 as usize, shown.len());
        let now = picture(&split);
        assert!(shown == now, "a changed cell that was not reported");
        for (row, cells) in (0..).zip(&now) {
            for (col, cell) in (0..).zip(cells) {
                assert_eq!(
                    *cell,
                    split.cell(col, row),
                    "cells() and cell() at {col}, {row}"
                );
            }
        }
        // What is drawn as selected is what it was then.
        whole.take_damage(&mut |_| {});
        assert!(
            now == picture(&whole),
            "input in pieces gives another screen"
        );
        assert_eq!(split.cursor(), whole.cursor());
        assert_eq!(split.cursor_style(), whole.cursor_style());
        assert_eq!(split.key_modes(), whole.key_modes());
        assert_eq!(split.background(), whole.background());
        assert_eq!(split.is_updating(), whole.is_updating());
        assert_eq!(split.scrollback_lines(), whole.scrollback_lines());
        assert_eq!(split.dropped_replies(), whole.dropped_replies());
        let selected = split.selected_text();
        assert_eq!(selected, whole.selected_text());
        seen.selected += usize::from(selected.is_some());
        let bell = split.take_bell();
        assert_eq!(bell, whole.take_bell());
        seen.bells += usize::from(bell);
        let answer = answers(&mut split);
        assert_eq!(answer, answers(&mut whole));
        if let Some((col, row)) = split.cursor() {
            assert!(col < before.0 && row < before.1, "cursor at {col}, {row}");
        }
        assert!(split.scrollback_lines() <= 1000);
        seen.answers += answer.len();
        seen.scrollback += split.scrollback_lines();
        seen.held += usize::from(split.is_updating());

        match r.below(8) {
            0 | 1 => {
                let (cols, rows) = size(&mut r);
                whole.resize(cols, rows);
                split.resize(cols, rows);
                follow(&mut shown, &mut split);
                assert!(shown == picture(&split), "after another size");
            }
            2 => {
                let lines = r.below(200);
                assert_eq!(whole.drop_scrollback(lines), split.drop_scrollback(lines));
            }
            3 => {
                whole.end_update();
                split.end_update();
                assert!(!split.is_updating());
            }
            4 => {
                let shape = r.of(&[CursorShape::Block, CursorShape::Underline, CursorShape::Bar]);
                let cursor = CursorStyle {
                    shape,
                    blinking: r.one_in(2),
                };
                whole.set_cursor(cursor, true);
                split.set_cursor(cursor, true);
            }
            _ => {}
        }
        if r.one_in(3) {
            // The view, up and down, held or not.
            let lines = r.of(&[-1000, -40, -7, -1, 0, 1, 2, 9, 40, 70, 1000]);
            for s in [&mut whole, &mut split] {
                s.hold_view();
                s.scroll_view(lines);
            }
        } else if r.one_in(3) {
            whole.release_view();
            split.release_view();
        }
        seen.back += usize::from(split.view_lines() > 0);
        if r.one_in(2) {
            // Also a place that is not on the screen.
            let mut place = || Place {
                at: (r.below(45) as u16, r.below(25) as u16),
                right: r.one_in(2),
            };
            let (from, to) = (place(), place());
            let unit = r.of(&[Unit::Cells, Unit::Words, Unit::Lines]);
            for s in [&mut whole, &mut split] {
                s.select(unit, from);
                s.select_to(to);
            }
        }
    }
}

#[test]
fn random_sessions() {
    let count =
        std::env::var("VTS_SESSIONS").map_or(1500, |v| v.parse().expect("VTS_SESSIONS: a number"));
    let mut seen = Seen::default();
    for seed in 1..=count {
        let run = std::panic::AssertUnwindSafe(|| session(seed, &mut seen));
        if let Err(e) = std::panic::catch_unwind(run) {
            eprintln!("session {seed} failed");
            std::panic::resume_unwind(e);
        }
    }
    println!("{count} sessions: {seen:?}");
    let enough = [
        seen.bytes / 1000,
        seen.answers,
        seen.scrollback / 100,
        seen.partial,
        seen.held * 10,
        seen.bells,
        seen.selected * 2,
        seen.back,
        seen.freed,
    ];
    // A few sessions alone say little.
    let few = count < 1000;
    assert!(few || enough.iter().all(|n| *n as u64 > count), "{seen:?}");
}
