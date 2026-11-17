use std::time::Instant;

use crate::imports;
use imports::config::shared as sconf;
use imports::icons::loader::IconLoader;
use imports::pixel_buffer::BYTES_PER_PIXEL;

const MAGENTA_BGRA: [u8; BYTES_PER_PIXEL] = [255, 0, 255, 255]; // Opaque (so also valid premultiplied)

#[derive(Clone, Copy, PartialEq, Eq)]
enum IconState {
    NotLoaded,
    Missing,
    Loaded,
}

/// A set of same-sized icons (e.g. one per app) packed into one buffer. Icons are loaded the first time they're
/// requested, using a (shared) `IconLoader`. An icon is identified by its slot, which is its position in the list
/// of icon names the atlas was created with. Icon data is stored at: slot * bytes per icon.
/// Icons that are missing draw from a separate placeholder image.
pub struct IconAtlas {
    size_px: i32,                    // Width/height of every slot
    icon_names: Vec<Option<String>>, // Theme icon name or absolute path for each slot (`None` if it has no icon)
    pixels: Vec<u8>,
    state: Vec<IconState>,
    bytes_per_icon: usize,
    missing_pixels: Vec<u8>, // Image drawn in place of any missing icon
}

impl IconAtlas {
    /// Creates a (not yet loaded) slot for each name. Slots without a name are missing, so they draw the placeholder
    pub fn new(size_px: i32, icon_names: Vec<Option<String>>) -> Self {
        let bytes_per_icon = size_px as usize * size_px as usize * BYTES_PER_PIXEL;
        let mut missing_pixels = vec![0; bytes_per_icon];
        for px in missing_pixels.chunks_exact_mut(BYTES_PER_PIXEL) {
            px.copy_from_slice(&MAGENTA_BGRA);
        }
        let state = icon_names
            .iter()
            .map(|name| match name {
                Some(_) => IconState::NotLoaded,
                None => IconState::Missing,
            })
            .collect();
        Self {
            size_px,
            pixels: vec![0; icon_names.len() * bytes_per_icon],
            state,
            icon_names,
            bytes_per_icon,
            missing_pixels,
        }
    }

    /// The pixels to draw for the icon at `slot`, loading the icon first if this is the first request for it.
    /// Icons that can't be loaded give the placeholder instead.
    pub fn get_pixels(&mut self, slot: usize, loader: &mut IconLoader) -> &[u8] {
        if self.state[slot] == IconState::NotLoaded {
            self.load_icon(slot, loader);
        }
        if self.state[slot] == IconState::Missing {
            return &self.missing_pixels;
        }
        let start = slot * self.bytes_per_icon;
        &self.pixels[start..start + self.bytes_per_icon]
    }

    /// Loads the named icon into the slot. If loading fails then it's marked as missing
    fn load_icon(&mut self, slot: usize, loader: &mut IconLoader) {
        let Some(name) = self.icon_names[slot].as_deref() else {
            self.state[slot] = IconState::Missing;
            return;
        };
        let timer = Instant::now();
        let start = slot * self.bytes_per_icon;
        let dst = &mut self.pixels[start..start + self.bytes_per_icon];
        let is_loaded = loader.load_named_icon(name, self.size_px, dst).is_some();
        if imports::config::debug::PRINT_LOAD_TIMES {
            println!("Loaded {} in {} us", name, timer.elapsed().as_micros());
        }
        self.state[slot] = if is_loaded {
            IconState::Loaded
        } else {
            IconState::Missing
        };
    }

    /// Debugging aid: prints the icon's name and the file it resolves to.
    pub fn print_info(&self, slot: usize, loader: &mut IconLoader) {
        let Some(name) = self.icon_names[slot].as_deref() else {
            println!("No icon info (missing)");
            return;
        };
        match loader.resolve_path(name) {
            Some(path) => println!("Using icon: {}", path.display()),
            None => println!("Icon path: not found in theme '{}'", sconf::ICON_THEME),
        }
    }
}
