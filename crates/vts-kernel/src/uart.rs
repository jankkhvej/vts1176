//! Serial console on the PL011 UART (UART0), GPIO 14 (TXD) and 15 (RXD).
//!
//! Register offsets: BCM2835 ARM Peripherals, chapter 13 (UART) and
//! section 6.2 (GPIO function select). Transmit only for now.

use crate::cpu::dmb;
use crate::mmio::{PERIPHERAL_BASE, read, write};

const GPFSEL1: usize = PERIPHERAL_BASE + 0x20_0004;

const UART0: usize = PERIPHERAL_BASE + 0x20_1000;
const DR: usize = UART0; // offset 0x00
const FR: usize = UART0 + 0x18;
const IBRD: usize = UART0 + 0x24;
const FBRD: usize = UART0 + 0x28;
const LCRH: usize = UART0 + 0x2c;
const CR: usize = UART0 + 0x30;
const IMSC: usize = UART0 + 0x38;
const ICR: usize = UART0 + 0x44;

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

/// Upper bound on polls of a status flag before giving up. Early boot
/// logging only: later the console moves to an interrupt-fed ring buffer.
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
    for (i, &byte) in bytes.iter().enumerate() {
        if read(FR) & FR_TXFF != 0 {
            return i;
        }
        write(DR, u32::from(byte));
    }
    bytes.len()
}

pub(crate) fn write_str(s: &str) {
    for byte in s.bytes() {
        write_byte(byte);
    }
}

/// `core::fmt` sink for the serial console.
pub(crate) struct Console;

impl core::fmt::Write for Console {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        write_str(s);
        Ok(())
    }
}
