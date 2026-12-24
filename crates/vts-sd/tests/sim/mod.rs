//! A simulated controller with a simulated card. Also used by the tests of
//! `vts-files`.

#![allow(dead_code, reason = "each test uses a part of it")]

use std::collections::{HashMap, VecDeque};

use vts_sd::Regs;
use vts_sd::regs::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    None,
    /// Standard capacity, before version 2: no answer to CMD8.
    Old,
    Standard,
    High,
}

/// What goes wrong, and when.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Fault {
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

pub struct Card {
    pub kind: Kind,
    pub fault: Fault,
    /// In blocks, a multiple of 1024.
    pub size: u32,
    /// Blocks that were never written are empty, not full of [`content`].
    pub blank: bool,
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
    pub stored: HashMap<u32, Vec<u32>>,
    /// The blocks stored, in order.
    pub written: Vec<(u32, Vec<u32>)>,
    /// The commands.
    pub log: Vec<u32>,
}

pub(crate) const SIZE: u32 = 4096;
const NOWHERE: u32 = u32::MAX;

pub(crate) fn content(block: u32, word: u32) -> u32 {
    block.wrapping_mul(0x9e37_79b9) ^ word.wrapping_mul(0x0101_0101)
}

impl Card {
    pub fn new(kind: Kind, fault: Fault) -> Self {
        Card {
            kind,
            fault,
            size: SIZE,
            blank: false,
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
            stored: HashMap::new(),
            written: vec![],
            log: vec![],
        }
    }

    /// Out of the slot, at any moment. The controller does not notice.
    pub fn pull_out(&mut self) {
        self.kind = Kind::None;
    }

    /// Into the slot, with these blocks: it waits to be started.
    pub fn put_in(&mut self, kind: Kind, stored: HashMap<u32, Vec<u32>>) {
        self.kind = kind;
        self.stored = stored;
        (self.selected, self.wide, self.app) = (false, false, false);
        (self.power_ups, self.busy, self.errors, self.left) = (0, 0, 0, 0);
        // The controller still sends it, but not to this card.
        self.target = self.target.map(|_| NOWHERE);
    }

    fn flag(&mut self, bits: u32) {
        assert_eq!(self.regs[IRPT_MASK / 4] & bits, bits, "masked flag");
        self.regs[INTERRUPT / 4] |= bits;
    }

    fn next_block(&mut self) {
        let bad = |n| self.reads <= n && self.left == 1;
        match self.fault {
            _ if self.left == 0 => {}
            _ if self.kind == Kind::None => return self.flag(DTO_ERR),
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
            None if self.blank => self.fifo.extend([0; 128]),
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
            // Not selected: put in after the last start.
            13 | 17 | 18 | 24 if !self.selected => true,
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
                // Only the newer layout has room for more than 4096 units.
                self.long(if high || self.size > 4 * 4096 {
                    1 << 126 | u128::from(self.size / 1024 - 1) << 48
                } else {
                    // 2^2 * 2^9 bytes per unit.
                    9 << 80 | u128::from(self.size / 4 - 1) << 62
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
        assert!(self.next + self.left <= self.size);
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
        assert!(block < self.size);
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
        if self.kind == Kind::None || block == NOWHERE {
            return self.flag(DTO_ERR);
        }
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
                self.written.push((block, self.arrived.clone()));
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
