/// Words are runs of alphanumerics, so everything else (spaces, `_`, `-`, ...)
/// separates them.
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric()
}

fn is_separator(c: char) -> bool {
    !is_word_char(c)
}

/// An editable string plus a caret position. `cursor_idx` is a byte index into
/// `text` and always sits on a char boundary, so slicing and `insert`/`remove`
/// at it never panic.
pub struct UserTextInput {
    text: String,
    cursor_idx: usize,
}

impl UserTextInput {
    pub fn new() -> Self {
        Self { text: String::with_capacity(128), cursor_idx: 0 }
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The text to the left of the caret, e.g. to measure where to draw it.
    pub fn before_cursor(&self) -> &str {
        &self.text[..self.cursor_idx]
    }

    /// The text to the right of the caret, e.g. to measure what an insert would push along.
    pub fn after_cursor(&self) -> &str {
        &self.text[self.cursor_idx..]
    }

    /// Replaces the whole text and puts the caret at the end, ready to keep typing.
    pub fn set_text(&mut self, s: &str) {
        self.text.clear();
        self.text.push_str(s);
        self.cursor_idx = self.text.len();
    }

    /// Inserts at the caret and moves the caret past the new text.
    pub fn insert_str(&mut self, s: &str) {
        self.text.insert_str(self.cursor_idx, s);
        self.cursor_idx += s.len();
    }

    /// Flattens pasted text to fit a single line: leading/trailing whitespace is trimmed, inner newlines/tabs become
    /// spaces and other control characters are dropped. How much of the result to insert is up to the caller, which
    /// knows the query area's width (see `launcher_state`)
    pub fn pasted_to_clean_str(s: &str) -> String {
        s.trim()
            .chars()
            .filter_map(|c| match c {
                '\n' | '\r' | '\t' => Some(' '),
                c if c.is_control() => None,
                c => Some(c),
            })
            .collect()
    }

    /// Removes the char before the caret. Returns whether anything changed.
    pub fn backspace(&mut self) -> bool {
        let Some(ch) = self.before_cursor().chars().next_back() else {
            return false;
        };
        self.cursor_idx -= ch.len_utf8();
        self.text.remove(self.cursor_idx);
        true
    }

    /// Removes the char after the caret. Returns whether anything changed.
    pub fn delete(&mut self) -> bool {
        if self.cursor_idx >= self.text.len() {
            return false;
        }
        self.text.remove(self.cursor_idx);
        true
    }

    /// Each move returns whether the caret actually moved.
    pub fn move_left(&mut self) -> bool {
        let Some(ch) = self.before_cursor().chars().next_back() else {
            return false;
        };
        self.cursor_idx -= ch.len_utf8();
        true
    }

    pub fn move_right(&mut self) -> bool {
        let Some(ch) = self.text[self.cursor_idx..].chars().next() else {
            return false;
        };
        self.cursor_idx += ch.len_utf8();
        true
    }

    /// Moves to the start of the previous word (skipping any separators first).
    pub fn move_word_left(&mut self) -> bool {
        let start = self.word_start_before_cursor();
        let moved = start != self.cursor_idx;
        self.cursor_idx = start;
        moved
    }

    /// Moves to the end of the next word (skipping any separators first).
    pub fn move_word_right(&mut self) -> bool {
        let end = self.word_end_after_cursor();
        let moved = end != self.cursor_idx;
        self.cursor_idx = end;
        moved
    }

    /// Removes from the start of the previous word up to the caret.
    pub fn delete_word_left(&mut self) -> bool {
        let start = self.word_start_before_cursor();
        let changed = start != self.cursor_idx;
        self.text.drain(start..self.cursor_idx);
        self.cursor_idx = start;
        changed
    }

    /// Removes from the caret to the end of the next word.
    pub fn delete_word_right(&mut self) -> bool {
        let end = self.word_end_after_cursor();
        let changed = end != self.cursor_idx;
        self.text.drain(self.cursor_idx..end);
        changed
    }

    /// Byte index of the start of the word at or before the caret. Trimming
    /// from the right first drops separators, then drops the word itself, so
    /// what's left ends exactly where that word begins.
    fn word_start_before_cursor(&self) -> usize {
        self.before_cursor()
            .trim_end_matches(is_separator)
            .trim_end_matches(is_word_char)
            .len()
    }

    /// Byte index of the end of the word at or after the caret.
    fn word_end_after_cursor(&self) -> usize {
        let rest = self.text[self.cursor_idx..]
            .trim_start_matches(is_separator)
            .trim_start_matches(is_word_char);
        self.text.len() - rest.len()
    }

    /// Moves the caret to byte index `idx`. Returns whether the caret actually moved. An index past the end goes to
    /// the end, and one that isn't on a char boundary is ignored (so the caret always stays valid)
    pub fn set_cursor_idx(&mut self, idx: usize) -> bool {
        let idx = idx.min(self.text.len());
        if !self.text.is_char_boundary(idx) {
            return false;
        }
        let moved = idx != self.cursor_idx;
        self.cursor_idx = idx;
        moved
    }

    pub fn home(&mut self) -> bool {
        let moved = self.cursor_idx != 0;
        self.cursor_idx = 0;
        moved
    }

    pub fn end(&mut self) -> bool {
        let moved = self.cursor_idx != self.text.len();
        self.cursor_idx = self.text.len();
        moved
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_at_caret_with_multibyte_chars() {
        let mut t = UserTextInput::new();
        t.insert_str("héllo");
        assert!(t.move_left());
        assert!(t.move_left());
        assert!(t.move_left());
        assert_eq!(t.before_cursor(), "hé");
        assert!(t.backspace());
        assert_eq!(t.as_str(), "hllo");
        assert!(t.delete());
        assert_eq!(t.as_str(), "hlo");
        t.insert_str("é");
        assert_eq!(t.as_str(), "hélo");
    }

    #[test]
    fn pasted_text_is_flattened_to_one_line() {
        assert_eq!(UserTextInput::pasted_to_clean_str("\n 1+\n2\t=\x07 3 \n"), "1+ 2 = 3");
        assert_eq!(UserTextInput::pasted_to_clean_str(" \n "), "");

        // The cleaned text goes in at the caret like any other input
        let mut t = UserTextInput::new();
        t.insert_str("ab");
        assert!(t.move_left());
        t.insert_str(&UserTextInput::pasted_to_clean_str("\n 1+\n2\t=\x07 3 \n"));
        assert_eq!(t.as_str(), "a1+ 2 = 3b");
        assert_eq!(t.before_cursor(), "a1+ 2 = 3");
    }

    #[test]
    fn word_moves_treat_underscores_as_separators() {
        let mut t = UserTextInput::new();
        t.insert_str("foo_bar  baz");
        assert!(t.move_word_left());
        assert_eq!(t.before_cursor(), "foo_bar  ");
        assert!(t.move_word_left());
        assert_eq!(t.before_cursor(), "foo_");
        assert!(t.move_word_left());
        assert_eq!(t.before_cursor(), "");
        assert!(!t.move_word_left());

        assert!(t.move_word_right());
        assert_eq!(t.before_cursor(), "foo");
        assert!(t.move_word_right());
        assert_eq!(t.before_cursor(), "foo_bar");
        assert!(t.move_word_right());
        assert_eq!(t.before_cursor(), "foo_bar  baz");
        assert!(!t.move_word_right());
    }

    #[test]
    fn word_deletes_remove_up_to_the_boundary() {
        let mut t = UserTextInput::new();
        t.insert_str("héllo wörld");
        assert!(t.delete_word_left());
        assert_eq!(t.as_str(), "héllo ");
        assert!(t.delete_word_left());
        assert_eq!(t.as_str(), "");
        assert!(!t.delete_word_left());

        t.insert_str("one two");
        t.home();
        assert!(t.delete_word_right());
        assert_eq!(t.as_str(), " two");
        assert!(t.delete_word_right());
        assert_eq!(t.as_str(), "");
        assert!(!t.delete_word_right());
    }

    #[test]
    fn set_cursor_idx_stays_on_char_boundaries() {
        let mut t = UserTextInput::new();
        t.insert_str("héllo");
        assert!(t.set_cursor_idx(1));
        assert_eq!(t.before_cursor(), "h");
        assert!(!t.set_cursor_idx(1));

        // Byte 2 is the middle of 'é', so it's refused. Past the end clamps to the end
        assert!(!t.set_cursor_idx(2));
        assert_eq!(t.before_cursor(), "h");
        assert!(t.set_cursor_idx(100));
        assert_eq!(t.before_cursor(), "héllo");
    }

    #[test]
    fn edges_report_no_change() {
        let mut t = UserTextInput::new();
        assert!(!t.backspace() && !t.delete() && !t.move_left() && !t.move_right());
        t.insert_str("a");
        assert!(!t.end());
        assert!(t.home());
        assert!(!t.home());
    }
}
