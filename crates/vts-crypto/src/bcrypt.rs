//! `bcrypt_pbkdf`: turns a passphrase into the keys that encrypt an SSH key
//! file, slowly, so that guessing passphrases is slow as well. OpenSSH's
//! format has no other way.
//!
//! This is the only cryptography here that is not HACL*, which has no
//! Blowfish. It is not proven. It is compared with OpenBSD's code
//! (crates/vts-crypto-check), and a mistake cannot go unnoticed: the file
//! would not open in OpenSSH, or OpenSSH's not here.
//!
//! Blowfish reads its tables at places that depend on the passphrase, so the
//! time it takes depends on it a little. That is part of the algorithm.
//! Nothing else runs on this machine that could measure it.
//!
//! Written after `lib/libutil/bcrypt_pbkdf.c` of OpenBSD, whose notice is:
//!
//! Copyright (c) 2013 Ted Unangst <tedu@openbsd.org>
//!
//! Permission to use, copy, modify, and distribute this software for any
//! purpose with or without fee is hereby granted, provided that the above
//! copyright notice and this permission notice appear in all copies.
//!
//! THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
//! WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
//! MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
//! ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
//! WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
//! ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
//! OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.

use core::sync::atomic::{Ordering, compiler_fence};

use crate::blowfish_pi::PI;
use crate::{Secret, Sha512, scrubbed};

/// The longest salt this takes. OpenSSH uses 16 bytes.
pub const MAX_SALT: usize = 16;

/// Bytes of one bcrypt result.
const HASH: usize = 32;
/// Blowfish's key schedule is run this often with the salt and the
/// passphrase in turn, and the text is encrypted this often.
const COST: u32 = 64;
const TEXT: &[u8; HASH] = b"OxychromaticBlowfishSwatDynamite";

/// The state of Blowfish: 18 words that are mixed into the rounds, then four
/// tables of 256 words.
struct Blowfish([u32; 18 + 4 * 256]);

impl Blowfish {
    fn encrypt(&self, [mut left, mut right]: [u32; 2]) -> [u32; 2] {
        let (keys, tables) = self.0.split_at(18);
        #[expect(clippy::expect_used, reason = "the size is fixed")]
        let tables: &[u32; 1024] = tables.first_chunk().expect("four tables");
        let f = |x: u32| {
            let [a, b, c, d] = x.to_be_bytes().map(usize::from);
            (tables[a].wrapping_add(tables[0x100 + b]) ^ tables[0x200 + c])
                .wrapping_add(tables[0x300 + d])
        };
        for pair in keys[..16].as_chunks::<2>().0 {
            left ^= pair[0];
            right ^= f(left) ^ pair[1];
            left ^= f(right);
        }
        [right ^ keys[17], left ^ keys[16]]
    }

    /// The key schedule: mix in `key`, then replace the whole state by what
    /// it encrypts to, with `salt` mixed into what is encrypted.
    fn expand(&mut self, salt: Option<&[u8; 64]>, key: &[u8; 64]) {
        for (i, word) in self.0[..18].iter_mut().enumerate() {
            *word ^= word_of(key, i);
        }
        let mut block = [0; 2];
        for i in (0..self.0.len()).step_by(2) {
            if let Some(salt) = salt {
                block[0] ^= word_of(salt, i);
                block[1] ^= word_of(salt, i + 1);
            }
            block = self.encrypt(block);
            self.0[i..i + 2].copy_from_slice(&block);
        }
    }
}

/// Word `i` of `bytes`, which start again after their end.
fn word_of(bytes: &[u8; 64], i: usize) -> u32 {
    let (words, _) = bytes.as_chunks::<4>();
    u32::from_be_bytes(words[i % words.len()])
}

/// A passphrase being turned into `N` bytes of keys, in small steps, because
/// all of it takes seconds on the Pi.
///
/// It holds secrets and must not be moved while it works: make it where it
/// stays, then call [`start`](Self::start).
pub struct Bcrypt<const N: usize> {
    blowfish: Blowfish,
    /// The hashes of the passphrase and of the salt.
    passphrase: Secret<64>,
    hashed_salt: Secret<64>,
    salt: [u8; MAX_SALT],
    salt_len: usize,
    /// The last result, and all results of this block XORed.
    last: Secret<HASH>,
    sum: Secret<HASH>,
    keys: Secret<N>,
    rounds: u32,
    /// Where it is: block of the output, round, step of the key schedule.
    block: usize,
    round: u32,
    step: u32,
}

/// The salt or the number of rounds is out of range, or the passphrase is
/// empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unsuitable;

impl<const N: usize> Bcrypt<N> {
    /// Results of [`HASH`] bytes that are needed.
    const BLOCKS: usize = {
        assert!(N > 0 && N <= HASH * HASH);
        N.div_ceil(HASH)
    };

    /// Without work to do and without secrets.
    pub const fn idle() -> Self {
        Bcrypt {
            blowfish: Blowfish([0; 18 + 4 * 256]),
            passphrase: Secret::zero(),
            hashed_salt: Secret::zero(),
            salt: [0; MAX_SALT],
            salt_len: 0,
            last: Secret::zero(),
            sum: Secret::zero(),
            keys: Secret::zero(),
            rounds: 0,
            block: Self::BLOCKS,
            round: 0,
            step: 0,
        }
    }

    /// Begin with a passphrase; [`step`](Self::step) does the work.
    pub fn start(&mut self, passphrase: &[u8], salt: &[u8], rounds: u32) -> Result<(), Unsuitable> {
        if passphrase.is_empty() || salt.is_empty() || salt.len() > MAX_SALT || rounds == 0 {
            return Err(Unsuitable);
        }
        self.salt[..salt.len()].copy_from_slice(salt);
        self.salt_len = salt.len();
        self.rounds = rounds;
        (self.block, self.round, self.step) = (0, 0, 0);
        scrubbed(|| {
            let mut hash = Sha512::new();
            hash.update(passphrase);
            *self.passphrase.expose_mut() = hash.digest();
        });
        Ok(())
    }

    /// Do a little of the work, about as much as encrypting 4 KB. Returns
    /// the keys when they are ready.
    pub fn step(&mut self) -> Option<&Secret<N>> {
        if self.block < Self::BLOCKS {
            scrubbed(|| self.work());
        }
        (self.block == Self::BLOCKS && self.rounds != 0).then_some(&self.keys)
    }

    /// How much of the work is done, from 0 to 100.
    pub fn percent(&self) -> u32 {
        let all = Self::BLOCKS as u64 * u64::from(self.rounds);
        let done = self.block as u64 * u64::from(self.rounds) + u64::from(self.round);
        (done * 100).checked_div(all).unwrap_or(0) as u32
    }

    fn work(&mut self) {
        if self.step == 0 {
            let mut hash = Sha512::new();
            if self.round == 0 {
                hash.update(&self.salt[..self.salt_len]);
                hash.update(&(self.block as u32 + 1).to_be_bytes());
            } else {
                hash.update(self.last.expose());
            }
            *self.hashed_salt.expose_mut() = hash.digest();
            self.blowfish.0 = PI;
            self.blowfish
                .expand(Some(self.hashed_salt.expose()), self.passphrase.expose());
        } else if self.step <= 2 * COST {
            let key = if self.step % 2 == 1 {
                &self.hashed_salt
            } else {
                &self.passphrase
            };
            self.blowfish.expand(None, key.expose());
        } else {
            self.finish_round();
            return;
        }
        self.step += 1;
    }

    /// Encrypt the text and add the result to those before it.
    fn finish_round(&mut self) {
        let (text, _) = TEXT.as_chunks::<8>();
        let (last, _) = self.last.expose_mut().as_chunks_mut::<8>();
        for (text, out) in text.iter().zip(last) {
            let (words, _) = text.as_chunks::<4>();
            let mut block = [words[0], words[1]].map(u32::from_be_bytes);
            for _ in 0..COST {
                block = self.blowfish.encrypt(block);
            }
            // Little endian here, unlike everywhere else.
            out[..4].copy_from_slice(&block[0].to_le_bytes());
            out[4..].copy_from_slice(&block[1].to_le_bytes());
        }
        if self.round == 0 {
            self.sum.expose_mut().fill(0);
        }
        for (sum, last) in self.sum.expose_mut().iter_mut().zip(self.last.expose()) {
            *sum ^= last;
        }
        (self.round, self.step) = (self.round + 1, 0);
        if self.round < self.rounds {
            return;
        }
        // The blocks are interleaved: each gives every n-th byte, so that no
        // part of the keys can be had with less work.
        let ours = self.keys.expose_mut()[self.block..].iter_mut();
        for (key, sum) in ours.step_by(Self::BLOCKS).zip(self.sum.expose()) {
            *key = *sum;
        }
        (self.block, self.round) = (self.block + 1, 0);
        if self.block == Self::BLOCKS {
            self.forget();
        }
    }

    /// Wipe everything but the keys.
    fn forget(&mut self) {
        for word in &mut self.blowfish.0 {
            // SAFETY: a valid, exclusive reference.
            unsafe { core::ptr::write_volatile(word, 0) };
        }
        compiler_fence(Ordering::SeqCst);
        for secret in [&mut self.passphrase, &mut self.hashed_salt] {
            crate::wipe(secret.expose_mut());
        }
        for secret in [&mut self.last, &mut self.sum] {
            crate::wipe(secret.expose_mut());
        }
    }

    /// Stop, and wipe the keys as well.
    pub fn clear(&mut self) {
        self.forget();
        crate::wipe(self.keys.expose_mut());
        self.rounds = 0;
        self.block = Self::BLOCKS;
    }
}

impl<const N: usize> Drop for Bcrypt<N> {
    fn drop(&mut self) {
        // The rest are `Secret`s.
        self.forget();
    }
}
