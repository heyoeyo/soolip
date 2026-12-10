mod hunspell;
use hunspell::HunspellProcess;

use std::fmt::{self, Write};
use std::time::Instant;

use crate::imports;
use imports::config as conf;
use imports::config::shared as sconf;
use imports::display_modes::{ActiveMode, EnterAction, Mode, SelectionChangeRequest};
use imports::layout::{ContentRegions, Layout, Rect};
use imports::list_selection::ListSelection;
use imports::packed_string::PackedString;
use imports::redraw::{RedrawFlags, RowParts};
use imports::rendering::{InputBadge, ModeIndicator, Renderer};
use imports::system_access::{copy_to_clipboard, show_notification};
use imports::text_rendering::{Overflow, pick_text_color};

const SUGGESTION_INK_PART: usize = 0; // The suggestion's index in a row's text slots (see `Renderer::row_text_slots`)

/// Draws one suggestion's centered text inside `row_rect`, through the row's slot (which clears the old suggestion)
fn draw_spellcheck_row(renderer: &mut Renderer, row_slot: usize, row_rect: Rect, text_str: &str, is_selected: bool) {
    let text_rect = row_rect.inset_xy(sconf::LIST_ROW_PADDING_X, 0);

    let txt_color = pick_text_color(sconf::SELECTED_TXT_BGR, sconf::UNSELECTED_TXT_BGR, is_selected);
    let changed_rect =
        renderer.list.row_ink_slots[row_slot][SUGGESTION_INK_PART].redraw(&mut renderer.overlay.buffer, |buffer| {
            renderer
                .text
                .medium
                .draw_text_center(buffer, text_str, text_rect, txt_color, Overflow::Clip)
        });
    renderer.overlay.add_damage_opt(changed_rect);
}

/// Spell-check mode: suggestions for the last word typed, where Enter copies the selected one.
pub struct SpellcheckMode {
    results: SpellcheckResults,
    content_region: ContentRegions,
    hunspell_proc: Option<HunspellProcess>, // Background process used to handle actual spellchecking
    spawn_failed: bool,                     // Set when hunspell couldn't be started, so we stop retrying
    results_generation: u16,                // Changes whenever the results are replaced (see `get_row_key`)
    locale_idx: usize,                      // Index used to select a spellcheck locale
}

impl SpellcheckMode {
    pub fn new(layout: &Layout) -> Self {
        Self {
            results: SpellcheckResults::new(),
            content_region: layout.get_content_regions(0),
            hunspell_proc: None,
            spawn_failed: false,
            results_generation: 0,
            locale_idx: 0,
        }
    }

    /// The locale of the dictionary currently in use (e.g. "en_US")
    fn get_locale_str(&self) -> &'static str {
        conf::spellcheck::LOCALES[self.locale_idx]
    }

    /// Asks the persistent hunspell process about `word`, starting it if needed, and fills `self.results` with the
    /// answer. Blocks until it answers. Expects the results to have been cleared first.
    fn check_word(&mut self, word: &str) {
        let locale_str = self.get_locale_str();
        let process = match &mut self.hunspell_proc {
            Some(process) => process,
            None if self.spawn_failed => {
                self.results.set_spawn_failed_note();
                return;
            }
            None => match HunspellProcess::spawn(locale_str) {
                Ok(process) => self.hunspell_proc.insert(process),
                Err(_) => {
                    self.spawn_failed = true;
                    self.results.set_spawn_failed_note();
                    return;
                }
            },
        };
        match process.query(word) {
            Ok(output_str) => {
                if !self.results.load_hunspell_output(word, output_str) {
                    self.results.set_unavailable_note(locale_str);
                }
            }
            Err(_) => {
                // Dead process: drop it so the next query starts a fresh one
                self.hunspell_proc = None;
                self.results.set_unavailable_note(locale_str);
            }
        }
    }

    /// Reports the current number of spellcheck matches (e.g. total row count in UI)
    pub fn get_num_matches(&self) -> usize {
        self.results.get_num_rows()
    }
}

impl Mode for SpellcheckMode {
    fn on_mode_selected(&mut self) {
        // Note: Spawning doesn't block, so hunspell loads its dictionary while the user types
        if self.hunspell_proc.is_none() && !self.spawn_failed {
            self.hunspell_proc = HunspellProcess::spawn(self.get_locale_str()).ok();
            self.spawn_failed = self.hunspell_proc.is_none();
        }
    }

    /// Tab switches locales, restarting hunspell with it
    fn on_tab(&mut self, query_str: &str) -> RedrawFlags {
        if conf::spellcheck::LOCALES.len() < 2 {
            return RedrawFlags::NONE;
        }
        self.locale_idx = (self.locale_idx + 1) % conf::spellcheck::LOCALES.len();

        // Note: Dropping the old process kills it. The new one loads its dictionary in the background
        self.hunspell_proc = None;
        self.spawn_failed = false;
        self.on_mode_selected();

        // Note: QUERY is what redraws the badge. With no word to check the list is unchanged
        let had_note = self.results.get_note().is_some();
        if spell_query_word(query_str).is_none() && !had_note {
            return RedrawFlags::QUERY;
        }
        self.on_query_changed(query_str) | RedrawFlags::QUERY | RedrawFlags::FOOTER
    }

    fn on_query_changed(&mut self, query_str: &str) -> RedrawFlags {
        let old_note_str = self.results.get_note().map(str::to_owned);
        self.results.clear();
        self.results_generation = self.results_generation.wrapping_add(1);
        if let Some(word) = spell_query_word(query_str) {
            let start = Instant::now();
            self.check_word(word);
            if conf::debug::PRINT_LOAD_TIMES {
                println!("Spell-checked '{word}' in {} us", start.elapsed().as_micros());
            }
        }

        // Note: The footer only shows a note in some cases, so it's often the same as before
        let mut redraw_flags = RedrawFlags::PARTIAL_LIST_ROWS;
        if old_note_str.as_deref() != self.results.get_note() {
            redraw_flags |= RedrawFlags::FOOTER;
        }
        redraw_flags
    }

    fn change_selection(&mut self, request: SelectionChangeRequest) -> RedrawFlags {
        let num_rows = self.content_region.num_list_rows;
        let is_moved = self.results.apply_selection_request(request, num_rows);
        RedrawFlags::PARTIAL_LIST_ROWS.when(is_moved)
    }

    /// Copies the selected word to the clipboard (and notifies)
    fn on_copy(&mut self) {
        let Some(word_str) = self.results.get_selection() else {
            return;
        };
        match copy_to_clipboard(word_str) {
            Ok(()) => show_notification("Copied to clipboard", word_str, 3000),
            Err(err) => eprintln!("Failed to copy '{word_str}': {err}"),
        }
    }

    fn on_enter(&mut self, _query_str: &str) -> EnterAction {
        let Some(word_str) = self.results.get_selection() else {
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

    fn get_input_badge(&self) -> Option<InputBadge> {
        if self.locale_idx == 0 && !conf::spellcheck::SHOW_DEFAULT_BADGE {
            return None;
        }
        Some(InputBadge {
            text_str: self.get_locale_str(),
            bg_color_bgra: conf::spellcheck::LOCALE_BADGE_BG_BGRA,
            txt_color_bgr: sconf::INPUT_BADGE_TXT_BGR,
        })
    }

    fn get_content_regions(&self) -> ContentRegions {
        self.content_region
    }

    fn get_list_selection(&self) -> ListSelection {
        self.results.selection
    }

    fn get_total_rows(&self) -> usize {
        self.results.get_num_rows()
    }

    fn get_num_visible_rows(&self) -> usize {
        self.results.get_num_visible_rows(self.content_region.num_list_rows)
    }

    fn get_row_key(&self, slot: usize) -> Option<u32> {
        // Note: The key is the suggestion's position in the results, so it's only comparable while the results stay
        // the same. The generation (upper bits) changes on a query change, so then no key matches and every row is
        // drawn again (but rows that stay empty aren't touched)
        let scroll = self.results.selection.get_scroll();
        let position = ((scroll + slot) as u32).min(u16::MAX as u32);
        (slot < self.get_num_visible_rows()).then(|| (self.results_generation as u32) << 16 | position)
    }

    fn draw_row_parts(&mut self, renderer: &mut Renderer, slot: usize, parts: RowParts) {
        // Note: Rows are only text, so there are no static parts
        if !parts.contains(RowParts::TEXT) {
            return;
        }
        let mut visible_rows = self.results.get_visible_row_data(self.content_region.num_list_rows);
        if let Some((text_str, is_selected)) = visible_rows.nth(slot) {
            let row_rect = self.content_region.get_list_row_rect(slot);
            draw_spellcheck_row(renderer, slot, row_rect, text_str, is_selected);
        }
    }

    fn draw_footer(&mut self, renderer: &mut Renderer) {
        // Draw note text if needed
        if let Some(note_str) = self.results.get_note() {
            renderer.draw_footer_text(note_str, sconf::DIM_TXT_BGR, Overflow::EllipsisRight);
        }
    }
}

/// Enum used to encode the outcome of a spellcheck
#[derive(Debug, PartialEq, Eq)]
enum SpellcheckOutcome {
    Correct,
    Suggestions,
    NoSuggestions,
}

/// The word to spell-check: the last word of the query, or `None` if it's blank.
fn spell_query_word(query: &str) -> Option<&str> {
    query.split_whitespace().last()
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
struct SpellcheckResults {
    rows: PackedString,
    selection: ListSelection,
    results_note: String,
}

impl SpellcheckResults {
    fn new() -> Self {
        Self {
            rows: PackedString::with_capacity(96, 24), // Capacity picked by typical usage check
            selection: ListSelection::new_unselected(),
            results_note: String::new(),
        }
    }

    /// Empties the rows and note, and deselects everything
    fn clear(&mut self) {
        self.rows.clear();
        self.results_note.clear();
        self.selection.clear();
    }

    /// Fills in the rows or note for `word` from hunspell's output, selecting the first row if there is one.
    /// Expects to start out cleared. Returns false (leaving nothing to show) if the output couldn't be understood
    fn load_hunspell_output(&mut self, word: &str, output_str: &str) -> bool {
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

    fn set_unavailable_note(&mut self, locale_str: &str) {
        self.set_note(format_args!(
            "No answer from hunspell (is the {locale_str} dictionary installed?)"
        ));
    }

    fn set_spawn_failed_note(&mut self) {
        self.set_note(format_args!("Spellcheck requires install of: hunspell"));
    }

    fn get_num_rows(&self) -> usize {
        self.rows.get_num_strings()
    }

    /// How many rows `get_visible_row_data` gives
    fn get_num_visible_rows(&self, visible_rows: usize) -> usize {
        self.get_num_rows()
            .saturating_sub(self.selection.get_scroll())
            .min(visible_rows)
    }

    /// Up to `visible_rows` rows starting at the scroll position, each with its text
    /// and whether it is the selected one.
    fn get_visible_row_data(&self, visible_rows: usize) -> impl Iterator<Item = (&str, bool)> {
        self.rows
            .iter()
            .enumerate()
            .skip(self.selection.get_scroll())
            .take(visible_rows)
            .map(|(i, row_str)| (row_str, self.selection.is_selected(i)))
    }

    /// The highlighted text, or `None` if there are no rows.
    fn get_selection(&self) -> Option<&str> {
        let row_idx = self.selection.get_selected()?;
        self.rows.try_get(row_idx)
    }

    /// A message for the footer, set when there are no rows to show.
    fn get_note(&self) -> Option<&str> {
        (!self.results_note.is_empty()).then_some(&self.results_note)
    }

    /// Applies a selection change. Like the app list, single steps wrap around and bigger jumps stop at the ends.
    /// Returns true if the selection changed.
    fn apply_selection_request(&mut self, request: SelectionChangeRequest, visible_rows: usize) -> bool {
        self.selection.apply(request, self.get_num_rows(), visible_rows)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        PackedString, SelectionChangeRequest, SpellcheckOutcome, SpellcheckResults, parse_hunspell_output,
        spell_query_word,
    };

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
