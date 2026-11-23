/// A list of strings, indexed by position. Callers only see `&str`s, so how the text is stored can change
/// without touching them (currently one `String` per item).
#[derive(Debug, Default)]
pub struct StringColumn {
    items: Vec<String>,
}

impl StringColumn {
    pub fn with_capacity(num_items: usize) -> Self {
        Self { items: Vec::with_capacity(num_items) }
    }

    pub fn push(&mut self, text: String) {
        self.items.push(text);
    }

    /// The string at `idx`. Panics if out of range, like slice indexing.
    pub fn get(&self, idx: usize) -> &str {
        &self.items[idx]
    }

    pub fn get_len(&self) -> usize {
        self.items.len()
    }
}

#[cfg(test)]
mod tests {
    use super::StringColumn;

    #[test]
    fn items_come_back_in_order() {
        let mut column = StringColumn::with_capacity(2);
        column.push("one".to_string());
        column.push(String::new());
        assert_eq!(column.get_len(), 2);
        assert_eq!(column.get(0), "one");
        assert_eq!(column.get(1), "");
    }
}
