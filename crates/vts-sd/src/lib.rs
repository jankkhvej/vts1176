//! SD card driver for the BCM2835's EMMC controller.
//!
//! [`Sd`] is a state machine: [`Sd::start`], [`Sd::read`] and [`Sd::write`] only note what
//! to do, and each [`Sd::poll`] does a little of it and returns, at most the copying
//! of one block of 512 bytes. It never waits for the card, and
//! every state has a deadline, so a card that is pulled out or falls
//! silent ends in an error.
//!
//! Cards of standard (SDSC), high (SDHC) and extended capacity (SDXC) work,
//! with four data lines at 25 MHz. MMC cards do not.
//!
//! The registers come from the BCM2835 ARM Peripherals datasheet, chapter
//! 5. The order of the start-up, the meaning of the SD commands and three things about
//! this controller that the datasheet does not say (the pause after each
//! write, the power bits, the shifted long responses) were learned from
//! FreeBSD's `bcm2835_sdhci.c`, `sdhci.c`, `mmc.c` and `mmcreg.h`; no code
//! was copied.

#![no_std]
// The data come from outside: no index or number without a check, or a reason.
#![cfg_attr(
    not(test),
    warn(clippy::cast_possible_truncation, clippy::indexing_slicing)
)]
#![warn(clippy::expect_used, clippy::panic, clippy::string_slice)] // each would restart the board
#![warn(missing_docs)]
#![forbid(unsafe_code)]

mod csd;
pub mod regs;

use regs::*;

/// Bytes in a block. Cards count in these, whatever their own block size.
pub const BLOCK: usize = BLOCK_BYTES as usize;
const BLOCK_BYTES: u32 = 512;
/// The most blocks that one read can fetch (the controller's counter).
pub const MAX_BLOCKS: usize = 0xffff;

/// Access to the controller.
pub trait Regs {
    /// The register at this offset ([`regs`]).
    fn read(&mut self, at: usize) -> u32;
    /// Write the register at this offset.
    fn write(&mut self, at: usize, value: u32);
    /// Wait for a few microseconds (at most 6).
    fn wait_us(&mut self, us: u32);
}

/// Why the card cannot be used, or not for this.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// Nothing answers: no card, or not an SD card.
    NoCard,
    /// It answers, but not in a way that this driver can work with.
    Unsupported,
    /// The card did not get ready or did not answer in time.
    Timeout,
    /// A checksum was wrong.
    Checksum,
    /// The card reported an error (its status word).
    Card(u32),
    /// The controller itself does not do what it should.
    Controller,
    /// The card needs a password.
    Locked,
    /// The blocks asked for are not on the card, or too many or none.
    Range,
    /// The card is not started or still busy.
    NotReady,
}

/// What the card is doing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    /// Not started, or given up after an error: only `start` helps.
    Off,
    /// At work: poll again.
    Busy,
    /// The card is ready, and the last read or write, if any, is complete.
    Ready,
    /// What was asked for failed; said once. The next poll tells whether the card
    /// can still be used (`Ready`) or not (`Off`).
    Failed(Error),
}

/// What is known about the card once it is ready.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Info {
    /// Size in blocks of 512 bytes.
    pub blocks: u32,
    /// Addressed by block (SDHC, SDXC) and not by byte (SDSC).
    pub high_capacity: bool,
    /// Product name.
    pub name: [u8; 5],
    /// The card's clock while reading.
    pub clock_hz: u32,
}

/// The commands, in the order of the start-up.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    /// CMD0: all cards to the idle state.
    Idle,
    /// CMD8: the voltage; cards before version 2 do not answer.
    Interface,
    /// CMD55 and ACMD41: ask until the card is powered up.
    PowerUpPrefix,
    PowerUp,
    /// CMD2 and CMD3: identification, and an address for the card.
    Identify,
    Address,
    /// CMD9: the size.
    Size,
    /// CMD7: select the card.
    Select,
    /// CMD55 and ACMD42: no pull-up on data line 3.
    PullUpPrefix,
    PullUp,
    /// CMD55 and ACMD6: four data lines.
    WidthPrefix,
    Width,
    /// CMD16: blocks of 512 bytes; only SDSC cards need it.
    BlockLength,
    /// CMD17 or CMD18 to read, CMD24 to write.
    Transfer,
    /// CMD13 after a write: whether the card has stored the block.
    Stored,
    /// After a failed read or write, CMD12 and CMD13: stop, and see how the card is.
    Stop,
    Check,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Off,
    Ready,
    Failed(Error),
    /// The whole controller is being reset.
    Reset,
    /// The clock was set up; goes on with the step once it runs.
    Clock(Step),
    /// Nothing to do until this time.
    Pause(u64, Step),
    /// The command and data lines are being reset.
    Lines(Step),
    /// The command goes out when the lines are free.
    Issue(Step),
    /// The command is out, the answer not yet in.
    Answer(Step),
    /// Blocks are coming in, or one is going out.
    Data,
}

/// For the start-up. The standard asks for at most 400 kHz.
const SLOW_HZ: u32 = 400_000;
/// What every SD card can do without being asked.
const FAST_HZ: u32 = 25_000_000;

/// The controller's own work: resets, clock, lines getting free.
const CONTROLLER_US: u64 = 100_000;
/// An answer takes at most 64 clocks, the busy signal after it longer.
const ANSWER_US: u64 = 500_000;
/// Between two blocks.
const DATA_US: u64 = 500_000;
/// A card may take 0.5 s to store a block. Also for how long it may stay busy
/// after that, and for the pause between two questions.
const STORE_US: u64 = 1_000_000;
const STORE_AGAIN_US: u64 = 100;
/// From the first ACMD41 on. The standard gives the card one second.
const POWER_UP_US: u64 = 1_500_000;
const POWER_UP_AGAIN_US: u64 = 5_000;
/// Clocks for the card before its first command (at least 74, about 0.2 ms), and time
/// after CMD0.
const SETTLE_US: u64 = 1_000;
/// A read or write is tried this often.
const TRIES: u32 = 3;

/// 2.7 to 3.6 V.
const OCR_VOLTAGES: u32 = 0x00ff_8000;
const OCR_HIGH_CAPACITY: u32 = 1 << 30;
const OCR_POWERED_UP: u32 = 1 << 31;
/// CMD8: 2.7 to 3.6 V and a pattern that the card repeats.
const INTERFACE: u32 = 0x1aa;

/// Errors in a card's status word. Left out: "locked" (bit 25), which is a state, and
/// "bad checksum" and "illegal command" (23 and 22), which are about the
/// command before, for example a CMD8 that an old card does not know.
const STATUS_ERRORS: u32 = 0xfd38_0000;
const STATUS_LOCKED: u32 = 1 << 25;
/// In the answer to CMD3, bits 15 to 13 stand for bits 23, 22 and 19.
const ADDRESS_ERROR: u32 = 1 << 13;
/// The state "transfer" (bits 12:9): selected and idle.
const STATE_TRANSFER: u32 = 4;
/// The states "receive" and "programming": still busy with a block.
const STATES_STORING: [u32; 2] = [6, 7];

/// The read or write that is under way.
#[derive(Clone, Copy, Default)]
struct Transfer {
    write: bool,
    first: u32,
    count: usize,
    done: usize,
    tries: u32,
}

/// The card and the controller it is in.
pub struct Sd<R> {
    regs: R,
    base_hz: u32,
    /// Pause after each register write.
    gap_us: u32,
    state: State,
    /// When the state is given up.
    deadline: u64,
    /// When ACMD41 is given up.
    power_up_by: u64,
    /// When a card that is busy storing a block is given up.
    stored_by: u64,
    /// The card answered CMD8.
    version_2: bool,
    /// The card's address, in the high half as commands want it.
    address: u32,
    info: Info,
    transfer: Transfer,
    /// Why the read or write failed that is being cleaned up after.
    error: Error,
    /// Reads and writes that had to be repeated, since the start.
    pub repeated: u32,
}

impl<R: Regs> Sd<R> {
    /// `base_hz` is the clock that the controller gets.
    pub fn new(regs: R, base_hz: u32) -> Self {
        Sd {
            regs,
            base_hz,
            gap_us: 0,
            state: State::Off,
            deadline: 0,
            power_up_by: 0,
            stored_by: 0,
            version_2: false,
            address: 0,
            info: Info::default(),
            transfer: Transfer::default(),
            error: Error::NoCard,
            repeated: 0,
        }
    }

    /// Start the card from scratch, whatever was going on. `now` is in microseconds.
    pub fn start(&mut self, now: u64) {
        self.info = Info::default();
        self.version_2 = false;
        self.address = 0;
        self.repeated = 0;
        self.gap_us = gap_us(SLOW_HZ);
        self.set(CONTROL1, SRST_HC);
        self.enter(State::Reset, now + CONTROLLER_US);
    }

    /// Read `len` bytes (whole blocks) from block `first` on. The bytes go
    /// into the buffer given to [`poll`](Self::poll), and they count only once
    /// it says `Ready`.
    pub fn read(&mut self, first: u32, len: usize, now: u64) -> Result<(), Error> {
        if self.state != State::Ready {
            return Err(Error::NotReady);
        }
        let count = len / BLOCK;
        let on_card = u32::try_from(count)
            .ok()
            .and_then(|n| first.checked_add(n))
            .is_some_and(|end| end <= self.info.blocks);
        if !len.is_multiple_of(BLOCK) || !(1..=MAX_BLOCKS).contains(&count) || !on_card {
            return Err(Error::Range);
        }
        self.transfer = Transfer {
            write: false,
            first,
            count,
            done: 0,
            tries: 1,
        };
        self.issue(Step::Transfer, now);
        Ok(())
    }

    /// Write one block. Its contents are the first 512 bytes of the buffer given to
    /// [`poll`](Self::poll), the same ones until that says `Ready`; then the
    /// card has stored them. After a failure the block may have the old
    /// contents or the new ones.
    pub fn write(&mut self, block: u32, now: u64) -> Result<(), Error> {
        if self.state != State::Ready {
            return Err(Error::NotReady);
        }
        if block >= self.info.blocks {
            return Err(Error::Range);
        }
        self.transfer = Transfer {
            write: true,
            first: block,
            count: 1,
            done: 0,
            tries: 1,
        };
        self.issue(Step::Transfer, now);
        Ok(())
    }

    /// The card, once it is ready.
    pub fn info(&self) -> Option<Info> {
        (self.info.clock_hz != 0).then_some(self.info)
    }

    /// Go on with the work. `buf` is where a read goes and a write comes from: the same buffer
    /// in every call until that is over, as long as asked for; otherwise it may
    /// be empty.
    pub fn poll(&mut self, now: u64, buf: &mut [u8]) -> Status {
        match self.state {
            State::Off => return Status::Off,
            State::Ready => return Status::Ready,
            State::Failed(e) => {
                // A card that is given up has no clock.
                self.state = match self.info.clock_hz {
                    0 => State::Off,
                    _ => State::Ready,
                };
                return Status::Failed(e);
            }
            State::Reset => {
                if self.regs.read(CONTROL1) & SRST_HC == 0 {
                    self.set(CONTROL2, 0);
                    self.set(CONTROL0, POWER_3V3);
                    self.set(IRPT_EN, 0);
                    self.set(IRPT_MASK, ALL_USED);
                    self.set_clock(SLOW_HZ, Step::Idle, now);
                }
            }
            State::Clock(next) => {
                let control = self.regs.read(CONTROL1);
                if control & CLK_STABLE != 0 {
                    self.set(CONTROL1, control | CLK_EN);
                    self.state = State::Pause(now + SETTLE_US, next);
                }
            }
            State::Pause(until, next) => {
                if now >= until {
                    self.issue(next, now);
                }
                return Status::Busy;
            }
            State::Lines(next) => {
                if self.regs.read(CONTROL1) & (SRST_CMD | SRST_DATA) == 0 {
                    self.issue(next, now);
                }
            }
            State::Issue(step) => {
                // CMD12 ends a transfer, so it does not wait for one, and a card
                // that stores a block answers CMD13.
                let lines = match step {
                    Step::Stop | Step::Stored | Step::Check => CMD_INHIBIT,
                    _ => CMD_INHIBIT | DAT_INHIBIT,
                };
                if self.regs.read(STATUS) & lines == 0 {
                    self.send(step);
                    self.enter(State::Answer(step), now + ANSWER_US);
                }
            }
            State::Answer(step) => self.answer(step, now),
            State::Data => self.data(buf, now),
        }
        // Still the same after its time: the deadline moves with each new
        // state and with each block.
        if now >= self.deadline {
            match self.state {
                State::Answer(step) => self.no_answer(step, Error::Timeout, now),
                State::Data => self.recover(Error::Timeout, now),
                State::Reset | State::Clock(_) | State::Lines(_) | State::Issue(_) => {
                    self.give_up(Error::Controller);
                }
                State::Off | State::Ready | State::Failed(_) | State::Pause(..) => {}
            }
        }
        Status::Busy
    }

    fn enter(&mut self, state: State, deadline: u64) {
        self.state = state;
        self.deadline = deadline;
    }

    fn issue(&mut self, step: Step, now: u64) {
        self.enter(State::Issue(step), now + CONTROLLER_US);
    }

    /// The card is of no use any more until the next start.
    fn give_up(&mut self, error: Error) {
        self.info = Info::default();
        self.state = State::Failed(error);
    }

    /// Two writes within two card clocks can get lost in this controller,
    /// so there is a pause after each.
    fn set(&mut self, at: usize, value: u32) {
        self.regs.write(at, value);
        self.regs.wait_us(self.gap_us);
    }

    fn set_clock(&mut self, hz: u32, next: Step, now: u64) {
        let (bits, out) = divider(self.base_hz, hz);
        let control = self.regs.read(CONTROL1);
        // Stopped first: a divider must not change under a running clock.
        self.set(CONTROL1, control & !CLK_EN);
        self.set(CONTROL1, DATA_TIMEOUT_MAX | bits | CLK_INTLEN);
        self.gap_us = gap_us(out);
        self.enter(State::Clock(next), now + CONTROLLER_US);
    }

    fn reset_lines(&mut self, next: Step, now: u64) {
        let control = self.regs.read(CONTROL1);
        self.set(CONTROL1, control | SRST_CMD | SRST_DATA);
        self.enter(State::Lines(next), now + CONTROLLER_US);
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "the controller counts at most 65535 blocks"
    )]
    fn send(&mut self, step: Step) {
        const PLAIN: u32 = CMD_RESPONSE_48 | CMD_CHECK_CRC | CMD_CHECK_INDEX;
        const BUSY: u32 = CMD_RESPONSE_48_BUSY | CMD_CHECK_CRC | CMD_CHECK_INDEX;
        const LONG: u32 = CMD_RESPONSE_136 | CMD_CHECK_CRC;
        let card = self.address;
        let (index, arg, flags) = match step {
            Step::Idle => (0, 0, 0),
            Step::Interface => (8, INTERFACE, PLAIN),
            Step::PowerUpPrefix => (55, 0, PLAIN),
            Step::PowerUp => {
                let high = if self.version_2 { OCR_HIGH_CAPACITY } else { 0 };
                // This answer has no checksum.
                (41, OCR_VOLTAGES | high, CMD_RESPONSE_48)
            }
            Step::Identify => (2, 0, LONG),
            Step::Address => (3, 0, PLAIN),
            Step::Size => (9, card, LONG),
            Step::Select => (7, card, BUSY),
            Step::PullUpPrefix | Step::WidthPrefix => (55, card, PLAIN),
            Step::PullUp => (42, 0, PLAIN),
            Step::Width => (6, 2, PLAIN),
            Step::BlockLength => (16, BLOCK_BYTES, PLAIN),
            Step::Transfer => {
                let r = self.transfer;
                self.set(BLKSIZECNT, (r.count as u32) << 16 | BLOCK_BYTES);
                let at = if self.info.high_capacity {
                    r.first
                } else {
                    // Such a card has at most 4 GB.
                    r.first.wrapping_mul(BLOCK_BYTES)
                };
                let data = PLAIN | CMD_IS_DATA;
                match r.count {
                    _ if r.write => (24, at, data),
                    1 => (17, at, data | TM_READ),
                    _ => (
                        18,
                        at,
                        data | TM_READ | TM_MULTI_BLOCK | TM_BLKCNT_EN | TM_AUTO_CMD12,
                    ),
                }
            }
            Step::Stop => (12, 0, BUSY | CMD_ABORT),
            Step::Check | Step::Stored => (13, card, PLAIN),
        };
        self.set(INTERRUPT, u32::MAX);
        self.set(ARG1, arg);
        self.set(CMDTM, index << CMD_INDEX_SHIFT | flags);
    }

    fn answer(&mut self, step: Step, now: u64) {
        let flags = self.regs.read(INTERRUPT);
        if flags & CMD_ERRORS != 0 {
            let error = match flags & CMD_ERRORS {
                CTO_ERR => Error::Timeout,
                _ => Error::Checksum,
            };
            return self.no_answer(step, error, now);
        }
        // The end of the busy signal counts as the end of data.
        let wanted = match step {
            Step::Select | Step::Stop => CMD_DONE | DATA_DONE,
            _ => CMD_DONE,
        };
        if flags & wanted != wanted {
            return;
        }
        let resp = self.regs.read(RESP0);
        // The status of the card, in the answers that have it.
        let has_status = !matches!(
            step,
            Step::Idle
                | Step::Interface
                | Step::PowerUp
                | Step::Identify
                | Step::Address
                | Step::Size
                | Step::Stop
                // Still has the error of the read that failed.
                | Step::Check
        );
        if has_status && resp & STATUS_ERRORS != 0 {
            let error = Error::Card(resp);
            return match step {
                Step::Transfer | Step::Stored => self.recover(error, now),
                _ => self.give_up(error),
            };
        }
        let next = match step {
            Step::Idle => {
                self.state = State::Pause(now + SETTLE_US, Step::Interface);
                return;
            }
            Step::Interface => {
                if resp & 0xfff != INTERFACE {
                    return self.give_up(Error::Unsupported);
                }
                self.version_2 = true;
                self.power_up_by = now + POWER_UP_US;
                Step::PowerUpPrefix
            }
            Step::PowerUpPrefix => Step::PowerUp,
            Step::PowerUp => {
                if resp & OCR_POWERED_UP != 0 {
                    if resp & OCR_VOLTAGES == 0 {
                        return self.give_up(Error::Unsupported);
                    }
                    self.info.high_capacity = self.version_2 && resp & OCR_HIGH_CAPACITY != 0;
                    Step::Identify
                } else if now >= self.power_up_by {
                    return self.give_up(Error::Timeout);
                } else {
                    self.state = State::Pause(now + POWER_UP_AGAIN_US, Step::PowerUpPrefix);
                    return;
                }
            }
            Step::Identify => {
                self.info.name = csd::name(self.long_response(resp));
                Step::Address
            }
            Step::Address => {
                if resp & ADDRESS_ERROR != 0 {
                    return self.give_up(Error::Card(resp));
                }
                self.address = resp & 0xffff_0000;
                Step::Size
            }
            Step::Size => {
                let Some(blocks) = csd::blocks(self.long_response(resp)) else {
                    return self.give_up(Error::Unsupported);
                };
                // Its blocks have addresses in bytes, which end at 4 GB. After that a
                // write would go to the wrong block.
                if !self.info.high_capacity && u64::from(blocks) * BLOCK as u64 > 1 << 32 {
                    return self.give_up(Error::Unsupported);
                }
                self.info.blocks = blocks;
                Step::Select
            }
            Step::Select => {
                if resp & STATUS_LOCKED != 0 {
                    return self.give_up(Error::Locked);
                }
                Step::PullUpPrefix
            }
            Step::PullUpPrefix => Step::PullUp,
            Step::PullUp => Step::WidthPrefix,
            Step::WidthPrefix => Step::Width,
            Step::Width => {
                let control = self.regs.read(CONTROL0);
                self.set(CONTROL0, control | HCTL_DWIDTH);
                return self.set_clock(FAST_HZ, Step::BlockLength, now);
            }
            Step::BlockLength => {
                self.info.clock_hz = divider(self.base_hz, FAST_HZ).1;
                self.state = State::Ready;
                return;
            }
            Step::Transfer => {
                self.set(INTERRUPT, CMD_DONE);
                return self.enter(State::Data, now + DATA_US);
            }
            Step::Stored => {
                match resp >> 9 & 0xf {
                    STATE_TRANSFER => self.state = State::Ready,
                    s if STATES_STORING.contains(&s) && now < self.stored_by => {
                        self.state = State::Pause(now + STORE_AGAIN_US, Step::Stored);
                    }
                    _ => self.recover(Error::Timeout, now),
                }
                return;
            }
            Step::Stop => {
                self.stored_by = now + STORE_US;
                Step::Check
            }
            Step::Check => {
                let storing = STATES_STORING.contains(&(resp >> 9 & 0xf));
                if self.transfer.write && storing && now < self.stored_by {
                    self.state = State::Pause(now + STORE_AGAIN_US, Step::Check);
                    return;
                }
                if resp >> 9 & 0xf != STATE_TRANSFER {
                    return self.give_up(self.error);
                }
                if self.transfer.tries >= TRIES {
                    self.state = State::Failed(self.error);
                    return;
                }
                self.transfer.tries += 1;
                self.transfer.done = 0;
                self.repeated = self.repeated.wrapping_add(1);
                Step::Transfer
            }
        };
        self.issue(next, now);
    }

    /// The step's command got no answer, or a damaged one.
    fn no_answer(&mut self, step: Step, error: Error, now: u64) {
        match step {
            Step::Interface if error == Error::Timeout => {
                self.power_up_by = now + POWER_UP_US;
                self.reset_lines(Step::PowerUpPrefix, now);
            }
            Step::PowerUpPrefix if error == Error::Timeout && !self.version_2 => {
                self.give_up(Error::NoCard);
            }
            Step::Transfer | Step::Stored => self.recover(error, now),
            // The card may have stopped by itself, and then does not answer
            // this one.
            Step::Stop => {
                self.stored_by = now + STORE_US;
                self.reset_lines(Step::Check, now);
            }
            // It was there, and now it is not.
            Step::Check if error == Error::Timeout => self.give_up(Error::NoCard),
            _ => self.give_up(error),
        }
    }

    /// A read or write failed: bring controller and card back in order, then try again.
    fn recover(&mut self, error: Error, now: u64) {
        self.error = error;
        self.reset_lines(Step::Stop, now);
    }

    fn data(&mut self, buf: &mut [u8], now: u64) {
        let flags = self.regs.read(INTERRUPT);
        if flags & DATA_ERRORS != 0 {
            let error = match flags & DATA_ERRORS {
                DTO_ERR => Error::Timeout,
                _ => Error::Checksum,
            };
            return self.recover(error, now);
        }
        let Transfer { count, done, .. } = self.transfer;
        if self.transfer.write && done < count {
            if flags & WRITE_RDY == 0 {
                return;
            }
            self.set(INTERRUPT, WRITE_RDY);
            let Some(block) = buf.first_chunk::<BLOCK>() else {
                return self.recover(Error::Range, now);
            };
            for word in block.as_chunks::<4>().0 {
                self.set(DATA, u32::from_le_bytes(*word));
            }
            self.transfer.done += 1;
            self.deadline = now + STORE_US;
        } else if done < count && flags & READ_RDY != 0 {
            // Cleared first: the next block sets it again.
            self.set(INTERRUPT, READ_RDY);
            let at = done * BLOCK;
            let Some(block) = buf.get_mut(at..at + BLOCK) else {
                return self.recover(Error::Range, now);
            };
            for word in block.as_chunks_mut::<4>().0 {
                *word = self.regs.read(DATA).to_le_bytes();
            }
            self.transfer.done += 1;
            self.deadline = now + DATA_US;
        } else if flags & DATA_DONE != 0 {
            if done == count && self.transfer.write {
                self.stored_by = now + STORE_US;
                self.issue(Step::Stored, now);
            } else if done == count {
                self.state = State::Ready;
            } else {
                self.recover(Error::Controller, now);
            }
        }
    }

    fn long_response(&mut self, first: u32) -> u128 {
        let mut words = [first; 4];
        for (i, w) in words.iter_mut().enumerate().skip(1) {
            *w = self.regs.read(RESP0 + 4 * i);
        }
        csd::long_response(words)
    }
}

/// Two clocks of the card, rounded up.
fn gap_us(clock_hz: u32) -> u32 {
    2_000_000 / clock_hz.max(1) + 1
}
