use std::os::fd::AsFd;
use std::time::Duration;

use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, LoopHandle, RegistrationToken};
use calloop_wayland_source::WaylandSource;
use memmap2::MmapMut;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};
use wl_buffer::WlBuffer;
use wl_callback::WlCallback;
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

// Custom library imports
mod imports;
use imports::app_listing::AppList;
use imports::launch::launch;
use imports::pixel_buffer::PixelBuffer;
use imports::text::TextBoxDrawer;

const DISPLAY_WH: (i32, i32) = (760, 480);

// Terminal used to run `Terminal=true` apps. `None` hides those apps instead.
const TERMINAL: Option<&str> = Some("footclient");

const FONT_BYTES: &[u8] = include_bytes!("resources/SourceCodePro-Regular.ttf");
const FONT_SIZE: f32 = 24.0;

// Text box geometry and colors (BGRA / BGR byte order to match Argb8888).
const BOX_MARGIN_XY: (i32, i32) = (20, 0);
const BOX_HEIGHT: i32 = 44;
const BOX_COLOR_BGRA: [u8; 4] = [0x22, 0x22, 0x22, 0xFF];
const PLACEHOLDER_COLOR_BGR: [u8; 3] = [0x99, 0x99, 0x99];
const PLACEHOLDER_TEXT: &str = "Search...";

// Result list drawn below the text box. Rows share the box height so the
// drawer's baseline (computed for BOX_HEIGHT) lines up in every row.
const LIST_ROW_HEIGHT: i32 = BOX_HEIGHT;
const LIST_MAX_ROWS: usize = 8;
const LIST_SELECTED_COLOR_BGRA: [u8; 4] = [0x55, 0x55, 0x55, 0xFF];

// Used until the compositor tells us the user's real settings via `RepeatInfo`.
const DEFAULT_REPEAT_DELAY: Duration = Duration::from_millis(400);
const DEFAULT_REPEAT_INTERVAL: Duration = Duration::from_millis(100);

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
            Mode::AppSearch => [0x40, 0x40, 0x40, 0xFF],
            Mode::Calculator => [0x00, 0xFF, 0x00, 0xFF],
            Mode::ClipboardHistory => [0xFF, 0x00, 0x00, 0xFF],
        }
    }
}

struct KeyData {
    xkb_context: xkb::Context,
    xkb_state: Option<xkb::State>,
    query: String,
    repeat_delay: Duration,
    repeat_interval: Option<Duration>,
    repeating: Option<(u32, RegistrationToken)>,
}
impl KeyData {
    fn new() -> Self {
        return KeyData {
            xkb_context: xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
            xkb_state: None,
            query: String::with_capacity(128),
            repeat_delay: DEFAULT_REPEAT_DELAY,
            repeat_interval: Some(DEFAULT_REPEAT_INTERVAL),
            repeating: None,
        };
    }
}

#[allow(unused)]
struct AppState {
    compositor: wl_compositor::WlCompositor,
    shm: wl_shm::WlShm,
    layer_shell: zwlr_layer_shell_v1::ZwlrLayerShellV1,
    surface: WlSurface,
    buffer: WlBuffer,
    key_data: KeyData,
    qh: QueueHandle<AppState>,
    mode: Mode,
    apps: AppList,
    txtdrawer: TextBoxDrawer,
    canvas: PixelBuffer,
    loop_handle: LoopHandle<'static, AppState>,
    dirty: bool,         // Content has changed since last draw
    frame_pending: bool, // Callback requested
}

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

/// Marks the content as changed and draws immediately if no frame is in flight.
/// Otherwise the pending frame callback's `Done` handler does the draw, which
/// batches bursts of input into one redraw per displayed frame.
fn request_redraw(state: &mut AppState) {
    state.dirty = true;
    if !state.frame_pending {
        redraw(state);
    }
}

fn redraw(state: &mut AppState) {
    state.dirty = false;
    state.frame_pending = true;

    state.canvas.fill(state.mode.color_bgra());

    // Text box background: a full-width band of rows near the top.
    state
        .canvas
        .fill_rows((0, BOX_HEIGHT + BOX_MARGIN_XY.1), BOX_COLOR_BGRA);

    let (text, txt_color) = if state.key_data.query.is_empty() {
        (PLACEHOLDER_TEXT, Some(PLACEHOLDER_COLOR_BGR))
    } else {
        (state.key_data.query.as_str(), None)
    };
    state.txtdrawer.draw_text(&mut state.canvas, text, (0, 0), txt_color);

    if state.mode == Mode::AppSearch {
        for (row, (app, is_selected)) in state.apps.get_visible_entries(LIST_MAX_ROWS).enumerate() {
            let y = BOX_HEIGHT + BOX_MARGIN_XY.1 + row as i32 * LIST_ROW_HEIGHT;
            if is_selected {
                state
                    .canvas
                    .fill_rows((y, y + LIST_ROW_HEIGHT), LIST_SELECTED_COLOR_BGRA);
            }
            state.txtdrawer.draw_text(&mut state.canvas, &app.name, (0, y), None);
        }
    }

    // The frame request takes effect with the commit below, so it must come first.
    state.surface.frame(&state.qh, ());
    state.surface.attach(Some(&state.buffer), 0, 0);
    state.surface.damage_buffer(0, 0, DISPLAY_WH.0, DISPLAY_WH.1);
    state.surface.commit();
    println!("Redrew surface");
}

/// How many rows a list-navigation key moves the selection, if `sym` is one.
fn selection_delta(sym: xkb::Keysym) -> Option<isize> {
    match sym.raw() {
        xkb::keysyms::KEY_Up => Some(-1),
        xkb::keysyms::KEY_Down => Some(1),
        xkb::keysyms::KEY_Page_Up => Some(-(LIST_MAX_ROWS as isize)),
        xkb::keysyms::KEY_Page_Down => Some(LIST_MAX_ROWS as isize),
        _ => None,
    }
}

/// Performs the action for one key press (or one repeat of it).
fn apply_key(state: &mut AppState, sym: xkb::Keysym, utf8: &str) {
    if sym == xkb::Keysym::new(xkb::keysyms::KEY_Escape) {
        println!("Escape pressed, exiting");
        std::process::exit(0);
    } else if sym == xkb::Keysym::new(xkb::keysyms::KEY_BackSpace) {
        if state.key_data.query.pop().is_some() {
            state.apps.order_by_query(&state.key_data.query);
            request_redraw(state);
        }
    } else if let Some(delta) = selection_delta(sym) {
        if state.mode == Mode::AppSearch && state.apps.move_selection(delta, LIST_MAX_ROWS) {
            request_redraw(state);
        }
    } else if sym == xkb::Keysym::new(xkb::keysyms::KEY_Return) || sym == xkb::Keysym::new(xkb::keysyms::KEY_KP_Enter) {
        if state.mode == Mode::AppSearch
            && let Some(app) = state.apps.selected_entry()
        {
            match launch(app) {
                Ok(()) => std::process::exit(0),
                // Stay open so a broken entry doesn't make the launcher vanish silently.
                Err(err) => eprintln!("Failed to launch {}: {err}", app.name),
            }
        }
    } else if sym == xkb::Keysym::new(xkb::keysyms::KEY_Tab) {
        state.mode = state.mode.next();
        println!("Tab pressed, switching mode");
        request_redraw(state);
    } else if !utf8.is_empty() && !utf8.chars().any(char::is_control) {
        // Keys like Tab/Enter/Escape also report utf8, but as control
        // characters, so only genuine text gets appended.
        state.key_data.query.push_str(utf8);
        state.apps.order_by_query(&state.key_data.query);
        request_redraw(state);
    }
}

fn cancel_repeat(state: &mut AppState) {
    if let Some((_, token)) = state.key_data.repeating.take() {
        state.loop_handle.remove(token);
    }
}

impl Dispatch<WlCallback, ()> for AppState {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            state.frame_pending = false;
            if state.dirty {
                redraw(state);
            }
        }
    }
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
    fn event(_: &mut Self, _: &WlCompositor, _: wl_compositor::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlShm, ()> for AppState {
    fn event(_: &mut Self, _: &WlShm, _: wl_shm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlShmPool, ()> for AppState {
    fn event(_: &mut Self, _: &WlShmPool, _: wl_shm_pool::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlBuffer, ()> for AppState {
    fn event(_: &mut Self, _: &WlBuffer, _: wl_buffer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlSurface, ()> for AppState {
    fn event(_: &mut Self, _: &WlSurface, _: wl_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlSeat, ()> for AppState {
    fn event(_: &mut Self, seat: &WlSeat, event: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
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
                        &state.key_data.xkb_context,
                        fd,
                        size as usize,
                        xkb::KEYMAP_FORMAT_TEXT_V1,
                        xkb::KEYMAP_COMPILE_NO_FLAGS,
                    )
                }
                .expect("Failed to mmap keymap fd")
                .expect("Failed to compile keymap");
                state.key_data.xkb_state = Some(xkb::State::new(&keymap));
                println!("Keymap loaded and compiled");
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(xkb_state) = state.key_data.xkb_state.as_mut() {
                    xkb_state.update_mask(mods_depressed, mods_latched, mods_locked, 0, 0, group);
                }
            }
            wl_keyboard::Event::Key {
                key, state: key_state, ..
            } => {
                let Some(xkb_state) = state.key_data.xkb_state.as_ref() else {
                    return;
                };
                let pressed = key_state == wayland_client::WEnum::Value(wl_keyboard::KeyState::Pressed);
                let keycode = xkb::Keycode::new(key + 8);
                let sym = xkb_state.key_get_one_sym(keycode);
                let utf8 = xkb_state.key_get_utf8(keycode);
                let repeats = xkb_state.get_keymap().key_repeats(keycode);
                println!("Key: sym={sym:?} utf8={utf8:?} pressed={pressed}");

                if pressed {
                    apply_key(state, sym, &utf8);

                    // The newest repeating key takes over; non-repeating keys
                    // (Shift, Ctrl, ...) leave any current repeat alone.
                    if let (true, Some(interval)) = (repeats, state.key_data.repeat_interval) {
                        cancel_repeat(state);
                        let timer = Timer::from_duration(state.key_data.repeat_delay);
                        let token = state
                            .loop_handle
                            .insert_source(timer, move |_, _, state: &mut AppState| {
                                apply_key(state, sym, &utf8);
                                TimeoutAction::ToDuration(interval)
                            })
                            .expect("Failed to insert repeat timer");
                        state.key_data.repeating = Some((key, token));
                    }
                } else if state.key_data.repeating.as_ref().is_some_and(|(k, _)| *k == key) {
                    cancel_repeat(state);
                }
            }
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                state.key_data.repeat_delay = Duration::from_millis(delay.max(0) as u64);
                state.key_data.repeat_interval = (rate > 0).then(|| Duration::from_secs_f64(1.0 / rate as f64));
                println!("Repeat info: rate={rate}/s delay={delay}ms");
            }
            wl_keyboard::Event::Leave { .. } => {
                // We won't get the release for a held key once focus is gone.
                cancel_repeat(state);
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
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => {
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
    layer_surface.set_size(DISPLAY_WH.0 as u32, DISPLAY_WH.1 as u32);
    layer_surface.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::OnDemand);
    surface.commit();

    let (buffer, pixels) = create_buffer(DISPLAY_WH, &shm, &qh);

    let mut event_loop: EventLoop<'static, AppState> = EventLoop::try_new().expect("Failed to create event loop");
    let loop_handle = event_loop.handle();

    let mut state = AppState {
        compositor,
        shm,
        layer_shell,
        surface,
        buffer,
        key_data: KeyData::new(),
        qh: qh.clone(),
        mode: Mode::AppSearch,
        apps: AppList::read_system_entries(TERMINAL),
        txtdrawer: TextBoxDrawer::new_from_font_bytes(FONT_BYTES, FONT_SIZE, BOX_HEIGHT, BOX_MARGIN_XY),
        canvas: PixelBuffer::new(pixels, DISPLAY_WH),
        loop_handle: loop_handle.clone(),
        dirty: false,
        frame_pending: false,
    };

    // Process the initial configure event (and draw the first frame) before
    // handing the queue off to the calloop-driven loop below.
    evt_queue.blocking_dispatch(&mut state).expect("Dispatch failed");
    redraw(&mut state);

    WaylandSource::new(conn, evt_queue)
        .insert(loop_handle)
        .expect("Failed to insert Wayland source into event loop");

    event_loop.run(None, &mut state, |_state| {}).expect("Event loop error");
}
