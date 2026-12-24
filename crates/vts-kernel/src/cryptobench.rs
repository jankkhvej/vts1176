//! Check and timings of the cryptography (`vts.run=crypto-bench`).
//!
//! First the self-test of vts-crypto: a value that depends on every
//! function, computed here by the ARM code and on the Mac by HACL* and by
//! OpenBSD's code. Then how long each function takes, how much stack it
//! uses, and whether it leaves anything on the stack. A call cannot be
//! interrupted by the main loop, so the times decide how the SSH handshake
//! has to be run (docs/brief.md, SSH and crypto).
//!
//! Test code: the keys are constants. The results go to the serial log and
//! the boot log on the screen; the ACT LED blinks when it is done.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt::Write;
use core::hint::black_box;
use core::ptr::{addr_of, read_volatile, write_volatile};

use vts_board::resetnote::{Phase, Reason};
use vts_crypto::bcrypt::Bcrypt;
use vts_crypto::random::Random;
use vts_crypto::selftest::{self, Hacl};
use vts_crypto::ssh::PacketCipher;
use vts_crypto::{self as crypto, Secret, SigningKey};

use crate::{console, led, note, timer, watchdog};

const WATCHDOG_MS: u32 = 10_000;
/// Data for the ciphers and hashes: the size of a full SSH packet's payload.
const BULK: usize = 32 * 1024;

/// 16-byte pieces of secrets that are looked for on the stack.
type Piece = [u32; 4];

/// Stack looked at below the measuring function, out of 64 KB.
const PAINTED: usize = 32 * 1024;
/// Left out next to the measuring function's own frame.
const NEAR: usize = 64;
const PATTERN: u32 = 0x5ac3_96e1;

/// What a call left behind on the stack.
struct Stack {
    /// How deep it went, in bytes.
    used: usize,
    /// Words deeper than 512 bytes that are not zero. The wrappers in
    /// vts-crypto wipe what the C code used. What is in their own small frames,
    /// [`secrets`] looks for.
    left: usize,
    /// How many of the pieces are anywhere on it.
    found: usize,
}

/// Run `f` on a stack filled with a pattern and see what changed.
#[inline(never)]
fn stack_of(pieces: &[Piece], f: &mut dyn FnMut()) -> Stack {
    let here = 0u32;
    let top = (addr_of!(here) as usize - NEAR) & !3;
    let word = |depth: usize| (top - depth) as *mut u32;
    for depth in (4..=PAINTED).step_by(4) {
        // SAFETY: the main stack is 64 KB and little of it is in use here; this
        // is below everything live, and interrupts have a stack of their own.
        // The loop calls nothing.
        unsafe { write_volatile(word(depth), PATTERN) };
    }
    f();
    let (mut used, mut left, mut found) = (0, 0, 0);
    // The last four words, the one with the lowest address first.
    let mut near = [0; 4];
    for depth in (4..=PAINTED).step_by(4) {
        // SAFETY: as above.
        let v = unsafe { read_volatile(word(depth)) };
        near = [v, near[0], near[1], near[2]];
        for piece in pieces {
            let same = (0..4).all(|i| near[i] == piece[i]);
            found += usize::from(same);
        }
        if v != PATTERN {
            used = depth;
            left += usize::from(depth > 512 && v != 0);
        }
    }
    Stack { used, left, found }
}

/// Time `f` (average and longest of `runs`) and look at its stack.
fn measure(name: &str, runs: u32, bytes: usize, mut f: impl FnMut()) {
    let (mut total, mut max) = (0u32, 0u32);
    for _ in 0..runs {
        let start = timer::now();
        f();
        let us = (timer::now() - start) as u32;
        total += us;
        max = max.max(us);
        watchdog::kick();
    }
    let stack = stack_of(&[], &mut f);
    watchdog::kick();
    let avg = total / runs;
    let _ = write!(console::Log, "crypto-bench: {name}: {avg} us, max {max} us");
    if bytes > 0 {
        let kb = (bytes as u64 * 1_000_000 / 1024).checked_div(u64::from(avg));
        let _ = write!(console::Log, ", {} KB/s", kb.unwrap_or(0));
    }
    let _ = write!(
        console::Log,
        ", stack {} bytes, {} words left\r\n",
        stack.used,
        stack.left
    );
}

fn pieces(secret: &[u8]) -> Vec<Piece> {
    let (pieces, _) = secret.as_chunks::<16>();
    let word = |p: &[u8; 16], i| u32::from_le_bytes([p[i], p[i + 1], p[i + 2], p[i + 3]]);
    pieces
        .iter()
        .map(|p| [0, 4, 8, 12].map(|i| word(p, i)))
        .collect()
}

/// How random.rs replaces its key, for the first key.
fn mixed(key: &[u8; 32], source: u8, data: &[u8]) -> [u8; 32] {
    let mut hash = crypto::Sha512::new();
    hash.update(b"VTS1176 random 1");
    hash.update(key);
    hash.update(&[source]);
    hash.update(&(data.len() as u64).to_le_bytes());
    hash.update(data);
    let mut first = [0; 32];
    first.copy_from_slice(&hash.digest()[..32]);
    first
}

/// Whether secrets that we know here stay on the stack after a call.
fn secrets() {
    let look = |name: &str, secret: &[u8], f: &mut dyn FnMut()| {
        let found = stack_of(&pieces(secret), f).found;
        watchdog::kick();
        let _ = write!(
            console::Log,
            "crypto-bench: {name}: {found} pieces of the secret on the stack\r\n"
        );
    };

    let known: [u8; 32] = core::array::from_fn(|i| i as u8 * 7 + 1);
    // To see that they would be found.
    look("a careless function", &known, &mut || {
        let mut copy = [0; 512];
        copy[100..132].copy_from_slice(&known);
        black_box(&mut copy);
    });

    let block: Vec<u32> = numbers().take(256).collect();
    let bytes: Vec<u8> = block.iter().flat_map(|w| w.to_le_bytes()).collect();
    let hardware = mixed(&[0; 32], 1, &bytes);
    let key = mixed(&hardware, 2, &crypto::Sha512::new().digest());
    let mut random = Box::new(Random::new());
    let mut words = block.iter().copied();
    look("random block", &[hardware, key].concat(), &mut || {
        while random.poll(0, || words.next()).is_none() {}
    });
    // The first output shows that this is the generator's key.
    let (mut right, mut out) = ([0; 32], [0; 32]);
    crypto::chacha20(&key, &[0; 12], 1, &mut right);
    look("random output", &key, &mut || {
        assert!(random.fill(&mut out).is_ok());
    });
    assert!(out == right);

    let public = crypto::x25519_public(&[0x17; 32]);
    let shared = Box::new(crypto::x25519(&known, &public));
    #[expect(clippy::expect_used, reason = "a fixed key that is good")]
    let shared = shared.as_ref().as_ref().expect("a good key").expose();
    look("shared secret", shared, &mut || {
        crypto::scrubbed(|| black_box(crypto::x25519(&known, &public)).is_some());
    });
    let mut expanded = crypto::sha512(&known);
    expanded[0] &= 248;
    expanded[31] = expanded[31] & 127 | 64;
    look("signing key", &expanded, &mut || {
        crypto::scrubbed(|| *black_box(SigningKey::from_seed(&known)).public());
    });
}

/// Stand-in for the hardware: Numerical Recipes' generator, bits mixed a little.
fn numbers() -> impl Iterator<Item = u32> {
    let mut word = 1u32;
    core::iter::repeat_with(move || {
        word = word.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        word ^ word >> 16
    })
}

/// The first example of OpenBSD's own test of bcrypt_pbkdf. A key file needs
/// 16 times as much: two blocks of 32 rounds instead of one of 4.
fn passphrase() {
    const EXPECTED: [u8; 32] = [
        0x5b, 0xbf, 0x0c, 0xc2, 0x93, 0x58, 0x7f, 0x1c, 0x36, 0x35, 0x55, 0x5c, 0x27, 0x79, 0x65,
        0x98, 0xd4, 0x7e, 0x57, 0x90, 0x71, 0xbf, 0x42, 0x7e, 0x9d, 0x8f, 0xbe, 0x84, 0x2a, 0xba,
        0x34, 0xd9,
    ];
    let mut work = Box::new(Bcrypt::<32>::idle());
    assert!(work.start(b"password", b"salt", 4).is_ok());
    let start = timer::now();
    let right = loop {
        if let Some(keys) = work.step() {
            break keys.expose() == &EXPECTED;
        }
        watchdog::kick();
    };
    let ms = (timer::now() - start) / 1000;
    let verdict = if right { "ok" } else { "WRONG RESULT" };
    let _ = write!(
        console::Log,
        "crypto-bench: bcrypt_pbkdf {verdict}, 4 rounds in {ms} ms\r\n"
    );
    assert!(work.start(b"password", b"salt", 4).is_ok());
    // One round, so that every kind of step is among them.
    measure("bcrypt_pbkdf step", 130, 0, || {
        black_box(work.step().is_some());
    });
}

pub(crate) fn run() -> ! {
    note::set(Reason::Running(Phase::DisplayTest));
    watchdog::set_timeout(WATCHDOG_MS);

    let start = timer::now();
    let value = selftest::chain::<Hacl>(selftest::ROUNDS, watchdog::kick);
    let ms = (timer::now() - start) / 1000;
    let verdict = if value == selftest::EXPECTED {
        "ok"
    } else {
        "WRONG RESULT"
    };
    let _ = write!(
        console::Log,
        "crypto-bench: self-test {verdict}, {} rounds in {ms} ms\r\n",
        selftest::ROUNDS
    );

    let a = [0x42; 32];
    let b = crypto::x25519_public(&[0x17; 32]);
    let key = SigningKey::from_seed(&a);
    // What the client signs at login is a few hundred bytes.
    let message = [0x33; 300];
    let signature = key.sign(&message);
    measure("X25519 public key", 5, 0, || {
        black_box(crypto::x25519_public(black_box(&a)));
    });
    measure("X25519 shared secret", 5, 0, || {
        black_box(crypto::x25519(black_box(&a), &b).is_some());
    });
    measure("Ed25519 key from seed", 5, 0, || {
        black_box(SigningKey::from_seed(black_box(&a)).public());
    });
    measure("Ed25519 sign", 5, 0, || {
        black_box(key.sign(black_box(&message)));
    });
    measure("Ed25519 verify", 5, 0, || {
        assert!(crypto::ed25519_verify(
            key.public(),
            black_box(&message),
            &signature
        ));
    });

    let mut data = vec![0u8; BULK];
    measure("SHA-256 32 KB", 4, BULK, || {
        black_box(crypto::sha256(black_box(&data)));
    });
    measure("SHA-512 32 KB", 4, BULK, || {
        black_box(crypto::sha512(black_box(&data)));
    });
    measure("Poly1305 32 KB", 4, BULK, || {
        black_box(crypto::poly1305(&a, black_box(&data)));
    });
    measure("ChaCha20 32 KB", 4, BULK, || {
        crypto::chacha20(&a, &[0; 12], 0, black_box(&mut data));
    });
    let cipher = PacketCipher::new(&Secret::take(&mut [0x24; 64]));
    for (name, len) in [
        ("packet of 32 bytes", 32),
        ("packet of 1 KB", 1024),
        ("packet of 32 KB", BULK),
    ] {
        let packet = &mut data[..len];
        measure(name, 8, len, || {
            black_box(cipher.seal(7, black_box(&mut *packet)));
        });
    }

    // A block from the hardware (stand-in: a simple sequence), checked and
    // mixed in, and a key. Polled in 8 calls; the last does the work.
    let mut random = Random::new();
    let mut words = numbers();
    measure("random: new block and a key", 8, 0, || {
        random.refresh();
        while random.poll(0, || words.next()).is_none() {}
        let mut key = Secret::<32>::zero();
        assert!(random.fill(key.expose_mut()).is_ok());
        black_box(key.expose());
    });

    passphrase();
    secrets();

    let _ = write!(console::Log, "crypto-bench: done\r\n");
    led::init();
    loop {
        watchdog::kick();
        led::toggle();
        timer::delay_ms(500);
    }
}
