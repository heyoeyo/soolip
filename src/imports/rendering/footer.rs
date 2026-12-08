use std::fmt::Write;
use std::time::Instant;

use crate::imports;
use imports::config::shared as sconf;
use imports::layout::Layout;
use imports::rendering::overlay::OverlayLayer;
use imports::rendering::text_drawing::TextDrawing;
use imports::text_rendering::{InkSlot, Overflow};

/// The band at the bottom: a main (left) area a mode can put a note in, and a right-hand diagnostic area for a stat
pub struct Footer {
    left_slot: InkSlot,     // The main (left) area of the footer where text is drawn
    right_slot: InkSlot,    // The right side of the footer where stats are drawn
    scratch_string: String, // Re-used for the stat text built on every draw, to avoid re-allocating
}

impl Footer {
    pub fn new() -> Self {
        Self {
            left_slot: InkSlot::default(),
            right_slot: InkSlot::default(),
            scratch_string: String::with_capacity(64),
        }
    }

    /// Forgets what was drawn (call when the overlay was cleared underneath it)
    pub fn forget(&mut self) {
        self.left_slot.forget();
        self.right_slot.forget();
    }

    /// Clears the footer's text (just the pixels it drew) back to the plain background, ready for new footer text
    /// Note: Does nothing if no footer text is drawn. The diagnostic area isn't covered by this (see `draw_stat`)
    pub fn clear(&mut self, overlay: &mut OverlayLayer) {
        let cleared_rect = self.left_slot.clear(&mut overlay.buffer);
        overlay.add_damage_opt(cleared_rect);
    }

    /// Draws text into the footer (replacing any footer text drawn before)
    pub fn draw_text(
        &mut self,
        overlay: &mut OverlayLayer,
        text_drawing: &mut TextDrawing,
        layout: &Layout,
        text: &str,
        color_bgr: [u8; 3],
        overflow: Overflow,
    ) {
        let footer_rect = layout.footer_left;
        let changed_rect = self.left_slot.redraw(&mut overlay.buffer, |buffer| {
            text_drawing
                .extra_small
                .draw_text(buffer, text, footer_rect, color_bgr, overflow)
        });
        overlay.add_damage_opt(changed_rect);
    }

    /// Draws the configured stat in the footer's diagnostic area: the time since `stat_start`, or the selected row
    /// number out of `total_rows` (`selected_idx` is 0-based; no selection shows 0).
    /// Note: The previous value is cleared first, so this can be re-drawn alone over an older value
    pub fn draw_stat(
        &mut self,
        overlay: &mut OverlayLayer,
        text_drawing: &mut TextDrawing,
        layout: &Layout,
        stat_start: Instant,
        selected_idx: Option<usize>,
        total_rows: usize,
    ) {
        use imports::config::debug::{FOOTER_STAT, FooterStat};
        if FOOTER_STAT == FooterStat::Off {
            return;
        }
        self.scratch_string.clear();
        if FOOTER_STAT == FooterStat::ItemCount {
            // Note: Some modes leave row 0 "selected" on an empty list, so an index past the end isn't a row
            let row_num = selected_idx.filter(|&idx| idx < total_rows).map_or(0, |idx| idx + 1);
            let _ = write!(&mut self.scratch_string, "{row_num}/{total_rows}");
        } else {
            let _ = write!(&mut self.scratch_string, "{}us", stat_start.elapsed().as_micros());
        }
        let stat_rect = layout.footer_right;
        let changed_rect = self.right_slot.redraw(&mut overlay.buffer, |buffer| {
            text_drawing.extra_small.draw_text_right(
                buffer,
                &self.scratch_string,
                stat_rect,
                sconf::DIM_TXT_BGR,
                Overflow::Clip,
            )
        });
        overlay.add_damage_opt(changed_rect);
    }
}
