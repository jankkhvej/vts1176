//! Names: the short ones (8 characters, a dot and 3 more) and the long
//! ones, which are spread over entries of their own before the short one.

use core::fmt::{self, Write};

/// UTF-16 units in the longest name.
const MAX: usize = 255;
/// Units in one entry, and entries for one name.
const PER_ENTRY: usize = 13;
const MAX_PARTS: usize = 20;

/// The name of a file or directory: the long one if there is one.
#[derive(Clone, Copy)]
pub struct Name {
    units: [u16; MAX],
    len: u8,
}

impl Name {
    fn chars(&self) -> impl Iterator<Item = char> + '_ {
        let units = self.units.iter().take(self.len.into()).copied();
        char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
    }

    /// Whether this is the name, in upper or lower case.
    pub fn is(&self, name: &str) -> bool {
        let lower = name.chars().flat_map(char::to_lowercase);
        self.chars().flat_map(char::to_lowercase).eq(lower)
    }
}

/// For messages: control characters, which do not belong in a name, become `?`.
impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.chars()
            .map(|c| if c.is_control() { '?' } else { c })
            .try_for_each(|c| f.write_char(c))
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "\"{self}\"")
    }
}

/// A long name while its entries are read, the last part first.
pub(crate) struct Long {
    units: [[u16; PER_ENTRY]; MAX_PARTS],
    /// How many parts the name has; 0 when there is none, or a damaged one.
    parts: usize,
    /// The number of the part read last.
    part: usize,
    checksum: u8,
}

impl Long {
    pub(crate) fn new() -> Self {
        Long {
            units: [[0; PER_ENTRY]; MAX_PARTS],
            parts: 0,
            part: 0,
            checksum: 0,
        }
    }

    /// The parts so far belong to nothing.
    pub(crate) fn clear(&mut self) {
        self.parts = 0;
    }

    pub(crate) fn add(&mut self, raw: &[u8; 32]) {
        let number = usize::from(raw[0] & 0x3f);
        if starts_long(raw) {
            self.parts = number;
            self.checksum = raw[13];
        } else if number + 1 != self.part || raw[13] != self.checksum {
            self.parts = 0;
        }
        // The type (12) is 0 for names.
        let part = number.checked_sub(1).and_then(|i| self.units.get_mut(i));
        let Some(part) = part.filter(|_| self.parts != 0 && raw[12] == 0) else {
            self.parts = 0;
            return;
        };
        self.part = number;
        let bytes = [&raw[1..11], &raw[14..26], &raw[28..]];
        let units = bytes.iter().flat_map(|b| b.as_chunks().0);
        for (to, unit) in part.iter_mut().zip(units) {
            *to = u16::from_le_bytes(*unit);
        }
    }

    /// The name for the short entry that has come: the long one if all of it
    /// was there and is about this entry. Also returns how many parts that one has.
    pub(crate) fn finish(&self, raw: &[u8; 32]) -> (Name, usize) {
        let all = self.units.get(..self.parts).unwrap_or(&[]).as_flattened();
        let text = all.split(|u| *u == 0).next().unwrap_or(all);
        // At most 255.
        let len = u8::try_from(text.len()).unwrap_or(0);
        let ours = self.parts != 0 && self.part == 1 && self.checksum == checksum(raw);
        if !ours || len == 0 {
            return (short_name(raw), 0);
        }
        let mut units = [0; MAX];
        for (to, unit) in units.iter_mut().zip(text) {
            *to = *unit;
        }
        (Name { units, len }, self.parts)
    }
}

/// Whether this part of a long name is the first in the directory.
pub(crate) fn starts_long(raw: &[u8; 32]) -> bool {
    raw[0] & 0x40 != 0
}

/// Bytes 1, 3, 5... of a part, where its UTF-16 units are.
fn places() -> impl Iterator<Item = usize> {
    (1..11).chain(14..26).chain(28..32).step_by(2)
}

/// Of the short name, the first 11 bytes.
fn checksum(raw: &[u8]) -> u8 {
    raw.iter()
        .take(11)
        .fold(0u8, |sum, b| sum.rotate_right(1).wrapping_add(*b))
}

fn short_name(raw: &[u8; 32]) -> Name {
    let mut name = Name {
        units: [0; MAX],
        len: 0,
    };
    let mut push = |c: u8| {
        if let Some(unit) = name.units.get_mut(usize::from(name.len)) {
            *unit = u16::from(c);
            name.len += 1;
        }
    };
    // Windows notes in this byte that a part is all in lower case, instead of
    // writing a long name.
    for (part, lower) in [(&raw[..8], 0x08), (&raw[8..11], 0x10)] {
        let len = part.iter().rposition(|b| *b != b' ').map_or(0, |i| i + 1);
        if lower == 0x10 && len != 0 {
            push(b'.');
        }
        for &b in part.iter().take(len) {
            push(match b {
                // The code page is not known.
                0x05 | 0x80.. => b'_',
                _ if raw[12] & lower != 0 => b.to_ascii_lowercase(),
                _ => b,
            });
        }
    }
    name
}

/// The longest name for a new file: its entries and one free after them fit into a
/// block.
pub(crate) const MAX_NEW: usize = 13 * PER_ENTRY;

/// Whether we give a file this name: printable ASCII that is allowed in long
/// names.
pub(crate) fn is_good(name: &str) -> bool {
    let fine = |b: u8| matches!(b, b' '..=b'~') && !b"\"*/:<>?\\|".contains(&b);
    (1..=MAX_NEW).contains(&name.len())
        && name.bytes().all(fine)
        && !name.starts_with(' ')
        && !name.ends_with([' ', '.'])
}

fn is_short_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"$%'-_@~`!(){}^#&".contains(&b)
}

/// The short name for a new file: number 0 is the name itself, if it
/// has the form of a short one, the others are like `TERMIN~1.TOM`.
#[expect(
    clippy::indexing_slicing,
    reason = "`room` is at most 8, and so is `len` in the rest"
)]
pub(crate) fn alias(name: &str, number: u32) -> Option<[u8; 11]> {
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
    let mut raw = [b' '; 11];
    let mut tail = [0; 8];
    let mut room = 8;
    if number == 0 {
        let fits =
            |part: &str, max| (1..=max).contains(&part.len()) && part.bytes().all(is_short_char);
        if !fits(stem, 8) || !(fits(extension, 3) || !name.contains('.')) {
            return None;
        }
    } else {
        // The digits from the right, with `~` before them.
        let mut n = number;
        while n != 0 {
            room -= 1;
            *tail.get_mut(room)? = b'0' + (n % 10) as u8;
            n /= 10;
        }
        room = room.checked_sub(1)?;
        tail[room] = b'~';
    }
    let clean = |part: &'_ str, out: &mut [u8]| {
        let bytes = part.bytes().filter(|b| !matches!(b, b' ' | b'.'));
        let mut len = 0;
        for (to, b) in out.iter_mut().zip(bytes) {
            *to = if is_short_char(b) {
                b.to_ascii_uppercase()
            } else {
                b'_'
            };
            len += 1;
        }
        len
    };
    let len = clean(stem, &mut raw[..room]);
    raw[len..len + 8 - room].copy_from_slice(&tail[room..]);
    clean(extension, &mut raw[8..]);
    Some(raw)
}

/// How many parts of a long name a new file with this short one needs. None if
/// the short name says it all.
pub(crate) fn parts(name: &str, short: &[u8; 11]) -> usize {
    let same =
        alias(name, 0).as_ref() == Some(short) && !name.bytes().any(|b| b.is_ascii_lowercase());
    if same {
        0
    } else {
        name.len().div_ceil(PER_ENTRY)
    }
}

/// Fill in the parts of a long name, in the order of the directory.
#[expect(clippy::indexing_slicing, reason = "`places` are inside an entry")]
#[expect(
    clippy::cast_possible_truncation,
    reason = "a name has at most 20 parts"
)]
pub(crate) fn write_long(name: &str, alias: &[u8; 11], out: &mut [[u8; 32]]) {
    let count = out.len();
    for (i, raw) in out.iter_mut().rev().enumerate() {
        // An end mark if there is room for one, then filling.
        let units = name.bytes().map(u16::from).chain([0]);
        let units = units.chain(core::iter::repeat(0xffff));
        *raw = [0; 32];
        raw[0] = (i + 1) as u8 | if i + 1 == count { 0x40 } else { 0 };
        raw[11] = 0x0f;
        raw[13] = checksum(alias);
        for (unit, at) in units.skip(i * PER_ENTRY).zip(places()) {
            raw[at..at + 2].copy_from_slice(&unit.to_le_bytes());
        }
    }
}
