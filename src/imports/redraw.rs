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
    pub const LIST_ROWS: Self = Self(32);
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
            if self.contains(RedrawFlags::LIST_ROWS) {
                set.entry(&format_args!("LIST_ROWS"));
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

/// What to do with one visible list slot when the rows shown change (e.g. after a query filters the list)
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RowAction {
    Keep,            // Already on screen exactly as it should be
    CopyFrom(usize), // On screen in this other slot, so the row's pixels can be copied over
    Draw,            // Needs its background and foreground drawn
    Clear,           // Was in use, but there's no row for it anymore
}

/// Works out what each slot needs, given the row keys (see `Mode::get_row_key`) shown at the last draw and now
/// `old_selected_slot` and `new_selected_slot` are the slots of the selected rows (if visible)
/// Note: Slots that gain or lose the selection highlight are always drawn. A slot that stays selected (with the same
/// key) is kept, which is why `redraw_list_rows` leaves the gaps around it alone. Slots without a key can't be
/// compared, so are drawn
/// Note: A row that moved to another slot is copied from where it was, unless it's selected (before or after, as the
/// highlight reaches into the gaps around it). All copies in one plan move the same way (up or down), so they can be
/// done in an order where no copy overwrites a row that is still waiting to be copied. Keys are expected to be unique
pub fn plan_row_updates(
    old_row_keys: &[Option<u32>],
    new_row_keys: &[Option<u32>],
    old_selected_slot: Option<usize>,
    new_selected_slot: Option<usize>,
) -> Vec<RowAction> {
    let mut is_moving_up: Option<bool> = None; // Set by the first copy
    (0..old_row_keys.len().max(new_row_keys.len()))
        .map(|slot| {
            let Some(&new_key) = new_row_keys.get(slot) else {
                return RowAction::Clear;
            };
            let Some(new_key) = new_key else {
                return RowAction::Draw;
            };

            // Same row as before, in the same slot
            let is_new_selected = Some(slot) == new_selected_slot;
            if old_row_keys.get(slot) == Some(&Some(new_key)) {
                let is_selection_changed = (Some(slot) == old_selected_slot) != is_new_selected;
                return if is_selection_changed {
                    RowAction::Draw
                } else {
                    RowAction::Keep
                };
            }

            // Same row as before, but in a different slot
            let Some(old_slot) = old_row_keys.iter().position(|&old_key| old_key == Some(new_key)) else {
                return RowAction::Draw;
            };
            let is_old_selected = Some(old_slot) == old_selected_slot;
            let is_up = old_slot > slot;
            if is_old_selected || is_new_selected || *is_moving_up.get_or_insert(is_up) != is_up {
                return RowAction::Draw;
            }
            RowAction::CopyFrom(old_slot)
        })
        .collect()
}

/// Redraws only the list rows that differ from what was last drawn, after the list's contents changed (e.g. a query
/// filtered it). The rows, scroll and selection can all be different. Damages only the rows (and gaps) it touches.
/// `last_drawn_row_keys` and `last_drawn_selection` are the mode's state when the screen was last drawn
/// Note: The shared background and header are not touched here. Draw the render time over the footer afterwards
pub fn redraw_list_rows(
    mode: &mut dyn Mode,
    renderer: &mut Renderer,
    last_drawn_selection: ListSelection,
    last_drawn_row_keys: &[Option<u32>],
) {
    // Work out what's needed per slot
    let regions = mode.get_content_regions();
    let num_old_rows = last_drawn_row_keys.len();
    let num_new_rows = mode.get_num_visible_rows();
    let mut new_row_keys = Vec::with_capacity(num_new_rows);
    mode.collect_row_keys(&mut new_row_keys);
    let get_selected_slot = |selection: ListSelection, num_rows: usize| {
        selection
            .get_selected()
            .and_then(|row_idx| row_idx.checked_sub(selection.get_scroll()))
            .filter(|&slot| slot < num_rows)
    };
    let old_selected_slot = get_selected_slot(last_drawn_selection, num_old_rows);
    let new_selected_slot = get_selected_slot(mode.get_list_selection(), num_new_rows);
    let row_actions = plan_row_updates(last_drawn_row_keys, &new_row_keys, old_selected_slot, new_selected_slot);

    // Reset the gaps that could be wrong: those the old highlight reached into, and those that appear or disappear
    // when the list grows or shrinks (the row actions below damage these, as they border the rows that change)
    // Note: A selected row that's kept still has its highlight in the gaps around it, so those are left alone
    let kept_selected_slot = new_selected_slot.filter(|&slot| row_actions[slot] == RowAction::Keep);
    let is_highlighted_gap =
        |gap_idx: usize| kept_selected_slot.is_some_and(|slot| gap_idx == slot || gap_idx == slot + 1);
    let mut gap_idxs = Vec::new();
    gap_idxs.extend(old_selected_slot.into_iter().flat_map(|slot| [slot, slot + 1]));
    if num_old_rows != num_new_rows {
        gap_idxs.extend(num_old_rows.min(num_new_rows)..=num_old_rows.max(num_new_rows));
    }
    for gap_idx in gap_idxs.into_iter().filter(|&gap_idx| !is_highlighted_gap(gap_idx)) {
        renderer.redraw_list_gap(&regions, gap_idx, num_new_rows);
    }

    // Copy the rows that moved, before anything is drawn over the rows they come from
    // Note: Copies all move the same way. Going up, the top one goes first, and going down the bottom one does, so
    // no copy overwrites a row that's still waiting to be copied
    let mut copies: Vec<(usize, usize)> = row_actions
        .iter()
        .enumerate()
        .filter_map(|(slot, &action)| match action {
            RowAction::CopyFrom(from_slot) => Some((slot, from_slot)),
            _ => None,
        })
        .collect();
    if copies.first().is_some_and(|&(slot, from_slot)| from_slot < slot) {
        copies.reverse();
    }
    for (slot, from_slot) in copies {
        let from_rect = regions.get_list_row_rect(from_slot);
        let to_rect = regions.get_list_row_rect(slot);
        renderer.display_buffer.copy_rows(to_rect.h, from_rect.y, to_rect.y);
        renderer.add_list_row_damage(&regions, slot);
    }

    // Draw the other rows, with the selected one last since its highlight reaches into the gaps around it
    let mut row_timer = DebugRowRenderTimer::default();
    for (slot, &action) in row_actions.iter().enumerate() {
        match action {
            RowAction::Keep | RowAction::CopyFrom(_) => {}
            RowAction::Clear => {
                renderer.draw_list_row_background(regions.get_list_row_rect(slot), false);
                renderer.add_list_row_damage(&regions, slot);
            }
            RowAction::Draw if Some(slot) == new_selected_slot => {}
            RowAction::Draw => {
                row_timer.start_row();
                mode.draw_row(renderer, slot);
                row_timer.finish_row();
                renderer.add_list_row_damage(&regions, slot);
            }
        }
    }
    if let Some(slot) = new_selected_slot.filter(|&slot| row_actions[slot] == RowAction::Draw) {
        row_timer.start_row();
        mode.draw_row(renderer, slot);
        row_timer.finish_row();
        renderer.add_list_row_damage(&regions, slot);
    }
    row_timer.print();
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
        row_ids: Vec<u32>, // The number each row shows (and is keyed by), in list order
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
                .min(self.row_ids.len().saturating_sub(self.selection.get_scroll()))
        }

        fn get_row_key(&self, slot: usize) -> Option<u32> {
            self.row_ids.get(self.selection.get_scroll() + slot).copied()
        }

        fn draw_row_foreground(&mut self, renderer: &mut Renderer, slot: usize) {
            let row_idx = self.selection.get_scroll() + slot;
            let is_selected = self.selection.is_selected(row_idx);
            let row_rect = self.regions.get_list_row_rect(slot);
            let text_rect = row_rect.inset_xy(sconf::LIST_ROW_PADDING_X, 0);
            let txt_color = pick_text_color(sconf::SELECTED_TXT_BGR, sconf::UNSELECTED_TXT_BGR, is_selected);
            renderer.list_text.draw_text(
                &mut renderer.display_buffer,
                &format!("test row {}", self.row_ids[row_idx]),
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
        let row_ids = (0..NUM_TEST_ROWS as u32).collect();
        (renderer, TestMode { regions, selection, row_ids })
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
        let row_len = width * 4;
        for (y, (old_row, new_row)) in old_pixels
            .chunks_exact(row_len)
            .zip(new_pixels.chunks_exact(row_len))
            .enumerate()
        {
            // Note: Whole unchanged rows are skipped with a fast compare, since nearly everything is unchanged
            if old_row == new_row {
                continue;
            }
            for (x, (old_px, new_px)) in old_row.chunks_exact(4).zip(new_row.chunks_exact(4)).enumerate() {
                let (x, y) = (x as i32, y as i32);
                let is_damaged = damage_rects
                    .iter()
                    .any(|rect| x >= rect.x && x < rect.right() && y >= rect.y && y < rect.bottom());
                assert!(
                    old_px == new_px || is_damaged,
                    "changed pixel ({x}, {y}) is outside the damage when moving {context_str}"
                );
            }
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

    #[test]
    fn row_plan_keeps_only_unchanged_rows() {
        let keys = |ids: &[u32]| ids.iter().map(|&id| Some(id)).collect::<Vec<_>>();
        use RowAction::{Clear, CopyFrom, Draw, Keep};

        // Rows that moved are copied, when they all move the same way
        assert_eq!(
            plan_row_updates(&keys(&[1, 2, 3, 4, 5]), &keys(&[1, 3, 5]), None, None),
            [Keep, CopyFrom(2), CopyFrom(4), Clear, Clear]
        );
        assert_eq!(
            plan_row_updates(&keys(&[1, 2]), &keys(&[9, 1, 2]), None, None),
            [Draw, CopyFrom(0), CopyFrom(1)]
        );
        assert_eq!(
            plan_row_updates(&keys(&[1, 2, 3]), &keys(&[2, 1]), None, None),
            [CopyFrom(1), Draw, Clear]
        );
        // A row that is selected (before or after) is drawn instead of copied
        assert_eq!(
            plan_row_updates(&keys(&[1, 2, 3]), &keys(&[2, 3]), Some(1), None),
            [Draw, CopyFrom(2), Clear]
        );
        assert_eq!(
            plan_row_updates(&keys(&[1, 2, 3]), &keys(&[2, 3]), None, Some(1)),
            [CopyFrom(1), Draw, Clear]
        );

        // Shrinking: matching leading rows are kept (even the selected one), the rest is cleared
        assert_eq!(
            plan_row_updates(&keys(&[1, 2, 3, 4]), &keys(&[1, 2]), Some(0), Some(0)),
            [Keep, Keep, Clear, Clear]
        );
        // The selected row is redrawn if it holds something else
        assert_eq!(
            plan_row_updates(&keys(&[1, 2]), &keys(&[5, 2]), Some(0), Some(0)),
            [Draw, Keep]
        );
        // Growing, and a row that changed in the middle
        assert_eq!(
            plan_row_updates(&keys(&[1, 2]), &keys(&[1, 5, 6]), None, None),
            [Keep, Draw, Draw]
        );
        // A row losing its highlight is redrawn even though it's the same row
        assert_eq!(
            plan_row_updates(&keys(&[1, 2]), &keys(&[1, 2]), Some(1), Some(0)),
            [Draw, Draw]
        );
        // Rows without keys can't be compared
        assert_eq!(plan_row_updates(&[None], &[None], None, None), [Draw]);
        assert_eq!(plan_row_updates(&[], &[], None, None), []);
    }

    #[test]
    fn row_changes_match_a_full_redraw() {
        let (_, probe_mode) = make_renderer_and_mode(ListSelection::new());
        let visible_rows = probe_mode.regions.num_list_rows;
        assert!(visible_rows >= 4);

        // Lists that grow, shrink, shift, empty out, and overlap in different ways (ids are what rows are keyed by)
        let all: Vec<u32> = (0..NUM_TEST_ROWS as u32).collect();
        let lists: Vec<Vec<u32>> = vec![
            all.clone(),
            all.iter().copied().filter(|id| id % 2 == 0).collect(),
            all[..3].to_vec(),
            all[..visible_rows - 1].to_vec(),
            all[5..20].to_vec(),
            all[1..].to_vec(),
            vec![7],
            vec![0, 1, 2],
            vec![],
        ];

        // Draw each state (a list and a selection that's possible in it) in full once, as a snapshot of its pixels
        // Note: Selecting row 2 exercises a highlight that stays in place while rows around it change
        let (mut renderer, mut mode) = make_renderer_and_mode(ListSelection::new());
        let mut frames = Vec::new();
        for row_ids in &lists {
            let mut selections = vec![ListSelection::new(), ListSelection::new_unselected()];
            if row_ids.len() > 2 {
                selections.push(select(2, visible_rows));
            }
            for selection in selections {
                reset_background(&mut renderer);
                mode.row_ids = row_ids.clone();
                mode.selection = selection;
                mode.draw_all(&mut renderer, &UserTextInput::new());
                let mut row_keys = Vec::new();
                mode.collect_row_keys(&mut row_keys);
                frames.push((
                    row_ids.clone(),
                    selection,
                    row_keys,
                    renderer.display_buffer.pixels.to_vec(),
                ));
            }
        }

        // Go from each frame to each other one with a partial redraw, and compare to the full draw
        for (old_ids, old_selection, old_row_keys, old_pixels) in &frames {
            for (new_ids, new_selection, _, expected_pixels) in &frames {
                renderer.display_buffer.pixels.copy_from_slice(old_pixels);
                renderer.clear_damage();
                mode.row_ids = new_ids.clone();
                mode.selection = *new_selection;
                redraw_list_rows(&mut mode, &mut renderer, *old_selection, old_row_keys);

                let context_str = format!("changing {old_ids:?} to {new_ids:?}");
                assert_changes_are_damaged(&renderer, old_pixels, &context_str);
                assert!(
                    renderer.display_buffer.pixels[..] == expected_pixels[..],
                    "pixels differ after {context_str}"
                );
            }
        }
        assert!(frames.len() > 20);
    }
}
