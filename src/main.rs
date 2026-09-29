use std::io::{Seek, SeekFrom, Write};
use std::os::fd::AsFd;

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};
use wl_buffer::WlBuffer;
use wl_compositor::WlCompositor;
use wl_keyboard::WlKeyboard;
use wl_registry::WlRegistry;
use wl_seat::WlSeat;
use wl_shm::WlShm;
use wl_shm_pool::WlShmPool;
use wl_surface::WlSurface;
use xkbcommon::xkb;
use zwlr_layer_shell_v1::ZwlrLayerShellV1;
use zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;

const WIDTH: i32 = 760;
const HEIGHT: i32 = 480;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    AppSearch,
    Calculator,
    ClipboardHistory,
}

impl Mode {
    fn next(self) -> Self {
        match self {
            Mode::AppSearch => Mode::Calculator,
            Mode::Calculator => Mode::ClipboardHistory,
            Mode::ClipboardHistory => Mode::AppSearch,
        }
    }

    fn color_bgra(self) -> [u8; 4] {
        match self {
            Mode::AppSearch => [0x00, 0x00, 0xFF, 0xFF],
            Mode::Calculator => [0x00, 0xFF, 0x00, 0xFF],
            Mode::ClipboardHistory => [0xFF, 0x00, 0x00, 0xFF],
        }
    }
}

#[allow(unused)]
struct AppState {
    compositor: wl_compositor::WlCompositor,
    shm: wl_shm::WlShm,
    layer_shell: zwlr_layer_shell_v1::ZwlrLayerShellV1,
    xkb_context: xkb::Context,
    xkb_state: Option<xkb::State>,
    surface: WlSurface,
    qh: QueueHandle<AppState>,
    mode: Mode,
}

fn create_solid_buffer(shm: &WlShm, qh: &QueueHandle<AppState>, color: [u8; 4]) -> WlBuffer {
    let stride = WIDTH * 4;
    let size = stride * HEIGHT;

    let pixels: Vec<u8> = color
        .iter()
        .copied()
        .cycle()
        .take((WIDTH * HEIGHT * 4) as usize)
        .collect();

    let mut file = tempfile::tempfile().expect("Failed to create shm backing file");
    file.write_all(&pixels).expect("Failed to write pixel data");
    file.seek(SeekFrom::Start(0)).expect("Failed to seek");

    let pool = shm.create_pool(file.as_fd(), size, qh, ());
    let buffer = pool.create_buffer(0, WIDTH, HEIGHT, stride, wl_shm::Format::Argb8888, qh, ());
    pool.destroy();

    buffer
}

fn redraw(state: &AppState) {
    let buffer = create_solid_buffer(&state.shm, &state.qh, state.mode.color_bgra());
    state.surface.attach(Some(&buffer), 0, 0);
    state.surface.damage_buffer(0, 0, WIDTH, HEIGHT);
    state.surface.commit();
    println!("Redrew surface for mode change");
}

impl Dispatch<WlRegistry, GlobalListContents> for AppState {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlCompositor, ()> for AppState {
    fn event(
        _: &mut Self,
        _: &WlCompositor,
        _: wl_compositor::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlShm, ()> for AppState {
    fn event(
        _: &mut Self,
        _: &WlShm,
        _: wl_shm::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlShmPool, ()> for AppState {
    fn event(
        _: &mut Self,
        _: &WlShmPool,
        _: wl_shm_pool::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlBuffer, ()> for AppState {
    fn event(
        _: &mut Self,
        _: &WlBuffer,
        _: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSurface, ()> for AppState {
    fn event(
        _: &mut Self,
        _: &WlSurface,
        _: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for AppState {
    fn event(
        _: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities { capabilities } = event {
            if let wayland_client::WEnum::Value(capabilities) = capabilities {
                if capabilities.contains(wl_seat::Capability::Keyboard) {
                    println!("Seat has a keyboard, binding it");
                    seat.get_keyboard(qh, ());
                }
            }
        }
    }
}

impl Dispatch<WlKeyboard, ()> for AppState {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap { format, fd, size } => {
                if format != wayland_client::WEnum::Value(wl_keyboard::KeymapFormat::XkbV1) {
                    return;
                }
                let keymap = unsafe {
                    xkb::Keymap::new_from_fd(
                        &state.xkb_context,
                        fd,
                        size as usize,
                        xkb::KEYMAP_FORMAT_TEXT_V1,
                        xkb::KEYMAP_COMPILE_NO_FLAGS,
                    )
                }
                .expect("Failed to mmap keymap fd")
                .expect("Failed to compile keymap");
                state.xkb_state = Some(xkb::State::new(&keymap));
                println!("Keymap loaded and compiled");
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(xkb_state) = state.xkb_state.as_mut() {
                    xkb_state.update_mask(mods_depressed, mods_latched, mods_locked, 0, 0, group);
                }
            }
            wl_keyboard::Event::Key {
                key,
                state: key_state,
                ..
            } => {
                let Some(xkb_state) = state.xkb_state.as_ref() else {
                    return;
                };
                let pressed =
                    key_state == wayland_client::WEnum::Value(wl_keyboard::KeyState::Pressed);
                let keycode = xkb::Keycode::new(key + 8);
                let sym = xkb_state.key_get_one_sym(keycode);
                let utf8 = xkb_state.key_get_utf8(keycode);
                println!("Key: sym={sym:?} utf8={utf8:?} pressed={pressed}");

                if pressed && sym == xkb::Keysym::new(xkb::keysyms::KEY_Escape) {
                    println!("Escape pressed, exiting");
                    std::process::exit(0);
                }

                if pressed && sym == xkb::Keysym::new(xkb::keysyms::KEY_Tab) {
                    state.mode = state.mode.next();
                    println!("Tab pressed, switching mode");
                    redraw(state);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrLayerShellV1, ()> for AppState {
    fn event(
        _: &mut Self,
        _: &ZwlrLayerShellV1,
        _: zwlr_layer_shell_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, WlSurface> for AppState {
    fn event(
        _: &mut Self,
        layer_surface: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        surface: &WlSurface,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                println!("layer_surface configure received ({width}x{height}), acking");
                layer_surface.ack_configure(serial);
                surface.commit();
            }
            zwlr_layer_surface_v1::Event::Closed => {
                std::process::exit(0);
            }
            _ => {}
        }
    }
}

fn main() {
    let conn = Connection::connect_to_env().expect("Failed to connect to Wayland server");
    println!("Connected to Wayland server!");

    let (global_list, mut evt_queue) =
        registry_queue_init::<AppState>(&conn).expect("Error getting globals");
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
    layer_surface.set_size(WIDTH as u32, HEIGHT as u32);
    layer_surface
        .set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::OnDemand);
    surface.commit();

    let mut state = AppState {
        compositor,
        shm,
        layer_shell,
        xkb_context: xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
        xkb_state: None,
        surface,
        qh: qh.clone(),
        mode: Mode::AppSearch,
    };
    evt_queue
        .blocking_dispatch(&mut state)
        .expect("Dispatch failed");
    redraw(&state);

    loop {
        evt_queue
            .blocking_dispatch(&mut state)
            .expect("Dispatch failed");
    }
}
