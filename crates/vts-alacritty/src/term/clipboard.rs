// Added for VTS1176: the whole file.
//! The text of an OSC 52 while it comes.
//!
//! Upstream decodes it when the sequence ends. With 64 KB of text that was too much work for one
//! step of the main loop, so each part is decoded and checked as it arrives.

use alloc::string::String;
use core::str;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as Base64;

/// The longest text. A longer one is dropped whole, because a text that is cut is worse than none.
const MAX_LEN: usize = 64 * 1024;

/// So many characters of base64 are decoded at a time: whole groups of four.
const CHARS: usize = 1024;
const BYTES: usize = CHARS / 4 * 3;
/// A character of UTF-8 without its last byte.
const CUT: usize = 3;

/// What has been decoded so far.
#[derive(Default)]
pub(super) struct Incoming {
    text: String,
    /// The beginning of a character that goes on in the next part.
    cut: [u8; CUT],
    cut_len: usize,
    /// Not base64, not UTF-8 or too long: nothing of it is used.
    wrong: bool,
}

impl Incoming {
    /// A part with more behind it: whole groups of four characters.
    pub(super) fn part(&mut self, base64: &[u8]) {
        for chunk in base64.chunks(CHARS) {
            // Fewer bytes than that: padding, which belongs at the end.
            if self.decode(chunk) != Some(chunk.len() / 4 * 3) {
                self.fail();
            }
        }
    }

    /// The last part, which may be empty. The whole text, if there is nothing wrong with it.
    pub(super) fn end(mut self, base64: &[u8]) -> Option<String> {
        let (parts, last) = base64.split_at(base64.len().saturating_sub(1) / CHARS * CHARS);
        self.part(parts);
        self.decode(last)?;
        (self.cut_len == 0).then_some(self.text)
    }

    fn fail(&mut self) {
        *self = Self { wrong: true, ..Self::default() };
    }

    /// The number of bytes, or `None` if the text is wrong, now or before.
    fn decode(&mut self, base64: &[u8]) -> Option<usize> {
        let len = if self.wrong { None } else { self.try_decode(base64) };
        if len.is_none() {
            self.fail();
        }
        len
    }

    fn try_decode(&mut self, base64: &[u8]) -> Option<usize> {
        let mut bytes = [0; CUT + BYTES];
        let (before, room) = bytes.split_at_mut(self.cut_len);
        before.copy_from_slice(self.cut.get(..self.cut_len)?);
        let len = Base64.decode_slice(base64, room).ok()?;
        let bytes = bytes.get(..self.cut_len + len)?;

        let (text, cut) = match str::from_utf8(bytes) {
            Ok(text) => (text, &[][..]),
            Err(error) if error.error_len().is_none() => {
                let (text, cut) = bytes.split_at(error.valid_up_to());
                (str::from_utf8(text).ok()?, cut)
            },
            Err(_) => return None,
        };
        if self.text.len() + text.len() + cut.len() > MAX_LEN {
            return None;
        }
        self.text.push_str(text);
        self.cut.get_mut(..cut.len())?.copy_from_slice(cut);
        self.cut_len = cut.len();
        Some(len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In parts of `len` characters.
    fn decoded(base64: &str, len: usize) -> Option<String> {
        let mut incoming = Incoming::default();
        let (parts, last) = base64.split_at(base64.len().saturating_sub(1) / len * len);
        for part in parts.as_bytes().chunks(len) {
            incoming.part(part);
        }
        incoming.end(last.as_bytes())
    }

    #[test]
    fn the_same_text_in_parts_and_whole() {
        // One to four bytes for a character, so the parts cut them at every place.
        let text = "aż€🔑".repeat(if cfg!(miri) { 20 } else { 400 });
        for end in ["", "x", "xy", "xyz"] {
            let text = [&text, end].concat();
            let base64 = Base64.encode(&text);
            for len in [4, 8, 1020, 1024, 4096, 1 << 20] {
                assert_eq!(decoded(&base64, len).as_deref(), Some(&*text), "{len}");
            }
        }
        assert_eq!(decoded("", 4).as_deref(), Some(""));
    }

    #[test]
    fn a_mistake_anywhere_leaves_nothing() {
        for wrong in [
            "YWFh%%%%YWFh", // not base64
            "YWFhYQ==YWFh", // the end in the middle
            "YWFhYWFhYQ",   // no padding
            "YWFh/w==",     // not UTF-8
            "/2FhYWFhYWFh",
            "YWFhYWFhxQ==", // half a character at the end
            "YWHFYWFhYWFh", // and in the middle
        ] {
            for len in [4, 8, 1024] {
                assert_eq!(decoded(wrong, len), None, "{wrong} {len}");
            }
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "it would take minutes")]
    fn the_longest_text() {
        for len in [1020, 1024] {
            let longest = "a".repeat(MAX_LEN);
            assert_eq!(decoded(&Base64.encode(&longest), len), Some(longest));
            assert_eq!(decoded(&Base64.encode("a".repeat(MAX_LEN + 1)), len), None);
            // A character that goes over the end.
            let over = ["a".repeat(MAX_LEN - 1), "ż".into()].concat();
            assert_eq!(decoded(&Base64.encode(over), len), None);
        }
    }

    #[test]
    fn nothing_is_kept_of_a_wrong_text() {
        let mut incoming = Incoming::default();
        incoming.part(b"YWFh");
        assert_eq!(incoming.text, "aaa");
        incoming.part(b"%%%%");
        assert_eq!(incoming.text.capacity(), 0);
        incoming.part(b"YWFh");
        assert_eq!(incoming.text.capacity(), 0);
    }
}
