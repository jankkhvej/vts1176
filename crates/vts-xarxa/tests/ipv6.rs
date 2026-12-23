//! Duplicate address detection (RFC 4862), prefix lifetimes and DNS servers from
//! router advertisements (RFC 8106), seen from the wire.
#[path = "common/mod.rs"]
mod common;
use common::{frames::*, host::*};
use std::net::Ipv6Addr;
use xarxa::iface::AddrState;

const NONE: [u8; 16] = [0; 16];
/// From the hardware address 02:00:00:00:00:01.
const OUR_LL: [u8; 16] = [0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xfe, 0, 0, 1];
const GLOBAL: [u8; 16] = [0x20, 1, 0xd, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xfe, 0, 0, 1];

fn group(a: [u8; 16]) -> [u8; 16] {
    let mut g = [0xff, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0xff, 0, 0, 0];
    g[13..].copy_from_slice(&a[13..]);
    g
}

fn solicit(src: [u8; 16], dst: [u8; 16], target: [u8; 16], options: &[u8]) -> Vec<u8> {
    icmp6(src, dst, &[&[135, 0, 0, 0, 0, 0, 0, 0][..], &target, options].concat())
}

fn advert(dst: [u8; 16], flags: u8, target: [u8; 16]) -> Vec<u8> {
    let b = [&[136, 0, 0, 0, flags, 0, 0, 0][..], &target, &[2, 1], &PEER_MAC].concat();
    icmp6(target, dst, &b)
}

fn host() -> Host {
    let mut n = Host::new(Setup {
        mac: MAC,
        host: 1,
        auto: true,
        rx: 4096,
        tx: 4096,
        seed: 7,
    });
    n.s.iface(n.i).set_dad(true);
    n
}

/// Poll from `from` to `to`, and give back the ICMPv6 messages that went out: time,
/// source, destination, message.
type Message = (u32, [u8; 16], [u8; 16], Vec<u8>);
fn run(n: &mut Host, from: u32, to: u32) -> Vec<Message> {
    let mut out = vec![];
    for t in (from..to).step_by(10) {
        n.poll(t);
        for f in std::mem::take(&mut n.wire().borrow_mut().tx) {
            if f[12..14] != [0x86, 0xdd] {
                continue;
            }
            // Past the router alert of a multicast report.
            let at = if f[20] == 0 { 62 } else { 54 };
            let (src, dst): ([u8; 16], [u8; 16]) = (f[22..38].try_into().unwrap(), f[38..54].try_into().unwrap());
            assert_eq!(
                sum(&[&src, &dst, &[0, 0, 0, (f.len() - at) as u8, 0, 0, 0, 58], &f[at..]]),
                0
            );
            out.push((t, src, dst, f[at..].to_vec()));
        }
    }
    out
}

fn of(m: &[Message], kind: u8) -> Vec<Message> {
    m.iter().filter(|m| m.3[0] == kind).cloned().collect()
}

fn give(n: &mut Host, f: Vec<u8>) {
    n.wire().borrow_mut().rx.push_back(f);
}

fn state(n: &mut Host, a: [u8; 16]) -> Option<AddrState> {
    let a = Ipv6Addr::from(a).to_string();
    let i = n.i;
    let found =
        n.s.iface(i)
            .ip_addrs()
            .iter()
            .find(|x| x.cidr.address().to_string() == a)?
            .state;
    assert_eq!(
        n.s.iface(i).has_ip_addr(a.parse::<Ipv6Addr>().unwrap()),
        found == AddrState::Assigned
    );
    Some(found)
}

fn assigned(n: &mut Host, a: [u8; 16]) -> bool {
    state(n, a) == Some(AddrState::Assigned)
}

/// Group report, one probe from nowhere, a second of silence, and only then is the
/// address used.
#[test]
fn an_address_is_checked_first() {
    let mut n = host();
    let m = run(&mut n, 0, 3000);
    let report = m.iter().find(|m| m.3[0] == 143).unwrap();
    assert_eq!((report.1, &report.3[12..28]), (NONE, &group(OUR_LL)[..]));
    let probes = of(&m, 135);
    let [(at, src, dst, probe)] = &probes[..] else {
        panic!("{probes:?}");
    };
    assert_eq!((*src, *dst, &probe[8..24]), (NONE, group(OUR_LL), &OUR_LL[..]));
    // Not our link-layer address, but a nonce.
    assert_eq!((probe.len(), &probe[24..26]), (32, &[14, 1][..]));
    assert!(report.0 <= *at && *at <= 1010);
    let first = m.iter().find(|m| m.1 != NONE).unwrap();
    assert!((*at + 1000..*at + 1020).contains(&first.0), "{} {at}", first.0);
    // The router is asked from the address.
    assert_eq!((first.1, first.3[0]), (OUR_LL, 133));
    assert!(assigned(&mut n, OUR_LL));

    // The same for an address from an advertisement.
    give(&mut n, router_advert(64, &[]));
    n.poll(3000);
    assert!(!assigned(&mut n, GLOBAL) && state(&mut n, GLOBAL).is_some());
    let probes = of(&run(&mut n, 3010, 6000), 135);
    assert_eq!((probes.len(), probes[0].1, &probes[0].3[8..24]), (1, NONE, &GLOBAL[..]));
    assert!(assigned(&mut n, GLOBAL));
}

/// The report before the probe comes from nowhere, which routers ignore. So there is
/// another one from the new address (RFC 3590).
#[test]
fn the_group_is_reported_again_from_the_address() {
    let mut n = host();
    let m = of(&run(&mut n, 0, 3000), 143);
    let from: Vec<_> = m.iter().filter(|m| m.3[12..28] == group(OUR_LL)).map(|m| m.1).collect();
    assert_eq!(from, [NONE, OUR_LL]);
}

/// A loop on the link brings all frames back while two addresses are checked.
#[test]
fn a_loop_is_not_another_host() {
    let mut n = host();
    run(&mut n, 0, 3000);
    give(&mut n, router_advert(64, &[]));
    run(&mut n, 3000, 6000);
    n.wire().borrow_mut().down = true;
    n.poll(6000);
    n.wire().borrow_mut().down = false;
    let mut probes = vec![];
    for t in (6010..9000).step_by(10) {
        for m in of(&run(&mut n, t, t + 10), 135) {
            // The first one once more after the second.
            probes.push(m);
            for m in &probes {
                give(&mut n, icmp6(m.1, m.2, &m.3));
            }
        }
    }
    assert_eq!(probes.len(), 2);
    assert!(probes[1].0 - probes[0].0 < 1000, "they overlap");
    assert!(assigned(&mut n, OUR_LL) && assigned(&mut n, GLOBAL));
}

/// A name server with an IPv6 address, asked while our addresses are being checked.
#[test]
fn a_query_waits_for_an_address() {
    let mut n = host();
    run(&mut n, 0, 3000);
    give(&mut n, router_advert(64, &[]));
    run(&mut n, 3000, 6000);
    n.wire().borrow_mut().down = true;
    n.poll(6000);
    n.wire().borrow_mut().down = false;
    n.poll(6010);
    assert!(!assigned(&mut n, OUR_LL) && !assigned(&mut n, GLOBAL));
    n.d.update_servers(&[std::net::IpAddr::from(LL6).into()]);
    n.dns("example.com", true);
    let mut asked = false;
    for t in (6020..16_000).step_by(10) {
        n.poll(t);
        let sent = std::mem::take(&mut n.wire().borrow_mut().tx);
        for f in sent {
            if f[12..14] != [0x86, 0xdd] {
                continue;
            }
            if f[20] == 58 && f[54] == 135 && f[62..78] == LL6 {
                let na = [&[136, 0, 0, 0, 0x60, 0, 0, 0][..], &LL6, &[2, 1], &PEER_MAC].concat();
                give(&mut n, icmp6(LL6, OUR_LL, &na));
            }
            asked |= f[20] == 17 && f[56..58] == [0, 53];
        }
    }
    assert!(asked);
}

/// An answer, or a probe of another host, before or after ours.
#[test]
fn a_taken_address_is_not_used() {
    let cases = [
        (0, advert(ALL6, 0x20, OUR_LL)),
        (1500, advert(ALL6, 0x20, OUR_LL)),
        (0, solicit(NONE, group(OUR_LL), OUR_LL, &[])),
        (1500, solicit(NONE, group(OUR_LL), OUR_LL, &[14, 1, 1, 2, 3, 4, 5, 6])),
    ];
    for (i, (at, f)) in cases.into_iter().enumerate() {
        let mut n = host();
        run(&mut n, 0, 10);
        // After the probe, for the late ones.
        let mut t = 10;
        while at > 0 && of(&run(&mut n, t, t + 10), 135).is_empty() {
            t += 10;
        }
        give(&mut n, f);
        give(&mut n, router_advert(64, &[]));
        let m = run(&mut n, t + 10, 8000);
        assert_eq!(state(&mut n, OUR_LL), Some(AddrState::Duplicate), "case {i}");
        // Made from the same hardware address.
        assert_eq!(state(&mut n, GLOBAL), Some(AddrState::Duplicate), "case {i}");
        assert!(m.iter().all(|m| m.1 == NONE && m.3[0] == 143), "case {i}: {m:?}");
    }
}

/// These say nothing about our address: someone looks for it, a broken probe, our own
/// probe coming back.
#[test]
fn others_do_not_spoil_the_check() {
    let mut n = host();
    let probe = loop {
        let t = n.time() + 10;
        if let Some(m) = of(&run(&mut n, t, t + 10), 135).pop() {
            break m;
        }
    };
    give(&mut n, solicit(LL6, group(OUR_LL), OUR_LL, &[1, 1, 2, 0, 0, 0, 0, 9]));
    give(&mut n, solicit(NONE, group(OUR_LL), OUR_LL, &[1, 1, 2, 0, 0, 0, 0, 9]));
    give(&mut n, solicit(NONE, ALL6, OUR_LL, &[]));
    give(&mut n, icmp6(NONE, group(OUR_LL), &probe.3));
    let m = run(&mut n, probe.0 + 10, probe.0 + 990);
    assert!(m.is_empty(), "{m:?}");
    run(&mut n, probe.0 + 990, probe.0 + 1100);
    assert!(assigned(&mut n, OUR_LL));
}

/// A host that checks one of our addresses hears that it is taken.
#[test]
fn a_probe_for_our_address_is_answered() {
    let mut n = host();
    run(&mut n, 0, 3000);
    give(&mut n, solicit(NONE, group(OUR_LL), OUR_LL, &[]));
    let m = of(&run(&mut n, 3000, 3100), 136);
    let [(_, src, dst, na)] = &m[..] else {
        panic!("{m:?}");
    };
    // To everyone, not solicited, override.
    assert_eq!((*src, *dst, na[4], &na[8..24]), (OUR_LL, ALL6, 0x20, &OUR_LL[..]));
    assert_eq!(na[24..], [&[2, 1][..], &MAC].concat());
    // Nothing else is answered that comes from nowhere.
    give(&mut n, icmp6(NONE, group(OUR_LL), &[128, 0, 0, 0, 0, 1, 0, 1]));
    assert!(run(&mut n, 3100, 3200).is_empty());
}

/// Whatever was true on the last network need not be on this one.
#[test]
fn checked_again_when_the_link_is_back() {
    let mut n = host();
    run(&mut n, 0, 3000);
    give(&mut n, router_advert(64, &[]));
    run(&mut n, 3000, 6000);
    assert!(assigned(&mut n, OUR_LL) && assigned(&mut n, GLOBAL));
    n.wire().borrow_mut().down = true;
    run(&mut n, 6000, 6100);
    n.wire().borrow_mut().down = false;
    n.poll(6100);
    assert!(!assigned(&mut n, OUR_LL) && !assigned(&mut n, GLOBAL));
    // Nothing is sent from an address that is not ours yet.
    give(&mut n, icmp6(LL6, ALL6, &[128, 0, 0, 0, 0, 1, 0, 1]));
    let m = run(&mut n, 6110, 9000);
    assert_eq!(of(&m, 135).len(), 2);
    assert!(of(&m, 129).is_empty());
    assert!(assigned(&mut n, OUR_LL) && assigned(&mut n, GLOBAL));
}

/// One advertisement cannot take an address away before two hours are over.
#[test]
fn lifetimes_are_not_cut_below_two_hours() {
    let hour = 3_600_000;
    let ra = |valid: u32| {
        let mut b = vec![134, 0, 0, 0, 64, 0, 7, 8, 0, 0, 0, 0, 0, 0, 0, 0, 3, 4, 64, 0xc0];
        b.extend(valid.to_be_bytes());
        b.extend([0; 8]);
        b.extend(&GLOBAL[..8]);
        // The rest of the prefix means nothing, and must not make it another one.
        b.extend(valid.to_be_bytes());
        b.extend([0; 4]);
        icmp6(LL6, ALL6, &b)
    };
    // Lifetimes in seconds, the second an hour after the first, and the hour at which
    // the address goes.
    for (first, second, end) in [
        (10 * 3600, 0, 3),
        (10 * 3600, 60, 3),
        (10 * 3600, 3 * 3600, 4),
        (2 * 3600, 0, 2),
        (2 * 3600, 5400, 3),
    ] {
        let mut n = host();
        run(&mut n, 0, 3000);
        give(&mut n, ra(first));
        run(&mut n, 3000, 6000);
        give(&mut n, ra(second));
        n.poll(hour);
        // An end between two hours: 5400 s after the first hour.
        let end = if second == 5400 { hour + 5_400_000 } else { end * hour };
        n.poll(end - 1000);
        assert!(assigned(&mut n, GLOBAL), "{first} {second}");
        assert_eq!(n.addresses().len(), 2);
        n.poll(end + 4000);
        assert_eq!(state(&mut n, GLOBAL), None, "{first} {second}");
    }
}

#[test]
fn dns_servers_from_advertisements() {
    let option = |lifetime: u32, ids: &[u8]| {
        let mut b = vec![25, 1 + 2 * ids.len() as u8, 0, 0];
        b.extend(lifetime.to_be_bytes());
        for id in ids {
            b.extend([0x20, 1, 0xd, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, *id]);
        }
        b
    };
    let mut n = host();
    n.poll(0);
    let mut now = 0;
    let mut servers = |options: Vec<u8>, after: u32| {
        give(&mut n, router_advert(64, &options));
        n.poll(now);
        now += after;
        n.poll(now);
        let i = n.i;
        let mut v: Vec<u8> = n.s.iface(i).slaac_dns_servers().map(|a| a.octets()[15]).collect();
        v.sort();
        v
    };
    assert_eq!(servers(option(600, &[1, 2]), 10), [1, 2]);
    // Refreshed, withdrawn, added.
    let both = [option(1200, &[1]), option(0, &[2]), option(900, &[3, 4])].concat();
    assert_eq!(servers(both, 10), [1, 3, 4]);
    // Full: the one with the least time left goes, unless the new one has less.
    assert_eq!(servers(option(1000, &[5]), 10).len(), 3);
    assert!(!servers(option(100, &[6]), 10).contains(&6));
    // Wrong lengths, and an address that is not one host's.
    assert_eq!(servers(vec![25, 1, 0, 0, 0, 0, 2, 0], 10).len(), 3);
    let mut even = option(5000, &[7]);
    even[1] = 4;
    even.extend([0; 8]);
    assert!(!servers(even, 10).contains(&7));
    let mut group = option(5000, &[8]);
    group[8] = 0xff;
    assert!(!servers(group, 10).contains(&8));
    // Another network, maybe: its servers must find room.
    n.wire().borrow_mut().down = true;
    n.poll(now);
    n.wire().borrow_mut().down = false;
    now += 10;
    n.poll(now);
    assert_eq!(n.s.iface(n.i).slaac_dns_servers().count(), 0);
    let mut servers = |options: Vec<u8>, after: u32| {
        give(&mut n, router_advert(64, &options));
        n.poll(now);
        now += after;
        n.poll(now);
        let i = n.i;
        n.s.iface(i)
            .slaac_dns_servers()
            .map(|a| a.octets()[15])
            .collect::<Vec<u8>>()
    };
    assert_eq!(servers(option(60, &[9]), 10), [9]);
    // Time runs out.
    assert_eq!(servers(vec![], 1_250_000), [0; 0]);
}
