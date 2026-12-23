//! The network phase of the main loop: frames between the USB network
//! adapter and the TCP/IP stack (`vts-xarxa`), and what the stack does with
//! time.
//!
//! The IPv4 address, the router and the DNS servers come from DHCP. The stack
//! answers pings by itself. With `vts.dns=NAME` the kernel looks up that name
//! after each new lease and logs its addresses, which tests DNS.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::fmt::Write;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, Ordering};

use vts_usb::host::Host;
use vts_usb::lan95xx::Link;
use xarxa::dns::{DnsClient, DnsQueryHandle, GetQueryResultError};
use xarxa::driver::{Capabilities, Driver, DriverBuf, HardwareAddress, LinkState, RxWanted};
use xarxa::iface::IfaceHandle;
use xarxa::iface::dhcpv4::DhcpLease;
use xarxa::time::Instant;
use xarxa::wire::{DnsType, IpAddr};
use xarxa::{Stack, StaticPool};

use crate::console;
use crate::rng;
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
/// How long after the first call to wait for the random number generator.
const RNG_WAIT_US: u64 = 2_000_000;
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
}

struct Running {
    stack: Stack<'static>,
    iface: IfaceHandle,
    dns: Option<DnsClient>,
    query: Option<DnsQueryHandle>,
    lease: Option<DhcpLease>,
}

pub struct Network {
    queues: Rc<RefCell<Queues>>,
    /// Not before there is a random seed.
    running: Option<Running>,
    /// Without an Ethernet address the network stays off.
    off: bool,
    lookup: Option<&'static str>,
    started: Option<u64>,
    /// When to ask the stack again, if nothing else happens.
    next_poll: u64,
}

/// The stack's time: milliseconds since boot, which wrap around after 49
/// days. The stack allows for that.
fn instant(now: u64) -> Instant {
    Instant::from_millis((now / 1000) as u32)
}

impl Network {
    pub fn new(mac: Option<[u8; 6]>, lookup: Option<&'static str>) -> Self {
        Network {
            queues: Rc::new(RefCell::new(Queues {
                mac: mac.unwrap_or_default(),
                link: false,
                empty: Vec::with_capacity(QUEUE),
                received: VecDeque::with_capacity(QUEUE),
                to_send: VecDeque::with_capacity(QUEUE),
            })),
            running: None,
            off: mac.is_none(),
            lookup,
            started: None,
            next_poll: 0,
        }
    }

    /// Start the stack once there is a random seed for its ports and sequence
    /// numbers.
    fn start(&mut self, now: u64) {
        let since = *self.started.get_or_insert(now);
        let seed = match (rng::next(), now - since > RNG_WAIT_US) {
            (Some(a), _) => {
                // The second word follows soon, or the time will do.
                u64::from(a) << 32 | u64::from(rng::next().unwrap_or(now as u32))
            }
            (None, false) => return,
            (None, true) => {
                let _ = write!(
                    console::Log,
                    "network: no random numbers, ports can be guessed\r\n"
                );
                now
            }
        };
        let Some(pool) = take_packets() else {
            self.off = true;
            return;
        };
        let mut stack = Stack::new(pool, seed);
        let port = Box::new(Port(self.queues.clone()));
        let Ok(iface) = stack.add_iface(port) else {
            let _ = write!(console::Log, "network: off, the stack refused it\r\n");
            self.off = true;
            return;
        };
        let _ = stack.iface(iface).set_dhcpv4(Some(Default::default()));
        self.running = Some(Running {
            stack,
            iface,
            dns: None,
            query: None,
            lease: None,
        });
    }

    /// Take the frames that came in, until `end` at most, let the stack work
    /// and send what it has.
    pub fn run(&mut self, end: u64, host: &mut Host, usb: &mut Usb, log: &mut impl Write) {
        if self.off {
            return;
        }
        if self.running.is_none() {
            self.start(timer::now());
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
            }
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
    pub fn next_deadline(&self) -> Option<u64> {
        self.running.as_ref().map(|_| self.next_poll)
    }

    /// The counters since boot, for the serial log.
    pub fn log(&self, host: &Host, log: &mut impl Write) -> core::fmt::Result {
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
            Some(lease) => write!(log, "; address {}\r\n", lease.address),
            None => write!(log, "; no address\r\n"),
        }
    }
}

impl Running {
    /// Let the stack work. Returns when it wants to be asked again.
    fn poll(&mut self, now: u64, lookup: Option<&str>, log: &mut impl Write) -> u64 {
        let at = instant(now);
        let mut next = self.stack.poll(at);
        if self.stack.iface(self.iface).dhcpv4_lease() != self.lease.as_ref() {
            self.new_lease(lookup, log);
        }
        if let Some(dns) = &mut self.dns {
            next = next.min(dns.poll(&mut self.stack, at));
            if self.query.is_some() {
                // A query sent just now can start timers in the stack.
                next = next.min(self.stack.poll(at));
            }
            if let Some(query) = self.query {
                match dns.get_query_result(query) {
                    Err(GetQueryResultError::Pending) => {}
                    result => {
                        self.query = None;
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
            }
        }
        let wait = u64::from(next.saturating_duration_since(at).as_millis()) * 1000;
        now + wait.clamp(1000, POLL_US)
    }

    /// The lease is new, has changed or is lost.
    fn new_lease(&mut self, lookup: Option<&str>, log: &mut impl Write) {
        self.lease = self.stack.iface(self.iface).dhcpv4_lease().cloned();
        let Some(lease) = &self.lease else {
            let _ = write!(log, "network: address lost\r\n");
            return;
        };
        let mut line = Line::new();
        let _ = write!(line, "network: address {} from DHCP", lease.address);
        if let Some(router) = lease.router {
            let _ = write!(line, ", router {router}");
        }
        for server in lease.dns_servers.iter() {
            let _ = write!(line, ", DNS {server}");
        }
        let _ = write!(log, "{}\r\n", line.as_str());
        let servers: Vec<IpAddr> = lease.dns_servers.iter().map(|&a| a.into()).collect();
        match &mut self.dns {
            Some(dns) => dns.update_servers(&servers),
            None => self.dns = DnsClient::new(&mut self.stack, &servers).ok(),
        }
        if let (Some(dns), Some(name), None) = (&mut self.dns, lookup, self.query) {
            self.query = dns.start_query(&mut self.stack, name, DnsType::A).ok();
            if self.query.is_none() {
                let _ = write!(log, "vts.dns={name}: not a name\r\n");
            }
        }
    }
}

pub struct LinkText(pub Option<Link>);

impl core::fmt::Display for LinkText {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self.0 {
            None => write!(f, "no link"),
            Some(l) => {
                let duplex = if l.full_duplex { "full" } else { "half" };
                write!(f, "link {} Mbit/s {duplex} duplex", l.mbit)
            }
        }
    }
}
