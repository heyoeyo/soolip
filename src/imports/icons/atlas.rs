use crate::imports;
use imports::icons::loader::IconLoader;
use imports::icons::pixel_ops::copy_centered;
use imports::icons::types::IconSpec;
use imports::pixel_buffer::BYTES_PER_PIXEL;

const MAGENTA_BGRA: [u8; BYTES_PER_PIXEL] = [0xFF, 0x00, 0xFF, 0xFF]; // Opaque (so also valid premultiplied)

#[derive(Clone, Copy, PartialEq, Eq)]
enum IconState {
    NotLoaded,
    Missing,
    Loaded,
}

/// All icons packed into one buffer. Every icon is the same size.
/// Icon data is stored at index: idx * bytes per icon
/// Icons that are missing draw from a separate placeholder image, so the slots can grow freely.
pub(super) struct IconAtlas {
    pub(super) size_px: i32, // Width/height of every slot
    pixels: Vec<u8>,
    state: Vec<IconState>,
    bytes_per_icon: usize,
    missing_pixels: Vec<u8>, // Image drawn in place of any missing icon
}

impl IconAtlas {
    pub(super) fn new(size_px: i32, icon_count: usize) -> Self {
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
    pub(super) fn add_slots(&mut self, count: usize) {
        let new_count = self.state.len() + count;
        self.state.resize(new_count, IconState::NotLoaded);
        self.pixels.resize(new_count * self.bytes_per_icon, 0);
    }

    /// Marks index as having no icon, so `get_pixels` returns the placeholder for it.
    pub(super) fn mark_missing(&mut self, icon_index: usize) {
        self.state[icon_index] = IconState::Missing;
    }

    pub(super) fn needs_load(&self, icon_index: usize) -> bool {
        self.state[icon_index] == IconState::NotLoaded
    }

    /// Loads the icon described by `spec` into the given index. An icon drawn smaller than the slot is centered in it,
    /// with the rest left transparent. If loading fails then it's marked as missing
    pub(super) fn load_icon(&mut self, spec: &IconSpec, store_index: usize, loader: &mut IconLoader) {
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
    pub(super) fn get_pixels(&self, icon_index: usize) -> &[u8] {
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
