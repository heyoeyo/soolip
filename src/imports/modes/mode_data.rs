use crate::imports;
use imports::config as cfg;
use imports::modes::Mode;
use imports::modes::app_search::AppSearchMode;
use imports::modes::calculator::CalculatorMode;
use imports::modes::clipboard::ClipboardMode;
use imports::modes::spellcheck::SpellcheckMode;
use imports::renderer::Renderer;

/// Indicator for which mode the launcher is in
#[derive(Clone, Copy, PartialEq)]
pub enum ActiveMode {
    AppSearch,
    Spellcheck,
    Calculator,
    Clipboard,
}

impl ActiveMode {
    fn into_iter() -> impl Iterator<Item = Self> {
        [
            ActiveMode::AppSearch,
            ActiveMode::Spellcheck,
            ActiveMode::Calculator,
            ActiveMode::Clipboard,
        ]
        .into_iter()
    }

    /// The single character typed to switch to this mode, which is also shown next to the input
    pub fn get_glyph(self) -> &'static str {
        match self {
            ActiveMode::AppSearch => "@",
            ActiveMode::Spellcheck => "?",
            ActiveMode::Calculator => "=",
            ActiveMode::Clipboard => "!",
        }
    }

    /// Text shown in the empty input box
    pub fn get_placeholder(self) -> &'static str {
        match self {
            ActiveMode::AppSearch => cfg::PLACEHOLDER_APPS_TEXT,
            ActiveMode::Spellcheck => cfg::PLACEHOLDER_SPELL_TEXT,
            ActiveMode::Calculator => cfg::PLACEHOLDER_CALC_TEXT,
            ActiveMode::Clipboard => cfg::PLACEHOLDER_CLIP_TEXT,
        }
    }

    pub fn from_trigger(text: &str) -> Option<ActiveMode> {
        Self::into_iter().find(|mode| mode.get_glyph() == text)
    }
}

/// Every mode, all kept alive for the whole run so each one holds on to its own data
/// (e.g. the calculator history) while another mode is showing.
/// The fields are public for the few things that only one mode does (e.g. the app debug keys),
/// while anything generic goes through `get_mut`.
pub struct ModeData {
    pub appsearch: AppSearchMode,
    pub spellcheck: SpellcheckMode,
    pub calculator: CalculatorMode,
    pub clipboard: ClipboardMode,
    active_mode: ActiveMode,
}

impl ModeData {
    pub fn new(renderer: &mut Renderer) -> Self {
        Self {
            appsearch: AppSearchMode::new(renderer),
            spellcheck: SpellcheckMode::new(),
            calculator: CalculatorMode::new(&renderer.layout),
            clipboard: ClipboardMode::new(),
            active_mode: ActiveMode::AppSearch,
        }
    }

    /// Returns: active_glyph, active_placeholder_string
    pub fn get_render_data(&self) -> (&'static str, &'static str) {
        (self.active_mode.get_glyph(), self.active_mode.get_placeholder())
    }

    pub fn get_active_mode(&self) -> ActiveMode {
        self.active_mode
    }

    /// Set new active mode. Returns true if mode actually changed
    pub fn set_mode(&mut self, active_mode: ActiveMode) -> bool {
        let is_changed = active_mode != self.active_mode;
        self.active_mode = active_mode;
        is_changed
    }

    pub fn get_mut(&mut self) -> &mut dyn Mode {
        match self.active_mode {
            ActiveMode::AppSearch => &mut self.appsearch,
            ActiveMode::Spellcheck => &mut self.spellcheck,
            ActiveMode::Calculator => &mut self.calculator,
            ActiveMode::Clipboard => &mut self.clipboard,
        }
    }
}
