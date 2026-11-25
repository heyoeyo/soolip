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

/// The smallest rect containing both `a` and `b`
fn get_union(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    Rect {
        x,
        y,
        w: a.right().max(b.right()) - x,
        h: a.bottom().max(b.bottom()) - y,
    }
}

/// The part of `a` inside `b` (empty if they don't overlap)
fn get_clipped(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.x.max(b.x), a.y.max(b.y));
    Rect {
        x,
        y,
        w: (a.right().min(b.right()) - x).max(0),
        h: (a.bottom().min(b.bottom()) - y).max(0),
    }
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
        renderer.list_text.draw_text_center(
            &mut renderer.display_buffer,
            self.preview_state.get_preview_text(),
            text_rect,
            txt_color,
        );
    }

    /// Everything the current preview text can touch: its glyphs' horizontal reach, at the full height of the box
    /// Note: Follows the placement rule of `draw_text_center`
    fn get_preview_dirty_rect(&self, renderer: &mut Renderer) -> Rect {
        let text_str = self.preview_state.get_preview_text();
        let text_rect = self.layout.preview_rect.inset_xy(sconf::LIST_ROW_PADDING_X, 0);
        let text_w = renderer.list_text.text_width(text_str).round() as i32;
        let placed_rect = Rect {
            x: text_rect.x + ((text_rect.w - text_w) / 2).max(0),
            w: text_w,
            ..text_rect
        };
        let left_x = renderer.list_text.get_glyph_left_x(text_str, 0, placed_rect);
        let right_x = renderer.list_text.get_glyph_right_x(text_str, 0, placed_rect);

        // Note: A pixel of slack either side. Text too wide for the box overflows it, so stay within the header only
        let dirty_rect = Rect {
            x: left_x - 1,
            w: right_x - left_x + 2,
            ..self.layout.preview_rect
        };
        get_clipped(dirty_rect, self.layout.content_region.header_rect)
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
        // Fill in background, then the text
        renderer
            .display_buffer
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
            renderer.add_damage(self.layout.preview_rect);
            return;
        };
        if last.text_str == self.preview_state.get_preview_text() && last.is_invalid == self.preview_state.is_invalid()
        {
            return;
        }

        // Clear everything the old and new text touch, then draw the new text
        let dirty_rect = get_union(last.dirty_rect, self.get_preview_dirty_rect(renderer));
        let clear_rect = get_clipped(dirty_rect, self.layout.preview_rect);
        renderer.display_buffer.fill_rect(clear_rect, calcconf::PREVIEW_BG_BGRA);
        self.draw_preview_text(renderer);
        renderer.add_damage(dirty_rect);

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
    use super::{CalcPreviewState, CalculatorMode, Mode, sconf};
    use crate::imports::layout::Layout;
    use crate::imports::renderer::Renderer;

    fn make_test_renderer(layout: &Layout) -> Renderer {
        let pixels = memmap2::MmapMut::map_anon((layout.size.0 * layout.size.1 * 4) as usize).unwrap();
        let mut renderer = Renderer::new(pixels, Layout::new());
        renderer.display_buffer.fill(sconf::WINDOW_BG_BGRA);
        renderer
    }

    #[test]
    fn header_updates_match_a_full_draw_and_only_damage_the_text() {
        let layout = Layout::new();
        let width = layout.size.0 as usize;
        let mut renderer = make_test_renderer(&layout);
        let mut mode = CalculatorMode::new(&layout);
        mode.draw_header(&mut renderer);

        // Includes repeats (no change), a different length, an error (dimmed) and back to the hint
        let expressions = ["", "1+2", "1+2", "(1+2)*3/7", "5 +", "1+2", "", "foo", "12345678"];
        for expr_str in expressions {
            let old_pixels = renderer.display_buffer.pixels.to_vec();
            renderer.clear_damage();
            let old_text = mode.preview_state.get_preview_text().to_string();
            mode.preview_state = CalcPreviewState::for_expression(expr_str);
            mode.update_header(&mut renderer);

            // The result should look the same as a full draw of the new state
            let mut expected_renderer = make_test_renderer(&layout);
            let mut expected_mode = CalculatorMode::new(&layout);
            expected_mode.preview_state = CalcPreviewState::for_expression(expr_str);
            expected_mode.draw_header(&mut expected_renderer);
            assert!(
                renderer.display_buffer.pixels[..] == expected_renderer.display_buffer.pixels[..],
                "update to '{expr_str}' doesn't match a full draw"
            );

            // Every changed pixel has to be damaged, and no damage reaches outside the preview box's height
            let damage_rects = renderer.get_damage_rects();
            let preview_rect = mode.layout.preview_rect;
            for rect in damage_rects.iter() {
                assert!(rect.y >= preview_rect.y && rect.bottom() <= preview_rect.bottom());
            }
            let new_pixels = &renderer.display_buffer.pixels[..];
            for (pixel_idx, (old_px, new_px)) in old_pixels.chunks_exact(4).zip(new_pixels.chunks_exact(4)).enumerate()
            {
                let (x, y) = ((pixel_idx % width) as i32, (pixel_idx / width) as i32);
                let is_damaged = damage_rects
                    .iter()
                    .any(|rect| x >= rect.x && x < rect.right() && y >= rect.y && y < rect.bottom());
                assert!(
                    old_px == new_px || is_damaged,
                    "pixel ({x}, {y}) changed but isn't damaged"
                );
            }

            // Unchanged text shouldn't damage anything. Short text should leave most of the box alone
            if old_text == mode.preview_state.get_preview_text() {
                assert!(damage_rects.is_empty(), "damage for unchanged text '{expr_str}'");
            } else if expr_str.len() < 4 {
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
