//! Platform-independent terminal core.
//!
//! The terminal state, parser, renderer and setup menu live here and talk to
//! the outside world only through three small traits: [`Display`],
//! [`Keyboard`] and [`Transport`]. The Pi kernel and the desktop harness each
//! implement them, so the same core runs on both.
//!
//! Every trait method is a bounded, non-blocking call: it does a fixed amount
//! of work and returns. Waiting is the caller's job (the main loop).

#![no_std]
#![warn(clippy::expect_used, clippy::panic, clippy::string_slice)] // each would restart the board
#![warn(missing_docs)]
#![deny(unsafe_code)]

#[cfg(any(feature = "pack", test))]
extern crate alloc;

pub mod bell;
pub mod font;
pub mod hold;
pub mod idle;
pub mod keyboard;
pub mod layer;
pub mod layout;
pub mod layoutbar;
pub mod memory;
pub mod mouse;
pub mod mousereport;
pub mod mouseselect;
pub mod render;
pub mod sample;
pub mod screen;
pub mod selftest;
pub mod settings;
pub mod strings;

/// Product name, shown on the boot screen and in logs. Not translated.
pub const NAME: &str = "VTS1176";

/// An RGB colour, 8 bits per channel. Displays convert it to their own
/// pixel format (for example RGB565).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rgb {
    /// Red.
    pub r: u8,
    /// Green.
    pub g: u8,
    /// Blue.
    pub b: u8,
}

impl Rgb {
    /// Every bit the other way: as far from this colour as another can be.
    pub const fn inverse(self) -> Rgb {
        Rgb {
            r: !self.r,
            g: !self.g,
            b: !self.b,
        }
    }

    /// As a 16-bit RGB565 pixel (the Pi's framebuffer format): the top 5,
    /// 6 and 5 bits of red, green and blue.
    pub const fn rgb565(self) -> u16 {
        (self.r as u16 >> 3) << 11 | (self.g as u16 >> 2) << 5 | self.b as u16 >> 3
    }
}

/// Drawing attributes of a cell, beyond its colours. A bit set; combine
/// the constants with `|`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Attrs(pub u8);

impl Attrs {
    /// Drawn with the bold font, if there is one.
    pub const BOLD: u8 = 1 << 0;
    /// One underline. Curly, dotted and dashed underlines are drawn like
    /// this until underline styles are supported.
    pub const UNDERLINE: u8 = 1 << 1;
    /// Two underlines.
    pub const DOUBLE_UNDERLINE: u8 = 1 << 2;
    /// A line through the character.
    pub const STRIKE: u8 = 1 << 3;
    /// The character (and its lines) blink; the background stays.
    pub const BLINK: u8 = 1 << 4;
    /// The cursor as an underline over the cell, in its foreground colour.
    /// Set by the renderer, never by a [`screen::Screen`].
    pub const CURSOR_UNDERLINE: u8 = 1 << 5;
    /// The cursor as a bar at the cell's left edge, in its foreground
    /// colour. Set by the renderer, never by a [`screen::Screen`].
    pub const CURSOR_BAR: u8 = 1 << 6;

    /// Whether `bit`, one of the constants, is set.
    pub fn has(self, bit: u8) -> bool {
        self.0 & bit != 0
    }
}

/// How the cursor is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CursorShape {
    /// The cell in inverse video.
    #[default]
    Block,
    /// A line at the bottom of the cell.
    Underline,
    /// A vertical bar at the cell's left edge (xterm's DECSCUSR 5 and 6).
    Bar,
}

/// Cursor shape and whether it blinks. The default is the VT220's: a
/// blinking block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorStyle {
    /// What it looks like.
    pub shape: CursorShape,
    /// It goes on and off.
    pub blinking: bool,
}

impl Default for CursorStyle {
    fn default() -> Self {
        CursorStyle {
            shape: CursorShape::Block,
            blinking: true,
        }
    }
}

/// One character cell, with its colours resolved for drawing.
///
/// Laid out as three words, so that cells are copied and compared by the
/// word: the renderer compares every cell of the screen after a scroll.
#[derive(Clone, Copy, Debug, Eq)]
#[repr(C, align(4))]
pub struct Cell {
    /// The character; a space if there is none.
    pub ch: char,
    /// Its colour.
    pub fg: Rgb,
    /// How it is drawn.
    pub attrs: Attrs,
    /// The colour behind it.
    pub bg: Rgb,
}

impl PartialEq for Cell {
    #[inline]
    fn eq(&self, other: &Cell) -> bool {
        // The compiler turns bytes side by side into one or two loads.
        let fg_attrs = |c: &Cell| u32::from_ne_bytes([c.fg.r, c.fg.g, c.fg.b, c.attrs.0]);
        let bg = |c: &Cell| u32::from_ne_bytes([c.bg.r, c.bg.g, c.bg.b, 0]);
        self.ch == other.ch && fg_attrs(self) == fg_attrs(other) && bg(self) == bg(other)
    }
}

impl Cell {
    /// The cell in inverse video. One whose text is hidden shows, too.
    pub fn inverse(self) -> Cell {
        let (fg, bg) = if self.fg == self.bg {
            (self.fg, self.bg.inverse())
        } else {
            (self.bg, self.fg)
        };
        Cell { fg, bg, ..self }
    }
}

impl Default for Cell {
    fn default() -> Self {
        Cell {
            ch: ' ',
            fg: screen::DEFAULT_FG,
            bg: screen::DEFAULT_BG,
            attrs: Attrs::default(),
        }
    }
}

/// Output device: a framebuffer, addressed in its own (physical)
/// orientation. The renderer ([`render`]) applies screen rotation, so a
/// display never needs to know about it.
pub trait Display {
    /// The device's pixel format (RGB565 on the Pi, 0RGB on the desktop).
    type Pixel: Copy + Default;

    /// Size in pixels: (width, height).
    fn size(&self) -> (u32, u32);

    /// Convert a colour to the device's pixel format.
    fn pixel(&self, c: Rgb) -> Self::Pixel;

    /// Write `pixels` from (x, y) to the right. The caller keeps the span
    /// inside the framebuffer.
    fn write_span(&mut self, x: u32, y: u32, pixels: &[Self::Pixel]);

    /// Make everything written since the last call visible.
    fn present(&mut self);

    /// Show the part of the buffer that starts at (x, y), on a display
    /// that shows a window of a larger buffer. Returns the time, on the
    /// clock the renderer is called with, from which the old part is
    /// surely off the screen; `None` if the window did not move.
    fn move_window(&mut self, x: u32, y: u32) -> Option<u64> {
        let _ = (x, y);
        None
    }
}

/// Modifier keys held during a key event, as in the USB HID boot report
/// modifier byte (bit 0 = left Ctrl ... bit 7 = right GUI).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers(pub u8);

/// A key press or release.
///
/// Keys are identified by their USB HID usage ID (Keyboard/Keypad page),
/// the native unit on the Pi. The desktop harness maps host keys to the same
/// IDs, so keyboard layouts are handled once, in the core.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    /// Which key.
    pub usage: u8,
    /// Pressed, not released.
    pub pressed: bool,
    /// The modifiers that are held.
    pub modifiers: Modifiers,
}

/// Input device: a source of key events.
pub trait Keyboard {
    /// Return the next pending key event, or `None` if there is none.
    /// Never waits.
    fn poll(&mut self) -> Option<KeyEvent>;
}

/// Why a transport call failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportError {
    /// The connection is gone; the session has ended.
    Closed,
}

/// Byte stream to and from the host (SSH channel on the Pi, PTY on the
/// desktop).
pub trait Transport {
    /// Copy bytes the host has sent into `buf`. Returns how many were
    /// copied; `Ok(0)` means nothing is pending right now. Never waits.
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, TransportError>;

    /// Queue bytes for the host. Returns how many were accepted, which may
    /// be fewer than `data.len()` when the send buffer is full. Never waits.
    fn write(&mut self, data: &[u8]) -> Result<usize, TransportError>;
}

#[cfg(test)]
mod tests {
    use super::{Attrs, Cell, Rgb};

    #[test]
    fn cells_differ_in_any_field() {
        assert_eq!(size_of::<Cell>(), 12);
        let c = Cell::default();
        assert_eq!(c, c.clone());
        let mut others = [c; 8];
        others[0].ch = 'x';
        for (i, cell) in others[1..7].iter_mut().enumerate() {
            let rgb = if i < 3 { &mut cell.fg } else { &mut cell.bg };
            *[&mut rgb.r, &mut rgb.g, &mut rgb.b][i % 3] ^= 1;
        }
        others[7].attrs = Attrs(Attrs::BOLD);
        assert!(others.iter().all(|o| *o != c && c != *o));
    }

    #[test]
    fn rgb565_keeps_the_top_bits() {
        let c = |r, g, b| Rgb { r, g, b }.rgb565();
        assert_eq!(c(255, 255, 255), 0xffff);
        assert_eq!(c(255, 0, 0), 0xf800);
        assert_eq!(c(0, 255, 0), 0x07e0);
        assert_eq!(c(0, 0, 255), 0x001f);
        assert_eq!(c(0xc0, 0xc0, 0xc0), 0xc618);
    }
}
