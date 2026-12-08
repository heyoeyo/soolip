use crate::imports;
use imports::config::shared as sconf;

// For clarity
const LIST_ROW_PITCH: i32 = sconf::LIST_ROW_HEIGHT + sconf::LIST_DIVIDER_THICKNESS;

/// An axis-aligned rectangle in buffer pixels; `(x, y)` is the top-left corner.
#[derive(Clone, Copy, Debug)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn new(xy: (i32, i32), wh: (i32, i32)) -> Self {
        Self { x: xy.0, y: xy.1, w: wh.0, h: wh.1 }
    }

    /// True if the point is inside the rectangle (the left/top edges count, the right/bottom edges don't)
    pub fn contains_xy(&self, point_xy: (i32, i32)) -> bool {
        point_xy.0 >= self.x && point_xy.0 < self.right() && point_xy.1 >= self.y && point_xy.1 < self.bottom()
    }

    /// True if `other` lies entirely inside this rectangle (touching the edges is fine)
    pub fn contains_rect(&self, other: Rect) -> bool {
        other.x >= self.x && other.y >= self.y && other.right() <= self.right() && other.bottom() <= self.bottom()
    }

    /// Get x-coord of the right edge of the rectangle
    pub fn right(&self) -> i32 {
        self.x + self.w
    }

    /// Get y-coord of the bottom edge of the rectangle
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }

    /// The smallest rectangle containing both this one and `other`
    pub fn get_union(&self, other: Rect) -> Rect {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Rect::new(
            (x, y),
            (
                self.right().max(other.right()) - x,
                self.bottom().max(other.bottom()) - y,
            ),
        )
    }

    /// The part of this rectangle that's inside `other` (zero-sized if they don't overlap)
    pub fn get_clipped(&self, other: Rect) -> Rect {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let (w, h) = (
            self.right().min(other.right()) - x,
            self.bottom().min(other.bottom()) - y,
        );
        Rect::new((x, y), (w.max(0), h.max(0)))
    }

    /// Returns a new rectangle with pixels symmetrically trimmed off the left/right (x) and top/bottom (y) sides
    pub fn inset_xy(&self, x: i32, y: i32) -> Rect {
        Rect::new((self.x + x, self.y + y), (self.w - 2 * x, self.h - 2 * y))
    }

    /// Returns a new rectangle with pixels trimmed off each side. Use inset_xy for symmetric trimming
    pub fn inset_tblr(&self, top: i32, bottom: i32, left: i32, right: i32) -> Rect {
        Rect::new(
            (self.x + left, self.y + top),
            (self.w - right - left, self.h - top - bottom),
        )
    }

    /// This rectangle with `amount` pixels trimmed off the left side.
    pub fn skip_left(&self, amount: i32) -> Rect {
        Rect::new((self.x + amount, self.y), (self.w - amount, self.h))
    }

    /// Split the rectangle into 2 pieces, based on the given slice y-coord. Returns (top_rect, bot_rect)
    pub fn split_vertical(&self, split_at_y: i32) -> (Rect, Rect) {
        (
            Rect::new((self.x, self.y), (self.w, split_at_y)),
            Rect::new((self.x, self.y + split_at_y), (self.w, self.h - split_at_y)),
        )
    }

    /// Split the rectangle into 2 pieces, based on the given width of the first. Returns (left_rect, right_rect)
    pub fn split_horizontal(&self, left_w: i32) -> (Rect, Rect) {
        (
            Rect::new((self.x, self.y), (left_w, self.h)),
            Rect::new((self.x + left_w, self.y), (self.w - left_w, self.h)),
        )
    }

    /// The 4 non-overlapping strips (top, bottom, left, right) that make up an outline `thickness` wide along the
    /// inside edge of the rectangle
    /// Note: A thickness over half the size would make the strips overlap, which is harmless (just a filled box)
    pub fn get_outline_strips(&self, thickness: i32) -> [Rect; 4] {
        let thickness = thickness.max(0);
        let side_h = (self.h - 2 * thickness).max(0); // Side strips sit between the top and bottom ones
        [
            Rect { h: thickness, ..*self },
            Rect { y: self.bottom() - thickness, h: thickness, ..*self },
            Rect { y: self.y + thickness, w: thickness, h: side_h, ..*self },
            Rect {
                x: self.right() - thickness,
                y: self.y + thickness,
                w: thickness,
                h: side_h,
                ..*self
            },
        ]
    }
}

/// How a mode divides up the content area: an optional header across the top (unique to the mode), then the list.
/// Built once by the mode from `Layout::get_list_regions`, so the row count is calculated once and then re-used.
#[derive(Clone, Copy, Debug)]
pub struct ContentRegions {
    pub header_rect: Rect, // Header with no insets (0 area for modes with no header)
    pub list_rect: Rect,   // Area for listed entries, with insets applied
    pub num_list_rows: usize,
}

impl ContentRegions {
    /// The rectangle at given row index (0 is the first visible row).
    pub fn get_list_row_rect(&self, row_index: usize) -> Rect {
        Rect {
            y: self.list_rect.y + (row_index as i32) * LIST_ROW_PITCH,
            h: sconf::LIST_ROW_HEIGHT,
            ..self.list_rect
        }
    }

    /// The visible row (0 is the first visible row) at a point, or None if the point isn't over the list's rows.
    /// Note: The thin divider below a row counts as part of that row, so there are no dead strips between rows
    pub fn get_list_row_index_at(&self, point_xy: (i32, i32)) -> Option<usize> {
        if !self.list_rect.contains_xy(point_xy) {
            return None;
        }
        let row_index = ((point_xy.1 - self.list_rect.y) / LIST_ROW_PITCH) as usize;
        (row_index < self.num_list_rows).then_some(row_index)
    }

    /// The thin gap above the row at `row_index`, where a divider goes (so gap 0 is the empty space above the list,
    /// and gap N is the divider between rows N-1 and N). A selected row's highlight reaches into the gaps on both sides
    pub fn get_list_gap_rect(&self, row_index: usize) -> Rect {
        Rect {
            y: self.get_list_row_rect(row_index).y - sconf::LIST_DIVIDER_THICKNESS,
            h: sconf::LIST_DIVIDER_THICKNESS,
            ..self.list_rect
        }
    }
}

/// How a list row divides up (inside its side padding): icon | gap | text | indicator
#[derive(Clone, Copy, Debug)]
pub struct ListRowRegions {
    pub icon: Rect,
    pub text: Rect,
    pub indicator: Rect,
}

impl ListRowRegions {
    pub fn new(row_rect: Rect, has_icon: bool, indicator_w: i32) -> Self {
        let icon_w = if has_icon { sconf::ICON_SIZE } else { 0 };
        let icon_gap = if has_icon { sconf::ICON_TEXT_GAP } else { 0 };
        let (icon, rest) = row_rect.inset_xy(sconf::LIST_ROW_PADDING_X, 0).split_horizontal(icon_w);
        let (text_gapped, indicator) = rest.split_horizontal(rest.w - indicator_w);
        Self { icon, text: text_gapped.skip_left(icon_gap), indicator }
    }
}

/// How the input band divides up (inside its side padding): mode icon | gap | user text | gap | badge
#[derive(Clone, Copy, Debug)]
pub struct InputRegions {
    pub icon: Rect,      // Mode icon slot
    pub text: Rect,      // Where the user's text goes, between the icon & badge slots (with a gap on each side)
    pub badge_box: Rect, // Badge's box, always reserved (so the text's width doesn't change with the badge)
}

/// Where each part of the window goes. Built once from the config constants:
/// the window's width is set directly and its height follows from the regions
/// stacked top to bottom, so drawing code never has to do position arithmetic.
/// All regions sit inside the border, which is drawn over the window's edge.
pub struct Layout {
    pub size: (i32, i32),
    pub overlay: Rect, // Everything inside the border: the part of the window covered by the changing overlay layer
    pub highlight_size: (i32, i32), // A selected row plus the divider gaps on each side (same for every mode)
    pub caret_size: (i32, i32), // The text caret's layer (it's drawn once, then only moved)
    pub input: Rect,   // The whole input band (see `input_regions` for what's inside it)
    pub input_regions: InputRegions,
    pub top_divider: Rect,
    pub content: Rect,
    pub bot_divider: Rect,
    pub footer: Rect,
    pub footer_left: Rect,
    pub footer_right: Rect,
}

impl Layout {
    pub fn new() -> Self {
        // Get shared sizing values
        let border_thick = get_total_border_thickness();
        let shared_x = border_thick;
        let shared_w = sconf::DISPLAY_WIDTH - 2 * border_thick;

        // Compute total content area (includes 'ghost' divider at the top, for symmetry)
        let num_rows = sconf::NUM_ROWS as i32;
        let total_row_h = num_rows * sconf::LIST_ROW_HEIGHT;
        let total_inset_h = 2 * sconf::LIST_INSET_Y;
        let total_div_h = (num_rows + 1) * sconf::LIST_DIVIDER_THICKNESS;
        let content_h = total_row_h + total_inset_h + total_div_h;

        // Set up sizing of each major render region
        let input = Rect::new((shared_x, border_thick), (shared_w, sconf::INPUT_HEIGHT));
        let top_divider = Rect::new((shared_x, input.bottom()), (shared_w, sconf::DIVIDER_HEIGHT))
            .inset_xy(sconf::DIVIDER_INSET_X, 0);
        let content = Rect::new((shared_x, top_divider.bottom()), (shared_w, content_h));
        let bot_divider = Rect::new((shared_x, content.bottom()), (shared_w, sconf::DIVIDER_HEIGHT))
            .inset_xy(sconf::DIVIDER_INSET_X, 0);
        let footer = Rect::new((shared_x, bot_divider.bottom()), (shared_w, sconf::FOOTER_HEIGHT));

        // Split the input (inside its padding) into its slots
        let (icon, input_rest) = input
            .inset_xy(sconf::INPUT_PADDING_X, 0)
            .split_horizontal(sconf::ICON_SIZE);
        let (text_gapped, badge) = input_rest.split_horizontal(input_rest.w - sconf::INPUT_BADGE_SLOT_W);
        let text = text_gapped.inset_tblr(0, 0, sconf::MODE_ICON_GAP, sconf::MODE_ICON_GAP);
        let badge_box = Rect {
            y: badge.y + (badge.h - sconf::INPUT_BADGE_HEIGHT) / 2,
            h: sconf::INPUT_BADGE_HEIGHT,
            ..badge
        };
        let input_regions = InputRegions { icon, text, badge_box };

        // Split the footer (inside its padding) into the text area and the diagnostic area
        let footer_inner = footer.inset_xy(sconf::FOOTER_PADDING_X, 0);
        let (footer_left, footer_right) = footer_inner.split_horizontal(footer_inner.w - sconf::FOOTER_STATS_WIDTH);

        Self {
            size: (sconf::DISPLAY_WIDTH, footer.bottom() + border_thick),
            overlay: Rect::new((shared_x, border_thick), (shared_w, footer.bottom() - border_thick)),
            highlight_size: (
                shared_w - 2 * sconf::LIST_INSET_X,
                sconf::LIST_ROW_HEIGHT + 2 * sconf::LIST_DIVIDER_THICKNESS,
            ),
            caret_size: (sconf::CARET_WIDTH, sconf::CARET_HEIGHT),
            input,
            input_regions,
            top_divider,
            content,
            bot_divider,
            footer,
            footer_left,
            footer_right,
        }
    }

    /// Divides the content area for a mode whose header is `header_h` pixels tall (0 for no header).
    /// Note: The window size is fixed, so the row count is the number of rows that (roughly) fit below the header.
    /// It's rounded rather than floored, so a header that's a bit over a row multiple lets the last row overflow
    /// slightly into the list's bottom inset instead of losing a whole row
    pub fn get_content_regions(&self, header_num_rows: i32) -> ContentRegions {
        let (header_rect, below_header) = self.content.split_vertical(header_num_rows * LIST_ROW_PITCH);
        let list_rect = below_header.inset_tblr(
            sconf::LIST_INSET_Y + sconf::LIST_DIVIDER_THICKNESS, // Add extra ghost divider at top for symmetry
            sconf::LIST_INSET_Y,
            sconf::LIST_INSET_X,
            sconf::LIST_INSET_X,
        );
        let num_list_rows = ((list_rect.h as f32) / (LIST_ROW_PITCH as f32)).round().max(0.0) as usize;
        ContentRegions { header_rect, list_rect, num_list_rows }
    }
}

/// Helper used to compute border width while accounting for double-bordering logic
pub const fn get_total_border_thickness() -> i32 {
    if sconf::BORDER_FOCUS_WIDTH > 0 {
        return (sconf::BORDER_FOCUS_WIDTH + 2 * sconf::BORDER_BG_THICKNESS) as i32;
    }
    sconf::BORDER_BG_THICKNESS as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_map_to_list_rows() {
        let regions = Layout::new().get_content_regions(0);
        let list_rect = regions.list_rect;
        let x = list_rect.x + 1;

        assert_eq!(regions.get_list_row_index_at((x, list_rect.y)), Some(0));
        assert_eq!(
            regions.get_list_row_index_at((x, list_rect.y + LIST_ROW_PITCH - 1)),
            Some(0)
        ); // Divider is part of row
        assert_eq!(
            regions.get_list_row_index_at((x, list_rect.y + LIST_ROW_PITCH)),
            Some(1)
        );

        // Outside the list's area, or below the last row
        assert_eq!(regions.get_list_row_index_at((x, list_rect.y - 1)), None);
        assert_eq!(regions.get_list_row_index_at((list_rect.x - 1, list_rect.y)), None);
        let below_last_y = list_rect.y + regions.num_list_rows as i32 * LIST_ROW_PITCH;
        assert_eq!(regions.get_list_row_index_at((x, below_last_y)), None);
    }
}
