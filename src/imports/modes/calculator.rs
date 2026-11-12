mod history;
mod parser;
mod preview;

use crate::imports;
use crate::imports::system_access::copy_to_clipboard;
use history::CalcHistory;
use imports::config as cfg;
use imports::layout::{Layout, Rect};
use imports::modes::{EnterAction, Mode, SelectionChangeRequest};
use imports::renderer::Renderer;
use parser::evaluate;
use preview::CalcPreviewState;

/// Where the calculator's own parts go within the list area of the shared `Layout`.
/// Built once, so drawing doesn't repeat this arithmetic on every frame.
struct CalcLayout {
    pub preview_band: Rect, // The pinned result preview, at the top of the list (without the gap below it)
    pub equals_x: i32,      // Screen x the history rows' '=' is centered on
}

impl CalcLayout {
    pub fn new(layout: &Layout) -> Self {
        let preview_slot = layout.list_rows(0, cfg::CALC_PREVIEW_ROWS);
        Self {
            preview_band: Rect { h: preview_slot.h - cfg::CALC_PREVIEW_GAP_Y, ..preview_slot },
            equals_x: layout.inset_content_area.x
                + (layout.inset_content_area.w as f32 * cfg::CALC_EQUALS_X_NORM).round() as i32,
        }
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

    /// Whether `query_str` is a complete expression that evaluates to a valid result
    pub fn is_valid_expression(query_str: &str) -> bool {
        evaluate(query_str.trim()).is_ok()
    }
}

impl Mode for CalculatorMode {
    fn on_query_changed(&mut self, query_str: &str) {
        // Typing (or any other change to the query) hands selection back to the input row
        self.history.reset_selection();
        self.preview_state = CalcPreviewState::for_expression(query_str.trim());
    }

    fn change_selection(&mut self, request: SelectionChangeRequest) -> bool {
        match request {
            SelectionChangeRequest::JumpRows(delta) => self.history.move_selection(delta, cfg::CALC_HISTORY_ROWS),
            SelectionChangeRequest::ToStart => self.history.move_selection_to_start(cfg::CALC_HISTORY_ROWS),
            SelectionChangeRequest::ToEnd => self.history.move_selection_to_end(cfg::CALC_HISTORY_ROWS),
        }
    }

    /// A selected history row is recalled; otherwise the live expression is saved.
    /// Either way the result replaces the input. Incomplete expressions do nothing.
    /// The result is copied to the clipboard, except when the live input was just a number (nothing was calculated)
    fn on_enter(&mut self, query_str: &str) -> EnterAction {
        let (result_str, is_from_history) = match self.history.get_selected_result() {
            Some(history_result_str) => (Some(history_result_str.to_string()), true),
            None => (self.history.commit(query_str.trim()), false),
        };
        match result_str {
            Some(text_str) => {
                let is_bare_number = !is_from_history && query_str.trim() == text_str;
                if !is_bare_number {
                    let _ = copy_to_clipboard(&text_str);
                }
                EnterAction::UpdateInput { text_str }
            }
            None => EnterAction::Stay,
        }
    }

    fn draw(&mut self, renderer: &mut Renderer) {
        // Draw calculator result preview
        let band_rect = self.layout.preview_band;
        renderer.display_buffer.fill_rect(
            band_rect.inset(cfg::LIST_HIGHLIGHT_INSET_X, 0),
            cfg::CALC_PREVIEW_BG_COLOR_BGRA,
        );
        let content_rect = band_rect.inset(cfg::LIST_ROW_PADDING_X, 0);
        let txt_color = self.preview_state.is_invalid().then_some(cfg::DIM_TXT_COLOR_BGR);
        renderer.list_text.draw_text_center(
            &mut renderer.display_buffer,
            self.preview_state.get_preview_text(),
            content_rect,
            txt_color,
        );

        // Draw history entries
        for (row, (expr_str, result_str, is_selected)) in
            self.history.get_visible_rows(cfg::CALC_HISTORY_ROWS).enumerate()
        {
            // Draw partial divider lines under each calculation history entry
            let row_rect = renderer.layout.list_row(row + cfg::CALC_PREVIEW_ROWS);
            let line_rect = Rect::new(
                (
                    row_rect.x + cfg::CALC_ROW_LINE_INSET_X,
                    row_rect.y + row_rect.h - cfg::CALC_ROW_LINE_HEIGHT,
                ),
                (row_rect.w - 2 * cfg::CALC_ROW_LINE_INSET_X, cfg::CALC_ROW_LINE_HEIGHT),
            );
            renderer
                .display_buffer
                .fill_rect(line_rect, cfg::CALC_ROW_LINE_COLOR_BGRA);

            // Draw highlight if history entry is selected (drawn to cover divider lines)
            let content_rect = row_rect.inset(cfg::LIST_ROW_PADDING_X, 0);
            if is_selected {
                renderer.draw_selected_region(row_rect.inset(cfg::LIST_HIGHLIGHT_INSET_X, -cfg::CALC_ROW_LINE_HEIGHT));
            }

            let equals_rect = Rect {
                x: self.layout.equals_x - cfg::CALC_EQUALS_W / 2,
                w: cfg::CALC_EQUALS_W,
                ..content_rect
            };
            // A long expression is shortened so it stops before the '='
            let expr_rect = Rect { w: equals_rect.x - content_rect.x, ..content_rect };
            let expr_text = renderer.list_text.truncate_to_width_from_right(expr_str, expr_rect.w);
            renderer
                .list_text
                .draw_text(&mut renderer.display_buffer, &expr_text, expr_rect, None);
            renderer.list_text.draw_text_center(
                &mut renderer.display_buffer,
                "=",
                equals_rect,
                Some(cfg::DIM_TXT_COLOR_BGR),
            );
            renderer
                .list_text
                .draw_text_right(&mut renderer.display_buffer, result_str, content_rect, None);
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
