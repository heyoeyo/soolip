mod listener;
pub use listener::ClipboardListener;

use crate::imports;
use imports::config as cfg;
use imports::layout::Rect;
use imports::list_selection::ListSelection;
use imports::modes::{EnterAction, Mode, SelectionChangeRequest};
use imports::renderer::Renderer;
use imports::system_access::copy_to_clipboard;

// Note: Placeholder history (newest first) until entries come from a background process that records copies
const STUB_ENTRIES: &[&str] = &[
    "https://doc.rust-lang.org/book/ch07-00-managing-growing-projects-with-packages-crates-and-modules.html",
    "/home/user/test_project/src/main.rs",
    "cargo test --release",
    "~/.config/hypr/hyprland.conf",
    "Meeting moved to Thursday at 3pm",
    "https://wayland.app/protocols/wlr-data-control-unstable-v1",
    "file:///tmp/screenshot.png",
    "fn main() {\n    println!(\"hello\");\n}",
    "./target/debug/launcher",
    "ssh://git@example.com/repo.git",
];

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

struct ClipboardEntry {
    text_str: String,
    text_lower: String, // Lowercase copy of the text, for filtering by keystroke
    kind: EntryKind,
}

impl ClipboardEntry {
    fn new(text_str: &str) -> Self {
        Self {
            text_str: text_str.to_string(),
            text_lower: text_str.to_lowercase(),
            kind: EntryKind::classify(text_str),
        }
    }
}

/// Clipboard history mode: past copies (newest first), filtered by the query, where Enter copies the selected one
/// again.
pub struct ClipboardMode {
    entries: Vec<ClipboardEntry>,
    order: Vec<usize>,        // Indices into `entries` matching the query, newest first
    selection: ListSelection, // Rows are positions in `order` (not indices into `entries`)
}

impl ClipboardMode {
    pub fn new() -> Self {
        let entries: Vec<ClipboardEntry> = STUB_ENTRIES
            .iter()
            .map(|text_str| ClipboardEntry::new(text_str))
            .collect();
        let mut mode = Self {
            order: Vec::with_capacity(entries.len()),
            entries,
            selection: ListSelection::new(),
        };
        mode.order_by_query("");
        mode
    }

    /// Recomputes which entries contain `query_str` (case-insensitive), keeping their newest-first order.
    /// The selection goes back to the top match, since the old row may now hold a different entry.
    fn order_by_query(&mut self, query_str: &str) {
        let query_lower = query_str.to_lowercase();
        self.order.clear();
        self.order.extend(
            self.entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| entry.text_lower.contains(&query_lower))
                .map(|(entry_idx, _)| entry_idx),
        );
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
    }
}

#[cfg(test)]
mod tests {
    use super::{ClipboardMode, EntryKind};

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

    #[test]
    fn query_filters_case_insensitively_in_order() {
        let mut mode = ClipboardMode::new();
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
