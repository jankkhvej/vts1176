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
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use vts_board::resetnote::{Note, Phase, Reason};

use crate::cpu;

#[unsafe(link_section = ".noinit")]
static mut NOTE: MaybeUninit<Note> = MaybeUninit::uninit();

/// The second copy: 16 MB, far above the kernel image and its stacks.
pub const HIGH_NOTE: usize = 0x0100_0000;
/// Whether [`HIGH_NOTE`] is mapped RAM (set by [`init`]).
static HIGH_MAPPED: AtomicBool = AtomicBool::new(false);

/// The phase of this run, as last set (for the exception note).
static PHASE: AtomicU32 = AtomicU32::new(Phase::Boot as u32);

/// Which copies of the last run's note were valid.
#[derive(Clone, Copy)]
pub struct Found {
    pub near: bool,
    pub high: bool,
}

/// Call once after the memory map is on. `arm_ram_end`: end of the ARM's
/// RAM, if known. Returns the last run's note (from either copy) and
/// which copies held it.
pub fn init(arm_ram_end: Option<u32>) -> (Option<Reason>, Found) {
    let high_ok = arm_ram_end.is_some_and(|end| end as usize >= HIGH_NOTE + size_of::<Note>());
    HIGH_MAPPED.store(high_ok, Ordering::Relaxed);
    // SAFETY: any bit pattern is a valid `Note` (plain u32 fields); the
    // high copy is read only when it is mapped RAM. Boot, single core.
    let near = unsafe { read_volatile(addr_of!(NOTE)).assume_init() }.reason();
    let high = if high_ok {
        unsafe { read_volatile(HIGH_NOTE as *const Note) }.reason()
    } else {
        None
    };
    let found = Found {
        near: near.is_some(),
        high: high.is_some(),
    };
    (near.or(high), found)
}

/// The phase of this run.
pub fn phase() -> Phase {
    match PHASE.load(Ordering::Relaxed) {
        2 => Phase::DisplayTest,
        3 => Phase::FaultTest,
        _ => Phase::Boot,
    }
}

/// Record `reason` in both copies, written through to RAM at once (data
/// cache cleaned), so it survives a reset that comes right after.
pub fn set(reason: Reason) {
    if let Reason::Running(phase) = reason {
        PHASE.store(phase as u32, Ordering::Relaxed);
    }
    let note = Note::new(reason);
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
