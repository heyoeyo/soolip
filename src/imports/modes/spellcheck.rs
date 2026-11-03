use crate::imports;
use imports::config as cfg;
use imports::launch::{copy_to_clipboard, show_notification};
use imports::modes::{EnterAction, Mode, NavigateCommand};
use imports::renderer::Renderer;
use imports::spellcheck::{SpellcheckResults, spell_query_word};

/// Spell-check mode: suggestions for the last word typed, where Enter copies the selected one.
pub struct SpellcheckMode {
    results: Option<SpellcheckResults>, // None until a word has been typed, which shows a blank list
}

impl SpellcheckMode {
    pub fn new() -> Self {
        Self { results: None }
    }
}

impl Mode for SpellcheckMode {
    fn on_query_changed(&mut self, query_str: &str) {
        self.results = spell_query_word(query_str).map(SpellcheckResults::for_word);
    }

    fn navigate(&mut self, nav: NavigateCommand) -> bool {
        let Some(results) = &mut self.results else {
            return false;
        };
        match nav {
            NavigateCommand::Rows(delta) => results.move_selection(delta, cfg::NUM_ROWS),
            NavigateCommand::ToStart => results.move_selection_to_start(cfg::NUM_ROWS),
            NavigateCommand::ToEnd => results.move_selection_to_end(cfg::NUM_ROWS),
        }
    }

    fn on_enter(&mut self, _query_str: &str) -> EnterAction {
        let Some(word_str) = self.results.as_ref().and_then(|list| list.selection()) else {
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

    fn draw(&mut self, renderer: &mut Renderer) {
        let Some(results) = &self.results else {
            return;
        };

        // Spell-check rows: plain text, no icons
        for (row, (text_str, is_selected)) in results.rows(cfg::NUM_ROWS).enumerate() {
            let row_rect = renderer.layout.list_row(row);
            let content_rect = row_rect.inset(cfg::LIST_ROW_PADDING_X, 0);
            if is_selected {
                renderer.display_buffer.fill_rect(
                    row_rect.inset(cfg::LIST_HIGHLIGHT_INSET_X, cfg::LIST_HIGHLIGHT_INSET_Y),
                    cfg::LIST_SELECTED_BG_COLOR_BGRA,
                );
            }
            renderer
                .list_text
                .draw_text_center(&mut renderer.display_buffer, text_str, content_rect, None);
        }

        // Draw note text if needed
        let (is_note_ok, note_str) = results.get_note();
        if is_note_ok {
            let footer_text_rect = renderer.layout.footer.inset(cfg::FOOTER_PADDING_X, 0);
            renderer.footer_text.draw_text(
                &mut renderer.display_buffer,
                note_str,
                footer_text_rect,
                Some(cfg::DIM_TXT_COLOR_BGR),
            );
        }
    }
}
