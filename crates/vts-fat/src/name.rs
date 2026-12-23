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
        let units = self.units[..usize::from(self.len)].iter().copied();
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
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.chars()
            .map(|c| if c.is_control() { '?' } else { c })
            .try_for_each(|c| f.write_char(c))
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "\"{self}\"")
    }
}

/// A long name while its entries are read, the last part first.
pub(crate) struct Long {
    units: [u16; PER_ENTRY * MAX_PARTS],
    /// How many parts the name has; 0 when there is none, or a damaged one.
    parts: usize,
    /// The number of the part read last.
    part: usize,
    checksum: u8,
}

impl Long {
    pub fn new() -> Self {
        Long {
            units: [0; PER_ENTRY * MAX_PARTS],
            parts: 0,
            part: 0,
            checksum: 0,
        }
    }

    /// The parts so far belong to nothing.
    pub fn clear(&mut self) {
        self.parts = 0;
    }

    pub fn add(&mut self, raw: &[u8; 32]) {
        let (number, first) = (usize::from(raw[0] & 0x3f), raw[0] & 0x40 != 0);
        if first {
            self.parts = number;
            self.checksum = raw[13];
        } else if number + 1 != self.part || raw[13] != self.checksum {
            self.parts = 0;
        }
        // The type (12) is 0 for names.
        if !(1..=MAX_PARTS).contains(&number) || raw[12] != 0 {
            self.parts = 0;
        }
        if self.parts == 0 {
            return;
        }
        self.part = number;
        let places = (1..11).chain(14..26).chain(28..32).step_by(2);
        let part = &mut self.units[(number - 1) * PER_ENTRY..][..PER_ENTRY];
        for (unit, at) in part.iter_mut().zip(places) {
            *unit = u16::from_le_bytes([raw[at], raw[at + 1]]);
        }
    }

    /// The name for the short entry that has come: the long one if all of it
    /// was there and is about this entry.
    pub fn finish(&self, raw: &[u8; 32]) -> Name {
        let all = &self.units[..self.parts * PER_ENTRY];
        let len = all.iter().position(|u| *u == 0).unwrap_or(all.len());
        let ours = self.parts != 0 && self.part == 1 && self.checksum == checksum(raw);
        if !ours || !(1..=MAX).contains(&len) {
            return short_name(raw);
        }
        let mut units = [0; MAX];
        units[..len].copy_from_slice(&all[..len]);
        Name {
            units,
            len: len as u8,
        }
    }
}

fn checksum(raw: &[u8; 32]) -> u8 {
    raw[..11]
        .iter()
        .fold(0u8, |sum, b| sum.rotate_right(1).wrapping_add(*b))
}

fn short_name(raw: &[u8; 32]) -> Name {
    let mut name = Name {
        units: [0; MAX],
        len: 0,
    };
    let mut push = |c: u8| {
        name.units[usize::from(name.len)] = u16::from(c);
        name.len += 1;
    };
    // Windows notes in this byte that a part is all in lower case, instead of
    // writing a long name.
    for (part, lower) in [(&raw[..8], 0x08), (&raw[8..11], 0x10)] {
        let len = part.iter().rposition(|b| *b != b' ').map_or(0, |i| i + 1);
        if lower == 0x10 && len != 0 {
            push(b'.');
        }
        for &b in &part[..len] {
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
