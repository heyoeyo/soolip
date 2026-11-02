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
    pub fn get_glyph(self) -> &'static str {
        match self {
            ActiveMode::AppSearch => "@",
            ActiveMode::Spellcheck => "?",
            ActiveMode::Calculator => "=",
        }
    }

    pub fn get_placeholder(self) -> &'static str {
        match self {
            ActiveMode::AppSearch => cfg::PLACEHOLDER_APPS_TEXT,
            ActiveMode::Spellcheck => cfg::PLACEHOLDER_SPELL_TEXT,
            ActiveMode::Calculator => cfg::PLACEHOLDER_CALC_TEXT,
        }
    }

    pub fn from_trigger(text: &str) -> Option<ActiveMode> {
        match text {
            "@" => Some(ActiveMode::AppSearch),
            "?" => Some(ActiveMode::Spellcheck),
            "=" => Some(ActiveMode::Calculator),
            _ => None,
        }
    }
}

/// What a mode made of a new query
pub enum QueryResult {
    Handled,
    DeferTo(ActiveMode), // The query means nothing here, so another mode should be shown for it instead
}

/// A way of moving the selection through a mode's list
pub enum Nav {
    Rows(isize), // Negative is up. Single steps wrap around, bigger jumps stop at the ends
    ToStart,
    ToEnd,
}

/// What should happen after a mode handled an Enter key press
pub enum EnterAction {
    Stay, // Nothing more (e.g. nothing was selected, or the mode's action failed)
    Exit, // The mode did its job (launched an app, copied text, etc), so close the launcher
    // Replace the input text and switch to a mode (e.g. recalling a result)
    SetInput { text_str: String, active_mode: ActiveMode },
}

/// Everything that is specific to one mode of the launcher (app list, spell-check, etc): the mode's
/// own data, how it reacts to keys and how its list area is drawn. `AppState` owns the shared parts
/// (window, input text, shared background) and forwards to the active mode.
pub trait Mode {
    /// The input text changed, or this mode was just switched to
    fn on_query_changed(&mut self, query_str: &str) -> QueryResult;

    /// Moves the selection. Returns true if anything changed (so a redraw is needed)
    fn navigate(&mut self, nav: Nav) -> bool;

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
pub struct Modes {
    pub appsearch: AppSearchMode,
    pub spellcheck: SpellcheckMode,
    pub calculator: CalculatorMode,
}

impl Modes {
    pub fn new(renderer: &mut Renderer) -> Self {
        Self {
            appsearch: AppSearchMode::new(renderer),
            spellcheck: SpellcheckMode::new(),
            calculator: CalculatorMode::new(&renderer.layout),
        }
    }

    /// The mode for `mode_id`, as a trait object so that callers don't need to know which one it is
    pub fn get_mut(&mut self, mode_id: ActiveMode) -> &mut dyn Mode {
        match mode_id {
            ActiveMode::AppSearch => &mut self.appsearch,
            ActiveMode::Spellcheck => &mut self.spellcheck,
            ActiveMode::Calculator => &mut self.calculator,
        }
    }
}
