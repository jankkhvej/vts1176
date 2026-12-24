//! The buffers between the network and the packets.

use alloc::{boxed::Box, collections::VecDeque, vec, vec::Vec};
use core::ops::Range;

use vts_crypto::random::Generator;
use vts_crypto::ssh::LENGTH;
use vts_crypto::wipe;

use crate::encrypt::{KeyState, OVERHEAD, PADDED, SSH_PAYLOAD_START};
use crate::ident::OUR_VERSION;
use crate::packets::{Category, Packet};
use crate::sshwire::{EncodeBytes, SSHEncode, encode};
use crate::{Error, Result};

/// The longest packet that everyone must accept (RFC 4253, 6.1).
const SSH_MAX_PACKET: usize = 35000;
/// Room for answers to the server and for a key exchange that data must not
/// take.
pub(crate) const RESERVE: usize = 4096;
/// Packets that wait for the end of a key exchange, in bytes. More comes only
/// from a server that wants to fill our memory.
const MAX_DEFERRED: usize = 4096;

/// Holds one packet at a time.
pub(crate) struct TrafIn {
    buf: Box<[u8]>,
    state: RxState,
}

enum RxState {
    /// Waiting for the length of the packet; so many bytes are there.
    Length(usize),
    /// Waiting for the rest.
    Read { have: usize, expect: usize },
    /// Decrypted.
    Payload { len: usize },
    /// Data of the session that has not been read yet.
    Data(Range<usize>),
}

impl TrafIn {
    pub fn new() -> Self {
        TrafIn {
            buf: vec![0; SSH_MAX_PACKET].into(),
            state: RxState::Length(0),
        }
    }

    /// Take bytes up to the end of the packet; none while there is one.
    #[expect(
        clippy::indexing_slicing,
        reason = "`have` is below `expect`, which was compared with the size of `buf`"
    )]
    pub fn input(&mut self, keys: &mut KeyState, input: &[u8]) -> Result<usize> {
        let mut taken = 0;
        let mut fill = |buf: &mut [u8]| {
            let n = buf.len().min(input.len() - taken);
            buf[..n].copy_from_slice(&input[taken..][..n]);
            taken += n;
            n
        };
        if let RxState::Length(have) = &mut self.state {
            *have += fill(&mut self.buf[*have..LENGTH]);
            if *have < LENGTH {
                return Ok(taken);
            }
            #[expect(clippy::expect_used, reason = "the size is fixed")]
            let start = self.buf.first_chunk().expect("35000 bytes");
            let expect = keys.packet_length(start)?;
            if expect > self.buf.len() {
                return Err(Error::BigPacket(expect));
            }
            self.state = RxState::Read {
                have: LENGTH,
                expect,
            };
        }
        if let RxState::Read { have, expect } = &mut self.state {
            *have += fill(&mut self.buf[*have..*expect]);
            if have == expect {
                let len = keys.decrypt(&mut self.buf[..*expect])?;
                self.state = RxState::Payload { len };
            }
        }
        Ok(taken)
    }

    #[expect(clippy::indexing_slicing, reason = "`decrypt` has checked `len`")]
    pub fn payload(&self) -> Option<&[u8]> {
        match self.state {
            RxState::Payload { len } => Some(&self.buf[SSH_PAYLOAD_START..][..len]),
            _ => None,
        }
    }

    pub fn done_payload(&mut self) {
        if let RxState::Payload { .. } = self.state {
            self.state = RxState::Length(0);
        }
    }

    /// The payload is data for the session, its last `len` bytes.
    pub fn payload_is_data(&mut self, len: usize) {
        if let RxState::Payload { len: payload } = self.state {
            let end = SSH_PAYLOAD_START + payload;
            self.state = RxState::Data(end - len..end);
        }
    }

    #[expect(
        clippy::indexing_slicing,
        reason = "part of the payload, and only its start moves"
    )]
    pub fn data(&self) -> &[u8] {
        match &self.state {
            RxState::Data(range) => &self.buf[range.clone()],
            _ => &[],
        }
    }

    /// Returns how much it really was.
    pub fn consume_data(&mut self, len: usize) -> usize {
        let RxState::Data(range) = &mut self.state else {
            return 0;
        };
        let len = len.min(range.len());
        range.start += len;
        if range.start == range.end {
            self.state = RxState::Length(0);
        }
        len
    }
}

impl Drop for TrafIn {
    fn drop(&mut self) {
        wipe(&mut self.buf);
    }
}

/// Encrypted packets for the network, one after the other.
pub(crate) struct TrafOut {
    buf: Box<[u8]>,
    /// What the network has not taken yet.
    pending: Range<usize>,
    /// Between our KEXINIT and our NEWKEYS only packets of the key exchange may
    /// be sent. Others wait here, encoded.
    pub sending_kex: bool,
    deferred: VecDeque<Vec<u8>>,
}

impl TrafOut {
    pub fn new() -> Self {
        TrafOut {
            buf: vec![0; SSH_MAX_PACKET].into(),
            pending: 0..0,
            sending_kex: false,
            deferred: VecDeque::new(),
        }
    }

    #[expect(clippy::indexing_slicing, reason = "`write` keeps `pending` inside")]
    pub fn output(&self) -> &[u8] {
        &self.buf[self.pending.clone()]
    }

    pub fn consume_output(&mut self, len: usize) {
        self.pending.start += len.min(self.pending.len());
        if self.pending.is_empty() {
            self.pending = 0..0;
        }
    }

    pub fn room(&self) -> usize {
        self.buf.len() - self.pending.len()
    }

    /// The largest payload with data that may be sent now.
    pub fn data_room(&self) -> usize {
        if self.sending_kex || !self.deferred.is_empty() {
            return 0;
        }
        self.room().saturating_sub(RESERVE + OVERHEAD)
    }

    #[expect(clippy::indexing_slicing, reason = "our own version is short")]
    pub fn send_version(&mut self) {
        let version = OUR_VERSION.as_bytes();
        let line = &mut self.buf[..version.len() + 2];
        line[..version.len()].copy_from_slice(version);
        line[version.len()..].copy_from_slice(b"\r\n");
        self.pending = 0..version.len() + 2;
    }

    /// Append one packet.
    #[expect(
        clippy::indexing_slicing,
        reason = "`pending` is inside, see `encrypt`"
    )]
    fn write(&mut self, p: &dyn SSHEncode, block: usize, s: &mut Crypt<'_>) -> Result<()> {
        if self.pending.start > 0 {
            self.buf.copy_within(self.pending.clone(), 0);
            self.pending = 0..self.pending.len();
        }
        let free = &mut self.buf[self.pending.end..];
        let target = free.get_mut(SSH_PAYLOAD_START..).ok_or(Error::NoRoom)?;
        let mut payload = EncodeBytes { target, len: 0 };
        let result = p.enc(&mut payload).and_then(|()| {
            let len = payload.len;
            s.keys.encrypt(len, block, free, s.random)
        });
        match result {
            Ok(len) => self.pending.end += len,
            // It may have been a password.
            Err(_) => wipe(free),
        }
        result.map(|_| ())
    }
}

impl Drop for TrafOut {
    fn drop(&mut self) {
        wipe(&mut self.buf);
    }
}

/// A packet that is already encoded.
struct Encoded<'a>(&'a [u8]);

impl SSHEncode for Encoded<'_> {
    fn enc(&self, s: &mut dyn crate::sshwire::SSHSink) -> Result<()> {
        s.push(self.0)
    }
}

struct Crypt<'a> {
    keys: &'a mut KeyState,
    random: &'a mut Generator,
}

/// All that is needed to send.
pub(crate) struct TrafSend<'a> {
    pub out: &'a mut TrafOut,
    pub keys: &'a mut KeyState,
    pub random: &'a mut Generator,
}

impl TrafSend<'_> {
    fn write(&mut self, p: &dyn SSHEncode, block: usize) -> Result<()> {
        let mut crypt = Crypt {
            keys: self.keys,
            random: self.random,
        };
        self.out.write(p, block, &mut crypt)
    }

    /// Send a packet, now or as soon as it is allowed and there is room.
    pub fn send<'p>(&mut self, p: impl Into<Packet<'p>>) -> Result<()> {
        let p = p.into();
        if matches!(p.category(), Category::All | Category::Kex) {
            return self.write(&p, 8);
        }
        if self.keys.is_send_cleartext() {
            return Err(Error::BadUsage("not encrypted yet"));
        }
        if !self.out.sending_kex && self.out.deferred.is_empty() {
            match self.write(&p, 8) {
                Err(Error::NoRoom) => {}
                result => return result,
            }
        }
        let bytes = encode(&p)?;
        let waiting: usize = self.out.deferred.iter().map(Vec::len).sum();
        if waiting + bytes.len() > MAX_DEFERRED {
            return Err(Error::NoRoom);
        }
        self.out.deferred.push_back(bytes);
        Ok(())
    }

    /// Send a packet with a secret, now or not at all: it is never kept
    /// unencrypted.
    pub fn send_secret<'p>(&mut self, p: impl Into<Packet<'p>>) -> Result<()> {
        if self.keys.is_send_cleartext() {
            return Err(Error::BadUsage("not encrypted yet"));
        }
        if self.out.sending_kex || !self.out.deferred.is_empty() {
            return Err(Error::NoRoom);
        }
        self.write(&p.into(), PADDED)
    }

    /// Send an encoded packet of the key exchange.
    pub fn send_encoded(&mut self, payload: &[u8]) -> Result<()> {
        self.write(&Encoded(payload), 8)
    }

    /// Send what had to wait, as far as there is room.
    pub fn send_deferred(&mut self) -> Result<()> {
        while !self.out.sending_kex
            && let Some(first) = self.out.deferred.pop_front()
        {
            match self.write(&Encoded(&first), 8) {
                Err(Error::NoRoom) => {
                    self.out.deferred.push_front(first);
                    break;
                }
                result => result?,
            }
        }
        Ok(())
    }
}
