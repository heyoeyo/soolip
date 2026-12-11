use std::fmt::{self, Write};

use crate::imports;
use imports::display_modes::SelectionChangeRequest;
use imports::list_selection::ListSelection;
use imports::packed_string::PackedString;

/// Enum used to encode the outcome of a spellcheck
#[derive(Debug, PartialEq, Eq)]
enum SpellcheckOutcome {
    Correct,
    Suggestions,
    NoSuggestions,
}

/// Reads the answer for a single word from `hunspell -a` (ispell pipe mode) output:
/// a banner line starting with `@`, then `*` (correct), `+` (correct via a root
/// word), `-` (correct as a compound), `&` (misspelled, with suggestions after the
/// colon) or `#` (misspelled, nothing to suggest). `None` if no such line is found.
/// Any suggestions are pushed onto `rows`
fn parse_hunspell_output(output: &str, rows: &mut PackedString) -> Option<SpellcheckOutcome> {
    let line = output.lines().find(|l| !l.is_empty() && !l.starts_with('@'))?;
    match line.chars().next()? {
        '*' | '+' | '-' => Some(SpellcheckOutcome::Correct),
        '&' => {
            let (_, suggestions_str) = line.split_once(": ")?;
            for suggestion_str in suggestions_str.split(", ") {
                rows.push(suggestion_str);
            }
            Some(SpellcheckOutcome::Suggestions)
        }
        '#' => Some(SpellcheckOutcome::NoSuggestions),
        _ => None,
    }
}

/// The rows shown in spell-check mode: the suggestions for one word (or the word
/// itself, if it's already correct), with a selected row.
pub struct SpellcheckResults {
    rows: PackedString,
    pub selection: ListSelection,
    results_note: String,
}

impl SpellcheckResults {
    pub fn new() -> Self {
        Self {
            rows: PackedString::with_capacity(96, 24), // Capacity picked by typical usage check
            selection: ListSelection::new_unselected(),
            results_note: String::new(),
        }
    }

    /// Empties the rows and note, and deselects everything
    pub fn clear(&mut self) {
        self.rows.clear();
        self.results_note.clear();
        self.selection.clear();
    }

    /// Fills in the rows or note for `word` from hunspell's output, selecting the first row if there is one.
    /// Expects to start out cleared. Returns false (leaving nothing to show) if the output couldn't be understood
    pub fn load_hunspell_output(&mut self, word: &str, output_str: &str) -> bool {
        match parse_hunspell_output(output_str, &mut self.rows) {
            Some(SpellcheckOutcome::Correct) => self.rows.push(word),
            Some(SpellcheckOutcome::Suggestions) => {}
            Some(SpellcheckOutcome::NoSuggestions) => self.set_note(format_args!("No suggestions for '{word}'")),
            None => return false,
        }
        self.selection.reset_selection(self.get_num_rows());
        true
    }

    /// Replaces the note, re-using its storage
    fn set_note(&mut self, note_args: fmt::Arguments<'_>) {
        self.results_note.clear();
        // Note: Writing to a String can't fail
        let _ = self.results_note.write_fmt(note_args);
    }

    pub fn set_unavailable_note(&mut self, locale_str: &str) {
        self.set_note(format_args!(
            "No answer from hunspell (is the {locale_str} dictionary installed?)"
        ));
    }

    pub fn set_spawn_failed_note(&mut self) {
        self.set_note(format_args!("Spellcheck requires install of: hunspell"));
    }

    pub fn get_num_rows(&self) -> usize {
        self.rows.get_num_strings()
    }

    /// How many rows `get_visible_row_data` gives
    pub fn get_num_visible_rows(&self, visible_rows: usize) -> usize {
        self.get_num_rows()
            .saturating_sub(self.selection.get_scroll())
            .min(visible_rows)
    }

    /// Up to `visible_rows` rows starting at the scroll position, each with its text
    /// and whether it is the selected one.
    pub fn get_visible_row_data(&self, visible_rows: usize) -> impl Iterator<Item = (&str, bool)> {
        self.rows
            .iter()
            .enumerate()
            .skip(self.selection.get_scroll())
            .take(visible_rows)
            .map(|(i, row_str)| (row_str, self.selection.is_selected(i)))
    }

    /// The highlighted text, or `None` if there are no rows.
    pub fn get_selection(&self) -> Option<&str> {
        let row_idx = self.selection.get_selected()?;
        self.rows.try_get(row_idx)
    }

    /// A message for the footer, set when there are no rows to show.
    pub fn get_note(&self) -> Option<&str> {
        (!self.results_note.is_empty()).then_some(&self.results_note)
    }

    /// Applies a selection change. Like the app list, single steps wrap around and bigger jumps stop at the ends.
    /// Returns true if the selection changed.
    pub fn apply_selection_request(&mut self, request: SelectionChangeRequest, visible_rows: usize) -> bool {
        self.selection.apply(request, self.get_num_rows(), visible_rows)
    }
}

#[cfg(test)]
mod tests {
    use super::{PackedString, SelectionChangeRequest, SpellcheckOutcome, SpellcheckResults, parse_hunspell_output};

    const BANNER: &str = "@(#) International Ispell Version 3.2.06 (but really Hunspell 1.7.2)\n";

    /// Parses `output_str`, returning the outcome and any suggestions pushed
    fn parse(output_str: &str) -> (Option<SpellcheckOutcome>, Vec<String>) {
        let mut rows = PackedString::with_capacity(0, 0);
        let outcome = parse_hunspell_output(output_str, &mut rows);
        (outcome, rows.iter().map(str::to_string).collect())
    }

    #[test]
    fn parses_each_kind_of_hunspell_answer() {
        let correct = format!("{BANNER}*\n\n");
        assert_eq!(parse(&correct), (Some(SpellcheckOutcome::Correct), vec![]));

        let wrong = format!("{BANNER}& teh 3 0: the, tech, tea\n\n");
        assert_eq!(
            parse(&wrong),
            (
                Some(SpellcheckOutcome::Suggestions),
                vec!["the".into(), "tech".into(), "tea".into()]
            )
        );

        let none = format!("{BANNER}# qzxv 0\n\n");
        assert_eq!(parse(&none), (Some(SpellcheckOutcome::NoSuggestions), vec![]));
    }

    #[test]
    fn unrecognized_or_empty_output_is_none() {
        assert_eq!(parse(""), (None, vec![]));
        assert_eq!(parse(BANNER), (None, vec![]));
        assert_eq!(parse("Can't open affix or dictionary files\n"), (None, vec![]));
    }

    /// Results as they'd be after checking "teh" and getting these suggestions
    fn suggestions(words: &[&str]) -> SpellcheckResults {
        let mut list = SpellcheckResults::new();
        let output_str = format!("{BANNER}& teh {} 0: {}\n\n", words.len(), words.join(", "));
        assert!(list.load_hunspell_output("teh", &output_str));
        list
    }

    #[test]
    fn correct_word_is_the_only_row() {
        let mut list = SpellcheckResults::new();
        assert!(list.load_hunspell_output("the", &format!("{BANNER}*\n\n")));
        assert_eq!(list.get_visible_row_data(5).collect::<Vec<_>>(), [("the", true)]);
    }

    #[test]
    fn empty_results_explain_themselves_in_the_note() {
        let mut list = SpellcheckResults::new();
        assert!(list.load_hunspell_output("qzxv", &format!("{BANNER}# qzxv 0\n\n")));
        assert_eq!(list.get_selection(), None);
        assert_eq!(list.get_note(), Some("No suggestions for 'qzxv'"));
    }

    #[test]
    fn output_that_isnt_understood_leaves_nothing_loaded() {
        let mut list = SpellcheckResults::new();
        assert!(!list.load_hunspell_output("teh", "garbage\n"));
        assert_eq!(list.get_num_rows(), 0);
        list.set_unavailable_note("en_US");
        assert!(list.get_note().is_some());
    }

    #[test]
    fn clearing_results_removes_rows_note_and_selection() {
        let mut list = suggestions(&["the", "tech"]);
        list.set_note(format_args!("a note"));
        list.clear();
        assert_eq!(list.get_num_rows(), 0);
        assert_eq!(list.get_selection(), None);
        assert_eq!(list.get_note(), None);

        // Reusing it works like a fresh one
        assert!(list.load_hunspell_output("the", &format!("{BANNER}*\n\n")));
        assert_eq!(list.get_selection(), Some("the"));
    }

    #[test]
    fn single_steps_wrap_and_big_jumps_clamp() {
        let mut list = suggestions(&["a", "b", "c"]);
        assert!(list.apply_selection_request(SelectionChangeRequest::JumpRows(-1), 5));
        assert_eq!(list.get_selection(), Some("c"));
        assert!(list.apply_selection_request(SelectionChangeRequest::JumpRows(1), 5));
        assert_eq!(list.get_selection(), Some("a"));
        assert!(list.apply_selection_request(SelectionChangeRequest::JumpRows(5), 5));
        assert_eq!(list.get_selection(), Some("c"));
        assert!(!list.apply_selection_request(SelectionChangeRequest::JumpRows(5), 5));
        assert!(list.apply_selection_request(SelectionChangeRequest::ToStart, 5));
        assert!(!list.apply_selection_request(SelectionChangeRequest::ToStart, 5));
    }

    #[test]
    fn long_suggestion_lists_scroll() {
        let mut list = suggestions(&["a", "b", "c", "d", "e"]);
        assert_eq!(
            list.get_visible_row_data(2).collect::<Vec<_>>(),
            [("a", true), ("b", false)]
        );
        assert!(list.apply_selection_request(SelectionChangeRequest::ToEnd, 2));
        assert_eq!(
            list.get_visible_row_data(2).collect::<Vec<_>>(),
            [("d", false), ("e", true)]
        );
    }
}
