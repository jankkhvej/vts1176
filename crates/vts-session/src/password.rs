//! A password or passphrase while it is typed.

use alloc::vec::Vec;

use vts_crypto::wipe;

const MAX_PASSWORD: usize = 256;

/// What has been typed so far. Never grows, so no copies stay behind.
pub struct Password(Vec<u8>);

impl Default for Password {
    fn default() -> Self {
        Self::new()
    }
}

impl Password {
    /// Nothing typed yet, but with all the room it will ever have.
    pub fn new() -> Self {
        Password(Vec::with_capacity(MAX_PASSWORD))
    }

    /// What was typed, as UTF-8.
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }

    /// A key press other than Enter.
    pub fn edit(&mut self, bytes: &[u8]) {
        match bytes {
            b"\x7f" | b"\x08" => self.backspace(),
            // Ctrl+U.
            b"\x15" => *self = Password::new(),
            // Not arrows and function keys.
            [0x1b, ..] => {}
            // Whole or not at all, so that no part of a character is left at the end.
            _ if self.0.len() + bytes.len() <= MAX_PASSWORD => {
                self.0.extend(bytes.iter().filter(|b| **b >= 0x20));
            }
            _ => {}
        }
    }

    /// Take back the last character.
    fn backspace(&mut self) {
        while let Some(b) = self.0.pop() {
            if b & 0xc0 != 0x80 {
                break;
            }
        }
    }
}

impl Drop for Password {
    fn drop(&mut self) {
        // All that was ever written, also what was taken back.
        self.0.resize(MAX_PASSWORD, 0);
        wipe(&mut self.0);
    }
}
