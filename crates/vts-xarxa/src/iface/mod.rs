//! Network interfaces.
//!
//! An interface is a [`Driver`] added to a [`Stack`], together with its
//! configuration.
//!
//! Interfaces can be configured manually, or automatically with [`dhcpv4`] or [`slaac`].
//!

pub(crate) mod dad;
pub mod dhcpv4;
pub mod slaac;

pub use crate::multicast::MulticastError;

use crate::config::{IFACE_ADDR_COUNT, IFACE_COUNT};
use crate::driver::{Capabilities, ChecksumCapabilities, Driver, LinkState};
use crate::error::Full;
use crate::stack::Blocked;
use crate::stack::{DstKind, Stack, StackInner};
use crate::storage::{MaybeBox, Slab, Vec};
use crate::time::{Clock, Instant};
use crate::wire::*;

define_handle! {
    /// A handle to an interface added to a [`Stack`].
    IfaceHandle(crate::config::iface_index)
}

/// Error returned by [`Stack::add_iface`] and [`Stack::add_iface_borrowed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddIfaceError {
    /// The stack has no room for another interface. Never here: interfaces have
    /// no limit.
    Full,
    /// The build has no `medium-*` feature for the device's medium.
    UnsupportedMedium,
    /// The hardware address the device reports is not of the kind its medium
    /// uses.
    HardwareAddrMismatch,
    /// The pool's buffers are too small for the device. What is left of a buffer
    /// after the device's [`tx_headroom`](Capabilities::tx_headroom) and the link
    /// header must hold:
    /// - 114 bytes, room for the largest headers the stack writes.
    /// - 576 bytes on Ethernet, with the `dhcpv4` or `dhcpv4-server` feature.
    ///   That is the largest DHCP message.
    BufferTooSmall,
}

impl From<Full> for AddIfaceError {
    fn from(_: Full) -> Self {
        AddIfaceError::Full
    }
}

impl core::fmt::Display for AddIfaceError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            AddIfaceError::Full => f.write_str("full"),
            AddIfaceError::UnsupportedMedium => f.write_str("unsupported medium"),
            AddIfaceError::HardwareAddrMismatch => f.write_str("hardware address does not match the medium"),
            AddIfaceError::BufferTooSmall => f.write_str("pool buffers too small for the device"),
        }
    }
}

impl core::error::Error for AddIfaceError {}

/// Error returned by [`Iface::add_ip_addr`] and [`Iface::set_ip_addrs`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddrError {
    /// The address can't name this host: it is unspecified, multicast, a
    /// broadcast address, a loopback address, in `0.0.0.0/8` or `240.0.0.0/4`,
    /// or the network or broadcast address of its own subnet (for IPv4 prefixes
    /// shorter than /31).
    NotUnicast,
    /// The interface has no room for another address. The limit is [`IFACE_ADDR_COUNT`].
    Full,
}

/// Check that an address can be assigned to an interface: it is unicast, and not
/// the network or broadcast address of its own subnet. /31 and /32 subnets have
/// neither (RFC 3021).
#[inline(never)] // helps code size
fn check_assignable(cidr: &IpCidr) -> Result<(), AddrError> {
    let ok = cidr.address().is_unicast()
        && match cidr {
            IpCidr::V4(cidr) => {
                cidr.prefix_len() >= 31 || {
                    let host_mask = u32::MAX >> cidr.prefix_len();
                    let host = cidr.address().to_bits() & host_mask;
                    host != 0 && host != host_mask
                }
            }
            IpCidr::V6(_) => true,
        };
    if ok { Ok(()) } else { Err(AddrError::NotUnicast) }
}

impl From<Full> for AddrError {
    fn from(_: Full) -> Self {
        AddrError::Full
    }
}

impl core::fmt::Display for AddrError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            AddrError::NotUnicast => f.write_str("not unicast"),
            AddrError::Full => f.write_str("full"),
        }
    }
}

impl core::error::Error for AddrError {}

/// The interface's medium can not do this.
///
/// Returned by [`Iface::set_hardware_addr`] when the address is of another
/// medium's kind, and by the methods that turn on an address
/// autoconfiguration the medium does not support.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediumMismatch;

impl core::fmt::Display for MediumMismatch {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("medium mismatch")
    }
}

impl core::error::Error for MediumMismatch {}

/// Type of medium of an interface.
///
/// This is the stack's own medium type: which variants exist depends on the
/// enabled `medium-*` features. Drivers report the feature-independent
/// [`crate::driver::Medium`] instead; the stack converts when the interface is
/// added, and rejects media the build does not support.
#[derive(Debug, Eq, PartialEq, Copy, Clone)]
pub enum Medium {
    /// Ethernet medium. Devices of this type send and receive Ethernet frames.
    Ethernet,

    /// IP medium. Devices of this type send and receive IP frames, without an
    /// Ethernet header. MAC addresses are not used.
    Ip,
}

impl From<Medium> for crate::driver::Medium {
    fn from(medium: Medium) -> Self {
        match medium {
            Medium::Ethernet => crate::driver::Medium::Ethernet,
            Medium::Ip => crate::driver::Medium::Ip,
        }
    }
}

impl Medium {
    /// The stack's own medium for the one a driver reports, or `None` if the
    /// build does not have its `medium-*` feature.
    pub(crate) fn from_driver(medium: crate::driver::Medium) -> Option<Self> {
        match medium {
            crate::driver::Medium::Ethernet => Some(Medium::Ethernet),
            crate::driver::Medium::Ip => Some(Medium::Ip),
            _ => None,
        }
    }
}

/// Where an interface address came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AddrOrigin {
    /// Assigned by the application.
    Manual,
    /// Learned from a DHCPv4 lease.
    Dhcpv4,
    /// The IPv6 link-local address the stack derives from the hardware address.
    LinkLocal,
    /// Formed by SLAAC from a router-advertised prefix.
    Slaac,
}

/// Whether an address is in use yet (RFC 4862 section 5.4).
///
/// Only an [`Assigned`](Self::Assigned) address is one of the interface's own:
/// nothing is sent from or received at the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AddrState {
    /// In use.
    Assigned,
    /// Tentative: duplicate address detection has yet to start.
    New,
    /// Tentative: the random delay before the first message.
    Waiting(Instant),
    /// Tentative: the probe is due, after the report for the solicited-node group.
    Due,
    /// Tentative: the probe is out, and the address is ours if nobody has objected
    /// by then.
    Probed(Instant),
    /// Another host has this address. It stays unused.
    Duplicate,
}

/// An IP address of an interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct IfaceAddr {
    /// The address and its prefix.
    pub cidr: IpCidr,
    /// Where the address came from.
    pub origin: AddrOrigin,
    /// Whether the address is preferred or deprecated (RFC 4862 section 5.5.4).
    ///
    /// Only SLAAC sets anything but [`Preferred::Always`]: a router advertises a
    /// preferred lifetime alongside the valid one, and shortens it to zero to
    /// signal that a prefix is on its way out while addresses formed from it
    /// still work.
    pub preferred: Preferred,
    /// Whether the address is in use yet.
    pub state: AddrState,
}

/// Whether an address is preferred, or deprecated.
///
/// A deprecated address keeps working for connections that already use it,
/// but is avoided when a source address is chosen for a new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preferred {
    /// Preferred for as long as it is assigned.
    Always,
    /// Preferred until this instant, deprecated after it.
    Until(Instant),
    /// Deprecated.
    Never,
}

impl IfaceAddr {
    /// An address assigned by the application.
    pub(crate) const fn manual(cidr: IpCidr) -> Self {
        Self {
            cidr,
            origin: AddrOrigin::Manual,
            preferred: Preferred::Always,
            state: AddrState::Assigned,
        }
    }

    /// Whether the address is preferred, i.e. not deprecated.
    ///
    /// [`Stack::poll`](crate::Stack::poll) turns [`Preferred::Until`] into
    /// [`Preferred::Never`] once the instant has passed.
    pub fn is_preferred(&self) -> bool {
        !matches!(self.preferred, Preferred::Never)
    }

    /// Whether the address is in use: neither tentative nor a duplicate.
    pub fn is_assigned(&self) -> bool {
        self.state == AddrState::Assigned
    }

    /// Whether duplicate address detection still runs.
    pub fn is_tentative(&self) -> bool {
        !matches!(self.state, AddrState::Assigned | AddrState::Duplicate)
    }
}

/// Deprecate the addresses whose preferred lifetime ran out, and count the others
/// toward the next deadline.
///
/// The poll calls this at its start, before anything in it picks a source
/// address, and at its end, after everything that can refresh a lifetime. Only
/// the end call's deadline counts.
pub(crate) fn expire_preferred(addrs: &mut [IfaceAddr], clock: &mut Clock) {
    for addr in addrs {
        if let Preferred::Until(until) = addr.preferred
            && clock.expired(until)
        {
            addr.preferred = Preferred::Never;
        }
    }
}

/// The IPv6 link-local address derived from a hardware address (RFC 4291 §2.5.1,
/// modified EUI-64; RFC 4944 §6 for an extended 802.15.4 address).
pub(crate) fn link_local_addr(hardware_addr: HardwareAddress) -> Option<IfaceAddr> {
    let mut bytes = [0u8; 16];
    bytes[0] = 0xfe;
    bytes[1] = 0x80;
    bytes[8..].copy_from_slice(&hardware_addr.as_eui_64()?);
    Some(IfaceAddr {
        cidr: IpCidr::new(Ipv6Addr::from(bytes).into(), 64),
        origin: AddrOrigin::LinkLocal,
        preferred: Preferred::Always,
        state: AddrState::Assigned,
    })
}

/// The IP-layer MTU of a device: its MTU minus the Ethernet header on Ethernet
/// mediums. Not yet capped by the packet buffer size.
pub(crate) fn ip_mtu(medium: Medium, caps: &Capabilities) -> usize {
    match medium {
        Medium::Ethernet => caps.max_transmission_unit - ETHERNET_HEADER_LEN,
        Medium::Ip => caps.max_transmission_unit,
    }
}

/// The bytes the link layer puts in front of an IP packet on a medium.
///
/// Zero on IEEE 802.15.4: its MAC header has no fixed length, and the 6LoWPAN
/// compression in front of it usually frees more room than it takes, so it is
/// made room for when the packet is compressed.
pub(crate) fn link_header_len(medium: Medium) -> usize {
    match medium {
        Medium::Ethernet => ETHERNET_HEADER_LEN,
        Medium::Ip => 0,
    }
}

/// The least room a packet buffer must leave for an IP packet on a medium, after
/// the headroom in front of it. See [`AddIfaceError::BufferTooSmall`].
pub(crate) fn min_ip_room(medium: Medium) -> usize {
    // The largest headers the stack writes in front of a payload fit the smallest
    // buffers a pool can have, after an Ethernet header.
    let min = crate::pool::MIN_BUF_CAPACITY - ETHERNET_HEADER_LEN;
    // DHCP messages can be up to 576 bytes long, the IPv4 minimum MTU (RFC 2131 §2).
    // DHCP only runs on Ethernet.
    if medium == Medium::Ethernet {
        return min.max(IPV4_MIN_MTU);
    }
    let _ = medium;
    min
}

/// An interface added to the stack, with its configuration.
pub(crate) struct IfaceState<'d> {
    pub(crate) handle: IfaceHandle,
    pub(crate) driver: MaybeBox<'d, dyn Driver + 'd>,
    /// The driver's medium, converted and checked when the interface is added.
    pub(crate) medium: Medium,
    /// The driver's capabilities, read when the interface is added.
    pub(crate) caps: Capabilities,
    /// The interface's IP-layer MTU, worked out when the interface is added: the
    /// device MTU minus the link-layer header, capped by what a packet buffer can
    /// carry after `ip_headroom`.
    pub(crate) ip_mtu: usize,
    /// The headroom an IP packet needs to go out of this interface: the driver's
    /// `tx_headroom` plus the link-layer header.
    pub(crate) ip_headroom: usize,
    pub(crate) hardware_addr: HardwareAddress,
    pub(crate) ip_addrs: Vec<IfaceAddr, IFACE_ADDR_COUNT>,
    /// Bumped whenever the interface's addresses or routes change.
    pub(crate) config_generation: u32,
    pub(crate) dhcpv4: Option<self::dhcpv4::Client>,
    pub(crate) slaac: Option<self::slaac::Slaac>,
    /// Duplicate address detection.
    pub(crate) dad: self::dad::Dad,
    /// Link state at the previous poll, for spotting a change.
    pub(crate) last_link_state: crate::driver::LinkState,
    /// Whether the driver is starved, as it last said. Counted in the stack's
    /// [`Buffers`](crate::buffers::Buffers), only change it through them.
    pub(crate) rx_starved: bool,
    pub(crate) multicast: crate::multicast::State,
}

/// An interface borrowed from a [`Stack`], returned by [`Stack::iface`].
pub struct Iface<'a, 'd> {
    pub(crate) inner: &'a mut StackInner,
    pub(crate) ifaces: &'a mut Slab<IfaceState<'d>, IFACE_COUNT>,
    pub(crate) index: usize,
}

impl<'d> Iface<'_, 'd> {
    #[inline]
    pub(crate) fn state(&self) -> &IfaceState<'d> {
        self.ifaces.get(self.index)
    }

    #[inline]
    pub(crate) fn state_mut(&mut self) -> &mut IfaceState<'d> {
        self.ifaces.get_mut(self.index)
    }

    /// The capabilities reported by the device.
    pub fn capabilities(&self) -> Capabilities {
        self.state().caps.clone()
    }

    /// The interface's driver.
    pub fn driver_mut(&mut self) -> &mut dyn Driver {
        &mut *self.state_mut().driver
    }

    /// The link state reported by the device.
    pub fn link_state(&mut self) -> LinkState {
        self.state_mut().driver.link_state()
    }

    /// The interface's IP-layer MTU: the device MTU minus the link-layer header,
    /// clamped to what a [`DriverBuf`](crate::driver::DriverBuf) can carry after
    /// the device's [`tx_headroom`](Capabilities::tx_headroom) and the link-layer
    /// header.
    pub fn ip_mtu(&self) -> usize {
        self.state().ip_mtu
    }

    /// The hardware address of the interface.
    ///
    /// Initially the address the device reported when the interface was added.
    /// [`set_hardware_addr`](Self::set_hardware_addr) overrides it.
    pub fn hardware_addr(&self) -> HardwareAddress {
        self.state().hardware_addr
    }

    /// Set the hardware address of the interface.
    ///
    /// The stack starts using it for the frames it sends and for ingress filtering
    /// immediately. It does not announce the change on the link, so peers keep the
    /// old address in their neighbor caches until it expires. Send a gratuitous ARP
    /// or unsolicited neighbor advertisement from a raw socket if that matters.
    ///
    /// An IEEE 802.15.4 interface must use an extended address. A short address
    /// is accepted, but the stack can not put it in NDISC link-layer address
    /// options, so neighbor discovery does not work with one.
    ///
    /// # Errors
    /// - `MediumMismatch`: if the address is not of the kind the interface's
    ///   medium uses. The interface is left unchanged.
    pub fn set_hardware_addr(&mut self, addr: HardwareAddress) -> Result<(), MediumMismatch> {
        if addr.medium() != self.state().medium() {
            return Err(MediumMismatch);
        }
        self.state_mut().hardware_addr = addr;
        {
            let had = self.state_mut().remove_ip_addrs(AddrOrigin::LinkLocal);
            if let Some(mut ll) = link_local_addr(addr) {
                if self.state().dad.on {
                    ll.state = AddrState::New;
                }
                if self.state_mut().ip_addrs.push(ll).is_err() {
                    warn!("iface: address table full, link-local address not assigned");
                }
                self.invalidate();
            } else if had {
                self.invalidate();
            }
        }
        Ok(())
    }

    /// The IP addresses of the interface, with their origin. With duplicate address
    /// detection some may not be in use, see [`IfaceAddr::state`].
    pub fn ip_addrs(&self) -> &[IfaceAddr] {
        &self.state().ip_addrs
    }

    /// Check whether the given address is assigned to the interface.
    pub fn has_ip_addr(&self, addr: impl Into<IpAddr>) -> bool {
        self.state().has_ip_addr(addr.into())
    }

    /// Assign an IP address to the interface.
    ///
    /// If the same address is already assigned, its prefix is updated and the
    /// previous CIDR returned. Otherwise the address is appended and `None` is
    /// returned. Source address selection prefers the first address matching the
    /// destination's subnet, so ordering only matters between addresses of the same
    /// subnet.
    ///
    /// # Errors
    /// - `NotUnicast`: if the address can't name this host. See
    ///   [`AddrError::NotUnicast`].
    /// - `Full`: if the interface has no room for another address. The limit is [`IFACE_ADDR_COUNT`].
    pub fn add_ip_addr(&mut self, cidr: IpCidr) -> Result<Option<IpCidr>, AddrError> {
        check_assignable(&cidr)?;

        let ip_addrs = &mut self.state_mut().ip_addrs;
        match ip_addrs.iter().position(|old| old.cidr.address() == cidr.address()) {
            Some(index) if ip_addrs[index].cidr == cidr => Ok(Some(cidr)),
            Some(index) => {
                let old = core::mem::replace(&mut ip_addrs[index], IfaceAddr::manual(cidr));
                self.invalidate();
                Ok(Some(old.cidr))
            }
            None => {
                ip_addrs.push(IfaceAddr::manual(cidr)).map_err(|_| AddrError::Full)?;
                self.state_mut().config_changed();
                Ok(None)
            }
        }
    }

    /// Unassign an IP address from the interface, returning the CIDR it was
    /// assigned with, or `None` if it was not assigned.
    pub fn remove_ip_addr(&mut self, addr: impl Into<IpAddr>) -> Option<IpCidr> {
        let addr = addr.into();
        let ip_addrs = &mut self.state_mut().ip_addrs;
        let index = ip_addrs.iter().position(|a| a.cidr.address() == addr)?;
        let removed = ip_addrs.remove(index);
        self.invalidate();
        Some(removed.cidr)
    }

    /// Replace the interface's entire set of IP addresses.
    ///
    /// Equivalent to removing every address and adding the given ones. The
    /// automatic IPv6 link-local address is kept.
    ///
    /// On error the interface is left unchanged.
    ///
    /// # Errors
    /// - `NotUnicast`: if any of the addresses can't name this host. See
    ///   [`AddrError::NotUnicast`].
    /// - `Full`: if the addresses do not fit. The limit is [`IFACE_ADDR_COUNT`].
    pub fn set_ip_addrs(&mut self, new_addrs: impl IntoIterator<Item = IpCidr>) -> Result<(), AddrError> {
        #[allow(unused_mut)]
        let mut addrs: Vec<IfaceAddr, IFACE_ADDR_COUNT> = Vec::new();
        for cidr in new_addrs {
            check_assignable(&cidr)?;
            addrs.push(IfaceAddr::manual(cidr)).map_err(|_| AddrError::Full)?;
        }
        for a in self.state().ip_addrs.iter() {
            if a.origin == AddrOrigin::LinkLocal && !addrs.iter().any(|n| n.cidr.address() == a.cidr.address()) {
                addrs.push(*a).map_err(|_| AddrError::Full)?;
            }
        }

        let ip_addrs = &mut self.state_mut().ip_addrs;
        if *ip_addrs == addrs {
            return Ok(());
        }
        *ip_addrs = addrs;
        self.invalidate();
        Ok(())
    }

    /// Purge state associated to this interface.
    fn invalidate(&mut self) {
        let handle = IfaceHandle::new(self.index);
        self.inner.purge_iface_link_state(handle);
        self.state_mut().config_changed();
    }

    /// A counter that goes up every time the interface's configuration changes
    /// for any reason (manual changes, DHCP, SLAAC)
    ///
    /// Compare it with a saved value to find out whether anything changed since.
    pub fn config_generation(&self) -> u32 {
        self.state().config_generation
    }

    /// Turn the DHCPv4 client on, with the given configuration, or off with `None`.
    ///
    /// While on, the client runs from [`Stack::poll`]. When it gets a lease the
    /// leased address and the default route via the leased router are installed on
    /// the interface, and removed again when the lease is lost or the client is
    /// turned off. Turning it on when it is already on restarts it with the new
    /// configuration.
    ///
    /// # Errors
    /// - `MediumMismatch`: if the interface is not an Ethernet interface.
    pub fn set_dhcpv4(&mut self, config: Option<self::dhcpv4::DhcpConfig>) -> Result<(), MediumMismatch> {
        if !matches!(self.state().hardware_addr, HardwareAddress::Ethernet(_)) {
            return Err(MediumMismatch);
        }
        let Iface { inner, ifaces, index } = self;
        let iface = ifaces.get_mut(*index);
        iface.dhcpv4_reset(inner);
        iface.dhcpv4 = config.map(self::dhcpv4::Client::new);
        Ok(())
    }

    /// Turn IPv6 stateless address autoconfiguration on, with the given
    /// configuration, or off with `None`.
    ///
    /// While on, the stack sends router solicitations from [`Stack::poll`]. Every
    /// prefix a router advertises for autoconfiguration becomes an address on the
    /// interface (the prefix plus the EUI-64 of the hardware address), and every
    /// advertising router becomes a default route. Both are removed when their
    /// lifetime runs out or when SLAAC is turned off. Turning it on when it is
    /// already on restarts it.
    ///
    /// # Errors
    /// - `MediumMismatch`: if the interface is not an Ethernet or IEEE 802.15.4
    ///   interface.
    pub fn set_slaac(&mut self, config: Option<self::slaac::SlaacConfig>) -> Result<(), MediumMismatch> {
        if !self.state().has_link_layer() {
            return Err(MediumMismatch);
        }
        let Iface { inner, ifaces, index } = self;
        let iface = ifaces.get_mut(*index);
        iface.slaac_reset(inner);
        iface.slaac = config.map(self::slaac::Slaac::new);
        Ok(())
    }

    /// Solicit routers again, keeping the addresses and routes already configured.
    ///
    /// [`Stack::poll`] does this when the link comes back up; call it directly for a
    /// driver that cannot report link state. Does nothing if SLAAC is off.
    pub fn restart_slaac(&mut self) {
        if let Some(slaac) = self.state_mut().slaac.as_mut() {
            slaac.restart();
        }
    }

    /// What SLAAC has learned from the routers on the link, or `None` if SLAAC is off.
    pub fn slaac(&self) -> Option<&self::slaac::SlaacState> {
        self.state().slaac.as_ref().map(|s| s.state())
    }

    /// The DNS servers the routers on the link advertise (RFC 8106).
    pub fn slaac_dns_servers(&self) -> impl Iterator<Item = Ipv6Addr> + '_ {
        self.state().slaac.iter().flat_map(|s| s.dns_servers())
    }

    /// Turn duplicate address detection (RFC 4862 section 5.4) on or off.
    ///
    /// While on, the link-local address and those from SLAAC are used only after
    /// nobody on the link has claimed them for a second, and are checked again when
    /// the link comes back up. If the link-local address is taken, so is the hardware
    /// address in all likelihood, and none of them is used.
    ///
    /// Addresses assigned by the application are not checked.
    pub fn set_dad(&mut self, on: bool) {
        self.state_mut().dad.on = on;
        self.state_mut().dad_restart();
        self.invalidate();
    }

    /// The lease the DHCPv4 client currently holds, if any.
    pub fn dhcpv4_lease(&self) -> Option<&self::dhcpv4::DhcpLease> {
        self.state().dhcpv4.as_ref().and_then(|client| client.lease())
    }

    /// Drop the DHCPv4 lease, if any, and look for a server again.
    ///
    /// [`Stack::poll`] does this when the link comes back up; call it directly for a
    /// driver that cannot report link state. Does nothing if the client is off.
    pub fn restart_dhcpv4(&mut self) {
        let Iface { inner, ifaces, index } = self;
        ifaces.get_mut(*index).dhcpv4_reset(inner);
    }
}

/// Iterator over the interfaces of a [`Stack`], returned by [`Stack::ifaces`].
///
/// Each item borrows the stack, so only one can exist at a time. That is why this is
/// not an [`Iterator`] and cannot be used in a `for` loop. Use `while let`:
///
/// ```no_run
/// # use xarxa::Stack;
/// # fn f(stack: &mut Stack) {
/// let mut iter = stack.ifaces();
/// while let Some((handle, item)) = iter.next() {
///     let _ = (handle, item.hardware_addr());
/// }
/// # }
/// ```
pub struct IfaceIter<'a, 'd> {
    pub(crate) stack: &'a mut Stack<'d>,
    pub(crate) next: usize,
}

impl<'d> IfaceIter<'_, 'd> {
    /// Get the next interface, with its handle.
    ///
    /// Returns `None` when there are no more.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<(IfaceHandle, Iface<'_, 'd>)> {
        let index = self.stack.ifaces.next_occupied(self.next)?;
        self.next = index + 1;
        let handle = IfaceHandle::new(index);
        Some((handle, self.stack.iface(handle)))
    }
}

impl IfaceState<'_> {
    /// The interface's medium.
    #[allow(dead_code)]
    pub(crate) fn medium(&self) -> Medium {
        self.medium
    }

    /// Which checksums the device computes and verifies itself, so the stack
    /// doesn't do it in software.
    #[allow(dead_code)] // unused depending on which protocols are enabled
    pub(crate) fn checksum_caps(&self) -> ChecksumCapabilities {
        self.caps.checksum
    }

    /// Whether the interface's medium has link-layer addresses, and so does
    /// neighbor discovery (Ethernet and IEEE 802.15.4).
    #[allow(dead_code)]
    pub(crate) fn has_link_layer(&self) -> bool {
        match self.medium() {
            Medium::Ethernet => true,
            Medium::Ip => false,
        }
    }

    /// The interface's Ethernet address.
    ///
    /// Panics on a non-Ethernet interface; only the Ethernet paths call it, and
    /// `add_iface` checks the address matches the medium.
    pub(crate) fn ethernet_addr(&self) -> EthernetAddress {
        self.hardware_addr.ethernet_or_panic()
    }

    /// Note that the interface's configuration changed: bump the generation and
    /// wake whoever is waiting for it.
    ///
    /// Also keeps the solicited-node multicast groups in step with the addresses,
    /// since every address change passes through here.
    pub(crate) fn config_changed(&mut self) {
        if self.has_link_layer() {
            self.update_solicited_node_groups();
        }
        self.sync_multicast_filter();
        self.config_generation = self.config_generation.wrapping_add(1);
    }

    /// Whether the device can take one more frame right now.
    pub(crate) fn can_transmit(&mut self) -> bool {
        self.driver.can_transmit()
    }

    /// Whether a new packet can be handed to the interface right now.
    ///
    /// Unlike [`can_transmit`](Self::can_transmit), this refuses while the
    /// fragments of a packet are still going out: they have first claim on the
    /// device, and a new packet would take their room, or need the fragmenter
    /// itself. The new packet then waits for what the fragments wait for. They
    /// only stop for a full device or an empty pool, so with room in the device
    /// it is the pool, and whoever holds the packet back has to retry on its own.
    /// The device is asked first either way, so a full one wakes the poll task
    /// once it has room.
    pub(crate) fn can_transmit_new_packet(&mut self) -> Result<(), Blocked> {
        if !self.can_transmit() {
            return Err(Blocked::DeviceBusy);
        }
        Ok(())
    }

    /// The assigned addresses, without their origin.
    pub(crate) fn cidrs(&self) -> impl Iterator<Item = &IpCidr> + '_ {
        self.ip_addrs.iter().filter(|a| a.is_assigned()).map(|a| &a.cidr)
    }

    /// The IPv6 addresses whose solicited-node group the interface listens to: the
    /// tentative ones too, to hear from others that have them.
    pub(crate) fn solicited_addrs(&self) -> impl Iterator<Item = Ipv6Addr> + '_ {
        self.ip_addrs.iter().filter_map(|a| match a.cidr {
            IpCidr::V6(cidr) if a.state != AddrState::Duplicate => Some(cidr.address()),
            _ => None,
        })
    }

    /// Remove every address of the given origin, returning whether there was one.
    pub(crate) fn remove_ip_addrs(&mut self, origin: AddrOrigin) -> bool {
        let before = self.ip_addrs.len();
        self.ip_addrs.retain(|a| a.origin != origin);
        self.ip_addrs.len() != before
    }

    #[inline(never)] // helps code size
    pub(crate) fn has_ip_addr(&self, addr: IpAddr) -> bool {
        self.cidrs().any(|probe| probe.address() == addr)
    }

    #[inline(never)] // helps code size
    pub(crate) fn in_same_network(&self, addr: &IpAddr) -> bool {
        self.cidrs().any(|cidr| cidr.contains_addr(addr))
    }

    /// Get the first IPv4 address of the interface.
    pub(crate) fn ipv4_addr(&self) -> Option<Ipv4Addr> {
        self.cidrs().find_map(|addr| match *addr {
            IpCidr::V4(cidr) => Some(cidr.address()),
            #[allow(unreachable_patterns)]
            _ => None,
        })
    }

    /// Get an IPv4 source address based on a destination address.
    ///
    /// This function tries to find the first IPv4 address from the interface
    /// that is in the same subnet as the destination address. If no such
    /// address is found, the first IPv4 address from the interface is returned.
    // Used by ARP, the sockets, and the neighbor-failure ICMP error.
    pub(crate) fn get_source_address_ipv4(&self, dst_addr: &Ipv4Addr) -> Option<Ipv4Addr> {
        let mut first_ipv4 = None;
        for cidr in self.cidrs() {
            #[allow(irrefutable_let_patterns)]
            if let IpCidr::V4(cidr) = cidr {
                // Return immediately if we find an address in the same subnet
                if cidr.contains_addr(dst_addr) {
                    return Some(cidr.address());
                }

                // Remember the first IPv4 address as fallback
                if first_ipv4.is_none() {
                    first_ipv4 = Some(cidr.address());
                }
            }
        }
        first_ipv4
    }

    /// Get a source address for the given destination address.
    pub(crate) fn get_source_address(&self, dst_addr: &IpAddr) -> Option<IpAddr> {
        match dst_addr {
            IpAddr::V4(addr) => self.get_source_address_ipv4(addr).map(IpAddr::V4),
            IpAddr::V6(addr) => self.source_address_ipv6(addr).map(IpAddr::V6),
        }
    }

    /// Checks if an address is broadcast, taking into account ipv4 subnet-local
    /// broadcast addresses.
    pub(crate) fn is_broadcast(&self, address: &IpAddr) -> bool {
        match address {
            IpAddr::V4(address) => self.is_broadcast_v4(*address),
            IpAddr::V6(_) => false,
        }
    }

    /// Checks if an address is broadcast, taking into account ipv4 subnet-local
    /// broadcast addresses.
    pub(crate) fn is_broadcast_v4(&self, address: Ipv4Addr) -> bool {
        if address.is_broadcast() {
            return true;
        }

        // The broadcast address of a subnet is its address with all host bits set.
        // /31 and /32 subnets have none (RFC 3021).
        self.cidrs().any(|own_cidr| match own_cidr {
            IpCidr::V4(own_ip) => {
                own_ip.prefix_len() < 31
                    && address.to_bits() == own_ip.address().to_bits() | u32::MAX >> own_ip.prefix_len()
            }
            IpCidr::V6(_) => false,
        })
    }

    /// What an IPv4 packet to `dst_addr` is to this interface: to one of its
    /// addresses, to a multicast group it listens to, or to broadcast. `None` if
    /// it is not for this interface.
    pub(crate) fn v4_dst_kind(&self, dst_addr: Ipv4Addr) -> Option<DstKind> {
        if self.has_ip_addr(dst_addr.into()) {
            Some(DstKind::Unicast)
        } else if self.has_multicast_group(dst_addr.into()) {
            Some(DstKind::Multicast)
        } else if self.is_broadcast_v4(dst_addr) {
            Some(DstKind::Broadcast)
        } else {
            None
        }
    }

    /// What an IPv6 packet to `dst_addr` is to this interface: to one of its
    /// addresses, or to a multicast group it listens to. `None` if it is not for
    /// this interface.
    pub(crate) fn v6_dst_kind(&self, dst_addr: Ipv6Addr) -> Option<DstKind> {
        if self.has_ip_addr(dst_addr.into()) {
            Some(DstKind::Unicast)
        } else if self.has_multicast_group(dst_addr.into()) {
            Some(DstKind::Multicast)
        } else {
            None
        }
    }

    /// Determine if the given `Ipv6Addr` is the solicited node
    /// multicast address for a IPv6 addresses assigned to the interface.
    /// See [RFC 4291 § 2.7.1] for more details.
    ///
    /// [RFC 4291 § 2.7.1]: https://tools.ietf.org/html/rfc4291#section-2.7.1
    pub(crate) fn has_solicited_node(&self, addr: Ipv6Addr) -> bool {
        // Take the lower order 24 bits of the IPv6 address and
        // append those bits to FF02:0:0:0:0:1:FF00::/104.
        addr.is_solicited_node_multicast()
            && self
                .solicited_addrs()
                .any(|own| addr.octets()[13..] == own.octets()[13..])
    }

    /// Check whether the interface listens to given destination multicast IP address.
    pub(crate) fn has_multicast_group(&self, addr: IpAddr) -> bool {
        if self.multicast.has_multicast_group(addr) {
            return true;
        }

        match addr {
            IpAddr::V4(key) => key == IPV4_MULTICAST_ALL_SYSTEMS,
            IpAddr::V6(key) => key == IPV6_LINK_LOCAL_ALL_NODES || self.has_solicited_node(key),
        }
    }

    /// Report the multicast hardware addresses the interface listens on to the
    /// driver's filter: the groups every host is in, the solicited-node group of
    /// each assigned IPv6 address, and the joined groups. The driver gets the
    /// whole list every time, changed or not: keeping the last list to compare
    /// against would cost every interface a copy of it, for calls that only
    /// happen on configuration changes.
    pub(crate) fn sync_multicast_filter(&mut self) {
        if self.medium() != Medium::Ethernet {
            return;
        }

        // Worst-case size of the set.
        const MAX_COUNT: usize = crate::config::MULTICAST_GROUP_COUNT + crate::config::IFACE_ADDR_COUNT + 2;

        let mut desired: Vec<[u8; 6], MAX_COUNT> = Vec::new();
        let mut push = |addr: EthernetAddress| {
            if !desired.contains(&addr.0) && desired.push(addr.0).is_err() {
                warn!("iface: multicast filter table full, address not reported to the driver");
            }
        };

        push(IPV4_MULTICAST_ALL_SYSTEMS.multicast_ethernet_addr());
        push(IPV6_LINK_LOCAL_ALL_NODES.multicast_ethernet_addr());

        // The solicited-node groups follow the assigned addresses. With `multicast`
        // they are also joined as regular groups, but ingress accepts them even if
        // the group table had no room for one, so derive them from the addresses
        // directly rather than trusting the group table.
        for addr in self.solicited_addrs() {
            push(addr.solicited_node().multicast_ethernet_addr());
        }

        for group in self.multicast.active_groups() {
            push(group.multicast_ethernet_addr());
        }

        self.driver.set_multicast_filter(&desired);
    }

    /// Get the first link-local IPv6 address of the interface, if present.
    pub(crate) fn link_local_ipv6_address(&self) -> Option<Ipv6Addr> {
        self.cidrs().find_map(|cidr| match *cidr {
            IpCidr::V6(cidr) if cidr.address().is_link_local() => Some(cidr.address()),
            _ => None,
        })
    }

    /// [`get_source_address_ipv6`](Self::get_source_address_ipv6), or `None` if there
    /// is no address to send from: they may all be tentative.
    pub(crate) fn source_address_ipv6(&self, dst_addr: &Ipv6Addr) -> Option<Ipv6Addr> {
        let addr = self.get_source_address_ipv6(dst_addr);
        (!addr.is_loopback() || dst_addr.is_loopback()).then_some(addr)
    }

    /// Return the IPv6 address that is a candidate source address for the given destination
    /// address, based on RFC 6724.
    ///
    /// # Panics
    /// This function panics if the destination address is unspecified.
    pub(crate) fn get_source_address_ipv6(&self, dst_addr: &Ipv6Addr) -> Ipv6Addr {
        assert!(!dst_addr.is_unspecified());

        // See RFC 6724 Section 4: Candidate source address
        fn is_candidate_source_address(dst_addr: &Ipv6Addr, src_addr: &Ipv6Addr) -> bool {
            // For all multicast and link-local destination addresses, the candidate address MUST
            // only be an address from the same link.
            if dst_addr.is_link_local() && !src_addr.is_link_local() {
                return false;
            }

            // Only unicast addresses can be sources.
            src_addr.x_is_unicast()
        }

        // See RFC 6724 Section 2.2: Common Prefix Length
        fn common_prefix_length(dst_addr: &Ipv6Cidr, src_addr: &Ipv6Addr) -> usize {
            let addr = dst_addr.address();
            let mut bits = 0;
            for (l, r) in addr.octets().iter().zip(src_addr.octets().iter()) {
                if l == r {
                    bits += 8;
                } else {
                    bits += (l ^ r).leading_zeros();
                    break;
                }
            }

            bits = bits.min(dst_addr.prefix_len() as u32);

            bits as usize
        }

        // An IPv6 candidate, kept together with the address it came from so that
        // rule 3 can see which candidates the stack has deprecated.
        fn ipv6_candidate(addr: &IfaceAddr) -> Option<(&IfaceAddr, &Ipv6Cidr)> {
            match &addr.cidr {
                IpCidr::V4(_) => None,
                IpCidr::V6(cidr) => addr.is_assigned().then_some((addr, cidr)),
            }
        }

        // If the destination address is a loopback address, or when there are no IPv6 addresses in
        // the interface, then the loopback address is the only candidate source address.
        if dst_addr.is_loopback() {
            return Ipv6Addr::LOCALHOST;
        }
        let Some((mut candidate, mut candidate_cidr)) = self.ip_addrs.iter().find_map(ipv6_candidate) else {
            return Ipv6Addr::LOCALHOST;
        };

        // See RFC 6724 Section 5: Source Address Selection. The rules are a priority
        // ordering, so the first one that tells the two candidates apart decides it and
        // the rules below it never run. Returning out of each rule in turn is what keeps
        // that ordering; a chain of separate overwrites would instead let a lower rule
        // undo what a higher one had already settled.
        fn prefer(
            (candidate, candidate_cidr): (&IfaceAddr, &Ipv6Cidr),
            (addr, cidr): (&IfaceAddr, &Ipv6Cidr),
            dst_addr: &Ipv6Addr,
        ) -> bool {
            // Rule 1: prefer the address that is the same as the output destination address.
            if cidr.address() == *dst_addr {
                return true;
            }
            if candidate_cidr.address() == *dst_addr {
                return false;
            }

            // Rule 2: prefer appropriate scope.
            let candidate_scope = candidate_cidr.address().x_scope();
            let addr_scope = cidr.address().x_scope();
            let dst_scope = dst_addr.x_scope();
            if candidate_scope != addr_scope {
                return if addr_scope < candidate_scope {
                    addr_scope >= dst_scope
                } else {
                    candidate_scope < dst_scope
                };
            }

            // Rule 3: avoid deprecated addresses. A router retires a prefix by
            // advertising it with a preferred lifetime of zero while it stays valid,
            // so through a prefix rotation the outgoing address is still assigned and
            // still shares its leading bits with the destinations it used to reach.
            // RFC 6724 orders this rule above rule 8 for that reason: a preferred
            // address wins even when a deprecated one matches more closely. It sits
            // below rules 1 and 2, so it cannot hand back an address of the wrong
            // scope, nor pass over the destination address itself.
            if candidate.is_preferred() != addr.is_preferred() {
                return addr.is_preferred();
            }

            // Rule 4: prefer home addresses (TODO)
            // Rule 5: prefer outgoing interfaces (TODO)
            // Rule 5.5: prefer addresses in a prefix advertises by the next-hop (TODO).
            // Rule 6: prefer matching label (TODO)
            // Rule 7: prefer temporary addresses (TODO)
            // Rule 8: use longest matching prefix
            common_prefix_length(cidr, dst_addr) > common_prefix_length(candidate_cidr, dst_addr)
        }

        for (addr, cidr) in self.ip_addrs.iter().filter_map(ipv6_candidate) {
            if !is_candidate_source_address(dst_addr, &cidr.address()) {
                continue;
            }

            if prefer((candidate, candidate_cidr), (addr, cidr), dst_addr) {
                (candidate, candidate_cidr) = (addr, cidr);
            }
        }

        candidate_cidr.address()
    }
}
