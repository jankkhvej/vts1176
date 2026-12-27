//! Framebuffer from the GPU firmware.
//!
//! The HDMI signal mode is fixed at boot by config.txt. The framebuffer
//! size is independent: the GPU scales the framebuffer to the signal, so a
//! smaller framebuffer is upscaled.

use crate::console;
use crate::mailbox::{self, Message};
use core::ptr::write_volatile;
use core::sync::atomic::{AtomicBool, Ordering};

const TAG_RELEASE_BUFFER: u32 = 0x0004_8001;
const TAG_GET_PHYSICAL_SIZE: u32 = 0x0004_0003;
const TAG_SET_PHYSICAL_SIZE: u32 = 0x0004_8003;
const TAG_SET_VIRTUAL_SIZE: u32 = 0x0004_8004;
const TAG_SET_DEPTH: u32 = 0x0004_8005;
const TAG_ALLOCATE_BUFFER: u32 = 0x0004_0001;
const TAG_GET_PITCH: u32 = 0x0004_0008;
const TAG_TEST_VIRTUAL_SIZE: u32 = 0x0004_4004;
const TAG_GET_VIRTUAL_OFFSET: u32 = 0x0004_0009;
const TAG_TEST_VIRTUAL_OFFSET: u32 = 0x0004_4009;
const TAG_SET_VIRTUAL_OFFSET: u32 = 0x0004_8009;
const TAG_BLANK_SCREEN: u32 = 0x0004_0002;

/// Used when the firmware reports no display size (no EDID, emulator).
pub(crate) const FALLBACK_SIZE: (u32, u32) = (1024, 768);

/// 16 bits per pixel, RGB565 (see docs/brief.md, display plan).
const DEPTH: u32 = 16;

/// Memory of the GPU that is on the display, or a part of it. The functions that draw rely on
/// the fields, so only this file sets them.
pub(crate) struct Framebuffer {
    base: usize,
    width: u32,
    height: u32,
    /// Bytes per line.
    pitch: u32,
}

#[derive(Debug)]
pub(crate) enum Error {
    /// The mailbox call failed or timed out.
    Mailbox,
    /// The firmware answered but did not give us what we asked for.
    Rejected,
}

/// The display size as the firmware sees it (the HDMI mode), if known.
pub(crate) fn display_size() -> Option<(u32, u32)> {
    let mut msg = Message([0, 0, TAG_GET_PHYSICAL_SIZE, 8, 0, 0, 0, 0]);
    if !mailbox::call(&mut msg) {
        return None;
    }
    let (w, h) = (msg.0[5], msg.0[6]);
    if w == 0 || h == 0 { None } else { Some((w, h)) }
}

/// Ask the firmware for a 16-bit framebuffer of the given size.
pub(crate) fn init(width: u32, height: u32) -> Result<Framebuffer, Error> {
    init_virtual((width, height), (width, height)).map(|(fb, _)| fb)
}

/// Set in a tag's length word when the firmware has answered that tag.
const TAG_RESPONSE: u32 = 1 << 31;

/// A 16-bit framebuffer of `virt` pixels, of which the display shows a
/// window of `phys` (moved with [`set_offset`]). The result describes the
/// whole virtual buffer; next to it, the window size the firmware
/// answered. A virtual size other than `phys` must be answered by the
/// firmware, or the call fails.
pub(crate) fn init_virtual(
    phys: (u32, u32),
    virt: (u32, u32),
) -> Result<(Framebuffer, (u32, u32)), Error> {
    let ((width, height), (vw, vh)) = (phys, virt);
    #[rustfmt::skip]
    let mut msg = Message([
        0, 0,                                         // size, request code
        TAG_SET_PHYSICAL_SIZE, 8, 0, width, height,   // [2..7)
        TAG_SET_VIRTUAL_SIZE, 8, 0, vw, vh,           // [7..12)
        TAG_SET_DEPTH, 4, 0, DEPTH,                   // [12..16)
        TAG_ALLOCATE_BUFFER, 8, 0, 16, 0,             // [16..21): align 16 -> base, size
        TAG_GET_PITCH, 4, 0, 0,                       // [21..25)
        0,                                            // end tag
        0, 0, 0,                                      // padding to 16 bytes
    ]);
    if !mailbox::call(&mut msg) {
        return Err(Error::Mailbox);
    }
    let m = &msg.0;
    let (width, height, depth, bus, pitch) = (m[10], m[11], m[15], m[19], m[24]);
    if depth != DEPTH || bus == 0 || width == 0 || height == 0 || pitch / 2 < width {
        return Err(Error::Rejected);
    }
    // The safe functions below rely on it. The firmware gives the size (m[20]) in bytes.
    if pitch.checked_mul(height).is_none_or(|bytes| bytes > m[20]) {
        return Err(Error::Rejected);
    }
    if virt != phys && m[9] & TAG_RESPONSE == 0 {
        return Err(Error::Rejected);
    }
    let fb = Framebuffer {
        base: mailbox::bus_to_arm(bus),
        width,
        height,
        pitch,
    };
    Ok((fb, (m[5], m[6])))
}

/// Ask the firmware whether a virtual buffer of `w` x `h` would be
/// accepted, without changing anything. Returns its answer: the size it
/// would give (mailbox property interface: "response is the same as the
/// request (or modified)").
pub(crate) fn test_virtual_size(w: u32, h: u32) -> Option<(u32, u32)> {
    let mut msg = Message([0, 0, TAG_TEST_VIRTUAL_SIZE, 8, 0, w, h, 0]);
    (mailbox::call(&mut msg) && msg.0[4] & TAG_RESPONSE != 0).then_some((msg.0[5], msg.0[6]))
}

/// Ask the firmware whether the display window can start at (x, y) of
/// the virtual buffer, without moving it. Returns its answer, which is
/// the offset it would use (mailbox property interface: the response may
/// differ from the request).
pub(crate) fn test_offset(x: u32, y: u32) -> Option<(u32, u32)> {
    offset_call(TAG_TEST_VIRTUAL_OFFSET, x, y)
}

/// Move the display window to (x, y) of the virtual buffer. Returns the
/// offset the firmware reports back, which may differ (the old offset, or
/// 0 if not supported).
pub(crate) fn set_offset(x: u32, y: u32) -> Option<(u32, u32)> {
    offset_call(TAG_SET_VIRTUAL_OFFSET, x, y)
}

/// Where the display window starts now, as the firmware reports it.
pub(crate) fn get_offset() -> Option<(u32, u32)> {
    offset_call(TAG_GET_VIRTUAL_OFFSET, 0, 0)
}

/// The last [`set_off`].
static OFF: AtomicBool = AtomicBool::new(false);

/// Turn the screen off or on: with `hdmi_blanking=1` in config.txt the HDMI signal, otherwise
/// only the picture. The framebuffer stays as it is. False: the firmware has not answered.
pub(crate) fn set_off(off: bool) -> bool {
    OFF.store(off, Ordering::Relaxed);
    let mut msg = Message([0, 0, TAG_BLANK_SCREEN, 4, 0, u32::from(off), 0, 0]);
    mailbox::call(&mut msg) && msg.0[4] & TAG_RESPONSE != 0
}

pub(crate) fn is_off() -> bool {
    OFF.load(Ordering::Relaxed)
}

fn offset_call(tag: u32, x: u32, y: u32) -> Option<(u32, u32)> {
    let mut msg = Message([0, 0, tag, 8, 0, x, y, 0]);
    // A firmware that does not know the tag leaves the request in place:
    // only an answered tag counts.
    (mailbox::call(&mut msg) && msg.0[4] & TAG_RESPONSE != 0).then_some((msg.0[5], msg.0[6]))
}

/// Give the framebuffer back to the firmware (before allocating another).
pub(crate) fn release(_fb: Framebuffer) {
    // The firmware frees whatever it has allocated: a fault report must not paint into it.
    console::hide();
    let mut msg = Message([0, 0, TAG_RELEASE_BUFFER, 0, 0, 0, 0, 0]);
    let _ = mailbox::call(&mut msg);
}

impl Framebuffer {
    /// Put together again what [`base`](Self::base), [`size`](Self::size) and
    /// [`pitch`](Self::pitch) said, for a fault report.
    ///
    /// # Safety
    ///
    /// All of it comes from one framebuffer that has not been released.
    pub(crate) unsafe fn from_parts(
        base: usize,
        (width, height): (u32, u32),
        pitch: u32,
    ) -> Framebuffer {
        Framebuffer {
            base,
            width,
            height,
            pitch,
        }
    }

    pub(crate) fn base(&self) -> usize {
        self.base
    }

    pub(crate) fn width(&self) -> u32 {
        self.width
    }

    pub(crate) fn height(&self) -> u32 {
        self.height
    }

    /// Width and height in pixels.
    pub(crate) fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Bytes per line, two or more for each pixel.
    pub(crate) fn pitch(&self) -> u32 {
        self.pitch
    }

    /// The part of `size` pixels at (x, y), cut to the buffer.
    pub(crate) fn part(&self, x: u32, y: u32, size: (u32, u32)) -> Framebuffer {
        let (x, y) = (x.min(self.width), y.min(self.height));
        Framebuffer {
            base: self.base + (y * self.pitch) as usize + x as usize * 2,
            width: size.0.min(self.width - x),
            height: size.1.min(self.height - y),
            pitch: self.pitch,
        }
    }

    /// Set one pixel; out-of-range positions are ignored.
    #[inline]
    pub(crate) fn put(&self, x: u32, y: u32, colour: u16) {
        if x < self.width && y < self.height {
            let addr = self.base + (y * self.pitch) as usize + x as usize * 2;
            // SAFETY: x < width and y < height, and init checked that
            // pitch >= width * 2, so the address is inside the buffer the
            // firmware allocated for us.
            unsafe { write_volatile(addr as *mut u16, colour) }
        }
    }

    /// Fill a rectangle, clipped to the framebuffer.
    pub(crate) fn fill_rect(&self, x: u32, y: u32, w: u32, h: u32, colour: u16) {
        let x_end = x.saturating_add(w).min(self.width);
        let y_end = y.saturating_add(h).min(self.height);
        for yy in y..y_end {
            for xx in x..x_end {
                self.put(xx, yy, colour);
            }
        }
    }

    pub(crate) fn clear(&self, colour: u16) {
        if self.pitch % 4 != 0 || self.base % 4 != 0 || self.width % 2 != 0 {
            // Rows not whole aligned words: fall back to 16-bit writes.
            self.fill_rect(0, 0, self.width, self.height, colour);
            return;
        }
        let words = self.width as usize / 2;
        let pair = u32::from(colour) << 16 | u32::from(colour);
        for y in 0..self.height as usize {
            let row = self.base + y * self.pitch as usize;
            for i in 0..words {
                // SAFETY: row + i*4 + 4 <= row + width * 2, inside this
                // row of the allocated buffer. Aligned: base and pitch are
                // multiples of 4 (checked above).
                unsafe { write_volatile((row + i * 4) as *mut u32, pair) }
            }
        }
    }
}
