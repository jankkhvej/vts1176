//! The SD card: pins, power and clock of the EMMC controller, and reads
//! during the boot. The driver itself is `vts_sd`, which never waits; only
//! the boot does, here, with the watchdog kicked and a limit on each step in
//! the driver.
//!
//! The chip has two controllers for the card slot, on GPIO 48 to 53:
//! SDHOST with function ALT0 and EMMC with ALT3 (the datasheet lists these pins as "internal"
//! only; in QEMU the card answers EMMC with ALT3 and not with ALT0).

use core::fmt::Write;

use vts_board::resetnote::{Phase, Reason};
use vts_sd::{BLOCK, Error, Regs, Sd, Status, regs};

use crate::mailbox::{self, Clock, Device};
use crate::mmio::{PERIPHERAL_BASE, read, write};
use crate::{console, cpu, note, timer, watchdog};

const EMMC: usize = PERIPHERAL_BASE + regs::OFFSET;
const GPIO: usize = PERIPHERAL_BASE + 0x20_0000;
/// GPIO 40 to 49 and 50 to 53, three bits per pin.
const GPFSEL4: usize = GPIO + 0x10;
const GPFSEL5: usize = GPIO + 0x14;
const PINS_4: u32 = 0o77 << 24;
const PINS_5: u32 = 0o7777;
/// ALT3 is 0b111, so all bits of the six pins are set.
const ALT3_4: u32 = PINS_4;
const ALT3_5: u32 = PINS_5;

pub struct Emmc;

impl Regs for Emmc {
    fn read(&mut self, at: usize) -> u32 {
        read(EMMC + at)
    }

    fn write(&mut self, at: usize, value: u32) {
        write(EMMC + at, value);
    }

    fn wait_us(&mut self, us: u32) {
        // The counter may be about to change, so one more.
        let start = timer::now_us();
        while timer::now_us().wrapping_sub(start) <= us {}
    }
}

pub type Card = Sd<Emmc>;

/// Connect the card to the controller and start it. The boot log says what
/// the firmware left behind and what card there is.
pub fn init() -> Option<Card> {
    note::set(Reason::Running(Phase::SdCard));
    let card = connect();
    note::set(Reason::Running(Phase::Boot));
    card
}

fn connect() -> Option<Card> {
    let start = timer::now();
    let (sel4, sel5) = (read(GPFSEL4), read(GPFSEL5));
    let functions = (sel4 & PINS_4) >> 24 | (sel5 & PINS_5) << 6;
    let powered = mailbox::power_on(Device::SdCard);
    let clock = mailbox::clock_rate(Clock::Emmc);
    cpu::dmb();
    let _ = write!(
        console::Log,
        "sd: firmware left pins 53-48 at {functions:06o}, control {:#x} {:#x} {:#x}, clock {}/{} kHz (set/measured), power {}\r\n",
        read(EMMC + regs::CONTROL0),
        read(EMMC + regs::CONTROL1),
        read(EMMC + regs::CONTROL2),
        clock.0.unwrap_or(0) / 1000,
        clock.1.unwrap_or(0) / 1000,
        if powered { "on" } else { "NOT ON" },
    );
    let Some(base_hz) = clock.0.or(clock.1) else {
        let _ = write!(console::Log, "sd: no clock\r\n");
        return None;
    };
    cpu::dmb();
    write(GPFSEL4, sel4 & !PINS_4 | ALT3_4);
    write(GPFSEL5, sel5 & !PINS_5 | ALT3_5);
    cpu::dmb();
    let mut sd = Sd::new(Emmc, base_hz);
    sd.start(timer::now());
    let mut first = [0; BLOCK];
    let result = finish(&mut sd, &mut []).and_then(|_| read_blocks(&mut sd, 0, &mut first));
    let ms = (timer::now() - start) / 1000;
    let _ = match (result, sd.info()) {
        (Ok(()), Some(i)) => write!(
            console::Log,
            "sd: {} {}, {} MB, {} kHz, ready in {ms} ms, boot signature {}\r\n",
            if i.high_capacity { "SDHC/SDXC" } else { "SDSC" },
            core::str::from_utf8(&i.name).unwrap_or("?"),
            i.blocks >> 11,
            i.clock_hz / 1000,
            if first.ends_with(&[0x55, 0xaa]) {
                "found"
            } else {
                "missing"
            },
        ),
        (Err(Error::NoCard), _) => write!(console::Log, "sd: no card ({ms} ms)\r\n"),
        (e, _) => write!(console::Log, "sd: failed, {e:?} ({ms} ms)\r\n"),
    };
    result.ok().map(|_| sd)
}

/// Wait for the driver. For the boot only: the main loop polls.
/// Returns the longest poll in microseconds.
fn finish(sd: &mut Card, buf: &mut [u8]) -> Result<u32, Error> {
    let mut longest = 0;
    cpu::dmb();
    let result = loop {
        let now = timer::now();
        let status = sd.poll(now, buf);
        longest = longest.max((timer::now() - now) as u32);
        match status {
            // Every state of the driver has a deadline, so this ends.
            Status::Busy => watchdog::kick(),
            Status::Ready => break Ok(longest),
            Status::Failed(e) => break Err(e),
            Status::Off => break Err(Error::NotReady),
        }
    };
    cpu::dmb();
    result
}

/// Read whole blocks and wait for them. For the boot only.
pub fn read_blocks(sd: &mut Card, first: u32, buf: &mut [u8]) -> Result<(), Error> {
    sd.read(first, buf.len(), timer::now())?;
    finish(sd, buf).map(|_| ())
}

/// How much `bench` reads for each size of read.
const BENCH_BYTES: usize = 4 << 20;

/// Read the start of the card in pieces of several sizes: the speed, the
/// longest poll (which the main loop would have to bear), and whether
/// every way gives the same bytes.
pub fn bench(sd: &mut Card) {
    note::set(Reason::Running(Phase::SdCard));
    let mut sums = [0u32; 3];
    for (blocks, sum) in [1, 8, 128].into_iter().zip(&mut sums) {
        let mut buf = alloc::vec![0; blocks * BLOCK];
        let (mut longest, mut busy) = (0, 0);
        for at in (0..BENCH_BYTES).step_by(buf.len()) {
            let start = timer::now();
            let result = sd
                .read((at / BLOCK) as u32, buf.len(), start)
                .and_then(|()| finish(sd, &mut buf));
            busy += timer::now() - start;
            match result {
                Ok(poll) => longest = longest.max(poll),
                Err(e) => {
                    let _ = write!(console::Log, "sd-bench: failed at {at}: {e:?}\r\n");
                    note::set(Reason::Running(Phase::Boot));
                    return;
                }
            }
            for w in buf.as_chunks::<4>().0 {
                *sum = sum.rotate_left(1) ^ u32::from_le_bytes(*w);
            }
        }
        let _ = write!(
            console::Log,
            "sd-bench: {} bytes at a time: {} KB/s, longest poll {longest} us\r\n",
            buf.len(),
            (BENCH_BYTES as u64 * 1_000_000 / busy.max(1)) >> 10,
        );
    }
    let same = sums.iter().all(|s| *s == sums[0]);
    let _ = write!(
        console::Log,
        "sd-bench: {}, {} reads repeated, checksum {:08x}\r\nsd-bench: done\r\n",
        if same {
            "same data every time"
        } else {
            "DATA DIFFERS"
        },
        sd.repeated,
        sums[0],
    );
    note::set(Reason::Running(Phase::Boot));
}
