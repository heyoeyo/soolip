/// A single vector of bytes holding string data back-to-back, along with offsets to index into the data
/// Each i-th offset represents the starting index (in the vector of bytes) of a stored string.
/// The (i + 1) offset is therefore also used to indicate the end of the i-th string
#[derive(Debug, PartialEq, Eq)]
pub struct PackedString {
    text: String,
    offsets: Vec<u32>, // One more than the number of items
}

impl PackedString {
    /// Initializes storage for a target number of items and string bytes
    /// Note that the storage can still resize if needed
    pub fn with_capacity(num_items: usize, num_string_bytes: usize) -> Self {
        let mut offsets = Vec::with_capacity(num_items + 1);
        offsets.push(0);
        Self { text: String::with_capacity(num_string_bytes), offsets }
    }

    /// Initialize a packed string from component parts. Returns None if the given data would be invalid
    pub fn from_parts(offsets: Vec<u32>, text: String) -> Option<Self> {
        // Bail if offset boundaries are invalid
        if offsets.first() != Some(&0) || offsets.last().map(|&end| end as usize) != Some(text.len()) {
            return None;
        }

        // Check that offsets match utf-8 boundaries within the given text
        let mut prev_offset = 0;
        for &offset in &offsets {
            if offset < prev_offset || !text.is_char_boundary(offset as usize) {
                return None;
            }
            prev_offset = offset;
        }
        Some(Self { text, offsets })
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

    /// The string at `idx`, or None if out of range
    pub fn try_get(&self, idx: usize) -> Option<&str> {
        let start = *self.offsets.get(idx)? as usize;
        let end = *self.offsets.get(idx + 1)? as usize;
        Some(&self.text[start..end])
    }

    /// Removes all strings but keeps the allocated storage, so it can be refilled without allocating
    pub fn clear(&mut self) {
        self.text.clear();
        self.offsets.truncate(1);
    }

    /// Iterates over all strings, in the order they were pushed
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.offsets
            .windows(2)
            .map(|pair| &self.text[pair[0] as usize..pair[1] as usize])
    }

    pub fn get_num_strings(&self) -> usize {
        self.offsets.len() - 1
    }

    pub fn get_num_string_bytes(&self) -> usize {
        self.text.len()
    }

    /// Report internal (offsets, text), this is meant for saving/serializing data only. Inverse of `from_parts`
    pub fn get_parts(&self) -> (&[u32], &str) {
        (&self.offsets, &self.text)
    }

    #[allow(unused)]
    /// For debugging. Returns (text bytes capacity, offsets capacity)
    pub fn get_capacities(&self) -> (usize, usize) {
        (self.text.capacity(), self.offsets.capacity())
    }
}

/// A read-only `PackedString` that borrows its data (e.g. straight out of a loaded file) instead of owning it.
/// Nothing is checked when it's made, so every lookup checks its own range and utf8 and gives None if they're bad.
pub struct PackedStringView<'a> {
    offsets: &'a [u32], // One more than the number of items
    text_bytes: &'a [u8],
}

impl<'a> PackedStringView<'a> {
    pub fn new(offsets: &'a [u32], text_bytes: &'a [u8]) -> Self {
        Self { offsets, text_bytes }
    }

    /// The string at `idx`, or None if it's out of range or its bytes aren't valid
    pub fn try_get(&self, idx: usize) -> Option<&'a str> {
        let start = *self.offsets.get(idx)? as usize;
        let end = *self.offsets.get(idx.checked_add(1)?)? as usize;
        std::str::from_utf8(self.text_bytes.get(start..end)?).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::{PackedString, PackedStringView};

    #[test]
    fn view_reads_strings_and_refuses_bad_ones() {
        let view = PackedStringView::new(&[0, 2, 2, 5], "abcde".as_bytes());
        assert_eq!(view.try_get(0), Some("ab"));
        assert_eq!(view.try_get(1), Some(""));
        assert_eq!(view.try_get(2), Some("cde"));
        assert_eq!(view.try_get(3), None); // Past the end

        // Offsets that go backwards, run past the text, or split a multibyte char
        assert_eq!(PackedStringView::new(&[0, 4, 2], b"abc").try_get(1), None);
        assert_eq!(PackedStringView::new(&[0, 9], b"abc").try_get(0), None);
        assert_eq!(PackedStringView::new(&[0, 1], "é".as_bytes()).try_get(0), None);
    }

    #[test]
    fn items_come_back_in_order() {
        let mut column = PackedString::with_capacity(2, 3);
        column.push("one");
        column.push("");
        assert_eq!(column.get_num_strings(), 2);
        assert_eq!(column.get(0), "one");
        assert_eq!(column.get(1), "");
    }

    #[test]
    fn empty_column_has_no_items() {
        assert_eq!(PackedString::with_capacity(0, 0).get_num_strings(), 0);
    }

    #[test]
    fn pushing_past_the_capacity_still_works() {
        let mut column = PackedString::with_capacity(0, 0);
        column.push("grows");
        column.push("anyway");
        assert_eq!(column.get(1), "anyway");
    }

    #[test]
    fn exact_capacity_means_no_reallocation() {
        let mut column = PackedString::with_capacity(2, 8);
        let (text_ptr, offsets_ptr) = (column.text.as_ptr(), column.offsets.as_ptr());
        column.push("abcd");
        column.push("efgh");
        assert_eq!(column.text.as_ptr(), text_ptr);
        assert_eq!(column.offsets.as_ptr(), offsets_ptr);
    }

    #[test]
    fn neighbours_dont_bleed_into_each_other() {
        // Note: includes multibyte text, so the offsets have to be in bytes, not chars
        let mut column = PackedString::with_capacity(0, 0);
        for text in ["Éditeur", "", "a", "日本語", "a"] {
            column.push(text);
        }
        let items: Vec<&str> = column.iter().collect();
        assert_eq!(items, ["Éditeur", "", "a", "日本語", "a"]);
    }

    #[test]
    fn parts_round_trip() {
        let mut column = PackedString::with_capacity(3, 8);
        for text in ["日本", "", "ab"] {
            column.push(text);
        }

        let (offsets, text) = column.get_parts();
        let rebuilt = PackedString::from_parts(offsets.to_vec(), text.to_string()).unwrap();
        let items: Vec<&str> = rebuilt.iter().collect();
        assert_eq!(items, ["日本", "", "ab"]);

        // No items at all is valid too
        assert_eq!(
            PackedString::from_parts(vec![0], String::new())
                .unwrap()
                .get_num_strings(),
            0
        );
    }

    #[test]
    fn bad_parts_are_refused() {
        let text = "日本ab";
        // Doesn't start at 0, or is empty
        assert!(PackedString::from_parts(vec![], String::new()).is_none());
        assert!(PackedString::from_parts(vec![3, 8], text.to_string()).is_none());
        // Doesn't end at the text's length
        assert!(PackedString::from_parts(vec![0, 6], text.to_string()).is_none());
        assert!(PackedString::from_parts(vec![0, 9], text.to_string()).is_none());
        // Goes backwards
        assert!(PackedString::from_parts(vec![0, 8, 6, 8], text.to_string()).is_none());
        // Splits a multibyte char (bytes 0..3 are one char)
        assert!(PackedString::from_parts(vec![0, 1, 8], text.to_string()).is_none());
    }

    #[test]
    fn try_get_is_none_out_of_range() {
        let mut column = PackedString::with_capacity(1, 3);
        assert_eq!(column.try_get(0), None);
        column.push("one");
        assert_eq!(column.try_get(0), Some("one"));
        assert_eq!(column.try_get(1), None);
    }

    #[test]
    fn clearing_starts_over_but_keeps_the_storage() {
        let mut column = PackedString::with_capacity(2, 8);
        let (text_ptr, offsets_ptr) = (column.text.as_ptr(), column.offsets.as_ptr());
        column.push("abcd");
        column.push("efgh");
        column.clear();
        assert_eq!(column.get_num_strings(), 0);
        assert_eq!(column.get_num_string_bytes(), 0);

        column.push("ijkl");
        assert_eq!(column.get(0), "ijkl");
        assert_eq!(column.text.as_ptr(), text_ptr);
        assert_eq!(column.offsets.as_ptr(), offsets_ptr);
    }

    #[test]
    #[should_panic]
    fn out_of_range_panics() {
        let mut column = PackedString::with_capacity(1, 3);
        column.push("one");
        column.get(1);
    }
}
