use crate::imports;
use imports::display_modes::Mode;
use imports::list_selection::ListSelection;
use imports::renderer::{DebugRowRenderTimer, Renderer};

/// Which parts of the window need to be redrawn. Combining several requests (e.g. a burst of key presses between
/// frames) is just a bitwise or. Nothing set means no partial redraw is known to work, so it's treated as a full one.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct RedrawFlags(u8);

impl RedrawFlags {
    pub const NONE: Self = Self(0);
    pub const BORDER: Self = Self(1);
    pub const QUERY: Self = Self(2);
    pub const FOOTER: Self = Self(4);
    pub const HEADER: Self = Self(8);
    pub const SELECTION: Self = Self(16);
    pub const LIST_AREA: Self = Self(64);
    pub const FULL: Self = Self(128);

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// True if something is flagged, but nothing that needs a full redraw (so parts can be redrawn individually)
    pub fn is_partial(self) -> bool {
        !self.is_empty() && !self.contains(Self::FULL)
    }

    /// Helper used to select a flag if some condition is true
    /// Allows for nicer syntax, like:
    ///   let flags = HEADER.when(need_header_redraw) | FULL.when(need_full_redraw);
    /// Instead of:
    ///   let mut flags = RedrawFlags::None;
    ///   if need_header_redraw { flags |= HEADER; }
    ///   if need_full_redraw { flags |= FULL; }
    pub fn when(self, condition: bool) -> Self {
        if condition { self } else { Self::NONE }
    }

    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

impl std::ops::BitOr for RedrawFlags {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl std::ops::BitOrAssign for RedrawFlags {
    fn bitor_assign(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

impl std::fmt::Debug for RedrawFlags {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut set = f.debug_set();

        if self.is_empty() {
            set.entry(&format_args!("NONE"));
        } else {
            if self.contains(RedrawFlags::BORDER) {
                set.entry(&format_args!("BORDER"));
            }
            if self.contains(RedrawFlags::QUERY) {
                set.entry(&format_args!("QUERY"));
            }
            if self.contains(RedrawFlags::FOOTER) {
                set.entry(&format_args!("FOOTER"));
            }
            if self.contains(RedrawFlags::HEADER) {
                set.entry(&format_args!("HEADER"));
            }
            if self.contains(RedrawFlags::SELECTION) {
                set.entry(&format_args!("SELECTION"));
            }
            if self.contains(RedrawFlags::LIST_AREA) {
                set.entry(&format_args!("LIST_AREA"));
            }
            if self.contains(RedrawFlags::FULL) {
                set.entry(&format_args!("FULL"));
            }
        }
        set.finish()
    }
}

/// Redraws only the parts of the frames altered by selection changes. For example, when an entry is
/// selected, it needs a highlighted region, but also the previously select region needs it's highlight cleared.
/// Returns false (having drawn nothing) if the change was too big for this, in which case do a full redraw.
/// `last_drawn_selection` is what the list's selection & scroll were when the screen was last drawn
/// Note: The shared background (input box etc.) is not touched here. Draw the render time over the footer afterwards
pub fn redraw_selection_change(
    mode: &mut dyn Mode,
    renderer: &mut Renderer,
    last_drawn_selection: ListSelection,
) -> bool {
    // Work out how far the list scrolled (positive is down, which moves the rows up on screen)
    // Note: A scroll of the whole list or more (or a list that doesn't fill the screen) means nothing can be re-used
    let selection = mode.get_list_selection();
    let scroll = selection.get_scroll();
    let regions = mode.get_content_regions();
    let num_visible_rows = mode.get_num_visible_rows();
    let scroll_delta = scroll as isize - last_drawn_selection.get_scroll() as isize;
    let num_scrolled_rows = scroll_delta.unsigned_abs();

    // Force a redraw if there are row entries and a large scroll occurs (e.g. we have to replace all entries)
    if num_scrolled_rows > 0 && num_scrolled_rows >= num_visible_rows {
        return false;
    }

    // Find which visible slots hold the old & new selected rows
    // Note: The old row's slot is where it is now, so after any scroll this is where its (old) highlight was copied to
    let get_slot = |row_idx: Option<usize>| {
        row_idx
            .and_then(|row_idx| row_idx.checked_sub(scroll))
            .filter(|&slot| slot < num_visible_rows)
    };
    let old_slot = get_slot(last_drawn_selection.get_selected());
    let new_slot = get_slot(selection.get_selected());

    // If scrolled, slide the rows that are still visible and draw just the rows (and dividers) that were uncovered
    let mut row_timer = DebugRowRenderTimer::default();
    if scroll_delta != 0 {
        let last_slot = num_visible_rows - 1;
        let is_down = scroll_delta > 0;
        let (kept_first_slot, kept_last_slot, kept_dest_slot) = if is_down {
            (num_scrolled_rows, last_slot, 0)
        } else {
            (0, last_slot - num_scrolled_rows, num_scrolled_rows)
        };
        let kept_top_y = regions.get_list_row_rect(kept_first_slot).y;
        let kept_bottom_y = regions.get_list_row_rect(kept_last_slot).bottom();
        let dest_y = regions.get_list_row_rect(kept_dest_slot).y;
        let num_rows_to_copy = kept_bottom_y - kept_top_y;
        renderer.display_buffer.copy_rows(num_rows_to_copy, kept_top_y, dest_y);

        // Draw the uncovered rows, along with the dividers around them
        let uncovered_slots = if is_down {
            (num_visible_rows - num_scrolled_rows)..num_visible_rows
        } else {
            0..num_scrolled_rows
        };
        for slot in uncovered_slots.clone() {
            row_timer.start_row();
            mode.draw_row(renderer, slot);
            row_timer.finish_row();
        }
        for gap_idx in uncovered_slots.start..=uncovered_slots.end {
            renderer.redraw_list_gap(&regions, gap_idx, num_visible_rows);
        }

        // The list's outer gaps might have a highlight from a row that just scrolled out of view
        // Note: Only the one on the side where rows were uncovered is already done
        let outer_gap_idx = if is_down { 0 } else { num_visible_rows };
        renderer.redraw_list_gap(&regions, outer_gap_idx, num_visible_rows);
    }

    // Selection highlights. The old row is drawn first because the new row's highlight reaches into the dividers
    // around it, so it has to be drawn last
    if old_slot != new_slot {
        if let Some(slot) = old_slot {
            row_timer.start_row();
            mode.draw_row(renderer, slot);

            // The old highlight also covered the dividers above & below the row
            // Note: For the first row, the gap above is just the empty space above the list
            renderer.redraw_list_gap(&regions, slot, num_visible_rows);
            renderer.redraw_list_gap(&regions, slot + 1, num_visible_rows);
            row_timer.finish_row();
            renderer.add_list_row_damage(&regions, slot);
        }
        if let Some(slot) = new_slot {
            row_timer.start_row();
            mode.draw_row(renderer, slot);
            row_timer.finish_row();
            renderer.add_list_row_damage(&regions, slot);
        }
    }
    row_timer.print();

    // Note: A scroll moves nearly every row, so that damages the whole list area
    if scroll_delta != 0 {
        renderer.add_list_area_damage(&regions);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use imports::config::shared as sconf;
    use imports::display_modes::SelectionChangeRequest;
    use imports::layout::{ContentRegions, Layout};
    use imports::renderer::ModeIndicator;
    use imports::text_rendering::{Overflow, pick_text_color};
    use imports::user_input::UserTextInput;
    use memmap2::MmapMut;

    const NUM_TEST_ROWS: usize = 30; // More than fit, so there is room to scroll

    /// A minimal mode with a list of numbered text rows and nothing else
    struct TestMode {
        regions: ContentRegions,
        selection: ListSelection,
    }

    impl Mode for TestMode {
        fn on_query_changed(&mut self, _query_str: &str) -> RedrawFlags {
            RedrawFlags::NONE
        }

        fn change_selection(&mut self, _request: SelectionChangeRequest) -> RedrawFlags {
            RedrawFlags::NONE
        }

        fn get_mode_indicator(&self) -> ModeIndicator<'_> {
            ModeIndicator::Glyph("T")
        }

        fn get_placeholder(&self) -> &'static str {
            "test placeholder"
        }

        fn get_content_regions(&self) -> ContentRegions {
            self.regions
        }

        fn get_list_selection(&self) -> ListSelection {
            self.selection
        }

        fn get_num_visible_rows(&self) -> usize {
            self.regions
                .num_list_rows
                .min(NUM_TEST_ROWS - self.selection.get_scroll())
        }

        fn draw_row(&mut self, renderer: &mut Renderer, slot: usize) {
            let row_idx = self.selection.get_scroll() + slot;
            let is_selected = self.selection.is_selected(row_idx);
            let row_rect = self.regions.get_list_row_rect(slot);
            renderer.draw_list_row_background(row_rect, is_selected);
            let text_rect = row_rect.inset_xy(sconf::LIST_ROW_PADDING_X, 0);
            let txt_color = pick_text_color(sconf::SELECTED_TXT_BGR, sconf::UNSELECTED_TXT_BGR, is_selected);
            renderer.list_text.draw_text(
                &mut renderer.display_buffer,
                &format!("test row {row_idx}"),
                text_rect,
                txt_color,
                Overflow::Clip,
            );
        }
    }

    /// A renderer over an in-memory buffer, with the window & footer backgrounds drawn (the parts of the shared
    /// background that matter here), and a mode with the given selection
    fn make_renderer_and_mode(selection: ListSelection) -> (Renderer, TestMode) {
        let layout = Layout::new();
        let pixels = MmapMut::map_anon((layout.size.0 * layout.size.1 * 4) as usize).unwrap();
        let regions = layout.get_content_regions(0);
        let mut renderer = Renderer::new(pixels, layout);
        reset_background(&mut renderer);
        (renderer, TestMode { regions, selection })
    }

    /// Fills the window & footer backgrounds directly in the buffer
    /// Note: The footer's blank flag is also reset, since the buffer was changed behind the renderer's back
    fn reset_background(renderer: &mut Renderer) {
        renderer.display_buffer.fill(sconf::WINDOW_BG_BGRA);
        renderer.is_footer_text_blank = false;
        renderer.clear_footer();
    }

    /// Asserts every pixel that differs between `old_pixels` and the renderer's buffer is inside its damage rects
    /// Note: This is the dangerous failure mode of damage tracking (changed pixels that never reach the screen)
    fn assert_changes_are_damaged(renderer: &Renderer, old_pixels: &[u8], context_str: &str) {
        let width = renderer.layout.size.0 as usize;
        let damage_rects = renderer.get_damage_rects();
        let new_pixels = &renderer.display_buffer.pixels[..];
        for (pixel_idx, (old_px, new_px)) in old_pixels.chunks_exact(4).zip(new_pixels.chunks_exact(4)).enumerate() {
            let (x, y) = ((pixel_idx % width) as i32, (pixel_idx / width) as i32);
            let is_damaged = damage_rects
                .iter()
                .any(|rect| x >= rect.x && x < rect.right() && y >= rect.y && y < rect.bottom());
            assert!(
                old_px == new_px || is_damaged,
                "changed pixel ({x}, {y}) is outside the damage when moving {context_str}"
            );
        }
    }

    /// Selection with `row_idx` selected and the list scrolled as little as needed to show it
    fn select(row_idx: usize, visible_rows: usize) -> ListSelection {
        let mut selection = ListSelection::new();
        selection.move_by(row_idx as isize, NUM_TEST_ROWS, visible_rows);
        selection
    }

    #[test]
    fn selection_change_without_scrolling_matches_a_full_redraw() {
        let visible_rows = make_renderer_and_mode(ListSelection::new()).1.regions.num_list_rows;
        assert!(visible_rows >= 3);

        // Start from every possible selection (including none) and move to every other one
        let old_selections = std::iter::once(ListSelection::new_unselected())
            .chain((0..visible_rows).map(|row_idx| select(row_idx, visible_rows)));
        for old_selection in old_selections {
            for new_row_idx in 0..visible_rows {
                let new_selection = select(new_row_idx, visible_rows);

                // Draw the old selection, then redraw just the change
                let (mut renderer, mut mode) = make_renderer_and_mode(old_selection);
                mode.draw_all(&mut renderer, &UserTextInput::new());
                let old_pixels = renderer.display_buffer.pixels.to_vec();
                renderer.clear_damage();
                mode.selection = new_selection;
                assert!(redraw_selection_change(&mut mode, &mut renderer, old_selection));
                assert_changes_are_damaged(
                    &renderer,
                    &old_pixels,
                    &format!("{:?} to {new_row_idx}", old_selection.get_selected()),
                );

                // Draw the new selection from scratch
                let (mut expected_renderer, mut expected_mode) = make_renderer_and_mode(new_selection);
                expected_mode.draw_all(&mut expected_renderer, &UserTextInput::new());

                assert!(
                    renderer.display_buffer.pixels[..] == expected_renderer.display_buffer.pixels[..],
                    "pixels differ after moving selection from {:?} to {new_row_idx}",
                    old_selection.get_selected()
                );
            }
        }
    }

    #[test]
    fn copied_dividers_match_hatching_each_one() {
        let (mut renderer, mode) = make_renderer_and_mode(ListSelection::new());
        let regions = mode.regions;
        let num_rows = regions.num_list_rows;
        renderer.draw_list_dividers(&regions, num_rows);

        // Draw the same dividers the slow way
        let (mut expected_renderer, _) = make_renderer_and_mode(ListSelection::new());
        let max_bottom_y =
            expected_renderer.layout.content.bottom() - sconf::LIST_INSET_Y - sconf::LIST_DIVIDER_THICKNESS;
        for gap_idx in 1..=num_rows {
            // Note: Dividers are only drawn where there's space for them
            if regions.get_list_row_rect(gap_idx - 1).bottom() >= max_bottom_y {
                continue;
            }
            let div_rect = regions
                .get_list_gap_rect(gap_idx)
                .inset_xy(sconf::LIST_DIVIDER_INSET_X, 0);
            expected_renderer
                .display_buffer
                .fill_rect_hatched(div_rect, 5, 3, sconf::LIST_DIVIDER_BGRA);
        }

        // Note: Every gap should have a divider here, otherwise this wouldn't be testing much
        assert!(
            renderer.display_buffer.pixels[..]
                != make_renderer_and_mode(ListSelection::new()).0.display_buffer.pixels[..]
        );
        assert!(
            renderer.display_buffer.pixels[..] == expected_renderer.display_buffer.pixels[..],
            "copied dividers differ from hatched ones"
        );
    }

    #[test]
    fn scrolling_matches_a_full_redraw() {
        let (mut renderer, mut mode) = make_renderer_and_mode(ListSelection::new());
        let visible_rows = mode.regions.num_list_rows;
        let (mut num_partial, mut num_scrolled_partial) = (0, 0);

        // A handful of rows: the ends, around the first scroll, and the middle (so scrolls of many sizes both ways)
        let mut row_idxs = vec![0, 1, visible_rows - 1, visible_rows, visible_rows + 1];
        row_idxs.extend([NUM_TEST_ROWS / 2, NUM_TEST_ROWS - 2, NUM_TEST_ROWS - 1]);
        row_idxs.dedup();

        // Draw each frame in full once, as a snapshot of its pixels
        let frames: Vec<(ListSelection, Vec<u8>)> = row_idxs
            .iter()
            .map(|&row_idx| {
                let selection = select(row_idx, visible_rows);
                reset_background(&mut renderer);
                mode.selection = selection;
                mode.draw_all(&mut renderer, &UserTextInput::new());
                (selection, renderer.display_buffer.pixels.to_vec())
            })
            .collect();

        // Go from each frame to each other one with a partial redraw, and compare to the full draw
        for (old_idx, (old_selection, old_pixels)) in frames.iter().enumerate() {
            for (new_idx, (new_selection, expected_pixels)) in frames.iter().enumerate() {
                let num_scrolled = new_selection.get_scroll().abs_diff(old_selection.get_scroll());

                renderer.display_buffer.pixels.copy_from_slice(old_pixels);
                renderer.clear_damage();
                mode.selection = *new_selection;
                let is_partial = redraw_selection_change(&mut mode, &mut renderer, *old_selection);

                // A scroll of the whole list or more has nothing to re-use, and everything smaller should be handled
                let (old_row_idx, new_row_idx) = (row_idxs[old_idx], row_idxs[new_idx]);
                assert_eq!(
                    is_partial,
                    num_scrolled < visible_rows,
                    "moving {old_row_idx} to {new_row_idx}"
                );
                if !is_partial {
                    continue;
                }
                num_partial += 1;
                num_scrolled_partial += (num_scrolled > 0) as usize;
                assert!(
                    renderer.display_buffer.pixels[..] == expected_pixels[..],
                    "pixels differ after moving selection from {old_row_idx} to {new_row_idx}"
                );
                assert_changes_are_damaged(&renderer, old_pixels, &format!("{old_row_idx} to {new_row_idx}"));
            }
        }
        assert!(
            num_partial > 0 && num_scrolled_partial > 0,
            "scrolling cases weren't tested"
        );
    }
}
