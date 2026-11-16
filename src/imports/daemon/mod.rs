//! Headless background process that listens for clipboard changes (no window, renderer or keyboard).
//! Started with `--clipboard-daemon`. Needs the compositor to support ext-data-control, otherwise it exits.

/// Like `println!`, but only prints when the daemon debug flag is set. For progress messages only (not errors)
/// Note: Macros are only visible to code *after* their definition, so this must stay above the `mod` lines. That
/// also means submodules can use it without importing it
macro_rules! daemon_log {
    ($($arg:tt)*) => {
        if crate::imports::config::debug::PRINT_DAEMON_MSGS {
            println!($($arg)*);
        }
    };
}

pub mod ipc;
mod listener;
mod run;
mod state;
mod wl_dispatch;

pub use run::run_clipboard_daemon;
