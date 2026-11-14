use memmap2::MmapMut;
use std::fmt::Write;
use std::time::Instant;

use crate::imports;
use imports::config as cfg;
use imports::icons::{IconData, ReservedIcon};
use imports::layout::{Layout, Rect, get_total_border_width};
use imports::pixel_buffer::PixelBuffer;
use imports::text_rendering::TextBoxDrawer;
use imports::user_input::UserTextInput;

/// What is drawn at the left of the input box to show which mode is active
#[derive(Clone, Copy)]
pub enum ModeIndicator {
    Glyph(&'static str), // The character typed to enter the mode, drawn as text
    Icon(ReservedIcon),  // A theme icon
}

/// A small tag drawn at the right of the input box, which a mode can use to show some status
#[derive(Clone, Copy)]
pub struct InputBadge {
    pub text_str: &'static str,
    pub bg_color_bgra: [u8; 4],
    pub txt_color_bgr: [u8; 3],
}

/// Owns everything needed to draw a frame (the pixels, the fonts and the layout) and draws the parts
/// that are shared by every mode. The fields are public so a mode can draw its own list area with
/// them, e.g. `renderer.list_text.draw_text(&mut renderer.display_buffer, ...)`.
pub struct Renderer {
    pub display_buffer: PixelBuffer,
    pub input_text: TextBoxDrawer,
    pub list_text: TextBoxDrawer,
    pub footer_text: TextBoxDrawer,
    pub layout: Layout,
    pub icons: IconData, // Every icon in the UI (mode icons, app icons). Modes add their own slots when created
    scratch_string: String, // Re-used for text built on every draw, to avoid re-allocating
}

impl Renderer {
    pub fn new(pixels: MmapMut, layout: Layout) -> Self {
        Self {
            display_buffer: PixelBuffer::new(pixels, layout.size),
            input_text: TextBoxDrawer::new_from_font_bytes(cfg::FONT_BYTES, cfg::INPUT_FONT_SIZE),
            list_text: TextBoxDrawer::new_from_font_bytes(cfg::FONT_BYTES, cfg::LIST_FONT_SIZE),
            footer_text: TextBoxDrawer::new_from_font_bytes(cfg::FONT_BYTES, cfg::FOOTER_FONT_SIZE),
            layout,
            icons: IconData::new(cfg::ICON_SIZE),
            scratch_string: String::with_capacity(64),
        }
    }

    /// Clears the frame, then draws everything that looks the same in every mode: the window background,
    /// the dividers, the footer band, the input box (glyph, text/placeholder, caret and badge) and the border.
    pub fn draw_shared_background(
        &mut self,
        user_input: &UserTextInput,
        mode_indicator: ModeIndicator,
        placeholder_str: &str,
        input_badge: Option<InputBadge>,
        is_focused: bool,
    ) {
        self.display_buffer.fill(cfg::SEARCH_WINDOW_BG_COLOR_BGRA);

        // Text box background: a full-width band of rows near the top.
        self.display_buffer
            .fill_rect(self.layout.input, cfg::INPUT_BG_COLOR_BGRA);
        self.display_buffer
            .fill_rect(self.layout.top_divider, cfg::DIVIDER_COLOR_BGRA);
        self.display_buffer
            .fill_rect(self.layout.bot_divider, cfg::DIVIDER_COLOR_BGRA);
        self.display_buffer
            .fill_rect(self.layout.footer, cfg::FOOTER_BG_COLOR_BGRA);

        let (text, txt_color) = if user_input.is_empty() {
            (placeholder_str, Some(cfg::DIM_TXT_COLOR_BGR))
        } else {
            (user_input.as_str(), None)
        };

        // Draw indicator icon for current mode (next to query input)
        let full_query_rect = self.layout.input.inset_xy(cfg::INPUT_PADDING_X, 0);
        match mode_indicator {
            ModeIndicator::Glyph(glyph_str) => {
                let glyph_rect = Rect { w: cfg::ICON_SIZE, ..full_query_rect };
                self.input_text.draw_text_center(
                    &mut self.display_buffer,
                    glyph_str,
                    glyph_rect,
                    Some(cfg::DIM_TXT_COLOR_BGR),
                );
            }
            ModeIndicator::Icon(icon) => {
                let icon_y = full_query_rect.y + (full_query_rect.h - cfg::ICON_SIZE) / 2;
                self.display_buffer.draw_icon(
                    self.icons.get_reserved_pixels(icon),
                    cfg::ICON_SIZE,
                    (full_query_rect.x, icon_y),
                );
            }
        }

        // Draw input query text
        let query_txt_rect = full_query_rect.skip_left(cfg::ICON_SIZE + cfg::MODE_ICON_GAP);
        self.input_text
            .draw_text(&mut self.display_buffer, text, query_txt_rect, txt_color);
        let caret_x = self.input_text.caret_x(query_txt_rect, user_input.before_cursor());
        let caret_y = self.input_text.caret_y_range(query_txt_rect);
        self.display_buffer.draw_vline(caret_x, caret_y, cfg::CARET_COLOR_BGRA);

        // Badge box hugs its text, and is right-aligned & vertically centered in the input row
        // Note: This is drawn over the input text (which isn't clipped), so very long input will run underneath it
        if let Some(badge) = input_badge {
            let badge_w = self.footer_text.text_width(badge.text_str).round() as i32 + 2 * cfg::INPUT_BADGE_PADDING_X;
            let badge_xy = (
                full_query_rect.right() - badge_w,
                full_query_rect.y + (full_query_rect.h - cfg::INPUT_BADGE_HEIGHT) / 2,
            );
            let badge_rect = Rect::new(badge_xy, (badge_w, cfg::INPUT_BADGE_HEIGHT));
            self.display_buffer.fill_rect(badge_rect, badge.bg_color_bgra);
            self.footer_text.draw_text_center(
                &mut self.display_buffer,
                badge.text_str,
                badge_rect,
                Some(badge.txt_color_bgr),
            );
        }

        // Draw outer-mose (double) border
        let border_width = get_total_border_width();
        let border_color = if is_focused {
            cfg::BORDER_FG_FOCUSED_COLOR_BGRA
        } else {
            cfg::BORDER_FG_UNFOCUSED_COLOR_BGRA
        };
        self.display_buffer.draw_border(border_width, cfg::BORDER_BG_COLOR_BGRA);
        if cfg::BORDER_FOCUS_WIDTH > 0 {
            let focus_width = cfg::BORDER_FOCUS_WIDTH as i32;
            let (disp_w, disp_h) = self.display_buffer.get_wh();
            let fg_inset = ((border_width - focus_width) / 2).max(0);
            let border_inset_rect = Rect {
                x: fg_inset,
                y: fg_inset,
                w: disp_w - 2 * fg_inset,
                h: disp_h - 2 * fg_inset,
            };
            self.display_buffer
                .draw_rect_outline(border_inset_rect, focus_width, border_color);
        }
    }

    /// Helper used to draw the highlight that indicates a selected row
    pub fn draw_selected_region(&mut self, region: Rect) {
        self.display_buffer.fill_rect(region, cfg::LIST_SELECTED_BG_COLOR_BGRA);
    }

    /// Draws the background of a single list entry
    /// This is either a selection highlight (for the selected row) or a divider line
    pub fn draw_list_row_background(&mut self, row_rect: Rect, is_selected: bool) {
        let line_rect = Rect::new(
            (
                row_rect.x + cfg::LIST_DIVIDER_INSET_X,
                row_rect.bottom() - cfg::LIST_DIVIDER_THICKNESS,
            ),
            (row_rect.w - 2 * cfg::LIST_DIVIDER_INSET_X, cfg::LIST_DIVIDER_THICKNESS),
        );
        self.display_buffer.fill_rect(line_rect, cfg::LIST_DIVIDER_COLOR_BGRA);
        if is_selected {
            let highlight_rect = row_rect.inset_xy(cfg::LIST_HIGHLIGHT_INSET_X, cfg::LIST_HIGHLIGHT_INSET_Y);
            let line_above_h = cfg::LIST_DIVIDER_THICKNESS;
            self.draw_selected_region(Rect {
                y: highlight_rect.y - line_above_h,
                h: highlight_rect.h + line_above_h,
                ..highlight_rect
            });
        } else {
            // Draw entry divider line
            let in_x = cfg::LIST_DIVIDER_INSET_X;
            let thickness = cfg::LIST_DIVIDER_THICKNESS;
            let div_xy = (row_rect.x + in_x, row_rect.bottom() - thickness);
            let div_wh = (row_rect.w - 2 * in_x, thickness);
            let line_rect = Rect::new(div_xy, div_wh);
            self.display_buffer.fill_rect(line_rect, cfg::LIST_DIVIDER_COLOR_BGRA);
        }
    }

    /// Draws how long the frame took (since `redraw_start`) at the right of the footer, if enabled in the config.
    pub fn draw_render_time(&mut self, redraw_start: Instant) {
        if cfg::SHOW_RENDER_TIME {
            let footer_text_rect = self.layout.footer.inset_xy(cfg::FOOTER_PADDING_X, 0);
            self.scratch_string.clear();
            let _ = write!(&mut self.scratch_string, "{}us", redraw_start.elapsed().as_micros());
            self.footer_text.draw_text_right(
                &mut self.display_buffer,
                &self.scratch_string,
                footer_text_rect,
                Some(cfg::DIM_TXT_COLOR_BGR),
            );
        }
    }
}
