use memmap2::MmapMut;
use std::fmt::Write;
use std::time::Instant;

use crate::imports;
use imports::config::shared as sconf;
use imports::icons::{icon_set::IconSet, types::ReservedIcon};
use imports::layout::{Layout, Rect, get_total_border_thickness};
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
    pub footer_text: TextBoxDrawer,
    pub list_text: TextBoxDrawer,
    pub list_text_small: TextBoxDrawer,
    pub layout: Layout,
    pub icons: IconSet, // Every icon in the UI (mode icons, app icons). Modes add their own slots when created
    scratch_string: String, // Re-used for text built on every draw, to avoid re-allocating
}

impl Renderer {
    pub fn new(pixels: MmapMut, layout: Layout) -> Self {
        Self {
            display_buffer: PixelBuffer::new(pixels, layout.size),
            input_text: TextBoxDrawer::new_from_font_bytes(sconf::FONT_BYTES, sconf::INPUT_FONT_SIZE),
            footer_text: TextBoxDrawer::new_from_font_bytes(sconf::FONT_BYTES, sconf::FOOTER_FONT_SIZE),
            list_text: TextBoxDrawer::new_from_font_bytes(sconf::FONT_BYTES, sconf::LIST_FONT_SIZE_REGULAR),
            list_text_small: TextBoxDrawer::new_from_font_bytes(sconf::FONT_BYTES, sconf::LIST_FONT_SIZE_SMALL),
            layout,
            icons: IconSet::new(sconf::ICON_SIZE),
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
        self.display_buffer.fill(sconf::WINDOW_BG_COLOR_BGRA);

        // Text box background: a full-width band of rows near the top.
        self.display_buffer
            .fill_rect(self.layout.input, sconf::INPUT_BG_COLOR_BGRA);
        self.display_buffer
            .fill_rect(self.layout.top_divider, sconf::DIVIDER_COLOR_BGRA);
        self.display_buffer
            .fill_rect(self.layout.bot_divider, sconf::DIVIDER_COLOR_BGRA);
        self.display_buffer
            .fill_rect(self.layout.footer, sconf::FOOTER_BG_COLOR_BGRA);

        let (text, txt_color) = if user_input.is_empty() {
            (placeholder_str, Some(sconf::DIM_TXT_COLOR_BGR))
        } else {
            (user_input.as_str(), None)
        };

        // Draw indicator icon for current mode (next to query input)
        let full_query_rect = self.layout.input.inset_xy(sconf::INPUT_PADDING_X, 0);
        match mode_indicator {
            ModeIndicator::Glyph(glyph_str) => {
                let glyph_rect = Rect { w: sconf::ICON_SIZE, ..full_query_rect };
                self.input_text.draw_text_center(
                    &mut self.display_buffer,
                    glyph_str,
                    glyph_rect,
                    Some(sconf::DIM_TXT_COLOR_BGR),
                );
            }
            ModeIndicator::Icon(icon) => {
                let icon_y = full_query_rect.y + (full_query_rect.h - sconf::ICON_SIZE) / 2;
                self.display_buffer.draw_icon(
                    self.icons.get_reserved_pixels(icon),
                    sconf::ICON_SIZE,
                    (full_query_rect.x, icon_y),
                );
            }
        }

        // Draw input query text
        let query_txt_rect = full_query_rect.skip_left(sconf::ICON_SIZE + sconf::MODE_ICON_GAP);
        self.input_text
            .draw_text(&mut self.display_buffer, text, query_txt_rect, txt_color);
        let caret_x = self.input_text.caret_x(query_txt_rect, user_input.before_cursor());
        let caret_y = self.input_text.caret_y_range(query_txt_rect);
        self.display_buffer
            .draw_vline(caret_x, caret_y, sconf::CARET_COLOR_BGRA);

        // Badge box hugs its text, and is right-aligned & vertically centered in the input row
        // Note: This is drawn over the input text (which isn't clipped), so very long input will run underneath it
        if let Some(badge) = input_badge {
            let badge_w = self.footer_text.text_width(badge.text_str).round() as i32 + 2 * sconf::INPUT_BADGE_PADDING_X;
            let badge_xy = (
                full_query_rect.right() - badge_w,
                full_query_rect.y + (full_query_rect.h - sconf::INPUT_BADGE_HEIGHT) / 2,
            );
            let badge_rect = Rect::new(badge_xy, (badge_w, sconf::INPUT_BADGE_HEIGHT));
            self.display_buffer.fill_rect(badge_rect, badge.bg_color_bgra);
            self.footer_text.draw_text_center(
                &mut self.display_buffer,
                badge.text_str,
                badge_rect,
                Some(badge.txt_color_bgr),
            );
        }

        // Draw outer-mose (double) border
        let border_thickness = get_total_border_thickness();
        let border_color = if is_focused {
            sconf::BORDER_FG_FOCUSED_COLOR_BGRA
        } else {
            sconf::BORDER_FG_UNFOCUSED_COLOR_BGRA
        };
        self.display_buffer
            .draw_border(border_thickness, sconf::BORDER_BG_COLOR_BGRA);
        if sconf::BORDER_FOCUS_WIDTH > 0 {
            let focus_width = sconf::BORDER_FOCUS_WIDTH as i32;
            let (disp_w, disp_h) = self.display_buffer.get_wh();
            let fg_inset = ((border_thickness - focus_width) / 2).max(0);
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
        self.display_buffer
            .fill_rect(region, sconf::LIST_SELECTED_BG_COLOR_BGRA);
    }

    /// Draws the background of a single list entry
    /// This is either a selection highlight (for the selected row) or a divider line
    pub fn draw_list_row_background(&mut self, row_rect: Rect, is_selected: bool) {
        let div_thickness = sconf::LIST_DIVIDER_THICKNESS;
        if is_selected {
            self.draw_selected_region(Rect {
                y: row_rect.y - div_thickness,
                h: row_rect.h + 2 * div_thickness,
                ..row_rect
            });
        } else {
            // Only draw a divider if there's space (e.g. we're not on the last entry)
            let draw_region_bot_y = self.layout.content.bottom() - sconf::LIST_INSET_Y - div_thickness;
            if row_rect.bottom() < draw_region_bot_y {
                let div_rect = Rect::new((row_rect.x, row_rect.bottom()), (row_rect.w, div_thickness))
                    .inset_xy(sconf::LIST_DIVIDER_INSET_X, 0);
                self.display_buffer
                    .fill_rect_hatched(div_rect, 5, 3, sconf::LIST_DIVIDER_COLOR_BGRA);
            }
        }
    }

    /// Draws how long the frame took (since `redraw_start`) at the right of the footer, if enabled in the config.
    pub fn draw_render_time(&mut self, redraw_start: Instant) {
        if imports::config::debug::SHOW_RENDER_TIME {
            let footer_text_rect = self.layout.footer.inset_xy(sconf::FOOTER_PADDING_X, 0);
            self.scratch_string.clear();
            let _ = write!(&mut self.scratch_string, "{}us", redraw_start.elapsed().as_micros());
            self.footer_text.draw_text_right(
                &mut self.display_buffer,
                &self.scratch_string,
                footer_text_rect,
                Some(sconf::DIM_TXT_COLOR_BGR),
            );
        }
    }
}
