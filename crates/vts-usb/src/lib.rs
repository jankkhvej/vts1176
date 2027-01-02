//! USB host core: everything above the controller's registers that can be
//! computed without the hardware.
//!
//! [`host::Host`] finds devices, runs hubs and reads keyboards. It drives a
//! [`Controller`], which starts one transaction (or one run of packets) on a
//! channel and reports how it ended; the kernel implements it for the
//! BCM2835's DWC2 with the register values in [`dwc2`]. Nothing here waits:
//! every call does a bounded amount of work, and every wait is a deadline
//! (brief, Event loop and robustness).
//!
//! References: Universal Serial Bus Specification 2.0 (chapters 8, 9 and
//! 11), Device Class Definition for HID 1.11, CDC Subclass Specification
//! for Ethernet Control Model Devices 1.2, and for the LAN9512 see
//! [`lan95xx`].

#![no_std]
// The data come from outside: no index or number without a check, or a reason.
#![cfg_attr(
    not(test),
    warn(clippy::cast_possible_truncation, clippy::indexing_slicing)
)]
#![warn(clippy::expect_used, clippy::panic, clippy::string_slice)] // each would restart the board
#![warn(missing_docs)]
#![forbid(unsafe_code)]

#[cfg(test)]
extern crate std;

pub mod dwc2;
pub mod hid;
pub mod host;
pub mod lan95xx;

/// Bus speed of a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speed {
    /// 480 Mbit/s.
    High,
    /// 12 Mbit/s.
    Full,
    /// 1.5 Mbit/s.
    Low,
}

/// The transaction translator a low- or full-speed device is reached
/// through: the address of the high-speed hub and the port on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tt {
    /// The hub's address.
    pub hub: u8,
    /// The port, from 1.
    pub port: u8,
}

/// Endpoint type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// For requests; every device has one.
    Control,
    /// For a lot of data, when there is time for it.
    Bulk,
    /// For a little data, asked for regularly.
    Interrupt,
}

/// The direction of a transfer, seen from the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    /// From the device.
    In,
    /// To the device.
    Out,
}

/// Packet id of a transfer's first packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pid {
    /// The request at the start of a control transfer.
    Setup,
    /// Data with the toggle at 0.
    Data0,
    /// Data with the toggle at 1.
    Data1,
}

impl Pid {
    /// The data toggle after `packets` packets that started with `self`.
    /// A SETUP packet counts as DATA0.
    pub fn after(self, packets: u32) -> Pid {
        let one = self == Pid::Data1;
        if one ^ (packets % 2 == 1) {
            Pid::Data1
        } else {
            Pid::Data0
        }
    }
}

/// Where a transfer goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Endpoint {
    /// The device's address.
    pub address: u8,
    /// The endpoint's number in the device.
    pub number: u8,
    /// What kind of transfers it takes.
    pub kind: Kind,
    /// The device's speed.
    pub speed: Speed,
    /// The longest packet it takes.
    pub max_packet: u16,
    /// Set if the transfer needs split transactions.
    pub tt: Option<Tt>,
}

/// How a transfer ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// All packets acknowledged, or a short one came in. `len` bytes moved;
    /// `next` is the data toggle for the next packet.
    Done {
        /// Bytes that were moved.
        len: usize,
        /// The data toggle for the next packet.
        next: Pid,
    },
    /// The device had nothing to say (or no room); try again later.
    Nak,
    /// The device refuses.
    Stall,
    /// No answer, a damaged packet, or a bus error.
    Error,
}

/// The root port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RootPort {
    /// There is a device.
    pub connected: bool,
    /// The port is on, which it is only after a reset.
    pub enabled: bool,
    /// The device's speed, once the port is on.
    pub speed: Speed,
    /// Something was plugged in or pulled out since the last call.
    pub changed: bool,
}

/// Bytes a control or interrupt transfer can move at most.
/// `host::net::capacity` says it for each channel.
pub const MAX_TRANSFER: usize = 512;

/// The host controller. No call waits.
pub trait Controller {
    /// The root port's state; clears `changed`.
    fn root_port(&mut self) -> RootPort;

    /// Drive or stop the reset signal on the root port.
    fn root_reset(&mut self, on: bool);

    /// Start a transfer on a channel. For [`Dir::Out`], `out` holds the
    /// data; for [`Dir::In`], `in_len` is how much is wanted. With a
    /// transaction translator it must be at most one packet. Returns false
    /// if the channel is still busy.
    fn start(
        &mut self,
        channel: usize,
        ep: &Endpoint,
        dir: Dir,
        pid: Pid,
        out: &[u8],
        in_len: usize,
    ) -> bool;

    /// How the transfer on `channel` ended, once; `None` while it runs.
    fn poll(&mut self, channel: usize) -> Option<Outcome>;

    /// Packets that got through in the last finished transfer on `channel`,
    /// also if it ended in [`Outcome::Nak`] or [`Outcome::Error`].
    fn packets_moved(&self, channel: usize) -> u32;

    /// The data of the last finished [`Dir::In`] transfer on `channel`.
    fn data(&self, channel: usize) -> &[u8];

    /// Give up on a running transfer.
    fn cancel(&mut self, channel: usize);

    /// Whether the channel was told to stop, again and again, and still has not.
    /// [`start`](Self::start) refuses it as long as that lasts.
    fn stuck(&self, channel: usize) -> bool;
}
