//! The cryptography of the SSH client.
//!
//! All of the mathematics but one function ([`bcrypt`]) is HACL*
//! (third_party/hacl-star), C code generated from a machine-checked proof.
//! This crate is the only place that calls it:
//! it gives each function a safe Rust signature and adds what HACL* leaves
//! to the caller:
//!
//! - an X25519 result of all zeros and Ed25519 keys of small order are
//!   refused;
//! - secrets are overwritten when dropped ([`Secret`]), and so is the stack
//!   that a function with secrets has used;
//! - byte strings are compared without stopping at the first difference
//!   ([`equal`]);
//! - SSH's own way of combining ChaCha20 and Poly1305 ([`ssh`]);
//! - random numbers for keys, from more than one source ([`random`]);
//! - a sign that secrets are in use, so that a crash report leaves out the
//!   registers ([`quiet`]).
//!
//! What is proven, tested and only trusted is in docs/brief.md (SSH and
//! crypto).

#![no_std]
#![warn(clippy::expect_used, clippy::panic, clippy::string_slice)] // each would restart the board
#![warn(missing_docs)]

pub mod bcrypt;
#[doc(hidden)]
pub mod blowfish_pi;
mod ffi;
pub mod random;
pub mod selftest;
mod sha2;
pub mod ssh;

pub use sha2::{Sha256, Sha512, sha256, sha512};

use core::hint::black_box;
use core::mem::MaybeUninit;
use core::ptr;
use core::sync::atomic::{AtomicU32, Ordering, compiler_fence};

/// Overwrite `bytes` with zeros, also when nothing reads them again.
pub fn wipe(bytes: &mut [u8]) {
    for b in bytes {
        // SAFETY: a valid, exclusive reference.
        unsafe { ptr::write_volatile(b, 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

/// How many [`Quiet`] there are.
static QUIET: AtomicU32 = AtomicU32::new(0);

/// While one of these lives, the CPU's registers may hold secrets and must
/// not be shown.
pub struct Quiet(());

/// Every function here that handles secrets does this by itself. Code that
/// works on a [`Secret`] outside of this crate has to hold one too.
pub fn quiet() -> Quiet {
    QUIET.fetch_add(1, Ordering::Relaxed);
    compiler_fence(Ordering::SeqCst);
    Quiet(())
}

impl Drop for Quiet {
    fn drop(&mut self) {
        compiler_fence(Ordering::SeqCst);
        QUIET.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Whether the registers may hold secrets now. For the crash report.
pub fn secrets_in_use() -> bool {
    QUIET.load(Ordering::Relaxed) != 0
}

/// Bytes that are overwritten when dropped. No `Debug`, `Clone` or `Copy`,
/// so that they do not end up in a log or a forgotten copy.
///
/// Rust may still copy the bytes when a value is moved, so make them where
/// they stay.
pub struct Secret<const N: usize>([u8; N]);

impl<const N: usize> Secret<N> {
    /// All zeros, to be filled where it stays.
    pub const fn zero() -> Self {
        Secret([0; N])
    }

    /// Take the secret out of `bytes`, which are wiped.
    pub fn take(bytes: &mut [u8; N]) -> Self {
        let secret = Secret(*bytes);
        wipe(bytes);
        secret
    }

    /// The bytes. Do not copy them.
    pub fn expose(&self) -> &[u8; N] {
        &self.0
    }

    /// The bytes, to write them in place.
    pub fn expose_mut(&mut self) -> &mut [u8; N] {
        &mut self.0
    }
}

impl<const N: usize> Drop for Secret<N> {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// Compare without giving away by the time taken where the first difference
/// is. The lengths are not secret.
pub fn equal(a: &[u8], b: &[u8]) -> bool {
    let _quiet = quiet();
    if a.len() != b.len() {
        return false;
    }
    let mut difference = 0;
    for (x, y) in a.iter().zip(b) {
        // black_box: keep the compiler from seeing that the rest does not
        // matter once a bit is set.
        difference = black_box(difference | (x ^ y));
    }
    difference == 0
}

/// Stack that the functions of HACL* with secrets use at most (measured by
/// `vts.run=crypto-bench`), with room to spare.
const DEEP: usize = 4 * 1024 / 4;
/// The same for ChaCha20, Poly1305 and the hashes.
const SHALLOW: usize = 1536 / 4;

/// Overwrite `WORDS` words of stack below the caller's frame, where the C
/// function it has just called kept its variables.
#[inline(never)]
fn wipe_stack<const WORDS: usize>() {
    let mut area = [const { MaybeUninit::<u32>::uninit() }; WORDS];
    for word in &mut area {
        // SAFETY: a valid, exclusive reference.
        unsafe { ptr::write_volatile(word, MaybeUninit::new(0)) };
    }
    compiler_fence(Ordering::SeqCst);
}

/// Stack that [`scrubbed`] overwrites, in words.
const SCRUBBED: usize = 8 * 1024 / 4;

/// Run `f`, which works on secrets, and then overwrite the stack it has
/// used: moving a [`Secret`] can leave copies there. For code outside of
/// this crate; `f` must not need more than 8 KB of stack.
pub fn scrubbed<R>(f: impl FnOnce() -> R) -> R {
    // Not inlined, so that everything `f` does is below this frame.
    #[inline(never)]
    fn call<R>(f: impl FnOnce() -> R) -> R {
        f()
    }
    let _quiet = quiet();
    let result = call(f);
    wipe_stack::<SCRUBBED>();
    result
}

/// HACL* takes lengths as `u32`. Nothing here is near that long; on the Pi
/// it cannot be.
#[expect(clippy::expect_used, reason = "see above")]
fn len32(bytes: &[u8]) -> u32 {
    u32::try_from(bytes.len()).expect("under 4 GB")
}

/// The X25519 public key of a secret key: any 32 random bytes. (Clamping is
/// part of the function.)
pub fn x25519_public(secret: &[u8; 32]) -> [u8; 32] {
    let _quiet = quiet();
    let mut public = [0; 32];
    // SAFETY: both point to 32 bytes and do not overlap.
    unsafe { ffi::Hacl_Curve25519_51_secret_to_public(public.as_mut_ptr(), secret.as_ptr()) };
    wipe_stack::<DEEP>();
    public
}

/// The secret shared with the owner of `public`. `None` if it is all zeros,
/// which happens only for a public key chosen to force it; RFC 8731 requires
/// to end the connection then.
///
/// Call it in [`scrubbed`], because returning the secret leaves a copy on the stack.
pub fn x25519(secret: &[u8; 32], public: &[u8; 32]) -> Option<Secret<32>> {
    let _quiet = quiet();
    let mut shared = Secret::zero();
    // SAFETY: all three point to 32 bytes and do not overlap.
    let ok = unsafe {
        ffi::Hacl_Curve25519_51_ecdh(shared.0.as_mut_ptr(), secret.as_ptr(), public.as_ptr())
    };
    wipe_stack::<DEEP>();
    ok.then_some(shared)
}

/// An Ed25519 key that can sign.
pub struct SigningKey {
    /// As HACL* lays it out: the public key, then the hash of the seed (the
    /// secret number and the prefix for nonces). They stay together: signing
    /// with another key's public part would give the secret away.
    expanded: Secret<96>,
}

impl SigningKey {
    /// `seed`: 32 random bytes, the private key as SSH stores it. Call it in [`scrubbed`],
    /// because returning the key leaves a copy on the stack.
    pub fn from_seed(seed: &[u8; 32]) -> SigningKey {
        let _quiet = quiet();
        let mut expanded = Secret::zero();
        // SAFETY: 96 and 32 bytes that do not overlap.
        unsafe { ffi::Hacl_Ed25519_expand_keys(expanded.0.as_mut_ptr(), seed.as_ptr()) };
        wipe_stack::<DEEP>();
        SigningKey { expanded }
    }

    /// The public key.
    #[expect(clippy::expect_used, reason = "the size is fixed")]
    pub fn public(&self) -> &[u8; 32] {
        self.expanded.0.first_chunk().expect("96 bytes")
    }

    /// The Ed25519 signature of the message.
    pub fn sign(&self, message: &[u8]) -> [u8; 64] {
        let _quiet = quiet();
        let mut signature = [0; 64];
        // SAFETY: 64, 96 and `len` bytes that do not overlap.
        unsafe {
            ffi::Hacl_Ed25519_sign_expanded(
                signature.as_mut_ptr(),
                self.expanded.0.as_ptr(),
                len32(message),
                message.as_ptr(),
            );
        };
        wipe_stack::<DEEP>();
        signature
    }
}

/// The y coordinates of the eight points of small order, little endian. For
/// such a public key signatures can be made that fit many messages. HACL*
/// does not refuse them; it does refuse encodings of y that are not reduced,
/// so there are no others.
const SMALL_ORDER: [[u8; 32]; 5] = {
    let zero = [0; 32];
    let mut one = zero;
    one[0] = 1;
    // p - 1
    let mut minus_one = [0xff; 32];
    minus_one[0] = 0xec;
    minus_one[31] = 0x7f;
    let order8 = [
        0x26, 0xe8, 0x95, 0x8f, 0xc2, 0xb2, 0x27, 0xb0, 0x45, 0xc3, 0xf4, 0x89, 0xf2, 0xef, 0x98,
        0xf0, 0xd5, 0xdf, 0xac, 0x05, 0xd3, 0xc6, 0x33, 0x39, 0xb1, 0x38, 0x02, 0x88, 0x6d, 0x53,
        0xfc, 0x05,
    ];
    let order8_negative = [
        0xc7, 0x17, 0x6a, 0x70, 0x3d, 0x4d, 0xd8, 0x4f, 0xba, 0x3c, 0x0b, 0x76, 0x0d, 0x10, 0x67,
        0x0f, 0x2a, 0x20, 0x53, 0xfa, 0x2c, 0x39, 0xcc, 0xc6, 0x4e, 0xc7, 0xfd, 0x77, 0x92, 0xac,
        0x03, 0x7a,
    ];
    [zero, one, minus_one, order8, order8_negative]
};

/// Whether an Ed25519 public key (or the point in any other place) has small
/// order. Public data: this may take a different time for each key.
fn small_order(point: &[u8; 32]) -> bool {
    let mut y = *point;
    // The top bit is the sign of x.
    y[31] &= 0x7f;
    SMALL_ORDER.contains(&y)
}

/// Whether `signature` is `public`'s Ed25519 signature of `message`. All of
/// it is public data.
pub fn ed25519_verify(public: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
    // SAFETY: 32, `len` and 64 bytes, only read.
    !small_order(public)
        && unsafe {
            ffi::Hacl_Ed25519_verify(
                public.as_ptr(),
                len32(message),
                message.as_ptr(),
                signature.as_ptr(),
            )
        }
}

/// Encrypt or decrypt `data` in place with ChaCha20 (RFC 8439), starting at
/// block `counter`. The same key and nonce must never be used twice.
pub fn chacha20(key: &[u8; 32], nonce: &[u8; 12], counter: u32, data: &mut [u8]) {
    let _quiet = quiet();
    let blocks = data.len().div_ceil(64) as u64;
    assert!(
        u64::from(counter) + blocks <= 1 << 32,
        "the block counter would start again"
    );
    let len = len32(data);
    let p = data.as_mut_ptr();
    // SAFETY: `p` is `len` bytes for reading and writing; HACL* allows the
    // output to be the input. The key and nonce are 32 and 12 bytes.
    unsafe {
        ffi::Hacl_Chacha20_chacha20_encrypt(len, p, p, key.as_ptr(), nonce.as_ptr(), counter);
    };
    wipe_stack::<SHALLOW>();
}

/// The Poly1305 tag of `message`. A key must be used for one message only.
pub fn poly1305(key: &[u8; 32], message: &[u8]) -> [u8; 16] {
    let _quiet = quiet();
    let mut tag = [0; 16];
    // SAFETY: 16, `len` and 32 bytes that do not overlap.
    unsafe {
        ffi::Hacl_MAC_Poly1305_mac(
            tag.as_mut_ptr(),
            message.as_ptr(),
            len32(message),
            key.as_ptr(),
        );
    };
    wipe_stack::<SHALLOW>();
    tag
}
