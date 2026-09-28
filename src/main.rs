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
use zwlr_layer_shell_v1::ZwlrLayerShellV1;
use zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;

const WIDTH: i32 = 300;
const HEIGHT: i32 = 200;
const KEYCODE_ESCAPE: u32 = 1;

#[allow(unused)]
struct AppState {
    compositor: wl_compositor::WlCompositor,
    shm: wl_shm::WlShm,
    layer_shell: zwlr_layer_shell_v1::ZwlrLayerShellV1,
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
        _: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Key { key, state, .. } = event {
            println!("Key event: keycode={key} state={state:?}");
            if key == KEYCODE_ESCAPE
                && state == wayland_client::WEnum::Value(wl_keyboard::KeyState::Pressed)
            {
                println!("Escape pressed, exiting");
                std::process::exit(0);
            }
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

fn create_red_buffer(shm: &WlShm, qh: &QueueHandle<AppState>) -> WlBuffer {
    let stride = WIDTH * 4;
    let size = stride * HEIGHT;

    let mut file = tempfile::tempfile().expect("Failed to create shm backing file");
    let pixel = [0x00u8, 0x00, 0xFF, 0xFF]; // B, G, R, A (little-endian ARGB8888)
    for _ in 0..(WIDTH * HEIGHT) {
        file.write_all(&pixel).expect("Failed to write pixel data");
    }
    file.seek(SeekFrom::Start(0)).expect("Failed to seek");

    let pool = shm.create_pool(file.as_fd(), size, qh, ());
    let buffer = pool.create_buffer(0, WIDTH, HEIGHT, stride, wl_shm::Format::Argb8888, qh, ());
    pool.destroy();

    println!("Buffer created ({WIDTH}x{HEIGHT} solid red)");
    buffer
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

    let buffer = create_red_buffer(&shm, &qh);

    let mut state = AppState {
        compositor: compositor,
        shm: shm,
        layer_shell: layer_shell,
    };
    evt_queue
        .blocking_dispatch(&mut state)
        .expect("Dispatch failed");
    surface.attach(Some(&buffer), 0, 0);
    surface.damage_buffer(0, 0, WIDTH, HEIGHT);
    surface.commit();
    println!("Surface committed with buffer attached");

    loop {
        evt_queue
            .blocking_dispatch(&mut state)
            .expect("Dispatch failed");
    }
}
