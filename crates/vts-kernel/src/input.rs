//! The keyboard phase of the main loop: USB devices, key events, layouts
//! and autorepeat, up to the bytes for the host.

use core::fmt::Write;

use vts_core::KeyEvent;
use vts_core::keyboard::{Autorepeat, KeyBytes, KeyEncoder, KeyModes, Layout, SwitchKey};
use vts_usb::host::{At, Event, Host, Role};

use crate::text::Line;
use crate::usb::{self, Usb};
use crate::{console, timer};

/// Key events handled per frame at most; the rest waits in the queue.
const KEYS_PER_FRAME: usize = 16;

pub struct Input {
    usb: Option<Usb>,
    host: Host,
    encoder: KeyEncoder,
    repeat: Autorepeat,
    /// `vts.keylog=on`: key usages go to the serial log. For tests; it
    /// shows everything that is typed.
    keylog: bool,
    pub presses: u32,
}

impl Input {
    /// Set the USB controller up and say how it went. Without one the
    /// terminal runs on, just without a keyboard.
    pub fn new(keylog: bool) -> Self {
        let usb = match usb::init() {
            Ok((usb, info)) => {
                let _ = write!(
                    console::Log,
                    "usb: DWC2 {:#010x}, {} channels, {} words of FIFO\r\n",
                    info.id,
                    info.channels,
                    info.fifo_words
                );
                Some(usb)
            }
            Err(e) => {
                let _ = write!(console::Log, "usb: no host controller ({e:?})\r\n");
                None
            }
        };
        Input {
            usb,
            host: Host::new(),
            encoder: KeyEncoder::new(&Layout::ALL, SwitchKey::GuiSpace),
            repeat: Autorepeat::default(),
            keylog,
            presses: 0,
        }
    }

    /// Let USB do what is due.
    pub fn poll_usb(&mut self) {
        if let Some(usb) = &mut self.usb {
            self.host.poll(timer::now(), usb);
        }
    }

    /// When USB next wants to be polled.
    pub fn next_deadline(&self) -> Option<u64> {
        self.usb.as_ref().and_then(|_| self.host.next_deadline())
    }

    /// Turn waiting key events and a due repeat into bytes for the host.
    /// True if a key was pressed.
    pub fn keys(
        &mut self,
        modes: KeyModes,
        log: &mut impl Write,
        send: &mut impl FnMut(&KeyBytes),
    ) -> bool {
        let now = timer::now();
        let mut pressed = false;
        for _ in 0..KEYS_PER_FRAME {
            let Some(ev) = self.host.key() else {
                break;
            };
            if self.keylog {
                let _ = log_key(log, &ev);
            }
            self.repeat.on_event(&ev, now);
            if ev.pressed {
                pressed = true;
                self.presses = self.presses.wrapping_add(1);
            }
            let bytes = self.encoder.encode(&ev, modes);
            if !bytes.is_empty() {
                send(&bytes);
            }
        }
        if let Some(ev) = self.repeat.poll(now) {
            let bytes = self.encoder.encode_repeat(&ev, modes);
            if !bytes.is_empty() {
                send(&bytes);
            }
        }
        pressed
    }

    pub fn keyboards(&self) -> usize {
        self.host.keyboards()
    }

    pub fn dropped_keys(&self) -> u32 {
        self.host.dropped_keys()
    }

    pub fn layout(&self) -> Layout {
        self.encoder.layout()
    }

    /// The next USB event as a line for the serial log.
    pub fn event_line(&mut self) -> Option<Line> {
        let mut l = Line::new();
        let _ = match self.host.event()? {
            Event::Attached {
                at,
                address,
                vendor,
                product,
                speed,
                role,
            } => {
                let _ = write!(
                    l,
                    "usb: {} device {address}, {vendor:04x}:{product:04x}, {} speed: ",
                    Place(at),
                    usb::speed_name(speed)
                );
                match role {
                    Role::Hub { ports } => write!(l, "hub with {ports} ports\r\n"),
                    Role::Keyboard => write!(l, "keyboard\r\n"),
                    Role::Unused => write!(l, "no driver\r\n"),
                }
            }
            Event::Detached { at, address } => {
                write!(l, "usb: {} device {address} is gone\r\n", Place(at))
            }
            Event::Failed {
                at,
                why,
                failures,
                given_up,
            } => write!(
                l,
                "usb: {} failed: {why:?} (hcint {:#x}), {failures} time(s){}\r\n",
                Place(at),
                usb::LAST_ERROR.load(core::sync::atomic::Ordering::Relaxed),
                if given_up {
                    ", given up until replugged"
                } else {
                    ""
                }
            ),
        };
        Some(l)
    }
}

fn log_key(log: &mut impl Write, ev: &KeyEvent) -> core::fmt::Result {
    let what = if ev.pressed { "down" } else { "up" };
    write!(
        log,
        "key: {:#04x} {what}, modifiers {:#04x}\r\n",
        ev.usage, ev.modifiers.0
    )
}

/// `root port` or `hub 1 port 2`.
struct Place(At);

impl core::fmt::Display for Place {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self.0 {
            At::Root => write!(f, "root port"),
            At::Hub(hub, port) => write!(f, "hub {hub} port {port}"),
        }
    }
}
