//! The harness window: a `Display` that draws cells with the packed font
//! into a pixel buffer, and a `Keyboard` that turns the window's key state
//! into USB HID key events.

use std::collections::VecDeque;

use minifb::{Key, KeyRepeat, Scale, Window, WindowOptions};
use vts_core::font::PackedFont;
use vts_core::keyboard::usage;
use vts_core::{Cell, Display, KeyEvent, Keyboard, Modifiers, Rgb};

/// Key events waiting for the main loop. Same size as on the Pi.
const KEY_QUEUE: usize = 64;

pub struct Desktop {
    window: Window,
    font: PackedFont<'static>,
    pixels: Vec<u32>,
    width: usize,
    height: usize,
    cols: u16,
    rows: u16,
    dirty: bool,
    keys: VecDeque<KeyEvent>,
    modifiers: Modifiers,
    /// Caps Lock state last passed on to the core (see `sync_caps_lock`).
    caps_lock: bool,
    /// Key events lost because the queue was full.
    pub dropped_keys: u64,
}

impl Desktop {
    pub fn new(
        title: &str,
        font: PackedFont<'static>,
        cols: u16,
        rows: u16,
        scale: Scale,
    ) -> Result<Self, minifb::Error> {
        let width = cols as usize * font.width() as usize;
        let height = rows as usize * font.height() as usize;
        let opts = WindowOptions {
            scale,
            ..WindowOptions::default()
        };
        let mut window = Window::new(title, width, height, opts)?;
        window.set_target_fps(60);
        Ok(Desktop {
            window,
            font,
            pixels: vec![0; width * height],
            width,
            height,
            cols,
            rows,
            dirty: true,
            keys: VecDeque::with_capacity(KEY_QUEUE),
            modifiers: Modifiers::default(),
            caps_lock: false,
            dropped_keys: 0,
        })
    }

    pub fn pixel_size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    pub fn is_open(&self) -> bool {
        self.window.is_open()
    }

    /// Show the latest frame (if anything changed), handle window events
    /// and collect key events. Waits until the next frame is due (60 per
    /// second), so it also paces the main loop.
    pub fn pump(&mut self) {
        if self.dirty {
            // An error here means the window is gone; is_open() reports it.
            let _ = self
                .window
                .update_with_buffer(&self.pixels, self.width, self.height);
            self.dirty = false;
        } else {
            self.window.update();
        }
        self.collect_keys();
    }

    /// minifb reports which keys went down and up since the last update,
    /// without their order. Modifier presses are applied first and modifier
    /// releases last, so Shift+A in one frame still gives "A".
    fn collect_keys(&mut self) {
        self.sync_caps_lock();
        let pressed = self.window.get_keys_pressed(KeyRepeat::No);
        let released = self.window.get_keys_released();
        let is_mod = |k: &Key| hid_usage(*k).and_then(Modifiers::bit_for).is_some();

        let mod_down = pressed.iter().filter(|k| is_mod(k));
        let other_down = pressed.iter().filter(|k| !is_mod(k));
        let other_up = released.iter().filter(|k| !is_mod(k));
        let mod_up = released.iter().filter(|k| is_mod(k));

        for k in mod_down.clone() {
            self.key(*k, true);
        }
        for k in other_down {
            self.key(*k, true);
        }
        for k in other_up {
            self.key(*k, false);
        }
        for k in mod_up {
            self.key(*k, false);
        }
    }

    /// minifb 0.29.1 reports no Caps Lock events on macOS (its
    /// `flagsChanged` handler passes on Ctrl, Shift, Alt and Cmd only, and
    /// Caps Lock sends no key-down). So read the lock state from the system
    /// and turn each change into a press and release of the Caps Lock key,
    /// as a USB keyboard on the Pi sends it. The core keeps the lock state.
    fn sync_caps_lock(&mut self) {
        // SAFETY: plain query with no pointers; any state ID is accepted.
        let flags = unsafe { CGEventSourceFlagsState(COMBINED_SESSION_STATE) };
        let on = flags & EVENT_FLAG_MASK_ALPHA_SHIFT != 0;
        if on != self.caps_lock {
            self.caps_lock = on;
            self.event(usage::CAPS_LOCK, true);
            self.event(usage::CAPS_LOCK, false);
        }
    }

    fn key(&mut self, key: Key, pressed: bool) {
        let Some(usage) = hid_usage(key) else {
            return;
        };
        self.event(usage, pressed);
    }

    fn event(&mut self, usage: u8, pressed: bool) {
        if let Some(bit) = Modifiers::bit_for(usage) {
            if pressed {
                self.modifiers.0 |= bit;
            } else {
                self.modifiers.0 &= !bit;
            }
        }
        if self.keys.len() == KEY_QUEUE {
            self.dropped_keys += 1;
            return;
        }
        self.keys.push_back(KeyEvent {
            usage,
            pressed,
            modifiers: self.modifiers,
        });
    }
}

impl Display for Desktop {
    fn size(&self) -> (u16, u16) {
        (self.cols, self.rows)
    }

    fn draw_cell(&mut self, col: u16, row: u16, cell: &Cell) {
        if col >= self.cols || row >= self.rows {
            return;
        }
        let (cw, ch) = (self.font.width() as usize, self.font.height() as usize);
        let (x0, y0) = (col as usize * cw, row as usize * ch);
        let (fg, bg) = (pixel(cell.fg), pixel(cell.bg));
        let bitmap = self.font.glyph_or_replacement(cell.ch);
        let row_bytes = self.font.bytes_per_row();
        for gy in 0..ch {
            let line = &mut self.pixels[(y0 + gy) * self.width + x0..][..cw];
            match bitmap {
                Some(b) => {
                    let bits = &b[gy * row_bytes..(gy + 1) * row_bytes];
                    for (gx, px) in line.iter_mut().enumerate() {
                        let on = bits[gx / 8] & (0x80 >> (gx % 8)) != 0;
                        *px = if on { fg } else { bg };
                    }
                }
                None => line.fill(bg),
            }
        }
        self.dirty = true;
    }

    fn present(&mut self) {
        // The frame is shown by the next pump(), which also paces the loop.
    }
}

impl Keyboard for Desktop {
    fn poll(&mut self) -> Option<KeyEvent> {
        self.keys.pop_front()
    }
}

// CoreGraphics, values from the macOS SDK headers (CGEventSource.h,
// CGEventTypes.h, IOKit's IOLLEvent.h).
/// `kCGEventSourceStateCombinedSessionState`
const COMBINED_SESSION_STATE: i32 = 0;
/// `kCGEventFlagMaskAlphaShift` (= `NX_ALPHASHIFTMASK`): Caps Lock is on.
const EVENT_FLAG_MASK_ALPHA_SHIFT: u64 = 0x0001_0000;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceFlagsState(state_id: i32) -> u64;
}

/// minifb's 0RGB pixel.
fn pixel(c: Rgb) -> u32 {
    (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32
}

/// USB HID usage for a minifb key. minifb names keys by their position on
/// a US keyboard, which is what HID usages mean too.
fn hid_usage(key: Key) -> Option<u8> {
    use Key::*;
    let k = key as u8;
    Some(match key {
        A | B | C | D | E | F | G | H | I | J | K | L | M | N | O | P | Q | R | S | T | U | V
        | W | X | Y | Z => usage::A + (k - A as u8),
        Key1 | Key2 | Key3 | Key4 | Key5 | Key6 | Key7 | Key8 | Key9 => {
            usage::KEY_1 + (k - Key1 as u8)
        }
        Key0 => usage::KEY_0,
        F1 | F2 | F3 | F4 | F5 | F6 | F7 | F8 | F9 | F10 | F11 | F12 => usage::F1 + (k - F1 as u8),
        F13 | F14 | F15 => usage::F13 + (k - F13 as u8),
        Enter => usage::ENTER,
        Escape => usage::ESCAPE,
        Backspace => usage::BACKSPACE,
        Tab => usage::TAB,
        Space => usage::SPACE,
        Minus => usage::MINUS,
        Equal => usage::EQUAL,
        LeftBracket => usage::LEFT_BRACKET,
        RightBracket => usage::RIGHT_BRACKET,
        Backslash => usage::BACKSLASH,
        Semicolon => usage::SEMICOLON,
        Apostrophe => usage::APOSTROPHE,
        Backquote => usage::GRAVE,
        Comma => usage::COMMA,
        Period => usage::PERIOD,
        Slash => usage::SLASH,
        CapsLock => usage::CAPS_LOCK,
        ScrollLock => usage::SCROLL_LOCK,
        Pause => usage::PAUSE,
        Insert => usage::INSERT,
        Home => usage::HOME,
        PageUp => usage::PAGE_UP,
        Delete => usage::DELETE,
        End => usage::END,
        PageDown => usage::PAGE_DOWN,
        Right => usage::RIGHT,
        Left => usage::LEFT,
        Down => usage::DOWN,
        Up => usage::UP,
        NumLock => usage::NUM_LOCK,
        NumPadSlash => usage::KP_SLASH,
        NumPadAsterisk => usage::KP_ASTERISK,
        NumPadMinus => usage::KP_MINUS,
        NumPadPlus => usage::KP_PLUS,
        NumPadEnter => usage::KP_ENTER,
        NumPad1 | NumPad2 | NumPad3 | NumPad4 | NumPad5 | NumPad6 | NumPad7 | NumPad8 | NumPad9 => {
            usage::KP_1 + (k - NumPad1 as u8)
        }
        NumPad0 => usage::KP_0,
        NumPadDot => usage::KP_PERIOD,
        Menu => usage::APPLICATION,
        LeftCtrl => usage::LEFT_CTRL,
        LeftShift => usage::LEFT_SHIFT,
        LeftAlt => usage::LEFT_ALT,
        LeftSuper => usage::LEFT_GUI,
        RightCtrl => usage::RIGHT_CTRL,
        RightShift => usage::RIGHT_SHIFT,
        RightAlt => usage::RIGHT_ALT,
        RightSuper => usage::RIGHT_GUI,
        Unknown | Count => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_ranges_map_in_order() {
        assert_eq!(hid_usage(Key::A), Some(0x04));
        assert_eq!(hid_usage(Key::Z), Some(0x1d));
        assert_eq!(hid_usage(Key::Key1), Some(0x1e));
        assert_eq!(hid_usage(Key::Key9), Some(0x26));
        assert_eq!(hid_usage(Key::Key0), Some(0x27));
        assert_eq!(hid_usage(Key::F12), Some(0x45));
        assert_eq!(hid_usage(Key::F13), Some(0x68));
        assert_eq!(hid_usage(Key::NumPad9), Some(0x61));
        assert_eq!(hid_usage(Key::RightSuper), Some(0xe7));
    }
}
