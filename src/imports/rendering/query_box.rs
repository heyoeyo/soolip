use crate::imports;
use imports::config::{debug as dbgconf, shared as sconf};
use imports::layout::{Layout, Rect};
use imports::rendering::overlay::OverlayLayer;
use imports::rendering::text_drawing::TextDrawing;
use imports::text_rendering::{InkSlot, Overflow};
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

/// What the input box's text area currently shows (empty text means the placeholder is shown)
#[derive(Default)]
struct DrawnQuery {
    text: String,
    badge_str: Option<&'static str>,
}

/// The input box at the top: the mode indicator, the query text (or placeholder), the badge and the caret. It's drawn
/// into the overlay, except the caret, which is a separate layer that's filled once and then only moved
pub struct QueryBox {
    query_slot: InkSlot,             // Where the query text (or placeholder) is drawn
    caret_xy: Option<(i32, i32)>,    // Where the caret layer goes (None when it's hidden). It's never redrawn
    drawn_query: Option<DrawnQuery>, // None until the input box is first drawn
}

impl QueryBox {
    pub fn new() -> Self {
        Self {
            query_slot: InkSlot::default(),
            caret_xy: None,
            drawn_query: None,
        }
    }

    /// Forgets what was drawn (call when the overlay was cleared underneath it)
    pub fn forget(&mut self) {
        self.query_slot.forget();
    }

    /// Where the text caret's top-left should be in the window, or None if it's not shown
    pub fn get_caret_xy(&self) -> Option<(i32, i32)> {
        self.caret_xy
    }

    /// Draws the input box (background, mode indicator, query text or placeholder, caret and badge)
    /// Note: Only touches pixels inside the input box, so it can be re-drawn alone (e.g. when the caret moves)
    pub fn draw(
        &mut self,
        overlay: &mut OverlayLayer,
        text: &mut TextDrawing,
        layout: &Layout,
        user_input: &UserTextInput,
        mode_indicator: ModeIndicator<'_>,
        placeholder_str: &str,
        input_badge: Option<InputBadge>,
    ) {
        // Text box: a full-width band of rows near the top. Its background is part of the static background, so this
        // just clears whatever was drawn over it
        overlay.buffer.clear_rect(layout.input);
        overlay.add_damage(layout.input);
        self.query_slot.forget(); // The band's clear covered whatever it drew

        // Draw indicator icon for current mode (next to query input)
        let icon_rect = layout.input_regions.icon;
        match mode_indicator {
            ModeIndicator::Glyph(glyph_str) => {
                text.large.draw_text_center(
                    &mut overlay.buffer,
                    glyph_str,
                    icon_rect,
                    sconf::MODE_INDICATOR_BGR,
                    Overflow::Clip,
                );
            }
            ModeIndicator::Icon { pixels, size_px, tint_bgr } => {
                overlay.buffer.draw_icon_tinted(pixels, size_px, icon_rect, tint_bgr);
            }
        }

        // Draw the text & place the caret, then the badge
        self.draw_text(overlay, text, layout, user_input, placeholder_str);
        self.update_caret(text, layout, user_input);
        self.draw_badge(overlay, text, layout, input_badge);
    }

    /// The byte index in the query `query_str` where the caret goes for a click at screen x-coord `click_x`
    pub fn get_caret_idx_at(&self, text: &mut TextDrawing, layout: &Layout, query_str: &str, click_x: i32) -> usize {
        let query_txt_rect = layout.input_regions.text;
        text.large
            .get_char_boundary_at_x(query_str, (click_x - query_txt_rect.x) as f32)
    }

    /// Re-draws the query text (or placeholder) and caret if they changed since the last `draw` or `update_text`, and
    /// the badge if that changed. The mode indicator is left as it is.
    /// Note: Needs the mode indicator to be unchanged since the last `draw`
    pub fn update_text(
        &mut self,
        overlay: &mut OverlayLayer,
        text: &mut TextDrawing,
        layout: &Layout,
        user_input: &UserTextInput,
        placeholder_str: &str,
        input_badge: Option<InputBadge>,
    ) {
        // The badge has its own slot, so it's re-drawn on its own
        let badge_str = input_badge.map(|badge| badge.text_str);
        let last = self.drawn_query.as_ref();
        if last.is_none_or(|last| last.badge_str != badge_str) {
            self.draw_badge(overlay, text, layout, input_badge);
        }

        // The caret is its own layer, so moving it never needs the text to be re-drawn
        self.update_caret(text, layout, user_input);
        let last = self.drawn_query.as_ref();
        if last.is_some_and(|last| last.text == user_input.as_str()) {
            return;
        }
        self.draw_text(overlay, text, layout, user_input, placeholder_str);
    }

    /// Moves the caret layer to where `user_input`'s cursor is (hiding it if that's past the text region's right edge)
    fn update_caret(&mut self, text: &mut TextDrawing, layout: &Layout, user_input: &UserTextInput) {
        let text_rect = layout.input_regions.text;
        let caret_x = text.large.caret_x(text_rect, user_input.before_cursor());
        let caret_y = layout.input.y + (layout.input.h - layout.caret_size.1) / 2;
        self.caret_xy = (caret_x < text_rect.right() && !dbgconf::HIDE_QUERY_CARET).then_some((caret_x, caret_y));
    }

    /// Replaces the drawn query text (or placeholder), clipped to the text region, and remembers what is now shown so
    /// `update_text` can tell if it changed
    fn draw_text(
        &mut self,
        overlay: &mut OverlayLayer,
        text: &mut TextDrawing,
        layout: &Layout,
        user_input: &UserTextInput,
        placeholder_str: &str,
    ) {
        let (shown_str, txt_color) = if user_input.is_empty() {
            (placeholder_str, sconf::PLACEHOLDER_TXT_BGR)
        } else {
            (user_input.as_str(), sconf::QUERY_TXT_BGR)
        };

        let query_txt_rect = layout.input_regions.text;
        let changed_rect = self.query_slot.redraw(&mut overlay.buffer, |buffer| {
            text.large
                .draw_text(buffer, shown_str, query_txt_rect, txt_color, Overflow::ClipToRect)
        });
        overlay.add_damage_opt(changed_rect);

        let drawn = self.drawn_query.get_or_insert_with(Default::default);
        drawn.text.clear();
        drawn.text.push_str(user_input.as_str());
    }

    /// Clears the badge's slot and draws `input_badge` in it (if any). The badge is as wide as its text plus padding,
    /// aligned to the slot's right edge, and text that doesn't fit the slot is clipped. Remembers what is now shown.
    /// Note: Every badge fits inside the same slot, so only that slot needs clearing & damaging
    fn draw_badge(
        &mut self,
        overlay: &mut OverlayLayer,
        text: &mut TextDrawing,
        layout: &Layout,
        input_badge: Option<InputBadge>,
    ) {
        let slot_rect = layout.input_regions.badge_box;
        overlay.buffer.clear_rect(slot_rect);
        overlay.add_damage(slot_rect);

        if let Some(badge) = input_badge {
            let text_w = text.extra_small.text_width(badge.text_str).ceil() as i32;
            let badge_w = (text_w + 2 * sconf::INPUT_BADGE_PAD_X).min(slot_rect.w);
            let badge_rect = Rect { x: slot_rect.right() - badge_w, w: badge_w, ..slot_rect };
            let txt_rect = Rect {
                x: badge_rect.x + sconf::INPUT_BADGE_PAD_X,
                w: (badge_w - 2 * sconf::INPUT_BADGE_PAD_X).max(0),
                ..badge_rect
            };
            overlay.buffer.fill_rect(badge_rect, badge.bg_color_bgra);
            text.extra_small.draw_text(
                &mut overlay.buffer,
                badge.text_str,
                txt_rect,
                badge.txt_color_bgr,
                Overflow::ClipToRect,
            );
        }

        let drawn = self.drawn_query.get_or_insert_with(Default::default);
        drawn.badge_str = input_badge.map(|badge| badge.text_str);
    }
}
