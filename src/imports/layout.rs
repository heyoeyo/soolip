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
    pub fn right(&self) -> i32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }

    // // /// This rectangle with `pad` pixels trimmed off both the left and right sides.
    // pub fn pad_x(&self, pad: i32) -> Rect {
    //     Rect::new((self.x + pad, self.y), (self.w - 2 * pad, self.h))
    // }

    /// This rectangle with `x` pixels trimmed off the left and right sides and
    /// `y` pixels off the top and bottom.
    pub fn inset(&self, x: i32, y: i32) -> Rect {
        Rect::new((self.x + x, self.y + y), (self.w - 2 * x, self.h - 2 * y))
    }

    /// This rectangle with `amount` pixels trimmed off the left side.
    pub fn skip_left(&self, amount: i32) -> Rect {
        Rect::new((self.x + amount, self.y), (self.w - amount, self.h))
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
    pub list: Rect,
    pub bot_divider: Rect,
    pub footer: Rect,
    pub calc_equals_x: i32, // Screen x the calculator history's '=' is centered on
}

impl Layout {
    pub fn new() -> Self {
        let x = cfg::BORDER_WIDTH;
        let w = cfg::DISPLAY_WIDTH - 2 * cfg::BORDER_WIDTH;
        let list_row_h = cfg::NUM_ROWS as i32 * cfg::LIST_ROW_HEIGHT + 2 * cfg::LIST_INSET_Y;
        let input = Rect::new((x, cfg::BORDER_WIDTH), (w, cfg::INPUT_HEIGHT));
        let top_divider = Rect::new((x, input.bottom()), (w, cfg::DIVIDER_HEIGHT)).inset(cfg::DIVIDER_INSET_X, 0);
        let list = Rect::new((x, top_divider.bottom()), (w, list_row_h));
        let bot_divider = Rect::new((x, list.bottom()), (w, cfg::DIVIDER_HEIGHT)).inset(cfg::DIVIDER_INSET_X, 0);
        let footer = Rect::new((x, bot_divider.bottom()), (w, cfg::FOOTER_HEIGHT));
        let rows_area = list.inset(cfg::LIST_INSET_X, cfg::LIST_INSET_Y);
        let calc_equals_x = rows_area.x + (rows_area.w as f32 * cfg::CALC_EQUALS_X_NORM).round() as i32;

        Self {
            size: (cfg::DISPLAY_WIDTH, footer.bottom() + cfg::BORDER_WIDTH),
            input,
            top_divider,
            list,
            bot_divider,
            footer,
            calc_equals_x,
        }
    }

    /// The rectangle of list row `row` (0 is the first visible row).
    pub fn list_row(&self, row: usize) -> Rect {
        self.list_rows(row, 1)
    }

    /// The rectangle covering `row_count` list rows, starting at `first_row`.
    pub fn list_rows(&self, first_row: usize, row_count: usize) -> Rect {
        let rows_area = self.list.inset(cfg::LIST_INSET_X, cfg::LIST_INSET_Y);
        Rect {
            y: rows_area.y + first_row as i32 * cfg::LIST_ROW_HEIGHT,
            h: row_count as i32 * cfg::LIST_ROW_HEIGHT,
            ..rows_area
        }
    }
}
