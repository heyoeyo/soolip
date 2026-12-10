mod history;
mod parser;
mod pretty_formatting;
mod preview;

use crate::imports;
use history::CalcHistory;
use imports::config::{calculator as calcconf, shared as sconf};
use imports::display_modes::{ActiveMode, EnterAction, Mode, SelectionChangeRequest};
use imports::layout::{ContentRegions, Layout, Rect};
use imports::list_selection::ListSelection;
use imports::redraw::{RedrawFlags, RowParts};
use imports::rendering::{ModeIndicator, Renderer};
use imports::system_access::{copy_to_clipboard, show_notification};
use imports::text_rendering::{Overflow, pick_text_color};
use parser::evaluate;
use preview::CalcPreviewState;

const EXPR_INK_PART: usize = 0; // The expression's index in a row's text slots (see `Renderer::row_text_slots`)
const RESULT_INK_PART: usize = 1; // The result's index in a row's text slots
const EQUALS_PART: usize = 2; // The equals sign's index in a row's text slots (tracked so it's cleared & copied)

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

/// What the header's preview box last showed on screen
struct LastDrawnPreview {
    text_str: String,
    is_invalid: bool,
    dirty_rect: Rect, // Everything the text touched (so it can be cleared and damaged on the next change)
}

/// Storage for calculator mode display
pub struct CalculatorMode {
    history: CalcHistory,
    preview_state: CalcPreviewState,
    last_drawn_preview: Option<LastDrawnPreview>,
    layout: CalcLayout,
}

impl CalculatorMode {
    pub fn new(layout: &Layout) -> Self {
        Self {
            history: CalcHistory::new(),
            preview_state: CalcPreviewState::for_expression(""),
            last_drawn_preview: None,
            layout: CalcLayout::new(layout),
        }
    }

    /// Draws the preview text, centered in the preview box (over whatever background is already there)
    fn draw_preview_text(&self, renderer: &mut Renderer) {
        let text_rect = self.layout.preview_rect.inset_xy(sconf::LIST_ROW_PADDING_X, 0);
        let txt_color = pick_text_color(
            sconf::DIM_TXT_BGR,
            sconf::QUERY_TXT_BGR,
            self.preview_state.is_invalid(),
        );
        renderer.text.medium.draw_text_center(
            &mut renderer.overlay.buffer,
            self.preview_state.get_preview_text(),
            text_rect,
            txt_color,
            Overflow::EllipsisLeft,
        );
    }

    /// Everything the current preview text can touch: its glyphs' horizontal reach, at the full height of the box
    /// Note: Follows the placement rule of `draw_text_center`
    fn get_preview_dirty_rect(&self, renderer: &mut Renderer) -> Rect {
        let text_str = self.preview_state.get_preview_text();
        let text_rect = self.layout.preview_rect.inset_xy(sconf::LIST_ROW_PADDING_X, 0);
        let text_w = renderer.text.medium.text_width(text_str).round() as i32;
        let placed_rect = Rect {
            x: text_rect.x + ((text_rect.w - text_w) / 2).max(0),
            w: text_w,
            ..text_rect
        };
        let text_bounds = renderer.text.medium.get_bounding_rect(text_str, placed_rect);

        // Note: A pixel of slack either side. Text too wide for the box overflows it, so stay within the header only
        text_bounds.get_clipped(self.layout.content_region.header_rect)
    }

    /// Whether `query_str` is a complete expression that evaluates to a valid result
    pub fn is_valid_expression(query_str: &str) -> bool {
        evaluate(query_str.trim()).is_ok()
    }
}

/// Draws the given `parts` of one history entry's content (expression, equals sign and result) inside `row_rect`.
/// The equals sign is the static part, and the expression & result (drawn through the row's slots) are the text
fn draw_history_row(
    renderer: &mut Renderer,
    row_slot: usize,
    row_rect: Rect,
    expr_str: &str,
    result_str: &str,
    is_selected: bool,
    parts: RowParts,
) {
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
    if parts.contains(RowParts::STATIC) {
        let changed_rect =
            renderer.list.row_ink_slots[row_slot][EQUALS_PART].redraw(&mut renderer.overlay.buffer, |buffer| {
                renderer
                    .text
                    .small
                    .draw_text_center(buffer, "=", equals_rect, sconf::DIM_TXT_BGR, Overflow::Clip)
            });
        renderer.overlay.add_damage_opt(changed_rect);
    }
    if !parts.contains(RowParts::TEXT) {
        return;
    }

    // Draw expression on the left (truncate if too long)
    let txt_color = pick_text_color(sconf::SELECTED_TXT_BGR, sconf::UNSELECTED_TXT_BGR, is_selected);
    let expr_changed_rect =
        renderer.list.row_ink_slots[row_slot][EXPR_INK_PART].redraw(&mut renderer.overlay.buffer, |buffer| {
            renderer
                .text
                .small
                .draw_text(buffer, expr_str, expr_rect, txt_color, Overflow::EllipsisRight)
        });
    renderer.overlay.add_damage_opt(expr_changed_rect);

    // Draw calculation result on the right
    let result_changed_rect =
        renderer.list.row_ink_slots[row_slot][RESULT_INK_PART].redraw(&mut renderer.overlay.buffer, |buffer| {
            renderer
                .text
                .small
                .draw_text_right(buffer, result_str, result_rect, txt_color, Overflow::EllipsisRight)
        });
    renderer.overlay.add_damage_opt(result_changed_rect);
}

impl Mode for CalculatorMode {
    /// Saves the history (only if it changed)
    fn save_caches(&self) {
        self.history.save_if_changed();
    }

    fn on_mode_selected(&mut self) {
        self.history.load_if_needed();
    }

    fn on_query_changed(&mut self, query_str: &str) -> RedrawFlags {
        // Typing (or any other change to the query) hands selection back to the input row
        let was_selected = self.history.reset_selection();
        self.preview_state = CalcPreviewState::for_expression(query_str.trim());

        // Note: The history list itself doesn't depend on the query, so it only needs a redraw if the selection moved
        RedrawFlags::HEADER | RedrawFlags::PARTIAL_LIST_ROWS.when(was_selected)
    }

    fn change_selection(&mut self, request: SelectionChangeRequest) -> RedrawFlags {
        let num_rows = self.layout.content_region.num_list_rows;
        let is_moved = self.history.apply_selection_request(request, num_rows);
        RedrawFlags::PARTIAL_LIST_ROWS.when(is_moved)
    }

    /// Copies the selected history row's result to the clipboard (and notifies). Does nothing without a selected row
    fn on_copy(&mut self) {
        let Some(result_str) = self.history.get_selected_result() else {
            return;
        };
        match copy_to_clipboard(result_str) {
            Ok(()) => show_notification("Copied to clipboard", result_str, 3000),
            Err(err) => eprintln!("Failed to copy calculator result: {err}"),
        }
    }

    /// A selected history row is moved to the top and its result fills the input. Otherwise the live expression is
    /// saved and its result fills the input. Incomplete expressions do nothing.
    /// Nothing is copied, except when the live expression's result is already the newest history entry (e.g. Enter
    /// pressed twice). Then it's copied to the clipboard and the launcher closes
    fn on_enter(&mut self, query_str: &str) -> EnterAction {
        if let Some(result_str) = self.history.move_selected_to_top() {
            return EnterAction::UpdateInput { text_str: result_str };
        }
        let Some(outcome) = self.history.commit(query_str.trim()) else {
            return EnterAction::Stay;
        };
        if outcome.is_new_result {
            return EnterAction::UpdateInput { text_str: outcome.result_str };
        }
        match copy_to_clipboard(&outcome.result_str) {
            Ok(()) => show_notification("Copied to clipboard", &outcome.result_str, 3000),
            Err(err) => eprintln!("Failed to copy calculator result: {err}"),
        }
        EnterAction::Exit
    }

    /// Removes the selected history entry (the change is saved on exit)
    fn on_hide(&mut self, _query_str: &str) -> bool {
        self.history.remove_selected(self.layout.content_region.num_list_rows)
    }

    // Draws the calculation preview
    fn draw_header(&mut self, renderer: &mut Renderer) {
        // Fill in background, then the text
        renderer
            .overlay
            .buffer
            .fill_rect(self.layout.preview_rect, calcconf::PREVIEW_BG_BGRA);
        self.draw_preview_text(renderer);

        // Remember what's on screen, for `update_header`
        self.last_drawn_preview = Some(LastDrawnPreview {
            text_str: self.preview_state.get_preview_text().to_string(),
            is_invalid: self.preview_state.is_invalid(),
            dirty_rect: self.get_preview_dirty_rect(renderer),
        });
    }

    // Only re-draws (and damages) the area around the preview text, and nothing at all if it looks the same
    fn update_header(&mut self, renderer: &mut Renderer) {
        let Some(last) = &self.last_drawn_preview else {
            // Nothing is known to be on screen yet, so do it in full
            self.draw_header(renderer);
            renderer.overlay.add_damage(self.layout.preview_rect);
            return;
        };
        if last.text_str == self.preview_state.get_preview_text() && last.is_invalid == self.preview_state.is_invalid()
        {
            return;
        }

        // Clear everything the old and new text touch, then draw the new text
        let dirty_rect = last.dirty_rect.get_union(self.get_preview_dirty_rect(renderer));
        let clear_rect = dirty_rect.get_clipped(self.layout.preview_rect);
        renderer.overlay.buffer.fill_rect(clear_rect, calcconf::PREVIEW_BG_BGRA);
        self.draw_preview_text(renderer);
        renderer.overlay.add_damage(dirty_rect);

        self.last_drawn_preview = Some(LastDrawnPreview {
            text_str: self.preview_state.get_preview_text().to_string(),
            is_invalid: self.preview_state.is_invalid(),
            dirty_rect: self.get_preview_dirty_rect(renderer),
        });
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

    fn get_total_rows(&self) -> usize {
        self.history.get_num_rows()
    }

    fn get_num_visible_rows(&self) -> usize {
        self.history
            .get_num_visible_rows(self.layout.content_region.num_list_rows)
    }

    fn get_row_key(&self, slot: usize) -> Option<u32> {
        // Note: The key is the entry's position in the history, which only stays meaningful while the history is the
        // same (a new entry is saved with a full redraw)
        let scroll = self.history.get_list_selection().get_scroll();
        (slot < self.get_num_visible_rows()).then(|| (scroll + slot) as u32)
    }

    fn draw_row_parts(&mut self, renderer: &mut Renderer, slot: usize, parts: RowParts) {
        let mut visible_rows = self.history.get_visible_rows(self.layout.content_region.num_list_rows);
        if let Some((expr_str, result_str, is_selected)) = visible_rows.nth(slot) {
            let row_rect = self.layout.content_region.get_list_row_rect(slot);
            draw_history_row(renderer, slot, row_rect, expr_str, result_str, is_selected, parts);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CalcPreviewState, CalculatorMode, Mode};
    use crate::imports::layout::Layout;
    use crate::imports::rendering::Renderer;

    fn make_test_renderer() -> Renderer {
        Renderer::new_in_memory(Layout::new())
    }

    #[test]
    fn header_updates_match_a_full_draw_and_only_damage_the_text() {
        let layout = Layout::new();
        let mut renderer = make_test_renderer();
        let mut mode = CalculatorMode::new(&layout);
        mode.draw_header(&mut renderer);

        // Includes repeats (no change), a different length, an error (dimmed) and back to the hint
        let expressions = [
            "",
            "1+2",
            "1+2",
            "(1+2)*3/7",
            "5 +",
            "1+2",
            "",
            "foo",
            "12345678",
            "jgy|",
            "(1+2)",
        ];
        for expr_str in expressions {
            let old_pixels = renderer.overlay.buffer.pixels.to_vec();
            renderer.clear_damage();
            let old_text = mode.preview_state.get_preview_text().to_string();
            mode.preview_state = CalcPreviewState::for_expression(expr_str);
            mode.update_header(&mut renderer);

            // The result should look the same as a full draw of the new state
            let mut expected_renderer = make_test_renderer();
            let mut expected_mode = CalculatorMode::new(&layout);
            expected_mode.preview_state = CalcPreviewState::for_expression(expr_str);
            expected_mode.draw_header(&mut expected_renderer);
            assert!(
                renderer.overlay.buffer.pixels[..] == expected_renderer.overlay.buffer.pixels[..],
                "update to '{expr_str}' doesn't match a full draw"
            );

            // Every changed pixel has to be damaged, and no damage reaches outside the preview box's height
            let damage_rects = renderer.overlay.get_damage_rects();
            let preview_rect = mode.layout.preview_rect;
            for rect in damage_rects.iter() {
                assert!(rect.y >= preview_rect.y && rect.bottom() <= preview_rect.bottom());
            }
            assert_eq!(
                renderer.overlay.find_undamaged_change(&old_pixels),
                None,
                "a pixel changed but isn't damaged"
            );

            // Unchanged text shouldn't damage anything. Short text should leave most of the box alone
            if old_text == mode.preview_state.get_preview_text() {
                assert!(damage_rects.is_empty(), "damage for unchanged text '{expr_str}'");
            } else if old_text.len().max(mode.preview_state.get_preview_text().len()) < 10 {
                // (Damage spans both the old and the new text, so both have to be short)
                assert!(damage_rects.iter().all(|rect| rect.w < preview_rect.w / 2));
            }
        }
    }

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
