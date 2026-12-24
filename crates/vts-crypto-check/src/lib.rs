//! The same functions as `vts-crypto`, from OpenBSD and LibreSSL
//! (third_party/openbsd-crypto), to compare results with. For tests on the
//! Mac only: nothing here takes care of secrets.
//!
//! build.rs reads this file and compares its declarations with the C headers.

use core::ffi::c_char;

use vts_crypto::selftest::Suite;

unsafe extern "C" {
    /// 1, or 0 if the result is all zeros.
    fn curve25519(out: *mut u8, scalar: *const u8, point: *const u8) -> i32;
    /// LibreSSL's second implementation of the same.
    fn X25519(out: *mut u8, scalar: *const u8, point: *const u8) -> i32;
    fn ED25519_public_from_private(public: *mut u8, seed: *const u8);
    fn ED25519_sign(
        signature: *mut u8,
        message: *const u8,
        len: usize,
        public: *const u8,
        seed: *const u8,
    ) -> i32;
    fn ED25519_verify(
        message: *const u8,
        len: usize,
        signature: *const u8,
        public: *const u8,
    ) -> i32;
    fn check_chacha20(
        key: *const u8,
        nonce: *const u8,
        counter: *const u8,
        data: *mut u8,
        len: u32,
    );
    fn poly1305_init(state: *mut Poly1305, key: *const u8);
    fn poly1305_update(state: *mut Poly1305, data: *const u8, len: usize);
    fn poly1305_finish(state: *mut Poly1305, tag: *mut u8);
    fn SHA256Init(ctx: *mut Sha2);
    fn SHA256Update(ctx: *mut Sha2, data: *const u8, len: usize);
    fn SHA256Final(out: *mut u8, ctx: *mut Sha2);
    fn SHA512Init(ctx: *mut Sha2);
    fn SHA512Update(ctx: *mut Sha2, data: *const u8, len: usize);
    fn SHA512Final(out: *mut u8, ctx: *mut Sha2);
    fn bcrypt_pbkdf(
        passphrase: *const c_char,
        passphrase_len: usize,
        salt: *const u8,
        salt_len: usize,
        keys: *mut u8,
        keys_len: usize,
        rounds: u32,
    ) -> i32;
}

/// OpenBSD's `bcrypt_pbkdf`.
pub fn bcrypt<const N: usize>(passphrase: &[u8], salt: &[u8], rounds: u32) -> [u8; N] {
    let mut keys = [0; N];
    // SAFETY: the sizes are those of the C prototype.
    let ok = unsafe {
        bcrypt_pbkdf(
            passphrase.as_ptr().cast(),
            passphrase.len(),
            salt.as_ptr(),
            salt.len(),
            keys.as_mut_ptr(),
            N,
            rounds,
        )
    };
    assert_eq!(ok, 0);
    keys
}

/// Room for `poly1305_state` (14 longs, a size, 17 bytes).
#[repr(C, align(16))]
struct Poly1305([u8; 256]);
/// Room for `SHA2_CTX` (64 + 16 + 128 bytes).
#[repr(C, align(16))]
struct Sha2([u8; 256]);

/// OpenBSD's and LibreSSL's functions.
pub struct Bsd;

impl Suite for Bsd {
    fn x25519_public(secret: &[u8; 32]) -> [u8; 32] {
        let mut base = [0; 32];
        base[0] = 9;
        Self::x25519(secret, &base).expect("the base point has a large order")
    }

    fn x25519(secret: &[u8; 32], public: &[u8; 32]) -> Option<[u8; 32]> {
        let (mut a, mut b) = ([0; 32], [0; 32]);
        // SAFETY: the sizes are those of the C prototypes.
        let ok = unsafe {
            [
                curve25519(a.as_mut_ptr(), secret.as_ptr(), public.as_ptr()),
                X25519(b.as_mut_ptr(), secret.as_ptr(), public.as_ptr()),
            ]
        };
        assert_eq!(a, b, "OpenBSD's kernel and LibreSSL differ");
        assert_eq!(ok, [i32::from(a != [0; 32]); 2]);
        (ok[0] == 1).then_some(a)
    }

    fn sign(seed: &[u8; 32], message: &[u8]) -> ([u8; 32], [u8; 64]) {
        let (mut public, mut signature) = ([0; 32], [0; 64]);
        // SAFETY: the sizes are those of the C prototypes, or are passed on.
        unsafe {
            ED25519_public_from_private(public.as_mut_ptr(), seed.as_ptr());
            let ok = ED25519_sign(
                signature.as_mut_ptr(),
                message.as_ptr(),
                message.len(),
                public.as_ptr(),
                seed.as_ptr(),
            );
            assert_eq!(ok, 1);
        }
        (public, signature)
    }

    fn verify(public: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
        let (m, len) = (message.as_ptr(), message.len());
        // SAFETY: the sizes are those of the C prototypes, or are passed on.
        unsafe { ED25519_verify(m, len, signature.as_ptr(), public.as_ptr()) == 1 }
    }

    fn chacha20(key: &[u8; 32], nonce: &[u8; 12], counter: u32, data: &mut [u8]) {
        let counter = counter.to_le_bytes();
        // SAFETY: the sizes are those of the C prototypes, or are passed on.
        unsafe {
            check_chacha20(
                key.as_ptr(),
                nonce.as_ptr(),
                counter.as_ptr(),
                data.as_mut_ptr(),
                data.len() as u32,
            );
        }
    }

    fn poly1305(key: &[u8; 32], message: &[u8]) -> [u8; 16] {
        let mut state = Poly1305([0; 256]);
        let mut tag = [0; 16];
        // SAFETY: as above; the state is large enough (see its type).
        unsafe {
            poly1305_init(&raw mut state, key.as_ptr());
            poly1305_update(&raw mut state, message.as_ptr(), message.len());
            poly1305_finish(&raw mut state, tag.as_mut_ptr());
        }
        tag
    }

    fn sha256(data: &[u8]) -> [u8; 32] {
        let mut ctx = Sha2([0; 256]);
        let mut out = [0; 32];
        // SAFETY: as above; the context is large enough (see its type).
        unsafe {
            SHA256Init(&raw mut ctx);
            SHA256Update(&raw mut ctx, data.as_ptr(), data.len());
            SHA256Final(out.as_mut_ptr(), &raw mut ctx);
        }
        out
    }

    fn sha512(data: &[u8]) -> [u8; 64] {
        let mut ctx = Sha2([0; 256]);
        let mut out = [0; 64];
        // SAFETY: as above; the context is large enough (see its type).
        unsafe {
            SHA512Init(&raw mut ctx);
            SHA512Update(&raw mut ctx, data.as_ptr(), data.len());
            SHA512Final(out.as_mut_ptr(), &raw mut ctx);
        }
        out
    }
}
