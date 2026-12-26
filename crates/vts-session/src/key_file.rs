//! The user's SSH key in a file, in OpenSSH's own format (its PROTOCOL.key),
//! so that `ssh` and `ssh-keygen` can read it as well.
//!
//! Of what the format allows this takes one Ed25519 key, either without a
//! passphrase or encrypted with `chacha20-poly1305@openssh.com`, which is the
//! cipher the terminal has. `ssh-keygen` uses AES unless it is told
//! otherwise; `ssh-keygen -p -Z chacha20-poly1305@openssh.com -f FILE`
//! changes a file.
//!
//! The file comes from a card that anybody may have written to: nothing in it
//! is trusted before it was checked.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use vts_crypto::bcrypt::MAX_SALT;
use vts_crypto::ssh::{TAG, open_file, seal_file};
use vts_crypto::{Secret, SigningKey, equal, scrubbed, wipe};
use vts_files::Contents;

/// In the root of the SD card.
pub const FILE: &str = "id_ed25519";
/// The public key, for copying it to a host with a computer.
pub const PUBLIC_FILE: &str = "id_ed25519.pub";

/// How often bcrypt runs for a new file: as `ssh-keygen` does it.
pub const ROUNDS: u32 = 32;
/// More would take minutes. Nobody needs that many, and a damaged file could
/// ask for days.
const MAX_ROUNDS: u32 = 1024;

const BEGIN: &str = "-----BEGIN OPENSSH PRIVATE KEY-----";
const END: &str = "-----END OPENSSH PRIVATE KEY-----";
/// Characters in a line, as OpenSSH writes them.
const LINE: usize = 70;
const MAGIC: &[u8] = b"openssh-key-v1\0";
const CIPHER: &[u8] = b"chacha20-poly1305@openssh.com";
const KDF: &[u8] = b"bcrypt";
const NONE: &[u8] = b"none";
const TYPE: &[u8] = b"ssh-ed25519";
/// The secret part is filled up to a multiple of this.
const BLOCK: usize = 8;

/// Why a file cannot be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// Damaged, or something else.
    NotAKey,
    /// Not Ed25519, or more than one key.
    OtherType,
    /// Encrypted in a way the terminal does not know.
    OtherCipher,
    /// The key does not open with this passphrase.
    WrongPassphrase,
}

/// Bytes with secrets. Never grows, so no copies stay behind.
struct Bytes(Vec<u8>);

impl Bytes {
    fn with_room(len: usize) -> Self {
        Bytes(Vec::with_capacity(len))
    }

    fn put(&mut self, bytes: &[u8]) {
        assert!(self.0.len() + bytes.len() <= self.0.capacity(), "no room");
        self.0.extend_from_slice(bytes);
    }

    /// Bytes with their length in front.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "our own keys and the names of their kind"
    )]
    fn put_string(&mut self, bytes: &[u8]) {
        self.put(&(bytes.len() as u32).to_be_bytes());
        self.put(bytes);
    }
}

impl Drop for Bytes {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// Takes a file apart from its start.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], Problem> {
        let (bytes, rest) = self.0.split_at_checked(len).ok_or(Problem::NotAKey)?;
        self.0 = rest;
        Ok(bytes)
    }

    fn number(&mut self) -> Result<u32, Problem> {
        let (bytes, rest) = self.0.split_first_chunk().ok_or(Problem::NotAKey)?;
        self.0 = rest;
        Ok(u32::from_be_bytes(*bytes))
    }

    fn string(&mut self) -> Result<&'a [u8], Problem> {
        let len = self.number()?;
        self.take(len as usize)
    }

    fn array<const N: usize>(&mut self) -> Result<&'a [u8; N], Problem> {
        self.string()?.try_into().map_err(|_| Problem::NotAKey)
    }

    fn end(&self) -> Result<(), Problem> {
        self.0.is_empty().then_some(()).ok_or(Problem::NotAKey)
    }
}

/// A key file that has been read.
pub enum KeyFile {
    /// It had no passphrase.
    Open(Arc<SigningKey>),
    /// It needs its passphrase first.
    Locked(Locked),
}

/// A key that needs its passphrase. Nothing in here is secret.
pub struct Locked {
    public: [u8; 32],
    salt: [u8; MAX_SALT],
    salt_len: usize,
    rounds: u32,
    sealed: Vec<u8>,
    tag: [u8; TAG],
}

impl Locked {
    /// The public key, which is not encrypted.
    pub fn public(&self) -> &[u8; 32] {
        &self.public
    }

    /// What to give to `Bcrypt::start` together with the passphrase.
    pub fn salt_and_rounds(&self) -> (&[u8], u32) {
        (self.salt.get(..self.salt_len).unwrap_or(&[]), self.rounds)
    }

    /// `keys`: what bcrypt has made of the passphrase.
    pub fn open(&self, keys: &Secret<64>) -> Result<Arc<SigningKey>, Problem> {
        scrubbed(|| {
            let mut plain = Bytes::with_room(self.sealed.len());
            plain.put(&self.sealed);
            open_file(keys, &mut plain.0, &self.tag).map_err(|_| Problem::WrongPassphrase)?;
            secret_part(&plain.0, &self.public)
        })
    }
}

/// Read a key file.
pub fn read(file: &[u8]) -> Result<KeyFile, Problem> {
    scrubbed(|| {
        let bytes = decode(file)?;
        let mut r = Reader(&bytes.0);
        if r.take(MAGIC.len())? != MAGIC {
            return Err(Problem::NotAKey);
        }
        let (cipher, kdf, options) = (r.string()?, r.string()?, r.string()?);
        if r.number()? != 1 {
            return Err(Problem::OtherType);
        }
        let public = public_part(r.string()?)?;
        let secret = r.string()?;
        if cipher == NONE && kdf == NONE {
            r.end()?;
            return secret_part(secret, public).map(KeyFile::Open);
        }
        if cipher != CIPHER || kdf != KDF {
            return Err(Problem::OtherCipher);
        }
        let tag = r.take(TAG)?.try_into().map_err(|_| Problem::NotAKey)?;
        r.end()?;
        let mut options = Reader(options);
        let (from, rounds) = (options.string()?, options.number()?);
        options.end()?;
        if from.is_empty() || !(1..=MAX_ROUNDS).contains(&rounds) {
            return Err(Problem::OtherCipher);
        }
        let mut salt = [0; MAX_SALT];
        let place = salt.get_mut(..from.len()).ok_or(Problem::OtherCipher)?;
        place.copy_from_slice(from);
        Ok(KeyFile::Locked(Locked {
            public: *public,
            salt,
            salt_len: from.len(),
            rounds,
            sealed: secret.into(),
            tag,
        }))
    })
}

/// The bytes between the two marks.
fn decode(file: &[u8]) -> Result<Bytes, Problem> {
    let file = file.trim_ascii();
    let text = file
        .strip_prefix(BEGIN.as_bytes())
        .and_then(|f| f.strip_suffix(END.as_bytes()))
        .ok_or(Problem::NotAKey)?;
    let mut joined = Bytes::with_room(text.len());
    joined
        .0
        .extend(text.iter().filter(|b| !matches!(b, b'\n' | b'\r')));
    let mut bytes = Bytes(alloc::vec![0; joined.0.len() / 4 * 3 + 3]);
    let len = STANDARD
        .decode_slice(&joined.0, &mut bytes.0)
        .map_err(|_| Problem::NotAKey)?;
    // What is cut off was never written to.
    bytes.0.truncate(len);
    Ok(bytes)
}

fn public_part(blob: &[u8]) -> Result<&[u8; 32], Problem> {
    let mut r = Reader(blob);
    if r.string()? != TYPE {
        return Err(Problem::OtherType);
    }
    let key = r.array()?;
    r.end()?;
    Ok(key)
}

/// The decrypted part: twice the same random number, the key, a comment and
/// the bytes 1, 2, 3...
fn secret_part(bytes: &[u8], public: &[u8; 32]) -> Result<Arc<SigningKey>, Problem> {
    let mut r = Reader(bytes);
    if !bytes.len().is_multiple_of(BLOCK) || r.number()? != r.number()? {
        return Err(Problem::NotAKey);
    }
    if r.string()? != TYPE {
        return Err(Problem::OtherType);
    }
    let (public_again, secret) = (r.array::<32>()?, r.array::<64>()?);
    let _comment = r.string()?;
    if r.0.len() >= BLOCK || r.0.iter().zip(1..).any(|(b, n)| *b != n) {
        return Err(Problem::NotAKey);
    }
    #[expect(clippy::expect_used, reason = "the size is fixed")]
    let (seed, public_in_secret) = secret.split_first_chunk().expect("64 bytes");
    let key = Arc::new(SigningKey::from_seed(seed));
    // Two signatures of the same text, one with the right public key and one with another,
    // would give the secret away: both have the same secret number in them, so it can be
    // computed. So a wrong public key never signs.
    if public_again != public || !equal(public_in_secret, public) || !equal(key.public(), public) {
        return Err(Problem::NotAKey);
    }
    Ok(key)
}

/// How a new file is encrypted.
pub struct Lock<'a> {
    /// What bcrypt has made of the passphrase, with this salt and [`ROUNDS`].
    pub keys: &'a Secret<64>,
    /// Random bytes, new for each file.
    pub salt: &'a [u8; MAX_SALT],
}

/// Make a key file. `seed` is the key: 32 random bytes. `check` is a random
/// number. Without a `lock` anyone who has the card has the key.
pub fn write(seed: &[u8; 32], comment: &str, check: u32, lock: Option<Lock<'_>>) -> Contents {
    scrubbed(|| {
        let public = *SigningKey::from_seed(seed).public();
        let blob = public_blob(&public);

        let mut secret = Bytes::with_room(256 + comment.len());
        secret.put(&check.to_be_bytes());
        secret.put(&check.to_be_bytes());
        secret.put_string(TYPE);
        secret.put_string(&public);
        secret.put(&64u32.to_be_bytes());
        secret.put(seed);
        secret.put(&public);
        secret.put_string(comment.as_bytes());
        for n in 1.. {
            if secret.0.len().is_multiple_of(BLOCK) {
                break;
            }
            secret.put(&[n]);
        }

        let mut file = Bytes::with_room(512 + comment.len());
        file.put(MAGIC);
        match &lock {
            Some(lock) => {
                file.put_string(CIPHER);
                file.put_string(KDF);
                let mut options = Bytes::with_room(4 + MAX_SALT + 4);
                options.put_string(lock.salt);
                options.put(&ROUNDS.to_be_bytes());
                file.put_string(&options.0);
            }
            None => {
                file.put_string(NONE);
                file.put_string(NONE);
                file.put_string(b"");
            }
        }
        file.put(&1u32.to_be_bytes());
        file.put_string(&blob);
        let tag = lock.map(|lock| seal_file(lock.keys, &mut secret.0));
        file.put_string(&secret.0);
        if let Some(tag) = tag {
            file.put(&tag);
        }

        let mut code = Bytes(alloc::vec![0; file.0.len().div_ceil(3) * 4]);
        #[expect(clippy::expect_used, reason = "the buffer was made for it")]
        let len = STANDARD
            .encode_slice(&file.0, &mut code.0)
            .expect("there is room");
        let mut text = Bytes::with_room(BEGIN.len() + END.len() + 3 + len + len / LINE + 1);
        text.put(BEGIN.as_bytes());
        text.put(b"\n");
        for line in code.0.get(..len).unwrap_or(&code.0).chunks(LINE) {
            text.put(line);
            text.put(b"\n");
        }
        text.put(END.as_bytes());
        text.put(b"\n");
        Contents::copy(&text.0)
    })
}

fn public_blob(public: &[u8; 32]) -> Vec<u8> {
    let mut blob = Bytes::with_room(4 + TYPE.len() + 4 + 32);
    blob.put_string(TYPE);
    blob.put_string(public);
    blob.0.clone()
}

/// The public key as one line, for `authorized_keys` on the host.
pub fn public_line(public: &[u8; 32], comment: &str) -> String {
    let code = STANDARD.encode(public_blob(public));
    alloc::format!("ssh-ed25519 {code} {comment}")
}
