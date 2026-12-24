//! Memory-mapped peripheral registers of the BCM2835.

use core::ptr::{read_volatile, write_volatile};

/// ARM physical address of the peripheral block (bus address 0x7e00_0000).
pub(crate) const PERIPHERAL_BASE: usize = 0x2000_0000;

/// Read a 32-bit peripheral register.
pub(crate) fn read(addr: usize) -> u32 {
    // SAFETY: callers pass fixed, 4-byte aligned register addresses inside
    // the peripheral block, which is always mapped (no MMU yet, later an
    // identity map) and has no memory-safety side effects on reads.
    unsafe { read_volatile(addr as *const u32) }
}

/// Write a 32-bit peripheral register.
pub(crate) fn write(addr: usize, value: u32) {
    // SAFETY: as in `read`.
    unsafe { write_volatile(addr as *mut u32, value) }
}
