//! Debug settings

/// What the footer's diagnostic area shows
#[derive(PartialEq, Eq)]
pub enum FooterStat {
    Off,
    DrawTime,  // Time spent in `redraw()`
    FrameTime, // Time from the oldest pending input to the end of drawing
}
pub const FOOTER_STAT: FooterStat = FooterStat::DrawTime;
pub const PRINT_ROW_TIMES: bool = false;
pub const PRINT_REDRAW_FLAGS: bool = false;

pub const PRINT_LOAD_TIMES: bool = false;
pub const PRINT_GLYPH_CACHE_STATS: bool = false;
pub const PRINT_WAYLAND_MSGS: bool = false;
pub const PRINT_DAEMON_MSGS: bool = false;

pub const OPEN_CLIPBOARD_BY_DEFAULT: bool = false;
pub const ENABLE_ALWAYS_FULL_REDRAW: bool = false;

pub const EXIT_AFTER_FIRST_FRAME_COMMIT: bool = false;
pub const EXIT_AFTER_FIRST_FRAME_DISPLAYED: bool = false; // Includes compositor!

// Used to test rendering times
pub const HIDE_QUERY_AREA: bool = false;
pub const HIDE_APPNAMES: bool = false;
pub const HIDE_FOOTER: bool = false;
