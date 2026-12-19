//! Interrupts: the BCM2835 controller (decode in `vts_board::intc`) and the
//! handler that vectors.s calls.
//!
//! Handlers only acknowledge the hardware and record what happened (brief,
//! Robustness rule 3). A source nobody handles is disabled at the
//! controller and counted, so it cannot storm.

use core::sync::atomic::{AtomicU32, Ordering};

use vts_board::intc::{self, Irq, reg};

use crate::cpu;
use crate::mmio::{PERIPHERAL_BASE, read, write};
use crate::timer;

const BASE: usize = PERIPHERAL_BASE + 0xb000;

/// Sources served per interrupt at most: no unbounded loop even if a
/// source keeps asserting.
const MAX_PER_IRQ: u32 = 16;

/// Interrupts taken (one count per source served).
pub static SERVED: AtomicU32 = AtomicU32::new(0);
/// Sources that fired with no handler and were disabled.
pub static STRAY: AtomicU32 = AtomicU32::new(0);

/// All sources off, FIQ off. Call before IRQs are unmasked on the CPU.
pub fn init() {
    write(BASE + reg::FIQ_CONTROL, 0);
    write(BASE + reg::DISABLE_1, u32::MAX);
    write(BASE + reg::DISABLE_2, u32::MAX);
    write(BASE + reg::DISABLE_BASIC, u32::MAX);
    cpu::dmb();
}

pub fn enable(irq: Irq) {
    let (offset, mask) = intc::control(irq, true);
    write(BASE + offset, mask);
    cpu::dmb();
}

pub fn disable(irq: Irq) {
    let (offset, mask) = intc::control(irq, false);
    write(BASE + offset, mask);
    cpu::dmb();
}

/// Called from vectors.s in IRQ mode, IRQs masked.
#[unsafe(no_mangle)]
extern "C" fn irq_handler() {
    // Accesses to another peripheral may have been in flight when the
    // interrupt came (BCM2835 ARM Peripherals 1.3).
    cpu::dmb();
    for _ in 0..MAX_PER_IRQ {
        let basic = read(BASE + reg::PENDING_BASIC);
        let pending_1 = || read(BASE + reg::PENDING_1);
        let pending_2 = || read(BASE + reg::PENDING_2);
        let Some(irq) = intc::next_pending(basic, pending_1, pending_2) else {
            break;
        };
        // Single core and IRQs do not nest: plain load + store is enough.
        SERVED.store(
            SERVED.load(Ordering::Relaxed).wrapping_add(1),
            Ordering::Relaxed,
        );
        if irq == timer::IRQ {
            timer::on_interrupt();
        } else {
            disable(irq);
            STRAY.store(
                STRAY.load(Ordering::Relaxed).wrapping_add(1),
                Ordering::Relaxed,
            );
        }
    }
    cpu::dmb();
}
