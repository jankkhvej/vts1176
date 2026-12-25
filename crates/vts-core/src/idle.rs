//! When the screen goes off and on again (brief, Power saving).
//!
//! It goes off after a time without a key and without output from the host, and either of
//! them turns it on. The key that does it goes nowhere, and nor do keys pressed while it is
//! held: with Ctrl+C, Ctrl already turns the screen on, and the user has not seen yet what
//! the C would interrupt. A mouse turns it on, too, and a click that does it is no click.

use crate::KeyEvent;
use crate::mouse::MouseEvent;

/// Whether the screen is on, and until when.
pub struct Idle {
    /// Microseconds; `None`: the screen stays on.
    limit: Option<u64>,
    /// The last key or output.
    since: u64,
    off: bool,
    /// The key that turned the screen on, while it is held.
    woke: Option<u8>,
    /// Buttons of the mouse that turned it on, until all are up.
    clicked: bool,
}

impl Idle {
    /// `minutes` as in the settings: 0 is never.
    pub fn new(minutes: u16, now: u64) -> Self {
        let mut idle = Idle {
            limit: None,
            since: now,
            off: false,
            woke: None,
            clicked: false,
        };
        idle.set_minutes(minutes);
        idle
    }

    /// Another time without keys and output, from now on. As in [`new`](Self::new).
    pub fn set_minutes(&mut self, minutes: u16) {
        self.limit = (minutes > 0).then(|| u64::from(minutes) * 60_000_000);
    }

    /// There is output, or a held key repeats.
    pub fn active(&mut self, now: u64) {
        self.since = now;
        self.off = false;
    }

    /// Every key event goes through here. False: this press is not for the host, nor for
    /// anything else.
    pub fn key(&mut self, ev: &KeyEvent, now: u64) -> bool {
        let was_off = self.off && ev.pressed;
        if ev.pressed || !self.off {
            self.active(now);
        }
        if self.woke == Some(ev.usage) {
            // Released, or pressed anew after the keyboard was pulled out.
            self.woke = None;
        }
        if was_off {
            self.woke = Some(ev.usage);
        }
        !ev.pressed || self.woke.is_none()
    }

    /// The same for what a mouse does.
    pub fn mouse(&mut self, event: &MouseEvent, now: u64) -> bool {
        self.clicked = event.buttons != 0 && (self.clicked || self.off);
        self.active(now);
        !self.clicked
    }

    /// Whether the screen is to be off now.
    pub fn is_off(&mut self, now: u64) -> bool {
        self.off |= self
            .limit
            .is_some_and(|limit| now.saturating_sub(self.since) >= limit);
        self.off
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Modifiers;

    const MINUTE: u64 = 60_000_000;
    const A: u8 = 0x04;
    const C: u8 = 0x06;
    const CTRL: u8 = 0xe0;

    fn press(usage: u8) -> KeyEvent {
        KeyEvent {
            usage,
            pressed: true,
            modifiers: Modifiers(0),
        }
    }

    fn release(usage: u8) -> KeyEvent {
        KeyEvent {
            pressed: false,
            ..press(usage)
        }
    }

    #[test]
    fn goes_off_after_the_time_and_not_before() {
        let mut idle = Idle::new(2, 5);
        assert!(!idle.is_off(4));
        assert!(!idle.is_off(5 + 2 * MINUTE - 1));
        assert!(idle.is_off(5 + 2 * MINUTE));
        // Until something happens.
        assert!(idle.is_off(5 + 3 * MINUTE));
    }

    #[test]
    fn output_and_keys_keep_it_on() {
        let mut idle = Idle::new(1, 0);
        idle.active(MINUTE - 1);
        assert!(!idle.is_off(MINUTE));
        assert!(idle.key(&press(A), 2 * MINUTE - 2));
        assert!(!idle.is_off(2 * MINUTE));
        // The end of a long press, too.
        assert!(idle.key(&release(A), 3 * MINUTE - 3));
        assert!(!idle.is_off(3 * MINUTE));
        assert!(idle.is_off(4 * MINUTE - 3));
    }

    #[test]
    fn output_turns_it_on() {
        let mut idle = Idle::new(1, 0);
        assert!(idle.is_off(MINUTE));
        idle.active(MINUTE + 1);
        assert!(!idle.is_off(MINUTE + 2));
        assert!(idle.key(&press(A), MINUTE + 3));
    }

    #[test]
    fn the_key_that_turns_it_on_goes_nowhere() {
        let mut idle = Idle::new(1, 0);
        // One that was held when the screen went off.
        assert!(idle.key(&press(CTRL), 0));
        assert!(idle.is_off(MINUTE));
        // The encoder must know that it is up, but nobody has pressed anything.
        assert!(idle.key(&release(CTRL), MINUTE));
        assert!(idle.is_off(MINUTE));

        assert!(!idle.key(&press(CTRL), MINUTE));
        assert!(!idle.is_off(MINUTE + 1));
        assert!(!idle.key(&press(C), MINUTE + 1));
        assert!(idle.key(&release(C), MINUTE + 2));
        assert!(!idle.key(&press(C), MINUTE + 3));
        assert!(idle.key(&release(CTRL), MINUTE + 4));
        assert!(idle.key(&press(A), MINUTE + 5));
    }

    #[test]
    fn a_missed_release_costs_no_other_key() {
        let mut idle = Idle::new(1, 0);
        assert!(idle.is_off(MINUTE));
        assert!(!idle.key(&press(A), MINUTE));
        assert!(idle.key(&press(A), MINUTE + 1));
        assert!(idle.key(&press(C), MINUTE + 2));
    }

    #[test]
    fn a_mouse_turns_it_on_but_does_not_click() {
        let mut idle = Idle::new(1, 0);
        let mouse = |buttons| MouseEvent {
            buttons,
            ..MouseEvent::default()
        };
        assert!(idle.is_off(MINUTE));
        assert!(idle.mouse(&mouse(0), MINUTE));
        assert!(!idle.is_off(2 * MINUTE - 1));
        assert!(idle.mouse(&mouse(1), 2 * MINUTE - 1));

        assert!(idle.is_off(3 * MINUTE));
        for buttons in [1, 3, 2] {
            assert!(!idle.mouse(&mouse(buttons), 3 * MINUTE));
        }
        assert!(idle.mouse(&mouse(0), 3 * MINUTE));
        assert!(idle.mouse(&mouse(1), 3 * MINUTE));
    }

    #[test]
    fn can_stay_on_for_ever() {
        let mut idle = Idle::new(0, 0);
        assert!(!idle.is_off(u64::MAX));
        idle.set_minutes(1);
        assert!(idle.is_off(MINUTE));
    }
}
