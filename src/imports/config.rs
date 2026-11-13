use std::time::Duration;

// The window's height isn't set here: it follows from the rows below (see `Layout`).
pub const DISPLAY_WIDTH: i32 = 680;
pub const NUM_ROWS: usize = 10;
pub const CALC_NUM_HISTORY: usize = 20;
pub const CLIPBOARD_LARGE_TEXT_THRESHOLD: usize = 500;
pub const SEARCH_WINDOW_BG_COLOR_BGRA: [u8; 4] = [0x40, 0x40, 0x40, 0xFF];

// Show a regular (xdg_shell) window instead of a wlr-layer-shell overlay.
// Needed on compositors without layer-shell support, such as GNOME.
pub const WINDOWED: bool = false;

// Debug: draw each frame's render time in the bottom-right corner and print per-icon load times.
pub const SHOW_RENDER_TIME: bool = true;
pub const SHOW_LOAD_TIME: bool = true;

// Terminal used to run `Terminal=true` apps. `None` hides those apps instead.
pub const TERMINAL_EXEC: Option<&str> = Some("footclient");
pub const INDICATE_APP_TYPES: bool = true;

// Dictionary hunspell uses when the query starts or ends with '?' (see `/usr/share/hunspell`).
pub const SPELLCHECK_LOCALE: &str = "en_US";

pub const FONT_BYTES: &[u8] = include_bytes!("../resources/SourceCodePro-Regular.ttf");
pub const FAVICON_BYTES: &[u8] = include_bytes!("../resources/favorites_icon.svg");

// Icon theme names of the icons used by the clipboard UI. (The launcher modes show their trigger glyph instead.)
pub const MODE_ICON_CLIPBOARD_NAME: &str = "edit-copy"; // Shown next to the input
pub const MODE_ICON_SIZE: i32 = 32; // Drawn size of the mode icon, centered in its (ICON_SIZE) slot
pub const KIND_ICON_SIZE: i32 = 24; // Drawn size of the kind icons, centered in their (ICON_SIZE) slots
pub const FAVORITE_ICON_SIZE: i32 = 20; // Drawn size of the (bundled) favorites tab icon, centered in its slot
pub const KIND_ICON_SMALL_TEXT_NAME: &str = "format-text-plaintext-symbolic";
pub const KIND_ICON_LARGE_TEXT_NAME: &str = "format-justify-left-symbolic";
pub const KIND_ICON_URL_NAME: &str = "link-symbolic";
pub const KIND_ICON_PATH_NAME: &str = "folder-documents-symbolic";
pub const KIND_ICON_MULTI_PATH_NAME: &str = "view-list-ordered-symbolic";

// Each section (input, list, footer) has its own text drawer, so its own font size.
pub const INPUT_FONT_SIZE: f32 = 28.0;
pub const LIST_FONT_SIZE: f32 = 20.0;
pub const CLIPBOARD_LIST_FONT_SIZE: f32 = 14.0;
pub const FOOTER_FONT_SIZE: f32 = 12.0;

// Thin border around the whole window, inside the window's width.
pub const BORDER_WIDTH: i32 = 2;
pub const BORDER_FOCUSED_COLOR_BGRA: [u8; 4] = [0x63, 0xAA, 0xDF, 0xFF];
pub const BORDER_UNFOCUSED_COLOR_BGRA: [u8; 4] = [0x00, 0x00, 0x00, 0xFF];

// Divider line between the text box and the list. Any space around it comes from the
// neighbouring sections (the input's height and the list's padding).
pub const DIVIDER_HEIGHT: i32 = 2;
pub const DIVIDER_INSET_X: i32 = 0; // Stops the line short of the border on both sides
pub const DIVIDER_COLOR_BGRA: [u8; 4] = [0x00, 0x00, 0x00, 0xFF];

// Text box geometry and colors (BGRA / BGR byte order to match Argb8888).
pub const INPUT_PADDING_X: i32 = 20;
pub const INPUT_HEIGHT: i32 = 64;
pub const INPUT_BG_COLOR_BGRA: [u8; 4] = [0x40, 0x40, 0x40, 0xFF];
pub const DIM_TXT_COLOR_BGR: [u8; 3] = [0x99, 0x99, 0x99];
pub const PLACEHOLDER_APPS_TEXT: &str = "Search apps";
pub const PLACEHOLDER_SPELL_TEXT: &str = "Spellcheck";
pub const PLACEHOLDER_CALC_TEXT: &str = "Calculator";
pub const PLACEHOLDER_CLIP_TEXT: &str = "Clipboard";
pub const CLIPBOARD_MAX_ENTRIES: usize = 50; // Oldest clipboard history entries are dropped past this
pub const CLIPBOARD_UI_ARG: &str = "--clipboard"; // Command line argument that starts the clipboard UI
pub const DIR_SAVE_NAME: &str = "loip_launcher"; // Folder naming for data saved by this launcher
pub const CLIPBOARD_HISTORY_FILE_NAME: &str = "cb_history"; // Written by the daemon, read by the clipboard UI
pub const CLIPBOARD_FAVORITES_FILE_NAME: &str = "cb_favorites"; // Written by the clipboard UI (Ctrl+S)
pub const CLIPBOARD_MAX_FAVORITES: usize = 500; // Oldest favorites are dropped past this
pub const CLIPBOARD_PREVIEW_MAX_CHARS: usize = 100; // CBoard row previews are parsed/cleaned up to this length
pub const MODE_ICON_GAP: i32 = 12; // Space between the mode icon and the input text
pub const CARET_COLOR_BGRA: [u8; 4] = [0xFF, 0xFF, 0xFF, 0xFF];

// Small tag drawn at the far right of the input box (e.g. 'off' when the clipboard daemon isn't running)
pub const INPUT_BADGE_HEIGHT: i32 = 22;
pub const INPUT_BADGE_PADDING_X: i32 = 8; // Space left and right of the badge's text, inside its box
pub const INPUT_BADGE_TXT_COLOR_BGR: [u8; 3] = [0xEE, 0xEE, 0xEE];
pub const INPUT_BADGE_OFF_BG_COLOR_BGRA: [u8; 4] = [0x4A, 0x2A, 0xA0, 0xFF];

// Result list drawn below the text box. All rows sit inside the list's padding,
// and each row's highlight and content are inset further, as set below.
pub const LIST_ROW_HEIGHT: i32 = 48;
pub const LIST_INSET_X: i32 = 8;
pub const LIST_INSET_Y: i32 = 8;
pub const LIST_HIGHLIGHT_INSET_X: i32 = 0;
pub const LIST_HIGHLIGHT_INSET_Y: i32 = 0;
pub const LIST_ROW_PADDING_X: i32 = 12; // Space left and right of a row's icon and name
pub const LIST_SELECTED_BG_COLOR_BGRA: [u8; 4] = [0x50, 0x55, 0x60, 0xFF];
pub const CALC_PREVIEW_BG_COLOR_BGRA: [u8; 4] = [0x50, 0x50, 0x50, 0xFF]; // Pinned calculator row; never highlighted as selected
pub const CALC_PREVIEW_ROWS: usize = 2; // How many list rows tall the preview's slot is
pub const CALC_PREVIEW_GAP_Y: i32 = 8; // Gap trimmed off the slot's bottom, between the preview band and the history
pub const CALC_HISTORY_ROWS: usize = NUM_ROWS - CALC_PREVIEW_ROWS; // Rows left for history below it
pub const CALC_EQUALS_X_NORM: f32 = 3.0 / 5.0; // Where a history row's '=' is centered
pub const CALC_EQUALS_W: i32 = 24; // Width reserved around the '=' (also the gap kept after a long expression)
pub const CALC_ROW_LINE_COLOR_BGRA: [u8; 4] = [0x58, 0x58, 0x58, 0xFF]; // Line along the top of each history row
pub const CALC_ROW_LINE_HEIGHT: i32 = 1;
pub const CALC_ROW_LINE_INSET_X: i32 = 12; // Stops the line short of the row's edges on both sides

// Clipboard mode's category tabs, drawn in the top row(s) of the list area (like the calculator's preview)
pub const CLIPBOARD_TAB_ROWS: usize = 1;
pub const CLIPBOARD_TAB_GAP_Y: i32 = 8; // Gap trimmed off the slot's bottom, between the tabs and the entries
pub const CLIPBOARD_TAB_INSET_X: i32 = 2; // Trimmed off each side of a tab's box, so neighbours don't touch
pub const CLIPBOARD_LIST_ROWS: usize = NUM_ROWS - CLIPBOARD_TAB_ROWS;
pub const CLIPBOARD_TAB_BAR_BG_COLOR_BGRA: [u8; 4] = [0x37, 0x37, 0x37, 0xFF];
pub const CLIPBOARD_TAB_FOCUSED_BG_COLOR_BGRA: [u8; 4] = LIST_SELECTED_BG_COLOR_BGRA;
pub const CLIPBOARD_TAB_FOCUSED_OUTLINE_THICKNESS: i32 = 1;
pub const CLIPBOARD_TAB_FOCUSED_OUTLINE_BGRA: [u8; 4] = [0x00, 0x00, 0x00, 0xFF];
pub const CLIPBOARD_TAB_HATCH_SPACING: i32 = 16;
pub const CLIPBOARD_TAB_HATCH_THICKNESS: i32 = 10;
pub const CLIPBOARD_TAB_HATCH_COLOR_BGRA: [u8; 4] = LIST_SELECTED_BG_COLOR_BGRA;
pub const CLIPBOARD_ROW_LINE_COLOR_BGRA: [u8; 4] = [0x58, 0x58, 0x58, 0xFF];
pub const CLIPBOARD_ROW_LINE_HEIGHT: i32 = 1;
pub const CLIPBOARD_ROW_LINE_INSET_X: i32 = 12; // Stops the line short of the row's edges on both sides

// Footer below the list, reserved for diagnostics text.
pub const FOOTER_HEIGHT: i32 = 36;
pub const FOOTER_PADDING_X: i32 = 20; // Space left and right of the footer text
pub const FOOTER_BG_COLOR_BGRA: [u8; 4] = [0x37, 0x37, 0x37, 0xFF];

// Icon settings. Every icon (apps, mode icons) lives in one atlas, so they all share this size
pub const ICON_SIZE: i32 = 32;
pub const ICON_TEXT_GAP: i32 = 12; // Space between the icon and the app name
pub const ICON_THEME: &str = "default";

// Used until the compositor tells us the user's real settings via `RepeatInfo`.
pub const DEFAULT_REPEAT_DELAY: Duration = Duration::from_millis(400);
pub const DEFAULT_REPEAT_INTERVAL: Duration = Duration::from_millis(100);
