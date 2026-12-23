//! The driver against a simulated controller with a simulated card, whose
//! faults are set by each test.

use std::collections::VecDeque;

use vts_sd::regs::*;
use vts_sd::{BLOCK, Error, Info, Regs, Sd, Status};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    None,
    /// Standard capacity, before version 2: no answer to CMD8.
    Old,
    Standard,
    High,
}

/// What goes wrong, and when.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Fault {
    Nothing,
    /// The first `n` reads break off at their second block.
    BadChecksums(u32),
    /// The same, but the card stays silent.
    Silence(u32),
    /// Gone in the middle of the next read.
    PulledOut,
    /// Never powered up.
    NotReady,
    /// This command gets no answer.
    NoAnswer(u32),
    /// Its answer has a bad checksum.
    BadAnswer(u32),
    /// The controller never ends a reset.
    StuckReset,
    /// The clock never runs.
    NoClock,
    /// The lines are never free.
    Inhibited,
    /// Every read is refused with this status.
    Refused(u32),
    Locked,
    /// CMD8 comes back with something else.
    WrongEcho,
    /// The end of the transfer is never reported.
    NoEnd,
    /// It is reported after the first block.
    EarlyEnd,
    /// Bad checksums, and the card does not stop sending when told to.
    NoStop,
    /// The first `n` blocks written arrive damaged.
    BadWrites(u32),
    /// The end of a write is never reported, for the first `n` of them.
    SilentWrites(u32),
    /// The card finds out while it stores the block (its status), always.
    NotStored(u32),
    /// The card is busy for this many questions after a write.
    SlowStore(u32),
    /// The controller never asks for the data.
    NoRoom,
    /// Gone in the middle of the next write.
    PulledOutWriting,
}

struct Card {
    kind: Kind,
    fault: Fault,
    regs: [u32; 64],
    /// Data that waits in the controller.
    fifo: VecDeque<u32>,
    /// Blocks still to come, and the next one.
    left: u32,
    next: u32,
    app: bool,
    selected: bool,
    wide: bool,
    power_ups: u32,
    reads: u32,
    writes: u32,
    /// Where the block goes that is being written, and what has come of it.
    target: Option<u32>,
    arrived: Vec<u32>,
    /// Questions that a busy card still answers with "programming".
    busy: u32,
    /// Errors that the next status has.
    errors: u32,
    stored: std::collections::HashMap<u32, Vec<u32>>,
    log: Vec<u32>,
}

const SIZE: u32 = 4096;

fn content(block: u32, word: u32) -> u32 {
    block.wrapping_mul(0x9e37_79b9) ^ word.wrapping_mul(0x0101_0101)
}

impl Card {
    fn new(kind: Kind, fault: Fault) -> Self {
        Card {
            kind,
            fault,
            regs: [0; 64],
            fifo: VecDeque::new(),
            left: 0,
            next: 0,
            app: false,
            selected: false,
            wide: false,
            power_ups: 0,
            reads: 0,
            writes: 0,
            target: None,
            arrived: vec![],
            busy: 0,
            errors: 0,
            stored: Default::default(),
            log: vec![],
        }
    }

    fn flag(&mut self, bits: u32) {
        assert_eq!(self.regs[IRPT_MASK / 4] & bits, bits, "masked flag");
        self.regs[INTERRUPT / 4] |= bits;
    }

    fn next_block(&mut self) {
        let bad = |n| self.reads <= n && self.left == 1;
        match self.fault {
            _ if self.left == 0 => {}
            Fault::EarlyEnd if self.left == 1 => return self.flag(DATA_DONE),
            Fault::NoStop if self.left == 1 => return self.flag(DCRC_ERR),
            Fault::BadChecksums(n) if bad(n) => return self.flag(DCRC_ERR),
            Fault::Silence(n) if bad(n) => return,
            Fault::PulledOut if self.left == 1 => {
                self.kind = Kind::None;
                return self.flag(DTO_ERR);
            }
            _ => {}
        }
        if self.left == 0 {
            if self.fault != Fault::NoEnd {
                self.flag(DATA_DONE);
            }
            return;
        }
        match self.stored.get(&self.next) {
            Some(words) => self.fifo.extend(words),
            None => self.fifo.extend((0..128).map(|w| content(self.next, w))),
        }
        self.left -= 1;
        self.next += 1;
        self.flag(READ_RDY);
    }

    fn command(&mut self, cmdtm: u32) {
        let index = cmdtm >> CMD_INDEX_SHIFT;
        let arg = self.regs[ARG1 / 4];
        let app = std::mem::take(&mut self.app);
        self.log.push(index);
        let clock = self.regs[CONTROL1 / 4];
        assert!(clock & CLK_EN != 0 && clock & CLK_STABLE != 0, "no clock");
        assert_eq!(cmdtm & CMD_IS_DATA != 0, matches!(index, 17 | 18 | 24));
        let silent = match index {
            _ if self.kind == Kind::None => index != 0,
            8 => self.kind == Kind::Old,
            // Only while there is data.
            12 => self.left == 0,
            _ => false,
        };
        if silent || self.fault == Fault::NoAnswer(index) {
            return self.flag(CTO_ERR);
        }
        if self.fault == Fault::BadAnswer(index) {
            return self.flag(CCRC_ERR);
        }
        let high = self.kind == Kind::High;
        let mut status = if self.selected { 4 << 9 } else { 3 << 9 };
        if self.busy != 0 {
            // Any other command is illegal now.
            if index != 13 {
                assert_eq!(index, 12, "the card is busy");
                return self.flag(CTO_ERR);
            }
            self.busy -= 1;
            status = 7 << 9;
        }
        if index == 13 {
            status |= std::mem::take(&mut self.errors);
        }
        let resp = match (index, app) {
            (0, _) => 0,
            (8, _) => match self.fault {
                Fault::WrongEcho => 0x155,
                _ => arg,
            },
            (55, _) => {
                self.app = true;
                // An old card complains about the CMD8 before.
                status | if self.kind == Kind::Old { 1 << 22 } else { 0 }
            }
            (41, true) => {
                assert_eq!(arg & 0xff_8000, 0xff_8000);
                assert_eq!(arg >> 30 & 1 != 0, self.kind != Kind::Old);
                self.power_ups += 1;
                let up = self.power_ups > 3 && self.fault != Fault::NotReady;
                0xff_8000 | u32::from(up) << 31 | u32::from(high) << 30
            }
            (2, _) => {
                let cid = u128::from_be_bytes(*b"\x03SDSIM42\x10\0\0\0\0\0\0\0");
                self.long(cid)
            }
            (3, _) => 0x1234_0500,
            (9, _) => {
                assert_eq!(arg, 0x1234_0000);
                self.long(match high {
                    true => 1 << 126 | u128::from(SIZE / 1024 - 1) << 48,
                    // 2^2 * 2^9 bytes per unit.
                    false => 9 << 80 | u128::from(SIZE / 4 - 1) << 62,
                })
            }
            (7, _) => {
                assert_eq!(arg, 0x1234_0000);
                self.selected = true;
                self.flag(DATA_DONE);
                3 << 9 | u32::from(self.fault == Fault::Locked) << 25
            }
            (42, true) => status,
            (6, true) => {
                assert_eq!(arg, 2);
                self.wide = true;
                status
            }
            (16, _) => {
                assert_eq!(arg, 512);
                status
            }
            (17 | 18, _) => {
                // Several blocks need a count and an end (CMD12).
                let many = TM_MULTI_BLOCK | TM_BLKCNT_EN | TM_AUTO_CMD12;
                let want = TM_READ | if index == 18 { many } else { 0 };
                assert_eq!(cmdtm & 0xffff, want);
                return self.read_command(index, arg, status);
            }
            (24, _) => {
                // From the controller to the card, one block.
                assert_eq!(cmdtm & 0xffff, 0);
                return self.write_command(arg, status);
            }
            (12, _) => {
                self.left = 0;
                self.flag(DATA_DONE);
                5 << 9
            }
            (13, _) if self.fault == Fault::NoStop => 5 << 9,
            (13, _) => status,
            other => panic!("command {other:?}"),
        };
        self.regs[RESP0 / 4] = resp;
        self.flag(CMD_DONE);
    }

    fn read_command(&mut self, index: u32, arg: u32, status: u32) {
        assert!(self.selected);
        assert_eq!(
            self.regs[CONTROL0 / 4] & HCTL_DWIDTH != 0,
            self.wide,
            "card and controller differ in width"
        );
        let size = self.regs[BLKSIZECNT / 4];
        assert_eq!(size & 0xffff, 512);
        self.reads += 1;
        self.left = size >> 16;
        assert_eq!(index == 17, self.left == 1);
        self.next = match self.kind {
            Kind::High => arg,
            _ => {
                assert_eq!(arg % 512, 0);
                arg / 512
            }
        };
        assert!(self.next + self.left <= SIZE);
        let error = match self.fault {
            Fault::Refused(e) => e,
            _ => 0,
        };
        self.regs[RESP0 / 4] = status | error;
        self.flag(CMD_DONE);
        match error {
            0 => self.next_block(),
            _ => self.left = 0,
        }
    }

    fn write_command(&mut self, arg: u32, status: u32) {
        assert!(self.selected);
        assert_eq!(self.regs[BLKSIZECNT / 4], 1 << 16 | 512);
        let block = match self.kind {
            Kind::High => arg,
            _ => {
                assert_eq!(arg % 512, 0);
                arg / 512
            }
        };
        assert!(block < SIZE);
        self.writes += 1;
        self.regs[RESP0 / 4] = status;
        self.flag(CMD_DONE);
        self.arrived.clear();
        self.target = Some(block);
        if self.fault != Fault::NoRoom {
            self.flag(WRITE_RDY);
        }
    }

    fn data_word(&mut self, word: u32) {
        let block = self.target.expect("nobody waits for data");
        self.arrived.push(word);
        if self.arrived.len() < 128 {
            return;
        }
        self.target = None;
        match self.fault {
            Fault::BadWrites(n) if self.writes <= n => return self.flag(DCRC_ERR),
            Fault::SilentWrites(n) if self.writes <= n => return,
            Fault::NotStored(status) => self.errors = status,
            Fault::PulledOutWriting => {
                self.kind = Kind::None;
                return self.flag(DTO_ERR);
            }
            _ => {
                self.stored.insert(block, self.arrived.clone());
            }
        }
        if let Fault::SlowStore(n) = self.fault {
            self.busy = n;
        }
        self.flag(DATA_DONE);
    }

    /// Put a 136-bit answer into the registers, as the controller does.
    fn long(&mut self, value: u128) -> u32 {
        let v = value >> 8;
        for i in 0..4 {
            self.regs[RESP0 / 4 + i] = (v >> (32 * i)) as u32;
        }
        v as u32
    }
}

impl Regs for &mut Card {
    fn read(&mut self, at: usize) -> u32 {
        match at {
            DATA => {
                let word = self.fifo.pop_front().expect("read too much");
                if self.fifo.is_empty() {
                    self.next_block();
                }
                word
            }
            STATUS if self.fault == Fault::Inhibited => CMD_INHIBIT,
            STATUS if self.busy != 0 => DAT_INHIBIT,
            _ => self.regs[at / 4],
        }
    }

    fn write(&mut self, at: usize, value: u32) {
        match at {
            INTERRUPT => self.regs[at / 4] &= !value,
            CONTROL1 => {
                let mut v = value;
                if v & SRST_HC != 0 {
                    self.regs = [0; 64];
                }
                if v & SRST_DATA != 0 {
                    self.fifo.clear();
                }
                if self.fault != Fault::StuckReset {
                    v &= !(SRST_HC | SRST_CMD | SRST_DATA);
                }
                if v & CLK_INTLEN != 0 && self.fault != Fault::NoClock {
                    v |= CLK_STABLE;
                }
                self.regs[at / 4] = v;
            }
            CMDTM => self.command(value),
            DATA => self.data_word(value),
            _ => self.regs[at / 4] = value,
        }
    }

    fn wait_us(&mut self, us: u32) {
        assert!(us <= 6, "{us} us is a long wait");
    }
}

const BASE_HZ: u32 = 250_000_000;

/// Poll until it is over, 10 us apart; the result and the time it took.
fn run(sd: &mut Sd<&mut Card>, now: &mut u64, buf: &mut [u8]) -> Status {
    for _ in 0..1_000_000 {
        *now += 10;
        match sd.poll(*now, buf) {
            Status::Busy => {}
            over => return over,
        }
    }
    panic!("no end");
}

fn start(card: &mut Card) -> (Sd<&mut Card>, u64, Status) {
    let mut now = 5_000_000;
    let mut sd = Sd::new(card, BASE_HZ);
    sd.start(now);
    let status = run(&mut sd, &mut now, &mut []);
    (sd, now, status)
}

fn check(buf: &[u8], first: u32) {
    for (i, w) in buf.as_chunks::<4>().0.iter().enumerate() {
        let i = i as u32;
        assert_eq!(u32::from_le_bytes(*w), content(first + i / 128, i % 128));
    }
}

#[test]
fn starts_and_reads_all_kinds_of_cards() {
    for kind in [Kind::Old, Kind::Standard, Kind::High] {
        let mut card = Card::new(kind, Fault::Nothing);
        let (mut sd, mut now, status) = start(&mut card);
        assert_eq!(status, Status::Ready, "{kind:?}");
        let info = Info {
            blocks: SIZE,
            high_capacity: kind == Kind::High,
            name: *b"SIM42",
            clock_hz: 25_000_000,
        };
        assert_eq!(sd.info(), Some(info));
        for (first, blocks) in [(0, 1), (7, 3), (SIZE - 1, 1), (0, SIZE as usize)] {
            let mut buf = vec![0; blocks * BLOCK];
            sd.read(first, buf.len(), now).unwrap();
            assert_eq!(run(&mut sd, &mut now, &mut buf), Status::Ready);
            check(&buf, first);
        }
        assert_eq!(sd.repeated, 0);
        let commands = &card.log[..4];
        assert_eq!(commands, [0, 8, 55, 41]);
    }
}

#[test]
fn refuses_blocks_that_are_not_there() {
    let mut card = Card::new(Kind::High, Fault::Nothing);
    let (mut sd, now, _) = start(&mut card);
    for (first, len) in [
        (0, 0),
        (0, 100),
        (SIZE, BLOCK),
        (SIZE - 1, 2 * BLOCK),
        (u32::MAX, BLOCK),
        (0, 0x1_0000 * BLOCK),
    ] {
        assert_eq!(sd.read(first, len, now), Err(Error::Range));
    }
    sd.read(0, BLOCK, now).unwrap();
    assert_eq!(sd.read(0, BLOCK, now), Err(Error::NotReady));
}

#[test]
fn start_errors() {
    for (kind, fault, error) in [
        (Kind::None, Fault::Nothing, Error::NoCard),
        (Kind::High, Fault::NotReady, Error::Timeout),
        (Kind::High, Fault::WrongEcho, Error::Unsupported),
        (Kind::High, Fault::StuckReset, Error::Controller),
        (Kind::High, Fault::NoClock, Error::Controller),
        (Kind::High, Fault::Inhibited, Error::Controller),
        (Kind::High, Fault::Locked, Error::Locked),
        (Kind::High, Fault::NoAnswer(55), Error::Timeout),
        (Kind::High, Fault::NoAnswer(7), Error::Timeout),
        (Kind::Old, Fault::NoAnswer(55), Error::NoCard),
        (Kind::High, Fault::BadAnswer(8), Error::Checksum),
        (Kind::High, Fault::BadAnswer(9), Error::Checksum),
    ] {
        let mut card = Card::new(kind, fault);
        let (mut sd, now, status) = start(&mut card);
        assert_eq!(status, Status::Failed(error), "{kind:?} {fault:?}");
        assert!(now < 7_000_000, "{fault:?} took {now}");
        assert_eq!(sd.poll(now, &mut []), Status::Off);
        assert_eq!(sd.info(), None);
        assert_eq!(sd.read(0, BLOCK, now), Err(Error::NotReady));
    }
}

#[test]
fn failed_reads_are_repeated() {
    for fault in [Fault::BadChecksums(2), Fault::Silence(2)] {
        let mut card = Card::new(Kind::High, fault);
        let (mut sd, mut now, _) = start(&mut card);
        let mut buf = [0; 3 * BLOCK];
        sd.read(5, buf.len(), now).unwrap();
        assert_eq!(run(&mut sd, &mut now, &mut buf), Status::Ready, "{fault:?}");
        check(&buf, 5);
        assert_eq!(sd.repeated, 2);
    }
}

#[test]
fn a_read_that_never_works_leaves_the_card_usable() {
    for (fault, error) in [
        (Fault::BadChecksums(3), Error::Checksum),
        (Fault::Silence(3), Error::Timeout),
    ] {
        let mut card = Card::new(Kind::Standard, fault);
        let (mut sd, mut now, _) = start(&mut card);
        let mut buf = [0; 2 * BLOCK];
        sd.read(5, buf.len(), now).unwrap();
        assert_eq!(run(&mut sd, &mut now, &mut buf), Status::Failed(error));
        assert_eq!(sd.poll(now, &mut buf), Status::Ready);
        // The fault is over now.
        sd.read(9, buf.len(), now).unwrap();
        assert_eq!(run(&mut sd, &mut now, &mut buf), Status::Ready);
        check(&buf, 9);
    }
}

#[test]
fn an_error_from_the_card_is_passed_on() {
    let mut card = Card::new(Kind::High, Fault::Refused(1 << 21));
    let (mut sd, mut now, _) = start(&mut card);
    let mut buf = [0; BLOCK];
    sd.read(0, buf.len(), now).unwrap();
    let status = run(&mut sd, &mut now, &mut buf);
    assert_eq!(status, Status::Failed(Error::Card(1 << 21 | 4 << 9)));
}

#[test]
fn a_transfer_that_ends_early_is_no_success() {
    let mut card = Card::new(Kind::High, Fault::EarlyEnd);
    let (mut sd, mut now, _) = start(&mut card);
    let mut buf = [0; 2 * BLOCK];
    sd.read(0, buf.len(), now).unwrap();
    let status = run(&mut sd, &mut now, &mut buf);
    assert_eq!(status, Status::Failed(Error::Controller));
}

#[test]
fn a_card_that_does_not_stop_is_given_up() {
    let mut card = Card::new(Kind::High, Fault::NoStop);
    let (mut sd, mut now, _) = start(&mut card);
    let mut buf = [0; 2 * BLOCK];
    sd.read(0, buf.len(), now).unwrap();
    let status = run(&mut sd, &mut now, &mut buf);
    assert_eq!(status, Status::Failed(Error::Checksum));
    assert_eq!(sd.poll(now, &mut buf), Status::Off);
}

#[test]
fn a_transfer_without_an_end_is_given_up() {
    let mut card = Card::new(Kind::High, Fault::NoEnd);
    let (mut sd, mut now, _) = start(&mut card);
    let mut buf = [0; BLOCK];
    sd.read(0, buf.len(), now).unwrap();
    let status = run(&mut sd, &mut now, &mut buf);
    assert_eq!(status, Status::Failed(Error::Timeout));
}

#[test]
fn a_card_that_is_pulled_out_is_noticed_and_can_come_back() {
    let mut card = Card::new(Kind::High, Fault::PulledOut);
    let (mut sd, mut now, _) = start(&mut card);
    let mut buf = [0; 4 * BLOCK];
    sd.read(0, buf.len(), now).unwrap();
    assert_eq!(
        run(&mut sd, &mut now, &mut buf),
        Status::Failed(Error::NoCard)
    );
    assert_eq!(sd.poll(now, &mut buf), Status::Off);
    sd.start(now);
    assert_eq!(
        run(&mut sd, &mut now, &mut []),
        Status::Failed(Error::NoCard)
    );
    // Back in the slot.
    let mut card = Card::new(Kind::High, Fault::Nothing);
    let (_, _, status) = start(&mut card);
    assert_eq!(status, Status::Ready);
}

#[test]
fn a_buffer_that_is_too_small_is_an_error() {
    let mut card = Card::new(Kind::High, Fault::Nothing);
    let (mut sd, mut now, _) = start(&mut card);
    sd.read(0, 2 * BLOCK, now).unwrap();
    let status = run(&mut sd, &mut now, &mut [0; BLOCK]);
    assert_eq!(status, Status::Failed(Error::Range));
}

fn write(sd: &mut Sd<&mut Card>, now: &mut u64, block: u32, value: u8) -> Status {
    let mut data = [value; BLOCK];
    data[0] = !value;
    sd.write(block, *now).unwrap();
    run(sd, now, &mut data)
}

/// Whether the block has what `write` wrote there.
fn has(sd: &mut Sd<&mut Card>, now: &mut u64, block: u32, value: u8) -> bool {
    let mut data = [0; BLOCK];
    sd.read(block, BLOCK, *now).unwrap();
    assert_eq!(run(sd, now, &mut data), Status::Ready);
    data[0] == !value && data[1..].iter().all(|b| *b == value)
}

#[test]
fn writes_and_reads_back() {
    for kind in [Kind::Old, Kind::Standard, Kind::High] {
        let mut card = Card::new(kind, Fault::Nothing);
        let (mut sd, mut now, _) = start(&mut card);
        for (block, value) in [(0, 1), (7, 2), (SIZE - 1, 3), (7, 4)] {
            assert_eq!(write(&mut sd, &mut now, block, value), Status::Ready);
            assert!(has(&mut sd, &mut now, block, value), "{kind:?} {block}");
        }
        // The neighbours are as before.
        let mut buf = [0; 2 * BLOCK];
        sd.read(5, buf.len(), now).unwrap();
        run(&mut sd, &mut now, &mut buf);
        check(&buf, 5);
        assert_eq!(sd.repeated, 0);
        // Every write is followed by a question whether the block is stored.
        assert!(card.log.windows(2).all(|w| w[0] != 24 || w[1] == 13));
    }
}

#[test]
fn refuses_to_write_outside_the_card() {
    let mut card = Card::new(Kind::High, Fault::Nothing);
    let (mut sd, now, _) = start(&mut card);
    for block in [SIZE, u32::MAX] {
        assert_eq!(sd.write(block, now), Err(Error::Range));
    }
    sd.write(0, now).unwrap();
    assert_eq!(sd.write(0, now), Err(Error::NotReady));
    let mut card = Card::new(Kind::None, Fault::Nothing);
    let (mut sd, now, _) = start(&mut card);
    assert_eq!(sd.write(0, now), Err(Error::NotReady));
}

#[test]
fn failed_writes_are_repeated() {
    for fault in [Fault::BadWrites(2), Fault::SilentWrites(2)] {
        let mut card = Card::new(Kind::High, fault);
        let (mut sd, mut now, _) = start(&mut card);
        assert_eq!(write(&mut sd, &mut now, 9, 5), Status::Ready, "{fault:?}");
        assert_eq!(sd.repeated, 2);
        assert!(has(&mut sd, &mut now, 9, 5));
    }
}

#[test]
fn a_write_that_never_works_leaves_the_card_usable() {
    const WRITE_PROTECTED: u32 = 1 << 26;
    for (fault, error) in [
        (Fault::BadWrites(3), Error::Checksum),
        (Fault::SilentWrites(3), Error::Timeout),
        (Fault::NoRoom, Error::Timeout),
        (
            Fault::NotStored(WRITE_PROTECTED),
            Error::Card(WRITE_PROTECTED | 4 << 9),
        ),
    ] {
        let mut card = Card::new(Kind::High, fault);
        let (mut sd, mut now, _) = start(&mut card);
        let before = now;
        let status = write(&mut sd, &mut now, 9, 5);
        assert_eq!(status, Status::Failed(error), "{fault:?}");
        assert!(now - before < 5_000_000, "{fault:?} took {}", now - before);
        assert_eq!(sd.poll(now, &mut []), Status::Ready);
        let mut buf = [0; BLOCK];
        sd.read(9, BLOCK, now).unwrap();
        assert_eq!(run(&mut sd, &mut now, &mut buf), Status::Ready);
        check(&buf, 9);
    }
}

#[test]
fn waits_for_a_slow_card_but_not_forever() {
    let mut card = Card::new(Kind::High, Fault::SlowStore(1000));
    let (mut sd, mut now, _) = start(&mut card);
    assert_eq!(write(&mut sd, &mut now, 9, 5), Status::Ready);
    assert_eq!(sd.repeated, 0);
    assert!(has(&mut sd, &mut now, 9, 5));

    let mut card = Card::new(Kind::High, Fault::SlowStore(u32::MAX));
    let (mut sd, mut now, _) = start(&mut card);
    let before = now;
    sd.write(9, now).unwrap();
    // It does not answer CMD12 meanwhile, and stays busy: given up.
    let status = run(&mut sd, &mut now, &mut [5; BLOCK]);
    assert_eq!(status, Status::Failed(Error::Timeout));
    assert_eq!(sd.poll(now, &mut []), Status::Off);
    assert!(now - before < 5_000_000);
}

#[test]
fn a_card_that_is_pulled_out_while_writing_is_noticed() {
    let mut card = Card::new(Kind::High, Fault::PulledOutWriting);
    let (mut sd, mut now, _) = start(&mut card);
    let status = write(&mut sd, &mut now, 9, 5);
    assert_eq!(status, Status::Failed(Error::NoCard));
    assert_eq!(sd.poll(now, &mut []), Status::Off);
}

#[test]
fn a_block_to_write_that_is_too_short_is_an_error() {
    let mut card = Card::new(Kind::High, Fault::Nothing);
    let (mut sd, mut now, _) = start(&mut card);
    sd.write(9, now).unwrap();
    let status = run(&mut sd, &mut now, &mut [0; BLOCK - 1]);
    assert_eq!(status, Status::Failed(Error::Range));
}

#[test]
fn dividers() {
    // Datasheet: bits 15:8 are the low, 7:6 the high part of half the ratio.
    assert_eq!(divider(250_000_000, 25_000_000), (5 << 8, 25_000_000));
    assert_eq!(divider(250_000_000, 400_000), (0x39 << 8 | 1 << 6, 399_361));
    assert_eq!(divider(50_000_000, 25_000_000), (1 << 8, 25_000_000));
    assert_eq!(divider(20_000_000, 25_000_000), (0, 20_000_000));
    for base in [
        50_000_000,
        99_999_999,
        100_000_000,
        200_000_000,
        250_000_000,
    ] {
        for hz in [400_000, 25_000_000] {
            assert!(divider(base, hz).1 <= hz);
        }
    }
}
