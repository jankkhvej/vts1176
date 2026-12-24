//! The file with the keys of known hosts, in the format of OpenSSH (sshd(8),
//! "SSH_KNOWN_HOSTS FILE FORMAT"), so that it can be read, made and corrected on a
//! computer.
//!
//! Only `ssh-ed25519` keys count, the only ones that we ask a host for. Lines with
//! hashed names (`|1|...`) need SHA-1, which we do not have: they are passed over,
//! and the user is asked. Lines of certification authorities are passed over, too.

use alloc::{format, string::String, vec::Vec};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sunset::packets::PubKey;
use sunset::sshwire::encode;

/// In the root of the SD card.
pub const FILE: &str = "known_hosts";
const TYPE: &str = "ssh-ed25519";

/// What the file says about a host and its key. Lines are counted from 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    /// No line is about this host.
    Nothing,
    /// The key belongs to the host.
    Known,
    /// The host has another key, on this line.
    Other(usize),
    /// The key must not be used any more, says this line.
    Revoked(usize),
}

/// How a host is named in the file.
pub fn name(host: &str, port: u16) -> String {
    match port {
        22 => host.into(),
        _ => format!("[{host}]:{port}"),
    }
}

/// A line about a host.
struct Line<'a> {
    /// Like `@revoked`.
    marker: Option<&'a [u8]>,
    key: &'a [u8],
}

impl<'a> Line<'a> {
    /// `None` if the line is not about this host, or not one that counts.
    fn of(line: &'a [u8], name: &str) -> Option<Self> {
        let mut fields = line
            .split(|b| b.is_ascii_whitespace())
            .filter(|f| !f.is_empty())
            .peekable();
        let marker = fields.next_if(|f| f.starts_with(b"@"));
        let (names, kind, key) = (fields.next()?, fields.next()?, fields.next()?);
        let counts = !names.starts_with(b"#") && kind == TYPE.as_bytes();
        (counts && matches_list(names, name.as_bytes())).then_some(Line { marker, key })
    }
}

/// Look for the host, by the `name` it has in the file, and its key.
pub fn look_up(file: &[u8], name: &str, key: &[u8; 32]) -> Found {
    let key = encoded(key);
    let mut found = Found::Nothing;
    for (number, line) in (1..).zip(file.split(|b| *b == b'\n')) {
        let Some(line) = Line::of(line, name) else {
            continue;
        };
        let same = line.key == key.as_bytes();
        match line.marker {
            // Whatever other lines say.
            Some(b"@revoked") if same => return Found::Revoked(number),
            Some(_) => {}
            None if same => found = Found::Known,
            None if found == Found::Nothing => found = Found::Other(number),
            None => {}
        }
    }
    found
}

/// Put a line for the host at the end. False if the name means something else in this
/// file; no host has such a name.
pub fn add(file: &mut Vec<u8>, name: &str, key: &[u8; 32]) -> bool {
    let special = |c: char| c.is_whitespace() || c.is_control() || "*?!,|@#".contains(c);
    if name.contains(special) {
        return false;
    }
    if file.last().is_some_and(|b| *b != b'\n') {
        file.push(b'\n');
    }
    file.extend_from_slice(format!("{name} {TYPE} {}\n", encoded(key)).as_bytes());
    true
}

/// Take out the lines with keys of this host, but not what is revoked. A line that is also
/// about other hosts goes as well: the user is asked about them again. False if there is
/// no such line.
pub fn forget(file: &mut Vec<u8>, name: &str) -> bool {
    let old = file.len();
    *file = file
        .split_inclusive(|b| *b == b'\n')
        .filter(|line| Line::of(line, name).is_none_or(|l| l.marker.is_some()))
        .collect::<Vec<_>>()
        .concat();
    file.len() != old
}

/// As in the file. A key has 51 bytes with its type, so there is only one way to
/// write it, without padding.
#[expect(clippy::expect_used, reason = "the size is fixed")]
fn encoded(key: &[u8; 32]) -> String {
    STANDARD.encode(encode(&PubKey::Ed25519(*key)).expect("a key fits"))
}

/// Patterns with commas between them; one with `!` that matches rules the line out.
fn matches_list(list: &[u8], name: &[u8]) -> bool {
    let mut found = false;
    for pattern in list.split(|b| *b == b',') {
        match pattern.strip_prefix(b"!") {
            Some(not) if matches(not, name) => return false,
            Some(_) => {}
            None => found |= matches(pattern, name),
        }
    }
    found
}

/// `*` stands for any characters, `?` for one. Upper and lower case are the same.
fn matches(pattern: &[u8], name: &[u8]) -> bool {
    let (mut p, mut n) = (0, 0);
    // Behind the last star, and where in the name it stopped.
    let mut star = None;
    while let Some(here) = name.get(n) {
        match pattern.get(p) {
            Some(b'*') => {
                p += 1;
                star = Some((p, n));
            }
            Some(c) if *c == b'?' || c.eq_ignore_ascii_case(here) => {
                p += 1;
                n += 1;
            }
            _ => {
                // One more character for the star.
                let Some((after, from)) = star else {
                    return false;
                };
                star = Some((after, from + 1));
                (p, n) = (after, from + 1);
            }
        }
    }
    pattern.iter().skip(p).all(|b| *b == b'*')
}
