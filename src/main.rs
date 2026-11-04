use calloop::{EventLoop, channel};
use calloop_wayland_source::WaylandSource;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::wl_seat;
use wayland_client::{Connection, Proxy};
use wl_seat::WlSeat;

use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::UnixListener;

// Custom library imports
mod imports;
use imports::keyboard::{KeyAction, KeyData};
use imports::launcher_state::LauncherState;
use imports::layout::Layout;
use imports::modes::clipboard::ClipboardListener;
use imports::wayland_window::WaylandWindow;

fn main() {
    // Prevent multiple instances of the launcher
    let lock = get_single_instance_lock(); // Must store this to the end of the program!
    if lock.is_err() {
        return;
    }

    let conn = Connection::connect_to_env().expect("Failed to connect to Wayland server");
    println!("Connected to Wayland server!");

    let (global_list, evt_queue) = registry_queue_init::<LauncherState>(&conn).expect("Error getting globals");
    let qh = evt_queue.handle();

    let seat: WlSeat = global_list
        .bind(&qh, 1..=WlSeat::interface().version, ())
        .expect("Error getting seat");

    let layout = Layout::new();
    let (window, pixels) = WaylandWindow::new(&global_list, layout.size, &qh);

    let mut event_loop: EventLoop<'static, LauncherState> = EventLoop::try_new().expect("Failed to create event loop");
    let loop_handle = event_loop.handle();

    // Key presses and key repeats send actions here; the loop hands them to LauncherState
    let (action_sender, action_channel) = channel::channel::<KeyAction>();
    loop_handle
        .insert_source(action_channel, |event, _, state| {
            if let channel::Event::Msg(action) = event {
                state.apply_action(&action);
            }
        })
        .expect("Failed to insert action channel into event loop");

    let clipboard_listener = ClipboardListener::new(&global_list, &seat, &qh);
    let key_data = KeyData::new(loop_handle.clone(), action_sender);
    let mut state = LauncherState::new(window, pixels, key_data, clipboard_listener, layout);

    // The first frame is drawn from the shell surface's `configure` handler.
    WaylandSource::new(conn, evt_queue)
        .insert(loop_handle)
        .expect("Failed to insert Wayland source into event loop");

    event_loop.run(None, &mut state, |_state| {}).expect("Event loop error");
}

fn get_single_instance_lock() -> Result<UnixListener, std::io::Error> {
    let socket_name = b"com.heyoeyo.applauncher.lock";
    let addr = std::os::unix::net::SocketAddr::from_abstract_name(socket_name)
        .expect("Failed to create abstract address structure");
    UnixListener::bind_addr(&addr)
}
