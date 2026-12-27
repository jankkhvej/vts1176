//! Boot check of the terminal engine (`vts-term`: the alacritty fork
//! driven by our vte copy) on the target, until the main loop runs it for
//! real: it feeds sample host output through the same path the main loop
//! will use (`vts_core::memory::feed`, which enforces the heap limit after
//! each slice) and logs what it costs on the ARM11.
//!
//! Measured: heap bytes for an empty screen and per line of scrollback
//! (plain, and with the most combining marks a cell keeps), parsing speed
//! and the slowest slice, that a trim gives memory back, and that dropping
//! the engine frees all of it. Boot-time test code: the watchdog is kicked
//! between slices.

use core::fmt::Write;

use vts_board::resetnote::{Phase, Reason};
use vts_core::memory;
use vts_core::sample;
use vts_core::screen::Screen;
use vts_term::Alacritty;

use crate::{console, heap, note, timer, watchdog};

/// The panel's grid: Terminus 16x32 on the 2048x1536 logical screen
/// (brief, display plan).
const COLS: u16 = 128;
const ROWS: u16 = 48;
const CELL_PX: (u16, u16) = (16, 32);

/// Host output is fed in slices of up to this many bytes, as the main loop
/// will take it from the SSH receive buffer.
const SLICE: usize = 4096;
/// Plain lines fed: enough to fill the engine's scrollback (1,000 lines)
/// and the screen, then scroll a few hundred more through it.
const PLAIN_LINES: u32 = 1_500;
/// Lines with combining marks fed after the plain ones. They replace
/// plain lines in the full scrollback, so the heap grows by what they
/// cost beyond a plain line.
const MARKED_LINES: u32 = 100;

/// Collects sample lines into slices and feeds them, timing each slice.
struct Feeder {
    screen: Alacritty,
    buf: [u8; SLICE],
    len: usize,
    limit: usize,
    bytes: usize,
    slices: u32,
    total_us: u64,
    slowest_us: u64,
    dropped: usize,
}

impl Feeder {
    /// Add one line (`make` writes it into the free part of the buffer),
    /// feeding the slice first if the line might not fit.
    fn line(&mut self, longest: usize, make: impl FnOnce(&mut [u8]) -> usize) {
        if self.len + longest > SLICE {
            self.flush();
        }
        self.len += make(&mut self.buf[self.len..]);
    }

    fn flush(&mut self) {
        if self.len == 0 {
            return;
        }
        let start = timer::now();
        self.dropped += memory::feed(&mut self.screen, &self.buf[..self.len], self.limit, in_use);
        let took = timer::now() - start;
        self.total_us += took;
        self.slowest_us = self.slowest_us.max(took);
        self.bytes += self.len;
        self.slices += 1;
        self.len = 0;
        watchdog::kick();
    }
}

fn in_use() -> usize {
    heap::stats().map_or(0, |s| s.in_use)
}

/// Run the check and log the results. Needs the heap (see `heap::Sampled::start`).
#[inline(never)] // its screen must not stay on the stack
pub(crate) fn check() {
    let Some(stats) = heap::stats().filter(|s| s.size > 0) else {
        let _ = write!(console::Log, "engine: not checked, no heap\r\n");
        return;
    };
    note::set(Reason::Running(Phase::EngineCheck));
    let base = stats.in_use;
    let start = timer::now();
    let screen = Alacritty::new(COLS, ROWS, CELL_PX);
    let new_us = timer::now() - start;
    let empty = in_use() - base;

    let mut f = Feeder {
        screen,
        buf: [0; SLICE],
        len: 0,
        limit: memory::heap_limit(stats.size),
        bytes: 0,
        slices: 0,
        total_us: 0,
        slowest_us: 0,
        dropped: 0,
    };
    for n in 0..PLAIN_LINES {
        f.line(usize::from(COLS) + 16, |out| {
            sample::text_line(n, COLS, out)
        });
    }
    f.flush();
    let history = f.screen.scrollback_lines();
    let full = in_use() - base;
    let per_line = (full - empty) / history.max(1);
    let _ = write!(
        console::Log,
        "engine: {COLS}x{ROWS}, new in {new_us} us, empty {} KB, {history} lines of scrollback {} KB ({per_line} bytes/line)\r\n",
        empty >> 10,
        full >> 10,
    );
    let rate = |bytes: usize, us: u64| (bytes as u64 * 1_000_000 / us.max(1)) >> 10;
    let _ = write!(
        console::Log,
        "engine: parsed {} KB in {} ms ({} KB/s), {} slices of up to {SLICE} bytes, slowest {} us\r\n",
        f.bytes >> 10,
        f.total_us / 1000,
        rate(f.bytes, f.total_us),
        f.slices,
        f.slowest_us,
    );

    // Lines whose every cell holds the most combining marks.
    let (bytes, us) = (f.bytes, f.total_us);
    let longest = usize::from(COLS) * (1 + 2 * sample::MARKS_PER_CELL) + 2;
    for _ in 0..MARKED_LINES {
        f.line(longest, |out| sample::combining_line(COLS, out));
    }
    f.flush();
    let marked = in_use() - base;
    let extra = marked.saturating_sub(full) / MARKED_LINES as usize;
    let _ = write!(
        console::Log,
        "engine: {MARKED_LINES} lines with {} combining marks per cell: +{extra} bytes/line over plain, parsed at {} KB/s; heap limit {} MB, {} lines dropped\r\n",
        sample::MARKS_PER_CELL,
        rate(f.bytes - bytes, f.total_us - us),
        f.limit >> 20,
        f.dropped,
    );

    // A trim, as when the heap passes its limit: the older half of the
    // scrollback goes and its memory comes back.
    let before = in_use();
    let trimmed = memory::enforce(&mut f.screen, before, before - 1);
    while f.screen.free_dropped() {}
    let after = in_use();
    drop(f);
    let left = in_use() - base;
    let _ = write!(
        console::Log,
        "engine: trim dropped {trimmed} lines, {} -> {} KB in use; {}\r\n",
        (before - base) >> 10,
        (after - base) >> 10,
        if left == 0 {
            "all freed"
        } else {
            "NOT ALL FREED"
        },
    );
    if left != 0 {
        let _ = write!(console::Log, "engine: {left} bytes left on the heap\r\n");
    }
    note::set(Reason::Running(Phase::Boot));
}
