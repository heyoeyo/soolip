use memmap2::MmapMut;

use crate::imports::layout::Rect;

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
        Self { pixels, width: buffer_wh.0, height: buffer_wh.1 }
    }

    /// Fills the entire buffer with a solid BGRA color.
    pub fn fill(&mut self, color_bgra: [u8; BYTES_PER_PIXEL]) {
        for pixel in self.pixels.chunks_exact_mut(BYTES_PER_PIXEL) {
            pixel.copy_from_slice(&color_bgra);
        }
    }

    /// Fills `rect` with a solid BGRA color, clipped to the buffer bounds.
    pub fn fill_rect(&mut self, rect: Rect, color_bgra: [u8; BYTES_PER_PIXEL]) {
        let x1 = rect.x.max(0);
        let x2 = rect.right().min(self.width);
        let y1 = rect.y.max(0);
        let y2 = rect.bottom().min(self.height);
        if x1 >= x2 || y1 >= y2 {
            return;
        }

        for y in y1..y2 {
            let start = ((y * self.width + x1) * BPP_I32) as usize;
            let end = ((y * self.width + x2) * BPP_I32) as usize;
            for pixel in self.pixels[start..end].chunks_exact_mut(BYTES_PER_PIXEL) {
                pixel.copy_from_slice(&color_bgra);
            }
        }
    }

    /// Draws a `thickness`-wide frame along the buffer's outer edge.
    pub fn draw_border(&mut self, thickness: i32, color_bgra: [u8; BYTES_PER_PIXEL]) {
        let (w, h) = (self.width, self.height);
        let side_h = h - 2 * thickness; // Side strips sit between the top and bottom ones
        for strip in [
            Rect { x: 0, y: 0, w, h: thickness },
            Rect { x: 0, y: h - thickness, w, h: thickness },
            Rect { x: 0, y: thickness, w: thickness, h: side_h },
            Rect { x: w - thickness, y: thickness, w: thickness, h: side_h },
        ] {
            self.fill_rect(strip, color_bgra);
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

    /// Draws `icon`, a `size` x `size` square of premultiplied BGRA pixels, with
    /// its top-left corner at `(x, y)`, clipped to the buffer bounds (the
    /// position may be partly or fully off-screen). Uses the premultiplied
    /// "over" blend: `dst = src + dst * (1 - src_alpha)`.
    pub fn draw_icon(&mut self, icon: &[u8], size: i32, (x, y): (i32, i32)) {
        assert_eq!(
            icon.len(),
            (size * size * BPP_I32) as usize,
            "icon isn't size x size pixels"
        );
        let (icon_w, icon_h) = (size, size);
        let x1 = x.max(0);
        let x2 = (x + icon_w).min(self.width);
        let y1 = y.max(0);
        let y2 = (y + icon_h).min(self.height);
        if x1 >= x2 || y1 >= y2 {
            return;
        }

        let row_bytes = (x2 - x1) as usize * BYTES_PER_PIXEL;
        for dst_y in y1..y2 {
            let src_start = (((dst_y - y) * icon_w + (x1 - x)) * BPP_I32) as usize;
            let dst_start = ((dst_y * self.width + x1) * BPP_I32) as usize;
            let src_row = &icon[src_start..src_start + row_bytes];
            let dst_row = &mut self.pixels[dst_start..dst_start + row_bytes];

            for (dst, src) in dst_row
                .chunks_exact_mut(BYTES_PER_PIXEL)
                .zip(src_row.chunks_exact(BYTES_PER_PIXEL))
            {
                match src[3] {
                    0xFF => dst.copy_from_slice(src),
                    0x00 => {}
                    alpha => {
                        let inv_alpha = 255 - alpha as u32;
                        for (d, s) in dst.iter_mut().zip(src) {
                            // Rounded divide by 255; saturating guards against
                            // malformed (non-premultiplied) source data.
                            let faded = ((*d as u32 * inv_alpha + 127) / 255) as u8;
                            *d = s.saturating_add(faded);
                        }
                    }
                }
            }
        }
    }

    pub fn get_wh(&self) -> (i32, i32) {
        return (self.width, self.height);
    }
}
