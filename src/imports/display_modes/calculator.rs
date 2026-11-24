mod history;
mod parser;
mod preview;

use crate::imports;
use history::CalcHistory;
use imports::config::{calculator as calcconf, shared as sconf};
use imports::display_modes::{ActiveMode, EnterAction, Mode, SelectionChangeRequest};
use imports::layout::{ContentRegions, Layout, Rect};
use imports::list_selection::ListSelection;
use imports::redraw::RedrawFlags;
use imports::renderer::{ModeIndicator, Renderer};
use imports::system_access::copy_to_clipboard;
use imports::text_rendering::{Overflow, pick_text_color};
use parser::evaluate;
use preview::CalcPreviewState;

/// Where the calculator's own parts go within the content area of the shared `Layout`.
/// Built once, so drawing doesn't repeat this arithmetic on every frame.
struct CalcLayout {
    pub content_region: ContentRegions,
    pub preview_rect: Rect, // The pinned result preview, inset within the header
}

impl CalcLayout {
    pub fn new(layout: &Layout) -> Self {
        let content_region = layout.get_content_regions(calcconf::HEADER_HEIGHT_NROWS);
        let (in_x, in_y) = (sconf::LIST_INSET_X, sconf::LIST_INSET_Y);
        let preview_rect = content_region.header_rect.inset_tblr(in_y, 0, in_x, in_x);
        Self { content_region, preview_rect }
    }
}

/// Storage for calculator mode display
pub struct CalculatorMode {
    history: CalcHistory,
    preview_state: CalcPreviewState,
    layout: CalcLayout,
}

impl CalculatorMode {
    pub fn new(layout: &Layout) -> Self {
        Self {
            history: CalcHistory::new(),
            preview_state: CalcPreviewState::for_expression(""),
            layout: CalcLayout::new(layout),
        }
    }

    /// Saves the history for the next launch (only if it changed)
    pub fn save_caches(&self) {
        self.history.save_if_changed();
    }

    /// Whether `query_str` is a complete expression that evaluates to a valid result
    pub fn is_valid_expression(query_str: &str) -> bool {
        evaluate(query_str.trim()).is_ok()
    }
}

/// Draws one history entry (background/divider, expression, equals sign and result) inside `row_rect`
fn draw_history_row(renderer: &mut Renderer, row_rect: Rect, expr_str: &str, result_str: &str, is_selected: bool) {
    // Draw the row's divider line and selection highlight
    renderer.draw_list_row_background(row_rect, is_selected);
    let content_rect = row_rect.inset_xy(sconf::LIST_ROW_PADDING_X, 0);

    // Split the row into expression (left half), equals sign (center) and result (right half)
    // Note: any odd leftover pixel goes to the center spacer
    let side_w = (content_rect.w - calcconf::EQUALS_SPACER) / 2;
    let expr_rect = Rect { w: side_w, ..content_rect };
    let equals_rect = Rect {
        x: content_rect.x + side_w,
        w: content_rect.w - 2 * side_w,
        ..content_rect
    };
    let result_rect = Rect { x: content_rect.right() - side_w, w: side_w, ..content_rect };

    // Draw equals sign to indicate separation between expression & results
    renderer
        .list_text_small
        .draw_text_center(&mut renderer.display_buffer, "=", equals_rect, sconf::DIM_TXT_BGR);

    // Draw expression on the left (truncate if too long)
    let txt_color = pick_text_color(sconf::SELECTED_TXT_BGR, sconf::UNSELECTED_TXT_BGR, is_selected);
    renderer.list_text_small.draw_text(
        &mut renderer.display_buffer,
        expr_str,
        expr_rect,
        txt_color,
        Overflow::EllipsisRight,
    );

    // Draw calculation result on the right
    renderer.list_text_small.draw_text_right(
        &mut renderer.display_buffer,
        result_str,
        result_rect,
        txt_color,
        Overflow::EllipsisRight,
    );
}

impl Mode for CalculatorMode {
    fn on_mode_selected(&mut self) {
        self.history.load_if_needed();
    }

    fn on_query_changed(&mut self, query_str: &str) -> RedrawFlags {
        // Typing (or any other change to the query) hands selection back to the input row
        let was_selected = self.history.reset_selection();
        self.preview_state = CalcPreviewState::for_expression(query_str.trim());

        // Note: The history list itself doesn't depend on the query, so it only needs a redraw if the selection moved
        RedrawFlags::HEADER | RedrawFlags::SELECTION.when(was_selected)
    }

    fn change_selection(&mut self, request: SelectionChangeRequest) -> RedrawFlags {
        let num_rows = self.layout.content_region.num_list_rows;
        let is_moved = match request {
            SelectionChangeRequest::JumpRows(delta) => self.history.move_selection(delta, num_rows),
            SelectionChangeRequest::ToStart => self.history.move_selection_to_start(num_rows),
            SelectionChangeRequest::ToEnd => self.history.move_selection_to_end(num_rows),
        };
        RedrawFlags::SELECTION.when(is_moved)
    }

    /// A selected history row is recalled; otherwise the live expression is saved.
    /// Either way the result replaces the input. Incomplete expressions do nothing.
    /// The result is copied to the clipboard, except when the live input was just a number (nothing was calculated)
    fn on_enter(&mut self, query_str: &str) -> EnterAction {
        // First check if we're reading a history entry into the query. Otherwise, write the query into history
        let (result_str, need_copy_to_clipboard) = match self.history.get_selected_result() {
            Some(history_result_str) => (history_result_str.to_string(), true),
            None => match self.history.commit(query_str.trim()) {
                Some(outcome) => (outcome.result_str, !outcome.is_result_computed),
                None => return EnterAction::Stay,
            },
        };
        if need_copy_to_clipboard {
            if let Err(err) = copy_to_clipboard(&result_str) {
                eprintln!("Failed to copy calculator result: {err}");
            }
        }
        EnterAction::UpdateInput { text_str: result_str }
    }

    /// Removes the selected history entry (the change is saved on exit)
    fn on_hide(&mut self, _query_str: &str) -> bool {
        self.history.remove_selected(self.layout.content_region.num_list_rows)
    }

    // Draws the calculation preview
    fn draw_header(&mut self, renderer: &mut Renderer) {
        // Fill in background
        renderer
            .display_buffer
            .fill_rect(self.layout.preview_rect, calcconf::PREVIEW_BG_BGRA);

        // Draw text
        let text_rect = self.layout.preview_rect.inset_xy(sconf::LIST_ROW_PADDING_X, 0);
        let txt_color = pick_text_color(
            sconf::DIM_TXT_BGR,
            sconf::QUERY_TXT_BGR,
            self.preview_state.is_invalid(),
        );
        renderer.list_text.draw_text_center(
            &mut renderer.display_buffer,
            self.preview_state.get_preview_text(),
            text_rect,
            txt_color,
        );
    }

    fn get_mode_indicator(&self) -> ModeIndicator<'_> {
        ModeIndicator::Glyph(ActiveMode::Calculator.get_trigger())
    }

    fn get_placeholder(&self) -> &'static str {
        calcconf::PLACEHOLDER_TEXT
    }

    fn get_content_regions(&self) -> ContentRegions {
        self.layout.content_region
    }

    fn get_list_selection(&self) -> ListSelection {
        self.history.get_list_selection()
    }

    fn get_num_visible_rows(&self) -> usize {
        self.history
            .get_num_visible_rows(self.layout.content_region.num_list_rows)
    }

    fn draw_row(&mut self, renderer: &mut Renderer, slot: usize) {
        let mut visible_rows = self.history.get_visible_rows(self.layout.content_region.num_list_rows);
        if let Some((expr_str, result_str, is_selected)) = visible_rows.nth(slot) {
            let row_rect = self.layout.content_region.get_list_row_rect(slot);
            draw_history_row(renderer, row_rect, expr_str, result_str, is_selected);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::CalculatorMode;

    #[test]
    fn valid_expressions_are_detected() {
        assert!(CalculatorMode::is_valid_expression("5 + 5"));
        assert!(CalculatorMode::is_valid_expression("  2*(3+4) "));
        assert!(!CalculatorMode::is_valid_expression(""));
        assert!(!CalculatorMode::is_valid_expression("5 +"));
        assert!(!CalculatorMode::is_valid_expression("firefox"));
        assert!(!CalculatorMode::is_valid_expression("1/0"));
    }
}
