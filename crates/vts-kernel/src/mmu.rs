//! The one identity map, and turning on the MMU and caches.
//!
//! Built once at boot from the linker symbols (link.ld) and the memory
//! split the firmware reports, never changed afterwards (brief, Memory):
//!
//! | Range                              | Kind      |
//! |------------------------------------|-----------|
//! | 0 .. 0x8000 (firmware boot data)   | read-only |
//! | `.text`                            | code      |
//! | `.rodata`                          | read-only |
//! | `.data`, `.bss`                    | data      |
//! | each stack (guard below it unmapped) | data |
//! | end of kernel .. end of ARM memory | data      |
//! | GPU memory (framebuffer)           | uncached  |
//! | peripherals                        | device    |
//!
//! Everything else is unmapped. The tables are built by `vts_board::mmu`;
//! this file only supplies the addresses and writes the CP15 registers
//! (ARM1176JZF-S TRM, ARM DDI 0301H, chapter 3).

use core::arch::asm;

use vts_board::mmu::{self, L1Table, L2Table, MapError, Memory, Region};

use crate::mailbox::MemorySplit;
use crate::mmio::{PERIPHERAL_BASE, PERIPHERAL_SIZE};
use crate::once::TakeOnce;

/// Coarse tables available: one for each megabyte in which kinds of memory meet. The kernel
/// needs three (the boot log has the number), and one is spare for odd firmware memory splits.
const L2_TABLES: usize = 4;

static TABLES: TakeOnce<(L1Table, [L2Table; L2_TABLES])> =
    TakeOnce::new((L1Table::new(), [L2Table::new(); L2_TABLES]));

unsafe extern "C" {
    static __text_start: u8;
    static __text_end: u8;
    static __rodata_end: u8;
    static __stacks_start: u8;
    static __und_stack_bottom: u8;
    static __und_stack_top: u8;
    static __abt_stack_bottom: u8;
    static __abt_stack_top: u8;
    static __irq_stack_bottom: u8;
    static __irq_stack_top: u8;
    static __svc_guard: u8;
    static __svc_stack_bottom: u8;
    static __stack_top: u8;
    static __kernel_end: u8;
}

/// Address of a linker symbol.
macro_rules! sym {
    ($name:ident) => {
        (&raw const $name) as u32
    };
}

/// Why the MMU stays off.
#[derive(Debug)]
pub(crate) enum InitError {
    /// The regions do not fit into the tables.
    Map(#[expect(dead_code, reason = "shown by Debug")] MapError),
    /// Called twice.
    Taken,
}

/// The unmapped guard below the main (supervisor) stack, start and end, for
/// the fault test.
pub(crate) fn svc_guard() -> (u32, u32) {
    (sym!(__svc_guard), sym!(__svc_stack_bottom))
}

/// Where the kernel and its stacks end.
pub(crate) fn kernel_end() -> u32 {
    sym!(__kernel_end)
}

/// The regions of the map. `split` is `None` if the firmware did not
/// answer; then only the kernel itself and the peripherals are mapped.
fn regions(split: Option<&MemorySplit>) -> ([Region; 11], usize) {
    let mut list = [Region::new(0, mmu::PAGE, Memory::ReadOnly); 11];
    let mut n = 0;
    let mut add = |start: u32, end: u32, memory| {
        if start < end {
            list[n] = Region::new(start, end, memory);
            n += 1;
        }
    };
    add(0, sym!(__text_start), Memory::ReadOnly);
    add(sym!(__text_start), sym!(__text_end), Memory::Code);
    add(sym!(__text_end), sym!(__rodata_end), Memory::ReadOnly);
    add(sym!(__rodata_end), sym!(__stacks_start), Memory::Data);
    add(
        sym!(__und_stack_bottom),
        sym!(__und_stack_top),
        Memory::Data,
    );
    add(
        sym!(__abt_stack_bottom),
        sym!(__abt_stack_top),
        Memory::Data,
    );
    add(
        sym!(__irq_stack_bottom),
        sym!(__irq_stack_top),
        Memory::Data,
    );
    add(sym!(__svc_stack_bottom), sym!(__stack_top), Memory::Data);
    if let Some(split) = split {
        let page_down = |a: u32| a & !(mmu::PAGE - 1);
        let arm_end = page_down(split.arm.0.saturating_add(split.arm.1));
        add(sym!(__kernel_end), arm_end, Memory::Data);
        let (gpu, size) = split.gpu;
        add(
            page_down(gpu),
            page_down(gpu.saturating_add(size)),
            Memory::Uncached,
        );
    }
    let peripherals = PERIPHERAL_BASE as u32;
    add(
        peripherals,
        peripherals + PERIPHERAL_SIZE as u32,
        Memory::Device,
    );
    (list, n)
}

/// Build the map and turn on the MMU, the caches and branch prediction.
/// For the start, with interrupts masked; a second call changes nothing. Returns the number of
/// coarse tables used.
pub(crate) fn init(split: Option<&MemorySplit>) -> Result<usize, InitError> {
    let (list, n) = regions(split);
    let (l1, l2) = TABLES.take().ok_or(InitError::Taken)?;
    let l2_base = l2.as_ptr() as u32;
    let used = mmu::build(l1, l2, l2_base, &list[..n]).map_err(InitError::Map)?;
    // SAFETY: the map covers this code, its stack and its data with the
    // same addresses (identity), so execution continues unchanged when
    // the MMU comes on. The caches are invalidated first, while off, so no
    // stale line can appear.
    unsafe { enable(l1.0.as_ptr() as u32) };
    Ok(used)
}

/// System Control Register bits (TRM 3.2.7, Table 3-39).
mod sctlr {
    pub(super) const M: u32 = 1 << 0; // MMU
    pub(super) const C: u32 = 1 << 2; // data cache
    pub(super) const S: u32 = 1 << 8; // deprecated protection bits
    pub(super) const R: u32 = 1 << 9;
    pub(super) const Z: u32 = 1 << 11; // branch prediction
    pub(super) const I: u32 = 1 << 12; // instruction cache
    pub(super) const V: u32 = 1 << 13; // high vectors (we use VBAR instead)
    pub(super) const XP: u32 = 1 << 23; // ARMv6 page tables, subpages off
    pub(super) const TR: u32 = 1 << 28; // TEX remap
    pub(super) const FA: u32 = 1 << 29; // force AP / access bit
}

/// TTBR0 walk attributes (TRM 3.2.13): inner cacheable (C) and outer
/// write-back, no allocate on write (RGN = 0b11).
const TTBR_WALK_CACHED: u32 = 0b1 | 0b11 << 3;

/// Domain Access Control: domain 0 is "client", so the access permission
/// bits in the descriptors are checked (TRM 3.2.16).
const DACR_CLIENT_D0: u32 = 0b01;

unsafe fn enable(l1: u32) {
    let set = sctlr::M | sctlr::C | sctlr::Z | sctlr::I | sctlr::XP;
    let clear = sctlr::S | sctlr::R | sctlr::V | sctlr::TR | sctlr::FA;
    // SAFETY: the caller guarantees an identity map of everything in use.
    // The sequence: invalidate both caches, the branch target cache and the
    // TLB, wait for them (DSB); TTBCR = 0 so TTBR0 translates everything;
    // set TTBR0 and the domains; switch on in the control register; flush
    // the prefetch buffer (the ARMv6 ISB).
    unsafe {
        asm!(
            "mcr p15, 0, {zero}, c7, c7, 0",
            "mcr p15, 0, {zero}, c7, c5, 6",
            "mcr p15, 0, {zero}, c8, c7, 0",
            "mcr p15, 0, {zero}, c7, c10, 4",
            "mcr p15, 0, {zero}, c2, c0, 2",
            "mcr p15, 0, {ttbr}, c2, c0, 0",
            "mcr p15, 0, {dacr}, c3, c0, 0",
            "mrc p15, 0, {ctrl}, c1, c0, 0",
            "orr {ctrl}, {ctrl}, {set}",
            "bic {ctrl}, {ctrl}, {clear}",
            "mcr p15, 0, {ctrl}, c1, c0, 0",
            "mcr p15, 0, {zero}, c7, c5, 4",
            zero = in(reg) 0u32,
            ttbr = in(reg) l1 | TTBR_WALK_CACHED,
            dacr = in(reg) DACR_CLIENT_D0,
            set = in(reg) set,
            clear = in(reg) clear,
            ctrl = out(reg) _,
            options(nostack),
        );
    }
}

/// The System Control Register, for the boot log.
pub(crate) fn control_register() -> u32 {
    let v: u32;
    // SAFETY: reading CP15 c1 has no side effects.
    unsafe {
        asm!("mrc p15, 0, {0}, c1, c0, 0", out(reg) v, options(nomem, nostack, preserves_flags));
    };
    v
}
