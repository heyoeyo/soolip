use crate::imports;
use imports::config as conf;
use imports::display_modes::appsearch::AppSearchMode;
use imports::display_modes::calculator::CalculatorMode;
use imports::display_modes::clipboard::ClipboardMode;
use imports::display_modes::spellcheck::SpellcheckMode;
use imports::display_modes::{EnterAction, Mode};
use imports::renderer::{ModeIndicator, Renderer};

/// Which UI a window process shows, chosen when it starts
#[derive(Clone, Copy, PartialEq)]
pub enum UiKind {
    Launcher,  // App search, with the calculator and spellcheck modes to switch to
    Clipboard, // Clipboard history only
}

impl UiKind {
    pub fn get_other(self) -> Self {
        match self {
            UiKind::Launcher => UiKind::Clipboard,
            UiKind::Clipboard => UiKind::Launcher,
        }
    }

    /// The command line argument that starts this UI (the launcher is the default, so it needs none)
    pub fn get_cli_arg(self) -> Option<&'static str> {
        match self {
            UiKind::Launcher => Some(conf::shared::OPEN_AS_LAUNCHER_ARG),
            UiKind::Clipboard => Some(conf::shared::OPEN_AS_CLIPBOARD_ARG),
        }
    }
}

/// Indicator for which mode the launcher UI is in
#[derive(Clone, Copy, PartialEq)]
pub enum ActiveMode {
    AppSearch,
    Spellcheck,
    Calculator,
}

impl ActiveMode {
    const ALL: [ActiveMode; 3] = [ActiveMode::AppSearch, ActiveMode::Spellcheck, ActiveMode::Calculator];

    /// The mode `delta` steps along from this one (with wrap-around)
    fn get_stepped(self, delta: isize) -> Self {
        let idx = Self::ALL.iter().position(|&mode| mode == self).unwrap_or(0);
        Self::ALL[(idx as isize + delta).rem_euclid(Self::ALL.len() as isize) as usize]
    }

    /// The single character typed to switch to this mode
    pub fn get_trigger(self) -> &'static str {
        match self {
            ActiveMode::AppSearch => "@",
            ActiveMode::Spellcheck => "?",
            ActiveMode::Calculator => "=",
        }
    }

    /// Text shown in the empty input box
    pub fn get_placeholder(self) -> &'static str {
        match self {
            ActiveMode::AppSearch => conf::appsearch::PLACEHOLDER_TEXT,
            ActiveMode::Spellcheck => conf::spellcheck::PLACEHOLDER_TEXT,
            ActiveMode::Calculator => conf::calculator::PLACEHOLDER_TEXT,
        }
    }

    pub fn from_trigger(text: &str) -> Option<ActiveMode> {
        Self::ALL.into_iter().find(|mode| mode.get_trigger() == text)
    }
}

/// The modes of the launcher UI, all kept alive for the whole run so each one holds on to its own data
/// (e.g. the calculator history) while another mode is showing.
pub struct LauncherModes {
    appsearch: AppSearchMode,
    spellcheck: SpellcheckMode,
    calculator: CalculatorMode,
    active_mode: ActiveMode,
}

/// All of the mode data for a window process. Only the modes that its UI needs are created
/// (e.g. the clipboard UI never loads the app list), which helps start-up time.
pub enum DisplayModeData {
    Launcher(LauncherModes),
    // The only mode, so there's nothing to switch to or from
    Clipboard { mode: ClipboardMode },
}

impl DisplayModeData {
    pub fn new(ui_kind: UiKind, renderer: &mut Renderer) -> Self {
        match ui_kind {
            UiKind::Launcher => DisplayModeData::Launcher(LauncherModes {
                appsearch: AppSearchMode::new(renderer),
                spellcheck: SpellcheckMode::new(&renderer.layout),
                calculator: CalculatorMode::new(&renderer.layout),
                active_mode: ActiveMode::AppSearch,
            }),
            UiKind::Clipboard => DisplayModeData::Clipboard { mode: ClipboardMode::new(renderer) },
        }
    }

    /// Returns: active_mode_indicator, active_placeholder_string
    pub fn get_render_data(&self) -> (ModeIndicator<'_>, &'static str) {
        match self {
            DisplayModeData::Launcher(modes) => (
                ModeIndicator::Glyph(modes.active_mode.get_trigger()),
                modes.active_mode.get_placeholder(),
            ),
            DisplayModeData::Clipboard { mode } => (mode.get_mode_indicator(), conf::clipboard::PLACEHOLDER_TEXT),
        }
    }

    /// Switches mode if `text` is a mode's trigger character. Returns None if it isn't (or if this UI has no
    /// switchable modes), so the text should be treated as normal input. Otherwise returns true if mode changed
    pub fn switch_mode_from_trigger(&mut self, text: &str) -> Option<bool> {
        let DisplayModeData::Launcher(_) = self else {
            return None;
        };
        let new_active_mode = ActiveMode::from_trigger(text)?;
        Some(self.set_mode(new_active_mode))
    }

    /// Enter was pressed. Let the active mode decide what to do with this...
    /// As a convenience, if the input would only make sense as a calculation we allow
    /// an auto-switch into calculator mode before triggering the enter response
    pub fn on_enter(&mut self, query_str: &str) -> EnterAction {
        if let DisplayModeData::Launcher(modes) = self {
            let may_need_calculator_switch = match modes.active_mode {
                ActiveMode::Calculator => false,
                ActiveMode::AppSearch => modes.appsearch.get_num_queried() == 0,
                ActiveMode::Spellcheck => {
                    let few_matches = modes.spellcheck.get_num_matches() <= 1;
                    few_matches && query_str.chars().any(|c| c.is_ascii_digit())
                }
            };

            if may_need_calculator_switch && CalculatorMode::is_valid_expression(query_str) {
                modes.active_mode = ActiveMode::Calculator;
                modes.calculator.on_query_changed(query_str);
            }
        }

        self.get_mut().on_enter(query_str)
    }

    /// Set new active mode. Returns true if mode actually changed (always false for UIs without switchable modes)
    pub fn set_mode(&mut self, active_mode: ActiveMode) -> bool {
        match self {
            DisplayModeData::Launcher(modes) => {
                let is_changed = active_mode != modes.active_mode;
                modes.active_mode = active_mode;
                if is_changed && active_mode == ActiveMode::Spellcheck {
                    modes.spellcheck.warm_up();
                }
                is_changed
            }
            DisplayModeData::Clipboard { .. } => false,
        }
    }

    /// Change modes (if possible) with wrap-around. Returns true if mode actually changed
    pub fn cycle_mode(&mut self, delta: isize, query_str: &str) -> bool {
        match self {
            DisplayModeData::Launcher(modes) => {
                let new_mode = modes.active_mode.get_stepped(delta);
                if !self.set_mode(new_mode) {
                    return false;
                }
                // Note: The query text carries over, so the new mode has to catch up with it
                self.get_mut().on_query_changed(query_str);
                true
            }
            DisplayModeData::Clipboard { mode } => {
                mode.move_tab(delta, query_str);
                true
            }
        }
    }

    /// Lets the modes save anything worth keeping for the next launch. Call this before exiting
    /// Note: This includes modes that aren't being shown (e.g. the app list when in calculator mode)
    pub fn save_caches(&self) {
        if let DisplayModeData::Launcher(modes) = self {
            modes.appsearch.save_caches();
            modes.calculator.save_caches();
        }
    }

    /// The app search mode, but only while it's the one being shown (for its debug keys)
    pub fn get_active_appsearch_mut(&mut self) -> Option<&mut AppSearchMode> {
        match self {
            DisplayModeData::Launcher(modes) if modes.active_mode == ActiveMode::AppSearch => {
                Some(&mut modes.appsearch)
            }
            _ => None,
        }
    }

    pub fn get_mut(&mut self) -> &mut dyn Mode {
        match self {
            DisplayModeData::Launcher(modes) => match modes.active_mode {
                ActiveMode::AppSearch => &mut modes.appsearch,
                ActiveMode::Spellcheck => &mut modes.spellcheck,
                ActiveMode::Calculator => &mut modes.calculator,
            },
            DisplayModeData::Clipboard { mode, .. } => mode,
        }
    }
}
