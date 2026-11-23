use std::time::Instant;

use crate::imports;
use imports::caching::appsearch_cache::{IconSlots, SlotState};
use imports::config::{debug as dbgconf, shared as sconf};
use imports::icons::loader::IconLoader;
use imports::pixel_buffer::BYTES_PER_PIXEL;
use imports::string_column::StringColumn;
use imports::xdg_pathing::data_search_dirs;

const MAGENTA_BGRA: [u8; BYTES_PER_PIXEL] = [255, 0, 255, 255]; // Opaque (so also valid premultiplied)

#[derive(Clone, Copy, PartialEq, Eq)]
enum IconState {
    NotLoaded,
    Missing,
    Loaded, // Pixels are in the atlas's own buffer
    Cached, // Pixels are used directly from the cache file's bytes (the slot is the same one as in the file)
}

/// A set of same-sized icons (e.g. one per app) packed into one buffer. Icons are loaded the first time they're
/// requested, using a (shared) `IconLoader`. An icon is identified by its slot, which is its position in the list
/// of icon names the atlas was created with. Icon data is stored at: slot * bytes per icon.
/// Icons that are missing draw from a separate placeholder image.
///
/// Loaded icons are saved into the app cache file (see `save_cache_if_changed`), whose slots are checked before the
/// loader is used, so that icons only need to be found, decoded and scaled once, rather than on every launch.
/// The file's slot `i` is for the icon at slot `i` here, since both follow the order of the apps.
pub struct IconAtlas {
    size_px: i32,             // Width/height of every slot
    icon_names: StringColumn, // Theme icon name or absolute path for each slot (empty if it has no icon)
    pixels: Vec<u8>,
    state: Vec<IconState>,
    bytes_per_icon: usize,
    missing_pixels: Vec<u8>,        // Image drawn in place of any missing icon
    cache_slots: Option<IconSlots>, // Icons saved by earlier runs (None if there's no usable cache file)
    unsaved_slots: Vec<usize>,      // Slots that were loaded by the loader (not the cache), and aren't saved yet
}

impl IconAtlas {
    /// The size in bytes of every icon of `size_px`. Note: The cache file needs this too, to check it matches
    pub fn get_bytes_per_icon(size_px: i32) -> usize {
        size_px as usize * size_px as usize * BYTES_PER_PIXEL
    }

    /// Creates a (not yet loaded) slot for each name. Slots with an empty name are missing, so they draw the
    /// placeholder. `cache_slots` are the saved icons (they have to be for the same list of names, and made for this
    /// `size_px`)
    pub fn new(size_px: i32, icon_names: StringColumn, cache_slots: Option<IconSlots>) -> Self {
        let bytes_per_icon = Self::get_bytes_per_icon(size_px);
        let mut missing_pixels = vec![0; bytes_per_icon];
        for px in missing_pixels.chunks_exact_mut(BYTES_PER_PIXEL) {
            px.copy_from_slice(&MAGENTA_BGRA);
        }
        let num_icons = icon_names.get_len();
        let state = (0..num_icons)
            .map(|slot| match Self::get_icon_name(&icon_names, slot) {
                Some(_) => IconState::NotLoaded,
                None => IconState::Missing,
            })
            .collect();

        // Note: A cache for a different number of apps can't be used (this shouldn't happen, but slots would be wrong)
        let cache_slots = cache_slots.filter(|slots| slots.get_num_icons() == num_icons);
        if dbgconf::PRINT_LOAD_TIMES && cache_slots.is_none() {
            println!("No usable icon cache");
        }

        Self {
            size_px,
            pixels: vec![0; num_icons * bytes_per_icon],
            state,
            icon_names,
            bytes_per_icon,
            missing_pixels,
            cache_slots,
            unsaved_slots: Vec::new(),
        }
    }

    /// The pixels to draw for the icon at `slot`, loading the icon first if this is the first request for it.
    /// Icons that can't be loaded give the placeholder instead.
    pub fn get_pixels(&mut self, slot: usize, loader: &mut IconLoader) -> &[u8] {
        if self.state[slot] == IconState::NotLoaded {
            self.load_icon(slot, loader);
        }
        match self.state[slot] {
            IconState::Loaded => self.get_slot_pixels(slot),
            IconState::Cached => self
                .cache_slots
                .as_ref()
                .and_then(|slots| slots.get_pixels(slot))
                .unwrap_or(&self.missing_pixels),
            IconState::Missing | IconState::NotLoaded => &self.missing_pixels,
        }
    }

    /// The icon name for `slot` (None if the app has no icon)
    /// Note: Takes the column (not `&self`) so callers can still change other fields while holding the name
    fn get_icon_name(icon_names: &StringColumn, slot: usize) -> Option<&str> {
        Some(icon_names.get(slot)).filter(|name| !name.is_empty())
    }

    fn get_slot_pixels(&self, slot: usize) -> &[u8] {
        let start = slot * self.bytes_per_icon;
        &self.pixels[start..start + self.bytes_per_icon]
    }

    /// Gets the named icon into the slot, from the cache if it has it, otherwise from the loader.
    /// If loading fails then it's marked as missing
    fn load_icon(&mut self, slot: usize, loader: &mut IconLoader) {
        let Some(name) = Self::get_icon_name(&self.icon_names, slot) else {
            self.state[slot] = IconState::Missing;
            return;
        };
        let timer = Instant::now();

        // Note: Cached icons aren't copied, `get_pixels` borrows them from the cache file's bytes when drawing
        let cached_state = self.cache_slots.as_ref().map(|slots| slots.get_state(slot));
        if let Some(cached_state @ (SlotState::Loaded | SlotState::Missing)) = cached_state {
            self.state[slot] = match cached_state {
                SlotState::Loaded => IconState::Cached,
                _ => IconState::Missing,
            };
            if dbgconf::PRINT_LOAD_TIMES {
                println!("Loaded {} from cache in {} us", name, timer.elapsed().as_micros());
            }
            return;
        }

        let start = slot * self.bytes_per_icon;
        let dst = &mut self.pixels[start..start + self.bytes_per_icon];
        let is_loaded = loader.load_named_icon(name, self.size_px, dst).is_some();
        self.unsaved_slots.push(slot);
        if dbgconf::PRINT_LOAD_TIMES {
            println!("Loaded {} in {} us", name, timer.elapsed().as_micros());
        }
        self.state[slot] = if is_loaded {
            IconState::Loaded
        } else {
            IconState::Missing
        };
    }

    /// Saves the icons that were loaded this run into the cache file (in place, only their own slots are written)
    pub fn save_cache_if_changed(&self) {
        let Some(slots) = &self.cache_slots else {
            return;
        };
        if self.unsaved_slots.is_empty() {
            return;
        }
        let timer = Instant::now();

        for &slot in &self.unsaved_slots {
            let save_result = match self.state[slot] {
                IconState::Loaded => slots.save_slot(slot, Some(self.get_slot_pixels(slot))),
                IconState::Missing => slots.save_slot(slot, None),
                IconState::Cached | IconState::NotLoaded => continue,
            };
            if let Err(err) = save_result {
                eprintln!("Failed to save the icon cache: {err}");
                return;
            }
        }
        if dbgconf::PRINT_LOAD_TIMES {
            println!(
                "Saved {} icons to cache in {} us",
                self.unsaved_slots.len(),
                timer.elapsed().as_micros()
            );
        }
    }

    /// Forgets everything loaded, so icons are loaded from scratch (as they're requested). Nothing is saved after this
    /// Note: This doesn't remove the cache file. Whoever clears the app cache file is responsible for that
    pub fn clear_cache(&mut self) {
        self.cache_slots = None;
        self.unsaved_slots.clear();
        for (slot, state) in self.state.iter_mut().enumerate() {
            if Self::get_icon_name(&self.icon_names, slot).is_some() {
                *state = IconState::NotLoaded;
            }
        }
    }

    /// Debugging aid: prints the icon's name and the file it resolves to.
    pub fn print_info(&self, slot: usize, loader: &mut IconLoader) {
        let Some(name) = Self::get_icon_name(&self.icon_names, slot) else {
            println!("No icon info (missing)");
            return;
        };
        match loader.resolve_path(name) {
            Some(path) => println!("Using icon: {}", path.display()),
            None => println!("Icon path: not found in theme '{}'", sconf::ICON_THEME),
        }
    }
}

/// The settings that decide which icons we'd find. A cache file made with different ones can't be trusted
pub fn build_icon_key(size_px: i32) -> String {
    let icon_dir_strs: Vec<String> = data_search_dirs("icons")
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    format!(
        "theme={};size={};dirs={}",
        sconf::ICON_THEME,
        size_px,
        icon_dir_strs.join(":")
    )
}
