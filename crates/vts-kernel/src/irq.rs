//! Interrupts: the BCM2835 controller (decode in `vts_board::intc`) and the
//! handler that vectors.s calls.
//!
//! Handlers only acknowledge the hardware and record what happened (brief,
//! Robustness rule 3). A source nobody handles is disabled at the
//! controller and counted, so it cannot storm.
//!
//! Each function here has a barrier before its first access to the controller and one after its
//! last: the caller may come from another device and go on to a third (BCM2835 ARM Peripherals,
//! 1.3).

use core::sync::atomic::{AtomicU32, Ordering};

use vts_board::intc::{self, Irq, reg};

use crate::cpu;
use crate::mmio::{Reg, read, write};
use crate::{timer, usb};

const BASE: Reg = Reg::at(0xb000);

/// Sources served per interrupt at most: no unbounded loop even if a
/// source keeps asserting.
const MAX_PER_IRQ: u32 = 16;

/// Interrupts taken (one count per source served).
pub(crate) static SERVED: AtomicU32 = AtomicU32::new(0);
/// Sources that fired with no handler and were disabled.
pub(crate) static STRAY: AtomicU32 = AtomicU32::new(0);
/// The first of them, as [`encode`]d, or `NO_STRAY`. ARM-local sources 6
/// and 7 are the controller's "illegal access" reports: a bad peripheral
/// access of ours, so this is worth showing.
static FIRST_STRAY: AtomicU32 = AtomicU32::new(NO_STRAY);
const NO_STRAY: u32 = u32::MAX;

fn encode(irq: Irq) -> u32 {
    match irq {
        Irq::Gpu(n) => u32::from(n),
        Irq::Arm(n) => 64 + u32::from(n),
    }
}

/// The first source disabled as stray, if any.
pub(crate) fn first_stray() -> Option<Irq> {
    match FIRST_STRAY.load(Ordering::Relaxed) {
        NO_STRAY => None,
        n if n >= 64 => Some(Irq::Arm((n - 64) as u8)),
        n => Some(Irq::Gpu(n as u8)),
    }
}

/// The next pending source, without serving it. For polling with IRQs
/// masked (the boot check in timer.rs).
pub(crate) fn pending() -> Option<Irq> {
    cpu::dmb();
    let basic = read(BASE.plus(reg::PENDING_BASIC));
    let irq = intc::next_pending(
        basic,
        || read(BASE.plus(reg::PENDING_1)),
        || read(BASE.plus(reg::PENDING_2)),
    );
    cpu::dmb();
    irq
}

/// All sources off, FIQ off. Call before IRQs are unmasked on the CPU.
pub(crate) fn init() {
    cpu::dmb();
    write(BASE.plus(reg::FIQ_CONTROL), 0);
    write(BASE.plus(reg::DISABLE_1), u32::MAX);
    write(BASE.plus(reg::DISABLE_2), u32::MAX);
    write(BASE.plus(reg::DISABLE_BASIC), u32::MAX);
    cpu::dmb();
}

pub(crate) fn enable(irq: Irq) {
    let (offset, mask) = intc::control(irq, true);
    cpu::dmb();
    write(BASE.plus(offset), mask);
    cpu::dmb();
}

pub(crate) fn disable(irq: Irq) {
    let (offset, mask) = intc::control(irq, false);
    cpu::dmb();
    write(BASE.plus(offset), mask);
    cpu::dmb();
}

/// Called from vectors.s in IRQ mode, IRQs masked.
#[unsafe(no_mangle)]
extern "C" fn irq_handler() {
    // What was interrupted may have been in the middle of work with another device: the barriers
    // of `pending` come first, and between one source and the next.
    for _ in 0..MAX_PER_IRQ {
        let Some(irq) = pending() else {
            break;
        };
        // Single core and IRQs do not nest: plain load + store is enough.
        SERVED.store(
            SERVED.load(Ordering::Relaxed).wrapping_add(1),
            Ordering::Relaxed,
        );
        if irq == timer::IRQ {
            timer::on_interrupt();
        } else if irq == timer::ALARM_IRQ {
            timer::on_alarm();
            usb::on_alarm();
        } else if irq == usb::IRQ {
            usb::on_interrupt();
        } else {
            disable(irq);
            STRAY.store(
                STRAY.load(Ordering::Relaxed).wrapping_add(1),
                Ordering::Relaxed,
            );
            if FIRST_STRAY.load(Ordering::Relaxed) == NO_STRAY {
                FIRST_STRAY.store(encode(irq), Ordering::Relaxed);
            }
        }
    }
    // From the last source back to that work.
    cpu::dmb();
}
