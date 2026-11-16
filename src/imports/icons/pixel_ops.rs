use crate::imports;
use imports::pixel_buffer::BYTES_PER_PIXEL;

/// Renders SVG `svg` (the file's bytes) at `size_px` x `size_px` as pre-multiplied
/// BGRA bytes into `dst`. Returns `None` if the SVG can't be parsed.
pub(super) fn render_svg_data(svg: &[u8], size_px: i32, dst: &mut [u8]) -> Option<()> {
    let tree = resvg::usvg::Tree::from_data(svg, &resvg::usvg::Options::default()).ok()?;

    // For convenience
    let size_u32 = size_px as u32;
    let size_f32 = size_px as f32;

    // Render directly into `dst`, with no intermediate pixmap. Rendering draws
    // over what's already there, so start from transparent.
    dst.fill(0);
    let mut pixmap = resvg::tiny_skia::PixmapMut::from_bytes(dst, size_u32, size_u32)?;
    // Scale the SVG's own coordinate space to fill the pixmap (non-square SVGs stretch).
    let svg_size = tree.size();
    let transform = resvg::tiny_skia::Transform::from_scale(size_f32 / svg_size.width(), size_f32 / svg_size.height());
    resvg::render(&tree, transform, &mut pixmap);

    // tiny-skia produces premultiplied RGBA, so only the byte order differs from our BGRA.
    for px in dst.chunks_exact_mut(BYTES_PER_PIXEL) {
        px.swap(0, 2);
    }
    Some(())
}

/// Copies the `src_size` x `src_size` pixels `src` into the middle of the (larger or equal) `dst_size` x `dst_size`
/// square `dst`. Everything else in `dst` is cleared to transparent.
pub(super) fn copy_centered(src: &[u8], src_size: usize, dst: &mut [u8], dst_size: usize) {
    dst.fill(0);
    let offset = (dst_size - src_size) / 2;
    for (row, src_row) in src.chunks_exact(src_size * BYTES_PER_PIXEL).enumerate() {
        let start = ((row + offset) * dst_size + offset) * BYTES_PER_PIXEL;
        dst[start..start + src_row.len()].copy_from_slice(src_row);
    }
}

/// Multiplies a color channel by alpha (both 0-255), rounding to nearest.
pub(super) fn premultiply_alpha(channel: u8, alpha: u8) -> u8 {
    ((channel as u32 * alpha as u32 + 127) / 255) as u8
}

/// Resizes premultiplied BGRA pixels to `size` x `size` by averaging the block
/// of source pixels that each output pixel covers (a "box filter"). That
/// suits shrinking well; when enlarging, each block is a single pixel, so it
/// degrades to nearest-neighbour. Non-square sources are stretched to fit.
/// Averaging is valid because the data is premultiplied.
pub(super) fn resize_with_avg(src: &[u8], (src_w, src_h): (usize, usize), dst: &mut [u8], size: usize) {
    let mut out_px = dst.chunks_exact_mut(BYTES_PER_PIXEL);
    for dy in 0..size {
        let y0 = dy * src_h / size;
        let y1 = ((dy + 1) * src_h).div_ceil(size).clamp(y0 + 1, src_h);
        for dx in 0..size {
            let x0 = dx * src_w / size;
            let x1 = ((dx + 1) * src_w).div_ceil(size).clamp(x0 + 1, src_w);

            let mut sums = [0u32; BYTES_PER_PIXEL];
            for y in y0..y1 {
                let row = &src[(y * src_w + x0) * BYTES_PER_PIXEL..(y * src_w + x1) * BYTES_PER_PIXEL];
                for px in row.chunks_exact(BYTES_PER_PIXEL) {
                    for (sum, &channel) in sums.iter_mut().zip(px) {
                        *sum += channel as u32;
                    }
                }
            }
            let count = ((y1 - y0) * (x1 - x0)) as u32;
            let out = out_px.next().expect("dst holds size * size pixels");
            for (o, &sum) in out.iter_mut().zip(&sums) {
                *o = ((sum + count / 2) / count) as u8;
            }
        }
    }
}
