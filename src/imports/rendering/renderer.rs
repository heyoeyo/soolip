use std::time::Instant;

use crate::imports;
use imports::config::shared as sconf;
use imports::icons::loader::IconLoader;
use imports::layout::{ContentRegions, Layout, Rect};
use imports::pixel_buffer::PixelBuffer;
use imports::rendering::background::Background;
use imports::rendering::footer::Footer;
use imports::rendering::list_area::ListArea;
use imports::rendering::overlay::OverlayLayer;
use imports::rendering::query_box::{InputBadge, ModeIndicator, QueryBox};
use imports::rendering::text_drawing::TextDrawing;
use imports::text_rendering::Overflow;
use imports::user_input::UserTextInput;

/// Owns everything needed to draw a frame (the pixels, the fonts and the layout) and draws the parts
/// that are shared by every mode. The fields are public so a mode can draw its own list area with
/// them, e.g. `renderer.text.list.draw_text(&mut renderer.overlay.buffer, ...)`.
/// The window is drawn as three layers. `background` is the whole window and holds what never changes (window and band
/// fills, dividers, the border). The selection highlight is a separate layer above it that's filled once and then only
/// moved (see `get_highlight_xy`). `overlay` is drawn over both, covering just the inside of the border (see
/// `OverlayLayer`)
pub struct Renderer {
    background: Background,
    pub overlay: OverlayLayer,
    pub text: TextDrawing,
    pub layout: Layout,
    pub icon_loader: IconLoader, // Shared by the modes, which each keep their own loaded icons
    query_box: QueryBox,
    footer: Footer,
    pub list: ListArea,
}

impl Renderer {
    /// `bg_buffer` (given to the `Background`) covers the whole window, `overlay_buffer` just the part inside the
    /// border (see `Layout::overlay`) and `highlight_buffer` is one selected row (see `Layout::highlight_size`), which
    /// is filled in here. So is `caret_buffer` (see `Layout::caret_size`)
    pub fn new(
        bg_buffer: PixelBuffer,
        overlay_buffer: PixelBuffer,
        mut highlight_buffer: PixelBuffer,
        mut caret_buffer: PixelBuffer,
        layout: Layout,
    ) -> Self {
        highlight_buffer.fill_rect(highlight_buffer.get_rect(), sconf::LIST_SELECTED_BG_BGRA);
        caret_buffer.fill_rect(caret_buffer.get_rect(), sconf::CARET_BGRA);

        let background = Background::new(bg_buffer, layout.size);

        Self {
            background,
            overlay: OverlayLayer::new(overlay_buffer),
            text: TextDrawing::new(),
            layout,
            icon_loader: IconLoader::new(sconf::ICON_SIZE),
            query_box: QueryBox::new(),
            footer: Footer::new(),
            list: ListArea::new(),
        }
    }

    /// A renderer that draws into in-memory buffers, laid out like the window's two layers
    #[cfg(test)]
    pub fn new_in_memory(layout: Layout) -> Self {
        let overlay = layout.overlay;
        let bg_buffer = PixelBuffer::new_anon(layout.size);
        let overlay_buffer = PixelBuffer::new_anon((overlay.w, overlay.h)).with_origin((overlay.x, overlay.y));
        let highlight_buffer = PixelBuffer::new_anon(layout.highlight_size);
        let caret_buffer = PixelBuffer::new_anon(layout.caret_size);
        Self::new(bg_buffer, overlay_buffer, highlight_buffer, caret_buffer, layout)
    }

    /// The parts of the background layer changed since the last `clear_damage`
    pub fn get_bg_damage_rects(&self) -> &[Rect] {
        self.background.get_damage_rects()
    }

    /// Forgets the recorded damage of both layers (call once it's been handed to the compositor)
    pub fn clear_damage(&mut self) {
        self.overlay.clear_damage();
        self.background.clear_damage();
    }

    /// Clears the overlay layer for a full redraw. The background underneath is drawn too the first time (and
    /// is otherwise left alone, apart from the border's focus color if that changed)
    /// Note: The input box is left for `draw_query_area`, since it depends on the mode & user input
    pub fn draw_shared_background(&mut self, is_focused: bool) {
        // Note: The very first draw skips the clear, since the buffer starts out transparent
        if self.background.is_drawn() {
            self.overlay.buffer.clear_rect(self.overlay.buffer.get_rect());
        }
        self.overlay.add_full_damage();
        self.query_box.forget();
        self.footer.forget();
        self.forget_all_row_ink();

        self.background.update(&self.layout, is_focused);
    }

    /// Draws the input box (background, mode indicator, query text or placeholder, caret and badge)
    /// Note: Only touches pixels inside the input box, so it can be re-drawn alone (e.g. when the caret moves)
    pub fn draw_query_area(
        &mut self,
        user_input: &UserTextInput,
        mode_indicator: ModeIndicator<'_>,
        placeholder_str: &str,
        input_badge: Option<InputBadge>,
    ) {
        self.query_box.draw(
            &mut self.overlay,
            &mut self.text,
            &self.layout,
            user_input,
            mode_indicator,
            placeholder_str,
            input_badge,
        );
    }

    /// The byte index in the query `text` where the caret goes for a click at screen x-coord `click_x`
    pub fn get_query_caret_idx_at(&mut self, text: &str, click_x: i32) -> usize {
        self.query_box
            .get_caret_idx_at(&mut self.text, &self.layout, text, click_x)
    }

    /// Re-draws the query text (or placeholder) and caret if they changed since the last `draw_query_area` or
    /// `update_query_text`, and the badge if that changed. The mode indicator is left as it is.
    /// Note: Needs the mode indicator to be unchanged since the last `draw_query_area`
    pub fn update_query_text(
        &mut self,
        user_input: &UserTextInput,
        placeholder_str: &str,
        input_badge: Option<InputBadge>,
    ) {
        self.query_box.update_text(
            &mut self.overlay,
            &mut self.text,
            &self.layout,
            user_input,
            placeholder_str,
            input_badge,
        );
    }

    /// Re-draws the border's focus outline in the background layer (see `Background::draw_focus_border`)
    pub fn draw_focus_border(&mut self, is_focused: bool) {
        self.background.draw_focus_border(&self.layout, is_focused);
    }

    /// Where the text caret's top-left should be in the window, or None if it's not shown
    pub fn get_caret_xy(&self) -> Option<(i32, i32)> {
        self.query_box.get_caret_xy()
    }

    /// Where the selection highlight's top-left should be in the window, or None if there's no selected row
    pub fn get_highlight_xy(&self) -> Option<(i32, i32)> {
        self.list.get_highlight_xy()
    }

    /// Hides the selection highlight until a selected row is drawn (see `ListArea::clear_highlight`)
    pub fn clear_list_highlight(&mut self) {
        self.list.clear_highlight();
    }

    /// Prepares the background of a single list entry (see `ListArea::draw_row_background`)
    pub fn draw_list_row_background(&mut self, row_rect: Rect, is_selected: bool) {
        self.list.draw_row_background(&mut self.overlay, row_rect, is_selected);
    }

    /// Updates the selection highlight for a row without touching its pixels (see `ListArea::update_row_highlight`)
    pub fn update_list_row_highlight(&mut self, row_rect: Rect, is_selected: bool) {
        self.list.update_row_highlight(&mut self.overlay, row_rect, is_selected);
    }

    /// Draws the dividers between the first `num_rows` rows (see `ListArea::draw_dividers`)
    pub fn draw_list_dividers(&mut self, regions: &ContentRegions, num_rows: usize) {
        self.list
            .draw_dividers(&mut self.overlay, &self.layout, regions, num_rows);
    }

    /// Re-draws the gap above row `gap_idx` from scratch (see `ListArea::redraw_gap`)
    pub fn redraw_list_gap(&mut self, regions: &ContentRegions, gap_idx: usize, num_rows: usize) {
        self.list
            .redraw_gap(&mut self.overlay, &self.layout, regions, gap_idx, num_rows);
    }

    /// Clears everything under the header back to the window background (see `ListArea::clear`)
    pub fn clear_list_area(&mut self, regions: &ContentRegions) {
        self.list.clear(&mut self.overlay, &self.layout, regions);
    }

    /// Marks the ink remembered for the row in visible slot `slot` as changed (see `ListArea::damage_row_ink`)
    pub fn damage_row_ink(&mut self, slot: usize) {
        self.list.damage_row_ink(&mut self.overlay, slot);
    }

    /// Forgets the ink remembered for the row in visible slot `slot` (see `ListArea::forget_row_ink`)
    pub fn forget_row_ink(&mut self, slot: usize) {
        self.list.forget_row_ink(slot);
    }

    /// Forgets the ink remembered for every row (see `ListArea::forget_all_row_ink`)
    pub fn forget_all_row_ink(&mut self) {
        self.list.forget_all_row_ink();
    }

    /// Makes the row in slot `to_slot` look like the one in `from_slot` (see `ListArea::copy_row_content`)
    pub fn copy_row_content(&mut self, regions: &ContentRegions, from_slot: usize, to_slot: usize) {
        self.list
            .copy_row_content(&mut self.overlay, regions, from_slot, to_slot);
    }

    /// Marks the gaps above & below a row as changed (see `ListArea::add_gaps_damage`)
    pub fn add_list_gaps_damage(&mut self, regions: &ContentRegions, slot: usize) {
        self.list.add_gaps_damage(&mut self.overlay, regions, slot);
    }

    /// Marks a row and the gaps around it as changed (see `ListArea::add_row_damage`)
    pub fn add_list_row_damage(&mut self, regions: &ContentRegions, slot: usize) {
        self.list.add_row_damage(&mut self.overlay, regions, slot);
    }

    /// Clears the footer's text (just the pixels it drew) back to the plain background, ready for new footer text
    /// Note: Does nothing if no footer text is drawn. The diagnostic area isn't covered by this (see
    /// `draw_footer_stat`)
    pub fn clear_footer(&mut self) {
        self.footer.clear(&mut self.overlay);
    }

    /// Helper used to draw text into the footer (replacing any footer text drawn before)
    pub fn draw_footer_text(&mut self, text: &str, color_bgr: [u8; 3], overflow: Overflow) {
        self.footer.draw_text(
            &mut self.overlay,
            &mut self.text,
            &self.layout,
            text,
            color_bgr,
            overflow,
        );
    }

    /// Draws the configured stat in the footer's diagnostic area (see `Footer::draw_stat`)
    pub fn draw_footer_stat(&mut self, stat_start: Instant, selected_idx: Option<usize>, total_rows: usize) {
        self.footer.draw_stat(
            &mut self.overlay,
            &mut self.text,
            &self.layout,
            stat_start,
            selected_idx,
            total_rows,
        );
    }
}

/// Collects how long each list row took to draw and prints them on one line, if enabled in the config
/// Note: Does nothing (and never allocates) when `PRINT_ROW_TIMES` is off
#[derive(Default)]
pub struct DebugRowRenderTimer {
    row_start: Option<Instant>,
    times_us: Vec<u128>,
}

impl DebugRowRenderTimer {
    pub fn start_row(&mut self) {
        if imports::config::debug::PRINT_ROW_TIMES {
            self.row_start = Some(Instant::now());
        }
    }

    pub fn finish_row(&mut self) {
        if let Some(row_start) = self.row_start.take() {
            self.times_us.push(row_start.elapsed().as_micros());
        }
    }

    /// Prints e.g. `rowrender (us): 5, 3, 7 | 15 total`
    pub fn print(&self) {
        if imports::config::debug::PRINT_ROW_TIMES {
            let times_str = self.times_us.iter().map(u128::to_string).collect::<Vec<_>>().join(", ");
            let total_us: u128 = self.times_us.iter().sum();
            eprintln!("rowrender (us): {times_str} | {total_us} total");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{InputBadge, ModeIndicator, Renderer};
    use crate::imports::config::shared as sconf;
    use crate::imports::layout::Layout;
    use crate::imports::pixel_buffer::BYTES_PER_PIXEL;
    use crate::imports::user_input::UserTextInput;

    fn make_renderer() -> Renderer {
        Renderer::new_in_memory(Layout::new())
    }

    const BADGE: InputBadge = InputBadge {
        text_str: "OFF",
        bg_color_bgra: [0, 0, 200, 255],
        txt_color_bgr: [255; 3],
    };

    #[test]
    fn corners_are_rounded_and_survive_input_redraws() {
        use crate::imports::config::shared as sconf;
        if crate::imports::rendering::background::get_valid_corner_radius(Layout::new().size) == 0 {
            return;
        }
        let mut renderer = make_renderer();
        renderer.draw_shared_background(true);
        let user_input = UserTextInput::new();
        let (w, h) = renderer.layout.size;
        let pixel_at = |renderer: &Renderer, x: i32, y: i32| -> [u8; BYTES_PER_PIXEL] {
            let offset = ((y * w + x) as usize) * BYTES_PER_PIXEL;
            renderer.background.get_buffer().pixels[offset..offset + BYTES_PER_PIXEL]
                .try_into()
                .unwrap()
        };

        // The very corners are transparent, and the straight edge's middle is still border
        for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
            assert_eq!(pixel_at(&renderer, x, y), [0; 4], "corner ({x}, {y})");
        }
        assert_eq!(pixel_at(&renderer, w / 2, 0), sconf::BORDER_BG_BGRA);

        // Drawing the input (fully or partly) happens on the overlay layer, so the corners (in the background layer)
        // must stay exactly as they were
        let corner_snapshot = |renderer: &Renderer| -> Vec<[u8; 4]> {
            let r = renderer.background.get_corner_radius();
            let mut out = Vec::new();
            for (cx, cy) in [(0, 0), (w - r, 0), (0, h - r), (w - r, h - r)] {
                for y in cy..cy + r {
                    for x in cx..cx + r {
                        out.push(pixel_at(renderer, x, y));
                    }
                }
            }
            out
        };
        let before = corner_snapshot(&renderer);

        // Stamping again changes nothing
        renderer.background.draw_corners();
        assert_eq!(before, corner_snapshot(&renderer));

        renderer.draw_query_area(&user_input, ModeIndicator::Glyph("?"), "Search", None);
        let mut typed = UserTextInput::new();
        typed.insert_str("abc");
        renderer.draw_query_area(&typed, ModeIndicator::Glyph("?"), "Search", None);
        renderer.update_query_text(&UserTextInput::new(), "Search", None);
        let after = corner_snapshot(&renderer);
        for (before_px, after_px) in before.iter().zip(&after) {
            if before_px[3] != 255 || *before_px == sconf::BORDER_FG_FOCUSED_BGRA {
                assert_eq!(before_px, after_px);
            }
        }

        // The focus ring's curved edges are blended between the ring colors
        if sconf::BORDER_FOCUS_WIDTH > 0 && renderer.background.get_corner_radius() > sconf::BORDER_FOCUS_WIDTH as i32 {
            let is_blend =
                |px: &[u8; 4]| px[3] == 255 && ![sconf::BORDER_BG_BGRA, sconf::BORDER_FG_FOCUSED_BGRA].contains(px);
            assert!(before.iter().any(is_blend));
        }
    }

    /// Edits the input step by step. After each one, redrawing only what changed has to give exactly the pixels of
    /// drawing the whole input box from scratch, and must report every pixel that differs as damaged
    #[test]
    fn partial_query_redraws_match_full_ones() {
        type Step = fn(&mut UserTextInput);
        let steps: &[Step] = &[
            |i| i.insert_str("f"),
            |i| i.insert_str("ly"),
            |i| i.insert_str(" jig, WAVy"),
            |i| _ = i.move_left(),
            |i| _ = i.move_left(),
            |i| i.insert_str("Té"),
            |i| _ = i.backspace(),
            |i| _ = i.delete(),
            |i| _ = i.move_word_left(),
            |i| _ = i.home(),
            |i| i.insert_str("jf"),
            |i| _ = i.end(),
            |i| _ = i.backspace(),
            |i| _ = i.move_right(),
            |i| i.insert_str(&"wide text ".repeat(40)), // Runs past the edge of the box
            |i| _ = i.backspace(),
            |i| i.set_text(""), // Back to the placeholder
            |i| i.insert_str("again"),
        ];

        let mode_indicator = ModeIndicator::Glyph("=");
        let mut input = UserTextInput::new();
        let mut partial = make_renderer();
        let mut reference = make_renderer();
        partial.draw_query_area(&input, mode_indicator, "type here", None);

        for (step_num, step) in steps.iter().enumerate() {
            step(&mut input);
            let badge = (step_num % 4 == 3).then_some(BADGE); // Comes and goes
            let pixels_before = partial.overlay.buffer.pixels.to_vec();
            partial.clear_damage();
            partial.update_query_text(&input, "type here", badge);

            reference.draw_query_area(&input, mode_indicator, "type here", badge);
            let pixels_after = &partial.overlay.buffer.pixels[..];
            assert!(
                pixels_after == &reference.overlay.buffer.pixels[..],
                "step {step_num} ({:?}): partial redraw differs from a full one",
                input.as_str()
            );

            assert_eq!(
                partial.get_caret_xy(),
                reference.get_caret_xy(),
                "step {step_num}: caret differs"
            );

            // Every pixel that changed must be inside the reported damage
            // Note: Text running past the box's right edge is clipped by the overlay layer's edge (it can't reach the
            // border, which is in the background layer)
            assert_eq!(
                partial.overlay.find_undamaged_change(&pixels_before),
                None,
                "step {step_num}: a changed pixel isn't damaged"
            );
        }
    }

    #[test]
    fn highlight_follows_the_selected_row() {
        // Note: Without a highlight it never gets placed, so there's nothing to follow
        if !sconf::DRAW_SELECTION_HIGHLIGHT {
            return;
        }
        let mut renderer = Renderer::new_in_memory(Layout::new());
        let regions = renderer.layout.get_content_regions(0);
        let (row_0, row_1) = (regions.get_list_row_rect(0), regions.get_list_row_rect(1));
        assert_eq!(renderer.get_highlight_xy(), None);

        // Selecting a row puts the highlight on it (starting at its top divider gap)
        let gap_h = sconf::LIST_DIVIDER_THICKNESS;
        renderer.draw_list_row_background(row_0, true);
        assert_eq!(renderer.get_highlight_xy(), Some((row_0.x, row_0.y - gap_h)));

        // Moving the selection (in either drawing order) leaves it on the new row
        renderer.draw_list_row_background(row_1, true);
        renderer.draw_list_row_background(row_0, false);
        assert_eq!(renderer.get_highlight_xy(), Some((row_1.x, row_1.y - gap_h)));

        // De-selecting that row, or clearing the list, hides it
        renderer.draw_list_row_background(row_1, false);
        assert_eq!(renderer.get_highlight_xy(), None);
        renderer.draw_list_row_background(row_1, true);
        renderer.clear_list_area(&regions);
        assert_eq!(renderer.get_highlight_xy(), None);
    }
}
