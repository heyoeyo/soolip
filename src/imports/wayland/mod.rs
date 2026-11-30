/// Like `println!`, but only prints when the wayland debug flag is set. For progress messages only (not errors)
/// Note: Macros are only visible to code *after* their definition, so this must stay above the `mod` lines. That
/// also means submodules can use it without importing it
macro_rules! wayland_log {
    ($($arg:tt)*) => {
        if crate::imports::config::debug::PRINT_WAYLAND_MSGS {
            println!($($arg)*);
        }
    };
}

pub mod connection;
pub mod data_control;
pub mod events;
pub mod paste;
pub mod protocol;
pub mod window;
