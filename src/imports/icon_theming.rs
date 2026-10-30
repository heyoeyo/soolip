use std::collections::VecDeque;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::imports;
use imports::xdg_pathing;

const FALLBACK_THEME: &str = "hicolor";
const EXTENSIONS: [&str; 2] = ["png", "svg"];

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
        let (all_theme_folders, theme_order) = get_theme_icon_folders(preferred_theme_name);

        // Figure out how many icon folders we expect to have, to pre-allocate space
        let root_pixmap_paths = get_pixmap_folders();
        let num_icon_folders = root_pixmap_paths.len() + all_theme_folders.iter().map(Vec::len).sum::<usize>();

        // For each theme, we generate the full list of (sized) icon folder paths, sorted by best size match
        // Looks like: [..., /usr/share/icons/hicolor/32x32/apps, ..., /usr/share/icons/hicolor/96x96/apps, etc.]
        const UNDERSIZE_PENALTY: u16 = 4;
        let mut all_icon_folders: Vec<IconFolder> = Vec::with_capacity(num_icon_folders);
        for mut theme_folders in all_theme_folders {
            theme_folders.sort_by_key(|folder| {
                let icon_size = folder.size;
                let icon_size_mismatch = if icon_size >= target_size {
                    icon_size - target_size
                } else {
                    (target_size - icon_size) * UNDERSIZE_PENALTY
                };
                (!folder.is_applications, icon_size_mismatch)
            });
            all_icon_folders.extend(theme_folders);
        }

        // Store sorted paths and add 'pixmaps' as a last resort
        let mut sorted_icon_folders = Vec::with_capacity(num_icon_folders);
        sorted_icon_folders.extend(all_icon_folders.into_iter().map(|folder| folder.path));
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

/// Reads `index.theme` files, re-using a single text buffer for every file
struct IndexThemeParser {
    file_buf: String,
}

impl IndexThemeParser {
    fn new() -> Self {
        Self {
            file_buf: String::with_capacity(128 * 1024),
        }
    }

    /// Reads `<theme_root_path>/index.theme` into the buffer and parses it.
    /// Returns None if the file can't be read.
    fn load_and_parse(&mut self, theme_root_path: &Path) -> Option<ParsedTheme> {
        self.file_buf.clear();
        File::open(theme_root_path.join("index.theme"))
            .ok()?
            .read_to_string(&mut self.file_buf)
            .ok()?;
        Some(self.parse(theme_root_path))
    }

    /// Reads the `Inherits=` list from `[Icon Theme]`, and the nominal `Size` of every
    /// other section (each of which describes one subdirectory of the theme).
    fn parse(&self, theme_root_path: &Path) -> ParsedTheme {
        let mut parsed = ParsedTheme {
            inherits: Vec::new(),
            icon_folders: Vec::new(),
        };
        let mut in_header = false;
        let mut section: Option<SectionState> = None;

        for line in self.file_buf.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                parsed.add_section(section.take(), theme_root_path);
                in_header = name == "Icon Theme";
                if !in_header {
                    section = Some(SectionState::new(name));
                }
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let (key, value) = (key.trim(), value.trim());
            if in_header {
                if key == "Inherits" {
                    parsed.inherits = value
                        .split(',')
                        .map(str::trim)
                        .filter(|t| !t.is_empty())
                        .map(String::from)
                        .collect();
                }
            } else if let Some(section) = section.as_mut() {
                section.set_key(key, value);
            }
        }
        parsed.add_section(section.take(), theme_root_path);

        parsed
    }
}

/// One icon subdirectory of a theme
struct IconFolder {
    path: PathBuf,
    size: u16,
    is_applications: bool,
}

/// The parts of a theme's `index.theme` that we use.
struct ParsedTheme {
    inherits: Vec<String>,
    icon_folders: Vec<IconFolder>,
}

impl ParsedTheme {
    /// Stores the finished section as an icon folder, if it is usable.
    /// Sections for HiDPI (`Scale` above 1) are skipped, since we only draw at scale 1.
    fn add_section(&mut self, section: Option<SectionState>, theme_root_path: &Path) {
        if let Some(SectionState {
            name,
            size: Some(size),
            scale: 1,
            is_applications,
        }) = section
        {
            self.icon_folders.push(IconFolder {
                path: theme_root_path.join(name),
                size,
                is_applications,
            });
        }
    }
}

/// Values collected so far for the `[section]` (one icon subdirectory) being parsed
#[derive(Debug)]
struct SectionState<'a> {
    name: &'a str,
    size: Option<u16>,
    scale: u16,
    is_applications: bool,
}

impl<'a> SectionState<'a> {
    fn new(name: &'a str) -> Self {
        Self {
            name,
            size: None,
            scale: 1,
            is_applications: false,
        }
    }

    fn set_key(&mut self, key: &str, value: &str) {
        match key {
            "Size" => self.size = value.parse().ok(),
            "Scale" => self.scale = value.parse().unwrap_or(1),
            "Context" => self.is_applications = value == "Applications",
            _ => {}
        }
    }
}

/// Walks the theme inherits chain, returning the (unsorted) sized icon folders of each theme
/// found on disk, along with the theme names in search order
fn get_theme_icon_folders(preferred_theme_name: &str) -> (Vec<Vec<IconFolder>>, Vec<String>) {
    // Initialize outputs
    let mut all_theme_folders = Vec::with_capacity(10);
    let mut theme_search_chain: Vec<String> = Vec::with_capacity(10);

    // Handle inherits chain, parsing each theme's index.theme (re-using one text buffer)
    let mut parser = IndexThemeParser::new();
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
            let Some(parsed_theme) = parser.load_and_parse(&root_theme_path) else {
                continue;
            };
            next_themes.extend(parsed_theme.inherits);
            if !parsed_theme.icon_folders.is_empty() {
                all_theme_folders.push(parsed_theme.icon_folders);
            }
        }
        theme_search_chain.push(theme_name);
    }

    (all_theme_folders, theme_search_chain)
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

#[cfg(test)]
mod tests {
    use super::IndexThemeParser;
    use std::path::{Path, PathBuf};

    const INDEX_THEME: &str = "\
[Icon Theme]
Name=Test
Inherits=Adwaita, hicolor
Directories=16x16/apps,32x32/apps,32x32@2/apps

[16x16/apps]
Size=16
Context=Applications
Type=Fixed

[32x32/status]
Size=32
Context=Status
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
        let mut parser = IndexThemeParser::new();
        parser.file_buf.push_str(INDEX_THEME);
        let parsed = parser.parse(Path::new("/icons/Test"));
        assert_eq!(parsed.inherits, ["Adwaita", "hicolor"]);
        let folders: Vec<_> = parsed
            .icon_folders
            .into_iter()
            .map(|f| (f.path, f.size, f.is_applications))
            .collect();
        assert_eq!(
            folders,
            [
                (PathBuf::from("/icons/Test/16x16/apps"), 16, true),
                (PathBuf::from("/icons/Test/32x32/status"), 32, false)
            ]
        );
    }
}
