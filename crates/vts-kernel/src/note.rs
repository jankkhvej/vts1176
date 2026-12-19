//! The reset note (`vts_board::resetnote`): what the system is doing, or
//! why it stopped, for the next boot to report.
//!
//! Kept in two copies, because whether RAM survives the firmware's reboot
//! after a watchdog reset is still being found out on the board: one in
//! the `.noinit` section next to the kernel (not cleared at boot, see
//! link.ld) and one at a fixed address higher up in the ARM's RAM. The
//! boot log and the display test say which copies were found.

use core::mem::MaybeUninit;
use core::ptr::{addr_of, addr_of_mut, read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};

use vts_board::resetnote::{Note, Phase, Progress, Reason, Record};

use crate::cpu;

#[unsafe(link_section = ".noinit")]
static mut NOTE: MaybeUninit<Note> = MaybeUninit::uninit();

/// The second copy: 16 MB, far above the kernel image and its stacks.
pub const HIGH_NOTE: usize = 0x0100_0000;
/// Whether [`HIGH_NOTE`] is mapped RAM (set by [`init`]).
static HIGH_MAPPED: AtomicBool = AtomicBool::new(false);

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

/// Which copies of the last run's note were valid.
#[derive(Clone, Copy)]
pub struct Found {
    pub near: bool,
    pub high: bool,
}

/// Call once after the memory map is on. `arm_ram_end`: end of the ARM's
/// RAM, if known. Returns the last run's note (from either copy) and
/// which copies held it.
pub fn init(arm_ram_end: Option<u32>) -> (Option<Record>, Found) {
    let high_ok = arm_ram_end.is_some_and(|end| end as usize >= HIGH_NOTE + size_of::<Note>());
    HIGH_MAPPED.store(high_ok, Ordering::Relaxed);
    // SAFETY: any bit pattern is a valid `Note` (plain u32 fields); the
    // high copy is read only when it is mapped RAM. Boot, single core.
    let near = unsafe { read_volatile(addr_of!(NOTE)).assume_init() }.read();
    let high = if high_ok {
        unsafe { read_volatile(HIGH_NOTE as *const Note) }.read()
    } else {
        None
    };
    let found = Found {
        near: near.is_some(),
        high: high.is_some(),
    };
    let last = near.or(high);
    BOOT.store(
        last.map_or(1, |r| r.progress.boot.wrapping_add(1)),
        Ordering::Relaxed,
    );
    if last.is_some_and(|r| r.progress.fault_test_done) {
        FAULT_TEST_DONE.store(true, Ordering::Relaxed);
    }
    (last, found)
}

/// This boot's number: 1 when no valid note was found, else one more
/// than the last run's.
pub fn boot() -> u32 {
    BOOT.load(Ordering::Relaxed)
}

/// Whether a fault test has run since the last power-on.
pub fn fault_test_done() -> bool {
    FAULT_TEST_DONE.load(Ordering::Relaxed)
}

/// Note that a fault test runs now: until the next power-on, boots skip
/// fault tests.
pub fn mark_fault_test_done() {
    FAULT_TEST_DONE.store(true, Ordering::Relaxed);
    set(Reason::Running(Phase::FaultTest));
}

/// Record where in the current phase the run is (see
/// [`Progress`](vts_board::resetnote::Progress)).
pub fn set_progress(step: u8, stage: u8) {
    STEP.store(step, Ordering::Relaxed);
    STAGE.store(stage, Ordering::Relaxed);
    write(Reason::Running(phase()));
}

/// Step and stage, as last set.
pub fn progress() -> (u8, u8) {
    (STEP.load(Ordering::Relaxed), STAGE.load(Ordering::Relaxed))
}

/// The phase of this run.
pub fn phase() -> Phase {
    match PHASE.load(Ordering::Relaxed) {
        2 => Phase::DisplayTest,
        3 => Phase::FaultTest,
        4 => Phase::EngineCheck,
        _ => Phase::Boot,
    }
}

/// Record `reason` in both copies, written through to RAM at once (data
/// cache cleaned), so it survives a reset that comes right after. A new
/// running phase starts with step and stage 0.
pub fn set(reason: Reason) {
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
    // SAFETY: the note is only written here, from the main code or from
    // the fatal exception path, which never returns to the main code. The
    // high copy only when it is mapped RAM.
    unsafe { write_volatile(addr_of_mut!(NOTE), MaybeUninit::new(note)) };
    cpu::clean_dcache(addr_of!(NOTE) as usize, size_of::<Note>());
    if HIGH_MAPPED.load(Ordering::Relaxed) {
        unsafe { write_volatile(HIGH_NOTE as *mut Note, note) };
        cpu::clean_dcache(HIGH_NOTE, size_of::<Note>());
    }
}
