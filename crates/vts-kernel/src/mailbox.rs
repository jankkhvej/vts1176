//! VideoCore mailbox, property channel: how the ARM asks the GPU firmware
//! for a framebuffer, clocks and board information.
//!
//! References: Raspberry Pi firmware wiki ("Mailboxes", "Accessing
//! mailboxes", "Mailbox property interface") and FreeBSD
//! `bcm2835_mbox.c` (BSD-2-Clause) for register offsets and flags.

use crate::cpu::dmb;
use crate::mmio::{PERIPHERAL_BASE, read, write};

const MBOX_BASE: usize = PERIPHERAL_BASE + 0xb880;
/// Mailbox 0 (GPU to ARM): read register.
const MBOX_READ: usize = MBOX_BASE; // offset 0x00
/// Mailbox 0 status.
const MBOX_STATUS: usize = MBOX_BASE + 0x18;
/// Mailbox 1 (ARM to GPU): write register.
const MBOX_WRITE: usize = MBOX_BASE + 0x20;

const STATUS_FULL: u32 = 0x8000_0000;
const STATUS_EMPTY: u32 = 0x4000_0000;

/// Property tags, ARM to VideoCore.
const CHANNEL_PROPERTY: u32 = 8;

pub const REQUEST: u32 = 0x0000_0000;
pub const RESPONSE_OK: u32 = 0x8000_0000;

/// On the BCM2835 the GPU sees SDRAM through the L2-cached alias at bus
/// address 0x4000_0000 (FreeBSD `BCM2835_VCBUS_SDRAM_CACHED`).
const BUS_SDRAM: u32 = 0x4000_0000;

/// Convert a bus address returned by the GPU into an ARM physical address.
pub fn bus_to_arm(bus: u32) -> usize {
    (bus & 0x3fff_ffff) as usize
}

/// Upper bound on status polls per mailbox step. The firmware can take
/// tens of milliseconds to set a display mode; this allows roughly a
/// second at boot. Boot-time setup only, never from the main loop.
const SPIN_LIMIT: u32 = 10_000_000;

/// A property message buffer. The mailbox passes only the upper 28 bits of
/// its address, so it must be 16-byte aligned.
#[repr(C, align(16))]
pub struct Message<const N: usize>(pub [u32; N]);

/// Send a property message and wait (bounded) for the GPU's answer, which
/// is written back into `msg`. Returns true if the GPU answered and
/// reported success in the header.
pub fn call<const N: usize>(msg: &mut Message<N>) -> bool {
    let words = &mut msg.0;
    words[0] = (N * 4) as u32;
    words[1] = REQUEST;

    // The ARM data cache is still off, so no cache maintenance is needed
    // here yet. Once caches are on, clean before and invalidate after.
    let addr = words.as_ptr() as u32;
    let bus = addr | BUS_SDRAM;

    dmb();
    if !wait_status_clear(STATUS_FULL) {
        return false;
    }
    write(MBOX_WRITE, bus | CHANNEL_PROPERTY);

    // Wait for our reply; skip messages on other channels.
    for _ in 0..16 {
        if !wait_status_clear(STATUS_EMPTY) {
            return false;
        }
        let reply = read(MBOX_READ);
        if reply & 0xf == CHANNEL_PROPERTY && reply & !0xf == bus {
            dmb();
            // SAFETY: plain read of our own buffer, which the GPU has just
            // finished writing; volatile so the compiler does not reuse a
            // value read before the call.
            let code = unsafe { core::ptr::read_volatile(&words[1]) };
            return code == RESPONSE_OK;
        }
    }
    false
}

fn wait_status_clear(mask: u32) -> bool {
    for _ in 0..SPIN_LIMIT {
        if read(MBOX_STATUS) & mask == 0 {
            return true;
        }
    }
    false
}
