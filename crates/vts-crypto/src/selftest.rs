//! One number that depends on every function in this crate.
//!
//! [`chain`] feeds the results of each round into the next, so a single
//! wrong bit anywhere changes the final value. The tests on the Mac compute
//! it with HACL* and with OpenBSD's and LibreSSL's code (vts-crypto-check)
//! and compare; the kernel computes it on the ARM and compares with the same
//! constant. So the ARM machine code is checked against two independent
//! implementations, of which only one is in the kernel.

use crate::{
    SigningKey, chacha20, ed25519_verify, poly1305, sha256, sha512, x25519, x25519_public,
};

/// The functions under test.
pub trait Suite {
    /// The public key for a secret one.
    fn x25519_public(secret: &[u8; 32]) -> [u8; 32];
    /// `None`: all zeros.
    fn x25519(secret: &[u8; 32], public: &[u8; 32]) -> Option<[u8; 32]>;
    /// Public key and signature.
    fn sign(seed: &[u8; 32], message: &[u8]) -> ([u8; 32], [u8; 64]);
    /// Whether the signature is right.
    fn verify(public: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool;
    /// Encrypt or decrypt in place, from this block on.
    fn chacha20(key: &[u8; 32], nonce: &[u8; 12], counter: u32, data: &mut [u8]);
    /// The tag of the message.
    fn poly1305(key: &[u8; 32], message: &[u8]) -> [u8; 16];
    /// SHA-256.
    fn sha256(data: &[u8]) -> [u8; 32];
    /// SHA-512.
    fn sha512(data: &[u8]) -> [u8; 64];
}

/// This crate's functions.
pub struct Hacl;

impl Suite for Hacl {
    fn x25519_public(secret: &[u8; 32]) -> [u8; 32] {
        x25519_public(secret)
    }
    fn x25519(secret: &[u8; 32], public: &[u8; 32]) -> Option<[u8; 32]> {
        x25519(secret, public).map(|s| *s.expose())
    }
    fn sign(seed: &[u8; 32], message: &[u8]) -> ([u8; 32], [u8; 64]) {
        let key = SigningKey::from_seed(seed);
        (*key.public(), key.sign(message))
    }
    fn verify(public: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
        ed25519_verify(public, message, signature)
    }
    fn chacha20(key: &[u8; 32], nonce: &[u8; 12], counter: u32, data: &mut [u8]) {
        chacha20(key, nonce, counter, data);
    }
    fn poly1305(key: &[u8; 32], message: &[u8]) -> [u8; 16] {
        poly1305(key, message)
    }
    fn sha256(data: &[u8]) -> [u8; 32] {
        sha256(data)
    }
    fn sha512(data: &[u8]) -> [u8; 64] {
        sha512(data)
    }
}

/// Rounds of the check in the kernel, and what they must give.
pub const ROUNDS: u32 = 16;
/// The hash after [`ROUNDS`] rounds.
pub const EXPECTED: [u8; 32] = [
    0x16, 0xe4, 0xbf, 0x74, 0x21, 0x72, 0x04, 0x9e, 0x57, 0xef, 0x5a, 0x87, 0xe2, 0x88, 0xff, 0x09,
    0x66, 0x19, 0x73, 0x13, 0x7e, 0x2a, 0xaa, 0xd8, 0x42, 0xc6, 0x0d, 0xa5, 0x13, 0xed, 0x77, 0xbb,
];

/// The hash after one round.
pub const EXPECTED_QUICK: [u8; 32] = [
    0xb7, 0xb0, 0x22, 0xcd, 0xd0, 0xb2, 0x80, 0xf3, 0x6f, 0xb5, 0x67, 0xaa, 0x43, 0x8f, 0x42, 0x85,
    0xb1, 0x7d, 0x1b, 0x10, 0x9d, 0x30, 0xa9, 0x2d, 0x2b, 0xfd, 0xd9, 0x8b, 0x6d, 0x90, 0xbf, 0x8e,
];

/// One round, for each boot: whether this board computes as it should.
pub fn quick() -> bool {
    chain::<Hacl>(1, || ()) == EXPECTED_QUICK
}

/// Run `rounds` rounds from a fixed start. `tick` is called after each
/// (the kernel's watchdog).
pub fn chain<S: Suite>(rounds: u32, mut tick: impl FnMut()) -> [u8; 32] {
    let mut state = S::sha512(b"VTS1176 crypto self-test");
    for round in 0..rounds {
        // Pseudo-random bytes from the state; lengths differ per round and
        // cover empty, partial and whole blocks.
        let mut data = [0; 600];
        let (key, rest) = split32(&state);
        #[expect(clippy::expect_used, reason = "the size is fixed")]
        let nonce = *rest.first_chunk::<12>().expect("32 bytes");
        S::chacha20(&key, &nonce, round, &mut data);
        let len = usize::from(u16::from_le_bytes([state[62], state[63]])) % (data.len() + 1);
        let message = &data[..len];

        let public = S::x25519_public(&key);
        // The other side's key: a real one, then any 32 bytes.
        let shared = S::x25519(&rest, &public).unwrap_or([0; 32]);
        let odd = S::x25519(&key, &rest).unwrap_or([0; 32]);
        let (signer, mut signature) = S::sign(&rest, message);
        let good = S::verify(&signer, message, &signature);
        signature[usize::from(state[60]) % 64] ^= 1 << (state[61] % 8);
        let forged = S::verify(&signer, message, &signature);

        let mut results = [0; 32 * 5 + 64 + 16 + 2];
        let mut at = 0;
        for part in [
            &public[..],
            &shared,
            &odd,
            &signer,
            &signature,
            &S::sha256(message),
            &S::poly1305(&shared, message),
            &[u8::from(good), u8::from(forged)],
        ] {
            results[at..at + part.len()].copy_from_slice(part);
            at += part.len();
        }
        let mut both = [0; 64 + 242];
        both[..64].copy_from_slice(&S::sha512(message));
        both[64..].copy_from_slice(&results);
        let next = S::sha512(&both);
        for (s, n) in state.iter_mut().zip(next) {
            *s ^= n;
        }
        tick();
    }
    S::sha256(&state)
}

#[expect(clippy::expect_used, reason = "the size is fixed")]
fn split32(bytes: &[u8; 64]) -> ([u8; 32], [u8; 32]) {
    let (a, b) = bytes.split_at(32);
    (
        a.try_into().expect("32 bytes"),
        b.try_into().expect("32 bytes"),
    )
}
