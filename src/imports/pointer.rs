use crate::imports;
use imports::config::shared as sconf;
use imports::layout::{ContentRegions, Rect};

/// What's under the pointer
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerTarget {
    QueryCloseZone, // The right-most part of the query area (also counts as the query for left clicks)
    Query,
    Header,
    Row(usize),      // A list row that has something in it (the slot's index, 0 is the first visible row)
    EmptyRow(usize), // A list slot with nothing in it
    Other,           // Anywhere else (dividers, footer, border, ...)
}

/// Works out what's at `pos` (in buffer pixels). `num_filled_rows` is how many list slots have something in them
pub fn get_pointer_target(
    pos: (i32, i32),
    input_rect: Rect,
    regions: &ContentRegions,
    num_filled_rows: usize,
) -> PointerTarget {
    if input_rect.contains_xy(pos) {
        let close_zone_x = input_rect.right() - input_rect.w * sconf::INPUT_RCLICK_ZONE_PERCENT / 100;
        return if pos.0 >= close_zone_x {
            PointerTarget::QueryCloseZone
        } else {
            PointerTarget::Query
        };
    }
    if regions.header_rect.contains_xy(pos) {
        return PointerTarget::Header;
    }
    match regions.get_list_row_index_at(pos) {
        Some(slot) if slot < num_filled_rows => PointerTarget::Row(slot),
        Some(slot) => PointerTarget::EmptyRow(slot),
        None => PointerTarget::Other,
    }
}

/// Everything the mouse/pointer can ask the launcher to do
#[derive(Clone, Copy, Debug)]
pub enum PointerAction {
    ScrollSelection(isize), // Moves the selection (no wrapping), for wheel scrolls that aren't over the list
    ScrollViewport {
        num_rows_to_scroll: isize,
        select_slot: usize,
    },
    Close,
    ClickQuery(i32),         // Carries the click's x position
    ClickHeader((i32, i32)), // Carries the click's position
    ClickVisibleRow(usize),
    CopyVisibleRow(usize),
    HoverVisibleRow(usize),
}

/// Pointer state that outlives a single event (the counterpart of `KeyData`)
pub struct PointerData {
    last_hovered_slot: Option<usize>, // None when the pointer leaves the window
}
impl PointerData {
    pub fn new() -> Self {
        PointerData { last_hovered_slot: None }
    }

    /// Remembers that the pointer is over list slot `slot`. Returns true if that's a change (a different row than
    /// last time), so jitter within a row doesn't count
    pub fn set_hovered_slot(&mut self, slot: usize) -> bool {
        let is_changed = self.last_hovered_slot != Some(slot);
        self.last_hovered_slot = Some(slot);
        is_changed
    }

    /// The pointer left the window, so the next row it moves onto counts as new
    pub fn on_leave(&mut self) {
        self.last_hovered_slot = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_are_classified_by_region() {
        let input_rect = Rect { x: 0, y: 0, w: 400, h: 60 };
        let regions = ContentRegions {
            header_rect: Rect { x: 0, y: 70, w: 400, h: 40 },
            list_rect: Rect { x: 10, y: 120, w: 380, h: 300 },
            num_list_rows: 4,
        };
        let row_pos = |slot: usize| {
            let row_rect = regions.get_list_row_rect(slot);
            (row_rect.x + 5, row_rect.y + 1)
        };
        let target_at = |pos| get_pointer_target(pos, input_rect, &regions, 2);

        // The query's close zone is its right-most part (the whole height)
        assert_eq!(target_at((10, 30)), PointerTarget::Query);
        let close_zone_x = 400 - 400 * sconf::INPUT_RCLICK_ZONE_PERCENT / 100;
        assert_eq!(target_at((close_zone_x - 1, 59)), PointerTarget::Query);
        assert_eq!(target_at((close_zone_x, 0)), PointerTarget::QueryCloseZone);

        assert_eq!(target_at((200, 80)), PointerTarget::Header);

        // Only the first 2 slots are filled
        assert_eq!(target_at(row_pos(0)), PointerTarget::Row(0));
        assert_eq!(target_at(row_pos(1)), PointerTarget::Row(1));
        assert_eq!(target_at(row_pos(2)), PointerTarget::EmptyRow(2));
        assert_eq!(target_at((200, 65)), PointerTarget::Other); // Between the query and header
    }

    #[test]
    fn only_a_change_of_row_counts_as_a_new_hover() {
        let mut pointer_data = PointerData::new();
        assert!(pointer_data.set_hovered_slot(2));
        assert!(!pointer_data.set_hovered_slot(2));
        assert!(pointer_data.set_hovered_slot(3));

        // Leaving the window makes the same row count as new again
        pointer_data.on_leave();
        assert!(pointer_data.set_hovered_slot(3));
    }
}
