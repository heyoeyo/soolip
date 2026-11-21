use memmap2::MmapMut;
use std::fmt::Write;
use std::time::Instant;

use crate::imports;
use imports::config::shared as sconf;
use imports::icons::loader::IconLoader;
use imports::layout::{ContentRegions, Layout, Rect, get_total_border_thickness};
use imports::pixel_buffer::{BYTES_PER_PIXEL, PixelBuffer};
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
    list_div_pixels: Vec<u8>,    // Re-used pixels for list entry dividers
    pub is_footer_text_blank: bool, // True if no footer text was drawn since the last clear (so it can be skipped)
    damage_rects: Vec<Rect>,     // Parts of the buffer changed since the last present
    is_full_damage: bool,        // True once the whole buffer is damaged (so `damage_rects` is just that one rect)
}

/// Draws one list divider gap (the background with the hatched line inside the divider's inset) into a small
/// separate buffer and returns its pixels, so a divider can be drawn later by copying instead of hatching again
/// Note: Hatching is relative to the divider's own rectangle, so this looks the same wherever it's copied to
fn build_divider_strip(gap_w: i32) -> Vec<u8> {
    let gap_wh = (gap_w, sconf::LIST_DIVIDER_THICKNESS);
    let pixels = MmapMut::map_anon((gap_wh.0 * gap_wh.1) as usize * BYTES_PER_PIXEL).expect("divider strip buffer");
    let mut strip_buffer = PixelBuffer::new(pixels, gap_wh);
    strip_buffer.fill(sconf::WINDOW_BG_BGRA);
    let div_rect = Rect::new((0, 0), gap_wh).inset_xy(sconf::LIST_DIVIDER_INSET_X, 0);
    strip_buffer.fill_rect_hatched(div_rect, 5, 3, sconf::LIST_DIVIDER_BGRA);
    strip_buffer.pixels.to_vec()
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
            list_div_pixels: Vec::new(),
            is_footer_text_blank: false,
            damage_rects: Vec::with_capacity(8),
            is_full_damage: false,
        }
    }

    /// Marks a part of the buffer as changed, so the compositor knows to re-read it on the next present
    /// Note: Pixels written without being damaged may not show up on screen. Over-damaging is always safe
    pub fn add_damage(&mut self, rect: Rect) {
        if !self.is_full_damage {
            self.damage_rects.push(rect);
        }
    }

    /// Marks the whole buffer as changed (replacing any smaller rects, which it covers)
    pub fn add_full_damage(&mut self) {
        self.damage_rects.clear();
        self.damage_rects.push(Rect::new((0, 0), self.layout.size));
        self.is_full_damage = true;
    }

    /// The parts of the buffer changed since the last `clear_damage`
    pub fn get_damage_rects(&self) -> &[Rect] {
        &self.damage_rects
    }

    /// Forgets the recorded damage (call once it's been handed to the compositor)
    pub fn clear_damage(&mut self) {
        self.damage_rects.clear();
        self.is_full_damage = false;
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
        self.add_full_damage();

        self.display_buffer
            .fill_rect(self.layout.top_divider, sconf::DIVIDER_BGRA);
        self.display_buffer
            .fill_rect(self.layout.bot_divider, sconf::DIVIDER_BGRA);
        self.display_buffer.fill_rect(self.layout.footer, sconf::FOOTER_BG_BGRA);
        self.is_footer_text_blank = true;

        self.draw_query_area(user_input, mode_indicator, placeholder_str, input_badge);

        // Draw outer-mose (double) border
        let border_thickness = get_total_border_thickness();
        self.display_buffer.draw_border(border_thickness, sconf::BORDER_BG_BGRA);
        self.draw_focus_border(is_focused);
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
        // Text box background: a full-width band of rows near the top.
        self.display_buffer.fill_rect(self.layout.input, sconf::INPUT_BG_BGRA);
        self.add_damage(self.layout.input);

        let (text, txt_color) = if user_input.is_empty() {
            (placeholder_str, sconf::PLACEHOLDER_TXT_BGR)
        } else {
            (user_input.as_str(), sconf::QUERY_TXT_BGR)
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
                    sconf::MODE_INDICATOR_BGR,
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
                badge.txt_color_bgr,
            );
        }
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

        // Note: Damaged as the outline's 4 strips, since the area inside it is unchanged
        for strip in border_inset_rect.get_outline_strips(focus_width) {
            self.display_buffer.fill_rect(strip, border_color);
            self.add_damage(strip);
        }
    }

    /// Helper used to draw the highlight that indicates a selected row
    pub fn draw_selected_region(&mut self, region: Rect) {
        self.display_buffer.fill_rect(region, sconf::LIST_SELECTED_BG_BGRA);
    }

    /// Draws the background of a single list entry: a selection highlight, or the plain background
    /// Note: Only the row itself is cleared. A highlight also covers the dividers above & below the row, so
    /// de-selecting a row means re-drawing those with `redraw_list_gap`
    pub fn draw_list_row_background(&mut self, row_rect: Rect, is_selected: bool) {
        if is_selected {
            let div_thickness = sconf::LIST_DIVIDER_THICKNESS;
            self.draw_selected_region(Rect {
                y: row_rect.y - div_thickness,
                h: row_rect.h + 2 * div_thickness,
                ..row_rect
            });
        } else {
            self.display_buffer.fill_rect(row_rect, sconf::WINDOW_BG_BGRA);
        }
    }

    /// Draws the dividers between the first `num_rows` rows (and below the last one, if there's space)
    /// Note: Draw these before the rows, so any selection highlight is drawn over its neighboring dividers
    pub fn draw_list_dividers(&mut self, regions: &ContentRegions, num_rows: usize) {
        for gap_idx in 1..=num_rows {
            if self.has_list_divider(regions, gap_idx) {
                self.copy_list_divider(regions, gap_idx);
            }
        }
    }

    /// Re-draws the gap above row `gap_idx` from scratch: its divider if it has one, otherwise the plain background
    /// This is for gaps that a selection highlight was drawn over
    pub fn redraw_list_gap(&mut self, regions: &ContentRegions, gap_idx: usize, num_rows: usize) {
        if (1..=num_rows).contains(&gap_idx) && self.has_list_divider(regions, gap_idx) {
            self.copy_list_divider(regions, gap_idx);
        } else {
            self.display_buffer
                .fill_rect(regions.get_list_gap_rect(gap_idx), sconf::WINDOW_BG_BGRA);
        }
    }

    /// Whether the gap above row `gap_idx` should hold a divider line (there's space, e.g. it's not past the list's
    /// end)
    fn has_list_divider(&self, regions: &ContentRegions, gap_idx: usize) -> bool {
        let draw_region_bot_y = self.layout.content.bottom() - sconf::LIST_INSET_Y - sconf::LIST_DIVIDER_THICKNESS;
        regions.get_list_row_rect(gap_idx - 1).bottom() < draw_region_bot_y
    }

    /// Copies the pre-drawn divider (including the plain background around its line) over the gap above row `gap_idx`
    fn copy_list_divider(&mut self, regions: &ContentRegions, gap_idx: usize) {
        let gap_rect = regions.get_list_gap_rect(gap_idx);
        let expected_len = (gap_rect.w * gap_rect.h) as usize * BYTES_PER_PIXEL;
        if self.list_div_pixels.len() != expected_len {
            self.list_div_pixels = build_divider_strip(gap_rect.w);
        }
        self.display_buffer
            .copy_pixels_in(&self.list_div_pixels, gap_rect.w, (gap_rect.x, gap_rect.y));
    }

    /// Clears everything under the header (the list's rows, dividers and insets) back to the window background
    pub fn clear_list_area(&mut self, regions: &ContentRegions) {
        let list_area = self.get_list_area_rect(regions);
        self.display_buffer.fill_rect(list_area, sconf::WINDOW_BG_BGRA);
        self.add_damage(list_area);
    }

    /// Marks everything under the header as changed (for list redraws, which draw rows directly into the buffer)
    pub fn add_list_area_damage(&mut self, regions: &ContentRegions) {
        let list_area = self.get_list_area_rect(regions);
        self.add_damage(list_area);
    }

    /// Marks the row in visible slot `slot` as changed, along with the gaps above & below it (which a selection
    /// highlight reaches into)
    pub fn add_list_row_damage(&mut self, regions: &ContentRegions, slot: usize) {
        let gap_above_rect = regions.get_list_gap_rect(slot);
        let gap_below_rect = regions.get_list_gap_rect(slot + 1);
        self.add_damage(Rect {
            h: gap_below_rect.bottom() - gap_above_rect.y,
            ..gap_above_rect
        });
    }

    /// Everything under the header (the list's rows, dividers and insets)
    fn get_list_area_rect(&self, regions: &ContentRegions) -> Rect {
        let list_area_y = regions.header_rect.bottom();
        Rect {
            y: list_area_y,
            h: self.layout.content.bottom() - list_area_y,
            ..self.layout.content
        }
    }

    /// Clears the footer's text area back to its plain background (ready for new footer text)
    /// Note: Does nothing if no footer text was drawn since the last clear. The diagnostic area isn't covered by
    /// this, since the render time draws over its own background
    pub fn clear_footer(&mut self) {
        if self.is_footer_text_blank {
            return;
        }
        self.display_buffer
            .fill_rect(self.layout.footer_left, sconf::FOOTER_BG_BGRA);
        self.add_damage(self.layout.footer_left);
        self.is_footer_text_blank = true;
    }

    /// Helper used to draw text into the footer
    pub fn draw_footer_text(&mut self, text: &str, color_bgr: [u8; 3], overflow: Overflow) {
        self.is_footer_text_blank = false;
        self.add_damage(self.layout.footer_left);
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
            self.add_damage(self.layout.footer_right);
            self.scratch_string.clear();
            let _ = write!(&mut self.scratch_string, "{}us", redraw_start.elapsed().as_micros());
            self.footer_text.draw_text_right(
                &mut self.display_buffer,
                &self.scratch_string,
                self.layout.footer_right,
                sconf::DIM_TXT_BGR,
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
