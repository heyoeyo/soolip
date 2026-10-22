use memmap2::MmapMut;

pub const BYTES_PER_PIXEL: usize = 4;
pub const BPP_I32: i32 = BYTES_PER_PIXEL as i32;

/// A BGRA (Argb8888) pixel buffer that owns its mmap and remembers its
/// dimensions, so drawing calls don't need them passed in.
pub struct PixelBuffer {
    pub pixels: MmapMut,
    width: i32,
    height: i32,
}

impl PixelBuffer {
    pub fn new(pixels: MmapMut, buffer_wh: (i32, i32)) -> Self {
        Self {
            pixels,
            width: buffer_wh.0,
            height: buffer_wh.1,
        }
    }

    /// Fills the entire buffer with a solid BGRA color.
    pub fn fill(&mut self, color_bgra: [u8; BYTES_PER_PIXEL]) {
        for pixel in self.pixels.chunks_exact_mut(BYTES_PER_PIXEL) {
            pixel.copy_from_slice(&color_bgra);
        }
    }

    /// Fills the full-width rows from `y1` (inclusive) to `y2` (exclusive) with
    /// a solid BGRA color, clipped to the buffer bounds.
    pub fn fill_rows(&mut self, (y1, y2): (i32, i32), color_bgra: [u8; BYTES_PER_PIXEL]) {
        let y1 = y1.max(0);
        let y2 = y2.min(self.height);
        if y1 >= y2 {
            return;
        }

        let start = (y1 * self.width * BPP_I32) as usize;
        let end = (y2 * self.width * BPP_I32) as usize;
        for pixel in self.pixels[start..end].chunks_exact_mut(BYTES_PER_PIXEL) {
            pixel.copy_from_slice(&color_bgra);
        }
    }

    /// Draws a 1px-wide vertical line at column `x` from `y1` (inclusive) to
    /// `y2` (exclusive), clipped to the buffer bounds.
    pub fn draw_vline(&mut self, x: i32, (y1, y2): (i32, i32), color_bgra: [u8; BYTES_PER_PIXEL]) {
        if x < 0 || x >= self.width {
            return;
        }
        for y in y1.max(0)..y2.min(self.height) {
            let offset = ((y * self.width + x) * BPP_I32) as usize;
            self.pixels[offset..offset + BYTES_PER_PIXEL].copy_from_slice(&color_bgra);
        }
    }

    pub fn get_wh(&self) -> (i32, i32) {
        return (self.width, self.height);
    }
}
