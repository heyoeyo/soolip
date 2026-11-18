use crate::imports;
use imports::renderer::{InputBadge, Renderer};

/// A way to indicate a selection change to the current active mode
pub enum SelectionChangeRequest {
    JumpRows(isize),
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
    /// This mode was just switched to, before `on_query_changed`. A place for lazy init work. By default nothing
    /// happens. Note: Not called for the mode a window starts in, and may be called many times, so keep it idempotent
    fn on_mode_selected(&mut self) {}

    /// The input text changed, or this mode was just switched to
    fn on_query_changed(&mut self, query_str: &str);

    /// Enter was pressed. By default nothing happens
    fn on_enter(&mut self, _query_str: &str) -> EnterAction {
        EnterAction::Stay
    }

    /// Alternate enter command. Returns true if a redraw is needed. Does nothing by default
    fn on_alt_enter(&mut self, _query_str: &str) -> bool {
        false
    }

    /// A small tag to show at the right of the input box. By default there isn't one
    fn get_input_badge(&self) -> Option<InputBadge> {
        None
    }

    /// Tab was pressed. The query is passed along because this may change what the list shows.
    /// Returns true if anything changed (so a redraw is needed). By default nothing happens
    fn on_tab(&mut self, _query_str: &str) -> bool {
        false
    }

    /// Left (delta is -1) or right (delta is 1) was pressed. Returns None if the mode isn't interested, so the input's
    /// caret moves as normal, or Some(redraw_needed) if the mode handled it. The query is passed along because
    /// handling this may change what the list shows. By default the key is left to the caret
    fn on_horizontal_arrow(&mut self, _delta: isize, _query_str: &str) -> Option<bool> {
        None
    }

    /// Ctrl+S was pressed (save the selected entry, e.g. as a clipboard favorite). Returns true if anything changed
    /// (so a redraw is needed). The query is passed along because this may change what the list shows. By default
    /// nothing happens
    fn on_save(&mut self, _query_str: &str) -> bool {
        false
    }

    /// Ctrl+H ('hide') was pressed. Returns true if anything changed (so a redraw is needed).
    ///  The query is passed along because this may change what the list shows. By default nothing happens
    fn on_hide(&mut self, _query_str: &str) -> bool {
        false
    }

    /// Adjust selection of current mode. Returns true if anything changed (so a redraw is needed)
    fn change_selection(&mut self, request: SelectionChangeRequest) -> bool;

    /// Draws the list area (and any footer text) over the shared background
    fn draw(&mut self, renderer: &mut Renderer);
}
