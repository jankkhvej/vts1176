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

/// Data cache line size of the ARM1176JZF-S (TRM, Cache Type Register:
/// 8 words per line).
pub const CACHE_LINE: usize = 32;

/// Data synchronization barrier (ARMv6 CP15 form of `dsb`): waits until
/// all earlier memory accesses and cache operations are complete.
#[inline(always)]
pub fn dsb() {
    // SAFETY: CP15 c7,c10,4 only waits for outstanding memory accesses.
    unsafe { asm!("mcr p15, 0, {0}, c7, c10, 4", in(reg) 0u32, options(nostack, preserves_flags)) }
}

/// Write the data cache lines holding `[start, start + len)` back to RAM,
/// so a DMA master (the GPU) reads what the CPU wrote.
pub fn clean_dcache(start: usize, len: usize) {
    for line in lines(start, len) {
        // SAFETY: CP15 c7,c10,1 cleans one line by address. It changes no
        // data as seen by the CPU.
        unsafe {
            asm!("mcr p15, 0, {0}, c7, c10, 1", in(reg) line, options(nostack, preserves_flags))
        }
    }
    dsb();
}

/// Drop the data cache lines holding `[start, start + len)`, so the CPU
/// next reads what a DMA master wrote to RAM. Dirty data in those lines is
/// lost: the range must cover whole lines that the CPU has not written to
/// since the last [`clean_dcache`].
pub fn invalidate_dcache(start: usize, len: usize) {
    debug_assert!(start.is_multiple_of(CACHE_LINE) && len.is_multiple_of(CACHE_LINE));
    for line in lines(start, len) {
        // SAFETY: CP15 c7,c6,1 invalidates one line by address. The caller
        // owns whole lines (see above), so no other data is discarded.
        unsafe {
            asm!("mcr p15, 0, {0}, c7, c6, 1", in(reg) line, options(nostack, preserves_flags))
        }
    }
    dsb();
}

fn lines(start: usize, len: usize) -> impl Iterator<Item = usize> {
    let first = start & !(CACHE_LINE - 1);
    (first..start + len).step_by(CACHE_LINE)
}

/// Unmask IRQ on the CPU.
#[inline(always)]
pub fn enable_irq() {
    // SAFETY: only changes the CPSR I bit; the vectors and the IRQ stack
    // are set up before the first call (start.s, exceptions::init). No
    // `nomem`: this is also a compiler barrier, so memory accesses stay on
    // their side of it.
    unsafe { asm!("cpsie i", options(nostack)) }
}

/// Whether IRQ is masked on the CPU (CPSR I bit).
#[inline(always)]
pub fn irq_masked() -> bool {
    let cpsr: u32;
    // SAFETY: reading the CPSR has no side effects.
    unsafe { asm!("mrs {0}, cpsr", out(reg) cpsr, options(nomem, nostack, preserves_flags)) };
    cpsr & (1 << 7) != 0
}

/// Mask IRQ on the CPU.
#[inline(always)]
pub fn disable_irq() {
    // SAFETY: only changes the CPSR I bit. A compiler barrier, as above.
    unsafe { asm!("cpsid i", options(nostack)) }
}

/// Sleep until an interrupt is pending (even a masked one).
#[inline(always)]
pub fn wait_for_interrupt() {
    // SAFETY: CP15 c7,c0,4 is wait-for-interrupt. It only stalls the core.
    unsafe {
        asm!("mcr p15, 0, {0}, c7, c0, 4", in(reg) 0u32, options(nomem, nostack, preserves_flags))
    }
}

/// Stop here forever, sleeping until interrupts (which are masked).
pub fn halt() -> ! {
    disable_irq();
    loop {
        wait_for_interrupt();
    }
}
