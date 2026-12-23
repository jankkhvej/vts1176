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
    pub fn new() -> Self {
        Password(Vec::with_capacity(MAX_PASSWORD))
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }

    fn push(&mut self, b: u8) {
        if self.0.len() < MAX_PASSWORD {
            self.0.push(b);
        }
    }

    /// A key press other than Enter.
    pub fn edit(&mut self, bytes: &[u8]) {
        match bytes {
            b"\x7f" | b"\x08" => self.backspace(),
            // Ctrl+U.
            b"\x15" => *self = Password::new(),
            // Not arrows and function keys.
            [0x1b, ..] => {}
            _ => bytes
                .iter()
                .filter(|b| **b >= 0x20)
                .for_each(|b| self.push(*b)),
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
