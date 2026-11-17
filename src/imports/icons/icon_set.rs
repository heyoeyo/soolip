use std::time::Instant;

use crate::imports;
use imports::config::shared as sconf;
use imports::icons::atlas::IconAtlas;
use imports::icons::loader::IconLoader;
use imports::icons::types::{IconSource, IconSpec, ReservedIcon};

/// Everything needed to draw icons: the specs to load, the loader that reads
/// them, and the atlas that caches the result. Icons are loaded on first use.
/// An icon is identified by its slot: the reserved icons come first (see `ReservedIcon`),
/// then each app's icon in app list order (see `append_app_names`).
pub struct IconSet {
    atlas: IconAtlas,
    loader: IconLoader,
    specs: Vec<Option<IconSpec>>, // How to load each slot's icon, or `None` if it has no icon
}

impl IconSet {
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
            if imports::config::debug::PRINT_LOAD_TIMES {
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
