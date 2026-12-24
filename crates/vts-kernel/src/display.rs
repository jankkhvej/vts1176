//! The framebuffer as the renderer's [`Display`]: RGB565 pixels written
//! one line span at a time.

use vts_core::{Display, Rgb};

use vts_core::render::Rotation;

use crate::fb::{self, Framebuffer};
use crate::{console, cpu, mainloop, timer};

/// How long the display may still show the old place after the window has
/// moved: the firmware's answer does not wait for the next frame (board,
/// 22 Dec 2026), and the panel shows 30 frames per second.
const MOVE_US: u64 = 34_000;

/// How spans are copied into the framebuffer (`vts.fbcopy=`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FbCopy {
    /// Load and store multiples of 8 words where source, target and
    /// length allow ([`cpu::copy_bursts`]), the rest with `memcpy`.
    Bursts,
    /// `memcpy` only (single stores).
    Memcpy,
}

impl FbCopy {
    pub(crate) fn from_arg(s: &str) -> Option<FbCopy> {
        match s {
            "bursts" => Some(FbCopy::Bursts),
            "memcpy" => Some(FbCopy::Memcpy),
            _ => None,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            FbCopy::Bursts => "bursts",
            FbCopy::Memcpy => "memcpy",
        }
    }
}

pub(crate) struct FbDisplay {
    pub fb: Framebuffer,
    pub copy: FbCopy,
    /// Set if the display shows only a window of `fb`.
    pub window: Option<Window>,
}

/// What the display shows of a larger framebuffer.
#[derive(Clone, Copy)]
pub(crate) struct Window {
    pub size: (u32, u32),
    /// The rotation the terminal is drawn with, for fault reports.
    pub rotation: Rotation,
}

impl Display for FbDisplay {
    type Pixel = u16;

    fn size(&self) -> (u32, u32) {
        match self.window {
            Some(w) => w.size,
            None => (self.fb.width, self.fb.height),
        }
    }

    fn pixel(&self, c: Rgb) -> u16 {
        c.rgb565()
    }

    fn write_span(&mut self, x: u32, y: u32, pixels: &[u16]) {
        // The renderer keeps spans on the screen; clip anyway, as the
        // writes below are raw.
        if y >= self.fb.height || x >= self.fb.width {
            return;
        }
        let n = pixels.len().min((self.fb.width - x) as usize);
        // This runs for each line of each cell, and overflow checks here
        // made a full redraw 20 % slower. After the test above no sum can
        // wrap: the pixel is inside the buffer, which fb::init checked.
        let line = y.wrapping_mul(self.fb.pitch) as usize;
        let at = (self.fb.base.wrapping_add(line)).wrapping_add(x as usize * 2);
        // SAFETY: x < width, y < height and x + n <= width, and fb::init
        // checked that pitch >= width * 2, so all n pixels are inside the
        // buffer the firmware allocated for us; `at` is 2-byte aligned
        // (the buffer is 16-byte aligned, pitch and x * 2 are even). The
        // framebuffer is normal non-cacheable memory (see mmu.rs), so plain
        // stores reach it, and nothing else in the program reads it.
        unsafe { copy_span(self.copy, at as *mut u8, pixels.as_ptr().cast(), n * 2) }
    }

    fn present(&mut self) {
        // Drain the write buffer, so the frame is in memory for the GPU.
        cpu::dsb();
    }

    fn move_window(&mut self, x: u32, y: u32) -> Option<u64> {
        let w = self.window?;
        // When calls follow each other closely, the answer can be another
        // offset although the window did move (board, vts.run=pan-test), so
        // ask again before giving up on moving it.
        let asked = Some((x, y));
        if fb::set_offset(x, y) != asked && fb::get_offset() != asked {
            return None;
        }
        // A fault report must land where the display looks.
        let shown = self.fb.part(x, y, w.size);
        console::show(&shown, mainloop::surface_rotation(w.rotation));
        Some(timer::now() + MOVE_US)
    }
}

/// Copy `len` bytes to the framebuffer, in bursts if `copy` says so and
/// both ends are word aligned.
///
/// # Safety
///
/// As for `core::ptr::copy_nonoverlapping`.
pub(crate) unsafe fn copy_span(copy: FbCopy, dst: *mut u8, src: *const u8, len: usize) {
    let bursts = if copy == FbCopy::Bursts && dst as usize % 4 == 0 && src as usize % 4 == 0 {
        len & !(cpu::BURST - 1)
    } else {
        0
    };
    // SAFETY: the caller's contract; `bursts` is a multiple of BURST no
    // larger than len, with both pointers word aligned.
    unsafe { cpu::copy_bursts(dst, src, bursts) };
    if bursts < len {
        let (src, dst) = (src.wrapping_add(bursts), dst.wrapping_add(bursts));
        // SAFETY: the caller's contract, for the rest of the `len` bytes.
        unsafe { core::ptr::copy_nonoverlapping(src, dst, len - bursts) };
    }
}
