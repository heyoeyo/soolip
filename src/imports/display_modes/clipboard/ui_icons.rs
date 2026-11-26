//! The clipboard UI's own icons (mode icon, entry kind icons and the favorites tab icon). There are only a few of
//! them, so they're all loaded up front at their true sizes (no atlas, slots or lazy loading).

use crate::imports;
use imports::config::{clipboard as cbconf, shared as sconf};
use imports::icons::pixel_ops::render_svg_data;
use imports::pixel_buffer::BYTES_PER_PIXEL;
use imports::renderer::ModeIndicator;

use super::store::EntryKind;

const MAGENTA_BGRA: [u8; BYTES_PER_PIXEL] = [255, 0, 255, 255]; // Opaque (so also valid premultiplied)

/// A single square icon of premultiplied BGRA pixels
pub struct UiIconData {
    pixels: Vec<u8>,
    size_px: i32,
}

impl UiIconData {
    /// Renders the SVG at `size_px` x `size_px`. If it can't be rendered, it's a magenta square instead
    fn load(svg_bytes: &[u8], size_px: i32) -> Self {
        let mut icon = Self::make_placeholder(size_px);
        if render_svg_data(svg_bytes, size_px, &mut icon.pixels).is_none() {
            // Note: A failed load can leave the pixels partly written
            icon = Self::make_placeholder(size_px);
        }
        icon
    }

    fn make_placeholder(size_px: i32) -> Self {
        let mut pixels = vec![0; size_px as usize * size_px as usize * BYTES_PER_PIXEL];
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
    /// Renders all of the (baked-in) icons
    pub fn load() -> Self {
        let kind_size = cbconf::KIND_ICON_SIZE;
        let arrow_size = cbconf::TAB_ARROW_ICON_SIZE;

        Self {
            arrow_left: UiIconData::load(cbconf::TAB_L_ARROW_ICON_BYTES, arrow_size),
            arrow_right: UiIconData::load(cbconf::TAB_R_ARROW_ICON_BYTES, arrow_size),
            mode_indicator: UiIconData::load(cbconf::MODE_ICON_BYTES, sconf::MODE_ICON_SIZE),
            small_text: UiIconData::load(cbconf::KIND_ICON_SMALL_TEXT_BYTES, kind_size),
            large_text: UiIconData::load(cbconf::KIND_ICON_LARGE_TEXT_BYTES, kind_size),
            url: UiIconData::load(cbconf::KIND_ICON_URL_BYTES, kind_size),
            path: UiIconData::load(cbconf::KIND_ICON_PATH_BYTES, kind_size),
            multi_path: UiIconData::load(cbconf::KIND_ICON_MULTI_PATH_BYTES, kind_size),
            favorite: UiIconData::load(cbconf::FAVICON_BYTES, cbconf::FAVORITE_ICON_SIZE),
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
