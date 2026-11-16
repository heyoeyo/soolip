use crate::imports;
use imports::config as conf;
use imports::list_selection::ListSelection;

use super::parser::{evaluate, format_result};

/// Data for storing a single calculator history entry
struct HistoryEntry {
    expr_str: String,
    result_str: String,
}

/// Past results plus the selection over them
pub struct CalcHistory {
    entries: Vec<HistoryEntry>, // Newest first, at most `conf::calc::NUM_HISTORY`
    selection: ListSelection,   // Rows are entries, scrolled once there are more entries than fit
}

impl CalcHistory {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            selection: ListSelection::new_unselected(),
        }
    }

    /// Evaluates `expr_str` and saves it, unless its result matches the newest entry's.
    /// Returns the formatted result (even when it wasn't saved), or `None` if the
    /// expression isn't complete/valid and so shouldn't change anything.
    pub fn commit(&mut self, expr_str: &str) -> Option<String> {
        let result_str = format_result(evaluate(expr_str).ok()?);
        let is_new_result = self
            .entries
            .first()
            .is_none_or(|newest| newest.result_str != result_str);
        if is_new_result {
            // If the expression and result match, only store the result (this avoids cases like: '5 = 5')
            let saved_expr = if expr_str == result_str { "" } else { expr_str };
            self.entries.insert(
                0,
                HistoryEntry {
                    expr_str: saved_expr.to_string(),
                    result_str: result_str.clone(),
                },
            );
            self.entries.truncate(conf::calculator::NUM_HISTORY);
        }
        Some(result_str)
    }

    /// The result of the selected history row, or `None` if the live input row is selected.
    pub fn get_selected_result(&self) -> Option<&str> {
        let row_idx = self.selection.get_selected()?;
        self.entries.get(row_idx).map(|entry| entry.result_str.as_str())
    }

    /// Gives focus back to the input (e.g. because the user typed).
    pub fn reset_selection(&mut self) {
        self.selection.clear();
    }

    /// The history rows that fit below the pinned preview, as (expression, result,
    /// whether it is the selected one). `num_rows` is how many history rows there is room for.
    pub fn get_visible_rows(&self, num_rows: usize) -> impl Iterator<Item = (&str, &str, bool)> {
        self.entries
            .iter()
            .enumerate()
            .skip(self.selection.get_scroll())
            .take(num_rows)
            .map(|(entry_idx, entry)| {
                (
                    entry.expr_str.as_str(),
                    entry.result_str.as_str(),
                    self.selection.is_selected(entry_idx),
                )
            })
    }

    /// Moves the selection by `delta` rows (negative is up).
    /// Single steps wrap around and bigger jumps stop at the ends. From the
    /// no-selection state, a step down picks the first entry and a step up the last.
    /// Returns true if the selection changed.
    pub fn move_selection(&mut self, delta: isize, num_rows: usize) -> bool {
        self.selection.move_by(delta, self.entries.len(), num_rows)
    }

    pub fn move_selection_to_start(&mut self, num_rows: usize) -> bool {
        self.selection.move_to_start(self.entries.len(), num_rows)
    }

    pub fn move_selection_to_end(&mut self, num_rows: usize) -> bool {
        self.selection.move_to_end(self.entries.len(), num_rows)
    }
}
