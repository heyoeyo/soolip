use std::os::fd::AsFd;

use calloop::{EventLoop, channel};
use calloop_wayland_source::WaylandSource;
use memmap2::MmapMut;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_buffer, wl_compositor, wl_seat, wl_shm};
use wayland_client::{Connection, Proxy, QueueHandle};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};
use wl_buffer::WlBuffer;
use wl_compositor::WlCompositor;
use wl_seat::WlSeat;
use wl_shm::WlShm;
use zwlr_layer_shell_v1::ZwlrLayerShellV1;

// Custom library imports
mod imports;
use imports::app_state::AppState;
use imports::keyboard::{KeyAction, KeyData};
use imports::layout::Layout;

/// Allocates a single shm-backed buffer for the lifetime of the app, mmap'd for
/// direct pixel writes so redrawing doesn't require recreating the buffer each time.
fn create_buffer(buffer_wh: (i32, i32), shm: &WlShm, qh: &QueueHandle<AppState>) -> (WlBuffer, MmapMut) {
    let (buf_w, buf_h) = buffer_wh;
    let stride = buf_w * 4;
    let size = stride * buf_h;

    let file = tempfile::tempfile().expect("Failed to create shm backing file");
    file.set_len(size as u64).expect("Failed to size shm file");

    let pixels = unsafe { MmapMut::map_mut(&file) }.expect("Failed to mmap shm file");

    let pool = shm.create_pool(file.as_fd(), size, qh, ());
    let buffer = pool.create_buffer(0, buf_w, buf_h, stride, wl_shm::Format::Argb8888, qh, ());
    pool.destroy();

    (buffer, pixels)
}

fn main() {
    let conn = Connection::connect_to_env().expect("Failed to connect to Wayland server");
    println!("Connected to Wayland server!");

    let (global_list, mut evt_queue) = registry_queue_init::<AppState>(&conn).expect("Error getting globals");
    let qh = evt_queue.handle();

    let max_comp_version = WlCompositor::interface().version;
    let max_shm_version = WlShm::interface().version;
    let max_layershell_version = ZwlrLayerShellV1::interface().version;
    let max_seat_version = WlSeat::interface().version;

    let compositor: WlCompositor = global_list
        .bind(&qh, 4..=max_comp_version, ())
        .expect("Error getting compositor");
    let shm: WlShm = global_list
        .bind(&qh, 1..=max_shm_version, ())
        .expect("Error getting shm");
    let layer_shell: ZwlrLayerShellV1 = global_list
        .bind(&qh, 1..=max_layershell_version, ())
        .expect("Error getting layer shell");
    let _seat: WlSeat = global_list
        .bind(&qh, 1..=max_seat_version, ())
        .expect("Error getting seat");

    let surface = compositor.create_surface(&qh, ());
    let layer_surface = layer_shell.get_layer_surface(
        &surface,
        None,
        zwlr_layer_shell_v1::Layer::Overlay,
        "launcher".into(),
        &qh,
        surface.clone(),
    );
    let layout = Layout::new();
    let (display_w, display_h) = layout.size;
    layer_surface.set_size(display_w as u32, display_h as u32);
    layer_surface.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::OnDemand);
    surface.commit();

    let (buffer, pixels) = create_buffer(layout.size, &shm, &qh);

    let mut event_loop: EventLoop<'static, AppState> = EventLoop::try_new().expect("Failed to create event loop");
    let loop_handle = event_loop.handle();

    // Key presses and key repeats send actions here; the loop hands them to AppState
    let (action_sender, action_channel) = channel::channel::<KeyAction>();
    loop_handle
        .insert_source(action_channel, |event, _, state| {
            if let channel::Event::Msg(action) = event {
                state.apply_action(&action);
            }
        })
        .expect("Failed to insert action channel into event loop");

    let mut state = AppState::new(
        compositor,
        shm,
        layer_shell,
        surface,
        buffer,
        pixels,
        qh.clone(),
        KeyData::new(loop_handle.clone(), action_sender),
        layout,
    );

    // Process the initial configure event (and draw the first frame) before
    // handing the queue off to the calloop-driven loop below.
    evt_queue.blocking_dispatch(&mut state).expect("Dispatch failed");
    state.redraw();

    WaylandSource::new(conn, evt_queue)
        .insert(loop_handle)
        .expect("Failed to insert Wayland source into event loop");

    event_loop.run(None, &mut state, |_state| {}).expect("Event loop error");
}
