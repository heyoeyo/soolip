//! The clipboard UI's own icons (mode icon, entry kind icons and the favorites tab icon). There are only a few of
//! them, so they're all loaded up front at their true sizes (no atlas, slots or lazy loading).

use crate::imports;
use imports::caching::cb_icon_cache::{load_icon_pixels, save_icon_pixels};
use imports::config::{clipboard as cbconf, shared as sconf};
use imports::icons::pixel_ops::render_svg_data;
use imports::pixel_buffer::BYTES_PER_PIXEL;
use imports::rendering::ModeIndicator;

use super::store::EntryKind;

const NUM_ICONS: usize = 9;

const MAGENTA_BGRA: [u8; BYTES_PER_PIXEL] = [255, 0, 255, 255]; // Opaque (so also valid premultiplied)

/// A single square icon of premultiplied BGRA pixels
pub struct UiIconData {
    pixels: Vec<u8>,
    size_px: i32,
}

impl UiIconData {
    /// Renders the SVG at `size_px` x `size_px`. Returns None if it can't be rendered
    fn render(svg_bytes: &[u8], size_px: i32) -> Option<Self> {
        let mut pixels = vec![0; Self::get_byte_len(size_px)];
        render_svg_data(svg_bytes, size_px, &mut pixels)?;
        Some(Self { pixels, size_px })
    }

    fn get_byte_len(size_px: i32) -> usize {
        size_px as usize * size_px as usize * BYTES_PER_PIXEL
    }

    fn make_placeholder(size_px: i32) -> Self {
        let mut pixels = vec![0; Self::get_byte_len(size_px)];
        for px in pixels.chunks_exact_mut(BYTES_PER_PIXEL) {
            px.copy_from_slice(&MAGENTA_BGRA);
        }
        Self { pixels, size_px }
    }

    pub fn get_pixels(&self) -> &[u8] {
        &self.pixels
    }

    pub fn get_size_px(&self) -> i32 {
        self.size_px
    }
}

/// Every icon the clipboard UI draws
pub struct CBUiIcons {
    mode_indicator: UiIconData,
    small_text: UiIconData,
    large_text: UiIconData,
    url: UiIconData,
    path: UiIconData,
    multi_path: UiIconData,
    favorite: UiIconData,
    arrow_left: UiIconData,
    arrow_right: UiIconData,
}

impl CBUiIcons {
    /// The (svg bytes, size) of every icon, in the order they're stored in the cache file
    fn get_icon_specs() -> [(&'static [u8], i32); NUM_ICONS] {
        let kind_size = cbconf::KIND_ICON_SIZE;
        let arrow_size = cbconf::TAB_ARROW_ICON_SIZE;
        [
            (cbconf::TAB_L_ARROW_ICON_BYTES, arrow_size),
            (cbconf::TAB_R_ARROW_ICON_BYTES, arrow_size),
            (cbconf::MODE_ICON_BYTES, sconf::MODE_ICON_SIZE),
            (cbconf::KIND_ICON_SMALL_TEXT_BYTES, kind_size),
            (cbconf::KIND_ICON_LARGE_TEXT_BYTES, kind_size),
            (cbconf::KIND_ICON_URL_BYTES, kind_size),
            (cbconf::KIND_ICON_PATH_BYTES, kind_size),
            (cbconf::KIND_ICON_MULTI_PATH_BYTES, kind_size),
            (cbconf::FAVICON_BYTES, cbconf::FAVORITE_ICON_SIZE),
        ]
    }

    /// Loads all of the icons from the icon cache file, or renders the (baked-in) SVGs if there's no usable cache.
    /// An icon that can't be rendered is a magenta square (and keeps the rendered icons from being cached)
    pub fn load() -> Self {
        let specs = Self::get_icon_specs();
        let total_len: usize = specs
            .iter()
            .map(|&(_, size_px)| UiIconData::get_byte_len(size_px))
            .sum();

        let icons = match load_icon_pixels(total_len) {
            Some(saved_pixels) => {
                // Split the cached bytes back into icons
                let mut remaining_pixels = saved_pixels.get_pixels();
                specs.map(|(_, size_px)| {
                    let (icon_pixels, rest) = remaining_pixels.split_at(UiIconData::get_byte_len(size_px));
                    remaining_pixels = rest;
                    UiIconData { pixels: icon_pixels.to_vec(), size_px }
                })
            }
            None => {
                let mut all_rendered = true;
                let icons = specs.map(|(svg_bytes, size_px)| {
                    UiIconData::render(svg_bytes, size_px).unwrap_or_else(|| {
                        all_rendered = false;
                        UiIconData::make_placeholder(size_px)
                    })
                });
                if all_rendered {
                    // Note: Failing to save only costs the next launch a re-render
                    let all_pixels: Vec<u8> = icons.iter().flat_map(|icon| icon.pixels.iter().copied()).collect();
                    let _ = save_icon_pixels(&all_pixels);
                }
                icons
            }
        };

        let [
            arrow_left,
            arrow_right,
            mode_indicator,
            small_text,
            large_text,
            url,
            path,
            multi_path,
            favorite,
        ] = icons;
        Self {
            mode_indicator,
            small_text,
            large_text,
            url,
            path,
            multi_path,
            favorite,
            arrow_left,
            arrow_right,
        }
    }

    /// All placeholders, for tests
    #[cfg(test)]
    pub fn new_placeholders() -> Self {
        let kind_size = cbconf::KIND_ICON_SIZE;
        Self {
            mode_indicator: UiIconData::make_placeholder(sconf::MODE_ICON_SIZE),
            small_text: UiIconData::make_placeholder(kind_size),
            large_text: UiIconData::make_placeholder(kind_size),
            url: UiIconData::make_placeholder(kind_size),
            path: UiIconData::make_placeholder(kind_size),
            multi_path: UiIconData::make_placeholder(kind_size),
            favorite: UiIconData::make_placeholder(cbconf::FAVORITE_ICON_SIZE),
            arrow_left: UiIconData::make_placeholder(cbconf::TAB_ARROW_ICON_SIZE),
            arrow_right: UiIconData::make_placeholder(cbconf::TAB_ARROW_ICON_SIZE),
        }
    }

    /// The icon drawn at the left of an entry's row
    pub fn get_kind_icon(&self, kind: EntryKind) -> &UiIconData {
        match kind {
            EntryKind::SmallText => &self.small_text,
            EntryKind::LargeText => &self.large_text,
            EntryKind::Url => &self.url,
            EntryKind::Path => &self.path,
            EntryKind::MultiPath => &self.multi_path,
        }
    }

    pub fn get_favorite_icon(&self) -> &UiIconData {
        &self.favorite
    }

    pub fn get_arrow_left_icon(&self) -> &UiIconData {
        &self.arrow_left
    }

    pub fn get_arrow_right_icon(&self) -> &UiIconData {
        &self.arrow_right
    }

    pub fn get_mode_indicator(&self) -> ModeIndicator<'_> {
        ModeIndicator::Icon {
            pixels: self.mode_indicator.get_pixels(),
            size_px: self.mode_indicator.get_size_px(),
            tint_bgr: cbconf::MODE_ICON_TINT_BGR,
        }
    }
}
