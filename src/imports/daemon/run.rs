use std::os::unix::net::UnixListener;

use calloop::EventLoop;
use calloop_wayland_source::WaylandSource;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{Connection, Proxy};

use crate::imports;
use imports::daemon::ipc::insert_request_source;
use imports::daemon::listener::ClipboardListener;
use imports::daemon::state::ClipboardDaemonState;
use imports::display_modes::clipboard::{ClipboardStore, StoreKind, get_history_path};

/// Connects to the compositor and records clipboard copies until the process is killed.
/// The lock listener is also used to receive history edit requests from the clipboard UI.
pub fn run_clipboard_daemon(lock_listener: UnixListener) {
    let conn = Connection::connect_to_env().expect("Failed to connect to Wayland server");
    let (global_list, evt_queue) = registry_queue_init::<ClipboardDaemonState>(&conn).expect("Error getting globals");
    let qh = evt_queue.handle();

    // Note: The seat is only needed to ask for a clipboard device, so we never react to its events
    let seat: WlSeat = global_list
        .bind(&qh, 1..=WlSeat::interface().version, ())
        .expect("Error getting seat");

    let Some(listener) = ClipboardListener::new(&global_list, &seat, &qh) else {
        eprintln!("Clipboard daemon can't run without ext-data-control support, exiting");
        std::process::exit(1);
    };
    let Some(history_path) = get_history_path() else {
        eprintln!("Clipboard daemon needs XDG_RUNTIME_DIR to be set (to store the history), exiting");
        std::process::exit(1);
    };

    // Note: If the daemon is restarted mid-session, it picks up the history that's already in the file
    let store = ClipboardStore::load_from_file(&history_path, StoreKind::History);
    daemon_log!("Saving clipboard history to {}", history_path.display());
    let mut state = ClipboardDaemonState::new(listener, store, history_path);

    let mut event_loop: EventLoop<'static, ClipboardDaemonState> =
        EventLoop::try_new().expect("Failed to create event loop");
    WaylandSource::new(conn, evt_queue)
        .insert(event_loop.handle())
        .expect("Failed to insert Wayland source into event loop");
    insert_request_source(&event_loop.handle(), lock_listener, |state, request| {
        state.on_request_edit(request)
    });

    daemon_log!("Clipboard daemon running");
    event_loop.run(None, &mut state, |_state| {}).expect("Event loop error");
}
