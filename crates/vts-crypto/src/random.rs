//! Random numbers for keys.
//!
//! Nobody outside Broadcom can check the Pi's hardware generator, so its
//! numbers are never used as they are, and it is not the only source:
//! [`Random`] mixes them with the times of key presses and with a secret file
//! on the SD card. As long as one source is
//! unknown to an attacker, so is the result.
//!
//! The key is replaced by SHA-512 of itself and the new input (`mix`).
//! Output is ChaCha20 under that key, whose first bytes become the next key
//! ("fast key erasure"), so what was given out cannot be computed from the
//! state left behind.
//!
//! Each block from the hardware is checked first. That finds a dead, stuck
//! or repeating generator, never a malicious one: numbers computed from a
//! key that its maker knows pass every test. After a failed check there are
//! no more numbers until the next boot, and nothing takes their place.

use crate::{Secret, Sha512, chacha20, quiet, scrubbed, wipe};

/// Bytes taken from the hardware at a time, all checked and all used.
const BLOCK: usize = 1024;
/// Words taken per call of [`Random::poll`] at most.
const WORDS_PER_POLL: usize = 32;
/// The hardware is dead if it gives nothing for this long.
const SILENCE_US: u64 = 2_000_000;
/// Pairs of equal words in a block. Two or more happen by chance about once
/// in 3 * 10^10 blocks.
const MAX_PAIRS: u32 = 1;
/// Bytes of a block that must not come again in the next one: by chance that never happens.
const REPEAT: usize = 16;
/// Each of the 32 bits should be set in about 128 of the 256 words of a
/// block. A distance of 64 is 8 standard deviations.
const MAX_BIAS: u32 = 64;

/// What is wrong with the hardware generator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// No numbers for two seconds.
    Silent,
    /// The same words come again.
    Repeats,
    /// A bit that is always, or far too often, the same.
    Stuck,
    /// Not the hardware: our cryptography gives wrong results.
    Cryptography,
}

/// There are no random numbers now: not yet, or not any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotReady;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Waiting for a full block since the time of the last word (`None`: the
    /// first call has not come yet).
    Collecting(Option<u64>),
    Ready,
    Failed(Fault),
}

/// Where input comes from. Part of what is hashed, so that the same bytes
/// from two sources differ.
#[derive(Clone, Copy)]
enum Source {
    Hardware = 1,
    KeyTimes = 2,
    SeedFile = 3,
}

/// The terminal's random numbers, mixed from all sources there are.
pub struct Random {
    key: Secret<32>,
    /// All times of key presses so far.
    times: Sha512,
    block: Secret<BLOCK>,
    filled: usize,
    /// The start of the last block, to find hardware that starts over. All zeros, which no
    /// good block has, before the first.
    last: Secret<REPEAT>,
    state: State,
}

impl Default for Random {
    fn default() -> Self {
        Self::new()
    }
}

impl Random {
    /// Without any numbers yet: call [`poll`](Self::poll) until it says how
    /// the check of the hardware went.
    pub fn new() -> Self {
        Random {
            key: Secret::zero(),
            times: Sha512::new(),
            block: Secret::zero(),
            filled: 0,
            last: Secret::zero(),
            state: State::Collecting(None),
        }
    }

    /// Take the words that `hardware` has ready, a few at a time. Returns
    /// the result when a block is complete, or when the hardware has failed;
    /// `None` while there is nothing new to say. `now` is in microseconds.
    pub fn poll(
        &mut self,
        now: u64,
        mut hardware: impl FnMut() -> Option<u32>,
    ) -> Option<Result<(), Fault>> {
        let State::Collecting(last) = self.state else {
            return None;
        };
        let _quiet = quiet();
        let mut last = last.unwrap_or(now);
        for _ in 0..WORDS_PER_POLL {
            let Some(word) = hardware() else { break };
            last = now;
            let at = self.filled;
            self.block.expose_mut()[at..at + 4].copy_from_slice(&word.to_le_bytes());
            self.filled += 4;
            if self.filled == BLOCK {
                return Some(scrubbed(|| self.finish_block()));
            }
        }
        if now.saturating_sub(last) > SILENCE_US {
            return Some(Err(self.fail(Fault::Silent)));
        }
        self.state = State::Collecting(Some(last));
        None
    }

    fn finish_block(&mut self) -> Result<(), Fault> {
        if let Err(fault) = check(self.block.expose(), self.last.expose()) {
            return Err(self.fail(fault));
        }
        let start = &self.block.expose()[..REPEAT];
        self.last.expose_mut().copy_from_slice(start);
        // The hardware first: a malicious source that knows the others and
        // comes last could steer the result.
        mix(&mut self.key, Source::Hardware, self.block.expose());
        let times = Secret::take(&mut self.times.digest());
        mix(&mut self.key, Source::KeyTimes, times.expose());
        self.clear_block();
        self.state = State::Ready;
        Ok(())
    }

    fn fail(&mut self, fault: Fault) -> Fault {
        self.clear_block();
        wipe(self.key.expose_mut());
        self.state = State::Failed(fault);
        fault
    }

    fn clear_block(&mut self) {
        wipe(self.block.expose_mut());
        self.filled = 0;
    }

    /// Ask for a new block from the hardware, which is mixed in with the key
    /// presses since the last one. For each new connection; there are no
    /// numbers until [`poll`](Self::poll) has it. A failed generator stays
    /// failed.
    pub fn refresh(&mut self) {
        if self.state == State::Ready {
            self.state = State::Collecting(None);
        }
    }

    /// A key was pressed or released at `time`, as exact as the clock is.
    /// Used from the next block on.
    pub fn key_event(&mut self, time: u64) {
        let _quiet = quiet();
        self.times.update(&time.to_le_bytes());
    }

    /// Mix in the secret of the seed file on the SD card.
    pub fn seed_file(&mut self, seed: &[u8; 32]) {
        scrubbed(|| mix(&mut self.key, Source::SeedFile, seed));
    }

    /// The self-test of the cryptography has failed: no numbers until the next boot, so that
    /// nothing is encrypted or signed with it.
    pub fn give_up(&mut self) {
        self.fail(Fault::Cryptography);
    }

    /// Whether there will be no numbers until the next boot.
    pub fn has_failed(&self) -> bool {
        matches!(self.state, State::Failed(_))
    }

    /// Fill `out` with random bytes. On an error `out` is left as it was and
    /// must not be used.
    pub fn fill(&mut self, out: &mut [u8]) -> Result<(), NotReady> {
        if self.state != State::Ready {
            return Err(NotReady);
        }
        draw(&mut self.key, out);
        Ok(())
    }

    /// A generator of its own for one connection. It goes on working while
    /// this one waits for a new block.
    pub fn generator(&mut self) -> Result<Generator, NotReady> {
        let mut generator = Generator {
            key: Secret::zero(),
        };
        self.fill(generator.key.expose_mut())?;
        Ok(generator)
    }
}

/// Random numbers computed from a secret start value. See
/// [`Random::generator`].
pub struct Generator {
    key: Secret<32>,
}

impl Generator {
    /// For tests: the same seed gives the same numbers.
    pub fn from_seed(seed: &[u8; 32]) -> Self {
        let mut key = Secret::zero();
        key.expose_mut().copy_from_slice(seed);
        Generator { key }
    }

    /// Fill `out` with random bytes.
    pub fn fill(&mut self, out: &mut [u8]) {
        draw(&mut self.key, out);
    }
}

/// Fill `out` from the key, and replace the key.
fn draw(key: &mut Secret<32>, out: &mut [u8]) {
    let _quiet = quiet();
    // The key is used only here and only once, so the nonce can stay.
    let nonce = [0; 12];
    let mut next = Secret::<32>::zero();
    chacha20(key.expose(), &nonce, 0, next.expose_mut());
    out.fill(0);
    chacha20(key.expose(), &nonce, 1, out);
    key.expose_mut().copy_from_slice(next.expose());
}

/// key = SHA-512(name, key, source, length, data), the first half.
fn mix(key: &mut Secret<32>, source: Source, data: &[u8]) {
    let _quiet = quiet();
    let mut hash = Sha512::new();
    hash.update(b"VTS1176 random 1");
    hash.update(key.expose());
    hash.update(&[source as u8]);
    hash.update(&(data.len() as u64).to_le_bytes());
    hash.update(data);
    let digest = Secret::take(&mut hash.digest());
    key.expose_mut().copy_from_slice(&digest.expose()[..32]);
}

/// Look for equal words, for bits that do not change, and for the start of the last block.
fn check(block: &[u8; BLOCK], last: &[u8; REPEAT]) -> Result<(), Fault> {
    if block.windows(REPEAT).step_by(4).any(|w| w == last) {
        return Err(Fault::Repeats);
    }
    let (words, _) = block.as_chunks::<4>();
    let mut pairs = 0;
    for (i, a) in words.iter().enumerate() {
        pairs += words[..i].iter().filter(|b| *b == a).count() as u32;
    }
    if pairs > MAX_PAIRS {
        return Err(Fault::Repeats);
    }
    let half = words.len() as u32 / 2;
    for bit in 0..32 {
        let ones: u32 = words
            .iter()
            .map(|w| u32::from_le_bytes(*w) >> bit & 1)
            .sum();
        if ones.abs_diff(half) > MAX_BIAS {
            return Err(Fault::Stuck);
        }
    }
    Ok(())
}
