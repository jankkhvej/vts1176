//! Broken and hostile packets against the whole stack.
//!
//! Known failures of this kind of stack are replayed one by one, with the number
//! of the smoltcp issue which reported them. Then random scenarios mix honest and
//! broken packets. A panic, an endless loop or wrong data fails the test. All is
//! repeatable: a scenario depends only on its number.
//!
//! `VTS_SCENARIOS=100000 cargo test --release -p vts-xarxa --test broken_packets`
//! runs more scenarios.

mod common;
use common::{frames::*, host::*};
use xarxa::{dns::GetQueryResultError, wire::DnsType};

/// What the scenarios reached, all together. Without this a mistake in the test
/// could leave the stack idle, and the test would still pass.
#[derive(Default, Debug)]
struct Seen {
    connected: u64,
    bytes: u64,
    leases: u64,
    closed: u64,
    frames: u64,
}

#[test]
fn random_scenarios() {
    let count = std::env::var("VTS_SCENARIOS").map_or(1500, |v| v.parse().expect("VTS_SCENARIOS: a number"));
    let mut seen = Seen::default();
    for seed in 1..=count {
        let run = std::panic::AssertUnwindSafe(|| scenario(seed, &mut seen));
        if let Err(e) = std::panic::catch_unwind(run) {
            eprintln!("scenario {seed} failed");
            std::panic::resume_unwind(e);
        }
    }
    println!("{count} scenarios: {seen:?}");
    assert!(
        seen.connected > count / 10 && seen.leases > count / 20 && seen.closed > count / 100,
        "{seen:?}"
    );
    assert!(seen.bytes > count * 100 && seen.frames > count, "{seen:?}");
}

/// Let DHCP run for 30 seconds with a server that answers from `src` and names
/// `router`, then send something off the link.
fn dhcp_run(src: [u8; 4], router: [u8; 4]) -> Host {
    let mut n = Host::new(setup(true, 4096, 4096));
    let mut p = Peer::new(false);
    let mut t = 0;
    while t < 30_000 {
        n.poll(t);
        for o in serve(&mut n, &mut p) {
            if let Out::Dhcp(req, k) = o {
                give(&mut n, dhcp(&req, src, if k == 1 { 2 } else { 5 }, &lease(router, 20)));
            }
        }
        t += 100;
    }
    n.connect([10, 9, 8, 7].into(), 22, 40000);
    for _ in 0..50 {
        n.poll(t);
        serve(&mut n, &mut p);
        t += 100;
    }
    n
}

/// smoltcp #1225: addresses in DHCP answers that are not unicast.
#[test]
fn dhcp_addresses() {
    let leased = |n: &mut Host| n.addresses().iter().any(|a| a.contains("192.168.69.1"));
    assert!(leased(&mut dhcp_run(H4, H4)));
    assert!(!leased(&mut dhcp_run([0; 4], H4)));
    for router in [[0; 4], [255; 4]] {
        let mut n = dhcp_run(H4, router);
        assert!(leased(&mut n));
        assert_eq!(n.s.routes().len(), 0);
    }
}

/// smoltcp #1265: prefix lengths in router advertisements.
#[test]
fn prefix_lengths() {
    for len in 0..=255 {
        let mut n = Host::new(setup(true, 4096, 4096));
        let mut p = Peer::new(false);
        for t in 0..100 {
            n.poll(t * 100);
            serve(&mut n, &mut p);
            if t % 10 == 2 {
                give(&mut n, router_advert(len, &[]));
            }
        }
        assert_eq!(
            n.addresses().len(),
            if len == 64 { 2 } else { 1 },
            "prefix length {len}"
        );
    }
}

/// Router advertisements from ever new routers with ever new prefixes must not
/// use up the memory.
#[test]
fn router_advertisement_flood() {
    let mut n = Host::new(setup(true, 4096, 4096));
    n.poll(0);
    for i in 0..5000u16 {
        // A prefix option like the one in `router_advert`, with another prefix.
        let mut option = vec![
            3, 4, 64, 0xc0, 0, 0, 0x1c, 0x20, 0, 0, 0x0e, 0x10, 0, 0, 0, 0, 0x20, 1, 0xd, 0xb8, 1, 0,
        ];
        option.extend(i.to_be_bytes());
        option.extend([0; 8]);
        let mut f = router_advert(64, &option);
        f[22 + 8..22 + 10].copy_from_slice(&i.to_be_bytes());
        let (src, dst): ([u8; 16], [u8; 16]) = (f[22..38].try_into().unwrap(), f[38..54].try_into().unwrap());
        seal(&src, &dst, 58, 2, &mut f[54..]);
        give(&mut n, f);
        n.poll(u32::from(i));
    }
    assert_eq!(n.addresses().len(), 1 + xarxa::config::SLAAC_PREFIX_COUNT);
    assert_eq!(n.s.routes().len(), xarxa::config::SLAAC_ROUTER_COUNT);
}

/// A router advertisement with the prefix 2001:db8:1:ID::/64 only.
fn prefix_advert(id: u16, valid: u32, preferred: u32) -> Vec<u8> {
    let mut b = vec![134, 0, 0, 0, 64, 0, 7, 8, 0, 0, 0, 0, 0, 0, 0, 0, 3, 4, 64, 0xc0];
    b.extend(valid.to_be_bytes());
    b.extend(preferred.to_be_bytes());
    b.extend([0, 0, 0, 0, 0x20, 1, 0xd, 0xb8, 0, 1]);
    b.extend(id.to_be_bytes());
    b.extend([0; 8]);
    icmp6(LL6, ALL6, &b)
}

/// A full prefix table makes room for a new prefix, and the old address goes.
#[test]
fn network_changes_its_prefixes() {
    let full = xarxa::config::SLAAC_PREFIX_COUNT as u16;
    // The first prefix is deprecated, or withdrawn just before the new one.
    for withdrawn in [false, true] {
        let mut n = Host::new(setup(true, 4096, 4096));
        n.poll(0);
        for id in 0..full {
            give(&mut n, prefix_advert(id, 7200, 3600));
        }
        n.poll(1);
        give(&mut n, prefix_advert(0, if withdrawn { 0 } else { 7200 }, 0));
        give(&mut n, prefix_advert(99, 7200, 3600));
        n.poll(2);
        let has = |n: &mut Host, id: u16| {
            let ip = std::net::Ipv6Addr::new(0x2001, 0xdb8, 1, id, 0, 0xff, 0xfe00, 1);
            n.s.iface(n.i)
                .ip_addrs()
                .iter()
                .any(|a| a.cidr.address().to_string() == ip.to_string())
        };
        assert!(
            has(&mut n, 1) && has(&mut n, 99) && !has(&mut n, 0),
            "{:?}",
            n.addresses()
        );
        assert_eq!(n.addresses().len(), 1 + usize::from(full));
    }
}

/// Full IPv6 tables leave room for the address and the route from DHCP.
#[test]
fn dhcp_with_full_ipv6_tables() {
    let mut n = Host::new(setup(true, 4096, 4096));
    let mut p = Peer::new(false);
    n.poll(0);
    for id in 0..100u16 {
        let mut f = prefix_advert(id, 7200, 3600);
        f[30..32].copy_from_slice(&id.to_be_bytes());
        let (src, dst): ([u8; 16], [u8; 16]) = (f[22..38].try_into().unwrap(), f[38..54].try_into().unwrap());
        seal(&src, &dst, 58, 2, &mut f[54..]);
        give(&mut n, f);
    }
    for t in 1..300 {
        n.poll(t * 100);
        for o in serve(&mut n, &mut p) {
            if let Out::Dhcp(req, k) = o {
                give(&mut n, dhcp(&req, H4, if k == 1 { 2 } else { 5 }, &lease(H4, 3600)));
            }
        }
    }
    assert!(
        n.addresses().iter().any(|a| a.contains("192.168.69.1")),
        "{:?}",
        n.addresses()
    );
    assert!(n.s.routes().default_ipv4_route().is_some());
    assert_eq!(n.s.routes().len(), 1 + xarxa::config::SLAAC_ROUTER_COUNT);
}

/// smoltcp #1256: a neighbor discovery option of length 0.
#[test]
fn zero_length_option() {
    let mut n = Host::new(setup(true, 4096, 4096));
    n.poll(0);
    give(&mut n, na(LL6, 0));
    give(&mut n, router_advert(64, &[1, 0, 0, 0, 0, 0, 0, 0]));
    n.poll(1);
    assert_eq!(n.addresses().len(), 1);
}

/// smoltcp #1266: the last data and the FIN, with the peer's window shut.
#[test]
fn fin_with_shut_window() {
    for close_at in [0u32, 100, 900, 1100] {
        for win in [0u16, 1] {
            let mut n = Host::new(setup(false, 4096, 4096));
            let mut p = Peer::new(false);
            let mut t = open(&mut n, &mut p, &[]);
            let mut a = p.seg(ACK, b"");
            a.win = win;
            give(&mut n, p.frame(&a));
            n.poll(t);
            n.send(b"x");
            let mut closed = false;
            let start = t;
            while t < 60_000 {
                n.poll(t);
                if t >= start + close_at && !closed {
                    n.close();
                    closed = true;
                }
                let k = serve(&mut n, &mut p).len();
                assert!(k <= 2, "{k} frames in one poll");
                if k > 0 {
                    let mut a = p.seg(ACK, b"");
                    a.win = 0;
                    give(&mut n, p.frame(&a));
                }
                t += 50;
            }
        }
    }
}

/// smoltcp #1266: a full receive buffer, then a FIN, then segments about half of
/// the sequence space away.
#[test]
fn full_buffer_and_far_segments() {
    for rx in [100usize, 1000, 4096] {
        for d in -3i64..=3 {
            for len in [0usize, 1, 10] {
                for flags in [ACK, ACK | FIN, ACK | RST] {
                    let mut n = Host::new(setup(false, rx, 4096));
                    let mut p = Peer::new(false);
                    let t = open(&mut n, &mut p, &[]);
                    for c in vec![7u8; rx].chunks(1000) {
                        let s = p.seg(ACK, c);
                        give(&mut n, p.frame(&s));
                        p.snd = p.snd.wrapping_add(c.len() as u32);
                    }
                    let s = p.seg(ACK | FIN, b"");
                    give(&mut n, p.frame(&s));
                    for base in [p.snd, p.snd.wrapping_add(1), p.edge] {
                        let mut s = p.seg(flags, &vec![1; len]);
                        s.seq = base.wrapping_add((1i64 << 31).wrapping_add(d) as u32);
                        give(&mut n, p.frame(&s));
                    }
                    n.poll(t + 1);
                    n.poll(t + 500);
                    let mut b = vec![0; 2 * rx];
                    let k = n.recv(&mut b);
                    assert_eq!(k, rx);
                    assert!(b[..k].iter().all(|x| *x == 7));
                }
            }
        }
    }
}

/// smoltcp #1261: segments about half of the sequence space away, while
/// connecting, connected and closing.
#[test]
fn far_segments() {
    for state in 0..3 {
        for d in -2i64..=2 {
            for flags in [ACK, SYN | ACK, RST | ACK, RST, FIN | ACK, SYN] {
                for len in [0usize, 5] {
                    let mut n = Host::new(setup(false, 4096, 4096));
                    let mut p = Peer::new(false);
                    let t = if state == 0 {
                        n.poll(0);
                        n.connect(target(false), 22, 40000);
                        for t in 1..4 {
                            n.poll(t);
                            serve(&mut n, &mut p);
                        }
                        5
                    } else {
                        open(&mut n, &mut p, WS)
                    };
                    if state == 2 {
                        n.close();
                        n.poll(t);
                        serve(&mut n, &mut p);
                    }
                    for base in [p.snd, p.edge] {
                        for da in [0u32, 1 << 31, 1 << 30] {
                            let mut s = p.seg(flags, &vec![1; len]);
                            s.seq = base.wrapping_add((1i64 << 31).wrapping_add(d) as u32);
                            s.ack = s.ack.wrapping_add(da);
                            give(&mut n, p.frame(&s));
                        }
                    }
                    n.poll(t + 1);
                    n.poll(t + 300);
                    n.poll(t + 3000);
                    assert_eq!(n.recv(&mut [0; 100]), 0);
                }
            }
        }
    }
}

/// smoltcp #1227: a peer that fills the first window, with buffers above 64 KB.
#[test]
fn first_window() {
    for rx in [65_535usize, 100_000, 200_000] {
        let mut n = Host::new(setup(false, rx, 4096));
        let mut p = Peer::new(false);
        let t = open(&mut n, &mut p, WS);
        let mut sent = 0;
        while sent < 400_000 {
            let c: Vec<u8> = (0..1400).map(|i| ((sent + i) % 251) as u8).collect();
            let s = p.seg(ACK, &c);
            give(&mut n, p.frame(&s));
            p.snd = p.snd.wrapping_add(1400);
            sent += 1400;
        }
        n.poll(t + 1);
        let mut b = vec![0; 500_000];
        let k = n.recv(&mut b);
        assert!(k > 0 && k <= rx, "{k} bytes read");
        assert!(b[..k].iter().enumerate().all(|(i, v)| *v == (i % 251) as u8));
    }
}

/// Start a DNS query and return its packet and its port.
fn ask(n: &mut Host) -> (xarxa::dns::DnsQueryHandle, Vec<u8>, u16) {
    let q = n.d.start_query(&mut n.s, "host.example", DnsType::A).unwrap();
    let mut p = Peer::new(false);
    for t in 1..10 {
        n.poll(t);
        for o in serve(n, &mut p) {
            if let Out::Dns(d, port, false) = o {
                return (q, d, port);
            }
        }
    }
    panic!("no DNS query sent")
}
/// Answer the question `d` with one record of type `kind`.
fn answer(d: &[u8], kind: u8, data: &[u8]) -> Vec<u8> {
    let mut d = d.to_vec();
    d[2] = 0x81;
    d[3] = 0x80;
    d[7] = 1;
    d.extend([0xc0, 12, 0, kind, 0, 1, 0, 0, 0, 9, 0, data.len() as u8]);
    d.extend(data);
    d
}
fn dns_frame(src: [u8; 4], sport: u16, port: u16, d: &[u8]) -> Vec<u8> {
    eth(
        MAC,
        PEER_MAC,
        0x800,
        &ip4(src, US4, 17, &udp(&src, &US4, sport, port, d)),
    )
}

/// Only the DNS server we asked may answer, from the DNS port.
#[test]
fn dns_answer_from_elsewhere() {
    let mut n = Host::new(setup(false, 4096, 4096));
    let (q, d, port) = ask(&mut n);
    let a = answer(&d, 1, &[10, 1, 1, 1]);
    for (src, sport) in [([192, 168, 69, 7], 5353), ([192, 168, 69, 7], 53), (H4, 5353)] {
        give(&mut n, dns_frame(src, sport, port, &a));
        n.poll(20);
        assert_eq!(
            n.d.get_query_result(q),
            Err(GetQueryResultError::Pending),
            "{src:?}:{sport}"
        );
    }
    give(&mut n, dns_frame(H4, 53, port, &a));
    n.poll(21);
    assert_eq!(n.d.get_query_result(q).unwrap().len(), 1);
}

/// An answer with a broken alias is dropped, and the query is repeated as it was.
#[test]
fn dns_broken_alias() {
    let mut n = Host::new(setup(false, 4096, 4096));
    let (q, d, port) = ask(&mut n);
    // A label that runs past the end of the packet.
    give(
        &mut n,
        dns_frame(H4, 53, port, &answer(&d, 5, &[3, b'a', b'b', b'c', 60, b'x'])),
    );
    n.poll(20);
    assert_eq!(n.d.get_query_result(q), Err(GetQueryResultError::Pending));
    let mut p = Peer::new(false);
    n.poll(2000);
    let again = serve(&mut n, &mut p)
        .into_iter()
        .find_map(|o| if let Out::Dns(d, _, _) = o { Some(d) } else { None });
    assert_eq!(again.expect("no second query"), d);
}

/// The other end, as far as a test needs it.
struct Peer {
    v6: bool,
    snd: u32,
    rcv: u32,
    edge: u32,
    scale: u8,
    sport: u16,
    port: u16,
    up: bool,
    last: Option<Seg>,
}
impl Peer {
    fn new(v6: bool) -> Self {
        Peer {
            v6,
            snd: 1000,
            rcv: 0,
            edge: 0,
            scale: 0,
            sport: 22,
            port: 0,
            up: false,
            last: None,
        }
    }
    fn seg(&self, flags: u8, data: &[u8]) -> Seg {
        Seg {
            sport: self.sport,
            dport: self.port,
            seq: self.snd,
            ack: self.rcv,
            flags,
            win: 60000,
            opts: vec![],
            data: data.to_vec(),
        }
    }
    fn frame(&self, s: &Seg) -> Vec<u8> {
        tcp_frame(self.v6, s)
    }
    /// Learn from a TCP segment the stack sent.
    fn see(&mut self, s: Seg) {
        self.port = s.dport.max(1);
        self.port = s.sport;
        if s.flags & SYN != 0 {
            self.scale = s.wscale();
            self.rcv = s.seq.wrapping_add(1);
            self.up = false;
            self.edge = u32::from(s.win);
        } else {
            let end = s.seq.wrapping_add(s.data.len() as u32 + u32::from(s.flags & FIN));
            if (end.wrapping_sub(self.rcv) as i32) > 0 {
                self.rcv = end;
            }
            if s.flags & ACK != 0 {
                self.edge = s.ack.wrapping_add(u32::from(s.win) << self.scale.min(14));
            }
        }
        self.last = Some(s);
    }
}
enum Out {
    Arp([u8; 4]),
    Ns([u8; 16]),
    Dhcp(Vec<u8>, u8),
    Dns(Vec<u8>, u16, bool),
    Tcp(Seg, bool),
    Other,
}
fn classify(f: &[u8]) -> Out {
    let be = |i: usize| u16::from_be_bytes([f[i], f[i + 1]]);
    if f.len() < 34 {
        return Out::Other;
    }
    match be(12) {
        0x806 if f.len() >= 42 && be(20) == 1 => Out::Arp(f[38..42].try_into().unwrap()),
        0x800 => match f[23] {
            6 => Seg::parse(&f[34..14 + usize::from(be(16))]).map_or(Out::Other, |s| Out::Tcp(s, false)),
            17 if be(36) == 67 => {
                let p = f[42..].to_vec();
                let mut o = 240;
                let mut k = 0;
                while o + 2 < p.len() && p[o] != 255 {
                    if p[o] == 0 {
                        o += 1;
                        continue;
                    }
                    if p[o] == 53 {
                        k = p[o + 2];
                    }
                    o += 2 + usize::from(p[o + 1]);
                }
                Out::Dhcp(p, k)
            }
            17 if be(36) == 53 => Out::Dns(f[42..].to_vec(), be(34), false),
            _ => Out::Other,
        },
        0x86dd if f.len() >= 58 => match f[20] {
            6 => Seg::parse(&f[54..]).map_or(Out::Other, |s| Out::Tcp(s, true)),
            58 if f[54] == 135 && f.len() >= 78 => Out::Ns(f[62..78].try_into().unwrap()),
            _ => Out::Other,
        },
        _ => Out::Other,
    }
}
fn na(target: [u8; 16], len: u8) -> Vec<u8> {
    let mut b = vec![136, 0, 0, 0, 0x60, 0, 0, 0];
    b.extend(target);
    b.extend([2, len]);
    b.extend(PEER_MAC);
    icmp6(target, US6, &b)
}
/// Answer address questions and learn from TCP, honestly.
fn serve(n: &mut Host, p: &mut Peer) -> Vec<Out> {
    let w = n.wire();
    let tx = std::mem::take(&mut w.borrow_mut().tx);
    let mut rest = vec![];
    for f in tx {
        match classify(&f) {
            Out::Arp(ip) => w.borrow_mut().rx.push_back(arp(2, PEER_MAC, ip, MAC, US4)),
            Out::Ns(t) if t != US6 => w.borrow_mut().rx.push_back(na(t, 1)),
            Out::Tcp(s, v6) if v6 == p.v6 => {
                p.see(s.clone());
                rest.push(Out::Tcp(s, v6));
            }
            o => rest.push(o),
        }
    }
    rest
}
fn setup(auto: bool, rx: usize, tx: usize) -> Setup {
    Setup {
        mac: MAC,
        host: 1,
        auto,
        rx,
        tx,
        seed: 42,
    }
}
fn give(n: &mut Host, f: Vec<u8>) {
    n.wire().borrow_mut().rx.push_back(f);
}
fn target(v6: bool) -> std::net::IpAddr {
    if v6 { H6.into() } else { H4.into() }
}
/// Connect and finish the handshake; returns the time.
fn open(n: &mut Host, p: &mut Peer, opts: &[u8]) -> u32 {
    n.poll(0);
    assert!(n.connect(target(p.v6), 22, 40000), "test: connect refused");
    for t in 1..4 {
        n.poll(t);
        serve(n, p);
    }
    let mut s = p.seg(SYN | ACK, b"");
    s.opts = opts.to_vec();
    give(n, p.frame(&s));
    p.snd = p.snd.wrapping_add(1);
    p.up = true;
    n.poll(5);
    serve(n, p);
    assert!(n.may_recv(), "test: not connected");
    5
}
const WS: &[u8] = &[2, 4, 5, 180, 3, 3, 7, 0];

fn special(r: &mut Rng, base: u32) -> u32 {
    let d = r.pick(&[
        0u32,
        0,
        0,
        1,
        u32::MAX,
        2,
        100,
        1460,
        65535,
        1 << 30,
        (1 << 31) - 1,
        1 << 31,
        (1 << 31) + 1,
        0xffff_ff00,
    ]);
    if r.chance(5) {
        r.next() as u32
    } else {
        base.wrapping_add(d)
    }
}
fn spoil(r: &mut Rng, b: &mut Vec<u8>) {
    for _ in 0..1 + r.below(3) {
        if b.is_empty() {
            return;
        }
        let i = r.below(b.len());
        match r.below(5) {
            0 => b[i] ^= 1 << r.below(8),
            1 => b[i] = r.pick(&[0, 1, 127, 128, 255]),
            2 => b[i] = r.next() as u8,
            3 => b.truncate(i),
            _ => {
                let x = b[i];
                b.insert(i, x);
            }
        }
    }
}
/// Spoil a frame somewhere, usually mending the checksums so it gets further.
fn spoil_frame(r: &mut Rng, f: &mut Vec<u8>) {
    let from = r.pick(&[14usize, 34, 42, 54, 58]).min(f.len());
    let mut tail = f.split_off(from);
    spoil(r, &mut tail);
    f.extend(tail);
    if r.chance(90) && f.len() > 34 {
        if f[12..14] == [8, 0] {
            f[24..26].fill(0);
            let h = (usize::from(f[14] & 15) * 4).clamp(20, f.len() - 14);
            let c = sum(&[&f[14..14 + h]]);
            f[24..26].copy_from_slice(&c.to_be_bytes());
            let (s, d): (Vec<u8>, Vec<u8>) = (f[26..30].to_vec(), f[30..34].to_vec());
            let pr = f[23];
            let total = (usize::from(u16::from_be_bytes([f[16], f[17]])) + 14).min(f.len());
            if total > 14 + h {
                let l4 = &mut f[14 + h..total];
                match pr {
                    6 => seal(&s, &d, 6, 16, l4),
                    17 => seal(&s, &d, 17, 6, l4),
                    1 if l4.len() >= 4 => {
                        l4[2..4].fill(0);
                        let c = sum(&[l4]);
                        l4[2..4].copy_from_slice(&c.to_be_bytes());
                    }
                    _ => {}
                }
            }
        } else if f[12..14] == [0x86, 0xdd] && f.len() > 54 {
            let (s, d): (Vec<u8>, Vec<u8>) = (f[22..38].to_vec(), f[38..54].to_vec());
            let pr = f[20];
            let l4 = &mut f[54..];
            match pr {
                6 => seal(&s, &d, 6, 16, l4),
                17 => seal(&s, &d, 17, 6, l4),
                58 => seal(&s, &d, 58, 2, l4),
                _ => {}
            }
        }
    }
}
fn bad_ip(r: &mut Rng) -> [u8; 4] {
    r.pick(&[
        H4,
        H4,
        US4,
        [0; 4],
        [255; 4],
        [224, 0, 0, 1],
        [127, 0, 0, 1],
        [192, 168, 69, 255],
        [10, 1, 2, 3],
        [240, 0, 0, 1],
    ])
}

fn scenario(seed: u64, seen: &mut Seen) {
    let mut r = Rng(seed);
    let auto = r.chance(40);
    let mut c = setup(
        auto,
        r.pick(&[1, 100, 4096, 65535, 65536, 200_000]),
        r.pick(&[1, 100, 4096, 65536]),
    );
    c.seed = seed;
    let mut n = Host::new(c);
    n.s.iface(n.i).set_dad(r.chance(50));
    let mut p = Peer::new(r.chance(40));
    p.snd = r.next() as u32;
    let (mut was, mut leased, mut shut) = (false, false, false);
    let honest = r.pick(&[50, 80, 95]);
    let mut t = 0u32;
    let mut buf = vec![0; 300_000];
    let mut local = 40000;
    for _ in 0..40 + r.below(160) {
        n.poll(t);
        let tx = {
            let w = n.wire();
            let x = std::mem::take(&mut w.borrow_mut().tx);
            x
        };
        let mut q: Vec<Vec<u8>> = vec![];
        seen.frames += tx.len() as u64;
        if !was && n.may_recv() {
            was = true;
            seen.connected += 1;
        }
        if was && !shut && n.active() && !n.may_recv() {
            shut = true;
            seen.closed += 1;
        }
        if auto && !leased && n.addresses().iter().any(|a| a.contains("192.168.69.1")) {
            leased = true;
            seen.leases += 1;
        }
        for f in tx.iter().take(50) {
            match classify(f) {
                Out::Arp(ip) if r.chance(95) => q.push(arp(
                    2,
                    PEER_MAC,
                    if r.chance(95) { ip } else { bad_ip(&mut r) },
                    MAC,
                    US4,
                )),
                // A probe for an address of the host itself is seldom answered.
                Out::Ns(x) if x != US6 && r.chance(if f[22..38] == [0; 16] { 5 } else { 95 }) => q.push(na(x, 1)),
                Out::Dhcp(req, k) if r.chance(80) => {
                    let good = r.chance(honest);
                    let src = if good { H4 } else { bad_ip(&mut r) };
                    let router = if good { H4 } else { bad_ip(&mut r) };
                    let mut o = lease(router, r.pick(&[0, 1, 20, 3600, u32::MAX]));
                    if !good {
                        spoil(&mut r, &mut o);
                    }
                    let kind = if good {
                        if k == 1 { 2 } else { 5 }
                    } else {
                        r.pick(&[2, 5, 6])
                    };
                    q.push(dhcp(&req, src, kind, &o));
                }
                Out::Dns(mut d, port, _) if r.chance(90) && d.len() > 12 => {
                    d[2] = 0x81;
                    d[3] = 0x80;
                    d[7] = r.pick(&[0, 1, 2, 5]);
                    for _ in 0..d[7] {
                        d.extend([
                            0xc0,
                            r.pick(&[12, 12, 0, 40, 255]),
                            0,
                            r.pick(&[1, 5, 28]),
                            0,
                            1,
                            0,
                            0,
                            0,
                            9,
                            0,
                            4,
                            10,
                            1,
                            1,
                            1,
                        ]);
                    }
                    if !r.chance(honest) {
                        spoil(&mut r, &mut d);
                    }
                    q.push(eth(
                        MAC,
                        PEER_MAC,
                        0x800,
                        &ip4(H4, US4, 17, &udp(&H4, &US4, 53, port, &d)),
                    ));
                }
                Out::Tcp(s, v6) if v6 == p.v6 => {
                    let syn = s.flags & SYN != 0;
                    p.see(s);
                    if syn && r.chance(90) {
                        let mut a = p.seg(SYN | ACK, b"");
                        a.win = r.pick(&[0, 1, 1000, 65535]);
                        a.opts = if r.chance(70) {
                            vec![2, 4, 5, 180, 3, 3, r.pick(&[0, 7, 14, 15, 255]), 4, 2, 0]
                        } else {
                            r.bytes(12)
                        };
                        if r.chance(10) {
                            a.opts = vec![2, 4, 0, r.pick(&[0, 1, 40])];
                        }
                        q.push(p.frame(&a));
                        p.snd = p.snd.wrapping_add(1);
                        p.up = true;
                    }
                }
                _ => {}
            }
        }
        for _ in 0..r.below(4) {
            let f = match r.below(20) {
                0..=6 => {
                    let k = r.pick(&[0, 0, 1, 100, 1400]);
                    let mut s = p.seg(ACK, &r.bytes(k));
                    if r.chance(15) {
                        s.flags |= FIN;
                    }
                    s.win = r.pick(&[0, 1, 1000, 60000, 65535]);
                    let f = p.frame(&s);
                    p.snd = p.snd.wrapping_add(k as u32 + u32::from(s.flags & FIN));
                    f
                }
                7..=11 => {
                    let k = r.pick(&[0, 1, 7, 1400]);
                    let mut s = p.seg(
                        r.pick(&[ACK, ACK | FIN, RST, RST | ACK, SYN, SYN | ACK, 0, 255, ACK | PSH]),
                        &r.bytes(k),
                    );
                    let b = if r.chance(50) { p.snd } else { p.edge };
                    s.seq = special(&mut r, b);
                    if r.chance(50) {
                        s.ack = special(&mut r, p.rcv);
                    }
                    s.win = r.next() as u16;
                    if r.chance(30) {
                        let k = r.below(41);
                        s.opts = r.bytes(k);
                    }
                    p.frame(&s)
                }
                12 => {
                    let mut f = arp(
                        r.pick(&[1, 2, 0, 9]),
                        r.pick(&[PEER_MAC, [255; 6], [0; 6], MAC]),
                        bad_ip(&mut r),
                        MAC,
                        bad_ip(&mut r),
                    );
                    if r.chance(30) {
                        spoil_frame(&mut r, &mut f);
                    }
                    f
                }
                13 => {
                    let mut x = vec![r.pick(&[1, 2, 3, 5]), r.pick(&[0, 1, 0]), 0, 0, 0, 0, 0, 0];
                    x.extend([1, 1]);
                    x.extend(r.pick(&[[0u8; 6], [255; 6]]));
                    if r.chance(50) {
                        x.extend([r.pick(&[25, 25, 14]), r.pick(&[3, 3, 5, 2, 1, 0]), 0, 0, 0, 0]);
                        x.extend([r.pick(&[0, 1, 255]), r.pick(&[0, 9])]);
                        x.extend(r.pick(&[H6, LL6, [0; 16], ALL6]));
                    }
                    let mut f = router_advert(r.pick(&[64, 64, 0, 1, 63, 65, 127, 128, 129, 255]), &x);
                    if r.chance(40) {
                        spoil_frame(&mut r, &mut f);
                    }
                    f
                }
                14 => {
                    let mut b = vec![r.pick(&[128, 133, 135, 136, 137, 1, 2, 3, 4, 130, 143]), 0, 0, 0];
                    let k = r.below(80);
                    b.extend(r.bytes(k));
                    if r.chance(50) && b.len() >= 24 {
                        b[8..24].copy_from_slice(&US6);
                    }
                    let own = [0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xfe, 0, 0, 1];
                    if r.chance(30) && b.len() >= 24 {
                        b[8..24].copy_from_slice(&own);
                    }
                    let solicited = [0xff, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0xff, 0, 0, 1];
                    let to = r.pick(&[US6, ALL6, solicited]);
                    icmp6(r.pick(&[H6, LL6, [0; 16], ALL6, US6]), to, &b)
                }
                15 => {
                    let mut b = vec![r.pick(&[0, 3, 8, 11, 12]), r.below(5) as u8, 0, 0, 0, 0, 0, 0];
                    b[6..].copy_from_slice(&r.pick(&[0u16, 0, 68, 576, 1280, 1400, 1500, 65535]).to_be_bytes());
                    b.extend(tx.last().map_or(vec![], |f| f[14.min(f.len())..].to_vec()));
                    if tx.last().is_some_and(|f| f[12] == 0x86) && r.chance(80) {
                        b[0] = 2;
                        b[1] = 0;
                        q.push(icmp6(r.pick(&[H6, LL6]), US6, &b[..b.len().min(1240)]));
                        continue;
                    }
                    b.truncate(600);
                    let c = sum(&[&b]);
                    b[2..4].copy_from_slice(&c.to_be_bytes());
                    eth(
                        MAC,
                        PEER_MAC,
                        0x800,
                        &ip4(bad_ip(&mut r), if r.chance(80) { US4 } else { bad_ip(&mut r) }, 1, &b),
                    )
                }
                16 => {
                    let k = r.below(300);
                    let sp = r.pick(&[53, 67, 68, 1000, 5353]);
                    let dp = r.pick(&[68, 53, 546, 40000, 0]);
                    let (s, d) = (bad_ip(&mut r), r.pick(&[US4, [255; 4]]));
                    eth(MAC, PEER_MAC, 0x800, &ip4(s, d, 17, &udp(&s, &d, sp, dp, &r.bytes(k))))
                }
                17 => {
                    let k = r.below(1500);
                    let mut f = eth(MAC, PEER_MAC, r.pick(&[0x800, 0x86dd, 0x806]), &r.bytes(k));
                    if k > 0 {
                        f[14] = r.pick(&[0x45, 0x60, 0x4f, 0x40]);
                    }
                    f
                }
                _ => {
                    let k = r.below(50);
                    let s = p.seg(ACK, &r.bytes(k));
                    let mut f = p.frame(&s);
                    spoil_frame(&mut r, &mut f);
                    f
                }
            };
            q.push(f);
        }
        for mut f in q {
            if r.chance(2) {
                spoil_frame(&mut r, &mut f);
            }
            f.truncate(1514);
            if r.chance(97) {
                if r.chance(3) {
                    give(&mut n, f.clone());
                }
                give(&mut n, f);
            }
        }
        match r.below(12) {
            0..=2 => {
                if !n.active() {
                    local += 1;
                    p.up = false;
                    let to = if r.chance(10) {
                        bad_ip(&mut r).into()
                    } else {
                        target(p.v6)
                    };
                    n.connect(to, 22, local);
                }
            }
            3 | 4 => {
                let k = r.pick(&[1, 10, 3000]);
                n.send(&buf[..k].to_vec());
            }
            5..=7 => {
                let k = r.pick(&[1, 100, 300_000]);
                let k = n.recv(&mut buf[..k]);
                seen.bytes += k as u64;
            }
            8 => {
                if r.chance(30) {
                    n.close()
                }
            }
            9 => {
                if r.chance(10) {
                    n.abort()
                }
            }
            10 => {
                let v6 = r.chance(50);
                if r.chance(20) {
                    n.dns("host.example.com", v6)
                }
            }
            _ => {}
        }
        t = t.wrapping_add(r.pick(&[0, 1, 1, 10, 100, 300, 1000, 5000, 60_000]));
    }
}
