//! The LAN9512's Ethernet function: registers, bring-up, link checks and
//! the headers around each frame.
//!
//! Written from Microchip's LAN950x data sheet (DS00001875E), which
//! documents the registers of the Ethernet core that the LAN9512
//! (DS00002304A) has behind its hub; section numbers below are from it.
//! FreeBSD `if_smsc.c` (BSD-2-Clause) was read to compare the order of the
//! bring-up; it differs here where the data sheet allows less.
//!
//! [`Chip`] says which register to read or write next and is told the
//! result, so it needs no USB of its own (`host::net` runs it).
//!
//! What the chip is set to:
//!
//! - It receives frames for its own address, broadcasts and the multicast
//!   groups in its hash table, and drops damaged ones by itself.
//! - It packs as many frames as fit into one bulk transfer of up to
//!   [`BURST`] bytes, and answers with an empty one when it has none.
//! - No pause frames in either direction. What does not fit into its
//!   receive FIFO ([`RX_FIFO`]) is dropped there.

/// USB ids (LAN9512 and LAN9514).
pub const VENDOR: u16 = 0x0424;
/// The product number of the Ethernet part.
pub const PRODUCT: u16 = 0xec00;

/// Vendor requests on the control endpoint (5.3.3): 32 bits each, the
/// register's address is wIndex.
pub const WRITE_REGISTER: [u8; 2] = [0x40, 0xa0];
/// Read a register.
pub const READ_REGISTER: [u8; 2] = [0xc0, 0xa1];

/// Most bytes the chip sends in one bulk transfer. The burst cap (7.3.14)
/// must be more than 4 packets of 512 bytes; with it, a frame is never
/// split between two transfers (5.3.1.1).
pub const BURST: usize = BURST_BLOCKS as usize * 512;
const BURST_BLOCKS: u32 = 16;
const _: () = assert!(BURST.is_multiple_of(512) && BURST / 512 > 4 && BURST / 512 < 256);

/// Bytes of frames that wait in the chip until USB takes them.
pub const RX_FIFO: usize = 20 * 1024;

/// Register addresses (tables 7-3 and 7-4).
#[expect(missing_docs, reason = "the datasheet's names")]
pub mod reg {
    pub const ID_REV: u16 = 0x000;
    pub const INT_STS: u16 = 0x008;
    pub const TX_CFG: u16 = 0x010;
    pub const HW_CFG: u16 = 0x014;
    pub const PMT_CTL: u16 = 0x020;
    pub const LED_GPIO_CFG: u16 = 0x024;
    pub const BURST_CAP: u16 = 0x038;
    pub const MAC_CR: u16 = 0x100;
    pub const ADDRH: u16 = 0x104;
    pub const ADDRL: u16 = 0x108;
    pub const HASHH: u16 = 0x10c;
    pub const HASHL: u16 = 0x110;
    pub const MII_ACCESS: u16 = 0x114;
    pub const MII_DATA: u16 = 0x118;
}

/// TX_CFG: transmitter on.
pub const TX_ON: u32 = 1 << 2;

/// HW_CFG (7.3.5).
#[expect(missing_docs, reason = "the datasheet's names")]
pub mod hw_cfg {
    /// Answer NAK, not an empty packet, when there is nothing to send.
    pub const NAK_WHEN_EMPTY: u32 = 1 << 12;
    /// Bytes between the status word and the frame.
    pub const RX_OFFSET_SHIFT: u32 = 9;
    pub const RX_OFFSET_MASK: u32 = 3 << RX_OFFSET_SHIFT;
    pub const DISCARD_ERRORED: u32 = 1 << 6;
    pub const MULTIPLE_FRAMES: u32 = 1 << 5;
    pub const BURST_CAP_ENABLE: u32 = 1 << 1;
}

/// PMT_CTL (7.3.8).
#[expect(missing_docs, reason = "the datasheet's names")]
pub mod pmt_ctl {
    pub const READY: u32 = 1 << 7;
    pub const PHY_RESET: u32 = 1 << 4;
}

/// LED_GPIO_CFG (7.3.9): the three pins drive the LEDs.
pub const LEDS: u32 = 1 << 24 | 1 << 20 | 1 << 16;

/// MAC_CR (7.4.1).
#[expect(missing_docs, reason = "the datasheet's names")]
pub mod mac_cr {
    pub const NO_RECEIVE_OWN: u32 = 1 << 23;
    pub const FULL_DUPLEX: u32 = 1 << 20;
    /// Its own address, broadcasts, and multicasts by the hash table
    /// (table 5-45).
    pub const HASH_MULTICAST: u32 = 1 << 13;
    pub const TX_ENABLE: u32 = 1 << 3;
    pub const RX_ENABLE: u32 = 1 << 2;
}

/// MII_ACCESS (7.4.6).
#[expect(missing_docs, reason = "the datasheet's names")]
pub mod mii {
    pub const BUSY: u32 = 1 << 0;
    pub const WRITE: u32 = 1 << 1;
    /// The internal PHY's address.
    pub const PHY: u32 = 1 << 11;

    /// The value that starts a read of a PHY register; with [`WRITE`], a write.
    pub const fn access(register: u32) -> u32 {
        PHY | register << 6 | BUSY
    }
}

/// PHY registers (7.5).
#[expect(missing_docs, reason = "the datasheet's names")]
pub mod phy {
    pub const CONTROL: u32 = 0;
    pub const STATUS: u32 = 1;
    pub const ADVERTISE: u32 = 4;
    pub const SPECIAL: u32 = 31;

    pub const CONTROL_RESET: u32 = 1 << 15;
    pub const CONTROL_NEGOTIATE: u32 = 1 << 12 | 1 << 9;
    pub const STATUS_NEGOTIATED: u32 = 1 << 5;
    pub const STATUS_LINK: u32 = 1 << 2;
    /// 10 and 100 Mbit/s, half and full duplex, no pause frames, IEEE 802.3.
    pub const ADVERTISE_ALL: u32 = 0xf << 5 | 1;
}

/// The multicast hash table, low half first: a set bit lets all addresses
/// with that hash through (5.5.4.2, 7.4.4).
pub type Groups = [u32; 2];

/// The bit of an address in [`Groups`]: the upper six bits of the Ethernet
/// checksum over it. The data sheet does not say in which bit order it is
/// taken; FreeBSD `if_smsc.c` (`smsc_hash`) does.
fn hash(address: &[u8; 6]) -> usize {
    let mut crc = u32::MAX;
    for byte in address {
        for i in 0..8 {
            let out = crc >> 31 ^ u32::from(byte >> i & 1);
            crc = (crc << 1) ^ (out * 0x04c1_1db7);
        }
    }
    (crc >> 26) as usize
}

/// The table for these multicast addresses.
#[expect(clippy::indexing_slicing, reason = "a hash has 6 bits")]
pub fn groups(addresses: &[[u8; 6]]) -> Groups {
    let mut table = [0; 2];
    for a in addresses {
        let bit = hash(a);
        table[bit / 32] |= 1 << (bit % 32);
    }
    table
}

/// Whether the table lets this multicast address through.
#[expect(clippy::indexing_slicing, reason = "a hash has 6 bits")]
pub fn passes(table: Groups, address: &[u8; 6]) -> bool {
    let bit = hash(address);
    table[bit / 32] >> (bit % 32) & 1 != 0
}

/// The offset puts the IP header, 14 bytes into the frame, on a 4-byte
/// boundary.
const RX_OFFSET: u32 = 2;

/// Time between looks at a bit that should change.
const LOOK_US: u64 = 10_000;
const LOOKS: u8 = 50;
/// The PHY needs about 256 us after a reset through its own register
/// (5.6.9.2).
const PHY_RESET_US: u64 = 1_000;

/// The network cable's link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    /// Speed in Mbit/s.
    pub mbit: u16,
    /// Both sides can send at the same time.
    pub full_duplex: bool,
}

/// What to do next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Then call [`Chip::was_read`].
    Read(u16),
    /// Then call [`Chip::was_written`].
    Write(u16, u32),
    /// Wait this long, then ask again.
    Wait(u64),
    /// This sequence is complete.
    Done,
    /// A bit did not change in time.
    Failed,
}

#[derive(Clone, Copy)]
enum Op {
    Write(u16, u32),
    /// Read, clear these bits, set those, write back.
    Change(u16, u32, u32),
    Read(u16),
    /// Read until the bits in the mask have this value.
    Until(u16, u32, u32),
    /// The same, but carry on if they never do.
    Expect(u16, u32, u32),
    Wait(u64),
    /// Keep the last value read as the chip's id.
    KeepId,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sequence {
    BringUp,
    /// Read the PHY's status, then, on a new link, its speed.
    Status,
    Speed,
    /// Set the MAC up for the link.
    Enable(Link),
    /// Write a changed hash table.
    Filter,
}

const MII_IDLE: Op = Op::Until(reg::MII_ACCESS, mii::BUSY, 0);

const fn phy_write(register: u32, value: u32) -> [Op; 3] {
    let access = mii::access(register) | mii::WRITE;
    [
        Op::Write(reg::MII_DATA, value),
        Op::Write(reg::MII_ACCESS, access),
        MII_IDLE,
    ]
}

const fn phy_read(register: u32) -> [Op; 3] {
    [
        Op::Write(reg::MII_ACCESS, mii::access(register)),
        MII_IDLE,
        Op::Read(reg::MII_DATA),
    ]
}

/// A port reset, which every enumeration starts with, has reset the whole
/// chip but its USB side (5.13.5), so there is no other reset here. It
/// left the PHY switched off.
fn bring_up(mac: &[u8; 6]) -> [Op; 23] {
    let [a, b, c, d, e, f] = *mac;
    let [p0, p1, p2] = phy_write(phy::CONTROL, phy::CONTROL_RESET);
    let [p3, p4, p5] = phy_write(phy::ADVERTISE, phy::ADVERTISE_ALL);
    let [p6, p7, p8] = phy_write(phy::CONTROL, phy::CONTROL_NEGOTIATE);
    [
        Op::Expect(reg::PMT_CTL, pmt_ctl::READY, pmt_ctl::READY),
        Op::Read(reg::ID_REV),
        Op::KeepId,
        Op::Change(reg::PMT_CTL, 0, pmt_ctl::PHY_RESET),
        Op::Until(reg::PMT_CTL, pmt_ctl::PHY_RESET, 0),
        // Receiver and transmitter stay off until there is a link.
        Op::Write(reg::MAC_CR, 0),
        Op::Write(reg::ADDRL, u32::from_le_bytes([a, b, c, d])),
        Op::Write(reg::ADDRH, u32::from_le_bytes([e, f, 0, 0])),
        Op::Write(reg::BURST_CAP, BURST_BLOCKS),
        Op::Change(
            reg::HW_CFG,
            hw_cfg::NAK_WHEN_EMPTY | hw_cfg::RX_OFFSET_MASK,
            hw_cfg::DISCARD_ERRORED
                | hw_cfg::MULTIPLE_FRAMES
                | hw_cfg::BURST_CAP_ENABLE
                | RX_OFFSET << hw_cfg::RX_OFFSET_SHIFT,
        ),
        Op::Change(reg::LED_GPIO_CFG, 0, LEDS),
        Op::Write(reg::INT_STS, u32::MAX),
        Op::Write(reg::TX_CFG, TX_ON),
        p0,
        p1,
        p2,
        Op::Wait(PHY_RESET_US),
        p3,
        p4,
        p5,
        p6,
        p7,
        p8,
    ]
}

/// The driver's side of the chip.
pub struct Chip {
    mac: [u8; 6],
    sequence: Sequence,
    /// Position in it, and looks taken at the bit waited for.
    at: usize,
    looks: u8,
    read: Option<u32>,
    /// The last register read, kept for the end of the sequence.
    value: u32,
    /// ID_REV.
    pub id: u32,
    /// The link, if there is one.
    pub link: Option<Link>,
    /// The multicast groups wanted. A change is written with the next look
    /// at the link.
    pub groups: Groups,
    /// Those in the chip.
    written: Groups,
}

impl Chip {
    /// Starts with the bring-up.
    pub const fn new(mac: [u8; 6]) -> Self {
        Chip {
            mac,
            sequence: Sequence::BringUp,
            at: 0,
            looks: 0,
            read: None,
            value: 0,
            id: 0,
            link: None,
            groups: [0; 2],
            written: [0; 2],
        }
    }

    /// Start to look at the link. At the end `link` says what was found.
    pub fn check_link(&mut self) {
        self.start(Sequence::Status);
    }

    fn start(&mut self, sequence: Sequence) {
        self.sequence = sequence;
        self.at = 0;
        self.looks = 0;
        self.read = None;
    }

    fn op(&self) -> Option<Op> {
        match self.sequence {
            Sequence::BringUp => bring_up(&self.mac).get(self.at).copied(),
            Sequence::Status => phy_read(phy::STATUS).get(self.at).copied(),
            Sequence::Speed => phy_read(phy::SPECIAL).get(self.at).copied(),
            Sequence::Enable(link) => {
                let duplex = if link.full_duplex {
                    mac_cr::FULL_DUPLEX
                } else {
                    mac_cr::NO_RECEIVE_OWN
                };
                let on = mac_cr::HASH_MULTICAST | mac_cr::TX_ENABLE | mac_cr::RX_ENABLE;
                (self.at == 0).then_some(Op::Write(reg::MAC_CR, duplex | on))
            }
            Sequence::Filter => {
                let [low, high] = self.written;
                [Op::Write(reg::HASHL, low), Op::Write(reg::HASHH, high)]
                    .get(self.at)
                    .copied()
            }
        }
    }

    fn step(&mut self) {
        self.at += 1;
        self.looks = 0;
        self.read = None;
    }

    /// Go on until there is something to do for the caller.
    pub fn advance(&mut self) -> Next {
        loop {
            let Some(op) = self.op() else {
                if self.ended() {
                    return Next::Done;
                }
                continue;
            };
            match (op, self.read) {
                (Op::Write(r, value), _) => return Next::Write(r, value),
                (Op::Change(r, clear, set), Some(v)) => return Next::Write(r, v & !clear | set),
                (Op::Read(_), Some(v)) => {
                    self.value = v;
                    self.step();
                }
                (Op::Until(_, mask, want) | Op::Expect(_, mask, want), Some(v)) => {
                    self.read = None;
                    self.looks += 1;
                    if v & mask == want {
                        self.step();
                    } else if self.looks < LOOKS {
                        return Next::Wait(LOOK_US);
                    } else if matches!(op, Op::Expect(..)) {
                        self.step();
                    } else {
                        return Next::Failed;
                    }
                }
                (Op::Change(r, ..) | Op::Read(r) | Op::Until(r, ..) | Op::Expect(r, ..), None) => {
                    return Next::Read(r);
                }
                (Op::Wait(us), _) => {
                    self.step();
                    return Next::Wait(us);
                }
                (Op::KeepId, _) => {
                    self.id = self.value;
                    self.step();
                }
            }
        }
    }

    /// The register that was asked for has this value.
    pub fn was_read(&mut self, value: u32) {
        self.read = Some(value);
    }

    /// The register was written.
    pub fn was_written(&mut self) {
        self.step();
    }

    /// The chip is up to date with the link: write the hash table if it has
    /// changed. True if there is nothing to write.
    fn filtered(&mut self) -> bool {
        if self.link.is_none() || self.written == self.groups {
            return true;
        }
        self.written = self.groups;
        self.start(Sequence::Filter);
        false
    }

    /// A sequence is through: start the one that follows from it. True if
    /// there is none.
    fn ended(&mut self) -> bool {
        match self.sequence {
            Sequence::BringUp | Sequence::Filter => return true,
            Sequence::Status => {
                // The link bit stays 0 until read once after a loss, so a
                // short one is seen too.
                let up = phy::STATUS_LINK | phy::STATUS_NEGOTIATED;
                if self.value & up != up {
                    self.link = None;
                    return true;
                }
                if self.link.is_some() {
                    return self.filtered();
                }
                self.start(Sequence::Speed);
            }
            Sequence::Speed => match speed(self.value) {
                Some(link) => self.start(Sequence::Enable(link)),
                // Not settled yet: look again next time.
                None => return true,
            },
            Sequence::Enable(link) => {
                self.link = Some(link);
                return self.filtered();
            }
        }
        false
    }
}

/// The speed indication of PHY register 31 (7.5.14).
fn speed(special: u32) -> Option<Link> {
    let (mbit, full_duplex) = match special >> 2 & 7 {
        0b001 => (10, false),
        0b101 => (10, true),
        0b010 => (100, false),
        0b110 => (100, true),
        _ => return None,
    };
    Some(Link { mbit, full_duplex })
}

/// The two command words in front of a frame to send (5.4.2.1): one
/// buffer holds all of it. The chip pads it and adds the checksum.
#[expect(
    clippy::cast_possible_truncation,
    reason = "a frame is shorter than 2 KB"
)]
pub fn tx_header(len: usize) -> [u8; 8] {
    const FIRST_AND_LAST: u32 = 1 << 13 | 1 << 12;
    let len = len as u32 & 0x7ff;
    let [a0, a1, a2, a3] = (FIRST_AND_LAST | len).to_le_bytes();
    let [b0, b1, b2, b3] = len.to_le_bytes();
    [a0, a1, a2, a3, b0, b1, b2, b3]
}

/// The next frame in what a bulk transfer brought, without its checksum;
/// `None` at the end, `Some(None)` for one that is no use. `at` is where to
/// look and moves on.
pub fn next_frame<'a>(burst: &'a [u8], at: &mut usize) -> Option<Option<&'a [u8]>> {
    const FILTER_FAILED: u32 = 1 << 30;
    const ERROR: u32 = 1 << 15;
    const HEADER: usize = 14;
    const CHECKSUM: usize = 4;
    // Each status word is on a 4-byte boundary (5.3.1.1).
    let start = at.next_multiple_of(4);
    let word = burst.get(start..)?.first_chunk()?;
    let status = u32::from_le_bytes(*word);
    let len = (status >> 16 & 0x3fff) as usize;
    let first = start + 4 + RX_OFFSET as usize;
    let Some(frame) = burst.get(first..first + len) else {
        // The lengths no longer make sense; nor will what follows.
        *at = burst.len();
        return Some(None);
    };
    *at = first + len;
    if status & (FILTER_FAILED | ERROR) != 0 || len < HEADER + CHECKSUM {
        return Some(None);
    }
    Some(frame.get(..len - CHECKSUM))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::vec;
    use std::vec::Vec;

    /// The registers of a chip that was just reset, with a PHY behind
    /// them. Also used by the simulated bus.
    pub(crate) struct Registers {
        pub mac_cr: u32,
        pub address: [u32; 2],
        pub groups: Groups,
        pub hw_cfg: u32,
        pub burst_cap: u32,
        pub tx_cfg: u32,
        pmt_ctl: u32,
        leds: u32,
        mii_access: u32,
        mii_data: u32,
        phy_control: u32,
        advertise: u32,
        /// The cable: PHY register 31's speed bits, 0 if unplugged.
        pub cable: u32,
        /// The link went away since the status was last read.
        pub lost: bool,
        /// Reads until READY, the PHY reset and an MII access are through.
        pub slow: u32,
        busy: u32,
    }

    impl Default for Registers {
        fn default() -> Self {
            Registers {
                mac_cr: 1 << 18,
                address: [u32::MAX, 0xffff],
                groups: [0; 2],
                hw_cfg: 1 << 12 | 1 << 9,
                burst_cap: 0,
                tx_cfg: 0,
                pmt_ctl: 2 << 5,
                leds: 0,
                mii_access: 0,
                mii_data: 0,
                // Switched off after a USB reset.
                phy_control: 1 << 11,
                advertise: 0,
                cable: 0b110 << 2,
                lost: false,
                slow: 2,
                busy: 2,
            }
        }
    }

    impl Registers {
        fn busy(&mut self) -> bool {
            let busy = self.busy > 0;
            self.busy = self.busy.saturating_sub(1);
            busy
        }

        pub(crate) fn read(&mut self, r: u16) -> u32 {
            match r {
                reg::ID_REV => 0xec00_0002,
                reg::PMT_CTL => {
                    if !self.busy() {
                        self.pmt_ctl = self.pmt_ctl & !pmt_ctl::PHY_RESET | pmt_ctl::READY;
                    }
                    self.pmt_ctl
                }
                reg::HW_CFG => self.hw_cfg,
                reg::LED_GPIO_CFG => self.leds,
                reg::MII_ACCESS => {
                    if !self.busy() {
                        self.mii_access &= !mii::BUSY;
                    }
                    self.mii_access
                }
                reg::MII_DATA => {
                    assert_eq!(self.mii_access & mii::BUSY, 0);
                    self.mii_data
                }
                r => panic!("read of register {r:#x}"),
            }
        }

        pub(crate) fn write(&mut self, r: u16, v: u32) {
            match r {
                reg::PMT_CTL => {
                    self.pmt_ctl = v;
                    self.busy = self.slow;
                }
                reg::MAC_CR => self.mac_cr = v,
                reg::ADDRL => self.address[0] = v,
                reg::ADDRH => self.address[1] = v,
                reg::HASHL => self.groups[0] = v,
                reg::HASHH => self.groups[1] = v,
                reg::HW_CFG => self.hw_cfg = v,
                reg::BURST_CAP => self.burst_cap = v,
                reg::TX_CFG => self.tx_cfg = v,
                reg::LED_GPIO_CFG => self.leds = v,
                reg::INT_STS => {}
                reg::MII_DATA => {
                    assert_eq!(self.mii_access & mii::BUSY, 0);
                    self.mii_data = v;
                }
                reg::MII_ACCESS => {
                    assert_eq!(self.mii_access & mii::BUSY, 0);
                    assert_eq!(v >> 11, 1, "the internal PHY");
                    self.mii_access = v;
                    self.busy = self.slow;
                    self.phy(v >> 6 & 31, v & mii::WRITE != 0);
                }
                r => panic!("write to register {r:#x}"),
            }
        }

        fn phy(&mut self, register: u32, write: bool) {
            match (register, write) {
                (phy::CONTROL, true) => {
                    assert!(self.mii_data & 1 << 15 == 0 || self.mii_data == 1 << 15);
                    self.phy_control = self.mii_data;
                }
                (phy::ADVERTISE, true) => self.advertise = self.mii_data,
                (phy::STATUS, false) => {
                    let on = self.phy_control == phy::CONTROL_NEGOTIATE && self.advertise == 0x1e1;
                    let up = on && self.cable != 0;
                    self.mii_data = if up { 1 << 5 } else { 0 } | 0x7809;
                    if up && !core::mem::take(&mut self.lost) {
                        self.mii_data |= 1 << 2;
                    }
                }
                (phy::SPECIAL, false) => self.mii_data = self.cable | 1 << 12 | 1 << 6,
                other => panic!("PHY access {other:?}"),
            }
        }
    }

    /// Run a sequence to its end; how long it waited, or `Err` if it
    /// failed.
    fn run(chip: &mut Chip, regs: &mut Registers) -> Result<u64, u64> {
        let mut waited = 0;
        for _ in 0..1000 {
            match chip.advance() {
                Next::Read(r) => chip.was_read(regs.read(r)),
                Next::Write(r, v) => {
                    regs.write(r, v);
                    chip.was_written();
                }
                Next::Wait(us) => waited += us,
                Next::Done => return Ok(waited),
                Next::Failed => return Err(waited),
            }
        }
        panic!("no end");
    }

    const MAC: [u8; 6] = [0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc];

    #[test]
    fn bring_up_sets_the_chip_up() {
        let mut regs = Registers::default();
        let mut chip = Chip::new(MAC);
        assert!(run(&mut chip, &mut regs).unwrap() < 200_000);
        // The example in 7.4.3.
        assert_eq!(regs.address, [0x7856_3412, 0xbc9a]);
        assert_eq!(chip.id, 0xec00_0002);
        assert_eq!(regs.mac_cr, 0, "not promiscuous, and still off");
        assert_eq!(
            regs.hw_cfg,
            1 << 10 | 1 << 6 | 1 << 5 | 1 << 1,
            "offset 2, no NAK when empty"
        );
        assert_eq!(regs.burst_cap, 16);
        assert_eq!(regs.tx_cfg, TX_ON);
        assert_eq!(regs.leds, LEDS);
        assert_eq!(regs.pmt_ctl & 3 << 5, 2 << 5, "suspend mode kept");
        assert_eq!(chip.link, None);
    }

    /// All hosts (IPv6 and IPv4), and two solicited-node groups. The bits were
    /// worked out with zlib's crc32.
    const GROUPS: [([u8; 6], usize); 4] = [
        ([0x33, 0x33, 0, 0, 0, 1], 62),
        ([1, 0, 0x5e, 0, 0, 1], 31),
        ([0x33, 0x33, 0xff, 0, 0, 1], 29),
        ([0x33, 0x33, 0xff, 0x12, 0x34, 0x56], 2),
    ];

    #[test]
    fn hash_table() {
        for (address, bit) in GROUPS {
            assert_eq!(hash(&address), bit);
        }
        let table = groups(&[GROUPS[0].0, GROUPS[1].0]);
        assert_eq!(table, [1 << 31, 1 << 30]);
        assert_eq!(
            GROUPS.map(|(a, _)| passes(table, &a)),
            [true, true, false, false]
        );
    }

    #[test]
    fn groups_are_written_when_they_change() {
        let mut regs = Registers::default();
        let mut chip = Chip::new(MAC);
        run(&mut chip, &mut regs).unwrap();
        chip.groups = [1, 2];
        // Not without a link, but together with it.
        regs.cable = 0;
        chip.check_link();
        run(&mut chip, &mut regs).unwrap();
        assert_eq!(regs.groups, [0, 0]);
        regs.cable = 0b110 << 2;
        chip.check_link();
        run(&mut chip, &mut regs).unwrap();
        assert_eq!(regs.groups, [1, 2]);
        assert!(chip.link.is_some());
        // Once is enough.
        regs.groups = [7, 7];
        chip.check_link();
        run(&mut chip, &mut regs).unwrap();
        assert_eq!(regs.groups, [7, 7]);
        chip.groups = [3, 4];
        chip.check_link();
        run(&mut chip, &mut regs).unwrap();
        assert_eq!(regs.groups, [3, 4]);
    }

    #[test]
    fn link_comes_goes_and_changes() {
        let mut regs = Registers::default();
        let mut chip = Chip::new(MAC);
        run(&mut chip, &mut regs).unwrap();
        let mut look = |regs: &mut Registers| {
            chip.check_link();
            run(&mut chip, regs).unwrap();
            chip.link.map(|l| (l.mbit, l.full_duplex))
        };
        regs.cable = 0;
        assert_eq!(look(&mut regs), None);
        assert_eq!(regs.mac_cr, 0);
        regs.cable = 0b110 << 2;
        assert_eq!(look(&mut regs), Some((100, true)));
        assert_eq!(regs.mac_cr, 1 << 20 | 1 << 13 | 1 << 3 | 1 << 2);
        assert_eq!(look(&mut regs), Some((100, true)));
        // Plugged into something else between two looks.
        (regs.cable, regs.lost) = (0b001 << 2, true);
        assert_eq!(look(&mut regs), None);
        assert_eq!(look(&mut regs), Some((10, false)));
        assert_eq!(regs.mac_cr, 1 << 23 | 1 << 13 | 1 << 3 | 1 << 2);
        for (bits, link) in [(0b101, (10, true)), (0b010, (100, false))] {
            (regs.cable, regs.lost) = (bits << 2, true);
            assert_eq!(look(&mut regs), None);
            assert_eq!(look(&mut regs), Some(link));
        }
    }

    #[test]
    fn a_bit_that_never_changes_ends_the_sequence() {
        // READY never comes: go on. The PHY reset never ends: give up.
        let mut regs = Registers {
            slow: u32::MAX,
            busy: u32::MAX,
            ..Default::default()
        };
        let waited = run(&mut Chip::new(MAC), &mut regs).unwrap_err();
        assert_eq!(waited, 2 * 49 * LOOK_US);
    }

    /// What the chip sends for a frame.
    pub(crate) fn received(frame: &[u8], flags: u32) -> Vec<u8> {
        let len = frame.len() as u32 + 4;
        let mut v = (len << 16 | flags).to_le_bytes().to_vec();
        v.extend([0xaa; 2]);
        v.extend(frame);
        v.extend([0xcc; 4]);
        v
    }

    fn frames(burst: &[u8]) -> Vec<Option<Vec<u8>>> {
        let mut at = 0;
        let mut all = vec![];
        while let Some(f) = next_frame(burst, &mut at) {
            all.push(f.map(<[u8]>::to_vec));
        }
        all
    }

    #[test]
    fn frames_in_a_burst() {
        let (a, b, c) = (vec![1; 61], vec![2; 60], vec![3; 1514]);
        let mut burst = vec![];
        for f in [&a, &b, &c] {
            burst.resize(burst.len().next_multiple_of(4), 0xee);
            burst.extend(received(f, 1 << 5));
        }
        assert_eq!(frames(&burst), [Some(a), Some(b), Some(c)]);
        assert_eq!(frames(&[]), []);
        assert_eq!(frames(&[0, 0, 0]), []);
    }

    #[test]
    fn useless_frames_are_skipped() {
        let good = vec![7; 60];
        let mut burst = received(&[1; 62], 1 << 15 | 1 << 1);
        burst.extend(received(&[1; 62], 1 << 30));
        burst.extend(received(&[1; 6], 0));
        burst.extend(received(&good, 0));
        assert_eq!(frames(&burst), [None, None, None, Some(good)]);
        // Cut off: nothing after it can be trusted.
        let cut = received(&[1; 100], 0);
        assert_eq!(frames(&cut[..60]), [None]);
    }

    #[test]
    fn any_burst_ends() {
        // Length 0 and all bits set, at every size.
        for fill in [0, 0xff, 0x40] {
            for len in 0..200 {
                assert!(frames(&vec![fill; len]).len() <= len / 6 + 1);
            }
        }
    }

    #[test]
    fn header_to_send() {
        assert_eq!(tx_header(60), [60, 0x30, 0, 0, 60, 0, 0, 0]);
        assert_eq!(tx_header(1514), [0xea, 0x35, 0, 0, 0xea, 5, 0, 0]);
    }
}
