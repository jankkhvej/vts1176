//! The host against a simulated bus: devices that answer like real ones,
//! can be plugged in and pulled out, and can be told to misbehave.

use super::*;
use crate::lan95xx::{self, tests::Registers};
use std::boxed::Box;
use std::collections::VecDeque;
use std::vec;
use std::vec::Vec;

mod liar;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum What {
    Hub(u8),
    Keyboard,
    /// With numbered reports, a wheel, and `Dev::plain` for one that has none of that.
    Mouse,
    /// The receiver of a wireless set: a keyboard on interface 1 and a mouse on 2.
    Set,
    Disk,
    Lan9512,
    /// A CDC Ethernet adapter whose first configuration is another one.
    Ecm,
    /// 255 configurations, none of use, every request answered slowly.
    Slow,
}

struct Dev {
    what: What,
    speed: Speed,
    /// Index of the hub it is plugged into (`None`: root) and the port.
    at: Option<(usize, u8)>,
    plugged: bool,
    address: u8,
    new_address: Option<u8>,
    configured: bool,
    boot_protocol: bool,
    /// Of the mouse: the last SET_PROTOCOL.
    mouse_protocol: Option<u8>,
    /// Refuses to give its report descriptor.
    plain: bool,
    /// Reports of the mouse, and its toggle.
    moves: VecDeque<Vec<u8>>,
    mouse_toggle: Pid,
    /// Per port of a hub: powered, enabled, change bits.
    ports: Vec<(bool, bool, u16)>,
    reports: VecDeque<[u8; 8]>,
    toggle: Pid,
    setup: [u8; 8],
    reply: Vec<u8>,
    sent: usize,
    /// Answers nothing.
    dead: bool,
    /// Transfers to it never end.
    silent: bool,
    /// Breaks this many control transactions.
    control_errors: u32,
    /// What it was told to light up, and whether it takes that.
    lights: Vec<u8>,
    refuses_lights: bool,
    /// NAKs this many control packets first.
    naks: u32,
    /// Breaks the next control read off after this many packets, with a NAK.
    nak_after: Option<u32>,
    resets: u32,
    net: Box<NetDev>,
    /// Answers anything.
    liar: Option<liar::Liar>,
}

/// The network side of an adapter.
#[derive(Default)]
struct NetDev {
    regs: Registers,
    /// Bulk transfers waiting for a read, and frames sent, as they came.
    bursts: VecDeque<Vec<u8>>,
    sent: Vec<Vec<u8>>,
    sending: Vec<u8>,
    toggles: [Option<Pid>; 2],
    /// Break the next transfers in and out after this many packets.
    breaks: [VecDeque<usize>; 2],
    stall: bool,
    /// NAKs everything that is sent to it.
    nak_out: bool,
    filter: u8,
    reads: u32,
}

#[derive(Default)]
struct Bus {
    devs: Vec<Dev>,
    root_enabled: bool,
    root_changed: bool,
    result: [Option<Outcome>; CHANNELS],
    data: [Vec<u8>; CHANNELS],
    busy_split: Option<usize>,
    /// Translator buffers left busy: device address and endpoint.
    tt_busy: Vec<(u8, u8)>,
    tt_cleared: Vec<(u8, u8)>,
    transfers: u32,
    moved: [u32; CHANNELS],
    /// The controller takes no transfer.
    refuse: bool,
    /// A channel that was told to stop and never does.
    stuck: Option<usize>,
}

/// Interfaces of the configurations of a CDC Ethernet adapter: the one we
/// have no driver for, then the one of the class.
const OTHER_NET: [u8; 32] = [
    9, 4, 0, 0, 0, 2, 2, 0xff, 0, //
    9, 4, 1, 0, 2, 10, 0, 0, 0, //
    7, 5, 0x82, 2, 64, 0, 0, //
    7, 5, 2, 2, 64, 0, 0,
];
const ECM: [u8; 48] = [
    9, 4, 0, 0, 1, 2, 6, 0, 0, //
    7, 5, 0x81, 3, 16, 0, 32, //
    9, 4, 1, 0, 0, 10, 0, 0, 0, //
    9, 4, 1, 1, 2, 10, 0, 0, 0, //
    7, 5, 0x82, 2, 64, 0, 0, //
    7, 5, 2, 2, 64, 0, 0,
];
const LAN9512: [u8; 30] = [
    9, 4, 0, 0, 3, 0xff, 0, 0xff, 0, //
    7, 5, 0x81, 2, 0, 2, 0, //
    7, 5, 2, 2, 0, 2, 0, //
    7, 5, 0x83, 3, 16, 0, 4,
];

impl Bus {
    fn plug(&mut self, what: What, speed: Speed, at: Option<(usize, u8)>) -> usize {
        let ports = match what {
            What::Hub(n) => vec![(false, false, 0); n.into()],
            _ => Vec::new(),
        };
        self.devs.push(Dev {
            what,
            speed,
            at,
            plugged: false,
            address: 0,
            new_address: None,
            configured: false,
            boot_protocol: false,
            mouse_protocol: None,
            plain: false,
            moves: VecDeque::new(),
            mouse_toggle: Pid::Data0,
            ports,
            reports: VecDeque::new(),
            toggle: Pid::Data0,
            setup: [0; 8],
            reply: Vec::new(),
            sent: 0,
            dead: false,
            silent: false,
            control_errors: 0,
            lights: Vec::new(),
            refuses_lights: false,
            naks: 0,
            nak_after: None,
            resets: 0,
            net: Box::default(),
            liar: None,
        });
        let i = self.devs.len() - 1;
        self.set_plugged(i, true);
        i
    }

    fn set_plugged(&mut self, i: usize, plugged: bool) {
        self.devs[i].plugged = plugged;
        self.reset_device(i);
        self.devs[i].address = 0xff; // needs a port reset first
        match self.devs[i].at {
            None => {
                self.root_changed = true;
                self.root_enabled = false;
            }
            Some((hub, port)) => {
                let p = &mut self.devs[hub].ports[usize::from(port) - 1];
                p.1 = false;
                p.2 |= port::C_CONNECTION;
            }
        }
    }

    fn release(&mut self, ch: usize) {
        if self.busy_split == Some(ch) {
            self.busy_split = None;
        }
    }

    fn reset_device(&mut self, i: usize) {
        let d = &mut self.devs[i];
        d.address = 0;
        d.new_address = None;
        d.configured = false;
        d.boot_protocol = false;
        d.mouse_protocol = None;
        d.mouse_toggle = Pid::Data0;
        d.toggle = Pid::Data0;
        d.resets += 1;
        let cable = d.net.regs.cable;
        d.net.regs = Registers::default();
        d.net.regs.cable = cable;
        d.net.toggles = [None; 2];
        d.ports.fill((false, false, 0));
        if let Some(l) = &mut d.liar {
            l.addresses = vec![0];
        }
    }

    fn child(&self, hub: Option<(usize, u8)>) -> Option<usize> {
        self.devs.iter().position(|d| d.plugged && d.at == hub)
    }

    /// Whether every port on the way to a device is enabled.
    fn reachable(&self, i: usize) -> bool {
        let d = &self.devs[i];
        d.plugged
            && match d.at {
                None => self.root_enabled,
                Some((hub, port)) => {
                    self.devs[hub].ports[usize::from(port) - 1].1 && self.reachable(hub)
                }
            }
    }

    /// The translator a transfer to this device must name.
    fn tt(&self, i: usize) -> Option<Tt> {
        let d = &self.devs[i];
        if d.speed == Speed::High {
            return None;
        }
        let (hub, port) = d.at?;
        if self.devs[hub].speed == Speed::High {
            let hub = self.devs[hub].address;
            Some(Tt { hub, port })
        } else {
            self.tt(hub)
        }
    }

    fn control_reply(&mut self, i: usize) -> Option<Vec<u8>> {
        let d = &self.devs[i];
        let [kind, what, v0, v1, i0, i1, ..] = d.setup;
        let speed = d.speed;
        let max0 = if speed == Speed::Low { 8 } else { 64 };
        Some(match (kind, what) {
            (0x80, 6) if v1 == 1 => {
                let mut r = vec![18, 1, 0, 2, 0, 0, 0, max0];
                r.extend(match d.what {
                    What::Lan9512 => [0x24, 0x04, 0x00, 0xec, 0, 2, 0, 0, 0, 1],
                    What::Ecm => [0x25, 0x05, 0xa2, 0xa4, 0, 0, 0, 0, 0, 2],
                    What::Slow => [0x25, 0x05, 1, 1, 0, 0, 0, 0, 0, 255],
                    _ => [0x24, 0x04, 0x12, 0x95, 0, 1, 0, 0, 0, 1],
                });
                r
            }
            (0x80, 6) if v1 == 2 => {
                let body: &[u8] = match d.what {
                    What::Hub(_) => &[
                        9, 4, 0, 0, 1, 9, 0, 0, 0, // interface: hub
                        7, 5, 0x81, 3, 1, 0, 12,
                    ],
                    What::Keyboard => &[
                        9, 4, 0, 0, 1, 3, 0, 0, 0, // interface: other HID
                        7, 5, 0x82, 3, 8, 0, 10, // its endpoint
                        9, 4, 1, 0, 1, 3, 1, 1, 0, // interface: boot keyboard
                        9, 0x21, 0x11, 1, 0, 1, 0x22, 63, 0, // HID descriptor
                        7, 5, 0x81, 3, 8, 0, 10,
                    ],
                    What::Mouse => &[
                        9, 4, 0, 0, 1, 3, 1, 2, 0, // interface: boot mouse
                        9, 0x21, 0x11, 1, 0, 1, 0x22, 82, 0, // HID descriptor
                        7, 5, 0x82, 3, 8, 0, 10,
                    ],
                    What::Set => &[
                        9, 4, 1, 0, 1, 3, 1, 1, 0, // boot keyboard
                        9, 0x21, 0x11, 1, 0, 1, 0x22, 63, 0, //
                        7, 5, 0x81, 3, 8, 0, 10, //
                        9, 4, 2, 0, 1, 3, 1, 2, 0, // boot mouse
                        9, 0x21, 0x11, 1, 0, 1, 0x22, 82, 0, //
                        7, 5, 0x82, 3, 8, 0, 10,
                    ],
                    What::Disk | What::Slow => &[9, 4, 0, 0, 0, 8, 6, 80, 0],
                    What::Lan9512 => &LAN9512,
                    What::Ecm if v0 == 0 => &OTHER_NET,
                    What::Ecm => &ECM,
                };
                let mut r = vec![9, 2, 9 + body.len() as u8, 0, 1, v0 + 1, 0, 0x80, 50];
                r.extend(body);
                r
            }
            (0, 5) => {
                self.devs[i].new_address = Some(v0);
                vec![]
            }
            (0, 9) => {
                assert_eq!(v0, if d.what == What::Ecm { 2 } else { 1 });
                let what = d.what;
                self.devs[i].configured = true;
                if what == What::Lan9512 {
                    self.devs[i].net.toggles = [Some(Pid::Data0); 2];
                }
                vec![]
            }
            (0x81, 6) => {
                assert_eq!((v0, v1, i0), (0, 0x22, d.mouse_interface()));
                if d.plain {
                    return None;
                }
                crate::hid::mouse::tests::NUMBERED.to_vec()
            }
            (0x21, 0x0b) if d.what == What::Mouse || (d.what == What::Set && i0 == 2) => {
                assert_eq!(i0, d.mouse_interface());
                self.devs[i].mouse_protocol = Some(v0);
                vec![]
            }
            (0x21, 0x0b) => {
                assert_eq!((v0, i0), (0, 1), "boot protocol, interface 1");
                self.devs[i].boot_protocol = true;
                vec![]
            }
            (0xc0, 0xa1) => {
                let r = u16::from_le_bytes([i0, i1]);
                self.devs[i].net.regs.read(r).to_le_bytes().to_vec()
            }
            // The register is written once its data is here.
            (0x40, 0xa0) => vec![],
            (1, 11) => {
                assert_eq!((v0, i0, d.what), (1, 1, What::Ecm));
                self.devs[i].net.toggles = [Some(Pid::Data0); 2];
                vec![]
            }
            (0x21, 0x43) => {
                assert_eq!(i0, 0, "the control interface");
                self.devs[i].net.filter = v0;
                vec![]
            }
            // SET_IDLE is refused.
            (0x21, 0x0a) => return None,
            (0x21, 9) => {
                assert_eq!((v0, v1, i0, d.setup[6]), (0, 2, 1, 1), "output report");
                if d.refuses_lights {
                    return None;
                }
                vec![]
            }
            (0x23, 8) => {
                assert_eq!(speed, Speed::High, "only these have a translator");
                assert_eq!(i0, 1, "the one translator");
                assert_eq!(v1 & 0x78, 0, "control, reserved bits 0");
                let buffer = (v0 >> 4 | (v1 & 7) << 4, v0 & 15);
                self.tt_busy.retain(|&b| b != buffer);
                self.tt_cleared.push(buffer);
                vec![]
            }
            (0xa0, 6) => vec![9, 0x29, d.ports.len() as u8, 0, 0, 1, 0, 0, 0xff],
            (0xa3, 0) => {
                let (powered, enabled, change) = d.ports[usize::from(i0) - 1];
                let child = self.child(Some((i, i0))).filter(|_| powered);
                let mut status = 0;
                if let Some(c) = child {
                    status |= port::CONNECTED;
                    status |= match self.devs[c].speed {
                        Speed::Low => port::LOW_SPEED,
                        Speed::High => port::HIGH_SPEED,
                        Speed::Full => 0,
                    };
                }
                if enabled {
                    status |= port::ENABLED;
                }
                let [s0, s1] = status.to_le_bytes();
                let [c0, c1] = change.to_le_bytes();
                vec![s0, s1, c0, c1]
            }
            (0x23, 3) if v0 == 8 => {
                let has_child = self.child(Some((i, i0))).is_some();
                let p = &mut self.devs[i].ports[usize::from(i0) - 1];
                p.0 = true;
                if has_child {
                    p.2 |= port::C_CONNECTION;
                }
                vec![]
            }
            (0x23, 3) if v0 == 4 => {
                if let Some(c) = self.child(Some((i, i0))) {
                    self.reset_device(c);
                    let p = &mut self.devs[i].ports[usize::from(i0) - 1];
                    p.1 = true;
                    p.2 |= port::C_RESET;
                }
                vec![]
            }
            (0x23, 1) if v0 == 1 => {
                self.devs[i].ports[usize::from(i0) - 1].1 = false;
                vec![]
            }
            (0x23, 1) => {
                self.devs[i].ports[usize::from(i0) - 1].2 &= !(1 << (v0 - 16));
                vec![]
            }
            other => panic!("unexpected request {other:x?}"),
        })
    }

    fn transfer(
        &mut self,
        ep: &Endpoint,
        dir: Dir,
        pid: Pid,
        out: &[u8],
        in_len: usize,
    ) -> (Outcome, Vec<u8>) {
        let answering: Vec<usize> = (0..self.devs.len())
            .filter(|&i| {
                let d = &self.devs[i];
                d.address == ep.address && d.liar.is_none() && self.reachable(i)
            })
            .collect();
        let [i] = answering[..] else {
            assert!(
                answering.is_empty(),
                "two devices at address {}",
                ep.address
            );
            // The board's hub answers STALL for a device that is gone.
            let gone = match ep.tt {
                Some(_) => Outcome::Stall,
                None => Outcome::Error,
            };
            return (gone, vec![]);
        };
        if self.devs[i].dead {
            if ep.tt.is_some() {
                self.tt_busy.push((ep.address, ep.number));
            }
            return (Outcome::Error, vec![]);
        }
        assert_eq!(ep.speed, self.devs[i].speed);
        assert_eq!(ep.tt, self.tt(i));
        let max = usize::from(ep.max_packet);
        if ep.tt.is_some() {
            assert!(out.len() <= max && in_len <= max, "one packet per split");
        }
        let done = |len: usize| Outcome::Done {
            len,
            next: pid.after(crate::dwc2::packets(len, ep.max_packet)),
        };
        if ep.kind == Kind::Bulk {
            let (moved, outcome, data) = self.devs[i].bulk(ep, dir, pid, out, in_len);
            self.moved[if dir == Dir::In {
                net::RX_CHANNEL
            } else {
                net::TX_CHANNEL
            }] = moved;
            return (outcome, data);
        }
        if ep.kind == Kind::Interrupt {
            let d = &mut self.devs[i];
            if ep.number == 2 {
                assert!(d.configured && d.mouse_protocol == Some(u8::from(!d.plain)));
                let Some(r) = d.moves.pop_front() else {
                    return (Outcome::Nak, vec![]);
                };
                assert_eq!(pid, d.mouse_toggle);
                d.mouse_toggle = pid.after(1);
                return (done(r.len()), r);
            }
            assert!(d.configured && d.boot_protocol && ep.number == 1);
            let Some(r) = d.reports.pop_front() else {
                return (Outcome::Nak, vec![]);
            };
            assert_eq!(pid, d.toggle);
            d.toggle = pid.after(1);
            return (done(8), r.to_vec());
        }
        self.moved[CONTROL_CHANNEL] = 0;
        if self.devs[i].control_errors > 0 {
            self.devs[i].control_errors -= 1;
            if ep.tt.is_some() {
                self.tt_busy.push((ep.address, ep.number));
            }
            return (Outcome::Error, vec![]);
        }
        if pid != Pid::Setup && self.devs[i].naks > 0 {
            self.devs[i].naks -= 1;
            return (Outcome::Nak, vec![]);
        }
        if pid == Pid::Setup {
            self.devs[i].setup = out.try_into().unwrap();
            self.devs[i].sent = 0;
            if self.devs[i].what == What::Slow {
                self.devs[i].naks = 600;
            }
            return match self.control_reply(i) {
                Some(mut r) => {
                    r.truncate(usize::from(self.devs[i].setup[6]));
                    self.devs[i].reply = r;
                    (done(8), vec![])
                }
                None => {
                    self.devs[i].reply = vec![0xee]; // stall what follows
                    self.devs[i].setup[6] = 0xee;
                    (done(8), vec![])
                }
            };
        }
        let d = &mut self.devs[i];
        if d.setup[6] == 0xee {
            return (Outcome::Stall, vec![]);
        }
        let sends = d.setup[0] & 0x80 == 0;
        if sends && d.setup[6] == 4 && dir == Dir::Out {
            let r = u16::from_le_bytes([d.setup[4], d.setup[5]]);
            d.net
                .regs
                .write(r, u32::from_le_bytes(out.try_into().unwrap()));
            return (done(4), vec![]);
        }
        if sends && d.setup[6] > 0 && dir == Dir::Out {
            assert_eq!((pid, out.len()), (Pid::Data1, 1));
            d.lights.push(out[0]);
            return (done(1), vec![]);
        }
        let has_data = d.setup[6] > 0 && !sends;
        if dir == Dir::In && has_data {
            if let Some(packets) = d.nak_after.take() {
                d.sent += packets as usize * max;
                self.moved[CONTROL_CHANNEL] = packets;
                return (Outcome::Nak, vec![]);
            }
            let rest = &d.reply[d.sent..];
            let part = rest[..rest.len().min(in_len)].to_vec();
            d.sent += part.len();
            return (done(part.len()), part);
        }
        // Status stage: against the data, always DATA1.
        assert_eq!(pid, Pid::Data1);
        assert_eq!(dir, if has_data { Dir::Out } else { Dir::In });
        if let Some(a) = d.new_address.take() {
            d.address = a;
        }
        (done(0), vec![])
    }
}

impl Dev {
    fn mouse_interface(&self) -> u8 {
        if self.what == What::Set { 2 } else { 0 }
    }

    /// A bulk transfer: packets that got through, how it ended, and data.
    fn bulk(
        &mut self,
        ep: &Endpoint,
        dir: Dir,
        pid: Pid,
        out: &[u8],
        in_len: usize,
    ) -> (u32, Outcome, Vec<u8>) {
        let n = &mut *self.net;
        let max = usize::from(ep.max_packet);
        let (side, number) = match (dir, self.what) {
            (Dir::In, What::Ecm) => (0, 2),
            (Dir::In, _) => (0, 1),
            (Dir::Out, _) => (1, 2),
        };
        assert_eq!(ep.number, number);
        assert_eq!(Some(pid), n.toggles[side], "data toggle, {dir:?}");
        if n.stall {
            return (0, Outcome::Stall, vec![]);
        }
        if n.nak_out && dir == Dir::Out {
            return (0, Outcome::Nak, vec![]);
        }
        let mut data = match dir {
            Dir::Out => out.to_vec(),
            Dir::In => {
                n.reads += 1;
                match n.bursts.pop_front() {
                    None if self.what == What::Ecm => return (0, Outcome::Nak, vec![]),
                    b => b.unwrap_or_default(),
                }
            }
        };
        if dir == Dir::In && data.len() >= in_len {
            // More, or at least an empty packet, comes with the next read.
            n.bursts.push_front(data.split_off(in_len));
        }
        let all = match dir {
            Dir::Out => crate::dwc2::packets(data.len(), ep.max_packet),
            Dir::In => crate::dwc2::packets_received(data.len(), in_len, ep.max_packet),
        };
        let moved = n.breaks[side]
            .pop_front()
            .map_or(all, |b| all.min(b as u32));
        n.toggles[side] = Some(pid.after(moved));
        let broken = moved < all;
        if broken {
            let rest = data.split_off(moved as usize * max);
            if dir == Dir::In {
                n.bursts.push_front(rest);
            }
        }
        let len = data.len();
        if dir == Dir::Out && moved > 0 {
            n.sending.append(&mut data);
            let end = match self.what {
                What::Ecm => len % max != 0 || len == 0,
                _ => {
                    let size = u32::from_le_bytes(n.sending[4..8].try_into().unwrap()) as usize;
                    assert!(n.sending.len() <= size + 8);
                    n.sending.len() == size + 8
                }
            };
            if end {
                n.sent.push(core::mem::take(&mut n.sending));
            }
        }
        let outcome = if broken {
            Outcome::Error
        } else {
            Outcome::Done {
                len,
                next: pid.after(moved),
            }
        };
        (moved, outcome, data)
    }
}

impl Controller for Bus {
    fn root_port(&mut self) -> RootPort {
        let child = self.child(None);
        RootPort {
            connected: child.is_some(),
            enabled: self.root_enabled,
            speed: child.map_or(Speed::Full, |c| self.devs[c].speed),
            changed: core::mem::take(&mut self.root_changed),
        }
    }

    fn root_reset(&mut self, on: bool) {
        if let Some(c) = self.child(None)
            && !on
        {
            self.reset_device(c);
            self.root_enabled = true;
        }
    }

    fn start(
        &mut self,
        ch: usize,
        ep: &Endpoint,
        dir: Dir,
        pid: Pid,
        out: &[u8],
        in_len: usize,
    ) -> bool {
        if self.refuse || self.stuck == Some(ch) {
            return false;
        }
        assert!(self.result[ch].is_none(), "channel {ch} is busy");
        assert!(out.len() <= net::capacity(ch) && in_len <= net::capacity(ch));
        assert!(ep.kind != Kind::Bulk || in_len.is_multiple_of(usize::from(ep.max_packet)));
        self.transfers += 1;
        if ep.tt.is_some() {
            assert_eq!(self.busy_split, None, "two splits at a time");
            self.busy_split = Some(ch);
        }
        let silent = |d: &Dev| d.silent && d.address == ep.address;
        if self.devs.iter().any(silent) {
            if ep.tt.is_some() {
                self.tt_busy.push((ep.address, ep.number));
            }
            return true;
        }
        // Where nobody else answers.
        let taken = |d: &Dev| d.liar.is_none() && d.address == ep.address && d.plugged;
        if !self.devs.iter().any(taken)
            && let Some(i) = (0..self.devs.len()).find(|&i| {
                let liar = self.devs[i].liar.as_ref();
                liar.is_some_and(|l| l.addresses.contains(&ep.address)) && self.reachable(i)
            })
            && let Some(liar) = &mut self.devs[i].liar
        {
            (self.moved[ch], self.result[ch], self.data[ch]) =
                liar.answer(ep, dir, pid, out, in_len);
            return true;
        }
        let (outcome, data) = self.transfer(ep, dir, pid, out, in_len);
        self.result[ch] = Some(outcome);
        self.data[ch] = data;
        true
    }

    fn poll(&mut self, ch: usize) -> Option<Outcome> {
        let result = self.result[ch].take();
        if result.is_some() {
            self.release(ch);
        }
        result
    }

    fn packets_moved(&self, ch: usize) -> u32 {
        self.moved[ch]
    }

    fn data(&self, ch: usize) -> &[u8] {
        &self.data[ch]
    }

    fn stuck(&self, ch: usize) -> bool {
        self.stuck == Some(ch)
    }

    fn cancel(&mut self, ch: usize) {
        self.result[ch] = None;
        self.release(ch);
    }
}

struct World {
    host: Host,
    bus: Bus,
    now: u64,
    events: Vec<Event>,
    keys: Vec<(u8, bool)>,
    mouse: Vec<MouseEvent>,
    /// Polls in a row that were due and did nothing.
    idle_polls: u32,
}

impl World {
    fn new() -> Self {
        World {
            host: Host::new(),
            bus: Bus::default(),
            now: 1_000_000,
            events: Vec::new(),
            keys: Vec::new(),
            mouse: Vec::new(),
            idle_polls: 0,
        }
    }

    fn run_ms(&mut self, ms: u64) {
        for _ in 0..ms * 4 {
            self.poll();
        }
    }

    fn poll(&mut self) {
        self.poll_host();
        self.events
            .extend(core::iter::from_fn(|| self.host.event()));
        self.keys
            .extend(core::iter::from_fn(|| self.host.key()).map(|k| (k.usage, k.pressed)));
        self.mouse.extend(core::iter::from_fn(|| self.host.mouse()));
    }

    /// Poll after 250 µs, and check `next_deadline`: the kernel sleeps until then.
    fn poll_host(&mut self) {
        self.now += 250;
        let due = self.host.next_deadline().is_some_and(|t| t <= self.now);
        // Changes at the root port and transfers that end wake the kernel up.
        let asleep = !due
            && self.bus.result.iter().all(Option::is_none)
            && !self.bus.root_changed
            && self.host.root.child.is_some();
        let idle = matches!(self.host.job, Job::Idle);
        let before = (self.bus.transfers, self.host.events.len);
        self.host.poll(self.now, &mut self.bus);
        // The link is looked at whenever there is time.
        let link = idle
            && matches!(
                self.host.job,
                Job::Request(Step::ChipRead | Step::ChipWritten)
            );
        let after = (self.bus.transfers, self.host.events.len);
        if asleep && !link {
            assert_eq!(after, before, "something was late");
        }
        // And it must not stay awake for nothing.
        self.idle_polls = if due && after == before {
            self.idle_polls + 1
        } else {
            0
        };
        assert!(self.idle_polls < 4, "due, but nothing is done");
    }

    fn attached(&self) -> Vec<(At, Role)> {
        self.events
            .iter()
            .filter_map(|e| match e {
                Event::Attached { at, role, .. } => Some((*at, *role)),
                _ => None,
            })
            .collect()
    }

    fn failures(&self) -> usize {
        self.events
            .iter()
            .filter(|e| matches!(e, Event::Failed { .. }))
            .count()
    }
}

fn a(bus: &mut Bus, dev: usize) {
    bus.devs[dev].reports.push_back([0, 0, 4, 0, 0, 0, 0, 0]);
    bus.devs[dev].reports.push_back([0; 8]);
}

/// The board: the LAN9512's high-speed hub with its Ethernet function on
/// port 1 and a low-speed keyboard on port 3.
fn board() -> (World, usize, usize) {
    let mut w = World::new();
    let hub = w.bus.plug(What::Hub(3), Speed::High, None);
    w.bus.plug(What::Disk, Speed::High, Some((hub, 1)));
    let kbd = w.bus.plug(What::Keyboard, Speed::Low, Some((hub, 3)));
    w.run_ms(1500);
    (w, hub, kbd)
}

#[test]
fn keyboard_on_the_root_port() {
    let mut w = World::new();
    let k = w.bus.plug(What::Keyboard, Speed::Full, None);
    w.run_ms(400);
    assert_eq!(w.attached(), [(At::Root, Role::Keyboard)]);
    assert_eq!(w.host.keyboards(), 1);
    a(&mut w.bus, k);
    a(&mut w.bus, k);
    w.run_ms(100);
    assert_eq!(w.keys, [(4, true), (4, false), (4, true), (4, false)]);
    assert_eq!(w.failures(), 0);
}

#[test]
fn keyboard_behind_a_high_speed_hub() {
    let (mut w, _, k) = board();
    assert_eq!(
        w.attached(),
        [
            (At::Root, Role::Hub { ports: 3 }),
            (At::Hub(1, 1), Role::Unused),
            (At::Hub(1, 3), Role::Keyboard),
        ]
    );
    a(&mut w.bus, k);
    w.run_ms(50);
    assert_eq!(w.keys, [(4, true), (4, false)]);
    assert_eq!(w.failures(), 0);
}

#[test]
fn keyboard_behind_a_full_speed_hub_behind_the_board_hub() {
    let (mut w, hub, _) = board();
    let inner = w.bus.plug(What::Hub(4), Speed::Full, Some((hub, 2)));
    let k = w.bus.plug(What::Keyboard, Speed::Low, Some((inner, 4)));
    w.run_ms(1500);
    assert_eq!(w.host.keyboards(), 2);
    a(&mut w.bus, k);
    w.run_ms(50);
    assert_eq!(w.keys.len(), 2);
    // Pulling the hub takes the keyboard along.
    w.bus.set_plugged(inner, false);
    w.run_ms(300);
    assert_eq!(w.host.keyboards(), 1);
    assert_eq!(w.failures(), 0);
}

/// The keyboard gets the lower address, which another device had before.
#[test]
fn pulling_a_hub_that_came_before_its_keyboard() {
    // Whichever of the two is missed first.
    for ms in 0..110 {
        let (mut w, hub, k) = board();
        let disk = 1;
        let inner = w.bus.plug(What::Hub(4), Speed::High, Some((hub, 2)));
        w.run_ms(1000);
        w.bus.set_plugged(disk, false);
        w.run_ms(300);
        w.bus.plug(What::Keyboard, Speed::Low, Some((inner, 1)));
        w.run_ms(1000 + ms);
        let [.., (At::Hub(address, 1), Role::Keyboard)] = w.attached()[..] else {
            panic!("{:?}", w.attached());
        };
        let on_it = |d: &Option<Device>| d.is_some_and(|d| d.at == At::Hub(address, 1));
        let keyboard = w.host.devices.iter().position(on_it).unwrap();
        assert!(keyboard < usize::from(address) - 1);
        w.bus.set_plugged(inner, false);
        w.run_ms(1000);
        assert_eq!(w.host.keyboards(), 1, "pulled after {ms} ms");
        // Others can still be plugged in, and the first one works.
        w.bus.set_plugged(disk, true);
        w.run_ms(1000);
        assert_eq!(w.host.devices.iter().flatten().count(), 3);
        a(&mut w.bus, k);
        w.run_ms(50);
        assert_eq!(w.keys, [(4, true), (4, false)]);
        assert_eq!(w.failures(), 0, "pulled out, not failed");
    }
}

#[test]
fn unplugging_releases_held_keys_and_replugging_works() {
    let (mut w, _, k) = board();
    w.bus.devs[k].reports.push_back([2, 0, 4, 0, 0, 0, 0, 0]);
    w.run_ms(50);
    assert_eq!(w.keys, [(0xe1, true), (4, true)]);
    w.keys.clear();
    w.bus.set_plugged(k, false);
    w.run_ms(400);
    assert_eq!(w.keys, [(4, false), (0xe1, false)]);
    assert_eq!(w.host.keyboards(), 0);
    assert_eq!(w.failures(), 0, "pulled out, not failed");
    w.keys.clear();
    w.bus.set_plugged(k, true);
    w.run_ms(1000);
    assert_eq!(w.host.keyboards(), 1);
    a(&mut w.bus, k);
    w.run_ms(50);
    assert_eq!(w.keys, [(4, true), (4, false)]);
}

#[test]
fn quick_replug_between_two_looks_is_noticed() {
    let (mut w, _, k) = board();
    w.bus.set_plugged(k, false);
    w.bus.set_plugged(k, true);
    w.run_ms(1000);
    assert_eq!(w.host.keyboards(), 1);
    assert_eq!(w.attached().len(), 4);
}

#[test]
fn unplugging_the_root_device_forgets_everything() {
    let (mut w, hub, _) = board();
    w.bus.set_plugged(hub, false);
    w.run_ms(50);
    assert_eq!(w.host.keyboards(), 0);
    assert!(w.host.devices.iter().all(Option::is_none));
    w.bus.set_plugged(hub, true);
    w.run_ms(1500);
    assert_eq!(w.host.keyboards(), 1);
}

#[test]
fn pulling_the_root_device_during_enumeration() {
    // At any moment of the first second.
    for ms in (0..1000).step_by(7) {
        let mut w = World::new();
        let hub = w.bus.plug(What::Hub(3), Speed::High, None);
        w.bus.plug(What::Keyboard, Speed::Low, Some((hub, 3)));
        w.run_ms(ms);
        w.bus.set_plugged(hub, false);
        w.run_ms(30);
        w.bus.set_plugged(hub, true);
        w.run_ms(1500);
        assert_eq!(w.host.keyboards(), 1, "pulled after {ms} ms");
    }
}

#[test]
fn dead_device_backs_off_and_is_given_up_until_replugged() {
    let (mut w, hub, k) = board();
    let bad = w.bus.plug(What::Keyboard, Speed::Full, Some((hub, 2)));
    w.bus.devs[bad].dead = true;
    let start = w.now;
    w.run_ms(60_000);
    let given_up: Vec<bool> = w
        .events
        .iter()
        .filter_map(|e| match e {
            Event::Failed { given_up, .. } => Some(*given_up),
            _ => None,
        })
        .collect();
    assert_eq!(given_up, [false, false, false, false, true]);
    assert!(w.now - start > 21_000_000);
    // The other keyboard never noticed.
    a(&mut w.bus, k);
    w.run_ms(50);
    assert_eq!(w.keys, [(4, true), (4, false)]);
    // Unplugged, mended, plugged in again.
    w.bus.set_plugged(bad, false);
    w.run_ms(300);
    w.bus.devs[bad].dead = false;
    w.bus.set_plugged(bad, true);
    w.run_ms(1000);
    assert_eq!(w.host.keyboards(), 2);
}

#[test]
fn keyboard_that_stops_answering_is_reset() {
    let (mut w, _, k) = board();
    let resets = w.bus.devs[k].resets;
    w.bus.devs[k].dead = true;
    w.run_ms(150);
    assert_eq!(w.failures(), 1);
    w.bus.devs[k].dead = false;
    w.run_ms(1000);
    assert_eq!(w.host.keyboards(), 1);
    assert_eq!(w.bus.devs[k].resets, resets + 1);
}

#[test]
fn a_nak_in_the_middle_of_a_control_read_starts_it_again() {
    // Without one, too, to know how many resets there always are.
    for packets in [None, Some(0), Some(1), Some(2)] {
        let mut w = World::new();
        let k = w.bus.plug(What::Keyboard, Speed::Low, None);
        w.bus.devs[k].nak_after = packets;
        w.run_ms(2000);
        assert_eq!(w.bus.devs[k].nak_after, None);
        assert_eq!(w.host.keyboards(), 1);
        assert_eq!((w.failures(), w.bus.devs[k].resets), (0, 2));
    }
}

#[test]
fn naks_only_slow_a_control_transfer_down() {
    let mut w = World::new();
    let hub = w.bus.plug(What::Hub(3), Speed::High, None);
    let k = w.bus.plug(What::Keyboard, Speed::Low, Some((hub, 3)));
    w.bus.devs[k].naks = 100;
    w.run_ms(2000);
    assert_eq!(w.host.keyboards(), 1);
    assert_eq!(w.failures(), 0);
    w.bus.devs[k].naks = u32::MAX;
    w.bus.set_plugged(k, false);
    w.bus.set_plugged(k, true);
    w.run_ms(1500);
    assert!(w.events.iter().any(|e| matches!(
        e,
        Event::Failed {
            why: Failure::Timeout,
            ..
        }
    )));
}

#[test]
fn a_hub_too_many_in_a_row_is_refused() {
    let mut w = World::new();
    let mut at = None;
    for _ in 0..=MAX_DEPTH + 1 {
        at = Some((w.bus.plug(What::Hub(1), Speed::High, at), 1));
    }
    w.run_ms(5000);
    assert_eq!(w.attached().len(), MAX_DEPTH + 1);
    let last = w.events.iter().rev().find_map(|e| match e {
        Event::Failed { at, why, .. } => Some((*at, *why)),
        _ => None,
    });
    let place = At::Hub(MAX_DEPTH as u8 + 1, 1);
    assert_eq!(last, Some((place, Failure::NoRoom)));
}

#[test]
fn too_many_devices_are_refused_not_fatal() {
    let (mut w, hub, k) = board();
    let inner = w.bus.plug(What::Hub(7), Speed::High, Some((hub, 2)));
    for port in 1..=7 {
        w.bus.plug(What::Keyboard, Speed::Low, Some((inner, port)));
    }
    w.run_ms(60_000);
    assert_eq!(w.host.keyboards(), MAX_INPUTS);
    assert!(w.failures() > 0);
    a(&mut w.bus, k);
    w.run_ms(100);
    assert_eq!(w.keys, [(4, true), (4, false)]);
}

#[test]
fn one_call_does_little() {
    let (mut w, _, _) = board();
    for _ in 0..4000 {
        let before = w.bus.transfers;
        w.now += 16_000;
        w.host.poll(w.now, &mut w.bus);
        assert!(w.bus.transfers - before <= 4 + MAX_INPUTS as u32);
    }
}

#[test]
fn full_key_queue_keeps_the_keyboard_waiting() {
    let (mut w, _, k) = board();
    for _ in 0..200 {
        a(&mut w.bus, k);
    }
    // Nobody takes the keys.
    for _ in 0..8000 {
        w.now += 250;
        w.host.poll(w.now, &mut w.bus);
    }
    assert!(w.host.waiting_keys() + REPORT_EVENTS + RELEASE_EVENTS > KEY_QUEUE);
    assert!(!w.bus.devs[k].reports.is_empty());
    // And no time is given at which there would be something to do.
    assert!(w.host.next_deadline().is_none_or(|t| t > w.now));
    w.run_ms(5000);
    assert_eq!(w.keys.len(), 400);
    assert_eq!(w.host.dropped_keys(), 0);
}

/// Three keyboards that change as many keys as they can, and are pulled out.
#[test]
fn no_flood_of_reports_loses_a_release() {
    for len in 1..60 {
        let mut w = World::new();
        let hub = w.bus.plug(What::Hub(3), Speed::High, None);
        let all: Vec<_> = (1..=3)
            .map(|port| w.bus.plug(What::Keyboard, Speed::Full, Some((hub, port))))
            .collect();
        w.run_ms(1500);
        assert_eq!(w.host.keyboards(), all.len());
        for i in 0..len {
            let (m, b) = [(0xff, 4), (0, 10)][i % 2];
            for &k in &all {
                let report = [m, 0, b, b + 1, b + 2, b + 3, b + 4, b + 5];
                w.bus.devs[k].reports.push_back(report);
            }
        }
        // As the main loop does: some of the keys in each frame.
        let mut down = 0i32;
        for frame in 0..400 {
            for _ in 0..64 {
                w.now += 250;
                w.host.poll(w.now, &mut w.bus);
            }
            if frame == len / 2 + 5 {
                for &k in &all {
                    w.bus.set_plugged(k, false);
                }
            }
            for _ in 0..16 {
                let Some(e) = w.host.key() else { break };
                down += if e.pressed { 1 } else { -1 };
            }
        }
        assert_eq!((w.host.keyboards(), w.host.waiting_keys()), (0, 0));
        assert_eq!((down, w.host.dropped_keys()), (0, 0), "{len} reports");
    }
}

#[test]
fn caps_lock_light_follows_and_comes_back_after_a_replug() {
    let (mut w, _, k) = board();
    assert_eq!(w.bus.devs[k].lights, [0], "told once when plugged in");
    w.host.set_lights(crate::hid::CAPS_LOCK_LIGHT);
    w.run_ms(50);
    assert_eq!(w.bus.devs[k].lights, [0, 2]);
    w.run_ms(500);
    assert_eq!(w.bus.devs[k].lights, [0, 2], "only on a change");
    w.bus.set_plugged(k, false);
    w.run_ms(400);
    w.bus.set_plugged(k, true);
    w.run_ms(1000);
    assert_eq!(w.bus.devs[k].lights, [0, 2, 2]);
    w.host.set_lights(0);
    w.run_ms(50);
    assert_eq!(w.bus.devs[k].lights, [0, 2, 2, 0]);
    a(&mut w.bus, k);
    w.run_ms(50);
    assert_eq!(w.keys, [(4, true), (4, false)]);
    assert_eq!(w.failures(), 0);
}

#[test]
fn every_keyboard_shows_the_lights() {
    let (mut w, hub, k) = board();
    let other = w.bus.plug(What::Keyboard, Speed::Full, Some((hub, 2)));
    w.host.set_lights(2);
    w.run_ms(1000);
    assert_eq!(w.bus.devs[k].lights.last(), Some(&2));
    assert_eq!(w.bus.devs[other].lights, [2]);
}

#[test]
fn keyboard_that_refuses_lights_still_types() {
    let mut w = World::new();
    let k = w.bus.plug(What::Keyboard, Speed::Full, None);
    w.bus.devs[k].refuses_lights = true;
    w.run_ms(400);
    w.host.set_lights(2);
    w.run_ms(200);
    a(&mut w.bus, k);
    w.run_ms(50);
    assert_eq!(w.keys, [(4, true), (4, false)]);
    assert_eq!(w.failures(), 0);
    let asked = |e: &&Event| matches!(e, Event::Lights { .. });
    assert_eq!(w.events.iter().filter(asked).count(), 1, "asked once");
}

/// A hub that stops answering while it resets a port is asked twice: how it went, and to switch
/// the port off. Both wait until the time for a request is over.
#[test]
fn keyboards_get_a_turn_between_requests_without_an_answer() {
    let (mut w, hub, k) = board();
    let inner = w.bus.plug(What::Hub(4), Speed::Full, Some((hub, 2)));
    w.bus.plug(What::Disk, Speed::Full, Some((inner, 4)));
    while !matches!(w.host.job, Job::Request(Step::ResetStatus))
        || w.host.at != At::Hub(w.bus.devs[inner].address, 4)
    {
        w.poll();
    }
    w.bus.devs[inner].silent = true;
    let mut since = w.now;
    for _ in 0..3000 * 4 {
        let reports = &mut w.bus.devs[k].reports;
        if reports.is_empty() {
            reports.push_back([0; 8]);
            since = w.now;
        }
        w.poll();
        assert!(w.now - since < CONTROL_TIMEOUT_US + 50 * MS);
    }
}

#[test]
fn a_request_to_a_high_speed_hub_holds_up_no_keyboard() {
    let (mut w, hub, k) = board();
    // It is not split, and with no answer it is on its way for a second.
    w.bus.devs[hub].silent = true;
    while !w.host.control.as_ref().is_some_and(|c| c.running) {
        w.poll();
    }
    a(&mut w.bus, k);
    w.run_ms(50);
    assert_eq!(w.keys, [(4, true), (4, false)]);
}

#[test]
fn translator_buffer_is_cleared_once_an_endpoint_is_given_up() {
    // Answers nothing, or its transfers never end.
    for silent in [false, true] {
        let (mut w, _, k) = board();
        let address = w.bus.devs[k].address;
        w.bus.devs[k].silent = silent;
        w.bus.devs[k].dead = !silent;
        while w.failures() == 0 {
            w.poll();
        }
        w.bus.devs[k].silent = false;
        w.bus.devs[k].dead = false;
        assert_eq!(w.bus.tt_cleared, []);
        w.run_ms(20);
        assert_eq!(w.bus.tt_cleared, [(address, 1)], "silent: {silent}");
        assert_eq!(w.bus.tt_busy, []);
        w.run_ms(1500);
        a(&mut w.bus, k);
        w.run_ms(50);
        assert_eq!(w.keys, [(4, true), (4, false)]);
        assert_eq!(w.bus.tt_cleared.len(), 1);
    }
}

#[test]
fn translator_buffer_of_a_failed_control_transfer_is_cleared() {
    let (mut w, hub, _) = board();
    let bad = w.bus.plug(What::Keyboard, Speed::Low, Some((hub, 2)));
    w.bus.devs[bad].dead = true;
    w.run_ms(60_000);
    assert_eq!(w.failures(), 5);
    assert_eq!(w.bus.tt_cleared, [(0, 0); 5]);
    assert_eq!(w.bus.tt_busy, []);
}

#[test]
fn quick_replug_of_a_failing_keyboard_clears_before_the_new_one() {
    let (mut w, _, k) = board();
    w.bus.devs[k].dead = true;
    w.run_ms(12); // some failed polls, not enough to give up
    assert!(!w.bus.tt_busy.is_empty());
    w.bus.set_plugged(k, false);
    w.bus.devs[k].dead = false;
    w.bus.set_plugged(k, true);
    w.run_ms(150);
    assert_eq!(w.host.keyboards(), 0);
    assert_eq!(w.bus.tt_busy, []);
    w.run_ms(1000);
    assert_eq!(w.host.keyboards(), 1);
    assert_eq!(w.bus.tt_cleared.len(), 1);
}

#[test]
fn pulling_a_hub_is_no_failure_whenever_it_happens() {
    for ms in 0..220 {
        let (mut w, hub, _) = board();
        let inner = w.bus.plug(What::Hub(4), Speed::Full, Some((hub, 2)));
        w.bus.plug(What::Keyboard, Speed::Low, Some((inner, 4)));
        w.run_ms(1500 + ms);
        assert_eq!(w.host.keyboards(), 2);
        w.bus.set_plugged(inner, false);
        w.run_ms(400);
        assert_eq!(w.host.keyboards(), 1);
        assert_eq!(w.failures(), 0, "pulled after {ms} ms");
        assert_eq!(w.bus.tt_busy, []);
    }
}

const MAC: [u8; 6] = [2, 0, 0, 0, 0, 1];

/// The board with our address set, so its Ethernet function gets used.
fn board_with_net() -> (World, usize, usize) {
    let mut w = World::new();
    w.host.set_mac(MAC);
    let hub = w.bus.plug(What::Hub(3), Speed::High, None);
    let net = w.bus.plug(What::Lan9512, Speed::High, Some((hub, 1)));
    let kbd = w.bus.plug(What::Keyboard, Speed::Low, Some((hub, 3)));
    w.run_ms(1500);
    (w, net, kbd)
}

/// QEMU's network adapter on the root port.
fn ecm() -> (World, usize) {
    let mut w = World::new();
    w.host.set_mac(MAC);
    let net = w.bus.plug(What::Ecm, Speed::Full, None);
    w.run_ms(500);
    (w, net)
}

fn links(w: &World) -> Vec<Option<(u16, bool)>> {
    let link = |e: &Event| match e {
        Event::Link(l) => Some(l.map(|l| (l.mbit, l.full_duplex))),
        _ => None,
    };
    w.events.iter().filter_map(link).collect()
}

/// Poll for `ms`, taking all frames.
fn receive(w: &mut World, ms: u64) -> Vec<Vec<u8>> {
    let mut frames = vec![];
    for _ in 0..ms {
        w.run_ms(1);
        while let Some(f) = w.host.receive(&w.bus) {
            frames.push(f.to_vec());
        }
    }
    frames
}

/// A frame for us.
fn frame(len: usize) -> Vec<u8> {
    let rest = (6..=255).cycle();
    MAC.into_iter().chain(rest).take(len).collect()
}

/// A bulk transfer of a LAN9512 with these frames.
fn burst(frames: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![];
    for f in frames {
        b.resize(b.len().next_multiple_of(4), 0);
        b.extend(lan95xx::tests::received(f, 0));
    }
    b
}

#[test]
fn lan9512_comes_up_next_to_a_keyboard() {
    let (mut w, net, k) = board_with_net();
    assert!(w.attached().contains(&(At::Hub(1, 1), Role::Network)));
    assert!(w.events.contains(&Event::Chip { id: 0xec00_0002 }));
    assert_eq!(links(&w), [Some((100, true))]);
    let regs = &w.bus.devs[net].net.regs;
    assert_eq!(regs.address, [2, 0x100]);
    assert_eq!(regs.mac_cr, 1 << 20 | 1 << 13 | 1 << 3 | 1 << 2);
    a(&mut w.bus, k);
    w.run_ms(50);
    assert_eq!(w.keys, [(4, true), (4, false)]);
    assert_eq!(w.failures(), 0);
    // A quiet network is asked at most every 2 ms.
    let before = w.bus.devs[net].net.reads;
    w.run_ms(1000);
    let reads = w.bus.devs[net].net.reads - before;
    assert!((300..=500).contains(&reads), "{reads} reads a second");
}

#[test]
fn without_our_address_the_adapter_is_left_alone() {
    let mut w = World::new();
    w.bus.plug(What::Lan9512, Speed::High, None);
    w.run_ms(500);
    assert_eq!(w.attached(), [(At::Root, Role::Unused)]);
    assert!(!w.host.send(w.now, &frame(60), &mut w.bus));
}

#[test]
fn frames_arrive_in_order_and_wait_until_taken() {
    let (mut w, net, _) = board_with_net();
    let sent: Vec<_> = [60, 61, 1514, 502, 14, 502].map(frame).into();
    let n = &mut w.bus.devs[net].net;
    // The last one fills a packet, so an empty packet ends it.
    assert_eq!(burst(&sent[5..]).len(), 512);
    n.bursts
        .extend([burst(&sent[..3]), burst(&sent[3..5]), burst(&sent[5..])]);
    // Nobody takes them: nothing more is read.
    w.run_ms(100);
    assert_eq!(w.bus.devs[net].net.bursts.len(), 2);
    assert_eq!(receive(&mut w, 20), sent);
    w.bus.devs[net].net.bursts.push_back(burst(&sent[..1]));
    assert_eq!(receive(&mut w, 20), sent[..1]);
    let stats = w.host.net_stats();
    assert_eq!((stats.received, stats.received_bytes), (7, 2713));
    assert_eq!((stats.bad, stats.errors), (0, 0));
}

#[test]
fn a_full_burst_is_followed_by_an_empty_packet() {
    let (mut w, net, _) = board_with_net();
    // Five frames of 1,524 bytes with their headers, one that fills up.
    let mut frames = vec![frame(1514); 5];
    let rest = lan95xx::BURST - burst(&frames).len() - 10;
    frames.push(frame(rest));
    let b = burst(&frames);
    assert_eq!(b.len(), lan95xx::BURST);
    let n = &mut w.bus.devs[net].net;
    n.bursts.extend([b, burst(&[frame(99)])]);
    frames.push(frame(99));
    assert_eq!(receive(&mut w, 20), frames);
}

#[test]
fn a_broken_read_loses_its_frames_and_no_others() {
    let (mut w, net, _) = board_with_net();
    for packets in 0..=4 {
        let n = &mut w.bus.devs[net].net;
        let lost = vec![frame(1000), frame(1000)];
        n.bursts.extend([burst(&lost), burst(&[frame(77)])]);
        n.breaks[0].push_back(packets);
        let got = receive(&mut w, 50);
        if packets == 0 || packets == 4 {
            // Nothing had moved yet, or all of it.
            assert_eq!(got.len(), 3);
        } else {
            assert!(got == [frame(77)], "after {packets} packets");
        }
    }
    assert_eq!(w.failures(), 0);
    assert_eq!(w.host.net_stats().bad, 3);
}

/// Both kinds of adapter, ready.
fn adapters() -> [(World, usize); 2] {
    let (w, net, _) = board_with_net();
    [ecm(), (w, net)]
}

#[test]
fn multicast_groups_reach_the_adapter() {
    let all = [0x33, 0x33, 0, 0, 0, 1];
    let groups = lan95xx::groups(&[all]);
    let (mut w, net, _) = board_with_net();
    w.host.set_groups(groups);
    // Soon, not only with the next look at the link.
    w.run_ms(100);
    assert_eq!(w.bus.devs[net].net.regs.groups, groups);

    // The other adapter lets everything through, so the host sorts it out.
    let (mut w, net) = ecm();
    let to = |address: [u8; 6]| {
        let mut f = frame(64);
        f[..6].copy_from_slice(&address);
        f
    };
    let (ours, others) = (to(all), to([0x33, 0x33, 0xff, 0, 0, 1]));
    w.bus.devs[net]
        .net
        .bursts
        .extend([ours.clone(), others.clone()]);
    assert_eq!(receive(&mut w, 20), [[0u8; 0]; 0]);
    w.host.set_groups(groups);
    w.bus.devs[net].net.bursts.extend([ours.clone(), others]);
    assert_eq!(receive(&mut w, 20), [ours]);
}

#[test]
fn frames_go_out_one_at_a_time() {
    for (mut w, net) in adapters() {
        let lan = w.bus.devs[net].what == What::Lan9512;
        // With the header, 504 bytes fill a packet of the LAN9512; 512 and
        // 64 fill packets of the other.
        for len in [14, 64, 504, 512, 1514] {
            assert!(w.host.send(w.now, &frame(len), &mut w.bus));
            assert!(!w.host.can_send());
            assert!(!w.host.send(w.now, &frame(60), &mut w.bus), "busy");
            w.run_ms(2);
            assert!(w.host.can_send());
            let mut got = w.bus.devs[net].net.sent.pop().unwrap();
            if lan {
                assert_eq!(got[..8], lan95xx::tx_header(len));
                got.drain(..8);
            }
            assert_eq!(got, frame(len));
            assert!(w.bus.devs[net].net.sent.is_empty());
        }
        for len in [0, 13, 1515] {
            assert!(!w.host.send(w.now, &frame(len), &mut w.bus));
        }
        let stats = w.host.net_stats();
        assert_eq!((stats.sent, stats.sent_bytes), (5, 2608));
    }
}

#[test]
fn an_empty_packet_that_got_lost_is_sent_again() {
    let (mut w, net) = ecm();
    let n = &mut w.bus.devs[net].net;
    // The frame gets through, the empty packet that ends it at the third try.
    n.breaks[1].extend([99, 0, 0]);
    assert!(w.host.send(w.now, &frame(512), &mut w.bus));
    w.run_ms(20);
    assert_eq!(w.bus.devs[net].net.sent, [frame(512)]);
    assert!(w.bus.devs[net].net.sending.is_empty());
    let stats = w.host.net_stats();
    assert_eq!((stats.sent, stats.errors), (1, 2));
    assert!(w.host.can_send());
}

#[test]
fn a_broken_send_goes_on_where_it_stopped() {
    for (mut w, net) in adapters() {
        let lan = w.bus.devs[net].what == What::Lan9512;
        for breaks in [vec![0], vec![1], vec![2], vec![1, 0, 1], vec![0, 0, 1, 0]] {
            let n = &mut w.bus.devs[net].net;
            n.breaks[1].extend(&breaks);
            assert!(w.host.send(w.now, &frame(1400), &mut w.bus));
            w.run_ms(20);
            let got = w.bus.devs[net].net.sent.pop().unwrap();
            assert_eq!(got[if lan { 8 } else { 0 }..], frame(1400), "{breaks:?}");
            assert!(w.bus.devs[net].net.breaks[1].is_empty());
        }
        assert_eq!(w.failures(), 0);
    }
}

#[test]
fn an_adapter_that_stalls_or_dies_is_set_up_again() {
    let (mut w, net, k) = board_with_net();
    for silent in [false, true] {
        let failures = w.failures();
        w.bus.devs[net].net.stall = !silent;
        w.bus.devs[net].silent = silent;
        while w.failures() == failures {
            w.run_ms(1);
        }
        assert_eq!(w.host.link(), None);
        assert!(!w.host.can_send());
        w.bus.devs[net].net.stall = false;
        w.bus.devs[net].silent = false;
        w.run_ms(3000);
        assert!(w.host.can_send());
        w.bus.devs[net].net.bursts.push_back(burst(&[frame(60)]));
        assert_eq!(receive(&mut w, 20), [frame(60)]);
    }
    a(&mut w.bus, k);
    w.run_ms(50);
    assert_eq!(w.keys, [(4, true), (4, false)]);
}

#[test]
fn pulling_the_cable_ends_the_link() {
    let (mut w, net, _) = board_with_net();
    let cable = core::mem::take(&mut w.bus.devs[net].net.regs.cable);
    w.run_ms(600);
    assert!(!w.host.can_send());
    w.bus.devs[net].net.regs.cable = cable;
    w.run_ms(600);
    assert!(w.host.can_send());
    let up = Some((100, true));
    assert_eq!(links(&w), [up, None, up]);
    assert_eq!(w.failures(), 0);
}

#[test]
fn ecm_adapter_with_the_right_configuration() {
    let (mut w, net) = ecm();
    assert_eq!(w.attached(), [(At::Root, Role::Network)]);
    assert_eq!(w.bus.devs[net].net.filter, 0xd);
    assert_eq!(links(&w), [Some((100, true))]);
    let n = &mut w.bus.devs[net].net;
    n.bursts.extend([frame(60), frame(64), vec![], frame(1514)]);
    n.bursts.extend([frame(5), frame(1600)]);
    // The adapter lets through what is for others; we do not.
    let (mut other, mut all) = (frame(60), frame(60));
    other[5] ^= 1;
    all[..6].fill(0xff);
    n.bursts.extend([other, all.clone()]);
    assert_eq!(
        receive(&mut w, 100),
        [frame(60), frame(64), frame(1514), all]
    );
    assert_eq!(w.host.net_stats().bad, 2, "too short and too long");
    // Pulled out while a read waits.
    w.bus.set_plugged(net, false);
    w.run_ms(50);
    assert_eq!(w.host.link(), None);
    w.bus.set_plugged(net, true);
    w.run_ms(500);
    assert!(w.host.can_send());
}

#[test]
fn a_slow_device_does_not_hold_up_the_others() {
    let (mut w, hub, k) = board();
    w.bus.plug(What::Slow, Speed::Full, Some((hub, 2)));
    w.run_ms(1000);
    // Unplugged with a key held, then plugged in again.
    w.bus.devs[k].reports.push_back([0, 0, 4, 0, 0, 0, 0, 0]);
    w.run_ms(50);
    assert_eq!(w.keys, [(4, true)]);
    w.bus.set_plugged(k, false);
    w.run_ms(500);
    w.bus.set_plugged(k, true);
    w.run_ms(7500);
    assert_eq!(w.keys, [(4, true), (4, false)]);
    assert_eq!(w.host.keyboards(), 1);
    // And it is a failure, so that it is left alone after some tries.
    assert!(w.failures() > 0);
    w.run_ms(90_000);
    let failures = w.failures();
    w.run_ms(60_000);
    assert_eq!(w.failures(), failures);
    a(&mut w.bus, k);
    w.run_ms(50);
    assert_eq!(w.keys[2..], [(4, true), (4, false)]);
}

#[test]
fn another_adapter_does_not_take_over() {
    let mut w = World::new();
    w.host.set_mac([0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc]);
    let hub = w.bus.plug(What::Hub(3), Speed::High, None);
    let lan = w.bus.plug(What::Lan9512, Speed::High, Some((hub, 1)));
    let ecm = w.bus.plug(What::Ecm, Speed::High, Some((hub, 2)));
    w.run_ms(3000);
    let n = w.attached().len();
    w.bus.devs[lan].net.stall = true;
    w.run_ms(20);
    w.bus.devs[lan].net.stall = false;
    for _ in 0..4 {
        w.bus.set_plugged(ecm, false);
        w.bus.set_plugged(ecm, true);
        w.run_ms(400);
    }
    w.run_ms(5000);
    let adapters: Vec<_> = w.attached()[n..]
        .iter()
        .filter(|a| a.1 == Role::Network)
        .map(|a| a.0)
        .collect();
    assert_eq!(adapters, [At::Hub(1, 1)]);
    assert!(w.host.has_adapter());
}

/// A report of [`What::Mouse`]: buttons, X and Y in 12 bits each, and the wheel.
fn moved(bus: &mut Bus, dev: usize, buttons: u8, [x, y, wheel]: [i16; 3]) {
    let d = &mut bus.devs[dev];
    d.moves.push_back(if d.plain {
        vec![buttons, x.to_le_bytes()[0], y.to_le_bytes()[0]]
    } else {
        let bits = |n: i16| u32::from(n.cast_unsigned()) & 0xfff;
        let xy = bits(x) | bits(y) << 12;
        let [a, b, c, _] = xy.to_le_bytes();
        vec![2, buttons, a, b, c, wheel.to_le_bytes()[0]]
    });
}

fn event(buttons: u8, [dx, dy, wheel]: [i16; 3]) -> MouseEvent {
    MouseEvent {
        buttons,
        dx,
        dy,
        wheel,
    }
}

#[test]
fn a_mouse_with_a_wheel_next_to_a_keyboard() {
    let (mut w, hub, k) = board();
    let m = w.bus.plug(What::Mouse, Speed::Low, Some((hub, 2)));
    w.run_ms(1000);
    assert_eq!(w.attached().last(), Some(&(At::Hub(1, 2), Role::Mouse)));
    assert_eq!((w.host.keyboards(), w.host.mice()), (1, 1));
    moved(&mut w.bus, m, 0, [300, -2, 0]);
    moved(&mut w.bus, m, 1, [0, 0, -1]);
    a(&mut w.bus, k);
    w.run_ms(100);
    assert_eq!(w.mouse, [event(0, [300, -2, 0]), event(1, [0, 0, -1])]);
    assert_eq!(w.keys, [(4, true), (4, false)]);
    // Something else than the mouse's report says nothing about it.
    w.bus.devs[m].moves.push_back(vec![1, 0, 0]);
    w.run_ms(100);
    assert_eq!(w.mouse.len(), 2);
    // Pulled out with a button held.
    w.bus.set_plugged(m, false);
    w.run_ms(300);
    assert_eq!(w.mouse[2..], [event(0, [0; 3])]);
    assert_eq!((w.host.keyboards(), w.host.mice()), (1, 0));
    assert_eq!(w.failures(), 0);
}

#[test]
fn a_mouse_without_a_report_descriptor_uses_the_boot_protocol() {
    let mut w = World::new();
    let m = w.bus.plug(What::Mouse, Speed::Full, None);
    w.bus.devs[m].plain = true;
    w.run_ms(400);
    assert_eq!(w.attached(), [(At::Root, Role::Mouse)]);
    moved(&mut w.bus, m, 4, [-1, 5, 0]);
    w.run_ms(50);
    assert_eq!(w.mouse, [event(4, [-1, 5, 0])]);
}

#[test]
fn keyboard_and_mouse_in_one() {
    let mut w = World::new();
    let hub = w.bus.plug(What::Hub(3), Speed::High, None);
    let set = w.bus.plug(What::Set, Speed::Full, Some((hub, 1)));
    w.run_ms(1000);
    assert_eq!(
        w.attached().last(),
        Some(&(At::Hub(1, 1), Role::KeyboardAndMouse))
    );
    assert_eq!((w.host.keyboards(), w.host.mice()), (1, 1));
    a(&mut w.bus, set);
    moved(&mut w.bus, set, 1, [1, 1, 1]);
    w.run_ms(100);
    assert_eq!(w.keys, [(4, true), (4, false)]);
    assert_eq!(w.mouse, [event(1, [1, 1, 1])]);
    // Only the keyboard has lights.
    w.host.set_lights(2);
    w.run_ms(50);
    assert_eq!(w.bus.devs[set].lights.last(), Some(&2));

    // The second one still fits, the third has no room for its keyboard.
    for port in [2, 3] {
        w.bus.plug(What::Set, Speed::Full, Some((hub, port)));
        w.run_ms(1000);
    }
    assert_eq!((w.host.keyboards(), w.host.mice()), (2, 2));
}

/// The keyboard is worth more than the mouse, when there is room for one of them.
#[test]
fn the_last_place_is_for_the_keyboard() {
    let mut w = World::new();
    let hub = w.bus.plug(What::Hub(4), Speed::High, None);
    for port in 1..=3 {
        w.bus.plug(What::Keyboard, Speed::Low, Some((hub, port)));
    }
    w.run_ms(2000);
    let set = w.bus.plug(What::Set, Speed::Full, Some((hub, 4)));
    w.run_ms(1000);
    assert_eq!(w.attached().last(), Some(&(At::Hub(1, 4), Role::Keyboard)));
    assert_eq!((w.host.keyboards(), w.host.mice()), (4, 0));
    a(&mut w.bus, set);
    w.run_ms(100);
    assert_eq!(w.keys, [(4, true), (4, false)]);
}

/// Nobody takes the events for a while: movement adds up, clicks stay in their order, and with
/// too many of them the last state is right. No key is lost for it.
#[test]
fn a_mouse_that_nobody_listens_to() {
    let (mut w, hub, k) = board();
    let m = w.bus.plug(What::Mouse, Speed::Low, Some((hub, 2)));
    w.run_ms(1000);
    for _ in 0..50 {
        moved(&mut w.bus, m, 0, [1, -1, 0]);
    }
    for i in 0..41 {
        moved(&mut w.bus, m, (i + 1) % 2, [1, 0, 1]);
    }
    a(&mut w.bus, k);
    for _ in 0..4 * 2000 {
        w.poll_host();
    }
    w.poll();
    assert_eq!(w.keys, [(4, true), (4, false)]);
    assert_eq!(w.mouse.len(), MOUSE_QUEUE);
    assert_eq!(w.mouse[0], event(0, [50, -50, 0]));
    assert_eq!(w.mouse[1], event(1, [1, 0, 1]));
    assert_eq!(w.mouse[2], event(0, [1, 0, 1]));
    assert_eq!(w.mouse.last().unwrap().buttons, 1);
    let all: i16 = w.mouse.iter().map(|e| e.dx).sum();
    assert_eq!(all, 50 + 41);
    let wheel: i16 = w.mouse.iter().map(|e| e.wheel).sum();
    assert_eq!(wheel, 41);
}

/// Keys that nobody takes hold up only the keyboard.
#[test]
fn a_mouse_moves_while_the_key_queue_is_full() {
    let (mut w, hub, k) = board();
    let m = w.bus.plug(What::Mouse, Speed::Low, Some((hub, 2)));
    w.run_ms(1000);
    for _ in 0..200 {
        a(&mut w.bus, k);
    }
    for _ in 0..4 * 2000 {
        w.poll_host();
    }
    assert!(!w.bus.devs[k].reports.is_empty());
    moved(&mut w.bus, m, 0, [3, 4, 0]);
    for _ in 0..4 * 50 {
        w.poll_host();
    }
    assert_eq!(w.host.mouse(), Some(event(0, [3, 4, 0])));
}

/// Two mice are one: a button is down as long as one of them holds it.
#[test]
fn two_mice() {
    let mut w = World::new();
    let hub = w.bus.plug(What::Hub(2), Speed::High, None);
    let mice = [1, 2].map(|port| w.bus.plug(What::Mouse, Speed::Low, Some((hub, port))));
    w.run_ms(1500);
    for (mouse, buttons) in [(0, 1), (1, 2), (0, 0), (1, 0)] {
        moved(&mut w.bus, mice[mouse], buttons, [0; 3]);
        w.run_ms(50);
    }
    let buttons: Vec<_> = w.mouse.iter().map(|e| e.buttons).collect();
    assert_eq!(buttons, [1, 3, 2, 0]);
}

#[test]
fn a_hub_that_does_not_answer_during_a_port_reset_is_no_failure_of_the_port() {
    let (mut w, hub, _) = board();
    let inner = w.bus.plug(What::Hub(4), Speed::Full, Some((hub, 2)));
    w.bus.plug(What::Disk, Speed::Full, Some((inner, 4)));
    while !matches!(w.host.job, Job::Wait(_, Step::AskReset))
        || w.host.at != At::Hub(w.bus.devs[inner].address, 4)
    {
        w.poll();
    }
    let port = At::Hub(w.bus.devs[inner].address, 4);
    w.bus.devs[inner].silent = true;
    while w.failures() == 0 {
        w.poll();
    }
    let failed_port = |e: &Event| matches!(e, Event::Failed { at, .. } if *at == port);
    assert!(!w.events.iter().any(failed_port), "{:?}", w.events.len());
}

/// A channel that does not stop makes the controller refuse every transfer. The
/// kernel must still sleep in between: `poll_host` checks that.
#[test]
fn refused_transfers_are_tried_again_later() {
    let (mut w, net, k) = board_with_net();
    w.bus.devs[net].net.bursts.push_back(burst(&[frame(60)]));
    receive(&mut w, 20);
    w.bus.refuse = true;
    assert!(w.host.send(w.now, &frame(60), &mut w.bus));
    a(&mut w.bus, k);
    w.run_ms(200);
    w.bus.refuse = false;
    w.run_ms(3000);
    assert_eq!(w.keys, [(4, true), (4, false)]);
    // Refused for a while is not stuck.
    assert_eq!(w.failures(), 0);
}

/// The time for a control transfer ends after a broken transaction and before the new start.
#[test]
fn translator_buffer_is_cleared_if_time_ends_before_the_new_try() {
    let (mut w, _, k) = board();
    let address = w.bus.devs[k].address;
    w.bus.devs[k].control_errors = 1;
    w.host.set_lights(2);
    while w.bus.devs[k].control_errors > 0 {
        w.poll();
    }
    w.bus.refuse = true;
    w.run_ms(1010);
    assert_eq!(w.bus.tt_cleared, []);
    w.bus.refuse = false;
    w.run_ms(100);
    assert_eq!(w.bus.tt_cleared, [(address, 0)]);
    assert_eq!(w.bus.tt_busy, []);
    a(&mut w.bus, k);
    w.run_ms(50);
    assert_eq!(w.keys, [(4, true), (4, false)]);
}

fn channel_failures(w: &World) -> usize {
    let stuck = |e: &&Event| {
        matches!(
            e,
            Event::Failed {
                why: Failure::Channel,
                ..
            }
        )
    };
    w.events.iter().filter(stuck).count()
}

#[test]
fn a_keyboard_on_a_channel_that_never_stops_is_reset() {
    let (mut w, _, k) = board();
    let resets = w.bus.devs[k].resets;
    // The first keyboard's.
    w.bus.stuck = Some(1);
    w.run_ms(50);
    assert_eq!(channel_failures(&w), 1);
    // The reset of its port helps.
    w.bus.stuck = None;
    w.run_ms(1000);
    assert_eq!(w.bus.devs[k].resets, resets + 1);
    a(&mut w.bus, k);
    w.run_ms(50);
    assert_eq!(w.keys, [(4, true), (4, false)]);
    // If it does not help, the port is given up, as for any failure.
    w.bus.stuck = Some(1);
    w.run_ms(60_000);
    assert_eq!(w.host.keyboards(), 0);
    assert!(
        w.events
            .iter()
            .any(|e| matches!(e, Event::Failed { given_up: true, .. }))
    );
}

#[test]
fn an_adapter_whose_read_channel_never_stops_is_set_up_again() {
    let (mut w, net, _) = board_with_net();
    w.bus.stuck = Some(net::RX_CHANNEL);
    // A read that is on its way ends first.
    w.run_ms(20);
    assert!(channel_failures(&w) > 0);
    w.bus.stuck = None;
    w.run_ms(3000);
    w.bus.devs[net].net.bursts.push_back(burst(&[frame(60)]));
    assert_eq!(receive(&mut w, 20), [frame(60)]);
}

#[test]
fn an_adapter_that_naks_every_send_is_set_up_again() {
    let (mut w, net, _) = board_with_net();
    w.bus.devs[net].net.nak_out = true;
    assert!(w.host.send(w.now, &frame(60), &mut w.bus));
    let failures = w.failures();
    w.run_ms(2000);
    assert!(w.failures() > failures);
    w.bus.devs[net].net.nak_out = false;
    w.run_ms(3000);
    assert!(w.host.can_send());
}
