/*! Low-level packet access and construction.

The `wire` module deals with the packet *representation*. It provides functions to extract
fields from sequences of octets, and to insert fields into sequences of octets. This
happens through the `Packet` family of structures, e.g. [EthernetFrame] or [Ipv4Packet].

[EthernetFrame]: struct.EthernetFrame.html
[Ipv4Packet]: struct.Ipv4Packet.html

The functions in the `wire` module are designed for use together with `-Cpanic=abort`.

The `Packet` family of data structures guarantees that, if the `Packet::check_len()` method
returned `Ok(())`, then no accessor or setter method will panic; however, the guarantee
provided by `Packet::check_len()` may no longer hold after changing certain fields,
which are listed in the documentation for the specific packet.

The `Packet::new_checked` method is a shorthand for a combination of `Packet::new_unchecked`
and `Packet::check_len`.
When parsing untrusted input, it is *necessary* to use `Packet::new_checked()`;
so long as the buffer is not modified, no accessor will fail.
When emitting output, though, it is *incorrect* to use `Packet::new_checked()`;
the length check is likely to succeed on a zeroed buffer, but fail on a buffer
filled with data from a previous packet, such as when reusing buffers, resulting
in nondeterministic panics with some network devices but not others.
The buffer length for emission is not calculated by the `Packet` layer.
*/

mod field {
    pub type Field = ::core::ops::Range<usize>;
    pub type Rest = ::core::ops::RangeFrom<usize>;
}

mod arp;
mod dhcpv4;
pub(crate) mod dns;
mod ethernet;
mod icmpv4;
mod icmpv6;
mod igmp;
pub(crate) mod ip;
pub(crate) mod ipv4;
pub(crate) mod ipv6;
mod ipv6ext;
mod mld;
mod ndisc;
mod ndiscoption;
mod parser;
mod tcp;
mod udp;

use core::fmt;

use crate::error::Malformed;
use crate::iface::Medium;

pub use self::ethernet::{
    Address as EthernetAddress, EtherType as EthernetProtocol, Frame as EthernetFrame,
    HEADER_LEN as ETHERNET_HEADER_LEN,
};

pub use self::arp::{
    BUFFER_LEN as ARP_BUFFER_LEN, Hardware as ArpHardware, Operation as ArpOperation, Packet as ArpPacket,
};

pub(crate) use self::dhcpv4::field as dhcpv4_field;
pub use self::dhcpv4::{
    CLIENT_PORT as DHCP_CLIENT_PORT, DhcpOption, Flags as DhcpFlags, HEADER_LEN as DHCP_HEADER_LEN,
    MAGIC_NUMBER as DHCP_MAGIC_NUMBER, MessageType as DhcpMessageType, OpCode as DhcpOpCode,
    OptionWriter as DhcpOptionWriter, Packet as DhcpPacket, SERVER_PORT as DHCP_SERVER_PORT,
};

pub use self::ip::checksum;
pub(crate) use self::ip::{AddrClass, scope as ip_scope};
pub use self::ip::{
    Address as IpAddr, Cidr as IpCidr, ListenSocketAddr, Protocol as IpProtocol, SocketAddr, Version as IpVersion,
};

pub use self::ipv4::{
    Address as Ipv4Addr, Cidr as Ipv4Cidr, FRAGMENT_PAYLOAD_ALIGNMENT as IPV4_FRAGMENT_PAYLOAD_ALIGNMENT,
    HEADER_LEN as IPV4_HEADER_LEN, MIN_MTU as IPV4_MIN_MTU, MULTICAST_ALL_ROUTERS as IPV4_MULTICAST_ALL_ROUTERS,
    MULTICAST_ALL_SYSTEMS as IPV4_MULTICAST_ALL_SYSTEMS, Packet as Ipv4Packet,
};

pub(crate) use self::ipv4::AddressExt as Ipv4AddrExt;

pub(crate) use self::ipv6::AddressExt as Ipv6AddrExt;
pub use self::ipv6::{
    Address as Ipv6Addr, Cidr as Ipv6Cidr, HEADER_LEN as IPV6_HEADER_LEN,
    LINK_LOCAL_ALL_MLDV2_ROUTERS as IPV6_LINK_LOCAL_ALL_MLDV2_ROUTERS,
    LINK_LOCAL_ALL_NODES as IPV6_LINK_LOCAL_ALL_NODES, LINK_LOCAL_ALL_ROUTERS as IPV6_LINK_LOCAL_ALL_ROUTERS,
    MIN_MTU as IPV6_MIN_MTU, Packet as Ipv6Packet,
};

pub use self::ipv6ext::{
    ExtHeader as Ipv6ExtHeader, OptionFailureAction as Ipv6OptionFailureAction, OptionType as Ipv6OptionType,
    OptionsIter as Ipv6OptionsIter, RouterAlert as Ipv6RouterAlert,
};

pub use self::icmpv4::{
    DstUnreachable as Icmpv4DstUnreachable, Message as Icmpv4Message, Packet as Icmpv4Packet,
    ParamProblem as Icmpv4ParamProblem, Redirect as Icmpv4Redirect, TimeExceeded as Icmpv4TimeExceeded,
};

pub use self::icmpv6::{
    DstUnreachable as Icmpv6DstUnreachable, Message as Icmpv6Message, Packet as Icmpv6Packet,
    ParamProblem as Icmpv6ParamProblem, TimeExceeded as Icmpv6TimeExceeded,
};

pub use self::igmp::{BUFFER_LEN as IGMP_BUFFER_LEN, IgmpVersion, Message as IgmpMessage, Packet as IgmpPacket};

pub use self::mld::{
    ADDRESS_RECORD_LEN as MLD_ADDRESS_RECORD_LEN, AddressRecord as MldAddressRecord, RecordType as MldRecordType,
};

pub use self::ndisc::{NeighborFlags as NdiscNeighborFlags, RouterFlags as NdiscRouterFlags};

pub use self::ndiscoption::{
    NdiscOption, NdiscOptions, PrefixInfoFlags as NdiscPrefixInfoFlags, PrefixInformation as NdiscPrefixInformation,
    Type as NdiscOptionType,
};

pub(crate) use self::tcp::field as tcp_field;
pub use self::tcp::{
    Control as TcpControl, HEADER_LEN as TCP_HEADER_LEN, Packet as TcpPacket, SeqNumber as TcpSeqNumber, TcpOption,
};

pub use self::udp::{HEADER_LEN as UDP_HEADER_LEN, Packet as UdpPacket};

pub use self::dns::{
    Flags as DnsFlags, HEADER_LEN as DNS_HEADER_LEN, Opcode as DnsOpcode, Packet as DnsPacket, Question as DnsQuestion,
    Rcode as DnsRcode, Record as DnsRecord, RecordData as DnsRecordData, Type as DnsType,
};

/// A hardware (link-layer) address.
///
/// Which variants exist depends on the enabled `medium-*` features. In a build
/// that only drives [`Medium::Ip`] interfaces this type has a single variant and
/// takes up no space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HardwareAddress {
    /// An Ethernet (MAC) address. Requires the `medium-ethernet` feature.
    Ethernet(EthernetAddress),
    /// No address, for interfaces that send and receive bare IP packets.
    /// Requires the `medium-ip` feature.
    Ip,
}

impl HardwareAddress {
    /// The medium this kind of address belongs to.
    pub const fn medium(&self) -> Medium {
        match self {
            HardwareAddress::Ethernet(_) => Medium::Ethernet,
            HardwareAddress::Ip => Medium::Ip,
        }
    }

    /// The address as bytes. Empty for [`Ip`](Self::Ip).
    pub const fn as_bytes(&self) -> &[u8] {
        match self {
            HardwareAddress::Ethernet(addr) => addr.as_bytes(),
            HardwareAddress::Ip => &[],
        }
    }

    /// Query whether the address is an unicast address.
    ///
    /// `false` for [`Ip`](Self::Ip).
    pub fn is_unicast(&self) -> bool {
        match self {
            HardwareAddress::Ethernet(addr) => addr.is_unicast(),
            HardwareAddress::Ip => false,
        }
    }

    /// Query whether the address is the broadcast address of its medium.
    ///
    /// `false` for [`Ip`](Self::Ip).
    pub fn is_broadcast(&self) -> bool {
        match self {
            HardwareAddress::Ethernet(addr) => addr.is_broadcast(),
            HardwareAddress::Ip => false,
        }
    }

    /// Convert the address to a modified EUI-64 interface identifier.
    ///
    /// `None` for [`Ip`](Self::Ip), and for a short or absent 802.15.4 address.
    pub fn as_eui_64(&self) -> Option<[u8; 8]> {
        match self {
            HardwareAddress::Ethernet(addr) => Some(addr.as_eui_64()),
            HardwareAddress::Ip => None,
        }
    }

    /// The Ethernet address, or `None` if this is not one.
    pub const fn ethernet(&self) -> Option<EthernetAddress> {
        match self {
            HardwareAddress::Ethernet(addr) => Some(*addr),
            #[allow(unreachable_patterns)]
            _ => None,
        }
    }

    pub(crate) fn ethernet_or_panic(&self) -> EthernetAddress {
        match self {
            HardwareAddress::Ethernet(addr) => *addr,
            #[allow(unreachable_patterns)]
            _ => panic!("hardware address is not an Ethernet address"),
        }
    }

    /// Convert to the address type drivers report, [`crate::driver::HardwareAddress`].
    ///
    /// Returns `None` for an IEEE 802.15.4 address that is not an extended
    /// address: drivers report extended addresses only.
    pub fn to_driver(&self) -> Option<crate::driver::HardwareAddress> {
        match self {
            HardwareAddress::Ethernet(addr) => Some(crate::driver::HardwareAddress::Ethernet(addr.0)),
            HardwareAddress::Ip => Some(crate::driver::HardwareAddress::Ip),
        }
    }

    /// Convert from the address type drivers report, [`crate::driver::HardwareAddress`].
    ///
    /// Returns `None` if the build does not have the `medium-*` feature the
    /// address kind belongs to.
    pub fn from_driver(addr: crate::driver::HardwareAddress) -> Option<Self> {
        match addr {
            crate::driver::HardwareAddress::Ethernet(bytes) => Some(HardwareAddress::Ethernet(EthernetAddress(bytes))),
            crate::driver::HardwareAddress::Ip => Some(HardwareAddress::Ip),
            #[allow(unreachable_patterns)]
            _ => None,
        }
    }
}

impl fmt::Display for HardwareAddress {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            HardwareAddress::Ethernet(addr) => write!(f, "{addr}"),
            HardwareAddress::Ip => write!(f, "none"),
        }
    }
}

impl From<EthernetAddress> for HardwareAddress {
    fn from(addr: EthernetAddress) -> Self {
        HardwareAddress::Ethernet(addr)
    }
}

/// The longest hardware address of any enabled medium: 8 with
/// `medium-ieee802154`, 6 otherwise.
pub const MAX_HARDWARE_ADDRESS_LEN: usize = 6;

/// Unparsed hardware address.
///
/// Used to make NDISC parsing agnostic of the hardware medium in use.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct RawHardwareAddress {
    len: u8,
    data: [u8; MAX_HARDWARE_ADDRESS_LEN],
}

impl RawHardwareAddress {
    /// Create a new `RawHardwareAddress` from a byte slice.
    ///
    /// # Panics
    /// Panics if `addr.len() > MAX_HARDWARE_ADDRESS_LEN`.
    pub fn from_bytes(addr: &[u8]) -> Self {
        let mut data = [0u8; MAX_HARDWARE_ADDRESS_LEN];
        data[..addr.len()].copy_from_slice(addr);

        Self {
            len: addr.len() as u8,
            data,
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.data[..self.len as usize]
    }

    pub const fn len(&self) -> usize {
        self.len as usize
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Parse the address as an address of the given medium.
    ///
    /// # Errors
    /// - `Malformed`: if the length is wrong for the medium: 6 bytes for Ethernet,
    ///   8 (an extended address) for IEEE 802.15.4, or if the medium has no
    ///   addresses.
    pub fn parse(&self, medium: Medium) -> Result<HardwareAddress, Malformed> {
        match medium {
            Medium::Ethernet => {
                if self.len() != 6 {
                    return Err(Malformed);
                }
                Ok(HardwareAddress::Ethernet(EthernetAddress::from_bytes(self.as_bytes())))
            }
            Medium::Ip => Err(Malformed),
        }
    }
}

impl core::fmt::Display for RawHardwareAddress {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        for (i, &b) in self.as_bytes().iter().enumerate() {
            if i != 0 {
                write!(f, ":")?;
            }
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

impl From<EthernetAddress> for RawHardwareAddress {
    fn from(addr: EthernetAddress) -> Self {
        Self::from_bytes(addr.as_bytes())
    }
}

impl From<HardwareAddress> for RawHardwareAddress {
    fn from(addr: HardwareAddress) -> Self {
        Self::from_bytes(addr.as_bytes())
    }
}

#[cfg(test)]
mod test {
    #[allow(unused_imports)]
    use super::*;

    #[test]
    fn test_parse_hardware_address_ethernet() {
        let parse = |bytes: &[u8]| RawHardwareAddress::from_bytes(bytes).parse(Medium::Ethernet);
        assert_eq!(
            parse(&[0u8; 6]),
            Ok(HardwareAddress::Ethernet(EthernetAddress([0, 0, 0, 0, 0, 0])))
        );
        assert_eq!(parse(&[1u8; 5]), Err(Malformed));
        // A 7-byte address only fits `RawHardwareAddress` with `medium-ieee802154`.
    }
}
