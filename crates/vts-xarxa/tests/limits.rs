//! A flood of packets that ask for an answer gets a limited number of them.
#[path = "common/mod.rs"]
mod common;
use common::{frames::*, host::*};

/// One packet of every kind that is answered without a socket.
fn requests() -> Vec<Vec<u8>> {
    let mut echo = vec![8, 0, 0, 0, 0, 1, 0, 1, 1, 2, 3, 4];
    let c = sum(&[&echo]);
    echo[2..4].copy_from_slice(&c.to_be_bytes());
    let syn = Seg {
        sport: 4000,
        dport: 81,
        seq: 1,
        ack: 0,
        flags: SYN,
        win: 1000,
        opts: vec![],
        data: vec![],
    };
    let mut group = [0xff, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0xff, 0, 0, 0];
    group[13..].copy_from_slice(&US6[13..]);
    let ask = [&[135, 0, 0, 0, 0, 0, 0, 0][..], &US6, &[1, 1], &PEER_MAC].concat();
    vec![
        // First, so that the others can be answered right away.
        arp(1, PEER_MAC, H4, [0; 6], US4),
        icmp6(H6, group, &ask),
        eth(MAC, PEER_MAC, 0x0800, &ip4(H4, US4, 1, &echo)),
        icmp6(H6, US6, &[128, 0, 0, 0, 0, 1, 0, 1, 1, 2, 3, 4]),
        eth(
            MAC,
            PEER_MAC,
            0x0800,
            &ip4(H4, US4, 17, &udp(&H4, &US4, 5000, 82, b"x")),
        ),
        eth(
            MAC,
            PEER_MAC,
            0x86dd,
            &ip6(H6, US6, 17, 64, &udp(&H6, &US6, 5000, 82, b"x")),
        ),
        tcp_frame(false, &syn),
        tcp_frame(true, &syn),
    ]
}

/// Which limit an answer falls under: echo, error, neighbor, reset.
fn kind(f: &[u8]) -> Option<usize> {
    match (f[12], f[13]) {
        (8, 6) => (f[21] == 2).then_some(2),
        (8, 0) => match (f[23], f[34]) {
            (1, 0) => Some(0),
            (1, 3) => Some(1),
            (6, _) => (f[47] & RST != 0).then_some(3),
            _ => None,
        },
        _ => match (f[20], f[54]) {
            (58, 129) => Some(0),
            (58, 1) => Some(1),
            (58, 136) => Some(2),
            (6, _) => (f[67] & RST != 0).then_some(3),
            _ => None,
        },
    }
}

fn host() -> Host {
    let mut n = Host::new(Setup {
        mac: MAC,
        host: 1,
        auto: false,
        rx: 4096,
        tx: 4096,
        seed: 7,
    });
    n.poll(1000);
    n.wire().borrow_mut().tx.clear();
    n
}

fn answers(n: &mut Host) -> [usize; 4] {
    let mut count = [0; 4];
    for f in std::mem::take(&mut n.wire().borrow_mut().tx) {
        if let Some(k) = kind(&f) {
            count[k] += 1;
        }
    }
    count
}

#[test]
fn single_requests_are_all_answered() {
    let mut n = host();
    n.wire().borrow_mut().rx.extend(requests());
    n.poll(1010);
    assert_eq!(answers(&mut n), [2; 4]);
}

#[test]
fn a_flood_gets_ten_answers_a_second_of_each_kind() {
    let mut n = host();
    let mut first = [0; 4];
    // 200 of each a second, for 10 s.
    for t in (1005..=11000).step_by(5) {
        n.wire().borrow_mut().rx.extend(requests());
        n.poll(t);
        if t == 1050 {
            first = answers(&mut n);
        }
    }
    assert_eq!(first, [10; 4], "the burst");
    for count in answers(&mut n) {
        assert!((99..=100).contains(&count), "{count} answers in 10 s after the burst");
    }
}
