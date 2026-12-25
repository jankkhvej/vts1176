//! Memory-mapped peripheral registers of the BCM2835.

use core::ptr::{read_volatile, write_volatile};

/// ARM physical address of the peripheral block (bus address 0x7e00_0000).
pub(crate) const PERIPHERAL_BASE: usize = 0x2000_0000;

/// Its size (BCM2835 ARM Peripherals, 1.2.3: bus addresses 0x7E00_0000 to 0x7EFF_FFFF).
pub(crate) const PERIPHERAL_SIZE: usize = 0x0100_0000;

/// A 32-bit register in the peripheral block. There are no others: the address is checked when
/// this is made, which for a constant is while it is compiled.
#[derive(Clone, Copy)]
pub(crate) struct Reg(usize);

impl Reg {
    /// The register so many bytes from the start of the block.
    pub(crate) const fn at(offset: usize) -> Reg {
        assert!(offset < PERIPHERAL_SIZE && offset.is_multiple_of(4));
        Reg(PERIPHERAL_BASE + offset)
    }

    /// The register so many bytes after this one, the first of a device.
    pub(crate) const fn plus(self, offset: usize) -> Reg {
        assert!(offset < PERIPHERAL_SIZE);
        Reg::at(self.0 - PERIPHERAL_BASE + offset)
    }
}

/// Read a register.
pub(crate) fn read(reg: Reg) -> u32 {
    // SAFETY: an aligned address inside the peripheral block (see `Reg`), which is always
    // mapped, before the MMU is on and after. Nothing there is memory of ours.
    unsafe { read_volatile(reg.0 as *const u32) }
}

/// Write a register. It can start a device's own access to the RAM (DMA): whoever gives it an
/// address answers for that.
pub(crate) fn write(reg: Reg, value: u32) {
    // SAFETY: as in `read`.
    unsafe { write_volatile(reg.0 as *mut u32, value) }
}
