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

    /// Rebuilds a column from the parts returned by `get_offsets` and `get_text`. Returns `None` unless they could have
    /// come from a real column: starting at 0, never decreasing, ending at the text's length, and only splitting the
    /// text between chars (so `get` can't panic).
    pub fn from_parts(offsets: Vec<u32>, text: String) -> Option<Self> {
        if offsets.first() != Some(&0) || offsets.last().map(|&end| end as usize) != Some(text.len()) {
            return None;
        }
        let mut prev_offset = 0;
        for &offset in &offsets {
            if offset < prev_offset || !text.is_char_boundary(offset as usize) {
                return None;
            }
            prev_offset = offset;
        }
        Some(Self { text, offsets })
    }

    /// Where each string ends in `get_text` (with a leading 0), so there is one more offset than strings
    pub fn get_offsets(&self) -> &[u32] {
        &self.offsets
    }

    /// All the strings' text, back to back
    pub fn get_text(&self) -> &str {
        &self.text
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
    fn parts_round_trip() {
        let mut column = StringColumn::with_capacity(3, 8);
        for text in ["日本", "", "ab"] {
            column.push(text);
        }
        let rebuilt = StringColumn::from_parts(column.get_offsets().to_vec(), column.get_text().to_string()).unwrap();
        let items: Vec<&str> = (0..rebuilt.get_len()).map(|i| rebuilt.get(i)).collect();
        assert_eq!(items, ["日本", "", "ab"]);

        // No items at all is valid too
        assert_eq!(StringColumn::from_parts(vec![0], String::new()).unwrap().get_len(), 0);
    }

    #[test]
    fn bad_parts_are_refused() {
        let text = "日本ab";
        // Doesn't start at 0, or is empty
        assert!(StringColumn::from_parts(vec![], String::new()).is_none());
        assert!(StringColumn::from_parts(vec![3, 8], text.to_string()).is_none());
        // Doesn't end at the text's length
        assert!(StringColumn::from_parts(vec![0, 6], text.to_string()).is_none());
        assert!(StringColumn::from_parts(vec![0, 9], text.to_string()).is_none());
        // Goes backwards
        assert!(StringColumn::from_parts(vec![0, 8, 6, 8], text.to_string()).is_none());
        // Splits a multibyte char (bytes 0..3 are one char)
        assert!(StringColumn::from_parts(vec![0, 1, 8], text.to_string()).is_none());
    }

    #[test]
    #[should_panic]
    fn out_of_range_panics() {
        let mut column = StringColumn::with_capacity(1, 3);
        column.push("one");
        column.get(1);
    }
}
