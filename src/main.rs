use std::os::unix::net::UnixListener;
use std::time::Instant;

use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;

// Custom library imports
mod imports;
use imports::caching::appsearch_cache::clear_app_cache_file;
use imports::caching::binary_io::get_cache_folder_path;
use imports::caching::cb_icon_cache::clear_cb_icon_cache_file;
use imports::caching::glyph_cache::clear_glyph_cache_file;
use imports::caching::icon_theme_cache::clear_icon_theme_cache_file;
use imports::caching::keymap_cache::clear_keymap_cache_file;
use imports::config as conf;
use imports::daemon::run_clipboard_daemon;
use imports::display_modes::{ActiveMode, UiKind};
use imports::instance_lock::{acquire_daemon_lock, acquire_window_lock, is_quit_requested};
use imports::keyboard::KeyData;
use imports::launcher_state::LauncherState;
use imports::layout::Layout;
use imports::wayland::connection::get_timespec_until;
use imports::wayland::window::WaylandWindow;

/// Which part of the program this process runs, chosen by the command line argument
#[derive(Clone, Copy, PartialEq)]
enum RunMode {
    // Pops up the window: the launcher (default) starting in the given mode, or the clipboard history (which has
    // no switchable modes, so the mode is ignored)
    Window(UiKind, ActiveMode),
    ClipboardDaemon, // Headless, records clipboard history in the background
    ClearCache,      // Deletes the saved caches and exits
}

impl RunMode {
    fn from_args() -> Result<Self, String> {
        let mut arg_iter = std::env::args().skip(1);
        let run_mode = match arg_iter.next().as_deref() {
            None => {
                if conf::debug::OPEN_CLIPBOARD_BY_DEFAULT {
                    RunMode::Window(UiKind::Clipboard, ActiveMode::AppSearch)
                } else {
                    RunMode::Window(UiKind::Launcher, ActiveMode::AppSearch)
                }
            }
            Some(conf::shared::OPEN_AS_APPSEARCH_ARG) => RunMode::Window(UiKind::Launcher, ActiveMode::AppSearch),
            Some(conf::shared::OPEN_AS_SPELLCHECK_ARG) => RunMode::Window(UiKind::Launcher, ActiveMode::Spellcheck),
            Some(conf::shared::OPEN_AS_CALCULATOR_ARG) => RunMode::Window(UiKind::Launcher, ActiveMode::Calculator),
            Some(conf::shared::OPEN_AS_CLIPBOARD_ARG) => RunMode::Window(UiKind::Clipboard, ActiveMode::AppSearch),
            Some(conf::shared::OPEN_AS_DAEMON_ARG) => RunMode::ClipboardDaemon,
            Some(conf::shared::CLEAR_CACHE_ARG) => RunMode::ClearCache,
            Some(unknown_arg) => return Err(format!("Unknown argument '{unknown_arg}'")),
        };
        match arg_iter.next() {
            None => Ok(run_mode),
            Some(extra_arg) => Err(format!("Unexpected extra argument '{extra_arg}'")),
        }
    }
}

fn main() {
    let run_mode = RunMode::from_args().unwrap_or_else(|err_msg| {
        let usage_args = [
            conf::shared::OPEN_AS_APPSEARCH_ARG,
            conf::shared::OPEN_AS_SPELLCHECK_ARG,
            conf::shared::OPEN_AS_CALCULATOR_ARG,
            conf::shared::OPEN_AS_CLIPBOARD_ARG,
            conf::shared::OPEN_AS_DAEMON_ARG,
            conf::shared::CLEAR_CACHE_ARG,
        ];
        eprintln!(
            "{err_msg}\nUsage: {} [{}]",
            conf::shared::LAUNCHER_NAME,
            usage_args.join(" | ")
        );
        std::process::exit(2);
    });

    // Prevent multiple instances of the same kind of process
    // Note: The locks must be kept alive to the end of the program!
    let (ui_kind, start_mode, lock) = match run_mode {
        RunMode::Window(ui_kind, start_mode) => {
            let Some(lock) = acquire_window_lock(ui_kind) else {
                return;
            };
            (ui_kind, start_mode, lock)
        }
        RunMode::ClipboardDaemon => {
            let Some(lock) = acquire_daemon_lock() else {
                return;
            };
            run_clipboard_daemon(lock);
            return;
        }
        RunMode::ClearCache => {
            match clear_app_cache_file() {
                Ok(true) => println!("Cleared the app cache"),
                Ok(false) => println!("No app cache to clear"),
                Err(err) => eprintln!("Failed to clear the app cache: {err}"),
            }
            match clear_icon_theme_cache_file() {
                Ok(true) => println!("Cleared the icon theme cache"),
                Ok(false) => println!("No icon theme cache to clear"),
                Err(err) => eprintln!("Failed to clear the icon theme cache: {err}"),
            }
            match clear_cb_icon_cache_file() {
                Ok(true) => println!("Cleared the clipboard icon cache"),
                Ok(false) => println!("No clipboard icon cache to clear"),
                Err(err) => eprintln!("Failed to clear the clipboard icon cache: {err}"),
            }
            match clear_glyph_cache_file() {
                Ok(true) => println!("Cleared the glyph cache"),
                Ok(false) => println!("No glyph cache to clear"),
                Err(err) => eprintln!("Failed to clear the glyph cache: {err}"),
            }
            match clear_keymap_cache_file() {
                Ok(true) => println!("Cleared the keymap cache"),
                Ok(false) => println!("No keymap cache to clear"),
                Err(err) => eprintln!("Failed to clear the keymap cache: {err}"),
            }
            println!("@ {}", get_cache_folder_path());
            return;
        }
    };

    let layout = Layout::new();
    let (window, bg_buffer, overlay_buffer, highlight_buffer, caret_buffer) =
        WaylandWindow::new(layout.size, layout.overlay, layout.highlight_size, layout.caret_size);
    let mut state = LauncherState::new(
        window,
        bg_buffer,
        overlay_buffer,
        highlight_buffer,
        caret_buffer,
        KeyData::new(),
        layout,
        ui_kind,
        start_mode,
    );

    // The first frame is drawn from the layer surface's `configure` handler.
    run_event_loop(&mut state, lock)
}

/// Handles events until the app quits (which ends the process).
/// Sleeps until the compositor sends something, another launch asks us to close, or a held key is due to repeat
fn run_event_loop(state: &mut LauncherState, lock_listener: UnixListener) -> ! {
    loop {
        // Wake up for the next key repeat (if a key is being held), otherwise only for the fds
        let poll_timeout = state.key_data.get_next_repeat_time().map(get_timespec_until);
        let (has_wayland_data, has_quit_request) = {
            let wayland_fd = state.get_wayland_fd();
            let mut poll_fds = [
                PollFd::new(&wayland_fd, PollFlags::IN),
                PollFd::new(&lock_listener, PollFlags::IN),
            ];
            match poll(&mut poll_fds, poll_timeout.as_ref()) {
                Ok(_) => {}
                Err(Errno::INTR) => continue,
                Err(err) => panic!("Poll error: {err}"),
            }
            // Note: Errors/hang-ups also count, so that the read below reports them (e.g. compositor went away)
            (!poll_fds[0].revents().is_empty(), !poll_fds[1].revents().is_empty())
        };

        if has_wayland_data {
            if let Err(err) = state.handle_wayland_events() {
                eprintln!("Lost connection to the compositor, exiting: {err}");
                state.quit();
            }
        }
        if has_quit_request && is_quit_requested(&lock_listener) {
            println!("Asked to close by another launch, exiting");
            state.quit();
        }
        // Note: Also runs when the poll was woken by something else, it does nothing unless the repeat is due
        if state
            .key_data
            .get_next_repeat_time()
            .is_some_and(|due_time| due_time <= Instant::now())
        {
            state.on_key_repeat_time();
        }

        // Handling events queues requests for the compositor (e.g. acking a configure), which only go out when flushed
        if let Err(err) = state.flush_wayland() {
            eprintln!("Failed to send to the compositor, exiting: {err}");
            state.quit();
        }
    }
}
