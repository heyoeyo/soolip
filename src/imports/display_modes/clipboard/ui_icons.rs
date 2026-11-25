//! The clipboard UI's own icons (mode icon, entry kind icons and the favorites tab icon). There are only a few of
//! them, so they're all loaded up front at their true sizes (no atlas, slots or lazy loading).

use crate::imports;
use imports::config::{clipboard as cbconf, shared as sconf};
use imports::icons::loader::IconLoader;
use imports::icons::types::IconSource;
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
    /// Loads the icon at `size_px` x `size_px`. If it can't be loaded, it's a magenta square instead
    fn load(loader: &mut IconLoader, source: IconSource, size_px: i32) -> Self {
        let mut icon = Self::make_placeholder(size_px);
        if loader.load_from_source(&source, size_px, &mut icon.pixels).is_none() {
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

    /// A new copy of this icon flipped left to right
    fn flip_lr(&self) -> Self {
        let row_len = self.size_px as usize * BYTES_PER_PIXEL;
        let mut pixels = Vec::with_capacity(self.pixels.len());
        for row_bytes in self.pixels.chunks_exact(row_len) {
            for px in row_bytes.chunks_exact(BYTES_PER_PIXEL).rev() {
                pixels.extend_from_slice(px);
            }
        }
        Self { pixels, size_px: self.size_px }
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
    /// Loads all of the icons (the first load also builds the loader's theme index)
    pub fn load(loader: &mut IconLoader) -> Self {
        let named = |name: &str| IconSource::Named(name.to_string());
        let kind_size = cbconf::KIND_ICON_SIZE;

        // Note: The SVG points right, and the left arrow is just its mirror image
        let arrow_right = UiIconData::load(
            loader,
            IconSource::Embedded(cbconf::TAB_ARROW_ICON_BYTES),
            cbconf::TAB_ARROW_ICON_SIZE,
        );
        Self {
            arrow_left: arrow_right.flip_lr(),
            arrow_right,
            mode_indicator: UiIconData::load(loader, named(cbconf::MODE_ICON_NAME), sconf::MODE_ICON_SIZE),
            small_text: UiIconData::load(loader, named(cbconf::KIND_ICON_SMALL_TEXT_NAME), kind_size),
            large_text: UiIconData::load(loader, named(cbconf::KIND_ICON_LARGE_TEXT_NAME), kind_size),
            url: UiIconData::load(loader, named(cbconf::KIND_ICON_URL_NAME), kind_size),
            path: UiIconData::load(loader, named(cbconf::KIND_ICON_PATH_NAME), kind_size),
            multi_path: UiIconData::load(loader, named(cbconf::KIND_ICON_MULTI_PATH_NAME), kind_size),
            favorite: UiIconData::load(
                loader,
                IconSource::Embedded(cbconf::FAVICON_BYTES),
                cbconf::FAVORITE_ICON_SIZE,
            ),
        }
    }

    /// All placeholders, for tests (which have no loader)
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
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirroring_flips_rows_and_keeps_channels() {
        // A 2x2 icon with a distinct value in every byte
        let icon = UiIconData { pixels: (0..16).collect(), size_px: 2 };
        let mirrored = icon.flip_lr();
        assert_eq!(
            mirrored.pixels,
            vec![4, 5, 6, 7, 0, 1, 2, 3, 12, 13, 14, 15, 8, 9, 10, 11]
        );
        assert_eq!(mirrored.flip_lr().pixels, icon.pixels);
    }
}
