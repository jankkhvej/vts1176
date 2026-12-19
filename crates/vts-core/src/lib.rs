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

#[cfg(any(feature = "pack", test))]
extern crate alloc;

pub mod font;
pub mod keyboard;
pub mod screen;

/// Product name, shown on the boot screen and in logs. Not translated.
pub const NAME: &str = "VTS1176";

/// An RGB colour, 8 bits per channel. Displays convert it to their own
/// pixel format (for example RGB565).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

/// One character cell as the renderer hands it to a display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub fg: Rgb,
    pub bg: Rgb,
}

impl Default for Cell {
    fn default() -> Self {
        Cell {
            ch: ' ',
            fg: Rgb {
                r: 0xc0,
                g: 0xc0,
                b: 0xc0,
            },
            bg: Rgb::default(),
        }
    }
}

/// Output device: a grid of character cells.
pub trait Display {
    /// Grid size in cells: (columns, rows).
    fn size(&self) -> (u16, u16);

    /// Draw one cell. Out-of-range positions are ignored.
    fn draw_cell(&mut self, col: u16, row: u16, cell: &Cell);

    /// Make everything drawn since the last call visible.
    fn present(&mut self);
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
    pub usage: u8,
    pub pressed: bool,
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
