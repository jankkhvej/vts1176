//! How long the parser phase cannot look at the clock (`vts.run=parser-bench`).
//!
//! The main loop feeds host output in slices and reads the clock between them, so the phase
//! passes its budget by one step at most. Here the sequences that are the most work for their
//! length go the same way, with a full scrollback, and the longest step of each is logged. In
//! QEMU with counted instructions the numbers repeat exactly.

use alloc::vec::Vec;
use core::fmt::Write;

use vts_core::memory;
use vts_core::sample;
use vts_core::screen::Screen;
use vts_term::Alacritty;

use crate::mainloop::SLICE;
use crate::{console, heap, timer, watchdog};

/// The panel with the larger font.
const COLS: u16 = 128;
const ROWS: u16 = 48;
/// More than the scrollback keeps.
const LINES: u32 = 1_200;
/// The longest text that the clipboard takes, in groups of four characters of base64.
const GROUPS: usize = 64 * 1024 / 3;

/// What is on the screen and in the scrollback before a sequence comes.
#[derive(Clone, Copy)]
enum Before {
    Text,
    /// Each cell has memory of its own.
    Marks,
}

fn in_use() -> usize {
    heap::stats().map_or(0, |s| s.in_use)
}

/// Feed `bytes` as the main loop does. Returns the longest step and all of them together, in
/// microseconds.
fn feed(screen: &mut Alacritty, bytes: &[u8], limit: usize) -> (u64, u64) {
    let (mut longest, mut total) = (0, 0);
    for slice in bytes.chunks(SLICE) {
        let mut rest = slice;
        while !rest.is_empty() {
            let start = timer::now();
            let (used, _) = screen.feed_to_update_end(rest);
            memory::enforce(screen, in_use(), limit);
            let took = timer::now() - start;
            longest = longest.max(took);
            total += took;
            rest = rest.get(used..).unwrap_or_default();
        }
        watchdog::kick();
    }
    // The main loop does this when it has time.
    loop {
        let start = timer::now();
        let more = screen.free_dropped();
        let took = timer::now() - start;
        longest = longest.max(took);
        total += took;
        if !more {
            break;
        }
        watchdog::kick();
    }
    (longest, total)
}

fn filled(before: Before) -> Alacritty {
    let mut screen = Alacritty::new(COLS, ROWS, (16, 32));
    let mut line = [0; 1024];
    for n in 0..LINES {
        let len = match before {
            Before::Text => sample::text_line(n, COLS, &mut line),
            Before::Marks => sample::combining_line(COLS, &mut line),
        };
        screen.feed(line.get(..len).unwrap_or_default());
        watchdog::kick();
    }
    screen
}

/// Run all of them and log the results.
#[inline(never)] // its screen must not stay on the stack
pub(crate) fn run() {
    let no_limit = usize::MAX;
    let mut clipboard = Vec::from(*b"\x1b]52;c;");
    // A euro sign, three bytes: not the short way for ASCII.
    clipboard.extend(b"4oKs".iter().cycle().take(4 * GROUPS));
    clipboard.push(0x07);
    let many = |start: &[u8], piece: &[u8]| {
        let mut bytes = Vec::from(start);
        bytes.extend(piece.iter().cycle().take(SLICE / piece.len() * piece.len()));
        bytes
    };
    let region = many(b"\x1b[2;47r\x1b[47H", b"\n");
    let up = many(b"\x1b[H", b"\x1bM");
    let erase = many(b"", b"\x1b[2K");
    let delete = many(b"\x1b[H", b"\x1b[P");
    let insert = many(b"\x1b[H", b"\x1b[@");
    let tabs = many(b"\x1b[H", b"\x1b[Z");
    let cases: [(&str, Before, &[u8]); 18] = [
        ("clipboard", Before::Text, &clipboard),
        ("reset", Before::Text, b"\x1bc"),
        ("reset, marks", Before::Marks, b"\x1bc"),
        ("clear scrollback", Before::Text, b"\x1b[3J"),
        ("clear screen", Before::Text, b"\x1b[2J"),
        ("alternate screen", Before::Text, b"\x1b[?1049h"),
        ("scroll", Before::Text, b"\x1b[99S"),
        ("insert lines", Before::Text, b"\x1b[H\x1b[99L"),
        ("alignment test", Before::Text, b"\x1b#8"),
        ("repeat", Before::Text, b"x\x1b[65535b"),
        ("empty lines", Before::Text, &[b'\n'; SLICE]),
        ("empty lines, marks", Before::Marks, &[b'\n'; SLICE]),
        ("lines in a region", Before::Text, &region),
        ("lines up", Before::Text, &up),
        ("erase line", Before::Text, &erase),
        ("delete", Before::Text, &delete),
        ("insert", Before::Text, &insert),
        ("tabs back", Before::Text, &tabs),
    ];
    for (name, before, bytes) in cases {
        let mut screen = filled(before);
        let (longest, total) = feed(&mut screen, bytes, no_limit);
        let start = timer::now();
        let copied = screen.take_copied().map_or(0, |text| text.len());
        let _ = write!(
            console::Log,
            "parser-bench: {name}: longest step {longest} us of {total}, {copied} bytes copied, handed on in {} us\r\n",
            timer::now() - start,
        );
    }
    // The heap is over its limit.
    for (name, before) in [("trim", Before::Text), ("trim, marks", Before::Marks)] {
        let mut screen = filled(before);
        let limit = in_use() - 1;
        let (longest, _) = feed(&mut screen, b"x", limit);
        let _ = write!(
            console::Log,
            "parser-bench: {name}: longest step {longest} us, {} lines left\r\n",
            screen.scrollback_lines(),
        );
    }
    let _ = write!(console::Log, "parser-bench: done\r\n");
}
