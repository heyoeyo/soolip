use memmap2::{MmapMut, MmapOptions};
use std::os::fd::OwnedFd;

use crate::imports;
use imports::config::debug::SHOW_DRAWN_REGIONS;
use imports::layout::Rect;

pub const BYTES_PER_PIXEL: usize = 4;
pub const BPP_I32: i32 = BYTES_PER_PIXEL as i32;

/// A BGRA (Argb8888) pixel buffer that owns its mmap and remembers its
/// dimensions, so drawing calls don't need them passed in.
/// The buffer can cover just part of the window: `origin` is where its top-left pixel sits in window coordinates, and
/// all drawing calls take window coordinates (so a layer that's inset from the window can share the same layout)
pub struct PixelBuffer {
    pub pixels: MmapMut,
    width: i32,
    height: i32,
    origin_xy: (i32, i32),
    debug_drawn_rects: Vec<Rect>, // Only used for debugging
}

/// Maps a buffer-sized piece of an (already sized) shm fd for pixel writes, starting `byte_offset` bytes in
/// If `populate` is set every page is pre-faulted up front (so the first full draw doesn't take a page fault per
/// 4KiB). Only do that for buffers we expect to fully draw
pub fn map_shm(shm_fd: &OwnedFd, byte_offset: usize, buffer_wh: (i32, i32), populate: bool) -> PixelBuffer {
    let mut options = MmapOptions::new();
    options
        .offset(byte_offset as u64)
        .len((buffer_wh.0 * buffer_wh.1) as usize * BYTES_PER_PIXEL);
    if populate {
        options.populate();
    }
    // Safety: The fd is a private memfd, so nothing outside our process truncates it while mapped
    let pixels = unsafe { options.map_mut(shm_fd) }.expect("Failed to mmap shm memfd");
    PixelBuffer::new(pixels, buffer_wh)
}

/// An anonymous zeroed mapping big enough for a BGRA buffer of the given size
fn map_anon_pixels(buffer_wh: (i32, i32), populate: bool) -> MmapMut {
    let num_bytes = (buffer_wh.0 * buffer_wh.1) as usize * BYTES_PER_PIXEL;
    let mut options = MmapOptions::new();
    options.len(num_bytes);
    if populate {
        options.populate();
    }
    options.map_anon().expect("Failed to mmap pixel buffer")
}

/// Mixes two opaque colors: `weight_b` of 0 gives `a`, 1 gives `b` (clamped)
fn mix_colors(a: [u8; BYTES_PER_PIXEL], b: [u8; BYTES_PER_PIXEL], weight_b: f32) -> [u8; BYTES_PER_PIXEL] {
    let weight_b = (weight_b.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    let mut mixed = a;
    for (out, (&a_ch, &b_ch)) in mixed.iter_mut().zip(a.iter().zip(b.iter())) {
        *out = ((a_ch as u32 * (255 - weight_b) + b_ch as u32 * weight_b + 127) / 255) as u8;
    }
    mixed
}

impl PixelBuffer {
    pub fn new(pixels: MmapMut, buffer_wh: (i32, i32)) -> Self {
        Self {
            pixels,
            width: buffer_wh.0,
            height: buffer_wh.1,
            origin_xy: (0, 0),
            debug_drawn_rects: Vec::new(),
        }
    }

    /// Notes that `rect` (in window coordinates) was written to. Does nothing when the debug flag is off
    pub fn record_debug_draw(&mut self, rect: Rect) {
        if SHOW_DRAWN_REGIONS {
            self.debug_drawn_rects.push(rect);
        }
    }

    /// Like `record_debug_draw`, for an area that's already clipped and in this buffer's own pixel coordinates
    fn record_debug_drawn_local(&mut self, (x1, y1, x2, y2): (i32, i32, i32, i32)) {
        if SHOW_DRAWN_REGIONS {
            let origin_xy = self.origin_xy;
            self.record_debug_draw(Rect::new((x1 + origin_xy.0, y1 + origin_xy.1), (x2 - x1, y2 - y1)));
        }
    }

    /// Hands over the areas recorded by `record_debug_draw` since the last call
    pub fn take_debug_drawn_rects(&mut self) -> Vec<Rect> {
        std::mem::take(&mut self.debug_drawn_rects)
    }

    /// Sets where this buffer's top-left pixel is in window coordinates (see the struct docs)
    pub fn with_origin(mut self, origin_xy: (i32, i32)) -> Self {
        self.origin_xy = origin_xy;
        self
    }

    /// The part of the window this buffer covers, in window coordinates
    pub fn get_rect(&self) -> Rect {
        Rect::new(self.origin_xy, (self.width, self.height))
    }

    /// `rect` (in window coordinates) in this buffer's own pixel coordinates
    fn to_local_rect(&self, rect: Rect) -> Rect {
        Rect {
            x: rect.x - self.origin_xy.0,
            y: rect.y - self.origin_xy.1,
            ..rect
        }
    }

    /// A zeroed anonymous buffer, with pages faulted in lazily (good for buffers we might only partly touch)
    #[cfg(test)]
    pub fn new_anon(buffer_wh: (i32, i32)) -> Self {
        Self::new(map_anon_pixels(buffer_wh, false), buffer_wh)
    }

    /// A zeroed anonymous buffer with all pages pre-faulted (good for buffers we'll fully draw)
    pub fn new_anon_populated(buffer_wh: (i32, i32)) -> Self {
        Self::new(map_anon_pixels(buffer_wh, true), buffer_wh)
    }

    /// Fills the entire buffer with a solid BGRA color.
    pub fn fill(&mut self, color_bgra: [u8; BYTES_PER_PIXEL]) {
        for pixel in self.pixels.chunks_exact_mut(BYTES_PER_PIXEL) {
            pixel.copy_from_slice(&color_bgra);
        }
    }

    /// Fills `rect` with a solid BGRA color, clipped to the buffer bounds.
    pub fn fill_rect(&mut self, rect: Rect, color_bgra: [u8; BYTES_PER_PIXEL]) {
        let rect = self.to_local_rect(rect);
        let x1 = rect.x.max(0);
        let x2 = rect.right().min(self.width);
        let y1 = rect.y.max(0);
        let y2 = rect.bottom().min(self.height);
        if x1 >= x2 || y1 >= y2 {
            return;
        }
        self.record_debug_drawn_local((x1, y1, x2, y2));

        // Draw the first row pixel-by-pixel
        let row_bytes = (self.width * BPP_I32) as usize;
        let first_start = (y1 * self.width + x1) as usize * BYTES_PER_PIXEL;
        let first_end = (y1 * self.width + x2) as usize * BYTES_PER_PIXEL;
        for pixel in self.pixels[first_start..first_end].chunks_exact_mut(BYTES_PER_PIXEL) {
            pixel.copy_from_slice(&color_bgra);
        }

        // Copy that row's span into the remaining rows (a memcpy, ~1.7x faster than drawing each row)
        for row_idx in 1..(y2 - y1) as usize {
            self.pixels
                .copy_within(first_start..first_end, first_start + row_idx * row_bytes);
        }
    }

    /// Makes `rect` fully transparent, clipped to the buffer bounds
    pub fn clear_rect(&mut self, rect: Rect) {
        let rect = self.to_local_rect(rect);
        let x1 = rect.x.max(0);
        let x2 = rect.right().min(self.width);
        let y1 = rect.y.max(0);
        let y2 = rect.bottom().min(self.height);
        if x1 >= x2 || y1 >= y2 {
            return;
        }
        self.record_debug_drawn_local((x1, y1, x2, y2));

        let row_bytes = (self.width * BPP_I32) as usize;
        for row_idx in y1 as usize..y2 as usize {
            let row_start = row_idx * row_bytes;
            self.pixels[row_start + x1 as usize * BYTES_PER_PIXEL..row_start + x2 as usize * BYTES_PER_PIXEL].fill(0);
        }
    }

    /// Draws a `thickness`-wide frame along the buffer's outer edge.
    /// Note: Only meant for a buffer that covers the whole window (its edge is the window's edge)
    pub fn draw_border(&mut self, thickness: i32, color_bgra: [u8; BYTES_PER_PIXEL]) {
        debug_assert_eq!(
            self.origin_xy,
            (0, 0),
            "draw_border needs a buffer covering the whole window"
        );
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

    /// Rounds the buffer's 4 corners with radius `radius`: pixels outside the curve become transparent (with an
    /// anti-aliased edge), and pixels between the curve and the inner arc of the border are drawn as concentric
    /// `rings` (`(thickness, color_bgra)`, outermost first), with anti-aliased boundaries between rings. Pixels
    /// inside the innermost ring are left untouched (so its inner edge is not anti-aliased)
    /// Note: If the rings are thicker than `radius`, the innermost ones are cut short (the corner is all ring)
    /// Note: Only meant for a buffer that covers the whole window (the corners are the window's corners)
    pub fn draw_rounded_corners(&mut self, radius: i32, rings: &[(i32, [u8; BYTES_PER_PIXEL])]) {
        debug_assert_eq!(
            self.origin_xy,
            (0, 0),
            "corners need a buffer covering the whole window"
        );
        if radius <= 0 {
            return;
        }
        let (w, h) = (self.width, self.height);

        // Work in doubled coordinates, so pixel centers are integers and only edge pixels need a square root
        let outer_in_sq = (2 * radius - 1).pow(2); // Squared distances at or below this are fully inside the curve
        let outer_out_sq = (2 * radius + 1).pow(2); // ...and at or above this are fully outside it

        // Compute the top-left quadrant, and mirror each pixel into the other three corners
        for py in 0..radius {
            for px in 0..radius {
                let (dx2, dy2) = (2 * radius - (2 * px + 1), 2 * radius - (2 * py + 1));
                let dist_sq = dx2 * dx2 + dy2 * dy2;

                // Find the ring this pixel is in (none means it's inside the border, so it's content)
                let mut outer_radius = radius;
                let mut found_ring = None;
                for (ring_idx, &(thickness, _)) in rings.iter().enumerate() {
                    let inner_radius = (outer_radius - thickness).max(0);
                    if dist_sq > (2 * inner_radius).pow(2) {
                        found_ring = Some((ring_idx, outer_radius, inner_radius));
                        break;
                    }
                    outer_radius = inner_radius;
                }
                let Some((ring_idx, outer_radius, inner_radius)) = found_ring else {
                    continue;
                };
                let mut pixel = rings[ring_idx].1;

                // Smooth the boundaries shared with the neighboring rings by mixing in their color near the boundary
                // Note: The innermost ring's inner edge (against the content, whose color we don't know) stays hard
                let near_inner =
                    ring_idx + 1 < rings.len() && inner_radius > 0 && dist_sq < (2 * inner_radius + 1).pow(2);
                let near_outer = ring_idx > 0 && dist_sq > (2 * outer_radius - 1).pow(2);
                if near_inner || near_outer {
                    let dist = (dist_sq as f32).sqrt() / 2.0;
                    if near_inner {
                        pixel = mix_colors(rings[ring_idx + 1].1, pixel, dist - inner_radius as f32 + 0.5);
                    }
                    if near_outer {
                        pixel = mix_colors(rings[ring_idx - 1].1, pixel, outer_radius as f32 + 0.5 - dist);
                    }
                }

                // Scale by coverage (premultiplied alpha), which is only partial on the curve's edge pixels
                let alpha = if dist_sq >= outer_out_sq {
                    0
                } else if dist_sq <= outer_in_sq {
                    255
                } else {
                    let dist = (dist_sq as f32).sqrt() / 2.0;
                    ((radius as f32 + 0.5 - dist) * 255.0 + 0.5) as u32
                };
                if alpha < 255 {
                    for channel in pixel.iter_mut() {
                        *channel = ((*channel as u32 * alpha + 127) / 255) as u8;
                    }
                }

                for (x, y) in [(px, py), (w - 1 - px, py), (px, h - 1 - py), (w - 1 - px, h - 1 - py)] {
                    let offset = ((y * w + x) * BPP_I32) as usize;
                    self.pixels[offset..offset + BYTES_PER_PIXEL].copy_from_slice(&pixel);
                }
            }
        }
    }

    /// Draws an unfilled box along the inside edge of `rect`, clipped to the buffer bounds.
    pub fn draw_rect_outline(&mut self, rect: Rect, thickness: i32, color_bgra: [u8; BYTES_PER_PIXEL]) {
        for strip in rect.get_outline_strips(thickness) {
            self.fill_rect(strip, color_bgra);
        }
    }

    /// Fills `rect` with diagonal ('/') lines, clipped to the buffer bounds
    pub fn fill_rect_hatched(&mut self, rect: Rect, spacing: i32, thickness: i32, color_bgra: [u8; BYTES_PER_PIXEL]) {
        let rect = self.to_local_rect(rect);

        // Bail on bad settings
        let spacing = spacing.max(1);
        let thickness = thickness.clamp(0, spacing);
        if thickness == 0 {
            return;
        }

        // Get drawing boundaries (in absolute pixel coords.)
        let x_min = rect.x.max(0);
        let x_max = rect.right().min(self.width);
        let y_min = rect.y.max(0);
        let y_max = rect.bottom().min(self.height);
        if x_min >= x_max || y_min >= y_max {
            return;
        }

        // Offset used to make pattern 'centered' or symmetric-ish
        let x_cen_offset = rect.w / 2 + rect.h / 2 - (thickness - 1) / 2;

        // Draw evenly spaced bands of filled pixels on each row, offset by 1 pixel each time to create diagonal
        let num_row_bytes = (self.width * BPP_I32) as usize;
        for y in y_min..y_max {
            let row_px_idx = y as usize * num_row_bytes;
            let row_bytes = &mut self.pixels[row_px_idx..(row_px_idx + num_row_bytes)];

            // Note: The first line may start left of rectangle (so a partly clipped line is still drawn)
            let phase_at_x1 = (x_min - rect.x + y - rect.y - x_cen_offset).rem_euclid(spacing);
            let first_line_x = x_min - phase_at_x1;
            for line_x in (first_line_x..x_max).step_by(spacing as usize) {
                let col_x1 = line_x.max(x_min);
                let col_x2 = (line_x + thickness).min(x_max);
                if col_x1 < col_x2 {
                    let col_bytes = &mut row_bytes[(col_x1 * BPP_I32) as usize..(col_x2 * BPP_I32) as usize];
                    for pixel in col_bytes.chunks_exact_mut(BYTES_PER_PIXEL) {
                        pixel.copy_from_slice(&color_bgra);
                    }
                }
            }
        }
    }

    /// Draws a 1px-tall horizontal line at row `y` from `x1` (inclusive) to `x2` (exclusive)
    pub fn draw_hline(&mut self, y: i32, (x1, x2): (i32, i32), color_bgra: [u8; BYTES_PER_PIXEL]) {
        let (y, x1, x2) = (y - self.origin_xy.1, x1 - self.origin_xy.0, x2 - self.origin_xy.0);
        if y < 0 || y >= self.height {
            return;
        }
        for x in x1.max(0)..x2.min(self.width) {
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
        let (x, y) = (x - self.origin_xy.0, y - self.origin_xy.1);
        let x1 = x.max(0);
        let x2 = (x + icon_w).min(self.width);
        let y1 = y.max(0);
        let y2 = (y + icon_h).min(self.height);
        if x1 >= x2 || y1 >= y2 {
            return;
        }
        self.record_debug_drawn_local((x1, y1, x2, y2));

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
                    255 => dst.copy_from_slice(src),
                    0 => {}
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

    /// Draws an icon in a single (tint) color. Used to ensure consistent icon coloring (e.g. matched with text)
    pub fn draw_icon_tinted(&mut self, icon_pixel_data: &[u8], size: i32, (x, y): (i32, i32), color_bgr: [u8; 3]) {
        assert_eq!(
            icon_pixel_data.len(),
            (size * size * BPP_I32) as usize,
            "icon isn't size x size pixels"
        );
        let (x, y) = (x - self.origin_xy.0, y - self.origin_xy.1);
        let x1 = x.max(0);
        let x2 = (x + size).min(self.width);
        let y1 = y.max(0);
        let y2 = (y + size).min(self.height);
        if x1 >= x2 || y1 >= y2 {
            return;
        }
        self.record_debug_drawn_local((x1, y1, x2, y2));

        // Blit icon pixel data into buffer
        let num_bytes_per_row = (x2 - x1) as usize * BYTES_PER_PIXEL;
        for out_y in y1..y2 {
            let inp_row_start_idx = (((out_y - y) * size + (x1 - x)) * BPP_I32) as usize;
            let out_row_start_idx = ((out_y * self.width + x1) * BPP_I32) as usize;
            let src_row_bytes = &icon_pixel_data[inp_row_start_idx..inp_row_start_idx + num_bytes_per_row];
            let out_row_bytes = &mut self.pixels[out_row_start_idx..out_row_start_idx + num_bytes_per_row];

            // Copy pixels column-by-column, with alpha blending
            for (out, inp) in out_row_bytes
                .chunks_exact_mut(BYTES_PER_PIXEL)
                .zip(src_row_bytes.chunks_exact(BYTES_PER_PIXEL))
            {
                let alpha = inp[3] as u32;
                if alpha == 0 {
                    continue;
                }
                // Rounded divide by 255 of the blend: dst = tint * alpha + dst * (1 - alpha)
                // Note: The destination is premultiplied, so its alpha blends the same way (as a fully opaque source)
                for (d, tint) in out.iter_mut().zip(color_bgr) {
                    *d = ((tint as u32 * alpha + *d as u32 * (255 - alpha) + 127) / 255) as u8;
                }
                out[3] = ((255 * alpha + out[3] as u32 * (255 - alpha) + 127) / 255) as u8;
            }
        }
    }

    /// Copies `src_bgra`, rows of fully opaque pixels that are `src_w` wide, with its top-left corner at `(x, y)`,
    /// clipped to the buffer bounds. Unlike `draw_icon` this doesn't blend, so it replaces what was there
    pub fn copy_pixels_in(&mut self, src_bgra: &[u8], src_w: i32, (x, y): (i32, i32)) {
        assert!(src_w > 0, "source width must be positive");
        let src_h = src_bgra.len() as i32 / (src_w * BPP_I32);
        let (x, y) = (x - self.origin_xy.0, y - self.origin_xy.1);
        let x1 = x.max(0);
        let x2 = (x + src_w).min(self.width);
        let y1 = y.max(0);
        let y2 = (y + src_h).min(self.height);
        if x1 >= x2 || y1 >= y2 {
            return;
        }
        self.record_debug_drawn_local((x1, y1, x2, y2));

        let num_row_bytes = (x2 - x1) as usize * BYTES_PER_PIXEL;
        for dst_y in y1..y2 {
            let src_start = (((dst_y - y) * src_w + (x1 - x)) * BPP_I32) as usize;
            let dst_start = ((dst_y * self.width + x1) * BPP_I32) as usize;
            self.pixels[dst_start..dst_start + num_row_bytes]
                .copy_from_slice(&src_bgra[src_start..src_start + num_row_bytes]);
        }
    }

    /// Copies a block of rows from one location to another in the same buffer. This has the effect of translating
    /// some part of the buffer image up or down. The start and end locations can overlap.
    pub fn copy_rows(&mut self, num_rows: i32, copy_from_y: i32, copy_to_y: i32) {
        let (copy_from_y, copy_to_y) = (copy_from_y - self.origin_xy.1, copy_to_y - self.origin_xy.1);

        // Bail if we would copy out-of-bounds
        if num_rows <= 0
            || copy_from_y < 0
            || copy_to_y < 0
            || (copy_from_y + num_rows) > self.height
            || (copy_to_y + num_rows) > self.height
        {
            return;
        }

        self.record_debug_drawn_local((0, copy_to_y, self.width, copy_to_y + num_rows));

        let row_bytes = (self.width * BPP_I32) as usize;
        let src_start = copy_from_y as usize * row_bytes;
        let num_bytes = num_rows as usize * row_bytes;
        self.pixels
            .copy_within(src_start..src_start + num_bytes, copy_to_y as usize * row_bytes);
    }

    /// Like `copy_rows`, but only copies the `width` pixels starting at column `x` of each row (in window
    /// coordinates), leaving the rest of the destination rows as they are. The rows can overlap, as for `copy_rows`
    pub fn copy_rect_rows(&mut self, x: i32, width: i32, num_rows: i32, copy_from_y: i32, copy_to_y: i32) {
        let (origin_x, origin_y) = self.origin_xy;
        let (x, copy_from_y, copy_to_y) = (x - origin_x, copy_from_y - origin_y, copy_to_y - origin_y);

        // Bail if we would copy out-of-bounds
        if width <= 0
            || num_rows <= 0
            || x < 0
            || x + width > self.width
            || copy_from_y < 0
            || copy_to_y < 0
            || (copy_from_y + num_rows) > self.height
            || (copy_to_y + num_rows) > self.height
        {
            return;
        }

        self.record_debug_drawn_local((x, copy_to_y, x + width, copy_to_y + num_rows));

        // Note: Copying down goes bottom-up (and up goes top-down), so rows that overlap aren't overwritten early
        let (row_bytes, num_pixel_bytes) = ((self.width * BPP_I32) as usize, (width * BPP_I32) as usize);
        let x_offset = x as usize * BYTES_PER_PIXEL;
        let mut copy_row = |row_offset: i32| {
            let src_start = (copy_from_y + row_offset) as usize * row_bytes + x_offset;
            let dst_start = (copy_to_y + row_offset) as usize * row_bytes + x_offset;
            self.pixels
                .copy_within(src_start..src_start + num_pixel_bytes, dst_start);
        };
        if copy_to_y > copy_from_y {
            (0..num_rows).rev().for_each(&mut copy_row);
        } else {
            (0..num_rows).for_each(&mut copy_row);
        }
    }

    pub fn get_wh(&self) -> (i32, i32) {
        return (self.width, self.height);
    }

    pub fn get_origin(&self) -> (i32, i32) {
        self.origin_xy
    }
}

#[cfg(test)]
mod tests {
    use super::{BYTES_PER_PIXEL, PixelBuffer};
    use crate::imports::layout::Rect;

    const LINE_COLOR_BGRA: [u8; BYTES_PER_PIXEL] = [1, 2, 3, 4];

    /// An empty (all zero) buffer
    fn new_buffer(width: i32, height: i32) -> PixelBuffer {
        PixelBuffer::new_anon((width, height))
    }

    /// The buffer as text, one string per row, where '#' is a pixel with the line color and '.' is anything else
    fn get_rows(buffer: &PixelBuffer) -> Vec<String> {
        buffer
            .pixels
            .chunks_exact(buffer.width as usize * BYTES_PER_PIXEL)
            .map(|row_bytes| {
                row_bytes
                    .chunks_exact(BYTES_PER_PIXEL)
                    .map(|pixel| if pixel == LINE_COLOR_BGRA { '#' } else { '.' })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn filled_rects_are_clipped_to_the_buffer() {
        let mut buffer = new_buffer(5, 3);
        buffer.fill_rect(Rect::new((-1, 1), (3, 5)), LINE_COLOR_BGRA);
        assert_eq!(get_rows(&buffer), [".....", "##...", "##..."]);

        // Fully off the buffer
        buffer.fill_rect(Rect::new((9, 9), (3, 3)), LINE_COLOR_BGRA);
        assert_eq!(get_rows(&buffer), [".....", "##...", "##..."]);
    }

    #[test]
    fn drawing_uses_window_coordinates_when_the_buffer_has_an_origin() {
        // A 4x3 buffer that sits at (10, 20) in the window
        let mut buffer = new_buffer(4, 3).with_origin((10, 20));
        assert_eq!(buffer.get_rect().right(), 14);
        buffer.fill_rect(Rect::new((11, 21), (2, 1)), LINE_COLOR_BGRA);
        assert_eq!(get_rows(&buffer), ["....", ".##.", "...."]);

        // Anything left of or above the buffer's part of the window is clipped
        buffer.fill_rect(Rect::new((0, 0), (10, 30)), LINE_COLOR_BGRA);
        buffer.fill_rect(Rect::new((0, 0), (30, 20)), LINE_COLOR_BGRA);
        assert_eq!(get_rows(&buffer), ["....", ".##.", "...."]);

        // Lines, copies and clears follow the same coordinates
        buffer.fill_rect(Rect::new((10, 20), (1, 3)), LINE_COLOR_BGRA);
        buffer.draw_hline(22, (12, 14), LINE_COLOR_BGRA);
        assert_eq!(get_rows(&buffer), ["#...", "###.", "#.##"]);
        buffer.clear_rect(Rect::new((9, 21), (3, 5)));
        assert_eq!(get_rows(&buffer), ["#...", "..#.", "..##"]);
        buffer.copy_rows(1, 22, 20);
        assert_eq!(get_rows(&buffer), ["..##", "..#.", "..##"]);
    }

    #[test]
    fn copied_pixels_replace_whatever_was_there_and_are_clipped() {
        // Two rows of 3 pixels, where '#' pixels are the line color and the others are zero
        let on = LINE_COLOR_BGRA;
        let off = [0u8; BYTES_PER_PIXEL];
        let src: Vec<u8> = [on, off, on, off, on, off].concat();

        let mut buffer = new_buffer(4, 3);
        buffer.fill_rect(Rect::new((0, 0), (4, 3)), LINE_COLOR_BGRA);
        buffer.copy_pixels_in(&src, 3, (1, 1));
        assert_eq!(get_rows(&buffer), ["####", "##.#", "#.#."]);

        // Partly off the left/top edge, and fully off the buffer
        let mut clipped_buffer = new_buffer(4, 3);
        clipped_buffer.copy_pixels_in(&src, 3, (-1, -1));
        assert_eq!(get_rows(&clipped_buffer), ["#...", "....", "...."]);
        clipped_buffer.copy_pixels_in(&src, 3, (9, 9));
        assert_eq!(get_rows(&clipped_buffer), ["#...", "....", "...."]);
    }

    #[test]
    fn copied_rows_can_overlap_in_either_direction() {
        // Rows of increasing brightness, so a row copied in the wrong order would show up as a wrong value
        let mut buffer = new_buffer(2, 4);
        for (y, row_bytes) in buffer.pixels.chunks_exact_mut(2 * BYTES_PER_PIXEL).enumerate() {
            row_bytes.fill(y as u8 + 1);
        }
        let get_row_values = |buffer: &PixelBuffer| -> Vec<u8> {
            buffer
                .pixels
                .chunks_exact(2 * BYTES_PER_PIXEL)
                .map(|row| row[0])
                .collect()
        };

        // Up by one row, then down by one row
        buffer.copy_rows(3, 1, 0);
        assert_eq!(get_row_values(&buffer), [2, 3, 4, 4]);
        buffer.copy_rows(3, 0, 1);
        assert_eq!(get_row_values(&buffer), [2, 2, 3, 4]);

        // Out of bounds does nothing
        buffer.copy_rows(3, 0, 2);
        buffer.copy_rows(3, 2, 0);
        assert_eq!(get_row_values(&buffer), [2, 2, 3, 4]);
    }

    #[test]
    fn copied_rects_only_change_their_columns() {
        // A 6x4 buffer where every pixel's first byte is its own number, so each copy can be checked exactly
        let mut buffer = new_buffer(6, 4);
        for (idx, pixel) in buffer.pixels.chunks_exact_mut(BYTES_PER_PIXEL).enumerate() {
            pixel[0] = idx as u8;
        }
        let get_values =
            |buffer: &PixelBuffer| -> Vec<u8> { buffer.pixels.chunks_exact(BYTES_PER_PIXEL).map(|px| px[0]).collect() };

        // Copy columns 1-2 of rows 2-3 up to rows 0-1: nothing else changes
        buffer.copy_rect_rows(1, 2, 2, 2, 0);
        let mut expected: Vec<u8> = (0..24).collect();
        expected[1..3].copy_from_slice(&[13, 14]);
        expected[7..9].copy_from_slice(&[19, 20]);
        assert_eq!(get_values(&buffer), expected);

        // Overlapping rows going down: row 0 -> 1 and 1 -> 2 must use the old values (here, of columns 0-1)
        let mut overlap_buffer = new_buffer(6, 4);
        for (idx, pixel) in overlap_buffer.pixels.chunks_exact_mut(BYTES_PER_PIXEL).enumerate() {
            pixel[0] = idx as u8;
        }
        overlap_buffer.copy_rect_rows(0, 2, 2, 0, 1);
        let values = get_values(&overlap_buffer);
        assert_eq!(values[6..8], [0, 1]);
        assert_eq!(values[12..14], [6, 7]);

        // Out of bounds does nothing
        let before = get_values(&overlap_buffer);
        overlap_buffer.copy_rect_rows(5, 2, 1, 0, 1);
        overlap_buffer.copy_rect_rows(0, 2, 3, 0, 2);
        assert_eq!(get_values(&overlap_buffer), before);
    }

    #[test]
    fn tinted_icons_use_only_the_alpha_of_the_icon() {
        // Pixels: transparent, half alpha, opaque (the icon's own colors are all black here, but they're ignored)
        let icon = [0, 0, 0, 0, 0, 0, 0, 128, 0, 0, 0, 255];
        let mut buffer = new_buffer(3, 1);
        buffer.fill_rect(Rect::new((0, 0), (3, 1)), [100, 100, 100, 255]);
        buffer.draw_icon_tinted(&icon[..4], 1, (0, 0), [200, 200, 200]);
        buffer.draw_icon_tinted(&icon[4..8], 1, (1, 0), [200, 200, 200]);
        buffer.draw_icon_tinted(&icon[8..12], 1, (2, 0), [1, 2, 3]);
        assert_eq!(
            buffer.pixels[..12],
            [100, 100, 100, 255, 150, 150, 150, 255, 1, 2, 3, 255]
        );

        // Fully off the buffer
        buffer.draw_icon_tinted(&icon[8..12], 1, (-1, 0), [9, 9, 9]);
        buffer.draw_icon_tinted(&icon[8..12], 1, (3, 0), [9, 9, 9]);
        assert_eq!(buffer.pixels[..4], [100, 100, 100, 255]);
    }

    #[test]
    fn hatching_draws_diagonal_lines() {
        let mut buffer = new_buffer(8, 4);
        buffer.fill_rect_hatched(Rect::new((0, 0), (8, 4)), 4, 1, LINE_COLOR_BGRA);
        assert_eq!(get_rows(&buffer), ["..#...#.", ".#...#..", "#...#...", "...#...#"]);

        // Thicker lines are wider along each row
        let mut thick_buffer = new_buffer(8, 2);
        thick_buffer.fill_rect_hatched(Rect::new((0, 0), (8, 2)), 4, 2, LINE_COLOR_BGRA);
        assert_eq!(get_rows(&thick_buffer), [".##..##.", "##..##.."]);
    }

    #[test]
    fn hatching_is_centered_on_the_rect() {
        // The middle pixel (w/2, h/2) is always on a line, including for even sizes and thicknesses
        for (w, h, spacing, thickness) in [(8, 4, 4, 1), (9, 5, 4, 1), (7, 7, 5, 2), (10, 3, 6, 3), (11, 6, 3, 2)] {
            let mut buffer = new_buffer(w, h);
            buffer.fill_rect_hatched(Rect::new((0, 0), (w, h)), spacing, thickness, LINE_COLOR_BGRA);
            let rows = get_rows(&buffer);
            let center_char = rows[(h / 2) as usize].chars().nth((w / 2) as usize);
            assert_eq!(
                center_char,
                Some('#'),
                "size {w}x{h}, spacing {spacing}, thickness {thickness}"
            );
        }
    }

    #[test]
    fn hatching_only_draws_inside_the_rect_and_keeps_its_pattern_when_clipped() {
        // Pattern is counted from the rect's center (not the buffer's), and nothing is drawn outside the rect
        let mut buffer = new_buffer(6, 4);
        buffer.fill_rect_hatched(Rect::new((1, 1), (3, 2)), 4, 1, LINE_COLOR_BGRA);
        assert_eq!(get_rows(&buffer), ["......", "...#..", "..#...", "......"]);

        // Partly off the buffer: the lines match what the un-clipped rect would have drawn
        let mut clipped_buffer = new_buffer(4, 2);
        clipped_buffer.fill_rect_hatched(Rect::new((-2, 0), (6, 2)), 4, 1, LINE_COLOR_BGRA);
        assert_eq!(get_rows(&clipped_buffer), ["..#.", ".#.."]);

        // Fully off the buffer
        let mut off_buffer = new_buffer(4, 2);
        off_buffer.fill_rect_hatched(Rect::new((10, 10), (6, 2)), 4, 1, LINE_COLOR_BGRA);
        assert_eq!(get_rows(&off_buffer), ["....", "...."]);
    }

    #[test]
    fn hatching_handles_odd_sizes() {
        // No thickness draws nothing, and a thickness of at least the spacing fills the rect
        let mut buffer = new_buffer(4, 2);
        buffer.fill_rect_hatched(Rect::new((0, 0), (4, 2)), 3, 0, LINE_COLOR_BGRA);
        assert_eq!(get_rows(&buffer), ["....", "...."]);
        buffer.fill_rect_hatched(Rect::new((0, 0), (4, 2)), 3, 5, LINE_COLOR_BGRA);
        assert_eq!(get_rows(&buffer), ["####", "####"]);

        // Negative thickness draws nothing, and a spacing under 1 counts as 1 (which is a filled rect)
        let mut other_buffer = new_buffer(4, 2);
        other_buffer.fill_rect_hatched(Rect::new((0, 0), (4, 2)), 3, -2, LINE_COLOR_BGRA);
        assert_eq!(get_rows(&other_buffer), ["....", "...."]);
        other_buffer.fill_rect_hatched(Rect::new((0, 0), (4, 2)), 0, 1, LINE_COLOR_BGRA);
        assert_eq!(get_rows(&other_buffer), ["####", "####"]);
    }
}
