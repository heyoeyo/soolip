use std::fmt::Write;
use std::path::PathBuf;

use super::ClipboardStore;
use super::store::{ClipboardEntry, EntryKind, get_favorites_path, get_unix_seconds_now};
use super::ui_icons::{CBUiIcons, UiIconData};

use crate::imports;
use imports::caching::cb_icon_cache::clear_cb_icon_cache_file;
use imports::config::{clipboard as cbconf, debug as dbgconf, shared as sconf};
use imports::daemon::ipc::{DaemonRequest, send_request};
use imports::display_modes::{EnterAction, Mode, SelectionChangeRequest};
use imports::instance_lock::check_is_daemon_running;
use imports::layout::{ContentRegions, ListRowRegions, Rect};
use imports::list_selection::ListSelection;
use imports::packed_string::PackedString;
use imports::query_match::get_match_score;
use imports::query_narrowing::{CandidateIdx, QueryNarrowing};
use imports::redraw::{RedrawFlags, RowParts};
use imports::rendering::{InputBadge, ModeIndicator, Renderer};
use imports::system_access::{copy_to_clipboard, show_notification};
use imports::text_rendering::{Overflow, pick_text_color};

const PREVIEW_INK_PART: usize = 0; // The preview's index in a row's text slots (see `Renderer::row_text_slots`)
const ICON_PART: usize = 1; // The kind icon's index in a row's text slots (tracked like text, so it can be copied)

/// Where each part of a clipboard row goes (it has no indicator cell)
fn get_clipboard_row_regions(row_rect: Rect) -> ListRowRegions {
    ListRowRegions::new(row_rect, sconf::DRAW_ICONS, 0)
}

/// Draws the kind icon for a clipboard entry on the far left of `row_rect`
fn draw_clipboard_icon(
    renderer: &mut Renderer,
    ui_icons: &CBUiIcons,
    row_slot: usize,
    row_rect: Rect,
    kind: EntryKind,
) {
    if !sconf::DRAW_ICONS {
        return;
    }
    let row_regions = get_clipboard_row_regions(row_rect);
    // Note: The icon is centered in the same slot the app icons use, so the text lines up
    let kind_icon = ui_icons.get_kind_icon(kind);
    let icon_size_px = kind_icon.get_size_px();
    let changed_rect =
        renderer.list.row_ink_slots[row_slot][ICON_PART].redraw(&mut renderer.overlay.buffer, |buffer| {
            Some(buffer.draw_icon_tinted(
                kind_icon.get_pixels(),
                icon_size_px,
                row_regions.icon,
                cbconf::KIND_ICON_TINT_BGR,
            ))
        });
    renderer.overlay.add_damage_opt(changed_rect);
}

/// Draws the single-line preview of a clipboard entry through the row's preview slot, which clears the old preview
fn draw_clipboard_text(
    renderer: &mut Renderer,
    row_slot: usize,
    row_rect: Rect,
    kind: EntryKind,
    preview_str: &str,
    is_selected: bool,
) {
    // The preview is a single line, so it only needs fitting to the row's width
    // Note: Paths lose their start instead of their end, so the file name stays visible
    let text_rect = get_clipboard_row_regions(row_rect).text;
    let overflow = match kind {
        EntryKind::Path => Overflow::EllipsisLeft,
        _ => Overflow::EllipsisRight,
    };

    // Draw entry text in selected/unselected color
    let txt_color = pick_text_color(sconf::SELECTED_TXT_BGR, sconf::UNSELECTED_TXT_BGR, is_selected);
    let changed_rect =
        renderer.list.row_ink_slots[row_slot][PREVIEW_INK_PART].redraw(&mut renderer.overlay.buffer, |buffer| {
            renderer
                .text
                .small
                .draw_text(buffer, preview_str, text_rect, txt_color, overflow)
        });
    renderer.overlay.add_damage_opt(changed_rect);
}

const EMPTY_FAVORITES_HINT_STR: &str = "Use Ctrl+S to save entries to favorites";
const PREVIEW_LEADING_SPACES_MARKER_STR: &str = "\\s ";

/// The category filters shown as tabs above the entries. Declared in display order (left to right)
#[derive(Clone, Copy, PartialEq, Debug)]
enum ClipboardTab {
    Favorite,
    All,
    File,
    Url,
    Text,
}

impl ClipboardTab {
    const TABS: [ClipboardTab; 5] = [
        ClipboardTab::Favorite,
        ClipboardTab::All,
        ClipboardTab::File,
        ClipboardTab::Url,
        ClipboardTab::Text,
    ];

    fn get_label(self) -> &'static str {
        match self {
            ClipboardTab::Favorite => "*",
            ClipboardTab::All => "All",
            ClipboardTab::File => "Files",
            ClipboardTab::Url => "URLs",
            ClipboardTab::Text => "Text",
        }
    }

    /// The icon drawn in place of the label, for tabs that have one
    fn get_icon(self, ui_icons: &CBUiIcons) -> Option<&UiIconData> {
        match self {
            ClipboardTab::Favorite => Some(ui_icons.get_favorite_icon()),
            _ => None,
        }
    }

    /// Whether entries of this kind (from the list this tab shows) are shown under this tab
    /// Note: Favorites aren't split up by kind, so all of them are shown
    fn matches_kind(self, kind: EntryKind) -> bool {
        match self {
            ClipboardTab::Favorite => true,
            ClipboardTab::All => true,
            ClipboardTab::File => matches!(kind, EntryKind::Path | EntryKind::MultiPath),
            ClipboardTab::Url => matches!(kind, EntryKind::Url),
            ClipboardTab::Text => matches!(kind, EntryKind::SmallText | EntryKind::LargeText),
        }
    }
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

/// Writes preview text (e.g. text shown in a single row on UI) for a small (single line) text entry into `out_buf`,
/// replacing its old contents. All the preview writers work this way, so one buffer can be re-used for every entry
/// -> Indicators replace tabs and leading spaces for readability (e.g. literal '\t')
fn write_small_text_preview(out_buf: &mut String, text_str: &str) {
    out_buf.clear();
    let num_chars_max = text_str.len().min(cbconf::PREVIEW_MAX_CHARS);

    // If text starts with leading spaces, we want the preview to instead show an indicator
    // For example: '          Some text' becomes '\s Some text'
    // -> As a special case, we don't do this for a single leading space!
    let after_spaces_str = text_str.trim_start_matches(' ');
    let num_leading_spaces = text_str.len() - after_spaces_str.len();
    if num_leading_spaces >= 2 {
        out_buf.push_str(PREVIEW_LEADING_SPACES_MARKER_STR);
    } else if num_leading_spaces == 1 {
        // We don't replace a single leading space
        out_buf.push(' ');
    }

    // Add character to preview string, until we run out of space
    let mut num_charspace_remaining = num_chars_max.max(20) - out_buf.len();
    for ch in after_spaces_str.chars() {
        if ch == '\t' {
            if num_charspace_remaining >= 2 {
                out_buf.push_str("\\t");
                num_charspace_remaining -= 2;
            } else {
                break;
            }
        } else if num_charspace_remaining > 0 {
            // Regular character case (and we have space for it), just add to preview
            out_buf.push(ch);
            num_charspace_remaining -= 1;
        } else {
            // Case where we have no space remaining, so stop
            break;
        }
    }
}

/// Writes preview text for a large (usually multi-line) text entry
/// -> Like the small version, but the indentation after each newline is dropped and replaced with a single space,
///    e.g. 'a\n      b' becomes 'a\n b'
fn write_large_text_preview(out_buf: &mut String, text_str: &str) {
    out_buf.clear();
    let num_chars_max = text_str.len().min(cbconf::PREVIEW_MAX_CHARS);

    // If text starts with leading spaces, we want the preview to instead show an indicator
    // For example: '          Some text' becomes '\s Some text'
    // -> As a special case, we don't do this for a single leading space!
    let after_spaces_str = text_str.trim_start_matches(' ');
    let num_leading_spaces = text_str.len() - after_spaces_str.len();
    if num_leading_spaces >= 2 {
        out_buf.push_str(PREVIEW_LEADING_SPACES_MARKER_STR);
    } else if num_leading_spaces == 1 {
        out_buf.push(' ');
    }

    // Add character to preview string, until we run out of space
    let mut ignore_following_spaces = false;
    let mut num_charspace_remaining = num_chars_max.max(20) - out_buf.len();
    for ch in after_spaces_str.chars() {
        let escaped_ch = match ch {
            '\t' => Some('t'),
            '\r' => Some('r'),
            '\n' => Some('n'),
            _ => None,
        };

        // Add character to preview string, until we run out of space
        if let Some(escaped_letter) = escaped_ch {
            if num_charspace_remaining >= 3 {
                // Add (escaped) character
                out_buf.push('\\');
                out_buf.push(escaped_letter);
                out_buf.push(' ');
                num_charspace_remaining -= 3;

                // After escaped characters, we ignore following spaces to help compact preview string
                ignore_following_spaces = true;
            } else {
                // Here we don't have enough space for the escaped character, so stop
                break;
            }
        } else if num_charspace_remaining > 0 {
            // We don't take spaces following escaped characters!
            if ignore_following_spaces && ch == ' ' {
                continue;
            }

            // Regular character case
            out_buf.push(ch);
            num_charspace_remaining -= 1;

            // Stop ignoring spaces once we get non-escaped character
            ignore_following_spaces = false;
        } else {
            // We get here if there's no space remaining to write to, so just stop
            break;
        }
    }
}

/// Writes preview text for a path entry. Unlike text previews, the end (file/folder name) of
/// the path is the important part, so if it's too long it's the start that gets dropped.
/// We also don't need to replace special characters (like \n or \t) for paths
fn write_path_preview(out_buf: &mut String, text_str: &str) {
    out_buf.clear();
    // Note: The nth-from-last char is where the final `PREVIEW_MAX_CHARS` chars start (if there are that
    // many)
    let trimmed_str = text_str.trim();
    let keep_from_byte = trimmed_str
        .char_indices()
        .rev()
        .nth(cbconf::PREVIEW_MAX_CHARS - 1)
        .map_or(0, |(char_idx, _)| char_idx);
    out_buf.push_str(&trimmed_str[keep_from_byte..]);
}

/// Writes preview for multiple-paths entries. Formatted as comma separated names (e.g. 'file1.txt, file2.jpg')
fn write_multi_path_preview(out_buf: &mut String, text_str: &str) {
    out_buf.clear();
    let mut num_chars = 0;
    for line_str in text_str.lines().map(str::trim).filter(|line_str| !line_str.is_empty()) {
        // Note: The name is the last part of the path (ignoring a trailing slash on folders). The root has no name
        let name_str = line_str
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .filter(|name_str| !name_str.is_empty())
            .unwrap_or(line_str);

        let separator_str = if out_buf.is_empty() { "" } else { ", " };
        for ch in separator_str.chars().chain(name_str.chars()) {
            if num_chars >= cbconf::PREVIEW_MAX_CHARS {
                return;
            }
            out_buf.push(ch);
            num_chars += 1;
        }
    }
}

/// Writes preview text for a url entry. The start (scheme and domain) is the important part, so if it's too long it's
/// the end that gets dropped. We also don't need to replace special characters (like \n or \t) for urls
fn write_url_preview(out_buf: &mut String, text_str: &str) {
    out_buf.clear();
    let trimmed_str = text_str.trim();
    let keep_until_byte = trimmed_str
        .char_indices()
        .nth(cbconf::PREVIEW_MAX_CHARS)
        .map_or(trimmed_str.len(), |(char_idx, _)| char_idx);
    out_buf.push_str(&trimmed_str[..keep_until_byte]);
}

/// A store of entries plus the row text for each of them
struct EntryList {
    store: ClipboardStore,      // Newest first
    preview_strs: PackedString, // Row text for each store entry (same order), also what the filter searches
    preview_buf: String,        // Scratch space for building one preview at a time, re-used on every rebuild
    preview_lowered_strs: Option<PackedString>,
    query_narrowing: QueryNarrowing, // Earlier query results (any tab), cleared with the previews
}

impl EntryList {
    fn new(store: ClipboardStore) -> Self {
        // Note: Previews are mostly short, so the text storage is just a rough guess (it grows if needed)
        let num_entries = store.get_entries().len();
        let mut list = Self {
            preview_strs: PackedString::with_capacity(num_entries, num_entries * 32),
            preview_buf: String::with_capacity(cbconf::PREVIEW_MAX_CHARS),
            preview_lowered_strs: None,
            query_narrowing: QueryNarrowing::new(),
            store,
        };
        list.rebuild_previews();
        list
    }

    /// Records a new (newest) entry. Note: Adding can move/drop other entries, so all the previews are re-made
    fn add_entry(&mut self, text_str: &str) {
        self.store.add_entry(text_str);
        self.rebuild_previews();
    }

    /// Removes the entry with the given text (if present), keeping the previews in step with the entries
    fn remove_entry(&mut self, text_str: &str) {
        if self.store.remove_entry(text_str) {
            self.rebuild_previews();
        }
    }

    fn rebuild_previews(&mut self) {
        // Note: Clearing keeps the allocated storage, so rebuilding after a hide/save doesn't need to allocate
        self.preview_strs.clear();
        self.preview_lowered_strs = None;
        self.query_narrowing.invalidate(); // Entry indices may now point at different entries
        for entry in self.store.get_entries() {
            match entry.kind {
                EntryKind::Path => write_path_preview(&mut self.preview_buf, &entry.text_str),
                EntryKind::MultiPath => write_multi_path_preview(&mut self.preview_buf, &entry.text_str),
                EntryKind::Url => write_url_preview(&mut self.preview_buf, &entry.text_str),
                EntryKind::SmallText => write_small_text_preview(&mut self.preview_buf, &entry.text_str),
                EntryKind::LargeText => write_large_text_preview(&mut self.preview_buf, &entry.text_str),
            }
            self.preview_strs.push(&self.preview_buf);
        }
    }

    /// Adds the indices of the entries in `tab` that match `query_lower` (non-empty) to `out_idxs`, in entry order.
    /// The lowercase previews are made on the first call and kept until the previews change. Results for earlier
    /// queries are kept too, so a query that extends (or goes back to) an earlier one only checks that one's matches
    fn append_query_matches(&mut self, query_lower: &str, tab: ClipboardTab, out_idxs: &mut Vec<CandidateIdx>) {
        let preview_strs = &self.preview_strs;
        let preview_buf = &mut self.preview_buf; // Note: Free to use as scratch space outside of `rebuild_previews`
        let lowered_strs = self.preview_lowered_strs.get_or_insert_with(|| {
            let mut lowered_strs =
                PackedString::with_capacity(preview_strs.get_num_strings(), preview_strs.get_num_string_bytes());
            for preview_str in preview_strs.iter() {
                write_lowercase(preview_buf, preview_str);
                lowered_strs.push(preview_buf);
            }
            lowered_strs
        });

        // Note: Matches are kept for every tab (so switching tabs can re-use them), the tab is applied afterwards
        let match_idxs = self
            .query_narrowing
            .narrow(query_lower, lowered_strs.get_num_strings(), |entry_idx| {
                get_match_score(lowered_strs.get(entry_idx as usize), query_lower, sconf::FUZZY_MATCHING).is_some()
            });
        let entries = self.store.get_entries();
        let in_tab_iter = match_idxs
            .iter()
            .copied()
            .filter(|&entry_idx| tab.matches_kind(entries[entry_idx as usize].kind));
        out_idxs.extend(in_tab_iter);
    }
}

/// Clipboard history mode: past copies (newest first), filtered by the query, where Enter copies the selected one
/// again. The history is recorded by the clipboard daemon, this only shows what was loaded when it was created.
/// Ctrl+S (save) copies the selected entry into the favorites, which are kept in their own list (and file) and shown
/// under the Favorite tab. Unlike the history, favorites are written by this mode.
pub struct ClipboardMode {
    content_region: ContentRegions,
    history_list: EntryList,         // Shown under every tab except Favorite
    favorites_list: EntryList,       // Shown under the Favorite tab
    order: Vec<CandidateIdx>,        // Indices into the active list's entries matching tab and query, newest first
    active_tab: ClipboardTab,        // The category filter currently applied
    selection: ListSelection,        // Rows are positions in `order` (not indices into the entries)
    is_daemon_running: bool,         // Checked once at start-up, indicates if clipboard history is active
    is_query_focused: bool,          // Used to toggle text input vs tab control
    favorites_path: Option<PathBuf>, // Where favorites are saved (None if there's nowhere to save them)
    footer_buf: String,              // Scratch space for the footer's text (age and size), re-used on every draw
    query_lower_buf: String,         // Scratch space for the lowercase query while filtering
    ui_icons: CBUiIcons,
    last_drawn_tab: Option<(ClipboardTab, bool)>, // Prior tab draw state used to avoid unneeded re-renders
    tab_generation: u16,                          // Increments on tab switch, used for efficient row re-rendering
}

impl ClipboardMode {
    /// Shows the history saved by the daemon (empty if there isn't any, e.g. the daemon isn't running) and the
    /// favorites saved by earlier sessions. Also loads the icons this UI draws
    pub fn new(renderer: &mut Renderer) -> Self {
        Self::from_stores(
            ClipboardStore::load_from_history_file(),
            ClipboardStore::load_from_favorites_file(),
            get_favorites_path(),
            renderer.layout.get_content_regions(cbconf::HEADER_HEIGHT_NROWS),
            CBUiIcons::load(),
        )
    }

    pub fn from_stores(
        history_store: ClipboardStore,
        favorites_store: ClipboardStore,
        favorites_path: Option<PathBuf>,
        content_region: ContentRegions,
        ui_icons: CBUiIcons,
    ) -> Self {
        let mut mode = Self {
            content_region,
            history_list: EntryList::new(history_store),
            favorites_list: EntryList::new(favorites_store),
            favorites_path,
            is_daemon_running: check_is_daemon_running(),
            active_tab: ClipboardTab::All,
            is_query_focused: false,
            order: Vec::with_capacity(cbconf::MAX_ENTRIES.max(cbconf::MAX_FAVORITES) + 1),
            selection: ListSelection::new(),
            footer_buf: String::with_capacity(32),
            query_lower_buf: String::with_capacity(64),
            ui_icons,
            last_drawn_tab: None,
            tab_generation: 0,
        };
        mode.order_by_query("");
        mode
    }

    /// Writes the favorites to their file (and reports, rather than fails, if that isn't possible)
    fn save_favorites(&self) {
        match &self.favorites_path {
            Some(favorites_path) => {
                if let Err(err) = self.favorites_list.store.save_to_file(favorites_path) {
                    eprintln!(
                        "Failed to save clipboard favorites to {}: {err}",
                        favorites_path.display()
                    );
                }
            }
            None => eprintln!("Can't save clipboard favorites: neither XDG_CACHE_HOME nor HOME is set"),
        }
    }

    /// Asks the daemon to edit the history. Returns true if the request was sent, which means the history list
    /// shown here should follow suit (there's no reply, so the daemon is assumed to carry it out)
    fn send_history_request(&self, request: DaemonRequest) -> bool {
        if !self.is_daemon_running {
            return false;
        }
        match send_request(&request) {
            Ok(()) => true,
            Err(err) => {
                eprintln!("Failed to send request to the clipboard daemon: {err}");
                false
            }
        }
    }

    /// Recomputes which entries are in the active tab and match `query_str` (case-insensitive, see `query_match`),
    /// keeping their newest-first order (matches aren't ranked by score). The selection goes back to the top match,
    /// since the old row may now hold a different entry.
    fn order_by_query(&mut self, query_str: &str) {
        self.rebuild_order(query_str);
        self.selection.reset_selection(self.order.len());
    }

    /// Does the work of `order_by_query`, but leaves the selection where it is (so it can be fixed up by the caller)
    fn rebuild_order(&mut self, query_str: &str) {
        // Note: Fields are accessed directly (rather than through a method) so the borrow doesn't cover all of `self`
        let active_tab = self.active_tab;
        let active_list = match active_tab {
            ClipboardTab::Favorite => &mut self.favorites_list,
            _ => &mut self.history_list,
        };
        self.order.clear();
        if query_str.is_empty() {
            // Note: Every entry in the tab matches, so skip lowercasing them
            let matching_iter = active_list
                .store
                .get_entries()
                .iter()
                .enumerate()
                .filter(|(_, entry)| active_tab.matches_kind(entry.kind))
                .map(|(entry_idx, _)| entry_idx as CandidateIdx);
            self.order.extend(matching_iter);
        } else {
            let filter_start = dbgconf::PRINT_QUERY_FILTER_TIMES.then(std::time::Instant::now);
            write_lowercase(&mut self.query_lower_buf, query_str);
            active_list.append_query_matches(&self.query_lower_buf, active_tab, &mut self.order);
            if let Some(filter_start) = filter_start {
                eprintln!(
                    "Clipboard filter {query_str:?}: {} matches in {:?}",
                    self.order.len(),
                    filter_start.elapsed()
                );
            }
        }
    }

    /// Switches to the neighbouring tab (with wrap-around) and re-filters the list
    pub fn move_tab(&mut self, delta: isize, query_str: &str) {
        let num_tabs = ClipboardTab::TABS.len() as isize;
        let tab_idx = ClipboardTab::TABS
            .iter()
            .position(|&tab| tab == self.active_tab)
            .unwrap_or(0);
        let new_tab_idx = (tab_idx as isize + delta).rem_euclid(num_tabs) as usize;
        self.set_tab(new_tab_idx, query_str);
    }

    /// Switches to the tab at `tab_idx` and re-filters the list
    fn set_tab(&mut self, tab_idx: usize, query_str: &str) {
        self.active_tab = ClipboardTab::TABS[tab_idx];
        self.tab_generation = self.tab_generation.wrapping_add(1);
        self.order_by_query(query_str);
    }

    /// The list that the active tab shows
    fn get_active_list(&self) -> &EntryList {
        match self.active_tab {
            ClipboardTab::Favorite => &self.favorites_list,
            _ => &self.history_list,
        }
    }

    /// Index (into the active list's entries) of the selected entry, if there is one
    fn get_selected_entry_idx(&self) -> Option<usize> {
        let row_idx = self.selection.get_selected()?;
        self.order.get(row_idx).map(|&entry_idx| entry_idx as usize)
    }

    fn get_selected_entry(&self) -> Option<&ClipboardEntry> {
        let entry_idx = self.get_selected_entry_idx()?;
        Some(&self.get_active_list().store.get_entries()[entry_idx])
    }

    /// The area of one tab, as columns inset inside the header
    fn get_tab_rect(&self, tab_idx: usize) -> Rect {
        let num_tabs = ClipboardTab::TABS.len() as i32;
        let tab_idx_i32 = tab_idx as i32;
        let inset_header_rect = self
            .content_region
            .header_rect
            .inset_xy(cbconf::TAB_INSET_X, cbconf::TAB_INSET_Y);
        let tab_x1 = inset_header_rect.x + (inset_header_rect.w * tab_idx_i32) / num_tabs;
        let tab_x2 = inset_header_rect.x + (inset_header_rect.w * (tab_idx_i32 + 1)) / num_tabs;
        Rect { x: tab_x1, w: tab_x2 - tab_x1, ..inset_header_rect }
    }

    /// Draws one tab over the header's background (clearing whatever was in its area first)
    fn draw_tab(&self, renderer: &mut Renderer, tab_idx: usize) {
        let tab = ClipboardTab::TABS[tab_idx];
        let tab_rect = self.get_tab_rect(tab_idx);
        renderer.overlay.buffer.fill_rect(tab_rect, cbconf::TAB_BAR_BG_BGRA);

        // Draw the active tab's highlight
        let is_tab_selected = tab == self.active_tab;
        if is_tab_selected {
            renderer.overlay.buffer.fill_rect(tab_rect, cbconf::TAB_FOCUSED_BG_BGRA);
            renderer.overlay.buffer.draw_rect_outline(
                tab_rect,
                cbconf::TAB_FOCUSED_OUTLINE_THICKNESS,
                cbconf::TAB_FOCUSED_OUTLINE_BGRA,
            );
        }

        // Draw tab text label or icon (tinted to match text)
        let txt_color = pick_text_color(sconf::QUERY_TXT_BGR, sconf::DIM_TXT_BGR, is_tab_selected);

        // Draw left/right arrows on the active tab while the tabs have focus (e.g. left/right switches tabs)
        if is_tab_selected && !self.is_query_focused {
            let arrow_size_px = cbconf::TAB_ARROW_ICON_SIZE;
            let left_arrow_x = tab_rect.x + cbconf::TAB_ARROW_INSET_X;
            let right_arrow_x = tab_rect.right() - cbconf::TAB_ARROW_INSET_X - arrow_size_px;
            // Note: Each cell is exactly the arrow's width, so the arrow is only centered vertically
            let left_cell = Rect::new((left_arrow_x, tab_rect.y), (arrow_size_px, tab_rect.h));
            let right_cell = Rect::new((right_arrow_x, tab_rect.y), (arrow_size_px, tab_rect.h));
            let left_arrow = self.ui_icons.get_arrow_left_icon();
            let right_arrow = self.ui_icons.get_arrow_right_icon();
            renderer
                .overlay
                .buffer
                .draw_icon_tinted(left_arrow.get_pixels(), arrow_size_px, left_cell, txt_color);
            renderer
                .overlay
                .buffer
                .draw_icon_tinted(right_arrow.get_pixels(), arrow_size_px, right_cell, txt_color);
        }

        match tab.get_icon(&self.ui_icons) {
            Some(icon) => {
                let icon_size_px = icon.get_size_px();
                renderer
                    .overlay
                    .buffer
                    .draw_icon_tinted(icon.get_pixels(), icon_size_px, tab_rect, txt_color);
            }
            None => {
                renderer.text.medium.draw_text_center(
                    &mut renderer.overlay.buffer,
                    tab.get_label(),
                    tab_rect,
                    txt_color,
                    Overflow::Clip,
                );
            }
        }
    }
}

impl Mode for ClipboardMode {
    fn on_query_changed(&mut self, query_str: &str) -> RedrawFlags {
        // Note: Typing, pasting or deleting all end up here. They hand focus to the query, unless the query was just
        // emptied (there's nothing left to edit), which hands focus to the tabs
        let was_query_focused = self.is_query_focused;
        self.is_query_focused = !query_str.is_empty();
        self.order_by_query(query_str);

        // Note: The tabs are only drawn differently when focus moved
        let mut redraw_flags = RedrawFlags::PARTIAL_LIST_ROWS | RedrawFlags::FOOTER;
        if self.is_query_focused != was_query_focused {
            redraw_flags |= RedrawFlags::HEADER;
        }
        redraw_flags
    }

    fn get_row_key(&self, slot: usize) -> Option<u32> {
        // Note: The key is the entry index within the active tab's list, so it's only comparable within one tab. The
        // generation (upper bits) changes on a tab switch, so then no key matches and every row is drawn again (but
        // rows that stay empty aren't touched). Note: Entry indices are small (history is capped), so 16 bits is plenty
        let entry_idx = *self.order.get(self.selection.get_scroll() + slot)?;
        Some((self.tab_generation as u32) << 16 | u32::from(entry_idx))
    }

    fn get_mode_indicator(&self) -> ModeIndicator<'_> {
        self.ui_icons.get_mode_indicator()
    }

    fn get_placeholder(&self) -> &'static str {
        cbconf::PLACEHOLDER_TEXT
    }

    fn get_input_badge(&self) -> Option<InputBadge> {
        (!self.is_daemon_running).then_some(InputBadge {
            text_str: "OFF",
            bg_color_bgra: sconf::INPUT_BADGE_OFF_BG_BGRA,
            txt_color_bgr: sconf::INPUT_BADGE_TXT_BGR,
        })
    }

    /// Tab toggles between the tabs and the query
    fn on_tab(&mut self, _query_str: &str) -> RedrawFlags {
        // Note: Only the tabs' look depends on focus (the list and query box are unchanged)
        self.is_query_focused = !self.is_query_focused;
        RedrawFlags::HEADER
    }

    /// Clicking the query hands it focus (so left/right move the caret instead of the tabs), unless it's empty and
    /// there's nothing to edit
    fn on_query_clicked(&mut self, query_str: &str) -> RedrawFlags {
        let is_focus_changed = !self.is_query_focused && !query_str.is_empty();
        self.is_query_focused |= !query_str.is_empty();
        RedrawFlags::HEADER.when(is_focus_changed)
    }

    /// Clicking a tab switches to it and hands the tabs focus (like using the arrows). Only the tab's column matters,
    /// so a click anywhere down the header's height counts
    fn on_header_clicked(&mut self, pos: (i32, i32), query_str: &str) -> RedrawFlags {
        let Some(tab_idx) = (0..ClipboardTab::TABS.len()).find(|&tab_idx| {
            let tab_rect = self.get_tab_rect(tab_idx);
            pos.0 >= tab_rect.x && pos.0 < tab_rect.right()
        }) else {
            return RedrawFlags::NONE;
        };

        let is_focus_changed = self.is_query_focused;
        self.is_query_focused = false;
        if ClipboardTab::TABS[tab_idx] == self.active_tab {
            return RedrawFlags::HEADER.when(is_focus_changed);
        }
        self.set_tab(tab_idx, query_str);
        RedrawFlags::HEADER | RedrawFlags::PARTIAL_LIST_ROWS | RedrawFlags::FOOTER
    }

    /// Left/right steps through the tabs while they have focus. On an empty query (where the caret has nowhere to go)
    /// it also takes focus for the tabs, and steps right away so the key press isn't wasted
    fn on_horizontal_arrow(&mut self, delta: isize, query_str: &str) -> Option<RedrawFlags> {
        if self.is_query_focused && !query_str.is_empty() {
            return None;
        }
        self.is_query_focused = false;
        self.move_tab(delta, query_str);

        // Note: The new tab changes the list (and so the selected entry shown in the footer), but not the query box
        Some(RedrawFlags::HEADER | RedrawFlags::PARTIAL_LIST_ROWS | RedrawFlags::FOOTER)
    }

    /// Removes the saved icon cache, so the next launch renders the icons again
    fn on_clear_caches(&mut self) -> bool {
        if let Err(err) = clear_cb_icon_cache_file() {
            eprintln!("Failed to clear the clipboard icon cache: {err}");
        }
        false
    }

    /// Saves the selected entry as the newest favorite (saving the favorites to file), then shows the Favorite tab
    /// with it on top, which also confirms that it worked. On the Favorite tab itself this just refreshes the
    /// selected favorite's timestamp, which moves it to the top (a simple way to re-order favorites)
    fn on_save(&mut self, _query_str: &str) -> bool {
        let Some(entry_idx) = self.get_selected_entry_idx() else {
            return false;
        };

        if self.active_tab == ClipboardTab::Favorite {
            // Note: The favorites are both the source and the target here, so the text has to be copied out first
            let text_str = self.favorites_list.store.get_entries()[entry_idx].text_str.clone();
            self.favorites_list.add_entry(&text_str);
        } else {
            // Note: The text is borrowed from the history while the (separate) favorites field is updated
            let text_str = &self.history_list.store.get_entries()[entry_idx].text_str;
            self.favorites_list.add_entry(text_str);
        }
        self.save_favorites();

        self.active_tab = ClipboardTab::Favorite;
        self.tab_generation = self.tab_generation.wrapping_add(1);
        self.is_query_focused = false;
        true
    }

    /// Deletes the selected entry. For favorites, this also copies the entry to 'regular history'
    /// Returns true if something actually changed (e.g. requires redraw)
    fn on_hide(&mut self, query_str: &str) -> bool {
        let Some(entry_idx) = self.get_selected_entry_idx() else {
            return false;
        };

        if self.active_tab == ClipboardTab::Favorite {
            // Remove selected entry from listing
            let text_str = self.favorites_list.store.get_entries()[entry_idx].text_str.clone();
            self.favorites_list.remove_entry(&text_str);
            self.save_favorites();

            // Try to add removed entry back to 'regular' history (so user keeps a backup)
            if self.send_history_request(DaemonRequest::Add(text_str.clone())) {
                self.history_list.add_entry(&text_str);
            }
        } else {
            // Here we're dealing with regular history. Have to ask daemon to remove entry from persistent storage
            let text_str = self.history_list.store.get_entries()[entry_idx].text_str.clone();
            if !self.send_history_request(DaemonRequest::Remove(text_str.clone())) {
                return false;
            }
            self.history_list.remove_entry(&text_str);
        }

        // Note: The selection stays on the same row, so the entry after the hidden one is now selected
        self.rebuild_order(query_str);
        self.selection
            .clamp_to(self.order.len(), self.content_region.num_list_rows);
        true
    }

    fn change_selection(&mut self, request: SelectionChangeRequest) -> RedrawFlags {
        // Note: Navigating the list (up/down, page up/down, ctrl+home/end) also hands focus to the tabs, so left/right
        // can switch tabs while browsing. This needs a header redraw even if the selection itself can't move (e.g. a
        // single row). An empty list leaves focus alone though, so the user can keep editing a query with no matches
        let num_query_results = self.order.len();
        let is_focus_changed = self.is_query_focused && num_query_results > 0;
        if num_query_results > 0 {
            self.is_query_focused = false;
        }

        let num_list_rows = self.content_region.num_list_rows;
        let is_selection_changed = self.selection.apply(request, num_query_results, num_list_rows);
        RedrawFlags::HEADER.when(is_focus_changed)
            | (RedrawFlags::PARTIAL_LIST_ROWS | RedrawFlags::FOOTER).when(is_selection_changed)
    }

    /// Copies the selected entry's text to the clipboard (and notifies)
    fn on_copy(&mut self) {
        let Some(entry) = self.get_selected_entry() else {
            return;
        };
        match copy_to_clipboard(&entry.text_str) {
            Ok(()) => show_notification("Copied to clipboard", &entry.text_str, 3000),
            Err(err) => eprintln!("Failed to copy clipboard entry: {err}"),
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

    /// Draws the whole row of category tabs for filtering clipboard entries
    fn draw_header(&mut self, renderer: &mut Renderer) {
        // Draw a background behind all the tabs (to set them apart from the entry list)
        let header_rect = self.content_region.header_rect;
        renderer.overlay.buffer.fill_rect(header_rect, cbconf::TAB_BAR_BG_BGRA);
        renderer.overlay.buffer.fill_rect(
            Rect::new((header_rect.x, header_rect.bottom() - 1), (header_rect.w, 1)),
            cbconf::TAB_FOCUSED_OUTLINE_BGRA,
        );

        // Draw each tab, then remember what state they were drawn in
        for tab_idx in 0..ClipboardTab::TABS.len() {
            self.draw_tab(renderer, tab_idx);
        }
        self.last_drawn_tab = Some((self.active_tab, self.is_query_focused));
    }

    /// Re-draws (and damages) only the tabs that look different from when the header was last drawn
    fn update_header(&mut self, renderer: &mut Renderer) {
        let Some((drawn_tab, drawn_is_query_focused)) = self.last_drawn_tab else {
            self.draw_header(renderer);
            renderer.overlay.add_damage(self.content_region.header_rect);
            return;
        };

        // Note: Only the active tab's look depends on the state, so a tab change affects the old and new active tabs,
        // while a focus change affects only the active tab
        let is_changed = (drawn_tab, drawn_is_query_focused) != (self.active_tab, self.is_query_focused);
        if is_changed {
            for (tab_idx, tab) in ClipboardTab::TABS.into_iter().enumerate() {
                if tab == drawn_tab || tab == self.active_tab {
                    self.draw_tab(renderer, tab_idx);
                    renderer.overlay.add_damage(self.get_tab_rect(tab_idx));
                }
            }
        }
        self.last_drawn_tab = Some((self.active_tab, self.is_query_focused));
    }

    fn get_content_regions(&self) -> ContentRegions {
        self.content_region
    }

    fn get_list_selection(&self) -> ListSelection {
        self.selection
    }

    fn get_total_rows(&self) -> usize {
        self.order.len()
    }

    fn get_num_visible_rows(&self) -> usize {
        let num_rows_below_scroll = self.order.len().saturating_sub(self.selection.get_scroll());
        num_rows_below_scroll.min(self.content_region.num_list_rows)
    }

    fn draw_row_parts(&mut self, renderer: &mut Renderer, slot: usize, parts: RowParts) {
        // Get the clipboard entry shown in this slot (based on tab and scrolling)
        let row_idx = self.selection.get_scroll() + slot;
        let Some(&row_entry_idx) = self.order.get(row_idx) else {
            return;
        };
        let entry_idx = row_entry_idx as usize;
        let active_list = self.get_active_list();
        let kind = active_list.store.get_entries()[entry_idx].kind;
        let row_rect = self.content_region.get_list_row_rect(slot);
        if parts.contains(RowParts::STATIC) {
            draw_clipboard_icon(renderer, &self.ui_icons, slot, row_rect, kind);
        }
        if parts.contains(RowParts::TEXT) {
            let preview_str = active_list.preview_strs.get(entry_idx);
            draw_clipboard_text(
                renderer,
                slot,
                row_rect,
                kind,
                preview_str,
                self.selection.is_selected(row_idx),
            );
        }
    }

    fn draw_footer(&mut self, renderer: &mut Renderer) {
        // Show how long ago the selected entry was copied, and its size, in the footer
        // Note: These are worked out first, since `get_selected_entry` borrows all of `self`
        let selected_info = self.get_selected_entry().map(|entry| {
            let age_secs = get_unix_seconds_now().saturating_sub(entry.timestamp);
            (age_secs, entry.text_str.len())
        });
        if let Some((age_secs, num_bytes)) = selected_info {
            self.footer_buf.clear();
            write_age_and_size(&mut self.footer_buf, age_secs, num_bytes);
            renderer.draw_footer_text(&self.footer_buf, sconf::DIM_TXT_BGR, Overflow::Clip);
        } else if self.active_tab == ClipboardTab::Favorite && self.favorites_list.store.get_entries().is_empty() {
            // When we have no favorites, show a message explaining how to add one
            renderer.draw_footer_text(EMPTY_FAVORITES_HINT_STR, sconf::DIM_TXT_BGR, Overflow::EllipsisRight);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CBUiIcons, ClipboardMode, ClipboardStore, ContentRegions, Mode, RedrawFlags, cbconf, write_age_and_size,
        write_large_text_preview, write_lowercase, write_multi_path_preview, write_path_preview,
        write_small_text_preview, write_url_preview,
    };
    use crate::imports::display_modes::clipboard::store::StoreKind;
    use crate::imports::layout::Layout;

    /// Runs one of the preview writers (starting from a dirty buffer, to check it's replaced) and returns the result
    fn make_preview(write_fn: fn(&mut String, &str), text_str: &str) -> String {
        let mut out_buf = String::from("old contents");
        write_fn(&mut out_buf, text_str);
        out_buf
    }

    #[test]
    fn url_preview_keeps_the_start() {
        assert_eq!(
            make_preview(write_url_preview, "https://example.com/a"),
            "https://example.com/a"
        );
        assert_eq!(
            make_preview(write_url_preview, "https://example.com\n"),
            "https://example.com"
        );

        // Too long: the end is dropped (on a char boundary), so the domain survives
        let long_url_str = format!("https://example.com/{}é", "a".repeat(cbconf::PREVIEW_MAX_CHARS * 2));
        let preview_str = make_preview(write_url_preview, &long_url_str);
        assert_eq!(preview_str.chars().count(), cbconf::PREVIEW_MAX_CHARS);
        assert!(preview_str.starts_with("https://example.com/a"));

        // Note: Exactly at the cap isn't cut
        let exact_url_str = format!("https://{}", "é".repeat(cbconf::PREVIEW_MAX_CHARS - 8));
        assert_eq!(make_preview(write_url_preview, &exact_url_str), exact_url_str);
    }

    #[test]
    fn path_preview_keeps_the_end() {
        assert_eq!(
            make_preview(write_path_preview, "/some/path/file.txt"),
            "/some/path/file.txt"
        );

        // Too long: the start is dropped (on a char boundary), so the file name survives
        let long_path_str = format!("/{}/é/file.txt", "a".repeat(cbconf::PREVIEW_MAX_CHARS * 2));
        let preview_str = make_preview(write_path_preview, &long_path_str);
        assert_eq!(preview_str.chars().count(), cbconf::PREVIEW_MAX_CHARS);
        assert!(preview_str.ends_with("/é/file.txt"));

        // Note: Exactly at the cap isn't cut
        let exact_path_str = format!("/{}", "é".repeat(cbconf::PREVIEW_MAX_CHARS - 1));
        assert_eq!(make_preview(write_path_preview, &exact_path_str), exact_path_str);
    }

    #[test]
    fn multi_path_preview_lists_the_names() {
        assert_eq!(
            make_preview(
                write_multi_path_preview,
                "/a/report.pdf\nfile:///b/photo.png\n~/notes.txt"
            ),
            "report.pdf, photo.png, notes.txt"
        );
        // Folders (with or without a trailing slash) show their name, the root has no name so shows as is
        assert_eq!(
            make_preview(write_multi_path_preview, "/a/dir/\n/b/\r\n/\n"),
            "dir, b, /"
        );

        // Too long: the end is dropped (on a char boundary), so the first names survive
        let long_paths_str = format!("/a/first\n/a/{}é\n/a/last", "é".repeat(cbconf::PREVIEW_MAX_CHARS));
        let preview_str = make_preview(write_multi_path_preview, &long_paths_str);
        assert_eq!(preview_str.chars().count(), cbconf::PREVIEW_MAX_CHARS);
        assert!(preview_str.starts_with("first, éé"));
    }

    #[test]
    fn multiple_paths_are_shown_under_the_file_tab() {
        let mut mode = mode_with_entries(&["/a/one.txt\n/a/two.txt", "plain a\nplain b", "/a/three.txt"]);
        assert_eq!(mode.history_list.preview_strs.get(0), "one.txt, two.txt");

        mode.on_horizontal_arrow(1, ""); // All -> File
        assert_eq!(mode.active_tab, super::ClipboardTab::File);
        assert_eq!(mode.order, [0, 2]);
        mode.on_horizontal_arrow(1, ""); // -> Url
        mode.on_horizontal_arrow(1, ""); // -> Text
        assert_eq!(mode.order, [1]);
    }

    #[test]
    fn large_preview_replaces_indentation_after_newlines() {
        let large_preview = |text_str| make_preview(write_large_text_preview, text_str);
        assert_eq!(large_preview("a\n      b"), "a\\n b");
        assert_eq!(large_preview("f {\n\tx;\r\n    y;"), "f {\\n \\t x;\\r \\n y;");
        // Note: Multiple newlines are kept, each followed by a single space
        assert_eq!(large_preview("a\n\n   b"), "a\\n \\n b");
        // Note: No trailing space at the end of the text
        assert_eq!(large_preview("end\n   "), "end\\n ");
        assert_eq!(large_preview("    a\n  b"), "\\s a\\n b");
    }

    #[test]
    fn preview_marks_leading_blank_space() {
        let small_preview = |text_str| make_preview(write_small_text_preview, text_str);
        assert_eq!(small_preview("plain"), "plain");
        assert_eq!(small_preview(""), "");
        // Note: Only a run of 2+ spaces is replaced, a single one is left as is
        assert_eq!(small_preview("    indented"), "\\s indented");
        assert_eq!(small_preview("  two"), "\\s two");
        assert_eq!(small_preview(" single"), " single");
        assert_eq!(small_preview("   "), "\\s ");
        // Note: Leading tabs and newlines are kept (escaped), and spaces after them aren't replaced
        assert_eq!(small_preview("\t\tindented"), "\\t\\tindented");
        assert_eq!(small_preview("\t    foo"), "\\t    foo");
    }

    #[test]
    fn preview_escapes_special_chars() {
        assert_eq!(make_preview(write_small_text_preview, "a\tb"), "a\\tb");
    }

    #[test]
    fn query_matches_preview_text_only() {
        let mut mode = mode_with_entries(&["   indented", "one\ntwo"]);
        // Note: Queries are picked so they give the same result in exact and fuzzy modes
        mode.order_by_query("e\\nt");
        assert_eq!(mode.order, [1]);
        mode.order_by_query("\\s");
        assert_eq!(mode.order, [0]);
        // Note: The replaced run of spaces can't be matched as spaces (and spaces in the query are ignored)
        mode.order_by_query("   indented");
        assert_eq!(mode.order, [0]);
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

    fn store_with_entries(kind: StoreKind, text_strs: &[&str]) -> ClipboardStore {
        let mut store = ClipboardStore::new(kind);
        // Note: Listed newest first, so they're added in reverse
        for text_str in text_strs.iter().rev() {
            store.add_entry(text_str);
        }
        store
    }

    fn make_test_regions() -> ContentRegions {
        Layout::new().get_content_regions(cbconf::HEADER_HEIGHT_NROWS)
    }

    /// Used to mimic real launcher behavior, which clears the query on save
    fn save_and_clear_query(mode: &mut ClipboardMode, query_str: &str) -> bool {
        let is_saved = mode.on_save(query_str);
        if is_saved {
            mode.on_query_changed("");
        }
        is_saved
    }

    /// A mode with no favorites, which (having no path to save to) never touches the file system
    fn mode_with_entries(text_strs: &[&str]) -> ClipboardMode {
        ClipboardMode::from_stores(
            store_with_entries(StoreKind::History, text_strs),
            ClipboardStore::new(StoreKind::Favorites),
            None,
            make_test_regions(),
            CBUiIcons::new_placeholders(),
        )
    }

    #[test]
    fn saving_copies_the_entry_and_shows_the_favorites_tab() {
        let temp_dir = tempfile::tempdir().unwrap();
        let favorites_path = temp_dir.path().join("nested").join("favorites");
        let mut mode = ClipboardMode::from_stores(
            store_with_entries(StoreKind::History, &["https://b.example", "plain a"]),
            ClipboardStore::new(StoreKind::Favorites),
            Some(favorites_path.clone()),
            make_test_regions(),
            CBUiIcons::new_placeholders(),
        );

        // Select the second history entry and favorite it
        mode.change_selection(super::SelectionChangeRequest::JumpRows(1));
        assert!(save_and_clear_query(&mut mode, ""));
        assert_eq!(mode.active_tab, super::ClipboardTab::Favorite);
        assert!(!mode.is_query_focused);
        assert_eq!(mode.order, [0]);
        assert_eq!(mode.get_selected_entry().unwrap().text_str, "plain a");

        // The history is unchanged, and the favorite was saved
        assert_eq!(mode.history_list.store.get_entries().len(), 2);
        let saved_store = ClipboardStore::load_from_file(&favorites_path, StoreKind::Favorites);
        assert_eq!(saved_store.get_entries().len(), 1);
        assert_eq!(saved_store.get_entries()[0].text_str, "plain a");

        // Saving from the Favorite tab keeps the single favorite (as the only/top entry)
        assert!(save_and_clear_query(&mut mode, ""));
        assert_eq!(mode.favorites_list.store.get_entries().len(), 1);

        // Another favorite goes on top of the first (and previews follow the new order)
        mode.on_horizontal_arrow(1, ""); // -> All
        save_and_clear_query(&mut mode, "");
        assert_eq!(mode.order, [0, 1]);
        assert_eq!(mode.get_selected_entry().unwrap().text_str, "https://b.example");
        assert_eq!(
            mode.favorites_list.preview_strs.iter().collect::<Vec<_>>(),
            ["https://b.example", "plain a"]
        );

        // Saving the second favorite (while on the Favorite tab) moves it back to the top, and the file follows
        mode.change_selection(super::SelectionChangeRequest::JumpRows(1));
        assert_eq!(mode.get_selected_entry().unwrap().text_str, "plain a");
        assert!(save_and_clear_query(&mut mode, ""));
        assert_eq!(mode.active_tab, super::ClipboardTab::Favorite);
        assert_eq!(mode.order, [0, 1]);
        assert_eq!(mode.get_selected_entry().unwrap().text_str, "plain a");
        assert_eq!(
            mode.favorites_list.preview_strs.iter().collect::<Vec<_>>(),
            ["plain a", "https://b.example"]
        );
        let saved_store = ClipboardStore::load_from_file(&favorites_path, StoreKind::Favorites);
        assert_eq!(saved_store.get_entries()[0].text_str, "plain a");
        assert_eq!(saved_store.get_entries().len(), 2);
    }

    #[test]
    fn hiding_a_favorite_removes_it_from_the_favorites_file() {
        let temp_dir = tempfile::tempdir().unwrap();
        let favorites_path = temp_dir.path().join("favorites");
        let mut mode = ClipboardMode::from_stores(
            store_with_entries(StoreKind::History, &["history a"]),
            store_with_entries(StoreKind::Favorites, &["fav b", "fav a"]),
            Some(favorites_path.clone()),
            make_test_regions(),
            CBUiIcons::new_placeholders(),
        );
        // Note: Without this the test could send requests to a real daemon (this machine's clipboard history!)
        mode.is_daemon_running = false;

        mode.on_horizontal_arrow(-1, ""); // -> Favorite
        assert_eq!(mode.get_selected_entry().unwrap().text_str, "fav b");
        assert!(mode.on_hide(""));

        assert_eq!(mode.favorites_list.preview_strs.iter().collect::<Vec<_>>(), ["fav a"]);
        assert_eq!(mode.get_selected_entry().unwrap().text_str, "fav a");
        let saved_store = ClipboardStore::load_from_file(&favorites_path, StoreKind::Favorites);
        assert_eq!(saved_store.get_entries().len(), 1);
        assert_eq!(saved_store.get_entries()[0].text_str, "fav a");

        // With no daemon to take the entry, the history is left alone
        assert_eq!(mode.history_list.preview_strs.iter().collect::<Vec<_>>(), ["history a"]);

        // Hiding the last favorite leaves nothing selected, and a further hide does nothing
        assert!(mode.on_hide(""));
        assert!(mode.get_selected_entry().is_none());
        assert!(!mode.on_hide(""));
    }

    #[test]
    fn hiding_keeps_the_selected_row() {
        let mut mode = ClipboardMode::from_stores(
            ClipboardStore::new(StoreKind::History),
            store_with_entries(StoreKind::Favorites, &["fav a", "fav b", "fav c"]),
            None,
            make_test_regions(),
            CBUiIcons::new_placeholders(),
        );
        mode.is_daemon_running = false; // See the test above
        mode.on_horizontal_arrow(-1, ""); // -> Favorite

        // Hiding the middle row selects whatever slid up into it
        mode.change_selection(super::SelectionChangeRequest::JumpRows(1));
        assert_eq!(mode.get_selected_entry().unwrap().text_str, "fav b");
        assert!(mode.on_hide(""));
        assert_eq!(mode.get_selected_entry().unwrap().text_str, "fav c");

        // Hiding the last row selects the new last row
        assert!(mode.on_hide(""));
        assert_eq!(mode.get_selected_entry().unwrap().text_str, "fav a");
        assert_eq!(mode.selection.get_selected(), Some(0));
    }

    #[test]
    fn hiding_a_history_entry_needs_the_daemon() {
        let mut mode = mode_with_entries(&["alpha", "beta"]);
        mode.is_daemon_running = false;

        // The history belongs to the daemon, so without one nothing changes
        assert!(!mode.on_hide(""));
        assert_eq!(
            mode.history_list.preview_strs.iter().collect::<Vec<_>>(),
            ["alpha", "beta"]
        );
    }

    #[test]
    fn saving_saves_the_filtered_selection_and_clears_the_query_ordering() {
        let mut mode = mode_with_entries(&["alpha", "beta"]);
        mode.on_query_changed("beta");
        assert_eq!(mode.order.len(), 1);
        assert!(save_and_clear_query(&mut mode, "beta"));
        assert_eq!(mode.get_selected_entry().unwrap().text_str, "beta");
        assert_eq!(mode.active_tab, super::ClipboardTab::Favorite);
        assert_eq!(mode.order, [0]); // The (one) favorite, now listed for the empty query

        // Nothing selected: nothing to save
        let mut empty_mode = mode_with_entries(&[]);
        assert!(!save_and_clear_query(&mut empty_mode, ""));
        assert_eq!(empty_mode.active_tab, super::ClipboardTab::All);
    }

    #[test]
    fn favorite_tab_shows_only_favorites() {
        let mut mode = ClipboardMode::from_stores(
            store_with_entries(StoreKind::History, &["history a"]),
            store_with_entries(StoreKind::Favorites, &["https://fav.example", "fav b"]),
            None,
            make_test_regions(),
            CBUiIcons::new_placeholders(),
        );
        assert_eq!(mode.order, [0]);
        mode.on_horizontal_arrow(-1, ""); // -> Favorite
        assert_eq!(mode.order, [0, 1]);
        mode.order_by_query("fav b");
        assert_eq!(mode.order, [1]);
    }

    #[test]
    fn starts_with_every_entry_shown() {
        let mode = mode_with_entries(&["b", "a"]);
        assert_eq!(mode.order, [0, 1]);
        assert!(mode.get_selected_entry().is_some());
        assert!(mode_with_entries(&[]).get_selected_entry().is_none());
    }

    #[test]
    fn tabs_filter_by_kind_and_combine_with_query() {
        // Note: Newest first, so entry indices follow this order
        let mut mode = mode_with_entries(&["https://a.example", "/home/user/a.txt", "plain a", "https://b.example"]);
        assert_eq!(mode.active_tab, super::ClipboardTab::All);
        assert!(!mode.is_query_focused);
        assert_eq!(mode.order.len(), 4);

        // Left goes to the (empty) favorites tab, and another left wraps around to the last tab (Text)
        // Note: Changing tab redraws the header, list and footer, but never the query box
        let tab_change_flags = Some(RedrawFlags::HEADER | RedrawFlags::PARTIAL_LIST_ROWS | RedrawFlags::FOOTER);
        assert_eq!(mode.on_horizontal_arrow(-1, ""), tab_change_flags);
        assert!(mode.order.is_empty());
        assert_eq!(mode.on_horizontal_arrow(-1, ""), tab_change_flags);
        assert_eq!(mode.active_tab, super::ClipboardTab::Text);
        assert_eq!(mode.order, [2]);

        // Right wraps back to Favorites, then x2 -> All, File
        mode.on_horizontal_arrow(1, "");
        assert_eq!(mode.active_tab, super::ClipboardTab::Favorite);
        mode.on_horizontal_arrow(1, "");
        mode.on_horizontal_arrow(1, "");
        assert_eq!(mode.active_tab, super::ClipboardTab::File);
        assert_eq!(mode.order, [1]);
        mode.on_horizontal_arrow(1, "");
        assert_eq!(mode.order, [0, 3]);
        // The query is kept when changing tab
        mode.order_by_query("b.example");
        assert_eq!(mode.order, [3]);

        // Text is the last tab
        mode.on_horizontal_arrow(1, "a");
        assert_eq!(mode.order, [2]);
    }

    #[test]
    fn clicking_a_tab_switches_to_it_and_focuses_the_tabs() {
        let mut mode = mode_with_entries(&["https://a.example", "plain a"]);
        mode.is_query_focused = true;
        let file_tab_rect = mode.get_tab_rect(2);
        let click_pos = (file_tab_rect.x + file_tab_rect.w / 2, file_tab_rect.y);

        let tab_change_flags = RedrawFlags::HEADER | RedrawFlags::PARTIAL_LIST_ROWS | RedrawFlags::FOOTER;
        assert_eq!(mode.on_header_clicked(click_pos, ""), tab_change_flags);
        assert_eq!(mode.active_tab, super::ClipboardTab::File);
        assert!(!mode.is_query_focused);

        // Clicking the active tab again changes nothing (focus was already on the tabs)
        assert_eq!(mode.on_header_clicked(click_pos, ""), RedrawFlags::NONE);

        // Clicking the active tab while the query has focus only moves the focus
        mode.is_query_focused = true;
        assert_eq!(mode.on_header_clicked(click_pos, ""), RedrawFlags::HEADER);
        assert!(!mode.is_query_focused);
    }

    #[test]
    fn clicking_the_query_focuses_it_unless_empty() {
        let mut mode = mode_with_entries(&["a", "b"]);
        assert_eq!(mode.on_query_clicked(""), RedrawFlags::NONE);
        assert!(!mode.is_query_focused);

        assert_eq!(mode.on_query_clicked("a"), RedrawFlags::HEADER);
        assert!(mode.is_query_focused);
        assert_eq!(mode.on_query_clicked("a"), RedrawFlags::NONE); // Already focused
    }

    #[test]
    fn focus_moves_between_tabs_and_query() {
        let mut mode = mode_with_entries(&["a", "b"]);
        assert!(!mode.is_query_focused);

        // Tab toggles focus (which only changes how the header looks)
        assert_eq!(mode.on_tab(""), RedrawFlags::HEADER);
        assert!(mode.is_query_focused);
        assert_eq!(mode.on_tab(""), RedrawFlags::HEADER);
        assert!(!mode.is_query_focused);

        // Typing hands focus to the query
        mode.on_query_changed("a");
        assert!(mode.is_query_focused);

        // Clearing the query hands focus back to the tabs, and typing again returns it to the query
        mode.on_query_changed("");
        assert!(!mode.is_query_focused);
        mode.on_query_changed("a");
        assert!(mode.is_query_focused);

        // Scrolling the list hands focus to the tabs (and needs a redraw for that, even with nothing to scroll)
        mode.on_query_changed("a");
        assert!(mode.is_query_focused);
        let redraw_flags = mode.change_selection(super::SelectionChangeRequest::JumpRows(1));
        assert!(redraw_flags.contains(RedrawFlags::HEADER));
        assert!(!mode.is_query_focused);

        // With no matches there's nothing to scroll, so focus stays on the query
        mode.on_query_changed("no stub entry has this text");
        assert!(mode.order.is_empty());
        assert!(
            mode.change_selection(super::SelectionChangeRequest::JumpRows(1))
                .is_empty()
        );
        assert!(mode.is_query_focused);

        // With text in the query, arrows are left to the caret
        mode.on_query_changed("a");
        assert_eq!(mode.on_horizontal_arrow(1, "a"), None);
        assert!(mode.is_query_focused);
        assert_eq!(mode.active_tab, super::ClipboardTab::All);

        // With an empty query, an arrow takes focus for the tabs and steps right away
        assert!(mode.on_horizontal_arrow(1, "").is_some());
        assert!(!mode.is_query_focused);
        assert_eq!(mode.active_tab, super::ClipboardTab::File);

        // Once the tabs have focus, arrows step even with text in the query
        assert!(mode.on_horizontal_arrow(1, "a").is_some());
        assert_eq!(mode.active_tab, super::ClipboardTab::Url);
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
            let text_str = &mode.history_list.store.get_entries()[entry_idx as usize].text_str;
            text_str.to_lowercase().contains("https://")
        }));

        mode.order_by_query("no stub entry has this text");
        assert!(mode.order.is_empty());
        assert!(mode.get_selected_entry().is_none());
    }

    /// A renderer over in-memory buffers
    fn make_test_renderer() -> crate::imports::rendering::Renderer {
        crate::imports::rendering::Renderer::new_in_memory(Layout::new())
    }

    #[test]
    fn header_update_matches_a_full_draw_and_damages_every_change() {
        let states: Vec<(super::ClipboardTab, bool)> = super::ClipboardTab::TABS
            .into_iter()
            .flat_map(|tab| [(tab, false), (tab, true)])
            .collect();

        let mut mode = mode_with_entries(&["a"]);
        let mut renderer = make_test_renderer();

        // Draw each state in full once, as a snapshot of its pixels
        // Note: draw_header repaints the whole header area, so the snapshots don't pile up on each other
        let frames: Vec<((super::ClipboardTab, bool), Vec<u8>)> = states
            .iter()
            .map(|&state| {
                mode.active_tab = state.0;
                mode.is_query_focused = state.1;
                mode.draw_header(&mut renderer);
                (state, renderer.overlay.buffer.pixels.to_vec())
            })
            .collect();

        // Go from each state to each other one with a partial update, and compare to the full draw
        for &(old_state, ref old_pixels) in &frames {
            for &(new_state, ref expected_pixels) in &frames {
                renderer.overlay.buffer.pixels.copy_from_slice(old_pixels);
                mode.last_drawn_tab = Some(old_state); // What drawing the old state in full would have recorded
                renderer.clear_damage();
                mode.active_tab = new_state.0;
                mode.is_query_focused = new_state.1;
                mode.update_header(&mut renderer);

                let context_str = format!(
                    "{:?}/{:?} to {:?}/{:?}",
                    old_state.0, old_state.1, new_state.0, new_state.1
                );
                assert!(
                    renderer.overlay.buffer.pixels[..] == expected_pixels[..],
                    "pixels differ after updating {context_str}"
                );

                // Every changed pixel has to be inside the damage
                assert_eq!(
                    renderer.overlay.find_undamaged_change(old_pixels),
                    None,
                    "a changed pixel isn't damaged when updating {context_str}"
                );

                // An unchanged state shouldn't damage anything
                if old_state == new_state {
                    assert!(
                        renderer.overlay.get_damage_rects().is_empty(),
                        "damage for an unchanged header"
                    );
                }
            }
        }
    }
}
