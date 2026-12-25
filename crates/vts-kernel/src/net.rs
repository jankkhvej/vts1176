//! The network phase of the main loop: frames between the USB network
//! adapter and the TCP/IP stack (`vts-xarxa`), and what the stack does with
//! time. The SSH session runs in this phase as well (ssh.rs).
//!
//! The IPv4 address, the router and the DNS servers come from DHCP, the IPv6
//! ones from router advertisements. `terminal.toml` can give a fixed IPv4
//! address instead, name DNS servers and turn IPv6 off. The stack answers pings by itself. With
//! `vts.dns=NAME` the kernel looks up that name after each new lease and each
//! new IPv6 address, and logs its addresses, which tests DNS.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::fmt::Write;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, Ordering};

use vts_core::settings;
use vts_crypto::random::Random;
use vts_session::Trouble;
use vts_usb::host::Host;
use vts_usb::lan95xx::{self, Groups, Link};
use xarxa::dns::{DnsClient, DnsQueryHandle, GetQueryResultError};
use xarxa::driver::{Capabilities, Driver, DriverBuf, HardwareAddress, LinkState, RxWanted};
use xarxa::iface::dhcpv4::DhcpLease;
use xarxa::iface::{AddrState, IfaceHandle};
use xarxa::time::Instant;
use xarxa::wire::{DnsType, IpAddr, IpCidr, Ipv4Cidr};
use xarxa::{Stack, StaticPool};

use crate::console;
use crate::ssh::{self, Ssh};
use crate::text::Line;
use crate::timer;
use crate::usb::Usb;

/// Frames taken in per call at most (brief, table of phases).
const FRAMES: usize = 32;
/// Frames that wait between the adapter and the stack, each way.
const QUEUE: usize = 8;
/// Packet buffers of 1.5 KB: both queues, and packets inside the stack.
const BUFFERS: usize = 64;
/// The largest frame.
const LONGEST: usize = 1514;
/// The shortest frame of Ethernet, without its checksum.
const SHORTEST: usize = 60;
/// The stack is asked at least this often.
const POLL_US: u64 = 1_000_000;

type Packets = StaticPool<LONGEST, BUFFERS>;
static mut PACKETS: Packets = StaticPool::new();
static TAKEN: AtomicBool = AtomicBool::new(false);

/// The packet buffers, once.
fn take_packets() -> Option<&'static mut Packets> {
    if TAKEN.swap(true, Ordering::Relaxed) {
        return None;
    }
    // SAFETY: only this call hands them out, and it does so once.
    Some(unsafe { &mut *addr_of_mut!(PACKETS) })
}

/// What the adapter's side and the stack's side share.
struct Queues {
    mac: [u8; 6],
    link: bool,
    /// Multicast groups for the adapter's filter.
    groups: Groups,
    /// Empty buffers for frames to come.
    empty: Vec<DriverBuf>,
    received: VecDeque<DriverBuf>,
    to_send: VecDeque<DriverBuf>,
}

/// The stack's side.
struct Port(Rc<RefCell<Queues>>);

impl Driver for Port {
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }

    fn hardware_address(&self) -> HardwareAddress {
        HardwareAddress::Ethernet(self.0.borrow().mac)
    }

    fn link_state(&mut self) -> LinkState {
        if self.0.borrow().link {
            LinkState::Up
        } else {
            LinkState::Down
        }
    }

    fn rx_wanted(&mut self) -> RxWanted {
        let q = self.0.borrow();
        RxWanted {
            count: QUEUE - (q.empty.len() + q.received.len()).min(QUEUE),
            starved: q.empty.is_empty(),
        }
    }

    fn rx_give(&mut self, buf: DriverBuf) {
        self.0.borrow_mut().empty.push(buf);
    }

    fn receive(&mut self) -> Option<DriverBuf> {
        self.0.borrow_mut().received.pop_front()
    }

    fn can_transmit(&mut self) -> bool {
        let q = self.0.borrow();
        q.link && q.to_send.len() < QUEUE
    }

    fn transmit(&mut self, mut buf: DriverBuf) -> Result<(), DriverBuf> {
        if !self.can_transmit() {
            return Err(buf);
        }
        let len = buf.len();
        if len < SHORTEST {
            // Buffers are used again: the filling must not show old data.
            buf.set_len(SHORTEST);
            buf[len..].fill(0);
        }
        self.0.borrow_mut().to_send.push_back(buf);
        Ok(())
    }

    fn set_multicast_filter(&mut self, addresses: &[[u8; 6]]) {
        self.0.borrow_mut().groups = lan95xx::groups(addresses);
    }
}

struct Running {
    stack: Stack<'static>,
    iface: IfaceHandle,
    dns: Option<DnsClient>,
    /// Lookups under way: IPv4 and IPv6 addresses.
    queries: [Option<DnsQueryHandle>; 2],
    lease: Option<DhcpLease>,
    settings: settings::Network,
    /// The interface's configuration as last looked at.
    generation: u32,
    servers: Vec<IpAddr>,
    /// IPv6 addresses and whether they are in use, as last logged.
    addresses: Vec<(IpCidr, bool)>,
}

pub(crate) struct Network {
    queues: Rc<RefCell<Queues>>,
    /// Not before there is a random seed.
    running: Option<Running>,
    /// Why the network stays off: without an Ethernet address, random numbers or cryptography.
    off: Option<Trouble>,
    settings: settings::Network,
    lookup: Option<&'static str>,
    ssh: Option<Ssh>,
    /// When to ask the stack again, if nothing else happens.
    next_poll: u64,
}

/// The stack's time: milliseconds since boot, which wrap around after 49
/// days. The stack allows for that.
fn instant(now: u64) -> Instant {
    Instant::from_millis((now / 1000) as u32)
}

impl Network {
    pub(crate) fn new(
        mac: Option<[u8; 6]>,
        settings: settings::Network,
        lookup: Option<&'static str>,
    ) -> Self {
        Network {
            queues: Rc::new(RefCell::new(Queues {
                mac: mac.unwrap_or_default(),
                link: false,
                groups: [0; 2],
                empty: Vec::with_capacity(QUEUE),
                received: VecDeque::with_capacity(QUEUE),
                to_send: VecDeque::with_capacity(QUEUE),
            })),
            running: None,
            off: mac.is_none().then_some(Trouble::NoAnswer),
            settings,
            lookup,
            ssh: None,
            next_poll: 0,
        }
    }

    pub(crate) fn set_ssh(&mut self, ssh: Ssh) {
        self.ssh = Some(ssh);
        if let Some(why) = self.off {
            self.turn_off(why);
        }
    }

    /// Work with other settings. A connection that is there ends if its address is gone.
    pub(crate) fn set_settings(&mut self, settings: settings::Network) {
        if settings == self.settings {
            return;
        }
        self.settings = settings;
        let Some(net) = &mut self.running else {
            return;
        };
        let old = core::mem::replace(&mut net.settings, settings);
        // Look at the DNS servers again.
        net.generation = u32::MAX;
        self.next_poll = 0;
        if (settings::Network {
            dns: old.dns,
            ..settings
        }) == old
        {
            return;
        }
        // A new interface has nothing left of the old addresses, routes and timers.
        net.stack.remove_iface(net.iface);
        {
            let mut q = self.queues.borrow_mut();
            q.received.clear();
            q.to_send.clear();
        }
        let port = Box::new(Port(Rc::clone(&self.queues)));
        match net.stack.add_iface(port) {
            Ok(iface) => {
                net.iface = iface;
                configure(&mut net.stack, iface, &settings);
            }
            Err(_) => {
                let _ = write!(console::Log, "network: off, the stack refused it\r\n");
                self.running = None;
                self.off = Some(Trouble::NoAnswer);
            }
        }
    }

    /// The SSH session, if there is a host. After typing into it or reading
    /// from it call [`wake`](Self::wake).
    pub(crate) fn ssh(&mut self) -> Option<&mut Ssh> {
        self.ssh.as_mut()
    }

    /// The session has something to do.
    pub(crate) fn wake(&mut self) {
        self.next_poll = 0;
    }

    /// Start the stack once there are random numbers for its ports, ids and
    /// sequence numbers. They come from a generator of its own.
    fn start(&mut self, random: &mut Random) {
        let Ok(mut generator) = random.generator() else {
            return;
        };
        let numbers = move || {
            let mut number = [0; 4];
            generator.fill(&mut number);
            u32::from_le_bytes(number)
        };
        let Some(pool) = take_packets() else {
            self.off = Some(Trouble::NoAnswer);
            return;
        };
        let mut stack = Stack::with_random(pool, Box::new(numbers));
        let port = Box::new(Port(Rc::clone(&self.queues)));
        let Ok(iface) = stack.add_iface(port) else {
            let _ = write!(console::Log, "network: off, the stack refused it\r\n");
            self.off = Some(Trouble::NoAnswer);
            return;
        };
        configure(&mut stack, iface, &self.settings);
        self.running = Some(Running {
            stack,
            iface,
            dns: None,
            queries: [None; 2],
            lease: None,
            settings: self.settings,
            generation: 0,
            servers: Vec::new(),
            addresses: Vec::new(),
        });
    }

    /// Until the next boot.
    pub(crate) fn turn_off(&mut self, why: Trouble) {
        self.off = Some(why);
        if let Some(ssh) = &mut self.ssh {
            ssh.session.trouble(why);
        }
    }

    /// Take the frames that came in, until `end` at most, let the stack work
    /// and send what it has.
    pub(crate) fn run(
        &mut self,
        end: u64,
        host: &mut Host,
        usb: &mut Usb,
        random: &mut Random,
        log: &mut impl Write,
    ) {
        if self.off.is_some() {
            return;
        }
        if self.running.is_none() {
            self.start(random);
        }
        let Some(net) = &mut self.running else {
            return;
        };
        let link = host.link().is_some();
        let mut due = {
            let mut q = self.queues.borrow_mut();
            if q.link && !link {
                q.to_send.clear();
            }
            core::mem::replace(&mut q.link, link) != link
        };
        let mut left = FRAMES;
        loop {
            let mut taken = 0;
            {
                let mut q = self.queues.borrow_mut();
                while taken < left && !q.empty.is_empty() && timer::now() < end {
                    let Some(frame) = host.receive(usb) else {
                        break;
                    };
                    taken += 1;
                    if let Some(mut buf) = q.empty.pop() {
                        buf.set_len(frame.len());
                        buf.copy_from_slice(frame);
                        q.received.push_back(buf);
                    }
                }
            }
            left -= taken;
            let now = timer::now();
            if taken > 0 || due || now >= self.next_poll {
                self.next_poll = net.poll(now, self.lookup, log);
                due = false;
                if let Some(ssh) = &mut self.ssh
                    && net.ssh(ssh, random, link, end, log)
                {
                    // Sent at once, and the session goes on.
                    self.next_poll = net.poll(now, self.lookup, log).min(now);
                }
            }
            host.set_groups(self.queues.borrow().groups);
            // The adapter takes one frame at a time. Room in the queue lets
            // the stack go on.
            let mut q = self.queues.borrow_mut();
            if let Some(frame) = q.to_send.front()
                && host.send(now, frame, usb)
            {
                due = q.to_send.len() == QUEUE;
                q.to_send.pop_front();
            }
            if (taken == 0 && !due) || left == 0 || timer::now() >= end {
                // Room that the stack does not know about yet, or frames that
                // may still wait: go on in the next call.
                if due || left == 0 {
                    self.next_poll = 0;
                }
                return;
            }
        }
    }

    /// When the stack next wants to work, apart from USB transfers that end.
    pub(crate) fn next_deadline(&self) -> Option<u64> {
        self.running.as_ref().map(|_| self.next_poll)
    }

    /// The counters since boot, for the serial log.
    pub(crate) fn log(&self, host: &Host, log: &mut impl Write) -> core::fmt::Result {
        let s = host.net_stats();
        write!(
            log,
            "network: {}; received {} frames, {} bytes, {} bad; sent {} frames, {} bytes; {} usb errors",
            LinkText(host.link()),
            s.received,
            s.received_bytes,
            s.bad,
            s.sent,
            s.sent_bytes,
            s.errors
        )?;
        match self.running.as_ref().and_then(|r| r.lease.as_ref()) {
            Some(lease) => write!(log, "; address {}", lease.address)?,
            None => match self.settings.address {
                Some((address, prefix)) => write!(log, "; address {address}/{prefix}")?,
                None => write!(log, "; no address")?,
            },
        }
        match self.ssh.as_ref().map(|s| s.session.dropped()) {
            Some(n) if n > 0 => write!(log, "; {n} keys dropped\r\n"),
            _ => write!(log, "\r\n"),
        }
    }
}

/// Give the interface its addresses, or let it ask for them.
fn configure(stack: &mut Stack<'static>, iface: IfaceHandle, settings: &settings::Network) {
    let mut port = stack.iface(iface);
    // Neither DHCP nor SLAAC fails on Ethernet.
    if settings.ipv6 {
        let _ = port.set_slaac(Some(Default::default()));
        port.set_dad(true);
    } else {
        // Without the link-local address there is no IPv6 at all.
        while let Some(own) = port
            .ip_addrs()
            .iter()
            .find(|a| matches!(a.cidr, IpCidr::V6(_)))
        {
            let address = own.cidr.address();
            port.remove_ip_addr(address);
        }
        let _ = write!(console::Log, "network: IPv6 is off\r\n");
    }
    let Some((address, prefix)) = settings.address else {
        let _ = port.set_dhcpv4(Some(Default::default()));
        return;
    };
    let cidr = IpCidr::V4(Ipv4Cidr::new(address, prefix));
    let mut fine = port.add_ip_addr(cidr).is_ok();
    let _ = write!(console::Log, "network: fixed address {cidr}");
    if let Some(router) = settings.router {
        fine &= stack
            .routes_mut()
            .add_default_ipv4_route(router, iface)
            .is_ok();
        let _ = write!(console::Log, ", router {router}");
    }
    let _ = write!(console::Log, "{}\r\n", if fine { "" } else { ": REFUSED" });
}

/// What the lookups ask for.
const RECORDS: [DnsType; 2] = [DnsType::A, DnsType::Aaaa];

impl Running {
    /// Let the stack work. Returns when it wants to be asked again.
    fn poll(&mut self, now: u64, lookup: Option<&str>, log: &mut impl Write) -> u64 {
        let at = instant(now);
        let mut next = self.stack.poll(at);
        let generation = self.stack.iface(self.iface).config_generation();
        if self.generation != generation {
            self.generation = generation;
            self.configured(lookup, log);
        }
        if let Some(dns) = &mut self.dns {
            next = next.min(dns.poll(&mut self.stack, at));
            if self.queries.iter().any(Option::is_some) {
                // A query sent just now can start timers in the stack.
                next = next.min(self.stack.poll(at));
            }
            for query in &mut self.queries {
                let Some(handle) = *query else { continue };
                let result = dns.get_query_result(handle);
                if matches!(result, Err(GetQueryResultError::Pending)) {
                    continue;
                }
                *query = None;
                let name = lookup.unwrap_or_default();
                let mut line = Line::new();
                match result {
                    Ok(found) => {
                        let _ = write!(line, "network: {name} is at");
                        for address in found.iter() {
                            let _ = write!(line, " {address}");
                        }
                    }
                    Err(_) => {
                        let _ = write!(line, "network: no address found for {name}");
                    }
                }
                let _ = write!(log, "{}\r\n", line.as_str());
            }
        }
        let wait = u64::from(next.saturating_duration_since(at).as_millis()) * 1000;
        now + wait.clamp(1000, POLL_US)
    }

    /// Let the SSH session work. True: it has more to do.
    fn ssh(
        &mut self,
        ssh: &mut Ssh,
        random: &mut Random,
        link: bool,
        end: u64,
        log: &mut impl Write,
    ) -> bool {
        let mut addresses = self.addresses.iter();
        // A fixed address is there before the cable is.
        let online = self.lease.is_some()
            || (self.settings.address.is_some() && link)
            || addresses.any(|(a, used)| match a {
                IpCidr::V6(a) => *used && !a.address().is_unicast_link_local(),
                IpCidr::V4(_) => false,
            });
        let mut net = ssh::Net {
            stack: &mut self.stack,
            dns: self.dns.as_mut(),
            random,
            online,
        };
        ssh.run(&mut net, end, log)
    }

    /// Addresses, routes or DNS servers may have changed.
    fn configured(&mut self, lookup: Option<&str>, log: &mut impl Write) {
        let mut look_up = [false; 2];
        let iface = self.stack.iface(self.iface);
        if iface.dhcpv4_lease() != self.lease.as_ref() {
            self.lease = iface.dhcpv4_lease().cloned();
            look_up[0] = self.lease.is_some();
            log_lease(self.lease.as_ref(), log);
        }

        let mut addresses = Vec::new();
        for a in iface.ip_addrs() {
            let IpCidr::V6(cidr) = a.cidr else { continue };
            let used = match a.state {
                AddrState::Assigned => true,
                AddrState::Duplicate => false,
                // Still being checked.
                _ => continue,
            };
            if !self.addresses.contains(&(a.cidr, used)) {
                look_up[1] |= used && !cidr.address().is_unicast_link_local();
                let what = if used {
                    ""
                } else {
                    " is in use by another host"
                };
                let _ = write!(log, "network: address {cidr}{what}\r\n");
            }
            addresses.push((a.cidr, used));
        }
        self.addresses = addresses;

        // The user's, then those from DHCP (RFC 8106, 5.3.1).
        let mut servers: Vec<IpAddr> = Vec::new();
        servers.extend(self.settings.dns.iter().flatten().map(|&a| IpAddr::from(a)));
        if let Some(lease) = &self.lease {
            servers.extend(lease.dns_servers.iter().map(|&a| IpAddr::from(a)));
        }
        servers.extend(iface.slaac_dns_servers().map(IpAddr::from));
        if servers != self.servers {
            let mut line = Line::new();
            let _ = write!(line, "network: DNS");
            for server in &servers {
                let _ = write!(line, " {server}");
            }
            let none = if servers.is_empty() { " none" } else { "" };
            let _ = write!(log, "{}{none}\r\n", line.as_str());
            match &mut self.dns {
                Some(dns) => dns.update_servers(&servers),
                None => self.dns = DnsClient::new(&mut self.stack, &servers).ok(),
            }
            self.servers = servers;
        }

        let (Some(dns), Some(name)) = (&mut self.dns, lookup) else {
            return;
        };
        for ((query, wanted), kind) in self.queries.iter_mut().zip(look_up).zip(RECORDS) {
            if wanted && query.is_none() {
                *query = dns.start_query(&mut self.stack, name, kind).ok();
                if query.is_none() {
                    let _ = write!(log, "vts.dns={name}: not a name\r\n");
                }
            }
        }
    }
}

/// The lease is new, has changed or is lost.
fn log_lease(lease: Option<&DhcpLease>, log: &mut impl Write) {
    let Some(lease) = lease else {
        let _ = write!(log, "network: address lost\r\n");
        return;
    };
    let mut line = Line::new();
    let _ = write!(line, "network: address {} from DHCP", lease.address);
    if let Some(router) = lease.router {
        let _ = write!(line, ", router {router}");
    }
    let _ = write!(log, "{}\r\n", line.as_str());
}

pub(crate) struct LinkText(pub Option<Link>);

impl core::fmt::Display for LinkText {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.0 {
            None => write!(f, "no link"),
            Some(l) => {
                let duplex = if l.full_duplex { "full" } else { "half" };
                write!(f, "link {} Mbit/s {duplex} duplex", l.mbit)
            }
        }
    }
}
