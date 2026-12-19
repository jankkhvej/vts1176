//! The reset note (`vts_board::resetnote`) in RAM that boot does not
//! clear (the `.noinit` section in link.ld): what the system is doing, or
//! why it stopped, for the next boot to report.

use core::mem::MaybeUninit;
use core::ptr::{addr_of, addr_of_mut, read_volatile, write_volatile};

use vts_board::resetnote::{Note, Reason};

use crate::cpu;

#[unsafe(link_section = ".noinit")]
static mut NOTE: MaybeUninit<Note> = MaybeUninit::uninit();

/// The note the last run left, if there is a valid one.
pub fn last() -> Option<Reason> {
    // SAFETY: any bit pattern is a valid `Note` (plain u32 fields), and
    // nothing else accesses the note while this runs (boot, single core).
    let note = unsafe { read_volatile(addr_of!(NOTE)).assume_init() };
    note.reason()
}

/// Record `reason`. Written through to RAM at once (data cache cleaned),
/// so it survives a reset that comes right after.
pub fn set(reason: Reason) {
    let note = MaybeUninit::new(Note::new(reason));
    // SAFETY: the note is only written here, from the main code or from
    // the fatal exception path, which never returns to the main code.
    unsafe { write_volatile(addr_of_mut!(NOTE), note) };
    cpu::clean_dcache(addr_of!(NOTE) as usize, size_of::<Note>());
}
