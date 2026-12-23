//! The host against a simulated bus: devices that answer like real ones,
//! can be plugged in and pulled out, and can be told to misbehave.

use super::*;
use std::collections::VecDeque;
use std::vec;
use std::vec::Vec;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum What {
    Hub(u8),
    Keyboard,
    Disk,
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
    /// What it was told to light up, and whether it takes that.
    lights: Vec<u8>,
    refuses_lights: bool,
    /// NAKs this many control packets first.
    naks: u32,
    resets: u32,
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
}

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
            ports,
            reports: VecDeque::new(),
            toggle: Pid::Data0,
            setup: [0; 8],
            reply: Vec::new(),
            sent: 0,
            dead: false,
            silent: false,
            lights: Vec::new(),
            refuses_lights: false,
            naks: 0,
            resets: 0,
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
        d.toggle = Pid::Data0;
        d.resets += 1;
        d.ports.fill((false, false, 0));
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
        let [kind, what, v0, v1, i0, ..] = d.setup;
        let speed = d.speed;
        let max0 = if speed == Speed::Low { 8 } else { 64 };
        Some(match (kind, what) {
            (0x80, 6) if v1 == 1 => {
                let mut r = vec![18, 1, 0, 2, 0, 0, 0, max0];
                r.extend([0x24, 0x04, 0x12, 0x95, 0, 1, 0, 0, 0, 1]);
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
                    What::Disk => &[9, 4, 0, 0, 0, 8, 6, 80, 0],
                };
                let mut r = vec![9, 2, 9 + body.len() as u8, 0, 1, 1, 0, 0x80, 50];
                r.extend(body);
                r
            }
            (0, 5) => {
                self.devs[i].new_address = Some(v0);
                vec![]
            }
            (0, 9) => {
                assert_eq!(v0, 1);
                self.devs[i].configured = true;
                vec![]
            }
            (0x21, 0x0b) => {
                assert_eq!((v0, i0), (0, 1), "boot protocol, interface 1");
                self.devs[i].boot_protocol = true;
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
            .filter(|&i| self.devs[i].address == ep.address && self.reachable(i))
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
        if ep.kind == Kind::Interrupt {
            let d = &mut self.devs[i];
            assert!(d.configured && d.boot_protocol && ep.number == 1);
            let Some(r) = d.reports.pop_front() else {
                return (Outcome::Nak, vec![]);
            };
            assert_eq!(pid, d.toggle);
            d.toggle = pid.after(1);
            return (done(8), r.to_vec());
        }
        if pid != Pid::Setup && self.devs[i].naks > 0 {
            self.devs[i].naks -= 1;
            return (Outcome::Nak, vec![]);
        }
        if pid == Pid::Setup {
            self.devs[i].setup = out.try_into().unwrap();
            self.devs[i].sent = 0;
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
        if sends && d.setup[6] > 0 && dir == Dir::Out {
            assert_eq!((pid, out.len()), (Pid::Data1, 1));
            d.lights.push(out[0]);
            return (done(1), vec![]);
        }
        let has_data = d.setup[6] > 0 && !sends;
        if dir == Dir::In && has_data {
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
        assert!(self.result[ch].is_none(), "channel {ch} is busy");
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

    fn data(&self, ch: usize) -> &[u8] {
        &self.data[ch]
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
}

impl World {
    fn new() -> Self {
        World {
            host: Host::new(),
            bus: Bus::default(),
            now: 1_000_000,
            events: Vec::new(),
            keys: Vec::new(),
        }
    }

    fn run_ms(&mut self, ms: u64) {
        for _ in 0..ms * 4 {
            self.now += 250;
            self.host.poll(self.now, &mut self.bus);
            self.events
                .extend(core::iter::from_fn(|| self.host.event()));
            self.keys
                .extend(core::iter::from_fn(|| self.host.key()).map(|k| (k.usage, k.pressed)));
        }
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
fn too_many_devices_are_refused_not_fatal() {
    let (mut w, hub, k) = board();
    let inner = w.bus.plug(What::Hub(7), Speed::High, Some((hub, 2)));
    for port in 1..=7 {
        w.bus.plug(What::Keyboard, Speed::Low, Some((inner, port)));
    }
    w.run_ms(60_000);
    assert_eq!(w.host.keyboards(), MAX_KEYBOARDS);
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
        assert!(w.bus.transfers - before <= 4 + MAX_KEYBOARDS as u32);
    }
}

#[test]
fn full_key_queue_counts_what_it_drops() {
    let (mut w, _, k) = board();
    for _ in 0..40 {
        a(&mut w.bus, k);
    }
    for _ in 0..4000 {
        w.now += 250;
        w.host.poll(w.now, &mut w.bus);
    }
    assert_eq!(w.host.dropped_keys(), 80 - KEY_QUEUE as u32);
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

#[test]
fn translator_buffer_is_cleared_once_an_endpoint_is_given_up() {
    // Answers nothing, or its transfers never end.
    for silent in [false, true] {
        let (mut w, _, k) = board();
        let address = w.bus.devs[k].address;
        w.bus.devs[k].silent = silent;
        w.bus.devs[k].dead = !silent;
        while w.failures() == 0 {
            w.run_ms(1);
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
