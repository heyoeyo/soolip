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
use store::{ClipboardEntry, EntryKind, get_unix_seconds_now};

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

/// Creates preview text (e.g. text shown in a single row on UI) for a clipboard entry
/// -> Indicators replace newlines, tabs and leading spaces for readability (e.g. literal '\n')
fn write_plain_text_preview_str(text_str: &str) -> String {
    // Initialize storage for output
    let capacity = text_str.len().min(cfg::CLIPBOARD_PREVIEW_MAX_CHARS);
    let mut preview_str = String::with_capacity(capacity);
    let mut num_charspace_remaining = capacity.max(20); // 'max' to account for short text that requires add '\\' chars

    // First check: If text starts with leading spaces, we want the preview to instead show an indicator
    // For example: '          Some text' becomes '\s Some text'
    // -> As a special case, we don't do this for a single leading space!
    const SPACES_MARKER_STR: &str = "\\s ";
    let after_spaces_str = text_str.trim_start_matches(' ');
    let body_str = if text_str.len() - after_spaces_str.len() >= 2 {
        preview_str.push_str(SPACES_MARKER_STR);
        num_charspace_remaining -= SPACES_MARKER_STR.len();
        after_spaces_str
    } else {
        text_str
    };

    // Now copy remaining characters into output (until it's full), replacing newline/tabs etc. with indicators
    for ch in body_str.chars() {
        let escaped_ch = match ch {
            '\t' => Some('t'),
            '\r' => Some('r'),
            '\n' => Some('n'),
            _ => None,
        };

        // Stop building preview if we run out of space
        let num_chars_to_write = if escaped_ch.is_some() { 2 } else { 1 };
        if num_chars_to_write > num_charspace_remaining {
            break;
        }

        // Add characters to output
        match escaped_ch {
            Some(escaped_letter) => {
                preview_str.push('\\');
                preview_str.push(escaped_letter);
            }
            None => preview_str.push(ch),
        }
        num_charspace_remaining -= num_chars_to_write;
    }

    preview_str
}

/// Creates preview text for a path entry. Unlike `write_plain_text_preview_str`, the end (file/folder name) of
/// the path is the important part, so if it's too long it's the start that gets dropped. We also don't need to
/// replace special characters (like \n or \t) for paths
fn write_path_preview_str(text_str: &str) -> String {
    // Note: The nth-from-last char is where the final `CLIPBOARD_PREVIEW_MAX_CHARS` chars start (if there are that
    // many)
    let trimmed_str = text_str.trim();
    let keep_from_byte = trimmed_str
        .char_indices()
        .rev()
        .nth(cfg::CLIPBOARD_PREVIEW_MAX_CHARS - 1)
        .map_or(0, |(char_idx, _)| char_idx);
    trimmed_str[keep_from_byte..].to_string()
}

/// Creates preview text for a url entry. The start (scheme and domain) is the important part, so if it's too long it's
/// the end that gets dropped. We also don't need to replace special characters (like \n or \t) for urls
fn write_url_preview_str(text_str: &str) -> String {
    let trimmed_str = text_str.trim();
    let keep_until_byte = trimmed_str
        .char_indices()
        .nth(cfg::CLIPBOARD_PREVIEW_MAX_CHARS)
        .map_or(trimmed_str.len(), |(char_idx, _)| char_idx);
    trimmed_str[..keep_until_byte].to_string()
}

/// Clipboard history mode: past copies (newest first), filtered by the query, where Enter copies the selected one
/// again. The history is recorded by the clipboard daemon, this only shows what was loaded when it was created.
pub struct ClipboardMode {
    store: ClipboardStore,     // The history, newest first
    preview_strs: Vec<String>, // Row text for each store entry (same order), also what the filter searches
    is_daemon_running: bool,   // Checked once at start-up, indicates if clipboard history is active
    order: Vec<usize>,         // Indices into the store's entries matching the query, newest first
    selection: ListSelection,  // Rows are positions in `order` (not indices into the entries)
    footer_buf: String,        // Scratch space for the footer's text (age and size), re-used on every draw
    query_lower_buf: String,   // Scratch space for the lowercase query while filtering
    entry_lower_buf: String,   // Scratch space for each entry's lowercase text while filtering
}

impl ClipboardMode {
    /// Shows the history saved by the daemon (empty if there isn't any, e.g. the daemon isn't running)
    pub fn new() -> Self {
        Self::from_store(ClipboardStore::load_from_history_file())
    }

    pub fn from_store(store: ClipboardStore) -> Self {
        let preview_strs = store
            .get_entries()
            .iter()
            .map(|entry| match entry.kind {
                EntryKind::Path => write_path_preview_str(&entry.text_str),
                EntryKind::Url => write_url_preview_str(&entry.text_str),
                _ => write_plain_text_preview_str(&entry.text_str),
            })
            .collect();
        let mut mode = Self {
            store,
            preview_strs,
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
            for (entry_idx, preview_str) in self.preview_strs.iter().enumerate() {
                write_lowercase(&mut self.entry_lower_buf, preview_str);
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

            // The preview is a single line, so it only needs fitting to the row's width
            // Note: Paths lose their start instead of their end, so the file name stays visible
            let text_rect = content_rect.skip_left(cfg::ICON_SIZE + cfg::ICON_TEXT_GAP);
            let preview_str = &self.preview_strs[entry_idx];
            let fitted_str = match entry.kind {
                EntryKind::Path => renderer.list_text.truncate_to_width_from_left(preview_str, text_rect.w),
                _ => renderer
                    .list_text
                    .truncate_to_width_from_right(preview_str, text_rect.w),
            };
            renderer
                .list_text
                .draw_text(&mut renderer.display_buffer, &fitted_str, text_rect, None);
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
    use super::{
        ClipboardMode, ClipboardStore, cfg, write_age_and_size, write_lowercase, write_path_preview_str,
        write_plain_text_preview_str, write_url_preview_str,
    };

    #[test]
    fn url_preview_keeps_the_start() {
        assert_eq!(write_url_preview_str("https://example.com/a"), "https://example.com/a");
        assert_eq!(write_url_preview_str("https://example.com\n"), "https://example.com");

        // Too long: the end is dropped (on a char boundary), so the domain survives
        let long_url_str = format!(
            "https://example.com/{}é",
            "a".repeat(cfg::CLIPBOARD_PREVIEW_MAX_CHARS * 2)
        );
        let preview_str = write_url_preview_str(&long_url_str);
        assert_eq!(preview_str.chars().count(), cfg::CLIPBOARD_PREVIEW_MAX_CHARS);
        assert!(preview_str.starts_with("https://example.com/a"));

        // Note: Exactly at the cap isn't cut
        let exact_url_str = format!("https://{}", "é".repeat(cfg::CLIPBOARD_PREVIEW_MAX_CHARS - 8));
        assert_eq!(write_url_preview_str(&exact_url_str), exact_url_str);
    }

    #[test]
    fn path_preview_keeps_the_end() {
        assert_eq!(write_path_preview_str("/some/path/file.txt"), "/some/path/file.txt");

        // Too long: the start is dropped (on a char boundary), so the file name survives
        let long_path_str = format!("/{}/é/file.txt", "a".repeat(cfg::CLIPBOARD_PREVIEW_MAX_CHARS * 2));
        let preview_str = write_path_preview_str(&long_path_str);
        assert_eq!(preview_str.chars().count(), cfg::CLIPBOARD_PREVIEW_MAX_CHARS);
        assert!(preview_str.ends_with("/é/file.txt"));

        // Note: Exactly at the cap isn't cut
        let exact_path_str = format!("/{}", "é".repeat(cfg::CLIPBOARD_PREVIEW_MAX_CHARS - 1));
        assert_eq!(write_path_preview_str(&exact_path_str), exact_path_str);
    }

    fn get_preview(text_str: &str) -> String {
        write_plain_text_preview_str(text_str)
    }

    #[test]
    fn preview_marks_leading_blank_space() {
        assert_eq!(get_preview("plain"), "plain");
        assert_eq!(get_preview(""), "");
        // Note: Only a run of 2+ spaces is replaced, a single one is left as is
        assert_eq!(get_preview("    indented"), "\\s indented");
        assert_eq!(get_preview("  two"), "\\s two");
        assert_eq!(get_preview(" single"), " single");
        assert_eq!(get_preview("   "), "\\s ");
        // Note: Leading tabs and newlines are kept (escaped), and spaces after them aren't replaced
        assert_eq!(get_preview("\t\tindented"), "\\t\\tindented");
        assert_eq!(get_preview("\t    foo"), "\\t    foo");
        assert_eq!(get_preview("   \n\t"), "\\s \\n\\t");
        assert_eq!(get_preview(" \t\n  mixed"), " \\t\\n  mixed");
    }

    #[test]
    fn preview_escapes_special_chars() {
        assert_eq!(get_preview("a\tb"), "a\\tb");
        assert_eq!(get_preview("a\r\nb"), "a\\r\\nb");
        // Note: The original text is untouched, only the preview is modified
        assert_eq!(get_preview("end\n"), "end\\n");
    }

    #[test]
    fn query_matches_preview_text_only() {
        let mut mode = mode_with_entries(&["   indented", "one\ntwo"]);
        mode.order_by_query("\\n");
        assert_eq!(mode.order, [1]);
        mode.order_by_query("\\s");
        assert_eq!(mode.order, [0]);
        // Note: The replaced run of spaces can't be matched as spaces
        mode.order_by_query("   indented");
        assert!(mode.order.is_empty());
    }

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
