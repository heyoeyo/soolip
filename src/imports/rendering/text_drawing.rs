use crate::imports;
use imports::config::shared as sconf;
use imports::text_rendering::{TextDrawer, TextFonts};

/// The text drawers for each part of the window. They all share the one embedded font and differ only in size. The
/// fields are public so a mode can draw into its list area, e.g. `renderer.text.list.draw_text(...)`
pub struct TextDrawing {
    pub input: TextDrawer,
    pub footer: TextDrawer,
    pub list: TextDrawer,
    pub list_small: TextDrawer,
}

impl TextDrawing {
    /// Makes a drawer for each size (the glyph cache file is only written if the set of sizes changed)
    pub fn new() -> Self {
        let fonts = TextFonts::new_embedded();
        let input = fonts.make_drawer(sconf::INPUT_FONT_SIZE);
        let footer = fonts.make_drawer(sconf::FOOTER_FONT_SIZE);
        let list = fonts.make_drawer(sconf::LIST_FONT_SIZE_REGULAR);
        let list_small = fonts.make_drawer(sconf::LIST_FONT_SIZE_SMALL);
        fonts.save_glyph_cache(&[&input, &footer, &list, &list_small]);
        Self { input, footer, list, list_small }
    }
}
