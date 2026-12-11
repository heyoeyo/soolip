use crate::imports;
use imports::packed_string::PackedString;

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

/// The rarely searched text of every app (see `SearchField`). It's kept apart from the main columns because it's
/// stored in its own section of the app cache file, which is only read when the user first searches by one of these.
/// Both columns are lowercase, with their `;` separated values turned into spaces (empty for apps without any).
pub struct AppExtras {
    pub keywords_lower: PackedString,
    pub categories_lower: PackedString,
}

pub const NUM_EXTRAS_COLUMNS: usize = 2;
impl AppExtras {
    /// Extras for `num_apps` apps that have no keywords or categories at all
    pub fn empty(num_apps: usize) -> Self {
        let make_empty_column = || {
            let mut column = PackedString::with_capacity(num_apps, 0);
            for _ in 0..num_apps {
                column.push("");
            }
            column
        };
        Self {
            keywords_lower: make_empty_column(),
            categories_lower: make_empty_column(),
        }
    }

    /// The columns in a fixed order (the order the cache file stores them in)
    pub fn get_columns(&self) -> [&PackedString; NUM_EXTRAS_COLUMNS] {
        [&self.keywords_lower, &self.categories_lower]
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
