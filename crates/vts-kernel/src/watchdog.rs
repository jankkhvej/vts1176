//! The BCM2835 hardware watchdog (register values in `vts_board::wdog`,
//! ported from FreeBSD). Armed at boot, kicked once per completed loop
//! pass; if the loop stalls for the timeout, the board resets (brief,
//! Robustness rule 11).
//!
//! QEMU (raspi1ap) 11.2.0 imitates the time of the watchdog, so its tests
//! run with it armed. With `-icount` a stopped CPU was not restarted within
//! 2 minutes. Version 11.1 restarted as soon as the watchdog was armed.

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use vts_board::wdog;

use crate::cpu;
use crate::mmio::{Reg, read, write};

const PM: Reg = Reg::at(wdog::PM_OFFSET);

/// Stall time before the reset, for the main loop (brief: 2 s).
pub(crate) const TIMEOUT_MS: u32 = 2000;
/// The longest stall time the hardware holds (just under 16 s).
pub(crate) const MAX_TIMEOUT_MS: u32 = wdog::MAX_TIMEOUT_MS;

static RUNNING: AtomicBool = AtomicBool::new(false);
static TIMEOUT: AtomicU32 = AtomicU32::new(TIMEOUT_MS);

/// Arm the watchdog; from now on [`kick`] must come within [`TIMEOUT_MS`].
pub(crate) fn start() {
    RUNNING.store(true, Ordering::Relaxed);
    arm();
}

/// Change the stall time (and restart the countdown if running). For
/// boot-time test code that waits on the firmware for unbounded times.
pub(crate) fn set_timeout(ms: u32) {
    TIMEOUT.store(ms, Ordering::Relaxed);
    kick();
}

/// Whether the watchdog was started.
pub(crate) fn running() -> bool {
    RUNNING.load(Ordering::Relaxed)
}

/// Restart the countdown. Does nothing if the watchdog was not started.
pub(crate) fn kick() {
    if RUNNING.load(Ordering::Relaxed) {
        arm();
    }
}

/// Arm even if the watchdog is off (the hang test).
pub(crate) fn arm() {
    cpu::dmb();
    write(
        PM.plus(wdog::WDOG),
        wdog::wdog(TIMEOUT.load(Ordering::Relaxed)),
    );
    write(
        PM.plus(wdog::RSTC),
        wdog::rstc_arm(read(PM.plus(wdog::RSTC))),
    );
    cpu::dmb();
}

/// Restart the board, also if the watchdog is off.
pub(crate) fn restart() -> ! {
    // Long enough for the last bytes of the serial line.
    TIMEOUT.store(20, Ordering::Relaxed);
    arm();
    loop {
        core::hint::spin_loop();
    }
}

/// The power-management registers the watchdog uses, raw.
#[derive(Clone, Copy)]
pub(crate) struct Registers {
    /// Reset control.
    pub rstc: u32,
    /// Reset status.
    pub rsts: u32,
    /// Watchdog time.
    pub wdog: u32,
}

impl Registers {
    /// Milliseconds left in the time field.
    pub(crate) fn remaining_ms(&self) -> u32 {
        wdog::remaining_ms(self.wdog)
    }
}

/// Read the three registers (reads only: safe whether or not the
/// watchdog was started).
pub(crate) fn registers() -> Registers {
    cpu::dmb();
    let registers = Registers {
        rstc: read(PM.plus(wdog::RSTC)),
        rsts: read(PM.plus(wdog::RSTS)),
        wdog: read(PM.plus(wdog::WDOG)),
    };
    cpu::dmb();
    registers
}

/// The reset status register, raw, for the boot log and for `wdog::is_power_on`, which knows
/// what the board has shown about its bits.
pub(crate) fn reset_status() -> u32 {
    cpu::dmb();
    let status = read(PM.plus(wdog::RSTS));
    cpu::dmb();
    status
}
