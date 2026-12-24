//! VideoCore mailbox, property channel: how the ARM asks the GPU firmware
//! for a framebuffer, clocks and board information.
//!
//! References: Raspberry Pi firmware wiki ("Mailboxes", "Accessing
//! mailboxes", "Mailbox property interface") and FreeBSD
//! `bcm2835_mbox.c` (BSD-2-Clause) for register offsets and flags.

use crate::cpu::{self, dmb};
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

/// The bus address of ARM memory, for DMA masters such as the USB
/// controller.
pub fn arm_to_bus(addr: usize) -> u32 {
    addr as u32 | BUS_SDRAM
}

/// Upper bound on status polls per mailbox step. The firmware can take
/// tens of milliseconds to set a display mode; this allows roughly a
/// second at boot. Boot-time setup only, never from the main loop.
const SPIN_LIMIT: u32 = 10_000_000;

/// A property message buffer. The mailbox passes only the upper 28 bits of
/// its address, so it must be 16-byte aligned; it is aligned to a whole
/// data cache line (and Rust pads its size to the alignment) so the cache
/// maintenance in [`call`] touches nothing but the message.
#[repr(C, align(32))]
pub struct Message<const N: usize>(pub [u32; N]);

const _: () = assert!(align_of::<Message<1>>() == cpu::CACHE_LINE);

/// Send a property message and wait (bounded) for the GPU's answer, which
/// is written back into `msg`. Returns true if the GPU answered and
/// reported success in the header.
pub fn call<const N: usize>(msg: &mut Message<N>) -> bool {
    let words = &mut msg.0;
    words[0] = (N * 4) as u32;
    words[1] = REQUEST;

    // The GPU reads and writes the message in RAM, past the ARM data
    // cache: write our copy back first, and drop the cached lines before
    // reading the answer.
    let addr = words.as_ptr() as u32;
    let bus = addr | BUS_SDRAM;
    let size = size_of::<Message<N>>();
    cpu::clean_dcache(addr as usize, size);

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
            cpu::invalidate_dcache(addr as usize, size);
            // SAFETY: plain read of our own buffer, which the GPU has just
            // finished writing; volatile so the compiler does not reuse a
            // value read before the call.
            let code = unsafe { core::ptr::read_volatile(&raw const words[1]) };
            return code == RESPONSE_OK;
        }
    }
    false
}

const TAG_GET_ARM_MEMORY: u32 = 0x0001_0005;
const TAG_GET_VC_MEMORY: u32 = 0x0001_0006;

/// How the firmware split the RAM: the ARM's part (from 0) and the GPU's
/// part (above it, holding the framebuffer), each as `(base, size)` in
/// ARM physical addresses. Set by `gpu_mem` in `config.txt`.
pub struct MemorySplit {
    pub arm: (u32, u32),
    pub gpu: (u32, u32),
}

pub fn memory_split() -> Option<MemorySplit> {
    let mut msg = Message([
        0,
        0,
        TAG_GET_ARM_MEMORY,
        8,
        0,
        0,
        0,
        TAG_GET_VC_MEMORY,
        8,
        0,
        0,
        0,
        0, // end tag
    ]);
    if !call(&mut msg) {
        return None;
    }
    let m = &msg.0;
    Some(MemorySplit {
        arm: (bus_to_arm(m[5]) as u32, m[6]),
        gpu: (bus_to_arm(m[10]) as u32, m[11]),
    })
}

const TAG_SET_POWER_STATE: u32 = 0x0002_8001;

/// Device ids (mailbox property interface, "Unique device IDs").
#[derive(Clone, Copy)]
pub enum Device {
    SdCard = 0,
    Usb = 3,
}

/// Switch a device on and wait until its power is stable. False if the
/// firmware does not know it or left it off.
pub fn power_on(device: Device) -> bool {
    // State: bit 0 = on, bit 1 = wait (request) or no such device (answer).
    let mut msg = Message([0, 0, TAG_SET_POWER_STATE, 8, 8, device as u32, 0b11, 0]);
    call(&mut msg) && msg.0[6] & 0b11 == 0b01
}

const TAG_GET_MAC_ADDRESS: u32 = 0x0001_0003;

/// The board's Ethernet address (the LAN9512 has no memory of its own for
/// it). `None` if the firmware does not say.
pub fn mac_address() -> Option<[u8; 6]> {
    let mut msg = Message([0, 0, TAG_GET_MAC_ADDRESS, 8, 0, 0, 0, 0]);
    if !call(&mut msg) || msg.0[4] & 1 << 31 == 0 {
        return None;
    }
    let ([a, b, c, d], [e, f, ..]) = (msg.0[5].to_le_bytes(), msg.0[6].to_le_bytes());
    let mac = [a, b, c, d, e, f];
    // One for a single host, and not all zeros.
    (a & 1 == 0 && mac != [0; 6]).then_some(mac)
}

const TAG_GET_CLOCK_RATE: u32 = 0x0003_0002;
const TAG_GET_CLOCK_RATE_MEASURED: u32 = 0x0003_0047;

/// Clock ids (mailbox property interface, "Unique clock IDs").
#[derive(Clone, Copy)]
pub enum Clock {
    /// What the SD card controller (EMMC) gets.
    Emmc = 1,
    Arm = 3,
    Core = 4,
    Sdram = 8,
}

/// A clock's rate in Hz: the one the firmware set, and the one it
/// measures (which respects clamping and throttling). `None` for each the
/// firmware does not answer, or reports as 0.
pub fn clock_rate(clock: Clock) -> (Option<u32>, Option<u32>) {
    let id = clock as u32;
    let mut msg = Message([
        0,
        0,
        TAG_GET_CLOCK_RATE,
        8,
        0,
        id,
        0,
        TAG_GET_CLOCK_RATE_MEASURED,
        8,
        0,
        id,
        0,
        0, // end tag
    ]);
    if !call(&mut msg) {
        return (None, None);
    }
    // Only a tag the firmware answered counts (bit 31 of its length word).
    let answered = |len: u32, hz: u32| (len & 1 << 31 != 0 && hz != 0).then_some(hz);
    let m = &msg.0;
    (answered(m[4], m[6]), answered(m[9], m[11]))
}

fn wait_status_clear(mask: u32) -> bool {
    for _ in 0..SPIN_LIMIT {
        if read(MBOX_STATUS) & mask == 0 {
            return true;
        }
    }
    false
}
