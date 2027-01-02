//! Added for VTS1176: packets from somebody who is not on the way between us
//! and the other host, but can send with a false address.
#[path = "common/mod.rs"]
mod common;
use common::{frames::*, host::*};
use xarxa::{
    dns::{DnsQueryHandle, GetQueryResultError},
    wire::DnsType,
};

const OTHER: [u8; 4] = [192, 168, 69, 66];

fn host(auto: bool) -> Host {
    Host::new(Setup {
        mac: MAC,
        host: 1,
        auto,
        rx: 16384,
        tx: 16384,
        seed: 42,
    })
}

fn give(n: &mut Host, frame: Vec<u8>) {
    n.wire().borrow_mut().rx.push_back(frame);
}

fn take(n: &mut Host) -> Vec<Vec<u8>> {
    std::mem::take(&mut n.wire().borrow_mut().tx)
}

fn know_peer(n: &mut Host, t: u32) {
    give(n, arp(1, PEER_MAC, H4, [0; 6], US4));
    n.poll(t);
}

fn be16(f: &[u8], i: usize) -> u16 {
    u16::from_be_bytes([f[i], f[i + 1]])
}

fn tcp_out(frames: &[Vec<u8>]) -> Vec<Seg> {
    let tcp = frames.iter().filter(|f| f[12..14] == [8, 0] && f[23] == 6);
    tcp.map(|f| Seg::parse(&f[34..14 + be16(f, 16) as usize]).unwrap())
        .collect()
}

/// UDP payloads to the port, with the port they came from.
fn udp_out(frames: &[Vec<u8>], port: u16) -> Vec<(u16, Vec<u8>)> {
    let udp = frames.iter().filter(|f| f[12..14] == [8, 0] && f[23] == 17);
    udp.filter(|f| be16(f, 36) == port)
        .map(|f| (be16(f, 34), f[42..].to_vec()))
        .collect()
}

/// A connection, and a segment from the peer that fits.
fn connected() -> (Host, Seg) {
    let mut n = host(false);
    know_peer(&mut n, 1);
    assert!(n.connect(H4.into(), 22, 0));
    n.poll(2);
    let syn = tcp_out(&take(&mut n)).pop().unwrap();
    let mut s = Seg {
        sport: 22,
        dport: syn.sport,
        seq: 1000,
        ack: syn.seq.wrapping_add(1),
        flags: SYN | ACK,
        win: 60000,
        opts: vec![2, 4, 5, 180],
        data: vec![],
    };
    give(&mut n, tcp_frame(false, &s));
    n.poll(3);
    assert!(n.may_recv());
    take(&mut n);
    s.seq = 1001;
    s.opts.clear();
    (n, s)
}

#[test]
fn only_an_exact_rst_closes() {
    // Distance, whether the connection stays, answers.
    for (off, stays, answers) in [
        (0, false, 0),
        (1, true, 1),
        (5000, true, 1),
        (16383, true, 1),
        (16384, true, 0),
    ] {
        let (mut n, mut s) = connected();
        s.flags = RST;
        s.ack = 0;
        s.seq += off;
        give(&mut n, tcp_frame(false, &s));
        n.poll(10);
        assert_eq!((n.active(), tcp_out(&take(&mut n)).len()), (stays, answers), "{off}");
    }
}

#[test]
fn syn_in_the_window_is_challenged() {
    for flags in [SYN, SYN | ACK] {
        let (mut n, mut s) = connected();
        s.flags = flags;
        s.seq += 5;
        give(&mut n, tcp_frame(false, &s));
        n.poll(10);
        let out = tcp_out(&take(&mut n));
        assert!(n.active());
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].flags, out[0].ack), (ACK, 1001));
    }
}

/// The options of a lease of an hour, which name this server.
fn with_router(server: [u8; 4], router: [u8; 4]) -> Vec<u8> {
    let mut options = lease(router, 3600);
    options[2..6].copy_from_slice(&server);
    options
}

/// The server is the router, too.
fn lease_by(server: [u8; 4]) -> Vec<u8> {
    with_router(server, server)
}

/// A lease of an hour, and the client's last message.
fn leased() -> (Host, Vec<u8>) {
    let mut n = host(true);
    n.poll(0);
    let discover = udp_out(&take(&mut n), 67).pop().unwrap().1;
    give(&mut n, dhcp(&discover, H4, 2, &lease_by(H4)));
    n.poll(10);
    // Neither an ACK nor a NAK of another server counts.
    give(&mut n, dhcp(&discover, OTHER, 6, &lease_by(OTHER)));
    give(&mut n, dhcp(&discover, OTHER, 5, &lease_by(OTHER)));
    n.poll(20);
    assert_eq!(router(&mut n), None);
    give(&mut n, dhcp(&discover, H4, 5, &lease_by(H4)));
    n.poll(30);
    assert_eq!(router(&mut n), Some(H4));
    take(&mut n);
    (n, discover)
}

/// The router of the lease.
fn router(n: &mut Host) -> Option<[u8; 4]> {
    let i = n.i;
    let lease = n.s.iface(i).dhcpv4_lease().cloned()?;
    Some(lease.router.unwrap().octets())
}

#[test]
fn dhcp_answers_nobody_asked_for() {
    let (mut n, last) = leased();
    for from in [OTHER, H4] {
        give(&mut n, dhcp(&last, from, 5, &with_router(from, OTHER)));
        give(&mut n, dhcp(&last, from, 6, &lease_by(from)));
        n.poll(60_000);
        assert_eq!(router(&mut n), Some(H4));
    }
}

#[test]
fn a_renewal_is_for_the_server_and_a_rebinding_for_all() {
    let (mut n, _) = leased();
    let asked = |n: &mut Host, from: u32, to: u32| {
        for t in (from..to).step_by(1000) {
            if t % 20_000 == 0 {
                give(n, arp(1, PEER_MAC, H4, [0; 6], US4));
            }
            n.poll(t);
            if let Some((_, m)) = udp_out(&take(n), 67).pop() {
                return (t, m);
            }
        }
        panic!("no request");
    };
    let (t, request) = asked(&mut n, 1_700_000, 1_900_000);
    give(&mut n, dhcp(&request, OTHER, 6, &lease_by(OTHER)));
    n.poll(t + 1);
    assert_eq!(router(&mut n), Some(H4));
    give(&mut n, dhcp(&request, H4, 5, &lease_by(H4)));
    n.poll(t + 2);
    // Answered, so the next message is not.
    give(&mut n, dhcp(&request, H4, 6, &lease_by(H4)));
    n.poll(t + 3);
    assert_eq!(router(&mut n), Some(H4));

    // The server does not answer any more. After T2 (52.5 min) any other may.
    let (t, request) = asked(&mut n, t + 3_160_000, t + 3_400_000);
    give(&mut n, dhcp(&request, OTHER, 5, &lease_by(OTHER)));
    n.poll(t + 1);
    assert_eq!(router(&mut n), Some(OTHER));
}

#[test]
fn each_lookup_has_its_own_port_and_id() {
    let mut n = host(false);
    let (mut ports, mut ids) = (vec![], vec![]);
    for k in 0..4 {
        let t = k * 60_000 + 1;
        know_peer(&mut n, t);
        n.dns("host.example", false);
        n.poll(t + 1);
        let (port, query) = udp_out(&take(&mut n), 53).pop().unwrap();
        ports.push(port);
        ids.push(be16(&query, 0));
        // Asked again, it is the same query, so that a slow answer counts.
        n.poll(t + 1100);
        assert_eq!(udp_out(&take(&mut n), 53), [(port, query)]);
        // Given up. Then the port is closed.
        for more in (2000..40_000).step_by(1000) {
            n.poll(t + more);
        }
        take(&mut n);
        know_peer(&mut n, t + 41_000);
        give(
            &mut n,
            eth(MAC, PEER_MAC, 0x800, &ip4(H4, US4, 17, &udp(&H4, &US4, 53, port, b"x"))),
        );
        n.poll(t + 41_001);
        let unreachable = |f: &&Vec<u8>| f[12..14] == [8, 0] && f[23] == 1 && f[34..36] == [3, 3];
        assert_eq!(take(&mut n).iter().filter(unreachable).count(), 1);
    }
    for all in [&mut ports, &mut ids] {
        all.sort();
        all.dedup();
        assert_eq!(all.len(), 4);
    }
}

#[test]
fn a_dns_answer_must_fit_the_question() {
    let mut n = host(false);
    know_peer(&mut n, 1);
    let q = n.d.start_query(&mut n.s, "host.example", DnsType::A).unwrap();
    n.poll(2);
    let (port, query) = udp_out(&take(&mut n), 53).pop().unwrap();
    let id = be16(&query, 0);
    let answer = |n: &mut Host, id: u16, question: &[u8]| {
        // "No such name".
        let mut b = id.to_be_bytes().to_vec();
        b.extend([0x81, 0x83, 0, 1, 0, 0, 0, 0, 0, 0]);
        b.extend(question);
        give(
            n,
            eth(MAC, PEER_MAC, 0x800, &ip4(H4, US4, 17, &udp(&H4, &US4, 53, port, &b))),
        );
        n.poll(3);
        n.d.get_query_result(q)
    };
    let mut other = query[12..].to_vec();
    other[1] ^= 1;
    assert_eq!(answer(&mut n, id, &[]), Err(GetQueryResultError::Pending));
    assert_eq!(answer(&mut n, id, &other), Err(GetQueryResultError::Pending));
    // Whoever cannot see the question has to guess its number.
    for bit in 0..16 {
        let wrong = id ^ 1 << bit;
        assert_eq!(answer(&mut n, wrong, &query[12..]), Err(GetQueryResultError::Pending));
    }
    assert_eq!(answer(&mut n, id, &query[12..]), Err(GetQueryResultError::Failed));
}

#[test]
fn a_question_about_somebody_else_teaches_nothing() {
    let mut n = host(false);
    n.poll(0);
    let i = n.i;
    let peer = std::net::Ipv6Addr::from(H6);
    let mut target = H6;
    target[15] ^= 0x55;
    let body = [&[135, 0, 0, 0, 0, 0, 0, 0][..], &target, &[1, 1], &PEER_MAC].concat();
    give(&mut n, icmp6(H6, ALL6, &body));
    n.poll(10);
    assert!(n.s.neighbor_cache().get(i, peer.into()).is_none());
}

#[test]
fn numbers_come_from_the_given_source() {
    use std::{cell::Cell, rc::Rc};
    let asked = Rc::new(Cell::new(0));
    let count = asked.clone();
    let mut n = Host::with_random(Box::new(move || {
        count.set(count.get() + 1);
        0x1234_0000 + count.get()
    }));
    n.poll(0);
    let discover = udp_out(&take(&mut n), 67).pop().unwrap().1;
    assert_eq!(discover[4..6], [0x12, 0x34]);
    let before = asked.get();
    n.dns("host.example", false);
    assert!(asked.get() >= before + 2, "an id and a port");
}

/// A lookup of the IPv4 address of `host.example`: its handle, the port and the query.
fn looking_up() -> (Host, DnsQueryHandle, u16, Vec<u8>) {
    let mut n = host(false);
    know_peer(&mut n, 1);
    let q = n.d.start_query(&mut n.s, "host.example", DnsType::A).unwrap();
    n.poll(2);
    let (port, query) = udp_out(&take(&mut n), 53).pop().unwrap();
    (n, q, port, query)
}

/// The server sends `b` to the port of the lookup.
fn from_dns(n: &mut Host, port: u16, b: &[u8]) {
    let udp = udp(&H4, &US4, 53, port, b);
    give(n, eth(MAC, PEER_MAC, 0x800, &ip4(H4, US4, 17, &udp)));
    n.poll(3);
}

/// "No such name": the number of the query, these flags, and the questions.
fn no_such_name(query: &[u8], flags: u16, questions: &[&[u8]]) -> Vec<u8> {
    let mut b = query[..2].to_vec();
    b.extend(flags.to_be_bytes());
    b.extend((questions.len() as u16).to_be_bytes());
    b.extend([0; 6]);
    b.extend(questions.concat());
    b
}

/// The flags of a response to an ordinary query, with the code for "no such name".
const NO_NAME: u16 = 0x8183;

/// Each of these answers fits the query but for one thing, and the lookup goes on.
fn not_an_answer(wrong: impl Fn(&[u8]) -> Vec<u8>) {
    let (mut n, q, port, query) = looking_up();
    from_dns(&mut n, port, &wrong(&query));
    assert_eq!(n.d.get_query_result(q), Err(GetQueryResultError::Pending));
    from_dns(&mut n, port, &no_such_name(&query, NO_NAME, &[&query[12..]]));
    assert_eq!(n.d.get_query_result(q), Err(GetQueryResultError::Failed));
}

#[test]
fn a_dns_answer_of_another_opcode_is_not_taken() {
    // Opcode 1 in place of 0.
    not_an_answer(|query| no_such_name(query, NO_NAME | 1 << 11, &[&query[12..]]));
}

#[test]
fn a_dns_message_that_is_no_response_is_not_taken() {
    not_an_answer(|query| no_such_name(query, NO_NAME & !0x8000, &[&query[12..]]));
}

#[test]
fn a_dns_answer_to_two_questions_is_not_taken() {
    not_an_answer(|query| no_such_name(query, NO_NAME, &[&query[12..], &query[12..]]));
}

#[test]
fn a_dns_answer_for_another_type_is_not_taken() {
    not_an_answer(|query| {
        // The same name, but the IPv6 address: type 28 in place of 1.
        let mut question = query[12..].to_vec();
        let at = question.len() - 3;
        question[at] = 28;
        no_such_name(query, NO_NAME, &[&question])
    });
}

#[test]
fn a_dns_record_about_another_name_is_not_taken() {
    // A record with an address, about the name of the question (a pointer to it) or
    // about "x.example".
    for (name, taken) in [(&b"\xc0\x0c"[..], true), (b"\x01x\x07example\0", false)] {
        let (mut n, q, port, query) = looking_up();
        let mut b = query[..2].to_vec();
        b.extend([0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0]);
        b.extend(&query[12..]);
        b.extend(name);
        // Type A, class IN, 60 s, four bytes.
        b.extend([0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 203, 0, 113, 5]);
        from_dns(&mut n, port, &b);
        let addresses = n.d.get_query_result(q).map(|a| a.len());
        assert_eq!(addresses, if taken { Ok(1) } else { Err(GetQueryResultError::Failed) });
    }
}

/// Changes one byte of the DHCP message in a frame and repairs the UDP checksum.
fn forge_dhcp(mut frame: Vec<u8>, at: usize, value: u8) -> Vec<u8> {
    // Ethernet, IPv4 and UDP headers: 14, 20 and 8 bytes.
    frame[42 + at] = value;
    let src: [u8; 4] = frame[26..30].try_into().unwrap();
    seal(&src, &[255; 4], 17, 6, &mut frame[34..]);
    frame
}

/// A client that has asked for the address of an offer: the answer that gives it.
fn requesting() -> (Host, Vec<u8>) {
    let mut n = host(true);
    n.poll(0);
    let discover = udp_out(&take(&mut n), 67).pop().unwrap().1;
    give(&mut n, dhcp(&discover, H4, 2, &lease_by(H4)));
    n.poll(10);
    (n, dhcp(&discover, H4, 5, &lease_by(H4)))
}

#[test]
fn a_dhcp_message_that_is_no_reply_is_not_taken() {
    let (mut n, ack) = requesting();
    // The opcode: 1 is a request, as a client sends it.
    give(&mut n, forge_dhcp(ack.clone(), 0, 1));
    n.poll(20);
    assert_eq!(router(&mut n), None);
    give(&mut n, ack);
    n.poll(30);
    assert_eq!(router(&mut n), Some(H4));
}

#[test]
fn a_dhcp_reply_for_another_card_is_not_taken() {
    let (mut n, ack) = requesting();
    // The last byte of the client's hardware address, at 28 to 33.
    give(&mut n, forge_dhcp(ack.clone(), 33, MAC[5] ^ 1));
    n.poll(20);
    assert_eq!(router(&mut n), None);
    give(&mut n, ack);
    n.poll(30);
    assert_eq!(router(&mut n), Some(H4));
}

/// The same frame as if a router had passed it on: the hop limit is 254.
fn routed(mut frame: Vec<u8>) -> Vec<u8> {
    // The eighth byte of the IPv6 header; no checksum covers it.
    frame[21] = 254;
    frame
}

#[test]
fn a_router_advertisement_from_another_link_is_not_taken() {
    let mut n = host(true);
    n.poll(0);
    let advert = router_advert(64, &[]);
    let configured = |n: &mut Host| n.addresses().iter().any(|a| a.contains("2001:db8"));
    give(&mut n, routed(advert.clone()));
    n.poll(10);
    assert!(!configured(&mut n));
    give(&mut n, advert);
    n.poll(20);
    assert!(configured(&mut n));
}

/// Of these frames, the ICMPv6 messages of this type.
fn icmp6_out(frames: &[Vec<u8>], kind: u8) -> usize {
    let icmp = |f: &&Vec<u8>| f[12..14] == [0x86, 0xdd] && f[20] == 58 && f[54] == kind;
    frames.iter().filter(icmp).count()
}

#[test]
fn a_neighbour_solicitation_from_another_link_is_not_answered() {
    let mut n = host(false);
    n.poll(0);
    let i = n.i;
    let peer = std::net::Ipv6Addr::from(H6);
    // Who has our address, and the asker's hardware address.
    let body = [&[135, 0, 0, 0, 0, 0, 0, 0][..], &US6, &[1, 1], &PEER_MAC].concat();
    let solicitation = icmp6(H6, US6, &body);
    take(&mut n);
    give(&mut n, routed(solicitation.clone()));
    n.poll(10);
    assert_eq!(icmp6_out(&take(&mut n), 136), 0);
    assert!(n.s.neighbor_cache().get(i, peer.into()).is_none());
    give(&mut n, solicitation);
    n.poll(20);
    assert_eq!(icmp6_out(&take(&mut n), 136), 1);
    assert!(n.s.neighbor_cache().get(i, peer.into()).is_some());
}

#[test]
fn a_neighbour_advertisement_from_another_link_is_not_taken() {
    let mut n = host(false);
    n.poll(0);
    assert!(n.connect(std::net::Ipv6Addr::from(H6).into(), 22, 0));
    n.poll(10);
    assert_eq!(icmp6_out(&take(&mut n), 135), 1);
    // The answer: solicited and override, and the hardware address.
    let body = [&[136, 0, 0, 0, 0x60, 0, 0, 0][..], &H6, &[2, 1], &PEER_MAC].concat();
    let advert = icmp6(H6, US6, &body);
    let syn = |n: &mut Host| take(n).iter().any(|f| f[12..14] == [0x86, 0xdd] && f[20] == 6);
    give(&mut n, routed(advert.clone()));
    n.poll(20);
    assert!(!syn(&mut n));
    give(&mut n, advert);
    n.poll(30);
    assert!(syn(&mut n));
}

#[test]
fn arp_from_another_network_is_not_taken() {
    let mut n = host(false);
    n.poll(0);
    let i = n.i;
    take(&mut n);
    for (sender, ours) in [([10, 0, 0, 1], false), (H4, true)] {
        give(&mut n, arp(1, PEER_MAC, sender, [0; 6], US4));
        n.poll(10);
        let replies = take(&mut n).iter().filter(|f| f[12..14] == [8, 6]).count();
        let known = n.s.neighbor_cache().get(i, std::net::Ipv4Addr::from(sender).into());
        assert_eq!((replies, known.is_some()), (usize::from(ours), ours), "{sender:?}");
    }
}
