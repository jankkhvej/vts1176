//! HACL*, and our own bcrypt_pbkdf, against OpenBSD and LibreSSL on many inputs: a fixed set, and
//! random ones that are new in each run. A failure prints the seed;
//! `VTS_SEED=<number>` runs it again.

#![expect(clippy::unwrap_used, reason = "a test may stop at any mistake")]
#![expect(clippy::print_stdout, reason = "numbers for whoever runs it")]

use std::hash::{BuildHasher, RandomState};

use vts_crypto::bcrypt::Bcrypt;
use vts_crypto::selftest::{EXPECTED, EXPECTED_QUICK, Hacl, ROUNDS, Suite, chain};
use vts_crypto::{Sha256, Sha512, x25519};
use vts_crypto_check::Bsd;

/// Random test inputs (xorshift64*); not for anything else.
struct Inputs(u64);

impl Inputs {
    fn new() -> Inputs {
        let seed = match std::env::var("VTS_SEED") {
            Ok(s) => s.parse().expect("VTS_SEED is a number"),
            Err(_) => RandomState::new().hash_one(0) | 1,
        };
        println!("VTS_SEED={seed}");
        Inputs(seed)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn fill(&mut self, bytes: &mut [u8]) {
        for b in bytes {
            *b = (self.next() >> 56) as u8;
        }
    }

    fn array<const N: usize>(&mut self) -> [u8; N] {
        let mut a = [0; N];
        self.fill(&mut a);
        // One in four gets long runs of ones or zeros, where carries and
        // reductions have their rare cases.
        if self.next() >> 62 == 0 {
            let value = if self.next() >> 63 == 0 { 0 } else { 0xff };
            let from = self.next() as usize % N;
            let len = self.next() as usize % (N - from + 1);
            a[from..from + len].fill(value);
        }
        a
    }

    fn message(&mut self, max: usize) -> Vec<u8> {
        let mut m = vec![0; self.next() as usize % (max + 1)];
        self.fill(&mut m);
        m
    }
}

/// Little-endian p + n (n may be negative) for field edge cases.
fn near_p(n: i32) -> [u8; 32] {
    let mut v = [0xff; 32];
    v[31] = 0x7f;
    let low = 0xed + n;
    v[0] = u8::try_from(low).expect("near p");
    v
}

#[test]
fn self_test_value_is_the_same_everywhere() {
    let hacl = chain::<Hacl>(ROUNDS, || ());
    assert_eq!(hacl, chain::<Bsd>(ROUNDS, || ()));
    assert_eq!(hacl, EXPECTED, "is: {hacl:#04x?}");
    let quick = chain::<Bsd>(1, || ());
    assert_eq!(quick, EXPECTED_QUICK, "is: {quick:#04x?}");
    assert!(vts_crypto::selftest::quick());
    // Longer, once.
    assert_eq!(chain::<Hacl>(300, || ()), chain::<Bsd>(300, || ()));
}

#[test]
fn x25519_same() {
    let mut r = Inputs::new();
    let mut points: Vec<[u8; 32]> = (-20..=18).map(near_p).collect();
    points.extend([[0; 32], [0xff; 32]]);
    for n in 0..=20 {
        let mut p = [0; 32];
        p[0] = n;
        points.push(p);
    }
    for point in points {
        for secret in [[0; 32], [0xff; 32], r.array()] {
            assert_eq!(Hacl::x25519(&secret, &point), Bsd::x25519(&secret, &point));
        }
    }
    for _ in 0..1000 {
        let (secret, point) = (r.array(), r.array());
        assert_eq!(Hacl::x25519(&secret, &point), Bsd::x25519(&secret, &point));
        assert_eq!(Hacl::x25519_public(&secret), Bsd::x25519_public(&secret));
    }
}

#[test]
fn x25519_both_sides_agree() {
    let mut r = Inputs::new();
    for _ in 0..100 {
        let (a, b) = (r.array(), r.array());
        let ab = x25519(&a, &Hacl::x25519_public(&b)).expect("not zero");
        let ba = x25519(&b, &Bsd::x25519_public(&a)).expect("not zero");
        assert_eq!(ab.expose(), ba.expose());
    }
}

#[test]
fn ed25519_same() {
    let mut r = Inputs::new();
    for _ in 0..1000 {
        let seed = r.array();
        let message = r.message(400);
        let (public, signature) = Hacl::sign(&seed, &message);
        assert_eq!((public, signature), Bsd::sign(&seed, &message));
        assert!(Hacl::verify(&public, &message, &signature));
        assert!(Bsd::verify(&public, &message, &signature));

        // One bit changed somewhere: both refuse.
        let bit = r.next() as usize;
        let (mut p, mut m, mut s) = (public, message.clone(), signature);
        match bit % 3 {
            0 => p[bit / 24 % 32] ^= 1 << (bit / 3 % 8),
            1 if !m.is_empty() => {
                let at = bit / 24 % m.len();
                m[at] ^= 1 << (bit / 3 % 8);
            }
            _ => s[bit / 24 % 64] ^= 1 << (bit / 3 % 8),
        }
        assert!(!Hacl::verify(&p, &m, &s));
        assert!(!Bsd::verify(&p, &m, &s));
    }
}

#[test]
fn ed25519_same_for_any_key_and_signature() {
    // Mostly not points or not in range; both must say the same.
    let mut r = Inputs::new();
    for _ in 0..3000 {
        let (public, signature) = (r.array(), r.array());
        assert_eq!(
            Hacl::verify(&public, b"", &signature),
            Bsd::verify(&public, b"", &signature)
        );
    }
}

#[test]
fn chacha20_same() {
    let mut r = Inputs::new();
    let sizes = (0..=300).chain([1024, 4096, 35_000]);
    for len in sizes {
        let (key, nonce) = (r.array(), r.array());
        let counter = r.next() as u32 & 0x7fff_ffff;
        let mut a = vec![0; len];
        r.fill(&mut a);
        let (before, mut b) = (a.clone(), a.clone());
        Hacl::chacha20(&key, &nonce, counter, &mut a);
        Bsd::chacha20(&key, &nonce, counter, &mut b);
        assert_eq!(a, b);
        Hacl::chacha20(&key, &nonce, counter, &mut a);
        assert_eq!(a, before);
    }
}

#[test]
fn poly1305_same() {
    let mut r = Inputs::new();
    for len in (0..=300).chain([1024, 4096, 35_000]) {
        for _ in 0..10 {
            let key = r.array();
            let mut message = vec![0; len];
            r.fill(&mut message);
            assert_eq!(
                Hacl::poly1305(&key, &message),
                Bsd::poly1305(&key, &message)
            );
        }
    }
    // Results at and just past the modulus 2^130 - 5: blocks of ones and
    // small numbers with small multipliers.
    for r0 in 0..=5 {
        for pad in [0, 1, 0xff] {
            let mut key = [pad; 32];
            key[..16].fill(0);
            key[0] = r0;
            for blocks in 1..=5 {
                for last in 0..=255 {
                    let mut message = vec![0xff; blocks * 16];
                    message[(blocks - 1) * 16] = last;
                    assert_eq!(
                        Hacl::poly1305(&key, &message),
                        Bsd::poly1305(&key, &message)
                    );
                }
            }
        }
    }
}

#[test]
fn hashes_same() {
    let mut r = Inputs::new();
    for len in (0..=600).chain([4095, 4096, 100_000]) {
        let mut data = vec![0; len];
        r.fill(&mut data);
        let (h256, h512) = (Bsd::sha256(&data), Bsd::sha512(&data));
        assert_eq!(Hacl::sha256(&data), h256);
        assert_eq!(Hacl::sha512(&data), h512);

        // In pieces of random sizes, with a look at the hash on the way.
        let (mut a, mut b) = (Sha256::new(), Sha512::new());
        let mut done = 0;
        while done < len {
            let n = (r.next() as usize % 300).min(len - done);
            a.update(&data[done..done + n]);
            b.update(&data[done..done + n]);
            done += n;
            assert_eq!(a.digest(), Bsd::sha256(&data[..done]));
            assert_eq!(b.digest(), Bsd::sha512(&data[..done]));
        }
        assert_eq!((a.digest(), b.digest()), (h256, h512));
    }
}

fn bcrypt_same<const N: usize>(r: &mut Inputs) {
    for _ in 0..25 {
        let mut passphrase = r.message(200);
        passphrase.push(r.next() as u8);
        let salt = r.message(15);
        let salt = [&salt[..], &[r.next() as u8]].concat();
        let rounds = 1 + r.next() as u32 % 4;
        let mut ours = Box::new(Bcrypt::<N>::idle());
        ours.start(&passphrase, &salt, rounds).unwrap();
        while ours.step().is_none() {}
        assert_eq!(
            ours.step().unwrap().expose(),
            &vts_crypto_check::bcrypt::<N>(&passphrase, &salt, rounds)
        );
    }
}

#[test]
fn bcrypt_pbkdf_same() {
    let mut r = Inputs::new();
    // One, two and more blocks, full and not.
    bcrypt_same::<1>(&mut r);
    bcrypt_same::<32>(&mut r);
    bcrypt_same::<33>(&mut r);
    bcrypt_same::<48>(&mut r);
    bcrypt_same::<64>(&mut r);
    bcrypt_same::<100>(&mut r);
}
