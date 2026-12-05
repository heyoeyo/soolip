use crate::imports;
use imports::pixel_buffer::{BPP_I32, BYTES_PER_PIXEL, PixelBuffer};

/// The shape of the window's rounded corners
#[derive(Clone, Copy)]
pub struct CornerStyle {
    pub radius: i32,           // In pixels, 0 or less means no rounding
    pub is_anti_aliased: bool, // False gives hard pixel edges (between rings and against the desktop)
    pub exponent: f32,         // 2.0 is a circle, larger values give a squircle-like corner
}

/// One ring's boundaries, as powers of the distance (so pixels can be tested without taking a root, see below)
struct RingBounds {
    outer_radius: i32,
    inner_radius: i32,
    inner_pow: f32,      // Pixels beyond this are in the ring (or an outer one)
    near_inner_pow: f32, // Pixels under this are close enough to the inner edge to blend with the next ring in
    near_outer_pow: f32, // Pixels over this are close enough to the outer edge to blend with the previous ring in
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

/// Rounds the buffer's 4 corners in the given `style`: pixels outside the curve become transparent (with an
/// anti-aliased edge), and pixels between the curve and the inner arc of the border are drawn as concentric
/// `rings` (`(thickness, color_bgra)`, outermost first), with anti-aliased boundaries between rings. Pixels
/// inside the innermost ring are left untouched (so its inner edge is not anti-aliased)
/// Note: If the rings are thicker than the radius, the innermost ones are cut short (the corner is all ring)
/// Note: Only meant for a buffer that covers the whole window (the corners are the window's corners)
/// Note: With anti-aliasing off, ring boundaries and the curve's edge are hard (whole pixels, by center)
pub fn draw_rounded_corners(buffer: &mut PixelBuffer, style: CornerStyle, rings: &[(i32, [u8; BYTES_PER_PIXEL])]) {
    debug_assert_eq!(
        buffer.get_origin(),
        (0, 0),
        "corners need a buffer covering the whole window"
    );
    let CornerStyle { radius, is_anti_aliased, exponent } = style;
    if radius <= 0 {
        return;
    }
    let (w, h) = buffer.get_wh();

    // Distances are measured from the arc's center to the pixel's center, in a generalized norm where each ring
    // boundary is the shape scaled to that ring's radius (exponent 2 is the circle, larger is more squircle-like)
    // To avoid a root per pixel, comparisons are done on the "power sum" (dx^n + dy^n) against each boundary's
    // distance raised to n. The real distance is only found for the few pixels that need it (the AA bands)
    let radius_f = radius as f32;
    let is_circle = exponent == 2.0;
    let to_pow = |dist: f32| {
        let dist = dist.max(0.0);
        if is_circle { dist * dist } else { dist.powf(exponent) }
    };
    let to_dist = |pow_sum: f32| {
        if is_circle {
            pow_sum.sqrt()
        } else {
            pow_sum.powf(1.0 / exponent)
        }
    };

    // The x and y offsets take the same values, so each one's power is only computed once
    let offset_pows: Vec<f32> = (0..radius).map(|i| to_pow(radius_f - (i as f32 + 0.5))).collect();

    let mut ring_bounds = Vec::with_capacity(rings.len());
    let mut outer_radius = radius;
    for &(thickness, _) in rings {
        let inner_radius = (outer_radius - thickness).max(0);
        let (outer_f, inner_f) = (outer_radius as f32, inner_radius as f32);
        ring_bounds.push(RingBounds {
            outer_radius,
            inner_radius,
            inner_pow: to_pow(inner_f),
            near_inner_pow: to_pow(inner_f + 0.5),
            near_outer_pow: to_pow(outer_f - 0.5),
        });
        outer_radius = inner_radius;
    }
    let (curve_in_pow, curve_pow, curve_out_pow) = (to_pow(radius_f - 0.5), to_pow(radius_f), to_pow(radius_f + 0.5));

    // Compute the top-left quadrant, and mirror each pixel into the other three corners
    for py in 0..radius {
        for px in 0..radius {
            let pow_sum = offset_pows[px as usize] + offset_pows[py as usize];

            // Find the ring this pixel is in (none means it's inside the border, so it's content)
            let Some(ring_idx) = ring_bounds.iter().position(|ring| pow_sum > ring.inner_pow) else {
                break; // Pixels get closer to the center along the row, so the rest of the row is content too
            };
            let ring = &ring_bounds[ring_idx];
            let mut pixel = rings[ring_idx].1;

            // Smooth the boundaries shared with the neighboring rings by mixing in their color near the boundary
            // Note: The innermost ring's inner edge (against the content, whose color we don't know) stays hard
            let near_inner = ring_idx + 1 < rings.len() && ring.inner_radius > 0 && pow_sum < ring.near_inner_pow;
            let near_outer = ring_idx > 0 && pow_sum > ring.near_outer_pow;
            if is_anti_aliased && (near_inner || near_outer) {
                let dist = to_dist(pow_sum);
                if near_inner {
                    pixel = mix_colors(rings[ring_idx + 1].1, pixel, dist - ring.inner_radius as f32 + 0.5);
                }
                if near_outer {
                    pixel = mix_colors(rings[ring_idx - 1].1, pixel, ring.outer_radius as f32 + 0.5 - dist);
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
                buffer.pixels[offset..offset + BYTES_PER_PIXEL].copy_from_slice(&pixel);
            }
        }
    }
}
