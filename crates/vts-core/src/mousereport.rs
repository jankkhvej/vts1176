//! What the mouse sends to the host (xterm's control sequences, "Mouse Tracking").
//!
//! A program asks for clicks (mode 1000), for movement with a button held, too (1002), or for
//! all movement (1003), and chooses how the numbers are written. While Shift is held the mouse
//! belongs to the terminal. A button belongs until its release to the one who got its press.

use core::fmt::Write;

use crate::Modifiers;
use crate::mouse::{LEFT, MIDDLE, MouseEvent, RIGHT};

/// What a program on the host wants to know of the mouse.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tracking {
    /// Nothing.
    #[default]
    Off,
    /// Buttons and the wheel (mode 1000).
    Clicks,
    /// Movement as well while a button is held (1002).
    Drag,
    /// All movement (1003).
    All,
}

/// How a report is written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Encoding {
    /// A byte for each number, so up to column and row 223.
    #[default]
    Bytes,
    /// A character in UTF-8 for each number, up to 2015 (mode 1005).
    Utf8,
    /// Decimal numbers (mode 1006).
    Sgr,
}

/// Terminal modes for the mouse, set by the host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MouseModes {
    /// What is reported.
    pub tracking: Tracking,
    /// How.
    pub encoding: Encoding,
    /// The wheel sends cursor keys when it is not reported: the alternate screen is shown
    /// and mode 1007 is on.
    pub wheel_keys: bool,
    /// Cursor keys send SS3 instead of CSI (DECCKM).
    pub app_cursor: bool,
}

/// Buttons in the order of their bits in [`MouseEvent::buttons`], with their codes. The last
/// two go back and forward.
const BUTTONS: [(u8, u8); 5] = [
    (LEFT, 0),
    (MIDDLE, 1),
    (RIGHT, 2),
    (1 << 3, 128),
    (1 << 4, 129),
];
const NO_BUTTON: u8 = 3;
const SHIFT: u8 = 4;
const ALT: u8 = 8;
const CTRL: u8 = 16;
const MOVED: u8 = 32;
const WHEEL_UP: u8 = 64;
const WHEEL_DOWN: u8 = 65;

/// Notches of the wheel that one event sends at most.
const NOTCHES: u16 = 8;
/// Cursor keys for a notch.
const LINES: usize = 3;
/// No report is longer: `ESC [ < 191 ; 65536 ; 65536 M`.
const LONGEST: usize = 20;
/// Movement is only sent while so many bytes find room, so that a slow connection does not
/// fill up with it.
const ROOM_FOR_MOVEMENT: usize = 512;

/// Turns what the mouse does into bytes for the host.
#[derive(Clone, Copy, Debug, Default)]
pub struct Reporter {
    /// Buttons whose press the host was told, and not yet their release.
    told: u8,
    /// Buttons that are down and were meant for the host, which does not know of them: there
    /// was no room for the press, or the program has switched the mouse off since. They do
    /// nothing until they are let go.
    dropped: u8,
    /// The buttons at the last event.
    down: u8,
    /// The cell at the last event, or the last one that the host was told.
    at: (u16, u16),
}

/// Whatever is not in the event itself.
#[derive(Clone, Copy, Debug, Default)]
pub struct Around {
    /// The cell under the pointer after the event: column and row from 0.
    pub at: (u16, u16),
    /// The keys that are held.
    pub modifiers: Modifiers,
    /// What the host has asked for.
    pub modes: MouseModes,
    /// Something of the terminal's own is on the screen, so nothing new is for the host.
    pub ours: bool,
    /// How many bytes the way to the host takes.
    pub room: usize,
}

impl Reporter {
    /// Pass the reports for an event to `send`, one by one. A release of what was reported is
    /// passed on even without room, the rest only if there is room. A report whose cell the
    /// encoding cannot say is not passed on, a release neither. Returns the notches of the
    /// wheel that are the terminal's.
    pub fn event(
        &mut self,
        event: &MouseEvent,
        around: Around,
        send: &mut dyn FnMut(&[u8]),
    ) -> i16 {
        let Around {
            at,
            modes,
            mut room,
            ..
        } = around;
        let ours = around.ours || around.modifiers.shift();
        let pressed = event.buttons & !self.down;
        self.down = event.buttons;
        self.dropped &= event.buttons;
        if modes.tracking == Tracking::Off {
            self.dropped |= self.told & event.buttons;
            self.told = 0;
            self.at = at;
            if modes.wheel_keys && !ours {
                let key: &[u8] = match (event.wheel > 0, modes.app_cursor) {
                    (true, true) => b"\x1bOA",
                    (true, false) => b"\x1b[A",
                    (false, true) => b"\x1bOB",
                    (false, false) => b"\x1b[B",
                };
                for _ in 0..notches(event) * LINES {
                    if room < LONGEST {
                        break;
                    }
                    send(key);
                    room -= key.len();
                }
                return 0;
            }
            return event.wheel;
        }
        let modifiers = around.modifiers;
        let modifiers = [
            (modifiers.shift(), SHIFT),
            (modifiers.alt(), ALT),
            (modifiers.ctrl(), CTRL),
        ];
        let modifiers = modifiers.iter().filter(|m| m.0).fold(0, |all, m| all | m.1);
        // Tells whether it was sent: not if there is no room, or the encoding has no such cell.
        let mut report = |code: u8, released: bool, needs: usize| {
            let bytes = encode(modes.encoding, code | modifiers, released, at);
            let fits = room >= needs;
            if fits && let Some(bytes) = &bytes {
                send(bytes.as_bytes());
                room = room.saturating_sub(bytes.as_bytes().len());
            }
            fits
        };

        // The movement came first: it is with the buttons as they were.
        if at != self.at {
            let held = BUTTONS.iter().find(|b| self.told & b.0 != 0);
            let wanted = match modes.tracking {
                Tracking::Off | Tracking::Clicks => None,
                Tracking::Drag => held.map(|b| b.1),
                // Not while the terminal has a button.
                Tracking::All if held.is_none() => {
                    let free = !ours && self.down & !pressed & !self.told == 0;
                    free.then_some(NO_BUTTON)
                }
                Tracking::All => held.map(|b| b.1),
            };
            // What does not fit is made up for when the mouse moves again.
            if wanted.is_none_or(|code| report(code | MOVED, false, ROOM_FOR_MOVEMENT)) {
                self.at = at;
            }
        }
        for (bit, code) in BUTTONS {
            if self.told & bit != 0 && event.buttons & bit == 0 {
                report(code, true, 0);
                self.told &= !bit;
            } else if pressed & bit != 0 && !ours {
                if report(code, false, LONGEST) {
                    self.told |= bit;
                } else {
                    self.dropped |= bit;
                }
            }
        }
        if ours {
            return event.wheel;
        }
        let code = if event.wheel > 0 {
            WHEEL_UP
        } else {
            WHEEL_DOWN
        };
        for _ in 0..notches(event) {
            report(code, false, LONGEST);
        }
        0
    }

    /// Buttons that are down and belong to the terminal.
    pub fn ours(&self) -> u8 {
        self.down & !self.told & !self.dropped
    }
}

fn notches(event: &MouseEvent) -> usize {
    event.wheel.unsigned_abs().min(NOTCHES).into()
}

/// A report's bytes.
#[derive(Default)]
struct Bytes {
    buf: [u8; LONGEST],
    len: usize,
}

impl Bytes {
    fn as_bytes(&self) -> &[u8] {
        self.buf.get(..self.len).unwrap_or_default()
    }

    /// `None`: no room, which does not happen, because no report is longer than [`LONGEST`].
    fn push(&mut self, bytes: &[u8]) -> Option<()> {
        let end = self.len + bytes.len();
        self.buf.get_mut(self.len..end)?.copy_from_slice(bytes);
        self.len = end;
        Some(())
    }
}

impl Write for Bytes {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        self.push(s.as_bytes()).ok_or(core::fmt::Error)
    }
}

/// `None`: the encoding cannot say it.
fn encode(encoding: Encoding, code: u8, released: bool, at: (u16, u16)) -> Option<Bytes> {
    let mut out = Bytes::default();
    // The first cell is 1, 1.
    let (x, y) = (u32::from(at.0) + 1, u32::from(at.1) + 1);
    if encoding == Encoding::Sgr {
        let end = if released { 'm' } else { 'M' };
        write!(out, "\x1b[<{code};{x};{y}{end}").ok()?;
        return Some(out);
    }
    // Which button was released is not said.
    let code = if released {
        code & (SHIFT | ALT | CTRL) | NO_BUTTON
    } else {
        code
    };
    out.push(b"\x1b[M")?;
    for number in [u32::from(code), x, y] {
        if encoding == Encoding::Bytes {
            out.push(&[u8::try_from(number + 32).ok()?])?;
        } else {
            // Two bytes at most, as in xterm.
            let c = char::from_u32(number + 32).filter(|c| c.len_utf8() <= 2)?;
            out.push(c.encode_utf8(&mut [0; 4]).as_bytes())?;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::String;
    use alloc::vec::Vec;

    const CLICKS: MouseModes = MouseModes {
        tracking: Tracking::Clicks,
        encoding: Encoding::Sgr,
        wheel_keys: false,
        app_cursor: false,
    };
    const DRAG: MouseModes = MouseModes {
        tracking: Tracking::Drag,
        ..CLICKS
    };
    const ALL: MouseModes = MouseModes {
        tracking: Tracking::All,
        ..CLICKS
    };

    fn with(modes: MouseModes, at: (u16, u16)) -> Around {
        Around {
            at,
            modes,
            room: 1000,
            ..Around::default()
        }
    }

    fn held(modifiers: u8, around: Around) -> Around {
        Around {
            modifiers: Modifiers(modifiers),
            ..around
        }
    }

    /// What is sent, with `^` for ESC and a space after each report.
    fn say(r: &mut Reporter, buttons: u8, wheel: i16, around: Around) -> String {
        let event = MouseEvent {
            buttons,
            wheel,
            ..MouseEvent::default()
        };
        let mut out = String::new();
        let left = r.event(&event, around, &mut |b| {
            assert!(b.len() <= LONGEST);
            out.push_str(&String::from_utf8_lossy(b).replace('\x1b', "^"));
            out.push(' ');
        });
        // The wheel is somebody's, never of both.
        let ours = around.ours || around.modifiers.shift();
        let hosts = around.modes.wheel_keys || around.modes.tracking != Tracking::Off;
        assert_eq!(left, if hosts && !ours { 0 } else { wheel });
        out
    }

    #[test]
    fn clicks() {
        let mut r = Reporter::default();
        let at = |x, y| with(CLICKS, (x, y));
        assert_eq!(say(&mut r, 0, 0, at(4, 2)), "");
        assert_eq!(say(&mut r, LEFT, 0, at(4, 2)), "^[<0;5;3M ");
        assert_eq!(say(&mut r, LEFT, 0, at(5, 2)), "", "no movement");
        assert_eq!(say(&mut r, LEFT | RIGHT, 0, at(5, 2)), "^[<2;6;3M ");
        assert_eq!(say(&mut r, RIGHT, 0, at(5, 2)), "^[<0;6;3m ");
        assert_eq!(say(&mut r, MIDDLE, 0, at(5, 2)), "^[<1;6;3M ^[<2;6;3m ");
        assert_eq!(say(&mut r, 0, 0, at(5, 2)), "^[<1;6;3m ");
        assert_eq!(say(&mut r, 24, 0, at(0, 0)), "^[<128;1;1M ^[<129;1;1M ");
        assert_eq!(say(&mut r, 0, 0, at(0, 0)), "^[<128;1;1m ^[<129;1;1m ");
        assert_eq!(say(&mut r, 0, 2, at(0, 0)), "^[<64;1;1M ^[<64;1;1M ");
        assert_eq!(say(&mut r, 0, -1, at(0, 0)), "^[<65;1;1M ");
        let many = say(&mut r, 0, i16::MIN, at(0, 0));
        assert_eq!(many.matches("<65;").count(), usize::from(NOTCHES));
    }

    #[test]
    fn movement() {
        let mut r = Reporter::default();
        assert_eq!(say(&mut r, 0, 0, with(DRAG, (1, 0))), "");
        assert_eq!(say(&mut r, LEFT, 0, with(DRAG, (1, 0))), "^[<0;2;1M ");
        assert_eq!(say(&mut r, LEFT, 0, with(DRAG, (1, 0))), "", "same cell");
        assert_eq!(say(&mut r, LEFT, 0, with(DRAG, (2, 0))), "^[<32;3;1M ");
        // Movement and a release in one event.
        let both = say(&mut r, 0, 0, with(DRAG, (3, 0)));
        assert_eq!(both, "^[<32;4;1M ^[<0;4;1m ");
        assert_eq!(say(&mut r, 0, 0, with(DRAG, (4, 0))), "");

        assert_eq!(say(&mut r, 0, 0, with(ALL, (4, 0))), "");
        assert_eq!(say(&mut r, 0, 0, with(ALL, (4, 1))), "^[<35;5;2M ");
        let both = say(&mut r, RIGHT, 0, with(ALL, (5, 1)));
        assert_eq!(both, "^[<35;6;2M ^[<2;6;2M ");
        assert_eq!(say(&mut r, RIGHT, 0, with(ALL, (6, 1))), "^[<34;7;2M ");
    }

    #[test]
    fn modifiers() {
        let mut r = Reporter::default();
        let at = with(ALL, (0, 0));
        assert_eq!(
            say(&mut r, LEFT, 0, held(Modifiers::LEFT_CTRL, at)),
            "^[<16;1;1M "
        );
        // Shift comes too late to take it from the host.
        assert_eq!(
            say(&mut r, 0, 0, held(Modifiers::LEFT_SHIFT, at)),
            "^[<4;1;1m "
        );
        assert_eq!(
            say(&mut r, 0, 1, held(Modifiers::LEFT_ALT, at)),
            "^[<72;1;1M "
        );
    }

    #[test]
    fn with_shift_the_mouse_is_the_terminals() {
        let shift = |at| held(Modifiers::RIGHT_SHIFT, with(ALL, at));
        for other in [shift, |at| Around {
            ours: true,
            ..with(ALL, at)
        }] {
            let mut r = Reporter::default();
            assert_eq!(say(&mut r, 0, 1, other((1, 1))), "");
            assert_eq!(say(&mut r, LEFT, 0, other((1, 1))), "");
            assert_eq!(r.ours(), LEFT);
            // Let go in the middle of it: the button is still the terminal's.
            assert_eq!(say(&mut r, LEFT, 0, with(ALL, (2, 1))), "");
            assert_eq!(
                say(&mut r, LEFT | RIGHT, 0, with(ALL, (2, 1))),
                "^[<2;3;2M "
            );
            assert_eq!(r.ours(), LEFT);
            assert_eq!(say(&mut r, 0, 0, with(ALL, (2, 1))), "^[<2;3;2m ");
            assert_eq!(r.ours(), 0);
        }
    }

    #[test]
    fn a_program_that_ends_forgets_its_buttons() {
        let mut r = Reporter::default();
        assert_eq!(say(&mut r, LEFT, 0, with(CLICKS, (0, 0))), "^[<0;1;1M ");
        let off = with(MouseModes::default(), (0, 0));
        assert_eq!(say(&mut r, LEFT, 0, off), "");
        assert_eq!(say(&mut r, LEFT, 1, off), "");
        // Held on, it does not become the terminal's.
        assert_eq!(r.ours(), 0);
        assert_eq!(say(&mut r, 0, 0, with(CLICKS, (0, 0))), "");
    }

    #[test]
    fn a_press_without_room_is_not_the_terminals() {
        let full = |at| Around {
            room: LONGEST - 1,
            ..with(ALL, at)
        };
        let mut r = Reporter::default();
        for button in [LEFT, MIDDLE] {
            assert_eq!(say(&mut r, button, 0, full((0, 0))), "");
            assert_eq!(r.ours(), 0);
            // Nor later, and the program hears nothing of a button that it was not given.
            assert_eq!(say(&mut r, button, 0, with(ALL, (1, 0))), "");
            assert_eq!(
                say(
                    &mut r,
                    button,
                    0,
                    held(Modifiers::LEFT_SHIFT, with(ALL, (2, 0)))
                ),
                ""
            );
            assert_eq!(r.ours(), 0);
            // Another one is pressed as always.
            let both = button | RIGHT;
            assert_eq!(say(&mut r, both, 0, with(CLICKS, (2, 0))), "^[<2;3;1M ");
            assert_eq!(say(&mut r, button, 0, with(CLICKS, (2, 0))), "^[<2;3;1m ");
            assert_eq!(say(&mut r, 0, 0, with(CLICKS, (2, 0))), "");
            // The next press is a new one.
            let shift = held(Modifiers::LEFT_SHIFT, with(ALL, (2, 0)));
            assert_eq!(say(&mut r, button, 0, shift), "");
            assert_eq!(r.ours(), button);
            assert_eq!(say(&mut r, 0, 0, with(CLICKS, (2, 0))), "");
        }
    }

    #[test]
    fn old_encodings() {
        let modes = |encoding| MouseModes { encoding, ..ALL };
        let plain = |encoding, code, released, at| -> Option<Vec<u8>> {
            Some(encode(encoding, code, released, at)?.as_bytes().to_vec())
        };
        let bytes = |code, released, at| plain(Encoding::Bytes, code, released, at);
        assert_eq!(bytes(0, false, (0, 0)).unwrap(), b"\x1b[M !!");
        assert_eq!(bytes(2 | CTRL, true, (222, 1)).unwrap(), b"\x1b[M3\xff\"");
        assert_eq!(bytes(0, false, (223, 0)), None);
        assert_eq!(bytes(129, true, (0, 0)).unwrap(), b"\x1b[M#!!");
        let utf8 = |at| plain(Encoding::Utf8, 0, false, at);
        assert_eq!(utf8((94, 95)).unwrap(), b"\x1b[M \x7f\xc2\x80");
        assert_eq!(utf8((2014, 0)).unwrap(), b"\x1b[M \xdf\xbf!");
        assert_eq!(utf8((2015, 0)), None);
        let longest = encode(Encoding::Sgr, 191, true, (u16::MAX, u16::MAX)).unwrap();
        assert_eq!(longest.as_bytes(), b"\x1b[<191;65536;65536m");

        // A cell that cannot be said is left out, and the button is not stuck.
        let mut r = Reporter::default();
        let far = with(modes(Encoding::Bytes), (230, 0));
        assert_eq!(say(&mut r, LEFT, 0, far), "");
        let near = with(modes(Encoding::Bytes), (0, 0));
        assert_eq!(say(&mut r, 0, 0, near), "^[M@!! ^[M#!! ");
    }

    #[test]
    fn the_wheel_as_cursor_keys() {
        let mut r = Reporter::default();
        let mut modes = MouseModes {
            wheel_keys: true,
            ..MouseModes::default()
        };
        assert_eq!(say(&mut r, 0, 1, with(modes, (0, 0))), "^[A ^[A ^[A ");
        assert_eq!(say(&mut r, LEFT, 0, with(modes, (0, 0))), "");
        modes.app_cursor = true;
        assert_eq!(say(&mut r, 0, -1, with(modes, (0, 0))), "^OB ^OB ^OB ");
        assert_eq!(say(&mut r, 0, 1, with(modes, (0, 0))), "^OA ^OA ^OA ");
        let shift = held(Modifiers::LEFT_SHIFT, with(modes, (0, 0)));
        assert_eq!(say(&mut r, 0, 1, shift), "");
        let full = Around {
            room: LONGEST - 1,
            ..with(modes, (0, 0))
        };
        assert_eq!(say(&mut r, 0, 1, full), "");
        let two = Around {
            room: LONGEST + 3,
            ..full
        };
        assert_eq!(say(&mut r, 0, 1, two), "^OA ^OA ");
        modes.tracking = Tracking::Clicks;
        modes.encoding = Encoding::Sgr;
        assert_eq!(say(&mut r, 0, 1, with(modes, (0, 0))), "^[<64;1;1M ");
    }

    #[test]
    fn a_full_queue() {
        let room = |room, at| Around {
            room,
            ..with(ALL, at)
        };
        let mut r = Reporter::default();
        assert_eq!(say(&mut r, 0, 0, room(ROOM_FOR_MOVEMENT - 1, (1, 0))), "");
        // It is told where the mouse is as soon as there is room.
        assert_eq!(
            say(&mut r, 0, 0, room(ROOM_FOR_MOVEMENT, (1, 0))),
            "^[<35;2;1M "
        );
        assert_eq!(say(&mut r, LEFT, 0, room(LONGEST, (1, 0))), "^[<0;2;1M ");
        assert_eq!(say(&mut r, 0, 0, room(0, (1, 0))), "^[<0;2;1m ");
        // A press that did not go out has no release.
        assert_eq!(say(&mut r, LEFT, 0, room(LONGEST - 1, (1, 0))), "");
        assert_eq!(say(&mut r, 0, 0, room(1000, (1, 0))), "");
        // Many notches fill what is left and no more.
        let sent = say(&mut r, 0, 100, room(LONGEST + 10, (1, 0)));
        assert_eq!(sent, "^[<64;2;1M ^[<64;2;1M ");
    }
}
