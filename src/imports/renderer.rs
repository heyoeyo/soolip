use std::fmt::Write;
use std::time::Instant;

use crate::imports;
use imports::config::{debug as dbgconf, shared as sconf};
use imports::icons::loader::IconLoader;
use imports::layout::{ContentRegions, Layout, Rect, get_total_border_thickness};
use imports::pixel_buffer::{BYTES_PER_PIXEL, PixelBuffer, draw_hatched_pattern};
use imports::text_rendering::{InkSlot, Overflow, TextDrawer, TextFonts};
use imports::user_input::UserTextInput;

/// What is drawn at the left of the input box to show which mode is active
#[derive(Clone, Copy)]
pub enum ModeIndicator<'a> {
    Glyph(&'static str), // The character typed to enter the mode, drawn as text
    // A square icon (premultiplied BGRA), centered in the indicator's slot and drawn in a single tint color
    Icon {
        pixels: &'a [u8],
        size_px: i32,
        tint_bgr: [u8; 3],
    },
}

/// A small tag drawn at the right of the input box, which a mode can use to show some status
#[derive(Clone, Copy)]
pub struct InputBadge {
    pub text_str: &'static str,
    pub bg_color_bgra: [u8; 4],
    pub txt_color_bgr: [u8; 3],
}

/// How many separately tracked pieces of content (text, icons) a list row can have. Modes pick which index is which,
/// e.g. the app name. Everything a row draws must be tracked, since only that is cleared, copied and damaged
pub const NUM_ROW_INK_PARTS: usize = 3;

/// What the input box's text area currently shows (empty text means the placeholder is shown)
#[derive(Default)]
struct DrawnQuery {
    text: String,
    badge_str: Option<&'static str>,
}

/// Owns everything needed to draw a frame (the pixels, the fonts and the layout) and draws the parts
/// that are shared by every mode. The fields are public so a mode can draw its own list area with
/// them, e.g. `renderer.list_text.draw_text(&mut renderer.overlay_buffer, ...)`.
/// The window is drawn as three layers. `bg_buffer` is the whole window and holds what never changes (window and band
/// fills, dividers, the border). The selection highlight is a separate layer above it that's filled once and then only
/// moved (see `get_highlight_xy`). `overlay_buffer` is drawn over both, covering just the inside of the border, and is
/// transparent wherever nothing is drawn, so "erasing" there means clearing to transparent
pub struct Renderer {
    bg_buffer: PixelBuffer,
    pub overlay_buffer: PixelBuffer,
    pub input_text: TextDrawer,
    pub footer_text: TextDrawer,
    pub list_text: TextDrawer,
    pub list_text_small: TextDrawer,
    pub layout: Layout,
    pub icon_loader: IconLoader, // Shared by the modes, which each keep their own loaded icons
    scratch_string: String,      // Re-used for text built on every draw, to avoid re-allocating
    list_div_pixels: Vec<u8>,    // Re-used pixels for list entry dividers
    query_slot: InkSlot,         // Where the query text (or placeholder) and caret are drawn
    footer_l_slot: InkSlot,      // The main (left) area of the footer where text is drawn
    footer_r_slot: InkSlot,      // The right side of the footer where stats are drawn
    pub row_ink_slots: Vec<[InkSlot; NUM_ROW_INK_PARTS]>, /* Per visible list row, where each part of its
                                  * text is */
    damage_rects: Vec<Rect>, // Parts of the overlay layer changed since the last present
    is_full_damage: bool,    /* True once the whole overlay layer is damaged (so `damage_rects` is just
                              * that rect) */
    bg_damage_rects: Vec<Rect>, // Parts of the background layer changed since the last present
    is_bg_drawn: bool,          // True once the static background is drawn (it's only redrawn when it changes)
    highlight_xy: Option<(i32, i32)>, // Where the highlight layer goes (it's drawn once, at startup, then only moved)
    caret_xy: Option<(i32, i32)>, // Where the caret layer goes (None when it's hidden). Also never redrawn
    drawn_query: Option<DrawnQuery>, // None until the input box is first drawn
    is_focused: bool,           // Last focus state drawn in the border (needed to re-draw the corners)
    corner_radius: i32,         // The configured radius if it's usable, otherwise 0 (no rounding)
}

/// The configured corner radius if it fits the window, otherwise 0 (with a warning)
/// Note: A radius smaller than the border is fine, the rings just get cut short (the corner is all border)
fn get_valid_corner_radius(window_wh: (i32, i32)) -> i32 {
    let radius = sconf::WINDOW_CORNER_RADIUS;
    if radius < 0 || 2 * radius > window_wh.0.min(window_wh.1) {
        eprintln!("Warning: WINDOW_CORNER_RADIUS ({radius}) doesn't fit the window, so corners won't be rounded");
        return 0;
    }

    // The square input box & footer sit right inside the border and aren't clipped to the curve, so their corner
    // pixels (at distance sqrt(2) * (radius - border - 0.5) from the arc's center) cover part of the border's inside.
    // Limit the radius so that only reaches the innermost ring, rather than eating into the focus ring
    let border_thickness = get_total_border_thickness() as f32;
    let innermost_ring_thickness = if sconf::BORDER_FOCUS_WIDTH > 0 {
        sconf::BORDER_BG_THICKNESS as f32
    } else {
        border_thickness
    };
    let sqrt_2 = std::f32::consts::SQRT_2;
    let max_radius = ((sqrt_2 * (border_thickness + 0.5) - (border_thickness - innermost_ring_thickness))
        / (sqrt_2 - 1.0))
        .floor() as i32;
    if radius > max_radius {
        eprintln!("Warning: WINDOW_CORNER_RADIUS ({radius}) is too big for the border, using {max_radius} instead");
        return max_radius;
    }
    radius
}

/// Draws one list divider gap (the hatched line inside the divider's inset, on a transparent background) into a small
/// separate buffer and returns its pixels, so a divider can be drawn later by copying instead of hatching again
/// Note: Hatching is relative to the divider's own rectangle, so this looks the same wherever it's copied to
fn build_divider_strip(gap_w: i32) -> Vec<u8> {
    let gap_wh = (gap_w, sconf::LIST_DIVIDER_THICKNESS);
    let mut strip_pixels = vec![0; (gap_wh.0 * gap_wh.1) as usize * BYTES_PER_PIXEL]; // Starts out transparent
    let div_rect = Rect::new((0, 0), gap_wh).inset_xy(sconf::LIST_DIVIDER_INSET_X, 0);
    draw_hatched_pattern(&mut strip_pixels, gap_wh, div_rect, 5, 3, sconf::LIST_DIVIDER_BGRA);
    strip_pixels
}

impl Renderer {
    /// `bg_buffer` covers the whole window, `overlay_buffer` just the part inside the border (see `Layout::overlay`)
    /// and `highlight_buffer` is one selected row (see `Layout::highlight_size`), which is filled in here. So is
    /// `caret_buffer` (see `Layout::caret_size`)
    pub fn new(
        bg_buffer: PixelBuffer,
        overlay_buffer: PixelBuffer,
        mut highlight_buffer: PixelBuffer,
        mut caret_buffer: PixelBuffer,
        layout: Layout,
    ) -> Self {
        highlight_buffer.fill_rect(highlight_buffer.get_rect(), sconf::LIST_SELECTED_BG_BGRA);
        caret_buffer.fill_rect(caret_buffer.get_rect(), sconf::CARET_BGRA);

        // Text drawers (the glyph cache file is only written if the set of sizes changed)
        let fonts = TextFonts::new_embedded();
        let input_text = fonts.make_drawer(sconf::INPUT_FONT_SIZE);
        let footer_text = fonts.make_drawer(sconf::FOOTER_FONT_SIZE);
        let list_text = fonts.make_drawer(sconf::LIST_FONT_SIZE_REGULAR);
        let list_text_small = fonts.make_drawer(sconf::LIST_FONT_SIZE_SMALL);
        fonts.save_glyph_cache(&[&input_text, &footer_text, &list_text, &list_text_small]);

        let corner_radius = get_valid_corner_radius(layout.size);

        Self {
            bg_buffer,
            overlay_buffer,
            input_text,
            footer_text,
            list_text,
            list_text_small,
            layout,
            icon_loader: IconLoader::new(sconf::ICON_SIZE),
            scratch_string: String::with_capacity(64),
            list_div_pixels: Vec::new(),
            query_slot: InkSlot::default(),
            footer_l_slot: InkSlot::default(),
            footer_r_slot: InkSlot::default(),
            row_ink_slots: vec![Default::default(); sconf::NUM_ROWS],
            damage_rects: Vec::with_capacity(8),
            is_full_damage: false,
            bg_damage_rects: Vec::with_capacity(8),
            is_bg_drawn: false,
            highlight_xy: None,
            caret_xy: None,
            drawn_query: None,
            is_focused: false,
            corner_radius,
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

    /// The first pixel (in window coordinates) of the overlay layer that differs from `old_pixels` (a copy of its
    /// pixels from earlier) without being inside the damage, if there is one
    /// Note: This is the dangerous failure mode of damage tracking (changed pixels that never reach the screen)
    #[cfg(test)]
    pub fn find_undamaged_change(&self, old_pixels: &[u8]) -> Option<(i32, i32)> {
        let buffer_rect = self.overlay_buffer.get_rect();
        let row_len = buffer_rect.w as usize * BYTES_PER_PIXEL;
        let new_rows = self.overlay_buffer.pixels.chunks_exact(row_len);
        for (row_idx, (old_row, new_row)) in old_pixels.chunks_exact(row_len).zip(new_rows).enumerate() {
            // Note: Whole unchanged rows are skipped with a fast compare, since nearly everything is unchanged
            if old_row == new_row {
                continue;
            }
            let pixel_pairs = old_row
                .chunks_exact(BYTES_PER_PIXEL)
                .zip(new_row.chunks_exact(BYTES_PER_PIXEL));
            for (col_idx, (old_px, new_px)) in pixel_pairs.enumerate() {
                let xy = (buffer_rect.x + col_idx as i32, buffer_rect.y + row_idx as i32);
                if old_px != new_px && !self.damage_rects.iter().any(|rect| rect.contains_xy(xy)) {
                    return Some(xy);
                }
            }
        }
        None
    }

    /// Marks a part of the overlay layer as changed (in window coordinates), so the compositor knows to re-read it on
    /// the next present
    /// Note: Pixels written without being damaged may not show up on screen. Over-damaging is always safe
    /// Rects that lie inside one that's already damaged are skipped (e.g. a row's text after its whole list area)
    pub fn add_damage(&mut self, rect: Rect) {
        if !self.is_full_damage && !self.damage_rects.iter().any(|damaged| damaged.contains_rect(rect)) {
            self.damage_rects.push(rect);
        }
    }

    /// Like `add_damage`, but does nothing for None (e.g. the area a text slot reports when it drew & cleared nothing)
    pub fn add_damage_opt(&mut self, rect: Option<Rect>) {
        if let Some(rect) = rect {
            self.add_damage(rect);
        }
    }

    /// Marks the whole overlay layer as changed (replacing any smaller rects, which it covers)
    pub fn add_full_damage(&mut self) {
        self.damage_rects.clear();
        self.damage_rects.push(self.overlay_buffer.get_rect());
        self.is_full_damage = true;
    }

    /// Marks a part of the background layer as changed (in window coordinates)
    fn add_bg_damage(&mut self, rect: Rect) {
        self.bg_damage_rects.push(rect);
    }

    /// The parts of the overlay layer changed since the last `clear_damage`
    pub fn get_damage_rects(&self) -> &[Rect] {
        &self.damage_rects
    }

    /// The parts of the background layer changed since the last `clear_damage`
    pub fn get_bg_damage_rects(&self) -> &[Rect] {
        &self.bg_damage_rects
    }

    /// Forgets the recorded damage (call once it's been handed to the compositor)
    pub fn clear_damage(&mut self) {
        self.damage_rects.clear();
        self.is_full_damage = false;
        self.bg_damage_rects.clear();
    }

    /// Clears the overlay layer for a full redraw. The background underneath is drawn too the first time (and
    /// is otherwise left alone, apart from the border's focus color if that changed)
    /// Note: The input box is left for `draw_query_area`, since it depends on the mode & user input
    pub fn draw_shared_background(&mut self, is_focused: bool) {
        // Note: The very first draw skips the clear, since the buffer starts out transparent
        if self.is_bg_drawn {
            self.overlay_buffer.clear_rect(self.overlay_buffer.get_rect());
        }
        self.add_full_damage();
        self.query_slot.forget();
        self.footer_l_slot.forget();
        self.footer_r_slot.forget();
        self.forget_all_row_ink();

        if !self.is_bg_drawn {
            self.draw_static_background(is_focused);
        } else if is_focused != self.is_focused {
            self.draw_focus_border(is_focused);
        }
    }

    /// Draws everything in the background layer, which looks the same in every mode: the window background, the
    /// dividers, the input & footer bands and the border (with the rounded corners last, so they cover the bands)
    fn draw_static_background(&mut self, is_focused: bool) {
        self.bg_buffer.fill(sconf::WINDOW_BG_BGRA);
        self.bg_damage_rects.clear();
        self.add_bg_damage(self.bg_buffer.get_rect());

        self.bg_buffer.fill_rect(self.layout.input, sconf::INPUT_BG_BGRA);
        self.bg_buffer.fill_rect(self.layout.top_divider, sconf::DIVIDER_BGRA);
        self.bg_buffer.fill_rect(self.layout.bot_divider, sconf::DIVIDER_BGRA);
        self.bg_buffer.fill_rect(self.layout.footer, sconf::FOOTER_BG_BGRA);

        // Draw outer-mose (double) border
        let border_thickness = get_total_border_thickness();
        self.bg_buffer.draw_border(border_thickness, sconf::BORDER_BG_BGRA);
        self.draw_focus_border(is_focused);
        self.is_bg_drawn = true;
    }

    /// Draws the window's rounded corners (transparent outside the curve, with the border's rings along it)
    /// Note: Doesn't record damage (callers do). Later draws of the input box & footer are not clipped to the curve,
    /// which is why the radius is limited (see `get_valid_corner_radius`). Does nothing if the radius is 0
    fn draw_corners(&mut self) {
        let radius = self.corner_radius;
        if radius == 0 {
            return;
        }
        let bg_thickness = sconf::BORDER_BG_THICKNESS as i32;
        let focus_thickness = sconf::BORDER_FOCUS_WIDTH as i32;
        let bg_ring = (bg_thickness, sconf::BORDER_BG_BGRA);
        let rings = [bg_ring, (focus_thickness, self.get_focus_border_color()), bg_ring];

        // Note: Without a focus ring, the border is just the one background ring
        let used_rings = if focus_thickness > 0 { &rings[..] } else { &rings[..1] };
        self.bg_buffer.draw_rounded_corners(radius, used_rings);
    }

    fn get_focus_border_color(&self) -> [u8; 4] {
        if self.is_focused {
            sconf::BORDER_FG_FOCUSED_BGRA
        } else {
            sconf::BORDER_FG_UNFOCUSED_BGRA
        }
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
        // Text box: a full-width band of rows near the top. Its background is part of the static background, so this
        // just clears whatever was drawn over it
        self.overlay_buffer.clear_rect(self.layout.input);
        self.add_damage(self.layout.input);
        self.query_slot.forget(); // The band's clear covered whatever it drew

        // Draw indicator icon for current mode (next to query input)
        let icon_rect = self.layout.input_regions.icon;
        match mode_indicator {
            ModeIndicator::Glyph(glyph_str) => {
                self.input_text.draw_text_center(
                    &mut self.overlay_buffer,
                    glyph_str,
                    icon_rect,
                    sconf::MODE_INDICATOR_BGR,
                );
            }
            ModeIndicator::Icon { pixels, size_px, tint_bgr } => {
                let icon_x = icon_rect.x + (icon_rect.w - size_px) / 2;
                let icon_y = icon_rect.y + (icon_rect.h - size_px) / 2;
                self.overlay_buffer
                    .draw_icon_tinted(pixels, size_px, (icon_x, icon_y), tint_bgr);
            }
        }

        // Draw the text & place the caret, then the badge
        self.draw_query_text(user_input, placeholder_str);
        self.update_query_caret(user_input);
        self.draw_query_badge(input_badge);
    }

    /// The byte index in the query `text` where the caret goes for a click at screen x-coord `click_x`
    pub fn get_query_caret_idx_at(&mut self, text: &str, click_x: i32) -> usize {
        let query_txt_rect = self.layout.input_regions.text;
        self.input_text
            .get_char_boundary_at_x(text, (click_x - query_txt_rect.x) as f32)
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
        // The badge has its own slot, so it's re-drawn on its own
        let badge_str = input_badge.map(|badge| badge.text_str);
        let last = self.drawn_query.as_ref();
        if last.is_none_or(|last| last.badge_str != badge_str) {
            self.draw_query_badge(input_badge);
        }

        // The caret is its own layer, so moving it never needs the text to be re-drawn
        self.update_query_caret(user_input);
        let last = self.drawn_query.as_ref();
        if last.is_some_and(|last| last.text == user_input.as_str()) {
            return;
        }
        self.draw_query_text(user_input, placeholder_str);
    }

    /// Moves the caret layer to where `user_input`'s cursor is (hiding it if that's past the text region's right edge)
    fn update_query_caret(&mut self, user_input: &UserTextInput) {
        let text_rect = self.layout.input_regions.text;
        let caret_x = self.input_text.caret_x(text_rect, user_input.before_cursor());
        let caret_y = self.layout.input.y + (self.layout.input.h - self.layout.caret_size.1) / 2;
        self.caret_xy = (caret_x < text_rect.right() && !dbgconf::HIDE_QUERY_CARET).then_some((caret_x, caret_y));
    }

    /// Replaces the drawn query text (or placeholder) and caret, clipped to the text region, and remembers what is
    /// now shown so `update_query_text` can tell if it changed
    fn draw_query_text(&mut self, user_input: &UserTextInput, placeholder_str: &str) {
        let (text, txt_color) = if user_input.is_empty() {
            (placeholder_str, sconf::PLACEHOLDER_TXT_BGR)
        } else {
            (user_input.as_str(), sconf::QUERY_TXT_BGR)
        };

        let query_txt_rect = self.layout.input_regions.text;
        let changed_rect = self.query_slot.redraw(&mut self.overlay_buffer, |buffer| {
            self.input_text
                .draw_text(buffer, text, query_txt_rect, txt_color, Overflow::ClipToRect)
        });
        self.add_damage_opt(changed_rect);

        let drawn = self.drawn_query.get_or_insert_with(Default::default);
        drawn.text.clear();
        drawn.text.push_str(user_input.as_str());
    }

    /// Clears the badge slot and draws `input_badge` in it (if any): a box filling the slot's width, vertically
    /// centered in the input row, with its text centered. Remembers what is now shown
    fn draw_query_badge(&mut self, input_badge: Option<InputBadge>) {
        let slot_rect = self.layout.input_regions.badge;
        self.overlay_buffer.clear_rect(slot_rect);
        self.add_damage(slot_rect);

        if let Some(badge) = input_badge {
            let badge_rect = Rect {
                y: slot_rect.y + (slot_rect.h - sconf::INPUT_BADGE_HEIGHT) / 2,
                h: sconf::INPUT_BADGE_HEIGHT,
                ..slot_rect
            };
            self.overlay_buffer.fill_rect(badge_rect, badge.bg_color_bgra);
            self.footer_text.draw_text_center(
                &mut self.overlay_buffer,
                badge.text_str,
                badge_rect,
                badge.txt_color_bgr,
            );
        }

        let drawn = self.drawn_query.get_or_insert_with(Default::default);
        drawn.badge_str = input_badge.map(|badge| badge.text_str);
    }

    /// Draws the inset outline whose color follows window focus (on top of the outer border background)
    /// Note: Only touches the outline's own pixels, so it can be re-drawn alone when focus changes
    pub fn draw_focus_border(&mut self, is_focused: bool) {
        self.is_focused = is_focused;
        if sconf::BORDER_FOCUS_WIDTH == 0 {
            self.draw_corners();
            return;
        }
        let border_color = self.get_focus_border_color();
        let focus_width = sconf::BORDER_FOCUS_WIDTH as i32;
        let (disp_w, disp_h) = self.layout.size;
        let fg_inset = ((get_total_border_thickness() - focus_width) / 2).max(0);
        let border_inset_rect = Rect {
            x: fg_inset,
            y: fg_inset,
            w: disp_w - 2 * fg_inset,
            h: disp_h - 2 * fg_inset,
        };

        // Note: Damaged as the outline's 4 strips, since the area inside it is unchanged
        for strip in border_inset_rect.get_outline_strips(focus_width) {
            self.bg_buffer.fill_rect(strip, border_color);
            self.add_bg_damage(strip);
        }

        // The corners' arcs include part of the outline, so draw them over the strips (and damage them too)
        let radius = self.corner_radius;
        if radius > 0 {
            self.draw_corners();
            for corner_x in [0, disp_w - radius] {
                for corner_y in [0, disp_h - radius] {
                    self.add_bg_damage(Rect::new((corner_x, corner_y), (radius, radius)));
                }
            }
        }
    }

    /// Where the selection highlight's top-left should be in the window, or None if there's no selected row
    /// Where the text caret's top-left should be in the window, or None if it's not shown
    pub fn get_caret_xy(&self) -> Option<(i32, i32)> {
        self.caret_xy
    }

    pub fn get_highlight_xy(&self) -> Option<(i32, i32)> {
        self.highlight_xy
    }

    /// Prepares the background of a single list entry: clears it to transparent, and for the selected row also moves
    /// the highlight (a separate layer, drawn under this one) to it
    /// Note: The highlight also covers the dividers above & below the row, so those are cleared too. De-selecting a
    /// row means re-drawing them with `redraw_list_gap`
    pub fn draw_list_row_background(&mut self, row_rect: Rect, is_selected: bool) {
        self.overlay_buffer.clear_rect(row_rect);
        self.update_list_row_highlight(row_rect, is_selected);
    }

    /// Updates the selection highlight for a row whose selection state is now `is_selected`, without touching the
    /// row's own pixels: a selected row gets the highlight moved to it (and the dividers on both sides cleared, as
    /// it covers them), while a de-selected row that had it leaves no row highlighted (until another is)
    /// Note: A de-selected row's dividers need re-drawing with `redraw_list_gap`
    pub fn update_list_row_highlight(&mut self, row_rect: Rect, is_selected: bool) {
        let div_thickness = sconf::LIST_DIVIDER_THICKNESS;
        if is_selected && sconf::DRAW_SELECTION_HIGHLIGHT {
            self.overlay_buffer
                .clear_rect(Rect { y: row_rect.y - div_thickness, h: div_thickness, ..row_rect });
            self.overlay_buffer
                .clear_rect(Rect { y: row_rect.bottom(), h: div_thickness, ..row_rect });
            self.highlight_xy = Some((row_rect.x, row_rect.y - div_thickness));
        } else if self.highlight_xy.is_some_and(|(_, y)| y + div_thickness == row_rect.y) {
            self.highlight_xy = None;
        }
    }

    /// Draws the dividers between the first `num_rows` rows (and below the last one, if there's space)
    /// Note: Draw these before the rows, so the rows can clear the dividers around the selected one
    pub fn draw_list_dividers(&mut self, regions: &ContentRegions, num_rows: usize) {
        for gap_idx in 1..=num_rows {
            if self.has_list_divider(regions, gap_idx) {
                self.copy_list_divider(regions, gap_idx);
            }
        }
    }

    /// Re-draws the gap above row `gap_idx` from scratch: its divider if it has one, otherwise nothing (cleared)
    /// This is for gaps that a selection highlight was drawn over
    pub fn redraw_list_gap(&mut self, regions: &ContentRegions, gap_idx: usize, num_rows: usize) {
        if (1..=num_rows).contains(&gap_idx) && self.has_list_divider(regions, gap_idx) {
            self.copy_list_divider(regions, gap_idx);
        } else {
            self.overlay_buffer.clear_rect(regions.get_list_gap_rect(gap_idx));
        }
    }

    /// Whether the gap above row `gap_idx` should hold a divider line (there's space, e.g. it's not past the list's
    /// end)
    fn has_list_divider(&self, regions: &ContentRegions, gap_idx: usize) -> bool {
        let draw_region_bot_y = self.layout.content.bottom() - sconf::LIST_INSET_Y - sconf::LIST_DIVIDER_THICKNESS;
        regions.get_list_row_rect(gap_idx - 1).bottom() < draw_region_bot_y
    }

    /// Copies the pre-drawn divider (including the transparent space around its line) over the gap above row `gap_idx`
    fn copy_list_divider(&mut self, regions: &ContentRegions, gap_idx: usize) {
        let gap_rect = regions.get_list_gap_rect(gap_idx);
        let expected_len = (gap_rect.w * gap_rect.h) as usize * BYTES_PER_PIXEL;
        if self.list_div_pixels.len() != expected_len {
            self.list_div_pixels = build_divider_strip(gap_rect.w);
        }
        self.overlay_buffer
            .copy_pixels_in(&self.list_div_pixels, gap_rect.w, (gap_rect.x, gap_rect.y));
    }

    /// Clears everything under the header (the list's rows, dividers and insets) back to the window background
    pub fn clear_list_area(&mut self, regions: &ContentRegions) {
        let list_area = self.get_list_area_rect(regions);
        self.overlay_buffer.clear_rect(list_area);
        self.add_damage(list_area);
        self.highlight_xy = None; // The rows that follow set it again if one is selected
        self.forget_all_row_ink();
    }

    /// Marks the text remembered for the row in visible slot `slot` as changed (for when it's about to be cleared)
    pub fn damage_row_ink(&mut self, slot: usize) {
        for part in 0..NUM_ROW_INK_PARTS {
            self.add_damage_opt(self.row_ink_slots[slot][part].get_ink_rect());
        }
    }

    /// Forgets the text remembered for the row in visible slot `slot`, for when its pixels were cleared some other way
    pub fn forget_row_ink(&mut self, slot: usize) {
        self.row_ink_slots[slot] = Default::default();
    }

    /// Forgets the text remembered for every row (e.g. after the whole list area was cleared)
    pub fn forget_all_row_ink(&mut self) {
        self.row_ink_slots.fill(Default::default());
    }

    /// Makes the row in slot `to_slot` look like the one in `from_slot`, by copying only the ink of each tracked
    /// part of it (and clearing the ink the old row had), then moving the tracked parts over. Damages just those rects
    /// Note: Everything a row draws must be in its slots, or it's left behind (see `NUM_ROW_TEXT_PARTS`)
    pub fn copy_row_content(&mut self, regions: &ContentRegions, from_slot: usize, to_slot: usize) {
        let dy = regions.get_list_row_rect(to_slot).y - regions.get_list_row_rect(from_slot).y;

        // Clear the destination's old content, then copy over the source's
        for part in 0..NUM_ROW_INK_PARTS {
            if let Some(old_ink) = self.row_ink_slots[to_slot][part].get_ink_rect() {
                self.overlay_buffer.clear_rect(old_ink);
                self.add_damage(old_ink);
            }
        }
        for part in 0..NUM_ROW_INK_PARTS {
            if let Some(ink) = self.row_ink_slots[from_slot][part].get_ink_rect() {
                self.overlay_buffer
                    .copy_rect_rows(ink.x, ink.w, ink.h, ink.y, ink.y + dy);
                self.add_damage(Rect { y: ink.y + dy, ..ink });
            }
        }
        self.move_row_ink(regions, from_slot, to_slot);
    }

    /// Moves the text remembered for the row in slot `from_slot` over to slot `to_slot`, for when the row's pixels
    /// were copied there
    pub fn move_row_ink(&mut self, regions: &ContentRegions, from_slot: usize, to_slot: usize) {
        let dy = regions.get_list_row_rect(to_slot).y - regions.get_list_row_rect(from_slot).y;
        self.row_ink_slots[to_slot] = self.row_ink_slots[from_slot].map(|text_slot| text_slot.get_shifted_y(dy));
    }

    /// Marks just the gaps above & below the row in visible slot `slot` as changed (for when a selection highlight
    /// moved onto or off the row, but its own pixels weren't touched). Nothing changes there if there's no highlight
    pub fn add_list_gaps_damage(&mut self, regions: &ContentRegions, slot: usize) {
        if sconf::DRAW_SELECTION_HIGHLIGHT {
            self.add_damage(regions.get_list_gap_rect(slot));
            self.add_damage(regions.get_list_gap_rect(slot + 1));
        }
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

    /// Clears the footer's text (just the pixels it drew) back to the plain background, ready for new footer text
    /// Note: Does nothing if no footer text is drawn. The diagnostic area isn't covered by this (see
    /// `draw_footer_stat`)
    pub fn clear_footer(&mut self) {
        let cleared_rect = self.footer_l_slot.clear(&mut self.overlay_buffer);
        self.add_damage_opt(cleared_rect);
    }

    /// Helper used to draw text into the footer (replacing any footer text drawn before)
    pub fn draw_footer_text(&mut self, text: &str, color_bgr: [u8; 3], overflow: Overflow) {
        let footer_rect = self.layout.footer_left;
        let changed_rect = self.footer_l_slot.redraw(&mut self.overlay_buffer, |buffer| {
            self.footer_text
                .draw_text(buffer, text, footer_rect, color_bgr, overflow)
        });
        self.add_damage_opt(changed_rect);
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

    /// Draws the configured stat in the footer's diagnostic area: the time since `stat_start`, or the selected row
    /// number out of `total_rows` (`selected_idx` is 0-based; no selection shows 0).
    /// Note: The previous value is cleared first, so this can be re-drawn alone over an older value
    pub fn draw_footer_stat(&mut self, stat_start: Instant, selected_idx: Option<usize>, total_rows: usize) {
        use imports::config::debug::{FOOTER_STAT, FooterStat};
        if FOOTER_STAT != FooterStat::Off {
            self.scratch_string.clear();
            if FOOTER_STAT == FooterStat::ItemCount {
                // Note: Some modes leave row 0 "selected" on an empty list, so an index past the end isn't a row
                let row_num = selected_idx.filter(|&idx| idx < total_rows).map_or(0, |idx| idx + 1);
                let _ = write!(&mut self.scratch_string, "{row_num}/{total_rows}");
            } else {
                let _ = write!(&mut self.scratch_string, "{}us", stat_start.elapsed().as_micros());
            }
            let stat_rect = self.layout.footer_right;
            let changed_rect = self.footer_r_slot.redraw(&mut self.overlay_buffer, |buffer| {
                self.footer_text.draw_text_right(
                    buffer,
                    &self.scratch_string,
                    stat_rect,
                    sconf::DIM_TXT_BGR,
                    Overflow::Clip,
                )
            });
            self.add_damage_opt(changed_rect);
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
        if super::get_valid_corner_radius(Layout::new().size) == 0 {
            return;
        }
        let mut renderer = make_renderer();
        renderer.draw_shared_background(true);
        let user_input = UserTextInput::new();
        let (w, h) = renderer.layout.size;
        let pixel_at = |renderer: &Renderer, x: i32, y: i32| -> [u8; BYTES_PER_PIXEL] {
            let offset = ((y * w + x) as usize) * BYTES_PER_PIXEL;
            renderer.bg_buffer.pixels[offset..offset + BYTES_PER_PIXEL]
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
            let r = renderer.corner_radius;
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
        renderer.draw_corners();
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
        if sconf::BORDER_FOCUS_WIDTH > 0 && renderer.corner_radius > sconf::BORDER_FOCUS_WIDTH as i32 {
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
            let pixels_before = partial.overlay_buffer.pixels.to_vec();
            partial.clear_damage();
            partial.update_query_text(&input, "type here", badge);

            reference.draw_query_area(&input, mode_indicator, "type here", badge);
            let pixels_after = &partial.overlay_buffer.pixels[..];
            assert!(
                pixels_after == &reference.overlay_buffer.pixels[..],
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
                partial.find_undamaged_change(&pixels_before),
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
