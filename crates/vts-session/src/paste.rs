//! A text from the clipboard on its way to the host.
//!
//! It can be much longer than the queue for keys, so it goes out bit by bit.

use alloc::vec::Vec;
use core::ops::Range;

/// The marks of mode 2004 (xterm, Bracketed Paste Mode).
const BEFORE: &[u8] = b"\x1b[200~";
const AFTER: &[u8] = b"\x1b[201~";

/// Bytes given to the connection at a time: encrypting them cannot be interrupted.
const PART: usize = 4096;

pub(crate) struct Paste {
    bytes: Vec<u8>,
    sent: usize,
    /// Where the text itself is.
    text: Range<usize>,
}

impl Paste {
    /// What was typed before goes out first; it is taken out of `typed`. `None` if there is
    /// nothing to paste.
    pub(crate) fn new(typed: &mut Vec<u8>, text: &str, bracketed: bool) -> Option<Self> {
        let (before, after) = if bracketed {
            (BEFORE, AFTER)
        } else {
            (&[][..], &[][..])
        };
        let mut clean = Vec::with_capacity(text.len());
        let mut last = ' ';
        for c in text.chars() {
            match c {
                // One Enter for each end of a line, however it is written.
                '\n' if last == '\r' => {}
                '\r' | '\n' => clean.push(b'\r'),
                // The others could press keys or end the marks, the 8-bit ones, too.
                c if c.is_control() && c != '\t' => {}
                c => clean.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
            }
            last = c;
        }
        if clean.is_empty() {
            return None;
        }
        let start = typed.len() + before.len();
        let text = start..start + clean.len();
        let bytes = [typed.as_slice(), before, &clean, after].concat();
        typed.clear();
        Some(Paste {
            bytes,
            sent: 0,
            text,
        })
    }

    /// The next bytes for the host.
    pub(crate) fn next(&self) -> &[u8] {
        let left = self.bytes.get(self.sent..).unwrap_or_default();
        left.get(..PART).unwrap_or(left)
    }

    /// So many of them have gone out. True: that was all.
    pub(crate) fn sent(&mut self, len: usize) -> bool {
        self.sent += len;
        self.sent >= self.bytes.len()
    }

    /// Leave out what has not been sent of the text. A character that has begun goes on to its
    /// end, and the marks stay, or the host would take all that follows for pasted.
    pub(crate) fn stop(&mut self) {
        let mut from = self.sent.clamp(self.text.start, self.text.end);
        let is_inside =
            |at| at < self.text.end && self.bytes.get(at).is_some_and(|b| b & 0xc0 == 0x80);
        while is_inside(from) {
            from += 1;
        }
        self.bytes.drain(from..self.text.end);
        self.text.end = from;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::String;

    fn all(paste: &Paste) -> &str {
        core::str::from_utf8(&paste.bytes).unwrap()
    }

    #[test]
    fn line_ends_and_control_characters() {
        let paste = |text, bracketed| {
            Paste::new(&mut Vec::new(), text, bracketed).map(|p| String::from(all(&p)))
        };
        assert_eq!(
            paste("a\nb\r\nc\rd\n\n\te", false).unwrap(),
            "a\rb\rc\rd\r\r\te"
        );
        assert_eq!(
            paste("x\x1b[201~\x03\x7f\u{9b}201~ż", true).unwrap(),
            "\x1b[200~x[201~201~ż\x1b[201~"
        );
        assert_eq!(paste("", true), None);
        assert_eq!(paste("\x1b\0", false), None);
    }

    #[test]
    fn typed_keys_come_first() {
        let mut typed = b"ls ".to_vec();
        let paste = Paste::new(&mut typed, "a", true).unwrap();
        assert_eq!(all(&paste), "ls \x1b[200~a\x1b[201~");
        assert!(typed.is_empty());
    }

    /// Whenever it is stopped, the host gets whole characters and whole marks.
    #[test]
    fn stopped_anywhere() {
        let whole = "k\x1b[200~aż€\x1b[201~";
        for sent in 0..whole.len() {
            let mut paste = Paste::new(&mut b"k".to_vec(), "aż€", true).unwrap();
            assert!(!paste.sent(sent));
            paste.stop();
            let text = match sent {
                0..=7 => "",
                8 => "a",
                9..=10 => "aż",
                _ => "aż€",
            };
            assert_eq!(
                all(&paste),
                ["k\x1b[200~", text, "\x1b[201~"].concat(),
                "{sent}"
            );
            let left = paste.next().len();
            assert_eq!(sent + left, paste.bytes.len());
            assert!(paste.sent(left));
        }
    }
}
