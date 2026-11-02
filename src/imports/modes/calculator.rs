use crate::imports;
use imports::calculator::{CalcDisplay, CalcHistory, CalcLayout};
use imports::config as cfg;
use imports::layout::{Layout, Rect};
use imports::modes::{ActiveMode, EnterAction, Mode, Nav, QueryResult};
use imports::renderer::Renderer;

/// Storage for calculator mode display
pub struct CalculatorMode {
    history: CalcHistory, // Kept for the whole run, since it outlives any one expression
    display: CalcDisplay, // What the preview row shows for the current expression
    calc_layout: CalcLayout,
}

impl CalculatorMode {
    pub fn new(layout: &Layout) -> Self {
        Self {
            history: CalcHistory::new(),
            display: CalcDisplay::for_expression(""),
            calc_layout: CalcLayout::new(layout),
        }
    }
}

impl Mode for CalculatorMode {
    fn on_query_changed(&mut self, query_str: &str) -> QueryResult {
        // Typing (or any other change to the query) hands selection back to the input row
        self.history.reset_selection();
        self.display = CalcDisplay::for_expression(query_str.trim());
        QueryResult::Handled
    }

    fn navigate(&mut self, nav: Nav) -> bool {
        match nav {
            Nav::Rows(delta) => self.history.move_selection(delta, cfg::CALC_HISTORY_ROWS),
            Nav::ToStart => self.history.move_selection_to_start(cfg::CALC_HISTORY_ROWS),
            Nav::ToEnd => self.history.move_selection_to_end(cfg::CALC_HISTORY_ROWS),
        }
    }

    /// A selected history row is recalled; otherwise the live expression is saved.
    /// Either way the result replaces the input. Incomplete expressions do nothing.
    /// Note: this also enters calc mode (which matters for the app list's calculator fallback)
    fn on_enter(&mut self, query_str: &str) -> EnterAction {
        let result_str = match self.history.get_selected_result() {
            Some(history_result_str) => Some(history_result_str.to_string()),
            None => self.history.commit(query_str.trim()),
        };
        match result_str {
            Some(text_str) => EnterAction::SetInput { text_str, active_mode: ActiveMode::Calculator },
            None => EnterAction::Stay,
        }
    }

    fn draw(&mut self, renderer: &mut Renderer) {
        // Draw calculator result preview
        let band_rect = self.calc_layout.preview_band;
        renderer.display_buffer.fill_rect(
            band_rect.inset(cfg::LIST_HIGHLIGHT_INSET_X, 0),
            cfg::CALC_PREVIEW_BG_COLOR_BGRA,
        );
        let content_rect = band_rect.inset(cfg::LIST_ROW_PADDING_X, 0);
        let txt_color = self.display.is_invalid().then_some(cfg::DIM_TXT_COLOR_BGR);
        renderer.list_text.draw_text_center(
            &mut renderer.display_buffer,
            self.display.get_preview_text(),
            content_rect,
            txt_color,
        );

        // Calculator history: past results below the preview. Each row has its expression on
        // the left, its result on the right and a '=' a little right of center, with a line
        // along the top (drawn after the highlight so it shows on the selected row too).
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

            // Draw highlight if history entry is selected. It reaches up by one line's height
            // so it also covers the line along the bottom of the row above.
            let content_rect = row_rect.inset(cfg::LIST_ROW_PADDING_X, 0);
            if is_selected {
                let highlight_rect = row_rect.inset(cfg::LIST_HIGHLIGHT_INSET_X, cfg::LIST_HIGHLIGHT_INSET_Y);
                renderer.display_buffer.fill_rect(
                    Rect {
                        y: highlight_rect.y - cfg::CALC_ROW_LINE_HEIGHT,
                        h: highlight_rect.h + cfg::CALC_ROW_LINE_HEIGHT,
                        ..highlight_rect
                    },
                    cfg::LIST_SELECTED_BG_COLOR_BGRA,
                );
            }

            let equals_rect = Rect {
                x: self.calc_layout.equals_x - cfg::CALC_EQUALS_W / 2,
                w: cfg::CALC_EQUALS_W,
                ..content_rect
            };
            // A long expression is shortened so it stops before the '='
            let expr_rect = Rect { w: equals_rect.x - content_rect.x, ..content_rect };
            let expr_text = renderer.list_text.truncate_to_width(expr_str, expr_rect.w);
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
