//! BCM2835 system timer: a free-running 1 MHz counter (BCM2835 ARM
//! Peripherals, chapter 12). Only the low 32 bits are used; they wrap
//! every ~71 minutes, so durations are computed with wrapping arithmetic.

use crate::mmio::{PERIPHERAL_BASE, read};

const CLO: usize = PERIPHERAL_BASE + 0x3004;

/// Microseconds since some point; wraps.
pub fn now_us() -> u32 {
    read(CLO)
}

/// Busy-wait `ms` milliseconds. For the boot-time display test only: the
/// real main loop uses timer-queue entries, never busy waits.
pub fn delay_ms(ms: u32) {
    let start = now_us();
    let wait = ms.saturating_mul(1000);
    while now_us().wrapping_sub(start) < wait {}
}
