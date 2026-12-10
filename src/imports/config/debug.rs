//! Debug settings

/// What the footer's diagnostic area shows
#[allow(unused)]
#[derive(PartialEq, Eq)]
pub enum FooterStat {
    Off,
    DebugUpdateTime,
    DebugRenderTime, // Only counting the time needed to draw the displayed image
    ItemCount,
}
pub const FOOTER_STAT: FooterStat = FooterStat::ItemCount;
pub const PRINT_ROW_TIMES: bool = false;
pub const PRINT_REDRAW_FLAGS: bool = false;
pub const PRINT_MOUSE_XY_EVENTS: bool = false;

pub const PRINT_LOAD_TIMES: bool = false;
pub const PRINT_QUERY_FILTER_TIMES: bool = false;
pub const PRINT_WAYLAND_MSGS: bool = false;
pub const PRINT_KEYMAP_WARNINGS: bool = false;
pub const PRINT_DAEMON_MSGS: bool = false;
pub const PRINT_CALC_PARSING: bool = false;

pub const OPEN_CLIPBOARD_BY_DEFAULT: bool = false;
pub const ENABLE_ALWAYS_FULL_REDRAW: bool = false;

pub const EXIT_AFTER_FIRST_FRAME_COMMIT: bool = false;
pub const EXIT_AFTER_FIRST_FRAME_DISPLAYED: bool = false; // Includes compositor!

// Used to test rendering times
pub const HIDE_QUERY_AREA: bool = false;
pub const HIDE_QUERY_CARET: bool = false;
pub const HIDE_APPNAMES: bool = false;
pub const HIDE_FOOTER: bool = false;
pub const SHOW_DRAWN_REGIONS: bool = false;
