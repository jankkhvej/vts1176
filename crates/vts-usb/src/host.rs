//! Finding devices, running hubs and reading keyboards and mice.
//!
//! One job runs at a time (reset a port, enumerate a device, look at a hub
//! port), as a chain of control transfers and timed waits on channel 0;
//! each keyboard or mouse is polled on a channel of its own next to it, and a network
//! adapter has two (see [`net`]). Only one split transaction is on its way
//! at a time, so a hub's transaction translator never has to juggle them.
//!
//! Hub ports are looked at in turn with GET_STATUS instead of through the
//! hub's status-change endpoint: one port event is pending at most, and a
//! hub costs no channel.
//!
//! A port whose device fails is tried again after 100 ms, 1 s and then
//! 10 s; after five failures it is left alone until the device is
//! unplugged. (Its power stays on: a hub does not see an unplugged device
//! on a port without power.)
//!
//! Only one job runs at a time, so a device that answers slowly would hold up
//! all others: its enumeration has a time limit.
//!
//! A split transaction that is given up halfway can leave its buffer in the
//! hub's translator busy, and the translator may have only two of them. So
//! once an endpoint is given up, the hub is told to clear its buffer (USB
//! 2.0, 11.17.5), before anything else gets the device's address.

use vts_core::KeyEvent;
use vts_core::mouse::MouseEvent;

use crate::hid::BootKeyboard;
use crate::hid::mouse::MouseReport;
use crate::lan95xx::Link;
use crate::{Controller, Dir, Endpoint, Kind, MAX_TRANSFER, Outcome, Pid, RootPort, Speed, Tt};

pub mod net;

/// Devices on the bus, hubs included. Addresses are 1 to this.
pub const MAX_DEVICES: usize = 8;
/// Ports used per hub.
const MAX_PORTS: usize = MAX_PORT as usize;
const MAX_PORT: u8 = 7;
/// Keyboards and mice read at the same time. A device that is both counts twice.
pub const MAX_INPUTS: usize = 4;
/// Channels used: one for control transfers, one per keyboard or mouse, two for a
/// network adapter ([`net::TX_CHANNEL`], [`net::RX_CHANNEL`]).
pub const CHANNELS: usize = 1 + MAX_INPUTS + 2;
/// Hubs behind hubs (USB 2.0, 4.1.1).
const MAX_DEPTH: usize = 5;

const CONTROL_CHANNEL: usize = 0;

const MS: u64 = 1000;
/// Contacts settle after plugging in (USB 2.0, 7.1.7.3).
const DEBOUNCE_US: u64 = 100 * MS;
/// Reset signal on the root port (7.1.7.5, TDRSTR: at least 50 ms).
const ROOT_RESET_US: u64 = 60 * MS;
/// The root port needs a moment to report itself enabled.
const ROOT_SETTLE_US: u64 = 20 * MS;
/// After a reset, before the first request (TRSTRCY).
const RESET_RECOVERY_US: u64 = 10 * MS;
/// After SET_ADDRESS (9.2.6.3: 2 ms), with some room.
const ADDRESS_RECOVERY_US: u64 = 5 * MS;
/// A hub resets a port for 10 to 20 ms (TDRST); asked this often, this
/// many times.
const PORT_RESET_POLL_US: u64 = 10 * MS;
const PORT_RESET_POLLS: u8 = 50;
/// Every hub port is looked at this often.
const SCAN_US: u64 = 100 * MS;
/// One control transfer, retries included.
const CONTROL_TIMEOUT_US: u64 = 1000 * MS;
/// From the first request to a new device until it is ready, and for the reset
/// of its port before that. Others wait for this long at most.
const ENUMERATION_US: u64 = 5000 * MS;
/// Configurations of a device that are looked at.
const MAX_CONFIGURATIONS: u8 = 4;
/// Between tries after a NAK or an error.
const RETRY_US: u64 = MS;
const MAX_ERRORS: u8 = 3;
/// A poll of a keyboard or mouse that gets no answer at all.
const POLL_TIMEOUT_US: u64 = 100 * MS;
/// Failed polls in a row before the device counts as failed.
const MAX_POLL_ERRORS: u8 = 5;
/// Keyboards and mice are polled between this often, whatever they ask for.
const MIN_INTERVAL_US: u64 = 4 * MS;
const MAX_INTERVAL_US: u64 = 16 * MS;
/// A device that worked this long starts with a clean record.
const FORGIVE_US: u64 = 30_000 * MS;

const BACK_OFF_US: [u64; 4] = [100 * MS, 1000 * MS, 10_000 * MS, 10_000 * MS];

/// The most key events from one report: all modifiers change, six keys are
/// released and six others pressed.
const REPORT_EVENTS: usize = 8 + 6 + 6;
/// The most when a keyboard goes away.
const RELEASE_EVENTS: usize = 8 + 6;
/// Key events waiting for the main loop. A keyboard is asked only while there
/// is room for all that can come, so nothing is lost: a release that got lost
/// would leave a key repeating for ever.
const KEY_QUEUE: usize = 128;
const _: () = assert!(KEY_QUEUE >= MAX_INPUTS * RELEASE_EVENTS + REPORT_EVENTS);
/// Mouse events waiting for the main loop. Movement adds up in the last one, so only clicks need
/// places.
const MOUSE_QUEUE: usize = 16;
const EVENT_QUEUE: usize = 16;
/// The longest descriptor read; a longer configuration is cut.
const BUFFER: usize = BUFFER_BYTES as usize;
const BUFFER_BYTES: u16 = 256;

/// Where a device is plugged in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    /// At the controller itself.
    Root,
    /// Address of the hub and the port on it, from 1.
    Hub(u8, u8),
}

/// What a device turned out to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// A hub.
    Hub {
        /// How many ports it has.
        ports: u8,
    },
    /// A keyboard that can be typed on.
    Keyboard,
    /// A mouse.
    Mouse,
    /// Both in one, for example the receiver of a wireless set.
    KeyboardAndMouse,
    /// The network adapter in use.
    Network,
    /// Nothing we have a driver for.
    Unused,
}

/// Why a device does not work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// It refused a request.
    Stall,
    /// No answer or damaged packets, again and again.
    Error,
    /// It took too long.
    Timeout,
    /// A descriptor that makes no sense.
    BadDescriptor,
    /// The port did not come out of reset enabled.
    NotEnabled,
    /// The port switched the device off.
    PortDisabled,
    /// Too many devices, keyboards, mice or hubs in a row.
    NoRoom,
    /// The controller's channel for it does not stop: a reset of the device may end that.
    Channel,
}

/// For the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// A device is ready.
    Attached {
        /// Where it is.
        at: At,
        /// The address it was given.
        address: u8,
        /// Its vendor's number.
        vendor: u16,
        /// Its product number.
        product: u16,
        /// How fast it is.
        speed: Speed,
        /// What it is.
        role: Role,
    },
    /// A device was pulled out.
    Detached {
        /// Where it was.
        at: At,
        /// The address it had.
        address: u8,
    },
    /// A device does not work.
    Failed {
        /// Where it is.
        at: At,
        /// What went wrong.
        why: Failure,
        /// Tries so far.
        failures: u8,
        /// It is not tried again until it is replugged.
        given_up: bool,
    },
    /// A keyboard was told which lights to show.
    Lights {
        /// Where the keyboard is.
        at: At,
        /// Its address.
        address: u8,
        /// The lights, as in [`Host::set_lights`].
        lights: u8,
        /// If not, it is not asked again until it is replugged.
        accepted: bool,
    },
    /// A hub was asked to clear a translator buffer.
    TtCleared {
        /// The hub's address.
        hub: u8,
        /// The address of the device behind it.
        address: u8,
        /// The device's endpoint.
        endpoint: u8,
        /// The hub has done it.
        accepted: bool,
    },
    /// A LAN9512's ID_REV register, just before it is attached.
    Chip {
        /// The register's value.
        id: u32,
    },
    /// The network cable's link came, went or changed.
    Link(Option<Link>),
}

/// A fixed queue. When it is full, new entries are dropped and counted.
struct Queue<T, const N: usize> {
    items: [Option<T>; N],
    first: usize,
    len: usize,
    dropped: u32,
}

impl<T: Copy, const N: usize> Queue<T, N> {
    const fn new() -> Self {
        Queue {
            items: [None; N],
            first: 0,
            len: 0,
            dropped: 0,
        }
    }

    fn push(&mut self, item: T) {
        if self.len == N {
            self.dropped = self.dropped.saturating_add(1);
            return;
        }
        if let Some(free) = self.items.get_mut((self.first + self.len) % N) {
            *free = Some(item);
            self.len += 1;
        }
    }

    fn last_mut(&mut self) -> Option<&mut T> {
        let last = self.len.checked_sub(1)?;
        self.items.get_mut((self.first + last) % N)?.as_mut()
    }

    fn pop(&mut self) -> Option<T> {
        if self.len == 0 {
            return None;
        }
        let item = self.items.get_mut(self.first).and_then(Option::take);
        self.first = (self.first + 1) % N;
        self.len -= 1;
        item
    }
}

/// The record of one port.
#[derive(Clone, Copy, Default)]
struct Port {
    /// Index of the device plugged in.
    child: Option<usize>,
    failures: u8,
    retry_at: u64,
    given_up: bool,
}

impl Port {
    fn may_try(&self, now: u64) -> bool {
        self.child.is_none() && !self.given_up && now >= self.retry_at
    }
}

#[derive(Clone, Copy)]
struct Device {
    at: At,
    speed: Speed,
    tt: Option<Tt>,
    /// Packet size of endpoint 0.
    max_packet: u16,
    vendor: u16,
    product: u16,
    role: Role,
    /// Enumeration is complete.
    ready: bool,
    since: u64,
    /// Set by a poll of a keyboard or mouse, a network transfer or a hub request that
    /// kept failing.
    failed: Option<Failure>,
    ports: [Port; MAX_PORTS],
}

/// A keyboard or a mouse.
struct Input {
    device: usize,
    ep: Endpoint,
    interface: u8,
    pid: Pid,
    interval: u64,
    next: u64,
    running: bool,
    errors: u8,
    kind: InputKind,
}

enum InputKind {
    Keyboard {
        state: BootKeyboard,
        /// The lights it shows, once it was told.
        lights: Option<u8>,
        refuses_lights: bool,
    },
    Mouse {
        /// How long its report descriptor is.
        descriptor: u16,
        report: MouseReport,
        /// The buttons that are down.
        buttons: u8,
    },
}

impl Input {
    fn is_keyboard(&self) -> bool {
        matches!(self.kind, InputKind::Keyboard { .. })
    }
}

/// A keyboard or mouse as the configuration descriptor has it.
#[derive(Clone, Copy)]
struct BootInterface {
    number: u8,
    /// Length of the report descriptor.
    descriptor: u16,
    endpoint: u8,
    max_packet: u16,
    interval: u8,
}

/// An endpoint given up in the middle of a split transaction.
#[derive(Clone, Copy)]
struct Stuck {
    tt: Tt,
    address: u8,
    endpoint: u8,
    dir: Dir,
}

impl Stuck {
    /// `None` for an endpoint that is reached without a translator.
    fn new(ep: &Endpoint, dir: Dir) -> Option<Stuck> {
        ep.tt.map(|tt| Stuck {
            tt,
            address: ep.address,
            endpoint: ep.number,
            dir,
        })
    }

    /// wValue of CLEAR_TT_BUFFER (USB 2.0, table 11-18). The endpoint type
    /// (bits 12:11) is the one in the split transactions, and those are
    /// always control (0) here, see `dwc2::hcchar`.
    fn value(&self) -> u16 {
        let dir = match self.dir {
            Dir::In => 1 << 15,
            Dir::Out => 0,
        };
        dir | u16::from(self.address) << 4 | u16::from(self.endpoint)
    }
}

/// What comes after a wait or a control transfer.
#[derive(Clone, Copy)]
enum Step {
    RootDebounced,
    RootResetDone,
    RootSettled,
    /// GET_STATUS during the scan.
    Scanned,
    /// One change bit cleared; these are left.
    ChangeCleared {
        status: u16,
        change: u16,
        left: u16,
    },
    /// A device failed: is it still there?
    AskFailed(Failure),
    /// The port of a failed device is switched off.
    PortOff,
    PortDebounced,
    PortStill,
    ResetSent,
    AskReset,
    ResetStatus,
    ResetCleared {
        speed: Speed,
    },
    Enumerate(Speed),
    DeviceHead,
    AddressSet,
    AskDevice,
    DeviceDescriptor,
    /// The configuration descriptors, one after the other until one is of
    /// use.
    ConfigHead {
        index: u8,
    },
    ConfigDescriptor {
        index: u8,
    },
    ConfigSet,
    /// For the keyboard or mouse in this slot.
    MouseDescriptor(usize),
    ProtocolSet(usize),
    IdleSet(usize),
    HubDescriptor,
    PortPowered(u8),
    HubReady,
    EcmInterface,
    EcmFilter,
    /// A step of a LAN9512's bring-up or link check.
    ChipRead,
    ChipWritten,
    ChipWaited,
    /// The keyboard in this slot was told to show these lights.
    LightsSet {
        slot: usize,
        lights: u8,
    },
    TtCleared(Stuck),
}

/// What the host does next, one thing at a time. Each step hands the next one back, so that none
/// can be forgotten: a device left between two steps would never be ready.
#[must_use = "the chain of steps ends here, if this is not stored"]
enum Job {
    /// Nothing: the chain of steps has ended.
    Idle,
    Wait(u64, Step),
    Request(Step),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Setup,
    Data,
    Status,
}

/// The control transfer on its way.
struct Control {
    ep: Endpoint,
    setup: [u8; 8],
    dir: Dir,
    len: usize,
    stage: Stage,
    pid: Pid,
    pos: usize,
    /// Bytes asked for in the running part.
    chunk: usize,
    running: bool,
    retry_at: u64,
    deadline: u64,
    errors: u8,
    /// The buffer that a broken split transaction may have left busy, until a new try
    /// has used it.
    unsettled: Option<Stuck>,
}

/// Standard, hub, HID and ECM requests (USB 2.0, 9.4 and 11.24; HID 1.11,
/// 7.2; ECM 1.2, 6.2).
mod request {
    pub(super) const GET_STATUS: u8 = 0;
    pub(super) const CLEAR_FEATURE: u8 = 1;
    pub(super) const SET_FEATURE: u8 = 3;
    pub(super) const SET_ADDRESS: u8 = 5;
    pub(super) const GET_DESCRIPTOR: u8 = 6;
    pub(super) const SET_CONFIGURATION: u8 = 9;
    pub(super) const SET_INTERFACE: u8 = 11;
    pub(super) const CLEAR_TT_BUFFER: u8 = 8;
    pub(super) const HID_SET_REPORT: u8 = 9;
    pub(super) const HID_SET_IDLE: u8 = 0x0a;
    pub(super) const HID_SET_PROTOCOL: u8 = 0x0b;
    pub(super) const ECM_SET_FILTER: u8 = 0x43;

    /// bmRequestType.
    pub(super) const TO_DEVICE: u8 = 0x00;
    pub(super) const TO_INTERFACE: u8 = 0x01;
    pub(super) const FROM_DEVICE: u8 = 0x80;
    pub(super) const FROM_INTERFACE: u8 = 0x81;
    /// A class request to an interface.
    pub(super) const TO_CLASS: u8 = 0x21;
    pub(super) const FROM_HUB: u8 = 0xa0;
    pub(super) const TO_PORT: u8 = 0x23;
    pub(super) const FROM_PORT: u8 = 0xa3;
}

mod descriptor {
    pub(super) const DEVICE: u8 = 1;
    pub(super) const CONFIGURATION: u8 = 2;
    pub(super) const INTERFACE: u8 = 4;
    pub(super) const ENDPOINT: u8 = 5;
    pub(super) const HUB: u8 = 0x29;
    /// HID 1.11, 7.1.
    pub(super) const HID: u8 = 0x21;
    pub(super) const REPORT: u8 = 0x22;
}

const CLASS_HUB: u8 = 9;
/// Protocols of a boot interface (HID 1.11, 4.3).
const KEYBOARD: u8 = 1;
const MOUSE: u8 = 2;
/// Values of SET_PROTOCOL (7.2.6).
const BOOT_PROTOCOL: u16 = 0;
const REPORT_PROTOCOL: u16 = 1;
/// SET_REPORT: an output report without a number, in the high byte.
const OUTPUT_REPORT: u16 = 2 << 8;

/// Port feature selectors and status bits (USB 2.0, tables 11-17, 11-21
/// and 11-22).
mod port {
    pub(super) const FEATURE_ENABLE: u16 = 1;
    pub(super) const FEATURE_RESET: u16 = 4;
    pub(super) const FEATURE_POWER: u16 = 8;
    /// Change bit n is cleared with feature 16 + n.
    pub(super) const FEATURE_CHANGE: u16 = 16;

    pub(super) const CONNECTED: u16 = 1 << 0;
    pub(super) const ENABLED: u16 = 1 << 1;
    pub(super) const LOW_SPEED: u16 = 1 << 9;
    pub(super) const HIGH_SPEED: u16 = 1 << 10;

    pub(super) const C_CONNECTION: u16 = 1 << 0;
    pub(super) const C_RESET: u16 = 1 << 4;
    pub(super) const CHANGES: u16 = 0x1f;
}

/// The devices on the bus, and what is going on with them.
pub struct Host {
    root: Port,
    devices: [Option<Device>; MAX_DEVICES],
    inputs: [Option<Input>; MAX_INPUTS],
    job: Job,
    control: Option<Control>,
    buffer: [u8; BUFFER],
    /// Port and device of the running job.
    at: At,
    current: usize,
    tries: u8,
    /// The hub port to look at next (device index, port from 1), and when
    /// the next round starts.
    scan: (usize, u8),
    scan_at: u64,
    /// Translator buffers to clear, by the channel that left them.
    stuck: [Option<Stuck>; CHANNELS],
    /// The lights keyboards should show.
    lights: u8,
    /// Configurations of the device being enumerated.
    configurations: u8,
    /// When the reset of the job's port has to be over.
    reset_until: u64,
    mac: Option<[u8; 6]>,
    /// Multicast groups to receive.
    groups: crate::lan95xx::Groups,
    net: Option<net::Net>,
    /// Where the board's own LAN9512 is, once it was up. From then on nothing
    /// that is plugged in elsewhere can take its place.
    net_at: Option<At>,
    net_stats: net::NetStats,
    keys: Queue<KeyEvent, KEY_QUEUE>,
    mouse: Queue<MouseEvent, MOUSE_QUEUE>,
    events: Queue<Event, EVENT_QUEUE>,
}

impl Default for Host {
    fn default() -> Self {
        Self::new()
    }
}

impl Host {
    /// Nothing is known of the bus yet.
    pub const fn new() -> Self {
        Host {
            root: Port {
                child: None,
                failures: 0,
                retry_at: 0,
                given_up: false,
            },
            devices: [None; MAX_DEVICES],
            inputs: [const { None }; MAX_INPUTS],
            job: Job::Idle,
            control: None,
            buffer: [0; BUFFER],
            at: At::Root,
            current: 0,
            tries: 0,
            scan: (0, 1),
            scan_at: 0,
            stuck: [None; CHANNELS],
            lights: 0,
            configurations: 1,
            reset_until: 0,
            mac: None,
            groups: [0; 2],
            net: None,
            net_at: None,
            net_stats: net::NetStats {
                received: 0,
                received_bytes: 0,
                bad: 0,
                sent: 0,
                sent_bytes: 0,
                errors: 0,
            },
            keys: Queue::new(),
            mouse: Queue::new(),
            events: Queue::new(),
        }
    }

    /// The next key event.
    pub fn key(&mut self) -> Option<KeyEvent> {
        self.keys.pop()
    }

    /// The next thing that a mouse has done. The buttons are those of all mice together.
    pub fn mouse(&mut self) -> Option<MouseEvent> {
        self.mouse.pop()
    }

    /// How many key events wait for [`key`](Self::key).
    pub fn waiting_keys(&self) -> usize {
        self.keys.len
    }

    /// Key events lost because nobody took them.
    pub fn dropped_keys(&self) -> u32 {
        self.keys.dropped
    }

    /// The next entry for the log.
    pub fn event(&mut self) -> Option<Event> {
        self.events.pop()
    }

    /// The lights all keyboards should show, as bits of the output report
    /// (`hid::CAPS_LOCK_LIGHT`). Keyboards plugged in later get them too.
    pub fn set_lights(&mut self, lights: u8) {
        self.lights = lights;
    }

    /// Keyboards ready to type on.
    pub fn keyboards(&self) -> usize {
        self.count(Input::is_keyboard)
    }

    /// Mice ready to use.
    pub fn mice(&self) -> usize {
        self.count(|i| !i.is_keyboard())
    }

    fn count(&self, which: impl Fn(&Input) -> bool) -> usize {
        self.inputs
            .iter()
            .flatten()
            .filter(|i| which(i) && device(&self.devices, i.device).is_some_and(|d| d.ready))
            .count()
    }

    /// Do what is due. A bounded amount of work; call it often.
    pub fn poll(&mut self, now: u64, ctl: &mut impl Controller) {
        let root = ctl.root_port();
        if self.root.child.is_some() && (!root.connected || root.changed || !root.enabled) {
            self.root_lost(now, root, ctl);
        } else if !root.connected {
            self.root = Port::default();
        }
        self.poll_inputs(now, ctl);
        self.poll_net(now, ctl);
        for _ in 0..4 {
            match self.job {
                Job::Idle => {
                    let Some(job) = self.next_job(now, root, ctl) else {
                        break;
                    };
                    self.job = job;
                }
                Job::Wait(until, step) => {
                    if now < until {
                        break;
                    }
                    self.job = self.advance(now, step, Ok(0), root, ctl);
                }
                Job::Request(step) => {
                    let split = self.control.as_ref().is_some_and(|c| c.ep.tt.is_some());
                    let Some(result) = self.run_control(now, ctl) else {
                        break;
                    };
                    self.job = self.advance(now, step, result, root, ctl);
                    if split {
                        // The next one may be a split transaction, too: keyboards come first.
                        break;
                    }
                }
            }
        }
    }

    /// When [`Host::poll`] next has something to do, apart from transfers
    /// that end (they raise an interrupt) and the root port.
    pub fn next_deadline(&self) -> Option<u64> {
        let failed = |d: &Device| d.failed.is_some();
        let at_once = self.stuck.iter().any(Option::is_some)
            || self.devices.iter().flatten().any(failed)
            || self.dark().is_some();
        let job = match self.job {
            Job::Idle if at_once => Some(0),
            Job::Idle => self.devices.iter().any(is_hub).then_some(self.scan_at),
            Job::Wait(until, _) => Some(until),
            Job::Request(_) => self.control.as_ref().map(|c| {
                if !c.running && self.may_start(&c.ep) {
                    c.retry_at.min(c.deadline)
                } else {
                    c.deadline
                }
            }),
        };
        let room = self.room_for_report();
        // A device that failed waits for `next_job`.
        let works = |slot| device(&self.devices, slot).is_some_and(|d| d.ready && !failed(d));
        let polled = self.inputs.iter().flatten().filter(|k| works(k.device));
        let inputs = polled.filter_map(|k| {
            if k.running {
                Some(k.next + POLL_TIMEOUT_US)
            } else {
                ((room || !k.is_keyboard()) && self.may_start(&k.ep)).then_some(k.next)
            }
        });
        let net = self.net.as_ref().filter(|n| works(n.device));
        let net = net.and_then(net::Net::deadline);
        inputs.chain(job).chain(net).min()
    }

    /// Whether one more report can come in and nothing would be dropped: neither
    /// from the polls that are on their way, nor if all keyboards go away.
    fn room_for_report(&self) -> bool {
        let keyboards = self.inputs.iter().flatten().filter(|i| i.is_keyboard());
        let running = keyboards.clone().filter(|k| k.running).count();
        let may_come = keyboards.count() * RELEASE_EVENTS + (running + 1) * REPORT_EVENTS;
        self.keys.len + may_come <= KEY_QUEUE
    }

    /// Whether a split transaction is on its way: a control transfer or a poll that goes
    /// through a translator is running. (A network adapter is never behind one.)
    fn split_under_way(&self) -> bool {
        let control = self.control.as_ref();
        control.is_some_and(|c| c.running && c.ep.tt.is_some())
            || self
                .inputs
                .iter()
                .flatten()
                .any(|k| k.running && k.ep.tt.is_some())
    }

    /// Whether no other split transaction is in the way. (When it ends, an
    /// interrupt says so.)
    fn may_start(&self, ep: &Endpoint) -> bool {
        ep.tt.is_none() || !self.split_under_way()
    }

    // Ports and devices.

    fn port(&mut self, at: At) -> Option<&mut Port> {
        match at {
            At::Root => Some(&mut self.root),
            At::Hub(hub, port) => self
                .devices
                .get_mut(usize::from(hub).checked_sub(1)?)?
                .as_mut()?
                .ports
                .get_mut(usize::from(port).checked_sub(1)?),
        }
    }

    /// The device on the root port was pulled out, or the port switched
    /// itself off. Everything behind it is gone.
    fn root_lost(&mut self, now: u64, root: RootPort, ctl: &mut impl Controller) {
        self.stop_job(ctl);
        if root.connected && !root.changed {
            self.job = self.fail(now, At::Root, Failure::PortDisabled, ctl);
        } else {
            self.remove(At::Root, ctl);
            self.root = Port::default();
        }
    }

    fn stop_job(&mut self, ctl: &mut impl Controller) {
        if self.control.take().is_some_and(|c| c.running) {
            ctl.cancel(CONTROL_CHANNEL);
        }
        self.job = Job::Idle;
    }

    /// Forget the device on a port and everything behind it. Held keys are
    /// released.
    #[expect(
        clippy::indexing_slicing,
        reason = "only devices from the list are children or have ports or keyboards"
    )]
    fn remove(&mut self, at: At, ctl: &mut impl Controller) {
        let Some(first) = self.port(at).and_then(|p| p.child.take()) else {
            return;
        };
        let mut gone = [false; MAX_DEVICES];
        gone[first] = true;
        // A device's hub may have a higher index: go round until no more
        // are found, at most once per level.
        for _ in 0..MAX_DEPTH {
            for (i, d) in self.devices.iter().enumerate() {
                if let Some(Device {
                    at: At::Hub(hub, _),
                    ..
                }) = d
                {
                    gone[i] |= gone[usize::from(*hub) - 1];
                }
            }
        }
        let mut released = false;
        for (slot, k) in self.inputs.iter_mut().enumerate() {
            if let Some(k) = k.take_if(|k| gone[k.device]) {
                let channel = slot + 1;
                if k.running {
                    ctl.cancel(channel);
                }
                if k.running || k.errors > 0 {
                    self.stuck[channel] = Stuck::new(&k.ep, Dir::In);
                }
                match k.kind {
                    InputKind::Keyboard { mut state, .. } => {
                        state.release_all(&mut |e| self.keys.push(e));
                    }
                    InputKind::Mouse { buttons, .. } => released |= buttons != 0,
                }
            }
        }
        if released {
            self.mouse_event(MouseEvent::default());
        }
        self.drop_net(&gone, ctl);
        // A hub that is gone has nothing to clear.
        for s in &mut self.stuck {
            s.take_if(|s| gone[usize::from(s.tt.hub) - 1]);
        }
        for (i, d) in self.devices.iter_mut().enumerate() {
            if let Some(d) = d.take_if(|_| gone[i])
                && d.ready
            {
                self.events.push(Event::Detached {
                    at: d.at,
                    address: address(i),
                });
            }
        }
    }

    /// Count a failure on a port, drop its device and set the time of the
    /// next try.
    fn fail(&mut self, now: u64, at: At, why: Failure, ctl: &mut impl Controller) -> Job {
        let worked = self
            .port(at)
            .and_then(|p| p.child)
            .and_then(|i| device(&self.devices, i))
            .is_some_and(|d| d.ready && now >= d.since + FORGIVE_US);
        self.remove(at, ctl);
        let Some(p) = self.port(at) else {
            return Job::Idle;
        };
        if worked {
            p.failures = 0;
        }
        p.failures += 1;
        match BACK_OFF_US.get(usize::from(p.failures) - 1) {
            Some(wait) => p.retry_at = now + wait,
            None => p.given_up = true,
        }
        let (failures, given_up) = (p.failures, p.given_up);
        self.events.push(Event::Failed {
            at,
            why,
            failures,
            given_up,
        });
        // The device may still listen at an address that the next one gets,
        // so its port is switched off until it is reset. (The root port has
        // no neighbours.)
        if let At::Hub(..) = at {
            self.at = at;
            return self.port_feature(
                now,
                request::CLEAR_FEATURE,
                port::FEATURE_ENABLE,
                Step::PortOff,
            );
        }
        Job::Idle
    }

    // Jobs.

    /// Pick the next job. `None` if nothing is due.
    fn next_job(&mut self, now: u64, root: RootPort, ctl: &mut impl Controller) -> Option<Job> {
        if let Some(stuck) = self.stuck.iter_mut().find_map(Option::take) {
            return Some(self.clear_tt(now, stuck));
        }
        // The hub of a failed device before the device: it would be asked about its port for ever.
        let hub_failed = |at| match at {
            At::Root => false,
            At::Hub(hub, _) => {
                device(&self.devices, index(hub)).is_some_and(|h| h.failed.is_some())
            }
        };
        let failed = self
            .devices
            .iter()
            .flatten()
            .filter(|d| !hub_failed(d.at))
            .find_map(|d| d.failed.map(|why| (d.at, why)));
        if let Some((at, why)) = failed {
            // Pulling a device out looks like a failure at first (a hub
            // answers STALL for it), so ask its port before counting one.
            return Some(if let At::Hub(..) = at {
                self.at = at;
                self.port_status(now, Step::AskFailed(why))
            } else {
                self.fail(now, at, why, ctl)
            });
        }
        if let Some(slot) = self.dark() {
            return Some(self.send_lights(now, slot));
        }
        if root.connected && self.root.may_try(now) {
            self.at = At::Root;
            return Some(Job::Wait(now + DEBOUNCE_US, Step::RootDebounced));
        }
        // Looked at while ports are scanned, so `next_deadline` need not
        // know about it: an adapter on the root port has no link to check.
        if let Some(job) = self.check_link(now) {
            return Some(job);
        }
        if now < self.scan_at {
            return None;
        }
        // The next port of this hub, or the first of the next one.
        let (mut hub, mut number) = self.scan;
        while hub < MAX_DEVICES {
            if let Some(&Device {
                role: Role::Hub { ports },
                ready: true,
                ..
            }) = device(&self.devices, hub)
                && number <= ports
            {
                self.scan = (hub, number + 1);
                self.at = At::Hub(address(hub), number);
                return Some(self.port_status(now, Step::Scanned));
            }
            (hub, number) = (hub + 1, 1);
        }
        self.scan = (0, 1);
        self.scan_at = now + SCAN_US;
        None
    }

    /// One step of the running job is done. What comes next.
    fn advance(
        &mut self,
        now: u64,
        step: Step,
        result: Result<usize, Failure>,
        root: RootPort,
        ctl: &mut impl Controller,
    ) -> Job {
        // No answer, or a short one: the hub's doing, whatever was asked about.
        let unanswered = !matches!(result, Ok(n) if n >= 4);
        let late = device(&self.devices, self.current)
            .is_some_and(|d| !d.ready && now >= d.since + ENUMERATION_US);
        let result = if late { Err(Failure::Timeout) } else { result };
        self.step(now, step, result, root, ctl)
            .unwrap_or_else(|why| {
                // A hub that does not answer about its port has failed itself,
                // or was pulled out: `next_job` finds out which.
                let asked = asks_hub(step) || matches!(step, Step::ResetStatus) && unanswered;
                if let (At::Hub(hub, _), true) = (self.at, asked)
                    && let Some(Some(d)) = self.devices.get_mut(index(hub))
                {
                    d.failed = Some(why);
                    return Job::Idle;
                }
                self.fail(now, self.at, why, ctl)
            })
    }

    fn step(
        &mut self,
        now: u64,
        step: Step,
        result: Result<usize, Failure>,
        root: RootPort,
        ctl: &mut impl Controller,
    ) -> Result<Job, Failure> {
        if let Step::LightsSet { slot, lights } = step {
            // Whatever went wrong, typing may still work: if the keyboard
            // is broken or gone, polling it will tell.
            self.lights_set(slot, lights, result.is_ok());
            return Ok(Job::Idle);
        }
        // Some keyboards and mice refuse the first three; they work anyway. A hub that
        // refuses to clear a buffer is no worse off than before.
        // The ECM filter only spares us frames.
        let optional = matches!(
            step,
            Step::MouseDescriptor(_)
                | Step::ProtocolSet(_)
                | Step::IdleSet(_)
                | Step::TtCleared(_)
                | Step::EcmFilter
        );
        let len = match result {
            Err(Failure::Stall) if optional => 0,
            r => r?,
        };
        Ok(match step {
            // The root port.
            Step::RootDebounced => self.root_debounced(now, root, ctl),
            Step::RootResetDone => {
                ctl.root_reset(false);
                Job::Wait(now + ROOT_SETTLE_US, Step::RootSettled)
            }
            Step::RootSettled => self.root_settled(now, root)?,

            // A hub port.
            Step::Scanned => {
                let (status, change) = self.status_reply(len)?;
                self.clear_change(now, status, change, change & port::CHANGES, ctl)
            }
            Step::ChangeCleared {
                status,
                change,
                left,
            } => self.clear_change(now, status, change, left, ctl),
            Step::AskFailed(why) => self.port_asked(now, len, why, ctl)?,
            Step::PortOff => Job::Idle,
            Step::PortDebounced => self.port_status(now, Step::PortStill),
            Step::PortStill => self.reset_port(now, len)?,
            Step::ResetSent => Job::Wait(now + PORT_RESET_POLL_US, Step::AskReset),
            Step::AskReset => self.port_status(now, Step::ResetStatus),
            Step::ResetStatus => self.reset_status(now, len)?,
            Step::ResetCleared { speed } => {
                Job::Wait(now + RESET_RECOVERY_US, Step::Enumerate(speed))
            }

            // Enumeration.
            Step::Enumerate(speed) => self.enumerate(now, speed)?,
            Step::DeviceHead => self.device_head(now, len)?,
            Step::AddressSet => Job::Wait(now + ADDRESS_RECOVERY_US, Step::AskDevice),
            Step::AskDevice => {
                self.get_descriptor(now, descriptor::DEVICE, 18, Step::DeviceDescriptor)?
            }
            Step::DeviceDescriptor => self.device_descriptor(now, len)?,
            Step::ConfigHead { index } => self.config_head(now, len, index)?,
            Step::ConfigDescriptor { index } => self.config_descriptor(now, len, index)?,
            Step::ConfigSet => match self.device()?.role {
                Role::Hub { .. } => self.request(
                    now,
                    [request::FROM_HUB, request::GET_DESCRIPTOR],
                    u16::from(descriptor::HUB) << 8,
                    0,
                    9,
                    Step::HubDescriptor,
                )?,
                Role::Keyboard | Role::Mouse | Role::KeyboardAndMouse => {
                    self.set_up_input(now, 0)?
                }
                Role::Network => self.start_net(now)?,
                Role::Unused => self.ready(now)?,
            },

            // Keyboards and mice, one after the other: which reports, and only on a change.
            Step::MouseDescriptor(slot) => self.mouse_descriptor(now, slot, len)?,
            Step::ProtocolSet(slot) => {
                self.input_request(now, slot, request::HID_SET_IDLE, 0, Step::IdleSet(slot))?
            }
            Step::IdleSet(slot) => self.set_up_input(now, slot + 1)?,

            // A network adapter.
            Step::EcmInterface => self.set_ecm_filter(now)?,
            Step::EcmFilter => self.ecm_ready(now)?,
            Step::ChipRead | Step::ChipWritten | Step::ChipWaited => {
                self.chip_step(now, step, len)?
            }

            // A hub: switch its ports on.
            Step::HubDescriptor => self.hub_descriptor(now, len)?,
            Step::PortPowered(done) => {
                let Role::Hub { ports } = self.device()?.role else {
                    return Err(Failure::BadDescriptor);
                };
                self.power_port(now, done + 1, ports)?
            }
            Step::HubReady => {
                self.scan_at = now;
                self.ready(now)?
            }
            Step::TtCleared(stuck) => {
                self.events.push(Event::TtCleared {
                    hub: stuck.tt.hub,
                    address: stuck.address,
                    endpoint: stuck.endpoint,
                    accepted: result.is_ok(),
                });
                Job::Idle
            }
            // Dealt with above.
            Step::LightsSet { .. } => Job::Idle,
        })
    }

    /// The root port has been still for long enough: reset it, if there is a device.
    fn root_debounced(&mut self, now: u64, root: RootPort, ctl: &mut impl Controller) -> Job {
        if !root.connected {
            return Job::Idle;
        }
        ctl.root_reset(true);
        Job::Wait(now + ROOT_RESET_US, Step::RootResetDone)
    }

    /// The reset of the root port is over.
    fn root_settled(&mut self, now: u64, root: RootPort) -> Result<Job, Failure> {
        if !root.enabled {
            return Err(Failure::NotEnabled);
        }
        Ok(Job::Wait(now, Step::Enumerate(root.speed)))
    }

    /// The state of a port whose device has failed: if it was pulled out, that is no failure.
    fn port_asked(
        &mut self,
        now: u64,
        len: usize,
        why: Failure,
        ctl: &mut impl Controller,
    ) -> Result<Job, Failure> {
        let (status, change) = self.status_reply(len)?;
        Ok(
            if status & port::CONNECTED != 0 && change & port::C_CONNECTION == 0 {
                self.fail(now, self.at, why, ctl)
            } else {
                self.clear_change(now, status, change, change & port::CHANGES, ctl)
            },
        )
    }

    /// The state of a port that should be still by now. If it is, reset it.
    fn reset_port(&mut self, now: u64, len: usize) -> Result<Job, Failure> {
        let (status, change) = self.status_reply(len)?;
        // Still moving: the next scan starts over.
        if status & port::CONNECTED == 0 || change & port::C_CONNECTION != 0 {
            return Ok(Job::Idle);
        }
        self.tries = 0;
        self.reset_until = now + ENUMERATION_US;
        Ok(self.port_feature(
            now,
            request::SET_FEATURE,
            port::FEATURE_RESET,
            Step::ResetSent,
        ))
    }

    /// Whether a port's reset is over.
    fn reset_status(&mut self, now: u64, len: usize) -> Result<Job, Failure> {
        let (status, change) = self.status_reply(len)?;
        if status & port::CONNECTED == 0 {
            return Ok(Job::Idle);
        }
        Ok(if change & port::C_RESET != 0 {
            if status & port::ENABLED == 0 {
                return Err(Failure::NotEnabled);
            }
            let speed = if status & port::LOW_SPEED != 0 {
                Speed::Low
            } else if status & port::HIGH_SPEED != 0 {
                Speed::High
            } else {
                Speed::Full
            };
            self.port_feature(
                now,
                request::CLEAR_FEATURE,
                port::FEATURE_CHANGE + lowest_bit(port::C_RESET),
                Step::ResetCleared { speed },
            )
        } else {
            self.tries += 1;
            if self.tries >= PORT_RESET_POLLS || now >= self.reset_until {
                return Err(Failure::NotEnabled);
            }
            Job::Wait(now + PORT_RESET_POLL_US, Step::AskReset)
        })
    }

    /// A new device answers at address 0 (USB 2.0, 9.1.2).
    fn enumerate(&mut self, now: u64, speed: Speed) -> Result<Job, Failure> {
        self.new_device(now, speed)?;
        let job = self.get_descriptor(now, descriptor::DEVICE, 8, Step::DeviceHead)?;
        // Not at its own address yet.
        if let Some(c) = &mut self.control {
            c.ep.address = 0;
        }
        Ok(job)
    }

    /// The first 8 bytes say how long the packets may be. Give the device its address.
    fn device_head(&mut self, now: u64, len: usize) -> Result<Job, Failure> {
        let size = u16::from(self.buffer[7]);
        if len < 8 || self.buffer[1] != descriptor::DEVICE || !matches!(size, 8 | 16 | 32 | 64) {
            return Err(Failure::BadDescriptor);
        }
        let value = u16::from(address(self.current));
        let job = self.send_request(
            now,
            [request::TO_DEVICE, request::SET_ADDRESS],
            value,
            0,
            Step::AddressSet,
        )?;
        if let Some(c) = &mut self.control {
            c.ep.address = 0;
            c.ep.max_packet = size;
        }
        self.device()?.max_packet = size;
        Ok(job)
    }

    /// Who the device is. Ask for its first configuration.
    fn device_descriptor(&mut self, now: u64, len: usize) -> Result<Job, Failure> {
        if len < 18 || self.buffer[1] != descriptor::DEVICE {
            return Err(Failure::BadDescriptor);
        }
        let (vendor, product) = (self.word(8), self.word(10));
        let d = self.device()?;
        (d.vendor, d.product) = (vendor, product);
        self.configurations = self.buffer[17].min(MAX_CONFIGURATIONS);
        self.get_configuration(now, 0, 9, Step::ConfigHead { index: 0 })
    }

    /// How long a configuration is. Ask for all of it.
    fn config_head(&mut self, now: u64, len: usize, index: u8) -> Result<Job, Failure> {
        if len < 9 || self.buffer[1] != descriptor::CONFIGURATION {
            return Err(Failure::BadDescriptor);
        }
        let total = self.word(2).clamp(9, BUFFER_BYTES);
        self.get_configuration(now, index, total, Step::ConfigDescriptor { index })
    }

    /// Take the configuration, or ask for the next one if we have no use for it.
    fn config_descriptor(&mut self, now: u64, len: usize, index: u8) -> Result<Job, Failure> {
        if len < 9 || self.buffer[1] != descriptor::CONFIGURATION {
            return Err(Failure::BadDescriptor);
        }
        self.read_configuration(now, len)?;
        let next = index + 1;
        if self.device()?.role == Role::Unused && next < self.configurations {
            return self.get_configuration(now, next, 9, Step::ConfigHead { index: next });
        }
        let value = u16::from(self.buffer[5]);
        self.send_request(
            now,
            [request::TO_DEVICE, request::SET_CONFIGURATION],
            value,
            0,
            Step::ConfigSet,
        )
    }

    /// How many ports a hub has: switch them on.
    fn hub_descriptor(&mut self, now: u64, len: usize) -> Result<Job, Failure> {
        if len < 7 || self.buffer[1] != descriptor::HUB {
            return Err(Failure::BadDescriptor);
        }
        let ports = self.buffer[2].min(MAX_PORT);
        // Time until power is good, in 2 ms; at least 20 ms.
        self.tries = self.buffer[5].max(10);
        self.device()?.role = Role::Hub { ports };
        self.power_port(now, 1, ports)
    }

    /// The device being enumerated.
    fn device(&mut self) -> Result<&mut Device, Failure> {
        self.devices
            .get_mut(self.current)
            .and_then(Option::as_mut)
            .ok_or(Failure::NoRoom)
    }

    #[expect(clippy::indexing_slicing, reason = "constant places near the start")]
    fn word(&self, at: usize) -> u16 {
        u16::from_le_bytes([self.buffer[at], self.buffer[at + 1]])
    }

    fn status_reply(&self, len: usize) -> Result<(u16, u16), Failure> {
        if len < 4 {
            return Err(Failure::BadDescriptor);
        }
        Ok((self.word(0), self.word(2)))
    }

    /// Clear a port's change bits one by one, then act on what they said.
    fn clear_change(
        &mut self,
        now: u64,
        status: u16,
        change: u16,
        left: u16,
        ctl: &mut impl Controller,
    ) -> Job {
        if left != 0 {
            let bit = lowest_bit(left);
            return self.port_feature(
                now,
                request::CLEAR_FEATURE,
                port::FEATURE_CHANGE + bit,
                Step::ChangeCleared {
                    status,
                    change,
                    left: left & (left - 1),
                },
            );
        }
        let at = self.at;
        let connected = status & port::CONNECTED != 0;
        let replugged = change & port::C_CONNECTION != 0;
        if self.port(at).is_some_and(|p| p.child.is_some()) {
            if connected && !replugged {
                if status & port::ENABLED == 0 {
                    return self.fail(now, at, Failure::PortDisabled, ctl);
                }
                return Job::Idle;
            }
            self.remove(at, ctl);
        }
        let Some(p) = self.port(at) else {
            return Job::Idle;
        };
        if !connected || replugged {
            *p = Port::default();
        }
        // A buffer to clear goes first, as the next device gets the same
        // address; the next scan comes back here.
        if connected && p.may_try(now) && self.stuck.iter().all(Option::is_none) {
            return Job::Wait(now + DEBOUNCE_US, Step::PortDebounced);
        }
        Job::Idle
    }

    fn new_device(&mut self, now: u64, speed: Speed) -> Result<(), Failure> {
        let tt = match self.at {
            At::Root => None,
            _ if speed == Speed::High => None,
            At::Hub(hub, port) => match device(&self.devices, index(hub)) {
                // The nearest high-speed hub on the way translates.
                Some(h) if h.speed == Speed::High => Some(Tt { hub, port }),
                Some(h) => h.tt,
                None => return Err(Failure::NoRoom),
            },
        };
        let mut depth = 0;
        let mut at = self.at;
        while let At::Hub(hub, _) = at
            && depth <= MAX_DEPTH
        {
            depth += 1;
            at = device(&self.devices, index(hub)).map_or(At::Root, |h| h.at);
        }
        let mut places = self.devices.iter_mut().enumerate();
        let free = places.find(|(_, d)| d.is_none());
        let Some((index, free)) = free.filter(|_| depth <= MAX_DEPTH) else {
            return Err(Failure::NoRoom);
        };
        *free = Some(Device {
            at: self.at,
            speed,
            tt,
            // Enough for the first 8 bytes at any speed (5.5.3).
            max_packet: if speed == Speed::High { 64 } else { 8 },
            vendor: 0,
            product: 0,
            role: Role::Unused,
            ready: false,
            since: now,
            failed: None,
            ports: [Port::default(); MAX_PORTS],
        });
        self.current = index;
        if let Some(p) = self.port(self.at) {
            p.child = Some(index);
        }
        Ok(())
    }

    /// Find out what the device is from its configuration descriptor.
    fn read_configuration(&mut self, now: u64, len: usize) -> Result<(), Failure> {
        let mut role = Role::Unused;
        // The boot interface that the descriptors are about, and the first keyboard and mouse.
        let mut interface = None;
        let mut found = [None; 2];
        for d in descriptors(self.buffer.get(..len).unwrap_or(&self.buffer)) {
            match *d {
                [
                    _,
                    descriptor::INTERFACE,
                    number,
                    setting,
                    _,
                    class,
                    subclass,
                    protocol,
                    _,
                    ..,
                ] => {
                    interface = None;
                    // Alternate setting 0 is the one in use.
                    if setting == 0 && class == CLASS_HUB {
                        role = Role::Hub { ports: 0 };
                    }
                    // Class HID, boot interface.
                    if setting == 0
                        && [class, subclass] == [3, 1]
                        && matches!(protocol, KEYBOARD | MOUSE)
                    {
                        interface = Some((number, protocol, 0));
                    }
                }
                [
                    _,
                    descriptor::HID,
                    _,
                    _,
                    _,
                    _,
                    descriptor::REPORT,
                    l0,
                    l1,
                    ..,
                ] => {
                    if let Some((_, _, length)) = &mut interface {
                        *length = u16::from_le_bytes([l0, l1]);
                    }
                }
                // Its interrupt IN endpoint.
                [_, descriptor::ENDPOINT, address, kind, m0, m1, interval, ..]
                    if address & 0x80 != 0 && kind & 3 == 3 =>
                {
                    if let Some((number, protocol, length)) = interface.take() {
                        let [keyboard, mouse] = &mut found;
                        let place = if protocol == MOUSE { mouse } else { keyboard };
                        place.get_or_insert(BootInterface {
                            number,
                            descriptor: length,
                            endpoint: address & 0xf,
                            max_packet: u16::from_le_bytes([m0, m1]) & 0x7ff,
                            interval,
                        });
                    }
                }
                _ => {}
            }
        }
        if role == Role::Unused {
            role = self.new_inputs(now, found)?;
        }
        if role == Role::Unused {
            role = self.net_role(now, len).unwrap_or(role);
        }
        self.device()?.role = role;
        Ok(())
    }

    /// Slots for the device's keyboard and mouse.
    fn new_inputs(
        &mut self,
        now: u64,
        [keyboard, mouse]: [Option<BootInterface>; 2],
    ) -> Result<Role, Failure> {
        let has_keyboard = match keyboard {
            Some(k) => {
                let kind = InputKind::Keyboard {
                    state: BootKeyboard::default(),
                    lights: None,
                    refuses_lights: false,
                };
                self.new_input(now, k, kind)?;
                true
            }
            None => false,
        };
        let has_mouse = match mouse {
            Some(m) => {
                let kind = InputKind::Mouse {
                    descriptor: m.descriptor,
                    report: MouseReport::BOOT,
                    buttons: 0,
                };
                match self.new_input(now, m, kind) {
                    Ok(()) => true,
                    // The keyboard is worth more than the mouse.
                    Err(_) if has_keyboard => false,
                    Err(e) => return Err(e),
                }
            }
            None => false,
        };
        Ok(match (has_keyboard, has_mouse) {
            (true, true) => Role::KeyboardAndMouse,
            (true, false) => Role::Keyboard,
            (false, true) => Role::Mouse,
            (false, false) => Role::Unused,
        })
    }

    fn new_input(
        &mut self,
        now: u64,
        interface: BootInterface,
        kind: InputKind,
    ) -> Result<(), Failure> {
        if !(1..=64).contains(&interface.max_packet) {
            return Err(Failure::BadDescriptor);
        }
        let index = self.current;
        let d = *self.device()?;
        let slot = self
            .inputs
            .iter_mut()
            .find(|k| k.is_none())
            .ok_or(Failure::NoRoom)?;
        *slot = Some(Input {
            device: index,
            ep: Endpoint {
                address: address(index),
                number: interface.endpoint,
                kind: Kind::Interrupt,
                speed: d.speed,
                max_packet: interface.max_packet,
                tt: d.tt,
            },
            interface: interface.number,
            pid: Pid::Data0,
            interval: interval_us(d.speed, interface.interval),
            next: now,
            running: false,
            errors: 0,
            kind,
        });
        Ok(())
    }

    fn power_port(&mut self, now: u64, number: u8, ports: u8) -> Result<Job, Failure> {
        if number > ports {
            let wait = u64::from(self.tries) * 2 * MS;
            return Ok(Job::Wait(now + wait, Step::HubReady));
        }
        self.send_request(
            now,
            [request::TO_PORT, request::SET_FEATURE],
            port::FEATURE_POWER,
            u16::from(number),
            Step::PortPowered(number),
        )
    }

    /// The device's chain of steps has ended.
    fn ready(&mut self, now: u64) -> Result<Job, Failure> {
        let address = address(self.current);
        let d = self.device()?;
        d.ready = true;
        d.since = now;
        let event = Event::Attached {
            at: d.at,
            address,
            vendor: d.vendor,
            product: d.product,
            speed: d.speed,
            role: d.role,
        };
        self.events.push(event);
        self.remember_adapter();
        Ok(Job::Idle)
    }

    // Requests.

    fn get_descriptor(&mut self, now: u64, kind: u8, len: u16, then: Step) -> Result<Job, Failure> {
        self.request(
            now,
            [request::FROM_DEVICE, request::GET_DESCRIPTOR],
            u16::from(kind) << 8,
            0,
            len,
            then,
        )
    }

    fn get_configuration(
        &mut self,
        now: u64,
        index: u8,
        len: u16,
        then: Step,
    ) -> Result<Job, Failure> {
        self.request(
            now,
            [request::FROM_DEVICE, request::GET_DESCRIPTOR],
            u16::from(descriptor::CONFIGURATION) << 8 | u16::from(index),
            0,
            len,
            then,
        )
    }

    /// A request without data to the device being enumerated.
    fn send_request(
        &mut self,
        now: u64,
        what: [u8; 2],
        value: u16,
        index: u16,
        then: Step,
    ) -> Result<Job, Failure> {
        self.request(now, what, value, index, 0, then)
    }

    /// Set up the device's next keyboard or mouse, from this slot on. After the last one the
    /// device is ready.
    fn set_up_input(&mut self, now: u64, from: usize) -> Result<Job, Failure> {
        let current = self.current;
        let mut slots = self.inputs.iter().enumerate().skip(from);
        let next = slots.find_map(|(slot, i)| {
            let i = i.as_ref().filter(|i| i.device == current)?;
            Some((slot, i))
        });
        let Some((slot, input)) = next else {
            return self.ready(now);
        };
        match input.kind {
            InputKind::Keyboard { .. } | InputKind::Mouse { descriptor: 0, .. } => {
                self.set_protocol(now, slot, BOOT_PROTOCOL)
            }
            InputKind::Mouse { descriptor, .. } => {
                let interface = u16::from(input.interface);
                self.request(
                    now,
                    [request::FROM_INTERFACE, request::GET_DESCRIPTOR],
                    u16::from(descriptor::REPORT) << 8,
                    interface,
                    descriptor.min(BUFFER_BYTES),
                    Step::MouseDescriptor(slot),
                )
            }
        }
    }

    /// A mouse's report descriptor, or nothing if it refused to give it.
    fn mouse_descriptor(&mut self, now: u64, slot: usize, len: usize) -> Result<Job, Failure> {
        let descriptor = self.buffer.get(..len).unwrap_or(&self.buffer);
        let own = MouseReport::from_descriptor(descriptor);
        if let Some(Some(input)) = self.inputs.get_mut(slot)
            && let InputKind::Mouse { report, .. } = &mut input.kind
        {
            *report = own.unwrap_or(MouseReport::BOOT);
        }
        let protocol = own.map_or(BOOT_PROTOCOL, |_| REPORT_PROTOCOL);
        self.set_protocol(now, slot, protocol)
    }

    fn set_protocol(&mut self, now: u64, slot: usize, protocol: u16) -> Result<Job, Failure> {
        self.input_request(
            now,
            slot,
            request::HID_SET_PROTOCOL,
            protocol,
            Step::ProtocolSet(slot),
        )
    }

    /// A HID request without data to the interface of a keyboard or mouse.
    fn input_request(
        &mut self,
        now: u64,
        slot: usize,
        what: u8,
        value: u16,
        then: Step,
    ) -> Result<Job, Failure> {
        let Some(Some(input)) = self.inputs.get(slot) else {
            return Err(Failure::NoRoom);
        };
        let interface = u16::from(input.interface);
        self.send_request(now, [request::TO_CLASS, what], value, interface, then)
    }

    /// Something from the mouse in a slot that has its new buttons already: movement adds up as
    /// long as no button changes.
    fn mouse_event(&mut self, event: MouseEvent) {
        let buttons = self.inputs.iter().flatten().map(|i| match i.kind {
            InputKind::Mouse { buttons, .. } => buttons,
            InputKind::Keyboard { .. } => 0,
        });
        let event = MouseEvent {
            buttons: buttons.fold(0, |all, b| all | b),
            ..event
        };
        let is_full = self.mouse.len == MOUSE_QUEUE;
        if let Some(last) = self.mouse.last_mut()
            // Too many clicks at once: the last state must be right.
            && (last.buttons == event.buttons || is_full)
        {
            *last = MouseEvent {
                buttons: event.buttons,
                dx: last.dx.saturating_add(event.dx),
                dy: last.dy.saturating_add(event.dy),
                wheel: last.wheel.saturating_add(event.wheel),
            };
        } else {
            self.mouse.push(event);
        }
    }

    /// A keyboard that does not show the lights it should.
    fn dark(&self) -> Option<usize> {
        self.inputs.iter().position(|i| {
            i.as_ref().is_some_and(|i| {
                let InputKind::Keyboard {
                    lights,
                    refuses_lights,
                    ..
                } = i.kind
                else {
                    return false;
                };
                !refuses_lights
                    && lights != Some(self.lights)
                    && device(&self.devices, i.device)
                        .is_some_and(|d| d.ready && d.failed.is_none())
            })
        })
    }

    fn send_lights(&mut self, now: u64, slot: usize) -> Job {
        let Some(Some(k)) = self.inputs.get(slot) else {
            return Job::Idle;
        };
        let (device, interface, lights) = (k.device, k.interface, self.lights);
        self.current = device;
        let job = self.request(
            now,
            [request::TO_CLASS, request::HID_SET_REPORT],
            OUTPUT_REPORT,
            u16::from(interface),
            1,
            Step::LightsSet { slot, lights },
        );
        self.buffer[0] = lights;
        // Without its device there are no lights to set.
        job.unwrap_or(Job::Idle)
    }

    fn lights_set(&mut self, slot: usize, lights: u8, accepted: bool) {
        let Some(Some(k)) = self.inputs.get_mut(slot) else {
            return;
        };
        if let InputKind::Keyboard {
            lights: shown,
            refuses_lights,
            ..
        } = &mut k.kind
        {
            *shown = Some(lights);
            *refuses_lights = !accepted;
        }
        if let Some(d) = device(&self.devices, k.device) {
            self.events.push(Event::Lights {
                at: d.at,
                address: address(k.device),
                lights,
                accepted,
            });
        }
    }

    /// Ask the hub to clear a translator buffer. Hubs are used with their
    /// first interface setting, where one translator serves all ports; it
    /// is number 1 (11.23.1 and 11.24.2.3).
    fn clear_tt(&mut self, now: u64, stuck: Stuck) -> Job {
        self.at = At::Hub(stuck.tt.hub, stuck.tt.port);
        self.current = index(stuck.tt.hub);
        self.send_request(
            now,
            [request::TO_PORT, request::CLEAR_TT_BUFFER],
            stuck.value(),
            1,
            Step::TtCleared(stuck),
        )
        // A hub that is gone has nothing to clear.
        .unwrap_or(Job::Idle)
    }

    /// GET_STATUS of the job's hub port.
    fn port_status(&mut self, now: u64, then: Step) -> Job {
        self.hub_request(now, [request::FROM_PORT, request::GET_STATUS], 0, 4, then)
    }

    fn port_feature(&mut self, now: u64, what: u8, feature: u16, then: Step) -> Job {
        self.hub_request(now, [request::TO_PORT, what], feature, 0, then)
    }

    /// A request about the job's port. Without its hub there is no such port any more, and
    /// nothing of it is left to finish.
    fn hub_request(&mut self, now: u64, what: [u8; 2], value: u16, len: u16, then: Step) -> Job {
        let At::Hub(hub, port) = self.at else {
            return Job::Idle;
        };
        let current = core::mem::replace(&mut self.current, index(hub));
        let job = self.request(now, what, value, u16::from(port), len, then);
        self.current = current;
        job.unwrap_or(Job::Idle)
    }

    /// Start a control transfer to the current device. `len` bytes come
    /// back into the buffer, or go out from it (the caller fills it in
    /// afterwards), as `kind` says.
    fn request(
        &mut self,
        now: u64,
        [kind, what]: [u8; 2],
        value: u16,
        index: u16,
        len: u16,
        then: Step,
    ) -> Result<Job, Failure> {
        let Some(d) = device(&self.devices, self.current) else {
            return Err(Failure::NoRoom);
        };
        let ([v0, v1], [i0, i1], [l0, l1]) =
            (value.to_le_bytes(), index.to_le_bytes(), len.to_le_bytes());
        self.buffer.iter_mut().take(len.into()).for_each(|b| *b = 0);
        self.control = Some(Control {
            ep: Endpoint {
                address: address(self.current),
                number: 0,
                kind: Kind::Control,
                speed: d.speed,
                max_packet: d.max_packet,
                tt: d.tt,
            },
            setup: [kind, what, v0, v1, i0, i1, l0, l1],
            dir: if kind & request::FROM_DEVICE != 0 {
                Dir::In
            } else {
                Dir::Out
            },
            len: usize::from(len).min(BUFFER),
            stage: Stage::Setup,
            pid: Pid::Setup,
            pos: 0,
            chunk: 0,
            running: false,
            retry_at: now,
            deadline: now + CONTROL_TIMEOUT_US,
            errors: 0,
            unsettled: None,
        });
        Ok(Job::Request(then))
    }

    /// Move the control transfer on. Its result, once it has ended.
    fn run_control(
        &mut self,
        now: u64,
        ctl: &mut impl Controller,
    ) -> Option<Result<usize, Failure>> {
        let Some(c) = &mut self.control else {
            return Some(Err(Failure::Error));
        };
        if c.running {
            let Some(outcome) = ctl.poll(CONTROL_CHANNEL) else {
                if now < c.deadline {
                    return None;
                }
                ctl.cancel(CONTROL_CHANNEL);
                self.stuck[CONTROL_CHANNEL] = Stuck::new(&c.ep, c.packet_dir());
                self.control = None;
                return Some(Err(Failure::Timeout));
            };
            c.running = false;
            let stuck = Stuck::new(&c.ep, c.packet_dir());
            let ended = c.on_outcome(now, outcome, ctl, &mut self.buffer);
            if outcome == Outcome::Error {
                c.unsettled = stuck;
            }
            if ended == Some(Err(Failure::Error)) {
                self.stuck[CONTROL_CHANNEL] = stuck;
            }
            if ended.is_some() {
                self.control = None;
                return ended;
            }
        }
        // Of another channel: this one is not running.
        let busy = self.split_under_way();
        let c = self.control.as_mut()?;
        if now >= c.deadline {
            // No new try comes that would use the buffer again.
            self.stuck[CONTROL_CHANNEL] = c.unsettled;
            self.control = None;
            return Some(Err(Failure::Timeout));
        }
        let blocked = c.ep.tt.is_some() && busy;
        if now >= c.retry_at && !blocked && !c.start(ctl, &self.buffer) {
            c.retry_at = now + RETRY_US;
        }
        None
    }

    // Keyboards and mice.

    fn poll_inputs(&mut self, now: u64, ctl: &mut impl Controller) {
        for slot in 0..MAX_INPUTS {
            let channel = slot + 1;
            let room = self.room_for_report();
            let busy = self.split_under_way();
            let Some(Some(k)) = self.inputs.get_mut(slot) else {
                continue;
            };
            let room = room || !k.is_keyboard();
            // Not configured yet, or about to be dropped.
            let Some(Some(device)) = self.devices.get_mut(k.device) else {
                continue;
            };
            if !device.ready || device.failed.is_some() {
                continue;
            }
            if k.running {
                let outcome = match ctl.poll(channel) {
                    Some(o) => o,
                    None if now < k.next + POLL_TIMEOUT_US => continue,
                    None => {
                        ctl.cancel(channel);
                        Outcome::Error
                    }
                };
                k.running = false;
                let mut moved = None;
                match outcome {
                    Outcome::Done { len, next } => {
                        k.pid = next;
                        k.errors = 0;
                        let data = ctl.data(channel);
                        let report = data.get(..len).unwrap_or(data);
                        match &mut k.kind {
                            InputKind::Keyboard { state, .. } => {
                                state.report(report, &mut |e| self.keys.push(e));
                            }
                            InputKind::Mouse {
                                report: layout,
                                buttons,
                                ..
                            } => {
                                moved = layout.read(report);
                                if let Some(event) = &moved {
                                    *buttons = event.buttons;
                                }
                            }
                        }
                    }
                    Outcome::Nak => k.errors = 0,
                    Outcome::Stall => device.failed = Some(Failure::Stall),
                    Outcome::Error => {
                        k.errors += 1;
                        if k.errors >= MAX_POLL_ERRORS {
                            device.failed = Some(Failure::Error);
                        }
                    }
                }
                // Keep the pace, but do not catch up on missed polls.
                k.next = (k.next + k.interval).max(now);
                if let Some(event) = moved {
                    self.mouse_event(event);
                }
                continue;
            }
            if room && now >= k.next && !(k.ep.tt.is_some() && busy) {
                let len = usize::from(k.ep.max_packet);
                if ctl.start(channel, &k.ep, Dir::In, k.pid, &[], len) {
                    k.running = true;
                    k.next = now;
                } else {
                    if ctl.stuck(channel) {
                        device.failed = Some(Failure::Channel);
                    }
                    k.next = now + RETRY_US;
                }
            }
        }
    }
}

impl Control {
    /// Which way the packets of the running part go.
    fn packet_dir(&self) -> Dir {
        match self.stage {
            Stage::Setup => Dir::Out,
            Stage::Data => self.dir,
            // Against the direction of the data; In without data.
            Stage::Status if self.len > 0 && self.dir == Dir::In => Dir::Out,
            Stage::Status => Dir::In,
        }
    }

    /// Start the next part. False if the channel is busy.
    fn start(&mut self, ctl: &mut impl Controller, buffer: &[u8; BUFFER]) -> bool {
        let ep = self.ep;
        let (out, len): (&[u8], usize) = match self.stage {
            Stage::Setup => (&self.setup, 8),
            Stage::Data => {
                // The hub's translator takes one packet at a time.
                let max = match ep.tt {
                    Some(_) => usize::from(ep.max_packet),
                    None => MAX_TRANSFER,
                };
                let len = (self.len - self.pos).min(max);
                match self.dir {
                    Dir::In => (&[], len),
                    Dir::Out => (buffer.get(self.pos..self.pos + len).unwrap_or(&[]), len),
                }
            }
            Stage::Status => (&[], 0),
        };
        let dir = self.packet_dir();
        self.chunk = len;
        self.running = ctl.start(CONTROL_CHANNEL, &ep, dir, self.pid, out, len);
        self.running
    }

    fn on_outcome(
        &mut self,
        now: u64,
        outcome: Outcome,
        ctl: &mut impl Controller,
        buffer: &mut [u8; BUFFER],
    ) -> Option<Result<usize, Failure>> {
        match outcome {
            Outcome::Stall => return Some(Err(Failure::Stall)),
            Outcome::Nak => {
                // Whether the controller ever stops in the middle is not known. The device
                // would go on after what it has sent, but that data is not given to us: start
                // again.
                if self.stage == Stage::Data && ctl.packets_moved(CONTROL_CHANNEL) > 0 {
                    (self.stage, self.pid, self.pos) = (Stage::Setup, Pid::Setup, 0);
                }
                self.retry_at = now + RETRY_US;
            }
            Outcome::Error => {
                self.errors += 1;
                if self.errors >= MAX_ERRORS {
                    return Some(Err(Failure::Error));
                }
                // From the start: a new SETUP is always accepted.
                (self.stage, self.pid, self.pos) = (Stage::Setup, Pid::Setup, 0);
                self.retry_at = now + RETRY_US;
            }
            Outcome::Done { len, next } => match self.stage {
                Stage::Setup => {
                    self.pid = Pid::Data1;
                    self.stage = if self.len > 0 {
                        Stage::Data
                    } else {
                        Stage::Status
                    };
                }
                Stage::Data => {
                    let n = match self.dir {
                        Dir::Out => len.min(self.chunk),
                        Dir::In => {
                            let data = ctl.data(CONTROL_CHANNEL);
                            let n = len.min(self.chunk).min(data.len());
                            let to = buffer.iter_mut().skip(self.pos);
                            to.zip(data).take(n).for_each(|(to, from)| *to = *from);
                            n
                        }
                    };
                    self.pos += n;
                    self.pid = next;
                    if self.pos >= self.len || n < self.chunk {
                        (self.stage, self.pid) = (Stage::Status, Pid::Data1);
                    }
                }
                Stage::Status => return Some(Ok(self.pos)),
            },
        }
        None
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "there are far fewer devices"
)]
fn address(index: usize) -> u8 {
    index as u8 + 1
}

/// The device's place for an address. Nothing has address 0.
fn index(address: u8) -> usize {
    usize::from(address).wrapping_sub(1)
}

fn device(devices: &[Option<Device>], index: usize) -> Option<&Device> {
    devices.get(index)?.as_ref()
}

#[expect(clippy::cast_possible_truncation, reason = "at most 16")]
fn lowest_bit(bits: u16) -> u16 {
    bits.trailing_zeros() as u16
}

/// The descriptors in a configuration, each at least 2 bytes long; ends at
/// one that makes no sense.
fn descriptors(mut rest: &[u8]) -> impl Iterator<Item = &[u8]> {
    core::iter::from_fn(move || {
        let size = usize::from(*rest.first()?);
        if size < 2 {
            return None;
        }
        let (d, after) = rest.split_at_checked(size)?;
        rest = after;
        Some(d)
    })
}

fn is_hub(d: &Option<Device>) -> bool {
    matches!(
        d,
        Some(Device {
            role: Role::Hub { .. },
            ready: true,
            ..
        })
    )
}

/// Steps that end a request to the hub rather than to the device on its
/// port.
fn asks_hub(step: Step) -> bool {
    matches!(
        step,
        Step::Scanned
            | Step::AskFailed(_)
            | Step::ChangeCleared { .. }
            | Step::PortOff
            | Step::PortStill
            | Step::ResetSent
            | Step::ResetCleared { .. }
            | Step::TtCleared(_)
    )
}

/// Time between polls from bInterval (USB 2.0, table 9-13).
fn interval_us(speed: Speed, interval: u8) -> u64 {
    let us = match speed {
        Speed::High => 125u64 << (interval.clamp(1, 16) - 1),
        _ => u64::from(interval) * MS,
    };
    us.clamp(MIN_INTERVAL_US, MAX_INTERVAL_US)
}

#[cfg(test)]
mod tests;
