//! Serial console on the PL011 UART (UART0), GPIO 14 (TXD) and 15 (RXD).
//!
//! Register offsets: BCM2835 ARM Peripherals, chapter 13 (UART) and
//! section 6.2 (GPIO function select). Transmit only for now.

use crate::cpu::dmb;
use crate::mmio::{Reg, read, write};

const GPFSEL1: Reg = Reg::at(0x20_0004);

const UART0: Reg = Reg::at(0x20_1000);
const DR: Reg = UART0; // offset 0x00
const FR: Reg = UART0.plus(0x18);
const IBRD: Reg = UART0.plus(0x24);
const FBRD: Reg = UART0.plus(0x28);
const LCRH: Reg = UART0.plus(0x2c);
const CR: Reg = UART0.plus(0x30);
const IMSC: Reg = UART0.plus(0x38);
const ICR: Reg = UART0.plus(0x44);

const FR_BUSY: u32 = 1 << 3;
const FR_TXFF: u32 = 1 << 5;
const LCRH_FEN: u32 = 1 << 4;
const LCRH_WLEN_8: u32 = 0b11 << 5;
const CR_UARTEN: u32 = 1 << 0;
const CR_TXE: u32 = 1 << 8;
const CR_RXE: u32 = 1 << 9;

/// UART reference clock. Pinned to 48 MHz by `init_uart_clock` in
/// config.txt (also the firmware default).
const UART_CLOCK_HZ: u32 = 48_000_000;
const BAUD: u32 = 115_200;
/// Divisor = clock / (16 * baud), as a 16.6 fixed-point number, rounded.
const DIVISOR_X64: u32 = (UART_CLOCK_HZ * 4 + BAUD / 2) / BAUD;

/// Upper bound on polls of a status flag before giving up. For the boot and for the report of a
/// crash; the main loop does not wait (`write_ready`).
const SPIN_LIMIT: u32 = 100_000;

/// Poll `FR` until `mask` bits are clear. Returns false after SPIN_LIMIT
/// polls.
fn wait_clear(mask: u32) -> bool {
    for _ in 0..SPIN_LIMIT {
        if read(FR) & mask == 0 {
            return true;
        }
    }
    false
}

/// Set up GPIO 14/15 and the PL011 for 115200 8N1 with FIFOs.
pub(crate) fn init() {
    dmb();
    write(CR, 0);
    wait_clear(FR_BUSY);
    dmb();

    // GPIO 14 and 15 to alternate function 0 (PL011 TXD0/RXD0). The
    // firmware's default pull settings are kept.
    let mut fsel = read(GPFSEL1);
    fsel &= !((0b111 << 12) | (0b111 << 15));
    fsel |= (0b100 << 12) | (0b100 << 15);
    write(GPFSEL1, fsel);
    dmb();

    write(ICR, 0x7ff);
    write(IBRD, DIVISOR_X64 >> 6);
    write(FBRD, DIVISOR_X64 & 0x3f);
    write(LCRH, LCRH_WLEN_8 | LCRH_FEN);
    write(IMSC, 0);
    write(CR, CR_UARTEN | CR_TXE | CR_RXE);
    dmb();
}

/// Send one byte. Dropped if the transmit FIFO stays full.
pub(crate) fn write_byte(byte: u8) {
    if wait_clear(FR_TXFF) {
        write(DR, u32::from(byte));
    }
}

/// Send as much of `bytes` as the transmit FIFO takes now, without waiting.
/// Returns how many bytes that was.
pub(crate) fn write_ready(bytes: &[u8]) -> usize {
    dmb();
    let mut sent = 0;
    for &byte in bytes {
        if read(FR) & FR_TXFF != 0 {
            break;
        }
        write(DR, u32::from(byte));
        sent += 1;
    }
    dmb();
    sent
}

pub(crate) fn write_str(s: &str) {
    dmb();
    for byte in s.bytes() {
        write_byte(byte);
    }
    dmb();
}

/// `core::fmt` sink for the serial console.
pub(crate) struct Console;

impl core::fmt::Write for Console {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        write_str(s);
        Ok(())
    }
}
