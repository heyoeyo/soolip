mod listener;
pub use listener::ClipboardListener;

use std::collections::VecDeque;
use std::fmt::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::imports;
use imports::config as cfg;
use imports::layout::Rect;
use imports::list_selection::ListSelection;
use imports::modes::{EnterAction, Mode, SelectionChangeRequest};
use imports::renderer::Renderer;
use imports::system_access::copy_to_clipboard;

/// What a copied piece of text looks like, so entries can be shown (and later filtered) by kind
#[derive(Debug, Clone, Copy, PartialEq)]
enum EntryKind {
    Text,
    Url,
    Path,
}

impl EntryKind {
    /// Guesses the kind from the text alone. To keep this predictable, only text without any
    /// whitespace can be a URL or path (so a path containing a space is just text for now).
    fn classify(text_str: &str) -> Self {
        let trimmed_str = text_str.trim();
        if trimmed_str.is_empty() || trimmed_str.contains(char::is_whitespace) {
            return EntryKind::Text;
        }
        // Note: 'file://' links point at a file, so they count as paths rather than URLs
        let is_path = trimmed_str.starts_with("file://")
            || ["/", "~/", "./", "../"]
                .iter()
                .any(|prefix_str| trimmed_str.starts_with(prefix_str));
        if is_path {
            return EntryKind::Path;
        }
        if let Some((scheme_str, rest_str)) = trimmed_str.split_once("://")
            && is_url_scheme(scheme_str)
            && !rest_str.is_empty()
        {
            return EntryKind::Url;
        }
        EntryKind::Text
    }

    /// A short label drawn at the right of the row, or `None` for plain text
    fn get_indicator(self) -> Option<&'static str> {
        match self {
            EntryKind::Text => None,
            EntryKind::Url => Some("U"),
            EntryKind::Path => Some("P"),
        }
    }
}

/// A URL scheme starts with a letter, followed by letters, digits, '+', '-' or '.'
fn is_url_scheme(scheme_str: &str) -> bool {
    let mut char_iter = scheme_str.chars();
    char_iter.next().is_some_and(|c| c.is_ascii_alphabetic())
        && char_iter.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// Current time as unix seconds (0 if the system clock is somehow set before 1970)
fn get_unix_seconds_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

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

struct ClipboardEntry {
    text_str: String,
    kind: EntryKind,
    timestamp: u64,
}

impl ClipboardEntry {
    fn new(text_str: &str) -> Self {
        Self {
            text_str: text_str.to_string(),
            kind: EntryKind::classify(text_str),
            timestamp: get_unix_seconds_now(),
        }
    }
}

/// Clipboard history mode: past copies (newest first), filtered by the query, where Enter copies the selected one
/// again.
pub struct ClipboardMode {
    entries: VecDeque<ClipboardEntry>, // Newest first
    order: Vec<usize>,                 // Indices into `entries` matching the query, newest first
    selection: ListSelection,          // Rows are positions in `order` (not indices into `entries`)
    footer_buf: String,                // Scratch space for the footer's text (age and size), re-used on every draw
    query_lower_buf: String,           // Scratch space for the lowercase query while filtering
    entry_lower_buf: String,           // Scratch space for each entry's lowercase text while filtering
}

impl ClipboardMode {
    pub fn new() -> Self {
        Self {
            entries: VecDeque::with_capacity(cfg::CLIPBOARD_MAX_ENTRIES + 1),
            order: Vec::with_capacity(cfg::CLIPBOARD_MAX_ENTRIES + 1),
            selection: ListSelection::new(),
            footer_buf: String::with_capacity(32),
            query_lower_buf: String::with_capacity(64),
            entry_lower_buf: String::with_capacity(256),
        }
    }

    /// Records a new copy as the newest entry, then re-applies `query_str` so the list is up to date.
    /// Copying text that's already in the history moves it to the top instead of duplicating it.
    pub fn add_entry(&mut self, text_str: &str, query_str: &str) {
        self.entries.retain(|entry| entry.text_str != text_str);
        self.entries.push_front(ClipboardEntry::new(text_str));
        self.entries.truncate(cfg::CLIPBOARD_MAX_ENTRIES);
        self.order_by_query(query_str);
    }

    /// Recomputes which entries contain `query_str` (case-insensitive), keeping their newest-first order.
    /// The selection goes back to the top match, since the old row may now hold a different entry.
    fn order_by_query(&mut self, query_str: &str) {
        self.order.clear();
        if query_str.is_empty() {
            // Note: Everything matches, so skip lowercasing every entry
            self.order.extend(0..self.entries.len());
        } else {
            write_lowercase(&mut self.query_lower_buf, query_str);
            for (entry_idx, entry) in self.entries.iter().enumerate() {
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
        self.order.get(row_idx).map(|&entry_idx| &self.entries[entry_idx])
    }
}

impl Mode for ClipboardMode {
    fn on_query_changed(&mut self, query_str: &str) {
        self.order_by_query(query_str);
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
        let visible_iter = self
            .order
            .iter()
            .enumerate()
            .skip(self.selection.get_scroll())
            .take(cfg::NUM_ROWS);

        for (row_idx, &entry_idx) in visible_iter {
            let entry = &self.entries[entry_idx];
            let row_rect = renderer.layout.list_row(row_idx - self.selection.get_scroll());
            let content_rect = row_rect.inset(cfg::LIST_ROW_PADDING_X, 0);
            if self.selection.is_selected(row_idx) {
                renderer.draw_selected_region(row_rect.inset(cfg::LIST_HIGHLIGHT_INSET_X, cfg::LIST_HIGHLIGHT_INSET_Y));
            }

            // Only the first line is shown, and the kind indicator keeps its own space at the right
            let text_rect = Rect { w: content_rect.w - cfg::CLIPBOARD_KIND_W, ..content_rect };
            let first_line_str = entry.text_str.lines().next().unwrap_or("");
            let preview_str = renderer.list_text.truncate_to_width(first_line_str, text_rect.w);
            renderer
                .list_text
                .draw_text(&mut renderer.display_buffer, &preview_str, text_rect, None);

            if let Some(indicator_str) = entry.kind.get_indicator() {
                renderer.list_text.draw_text_right(
                    &mut renderer.display_buffer,
                    indicator_str,
                    content_rect,
                    Some(cfg::DIM_TXT_COLOR_BGR),
                );
            }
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
    use super::{ClipboardMode, EntryKind, write_age_and_size, write_lowercase};
    use crate::imports::config as cfg;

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

    #[test]
    fn classifies_urls() {
        for url_str in [
            "https://example.com",
            "http://localhost:8080/a?b=c",
            "ssh://git@host/repo.git",
        ] {
            assert_eq!(EntryKind::classify(url_str), EntryKind::Url, "'{url_str}'");
        }
        // Surrounding whitespace (e.g. a trailing newline from a terminal copy) doesn't matter
        assert_eq!(EntryKind::classify("https://example.com\n"), EntryKind::Url);
    }

    #[test]
    fn classifies_paths() {
        for path_str in ["/usr/bin/env", "~/notes.txt", "./run.sh", "../up", "file:///tmp/a.png"] {
            assert_eq!(EntryKind::classify(path_str), EntryKind::Path, "'{path_str}'");
        }
    }

    #[test]
    fn everything_else_is_text() {
        for text_str in [
            "",
            "   ",
            "hello",
            "hello world",
            "see https://example.com",
            "/ is the root",
            "://nothing",
            "1http://x",
            "http://",
        ] {
            assert_eq!(EntryKind::classify(text_str), EntryKind::Text, "'{text_str}'");
        }
    }

    fn mode_with_entries(text_strs: &[&str]) -> ClipboardMode {
        let mut mode = ClipboardMode::new();
        // Note: Oldest first, so the last one added ends up on top
        for text_str in text_strs.iter().rev() {
            mode.add_entry(text_str, "");
        }
        mode
    }

    #[test]
    fn add_entry_puts_newest_first_and_dedups() {
        let mut mode = mode_with_entries(&["b", "a"]);
        mode.add_entry("a", "");
        mode.add_entry("c", "");
        let text_strs: Vec<&str> = mode.entries.iter().map(|entry| entry.text_str.as_str()).collect();
        assert_eq!(text_strs, ["c", "a", "b"]);
        assert_eq!(mode.order, [0, 1, 2]);
    }

    #[test]
    fn add_entry_respects_cap_and_query() {
        let mut mode = ClipboardMode::new();
        for copy_idx in 0..cfg::CLIPBOARD_MAX_ENTRIES + 5 {
            mode.add_entry(&format!("entry {copy_idx}"), "");
        }
        assert_eq!(mode.entries.len(), cfg::CLIPBOARD_MAX_ENTRIES);
        assert_eq!(mode.entries.back().unwrap().text_str, "entry 5");

        // A new copy that doesn't match the current query is stored, but not shown
        mode.add_entry("other", "entry");
        assert_eq!(mode.entries.len(), cfg::CLIPBOARD_MAX_ENTRIES);
        assert!(!mode.order.contains(&0));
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
        assert!(
            mode.order
                .iter()
                .all(|&entry_idx| mode.entries[entry_idx].text_str.to_lowercase().contains("https://"))
        );

        mode.order_by_query("no stub entry has this text");
        assert!(mode.order.is_empty());
        assert!(mode.get_selected_entry().is_none());
    }
}
