use crate::imports;
use imports::config::shared as sconf;
use imports::text_rendering::{TextDrawer, TextFonts};

/// The text drawers for each part of the window. They all share the one embedded font and differ only in size
pub struct TextDrawing {
    pub large: TextDrawer,
    pub medium: TextDrawer,
    pub small: TextDrawer,
    pub extra_small: TextDrawer,
}

impl TextDrawing {
    /// Makes a drawer for each size (the glyph cache file is only written if the set of sizes changed)
    pub fn new() -> Self {
        let fonts = TextFonts::new_embedded();
        let large = fonts.make_drawer(sconf::LARGE_FONT_SIZE);
        let medium = fonts.make_drawer(sconf::MEDIUM_FONT_SIZE);
        let small = fonts.make_drawer(sconf::SMALL_FONT_SIZE);
        let extra_small = fonts.make_drawer(sconf::EXTRA_SMALL_FONT_SIZE);
        fonts.save_glyph_cache(&[&large, &medium, &small, &extra_small]);
        Self { large, medium, small, extra_small }
    }
}
