//! ARM1176JZF-S helpers.

use core::arch::asm;

/// Data memory barrier (ARMv6 CP15 form; the `dmb` instruction is ARMv7).
///
/// BCM2835 ARM Peripherals, section 1.3: reads and writes to different
/// peripherals may arrive out of order, so put a barrier between accesses
/// to one peripheral and the next.
#[inline(always)]
pub fn dmb() {
    // SAFETY: CP15 c7,c10,5 is the data memory barrier operation. It only
    // orders memory accesses and has no other effect.
    unsafe { asm!("mcr p15, 0, {0}, c7, c10, 5", in(reg) 0u32, options(nostack, preserves_flags)) }
}

/// Stop here forever, sleeping until interrupts (which are masked).
pub fn halt() -> ! {
    loop {
        // SAFETY: CP15 c7,c0,4 is wait-for-interrupt. It only stalls the
        // core until an interrupt is pending.
        unsafe {
            asm!("mcr p15, 0, {0}, c7, c0, 4", in(reg) 0u32, options(nomem, nostack, preserves_flags))
        }
    }
}
