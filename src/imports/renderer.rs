use memmap2::MmapMut;
use std::fmt::Write;
use std::time::Instant;

use crate::imports;
use imports::config::shared as sconf;
use imports::icons::loader::IconLoader;
use imports::layout::{Layout, Rect, get_total_border_thickness};
use imports::pixel_buffer::PixelBuffer;
use imports::text_rendering::{Overflow, TextBoxDrawer, load_font};
use imports::user_input::UserTextInput;

/// What is drawn at the left of the input box to show which mode is active
#[derive(Clone, Copy)]
pub enum ModeIndicator<'a> {
    Glyph(&'static str),                     // The character typed to enter the mode, drawn as text
    Icon { pixels: &'a [u8], size_px: i32 }, // A square icon (premultiplied BGRA), centered in the indicator's slot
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
    pub icon_loader: IconLoader, // Shared by the modes, which each keep their own loaded icons
    scratch_string: String,      // Re-used for text built on every draw, to avoid re-allocating
}

impl Renderer {
    pub fn new(pixels: MmapMut, layout: Layout) -> Self {
        let font = load_font(sconf::FONT_BYTES);
        Self {
            display_buffer: PixelBuffer::new(pixels, layout.size),
            input_text: TextBoxDrawer::new_from_font(font.clone(), sconf::INPUT_FONT_SIZE),
            footer_text: TextBoxDrawer::new_from_font(font.clone(), sconf::FOOTER_FONT_SIZE),
            list_text: TextBoxDrawer::new_from_font(font.clone(), sconf::LIST_FONT_SIZE_REGULAR),
            list_text_small: TextBoxDrawer::new_from_font(font, sconf::LIST_FONT_SIZE_SMALL),
            layout,
            icon_loader: IconLoader::new(sconf::ICON_SIZE),
            scratch_string: String::with_capacity(64),
        }
    }

    /// Clears the frame, then draws everything that looks the same in every mode: the window background,
    /// the dividers, the footer band, the input box (glyph, text/placeholder, caret and badge) and the border.
    pub fn draw_shared_background(
        &mut self,
        user_input: &UserTextInput,
        mode_indicator: ModeIndicator<'_>,
        placeholder_str: &str,
        input_badge: Option<InputBadge>,
        is_focused: bool,
    ) {
        self.display_buffer.fill(sconf::WINDOW_BG_BGRA);

        // Text box background: a full-width band of rows near the top.
        self.display_buffer.fill_rect(self.layout.input, sconf::INPUT_BG_BGRA);
        self.display_buffer
            .fill_rect(self.layout.top_divider, sconf::DIVIDER_BGRA);
        self.display_buffer
            .fill_rect(self.layout.bot_divider, sconf::DIVIDER_BGRA);
        self.display_buffer.fill_rect(self.layout.footer, sconf::FOOTER_BG_BGRA);

        let (text, txt_color) = if user_input.is_empty() {
            (placeholder_str, Some(sconf::DIM_TXT_BGR))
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
                    Some(sconf::DIM_TXT_BGR),
                );
            }
            ModeIndicator::Icon { pixels, size_px } => {
                let icon_x = full_query_rect.x + (sconf::ICON_SIZE - size_px) / 2;
                let icon_y = full_query_rect.y + (full_query_rect.h - size_px) / 2;
                self.display_buffer.draw_icon(pixels, size_px, (icon_x, icon_y));
            }
        }

        // Draw input query text
        let query_txt_rect = full_query_rect.skip_left(sconf::ICON_SIZE + sconf::MODE_ICON_GAP);
        self.input_text.draw_text(
            &mut self.display_buffer,
            text,
            query_txt_rect,
            txt_color,
            Overflow::Clip,
        );
        let caret_x = self.input_text.caret_x(query_txt_rect, user_input.before_cursor());
        let caret_y = self.input_text.caret_y_range(query_txt_rect);
        self.display_buffer.draw_vline(caret_x, caret_y, sconf::CARET_BGRA);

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
        self.display_buffer.draw_border(border_thickness, sconf::BORDER_BG_BGRA);
        self.draw_focus_border(is_focused);
    }

    /// Draws the inset outline whose color follows window focus (on top of the outer border background)
    /// Note: Only touches the outline's own pixels, so it can be re-drawn alone when focus changes
    pub fn draw_focus_border(&mut self, is_focused: bool) {
        if sconf::BORDER_FOCUS_WIDTH == 0 {
            return;
        }
        let border_color = if is_focused {
            sconf::BORDER_FG_FOCUSED_BGRA
        } else {
            sconf::BORDER_FG_UNFOCUSED_BGRA
        };
        let focus_width = sconf::BORDER_FOCUS_WIDTH as i32;
        let (disp_w, disp_h) = self.display_buffer.get_wh();
        let fg_inset = ((get_total_border_thickness() - focus_width) / 2).max(0);
        let border_inset_rect = Rect {
            x: fg_inset,
            y: fg_inset,
            w: disp_w - 2 * fg_inset,
            h: disp_h - 2 * fg_inset,
        };
        self.display_buffer
            .draw_rect_outline(border_inset_rect, focus_width, border_color);
    }

    /// Helper used to draw the highlight that indicates a selected row
    pub fn draw_selected_region(&mut self, region: Rect) {
        self.display_buffer.fill_rect(region, sconf::LIST_SELECTED_BG_BGRA);
    }

    /// Draws the background of a single list entry
    /// This is either a selection highlight (for the selected row) or a divider line
    /// Note: Either way the row is fully covered, so it can be re-drawn over whatever it looked like before
    pub fn draw_list_row_background(&mut self, row_rect: Rect, is_selected: bool) {
        let div_thickness = sconf::LIST_DIVIDER_THICKNESS;
        if is_selected {
            // Note: The highlight reaches into the dividers above & below the row
            self.draw_selected_region(Rect {
                y: row_rect.y - div_thickness,
                h: row_rect.h + 2 * div_thickness,
                ..row_rect
            });
        } else {
            // Clear the row and its own divider (below it), in case a highlight was there before
            self.display_buffer.fill_rect(
                Rect { h: row_rect.h + div_thickness, ..row_rect },
                sconf::WINDOW_BG_BGRA,
            );
            self.draw_list_row_divider(row_rect);
        }
    }

    /// Re-draws the divider below `row_rect` from scratch (e.g. after a highlight on the row below covered it)
    pub fn redraw_list_row_divider(&mut self, row_rect: Rect) {
        let div_rect = Rect::new(
            (row_rect.x, row_rect.bottom()),
            (row_rect.w, sconf::LIST_DIVIDER_THICKNESS),
        );
        self.display_buffer.fill_rect(div_rect, sconf::WINDOW_BG_BGRA);
        self.draw_list_row_divider(row_rect);
    }

    /// Clears the (empty) gap above the first row, e.g. after a highlight on that row reached into it
    pub fn clear_list_top_gap(&mut self, first_row_rect: Rect) {
        let gap_rect = Rect {
            y: first_row_rect.y - sconf::LIST_DIVIDER_THICKNESS,
            h: sconf::LIST_DIVIDER_THICKNESS,
            ..first_row_rect
        };
        self.display_buffer.fill_rect(gap_rect, sconf::WINDOW_BG_BGRA);
    }

    /// Draws the divider line below `row_rect`, if there's space (e.g. we're not on the last entry)
    fn draw_list_row_divider(&mut self, row_rect: Rect) {
        let div_thickness = sconf::LIST_DIVIDER_THICKNESS;
        let draw_region_bot_y = self.layout.content.bottom() - sconf::LIST_INSET_Y - div_thickness;
        if row_rect.bottom() < draw_region_bot_y {
            let div_rect = Rect::new((row_rect.x, row_rect.bottom()), (row_rect.w, div_thickness))
                .inset_xy(sconf::LIST_DIVIDER_INSET_X, 0);
            self.display_buffer
                .fill_rect_hatched(div_rect, 5, 3, sconf::LIST_DIVIDER_BGRA);
        }
    }

    /// Clears the footer back to its plain background (ready for new footer text)
    pub fn clear_footer(&mut self) {
        self.display_buffer.fill_rect(self.layout.footer, sconf::FOOTER_BG_BGRA);
    }

    /// Helper used to draw text into the footer
    pub fn draw_footer_text(&mut self, text: &str, color_bgr: Option<[u8; 3]>, overflow: Overflow) {
        self.footer_text.draw_text(
            &mut self.display_buffer,
            text,
            self.layout.footer_left,
            color_bgr,
            overflow,
        );
    }

    /// Prints how many glyphs each font size has cached, and their bitmap bytes, if enabled in the config.
    pub fn print_glyph_cache_stats(&self) {
        if imports::config::debug::PRINT_GLYPH_CACHE_STATS {
            let drawers = [
                ("input", &self.input_text),
                ("footer", &self.footer_text),
                ("list", &self.list_text),
                ("list_small", &self.list_text_small),
            ];
            let mut total_bytes = 0;
            for (name, drawer) in drawers {
                let (glyph_count, bytes) = drawer.get_cache_stats();
                total_bytes += bytes;
                eprintln!("glyph cache [{name}]: {glyph_count} glyphs, {bytes} bytes");
            }
            eprintln!("glyph cache total: {total_bytes} bytes");
        }
    }

    /// Draws how long the frame took (since `redraw_start`) in the footer's diagnostic area, if enabled in the config.
    /// Note: The area is cleared first, so this can be re-drawn alone over an older time
    pub fn draw_render_time(&mut self, redraw_start: Instant) {
        if imports::config::debug::SHOW_RENDER_TIME {
            self.display_buffer
                .fill_rect(self.layout.footer_right, sconf::FOOTER_BG_BGRA);
            self.scratch_string.clear();
            let _ = write!(&mut self.scratch_string, "{}us", redraw_start.elapsed().as_micros());
            self.footer_text.draw_text_right(
                &mut self.display_buffer,
                &self.scratch_string,
                self.layout.footer_right,
                Some(sconf::DIM_TXT_BGR),
                Overflow::Clip,
            );
        }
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
