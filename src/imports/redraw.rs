use crate::imports;
use imports::display_modes::Mode;
use imports::list_selection::ListSelection;
use imports::renderer::{DebugRowRenderTimer, Renderer};

/// How much of the window needs to be redrawn. Ordered by how much work it is, so combining
/// several requests (e.g. a burst of key presses between frames) is just taking the max.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RedrawLevel {
    None,
    Border,    // Only the focus border changed color
    Selection, // Only the selection moved (the list's contents are the same as at the last draw)
    Full,      // Anything else, e.g. new query, new mode, resize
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
    // If the list scrolled, many rows moved. (For now, that just means a full redraw)
    let selection = mode.get_list_selection();
    let scroll = selection.get_scroll();
    if scroll != last_drawn_selection.get_scroll() {
        return false;
    }

    // Find which visible slots hold the old & new selected rows
    let num_visible_rows = mode.get_num_visible_rows();
    let get_slot = |row_idx: Option<usize>| {
        row_idx
            .and_then(|row_idx| row_idx.checked_sub(scroll))
            .filter(|&slot| slot < num_visible_rows)
    };
    let old_slot = get_slot(last_drawn_selection.get_selected());
    let new_slot = get_slot(selection.get_selected());

    // Always re-draw the header
    mode.draw_header(renderer);

    // Rows. The old row is drawn first because the new row's highlight reaches into the dividers around it,
    // so it has to be drawn last
    let regions = mode.get_content_regions();
    let mut row_timer = DebugRowRenderTimer::default();
    if old_slot != new_slot {
        if let Some(slot) = old_slot {
            row_timer.start_row();
            mode.draw_row(renderer, slot);

            // The old highlight also covered the dividers above & below the row
            // Note: For the first row, the gap above is just the empty space above the list
            renderer.redraw_list_gap(&regions, slot, num_visible_rows);
            renderer.redraw_list_gap(&regions, slot + 1, num_visible_rows);
            row_timer.finish_row();
        }
        if let Some(slot) = new_slot {
            row_timer.start_row();
            mode.draw_row(renderer, slot);
            row_timer.finish_row();
        }
    }
    row_timer.print();

    // Always re-draw the footer
    renderer.clear_footer();
    mode.draw_footer(renderer);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use imports::config::shared as sconf;
    use imports::display_modes::SelectionChangeRequest;
    use imports::layout::{ContentRegions, Layout};
    use imports::text_rendering::Overflow;
    use memmap2::MmapMut;

    const NUM_TEST_ROWS: usize = 30; // More than fit, so there is room to scroll

    /// A minimal mode with a list of numbered text rows and nothing else
    struct TestMode {
        regions: ContentRegions,
        selection: ListSelection,
    }

    impl Mode for TestMode {
        fn on_query_changed(&mut self, _query_str: &str) {}

        fn change_selection(&mut self, _request: SelectionChangeRequest) -> bool {
            false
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
            let row_rect = self.regions.get_list_row_rect(slot);
            renderer.draw_list_row_background(row_rect, self.selection.is_selected(row_idx));
            let text_rect = row_rect.inset_xy(sconf::LIST_ROW_PADDING_X, 0);
            renderer.list_text.draw_text(
                &mut renderer.display_buffer,
                &format!("test row {row_idx}"),
                text_rect,
                None,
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
        renderer.display_buffer.fill(sconf::WINDOW_BG_BGRA);
        renderer.clear_footer();
        (renderer, TestMode { regions, selection })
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
                mode.draw_all(&mut renderer);
                mode.selection = new_selection;
                assert!(redraw_selection_change(&mut mode, &mut renderer, old_selection));

                // Draw the new selection from scratch
                let (mut expected_renderer, mut expected_mode) = make_renderer_and_mode(new_selection);
                expected_mode.draw_all(&mut expected_renderer);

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
    fn scrolling_asks_for_a_full_redraw() {
        let (mut renderer, mut mode) = make_renderer_and_mode(ListSelection::new());
        let visible_rows = mode.regions.num_list_rows;
        mode.draw_all(&mut renderer);
        let old_selection = mode.selection;
        mode.selection = select(visible_rows, visible_rows); // One past the last visible row, so the list scrolls
        assert!(!redraw_selection_change(&mut mode, &mut renderer, old_selection));
    }
}
