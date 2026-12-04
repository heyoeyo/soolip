use crate::imports;
use imports::config::shared as sconf;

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
        assert!(
            self.len < sconf::NUM_ROWS,
            "more than NUM_ROWS ({}) slots",
            sconf::NUM_ROWS
        );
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

/// What each visible slot showed (see `Mode::get_row_key`)
pub type RowKeys = SlotVec<Option<u32>>;
