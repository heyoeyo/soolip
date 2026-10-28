use std::cmp::Reverse;
use std::collections::VecDeque;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// Every theme ends up inheriting from this one (per the icon theme spec).
const FALLBACK_THEME: &str = "hicolor";

/// File types we can draw, in order of preference when a directory has both.
const EXTENSIONS: [&str; 2] = ["png", "svg"];

/// One directory that may hold icon files, e.g. `/usr/share/icons/Adwaita/32x32/apps`.
struct ThemeDir {
    path: PathBuf,
    size: u16,   // Nominal icon size of everything in the directory; 0 if unknown (pixmaps)
    rank: usize, // Position of the owning theme in the inheritance chain (0 = requested theme)
}

/// The parts of a theme's `index.theme` that we use.
struct ParsedTheme {
    inherits: Vec<String>,
    subdirs: Vec<(String, u16)>, // (subdirectory, nominal size)
}

/// The icon directories of a theme (and the themes it inherits from), ordered from
/// best to worst for one icon size. Nothing is scanned: loading only reads the
/// `index.theme` files, and `find` probes for the one file it wants, directory by
/// directory in that order, stopping at the first hit. A good theme usually has the
/// icon within the first few directories, so a lookup costs a handful of `stat`s.
pub struct IconThemes {
    dirs: Vec<ThemeDir>,
    theme_chain: Vec<String>,
}

impl IconThemes {
    /// Reads `theme`, the themes it inherits from, `hicolor` and the pixmaps directories,
    /// ordering their directories for icons of `size` pixels.
    pub fn load(theme: &str, size: u16) -> Self {
        let base_dirs = icon_base_dirs();
        let mut dirs = Vec::new();
        let mut theme_chain: Vec<String> = Vec::new();

        // Walk the inheritance chain breadth-first. Earlier themes win over later ones.
        // `hicolor` is skipped wherever it's listed and searched last instead, as the spec requires.
        let mut queue = VecDeque::from([theme.to_string()]);
        loop {
            let name = match queue.pop_front() {
                Some(name) if name == FALLBACK_THEME => continue,
                Some(name) => name,
                None if !theme_chain.iter().any(|t| t == FALLBACK_THEME) => FALLBACK_THEME.to_string(),
                None => break,
            };
            if theme_chain.contains(&name) {
                continue;
            }

            let rank = theme_chain.len();
            for base in &base_dirs {
                let theme_path = base.join(&name);
                let Ok(contents) = fs::read_to_string(theme_path.join("index.theme")) else {
                    continue;
                };
                let parsed = parse_index_theme(&contents);
                queue.extend(parsed.inherits);
                dirs.extend(parsed.subdirs.into_iter().map(|(sub, size)| ThemeDir {
                    path: theme_path.join(sub),
                    size,
                    rank,
                }));
            }
            theme_chain.push(name);
        }

        // Pixmaps are a flat last resort, with no size information.
        let rank = theme_chain.len();
        dirs.extend(pixmap_dirs().into_iter().map(|path| ThemeDir { path, size: 0, rank }));

        Self::from_dirs(dirs, theme_chain, size)
    }

    fn from_dirs(mut dirs: Vec<ThemeDir>, theme_chain: Vec<String>, size: u16) -> Self {
        // From the earliest theme in the chain, then the nominal size closest to `size`
        // (preferring bigger over smaller, since shrinking looks better than enlarging).
        // The sort is stable, so equally good directories stay in `index.theme` order.
        dirs.sort_by_key(|dir| {
            let distance = if dir.size == 0 { u16::MAX } else { dir.size.abs_diff(size) };
            (dir.rank, distance, Reverse(dir.size))
        });
        Self { dirs, theme_chain }
    }

    /// The best file for the icon `name`, or `None` if no theme has it. Directories are
    /// tried best first, PNG before SVG within each.
    pub fn find(&self, name: &str) -> Option<PathBuf> {
        let file_names = EXTENSIONS.map(|ext| format!("{name}.{ext}"));
        let mut path = PathBuf::new();
        for dir in &self.dirs {
            for file_name in &file_names {
                path.clear();
                path.push(&dir.path);
                path.push(file_name);
                if path.is_file() {
                    return Some(path);
                }
            }
        }
        None
    }

    /// Debugging aid: the themes searched, in priority order, and how many directories they hold.
    pub fn summary(&self) -> String {
        format!(
            "{} directories, themes: {}",
            self.dirs.len(),
            self.theme_chain.join(" -> ")
        )
    }
}

/// Where icon themes live, highest priority first (the icon theme spec's search
/// path: the user's data dir, `~/.icons`, then each `$XDG_DATA_DIRS` entry).
fn icon_base_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(data_home) = data_home() {
        dirs.push(data_home.join("icons"));
    }
    if let Ok(home) = env::var("HOME") {
        dirs.push(Path::new(&home).join(".icons"));
    }
    dirs.extend(data_dirs().into_iter().map(|d| d.join("icons")));
    dirs
}

fn pixmap_dirs() -> Vec<PathBuf> {
    data_dirs().into_iter().map(|d| d.join("pixmaps")).collect()
}

fn data_home() -> Option<PathBuf> {
    env::var("XDG_DATA_HOME")
        .ok()
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var("HOME").ok().map(|h| PathBuf::from(h).join(".local/share")))
}

fn data_dirs() -> Vec<PathBuf> {
    env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_string())
        .split(':')
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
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
    use super::{IconThemes, ThemeDir, parse_index_theme};
    use std::fs;
    use std::path::PathBuf;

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

    /// The directories' (rank, size) after ordering them for `target` pixels.
    fn ordered(dirs: &[(usize, u16)], target: u16) -> Vec<(usize, u16)> {
        let dirs = dirs
            .iter()
            .map(|&(rank, size)| ThemeDir {
                path: PathBuf::new(),
                size,
                rank,
            })
            .collect();
        let themes = IconThemes::from_dirs(dirs, Vec::new(), target);
        themes.dirs.iter().map(|d| (d.rank, d.size)).collect()
    }

    #[test]
    fn earlier_theme_beats_a_closer_size() {
        assert_eq!(ordered(&[(1, 32), (0, 16)], 32), [(0, 16), (1, 32)]);
    }

    #[test]
    fn closest_size_first_and_bigger_beats_smaller_on_ties() {
        assert_eq!(ordered(&[(0, 16), (0, 48), (0, 24)], 30), [(0, 24), (0, 16), (0, 48)]);
        assert_eq!(ordered(&[(0, 24), (0, 40)], 32), [(0, 40), (0, 24)]);
    }

    #[test]
    fn unknown_size_comes_last_within_its_theme() {
        assert_eq!(ordered(&[(0, 0), (0, 128), (1, 32)], 32), [(0, 128), (0, 0), (1, 32)]);
    }

    #[test]
    fn find_probes_directories_in_order_and_prefers_png() {
        let root = std::env::temp_dir().join(format!("icon_theming_test_{}", std::process::id()));
        let (small, big) = (root.join("small"), root.join("big"));
        fs::create_dir_all(&small).unwrap();
        fs::create_dir_all(&big).unwrap();
        // Both directories are 16 away from 32, so the bigger one is tried first.
        fs::write(big.join("both.svg"), "").unwrap();
        fs::write(big.join("both.png"), "").unwrap();
        fs::write(small.join("both.png"), "").unwrap();
        fs::write(small.join("only_small.png"), "").unwrap();

        let dirs = vec![
            ThemeDir { path: small.clone(), size: 16, rank: 0 },
            ThemeDir { path: big.clone(), size: 48, rank: 0 },
        ];
        let themes = IconThemes::from_dirs(dirs, Vec::new(), 32);
        assert_eq!(themes.find("both"), Some(big.join("both.png")));
        assert_eq!(themes.find("only_small"), Some(small.join("only_small.png")));
        assert_eq!(themes.find("missing"), None);

        fs::remove_dir_all(&root).unwrap();
    }
}
