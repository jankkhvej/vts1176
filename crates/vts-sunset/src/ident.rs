//! The first line in each direction, "SSH-2.0-name" (RFC 4253, 4.2).

use crate::{Error, Result};

pub(crate) const OUR_VERSION: &str = concat!("SSH-2.0-VTS1176_", env!("CARGO_PKG_VERSION"));
const SSH_PREFIX: &[u8] = b"SSH-2.0-";

/// 255 with CR and LF.
const MAX_REMOTE_VERSION_LEN: usize = 253;
/// The server may send other lines first. OpenSSH's client accepts more; this
/// only has to be finite.
const MAX_OTHER_BYTES: usize = 16 * 1024;

/// Finds and keeps the server's version line.
pub(crate) struct RemoteVersion {
    storage: [u8; MAX_REMOTE_VERSION_LEN],
    len: usize,
    state: State,
    /// Bytes of other lines so far.
    other: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    /// At the start of a line that so far looks like a version.
    Start,
    /// In another line, up to its LF.
    Discarding,
    /// After "SSH-2.0-".
    Version,
    /// The CR has come.
    HaveCR,
    Done,
}

impl RemoteVersion {
    pub fn new() -> Self {
        RemoteVersion {
            storage: [0; MAX_REMOTE_VERSION_LEN],
            len: 0,
            state: State::Start,
            other: 0,
        }
    }

    /// The line without CR and LF, once it is there.
    pub fn version(&self) -> Option<&[u8]> {
        let line = self.storage.get(..self.len);
        line.filter(|_| self.state == State::Done)
    }

    /// Returns how many bytes belong to the version and the lines before it.
    #[expect(
        clippy::indexing_slicing,
        reason = "at the start a line is no longer than the prefix"
    )]
    pub fn consume(&mut self, buf: &[u8]) -> Result<usize> {
        for (taken, &b) in buf.iter().enumerate() {
            match self.state {
                State::Start => {
                    self.storage[self.len] = b;
                    self.len += 1;
                    if self.storage[..self.len] != SSH_PREFIX[..self.len] {
                        self.other += self.len;
                        self.len = 0;
                        // This byte can be the end of the line.
                        if b != b'\n' {
                            self.state = State::Discarding;
                        }
                    } else if self.len == SSH_PREFIX.len() {
                        self.state = State::Version;
                    }
                }
                State::Discarding => {
                    self.other += 1;
                    if b == b'\n' {
                        self.state = State::Start;
                    }
                }
                State::Version => match b {
                    b'\r' => self.state = State::HaveCR,
                    b' '..=b'~' => {
                        *self.storage.get_mut(self.len).ok_or(Error::NotSSH)? = b;
                        self.len += 1;
                    }
                    _ => return Err(Error::NotSSH),
                },
                State::HaveCR => match b {
                    b'\n' => self.state = State::Done,
                    _ => return Err(Error::NotSSH),
                },
                State::Done => return Ok(taken),
            }
            if self.other > MAX_OTHER_BYTES {
                return Err(Error::NotSSH);
            }
        }
        Ok(buf.len())
    }
}

#[cfg(test)]
#[expect(clippy::string_slice, reason = "tests may panic")]
mod tests {
    use super::*;
    use alloc::{format, string::String, vec::Vec};

    /// The version and how many bytes were taken, the same for every way to
    /// cut the input into two.
    fn parse(input: &str) -> Result<(String, usize)> {
        let input = input.as_bytes();
        let mut results = (0..=input.len()).map(|split| {
            let mut r = RemoteVersion::new();
            let (a, b) = input.split_at(split);
            let taken = r.consume(a)? + r.consume(b)?;
            let version = r.version().ok_or(Error::NotSSH)?;
            Ok((String::from_utf8(version.to_vec()).unwrap(), taken))
        });
        let first = results.next().unwrap();
        assert!(results.all(|r| r == first));
        first
    }

    #[test]
    fn versions() {
        let ok = |input: &str, version: &str, left: usize| {
            let expect = (String::from(version), input.len() - left);
            assert_eq!(parse(input), Ok(expect), "{input:?}");
        };
        ok("SSH-2.0-@\r\n", "SSH-2.0-@", 0);
        ok("SSH-2.0-a b SSH-2.0-c\r\nzzz", "SSH-2.0-a b SSH-2.0-c", 3);
        ok("bleh \r\nSSH-2.0-@\r\nmore", "SSH-2.0-@", 4);
        ok("\n\r\nSSH-2.0\nSSH-2.0-@\r\n", "SSH-2.0-@", 0);
        let long: String = core::iter::repeat_n('<', 300).collect();
        ok(&format!("{long}\nSSH-2.0-x\r\n"), "SSH-2.0-x", 0);
        let longest = format!("SSH-2.0-{}", &long[..245]);
        ok(&format!("{longest}\r\n"), &longest, 0);
    }

    #[test]
    fn not_versions() {
        let long: String = core::iter::repeat_n('<', 300).collect();
        for input in [
            "SSH-2.0-@\n",
            "SSH-2.0-@\n\r",
            "SSH-2.0-@\rx",
            "SSH-2.0-a\tb\r\n",
            "SSH-2.0-\u{e9}\r\n",
            "SSH-1.5-old\r\n",
            "zzz\rSSH-2.0-@\r\n",
            &format!("SSH-2.0-{long}\r\n"),
        ] {
            assert_eq!(parse(input), Err(Error::NotSSH), "{input:?}");
        }
    }

    #[test]
    fn a_server_that_never_comes_to_the_point() {
        for line in [&b"x"[..], b"x\n", b"\n"] {
            let mut r = RemoteVersion::new();
            let input: Vec<u8> = line.iter().copied().cycle().take(20_000).collect();
            assert_eq!(r.consume(&input), Err(Error::NotSSH));
        }
    }
}
