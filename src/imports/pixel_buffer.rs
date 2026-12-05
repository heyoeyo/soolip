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

/// Mixes two opaque colors: `weight_b` of 0 gives `a`, 1 gives `b` (clamped)
/// A `size` x `size` square centered within `cell`
fn get_centered_square(cell: Rect, size: i32) -> Rect {
    Rect::new(
        (cell.x + (cell.w - size) / 2, cell.y + (cell.h - size) / 2),
        (size, size),
    )
}

fn mix_colors(a: [u8; BYTES_PER_PIXEL], b: [u8; BYTES_PER_PIXEL], weight_b: f32) -> [u8; BYTES_PER_PIXEL] {
    let weight_b = (weight_b.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    let mut mixed = a;
    for (out, (&a_ch, &b_ch)) in mixed.iter_mut().zip(a.iter().zip(b.iter())) {
        *out = ((a_ch as u32 * (255 - weight_b) + b_ch as u32 * weight_b + 127) / 255) as u8;
    }
    mixed
}

/// Fills `rect` with diagonal ('/') lines, clipped to the `buffer_wh` sized BGRA pixels
pub fn draw_hatched_pattern(
    pixels: &mut [u8],
    buffer_wh: (i32, i32),
    rect: Rect,
    spacing: i32,
    thickness: i32,
    color_bgra: [u8; BYTES_PER_PIXEL],
) {
    // Bail on bad settings
    let spacing = spacing.max(1);
    let thickness = thickness.clamp(0, spacing);
    if thickness == 0 {
        return;
    }

    // Get drawing boundaries (in absolute pixel coords.)
    let x_min = rect.x.max(0);
    let x_max = rect.right().min(buffer_wh.0);
    let y_min = rect.y.max(0);
    let y_max = rect.bottom().min(buffer_wh.1);
    if x_min >= x_max || y_min >= y_max {
        return;
    }

    // Offset used to make pattern 'centered' or symmetric-ish
    let x_cen_offset = rect.w / 2 + rect.h / 2 - (thickness - 1) / 2;

    // Draw evenly spaced bands of filled pixels on each row, offset by 1 pixel each time to create diagonal
    let num_row_bytes = (buffer_wh.0 * BPP_I32) as usize;
    for y in y_min..y_max {
        let row_px_idx = y as usize * num_row_bytes;
        let row_bytes = &mut pixels[row_px_idx..(row_px_idx + num_row_bytes)];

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
    fn record_debug_drawn_local(&mut self, local_rect: Rect) {
        if SHOW_DRAWN_REGIONS {
            let origin_xy = self.origin_xy;
            self.record_debug_draw(Rect {
                x: local_rect.x + origin_xy.0,
                y: local_rect.y + origin_xy.1,
                ..local_rect
            });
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

    /// Clips a region to the buffer bounds. Returns None if completely out-of-bounds
    fn clip_to_buffer(&self, region: Rect) -> Option<Rect> {
        let x1 = region.x.max(0);
        let x2 = region.right().min(self.width);
        let y1 = region.y.max(0);
        let y2 = region.bottom().min(self.height);
        (x1 < x2 && y1 < y2).then(|| Rect::new((x1, y1), (x2 - x1, y2 - y1)))
    }

    /// The number of bytes in one row of the buffer
    fn get_row_bytes(&self) -> usize {
        (self.width * BPP_I32) as usize
    }

    /// A zeroed anonymous buffer (tests only, since real buffers are shm-backed)
    #[cfg(test)]
    pub fn new_anon(buffer_wh: (i32, i32)) -> Self {
        let num_bytes = (buffer_wh.0 * buffer_wh.1) as usize * BYTES_PER_PIXEL;
        let pixels = MmapOptions::new()
            .len(num_bytes)
            .map_anon()
            .expect("Failed to mmap pixel buffer");
        Self::new(pixels, buffer_wh)
    }

    /// Fills the entire buffer with a solid BGRA color.
    pub fn fill(&mut self, color_bgra: [u8; BYTES_PER_PIXEL]) {
        for pixel in self.pixels.chunks_exact_mut(BYTES_PER_PIXEL) {
            pixel.copy_from_slice(&color_bgra);
        }
    }

    /// Fills `rect` with a solid BGRA color, clipped to the buffer bounds.
    pub fn fill_rect(&mut self, rect: Rect, color_bgra: [u8; BYTES_PER_PIXEL]) {
        let Some(clip_rect) = self.clip_to_buffer(self.to_local_rect(rect)) else {
            return;
        };
        self.record_debug_drawn_local(clip_rect);

        // Draw the first row, a whole pixel at a time (as u32s)
        // Note: The cast is aligned, since the buffer is page-aligned and the span starts on a pixel boundary
        let row_bytes = self.get_row_bytes();
        let first_start = (clip_rect.y * self.width + clip_rect.x) as usize * BYTES_PER_PIXEL;
        let first_end = (clip_rect.y * self.width + clip_rect.right()) as usize * BYTES_PER_PIXEL;
        bytemuck::cast_slice_mut::<u8, u32>(&mut self.pixels[first_start..first_end])
            .fill(u32::from_ne_bytes(color_bgra));

        // Copy that row's span into the remaining rows (a memcpy, ~1.7x faster than drawing each row)
        for row_idx in 1..clip_rect.h as usize {
            self.pixels
                .copy_within(first_start..first_end, first_start + row_idx * row_bytes);
        }
    }

    /// Makes `rect` fully transparent, clipped to the buffer bounds
    pub fn clear_rect(&mut self, rect: Rect) {
        let Some(clip_rect) = self.clip_to_buffer(self.to_local_rect(rect)) else {
            return;
        };
        self.record_debug_drawn_local(clip_rect);

        let row_bytes = self.get_row_bytes();
        let (col_start, col_end) = (
            clip_rect.x as usize * BYTES_PER_PIXEL,
            clip_rect.right() as usize * BYTES_PER_PIXEL,
        );
        for row_idx in clip_rect.y as usize..clip_rect.bottom() as usize {
            let row_start = row_idx * row_bytes;
            self.pixels[row_start + col_start..row_start + col_end].fill(0);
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
    /// Note: With `is_anti_aliased` false, ring boundaries and the curve's edge are hard (whole pixels, by center)
    /// Note: `corner_exponent` shapes the curve (2.0 is a circle, larger values give a squircle-like corner)
    pub fn draw_rounded_corners(
        &mut self,
        radius: i32,
        rings: &[(i32, [u8; BYTES_PER_PIXEL])],
        is_anti_aliased: bool,
        corner_exponent: f32,
    ) {
        debug_assert_eq!(
            self.origin_xy,
            (0, 0),
            "corners need a buffer covering the whole window"
        );
        if radius <= 0 {
            return;
        }
        let (w, h) = (self.width, self.height);

        // Distances are measured from the arc's center to the pixel's center, in a generalized norm where each ring
        // boundary is the shape scaled to that ring's radius (exponent 2 is the circle, larger is more squircle-like)
        // To avoid a root per pixel, comparisons are done on the "power sum" (dx^n + dy^n) against each boundary's
        // distance raised to n. The real distance is only found for the few pixels that need it (the AA bands)
        let radius_f = radius as f32;
        let is_circle = corner_exponent == 2.0;
        let to_pow = |dist: f32| {
            let dist = dist.max(0.0);
            if is_circle {
                dist * dist
            } else {
                dist.powf(corner_exponent)
            }
        };
        let to_dist = |pow_sum: f32| {
            if is_circle {
                pow_sum.sqrt()
            } else {
                pow_sum.powf(1.0 / corner_exponent)
            }
        };

        // The x and y offsets take the same values, so each one's power is only computed once
        let offset_pows: Vec<f32> = (0..radius).map(|i| to_pow(radius_f - (i as f32 + 0.5))).collect();

        // Each ring's boundaries, in power space: (outer radius, inner radius, inner boundary, near-inner, near-outer)
        let mut ring_bounds = Vec::with_capacity(rings.len());
        let mut outer_radius = radius;
        for &(thickness, _) in rings {
            let inner_radius = (outer_radius - thickness).max(0);
            let (outer_f, inner_f) = (outer_radius as f32, inner_radius as f32);
            ring_bounds.push((
                outer_radius,
                inner_radius,
                to_pow(inner_f),
                to_pow(inner_f + 0.5),
                to_pow(outer_f - 0.5),
            ));
            outer_radius = inner_radius;
        }
        let (curve_in_pow, curve_pow, curve_out_pow) =
            (to_pow(radius_f - 0.5), to_pow(radius_f), to_pow(radius_f + 0.5));

        // Compute the top-left quadrant, and mirror each pixel into the other three corners
        for py in 0..radius {
            for px in 0..radius {
                let pow_sum = offset_pows[px as usize] + offset_pows[py as usize];

                // Find the ring this pixel is in (none means it's inside the border, so it's content)
                let found_ring = ring_bounds
                    .iter()
                    .position(|&(_, _, inner_pow, _, _)| pow_sum > inner_pow);
                let Some(ring_idx) = found_ring else {
                    break; // Pixels get closer to the center along the row, so the rest of the row is content too
                };
                let (outer_radius, inner_radius, _, near_inner_pow, near_outer_pow) = ring_bounds[ring_idx];
                let mut pixel = rings[ring_idx].1;

                // Smooth the boundaries shared with the neighboring rings by mixing in their color near the boundary
                // Note: The innermost ring's inner edge (against the content, whose color we don't know) stays hard
                let near_inner = ring_idx + 1 < rings.len() && inner_radius > 0 && pow_sum < near_inner_pow;
                let near_outer = ring_idx > 0 && pow_sum > near_outer_pow;
                if is_anti_aliased && (near_inner || near_outer) {
                    let dist = to_dist(pow_sum);
                    if near_inner {
                        pixel = mix_colors(rings[ring_idx + 1].1, pixel, dist - inner_radius as f32 + 0.5);
                    }
                    if near_outer {
                        pixel = mix_colors(rings[ring_idx - 1].1, pixel, outer_radius as f32 + 0.5 - dist);
                    }
                }

                // Scale by coverage (premultiplied alpha), which is only partial on the curve's edge pixels
                let alpha = if !is_anti_aliased {
                    if pow_sum <= curve_pow { 255 } else { 0 }
                } else if pow_sum >= curve_out_pow {
                    0
                } else if pow_sum <= curve_in_pow {
                    255
                } else {
                    ((radius_f + 0.5 - to_dist(pow_sum)).clamp(0.0, 1.0) * 255.0 + 0.5) as u32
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

    /// Draws `icon`, a `size` x `size` square of premultiplied BGRA pixels, centered within `cell`, clipped to the
    /// buffer bounds (the cell may be partly or fully off-screen). Returns the rect the icon covers.
    /// Uses the premultiplied "over" blend: `dst = src + dst * (1 - src_alpha)`.
    pub fn draw_icon(&mut self, icon: &[u8], size: i32, cell: Rect) -> Rect {
        assert_eq!(
            icon.len(),
            (size * size * BPP_I32) as usize,
            "icon isn't size x size pixels"
        );
        let icon_rect = get_centered_square(cell, size);
        let local_rect = self.to_local_rect(icon_rect);
        let Some(clip_rect) = self.clip_to_buffer(local_rect) else {
            return icon_rect;
        };
        self.record_debug_drawn_local(clip_rect);

        let row_bytes = clip_rect.w as usize * BYTES_PER_PIXEL;
        for dst_y in clip_rect.y..clip_rect.bottom() {
            let src_start = (((dst_y - local_rect.y) * size + (clip_rect.x - local_rect.x)) * BPP_I32) as usize;
            let dst_start = ((dst_y * self.width + clip_rect.x) * BPP_I32) as usize;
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
        icon_rect
    }

    /// Draws an icon in a single (tint) color, centered within `cell` (see `draw_icon`). Used to ensure consistent
    /// icon coloring (e.g. matched with text). Returns the rect the icon covers
    pub fn draw_icon_tinted(&mut self, icon: &[u8], size: i32, cell: Rect, color_bgr: [u8; 3]) -> Rect {
        assert_eq!(
            icon.len(),
            (size * size * BPP_I32) as usize,
            "icon isn't size x size pixels"
        );
        let icon_rect = get_centered_square(cell, size);
        let local_rect = self.to_local_rect(icon_rect);
        let Some(clip_rect) = self.clip_to_buffer(local_rect) else {
            return icon_rect;
        };
        self.record_debug_drawn_local(clip_rect);

        let row_bytes = clip_rect.w as usize * BYTES_PER_PIXEL;
        for dst_y in clip_rect.y..clip_rect.bottom() {
            let src_start = (((dst_y - local_rect.y) * size + (clip_rect.x - local_rect.x)) * BPP_I32) as usize;
            let dst_start = ((dst_y * self.width + clip_rect.x) * BPP_I32) as usize;
            let src_row = &icon[src_start..src_start + row_bytes];
            let dst_row = &mut self.pixels[dst_start..dst_start + row_bytes];

            // Copy pixels column-by-column, with alpha blending
            for (dst, src) in dst_row
                .chunks_exact_mut(BYTES_PER_PIXEL)
                .zip(src_row.chunks_exact(BYTES_PER_PIXEL))
            {
                let alpha = src[3] as u32;
                if alpha == 0 {
                    continue;
                }
                // Rounded divide by 255 of the blend: dst = tint * alpha + dst * (1 - alpha)
                // Note: The destination is premultiplied, so its alpha blends the same way (as a fully opaque source)
                for (d, tint) in dst.iter_mut().zip(color_bgr) {
                    *d = ((tint as u32 * alpha + *d as u32 * (255 - alpha) + 127) / 255) as u8;
                }
                dst[3] = ((255 * alpha + dst[3] as u32 * (255 - alpha) + 127) / 255) as u8;
            }
        }
        icon_rect
    }

    /// Copies `src_bgra`, rows of fully opaque pixels that are `src_w` wide, with its top-left corner at `(x, y)`,
    /// clipped to the buffer bounds. Unlike `draw_icon` this doesn't blend, so it replaces what was there
    pub fn copy_pixels_in(&mut self, src_bgra: &[u8], src_w: i32, (x, y): (i32, i32)) {
        assert!(src_w > 0, "source width must be positive");
        let src_h = src_bgra.len() as i32 / (src_w * BPP_I32);
        let local_rect = self.to_local_rect(Rect::new((x, y), (src_w, src_h)));
        let Some(clip_rect) = self.clip_to_buffer(local_rect) else {
            return;
        };
        self.record_debug_drawn_local(clip_rect);

        let row_bytes = clip_rect.w as usize * BYTES_PER_PIXEL;
        for dst_y in clip_rect.y..clip_rect.bottom() {
            let src_start = (((dst_y - local_rect.y) * src_w + (clip_rect.x - local_rect.x)) * BPP_I32) as usize;
            let dst_start = ((dst_y * self.width + clip_rect.x) * BPP_I32) as usize;
            self.pixels[dst_start..dst_start + row_bytes].copy_from_slice(&src_bgra[src_start..src_start + row_bytes]);
        }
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

        self.record_debug_drawn_local(Rect::new((x, copy_to_y), (width, num_rows)));

        // Note: Copying down goes bottom-up (and up goes top-down), so rows that overlap aren't overwritten early
        let (row_bytes, num_pixel_bytes) = (self.get_row_bytes(), (width * BPP_I32) as usize);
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
    use super::{BYTES_PER_PIXEL, PixelBuffer, draw_hatched_pattern};
    use crate::imports::layout::Rect;

    const LINE_COLOR_BGRA: [u8; BYTES_PER_PIXEL] = [1, 2, 3, 4];

    // Lets the hatching tests draw into a buffer (these buffers have no origin, so `rect` is already local)
    impl PixelBuffer {
        fn fill_rect_hatched(&mut self, rect: Rect, spacing: i32, thickness: i32, color_bgra: [u8; BYTES_PER_PIXEL]) {
            let wh = self.get_wh();
            draw_hatched_pattern(&mut self.pixels, wh, rect, spacing, thickness, color_bgra);
        }
    }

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
        buffer.draw_icon_tinted(&icon[..4], 1, Rect::new((0, 0), (1, 1)), [200, 200, 200]);
        buffer.draw_icon_tinted(&icon[4..8], 1, Rect::new((1, 0), (1, 1)), [200, 200, 200]);
        buffer.draw_icon_tinted(&icon[8..12], 1, Rect::new((2, 0), (1, 1)), [1, 2, 3]);
        assert_eq!(
            buffer.pixels[..12],
            [100, 100, 100, 255, 150, 150, 150, 255, 1, 2, 3, 255]
        );

        // Fully off the buffer
        buffer.draw_icon_tinted(&icon[8..12], 1, Rect::new((-1, 0), (1, 1)), [9, 9, 9]);
        buffer.draw_icon_tinted(&icon[8..12], 1, Rect::new((3, 0), (1, 1)), [9, 9, 9]);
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
