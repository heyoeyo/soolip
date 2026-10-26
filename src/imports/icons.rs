use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

use freedesktop_icons::lookup;

use crate::imports;
use imports::config::ICON_THEME;

pub const BYTES_PER_PIXEL: usize = 4;

/// A decoded image in the same format as `PixelBuffer`: BGRA bytes with
/// premultiplied alpha (each color channel already multiplied by alpha),
/// stored row by row with no padding.
pub struct Icon {
    width: i32,
    height: i32,
    data: Vec<u8>,
}

impl Icon {
    /// Panics if `data` isn't exactly `width * height` BGRA pixels, since a
    /// wrong length would make `PixelBuffer::blit` read out of bounds.
    pub fn new(width: i32, height: i32, data: Vec<u8>) -> Self {
        assert_eq!(
            data.len(),
            width as usize * height as usize * BYTES_PER_PIXEL,
            "icon data length doesn't match its dimensions"
        );
        Self { width, height, data }
    }

    pub fn get_wh(&self) -> (i32, i32) {
        (self.width, self.height)
    }

    pub fn get_slice(&self, start_index: usize, length: usize) -> &[u8] {
        return &self.data[start_index..start_index + length];
    }
}

/// Loads icons, keeping the large temporary buffers between loads. Both only
/// ever grow, so after the first big icon later loads usually allocate nothing
/// but the finished `Icon`'s own pixels.
pub struct IconLoader {
    size_px: i32,
    load_cache: Vec<u8>, // Used for holding raw loaded data (e.g. png bytes of svg strings)
    px_buffer: Vec<u8>,
}

impl IconLoader {
    pub fn new(icon_size_px: i32) -> Self {
        // For debugging
        let themes = freedesktop_icons::list_themes();
        println!("Using theme: {}", ICON_THEME);
        println!("Valid icon themes:");
        for entry in themes {
            println!("  {}", entry);
        }
        println!("Default GTK: {:?}", freedesktop_icons::default_theme_gtk());

        let init_capacity = BYTES_PER_PIXEL * 1024 * 1024;
        Self {
            size_px: icon_size_px,
            load_cache: Vec::with_capacity(init_capacity),
            px_buffer: Vec::with_capacity(init_capacity),
        }
    }

    /// Loads the icon named by a `.desktop` `Icon=` value as a `size` x `size`
    /// premultiplied-BGRA `Icon`. Returns `None` if no icon is found or it can't
    /// be used (e.g. an unsupported format like xpm).
    pub fn load(&mut self, name: &str) -> Option<Icon> {
        let path = self.resolve_path(name)?;
        let data = match path.extension()?.to_str()? {
            "png" => {
                let (src_w, src_h) = self.decode_png_to_premultiplied_bgra(&path)?;
                let size_px = self.size_px as usize;
                if src_w == size_px && src_h == size_px {
                    self.px_buffer.clone()
                } else {
                    resize_with_avg(&self.px_buffer, (src_w, src_h), size_px)
                }
            }
            "svg" => self.render_svg_to_premultiplied_bgra(&path)?,
            _ => return None,
        };
        Some(Icon::new(self.size_px, self.size_px, data))
    }

    /// Decodes a PNG into 'pre-multiplied alpha bgra` format. The pixel data is stored
    /// in an internal cache. Returns: (width, height)
    fn decode_png_to_premultiplied_bgra(&mut self, path: &Path) -> Option<(usize, usize)> {
        let mut decoder = png::Decoder::new(BufReader::new(File::open(path).ok()?));
        // Expands palettes, low bit depths and tRNS transparency, and reduces
        // 16-bit channels to 8, so the output is always 8-bit gray/gray+alpha/RGB/RGBA.
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info().ok()?;
        // Only allocates if this image needs more room than any earlier one.
        self.load_cache.resize(reader.output_buffer_size()?, 0);
        let info = reader.next_frame(&mut self.load_cache).ok()?;

        let (width, height) = (info.width as usize, info.height as usize);
        let channels = match info.color_type {
            png::ColorType::Grayscale => 1,
            png::ColorType::GrayscaleAlpha => 2,
            png::ColorType::Rgb => 3,
            png::ColorType::Rgba => 4,
            png::ColorType::Indexed => return None, // Already expanded above
        };

        self.px_buffer.clear();
        self.px_buffer.reserve(width * height * BYTES_PER_PIXEL);
        for row in self.load_cache.chunks_exact(info.line_size).take(height) {
            for px in row[..width * channels].chunks_exact(channels) {
                let (r, g, b, a) = match info.color_type {
                    png::ColorType::Grayscale => (px[0], px[0], px[0], 0xFF),
                    png::ColorType::GrayscaleAlpha => (px[0], px[0], px[0], px[1]),
                    png::ColorType::Rgb => (px[0], px[1], px[2], 0xFF),
                    _ => (px[0], px[1], px[2], px[3]),
                };
                self.px_buffer.push(premultiply_alpha(b, a));
                self.px_buffer.push(premultiply_alpha(g, a));
                self.px_buffer.push(premultiply_alpha(r, a));
                self.px_buffer.push(a);
            }
        }
        Some((width, height))
    }

    /// Renders an SVG to the given size as pre-multiplied BGRA bytes.
    fn render_svg_to_premultiplied_bgra(&mut self, path: &Path) -> Option<Vec<u8>> {
        self.load_cache.clear();
        File::open(path).ok()?.read_to_end(&mut self.load_cache).ok()?;
        let tree = resvg::usvg::Tree::from_data(&self.load_cache, &resvg::usvg::Options::default()).ok()?;

        // For convenience
        let size_usize = self.size_px as usize;
        let size_u32 = self.size_px as u32;
        let size_f32 = self.size_px as f32;

        // Render directly into the bytes that become the Icon, with no intermediate pixmap.
        let mut bytes = vec![0u8; size_usize * size_usize * BYTES_PER_PIXEL];
        let mut pixmap = resvg::tiny_skia::PixmapMut::from_bytes(&mut bytes, size_u32, size_u32)?;
        // Scale the SVG's own coordinate space to fill the pixmap (non-square SVGs stretch).
        let svg_size = tree.size();
        let transform =
            resvg::tiny_skia::Transform::from_scale(size_f32 / svg_size.width(), size_f32 / svg_size.height());
        resvg::render(&tree, transform, &mut pixmap);

        // tiny-skia produces premultiplied RGBA, so only the byte order differs from our BGRA.
        for px in bytes.chunks_exact_mut(BYTES_PER_PIXEL) {
            px.swap(0, 2);
        }
        Some(bytes)
    }

    /// `Icon=` is either an absolute path or a theme icon name to look up.
    fn resolve_path(&self, name: &str) -> Option<PathBuf> {
        let as_path = Path::new(name);
        if as_path.is_absolute() {
            return Some(as_path.to_path_buf());
        }
        // `find` prefers PNG over SVG, and falls back through the theme's parents,
        lookup(name)
            .with_size(self.size_px as u16)
            .with_theme(ICON_THEME)
            .with_cache()
            .find()
    }
}

/// Multiplies a color channel by alpha (both 0-255), rounding to nearest.
fn premultiply_alpha(channel: u8, alpha: u8) -> u8 {
    ((channel as u32 * alpha as u32 + 127) / 255) as u8
}

/// Resizes premultiplied BGRA pixels to `size` x `size` by averaging the block
/// of source pixels that each output pixel covers (a "box filter"). That
/// suits shrinking well; when enlarging, each block is a single pixel, so it
/// degrades to nearest-neighbour. Non-square sources are stretched to fit.
/// Averaging is valid because the data is premultiplied.
fn resize_with_avg(src: &[u8], (src_w, src_h): (usize, usize), size: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(size * size * BYTES_PER_PIXEL);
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
            out.extend(sums.iter().map(|&sum| ((sum + count / 2) / count) as u8));
        }
    }
    out
}
