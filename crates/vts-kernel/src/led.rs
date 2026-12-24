//! The board's ACT LED as a heartbeat: the main loop toggles it, so a
//! blinking LED says the loop is running and a steady one that it stopped.
//! Useful while no serial cable is connected.
//!
//! On the Model A and B the ACT LED is on GPIO 16 (Raspberry Pi
//! documentation, "Raspberry Pi computer hardware"). Registers from the
//! BCM2835 ARM Peripherals datasheet, chapter 6: GPFSEL1 bits 20:18 select
//! GPIO 16's function (001 = output), GPSET0 and GPCLR0 drive it. Which
//! level lights the LED does not matter for a blink.

use core::sync::atomic::{AtomicBool, Ordering};

use crate::cpu;
use crate::mmio::{PERIPHERAL_BASE, read, write};

const GPIO: usize = PERIPHERAL_BASE + 0x20_0000;
const GPFSEL1: usize = GPIO + 0x04;
const GPSET0: usize = GPIO + 0x1c;
const GPCLR0: usize = GPIO + 0x28;
const PIN: u32 = 16;
/// FSEL16 is bits 20:18 of GPFSEL1.
const FSEL_SHIFT: u32 = (PIN - 10) * 3;

static HIGH: AtomicBool = AtomicBool::new(false);

/// Make GPIO 16 an output. The other pins in GPFSEL1 keep their function.
pub(crate) fn init() {
    cpu::dmb();
    let v = read(GPFSEL1) & !(0b111 << FSEL_SHIFT) | 0b001 << FSEL_SHIFT;
    write(GPFSEL1, v);
    cpu::dmb();
}

/// Flip the LED.
pub(crate) fn toggle() {
    let high = !HIGH.load(Ordering::Relaxed);
    HIGH.store(high, Ordering::Relaxed);
    cpu::dmb();
    write(if high { GPSET0 } else { GPCLR0 }, 1 << PIN);
    cpu::dmb();
}
