//! A small SSH server for the tests, and the client's side of the wire.
//!
//! The server does its key exchange and its packets on its own, from the RFCs,
//! and shares only the message types and the cryptography with the client.
#![allow(dead_code, reason = "each test uses a part of it")]

use std::sync::Arc;

use sunset::packets::*;
use sunset::sshwire::{BinString, Blob, encode};
use sunset::{Error, Event, NameList, Runner};
use vts_crypto::ssh::PacketCipher;
use vts_crypto::{Secret, SigningKey, ed25519_verify, sha256, x25519, x25519_public};

pub(crate) const KEXINIT: u8 = 20;
pub(crate) const NEWKEYS: u8 = 21;
pub(crate) const KEXREPLY: u8 = 31;

/// Sees every payload the server sends and says what is sent instead.
pub(crate) type Tamper = Box<dyn FnMut(Vec<u8>) -> Vec<Vec<u8>>>;

type Once = Box<dyn FnOnce(&mut Server)>;

pub(crate) struct Server {
    pub version: &'static str,
    client_version: Option<Vec<u8>>,
    received: Vec<u8>,
    /// For the client.
    pub out: Vec<u8>,
    enc: Option<PacketCipher>,
    dec: Option<PacketCipher>,
    next_dec: Option<PacketCipher>,
    pub seq_out: u32,
    seq_in: u32,
    pub host: SigningKey,
    pub user: &'static str,
    secret: [u8; 32],
    our_init: Option<Vec<u8>>,
    client_init: Vec<u8>,
    /// Until our NEWKEYS other packets wait.
    sending_kex: bool,
    waiting: Vec<Vec<u8>>,
    sent_close: bool,
    before: Option<(u8, Once)>,
    sess_id: Option<[u8; 32]>,
    pub kexes: usize,
    pub tamper: Tamper,
    /// What the server accepts.
    pub methods: &'static str,
    pub login_key: Option<[u8; 32]>,
    pub password: &'static str,
    /// So much the client allows us to send.
    pub window: usize,
    pub window_given: usize,
    pub echo: bool,
    /// Everything that came, but for the key exchange.
    pub got: Vec<Vec<u8>>,
    /// Lengths of the packets on the wire.
    pub lengths: Vec<usize>,
    /// Data of the session.
    pub typed: Vec<u8>,
}

fn string(bytes: &[u8]) -> Vec<u8> {
    [&(bytes.len() as u32).to_be_bytes()[..], bytes].concat()
}

fn mpint(number: &[u8]) -> Vec<u8> {
    let start = number.iter().position(|b| *b != 0).unwrap_or(number.len());
    let mut digits = number[start..].to_vec();
    if digits.first().is_some_and(|b| *b >= 0x80) {
        digits.insert(0, 0);
    }
    string(&digits)
}

impl Server {
    pub(crate) fn new() -> Self {
        Server {
            version: "SSH-2.0-test server",
            client_version: None,
            received: vec![],
            out: vec![],
            enc: None,
            dec: None,
            next_dec: None,
            seq_out: 0,
            seq_in: 0,
            host: SigningKey::from_seed(&[1; 32]),
            user: "user",
            secret: [2; 32],
            our_init: None,
            client_init: vec![],
            sending_kex: false,
            waiting: vec![],
            sent_close: false,
            before: None,
            sess_id: None,
            kexes: 0,
            tamper: Box::new(|p| vec![p]),
            methods: "publickey,password",
            login_key: None,
            password: "right",
            window: 0,
            window_given: 0,
            echo: true,
            got: vec![],
            lengths: vec![],
            typed: vec![],
        }
    }

    /// Call `f` once, just before the first packet of this kind is sent.
    pub(crate) fn sent_before(&mut self, kind: u8, f: impl FnOnce(&mut Server) + 'static) {
        self.before = Some((kind, Box::new(f)));
    }

    pub(crate) fn start(&mut self) {
        self.out.extend(self.version.as_bytes());
        self.out.extend(b"\r\n");
        self.start_kex();
    }

    pub(crate) fn start_kex(&mut self) {
        let init = encode(&Packet::KexInit(KexInit {
            cookie: [9; 16],
            kex: NameList("other,curve25519-sha256,kex-strict-s-v00@openssh.com"),
            hostsig: NameList("ssh-rsa,ssh-ed25519"),
            cipher_c2s: NameList("aes128-ctr,chacha20-poly1305@openssh.com"),
            cipher_s2c: NameList("chacha20-poly1305@openssh.com"),
            mac_c2s: NameList("other"),
            mac_s2c: NameList("other"),
            comp_c2s: NameList("none,zlib@openssh.com"),
            comp_s2c: NameList("none"),
            lang_c2s: NameList(""),
            lang_s2c: NameList(""),
            first_follows: false,
            reserved: 0,
        }))
        .unwrap();
        self.our_init = Some(init.clone());
        self.sending_kex = true;
        self.send_payload(init);
    }

    pub(crate) fn send<'a>(&mut self, p: impl Into<Packet<'a>>) {
        self.send_payload(encode(&p.into()).unwrap());
    }

    pub(crate) fn send_payload(&mut self, payload: Vec<u8>) {
        if self.sending_kex && payload[0] >= 50 {
            self.waiting.push(payload);
            return;
        }
        if let Some((_, f)) = self.before.take_if(|(kind, _)| *kind == payload[0]) {
            f(self);
        }
        self.sent_close |= payload[0] == 97;
        for payload in (self.tamper)(payload) {
            self.send_raw(&payload);
        }
    }

    /// Without tampering.
    pub(crate) fn send_raw(&mut self, payload: &[u8]) {
        let skip = if self.enc.is_some() { 4 } else { 0 };
        let mut padding = 4;
        while (5 - skip + payload.len() + padding) % 8 != 0 {
            padding += 1;
        }
        let mut packet = ((1 + payload.len() + padding) as u32)
            .to_be_bytes()
            .to_vec();
        packet.push(padding as u8);
        packet.extend(payload);
        packet.extend(vec![0; padding]);
        if let Some(cipher) = &self.enc {
            let tag = cipher.seal(self.seq_out, &mut packet);
            packet.extend(tag);
        }
        self.seq_out += 1;
        self.out.extend(packet);
    }

    pub(crate) fn send_text(&mut self, text: &[u8]) {
        self.window = self.window.checked_sub(text.len()).expect("window");
        self.send(ChannelData {
            num: 0,
            data: BinString(text),
        });
    }

    pub(crate) fn input(&mut self, bytes: &[u8]) {
        self.received.extend(bytes);
        if self.client_version.is_none() {
            let Some(end) = self.received.windows(2).position(|w| w == b"\r\n") else {
                return;
            };
            self.client_version = Some(self.received[..end].to_vec());
            self.received.drain(..end + 2);
        }
        while let Some(payload) = self.next_packet() {
            self.handle(payload);
        }
    }

    fn next_packet(&mut self) -> Option<Vec<u8>> {
        let start = self.received.first_chunk()?;
        let (length, tag) = match &self.dec {
            Some(cipher) => (cipher.read_length(self.seq_in, start), 16),
            None => (u32::from_be_bytes(*start), 0),
        };
        let len = 4 + length as usize;
        assert!(len <= 35000, "the client sent garbage");
        if self.received.len() < len + tag {
            return None;
        }
        let mut packet: Vec<u8> = self.received.drain(..len + tag).collect();
        self.lengths.push(packet.len());
        if let Some(cipher) = &self.dec {
            let tag = packet.split_off(len).try_into().unwrap();
            cipher.open(self.seq_in, &mut packet, &tag).expect("tag");
            assert_eq!(length % 8, 0);
        } else {
            assert_eq!(len % 8, 0);
        }
        self.seq_in += 1;
        let padding = usize::from(packet[4]);
        assert!(padding >= 4);
        Some(packet[5..len - padding].to_vec())
    }

    fn handle(&mut self, payload: Vec<u8>) {
        let p = Packet::from_bytes(&payload)
            .expect("bad packet from the client")
            .expect("unknown packet from the client");
        // While keys are exchanged the client may send nothing else.
        let kex = p.category() == Category::Kex;
        // But to give up.
        let fine = kex || matches!(p, Packet::Disconnect(_));
        assert!(fine || (self.dec.is_some() && self.next_dec.is_none()));
        assert!(fine || self.client_init.is_empty());
        if !kex {
            self.got.push(payload.clone());
        }
        match p {
            Packet::KexInit(p) => {
                assert!(p.kex.has("kex-strict-c-v00@openssh.com"));
                self.client_init = payload.clone();
                if self.our_init.is_none() {
                    self.start_kex();
                }
            }
            Packet::KexDHInit(p) => self.reply_kex(p.q_c.0),
            Packet::NewKeys(_) => {
                self.dec = Some(self.next_dec.take().expect("NEWKEYS too early"));
                self.seq_in = 0;
                self.client_init.clear();
                self.kexes += 1;
            }
            Packet::ServiceRequest(p) => self.send(ServiceAccept { name: p.name }),
            Packet::UserauthRequest(p) => {
                assert_eq!(p.username.0, self.user.as_bytes());
                assert_eq!(p.service, "ssh-connection");
                self.login(&payload, &p.method);
            }
            Packet::ChannelOpen(p) => {
                self.window = p.initial_window as usize;
                self.window_given = self.window;
                assert_eq!(p.kind, "session");
                self.send(ChannelOpenConfirmation {
                    num: p.sender_num,
                    sender_num: 77,
                    initial_window: 100_000,
                    max_packet: 32768,
                });
            }
            Packet::ChannelRequest(p) => {
                assert_eq!(p.num, 77);
                if p.want_reply {
                    self.send(ChannelSuccess { num: 0 });
                }
                if p.req == ChannelReqType::Shell {
                    self.send_text(b"$ ");
                }
            }
            Packet::ChannelWindowAdjust(p) => {
                self.window += p.adjust as usize;
                self.window_given += p.adjust as usize;
            }
            Packet::ChannelData(p) => {
                assert_eq!(p.num, 77);
                self.typed.extend(p.data.0);
                if self.echo {
                    self.send_text(p.data.0);
                }
            }
            Packet::ChannelClose(_) if !self.sent_close => self.send(ChannelClose { num: 0 }),
            _ => {}
        }
    }

    fn reply_kex(&mut self, q_c: &[u8]) {
        let q_s = x25519_public(&self.secret);
        let k = x25519(&self.secret, q_c.try_into().unwrap()).unwrap();
        let k_s = encode(&PubKey::Ed25519(*self.host.public())).unwrap();
        let transcript = [
            string(self.client_version.as_ref().unwrap()),
            string(self.version.as_bytes()),
            string(&self.client_init),
            string(&self.our_init.take().unwrap()),
            string(&k_s),
            string(q_c),
            string(&q_s),
            mpint(k.expose()),
        ];
        let h = sha256(&transcript.concat());
        let sess_id = *self.sess_id.get_or_insert(h);
        self.send(KexDHReply {
            k_s: Blob(PubKey::Ed25519(*self.host.public())),
            q_s: BinString(&q_s),
            sig: Blob(Signature::Ed25519(self.host.sign(&h))),
        });
        let key = |letter: u8| {
            let start = [&mpint(k.expose())[..], &h].concat();
            let first = sha256(&[&start[..], &[letter], &sess_id].concat());
            let second = sha256(&[&start[..], &first].concat());
            let mut both: [u8; 64] = [first, second].concat().try_into().unwrap();
            PacketCipher::new(&Secret::take(&mut both))
        };
        self.send(NewKeys {});
        self.enc = Some(key(b'D'));
        self.seq_out = 0;
        self.next_dec = Some(key(b'C'));
        self.sending_kex = false;
        for payload in std::mem::take(&mut self.waiting) {
            self.send_payload(payload);
        }
    }

    fn login(&mut self, payload: &[u8], method: &AuthMethod<'_>) {
        let ok = match method {
            AuthMethod::Password(password) => *password == self.password.as_bytes(),
            AuthMethod::PubKey(key, None) if self.login_key == Some(*key) => {
                let ok = UserauthPkOk {
                    algo: "ssh-ed25519",
                    key: Blob(PubKey::Ed25519(*key)),
                };
                let mut p = vec![60];
                p.extend(encode(&ok).unwrap());
                return self.send_payload(p);
            }
            AuthMethod::PubKey(key, Some(signature)) if self.login_key == Some(*key) => {
                // The signature covers the packet up to itself (4 + 4 + 11 + 4
                // + 64 bytes), behind the session's id.
                let signed = &payload[..payload.len() - 87];
                let message = [string(&self.sess_id.unwrap()), signed.to_vec()].concat();
                ed25519_verify(key, &message, signature)
            }
            _ => false,
        };
        if ok {
            self.send(UserauthSuccess {});
        } else {
            let methods = NameList(self.methods);
            self.send(UserauthFailure {
                methods,
                partial: false,
            });
        }
    }
}

/// The client with a caller that answers its questions.
pub(crate) struct Client {
    pub runner: Runner,
    /// Names of the events, without `Again`, and with texts where they have one.
    pub events: Vec<String>,
    pub screen: Vec<u8>,
    pub key: Option<Arc<SigningKey>>,
    pub passwords: Vec<&'static str>,
    pub host_key: Option<[u8; 32]>,
    pub accept: bool,
    pub read: bool,
}

impl Client {
    #[expect(
        clippy::disallowed_methods,
        reason = "a seed makes the test repeatable"
    )]
    pub(crate) fn new() -> Self {
        Client {
            runner: Runner::from_seed(&[3; 32]),
            events: vec![],
            screen: vec![],
            key: None,
            passwords: vec!["right"],
            host_key: None,
            accept: true,
            read: true,
        }
    }

    /// One step. Returns whether there may be more to do.
    pub(crate) fn step(&mut self) -> Result<bool, Error> {
        let event = self.runner.progress()?;
        let name = match event {
            Event::HostKey(key) => {
                self.host_key = Some(*key);
                "HostKey".into()
            }
            Event::Banner(text) => format!("Banner {}", text.escape_ascii()),
            Event::Disconnected(n, text) => format!("Disconnected {n} {}", text.escape_ascii()),
            Event::SessionRefused(text) => format!("SessionRefused {}", text.escape_ascii()),
            other => format!("{other:?}"),
        };
        let more = event != Event::None;
        match event {
            Event::HostKey(&key) if self.accept => self.runner.accept_host_key(&key)?,
            Event::Username => self.runner.username("user")?,
            Event::Key => {
                let key = self.key.take();
                self.runner.key(key)?;
            }
            Event::Password => {
                let password = self.passwords.pop();
                match self.runner.password(password) {
                    // A real caller would try again.
                    Err(Error::NoRoom) => {}
                    result => result?,
                }
            }
            Event::Authenticated => self.runner.open_session()?,
            Event::SessionOpened => {
                self.runner.pty("xterm-256color", 128, 48)?;
                self.runner.env("LANG", "pl_PL.UTF-8")?;
                self.runner.shell()?;
            }
            _ => {}
        }
        if !["Again", "None"].contains(&name.as_str()) {
            self.events.push(name);
        }
        if self.read && !self.runner.data().is_empty() {
            self.screen.extend(self.runner.data());
            self.runner.consume_data(usize::MAX);
            return Ok(true);
        }
        Ok(more)
    }
}

/// Carry bytes until both sides are at rest. `chunk`: at most so many at a time.
pub(crate) fn run(client: &mut Client, server: &mut Server, chunk: usize) -> Result<(), Error> {
    loop {
        let mut moved = client.step()?;
        let output = client.runner.output();
        let len = output.len().min(chunk);
        server.input(&output[..len]);
        client.runner.consume_output(len);
        moved |= len > 0;

        let len = server.out.len().min(chunk);
        let taken = client.runner.input(&server.out[..len])?;
        server.out.drain(..taken);
        moved |= taken > 0;
        if !moved {
            return Ok(());
        }
    }
}

/// Logged in with the password, with a shell.
pub(crate) fn connected() -> (Client, Server) {
    let (mut client, mut server) = (Client::new(), Server::new());
    server.start();
    run(&mut client, &mut server, usize::MAX).unwrap();
    assert_eq!(client.screen, b"$ ");
    client.screen.clear();
    client.events.clear();
    (client, server)
}
