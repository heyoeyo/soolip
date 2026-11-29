use calloop::{EventLoop, channel};
use calloop_wayland_source::WaylandSource;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::wl_seat;
use wayland_client::{Connection, Proxy};
use wl_seat::WlSeat;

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
use imports::display_modes::UiKind;
use imports::instance_lock::{acquire_daemon_lock, acquire_window_lock, insert_quit_source};
use imports::keyboard::{KeyAction, KeyData};
use imports::launcher_state::LauncherState;
use imports::layout::Layout;
use imports::wayland::wl_window::WaylandWindow;

/// Which part of the program this process runs, chosen by the command line argument
#[derive(Clone, Copy, PartialEq)]
enum RunMode {
    Window(UiKind),  // Pops up the window, showing the app launcher (default) or the clipboard history
    ClipboardDaemon, // Headless, records clipboard history in the background
    ClearCache,      // Deletes the saved caches and exits
}

impl RunMode {
    fn from_args() -> Result<Self, String> {
        let mut arg_iter = std::env::args().skip(1);
        let run_mode = match arg_iter.next().as_deref() {
            None => {
                if conf::debug::OPEN_CLIPBOARD_BY_DEFAULT {
                    RunMode::Window(UiKind::Clipboard)
                } else {
                    RunMode::Window(UiKind::Launcher)
                }
            }
            Some(conf::shared::OPEN_AS_LAUNCHER_ARG) => RunMode::Window(UiKind::Launcher),
            Some(conf::shared::OPEN_AS_CLIPBOARD_ARG) => RunMode::Window(UiKind::Clipboard),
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
        eprintln!("{err_msg}\nUsage: launcher [--launcher | --clipboard | --daemon | --clear-cache]");
        std::process::exit(2);
    });

    // Prevent multiple instances of the same kind of process
    // Note: The locks must be kept alive to the end of the program!
    let (ui_kind, lock) = match run_mode {
        RunMode::Window(ui_kind) => {
            let Some(lock) = acquire_window_lock(ui_kind) else {
                return;
            };
            (ui_kind, lock)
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

    let conn = Connection::connect_to_env().expect("Failed to connect to Wayland server");
    if imports::config::debug::PRINT_WAYLAND_MSGS {
        println!("Connected to Wayland server!");
    }

    let (global_list, evt_queue) = registry_queue_init::<LauncherState>(&conn).expect("Error getting globals");
    let qh = evt_queue.handle();

    // Note: Binding the seat is what makes the compositor send its capabilities (and so lets us get the keyboard)
    let _seat: WlSeat = global_list
        .bind(&qh, 1..=WlSeat::interface().version, ())
        .expect("Error getting seat");

    let layout = Layout::new();
    let (window, pixels) = WaylandWindow::new(&global_list, layout.size, &qh);

    let mut event_loop: EventLoop<'static, LauncherState> = EventLoop::try_new().expect("Failed to create event loop");
    let loop_handle = event_loop.handle();
    insert_quit_source(&loop_handle, lock, LauncherState::quit);

    // Key presses and key repeats send actions here; the loop hands them to LauncherState
    let (action_sender, action_channel) = channel::channel::<KeyAction>();
    loop_handle
        .insert_source(action_channel, |event, _, state| {
            if let channel::Event::Msg(action) = event {
                state.apply_action(&action);
            }
        })
        .expect("Failed to insert action channel into event loop");

    let key_data = KeyData::new(loop_handle.clone(), action_sender);
    let mut state = LauncherState::new(window, pixels, key_data, layout, ui_kind);

    // The first frame is drawn from the shell surface's `configure` handler.
    WaylandSource::new(conn, evt_queue)
        .insert(loop_handle)
        .expect("Failed to insert Wayland source into event loop");

    event_loop.run(None, &mut state, |_state| {}).expect("Event loop error");
}
