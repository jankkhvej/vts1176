//! The way from the TCP/IP stack to the SSH session (`vts-session`): find the
//! host's address, connect, and carry bytes.
//!
//! The host comes from `terminal.toml`, or from `cmdline.txt`, which goes first:
//!
//! - `vts.ssh=user@host`, with `:port` behind it if it is not 22. An IPv6
//!   address with a port is written in brackets.
//! - `vts.testkey=` and 64 hexadecimal digits: the seed of a key for tests. Never
//!   a real key: the card can be read by anyone who holds it.
//!
//! Without a host, or if it cannot be reached, the setup menu opens.

use alloc::string::String;
use alloc::sync::Arc;
use core::fmt::Write;

use sunset::Runner;
use vts_core::settings::{SSH_PORT, Settings};
use vts_core::strings::Locale;
use vts_crypto::random::Random;
use vts_crypto::{Secret, SigningKey};
use vts_session::{Session, Step, Trouble};
use vts_usb::lan95xx::RX_FIFO;
use xarxa::Stack;
use xarxa::dns::{DnsClient, DnsQueryHandle, GetQueryResultError};
use xarxa::tcp::TcpHandle;
use xarxa::time::Duration;
use xarxa::wire::{DnsType, IpAddr};

use crate::console;
use crate::setup::Words;
use crate::timer;

/// What the host may send before the parser has read it (brief, table of
/// phases). All of it can come at once, faster than USB takes it, so it has to
/// fit into the Ethernet adapter's memory together with the headers: the last
/// packets of a burst would be lost, and the host sends them again only after
/// a quarter of a second.
const RECEIVE: usize = 16 * 1024;
/// 90 bytes of headers for each 1,000 bytes of data; a host that sends much
/// smaller packets does not send so many at once.
const _: () = assert!(RECEIVE + RECEIVE / 1000 * 90 <= RX_FIFO);
const SEND: usize = 16 * 1024;
/// A host from which nothing has come for so long is gone (brief, Disconnects).
const TIMEOUT: Duration = Duration::from_secs(20);
/// After so long without a word it is asked whether it is still there.
const KEEP_ALIVE: Duration = Duration::from_secs(10);

/// The host and how to log in there.
pub(crate) struct Config {
    user: String,
    host: String,
    port: u16,
    key: Option<Arc<SigningKey>>,
}

impl Config {
    /// The words of `cmdline.txt` go first. `None` without a host, or with
    /// one there that makes no sense.
    pub(crate) fn new(words: &Words, settings: &Settings<'_>) -> Option<Self> {
        let (user, host, port) = match words.host {
            Some(target) => {
                let parsed = parse_target(target);
                if parsed.is_none() {
                    let _ = write!(console::Log, "vts.ssh={target}: not user@host[:port]\r\n");
                }
                parsed?
            }
            None => (settings.host.user?, settings.host.name?, settings.host.port),
        };
        let key = words.test_key.and_then(|digits| {
            let key = parse_key(digits);
            let what = if key.is_some() { "in use" } else { "not a key" };
            let _ = write!(console::Log, "ssh: test key {what}\r\n");
            key
        });
        Some(Config {
            user: user.into(),
            host: host.into(),
            port,
            key,
        })
    }
}

fn parse_target(target: &str) -> Option<(&str, &str, u16)> {
    let (user, rest) = target.rsplit_once('@')?;
    let (host, port) = if let Some(rest) = rest.strip_prefix('[') {
        let (host, rest) = rest.split_once(']')?;
        (host, rest.strip_prefix(':'))
    } else {
        match rest.split_once(':') {
            // More than one colon: an IPv6 address.
            Some((_, more)) if more.contains(':') => (rest, None),
            Some((host, port)) => (host, Some(port)),
            None => (rest, None),
        }
    };
    let port = port.map_or(Some(SSH_PORT), |p| p.parse().ok().filter(|p| *p != 0))?;
    (!user.is_empty() && !host.is_empty()).then_some((user, host, port))
}

fn parse_key(digits: &str) -> Option<Arc<SigningKey>> {
    let mut seed = Secret::<32>::zero();
    let digits = digits.as_bytes();
    if digits.len() != 64 {
        return None;
    }
    for (byte, pair) in seed.expose_mut().iter_mut().zip(digits.as_chunks::<2>().0) {
        let digit = |d: u8| char::from(d).to_digit(16);
        *byte = (digit(pair[0])? << 4 | digit(pair[1])?) as u8;
    }
    Some(Arc::new(SigningKey::from_seed(seed.expose())))
}

#[derive(Clone, Copy)]
enum State {
    /// For an address of our own.
    Waiting,
    /// Looking for the host's address: IPv4 first, then IPv6.
    Asking(DnsQueryHandle, DnsType),
    Connecting(TcpHandle),
    /// TCP is up; the session needs fresh random numbers.
    Starting(TcpHandle),
    Open(TcpHandle),
    /// The session is over; what is left is sent.
    Closing(TcpHandle),
    /// Until the user wants a new connection.
    Ended,
}

pub(crate) struct Ssh {
    /// `None`: no host is set.
    config: Option<Config>,
    /// For the next connection.
    next: Option<Option<Config>>,
    /// Why the last connection did not come about, if other settings can help.
    failed: Option<Trouble>,
    /// The user has not been told in the setup menu yet.
    tell: bool,
    pub session: Session,
    state: State,
    /// A slow calculation has been done in this frame.
    rest: bool,
}

/// What a call needs from the network phase.
pub(crate) struct Net<'a> {
    pub stack: &'a mut Stack<'static>,
    pub dns: Option<&'a mut DnsClient>,
    pub random: &'a mut Random,
    /// There is an address that reaches beyond the link.
    pub online: bool,
}

impl Ssh {
    pub(crate) fn new(config: Option<Config>, locale: Locale, size: (u16, u16)) -> Self {
        let session = match &config {
            Some(c) => Session::new(locale, &c.user, (&c.host, c.port), size, c.key.clone()),
            None => Session::new(locale, "", ("", SSH_PORT), size, None),
        };
        let mut ssh = Ssh {
            config,
            next: None,
            failed: None,
            tell: false,
            session,
            state: State::Waiting,
            rest: false,
        };
        // Said at once, not when there is a network.
        if ssh.config.is_none() {
            ssh.trouble(Trouble::NoHost);
        }
        ssh
    }

    /// Other settings, and this host from the next connection on. That comes at once if the
    /// last one failed. A key that is in use stays.
    pub(crate) fn set_next(&mut self, config: Option<Config>) {
        if self.failed.is_some() && config.is_some() {
            self.session.reconnect();
        }
        self.next = Some(config);
    }

    /// Why the user should see the setup menu, once for each failure.
    pub(crate) fn take_trouble(&mut self) -> Option<(Trouble, String)> {
        let failed = self.failed.filter(|_| core::mem::take(&mut self.tell))?;
        Some((failed, self.session.describe(failed)))
    }

    /// There is a host to connect to, but no network.
    pub(crate) fn is_offline(&self) -> bool {
        matches!(self.state, State::Waiting) && !self.session.is_ended()
    }

    /// A new frame of the main loop: the next slow calculation may come.
    pub(crate) fn new_frame(&mut self) -> bool {
        core::mem::take(&mut self.rest)
    }

    /// Do what is possible until `end`. True: there is more to do at once, or
    /// something for the stack to send.
    pub(crate) fn run(&mut self, net: &mut Net<'_>, end: u64, log: &mut impl Write) -> bool {
        let mut busy = false;
        loop {
            let again = self.step(net);
            for line in self.session.take_log().lines() {
                // As one piece, so a full log drops whole lines.
                let mut text = crate::text::Line::new();
                let _ = write!(text, "ssh: {line}\r\n");
                let _ = log.write_str(text.as_str());
            }
            busy |= again;
            if !again || self.rest || timer::now() >= end {
                return busy;
            }
        }
    }

    fn trouble(&mut self, trouble: Trouble) -> bool {
        self.session.trouble(trouble);
        self.state = State::Ended;
        self.failed = Some(trouble);
        self.tell = true;
        false
    }

    fn step(&mut self, net: &mut Net<'_>) -> bool {
        match self.state {
            State::Waiting => {
                self.failed = None;
                if let Some(config) = self.next.take() {
                    match &config {
                        Some(c) => {
                            self.session.set_host(&c.user, (&c.host, c.port));
                            if let (false, Some(key)) = (self.session.has_key(), &c.key) {
                                self.session.use_key(Arc::clone(key));
                            }
                        }
                        None => self.session.set_host("", ("", SSH_PORT)),
                    }
                    self.config = config;
                }
                let Some(config) = &self.config else {
                    return self.trouble(Trouble::NoHost);
                };
                if !net.online {
                    return false;
                }
                self.session.connecting();
                // A fresh block from the hardware for each connection; it has
                // time to come while TCP connects.
                net.random.refresh();
                match config.host.parse::<IpAddr>() {
                    Ok(address) => self.connect(address, net),
                    Err(_) => self.ask(DnsType::A, net),
                }
            }
            State::Asking(query, kind) => {
                let Some(dns) = &mut net.dns else {
                    return self.trouble(Trouble::NoSuchName);
                };
                match dns.get_query_result(query) {
                    Err(GetQueryResultError::Pending) => false,
                    Ok(found) if !found.is_empty() => {
                        let address = found[0];
                        self.connect(address, net)
                    }
                    _ if kind == DnsType::A => self.ask(DnsType::Aaaa, net),
                    _ => self.trouble(Trouble::NoSuchName),
                }
            }
            State::Connecting(handle) => {
                let socket = net.stack.tcp_socket(handle);
                if socket.may_send() {
                    self.state = State::Starting(handle);
                    true
                } else if socket.is_open() {
                    false
                } else {
                    net.stack.remove_tcp_socket(handle);
                    self.trouble(Trouble::NoAnswer)
                }
            }
            State::Starting(handle) => match Runner::new(net.random) {
                Ok(runner) => {
                    self.session.connected(runner);
                    self.state = State::Open(handle);
                    true
                }
                // The hardware takes some milliseconds. If it has failed, the
                // network is turned off, which ends this too.
                Err(_) => false,
            },
            State::Open(handle) => self.carry(handle, net),
            State::Closing(handle) => {
                let mut socket = net.stack.tcp_socket(handle);
                if socket.can_send()
                    && let Ok(n) = socket.send_slice(self.session.output())
                {
                    self.session.consume_output(n);
                }
                if self.session.output().is_empty() || !socket.may_send() {
                    socket.close();
                }
                // Nobody reads any more.
                while matches!(socket.recv(|b| (b.len(), b.len())), Ok(n) if n > 0) {}
                let reconnect = self.session.take_reconnect();
                if reconnect && socket.is_open() {
                    socket.abort();
                }
                if reconnect || !socket.is_open() {
                    net.stack.remove_tcp_socket(handle);
                    self.session.closed();
                    self.state = if reconnect {
                        State::Waiting
                    } else {
                        State::Ended
                    };
                    return true;
                }
                false
            }
            State::Ended => {
                if self.session.take_reconnect() {
                    self.state = State::Waiting;
                    return true;
                }
                false
            }
        }
    }

    fn ask(&mut self, kind: DnsType, net: &mut Net<'_>) -> bool {
        let query = match (&mut net.dns, &self.config) {
            (Some(dns), Some(c)) => dns.start_query(net.stack, &c.host, kind).ok(),
            _ => None,
        };
        match query {
            Some(query) => {
                self.state = State::Asking(query, kind);
                true
            }
            None => self.trouble(Trouble::NoSuchName),
        }
    }

    fn connect(&mut self, address: IpAddr, net: &mut Net<'_>) -> bool {
        let Ok(handle) = net.stack.add_tcp_socket(RECEIVE, SEND) else {
            return self.trouble(Trouble::NoAnswer);
        };
        let mut socket = net.stack.tcp_socket(handle);
        socket.set_timeout(Some(TIMEOUT));
        socket.set_keep_alive(Some(KEEP_ALIVE));
        // Keys should not wait for each other.
        socket.set_nagle_enabled(false);
        let port = self.config.as_ref().map_or(SSH_PORT, |c| c.port);
        if socket.connect((address, port), 0).is_err() {
            net.stack.remove_tcp_socket(handle);
            return self.trouble(Trouble::NoAnswer);
        }
        self.state = State::Connecting(handle);
        true
    }

    /// Between TCP and the session. True: there is more to do.
    fn carry(&mut self, handle: TcpHandle, net: &mut Net<'_>) -> bool {
        let mut socket = net.stack.tcp_socket(handle);
        let session = &mut self.session;
        let taken = socket.recv(|bytes| {
            let n = session.input(bytes);
            (n, n)
        });
        let step = if self.rest {
            Step::Idle
        } else {
            session.step()
        };
        let sent = socket.send_slice(session.output()).unwrap_or_default();
        session.consume_output(sent);
        self.rest |= step == Step::Slow;
        // Also after an error in what came in.
        if step == Step::Ended || session.is_ended() {
            self.state = State::Closing(handle);
            return true;
        }
        let moved = sent > 0 || matches!(taken, Ok(n) if n > 0) || step != Step::Idle;
        // The host has closed, or the link is dead, and all has been read.
        if !moved && !socket.may_recv() && session.text().is_empty() && !self.rest {
            session.trouble(Trouble::Lost);
            self.state = State::Closing(handle);
            return true;
        }
        moved
    }
}
