use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;

use crate::imports;
use imports::xdg_pathing;

const FALLBACK_THEME: &str = "hicolor";
const EXTENSIONS: [&str; 2] = ["png", "svg"];

/// The parts of a theme's `index.theme` that we use.
struct ParsedTheme {
    inherits: Vec<String>,
    subdirs: Vec<(String, u16)>, // (subdirectory, nominal size)
}

struct ThemePathing {
    root_path: PathBuf,
    subdirs: Vec<(String, u16)>, // (subdirectory path, icon size)
}

/// Holds pre-sorted list of paths to check to find icons
/// Pathing is handled in order of preferred icon theming
pub struct IconThemeIndex {
    sorted_icon_folders: Vec<PathBuf>,
    theme_order: Vec<String>,
}

impl IconThemeIndex {
    /// Takes a name of a theme (not a path!) and target icon size,
    /// then reads all theme info from disk (including fallbacks)
    pub fn load_preferred_theme(preferred_theme_name: &str, target_size: u16) -> Self {
        // Get full root theme folder paths in sequence
        let (mut all_theme_pathing, theme_order) = get_theme_root_folders(preferred_theme_name);

        // Figure out how many icon folders we expect to have, to pre-allocate space
        let root_pixmap_paths = get_pixmap_folders();
        let mut num_icon_folders = root_pixmap_paths.len();
        for theme_pathing in &all_theme_pathing {
            num_icon_folders += theme_pathing.subdirs.len();
        }

        // For each theme, we generate the full list of (sized) icon folder paths, sorted by best size match
        // Looks like: [..., /usr/share/icons/hicolor/32x32/actions, ..., /usr/share/icons/hicolor/48x48/apps, etc.]
        const UNDERSIZE_PENALTY: u16 = 4;
        let mut sorted_icon_folders = Vec::with_capacity(num_icon_folders);
        for theme_pathing in &mut all_theme_pathing {
            // Sort icon-sized paths by match to target sizing
            theme_pathing.subdirs.sort_by_key(|(_, icon_size)| {
                let icon_size = *icon_size;
                let icon_size_mismatch = if icon_size >= target_size {
                    icon_size - target_size
                } else {
                    (target_size - icon_size) * UNDERSIZE_PENALTY
                };
                icon_size_mismatch
            });

            // Add full sized-icon folder path
            sorted_icon_folders.extend(
                theme_pathing
                    .subdirs
                    .iter()
                    .map(|(sub, _)| theme_pathing.root_path.join(sub)),
            );
        }

        // Add 'pixmaps' as last resort (usually just a single catch-all icon)
        sorted_icon_folders.extend(root_pixmap_paths);

        return Self {
            sorted_icon_folders: sorted_icon_folders,
            theme_order,
        };
    }

    /// Searches through (sorted) icon folders for the target icon
    pub fn get_icon_path(&self, icon_name: &str) -> Option<PathBuf> {
        let file_names = EXTENSIONS.map(|ext| format!("{icon_name}.{ext}"));
        let mut path = PathBuf::new();
        for folder in &self.sorted_icon_folders {
            for file_name in &file_names {
                path.clear();
                path.push(folder);
                path.push(file_name);
                if path.is_file() {
                    return Some(path);
                }
            }
        }
        None
    }

    pub fn debug_summary(&self) -> String {
        format!(
            "{} directories, themes:\n{}",
            self.sorted_icon_folders.len(),
            self.theme_order.join(" -> ")
        )
    }
}

fn get_theme_root_folders(preferred_theme_name: &str) -> (Vec<ThemePathing>, Vec<String>) {
    // Initialize outputs
    let mut all_theme_pathing = Vec::with_capacity(10);
    let mut theme_search_chain: Vec<String> = Vec::with_capacity(10);

    // Get all root theme folders & handle inherits chain, along with icon size subdirs info
    // -> Just getting top-most paths: [/path/to/<1st_theme>, /path/to/<2nd_theme>, ..., etc]
    let base_icon_folders = get_icon_base_folders();
    let mut need_to_handle_fallback = true;
    let mut next_themes = VecDeque::with_capacity(4);
    next_themes.push_back(preferred_theme_name.to_string());
    loop {
        let theme_name = match next_themes.pop_front() {
            Some(theme_name) if theme_name == FALLBACK_THEME => continue,
            Some(theme_name) => theme_name,
            None if need_to_handle_fallback => {
                need_to_handle_fallback = false;
                FALLBACK_THEME.to_string()
            }
            None => break,
        };

        // Skip repeated themes (can happen due to inherit property)
        if theme_search_chain.contains(&theme_name) {
            continue;
        }

        // Try to parse the index.theme file for each theme in inherit sequence, and store results
        for base_folder in &base_icon_folders {
            let root_theme_path = base_folder.join(&theme_name);
            let theme_file_path = root_theme_path.join("index.theme");
            let Ok(theme_info) = fs::read_to_string(theme_file_path) else {
                continue;
            };
            let parsed_theme = parse_index_theme(&theme_info);
            next_themes.extend(parsed_theme.inherits);
            if parsed_theme.subdirs.len() > 0 {
                all_theme_pathing.push(ThemePathing {
                    root_path: root_theme_path,
                    subdirs: parsed_theme.subdirs,
                });
            }
        }
        theme_search_chain.push(theme_name);
    }

    (all_theme_pathing, theme_search_chain)
}

/// Where icon themes live, highest priority first, roughly:
/// ~/.local/share/icons, ~/.icons, <flatpak paths>/icons, /usr/local/share/icons, /usr/share/icons
fn get_icon_base_folders() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    dirs.extend(xdg_pathing::data_home().map(|d| d.join("icons")));
    dirs.extend(xdg_pathing::home_dir().map(|h| h.join(".icons")));
    dirs.extend(xdg_pathing::data_dirs().into_iter().map(|d| d.join("icons")));
    dirs
}

/// Get 'pixmaps' folders, which are worst-case (system-wide) fallback
/// These are not tied to specific themes, so not included in 'base folders'
fn get_pixmap_folders() -> Vec<PathBuf> {
    xdg_pathing::data_dirs()
        .into_iter()
        .map(|d| d.join("pixmaps"))
        .collect()
}

/// Reads the `Inherits=` list from `[Icon Theme]`, and the nominal `Size` of every
/// other section (each of which describes one subdirectory). Sections for HiDPI
/// (`Scale` above 1) are skipped, since we only draw at scale 1.
fn parse_index_theme(contents: &str) -> ParsedTheme {
    fn finish_section(section: Option<(&str, Option<u16>, u16)>, subdirs: &mut Vec<(String, u16)>) {
        if let Some((name, Some(size), 1)) = section {
            subdirs.push((name.to_string(), size));
        }
    }

    let mut inherits = Vec::new();
    let mut subdirs = Vec::new();
    let mut in_header = false;
    let mut section: Option<(&str, Option<u16>, u16)> = None; // (name, size, scale)

    for line in contents.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            finish_section(section.take(), &mut subdirs);
            in_header = name == "Icon Theme";
            if !in_header {
                section = Some((name, None, 1));
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        if in_header {
            if key == "Inherits" {
                inherits = value
                    .split(',')
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(String::from)
                    .collect();
            }
        } else if let Some((_, size, scale)) = section.as_mut() {
            match key {
                "Size" => *size = value.parse().ok(),
                "Scale" => *scale = value.parse().unwrap_or(1),
                _ => {}
            }
        }
    }
    finish_section(section.take(), &mut subdirs);

    ParsedTheme { inherits, subdirs }
}

#[cfg(test)]
mod tests {
    use super::parse_index_theme;

    const INDEX_THEME: &str = "\
[Icon Theme]
Name=Test
Inherits=Adwaita, hicolor
Directories=16x16/apps,32x32/apps,32x32@2/apps

[16x16/apps]
Size=16
Type=Fixed

[32x32/apps]
Size=32
Type=Fixed

[32x32@2/apps]
Size=32
Scale=2
Type=Fixed

[nosize/apps]
Type=Fixed
";

    #[test]
    fn index_theme_gives_inherits_and_scale_one_sizes() {
        let parsed = parse_index_theme(INDEX_THEME);
        assert_eq!(parsed.inherits, ["Adwaita", "hicolor"]);
        assert_eq!(
            parsed.subdirs,
            [("16x16/apps".to_string(), 16), ("32x32/apps".to_string(), 32)]
        );
    }
}
