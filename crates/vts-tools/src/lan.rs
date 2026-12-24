//! A small network for a kernel in QEMU: a DHCP and DNS server and an IPv6 router that also
//! ping.
//!
//! QEMU sends each Ethernet frame as one UDP datagram on the loopback interface
//! (`-netdev dgram`), so nothing leaves this computer. Every frame from the kernel is
//! checked: lengths, and the checksums of IPv4, ICMP, ICMPv6 and UDP.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::Result;

type Mac = [u8; 6];

/// The name in the DNS.
pub const NAME: &str = "host.example";
/// Addresses for documentation (RFC 5737).
const SERVER: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);
const KERNEL: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 15);
const NAMED: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 77);
/// The same for IPv6 (RFC 3849).
pub const PREFIX: [u8; 8] = [0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0];
/// Of addresses that count on one link only.
pub const LINK_LOCAL: [u8; 8] = [0xfe, 0x80, 0, 0, 0, 0, 0, 0];
const ROUTER: Ipv6Addr = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1);
const SERVER6: Ipv6Addr = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1);
const NAMED6: Ipv6Addr = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0x77);
const ALL_HOSTS: Ipv6Addr = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 1);

const SERVER_MAC: Mac = [2, 0, 0, 0, 0, 1];
const IPV4: u16 = 0x0800;
const ARP: u16 = 0x0806;
const IPV6: u16 = 0x86dd;

/// Bytes in a ping. With 22 the reply is a multiple of 64 bytes, a full USB packet; 1472 fill
/// the largest frame.
const PING_SIZES: [u16; 8] = [0, 1, 22, 56, 470, 1000, 1471, 1472];
const PING6_SIZES: [u16; 8] = [0, 1, 2, 56, 450, 1000, 1451, 1452];

/// A network for the kernel in QEMU, with DHCP, a router and someone who sends pings.
pub struct Lan {
    /// For QEMU: the network `lan`.
    pub netdev: String,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    seen: Mutex<Seen>,
}

/// What the network knows about the kernel.
#[derive(Default)]
struct Seen {
    errors: Vec<String>,
    /// Known when it has an address from DHCP.
    mac: Option<Mac>,
    /// Sizes of pings that were answered.
    answered: HashSet<u16>,
    answered6: HashSet<u16>,
    /// Groups that it has reported, when it asked whether anyone has an address, and the
    /// addresses that it has answered for.
    groups: HashSet<Ipv6Addr>,
    probed: HashMap<Ipv6Addr, Instant>,
    found: HashSet<Ipv6Addr>,
}

impl Lan {
    /// The network runs from now on, in a thread of its own.
    pub fn new() -> Result<Lan> {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        socket.set_read_timeout(Some(Duration::from_millis(50)))?;
        // A free port for QEMU's side.
        let qemu = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?.local_addr()?;
        let netdev = format!(
            "dgram,id=lan,local.type=inet,local.host=127.0.0.1,local.port={},\
             remote.type=inet,remote.host=127.0.0.1,remote.port={}",
            qemu.port(),
            socket.local_addr()?.port(),
        );
        let shared = Arc::new(Shared::default());
        let thread = {
            let shared = Arc::clone(&shared);
            thread::spawn(move || serve(&socket, qemu, &shared))
        };
        Ok(Lan {
            netdev,
            shared,
            thread: Some(thread),
        })
    }

    /// End the network. An error says what went wrong on it.
    pub fn finish(&mut self) -> Result<()> {
        self.stop();
        let seen = self
            .shared
            .seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(error) = seen.errors.first() {
            return Err(format!("good frames, got: {error}").into());
        }
        let silent = PING_SIZES
            .iter()
            .filter(|s| !seen.answered.contains(s))
            .map(u16::to_string);
        let silent6 = PING6_SIZES
            .iter()
            .filter(|s| !seen.answered6.contains(s))
            .map(|s| format!("{s} (IPv6)"));
        let silent: Vec<String> = silent.chain(silent6).collect();
        if silent.is_empty() {
            Ok(())
        } else {
            Err(format!("answers to pings of {} bytes", silent.join(", ")).into())
        }
    }

    /// What the kernel makes of its hardware address.
    pub fn address6(&self, prefix: [u8; 8]) -> Ipv6Addr {
        let seen = self
            .shared
            .seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        address6(prefix, seen.mac.unwrap_or_default())
    }

    fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            let mut seen = self
                .shared
                .seen
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            seen.errors.push("a panic in the network's thread".into());
        }
    }
}

impl Drop for Lan {
    fn drop(&mut self) {
        self.stop();
    }
}

fn serve(socket: &UdpSocket, qemu: SocketAddr, shared: &Shared) {
    // An error means that QEMU is not up yet, or gone.
    let send = |frame: Vec<u8>| drop(socket.send_to(&frame, qemu));
    let mut next_ping = Instant::now();
    let mut count = 0_u16;
    let mut buffer = [0; 2000];
    while !shared.stop.load(Ordering::Relaxed) {
        let received = socket.recv(&mut buffer);
        let mut seen = shared.seen.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(mac) = seen.mac
            && Instant::now() >= next_ping
        {
            // The kernel answers 10 a second.
            next_ping = Instant::now() + Duration::from_millis(250);
            let turn = usize::from(count) % PING_SIZES.len();
            send(ping(mac, PING_SIZES[turn], count));
            send(seen.ping6(mac, PING6_SIZES[turn], count));
            count = count.wrapping_add(1);
        }
        let Ok(length) = received else { continue };
        let frame = &buffer[..length];
        match seen.receive(frame, Instant::now()) {
            Ok(answers) => answers.into_iter().for_each(send),
            Err(Bad(what)) => {
                let start = frame.iter().take(80).fold(String::new(), |mut hex, b| {
                    let _ = write!(hex, "{b:02x}");
                    hex
                });
                seen.errors.push(format!("{what} in {start}"));
            }
        }
    }
}

/// What is wrong with a frame.
#[derive(Debug, PartialEq, Eq)]
struct Bad(String);

type Answers = std::result::Result<Vec<Vec<u8>>, Bad>;

fn must(good: bool, what: &str) -> std::result::Result<(), Bad> {
    if good { Ok(()) } else { Err(Bad(what.into())) }
}

/// Bytes at a place in a frame.
fn part<const N: usize>(data: &[u8], at: usize) -> std::result::Result<[u8; N], Bad> {
    let part = data.get(at..).and_then(|rest| rest.first_chunk());
    part.copied()
        .ok_or_else(|| Bad("a frame that is too short".into()))
}

fn number(data: &[u8], at: usize) -> std::result::Result<u16, Bad> {
    part(data, at).map(u16::from_be_bytes)
}

fn from(data: &[u8], at: usize) -> std::result::Result<&[u8], Bad> {
    data.get(at..)
        .ok_or_else(|| Bad("a frame that is too short".into()))
}

impl Seen {
    /// Look at a frame and answer it.
    fn receive(&mut self, frame: &[u8], now: Instant) -> Answers {
        must(
            (60..=1514).contains(&frame.len()),
            &format!("length {}", frame.len()),
        )?;
        match number(frame, 12)? {
            ARP => arp(part(frame, 6)?, &frame[14..42]),
            IPV4 => self.ipv4(frame),
            IPV6 => self.ipv6(frame, now),
            _ => Ok(vec![]),
        }
    }

    fn ipv4(&mut self, frame: &[u8]) -> Answers {
        let end = 14 + usize::from(number(frame, 16)?);
        must(
            frame[14] == 0x45 && (34..=frame.len()).contains(&end),
            "IPv4 length",
        )?;
        let (head, payload) = frame[14..end].split_at(20);
        must(checksum(&[head]) == 0, "IPv4 checksum")?;
        must(
            frame[end..].iter().all(|b| *b == 0),
            "zeros after the packet",
        )?;
        let mac = part(frame, 6)?;
        let (src, dst) = (
            Ipv4Addr::from(part::<4>(head, 12)?),
            Ipv4Addr::from(part::<4>(head, 16)?),
        );
        match head[9] {
            1 => {
                must(checksum(&[payload]) == 0, "ICMP checksum")?;
                if part::<1>(payload, 0)? == [0] {
                    self.answered.insert(echo(payload)?);
                }
                Ok(vec![])
            }
            17 => {
                must(udp_sum(src, dst, payload) == 0, "UDP checksum")?;
                let data = from(payload, 8)?;
                match number(payload, 2)? {
                    67 => self.dhcp(mac, data),
                    53 if dst == SERVER => dns(mac, src, number(payload, 0)?, data),
                    _ => Ok(vec![]),
                }
            }
            _ => Ok(vec![]),
        }
    }

    fn dhcp(&mut self, mac: Mac, request: &[u8]) -> Answers {
        must(
            part(request, 0)? == [1, 1, 6, 0] && part(request, 28)? == mac,
            "DHCP header",
        )?;
        must(part(request, 236)? == [99, 130, 83, 99], "DHCP cookie")?;
        let (mut kind, mut asked, mut at) = (0, part(request, 12)?, 240);
        loop {
            let [code] = part(request, at)?;
            if code == 255 {
                break;
            }
            let [length] = part(request, at + 1)?;
            match code {
                53 => [kind] = part(request, at + 2)?,
                50 => asked = part(request, at + 2)?,
                _ => {}
            }
            at += 2 + usize::from(length);
        }
        must(matches!(kind, 1 | 3), &format!("DHCP message {kind}"))?;
        must(
            kind == 1 || Ipv4Addr::from(asked) == KERNEL,
            "DHCP address asked for",
        )?;

        let mut answer = vec![2, 1, 6, 0];
        answer.extend(part::<4>(request, 4)?);
        answer.extend([0; 8]);
        answer.extend(KERNEL.octets());
        answer.extend([0; 8]);
        answer.extend(mac);
        answer.extend([0; 10 + 192]);
        answer.extend(part::<4>(request, 236)?);
        let (offer, ack) = (2, 5);
        let server = SERVER.octets();
        let options: [(u8, &[u8]); 6] = [
            (53, &[if kind == 1 { offer } else { ack }]),
            (54, &server),
            // The lease in seconds, and the netmask.
            (51, &[0, 0, 0x0e, 0x10]),
            (1, &[255, 255, 255, 0]),
            (3, &server),
            (6, &server),
        ];
        for (code, value) in options {
            answer.extend([code, value.len() as u8]);
            answer.extend(value);
        }
        answer.push(255);
        if kind == 3 {
            self.mac = Some(mac);
        }
        Ok(vec![frame(mac, IPV4, &udp(KERNEL, 67, 68, &answer))])
    }

    fn ipv6(&mut self, whole: &[u8], now: Instant) -> Answers {
        let end = 54 + usize::from(number(whole, 18)?);
        must(whole[14] >> 4 == 6 && end <= whole.len(), "IPv6 length")?;
        must(
            whole[end..].iter().all(|b| *b == 0),
            "zeros after the packet",
        )?;
        let mac: Mac = part(whole, 6)?;
        let (src, dst) = (
            Ipv6Addr::from(part::<16>(whole, 22)?),
            Ipv6Addr::from(part::<16>(whole, 38)?),
        );
        let mut packet = &whole[54..end];
        must(
            !dst.is_multicast() || part(whole, 0)? == group_mac(dst),
            "hardware address of a group",
        )?;
        if whole[20] == 0 {
            // A router alert in front of a group report.
            must(
                part(packet, 0)? == [0x3a, 0, 5, 2, 0, 0, 1, 0],
                "router alert",
            )?;
            packet = &packet[8..];
        } else {
            must(whole[20] == 58, &format!("IPv6 protocol {}", whole[20]))?;
        }
        must(icmp6_sum(src, dst, packet) == 0, "ICMPv6 checksum")?;
        if !src.is_unspecified() {
            let checked = self
                .probed
                .get(&src)
                .is_some_and(|probe| now - *probe > Duration::from_millis(900));
            must(checked, &format!("{src} used before it was checked"))?;
        }
        let [kind] = part(packet, 0)?;
        let own_address = |code: u8| [&[code, 1][..], &mac].concat();
        match kind {
            143 => {
                for record in from(packet, 8)?.chunks(20) {
                    self.groups.insert(Ipv6Addr::from(part::<16>(record, 4)?));
                }
            }
            133 => {
                let good = src.is_unicast_link_local() && from(packet, 8)? == own_address(1);
                must(good, "router solicitation")?;
                return Ok(vec![advertisement()]);
            }
            135 => return self.solicited(mac, src, dst, packet, now),
            136 => {
                must(
                    from(packet, 24)? == own_address(2),
                    "neighbour advertisement",
                )?;
                self.found.insert(Ipv6Addr::from(part::<16>(packet, 8)?));
            }
            129 => {
                self.answered6.insert(echo(packet)?);
            }
            _ => {}
        }
        Ok(vec![])
    }

    /// The kernel asks who has an address.
    fn solicited(
        &mut self,
        mac: Mac,
        src: Ipv6Addr,
        dst: Ipv6Addr,
        packet: &[u8],
        now: Instant,
    ) -> Answers {
        let target = Ipv6Addr::from(part::<16>(packet, 8)?);
        if src.is_unspecified() {
            // Is it free? The group must be known to a switch by now.
            must(
                dst == solicited_node(target) && self.groups.contains(&dst),
                "group of a probe",
            )?;
            must(
                part(packet, 24)? == [0x0e, 1] && packet.len() == 32,
                "options of a probe",
            )?;
            self.probed.insert(target, now);
            return Ok(vec![]);
        }
        if target != SERVER6 && target != ROUTER {
            return Ok(vec![]);
        }
        let answer = [
            &[136, 0, 0, 0, 0xe0, 0, 0, 0][..],
            &target.octets(),
            &[2, 1],
            &SERVER_MAC,
        ]
        .concat();
        Ok(vec![frame(mac, IPV6, &icmp6(target, src, answer))])
    }

    fn ping6(&self, mac: Mac, size: u16, number: u16) -> Vec<u8> {
        let address = address6(PREFIX, mac);
        if !self.found.contains(&address) {
            // Who has it? This goes to its group, so it must be in the filter.
            let to = solicited_node(address);
            let ask = [
                &[135, 0, 0, 0, 0, 0, 0, 0][..],
                &address.octets(),
                &[1, 1],
                &SERVER_MAC,
            ]
            .concat();
            return frame(group_mac(to), IPV6, &icmp6(SERVER6, to, ask));
        }
        frame(
            mac,
            IPV6,
            &icmp6(SERVER6, address, echo_request(128, size, number)),
        )
    }
}

fn arp(mac: Mac, packet: &[u8]) -> Answers {
    must(part(packet, 0)? == [0, 1, 8, 0, 6, 4], "ARP header")?;
    if packet[7] != 1 || packet[24..28] != SERVER.octets() {
        return Ok(vec![]);
    }
    let answer = [
        &packet[..7],
        &[2],
        &SERVER_MAC,
        &SERVER.octets(),
        &packet[8..18],
    ]
    .concat();
    Ok(vec![frame(mac, ARP, &answer)])
}

fn dns(mac: Mac, src: Ipv4Addr, port: u16, query: &[u8]) -> Answers {
    let mut asked = vec![1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in NAME.split('.') {
        asked.push(label.len() as u8);
        asked.extend(label.bytes());
    }
    asked.push(0);
    let rest = from(query, 2)?.strip_prefix(&asked[..]);
    let (kind, address) = match rest {
        Some([0, 1, 0, 1]) => (1, NAMED.octets().to_vec()),
        Some([0, 28, 0, 1]) => (28, NAMED6.octets().to_vec()),
        _ => return Err(Bad("DNS query".into())),
    };
    let mut answer = [
        &query[..2],
        &[0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0],
        &query[12..],
    ]
    .concat();
    // The name is the one of the question; for 60 seconds.
    answer.extend([
        0xc0,
        0x0c,
        0,
        kind,
        0,
        1,
        0,
        0,
        0,
        60,
        0,
        address.len() as u8,
    ]);
    answer.extend(address);
    Ok(vec![frame(mac, IPV4, &udp(src, 53, port, &answer))])
}

/// Of the router: one prefix and a DNS server.
fn advertisement() -> Vec<u8> {
    let words = |words: &[u32]| {
        words
            .iter()
            .flat_map(|w| w.to_be_bytes())
            .collect::<Vec<u8>>()
    };
    let packet = [
        &[134, 0, 0, 0, 64, 0, 0x07, 0x08][..],
        &[0; 8],
        &[1, 1],
        &SERVER_MAC,
        &[3, 4, 64, 0xc0],
        &words(&[7200, 3600, 0]),
        &PREFIX,
        &[0; 8],
        &[25, 3, 0, 0],
        &words(&[1800]),
        &SERVER6.octets(),
    ]
    .concat();
    frame(
        group_mac(ALL_HOSTS),
        IPV6,
        &icmp6(ROUTER, ALL_HOSTS, packet),
    )
}

fn ping(mac: Mac, size: u16, number: u16) -> Vec<u8> {
    let mut packet = echo_request(8, size, number);
    let sum = checksum(&[&packet]);
    packet[2..4].copy_from_slice(&sum.to_be_bytes());
    frame(mac, IPV4, &ipv4(KERNEL, 1, &packet))
}

/// Without its checksum. The size is also the identifier.
fn echo_request(kind: u8, size: u16, number: u16) -> Vec<u8> {
    [
        &[kind, 0, 0, 0][..],
        &size.to_be_bytes(),
        &number.to_be_bytes(),
        &ping_data(size),
    ]
    .concat()
}

/// The size of the ping that this answers, with the right data.
fn echo(packet: &[u8]) -> std::result::Result<u16, Bad> {
    let size = number(packet, 4)?;
    must(
        from(packet, 8)? == ping_data(size),
        &format!("ping of {size}"),
    )?;
    Ok(size)
}

fn ping_data(size: u16) -> Vec<u8> {
    (0..size)
        .map(|i| ((u32::from(i) + u32::from(size)) % 251) as u8)
        .collect()
}

fn frame(dst: Mac, kind: u16, payload: &[u8]) -> Vec<u8> {
    let mut frame = [&dst[..], &SERVER_MAC, &kind.to_be_bytes(), payload].concat();
    frame.resize(frame.len().max(60), 0);
    frame
}

/// The sum of the internet protocols over several pieces, each but the last of even length.
fn checksum(pieces: &[&[u8]]) -> u16 {
    let mut sum = 0_u32;
    for piece in pieces {
        for pair in piece.chunks(2) {
            sum += u32::from(pair[0]) << 8 | u32::from(*pair.get(1).unwrap_or(&0));
        }
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

/// A packet from the server.
fn ipv4(dst: Ipv4Addr, protocol: u8, payload: &[u8]) -> Vec<u8> {
    let mut head = vec![0x45, 0];
    head.extend((20 + payload.len() as u16).to_be_bytes());
    head.extend([0, 0, 0, 0, 64, protocol, 0, 0]);
    head.extend(SERVER.octets());
    head.extend(dst.octets());
    let sum = checksum(&[&head]);
    head[10..12].copy_from_slice(&sum.to_be_bytes());
    head.extend(payload);
    head
}

fn udp(dst: Ipv4Addr, sport: u16, dport: u16, data: &[u8]) -> Vec<u8> {
    let length = 8 + data.len() as u16;
    let mut packet = [sport, dport, length, 0]
        .iter()
        .flat_map(|n| n.to_be_bytes())
        .collect::<Vec<u8>>();
    packet.extend(data);
    let sum = match udp_sum(SERVER, dst, &packet) {
        // 0 means that there is none.
        0 => 0xffff,
        sum => sum,
    };
    packet[6..8].copy_from_slice(&sum.to_be_bytes());
    ipv4(dst, 17, &packet)
}

fn udp_sum(src: Ipv4Addr, dst: Ipv4Addr, packet: &[u8]) -> u16 {
    checksum(&[
        &src.octets(),
        &dst.octets(),
        &[0, 17],
        &(packet.len() as u16).to_be_bytes(),
        packet,
    ])
}

fn icmp6(src: Ipv6Addr, dst: Ipv6Addr, mut packet: Vec<u8>) -> Vec<u8> {
    let sum = icmp6_sum(src, dst, &packet);
    packet[2..4].copy_from_slice(&sum.to_be_bytes());
    let length = (packet.len() as u16).to_be_bytes();
    [
        &[0x60, 0, 0, 0][..],
        &length,
        &[58, 255],
        &src.octets(),
        &dst.octets(),
        &packet,
    ]
    .concat()
}

fn icmp6_sum(src: Ipv6Addr, dst: Ipv6Addr, packet: &[u8]) -> u16 {
    checksum(&[
        &src.octets(),
        &dst.octets(),
        &(packet.len() as u32).to_be_bytes(),
        &[0, 0, 0, 58],
        packet,
    ])
}

fn address6(prefix: [u8; 8], mac: Mac) -> Ipv6Addr {
    let [a, b, c, d, e, f] = mac;
    let mut address = [0; 16];
    address[..8].copy_from_slice(&prefix);
    address[8..].copy_from_slice(&[a ^ 2, b, c, 0xff, 0xfe, d, e, f]);
    address.into()
}

fn solicited_node(address: Ipv6Addr) -> Ipv6Addr {
    let [.., a, b, c] = address.octets();
    Ipv6Addr::from([0xff, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0xff, a, b, c])
}

fn group_mac(group: Ipv6Addr) -> Mac {
    let [.., a, b, c, d] = group.octets();
    [0x33, 0x33, a, b, c, d]
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAC: Mac = [0x52, 0x54, 0, 0x12, 0x34, 0x56];

    /// A frame from the kernel.
    fn sent(dst: Mac, kind: u16, payload: &[u8]) -> Vec<u8> {
        let mut frame = frame(dst, kind, payload);
        frame[6..12].copy_from_slice(&MAC);
        frame
    }

    /// The answer to a ping.
    fn pong(size: u16) -> Vec<u8> {
        let mut packet = echo_request(0, size, 1);
        let sum = checksum(&[&packet]);
        packet[2..4].copy_from_slice(&sum.to_be_bytes());
        sent(SERVER_MAC, IPV4, &ipv4(SERVER, 1, &packet))
    }

    fn dhcp(kind: u8, asked: Ipv4Addr) -> Vec<u8> {
        let mut request = vec![0; 240];
        request[..4].copy_from_slice(&[1, 1, 6, 0]);
        request[28..34].copy_from_slice(&MAC);
        request[236..].copy_from_slice(&[99, 130, 83, 99]);
        request.extend([53, 1, kind, 50, 4]);
        request.extend(asked.octets());
        request.push(255);
        sent([0xff; 6], IPV4, &udp(Ipv4Addr::BROADCAST, 68, 67, &request))
    }

    #[test]
    fn checksum_of_a_known_header() {
        let head = [
            0x45, 0, 0, 0x73, 0, 0, 0x40, 0, 0x40, 0x11, 0, 0, 0xc0, 0xa8, 0, 1, 0xc0, 0xa8, 0,
            0xc7,
        ];
        assert_eq!(checksum(&[&head]), 0xb861);
        assert_eq!(checksum(&[&[1]]), !0x0100);
    }

    #[test]
    fn pings_are_counted_only_when_right() {
        let now = Instant::now();
        let mut seen = Seen::default();
        let good = pong(56);
        assert_eq!(seen.receive(&good, now), Ok(vec![]));
        assert_eq!(seen.answered, HashSet::from([56]));
        // Any changed byte of the packet's sums and data.
        for at in 14..98 {
            let mut bad = good.clone();
            bad[at] ^= 1;
            assert!(Seen::default().receive(&bad, now).is_err(), "byte {at}");
        }
        // Something after the packet, and frames of a wrong length.
        let mut bad = pong(1);
        *bad.last_mut().unwrap() = 1;
        assert!(seen.receive(&bad, now).is_err());
        assert!(seen.receive(&good[..59], now).is_err());
        assert!(seen.receive(&[0; 1515], now).is_err());
    }

    #[test]
    fn an_address_from_dhcp() {
        let now = Instant::now();
        let mut seen = Seen::default();
        assert_eq!(seen.receive(&dhcp(1, KERNEL), now).unwrap().len(), 1);
        assert_eq!(seen.mac, None);
        assert!(seen.receive(&dhcp(3, NAMED), now).is_err());
        assert!(seen.receive(&dhcp(2, KERNEL), now).is_err());
        assert_eq!(seen.mac, None);
        assert_eq!(seen.receive(&dhcp(3, KERNEL), now).unwrap().len(), 1);
        assert_eq!(seen.mac, Some(MAC));
    }

    #[test]
    fn ipv6_address_is_checked_before_it_is_used() {
        let now = Instant::now();
        let later = now + Duration::from_secs(1);
        let mut seen = Seen::default();
        let own = address6(LINK_LOCAL, MAC);
        let group = solicited_node(own);
        let ask = [
            &[135, 0, 0, 0, 0, 0, 0, 0][..],
            &own.octets(),
            &[0x0e, 1, 1, 2, 3, 4, 5, 6],
        ]
        .concat();
        let probe = sent(
            group_mac(group),
            IPV6,
            &icmp6(Ipv6Addr::UNSPECIFIED, group, ask),
        );
        // The group must be reported first.
        assert!(seen.receive(&probe, now).is_err());
        seen.groups.insert(group);
        assert_eq!(seen.receive(&probe, now), Ok(vec![]));

        let ask = [&[133, 0, 0, 0, 0, 0, 0, 0, 1, 1][..], &MAC].concat();
        let solicitation = sent(group_mac(ALL_HOSTS), IPV6, &icmp6(own, ALL_HOSTS, ask));
        assert!(seen.receive(&solicitation, now).is_err());
        assert_eq!(
            seen.receive(&solicitation, later),
            Ok(vec![advertisement()])
        );
    }

    #[test]
    fn a_silent_kernel_fails() {
        let error = Lan::new().unwrap().finish().unwrap_err().to_string();
        assert!(
            error.contains("1472") && error.contains("1452 (IPv6)"),
            "{error}"
        );
    }
}
