//! A rotated view of the framebuffer. All drawing goes through it, in
//! logical coordinates; rotation is applied per pixel.
//!
//! Rotation is clockwise, like the firmware's `display_hdmi_rotate`: with
//! 90, the logical top-left corner appears at the physical top-right.

use crate::fb::Framebuffer;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rotation {
    R0,
    R90,
    R180,
    R270,
}

impl Rotation {
    pub(crate) fn degrees(self) -> u32 {
        match self {
            Rotation::R0 => 0,
            Rotation::R90 => 90,
            Rotation::R180 => 180,
            Rotation::R270 => 270,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Surface<'a> {
    pub fb: &'a Framebuffer,
    pub rotation: Rotation,
}

impl Surface<'_> {
    /// Logical width.
    pub(crate) fn width(&self) -> u32 {
        match self.rotation {
            Rotation::R0 | Rotation::R180 => self.fb.width,
            Rotation::R90 | Rotation::R270 => self.fb.height,
        }
    }

    /// Logical height.
    pub(crate) fn height(&self) -> u32 {
        match self.rotation {
            Rotation::R0 | Rotation::R180 => self.fb.height,
            Rotation::R90 | Rotation::R270 => self.fb.width,
        }
    }

    /// Set a logical pixel; out-of-range positions are ignored.
    #[inline]
    pub(crate) fn put(&self, x: u32, y: u32, colour: u16) {
        if x >= self.width() || y >= self.height() {
            return;
        }
        let (w, h) = (self.fb.width, self.fb.height);
        let (px, py) = match self.rotation {
            Rotation::R0 => (x, y),
            Rotation::R90 => (w - 1 - y, x),
            Rotation::R180 => (w - 1 - x, h - 1 - y),
            Rotation::R270 => (y, h - 1 - x),
        };
        self.fb.put(px, py, colour);
    }

    /// Fill a logical rectangle, clipped.
    pub(crate) fn fill_rect(&self, x: u32, y: u32, w: u32, h: u32, colour: u16) {
        let x_end = x.saturating_add(w).min(self.width());
        let y_end = y.saturating_add(h).min(self.height());
        for yy in y..y_end {
            for xx in x..x_end {
                self.put(xx, yy, colour);
            }
        }
    }

    pub(crate) fn clear(&self, colour: u16) {
        self.fb.clear(colour);
    }
}
