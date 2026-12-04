use crate::imports;
use imports::config::shared as sconf;
use imports::layout::{Layout, Rect, get_total_border_thickness};
use imports::pixel_buffer::PixelBuffer;

/// The window-sized layer under everything else. It holds what never changes (window and band fills, dividers and
/// the border), is drawn once, and is afterwards only touched when the border's focus color changes
pub struct Background {
    buffer: PixelBuffer,
    damage_rects: Vec<Rect>, // Parts of the layer changed since the last present
    is_drawn: bool,          // True once the static background is drawn (it's only redrawn when it changes)
    is_focused: bool,        // Last focus state drawn in the border (needed to re-draw the corners)
    corner_radius: i32,      // The configured radius if it's usable, otherwise 0 (no rounding)
}

/// The configured corner radius if it fits the window, otherwise 0 (with a warning)
/// Note: A radius smaller than the border is fine, the rings just get cut short (the corner is all border)
pub(super) fn get_valid_corner_radius(window_wh: (i32, i32)) -> i32 {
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

impl Background {
    /// `buffer` covers the whole window (`window_wh`). Nothing is drawn until the first `update`
    pub fn new(buffer: PixelBuffer, window_wh: (i32, i32)) -> Self {
        Self {
            buffer,
            damage_rects: Vec::with_capacity(8),
            is_drawn: false,
            is_focused: false,
            corner_radius: get_valid_corner_radius(window_wh),
        }
    }

    pub fn is_drawn(&self) -> bool {
        self.is_drawn
    }

    pub fn get_damage_rects(&self) -> &[Rect] {
        &self.damage_rects
    }

    /// Forgets the recorded damage (call once it's been handed to the compositor)
    pub fn clear_damage(&mut self) {
        self.damage_rects.clear();
    }

    #[cfg(test)]
    pub fn get_buffer(&self) -> &PixelBuffer {
        &self.buffer
    }

    #[cfg(test)]
    pub fn get_corner_radius(&self) -> i32 {
        self.corner_radius
    }

    /// Draws everything the first time, and after that only the border's focus color (and only if it changed)
    pub fn update(&mut self, layout: &Layout, is_focused: bool) {
        if !self.is_drawn {
            self.draw_static(layout, is_focused);
        } else if is_focused != self.is_focused {
            self.draw_focus_border(layout, is_focused);
        }
    }

    /// Draws everything in the layer, which looks the same in every mode: the window background, the dividers, the
    /// input & footer bands and the border (with the rounded corners last, so they cover the bands)
    fn draw_static(&mut self, layout: &Layout, is_focused: bool) {
        self.buffer.fill(sconf::WINDOW_BG_BGRA);
        self.damage_rects.clear();
        self.damage_rects.push(self.buffer.get_rect());

        self.buffer.fill_rect(layout.input, sconf::INPUT_BG_BGRA);
        self.buffer.fill_rect(layout.top_divider, sconf::DIVIDER_BGRA);
        self.buffer.fill_rect(layout.bot_divider, sconf::DIVIDER_BGRA);
        self.buffer.fill_rect(layout.footer, sconf::FOOTER_BG_BGRA);

        // Draw outer-most (double) border
        self.buffer
            .draw_border(get_total_border_thickness(), sconf::BORDER_BG_BGRA);
        self.draw_focus_border(layout, is_focused);
        self.is_drawn = true;
    }

    /// Draws the window's rounded corners (transparent outside the curve, with the border's rings along it)
    /// Note: Doesn't record damage (callers do). Later draws of the input box & footer are not clipped to the curve,
    /// which is why the radius is limited (see `get_valid_corner_radius`). Does nothing if the radius is 0
    pub(super) fn draw_corners(&mut self) {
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
        self.buffer.draw_rounded_corners(radius, used_rings);
    }

    fn get_focus_border_color(&self) -> [u8; 4] {
        if self.is_focused {
            sconf::BORDER_FG_FOCUSED_BGRA
        } else {
            sconf::BORDER_FG_UNFOCUSED_BGRA
        }
    }

    /// Draws the inset outline whose color follows window focus (on top of the outer border background)
    /// Note: Only touches the outline's own pixels, so it can be re-drawn alone when focus changes
    pub fn draw_focus_border(&mut self, layout: &Layout, is_focused: bool) {
        self.is_focused = is_focused;
        if sconf::BORDER_FOCUS_WIDTH == 0 {
            self.draw_corners();
            return;
        }
        let border_color = self.get_focus_border_color();
        let focus_width = sconf::BORDER_FOCUS_WIDTH as i32;
        let (disp_w, disp_h) = layout.size;
        let fg_inset = ((get_total_border_thickness() - focus_width) / 2).max(0);
        let border_inset_rect = Rect {
            x: fg_inset,
            y: fg_inset,
            w: disp_w - 2 * fg_inset,
            h: disp_h - 2 * fg_inset,
        };

        // Note: Damaged as the outline's 4 strips, since the area inside it is unchanged
        for strip in border_inset_rect.get_outline_strips(focus_width) {
            self.buffer.fill_rect(strip, border_color);
            self.damage_rects.push(strip);
        }

        // The corners' arcs include part of the outline, so draw them over the strips (and damage them too)
        let radius = self.corner_radius;
        if radius > 0 {
            self.draw_corners();
            for corner_x in [0, disp_w - radius] {
                for corner_y in [0, disp_h - radius] {
                    self.damage_rects
                        .push(Rect::new((corner_x, corner_y), (radius, radius)));
                }
            }
        }
    }
}
