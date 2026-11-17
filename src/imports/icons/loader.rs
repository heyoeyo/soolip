use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::imports;
use imports::config::shared as sconf;
use imports::icons::pixel_ops::{premultiply_alpha, render_svg_data, resize_with_avg};
use imports::icons::theme_index::IconThemeIndex;
use imports::icons::types::IconSource;
use imports::pixel_buffer::BYTES_PER_PIXEL;

/// Helper used to load icon data without excessive memory allocations
/// Keeps two 'scratch' spaces. One for raw loaded data (eg. png bytes or svg text)
/// and another for holding full-size loaded image data (from pngs).
/// Final (sized) icons are written directly into the atlas memory.
pub(super) struct IconLoader {
    size_px: i32,
    theming: Option<IconThemeIndex>, // Built on the first theme lookup (parsing the themes is the slow part)
    load_cache: Vec<u8>,             // Used for holding raw loaded data (e.g. png bytes of svg strings)
    full_png_buffer: Vec<u8>,        // Holds full-sized image (eg. when loading pngs) before scaling to icon size
}

impl IconLoader {
    pub(super) fn new(icon_size_px: i32) -> Self {
        let init_capacity = BYTES_PER_PIXEL * 1024 * 1024;
        Self {
            size_px: icon_size_px,
            theming: None,
            load_cache: Vec::with_capacity(init_capacity),
            full_png_buffer: Vec::with_capacity(init_capacity),
        }
    }

    /// The theme index, built first if this is the first time it's needed
    fn get_theming(&mut self) -> &IconThemeIndex {
        self.theming.get_or_insert_with(|| {
            let timer = Instant::now();
            let theme_index = IconThemeIndex::load_preferred_theme(sconf::ICON_THEME, self.size_px as u16);
            if imports::config::debug::PRINT_LOAD_TIMES {
                println!("Loaded icon themes in {} us", timer.elapsed().as_micros());
                println!("{}", theme_index.debug_summary());
            }
            theme_index
        })
    }

    /// Load an icon from the given source into the given buffer
    pub(super) fn load_from_source(&mut self, source: &IconSource, size_px: i32, into_buf: &mut [u8]) -> Option<()> {
        match source {
            IconSource::Named(name) => self.load_named_icon(name, size_px, into_buf),
            IconSource::Embedded(svg_bytes) => render_svg_data(svg_bytes, size_px, into_buf),
        }
    }

    /// Loads the icon named by a `.desktop` `Icon=` value as `size_px` x `size_px`
    /// premultiplied-BGRA pixels, written into `dst`, which must be exactly
    /// `size_px` x `size_px` x 4 bytes. Returns `None` if no icon is found
    /// or it can't be used (e.g. an unsupported format like xpm), in which case
    /// `dst` may be left partly written.
    fn load_named_icon(&mut self, name: &str, size_px: i32, dst: &mut [u8]) -> Option<()> {
        let path = self.resolve_path(name)?;
        match path.extension()?.to_str()? {
            "png" => {
                let (src_w, src_h) = self.decode_png_to_premultiplied_bgra(&path)?;
                let size = size_px as usize;
                if src_w == size && src_h == size {
                    dst.copy_from_slice(&self.full_png_buffer);
                } else {
                    resize_with_avg(&self.full_png_buffer, (src_w, src_h), dst, size);
                }
            }
            "svg" => self.render_svg_to_premultiplied_bgra(&path, size_px, dst)?,
            _ => return None,
        }
        Some(())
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

        self.full_png_buffer.clear();
        self.full_png_buffer.reserve(width * height * BYTES_PER_PIXEL);
        for row in self.load_cache.chunks_exact(info.line_size).take(height) {
            for px in row[..width * channels].chunks_exact(channels) {
                let (r, g, b, a) = match info.color_type {
                    png::ColorType::Grayscale => (px[0], px[0], px[0], 0xFF),
                    png::ColorType::GrayscaleAlpha => (px[0], px[0], px[0], px[1]),
                    png::ColorType::Rgb => (px[0], px[1], px[2], 0xFF),
                    _ => (px[0], px[1], px[2], px[3]),
                };
                self.full_png_buffer.push(premultiply_alpha(b, a));
                self.full_png_buffer.push(premultiply_alpha(g, a));
                self.full_png_buffer.push(premultiply_alpha(r, a));
                self.full_png_buffer.push(a);
            }
        }
        Some((width, height))
    }

    /// Reads the SVG file at `path` and renders it at `size_px` into `dst`.
    fn render_svg_to_premultiplied_bgra(&mut self, path: &Path, size_px: i32, dst: &mut [u8]) -> Option<()> {
        self.load_cache.clear();
        File::open(path).ok()?.read_to_end(&mut self.load_cache).ok()?;
        render_svg_data(&self.load_cache, size_px, dst)
    }

    /// `Icon=` is either an absolute path or a theme icon name to look up.
    pub(super) fn resolve_path(&mut self, name: &str) -> Option<PathBuf> {
        let as_path = Path::new(name);
        if as_path.is_absolute() {
            return Some(as_path.to_path_buf());
        }
        self.get_theming().get_icon_path(name)
    }
}
