/*
 * Copyright (c) 2015, 2016, Stephen J. Kiernan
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

//! BCM2835 hardware random number generator: register values and the reading
//! order.
//!
//! Ported for VTS1176 from FreeBSD `sys/arm/broadcom/bcm2835/bcm2835_rng.c`
//! (freebsd-src 11df299048e2a686271a6442acf7b8b5c8602fff): the register
//! offsets, the bits and the start-up order, which the BCM2835 ARM
//! Peripherals datasheet does not document. The FreeBSD framework code
//! (newbus, callouts, the entropy queue) is not ported.

/// Offset of the generator from the peripheral base (bus address
/// 0x7E10_4000).
pub const OFFSET: usize = 0x10_4000;
/// Control, status and data registers. The interrupt mask (0x10) is left alone:
/// the kernel never enables this interrupt in the interrupt controller, and QEMU
/// does not have the register.
pub const CTRL: usize = 0x00;
/// The status register: how many numbers wait.
pub const STATUS: usize = 0x04;
/// The data register: the next number.
pub const DATA: usize = 0x08;

const CTRL_ENABLE: u32 = 1;
/// Twice the speed. What that does to the numbers is not documented.
const CTRL_2X: u32 = 2;
/// The first numbers after the start, which the generator throws away.
const WARM_UP: u32 = 0x4_0000;

/// Start the generator, at its normal speed. Numbers come once it has warmed up. `reg` reads a
/// register, or writes it if it gets a value.
pub fn start(mut reg: impl FnMut(usize, Option<u32>) -> u32) {
    reg(STATUS, Some(WARM_UP));
    let ctrl = reg(CTRL, None);
    reg(CTRL, Some(ctrl & !CTRL_2X | CTRL_ENABLE));
}

/// The next random word, or `None` if there is none yet. `reg` as in
/// [`start`].
pub fn next(mut reg: impl FnMut(usize, Option<u32>) -> u32) -> Option<u32> {
    // Bits 31:24 count the words that wait.
    (reg(STATUS, None) >> 24 != 0).then(|| reg(DATA, None))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The registers, and the writes to them in order.
    #[derive(Default)]
    struct Regs {
        waiting: u32,
        writes: [(usize, u32); 2],
        count: usize,
    }

    impl Regs {
        fn access(&mut self, at: usize, value: Option<u32>) -> u32 {
            match (at, value) {
                (_, Some(v)) => {
                    self.writes[self.count] = (at, v);
                    self.count += 1;
                    0
                }
                (CTRL, None) => 0x12,
                (STATUS, None) => self.waiting << 24 | 0x1234,
                (DATA, None) => {
                    self.waiting = self.waiting.checked_sub(1).expect("read too early");
                    0xdead_0000 + self.waiting
                }
                _ => panic!("no register at {at:#x}"),
            }
        }
    }

    #[test]
    fn starts_with_a_warm_up() {
        let mut r = Regs::default();
        start(|at, v| r.access(at, v));
        // Bits that were set stay, but for the double speed.
        assert_eq!(r.writes, [(STATUS, 0x4_0000), (CTRL, 0x11)]);
    }

    #[test]
    fn reads_only_what_waits() {
        let mut r = Regs::default();
        assert_eq!(next(|at, v| r.access(at, v)), None);
        r.waiting = 2;
        assert_eq!(next(|at, v| r.access(at, v)), Some(0xdead_0001));
        assert_eq!(next(|at, v| r.access(at, v)), Some(0xdead_0000));
        assert_eq!(next(|at, v| r.access(at, v)), None);
    }
}
