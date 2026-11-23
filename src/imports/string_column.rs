/// A list of strings, indexed by position. All the text is packed back to back in a single buffer, with a list of
/// where each string ends, so there is no allocation (or pointer to follow) per string. Callers only see `&str`s.
///
/// Item `i` is `text[offsets[i]..offsets[i + 1]]`, so `offsets` always starts with a 0.
#[derive(Debug)]
pub struct StringColumn {
    text: String,
    offsets: Vec<u32>, // One more than the number of items
}

impl StringColumn {
    /// Makes an empty column with room for `num_items` strings and `num_bytes` total bytes of text,
    /// so pushing that much never reallocates (pushing more still works)
    pub fn with_capacity(num_items: usize, num_string_bytes: usize) -> Self {
        let mut offsets = Vec::with_capacity(num_items + 1);
        offsets.push(0);
        Self { text: String::with_capacity(num_string_bytes), offsets }
    }

    /// Adds a copy of `text` to the end. Panics if the total text would pass `u32::MAX` bytes.
    pub fn push(&mut self, text: &str) {
        self.text.push_str(text);
        let end_offset = u32::try_from(self.text.len()).expect("string column text is over 4 GB");
        self.offsets.push(end_offset);
    }

    /// The string at `idx`. Panics if out of range, like slice indexing.
    pub fn get(&self, idx: usize) -> &str {
        let start = self.offsets[idx] as usize;
        let end = self.offsets[idx + 1] as usize;
        &self.text[start..end]
    }

    pub fn get_len(&self) -> usize {
        self.offsets.len() - 1
    }
}

#[cfg(test)]
mod tests {
    use super::StringColumn;

    #[test]
    fn items_come_back_in_order() {
        let mut column = StringColumn::with_capacity(2, 3);
        column.push("one");
        column.push("");
        assert_eq!(column.get_len(), 2);
        assert_eq!(column.get(0), "one");
        assert_eq!(column.get(1), "");
    }

    #[test]
    fn empty_column_has_no_items() {
        assert_eq!(StringColumn::with_capacity(0, 0).get_len(), 0);
    }

    #[test]
    fn pushing_past_the_capacity_still_works() {
        let mut column = StringColumn::with_capacity(0, 0);
        column.push("grows");
        column.push("anyway");
        assert_eq!(column.get(1), "anyway");
    }

    #[test]
    fn exact_capacity_means_no_reallocation() {
        let mut column = StringColumn::with_capacity(2, 8);
        let (text_ptr, offsets_ptr) = (column.text.as_ptr(), column.offsets.as_ptr());
        column.push("abcd");
        column.push("efgh");
        assert_eq!(column.text.as_ptr(), text_ptr);
        assert_eq!(column.offsets.as_ptr(), offsets_ptr);
    }

    #[test]
    fn neighbours_dont_bleed_into_each_other() {
        // Note: includes multibyte text, so the offsets have to be in bytes, not chars
        let mut column = StringColumn::with_capacity(0, 0);
        for text in ["Éditeur", "", "a", "日本語", "a"] {
            column.push(text);
        }
        let items: Vec<&str> = (0..column.get_len()).map(|i| column.get(i)).collect();
        assert_eq!(items, ["Éditeur", "", "a", "日本語", "a"]);
    }

    #[test]
    #[should_panic]
    fn out_of_range_panics() {
        let mut column = StringColumn::with_capacity(1, 3);
        column.push("one");
        column.get(1);
    }
}
