//! The keyboard phase of the main loop: USB devices, key events, layouts
//! and autorepeat, up to the bytes for the host. The network adapter hangs
//! on the same USB, so its phase (net.rs) is reached through here too.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use core::fmt::Write;

use vts_core::KeyEvent;
use vts_core::Modifiers;
use vts_core::idle::Idle;
use vts_core::keyboard::{
    Autorepeat, KeyBytes, KeyEncoder, KeyModes, Layout, is_copy_key, is_paste_key, is_setup_key,
};
use vts_core::layoutbar::LayoutBar;
use vts_core::mouse::Pointer;
use vts_core::mousereport::{Around, MouseModes, Reporter};
use vts_core::mouseselect::{Action, Selector};
use vts_core::selftest::{Part, SelfTest};
use vts_core::settings::Settings;
use vts_core::strings::Locale;
use vts_crypto::SigningKey;
use vts_crypto::random::Random;
use vts_files::{Done, Error};
use vts_session::Trouble;
use vts_session::seed_file::{self, SeedFile};
use vts_usb::hid;
use vts_usb::host::{At, Event, Host, Role};

use crate::files::{Files, Who};
use crate::net::{LinkText, Network};
use crate::setup::Setup;
use crate::ssh::{self, Ssh};
use crate::text::Line;
use crate::usb::{self, Usb};
use crate::{console, mailbox, rng, timer};

/// Key events handled per frame at most; the rest waits in the queue.
const KEYS_PER_FRAME: usize = 16;
/// The same for the mouse. Movement adds up while it waits.
const MOUSE_PER_FRAME: usize = 16;

/// What is on the display, for the mouse.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Front {
    /// The host's screen.
    Host,
    /// Its text, but the user looks back or copies.
    View,
    /// The setup menu.
    Menu,
}

/// What happened on the keyboard.
#[derive(Default)]
pub(crate) struct Pressed {
    pub any: bool,
    /// The setup key. What was typed after it comes with the next call.
    pub setup: bool,
    /// The paste key. As with the setup key.
    pub paste: bool,
    /// The key for copy mode, likewise.
    pub copy: bool,
}

pub(crate) struct Input {
    usb: Option<Usb>,
    host: Host,
    encoder: KeyEncoder,
    bar: LayoutBar,
    pointer: Pointer,
    reporter: Reporter,
    selector: Selector,
    /// The modifier keys that are held.
    modifiers: Modifiers,
    repeat: Autorepeat,
    /// Ctrl+Shift+F3 is a setup key, too.
    setup_f3: bool,
    /// `vts.keylog=on`: key usages and the mouse go to the serial log. For tests; it
    /// shows everything that is typed.
    keylog: bool,
    pub presses: u32,
    /// Behind the same USB controller.
    network: Network,
    /// Random numbers for the network and for keys. The times of key events
    /// go into it.
    random: Random,
    seed: SeedFile,
    /// The host to connect to.
    ssh: Option<ssh::Config>,
    /// Whether the hardware's random numbers are good, once that is known.
    random_ok: Option<bool>,
}

impl Input {
    /// Set the USB controller up and say how it went. Without one the
    /// terminal runs on, just without a keyboard.
    pub(crate) fn new(
        keylog: bool,
        settings: &Settings<'_>,
        lookup: Option<&'static str>,
    ) -> Box<Self> {
        let layouts = settings.layouts.as_slice();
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
        let mut host = Host::new();
        let mac = mailbox::mac_address();
        match mac {
            Some(mac) => host.set_mac(mac),
            None => {
                let _ = write!(console::Log, "network: off, no Ethernet address\r\n");
            }
        }
        let encoder = KeyEncoder::new(layouts, settings.switch);
        log_layouts(&encoder, &mut console::Log);
        Box::new(Input {
            usb,
            host,
            encoder,
            bar: LayoutBar::default(),
            pointer: Pointer::default(),
            reporter: Reporter::default(),
            selector: Selector::default(),
            modifiers: Modifiers::default(),
            repeat: Autorepeat::default(),
            setup_f3: settings.setup_f3,
            keylog,
            presses: 0,
            network: Network::new(mac, settings.network, lookup),
            random: Random::new(),
            seed: SeedFile::new(false),
            ssh: None,
            random_ok: None,
        })
    }

    /// The contents of the seed file, before the first random number is made.
    pub(crate) fn set_seed(&mut self, seed: &[u8; seed_file::BYTES]) {
        self.random.seed_file(seed);
        self.seed = SeedFile::new(true);
    }

    /// The cryptography gives wrong results: no keys and no network until the next boot.
    pub(crate) fn no_cryptography(&mut self) {
        self.random.give_up();
        self.network.turn_off(Trouble::BadCrypto);
    }

    pub(crate) fn set_ssh(&mut self, config: Option<ssh::Config>) {
        self.ssh = config;
    }

    /// Start the SSH session for a terminal of this size. False: there is no
    /// host, and the demo runs instead.
    pub(crate) fn start_session(&mut self, size: (u16, u16), locale: Locale, demo: bool) -> bool {
        let config = self.ssh.take();
        if demo && config.is_none() {
            return false;
        }
        self.network.set_ssh(Ssh::new(config, locale, size));
        // Passwords are typed from now on.
        self.keylog = false;
        self.network.wake();
        true
    }

    /// Why the session has no connection, if that is for the setup menu. Once.
    pub(crate) fn take_trouble(&mut self) -> Option<(Trouble, String)> {
        self.network.ssh()?.take_trouble()
    }

    /// The session waits for the network.
    pub(crate) fn is_offline(&mut self) -> bool {
        self.network.ssh().is_some_and(|ssh| ssh.is_offline())
    }

    /// Work with other settings. `host` is for the next connection.
    pub(crate) fn use_settings(
        &mut self,
        settings: &Settings<'_>,
        host: Option<ssh::Config>,
        log: &mut impl Write,
    ) {
        self.setup_f3 = settings.setup_f3;
        let layouts = settings.layouts.as_slice();
        if self.encoder.layouts() != layouts || self.encoder.switch != settings.switch {
            self.encoder.set_layouts(layouts, settings.switch);
            log_layouts(&self.encoder, log);
        }
        self.network.set_settings(settings.network);
        if let Some(ssh) = self.network.ssh() {
            ssh.session.set_locale(settings.locale);
            ssh.set_next(host);
            self.network.wake();
        } else {
            self.ssh = host;
        }
    }

    /// Go on with a new SSH key, if the user makes one in the menu. Once per frame.
    pub(crate) fn work_on_key(&mut self, setup: &mut Setup) {
        setup.work(&mut self.random);
    }

    /// Log in with this key from the next connection on. Without a session the key is read
    /// from the card when there is one, and its passphrase is asked for.
    pub(crate) fn use_key(&mut self, key: Arc<SigningKey>) {
        if let Some(ssh) = self.network.ssh() {
            ssh.session.use_key(key);
        }
    }

    /// Ask about the host's key again.
    pub(crate) fn forget_host_key(&mut self) {
        if let Some(ssh) = self.network.ssh() {
            ssh.session.forget_host_key();
        }
    }

    /// The terminal has another size: the host must know.
    pub(crate) fn resize(&mut self, (cols, rows): (u16, u16)) {
        if let Some(ssh) = self.network.ssh() {
            ssh.session.resize(cols, rows);
            self.network.wake();
        }
    }

    /// A new frame of the main loop: the session may do its next slow
    /// calculation.
    pub(crate) fn new_frame(&mut self) {
        if self.network.ssh().is_some_and(Ssh::new_frame) {
            self.network.wake();
        }
    }

    /// The host reads what is typed.
    pub(crate) fn is_session_open(&mut self) -> bool {
        self.network.ssh().is_some_and(|ssh| ssh.session.is_open())
    }

    /// Text that the terminal types for the user (see `Session::paste`).
    pub(crate) fn paste(&mut self, text: &str, bracketed: bool) {
        if let Some(ssh) = self.network.ssh() {
            ssh.session.paste(text, bracketed);
            self.network.wake();
        }
    }

    /// Text from the clipboard (see `Session::paste_copied`).
    pub(crate) fn paste_copied(&mut self, text: &str, bracketed: bool) {
        if let Some(ssh) = self.network.ssh() {
            ssh.session.paste_copied(text, bracketed);
            self.network.wake();
        }
    }

    /// How many bytes of the terminal's answers the session takes now.
    pub(crate) fn room_for_answers(&mut self) -> usize {
        self.network
            .ssh()
            .map_or(usize::MAX, |ssh| ssh.session.room_for_answers())
    }

    /// The session has sent all that was typed (see `Session::takes_repeats`).
    pub(crate) fn takes_repeats(&mut self) -> bool {
        self.network
            .ssh()
            .is_none_or(|ssh| ssh.session.takes_repeats())
    }

    /// The key that is held no longer repeats.
    pub(crate) fn stop_repeat(&mut self) {
        self.repeat.stop();
    }

    /// Bytes for the host: one key, or answers of the terminal.
    pub(crate) fn send_to_host(&mut self, bytes: &[u8]) {
        if let Some(ssh) = self.network.ssh() {
            ssh.session.typed(bytes);
            self.network.wake();
        }
    }

    /// Carry jobs and their outcomes between the session, the setup menu, the seed file
    /// and the SD card. `None`: there is no controller for it.
    pub(crate) fn serve_files(
        &mut self,
        files: Option<&mut Files>,
        setup: &mut Setup,
        log: &mut impl Write,
    ) {
        let mut session = self.network.ssh().map(|ssh| &mut ssh.session);
        let Some(files) = files else {
            if setup.take_job().is_some() {
                setup.job_done(Err(Error::NO_CARD));
            }
            if let Some(session) = session
                && session.take_job().is_some()
            {
                session.job_done(Err(Error::NO_CARD));
                self.network.wake();
            }
            return;
        };
        let mut wake = false;
        match files.take_outcome() {
            Some((Who::Seed, outcome)) => {
                if let Some(result) = self.seed.job_done(outcome, &mut self.random) {
                    let mut line = Line::new();
                    let _ = match result {
                        Ok(()) => write!(line, "random: seed file saved\r\n"),
                        Err(e) => write!(line, "random: no seed file: {e:?}\r\n"),
                    };
                    let _ = log.write_str(line.as_str());
                }
            }
            Some((who, outcome)) => {
                // The user has just caused a save, so this is a moment for another.
                if outcome == Ok(Done::Saved) {
                    self.seed.make();
                }
                if who == Who::Setup {
                    setup.job_done(outcome);
                } else if let Some(session) = &mut session {
                    session.job_done(outcome);
                    wake = true;
                }
            }
            None => {}
        }
        if files.is_free() {
            if let Some(job) = session.and_then(|s| s.take_job()) {
                files.start(Who::Session, job);
            } else if let Some(job) = setup.take_job() {
                files.start(Who::Setup, job);
            } else if let Some(job) = self.seed.take_job(&mut self.random) {
                files.start(Who::Seed, job);
            }
        }
        if wake {
            self.network.wake();
        }
    }

    /// Give `feed` up to `max` bytes of the session's output. Returns how many
    /// there were.
    pub(crate) fn feed_from_host(
        &mut self,
        max: usize,
        feed: impl FnOnce(&[u8]) -> usize,
    ) -> usize {
        let Some(ssh) = self.network.ssh() else {
            return 0;
        };
        let text = ssh.session.text();
        let len = text.len().min(max);
        if len > 0 {
            let used = feed(&text[..len]);
            ssh.session.consume_text(used);
            self.network.wake();
            return used;
        }
        0
    }

    /// Handle network frames until `end` at most. The network waits for
    /// random numbers and stays off without them.
    pub(crate) fn network(&mut self, end: u64, log: &mut impl Write) {
        let now = timer::now();
        if let Some(result) = self.random.poll(now, rng::next) {
            self.random_ok = Some(result.is_ok());
            let mut line = Line::new();
            let _ = match result {
                Ok(()) => {
                    // A connection may be waiting for this.
                    self.network.wake();
                    write!(line, "random: hardware checked at {} ms\r\n", now / 1000)
                }
                Err(fault) => {
                    self.network.turn_off(Trouble::NoRandom);
                    write!(
                        line,
                        "random: the hardware generator failed ({fault:?}); no network\r\n"
                    )
                }
            };
            let _ = log.write_str(line.as_str());
        }
        if let Some(usb) = &mut self.usb {
            self.network
                .run(end, &mut self.host, usb, &mut self.random, log);
        }
    }

    pub(crate) fn log_network(&self, log: &mut impl Write) {
        let _ = self.network.log(&self.host, log);
    }

    /// Let USB do what is due.
    pub(crate) fn poll_usb(&mut self) {
        if let Some(usb) = &mut self.usb {
            let waiting = self.host.waiting_keys();
            self.host.poll(timer::now(), usb);
            if self.host.waiting_keys() > waiting {
                // Here and not in `keys`, which runs once per frame: the
                // exact time is what cannot be guessed.
                self.random.key_event(timer::now());
            }
        }
    }

    /// When USB or the network next has something to do.
    pub(crate) fn next_deadline(&self) -> Option<u64> {
        self.usb.as_ref()?;
        let network = self.network.next_deadline();
        self.host.next_deadline().into_iter().chain(network).min()
    }

    /// Turn waiting key events and a due repeat into bytes for the host. A key that only
    /// turns the screen on is not among them. Without `repeats` a due repeat is skipped.
    pub(crate) fn keys(
        &mut self,
        modes: KeyModes,
        in_menu: bool,
        repeats: bool,
        idle: &mut Idle,
        log: &mut impl Write,
        send: &mut impl FnMut(&KeyBytes),
    ) -> Pressed {
        let now = timer::now();
        let layout = self.layout();
        let mut pressed = Pressed::default();
        for _ in 0..KEYS_PER_FRAME {
            let Some(ev) = self.host.key() else {
                break;
            };
            // In the menu it could be the passphrase of a new key.
            if self.keylog && !in_menu {
                // As one piece, so a full log drops whole lines.
                let mut line = Line::new();
                let _ = log_key(&mut line, &ev);
                let _ = log.write_str(line.as_str());
            }
            self.modifiers = ev.modifiers;
            if !idle.key(&ev, now) {
                continue;
            }
            self.repeat.on_event(&ev, now);
            if ev.pressed {
                pressed.any = true;
                self.pointer.hide();
                self.presses = self.presses.wrapping_add(1);
            }
            // The encoder sees the setup key, too: Ctrl+Shift+F3 is not Ctrl+Shift.
            let bytes = self.encoder.encode(&ev, modes);
            if is_setup_key(&ev, self.setup_f3) {
                self.repeat.stop();
                pressed.setup = true;
                break;
            }
            if is_copy_key(&ev) {
                self.repeat.stop();
                pressed.copy = true;
                break;
            }
            if is_paste_key(&ev) {
                self.repeat.stop();
                pressed.paste = true;
                break;
            }
            if !bytes.is_empty() {
                send(&bytes);
            }
        }
        if let Some(ev) = self.repeat.poll(now) {
            idle.active(now);
            let bytes = self.encoder.encode_repeat(&ev, modes);
            if repeats && !bytes.is_empty() {
                send(&bytes);
            }
        }
        if self.layout() != layout {
            let mut line = Line::new();
            let _ = write!(line, "keyboard: layout {}\r\n", self.layout().code());
            let _ = log.write_str(line.as_str());
        }
        self.host.set_lights(if self.encoder.caps_lock {
            hid::CAPS_LOCK_LIGHT
        } else {
            0
        });
        self.bar.update(now, &self.encoder);
        pressed
    }

    /// What the mouse has done: the pointer follows, and the host is told what it wants to
    /// know, if `front` is its screen. What the rest means for the terminal goes to `act`.
    pub(crate) fn mouse(
        &mut self,
        modes: MouseModes,
        front: Front,
        idle: &mut Idle,
        log: &mut impl Write,
        act: &mut dyn FnMut(Action),
    ) {
        let now = timer::now();
        let modifiers = self.encoder.host_modifiers(self.modifiers);
        if self.host.mice() == 0 {
            self.pointer.hide();
        }
        for _ in 0..MOUSE_PER_FRAME {
            let Some(ev) = self.host.mouse() else {
                break;
            };
            if self.keylog {
                let mut line = Line::new();
                let _ = write!(
                    line,
                    "mouse: buttons {:#04x}, by {} {}, wheel {}\r\n",
                    ev.buttons, ev.dx, ev.dy, ev.wheel
                );
                let _ = log.write_str(line.as_str());
            }
            if idle.mouse(&ev, now) {
                self.pointer.moved(&ev, now);
                let around = Around {
                    at: self.pointer.at(),
                    modifiers,
                    modes,
                    ours: front != Front::Host,
                    room: self.room_for_answers(),
                };
                let mut reporter = self.reporter;
                let wheel = reporter.event(&ev, around, &mut |bytes| self.send_to_host(bytes));
                self.reporter = reporter;
                if front != Front::Menu {
                    if wheel != 0 {
                        act(Action::Scroll(wheel));
                    }
                    self.selector
                        .event(self.reporter.ours(), self.pointer.place(), now, act);
                }
            }
        }
        if front == Front::Menu {
            self.selector.stop(self.reporter.ours());
        }
    }

    /// The screen has another size, or its cells.
    pub(crate) fn resize_pointer(&mut self, size: (u16, u16), cell_px: (u16, u16)) {
        self.pointer.resize(size, cell_px);
    }

    /// What is drawn over the screen: the pointer, and above it what a layout switch shows.
    pub(crate) fn overlays(&mut self) -> (&mut Pointer, &mut LayoutBar) {
        (&mut self.pointer, &mut self.bar)
    }

    /// What the self-test wants to know. A device that is not there may still come.
    pub(crate) fn self_test(&self, test: &mut SelfTest) {
        test.set(Part::Usb, self.usb.is_some());
        if let Some(ok) = self.random_ok {
            test.set(Part::Random, ok);
        }
        for (part, found) in [
            (Part::Keyboard, self.keyboards() > 0),
            (Part::Adapter, self.host.has_adapter()),
            (Part::Link, self.host.link().is_some()),
        ] {
            if found {
                test.set(part, true);
            }
        }
    }

    pub(crate) fn keyboards(&self) -> usize {
        self.host.keyboards()
    }

    pub(crate) fn mice(&self) -> usize {
        self.host.mice()
    }

    pub(crate) fn dropped_keys(&self) -> u32 {
        self.host.dropped_keys()
    }

    pub(crate) fn layout(&self) -> Layout {
        self.encoder.layout()
    }

    /// The next USB event as a line for the serial log.
    pub(crate) fn event_line(&mut self) -> Option<Line> {
        let mut l = Line::new();
        if let Some(ch) = self.usb.as_mut().and_then(Usb::take_stuck) {
            let _ = write!(l, "usb: channel {ch} did not halt in time\r\n");
            return Some(l);
        }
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
                    Role::Mouse => write!(l, "mouse\r\n"),
                    Role::KeyboardAndMouse => write!(l, "keyboard and mouse\r\n"),
                    Role::Network => write!(l, "network adapter\r\n"),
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
            Event::Lights {
                at,
                address,
                lights,
                accepted,
            } => write!(
                l,
                "usb: {} device {address}: lights {lights:#04x}{}\r\n",
                Place(at),
                refused(accepted)
            ),
            Event::TtCleared {
                hub,
                address,
                endpoint,
                accepted,
            } => write!(
                l,
                "usb: hub {hub}: clear translator buffer of device {address} endpoint {endpoint}{}\r\n",
                refused(accepted)
            ),
            Event::Chip { id } => write!(l, "network: LAN9512, id {id:#010x}\r\n"),
            Event::Link(link) => write!(l, "network: {}\r\n", LinkText(link)),
        };
        Some(l)
    }
}

fn log_layouts(encoder: &KeyEncoder, log: &mut impl Write) {
    let mut line = Line::new();
    let _ = write!(line, "keyboard: layouts");
    for layout in encoder.layouts() {
        let _ = write!(line, " {}", layout.code());
    }
    let _ = write!(line, ", {} switches\r\n", encoder.switch.code());
    let _ = log.write_str(line.as_str());
}

fn refused(accepted: bool) -> &'static str {
    if accepted { "" } else { " (refused)" }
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
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.0 {
            At::Root => write!(f, "root port"),
            At::Hub(hub, port) => write!(f, "hub {hub} port {port}"),
        }
    }
}
