use std::cmp::Reverse;
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use crate::imports;
use imports::caching::appsearch_cache::{self, IconSlots};
use imports::config as conf;
use imports::display_modes::appsearch::app_data_columns::{AppDataColumns, AppExtras};
use imports::display_modes::appsearch::usage::{AppUsage, UsageRank};
use imports::list_selection::{ListSelection, SelectionChangeRequest};
use imports::query_match::get_match_score;
use imports::query_narrowing::QueryNarrowing;
use imports::xdg_pathing as xdg;

// Offsets that keep name matches ahead of generic name matches, ahead of runtime keyword matches (e.g. "flatpak")
const SCORE_GENERIC_NAME_BASE: u16 = 1_000;
const SCORE_RUNTIME_KEYWORD_BASE: u16 = 2_000;

// Launched apps get a score bonus (lower is better) while filtering, which is capped at the gap between a prefix match
// and a "contains" match, so heavy use can't lift a scattered fuzzy match over a contiguous one
const SCORE_BONUS_PER_LAUNCH: u32 = 1;
const SCORE_BONUS_MAX: u32 = 10;

/// How an app is launched/packaged
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppRuntimeType {
    Normal = 0,
    Terminal = 1,
    Flatpak = 2,
    AppImage = 3,
}

impl AppRuntimeType {
    /// Short label drawn next to the app name, or `None` if the kind isn't worth flagging.
    pub fn get_indicator_label(self) -> Option<&'static str> {
        match self {
            AppRuntimeType::Normal => None,
            AppRuntimeType::Terminal => Some("T"),
            AppRuntimeType::Flatpak => Some("F"),
            AppRuntimeType::AppImage => Some("A"),
        }
    }

    /// Lowercase word that searches can match against (the weakest kind of match), or `None` for normal apps.
    pub fn get_search_keyword(self) -> Option<&'static str> {
        match self {
            AppRuntimeType::Normal => None,
            AppRuntimeType::Terminal => Some("terminal"),
            AppRuntimeType::Flatpak => Some("flatpak"),
            AppRuntimeType::AppImage => Some("appimage"),
        }
    }

    /// Byte used for this kind in the cache file.
    pub fn to_u8(self) -> u8 {
        self as u8
    }

    /// Inverse of `to_u8`. Returns `None` for unknown bytes (e.g. a damaged cache).
    pub fn from_u8(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(AppRuntimeType::Normal),
            1 => Some(AppRuntimeType::Terminal),
            2 => Some(AppRuntimeType::Flatpak),
            3 => Some(AppRuntimeType::AppImage),
            _ => None,
        }
    }
}

/// What drawing needs for one app (borrowed from the `AppDataColumns`).
#[derive(Debug, Clone, Copy)]
pub struct AppRow<'a> {
    pub display_name: &'a str,
    pub runtime_type: AppRuntimeType,
    pub icon_name: Option<&'a str>, // Theme icon name or path (`None` if the app has no icon)
}

/// What launching, the footer and debug info need for one app (borrowed from the `AppDataColumns`).
#[derive(Debug, Clone, Copy)]
pub struct AppDetails<'a> {
    pub id: &'a str,
    pub exec: &'a str,
    pub comment: &'a str, // Empty if the app has none
}

/// Which part of each app the query is matched against (switched with Tab)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchField {
    Name,
    Exec,
    Keywords,
    Categories,
}

impl SearchField {
    /// The next field in the Tab cycle (wraps around)
    pub fn get_next(self) -> Self {
        match self {
            Self::Name => Self::Exec,
            Self::Exec => Self::Keywords,
            Self::Keywords => Self::Categories,
            Self::Categories => Self::Name,
        }
    }

    /// Short label for the input badge
    pub fn get_badge_label(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Exec => "exec",
            Self::Keywords => "keys",
            Self::Categories => "cate",
        }
    }

    /// True if searching this field needs the app's `AppExtras`
    pub fn needs_extras(self) -> bool {
        matches!(self, Self::Keywords | Self::Categories)
    }
}

/// Everything parsed from one `.desktop` file. Only used while scanning: the apps are kept whole so they can be
/// sorted, then split into the `AppDataColumns` (which is what the list and the cache file actually hold).
#[derive(Debug)]
pub struct ParsedEntry {
    pub display_name: String,       // Name that appears in menu
    pub name_lower: String,         // Lowercase copy of name, for filtering by keystroke
    pub generic_name_lower: String, // Empty if there is none
    pub keywords_lower: String,     // Lowercase, space separated (see `parse_list_lower`). Empty if there are none
    pub categories_lower: String,   // Same format as the keywords
    pub runtime_type: AppRuntimeType,
    pub id: String,
    pub exec: String,
    pub comment: String,           // Empty if there is none
    pub icon_name: Option<String>, // Theme icon name or path
}

/// Directories that may contain `applications/*.desktop`, highest priority first
/// (user directory, then each entry of `$XDG_DATA_DIRS`).
fn application_dirs() -> Vec<PathBuf> {
    xdg::data_search_dirs("applications")
}

/// Finds the `.desktop` file that the entry `id` was loaded from. The loader keeps
/// the first file with a given name in priority order, so the first match here is it.
pub fn find_desktop_file(id: &str) -> Option<PathBuf> {
    let file_name = format!("{id}.desktop");
    application_dirs()
        .into_iter()
        .map(|dir| dir.join(&file_name))
        .find(|path| path.is_file())
}

/// Parses the `[Desktop Entry]` group of a `.desktop` file. Returns `None` for
/// entries that shouldn't be shown (not an application, hidden, missing
/// `Name`/`Exec`, or needing a terminal when `has_terminal` is false). Apps that
/// need a terminal get the `Terminal` runtime type (the terminal command itself is
/// added at launch time).
fn parse_desktop_entry(id: &str, contents: &str, has_terminal: bool) -> Option<ParsedEntry> {
    let mut in_main_group = false;
    let mut name = None;
    let mut exec = None;
    let mut comment = String::new();
    let mut generic_name_lower = String::new();
    let mut keywords_lower = String::new();
    let mut categories_lower = String::new();
    let mut icon_str = None;
    let mut is_application = false;
    let mut needs_terminal = false;

    for line in contents.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            // Only the main group matters; `[Desktop Action ...]` groups are skipped.
            in_main_group = line == "[Desktop Entry]";
            continue;
        }
        if !in_main_group {
            continue;
        }

        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        // Localized keys like `Name[de]` have a '[' in the key, so they never
        // match the plain keys below and are ignored for now.
        match key.trim() {
            "Type" => is_application = value.trim() == "Application",
            "Name" => name = Some(value.trim().to_string()),
            "Exec" => exec = Some(strip_field_codes(value.trim())),
            "GenericName" => generic_name_lower = value.trim().to_lowercase(),
            "Keywords" => keywords_lower = parse_semicolon_list_lower(value),
            "Categories" => categories_lower = parse_semicolon_list_lower(value),
            "Comment" => comment = parse_comment(value),
            "Icon" => icon_str = Some(value.trim().to_string()).filter(|v| !v.is_empty()),
            "NoDisplay" | "Hidden" if value.trim() == "true" => return None,
            "Terminal" => needs_terminal = value.trim() == "true",
            _ => {}
        }
    }

    if !is_application {
        return None;
    }

    let display_name = name?;
    let name_lower = display_name.to_lowercase();
    let exec = exec?;

    // Flag applications by launch type
    // Note: the AppImage check ignores case without allocating a lowercase copy of `exec`
    let runtime_type = if needs_terminal {
        // Note: without a terminal to run it in, the app can't be launched, so it's left out
        if !has_terminal {
            return None;
        }
        AppRuntimeType::Terminal
    } else if exec.contains("flatpak") {
        AppRuntimeType::Flatpak
    } else if exec
        .as_bytes()
        .windows(b"appimage".len())
        .any(|window| window.eq_ignore_ascii_case(b"appimage"))
    {
        AppRuntimeType::AppImage
    } else {
        AppRuntimeType::Normal
    };

    Some(ParsedEntry {
        display_name,
        name_lower,
        generic_name_lower,
        keywords_lower,
        categories_lower,
        runtime_type,
        id: id.to_string(),
        exec,
        comment,
        icon_name: icon_str,
    })
}

/// Turns a `;` separated list value (`Keywords=` or `Categories=`) into lowercase text with the values separated by
/// single spaces, so it can be matched like any other text. Empty values are dropped.
fn parse_semicolon_list_lower(value: &str) -> String {
    let mut list_lower = String::with_capacity(value.len());
    for item_str in value.split(';').map(str::trim).filter(|item_str| !item_str.is_empty()) {
        if !list_lower.is_empty() {
            list_lower.push(' ');
        }
        list_lower.extend(item_str.chars().flat_map(char::to_lowercase));
    }
    list_lower
}

/// Cleans up a `Comment=` value (trimmed, no trailing '.') and caps it at `MAX_COMMENT_CHARS`.
/// Returns an empty string if nothing is left.
fn parse_comment(value: &str) -> String {
    let value = value.trim().trim_end_matches('.');
    // Note: the capacity is in bytes, so it's only exact for ASCII, but it never over-allocates past the cap
    let mut comment = String::with_capacity(value.len().min(conf::appsearch::MAX_COMMENT_CHARS));
    comment.extend(value.chars().take(conf::appsearch::MAX_COMMENT_CHARS));
    comment
}

/// Removes field codes such as `%u` / `%F` from an `Exec` line (they stand in
/// for files/URLs we never pass). `%%` is a literal percent sign.
fn strip_field_codes(exec: &str) -> String {
    let mut out = String::with_capacity(exec.len());
    let mut chars = exec.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        if chars.next() == Some('%') {
            out.push('%');
        }
    }
    out.trim().to_string()
}

/// Scans the XDG application directories and returns all displayable apps,
/// sorted by name. When the same file ID appears in several directories, the
/// earliest (highest-priority) one wins. `has_terminal` is passed on to the parser.
fn load_from_app_directories(has_terminal: bool, app_dirs: &[PathBuf]) -> Vec<ParsedEntry> {
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut apps = Vec::new();

    let t1 = Instant::now();
    for dir in app_dirs {
        let Ok(read_dir) = fs::read_dir(dir) else {
            continue;
        };
        for entry in read_dir.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|ext| ext != "desktop") {
                continue;
            }
            let Some(id) = path.file_name().map(|f| f.to_string_lossy().into_owned()) else {
                continue;
            };
            // Insert even if the entry turns out hidden: a hidden user entry
            // should also shadow the system one.
            if !seen_ids.insert(id.clone()) {
                continue;
            }
            let Ok(contents) = fs::read_to_string(&path) else {
                continue;
            };
            let id = id.strip_suffix(".desktop").unwrap_or(&id);
            if let Some(app) = parse_desktop_entry(id, &contents, has_terminal) {
                apps.push(app);
            }
        }
    }

    apps.sort_by(|a, b| a.name_lower.cmp(&b.name_lower));
    if conf::debug::PRINT_LOAD_TIMES {
        println!("Parsed app entries in {} us", t1.elapsed().as_micros());
    }
    apps
}

/// All installed apps plus the current view of them: which ones match the
/// query and in what order. `order` only ever holds valid indices into `data`, because
/// all of these fields are private and only changed through these methods.
pub struct AppList {
    app_data: AppDataColumns,
    order: Vec<u16>,                 // App indices matching the query, best match first
    selection: ListSelection,        // Rows are positions in `order` (not app indices)
    scored_scratch: Vec<(u16, u16)>, // Reused by `order_by_query`: (score, app index) for each match
    query_lower_scratch: String,     // Reused by `order_by_query`: lowercase copy of the query
    usage_ranks: Vec<UsageRank>,     // Indexed by app index. Empty when usage isn't used (all apps rank the same)
    search_field: SearchField,       // What the query is matched against
    field_lower_scratch: String,     // Reused by `fill_order`: lowercase copy of a field that isn't stored lowercase
    query_narrowing: QueryNarrowing, // Earlier query results, cleared when the searched field changes
}

impl AppList {
    /// Scans the system for app entries; the initial order shows all of them.
    /// `has_terminal` says whether a terminal command is configured; without one, terminal apps are left out.
    ///
    /// The entries come from the saved app cache file when it's still up to date (which skips reading every
    /// `.desktop` file). Otherwise they're scanned for, and a new cache file is made for the next launch.
    /// The file also holds the apps' icons, so its icon slots are returned as well (None if there's no usable file).
    /// `icon_key` and `bytes_per_icon` describe the icons, as the file is only used if they match what it was made
    /// with.
    pub fn read_system_entries(has_terminal: bool, icon_key: &str, bytes_per_icon: usize) -> (Self, Option<IconSlots>) {
        // Note: The key includes when each directory was last changed, and it's made *before* scanning. If something
        // changes during the scan, the saved file then looks out of date, so the next launch scans again
        let app_dirs = application_dirs();
        let cache_key = format!(
            "{};icons={icon_key}",
            appsearch_cache::build_app_key(has_terminal, &app_dirs)
        );
        let cache_path = appsearch_cache::get_app_cache_path();

        let timer = Instant::now();
        let opened_cache = cache_path
            .as_deref()
            .and_then(|path| appsearch_cache::open_app_cache(path, &cache_key, bytes_per_icon));
        let (columns, icon_slots) = match opened_cache {
            Some(opened) => {
                if conf::debug::PRINT_LOAD_TIMES {
                    println!(
                        "Loaded {} app entries from cache in {} us",
                        opened.columns.get_len(),
                        timer.elapsed().as_micros()
                    );
                }
                (opened.columns, Some(opened.icon_slots))
            }
            None => {
                let columns = AppDataColumns::from_parsed(load_from_app_directories(has_terminal, &app_dirs));
                let icon_slots = cache_path.as_deref().and_then(|path| {
                    appsearch_cache::create_app_cache(path, &cache_key, bytes_per_icon, &columns)
                        .map_err(|err| eprintln!("Failed to save the app cache: {err}"))
                        .ok()
                });
                (columns, icon_slots)
            }
        };
        (Self::new(columns), icon_slots)
    }

    /// Makes a list showing all of `data`, in its own order
    fn new(data: AppDataColumns) -> Self {
        let num_apps = data.get_len();
        let mut list = Self {
            app_data: data,
            order: Vec::with_capacity(num_apps),
            selection: ListSelection::new(),
            scored_scratch: Vec::with_capacity(num_apps),
            query_lower_scratch: String::with_capacity(32),
            usage_ranks: Vec::with_capacity(num_apps),
            search_field: SearchField::Name,
            field_lower_scratch: String::new(),
            query_narrowing: QueryNarrowing::new(),
        };
        list.order_by_query("");
        list
    }

    /// Makes sure the keywords and categories are loaded, reading them from the cache file's slots
    /// If they can't be read, every app is treated as having none, so those fields just match nothing.
    pub fn ensure_extras(&mut self, cache_slots: Option<&IconSlots>) {
        if self.app_data.get_extras().is_some() {
            return;
        }
        let extras = cache_slots
            .and_then(|slots| slots.read_extras())
            .unwrap_or_else(|| AppExtras::empty(self.app_data.get_len()));
        self.app_data.set_extras(extras);
        self.query_narrowing.invalidate(); // Keyword/category matches were empty until now
    }

    pub fn get_search_field(&self) -> SearchField {
        self.search_field
    }

    /// Changes what the query is matched against. Call `order_by_query` afterwards to apply it
    pub fn set_search_field(&mut self, search_field: SearchField) {
        self.search_field = search_field;
        self.query_narrowing.invalidate();
    }

    /// Takes each app's rank from `usage`, for use by the next `order_by_query` (which has to be called by the
    /// caller, since only it knows the current query)
    pub fn set_usage(&mut self, usage: &AppUsage) {
        self.usage_ranks.clear();
        self.usage_ranks
            .extend((0..self.app_data.get_len()).map(|app_idx| usage.get_rank(self.app_data.get_details(app_idx).id)));
    }

    /// Number of apps in the list, before filtering (also the number of per-app slots, e.g. for icons)
    pub fn get_num_apps(&self) -> usize {
        self.app_data.get_len()
    }

    /// Number of ordered entries after filtering by query
    pub fn get_num_queried(&self) -> usize {
        return self.order.len();
    }

    /// Recomputes which apps match `query` (case-insensitive, see `query_match`) and
    /// their order, best first: apps matched by name come before apps matched only by their
    /// generic name, which come before apps matched only by the start of their runtime type
    /// keyword (e.g. "flatpak"). Within a name or generic name, better scores come first (e.g. names
    /// starting with the query). Equal scores keep the apps' own order, so an alphabetical
    /// app list gives alphabetical results. An empty query matches all.
    ///
    /// Usage (see `set_usage`) decides what's left: with an empty query, pinned apps (newest pin first) come
    /// first, then the rest in the apps' own order. With a query, pins are ignored, and launched apps get a score
    /// bonus (capped, so heavy use only wins close calls), then equal scores go to the more launched app.
    ///
    /// Each app is scored once, by the best field it matches. `order`, the
    /// score buffer and the lowercase query are cleared first but keep their capacity, so this rarely reallocates.
    /// The selection and scroll go back to the top match, since the old row may
    /// now hold a different app or not exist.
    pub fn order_by_query(&mut self, query: &str) {
        self.fill_order(query);
        self.selection.reset_selection(self.order.len());
    }

    /// Does the work of `order_by_query`, but leaves the selection alone
    fn fill_order(&mut self, query: &str) {
        // Lowercase into the reused buffer
        // Note: lowercasing per char skips `str::to_lowercase`'s word-final sigma rule (Σ -> ς), a negligible
        // difference
        self.query_lower_scratch.clear();
        self.query_lower_scratch
            .extend(query.chars().flat_map(char::to_lowercase));
        let query = self.query_lower_scratch.as_str();

        self.order.clear();

        // Empty query: everything matches, with pinned apps first, then the apps' own order
        if query.is_empty() {
            // Note: the count is at most MAX_APPS (checked in `AppDataColumns::from_parsed`), so this always fits
            self.order.extend(0..self.app_data.get_len() as u16);
            if !self.usage_ranks.is_empty() {
                // Note: The sort is stable, so unpinned apps (which all have pin order 0) keep the apps' own order
                let usage_ranks = &self.usage_ranks;
                self.order
                    .sort_by_key(|&app_idx| Reverse(usage_ranks[app_idx as usize].pin_order));
            }
            return;
        }

        let filter_start = conf::debug::PRINT_QUERY_FILTER_TIMES.then(Instant::now);

        // Score each app by the best field it matches, in a single scan
        let use_fuzzy_on_names = conf::shared::FUZZY_MATCHING;
        let use_fuzzy_on_non_names = conf::appsearch::USE_FUZZY_ON_NON_NAMES;
        // Returns the match type's base score and the match score within it, or None if the app doesn't match
        let app_data = &self.app_data;
        let search_field = self.search_field;
        let field_lower_scratch = &mut self.field_lower_scratch;
        let mut get_app_score = |i: usize| -> Option<(u16, u16)> {
            Some(if search_field != SearchField::Name {
                // Other fields are matched on their own, with no generic name or runtime keyword fallbacks
                // Note: Keywords and categories that aren't loaded (see `ensure_extras`) match nothing
                let field_score = match search_field {
                    SearchField::Exec => {
                        // Note: Execs aren't stored lowercase, so lowercase into the reused buffer
                        field_lower_scratch.clear();
                        field_lower_scratch.extend(app_data.get_exec(i).chars().flat_map(char::to_lowercase));
                        get_match_score(field_lower_scratch, query, use_fuzzy_on_non_names)
                    }
                    SearchField::Keywords => app_data.get_extras().and_then(|extras| {
                        get_match_score(extras.keywords_lower.get(i), query, use_fuzzy_on_non_names)
                    }),
                    SearchField::Categories => app_data.get_extras().and_then(|extras| {
                        get_match_score(extras.categories_lower.get(i), query, use_fuzzy_on_non_names)
                    }),
                    SearchField::Name => None,
                };
                (0, field_score?)
            } else if let Some(score) = get_match_score(app_data.get_name_lower(i), query, use_fuzzy_on_names) {
                (0, score)
            } else if let Some(score) = get_match_score(app_data.get_generic_name_lower(i), query, use_fuzzy_on_names) {
                (SCORE_GENERIC_NAME_BASE, score)
            } else if app_data
                .get_runtime_type(i)
                .get_search_keyword()
                .is_some_and(|keyword| query.split_whitespace().all(|token| keyword.starts_with(token)))
            {
                (SCORE_RUNTIME_KEYWORD_BASE, 0)
            } else {
                return None;
            })
        };

        // Only apps that matched a query this one extends can match (see `QueryNarrowing`), so most edits only
        // re-check the earlier matches. Note: Matching doesn't depend on usage, so usage changes don't invalidate it
        let match_idxs = self.query_narrowing.narrow(query, app_data.get_len(), |app_idx| {
            get_app_score(app_idx as usize).is_some()
        });

        // Note: This scores the matches a second time, but only the (usually few) matches rather than every app
        self.scored_scratch.clear();
        for &app_idx in match_idxs {
            let Some((base_score, match_score)) = get_app_score(app_idx as usize) else {
                continue;
            };
            // Note: The usage bonus only applies to the match part, so it can never move an app into a better match
            // type
            let launch_count = self
                .usage_ranks
                .get(app_idx as usize)
                .map_or(0, |rank| rank.launch_count);
            let usage_bonus = launch_count.saturating_mul(SCORE_BONUS_PER_LAUNCH).min(SCORE_BONUS_MAX) as u16;
            self.scored_scratch
                .push((base_score + match_score.saturating_sub(usage_bonus), app_idx));
        }

        // Best score first, then the more launched app, then the apps' own order. Note: The app index is an explicit
        // key (instead of relying on a stable sort) so the result doesn't depend on the order we scored the apps in
        let usage_ranks = &self.usage_ranks;
        self.scored_scratch.sort_unstable_by_key(|&(score, app_idx)| {
            let launch_count = usage_ranks.get(app_idx as usize).map_or(0, |rank| rank.launch_count);
            (score, Reverse(launch_count), app_idx)
        });
        self.order
            .extend(self.scored_scratch.iter().map(|&(_, app_idx)| app_idx));

        if let Some(filter_start) = filter_start {
            eprintln!(
                "App filter {query:?}: {} matches in {:?}",
                self.order.len(),
                filter_start.elapsed()
            );
        }
    }

    /// The currently highlighted app (its drawing data, then its launching data), or `None` when
    /// nothing matches the query
    pub fn get_selection(&self) -> Option<(AppRow<'_>, AppDetails<'_>)> {
        let row_idx = self.selection.get_selected()?;
        self.order.get(row_idx).map(|&i| {
            let app_idx = i as usize;
            (self.app_data.get_row(app_idx), self.app_data.get_details(app_idx))
        })
    }

    /// How many apps match the query
    pub fn get_num_rows(&self) -> usize {
        self.order.len()
    }

    /// A copy of the current selection & scroll state
    pub fn get_list_selection(&self) -> ListSelection {
        self.selection
    }

    /// Applies a selection change. Allows wrap-around on single row deltas, otherwise clamps to edges.
    /// Returns true if the selection actually changed.
    pub fn apply_selection_request(&mut self, request: SelectionChangeRequest, visible_rows: usize) -> bool {
        self.selection.apply(request, self.order.len(), visible_rows)
    }

    /// How many entries are on screen: those from the scroll position on, up to `visible_rows`
    pub fn get_num_visible(&self, visible_rows: usize) -> usize {
        self.order
            .len()
            .saturating_sub(self.selection.get_scroll())
            .min(visible_rows)
    }

    /// The entry drawn in screen `slot` (0 is the top visible row), with its app index (for per-app data
    /// like icons) and whether it is the selected one. `None` if the slot is off screen or empty.
    pub fn get_visible_row(&self, slot: usize, visible_rows: usize) -> Option<(usize, AppRow<'_>, bool)> {
        if slot >= visible_rows {
            return None;
        }
        let row_idx = self.selection.get_scroll() + slot;
        let app_idx = *self.order.get(row_idx)? as usize;
        Some((
            app_idx,
            self.app_data.get_row(app_idx),
            self.selection.is_selected(row_idx),
        ))
    }
}

#[cfg(test)]
mod tests {

    use super::{AppDataColumns, AppList, AppRuntimeType, AppUsage, ParsedEntry, SearchField, parse_desktop_entry};

    fn app_with_icon(name: &str, icon: Option<&str>) -> ParsedEntry {
        let icon_line = icon.map(|i| format!("Icon={i}\n")).unwrap_or_default();
        let contents = format!("[Desktop Entry]\nType=Application\nName={name}\nExec=app\n{icon_line}");
        parse_desktop_entry(name, &contents, false).unwrap()
    }

    fn list_of(parsed: Vec<ParsedEntry>) -> AppList {
        AppList::new(AppDataColumns::from_parsed(parsed))
    }

    #[test]
    fn icon_names_follow_the_entry_order() {
        let data = AppDataColumns::from_parsed(vec![
            app_with_icon("A", Some("a")),
            app_with_icon("B", None),
            app_with_icon("C", Some("a")),
        ]);
        let icon_names: Vec<Option<&str>> = (0..data.get_len()).map(|i| data.get_icon_name(i)).collect();
        assert_eq!(icon_names, [Some("a"), None, Some("a")]);
    }

    const TERMINAL_APP: &str = "[Desktop Entry]\nType=Application\nName=Htop\nExec=htop -d 5\nTerminal=true\n";

    #[test]
    fn terminal_apps_are_flagged_without_changing_the_searchable_name() {
        let app = parse_desktop_entry("htop", TERMINAL_APP, true).unwrap();
        assert_eq!(app.exec, "htop -d 5");
        assert_eq!(app.runtime_type, AppRuntimeType::Terminal);
        assert_eq!(app.display_name, "Htop");
        assert_eq!(app.name_lower, "htop");
    }

    #[test]
    fn terminal_apps_are_hidden_without_a_terminal() {
        assert!(parse_desktop_entry("htop", TERMINAL_APP, false).is_none());
    }

    #[test]
    fn terminal_key_before_exec_still_works() {
        let contents = "[Desktop Entry]\nType=Application\nTerminal=true\nName=Htop\nExec=htop\n";
        let app = parse_desktop_entry("htop", contents, true).unwrap();
        assert_eq!(app.exec, "htop");
        assert_eq!(app.runtime_type, AppRuntimeType::Terminal);
    }

    #[test]
    fn normal_apps_are_unchanged() {
        let contents = "[Desktop Entry]\nType=Application\nName=Firefox\nExec=firefox %u\n";
        for has_terminal in [true, false] {
            let app = parse_desktop_entry("firefox", contents, has_terminal).unwrap();
            assert_eq!(app.exec, "firefox");
            assert_eq!(app.runtime_type, AppRuntimeType::Normal);
            assert_eq!(app.display_name, "Firefox");
        }
    }

    fn app_named(name: &str, generic: Option<&str>) -> ParsedEntry {
        let generic_line = generic.map(|g| format!("GenericName={g}\n")).unwrap_or_default();
        let contents = format!("[Desktop Entry]\nType=Application\nName={name}\nExec=app\n{generic_line}");
        parse_desktop_entry(name, &contents, false).unwrap()
    }

    #[test]
    fn keyword_and_category_lists_are_lowercased_and_space_separated() {
        let contents = "[Desktop Entry]\nType=Application\nName=Files\nExec=nautilus\n\
                        Keywords=Folder;Manager;;Explore;\nCategories=GNOME;Utility;FileManager;\n\
                        Keywords[de]=Ordner;\n";
        let app = parse_desktop_entry("files", contents, false).unwrap();
        assert_eq!(app.keywords_lower, "folder manager explore"); // Localized keys are ignored
        assert_eq!(app.categories_lower, "gnome utility filemanager");
    }

    #[test]
    fn exec_keywords_and_categories_can_be_searched() {
        let files = "[Desktop Entry]\nType=Application\nName=Files\nExec=nautilus --new-window %U\n\
                     Keywords=Folder;Manager;\nCategories=Utility;FileManager;\n";
        let plain = "[Desktop Entry]\nType=Application\nName=Plain\nExec=plain\n";
        let mut list = list_of(vec![
            parse_desktop_entry("files", files, false).unwrap(),
            parse_desktop_entry("plain", plain, false).unwrap(),
        ]);

        // The name field doesn't find these
        assert!(matches(&mut list, "nautilus").is_empty());
        assert!(matches(&mut list, "folder").is_empty());

        list.set_search_field(SearchField::Exec);
        assert_eq!(matches(&mut list, "nautilus"), ["Files"]);

        list.set_search_field(SearchField::Keywords);
        assert_eq!(matches(&mut list, "folder"), ["Files"]);
        assert_eq!(matches(&mut list, "manager folder"), ["Files"]);
        assert!(matches(&mut list, "utility").is_empty());

        list.set_search_field(SearchField::Categories);
        assert_eq!(matches(&mut list, "filemanager"), ["Files"]);

        // An empty query still lists every app, whichever field is searched
        assert_eq!(matches(&mut list, ""), ["Files", "Plain"]);
    }

    fn matches(list: &mut AppList, query: &str) -> Vec<String> {
        list.order_by_query(query);
        (0..list.get_num_visible(100))
            .filter_map(|slot| list.get_visible_row(slot, 100))
            .map(|(_, app, _)| app.display_name.to_string())
            .collect()
    }

    #[test]
    fn generic_name_matches_rank_after_name_matches() {
        let mut list = list_of(vec![
            app_named("Browser Tool", None),
            app_named("Firefox", Some("Web Browser")),
            app_named("My Browser", None),
        ]);
        // Prefix, then contains, then generic-name-only.
        assert_eq!(matches(&mut list, "browser"), ["Browser Tool", "My Browser", "Firefox"]);
        assert_eq!(matches(&mut list, "WEB"), ["Firefox"]);
        assert_eq!(matches(&mut list, "").len(), 3);
    }

    #[test]
    fn runtime_type_keyword_matches_rank_last() {
        let flatpak = "[Desktop Entry]\nType=Application\nName=Zed\nExec=flatpak run dev.zed.Zed\n";
        let appimage = "[Desktop Entry]\nType=Application\nName=Tool\nExec=/home/u/Apps/Tool.AppImage\n";
        let mut list = list_of(vec![
            parse_desktop_entry("zed", flatpak, false).unwrap(),
            parse_desktop_entry("tool", appimage, false).unwrap(),
            app_named("Flatbed", None),
            app_named("Plain", Some("flat thing")),
        ]);
        assert_eq!(list.app_data.get_runtime_type(1), AppRuntimeType::AppImage);
        // Name prefix, then generic name, then runtime type keyword
        assert_eq!(matches(&mut list, "fla"), ["Flatbed", "Plain", "Zed"]);
        assert_eq!(matches(&mut list, "APPI"), ["Tool"]);
        // Only the start of the keyword counts
        assert!(matches(&mut list, "pak").is_empty());
    }

    #[test]
    fn comment_is_kept_and_missing_or_empty_comment_is_blank() {
        let with = "[Desktop Entry]\nType=Application\nName=A\nExec=a\nComment=Does things.\n";
        let empty = "[Desktop Entry]\nType=Application\nName=A\nExec=a\nComment=\n";
        let missing = "[Desktop Entry]\nType=Application\nName=A\nExec=a\n";
        assert_eq!(parse_desktop_entry("a", with, false).unwrap().comment, "Does things");
        assert_eq!(parse_desktop_entry("a", empty, false).unwrap().comment, "");
        assert_eq!(parse_desktop_entry("a", missing, false).unwrap().comment, "");
    }

    /// A list of apps (named as given, which are also their ids) with usage applied
    fn list_with_usage(names: &[&str], usage: &AppUsage) -> AppList {
        let mut list = list_of(names.iter().map(|name| app_named(name, None)).collect());
        list.set_usage(usage);
        list
    }

    #[test]
    fn empty_query_lists_pinned_then_alphabetical_ignoring_launches() {
        let mut usage = AppUsage::new();
        usage.record_launch("Delta", 100);
        usage.record_launch("Delta", 100);
        usage.record_launch("Charlie", 100);
        usage.pin("Echo");
        usage.pin("Bravo"); // Pinned last, so it's first

        let mut list = list_with_usage(&["Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot"], &usage);
        assert_eq!(
            matches(&mut list, ""),
            ["Bravo", "Echo", "Alpha", "Charlie", "Delta", "Foxtrot"]
        );
    }

    #[test]
    fn without_usage_the_order_is_unchanged() {
        let mut list = list_of(vec![app_named("B", None), app_named("A", None)]);
        assert_eq!(matches(&mut list, ""), ["B", "A"]);
        assert_eq!(matches(&mut list, "a"), ["A"]);
    }

    #[test]
    fn usage_breaks_ties_between_equal_matches() {
        let mut usage = AppUsage::new();
        usage.record_launch("Firefox", 100);
        let mut list = list_with_usage(&["Files", "Firefox", "Fire Tool"], &usage);
        // All three start with "fi", and the more used one wins the tie
        assert_eq!(matches(&mut list, "fi"), ["Firefox", "Files", "Fire Tool"]);
    }

    #[test]
    fn launches_win_close_calls_but_not_better_match_types() {
        // "Alpha Term" matches at a word start (5), "Xterm" only contains it (10)
        let names = ["Alpha Term", "Xterm", "Terminal"];
        let mut list = list_with_usage(&names, &AppUsage::new());
        assert_eq!(matches(&mut list, "term"), ["Terminal", "Alpha Term", "Xterm"]);

        // 5 launches take 5 off Xterm's score, which ties the word-start match (and the launches win the tie)
        let mut usage = AppUsage::new();
        for _ in 0..5 {
            usage.record_launch("Xterm", 1000);
        }
        let mut list = list_with_usage(&names, &usage);
        assert_eq!(matches(&mut list, "term"), ["Terminal", "Xterm", "Alpha Term"]);

        // Heavy use reaches the cap (10), tying the prefix match, and wins that tie on launches
        for _ in 0..100 {
            usage.record_launch("Xterm", 1000);
        }
        let mut list = list_with_usage(&names, &usage);
        assert_eq!(matches(&mut list, "term"), ["Xterm", "Terminal", "Alpha Term"]);

        // A heavily used app that only matches by generic name still ranks after every name match
        let mut usage = AppUsage::new();
        for _ in 0..100 {
            usage.record_launch("Web", 1000);
        }
        let mut list = list_of(vec![app_named("Web", Some("Browser")), app_named("Browser Tool", None)]);
        list.set_usage(&usage);
        assert_eq!(matches(&mut list, "browser"), ["Browser Tool", "Web"]);
    }

    #[test]
    fn heavy_use_cannot_lift_a_scattered_fuzzy_match_over_a_prefix_match() {
        // "The Red Mango" only matches "term" as scattered letters (20 or more)
        let names = ["Terminal", "The Red Mango"];
        let mut usage = AppUsage::new();
        for _ in 0..100 {
            usage.record_launch("The Red Mango", 1000);
        }
        let mut list = list_with_usage(&names, &usage);
        assert_eq!(matches(&mut list, "term"), ["Terminal", "The Red Mango"]);
    }

    #[test]
    fn pins_do_not_affect_filtering() {
        let names = ["Alpha Term", "Xterm", "Terminal"];
        let mut usage = AppUsage::new();
        usage.pin("Xterm");
        usage.pin("Alpha Term");
        let mut list = list_with_usage(&names, &usage);
        assert_eq!(matches(&mut list, "term"), ["Terminal", "Alpha Term", "Xterm"]);
    }

    #[test]
    fn selection_details_come_from_the_columns() {
        let with = "[Desktop Entry]\nType=Application\nName=A\nExec=a --x %u\nComment=Does things\n";
        let list = list_of(vec![
            parse_desktop_entry("first", with, false).unwrap(),
            app_named("B", None),
        ]);
        let (row, details) = list.get_selection().unwrap();
        assert_eq!(row.display_name, "A");
        assert_eq!(
            (details.id, details.exec, details.comment),
            ("first", "a --x", "Does things")
        );
    }
}
