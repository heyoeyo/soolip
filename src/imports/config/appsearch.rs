// Settings
pub const TERMINAL_EXEC: Option<&str> = Some("footclient");
pub const MAX_COMMENT_CHARS: usize = 200; // Longer app comments are cut off when loaded

// Caching
pub const APP_CACHE_FILE_NAME: &str = "appsearch_cache";

// Visuals
pub const DRAW_ICONS: bool = true;
pub const INDICATE_APP_TYPES: bool = true;
pub const INDICATOR_SLOT_W: i32 = if INDICATE_APP_TYPES { 24 } else { 0 };
pub const PLACEHOLDER_TEXT: &str = "Applications";
