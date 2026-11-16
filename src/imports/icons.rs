use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::imports;
use imports::config::clipboard as cbconf;
use imports::config::shared as sconf;
use imports::icon_theming::IconThemeIndex;

pub const BYTES_PER_PIXEL: usize = 4;
const MAGENTA_BGRA: [u8; BYTES_PER_PIXEL] = [0xFF, 0x00, 0xFF, 0xFF]; // Opaque (so also valid premultiplied)

#[derive(Clone, Copy, PartialEq, Eq)]
enum IconState {
    NotLoaded,
    Missing,
    Loaded,
}

/// Where an icon's image comes from
enum IconSource {
    Named(String),           // Theme icon name or absolute path
    Embedded(&'static [u8]), // Icon bytes bundled into the binary
}

/// Everything needed to load one slot's icon
struct IconSpec {
    source: IconSource,
    draw_size_px: i32, // At most the slot size. If smaller, the icon is centered in the slot
}

impl IconSpec {
    /// An icon that fills its whole slot (like all app icons)
    fn new_named(name: String, slot_size_px: i32) -> Self {
        Self { source: IconSource::Named(name), draw_size_px: slot_size_px }
    }

    /// Name shown in load logs
    fn get_label(&self) -> &str {
        match &self.source {
            IconSource::Named(name) => name,
            IconSource::Embedded(_) => "<embedded>",
        }
    }
}

/// Icons with a fixed slot at the start of the atlas (before any app icons), used by the launcher UI itself
#[derive(Clone, Copy)]
pub enum ReservedIcon {
    CBMode,
    CBSmallText,
    CBLargeText,
    CBUrl,
    CBPath,
    CBMultiPath,
    CBFavorite,
}

impl ReservedIcon {
    const ALL: [ReservedIcon; 7] = [
        ReservedIcon::CBMode,
        ReservedIcon::CBSmallText,
        ReservedIcon::CBLargeText,
        ReservedIcon::CBUrl,
        ReservedIcon::CBPath,
        ReservedIcon::CBMultiPath,
        ReservedIcon::CBFavorite,
    ];

    /// Where to get the icon from and how big to draw it
    fn get_spec(self) -> IconSpec {
        let named = |name: &str| IconSource::Named(name.to_string());
        let (source, draw_size_px) = match self {
            ReservedIcon::CBMode => (named(cbconf::MODE_ICON_NAME), sconf::MODE_ICON_SIZE),
            ReservedIcon::CBSmallText => (named(cbconf::KIND_ICON_SMALL_TEXT_NAME), cbconf::KIND_ICON_SIZE),
            ReservedIcon::CBLargeText => (named(cbconf::KIND_ICON_LARGE_TEXT_NAME), cbconf::KIND_ICON_SIZE),
            ReservedIcon::CBUrl => (named(cbconf::KIND_ICON_URL_NAME), cbconf::KIND_ICON_SIZE),
            ReservedIcon::CBPath => (named(cbconf::KIND_ICON_PATH_NAME), cbconf::KIND_ICON_SIZE),
            ReservedIcon::CBMultiPath => (named(cbconf::KIND_ICON_MULTI_PATH_NAME), cbconf::KIND_ICON_SIZE),
            ReservedIcon::CBFavorite => (IconSource::Embedded(cbconf::FAVICON_BYTES), cbconf::FAVORITE_ICON_SIZE),
        };
        IconSpec { source, draw_size_px }
    }

    pub fn get_slot(self) -> usize {
        self as usize
    }
}

/// Everything needed to draw icons: the specs to load, the loader that reads
/// them, and the atlas that caches the result. Icons are loaded on first use.
/// An icon is identified by its slot: the reserved icons come first (see `ReservedIcon`),
/// then each app's icon in app list order (see `append_app_names`).
pub struct IconData {
    atlas: IconAtlas,
    loader: IconLoader,
    specs: Vec<Option<IconSpec>>, // How to load each slot's icon, or `None` if it has no icon
}

impl IconData {
    /// Starts with only the reserved icons' slots. Slots for apps are added later (see `append_app_names`)
    pub fn new(size_px: i32) -> Self {
        let specs: Vec<Option<IconSpec>> = ReservedIcon::ALL.iter().map(|icon| Some(icon.get_spec())).collect();
        Self {
            atlas: IconAtlas::new(size_px, specs.len()),
            loader: IconLoader::new(size_px),
            specs,
        }
    }

    /// Adds a slot for each app. Apps without a name draw the placeholder.
    /// Returns: the slot of the first app. App `i` is at `returned_slot + i`.
    pub fn append_app_names(&mut self, app_names: Vec<Option<String>>) -> usize {
        let first_slot = self.specs.len();
        self.atlas.add_slots(app_names.len());
        for (app_index, name) in app_names.iter().enumerate() {
            if name.is_none() {
                self.atlas.mark_missing(first_slot + app_index);
            }
        }
        let slot_size_px = self.atlas.size_px;
        let app_specs = app_names
            .into_iter()
            .map(|name| name.map(|name| IconSpec::new_named(name, slot_size_px)));
        self.specs.extend(app_specs);
        first_slot
    }

    pub fn get_reserved_pixels(&mut self, icon: ReservedIcon) -> &[u8] {
        self.get_pixels(icon.get_slot())
    }

    /// The pixels to draw for the icon at `slot`, loading the icon first if
    /// this is the first request for it. Icons that can't be loaded give the
    /// placeholder instead.
    pub fn get_pixels(&mut self, slot: usize) -> &[u8] {
        // Apps without an `Icon=` were marked missing up front, so they never need a load.
        if self.atlas.needs_load(slot)
            && let Some(spec) = self.specs[slot].as_ref()
        {
            let t1 = Instant::now();
            self.atlas.load_icon(spec, slot, &mut self.loader);
            if imports::config::debug::SHOW_LOAD_TIME {
                println!("Loaded {} in {} us", spec.get_label(), t1.elapsed().as_micros());
            }
        }
        self.atlas.get_pixels(slot)
    }

    /// Debugging aid: prints the icon's name and the file it resolves to.
    pub fn print_info(&mut self, slot: usize) {
        let name = match self.specs[slot].as_ref().map(|spec| &spec.source) {
            None => {
                println!("No icon info (missing)");
                return;
            }
            Some(IconSource::Embedded(_)) => {
                println!("No icon info (embedded)");
                return;
            }
            Some(IconSource::Named(name)) => name,
        };
        match self.loader.resolve_path(name) {
            Some(path) => println!("Using icon: {}", path.display()),
            None => println!("Icon path: not found in theme '{}'", sconf::ICON_THEME),
        }
    }
}

/// All icons packed into one buffer. Every icon is the same size.
/// Icon data is stored at index: idx * bytes per icon
/// Icons that are missing draw from a separate placeholder image, so the slots can grow freely.
struct IconAtlas {
    size_px: i32, // Width/height of every slot
    pixels: Vec<u8>,
    state: Vec<IconState>,
    bytes_per_icon: usize,
    missing_pixels: Vec<u8>, // Image drawn in place of any missing icon
}

impl IconAtlas {
    fn new(size_px: i32, icon_count: usize) -> Self {
        let bytes_per_icon = size_px as usize * size_px as usize * BYTES_PER_PIXEL;
        let mut missing_pixels = vec![0; bytes_per_icon];
        for px in missing_pixels.chunks_exact_mut(BYTES_PER_PIXEL) {
            px.copy_from_slice(&MAGENTA_BGRA);
        }
        Self {
            size_px,
            pixels: vec![0; icon_count * bytes_per_icon],
            state: vec![IconState::NotLoaded; icon_count],
            bytes_per_icon,
            missing_pixels,
        }
    }

    /// Adds `count` more (not yet loaded) slots after the existing ones.
    fn add_slots(&mut self, count: usize) {
        let new_count = self.state.len() + count;
        self.state.resize(new_count, IconState::NotLoaded);
        self.pixels.resize(new_count * self.bytes_per_icon, 0);
    }

    /// Marks index as having no icon, so `get_pixels` returns the placeholder for it.
    fn mark_missing(&mut self, icon_index: usize) {
        self.state[icon_index] = IconState::Missing;
    }

    fn needs_load(&self, icon_index: usize) -> bool {
        self.state[icon_index] == IconState::NotLoaded
    }

    /// Loads the icon described by `spec` into the given index. An icon drawn smaller than the slot is centered in it,
    /// with the rest left transparent. If loading fails then it's marked as missing
    fn load_icon(&mut self, spec: &IconSpec, store_index: usize, loader: &mut IconLoader) {
        let slot_size_px = self.size_px;
        let draw_size_px = spec.draw_size_px.min(slot_size_px);
        let loaded = if draw_size_px == slot_size_px {
            loader
                .load_from_source(&spec.source, slot_size_px, self.get_pixels_mut(store_index))
                .is_some()
        } else {
            // Note: This allocates, but it's only used for the few reserved icons that are drawn smaller
            let mut small_pixels = vec![0; draw_size_px as usize * draw_size_px as usize * BYTES_PER_PIXEL];
            let is_loaded = loader
                .load_from_source(&spec.source, draw_size_px, &mut small_pixels)
                .is_some();
            if is_loaded {
                let slot_pixels = self.get_pixels_mut(store_index);
                copy_centered(&small_pixels, draw_size_px as usize, slot_pixels, slot_size_px as usize);
            }
            is_loaded
        };
        self.state[store_index] = if loaded { IconState::Loaded } else { IconState::Missing };
    }

    /// The pixels to draw for the icon or the placeholder if it's missing.
    /// Not-yet-loaded slots are all zeros (transparent).
    fn get_pixels(&self, icon_index: usize) -> &[u8] {
        if self.state[icon_index] == IconState::Missing {
            return &self.missing_pixels;
        }
        let len = self.bytes_per_icon;
        let start = icon_index * len;
        &self.pixels[start..start + len]
    }

    fn get_pixels_mut(&mut self, icon_index: usize) -> &mut [u8] {
        let len = self.bytes_per_icon;
        let start = icon_index * len;
        &mut self.pixels[start..start + len]
    }
}

/// Helper used to load icon data without excessive memory allocations
/// Keeps two 'scratch' spaces. One for raw loaded data (eg. png bytes or svg text)
/// and another for holding full-size loaded image data (from pngs).
/// Final (sized) icons are written directly into the atlas memory.
struct IconLoader {
    size_px: i32,
    theming: Option<IconThemeIndex>, // Built on the first theme lookup (parsing the themes is the slow part)
    load_cache: Vec<u8>,             // Used for holding raw loaded data (e.g. png bytes of svg strings)
    full_png_buffer: Vec<u8>,        // Holds full-sized image (eg. when loading pngs) before scaling to icon size
}

impl IconLoader {
    fn new(icon_size_px: i32) -> Self {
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
            if imports::config::debug::SHOW_LOAD_TIME {
                println!("Loaded icon themes in {} us", timer.elapsed().as_micros());
                println!("{}", theme_index.debug_summary());
            }
            theme_index
        })
    }

    /// Load an icon from the given source into the given buffer
    fn load_from_source(&mut self, source: &IconSource, size_px: i32, into_buf: &mut [u8]) -> Option<()> {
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
    fn resolve_path(&mut self, name: &str) -> Option<PathBuf> {
        let as_path = Path::new(name);
        if as_path.is_absolute() {
            return Some(as_path.to_path_buf());
        }
        self.get_theming().get_icon_path(name)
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

/// Copies the `src_size` x `src_size` pixels `src` into the middle of the (larger or equal) `dst_size` x `dst_size`
/// square `dst`. Everything else in `dst` is cleared to transparent.
fn copy_centered(src: &[u8], src_size: usize, dst: &mut [u8], dst_size: usize) {
    dst.fill(0);
    let offset = (dst_size - src_size) / 2;
    for (row, src_row) in src.chunks_exact(src_size * BYTES_PER_PIXEL).enumerate() {
        let start = ((row + offset) * dst_size + offset) * BYTES_PER_PIXEL;
        dst[start..start + src_row.len()].copy_from_slice(src_row);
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
