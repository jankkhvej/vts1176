// Path MTU discovery (RFC 1191, RFC 8201). Written for VTS1176; upstream only tells the
// application that a packet was too big. The estimate belongs to the connection, not to
// the destination: there are few connections, and nothing else sends large packets.

use super::{State, TcpSocketState};
use crate::config::TCP_SOCKET_COUNT;
use crate::storage::Slab;
use crate::time::{Clock, Duration, Instant};
use crate::wire::{IPV4_HEADER_LEN, IPV4_MIN_MTU, IPV6_MIN_MTU, IpAddr, SocketAddr, TcpSeqNumber};

/// After this time a larger size is tried again (RFC 1191 §6.3, RFC 8201 §5.3).
const LIFETIME: Duration = Duration::from_secs(600);

/// For old routers that do not say what they take: the next lower size in common use
/// (RFC 1191 §7).
const PLATEAUS: [usize; 3] = [1492, 1006, IPV4_MIN_MTU];

#[derive(Debug, Clone, Copy)]
pub(super) struct PathMtu {
    pub(super) mtu: usize,
    /// `None`: just learned, and what was lost is not sent again yet.
    until: Option<Instant>,
}

impl TcpSocketState<'_> {
    /// A router dropped a packet of ours of `ip_len` bytes, `seq` being its sequence
    /// number, because it takes `mtu` bytes at most.
    fn process_too_big(&mut self, mtu: usize, mut ip_len: usize, seq: TcpSeqNumber) {
        // Only data can be too big. It must be in flight, so that a forged message has
        // to guess the sequence number (RFC 5927 §4).
        if seq < self.send_unack || seq >= self.send_max {
            trace!("packet too big: not in flight, ignoring");
            return;
        }
        let min = match self.tuple {
            Some(tuple) if matches!(tuple.local.addr, IpAddr::V6(_)) => IPV6_MIN_MTU,
            _ => IPV4_MIN_MTU,
        };
        let v4 = min == IPV4_MIN_MTU;
        let now = self.path_mtu.map_or(self.ip_mtu, |p| p.mtu.min(self.ip_mtu));
        // Some of the old routers add the length of the header to that of the packet
        // (RFC 1191 §5). Once a smaller size is known, a length above it can also be
        // that of an older packet, so then only a full packet counts.
        if v4 && mtu == 0 && ip_len > now {
            let real = ip_len - IPV4_HEADER_LEN;
            if real == now || (real < now && self.path_mtu.is_none()) {
                ip_len = real;
            }
        }
        let mtu = match mtu {
            0 if v4 => PLATEAUS.into_iter().find(|&p| p < ip_len).unwrap_or(min),
            // Smaller networks than this are not in use for IPv4, and a forged message
            // could make us send tiny packets.
            _ if v4 => mtu.max(min),
            // RFC 8201 §4: discard it.
            _ if mtu < min => return,
            _ => mtu,
        };
        // Nothing new if the packet was sent before the last change, and nonsense if it
        // would have fitted.
        if ip_len > now || mtu >= ip_len {
            trace!("packet too big: nothing new, ignoring");
            return;
        }
        debug!("path MTU {} instead of {}", mtu, now);
        self.path_mtu = Some(PathMtu { mtu, until: None });
    }

    /// Send again what was too big, and forget an old estimate.
    pub(super) fn path_mtu_poll(&mut self, clock: &mut Clock) {
        let Some(path) = &mut self.path_mtu else {
            return;
        };
        match path.until {
            None => {
                path.until = Some(clock.after(LIFETIME));
                if self.send_max == self.send_unack {
                    return;
                }
                // From the first unacknowledged octet, like after a timeout, but this is
                // no congestion (RFC 8201 §5.4): the window and the timeout stay.
                self.send_next = self.send_unack;
                self.pending_fast_retransmit = false;
                self.timer.set_for_idle(clock.now(), self.keep_alive);
                self.rtte.on_retransmit();
            }
            Some(until) if clock.expired(until) => self.path_mtu = None,
            Some(_) => {}
        }
    }
}

/// Tell the connection that sent the packet. See [`TcpSocketState::process_too_big`].
pub(crate) fn process_too_big(
    sockets: &mut Slab<TcpSocketState, TCP_SOCKET_COUNT>,
    mtu: usize,
    ip_len: usize,
    local: SocketAddr,
    remote: SocketAddr,
    seq: TcpSeqNumber,
) {
    for (_, socket) in sockets.iter_mut() {
        // During the handshake nothing that we send is large.
        let open = !matches!(socket.state, State::Closed | State::SynSent | State::SynReceived);
        if open && socket.tuple.is_some_and(|t| t.local == local && t.remote == remote) {
            socket.process_too_big(mtu, ip_len, seq);
            socket.check_invariants();
            return;
        }
    }
}
