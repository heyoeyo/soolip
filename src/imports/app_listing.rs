use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use crate::imports::icons::{IconId, MISSING_ICON};

/// One launchable application, as described by a `.desktop` file.
#[derive(Debug, Clone)]
pub struct AppEntry {
    pub id: String,
    pub name: String,       // Name that appears in menu
    pub name_lower: String, // Lowercase copy of name, for filtering by keystroke
    pub exec: String,       // Execution command
    pub icon_id: IconId,    // Which icon to draw; `MISSING_ICON` if there's no `Icon=` entry
    icon_str: Option<String>,
}

/// Directories that may contain `applications/*.desktop`, highest priority first
/// (user directory, then each entry of `$XDG_DATA_DIRS`).
fn application_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();

    let data_home = env::var("XDG_DATA_HOME")
        .ok()
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var("HOME").ok().map(|h| PathBuf::from(h).join(".local/share")));
    if let Some(dir) = data_home {
        dirs.push(dir.join("applications"));
    }

    let data_dirs = env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_string());
    for dir in data_dirs.split(':').filter(|d| !d.is_empty()) {
        dirs.push(Path::new(dir).join("applications"));
    }

    dirs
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
/// `Name`/`Exec`, or needing a terminal when `terminal` is `None`). Apps that
/// need a terminal get `terminal` prepended to their `exec` and "(terminal)"
/// appended to their name, so nothing after loading has to treat them specially.
fn parse_desktop_entry(id: &str, contents: &str, terminal: Option<&str>) -> Option<AppEntry> {
    let mut in_main_group = false;
    let mut name = None;
    let mut exec = None;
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
            "Icon" => icon_str = Some(value.trim().to_string()).filter(|v| !v.is_empty()),
            "NoDisplay" | "Hidden" if value.trim() == "true" => return None,
            "Terminal" => needs_terminal = value.trim() == "true",
            _ => {}
        }
    }

    if !is_application {
        return None;
    }
    let mut name = name?;
    let mut exec = exec?;
    // Done after the loop because `Terminal=` may come before or after `Exec=`.
    if needs_terminal {
        exec = format!("{} {exec}", terminal?);
        name.push_str(" (terminal)");
    }

    Some(AppEntry {
        id: id.to_string(),
        name_lower: name.to_lowercase(),
        name,
        exec,
        icon_str,
        icon_id: MISSING_ICON,
    })
}

/// Gives each distinct `Icon=` value an `IconId` and stores it in the entries
/// that use it, so apps sharing an icon share an id. Ids count up in the order
/// icons are first seen. Returns the names indexed by id; index 0 is the
/// missing-icon placeholder and has no name (empty string).
fn assign_icon_ids(entries: &mut [AppEntry]) -> Vec<String> {
    let mut names = vec![String::new()];
    let mut ids: HashMap<String, IconId> = HashMap::new();
    for app in entries {
        let Some(name) = app.icon_str.take() else {
            continue;
        };
        let next_id = names.len() as IconId;
        app.icon_id = *ids.entry(name.clone()).or_insert_with(|| {
            names.push(name);
            next_id
        });
    }
    names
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
/// earliest (highest-priority) one wins. `terminal` is passed on to the parser.
fn load_from_app_directories(terminal: Option<&str>) -> Vec<AppEntry> {
    let mut seen_ids = HashSet::new();
    let mut apps = Vec::new();

    for dir in application_dirs() {
        let Ok(read_dir) = fs::read_dir(&dir) else {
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
            if let Some(app) = parse_desktop_entry(id, &contents, terminal) {
                apps.push(app);
            }
        }
    }

    apps.sort_by(|a, b| a.name_lower.cmp(&b.name_lower));
    apps
}

/// All installed apps plus the current view of them: which ones match the
/// query and in what order. `order` only ever holds valid indices into `entries`
/// because both fields are private and only changed through these methods.
pub struct AppList {
    entries: Vec<AppEntry>,
    order: Vec<usize>, // Indices into `entries` matching the query, best match first
    selected: usize,   // Row in `order` (not an index into `entries`)
    scroll: usize,     // First visible row in `order`
}

impl AppList {
    /// Scans the system for app entries; the initial order shows all of them.
    /// `terminal` is the command that runs terminal apps; without one they are left out.
    /// Also returns the `Icon=` values (theme names or paths) indexed by `IconId`,
    /// where index 0 is the placeholder. The list itself doesn't keep them.
    pub fn read_system_entries(terminal: Option<&str>) -> (Self, Vec<String>) {
        let mut entries = load_from_app_directories(terminal);
        let icon_names = assign_icon_ids(&mut entries);
        // Capacity for every app, the most a filter can ever return, so it never regrows.
        let order = Vec::with_capacity(entries.len());
        let mut list = Self {
            entries,
            order,
            selected: 0,
            scroll: 0,
        };
        list.order_by_query("");
        (list, icon_names)
    }

    /// Recomputes which apps match `query` (case-insensitive substring) and
    /// their order, best first: names starting with the query come before names
    /// that merely contain it. Each group keeps the order of `entries`, so an
    /// alphabetical `entries` gives alphabetical results. An empty query matches all.
    ///
    /// `order` is cleared first but keeps its capacity, so this never reallocates.
    /// The selection and scroll go back to the top match, since the old row may
    /// now hold a different app or not exist.
    pub fn order_by_query(&mut self, query: &str) {
        let query = query.to_lowercase();
        self.order.clear();
        self.selected = 0;
        self.scroll = 0;

        // Pass 1: prefix matches.
        self.order.extend(
            self.entries
                .iter()
                .enumerate()
                .filter(|(_, app)| app.name_lower.starts_with(&query))
                .map(|(i, _)| i),
        );
        // Pass 2: matches that contain the query but don't start with it.
        self.order.extend(
            self.entries
                .iter()
                .enumerate()
                .filter(|(_, app)| !app.name_lower.starts_with(&query) && app.name_lower.contains(&query))
                .map(|(i, _)| i),
        );
    }

    /// The currently highlighted app, or `None` when nothing matches the query.
    pub fn selected_entry(&self) -> Option<&AppEntry> {
        self.order.get(self.selected).map(|&i| &self.entries[i])
    }

    /// Moves the selection by `delta` rows (negative is up).
    /// Allows wrap-around on single row deltas, otherwise clamps to edges.
    /// Returns true if the selection actually changed.
    pub fn move_selection(&mut self, delta: isize, visible_rows: usize) -> bool {
        // Bail if we can't move the selection
        let num_entries = self.order.len();
        if num_entries < 2 {
            return false;
        }
        let num_entries = num_entries as isize;

        // Handle selection update with proper edge handling
        let allow_wrap_around = delta.abs() == 1;
        let new_selected_unbounded = self.selected as isize + delta;
        let new_selected = if allow_wrap_around {
            ((new_selected_unbounded + num_entries) % num_entries) as usize
        } else {
            new_selected_unbounded.clamp(0, num_entries - 1) as usize
        };

        // Bail if no change occurs
        if new_selected == self.selected {
            return false;
        }
        self.selected = new_selected;

        // Update scroll position if new entry wouldn't be visible
        if new_selected < self.scroll {
            self.scroll = new_selected;
        } else if new_selected >= self.scroll + visible_rows {
            self.scroll = new_selected + 1 - visible_rows;
        }
        true
    }

    pub fn move_selection_to_start(&mut self, visible_rows: usize) -> bool {
        let delta: isize = 0 - (self.selected as isize);
        if delta == 0 {
            return false;
        }
        self.move_selection(delta, visible_rows)
    }

    pub fn move_selection_to_end(&mut self, visible_rows: usize) -> bool {
        let last_idx = self.order.len().saturating_sub(1);
        let delta = last_idx.saturating_sub(self.selected);
        if delta == 0 {
            return false;
        }
        self.move_selection(delta as isize, visible_rows)
    }

    /// Up to `visible_rows` matching entries starting at the scroll position,
    /// best match first, each paired with whether it is the selected one.
    pub fn get_visible_entries(&self, visible_rows: usize) -> impl Iterator<Item = (&AppEntry, bool)> {
        self.order
            .iter()
            .enumerate()
            .skip(self.scroll)
            .take(visible_rows)
            .map(|(row, &i)| (&self.entries[i], row == self.selected))
    }
}

#[cfg(test)]
mod tests {
    use super::{assign_icon_ids, parse_desktop_entry};
    use crate::imports::icons::MISSING_ICON;

    fn app_with_icon(icon: Option<&str>) -> super::AppEntry {
        let icon_line = icon.map(|i| format!("Icon={i}\n")).unwrap_or_default();
        let contents = format!("[Desktop Entry]\nType=Application\nName=App\nExec=app\n{icon_line}");
        parse_desktop_entry("app", &contents, None).unwrap()
    }

    #[test]
    fn apps_sharing_an_icon_share_an_id() {
        let mut apps = [
            app_with_icon(Some("a")),
            app_with_icon(None),
            app_with_icon(Some("b")),
            app_with_icon(Some("a")),
        ];
        let names = assign_icon_ids(&mut apps);
        assert_eq!(names, ["", "a", "b"]);
        let ids: Vec<_> = apps.iter().map(|a| a.icon_id).collect();
        assert_eq!(ids, [1, MISSING_ICON, 2, 1]);
    }

    const TERMINAL_APP: &str = "[Desktop Entry]\nType=Application\nName=Htop\nExec=htop -d 5\nTerminal=true\n";

    #[test]
    fn terminal_apps_get_the_terminal_and_a_label() {
        let app = parse_desktop_entry("htop", TERMINAL_APP, Some("footclient")).unwrap();
        assert_eq!(app.exec, "footclient htop -d 5");
        assert_eq!(app.name, "Htop (terminal)");
        assert_eq!(app.name_lower, "htop (terminal)");
    }

    #[test]
    fn terminal_apps_are_hidden_without_a_terminal() {
        assert!(parse_desktop_entry("htop", TERMINAL_APP, None).is_none());
    }

    #[test]
    fn terminal_key_before_exec_still_works() {
        let contents = "[Desktop Entry]\nType=Application\nTerminal=true\nName=Htop\nExec=htop\n";
        let app = parse_desktop_entry("htop", contents, Some("footclient")).unwrap();
        assert_eq!(app.exec, "footclient htop");
    }

    #[test]
    fn normal_apps_are_unchanged() {
        let contents = "[Desktop Entry]\nType=Application\nName=Firefox\nExec=firefox %u\n";
        for terminal in [Some("footclient"), None] {
            let app = parse_desktop_entry("firefox", contents, terminal).unwrap();
            assert_eq!(app.exec, "firefox");
            assert_eq!(app.name, "Firefox");
        }
    }
}
