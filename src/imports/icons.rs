use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

use freedesktop_icons::lookup;

use crate::imports;
use imports::config as cfg;

pub type IconId = u32;
pub const MISSING_ICON: IconId = 0; // First slot used to hold 'missing' icon image
pub const BYTES_PER_PIXEL: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
enum IconState {
    NotLoaded,
    Missing,
    Loaded,
}

/// Everything needed to draw icons: the names to load, the loader that reads
/// them, and the atlas that caches the result. Icons are loaded on first use.
pub struct IconData {
    atlas: IconAtlas,
    loader: IconLoader,
    names: Vec<String>, // `Icon=` value of each icon id (index 0 is the placeholder)
}

impl IconData {
    /// `names` is indexed by `IconId`; index 0 is the placeholder and has no name.
    pub fn new(size_px: i32, names: Vec<String>) -> Self {
        Self {
            atlas: IconAtlas::new(size_px, names.len() - 1),
            loader: IconLoader::new(size_px),
            names,
        }
    }

    /// The pixels to draw for `id`, loading the icon first if this is the first
    /// request for it. Icons that can't be loaded give the placeholder instead.
    pub fn get_pixels(&mut self, id: IconId) -> &[u8] {
        if self.atlas.needs_load(id) {
            self.atlas.load(id, &mut self.loader, &self.names[id as usize]);
        }
        self.atlas.get_pixels(id)
    }

    /// Debugging aid: prints the icon's name, the file it resolves to and its load state.
    pub fn print_info(&self, id: IconId) {
        if id == MISSING_ICON {
            println!("Icon: none (no `Icon=` entry, drawing placeholder)");
            return;
        }
        let name = &self.names[id as usize];
        match self.loader.resolve_path(name) {
            Some(path) => println!("Using icon: {}", path.display()),
            None => println!("Icon path: not found in theme '{}'", cfg::ICON_THEME),
        }
    }
}

/// All icons packed into one buffer. Every icon is the same size.
/// Icon data is stored at index: `id * bytes per icon`.
/// Slot 0 is the missing-icon placeholder. Real icons use ids 1 and up
struct IconAtlas {
    pixels: Vec<u8>,
    state: Vec<IconState>,
    bytes_per_icon: usize,
}

impl IconAtlas {
    /// Room for `icon_count` real icons plus the placeholder in slot 0.
    pub fn new(size_px: i32, icon_count: usize) -> Self {
        let bytes_per_icon = size_px as usize * size_px as usize * BYTES_PER_PIXEL;
        let slots = icon_count + 1;
        let mut atlas = Self {
            pixels: vec![0; slots * bytes_per_icon],
            state: vec![IconState::NotLoaded; slots],
            bytes_per_icon: bytes_per_icon,
        };

        // Fill in 'missing' icon image
        render_svg_data(cfg::MISSING_ICON_SVG_BYTES, size_px, atlas.get_pixels_mut(MISSING_ICON))
            .expect("embedded missing-icon svg is valid");
        atlas.state[MISSING_ICON as usize] = IconState::Loaded;

        atlas
    }

    pub fn needs_load(&self, id: IconId) -> bool {
        self.state[id as usize] == IconState::NotLoaded
    }

    /// Loads the icon named `name` into slot `id`. If that fails the slot is
    /// marked missing, so `slice` returns the placeholder instead.
    pub fn load(&mut self, id: IconId, loader: &mut IconLoader, name: &str) {
        let loaded = loader.load_into(name, self.get_pixels_mut(id)).is_some();
        self.state[id as usize] = if loaded { IconState::Loaded } else { IconState::Missing };
    }

    /// The pixels to draw for `id`: its own, or the placeholder if it's missing.
    /// Not-yet-loaded slots are all zeros (transparent).
    pub fn get_pixels(&self, id: IconId) -> &[u8] {
        let id = if self.state[id as usize] == IconState::Missing {
            MISSING_ICON
        } else {
            id
        };
        let len = self.bytes_per_icon;
        let start = id as usize * len;
        &self.pixels[start..start + len]
    }

    fn get_pixels_mut(&mut self, id: IconId) -> &mut [u8] {
        let len = self.bytes_per_icon;
        let start = id as usize * len;
        &mut self.pixels[start..start + len]
    }
}

/// Helper used to load icon data without excessive memory allocations
/// Keeps two 'scratch' spaces. One for raw loaded data (eg. png bytes or svg text)
/// and another for holding full-size loaded image data (from pngs).
/// Final (sized) icons are written directly into the atlas memory.
struct IconLoader {
    size_px: i32,
    load_cache: Vec<u8>,      // Used for holding raw loaded data (e.g. png bytes of svg strings)
    full_png_buffer: Vec<u8>, // Holds full-sized image (eg. when loading pngs) before scaling to icon size
}

impl IconLoader {
    pub fn new(icon_size_px: i32) -> Self {
        // For debugging
        let themes = freedesktop_icons::list_themes();
        println!("Using theme: {}", cfg::ICON_THEME);
        println!("Valid icon themes:");
        for entry in themes {
            println!("  {}", entry);
        }
        println!("Default GTK: {:?}", freedesktop_icons::default_theme_gtk());

        let init_capacity = BYTES_PER_PIXEL * 1024 * 1024;
        Self {
            size_px: icon_size_px,
            load_cache: Vec::with_capacity(init_capacity),
            full_png_buffer: Vec::with_capacity(init_capacity),
        }
    }

    /// Loads the icon named by a `.desktop` `Icon=` value as `size` x `size`
    /// premultiplied-BGRA pixels, written into `dst`, which must be exactly one
    /// icon slot (`size` x `size` x 4 bytes). Returns `None` if no icon is found
    /// or it can't be used (e.g. an unsupported format like xpm), in which case
    /// `dst` may be left partly written.
    pub fn load_into(&mut self, name: &str, dst: &mut [u8]) -> Option<()> {
        let path = self.resolve_path(name);
        let path = path?;
        self.load_icon_image(path, dst)
    }

    fn load_icon_image(&mut self, path: PathBuf, dst: &mut [u8]) -> Option<()> {
        match path.extension()?.to_str()? {
            "png" => {
                let (src_w, src_h) = self.decode_png_to_premultiplied_bgra(&path)?;
                let size_px = self.size_px as usize;
                if src_w == size_px && src_h == size_px {
                    dst.copy_from_slice(&self.full_png_buffer);
                } else {
                    resize_with_avg(&self.full_png_buffer, (src_w, src_h), dst, size_px);
                }
            }
            "svg" => self.render_svg_to_premultiplied_bgra(&path, dst)?,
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

    /// Reads the SVG file at `path` and renders it at the loader's size into `dst`.
    fn render_svg_to_premultiplied_bgra(&mut self, path: &Path, dst: &mut [u8]) -> Option<()> {
        self.load_cache.clear();
        File::open(path).ok()?.read_to_end(&mut self.load_cache).ok()?;
        render_svg_data(&self.load_cache, self.size_px, dst)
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
            .with_theme(cfg::ICON_THEME)
            .find()
    }
}

/// Renders SVG `svg` (the file's bytes) at `size_px` x `size_px` as pre-multiplied
/// BGRA bytes into `dst`. Returns `None` if the SVG can't be parsed.
fn render_svg_data(svg: &[u8], size_px: i32, dst: &mut [u8]) -> Option<()> {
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

/// Multiplies a color channel by alpha (both 0-255), rounding to nearest.
fn premultiply_alpha(channel: u8, alpha: u8) -> u8 {
    ((channel as u32 * alpha as u32 + 127) / 255) as u8
}

/// Resizes premultiplied BGRA pixels to `size` x `size` by averaging the block
/// of source pixels that each output pixel covers (a "box filter"). That
/// suits shrinking well; when enlarging, each block is a single pixel, so it
/// degrades to nearest-neighbour. Non-square sources are stretched to fit.
/// Averaging is valid because the data is premultiplied.
fn resize_with_avg(src: &[u8], (src_w, src_h): (usize, usize), dst: &mut [u8], size: usize) {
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
