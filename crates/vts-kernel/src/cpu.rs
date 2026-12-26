//! ARM1176JZF-S helpers.

use core::arch::asm;

/// Data memory barrier (ARMv6 CP15 form; the `dmb` instruction is ARMv7).
///
/// BCM2835 ARM Peripherals, section 1.3: reads and writes to different
/// peripherals may arrive out of order, so put a barrier between accesses
/// to one peripheral and the next.
#[inline(always)]
pub(crate) fn dmb() {
    // SAFETY: CP15 c7,c10,5 is the data memory barrier operation. It only
    // orders memory accesses and has no other effect.
    unsafe { asm!("mcr p15, 0, {0}, c7, c10, 5", in(reg) 0u32, options(nostack, preserves_flags)) }
}

/// Data cache line size of the ARM1176JZF-S (TRM, Cache Type Register:
/// 8 words per line).
pub(crate) const CACHE_LINE: usize = 32;

/// Data synchronization barrier (ARMv6 CP15 form of `dsb`): waits until
/// all earlier memory accesses and cache operations are complete.
#[inline(always)]
pub(crate) fn dsb() {
    // SAFETY: CP15 c7,c10,4 only waits for outstanding memory accesses.
    unsafe { asm!("mcr p15, 0, {0}, c7, c10, 4", in(reg) 0u32, options(nostack, preserves_flags)) }
}

/// Write the data cache lines holding `[start, start + len)` back to RAM,
/// so a DMA master (the GPU) reads what the CPU wrote.
pub(crate) fn clean_dcache(start: usize, len: usize) {
    for line in lines(start, len) {
        // SAFETY: CP15 c7,c10,1 cleans one line by address. It changes no
        // data as seen by the CPU.
        unsafe {
            asm!("mcr p15, 0, {0}, c7, c10, 1", in(reg) line, options(nostack, preserves_flags));
        }
    }
    dsb();
}

/// Drop the data cache lines holding `[start, start + len)`, so the CPU
/// next reads what a DMA master wrote to RAM.
///
/// # Safety
///
/// Dirty data in those lines is lost: the range must cover whole lines that
/// the CPU has not written to since the last [`clean_dcache`].
pub(crate) unsafe fn invalidate_dcache(start: usize, len: usize) {
    debug_assert!(start.is_multiple_of(CACHE_LINE) && len.is_multiple_of(CACHE_LINE));
    for line in lines(start, len) {
        // SAFETY: CP15 c7,c6,1 invalidates one line by address. The caller
        // owns whole lines (see above), so no other data is discarded.
        unsafe {
            asm!("mcr p15, 0, {0}, c7, c6, 1", in(reg) line, options(nostack, preserves_flags));
        }
    }
    dsb();
}

fn lines(start: usize, len: usize) -> impl Iterator<Item = usize> {
    let first = start & !(CACHE_LINE - 1);
    (first..start + len).step_by(CACHE_LINE)
}

/// Bytes moved by one [`copy_bursts`] step: one load and one store
/// multiple of 8 words.
pub(crate) const BURST: usize = 32;

/// Copy `len` bytes from `src` to `dst` with load and store multiples of
/// 8 words. For memory the data cache does not hold, such as the
/// framebuffer, a store multiple of 8 words to a 32-byte boundary leaves
/// the processor as one burst, and as two elsewhere; a single store is a
/// transfer of its own (ARM1176JZF-S TRM, 8.5.24 and 8.5.31).
///
/// # Safety
///
/// `src` and `dst` are 4-byte aligned, `len` is a multiple of [`BURST`],
/// `src..src + len` is readable, `dst..dst + len` is writable, and the two
/// do not overlap.
pub(crate) unsafe fn copy_bursts(dst: *mut u8, src: *const u8, len: usize) {
    debug_assert!(dst as usize % 4 == 0 && src as usize % 4 == 0 && len.is_multiple_of(BURST));
    let (mut d, mut s) = (dst, src);
    let end = src.wrapping_add(len);
    while s != end {
        // SAFETY: the caller's contract covers the 32 bytes at `s` and
        // `d`; both are word aligned, as LDM and STM need. The registers in
        // the lists are declared as clobbered, so `s` and `d` live in
        // others.
        unsafe {
            asm!(
                "ldm {s}!, {{r0, r1, r2, r3, r4, r5, r8, r10}}",
                "stm {d}!, {{r0, r1, r2, r3, r4, r5, r8, r10}}",
                s = inout(reg) s,
                d = inout(reg) d,
                out("r0") _, out("r1") _, out("r2") _, out("r3") _,
                out("r4") _, out("r5") _, out("r8") _, out("r10") _,
                options(nostack, preserves_flags),
            );
        }
    }
}

/// Fill `len` bytes at `dst` with zeros, 8 words per store (see
/// [`copy_bursts`]).
///
/// # Safety
///
/// `dst` is 4-byte aligned, `len` is a multiple of [`BURST`], and
/// `dst..dst + len` is writable and not in use.
pub(crate) unsafe fn clear_bursts(dst: *mut u8, len: usize) {
    debug_assert!(dst as usize % 4 == 0 && len.is_multiple_of(BURST));
    let mut d = dst;
    let end = dst.wrapping_add(len);
    while d != end {
        // SAFETY: the caller's contract covers the 32 bytes at `d`. The
        // registers in the list are operands or declared as clobbered, so
        // `d` lives in another.
        unsafe {
            asm!(
                "mov r2, #0",
                "mov r3, #0",
                "mov r4, #0",
                "mov r5, #0",
                "mov r8, #0",
                "mov r10, #0",
                "stm {d}!, {{r0, r1, r2, r3, r4, r5, r8, r10}}",
                d = inout(reg) d,
                in("r0") 0, in("r1") 0,
                out("r2") _, out("r3") _, out("r4") _,
                out("r5") _, out("r8") _, out("r10") _,
                options(nostack, preserves_flags),
            );
        }
    }
}

/// Write everything in the data cache back to RAM.
pub(crate) fn clean_whole_dcache() {
    // SAFETY: CP15 c7,c10,0 cleans the entire data cache (TRM 3.2.22). It
    // changes no data as seen by the CPU.
    unsafe { asm!("mcr p15, 0, {0}, c7, c10, 0", in(reg) 0u32, options(nostack, preserves_flags)) }
    dsb();
}

/// The Auxiliary Control Register (TRM 3.2.8): branch prediction, return
/// stack and the low-latency bits, as the firmware left them.
pub(crate) fn auxiliary_control() -> u32 {
    let v: u32;
    // SAFETY: reading CP15 c1,c0,1 has no side effects.
    unsafe {
        asm!("mrc p15, 0, {0}, c1, c0, 1", out(reg) v, options(nomem, nostack, preserves_flags));
    };
    v
}

/// The Cache Type Register (TRM 3.2.3): size and shape of both L1 caches.
pub(crate) fn cache_type() -> u32 {
    let v: u32;
    // SAFETY: reading CP15 c0,c0,1 has no side effects.
    unsafe {
        asm!("mrc p15, 0, {0}, c0, c0, 1", out(reg) v, options(nomem, nostack, preserves_flags));
    };
    v
}

/// Data and instruction cache sizes in KB from a Cache Type Register
/// value (TRM, Table 3-9: Size 0b0011 is 4 KB, each step doubles; the
/// ARM1176JZF-S always has M = 0).
pub(crate) fn cache_sizes_kb(ctr: u32) -> (u32, u32) {
    let kb = |size: u32| if size == 0 { 0 } else { 1 << (size - 1) };
    (kb((ctr >> 18) & 0xf), kb((ctr >> 6) & 0xf))
}

/// Unmask IRQ on the CPU.
#[inline(always)]
pub(crate) fn enable_irq() {
    // SAFETY: only changes the CPSR I bit; the vectors and the IRQ stack
    // are set up before the first call (start.s, exceptions::init). No
    // `nomem`: this is also a compiler barrier, so memory accesses stay on
    // their side of it.
    unsafe { asm!("cpsie i", options(nostack)) }
}

/// Whether IRQ is masked on the CPU (CPSR I bit).
#[inline(always)]
pub(crate) fn irq_masked() -> bool {
    let cpsr: u32;
    // SAFETY: reading the CPSR has no side effects.
    unsafe { asm!("mrs {0}, cpsr", out(reg) cpsr, options(nomem, nostack, preserves_flags)) };
    cpsr & (1 << 7) != 0
}

/// Mask IRQ on the CPU.
#[inline(always)]
pub(crate) fn disable_irq() {
    // SAFETY: only changes the CPSR I bit. A compiler barrier, as above.
    unsafe { asm!("cpsid i", options(nostack)) }
}

/// Sleep until an interrupt is pending (even a masked one).
#[inline(always)]
pub(crate) fn wait_for_interrupt() {
    // SAFETY: CP15 c7,c0,4 is wait-for-interrupt. It only stalls the core.
    unsafe {
        asm!("mcr p15, 0, {0}, c7, c0, 4", in(reg) 0u32, options(nomem, nostack, preserves_flags));
    }
}

/// Stop here forever, sleeping until interrupts (which are masked).
pub(crate) fn halt() -> ! {
    disable_irq();
    loop {
        wait_for_interrupt();
    }
}
