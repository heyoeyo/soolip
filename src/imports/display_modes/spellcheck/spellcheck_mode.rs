use std::time::Instant;

use super::hunspell::HunspellProcess;
use super::results::SpellcheckResults;
use crate::imports;
use imports::config::{debug as dbgconf, shared as sconf, spellcheck as splconf};
use imports::display_modes::{ActiveMode, EnterAction, Mode, SelectionChangeRequest};

use imports::layout::{ContentRegions, Layout, Rect};
use imports::list_selection::ListSelection;
use imports::redraw::{RedrawFlags, RowParts};
use imports::rendering::{InputBadge, ModeIndicator, Renderer};
use imports::system_access::copy_to_clipboard_notified;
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

/// Helper used to get the word to spellcheck, None if blank
fn get_cleaned_query(query: &str) -> Option<&str> {
    query.split_whitespace().last()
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
        splconf::LOCALES[self.locale_idx]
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
        if splconf::LOCALES.len() < 2 {
            return RedrawFlags::NONE;
        }
        self.locale_idx = (self.locale_idx + 1) % splconf::LOCALES.len();

        // Note: Dropping the old process kills it. The new one loads its dictionary in the background
        self.hunspell_proc = None;
        self.spawn_failed = false;
        self.on_mode_selected();

        // Note: QUERY is what redraws the badge. With no word to check the list is unchanged
        let had_note = self.results.get_note().is_some();
        if get_cleaned_query(query_str).is_none() && !had_note {
            return RedrawFlags::QUERY;
        }
        self.on_query_changed(query_str) | RedrawFlags::QUERY | RedrawFlags::FOOTER
    }

    fn on_query_changed(&mut self, query_str: &str) -> RedrawFlags {
        let old_note_str = self.results.get_note().map(str::to_owned);
        self.results.clear();
        self.results_generation = self.results_generation.wrapping_add(1);
        if let Some(word) = get_cleaned_query(query_str) {
            let start = Instant::now();
            self.check_word(word);
            if dbgconf::PRINT_LOAD_TIMES {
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
        let _ = copy_to_clipboard_notified(word_str);
    }

    fn on_enter(&mut self, _query_str: &str) -> EnterAction {
        let Some(word_str) = self.results.get_selection() else {
            return EnterAction::Stay;
        };
        if copy_to_clipboard_notified(word_str).is_ok() {
            EnterAction::Exit
        } else {
            // Stay open on failure so the error isn't lost.
            EnterAction::Stay
        }
    }

    fn get_mode_indicator(&self) -> ModeIndicator<'_> {
        ModeIndicator::Glyph(ActiveMode::Spellcheck.get_trigger())
    }

    fn get_placeholder(&self) -> &'static str {
        splconf::PLACEHOLDER_TEXT
    }

    fn get_input_badge(&self) -> Option<InputBadge> {
        if self.locale_idx == 0 && !splconf::SHOW_DEFAULT_BADGE {
            return None;
        }
        Some(InputBadge {
            text_str: self.get_locale_str(),
            bg_color_bgra: splconf::LOCALE_BADGE_BG_BGRA,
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

#[cfg(test)]
mod tests {
    use super::get_cleaned_query;

    #[test]
    fn query_word_is_the_last_word() {
        assert_eq!(get_cleaned_query("teh"), Some("teh"));
        assert_eq!(get_cleaned_query("  some teh  "), Some("teh"));
    }

    #[test]
    fn no_query_word_when_blank() {
        assert_eq!(get_cleaned_query(""), None);
        assert_eq!(get_cleaned_query("   "), None);
    }
}
