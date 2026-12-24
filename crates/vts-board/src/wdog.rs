/*-
 * SPDX-License-Identifier: BSD-2-Clause
 *
 * Copyright (c) 2012 Alexander Rybalko <ray@freebsd.org>
 * All rights reserved.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions
 * are met:
 * 1. Redistributions of source code must retain the above copyright
 *    notice, this list of conditions and the following disclaimer.
 * 2. Redistributions in binary form must reproduce the above copyright
 *    notice, this list of conditions and the following disclaimer in the
 *    documentation and/or other materials provided with the distribution.
 *
 * THIS SOFTWARE IS PROVIDED BY THE AUTHOR AND CONTRIBUTORS ``AS IS'' AND
 * ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
 * IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
 * ARE DISCLAIMED.  IN NO EVENT SHALL THE AUTHOR OR CONTRIBUTORS BE LIABLE
 * FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
 * DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
 * OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
 * HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
 * LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
 * OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
 * SUCH DAMAGE.
 */

//! BCM2835 watchdog register values.
//!
//! Ported for VTS1176 from FreeBSD `sys/arm/broadcom/bcm2835/bcm2835_wdog.c`
//! (freebsd-src 68c530a49800a21357e4c744019d4c87ba983525): the register
//! offsets, password and field layout of the power-management watchdog,
//! which the BCM2835 ARM Peripherals datasheet does not document. The
//! FreeBSD framework code (newbus, watchdog(9), locking) is not ported; the
//! kernel writes these values with plain volatile stores (`watchdog.rs`).

/// Offset of the power-management block from the peripheral base (bus
/// address 0x7E10_0000).
pub const PM_OFFSET: usize = 0x10_0000;
/// Reset control, reset status and watchdog time registers, from the PM
/// block (FreeBSD: upstream device tree, `UPSTREAM_DTB_REGS_OFFSET` 0x1c
/// plus the register offsets 0, 4 and 8).
pub const RSTC: usize = 0x1c;
/// The reset status register.
pub const RSTS: usize = 0x20;
/// The register with the time that is left.
pub const WDOG: usize = 0x24;

/// Every write carries the password in bits 31:24.
const PASSWORD: u32 = 0x5a << 24;
/// The watchdog time: 20 bits, in units of 1/65536 s.
const TIME_MASK: u32 = 0x000f_ffff;
const TICKS_PER_SECOND: u64 = 1 << 16;
/// RSTC: clear the reset configuration field, then select a full reset.
const RSTC_WRCFG_CLR: u32 = 0xffff_ffcf;
const RSTC_WRCFG_FULL_RESET: u32 = 0x0000_0020;
/// RSTC value that stops the watchdog.
const RSTC_RESET: u32 = 0x0000_0102;

/// Longest timeout the time field holds (just under 16 s).
pub const MAX_TIMEOUT_MS: u32 = (TIME_MASK as u64 * 1000 / TICKS_PER_SECOND) as u32;

/// WDOG value for a timeout of `ms` milliseconds (capped at
/// [`MAX_TIMEOUT_MS`]).
pub fn wdog(ms: u32) -> u32 {
    let ticks = (u64::from(ms) * TICKS_PER_SECOND / 1000).min(u64::from(TIME_MASK));
    PASSWORD | ticks as u32
}

/// Milliseconds left before the reset, from a WDOG value read back (the
/// time field counts down while the watchdog runs).
pub fn remaining_ms(value: u32) -> u32 {
    (u64::from(value & TIME_MASK) * 1000 / TICKS_PER_SECOND) as u32
}

/// RSTC value that arms the watchdog for a full reset, from the current
/// RSTC value. Written after WDOG to start it, and again on each kick.
pub fn rstc_arm(current: u32) -> u32 {
    (current & RSTC_WRCFG_CLR & !0xff00_0000) | PASSWORD | RSTC_WRCFG_FULL_RESET
}

/// RSTC value that stops the watchdog.
pub fn rstc_stop() -> u32 {
    PASSWORD | RSTC_RESET
}

/// RSTS as the firmware leaves it: this bit is set after a power-on and not after a reset by
/// the watchdog. Not from FreeBSD but seen on the board (24 Dec 2026).
const RSTS_POWER_ON: u32 = 1 << 12;

/// Whether the board was switched on, and not restarted by the watchdog.
pub fn is_power_on(rsts: u32) -> bool {
    rsts & RSTS_POWER_ON != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_in_1_65536_seconds() {
        assert_eq!(wdog(2000), 0x5a00_0000 | 2 << 16);
        assert_eq!(wdog(1000) & TIME_MASK, 65536);
        assert_eq!(wdog(500) & TIME_MASK, 32768);
        assert_eq!(wdog(60_000) & TIME_MASK, TIME_MASK);
        assert_eq!(MAX_TIMEOUT_MS, 15_999);
    }

    #[test]
    fn arm_keeps_other_bits_and_sets_full_reset() {
        assert_eq!(rstc_arm(0), 0x5a00_0020);
        // The old configuration field (bits 5:4) is replaced; other bits
        // (here 0x34 in bits 23:16) stay; an old password byte read back
        // does not leak through.
        assert_eq!(rstc_arm(0x1234_0031), 0x5a34_0021);
    }

    #[test]
    fn remaining_from_read_back() {
        assert_eq!(remaining_ms(wdog(2000)), 2000);
        assert_eq!(remaining_ms(0x5a00_8000), 500);
        // Only the time field counts.
        assert_eq!(remaining_ms(0xfff0_0000), 0);
        assert_eq!(remaining_ms(TIME_MASK), MAX_TIMEOUT_MS);
    }

    #[test]
    fn power_on() {
        // The two values seen on the board.
        assert!(is_power_on(0x1000));
        assert!(!is_power_on(0));
    }

    #[test]
    fn stop() {
        assert_eq!(rstc_stop(), 0x5a00_0102);
    }
}
