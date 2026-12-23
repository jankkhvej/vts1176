// Duplicate address detection (RFC 4862 §5.4). Written for VTS1176; upstream does not
// have it. The addresses carry their state (`AddrState`); this moves it on.

use super::{AddrOrigin, AddrState, IfaceState};
use crate::driver::LinkState;
use crate::stack::StackInner;
use crate::time::{Clock, Duration};
use crate::wire::{IpAddr, IpCidr, Ipv6Addr, ipv6::AddressExt};

/// RFC 4861 §10: MAX_RTR_SOLICITATION_DELAY and RETRANS_TIMER. One probe is sent
/// (DupAddrDetectTransmits, RFC 4862 §5.1).
const MAX_DELAY: Duration = Duration::from_secs(1);
const RETRANS_TIMER: Duration = Duration::from_secs(1);

#[derive(Debug, Default)]
pub(crate) struct Dad {
    pub(crate) on: bool,
    /// Sent with the probes, to know one that a loop on the link brings back
    /// (RFC 7527).
    pub(crate) nonce: [u8; 6],
}

impl IfaceState<'_> {
    /// The state an address of the stack's own making starts in.
    pub(crate) fn first_addr_state(&self) -> AddrState {
        let taken = |a: &super::IfaceAddr| a.origin == AddrOrigin::LinkLocal && a.state == AddrState::Duplicate;
        if !self.dad.on {
            AddrState::Assigned
        } else if self.ip_addrs.iter().any(taken) {
            AddrState::Duplicate
        } else {
            AddrState::New
        }
    }

    /// Check all addresses again. The caller reports the change.
    pub(crate) fn dad_restart(&mut self) {
        let state = if self.dad.on {
            AddrState::New
        } else {
            AddrState::Assigned
        };
        for a in self.ip_addrs.iter_mut() {
            if matches!(a.origin, AddrOrigin::LinkLocal | AddrOrigin::Slaac) {
                a.state = state;
            }
        }
    }

    /// The timers: what runs out here can send in the same poll.
    pub(crate) fn dad_expire(&mut self, clock: &mut Clock) {
        // A probe may get lost while the link is down, and its silence means nothing.
        if !self.dad.on || self.last_link_state != LinkState::Up {
            return;
        }
        let mut changed = false;
        let had_link_local = self.link_local_ipv6_address().is_some();
        for a in self.ip_addrs.iter_mut() {
            a.state = match a.state {
                AddrState::Waiting(until) if clock.expired(until) => AddrState::Due,
                AddrState::Probed(until) if clock.expired(until) => AddrState::Assigned,
                _ => continue,
            };
            changed = true;
        }
        if changed {
            self.config_changed();
        }
        // The reports so far came from the unspecified address, which routers ignore,
        // and maybe switches too. RFC 3590 §4: say it again from the new address.
        if !had_link_local && self.link_local_ipv6_address().is_some() {
            self.multicast.rejoin();
        }
    }

    /// Send the probes that are due. Runs after the multicast reports: the group must
    /// be joined first, or a switch may keep the answers from us.
    pub(crate) fn dad_egress(&mut self, inner: &mut StackInner, clock: &mut Clock) {
        if !self.dad.on || self.last_link_state != LinkState::Up {
            return;
        }
        for i in 0..self.ip_addrs.len() {
            let IpCidr::V6(cidr) = self.ip_addrs[i].cidr else {
                continue;
            };
            match self.ip_addrs[i].state {
                AddrState::New => {
                    // Not zero: a timer is never due in the poll that sets it.
                    let delay = 1 + inner.rand.rand_u32() % MAX_DELAY.as_millis();
                    let until = clock.after(Duration::from_millis(delay));
                    self.ip_addrs[i].state = AddrState::Waiting(until);
                }
                AddrState::Due if !self.multicast.report_waits(cidr.address().solicited_node().into()) => {
                    // Probes that overlap share one: a loop may bring back any of them.
                    if !self.ip_addrs.iter().any(|a| matches!(a.state, AddrState::Probed(_))) {
                        let (a, b) = (inner.rand.rand_u32().to_be_bytes(), inner.rand.rand_u32().to_be_bytes());
                        self.dad.nonce = [a[0], a[1], a[2], a[3], b[0], b[1]];
                    }
                    match inner.transmit_dad_probe(self, cidr.address()) {
                        Ok(()) => self.ip_addrs[i].state = AddrState::Probed(clock.after(RETRANS_TIMER)),
                        Err(blocked) => blocked.schedule_retry(clock),
                    }
                }
                _ => {}
            }
        }
    }

    /// Whether duplicate address detection runs for this address.
    pub(crate) fn is_tentative(&self, addr: Ipv6Addr) -> bool {
        self.ip_addrs
            .iter()
            .any(|a| a.is_tentative() && a.cidr.address() == IpAddr::V6(addr))
    }

    /// Another host has this tentative address.
    pub(crate) fn dad_failed(&mut self, addr: Ipv6Addr) {
        warn!("iface: address {} is in use by another host", addr);
        // §5.4.5: our link-local address comes from the hardware address. If that is
        // taken, all addresses made from it are.
        let all = addr.is_link_local();
        for a in self.ip_addrs.iter_mut() {
            let ours = matches!(a.origin, AddrOrigin::LinkLocal | AddrOrigin::Slaac);
            if a.cidr.address() == IpAddr::V6(addr) || (all && ours) {
                a.state = AddrState::Duplicate;
            }
        }
        self.config_changed();
    }
}
