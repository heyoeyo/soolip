use crate::imports;
use imports::config as cfg;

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

    /// Get x-coord of the right edge of the rectangle
    pub fn right(&self) -> i32 {
        self.x + self.w
    }

    /// Get y-coord of the bottom edge of the rectangle
    pub fn bottom(&self) -> i32 {
        self.y + self.h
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
            y: self.list_rect.y + row_index as i32 * cfg::LIST_ROW_HEIGHT,
            h: cfg::LIST_ROW_HEIGHT,
            ..self.list_rect
        }
    }
}

/// Where each part of the window goes. Built once from the config constants:
/// the window's width is set directly and its height follows from the regions
/// stacked top to bottom, so drawing code never has to do position arithmetic.
/// All regions sit inside the border, which is drawn over the window's edge.
pub struct Layout {
    pub size: (i32, i32),
    pub input: Rect,
    pub top_divider: Rect,
    pub content: Rect,
    pub bot_divider: Rect,
    pub footer: Rect,
}

impl Layout {
    pub fn new() -> Self {
        let border_width = get_total_border_width();
        let x = border_width;
        let w = cfg::DISPLAY_WIDTH - 2 * border_width;
        let list_row_h = cfg::NUM_ROWS as i32 * cfg::LIST_ROW_HEIGHT + 2 * cfg::LIST_INSET_Y;
        let input = Rect::new((x, border_width), (w, cfg::INPUT_HEIGHT));
        let top_divider = Rect::new((x, input.bottom()), (w, cfg::DIVIDER_HEIGHT)).inset_xy(cfg::DIVIDER_INSET_X, 0);
        let content = Rect::new((x, top_divider.bottom()), (w, list_row_h));
        let bot_divider = Rect::new((x, content.bottom()), (w, cfg::DIVIDER_HEIGHT)).inset_xy(cfg::DIVIDER_INSET_X, 0);
        let footer = Rect::new((x, bot_divider.bottom()), (w, cfg::FOOTER_HEIGHT));

        Self {
            size: (cfg::DISPLAY_WIDTH, footer.bottom() + border_width),
            input,
            top_divider,
            content,
            bot_divider,
            footer,
        }
    }

    /// Divides the content area for a mode whose header is `header_h` pixels tall (0 for no header).
    /// Note: The window size is fixed, so the row count is the number of rows that (roughly) fit below the header.
    /// It's rounded rather than floored, so a header that's a bit over a row multiple lets the last row overflow
    /// slightly into the list's bottom inset instead of losing a whole row
    pub fn get_content_regions(&self, header_h: i32) -> ContentRegions {
        let (header_rect, below_header) = self.content.split_vertical(header_h);
        let list_rect = below_header.inset_xy(cfg::LIST_INSET_X, cfg::LIST_INSET_Y);
        let num_list_rows = ((list_rect.h + cfg::LIST_ROW_HEIGHT / 2) / cfg::LIST_ROW_HEIGHT).max(0) as usize;
        ContentRegions { header_rect, list_rect, num_list_rows }
    }
}

/// Helper used to compute border width while accounting for double-bordering logic
pub fn get_total_border_width() -> i32 {
    if cfg::BORDER_FOCUS_WIDTH > 0 {
        return (cfg::BORDER_FOCUS_WIDTH + 2 * cfg::BORDER_BG_THICKNESS) as i32;
    }
    cfg::BORDER_BG_THICKNESS as i32
}
