use std::time::Duration;

// Window setting
pub const DISPLAY_WIDTH: i32 = 680;
pub const NUM_ROWS: usize = 10;
pub const WINDOW_BG_COLOR_BGRA: [u8; 4] = [0x40, 0x40, 0x40, 0xFF];
pub const DEFAULT_REPEAT_DELAY: Duration = Duration::from_millis(400);
pub const DEFAULT_REPEAT_INTERVAL: Duration = Duration::from_millis(100);
pub const WINDOWED: bool = false;

// Cli args
pub const OPEN_AS_LAUNCHER_ARG: &str = "--launcher";
pub const OPEN_AS_CLIPBOARD_ARG: &str = "--clipboard";
pub const OPEN_AS_DAEMON_ARG: &str = "--daemon";

// Caching
pub const DIR_SAVE_NAME: &str = "loip_launcher"; // Folder naming for data saved by this launcher

// Font settings
pub const FONT_BYTES: &[u8] = include_bytes!("../../resources/SourceCodePro-Regular.ttf");
pub const INPUT_FONT_SIZE: f32 = 28.0;
pub const LIST_FONT_SIZE_REGULAR: f32 = 20.0;
pub const LIST_FONT_SIZE_SMALL: f32 = 14.0;
pub const FOOTER_FONT_SIZE: f32 = 12.0;

// Icon themeing
pub const ICON_SIZE: i32 = 32;
pub const ICON_TEXT_GAP: i32 = 12; // Space between the icon and the app name
pub const ICON_THEME: &str = "default";
pub const MODE_ICON_SIZE: i32 = 32; // Drawn size of the mode icon, centered in its (ICON_SIZE) slot
pub const MODE_ICON_GAP: i32 = 12; // Space between the mode icon and the input text

// Window border settings
pub const BORDER_FOCUS_WIDTH: u8 = 1;
pub const BORDER_BG_THICKNESS: u8 = 1;
pub const BORDER_BG_COLOR_BGRA: [u8; 4] = [0x00, 0x00, 0x00, 0xFF];
pub const BORDER_FG_FOCUSED_COLOR_BGRA: [u8; 4] = [0x63, 0xAA, 0xDF, 0xFF];
pub const BORDER_FG_UNFOCUSED_COLOR_BGRA: [u8; 4] = [0x80, 0x80, 0x80, 0xFF];

// Section dividers
pub const DIVIDER_HEIGHT: i32 = 2;
pub const DIVIDER_INSET_X: i32 = 0; // Stops the line short of the border on both sides
pub const DIVIDER_COLOR_BGRA: [u8; 4] = [0x00, 0x00, 0x00, 0xFF];

// Input query settings
pub const INPUT_PADDING_X: i32 = 20;
pub const INPUT_HEIGHT: i32 = 64;
pub const INPUT_BG_COLOR_BGRA: [u8; 4] = [0x40, 0x40, 0x40, 0xFF];
pub const DIM_TXT_COLOR_BGR: [u8; 3] = [0x99, 0x99, 0x99];
pub const CARET_COLOR_BGRA: [u8; 4] = [0xFF, 0xFF, 0xFF, 0xFF];

// Small tag drawn at the far right of the input box (e.g. 'off' when the clipboard daemon isn't running)
pub const INPUT_BADGE_HEIGHT: i32 = 22;
pub const INPUT_BADGE_PADDING_X: i32 = 8; // Space left and right of the badge's text, inside its box
pub const INPUT_BADGE_TXT_COLOR_BGR: [u8; 3] = [0xEE, 0xEE, 0xEE];
pub const INPUT_BADGE_OFF_BG_COLOR_BGRA: [u8; 4] = [0x4A, 0x2A, 0xA0, 0xFF];

// List area settings
pub const LIST_ROW_HEIGHT: i32 = 48;
pub const LIST_INSET_X: i32 = 8;
pub const LIST_INSET_Y: i32 = 8;
pub const LIST_ROW_PADDING_X: i32 = 12; // Space left and right of a row's icon and name
pub const LIST_SELECTED_BG_COLOR_BGRA: [u8; 4] = [0x50, 0x55, 0x60, 0xFF];
pub const LIST_DIVIDER_COLOR_BGRA: [u8; 4] = [0x5A, 0x5A, 0x5A, 0xFF];
pub const LIST_DIVIDER_THICKNESS: i32 = 1;
pub const LIST_DIVIDER_INSET_X: i32 = 10;

// Shared footer settings
pub const FOOTER_HEIGHT: i32 = 36;
pub const FOOTER_PADDING_X: i32 = 20; // Space left and right of the footer text
pub const FOOTER_BG_COLOR_BGRA: [u8; 4] = [0x37, 0x37, 0x37, 0xFF];
