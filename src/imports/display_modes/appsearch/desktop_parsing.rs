use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use super::app_data_types::{AppRuntimeType, ParsedEntry};

use crate::imports;
use imports::config::{appsearch as appconf, debug as dbgconf};
use imports::xdg_pathing as xdg;

/// Directories that may contain `applications/*.desktop`, highest priority first
/// (user directory, then each entry of `$XDG_DATA_DIRS`).
pub fn get_application_dirs() -> Vec<PathBuf> {
    xdg::data_search_dirs("applications")
}

/// Finds the `.desktop` file that the entry `id` was loaded from. The loader keeps
/// the first file with a given name in priority order, so the first match here is it.
pub fn find_desktop_file(id: &str) -> Option<PathBuf> {
    let file_name = format!("{id}.desktop");
    get_application_dirs()
        .into_iter()
        .map(|dir| dir.join(&file_name))
        .find(|path| path.is_file())
}

/// Parses the `[Desktop Entry]` group of a `.desktop` file. Returns `None` for
/// entries that shouldn't be shown (not an application, hidden, missing
/// `Name`/`Exec`, or needing a terminal when `has_terminal` is false). Apps that
/// need a terminal get the `Terminal` runtime type (the terminal command itself is
/// added at launch time).
pub(super) fn parse_desktop_entry(id: &str, contents: &str, has_terminal: bool) -> Option<ParsedEntry> {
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
    let mut comment = String::with_capacity(value.len().min(appconf::MAX_COMMENT_CHARS));
    comment.extend(value.chars().take(appconf::MAX_COMMENT_CHARS));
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
pub fn load_from_app_directories(has_terminal: bool, app_dirs: &[PathBuf]) -> Vec<ParsedEntry> {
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
    if dbgconf::PRINT_LOAD_TIMES {
        println!("Parsed app entries in {} us", t1.elapsed().as_micros());
    }
    apps
}

#[cfg(test)]
mod tests {
    use super::{AppRuntimeType, parse_desktop_entry};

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
    fn comment_is_kept_and_missing_or_empty_comment_is_blank() {
        let with = "[Desktop Entry]\nType=Application\nName=A\nExec=a\nComment=Does things.\n";
        let empty = "[Desktop Entry]\nType=Application\nName=A\nExec=a\nComment=\n";
        let missing = "[Desktop Entry]\nType=Application\nName=A\nExec=a\n";
        assert_eq!(parse_desktop_entry("a", with, false).unwrap().comment, "Does things");
        assert_eq!(parse_desktop_entry("a", empty, false).unwrap().comment, "");
        assert_eq!(parse_desktop_entry("a", missing, false).unwrap().comment, "");
    }
}
