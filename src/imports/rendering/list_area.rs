use crate::imports;
use imports::config::shared as sconf;
use imports::layout::{ContentRegions, Layout, Rect};
use imports::pixel_buffer::{BYTES_PER_PIXEL, draw_hatched_pattern};
use imports::rendering::overlay::OverlayLayer;
use imports::text_rendering::InkSlot;

/// How many separately tracked pieces of content (text, icons) a list row can have. Modes pick which index is which,
/// e.g. the app name. Everything a row draws must be tracked, since only that is cleared, copied and damaged
pub const NUM_ROW_INK_PARTS: usize = 3;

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

/// The list of rows under the header: the dividers between rows, what each row has drawn (so only that is cleared,
/// copied and damaged) and where the selection highlight is. The rows' own text & icons are drawn by the modes, into
/// the overlay, with `row_ink_slots` tracking it. The highlight is a separate layer that's filled once and then only
/// moved, so all that's kept here is its position
pub struct ListArea {
    pub row_ink_slots: Vec<[InkSlot; NUM_ROW_INK_PARTS]>, // Per visible list row, where each part of its ink is
    divider_pixels: Vec<u8>,                              // Re-used pixels for list entry dividers
    highlight_xy: Option<(i32, i32)>,                     /* Where the highlight layer goes (None if no row is
                                                           * selected) */
}

impl ListArea {
    pub fn new() -> Self {
        Self {
            row_ink_slots: vec![Default::default(); sconf::NUM_ROWS],
            divider_pixels: Vec::new(),
            highlight_xy: None,
        }
    }

    /// Where the selection highlight's top-left should be in the window, or None if there's no selected row
    pub fn get_highlight_xy(&self) -> Option<(i32, i32)> {
        self.highlight_xy
    }

    /// Forgets where the highlight was, so nothing is highlighted until a selected row is drawn
    pub fn clear_highlight(&mut self) {
        self.highlight_xy = None;
    }

    /// Prepares the background of a single list entry: clears it to transparent, and for the selected row also moves
    /// the highlight (a separate layer, drawn under this one) to it
    /// Note: The highlight also covers the dividers above & below the row, so those are cleared too. De-selecting a
    /// row means re-drawing them with `redraw_gap`
    pub fn draw_row_background(&mut self, overlay: &mut OverlayLayer, row_rect: Rect, is_selected: bool) {
        overlay.buffer.clear_rect(row_rect);
        self.update_row_highlight(overlay, row_rect, is_selected);
    }

    /// Updates the selection highlight for a row whose selection state is now `is_selected`, without touching the
    /// row's own pixels: a selected row gets the highlight moved to it (and the dividers on both sides cleared, as
    /// it covers them), while a de-selected row that had it leaves no row highlighted (until another is)
    /// Note: A de-selected row's dividers need re-drawing with `redraw_gap`
    pub fn update_row_highlight(&mut self, overlay: &mut OverlayLayer, row_rect: Rect, is_selected: bool) {
        let div_thickness = sconf::LIST_DIVIDER_THICKNESS;
        if is_selected && sconf::DRAW_SELECTION_HIGHLIGHT {
            overlay
                .buffer
                .clear_rect(Rect { y: row_rect.y - div_thickness, h: div_thickness, ..row_rect });
            overlay
                .buffer
                .clear_rect(Rect { y: row_rect.bottom(), h: div_thickness, ..row_rect });
            self.highlight_xy = Some((row_rect.x, row_rect.y - div_thickness));
        } else if self.highlight_xy.is_some_and(|(_, y)| y + div_thickness == row_rect.y) {
            self.highlight_xy = None;
        }
    }

    /// Draws the dividers between the first `num_rows` rows (and below the last one, if there's space)
    /// Note: Draw these before the rows, so the rows can clear the dividers around the selected one
    pub fn draw_dividers(
        &mut self,
        overlay: &mut OverlayLayer,
        layout: &Layout,
        regions: &ContentRegions,
        num_rows: usize,
    ) {
        for gap_idx in 1..=num_rows {
            if Self::has_divider(layout, regions, gap_idx) {
                self.copy_divider(overlay, regions, gap_idx);
            }
        }
    }

    /// Re-draws the gap above row `gap_idx` from scratch: its divider if it has one, otherwise nothing (cleared)
    /// This is for gaps that a selection highlight was drawn over
    pub fn redraw_gap(
        &mut self,
        overlay: &mut OverlayLayer,
        layout: &Layout,
        regions: &ContentRegions,
        gap_idx: usize,
        num_rows: usize,
    ) {
        if (1..=num_rows).contains(&gap_idx) && Self::has_divider(layout, regions, gap_idx) {
            self.copy_divider(overlay, regions, gap_idx);
        } else {
            overlay.buffer.clear_rect(regions.get_list_gap_rect(gap_idx));
        }
    }

    /// Whether the gap above row `gap_idx` should hold a divider line (there's space, e.g. it's not past the list's
    /// end)
    fn has_divider(layout: &Layout, regions: &ContentRegions, gap_idx: usize) -> bool {
        let draw_region_bot_y = layout.content.bottom() - sconf::LIST_INSET_Y - sconf::LIST_DIVIDER_THICKNESS;
        regions.get_list_row_rect(gap_idx - 1).bottom() < draw_region_bot_y
    }

    /// Copies the pre-drawn divider (including the transparent space around its line) over the gap above row `gap_idx`
    fn copy_divider(&mut self, overlay: &mut OverlayLayer, regions: &ContentRegions, gap_idx: usize) {
        let gap_rect = regions.get_list_gap_rect(gap_idx);
        let expected_len = (gap_rect.w * gap_rect.h) as usize * BYTES_PER_PIXEL;
        if self.divider_pixels.len() != expected_len {
            self.divider_pixels = build_divider_strip(gap_rect.w);
        }
        overlay
            .buffer
            .copy_pixels_in(&self.divider_pixels, gap_rect.w, (gap_rect.x, gap_rect.y));
    }

    /// Clears everything under the header (the list's rows, dividers and insets) back to the window background
    pub fn clear(&mut self, overlay: &mut OverlayLayer, layout: &Layout, regions: &ContentRegions) {
        let list_area_y = regions.header_rect.bottom();
        let list_area = Rect {
            y: list_area_y,
            h: layout.content.bottom() - list_area_y,
            ..layout.content
        };
        overlay.buffer.clear_rect(list_area);
        overlay.add_damage(list_area);
        self.highlight_xy = None; // The rows that follow set it again if one is selected
        self.forget_all_row_ink();
    }

    /// Marks the ink remembered for the row in visible slot `slot` as changed (for when it's about to be cleared)
    pub fn damage_row_ink(&self, overlay: &mut OverlayLayer, slot: usize) {
        for part in 0..NUM_ROW_INK_PARTS {
            overlay.add_damage_opt(self.row_ink_slots[slot][part].get_ink_rect());
        }
    }

    /// Forgets the ink remembered for the row in visible slot `slot`, for when its pixels were cleared some other way
    pub fn forget_row_ink(&mut self, slot: usize) {
        self.row_ink_slots[slot] = Default::default();
    }

    /// Forgets the ink remembered for every row (e.g. after the whole list area was cleared)
    pub fn forget_all_row_ink(&mut self) {
        self.row_ink_slots.fill(Default::default());
    }

    /// Makes the row in slot `to_slot` look like the one in `from_slot`, by copying only the ink of each tracked
    /// part of it (and clearing the ink the old row had), then moving the tracked parts over. Damages just those rects
    /// Note: Everything a row draws must be in its slots, or it's left behind (see `NUM_ROW_INK_PARTS`)
    pub fn copy_row_content(
        &mut self,
        overlay: &mut OverlayLayer,
        regions: &ContentRegions,
        from_slot: usize,
        to_slot: usize,
    ) {
        let dy = regions.get_list_row_rect(to_slot).y - regions.get_list_row_rect(from_slot).y;

        // Clear the destination's old content, then copy over the source's
        for part in 0..NUM_ROW_INK_PARTS {
            if let Some(old_ink) = self.row_ink_slots[to_slot][part].get_ink_rect() {
                overlay.buffer.clear_rect(old_ink);
                overlay.add_damage(old_ink);
            }
        }
        for part in 0..NUM_ROW_INK_PARTS {
            if let Some(ink) = self.row_ink_slots[from_slot][part].get_ink_rect() {
                overlay.buffer.copy_rect_rows(ink.x, ink.w, ink.h, ink.y, ink.y + dy);
                overlay.add_damage(Rect { y: ink.y + dy, ..ink });
            }
        }
        self.move_row_ink(regions, from_slot, to_slot);
    }

    /// Moves the ink remembered for the row in slot `from_slot` over to slot `to_slot`, for when the row's pixels
    /// were copied there
    fn move_row_ink(&mut self, regions: &ContentRegions, from_slot: usize, to_slot: usize) {
        let dy = regions.get_list_row_rect(to_slot).y - regions.get_list_row_rect(from_slot).y;
        self.row_ink_slots[to_slot] = self.row_ink_slots[from_slot].map(|ink_slot| ink_slot.get_shifted_y(dy));
    }

    /// Marks just the gaps above & below the row in visible slot `slot` as changed (for when a selection highlight
    /// moved onto or off the row, but its own pixels weren't touched). Nothing changes there if there's no highlight
    pub fn add_gaps_damage(&self, overlay: &mut OverlayLayer, regions: &ContentRegions, slot: usize) {
        if sconf::DRAW_SELECTION_HIGHLIGHT {
            overlay.add_damage(regions.get_list_gap_rect(slot));
            overlay.add_damage(regions.get_list_gap_rect(slot + 1));
        }
    }

    /// Marks the row in visible slot `slot` as changed, along with the gaps above & below it (which a selection
    /// highlight reaches into)
    pub fn add_row_damage(&self, overlay: &mut OverlayLayer, regions: &ContentRegions, slot: usize) {
        let gap_above_rect = regions.get_list_gap_rect(slot);
        let gap_below_rect = regions.get_list_gap_rect(slot + 1);
        overlay.add_damage(Rect {
            h: gap_below_rect.bottom() - gap_above_rect.y,
            ..gap_above_rect
        });
    }
}
