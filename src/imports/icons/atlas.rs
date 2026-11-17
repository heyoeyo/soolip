use std::collections::HashSet;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::imports;
use imports::caching::binary_io::write_file_atomic;
use imports::caching::icon_cache::{
    CachedIcon, IconCacheReader, clear_icon_cache_file, get_icon_cache_path, serialize_icon_cache,
};
use imports::config::{debug as dbgconf, shared as sconf};
use imports::icons::loader::IconLoader;
use imports::pixel_buffer::BYTES_PER_PIXEL;
use imports::xdg_pathing::data_search_dirs;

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
///
/// Loaded icons are saved to a cache file (see `save_cache_if_changed`) which is checked before the loader is used,
/// so that icons only need to be found, decoded and scaled once, rather than on every launch.
pub struct IconAtlas {
    size_px: i32,                    // Width/height of every slot
    icon_names: Vec<Option<String>>, // Theme icon name or absolute path for each slot (`None` if it has no icon)
    pixels: Vec<u8>,
    state: Vec<IconState>,
    bytes_per_icon: usize,
    missing_pixels: Vec<u8>,        // Image drawn in place of any missing icon
    cache: Option<IconCacheReader>, // Icons saved by earlier runs (None if there's no usable cache file)
    cache_key: String,
    need_update_cache: bool,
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

        let timer = Instant::now();
        let cache_key = build_cache_key(size_px);
        let cache = get_icon_cache_path().and_then(|path| IconCacheReader::open(&path, &cache_key, bytes_per_icon));
        if dbgconf::PRINT_LOAD_TIMES {
            match &cache {
                Some(cache) => println!(
                    "Opened icon cache ({} entries) in {} us",
                    cache.get_entry_count(),
                    timer.elapsed().as_micros()
                ),
                None => println!("No usable icon cache"),
            }
        }

        Self {
            size_px,
            pixels: vec![0; icon_names.len() * bytes_per_icon],
            state,
            icon_names,
            bytes_per_icon,
            missing_pixels,
            cache,
            cache_key,
            need_update_cache: false,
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
        self.get_slot_pixels(slot)
    }

    fn get_slot_pixels(&self, slot: usize) -> &[u8] {
        let start = slot * self.bytes_per_icon;
        &self.pixels[start..start + self.bytes_per_icon]
    }

    /// Gets the named icon into the slot, from the cache if it has it, otherwise from the loader.
    /// If loading fails then it's marked as missing
    fn load_icon(&mut self, slot: usize, loader: &mut IconLoader) {
        let Some(name) = self.icon_names[slot].as_deref() else {
            self.state[slot] = IconState::Missing;
            return;
        };
        let timer = Instant::now();
        let start = slot * self.bytes_per_icon;
        let dst = &mut self.pixels[start..start + self.bytes_per_icon];

        if let Some(cached_icon) = self.cache.as_ref().and_then(|cache| cache.get_icon(name)) {
            self.state[slot] = match cached_icon {
                CachedIcon::Loaded(cached_pixels) => {
                    dst.copy_from_slice(cached_pixels);
                    IconState::Loaded
                }
                CachedIcon::Missing => IconState::Missing,
            };
            if dbgconf::PRINT_LOAD_TIMES {
                println!("Loaded {} from cache in {} us", name, timer.elapsed().as_micros());
            }
            return;
        }

        let is_loaded = loader.load_named_icon(name, self.size_px, dst).is_some();
        self.need_update_cache = true;
        if dbgconf::PRINT_LOAD_TIMES {
            println!("Loaded {} in {} us", name, timer.elapsed().as_micros());
        }
        self.state[slot] = if is_loaded {
            IconState::Loaded
        } else {
            IconState::Missing
        };
    }

    /// Writes the cache file, if any icon was loaded that the cache didn't already have. The file keeps what it had
    /// before (so icons that weren't needed this time aren't forgotten), except for icons that no app uses any more.
    pub fn save_cache_if_changed(&self) {
        if !self.need_update_cache {
            return;
        }
        let Some(file_path) = get_icon_cache_path() else {
            return;
        };
        let timer = Instant::now();

        // Everything this run found out comes first, so it wins over anything the old file said about the same name
        let mut icons: Vec<(&str, CachedIcon<'_>)> = Vec::with_capacity(self.icon_names.len());
        for (slot, name) in self.icon_names.iter().enumerate() {
            let Some(name) = name.as_deref() else {
                continue;
            };
            match self.state[slot] {
                IconState::Loaded => icons.push((name, CachedIcon::Loaded(self.get_slot_pixels(slot)))),
                IconState::Missing => icons.push((name, CachedIcon::Missing)),
                IconState::NotLoaded => {}
            }
        }
        if let Some(cache) = &self.cache {
            let used_names: HashSet<&str> = self.icon_names.iter().flatten().map(String::as_str).collect();
            icons.extend(cache.iter().filter(|(name, _)| used_names.contains(name)));
        }

        // Note: The build time is kept from the old file, so it says how long ago the cache was started from scratch
        let built_secs = match &self.cache {
            Some(cache) => cache.get_built_secs(),
            None => get_unix_seconds_now(),
        };
        let file_bytes = serialize_icon_cache(&self.cache_key, self.bytes_per_icon, built_secs, &icons);
        if let Err(err) = write_file_atomic(&file_path, &file_bytes) {
            eprintln!("Failed to save the icon cache: {err}");
        } else if dbgconf::PRINT_LOAD_TIMES {
            println!(
                "Saved icon cache ({} bytes) in {} us",
                file_bytes.len(),
                timer.elapsed().as_micros()
            );
        }
    }

    /// Removes the cache file and forgets everything loaded, so icons are loaded from scratch (as they're requested)
    pub fn clear_cache(&mut self) {
        if let Err(err) = clear_icon_cache_file() {
            eprintln!("Failed to remove the icon cache: {err}");
        }
        self.cache = None;
        for (state, name) in self.state.iter_mut().zip(&self.icon_names) {
            if name.is_some() {
                *state = IconState::NotLoaded;
            }
        }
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

/// The settings that decide which icons we'd find. A cache file made with different ones can't be trusted
fn build_cache_key(size_px: i32) -> String {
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

fn get_unix_seconds_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}
