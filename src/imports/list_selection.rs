/// A way to indicate a selection change to a list
pub enum SelectionChangeRequest {
    JumpRows(isize),
    JumpRowsNoWrap(isize),
    ToStart,
    ToEnd,
    ToVisibleStart,      // First row on screen (no scrolling)
    ToVisibleEnd,        // Last row on screen
    ToVisibleRow(usize), // The row in this on-screen slot (0 is the first visible row). Ignored if the slot is empty
    ScrollViewport {
        num_rows_to_scroll: isize,
        select_slot: usize,
    },
}

/// Which row of a list is selected, and how far the list is scrolled to keep that row on screen.
/// The list's items are not stored here, so each call is told how many there are
/// (`count`) and how many fit on screen (`visible_rows`).
///
/// Single steps (a delta of 1 or -1) wrap around the ends, while bigger jumps stop at the ends.
/// A selection can also be `None`, meaning "nothing is selected" (e.g. the input has focus).
/// From `None`, the list acts as if it is cut open there: a forward move counts from just before
/// the first row and a backward move counts from just after the last, so a step down selects the
/// first row and a step up selects the last. Moving never goes back to `None`, only `clear` does.
#[derive(Clone, Copy)]
pub struct ListSelection {
    selected_idx: Option<usize>,
    scroll_offset_idx: usize,
}

impl ListSelection {
    /// Starts with the first row selected
    pub fn new() -> Self {
        Self { selected_idx: Some(0), scroll_offset_idx: 0 }
    }

    /// Starts with nothing selected
    pub fn new_unselected() -> Self {
        Self { selected_idx: None, scroll_offset_idx: 0 }
    }

    /// Get current selected index
    pub fn get_selected(&self) -> Option<usize> {
        self.selected_idx
    }

    /// Get index of first visible entry, due to scrolling
    pub fn get_scroll(&self) -> usize {
        self.scroll_offset_idx
    }

    pub fn is_selected(&self, row_idx: usize) -> bool {
        self.selected_idx == Some(row_idx)
    }

    /// Selects the first of `count` rows and scrolls back to the top (e.g. after the list's contents were replaced).
    /// An empty list (`count` of 0) has nothing to select, so it's cleared instead
    pub fn reset_selection(&mut self, count: usize) {
        self.selected_idx = (count > 0).then_some(0);
        self.scroll_offset_idx = 0;
    }

    /// Deselects everything and scrolls back to the top
    pub fn clear(&mut self) {
        self.selected_idx = None;
        self.scroll_offset_idx = 0;
    }

    /// Keeps the selection on the same row after the list's contents changed (e.g. an item was deleted, so the next
    /// one slid up into the row). If the list got shorter, the selection moves up to the last row. The scroll is
    /// pulled back so the list doesn't end with blank rows, and kept as is otherwise.
    /// Note: Does nothing to an empty selection, and an empty list is cleared (nothing left to select)
    pub fn clamp_to(&mut self, count: usize, visible_rows: usize) {
        if count == 0 {
            self.reset_selection(0);
            return;
        }
        if let Some(row_idx) = self.selected_idx {
            self.selected_idx = Some(row_idx.min(count - 1));
        }
        self.scroll_offset_idx = self.scroll_offset_idx.min(count.saturating_sub(visible_rows.max(1)));
    }

    /// Applies a selection change request. Returns true if the selection changed.
    pub fn apply(&mut self, request: SelectionChangeRequest, count: usize, visible_rows: usize) -> bool {
        match request {
            SelectionChangeRequest::JumpRows(delta) => self.move_by(delta, count, visible_rows),
            SelectionChangeRequest::JumpRowsNoWrap(delta) => self.move_by_nowrap(delta, count, visible_rows),
            SelectionChangeRequest::ToStart => self.move_to_start(count, visible_rows),
            SelectionChangeRequest::ToEnd => self.move_to_end(count, visible_rows),
            SelectionChangeRequest::ToVisibleStart => self.move_to_visible_start(count, visible_rows),
            SelectionChangeRequest::ToVisibleEnd => self.move_to_visible_end(count, visible_rows),
            SelectionChangeRequest::ToVisibleRow(slot) => self.move_to_visible_row(slot, count, visible_rows),
            SelectionChangeRequest::ScrollViewport { num_rows_to_scroll: rows, select_slot } => {
                self.scroll_viewport(rows, select_slot, count, visible_rows)
            }
        }
    }

    /// Scrolls the view by `rows` (negative is up, stopping at the ends), then selects the row in on-screen slot
    /// `select_slot`, clamped to the last row on screen. Returns true if the selection or scroll changed.
    pub fn scroll_viewport(&mut self, rows: isize, select_slot: usize, count: usize, visible_rows: usize) -> bool {
        if count == 0 {
            return false;
        }
        let visible_count = visible_rows.max(1);
        let old_scroll = self.scroll_offset_idx;
        let max_scroll = count.saturating_sub(visible_count);
        self.scroll_offset_idx = self.scroll_offset_idx.saturating_add_signed(rows).min(max_scroll);

        let num_on_screen = (count - self.scroll_offset_idx).min(visible_count);
        let slot = select_slot.min(num_on_screen - 1);
        let is_selection_changed = self.select_row(self.scroll_offset_idx + slot, visible_rows);
        is_selection_changed || self.scroll_offset_idx != old_scroll
    }

    /// Moves the selection by `delta` rows (negative is up). Returns true if the selection changed.
    pub fn move_by(&mut self, delta: isize, count: usize, visible_rows: usize) -> bool {
        self.move_by_inner(delta, count, visible_rows, true)
    }

    /// Like `move_by`, but a single step at either end stays there instead of wrapping around
    pub fn move_by_nowrap(&mut self, delta: isize, count: usize, visible_rows: usize) -> bool {
        self.move_by_inner(delta, count, visible_rows, false)
    }

    fn move_by_inner(&mut self, delta: isize, count: usize, visible_rows: usize, wrap_single_steps: bool) -> bool {
        if count == 0 || delta == 0 {
            return false;
        }
        let last_idx = count as isize - 1;
        let target_idx = match self.selected_idx {
            Some(row_idx) => row_idx as isize + delta,
            None if delta > 0 => delta - 1,
            None => count as isize + delta,
        };
        let new_idx = if wrap_single_steps && delta.abs() == 1 {
            target_idx.rem_euclid(count as isize)
        } else {
            target_idx.clamp(0, last_idx)
        };
        self.select_row(new_idx as usize, visible_rows)
    }

    pub fn move_to_start(&mut self, count: usize, visible_rows: usize) -> bool {
        count > 0 && self.select_row(0, visible_rows)
    }

    pub fn move_to_end(&mut self, count: usize, visible_rows: usize) -> bool {
        count > 0 && self.select_row(count - 1, visible_rows)
    }

    /// Selects the first row currently on screen, without scrolling. Returns true if the selection changed.
    pub fn move_to_visible_start(&mut self, count: usize, visible_rows: usize) -> bool {
        count > 0 && self.select_row(self.scroll_offset_idx.min(count - 1), visible_rows)
    }

    /// Selects the last row currently on screen, without scrolling. Returns true if the selection changed.
    pub fn move_to_visible_end(&mut self, count: usize, visible_rows: usize) -> bool {
        let end_idx = (self.scroll_offset_idx + visible_rows.max(1)).min(count);
        end_idx > 0 && self.select_row(end_idx - 1, visible_rows)
    }

    /// Selects the row in on-screen slot `slot` (0 is the first visible row), without scrolling. Does nothing if the
    /// slot has no row (past the end of the list, or past the visible rows). Returns true if the selection changed.
    pub fn move_to_visible_row(&mut self, slot: usize, count: usize, visible_rows: usize) -> bool {
        let row_idx = self.scroll_offset_idx + slot;
        slot < visible_rows && row_idx < count && self.select_row(row_idx, visible_rows)
    }

    /// Selects `row_idx` and scrolls the minimum amount needed to show it. Returns true if it wasn't already selected.
    fn select_row(&mut self, row_idx: usize, visible_rows: usize) -> bool {
        let changed = self.selected_idx != Some(row_idx);
        self.selected_idx = Some(row_idx);

        let visible_count = visible_rows.max(1);
        if row_idx < self.scroll_offset_idx {
            self.scroll_offset_idx = row_idx;
        } else if row_idx >= self.scroll_offset_idx + visible_count {
            self.scroll_offset_idx = row_idx + 1 - visible_count;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_steps_wrap_and_big_jumps_clamp() {
        let mut selection = ListSelection::new();
        assert!(selection.move_by(-1, 3, 3));
        assert_eq!(selection.get_selected(), Some(2));
        assert!(selection.move_by(1, 3, 3));
        assert_eq!(selection.get_selected(), Some(0));
        assert!(selection.move_by(5, 3, 3));
        assert_eq!(selection.get_selected(), Some(2));
        assert!(!selection.move_by(5, 3, 3));
        assert!(selection.move_by(-5, 3, 3));
        assert_eq!(selection.get_selected(), Some(0));
    }

    #[test]
    fn clamped_steps_stop_at_the_ends() {
        let mut selection = ListSelection::new();
        assert!(!selection.move_by_nowrap(-1, 3, 3));
        assert_eq!(selection.get_selected(), Some(0));
        assert!(selection.move_by_nowrap(1, 3, 3));
        assert!(selection.move_by_nowrap(1, 3, 3));
        assert!(!selection.move_by_nowrap(1, 3, 3));
        assert_eq!(selection.get_selected(), Some(2));

        // From nothing selected, a step down picks the first row and a step up picks the last
        selection.clear();
        assert!(selection.move_by_nowrap(1, 3, 3));
        assert_eq!(selection.get_selected(), Some(0));
        selection.clear();
        assert!(selection.move_by_nowrap(-1, 3, 3));
        assert_eq!(selection.get_selected(), Some(2));
    }

    #[test]
    fn visible_row_slots_are_relative_to_the_scroll() {
        let mut selection = ListSelection::new();
        assert!(selection.move_to_visible_row(2, 10, 3));
        assert_eq!((selection.get_selected(), selection.get_scroll()), (Some(2), 0));

        // Scrolled down by 4, slot 1 is row 5, and picking it doesn't scroll
        selection.move_to_end(10, 3);
        selection.move_by(-2, 10, 3);
        selection.move_to_start(10, 3);
        for _ in 0..4 {
            selection.move_by(1, 10, 3);
        }
        assert_eq!(selection.get_scroll(), 2);
        assert!(selection.move_to_visible_row(1, 10, 3));
        assert_eq!((selection.get_selected(), selection.get_scroll()), (Some(3), 2));
        assert!(!selection.move_to_visible_row(1, 10, 3));

        // Empty slots do nothing: past the visible rows, or past the end of a short list
        assert!(!selection.move_to_visible_row(3, 10, 3));
        let mut short = ListSelection::new();
        assert!(!short.move_to_visible_row(2, 2, 3));
        assert_eq!(short.get_selected(), Some(0));
    }

    #[test]
    fn viewport_scroll_keeps_the_selection_on_screen() {
        // 10 rows, 3 visible. Scrolling down 2 with the mouse on slot 1 selects row 3
        let mut selection = ListSelection::new();
        assert!(selection.scroll_viewport(2, 1, 10, 3));
        assert_eq!((selection.get_selected(), selection.get_scroll()), (Some(3), 2));

        // Stops at the ends, but still selects under the mouse
        assert!(selection.scroll_viewport(100, 2, 10, 3));
        assert_eq!((selection.get_selected(), selection.get_scroll()), (Some(9), 7));
        assert!(selection.scroll_viewport(1, 0, 10, 3));
        assert_eq!((selection.get_selected(), selection.get_scroll()), (Some(7), 7));
        assert!(!selection.scroll_viewport(1, 0, 10, 3));
        assert!(selection.scroll_viewport(-100, 1, 10, 3));
        assert_eq!((selection.get_selected(), selection.get_scroll()), (Some(1), 0));

        // A slot past the last filled row clamps to the last row on screen
        let mut short = ListSelection::new();
        assert!(short.scroll_viewport(0, 2, 2, 3));
        assert_eq!(short.get_selected(), Some(1));
        assert!(!ListSelection::new().scroll_viewport(1, 0, 0, 3));
    }

    #[test]
    fn scroll_follows_the_selection() {
        let mut selection = ListSelection::new();
        // 10 rows with 3 visible: moving down past the bottom edge scrolls just enough
        for _ in 0..3 {
            selection.move_by(1, 10, 3);
        }
        assert_eq!((selection.get_selected(), selection.get_scroll()), (Some(3), 1));
        // Wrapping to the end shows the end, wrapping back to the start shows the start
        selection.move_to_end(10, 3);
        assert_eq!((selection.get_selected(), selection.get_scroll()), (Some(9), 7));
        selection.move_by(1, 10, 3);
        assert_eq!((selection.get_selected(), selection.get_scroll()), (Some(0), 0));
        // Moving up within the visible rows doesn't scroll
        selection.move_by(2, 10, 3);
        selection.move_by(-1, 10, 3);
        assert_eq!((selection.get_selected(), selection.get_scroll()), (Some(1), 0));
    }

    #[test]
    fn jumps_to_start_and_end_report_changes() {
        let mut selection = ListSelection::new();
        assert!(!selection.move_to_start(5, 3));
        assert!(selection.move_to_end(5, 3));
        assert!(!selection.move_to_end(5, 3));
        assert!(selection.move_to_start(5, 3));
        assert_eq!(selection.get_scroll(), 0);
    }

    #[test]
    fn unselected_steps_select_the_nearest_end() {
        let mut selection = ListSelection::new_unselected();
        assert_eq!(selection.get_selected(), None);
        assert!(selection.move_by(1, 4, 4));
        assert_eq!(selection.get_selected(), Some(0));

        selection.clear();
        assert!(selection.move_by(-1, 4, 4));
        assert_eq!(selection.get_selected(), Some(3));
    }

    #[test]
    fn unselected_jumps_count_from_the_nearest_end() {
        let mut selection = ListSelection::new_unselected();
        assert!(selection.move_by(3, 10, 3));
        assert_eq!(selection.get_selected(), Some(2));

        selection.clear();
        assert!(selection.move_by(-3, 10, 3));
        assert_eq!(selection.get_selected(), Some(7));

        // Jumps larger than the list stop at the ends
        selection.clear();
        assert!(selection.move_by(50, 10, 3));
        assert_eq!(selection.get_selected(), Some(9));
        selection.clear();
        assert!(selection.move_by(-50, 10, 3));
        assert_eq!(selection.get_selected(), Some(0));
    }

    #[test]
    fn empty_lists_never_move_or_select() {
        let mut selection = ListSelection::new_unselected();
        assert!(!selection.move_by(1, 0, 3));
        assert!(!selection.move_by(-1, 0, 3));
        assert!(!selection.move_to_start(0, 3));
        assert!(!selection.move_to_end(0, 3));
        assert_eq!(selection.get_selected(), None);
    }

    #[test]
    fn single_item_lists_only_change_on_first_selection() {
        let mut selection = ListSelection::new_unselected();
        assert!(selection.move_by(1, 1, 3));
        assert!(!selection.move_by(1, 1, 3));
        assert!(!selection.move_by(-1, 1, 3));
        assert_eq!(selection.get_selected(), Some(0));
    }

    #[test]
    fn clamping_keeps_the_row_unless_the_list_got_shorter() {
        let mut selection = ListSelection::new();
        selection.move_by(1, 10, 3);
        selection.move_by(1, 10, 3);
        selection.move_by(1, 10, 3);
        assert_eq!((selection.get_selected(), selection.get_scroll()), (Some(3), 1));

        // One item was removed, which doesn't affect the row (or the scroll)
        selection.clamp_to(9, 3);
        assert_eq!((selection.get_selected(), selection.get_scroll()), (Some(3), 1));

        // At the end of the list, the selection moves up to the new last row, and the scroll stops leaving blank rows
        selection.move_to_end(9, 3);
        assert_eq!((selection.get_selected(), selection.get_scroll()), (Some(8), 6));
        selection.clamp_to(8, 3);
        assert_eq!((selection.get_selected(), selection.get_scroll()), (Some(7), 5));

        // A list that now fits on screen has no scroll, and an empty list is cleared
        selection.clamp_to(2, 3);
        assert_eq!((selection.get_selected(), selection.get_scroll()), (Some(1), 0));
        selection.clamp_to(0, 3);
        assert_eq!((selection.get_selected(), selection.get_scroll()), (None, 0));

        // Selecting the first row of a list picks nothing if the list is empty
        selection.reset_selection(4);
        assert_eq!(selection.get_selected(), Some(0));
        selection.reset_selection(0);
        assert_eq!(selection.get_selected(), None);

        // An empty selection stays empty
        let mut unselected = ListSelection::new_unselected();
        unselected.clamp_to(5, 3);
        assert_eq!(unselected.get_selected(), None);
    }

    #[test]
    fn clear_and_select_first_reset_the_scroll() {
        let mut selection = ListSelection::new();
        selection.move_to_end(10, 3);
        selection.reset_selection(10);
        assert_eq!((selection.get_selected(), selection.get_scroll()), (Some(0), 0));
        selection.move_to_end(10, 3);
        selection.clear();
        assert_eq!((selection.get_selected(), selection.get_scroll()), (None, 0));
    }
}
