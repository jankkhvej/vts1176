//! `chacha20-poly1305@openssh.com`, how SSH encrypts packets (OpenSSH's
//! PROTOCOL.chacha20poly1305).
//!
//! It is not the construction of RFC 8439. There are two ChaCha20 keys: one
//! only for the packet's length, so that the receiver can read the length
//! before the rest has arrived, and one for everything else. The nonce is
//! the packet's sequence number. The Poly1305 key is the start of block 0 of
//! the main key's stream; the payload starts at block 1. The tag covers the
//! encrypted length and payload.

use crate::{Secret, chacha20, equal, poly1305, quiet};

/// Size of the length field in front of each packet.
pub const LENGTH: usize = 4;
/// Size of the tag behind each packet.
pub const TAG: usize = 16;

/// The tag does not fit: the packet was damaged or forged. The connection
/// must end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadTag;

/// The keys for one direction.
pub struct PacketCipher {
    main: Secret<32>,
    length: Secret<32>,
}

/// SSH's nonce is 64 bits (big endian) with a 64-bit block counter in front
/// of it, RFC 8439 has a 32-bit counter and 96 bits. They differ only in
/// what the word between them is called; it stays zero for any packet below
/// 256 GB.
fn nonce(sequence: u32) -> [u8; 12] {
    let mut nonce = [0; 12];
    nonce[8..].copy_from_slice(&sequence.to_be_bytes());
    nonce
}

impl PacketCipher {
    /// `keys`: the 64 bytes derived for this direction. The first half is
    /// the main key.
    pub fn new(keys: &Secret<64>) -> PacketCipher {
        let _quiet = quiet();
        let mut cipher = PacketCipher {
            main: Secret::zero(),
            length: Secret::zero(),
        };
        let (main, length) = keys.expose().split_at(32);
        cipher.main.expose_mut().copy_from_slice(main);
        cipher.length.expose_mut().copy_from_slice(length);
        cipher
    }

    /// The length field of the packet with this sequence number. Nothing has
    /// checked it yet: anyone on the way can change it, so limit it before
    /// waiting for that many bytes.
    pub fn read_length(&self, sequence: u32, encrypted: &[u8; LENGTH]) -> u32 {
        let mut length = *encrypted;
        chacha20(self.length.expose(), &nonce(sequence), 0, &mut length);
        u32::from_be_bytes(length)
    }

    fn tag(&self, sequence: u32, packet: &[u8]) -> [u8; TAG] {
        let _quiet = quiet();
        let mut key = Secret::<32>::zero();
        chacha20(self.main.expose(), &nonce(sequence), 0, key.expose_mut());
        poly1305(key.expose(), packet)
    }

    /// Check and decrypt a packet (length field and payload) in place. With
    /// a bad tag the packet stays as it was: nothing is decrypted before the
    /// tag has been checked.
    pub fn open(&self, sequence: u32, packet: &mut [u8], tag: &[u8; TAG]) -> Result<(), BadTag> {
        if packet.len() < LENGTH || !equal(&self.tag(sequence, packet), tag) {
            return Err(BadTag);
        }
        self.crypt(sequence, packet);
        Ok(())
    }

    /// Encrypt a packet (length field and payload) in place and return its
    /// tag. A sequence number must be used only once with the same keys.
    pub fn seal(&self, sequence: u32, packet: &mut [u8]) -> [u8; TAG] {
        assert!(packet.len() >= LENGTH, "a packet starts with its length");
        self.crypt(sequence, packet);
        self.tag(sequence, packet)
    }

    fn crypt(&self, sequence: u32, packet: &mut [u8]) {
        let (length, payload) = packet.split_at_mut(LENGTH);
        chacha20(self.length.expose(), &nonce(sequence), 0, length);
        chacha20(self.main.expose(), &nonce(sequence), 1, payload);
    }
}

/// Encrypt the secret part of an OpenSSH key file in place and return its
/// tag: like packet 0, but without a length field in front.
pub fn seal_file(keys: &Secret<64>, data: &mut [u8]) -> [u8; TAG] {
    let cipher = PacketCipher::new(keys);
    chacha20(cipher.main.expose(), &nonce(0), 1, data);
    cipher.tag(0, data)
}

/// The reverse of [`seal_file`]. With a bad tag `data` stays as it was; most
/// likely the passphrase was wrong.
pub fn open_file(keys: &Secret<64>, data: &mut [u8], tag: &[u8; TAG]) -> Result<(), BadTag> {
    let cipher = PacketCipher::new(keys);
    if !equal(&cipher.tag(0, data), tag) {
        return Err(BadTag);
    }
    chacha20(cipher.main.expose(), &nonce(0), 1, data);
    Ok(())
}
