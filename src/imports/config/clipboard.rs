use super::shared;

// Mode settings
pub const HISTORY_FILE_NAME: &str = "cb_history"; // Written by the daemon, read by the clipboard UI
pub const FAVORITES_FILE_NAME: &str = "cb_favorites"; // Written by the clipboard UI (Ctrl+S)
pub const MAX_ENTRIES: usize = 50; // Oldest clipboard history entries are dropped past this
pub const MAX_FAVORITES: usize = 500; // Oldest favorites are dropped past this
pub const LARGE_TEXT_THRESHOLD: usize = 500;
pub const PREVIEW_MAX_CHARS: usize = 100; // Row previews are parsed/cleaned up to this length

// Icon theme settings
pub const MODE_ICON_NAME: &str = "edit-copy";
pub const KIND_ICON_SMALL_TEXT_NAME: &str = "format-text-plaintext-symbolic";
pub const KIND_ICON_LARGE_TEXT_NAME: &str = "format-justify-left-symbolic";
pub const KIND_ICON_URL_NAME: &str = "link-symbolic";
pub const KIND_ICON_PATH_NAME: &str = "folder-documents-symbolic";
pub const KIND_ICON_MULTI_PATH_NAME: &str = "view-list-ordered-symbolic";
pub const KIND_ICON_SIZE: i32 = 24;
pub const FAVORITE_ICON_SIZE: i32 = 20;

// Visuals
pub const PLACEHOLDER_TEXT: &str = "Clipboard";

// Tab bar settings
pub const HEADER_HEIGHT_NROWS: i32 = 1;
pub const TAB_INSET_X: i32 = shared::LIST_INSET_X;
pub const TAB_INSET_Y: i32 = shared::LIST_INSET_Y / 2;
pub const TAB_BAR_BG_BGRA: [u8; 4] = [55, 55, 55, 255];
pub const TAB_FOCUSED_BG_BGRA: [u8; 4] = shared::LIST_SELECTED_BG_BGRA;
pub const TAB_FOCUSED_OUTLINE_THICKNESS: i32 = 1;
pub const TAB_FOCUSED_OUTLINE_BGRA: [u8; 4] = [0, 0, 0, 255];
pub const TAB_ARROW_ICON_SIZE: i32 = 16;
pub const TAB_ARROW_INSET_X: i32 = 2;

// Baked-in icon paths
pub const FAVICON_BYTES: &[u8] = include_bytes!("../../resources/cb_favorites_icon.svg");
pub const TAB_L_ARROW_ICON_BYTES: &[u8] = include_bytes!("../../resources/cb_tab_l_arrow_icon.svg");
pub const TAB_R_ARROW_ICON_BYTES: &[u8] = include_bytes!("../../resources/cb_tab_r_arrow_icon.svg");
