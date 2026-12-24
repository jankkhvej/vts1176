//! The harness window: a `Display` (a pixel buffer shown in the window)
//! and a `Keyboard` that turns the window's key state into USB HID key
//! events.

use std::collections::VecDeque;
use std::ffi::{c_char, c_void};

use minifb::{Key, KeyRepeat, Scale, ScaleMode, Window, WindowOptions};
use vts_core::keyboard::usage;
use vts_core::{Display, KeyEvent, Keyboard, Modifiers, Rgb};

use crate::canvas::Canvas;

/// Key events waiting for the main loop. Same size as on the Pi.
const KEY_QUEUE: usize = 64;

pub(crate) struct Desktop {
    window: Window,
    canvas: Canvas,
    dirty: bool,
    keys: VecDeque<KeyEvent>,
    modifiers: Modifiers,
    /// Caps Lock state last passed on to the core (see `sync_caps_lock`).
    caps_lock: bool,
    /// The left Option key counts as Cmd.
    pub option_is_cmd: bool,
    /// Key events lost because the queue was full.
    pub dropped_keys: u64,
}

impl Desktop {
    /// A framebuffer of `width` x `height` pixels, shown in a window of
    /// `window` points (minifb stretches the picture to the window).
    pub(crate) fn new(
        title: &str,
        width: usize,
        height: usize,
        window: (usize, usize),
    ) -> Result<Self, minifb::Error> {
        let opts = WindowOptions {
            scale: Scale::X1,
            scale_mode: ScaleMode::Stretch,
            ..WindowOptions::default()
        };
        let wanted = window;
        let mut window = Window::new(title, wanted.0, wanted.1, opts)?;
        if window.get_size() != wanted {
            // macOS shrank the window to fit: the picture is scaled unevenly.
            eprintln!(
                "window: asked for {}x{} points, got {}x{}; try --scale 1",
                wanted.0,
                wanted.1,
                window.get_size().0,
                window.get_size().1
            );
        }
        window.set_target_fps(60);
        Ok(Desktop {
            window,
            canvas: Canvas::new(width, height),
            dirty: true,
            keys: VecDeque::with_capacity(KEY_QUEUE),
            modifiers: Modifiers::default(),
            caps_lock: false,
            option_is_cmd: false,
            dropped_keys: 0,
        })
    }

    pub(crate) fn set_title(&mut self, title: &str) {
        self.window.set_title(title);
    }

    pub(crate) fn is_open(&self) -> bool {
        self.window.is_open()
    }

    /// Show the latest frame (if anything changed), handle window events
    /// and collect key events. Waits until the next frame is due (60 per
    /// second), so it also paces the main loop.
    pub(crate) fn pump(&mut self) {
        if self.dirty {
            // An error here means the window is gone; is_open() reports it.
            let c = &self.canvas;
            let _ = self.window.update_with_buffer(&c.pixels, c.width, c.height);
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
        let usage = match usage {
            usage::LEFT_ALT if self.option_is_cmd => usage::LEFT_GUI,
            _ => usage,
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
    type Pixel = u32;

    fn size(&self) -> (u32, u32) {
        self.canvas.size()
    }

    fn pixel(&self, c: Rgb) -> u32 {
        self.canvas.pixel(c)
    }

    fn write_span(&mut self, x: u32, y: u32, pixels: &[u32]) {
        self.canvas.write_span(x, y, pixels);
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

/// How big the window is, relative to the framebuffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WindowScale {
    /// As large as fits the screen, sharp where possible (see `window_size`).
    Fit,
    /// This many points per framebuffer pixel.
    Points(u32),
}

/// The screen the window opens on: the area free for windows (without
/// the menu bar and the Dock) in points, and screen pixels per point (2 on
/// a Retina screen).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ScreenInfo {
    pub points: (u32, u32),
    pub pixels_per_point: u32,
}

/// Room left for the window's title bar, in points.
const TITLE_BAR: u32 = 32;

/// `NSRect` from AppKit (`CGRect`): origin and size, in points.
#[repr(C)]
#[derive(Clone, Copy)]
struct NsRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// `[NSScreen mainScreen]`, the screen a new window opens on, as AppKit
/// reports it, or `None` if there is none.
pub(crate) fn main_screen() -> Option<ScreenInfo> {
    type Id = *mut c_void;
    // SAFETY: Objective-C runtime calls with NUL-terminated names. Each
    // objc_msgSend is cast to the exact signature of the method it calls
    // (NSScreen.h: `mainScreen` returns an object, `visibleFrame` an
    // NSRect, `backingScaleFactor` a CGFloat); on arm64 objc_msgSend also
    // returns structs (objc/message.h: objc_msgSend_stret is unavailable).
    unsafe {
        let class = objc_getClass(c"NSScreen".as_ptr());
        if class.is_null() {
            return None;
        }
        let send_id: unsafe extern "C" fn(Id, Id) -> Id =
            core::mem::transmute(objc_msgSend as *const ());
        let send_rect: unsafe extern "C" fn(Id, Id) -> NsRect =
            core::mem::transmute(objc_msgSend as *const ());
        let send_f64: unsafe extern "C" fn(Id, Id) -> f64 =
            core::mem::transmute(objc_msgSend as *const ());
        let screen = send_id(class, sel_registerName(c"mainScreen".as_ptr()));
        if screen.is_null() {
            return None;
        }
        let frame = send_rect(screen, sel_registerName(c"visibleFrame".as_ptr()));
        let scale = send_f64(screen, sel_registerName(c"backingScaleFactor".as_ptr()));
        if frame.width < 1.0 || frame.height < 1.0 || !(1.0..=8.0).contains(&scale) {
            return None;
        }
        #[expect(clippy::cast_sign_loss, reason = "at least 1, see above")]
        Some(ScreenInfo {
            points: (frame.width as u32, frame.height as u32),
            pixels_per_point: scale.round() as u32,
        })
    }
}

/// Window size in points for a framebuffer of `fb` pixels, on `screen`.
///
/// `Fit` uses the largest whole number of screen pixels per framebuffer
/// pixel that fits, so the picture stays sharp: on a Retina screen a
/// 2048x1536 framebuffer gets a 1024x768-point window, one screen pixel per
/// framebuffer pixel. Only if even that does not fit is the picture scaled
/// down, keeping its aspect ratio. Without screen information the window
/// has one point per framebuffer pixel.
pub(crate) fn window_size(
    fb: (u32, u32),
    screen: Option<ScreenInfo>,
    scale: WindowScale,
) -> (usize, usize) {
    let points = |n: u32, per_point: u32| {
        (
            (fb.0 * n / per_point).max(1) as usize,
            (fb.1 * n / per_point).max(1) as usize,
        )
    };
    let screen = match (scale, screen) {
        (WindowScale::Points(n), _) => return points(n, 1),
        (WindowScale::Fit, None) => return points(1, 1),
        (WindowScale::Fit, Some(s)) => s,
    };
    let ppp = screen.pixels_per_point.max(1);
    let room = (
        screen.points.0 * ppp,
        screen.points.1.saturating_sub(TITLE_BAR) * ppp,
    );
    let n = (room.0 / fb.0).min(room.1 / fb.1);
    if n >= 1 {
        return points(n, ppp);
    }
    // Too big even at one screen pixel each: shrink to fit, in points.
    let (rw, rh) = (u64::from(room.0 / ppp), u64::from(room.1 / ppp));
    let (fw, fh) = (u64::from(fb.0), u64::from(fb.1));
    if rw * fh <= rh * fw {
        (rw.max(1) as usize, (fh * rw / fw).max(1) as usize)
    } else {
        ((fw * rh / fh).max(1) as usize, rh.max(1) as usize)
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

// Objective-C runtime (objc/runtime.h, objc/message.h). AppKit is linked
// by minifb; linked here too so NSScreen is there before any window.
#[cfg(not(target_arch = "aarch64"))]
compile_error!("main_screen() relies on arm64's objc_msgSend returning structs");

#[link(name = "objc")]
#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_msgSend();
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

    const RETINA: ScreenInfo = ScreenInfo {
        points: (1920, 1280),
        pixels_per_point: 2,
    };

    #[test]
    fn fit_is_pixel_exact_on_retina() {
        let fit = WindowScale::Fit;
        assert_eq!(window_size((2048, 1536), Some(RETINA), fit), (1024, 768));
        assert_eq!(window_size((1536, 2048), Some(RETINA), fit), (768, 1024));
        // 80x24 at 8x16: 6 screen pixels per framebuffer pixel fit in
        // 3840x2496 screen pixels (1248 points high under the title bar).
        assert_eq!(window_size((640, 384), Some(RETINA), fit), (1920, 1152));
        // An odd factor still lands on whole points.
        let small = ScreenInfo {
            points: (1000, 700),
            pixels_per_point: 2,
        };
        assert_eq!(window_size((640, 384), Some(small), fit), (960, 576));
    }

    #[test]
    fn fit_on_a_plain_screen_and_shrinking() {
        let plain = ScreenInfo {
            points: (1920, 1080),
            pixels_per_point: 1,
        };
        let fit = WindowScale::Fit;
        assert_eq!(window_size((640, 384), Some(plain), fit), (1280, 768));
        // 2048x1536 does not fit 1920x1048 at all: shrink, keep 4:3.
        assert_eq!(window_size((2048, 1536), Some(plain), fit), (1397, 1048));
        assert_eq!(window_size((2048, 1536), None, fit), (2048, 1536));
        let two = WindowScale::Points(2);
        assert_eq!(window_size((640, 384), Some(RETINA), two), (1280, 768));
    }

    #[test]
    fn fit_leaves_room_for_the_title_bar() {
        // 1024x768 needs 800 points of height with the title bar.
        let tight = ScreenInfo {
            points: (1100, 799),
            pixels_per_point: 2,
        };
        let w = window_size((2048, 1536), Some(tight), WindowScale::Fit);
        assert!(w.1 < 768, "{w:?}");
        let enough = ScreenInfo {
            points: (1100, 800),
            ..tight
        };
        let w = window_size((2048, 1536), Some(enough), WindowScale::Fit);
        assert_eq!(w, (1024, 768));
    }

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
