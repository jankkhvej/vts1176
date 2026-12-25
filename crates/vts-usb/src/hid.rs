//! HID boot keyboard: reports to key events. For mice see [`mouse`].
//!
//! The boot report (HID 1.11, appendix B.1) is a modifier byte, a reserved
//! byte and up to six keys that are down, as usage ids. It says what is
//! held, not what happened, so each report is compared with the last one.

pub mod mouse;

use vts_core::keyboard::usage;
use vts_core::{KeyEvent, Modifiers};

/// The Caps Lock light in the output report (HID 1.11, appendix B.1): one
/// byte, a bit per light.
pub const CAPS_LOCK_LIGHT: u8 = 1 << 1;

const KEYS: usize = 6;
/// Usage "ErrorRollOver": more keys are down than fit; the key list says
/// nothing.
const ROLL_OVER: u8 = 1;
/// Usages 0 to 3 are no keys.
const FIRST_KEY: u8 = usage::A;

/// What a keyboard last reported.
#[derive(Clone, Copy, Debug, Default)]
pub struct BootKeyboard {
    modifiers: u8,
    keys: [u8; KEYS],
}

impl BootKeyboard {
    /// Compare a report with the last one and emit the difference:
    /// releases, then modifiers, then presses, so a key pressed together
    /// with Shift is shifted.
    pub fn report(&mut self, report: &[u8], emit: &mut impl FnMut(KeyEvent)) {
        let Some((&modifiers, rest)) = report.split_first() else {
            return;
        };
        let mut keys = [0; KEYS];
        for (i, &r) in rest.iter().skip(1).take(KEYS).enumerate() {
            // A key listed twice is one key.
            if !keys.contains(&r)
                && let Some(key) = keys.get_mut(i)
            {
                *key = r;
            }
        }
        if keys.contains(&ROLL_OVER) {
            keys = self.keys;
        }
        let old = self.keys;
        for &key in old.iter().filter(|&&k| k >= FIRST_KEY) {
            if !keys.contains(&key) {
                emit(event(key, false, self.modifiers));
            }
        }
        for bit in 0..8 {
            let mask = 1 << bit;
            if (modifiers ^ self.modifiers) & mask != 0 {
                self.modifiers ^= mask;
                let pressed = modifiers & mask != 0;
                emit(event(usage::LEFT_CTRL + bit, pressed, self.modifiers));
            }
        }
        for &key in &keys {
            if key >= FIRST_KEY && !old.contains(&key) {
                emit(event(key, true, modifiers));
            }
        }
        self.keys = keys;
    }

    /// The keyboard is gone: let go of everything.
    pub fn release_all(&mut self, emit: &mut impl FnMut(KeyEvent)) {
        self.report(&[0; 8], emit);
    }
}

fn event(usage: u8, pressed: bool, modifiers: u8) -> KeyEvent {
    KeyEvent {
        usage,
        pressed,
        modifiers: Modifiers(modifiers),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    fn feed(k: &mut BootKeyboard, report: &[u8]) -> Vec<(u8, bool, u8)> {
        let mut out = Vec::new();
        k.report(report, &mut |e| {
            out.push((e.usage, e.pressed, e.modifiers.0));
        });
        out
    }

    #[test]
    fn press_hold_release() {
        let mut k = BootKeyboard::default();
        assert_eq!(feed(&mut k, &[0, 0, 4, 0, 0, 0, 0, 0]), [(4, true, 0)]);
        assert_eq!(feed(&mut k, &[0, 0, 4, 0, 0, 0, 0, 0]), []);
        // A second key; the first moves to another place in the list.
        assert_eq!(feed(&mut k, &[0, 0, 5, 4, 0, 0, 0, 0]), [(5, true, 0)]);
        assert_eq!(feed(&mut k, &[0, 0, 5, 0, 0, 0, 0, 0]), [(4, false, 0)]);
        assert_eq!(feed(&mut k, &[0; 8]), [(5, false, 0)]);
    }

    #[test]
    fn shift_comes_before_the_key_it_shifts() {
        let mut k = BootKeyboard::default();
        assert_eq!(
            feed(&mut k, &[2, 0, 4, 0, 0, 0, 0, 0]),
            [(usage::LEFT_SHIFT, true, 2), (4, true, 2)]
        );
        assert_eq!(
            feed(&mut k, &[0; 8]),
            [(4, false, 2), (usage::LEFT_SHIFT, false, 0)]
        );
    }

    #[test]
    fn roll_over_keeps_the_keys_but_not_the_modifiers() {
        let mut k = BootKeyboard::default();
        feed(&mut k, &[0, 0, 4, 5, 0, 0, 0, 0]);
        assert_eq!(
            feed(&mut k, &[1, 0, 1, 1, 1, 1, 1, 1]),
            [(usage::LEFT_CTRL, true, 1)]
        );
        assert_eq!(feed(&mut k, &[1, 0, 4, 5, 0, 0, 0, 0]), []);
    }

    #[test]
    fn odd_reports_are_harmless() {
        let mut k = BootKeyboard::default();
        assert_eq!(feed(&mut k, &[]), []);
        assert_eq!(feed(&mut k, &[0, 0, 4, 4, 2, 3]), [(4, true, 0)]);
        assert_eq!(feed(&mut k, &[0]), [(4, false, 0)]);
        assert_eq!(
            feed(&mut k, &[0, 0, 0, 0, 0, 0, 0, 9, 9, 9]),
            [(9, true, 0)]
        );
    }

    #[test]
    fn unplugging_releases_everything() {
        let mut k = BootKeyboard::default();
        feed(&mut k, &[2, 0, 4, 0, 0, 0, 0, 0]);
        let mut n = 0;
        k.release_all(&mut |e| {
            assert!(!e.pressed);
            n += 1;
        });
        assert_eq!(n, 2);
    }
}
