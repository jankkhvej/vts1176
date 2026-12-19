//! BCM2835 system timer: a free-running 64-bit counter at 1 MHz with
//! compare channels (BCM2835 ARM Peripherals, chapter 12). Channel 3 wakes
//! the CPU from `wfi`; channels 0 and 2 belong to the GPU firmware (FreeBSD
//! uses channel 3 for the same reason).

use core::sync::atomic::{AtomicU32, Ordering};

use vts_board::intc::Irq;
use vts_board::systimer::{self, Arm};

use crate::mmio::{PERIPHERAL_BASE, read, write};
use crate::{cpu, irq};

const BASE: usize = PERIPHERAL_BASE + 0x3000;
const CS: usize = BASE;
const CLO: usize = BASE + 0x04;
const CHI: usize = BASE + 0x08;
const C3: usize = BASE + 0x18;
/// CS bit for channel 3: set on a match, cleared by writing 1.
const MATCH_3: u32 = 1 << 3;

/// System timer match 3 is GPU interrupt 3.
pub const IRQ: Irq = Irq::Gpu(3);

/// Wake-up interrupts taken.
pub static WAKEUPS: AtomicU32 = AtomicU32::new(0);

/// Clear a stale match and enable the interrupt (IRQs still masked on the
/// CPU until the caller unmasks them).
pub fn init() {
    write(CS, MATCH_3);
    irq::enable(IRQ);
}

/// Microseconds since boot, 64 bits (does not wrap).
pub fn now() -> u64 {
    // The high word is read before and after the low word; if it changed,
    // the low word wrapped in between and the pair is read again. Two
    // carries within three reads are impossible (the low word wraps every
    // 71 minutes), so the loop runs at most twice.
    loop {
        let hi = read(CHI);
        let lo = read(CLO);
        if let Some(t) = systimer::combine(hi, lo, read(CHI)) {
            return t;
        }
    }
}

/// Microseconds since some point; wraps every 71 minutes. For short
/// measurements.
pub fn now_us() -> u32 {
    read(CLO)
}

/// Called by the IRQ handler: acknowledge the match.
pub fn on_interrupt() {
    write(CS, MATCH_3);
    WAKEUPS.store(
        WAKEUPS.load(Ordering::Relaxed).wrapping_add(1),
        Ordering::Relaxed,
    );
}

/// Sleep until `deadline` (microseconds, as [`now`]), any interrupt, or
/// at most `MAX_SLEEP_US`, whichever comes first. Called with IRQs
/// unmasked; returns with them unmasked.
pub fn sleep_until(deadline: u64) {
    // Mask IRQs while arming, so the wake-up cannot be taken between the
    // check and `wfi`; `wfi` still wakes on a masked pending interrupt,
    // which is then taken when IRQs are unmasked again.
    cpu::disable_irq();
    if let Arm::Compare(value) = systimer::compare(deadline, now()) {
        write(C3, value);
        cpu::dmb();
        if !systimer::missed(value, read(CLO)) {
            cpu::wait_for_interrupt();
        }
    }
    cpu::enable_irq();
}

/// Wait `ms` milliseconds, sleeping between interrupts. For the boot-time
/// display test; the main loop will use timer-queue entries instead.
pub fn delay_ms(ms: u32) {
    let end = now() + u64::from(ms) * 1000;
    while now() < end {
        sleep_until(end);
    }
}
