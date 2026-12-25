//! A device that answers at random: descriptors that make sense only in part, hubs with devices
//! that are not there, a keyboard's and an adapter's noise, transfers that fail or never end.
//!
//! It may cost its neighbour, a keyboard behind the same hub, some time and nothing else, and
//! once it is gone, everything works as before. All is repeatable: a session depends only on
//! its number.
//!
//! `VTS_SESSIONS=10000 cargo test --release -p vts-usb liar` runs more.

use super::*;

/// xorshift64*.
pub(super) struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, end: usize) -> usize {
        ((self.next() >> 32) as usize) % end
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn of<T: Copy>(&mut self, list: &[T]) -> T {
        list[self.below(list.len())]
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next() as u8).collect()
    }
}

pub(super) struct Liar {
    r: Random,
    /// It answers at these: its own and those of the devices it says it has.
    pub(super) addresses: Vec<u8>,
    /// One answer in so many is damaged, one transfer in so many fails.
    damage: usize,
    failure: usize,
    setup: [u8; 8],
    reply: Vec<u8>,
}

/// What came of a transfer: packets that got through, how it ended (`None`: never), and data.
pub(super) type Answer = (u32, Option<Outcome>, Vec<u8>);

impl Liar {
    pub(super) fn answer(
        &mut self,
        ep: &Endpoint,
        dir: Dir,
        pid: Pid,
        out: &[u8],
        in_len: usize,
    ) -> Answer {
        let r = &mut self.r;
        let max = usize::from(ep.max_packet);
        if r.one_in(self.failure) {
            let all = crate::dwc2::packets(out.len().max(in_len), ep.max_packet);
            let moved = r.below(all as usize + 1) as u32;
            let outcome = match r.below(8) {
                0 => None,
                1 => Some(Outcome::Stall),
                2..=4 => Some(Outcome::Nak),
                _ => Some(Outcome::Error),
            };
            return (moved, outcome, r.bytes(in_len.min(moved as usize * max)));
        }
        let data = match (ep.kind, dir) {
            (Kind::Control, _) if pid == Pid::Setup => {
                self.setup = out.try_into().unwrap();
                self.reply = reply(r, self.setup, self.damage);
                if self.setup[..2] == [0, 5] {
                    self.addresses.push(self.setup[2]);
                }
                vec![]
            }
            (_, Dir::Out) => vec![],
            (Kind::Control, Dir::In) => {
                let end = self.reply.len().min(in_len);
                self.reply.drain(..end).collect()
            }
            (Kind::Interrupt, Dir::In) => {
                assert!((1..=64).contains(&max) && in_len == max);
                let report = [
                    r.of(&[0, 0, 2, 0xff]),
                    0,
                    r.of(&[0, 1, 4, 5, 57, 0xe0]),
                    r.of(&[0, 1, 4, 6, 0xff]),
                    0,
                    0,
                    0,
                    0,
                ];
                match r.below(8) {
                    0 => return (0, Some(Outcome::Nak), vec![]),
                    1 => {
                        let len = r.below(in_len + 1);
                        r.bytes(len)
                    }
                    _ => report[..in_len.min(8)].to_vec(),
                }
            }
            (Kind::Bulk, Dir::In) => frames(r, in_len),
        };
        let len = if dir == Dir::Out {
            out.len()
        } else {
            data.len()
        };
        let moved = crate::dwc2::packets(len, ep.max_packet);
        let next = if r.one_in(self.damage * 4) {
            r.of(&[Pid::Data0, Pid::Data1])
        } else {
            pid.after(moved)
        };
        (moved, Some(Outcome::Done { len, next }), data)
    }
}

/// The answer to a request, longer than what was asked for now and then.
fn reply(r: &mut Random, setup: [u8; 8], damage: usize) -> Vec<u8> {
    let [kind, what, _, v1, _, _, l0, l1] = setup;
    let wanted = usize::from(u16::from_le_bytes([l0, l1]));
    assert!(wanted <= BUFFER);
    let mut reply = match (kind, what) {
        (0x80, 6) if v1 == 1 => {
            let ids = r.of(&[
                [0x24, 0x04, 0x00, 0xec],
                [0x24, 0x04, 0x00, 0xec],
                [0x25, 0x05, 0xa2, 0xa4],
                [0, 0, 0, 0],
            ]);
            let mut d = vec![18, 1, 0, 2, 0, 0, 0, r.of(&[8, 16, 32, 64])];
            d.extend(ids);
            d.extend([0, 2, 0, 0, 0, r.of(&[0, 1, 1, 2, 3, 255])]);
            d
        }
        (0x80, 6) if v1 == 2 => configuration(r),
        (0x81, 6) => crate::hid::mouse::tests::NUMBERED.to_vec(),
        (0xa0, 6) => vec![9, 0x29, r.of(&[0, 1, 2, 4, 7, 8, 255]), 0, 0, 1, 0, 0, 0xff],
        (0xa3, 0) => {
            let mut status = r.of(&[
                0,
                port::CONNECTED,
                port::CONNECTED | port::ENABLED,
                port::CONNECTED | port::ENABLED,
                port::CONNECTED | port::ENABLED | port::LOW_SPEED,
                port::CONNECTED | port::ENABLED | port::HIGH_SPEED,
            ]);
            let mut change = r.of(&[0, 0, 0, port::C_CONNECTION, port::C_RESET, port::C_RESET]);
            if r.one_in(8) {
                status = r.next() as u16;
                change = r.next() as u16;
            }
            [status.to_le_bytes(), change.to_le_bytes()].concat()
        }
        // The registers of a LAN9512: ready, or anything.
        (0xc0, _) => {
            let value = r.of(&[0, 0xec00_0002, 0x0000_0004, 0xffff_ffff, 0x0000_782d]);
            let value: u32 = if r.one_in(4) { r.next() as u32 } else { value };
            value.to_le_bytes().to_vec()
        }
        _ => r.bytes(wanted),
    };
    if r.one_in(damage) && !reply.is_empty() {
        match r.below(4) {
            0 => reply.truncate(r.below(reply.len())),
            1 => reply = r.bytes(wanted),
            _ => {
                let at = r.below(reply.len());
                reply[at] = r.next() as u8;
            }
        }
    }
    if !r.one_in(damage) {
        reply.truncate(wanted);
    }
    reply
}

/// A configuration of interfaces and endpoints that belong together, or not.
fn configuration(r: &mut Random) -> Vec<u8> {
    const KEYBOARD: [u8; 16] = [9, 4, 1, 0, 1, 3, 1, 1, 0, 7, 5, 0x81, 3, 8, 0, 10];
    const HUB: [u8; 16] = [9, 4, 0, 0, 1, 9, 0, 0, 0, 7, 5, 0x81, 3, 1, 0, 12];
    const MOUSE: [u8; 25] = [
        9, 4, 2, 0, 1, 3, 1, 2, 0, 9, 0x21, 0x11, 1, 0, 1, 0x22, 82, 0, 7, 5, 0x82, 3, 8, 0, 10,
    ];
    let parts: [&[u8]; 9] = [
        &MOUSE,
        &HUB,
        &HUB,
        &KEYBOARD,
        &KEYBOARD,
        &LAN9512,
        &ECM,
        &OTHER_NET,
        &[9, 4, 0, 0, 0, 8, 6, 80, 0],
    ];
    let mut body = vec![];
    for _ in 0..r.of(&[0, 1, 1, 1, 2, 3, 20]) {
        let part = r.of(&parts);
        // Without its endpoints now and then: others may follow.
        let end = if r.one_in(6) { 9 } else { part.len() };
        body.extend(&part[..end]);
        if r.one_in(4) {
            let len = r.below(12);
            body.extend(r.bytes(len));
        }
        if r.one_in(4) {
            let size = r.of(&[0u16, 1, 8, 64, 65, 512, 1024, 0xffff]).to_le_bytes();
            let address = r.next() as u8 | r.of(&[0, 0x80]);
            let interval = r.next() as u8;
            let any = r.next() as u8;
            let kind = r.of(&[2, 3, 3, any]);
            body.extend([7, 5, address, kind, size[0], size[1], interval]);
        }
    }
    let total = match r.below(6) {
        0 => r.next() as u16,
        _ => 9 + body.len() as u16,
    };
    let [t0, t1] = total.to_le_bytes();
    let mut all = vec![9, 2, t0, t1, 1, 1, 0, 0x80, 50];
    all.extend(body);
    all
}

/// Frames as a LAN9512 packs them, some with a wrong length, or one as from an ECM adapter.
fn frames(r: &mut Random, in_len: usize) -> Vec<u8> {
    let mut data = vec![];
    for _ in 0..r.below(6) {
        let len = r.of(&[0, 3, 4, 14, 17, 18, 60, 64, 1514, 1518, 1519]);
        if r.one_in(2) {
            let mut status = (len as u32) << 16;
            if r.one_in(4) {
                status = r.next() as u32;
            }
            data.extend(status.to_le_bytes());
        }
        data.extend([0xff; 6]);
        data.extend(r.bytes(len));
    }
    data.truncate(in_len);
    data
}

/// What the sessions reached, all together: without this a mistake in the test could leave
/// the liar without a chance, and it would still pass.
#[derive(Default, Debug)]
struct Seen {
    hubs: usize,
    keyboards: usize,
    mice: usize,
    clicks: usize,
    networks: usize,
    behind_it: usize,
    deepest: usize,
    failures: usize,
    given_up: usize,
    keys: usize,
    frames: usize,
}

/// Run and take all that comes, as the main loop does. The most that a report of the
/// honest keyboard had to wait, in µs.
fn run(w: &mut World, honest: Option<usize>, ms: u64, seen: &mut Seen) -> u64 {
    let mut longest = 0;
    let (mut since, mut waiting) = (w.now, 0);
    for turn in 0..ms * 4 {
        let before = w.bus.transfers;
        w.poll_host();
        assert!(
            w.bus.transfers - before <= 4 + CHANNELS as u32,
            "too much at once"
        );
        let depth = |mut at| {
            let up = core::iter::from_fn(|| {
                let At::Hub(hub, _) = at else { return None };
                at = w.host.devices[usize::from(hub) - 1]?.at;
                Some(())
            });
            up.count()
        };
        for d in w.host.devices.iter().flatten() {
            let depth = depth(d.at);
            assert!(depth <= MAX_DEPTH);
            seen.deepest = seen.deepest.max(depth);
        }
        w.events.extend(core::iter::from_fn(|| w.host.event()));
        w.keys
            .extend(core::iter::from_fn(|| w.host.key()).map(|k| (k.usage, k.pressed)));
        w.mouse.extend(core::iter::from_fn(|| w.host.mouse()));
        while let Some(frame) = w.host.receive(&w.bus) {
            assert!((net::MIN_FRAME..=net::MAX_FRAME).contains(&frame.len()));
            seen.frames += 1;
        }
        if turn % 16 == 0 {
            w.host.send(w.now, &[0; 512], &mut w.bus);
        }
        if let Some(k) = honest {
            let reports = &mut w.bus.devs[k].reports;
            if reports.is_empty() || reports.len() < waiting {
                since = w.now;
            }
            if reports.is_empty() && turn % 64 == 0 {
                // A key that the liar never presses.
                reports.push_back([0, 0, 29, 0, 0, 0, 0, 0]);
                reports.push_back([0; 8]);
            }
            waiting = reports.len();
            longest = longest.max(w.now - since);
        }
    }
    longest
}

fn session(seed: u64, seen: &mut Seen) -> u64 {
    let mut r = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let on_the_root = r.one_in(4);
    let mut w = World::new();
    w.host.set_mac([2, 0, 0, 0, 0, 1]);
    let (at, neighbour) = if on_the_root {
        (None, None)
    } else {
        let hub = w.bus.plug(What::Hub(3), Speed::High, None);
        let k = w.bus.plug(What::Keyboard, Speed::Low, Some((hub, 3)));
        run(&mut w, None, 600, seen);
        assert_eq!(w.host.keyboards(), 1);
        (Some((hub, 2)), Some(k))
    };
    let speed = r.of(&[Speed::Low, Speed::Full, Speed::High, Speed::High]);
    let liar = w.bus.plug(What::Disk, speed, at);
    // The longer time is enough to be given up.
    let time = if r.one_in(20) { 25_000 } else { 3000 };
    let (damage, failure) = (r.of(&[2, 10, 50]), r.of(&[5, 50, 1000]));
    w.bus.devs[liar].liar = Some(Liar {
        addresses: vec![0],
        damage,
        failure,
        setup: [0; 8],
        reply: vec![],
        r,
    });
    let longest = run(&mut w, neighbour, time, seen);
    // Transfers through the hub's translator that never end hold up the others, one after the
    // other at worst: a poll of each other keyboard and a request.
    let limit = (MAX_INPUTS as u64 - 1) * POLL_TIMEOUT_US + CONTROL_TIMEOUT_US + 50 * MS;
    assert!(longest < limit, "a report waited {longest} µs");

    let its_place = at.map_or(At::Root, |_| At::Hub(1, 2));
    for e in &w.events {
        match *e {
            Event::Attached { at, role, .. } if at != At::Hub(1, 3) || on_the_root => {
                seen.behind_it += usize::from(at != its_place && at != At::Root);
                match role {
                    Role::Hub { .. } if at != At::Root || on_the_root => seen.hubs += 1,
                    Role::Keyboard => seen.keyboards += 1,
                    Role::Mouse => seen.mice += 1,
                    Role::KeyboardAndMouse => {
                        seen.keyboards += 1;
                        seen.mice += 1;
                    }
                    Role::Network => seen.networks += 1,
                    _ => {}
                }
            }
            Event::Failed { at, given_up, .. } => {
                if !on_the_root {
                    let innocent = [At::Root, At::Hub(1, 1), At::Hub(1, 3)];
                    assert!(!innocent.contains(&at), "{e:?}");
                }
                seen.failures += 1;
                seen.given_up += usize::from(given_up);
            }
            Event::Detached { at, .. } if !on_the_root => {
                assert!(at != At::Root && at != At::Hub(1, 3), "{e:?}");
            }
            _ => {}
        }
    }

    // Out with it, and an honest keyboard in its place.
    w.bus.set_plugged(liar, false);
    run(&mut w, neighbour, 1500, seen);
    let left = usize::from(!on_the_root);
    assert_eq!(w.host.keyboards(), left);
    assert_eq!(w.host.devices.iter().flatten().count(), 2 * left);
    assert!(!w.host.has_adapter());
    if let Some(k) = neighbour {
        assert_eq!(w.bus.devs[k].resets, 2, "plugged in and set up, once each");
    }
    let mut down = [0i32; 256];
    for &(usage, pressed) in &w.keys {
        down[usize::from(usage)] += if pressed { 1 } else { -1 };
    }
    // What the honest one holds just now does not count.
    down[29] = 0;
    assert_eq!(down, [0; 256], "a key is still held");
    assert_eq!(w.host.dropped_keys(), 0);
    let last = w.mouse.last().map_or(0, |e| e.buttons);
    assert_eq!((w.host.mice(), last), (0, 0), "a button is still held");
    seen.clicks += w.mouse.iter().filter(|e| e.buttons != 0).count();
    w.mouse.clear();
    seen.keys += w.keys.iter().filter(|(usage, _)| *usage != 29).count();
    w.keys.clear();
    let new = w.bus.plug(What::Keyboard, Speed::Full, at);
    run(&mut w, neighbour, 1000, seen);
    assert_eq!(w.host.keyboards(), left + 1);
    w.keys.clear();
    a(&mut w.bus, new);
    run(&mut w, None, 50, seen);
    w.keys.retain(|(usage, _)| *usage != 29);
    assert_eq!(w.keys, [(4, true), (4, false)]);
    longest
}

#[test]
fn a_liar_does_no_harm() {
    let count =
        std::env::var("VTS_SESSIONS").map_or(300, |v| v.parse().expect("VTS_SESSIONS: a number"));
    let mut seen = Seen::default();
    let mut longest = 0;
    for seed in 1..=count {
        let run = std::panic::AssertUnwindSafe(|| session(seed, &mut seen));
        match std::panic::catch_unwind(run) {
            Ok(waited) => longest = longest.max(waited),
            Err(e) => {
                std::eprintln!("session {seed} failed");
                std::panic::resume_unwind(e);
            }
        }
    }
    std::println!("{count} sessions, longest wait {longest} µs: {seen:?}");
    let enough = [
        seen.hubs * 10,
        seen.keyboards * 10,
        seen.mice * 20,
        seen.clicks * 10,
        seen.networks * 40,
        seen.behind_it * 10,
        seen.failures,
        seen.given_up * 100,
        seen.keys / 10,
        seen.frames,
    ];
    assert!(enough.iter().all(|n| *n as u64 > count), "{seen:?}");
}
