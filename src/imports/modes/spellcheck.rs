use crate::imports;
use imports::config as cfg;
use imports::launch::{copy_to_clipboard, show_notification};
use imports::modes::{EnterAction, Mode, NavigateCommand};
use imports::renderer::Renderer;
use imports::spellcheck::{SpellList, spell_query_word};

/// Spell-check mode: suggestions for the last word typed, where Enter copies the selected one.
pub struct SpellcheckMode {
    spell_list: Option<SpellList>, // None until a word has been typed, which shows a blank list
}

impl SpellcheckMode {
    pub fn new() -> Self {
        Self { spell_list: None }
    }
}

impl Mode for SpellcheckMode {
    fn on_query_changed(&mut self, query_str: &str) {
        self.spell_list = spell_query_word(query_str).map(SpellList::for_word);
    }

    fn navigate(&mut self, nav: NavigateCommand) -> bool {
        let Some(spell_list) = &mut self.spell_list else {
            return false;
        };
        match nav {
            NavigateCommand::Rows(delta) => spell_list.move_selection(delta, cfg::NUM_ROWS),
            NavigateCommand::ToStart => spell_list.move_selection_to_start(cfg::NUM_ROWS),
            NavigateCommand::ToEnd => spell_list.move_selection_to_end(cfg::NUM_ROWS),
        }
    }

    fn on_enter(&mut self, _query_str: &str) -> EnterAction {
        let Some(word_str) = self.spell_list.as_ref().and_then(|list| list.selection()) else {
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
        let Some(spell_list) = &self.spell_list else {
            return;
        };

        // Spell-check rows: plain text, no icons
        for (row, (text_str, is_selected)) in spell_list.rows(cfg::NUM_ROWS).enumerate() {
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

        if let Some(note_str) = spell_list.note() {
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
