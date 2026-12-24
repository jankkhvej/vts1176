//! What of the RAM survives a restart (`vts.run=ram-test`)?
//!
//! The reset note (note.rs) has to be where the start of the firmware does not destroy it.
//! And on the BCM2835 the ARM's accesses go through the GPU's L2 cache of 128 KB by default
//! (`disable_l2cache` in the documentation of `config.txt`), so what was written last might
//! be lost, too. (It is not: board, 24 Dec 2026, see docs/brief.md.)
//!
//! So each boot looks at the RAM before anything is cleared (`look`), and at its end fills
//! all of it with a pattern and restarts the board (`run`). After [`RESTARTS`] restarts,
//! counted in the note, the boot goes on to the main loop.
//! Chance decides whether the RAM is filled upwards or downwards, whether the watchdog
//! waits 20 ms or 2 s, and whether another display mode is set before. Eight lines of the
//! cache (`SPOTS`) are written many times at the end, as the note is.

use alloc::vec::Vec;
use core::fmt::Write;

use vts_board::heaprange::around;
use vts_board::mmu::PAGE;
use vts_board::ramsurvey::{BLOCK, Majority, Survey, judge, run_of, word};
use vts_board::resetnote::Reason;
use vts_files::{Done, Job};
use vts_setup::display::{self, Mode};

use crate::files::{Files, Who};
use crate::sd::Card;
use crate::{console, cpu, fdt, mmu, note, rng, timer, watchdog};

/// How often the board is restarted after a power-on.
pub const RESTARTS: u32 = 30;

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
    Some((arm_ram_end? as usize).min(fdt::RAM_END))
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
pub fn look(arm_ram_end: Option<u32>, reserved: Reserved) {
    let Some(end) = ram_end(arm_ram_end) else {
        return;
    };
    let start = timer::now();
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
    let _ = write!(console::Log, " of {SPOT_WRITES}\r\n");
    let mut survey = Survey::<40>::default();
    for at in blocks(end, reserved) {
        // SAFETY: as above.
        let block = unsafe { words(at, BLOCK) };
        survey.add(at as u32, PAGE, judge(block, at as u32, run));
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
        "ram-test: {} of {} KB kept, {} more ranges, looked for {} ms\r\n",
        survey.kept >> 10,
        blocks(end, reserved).count() * ((BLOCK * 4) >> 10),
        survey.more,
        (timer::now() - start) / 1000
    );
}

/// Fill the RAM and restart the board.
pub fn run(card: Option<Card>, arm_ram_end: Option<u32>, reserved: Reserved) -> ! {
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
        "ram-test: fill with run {run:08x}, {}, wait {}, display mode {mode}\r\n",
        if run & DOWNWARDS != 0 {
            "downwards"
        } else {
            "upwards"
        },
        if run & LONG_WAIT != 0 { "2 s" } else { "20 ms" },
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
