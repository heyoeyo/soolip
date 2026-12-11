use std::time::Duration;

// Window setting
pub const DISPLAY_WIDTH: i32 = 768;
pub const NUM_ROWS: usize = 8;
pub const WINDOW_BG_BGRA: [u8; 4] = [65, 65, 65, 255];

// Input settings
pub const DEFAULT_REPEAT_DELAY: Duration = Duration::from_millis(400);
pub const DEFAULT_REPEAT_INTERVAL: Duration = Duration::from_millis(100);
pub const SCROLLWHEEL_SPEED_FACTOR: f32 = 1.0;

// Search settings
pub const FUZZY_MATCHING: bool = true;

// Shared text colors
pub const ACCENT_BGR: [u8; 3] = [100, 170, 225];
pub const DIM_TXT_BGR: [u8; 3] = [150, 150, 150];
pub const QUERY_TXT_BGR: [u8; 3] = [255, 255, 255];
pub const SELECTED_TXT_BGR: [u8; 3] = ACCENT_BGR;
pub const UNSELECTED_TXT_BGR: [u8; 3] = QUERY_TXT_BGR;
pub const PLACEHOLDER_TXT_BGR: [u8; 3] = DIM_TXT_BGR;
pub const MODE_INDICATOR_BGR: [u8; 3] = DIM_TXT_BGR;
pub const CARET_BGRA: [u8; 4] = [QUERY_TXT_BGR[0], QUERY_TXT_BGR[1], QUERY_TXT_BGR[2], 255];
pub const CARET_WIDTH: i32 = 1;
pub const CARET_HEIGHT: i32 = 32; // Centered vertically in the input band

// Cli args
pub const OPEN_AS_APPSEARCH_ARG: &str = "--appsearch";
pub const OPEN_AS_SPELLCHECK_ARG: &str = "--spellcheck";
pub const OPEN_AS_CALCULATOR_ARG: &str = "--calculator";
pub const OPEN_AS_CLIPBOARD_ARG: &str = "--clipboard";
pub const OPEN_AS_DAEMON_ARG: &str = "--daemon";
pub const CLEAR_CACHE_ARG: &str = "--clear-cache";

// Caching
pub const DIR_SAVE_NAME: &str = "loip_launcher"; // Folder naming for data saved by this launcher

// Font settings
pub const FONT_BYTES: &[u8] = include_bytes!("../../resources/SourceCodePro-Regular.ttf");
pub const LARGE_FONT_SIZE: f32 = 28.0;
pub const MEDIUM_FONT_SIZE: f32 = 20.0;
pub const SMALL_FONT_SIZE: f32 = 14.0;
pub const EXTRA_SMALL_FONT_SIZE: f32 = 12.0;

// Icon themeing
pub const ICON_THEME_CACHE_FILE_NAME: &str = "icon_theme_cache";
pub const CB_ICON_CACHE_FILE_NAME: &str = "cb_icon_cache";
pub const GLYPH_CACHE_FILE_NAME: &str = "font_glyph_cache";
pub const KEYMAP_CACHE_FILE_NAME: &str = "keymap_cache";
pub const ICON_THEME_CACHE_MAX_AGE_SECS: u64 = 24 * 60 * 60;
pub const ICON_SIZE: i32 = 32;
pub const ICON_TEXT_GAP: i32 = 12; // Space between the icon and the app name
pub const ICON_THEME: &str = "default";
pub const MODE_ICON_SIZE: i32 = 32; // Drawn size of the mode icon, centered in its (ICON_SIZE) slot
pub const MODE_ICON_GAP: i32 = 12; // Space between the mode icon and the input text
pub const DRAW_ICONS: bool = true;

// Window border settings
pub const BORDER_FOCUS_WIDTH: u8 = 2;
pub const BORDER_BG_THICKNESS: u8 = 2;
pub const BORDER_BG_BGRA: [u8; 4] = [0, 0, 0, 255];
pub const BORDER_FG_FOCUSED_BGRA: [u8; 4] = [ACCENT_BGR[0], ACCENT_BGR[1], ACCENT_BGR[2], 255];
pub const BORDER_FG_UNFOCUSED_BGRA: [u8; 4] = [125, 125, 125, 255];
pub const WINDOW_CORNER_RADIUS: i32 = 18; // 0 to disable
pub const WINDOW_CORNER_AA: bool = true;
pub const WINDOW_CORNER_EXPONENT: f32 = 3.0;

// Section dividers
pub const DIVIDER_HEIGHT: i32 = 1;
pub const DIVIDER_INSET_X: i32 = 0; // Stops the line short of the border on both sides
pub const DIVIDER_BGRA: [u8; 4] = [0, 0, 0, 255];

// Input query settings
pub const INPUT_PADDING_X: i32 = 20;
pub const INPUT_HEIGHT: i32 = 64;
pub const INPUT_RCLICK_ZONE_PERCENT: i32 = 25; // A right click this far in from the query area's right edge closes
pub const INPUT_BG_BGRA: [u8; 4] = WINDOW_BG_BGRA;

// Small tag drawn at the far right of the input box (e.g. 'off' when the clipboard daemon isn't running)
pub const INPUT_BADGE_HEIGHT: i32 = 22;
pub const INPUT_BADGE_SLOT_W: i32 = 56;
pub const INPUT_BADGE_PAD_X: i32 = 6;
pub const INPUT_BADGE_TXT_BGR: [u8; 3] = [240, 240, 240];
pub const INPUT_BADGE_OFF_BG_BGRA: [u8; 4] = [75, 40, 160, 255];

// List area settings
pub const LIST_ROW_HEIGHT: i32 = 48;
pub const LIST_INSET_X: i32 = 8;
pub const LIST_INSET_Y: i32 = 8;
pub const LIST_ROW_PADDING_X: i32 = 12; // Space left and right of a row's icon and name
pub const LIST_SELECTED_BG_BGRA: [u8; 4] = [80, 85, 95, 255];
pub const LIST_DIVIDER_BGRA: [u8; 4] = [90, 90, 90, 255];
pub const LIST_DIVIDER_THICKNESS: i32 = 1;
pub const LIST_DIVIDER_INSET_X: i32 = 10;
pub const DRAW_SELECTION_HIGHLIGHT: bool = true;

// Shared footer settings
pub const FOOTER_HEIGHT: i32 = 32;
pub const FOOTER_PADDING_X: i32 = LIST_INSET_X + LIST_ROW_PADDING_X;
pub const FOOTER_STATS_WIDTH: i32 = 6 * EXTRA_SMALL_FONT_SIZE as i32;
pub const FOOTER_BG_BGRA: [u8; 4] = [55, 55, 55, 255];

// Launching
pub const LAUNCHER_NAME: &str = "launcher";
pub const USE_SYSTEMD: bool = true;

// Copy notifications
pub const COPY_NOTIFICATION_TIMEOUT_MS: u32 = 3000;
pub const ENABLE_COPY_NOTIFICATIONS: bool = true;
