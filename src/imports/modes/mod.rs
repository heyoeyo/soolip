pub mod app_search;
pub mod calculator;
pub mod spellcheck;

use crate::imports;
use app_search::AppSearchMode;
use calculator::CalculatorMode;
use imports::config as cfg;
use imports::renderer::Renderer;
use spellcheck::SpellcheckMode;

/// Indicator for which mode the launcher is in
#[derive(Clone, Copy, PartialEq)]
pub enum ActiveMode {
    AppSearch,
    Spellcheck,
    Calculator,
}

impl ActiveMode {
    pub fn from_trigger(text: &str) -> Option<ActiveMode> {
        match text {
            "@" => Some(ActiveMode::AppSearch),
            "?" => Some(ActiveMode::Spellcheck),
            "=" => Some(ActiveMode::Calculator),
            _ => None,
        }
    }
}

/// A way of moving the selection through a mode's list
pub enum NavigateCommand {
    Rows(isize), // Negative is up. Single steps wrap around, bigger jumps stop at the ends
    ToStart,
    ToEnd,
}

/// What should happen after a mode handled an Enter key press
pub enum EnterAction {
    Stay,
    Exit,
    UpdateInput { text_str: String },
}

/// Everything that is specific to one mode of the launcher (app list, spell-check, etc): the mode's
/// own data, how it reacts to keys and how its list area is drawn. `AppState` owns the shared parts
/// (window, input text, shared background) and forwards to the active mode.
pub trait Mode {
    /// The input text changed, or this mode was just switched to
    fn on_query_changed(&mut self, query_str: &str);

    /// Moves the selection. Returns true if anything changed (so a redraw is needed)
    fn navigate(&mut self, nav: NavigateCommand) -> bool;

    /// Enter was pressed. By default nothing happens
    fn on_enter(&mut self, _query_str: &str) -> EnterAction {
        EnterAction::Stay
    }

    /// Draws the list area (and any footer text) over the shared background
    fn draw(&mut self, renderer: &mut Renderer);
}

/// Every mode, all kept alive for the whole run so each one holds on to its own data
/// (e.g. the calculator history) while another mode is showing.
/// The fields are public for the few things that only one mode does (e.g. the app debug keys),
/// while anything generic goes through `get_mut`.
pub struct ModeData {
    pub appsearch: AppSearchMode,
    pub spellcheck: SpellcheckMode,
    pub calculator: CalculatorMode,
    active_mode: ActiveMode,
    active_glyph: String,
    active_placeholder_txt: String,
}

impl ModeData {
    pub fn new(renderer: &mut Renderer) -> Self {
        Self {
            appsearch: AppSearchMode::new(renderer),
            spellcheck: SpellcheckMode::new(),
            calculator: CalculatorMode::new(&renderer.layout),
            active_mode: ActiveMode::AppSearch,
            active_glyph: "@".to_string(),
            active_placeholder_txt: cfg::PLACEHOLDER_APPS_TEXT.to_string(),
        }
    }

    /// Returns: active_glyph, active_placeholder_string
    pub fn get_render_data(&self) -> (&String, &String) {
        (&self.active_glyph, &self.active_placeholder_txt)
    }

    pub fn get_active_mode(&self) -> ActiveMode {
        self.active_mode
    }

    /// Set new active mode. Returns true if mode actually changed
    pub fn set_mode(&mut self, active_mode: ActiveMode) -> bool {
        let is_changed = active_mode != self.active_mode;
        if is_changed {
            self.active_mode = active_mode;
            let render_data = match active_mode {
                ActiveMode::AppSearch => ("@", cfg::PLACEHOLDER_APPS_TEXT),
                ActiveMode::Spellcheck => ("?", cfg::PLACEHOLDER_SPELL_TEXT),
                ActiveMode::Calculator => ("=", cfg::PLACEHOLDER_CALC_TEXT),
            };
            self.active_glyph = render_data.0.to_string();
            self.active_placeholder_txt = render_data.1.to_string();
        }

        is_changed
    }

    pub fn get_mut(&mut self) -> &mut dyn Mode {
        match self.active_mode {
            ActiveMode::AppSearch => &mut self.appsearch,
            ActiveMode::Spellcheck => &mut self.spellcheck,
            ActiveMode::Calculator => &mut self.calculator,
        }
    }
}
