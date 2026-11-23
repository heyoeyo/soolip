use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use crate::imports;
use imports::caching::appsearch_cache::{self, IconSlots};
use imports::config as conf;
use imports::list_selection::ListSelection;
use imports::string_column::StringColumn;
use imports::xdg_pathing as xdg;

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

/// The part of an application that drawing and filtering use. Only used while parsing and for the cache file:
/// `AppList` stores these fields as separate columns instead (see there).
#[derive(Debug, Clone, PartialEq)]
pub struct AppEntry {
    pub display_name: String, // Name that appears in menu
    pub name_lower: String,   // Lowercase copy of name, for filtering by keystroke
    pub generic_name_lower: String,
    pub runtime_type: AppRuntimeType,
}

/// What drawing needs for one app (borrowed from the `AppList` columns).
#[derive(Debug, Clone, Copy)]
pub struct AppRow<'a> {
    pub display_name: &'a str,
    pub runtime_type: AppRuntimeType,
}

/// The cold part of an application, read for one app at a time (launching, footer, debug info).
/// Only used while parsing and for the cache file: `AppList` stores these fields as separate columns instead.
#[derive(Debug, Clone, PartialEq)]
pub struct AppDetails {
    pub id: String,
    pub exec: String,
    pub comment: String,
}

/// What launching, the footer and debug info need for one app (borrowed from the `AppList` columns).
#[derive(Debug, Clone, Copy)]
pub struct AppDetailsBorrow<'a> {
    pub id: &'a str,
    pub exec: &'a str,
    pub comment: &'a str, // Empty if the app has none
}

/// Everything parsed from one `.desktop` file, before it's split into `AppEntry`
/// and `AppDetails`. Kept whole until after sorting so the two halves can't get out of step.
#[derive(Debug, PartialEq)]
pub struct ParsedEntry {
    pub entry: AppEntry,
    pub details: AppDetails,
    pub icon_name: Option<String>,
}

/// Directories that may contain `applications/*.desktop`, highest priority first
/// (user directory, then each entry of `$XDG_DATA_DIRS`).
fn application_dirs() -> Vec<PathBuf> {
    xdg::data_search_dirs("applications")
}

/// Finds the `.desktop` file that the entry `id` was loaded from. The loader keeps
/// the first file with a given name in priority order, so the first match here is it.
fn find_desktop_file(id: &str) -> Option<PathBuf> {
    let file_name = format!("{id}.desktop");
    application_dirs()
        .into_iter()
        .map(|dir| dir.join(&file_name))
        .find(|path| path.is_file())
}

/// Debugging aid: prints where the entry `id` came from and every plain key of
/// its `[Desktop Entry]` group, re-reading the file rather than storing the data.
/// Returns the file's path, if it was found.
pub fn print_desktop_entry_info(id: &str) -> Option<PathBuf> {
    let Some(path) = find_desktop_file(id) else {
        println!("Desktop file: not found for id '{id}'");
        return None;
    };
    println!("Desktop file: {}", path.display());
    let Ok(contents) = fs::read_to_string(&path) else {
        println!("  (couldn't read file)");
        return Some(path);
    };

    let mut in_main_group = false;
    for line in contents.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_main_group = line == "[Desktop Entry]";
            continue;
        }
        if !in_main_group {
            continue;
        }
        // Localized keys like `Name[de]` are skipped to keep the output short.
        if let Some((key, value)) = line.split_once('=')
            && !key.contains('[')
        {
            println!("  {} = {}", key.trim(), value.trim());
        }
    }
    Some(path)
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

    let app_data = AppEntry { display_name, name_lower, generic_name_lower, runtime_type };
    let app_details = AppDetails { id: id.to_string(), exec, comment };
    Some(ParsedEntry { entry: app_data, details: app_details, icon_name: icon_str })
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

    apps.sort_by(|a, b| a.entry.name_lower.cmp(&b.entry.name_lower));
    if conf::debug::PRINT_LOAD_TIMES {
        println!("Parsed app entries in {} us", t1.elapsed().as_micros());
    }
    apps
}

/// The most apps a list can hold, since `AppList` stores app indices as `u16`
const MAX_APPS: usize = u16::MAX as usize;

/// All installed apps plus the current view of them: which ones match the
/// query and in what order. The per-app columns (`display_names` through `comments`) are parallel
/// (index `i` is the same app in all of them), and `order` only ever holds valid indices into them,
/// because all of these fields are private and only changed through these methods.
///
/// Each path only reads the columns it needs: drawing uses `display_names` & `runtime_types`,
/// filtering uses `names_lower`, `generics_lower` & `runtime_types`, and launching uses `ids` & `execs`
/// (and the footer `comments`).
pub struct AppList {
    display_names: StringColumn,
    names_lower: StringColumn,
    generics_lower: StringColumn,
    runtime_types: Vec<AppRuntimeType>,
    ids: StringColumn,
    execs: StringColumn,
    comments: StringColumn,      // Empty for apps without a comment
    order: Vec<u16>,             // App indices matching the query, best match first
    selection: ListSelection,    // Rows are positions in `order` (not app indices)
    tier_scratch: [Vec<u16>; 4], // Reused by `order_by_query`: matches grouped by how well they match
    query_lower_scratch: String, // Reused by `order_by_query`: lowercase copy of the query
}

impl AppList {
    /// Scans the system for app entries; the initial order shows all of them.
    /// `has_terminal` says whether a terminal command is configured; without one, terminal apps are left out.
    /// Also returns the `Icon=` values (theme names or paths) of each app, in the same order as the list's
    /// entries (empty for no icon). The list itself doesn't keep them.
    ///
    /// The entries come from the saved app cache file when it's still up to date (which skips reading every
    /// `.desktop` file). Otherwise they're scanned for, and a new cache file is made for the next launch.
    /// The file also holds the apps' icons, so its icon slots are returned as well (None if there's no usable file).
    /// `icon_key` and `bytes_per_icon` describe the icons, as the file is only used if they match what it was made
    /// with.
    pub fn read_system_entries(
        has_terminal: bool,
        icon_key: &str,
        bytes_per_icon: usize,
    ) -> (Self, StringColumn, Option<IconSlots>) {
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
        let (parsed_entries, icon_slots) = match opened_cache {
            Some(opened) => {
                if conf::debug::PRINT_LOAD_TIMES {
                    println!(
                        "Loaded {} app entries from cache in {} us",
                        opened.entries.len(),
                        timer.elapsed().as_micros()
                    );
                }
                (opened.entries, Some(opened.icon_slots))
            }
            None => {
                let entries = load_from_app_directories(has_terminal, &app_dirs);
                let icon_slots = cache_path.as_deref().and_then(|path| {
                    appsearch_cache::create_app_cache(path, &cache_key, bytes_per_icon, &entries)
                        .map_err(|err| eprintln!("Failed to save the app cache: {err}"))
                        .ok()
                });
                (entries, icon_slots)
            }
        };
        let (list, icon_names) = Self::from_parsed(parsed_entries);
        (list, icon_names, icon_slots)
    }

    /// Splits the parsed apps into the parallel columns, keeping their order.
    /// The returned icon names follow that same order (empty for an app without an icon).
    /// Panics if there are more than `MAX_APPS` apps (indices are stored as `u16`).
    fn from_parsed(parsed: Vec<ParsedEntry>) -> (Self, StringColumn) {
        let num_apps = parsed.len();
        assert!(num_apps <= MAX_APPS, "too many apps: {num_apps} (max {MAX_APPS})");

        // Total text size of each column, so each one is allocated exactly once
        let (mut display_bytes, mut name_bytes, mut generic_bytes) = (0, 0, 0);
        let (mut id_bytes, mut exec_bytes, mut comment_bytes) = (0, 0, 0);
        let mut icon_bytes = 0;
        for p in &parsed {
            display_bytes += p.entry.display_name.len();
            name_bytes += p.entry.name_lower.len();
            generic_bytes += p.entry.generic_name_lower.len();
            id_bytes += p.details.id.len();
            exec_bytes += p.details.exec.len();
            comment_bytes += p.details.comment.len();
            icon_bytes += p.icon_name.as_deref().map_or(0, str::len);
        }

        let mut display_names = StringColumn::with_capacity(num_apps, display_bytes);
        let mut names_lower = StringColumn::with_capacity(num_apps, name_bytes);
        let mut generics_lower = StringColumn::with_capacity(num_apps, generic_bytes);
        let mut runtime_types = Vec::with_capacity(num_apps);
        let mut ids = StringColumn::with_capacity(num_apps, id_bytes);
        let mut execs = StringColumn::with_capacity(num_apps, exec_bytes);
        let mut comments = StringColumn::with_capacity(num_apps, comment_bytes);
        let mut icon_names = StringColumn::with_capacity(num_apps, icon_bytes);
        for p in parsed {
            display_names.push(&p.entry.display_name);
            names_lower.push(&p.entry.name_lower);
            generics_lower.push(&p.entry.generic_name_lower);
            runtime_types.push(p.entry.runtime_type);
            ids.push(&p.details.id);
            execs.push(&p.details.exec);
            comments.push(&p.details.comment);
            // Note: A missing icon is stored as empty text (the parser never keeps an empty `Icon=` value)
            icon_names.push(p.icon_name.as_deref().unwrap_or(""));
        }
        let mut list = Self {
            display_names,
            names_lower,
            generics_lower,
            runtime_types,
            ids,
            execs,
            comments,
            order: Vec::with_capacity(num_apps),
            selection: ListSelection::new(),
            tier_scratch: Default::default(),
            query_lower_scratch: String::with_capacity(32),
        };
        list.order_by_query("");
        (list, icon_names)
    }

    /// Number of ordered entries after filtering by query
    pub fn get_num_queried(&self) -> usize {
        return self.order.len();
    }

    /// Recomputes which apps match `query` (case-insensitive substring) and
    /// their order, best first: names starting with the query come before names
    /// that merely contain it, which come before apps matched only by their generic
    /// name, which come before apps matched only by the start of their runtime type
    /// keyword (e.g. "flatpak"). Each group keeps the apps' own order, so an alphabetical
    /// app list gives alphabetical results. An empty query matches all.
    ///
    /// Each app is checked once and put in the best group it qualifies for. `order`, the
    /// group buffers and the lowercase query are cleared first but keep their capacity, so this rarely reallocates.
    /// The selection and scroll go back to the top match, since the old row may
    /// now hold a different app or not exist.
    pub fn order_by_query(&mut self, query: &str) {
        // Lowercase into the reused buffer
        // Note: lowercasing per char skips `str::to_lowercase`'s word-final sigma rule (Σ -> ς), a negligible
        // difference
        self.query_lower_scratch.clear();
        self.query_lower_scratch
            .extend(query.chars().flat_map(char::to_lowercase));
        let query = self.query_lower_scratch.as_str();

        self.order.clear();
        self.selection.select_first();

        // Empty query: everything matches, in the apps' own order
        if query.is_empty() {
            // Note: the count is at most MAX_APPS (checked in `from_parsed`), so this always fits
            self.order.extend(0..self.names_lower.get_len() as u16);
            return;
        }

        // Sort each app into its best group, in a single scan
        for group in &mut self.tier_scratch {
            group.clear();
        }
        for i in 0..self.names_lower.get_len() {
            let name_lower = self.names_lower.get(i);
            let tier = if name_lower.starts_with(query) {
                0
            } else if name_lower.contains(query) {
                1
            } else if self.generics_lower.get(i).contains(query) {
                2
            } else if self.runtime_types[i]
                .get_search_keyword()
                .is_some_and(|keyword| keyword.starts_with(query))
            {
                3
            } else {
                continue;
            };
            self.tier_scratch[tier].push(i as u16);
        }

        // Best group first
        for group in &self.tier_scratch {
            self.order.extend_from_slice(group);
        }
    }

    /// The app at `app_idx`, as needed for drawing
    fn get_row(&self, app_idx: usize) -> AppRow<'_> {
        AppRow {
            display_name: self.display_names.get(app_idx),
            runtime_type: self.runtime_types[app_idx],
        }
    }

    /// The app at `app_idx`, as needed for launching and the footer
    fn get_details(&self, app_idx: usize) -> AppDetailsBorrow<'_> {
        AppDetailsBorrow {
            id: self.ids.get(app_idx),
            exec: self.execs.get(app_idx),
            comment: self.comments.get(app_idx),
        }
    }

    /// The currently highlighted app (its index, then its drawing and launching data), or `None` when
    /// nothing matches the query. The index identifies the app in other per-app data, like icons.
    pub fn get_selection(&self) -> Option<(usize, AppRow<'_>, AppDetailsBorrow<'_>)> {
        let row_idx = self.selection.get_selected()?;
        self.order.get(row_idx).map(|&i| {
            let app_idx = i as usize;
            (app_idx, self.get_row(app_idx), self.get_details(app_idx))
        })
    }

    /// A copy of the current selection & scroll state
    pub fn get_list_selection(&self) -> ListSelection {
        self.selection
    }

    /// Moves the selection by `delta` rows (negative is up).
    /// Allows wrap-around on single row deltas, otherwise clamps to edges.
    /// Returns true if the selection actually changed.
    pub fn move_selection(&mut self, delta: isize, visible_rows: usize) -> bool {
        self.selection.move_by(delta, self.order.len(), visible_rows)
    }

    pub fn move_selection_to_start(&mut self, visible_rows: usize) -> bool {
        self.selection.move_to_start(self.order.len(), visible_rows)
    }

    pub fn move_selection_to_end(&mut self, visible_rows: usize) -> bool {
        self.selection.move_to_end(self.order.len(), visible_rows)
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
        Some((app_idx, self.get_row(app_idx), self.selection.is_selected(row_idx)))
    }
}

#[cfg(test)]
mod tests {

    use super::{AppList, AppRuntimeType, ParsedEntry, parse_desktop_entry};

    fn app_with_icon(name: &str, icon: Option<&str>) -> ParsedEntry {
        let icon_line = icon.map(|i| format!("Icon={i}\n")).unwrap_or_default();
        let contents = format!("[Desktop Entry]\nType=Application\nName={name}\nExec=app\n{icon_line}");
        parse_desktop_entry(name, &contents, false).unwrap()
    }

    #[test]
    fn icon_names_follow_the_entry_order() {
        let (list, names) = AppList::from_parsed(vec![
            app_with_icon("A", Some("a")),
            app_with_icon("B", None),
            app_with_icon("C", Some("a")),
        ]);
        let names_vec: Vec<&str> = (0..names.get_len()).map(|i| names.get(i)).collect();
        assert_eq!(names_vec, ["a", "", "a"]);
        assert_eq!(list.display_names.get_len(), names.get_len());
    }

    const TERMINAL_APP: &str = "[Desktop Entry]\nType=Application\nName=Htop\nExec=htop -d 5\nTerminal=true\n";

    #[test]
    fn terminal_apps_are_flagged_without_changing_the_searchable_name() {
        let app = parse_desktop_entry("htop", TERMINAL_APP, true).unwrap();
        assert_eq!(app.details.exec, "htop -d 5");
        assert_eq!(app.entry.runtime_type, AppRuntimeType::Terminal);
        assert_eq!(app.entry.display_name, "Htop");
        assert_eq!(app.entry.name_lower, "htop");
    }

    #[test]
    fn terminal_apps_are_hidden_without_a_terminal() {
        assert!(parse_desktop_entry("htop", TERMINAL_APP, false).is_none());
    }

    #[test]
    fn terminal_key_before_exec_still_works() {
        let contents = "[Desktop Entry]\nType=Application\nTerminal=true\nName=Htop\nExec=htop\n";
        let app = parse_desktop_entry("htop", contents, true).unwrap();
        assert_eq!(app.details.exec, "htop");
        assert_eq!(app.entry.runtime_type, AppRuntimeType::Terminal);
    }

    #[test]
    fn normal_apps_are_unchanged() {
        let contents = "[Desktop Entry]\nType=Application\nName=Firefox\nExec=firefox %u\n";
        for has_terminal in [true, false] {
            let app = parse_desktop_entry("firefox", contents, has_terminal).unwrap();
            assert_eq!(app.details.exec, "firefox");
            assert_eq!(app.entry.runtime_type, AppRuntimeType::Normal);
            assert_eq!(app.entry.display_name, "Firefox");
        }
    }

    fn app_named(name: &str, generic: Option<&str>) -> ParsedEntry {
        let generic_line = generic.map(|g| format!("GenericName={g}\n")).unwrap_or_default();
        let contents = format!("[Desktop Entry]\nType=Application\nName={name}\nExec=app\n{generic_line}");
        parse_desktop_entry(name, &contents, false).unwrap()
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
        let (mut list, _) = AppList::from_parsed(vec![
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
        let (mut list, _) = AppList::from_parsed(vec![
            parse_desktop_entry("zed", flatpak, false).unwrap(),
            parse_desktop_entry("tool", appimage, false).unwrap(),
            app_named("Flatbed", None),
            app_named("Plain", Some("flat thing")),
        ]);
        assert_eq!(list.runtime_types[1], AppRuntimeType::AppImage);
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
        assert_eq!(
            parse_desktop_entry("a", with, false).unwrap().details.comment,
            "Does things"
        );
        assert_eq!(parse_desktop_entry("a", empty, false).unwrap().details.comment, "");
        assert_eq!(parse_desktop_entry("a", missing, false).unwrap().details.comment, "");
    }

    #[test]
    fn selection_details_come_from_the_columns() {
        let with = "[Desktop Entry]\nType=Application\nName=A\nExec=a --x %u\nComment=Does things\n";
        let (list, _) = AppList::from_parsed(vec![
            parse_desktop_entry("first", with, false).unwrap(),
            app_named("B", None),
        ]);
        let (app_idx, row, details) = list.get_selection().unwrap();
        assert_eq!((app_idx, row.display_name), (0, "A"));
        assert_eq!(
            (details.id, details.exec, details.comment),
            ("first", "a --x", "Does things")
        );
    }
}
