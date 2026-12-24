//! VideoCore mailbox, property channel: how the ARM asks the GPU firmware
//! for a framebuffer, clocks and board information.
//!
//! References: Raspberry Pi firmware wiki ("Mailboxes", "Accessing
//! mailboxes", "Mailbox property interface") and FreeBSD
//! `bcm2835_mbox.c` (BSD-2-Clause) for register offsets and flags.

use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::cpu::{self, dmb};
use crate::mmio::{PERIPHERAL_BASE, read, write};
use crate::timer;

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

pub(crate) const REQUEST: u32 = 0x0000_0000;
pub(crate) const RESPONSE_OK: u32 = 0x8000_0000;

/// On the BCM2835 the GPU sees SDRAM through the L2-cached alias at bus
/// address 0x4000_0000 (FreeBSD `BCM2835_VCBUS_SDRAM_CACHED`).
const BUS_SDRAM: u32 = 0x4000_0000;

/// Convert a bus address returned by the GPU into an ARM physical address.
pub(crate) fn bus_to_arm(bus: u32) -> usize {
    (bus & 0x3fff_ffff) as usize
}

/// The bus address of ARM memory, for DMA masters such as the USB
/// controller.
pub(crate) fn arm_to_bus(addr: usize) -> u32 {
    addr as u32 | BUS_SDRAM
}

/// How long a call may take. The firmware can take tens of milliseconds to
/// set a display mode. This is below the watchdog's 2 s, and it can happen
/// only once: see [`PENDING`].
const ANSWER_US: u64 = 1_000_000;
/// How long a call waits for the answer to one that was given up.
const LATE_US: u64 = 10_000;

/// Words in the largest message.
const MAX_WORDS: usize = 40;

/// A property message.
pub(crate) struct Message<const N: usize>(pub [u32; N]);

/// The memory the GPU works on, as whole data cache lines, so that their
/// maintenance touches nothing else. It is never a caller's own memory: an
/// answer that comes too late would overwrite what is there by then. The
/// mailbox passes only the upper 28 bits of its address.
#[repr(C, align(32))]
struct Shared([u32; MAX_WORDS]);

const _: () = assert!(align_of::<Shared>() == cpu::CACHE_LINE);

static mut SHARED: Shared = Shared([0; MAX_WORDS]);

/// The GPU has [`SHARED`] and has not answered. Set also when a call is cut
/// short by a panic, whose report makes calls of its own.
static PENDING: AtomicBool = AtomicBool::new(false);

/// Send a property message and wait (bounded) for the GPU's answer, which
/// is written back into `msg`. Returns true if the GPU answered and
/// reported success in the header.
pub(crate) fn call<const N: usize>(msg: &mut Message<N>) -> bool {
    const { assert!(N <= MAX_WORDS) };
    let shared = addr_of_mut!(SHARED).cast::<u32>();
    let addr = shared as usize;
    let bus = arm_to_bus(addr);
    if PENDING.load(Ordering::Relaxed) && !wait_answer(bus, timer::now() + LATE_US) {
        return false;
    }
    let end = timer::now() + ANSWER_US;
    if !wait_status_clear(STATUS_FULL, end) {
        return false;
    }

    msg.0[0] = size_of_val(&msg.0) as u32;
    msg.0[1] = REQUEST;
    for (i, &word) in msg.0.iter().enumerate() {
        // SAFETY: inside SHARED (N is checked above), which the GPU does not
        // have now. Only this function uses it, and never from an interrupt.
        unsafe { shared.wrapping_add(i).write_volatile(word) };
    }
    // The GPU reads and writes the message in RAM, past the ARM data cache:
    // write our copy back first, and drop the cached lines before reading
    // the answer.
    cpu::clean_dcache(addr, size_of::<Shared>());
    PENDING.store(true, Ordering::Relaxed);
    dmb();
    write(MBOX_WRITE, bus | CHANNEL_PROPERTY);
    if !wait_answer(bus, end) {
        return false;
    }
    // SAFETY: whole lines of SHARED, which were written back above.
    unsafe { cpu::invalidate_dcache(addr, size_of::<Shared>()) };
    for (i, word) in msg.0.iter_mut().enumerate() {
        // SAFETY: as above; the GPU has just given it back.
        *word = unsafe { shared.wrapping_add(i).read_volatile() };
    }
    msg.0[1] == RESPONSE_OK
}

/// Wait until the GPU gives the message back; skip messages on other channels.
fn wait_answer(bus: u32, end: u64) -> bool {
    while wait_status_clear(STATUS_EMPTY, end) {
        if read(MBOX_READ) == bus | CHANNEL_PROPERTY {
            dmb();
            PENDING.store(false, Ordering::Relaxed);
            return true;
        }
    }
    false
}

fn wait_status_clear(mask: u32, end: u64) -> bool {
    loop {
        if read(MBOX_STATUS) & mask == 0 {
            return true;
        }
        // Barriers between the peripherals (BCM2835 ARM Peripherals, 1.3).
        dmb();
        if timer::now() >= end {
            return false;
        }
        dmb();
    }
}

const TAG_GET_ARM_MEMORY: u32 = 0x0001_0005;
const TAG_GET_VC_MEMORY: u32 = 0x0001_0006;

/// How the firmware split the RAM: the ARM's part (from 0) and the GPU's
/// part (above it, holding the framebuffer), each as `(base, size)` in
/// ARM physical addresses. Set by `gpu_mem` in `config.txt`.
pub(crate) struct MemorySplit {
    pub arm: (u32, u32),
    pub gpu: (u32, u32),
}

pub(crate) fn memory_split() -> Option<MemorySplit> {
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
pub(crate) enum Device {
    SdCard = 0,
    Usb = 3,
}

/// Switch a device on and wait until its power is stable. False if the
/// firmware does not know it or left it off.
pub(crate) fn power_on(device: Device) -> bool {
    // State: bit 0 = on, bit 1 = wait (request) or no such device (answer).
    let mut msg = Message([0, 0, TAG_SET_POWER_STATE, 8, 8, device as u32, 0b11, 0]);
    call(&mut msg) && msg.0[6] & 0b11 == 0b01
}

const TAG_GET_MAC_ADDRESS: u32 = 0x0001_0003;

/// The board's Ethernet address (the LAN9512 has no memory of its own for
/// it). `None` if the firmware does not say.
pub(crate) fn mac_address() -> Option<[u8; 6]> {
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
pub(crate) enum Clock {
    /// What the SD card controller (EMMC) gets.
    Emmc = 1,
    Arm = 3,
    Core = 4,
    Sdram = 8,
}

/// A clock's rate in Hz: the one the firmware set, and the one it
/// measures (which respects clamping and throttling). `None` for each the
/// firmware does not answer, or reports as 0.
pub(crate) fn clock_rate(clock: Clock) -> (Option<u32>, Option<u32>) {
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
