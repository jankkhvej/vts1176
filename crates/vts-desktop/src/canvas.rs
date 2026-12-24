//! A 0RGB pixel buffer as a [`Display`], shared by the window and the
//! headless script mode.

use vts_core::{Display, Rgb};

pub(crate) struct Canvas {
    pub pixels: Vec<u32>,
    pub width: usize,
    pub height: usize,
}

impl Canvas {
    pub(crate) fn new(width: usize, height: usize) -> Self {
        Canvas {
            pixels: vec![0; width * height],
            width,
            height,
        }
    }
}

impl Display for Canvas {
    type Pixel = u32;

    fn size(&self) -> (u32, u32) {
        (self.width as u32, self.height as u32)
    }

    fn pixel(&self, c: Rgb) -> u32 {
        u32::from(c.r) << 16 | u32::from(c.g) << 8 | u32::from(c.b)
    }

    fn write_span(&mut self, x: u32, y: u32, pixels: &[u32]) {
        let at = y as usize * self.width + x as usize;
        self.pixels[at..at + pixels.len()].copy_from_slice(pixels);
    }

    fn present(&mut self) {}
}
