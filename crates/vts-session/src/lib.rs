//! An SSH session as the user sees it.
//!
//! [`Session`] stands between three others and knows none of them: the
//! network (bytes in and out, connected or not), the keyboard (bytes as the
//! terminal would send them) and the screen (text to feed to the terminal).
//! What it needs from the SD card it asks for as a job ([`Session::take_job`]).
//! It asks the user about the host key, for the passphrase of their own key and for
//! the password, says what goes
//! wrong in their language, and passes everything on while the shell runs.
//!
//! Nothing waits: each call does a bounded piece of work.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod key_file;
pub mod known_hosts;
mod new_key;
pub mod seed_file;

use alloc::{boxed::Box, format, string::String, sync::Arc, vec::Vec};
use core::fmt::Write;

use base64::Engine;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use sunset::packets::PubKey;
use sunset::sshnames::*;
use sunset::sshwire::encode;
use sunset::{Error, Event, Exit, Runner};
use vts_core::strings::{Locale, Strings};
use vts_crypto::bcrypt::Bcrypt;
use vts_crypto::random::Random;
use vts_crypto::{SigningKey, sha256, wipe};
use vts_files::{Done, Job, Outcome};

use key_file::{KeyFile, Locked, Problem};
use known_hosts::Found;
use new_key::{NewKey, Said};

/// Keys that wait for the connection, in bytes. More are dropped and counted.
const TYPED: usize = 1024;
const MAX_PASSWORD: usize = 256;
/// Steps of bcrypt in one frame while a key is unlocked or made. There are 8,320 in all, so
/// the user waits for 260 frames, about 4 s.
pub const BCRYPT_STEPS: usize = 32;
/// Bytes of a text from the host that are shown.
const MAX_HOST_TEXT: usize = 2048;
/// Text for the screen that is kept ready. Hosts send many small packets, and
/// the screen's side takes text only once per frame of the main loop, so one
/// packet at a time would be far too slow. When this is full, the host's output
/// waits in the connection.
const TEXT: usize = 32 * 1024;
/// Our own messages may go past it so far: a little more than one packet.
const MAX_TEXT: usize = TEXT + 32 * 1024;

const TERM: &str = "xterm-256color";
/// A session can end in the middle of a full-screen program: back to the main
/// screen, all rows scroll, cursor on, plain text, plain keys, no mouse reports
/// or bracketed paste. What is on the screen stays.
const RESET: &str = "\x1b[?1049l\x1b7\x1b[r\x1b8\x1b[?25h\x1b[0m\x1b(B\x1b[?1l\x1b>\x1b[=0u\
\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1004l\x1b[?1006l\x1b[?2004l\x1b[?2026l\x1b[?7h\x1b[4l";

/// What the user is being asked.
enum Ask {
    Nothing,
    HostKey([u8; 32]),
    Password(Password),
    /// Of the user's key.
    Passphrase(Password, Box<Locked>),
}

/// What has been typed so far. Never grows, so no copies stay behind.
struct Password(Vec<u8>);

impl Password {
    fn new() -> Self {
        Password(Vec::with_capacity(MAX_PASSWORD))
    }

    fn push(&mut self, b: u8) {
        if self.0.len() < MAX_PASSWORD {
            self.0.push(b);
        }
    }

    /// A key press other than Enter.
    fn edit(&mut self, bytes: &[u8]) {
        match bytes {
            b"\x7f" | b"\x08" => self.backspace(),
            // Ctrl+U.
            b"\x15" => *self = Password::new(),
            // Not arrows and function keys.
            [0x1b, ..] => {}
            _ => bytes
                .iter()
                .filter(|b| **b >= 0x20)
                .for_each(|b| self.push(*b)),
        }
    }

    /// Take back the last character.
    fn backspace(&mut self) {
        while let Some(b) = self.0.pop() {
            if b & 0xc0 != 0x80 {
                break;
            }
        }
    }
}

impl Drop for Password {
    fn drop(&mut self) {
        // All that was ever written, also what was taken back.
        self.0.resize(MAX_PASSWORD, 0);
        wipe(&mut self.0);
    }
}

/// A key that is being unlocked with what the user has typed.
struct Unlocking {
    locked: Box<Locked>,
    work: Box<Bcrypt<64>>,
}

/// How far the host's key is with the file of known hosts.
#[derive(Clone, Copy)]
enum Check {
    /// The file is being read. After the user has accepted the key this is done once more,
    /// because the card may be another one by then.
    Read { accepted: bool },
    /// The file is being saved with the key in it.
    Save,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// The caller is still looking for the host.
    Connecting,
    /// Shaking hands and logging in.
    Login,
    Shell,
    /// Over; Enter starts again.
    Ended,
}

/// What [`Session::step`] has done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Nothing to do before there is input, a key, or the text is read.
    Idle,
    Again,
    /// A slow calculation: call again in the next frame.
    Slow,
    /// The session has ended just now: send the output, then close.
    Ended,
}

/// Why there is no connection, seen from the network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    NoSuchName,
    NoAnswer,
    Lost,
    NoRandom,
}

pub struct Session {
    strings: &'static Strings,
    locale: Locale,
    user: String,
    host: String,
    port: u16,
    cols: u16,
    rows: u16,
    /// The user's key, once it was read from the card and unlocked. It stays until the
    /// terminal is switched off.
    key: Option<Arc<SigningKey>>,
    /// The card is busy with the file of that key.
    reading_key: bool,
    unlocking: Option<Unlocking>,
    /// After a session: the user makes a key.
    new_key: Option<NewKey>,
    /// Accepted by the user, but not on the card: asked once per start of the
    /// terminal.
    known_host: Option<[u8; 32]>,
    /// The host's key while the card is busy with it.
    check: Option<([u8; 32], Check)>,
    /// A job that nobody has taken yet.
    job: Option<Job>,
    /// A job is under way, and whether its outcome is still of interest.
    job_taken: Option<bool>,
    state: State,
    runner: Option<Runner>,
    ask: Ask,
    /// The key was offered in this connection.
    key_offered: bool,
    /// A password was sent in this connection.
    password_sent: bool,
    /// A password that waits until it can be sent.
    submit: bool,
    typed: Vec<u8>,
    dropped: u32,
    /// Text for the screen, from the host and from us, and how much of it has
    /// been read.
    text: Vec<u8>,
    text_read: usize,
    reconnect: bool,
    /// For the serial log.
    log: String,
}

impl Session {
    pub fn new(
        locale: Locale,
        user: &str,
        (host, port): (&str, u16),
        (cols, rows): (u16, u16),
        key: Option<Arc<SigningKey>>,
    ) -> Self {
        let mut session = Session {
            strings: locale.strings(),
            locale,
            user: user.into(),
            host: host.into(),
            port,
            cols,
            rows,
            key,
            reading_key: false,
            unlocking: None,
            new_key: None,
            known_host: None,
            check: None,
            job: None,
            job_taken: None,
            state: State::Connecting,
            runner: None,
            ask: Ask::Nothing,
            key_offered: false,
            password_sent: false,
            submit: false,
            typed: Vec::with_capacity(TYPED),
            dropped: 0,
            text: Vec::new(),
            text_read: 0,
            reconnect: false,
            log: String::new(),
        };
        session.say(session.strings.waiting_for_network);
        session
    }

    /// Texts from now on, and `LANG` for the host the next time.
    pub fn set_locale(&mut self, locale: Locale) {
        self.locale = locale;
        self.strings = locale.strings();
    }

    /// Another user or host. Not while there is a connection.
    pub fn set_host(&mut self, user: &str, (host, port): (&str, u16)) {
        if (&*self.host, self.port) != (host, port) {
            self.known_host = None;
        }
        self.user = user.into();
        self.host = host.into();
        self.port = port;
    }

    /// The user has made the terminal forget the host's key: ask about it again.
    pub fn forget_host_key(&mut self) {
        self.known_host = None;
    }

    /// The network is there and the host is being called.
    pub fn connecting(&mut self) {
        let text = format!("{} {}...", self.strings.connecting, clean(&self.host));
        self.say(&text);
    }

    /// There is a connection to the host.
    pub fn connected(&mut self, runner: Runner) {
        self.runner = Some(runner);
        self.state = State::Login;
        self.key_offered = false;
        self.password_sent = false;
    }

    /// There is no connection, or no longer one.
    pub fn trouble(&mut self, trouble: Trouble) {
        if self.state == State::Ended {
            return;
        }
        let s = self.strings;
        let text = match trouble {
            Trouble::NoSuchName => format!("{} {}.", s.name_not_found, clean(&self.host)),
            Trouble::NoAnswer => s.could_not_connect.into(),
            Trouble::Lost => s.connection_lost.into(),
            Trouble::NoRandom => s.no_random.into(),
        };
        let _ = writeln!(self.log, "{trouble:?}");
        self.end(&text);
    }

    /// The user wants a new connection. True once.
    pub fn take_reconnect(&mut self) -> bool {
        if !core::mem::take(&mut self.reconnect) {
            return false;
        }
        self.state = State::Connecting;
        true
    }

    pub fn is_ended(&self) -> bool {
        self.state == State::Ended
    }

    /// Bytes from the host. Returns how many were taken.
    pub fn input(&mut self, bytes: &[u8]) -> usize {
        if self.state == State::Ended {
            // Nobody listens any more.
            return bytes.len();
        }
        let Some(runner) = &mut self.runner else {
            return 0;
        };
        match runner.input(bytes) {
            Ok(n) => n,
            Err(e) => {
                self.fail(e);
                bytes.len()
            }
        }
    }

    /// Bytes for the host, also a last message after the end.
    pub fn output(&self) -> &[u8] {
        self.runner.as_ref().map_or(&[], |r| r.output())
    }

    pub fn consume_output(&mut self, len: usize) {
        if let Some(runner) = &mut self.runner {
            runner.consume_output(len);
        }
    }

    /// Text for the screen.
    pub fn text(&self) -> &[u8] {
        &self.text[self.text_read..]
    }

    pub fn consume_text(&mut self, len: usize) {
        self.text_read += len.min(self.text().len());
        // What is left moves only when it is the smaller part.
        if self.text_read * 2 >= self.text.len() {
            self.text.drain(..self.text_read);
            self.text_read = 0;
        }
    }

    /// Take the host's output out of the connection, so that the next packet
    /// can be looked at. True if there was any.
    fn take_data(&mut self) -> bool {
        let room = TEXT.saturating_sub(self.text().len());
        let Some(runner) = &mut self.runner else {
            return false;
        };
        let len = runner.data().len().min(room);
        self.text.extend_from_slice(&runner.data()[..len]);
        runner.consume_data(len);
        len > 0
    }

    /// Lines for the serial log since the last call. Nothing that was typed.
    pub fn take_log(&mut self) -> String {
        core::mem::take(&mut self.log)
    }

    /// Bytes from the keyboard that found no room.
    pub fn dropped(&self) -> u32 {
        self.dropped
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        (self.cols, self.rows) = (cols, rows);
        if self.state == State::Shell
            && let Some(runner) = &mut self.runner
        {
            // Without room for it the next change will tell.
            let _ = runner.window_change(cols.into(), rows.into());
        }
    }

    /// Bytes from the keyboard, or the terminal's answers to the host: one key
    /// or one answer at a time, which is taken whole or not at all.
    pub fn typed(&mut self, bytes: &[u8]) {
        match self.state {
            // Nothing is asked yet.
            State::Connecting => {}
            State::Shell => {
                if self.typed.len() + bytes.len() > TYPED {
                    self.dropped = self.dropped.wrapping_add(1);
                } else {
                    self.typed.extend_from_slice(bytes);
                }
            }
            State::Login => self.answer(bytes),
            State::Ended => self.typed_at_the_end(bytes),
        }
    }

    fn typed_at_the_end(&mut self, bytes: &[u8]) {
        if let Some(new_key) = &mut self.new_key {
            let said = new_key.typed(bytes);
            self.new_key_says(said);
            return;
        }
        match core::str::from_utf8(bytes) {
            Ok("\r") => self.reconnect = true,
            // The same key on the Ukrainian layout.
            Ok("k" | "K" | "л" | "Л") if !self.reconnect => {
                self.say("");
                self.new_key = Some(NewKey::new(self.strings));
            }
            _ => {}
        }
    }

    /// What there is to do without a connection. Call it when the session has ended.
    pub fn work(&mut self, random: &mut Random) -> Step {
        let Some(new_key) = &mut self.new_key else {
            return Step::Idle;
        };
        let said = new_key.step(random);
        let step = match (said.slow, said.again) {
            (true, _) => Step::Slow,
            (_, true) => Step::Again,
            _ => Step::Idle,
        };
        self.new_key_says(said);
        step
    }

    fn new_key_says(&mut self, said: Said) {
        self.push_text(said.text.as_bytes());
        self.log.push_str(said.log);
        if said.key.is_some() {
            self.key = said.key;
        }
        if said.over {
            self.new_key = None;
            self.offer_more();
        }
    }

    /// What the user can do now.
    fn offer_more(&mut self) {
        self.say(self.strings.reconnect);
        self.say(self.strings.own_key);
    }

    fn answer(&mut self, bytes: &[u8]) {
        let cancel = matches!(bytes, b"\x03" | b"\x04" | b"\x1b");
        match &mut self.ask {
            Ask::Nothing => {
                if bytes == b"\x03" {
                    self.cancel();
                }
            }
            Ask::HostKey(key) => match core::str::from_utf8(bytes) {
                Ok("y" | "Y" | "н" | "Н") => {
                    let key = *key;
                    self.ask = Ask::Nothing;
                    self.say("Y");
                    self.read_known_hosts(key, true);
                }
                Ok("n" | "N" | "т" | "Т") => self.cancel(),
                _ if cancel => self.cancel(),
                _ => {}
            },
            // It is on its way.
            Ask::Password(_) | Ask::Passphrase(..) if self.submit => {}
            Ask::Password(_) | Ask::Passphrase(..) if cancel => self.cancel(),
            Ask::Password(password) | Ask::Passphrase(password, _) => match bytes {
                b"\r" => {
                    self.submit = true;
                    self.push_text(b"\r\n");
                }
                _ => password.edit(bytes),
            },
        }
    }

    fn cancel(&mut self) {
        self.goodbye(SSH_DISCONNECT_BY_APPLICATION);
        self.log.push_str("cancelled\n");
        self.end(self.strings.cancelled);
    }

    /// Do the next step.
    pub fn step(&mut self) -> Step {
        if self.state == State::Ended {
            return Step::Idle;
        }
        let taken = self.take_data();
        let Some(runner) = &mut self.runner else {
            return Step::Idle;
        };
        if self.unlocking.is_some() {
            return self.unlock();
        }
        if self.submit && matches!(self.ask, Ask::Passphrase(..)) {
            return self.use_passphrase();
        }
        if self.submit
            && let Ask::Password(password) = &self.ask
        {
            // What cannot be a password (not UTF-8) is not sent.
            let text = core::str::from_utf8(&password.0).unwrap_or_default();
            match runner.password(Some(text)) {
                // New keys are being made.
                Err(Error::NoRoom) => {}
                Err(e) => return self.fail(e),
                Ok(()) => {
                    self.submit = false;
                    self.password_sent = true;
                    self.ask = Ask::Nothing;
                }
            }
        }
        if self.state == State::Shell && !self.typed.is_empty() {
            match runner.send_data(&self.typed) {
                Ok(n) => {
                    self.typed.drain(..n);
                }
                Err(e) => return self.fail(e),
            }
        }
        // Copied, because the event borrows the runner.
        let next = match runner.progress() {
            Ok(event) => Next::from(event),
            Err(e) => return self.fail(e),
        };
        match self.handle(next) {
            Step::Idle if taken => Step::Again,
            step => step,
        }
    }

    fn handle(&mut self, next: Next) -> Step {
        let s = self.strings;
        match next {
            Next::Idle => return Step::Idle,
            Next::Again => {}
            Next::Slow => return Step::Slow,
            Next::HostKey(key) => {
                let _ = writeln!(self.log, "host key {}", fingerprint(&key));
                self.read_known_hosts(key, false);
                return Step::Slow;
            }
            Next::Username => {
                if let Some(runner) = &mut self.runner
                    && let Err(e) = runner.username(&self.user)
                {
                    return self.fail(e);
                }
            }
            Next::Key => {
                if self.key.is_none() && !self.key_offered {
                    self.reading_key = true;
                    self.job = Some(Job::Read {
                        path: key_file::FILE.into(),
                    });
                    return Step::Again;
                }
                let key = match self.key_offered {
                    true => None,
                    false => self.key.clone(),
                };
                self.offer_key(key);
            }
            Next::Password => {
                if self.password_sent {
                    self.log.push_str("password refused\n");
                    self.say(s.wrong_password);
                }
                let text = format!(
                    "{} {}@{}: ",
                    s.password,
                    clean(&self.user),
                    clean(&self.host)
                );
                self.push_text(text.as_bytes());
                self.ask = Ask::Password(Password::new());
            }
            Next::Banner(text) => self.say(&text),
            Next::Authenticated => {
                self.log.push_str("logged in\n");
                if let Some(runner) = &mut self.runner
                    && let Err(e) = runner.open_session()
                {
                    return self.fail(e);
                }
            }
            Next::Opened => {
                let (cols, rows) = (self.cols.into(), self.rows.into());
                let lang = self.locale.lang();
                if let Some(runner) = &mut self.runner
                    && let Err(e) = runner
                        .pty(TERM, cols, rows)
                        .and_then(|()| runner.env("LANG", lang))
                        .and_then(|()| runner.shell())
                {
                    return self.fail(e);
                }
                self.log.push_str("session open\n");
                self.state = State::Shell;
            }
            Next::Refused(text) => {
                self.log.push_str("session refused\n");
                self.host_says(&text);
                self.goodbye(SSH_DISCONNECT_BY_APPLICATION);
                self.end(s.no_session);
            }
            Next::Exit(text) => {
                let _ = writeln!(self.log, "shell ended, {text}");
            }
            Next::Closed => {
                self.log.push_str("session closed\n");
                self.goodbye(SSH_DISCONNECT_BY_APPLICATION);
                self.end(s.session_closed);
            }
            Next::Disconnected(text) => {
                self.log.push_str("disconnected by the host\n");
                self.host_says(&text);
                self.end(s.connection_lost);
            }
        }
        match self.state {
            State::Ended => Step::Ended,
            _ => Step::Again,
        }
    }

    /// Something to do for the SD card. One at a time: the next one comes only after
    /// [`job_done`](Self::job_done).
    pub fn take_job(&mut self) -> Option<Job> {
        if self.job_taken.is_some() {
            return None;
        }
        let job = match &mut self.new_key {
            Some(new_key) => new_key.take_job(),
            None => self.job.take(),
        }?;
        self.job_taken = Some(true);
        Some(job)
    }

    /// What has come of the job.
    pub fn job_done(&mut self, outcome: Outcome) {
        // The connection for which it was may be over.
        if self.job_taken.take() != Some(true) {
            return;
        }
        if let Some(new_key) = &mut self.new_key {
            let said = new_key.job_done(outcome);
            self.new_key_says(said);
            return;
        }
        match self.check.take() {
            Some((key, Check::Read { accepted })) => self.known_hosts(key, accepted, outcome),
            Some((key, Check::Save)) => {
                match outcome {
                    Ok(_) => {
                        self.log.push_str("host key saved\n");
                        self.known_host = None;
                    }
                    Err(e) => self.not_saved(key, e.text(self.strings)),
                }
                self.accept_host_key();
            }
            None if core::mem::take(&mut self.reading_key) => self.key_file(outcome),
            None => {}
        }
    }

    fn read_known_hosts(&mut self, key: [u8; 32], accepted: bool) {
        self.check = Some((key, Check::Read { accepted }));
        self.job = Some(Job::Read {
            path: known_hosts::FILE.into(),
        });
    }

    /// The host's key and what the file says. If there is no such file, or no card, the
    /// user decides.
    fn known_hosts(&mut self, key: [u8; 32], accepted: bool, outcome: Outcome) {
        let s = self.strings;
        let name = known_hosts::name(&self.host, self.port);
        let mut trouble = None;
        let file = match outcome {
            Ok(Done::Read(bytes)) => Some(bytes.to_vec()),
            Ok(Done::Saved) | Err(vts_files::Error::NO_FILE) => Some(Vec::new()),
            Err(e) => {
                trouble = Some(e.text(s));
                None
            }
        };
        let print = fingerprint(&key);
        let file_name = known_hosts::FILE;
        match known_hosts::look_up(file.as_deref().unwrap_or_default(), &name, &key) {
            Found::Known => {
                self.log.push_str("host key known\n");
                self.known_host = None;
                return self.accept_host_key();
            }
            Found::Other(line) => {
                return self.block(&format!(
                    "{} {print}\r\n{file_name}, {} {line}.\r\n{}",
                    s.host_key_changed, s.settings_line, s.host_key_replace
                ));
            }
            Found::Revoked(line) => {
                return self.block(&format!(
                    "{} {print}\r\n{file_name}, {} {line}.",
                    s.host_key_revoked, s.settings_line
                ));
            }
            Found::Nothing => {}
        }
        match self.known_host {
            Some(known) if known != key => self.block(&format!(
                "{} {print}\r\n{}",
                s.host_key_changed, s.host_key_replace
            )),
            None if !accepted => {
                if let Some(why) = trouble {
                    self.say(&format!("{file_name}: {why}"));
                }
                self.say(s.new_host_key);
                self.say(&format!("ssh-ed25519 {print}"));
                self.push_text(s.accept_host_key.as_bytes());
                self.push_text(b" ");
                self.ask = Ask::HostKey(key);
            }
            known => {
                if let Some(mut bytes) = file
                    && known_hosts::add(&mut bytes, &name, &key)
                {
                    self.check = Some((key, Check::Save));
                    self.job = Some(Job::Save {
                        path: file_name.into(),
                        bytes: bytes.into(),
                        keep_old: true,
                    });
                    return;
                }
                // Said once, not for every connection.
                if known.is_none() {
                    self.not_saved(key, trouble.unwrap_or(s.card_failed));
                }
                self.accept_host_key();
            }
        }
    }

    fn not_saved(&mut self, key: [u8; 32], why: &str) {
        self.log.push_str("host key not saved\n");
        self.known_host = Some(key);
        let text = format!("{} {why}", self.strings.host_key_not_saved);
        self.say(&text);
    }

    /// End the connection because of the host's key.
    fn block(&mut self, text: &str) {
        self.log.push_str("the host key is not the right one\n");
        self.goodbye(SSH_DISCONNECT_HOST_KEY_NOT_VERIFIABLE);
        self.end(text);
    }

    fn accept_host_key(&mut self) {
        if let Some(runner) = &mut self.runner
            && let Err(e) = runner.accept_host_key()
        {
            self.fail(e);
        }
    }

    /// Log in with this key, or without one.
    fn offer_key(&mut self, key: Option<Arc<SigningKey>>) {
        self.key_offered = true;
        if let Some(runner) = &mut self.runner
            && let Err(e) = runner.key(key)
        {
            self.fail(e);
        }
    }

    /// What the card says about the user's key. Without one that can be used the password
    /// is next.
    fn key_file(&mut self, outcome: Outcome) {
        let s = self.strings;
        let file = match outcome {
            Ok(Done::Read(bytes)) => key_file::read(&bytes),
            // Nothing to tell: not everybody has a key, and what is wrong with the card
            // was said when the host's key was looked up.
            Ok(Done::Saved) | Err(vts_files::Error::NO_FILE | vts_files::Error::NO_CARD) => {
                return self.offer_key(None);
            }
            Err(e) => {
                self.say(&format!("{}: {}", key_file::FILE, e.text(s)));
                return self.offer_key(None);
            }
        };
        match file {
            Ok(KeyFile::Open(key)) => {
                self.log.push_str("key read\n");
                self.key = Some(key.clone());
                self.offer_key(Some(key));
            }
            Ok(KeyFile::Locked(locked)) => self.ask_passphrase(Box::new(locked)),
            Err(problem) => {
                let _ = writeln!(self.log, "key file: {problem:?}");
                let text = key_problem(s, problem);
                self.say(&format!("{}: {text}", key_file::FILE));
                self.offer_key(None);
            }
        }
    }

    fn ask_passphrase(&mut self, locked: Box<Locked>) {
        let text = format!("{} {}: ", self.strings.passphrase, key_file::FILE);
        self.push_text(text.as_bytes());
        self.ask = Ask::Passphrase(Password::new(), locked);
    }

    /// The user has pressed Enter after the passphrase.
    fn use_passphrase(&mut self) -> Step {
        self.submit = false;
        let Ask::Passphrase(passphrase, locked) = core::mem::replace(&mut self.ask, Ask::Nothing)
        else {
            return Step::Idle;
        };
        let mut work = Box::new(Bcrypt::idle());
        let (salt, rounds) = locked.salt_and_rounds();
        match work.start(&passphrase.0, salt, rounds) {
            Ok(()) => {
                self.log.push_str("unlocking the key\n");
                self.say(self.strings.key_unlocking);
                self.unlocking = Some(Unlocking { locked, work });
            }
            // Nothing was typed: without the key. (The file's part was checked.)
            Err(_) => self.offer_key(None),
        }
        Step::Again
    }

    /// Go on with the key. Each call takes a part of a frame.
    fn unlock(&mut self) -> Step {
        let Some(Unlocking { locked, work }) = &mut self.unlocking else {
            return Step::Idle;
        };
        for _ in 1..BCRYPT_STEPS {
            work.step();
        }
        // Once the work is done, further steps only return the keys.
        let Some(keys) = work.step() else {
            return Step::Slow;
        };
        let key = locked.open(keys);
        let Some(Unlocking { locked, .. }) = self.unlocking.take() else {
            return Step::Idle;
        };
        match key {
            Ok(key) => {
                self.log.push_str("key unlocked\n");
                self.key = Some(key.clone());
                self.offer_key(Some(key));
            }
            Err(Problem::WrongPassphrase) => {
                self.log.push_str("wrong passphrase\n");
                self.say(self.strings.wrong_passphrase);
                self.ask_passphrase(locked);
            }
            Err(_) => {
                self.say(&format!("{}: {}", key_file::FILE, self.strings.key_damaged));
                self.offer_key(None);
            }
        }
        Step::Slow
    }

    fn fail(&mut self, e: Error) -> Step {
        let s = self.strings;
        let _ = writeln!(self.log, "error: {e}");
        let (reason, text) = match e {
            Error::NotSSH | Error::AlgoNoMatch(_) | Error::NoStrictKex => {
                (SSH_DISCONNECT_KEY_EXCHANGE_FAILED, s.not_compatible.into())
            }
            Error::HostKeyChanged => (
                SSH_DISCONNECT_HOST_KEY_NOT_VERIFIABLE,
                format!("{} ?", s.host_key_changed),
            ),
            Error::NoAuthMethods => (SSH_DISCONNECT_BY_APPLICATION, s.login_refused.into()),
            Error::PasswordExpired => (SSH_DISCONNECT_BY_APPLICATION, s.password_expired.into()),
            _ => (
                SSH_DISCONNECT_PROTOCOL_ERROR,
                format!("{} {e}", s.protocol_error),
            ),
        };
        self.goodbye(reason);
        self.end(&text);
        Step::Ended
    }

    /// Tell the host, if there is room; it notices the end in any case.
    fn goodbye(&mut self, reason: u32) {
        if let Some(runner) = &mut self.runner {
            let _ = runner.disconnect(reason, "");
        }
    }

    /// Show the text and offer a new connection.
    fn end(&mut self, text: &str) {
        self.keep_output();
        if self.state == State::Shell {
            self.push_text(RESET.as_bytes());
        }
        self.state = State::Ended;
        self.ask = Ask::Nothing;
        self.unlocking = None;
        self.reading_key = false;
        self.job = None;
        self.job_taken = self.job_taken.map(|_| false);
        self.submit = false;
        self.typed.clear();
        self.say("");
        self.say(text);
        self.offer_more();
    }

    /// The last output of the host comes before our message.
    fn keep_output(&mut self) {
        let Some(runner) = &mut self.runner else {
            return;
        };
        let left = runner.data().len();
        self.text.extend_from_slice(runner.data());
        runner.consume_data(left);
    }

    fn host_says(&mut self, text: &str) {
        if !text.is_empty() {
            self.say("");
            let line = format!("{} {text}", self.strings.host_says);
            self.say(&line);
        }
    }

    fn say(&mut self, line: &str) {
        self.push_text(line.as_bytes());
        self.push_text(b"\r\n");
    }

    fn push_text(&mut self, bytes: &[u8]) {
        if self.text().len() < MAX_TEXT {
            self.text.extend_from_slice(bytes);
        }
    }
}

/// An [`Event`] without its borrow; texts from the host are cleaned.
enum Next {
    Idle,
    Again,
    Slow,
    HostKey([u8; 32]),
    Username,
    Key,
    Password,
    Banner(String),
    Authenticated,
    Opened,
    Refused(String),
    Exit(String),
    Closed,
    Disconnected(String),
}

impl From<Event<'_>> for Next {
    fn from(event: Event) -> Self {
        match event {
            Event::None => Next::Idle,
            Event::Again => Next::Again,
            Event::Calculated => Next::Slow,
            Event::HostKey(key) => Next::HostKey(*key),
            Event::Username => Next::Username,
            Event::Key => Next::Key,
            Event::Password => Next::Password,
            Event::Banner(text) => Next::Banner(host_text(text)),
            Event::Authenticated => Next::Authenticated,
            Event::SessionOpened => Next::Opened,
            Event::SessionRefused(text) => Next::Refused(host_text(text)),
            Event::ShellRefused => Next::Refused(String::new()),
            Event::SessionExit(Exit::Status(n)) => Next::Exit(format!("status {n}")),
            Event::SessionExit(Exit::Signal(name)) => Next::Exit(format!("signal {name}")),
            Event::SessionClosed => Next::Closed,
            Event::Disconnected(_, text) => Next::Disconnected(host_text(text)),
        }
    }
}

/// A text from outside the terminal session must not control the terminal: it
/// could draw a question of ours.
fn host_text(bytes: &[u8]) -> String {
    let bytes = &bytes[..bytes.len().min(MAX_HOST_TEXT)];
    clean(String::from_utf8_lossy(bytes).trim_end())
}

fn clean(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '\r' => {}
            '\n' => out.push_str("\r\n"),
            '\t' => out.push(' '),
            c if c.is_control() => out.push('?'),
            c => out.push(c),
        }
    }
    out
}

fn key_problem(s: &Strings, problem: Problem) -> &'static str {
    match problem {
        Problem::NotAKey | Problem::WrongPassphrase => s.key_damaged,
        Problem::OtherType => s.key_other_type,
        Problem::OtherCipher => s.key_other_cipher,
    }
}

/// As `ssh` and `ssh-keygen -l` show it.
pub fn fingerprint(key: &[u8; 32]) -> String {
    let blob = encode(&PubKey::Ed25519(*key)).expect("a key fits");
    format!("SHA256:{}", STANDARD_NO_PAD.encode(sha256(&blob)))
}
