//! Compile-time configuration.
//!
//! Modified for VTS1176: upstream sets these from cargo features and
//! environment variables, through a build script. Here they are plain constants
//! with upstream's defaults, or larger where the comment says so: the addresses
//! and routes learned from the network must leave room for DHCP and manual ones.
//! The ones which are "not a limit" size only things that the application adds
//! itself.

/// The index type of the handles.
pub(crate) mod index {
    pub type Index = usize;
    pub const fn from_usize(i: usize) -> Index {
        i
    }
    pub const fn to_usize(i: Index) -> usize {
        i
    }
}
pub(crate) use index as dns_query_index;
pub(crate) use index as iface_index;
pub(crate) use index as tcp_index;
pub(crate) use index as udp_index;

// ======== Interfaces and their tables

/// Max interfaces a [`Stack`](crate::Stack) can hold.
///
/// Not a limit here, more can be added. Default: 2.
pub const IFACE_COUNT: usize = 2;

/// Max IP addresses an interface can hold.
///
/// This counts addresses from all sources: set by the application, learned from
/// DHCP or from SLAAC.
///
/// A limit. Here: 16, upstream: 4.
pub const IFACE_ADDR_COUNT: usize = 16;

/// Max routes the routing table can hold.
///
/// This counts routes from all sources: added by the application, learned from
/// DHCP or from router advertisements.
///
/// A limit. Here: 16, upstream: 4.
pub const ROUTE_COUNT: usize = 16;

/// Max multicast groups a [`Stack`](crate::Stack) can be joined to.
///
/// A limit. Here: 24, upstream: 8.
pub const MULTICAST_GROUP_COUNT: usize = 24;

/// Max advertised prefixes SLAAC tracks per interface.
///
/// A limit. Here: 8, upstream: 2.
pub const SLAAC_PREFIX_COUNT: usize = 8;

/// Max default routers SLAAC tracks per interface.
///
/// A limit. Here: 4, upstream: 2.
pub const SLAAC_ROUTER_COUNT: usize = 4;

/// Max DNS servers from router advertisements SLAAC tracks per interface.
///
/// RFC 8106 §5.3.1 recommends at least three.
pub const SLAAC_DNS_SERVER_COUNT: usize = 3;

// ======== Neighbors

/// Max neighbors the stack remembers, across all interfaces.
///
/// The cache holds the hardware address of each neighbor, learned from ARP or
/// NDISC. When it is full, learning a neighbor evicts another one.
///
/// Each entry also holds one packet for its neighbor while it is resolved, so
/// this bounds the packets waiting for resolution too.
///
/// A limit. Default: 8.
pub const NEIGHBOR_CACHE_COUNT: usize = 8;

// ======== Answers

/// Max answers per second to packets that anybody on the network can send: echo
/// replies, ICMP errors, ARP replies with neighbor advertisements, and TCP resets
/// each have this limit of their own. As many can go out in one burst.
///
/// A limit. Upstream has none.
pub const ANSWERS_PER_SECOND: u32 = 10;

// ======== Sockets

/// Max UDP sockets a [`Stack`](crate::Stack) can hold.
///
/// Not a limit here, more can be added. Default: 4.
pub const UDP_SOCKET_COUNT: usize = 4;

/// Max TCP sockets a [`Stack`](crate::Stack) can hold.
///
/// Not a limit here, more can be added. Default: 4.
pub const TCP_SOCKET_COUNT: usize = 4;

/// Max datagrams a UDP socket queues for receiving.
///
/// Datagrams arriving on a full queue are dropped.
///
/// A limit. Default: 4.
pub const UDP_RX_QUEUE_COUNT: usize = 4;

// ======== Reassembly

/// Max contiguous data ranges tracked while reassembling.
///
/// This is used both for TCP receive and for IP reassembly.
/// When the assembler is full, data that would need tracking one more range is dropped and has to be retransmitted.
///
/// A limit. Default: 4.
pub const ASSEMBLER_MAX_SEGMENT_COUNT: usize = 4;

// ======== DNS and DHCP

/// Max DNS queries in flight.
///
/// Not a limit here, more can be added. Default: 4.
pub const DNS_MAX_QUERY_COUNT: usize = 4;

/// Max addresses one DNS query returns.
///
/// Further addresses in the answer are ignored.
///
/// A limit. Default: 4.
pub const DNS_MAX_RESULT_COUNT: usize = 4;

/// Max DNS servers a `DnsClient` can be given.
///
/// A limit. Default: 4.
pub const DNS_MAX_SERVER_COUNT: usize = 4;

/// Longest DNS name that can be queried, in wire format, in bytes.
///
/// The wire format is one length byte per label plus the label itself, so a name
/// takes one byte more than its dotted form. 255 is the most the DNS protocol
/// allows.
///
/// A limit. Default: 255.
pub const DNS_MAX_NAME_SIZE: usize = 255;

/// Max DNS servers kept from a DHCP lease.
///
/// A limit. Default: 3.
pub const DHCP_MAX_DNS_SERVER_COUNT: usize = 3;
