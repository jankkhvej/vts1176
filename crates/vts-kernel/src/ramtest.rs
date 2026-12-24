//! What of the RAM survives a restart (`vts.run=ram-test`)?
//!
//! The reset note (note.rs) has to be where the start of the firmware does not destroy it.
//! And on the BCM2835 the ARM's accesses go through the GPU's L2 cache of 128 KB by default
//! (`disable_l2cache` in the documentation of `config.txt`): what is written to a line that
//! this cache holds is lost at a reset (board, 24 Dec 2026, see docs/brief.md).
//!
//! So each boot looks at the RAM before anything is cleared (`look`), and at its end fills
//! all of it with a pattern and restarts the board (`run`). After [`RESTARTS`] restarts,
//! counted in the note, the boot goes on to the main loop.
//! Chance decides whether the RAM is filled upwards or downwards, whether the watchdog
//! waits 20 ms or 2 s, whether another display mode is set before, and whether all of the
//! RAM is looked at right after it was filled and again after [`CHECK_WAIT_MS`]. Eight lines
//! of the cache (`SPOTS`) are written many times at the end, as the note is; in half of the
//! runs they are read before that, so that the caches hold them.
//!
//! `vts.run=ram-watch` ([`Watch`]) is for the other question, whether the RAM keeps what is
//! in it while the terminal runs: the main loop goes on as always, and in each frame looks
//! at a piece of 128 MB that it has filled. After the last restart of `ram-test` it does so
//! as well.

use alloc::vec::Vec;
use core::fmt::Write;

use vts_board::heaprange::around;
use vts_board::mmu::PAGE;
use vts_board::ramsurvey::{BLOCK, Majority, State, Survey, Wrong, judge, run_of, word};
use vts_board::resetnote::Reason;
use vts_files::{Done, Job};
use vts_setup::display::{self, Mode};

use crate::files::{Files, Who};
use crate::sd::Card;
use crate::text::Line;
use crate::{boottags, console, cpu, mmu, note, rng, timer, uart, watchdog};

/// How often the board is restarted after a power-on.
pub(crate) const RESTARTS: u32 = 30;

const LINE_WORDS: usize = cpu::CACHE_LINE / 4;
/// Lines that are written over and over just before the restart. The kernel ends below 3 MB
/// (checked in link.ld).
const SPOTS: [usize; 8] = [
    spot(3),
    spot(4),
    spot(8),
    spot(12),
    spot(24),
    spot(64),
    spot(128),
    spot(180),
];
const fn spot(mb: usize) -> usize {
    (mb << 20) + 0x1840
}
const SPOT_WRITES: u32 = 20_000;

/// The choices, bits of the run's number.
const DOWNWARDS: u32 = 1 << 0;
const LONG_WAIT: u32 = 1 << 1;
const OTHER_MODE: u32 = 1 << 2;
const CHECK: u32 = 1 << 3;
const READ_SPOTS: u32 = 1 << 4;

/// Time for damage to happen while nothing else does.
const CHECK_WAIT_MS: u32 = 10_000;

type Reserved = Option<(usize, usize)>;

/// All blocks of RAM that nothing uses at the start: above the kernel and its stacks,
/// without the reset note and a device tree.
fn blocks(ram_end: usize, reserved: Reserved) -> impl DoubleEndedIterator<Item = usize> {
    around(mmu::kernel_end() as usize, ram_end, PAGE as usize, reserved)
        .into_iter()
        .flat_map(|(from, to)| (from..to).step_by(BLOCK * 4))
        .filter(|at| !note::COPIES.contains(at))
}

fn ram_end(arm_ram_end: Option<u32>) -> Option<usize> {
    Some((arm_ram_end? as usize).min(boottags::RAM_END))
}

/// The memory from here on, as words.
///
/// # Safety
///
/// `at..at + 4 * len` is mapped RAM, word aligned, that nothing else uses.
unsafe fn words(at: usize, len: usize) -> &'static mut [u32] {
    // SAFETY: the caller's contract.
    unsafe { core::slice::from_raw_parts_mut(at as *mut u32, len) }
}

/// What is left of the last run? Call before the heap is cleared and used.
pub(crate) fn look(arm_ram_end: Option<u32>, reserved: Reserved) {
    let Some(end) = ram_end(arm_ram_end) else {
        return;
    };
    let mut runs = Majority::default();
    for at in blocks(end, reserved) {
        // SAFETY: see `blocks`; the heap does not exist yet.
        let block = unsafe { words(at, BLOCK) };
        runs.add(run_of(block, at as u32).unwrap_or(0));
    }
    let run = runs.value();
    if run == 0 {
        let _ = write!(console::Log, "ram-test: nothing from an earlier run\r\n");
        return;
    }
    let _ = write!(
        console::Log,
        "ram-test: run {run:08x}, last writes of each spot:"
    );
    for at in SPOTS.into_iter().filter(|at| *at < end) {
        // SAFETY: inside of one of the blocks.
        let line = unsafe { words(at, LINE_WORDS) };
        let first = line[0];
        let _ = match first {
            _ if line.iter().any(|w| *w != first) => write!(console::Log, " none"),
            1..=SPOT_WRITES => write!(console::Log, " {first}"),
            _ => write!(console::Log, " ?"),
        };
        // They are no part of the pattern.
        for (i, w) in line.iter_mut().enumerate() {
            *w = word(run, (at + 4 * i) as u32);
        }
    }
    let read = if run & READ_SPOTS != 0 {
        "read before"
    } else {
        "not read before"
    };
    let _ = write!(console::Log, " of {SPOT_WRITES}, {read}\r\n");
    survey(run, end, reserved, "after the restart");
}

/// Compare the RAM with the pattern of this run.
fn survey(run: u32, end: usize, reserved: Reserved, when: &str) {
    let start = timer::now();
    let mut survey = Survey::<40>::default();
    let mut examples = Examples::default();
    for at in blocks(end, reserved) {
        // SAFETY: see `blocks`; the heap is not in use.
        let block = unsafe { words(at, BLOCK) };
        let judged = judge(block, at as u32, run);
        if judged.0 != State::Kept
            && let Some(line) = examples.add(block, run, end)
        {
            // Not on the screen, which is slow when it scrolls.
            let _ = write!(uart::Console, "ram-test: {}\r\n", line.as_str());
        }
        survey.add(at as u32, PAGE, judged);
        watchdog::kick();
    }
    for r in survey.ranges() {
        let _ = write!(
            console::Log,
            "ram-test: {:#x}..{:#x} {}, {} of {} words wrong\r\n",
            r.start,
            r.end,
            r.state.name(),
            r.wrong,
            (r.end - r.start) / 4,
        );
    }
    let _ = write!(
        console::Log,
        "ram-test: {when}: {} of {} KB kept, {} more ranges, looked for {} ms\r\n",
        survey.kept >> 10,
        blocks(end, reserved).count() * ((BLOCK * 4) >> 10),
        survey.more,
        (timer::now() - start) / 1000
    );
    let _ = write!(
        console::Log,
        "ram-test: wrong words from {} MB on:",
        COUNT_FROM >> 20
    );
    for (name, n) in Wrong::NAMES.iter().zip(examples.kinds) {
        let _ = write!(console::Log, " {name} {n}");
    }
    let _ = write!(console::Log, "\r\n");
}

/// Below this the boot's own work leaves its traces.
const COUNT_FROM: usize = 20 << 20;
/// Examples for the log: at most so many, and so many in one megabyte.
const EXAMPLES: u32 = 80;
const EXAMPLES_PER_MB: u32 = 2;

/// What the wrong words look like.
#[derive(Default)]
struct Examples {
    kinds: [u32; Wrong::NAMES.len()],
    shown: u32,
    /// The last megabyte with an example, and how many it has.
    megabyte: (usize, u32),
}

impl Examples {
    /// Count the wrong words of a block. Some blocks get a line for the log: where the first
    /// wrong words are, and the cache line with the first one, as it was found and, if that
    /// is something else, as it is in the RAM a moment later.
    fn add(&mut self, block: &[u32], run: u32, end: usize) -> Option<Line> {
        let start = block.as_ptr() as usize;
        let wrong = || {
            let at = (start..).step_by(4);
            block
                .iter()
                .zip(at)
                .filter(|(w, at)| **w != word(run, *at as u32))
        };
        if start >= COUNT_FROM {
            for (w, at) in wrong() {
                self.kinds[Wrong::new(*w, run, at as u32, end as u32) as usize] += 1;
            }
        }
        let (megabyte, n) = &mut self.megabyte;
        if *megabyte != start >> 20 {
            (*megabyte, *n) = (start >> 20, 0);
        }
        if self.shown == EXAMPLES || *n == EXAMPLES_PER_MB {
            return None;
        }
        let (_, first) = wrong().next()?;
        *n += 1;
        self.shown += 1;
        let mut out = Line::new();
        let _ = write!(out, "wrong at");
        for (_, at) in wrong().take(6) {
            let _ = write!(out, " {at:#x}");
        }
        let line = first & !(cpu::CACHE_LINE - 1);
        // SAFETY: mapped RAM, only read; at the block's start the line may begin before it.
        let read = || unsafe { core::ptr::read_volatile(line as *const [u32; LINE_WORDS]) };
        let found = read();
        cpu::clean_dcache(line, cpu::CACHE_LINE);
        // SAFETY: one whole line, just written back.
        unsafe { cpu::invalidate_dcache(line, cpu::CACHE_LINE) };
        let now = read();
        let _ = write!(out, "; {line:#x}:");
        found.iter().for_each(|w| {
            let _ = write!(out, " {w:08x}");
        });
        if now != found {
            let _ = write!(out, " then");
            now.iter().for_each(|w| {
                let _ = write!(out, " {w:08x}");
            });
        }
        Some(out)
    }
}

/// Fill the RAM and restart the board.
pub(crate) fn run(card: Option<Card>, arm_ram_end: Option<u32>, reserved: Reserved) -> ! {
    let Some(end) = ram_end(arm_ram_end) else {
        let _ = write!(console::Log, "ram-test: size of the RAM not known\r\n");
        cpu::halt()
    };
    let run = loop {
        watchdog::kick();
        if let Some(run) = rng::next().filter(|run| *run != 0) {
            break run;
        }
    };
    let mode = match card {
        Some(card) if run & OTHER_MODE != 0 => other_mode(card),
        _ => "the same",
    };
    let _ = write!(
        console::Log,
        "ram-test: fill with run {run:08x}, {}, wait {}, {}, display mode {mode}\r\n",
        if run & DOWNWARDS != 0 {
            "downwards"
        } else {
            "upwards"
        },
        if run & LONG_WAIT != 0 { "2 s" } else { "20 ms" },
        if run & CHECK != 0 {
            "check"
        } else {
            "no check"
        },
    );
    note::set(Reason::Restart(note::phase()));
    // From here on the heap is overwritten, with all that was in it.
    cpu::disable_irq();
    let fill = |at: usize| {
        // SAFETY: RAM that only the heap uses, and nothing in it is used any more: this
        // function does not return, interrupts are off and no device writes to the RAM.
        for (i, w) in unsafe { words(at, BLOCK) }.iter_mut().enumerate() {
            *w = word(run, (at + 4 * i) as u32);
        }
        watchdog::kick();
    };
    if run & DOWNWARDS != 0 {
        blocks(end, reserved).rev().for_each(fill);
    } else {
        blocks(end, reserved).for_each(fill);
    }
    cpu::clean_whole_dcache();
    if run & CHECK != 0 {
        survey(run, end, reserved, "just filled");
        for _ in 0..CHECK_WAIT_MS / 100 {
            timer::delay_ms(100);
            watchdog::kick();
        }
        survey(run, end, reserved, "before the restart");
    }
    if run & READ_SPOTS != 0 {
        for at in SPOTS.into_iter().filter(|at| *at < end) {
            // SAFETY: as above.
            unsafe { core::ptr::read_volatile(at as *const [u32; LINE_WORDS]) };
        }
    }
    for n in 1..=SPOT_WRITES {
        for at in SPOTS.into_iter().filter(|at| *at < end) {
            // SAFETY: as above.
            unsafe { words(at, LINE_WORDS) }.fill(n);
            cpu::clean_dcache(at, cpu::CACHE_LINE);
        }
        watchdog::kick();
    }
    if run & LONG_WAIT != 0 {
        watchdog::set_timeout(watchdog::TIMEOUT_MS);
        watchdog::arm();
        loop {
            core::hint::spin_loop();
        }
    }
    watchdog::restart()
}

/// Change between the two modes of the panel. Says which one comes.
fn other_mode(card: Card) -> &'static str {
    let mut files = Files::new(card, false);
    let mut job = |job| {
        files.start(Who::Test, job);
        loop {
            watchdog::kick();
            files.poll(timer::now() + 1000);
            if let Some((_, outcome)) = files.take_outcome() {
                break outcome.ok();
            }
        }
    };
    let path = || display::FILE.into();
    let Some(Done::Read(file)) = job(Job::Read { path: path() }) else {
        return "the same (config.txt cannot be read)";
    };
    let file: Vec<u8> = file.to_vec();
    let (mode, name) = match Mode::of(&file) {
        Some(Mode::Native) => (Mode::Half, "768x1024"),
        Some(Mode::Half) => (Mode::Native, "1536x2048"),
        _ => return "the same (config.txt has another one)",
    };
    let bytes = mode.put(&file).into();
    match job(Job::Save {
        path: path(),
        bytes,
        keep_old: true,
    }) {
        Some(_) => name,
        None => "the same (not saved)",
    }
}

/// Does the RAM keep what is in it while the terminal runs (`vts.run=ram-watch`)?
pub(crate) struct Watch {
    words: Vec<u32>,
    run: u32,
    /// The next word to look at.
    next: usize,
    passes: u32,
    wrong: u32,
    line: Option<Line>,
}

const WATCHED: usize = (128 << 20) / 4;
/// Looked at in each frame: 64 KB, so a pass takes 33 s.
const WATCH_BLOCKS: usize = 16;

impl Watch {
    /// Takes the memory from the heap and fills it. `None` if there is not enough.
    pub(crate) fn new() -> Option<Self> {
        let run = rng::next().unwrap_or(1);
        let mut words = Vec::new();
        words.try_reserve_exact(WATCHED).ok()?;
        let start = words.as_ptr() as u32;
        for i in 0..WATCHED {
            words.push(word(run, start + 4 * i as u32));
            if i % BLOCK == 0 {
                watchdog::kick();
            }
        }
        let _ = write!(
            console::Log,
            "ram-watch: {start:#x}..{:#x} filled with run {run:08x}\r\n",
            start + 4 * WATCHED as u32
        );
        Some(Watch {
            words,
            run,
            next: 0,
            passes: 0,
            wrong: 0,
            line: None,
        })
    }

    /// The part that comes in one frame. Damage is repaired, so it counts once.
    pub(crate) fn frame(&mut self) {
        for _ in 0..WATCH_BLOCKS {
            let block = &mut self.words[self.next..][..BLOCK];
            let start = block.as_ptr() as u32;
            let (state, wrong) = judge(block, start, self.run);
            if state != State::Kept {
                self.wrong += wrong;
                let line = Examples::default().add(block, self.run, boottags::RAM_END);
                self.line = self.line.take().or(line);
                for (w, at) in block.iter_mut().zip((start..).step_by(4)) {
                    *w = word(self.run, at);
                }
            }
            self.next += BLOCK;
        }
        if self.next == self.words.len() {
            self.next = 0;
            self.passes += 1;
            let mut line = Line::new();
            let _ = write!(
                line,
                "pass {} over, {} words wrong so far, {} s",
                self.passes,
                self.wrong,
                timer::now() / 1_000_000
            );
            self.line = self.line.take().or(Some(line));
        }
    }

    pub(crate) fn event_line(&mut self) -> Option<Line> {
        self.line.take()
    }
}
