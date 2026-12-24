//! The stack on a wire made of queues, with one TCP socket and a DNS client.
#![allow(dead_code)]
use super::frames::*;

use xarxa::driver::{Capabilities, Driver, DriverBuf, HardwareAddress, LinkState, RxWanted};
use xarxa::{AllocPool, Stack, dns::DnsClient, iface::IfaceHandle, tcp::*, time::Instant, wire::*};
struct Dev {
    wire: Wire,
    buf: Option<DriverBuf>,
    mac: [u8; 6],
}
impl Driver for Dev {
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }
    fn hardware_address(&self) -> HardwareAddress {
        HardwareAddress::Ethernet(self.mac)
    }
    fn rx_wanted(&mut self) -> RxWanted {
        let s = self.buf.is_none();
        RxWanted {
            count: s as usize,
            starved: s,
        }
    }
    fn rx_give(&mut self, b: DriverBuf) {
        self.buf = Some(b);
    }
    fn receive(&mut self) -> Option<DriverBuf> {
        self.buf.as_ref()?;
        let f = self.wire.borrow_mut().rx.pop_front()?;
        let mut b = self.buf.take()?;
        b.set_len(f.len());
        b.copy_from_slice(&f);
        Some(b)
    }
    fn link_state(&mut self) -> LinkState {
        if self.wire.borrow().down {
            LinkState::Down
        } else {
            LinkState::Up
        }
    }
    fn can_transmit(&mut self) -> bool {
        true
    }
    fn transmit(&mut self, b: DriverBuf) -> Result<(), DriverBuf> {
        self.wire.borrow_mut().sent(b.to_vec());
        Ok(())
    }
}
#[derive(Clone, Copy)]
pub struct Setup {
    pub mac: [u8; 6],
    pub host: u8,
    pub auto: bool,
    pub rx: usize,
    pub tx: usize,
    pub seed: u64,
}

fn pool() -> &'static mut AllocPool<1514> {
    Box::leak(Box::new(AllocPool::new(64)))
}

pub struct Host {
    pub s: Stack<'static>,
    pub i: IfaceHandle,
    t: TcpHandle,
    pub d: DnsClient,
    w: Wire,
    now: Instant,
}
impl Host {
    pub fn new(c: Setup) -> Self {
        Self::with_stack(c, Stack::new(pool(), c.seed))
    }
    /// With DHCP, and numbers from this source.
    pub fn with_random(random: Box<dyn FnMut() -> u32>) -> Self {
        let c = Setup {
            mac: MAC,
            host: 1,
            auto: true,
            rx: 16384,
            tx: 16384,
            seed: 0,
        };
        Self::with_stack(c, Stack::with_random(pool(), random))
    }
    fn with_stack(c: Setup, mut s: Stack<'static>) -> Self {
        let w = Wire::default();
        let i = s
            .add_iface(Box::new(Dev {
                wire: w.clone(),
                buf: None,
                mac: c.mac,
            }))
            .ok()
            .unwrap();
        if c.auto {
            s.iface(i).set_dhcpv4(Some(Default::default())).ok().unwrap();
            s.iface(i).set_slaac(Some(Default::default())).ok().unwrap();
        } else {
            let mut six = US6;
            six[15] = c.host;
            if c.host == 100 {
                six = H6;
            }
            s.iface(i)
                .set_ip_addrs([
                    IpCidr::new(IpAddr::v4(192, 168, 69, c.host), 24),
                    IpCidr::new(IpAddr::from(std::net::IpAddr::from(six)), 64),
                ])
                .ok()
                .unwrap();
            s.routes_mut()
                .add_default_ipv4_route(Ipv4Addr::new(192, 168, 69, 100), i)
                .ok()
                .unwrap();
        }
        let t = s.add_tcp_socket(c.rx, c.tx).ok().unwrap();
        let d = DnsClient::new(&mut s, &[IpAddr::v4(192, 168, 69, 100)]).ok().unwrap();
        Host {
            s,
            i,
            t,
            d,
            w,
            now: Instant::from_millis(0),
        }
    }
    pub fn time(&self) -> u32 {
        self.now.as_millis()
    }
    pub fn wire(&self) -> Wire {
        self.w.clone()
    }
    pub fn poll(&mut self, ms: u32) {
        self.now = Instant::from_millis(ms);
        self.w.borrow_mut().in_poll = 0;
        // One buffer per call is taken in by this driver: go on while frames wait.
        for _ in 0..64 {
            self.s.poll(self.now);
            if self.w.borrow().rx.is_empty() {
                break;
            }
        }
        let _ = self.d.poll(&mut self.s, self.now);
        self.s.poll(self.now);
    }
    pub fn connect(&mut self, to: std::net::IpAddr, port: u16, local: u16) -> bool {
        self.s
            .tcp_socket(self.t)
            .connect(SocketAddr::from(std::net::SocketAddr::new(to, port)), local)
            .is_ok()
    }
    pub fn send(&mut self, d: &[u8]) -> usize {
        self.s.tcp_socket(self.t).send_slice(d).unwrap_or(0)
    }
    pub fn recv(&mut self, d: &mut [u8]) -> usize {
        self.s.tcp_socket(self.t).recv_slice(d).unwrap_or(0)
    }
    pub fn close(&mut self) {
        self.s.tcp_socket(self.t).close()
    }
    pub fn abort(&mut self) {
        self.s.tcp_socket(self.t).abort()
    }
    pub fn active(&mut self) -> bool {
        self.s.tcp_socket(self.t).is_active()
    }
    pub fn may_recv(&mut self) -> bool {
        self.s.tcp_socket(self.t).may_recv()
    }
    pub fn dns(&mut self, name: &str, v6: bool) {
        let _ = self
            .d
            .start_query(&mut self.s, name, if v6 { DnsType::Aaaa } else { DnsType::A });
    }
    pub fn addresses(&mut self) -> Vec<String> {
        self.s
            .iface(self.i)
            .ip_addrs()
            .iter()
            .map(|a| format!("{a:?}"))
            .collect()
    }
}
