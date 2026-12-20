//! The framebuffer as the renderer's [`Display`]: RGB565 pixels written
//! one line span at a time.

use vts_core::{Display, Rgb};

use crate::cpu;
use crate::fb::Framebuffer;

pub struct FbDisplay {
    pub fb: Framebuffer,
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
        unsafe { core::ptr::copy_nonoverlapping(pixels.as_ptr(), at as *mut u16, n) }
    }

    fn present(&mut self) {
        // Drain the write buffer, so the frame is in memory for the GPU.
        cpu::dsb();
    }
}
