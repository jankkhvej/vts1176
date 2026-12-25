//! Keyboard: USB HID key events to the bytes a host expects, and local
//! autorepeat.
//!
//! Keys arrive as USB HID usage IDs (Keyboard/Keypad page 0x07, HID Usage
//! Tables 1.6), the same on the Pi and in the desktop harness. The bytes sent
//! for special keys follow xterm (ctlseqs, "PC-Style Function Keys"), which
//! is what `TERM=xterm-256color` promises the host.
//!
//! Characters come from the active [`Layout`] (US, UK, Ukrainian, Polish);
//! a configurable [`SwitchKey`] moves to the next one. On layouts with
//! AltGr, Right Alt selects the third and fourth level and is not Alt.

pub use crate::layout::Layout;
use crate::{KeyEvent, Modifiers};

/// USB HID usage IDs used by name in this crate.
#[expect(missing_docs, reason = "the names in the HID Usage Tables")]
pub mod usage {
    pub const A: u8 = 0x04;
    pub const Z: u8 = 0x1d;
    pub const KEY_1: u8 = 0x1e;
    pub const KEY_2: u8 = 0x1f;
    pub const KEY_6: u8 = 0x23;
    pub const KEY_0: u8 = 0x27;
    pub const ENTER: u8 = 0x28;
    pub const ESCAPE: u8 = 0x29;
    pub const BACKSPACE: u8 = 0x2a;
    pub const TAB: u8 = 0x2b;
    pub const SPACE: u8 = 0x2c;
    pub const MINUS: u8 = 0x2d;
    pub const EQUAL: u8 = 0x2e;
    pub const LEFT_BRACKET: u8 = 0x2f;
    pub const RIGHT_BRACKET: u8 = 0x30;
    pub const BACKSLASH: u8 = 0x31;
    pub const NON_US_HASH: u8 = 0x32;
    pub const SEMICOLON: u8 = 0x33;
    pub const APOSTROPHE: u8 = 0x34;
    pub const GRAVE: u8 = 0x35;
    pub const COMMA: u8 = 0x36;
    pub const PERIOD: u8 = 0x37;
    pub const SLASH: u8 = 0x38;
    pub const CAPS_LOCK: u8 = 0x39;
    pub const F1: u8 = 0x3a;
    pub const F3: u8 = 0x3c;
    pub const F12: u8 = 0x45;
    pub const PRINT_SCREEN: u8 = 0x46;
    pub const SCROLL_LOCK: u8 = 0x47;
    pub const PAUSE: u8 = 0x48;
    pub const INSERT: u8 = 0x49;
    pub const HOME: u8 = 0x4a;
    pub const PAGE_UP: u8 = 0x4b;
    pub const DELETE: u8 = 0x4c;
    pub const END: u8 = 0x4d;
    pub const PAGE_DOWN: u8 = 0x4e;
    pub const RIGHT: u8 = 0x4f;
    pub const LEFT: u8 = 0x50;
    pub const DOWN: u8 = 0x51;
    pub const UP: u8 = 0x52;
    pub const NUM_LOCK: u8 = 0x53;
    pub const KP_SLASH: u8 = 0x54;
    pub const KP_ASTERISK: u8 = 0x55;
    pub const KP_MINUS: u8 = 0x56;
    pub const KP_PLUS: u8 = 0x57;
    pub const KP_ENTER: u8 = 0x58;
    pub const KP_1: u8 = 0x59;
    pub const KP_9: u8 = 0x61;
    pub const KP_0: u8 = 0x62;
    pub const KP_PERIOD: u8 = 0x63;
    pub const NON_US_BACKSLASH: u8 = 0x64;
    pub const APPLICATION: u8 = 0x65;
    pub const F13: u8 = 0x68;
    pub const F24: u8 = 0x73;
    pub const LEFT_CTRL: u8 = 0xe0;
    pub const LEFT_SHIFT: u8 = 0xe1;
    pub const LEFT_ALT: u8 = 0xe2;
    pub const LEFT_GUI: u8 = 0xe3;
    pub const RIGHT_CTRL: u8 = 0xe4;
    pub const RIGHT_SHIFT: u8 = 0xe5;
    pub const RIGHT_ALT: u8 = 0xe6;
    pub const RIGHT_GUI: u8 = 0xe7;
}

impl Modifiers {
    /// Left Ctrl.
    pub const LEFT_CTRL: u8 = 1 << 0;
    /// Left Shift.
    pub const LEFT_SHIFT: u8 = 1 << 1;
    /// Left Alt.
    pub const LEFT_ALT: u8 = 1 << 2;
    /// Left GUI: the Windows or Command key.
    pub const LEFT_GUI: u8 = 1 << 3;
    /// Right Ctrl.
    pub const RIGHT_CTRL: u8 = 1 << 4;
    /// Right Shift.
    pub const RIGHT_SHIFT: u8 = 1 << 5;
    /// Right Alt, which is AltGr on some layouts.
    pub const RIGHT_ALT: u8 = 1 << 6;
    /// Right GUI.
    pub const RIGHT_GUI: u8 = 1 << 7;

    /// Either Ctrl is held.
    pub fn ctrl(self) -> bool {
        self.0 & (Self::LEFT_CTRL | Self::RIGHT_CTRL) != 0
    }

    /// Either Shift is held.
    pub fn shift(self) -> bool {
        self.0 & (Self::LEFT_SHIFT | Self::RIGHT_SHIFT) != 0
    }

    /// Either Alt is held, AltGr included.
    pub fn alt(self) -> bool {
        self.0 & (Self::LEFT_ALT | Self::RIGHT_ALT) != 0
    }

    /// Either GUI is held.
    pub fn gui(self) -> bool {
        self.0 & (Self::LEFT_GUI | Self::RIGHT_GUI) != 0
    }

    /// The modifier bit a modifier key's usage stands for, if it is one.
    pub fn bit_for(usage: u8) -> Option<u8> {
        match usage {
            usage::LEFT_CTRL..=usage::RIGHT_GUI => Some(1 << (usage - usage::LEFT_CTRL)),
            _ => None,
        }
    }

    /// xterm's modifier parameter: 1 + Shift (1) + Alt (2) + Control (4).
    /// 1 means no modifier and is never sent.
    fn xterm_param(self) -> u8 {
        1 + u8::from(self.shift()) + 2 * u8::from(self.alt()) + 4 * u8::from(self.ctrl())
    }
}

/// The key that switches to the next layout. It works locally and never
/// reaches the host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SwitchKey {
    /// GUI (Windows or Command key) + Space, as on macOS: a tap goes back
    /// to the layout used before; with GUI held, each Space moves on
    /// through the list, and letting GUI go picks the layout.
    #[default]
    GuiSpace,
    /// Ctrl and Shift pressed together and released with no other key.
    CtrlShift,
    /// Alt and Shift pressed together and released with no other key.
    AltShift,
    /// Caps Lock; Shift+Caps Lock is then Caps Lock.
    CapsLock,
}

impl SwitchKey {
    /// The choices the setup menu offers.
    pub const ALL: [SwitchKey; 4] = [
        SwitchKey::GuiSpace,
        SwitchKey::CtrlShift,
        SwitchKey::AltShift,
        SwitchKey::CapsLock,
    ];

    /// Name in the configuration file.
    pub fn code(self) -> &'static str {
        match self {
            SwitchKey::GuiSpace => "gui-space",
            SwitchKey::CtrlShift => "ctrl-shift",
            SwitchKey::AltShift => "alt-shift",
            SwitchKey::CapsLock => "caps-lock",
        }
    }

    /// The key with this name in the configuration file.
    pub fn from_code(code: &str) -> Option<SwitchKey> {
        SwitchKey::ALL.into_iter().find(|k| k.code() == code)
    }
}

/// Most layouts the switch key cycles through.
pub const MAX_LAYOUTS: usize = Layout::ALL.len();

/// Terminal modes that change what keys send, set by the host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyModes {
    /// DECCKM: cursor keys (and Home/End) send SS3 instead of CSI.
    pub app_cursor: bool,
    /// LNM: Return sends CR LF instead of CR.
    pub newline: bool,
}

/// Bytes for one key press. Long enough for the longest sequence we send
/// (`ESC [ 2 4 ; 8 ~` is 7 bytes, a 4-byte UTF-8 character with an ESC
/// prefix is 5).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyBytes {
    buf: [u8; 8],
    len: u8,
}

impl KeyBytes {
    /// What to send.
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len as usize]
    }

    /// The key sends nothing.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn push(&mut self, b: u8) {
        // Every sequence built below fits; a longer one would be a bug.
        self.buf[self.len as usize] = b;
        self.len += 1;
    }

    fn push_str(&mut self, s: &[u8]) {
        for &b in s {
            self.push(b);
        }
    }

    fn push_char(&mut self, ch: char) {
        let mut utf8 = [0; 4];
        self.push_str(ch.encode_utf8(&mut utf8).as_bytes());
    }

    fn push_decimal(&mut self, n: u8) {
        if n >= 10 {
            self.push(b'0' + n / 10);
        }
        self.push(b'0' + n % 10);
    }
}

const ESC: u8 = 0x1b;

/// Turns key events into bytes for the host. Holds the keyboard state that
/// outlives a single event: Caps Lock, the active layout, the layouts used
/// before it, and a switch that is under way.
#[derive(Clone, Copy, Debug)]
pub struct KeyEncoder {
    layouts: [Layout; MAX_LAYOUTS],
    count: usize,
    active: usize,
    /// Places in `layouts`, the last used first (so `recent[0]` is active).
    recent: [u8; MAX_LAYOUTS],
    /// GUI is held after GUI+Space: the place in `recent` it would pick.
    choice: Option<usize>,
    /// What switches layouts.
    pub switch: SwitchKey,
    /// Caps Lock is on.
    pub caps_lock: bool,
    /// Ctrl+Shift or Alt+Shift is held and nothing else was pressed.
    chord: bool,
    /// The key that was pressed as the switch key (Space of GUI+Space, Caps
    /// Lock, or the Escape that called a switch off) and is still held. Its repeats send nothing, even after
    /// the modifier is let go.
    switch_held: Option<u8>,
}

impl Default for KeyEncoder {
    fn default() -> Self {
        KeyEncoder::single(Layout::Us)
    }
}

impl KeyEncoder {
    /// An encoder that switches between `layouts` (the first is active;
    /// duplicates and more than [`MAX_LAYOUTS`] are ignored, and an empty
    /// list means US).
    pub fn new(layouts: &[Layout], switch: SwitchKey) -> Self {
        let mut list = [Layout::Us; MAX_LAYOUTS];
        let mut count = 0;
        for &l in layouts {
            if count < MAX_LAYOUTS && !list[..count].contains(&l) {
                list[count] = l;
                count += 1;
            }
        }
        KeyEncoder {
            layouts: list,
            count: count.max(1),
            active: 0,
            recent: core::array::from_fn(|i| i as u8),
            choice: None,
            switch,
            caps_lock: false,
            chord: false,
            switch_held: None,
        }
    }

    /// Other layouts or another switch key. The active layout stays if it is in the list.
    pub fn set_layouts(&mut self, layouts: &[Layout], switch: SwitchKey) {
        let mut new = KeyEncoder::new(layouts, switch);
        new.caps_lock = self.caps_lock;
        if let Some(at) = new.layouts().iter().position(|l| *l == self.layout()) {
            new.activate(at);
        }
        *self = new;
    }

    /// An encoder with one layout and the default switch key.
    pub fn single(layout: Layout) -> Self {
        KeyEncoder::new(&[layout], SwitchKey::default())
    }

    /// The active layout.
    pub fn layout(&self) -> Layout {
        self.layouts[self.active]
    }

    /// The layouts the switch key cycles through.
    pub fn layouts(&self) -> &[Layout] {
        &self.layouts[..self.count]
    }

    /// The switch under way: the layouts to choose from, the last used
    /// first, and which of them letting GUI go would pick.
    pub fn choosing(&self) -> Option<(impl Iterator<Item = Layout> + '_, usize)> {
        let list = self.recent[..self.count].iter();
        self.choice
            .map(|at| (list.map(|&i| self.layouts[usize::from(i)]), at))
    }

    fn activate(&mut self, layout: usize) {
        self.active = layout;
        if let Some(at) = self.recent.iter().position(|&i| usize::from(i) == layout) {
            self.recent[..=at].rotate_right(1);
        }
    }

    fn next_layout(&mut self) {
        self.activate((self.active + 1) % self.count);
    }

    /// GUI+Space: move on through the list, or back with Shift.
    fn choose_next(&mut self, back: bool) {
        let step = if back { self.count - 1 } else { 1 };
        self.choice = Some((self.choice.unwrap_or(0) + step) % self.count);
    }

    /// End a switch under way with the layout it has reached.
    fn choose(&mut self) {
        if let Some(at) = self.choice.take() {
            self.activate(usize::from(self.recent[at]));
        }
    }

    /// Whether `ev` is (part of) the switch key. Switches when it
    /// completes; such events send nothing to the host.
    fn switch_key(&mut self, ev: &KeyEvent) -> bool {
        if self.switch_held == Some(ev.usage) {
            self.switch_held = None;
            if !ev.pressed {
                // Release of the key that switched: swallowed like its press.
                return true;
            }
            // A fresh press means the release was missed (keyboard
            // unplugged): handle it as a new key.
        }
        let m = ev.modifiers;
        let pair = match self.switch {
            SwitchKey::GuiSpace => {
                let key = ev.usage == usage::SPACE && m.gui();
                if key && ev.pressed {
                    self.switch_held = Some(ev.usage);
                    self.choose_next(m.shift());
                    return true;
                }
                if self.choice.is_some() && ev.pressed && ev.usage == usage::ESCAPE {
                    self.switch_held = Some(ev.usage);
                    self.choice = None;
                    return true;
                }
                // Typing before GUI is up already means the new layout.
                let typing = ev.pressed && Modifiers::bit_for(ev.usage).is_none();
                if !m.gui() || typing {
                    self.choose();
                }
                return key;
            }
            SwitchKey::CapsLock => {
                let key = ev.usage == usage::CAPS_LOCK && !m.shift();
                if key && ev.pressed {
                    self.switch_held = Some(ev.usage);
                    self.next_layout();
                }
                return key;
            }
            SwitchKey::CtrlShift => m.ctrl() && m.shift() && !m.alt() && !m.gui(),
            SwitchKey::AltShift => {
                m.0 & Modifiers::LEFT_ALT != 0 && m.shift() && !m.ctrl() && !m.gui()
            }
        };
        if Modifiers::bit_for(ev.usage).is_none() {
            // Any other key cancels the chord (Ctrl+Shift+C is a shortcut).
            self.chord = false;
            return false;
        }
        if ev.pressed {
            self.chord = pair;
        } else if self.chord {
            self.chord = false;
            self.next_layout();
        }
        false
    }

    /// Bytes for an autorepeat of `ev`. Like [`encode`](Self::encode),
    /// but a held switch key neither keeps switching nor types, even if
    /// its modifier was let go first.
    pub fn encode_repeat(&mut self, ev: &KeyEvent, modes: KeyModes) -> KeyBytes {
        if self.switch_held == Some(ev.usage) {
            return KeyBytes::default();
        }
        let switch = match self.switch {
            SwitchKey::GuiSpace => ev.usage == usage::SPACE && ev.modifiers.gui(),
            SwitchKey::CapsLock => ev.usage == usage::CAPS_LOCK,
            SwitchKey::CtrlShift | SwitchKey::AltShift => false,
        };
        if switch {
            KeyBytes::default()
        } else {
            self.encode(ev, modes)
        }
    }

    /// Modifiers as the host sees them: on layouts with AltGr, Right Alt
    /// is not Alt.
    pub fn host_modifiers(&self, m: Modifiers) -> Modifiers {
        if self.layout().has_altgr() {
            Modifiers(m.0 & !Modifiers::RIGHT_ALT)
        } else {
            m
        }
    }

    /// Bytes to send for `ev`. Releases, modifier keys and keys with no
    /// meaning for the host give an empty result.
    pub fn encode(&mut self, ev: &KeyEvent, modes: KeyModes) -> KeyBytes {
        let mut out = KeyBytes::default();
        if self.switch_key(ev) || !ev.pressed {
            return out;
        }
        let altgr = self.layout().has_altgr() && ev.modifiers.0 & Modifiers::RIGHT_ALT != 0;
        let m = self.host_modifiers(ev.modifiers);
        match ev.usage {
            usage::CAPS_LOCK => self.caps_lock = !self.caps_lock,
            usage::ENTER | usage::KP_ENTER => {
                alt_prefixed(&mut out, m, b'\r');
                if modes.newline {
                    out.push_str(b"\n");
                }
            }
            usage::ESCAPE => alt_prefixed(&mut out, m, ESC),
            usage::BACKSPACE => alt_prefixed(&mut out, m, 0x7f),
            usage::TAB if m.shift() => out.push_str(b"\x1b[Z"),
            usage::TAB => alt_prefixed(&mut out, m, b'\t'),
            usage::UP => cursor_key(&mut out, m, modes, b'A'),
            usage::DOWN => cursor_key(&mut out, m, modes, b'B'),
            usage::RIGHT => cursor_key(&mut out, m, modes, b'C'),
            usage::LEFT => cursor_key(&mut out, m, modes, b'D'),
            usage::HOME => cursor_key(&mut out, m, modes, b'H'),
            usage::END => cursor_key(&mut out, m, modes, b'F'),
            usage::INSERT => tilde_key(&mut out, m, 2),
            usage::DELETE => tilde_key(&mut out, m, 3),
            usage::PAGE_UP => tilde_key(&mut out, m, 5),
            usage::PAGE_DOWN => tilde_key(&mut out, m, 6),
            usage::F1..=usage::F12 => function_key(&mut out, m, ev.usage - usage::F1 + 1),
            _ => {
                if let Some(ch) = self.character(ev.usage, m, altgr) {
                    printable(&mut out, m, ch, us_character(ev.usage, m));
                }
            }
        }
        out
    }

    /// The character a key produces in the active layout, or `None` for
    /// keys that do not produce one. AltGr on a key without AltGr levels
    /// is ignored, as in xkb. Caps Lock acts like Shift on letters:
    /// pairs whose shifted character is the upper case of the plain one,
    /// on either AltGr level.
    fn character(&self, key: u8, m: Modifiers, altgr: bool) -> Option<char> {
        if key == usage::KP_PERIOD {
            return Some(self.layout().keypad_decimal());
        }
        if let Some(ch) = keypad_character(key) {
            return Some(ch);
        }
        let layout = self.layout();
        let levels = layout.levels(key);
        let (plain, shifted) = if altgr && layout.has_altgr_levels(key) {
            (levels[2], levels[3])
        } else {
            (levels[0], levels[1])
        };
        let is_letter = match (plain, shifted) {
            (Some(p), Some(s)) => p.is_lowercase() && p.to_uppercase().eq(core::iter::once(s)),
            _ => false,
        };
        let upper = m.shift() != (self.caps_lock && is_letter);
        if upper { shifted } else { plain }
    }
}

/// The character a key gives on the US layout, for Ctrl and Alt
/// combinations on layouts whose character is not ASCII (Ctrl+С on the
/// Ukrainian layout is Ctrl+C).
fn us_character(key: u8, m: Modifiers) -> Option<char> {
    let levels = Layout::Us.levels(key);
    if m.shift() { levels[1] } else { levels[0] }
}

/// `ESC` first when Alt is held (xterm's "meta sends escape"), then `b`.
fn alt_prefixed(out: &mut KeyBytes, m: Modifiers, b: u8) {
    if m.alt() {
        out.push(ESC);
    }
    out.push(b);
}

/// A printable character, turned into a control code when Ctrl is held.
/// With Ctrl or Alt, a non-ASCII character is replaced by the key's US
/// character (`us`), so shortcuts work on any layout.
fn printable(out: &mut KeyBytes, m: Modifiers, ch: char, us: Option<char>) {
    let ch = match us {
        Some(us) if (m.ctrl() || m.alt()) && !ch.is_ascii() => us,
        _ => ch,
    };
    if m.alt() {
        out.push(ESC);
    }
    match (m.ctrl(), control_code(ch)) {
        (true, Some(code)) => out.push(code),
        _ => out.push_char(ch),
    }
}

/// The C0 control code Ctrl+`ch` sends: the ASCII rule (`@` to `_` and
/// the letters, masked to their low five bits), plus Ctrl+Space as NUL.
/// Other characters are sent unchanged.
fn control_code(ch: char) -> Option<u8> {
    match ch {
        '@'..='_' | 'a'..='z' => Some(ch as u8 & 0x1f),
        ' ' => Some(0x00),
        _ => None,
    }
}

/// Arrows, Home and End: `CSI x`, `SS3 x` in DECCKM, `CSI 1 ; m x` with
/// modifiers.
fn cursor_key(out: &mut KeyBytes, m: Modifiers, modes: KeyModes, final_byte: u8) {
    let param = m.xterm_param();
    if param > 1 {
        out.push_str(b"\x1b[1;");
        out.push_decimal(param);
    } else if modes.app_cursor {
        out.push_str(b"\x1bO");
    } else {
        out.push_str(b"\x1b[");
    }
    out.push(final_byte);
}

/// Editing keys and F5 and up: `CSI n ~`, or `CSI n ; m ~`.
fn tilde_key(out: &mut KeyBytes, m: Modifiers, n: u8) {
    out.push_str(b"\x1b[");
    out.push_decimal(n);
    let param = m.xterm_param();
    if param > 1 {
        out.push(b';');
        out.push_decimal(param);
    }
    out.push(b'~');
}

/// F1 to F12. F1-F4 send `SS3 P..S` (`CSI 1 ; m P..S` with modifiers); the
/// rest `CSI n ~` with xterm's numbering, which skips 16 and 22.
fn function_key(out: &mut KeyBytes, m: Modifiers, f: u8) {
    if f <= 4 {
        let final_byte = b'P' + f - 1;
        let param = m.xterm_param();
        if param > 1 {
            out.push_str(b"\x1b[1;");
            out.push_decimal(param);
        } else {
            out.push_str(b"\x1bO");
        }
        out.push(final_byte);
    } else {
        const CODES: [u8; 8] = [15, 17, 18, 19, 20, 21, 23, 24];
        tilde_key(out, m, CODES[(f - 5) as usize]);
    }
}

/// Numeric keypad with Num Lock on (application keypad mode comes later).
fn keypad_character(key: u8) -> Option<char> {
    Some(match key {
        usage::KP_SLASH => '/',
        usage::KP_ASTERISK => '*',
        usage::KP_MINUS => '-',
        usage::KP_PLUS => '+',
        usage::KP_1..=usage::KP_9 => (b'1' + key - usage::KP_1) as char,
        usage::KP_0 => '0',
        _ => return None,
    })
}

/// Whether this is the setup key: Print Screen (F13 on Apple keyboards), or Ctrl+Shift+F3
/// if that is turned on. It is for the terminal and not for the host.
pub fn is_setup_key(ev: &KeyEvent, ctrl_shift_f3: bool) -> bool {
    let m = ev.modifiers;
    let f3 = ctrl_shift_f3 && m.ctrl() && m.shift() && !m.alt() && !m.gui();
    match ev.usage {
        usage::PRINT_SCREEN | usage::F13 => ev.pressed,
        usage::F3 => ev.pressed && f3,
        _ => false,
    }
}

/// Whether this is the paste key, Shift+Insert as in xterm. It is for the terminal and not for
/// the host.
pub fn is_paste_key(ev: &KeyEvent) -> bool {
    let m = ev.modifiers;
    ev.pressed && ev.usage == usage::INSERT && m.shift() && !m.ctrl() && !m.alt() && !m.gui()
}

/// Whether this is the key for copy mode, Ctrl+Shift+Space as in Alacritty. It is for the
/// terminal and not for the host.
pub fn is_copy_key(ev: &KeyEvent) -> bool {
    let m = ev.modifiers;
    ev.pressed && ev.usage == usage::SPACE && m.ctrl() && m.shift() && !m.alt() && !m.gui()
}

/// Delay before a held key starts repeating.
pub const REPEAT_DELAY_US: u64 = 500_000;
/// Time between repeats: 30 per second, the cap from the robustness rules.
pub const REPEAT_INTERVAL_US: u64 = 33_334;

/// Local autorepeat. USB keyboards report only presses and releases, so
/// repeats are generated here from the system timer.
#[derive(Clone, Copy, Debug, Default)]
pub struct Autorepeat {
    held: Option<KeyEvent>,
    next_us: u64,
}

impl Autorepeat {
    /// Track a real key event. A press of a repeatable key starts (or
    /// takes over) the repeat; releasing that key stops it. Modifier
    /// changes are carried into later repeats.
    pub fn on_event(&mut self, ev: &KeyEvent, now_us: u64) {
        if let Some(held) = &mut self.held {
            held.modifiers = ev.modifiers;
            if !ev.pressed && ev.usage == held.usage {
                self.held = None;
            }
        }
        if ev.pressed && repeats(ev.usage) {
            self.held = Some(*ev);
            self.next_us = now_us + REPEAT_DELAY_US;
        }
    }

    /// The next repeat, if one is due. Returns at most one event per call
    /// and drops repeats that were missed, so a slow caller never gets a
    /// burst.
    pub fn poll(&mut self, now_us: u64) -> Option<KeyEvent> {
        let held = self.held?;
        if now_us < self.next_us {
            return None;
        }
        self.next_us = now_us + REPEAT_INTERVAL_US;
        Some(held)
    }

    /// Forget the held key (for example when the keyboard goes away).
    pub fn stop(&mut self) {
        self.held = None;
    }
}

/// Keys that repeat when held. Modifiers, locks and keys handled locally
/// (Print Screen, F13 and up) do not.
fn repeats(key: u8) -> bool {
    !matches!(
        key,
        usage::CAPS_LOCK
            | usage::NUM_LOCK
            | usage::SCROLL_LOCK
            | usage::PRINT_SCREEN
            | usage::PAUSE
            | usage::F13..=usage::F24
            | usage::LEFT_CTRL..=usage::RIGHT_GUI
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(key: u8, mods: u8) -> KeyEvent {
        KeyEvent {
            usage: key,
            pressed: true,
            modifiers: Modifiers(mods),
        }
    }

    fn enc(key: u8, mods: u8) -> KeyBytes {
        KeyEncoder::single(Layout::Us).encode(&press(key, mods), KeyModes::default())
    }

    const SHIFT: u8 = Modifiers::LEFT_SHIFT;
    const CTRL: u8 = Modifiers::LEFT_CTRL;
    const ALT: u8 = Modifiers::LEFT_ALT;

    #[test]
    fn letters_digits_and_shift() {
        assert_eq!(enc(usage::A, 0).as_bytes(), b"a");
        assert_eq!(enc(usage::Z, SHIFT).as_bytes(), b"Z");
        assert_eq!(enc(usage::KEY_1, SHIFT).as_bytes(), b"!");
        assert_eq!(enc(usage::KEY_0, 0).as_bytes(), b"0");
        assert_eq!(enc(usage::GRAVE, SHIFT).as_bytes(), b"~");
        let keypad = [
            (usage::KP_SLASH, "/"),
            (usage::KP_ASTERISK, "*"),
            (usage::KP_MINUS, "-"),
            (usage::KP_PLUS, "+"),
            (usage::KP_1, "1"),
            (usage::KP_1 + 4, "5"),
            (usage::KP_9, "9"),
            (usage::KP_0, "0"),
            (usage::KP_PERIOD, "."),
        ];
        for (key, text) in keypad {
            assert_eq!(enc(key, 0).as_bytes(), text.as_bytes());
        }
    }

    #[test]
    fn caps_lock_affects_letters_only() {
        let mut e = KeyEncoder::single(Layout::Us);
        let m = KeyModes::default();
        e.encode(&press(usage::CAPS_LOCK, 0), m);
        assert_eq!(e.encode(&press(usage::A, 0), m).as_bytes(), b"A");
        assert_eq!(e.encode(&press(usage::A, SHIFT), m).as_bytes(), b"a");
        assert_eq!(e.encode(&press(usage::KEY_1, 0), m).as_bytes(), b"1");
    }

    #[test]
    fn control_and_alt() {
        assert_eq!(enc(usage::A + 2, CTRL).as_bytes(), b"\x03");
        assert_eq!(enc(usage::SPACE, CTRL).as_bytes(), b"\x00");
        assert_eq!(enc(usage::LEFT_BRACKET, CTRL).as_bytes(), b"\x1b");
        assert_eq!(enc(usage::A + 1, ALT).as_bytes(), b"\x1bb");
        assert_eq!(enc(usage::BACKSPACE, 0).as_bytes(), b"\x7f");
        assert_eq!(enc(usage::ENTER, 0).as_bytes(), b"\r");
        assert_eq!(enc(usage::ESCAPE, 0).as_bytes(), b"\x1b");
        assert_eq!(enc(usage::TAB, 0).as_bytes(), b"\t");
        assert_eq!(enc(usage::TAB, SHIFT).as_bytes(), b"\x1b[Z");
    }

    #[test]
    fn cursor_keys_follow_decckm_and_modifiers() {
        assert_eq!(enc(usage::UP, 0).as_bytes(), b"\x1b[A");
        assert_eq!(enc(usage::DOWN, 0).as_bytes(), b"\x1b[B");
        let app = KeyModes {
            app_cursor: true,
            ..KeyModes::default()
        };
        let mut e = KeyEncoder::single(Layout::Us);
        assert_eq!(e.encode(&press(usage::LEFT, 0), app).as_bytes(), b"\x1bOD");
        assert_eq!(e.encode(&press(usage::HOME, 0), app).as_bytes(), b"\x1bOH");
        assert_eq!(enc(usage::RIGHT, CTRL).as_bytes(), b"\x1b[1;5C");
        assert_eq!(enc(usage::END, SHIFT | ALT).as_bytes(), b"\x1b[1;4F");
    }

    #[test]
    fn return_follows_newline_mode() {
        let newline = KeyModes {
            newline: true,
            ..KeyModes::default()
        };
        let mut e = KeyEncoder::single(Layout::Us);
        for key in [usage::ENTER, usage::KP_ENTER] {
            assert_eq!(enc(key, 0).as_bytes(), b"\r");
            assert_eq!(e.encode(&press(key, 0), newline).as_bytes(), b"\r\n");
            assert_eq!(e.encode(&press(key, ALT), newline).as_bytes(), b"\x1b\r\n");
        }
    }

    #[test]
    fn function_and_editing_keys() {
        assert_eq!(enc(usage::F1, 0).as_bytes(), b"\x1bOP");
        assert_eq!(enc(usage::F1 + 3, CTRL).as_bytes(), b"\x1b[1;5S");
        assert_eq!(enc(usage::F1 + 4, 0).as_bytes(), b"\x1b[15~");
        assert_eq!(enc(usage::F1 + 4, SHIFT).as_bytes(), b"\x1b[15;2~");
        assert_eq!(
            enc(usage::F12, SHIFT | ALT | CTRL).as_bytes(),
            b"\x1b[24;8~"
        );
        assert_eq!(enc(usage::INSERT, 0).as_bytes(), b"\x1b[2~");
        assert_eq!(enc(usage::DELETE, 0).as_bytes(), b"\x1b[3~");
        assert_eq!(enc(usage::PAGE_UP, 0).as_bytes(), b"\x1b[5~");
        assert_eq!(enc(usage::PAGE_DOWN, 0).as_bytes(), b"\x1b[6~");
    }

    #[test]
    fn releases_and_local_keys_send_nothing() {
        let mut e = KeyEncoder::single(Layout::Us);
        let release = KeyEvent {
            pressed: false,
            ..press(usage::A, 0)
        };
        assert!(e.encode(&release, KeyModes::default()).is_empty());
        assert!(enc(usage::PRINT_SCREEN, 0).is_empty());
        assert!(enc(usage::F13, 0).is_empty());
        assert!(enc(usage::LEFT_SHIFT, SHIFT).is_empty());
    }

    const RALT: u8 = Modifiers::RIGHT_ALT;
    const GUI: u8 = Modifiers::LEFT_GUI;

    fn release(key: u8, mods: u8) -> KeyEvent {
        KeyEvent {
            pressed: false,
            ..press(key, mods)
        }
    }

    fn typed(e: &mut KeyEncoder, key: u8, mods: u8) -> alloc::string::String {
        let b = e.encode(&press(key, mods), KeyModes::default());
        alloc::string::String::from_utf8(b.as_bytes().to_vec()).unwrap()
    }

    fn letter(c: u8) -> u8 {
        usage::A + (c - b'a')
    }

    #[test]
    fn layouts_give_their_characters() {
        let mut pl = KeyEncoder::single(Layout::Polish);
        assert_eq!(typed(&mut pl, letter(b'a'), RALT), "ą");
        assert_eq!(typed(&mut pl, letter(b'a'), RALT | SHIFT), "Ą");
        assert_eq!(typed(&mut pl, letter(b'l'), RALT), "ł");
        assert_eq!(typed(&mut pl, usage::KP_PERIOD, 0), ",");
        let mut uk = KeyEncoder::single(Layout::Uk);
        assert_eq!(typed(&mut uk, usage::KEY_2 + 1, SHIFT), "£");
        assert_eq!(typed(&mut uk, usage::NON_US_BACKSLASH, 0), "\\");
        let mut ua = KeyEncoder::single(Layout::Ukrainian);
        assert_eq!(typed(&mut ua, letter(b'q'), 0), "й");
        assert_eq!(typed(&mut ua, letter(b'u'), RALT), "ґ");
        assert_eq!(typed(&mut ua, usage::BACKSLASH, SHIFT), "Ґ");
        assert_eq!(typed(&mut ua, usage::KP_PERIOD, 0), ".");
    }

    #[test]
    fn caps_lock_on_every_layout_and_level() {
        let mut ua = KeyEncoder::single(Layout::Ukrainian);
        ua.caps_lock = true;
        assert_eq!(typed(&mut ua, letter(b'f'), 0), "А");
        assert_eq!(typed(&mut ua, letter(b'f'), SHIFT), "а");
        // Not a letter: Caps Lock does nothing.
        assert_eq!(typed(&mut ua, usage::KEY_2 + 1, 0), "3");
        assert_eq!(typed(&mut ua, usage::SLASH, 0), ".");
        let mut pl = KeyEncoder::single(Layout::Polish);
        pl.caps_lock = true;
        assert_eq!(typed(&mut pl, letter(b'z'), RALT), "Ż");
    }

    #[test]
    fn ctrl_and_alt_use_us_positions_on_cyrillic() {
        let mut ua = KeyEncoder::single(Layout::Ukrainian);
        assert_eq!(typed(&mut ua, letter(b'c'), CTRL), "\x03");
        assert_eq!(typed(&mut ua, letter(b'b'), ALT), "\x1bb");
        assert_eq!(typed(&mut ua, usage::COMMA, ALT), "\x1b,");
        // AltGr is not Alt: no ESC prefix, and arrows are plain.
        let mut pl = KeyEncoder::single(Layout::Polish);
        assert_eq!(typed(&mut pl, letter(b'e'), RALT), "ę");
        assert_eq!(typed(&mut pl, usage::UP, RALT), "\x1b[A");
        // On US, Right Alt is Alt.
        let mut us = KeyEncoder::single(Layout::Us);
        assert_eq!(typed(&mut us, letter(b'e'), RALT), "\x1be");
    }

    /// GUI down, `spaces` times Space, GUI up.
    fn switch(e: &mut KeyEncoder, spaces: usize) {
        let m = KeyModes::default();
        assert!(e.encode(&press(usage::LEFT_GUI, GUI), m).is_empty());
        for _ in 0..spaces {
            assert_eq!(typed(e, usage::SPACE, GUI), "");
            assert!(e.encode(&release(usage::SPACE, GUI), m).is_empty());
        }
        assert!(e.encode(&release(usage::LEFT_GUI, 0), m).is_empty());
        assert!(e.choosing().is_none());
    }

    #[test]
    fn a_tap_of_gui_space_goes_back_and_forth() {
        let mut e = KeyEncoder::new(&Layout::ALL, SwitchKey::GuiSpace);
        switch(&mut e, 3);
        assert_eq!(e.layout(), Layout::Polish);
        for _ in 0..2 {
            switch(&mut e, 1);
            assert_eq!(e.layout(), Layout::Us);
            switch(&mut e, 1);
            assert_eq!(e.layout(), Layout::Polish);
        }
        // Now Polish, US, UK, Ukrainian.
        switch(&mut e, 3);
        assert_eq!(e.layout(), Layout::Ukrainian);
        switch(&mut e, 1);
        assert_eq!(e.layout(), Layout::Polish);
        // All the way round changes nothing.
        switch(&mut e, 4);
        assert_eq!(e.layout(), Layout::Polish);
        switch(&mut e, 1);
        assert_eq!(e.layout(), Layout::Ukrainian);
        assert_eq!(e.layouts(), Layout::ALL);
        assert_eq!(typed(&mut e, usage::SPACE, 0), " ");
    }

    #[test]
    fn the_layout_changes_when_gui_goes_up() {
        let mut e = KeyEncoder::new(&Layout::ALL, SwitchKey::GuiSpace);
        let at = |e: &KeyEncoder| e.choosing().map(|(_, at)| at);
        typed(&mut e, usage::SPACE, GUI);
        assert_eq!((e.layout(), at(&e)), (Layout::Us, Some(1)));
        assert!(e.choosing().unwrap().0.eq(Layout::ALL));
        // A held Space does not move on.
        let repeat = e.encode_repeat(&press(usage::SPACE, GUI), KeyModes::default());
        assert!(repeat.is_empty());
        assert_eq!(at(&e), Some(1));
        // Shift goes back, past the start to the end.
        for want in [0, 3] {
            e.encode(&release(usage::SPACE, GUI), KeyModes::default());
            typed(&mut e, usage::SPACE, GUI | SHIFT);
            assert_eq!(at(&e), Some(want));
        }
        // One of two GUI keys up: still choosing.
        e.encode(&release(usage::RIGHT_GUI, GUI), KeyModes::default());
        assert_eq!(e.layout(), Layout::Us);
        e.encode(&release(usage::LEFT_GUI, 0), KeyModes::default());
        assert_eq!((e.layout(), at(&e)), (Layout::Polish, None));
    }

    #[test]
    fn typing_ends_a_switch_and_escape_calls_it_off() {
        let mut e = KeyEncoder::new(&[Layout::Us, Layout::Ukrainian], SwitchKey::GuiSpace);
        typed(&mut e, usage::SPACE, GUI);
        assert_eq!(typed(&mut e, letter(b'q'), GUI), "й");
        assert_eq!(e.layout(), Layout::Ukrainian);
        typed(&mut e, usage::SPACE, GUI);
        assert_eq!(typed(&mut e, usage::ESCAPE, GUI), "");
        let held = e.encode_repeat(&press(usage::ESCAPE, 0), KeyModes::default());
        assert!(held.is_empty());
        e.encode(&release(usage::ESCAPE, GUI), KeyModes::default());
        e.encode(&release(usage::LEFT_GUI, 0), KeyModes::default());
        assert_eq!(e.layout(), Layout::Ukrainian);
        assert_eq!(typed(&mut e, usage::ESCAPE, 0), "\x1b");
        // With one layout there is nothing to change.
        let mut one = KeyEncoder::single(Layout::Polish);
        switch(&mut one, 1);
        assert_eq!(one.layout(), Layout::Polish);
    }

    #[test]
    fn other_switch_keys_go_round() {
        let mut e = KeyEncoder::new(&Layout::ALL, SwitchKey::CapsLock);
        for want in [Layout::Uk, Layout::Ukrainian, Layout::Polish, Layout::Us] {
            typed(&mut e, usage::CAPS_LOCK, 0);
            e.encode(&release(usage::CAPS_LOCK, 0), KeyModes::default());
            assert_eq!(e.layout(), want);
        }
    }

    #[test]
    fn held_switch_space_does_not_type_after_gui_is_released() {
        let mut e = KeyEncoder::new(&[Layout::Us, Layout::Uk], SwitchKey::GuiSpace);
        let mut repeat = Autorepeat::default();
        fn feed(e: &mut KeyEncoder, r: &mut Autorepeat, ev: KeyEvent, t: u64) -> KeyBytes {
            r.on_event(&ev, t);
            e.encode(&ev, KeyModes::default())
        }
        let r = &mut repeat;
        assert!(feed(&mut e, r, press(usage::LEFT_GUI, GUI), 0).is_empty());
        assert!(feed(&mut e, r, press(usage::SPACE, GUI), 0).is_empty());
        // GUI goes up first; Space stays down past the repeat delay.
        assert!(feed(&mut e, r, release(usage::LEFT_GUI, 0), 10).is_empty());
        assert_eq!(e.layout(), Layout::Uk);
        let held = r.poll(REPEAT_DELAY_US + 1).expect("space repeats");
        assert!(!held.modifiers.gui());
        assert!(e.encode_repeat(&held, KeyModes::default()).is_empty());
        assert!(feed(&mut e, r, release(usage::SPACE, 0), REPEAT_DELAY_US + 2).is_empty());
        assert_eq!(e.layout(), Layout::Uk);
        // The next Space types again.
        assert_eq!(typed(&mut e, usage::SPACE, 0), " ");
    }

    #[test]
    fn missed_release_of_the_switch_key_loses_no_press() {
        let mut e = KeyEncoder::new(&[Layout::Us, Layout::Uk], SwitchKey::GuiSpace);
        typed(&mut e, usage::SPACE, GUI);
        // No release (keyboard unplugged), then a plain Space.
        assert_eq!(typed(&mut e, usage::SPACE, 0), " ");
        let mut caps = KeyEncoder::new(&[Layout::Us, Layout::Uk], SwitchKey::CapsLock);
        typed(&mut caps, usage::CAPS_LOCK, 0);
        assert_eq!(caps.layout(), Layout::Uk);
        typed(&mut caps, usage::CAPS_LOCK, 0);
        assert_eq!(caps.layout(), Layout::Us);
    }

    #[test]
    fn altgr_on_two_level_keys_gives_the_plain_character() {
        let mut ua = KeyEncoder::single(Layout::Ukrainian);
        assert_eq!(typed(&mut ua, letter(b'i'), RALT), "ш");
        assert_eq!(typed(&mut ua, letter(b'i'), RALT | SHIFT), "Ш");
        assert_eq!(typed(&mut ua, usage::SPACE, RALT), " ");
        assert_eq!(typed(&mut ua, letter(b'u'), RALT), "ґ");
        let mut uk = KeyEncoder::single(Layout::Uk);
        assert_eq!(typed(&mut uk, usage::SPACE, RALT), " ");
        // Dead keys still give nothing.
        assert_eq!(typed(&mut uk, usage::APOSTROPHE, RALT), "");
    }

    #[test]
    fn the_setup_key() {
        for f3 in [false, true] {
            assert!(is_setup_key(&press(usage::PRINT_SCREEN, 0), f3));
            assert!(is_setup_key(&press(usage::F13, SHIFT), f3));
            assert!(!is_setup_key(&release(usage::PRINT_SCREEN, 0), f3));
            assert_eq!(is_setup_key(&press(usage::F3, CTRL | SHIFT), f3), f3);
            for mods in [0, CTRL, SHIFT, CTRL | SHIFT | ALT, CTRL | SHIFT | GUI] {
                assert!(!is_setup_key(&press(usage::F3, mods), f3));
            }
            assert!(!is_setup_key(&release(usage::F3, CTRL | SHIFT), f3));
            assert!(!is_setup_key(&press(usage::F3 + 1, CTRL | SHIFT), f3));
        }
        // What can only be the setup key never reaches the host.
        assert!(enc(usage::PRINT_SCREEN, 0).is_empty());
        assert!(enc(usage::F13, 0).is_empty());
    }

    #[test]
    fn other_layouts_while_in_use() {
        let mut e = KeyEncoder::new(&[Layout::Us, Layout::Polish], SwitchKey::CapsLock);
        let m = KeyModes::default();
        e.encode(&press(usage::CAPS_LOCK, SHIFT), m);
        e.encode(&press(usage::CAPS_LOCK, 0), m);
        assert_eq!(e.layout(), Layout::Polish);
        // The active one stays, wherever it is in the list.
        let list = [Layout::Ukrainian, Layout::Uk, Layout::Polish];
        e.set_layouts(&list, SwitchKey::GuiSpace);
        assert_eq!((e.layout(), e.layouts()), (Layout::Polish, &list[..]));
        assert!(e.caps_lock && e.switch == SwitchKey::GuiSpace);
        // Without it the first one is active.
        e.set_layouts(&list[..2], SwitchKey::GuiSpace);
        assert_eq!(e.layout(), Layout::Ukrainian);
    }

    #[test]
    fn modifier_chords_switch_on_release_only_when_alone() {
        let mut e = KeyEncoder::new(&[Layout::Us, Layout::Uk], SwitchKey::CtrlShift);
        let m = KeyModes::default();
        e.encode(&press(usage::LEFT_CTRL, CTRL), m);
        e.encode(&press(usage::LEFT_SHIFT, CTRL | SHIFT), m);
        assert_eq!(e.layout(), Layout::Us);
        e.encode(&release(usage::LEFT_SHIFT, CTRL), m);
        assert_eq!(e.layout(), Layout::Uk);
        e.encode(&release(usage::LEFT_CTRL, 0), m);
        assert_eq!(e.layout(), Layout::Uk, "one switch per chord");
        // Ctrl+Shift+C is a shortcut, not a switch.
        e.encode(&press(usage::LEFT_CTRL, CTRL), m);
        e.encode(&press(usage::LEFT_SHIFT, CTRL | SHIFT), m);
        assert_eq!(typed(&mut e, letter(b'c'), CTRL | SHIFT), "\x03");
        e.encode(&release(usage::LEFT_SHIFT, CTRL), m);
        e.encode(&release(usage::LEFT_CTRL, 0), m);
        assert_eq!(e.layout(), Layout::Uk);

        let mut a = KeyEncoder::new(&[Layout::Us, Layout::Polish], SwitchKey::AltShift);
        a.encode(&press(usage::LEFT_ALT, ALT), m);
        a.encode(&press(usage::LEFT_SHIFT, ALT | SHIFT), m);
        a.encode(&release(usage::LEFT_ALT, SHIFT), m);
        assert_eq!(a.layout(), Layout::Polish);
    }

    #[test]
    fn caps_lock_switch_and_shift_caps_lock() {
        let mut e = KeyEncoder::new(&[Layout::Us, Layout::Polish], SwitchKey::CapsLock);
        assert_eq!(typed(&mut e, usage::CAPS_LOCK, 0), "");
        assert_eq!(e.layout(), Layout::Polish);
        assert!(!e.caps_lock);
        typed(&mut e, usage::CAPS_LOCK, SHIFT);
        assert!(e.caps_lock);
        assert_eq!(e.layout(), Layout::Polish);
    }

    #[test]
    fn layout_list_is_deduplicated_and_never_empty() {
        let e = KeyEncoder::new(&[Layout::Uk, Layout::Uk, Layout::Us], SwitchKey::GuiSpace);
        assert_eq!(e.layouts(), [Layout::Uk, Layout::Us]);
        let e = KeyEncoder::new(&[], SwitchKey::GuiSpace);
        assert_eq!(e.layouts(), [Layout::Us]);
        for k in SwitchKey::ALL {
            assert_eq!(SwitchKey::from_code(k.code()), Some(k));
        }
    }

    #[test]
    fn autorepeat_delay_rate_and_collapse() {
        let mut r = Autorepeat::default();
        r.on_event(&press(usage::SPACE, 0), 0);
        assert_eq!(r.poll(REPEAT_DELAY_US - 1), None);
        assert!(r.poll(REPEAT_DELAY_US).is_some());
        assert_eq!(r.poll(REPEAT_DELAY_US + 1), None);
        // A caller that comes back late gets one repeat, not a burst.
        let late = REPEAT_DELAY_US + 10 * REPEAT_INTERVAL_US;
        assert!(r.poll(late).is_some());
        assert_eq!(r.poll(late + 1), None);
        let release = KeyEvent {
            pressed: false,
            ..press(usage::SPACE, 0)
        };
        r.on_event(&release, late + 2);
        assert_eq!(r.poll(late + REPEAT_INTERVAL_US * 2), None);
    }

    #[test]
    fn a_stopped_key_does_not_repeat() {
        let mut r = Autorepeat::default();
        r.on_event(&press(usage::A, 0), 0);
        assert!(r.poll(REPEAT_DELAY_US).is_some());
        r.stop();
        assert_eq!(r.poll(REPEAT_DELAY_US + REPEAT_INTERVAL_US), None);
    }

    #[test]
    fn a_repeat_types_unless_the_key_switches_layouts() {
        let m = KeyModes::default();
        for (switch, key, mods) in [
            (SwitchKey::GuiSpace, usage::SPACE, GUI),
            (SwitchKey::CapsLock, usage::CAPS_LOCK, 0),
        ] {
            let mut e = KeyEncoder::new(&[Layout::Us, Layout::Ukrainian], switch);
            // The repeat of a key that was held before the switch key was chosen.
            assert!(e.encode_repeat(&press(key, mods), m).is_empty());
            assert_eq!(e.layout(), Layout::Us);
            assert_eq!(e.encode_repeat(&press(usage::A, 0), m).as_bytes(), b"a");
            assert_eq!(e.encode_repeat(&press(usage::SPACE, 0), m).as_bytes(), b" ");
        }
        for switch in [SwitchKey::CtrlShift, SwitchKey::AltShift] {
            let mut e = KeyEncoder::new(&[Layout::Us, Layout::Ukrainian], switch);
            assert_eq!(e.encode_repeat(&press(usage::A, SHIFT), m).as_bytes(), b"A");
        }
    }

    #[test]
    fn modifiers_do_not_repeat_or_cancel() {
        let mut r = Autorepeat::default();
        r.on_event(&press(usage::A, 0), 0);
        r.on_event(&press(usage::LEFT_SHIFT, SHIFT), 1);
        let ev = r.poll(REPEAT_DELAY_US).expect("still repeating");
        assert_eq!(ev.usage, usage::A);
        assert!(ev.modifiers.shift());
    }

    #[test]
    fn the_key_for_copy_mode() {
        let (ctrl, shift) = (Modifiers::RIGHT_CTRL, Modifiers::LEFT_SHIFT);
        let is = |usage, pressed, modifiers| {
            is_copy_key(&KeyEvent {
                usage,
                pressed,
                modifiers: Modifiers(modifiers),
            })
        };
        assert!(is(usage::SPACE, true, ctrl | shift));
        assert!(!is(usage::SPACE, false, ctrl | shift));
        assert!(!is(usage::ENTER, true, ctrl | shift));
        for other in [0, ctrl, shift] {
            assert!(!is(usage::SPACE, true, other));
        }
        for more in [Modifiers::LEFT_ALT, Modifiers::LEFT_GUI] {
            assert!(!is(usage::SPACE, true, ctrl | shift | more));
        }
    }
}
