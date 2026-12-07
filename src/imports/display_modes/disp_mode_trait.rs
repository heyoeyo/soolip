use crate::imports;
use imports::display_modes::appsearch::launch::LaunchRequest;
use imports::layout::ContentRegions;
use imports::list_selection::ListSelection;
use imports::redraw::{RedrawFlags, RowKeys, RowParts};
use imports::rendering::{DebugRowRenderTimer, InputBadge, ModeIndicator, Renderer};
use imports::user_input::UserTextInput;

pub use imports::list_selection::SelectionChangeRequest;

/// What should happen after a mode handled an Enter key press
pub enum EnterAction {
    Stay,
    Exit,
    LaunchApp(LaunchRequest),
    UpdateInput { text_str: String },
}

/// Everything that is specific to one mode of the launcher (app list, spell-check, etc): the mode's
/// own data, how it reacts to keys and how its list area is drawn. `AppState` owns the shared parts
/// (window, input text, shared background) and forwards to the active mode.
pub trait Mode {
    /// This mode was just switched to (or started in), before `on_query_changed`. A place for lazy init work. By
    /// default nothing happens. Note: May be called many times, so keep it idempotent
    fn on_mode_selected(&mut self) {}

    /// Happens when the input query text is changed, or this mode was just switched to
    /// Returns which parts of the mode's display would need to be re-drawn (not including the query itself)
    fn on_query_changed(&mut self, query_str: &str) -> RedrawFlags;

    /// Enter was pressed. By default nothing happens
    fn on_enter(&mut self, _query_str: &str) -> EnterAction {
        EnterAction::Stay
    }

    /// Copy the selected row to the clipboard and notify the user, without changing anything else (the launcher stays
    /// open). Does nothing by default
    fn on_copy(&mut self) {}

    /// Alternate enter command. Returns true if a redraw is needed. Does nothing by default
    fn on_alt_enter(&mut self, _query_str: &str) -> bool {
        false
    }

    /// The glyph or icon shown at the left of the input box, to indicate which mode is active
    fn get_mode_indicator(&self) -> ModeIndicator<'_>;

    /// Text shown in the input box while it's empty
    fn get_placeholder(&self) -> &'static str;

    /// A small tag to show at the right of the input box. By default there isn't one
    fn get_input_badge(&self) -> Option<InputBadge> {
        None
    }

    /// Tab was pressed. The query is passed along because this may change what the list shows.
    /// Returns which parts of the display changed (so need a redraw). By default nothing happens
    fn on_tab(&mut self, _query_str: &str) -> RedrawFlags {
        RedrawFlags::NONE
    }

    /// Left (delta is -1) or right (delta is 1) was pressed. Returns None if the mode isn't interested, so the input's
    /// caret moves as normal, or Some(parts_to_redraw) if the mode handled it. The query is passed along because
    /// handling this may change what the list shows. By default the key is left to the caret
    fn on_horizontal_arrow(&mut self, _delta: isize, _query_str: &str) -> Option<RedrawFlags> {
        None
    }

    /// The query box was clicked (the caret has already been moved). Returns which parts of the display changed
    /// (so need a redraw). By default nothing happens
    fn on_query_clicked(&mut self, _query_str: &str) -> RedrawFlags {
        RedrawFlags::NONE
    }

    /// The header was clicked at `pos` (in buffer pixels). Returns which parts of the display changed (so need a
    /// redraw). The query is passed along because this may change what the list shows. By default nothing happens
    fn on_header_clicked(&mut self, _pos: (i32, i32), _query_str: &str) -> RedrawFlags {
        RedrawFlags::NONE
    }

    /// Ctrl+S was pressed (save the selected entry, e.g. as a clipboard favorite). Returns true if anything changed.
    /// Note: When it returns true the launcher clears the query and re-orders the list, so the mode doesn't need to
    fn on_save(&mut self, _query_str: &str) -> bool {
        false
    }

    /// Ctrl+H ('hide') was pressed. Returns true if anything changed (so a redraw is needed).
    ///  The query is passed along because this may change what the list shows. By default nothing happens
    fn on_hide(&mut self, _query_str: &str) -> bool {
        false
    }

    /// The process is about to exit: save anything worth keeping for the next launch (e.g. newly loaded icons or
    /// history). By default nothing is saved
    fn save_caches(&self) {}

    /// Ctrl+R was pressed (remove the mode's saved cache files). Returns true if anything changed on screen (so a
    /// redraw is needed). By default nothing happens
    fn on_clear_caches(&mut self) -> bool {
        false
    }

    /// Adjust selection of current mode. Returns what needs redrawing as a result
    fn change_selection(&mut self, request: SelectionChangeRequest) -> RedrawFlags;

    /// How the mode divides up the content area (where the header and list rows go)
    fn get_content_regions(&self) -> ContentRegions;

    /// A copy of the list's current selection & scroll state (compared against the state at the last draw)
    fn get_list_selection(&self) -> ListSelection;

    /// How many selectable rows the list has in total (not just the visible ones)
    fn get_total_rows(&self) -> usize;

    /// Draws the query box (mode indicator, query text or placeholder, caret and badge)
    fn draw_query_area(&self, renderer: &mut Renderer, user_input: &UserTextInput) {
        renderer.draw_query_area(
            user_input,
            self.get_mode_indicator(),
            self.get_placeholder(),
            self.get_input_badge(),
        );
    }

    /// Re-draws only what changed in the query box's text area (the mode indicator is left alone)
    /// Note: Only valid once `draw_query_area` has been called, with the same mode indicator
    fn update_query_text(&self, renderer: &mut Renderer, user_input: &UserTextInput) {
        renderer.update_query_text(user_input, self.get_placeholder(), self.get_input_badge());
    }

    /// Draws the mode's header (above the list), if it has one. By default there isn't one
    fn draw_header(&mut self, _renderer: &mut Renderer) {}

    /// Re-draws the header after its state changed (once it has been drawn in full), and damages what was drawn
    /// Note: By default this re-draws the whole header. Modes can override it to only touch the parts that changed
    fn update_header(&mut self, renderer: &mut Renderer) {
        self.draw_header(renderer);
        renderer.overlay.add_damage(self.get_content_regions().header_rect);
    }

    /// How many list rows currently have something to draw (never more than fit on screen)
    fn get_num_visible_rows(&self) -> usize;

    /// A number identifying what the row in visible slot `slot` shows (e.g. an index into the mode's entries), or None
    /// if the slot is empty. Two rows with the same key (when the mode returned `RedrawFlags::LIST_ROWS`) must look
    /// identical apart from selection. By default there aren't any, so every row is redrawn
    fn get_row_key(&self, _slot: usize) -> Option<u32> {
        None
    }

    /// The key of the selected row (see `get_row_key`), or None if nothing is selected or it's off screen
    fn get_selected_row_key(&self) -> Option<u32> {
        let selection = self.get_list_selection();
        let slot = selection.get_selected()?.checked_sub(selection.get_scroll())?;
        self.get_row_key(slot)
    }

    /// The key of each visible slot (see `get_row_key`)
    fn collect_row_keys(&self) -> RowKeys {
        let mut row_keys = RowKeys::new();
        for slot in 0..self.get_num_visible_rows() {
            row_keys.push(self.get_row_key(slot));
        }
        row_keys
    }

    /// Draws the given `parts` of the list row in visible slot `slot` (0 is the first visible row), based on the
    /// mode's current state: the static parts (e.g. its icon) look the same whether or not the row is selected, while
    /// the text depends on it. Text must be drawn through the row's slots in `Renderer::row_text_slots` (so the old
    /// text is cleared first) and the changed area damaged with `Renderer::add_damage_opt`
    /// Note: Static parts assume the row background is already drawn (and nothing else is drawn over them)
    fn draw_row_parts(&mut self, renderer: &mut Renderer, slot: usize, parts: RowParts);

    /// Draws the list row in visible slot `slot`: clears it (to transparent, and for the selected row this also
    /// positions the separate highlight layer), then draws its content
    /// Damages the old text and what is drawn (static parts damage their own area), not the whole row. The gaps
    /// around a selected row are left to the caller (see `Renderer::add_list_gaps_damage`)
    /// Note: The highlight also covers the dividers around the row, so de-selecting a row means re-drawing those too
    fn draw_row(&mut self, renderer: &mut Renderer, slot: usize) {
        let selection = self.get_list_selection();
        let is_selected = selection.is_selected(selection.get_scroll() + slot);
        let row_rect = self.get_content_regions().get_list_row_rect(slot);
        renderer.damage_row_ink(slot);
        renderer.draw_list_row_background(row_rect, is_selected);
        renderer.forget_row_ink(slot);
        self.draw_row_parts(renderer, slot, RowParts::ALL);
    }

    /// Updates a row that only changed its selection state: moves the highlight and re-draws just its text (the
    /// rest of the row is left as it is)
    /// Note: The row must already be drawn, for the same entry. De-selecting a row means re-drawing the dividers around
    /// it too, and the gaps around the row need damaging (see `Renderer::add_list_gaps_damage`)
    fn restyle_row(&mut self, renderer: &mut Renderer, slot: usize) {
        let selection = self.get_list_selection();
        let is_selected = selection.is_selected(selection.get_scroll() + slot);
        let row_rect = self.get_content_regions().get_list_row_rect(slot);
        renderer.update_list_row_highlight(row_rect, is_selected);
        self.draw_row_parts(renderer, slot, RowParts::TEXT);
    }

    /// Draws any text for the footer. By default there isn't any
    fn draw_footer(&mut self, _renderer: &mut Renderer) {}

    /// Draws the dividers and all visible rows
    /// Note: Expects the list area to already be cleared (e.g. the shared background, or `clear_list_area`)
    fn draw_list(&mut self, renderer: &mut Renderer) {
        renderer.clear_list_highlight();
        renderer.draw_list_dividers(&self.get_content_regions(), self.get_num_visible_rows());

        let mut row_timer = DebugRowRenderTimer::default();
        for slot in 0..self.get_num_visible_rows() {
            row_timer.start_row();
            self.draw_row(renderer, slot);
            row_timer.finish_row();
        }
        row_timer.print();
    }

    /// Draws the query box, header, all visible rows and the footer over the shared background
    fn draw_all(&mut self, renderer: &mut Renderer, user_input: &UserTextInput) {
        if !imports::config::debug::HIDE_QUERY_AREA {
            self.draw_query_area(renderer, user_input);
        }
        self.draw_header(renderer);
        self.draw_list(renderer);
        if !imports::config::debug::HIDE_FOOTER {
            self.draw_footer(renderer);
        }
    }
}
