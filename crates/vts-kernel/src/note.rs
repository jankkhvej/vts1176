//! The reset note (`vts_board::resetnote`): what the system is doing, or
//! why it stopped, for the next boot to report.
//!
//! Kept in two copies at fixed addresses that the firmware leaves alone while it starts
//! (measured on the board with `vts.run=ram-test`, see ramtest.rs). It does write to the
//! RAM up to 4 MB, where the kernel is, and something writes here and there from 16 MB to
//! 144 MB during a restart. The boot log says which copies were found.

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};

use vts_board::resetnote::{Note, Phase, Progress, Reason, Record};

use crate::cpu;

/// Where the copies are: above the kernel and its stacks, below the heap (link.ld and
/// heap.rs keep both away).
pub(crate) const COPIES: [usize; 2] = [8 << 20, 12 << 20];
/// Whether they are mapped RAM (set by [`init`]).
static MAPPED: AtomicBool = AtomicBool::new(false);

/// The phase of this run, as last set (for the exception note).
static PHASE: AtomicU32 = AtomicU32::new(Phase::Boot as u32);
/// Step and stage within the phase, as last set.
static STEP: AtomicU8 = AtomicU8::new(0);
static STAGE: AtomicU8 = AtomicU8::new(0);
/// A fault test has run since the last power-on (carried from note to
/// note).
static FAULT_TEST_DONE: AtomicBool = AtomicBool::new(false);
/// This boot's number since the last boot without a valid note.
static BOOT: AtomicU32 = AtomicU32::new(1);

/// Call once after the memory map is on. `arm_ram_end`: end of the ARM's
/// RAM, if known. Returns the last run's note and which of the [`COPIES`] held it.
pub(crate) fn init(arm_ram_end: Option<u32>) -> (Option<Record>, [bool; 2]) {
    let mapped = arm_ram_end.is_some_and(|end| end as usize >= crate::heap::START);
    MAPPED.store(mapped, Ordering::Relaxed);
    let copies = COPIES.map(|at| {
        // SAFETY: mapped RAM, aligned; any bit pattern is a valid `Note` (plain u32
        // fields). Boot, single core.
        mapped.then(|| unsafe { read_volatile(at as *const Note) }.read())?
    });
    let last = copies[0].or(copies[1]);
    BOOT.store(
        last.map_or(1, |r| r.progress.boot.wrapping_add(1)),
        Ordering::Relaxed,
    );
    if last.is_some_and(|r| r.progress.fault_test_done) {
        FAULT_TEST_DONE.store(true, Ordering::Relaxed);
    }
    (last, copies.map(|c| c.is_some()))
}

/// This boot's number: 1 when no valid note was found, else one more
/// than the last run's.
pub(crate) fn boot() -> u32 {
    BOOT.load(Ordering::Relaxed)
}

/// Whether a fault test has run since the last power-on.
pub(crate) fn fault_test_done() -> bool {
    FAULT_TEST_DONE.load(Ordering::Relaxed)
}

/// Note that a fault test runs now: until the next power-on, boots skip
/// fault tests.
pub(crate) fn mark_fault_test_done() {
    FAULT_TEST_DONE.store(true, Ordering::Relaxed);
    set(Reason::Running(Phase::FaultTest));
}

/// Record where in the current phase the run is (see
/// [`Progress`](vts_board::resetnote::Progress)).
pub(crate) fn set_progress(step: u8, stage: u8) {
    STEP.store(step, Ordering::Relaxed);
    STAGE.store(stage, Ordering::Relaxed);
    write(Reason::Running(phase()));
}

/// Step and stage, as last set.
pub(crate) fn progress() -> (u8, u8) {
    (STEP.load(Ordering::Relaxed), STAGE.load(Ordering::Relaxed))
}

/// The phase of this run.
pub(crate) fn phase() -> Phase {
    Phase::from_u32(PHASE.load(Ordering::Relaxed)).unwrap_or(Phase::Boot)
}

/// Record `reason` in both copies, written through to RAM at once (data
/// cache cleaned), so it survives a reset that comes right after. A new
/// running phase starts with step and stage 0.
pub(crate) fn set(reason: Reason) {
    if let Reason::Running(phase) = reason
        && PHASE.load(Ordering::Relaxed) != phase as u32
    {
        PHASE.store(phase as u32, Ordering::Relaxed);
        STEP.store(0, Ordering::Relaxed);
        STAGE.store(0, Ordering::Relaxed);
    }
    write(reason);
}

fn write(reason: Reason) {
    let progress = Progress {
        step: STEP.load(Ordering::Relaxed),
        stage: STAGE.load(Ordering::Relaxed),
        fault_test_done: FAULT_TEST_DONE.load(Ordering::Relaxed),
        boot: BOOT.load(Ordering::Relaxed),
    };
    let note = Note::new(reason, progress);
    if MAPPED.load(Ordering::Relaxed) {
        for at in COPIES {
            // SAFETY: mapped RAM that nothing else uses. The note is only written here,
            // from the main code or from the fatal exception path, which never returns to
            // the main code.
            unsafe { write_volatile(at as *mut Note, note) };
            cpu::clean_dcache(at, size_of::<Note>());
        }
    }
}
