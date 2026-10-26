use std::time::Duration;

pub const DISPLAY_WH: (i32, i32) = (760, 480);

// Debug: draw each frame's render time in the bottom-right corner and print per-icon load times.
pub const SHOW_RENDER_TIME: bool = true;

// Terminal used to run `Terminal=true` apps. `None` hides those apps instead.
pub const TERMINAL: Option<&str> = Some("footclient");

pub const FONT_BYTES: &[u8] = include_bytes!("../resources/SourceCodePro-Regular.ttf");
pub const FONT_SIZE: f32 = 24.0;

// Text box geometry and colors (BGRA / BGR byte order to match Argb8888).
pub const BOX_MARGIN_XY: (i32, i32) = (20, 0);
pub const BOX_HEIGHT: i32 = 44;
pub const BOX_COLOR_BGRA: [u8; 4] = [0x22, 0x22, 0x22, 0xFF];
pub const PLACEHOLDER_COLOR_BGR: [u8; 3] = [0x99, 0x99, 0x99];
pub const PLACEHOLDER_TEXT: &str = "Search...";
pub const CARET_COLOR_BGRA: [u8; 4] = [0xFF, 0xFF, 0xFF, 0xFF];

// Result list drawn below the text box. Rows share the box height so the
// drawer's baseline (computed for BOX_HEIGHT) lines up in every row.
pub const LIST_ROW_HEIGHT: i32 = BOX_HEIGHT;
pub const LIST_MAX_ROWS: usize = 8;
pub const LIST_SELECTED_COLOR_BGRA: [u8; 4] = [0x55, 0x55, 0x55, 0xFF];

// App icons settings
pub const ICON_SIZE: i32 = 32;
pub const ICON_TEXT_GAP: i32 = 12; // Space between the icon and the app name
pub const ICON_THEME: &str = "default";

// Used until the compositor tells us the user's real settings via `RepeatInfo`.
pub const DEFAULT_REPEAT_DELAY: Duration = Duration::from_millis(400);
pub const DEFAULT_REPEAT_INTERVAL: Duration = Duration::from_millis(100);
