//! Network adapters: the board's LAN9512 and, mainly to test in QEMU,
//! which has no LAN9512, adapters of the CDC Ethernet class (ECM 1.2).
//!
//! Frames go through two channels of their own: one frame at a time out,
//! one bulk transfer at a time in, which can bring several frames from a
//! LAN9512. The next read starts only when the frames of the last one were
//! taken, so what nobody has time for stays in the adapter, which drops
//! what it has no room for. An adapter with nothing to say is asked again
//! after [`IDLE_US`], so a quiet network costs few interrupts and a busy
//! one no more than the loop can take.

use super::{Event, Failure, Host, Job, MAX_ERRORS, MS, Role, Step, address, request};
use crate::lan95xx::{self, Chip, Groups, Link};
use crate::{Controller, Dir, Endpoint, Kind, MAX_TRANSFER, Outcome, Pid};

/// The channel for frames that go out.
pub const TX_CHANNEL: usize = super::CHANNELS - 2;
/// The channel for frames that come in.
pub const RX_CHANNEL: usize = super::CHANNELS - 1;

/// An Ethernet frame without its checksum: header and up to 1,500 bytes.
pub const MIN_FRAME: usize = 14;
/// The longest one.
pub const MAX_FRAME: usize = 1514;

/// Room for the longest frame and the LAN9512's 8 bytes in front of it.
const TX_BUFFER: usize = 1536;
const _: () = assert!(TX_BUFFER >= 8 + MAX_FRAME);
/// An ECM transfer is one frame; whole packets at any speed.
const ECM_READ: usize = 2048;

/// Bytes the controller must be able to move at once on a channel.
pub const fn capacity(channel: usize) -> usize {
    match channel {
        TX_CHANNEL => TX_BUFFER,
        RX_CHANNEL => lan95xx::BURST,
        _ => MAX_TRANSFER,
    }
}

/// Between reads while nothing comes in.
const IDLE_US: u64 = 2 * MS;
/// Between looks at the link.
const LINK_US: u64 = 500 * MS;
/// The LAN9512 answers every read at once, if only with nothing.
const READ_TIMEOUT_US: u64 = 100 * MS;
/// A frame waits while the cable is busy.
const SEND_TIMEOUT_US: u64 = 1000 * MS;
const RETRY_US: u64 = MS;

/// SET_ETHERNET_PACKET_FILTER (ECM 1.2, 6.2.4): everything, because the
/// adapter's idea of its own address is not ours. [`Host::receive`] keeps
/// what is for us.
const ECM_FILTER: u16 = 1 << 0 | 1 << 2 | 1 << 3;
const BROADCAST: [u8; 6] = [0xff; 6];

/// Counted since boot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetStats {
    /// Frames that came in for us.
    pub received: u32,
    /// Their bytes.
    pub received_bytes: u32,
    /// Damaged frames, and transfers lost to USB errors.
    pub bad: u32,
    /// Frames that went out.
    pub sent: u32,
    /// Their bytes.
    pub sent_bytes: u32,
    /// USB errors, most of them mended by trying again.
    pub errors: u32,
}

enum Adapter {
    Lan95xx(Chip),
    /// Interface numbers for class requests and for the data, and the
    /// setting of the latter that has endpoints.
    Ecm(Ecm),
}

#[derive(Clone, Copy)]
struct Ecm {
    control: u8,
    data: u8,
    setting: u8,
}

/// One direction.
struct Pipe {
    ep: Endpoint,
    pid: Pid,
    running: bool,
    /// Next start, if not running.
    at: u64,
    deadline: Option<u64>,
    errors: u8,
}

impl Pipe {
    fn new(ep: Endpoint, now: u64) -> Self {
        Pipe {
            ep,
            pid: Pid::Data0,
            running: false,
            at: now,
            deadline: None,
            errors: 0,
        }
    }

    /// How the running transfer ended, or `Err` if trying again is no use;
    /// `None` while it runs.
    fn poll(
        &mut self,
        now: u64,
        channel: usize,
        ctl: &mut impl Controller,
        stats: &mut NetStats,
    ) -> Option<Result<Ended, Failure>> {
        let Some(outcome) = ctl.poll(channel) else {
            if self.deadline.is_none_or(|d| now < d) {
                return None;
            }
            ctl.cancel(channel);
            self.running = false;
            return Some(Err(Failure::Timeout));
        };
        self.running = false;
        self.at = now;
        let failed = match outcome {
            Outcome::Done { len, next } => {
                self.pid = next;
                self.errors = 0;
                return Some(Ok(Ended::Done(len)));
            }
            Outcome::Stall => return Some(Err(Failure::Stall)),
            Outcome::Nak => false,
            Outcome::Error => true,
        };
        // Go on with the packet after the last one that got through.
        let packets = ctl.packets_moved(channel);
        self.pid = self.pid.after(packets);
        self.at = now + RETRY_US;
        if packets > 0 {
            self.errors = 0;
        }
        if failed {
            stats.errors = stats.errors.wrapping_add(1);
            self.errors += 1;
            if self.errors >= MAX_ERRORS {
                return Some(Err(Failure::Error));
            }
        }
        Some(Ok(Ended::Broken(packets as usize)))
    }
}

enum Ended {
    /// Bytes moved.
    Done(usize),
    /// Ended early, after so many packets.
    Broken(usize),
}

pub(super) struct Net {
    pub(super) device: usize,
    adapter: Adapter,
    rx: Pipe,
    /// Bytes of the last read not taken yet, and the place in them.
    held: usize,
    pos: usize,
    /// Part of a transfer got lost: its rest is no use.
    skip: bool,
    tx: Pipe,
    buffer: [u8; TX_BUFFER],
    /// Bytes of the frame being sent, and how many are out.
    len: usize,
    out: usize,
    /// Something is left to send, if only an empty packet.
    sending: bool,
    check_at: u64,
    /// The link as last reported.
    link: Option<Link>,
}

impl Net {
    fn read_len(&self) -> usize {
        match self.adapter {
            Adapter::Lan95xx(_) => lan95xx::BURST,
            Adapter::Ecm(_) => ECM_READ,
        }
    }

    fn start_sending(&mut self, now: u64, ctl: &mut impl Controller) {
        let (ep, pid) = (self.tx.ep, self.tx.pid);
        let rest = self.buffer.get(self.out..self.len).unwrap_or(&[]);
        if ctl.start(TX_CHANNEL, &ep, Dir::Out, pid, rest, 0) {
            self.tx.running = true;
        } else {
            self.tx.at = now + RETRY_US;
        }
    }

    fn poll_send(
        &mut self,
        now: u64,
        ctl: &mut impl Controller,
        stats: &mut NetStats,
    ) -> Result<(), Failure> {
        if self.tx.running {
            let Some(ended) = self.tx.poll(now, TX_CHANNEL, ctl, stats) else {
                return Ok(());
            };
            let max = usize::from(self.tx.ep.max_packet);
            let before = self.out;
            let packets = match ended? {
                Ended::Done(_) => {
                    self.out = self.len;
                    1
                }
                Ended::Broken(packets) => {
                    self.out = (self.out + packets * max).min(self.len);
                    packets
                }
            };
            if packets > 0 {
                self.tx.deadline = Some(now + SEND_TIMEOUT_US);
            }
            if self.out == self.len {
                // ECM: a short packet ends the frame, an empty one if need
                // be. The LAN9512 goes by the length (5.3.1.2).
                let ecm = matches!(self.adapter, Adapter::Ecm(_));
                let empty_is_out = before == self.len && packets > 0;
                self.sending = ecm && self.len.is_multiple_of(max) && !empty_is_out;
            }
            if !self.sending {
                stats.sent = stats.sent.wrapping_add(1);
            }
        }
        if self.sending && !self.tx.running && now >= self.tx.at {
            if self.tx.deadline.is_some_and(|d| now >= d) {
                return Err(Failure::Timeout);
            }
            self.start_sending(now, ctl);
        }
        Ok(())
    }

    fn poll_receive(
        &mut self,
        now: u64,
        ctl: &mut impl Controller,
        stats: &mut NetStats,
    ) -> Result<(), Failure> {
        let len = self.read_len();
        if self.rx.running {
            let Some(ended) = self.rx.poll(now, RX_CHANNEL, ctl, stats) else {
                return Ok(());
            };
            match ended? {
                // The rest of a broken transfer ends with a short packet.
                Ended::Done(n) if self.skip => self.skip = n == len,
                Ended::Done(0) => self.rx.at = now + IDLE_US,
                Ended::Done(n) => (self.held, self.pos) = (n, 0),
                Ended::Broken(0) => self.rx.at = now + IDLE_US,
                Ended::Broken(_) => {
                    self.skip = true;
                    stats.bad = stats.bad.wrapping_add(1);
                }
            }
        }
        if !self.rx.running && self.held == 0 && self.link.is_some() && now >= self.rx.at {
            let (ep, pid) = (self.rx.ep, self.rx.pid);
            if ctl.start(RX_CHANNEL, &ep, Dir::In, pid, &[], len) {
                self.rx.running = true;
                // An ECM adapter lets a read wait for the next frame.
                self.rx.deadline = match self.adapter {
                    Adapter::Lan95xx(_) => Some(now + READ_TIMEOUT_US),
                    Adapter::Ecm(_) => None,
                };
            } else if ctl.stuck(RX_CHANNEL) {
                // A send has a deadline of its own; a read that does not start has none.
                return Err(Failure::Channel);
            } else {
                self.rx.at = now + RETRY_US;
            }
        }
        Ok(())
    }

    /// When polling next makes sense, apart from transfers that end.
    pub(super) fn deadline(&self) -> Option<u64> {
        let rx = if self.rx.running {
            self.rx.deadline
        } else {
            (self.held == 0 && self.link.is_some()).then_some(self.rx.at)
        };
        let tx = if self.tx.running {
            self.tx.deadline
        } else {
            self.sending.then_some(self.tx.at)
        };
        rx.into_iter().chain(tx).min()
    }
}

/// An adapter found in a configuration descriptor.
struct Found {
    /// `None`: a LAN9512.
    ecm: Option<Ecm>,
    /// Endpoint numbers and packet sizes, in and out.
    bulk: [(u8, u16); 2],
}

/// Look for a network adapter in a configuration descriptor.
fn find(config: &[u8], vendor: u16, product: u16) -> Option<Found> {
    use super::descriptor::{ENDPOINT, INTERFACE};
    /// Communications class with the Ethernet model, and its data class.
    const ECM: [u8; 2] = [2, 6];
    const DATA: u8 = 10;

    let lan95xx = (vendor, product) == (lan95xx::VENDOR, lan95xx::PRODUCT);
    let mut control = None;
    let mut data = None;
    let mut bulk = [None; 2];
    for d in super::descriptors(config) {
        match *d {
            [_, INTERFACE, number, setting, _, class, subclass, _, _, ..] => {
                bulk = [None; 2];
                data = (class == DATA).then_some((number, setting));
                if [class, subclass] == ECM {
                    control = Some(number);
                }
            }
            [_, ENDPOINT, address, kind, m0, m1, _, ..] if kind & 3 == 2 => {
                let max = u16::from_le_bytes([m0, m1]) & 0x7ff;
                let [input, output] = &mut bulk;
                let pipe = if address & 0x80 != 0 { input } else { output };
                *pipe = Some((address & 0xf, max));
            }
            _ => {}
        }
        let [Some(i), Some(o)] = bulk else {
            continue;
        };
        if !matches!(i.1, 64 | 512) || i.1 != o.1 {
            continue;
        }
        let bulk = [i, o];
        if lan95xx {
            return Some(Found { ecm: None, bulk });
        }
        if let (Some(control), Some((data, setting))) = (control, data) {
            let ecm = Some(Ecm {
                control,
                data,
                setting,
            });
            return Some(Found { ecm, bulk });
        }
    }
    None
}

impl Host {
    /// Our Ethernet address. Without one, network adapters are not used.
    pub fn set_mac(&mut self, mac: [u8; 6]) {
        self.mac = Some(mac);
    }

    /// The multicast groups to receive ([`lan95xx::groups`]).
    pub fn set_groups(&mut self, groups: Groups) {
        if self.groups == groups {
            return;
        }
        self.groups = groups;
        if let Some(n) = &mut self.net
            && let Adapter::Lan95xx(chip) = &mut n.adapter
        {
            chip.groups = groups;
            // It is written after a look at the link: do that now.
            n.check_at = 0;
        }
    }

    /// Whether a network adapter was found.
    pub fn has_adapter(&self) -> bool {
        self.net.is_some()
    }

    /// The link, if there is an adapter and it has one.
    pub fn link(&self) -> Option<Link> {
        self.net.as_ref().and_then(|n| n.link)
    }

    /// What was counted since boot.
    pub fn net_stats(&self) -> NetStats {
        self.net_stats
    }

    /// The next frame that came in, without its checksum. Take them all:
    /// more are read only then.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a frame has at most `MAX_FRAME` bytes"
    )]
    pub fn receive<'a>(&mut self, ctl: &'a impl Controller) -> Option<&'a [u8]> {
        let n = self.net.as_mut()?;
        let stats = &mut self.net_stats;
        let data = ctl.data(RX_CHANNEL);
        let burst = data.get(..n.held).unwrap_or(data);
        while n.held > 0 {
            let frame = match n.adapter {
                Adapter::Lan95xx(_) => match lan95xx::next_frame(burst, &mut n.pos) {
                    Some(frame) => frame,
                    None => {
                        n.held = 0;
                        break;
                    }
                },
                Adapter::Ecm(_) => {
                    n.held = 0;
                    if let Some(to) = burst.first_chunk::<6>() {
                        let wanted = if to[0] & 1 == 0 {
                            self.mac.as_ref() == Some(to)
                        } else {
                            *to == BROADCAST || lan95xx::passes(self.groups, to)
                        };
                        if !wanted {
                            break;
                        }
                    }
                    Some(burst)
                }
            };
            match frame {
                Some(f) if (MIN_FRAME..=MAX_FRAME).contains(&f.len()) => {
                    stats.received = stats.received.wrapping_add(1);
                    stats.received_bytes = stats.received_bytes.wrapping_add(f.len() as u32);
                    return Some(f);
                }
                _ => stats.bad = stats.bad.wrapping_add(1),
            }
        }
        None
    }

    /// Whether [`Host::send`] would take a frame now.
    pub fn can_send(&self) -> bool {
        self.net
            .as_ref()
            .is_some_and(|n| n.link.is_some() && !n.sending && !self.net_failed(n))
    }

    /// Send a frame, without its checksum. False if there is no link, the
    /// last frame is still on its way, or the length is wrong.
    #[expect(
        clippy::indexing_slicing,
        reason = "the buffer has room for a header and the longest frame"
    )]
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a frame has at most `MAX_FRAME` bytes"
    )]
    pub fn send(&mut self, now: u64, frame: &[u8], ctl: &mut impl Controller) -> bool {
        if !self.can_send() || !(MIN_FRAME..=MAX_FRAME).contains(&frame.len()) {
            return false;
        }
        let Some(n) = &mut self.net else {
            return false;
        };
        let start = match n.adapter {
            Adapter::Lan95xx(_) => {
                let header = lan95xx::tx_header(frame.len());
                n.buffer[..header.len()].copy_from_slice(&header);
                header.len()
            }
            Adapter::Ecm(_) => 0,
        };
        n.len = start + frame.len();
        n.buffer[start..n.len].copy_from_slice(frame);
        n.out = 0;
        n.sending = true;
        n.tx.at = now;
        n.tx.deadline = Some(now + SEND_TIMEOUT_US);
        self.net_stats.sent_bytes = self.net_stats.sent_bytes.wrapping_add(frame.len() as u32);
        n.start_sending(now, ctl);
        true
    }

    fn net_failed(&self, n: &Net) -> bool {
        super::device(&self.devices, n.device).is_none_or(|d| !d.ready || d.failed.is_some())
    }

    pub(super) fn poll_net(&mut self, now: u64, ctl: &mut impl Controller) {
        let Some(n) = &mut self.net else {
            return;
        };
        let Some(Some(device)) = self.devices.get_mut(n.device) else {
            return;
        };
        if !device.ready || device.failed.is_some() {
            return;
        }
        let stats = &mut self.net_stats;
        let done = n
            .poll_receive(now, ctl, stats)
            .and_then(|()| n.poll_send(now, ctl, stats));
        device.failed = done.err();
    }

    /// The device being enumerated is an adapter: true if it gets used.
    /// There is one at a time, and not behind a transaction translator,
    /// which would need its own way of moving frames.
    fn add_net(&mut self, now: u64, found: &Found) -> bool {
        let (Some(mac), None, Some(d)) = (
            self.mac,
            &self.net,
            super::device(&self.devices, self.current),
        ) else {
            return false;
        };
        if d.tt.is_some() || self.net_at.is_some_and(|at| at != d.at) {
            return false;
        }
        let mut chip = Chip::new(mac);
        chip.groups = self.groups;
        let pipe = |(number, max_packet)| {
            let ep = Endpoint {
                address: address(self.current),
                number,
                kind: Kind::Bulk,
                speed: d.speed,
                max_packet,
                tt: None,
            };
            Pipe::new(ep, now)
        };
        self.net = Some(Net {
            device: self.current,
            adapter: match found.ecm {
                None => Adapter::Lan95xx(chip),
                Some(ecm) => Adapter::Ecm(ecm),
            },
            rx: pipe(found.bulk[0]),
            held: 0,
            pos: 0,
            skip: false,
            tx: pipe(found.bulk[1]),
            buffer: [0; TX_BUFFER],
            len: 0,
            out: 0,
            sending: false,
            check_at: now,
            link: None,
        });
        true
    }

    /// The device that is ready now may be the board's LAN9512.
    pub(super) fn remember_adapter(&mut self) {
        if let Some(Net {
            device,
            adapter: Adapter::Lan95xx(_),
            ..
        }) = self.net
            && device == self.current
        {
            self.net_at = super::device(&self.devices, device).map(|d| d.at);
        }
    }

    /// Forget the adapter if its device is gone.
    pub(super) fn drop_net(&mut self, gone: &[bool], ctl: &mut impl Controller) {
        if let Some(n) = self.net.take_if(|n| gone.get(n.device) == Some(&true)) {
            for (pipe, channel) in [(&n.rx, RX_CHANNEL), (&n.tx, TX_CHANNEL)] {
                if pipe.running {
                    ctl.cancel(channel);
                }
            }
        }
    }

    /// The configuration is set: get the adapter going.
    pub(super) fn start_net(&mut self, now: u64) -> Result<Job, Failure> {
        match self.net.as_ref().ok_or(Failure::NoRoom)?.adapter {
            Adapter::Lan95xx(_) => self.run_chip(now),
            Adapter::Ecm(Ecm { data, setting, .. }) => self.send_request(
                now,
                [request::TO_INTERFACE, request::SET_INTERFACE],
                setting.into(),
                data.into(),
                Step::EcmInterface,
            ),
        }
    }

    /// The data interface has its endpoints now.
    pub(super) fn set_ecm_filter(&mut self, now: u64) -> Result<Job, Failure> {
        let Some(Net {
            adapter: Adapter::Ecm(Ecm { control, .. }),
            ..
        }) = self.net
        else {
            return Err(Failure::NoRoom);
        };
        self.send_request(
            now,
            [request::TO_CLASS, request::ECM_SET_FILTER],
            ECM_FILTER,
            control.into(),
            Step::EcmFilter,
        )
    }

    /// An ECM adapter is ready. Its link state would come through an
    /// interrupt endpoint, which is not read: the link counts as up.
    pub(super) fn ecm_ready(&mut self, now: u64) -> Result<Job, Failure> {
        let job = self.ready(now)?;
        self.set_link(Some(Link {
            mbit: 100,
            full_duplex: true,
        }));
        Ok(job)
    }

    fn set_link(&mut self, link: Option<Link>) {
        if let Some(n) = &mut self.net
            && n.link != link
        {
            n.link = link;
            self.events.push(Event::Link(link));
        }
    }

    /// Start a look at the link if it is time.
    pub(super) fn check_link(&mut self, now: u64) -> Option<Job> {
        let n = self.net.as_mut()?;
        let Adapter::Lan95xx(chip) = &mut n.adapter else {
            return None;
        };
        let d = super::device(&self.devices, n.device)?;
        if !d.ready || now < n.check_at {
            return None;
        }
        chip.check_link();
        n.check_at = now + LINK_US;
        (self.at, self.current) = (d.at, n.device);
        // The first step reads or writes a register; it cannot fail.
        self.run_chip(now).ok()
    }

    /// A register was read or written, or a wait is over.
    pub(super) fn chip_step(&mut self, now: u64, step: Step, len: usize) -> Result<Job, Failure> {
        let value = [
            self.buffer[0],
            self.buffer[1],
            self.buffer[2],
            self.buffer[3],
        ];
        let chip = self.chip()?;
        match step {
            Step::ChipRead if len == 4 => chip.was_read(u32::from_le_bytes(value)),
            Step::ChipRead => return Err(Failure::BadDescriptor),
            Step::ChipWritten => chip.was_written(),
            _ => {}
        }
        self.run_chip(now)
    }

    fn chip(&mut self) -> Result<&mut Chip, Failure> {
        match &mut self.net {
            Some(Net {
                adapter: Adapter::Lan95xx(chip),
                ..
            }) => Ok(chip),
            _ => Err(Failure::NoRoom),
        }
    }

    /// Do the chip's next step.
    fn run_chip(&mut self, now: u64) -> Result<Job, Failure> {
        let chip = self.chip()?;
        match chip.advance() {
            lan95xx::Next::Read(r) => {
                self.request(now, lan95xx::READ_REGISTER, 0, r, 4, Step::ChipRead)
            }
            lan95xx::Next::Write(r, value) => {
                let job = self.request(now, lan95xx::WRITE_REGISTER, 0, r, 4, Step::ChipWritten);
                self.buffer[..4].copy_from_slice(&value.to_le_bytes());
                job
            }
            lan95xx::Next::Wait(us) => Ok(Job::Wait(now + us, Step::ChipWaited)),
            lan95xx::Next::Failed => Err(Failure::Timeout),
            lan95xx::Next::Done => {
                let (id, link) = (chip.id, chip.link);
                if self.device()?.ready {
                    self.set_link(link);
                    Ok(Job::Idle)
                } else {
                    self.events.push(Event::Chip { id });
                    self.ready(now)
                }
            }
        }
    }

    /// The role of the device being enumerated, if its configuration (the
    /// first `len` bytes of the buffer) is a network adapter's.
    pub(super) fn net_role(&mut self, now: u64, len: usize) -> Option<Role> {
        let d = super::device(&self.devices, self.current)?;
        let found = find(self.buffer.get(..len)?, d.vendor, d.product)?;
        self.add_net(now, &found).then_some(Role::Network)
    }
}
