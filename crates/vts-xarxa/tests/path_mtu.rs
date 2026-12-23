//! Path MTU discovery (RFC 1191, RFC 8201): a TCP connection through a router that
//! takes only small packets, and forged messages from such a router.
#[path = "common/mod.rs"]
mod common;
use common::{frames::*, host::*};

const ISS: u32 = 1000;

/// A server behind a router. Both answer at once.
struct Path {
    n: Host,
    v6: bool,
    port: u16,
    /// What the router takes, and what it says it takes.
    mtu: usize,
    says: usize,
    /// How much too long it says a packet was.
    adds: usize,
    /// The next octet the server expects, and what it got.
    next: u32,
    got: Vec<u8>,
    /// Lengths of the data packets the kernel sent, and the last one.
    sizes: Vec<usize>,
    last: Vec<u8>,
    dropped: usize,
    time: u32,
}

impl Path {
    fn new(v6: bool) -> Path {
        let n = Host::new(Setup {
            mac: MAC,
            host: 1,
            auto: false,
            rx: 4096,
            tx: 65536,
            seed: 42,
        });
        let mut p = Path {
            n,
            v6,
            port: 0,
            mtu: 1500,
            says: 1500,
            adds: 0,
            next: 0,
            got: vec![],
            sizes: vec![],
            last: vec![],
            dropped: 0,
            time: 0,
        };
        p.n.poll(0);
        let to: std::net::IpAddr = if v6 { H6.into() } else { H4.into() };
        assert!(p.n.connect(to, 22, 40000));
        p.run(20);
        assert!(p.n.may_recv(), "not connected");
        p
    }

    fn give(&mut self, f: Vec<u8>) {
        self.n.wire().borrow_mut().rx.push_back(f);
    }

    fn reply(&mut self, flags: u8) {
        let s = Seg {
            sport: 22,
            dport: self.port,
            seq: if flags & SYN != 0 { ISS } else { ISS + 1 },
            ack: self.next,
            flags,
            win: 60000,
            opts: if flags & SYN != 0 { vec![2, 4, 5, 180] } else { vec![] },
            data: vec![],
        };
        self.give(tcp_frame(self.v6, &s));
    }

    /// A router says that `packet` was too big.
    fn too_big(&mut self, mtu: usize, packet: &[u8]) {
        let mtu = (mtu as u32).to_be_bytes();
        let quote = &packet[..packet.len().min(100)];
        let f = if self.v6 {
            icmp6(H6, US6, &[&[2, 0, 0, 0][..], &mtu, quote].concat())
        } else {
            let mut b = [&[3, 4, 0, 0, 0, 0][..], &mtu[2..], quote].concat();
            let c = sum(&[&b]);
            b[2..4].copy_from_slice(&c.to_be_bytes());
            eth(MAC, PEER_MAC, 0x0800, &ip4(H4, US4, 1, &b))
        };
        self.give(f);
    }

    fn run(&mut self, ms: u32) {
        for _ in 0..ms {
            self.time += 1;
            self.n.poll(self.time);
            let wire = self.n.wire();
            let frames = std::mem::take(&mut wire.borrow_mut().tx);
            for f in frames {
                self.frame(&f);
            }
        }
    }

    fn frame(&mut self, f: &[u8]) {
        let packet = &f[14..];
        let header = match (f[12], f[13]) {
            (8, 6) if f[21] == 1 => {
                self.give(arp(2, PEER_MAC, H4, MAC, US4));
                return;
            }
            (8, 0) if f[23] == 6 && !self.v6 => 20,
            (0x86, _) if f[20] == 6 && self.v6 => 40,
            (0x86, _) if f[20] == 58 && f[54] == 135 && f[62..78] == H6 => {
                let b = [&[136, 0, 0, 0, 0x60, 0, 0, 0][..], &H6, &[2, 1], &PEER_MAC].concat();
                self.give(icmp6(H6, US6, &b));
                return;
            }
            _ => return,
        };
        let s = Seg::parse(&packet[header..]).unwrap();
        if s.flags & SYN != 0 {
            self.port = s.sport;
            self.next = s.seq.wrapping_add(1);
            assert_eq!(s.opts[..4], if self.v6 { [2, 4, 5, 160] } else { [2, 4, 5, 180] });
            self.reply(SYN | ACK);
            return;
        }
        if s.data.is_empty() {
            return;
        }
        self.sizes.push(packet.len());
        self.last = packet.to_vec();
        if packet.len() > self.mtu {
            self.dropped += 1;
            let mut packet = packet.to_vec();
            if !self.v6 {
                let len = (packet.len() + self.adds) as u16;
                packet[2..4].copy_from_slice(&len.to_be_bytes());
            }
            self.too_big(self.says, &packet);
            return;
        }
        // What comes out of order is thrown away.
        let old = self.next.wrapping_sub(s.seq) as usize;
        if old <= s.data.len() {
            self.got.extend(&s.data[old..]);
            self.next = s.seq.wrapping_add(s.data.len() as u32);
        }
        self.reply(ACK);
    }

    /// Send `len` octets and check that they arrive within `ms`.
    fn transfer(&mut self, len: usize, ms: u32) {
        let data: Vec<u8> = (0..len).map(|i| (i * 7 % 251) as u8).collect();
        self.got.clear();
        self.sizes.clear();
        self.dropped = 0;
        assert_eq!(self.n.send(&data), len);
        self.run(ms);
        assert!(self.got == data, "{} of {len} octets arrived", self.got.len());
    }

    fn largest(&self) -> usize {
        *self.sizes.iter().max().unwrap()
    }
}

#[test]
fn full_size_without_a_small_link() {
    for v6 in [false, true] {
        let mut p = Path::new(v6);
        p.transfer(20000, 100);
        assert_eq!((p.largest(), p.dropped), (1500, 0));
    }
}

#[test]
fn a_smaller_link_and_then_a_smaller_one() {
    for v6 in [false, true] {
        let mut p = Path::new(v6);
        for mtu in [1400, 1300] {
            (p.mtu, p.says) = (mtu, mtu);
            // Well before a retransmission timer could run out (1 s).
            p.transfer(20000, 200);
            assert!(p.dropped > 0);
            p.transfer(20000, 200);
            assert_eq!((p.largest(), p.dropped), (mtu, 0));
        }
    }
}

#[test]
fn an_old_router_does_not_say_what_it_takes() {
    // Some count the header twice.
    for adds in [0, 20] {
        // A full packet, or one that is only a little smaller.
        for first in [20000, 1450] {
            let mut p = Path::new(false);
            (p.mtu, p.says, p.adds) = (1200, 0, adds);
            p.transfer(first, 300);
            p.transfer(20000, 200);
            assert_eq!((p.largest(), p.dropped), (1006, 0), "{adds} {first}");
        }
    }
}

#[test]
fn a_larger_size_is_tried_after_ten_minutes() {
    for v6 in [false, true] {
        let mut p = Path::new(v6);
        (p.mtu, p.says) = (1300, 1300);
        p.transfer(20000, 200);
        (p.mtu, p.says) = (1500, 1500);
        p.run(590_000);
        p.transfer(5000, 200);
        assert_eq!(p.largest(), 1300);
        p.run(20_000);
        p.transfer(5000, 200);
        assert_eq!((p.largest(), p.dropped), (1500, 0));
    }
}

#[test]
fn forged_messages() {
    for v6 in [false, true] {
        let mut p = Path::new(v6);
        let ports = if v6 { 40 } else { 20 };
        p.transfer(20000, 200);

        // About a packet that was acknowledged already, and one never sent.
        let mut packet = p.last.clone();
        p.too_big(1300, &packet);
        packet[ports + 4..ports + 8].copy_from_slice(&p.next.wrapping_add(50_000).to_be_bytes());
        p.too_big(1300, &packet);
        // About one that could be in flight next, but is not.
        packet[ports + 4..ports + 8].copy_from_slice(&p.next.to_be_bytes());
        p.too_big(1300, &packet);
        p.transfer(20000, 200);
        assert_eq!(p.largest(), 1500);

        // Data in flight: the router keeps silent, so that nothing is acknowledged.
        for says in [1500, 9000, 65535, if v6 { 1279 } else { 1500 }] {
            (p.mtu, p.says) = (100, says);
            p.got.clear();
            p.n.send(&[1; 1460]);
            p.run(20);
            (p.mtu, p.says) = (1500, 1500);
            p.run(5000);
            p.transfer(5000, 200);
            assert_eq!(p.largest(), 1500, "it said {says}");
        }

        // The least that can be asked for.
        (p.mtu, p.says) = (1400, if v6 { 1280 } else { 68 });
        p.transfer(20000, 300);
        p.transfer(20000, 300);
        assert_eq!(p.largest(), if v6 { 1280 } else { 576 });
    }
}

#[test]
fn only_news_makes_the_kernel_send_again() {
    for v6 in [false, true] {
        let mut p = Path::new(v6);
        // Nothing gets through, and nobody says so.
        p.mtu = 0;
        p.says = 65535;
        p.n.send(&[1; 1400]);
        p.run(5);
        assert_eq!(p.sizes.len(), 1);
        let packet = p.last.clone();
        // It would have fitted.
        p.too_big(packet.len(), &packet);
        p.run(5);
        assert_eq!(p.sizes.len(), 1);
        // Sent again once. The small rest waits for an answer (Nagle's algorithm).
        for _ in 0..3 {
            p.too_big(1300, &packet);
            p.run(5);
            assert_eq!(p.sizes[1..], [1300]);
        }
    }
}
