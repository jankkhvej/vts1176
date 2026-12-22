//! The framebuffer as the renderer's [`Display`]: RGB565 pixels written
//! one line span at a time.

use vts_core::{Display, Rgb};

use crate::cpu;
use crate::fb::Framebuffer;

/// How spans are copied into the framebuffer (`vts.fbcopy=`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FbCopy {
    /// Load and store multiples of 8 words where source, target and
    /// length allow ([`cpu::copy_bursts`]), the rest with `memcpy`.
    Bursts,
    /// `memcpy` only (single stores).
    Memcpy,
}

impl FbCopy {
    pub fn from_arg(s: &str) -> Option<FbCopy> {
        match s {
            "bursts" => Some(FbCopy::Bursts),
            "memcpy" => Some(FbCopy::Memcpy),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            FbCopy::Bursts => "bursts",
            FbCopy::Memcpy => "memcpy",
        }
    }
}

pub struct FbDisplay {
    pub fb: Framebuffer,
    pub copy: FbCopy,
}

impl Display for FbDisplay {
    type Pixel = u16;

    fn size(&self) -> (u32, u32) {
        (self.fb.width, self.fb.height)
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
        let at = self.fb.base + (y * self.fb.pitch) as usize + x as usize * 2;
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
}

/// Copy `len` bytes to the framebuffer, in bursts if `copy` says so and
/// both ends are word aligned.
///
/// # Safety
///
/// As for `core::ptr::copy_nonoverlapping`.
pub unsafe fn copy_span(copy: FbCopy, dst: *mut u8, src: *const u8, len: usize) {
    let bursts = if copy == FbCopy::Bursts && dst as usize % 4 == 0 && src as usize % 4 == 0 {
        len - len % cpu::BURST
    } else {
        0
    };
    // SAFETY: the caller's contract; `bursts` is a multiple of BURST no
    // larger than len, with both pointers word aligned.
    unsafe {
        cpu::copy_bursts(dst, src, bursts);
        if bursts < len {
            core::ptr::copy_nonoverlapping(src.add(bursts), dst.add(bursts), len - bursts);
        }
    }
}
