use crate::imports;
use imports::layout::ContentRegions;
use imports::list_selection::ListSelection;
use imports::renderer::{DebugRowRenderTimer, InputBadge, Renderer};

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

    /// How the mode divides up the content area (where the header and list rows go)
    fn get_content_regions(&self) -> ContentRegions;

    /// A copy of the list's current selection & scroll state (compared against the state at the last draw)
    fn get_list_selection(&self) -> ListSelection;

    /// Draws the mode's header (above the list), if it has one. By default there isn't one
    fn draw_header(&mut self, _renderer: &mut Renderer) {}

    /// Re-draws the header only if a selection change altered it (e.g. focus moving to the tabs), otherwise does
    /// nothing. By default the header doesn't depend on the selection
    fn redraw_header_if_changed(&mut self, _renderer: &mut Renderer) {}

    /// How many list rows currently have something to draw (never more than fit on screen)
    fn get_num_visible_rows(&self) -> usize;

    /// Draws the list row in visible slot `slot` (0 is the first visible row), based on the mode's current state.
    /// Note: Draws everything for the row (including its selection highlight or divider) and stays inside the row
    fn draw_row(&mut self, renderer: &mut Renderer, slot: usize);

    /// Draws any text for the footer. By default there isn't any
    fn draw_footer(&mut self, _renderer: &mut Renderer) {}

    /// Draws the header, all visible rows and the footer over the shared background
    fn draw_all(&mut self, renderer: &mut Renderer) {
        self.draw_header(renderer);

        // Note: Dividers go first, so rows' selection highlights are drawn over the dividers next to them
        renderer.draw_list_dividers(&self.get_content_regions(), self.get_num_visible_rows());

        let mut row_timer = DebugRowRenderTimer::default();
        for slot in 0..self.get_num_visible_rows() {
            row_timer.start_row();
            self.draw_row(renderer, slot);
            row_timer.finish_row();
        }
        row_timer.print();

        self.draw_footer(renderer);
    }
}
