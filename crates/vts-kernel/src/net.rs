//! The network phase of the main loop.
//!
//! There is no TCP/IP stack yet, so received frames are only counted. With
//! `vts.arp=ADDRESS` the kernel asks once a second who has that IPv4
//! address and logs the first answer, which tests the way out and back. An
//! answer counts if it comes before the next question.

use core::fmt::Write;
use core::net::Ipv4Addr;

use vts_core::arp;
use vts_usb::host::Host;
use vts_usb::lan95xx::Link;

use crate::text::Line;
use crate::timer;
use crate::usb::Usb;

/// Frames handled per call at most (brief, table of phases).
const FRAMES: usize = 32;
const PROBE_US: u64 = 1_000_000;
/// Every other question is this long: with the LAN9512's 8 bytes in front it
/// fills a USB packet, so no short packet follows. If the chip waited for
/// one, only half of the questions would be answered in time.
const LONG_PROBE: usize = 504;

pub struct Network {
    mac: Option<[u8; 6]>,
    probe: Option<Ipv4Addr>,
    next_probe: u64,
    probes: u32,
    answers: u32,
    /// The last question has no answer yet.
    waiting: bool,
}

impl Network {
    pub fn new(mac: Option<[u8; 6]>, probe: Option<Ipv4Addr>) -> Self {
        Network {
            mac,
            probe,
            next_probe: 0,
            probes: 0,
            answers: 0,
            waiting: false,
        }
    }

    /// Take the frames that came in, until `end` at most, and send what is
    /// due.
    pub fn run(&mut self, end: u64, host: &mut Host, usb: &mut Usb, log: &mut impl Write) {
        for _ in 0..FRAMES {
            if timer::now() >= end {
                return;
            }
            let Some(frame) = host.receive(usb) else {
                break;
            };
            if let Some(address) = self.probe
                && let Some([a, b, c, d, e, f]) = arp::answer(frame, address)
                && core::mem::take(&mut self.waiting)
            {
                self.answers = self.answers.wrapping_add(1);
                if self.answers == 1 {
                    let mut line = Line::new();
                    let _ = write!(
                        line,
                        "network: {address} is at {a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{f:02x}\r\n"
                    );
                    let _ = log.write_str(line.as_str());
                }
            }
        }
        let now = timer::now();
        if let (Some(mac), Some(address)) = (self.mac, self.probe)
            && now >= self.next_probe
            && match self.probes % 2 {
                0 => host.send(now, &arp::probe::<{ arp::MIN_FRAME }>(mac, address), usb),
                _ => host.send(now, &arp::probe::<LONG_PROBE>(mac, address), usb),
            }
        {
            self.waiting = true;
            self.probes = self.probes.wrapping_add(1);
            self.next_probe = now + PROBE_US;
        }
    }

    /// The counters since boot, for the serial log.
    pub fn log(&self, host: &Host, log: &mut impl Write) -> core::fmt::Result {
        let s = host.net_stats();
        write!(
            log,
            "network: {}; received {} frames, {} bytes, {} bad; sent {} frames, {} bytes; {} usb errors",
            LinkState(host.link()),
            s.received,
            s.received_bytes,
            s.bad,
            s.sent,
            s.sent_bytes,
            s.errors
        )?;
        if self.probe.is_some() {
            write!(
                log,
                "; {} of {} arp probes answered",
                self.answers, self.probes
            )?;
        }
        write!(log, "\r\n")
    }
}

pub struct LinkState(pub Option<Link>);

impl core::fmt::Display for LinkState {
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
