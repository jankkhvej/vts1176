//! The connection as a whole.

use alloc::{boxed::Box, sync::Arc};

use vts_crypto::random::{Generator, NotReady, Random};
use vts_crypto::{SigningKey, scrubbed};

use crate::channel::{ChanEvent, Channel};
use crate::cliauth::{AuthEvent, CliAuth};
use crate::encrypt::KeyState;
use crate::ident::RemoteVersion;
use crate::kex::{Kex, Step};
use crate::packets::*;
use crate::sshnames::*;
use crate::sshwire::BinString;
use crate::traffic::{TrafIn, TrafOut, TrafSend};
use crate::{Error, Result};

/// Room that must be free before a packet is looked at, for the answer.
const ANSWER: usize = 1024;

/// What has happened, or what the connection needs to know. A question stays
/// open until it is answered; until then [`Runner::progress`] goes on with
/// what does not depend on it.
///
/// Texts come from the server and can hold anything, also control characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event<'a> {
    /// Nothing to do before there is new input, or room for output.
    None,
    /// Call [`Runner::progress`] again.
    Again,
    /// A slow calculation has been done (up to 12 ms on the Pi). Call
    /// [`Runner::progress`] again, but let others have their turn first.
    Calculated,
    /// The server has proven that it owns this key. Is it the right server?
    /// Answer with [`Runner::accept_host_key`], or drop the connection.
    /// Also comes after a slow calculation.
    HostKey(&'a [u8; 32]),
    /// Answer with [`Runner::username`].
    Username,
    /// Answer with [`Runner::key`]. Comes again if the server refuses the key.
    Key,
    /// Answer with [`Runner::password`]. Comes again if it was wrong.
    Password,
    /// A text to show before the login.
    Banner(&'a [u8]),
    /// Logged in: [`Runner::open_session`] can follow.
    Authenticated,
    /// Now ask for the terminal, variables and the shell.
    SessionOpened,
    /// The server does not allow a session, and why.
    SessionRefused(&'a [u8]),
    ShellRefused,
    /// The shell has ended.
    SessionExit(Exit<'a>),
    /// The server has closed the session. The connection is of no use any more.
    SessionClosed,
    /// The server ends the connection, for this reason (RFC 4253, 11.1).
    Disconnected(u32, &'a [u8]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit<'a> {
    Status(u32),
    Signal(&'a str),
}

/// What the packet that has just come means.
enum Handled {
    Nothing,
    Auth(AuthEvent),
    Authenticated,
    Channel(ChanEvent),
    /// The packet itself is the event.
    Show,
}

/// An SSH connection.
///
/// The caller moves bytes from the network to [`input`](Self::input) and from
/// [`output`](Self::output) to the network, and calls
/// [`progress`](Self::progress) after each of them, after an answer and
/// after reading data.
pub struct Runner {
    traf_in: TrafIn,
    traf_out: TrafOut,
    keys: KeyState,
    /// In a box, so that no copies of its key stay where the runner was.
    random: Box<Generator>,
    version: RemoteVersion,
    kex: Kex,
    auth: CliAuth,
    channel: Channel,
    version_sent: bool,
    /// The last event refers to the packet in `traf_in`.
    packet_shown: bool,
    /// A question that follows from the answer to the last one.
    next_question: Option<AuthEvent>,
    /// Final.
    failed: Option<Error>,
}

/// Borrows only what is needed to send, so that the rest stays usable.
macro_rules! sender {
    ($self:ident) => {
        &mut TrafSend {
            out: &mut $self.traf_out,
            keys: &mut $self.keys,
            random: &mut $self.random,
        }
    };
}

impl Runner {
    /// Call [`Random::refresh`] before each connection; until its new block is
    /// there, this is `NotReady`.
    pub fn new(random: &mut Random) -> Result<Self, NotReady> {
        scrubbed(|| random.generator().map(Box::new)).map(Self::with_random)
    }

    /// For tests: the same seed gives the same connection.
    #[expect(clippy::disallowed_methods, reason = "this is the one for tests")]
    pub fn from_seed(seed: &[u8; 32]) -> Self {
        Self::with_random(Box::new(Generator::from_seed(seed)))
    }

    fn with_random(random: Box<Generator>) -> Self {
        Runner {
            traf_in: TrafIn::new(),
            traf_out: TrafOut::new(),
            keys: KeyState::new_cleartext(),
            random,
            version: RemoteVersion::new(),
            kex: Kex::new(),
            auth: CliAuth::new(),
            channel: Channel::new(),
            version_sent: false,
            packet_shown: false,
            next_question: None,
            failed: None,
        }
    }

    fn check(&self) -> Result<()> {
        self.failed.map_or(Ok(()), Err)
    }

    /// Remember a final error.
    fn done<T>(&mut self, result: Result<T>) -> Result<T> {
        if let Err(e) = result {
            self.failed = Some(e);
        }
        result
    }

    /// After an answer only this error is final.
    fn answered<T>(&mut self, result: Result<T>) -> Result<T> {
        match result {
            Err(Error::NoAuthMethods) => self.done(result),
            _ => result,
        }
    }

    /// Bytes from the network. Returns how many were taken: none while there is
    /// still a packet to be looked at or data to be read.
    pub fn input(&mut self, bytes: &[u8]) -> Result<usize> {
        self.check()?;
        let result = self.take_input(bytes);
        self.done(result)
    }

    fn take_input(&mut self, bytes: &[u8]) -> Result<usize> {
        let mut taken = 0;
        if self.version.version().is_none() {
            taken = self.version.consume(bytes)?;
        }
        if self.version.version().is_some() {
            taken += self
                .traf_in
                .input(&mut self.keys, bytes.get(taken..).unwrap_or(&[]))?;
        }
        Ok(taken)
    }

    /// Bytes for the network. Also after an error: there may be a last message.
    pub fn output(&self) -> &[u8] {
        self.traf_out.output()
    }

    /// The network has taken so many of them.
    pub fn consume_output(&mut self, len: usize) {
        self.traf_out.consume_output(len);
    }

    /// Look at the packet that has come and do the next step. At most one slow
    /// calculation per call. An error ends the connection.
    pub fn progress(&mut self) -> Result<Event<'_>> {
        self.check()?;
        if core::mem::take(&mut self.packet_shown) {
            self.traf_in.done_payload();
        }
        if !self.version_sent {
            self.traf_out.send_version();
            self.version_sent = true;
        }
        let result = sender!(self).send_deferred();
        self.done(result)?;
        let result = self.channel.adjust_window(sender!(self));
        self.done(result)?;

        if let Some(question) = self.next_question.take() {
            return Ok(question.into());
        }

        // Only if the answer has room. While the key exchange is busy the
        // packet waits: it can be the server's NEWKEYS.
        let mut again = false;
        if self.traf_out.room() >= ANSWER && !self.kex.is_busy() {
            let result = self.handle_packet();
            match self.done(result)? {
                None => {}
                Some(Handled::Nothing | Handled::Channel(ChanEvent::None)) => {
                    self.traf_in.done_payload();
                    again = true;
                }
                Some(Handled::Channel(ChanEvent::Data(len))) => {
                    self.traf_in.payload_is_data(len);
                    again = true;
                }
                Some(handled) => {
                    self.packet_shown = true;
                    return self.packet_event(handled);
                }
            }
        }

        let result = self.kex.progress(self.version.version(), sender!(self));
        match self.done(result)? {
            Step::Nothing => {}
            Step::Done => again = true,
            Step::Calculated => return Ok(Event::Calculated),
            Step::AskHostKey => {
                let key = self.kex.asked_host_key();
                return Ok(key.map_or(Event::Again, Event::HostKey));
            }
        }
        if self.kex.is_idle() {
            if let Some(question) = self.auth.progress() {
                return Ok(question.into());
            }
            if let Some(sess_id) = &self.kex.sess_id {
                let result = self.auth.sign(sess_id, sender!(self));
                if self.done(result)? {
                    return Ok(Event::Calculated);
                }
            }
        }
        Ok(if again { Event::Again } else { Event::None })
    }

    /// Whether a packet may come now.
    fn check_packet(&self, category: Category, number: u8) -> Result<()> {
        // Strict key exchange: until the server's first NEWKEYS nothing else
        // may come. It may give up, though.
        let allowed = if self.keys.is_recv_cleartext() {
            category == Category::Kex || number == 1
        } else if self.kex.is_receiving() {
            matches!(category, Category::Kex | Category::All)
        } else {
            match category {
                Category::All | Category::Kex => true,
                Category::Auth => !self.auth.is_done(),
                Category::Sess => self.auth.is_done(),
            }
        };
        if allowed {
            Ok(())
        } else {
            Err(Error::SSHProto("packet at the wrong time"))
        }
    }

    fn handle_packet(&mut self) -> Result<Option<Handled>> {
        let Some(payload) = self.traf_in.payload() else {
            return Ok(None);
        };
        let Some(p) = Packet::from_bytes(payload)? else {
            // Unknown to us. Not while keys are exchanged.
            if self.keys.is_recv_cleartext() || self.kex.is_receiving() {
                return Err(Error::SSHProto("packet at the wrong time"));
            }
            let seq = self.keys.recv_seq().wrapping_sub(1);
            sender!(self).send(Unimplemented { seq })?;
            return Ok(Some(Handled::Nothing));
        };
        self.check_packet(p.category(), p.message_num())?;

        let s = sender!(self);
        Ok(Some(match &p {
            Packet::KexInit(p) => {
                let version = self.version.version();
                self.kex.handle_kexinit(p, payload, version, s)?;
                Handled::Nothing
            }
            Packet::KexDHReply(p) => {
                self.kex.handle_kexdhreply(p)?;
                Handled::Nothing
            }
            Packet::NewKeys(_) => {
                self.kex.handle_newkeys(s)?;
                Handled::Nothing
            }
            Packet::Disconnect(_) => Handled::Show,
            Packet::Ignore(_) | Packet::Unimplemented(_) | Packet::DebugPacket(_) => {
                Handled::Nothing
            }

            // The request for the first login method has already been sent.
            Packet::ServiceAccept(_) => Handled::Nothing,
            Packet::UserauthFailure(p) => Handled::Auth(self.auth.failure(p)?),
            Packet::UserauthSuccess(_) => {
                self.auth.success()?;
                Handled::Authenticated
            }
            Packet::UserauthBanner(_) => Handled::Show,
            Packet::Userauth60(p) => {
                self.auth.auth60(p.0.0)?;
                Handled::Nothing
            }

            Packet::GlobalRequest(p) => {
                if p.want_reply {
                    s.send(RequestFailure {})?;
                }
                Handled::Nothing
            }
            // Answers to `keepalive`.
            Packet::RequestSuccess(_) | Packet::RequestFailure(_) => Handled::Nothing,
            // The server wants a channel to us, for forwarding.
            Packet::ChannelOpen(p) => {
                s.send(ChannelOpenFailure {
                    num: p.sender_num,
                    reason: SSH_OPEN_ADMINISTRATIVELY_PROHIBITED,
                    desc: BinString(b""),
                    lang: BinString(b""),
                })?;
                Handled::Nothing
            }
            Packet::ServiceRequest(_) | Packet::UserauthRequest(_) | Packet::KexDHInit(_) => {
                return Err(Error::SSHProto("packet for a server"));
            }
            p => Handled::Channel(self.channel.dispatch(p, s)?),
        }))
    }

    /// The event for the packet that is still in `traf_in`.
    fn packet_event(&self, handled: Handled) -> Result<Event<'_>> {
        let packet = match self.traf_in.payload() {
            Some(payload) => Packet::from_bytes(payload)?,
            None => None,
        };
        Ok(match (handled, packet) {
            (Handled::Auth(question), _) => question.into(),
            (Handled::Authenticated, _) => Event::Authenticated,
            (Handled::Channel(ChanEvent::Opened), _) => Event::SessionOpened,
            (Handled::Channel(ChanEvent::ShellRefused), _) => Event::ShellRefused,
            (Handled::Channel(ChanEvent::Closed), _) => Event::SessionClosed,
            (_, Some(Packet::ChannelOpenFailure(p))) => Event::SessionRefused(p.desc.0),
            (_, Some(Packet::UserauthBanner(p))) => Event::Banner(p.message.0),
            (_, Some(Packet::Disconnect(p))) => Event::Disconnected(p.reason, p.desc.0),
            (_, Some(Packet::ChannelRequest(p))) => match p.req {
                ChannelReqType::ExitStatus(e) => Event::SessionExit(Exit::Status(e.status)),
                ChannelReqType::ExitSignal(e) => Event::SessionExit(Exit::Signal(e.signal)),
                _ => Event::Again,
            },
            _ => Event::Again,
        })
    }

    /// Yes, the server with this key is the right one. It must be the key of
    /// the [`Event::HostKey`] that waits for its answer.
    pub fn accept_host_key(&mut self, key: &[u8; 32]) -> Result<()> {
        self.check()?;
        self.kex.accept_host_key(key)
    }

    pub fn username(&mut self, name: &str) -> Result<()> {
        self.check()?;
        self.auth.username(name, sender!(self))
    }

    /// A key to log in with, or `None` if there is no (other) one.
    pub fn key(&mut self, key: Option<Arc<SigningKey>>) -> Result<()> {
        self.check()?;
        let result = self.auth.key(key, sender!(self));
        self.next_question = self.answered(result)?;
        Ok(())
    }

    /// A password, or `None` to give up. The caller wipes its copy. On
    /// [`Error::NoRoom`] (new keys are being made) try again later.
    pub fn password(&mut self, password: Option<&str>) -> Result<()> {
        self.check()?;
        let result = self.auth.password(password, sender!(self));
        self.answered(result)
    }

    pub fn open_session(&mut self) -> Result<()> {
        self.check()?;
        if !self.auth.is_done() {
            return Err(Error::BadUsage("not logged in"));
        }
        self.channel.open(sender!(self))
    }

    /// Ask for a terminal, before the shell.
    pub fn pty(&mut self, term: &str, cols: u32, rows: u32) -> Result<()> {
        self.check()?;
        self.channel.pty(term, cols, rows, sender!(self))
    }

    /// Set a variable, before the shell. Servers ignore most names.
    pub fn env(&mut self, name: &str, value: &str) -> Result<()> {
        self.check()?;
        self.channel.env(name, value, sender!(self))
    }

    pub fn shell(&mut self) -> Result<()> {
        self.check()?;
        self.channel.shell(sender!(self))
    }

    pub fn window_change(&mut self, cols: u32, rows: u32) -> Result<()> {
        self.check()?;
        self.channel.window_change(cols, rows, sender!(self))
    }

    /// Data from the session that has not been read yet. Nothing else goes on
    /// before all of it has been taken with
    /// [`consume_data`](Self::consume_data).
    pub fn data(&self) -> &[u8] {
        self.traf_in.data()
    }

    pub fn consume_data(&mut self, len: usize) {
        let len = self.traf_in.consume_data(len);
        self.channel.finished_read(len);
    }

    /// Send data to the session. Returns how much of it was taken.
    pub fn send_data(&mut self, data: &[u8]) -> Result<usize> {
        self.check()?;
        self.channel.send_data(data, sender!(self))
    }

    /// Ask the server for a sign of life; any input after this is one.
    pub fn keepalive(&mut self) -> Result<()> {
        self.check()?;
        if !self.auth.is_done() {
            return Err(Error::BadUsage("not logged in"));
        }
        sender!(self).send(GlobalRequest {
            name: SSH_REQUEST_KEEPALIVE,
            want_reply: true,
            details: Rest(&[]),
        })
    }

    /// End the session; [`Event::SessionClosed`] follows.
    pub fn close_session(&mut self) -> Result<()> {
        self.check()?;
        self.channel.close(sender!(self))
    }

    /// Say goodbye. Send the output, then close the connection. Also works
    /// after an error.
    pub fn disconnect(&mut self, reason: u32, desc: &str) -> Result<()> {
        sender!(self).send(Disconnect {
            reason,
            desc: BinString(desc.as_bytes()),
            lang: BinString(b""),
        })?;
        self.failed
            .get_or_insert(Error::BadUsage("already disconnected"));
        Ok(())
    }
}

impl From<AuthEvent> for Event<'_> {
    fn from(e: AuthEvent) -> Self {
        match e {
            AuthEvent::Username => Event::Username,
            AuthEvent::Key => Event::Key,
            AuthEvent::Password => Event::Password,
        }
    }
}
