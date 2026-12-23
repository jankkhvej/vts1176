//! The mock [`Driver`] the tests drive the stack with.
//!
//! One device covers every test: it hands the stack the frames pushed into its
//! receive queue, records the ones it transmits, refuses to transmit when asked
//! to, and carries packet metadata in both directions. Everything a test looks
//! at is behind an `Rc`, so the handles stay usable after the device is given to
//! a stack.
//!
//! This file is compiled into the library's own unit tests and `#[path]`-included
//! by the integration tests, so it is written against the public API only.

#![allow(dead_code)]

use std::boxed::Box;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::vec::Vec;

use xarxa::Stack;
use xarxa::driver::Capabilities;
use xarxa::driver::{ChecksumCapabilities, Driver, LinkState};
use xarxa::driver::{DriverBuf, RxWanted};
use xarxa::iface::IfaceHandle;
use xarxa::iface::Medium;
use xarxa::wire::HardwareAddress;

/// Frames waiting to be received, oldest first.
pub type Queue = Rc<RefCell<VecDeque<Vec<u8>>>>;

/// Frames transmitted so far, oldest first.
pub type Sent = Rc<RefCell<Vec<Vec<u8>>>>;

/// How many more frames the device accepts. `None` is unlimited.
pub type Room = Rc<Cell<Option<usize>>>;

/// Control over the link state the device reports, shared with the test.
pub type Link = Rc<Cell<LinkState>>;

/// The multicast filter updates reported so far, oldest first. `true` is add.
pub type McastFilter = Rc<RefCell<Vec<Vec<[u8; 6]>>>>;

/// The [`tx_headroom`](Capabilities::tx_headroom) a [`TestDevice`] reports by
/// default. Not zero, so that every test checks that the stack leaves it.
pub const TX_HEADROOM: usize = 16;

/// A mock network device.
///
/// Build one with [`TestDevice::new`] plus the `with_*` setters, then give it to
/// a stack with [`TestDevice::install`]. The configuration is read at install
/// time; the queues are shared, so keep the device around and read `rx`, `tx`,
/// `tx_meta` and `room` through it.
#[derive(Clone)]
pub struct TestDevice {
    /// The medium it reports.
    pub medium: Medium,
    /// The MTU it reports.
    pub mtu: usize,
    /// The checksums it claims to compute and verify itself.
    pub checksum: ChecksumCapabilities,
    /// The headroom it asks for in front of transmitted frames. It checks that
    /// every frame has it.
    pub tx_headroom: usize,
    /// Frames to hand to the stack, oldest first.
    pub rx: Queue,
    /// Frames the stack transmitted, oldest first.
    pub tx: Sent,
    /// How many more frames it accepts.
    pub room: Room,
    /// The hardware address it reports. Set by [`TestDevice::install`].
    pub hardware_addr: HardwareAddress,
    /// The link state it reports.
    pub link: Link,
    /// The empty buffer the next received frame is copied into, given by the stack.
    pub rx_buf: Rc<RefCell<Option<DriverBuf>>>,
    /// Multicast filter lists the stack set, oldest first.
    pub mcast_filter: McastFilter,
}

impl TestDevice {
    /// A device of the given medium, with a 1500-byte MTU, [`TX_HEADROOM`] and
    /// unlimited transmit room, receiving nothing.
    pub fn new(medium: Medium) -> Self {
        Self {
            medium,
            mtu: 1500,
            checksum: ChecksumCapabilities::default(),
            tx_headroom: TX_HEADROOM,
            rx: Rc::new(RefCell::new(VecDeque::new())),
            tx: Rc::new(RefCell::new(Vec::new())),
            room: Rc::new(Cell::new(None)),
            mcast_filter: Rc::new(RefCell::new(Vec::new())),
            hardware_addr: match medium {
                Medium::Ethernet => {
                    HardwareAddress::Ethernet(xarxa::wire::EthernetAddress([0x02, 0x00, 0x00, 0x00, 0x00, 0x01]))
                }
                Medium::Ip => HardwareAddress::Ip,
            },
            link: Rc::new(Cell::new(LinkState::Up)),
            rx_buf: Rc::new(RefCell::new(None)),
        }
    }

    /// Sets the MTU it reports.
    pub fn with_mtu(mut self, mtu: usize) -> Self {
        self.mtu = mtu;
        self
    }

    /// Sets the checksums it claims to compute and verify itself.
    pub fn with_checksum(mut self, checksum: ChecksumCapabilities) -> Self {
        self.checksum = checksum;
        self
    }

    /// Sets the headroom it asks for in front of transmitted frames.
    pub fn with_tx_headroom(mut self, tx_headroom: usize) -> Self {
        self.tx_headroom = tx_headroom;
        self
    }

    /// Adds the device to `stack` as an interface with hardware address `hw`.
    ///
    /// The stack gets its own copy, sharing this one's queues. It is leaked, so
    /// the interface lives as long as the test wants it to.
    pub fn install(&self, stack: &mut Stack<'_>, hw: HardwareAddress) -> IfaceHandle {
        let mut driver = self.clone();
        driver.hardware_addr = hw;
        stack.add_iface_borrowed(Box::leak(Box::new(driver))).unwrap()
    }
}

impl Driver for TestDevice {
    fn capabilities(&self) -> Capabilities {
        let mut caps = Capabilities::default();
        caps.medium = self.medium.into();
        caps.max_transmission_unit = self.mtu;
        caps.checksum = self.checksum;
        caps.tx_headroom = self.tx_headroom;
        caps
    }

    fn hardware_address(&self) -> xarxa::driver::HardwareAddress {
        self.hardware_addr.to_driver().unwrap()
    }

    fn link_state(&mut self) -> LinkState {
        self.link.get()
    }

    // A buffer only when there is a frame to put in it, so a device with nothing
    // to receive holds none, and tests can count the pool's buffers. It is
    // starved all the while, so a buffer is kept free for it.
    fn rx_wanted(&mut self) -> RxWanted {
        let starved = self.rx_buf.borrow().is_none();
        RxWanted {
            count: (starved && !self.rx.borrow().is_empty()) as usize,
            starved,
        }
    }

    fn rx_give(&mut self, buf: DriverBuf) {
        *self.rx_buf.borrow_mut() = Some(buf);
    }

    fn receive(&mut self) -> Option<DriverBuf> {
        // With no buffer, the frame stays queued for the test to look at.
        if self.rx_buf.borrow().is_none() || self.rx.borrow().is_empty() {
            return None;
        }
        let bytes = self.rx.borrow_mut().pop_front()?;
        let mut buf = self.rx_buf.borrow_mut().take().unwrap();
        buf.set_len(bytes.len());
        buf.copy_from_slice(&bytes);
        Some(buf)
    }

    fn can_transmit(&mut self) -> bool {
        self.room.get().is_none_or(|room| room > 0)
    }

    fn transmit(&mut self, buf: DriverBuf) -> Result<(), DriverBuf> {
        assert!(
            buf.headroom() >= self.tx_headroom,
            "frame with {} bytes of headroom, the device asked for {}",
            buf.headroom(),
            self.tx_headroom
        );
        if !self.can_transmit() {
            return Err(buf);
        }
        if let Some(room) = self.room.get() {
            self.room.set(Some(room - 1));
        }
        self.tx.borrow_mut().push(buf.to_vec());
        Ok(())
    }

    fn set_multicast_filter(&mut self, addrs: &[[u8; 6]]) {
        self.mcast_filter.borrow_mut().push(addrs.to_vec());
    }
}
