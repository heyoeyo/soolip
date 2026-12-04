use crate::imports;
use imports::config::shared as sconf;
use imports::display_modes::Mode;
use imports::layout::ContentRegions;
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
    pub const PARTIAL_LIST_ROWS: Self = Self(16);
    pub const FULL_LIST_AREA: Self = Self(32);
    pub const FULL: Self = Self(128);

    // For debugging printouts
    const DEBUG_FLAG_NAME_LUT: &'static [(Self, &'static str)] = &[
        (Self::BORDER, "BORDER"),
        (Self::QUERY, "QUERY"),
        (Self::FOOTER, "FOOTER"),
        (Self::HEADER, "HEADER"),
        (Self::PARTIAL_LIST_ROWS, "PARTIAL_LIST_ROWS"),
        (Self::FULL_LIST_AREA, "FULL_LIST_AREA"),
        (Self::FULL, "FULL"),
    ];

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// True if something is flagged, but nothing that needs a full redraw (so parts can be redrawn individually)
    /// Note: This logic is a brittle micro-optimization, relying on specific None/Full values!
    pub fn is_partial(self) -> bool {
        (self.0 > 0) && (self.0 < 128)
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
        (self.0 & other.0) == other.0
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
        if self.is_empty() {
            return f.write_str("NONE");
        }

        let mut set = f.debug_set();
        for &(flag, name) in Self::DEBUG_FLAG_NAME_LUT {
            if self.contains(flag) {
                set.entry(&name);
            }
        }
        set.finish()
    }
}

/// Which parts of a list row to draw (see `Mode::draw_row_parts`). Combine them with a bitwise or
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RowParts(u8);

impl RowParts {
    pub const STATIC: Self = Self(1); // Parts that look the same whether or not the row is selected
    pub const TEXT: Self = Self(2);
    pub const ALL: Self = Self(3);

    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

/// What to do with one visible list slot when the rows shown change (e.g. after a query filters the list)
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum RowAction {
    #[default]
    Keep, // Already on screen exactly as it should be
    CopyFrom(u8), // On screen in this other slot, so the row's pixels can be copied over
    Restyle,      // Same row, but its selection changed, so only its text needs re-drawing
    Draw,         // Needs to be cleared and its content drawn
    Clear,        // Was in use, but there's no row for it anymore
}

/// A per-slot list held inline (no heap allocation), since there are at most `NUM_ROWS` visible slots.
/// Derefs to the slice of values in use. Pushing beyond `NUM_ROWS` panics
#[derive(Clone, Copy, Debug)]
pub struct SlotVec<T: Copy + Default> {
    items: [T; sconf::NUM_ROWS],
    len: usize,
}

impl<T: Copy + Default> SlotVec<T> {
    pub fn new() -> Self {
        Self { items: [T::default(); sconf::NUM_ROWS], len: 0 }
    }

    pub fn push(&mut self, item: T) {
        self.items[self.len] = item;
        self.len += 1;
    }
}

impl<T: Copy + Default> Default for SlotVec<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Copy + Default> std::ops::Deref for SlotVec<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.items[..self.len]
    }
}

impl<T: Copy + Default + PartialEq, const N: usize> PartialEq<[T; N]> for SlotVec<T> {
    fn eq(&self, other: &[T; N]) -> bool {
        **self == other[..]
    }
}

/// What each visible slot showed (see `Mode::get_row_key`), and what to do with each slot (see `plan_row_updates`)
pub type RowKeys = SlotVec<Option<u32>>;
pub type RowPlan = SlotVec<RowAction>;

/// Works out what each slot needs, given the row keys (see `Mode::get_row_key`) shown at the last draw and now
/// `old_selected_slot` and `new_selected_slot` are the slots of the selected rows (if visible)
/// Note: A slot that gains or loses the selection highlight (with the same key) is restyled, and one that stays
/// selected (with the same key) is kept, which is why `redraw_list_rows` leaves the gaps around it alone. Slots
/// without a key can't be compared, so are drawn
/// Note: A row that moved to another slot is copied from where it was, unless it's selected (before or after, as the
/// highlight reaches into the gaps around it). All copies in one plan move the same way (up or down), so they can be
/// done in an order where no copy overwrites a row that is still waiting to be copied. Keys are expected to be unique
pub fn plan_row_updates(
    old_row_keys: &[Option<u32>],
    new_row_keys: &[Option<u32>],
    old_selected_slot: Option<usize>,
    new_selected_slot: Option<usize>,
) -> RowPlan {
    let mut is_moving_up: Option<bool> = None; // Set by the first copy
    let mut plan_slot = |slot: usize| {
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
                RowAction::Restyle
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
        RowAction::CopyFrom(old_slot as u8) // Slots are always below NUM_ROWS
    };

    let len = old_row_keys.len().max(new_row_keys.len());
    let mut plan = RowPlan::new();
    for slot in 0..len {
        plan.push(plan_slot(slot));
    }
    plan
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
    let new_row_keys = mode.collect_row_keys();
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
    // Note: Without a highlight, the old selected row's gaps are already as they should be
    let old_selected_gap_idxs = old_selected_slot
        .filter(|_| sconf::DRAW_SELECTION_HIGHLIGHT)
        .into_iter()
        .flat_map(|slot| [slot, slot + 1]);
    let resized_gap_idxs = (num_old_rows != num_new_rows)
        .then(|| num_old_rows.min(num_new_rows)..=num_old_rows.max(num_new_rows))
        .into_iter()
        .flatten();
    for gap_idx in old_selected_gap_idxs
        .chain(resized_gap_idxs)
        .filter(|&gap_idx| !is_highlighted_gap(gap_idx))
    {
        renderer.redraw_list_gap(&regions, gap_idx, num_new_rows);
        renderer.add_damage(regions.get_list_gap_rect(gap_idx));
    }

    // Copy the rows that moved, before anything is drawn over the rows they come from
    // Note: Copies all move the same way. Going up, the top one goes first, and going down the bottom one does, so
    // no copy overwrites a row that's still waiting to be copied
    let first_copy = row_actions.iter().enumerate().find_map(|(slot, &action)| match action {
        RowAction::CopyFrom(from_slot) => Some((slot, from_slot)),
        _ => None,
    });
    let is_moving_down = first_copy.is_some_and(|(slot, from_slot)| usize::from(from_slot) < slot);
    let copy_start = imports::config::debug::PRINT_ROW_TIMES.then(std::time::Instant::now);
    let mut num_copies = 0;
    for idx in 0..row_actions.len() {
        let slot = if is_moving_down {
            row_actions.len() - 1 - idx
        } else {
            idx
        };
        if let RowAction::CopyFrom(from_slot) = row_actions[slot] {
            renderer.copy_row_content(&regions, usize::from(from_slot), slot);
            num_copies += 1;
        }
    }
    if let Some(copy_start) = copy_start.filter(|_| num_copies > 0) {
        eprintln!(
            "rowcopy (us): {} for {num_copies} rows",
            copy_start.elapsed().as_micros()
        );
    }

    // Draw the other rows, with the selected one last since its highlight reaches into the gaps around it
    let mut row_timer = DebugRowRenderTimer::default();
    for (slot, &action) in row_actions.iter().enumerate() {
        match action {
            RowAction::Keep | RowAction::CopyFrom(_) => {}
            RowAction::Clear => {
                renderer.draw_list_row_background(regions.get_list_row_rect(slot), false);
                renderer.forget_row_ink(slot);
                renderer.add_list_row_damage(&regions, slot);
            }
            RowAction::Draw | RowAction::Restyle if Some(slot) == new_selected_slot => {}
            RowAction::Draw | RowAction::Restyle => {
                update_changed_row(mode, renderer, &regions, slot, action, false, &mut row_timer);
            }
        }
    }
    if let Some(slot) =
        new_selected_slot.filter(|&slot| matches!(row_actions[slot], RowAction::Draw | RowAction::Restyle))
    {
        update_changed_row(mode, renderer, &regions, slot, row_actions[slot], true, &mut row_timer);
    }
    row_timer.print();
}

/// Re-draws the row in `slot` for a `Draw` (everything) or `Restyle` (just its text) action, and damages what changed
/// Note: The mode damages the row's content as it draws it. The gaps around the row are only damaged here if it's
/// selected, since then its highlight clears them (the gaps of a de-selected row are re-drawn & damaged by the caller)
fn update_changed_row(
    mode: &mut dyn Mode,
    renderer: &mut Renderer,
    regions: &ContentRegions,
    slot: usize,
    action: RowAction,
    is_selected: bool,
    row_timer: &mut DebugRowRenderTimer,
) {
    row_timer.start_row();
    if action == RowAction::Restyle {
        mode.restyle_row(renderer, slot);
    } else {
        mode.draw_row(renderer, slot);
    }
    if is_selected {
        renderer.add_list_gaps_damage(regions, slot);
    }
    row_timer.finish_row();
}

#[cfg(test)]
mod tests {
    use super::*;
    use imports::config::shared as sconf;
    use imports::display_modes::SelectionChangeRequest;
    use imports::layout::{ContentRegions, Layout, Rect};
    use imports::pixel_buffer::draw_hatched_pattern;
    use imports::renderer::{ModeIndicator, NUM_ROW_INK_PARTS};
    use imports::text_rendering::{InkSlot, Overflow, pick_text_color};
    use imports::user_input::UserTextInput;

    const NUM_TEST_ROWS: usize = 30; // More than fit, so there is room to scroll
    type RowTextSlots = Vec<[InkSlot; NUM_ROW_INK_PARTS]>;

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

        fn get_total_rows(&self) -> usize {
            self.row_ids.len()
        }

        fn get_num_visible_rows(&self) -> usize {
            self.regions
                .num_list_rows
                .min(self.row_ids.len().saturating_sub(self.selection.get_scroll()))
        }

        fn get_row_key(&self, slot: usize) -> Option<u32> {
            self.row_ids.get(self.selection.get_scroll() + slot).copied()
        }

        fn draw_row_parts(&mut self, renderer: &mut Renderer, slot: usize, parts: RowParts) {
            // Note: The row's only content is its text
            if !parts.contains(RowParts::TEXT) {
                return;
            }
            let row_idx = self.selection.get_scroll() + slot;
            let is_selected = self.selection.is_selected(row_idx);
            let row_rect = self.regions.get_list_row_rect(slot);
            let text_rect = row_rect.inset_xy(sconf::LIST_ROW_PADDING_X, 0);
            let txt_color = pick_text_color(sconf::SELECTED_TXT_BGR, sconf::UNSELECTED_TXT_BGR, is_selected);
            let changed_rect = renderer.row_ink_slots[slot][0].redraw(&mut renderer.overlay_buffer, |buffer| {
                renderer.list_text.draw_text(
                    buffer,
                    &format!("test row {}", self.row_ids[row_idx]),
                    text_rect,
                    txt_color,
                    Overflow::Clip,
                )
            });
            renderer.add_damage_opt(changed_rect);
        }
    }

    /// A renderer over in-memory buffers (with the shared background drawn), and a mode with the given selection
    fn make_renderer_and_mode(selection: ListSelection) -> (Renderer, TestMode) {
        let layout = Layout::new();
        let regions = layout.get_content_regions(0);
        let mut renderer = Renderer::new_in_memory(layout);
        reset_background(&mut renderer);
        let row_ids = (0..NUM_TEST_ROWS as u32).collect();
        (renderer, TestMode { regions, selection, row_ids })
    }

    /// Clears the overlay layer back to its blank state, like the start of a full redraw does
    fn reset_background(renderer: &mut Renderer) {
        renderer.draw_shared_background(true);
    }

    /// Asserts every pixel that differs between `old_pixels` and the renderer's buffer is inside its damage rects
    fn assert_changes_are_damaged(renderer: &Renderer, old_pixels: &[u8], context_str: &str) {
        assert_eq!(
            renderer.find_undamaged_change(old_pixels),
            None,
            "a changed pixel is outside the damage when moving {context_str}"
        );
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
                let old_pixels = renderer.overlay_buffer.pixels.to_vec();
                let old_row_keys = mode.collect_row_keys();
                renderer.clear_damage();
                mode.selection = new_selection;
                redraw_list_rows(&mut mode, &mut renderer, old_selection, &old_row_keys);
                assert_changes_are_damaged(
                    &renderer,
                    &old_pixels,
                    &format!("{:?} to {new_row_idx}", old_selection.get_selected()),
                );

                // Draw the new selection from scratch
                let (mut expected_renderer, mut expected_mode) = make_renderer_and_mode(new_selection);
                expected_mode.draw_all(&mut expected_renderer, &UserTextInput::new());

                assert!(
                    renderer.overlay_buffer.pixels[..] == expected_renderer.overlay_buffer.pixels[..],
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
            let overlay = &mut expected_renderer.overlay_buffer;
            let (origin_x, origin_y) = overlay.get_origin();
            let local_rect = Rect::new((div_rect.x - origin_x, div_rect.y - origin_y), (div_rect.w, div_rect.h));
            let overlay_wh = overlay.get_wh();
            draw_hatched_pattern(
                &mut overlay.pixels,
                overlay_wh,
                local_rect,
                5,
                3,
                sconf::LIST_DIVIDER_BGRA,
            );
        }

        // Note: Every gap should have a divider here, otherwise this wouldn't be testing much
        assert!(
            renderer.overlay_buffer.pixels[..]
                != make_renderer_and_mode(ListSelection::new()).0.overlay_buffer.pixels[..]
        );
        assert!(
            renderer.overlay_buffer.pixels[..] == expected_renderer.overlay_buffer.pixels[..],
            "copied dividers differ from hatched ones"
        );
    }

    #[test]
    fn scrolling_matches_a_full_redraw() {
        let (mut renderer, mut mode) = make_renderer_and_mode(ListSelection::new());
        let visible_rows = mode.regions.num_list_rows;
        let mut num_scrolled = 0;

        // A handful of rows: the ends, around the first scroll, and the middle (so scrolls of many sizes both ways)
        let mut row_idxs = vec![0, 1, visible_rows - 1, visible_rows, visible_rows + 1];
        row_idxs.extend([NUM_TEST_ROWS / 2, NUM_TEST_ROWS - 2, NUM_TEST_ROWS - 1]);
        row_idxs.dedup();

        // Draw each frame in full once, as a snapshot of its pixels
        // Note: The renderer's row text slots are part of a frame's state too, so they're saved with its pixels
        let frames: Vec<(ListSelection, RowKeys, Vec<u8>, RowTextSlots)> = row_idxs
            .iter()
            .map(|&row_idx| {
                let selection = select(row_idx, visible_rows);
                reset_background(&mut renderer);
                mode.selection = selection;
                mode.draw_all(&mut renderer, &UserTextInput::new());
                let row_keys = mode.collect_row_keys();
                (
                    selection,
                    row_keys,
                    renderer.overlay_buffer.pixels.to_vec(),
                    renderer.row_ink_slots.clone(),
                )
            })
            .collect();

        // Go from each frame to each other one with a partial redraw, and compare to the full draw
        for (old_idx, (old_selection, old_row_keys, old_pixels, old_slots)) in frames.iter().enumerate() {
            for (new_idx, (new_selection, _, expected_pixels, _)) in frames.iter().enumerate() {
                renderer.overlay_buffer.pixels.copy_from_slice(old_pixels);
                renderer.row_ink_slots.clone_from(old_slots);
                renderer.clear_damage();
                mode.selection = *new_selection;
                redraw_list_rows(&mut mode, &mut renderer, *old_selection, old_row_keys);

                let (old_row_idx, new_row_idx) = (row_idxs[old_idx], row_idxs[new_idx]);
                num_scrolled += (new_selection.get_scroll() != old_selection.get_scroll()) as usize;
                assert!(
                    renderer.overlay_buffer.pixels[..] == expected_pixels[..],
                    "pixels differ after moving selection from {old_row_idx} to {new_row_idx}"
                );
                assert_changes_are_damaged(&renderer, old_pixels, &format!("{old_row_idx} to {new_row_idx}"));
            }
        }
        assert!(num_scrolled > 0, "scrolling cases weren't tested");
    }

    #[test]
    fn row_plan_keeps_only_unchanged_rows() {
        let keys = |ids: &[u32]| ids.iter().map(|&id| Some(id)).collect::<Vec<_>>();
        use RowAction::{Clear, CopyFrom, Draw, Keep, Restyle};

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
        // A row gaining or losing the highlight is only restyled, as it's the same row
        assert_eq!(
            plan_row_updates(&keys(&[1, 2]), &keys(&[1, 2]), Some(1), Some(0)),
            [Restyle, Restyle]
        );
        assert_eq!(
            plan_row_updates(&keys(&[1, 2]), &keys(&[1, 2]), None, Some(1)),
            [Keep, Restyle]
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
                let row_keys = mode.collect_row_keys();
                frames.push((
                    row_ids.clone(),
                    selection,
                    row_keys,
                    renderer.overlay_buffer.pixels.to_vec(),
                    renderer.row_ink_slots.clone(), // Part of a frame's state, like its pixels
                ));
            }
        }

        // Go from each frame to each other one with a partial redraw, and compare to the full draw
        for (old_ids, old_selection, old_row_keys, old_pixels, old_slots) in &frames {
            for (new_ids, new_selection, _, expected_pixels, _) in &frames {
                renderer.overlay_buffer.pixels.copy_from_slice(old_pixels);
                renderer.row_ink_slots.clone_from(old_slots);
                renderer.clear_damage();
                mode.row_ids = new_ids.clone();
                mode.selection = *new_selection;
                redraw_list_rows(&mut mode, &mut renderer, *old_selection, old_row_keys);

                let context_str = format!("changing {old_ids:?} to {new_ids:?}");
                assert_changes_are_damaged(&renderer, old_pixels, &context_str);
                assert!(
                    renderer.overlay_buffer.pixels[..] == expected_pixels[..],
                    "pixels differ after {context_str}"
                );
            }
        }
        assert!(frames.len() > 20);
    }
}
