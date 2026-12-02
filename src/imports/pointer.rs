/// Everything the mouse/pointer can ask the launcher to do
#[derive(Clone, Copy, Debug)]
pub enum PointerAction {
    ScrollSelection(isize), // Moves the selection (no wrapping), for wheel scrolls that aren't over the list
    ScrollViewport {
        num_rows_to_scroll: isize,
        select_slot: usize,
    },
    ClickQuery(i32),         // Carries the click's x position
    ClickHeader((i32, i32)), // Carries the click's position
    ClickVisibleRow(usize),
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
