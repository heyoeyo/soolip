//! Headless background process that listens for clipboard changes (no window, renderer or keyboard).
//! Started with `--clipboard-daemon`. Needs the compositor to support ext-data-control, otherwise it exits.

pub mod ipc;
mod listener;
mod run;
mod state;
mod wl_dispatch;

pub use run::run_clipboard_daemon;
