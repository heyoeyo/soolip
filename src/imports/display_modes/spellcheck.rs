mod hunspell;
use hunspell::HunspellProcess;

use std::time::Instant;

use crate::imports;
use imports::config as conf;
use imports::config::shared as sconf;
use imports::display_modes::{ActiveMode, EnterAction, Mode, SelectionChangeRequest};
use imports::layout::{ContentRegions, Layout, Rect};
use imports::list_selection::ListSelection;
use imports::redraw::RedrawFlags;
use imports::renderer::{ModeIndicator, Renderer};
use imports::system_access::{copy_to_clipboard, show_notification};
use imports::text_rendering::{Overflow, pick_text_color};

/// Draws one suggestion (background/divider and centered text) inside `row_rect`
fn draw_spellcheck_row(renderer: &mut Renderer, row_rect: Rect, text_str: &str, is_selected: bool) {
    let text_rect = row_rect.inset_xy(sconf::LIST_ROW_PADDING_X, 0);
    renderer.draw_list_row_background(row_rect, is_selected);

    let txt_color = pick_text_color(sconf::SELECTED_TXT_BGR, sconf::UNSELECTED_TXT_BGR, is_selected);
    renderer
        .list_text
        .draw_text_center(&mut renderer.display_buffer, text_str, text_rect, txt_color);
}

/// Spell-check mode: suggestions for the last word typed, where Enter copies the selected one.
pub struct SpellcheckMode {
    results: Option<SpellcheckResults>, // None until a word has been typed, which shows a blank list
    content_region: ContentRegions,
    hunspell_proc: Option<HunspellProcess>, // Background process used to handle actual spellchecking
}

impl SpellcheckMode {
    /// The note to show in the footer, if there is one
    fn get_footer_note(&self) -> Option<&str> {
        let (is_note_ok, note_str) = self.results.as_ref()?.get_note();
        is_note_ok.then_some(note_str)
    }

    pub fn new(layout: &Layout) -> Self {
        Self {
            results: None,
            content_region: layout.get_content_regions(0),
            hunspell_proc: None,
        }
    }

    /// Asks the persistent hunspell process about `word`, starting it if needed. Blocks until it answers.
    fn check_word(&mut self, word: &str) -> SpellcheckResponse {
        let process = match &mut self.hunspell_proc {
            Some(process) => process,
            None => match HunspellProcess::spawn() {
                Ok(process) => self.hunspell_proc.insert(process),
                Err(err) => return SpellcheckResponse::Unavailable(format!("Couldn't run hunspell: {err}")),
            },
        };
        match process.query(word) {
            Ok(output_str) => parse_hunspell_output(&output_str).unwrap_or_else(unavailable_response),
            Err(_) => {
                // Dead process: drop it so the next query starts a fresh one
                self.hunspell_proc = None;
                unavailable_response()
            }
        }
    }

    /// Reports the current number of spellcheck matches (e.g. total row count in UI)
    pub fn get_num_matches(&self) -> usize {
        match self.results.as_ref() {
            Some(results) => results.rows.len(),
            None => 0,
        }
    }
}

impl Mode for SpellcheckMode {
    fn on_mode_selected(&mut self) {
        // Note: Spawning doesn't block, so hunspell loads its dictionary while the user types
        if self.hunspell_proc.is_none() {
            self.hunspell_proc = HunspellProcess::spawn().ok();
        }
    }

    fn on_query_changed(&mut self, query_str: &str) -> RedrawFlags {
        let old_note_str = self.get_footer_note().map(str::to_owned);
        self.results = spell_query_word(query_str).map(|word| {
            let start = Instant::now();
            let check = self.check_word(word);
            if conf::debug::PRINT_LOAD_TIMES {
                println!("Spell-checked '{word}' in {} us", start.elapsed().as_micros());
            }
            SpellcheckResults::from_check(word, check)
        });

        // Note: The footer only shows a note in some cases, so it's often the same as before
        let mut redraw_flags = RedrawFlags::LIST_AREA;
        if old_note_str.as_deref() != self.get_footer_note() {
            redraw_flags |= RedrawFlags::FOOTER;
        }
        redraw_flags
    }

    fn change_selection(&mut self, request: SelectionChangeRequest) -> RedrawFlags {
        let Some(results) = &mut self.results else {
            return RedrawFlags::NONE;
        };
        let num_rows = self.content_region.num_list_rows;
        let is_moved = match request {
            SelectionChangeRequest::JumpRows(delta) => results.move_selection(delta, num_rows),
            SelectionChangeRequest::ToStart => results.move_selection_to_start(num_rows),
            SelectionChangeRequest::ToEnd => results.move_selection_to_end(num_rows),
        };
        RedrawFlags::SELECTION.when(is_moved)
    }

    fn on_enter(&mut self, _query_str: &str) -> EnterAction {
        let Some(word_str) = self.results.as_ref().and_then(|list| list.get_selection()) else {
            return EnterAction::Stay;
        };
        match copy_to_clipboard(word_str) {
            Ok(()) => {
                show_notification("Copied to clipboard", word_str, 3000);
                EnterAction::Exit
            }
            // Stay open on failure so the error isn't lost.
            Err(err) => {
                eprintln!("Failed to copy '{word_str}': {err}");
                EnterAction::Stay
            }
        }
    }

    fn get_mode_indicator(&self) -> ModeIndicator<'_> {
        ModeIndicator::Glyph(ActiveMode::Spellcheck.get_trigger())
    }

    fn get_placeholder(&self) -> &'static str {
        conf::spellcheck::PLACEHOLDER_TEXT
    }

    fn get_content_regions(&self) -> ContentRegions {
        self.content_region
    }

    fn get_list_selection(&self) -> ListSelection {
        self.results
            .as_ref()
            .map_or_else(ListSelection::new_unselected, |results| results.selection)
    }

    fn get_num_visible_rows(&self) -> usize {
        self.results.as_ref().map_or(0, |results| {
            results.get_visible_row_data(self.content_region.num_list_rows).count()
        })
    }

    fn draw_row(&mut self, renderer: &mut Renderer, slot: usize) {
        let Some(results) = &self.results else {
            return;
        };
        let mut visible_rows = results.get_visible_row_data(self.content_region.num_list_rows);
        if let Some((text_str, is_selected)) = visible_rows.nth(slot) {
            let row_rect = self.content_region.get_list_row_rect(slot);
            draw_spellcheck_row(renderer, row_rect, text_str, is_selected);
        }
    }

    fn draw_footer(&mut self, renderer: &mut Renderer) {
        // Draw note text if needed
        if let Some(note_str) = self.get_footer_note() {
            renderer.draw_footer_text(note_str, sconf::DIM_TXT_BGR, Overflow::EllipsisRight);
        }
    }
}

/// What `hunspell` made of one word.
#[derive(Debug, PartialEq, Eq)]
enum SpellcheckResponse {
    Correct,
    Suggestions(Vec<String>),
    NoSuggestions,
    Unavailable(String), // hunspell couldn't be run or gave output we don't understand
}

/// The word to spell-check: the last word of the query, or `None` if it's blank.
fn spell_query_word(query: &str) -> Option<&str> {
    query.split_whitespace().last()
}

/// Reads the answer for a single word from `hunspell -a` (ispell pipe mode) output:
/// a banner line starting with `@`, then `*` (correct), `+` (correct via a root
/// word), `-` (correct as a compound), `&` (misspelled, with suggestions after the
/// colon) or `#` (misspelled, nothing to suggest). `None` if no such line is found.
fn parse_hunspell_output(output: &str) -> Option<SpellcheckResponse> {
    let line = output.lines().find(|l| !l.is_empty() && !l.starts_with('@'))?;
    match line.chars().next()? {
        '*' | '+' | '-' => Some(SpellcheckResponse::Correct),
        '&' => {
            let (_, suggestions) = line.split_once(": ")?;
            Some(SpellcheckResponse::Suggestions(
                suggestions.split(", ").map(str::to_string).collect(),
            ))
        }
        '#' => Some(SpellcheckResponse::NoSuggestions),
        _ => None,
    }
}

fn unavailable_response() -> SpellcheckResponse {
    SpellcheckResponse::Unavailable(format!(
        "No answer from hunspell (is the {} dictionary installed?)",
        conf::spellcheck::LOCALE
    ))
}

/// The rows shown in spell-check mode: the suggestions for one word (or the word
/// itself, if it's already correct), with a selected row.
struct SpellcheckResults {
    rows: Vec<String>,
    selection: ListSelection,
    results_note: String,
}

impl SpellcheckResults {
    fn from_check(word: &str, check: SpellcheckResponse) -> Self {
        let mut list = Self {
            rows: Vec::new(),
            selection: ListSelection::new(),
            results_note: String::with_capacity(64),
        };
        match check {
            SpellcheckResponse::Correct => list.rows.push(word.to_string()),
            SpellcheckResponse::Suggestions(suggestions) => list.rows = suggestions,
            SpellcheckResponse::NoSuggestions => list.results_note = format!("No suggestions for '{word}'"),
            SpellcheckResponse::Unavailable(message) => list.results_note = message,
        }
        list
    }

    /// Up to `visible_rows` rows starting at the scroll position, each with its text
    /// and whether it is the selected one.
    fn get_visible_row_data(&self, visible_rows: usize) -> impl Iterator<Item = (&str, bool)> {
        self.rows
            .iter()
            .enumerate()
            .skip(self.selection.get_scroll())
            .take(visible_rows)
            .map(|(i, row)| (row.as_str(), self.selection.is_selected(i)))
    }

    /// The highlighted text, or `None` if there are no rows.
    fn get_selection(&self) -> Option<&str> {
        let row_idx = self.selection.get_selected()?;
        self.rows.get(row_idx).map(String::as_str)
    }

    /// A message for the footer, set when there are no rows to show.
    fn get_note(&self) -> (bool, &str) {
        (self.results_note.len() > 0, &self.results_note)
    }

    /// Moves the selection by `delta` rows (negative is up). Like the app list,
    /// single steps wrap around and bigger jumps stop at the ends.
    /// Returns true if the selection changed.
    fn move_selection(&mut self, delta: isize, visible_rows: usize) -> bool {
        self.selection.move_by(delta, self.rows.len(), visible_rows)
    }

    fn move_selection_to_start(&mut self, visible_rows: usize) -> bool {
        self.selection.move_to_start(self.rows.len(), visible_rows)
    }

    fn move_selection_to_end(&mut self, visible_rows: usize) -> bool {
        self.selection.move_to_end(self.rows.len(), visible_rows)
    }
}

#[cfg(test)]
mod tests {
    use super::{SpellcheckResponse, SpellcheckResults, parse_hunspell_output, spell_query_word};

    #[test]
    fn query_word_is_the_last_word() {
        assert_eq!(spell_query_word("teh"), Some("teh"));
        assert_eq!(spell_query_word("  some teh  "), Some("teh"));
    }

    #[test]
    fn no_query_word_when_blank() {
        assert_eq!(spell_query_word(""), None);
        assert_eq!(spell_query_word("   "), None);
    }

    const BANNER: &str = "@(#) International Ispell Version 3.2.06 (but really Hunspell 1.7.2)\n";

    #[test]
    fn parses_each_kind_of_hunspell_answer() {
        let correct = format!("{BANNER}*\n\n");
        assert_eq!(parse_hunspell_output(&correct), Some(SpellcheckResponse::Correct));

        let wrong = format!("{BANNER}& teh 3 0: the, tech, tea\n\n");
        assert_eq!(
            parse_hunspell_output(&wrong),
            Some(SpellcheckResponse::Suggestions(vec![
                "the".into(),
                "tech".into(),
                "tea".into()
            ]))
        );

        let none = format!("{BANNER}# qzxv 0\n\n");
        assert_eq!(parse_hunspell_output(&none), Some(SpellcheckResponse::NoSuggestions));
    }

    #[test]
    fn unrecognized_or_empty_output_is_none() {
        assert_eq!(parse_hunspell_output(""), None);
        assert_eq!(parse_hunspell_output(BANNER), None);
        assert_eq!(parse_hunspell_output("Can't open affix or dictionary files\n"), None);
    }

    fn suggestions(words: &[&str]) -> SpellcheckResults {
        let words = words.iter().map(|w| w.to_string()).collect();
        SpellcheckResults::from_check("teh", SpellcheckResponse::Suggestions(words))
    }

    #[test]
    fn correct_word_is_the_only_row() {
        let list = SpellcheckResults::from_check("the", SpellcheckResponse::Correct);
        assert_eq!(list.get_visible_row_data(5).collect::<Vec<_>>(), [("the", true)]);
    }

    #[test]
    fn empty_results_explain_themselves_in_the_note() {
        let list = SpellcheckResults::from_check("qzxv", SpellcheckResponse::NoSuggestions);
        assert_eq!(list.get_selection(), None);
        assert_eq!(list.get_note(), (true, "No suggestions for 'qzxv'"));
    }

    #[test]
    fn single_steps_wrap_and_big_jumps_clamp() {
        let mut list = suggestions(&["a", "b", "c"]);
        assert!(list.move_selection(-1, 5));
        assert_eq!(list.get_selection(), Some("c"));
        assert!(list.move_selection(1, 5));
        assert_eq!(list.get_selection(), Some("a"));
        assert!(list.move_selection(5, 5));
        assert_eq!(list.get_selection(), Some("c"));
        assert!(!list.move_selection(5, 5));
        assert!(list.move_selection_to_start(5));
        assert!(!list.move_selection_to_start(5));
    }

    #[test]
    fn long_suggestion_lists_scroll() {
        let mut list = suggestions(&["a", "b", "c", "d", "e"]);
        assert_eq!(
            list.get_visible_row_data(2).collect::<Vec<_>>(),
            [("a", true), ("b", false)]
        );
        assert!(list.move_selection_to_end(2));
        assert_eq!(
            list.get_visible_row_data(2).collect::<Vec<_>>(),
            [("d", false), ("e", true)]
        );
    }
}
