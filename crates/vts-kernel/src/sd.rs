//! The SD card: pins, power and clock of the EMMC controller, and reads
//! during the boot. The driver itself is `vts_sd`, which never waits; only
//! the boot does, here, with the watchdog kicked and a limit on each step in
//! the driver. In the main loop the card belongs to files.rs.
//!
//! The chip has two controllers for the card slot, on GPIO 48 to 53:
//! SDHOST with function ALT0 and EMMC with ALT3 (the datasheet lists these pins as "internal"
//! only; in QEMU the card answers EMMC with ALT3 and not with ALT0).

use alloc::vec::Vec;
use core::fmt::Write;
use core::pin::pin;
use core::task::{Context, Poll, Waker};

use vts_board::resetnote::{Phase, Reason};
use vts_core::settings;
use vts_crypto::{Secret, Sha256, quiet};
use vts_fat::{Blocks, Kind, Volume};
use vts_sd::{BLOCK, Error, Regs, Sd, Status, regs};
use vts_session::seed_file;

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

pub(crate) struct Emmc;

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

pub(crate) type Card = Sd<Emmc>;

/// Connect the card to the controller and start it. The boot log says what
/// the firmware left behind and what card there is. If there is none or it does
/// not work, the driver has no `info`; a card put in later can still be started.
pub(crate) fn init() -> Option<Card> {
    note::set(Reason::Running(Phase::SdCard));
    let mut card = connect();
    if let Some(card) = card.as_mut().filter(|c| c.info().is_some())
        && let Err(e) = wait(show_volume(card))
    {
        let _ = write!(console::Log, "fat: {e:?}\r\n");
    }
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
    Some(sd)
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
pub(crate) fn read_blocks(sd: &mut Card, first: u32, buf: &mut [u8]) -> Result<(), Error> {
    sd.read(first, buf.len(), timer::now())?;
    finish(sd, buf).map(|_| ())
}

/// Wait for something that reads files. For the boot only.
fn wait<T>(f: impl Future<Output = T>) -> T {
    let mut f = pin!(f);
    loop {
        if let Poll::Ready(value) = f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            return value;
        }
        watchdog::kick();
    }
}

/// The card as a disk for `vts_fat` that waits for every read, for the boot only.
struct BootDisk<'a>(&'a mut Card);

impl Blocks for BootDisk<'_> {
    type Error = Error;

    fn count(&self) -> u32 {
        self.0.info().map_or(0, |i| i.blocks)
    }

    async fn read(&mut self, first: u32, buf: &mut [u8]) -> Result<(), Error> {
        read_blocks(self.0, first, buf)
    }
}

type FatError = vts_fat::Error<Error>;

/// Find the FAT32 volume and read a file that every boot card has. The boot
/// log gets its size and its first line.
async fn show_volume(card: &mut Card) -> Result<(), FatError> {
    let start = timer::now();
    let mut volume = Volume::mount(BootDisk(card)).await?;
    let _ = write!(
        console::Log,
        "fat: FAT32, {} MB in clusters of {} bytes\r\n",
        volume.size() >> 11,
        volume.cluster_bytes(),
    );
    let mut file = volume.open("config.txt").await?;
    let mut buf = [0; BLOCK];
    let len = volume.read(&mut file, &mut buf).await?;
    let line = buf[..len].split(|b| matches!(b, b'\r' | b'\n')).next();
    let _ = write!(
        console::Log,
        "fat: config.txt, {} bytes, read in {} ms: \"{}\"\r\n",
        file.size(),
        (timer::now() - start) / 1000,
        // At most a line of the screen, and nothing but ASCII.
        line.unwrap_or(&[])[..]
            .iter()
            .take(60)
            .map(|b| match b {
                b' '..=b'~' => char::from(*b),
                _ => '?',
            })
            .collect::<alloc::string::String>(),
    );
    Ok(())
}

/// The settings file, whole. `None` if there is none, or no volume that could
/// have one.
pub(crate) fn read_settings(card: &mut Card) -> Result<Option<Vec<u8>>, FatError> {
    wait(settings_file(card))
}

async fn settings_file(card: &mut Card) -> Result<Option<Vec<u8>>, FatError> {
    let mut volume = match Volume::mount(BootDisk(card)).await {
        Err(FatError::NoVolume | FatError::Unsupported) => return Ok(None),
        mounted => mounted?,
    };
    let mut file = match volume.open(settings::FILE).await {
        Err(FatError::NotFound) => return Ok(None),
        opened => opened?,
    };
    // One byte more than allowed is enough to see that it is too large.
    let mut bytes = alloc::vec![0; settings::MAX_BYTES + 1];
    let mut len = 0;
    while len < bytes.len() {
        match volume.read(&mut file, &mut bytes[len..]).await? {
            0 => break,
            n => len += n,
        }
    }
    bytes.truncate(len);
    Ok(Some(bytes))
}

/// The seed file for the random generator, into `seed`. False: there is none, or not
/// one of ours.
pub(crate) fn read_seed(
    card: &mut Card,
    seed: &mut Secret<{ seed_file::BYTES }>,
) -> Result<bool, FatError> {
    let _quiet = quiet();
    wait(async {
        let mut volume = Volume::mount(BootDisk(card)).await?;
        let mut file = match volume.open(seed_file::FILE).await {
            Err(FatError::NotFound) => return Ok(false),
            opened => opened?,
        };
        Ok(file.size() as usize == seed_file::BYTES
            && volume.read(&mut file, seed.expose_mut()).await? == seed_file::BYTES)
    })
}

/// List the root directory and read the kernel's own file: how fast files
/// are, and a checksum to compare with `shasum -a 256 kernel.img`.
async fn bench_files(card: &mut Card) -> Result<(), FatError> {
    let mut volume = Volume::mount(BootDisk(card)).await?;
    let mut dir = volume.root();
    while let Some(entry) = volume.next(&mut dir).await? {
        let _ = match entry.kind {
            Kind::Dir(_) => write!(console::Log, "sd-bench: {}/\r\n", entry.name),
            Kind::File(f) => {
                write!(
                    console::Log,
                    "sd-bench: {}, {} bytes\r\n",
                    entry.name,
                    f.size()
                )
            }
        };
    }
    let mut file = volume.open("kernel.img").await?;
    let mut buf = alloc::vec![0; 64 << 10];
    let mut hash = Sha256::new();
    let mut busy = 0;
    loop {
        let start = timer::now();
        let len = volume.read(&mut file, &mut buf).await?;
        busy += timer::now() - start;
        if len == 0 {
            break;
        }
        hash.update(&buf[..len]);
    }
    let _ = write!(
        console::Log,
        "sd-bench: kernel.img, {} KB/s, SHA-256 ",
        (u64::from(file.size()) * 1_000_000 / busy.max(1)) >> 10,
    );
    for byte in hash.digest() {
        let _ = write!(console::Log, "{byte:02x}");
    }
    let _ = write!(console::Log, "\r\n");
    Ok(())
}

/// How much `bench` reads for each size of read.
const BENCH_BYTES: usize = 4 << 20;

/// Read the start of the card in pieces of several sizes: the speed, the
/// longest poll (which the main loop would have to bear), and whether
/// every way gives the same bytes.
pub(crate) fn bench(sd: &mut Card) {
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
        "sd-bench: {}, {} reads repeated, checksum {:08x}\r\n",
        if same {
            "same data every time"
        } else {
            "DATA DIFFERS"
        },
        sd.repeated,
        sums[0],
    );
    if let Err(e) = wait(bench_files(sd)) {
        let _ = write!(console::Log, "sd-bench: files: {e:?}\r\n");
    }
    let _ = write!(console::Log, "sd-bench: done\r\n");
    note::set(Reason::Running(Phase::Boot));
}
