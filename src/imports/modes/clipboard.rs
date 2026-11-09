mod listener;
mod store;
pub use listener::ClipboardListener;
pub use store::{ClipboardStore, get_history_path};

use std::fmt::Write;

use crate::imports;
use imports::config as cfg;
use imports::instance_lock::check_is_daemon_running;
use imports::list_selection::ListSelection;
use imports::modes::{EnterAction, Mode, SelectionChangeRequest};
use imports::renderer::{InputBadge, Renderer};
use imports::system_access::copy_to_clipboard;
use store::{ClipboardEntry, get_unix_seconds_now};

/// Writes a human readable age/timestamp into a re-usable buffer (out_buf)
fn write_age_and_size(out_buf: &mut String, age_secs: u64, num_bytes: usize) {
    // Note: Writing to a String can't fail, so the results are ignored
    let _ = match age_secs {
        0..=2 => write!(out_buf, "just now"),
        3..=59 => write!(out_buf, "{:>3}s ago", age_secs),
        60..=3599 => write!(out_buf, "{:>3}m ago", age_secs / 60),
        3600..=86399 => write!(out_buf, "{:>3}h ago", age_secs / 3600),
        _ => write!(out_buf, "{:>3}d ago", age_secs / 86400),
    };

    let _ = write!(out_buf, " | {num_bytes} bytes");
}

/// Replaces the contents of `out_buf` with a lowercase copy of `text_str`
/// Note: Works char-by-char (unlike `str::to_lowercase`), so a final 'Σ' isn't given its special word-end form
fn write_lowercase(out_buf: &mut String, text_str: &str) {
    out_buf.clear();
    out_buf.extend(text_str.chars().flat_map(char::to_lowercase));
}

/// Clipboard history mode: past copies (newest first), filtered by the query, where Enter copies the selected one
/// again. The history is recorded by the clipboard daemon, this only shows what was loaded when it was created.
pub struct ClipboardMode {
    store: ClipboardStore,    // The history, newest first
    is_daemon_running: bool,  // Checked once at start-up, indicates if clipboard history is active
    order: Vec<usize>,        // Indices into the store's entries matching the query, newest first
    selection: ListSelection, // Rows are positions in `order` (not indices into the entries)
    footer_buf: String,       // Scratch space for the footer's text (age and size), re-used on every draw
    query_lower_buf: String,  // Scratch space for the lowercase query while filtering
    entry_lower_buf: String,  // Scratch space for each entry's lowercase text while filtering
}

impl ClipboardMode {
    /// Shows the history saved by the daemon (empty if there isn't any, e.g. the daemon isn't running)
    pub fn new() -> Self {
        Self::from_store(ClipboardStore::load_from_history_file())
    }

    pub fn from_store(store: ClipboardStore) -> Self {
        let mut mode = Self {
            store,
            is_daemon_running: check_is_daemon_running(),
            order: Vec::with_capacity(cfg::CLIPBOARD_MAX_ENTRIES + 1),
            selection: ListSelection::new(),
            footer_buf: String::with_capacity(32),
            query_lower_buf: String::with_capacity(64),
            entry_lower_buf: String::with_capacity(256),
        };
        mode.order_by_query("");
        mode
    }

    /// Recomputes which entries contain `query_str` (case-insensitive), keeping their newest-first order.
    /// The selection goes back to the top match, since the old row may now hold a different entry.
    fn order_by_query(&mut self, query_str: &str) {
        let entries = self.store.get_entries();
        self.order.clear();
        if query_str.is_empty() {
            // Note: Everything matches, so skip lowercasing every entry
            self.order.extend(0..entries.len());
        } else {
            write_lowercase(&mut self.query_lower_buf, query_str);
            for (entry_idx, entry) in entries.iter().enumerate() {
                write_lowercase(&mut self.entry_lower_buf, &entry.text_str);
                if self.entry_lower_buf.contains(self.query_lower_buf.as_str()) {
                    self.order.push(entry_idx);
                }
            }
        }
        self.selection.select_first();
    }

    fn get_selected_entry(&self) -> Option<&ClipboardEntry> {
        let row_idx = self.selection.get_selected()?;
        self.order
            .get(row_idx)
            .map(|&entry_idx| &self.store.get_entries()[entry_idx])
    }
}

impl Mode for ClipboardMode {
    fn on_query_changed(&mut self, query_str: &str) {
        self.order_by_query(query_str);
    }

    fn get_input_badge(&self) -> Option<InputBadge> {
        (!self.is_daemon_running).then_some(InputBadge {
            text_str: "OFF",
            bg_color_bgra: cfg::INPUT_BADGE_OFF_BG_COLOR_BGRA,
            txt_color_bgr: cfg::INPUT_BADGE_TXT_COLOR_BGR,
        })
    }

    fn change_selection(&mut self, request: SelectionChangeRequest) -> bool {
        let num_rows = self.order.len();
        match request {
            SelectionChangeRequest::JumpRows(delta) => self.selection.move_by(delta, num_rows, cfg::NUM_ROWS),
            SelectionChangeRequest::ToStart => self.selection.move_to_start(num_rows, cfg::NUM_ROWS),
            SelectionChangeRequest::ToEnd => self.selection.move_to_end(num_rows, cfg::NUM_ROWS),
        }
    }

    fn on_enter(&mut self, _query_str: &str) -> EnterAction {
        let Some(entry) = self.get_selected_entry() else {
            return EnterAction::Stay;
        };
        match copy_to_clipboard(&entry.text_str) {
            Ok(()) => EnterAction::Exit,
            // Stay open on failure so the error isn't lost.
            Err(err) => {
                eprintln!("Failed to copy clipboard entry: {err}");
                EnterAction::Stay
            }
        }
    }

    fn draw(&mut self, renderer: &mut Renderer) {
        let entries = self.store.get_entries();
        let visible_iter = self
            .order
            .iter()
            .enumerate()
            .skip(self.selection.get_scroll())
            .take(cfg::NUM_ROWS);

        for (row_idx, &entry_idx) in visible_iter {
            let entry = &entries[entry_idx];
            let row_rect = renderer.layout.list_row(row_idx - self.selection.get_scroll());
            let content_rect = row_rect.inset(cfg::LIST_ROW_PADDING_X, 0);
            if self.selection.is_selected(row_idx) {
                renderer.draw_selected_region(row_rect.inset(cfg::LIST_HIGHLIGHT_INSET_X, cfg::LIST_HIGHLIGHT_INSET_Y));
            }

            // The kind icon is vertically centered at the left, like the app icons in the app list
            let icon_y = content_rect.y + (content_rect.h - cfg::ICON_SIZE) / 2;
            renderer.display_buffer.draw_icon(
                renderer.icons.get_reserved_pixels(entry.kind.get_icon()),
                cfg::ICON_SIZE,
                (content_rect.x, icon_y),
            );

            // Only the first line is shown
            let text_rect = content_rect.skip_left(cfg::ICON_SIZE + cfg::ICON_TEXT_GAP);
            let first_line_str = entry.text_str.lines().next().unwrap_or("");
            let preview_str = renderer.list_text.truncate_to_width(first_line_str, text_rect.w);
            renderer
                .list_text
                .draw_text(&mut renderer.display_buffer, &preview_str, text_rect, None);
        }

        // Show how long ago the selected entry was copied, and its size, in the footer
        // Note: These are worked out first, since `get_selected_entry` borrows all of `self`
        let selected_info = self.get_selected_entry().map(|entry| {
            let age_secs = get_unix_seconds_now().saturating_sub(entry.timestamp);
            (age_secs, entry.text_str.len())
        });
        if let Some((age_secs, num_bytes)) = selected_info {
            self.footer_buf.clear();
            write_age_and_size(&mut self.footer_buf, age_secs, num_bytes);
            let footer_text_rect = renderer.layout.footer.inset(cfg::FOOTER_PADDING_X, 0);
            renderer.footer_text.draw_text(
                &mut renderer.display_buffer,
                &self.footer_buf,
                footer_text_rect,
                Some(cfg::DIM_TXT_COLOR_BGR),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ClipboardMode, ClipboardStore, write_age_and_size, write_lowercase};

    #[test]
    fn formats_ages_and_bytes() {
        for (age_secs, expected_str) in [
            (0, "just now | 0 bytes"),
            (2, "just now | 0 bytes"),
            (3, "  3s ago | 0 bytes"),
            (59, " 59s ago | 0 bytes"),
            (60, "  1m ago | 0 bytes"),
            (3599, " 59m ago | 0 bytes"),
            (3600, "  1h ago | 0 bytes"),
            (86399, " 23h ago | 0 bytes"),
            (86400, "  1d ago | 0 bytes"),
            (86400 * 10 + 5, " 10d ago | 0 bytes"),
        ] {
            let mut age_buf = String::new();
            write_age_and_size(&mut age_buf, age_secs, 0);
            assert_eq!(age_buf, expected_str, "age_secs = {age_secs}");
        }
    }

    #[test]
    fn writes_lowercase_over_old_contents() {
        let mut lower_buf = String::from("old contents");
        write_lowercase(&mut lower_buf, "HeLLo ÄÖ");
        assert_eq!(lower_buf, "hello äö");
    }

    fn mode_with_entries(text_strs: &[&str]) -> ClipboardMode {
        let mut store = ClipboardStore::new();
        // Note: Oldest first, so the last one added ends up on top
        for text_str in text_strs.iter().rev() {
            store.add_entry(text_str);
        }
        ClipboardMode::from_store(store)
    }

    #[test]
    fn starts_with_every_entry_shown() {
        let mode = mode_with_entries(&["b", "a"]);
        assert_eq!(mode.order, [0, 1]);
        assert!(mode.get_selected_entry().is_some());
        assert!(mode_with_entries(&[]).get_selected_entry().is_none());
    }

    #[test]
    fn query_filters_case_insensitively_in_order() {
        let mut mode = mode_with_entries(&[
            "https://example.com/a",
            "/home/user/main.rs",
            "cargo test",
            "HTTPS://shouty.example",
        ]);
        let all_count = mode.order.len();
        assert!(all_count > 2);

        mode.order_by_query("HTTPS://");
        assert!(mode.order.len() < all_count);
        assert!(mode.order.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(mode.order.iter().all(|&entry_idx| {
            let text_str = &mode.store.get_entries()[entry_idx].text_str;
            text_str.to_lowercase().contains("https://")
        }));

        mode.order_by_query("no stub entry has this text");
        assert!(mode.order.is_empty());
        assert!(mode.get_selected_entry().is_none());
    }
}
