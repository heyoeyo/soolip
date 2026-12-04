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
