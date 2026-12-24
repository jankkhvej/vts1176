//! BCM2835 system timer: a free-running 64-bit counter at 1 MHz with
//! compare channels (BCM2835 ARM Peripherals, chapter 12). Channel 3 wakes
//! the CPU from `wfi`; channel 1 is an alarm for the USB interrupt
//! handler; channels 0 and 2 belong to the GPU firmware (FreeBSD uses
//! channel 3 for the same reason).

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use vts_board::intc::Irq;
use vts_board::systimer::{self, Arm};

use crate::mmio::{PERIPHERAL_BASE, read, write};
use crate::{cpu, irq};

const BASE: usize = PERIPHERAL_BASE + 0x3000;
const CS: usize = BASE;
const CLO: usize = BASE + 0x04;
const CHI: usize = BASE + 0x08;
const C1: usize = BASE + 0x10;
const C3: usize = BASE + 0x18;
/// CS bit for channel 1.
const MATCH_1: u32 = 1 << 1;
/// CS bit for channel 3: set on a match, cleared by writing 1.
const MATCH_3: u32 = 1 << 3;

/// System timer match 3 is GPU interrupt 3.
pub(crate) const IRQ: Irq = Irq::Gpu(3);

/// System timer match 1. Enabled by its user, usb.rs.
pub(crate) const ALARM_IRQ: Irq = Irq::Gpu(1);

/// Wake-up interrupts taken.
pub(crate) static WAKEUPS: AtomicU32 = AtomicU32::new(0);

/// Set once the boot check has seen the wake-up interrupt arrive. Until
/// then `sleep_until` never waits in `wfi`, so a missing interrupt cannot
/// hang the CPU.
static WAKEUP_WORKS: AtomicBool = AtomicBool::new(false);

/// Why the wake-up interrupt does not work.
#[derive(Debug)]
pub(crate) enum WakeupError {
    /// The compare channel never matched.
    NoMatch,
    /// It matched, but the interrupt controller did not show it pending.
    NotRouted,
}

/// How long the boot check polls for the test match.
const CHECK_US: u64 = 20_000;

/// Clear a stale match, enable the interrupt, and check with IRQs still
/// masked on the CPU that a match 1 ms ahead reaches the interrupt
/// controller (bounded poll). On failure `delay_ms` busy-waits instead.
pub(crate) fn init() -> Result<(), WakeupError> {
    write(CS, MATCH_3);
    irq::enable(IRQ);
    let start = now();
    write(C3, (start + 1000) as u32);
    cpu::dmb();
    while now() - start < CHECK_US {
        if irq::pending() == Some(IRQ) {
            write(CS, MATCH_3);
            cpu::dmb();
            WAKEUP_WORKS.store(true, Ordering::Relaxed);
            return Ok(());
        }
    }
    let matched = read(CS) & MATCH_3 != 0;
    write(CS, MATCH_3);
    Err(if matched {
        WakeupError::NotRouted
    } else {
        WakeupError::NoMatch
    })
}

/// Microseconds since boot, 64 bits (does not wrap).
pub(crate) fn now() -> u64 {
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
pub(crate) fn now_us() -> u32 {
    read(CLO)
}

/// Called by the IRQ handler: acknowledge the match.
pub(crate) fn on_interrupt() {
    write(CS, MATCH_3);
    WAKEUPS.store(
        WAKEUPS.load(Ordering::Relaxed).wrapping_add(1),
        Ordering::Relaxed,
    );
}

/// Raise [`ALARM_IRQ`] in `us` microseconds (well above the few it takes
/// to get here and back). Called from interrupt handlers, so nothing comes
/// between reading the counter and writing the compare value.
pub(crate) fn alarm(us: u32) {
    write(C1, read(CLO).wrapping_add(us));
}

/// Called by the IRQ handler: acknowledge the alarm.
pub(crate) fn on_alarm() {
    write(CS, MATCH_1);
}

/// Sleep until `deadline` (microseconds, as [`now`]), any interrupt, or
/// at most `MAX_SLEEP_US`, whichever comes first. May return early;
/// callers check the time. Leaves the IRQ mask as it found it. Returns at
/// once if the boot check failed.
pub(crate) fn sleep_until(deadline: u64) {
    sleep_unless(deadline, || false);
}

/// The same, but do not sleep if `ready`. It is asked with IRQs masked, so
/// what an interrupt handler did since the caller last looked is not slept
/// over.
pub(crate) fn sleep_unless(deadline: u64, ready: impl FnOnce() -> bool) {
    if !WAKEUP_WORKS.load(Ordering::Relaxed) {
        return;
    }
    // Mask IRQs while arming, so the wake-up cannot be taken between the
    // check and `wfi`; `wfi` still wakes on a masked pending interrupt,
    // which is then taken when IRQs are unmasked again.
    let was_masked = cpu::irq_masked();
    cpu::disable_irq();
    if !ready()
        && let Arm::Compare(value) = systimer::compare(deadline, now())
    {
        write(C3, value);
        cpu::dmb();
        if !systimer::missed(value, read(CLO)) {
            cpu::wait_for_interrupt();
        }
    }
    if was_masked {
        // The interrupt will not be taken: acknowledge the match here so
        // it does not stay pending.
        write(CS, MATCH_3);
        cpu::dmb();
    } else {
        cpu::enable_irq();
    }
}

/// Wait `ms` milliseconds, sleeping between interrupts (or busy-waiting
/// if the wake-up interrupt does not work). For the boot-time display
/// test; the main loop will use timer-queue entries instead.
pub(crate) fn delay_ms(ms: u32) {
    let end = now() + u64::from(ms) * 1000;
    while now() < end {
        sleep_until(end);
    }
}
