//! Encryption, and packing a payload into a packet (RFC 4253, section 6).

use alloc::boxed::Box;

use vts_crypto::random::Generator;
use vts_crypto::ssh::{LENGTH, PacketCipher, TAG};

use crate::{Error, Result};

/// Packets are filled up to a multiple of this.
const BLOCK: usize = 8;
const MIN_PADDING: usize = 4;
/// The payload comes after the packet's length and the padding's.
pub(crate) const SSH_PAYLOAD_START: usize = LENGTH + 1;
/// At most this much is added to a payload ([`PADDED`] apart).
pub(crate) const OVERHEAD: usize = SSH_PAYLOAD_START + MIN_PADDING + BLOCK + TAG;
/// Fill up packets with a password to a multiple of this, so that their size
/// says less about its length. OpenSSH does the same.
pub(crate) const PADDED: usize = 64;

/// New keys after this many bytes in one direction: 1 GB, as RFC 4253
/// (section 9) recommends. OpenSSH does the same for this cipher.
const REKEY_OUT: u64 = 1 << 30;
/// A little more, so that not both sides start at the same time.
const REKEY_IN: u64 = REKEY_OUT + (REKEY_OUT >> 6);

/// Keys and packet numbers of both directions. `None`: not encrypted yet.
pub(crate) struct KeyState {
    enc: Option<Box<PacketCipher>>,
    dec: Option<Box<PacketCipher>>,
    seq_encrypt: u32,
    seq_decrypt: u32,
    bytes_out: u64,
    bytes_in: u64,
}

impl KeyState {
    pub fn new_cleartext() -> Self {
        KeyState {
            enc: None,
            dec: None,
            seq_encrypt: 0,
            seq_decrypt: 0,
            bytes_out: 0,
            bytes_in: 0,
        }
    }

    pub fn is_send_cleartext(&self) -> bool {
        self.enc.is_none()
    }

    pub fn is_recv_cleartext(&self) -> bool {
        self.dec.is_none()
    }

    pub fn is_rekey_needed(&self) -> bool {
        self.bytes_out > REKEY_OUT || self.bytes_in > REKEY_IN
    }

    /// From the next packet on. Strict key exchange: the numbers start again.
    pub fn rekey_send(&mut self, keys: Box<PacketCipher>) {
        self.enc = Some(keys);
        self.seq_encrypt = 0;
        self.bytes_out = 0;
    }

    pub fn rekey_recv(&mut self, keys: Box<PacketCipher>) {
        self.dec = Some(keys);
        self.seq_decrypt = 0;
        self.bytes_in = 0;
    }

    /// The number of the next packet to come.
    pub fn recv_seq(&self) -> u32 {
        self.seq_decrypt
    }

    /// How long the packet is that starts with `start`, all in all.
    pub fn packet_length(&self, start: &[u8; LENGTH]) -> Result<usize> {
        let (length, tag) = match &self.dec {
            Some(cipher) => (cipher.read_length(self.seq_decrypt, start), TAG),
            None => (u32::from_be_bytes(*start), 0),
        };
        // At least the padding's length, one byte of payload and the padding,
        // which makes one block.
        let length = length as usize;
        if length < BLOCK {
            return Err(Error::BadDecrypt);
        }
        length
            .checked_add(LENGTH + tag)
            .ok_or(Error::BigPacket(length))
    }

    /// Check and decrypt a whole packet in place. Returns the length of its
    /// payload, which starts at [`SSH_PAYLOAD_START`].
    pub fn decrypt(&mut self, packet: &mut [u8]) -> Result<usize> {
        let len = match &self.dec {
            Some(cipher) => {
                let (body, tag) = packet.split_last_chunk_mut().ok_or(Error::BadDecrypt)?;
                cipher
                    .open(self.seq_decrypt, body, tag)
                    .map_err(|_| Error::BadDecrypt)?;
                body.len()
            }
            None => packet.len(),
        };
        // A number must not be used twice with a key. New keys come long
        // before that, unless the server ignores our wish for them.
        self.seq_decrypt = self
            .seq_decrypt
            .checked_add(1)
            .ok_or(Error::SSHProto("no new keys"))?;
        self.bytes_in += packet.len() as u64;

        // OpenSSH's format leaves the length field out of the blocks; without
        // encryption it is part of them.
        let blocks = if self.dec.is_some() {
            len - LENGTH
        } else {
            len
        };
        if !blocks.is_multiple_of(BLOCK) {
            return Err(Error::SSHProto("packet length"));
        }
        let padding = packet.get(LENGTH).map_or(0, |p| usize::from(*p));
        if padding < MIN_PADDING {
            return Err(Error::SSHProto("padding"));
        }
        len.checked_sub(SSH_PAYLOAD_START + padding)
            .filter(|payload| *payload > 0)
            .ok_or(Error::SSHProto("padding"))
    }

    /// Make a packet of the payload that is already in its place in `buf`,
    /// filled up to a multiple of `block`. Returns its length. After
    /// [`Error::NoRoom`] nothing has changed.
    #[expect(
        clippy::indexing_slicing,
        reason = "`packet` has `len` bytes at least, and padding is a part of them"
    )]
    #[expect(
        clippy::cast_possible_truncation,
        reason = "at most 35000 bytes, and less than two blocks of padding"
    )]
    pub fn encrypt(
        &mut self,
        payload: usize,
        block: usize,
        buf: &mut [u8],
        random: &mut Generator,
    ) -> Result<usize> {
        let (skip, tag_len) = match self.enc {
            Some(_) => (LENGTH, TAG),
            None => (0, 0),
        };
        let mut padding = block - (SSH_PAYLOAD_START - skip + payload) % block;
        if padding < MIN_PADDING {
            padding += block;
        }
        let len = SSH_PAYLOAD_START + payload + padding;
        let packet = buf.get_mut(..len + tag_len).ok_or(Error::NoRoom)?;
        let seq = self.seq_encrypt;
        self.seq_encrypt = seq.checked_add(1).ok_or(Error::SSHProto("no new keys"))?;
        self.bytes_out += packet.len() as u64;

        packet[..LENGTH].copy_from_slice(&((len - LENGTH) as u32).to_be_bytes());
        packet[LENGTH] = padding as u8;
        random.fill(&mut packet[len - padding..len]);
        if let Some(cipher) = &self.enc {
            let (body, tag) = packet.split_at_mut(len);
            tag.copy_from_slice(&cipher.seal(seq, body));
        }
        Ok(len + tag_len)
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::disallowed_methods,
        reason = "a seed makes the test repeatable"
    )]

    use super::*;
    use alloc::vec;
    use vts_crypto::Secret;

    fn pair(encrypted: bool) -> (KeyState, KeyState) {
        let (mut a, mut b) = (KeyState::new_cleartext(), KeyState::new_cleartext());
        if encrypted {
            let keys = Secret::take(&mut core::array::from_fn(|i| i as u8));
            a.rekey_send(Box::new(PacketCipher::new(&keys)));
            b.rekey_recv(Box::new(PacketCipher::new(&keys)));
        }
        (a, b)
    }

    #[test]
    fn round_trips() {
        let mut random = Generator::from_seed(&[1; 32]);
        for encrypted in [false, true] {
            let (mut a, mut b) = pair(encrypted);
            for len in 1..200 {
                let block = if len % 2 == 0 { BLOCK } else { PADDED };
                let mut buf = vec![0; 400];
                buf[SSH_PAYLOAD_START..][..len].fill(len as u8);
                let size = a.encrypt(len, block, &mut buf, &mut random).unwrap();
                assert!(block == PADDED || size <= len + OVERHEAD);
                buf.truncate(size);
                assert_eq!(b.packet_length(buf.first_chunk().unwrap()), Ok(size));
                assert_eq!(b.decrypt(&mut buf), Ok(len));
                assert_eq!(buf[SSH_PAYLOAD_START..][..len], vec![len as u8; len]);
            }
            assert_eq!(a.seq_encrypt, 199);
            assert_eq!(b.seq_decrypt, 199);
        }
    }

    #[test]
    fn every_damaged_bit_is_noticed() {
        let mut random = Generator::from_seed(&[1; 32]);
        let (mut a, _) = pair(true);
        let mut good = vec![7; 64];
        let size = a.encrypt(10, BLOCK, &mut good, &mut random).unwrap();
        good.truncate(size);
        for bit in 0..size * 8 {
            let mut bad = good.clone();
            bad[bit / 8] ^= 1 << (bit % 8);
            assert_eq!(pair(true).1.decrypt(&mut bad), Err(Error::BadDecrypt));
        }
        assert_eq!(pair(true).1.decrypt(&mut good), Ok(10));
    }

    #[test]
    fn without_room_nothing_changes() {
        let mut random = Generator::from_seed(&[1; 32]);
        let (mut a, _) = pair(true);
        let mut buf = vec![3; 35];
        // 5 + 10 + 5 for the packet, 16 for the tag.
        let r = a.encrypt(10, BLOCK, &mut buf, &mut random);
        assert_eq!(r, Err(Error::NoRoom));
        assert_eq!((a.seq_encrypt, buf), (0, vec![3; 35]));
    }

    #[test]
    fn bad_lengths() {
        let mut keys = KeyState::new_cleartext();
        assert_eq!(keys.packet_length(&[0, 0, 0, 7]), Err(Error::BadDecrypt));
        assert_eq!(keys.packet_length(&[0, 0, 0, 8]), Ok(12));
        // Not a multiple of the block; too little padding; more than there is;
        // no payload at all.
        for packet in [
            &mut [0, 0, 0, 9, 4, 1, 1, 0, 0, 0, 0, 0, 0][..],
            &mut [0, 0, 0, 12, 3, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0],
            &mut [0, 0, 0, 12, 12, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0],
            &mut [0, 0, 0, 12, 11, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0],
        ] {
            assert!(matches!(keys.decrypt(packet), Err(Error::SSHProto(_))));
        }
    }

    #[test]
    fn new_keys_in_time() {
        let mut keys = KeyState::new_cleartext();
        keys.bytes_out = REKEY_OUT;
        assert!(!keys.is_rekey_needed());
        keys.bytes_out += 1;
        assert!(keys.is_rekey_needed());
        // And never a packet number twice.
        keys.seq_decrypt = u32::MAX;
        let mut packet = [0, 0, 0, 12, 4, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0];
        assert_eq!(
            keys.decrypt(&mut packet),
            Err(Error::SSHProto("no new keys"))
        );
    }
}
