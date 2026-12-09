// Settings
pub const TERMINAL_EXEC: Option<&str> = Some("footclient");
pub const MAX_COMMENT_CHARS: usize = 200; // Longer app comments are cut off when loaded

// Caching
pub const APP_CACHE_FILE_NAME: &str = "appsearch_cache";

// App usage tracking settings
pub const USAGE_FILTER_ENABLED: bool = true;
pub const USAGE_FILTER_FILE_NAME: &str = "appsearch_usage";
pub const USAGE_FILTER_HALVING_THRESHOLD: u32 = 100; // Usage counts are halved when their total goes above this

// Visuals
pub const INDICATE_APP_TYPES: bool = true;
pub const INDICATOR_SLOT_W: i32 = if INDICATE_APP_TYPES { 24 } else { 0 };
pub const PLACEHOLDER_TEXT: &str = "Applications";
pub const SHOW_DEFAULT_BADGE: bool = false;
pub const USE_FUZZY_ON_NON_NAMES: bool = false;
pub const SEARCH_FIELD_BADGE_BG_BGRA: [u8; 4] = [120, 90, 70, 255];
