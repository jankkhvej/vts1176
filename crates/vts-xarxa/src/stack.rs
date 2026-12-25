//! The network stack.

use crate::Pool;
use crate::buffers::{Buf, Buffers};
use crate::config::IFACE_COUNT;
use crate::config::TCP_SOCKET_COUNT;
use crate::config::UDP_SOCKET_COUNT;
use crate::driver::{ChecksumCapabilities, Driver, DriverBuf};
use crate::error::Full;
use crate::error::IcmpError;
use crate::error::Malformed;
use crate::icmp_error::parse_quoted_packet;
use crate::iface::link_local_addr;
use crate::iface::{AddIfaceError, Iface, IfaceHandle, IfaceIter, IfaceState, Medium};
use crate::limit::{Answer, Limits};
use crate::neighbor::NeighborState;
use crate::neighbor::{Answer as NeighborAnswer, Key as NeighborKey, NeighborCache, ProbeEvent};
use crate::rand::Rand;
use crate::route::Routes;
use crate::storage::{MaybeBox, Slab, Vec};
use crate::tcp::{ProcessResult, SocketBuffer, TcpHandle, TcpRepr, TcpSocket, TcpSocketIter, TcpSocketState};
use crate::time::{Clock, Instant};
use crate::udp::{UdpHandle, UdpSocket, UdpSocketIter, UdpSocketState};
use crate::wire::*;

/// A network stack.
pub struct Stack<'d> {
    pub(crate) inner: StackInner,
    pub(crate) ifaces: Slab<IfaceState<'d>, IFACE_COUNT>,
    #[allow(unused)]
    pub(crate) sockets: Sockets<'d>,
}

/// The stack's socket storage, one slab per socket type.
pub(crate) struct Sockets<'d> {
    pub(crate) udp: Slab<UdpSocketState, UDP_SOCKET_COUNT>,
    pub(crate) tcp: Slab<TcpSocketState<'d>, TCP_SOCKET_COUNT>,
}

/// The device-independent part of the stack.
///
/// Separate from `Stack` so that its methods can borrow an interface from `Stack::ifaces`
/// while taking `&mut self`.
pub(crate) struct StackInner {
    /// The pool the stack allocates its packet buffers from, and how many of
    /// them are kept free.
    pub(crate) buffers: Buffers,
    /// Size of the storage of each buffer of the pool.
    pub(crate) buf_capacity: usize,
    pub(crate) rand: Rand,
    pub(crate) neighbor_cache: NeighborCache,
    pub(crate) routes: Routes,
    /// Set while ingress processes a packet the stack made for itself: one sent
    /// over loopback, or a local resolution failure error. Its addresses are
    /// ours, which the admission checks for packets from a link refuse.
    pub(crate) local_ingress: bool,
    /// Modified for VTS1176: how many more answers may go out.
    pub(crate) limits: Limits,
}

impl StackInner {
    /// Whether the packet ingress is processing is one the stack made for
    /// itself. See [`local_ingress`](Self::local_ingress).
    #[inline(always)]
    pub(crate) fn local_ingress(&self) -> bool {
        return self.local_ingress;
    }

    /// Forget everything the link layer learned about an interface: its neighbor
    /// cache entries and the packets parked on them.
    pub(crate) fn purge_iface_link_state(&mut self, handle: IfaceHandle) {
        self.neighbor_cache.clear_iface(handle);
    }
}

/// Why a packet could not go out right now. The packet is held back, not dropped,
/// and retried later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // which variants are made depends on the features
pub(crate) enum Blocked {
    /// The egress device has no room. The driver wakes the poll task when it has.
    DeviceBusy,
    /// No packet buffer is free. Nothing signals when one is, so [`Stack::poll`]
    /// asks to be polled again after [`POOL_RETRY_DELAY`].
    NoBuffer,
    /// The packet waits for a neighbor that is being resolved: it would be
    /// parked, and the neighbor already holds a parked packet. A poll follows
    /// when a resolution ends: a received frame, or the deadline of its timer.
    Neighbor,
}

impl Blocked {
    /// Have the stack polled again soon for a packet held back for this reason,
    /// if nothing else brings a poll. Nothing signals a freed buffer. A full
    /// device wakes the poll task once it has room, and a resolution ends with
    /// a received frame or at a deadline.
    #[allow(dead_code)] // which builds use it depends on the features
    pub(crate) fn schedule_retry(self, clock: &mut Clock) {
        if self == Blocked::NoBuffer {
            clock.after(POOL_RETRY_DELAY);
        }
    }
}

/// The outcome of handing a packet to the egress path. An error hands the
/// packet back, with what it waits for.
pub(crate) type TxResult = Result<(), (Blocked, DriverBuf)>;

/// Give an interface's driver the receive buffers it wants, and record whether
/// it is left starved.
///
/// A starved driver gets its first buffer from the one kept free for it, the
/// rest only if they are to spare. Nothing signals a freed buffer, so if a
/// starved driver that wants one gets none, poll again soon.
fn refill_rx(buffers: &mut Buffers, iface: &mut IfaceState<'_>, clock: &mut Clock) {
    let wanted = iface.driver.rx_wanted();
    buffers.set_starved(&mut iface.rx_starved, wanted.starved);
    for i in 0..wanted.count {
        let buf = if wanted.starved && i == 0 {
            buffers.alloc_starved()
        } else {
            buffers.alloc()
        };
        let Some(buf) = buf else {
            if wanted.starved && i == 0 {
                clock.after(POOL_RETRY_DELAY);
            }
            break;
        };
        iface.driver.rx_give(buf);
        if i == 0 {
            buffers.set_starved(&mut iface.rx_starved, false);
        }
    }
}

/// How soon [`Stack::poll`] asks to be polled again while it holds a packet back,
/// or leaves a driver short of receive buffers, for lack of a packet buffer.
pub(crate) const POOL_RETRY_DELAY: crate::time::Duration = crate::time::Duration::from_millis(1);

/// Borrowed stack context for socket egress.
pub(crate) struct TxContext<'a, 'd> {
    pub(crate) inner: &'a mut StackInner,
    pub(crate) ifaces: &'a mut Slab<IfaceState<'d>, IFACE_COUNT>,
}

/// The interface a socket is bound to, if any.
///
/// The `Iface` variant only exists with the `iface-bind` feature. This way
/// this is zero-sized when not enabled and costs no code size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum IfaceBinding {
    /// Not bound: all interfaces.
    #[default]
    Any,
}

impl IfaceBinding {
    /// The bound interface, or `None`.
    pub(crate) fn iface(self) -> Option<IfaceHandle> {
        match self {
            IfaceBinding::Any => None,
        }
    }

    /// Whether a packet arriving on (or, in [`TxContext::route`], leaving
    /// through) `arrival` passes the binding.
    pub(crate) fn matches(self, arrival: IfaceHandle) -> bool {
        self.match_score(arrival).is_some()
    }

    /// Score the binding against a packet's arrival interface, for demux.
    ///
    /// `None` if the binding excludes the interface, else how specific the
    /// binding is: bound outscores unbound, like the other exact tuple parts.
    pub(crate) fn match_score(self, arrival: IfaceHandle) -> Option<u8> {
        match self.iface() {
            None => Some(0),
            Some(bound) => (bound == arrival).then_some(1),
        }
    }
}

/// A complete egress routing decision for one destination, produced by
/// [`TxContext::route`]: the interface the packet goes out of, the next hop to
/// resolve on that link, and the interface's IP MTU.
///
/// Made once per packet: callers that need routing information before building
/// the packet (TCP sizes segments by the egress MTU) route first and then
/// transmit via [`TxContext::transmit_ip`], so the packet is never routed
/// twice.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EgressRoute {
    pub(crate) iface: IfaceHandle,
    /// The address to resolve on the link: the destination itself when on-link
    /// (or broadcast/multicast), else the gateway from the routing table.
    pub(crate) next_hop: IpAddr,
    /// The egress interface's IP-layer MTU.
    pub(crate) ip_mtu: usize,
    /// The headroom the IP packet needs on the egress interface: the driver's
    /// plus the link-layer header.
    pub(crate) ip_headroom: usize,
}

impl EgressRoute {
    /// A route out of `iface` to `next_hop`.
    fn new(iface: &IfaceState<'_>, next_hop: IpAddr) -> Self {
        EgressRoute {
            iface: iface.handle,
            next_hop,
            ip_mtu: iface.ip_mtu,
            ip_headroom: iface.ip_headroom,
        }
    }

    /// Whether the destination is the stack itself.
    #[inline(always)]
    pub(crate) fn is_loopback(&self) -> bool {
        false
    }
}

/// Whether `addr` names this host or one of its links: an address assigned to
/// an interface, or the broadcast address of an interface's subnet.
///
/// A packet from the network with such a source is spoofed or looped, and
/// answering it would talk to ourselves or broadcast. Every interface counts, not
/// only the one the packet arrived on.
#[inline(never)] // helps code size
pub(crate) fn is_own_or_broadcast(ifaces: &Slab<IfaceState<'_>, IFACE_COUNT>, addr: &IpAddr) -> bool {
    ifaces
        .iter()
        .any(|(_, iface)| iface.has_ip_addr(*addr) || iface.is_broadcast(addr))
}

/// How the frame an ingress packet arrived in was addressed: what the medium's
/// accept function found its link-layer destination to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // which ones are made depends on the mediums
pub(crate) enum LinkDst {
    /// To our link-layer address. Always so on a medium without link-layer
    /// addresses, and for a packet the stack made for itself.
    Unicast,
    /// To the link-layer broadcast address.
    Broadcast,
    /// To a link-layer multicast address.
    Multicast,
}

/// What the IP destination of an ingress packet is to the arrival interface,
/// as the admission check found it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // which ones are made depends on the IP versions
pub(crate) enum DstKind {
    /// One of our addresses.
    Unicast,
    /// The limited broadcast address, or the broadcast address of one of the
    /// interface's subnets.
    Broadcast,
    /// A multicast group the interface listens to.
    Multicast,
}

/// What ingress found out about a packet before its upper-layer protocol, and
/// the ICMP error builders, see it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct IngressInfo {
    /// The interface the packet arrived on.
    pub(crate) iface: IfaceHandle,
    pub(crate) link_dst: LinkDst,
    pub(crate) dst: DstKind,
}

impl IngressInfo {
    /// Whether the packet was unicast to us, at both the link and the IP layer.
    /// No ICMP error may answer one that wasn't (RFC 1122 §3.2.2, RFC 4443 §2.4
    /// e.3 to e.5).
    pub(crate) fn is_unicast(&self) -> bool {
        self.link_dst == LinkDst::Unicast && self.dst == DstKind::Unicast
    }
}

/// Whether an Ethernet frame to `dst` is for `iface`, and how it was addressed.
/// `None` if it is unicast to another host. Every multicast frame is taken: the
/// IP layer checks the group.
fn accept_ethernet(iface: &IfaceState<'_>, dst: EthernetAddress) -> Option<LinkDst> {
    if dst.is_broadcast() {
        Some(LinkDst::Broadcast)
    } else if dst.is_multicast() {
        Some(LinkDst::Multicast)
    } else if dst == iface.ethernet_addr() {
        Some(LinkDst::Unicast)
    } else {
        None
    }
}

impl TxContext<'_, '_> {
    /// The stack's PRNG.
    pub(crate) fn rand(&mut self) -> &mut Rand {
        &mut self.inner.rand
    }

    /// Check whether the given IP address is ours: assigned to any interface, or
    /// with `loopback`, a loopback address.
    pub(crate) fn has_ip_addr(&self, addr: IpAddr) -> bool {
        self.ifaces.iter().any(|(_, iface)| iface.has_ip_addr(addr))
    }

    /// Whether `addr` can be the remote end of a connection: a unicast address
    /// that is not ours, nor a broadcast address of one of our subnets. With
    /// `loopback`, also a loopback address or one of ours.
    pub(crate) fn is_remote_host(&self, addr: &IpAddr) -> bool {
        addr.is_unicast() && !is_own_or_broadcast(self.ifaces, addr)
    }

    /// Whether `src_addr` may be the source of a packet sent over `route`: it
    /// is ours, and a loopback address only goes to the stack itself.
    pub(crate) fn is_source_for(&self, src_addr: IpAddr, route: &EgressRoute) -> bool {
        let _ = route;
        self.has_ip_addr(src_addr)
    }

    /// Whether a socket may bind its local address to this address.
    ///
    /// The rule is Linux's, from `inet_bind`: the address must be one of ours,
    /// a broadcast address of some interface, or a multicast group. Anything
    /// else can never be the destination of a packet we accept, so binding to
    /// it is a mistake rather than a filter, and is rejected at the call
    /// instead of leaving a socket that silently receives nothing.
    ///
    /// Wildcards (absent or unspecified addresses) never reach here.
    pub(crate) fn is_bindable_addr(&self, addr: &IpAddr) -> bool {
        addr.is_multicast() || is_own_or_broadcast(self.ifaces, addr)
    }

    /// Get a source address for sending to the given destination, selected from the
    /// interface the packet would go out of, honoring the socket's interface
    /// binding.
    pub(crate) fn get_source_address(&self, binding: IfaceBinding, dst_addr: &IpAddr) -> Option<IpAddr> {
        let route = self.route(binding, dst_addr)?;
        if route.is_loopback() {
            return Some(*dst_addr);
        }
        self.ifaces.get(route.iface.index()).get_source_address(dst_addr)
    }

    /// A source address for sending to `dst_addr` out of the interface `route`
    /// names. A packet to the stack itself is sent from the destination.
    pub(crate) fn get_source_address_routed(&self, route: &EgressRoute, dst_addr: &IpAddr) -> Option<IpAddr> {
        if route.is_loopback() {
            return Some(*dst_addr);
        }
        self.ifaces.get(route.iface.index()).get_source_address(dst_addr)
    }

    /// Whether `route` can take one more packet right now: room in its
    /// interface, or for a packet to the stack itself, in the loopback queue.
    /// See [`can_transmit`](Self::can_transmit).
    ///
    /// # Panics
    /// Panics if the handle is stale (the interface was removed).
    pub(crate) fn can_transmit_route(&mut self, route: &EgressRoute) -> Result<(), Blocked> {
        self.ifaces.get_mut(route.iface.index()).can_transmit_new_packet()
    }

    /// Which checksums the egress interface computes itself, so the stack
    /// doesn't do it in software. None for a packet to the stack itself: the
    /// interface it is received on checks them like any other.
    ///
    /// # Panics
    /// Panics if the handle is stale (the interface was removed).
    pub(crate) fn checksum_caps(&self, route: &EgressRoute) -> ChecksumCapabilities {
        if route.is_loopback() {
            return ChecksumCapabilities::default();
        }
        self.ifaces.get(route.iface.index()).checksum_caps()
    }

    /// The most headroom an IP packet needs on any interface. For packets built
    /// before they are routed, so they fit whichever interface they go out of.
    pub(crate) fn max_ip_headroom(&self) -> usize {
        self.ifaces
            .iter()
            .map(|(_, iface)| iface.ip_headroom)
            .max()
            .unwrap_or(0)
    }

    /// The largest IP packet a buffer can hold, with room for the headers in
    /// front of it on any interface.
    pub(crate) fn max_ip_mtu(&self) -> usize {
        self.inner.buf_capacity - self.max_ip_headroom()
    }

    /// Make the egress routing decision for a destination: the interface the
    /// destination is on-link for (next hop: the destination itself), else the
    /// interface and gateway named by the matching route.
    ///
    /// A bound socket (`binding`) routes only through its interface: the
    /// destination must be on-link for it or have a route through it, and
    /// broadcast/multicast destinations go straight out of it. A binding whose
    /// interface was removed routes nothing.
    ///
    /// Destinations that must never leave the host have no route: loopback
    /// addresses, our own addresses, `0.0.0.0/8`, `240.0.0.0/4` and the
    /// interface-local multicast scopes (ff00::/16, ff01::/16). With `loopback`,
    /// loopback addresses and our own are routed to the stack itself instead.
    pub(crate) fn route(&self, binding: IfaceBinding, dst_addr: &IpAddr) -> Option<EgressRoute> {
        // The interfaces the packet may go out of: the bound one, or all of
        // them. The routing-table lookup applies the same constraint.
        let mut candidates = self.ifaces.iter().filter(|(_, iface)| binding.matches(iface.handle));

        match dst_addr.class() {
            AddrClass::Unicast(_) => {}
            // Broadcast and multicast destinations carry nothing to route on, so
            // they go out the first interface (for a bound socket, its own). The
            // next hop is the destination itself, resolved to a
            // broadcast/multicast hardware address.
            // TODO: let the send API pick the interface for unbound sockets.
            AddrClass::Broadcast => return candidates.next().map(|(_, iface)| EgressRoute::new(iface, *dst_addr)),
            AddrClass::Multicast(scope) if scope > ip_scope::INTERFACE_LOCAL => {
                return candidates.next().map(|(_, iface)| EgressRoute::new(iface, *dst_addr));
            }
            _ => return None,
        }

        if self.has_ip_addr(*dst_addr) {
            return None;
        }

        if let Some((_, iface)) = candidates.find(|(_, iface)| iface.in_same_network(dst_addr)) {
            return Some(EgressRoute::new(iface, *dst_addr));
        }

        let route = self.inner.routes.lookup(binding, dst_addr)?;
        Some(EgressRoute::new(self.ifaces.get(route.iface.index()), route.via_router))
    }

    /// [`route`](Self::route) for a locally-generated reply to an ingress packet
    /// that arrived on `arrival`.
    ///
    /// Replies are routed like any other egress, so a reply may leave a different
    /// interface than the packet came in on (asymmetric routing). The
    /// exception is an IPv6 link-local destination: it is meaningful only on the
    /// link the packet came from, so it goes back out the arrival interface, with
    /// the destination itself as the next hop.
    pub(crate) fn route_reply(&self, arrival: IfaceHandle, dst_addr: &IpAddr) -> Option<EgressRoute> {
        // A reply to a packet the stack sent itself goes back the same way.

        if let IpAddr::V6(dst) = dst_addr
            && dst.is_link_local()
        {
            return Some(EgressRoute::new(self.ifaces.get(arrival.index()), *dst_addr));
        }

        self.route(IfaceBinding::Any, dst_addr)
    }

    /// Transmit a fully-built IP payload, with the L4 header but not the IP header.
    ///
    /// `src_addr` and `dst_addr` must belong to the same address family, the packet
    /// is dropped otherwise.
    ///
    /// A packet that would have to wait and can't is handed back, with the IP
    /// header on it. See [`StackInner::transmit_ip`].
    pub(crate) fn transmit_ip(
        &mut self,
        route: &EgressRoute,
        mut buf: DriverBuf,
        src_addr: IpAddr,
        dst_addr: IpAddr,
        next_header: IpProtocol,
        hop_limit: u8,
    ) -> TxResult {
        let checksum_caps = self.checksum_caps(route);
        let ethertype = match (src_addr, dst_addr) {
            (IpAddr::V4(src), IpAddr::V4(dst)) => {
                push_ipv4_header(&mut buf, src, dst, next_header, hop_limit, &checksum_caps);
                EthernetProtocol::Ipv4
            }
            (IpAddr::V6(src), IpAddr::V6(dst)) => {
                push_ipv6_header(&mut buf, src, dst, next_header, hop_limit);
                EthernetProtocol::Ipv6
            }
            #[allow(unreachable_patterns)]
            _ => {
                debug!("cannot transmit, address family mismatch");
                return Ok(());
            }
        };
        let iface = self.ifaces.get_mut(route.iface.index());
        self.inner.transmit_ip(iface, dst_addr, route.next_hop, buf, ethertype)
    }
}

/// Score `addr` against a bind's address filter, the way ingress demux ranks
/// candidate sockets: `None` if it does not match, else how specific the filter
/// that matched it is. No address matches anything (0), an unspecified one
/// matches its own IP version (1), and a concrete one matches only itself (2).
pub(crate) fn addr_score(filter: &ListenSocketAddr, addr: &IpAddr) -> Option<u8> {
    match filter.addr {
        None => Some(0),
        Some(a) if a.is_unspecified() => (a.version() == addr.version()).then_some(1),
        Some(a) => (a == *addr).then_some(2),
    }
}

/// The bottom of the ephemeral (dynamic) local port range. The range
/// runs to the top of the port space, 65535.
///
/// Changed for VTS1176: all ports but the well-known ones, as RFC 6056 §3.2 recommends, in
/// place of IANA's range from 49152 on. So an attacker has two bits more to guess.
pub(crate) const EPHEMERAL_PORT_MIN: u16 = 1024;

/// Allocate an ephemeral local port: start at a random point in the range and
/// linearly probe upward (wrapping) for the first port `in_use` doesn't claim.
///
/// The random start makes local ports hard to predict for off-path attackers
/// (RFC 6056 §3.3). `None` is returned only when every port in the range is in use.
pub(crate) fn alloc_ephemeral_port(rand: &mut Rand, mut in_use: impl FnMut(u16) -> bool) -> Option<u16> {
    const RANGE: u32 = (u16::MAX - EPHEMERAL_PORT_MIN) as u32 + 1;
    let start = rand.rand_u32() % RANGE;
    (0..RANGE)
        .map(|i| EPHEMERAL_PORT_MIN + ((start + i) % RANGE) as u16)
        .find(|&port| !in_use(port))
}

/// The result of a neighbor lookup.
enum NeighborLookup {
    /// The destination hardware address.
    Found(HardwareAddress),
    /// The neighbor is being resolved; the packet should be queued as pending.
    Pending { next_hop: IpAddr },
}

impl<'d> Stack<'d> {
    /// Create a network stack.
    ///
    /// The stack allocates its packet buffers from `pool`, for example a
    /// [`StaticPool`](crate::StaticPool). The pool belongs to this stack alone.
    ///
    /// `random_seed` seeds the stack's PRNG, which picks TCP initial sequence
    /// numbers and ephemeral ports. Its numbers can be predicted, so this is for
    /// tests; see [`with_random`](Self::with_random).
    pub fn new<P: Pool + 'static>(pool: &'static mut P, random_seed: u64) -> Self {
        let pool: &'static P = pool;
        Self::new_inner(Buffers::new(pool), pool.buf_capacity(), Rand::new(random_seed))
    }

    /// Create a network stack that takes all its random numbers from `random`:
    /// ports, sequence numbers and ids that others must not be able to predict.
    ///
    /// Added for VTS1176.
    pub fn with_random<P: Pool + 'static>(pool: &'static mut P, random: alloc::boxed::Box<dyn FnMut() -> u32>) -> Self {
        let pool: &'static P = pool;
        Self::new_inner(Buffers::new(pool), pool.buf_capacity(), Rand::Source(random))
    }

    /// A buffer from the stack's own pool holding `bytes`, for tests that hand
    /// packets to the stack's internals.
    #[cfg(test)]
    #[allow(dead_code)] // which builds use it depends on the features
    pub(crate) fn test_buf(&self, bytes: &[u8]) -> DriverBuf {
        let mut buf = self.inner.buffers.alloc_urgent().unwrap();
        buf.set_len(bytes.len());
        buf.copy_from_slice(bytes);
        buf
    }

    /// [`new`](Self::new), for tests that take buffers from the stack's pool
    /// themselves, to leave the stack short.
    #[cfg(test)]
    #[allow(dead_code)] // which builds use it depends on the features
    pub(crate) fn new_shared<P: Pool + 'static>(pool: &'static P, random_seed: u64) -> Self {
        Self::new_inner(Buffers::new(pool), pool.buf_capacity(), Rand::new(random_seed))
    }

    fn new_inner(buffers: Buffers, buf_capacity: usize, rand: Rand) -> Self {
        Self {
            inner: StackInner {
                buffers,
                buf_capacity,
                rand,
                neighbor_cache: NeighborCache::new(),
                routes: Routes::new(),
                local_ingress: false,
                limits: Limits::new(),
            },
            ifaces: Slab::new(),
            sockets: Sockets {
                udp: Slab::new(),
                tcp: Slab::new(),
            },
        }
    }

    /// Add an interface to the stack, returning a handle to it.
    ///
    /// The stack owns the boxed device, so this needs the `alloc` feature.
    /// Without alloc, use [`add_iface_borrowed`](Self::add_iface_borrowed).
    ///
    /// Configure the interface after adding it. At minimum, you will want to
    /// add an IP address to it.
    ///
    /// ```no_run
    /// # use xarxa::{Stack, driver::Driver, wire::{IpCidr, Ipv4Addr}};
    /// # fn configure(stack: &mut Stack, driver: Box<dyn Driver>) {
    /// let handle = stack.add_iface(driver).unwrap();
    /// stack
    ///     .iface(handle)
    ///     .add_ip_addr(IpCidr::new(Ipv4Addr::new(192, 168, 1, 1).into(), 24))
    ///     .unwrap();
    /// # }
    /// ```
    ///
    /// Call [`poll`](Self::poll) right after. That is when the driver gets the
    /// buffers it receives frames into.
    ///
    /// # Errors
    /// - `Full`: if the stack has no room for another interface. Only possible
    ///   without the `alloc` feature, where the limit is
    ///   [`IFACE_COUNT`].
    /// - `UnsupportedMedium`: if the build has no `medium-*` feature for the
    ///   device's medium.
    /// - `HardwareAddrMismatch`: if the hardware address the device reports is
    ///   not of the kind its medium uses.
    pub fn add_iface(&mut self, driver: alloc::boxed::Box<dyn Driver + 'd>) -> Result<IfaceHandle, AddIfaceError> {
        self.add_iface_inner(driver.into())
    }

    /// Add an interface to the stack, lending it the device, and returning a
    /// handle to it.
    ///
    /// The stack holds the device until it is dropped or the interface is
    /// removed, so the device must be declared before the stack, or be `'static`.
    /// Otherwise this is [`add_iface`](Self::add_iface).
    ///
    /// # Errors
    /// - `Full`: if the stack has no room for another interface. Only possible
    ///   without the `alloc` feature, where the limit is
    ///   [`IFACE_COUNT`].
    /// - `UnsupportedMedium`: if the build has no `medium-*` feature for the
    ///   device's medium.
    /// - `HardwareAddrMismatch`: if the hardware address the device reports is
    ///   not of the kind its medium uses.
    pub fn add_iface_borrowed(&mut self, driver: &'d mut dyn Driver) -> Result<IfaceHandle, AddIfaceError> {
        self.add_iface_inner(driver.into())
    }

    fn add_iface_inner(&mut self, driver: MaybeBox<'d, dyn Driver + 'd>) -> Result<IfaceHandle, AddIfaceError> {
        let caps = driver.capabilities();
        let medium = Medium::from_driver(caps.medium).ok_or(AddIfaceError::UnsupportedMedium)?;
        // The medium is supported, so an address kind the build does not have is
        // one of another medium: a mismatch either way.
        let hardware_addr = HardwareAddress::from_driver(driver.hardware_address())
            .filter(|addr| addr.medium() == medium)
            .ok_or(AddIfaceError::HardwareAddrMismatch)?;
        #[allow(unused_mut)]
        let mut ip_addrs = Vec::new();
        if let Some(ll) = link_local_addr(hardware_addr) {
            // Can't fail: the table is empty and holds at least one address.
            let _ = ip_addrs.push(ll);
        }
        // What is left of a buffer for the IP packet after the headroom in front of
        // it caps the MTU.
        let ip_headroom = caps.tx_headroom + crate::iface::link_header_len(medium);
        let ip_room = self
            .inner
            .buf_capacity
            .checked_sub(ip_headroom)
            .filter(|&room| room >= crate::iface::min_ip_room(medium))
            .ok_or(AddIfaceError::BufferTooSmall)?;
        let ip_mtu = crate::iface::ip_mtu(medium, &caps).min(ip_room);
        let index = self.ifaces.add_with(|index| IfaceState {
            handle: IfaceHandle::new(index),
            driver,
            medium,
            caps,
            ip_mtu,
            ip_headroom,
            hardware_addr,
            ip_addrs,
            config_generation: 0,
            dhcpv4: None,
            slaac: None,
            dad: Default::default(),
            last_link_state: crate::driver::LinkState::Down,
            rx_starved: false,
            multicast: crate::multicast::State::new(),
        })?;
        // The link-local address is already assigned, so its solicited-node
        // group is joined before the first configuration change.
        if self.ifaces.get(index).has_link_layer() {
            self.ifaces.get_mut(index).update_solicited_node_groups();
        }
        self.ifaces.get_mut(index).sync_multicast_filter();
        // The driver has no buffer yet, so one is kept for it until its first poll.
        let iface = self.ifaces.get_mut(index);
        self.inner.buffers.set_starved(&mut iface.rx_starved, true);
        Ok(IfaceHandle::new(index))
    }

    /// Let a buffer wait outside the stack, as a [`Buf`].
    ///
    /// For drivers that hand what they transmit to something that may take a
    /// while, like a VPN driver that queues packets for a task that sends them
    /// through a socket. A [`DriverBuf`](crate::driver::DriverBuf) has to come back
    /// to the pool in bounded time. A [`Buf`] may wait as long as it likes.
    ///
    /// The stack keeps a few buffers free, so that every interface can always
    /// receive and the stack can always send a neighbor solicitation. This
    /// refuses if letting the buffer wait would take one of them. The error
    /// hands the buffer back. Drop it then.
    ///
    /// # Panics
    /// Panics if the buffer comes from another stack's pool.
    pub fn keep(&self, buf: crate::driver::DriverBuf) -> Result<Buf, crate::driver::DriverBuf> {
        self.inner.buffers.check_owned(&buf);
        self.inner.buffers.keep(buf)
    }

    /// Borrow an interface from the stack.
    ///
    /// # Panics
    /// Panics if the handle is stale (the interface was removed).
    pub fn iface(&mut self, handle: IfaceHandle) -> Iface<'_, 'd> {
        self.ifaces.get(handle.index()); // Stale handles panic here, not on first use.
        Iface {
            inner: &mut self.inner,
            ifaces: &mut self.ifaces,
            index: handle.index(),
        }
    }

    /// Remove an interface from the stack.
    ///
    /// # Panics
    /// Panics if the handle is stale (the interface was already removed).
    pub fn remove_iface(&mut self, handle: IfaceHandle) {
        let iface = self.ifaces.get_mut(handle.index());
        self.inner.buffers.set_starved(&mut iface.rx_starved, false);
        self.ifaces.remove(handle.index());
        self.inner.neighbor_cache.clear_iface(handle);
        self.inner.routes.purge_iface(handle);
        // Sockets waiting for room on the interface would wait forever. Their retry
        // routes again.
    }

    /// Access the neighbor cache.
    pub fn neighbor_cache(&self) -> &NeighborCache {
        &self.inner.neighbor_cache
    }

    /// Access the neighbor cache for modification.
    pub fn neighbor_cache_mut(&mut self) -> &mut NeighborCache {
        &mut self.inner.neighbor_cache
    }

    /// Access the routing table.
    pub fn routes(&self) -> &Routes {
        &self.inner.routes
    }

    /// Access the routing table for modification.
    pub fn routes_mut(&mut self) -> &mut Routes {
        &mut self.inner.routes
    }

    /// Add a UDP socket to the stack, returning a handle to it.
    ///
    /// # Errors
    /// - `Full`: if the stack has no room for another UDP socket. Only possible
    ///   without the `alloc` feature, where the limit is
    ///   [`UDP_SOCKET_COUNT`].
    pub fn add_udp_socket(&mut self) -> Result<UdpHandle, Full> {
        Ok(UdpHandle::new(self.sockets.udp.add_with(|_| UdpSocketState::new())?))
    }

    /// Remove a UDP socket from the stack.
    ///
    /// # Panics
    /// Panics if the handle is stale (the socket was already removed).
    pub fn remove_udp_socket(&mut self, handle: UdpHandle) {
        self.sockets.udp.remove(handle.index());
    }

    /// Borrow a UDP socket from the stack.
    ///
    /// # Panics
    /// Panics if the handle is stale (the socket was already removed).
    pub fn udp_socket(&mut self, handle: UdpHandle) -> UdpSocket<'_, 'd> {
        self.sockets.udp.get(handle.index()); // Stale handles panic here, not on first use.
        UdpSocket {
            sockets: &mut self.sockets.udp,
            index: handle.index(),
            tx: TxContext {
                inner: &mut self.inner,
                ifaces: &mut self.ifaces,
            },
        }
    }

    /// Add a TCP socket to the stack, with receive and transmit buffers of the
    /// given capacities, returning a handle to it.
    ///
    /// The buffers are allocated on the heap, so this needs the `alloc` feature.
    /// Without it, or to use your own buffers, see
    /// [`add_tcp_socket_with_bufs`](Self::add_tcp_socket_with_bufs).
    ///
    /// The remote only learns about free room in the receive buffer in steps of
    /// half the buffer, or of one MSS if that is smaller. So read data as it
    /// arrives. An application that waits for more than half the receive buffer
    /// to fill before reading any of it can stall the connection.
    ///
    /// # Panics
    /// Panics if the receive buffer is larger than 1 GiB.
    ///
    /// # Errors
    /// - `Full`: if the stack has no room for another TCP socket. Only possible
    ///   without the `alloc` feature, where the limit is
    ///   [`TCP_SOCKET_COUNT`].
    pub fn add_tcp_socket(&mut self, rx_capacity: usize, tx_capacity: usize) -> Result<TcpHandle, Full> {
        self.add_tcp_socket_inner(
            SocketBuffer::new(alloc::vec![0; rx_capacity]),
            SocketBuffer::new(alloc::vec![0; tx_capacity]),
        )
    }

    /// Add a TCP socket to the stack, with borrowed receive and transmit
    /// buffers, and returning a handle to it.
    ///
    /// The stack holds the buffers until it is dropped or the socket is removed,
    /// so they must be declared before the stack, or be `'static`. Otherwise
    /// this is [`add_tcp_socket`](Self::add_tcp_socket).
    ///
    /// ```no_run
    /// # use xarxa::Stack;
    /// # fn add<'d>(stack: &mut Stack<'d>, rx: &'d mut [u8; 4096], tx: &'d mut [u8; 4096]) {
    /// let handle = stack.add_tcp_socket_with_bufs(rx, tx).unwrap();
    /// # }
    /// ```
    ///
    /// # Panics
    /// Panics if the receive buffer is larger than 1 GiB.
    ///
    /// # Errors
    /// - `Full`: if the stack has no room for another TCP socket. Only possible
    ///   without the `alloc` feature, where the limit is
    ///   [`TCP_SOCKET_COUNT`].
    pub fn add_tcp_socket_with_bufs(
        &mut self,
        rx_buffer: &'d mut [u8],
        tx_buffer: &'d mut [u8],
    ) -> Result<TcpHandle, Full> {
        self.add_tcp_socket_inner(SocketBuffer::new(rx_buffer), SocketBuffer::new(tx_buffer))
    }

    fn add_tcp_socket_inner(
        &mut self,
        rx_buffer: SocketBuffer<'d>,
        tx_buffer: SocketBuffer<'d>,
    ) -> Result<TcpHandle, Full> {
        Ok(TcpHandle::new(
            self.sockets
                .tcp
                .add_with(|_| TcpSocketState::new(rx_buffer, tx_buffer))?,
        ))
    }

    /// Remove a TCP socket from the stack.
    ///
    /// No RST is sent, and any buffered data is lost. To close a connection cleanly,
    /// [`TcpSocket::close`] it first and poll until it is fully closed.
    ///
    /// # Panics
    /// Panics if the handle is stale (the socket was already removed).
    pub fn remove_tcp_socket(&mut self, handle: TcpHandle) {
        self.sockets.tcp.remove(handle.index());
    }

    /// Borrow a TCP socket from the stack.
    ///
    /// # Panics
    /// Panics if the handle is stale (the socket was already removed).
    pub fn tcp_socket(&mut self, handle: TcpHandle) -> TcpSocket<'_, 'd> {
        self.sockets.tcp.get(handle.index()); // Stale handles panic here, not on first use.
        TcpSocket {
            sockets: &mut self.sockets.tcp,
            index: handle.index(),
            tx: TxContext {
                inner: &mut self.inner,
                ifaces: &mut self.ifaces,
            },
        }
    }

    /// Borrow the stack context for egress.
    pub(crate) fn tx_context(&mut self) -> TxContext<'_, 'd> {
        TxContext {
            inner: &mut self.inner,
            ifaces: &mut self.ifaces,
        }
    }

    /// Iterate over the interfaces added to the stack.
    ///
    /// See [`IfaceIter`] for how to use it.
    pub fn ifaces(&mut self) -> IfaceIter<'_, 'd> {
        IfaceIter { stack: self, next: 0 }
    }

    /// Iterate over the UDP sockets added to the stack.
    ///
    /// See [`UdpSocketIter`] for how to use it.
    pub fn udp_sockets(&mut self) -> UdpSocketIter<'_, 'd> {
        UdpSocketIter { stack: self, next: 0 }
    }

    /// Iterate over the TCP sockets added to the stack.
    ///
    /// See [`TcpSocketIter`] for how to use it.
    pub fn tcp_sockets(&mut self) -> TcpSocketIter<'_, 'd> {
        TcpSocketIter { stack: self, next: 0 }
    }

    /// Process all pending ingress packets on all ifaces, advance the stack's
    /// internal timers, and transmit everything the TCP sockets have made due.
    ///
    /// `timestamp` is the current time.
    ///
    /// Returns a "poll deadline" instant. It is the earliest expiring timer, and it is always
    /// later than `timestamp`. You should call `poll` at that instant to let it advance timers.
    /// Also call it after a packet is received, a device has room to transmit again after it
    /// had none, or an operation is done on the Stack, a socket or an interface.
    ///
    /// Special cases:
    /// - If it's in the past by the time you check, `poll` should be called again immediately.
    /// - If no timer is pending, or none is due within a day, the deadline is one day after
    ///   `timestamp`. Call `poll` then anyway. [`Instant`]s wrap around, and polling at least
    ///   this often is what keeps the ones the stack holds comparable with the current time.
    pub fn poll(&mut self, timestamp: Instant) -> Instant {
        let now = timestamp;
        self.inner.limits.advance(now);

        // Everything below that has timers checks them against this clock. The ones
        // that haven't fired count toward when to poll next.
        #[allow(unused_mut)]
        let mut clock = Clock::new(timestamp);

        // Expire once before doing work, so expired things aren't used.
        // Do it with a throwaway clock to not count deadlines, since
        // they may be changed by poll work.
        // We do expire again before returning with the real clock.
        self.expire(&mut Clock::new(now));

        // Collect the transmit timestamps the drivers have ready for us.

        // The solicitations due go out before anything else, on every interface.
        // They may take the last free buffer, and they are what the packets waiting
        // on a neighbor need to move again, so nothing else gets to take it first.
        {
            let mut next = 0;
            while let Some(index) = self.ifaces.next_occupied(next) {
                next = index + 1;
                self.poll_neighbor_timers(IfaceHandle::new(index), &mut clock);
            }
        }

        let mut next = 0;
        while let Some(index) = self.ifaces.next_occupied(next) {
            next = index + 1;
            let handle = IfaceHandle::new(index);

            // Give the driver the buffers it wants before the first frame and after each
            // one, so that it never runs short while frames are coming in.
            //
            // It happens before the frame is processed: if the driver just handed over
            // its last buffer, the frame may only wait in the stack if a buffer stays
            // free for the driver.
            refill_rx(&mut self.inner.buffers, self.ifaces.get_mut(index), &mut clock);
            loop {
                let iface = self.ifaces.get_mut(index);
                #[allow(unused_mut)]
                let Some(mut buf) = iface.driver.receive() else { break };
                refill_rx(&mut self.inner.buffers, iface, &mut clock);
                self.inner.buffers.check_owned(&buf);
                self.process(handle, buf, now);
            }

            // `inner` has no user in a build with no link layer and no fragmentation.
            #[allow(unused_variables)]
            let Self { inner, ifaces, .. } = self;
            let iface = ifaces.get_mut(index);

            // Fragments go out before anything else the poll sends on the interface.
            // Those held back for lack of a buffer are retried after TCP, below.

            // Then the packets parked on a neighbor that has resolved. Nothing signals
            // a freed buffer, so those held back behind fragments that wait for one
            // are retried soon.
            if let Err(Blocked::NoBuffer) = inner.flush_resolved_pending(iface) {
                clock.after(POOL_RETRY_DELAY);
            }

            // Spot the link state edges: wake whoever waits on the interface, and on the
            // way back up restart configuration and report multicast memberships.
            // The link may have moved to a different network.
            {
                let link_state = iface.driver.link_state();
                if link_state != iface.last_link_state {
                    iface.last_link_state = link_state;
                    if link_state == crate::driver::LinkState::Up {
                        iface.dhcpv4_reset(&mut self.inner);
                        if let Some(slaac) = iface.slaac.as_mut() {
                            slaac.restart();
                        }
                        // Modified for VTS1176: the addresses may be taken on that
                        // network.
                        if iface.dad.on {
                            iface.dad_restart();
                            iface.multicast.drop_solicited_node_groups();
                            iface.config_changed();
                        }
                        iface.multicast.rejoin();
                    }
                }
            }

            self.ifaces.get_mut(index).dad_expire(&mut clock);

            self.ifaces.get_mut(index).dhcpv4_poll(&mut self.inner, &mut clock);

            self.ifaces.get_mut(index).slaac_poll(&mut self.inner, &mut clock);

            self.ifaces.get_mut(index).multicast_egress(&mut self.inner, &mut clock);

            self.ifaces.get_mut(index).dad_egress(&mut self.inner, &mut clock);
        }

        // Receive what the stack sent itself, as if it had arrived on the interface
        // it was routed to. Only what was queued before: what that sends in turn
        // is received at the next poll, which is due right away.

        // Drive TCP egress: this both acknowledges what ingress just delivered and
        // advances the TCP timers (retransmissions, delayed ACKs, keep-alives,
        // zero-window probes, ...).
        {
            let mut cx = TxContext {
                inner: &mut self.inner,
                ifaces: &mut self.ifaces,
            };
            for (_, socket) in self.sockets.tcp.iter_mut() {
                // A segment the device has no room for goes out when the driver wakes
                // the poll task. Nothing signals a freed buffer, so a segment held back
                // for lack of one, its own or the one of the fragments ahead of it, is
                // retried soon.
                if let Err(Blocked::NoBuffer) = socket.dispatch(&mut cx, &mut clock, crate::tcp::transmit) {
                    clock.after(POOL_RETRY_DELAY);
                }
            }
        }

        // Send what the fragmenters still hold, TCP's segments among them (6LoWPAN
        // fragments those), and retry soon what is held back for lack of a buffer.

        // Wake the sockets whose last send was refused, if what it waited for is
        // there now: room in the device, or room to park on its neighbor. This comes
        // after the poll's own egress above, which has first claim on both. A
        // device still full was just asked again, which arms its wakeup.

        // Expire again with the real clock.
        self.expire(&mut clock);

        // What the poll sent itself is received by the next, right away.

        clock.next()
    }
}

impl<'d> Stack<'d> {
    /// Expire things that need expiring:
    /// - Remove the expired routes and neighbor entries.
    /// - Deprecate the addresses whose preferred lifetime ran out.
    /// - Expire neighbor cache entries.
    fn expire(&mut self, clock: &mut Clock) {
        self.inner.routes.remove_expired(clock);
        self.inner.neighbor_cache.expire(clock);
        for (_, iface) in self.ifaces.iter_mut() {
            crate::iface::expire_preferred(&mut iface.ip_addrs, clock);
        }
    }

    fn process(&mut self, iface: IfaceHandle, buf: DriverBuf, now: Instant) {
        match self.ifaces.get(iface.index()).medium() {
            Medium::Ethernet => self.process_ethernet(iface, buf, now),
            Medium::Ip => self.process_ip(iface, buf, now),
        }
    }

    fn process_ethernet(&mut self, iface: IfaceHandle, mut buf: DriverBuf, now: Instant) {
        let eth_frame = check!(EthernetFrame::new_checked(&mut buf));

        let Some(link_dst) = accept_ethernet(self.ifaces.get(iface.index()), eth_frame.dst_addr()) else {
            return;
        };

        let src_addr = eth_frame.src_addr();
        let ethertype = eth_frame.ethertype();

        // Offer the whole frame to Ethernet-mode raw sockets. Ethertypes the stack
        // itself processes are copied to the socket, everything else is consumed
        // by it.

        buf.pull_front(ETHERNET_HEADER_LEN);

        match ethertype {
            EthernetProtocol::Arp => self.inner.process_arp(self.ifaces.get_mut(iface.index()), buf, now),
            EthernetProtocol::Ipv4 => self.process_ipv4(iface, Some(src_addr), link_dst, buf, now),
            EthernetProtocol::Ipv6 => {
                self.process_ipv6(iface, Some(HardwareAddress::Ethernet(src_addr)), link_dst, buf, now)
            }
            // Drop all other traffic.
            _ => {}
        }
    }

    fn process_ip(&mut self, iface: IfaceHandle, buf: DriverBuf, now: Instant) {
        if buf.is_empty() {
            return;
        }
        match IpVersion::of_packet(&buf) {
            Ok(IpVersion::V4) => self.process_ipv4(iface, None, LinkDst::Unicast, buf, now),
            Ok(IpVersion::V6) => self.process_ipv6(iface, None, LinkDst::Unicast, buf, now),
            Err(_) => {}
        }
    }

    // IPv4 only arrives over Ethernet and IP interfaces; a build with neither
    // medium never calls this.
    /// `eth_src` is the source address of the Ethernet frame the packet arrived
    /// in, `None` on another medium. `link_dst` is how that frame was addressed.
    fn process_ipv4(
        &mut self,
        iface: IfaceHandle,
        eth_src: Option<EthernetAddress>,
        link_dst: LinkDst,
        mut buf: DriverBuf,
        now: Instant,
    ) {
        let _ = now;
        let ipv4_packet = check!(Ipv4Packet::new_checked(&mut buf));

        if ipv4_packet.version() != 4 {
            return;
        }
        let checksum_caps = self.ifaces.get(iface.index()).checksum_caps();
        if !checksum_caps.ipv4.rx && !ipv4_packet.verify_checksum() {
            trace!("ipv4: header checksum incorrect");
            return;
        }
        if ipv4_packet.more_frags() || ipv4_packet.frag_offset() != 0 {
            trace!("ipv4: fragmented packets not supported");
            return;
        }
        let ipv4_packet = check!(Ipv4Packet::new_checked(&mut buf));

        let src_addr = ipv4_packet.src_addr();
        let dst_addr = ipv4_packet.dst_addr();
        let next_header = ipv4_packet.next_header();
        let header_len = ipv4_packet.header_len() as usize;
        let total_len = ipv4_packet.total_len() as usize;

        // The DHCP client sees its replies before the destination check: they may
        // be addressed to the address being leased, which isn't ours yet, or to
        // broadcast.
        if next_header == IpProtocol::Udp && self.ifaces.get(iface.index()).dhcpv4.is_some() {
            let udp_len = match buf.get_mut(header_len..total_len).map(UdpPacket::new_checked) {
                Some(Ok(udp)) if udp.src_port() == DHCP_SERVER_PORT && udp.dst_port() == DHCP_CLIENT_PORT => {
                    if !checksum_caps.udp.rx && !udp.verify_checksum(&IpAddr::V4(src_addr), &IpAddr::V4(dst_addr)) {
                        trace!("dhcp: udp checksum incorrect");
                        return;
                    }
                    Some(udp.len() as usize)
                }
                _ => None,
            };
            if let Some(udp_len) = udp_len {
                let payload = &mut buf[header_len + UDP_HEADER_LEN..header_len + udp_len];
                self.ifaces
                    .get_mut(iface.index())
                    .dhcpv4_process(&mut self.inner, src_addr, payload, now);
                return;
            }
        }

        // Dispatch packets to the DHCP server

        // A packet the stack made for itself has our addresses on both ends, and
        // no link to check them against.
        let dst = if self.inner.local_ingress() {
            DstKind::Unicast
        } else {
            // Discard packets whose source can't be a remote host, but allow
            // unspecified (a host that has no address yet).
            if !src_addr.is_unspecified()
                && (!src_addr.x_is_unicast() || is_own_or_broadcast(&self.ifaces, &IpAddr::V4(src_addr)))
            {
                debug!("ipv4: invalid source address");
                return;
            }

            let iface = self.ifaces.get(iface.index());
            // Ignore IP packets not directed at us, or broadcast, or any of the multicast groups.
            let Some(dst) = iface.v4_dst_kind(dst_addr) else {
                trace!("Rejecting IPv4 packet; not for us");
                return;
            };

            if let Some(eth_src) = eth_src
                && dst == DstKind::Unicast
            {
                self.inner.neighbor_cache.reset_expiry_if_existing(
                    (iface.handle, IpAddr::V4(src_addr)),
                    HardwareAddress::Ethernet(eth_src),
                    now,
                );
            }
            dst
        };
        let info = IngressInfo { iface, link_dst, dst };

        // Strip any trailing padding added by the link layer.
        buf.set_len(total_len);

        // Offer the whole packet to IP-mode raw sockets. Protocols the stack itself
        // processes are copied to the socket, everything else is consumed by it.
        let handled_by_raw = false;

        // Strip the IP header.
        buf.pull_front(header_len);

        match next_header {
            IpProtocol::Icmp => self.process_icmpv4(info, src_addr, dst_addr, buf),
            IpProtocol::Igmp => self.ifaces.get_mut(iface.index()).process_igmp(dst_addr, buf, now),
            IpProtocol::Udp => self.process_udp(
                info,
                IpAddr::V4(src_addr),
                IpAddr::V4(dst_addr),
                header_len,
                handled_by_raw,
                buf,
            ),
            IpProtocol::Tcp => self.process_tcp(info, IpAddr::V4(src_addr), IpAddr::V4(dst_addr), buf, now),
            _ => {
                trace!("ipv4: protocol {} not supported", next_header);
                // ICMP protocol unreachable (RFC 792): restore the IP header so the
                // whole offending packet can be quoted.
                buf.push_front(header_len);
                self.transmit_icmpv4_error(
                    info,
                    buf,
                    Icmpv4Message::DstUnreachable,
                    Icmpv4DstUnreachable::ProtoUnreachable.into(),
                );
            }
        }
    }

    /// Process an ingress TCP segment: validate it and hand it to the matching
    /// socket. Connected sockets match first, by full 4-tuple, then the listeners,
    /// which record SYNs to a listened address in their accept queues and transmit
    /// nothing (the SYN|ACK is sent by the socket the attempt is accepted into).
    /// Unmatched segments, and segments a socket rejects, are answered with an RST.
    ///
    /// That RST is the only thing sent here. Everything else the segment calls
    /// for (data, ACKs, challenge ACKs) the socket sends from its own egress,
    /// which [`Stack::poll`] drives right after ingress processing.
    fn process_tcp(&mut self, info: IngressInfo, src_addr: IpAddr, dst_addr: IpAddr, mut buf: DriverBuf, now: Instant) {
        let iface = info.iface;

        // A segment to a broadcast or multicast address is silently discarded
        // (RFC 9293 §3.9.2.3, MUST-57, and RFC 1122 §4.2.3.10): it must neither
        // reach a listener nor be answered with an RST, which would go out from
        // that address. This is done before any socket sees it.
        if info.dst != DstKind::Unicast {
            trace!("tcp: segment to a broadcast or multicast address, dropping");
            return;
        }

        // Per RFC 1122 §3.2.1.3, the unspecified address must never appear as a source
        // or destination in any IP datagram. Drop such TCP segments early to avoid
        // creating sockets with unspecified peers (which would later panic on egress).
        // The destination was checked to be one of ours above. The IPv4 layer lets
        // an unspecified source through, for DHCP.
        if src_addr.is_unspecified() {
            return;
        }

        let Ok(tcp_packet) = TcpPacket::new_checked(&mut buf) else {
            trace!("tcp: malformed packet");
            return;
        };
        if !self.ifaces.get(iface.index()).checksum_caps().tcp.rx && !tcp_packet.verify_checksum(&src_addr, &dst_addr) {
            trace!("tcp: checksum incorrect");
            return;
        }
        let Ok(tcp_repr) = TcpRepr::parse(&tcp_packet, &src_addr, &dst_addr) else {
            trace!("tcp: malformed packet");
            return;
        };

        // Connected sockets: exact 4-tuple match.
        let mut matched = false;
        let mut result = ProcessResult::None;
        for (_, socket) in self.sockets.tcp.iter_mut() {
            if socket.binding_matches(iface) && socket.accepts(&src_addr, &dst_addr, &tcp_repr) {
                matched = true;
                result = socket.process(now, &src_addr, &dst_addr, &tcp_repr);
                break;
            }
        }

        if !matched {
            // Listeners: a SYN to a listened address is recorded in the accept
            // queue of the most specific matching listener (exact local address
            // beats wildcard), and an RST aimed at a recorded SYN cancels it.
            // Nothing is replied, the handshake starts when the connection is
            // accepted.

            // The packet wasn't handled by a socket: send a TCP RST packet.
            // Never reply to a TCP RST packet with another TCP RST packet.
            if tcp_repr.control != TcpControl::Rst {
                result = ProcessResult::Rst;
            }
        }

        if result == ProcessResult::Rst {
            let reply = TcpSocketState::rst_reply(&tcp_repr);
            self.transmit_tcp_rst(iface, &reply, dst_addr, src_addr, buf);
        }
    }

    /// Build and transmit an RST answering an ingress TCP segment. Best-effort,
    /// like the other replies the stack generates.
    ///
    /// The RST is routed before it is built, since its checksum is the egress
    /// interface's to compute and that is not necessarily the arrival one. It is
    /// dropped if there is no route.
    ///
    /// `buf` is the segment it answers, from its TCP header on. The RST is built
    /// in that same buffer, so it needs no other.
    fn transmit_tcp_rst(
        &mut self,
        arrival: IfaceHandle,
        repr: &TcpRepr<'static>,
        src_addr: IpAddr,
        dst_addr: IpAddr,
        mut buf: DriverBuf,
    ) {
        let Some((route, checksum_caps)) = self.route_reply(arrival, &dst_addr) else {
            return;
        };
        if !self.inner.limits.take(Answer::Reset) {
            return;
        }
        if !crate::tcp::build_tcp_packet_in(&mut buf, route.ip_headroom, repr, &src_addr, &dst_addr, &checksum_caps) {
            trace!("tcp: not enough room for RST");
            return;
        }
        self.transmit_reply(&route, buf, src_addr, dst_addr, IpProtocol::Tcp, 64);
    }

    fn process_icmpv4(&mut self, info: IngressInfo, src_addr: Ipv4Addr, dst_addr: Ipv4Addr, mut buf: DriverBuf) {
        let iface = info.iface;
        let mut icmp_packet = check!(Icmpv4Packet::new_checked(&mut buf));
        if !self.ifaces.get(iface.index()).checksum_caps().icmpv4.rx && !icmp_packet.verify_checksum() {
            trace!("icmpv4: checksum incorrect");
            return;
        }

        match (icmp_packet.msg_type(), icmp_packet.msg_code()) {
            // Respond to echo requests.
            (Icmpv4Message::EchoRequest, 0) => {
                // Ingress let only unicast sources through, and the unspecified
                // one, which can't be answered.
                if src_addr.is_unspecified() {
                    return;
                }
                // Reply from the destination if it is one of our addresses. Only
                // reply to broadcasts for echo replies and not other ICMP
                // messages, and never to groups.
                let reply_src = match info.dst {
                    DstKind::Unicast => dst_addr,
                    DstKind::Broadcast => match self.ifaces.get(iface.index()).ipv4_addr() {
                        Some(addr) => addr,
                        None => return,
                    },
                    DstKind::Multicast => return,
                };

                // Route first: the reply's checksum is the egress interface's to
                // compute, and that interface is not necessarily the arrival one.
                let Some((route, checksum_caps)) = self.route_reply(iface, &IpAddr::V4(src_addr)) else {
                    return;
                };

                // The reply is the request with the message type changed: ident, seq
                // and payload stay put. Reuse the incoming buffer instead of
                // allocating one and copying the payload over.
                if !buf.ensure_headroom(route.ip_headroom + IPV4_HEADER_LEN) {
                    trace!("icmpv4: not enough headroom for echo reply");
                    return;
                }
                if !self.inner.limits.take(Answer::Echo) {
                    return;
                }
                buf.set_meta(crate::driver::PacketMeta::default());
                {
                    let mut reply_icmp = Icmpv4Packet::new_unchecked(&mut buf);
                    reply_icmp.set_msg_type(Icmpv4Message::EchoReply);
                    if !checksum_caps.icmpv4.tx {
                        reply_icmp.fill_checksum();
                    } else {
                        reply_icmp.set_checksum(0);
                    }
                }
                self.transmit_reply(
                    &route,
                    buf,
                    IpAddr::V4(reply_src),
                    IpAddr::V4(src_addr),
                    IpProtocol::Icmp,
                    64,
                );
            }

            // Ignore any echo replies.
            (Icmpv4Message::EchoReply, _) => {}

            // Deliver error messages to the socket whose packet provoked them.
            (msg_type, msg_code) if msg_type.is_error() => {
                if let Some(error) = IcmpError::from_icmpv4(msg_type, msg_code) {
                    let mtu = icmp_packet.next_hop_mtu() as usize;
                    self.deliver_icmp_error(error, mtu, icmp_packet.data_mut());
                }
            }

            _ => {}
        }
    }

    /// Deliver an ICMP error message to the socket whose packet provoked it.
    ///
    /// `quote` is the offending packet quoted in the error, a packet *we sent*, so
    /// its source identifies the socket's local address and its destination the
    /// remote. UDP demux scores the sockets like ordinary ingress (most specific
    /// match wins). TCP demux is by exact 4-tuple, and the socket additionally
    /// validates the quoted sequence number against its send window, so blindly
    /// spoofed errors cannot reset connections (RFC 5927).
    ///
    /// Modified for VTS1176: `mtu` is what the message says, if it is that the packet
    /// was too big. It is only of use to TCP.
    fn deliver_icmp_error(&mut self, error: IcmpError, mtu: usize, quote: &mut [u8]) {
        let Some(quoted) = parse_quoted_packet(quote) else {
            trace!("icmp error: quote too short to identify a flow, ignoring");
            return;
        };
        let local = SocketAddr::new(quoted.src_addr, quoted.src_port);
        let remote = SocketAddr::new(quoted.dst_addr, quoted.dst_port);
        match quoted.protocol {
            IpProtocol::Udp => crate::udp::process_icmp_error(&mut self.sockets.udp, error, local, remote),
            IpProtocol::Tcp => {
                let sockets = &mut self.sockets.tcp;
                if error == IcmpError::PacketTooBig {
                    crate::tcp::process_too_big(sockets, mtu, quoted.ip_len, local, remote, quoted.tcp_seq)
                } else {
                    crate::tcp::process_icmp_error(sockets, error, local, remote, quoted.tcp_seq)
                }
            }
            _ => {}
        }
    }

    /// `ll_src` is the link-layer source address of the frame the packet arrived
    /// in, `None` on a medium without link-layer addresses. `link_dst` is how
    /// that frame was addressed.
    pub(crate) fn process_ipv6(
        &mut self,
        iface: IfaceHandle,
        ll_src: Option<HardwareAddress>,
        link_dst: LinkDst,
        mut buf: DriverBuf,
        now: Instant,
    ) {
        let ipv6_packet = check!(Ipv6Packet::new_checked(&mut buf));

        if ipv6_packet.version() != 6 {
            return;
        }

        let src_addr = ipv6_packet.src_addr();
        let dst_addr = ipv6_packet.dst_addr();
        let hop_limit = ipv6_packet.hop_limit();
        let next_header = ipv6_packet.next_header();
        let payload_len = ipv6_packet.payload_len() as usize;

        // A packet the stack made for itself has our addresses on both ends, and
        // no link to check them against.
        let dst = if self.inner.local_ingress() {
            DstKind::Unicast
        } else {
            // Discard packets whose source can't be a remote host.
            // Modified for VTS1176: but let the probes of duplicate address detection
            // through (RFC 4862 §5.4.2).
            let probe = src_addr.is_unspecified()
                && dst_addr.is_solicited_node_multicast()
                && next_header == IpProtocol::Icmpv6;
            if !(src_addr.x_is_unicast() || probe) || is_own_or_broadcast(&self.ifaces, &IpAddr::V6(src_addr)) {
                debug!("ipv6: invalid source address");
                return;
            }

            let iface = self.ifaces.get(iface.index());
            let Some(dst) = iface.v6_dst_kind(dst_addr) else {
                trace!("Rejecting IPv6 packet; not for us");
                return;
            };

            if let Some(ll_src) = ll_src
                && dst == DstKind::Unicast
            {
                self.inner
                    .neighbor_cache
                    .reset_expiry_if_existing((iface.handle, IpAddr::V6(src_addr)), ll_src, now);
            }
            dst
        };
        let info = IngressInfo { iface, link_dst, dst };

        // Strip any trailing padding added by the link layer.
        buf.set_len(IPV6_HEADER_LEN + payload_len);

        // Hop-by-hop options (RFC 8200 §4.3): walk the options, then continue at the
        // upper-layer header behind the extension header. `l4_offset` is where that
        // header starts, `nh_offset` is the offset of the field naming it, quoted in
        // the "unrecognized next header" error pointer.
        let (next_header, l4_offset, nh_offset) = if next_header == IpProtocol::HopByHop {
            match check!(process_hop_by_hop(&buf[IPV6_HEADER_LEN..])) {
                HopByHopAction::Continue { next_header, ext_len } => {
                    (next_header, IPV6_HEADER_LEN + ext_len, IPV6_HEADER_LEN)
                }
                HopByHopAction::Discard => return,
                HopByHopAction::DiscardSendError {
                    pointer,
                    allow_multicast_dst,
                } => {
                    self.transmit_icmpv6_error(
                        info,
                        buf,
                        Icmpv6Message::ParamProblem,
                        Icmpv6ParamProblem::UnrecognizedOption.into(),
                        pointer,
                        allow_multicast_dst,
                    );
                    return;
                }
            }
        } else {
            // 6 is the offset of the fixed header's next header field.
            (next_header, IPV6_HEADER_LEN, 6)
        };

        // Offer the whole packet to IP-mode raw sockets. Protocols the stack itself
        // processes are copied to the socket, everything else is consumed by it.
        let handled_by_raw = false;

        // Strip the IP header (and any extension headers).
        buf.pull_front(l4_offset);

        match next_header {
            IpProtocol::Icmpv6 => self.process_icmpv6(info, ll_src, src_addr, dst_addr, hop_limit, buf, now),
            IpProtocol::Udp => self.process_udp(
                info,
                IpAddr::V6(src_addr),
                IpAddr::V6(dst_addr),
                l4_offset,
                handled_by_raw,
                buf,
            ),
            IpProtocol::Tcp => self.process_tcp(info, IpAddr::V6(src_addr), IpAddr::V6(dst_addr), buf, now),
            _ => {
                trace!("ipv6: protocol {} not supported", next_header);
                // ICMPv6 parameter problem, unrecognized next header (RFC 4443
                // §3.4): restore the headers so the whole offending packet can be
                // quoted. The pointer names the next header field that held the
                // unrecognized value.
                buf.push_front(l4_offset);
                self.transmit_icmpv6_error(
                    info,
                    buf,
                    Icmpv6Message::ParamProblem,
                    Icmpv6ParamProblem::UnrecognizedNxtHdr.into(),
                    nh_offset as u32,
                    false,
                );
            }
        }
    }

    fn process_icmpv6(
        &mut self,
        info: IngressInfo,
        ll_src: Option<HardwareAddress>,
        src_addr: Ipv6Addr,
        dst_addr: Ipv6Addr,
        hop_limit: u8,
        mut buf: DriverBuf,
        now: Instant,
    ) {
        let iface = info.iface;

        let mut icmp_packet = check!(Icmpv6Packet::new_checked(&mut buf));
        if !self.ifaces.get(iface.index()).checksum_caps().icmpv6.rx
            && !icmp_packet.verify_checksum(&src_addr, &dst_addr)
        {
            trace!("icmpv6: checksum incorrect");
            return;
        }

        // Only a probe of duplicate address detection may come from nowhere.
        if src_addr.is_unspecified() && icmp_packet.msg_type() != Icmpv6Message::NeighborSolicit {
            return;
        }

        match icmp_packet.msg_type() {
            // Respond to echo requests.
            Icmpv6Message::EchoRequest => {
                // The destination is one of our addresses or a group. Reply from
                // it if it is an address.
                let reply_src = if info.dst == DstKind::Unicast {
                    dst_addr
                } else {
                    let iface = self.ifaces.get(iface.index());
                    let Some(addr) = iface.source_address_ipv6(&src_addr) else {
                        return;
                    };
                    addr
                };

                // Route first: the reply's checksum is the egress interface's to
                // compute, and that interface is not necessarily the arrival one.
                let Some((route, checksum_caps)) = self.route_reply(iface, &IpAddr::V6(src_addr)) else {
                    return;
                };

                // The reply is the request with the message type changed: ident, seq
                // and payload stay put. Reuse the incoming buffer instead of
                // allocating one and copying the payload over.
                if !buf.ensure_headroom(route.ip_headroom + IPV6_HEADER_LEN) {
                    trace!("icmpv6: not enough headroom for echo reply");
                    return;
                }
                if !self.inner.limits.take(Answer::Echo) {
                    return;
                }
                buf.set_meta(crate::driver::PacketMeta::default());
                {
                    let mut reply_icmp = Icmpv6Packet::new_unchecked(&mut buf);
                    reply_icmp.set_msg_type(Icmpv6Message::EchoReply);
                    if !checksum_caps.icmpv6.tx {
                        reply_icmp.fill_checksum(&reply_src, &src_addr);
                    } else {
                        reply_icmp.set_checksum(0);
                    }
                }
                self.transmit_reply(
                    &route,
                    buf,
                    IpAddr::V6(reply_src),
                    IpAddr::V6(src_addr),
                    IpProtocol::Icmpv6,
                    64,
                );
            }

            // Ignore any echo replies.
            Icmpv6Message::EchoReply => {}

            // Deliver error messages to the socket whose packet provoked them.
            msg_type if msg_type.is_error() => {
                if let Some(error) = IcmpError::from_icmpv6(msg_type, icmp_packet.msg_code()) {
                    let mtu = icmp_packet.pkt_too_big_mtu() as usize;
                    self.deliver_icmp_error(error, mtu, icmp_packet.payload_mut());
                }
            }

            // NDISC is only processed if the packet arrived with the un-decremented
            // hop limit, and only on mediums with link-layer addresses.
            Icmpv6Message::NeighborSolicit if hop_limit == 0xff && ll_src.is_some() => self
                .inner
                .process_ndisc_solicit(self.ifaces.get_mut(iface.index()), src_addr, dst_addr, buf, now),

            Icmpv6Message::NeighborAdvert if hop_limit == 0xff && ll_src.is_some() => {
                self.inner
                    .process_ndisc_advert(self.ifaces.get_mut(iface.index()), dst_addr, &mut icmp_packet, now)
            }

            // [RFC 3810 § 6.2], reception checks
            Icmpv6Message::MldQuery if hop_limit == 1 && src_addr.is_link_local() => self
                .ifaces
                .get_mut(iface.index())
                .process_mldv2(&mut self.inner, dst_addr, &icmp_packet, now),

            // RFC 4861 §6.1.2: a router advertisement is only valid from a link-local
            // source, with the un-decremented hop limit.
            Icmpv6Message::RouterAdvert
                if hop_limit == 0xff
                    && ll_src.is_some()
                    && src_addr.is_link_local()
                    && (dst_addr == IPV6_LINK_LOCAL_ALL_NODES || dst_addr.is_link_local()) =>
            {
                self.ifaces.get_mut(iface.index()).slaac_process_advertisement(
                    &mut self.inner,
                    src_addr,
                    &mut icmp_packet,
                    now,
                )
            }

            _ => {}
        }
    }

    /// Advance the solicitation retransmission timers of the neighbors being resolved
    /// on this interface, retransmitting solicitations and failing resolutions that
    /// exhausted their probes.
    fn poll_neighbor_timers(&mut self, iface: IfaceHandle, clock: &mut Clock) {
        let now = clock.now();
        let mut cursor = 0;
        while let Some(event) = self.inner.neighbor_cache.poll_retransmit(iface, now, &mut cursor) {
            match event {
                ProbeEvent::Retransmit(addr) => {
                    debug!("neighbor {} still unresolved, retransmitting solicitation", addr);
                    // Only a solicitation that went out counts toward giving up.
                    // One that didn't stays due. A full device wakes the poll task
                    // once it has room, and nothing signals a freed buffer.
                    match self.inner.solicit_neighbor(self.ifaces.get_mut(iface.index()), addr) {
                        Ok(()) => self.inner.neighbor_cache.probe_sent(&(iface, addr), now),
                        Err(blocked) => blocked.schedule_retry(clock),
                    }
                }
                ProbeEvent::Failed(addr, parked) => {
                    debug!("neighbor {} resolution failed, dropping the packet parked on it", addr);
                    // RFC 4861 §7.3.3: answer the packet parked on the failed
                    // resolution with an ICMP destination unreachable error.
                    if let Some(packet) = parked {
                        self.deliver_neighbor_failure_error(iface, packet.into_driver_buf(), now);
                    }
                }
            }
        }
    }

    /// Turn a packet whose neighbor resolution failed into the ICMP destination
    /// unreachable error about it, and deliver that back through local ingress
    /// processing. The error is built in the packet's own buffer, so this needs
    /// no other.
    ///
    /// Queued packets are locally generated (nothing is forwarded), so the sender
    /// the error must reach is a local socket. The error is fed into ingress,
    /// where the erring TCP/UDP socket, or a raw-socket ping application,
    /// receives it, rather than transmitted to the wire. `orig` is the queued
    /// packet, a whole IP frame.
    fn deliver_neighbor_failure_error(&mut self, iface: IfaceHandle, mut orig: DriverBuf, now: Instant) {
        match IpVersion::of_packet(&orig) {
            Ok(IpVersion::V4) => {
                let (src_addr, header_len, next_header) = {
                    let packet = Ipv4Packet::new_unchecked(&mut orig);
                    (packet.src_addr(), packet.header_len() as usize, packet.next_header())
                };
                // Never generate an ICMP error about an ICMP error (RFC 1122 §3.2.2).
                if next_header == IpProtocol::Icmp
                    && orig.get(header_len).is_some_and(|&t| Icmpv4Message::from(t).is_error())
                {
                    return;
                }
                // The source is ours, or unspecified (DHCP).
                if !src_addr.x_is_unicast() {
                    return;
                }
                let Some(reply_src) = self.ifaces.get(iface.index()).get_source_address_ipv4(&src_addr) else {
                    return;
                };
                // The error is fed back through local ingress processing rather
                // than transmitted, so no device is going to fill its checksums in.
                // No link layer either, so no headroom beyond the IP header.
                let checksum_caps = ChecksumCapabilities::default();
                if !make_icmpv4_error(
                    &mut orig,
                    0,
                    Icmpv4Message::DstUnreachable,
                    Icmpv4DstUnreachable::HostUnreachable.into(),
                    &checksum_caps,
                ) {
                    return;
                }
                push_ipv4_header(&mut orig, reply_src, src_addr, IpProtocol::Icmp, 64, &checksum_caps);
                self.inner.local_ingress = true;
                self.process_ipv4(iface, None, LinkDst::Unicast, orig, now);
                self.inner.local_ingress = false;
            }
            Ok(IpVersion::V6) => {
                let (src_addr, next_header) = {
                    let packet = Ipv6Packet::new_unchecked(&mut orig);
                    (packet.src_addr(), packet.next_header())
                };
                // Never generate an ICMP error about an ICMP error (RFC 4443 §2.4).
                if next_header == IpProtocol::Icmpv6
                    && orig
                        .get(IPV6_HEADER_LEN)
                        .is_some_and(|&t| Icmpv6Message::from(t).is_error())
                {
                    return;
                }
                if !src_addr.x_is_unicast() {
                    return;
                }
                let reply_src = self.ifaces.get(iface.index()).get_source_address_ipv6(&src_addr);
                // The error is fed back through local ingress processing rather
                // than transmitted, so no device is going to fill its checksums in.
                // No link layer either, so no headroom beyond the IP header.
                if !make_icmpv6_error(
                    &mut orig,
                    0,
                    &reply_src,
                    &src_addr,
                    Icmpv6Message::DstUnreachable,
                    Icmpv6DstUnreachable::AddrUnreachable.into(),
                    0,
                    &ChecksumCapabilities::default(),
                ) {
                    return;
                }
                push_ipv6_header(&mut orig, reply_src, src_addr, IpProtocol::Icmpv6, 64);
                self.inner.local_ingress = true;
                self.process_ipv6(iface, None, LinkDst::Unicast, orig, now);
                self.inner.local_ingress = false;
            }
            Err(_) => {}
        }
    }

    /// Transmit an ICMPv4 error message in reply to the ingress packet in `orig`
    /// (a whole IP packet, starting at the IP header, quoted in the error). The
    /// error is built in `orig` itself.
    ///
    /// Errors are only sent when both the source and the destination of the
    /// offending packet are unicast (RFC 1122 §3.2.2): none about broadcast or
    /// multicast traffic, at the IP or the link layer, and none to non-unicast
    /// senders. Ingress let only unicast sources through, and the unspecified
    /// one.
    pub(crate) fn transmit_icmpv4_error(
        &mut self,
        info: IngressInfo,
        mut orig: DriverBuf,
        msg_type: Icmpv4Message,
        msg_code: u8,
    ) {
        let (src_addr, dst_addr) = {
            let packet = Ipv4Packet::new_unchecked(&mut orig);
            (packet.src_addr(), packet.dst_addr())
        };
        if src_addr.is_unspecified() || !info.is_unicast() {
            return;
        }
        let Some((route, checksum_caps)) = self.route_reply(info.iface, &IpAddr::V4(src_addr)) else {
            return;
        };
        if !self.inner.limits.take(Answer::Error) {
            return;
        }
        if !make_icmpv4_error(&mut orig, route.ip_headroom, msg_type, msg_code, &checksum_caps) {
            return;
        }
        self.transmit_reply(
            &route,
            orig,
            IpAddr::V4(dst_addr),
            IpAddr::V4(src_addr),
            IpProtocol::Icmp,
            64,
        );
    }

    /// Transmit an ICMPv6 error message in reply to the ingress packet in `orig`
    /// (a whole IP packet, starting at the IP header, quoted in the error). The
    /// error is built in `orig` itself.
    ///
    /// Errors are never sent to non-unicast sources, nor about packets to a
    /// multicast address or sent as a link-layer multicast or broadcast (RFC 4443
    /// §2.4 e.3 to e.5). The exception is an unrecognized hop-by-hop option
    /// whose type demands the error even then (`allow_multicast_dst`). Ingress
    /// let only unicast sources through.
    pub(crate) fn transmit_icmpv6_error(
        &mut self,
        info: IngressInfo,
        mut orig: DriverBuf,
        msg_type: Icmpv6Message,
        msg_code: u8,
        pointer: u32,
        allow_multicast_dst: bool,
    ) {
        let (src_addr, dst_addr) = {
            let packet = Ipv6Packet::new_unchecked(&mut orig);
            (packet.src_addr(), packet.dst_addr())
        };
        if !info.is_unicast() && !allow_multicast_dst {
            return;
        }
        let reply_src = if info.dst == DstKind::Unicast {
            dst_addr
        } else {
            let Some(addr) = self.ifaces.get(info.iface.index()).source_address_ipv6(&src_addr) else {
                return;
            };
            addr
        };
        let Some((route, checksum_caps)) = self.route_reply(info.iface, &IpAddr::V6(src_addr)) else {
            return;
        };
        if !self.inner.limits.take(Answer::Error) {
            return;
        }
        if !make_icmpv6_error(
            &mut orig,
            route.ip_headroom,
            &reply_src,
            &src_addr,
            msg_type,
            msg_code,
            pointer,
            &checksum_caps,
        ) {
            return;
        }
        self.transmit_reply(
            &route,
            orig,
            IpAddr::V6(reply_src),
            IpAddr::V6(src_addr),
            IpProtocol::Icmpv6,
            64,
        );
    }

    /// Route a locally-generated reply to an ingress packet that arrived on
    /// `arrival`, and report which checksums its egress interface computes.
    ///
    /// Replies are routed like any other egress ([`TxContext::route_reply`]), so
    /// they may leave a different interface than the packet came in on, and it is
    /// that interface, not the arrival one, whose checksum capabilities the reply
    /// is built with. Routing therefore comes before building. `None` if there is
    /// no route to the destination, in which case the reply is dropped.
    fn route_reply(&mut self, arrival: IfaceHandle, dst_addr: &IpAddr) -> Option<(EgressRoute, ChecksumCapabilities)> {
        let route = match self.tx_context().route_reply(arrival, dst_addr) {
            Some(route) => route,
            None => {
                debug!("no route to {}, dropping reply", dst_addr);
                return None;
            }
        };
        let checksum_caps = self.tx_context().checksum_caps(&route);
        Some((route, checksum_caps))
    }

    /// Transmit a locally-generated reply, routed by [`route_reply`](Self::route_reply).
    ///
    /// Best-effort: a reply that would have to wait and can't is dropped. The
    /// peer sends again what it answers.
    fn transmit_reply(
        &mut self,
        route: &EgressRoute,
        buf: DriverBuf,
        src_addr: IpAddr,
        dst_addr: IpAddr,
        next_header: IpProtocol,
        hop_limit: u8,
    ) {
        let _ = self
            .tx_context()
            .transmit_ip(route, buf, src_addr, dst_addr, next_header, hop_limit);
    }
}

// The link-level machinery: ARP and NDISC, the neighbor cache, and frame
// transmission. These are `StackInner` methods operating on one interface,
// because they serve both ingress (above) and socket egress (`TxContext`).
impl StackInner {
    fn process_arp(&mut self, iface: &mut IfaceState<'_>, mut buf: DriverBuf, now: Instant) {
        let arp_packet = check!(ArpPacket::new_checked(&mut buf));

        if arp_packet.hardware_type() != ArpHardware::Ethernet
            || arp_packet.protocol_type() != EthernetProtocol::Ipv4
            || arp_packet.hardware_len() != 6
            || arp_packet.protocol_len() != 4
        {
            return;
        }

        let operation = arp_packet.operation();
        let source_hardware_addr = EthernetAddress::from_bytes(arp_packet.source_hardware_addr());
        let source_protocol_addr = Ipv4Addr::from(<[u8; 4]>::try_from(arp_packet.source_protocol_addr()).unwrap());
        let target_protocol_addr = Ipv4Addr::from(<[u8; 4]>::try_from(arp_packet.target_protocol_addr()).unwrap());

        // RFC 826 merges an existing sender mapping before checking the target.
        // In particular, gratuitous ARP must replace an old hardware address.
        // Only packets aimed at us may create an unsolicited cache entry. The rest
        // of the ARP traffic on the link is ignored here, before the checks below
        // log anything about it.
        let for_us = iface.has_ip_addr(target_protocol_addr.into());
        if !for_us
            && !self
                .neighbor_cache
                .contains(&(iface.handle, IpAddr::V4(source_protocol_addr)))
        {
            return;
        }

        // Only process REQUEST and RESPONSE.
        if !matches!(operation, ArpOperation::Request | ArpOperation::Reply) {
            debug!("arp: unknown operation code");
            return;
        }

        // Discard packets with non-unicast source addresses.
        if !source_protocol_addr.x_is_unicast() || !source_hardware_addr.is_unicast() {
            debug!("arp: non-unicast source address");
            return;
        }

        if !iface.in_same_network(&IpAddr::V4(source_protocol_addr)) {
            debug!("arp: source IP address not in same network as us");
            return;
        }

        self.fill_neighbor(
            iface,
            IpAddr::V4(source_protocol_addr),
            HardwareAddress::Ethernet(source_hardware_addr),
            now,
        );

        if for_us && operation == ArpOperation::Request && self.limits.take(Answer::Neighbor) {
            // The reply is built in the request's own buffer, so it needs no
            // other. Nothing of the request is kept: the buffer is laid out
            // anew, with no copy, and every byte of the reply is written below.
            let mut reply = buf;
            let headroom = iface.caps.tx_headroom + ETHERNET_HEADER_LEN;
            if headroom + ARP_BUFFER_LEN > reply.capacity() {
                trace!("arp: no room for reply");
                return;
            }
            reply.reserve(headroom);
            reply.set_len(ARP_BUFFER_LEN);
            reply.set_meta(crate::driver::PacketMeta::default());
            {
                let mut arp_reply = ArpPacket::new_unchecked(&mut reply);
                arp_reply.set_hardware_type(ArpHardware::Ethernet);
                arp_reply.set_protocol_type(EthernetProtocol::Ipv4);
                arp_reply.set_hardware_len(6);
                arp_reply.set_protocol_len(4);
                arp_reply.set_operation(ArpOperation::Reply);
                arp_reply.set_source_hardware_addr(iface.ethernet_addr().as_bytes());
                arp_reply.set_source_protocol_addr(&target_protocol_addr.octets());
                arp_reply.set_target_hardware_addr(source_hardware_addr.as_bytes());
                arp_reply.set_target_protocol_addr(&source_protocol_addr.octets());
            }
            self.transmit_ethernet(iface, source_hardware_addr, reply, EthernetProtocol::Arp);
        }
    }

    ///
    /// `buf` is the solicitation, from its ICMPv6 header on. The advertisement
    /// that answers it is built in that same buffer, so it needs no other.
    fn process_ndisc_solicit(
        &mut self,
        iface: &mut IfaceState<'_>,
        src_addr: Ipv6Addr,
        dst_addr: Ipv6Addr,
        mut buf: DriverBuf,
        now: Instant,
    ) {
        let icmp_packet = &mut Icmpv6Packet::new_unchecked(&mut buf);
        if icmp_packet.msg_code() != 0 {
            return;
        }

        let target_addr = icmp_packet.target_addr();
        let lladdr = check!(ndisc_lladdr_option(
            icmp_packet,
            NdiscOptionType::SourceLinkLayerAddr,
            iface.medium()
        ));

        // Modified for VTS1176: duplicate address detection, ours and that of others.
        let probe = src_addr.is_unspecified();
        if probe && (lladdr.is_some() || !dst_addr.is_solicited_node_multicast()) {
            return; // RFC 4861 §7.1.1
        }
        if iface.is_tentative(target_addr) {
            // RFC 4862 §5.4.3: never answer. Another host that checks the same address
            // makes it a duplicate for both. Our own probe may come back if the link
            // has a loop (RFC 7527).
            if probe && ndisc_nonce(icmp_packet) != Some(iface.dad.nonce) {
                iface.dad_failed(target_addr);
            }
            return;
        }

        if let Some(lladdr) = lladdr {
            if !lladdr.is_unicast() || !target_addr.x_is_unicast() {
                return;
            }
            // Modified for VTS1176: RFC 4861 §7.2.3, a question about somebody
            // else's address must be ignored, so nothing is learned from it.
            if !iface.has_ip_addr(target_addr.into()) {
                return;
            }
            self.fill_neighbor(iface, IpAddr::V6(src_addr), lladdr, now);
        }

        // RFC 4861 §7.2.3: the destination is either the target's solicited-node
        // multicast (address resolution) or one of our unicast addresses (a
        // unicast NUD probe). Answer both.
        if (iface.has_solicited_node(dst_addr) || iface.has_ip_addr(dst_addr.into()))
            && iface.has_ip_addr(target_addr.into())
            && self.limits.take(Answer::Neighbor)
        {
            // Neighbor advert: NA header (24 bytes) plus the target link-layer
            // address option. Nothing of the solicitation is kept: the buffer is
            // laid out anew, with no copy, and every byte of the advert is
            // written below.
            let to = if probe { IPV6_LINK_LOCAL_ALL_NODES } else { src_addr };
            let mut reply = buf;
            let opt_len = lladdr_option_len(iface.hardware_addr);
            let headroom = iface.ip_headroom + IPV6_HEADER_LEN;
            if headroom + 24 + opt_len > reply.capacity() {
                trace!("ndisc: no room for neighbor advert");
                return;
            }
            reply.reserve(headroom);
            reply.set_len(24 + opt_len);
            reply.set_meta(crate::driver::PacketMeta::default());
            {
                let mut na = Icmpv6Packet::new_unchecked(&mut reply);
                na.set_msg_type(Icmpv6Message::NeighborAdvert);
                na.set_msg_code(0);
                na.clear_reserved();
                // RFC 4861 §7.2.4: a probe has no address to answer to, so everyone hears
                // that this one is taken.
                na.set_neighbor_flags(if probe {
                    NdiscNeighborFlags::OVERRIDE
                } else {
                    NdiscNeighborFlags::SOLICITED | NdiscNeighborFlags::OVERRIDE
                });
                na.set_target_addr(target_addr);
                write_lladdr_option(
                    na.payload_mut(),
                    NdiscOptionType::TargetLinkLayerAddr,
                    iface.hardware_addr,
                );
                if !iface.checksum_caps().icmpv6.tx {
                    na.fill_checksum(&target_addr, &to);
                } else {
                    na.set_checksum(0);
                }
            }
            self.transmit_ndisc(iface, reply, target_addr, to);
        }
    }

    /// Process a received neighbor advertisement, per RFC 4861 §7.2.5.
    ///
    /// The cache is keyed on the advertisement's *target* address, and an
    /// advertisement for a target with no entry is discarded: we never asked
    /// about it. The cache has no STALE state and does no NUD, so the cases
    /// the RFC answers with "set STALE" keep the entry as it is (§7.2.5 I.a) or
    /// record the new address as reachable (§7.2.5 II), and the IsRouter flag
    /// is not tracked.
    fn process_ndisc_advert(
        &mut self,
        iface: &mut IfaceState<'_>,
        dst_addr: Ipv6Addr,
        icmp_packet: &mut Icmpv6Packet<'_>,
        now: Instant,
    ) {
        // Validation, RFC 4861 §7.1.2. Hop limit and length were checked by the caller.
        if icmp_packet.msg_code() != 0 {
            return;
        }
        let flags = icmp_packet.neighbor_flags();
        let target_addr = icmp_packet.target_addr();
        if !target_addr.x_is_unicast() {
            return;
        }
        if dst_addr.is_multicast() && flags.contains(NdiscNeighborFlags::SOLICITED) {
            return;
        }
        let lladdr = check!(ndisc_lladdr_option(
            icmp_packet,
            NdiscOptionType::TargetLinkLayerAddr,
            iface.medium()
        ));
        if let Some(lladdr) = lladdr
            && !lladdr.is_unicast()
        {
            return;
        }

        // RFC 4862 §5.4.4: the address we were about to use belongs to somebody.
        if iface.is_tentative(target_addr) {
            iface.dad_failed(target_addr);
            return;
        }

        let ip_addr = IpAddr::V6(target_addr);
        let Some(entry) = self.neighbor_cache.get(iface.handle, ip_addr) else {
            trace!("ndisc: advertisement for unknown target {}, discarded", target_addr);
            return;
        };
        match entry.state {
            NeighborState::Incomplete => {
                // The Override flag is ignored in the INCOMPLETE state.
                let Some(lladdr) = lladdr else {
                    return;
                };
                self.fill_neighbor(iface, ip_addr, lladdr, now);
            }
            NeighborState::Reachable {
                hardware_addr: cached, ..
            }
            | NeighborState::Stale { hardware_addr: cached } => {
                let lladdr = lladdr.unwrap_or(cached);
                if !flags.contains(NdiscNeighborFlags::OVERRIDE) && lladdr != cached {
                    // §7.2.5 I: the cache keeps its address.
                    return;
                }
                // §7.2.5 II: a supplied address is inserted, and a solicited
                // advertisement confirms reachability.
                if lladdr != cached || flags.contains(NdiscNeighborFlags::SOLICITED) {
                    self.fill_neighbor(iface, ip_addr, lladdr, now);
                }
            }
        }
    }

    /// Send a solicitation (ARP request / NDISC neighbor solicit) for the given address.
    ///
    /// The error says why it didn't go out: no room in the device, or no packet
    /// buffer. Nothing was sent then, and the caller tries again.
    fn solicit_neighbor(&mut self, iface: &mut IfaceState<'_>, addr: IpAddr) -> Result<(), Blocked> {
        match addr {
            IpAddr::V4(addr) => self.transmit_arp_request(iface, addr),
            // IPv4 is never dispatched to an 802.15.4 interface (`dispatch_ip`),
            // so no IPv4 resolution ever starts without Ethernet.
            IpAddr::V6(addr) => self.transmit_ndisc_solicit(iface, addr),
        }
    }

    /// Fill the neighbor cache, and flush any packets that were queued waiting for
    /// this neighbor to resolve.
    pub(crate) fn fill_neighbor(
        &mut self,
        iface: &mut IfaceState<'_>,
        addr: IpAddr,
        hardware_addr: HardwareAddress,
        now: Instant,
    ) {
        let key = (iface.handle, addr);
        self.neighbor_cache.fill(key, hardware_addr, now);
        // This runs during ingress. If the interface has no room, the packet stays
        // parked, and `flush_resolved_pending` retries it later in the same poll.
        if self.neighbor_cache.has_parked(&key) {
            if iface.can_transmit_new_packet().is_err() {
                trace!("neighbor: interface has no room, {} stays parked", addr);
                return;
            }
            // NOTE(unwrap): checked by `has_parked` above.
            let buf = unwrap!(self.neighbor_cache.take_parked(&key));
            trace!("neighbor: {} resolved, sending parked packet", addr);
            self.transmit_link(iface, hardware_addr, buf, addr);
        }
    }

    /// Hand a parked IP packet whose next hop resolved to `hardware_addr` to the
    /// link layer of the interface's medium. `dst_addr` names the IP version.
    fn transmit_link(
        &mut self,
        iface: &mut IfaceState<'_>,
        hardware_addr: HardwareAddress,
        buf: Buf,
        dst_addr: IpAddr,
    ) {
        match hardware_addr {
            HardwareAddress::Ethernet(hardware_addr) => {
                // Only IPv4 is parked larger than the MTU, to be fragmented.
                let ethertype = match dst_addr {
                    IpAddr::V4(_) => EthernetProtocol::Ipv4,
                    IpAddr::V6(_) => EthernetProtocol::Ipv6,
                };
                self.transmit_ethernet(iface, hardware_addr, buf.into_driver_buf(), ethertype)
            }
            // It may move on to the fragmenter, where it waits again.
            HardwareAddress::Ip => unreachable!(),
        }
    }

    /// Retry the packets parked on this interface whose neighbor is resolved:
    /// they were left parked because the interface took no new packet when the
    /// resolution came in. The error says what they wait for.
    pub(crate) fn flush_resolved_pending(&mut self, iface: &mut IfaceState<'_>) -> Result<(), Blocked> {
        let mut cursor = 0;
        while let Some(index) = self.neighbor_cache.next_resolved_parked(iface.handle, cursor) {
            if let Err(blocked) = iface.can_transmit_new_packet() {
                trace!("neighbor: interface has no room, parked packets stay");
                return Err(blocked);
            }
            let (addr, hardware_addr, buf) = self.neighbor_cache.take_parked_at(index);
            trace!("neighbor: {} resolved, sending parked packet", addr);
            self.transmit_link(iface, hardware_addr, buf, addr);
            cursor = index + 1;
        }
        Ok(())
    }

    /// Look up the destination hardware address for an egress packet, sending a
    /// solicitation (ARP request / NDISC neighbor solicit) if it is not resolved yet.
    ///
    /// `next_hop` is the pre-routed address to resolve on the link, from an
    /// [`EgressRoute`].
    fn lookup_hardware_addr(
        &mut self,
        iface: &mut IfaceState<'_>,
        dst_addr: &IpAddr,
        next_hop: IpAddr,
    ) -> NeighborLookup {
        if iface.is_broadcast(dst_addr) {
            let hardware_addr = match iface.medium() {
                Medium::Ethernet => HardwareAddress::Ethernet(EthernetAddress::BROADCAST),
                Medium::Ip => unreachable!(),
            };
            return NeighborLookup::Found(hardware_addr);
        }

        if dst_addr.is_multicast() {
            let hardware_addr = match iface.medium() {
                Medium::Ethernet => HardwareAddress::Ethernet(dst_addr.multicast_ethernet_addr()),
                // RFC 4944 §9: IPv6 multicast is broadcast on the link.
                Medium::Ip => unreachable!(),
            };

            return NeighborLookup::Found(hardware_addr);
        }

        match self.neighbor_cache.lookup(&(iface.handle, next_hop)) {
            NeighborAnswer::Found(hardware_addr) => return NeighborLookup::Found(hardware_addr),
            // Resolution is already in progress; the retransmission timer owns
            // any further solicitations.
            NeighborAnswer::Pending => return NeighborLookup::Pending { next_hop },
            NeighborAnswer::NotFound => {}
        }

        // Start resolving: send the first solicitation and create the INCOMPLETE
        // entry. If the solicitation didn't go out, the next poll sends it.
        debug!("address {} not in neighbor cache, sending solicitation", next_hop);
        let sent = self.solicit_neighbor(iface, next_hop).is_ok();
        self.neighbor_cache.start_resolution((iface.handle, next_hop), sent);

        NeighborLookup::Pending { next_hop }
    }

    fn transmit_arp_request(&mut self, iface: &mut IfaceState<'_>, target_addr: Ipv4Addr) -> Result<(), Blocked> {
        let Some(source_protocol_addr) = iface.get_source_address_ipv4(&target_addr) else {
            // Nothing to wait for: it counts as sent, so the resolution fails
            // in the end.
            debug!("arp: no source address for request");
            return Ok(());
        };

        let mut buf = self.alloc_probe(&mut *iface.driver)?;
        buf.reserve(iface.caps.tx_headroom + ETHERNET_HEADER_LEN);
        buf.set_len(ARP_BUFFER_LEN);
        {
            let mut arp_packet = ArpPacket::new_unchecked(&mut buf);
            arp_packet.set_hardware_type(ArpHardware::Ethernet);
            arp_packet.set_protocol_type(EthernetProtocol::Ipv4);
            arp_packet.set_hardware_len(6);
            arp_packet.set_protocol_len(4);
            arp_packet.set_operation(ArpOperation::Request);
            arp_packet.set_source_hardware_addr(iface.ethernet_addr().as_bytes());
            arp_packet.set_source_protocol_addr(&source_protocol_addr.octets());
            arp_packet.set_target_hardware_addr(EthernetAddress::BROADCAST.as_bytes());
            arp_packet.set_target_protocol_addr(&target_addr.octets());
        }
        self.transmit_ethernet(iface, EthernetAddress::BROADCAST, buf, EthernetProtocol::Arp);
        Ok(())
    }

    fn transmit_ndisc_solicit(&mut self, iface: &mut IfaceState<'_>, target_addr: Ipv6Addr) -> Result<(), Blocked> {
        // Modified for VTS1176: without an address of our own it counts as sent, and the
        // next try may find one.
        let Some(src_addr) = iface.source_address_ipv6(&target_addr) else {
            return Ok(());
        };
        let dst_addr = target_addr.solicited_node();

        // Neighbor solicit: NS header (24 bytes) plus the source link-layer
        // address option.
        let mut buf = self.alloc_probe(&mut *iface.driver)?;
        let opt_len = lladdr_option_len(iface.hardware_addr);
        buf.reserve(iface.ip_headroom + IPV6_HEADER_LEN);
        buf.set_len(24 + opt_len);
        {
            let mut ns = Icmpv6Packet::new_unchecked(&mut buf);
            ns.set_msg_type(Icmpv6Message::NeighborSolicit);
            ns.set_msg_code(0);
            ns.clear_reserved();
            ns.set_target_addr(target_addr);
            write_lladdr_option(
                ns.payload_mut(),
                NdiscOptionType::SourceLinkLayerAddr,
                iface.hardware_addr,
            );
            if !iface.checksum_caps().icmpv6.tx {
                ns.fill_checksum(&src_addr, &dst_addr);
            } else {
                ns.set_checksum(0);
            }
        }
        // The solicited-node destination is multicast, so this never recurses back
        // into neighbor resolution.
        self.transmit_ndisc(iface, buf, src_addr, dst_addr);
        Ok(())
    }

    /// Ask whether anyone has `target_addr` (RFC 4862 §5.4.2): from the unspecified
    /// address, without our link-layer address, with a nonce (RFC 7527). Written for
    /// VTS1176.
    pub(crate) fn transmit_dad_probe(
        &mut self,
        iface: &mut IfaceState<'_>,
        target_addr: Ipv6Addr,
    ) -> Result<(), Blocked> {
        let dst_addr = target_addr.solicited_node();
        let mut buf = self.alloc_obligation(&mut *iface.driver)?;
        buf.reserve(iface.ip_headroom + IPV6_HEADER_LEN);
        buf.set_len(24 + 8);
        let mut ns = Icmpv6Packet::new_unchecked(&mut buf);
        ns.set_msg_type(Icmpv6Message::NeighborSolicit);
        ns.set_msg_code(0);
        ns.clear_reserved();
        ns.set_target_addr(target_addr);
        let mut opt = NdiscOption::new_unchecked(ns.payload_mut());
        opt.set_option_type(NdiscOptionType::Nonce);
        opt.set_data_len(1);
        ns.payload_mut()[2..8].copy_from_slice(&iface.dad.nonce);
        if !iface.checksum_caps().icmpv6.tx {
            ns.fill_checksum(&Ipv6Addr::UNSPECIFIED, &dst_addr);
        } else {
            ns.set_checksum(0);
        }
        self.transmit_ndisc(iface, buf, Ipv6Addr::UNSPECIFIED, dst_addr);
        Ok(())
    }

    /// Transmit an NDISC message on the given interface.
    ///
    /// NDISC is link-scoped: the packet is never routed, and the next hop is the
    /// destination itself (an on-link neighbor or a multicast group).
    pub(crate) fn transmit_ndisc(
        &mut self,
        iface: &mut IfaceState<'_>,
        mut buf: DriverBuf,
        src_addr: Ipv6Addr,
        dst_addr: Ipv6Addr,
    ) {
        push_ipv6_header(&mut buf, src_addr, dst_addr, IpProtocol::Icmpv6, 0xff);
        // Best-effort: an advertisement that would have to wait is dropped.
        let _ = self.transmit_ip(
            iface,
            IpAddr::V6(dst_addr),
            IpAddr::V6(dst_addr),
            buf,
            EthernetProtocol::Ipv6,
        );
    }

    /// Allocate the buffer for a packet the stack has to send on its own account,
    /// and that nothing sends again if it is lost: a membership report, a DHCP
    /// request, a router solicitation. It goes straight to the device, so the
    /// device is asked for room first.
    ///
    /// The error says what the packet waits for. The caller leaves its state as
    /// it was, so the packet stays due.
    #[allow(dead_code)] // which builds use it depends on the features
    pub(crate) fn alloc_obligation(&mut self, driver: &mut dyn Driver) -> Result<DriverBuf, Blocked> {
        if !driver.can_transmit() {
            return Err(Blocked::DeviceBusy);
        }
        self.buffers.alloc().ok_or(Blocked::NoBuffer)
    }

    /// [`alloc_obligation`](Self::alloc_obligation) for a neighbor solicitation.
    /// It may take the last free buffer: the packet parked on the neighbor can't
    /// move until it has gone out.
    fn alloc_probe(&mut self, driver: &mut dyn Driver) -> Result<DriverBuf, Blocked> {
        if !driver.can_transmit() {
            return Err(Blocked::DeviceBusy);
        }
        self.buffers.alloc_urgent().ok_or(Blocked::NoBuffer)
    }

    /// Transmit a fully-built UDP packet on a given interface as an IPv4 packet from
    /// `src_addr` to `dst_addr`, bypassing routing and source address checks.
    ///
    /// This is how the DHCP client sends from `0.0.0.0` to broadcast on an interface
    /// that has no address yet. A unicast destination that is not on-link is sent
    /// via the routing table's gateway, if any, else directly.
    pub(crate) fn transmit_ipv4_on(
        &mut self,
        iface: &mut IfaceState<'_>,
        src_addr: Ipv4Addr,
        dst_addr: Ipv4Addr,
        mut buf: DriverBuf,
    ) {
        push_ipv4_header(
            &mut buf,
            src_addr,
            dst_addr,
            IpProtocol::Udp,
            64,
            &iface.checksum_caps(),
        );
        let dst = IpAddr::V4(dst_addr);
        let next_hop = if !dst.is_unicast() || iface.in_same_network(&dst) {
            dst
        } else {
            self.routes
                .lookup(IfaceBinding::Any, &dst)
                .map(|route| route.via_router)
                .unwrap_or(dst)
        };
        // A unicast one whose server is being resolved may be parked. If it
        // can't, it is lost, and the client's timer sends the next.
        let _ = self.transmit_ip(iface, dst, next_hop, buf, EthernetProtocol::Ipv4);
    }

    /// Transmit a fully-built IP packet on an interface, fragmenting it if it is
    /// larger than the interface's MTU (IPv4 only).
    ///
    /// A packet whose neighbor is being resolved is parked on it, whole: it is
    /// fragmented once the neighbor is known. If the neighbor already holds one,
    /// it is handed back unchanged, with what it waits for. Packets the stack
    /// sends on its own drop it then, sockets hold their caller back.
    pub(crate) fn transmit_ip(
        &mut self,
        iface: &mut IfaceState<'_>,
        dst_addr: IpAddr,
        next_hop: IpAddr,
        buf: DriverBuf,
        ethertype: EthernetProtocol,
    ) -> TxResult {
        // The medium is IPv6-only. This comes first, so an IPv4 packet is never
        // fragmented for it.

        // Only IPv4 is fragmented, so any other packet larger than the MTU is
        // dropped here, before its neighbor is resolved.
        let oversized = buf.len() > iface.ip_mtu;
        let unfragmentable = oversized;
        if unfragmentable {
            debug!("packet larger than the MTU, and not fragmentable. Dropping");
            return Ok(());
        }

        match iface.medium() {
            Medium::Ip => {
                self.transmit_raw(iface, buf);
                Ok(())
            }
            Medium::Ethernet => match self.lookup_hardware_addr(iface, &dst_addr, next_hop) {
                NeighborLookup::Found(hardware_addr) => {
                    self.transmit_ethernet(iface, hardware_addr.ethernet_or_panic(), buf, ethertype);
                    Ok(())
                }
                NeighborLookup::Pending { next_hop } => self.park((iface.handle, next_hop), buf),
            },
        }
    }

    /// Park a packet on a neighbor that is being resolved, if it doesn't hold one
    /// already and the pool has a buffer to spare for it to wait in. Nothing is
    /// ever dropped to make room.
    fn park(&mut self, key: NeighborKey, buf: DriverBuf) -> TxResult {
        if self.neighbor_cache.has_parked(&key) {
            trace!("neighbor {} pending, and already holds a packet", key.1);
            return Err((Blocked::Neighbor, buf));
        }
        let buf = match self.buffers.keep(buf) {
            Ok(buf) => buf,
            Err(buf) => {
                trace!("neighbor {} pending, and no buffer to spare to park the packet", key.1);
                return Err((Blocked::NoBuffer, buf));
            }
        };
        match self.neighbor_cache.park(&key, buf) {
            Ok(()) => {
                debug!("neighbor {} pending, parking packet", key.1);
                Ok(())
            }
            // Not reached: the neighbor is being resolved, and holds none.
            Err(buf) => Err((Blocked::Neighbor, buf.into_driver_buf())),
        }
    }

    pub(crate) fn transmit_ethernet(
        &mut self,
        iface: &mut IfaceState<'_>,
        dst_hw: EthernetAddress,
        mut buf: DriverBuf,
        ethertype: EthernetProtocol,
    ) {
        buf.push_front(ETHERNET_HEADER_LEN);
        let mut frame = EthernetFrame::new_unchecked(&mut buf);
        frame.set_dst_addr(dst_hw);
        frame.set_src_addr(iface.ethernet_addr());
        frame.set_ethertype(ethertype);
        self.transmit_raw(iface, buf);
    }

    pub(crate) fn transmit_raw(&mut self, iface: &mut IfaceState<'_>, #[allow(unused_mut)] mut buf: DriverBuf) {
        debug_assert!(buf.headroom() >= iface.caps.tx_headroom);

        if iface.driver.transmit(buf).is_err() {
            warn!("iface {}: device refused a frame, dropping it", iface.handle.index());
        }
    }
}

/// Prepend an IPv4 header to a fully-built L4 payload.
///
/// The header checksum is only computed if the egress device doesn't do it
/// itself; it is written as zero otherwise, since devices might rely on it.
#[inline(never)] // helps code size
pub(crate) fn push_ipv4_header(
    buf: &mut DriverBuf,
    src_addr: Ipv4Addr,
    dst_addr: Ipv4Addr,
    next_header: IpProtocol,
    hop_limit: u8,
    checksum_caps: &ChecksumCapabilities,
) {
    let payload_len = buf.len();
    buf.push_front(IPV4_HEADER_LEN);
    let mut packet = Ipv4Packet::new_unchecked(buf);
    packet.set_version(4);
    packet.set_header_len(IPV4_HEADER_LEN as u8);
    packet.set_dscp(0);
    packet.set_ecn(0);
    packet.set_total_len((IPV4_HEADER_LEN + payload_len) as u16);
    packet.set_ident(0);
    packet.clear_flags();
    packet.set_more_frags(false);
    packet.set_dont_frag(true);
    packet.set_frag_offset(0);
    packet.set_hop_limit(hop_limit);
    packet.set_next_header(next_header);
    packet.set_src_addr(src_addr);
    packet.set_dst_addr(dst_addr);
    if !checksum_caps.ipv4.tx {
        packet.fill_checksum();
    } else {
        packet.set_checksum(0);
    }
}

/// Prepend an IPv6 header to a fully-built L4 payload.
pub(crate) fn push_ipv6_header(
    buf: &mut DriverBuf,
    src_addr: Ipv6Addr,
    dst_addr: Ipv6Addr,
    next_header: IpProtocol,
    hop_limit: u8,
) {
    let payload_len = buf.len();
    buf.push_front(IPV6_HEADER_LEN);
    let mut packet = Ipv6Packet::new_unchecked(buf);
    packet.set_version(6);
    packet.set_traffic_class(0);
    packet.set_flow_label(0);
    packet.set_payload_len(payload_len as u16);
    packet.set_next_header(next_header);
    packet.set_hop_limit(hop_limit);
    packet.set_src_addr(src_addr);
    packet.set_dst_addr(dst_addr);
}

/// ICMP error messages have a fixed 8-byte header (type, code, checksum, and a
/// 4-byte type-specific field), followed by the quoted packet.
const ICMP_ERROR_HEADER_LEN: usize = 8;

/// Turn `packet`, a whole IP packet, into the body of an ICMP error message about
/// it, in its own buffer: the packet becomes the quote, cut to `max_quote` bytes
/// or to what the buffer holds, with room for the ICMP error header in front of
/// it. `headroom` is what the ICMP message needs in front of it.
///
/// The quote is moved back if the packet has less room in front than that.
/// Returns `false`, with the packet left as it was, if the buffer can't hold
/// the headers at all.
fn quote_in_place(packet: &mut DriverBuf, headroom: usize, max_quote: usize) -> bool {
    let headroom = headroom + ICMP_ERROR_HEADER_LEN;
    if headroom > packet.capacity() {
        return false;
    }
    // A buffer smaller than the minimum MTU quotes less.
    let quote_len = packet.len().min(max_quote).min(packet.capacity() - headroom);
    packet.set_len(quote_len);
    if !packet.ensure_headroom(headroom) {
        return false;
    }
    packet.push_front(ICMP_ERROR_HEADER_LEN);
    // The error is a new packet, not the one it quotes.
    packet.set_meta(crate::driver::PacketMeta::default());
    true
}

/// Turn `packet`, a whole IPv4 packet, into an ICMPv4 error message about it,
/// quoting as much of it as fits within the minimum MTU (RFC 1812 §4.3.2.3).
/// The message is built in the packet's own buffer, so an error needs no
/// buffer of its own. `ip_headroom` is what the IP packet needs in front of
/// it, as in [`EgressRoute::ip_headroom`].
///
/// Returns `false` if the buffer can't hold it.
fn make_icmpv4_error(
    packet: &mut DriverBuf,
    ip_headroom: usize,
    msg_type: Icmpv4Message,
    msg_code: u8,
    checksum_caps: &ChecksumCapabilities,
) -> bool {
    if !quote_in_place(
        packet,
        ip_headroom + IPV4_HEADER_LEN,
        IPV4_MIN_MTU - IPV4_HEADER_LEN - ICMP_ERROR_HEADER_LEN,
    ) {
        return false;
    }
    let mut icmp = Icmpv4Packet::new_unchecked(packet);
    icmp.set_msg_type(msg_type);
    icmp.set_msg_code(msg_code);
    icmp.clear_unused();
    if !checksum_caps.icmpv4.tx {
        icmp.fill_checksum();
    } else {
        icmp.set_checksum(0);
    }
    true
}

/// Turn `packet`, a whole IPv6 packet, into an ICMPv6 error message about it,
/// quoting as much of it as fits within the minimum MTU (RFC 4443 §2.4). The
/// message is built in the packet's own buffer, so an error needs no buffer of
/// its own. `src_addr` and `dst_addr` are the addresses the error will be sent
/// between, for the checksum. `pointer` is written for parameter problem
/// messages. `ip_headroom` is what the IP packet needs in front of it, as in
/// [`EgressRoute::ip_headroom`].
///
/// Returns `false` if the buffer can't hold it.
#[allow(clippy::too_many_arguments)]
fn make_icmpv6_error(
    packet: &mut DriverBuf,
    ip_headroom: usize,
    src_addr: &Ipv6Addr,
    dst_addr: &Ipv6Addr,
    msg_type: Icmpv6Message,
    msg_code: u8,
    pointer: u32,
    checksum_caps: &ChecksumCapabilities,
) -> bool {
    if !quote_in_place(
        packet,
        ip_headroom + IPV6_HEADER_LEN,
        IPV6_MIN_MTU - IPV6_HEADER_LEN - ICMP_ERROR_HEADER_LEN,
    ) {
        return false;
    }
    let mut icmp = Icmpv6Packet::new_unchecked(packet);
    icmp.set_msg_type(msg_type);
    icmp.set_msg_code(msg_code);
    if msg_type == Icmpv6Message::ParamProblem {
        icmp.set_param_problem_ptr(pointer);
    } else {
        icmp.clear_reserved();
    }
    if !checksum_caps.icmpv6.tx {
        icmp.fill_checksum(src_addr, dst_addr);
    } else {
        icmp.set_checksum(0);
    }
    true
}

/// The outcome of processing a hop-by-hop options header.
enum HopByHopAction {
    /// All options accepted, continue at the upper-layer header.
    Continue { next_header: IpProtocol, ext_len: usize },
    /// An unrecognized option requires the packet to be discarded silently.
    Discard,
    /// An unrecognized option requires the packet to be discarded and a parameter
    /// problem error sent, pointing at the offending option.
    DiscardSendError { pointer: u32, allow_multicast_dst: bool },
}

/// Walk a hop-by-hop options header (`payload` starts at the extension header).
///
/// Recognized options (padding, router alert) are skipped. Unrecognized ones are
/// acted on per the two high bits of their type (RFC 8200 §4.2).
fn process_hop_by_hop(payload: &[u8]) -> Result<HopByHopAction, Malformed> {
    let ext = Ipv6ExtHeader::new_checked(payload)?;
    for option in Ipv6OptionsIter::new(ext.data()) {
        let (offset, option_type, _data) = option?;
        match option_type {
            Ipv6OptionType::Pad1 | Ipv6OptionType::PadN | Ipv6OptionType::RouterAlert => {}
            unrecognized => {
                // The option sits 2 bytes into the extension header, which itself
                // starts right after the fixed IPv6 header.
                let pointer = (IPV6_HEADER_LEN + 2 + offset) as u32;
                match unrecognized.failure_action() {
                    Ipv6OptionFailureAction::Skip => {}
                    Ipv6OptionFailureAction::Discard => return Ok(HopByHopAction::Discard),
                    Ipv6OptionFailureAction::DiscardSendError => {
                        return Ok(HopByHopAction::DiscardSendError {
                            pointer,
                            allow_multicast_dst: true,
                        });
                    }
                    Ipv6OptionFailureAction::DiscardSendErrorIfUnicast => {
                        return Ok(HopByHopAction::DiscardSendError {
                            pointer,
                            allow_multicast_dst: false,
                        });
                    }
                }
            }
        }
    }
    Ok(HopByHopAction::Continue {
        next_header: ext.next_header(),
        ext_len: ext.header_len(),
    })
}

/// Scan the NDISC options of a neighbor solicitation/advertisement for the (source or
/// target) link-layer address option.
/// The length of an NDISC link-layer address option carrying `addr`: type
/// and length bytes plus the address, padded to a multiple of 8 (8 for an
/// Ethernet address, 16 for an extended 802.15.4 address, RFC 4944 §8).
pub(crate) fn lladdr_option_len(addr: HardwareAddress) -> usize {
    (2 + addr.as_bytes().len()).div_ceil(8) * 8
}

/// Write an NDISC link-layer address option into `opt`, which must be
/// [`lladdr_option_len`] bytes long. The padding bytes are zeroed.
pub(crate) fn write_lladdr_option(opt: &mut [u8], option_type: NdiscOptionType, addr: HardwareAddress) {
    opt.fill(0);
    let mut opt = NdiscOption::new_unchecked(opt);
    opt.set_option_type(option_type);
    opt.set_data_len((lladdr_option_len(addr) / 8) as u8);
    opt.set_link_layer_addr(RawHardwareAddress::from(addr));
}

/// The nonce of a neighbor solicitation (RFC 7527), if it has one of the length we
/// send. The framing of the options has been checked.
fn ndisc_nonce(icmp_packet: &mut Icmpv6Packet<'_>) -> Option<[u8; 6]> {
    let opt =
        NdiscOptions::new_unchecked(icmp_packet.payload_mut()).find(|o| o.option_type() == NdiscOptionType::Nonce)?;
    opt.data().try_into().ok()
}

/// Find the link-layer address option of `option_type` in a neighbor
/// solicitation or advertisement.
///
/// Fails only on broken option framing, which discards the whole message (RFC
/// 4861 §7.1.1, §7.1.2). Every other option is ignored, and so is an address
/// option that does not parse for `medium`: it counts as absent.
fn ndisc_lladdr_option(
    icmp_packet: &mut Icmpv6Packet<'_>,
    option_type: NdiscOptionType,
    medium: Medium,
) -> Result<Option<HardwareAddress>, Malformed> {
    let mut opts = NdiscOptions::new_checked(icmp_packet.payload_mut())?;
    Ok(opts.find_map(|opt| {
        if opt.option_type() != option_type {
            return None;
        }
        opt.link_layer_addr().parse(medium).ok()
    }))
}

#[cfg(test)]
pub(crate) mod test {

    use super::*;
    use crate::driver::ChecksumOffload;
    use crate::iface::slaac::{SlaacConfig, SlaacState};
    use crate::iface::{AddrOrigin, AddrState, IfaceAddr, Preferred};
    use crate::neighbor::MAX_MULTICAST_SOLICIT;
    use crate::route::RouteOrigin;
    use crate::tcp::State as TcpState;
    use crate::test_device::Link;
    use crate::test_device::{Queue, Room, Sent, TestDevice};
    use crate::time::{Duration, idle_deadline};
    use crate::udp::RecvError as UdpRecvError;
    #[allow(unused_imports)]
    use std::vec::Vec;

    #[test]
    fn test_alloc_ephemeral_port() {
        let mut rand = Rand::new(42);

        // Unconstrained: any port in the ephemeral range.
        let port = alloc_ephemeral_port(&mut rand, |_| false).unwrap();
        assert!(port >= EPHEMERAL_PORT_MIN);

        // Added for VTS1176: from the whole range, and none below it.
        let ports: Vec<_> = (0..1000)
            .filter_map(|_| alloc_ephemeral_port(&mut rand, |_| false))
            .collect();
        assert!(ports.iter().all(|&p| p >= 1024));
        assert!(ports.iter().any(|&p| p < 3000) && ports.iter().any(|&p| p > 63000));

        // The probe walks past used ports (wrapping) to the single free one.
        let free = EPHEMERAL_PORT_MIN + 1234;
        assert_eq!(alloc_ephemeral_port(&mut rand, |p| p != free), Some(free));

        // Every port in use: allocation fails.
        assert_eq!(alloc_ephemeral_port(&mut rand, |_| true), None);
    }

    const OUR_HW: EthernetAddress = EthernetAddress([0x02, 0, 0, 0, 0, 0x01]);
    const OUR_V4: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 1);
    const REMOTE_V4: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 2);
    const OUR_V6: Ipv6Addr = Ipv6Addr::new(0xfdaa, 0, 0, 0, 0, 0, 0, 1);
    const REMOTE_V6: Ipv6Addr = Ipv6Addr::new(0xfdaa, 0, 0, 0, 0, 0, 0, 2);

    /// A stack with one interface of the given medium, owning [`OUR_V4`]/24 and
    /// [`OUR_V6`]/64.
    fn test_stack(medium: Medium) -> (Stack<'static>, Queue, Sent) {
        let (stack, rx, tx, _room) = test_stack_with_room(medium);
        (stack, rx, tx)
    }

    /// [`test_stack`], also handing out the device's transmit room control.
    fn test_stack_with_room(medium: Medium) -> (Stack<'static>, Queue, Sent, Room) {
        test_stack_with_mtu(medium, 1500)
    }

    /// [`test_stack`], with a device that claims to handle the given checksums itself.
    fn test_stack_with_checksum(medium: Medium, checksum: ChecksumCapabilities) -> (Stack<'static>, Queue, Sent) {
        let (stack, rx, tx, _room) = test_stack_inner(medium, 1500, checksum);
        (stack, rx, tx)
    }

    /// [`test_stack_with_room`], with a device of the given MTU.
    fn test_stack_with_mtu(medium: Medium, mtu: usize) -> (Stack<'static>, Queue, Sent, Room) {
        test_stack_inner(medium, mtu, ChecksumCapabilities::default())
    }

    fn test_stack_inner(
        medium: Medium,
        mtu: usize,
        checksum: ChecksumCapabilities,
    ) -> (Stack<'static>, Queue, Sent, Room) {
        let driver = TestDevice::new(medium).with_mtu(mtu).with_checksum(checksum);
        let (rx, tx, room) = (driver.rx.clone(), driver.tx.clone(), driver.room.clone());
        let mut stack = Stack::new(crate::buffers::test_pool(), 0x1234_5678_dead_beef);
        let handle = driver.install(
            &mut stack,
            match medium {
                Medium::Ethernet => HardwareAddress::Ethernet(OUR_HW),
                Medium::Ip => HardwareAddress::Ip,
            },
        );
        stack
            .iface(handle)
            .set_ip_addrs([IpCidr::new(OUR_V4.into(), 24), IpCidr::new(OUR_V6.into(), 64)])
            .unwrap();
        // Drain the solicited-node multicast reports the new addresses trigger, so
        // the tests only see the frames they provoke.
        stack.poll(Instant::ZERO);
        tx.borrow_mut().clear();
        (stack, rx, tx, room)
    }

    /// OUR_HW 02:00:00:00:00:01 -> fe80::ff:fe00:1 (modified EUI-64 flips the U/L bit back).
    const OUR_LINK_LOCAL: Ipv6Addr = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0xff, 0xfe00, 0x1);

    #[test]
    fn test_iface_reports_device_state() {
        let driver = TestDevice::new(Medium::Ethernet);
        let link = driver.link.clone();
        let mut stack = Stack::new(crate::buffers::test_pool(), 0x1234_5678_dead_beef);
        let handle = driver.install(&mut stack, HardwareAddress::Ethernet(OUR_HW));

        // The hardware address is read from the device at add time.
        assert_eq!(stack.iface(handle).hardware_addr(), HardwareAddress::Ethernet(OUR_HW));

        // The link state is read from the device live.
        assert_eq!(stack.iface(handle).link_state(), crate::driver::LinkState::Up);
        link.set(crate::driver::LinkState::Down);
        assert_eq!(stack.iface(handle).link_state(), crate::driver::LinkState::Down);
    }

    #[test]
    fn test_auto_link_local() {
        let ll = IfaceAddr {
            cidr: IpCidr::new(OUR_LINK_LOCAL.into(), 64),
            origin: AddrOrigin::LinkLocal,
            preferred: Preferred::Always,
            state: AddrState::Assigned,
        };
        let (mut stack, _rx, _tx) = test_stack(Medium::Ethernet);
        let handle = IfaceHandle::new(0);

        // Present after add_iface, survives set_ip_addrs.
        assert!(stack.iface(handle).ip_addrs().contains(&ll));
        assert!(stack.iface(handle).has_ip_addr(OUR_LINK_LOCAL));

        // Follows the hardware address.
        let generation = stack.iface(handle).config_generation();
        stack
            .iface(handle)
            .set_hardware_addr(HardwareAddress::Ethernet(EthernetAddress([0x02, 0, 0, 0, 0, 0x02])))
            .unwrap();
        assert!(!stack.iface(handle).has_ip_addr(OUR_LINK_LOCAL));
        assert!(
            stack
                .iface(handle)
                .has_ip_addr(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0xff, 0xfe00, 0x2))
        );
        assert_ne!(stack.iface(handle).config_generation(), generation);

        // Can be removed by hand, and a user-set link-local is kept by set_ip_addrs.
        stack
            .iface(handle)
            .remove_ip_addr(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0xff, 0xfe00, 0x2));
        assert!(
            !stack
                .iface(handle)
                .ip_addrs()
                .iter()
                .any(|a| a.origin == AddrOrigin::LinkLocal)
        );
        stack
            .iface(handle)
            .set_ip_addrs([IpCidr::new(OUR_V6.into(), 64)])
            .unwrap();
        assert_eq!(
            stack.iface(handle).ip_addrs(),
            &[IfaceAddr::manual(IpCidr::new(OUR_V6.into(), 64))]
        );

        // No link-local on an IP-medium interface.
        let (mut stack, _rx, _tx) = test_stack(Medium::Ip);
        assert!(
            !stack
                .iface(handle)
                .ip_addrs()
                .iter()
                .any(|a| a.origin == AddrOrigin::LinkLocal)
        );
    }

    /// An Ethernet frame carrying a router advertisement from `router_hw`/`router_ll`
    /// to all nodes: hop limit 255, source link-layer option, one prefix information
    /// option for `prefix`/64 with the A and L flags.
    fn router_advert(
        router_hw: EthernetAddress,
        router_ll: Ipv6Addr,
        router_lifetime: Duration,
        prefix: Ipv6Addr,
        valid_lifetime: Duration,
        preferred_lifetime: Duration,
    ) -> Vec<u8> {
        let mut icmp = vec![0; 16 + 8 + 32];
        {
            let mut ra = Icmpv6Packet::new_unchecked(&mut icmp[..]);
            ra.set_msg_type(Icmpv6Message::RouterAdvert);
            ra.set_msg_code(0);
            ra.set_current_hop_limit(64);
            ra.set_router_flags(NdiscRouterFlags::OTHER);
            ra.set_router_lifetime(router_lifetime);
            ra.set_reachable_time(Duration::ZERO);
            ra.set_retrans_time(Duration::ZERO);
            let options = ra.payload_mut();
            {
                let mut opt = NdiscOption::new_unchecked(&mut options[..8]);
                opt.set_option_type(NdiscOptionType::SourceLinkLayerAddr);
                opt.set_data_len(1);
                opt.set_link_layer_addr(RawHardwareAddress::from(router_hw));
            }
            {
                let mut opt = NdiscOption::new_unchecked(&mut options[8..]);
                opt.set_option_type(NdiscOptionType::PrefixInformation);
                opt.set_data_len(4);
                opt.set_prefix_len(64);
                opt.set_prefix_flags(NdiscPrefixInfoFlags::ON_LINK | NdiscPrefixInfoFlags::ADDRCONF);
                opt.set_valid_lifetime(valid_lifetime);
                opt.set_preferred_lifetime(preferred_lifetime);
                opt.clear_prefix_reserved();
                opt.set_prefix(prefix);
            }
            ra.fill_checksum(&router_ll, &IPV6_LINK_LOCAL_ALL_NODES);
        }
        let mut ip = ipv6_packet(router_ll, IPV6_LINK_LOCAL_ALL_NODES, IpProtocol::Icmpv6, &icmp);
        Ipv6Packet::new_unchecked(&mut ip[..]).set_hop_limit(255);

        let mut frame = vec![0; ETHERNET_HEADER_LEN];
        {
            let mut eth = EthernetFrame::new_unchecked(&mut frame[..]);
            eth.set_dst_addr(EthernetAddress([0x33, 0x33, 0, 0, 0, 1]));
            eth.set_src_addr(router_hw);
            eth.set_ethertype(EthernetProtocol::Ipv6);
        }
        frame.extend_from_slice(&ip);
        frame
    }

    #[test]
    fn test_slaac() {
        let (mut stack, rx, tx) = test_stack(Medium::Ethernet);
        let iface = IfaceHandle::new(0);
        let router_hw = EthernetAddress([0x02, 0, 0, 0, 0, 0x02]);
        let router_ll = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0xff, 0xfe00, 0x2);
        let prefix = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0);
        let our_addr = IpCidr::new(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0xff, 0xfe00, 0x1).into(), 64);

        stack.iface(iface).set_slaac(Some(SlaacConfig::default())).unwrap();
        assert_eq!(stack.iface(iface).slaac(), Some(&SlaacState::default()));
        let generation = stack.iface(iface).config_generation();

        // The first poll solicits routers, from the link-local address to all
        // routers, with our link-layer address attached.
        let deadline = stack.poll(Instant::from_secs(1));
        assert_eq!(tx.borrow().len(), 1);
        {
            let frame = &tx.borrow()[0];
            let mut eth_bytes = frame.clone();
            let eth = EthernetFrame::new_unchecked(&mut eth_bytes[..]);
            assert_eq!(eth.dst_addr(), EthernetAddress([0x33, 0x33, 0, 0, 0, 2]));
            assert_eq!(eth.src_addr(), OUR_HW);
            let mut ip_bytes = frame[ETHERNET_HEADER_LEN..].to_vec();
            assert_eq!(Ipv6Packet::new_unchecked(&mut ip_bytes[..]).hop_limit(), 255);
            let (msg_type, _, _, options) = parse_icmpv6_reply(
                &frame[ETHERNET_HEADER_LEN..],
                OUR_LINK_LOCAL,
                IPV6_LINK_LOCAL_ALL_ROUTERS,
            );
            assert_eq!(msg_type, Icmpv6Message::RouterSolicit);
            assert_eq!(options, [&[1, 1][..], OUR_HW.as_bytes()].concat());
        }
        // Retransmitted every 4 s, three times in total.
        assert_eq!(deadline, Instant::from_secs(5));
        stack.poll(Instant::from_secs(5));
        assert_eq!(tx.borrow().len(), 2);

        // A router answers: the address, the default route and the router's
        // link-layer address are all installed, and solicitation stops.
        let now = Instant::from_secs(6);
        rx.borrow_mut().push_back(router_advert(
            router_hw,
            router_ll,
            Duration::from_secs(1800),
            prefix,
            Duration::from_secs(7200),
            Duration::from_secs(3600),
        ));
        let deadline = stack.poll(now);
        assert_eq!(tx.borrow().len(), 2);
        // The router's neighbor entry expires first, then the route.
        assert_eq!(deadline, now + crate::neighbor::NeighborCache::ENTRY_LIFETIME);
        // The address carries the advertised preferred lifetime, so a consumer can
        // tell a fresh address from one whose prefix is being retired.
        assert!(stack.iface(iface).ip_addrs().contains(&IfaceAddr {
            cidr: our_addr,
            origin: AddrOrigin::Slaac,
            preferred: Preferred::Until(now + Duration::from_secs(3600)),
            state: AddrState::Assigned,
        }));
        let route = stack.routes().default_ipv6_route().unwrap();
        assert_eq!(route.via_router, IpAddr::V6(router_ll));
        assert_eq!(route.iface, iface);
        assert_eq!(route.origin, RouteOrigin::Slaac);
        assert_eq!(route.expires_at, Some(now + Duration::from_secs(1800)));
        assert_ne!(stack.iface(iface).config_generation(), generation);
        let state = *stack.iface(iface).slaac().unwrap();
        assert!(state.routers_seen);
        assert!(!state.managed);
        assert!(state.other_config);
        stack.poll(Instant::from_secs(9));
        assert_eq!(tx.borrow().len(), 2);

        // Off-link traffic goes via the router, whose address is already resolved.
        let udp = stack.add_udp_socket().unwrap();
        stack.udp_socket(udp).bind(5555, ListenSocketAddr::UNSPECIFIED).unwrap();
        stack
            .udp_socket(udp)
            .send_slice(b"hi", (Ipv6Addr::new(0x2001, 0xdb8, 1, 0, 0, 0, 0, 1), 1000))
            .unwrap();
        assert_eq!(tx.borrow().len(), 3);
        {
            let frame = &tx.borrow()[2];
            let mut eth_bytes = frame.clone();
            let eth = EthernetFrame::new_unchecked(&mut eth_bytes[..]);
            assert_eq!(eth.dst_addr(), router_hw);
            let mut ip_bytes = frame[ETHERNET_HEADER_LEN..].to_vec();
            assert_eq!(
                IpAddr::V6(Ipv6Packet::new_unchecked(&mut ip_bytes[..]).src_addr()),
                our_addr.address()
            );
        }

        // A refresh extends the lifetimes.
        let now = Instant::from_secs(600);
        rx.borrow_mut().push_back(router_advert(
            router_hw,
            router_ll,
            Duration::from_secs(1800),
            prefix,
            Duration::from_secs(7200),
            Duration::from_secs(3600),
        ));
        let deadline = stack.poll(now);
        assert_eq!(deadline, now + crate::neighbor::NeighborCache::ENTRY_LIFETIME);
        let route = stack.routes().default_ipv6_route().unwrap();
        assert_eq!(route.expires_at, Some(now + Duration::from_secs(1800)));

        // The route expires first, then the address.
        let generation = stack.iface(iface).config_generation();
        let deadline = stack.poll(now + Duration::from_secs(1801));
        assert!(stack.routes().default_ipv6_route().is_none());
        assert!(stack.iface(iface).has_ip_addr(our_addr.address()));
        assert_ne!(stack.iface(iface).config_generation(), generation);
        // Then the address stops being preferred, and later goes.
        assert_eq!(deadline, now + Duration::from_secs(3600));
        let deadline = stack.poll(now + Duration::from_secs(3600));
        assert!(
            stack
                .iface(iface)
                .ip_addrs()
                .iter()
                .any(|a| a.cidr == our_addr && a.preferred == Preferred::Never)
        );
        assert_eq!(deadline, now + Duration::from_secs(7200));
        let deadline = stack.poll(now + Duration::from_secs(7201));
        assert!(!stack.iface(iface).has_ip_addr(our_addr.address()));
        assert_eq!(deadline, idle_deadline(now + Duration::from_secs(7201)));

        // A router can withdraw with zero lifetimes.
        let now = now + Duration::from_secs(7300);
        rx.borrow_mut().push_back(router_advert(
            router_hw,
            router_ll,
            Duration::from_secs(1800),
            prefix,
            Duration::from_secs(7200),
            Duration::from_secs(3600),
        ));
        stack.poll(now);
        assert!(stack.iface(iface).has_ip_addr(our_addr.address()));
        assert!(stack.routes().default_ipv6_route().is_some());
        rx.borrow_mut().push_back(router_advert(
            router_hw,
            router_ll,
            Duration::ZERO,
            prefix,
            Duration::ZERO,
            Duration::ZERO,
        ));
        // The route goes at once. The address is only deprecated: its time is not cut
        // below two hours (RFC 4862 §5.5.3 e).
        stack.poll(now + Duration::from_secs(1));
        assert!(
            stack
                .iface(iface)
                .ip_addrs()
                .iter()
                .any(|a| a.cidr == our_addr && !a.is_preferred())
        );
        assert!(stack.routes().default_ipv6_route().is_none());
        stack.poll(now + Duration::from_secs(7201));
        assert!(!stack.iface(iface).has_ip_addr(our_addr.address()));
        let now = now + Duration::from_secs(7201);

        // Turning SLAAC off removes what it installed, and nothing else.
        rx.borrow_mut().push_back(router_advert(
            router_hw,
            router_ll,
            Duration::from_secs(1800),
            prefix,
            Duration::from_secs(7200),
            Duration::from_secs(3600),
        ));
        stack.poll(now + Duration::from_secs(2));
        assert!(stack.iface(iface).has_ip_addr(our_addr.address()));
        stack.iface(iface).set_slaac(None).unwrap();
        assert!(stack.iface(iface).slaac().is_none());
        assert!(!stack.iface(iface).has_ip_addr(our_addr.address()));
        assert!(stack.routes().default_ipv6_route().is_none());
        assert!(stack.iface(iface).has_ip_addr(OUR_V6));
        assert!(stack.iface(iface).has_ip_addr(OUR_LINK_LOCAL));
    }

    /// An address the application assigned by hand is not SLAAC's to touch, even when
    /// a prefix forms exactly that address. It keeps its origin, gains no advertised
    /// lifetime, is not deprecated when the prefix is retired, and outlives it.
    #[test]
    fn test_slaac_leaves_a_manual_address_alone() {
        let (mut stack, rx, _tx) = test_stack(Medium::Ethernet);
        let iface = IfaceHandle::new(0);
        let router_hw = EthernetAddress([0x02, 0, 0, 0, 0, 0x02]);
        let router_ll = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0xff, 0xfe00, 0x2);
        let prefix = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0);
        // Exactly the address SLAAC forms from `prefix` on this interface.
        let our_addr = IpCidr::new(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0xff, 0xfe00, 0x1).into(), 64);

        // Without `alloc` the address table is bounded (`iface-addr-count-N`, four by
        // default) and `test_stack` already assigns two addresses. Clear them so the
        // prefixes below have room; the link-local address is kept regardless.
        let no_addrs: [IpCidr; 0] = [];
        stack.iface(iface).set_ip_addrs(no_addrs).unwrap();

        stack.iface(iface).add_ip_addr(our_addr).unwrap();
        stack.iface(iface).set_slaac(Some(SlaacConfig::default())).unwrap();

        let now = Instant::from_secs(6);
        rx.borrow_mut().push_back(router_advert(
            router_hw,
            router_ll,
            Duration::from_secs(1800),
            prefix,
            Duration::from_secs(7200),
            Duration::from_secs(3600),
        ));
        stack.poll(now);

        assert_eq!(
            stack
                .iface(iface)
                .ip_addrs()
                .iter()
                .filter(|a| a.cidr == our_addr)
                .count(),
            1,
            "slaac must not install a second copy of an address that is already assigned"
        );
        assert!(
            stack
                .iface(iface)
                .ip_addrs()
                .iter()
                .any(|a| a.cidr == our_addr && a.origin == AddrOrigin::Manual && a.preferred == Preferred::Always),
            "the address stays the application's, and gains no advertised lifetime"
        );

        // The router retires the prefix. That deprecates nothing here.
        let now = Instant::from_secs(12);
        rx.borrow_mut().push_back(router_advert(
            router_hw,
            router_ll,
            Duration::from_secs(1800),
            prefix,
            Duration::from_secs(7200),
            Duration::ZERO,
        ));
        stack.poll(now);
        assert!(
            stack
                .iface(iface)
                .ip_addrs()
                .iter()
                .any(|a| a.cidr == our_addr && a.is_preferred()),
            "a retired prefix must not deprecate an address slaac does not own"
        );

        // ...and the prefix expiring does not take it away either.
        let now = Instant::from_secs(7300);
        stack.poll(now);
        assert!(
            stack.iface(iface).has_ip_addr(our_addr.address()),
            "expiry must leave an address slaac does not own assigned"
        );
    }

    /// A prefix on its way out is advertised with a preferred lifetime of zero
    /// while it stays valid, so the address formed from it is still assigned and
    /// still matches an on-prefix destination more closely than anything else.
    /// RFC 6724 orders rule 3 above rule 8 precisely so that it stops being used
    /// as a source anyway.
    #[test]
    fn test_slaac_deprecated_address_is_not_a_source() {
        let (mut stack, rx, _tx) = test_stack(Medium::Ethernet);
        let iface = IfaceHandle::new(0);
        let router_hw = EthernetAddress([0x02, 0, 0, 0, 0, 0x02]);
        let router_ll = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0xff, 0xfe00, 0x2);
        let outgoing = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0);
        let incoming = Ipv6Addr::new(0x2001, 0xdb9, 0, 0, 0, 0, 0, 0);
        let outgoing_addr = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0xff, 0xfe00, 0x1);
        let incoming_addr = Ipv6Addr::new(0x2001, 0xdb9, 0, 0, 0, 0xff, 0xfe00, 0x1);
        // On the outgoing prefix, so rule 8 on its own always answers `outgoing_addr`.
        let dst = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0x2);

        // Without `alloc` the address table is bounded (`iface-addr-count-N`, four by
        // default) and `test_stack` already assigns two addresses. Clear them so the
        // prefixes below have room; the link-local address is kept regardless.
        let no_addrs: [IpCidr; 0] = [];
        stack.iface(iface).set_ip_addrs(no_addrs).unwrap();

        stack.iface(iface).set_slaac(Some(SlaacConfig::default())).unwrap();

        // Both prefixes are live, and the one the network is leaving is preferred.
        let now = Instant::from_secs(6);
        for prefix in [outgoing, incoming] {
            rx.borrow_mut().push_back(router_advert(
                router_hw,
                router_ll,
                Duration::from_secs(1800),
                prefix,
                Duration::from_secs(7200),
                Duration::from_secs(3600),
            ));
        }
        stack.poll(now);
        assert!(stack.iface(iface).ip_addrs().iter().all(|a| a.is_preferred()));
        assert_eq!(
            stack.ifaces.get(iface.index()).get_source_address_ipv6(&dst),
            outgoing_addr
        );

        // The router retires the outgoing prefix: no longer preferred, still valid.
        let now = Instant::from_secs(12);
        rx.borrow_mut().push_back(router_advert(
            router_hw,
            router_ll,
            Duration::from_secs(1800),
            outgoing,
            Duration::from_secs(7200),
            Duration::ZERO,
        ));
        stack.poll(now);

        // The address is still assigned, because it is still valid...
        assert!(
            stack
                .iface(iface)
                .ip_addrs()
                .iter()
                .any(|a| a.cidr.address() == IpAddr::V6(outgoing_addr) && !a.is_preferred()),
            "a deprecated address stays assigned until its valid lifetime ends"
        );
        // ...and it is no longer what the stack puts in the source field.
        assert_eq!(
            stack.ifaces.get(iface.index()).get_source_address_ipv6(&dst),
            incoming_addr
        );
    }

    /// RFC 6724 Section 5 applies its rules in priority order: the first rule that
    /// tells two candidates apart decides, and the ones below it never run. Rule 1
    /// matches a source address that is the destination itself, so it settles the
    /// comparison before rule 3 gets a say, and a deprecated address still wins when
    /// it is the destination.
    #[test]
    fn test_source_address_rule_1_beats_rule_3() {
        let (mut stack, rx, _tx) = test_stack(Medium::Ethernet);
        let iface = IfaceHandle::new(0);
        let router_hw = EthernetAddress([0x02, 0, 0, 0, 0, 0x02]);
        let router_ll = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0xff, 0xfe00, 0x2);
        let outgoing = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0);
        let incoming = Ipv6Addr::new(0x2001, 0xdb9, 0, 0, 0, 0, 0, 0);
        let outgoing_addr = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0xff, 0xfe00, 0x1);

        let no_addrs: [IpCidr; 0] = [];
        stack.iface(iface).set_ip_addrs(no_addrs).unwrap();
        stack.iface(iface).set_slaac(Some(SlaacConfig::default())).unwrap();

        // Both prefixes are live.
        let now = Instant::from_secs(6);
        for prefix in [outgoing, incoming] {
            rx.borrow_mut().push_back(router_advert(
                router_hw,
                router_ll,
                Duration::from_secs(1800),
                prefix,
                Duration::from_secs(7200),
                Duration::from_secs(3600),
            ));
        }
        stack.poll(now);

        // The router retires the outgoing prefix: no longer preferred, still valid.
        let now = Instant::from_secs(12);
        rx.borrow_mut().push_back(router_advert(
            router_hw,
            router_ll,
            Duration::from_secs(1800),
            outgoing,
            Duration::from_secs(7200),
            Duration::ZERO,
        ));
        stack.poll(now);
        assert!(
            stack
                .iface(iface)
                .ip_addrs()
                .iter()
                .any(|a| a.cidr.address() == IpAddr::V6(outgoing_addr) && !a.is_preferred()),
            "the outgoing prefix's address has to be deprecated for this test to mean anything"
        );

        // Talking to the deprecated address itself. Rule 1 matches it exactly, so rule 3
        // must not go on to prefer the address that replaced it.
        assert_eq!(
            stack.ifaces.get(iface.index()).get_source_address_ipv6(&outgoing_addr),
            outgoing_addr,
            "rule 3 must not override rule 1"
        );
    }

    /// A router advertisement that is not from a link-local source is ignored.
    /// [`test_stack`], also handing out control of the link state the device reports.
    fn test_stack_with_link(medium: Medium) -> (Stack<'static>, Queue, Sent, Link) {
        let driver = TestDevice::new(medium);
        let (rx, tx, link) = (driver.rx.clone(), driver.tx.clone(), driver.link.clone());
        let mut stack = Stack::new(crate::buffers::test_pool(), 0x1234_5678_dead_beef);
        let handle = driver.install(&mut stack, HardwareAddress::Ethernet(OUR_HW));
        stack
            .iface(handle)
            .set_ip_addrs([IpCidr::new(OUR_V4.into(), 24), IpCidr::new(OUR_V6.into(), 64)])
            .unwrap();
        // Drain the solicited-node multicast reports the new addresses trigger.
        stack.poll(Instant::ZERO);
        tx.borrow_mut().clear();
        (stack, rx, tx, link)
    }

    /// Take an interface that has settled into `Maintaining` through a link bounce, leaving
    /// it just after the link comes back. Polling while down is what lets the stack observe
    /// the falling edge.
    fn bounce_link(stack: &mut Stack<'static>, tx: &Sent, link: &Link, at: u32) {
        link.set(crate::driver::LinkState::Down);
        stack.poll(Instant::from_secs(at));
        tx.borrow_mut().clear();
        link.set(crate::driver::LinkState::Up);
        stack.poll(Instant::from_secs(at + 1));
        tx.borrow_mut().retain_mut(|frame| {
            EthernetFrame::new_unchecked(frame).dst_addr() == IPV6_LINK_LOCAL_ALL_ROUTERS.multicast_ethernet_addr()
        });
    }

    /// RFC 4861 section 6.3.7 stops solicitation once a router answers, but only "until the
    /// next time one of the above events occurs".
    #[test]
    fn test_slaac_resolicits_after_link_bounce() {
        let (mut stack, rx, tx, link) = test_stack_with_link(Medium::Ethernet);
        let iface = IfaceHandle::new(0);
        let router_hw = EthernetAddress([0x02, 0, 0, 0, 0, 0x02]);
        let router_ll = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0xff, 0xfe00, 0x2);
        let prefix = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0);

        stack.iface(iface).set_slaac(Some(SlaacConfig::default())).unwrap();
        stack.poll(Instant::from_secs(1));

        // A router answers, so solicitation stops.
        rx.borrow_mut().push_back(router_advert(
            router_hw,
            router_ll,
            Duration::from_secs(1800),
            prefix,
            Duration::from_secs(7200),
            Duration::from_secs(3600),
        ));
        stack.poll(Instant::from_secs(6));
        tx.borrow_mut().clear();
        stack.poll(Instant::from_secs(20));
        assert!(tx.borrow().is_empty(), "a settled interface must not keep soliciting");

        // The link drops and comes back: ask the network again.
        bounce_link(&mut stack, &tx, &link, 30);
        assert_eq!(tx.borrow().len(), 1, "the link coming back must trigger a solicitation");
        let frame = tx.borrow()[0].clone();
        let (msg_type, _, _, _) = parse_icmpv6_reply(
            &frame[ETHERNET_HEADER_LEN..],
            OUR_LINK_LOCAL,
            IPV6_LINK_LOCAL_ALL_ROUTERS,
        );
        assert_eq!(msg_type, Icmpv6Message::RouterSolicit);
    }

    /// Solicitations are held back while the link is down. `ndisc_rs_egress` counts one as
    /// sent whether or not the driver accepted the frame, so soliciting into a down link
    /// would spend the budget on nothing and leave the interface silent once it came back.
    #[test]
    fn test_slaac_does_not_solicit_on_a_down_link() {
        let (mut stack, _rx, tx, link) = test_stack_with_link(Medium::Ethernet);
        let iface = IfaceHandle::new(0);

        link.set(crate::driver::LinkState::Down);
        stack.iface(iface).set_slaac(Some(SlaacConfig::default())).unwrap();
        for at in [1, 5, 9, 13] {
            stack.poll(Instant::from_secs(at));
        }
        assert!(tx.borrow().is_empty(), "a down link must not be solicited");

        // The budget was not spent while down, so all three still go out once it is back.
        link.set(crate::driver::LinkState::Up);
        for at in [20, 24, 28, 32] {
            stack.poll(Instant::from_secs(at));
        }
        tx.borrow_mut().retain_mut(|frame| {
            EthernetFrame::new_unchecked(frame).dst_addr() == IPV6_LINK_LOCAL_ALL_ROUTERS.multicast_ethernet_addr()
        });
        assert_eq!(tx.borrow().len(), 3, "the full budget survived the outage");
        let frame = tx.borrow()[0].clone();
        let (msg_type, _, _, _) = parse_icmpv6_reply(
            &frame[ETHERNET_HEADER_LEN..],
            OUR_LINK_LOCAL,
            IPV6_LINK_LOCAL_ALL_ROUTERS,
        );
        assert_eq!(msg_type, Icmpv6Message::RouterSolicit);
    }

    /// While the link is down, the held-back solicitations don't make `poll` ask
    /// to be polled again right away.
    #[test]
    fn test_slaac_down_link_does_not_busy_poll() {
        let (mut stack, _rx, tx, link) = test_stack_with_link(Medium::Ethernet);
        let iface = IfaceHandle::new(0);

        link.set(crate::driver::LinkState::Down);
        stack.iface(iface).set_slaac(Some(SlaacConfig::default())).unwrap();
        assert_eq!(stack.poll(Instant::from_secs(1)), idle_deadline(Instant::from_secs(1)));
        assert!(tx.borrow().is_empty());

        // Once the link is back, the solicitation goes out, and the next one is due
        // `RTR_SOLICITATION_INTERVAL` later.
        link.set(crate::driver::LinkState::Up);
        assert_eq!(stack.poll(Instant::from_secs(2)), Instant::from_secs(6));
        tx.borrow_mut().retain_mut(|frame| {
            EthernetFrame::new_unchecked(frame).dst_addr() == IPV6_LINK_LOCAL_ALL_ROUTERS.multicast_ethernet_addr()
        });
        assert_eq!(tx.borrow().len(), 1);
    }

    /// Without a link-local address there is nothing to solicit from. The
    /// held-back solicitation doesn't make `poll` ask to be polled again right
    /// away, and it goes out on the first poll after one is added.
    #[test]
    fn test_slaac_waits_for_link_local() {
        let (mut stack, _rx, tx) = test_stack(Medium::Ethernet);
        let iface = IfaceHandle::new(0);

        assert!(stack.iface(iface).remove_ip_addr(OUR_LINK_LOCAL).is_some());
        stack.poll(Instant::ZERO);
        tx.borrow_mut().clear();

        stack.iface(iface).set_slaac(Some(SlaacConfig::default())).unwrap();
        assert_eq!(stack.poll(Instant::from_secs(1)), idle_deadline(Instant::from_secs(1)));
        assert!(tx.borrow().is_empty());

        stack
            .iface(iface)
            .add_ip_addr(IpCidr::new(OUR_LINK_LOCAL.into(), 64))
            .unwrap();
        assert_eq!(stack.poll(Instant::from_secs(2)), Instant::from_secs(6));
        assert_eq!(tx.borrow().len(), 1);
        let frame = tx.borrow()[0].clone();
        let (msg_type, _, _, _) = parse_icmpv6_reply(
            &frame[ETHERNET_HEADER_LEN..],
            OUR_LINK_LOCAL,
            IPV6_LINK_LOCAL_ALL_ROUTERS,
        );
        assert_eq!(msg_type, Icmpv6Message::RouterSolicit);
    }

    /// Every link-up solicits at once, even mid-interval: the link coming back can
    /// mean a new network, and holding the solicitation for the rest of
    /// `RTR_SOLICITATION_INTERVAL` just delays learning it.
    #[test]
    fn test_slaac_link_up_solicits_at_once() {
        let (mut stack, rx, tx, link) = test_stack_with_link(Medium::Ethernet);
        let iface = IfaceHandle::new(0);
        let router_hw = EthernetAddress([0x02, 0, 0, 0, 0, 0x02]);
        let router_ll = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0xff, 0xfe00, 0x2);
        let prefix = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0);

        stack.iface(iface).set_slaac(Some(SlaacConfig::default())).unwrap();
        stack.poll(Instant::from_secs(1));
        rx.borrow_mut().push_back(router_advert(
            router_hw,
            router_ll,
            Duration::from_secs(1800),
            prefix,
            Duration::from_secs(7200),
            Duration::from_secs(3600),
        ));
        stack.poll(Instant::from_secs(6));

        // First bounce: settled long enough that the retry timer has passed, so this
        // solicits at once.
        bounce_link(&mut stack, &tx, &link, 30);
        assert_eq!(tx.borrow().len(), 1);

        // Flapping again straight away solicits again straight away.
        link.set(crate::driver::LinkState::Down);
        stack.poll(Instant::from_secs(32));
        link.set(crate::driver::LinkState::Up);
        stack.poll(Instant::from_secs(33));
        tx.borrow_mut().retain_mut(|frame| {
            EthernetFrame::new_unchecked(frame).dst_addr() == IPV6_LINK_LOCAL_ALL_ROUTERS.multicast_ethernet_addr()
        });
        assert_eq!(tx.borrow().len(), 2, "each link-up sends a fresh solicitation");

        // The remaining budget is spent on the retry timer as usual.
        stack.poll(Instant::from_secs(37));
        assert_eq!(tx.borrow().len(), 3, "retries after the edge keep to the interval");
    }

    /// Re-soliciting is not the same as tearing SLAAC down: what a router already told us
    /// stays valid until its lifetime says otherwise, so the addresses and routes have to
    /// survive the bounce. Discarding them is `set_slaac(None)`, a different operation.
    #[test]
    fn test_slaac_link_bounce_keeps_configuration() {
        let (mut stack, rx, tx, link) = test_stack_with_link(Medium::Ethernet);
        let iface = IfaceHandle::new(0);
        let router_hw = EthernetAddress([0x02, 0, 0, 0, 0, 0x02]);
        let router_ll = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0xff, 0xfe00, 0x2);
        let prefix = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0);
        let our_addr = IpCidr::new(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0xff, 0xfe00, 0x1).into(), 64);

        stack.iface(iface).set_slaac(Some(SlaacConfig::default())).unwrap();
        rx.borrow_mut().push_back(router_advert(
            router_hw,
            router_ll,
            Duration::from_secs(1800),
            prefix,
            Duration::from_secs(7200),
            Duration::from_secs(3600),
        ));
        stack.poll(Instant::from_secs(6));
        assert!(stack.iface(iface).has_ip_addr(our_addr.address()));
        assert!(stack.routes().default_ipv6_route().is_some());

        bounce_link(&mut stack, &tx, &link, 30);

        assert!(
            stack
                .iface(iface)
                .ip_addrs()
                .iter()
                .any(|a| a.cidr == our_addr && a.origin == AddrOrigin::Slaac),
            "a link bounce must not discard an address whose lifetime is still running"
        );
        let route = stack.routes().default_ipv6_route().unwrap();
        assert_eq!(route.origin, RouteOrigin::Slaac, "the default route must survive too");
    }

    /// The manual path, for a driver that cannot report link state.
    #[test]
    fn test_slaac_restart_by_hand() {
        let (mut stack, rx, tx) = test_stack(Medium::Ethernet);
        let iface = IfaceHandle::new(0);
        let router_hw = EthernetAddress([0x02, 0, 0, 0, 0, 0x02]);
        let router_ll = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0xff, 0xfe00, 0x2);
        let prefix = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0);
        let our_addr = IpCidr::new(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0xff, 0xfe00, 0x1).into(), 64);

        stack.iface(iface).set_slaac(Some(SlaacConfig::default())).unwrap();
        // Solicit first: an advertisement only settles the state machine from
        // `Discovering`, so it has to have asked before the answer arrives.
        stack.poll(Instant::from_secs(1));
        rx.borrow_mut().push_back(router_advert(
            router_hw,
            router_ll,
            Duration::from_secs(1800),
            prefix,
            Duration::from_secs(7200),
            Duration::from_secs(3600),
        ));
        stack.poll(Instant::from_secs(6));
        tx.borrow_mut().clear();
        stack.poll(Instant::from_secs(20));
        assert!(tx.borrow().is_empty(), "a settled interface must not keep soliciting");

        // The link never changed, so only an explicit call can restart discovery.
        let now = Instant::from_secs(30);
        stack.iface(iface).restart_slaac();
        stack.poll(now);
        assert_eq!(tx.borrow().len(), 1, "an explicit restart must solicit");
        let frame = tx.borrow()[0].clone();
        let (msg_type, _, _, _) = parse_icmpv6_reply(
            &frame[ETHERNET_HEADER_LEN..],
            OUR_LINK_LOCAL,
            IPV6_LINK_LOCAL_ALL_ROUTERS,
        );
        assert_eq!(msg_type, Icmpv6Message::RouterSolicit);
        // And it re-checks rather than discards, same as the link-up path.
        assert!(stack.iface(iface).has_ip_addr(our_addr.address()));
        assert!(stack.routes().default_ipv6_route().is_some());
    }

    /// With SLAAC off there is nothing to restart, so the call is a no-op.
    #[test]
    fn test_slaac_restart_without_slaac_is_a_noop() {
        let (mut stack, _rx, tx) = test_stack(Medium::Ethernet);
        let iface = IfaceHandle::new(0);

        stack.iface(iface).restart_slaac();
        stack.poll(Instant::from_secs(1));
        assert!(tx.borrow().is_empty(), "no SLAAC, nothing to solicit");
    }

    /// Giving up after the solicitation budget is spent is the other dead end: a host that
    /// started while no router was up never asked again.
    #[test]
    fn test_slaac_resolicits_after_giving_up() {
        let (mut stack, _rx, tx, link) = test_stack_with_link(Medium::Ethernet);
        let iface = IfaceHandle::new(0);

        stack.iface(iface).set_slaac(Some(SlaacConfig::default())).unwrap();
        // Nothing answers. The three solicitations RFC 4861 allows go out 4s apart, and then
        // the budget is spent: the interface is left in `Discovering` with nothing to send.
        for at in [1, 5, 9, 13, 20] {
            stack.poll(Instant::from_secs(at));
        }
        assert_eq!(
            tx.borrow().len(),
            3,
            "MAX_RTR_SOLICITATIONS solicitations, then silence"
        );
        tx.borrow_mut().clear();
        stack.poll(Instant::from_secs(25));
        assert!(tx.borrow().is_empty(), "the solicitation budget is spent");

        bounce_link(&mut stack, &tx, &link, 30);
        assert_eq!(tx.borrow().len(), 1, "the link coming back must restart discovery");
    }

    #[test]
    fn test_slaac_ignores_invalid_advert() {
        let (mut stack, rx, _tx) = test_stack(Medium::Ethernet);
        let iface = IfaceHandle::new(0);
        stack.iface(iface).set_slaac(Some(SlaacConfig::default())).unwrap();
        rx.borrow_mut().push_back(router_advert(
            EthernetAddress([0x02, 0, 0, 0, 0, 0x02]),
            Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0xbad),
            Duration::from_secs(1800),
            Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0),
            Duration::from_secs(7200),
            Duration::from_secs(3600),
        ));
        stack.poll(Instant::from_secs(1));
        assert!(!stack.iface(iface).slaac().unwrap().routers_seen);
        assert!(stack.routes().default_ipv6_route().is_none());
    }

    /// `frame`, a router advertisement from [`router_advert`], with `options`
    /// appended to its options.
    fn with_ra_options(frame: &[u8], router_ll: Ipv6Addr, options: &[u8]) -> Vec<u8> {
        let mut icmp = frame[ETHERNET_HEADER_LEN + IPV6_HEADER_LEN..].to_vec();
        icmp.extend_from_slice(options);
        Icmpv6Packet::new_unchecked(&mut icmp[..]).fill_checksum(&router_ll, &IPV6_LINK_LOCAL_ALL_NODES);
        let mut ip = ipv6_packet(router_ll, IPV6_LINK_LOCAL_ALL_NODES, IpProtocol::Icmpv6, &icmp);
        Ipv6Packet::new_unchecked(&mut ip[..]).set_hop_limit(255);
        [&frame[..ETHERNET_HEADER_LEN], &ip[..]].concat()
    }

    /// RFC 4861 §6.1.2: options an advertisement does not use are ignored,
    /// whatever their contents, and so is a prefix information option too short
    /// to hold a prefix. Only broken option framing discards the advertisement.
    #[test]
    fn test_slaac_ignores_unused_options() {
        let router_hw = EthernetAddress([0x02, 0, 0, 0, 0, 0x02]);
        let router_ll = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0xff, 0xfe00, 0x2);
        let prefix = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0);
        let frame = router_advert(
            router_hw,
            router_ll,
            Duration::from_secs(1800),
            prefix,
            Duration::from_secs(7200),
            Duration::from_secs(3600),
        );

        let advertise = |options: &[u8]| {
            let (mut stack, rx, _tx) = test_stack(Medium::Ethernet);
            let iface = IfaceHandle::new(0);
            stack.iface(iface).set_slaac(Some(SlaacConfig::default())).unwrap();
            stack.poll(Instant::from_secs(1));
            rx.borrow_mut().push_back(with_ra_options(&frame, router_ll, options));
            stack.poll(Instant::from_secs(2));
            let configured = stack
                .iface(iface)
                .ip_addrs()
                .iter()
                .any(|a| a.origin == AddrOrigin::Slaac);
            (configured, stack.routes().default_ipv6_route().is_some())
        };

        // A Redirected Header and a Prefix Information option, each too short
        // for its type.
        assert_eq!(advertise(&[0x04, 0x01, 0, 0, 0, 0, 0, 0]), (true, true));
        assert_eq!(advertise(&[0x03, 0x01, 0, 0, 0, 0, 0, 0]), (true, true));
        // An option of Length 0, and one that runs past the end of the message.
        assert_eq!(advertise(&[0xc8, 0x00, 0, 0, 0, 0, 0, 0]), (false, false));
        assert_eq!(advertise(&[0xc8, 0x02, 0, 0, 0, 0, 0, 0]), (false, false));
    }

    /// Inject a packet into the device and poll the stack to process it.
    pub(crate) fn inject(stack: &mut Stack, rx: &Queue, bytes: Vec<u8>) {
        rx.borrow_mut().push_back(bytes);
        stack.poll(Instant::ZERO);
    }

    /// A whole IPv4 packet, header checksum filled in.
    fn ipv4_packet(src_addr: Ipv4Addr, dst_addr: Ipv4Addr, protocol: IpProtocol, payload: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0; IPV4_HEADER_LEN + payload.len()];
        {
            let mut ip = Ipv4Packet::new_unchecked(&mut bytes[..]);
            ip.set_version(4);
            ip.set_header_len(IPV4_HEADER_LEN as u8);
            ip.set_total_len((IPV4_HEADER_LEN + payload.len()) as u16);
            ip.set_next_header(protocol);
            ip.set_hop_limit(64);
            ip.set_src_addr(src_addr);
            ip.set_dst_addr(dst_addr);
            ip.fill_checksum();
        }
        bytes[IPV4_HEADER_LEN..].copy_from_slice(payload);
        bytes
    }

    /// A whole IPv6 packet.
    pub(crate) fn ipv6_packet(src_addr: Ipv6Addr, dst_addr: Ipv6Addr, protocol: IpProtocol, payload: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0; IPV6_HEADER_LEN + payload.len()];
        {
            let mut ip = Ipv6Packet::new_unchecked(&mut bytes[..]);
            ip.set_version(6);
            ip.set_payload_len(payload.len() as u16);
            ip.set_next_header(protocol);
            ip.set_hop_limit(64);
            ip.set_src_addr(src_addr);
            ip.set_dst_addr(dst_addr);
        }
        bytes[IPV6_HEADER_LEN..].copy_from_slice(payload);
        bytes
    }

    /// A UDP datagram (UDP header + payload), checksum filled in.
    pub(crate) fn udp_datagram(
        src_addr: IpAddr,
        src_port: u16,
        dst_addr: IpAddr,
        dst_port: u16,
        payload: &[u8],
    ) -> Vec<u8> {
        let mut bytes = vec![0; UDP_HEADER_LEN + payload.len()];
        {
            let mut udp = UdpPacket::new_unchecked(&mut bytes[..]);
            udp.set_src_port(src_port);
            udp.set_dst_port(dst_port);
            udp.set_len((UDP_HEADER_LEN + payload.len()) as u16);
            udp.payload_mut().copy_from_slice(payload);
            udp.fill_checksum(&src_addr, &dst_addr);
        }
        bytes
    }

    /// Parse a transmitted IPv4 frame as an ICMPv4 message, verifying addresses and
    /// both checksums, and return `(type, code, quoted packet)`.
    fn parse_icmpv4_reply(frame: &[u8], src_addr: Ipv4Addr, dst_addr: Ipv4Addr) -> (Icmpv4Message, u8, Vec<u8>) {
        let mut bytes = frame.to_vec();
        let ip = Ipv4Packet::new_checked(&mut bytes[..]).unwrap();
        assert!(ip.verify_checksum());
        assert_eq!(ip.src_addr(), src_addr);
        assert_eq!(ip.dst_addr(), dst_addr);
        assert_eq!(ip.next_header(), IpProtocol::Icmp);
        let header_len = ip.header_len() as usize;
        let mut icmp_bytes = bytes[header_len..].to_vec();
        let icmp = Icmpv4Packet::new_checked(&mut icmp_bytes[..]).unwrap();
        assert!(icmp.verify_checksum());
        (icmp.msg_type(), icmp.msg_code(), icmp.data().to_vec())
    }

    /// Parse a transmitted IPv6 frame as an ICMPv6 message, verifying addresses and
    /// the checksum, and return `(type, code, pointer, quoted packet)`.
    fn parse_icmpv6_reply(frame: &[u8], src_addr: Ipv6Addr, dst_addr: Ipv6Addr) -> (Icmpv6Message, u8, u32, Vec<u8>) {
        let mut bytes = frame.to_vec();
        let ip = Ipv6Packet::new_checked(&mut bytes[..]).unwrap();
        assert_eq!(ip.src_addr(), src_addr);
        assert_eq!(ip.dst_addr(), dst_addr);
        assert_eq!(ip.next_header(), IpProtocol::Icmpv6);
        let mut icmp_bytes = bytes[IPV6_HEADER_LEN..].to_vec();
        let icmp = Icmpv6Packet::new_checked(&mut icmp_bytes[..]).unwrap();
        assert!(icmp.verify_checksum(&src_addr, &dst_addr));
        (
            icmp.msg_type(),
            icmp.msg_code(),
            icmp.param_problem_ptr(),
            icmp.payload().to_vec(),
        )
    }

    /// The error quotes the whole offending packet, or just its header when it
    /// has no payload.
    #[test]
    fn test_icmpv4_proto_unreachable() {
        for payload in [&b"hello"[..], b""] {
            let (mut stack, rx, tx) = test_stack(Medium::Ip);
            let packet = ipv4_packet(REMOTE_V4, OUR_V4, IpProtocol(99), payload);
            inject(&mut stack, &rx, packet.clone());

            let tx = tx.borrow();
            assert_eq!(tx.len(), 1);
            let mut bytes = tx[0].clone();
            let ip = Ipv4Packet::new_checked(&mut bytes[..]).unwrap();
            assert_eq!(ip.hop_limit(), 64);
            assert_eq!(ip.total_len() as usize, IPV4_HEADER_LEN + 8 + packet.len());
            let (msg_type, msg_code, quote) = parse_icmpv4_reply(&tx[0], OUR_V4, REMOTE_V4);
            assert_eq!(msg_type, Icmpv4Message::DstUnreachable);
            assert_eq!(msg_code, Icmpv4DstUnreachable::ProtoUnreachable.0);
            assert_eq!(quote, packet);
        }
    }

    /// A stack with two IP-medium interfaces: the first owns [`OUR_V4`]/24,
    /// the second 10.0.0.1/24, and both own fe80::1/64.
    fn test_stack_two_ifaces() -> (Stack<'static>, [Queue; 2], [Sent; 2]) {
        let mut stack = Stack::new(crate::buffers::test_pool(), 0x1234_5678_dead_beef);
        let mut rxs = Vec::new();
        let mut txs = Vec::new();
        for addr in [IpCidr::new(OUR_V4.into(), 24), IpCidr::new(OUR_V4_B.into(), 24)] {
            let driver = TestDevice::new(Medium::Ip);
            let (rx, tx) = (driver.rx.clone(), driver.tx.clone());
            let handle = driver.install(&mut stack, HardwareAddress::Ip);
            stack
                .iface(handle)
                .set_ip_addrs([addr, IpCidr::new(LINK_LOCAL_V6.into(), 64)])
                .unwrap();
            rxs.push(rx);
            txs.push(tx);
        }
        (stack, rxs.try_into().unwrap(), txs.try_into().unwrap())
    }

    const OUR_V4_B: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 1);
    const REMOTE_V4_B: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 2);
    const LINK_LOCAL_V6: Ipv6Addr = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1);
    const LINK_LOCAL_REMOTE_V6: Ipv6Addr = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 2);

    /// Replies are routed like any other egress: a packet whose sender is on-link
    /// for another interface gets its reply out of that interface, not the one it
    /// arrived on (asymmetric routing).
    #[test]
    fn test_reply_routed_out_other_iface() {
        let (mut stack, rx, tx) = test_stack_two_ifaces();
        // Unknown protocol from the second interface's subnet, arriving on the first.
        let packet = ipv4_packet(REMOTE_V4_B, OUR_V4, IpProtocol(99), b"hello");
        inject(&mut stack, &rx[0], packet.clone());

        assert!(tx[0].borrow().is_empty());
        let tx = tx[1].borrow();
        assert_eq!(tx.len(), 1);
        let (msg_type, msg_code, quote) = parse_icmpv4_reply(&tx[0], OUR_V4, REMOTE_V4_B);
        assert_eq!(msg_type, Icmpv4Message::DstUnreachable);
        assert_eq!(msg_code, Icmpv4DstUnreachable::ProtoUnreachable.0);
        assert_eq!(quote, packet);
    }

    /// A reply to an IPv6 link-local source is link-scoped: it goes back out the
    /// arrival interface, even when another interface has a matching on-link
    /// prefix (here, both interfaces own an fe80::/64 address).
    #[test]
    fn test_reply_to_link_local_stays_on_arrival_iface() {
        let (mut stack, rx, tx) = test_stack_two_ifaces();
        let mut icmp = vec![0; 8 + 5];
        {
            let mut echo = Icmpv6Packet::new_unchecked(&mut icmp[..]);
            echo.set_msg_type(Icmpv6Message::EchoRequest);
            echo.set_msg_code(0);
            echo.set_echo_ident(0x1234);
            echo.set_echo_seq_no(1);
            echo.payload_mut().copy_from_slice(b"hello");
            echo.fill_checksum(&LINK_LOCAL_REMOTE_V6, &LINK_LOCAL_V6);
        }
        let packet = ipv6_packet(LINK_LOCAL_REMOTE_V6, LINK_LOCAL_V6, IpProtocol::Icmpv6, &icmp);
        // Arriving on the second interface: an on-link scan would pick the first.
        inject(&mut stack, &rx[1], packet);

        assert!(tx[0].borrow().is_empty());
        let tx = tx[1].borrow();
        assert_eq!(tx.len(), 1);
        let (msg_type, _, _, payload) = parse_icmpv6_reply(&tx[0], LINK_LOCAL_V6, LINK_LOCAL_REMOTE_V6);
        assert_eq!(msg_type, Icmpv6Message::EchoReply);
        assert_eq!(payload, b"hello");
    }

    /// An echo request comes back as a reply with the identifier, sequence number
    /// and payload unchanged. The payload is a full MTU's worth: the reply is built
    /// in the request's own buffer, which has to fit the headers too.
    #[test]
    fn test_icmpv4_echo_reply() {
        let (mut stack, rx, tx) = test_stack(Medium::Ip);
        let payload: Vec<u8> = (0..1472u16).map(|i| i as u8).collect();
        let request = icmpv4_echo(Icmpv4Message::EchoRequest, 0x1234, 7, &payload);
        inject(
            &mut stack,
            &rx,
            ipv4_packet(REMOTE_V4, OUR_V4, IpProtocol::Icmp, &request),
        );

        let tx = tx.borrow();
        assert_eq!(tx.len(), 1);
        let (msg_type, msg_code, data) = parse_icmpv4_reply(&tx[0], OUR_V4, REMOTE_V4);
        assert_eq!(msg_type, Icmpv4Message::EchoReply);
        assert_eq!(msg_code, 0);
        assert_eq!(data, payload);
        assert_eq!(
            tx[0][IPV4_HEADER_LEN..],
            icmpv4_echo(Icmpv4Message::EchoReply, 0x1234, 7, &payload)[..]
        );
    }

    /// Same for ICMPv6.
    #[test]
    fn test_icmpv6_echo_reply() {
        let (mut stack, rx, tx) = test_stack(Medium::Ip);
        let payload: Vec<u8> = (0..1452u16).map(|i| i as u8).collect();
        let request = icmpv6_echo(Icmpv6Message::EchoRequest, 0x1234, 7, &payload, REMOTE_V6, OUR_V6);
        inject(
            &mut stack,
            &rx,
            ipv6_packet(REMOTE_V6, OUR_V6, IpProtocol::Icmpv6, &request),
        );

        let tx = tx.borrow();
        assert_eq!(tx.len(), 1);
        let (msg_type, msg_code, _, data) = parse_icmpv6_reply(&tx[0], OUR_V6, REMOTE_V6);
        assert_eq!(msg_type, Icmpv6Message::EchoReply);
        assert_eq!(msg_code, 0);
        assert_eq!(data, payload);
        assert_eq!(
            tx[0][IPV6_HEADER_LEN..],
            icmpv6_echo(Icmpv6Message::EchoReply, 0x1234, 7, &payload, OUR_V6, REMOTE_V6)[..]
        );
    }

    #[test]
    fn test_icmpv4_no_error_to_broadcast() {
        let (mut stack, rx, tx) = test_stack(Medium::Ip);
        // Unknown protocol on a broadcast-destined packet: no error may be sent.
        let bcast = Ipv4Addr::new(192, 168, 1, 255);
        let packet = ipv4_packet(REMOTE_V4, bcast, IpProtocol(99), b"hello");
        inject(&mut stack, &rx, packet);
        assert!(tx.borrow().is_empty());
    }

    #[test]
    fn test_icmpv4_port_unreachable() {
        let (mut stack, rx, tx) = test_stack(Medium::Ip);
        let datagram = udp_datagram(REMOTE_V4.into(), 4000, OUR_V4.into(), 7, b"echo?");
        let packet = ipv4_packet(REMOTE_V4, OUR_V4, IpProtocol::Udp, &datagram);
        inject(&mut stack, &rx, packet.clone());

        {
            let tx = tx.borrow();
            assert_eq!(tx.len(), 1);
            let (msg_type, msg_code, quote) = parse_icmpv4_reply(&tx[0], OUR_V4, REMOTE_V4);
            assert_eq!(msg_type, Icmpv4Message::DstUnreachable);
            assert_eq!(msg_code, Icmpv4DstUnreachable::PortUnreachable.0);
            assert_eq!(quote, packet);
        }

        // With a socket bound to the port, the datagram is delivered instead.
        let handle = stack.add_udp_socket().unwrap();
        stack.udp_socket(handle).bind(7, ListenSocketAddr::UNSPECIFIED).unwrap();
        inject(&mut stack, &rx, packet.clone());
        assert_eq!(tx.borrow().len(), 1);
        assert_eq!(&stack.udp_socket(handle).recv().unwrap().buf[..], b"echo?");
    }

    #[test]
    fn test_icmpv6_unknown_next_header() {
        let (mut stack, rx, tx) = test_stack(Medium::Ip);
        let packet = ipv6_packet(REMOTE_V6, OUR_V6, IpProtocol(99), b"hello");
        inject(&mut stack, &rx, packet.clone());

        let tx = tx.borrow();
        assert_eq!(tx.len(), 1);
        let (msg_type, msg_code, pointer, quote) = parse_icmpv6_reply(&tx[0], OUR_V6, REMOTE_V6);
        assert_eq!(msg_type, Icmpv6Message::ParamProblem);
        assert_eq!(msg_code, Icmpv6ParamProblem::UnrecognizedNxtHdr.0);
        // The pointer names the fixed header's next header field.
        assert_eq!(pointer, 6);
        assert_eq!(quote, packet);
    }

    #[test]
    fn test_icmpv6_no_error_to_multicast() {
        let (mut stack, rx, tx) = test_stack(Medium::Ip);
        // Unknown protocol on a multicast-destined packet: no error may be sent.
        let packet = ipv6_packet(REMOTE_V6, IPV6_LINK_LOCAL_ALL_NODES, IpProtocol(99), b"hello");
        inject(&mut stack, &rx, packet);
        assert!(tx.borrow().is_empty());
    }

    #[test]
    fn test_icmpv6_port_unreachable() {
        let (mut stack, rx, tx) = test_stack(Medium::Ip);
        let datagram = udp_datagram(REMOTE_V6.into(), 4000, OUR_V6.into(), 7, b"echo?");
        let packet = ipv6_packet(REMOTE_V6, OUR_V6, IpProtocol::Udp, &datagram);
        inject(&mut stack, &rx, packet.clone());

        let tx = tx.borrow();
        assert_eq!(tx.len(), 1);
        let (msg_type, msg_code, _, quote) = parse_icmpv6_reply(&tx[0], OUR_V6, REMOTE_V6);
        assert_eq!(msg_type, Icmpv6Message::DstUnreachable);
        assert_eq!(msg_code, Icmpv6DstUnreachable::PortUnreachable.0);
        assert_eq!(quote, packet);
    }

    /// A hop-by-hop options header carrying the given options (padded to a
    /// multiple of 8 by the caller), followed by the given payload.
    fn hbh_payload(next_header: IpProtocol, options: &[u8], payload: &[u8]) -> Vec<u8> {
        assert_eq!((options.len() + 2) % 8, 0);
        let mut bytes = vec![u8::from(next_header), ((options.len() + 2) / 8 - 1) as u8];
        bytes.extend_from_slice(options);
        bytes.extend_from_slice(payload);
        bytes
    }

    #[test]
    fn test_icmpv6_hop_by_hop_passthrough() {
        let (mut stack, rx, _tx) = test_stack(Medium::Ip);
        let handle = stack.add_udp_socket().unwrap();
        stack.udp_socket(handle).bind(7, ListenSocketAddr::UNSPECIFIED).unwrap();

        // PadN + an unknown option whose action is "skip" (high bits 00): the
        // packet continues to UDP and is delivered, headers intact.
        let datagram = udp_datagram(REMOTE_V6.into(), 4000, OUR_V6.into(), 7, b"echo?");
        let options = [0x01, 0x01, 0x00, 0x02, 0x01, 0x00];
        let packet = ipv6_packet(
            REMOTE_V6,
            OUR_V6,
            IpProtocol::HopByHop,
            &hbh_payload(IpProtocol::Udp, &options, &datagram),
        );
        inject(&mut stack, &rx, packet);

        let mut socket = stack.udp_socket(handle);
        let recv = socket.recv().unwrap();
        assert_eq!(&recv.buf[..], b"echo?");
        assert_eq!(recv.meta.remote_addr, SocketAddr::new(REMOTE_V6.into(), 4000));
    }

    #[test]
    fn test_icmpv6_hop_by_hop_unrecognized_option() {
        let (mut stack, rx, tx) = test_stack(Medium::Ip);

        // High bits 01: discard silently.
        let options = [0x41, 0x04, 0x00, 0x00, 0x00, 0x00];
        let packet = ipv6_packet(
            REMOTE_V6,
            OUR_V6,
            IpProtocol::HopByHop,
            &hbh_payload(IpProtocol::Udp, &options, b""),
        );
        inject(&mut stack, &rx, packet);
        assert!(tx.borrow().is_empty());

        // High bits 10: discard and send a parameter problem, pointing at the
        // offending option (40-byte header + 2 bytes into the extension header).
        let options = [0x81, 0x04, 0x00, 0x00, 0x00, 0x00];
        let packet = ipv6_packet(
            REMOTE_V6,
            OUR_V6,
            IpProtocol::HopByHop,
            &hbh_payload(IpProtocol::Udp, &options, b""),
        );
        inject(&mut stack, &rx, packet.clone());
        {
            let tx = tx.borrow();
            assert_eq!(tx.len(), 1);
            let (msg_type, msg_code, pointer, quote) = parse_icmpv6_reply(&tx[0], OUR_V6, REMOTE_V6);
            assert_eq!(msg_type, Icmpv6Message::ParamProblem);
            assert_eq!(msg_code, Icmpv6ParamProblem::UnrecognizedOption.0);
            assert_eq!(pointer, 42);
            assert_eq!(quote, packet);
        }
    }

    #[test]
    fn test_icmpv6_hop_by_hop_unrecognized_option_multicast() {
        let (mut stack, rx, tx) = test_stack(Medium::Ip);

        // High bits 11: discard, and send the error only if the destination was
        // not multicast, which it is here, so nothing may be sent.
        let options = [0xc1, 0x04, 0x00, 0x00, 0x00, 0x00];
        let packet = ipv6_packet(
            REMOTE_V6,
            IPV6_LINK_LOCAL_ALL_NODES,
            IpProtocol::HopByHop,
            &hbh_payload(IpProtocol::Udp, &options, b""),
        );
        inject(&mut stack, &rx, packet);
        assert!(tx.borrow().is_empty());

        // High bits 10: the error is sent even for a multicast destination, with
        // the source picked from the interface.
        let options = [0x81, 0x04, 0x00, 0x00, 0x00, 0x00];
        let packet = ipv6_packet(
            REMOTE_V6,
            IPV6_LINK_LOCAL_ALL_NODES,
            IpProtocol::HopByHop,
            &hbh_payload(IpProtocol::Udp, &options, b""),
        );
        inject(&mut stack, &rx, packet.clone());
        let tx = tx.borrow();
        assert_eq!(tx.len(), 1);
        let (msg_type, msg_code, _, quote) = parse_icmpv6_reply(&tx[0], OUR_V6, REMOTE_V6);
        assert_eq!(msg_type, Icmpv6Message::ParamProblem);
        assert_eq!(msg_code, Icmpv6ParamProblem::UnrecognizedOption.0);
        assert_eq!(quote, packet);
    }

    #[test]
    fn test_icmp_error_quote_truncated() {
        let (mut stack, rx, tx) = test_stack(Medium::Ip);
        // A big offending packet: the quote is capped so the error fits the
        // minimum MTU (576 for IPv4: 20-byte header + 8-byte ICMP header + quote).
        let packet = ipv4_packet(REMOTE_V4, OUR_V4, IpProtocol(99), &[0xab; 1000]);
        inject(&mut stack, &rx, packet.clone());

        let tx = tx.borrow();
        let (_, _, quote) = parse_icmpv4_reply(&tx[0], OUR_V4, REMOTE_V4);
        assert_eq!(quote.len(), IPV4_MIN_MTU - IPV4_HEADER_LEN - 8);
        assert_eq!(quote, packet[..quote.len()]);
    }

    /// A whole IPv4 packet carrying an ICMPv4 error message quoting `quote`.
    fn icmpv4_error_packet(
        src_addr: Ipv4Addr,
        dst_addr: Ipv4Addr,
        msg_type: Icmpv4Message,
        msg_code: u8,
        quote: &[u8],
    ) -> Vec<u8> {
        let mut icmp = vec![0u8; 8 + quote.len()];
        {
            let mut packet = Icmpv4Packet::new_unchecked(&mut icmp[..]);
            packet.set_msg_type(msg_type);
            packet.set_msg_code(msg_code);
            packet.clear_unused();
            packet.data_mut().copy_from_slice(quote);
            packet.fill_checksum();
        }
        ipv4_packet(src_addr, dst_addr, IpProtocol::Icmp, &icmp)
    }

    /// A whole IPv6 packet carrying an ICMPv6 error message quoting `quote`.
    fn icmpv6_error_packet(
        src_addr: Ipv6Addr,
        dst_addr: Ipv6Addr,
        msg_type: Icmpv6Message,
        msg_code: u8,
        quote: &[u8],
    ) -> Vec<u8> {
        let mut icmp = vec![0u8; 8 + quote.len()];
        {
            let mut packet = Icmpv6Packet::new_unchecked(&mut icmp[..]);
            packet.set_msg_type(msg_type);
            packet.set_msg_code(msg_code);
            packet.clear_reserved();
            packet.payload_mut().copy_from_slice(quote);
            packet.fill_checksum(&src_addr, &dst_addr);
        }
        ipv6_packet(src_addr, dst_addr, IpProtocol::Icmpv6, &icmp)
    }

    #[test]
    fn test_udp_icmp_error_delivery() {
        let (mut stack, rx, tx) = test_stack(Medium::Ip);
        let handle = stack.add_udp_socket().unwrap();
        stack.udp_socket(handle).bind(5000, (REMOTE_V4, 53)).unwrap();
        stack.udp_socket(handle).send_slice(b"query", (REMOTE_V4, 53)).unwrap();
        let sent = tx.borrow().last().unwrap().clone();

        // A port unreachable arrives, quoting the datagram we sent.
        let error = icmpv4_error_packet(
            REMOTE_V4,
            OUR_V4,
            Icmpv4Message::DstUnreachable,
            Icmpv4DstUnreachable::PortUnreachable.into(),
            &sent,
        );
        inject(&mut stack, &rx, error);

        // recv reports it once, clearing it.
        match stack.udp_socket(handle).recv() {
            Err(UdpRecvError::IcmpError { error, remote }) => {
                assert_eq!(error, IcmpError::PortUnreachable);
                assert_eq!(remote, SocketAddr::new(REMOTE_V4.into(), 53));
            }
            other => panic!("expected icmp error, got {:?}", other),
        }
        assert_eq!(stack.udp_socket(handle).take_icmp_error(), None);
        assert!(matches!(stack.udp_socket(handle).recv(), Err(UdpRecvError::Exhausted)));
    }

    #[test]
    fn test_udp_icmp_error_no_match() {
        let (mut stack, rx, _tx) = test_stack(Medium::Ip);
        let handle = stack.add_udp_socket().unwrap();
        stack
            .udp_socket(handle)
            .bind(5000, ListenSocketAddr::UNSPECIFIED)
            .unwrap();

        // An error quoting a flow from another local port: not for this socket.
        let quote = ipv4_packet(
            OUR_V4,
            REMOTE_V4,
            IpProtocol::Udp,
            &udp_datagram(OUR_V4.into(), 6000, REMOTE_V4.into(), 53, b"x"),
        );
        let error = icmpv4_error_packet(
            REMOTE_V4,
            OUR_V4,
            Icmpv4Message::DstUnreachable,
            Icmpv4DstUnreachable::PortUnreachable.into(),
            &quote,
        );
        inject(&mut stack, &rx, error);
        assert_eq!(stack.udp_socket(handle).take_icmp_error(), None);
    }

    #[test]
    fn test_udp_icmp_error_delivery_v6() {
        let (mut stack, rx, tx) = test_stack(Medium::Ip);
        let handle = stack.add_udp_socket().unwrap();
        stack.udp_socket(handle).bind(5000, (REMOTE_V6, 53)).unwrap();
        stack.udp_socket(handle).send_slice(b"query", (REMOTE_V6, 53)).unwrap();
        let sent = tx.borrow().last().unwrap().clone();

        let error = icmpv6_error_packet(
            REMOTE_V6,
            OUR_V6,
            Icmpv6Message::DstUnreachable,
            Icmpv6DstUnreachable::PortUnreachable.into(),
            &sent,
        );
        inject(&mut stack, &rx, error);

        assert_eq!(
            stack.udp_socket(handle).take_icmp_error(),
            Some((IcmpError::PortUnreachable, SocketAddr::new(REMOTE_V6.into(), 53)))
        );
    }

    /// RFC 4443 §2.4(a): an ICMPv6 error of a type we do not know still reaches the
    /// socket whose packet caused it. Like every error, it has the 8-byte header,
    /// and the quote starts after it.
    #[test]
    fn test_udp_icmp_error_unknown_type_v6() {
        let (mut stack, rx, tx) = test_stack(Medium::Ip);
        let handle = stack.add_udp_socket().unwrap();
        stack.udp_socket(handle).bind(5000, (REMOTE_V6, 53)).unwrap();
        stack.udp_socket(handle).send_slice(b"query", (REMOTE_V6, 53)).unwrap();
        let sent = tx.borrow().last().unwrap().clone();

        let error = icmpv6_error_packet(REMOTE_V6, OUR_V6, Icmpv6Message::from(100), 0, &sent);
        inject(&mut stack, &rx, error);

        assert_eq!(
            stack.udp_socket(handle).take_icmp_error(),
            Some((IcmpError::Other, SocketAddr::new(REMOTE_V6.into(), 53)))
        );
    }

    /// Neighbor resolution runs its course when the clock wraps around in the
    /// middle of it, and every poll asks for the next retransmission on time.
    #[test]
    fn test_neighbor_failure_across_wraparound() {
        let driver = TestDevice::new(Medium::Ethernet);
        let tx = driver.tx.clone();
        // 1.5 s before the clock wraps around.
        let start = Instant::from_millis(0u32.wrapping_sub(1500));
        let mut stack = Stack::new(crate::buffers::test_pool(), 0x1234_5678_dead_beef);
        let iface = driver.install(&mut stack, HardwareAddress::Ethernet(OUR_HW));
        stack
            .iface(iface)
            .set_ip_addrs([IpCidr::new(OUR_V4.into(), 24)])
            .unwrap();
        stack.poll(start);
        tx.borrow_mut().clear();

        let dead = Ipv4Addr::new(192, 168, 1, 99);
        let handle = stack.add_udp_socket().unwrap();
        stack
            .udp_socket(handle)
            .bind(5555, ListenSocketAddr::UNSPECIFIED)
            .unwrap();
        stack.udp_socket(handle).send_slice(b"anyone?", (dead, 1000)).unwrap();

        let at = |secs| start + Duration::from_secs(secs);
        assert_eq!(stack.poll(start), at(1));
        assert_eq!(stack.poll(at(1)), at(2));
        assert_eq!(stack.poll(at(2)), at(3));
        assert_eq!(tx.borrow().len(), MAX_MULTICAST_SOLICIT as usize);
        stack.poll(at(3));
        assert_eq!(
            stack.udp_socket(handle).take_icmp_error(),
            Some((IcmpError::HostUnreachable, SocketAddr::new(dead.into(), 1000)))
        );
        assert_eq!(tx.borrow().len(), MAX_MULTICAST_SOLICIT as usize);
    }

    /// A route's expiry is a deadline, and the poll at it removes the route.
    #[test]
    fn test_expired_route_removed() {
        let mut stack = Stack::new(crate::buffers::test_pool(), 0x1234_5678_dead_beef);
        let route = crate::route::Route {
            expires_at: Some(Instant::from_secs(1)),
            ..crate::route::Route::new_ipv4_gateway(Ipv4Addr::new(192, 168, 1, 254), IfaceHandle::new(0))
        };
        stack.routes_mut().add(route).unwrap();
        let dst = IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8));
        let expired = Instant::from_secs(1);
        assert_eq!(stack.poll(Instant::ZERO), expired);
        assert!(stack.routes().lookup(IfaceBinding::Any, &dst).is_some());

        stack.poll(expired);
        assert!(stack.routes().lookup(IfaceBinding::Any, &dst).is_none());
        assert!(stack.routes().is_empty());
    }

    #[test]
    fn test_neighbor_failure_reported_to_udp_socket() {
        let (mut stack, _rx, tx) = test_stack(Medium::Ethernet);
        let dead = Ipv4Addr::new(192, 168, 1, 99);
        let handle = stack.add_udp_socket().unwrap();
        stack
            .udp_socket(handle)
            .bind(5555, ListenSocketAddr::UNSPECIFIED)
            .unwrap();
        stack.udp_socket(handle).send_slice(b"anyone?", (dead, 1000)).unwrap();

        // Let the ARP resolution run out of probes. The local destination
        // unreachable error lands on the socket, and nothing but the ARP
        // requests ever reaches the wire.
        for secs in 1..=4 {
            stack.poll(Instant::ZERO + Duration::from_secs(secs));
        }
        assert_eq!(
            stack.udp_socket(handle).take_icmp_error(),
            Some((IcmpError::HostUnreachable, SocketAddr::new(dead.into(), 1000)))
        );
        assert_eq!(tx.borrow().len(), MAX_MULTICAST_SOLICIT as usize);
    }

    #[test]
    fn test_tcp_connect_aborted_by_icmp_error() {
        let (mut stack, rx, tx) = test_stack(Medium::Ip);
        let handle = stack
            .add_tcp_socket_with_bufs(vec![0; 4096].leak(), vec![0; 4096].leak())
            .unwrap();
        stack.tcp_socket(handle).connect((REMOTE_V4, 80), 0).unwrap();
        stack.poll(Instant::ZERO);
        assert_eq!(stack.tcp_socket(handle).state(), TcpState::SynSent);
        let syn = tx.borrow().last().unwrap().clone();

        // A host unreachable quoting our SYN aborts the nascent connection.
        let error = icmpv4_error_packet(
            REMOTE_V4,
            OUR_V4,
            Icmpv4Message::DstUnreachable,
            Icmpv4DstUnreachable::HostUnreachable.into(),
            &syn,
        );
        inject(&mut stack, &rx, error);

        assert_eq!(stack.tcp_socket(handle).state(), TcpState::Closed);
        assert_eq!(
            stack.tcp_socket(handle).close_reason(),
            Some(crate::tcp::CloseReason::Icmp)
        );
        assert_eq!(
            stack.tcp_socket(handle).take_icmp_error(),
            Some(IcmpError::HostUnreachable)
        );
    }

    #[test]
    fn test_tcp_established_icmp_error_is_soft() {
        let (mut stack, rx, tx) = test_stack(Medium::Ip);
        let handle = stack
            .add_tcp_socket_with_bufs(vec![0; 4096].leak(), vec![0; 4096].leak())
            .unwrap();
        stack.tcp_socket(handle).connect((REMOTE_V4, 80), 0).unwrap();
        stack.poll(Instant::ZERO);
        let syn = tx.borrow().last().unwrap().clone();

        // Complete the handshake with a crafted SYN|ACK.
        let (local_port, syn_seq) = {
            let mut bytes = syn.clone();
            let tcp = TcpPacket::new_checked(&mut bytes[IPV4_HEADER_LEN..]).unwrap();
            (tcp.src_port(), tcp.seq_number())
        };
        let mut segment = vec![0u8; TCP_HEADER_LEN];
        {
            let mut tcp = TcpPacket::new_unchecked(&mut segment[..]);
            tcp.set_src_port(80);
            tcp.set_dst_port(local_port);
            tcp.set_seq_number(TcpSeqNumber(10000));
            tcp.set_ack_number(syn_seq + 1);
            tcp.set_header_len(TCP_HEADER_LEN as u8);
            tcp.set_syn(true);
            tcp.set_ack(true);
            tcp.set_window_len(64000);
            tcp.fill_checksum(&REMOTE_V4.into(), &OUR_V4.into());
        }
        inject(
            &mut stack,
            &rx,
            ipv4_packet(REMOTE_V4, OUR_V4, IpProtocol::Tcp, &segment),
        );
        assert_eq!(stack.tcp_socket(handle).state(), TcpState::Established);

        // An error quoting an in-flight data segment is soft: recorded, not fatal.
        stack.tcp_socket(handle).send_slice(b"hello").unwrap();
        stack.poll(Instant::ZERO);
        let data_segment = tx.borrow().last().unwrap().clone();
        let error = icmpv4_error_packet(
            REMOTE_V4,
            OUR_V4,
            Icmpv4Message::DstUnreachable,
            Icmpv4DstUnreachable::HostUnreachable.into(),
            &data_segment,
        );
        inject(&mut stack, &rx, error);
        assert_eq!(stack.tcp_socket(handle).state(), TcpState::Established);
        assert_eq!(
            stack.tcp_socket(handle).take_icmp_error(),
            Some(IcmpError::HostUnreachable)
        );

        // An error quoting an out-of-window sequence number is a blind spoof:
        // ignored entirely.
        let mut forged = data_segment.clone();
        {
            let mut tcp = TcpPacket::new_unchecked(&mut forged[IPV4_HEADER_LEN..]);
            tcp.set_seq_number(TcpSeqNumber(999_999_999));
        }
        let error = icmpv4_error_packet(
            REMOTE_V4,
            OUR_V4,
            Icmpv4Message::DstUnreachable,
            Icmpv4DstUnreachable::HostUnreachable.into(),
            &forged,
        );
        inject(&mut stack, &rx, error);
        assert_eq!(stack.tcp_socket(handle).state(), TcpState::Established);
        assert_eq!(stack.tcp_socket(handle).take_icmp_error(), None);
    }

    #[test]
    fn test_neighbor_failure_aborts_tcp_connect() {
        let (mut stack, _rx, tx) = test_stack(Medium::Ethernet);
        let dead = Ipv4Addr::new(192, 168, 1, 99);
        let handle = stack
            .add_tcp_socket_with_bufs(vec![0; 4096].leak(), vec![0; 4096].leak())
            .unwrap();
        stack.tcp_socket(handle).connect((dead, 80), 0).unwrap();

        // The SYN is queued on the unresolvable neighbor. When resolution fails, the
        // local destination unreachable error aborts the connect.
        stack.poll(Instant::ZERO);
        assert_eq!(stack.tcp_socket(handle).state(), TcpState::SynSent);
        for secs in 1..=4 {
            stack.poll(Instant::ZERO + Duration::from_secs(secs));
        }
        assert_eq!(stack.tcp_socket(handle).state(), TcpState::Closed);
        assert_eq!(
            stack.tcp_socket(handle).take_icmp_error(),
            Some(IcmpError::HostUnreachable)
        );
        // Nothing but ARP requests ever reached the wire.
        for frame in tx.borrow().iter() {
            let mut bytes = frame.clone();
            let eth = EthernetFrame::new_checked(&mut bytes[..]).unwrap();
            assert_eq!(eth.ethertype(), EthernetProtocol::Arp);
        }
    }

    /// An ICMPv4 echo request or reply, checksum filled in.
    fn icmpv4_echo(msg_type: Icmpv4Message, ident: u16, seq_no: u16, payload: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0; 8 + payload.len()];
        {
            let mut icmp = Icmpv4Packet::new_unchecked(&mut bytes[..]);
            icmp.set_msg_type(msg_type);
            icmp.set_msg_code(0);
            icmp.set_echo_ident(ident);
            icmp.set_echo_seq_no(seq_no);
            icmp.data_mut().copy_from_slice(payload);
            icmp.fill_checksum();
        }
        bytes
    }

    /// An ICMPv6 echo request or reply, checksum filled in.
    pub(crate) fn icmpv6_echo(
        msg_type: Icmpv6Message,
        ident: u16,
        seq_no: u16,
        payload: &[u8],
        src_addr: Ipv6Addr,
        dst_addr: Ipv6Addr,
    ) -> Vec<u8> {
        let mut bytes = vec![0; 8 + payload.len()];
        {
            let mut icmp = Icmpv6Packet::new_unchecked(&mut bytes[..]);
            icmp.set_msg_type(msg_type);
            icmp.set_msg_code(0);
            icmp.set_echo_ident(ident);
            icmp.set_echo_seq_no(seq_no);
            icmp.payload_mut().copy_from_slice(payload);
            icmp.fill_checksum(&src_addr, &dst_addr);
        }
        bytes
    }

    /// The ethertype of a transmitted Ethernet frame.
    fn ethertype_of(frame: &[u8]) -> EthernetProtocol {
        let mut bytes = frame.to_vec();
        EthernetFrame::new_checked(&mut bytes[..]).unwrap().ethertype()
    }

    #[test]
    fn test_iface_ip_addrs() {
        let (mut stack, rx, tx) = test_stack(Medium::Ip);
        let iface = IfaceHandle::new(0);
        let new_addr = Ipv4Addr::new(10, 0, 0, 1);

        assert_eq!(
            stack.iface(iface).ip_addrs(),
            [
                IfaceAddr::manual(IpCidr::new(OUR_V4.into(), 24)),
                IfaceAddr::manual(IpCidr::new(OUR_V6.into(), 64))
            ]
        );
        assert!(stack.iface(iface).has_ip_addr(OUR_V4));
        assert!(!stack.iface(iface).has_ip_addr(new_addr));

        // An echo request to an address we don't have is ignored.
        let echo = ipv4_packet(
            REMOTE_V4,
            new_addr,
            IpProtocol::Icmp,
            &icmpv4_echo(Icmpv4Message::EchoRequest, 0x1234, 1, &[]),
        );
        inject(&mut stack, &rx, echo.clone());
        assert!(tx.borrow().is_empty());

        // A new address is appended, and ingress starts accepting it right away.
        assert_eq!(
            stack.iface(iface).add_ip_addr(IpCidr::new(new_addr.into(), 8)).unwrap(),
            None
        );
        assert!(stack.iface(iface).has_ip_addr(new_addr));
        inject(&mut stack, &rx, echo.clone());
        assert_eq!(tx.borrow().len(), 1);
        let (msg_type, ..) = parse_icmpv4_reply(&tx.borrow()[0], new_addr, REMOTE_V4);
        assert_eq!(msg_type, Icmpv4Message::EchoReply);

        // Re-adding an address already assigned updates its prefix in place,
        // returning the CIDR it had.
        assert_eq!(
            stack
                .iface(iface)
                .add_ip_addr(IpCidr::new(new_addr.into(), 24))
                .unwrap(),
            Some(IpCidr::new(new_addr.into(), 8))
        );
        assert_eq!(
            stack.iface(iface).ip_addrs(),
            [
                IfaceAddr::manual(IpCidr::new(OUR_V4.into(), 24)),
                IfaceAddr::manual(IpCidr::new(OUR_V6.into(), 64)),
                IfaceAddr::manual(IpCidr::new(new_addr.into(), 24)),
            ]
        );

        // Removing hands back the CIDR it was assigned with, once.
        assert_eq!(
            stack.iface(iface).remove_ip_addr(new_addr),
            Some(IpCidr::new(new_addr.into(), 24))
        );
        assert_eq!(stack.iface(iface).remove_ip_addr(new_addr), None);
        assert!(!stack.iface(iface).has_ip_addr(new_addr));

        // ...and ingress stops accepting it.
        tx.borrow_mut().clear();
        inject(&mut stack, &rx, echo);
        assert!(tx.borrow().is_empty());

        // Wholesale replacement.
        stack
            .iface(iface)
            .set_ip_addrs([IpCidr::new(new_addr.into(), 8)])
            .unwrap();
        assert_eq!(
            stack.iface(iface).ip_addrs(),
            [IfaceAddr::manual(IpCidr::new(new_addr.into(), 8))]
        );
        assert!(!stack.iface(iface).has_ip_addr(OUR_V4));
    }

    #[test]
    fn test_iface_reject_non_unicast_ip_addr() {
        use crate::iface::AddrError;

        let (mut stack, _rx, _tx) = test_stack(Medium::Ip);
        let before = stack.iface(IfaceHandle::new(0)).ip_addrs().to_vec();
        let generation = stack.iface(IfaceHandle::new(0)).config_generation();

        // Multicast, broadcast and unspecified addresses are all rejected, by both
        // methods, and nothing changes.
        for addr in [
            Ipv4Addr::new(224, 0, 0, 1),
            Ipv4Addr::new(255, 255, 255, 255),
            Ipv4Addr::new(0, 0, 0, 0),
        ] {
            assert_eq!(
                stack
                    .iface(IfaceHandle::new(0))
                    .add_ip_addr(IpCidr::new(addr.into(), 24)),
                Err(AddrError::NotUnicast)
            );
            assert_eq!(
                stack
                    .iface(IfaceHandle::new(0))
                    .set_ip_addrs([IpCidr::new(OUR_V4.into(), 24), IpCidr::new(addr.into(), 24)]),
                Err(AddrError::NotUnicast)
            );
        }
        assert_eq!(stack.iface(IfaceHandle::new(0)).ip_addrs(), &before[..]);
        assert_eq!(stack.iface(IfaceHandle::new(0)).config_generation(), generation);
    }

    #[test]
    fn test_iface_set_hardware_addr_wrong_medium() {
        use crate::iface::MediumMismatch;

        let (mut stack, _rx, _tx) = test_stack(Medium::Ethernet);
        let handle = IfaceHandle::new(0);
        let before = stack.iface(handle).hardware_addr();
        assert_eq!(
            stack.iface(handle).set_hardware_addr(HardwareAddress::Ip),
            Err(MediumMismatch)
        );
        assert_eq!(stack.iface(handle).hardware_addr(), before);

        let (mut stack, _rx, _tx) = test_stack(Medium::Ip);
        assert_eq!(
            stack
                .iface(handle)
                .set_hardware_addr(HardwareAddress::Ethernet(EthernetAddress([0x02, 0, 0, 0, 0, 0x02]))),
            Err(MediumMismatch)
        );
        assert_eq!(stack.iface(handle).hardware_addr(), HardwareAddress::Ip);
    }

    #[test]
    fn test_add_iface_hardware_addr_mismatch() {
        use crate::iface::AddIfaceError;

        // An Ethernet device reporting no hardware address at all.
        let mut stack = Stack::new(crate::buffers::test_pool(), 1);
        let mut driver = TestDevice::new(Medium::Ethernet);
        driver.hardware_addr = HardwareAddress::Ip;
        let driver = Box::leak(Box::new(driver));
        assert_eq!(
            stack.add_iface_borrowed(driver),
            Err(AddIfaceError::HardwareAddrMismatch)
        );
        assert!(stack.ifaces().next().is_none());
    }

    /// A stack with an IP interface whose driver needs no headroom, owning
    /// [`OUR_V4_B`]/24, and an Ethernet interface whose driver needs
    /// `big_headroom`, owning [`OUR_V4`]/24 and knowing [`REMOTE_HW`] for
    /// [`REMOTE_V4`]. Both devices take whole buffers.
    fn test_stack_headrooms(big_headroom: usize) -> (Stack<'static>, [TestDevice; 2]) {
        let mut stack = Stack::new(crate::buffers::test_pool(), 1);
        let mtu = crate::buffers::TEST_POOL_SIZE;
        let small = TestDevice::new(Medium::Ip).with_mtu(mtu).with_tx_headroom(0);
        let big = TestDevice::new(Medium::Ethernet)
            .with_mtu(mtu)
            .with_tx_headroom(big_headroom);
        let small_if = small.install(&mut stack, HardwareAddress::Ip);
        let big_if = big.install(&mut stack, HardwareAddress::Ethernet(OUR_HW));
        stack
            .iface(small_if)
            .set_ip_addrs([IpCidr::new(OUR_V4_B.into(), 24)])
            .unwrap();
        stack
            .iface(big_if)
            .set_ip_addrs([IpCidr::new(OUR_V4.into(), 24)])
            .unwrap();
        inject(&mut stack, &big.rx, arp_request_from(REMOTE_HW, REMOTE_V4));
        small.tx.borrow_mut().clear();
        big.tx.borrow_mut().clear();
        (stack, [small, big])
    }

    /// Each interface leaves the headroom its own driver asks for: the test device
    /// checks every frame it gets. The IP MTU of each is what a buffer holds after
    /// its own headroom, and a datagram that fills it goes out.
    #[test]
    fn test_tx_headroom_per_iface() {
        let (mut stack, [small, big]) = test_stack_headrooms(100);
        let mtu = crate::buffers::TEST_POOL_SIZE;
        let small_mtu = stack.iface(IfaceHandle::new(0)).ip_mtu();
        let big_mtu = stack.iface(IfaceHandle::new(1)).ip_mtu();
        assert_eq!(small_mtu, mtu);
        assert_eq!(big_mtu, mtu - 100 - ETHERNET_HEADER_LEN);

        let handle = stack.add_udp_socket().unwrap();
        let mut socket = stack.udp_socket(handle);
        socket.bind(5000, ListenSocketAddr::UNSPECIFIED).unwrap();
        // The headroom for a buffer built before routing is the most any
        // interface needs, with the larger IP header for a dual-stack bind.
        assert_eq!(
            socket.send_headroom(),
            100 + ETHERNET_HEADER_LEN + IPV6_HEADER_LEN + UDP_HEADER_LEN
        );
        // A bind scoped to one IP version gets that version's header.
        for (addr, ip_header_len) in [
            (IpAddr::from(Ipv4Addr::UNSPECIFIED), IPV4_HEADER_LEN),
            (IpAddr::from(Ipv6Addr::UNSPECIFIED), IPV6_HEADER_LEN),
        ] {
            let scoped = stack.add_udp_socket().unwrap();
            let mut scoped = stack.udp_socket(scoped);
            scoped.bind((addr, 5001), ListenSocketAddr::UNSPECIFIED).unwrap();
            assert_eq!(
                scoped.send_headroom(),
                100 + ETHERNET_HEADER_LEN + ip_header_len + UDP_HEADER_LEN
            );
        }

        let mut socket = stack.udp_socket(handle);
        let payload = vec![0x5a; small_mtu - IPV4_HEADER_LEN - UDP_HEADER_LEN];
        socket.send_slice(&payload, (REMOTE_V4_B, 53)).unwrap();
        let payload = vec![0xa5; big_mtu - IPV4_HEADER_LEN - UDP_HEADER_LEN];
        socket.send_slice(&payload, (REMOTE_V4, 53)).unwrap();
        assert_eq!(
            socket.send_slice(&[0; 1], (REMOTE_V4, 53)).map(|_| ()),
            Ok(()),
            "a small datagram goes out of the big interface too"
        );

        assert_eq!(small.tx.borrow().len(), 1);
        assert_eq!(small.tx.borrow()[0].len(), small_mtu);
        assert_eq!(big.tx.borrow().len(), 2);
        assert_eq!(big.tx.borrow()[0].len(), ETHERNET_HEADER_LEN + big_mtu);

        // A segment the stack builds itself, on each interface.
        for remote in [REMOTE_V4, REMOTE_V4_B] {
            let tcp = stack
                .add_tcp_socket_with_bufs(vec![0; 1024].leak(), vec![0; 1024].leak())
                .unwrap();
            stack.tcp_socket(tcp).connect((remote, 80), 0).unwrap();
        }
        stack.poll(Instant::ZERO);
        assert_eq!(small.tx.borrow().len(), 2);
        assert_eq!(big.tx.borrow().len(), 3);
    }

    /// An interface whose driver needs so much headroom that a buffer can't hold
    /// the stack's headers after it is refused.
    #[test]
    fn test_add_iface_buffer_too_small() {
        use crate::iface::AddIfaceError;

        let mut stack = Stack::new(crate::buffers::test_pool(), 1);
        let room = crate::iface::min_ip_room(Medium::Ip);
        let headroom = crate::buffers::TEST_POOL_SIZE - room;
        let driver = Box::leak(Box::new(TestDevice::new(Medium::Ip).with_tx_headroom(headroom + 1)));
        assert_eq!(stack.add_iface_borrowed(driver), Err(AddIfaceError::BufferTooSmall));
        let driver = Box::leak(Box::new(TestDevice::new(Medium::Ip).with_tx_headroom(usize::MAX)));
        assert_eq!(stack.add_iface_borrowed(driver), Err(AddIfaceError::BufferTooSmall));
        assert!(stack.ifaces().next().is_none());

        // Exactly enough is fine, and caps the IP MTU.
        let driver = Box::leak(Box::new(TestDevice::new(Medium::Ip).with_tx_headroom(headroom)));
        let iface = stack.add_iface_borrowed(driver).unwrap();
        assert_eq!(stack.iface(iface).ip_mtu(), room);
    }

    /// With DHCP, an Ethernet interface must leave room for a whole DHCP message,
    /// an IP one doesn't.
    #[test]
    fn test_add_iface_buffer_too_small_for_dhcp() {
        use crate::iface::AddIfaceError;

        let mut stack = Stack::new(crate::buffers::test_pool(), 1);
        let headroom = crate::buffers::TEST_POOL_SIZE - ETHERNET_HEADER_LEN - IPV4_MIN_MTU + 1;
        let driver = Box::leak(Box::new(TestDevice::new(Medium::Ethernet).with_tx_headroom(headroom)));
        assert_eq!(stack.add_iface_borrowed(driver), Err(AddIfaceError::BufferTooSmall));
        let driver = Box::leak(Box::new(
            TestDevice::new(Medium::Ethernet).with_tx_headroom(headroom - 1),
        ));
        stack.add_iface_borrowed(driver).unwrap();
        let driver = Box::leak(Box::new(TestDevice::new(Medium::Ip).with_tx_headroom(headroom)));
        stack.add_iface_borrowed(driver).unwrap();
    }

    /// The echo reply is built in the request's buffer. The request arrived with
    /// less headroom than the reply needs out of an interface whose driver asks
    /// for some, so it is moved to make room.
    #[test]
    fn test_tx_headroom_echo_reply() {
        let (mut stack, [_small, big]) = test_stack_headrooms(100);
        let ip_mtu = stack.iface(IfaceHandle::new(1)).ip_mtu();
        let payload: Vec<u8> = (0..ip_mtu - IPV4_HEADER_LEN - 8).map(|i| i as u8).collect();
        let request = icmpv4_echo(Icmpv4Message::EchoRequest, 0x1234, 7, &payload);
        let mut frame = arp_request_from(REMOTE_HW, REMOTE_V4)[..ETHERNET_HEADER_LEN].to_vec();
        EthernetFrame::new_unchecked(&mut frame[..]).set_dst_addr(OUR_HW);
        EthernetFrame::new_unchecked(&mut frame[..]).set_ethertype(EthernetProtocol::Ipv4);
        frame.extend_from_slice(&ipv4_packet(REMOTE_V4, OUR_V4, IpProtocol::Icmp, &request));
        inject(&mut stack, &big.rx, frame);

        let tx = big.tx.borrow();
        assert_eq!(tx.len(), 1);
        let (msg_type, _, data) = parse_icmpv4_reply(&tx[0][ETHERNET_HEADER_LEN..], OUR_V4, REMOTE_V4);
        assert_eq!(msg_type, Icmpv4Message::EchoReply);
        assert_eq!(data, payload);
    }

    /// SLAAC needs a link layer: turning it on elsewhere is an error, not a
    /// panic, and nothing is turned on.
    #[test]
    fn test_set_slaac_wrong_medium() {
        use crate::iface::MediumMismatch;

        let (mut stack, _rx, tx) = test_stack(Medium::Ip);
        let iface = IfaceHandle::new(0);
        assert_eq!(
            stack.iface(iface).set_slaac(Some(SlaacConfig::default())),
            Err(MediumMismatch)
        );
        assert_eq!(stack.iface(iface).slaac(), None);
        // No router solicitation goes out.
        stack.poll(Instant::from_millis(0));
        assert!(tx.borrow().is_empty());
    }

    /// An ARP request for [`OUR_V4`] from `remote_hw`/`remote_ip`, as an Ethernet
    /// frame. Processing it teaches the stack the sender's mapping.
    fn arp_request_from(remote_hw: EthernetAddress, remote_ip: Ipv4Addr) -> Vec<u8> {
        let mut request = vec![0; ETHERNET_HEADER_LEN + ARP_BUFFER_LEN];
        {
            let mut eth = EthernetFrame::new_unchecked(&mut request[..]);
            eth.set_dst_addr(EthernetAddress::BROADCAST);
            eth.set_src_addr(remote_hw);
            eth.set_ethertype(EthernetProtocol::Arp);
            let mut arp = ArpPacket::new_unchecked(&mut request[ETHERNET_HEADER_LEN..]);
            arp.set_hardware_type(ArpHardware::Ethernet);
            arp.set_protocol_type(EthernetProtocol::Ipv4);
            arp.set_hardware_len(6);
            arp.set_protocol_len(4);
            arp.set_operation(ArpOperation::Request);
            arp.set_source_hardware_addr(remote_hw.as_bytes());
            arp.set_source_protocol_addr(&remote_ip.octets());
            arp.set_target_hardware_addr(&[0; 6]);
            arp.set_target_protocol_addr(&OUR_V4.octets());
        }
        request
    }

    /// A DNS query whose send finds the device full is not failed: it is treated
    /// as lost, and the retransmission goes out once there is room.
    #[test]
    fn test_device_full_dns_query_retransmits() {
        use crate::dns::{DnsClient, GetQueryResultError};
        use crate::wire::dns::Type;

        let (mut stack, _rx, tx, room) = test_stack_with_room(Medium::Ip);
        let mut dns = DnsClient::new(&mut stack, &[IpAddr::V4(REMOTE_V4)]).unwrap();
        let query = dns.start_query(&mut stack, "example.com", Type::A).unwrap();

        room.set(Some(0));
        let _ = stack.poll(Instant::ZERO);
        let deadline = dns.poll(&mut stack, Instant::ZERO);
        assert!(tx.borrow().is_empty());
        assert_eq!(dns.get_query_result(query), Err(GetQueryResultError::Pending));

        room.set(None);
        let _ = stack.poll(deadline);
        let _ = dns.poll(&mut stack, deadline);
        assert_eq!(tx.borrow().len(), 1);
        assert_eq!(dns.get_query_result(query), Err(GetQueryResultError::Pending));
    }

    /// A DNS server that doesn't answer is given up on when its timeout expires, not
    /// at the first retransmission after that.
    #[test]
    fn test_dns_query_timeout() {
        use crate::dns::DnsClient;
        use crate::wire::dns::Type;

        const OTHER_V4: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 3);
        let (mut stack, _rx, tx) = test_stack(Medium::Ip);
        let mut dns = DnsClient::new(&mut stack, &[IpAddr::V4(REMOTE_V4), IpAddr::V4(OTHER_V4)]).unwrap();
        dns.start_query(&mut stack, "example.com", Type::A).unwrap();

        // Poll at every deadline, like a main loop does.
        let mut sent = Vec::new();
        let mut now = Instant::ZERO;
        while now <= Instant::from_secs(10) {
            let deadline = stack.poll(now).min(dns.poll(&mut stack, now));
            for mut packet in tx.borrow_mut().drain(..) {
                sent.push((now, Ipv4Packet::new_checked(&mut packet[..]).unwrap().dst_addr()));
            }
            now = deadline;
        }

        // The retransmissions to the first server back off, and its 10 s timeout
        // comes before the next one. The query moves on to the second server then.
        assert_eq!(
            sent,
            [
                (Instant::from_secs(0), REMOTE_V4),
                (Instant::from_secs(1), REMOTE_V4),
                (Instant::from_secs(3), REMOTE_V4),
                (Instant::from_secs(7), REMOTE_V4),
                (Instant::from_secs(10), OTHER_V4),
            ]
        );
    }

    /// Packets parked on a neighbor resolution stay parked if the device has no
    /// room when the resolution comes in, and go out on a later poll.
    #[test]
    fn test_device_full_keeps_packets_parked() {
        const OTHER_V4: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 3);
        let (mut stack, rx, tx, room) = test_stack_with_room(Medium::Ethernet);
        let remote_hw = EthernetAddress([0x02, 0, 0, 0, 0, 0x02]);
        let other_hw = EthernetAddress([0x02, 0, 0, 0, 0, 0x03]);
        let udp = stack.add_udp_socket().unwrap();
        stack.udp_socket(udp).bind(5555, ListenSocketAddr::UNSPECIFIED).unwrap();

        // Two datagrams park on two unresolved neighbors. Only the ARP requests
        // reach the wire.
        room.set(Some(2));
        stack.udp_socket(udp).send_slice(b"one", (REMOTE_V4, 1000)).unwrap();
        stack.udp_socket(udp).send_slice(b"two", (OTHER_V4, 1000)).unwrap();
        assert_eq!(tx.borrow().len(), 2);
        assert!(tx.borrow().iter().all(|f| ethertype_of(f) == EthernetProtocol::Arp));

        // The neighbors resolve while the device is full: nothing is flushed and
        // nothing is lost. (The ARP replies we owe are best-effort and are dropped.)
        room.set(Some(0));
        inject(&mut stack, &rx, arp_request_from(remote_hw, REMOTE_V4));
        inject(&mut stack, &rx, arp_request_from(other_hw, OTHER_V4));
        assert_eq!(tx.borrow().len(), 2);

        // Room for one: one parked datagram goes out, the other waits.
        room.set(Some(1));
        stack.poll(Instant::ZERO);
        assert_eq!(tx.borrow().len(), 3);
        assert_eq!(ethertype_of(&tx.borrow()[2]), EthernetProtocol::Ipv4);
        assert!(tx.borrow()[2].ends_with(b"one"));

        room.set(None);
        stack.poll(Instant::ZERO);
        assert_eq!(tx.borrow().len(), 4);
        assert!(tx.borrow()[3].ends_with(b"two"));
    }

    /// TCP holds a segment back while the device is full, leaving the socket as
    /// if it had never tried, and does not ask to be polled again for it: the
    /// device wakes the poll task when it has room.
    #[test]
    fn test_device_full_holds_tcp_segment_back() {
        let (mut stack, rx, tx, room) = test_stack_with_room(Medium::Ethernet);
        let remote_hw = EthernetAddress([0x02, 0, 0, 0, 0, 0x02]);
        inject(&mut stack, &rx, arp_request_from(remote_hw, REMOTE_V4));
        tx.borrow_mut().clear();

        let handle = stack
            .add_tcp_socket_with_bufs(vec![0; 4096].leak(), vec![0; 4096].leak())
            .unwrap();
        stack.tcp_socket(handle).connect((REMOTE_V4, 80), 0).unwrap();

        // Nothing is due but the expiry of the neighbor entry learned at 0.
        room.set(Some(0));
        for secs in 0..5 {
            assert_eq!(
                stack.poll(Instant::from_secs(secs)),
                Instant::ZERO + crate::neighbor::NeighborCache::ENTRY_LIFETIME
            );
        }
        assert!(tx.borrow().is_empty());
        assert_eq!(stack.tcp_socket(handle).state(), TcpState::SynSent);

        // With room, the SYN goes out once, and the retransmit timer is armed
        // only now.
        room.set(Some(1));
        let deadline = stack.poll(Instant::from_secs(5));
        assert_eq!(tx.borrow().len(), 1);
        assert_eq!(ethertype_of(&tx.borrow()[0]), EthernetProtocol::Ipv4);
        assert!(deadline > Instant::from_secs(5) && deadline < idle_deadline(Instant::from_secs(5)));
        assert_eq!(stack.poll(Instant::from_secs(5)), deadline);
        assert_eq!(tx.borrow().len(), 1);
    }

    /// A connection that times out while the device is full closes, and doesn't
    /// keep asking to be polled while its RST waits for room.
    #[test]
    fn test_device_full_tcp_timeout_does_not_busy_poll() {
        let (mut stack, rx, tx, room) = test_stack_with_room(Medium::Ethernet);
        let remote_hw = EthernetAddress([0x02, 0, 0, 0, 0, 0x02]);
        inject(&mut stack, &rx, arp_request_from(remote_hw, REMOTE_V4));
        tx.borrow_mut().clear();

        let handle = stack
            .add_tcp_socket_with_bufs(vec![0; 4096].leak(), vec![0; 4096].leak())
            .unwrap();
        stack.tcp_socket(handle).set_timeout(Some(Duration::from_secs(10)));
        stack.tcp_socket(handle).connect((REMOTE_V4, 80), 0).unwrap();

        // The SYN is held back, and the timeout is the only deadline.
        room.set(Some(0));
        assert_eq!(stack.poll(Instant::ZERO), Instant::from_secs(10));

        // It fires: the connection is aborted, and nothing is due until the
        // device has room, but the expiry of the neighbor entry learned at 0.
        let now = Instant::from_secs(10);
        stack.poll(now);
        assert_eq!(stack.tcp_socket(handle).state(), TcpState::Closed);
        assert_eq!(
            stack.poll(now),
            Instant::ZERO + crate::neighbor::NeighborCache::ENTRY_LIFETIME
        );
        assert!(tx.borrow().is_empty());

        // With room, the RST goes out, and the socket forgets the connection.
        room.set(Some(1));
        assert_eq!(
            stack.poll(now),
            Instant::ZERO + crate::neighbor::NeighborCache::ENTRY_LIFETIME
        );
        assert_eq!(tx.borrow().len(), 1);
        assert_eq!(stack.tcp_socket(handle).remote_addr(), None);
    }

    #[test]
    fn test_iface_addr_change_invalidates_link_state() {
        let (mut stack, rx, tx) = test_stack(Medium::Ethernet);
        let iface = IfaceHandle::new(0);
        let remote_hw = EthernetAddress([0x02, 0, 0, 0, 0, 0x02]);

        // Learn the remote's hardware address from an ARP request for us.
        inject(&mut stack, &rx, arp_request_from(remote_hw, REMOTE_V4));
        assert_eq!(tx.borrow().len(), 1); // the ARP reply
        assert_eq!(ethertype_of(&tx.borrow()[0]), EthernetProtocol::Arp);

        // The neighbor is now resolved: a datagram to it goes out immediately.
        let udp = stack.add_udp_socket().unwrap();
        stack.udp_socket(udp).bind(5555, ListenSocketAddr::UNSPECIFIED).unwrap();
        stack.udp_socket(udp).send_slice(b"hi", (REMOTE_V4, 1000)).unwrap();
        assert_eq!(tx.borrow().len(), 2);
        assert_eq!(ethertype_of(&tx.borrow()[1]), EthernetProtocol::Ipv4);

        // Queue a packet on a neighbor that will never answer.
        let dead = Ipv4Addr::new(192, 168, 1, 99);
        stack.udp_socket(udp).send_slice(b"anyone?", (dead, 1000)).unwrap();
        assert_eq!(tx.borrow().len(), 3);
        assert_eq!(ethertype_of(&tx.borrow()[2]), EthernetProtocol::Arp);

        // Changing the interface's addresses invalidates both: the queued packet
        // is dropped (no solicitation is ever retransmitted for it)...
        stack
            .iface(iface)
            .set_ip_addrs([IpCidr::new(OUR_V4.into(), 24)])
            .unwrap();
        for secs in 1..=4 {
            stack.poll(Instant::ZERO + Duration::from_secs(secs));
        }
        assert_eq!(tx.borrow().len(), 3);

        // ...and the learned mapping is gone, so the next datagram to the remote
        // has to resolve it again.
        stack.udp_socket(udp).send_slice(b"hi", (REMOTE_V4, 1000)).unwrap();
        assert_eq!(tx.borrow().len(), 4);
        assert_eq!(ethertype_of(&tx.borrow()[3]), EthernetProtocol::Arp);
    }

    /// An Ethernet frame carrying a neighbor solicitation from `remote_hw`/`remote_ll`
    /// for `target`, sent to `dst_addr`, with a source link-layer address option.
    fn neighbor_solicit(
        remote_hw: EthernetAddress,
        remote_ll: Ipv6Addr,
        dst_addr: Ipv6Addr,
        target: Ipv6Addr,
    ) -> Vec<u8> {
        let mut slla = [0; 8];
        {
            let mut opt = NdiscOption::new_unchecked(&mut slla);
            opt.set_option_type(NdiscOptionType::SourceLinkLayerAddr);
            opt.set_data_len(1);
            opt.set_link_layer_addr(RawHardwareAddress::from(remote_hw));
        }
        neighbor_solicit_with_options(remote_hw, remote_ll, dst_addr, target, &slla)
    }

    /// Like [`neighbor_solicit`], with `options` as the whole options area.
    fn neighbor_solicit_with_options(
        remote_hw: EthernetAddress,
        remote_ll: Ipv6Addr,
        dst_addr: Ipv6Addr,
        target: Ipv6Addr,
        options: &[u8],
    ) -> Vec<u8> {
        let mut icmp = vec![0; 24 + options.len()];
        {
            let mut ns = Icmpv6Packet::new_unchecked(&mut icmp[..]);
            ns.set_msg_type(Icmpv6Message::NeighborSolicit);
            ns.set_msg_code(0);
            ns.clear_reserved();
            ns.set_target_addr(target);
            ns.payload_mut().copy_from_slice(options);
            ns.fill_checksum(&remote_ll, &dst_addr);
        }
        let mut ip = ipv6_packet(remote_ll, dst_addr, IpProtocol::Icmpv6, &icmp);
        Ipv6Packet::new_unchecked(&mut ip[..]).set_hop_limit(255);

        let mut frame = vec![0; ETHERNET_HEADER_LEN];
        {
            let mut eth = EthernetFrame::new_unchecked(&mut frame[..]);
            eth.set_dst_addr(OUR_HW);
            eth.set_src_addr(remote_hw);
            eth.set_ethertype(EthernetProtocol::Ipv6);
        }
        frame.extend_from_slice(&ip);
        frame
    }

    /// A neighbor solicitation is answered whether its destination is the target's
    /// solicited-node multicast address (address resolution) or one of our unicast
    /// addresses (a NUD probe), RFC 4861 §7.2.3.
    #[test]
    fn test_ndisc_solicit_multicast_and_unicast() {
        let remote_hw = EthernetAddress([0x02, 0, 0, 0, 0, 0x02]);
        let remote_ll = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0xff, 0xfe00, 0x2);

        for dst_addr in [OUR_LINK_LOCAL.solicited_node(), OUR_LINK_LOCAL] {
            let (mut stack, rx, tx) = test_stack(Medium::Ethernet);
            inject(
                &mut stack,
                &rx,
                neighbor_solicit(remote_hw, remote_ll, dst_addr, OUR_LINK_LOCAL),
            );

            let tx = tx.borrow();
            assert_eq!(tx.len(), 1, "no advert for a solicitation to {dst_addr}");
            let mut bytes = tx[0][ETHERNET_HEADER_LEN..].to_vec();
            let ip = Ipv6Packet::new_checked(&mut bytes[..]).unwrap();
            assert_eq!(ip.src_addr(), OUR_LINK_LOCAL);
            assert_eq!(ip.dst_addr(), remote_ll);
            let mut icmp_bytes = bytes[IPV6_HEADER_LEN..].to_vec();
            let na = Icmpv6Packet::new_checked(&mut icmp_bytes[..]).unwrap();
            assert!(na.verify_checksum(&OUR_LINK_LOCAL, &remote_ll));
            assert_eq!(na.msg_type(), Icmpv6Message::NeighborAdvert);
            assert_eq!(na.target_addr(), OUR_LINK_LOCAL);
            assert!(na.neighbor_flags().contains(NdiscNeighborFlags::SOLICITED));
        }

        // A solicitation whose target is not our address is not answered, even
        // when addressed to our unicast address.
        let (mut stack, rx, tx) = test_stack(Medium::Ethernet);
        inject(
            &mut stack,
            &rx,
            neighbor_solicit(remote_hw, remote_ll, OUR_LINK_LOCAL, remote_ll),
        );
        assert!(tx.borrow().is_empty());
    }

    /// RFC 4861 §7.1.1: options a solicitation does not use are ignored, whatever
    /// their contents, and so is a source link-layer address option that does not
    /// parse. Only broken option framing discards the solicitation.
    #[test]
    fn test_ndisc_solicit_ignores_unused_options() {
        let remote_hw = EthernetAddress([0x02, 0, 0, 0, 0, 0x02]);
        let remote_ll = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0xff, 0xfe00, 0x2);
        let dst_addr = OUR_LINK_LOCAL.solicited_node();
        let mut slla = [0x01, 0x01, 0, 0, 0, 0, 0, 0];
        slla[2..].copy_from_slice(remote_hw.as_bytes());

        let solicit = |options: &[u8]| {
            let (mut stack, rx, tx) = test_stack(Medium::Ethernet);
            let ns = neighbor_solicit_with_options(remote_hw, remote_ll, dst_addr, OUR_LINK_LOCAL, options);
            inject(&mut stack, &rx, ns);
            let tx = tx.borrow();
            (tx.len(), cached_lladdr(&stack, remote_ll))
        };

        // A Redirected Header and a Prefix Information option, each too short
        // for its type.
        let short_redirected = [0x04, 0x01, 0, 0, 0, 0, 0, 0];
        let short_prefix = [0x03, 0x01, 0, 0, 0, 0, 0, 0];
        assert_eq!(
            solicit(&[short_redirected, short_prefix, slla].concat()),
            (1, Some(remote_hw))
        );

        // A source link-layer address option that is no Ethernet address (16
        // bytes), next to the one that is. Only with 802.15.4 does the option
        // yield more than the 6 bytes of an Ethernet address, which then fail to
        // parse.

        // An option of Length 0 after the address option, and one that runs past
        // the end of the message.
        assert_eq!(solicit(&[&slla[..], &[0xc8, 0, 0, 0, 0, 0, 0, 0]].concat()), (0, None));
        assert_eq!(solicit(&[&slla[..], &[0xc8, 2, 0, 0, 0, 0, 0, 0]].concat()), (0, None));
    }

    // ===== IPv4 fragmentation and reassembly =====

    const REMOTE_HW: EthernetAddress = EthernetAddress([0x02, 0, 0, 0, 0, 0x02]);

    // ===== Checksum offload =====

    /// The offload constants and defaults.
    #[test]
    fn test_checksum_offload_defaults() {
        assert!(!ChecksumOffload::NONE.rx && !ChecksumOffload::NONE.tx);
        assert!(ChecksumOffload::BOTH.rx && ChecksumOffload::BOTH.tx);
        // The default is no offload: everything in software.
        assert_eq!(ChecksumOffload::default(), ChecksumOffload::NONE);
        assert_eq!(ChecksumCapabilities::default().udp, ChecksumOffload::NONE);
        assert_eq!(ChecksumCapabilities::all_offloaded().udp, ChecksumOffload::BOTH);
    }

    /// Corrupt the checksum field at `offset` of `packet`.
    fn corrupt_checksum(packet: &mut [u8], offset: usize) {
        packet[offset] ^= 0xff;
        packet[offset + 1] ^= 0xff;
    }

    /// The checksum field at `offset` of `packet`.
    fn checksum_at(packet: &[u8], offset: usize) -> u16 {
        u16::from_be_bytes([packet[offset], packet[offset + 1]])
    }

    /// Offset of the checksum field within an IPv4 header, an ICMP message, and a
    /// UDP or TCP header.
    const IPV4_CHECKSUM: usize = 10;
    const ICMP_CHECKSUM: usize = 2;
    const UDP_CHECKSUM: usize = 6;
    const TCP_CHECKSUM: usize = 16;

    /// A device that verifies the IPv4 header checksum itself: a packet with a bad
    /// one is processed anyway. With the default capabilities it is dropped.
    #[test]
    fn test_checksum_offload_rx_ipv4() {
        let request = icmpv4_echo(Icmpv4Message::EchoRequest, 0x1234, 7, b"ping");
        let mut packet = ipv4_packet(REMOTE_V4, OUR_V4, IpProtocol::Icmp, &request);
        corrupt_checksum(&mut packet, IPV4_CHECKSUM);

        let mut caps = ChecksumCapabilities::default();
        caps.ipv4 = ChecksumOffload::BOTH;
        let (mut stack, rx, tx) = test_stack_with_checksum(Medium::Ip, caps);
        inject(&mut stack, &rx, packet.clone());
        assert_eq!(tx.borrow().len(), 1);

        let (mut stack, rx, tx) = test_stack(Medium::Ip);
        inject(&mut stack, &rx, packet);
        assert!(tx.borrow().is_empty());
    }

    /// Same for the ICMPv4 checksum.
    #[test]
    fn test_checksum_offload_rx_icmpv4() {
        let mut request = icmpv4_echo(Icmpv4Message::EchoRequest, 0x1234, 7, b"ping");
        corrupt_checksum(&mut request, ICMP_CHECKSUM);
        let packet = ipv4_packet(REMOTE_V4, OUR_V4, IpProtocol::Icmp, &request);

        let mut caps = ChecksumCapabilities::default();
        caps.icmpv4 = ChecksumOffload::BOTH;
        let (mut stack, rx, tx) = test_stack_with_checksum(Medium::Ip, caps);
        inject(&mut stack, &rx, packet.clone());
        assert_eq!(tx.borrow().len(), 1);

        let (mut stack, rx, tx) = test_stack(Medium::Ip);
        inject(&mut stack, &rx, packet);
        assert!(tx.borrow().is_empty());
    }

    /// Same for the ICMPv6 checksum.
    #[test]
    fn test_checksum_offload_rx_icmpv6() {
        let mut request = icmpv6_echo(Icmpv6Message::EchoRequest, 0x1234, 7, b"ping", REMOTE_V6, OUR_V6);
        corrupt_checksum(&mut request, ICMP_CHECKSUM);
        let packet = ipv6_packet(REMOTE_V6, OUR_V6, IpProtocol::Icmpv6, &request);

        let mut caps = ChecksumCapabilities::default();
        caps.icmpv6 = ChecksumOffload::BOTH;
        let (mut stack, rx, tx) = test_stack_with_checksum(Medium::Ip, caps);
        inject(&mut stack, &rx, packet.clone());
        assert_eq!(tx.borrow().len(), 1);

        let (mut stack, rx, tx) = test_stack(Medium::Ip);
        inject(&mut stack, &rx, packet);
        assert!(tx.borrow().is_empty());
    }

    /// Same for the UDP checksum: the datagram reaches the socket regardless.
    #[test]
    fn test_checksum_offload_rx_udp() {
        let mut datagram = udp_datagram(REMOTE_V4.into(), 5000, OUR_V4.into(), 5000, b"hello");
        corrupt_checksum(&mut datagram, UDP_CHECKSUM);
        let packet = ipv4_packet(REMOTE_V4, OUR_V4, IpProtocol::Udp, &datagram);

        let mut caps = ChecksumCapabilities::default();
        caps.udp = ChecksumOffload::BOTH;
        let (mut stack, rx, _tx) = test_stack_with_checksum(Medium::Ip, caps);
        let handle = stack.add_udp_socket().unwrap();
        stack
            .udp_socket(handle)
            .bind(5000, ListenSocketAddr::UNSPECIFIED)
            .unwrap();
        inject(&mut stack, &rx, packet.clone());
        assert_eq!(&stack.udp_socket(handle).recv().unwrap().buf[..], b"hello");

        let (mut stack, rx, _tx) = test_stack(Medium::Ip);
        let handle = stack.add_udp_socket().unwrap();
        stack
            .udp_socket(handle)
            .bind(5000, ListenSocketAddr::UNSPECIFIED)
            .unwrap();
        inject(&mut stack, &rx, packet);
        assert!(!stack.udp_socket(handle).can_recv());
    }

    /// Same for the TCP checksum: a segment to no socket is answered with an RST
    /// regardless, where the stack would otherwise have dropped it.
    #[test]
    fn test_checksum_offload_rx_tcp() {
        let mut segment = {
            let repr = TcpRepr {
                src_port: 1234,
                dst_port: 80,
                control: TcpControl::Syn,
                seq_number: TcpSeqNumber(0),
                ack_number: None,
                window_len: 1000,
                window_scale: None,
                max_seg_size: None,
                sack_permitted: false,
                sack_ranges: [None; 3],
                payload: &[],
                payload2: &[],
            };
            let mut bytes = vec![0; repr.buffer_len()];
            let mut packet = TcpPacket::new_unchecked(&mut bytes[..]);
            repr.emit(
                &mut packet,
                &REMOTE_V4.into(),
                &OUR_V4.into(),
                &ChecksumCapabilities::default(),
            );
            bytes
        };
        corrupt_checksum(&mut segment, TCP_CHECKSUM);
        let packet = ipv4_packet(REMOTE_V4, OUR_V4, IpProtocol::Tcp, &segment);

        let mut caps = ChecksumCapabilities::default();
        caps.tcp = ChecksumOffload::BOTH;
        let (mut stack, rx, tx) = test_stack_with_checksum(Medium::Ip, caps);
        inject(&mut stack, &rx, packet.clone());
        assert_eq!(tx.borrow().len(), 1);

        let (mut stack, rx, tx) = test_stack(Medium::Ip);
        inject(&mut stack, &rx, packet);
        assert!(tx.borrow().is_empty());
    }

    /// A device that computes the IPv4 header checksum itself gets the field
    /// zeroed, not filled in.
    #[test]
    fn test_checksum_offload_tx_ipv4() {
        let mut caps = ChecksumCapabilities::default();
        caps.ipv4 = ChecksumOffload::BOTH;
        let (mut stack, _rx, tx) = test_stack_with_checksum(Medium::Ip, caps);
        let handle = stack.add_udp_socket().unwrap();
        stack.udp_socket(handle).bind(5000, (REMOTE_V4, 5000)).unwrap();
        stack
            .udp_socket(handle)
            .send_slice(b"hello", (REMOTE_V4, 5000))
            .unwrap();

        let tx = tx.borrow();
        assert_eq!(checksum_at(&tx[0], IPV4_CHECKSUM), 0);
        // The UDP checksum is not offloaded, so it is still computed.
        assert!(
            UdpPacket::new_checked(&mut tx[0][IPV4_HEADER_LEN..].to_vec()[..])
                .unwrap()
                .verify_checksum(&REMOTE_V4.into(), &OUR_V4.into())
        );
    }

    /// Same for the UDP checksum.
    #[test]
    fn test_checksum_offload_tx_udp() {
        let mut caps = ChecksumCapabilities::default();
        caps.udp = ChecksumOffload::BOTH;
        let (mut stack, _rx, tx) = test_stack_with_checksum(Medium::Ip, caps);
        let handle = stack.add_udp_socket().unwrap();
        stack.udp_socket(handle).bind(5000, (REMOTE_V4, 5000)).unwrap();
        stack
            .udp_socket(handle)
            .send_slice(b"hello", (REMOTE_V4, 5000))
            .unwrap();

        let tx = tx.borrow();
        assert_eq!(checksum_at(&tx[0], IPV4_HEADER_LEN + UDP_CHECKSUM), 0);
        // The IPv4 header checksum is not offloaded, so it is still computed.
        assert!(
            Ipv4Packet::new_checked(&mut tx[0].clone()[..])
                .unwrap()
                .verify_checksum()
        );
    }

    /// Same for the TCP checksum, on the SYN a connect sends.
    #[test]
    fn test_checksum_offload_tx_tcp() {
        let mut caps = ChecksumCapabilities::default();
        caps.tcp = ChecksumOffload::BOTH;
        let (mut stack, _rx, tx) = test_stack_with_checksum(Medium::Ip, caps);
        let handle = stack
            .add_tcp_socket_with_bufs(vec![0; 4096].leak(), vec![0; 4096].leak())
            .unwrap();
        stack.tcp_socket(handle).connect((REMOTE_V4, 80), 0).unwrap();
        stack.poll(Instant::ZERO);

        let tx = tx.borrow();
        assert_eq!(tx.len(), 1);
        assert_eq!(checksum_at(&tx[0], IPV4_HEADER_LEN + TCP_CHECKSUM), 0);
    }

    /// Same for the ICMPv4 checksum, on an echo reply (built in the request's own
    /// buffer) and on an ICMP error (built from scratch).
    #[test]
    fn test_checksum_offload_tx_icmpv4() {
        let mut caps = ChecksumCapabilities::default();
        caps.icmpv4 = ChecksumOffload::BOTH;
        let (mut stack, rx, tx) = test_stack_with_checksum(Medium::Ip, caps);

        let request = icmpv4_echo(Icmpv4Message::EchoRequest, 0x1234, 7, b"ping");
        inject(
            &mut stack,
            &rx,
            ipv4_packet(REMOTE_V4, OUR_V4, IpProtocol::Icmp, &request),
        );
        assert_eq!(checksum_at(&tx.borrow()[0], IPV4_HEADER_LEN + ICMP_CHECKSUM), 0);
        tx.borrow_mut().clear();

        // A protocol unreachable error, quoting a packet of an unknown protocol.
        inject(
            &mut stack,
            &rx,
            ipv4_packet(REMOTE_V4, OUR_V4, IpProtocol(0xfe), b"payload"),
        );
        assert_eq!(checksum_at(&tx.borrow()[0], IPV4_HEADER_LEN + ICMP_CHECKSUM), 0);
    }

    /// Same for the ICMPv6 checksum, on an echo reply and on a neighbor
    /// solicitation the stack sends on its own.
    #[test]
    fn test_checksum_offload_tx_icmpv6() {
        let mut caps = ChecksumCapabilities::default();
        caps.icmpv6 = ChecksumOffload::BOTH;
        let (mut stack, rx, tx) = test_stack_with_checksum(Medium::Ip, caps);
        let request = icmpv6_echo(Icmpv6Message::EchoRequest, 0x1234, 7, b"ping", REMOTE_V6, OUR_V6);
        inject(
            &mut stack,
            &rx,
            ipv6_packet(REMOTE_V6, OUR_V6, IpProtocol::Icmpv6, &request),
        );
        assert_eq!(checksum_at(&tx.borrow()[0], IPV6_HEADER_LEN + ICMP_CHECKSUM), 0);

        // The neighbor solicitation an Ethernet interface sends to resolve a peer.
        let (mut stack, _rx, tx) = test_stack_with_checksum(Medium::Ethernet, caps);
        let handle = stack.add_udp_socket().unwrap();
        stack.udp_socket(handle).bind(5000, (REMOTE_V6, 5000)).unwrap();
        stack
            .udp_socket(handle)
            .send_slice(b"hello", (REMOTE_V6, 5000))
            .unwrap();

        let tx = tx.borrow();
        assert_eq!(tx.len(), 1);
        assert_eq!(
            checksum_at(&tx[0], ETHERNET_HEADER_LEN + IPV6_HEADER_LEN + ICMP_CHECKSUM),
            0
        );
    }

    #[test]
    fn test_multicast_filter_sync() {
        const ALL_SYSTEMS: [u8; 6] = [0x01, 0x00, 0x5e, 0x00, 0x00, 0x01];
        const ALL_NODES: [u8; 6] = [0x33, 0x33, 0x00, 0x00, 0x00, 0x01];
        // Solicited-node group of the link-local address derived from OUR_HW.
        const SOL_LL: [u8; 6] = [0x33, 0x33, 0xff, 0x00, 0x00, 0x01];

        let driver = TestDevice::new(Medium::Ethernet);
        let filter = driver.mcast_filter.clone();
        let mut stack = Stack::new(crate::buffers::test_pool(), 0x1234_5678_dead_beef);
        let handle = driver.install(&mut stack, HardwareAddress::Ethernet(OUR_HW));

        // The lists the driver was given since the last call, each sorted, so the
        // order the interface builds them in doesn't matter.
        let sets = || {
            let mut lists = filter.borrow_mut().drain(..).collect::<Vec<_>>();
            for list in lists.iter_mut() {
                list.sort();
            }
            lists
        };
        let sorted = |addrs: &[[u8; 6]]| {
            let mut v = addrs.to_vec();
            v.sort();
            v
        };

        // Adding the interface sets the groups every host is in, plus the
        // solicited-node group of the derived link-local address.
        let base = [ALL_SYSTEMS, ALL_NODES, SOL_LL];
        assert_eq!(sets(), [sorted(&base)]);

        // OUR_V6's solicited-node group maps to the same Ethernet address as the
        // link-local one (their low 24 bits match), so assigning it changes
        // nothing. The driver still gets the (same) list: the interface doesn't
        // keep the last one to compare against.
        stack
            .iface(handle)
            .set_ip_addrs([IpCidr::new(OUR_V4.into(), 24), IpCidr::new(OUR_V6.into(), 64)])
            .unwrap();
        assert_eq!(sets(), [sorted(&base)]);

        // An address with different low bits brings its own filter entry, and
        // takes it along when it goes.
        let other = Ipv6Addr::new(0xfdaa, 0, 0, 0, 0, 0, 0, 0x1234);
        let sol_other = [0x33, 0x33, 0xff, 0x00, 0x12, 0x34];
        stack.iface(handle).add_ip_addr(IpCidr::new(other.into(), 64)).unwrap();
        assert_eq!(sets(), [sorted(&[ALL_SYSTEMS, ALL_NODES, SOL_LL, sol_other])]);
        stack.iface(handle).remove_ip_addr(other);
        assert_eq!(sets(), [sorted(&base)]);

        // Joined groups are reported as they come and go.
        let group_v4 = Ipv4Addr::new(224, 0, 1, 60);
        let mac_v4 = [0x01, 0x00, 0x5e, 0x00, 0x01, 0x3c];
        stack.iface(handle).join_multicast_group(group_v4).unwrap();
        assert_eq!(sets(), [sorted(&[ALL_SYSTEMS, ALL_NODES, SOL_LL, mac_v4])]);

        // Two IPv6 groups with the same low 32 bits share one filter entry: it
        // appears with the first join and goes with the last leave.
        let group_a = Ipv6Addr::new(0xff05, 0, 0, 0, 0, 0, 0, 7);
        let group_b = Ipv6Addr::new(0xff0e, 0, 0, 0, 0, 0, 0, 7);
        let mac_ab = [0x33, 0x33, 0x00, 0x00, 0x00, 0x07];
        let with_ab = sorted(&[ALL_SYSTEMS, ALL_NODES, SOL_LL, mac_v4, mac_ab]);
        stack.iface(handle).join_multicast_group(group_a).unwrap();
        assert_eq!(sets(), [with_ab.clone()]);
        stack.iface(handle).join_multicast_group(group_b).unwrap();
        assert_eq!(sets(), [with_ab.clone()]);
        stack.iface(handle).leave_multicast_group(group_a).unwrap();
        assert_eq!(sets(), [with_ab]);
        stack.iface(handle).leave_multicast_group(group_b).unwrap();
        assert_eq!(sets(), [sorted(&[ALL_SYSTEMS, ALL_NODES, SOL_LL, mac_v4])]);
    }

    /// An Ethernet frame from `src_hw` to `dst_hw` carrying `packet`.
    fn eth_frame_from(
        src_hw: EthernetAddress,
        dst_hw: EthernetAddress,
        ethertype: EthernetProtocol,
        packet: &[u8],
    ) -> Vec<u8> {
        let mut frame = vec![0; ETHERNET_HEADER_LEN + packet.len()];
        {
            let mut eth = EthernetFrame::new_unchecked(&mut frame[..]);
            eth.set_dst_addr(dst_hw);
            eth.set_src_addr(src_hw);
            eth.set_ethertype(ethertype);
        }
        frame[ETHERNET_HEADER_LEN..].copy_from_slice(packet);
        frame
    }

    const OTHER_HW: EthernetAddress = EthernetAddress([0x02, 0, 0, 0, 0, 0x02]);

    /// An IPv4 packet whose version nibble says otherwise is dropped, even when
    /// the frame's ethertype says IPv4 and the packet would otherwise be answered.
    #[test]
    fn test_ipv4_bad_version_dropped() {
        let (mut stack, rx, tx) = test_stack(Medium::Ethernet);
        let request = icmpv4_echo(Icmpv4Message::EchoRequest, 0x1234, 7, b"hello");
        let mut packet = ipv4_packet(REMOTE_V4, OUR_V4, IpProtocol::Icmp, &request);

        // The same packet with the right version is answered, so the setup is sound.
        inject(
            &mut stack,
            &rx,
            eth_frame_from(OTHER_HW, OUR_HW, EthernetProtocol::Ipv4, &packet),
        );
        assert_eq!(tx.borrow().len(), 1);
        tx.borrow_mut().clear();

        Ipv4Packet::new_unchecked(&mut packet[..]).set_version(6);
        Ipv4Packet::new_unchecked(&mut packet[..]).fill_checksum();
        inject(
            &mut stack,
            &rx,
            eth_frame_from(OTHER_HW, OUR_HW, EthernetProtocol::Ipv4, &packet),
        );
        assert!(tx.borrow().is_empty());
    }

    /// Same for IPv6.
    #[test]
    fn test_ipv6_bad_version_dropped() {
        let (mut stack, rx, tx) = test_stack(Medium::Ethernet);
        let request = icmpv6_echo(Icmpv6Message::EchoRequest, 0x1234, 7, b"hello", REMOTE_V6, OUR_V6);
        let mut packet = ipv6_packet(REMOTE_V6, OUR_V6, IpProtocol::Icmpv6, &request);

        inject(
            &mut stack,
            &rx,
            eth_frame_from(OTHER_HW, OUR_HW, EthernetProtocol::Ipv6, &packet),
        );
        assert_eq!(tx.borrow().len(), 1);
        tx.borrow_mut().clear();

        Ipv6Packet::new_unchecked(&mut packet[..]).set_version(4);
        inject(
            &mut stack,
            &rx,
            eth_frame_from(OTHER_HW, OUR_HW, EthernetProtocol::Ipv6, &packet),
        );
        assert!(tx.borrow().is_empty());
    }

    /// An ICMPv6 error quotes as much of the offending packet as fits the IPv6
    /// minimum MTU, so the error itself is never fragmented.
    #[test]
    fn test_icmpv6_error_quote_truncated() {
        let (mut stack, rx, tx) = test_stack(Medium::Ip);

        // A port unreachable for a datagram bigger than the cap: the error is
        // exactly IPV6_MIN_MTU long.
        let datagram = udp_datagram(REMOTE_V6.into(), 67, OUR_V6.into(), 68, &[0x2a; 1192]);
        let packet = ipv6_packet(REMOTE_V6, OUR_V6, IpProtocol::Udp, &datagram);
        inject(&mut stack, &rx, packet.clone());
        {
            let tx = tx.borrow();
            assert_eq!(tx.len(), 1);
            assert_eq!(tx[0].len(), IPV6_MIN_MTU);
            let (msg_type, msg_code, _, quote) = parse_icmpv6_reply(&tx[0], OUR_V6, REMOTE_V6);
            assert_eq!(msg_type, Icmpv6Message::DstUnreachable);
            assert_eq!(msg_code, Icmpv6DstUnreachable::PortUnreachable.0);
            assert_eq!(quote.len(), IPV6_MIN_MTU - IPV6_HEADER_LEN - 8);
            assert_eq!(quote, packet[..quote.len()]);
        }
        tx.borrow_mut().clear();

        // Same cap for a parameter problem.
        let packet = ipv6_packet(REMOTE_V6, OUR_V6, IpProtocol(99), &[0xab; 1400]);
        inject(&mut stack, &rx, packet.clone());
        let tx = tx.borrow();
        assert_eq!(tx.len(), 1);
        assert_eq!(tx[0].len(), IPV6_MIN_MTU);
        let (msg_type, _, _, quote) = parse_icmpv6_reply(&tx[0], OUR_V6, REMOTE_V6);
        assert_eq!(msg_type, Icmpv6Message::ParamProblem);
        assert_eq!(quote, packet[..quote.len()]);
    }

    /// No ICMP error is ever sent about a packet addressed to the limited
    /// broadcast address (RFC 1122 §3.2.2), whatever provoked it.
    #[test]
    fn test_icmpv4_no_error_to_limited_broadcast() {
        for medium in [Medium::Ip, Medium::Ethernet] {
            let (mut stack, rx, tx) = test_stack(medium);
            let wrap = |packet: &[u8]| match medium {
                Medium::Ip => packet.to_vec(),
                Medium::Ethernet => {
                    eth_frame_from(OTHER_HW, EthernetAddress::BROADCAST, EthernetProtocol::Ipv4, packet)
                }
            };

            // Unknown protocol: no protocol unreachable.
            let packet = ipv4_packet(REMOTE_V4, Ipv4Addr::BROADCAST, IpProtocol(12), b"");
            inject(&mut stack, &rx, wrap(&packet));
            assert!(tx.borrow().is_empty(), "{medium:?}");

            // UDP to a port nobody listens on: no port unreachable.
            let datagram = udp_datagram(REMOTE_V4.into(), 67, Ipv4Addr::BROADCAST.into(), 68, b"hello");
            let packet = ipv4_packet(REMOTE_V4, Ipv4Addr::BROADCAST, IpProtocol::Udp, &datagram);
            inject(&mut stack, &rx, wrap(&packet));
            assert!(tx.borrow().is_empty(), "{medium:?}");

            // The same datagram to our unicast address, in a frame to our
            // link-layer address, is answered, so the suppression above is
            // what kept the wire quiet.
            let datagram = udp_datagram(REMOTE_V4.into(), 67, OUR_V4.into(), 68, b"hello");
            let packet = ipv4_packet(REMOTE_V4, OUR_V4, IpProtocol::Udp, &datagram);
            let frame = match medium {
                Medium::Ethernet => eth_frame_from(OTHER_HW, OUR_HW, EthernetProtocol::Ipv4, &packet),
                _ => packet,
            };
            inject(&mut stack, &rx, frame);
            if medium == Medium::Ip {
                assert_eq!(tx.borrow().len(), 1, "{medium:?}");
            } else {
                // On Ethernet the reply parks on the ARP resolution of the sender;
                // the ARP request is what goes out.
                assert_eq!(tx.borrow().len(), 1, "{medium:?}");
                assert_eq!(ethertype_of(&tx.borrow()[0]), EthernetProtocol::Arp);
            }
        }
    }

    /// No ICMP error answers a packet that came in a link-layer broadcast or
    /// multicast frame, even one unicast at the IP layer (RFC 1122 §3.2.2, RFC
    /// 4443 §2.4 e.4 and e.5). The exception of RFC 4443 e.3 still applies: an
    /// unrecognized option whose type asks for an error even about multicast
    /// gets one.
    #[test]
    fn test_icmp_no_error_to_link_layer_broadcast_multicast() {
        const ETH_MULTICAST_V4: EthernetAddress = EthernetAddress([0x01, 0x00, 0x5e, 0x00, 0x00, 0x01]);
        const ETH_MULTICAST_V6: EthernetAddress = EthernetAddress([0x33, 0x33, 0x00, 0x00, 0x00, 0x01]);
        let (mut stack, rx, tx) = test_stack(Medium::Ethernet);
        let take_one = || {
            let mut tx = tx.borrow_mut();
            assert_eq!(tx.len(), 1);
            tx.pop().unwrap()
        };
        // Resolve the sender, so that an error goes out at once rather than
        // waiting on an ARP or NDISC exchange.
        let iface = IfaceHandle::new(0);
        for addr in [IpAddr::from(REMOTE_V4), REMOTE_V6.into()] {
            stack
                .inner
                .neighbor_cache
                .fill((iface, addr), HardwareAddress::Ethernet(OTHER_HW), Instant::ZERO);
        }

        // IPv4: UDP to a closed port, and an unknown protocol.
        let datagram = udp_datagram(REMOTE_V4.into(), 4000, OUR_V4.into(), 9, b"hello");
        let udp = ipv4_packet(REMOTE_V4, OUR_V4, IpProtocol::Udp, &datagram);
        let unknown = ipv4_packet(REMOTE_V4, OUR_V4, IpProtocol(99), b"hello");
        for packet in [&udp, &unknown] {
            for dst_hw in [EthernetAddress::BROADCAST, ETH_MULTICAST_V4] {
                inject(
                    &mut stack,
                    &rx,
                    eth_frame_from(OTHER_HW, dst_hw, EthernetProtocol::Ipv4, packet),
                );
                assert!(tx.borrow().is_empty(), "{dst_hw}");
            }
            // Unicast to us, it is answered.
            inject(
                &mut stack,
                &rx,
                eth_frame_from(OTHER_HW, OUR_HW, EthernetProtocol::Ipv4, packet),
            );
            let frame = take_one();
            let (msg_type, _, _) = parse_icmpv4_reply(&frame[ETHERNET_HEADER_LEN..], OUR_V4, REMOTE_V4);
            assert_eq!(msg_type, Icmpv4Message::DstUnreachable);
        }

        // IPv6: UDP to a closed port, an unknown next header, and an
        // unrecognized hop-by-hop option that asks for an error only if the
        // destination was not multicast (high bits 11).
        let datagram = udp_datagram(REMOTE_V6.into(), 4000, OUR_V6.into(), 9, b"hello");
        let udp = ipv6_packet(REMOTE_V6, OUR_V6, IpProtocol::Udp, &datagram);
        let unknown = ipv6_packet(REMOTE_V6, OUR_V6, IpProtocol(99), b"hello");
        let hbh = ipv6_packet(
            REMOTE_V6,
            OUR_V6,
            IpProtocol::HopByHop,
            &hbh_payload(IpProtocol::Udp, &[0xc1, 0x04, 0x00, 0x00, 0x00, 0x00], b""),
        );
        for packet in [&udp, &unknown, &hbh] {
            for dst_hw in [EthernetAddress::BROADCAST, ETH_MULTICAST_V6] {
                inject(
                    &mut stack,
                    &rx,
                    eth_frame_from(OTHER_HW, dst_hw, EthernetProtocol::Ipv6, packet),
                );
                assert!(tx.borrow().is_empty(), "{dst_hw}");
            }
            inject(
                &mut stack,
                &rx,
                eth_frame_from(OTHER_HW, OUR_HW, EthernetProtocol::Ipv6, packet),
            );
            let frame = take_one();
            parse_icmpv6_reply(&frame[ETHERNET_HEADER_LEN..], OUR_V6, REMOTE_V6);
        }

        // High bits 10: the error is sent whatever the destination.
        let hbh = ipv6_packet(
            REMOTE_V6,
            OUR_V6,
            IpProtocol::HopByHop,
            &hbh_payload(IpProtocol::Udp, &[0x81, 0x04, 0x00, 0x00, 0x00, 0x00], b""),
        );
        for dst_hw in [EthernetAddress::BROADCAST, ETH_MULTICAST_V6] {
            inject(
                &mut stack,
                &rx,
                eth_frame_from(OTHER_HW, dst_hw, EthernetProtocol::Ipv6, &hbh),
            );
            let frame = take_one();
            let (msg_type, msg_code, _, _) = parse_icmpv6_reply(&frame[ETHERNET_HEADER_LEN..], OUR_V6, REMOTE_V6);
            assert_eq!(msg_type, Icmpv6Message::ParamProblem);
            assert_eq!(msg_code, Icmpv6ParamProblem::UnrecognizedOption.0);
        }
    }

    /// Subnet broadcast detection follows the interface's own prefixes.
    #[test]
    fn test_is_broadcast_v4() {
        let (mut stack, _rx, _tx) = test_stack(Medium::Ip);
        let handle = IfaceHandle::new(0);
        let a = |a: u8, b: u8, c: u8, d: u8| Ipv4Addr::new(a, b, c, d);

        stack
            .iface(handle)
            .set_ip_addrs([IpCidr::new(a(192, 168, 1, 23).into(), 24)])
            .unwrap();
        let iface = stack.ifaces.get(0);
        assert!(iface.is_broadcast_v4(a(255, 255, 255, 255)));
        assert!(!iface.is_broadcast_v4(a(255, 255, 255, 254)));
        assert!(iface.is_broadcast_v4(a(192, 168, 1, 255)));
        assert!(!iface.is_broadcast_v4(a(192, 168, 1, 254)));

        stack
            .iface(handle)
            .set_ip_addrs([IpCidr::new(a(192, 168, 23, 24).into(), 16)])
            .unwrap();
        let iface = stack.ifaces.get(0);
        assert!(iface.is_broadcast_v4(a(255, 255, 255, 255)));
        assert!(!iface.is_broadcast_v4(a(255, 255, 255, 254)));
        assert!(!iface.is_broadcast_v4(a(192, 168, 23, 255)));
        assert!(!iface.is_broadcast_v4(a(192, 168, 23, 254)));
        assert!(iface.is_broadcast_v4(a(192, 168, 255, 255)));
        assert!(!iface.is_broadcast_v4(a(192, 168, 255, 254)));

        stack
            .iface(handle)
            .set_ip_addrs([IpCidr::new(a(192, 168, 23, 24).into(), 8)])
            .unwrap();
        let iface = stack.ifaces.get(0);
        assert!(iface.is_broadcast_v4(a(255, 255, 255, 255)));
        assert!(!iface.is_broadcast_v4(a(255, 255, 255, 254)));
        assert!(!iface.is_broadcast_v4(a(192, 23, 1, 255)));
        assert!(!iface.is_broadcast_v4(a(192, 23, 1, 254)));
        assert!(iface.is_broadcast_v4(a(192, 255, 255, 255)));
        assert!(!iface.is_broadcast_v4(a(192, 255, 255, 254)));
    }

    /// An echo request to the broadcast address is answered from our unicast
    /// address, to the sender.
    #[test]
    fn test_icmpv4_echo_reply_to_broadcast() {
        for (medium, dst_addr) in [
            (Medium::Ip, Ipv4Addr::BROADCAST),
            (Medium::Ip, Ipv4Addr::new(192, 168, 1, 255)),
            (Medium::Ethernet, Ipv4Addr::BROADCAST),
        ] {
            let (mut stack, rx, tx) = test_stack(medium);
            let request = icmpv4_echo(Icmpv4Message::EchoRequest, 0x1234, 0xabcd, &[0xaa, 0x00, 0x00, 0xff]);
            let packet = ipv4_packet(REMOTE_V4, dst_addr, IpProtocol::Icmp, &request);
            match medium {
                Medium::Ip => inject(&mut stack, &rx, packet),
                Medium::Ethernet => {
                    // Resolve the sender first, so the reply doesn't park on ARP.
                    inject(&mut stack, &rx, arp_request_from(OTHER_HW, REMOTE_V4));
                    tx.borrow_mut().clear();
                    inject(
                        &mut stack,
                        &rx,
                        eth_frame_from(OTHER_HW, EthernetAddress::BROADCAST, EthernetProtocol::Ipv4, &packet),
                    );
                }
            }

            let tx = tx.borrow();
            assert_eq!(tx.len(), 1, "{medium:?} {dst_addr}");
            let frame = match medium {
                Medium::Ip => &tx[0][..],
                Medium::Ethernet => &tx[0][ETHERNET_HEADER_LEN..],
            };
            let (msg_type, msg_code, data) = parse_icmpv4_reply(frame, OUR_V4, REMOTE_V4);
            assert_eq!(msg_type, Icmpv4Message::EchoReply);
            assert_eq!(msg_code, 0);
            assert_eq!(data, [0xaa, 0x00, 0x00, 0xff]);
            assert_eq!(
                frame[IPV4_HEADER_LEN..],
                icmpv4_echo(Icmpv4Message::EchoReply, 0x1234, 0xabcd, &[0xaa, 0x00, 0x00, 0xff])[..]
            );
        }
    }

    /// An ARP request for our address is answered with a reply naming both
    /// sides, and the requester's mapping is cached.
    #[test]
    fn test_arp_request_reply_fields() {
        let (mut stack, rx, tx) = test_stack(Medium::Ethernet);
        inject(&mut stack, &rx, arp_request_from(OTHER_HW, REMOTE_V4));
        {
            let tx = tx.borrow();
            assert_eq!(tx.len(), 1);
            let mut frame = tx[0].clone();
            let eth = EthernetFrame::new_checked(&mut frame[..]).unwrap();
            assert_eq!(eth.dst_addr(), OTHER_HW);
            assert_eq!(eth.src_addr(), OUR_HW);
            assert_eq!(eth.ethertype(), EthernetProtocol::Arp);
            let arp = ArpPacket::new_checked(&mut frame[ETHERNET_HEADER_LEN..]).unwrap();
            assert_eq!(arp.hardware_type(), ArpHardware::Ethernet);
            assert_eq!(arp.protocol_type(), EthernetProtocol::Ipv4);
            assert_eq!(arp.hardware_len(), 6);
            assert_eq!(arp.protocol_len(), 4);
            assert_eq!(arp.operation(), ArpOperation::Reply);
            assert_eq!(arp.source_hardware_addr(), OUR_HW.as_bytes());
            assert_eq!(arp.source_protocol_addr(), &OUR_V4.octets()[..]);
            assert_eq!(arp.target_hardware_addr(), OTHER_HW.as_bytes());
            assert_eq!(arp.target_protocol_addr(), &REMOTE_V4.octets()[..]);
        }
        tx.borrow_mut().clear();

        // The requester is cached: a datagram to it goes straight out.
        let udp = stack.add_udp_socket().unwrap();
        stack.udp_socket(udp).bind(5555, ListenSocketAddr::UNSPECIFIED).unwrap();
        stack.udp_socket(udp).send_slice(b"hi", (REMOTE_V4, 1000)).unwrap();
        let tx = tx.borrow();
        assert_eq!(tx.len(), 1);
        assert_eq!(ethertype_of(&tx[0]), EthernetProtocol::Ipv4);
        let mut frame = tx[0].clone();
        assert_eq!(EthernetFrame::new_unchecked(&mut frame[..]).dst_addr(), OTHER_HW);
    }

    /// An ARP request for an address that isn't ours is neither answered nor
    /// used to create a cache entry for an unknown sender.
    #[test]
    fn test_arp_request_for_other_address_ignored() {
        let (mut stack, rx, tx) = test_stack(Medium::Ethernet);
        let mut request = arp_request_from(OTHER_HW, REMOTE_V4);
        ArpPacket::new_unchecked(&mut request[ETHERNET_HEADER_LEN..])
            .set_target_protocol_addr(&Ipv4Addr::new(192, 168, 1, 3).octets());
        inject(&mut stack, &rx, request);
        assert!(tx.borrow().is_empty());

        // Not cached: a datagram to the requester has to resolve it first.
        let udp = stack.add_udp_socket().unwrap();
        stack.udp_socket(udp).bind(5555, ListenSocketAddr::UNSPECIFIED).unwrap();
        stack.udp_socket(udp).send_slice(b"hi", (REMOTE_V4, 1000)).unwrap();
        let tx = tx.borrow();
        assert_eq!(tx.len(), 1);
        assert_eq!(ethertype_of(&tx[0]), EthernetProtocol::Arp);
        let mut frame = tx[0].clone();
        assert_eq!(
            ArpPacket::new_unchecked(&mut frame[ETHERNET_HEADER_LEN..]).operation(),
            ArpOperation::Request
        );
    }

    #[test]
    fn test_arp_announcement_replaces_cached_hardware_address() {
        for operation in [ArpOperation::Request, ArpOperation::Reply] {
            let (mut stack, rx, tx) = test_stack(Medium::Ethernet);
            inject(&mut stack, &rx, arp_request_from(OTHER_HW, REMOTE_V4));
            tx.borrow_mut().clear();

            let new_hw = EthernetAddress([0x02, 0, 0, 0, 0, 0x03]);
            let mut announcement = arp_request_from(new_hw, REMOTE_V4);
            let mut arp = ArpPacket::new_unchecked(&mut announcement[ETHERNET_HEADER_LEN..]);
            arp.set_operation(operation);
            arp.set_target_protocol_addr(&REMOTE_V4.octets());
            inject(&mut stack, &rx, announcement);
            // The sender's announcement is not a request for our address.
            assert!(tx.borrow().is_empty());

            let udp = stack.add_udp_socket().unwrap();
            stack.udp_socket(udp).bind(5555, ListenSocketAddr::UNSPECIFIED).unwrap();
            stack
                .udp_socket(udp)
                .send_slice(b"after move", (REMOTE_V4, 1000))
                .unwrap();
            let tx = tx.borrow();
            assert_eq!(tx.len(), 1);
            let mut frame = tx[0].clone();
            let eth = EthernetFrame::new_checked(&mut frame[..]).unwrap();
            assert_eq!(eth.ethertype(), EthernetProtocol::Ipv4);
            assert_eq!(eth.dst_addr(), new_hw);
        }
    }

    #[test]
    fn test_arp_other_target_resolves_pending_sender() {
        let (mut stack, rx, tx) = test_stack(Medium::Ethernet);
        let udp = stack.add_udp_socket().unwrap();
        stack.udp_socket(udp).bind(5555, ListenSocketAddr::UNSPECIFIED).unwrap();
        stack.udp_socket(udp).send_slice(b"parked", (REMOTE_V4, 1000)).unwrap();
        assert_eq!(ethertype_of(&tx.borrow()[0]), EthernetProtocol::Arp);
        tx.borrow_mut().clear();

        let mut request = arp_request_from(OTHER_HW, REMOTE_V4);
        ArpPacket::new_unchecked(&mut request[ETHERNET_HEADER_LEN..])
            .set_target_protocol_addr(&Ipv4Addr::new(192, 168, 1, 3).octets());
        inject(&mut stack, &rx, request);

        // The existing incomplete mapping is resolved without answering a
        // request for someone else. Its queued datagram is released exactly once.
        let tx = tx.borrow();
        assert_eq!(tx.len(), 1);
        let mut frame = tx[0].clone();
        let eth = EthernetFrame::new_checked(&mut frame[..]).unwrap();
        assert_eq!(eth.ethertype(), EthernetProtocol::Ipv4);
        assert_eq!(eth.dst_addr(), OTHER_HW);
        let udp = UdpPacket::new_checked(&mut frame[ETHERNET_HEADER_LEN + IPV4_HEADER_LEN..]).unwrap();
        assert_eq!(udp.payload(), b"parked");
    }

    /// IPv4 source selection: the address on the destination's subnet, else the
    /// first address, else nothing.
    #[test]
    fn test_get_source_address_ipv4() {
        let (mut stack, _rx, _tx) = test_stack(Medium::Ip);
        let handle = IfaceHandle::new(0);
        let a = |a: u8, b: u8, c: u8, d: u8| Ipv4Addr::new(a, b, c, d);
        stack
            .iface(handle)
            .set_ip_addrs([
                IpCidr::new(a(172, 18, 1, 2).into(), 24),
                IpCidr::new(a(172, 24, 24, 14).into(), 24),
            ])
            .unwrap();
        let iface = stack.ifaces.get(0);
        assert_eq!(
            iface.get_source_address_ipv4(&a(172, 18, 1, 254)),
            Some(a(172, 18, 1, 2))
        );
        assert_eq!(
            iface.get_source_address_ipv4(&a(172, 24, 24, 12)),
            Some(a(172, 24, 24, 14))
        );
        assert_eq!(
            iface.get_source_address_ipv4(&a(172, 24, 23, 254)),
            Some(a(172, 18, 1, 2))
        );

        // The same decision through a connected bind.
        let udp = stack.add_udp_socket().unwrap();
        stack.udp_socket(udp).bind(0, (a(172, 24, 24, 12), 53)).unwrap();
        assert_eq!(stack.udp_socket(udp).local_addr().addr, Some(a(172, 24, 24, 14).into()));

        // No addresses at all: nothing to pick.
        stack.iface(handle).set_ip_addrs(Vec::<IpCidr>::new()).unwrap();
        let iface = stack.ifaces.get(0);
        for dst in [a(172, 18, 1, 254), a(172, 24, 24, 12), a(172, 24, 23, 254)] {
            assert_eq!(iface.get_source_address_ipv4(&dst), None);
        }
    }

    /// IPv6 source selection (RFC 6724): scope first, then the longest prefix,
    /// then the first address; the loopback address for itself and for an
    /// interface with no addresses.
    #[test]
    fn test_get_source_address_ipv6() {
        let (mut stack, _rx, _tx) = test_stack(Medium::Ip);
        let handle = IfaceHandle::new(0);
        let ll = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1);
        let ula_0 = Ipv6Addr::new(0xfd00, 0, 0, 0x201, 1, 1, 1, 2);
        let ula_1 = Ipv6Addr::new(0xfd01, 0, 0, 0x201, 1, 1, 1, 2);
        let gua = Ipv6Addr::new(0x2001, 0xdb8, 3, 0, 0, 0, 0, 1);
        stack
            .iface(handle)
            .set_ip_addrs([
                IpCidr::new(ll.into(), 64),
                IpCidr::new(ula_0.into(), 64),
                IpCidr::new(ula_1.into(), 64),
                IpCidr::new(gua.into(), 64),
            ])
            .unwrap();
        let iface = stack.ifaces.get(0);
        let pick = |dst: Ipv6Addr| iface.get_source_address_ipv6(&dst);
        assert_eq!(pick(Ipv6Addr::LOCALHOST), Ipv6Addr::LOCALHOST);
        assert_eq!(pick(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0x42)), ll);
        assert_eq!(pick(Ipv6Addr::new(0xfd00, 0, 0, 0x201, 1, 1, 1, 1)), ula_0);
        assert_eq!(pick(Ipv6Addr::new(0xfd01, 0, 0, 0x201, 1, 1, 1, 1)), ula_1);
        assert_eq!(pick(Ipv6Addr::new(0xfd02, 0, 0, 0x201, 1, 1, 1, 1)), ula_0);
        assert_eq!(pick(Ipv6Addr::new(0xfd01, 0, 0, 0x201, 1, 1, 1, 3)), ula_1);
        assert_eq!(pick(IPV6_LINK_LOCAL_ALL_NODES), ll);
        assert_eq!(pick(Ipv6Addr::new(0x2001, 0xdb8, 3, 0, 0, 0, 0, 2)), gua);
        assert_eq!(pick(Ipv6Addr::new(0x2001, 0xdb9, 3, 0, 0, 0, 0, 2)), gua);

        // Only a link-local address: it serves every destination.
        stack.iface(handle).set_ip_addrs([IpCidr::new(ll.into(), 64)]).unwrap();
        let iface = stack.ifaces.get(0);
        let pick = |dst: Ipv6Addr| iface.get_source_address_ipv6(&dst);
        assert_eq!(pick(Ipv6Addr::LOCALHOST), Ipv6Addr::LOCALHOST);
        for dst in [
            Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0x42),
            Ipv6Addr::new(0xfd00, 0, 0, 0x201, 1, 1, 1, 1),
            Ipv6Addr::new(0xfd01, 0, 0, 0x201, 1, 1, 1, 1),
            Ipv6Addr::new(0xfd02, 0, 0, 0x201, 1, 1, 1, 1),
            IPV6_LINK_LOCAL_ALL_NODES,
            Ipv6Addr::new(0x2001, 0xdb8, 3, 0, 0, 0, 0, 2),
            Ipv6Addr::new(0x2001, 0xdb9, 3, 0, 0, 0, 0, 2),
        ] {
            assert_eq!(pick(dst), ll, "{dst}");
        }

        // No addresses: the loopback address is the only candidate.
        stack.iface(handle).set_ip_addrs(Vec::<IpCidr>::new()).unwrap();
        let iface = stack.ifaces.get(0);
        let pick = |dst: Ipv6Addr| iface.get_source_address_ipv6(&dst);
        for dst in [
            Ipv6Addr::LOCALHOST,
            Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0x42),
            Ipv6Addr::new(0xfd00, 0, 0, 0x201, 1, 1, 1, 1),
            IPV6_LINK_LOCAL_ALL_NODES,
            Ipv6Addr::new(0x2001, 0xdb8, 3, 0, 0, 0, 0, 2),
        ] {
            assert_eq!(pick(dst), Ipv6Addr::LOCALHOST, "{dst}");
        }
    }

    /// An IPv6 packet with a multicast source is dropped without a word.
    #[test]
    fn test_ipv6_multicast_source_dropped() {
        let (mut stack, rx, tx) = test_stack(Medium::Ip);
        let src = Ipv6Addr::new(0xff00, 0, 0, 0, 0, 0, 0, 1);
        // An unknown next header would otherwise draw a parameter problem.
        let packet = ipv6_packet(src, OUR_V6, IpProtocol(12), b"");
        inject(&mut stack, &rx, packet);
        assert!(tx.borrow().is_empty());
        // And an echo request would draw a reply.
        let request = icmpv6_echo(Icmpv6Message::EchoRequest, 1, 1, b"hi", src, OUR_V6);
        inject(&mut stack, &rx, ipv6_packet(src, OUR_V6, IpProtocol::Icmpv6, &request));
        assert!(tx.borrow().is_empty());
    }

    /// A neighbor advertisement from `src_addr` to `dst_addr` about `target`,
    /// with the given flags and, if `lladdr` is set, a target link-layer option.
    fn neighbor_advert(
        src_addr: Ipv6Addr,
        dst_addr: Ipv6Addr,
        target: Ipv6Addr,
        flags: NdiscNeighborFlags,
        lladdr: Option<EthernetAddress>,
    ) -> Vec<u8> {
        let mut icmp = vec![0; 24 + if lladdr.is_some() { 8 } else { 0 }];
        {
            let mut na = Icmpv6Packet::new_unchecked(&mut icmp[..]);
            na.set_msg_type(Icmpv6Message::NeighborAdvert);
            na.set_msg_code(0);
            na.clear_reserved();
            na.set_neighbor_flags(flags);
            na.set_target_addr(target);
            if let Some(lladdr) = lladdr {
                let mut opt = NdiscOption::new_unchecked(na.payload_mut());
                opt.set_option_type(NdiscOptionType::TargetLinkLayerAddr);
                opt.set_data_len(1);
                opt.set_link_layer_addr(RawHardwareAddress::from(lladdr));
            }
            na.fill_checksum(&src_addr, &dst_addr);
        }
        let mut ip = ipv6_packet(src_addr, dst_addr, IpProtocol::Icmpv6, &icmp);
        Ipv6Packet::new_unchecked(&mut ip[..]).set_hop_limit(255);
        eth_frame_from(OTHER_HW, OUR_HW, EthernetProtocol::Ipv6, &ip)
    }

    /// The first frame transmitted for a datagram to `dst`: an IPv6 packet to
    /// `Some(mac)` if the neighbor was known, or `None` for a neighbor solicitation.
    fn send_udp_v6_and_classify(stack: &mut Stack<'static>, tx: &Sent, dst: Ipv6Addr) -> Option<EthernetAddress> {
        let udp = stack.add_udp_socket().unwrap();
        stack.udp_socket(udp).bind(5555, ListenSocketAddr::UNSPECIFIED).unwrap();
        stack.udp_socket(udp).send_slice(b"hi", (dst, 1000)).unwrap();
        stack.remove_udp_socket(udp);
        let tx = tx.borrow();
        assert_eq!(tx.len(), 1);
        let mut frame = tx[0].clone();
        let eth = EthernetFrame::new_checked(&mut frame[..]).unwrap();
        assert_eq!(eth.ethertype(), EthernetProtocol::Ipv6);
        let dst_hw = eth.dst_addr();
        let mut bytes = frame[ETHERNET_HEADER_LEN..].to_vec();
        let ip = Ipv6Packet::new_checked(&mut bytes[..]).unwrap();
        if ip.next_header() == IpProtocol::Udp {
            return Some(dst_hw);
        }
        assert_eq!(ip.next_header(), IpProtocol::Icmpv6);
        let icmp = Icmpv6Packet::new_checked(&mut bytes[IPV6_HEADER_LEN..]).unwrap();
        assert_eq!(icmp.msg_type(), Icmpv6Message::NeighborSolicit);
        None
    }

    /// The hardware address the cache holds for `addr`, if the entry is reachable.
    fn cached_lladdr(stack: &Stack<'static>, addr: Ipv6Addr) -> Option<EthernetAddress> {
        match stack.neighbor_cache().get(IfaceHandle::new(0), addr.into())?.state {
            NeighborState::Reachable {
                hardware_addr: HardwareAddress::Ethernet(hw),
                ..
            } => Some(hw),
            _ => None,
        }
    }

    const NA_TARGET: Ipv6Addr = Ipv6Addr::new(0xfdaa, 0, 0, 0, 0, 0, 0, 0x22);
    const NA_SRC: Ipv6Addr = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 2);
    const NA_LLADDR: EthernetAddress = EthernetAddress([0x00, 0x00, 0x00, 0x00, 0x00, 0x01]);
    const NA_LLADDR2: EthernetAddress = EthernetAddress([0x00, 0x00, 0x00, 0x00, 0x00, 0x02]);

    /// A stack that is resolving [`NA_TARGET`]: the solicitation went out and the
    /// entry is incomplete.
    fn resolving_stack() -> (Stack<'static>, Queue, Sent) {
        let (mut stack, rx, tx) = test_stack(Medium::Ethernet);
        assert_eq!(send_udp_v6_and_classify(&mut stack, &tx, NA_TARGET), None);
        tx.borrow_mut().clear();
        assert_eq!(
            stack
                .neighbor_cache()
                .get(IfaceHandle::new(0), NA_TARGET.into())
                .map(|n| n.state),
            Some(NeighborState::Incomplete)
        );
        (stack, rx, tx)
    }

    /// A stack that holds [`NA_TARGET`] as reachable at [`NA_LLADDR`].
    fn resolved_stack() -> (Stack<'static>, Queue, Sent) {
        let (mut stack, rx, tx) = resolving_stack();
        let flags = NdiscNeighborFlags::SOLICITED | NdiscNeighborFlags::OVERRIDE;
        inject(
            &mut stack,
            &rx,
            neighbor_advert(NA_SRC, OUR_V6, NA_TARGET, flags, Some(NA_LLADDR)),
        );
        // The parked datagram was flushed.
        assert_eq!(tx.borrow().len(), 1);
        tx.borrow_mut().clear();
        assert_eq!(cached_lladdr(&stack, NA_TARGET), Some(NA_LLADDR));
        (stack, rx, tx)
    }

    /// An advertisement for a target with no cache entry is discarded (RFC 4861
    /// §7.2.5): neither the target nor the source is cached afterwards.
    #[test]
    fn test_ndisc_advert_unknown_target_discarded() {
        let (mut stack, rx, tx) = test_stack(Medium::Ethernet);
        let flags = NdiscNeighborFlags::SOLICITED | NdiscNeighborFlags::OVERRIDE;
        inject(
            &mut stack,
            &rx,
            neighbor_advert(NA_SRC, OUR_V6, NA_TARGET, flags, Some(NA_LLADDR)),
        );
        assert!(tx.borrow().is_empty());
        assert!(stack.neighbor_cache().is_empty());

        assert_eq!(send_udp_v6_and_classify(&mut stack, &tx, NA_TARGET), None);
    }

    /// An advertisement resolves the *target*, not the address it was sent from:
    /// the parked datagram goes out to the advertised address and the source
    /// address stays unknown.
    #[test]
    fn test_ndisc_advert_fills_incomplete_target() {
        let (mut stack, rx, tx) = resolving_stack();
        // The Override flag is ignored in the INCOMPLETE state.
        inject(
            &mut stack,
            &rx,
            neighbor_advert(NA_SRC, OUR_V6, NA_TARGET, NdiscNeighborFlags::empty(), Some(NA_LLADDR)),
        );
        {
            let tx = tx.borrow();
            assert_eq!(tx.len(), 1);
            let mut frame = tx[0].clone();
            let eth = EthernetFrame::new_checked(&mut frame[..]).unwrap();
            assert_eq!(eth.dst_addr(), NA_LLADDR);
        }
        tx.borrow_mut().clear();
        assert_eq!(cached_lladdr(&stack, NA_TARGET), Some(NA_LLADDR));
        assert!(stack.neighbor_cache().get(IfaceHandle::new(0), NA_SRC.into()).is_none());

        assert_eq!(send_udp_v6_and_classify(&mut stack, &tx, NA_TARGET), Some(NA_LLADDR));
    }

    /// An advertisement without a target link-layer option is discarded while the
    /// entry is incomplete.
    #[test]
    fn test_ndisc_advert_incomplete_without_lladdr_discarded() {
        let (mut stack, rx, tx) = resolving_stack();
        let flags = NdiscNeighborFlags::SOLICITED | NdiscNeighborFlags::OVERRIDE;
        inject(&mut stack, &rx, neighbor_advert(NA_SRC, OUR_V6, NA_TARGET, flags, None));
        assert!(tx.borrow().is_empty());
        assert_eq!(
            stack
                .neighbor_cache()
                .get(IfaceHandle::new(0), NA_TARGET.into())
                .map(|n| n.state),
            Some(NeighborState::Incomplete)
        );
    }

    /// An advertisement whose link-layer address is not unicast is ignored.
    #[test]
    fn test_ndisc_advert_multicast_lladdr_ignored() {
        let (mut stack, rx, tx) = resolving_stack();
        let flags = NdiscNeighborFlags::SOLICITED | NdiscNeighborFlags::OVERRIDE;
        inject(
            &mut stack,
            &rx,
            neighbor_advert(NA_SRC, OUR_V6, NA_TARGET, flags, Some(EthernetAddress::BROADCAST)),
        );
        assert!(tx.borrow().is_empty());
        assert_eq!(
            stack
                .neighbor_cache()
                .get(IfaceHandle::new(0), NA_TARGET.into())
                .map(|n| n.state),
            Some(NeighborState::Incomplete)
        );
    }

    /// An advertisement for a multicast target, or a solicited one sent to a
    /// multicast address, fails validation (RFC 4861 §7.1.2).
    #[test]
    fn test_ndisc_advert_invalid_discarded() {
        let (mut stack, rx, tx) = resolving_stack();
        let all_nodes = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 1);
        let flags = NdiscNeighborFlags::SOLICITED | NdiscNeighborFlags::OVERRIDE;
        inject(
            &mut stack,
            &rx,
            neighbor_advert(NA_SRC, all_nodes, NA_TARGET, flags, Some(NA_LLADDR)),
        );
        inject(
            &mut stack,
            &rx,
            neighbor_advert(NA_SRC, OUR_V6, all_nodes, flags, Some(NA_LLADDR)),
        );
        assert!(tx.borrow().is_empty());
        assert_eq!(
            stack
                .neighbor_cache()
                .get(IfaceHandle::new(0), NA_TARGET.into())
                .map(|n| n.state),
            Some(NeighborState::Incomplete)
        );

        // An unsolicited advertisement to a multicast address is valid.
        inject(
            &mut stack,
            &rx,
            neighbor_advert(
                NA_SRC,
                all_nodes,
                NA_TARGET,
                NdiscNeighborFlags::OVERRIDE,
                Some(NA_LLADDR),
            ),
        );
        assert_eq!(cached_lladdr(&stack, NA_TARGET), Some(NA_LLADDR));
    }

    /// On a reachable entry, a different address is only taken with the Override
    /// flag set (RFC 4861 §7.2.5 I and II).
    #[test]
    fn test_ndisc_advert_override() {
        let (mut stack, rx, tx) = resolved_stack();
        inject(
            &mut stack,
            &rx,
            neighbor_advert(
                NA_SRC,
                OUR_V6,
                NA_TARGET,
                NdiscNeighborFlags::SOLICITED,
                Some(NA_LLADDR2),
            ),
        );
        assert_eq!(cached_lladdr(&stack, NA_TARGET), Some(NA_LLADDR));

        inject(
            &mut stack,
            &rx,
            neighbor_advert(
                NA_SRC,
                OUR_V6,
                NA_TARGET,
                NdiscNeighborFlags::OVERRIDE,
                Some(NA_LLADDR2),
            ),
        );
        assert_eq!(cached_lladdr(&stack, NA_TARGET), Some(NA_LLADDR2));
        assert!(tx.borrow().is_empty());

        assert_eq!(send_udp_v6_and_classify(&mut stack, &tx, NA_TARGET), Some(NA_LLADDR2));
    }

    /// On a reachable entry, a solicited advertisement confirming the cached
    /// address refreshes the entry, and one without a link-layer option does too.
    #[test]
    fn test_ndisc_advert_refreshes_reachable() {
        let (mut stack, rx, tx) = resolved_stack();
        let inject_at = |stack: &mut Stack<'static>, bytes: Vec<u8>, at: Instant| {
            rx.borrow_mut().push_back(bytes);
            stack.poll(at);
        };
        let expires_at = |stack: &Stack<'static>| match stack
            .neighbor_cache()
            .get(IfaceHandle::new(0), NA_TARGET.into())
            .unwrap()
            .state
        {
            NeighborState::Reachable { expires_at, .. } => expires_at,
            NeighborState::Incomplete => panic!("incomplete"),
            NeighborState::Stale { .. } => panic!("stale"),
        };
        let t0 = expires_at(&stack);

        // Unsolicited, same address: nothing changes.
        inject_at(
            &mut stack,
            neighbor_advert(NA_SRC, OUR_V6, NA_TARGET, NdiscNeighborFlags::empty(), Some(NA_LLADDR)),
            Instant::from_secs(10),
        );
        assert_eq!(expires_at(&stack), t0);

        // Solicited, same address: refreshed.
        inject_at(
            &mut stack,
            neighbor_advert(
                NA_SRC,
                OUR_V6,
                NA_TARGET,
                NdiscNeighborFlags::SOLICITED,
                Some(NA_LLADDR),
            ),
            Instant::from_secs(10),
        );
        let t1 = expires_at(&stack);
        assert!(t1 > t0);

        // Solicited, no option: refreshed, address kept.
        inject_at(
            &mut stack,
            neighbor_advert(NA_SRC, OUR_V6, NA_TARGET, NdiscNeighborFlags::SOLICITED, None),
            Instant::from_secs(20),
        );
        assert!(expires_at(&stack) > t1);
        assert_eq!(cached_lladdr(&stack, NA_TARGET), Some(NA_LLADDR));
        assert!(tx.borrow().is_empty());
    }

    /// The advertisement answering a solicitation: hop limit 255, our address as
    /// the target link-layer option, and the requester's own option cached.
    #[test]
    fn test_ndisc_solicit_reply_details() {
        let remote_ll = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0xff, 0xfe00, 0x2);
        let (mut stack, rx, tx) = test_stack(Medium::Ethernet);
        inject(
            &mut stack,
            &rx,
            neighbor_solicit(OTHER_HW, remote_ll, OUR_LINK_LOCAL.solicited_node(), OUR_LINK_LOCAL),
        );
        {
            let tx = tx.borrow();
            assert_eq!(tx.len(), 1);
            let mut frame = tx[0].clone();
            let eth = EthernetFrame::new_checked(&mut frame[..]).unwrap();
            assert_eq!(eth.dst_addr(), OTHER_HW);
            assert_eq!(eth.src_addr(), OUR_HW);
            let mut bytes = frame[ETHERNET_HEADER_LEN..].to_vec();
            let ip = Ipv6Packet::new_checked(&mut bytes[..]).unwrap();
            assert_eq!(ip.hop_limit(), 255);
            assert_eq!(ip.src_addr(), OUR_LINK_LOCAL);
            assert_eq!(ip.dst_addr(), remote_ll);
            let mut icmp_bytes = bytes[IPV6_HEADER_LEN..].to_vec();
            let na = Icmpv6Packet::new_checked(&mut icmp_bytes[..]).unwrap();
            assert_eq!(na.msg_type(), Icmpv6Message::NeighborAdvert);
            assert_eq!(na.msg_code(), 0);
            assert_eq!(na.target_addr(), OUR_LINK_LOCAL);
            assert_eq!(
                na.neighbor_flags(),
                NdiscNeighborFlags::SOLICITED | NdiscNeighborFlags::OVERRIDE
            );
            let mut opt_bytes = na.payload().to_vec();
            let opt = NdiscOption::new_checked(&mut opt_bytes[..]).unwrap();
            assert_eq!(opt.option_type(), NdiscOptionType::TargetLinkLayerAddr);
            assert_eq!(
                opt.link_layer_addr().parse(Medium::Ethernet),
                Ok(HardwareAddress::Ethernet(OUR_HW))
            );
        }
        tx.borrow_mut().clear();

        // The solicitation's source link-layer option was cached.
        assert_eq!(send_udp_v6_and_classify(&mut stack, &tx, remote_ll), Some(OTHER_HW));
    }

    /// `has_solicited_node` matches the solicited-node group of each assigned
    /// address, and only those.
    #[test]
    fn test_has_solicited_node() {
        let (mut stack, _rx, _tx) = test_stack(Medium::Ip);
        stack
            .iface(IfaceHandle::new(0))
            .set_ip_addrs([
                IpCidr::new(Ipv6Addr::new(0xfe80, 0, 0, 0, 1, 2, 0, 2).into(), 64),
                IpCidr::new(Ipv6Addr::new(0xfe80, 0, 0, 0, 3, 4, 0, 0xffff).into(), 64),
            ])
            .unwrap();
        let iface = stack.ifaces.get(0);
        assert!(iface.has_solicited_node(Ipv6Addr::new(0xff02, 0, 0, 0, 0, 1, 0xff00, 0x0002)));
        assert!(iface.has_solicited_node(Ipv6Addr::new(0xff02, 0, 0, 0, 0, 1, 0xff00, 0xffff)));
        assert!(!iface.has_solicited_node(Ipv6Addr::new(0xff02, 0, 0, 0, 0, 1, 0xff00, 0x0003)));
        // Not a solicited-node address at all, even with matching low bits.
        assert!(!iface.has_solicited_node(Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 0x0002)));
    }

    /// A datagram to the broadcast / all-nodes address is delivered to a socket
    /// bound to its port, with the broadcast address as the local address.
    #[test]
    fn test_udp_broadcast_delivery() {
        for medium in [Medium::Ip, Medium::Ethernet] {
            let (mut stack, rx, tx) = test_stack(medium);
            let udp = stack.add_udp_socket().unwrap();
            stack.udp_socket(udp).bind(68, ListenSocketAddr::UNSPECIFIED).unwrap();
            let wrap = |ethertype: EthernetProtocol, dst_hw: EthernetAddress, packet: &[u8]| match medium {
                Medium::Ip => packet.to_vec(),
                Medium::Ethernet => eth_frame_from(OTHER_HW, dst_hw, ethertype, packet),
            };

            let datagram = udp_datagram(REMOTE_V4.into(), 67, Ipv4Addr::BROADCAST.into(), 68, b"abcdef");
            let packet = ipv4_packet(REMOTE_V4, Ipv4Addr::BROADCAST, IpProtocol::Udp, &datagram);
            inject(
                &mut stack,
                &rx,
                wrap(EthernetProtocol::Ipv4, EthernetAddress::BROADCAST, &packet),
            );
            {
                let mut socket = stack.udp_socket(udp);
                let recv = socket.recv().unwrap();
                assert_eq!(&recv.buf[..], b"abcdef");
                assert_eq!(recv.meta.remote_addr, SocketAddr::new(REMOTE_V4.into(), 67));
                assert_eq!(recv.meta.local_addr, Some(Ipv4Addr::BROADCAST.into()));
            }

            let datagram = udp_datagram(REMOTE_V6.into(), 67, IPV6_LINK_LOCAL_ALL_NODES.into(), 68, b"abcdef");
            let packet = ipv6_packet(REMOTE_V6, IPV6_LINK_LOCAL_ALL_NODES, IpProtocol::Udp, &datagram);
            inject(
                &mut stack,
                &rx,
                wrap(
                    EthernetProtocol::Ipv6,
                    EthernetAddress([0x33, 0x33, 0x00, 0x00, 0x00, 0x01]),
                    &packet,
                ),
            );
            {
                let mut socket = stack.udp_socket(udp);
                let recv = socket.recv().unwrap();
                assert_eq!(&recv.buf[..], b"abcdef");
                assert_eq!(recv.meta.remote_addr, SocketAddr::new(REMOTE_V6.into(), 67));
                assert_eq!(recv.meta.local_addr, Some(IPV6_LINK_LOCAL_ALL_NODES.into()));
            }
            assert!(tx.borrow().is_empty(), "{medium:?}");
        }
    }

    /// A TCP segment (header only) with the given flags, checksummed for `src`/`dst`.
    fn tcp_segment(src: IpAddr, src_port: u16, dst: IpAddr, dst_port: u16, syn: bool) -> Vec<u8> {
        let mut segment = vec![0u8; TCP_HEADER_LEN];
        {
            let mut tcp = TcpPacket::new_unchecked(&mut segment[..]);
            tcp.set_src_port(src_port);
            tcp.set_dst_port(dst_port);
            tcp.set_seq_number(TcpSeqNumber(0));
            tcp.set_ack_number(TcpSeqNumber(0));
            tcp.set_header_len(TCP_HEADER_LEN as u8);
            tcp.set_syn(syn);
            tcp.set_window_len(1024);
            tcp.fill_checksum(&src, &dst);
        }
        segment
    }

    // ===== Pool exhaustion =====
    //
    // Each test has a small pool of its own, so it can take every buffer.

    type SmallPool = crate::AllocPool<{ crate::buffers::TEST_POOL_SIZE }>;

    /// A stack on a pool of its own, with one interface that owns [`OUR_V4`]/24.
    fn small_pool_stack(
        pool: &'static impl crate::pool::Pool,
        medium: Medium,
        mtu: usize,
    ) -> (Stack<'static>, Queue, Sent, Room) {
        let driver = TestDevice::new(medium).with_mtu(mtu);
        let (rx, tx, room) = (driver.rx.clone(), driver.tx.clone(), driver.room.clone());
        let mut stack = Stack::new_shared(pool, 0x1234_5678_dead_beef);
        let handle = driver.install(
            &mut stack,
            match medium {
                Medium::Ethernet => HardwareAddress::Ethernet(OUR_HW),
                _ => HardwareAddress::Ip,
            },
        );
        stack
            .iface(handle)
            .set_ip_addrs([IpCidr::new(OUR_V4.into(), 24)])
            .unwrap();
        stack.poll(Instant::ZERO);
        tx.borrow_mut().clear();
        (stack, rx, tx, room)
    }

    /// Take every buffer of `pool` but `free` of them.
    fn hold_all_but(pool: &'static impl crate::pool::Pool, free: usize) -> Vec<DriverBuf> {
        let mut held: Vec<DriverBuf> = core::iter::from_fn(|| pool.alloc()).collect();
        for _ in 0..free {
            drop(held.pop());
        }
        held
    }

    /// The error for a failed resolution is built in the parked packet's own
    /// buffer, so it reaches the socket with no buffer free at all.
    #[test]
    fn test_resolution_failure_needs_no_buffer() {
        static POOL: SmallPool = SmallPool::new(8);
        let (mut stack, _rx, _tx, room) = small_pool_stack(&POOL, Medium::Ethernet, 1514);
        let udp = stack.add_udp_socket().unwrap();
        stack.udp_socket(udp).bind(1000, ListenSocketAddr::UNSPECIFIED).unwrap();
        stack.udp_socket(udp).send_slice(b"hi", (REMOTE_V4, 1000)).unwrap();

        // The solicitations go out, and nobody answers.
        let mut t = Instant::ZERO;
        for _ in 0..MAX_MULTICAST_SOLICIT {
            t = stack.poll(t);
        }
        let _held = hold_all_but(&POOL, 0);
        room.set(Some(0));
        stack.poll(t);
        let (error, _) = stack.udp_socket(udp).take_icmp_error().unwrap();
        assert_eq!(error, IcmpError::HostUnreachable);
    }

    /// The replies to received packets are built in the buffer the packet came
    /// in, so one buffer is enough to receive a packet and answer it. Two are
    /// left free: the one the interface receives into, and the one kept for
    /// sending, which no reply takes.
    #[test]
    fn test_replies_need_no_other_buffer() {
        static POOL: SmallPool = SmallPool::new(8);
        let (mut stack, rx, tx, _) = small_pool_stack(&POOL, Medium::Ethernet, 1514);
        let _held = hold_all_but(&POOL, 2);

        // An ARP request, and its reply.
        inject(&mut stack, &rx, arp_request_from(OTHER_HW, REMOTE_V4));
        assert_eq!(tx.borrow().len(), 1);
        assert_eq!(ethertype_of(&tx.borrow()[0]), EthernetProtocol::Arp);

        // An echo request, and its reply.
        let echo = icmpv4_echo(Icmpv4Message::EchoRequest, 1, 1, b"ping");
        let frame = |packet: &[u8]| eth_frame_from(OTHER_HW, OUR_HW, EthernetProtocol::Ipv4, packet);
        inject(
            &mut stack,
            &rx,
            frame(&ipv4_packet(REMOTE_V4, OUR_V4, IpProtocol::Icmp, &echo)),
        );
        assert_eq!(tx.borrow().len(), 2);
        let (msg_type, _, _) = parse_icmpv4_reply(&tx.borrow()[1][ETHERNET_HEADER_LEN..], OUR_V4, REMOTE_V4);
        assert_eq!(msg_type, Icmpv4Message::EchoReply);

        // A datagram for a port nobody is bound to, and the error about it, which
        // quotes it.
        let datagram = ipv4_packet(
            REMOTE_V4,
            OUR_V4,
            IpProtocol::Udp,
            &udp_datagram(REMOTE_V4.into(), 4000, OUR_V4.into(), 9999, b"anyone?"),
        );
        inject(&mut stack, &rx, frame(&datagram));
        assert_eq!(tx.borrow().len(), 3);
        let (msg_type, msg_code, quoted) =
            parse_icmpv4_reply(&tx.borrow()[2][ETHERNET_HEADER_LEN..], OUR_V4, REMOTE_V4);
        assert_eq!(msg_type, Icmpv4Message::DstUnreachable);
        assert_eq!(msg_code, u8::from(Icmpv4DstUnreachable::PortUnreachable));
        assert_eq!(quoted, datagram);

        // A SYN for a port nobody listens on, and the RST that answers it.

        // Both buffers are free again.
        let free: Vec<DriverBuf> = core::iter::from_fn(|| POOL.alloc()).collect();
        assert_eq!(free.len(), 2);
    }

    /// How many of `frames` carry IPv4.
    fn ipv4_frames(frames: &Sent) -> usize {
        frames
            .borrow()
            .iter()
            .filter(|frame| ethertype_of(frame) == EthernetProtocol::Ipv4)
            .count()
    }

    /// Take every buffer the application can get, through a UDP socket.
    fn take_spare(stack: &mut Stack, udp: crate::udp::UdpHandle) -> Vec<Buf> {
        core::iter::from_fn(|| stack.udp_socket(udp).alloc_buf()).collect()
    }

    /// The application keeping every buffer it can get doesn't keep a packet
    /// parked on a neighbor from going out: the solicitations take the buffer
    /// kept free for them, and the answer is received in the one kept free for
    /// the interface.
    #[test]
    fn test_resolution_completes_while_the_application_holds_the_pool() {
        static POOL: SmallPool = SmallPool::new(8);
        let (mut stack, rx, tx, _) = small_pool_stack(&POOL, Medium::Ethernet, 1514);
        let udp = stack.add_udp_socket().unwrap();
        stack.udp_socket(udp).bind(1000, ListenSocketAddr::UNSPECIFIED).unwrap();
        stack.udp_socket(udp).send_slice(b"hi", (REMOTE_V4, 1000)).unwrap();
        assert_eq!(tx.borrow().len(), 1, "the first ARP request");
        let t = stack.poll(Instant::ZERO);

        // 8 buffers, 1 parked, 2 kept free.
        let held = take_spare(&mut stack, udp);
        assert_eq!(held.len(), 5);

        // The retransmission goes out.
        tx.borrow_mut().clear();
        stack.poll(t);
        assert_eq!(tx.borrow().len(), 1);
        assert_eq!(ethertype_of(&tx.borrow()[0]), EthernetProtocol::Arp);

        // The neighbor answers, and the parked datagram goes.
        tx.borrow_mut().clear();
        inject(&mut stack, &rx, arp_request_from(OTHER_HW, REMOTE_V4));
        assert_eq!(ipv4_frames(&tx), 1);
        drop(held);
    }

    /// A packet only parks on a neighbor with a buffer to spare. Otherwise it
    /// is handed back, and the resolution starts all the same.
    #[test]
    fn test_park_needs_a_buffer_to_spare() {
        static POOL: SmallPool = SmallPool::new(8);
        let (mut stack, _rx, tx, _) = small_pool_stack(&POOL, Medium::Ethernet, 1514);
        let udp = stack.add_udp_socket().unwrap();
        stack.udp_socket(udp).bind(1000, ListenSocketAddr::UNSPECIFIED).unwrap();
        let mut buf = stack.udp_socket(udp).alloc_buf().unwrap();
        buf.set_len(2);
        buf.copy_from_slice(b"hi");

        // One buffer free, where the stack keeps two.
        let mut held = hold_all_but(&POOL, 1);
        let (err, buf) = stack.udp_socket(udp).send_buf(buf, (REMOTE_V4, 1000)).unwrap_err();
        assert_eq!(err, crate::udp::SendError::NoBuffer);
        assert_eq!(&buf[..], b"hi");
        assert_eq!(tx.borrow().len(), 1);
        assert_eq!(ethertype_of(&tx.borrow()[0]), EthernetProtocol::Arp);
        assert!(
            !stack
                .inner
                .neighbor_cache
                .has_parked(&(IfaceHandle::new(0), REMOTE_V4.into()))
        );

        // With the two free, it parks.
        drop(held.pop());
        stack.udp_socket(udp).send_buf(buf, (REMOTE_V4, 1000)).unwrap();
        assert!(
            stack
                .inner
                .neighbor_cache
                .has_parked(&(IfaceHandle::new(0), REMOTE_V4.into()))
        );
    }

    /// A driver's buffer sent with `send_driver_buf` goes straight to the device,
    /// even with only the buffers the stack keeps free left: it is the urgent
    /// packet of an interface above, like a VPN's.
    #[test]
    fn test_send_driver_buf_goes_straight_out() {
        static POOL: SmallPool = SmallPool::new(8);
        let (mut stack, rx, tx, _) = small_pool_stack(&POOL, Medium::Ethernet, 1514);
        inject(&mut stack, &rx, arp_request_from(OTHER_HW, REMOTE_V4));
        tx.borrow_mut().clear();
        let udp = stack.add_udp_socket().unwrap();
        stack.udp_socket(udp).bind(1000, ListenSocketAddr::UNSPECIFIED).unwrap();

        let mut buf = stack.test_buf(b"hi");
        buf.ensure_headroom(64);
        let _held = hold_all_but(&POOL, 0);
        stack.udp_socket(udp).send_driver_buf(buf, (REMOTE_V4, 1000)).unwrap();
        assert_eq!(ipv4_frames(&tx), 1);
    }

    /// A driver's buffer only parks on a neighbor with a buffer to spare, like
    /// any other. Below that it is handed back, and the resolution starts all
    /// the same.
    #[test]
    fn test_send_driver_buf_parks_only_with_a_buffer_to_spare() {
        static POOL: SmallPool = SmallPool::new(8);
        let (mut stack, _rx, tx, _) = small_pool_stack(&POOL, Medium::Ethernet, 1514);
        let udp = stack.add_udp_socket().unwrap();
        stack.udp_socket(udp).bind(1000, ListenSocketAddr::UNSPECIFIED).unwrap();

        // One buffer free, where the stack keeps two.
        let buf = stack.test_buf(b"hi");
        let mut held = hold_all_but(&POOL, 1);
        let (err, buf) = stack
            .udp_socket(udp)
            .send_driver_buf(buf, (REMOTE_V4, 1000))
            .unwrap_err();
        assert_eq!(err, crate::udp::SendError::NoBuffer);
        assert_eq!(&buf[..], b"hi");
        assert!(
            !stack
                .inner
                .neighbor_cache
                .has_parked(&(IfaceHandle::new(0), REMOTE_V4.into()))
        );
        assert_eq!(tx.borrow().len(), 1);
        assert_eq!(ethertype_of(&tx.borrow()[0]), EthernetProtocol::Arp);

        // With the two free, it parks.
        drop(held.pop());
        stack.udp_socket(udp).send_driver_buf(buf, (REMOTE_V4, 1000)).unwrap();
        assert!(
            stack
                .inner
                .neighbor_cache
                .has_parked(&(IfaceHandle::new(0), REMOTE_V4.into()))
        );
    }

    /// `Stack::keep` lets a buffer wait while the stack has the buffers it
    /// keeps free.
    #[test]
    fn test_keep() {
        static POOL: SmallPool = SmallPool::new(8);
        let (stack, _rx, _tx, _) = small_pool_stack(&POOL, Medium::Ip, 1500);
        // The stack keeps 2 free: for its one interface, which holds none, and
        // to send.
        let a = POOL.alloc().unwrap();
        let mut held = hold_all_but(&POOL, 2);
        let _a = stack.keep(a).unwrap();
        let b = held.pop().unwrap();
        let _c = POOL.alloc().unwrap();
        let _b = stack.keep(b).unwrap_err();
    }

    /// A driver that hands over its last buffer with a frame is starved by the
    /// time the frame is processed. The frame only waits in a socket if a buffer
    /// stays free for the driver. Otherwise it is dropped, and the driver gets
    /// its buffer back.
    #[test]
    fn test_last_rx_buffer_waits_only_with_one_kept_for_the_driver() {
        use crate::driver::{Capabilities, Driver, RxWanted};
        use std::cell::RefCell;
        use std::rc::Rc;

        /// One slot, which it receives the queued frames into.
        struct OneSlot(Rc<RefCell<Option<DriverBuf>>>, Queue);
        impl Driver for OneSlot {
            fn capabilities(&self) -> Capabilities {
                let mut caps = Capabilities::default();
                caps.medium = crate::driver::Medium::Ip;
                caps
            }
            fn hardware_address(&self) -> crate::driver::HardwareAddress {
                crate::driver::HardwareAddress::Ip
            }
            fn rx_wanted(&mut self) -> RxWanted {
                let starved = self.0.borrow().is_none();
                RxWanted {
                    count: starved as usize,
                    starved,
                }
            }
            fn rx_give(&mut self, buf: DriverBuf) {
                *self.0.borrow_mut() = Some(buf);
            }
            fn receive(&mut self) -> Option<DriverBuf> {
                if self.0.borrow().is_none() {
                    return None;
                }
                let bytes = self.1.borrow_mut().pop_front()?;
                let mut buf = self.0.borrow_mut().take().unwrap();
                buf.set_len(bytes.len());
                buf.copy_from_slice(&bytes);
                Some(buf)
            }
            fn can_transmit(&mut self) -> bool {
                true
            }
            fn transmit(&mut self, _buf: DriverBuf) -> Result<(), DriverBuf> {
                Ok(())
            }
        }

        static POOL: SmallPool = SmallPool::new(8);
        let slot = Rc::new(RefCell::new(None));
        let rx = Queue::default();
        let mut stack = Stack::new_shared(&POOL, 0x1234_5678_dead_beef);
        let driver = OneSlot(slot.clone(), rx.clone());
        let iface = stack
            .add_iface_borrowed(std::boxed::Box::leak(std::boxed::Box::new(driver)))
            .unwrap();
        stack
            .iface(iface)
            .set_ip_addrs([IpCidr::new(OUR_V4.into(), 24)])
            .unwrap();
        let udp = stack.add_udp_socket().unwrap();
        stack.udp_socket(udp).bind(1000, ListenSocketAddr::UNSPECIFIED).unwrap();
        let now = Instant::from_secs(1);
        stack.poll(now);
        assert!(slot.borrow().is_some());

        // The driver holds its buffer, so only the one for sending is kept free.
        let mut held = take_spare(&mut stack, udp);
        assert_eq!(held.len(), 6);
        assert!(POOL.has_free(1) && !POOL.has_free(2));

        // It receives a datagram into its last buffer, and nothing is free to give
        // it another. The datagram would take the one free buffer from it, so it
        // is dropped, and the driver gets its buffer back at the retry.
        let datagram = udp_datagram(REMOTE_V4.into(), 4000, OUR_V4.into(), 1000, b"hi");
        rx.borrow_mut()
            .push_back(ipv4_packet(REMOTE_V4, OUR_V4, IpProtocol::Udp, &datagram));
        let retry = now + Duration::from_millis(1);
        assert_eq!(stack.poll(now), retry);
        assert!(slot.borrow().is_none());
        assert!(!stack.udp_socket(udp).can_recv());
        assert!(POOL.has_free(2) && !POOL.has_free(3));
        stack.poll(retry);
        assert!(slot.borrow().is_some());

        // With a buffer to spare, the driver gets it as soon as it hands over its
        // last one, and the datagram waits in the socket.
        drop(held.pop());
        rx.borrow_mut()
            .push_back(ipv4_packet(REMOTE_V4, OUR_V4, IpProtocol::Udp, &datagram));
        stack.poll(retry);
        assert!(slot.borrow().is_some());
        assert_eq!(&stack.udp_socket(udp).recv().unwrap().buf[..], b"hi");
    }

    /// A stack only takes buffers of its own pool.
    #[test]
    #[should_panic(expected = "another stack's pool")]
    fn test_keep_foreign_buffer() {
        let stack = Stack::new(crate::buffers::test_pool(), 0x1234_5678_dead_beef);
        let _ = stack.keep(crate::buffers::test_buf());
    }

    /// A socket only sends buffers of its stack's pool.
    #[test]
    #[should_panic(expected = "another stack's pool")]
    fn test_send_foreign_buffer() {
        let mut stack = Stack::new(crate::buffers::test_pool(), 0x1234_5678_dead_beef);
        let udp = stack.add_udp_socket().unwrap();
        stack.udp_socket(udp).bind(1000, ListenSocketAddr::UNSPECIFIED).unwrap();
        let _ = stack
            .udp_socket(udp)
            .send_buf(crate::buffers::test_kept_buf(), (REMOTE_V4, 1000));
    }

    /// A resolution only gives up after its solicitations went out. The ones no
    /// packet buffer was there for stay due, and don't count.
    #[test]
    fn test_resolution_counts_the_probes_sent() {
        static POOL: SmallPool = SmallPool::new(8);
        let (mut stack, _rx, tx, _) = small_pool_stack(&POOL, Medium::Ethernet, 1514);
        let udp = stack.add_udp_socket().unwrap();
        stack.udp_socket(udp).bind(1000, ListenSocketAddr::UNSPECIFIED).unwrap();
        stack.udp_socket(udp).send_slice(b"hi", (REMOTE_V4, 1000)).unwrap();
        assert_eq!(tx.borrow().len(), 1, "the first ARP request");
        let mut t = stack.poll(Instant::ZERO);
        assert_eq!(t, Instant::ZERO + crate::neighbor::RETRANS_TIMER);

        // Something else holds the pool until 2.5 s: no retransmission gets a
        // buffer, and the stack retries each millisecond.
        let held = hold_all_but(&POOL, 0);
        let released = Instant::from_millis(2500);
        while t < released {
            let next = stack.poll(t);
            assert_eq!(next, t + POOL_RETRY_DELAY);
            t = next;
        }
        assert_eq!(tx.borrow().len(), 1);
        drop(held);

        // The second and the third go out a second apart from then on, and the
        // resolution fails a second after the third.
        let mut failed_at = None;
        while t < Instant::from_secs(10) {
            let now = t;
            t = stack.poll(now);
            if let Some((error, _)) = stack.udp_socket(udp).take_icmp_error() {
                assert_eq!(error, IcmpError::HostUnreachable);
                failed_at = Some(now);
                break;
            }
        }
        assert_eq!(tx.borrow().len(), MAX_MULTICAST_SOLICIT as usize);
        assert_eq!(failed_at, Some(released + crate::neighbor::RETRANS_TIMER * 2));
    }

    /// A membership report that no packet buffer is there for stays due: the
    /// group is reported once there is one.
    #[test]
    fn test_multicast_join_waits_for_a_buffer() {
        static POOL: SmallPool = SmallPool::new(8);
        let (mut stack, _rx, tx, _) = small_pool_stack(&POOL, Medium::Ethernet, 1514);
        let held = hold_all_but(&POOL, 0);
        stack
            .iface(IfaceHandle::new(0))
            .join_multicast_group(Ipv4Addr::new(224, 1, 2, 3))
            .unwrap();
        let t = Instant::from_secs(1);
        assert_eq!(stack.poll(t), t + POOL_RETRY_DELAY);
        assert_eq!(ipv4_frames(&tx), 0);

        drop(held);
        let t = t + POOL_RETRY_DELAY;
        assert_eq!(stack.poll(t), idle_deadline(t));
        assert_eq!(ipv4_frames(&tx), 1);
    }

    /// A device with no room is the same: the report stays due, and goes out at
    /// the poll that follows the device having room.
    #[test]
    fn test_multicast_join_waits_for_the_device() {
        static POOL: SmallPool = SmallPool::new(8);
        let (mut stack, _rx, tx, room) = small_pool_stack(&POOL, Medium::Ethernet, 1514);
        room.set(Some(0));
        stack
            .iface(IfaceHandle::new(0))
            .join_multicast_group(Ipv4Addr::new(224, 1, 2, 3))
            .unwrap();
        let t = Instant::from_secs(1);
        // The driver wakes the poll task: no deadline for it.
        assert_eq!(stack.poll(t), idle_deadline(t));
        assert_eq!(ipv4_frames(&tx), 0);

        room.set(None);
        assert_eq!(stack.poll(t), idle_deadline(t));
        assert_eq!(ipv4_frames(&tx), 1);
    }

    /// A neighbor being resolved holds one parked packet, and nothing is dropped
    /// to make room. A socket whose packet finds it taken is held back, and its
    /// packet goes once the resolution ends. Other neighbors park theirs.
    #[test]
    fn test_neighbor_holds_sockets_back() {
        static POOL: SmallPool = SmallPool::new(16);
        let (mut stack, rx, tx, _) = small_pool_stack(&POOL, Medium::Ethernet, 1514);
        let udp = stack.add_udp_socket().unwrap();
        stack.udp_socket(udp).bind(1000, ListenSocketAddr::UNSPECIFIED).unwrap();
        let key = (IfaceHandle::new(0), REMOTE_V4.into());

        stack.udp_socket(udp).send_slice(b"hi", (REMOTE_V4, 1000)).unwrap();
        assert!(stack.inner.neighbor_cache.has_parked(&key));
        assert_eq!(
            stack.udp_socket(udp).send_slice(b"hi", (REMOTE_V4, 1000)),
            Err(crate::udp::SendError::DeviceBusy)
        );
        assert_eq!(tx.borrow().len(), 1, "one ARP request");

        // Another neighbor has a slot of its own.
        let other = Ipv4Addr::new(192, 168, 1, 100);
        let udp2 = stack.add_udp_socket().unwrap();
        stack
            .udp_socket(udp2)
            .bind(1001, ListenSocketAddr::UNSPECIFIED)
            .unwrap();
        stack.udp_socket(udp2).send_slice(b"hi", (other, 1000)).unwrap();
        assert!(
            stack
                .inner
                .neighbor_cache
                .has_parked(&(IfaceHandle::new(0), other.into()))
        );
        tx.borrow_mut().clear();

        // A TCP connection to the first neighbor: its SYN is held back too, not
        // built and dropped.
        let tcp = stack
            .add_tcp_socket_with_bufs(vec![0; 1024].leak(), vec![0; 1024].leak())
            .unwrap();
        stack
            .tcp_socket(tcp)
            .connect(SocketAddr::new(REMOTE_V4.into(), 80), 50000u16)
            .unwrap();
        stack.poll(Instant::ZERO);
        assert_eq!(tx.borrow().len(), 0);
        assert_eq!(stack.tcp_socket(tcp).state(), TcpState::SynSent);

        // The neighbor answers: the parked datagram goes out, then the SYN, in the
        // same poll, and the socket is woken to send its second.
        inject(&mut stack, &rx, arp_request_from(OTHER_HW, REMOTE_V4));
        assert_eq!(ipv4_frames(&tx), 2);
        assert!(!stack.inner.neighbor_cache.has_parked(&key));
        stack.udp_socket(udp).send_slice(b"hi", (REMOTE_V4, 1000)).unwrap();
        assert_eq!(ipv4_frames(&tx), 3);
    }

    /// Replies to neighbors that never answer each park on their own neighbor,
    /// and leave the others to the sockets.
    #[test]
    fn test_replies_park_on_their_neighbor() {
        static POOL: SmallPool = SmallPool::new(16);
        let (mut stack, rx, _tx, _) = small_pool_stack(&POOL, Medium::Ethernet, 1514);

        // Pings from on-link addresses. Their replies wait for those to be
        // resolved.
        for host in 0..4 {
            let src = Ipv4Addr::new(192, 168, 1, 100 + host);
            let echo = icmpv4_echo(Icmpv4Message::EchoRequest, 1, 1, b"ping");
            inject(
                &mut stack,
                &rx,
                eth_frame_from(
                    OTHER_HW,
                    OUR_HW,
                    EthernetProtocol::Ipv4,
                    &ipv4_packet(src, OUR_V4, IpProtocol::Icmp, &echo),
                ),
            );
            assert!(
                stack
                    .inner
                    .neighbor_cache
                    .has_parked(&(IfaceHandle::new(0), src.into()))
            );
        }

        let udp = stack.add_udp_socket().unwrap();
        stack.udp_socket(udp).bind(1000, ListenSocketAddr::UNSPECIFIED).unwrap();
        stack.udp_socket(udp).send_slice(b"hi", (REMOTE_V4, 1000)).unwrap();
        assert!(
            stack
                .inner
                .neighbor_cache
                .has_parked(&(IfaceHandle::new(0), REMOTE_V4.into()))
        );
    }

    /// Address classification at the edges of the stack (root cause #1 of the
    /// 2026-09 audit): what never leaves the host, what the network can't send
    /// us, and what can't be assigned or connected to.
    mod addr_class {
        use super::*;
        use crate::iface::AddrError;
        use crate::udp::SendError as UdpSendError;

        /// Destinations that must never go on a link have no route: no packet
        /// goes out, not even via a default gateway, and the send says so.
        #[test]
        fn test_never_leave_host_destinations() {
            let (mut stack, _rx, tx) = test_stack(Medium::Ip);
            stack
                .routes_mut()
                .add_default_ipv4_route(REMOTE_V4, IfaceHandle::new(0))
                .unwrap();
            stack
                .routes_mut()
                .add_default_ipv6_route(REMOTE_V6, IfaceHandle::new(0))
                .unwrap();
            let udp = stack.add_udp_socket().unwrap();
            stack.udp_socket(udp).bind(1000, ListenSocketAddr::UNSPECIFIED).unwrap();

            #[allow(unused_mut)]
            let mut never: Vec<IpAddr> = vec![
                Ipv4Addr::new(0, 1, 2, 3).into(),
                Ipv4Addr::new(240, 0, 0, 1).into(),
                Ipv4Addr::new(255, 255, 255, 254).into(),
                Ipv6Addr::new(0xff00, 0, 0, 0, 0, 0, 0, 1).into(),
                Ipv6Addr::new(0xff01, 0, 0, 0, 0, 0, 0, 1).into(),
            ];
            // Without loopback, nor do the loopback addresses or our own.
            never.extend([
                IpAddr::from(Ipv4Addr::new(127, 0, 0, 1)),
                Ipv4Addr::new(127, 1, 2, 3).into(),
                Ipv6Addr::LOCALHOST.into(),
                OUR_V4.into(),
                OUR_V6.into(),
            ]);
            for dst in never {
                assert_eq!(
                    stack.udp_socket(udp).send_slice(b"hi", (dst, 1000)),
                    Err(UdpSendError::Unaddressable),
                    "{dst}"
                );
                assert!(stack.tx_context().route(IfaceBinding::Any, &dst).is_none(), "{dst}");
            }
            stack.poll(Instant::ZERO);
            assert!(tx.borrow().is_empty());

            // Multicast of link scope and up still goes out.
            let dst = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 0x1234);
            stack.udp_socket(udp).send_slice(b"hi", (dst, 1000)).unwrap();
            assert_eq!(tx.borrow().len(), 1);
        }

        /// A TCP connection can't be opened to an address that never leaves the
        /// host, nor to a group or a broadcast address.
        #[test]
        fn test_tcp_connect_non_host_remote() {
            let (mut stack, _rx, tx) = test_stack(Medium::Ip);
            let tcp = stack
                .add_tcp_socket_with_bufs(vec![0; 64].leak(), vec![0; 64].leak())
                .unwrap();
            #[allow(unused_mut)]
            let mut refused: Vec<IpAddr> = vec![
                Ipv4Addr::UNSPECIFIED.into(),
                Ipv4Addr::new(224, 0, 0, 1).into(),
                Ipv4Addr::BROADCAST.into(),
                Ipv4Addr::new(192, 168, 1, 255).into(),
                Ipv4Addr::new(240, 0, 0, 1).into(),
                Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 1).into(),
            ];
            refused.extend([
                IpAddr::from(Ipv4Addr::new(127, 0, 0, 1)),
                Ipv6Addr::LOCALHOST.into(),
                OUR_V4.into(),
            ]);
            for remote in refused {
                assert_eq!(
                    stack.tcp_socket(tcp).connect((remote, 80), 0),
                    Err(crate::tcp::ConnectError::Unaddressable),
                    "{remote}"
                );
                // An explicit local address doesn't skip the check.
                assert_eq!(
                    stack.tcp_socket(tcp).connect((remote, 80), (OUR_V4, 1000)),
                    Err(crate::tcp::ConnectError::Unaddressable),
                    "{remote}"
                );
            }
            stack.poll(Instant::ZERO);
            assert!(tx.borrow().is_empty());
        }

        /// Packets from a source that can't be a remote host are dropped before
        /// anything answers them: no echo reply, no ICMP error, no RST, and no
        /// socket gets them.
        #[test]
        fn test_ingress_drops_invalid_sources() {
            let (mut stack, rx, tx) = test_stack(Medium::Ip);
            let udp = stack.add_udp_socket().unwrap();
            stack.udp_socket(udp).bind(1000, ListenSocketAddr::UNSPECIFIED).unwrap();

            for src in [
                Ipv4Addr::new(127, 0, 0, 1),
                Ipv4Addr::new(0, 1, 2, 3),
                Ipv4Addr::new(240, 0, 0, 1),
                Ipv4Addr::new(192, 168, 1, 255),
                OUR_V4,
            ] {
                let echo = icmpv4_echo(Icmpv4Message::EchoRequest, 1, 1, b"ping");
                inject(&mut stack, &rx, ipv4_packet(src, OUR_V4, IpProtocol::Icmp, &echo));
                let datagram = udp_datagram(src.into(), 2000, OUR_V4.into(), 1000, b"hi");
                inject(&mut stack, &rx, ipv4_packet(src, OUR_V4, IpProtocol::Udp, &datagram));
                let datagram = udp_datagram(src.into(), 2000, OUR_V4.into(), 1001, b"hi");
                inject(&mut stack, &rx, ipv4_packet(src, OUR_V4, IpProtocol::Udp, &datagram));
                let segment = tcp_segment(src.into(), 2000, OUR_V4.into(), 80, true);
                inject(&mut stack, &rx, ipv4_packet(src, OUR_V4, IpProtocol::Tcp, &segment));
                assert!(tx.borrow().is_empty(), "{src}");
                assert!(!stack.udp_socket(udp).can_recv(), "{src}");
            }

            for src in [Ipv6Addr::LOCALHOST, OUR_V6] {
                let echo = icmpv6_echo(Icmpv6Message::EchoRequest, 1, 1, b"ping", src, OUR_V6);
                inject(&mut stack, &rx, ipv6_packet(src, OUR_V6, IpProtocol::Icmpv6, &echo));
                let datagram = udp_datagram(src.into(), 2000, OUR_V6.into(), 1000, b"hi");
                inject(&mut stack, &rx, ipv6_packet(src, OUR_V6, IpProtocol::Udp, &datagram));
                assert!(tx.borrow().is_empty(), "{src}");
                assert!(!stack.udp_socket(udp).can_recv(), "{src}");
            }

            // The same from a real remote is answered, so the drops above are
            // what kept the device quiet.
            let echo = icmpv4_echo(Icmpv4Message::EchoRequest, 1, 1, b"ping");
            inject(&mut stack, &rx, ipv4_packet(REMOTE_V4, OUR_V4, IpProtocol::Icmp, &echo));
            assert_eq!(tx.borrow().len(), 1);
        }

        /// The loopback address is never a destination from the network.
        #[test]
        fn test_ingress_drops_loopback_destination() {
            let (mut stack, rx, tx) = test_stack(Medium::Ip);
            let udp = stack.add_udp_socket().unwrap();
            stack.udp_socket(udp).bind(1000, ListenSocketAddr::UNSPECIFIED).unwrap();

            let dst = Ipv6Addr::LOCALHOST;
            let echo = icmpv6_echo(Icmpv6Message::EchoRequest, 1, 1, b"ping", REMOTE_V6, dst);
            inject(&mut stack, &rx, ipv6_packet(REMOTE_V6, dst, IpProtocol::Icmpv6, &echo));
            let datagram = udp_datagram(REMOTE_V6.into(), 2000, dst.into(), 1000, b"hi");
            inject(&mut stack, &rx, ipv6_packet(REMOTE_V6, dst, IpProtocol::Udp, &datagram));
            let dst = Ipv4Addr::new(127, 0, 0, 1);
            let datagram = udp_datagram(REMOTE_V4.into(), 2000, dst.into(), 1000, b"hi");
            inject(&mut stack, &rx, ipv4_packet(REMOTE_V4, dst, IpProtocol::Udp, &datagram));

            assert!(tx.borrow().is_empty());
            assert!(!stack.udp_socket(udp).can_recv());
        }

        /// The broadcast address of another interface's subnet is no source either:
        /// answering it would broadcast on that interface.
        #[test]
        fn test_ingress_drops_other_iface_broadcast_source() {
            let (mut stack, rx, tx) = test_stack_two_ifaces();
            let src = Ipv4Addr::new(10, 0, 0, 255);
            let echo = icmpv4_echo(Icmpv4Message::EchoRequest, 1, 1, b"ping");
            inject(&mut stack, &rx[0], ipv4_packet(src, OUR_V4, IpProtocol::Icmp, &echo));
            let datagram = udp_datagram(src.into(), 2000, OUR_V4.into(), 1001, b"hi");
            inject(&mut stack, &rx[0], ipv4_packet(src, OUR_V4, IpProtocol::Udp, &datagram));
            assert!(tx[0].borrow().is_empty());
            assert!(tx[1].borrow().is_empty());
        }

        /// A local resolution failure error reaches the socket whose source is
        /// another interface's address: the error is ours, so it skips the check
        /// that a destination belongs to the arrival interface.
        #[test]
        fn test_neighbor_failure_source_on_other_iface() {
            let (mut stack, _rx, _tx) = test_stack(Medium::Ethernet);
            let other_v6 = Ipv6Addr::new(0xfdbb, 0, 0, 0, 0, 0, 0, 1);
            let driver = TestDevice::new(Medium::Ip);
            let other = driver.install(&mut stack, HardwareAddress::Ip);
            stack
                .iface(other)
                .set_ip_addrs([IpCidr::new(OUR_V4_B.into(), 24), IpCidr::new(other_v6.into(), 64)])
                .unwrap();

            let dead: [(IpAddr, IpAddr); 2] = [
                (OUR_V4_B.into(), Ipv4Addr::new(192, 168, 1, 99).into()),
                (other_v6.into(), Ipv6Addr::new(0xfdaa, 0, 0, 0, 0, 0, 0, 0x99).into()),
            ];
            for (local, dead) in dead {
                let udp = stack.add_udp_socket().unwrap();
                stack
                    .udp_socket(udp)
                    .bind((local, 5555), ListenSocketAddr::UNSPECIFIED)
                    .unwrap();
                stack.udp_socket(udp).send_slice(b"anyone?", (dead, 1000)).unwrap();
                for secs in 1..=4 {
                    stack.poll(Instant::ZERO + Duration::from_secs(secs));
                }
                assert_eq!(
                    stack.udp_socket(udp).take_icmp_error(),
                    Some((IcmpError::HostUnreachable, SocketAddr::new(dead, 1000))),
                    "{local}"
                );
                stack.remove_udp_socket(udp);
            }
        }

        /// An interface address must be able to name this host.
        #[test]
        fn test_iface_reject_unassignable_ip_addr() {
            let (mut stack, _rx, _tx) = test_stack(Medium::Ip);
            let mut iface = stack.iface(IfaceHandle::new(0));
            for cidr in [
                IpCidr::new(Ipv4Addr::new(127, 0, 0, 1).into(), 8),
                IpCidr::new(Ipv6Addr::LOCALHOST.into(), 128),
                IpCidr::new(Ipv4Addr::new(0, 1, 2, 3).into(), 8),
                IpCidr::new(Ipv4Addr::new(240, 0, 0, 1).into(), 4),
                // The network and broadcast addresses of their own subnet.
                IpCidr::new(Ipv4Addr::new(192, 168, 2, 0).into(), 24),
                IpCidr::new(Ipv4Addr::new(192, 168, 2, 255).into(), 24),
                IpCidr::new(Ipv4Addr::new(10, 0, 0, 0).into(), 30),
                IpCidr::new(Ipv4Addr::new(10, 0, 0, 3).into(), 30),
            ] {
                assert_eq!(iface.add_ip_addr(cidr), Err(AddrError::NotUnicast), "{cidr}");
                assert_eq!(
                    iface.set_ip_addrs([IpCidr::new(OUR_V4.into(), 24), cidr]),
                    Err(AddrError::NotUnicast),
                    "{cidr}"
                );
            }
            // /31 and /32 subnets have no network or broadcast address, and a
            // subnet's broadcast address is a host in a larger one.
            for cidr in [
                IpCidr::new(Ipv4Addr::new(10, 0, 0, 0).into(), 31),
                IpCidr::new(Ipv4Addr::new(10, 0, 0, 3).into(), 31),
                IpCidr::new(Ipv4Addr::new(10, 1, 0, 0).into(), 32),
                IpCidr::new(Ipv4Addr::new(10, 2, 0, 255).into(), 16),
            ] {
                assert_eq!(iface.add_ip_addr(cidr), Ok(None), "{cidr}");
                iface.remove_ip_addr(cidr.address());
            }
        }
    }
}
