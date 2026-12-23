//! Frames built by hand, without the code under test, and the wire they travel on.
#![allow(dead_code)]
use std::{cell::RefCell, collections::VecDeque, rc::Rc};

pub const MAC: [u8; 6] = [2, 0, 0, 0, 0, 1];
pub const PEER_MAC: [u8; 6] = [2, 0, 0, 0, 0, 9];
pub const TX_LIMIT: usize = 5000;

#[derive(Default)]
pub struct WireState {
    pub rx: VecDeque<Vec<u8>>,
    pub tx: Vec<Vec<u8>>,
    pub in_poll: usize,
    /// The cable is out.
    pub down: bool,
}
impl WireState {
    pub fn sent(&mut self, f: Vec<u8>) {
        self.in_poll += 1;
        if self.in_poll > TX_LIMIT {
            panic!("endless poll: {TX_LIMIT} frames sent in one call");
        }
        self.tx.push(f);
    }
}
pub type Wire = Rc<RefCell<WireState>>;

pub struct Rng(pub u64);
impl Rng {
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ z >> 30).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ z >> 27).wrapping_mul(0x94d049bb133111eb);
        z ^ z >> 31
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    pub fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
    pub fn pick<T: Copy>(&mut self, v: &[T]) -> T {
        v[self.below(v.len())]
    }
    pub fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
}

pub fn sum(parts: &[&[u8]]) -> u16 {
    let all: Vec<u8> = parts.concat();
    let mut s = 0u32;
    for c in all.chunks(2) {
        s += u32::from(c[0]) << 8 | u32::from(*c.get(1).unwrap_or(&0));
    }
    while s >> 16 != 0 {
        s = (s & 0xffff) + (s >> 16);
    }
    !(s as u16)
}
pub fn eth(dst: [u8; 6], src: [u8; 6], kind: u16, p: &[u8]) -> Vec<u8> {
    [&dst[..], &src, &kind.to_be_bytes(), p].concat()
}
pub fn ip4(src: [u8; 4], dst: [u8; 4], proto: u8, p: &[u8]) -> Vec<u8> {
    let mut h = vec![0x45, 0, 0, 0, 0, 1, 0x40, 0, 64, proto, 0, 0];
    h[2..4].copy_from_slice(&((20 + p.len()) as u16).to_be_bytes());
    h.extend(src);
    h.extend(dst);
    let c = sum(&[&h]);
    h[10..12].copy_from_slice(&c.to_be_bytes());
    h.extend(p);
    h
}
pub fn ip6(src: [u8; 16], dst: [u8; 16], proto: u8, hop: u8, p: &[u8]) -> Vec<u8> {
    let mut h = vec![0x60, 0, 0, 0];
    h.extend((p.len() as u16).to_be_bytes());
    h.extend([proto, hop]);
    h.extend(src);
    h.extend(dst);
    h.extend(p);
    h
}
/// An upper-layer checksum at `at` over an IPv4 or IPv6 pseudo header.
pub fn seal(src: &[u8], dst: &[u8], proto: u8, at: usize, p: &mut [u8]) {
    if p.len() < at + 2 {
        return;
    }
    p[at..at + 2].fill(0);
    let len = (p.len() as u32).to_be_bytes();
    let c = sum(&[src, dst, &len, &[0, 0, 0, proto], p]);
    p[at..at + 2].copy_from_slice(&c.to_be_bytes());
}
pub const SYN: u8 = 2;
pub const ACK: u8 = 16;
pub const FIN: u8 = 1;
pub const RST: u8 = 4;
pub const PSH: u8 = 8;
#[derive(Clone)]
pub struct Seg {
    pub sport: u16,
    pub dport: u16,
    pub seq: u32,
    pub ack: u32,
    pub flags: u8,
    pub win: u16,
    pub opts: Vec<u8>,
    pub data: Vec<u8>,
}
impl Seg {
    pub fn bytes(&self) -> Vec<u8> {
        let mut o = self.opts.clone();
        o.truncate(40);
        while o.len() % 4 != 0 {
            o.push(0);
        }
        let mut b = vec![];
        b.extend(self.sport.to_be_bytes());
        b.extend(self.dport.to_be_bytes());
        b.extend(self.seq.to_be_bytes());
        b.extend(self.ack.to_be_bytes());
        b.extend([((20 + o.len()) / 4 << 4) as u8, self.flags]);
        b.extend(self.win.to_be_bytes());
        b.extend([0; 4]);
        b.extend(o);
        b.extend(&self.data);
        b
    }
    pub fn parse(p: &[u8]) -> Option<Seg> {
        if p.len() < 20 {
            return None;
        }
        let h = usize::from(p[12] >> 4) * 4;
        let w = |i: usize| u32::from_be_bytes(p[i..i + 4].try_into().unwrap());
        Some(Seg {
            sport: (w(0) >> 16) as u16,
            dport: w(0) as u16,
            seq: w(4),
            ack: w(8),
            flags: p[13],
            win: (w(12)) as u16,
            opts: p.get(20..h)?.to_vec(),
            data: p.get(h..)?.to_vec(),
        })
    }
    pub fn wscale(&self) -> u8 {
        let mut o = &self.opts[..];
        while let [k, r @ ..] = o {
            match k {
                0 => break,
                1 => o = r,
                _ => {
                    let l = usize::from(*r.first().unwrap_or(&2)).max(2);
                    if *k == 3 {
                        return *r.get(1).unwrap_or(&0);
                    }
                    o = o.get(l..).unwrap_or(&[]);
                }
            }
        }
        0
    }
}
pub const H4: [u8; 4] = [192, 168, 69, 100];
pub const US4: [u8; 4] = [192, 168, 69, 1];
pub const H6: [u8; 16] = [0xfd, 0xaa, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0];
pub const US6: [u8; 16] = [0xfd, 0xaa, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
pub const LL6: [u8; 16] = [0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0];

pub fn tcp_frame(v6: bool, s: &Seg) -> Vec<u8> {
    let mut b = s.bytes();
    if v6 {
        seal(&H6, &US6, 6, 16, &mut b);
        eth(MAC, PEER_MAC, 0x86dd, &ip6(H6, US6, 6, 64, &b))
    } else {
        seal(&H4, &US4, 6, 16, &mut b);
        eth(MAC, PEER_MAC, 0x800, &ip4(H4, US4, 6, &b))
    }
}
pub fn udp(src: &[u8], dst: &[u8], sport: u16, dport: u16, d: &[u8]) -> Vec<u8> {
    let mut b = vec![];
    b.extend(sport.to_be_bytes());
    b.extend(dport.to_be_bytes());
    b.extend(((8 + d.len()) as u16).to_be_bytes());
    b.extend([0, 0]);
    b.extend(d);
    seal(src, dst, 17, 6, &mut b);
    b
}
pub fn arp(op: u8, smac: [u8; 6], sip: [u8; 4], tmac: [u8; 6], tip: [u8; 4]) -> Vec<u8> {
    let p = [&[0, 1, 8, 0, 6, 4, 0, op][..], &smac, &sip, &tmac, &tip].concat();
    eth(if op == 1 { [255; 6] } else { MAC }, smac, 0x806, &p)
}
pub fn icmp6(src: [u8; 16], dst: [u8; 16], b: &[u8]) -> Vec<u8> {
    let mut b = b.to_vec();
    seal(&src, &dst, 58, 2, &mut b);
    let m = if dst[0] == 0xff {
        [0x33, 0x33, dst[12], dst[13], dst[14], dst[15]]
    } else {
        MAC
    };
    eth(m, PEER_MAC, 0x86dd, &ip6(src, dst, 58, 255, &b))
}
pub const ALL6: [u8; 16] = [0xff, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
pub fn router_advert(prefix_len: u8, extra: &[u8]) -> Vec<u8> {
    let mut b = vec![
        134, 0, 0, 0, 64, 0, 7, 8, 0, 0, 0, 0, 0, 0, 0, 0, 3, 4, prefix_len, 0xc0, 0, 0, 0x1c, 0x20, 0, 0, 0x0e, 0x10,
        0, 0, 0, 0,
    ];
    b.extend([0x20, 1, 0xd, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    b.extend(extra);
    icmp6(LL6, ALL6, &b)
}
/// DHCP answer to `req` (the UDP payload of a DHCP request).
pub fn dhcp(req: &[u8], src: [u8; 4], kind: u8, opts: &[u8]) -> Vec<u8> {
    let mut b = vec![2, 1, 6, 0];
    b.extend(&req[4..8]);
    b.extend([0; 8]);
    b.extend(US4);
    b.extend(H4);
    b.extend([0; 4]);
    b.extend(MAC);
    b.extend([0; 10 + 192]);
    b.extend([99, 130, 83, 99, 53, 1, kind]);
    b.extend(opts);
    b.push(255);
    eth(
        MAC,
        PEER_MAC,
        0x800,
        &ip4(src, [255; 4], 17, &udp(&src, &[255; 4], 67, 68, &b)),
    )
}
pub fn lease(router: [u8; 4], secs: u32) -> Vec<u8> {
    let mut o = vec![54, 4];
    o.extend(H4);
    o.extend([51, 4]);
    o.extend(secs.to_be_bytes());
    o.extend([1, 4, 255, 255, 255, 0, 3, 4]);
    o.extend(router);
    o.extend([6, 4]);
    o.extend(H4);
    o
}
