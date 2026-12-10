use crate::imports;
use imports::caching::calculator_cache::{load_entries, save_entries};
use imports::config as conf;
use imports::list_selection::{ListSelection, SelectionChangeRequest};

use super::parser::{Expr, format_result, parse};

/// Data for storing a single calculator history entry
struct HistoryEntry {
    expr_str: String,
    result_str: String,
}

/// What `CalcHistory::commit` produced from an expression
pub struct CommitOutcome {
    pub result_str: String,
    pub is_literal_matching_newest_result: bool, // Input is a bare number equal to the newest result
}

/// Past results plus the selection over them
pub struct CalcHistory {
    entries: Vec<HistoryEntry>, // Newest first, at most `conf::calc::NUM_HISTORY`
    selection: ListSelection,   // Rows are entries, scrolled once there are more entries than fit
    is_changed: bool,           // True if entries differ from what was loaded (so need saving)
    is_loaded: bool,            // True once saved history was read (see `load_if_needed`)
}

impl CalcHistory {
    /// Starts empty. Call `load_if_needed` to bring in the history saved by earlier launches
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            selection: ListSelection::new_unselected(),
            is_changed: false,
            is_loaded: false,
        }
    }

    /// Reads the saved history, the first time only
    pub fn load_if_needed(&mut self) {
        if self.is_loaded {
            return;
        }
        self.entries = load_entries()
            .into_iter()
            .take(conf::calculator::NUM_HISTORY)
            .map(|(expr_str, result_str)| HistoryEntry { expr_str, result_str })
            .collect();
        self.is_loaded = true;
    }

    /// Writes the history to its cache file, but only if it changed since loading
    pub fn save_if_changed(&self) {
        if !self.is_changed {
            return;
        }
        let entry_strs: Vec<(&str, &str)> = self
            .entries
            .iter()
            .map(|entry| (entry.expr_str.as_str(), entry.result_str.as_str()))
            .collect();
        if let Err(err) = save_entries(&entry_strs) {
            eprintln!("Failed to save calculator history: {err}");
        }
    }

    /// Evaluates `expr_str` and saves it, unless the newest entry already has this expression or the
    /// input is a literal number equal to that entry's result. Returns the outcome (even when nothing
    /// was saved), or `None` if the expression isn't complete/valid and so shouldn't change anything.
    pub fn commit(&mut self, expr_str: &str) -> Option<CommitOutcome> {
        let parsed_expr = parse(expr_str).ok()?;
        let result_str = format_result(parsed_expr.eval_finite().ok()?);
        let is_literal = matches!(parsed_expr, Expr::Num(_));
        let newest_entry = self.entries.first();

        // A bare number equal to the newest entry's result repeats that result (e.g. Enter pressed
        // twice), so nothing is saved; the caller copies it and exits instead
        let is_literal_matching_newest_result =
            is_literal && newest_entry.is_some_and(|entry| entry.result_str == result_str);

        // Otherwise a new entry is saved unless the newest entry already has this expression
        let is_new_entry =
            !is_literal_matching_newest_result && newest_entry.is_none_or(|entry| entry.expr_str != expr_str);
        if is_new_entry {
            let saved_expr_str = if is_literal { "" } else { expr_str };
            self.entries.insert(
                0,
                HistoryEntry {
                    expr_str: saved_expr_str.to_string(),
                    result_str: result_str.clone(),
                },
            );
            self.entries.truncate(conf::calculator::NUM_HISTORY);
            self.is_changed = true;
        }
        Some(CommitOutcome { result_str, is_literal_matching_newest_result })
    }

    /// Moves the selected history row to the top (newest) and returns its result, or `None` if no history row is
    /// selected. Note: The selection is left alone, so the caller should reset it
    pub fn move_selected_to_top(&mut self) -> Option<String> {
        let row_idx = self.selection.get_selected().filter(|&idx| idx < self.entries.len())?;
        if row_idx != 0 {
            let entry = self.entries.remove(row_idx);
            self.entries.insert(0, entry);
            self.is_changed = true;
        }
        Some(self.entries[0].result_str.clone())
    }

    /// The result of the selected history row, or `None` if the live input row is selected.
    pub fn get_selected_result(&self) -> Option<&str> {
        let row_idx = self.selection.get_selected()?;
        self.entries.get(row_idx).map(|entry| entry.result_str.as_str())
    }

    /// Removes the selected history row. Returns true if something was removed (so a redraw is needed).
    /// The selection stays on the same row (now the next entry), or goes back to the input if the list is now empty.
    pub fn remove_selected(&mut self, num_rows: usize) -> bool {
        let Some(row_idx) = self.selection.get_selected().filter(|&idx| idx < self.entries.len()) else {
            return false;
        };
        self.entries.remove(row_idx);
        self.is_changed = true;

        if self.entries.is_empty() {
            self.selection.clear();
        } else {
            self.selection.clamp_to(self.entries.len(), num_rows);
        }
        true
    }

    /// Gives focus back to the input (e.g. because the user typed). Returns true if a row was selected before.
    pub fn reset_selection(&mut self) -> bool {
        let was_selected = self.selection.get_selected().is_some();
        self.selection.clear();
        was_selected
    }

    /// How many history rows there are (the pinned preview isn't counted)
    pub fn get_num_rows(&self) -> usize {
        self.entries.len()
    }

    /// A copy of the current selection & scroll state
    pub fn get_list_selection(&self) -> ListSelection {
        self.selection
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

    /// How many history rows are actually shown, given room for `num_rows`
    pub fn get_num_visible_rows(&self, num_rows: usize) -> usize {
        self.entries
            .len()
            .saturating_sub(self.selection.get_scroll())
            .min(num_rows)
    }

    /// Applies a selection change. Single steps wrap around and bigger jumps stop at the ends. From the
    /// no-selection state, a step down picks the first entry and a step up the last.
    /// Returns true if the selection changed.
    pub fn apply_selection_request(&mut self, request: SelectionChangeRequest, num_rows: usize) -> bool {
        self.selection.apply(request, self.entries.len(), num_rows)
    }
}
