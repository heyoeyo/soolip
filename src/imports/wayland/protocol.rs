//! The vocabulary of the Wayland protocol, for the few interfaces we use. This is the hand-written version of what
//! wayland-scanner generates from the protocol XML files: the opcode numbers, plus small helpers that encode
//! one request each (using the transport in connection.rs).
//!
//! Opcodes come from the XML. Within each interface, requests and events are numbered separately, each counting
//! up from 0 in the order they appear in the file. The numbers are part of the protocol and never change once
//! published (new requests/events are only ever added at the end), so older compositors stay compatible.
//! The `REQ_`/`EVT_` constants below note where in the XML they came from.

use std::fmt;
use std::io;
use std::os::fd::OwnedFd;
use std::time::Instant;

use crate::imports;
use imports::layout::Rect;
use imports::wayland::connection::{Connection, DISPLAY_ID, Event, wait_readable};

// Core protocol (wayland.xml)

pub mod wl_display {
    pub const REQ_SYNC: u16 = 0; // (callback: new_id)
    pub const REQ_GET_REGISTRY: u16 = 1; // (registry: new_id)
}

pub mod wl_registry {
    pub const REQ_BIND: u16 = 0; // (name: uint, interface: string, version: uint, id: new_id), see bind() below
    pub const EVT_GLOBAL: u16 = 0; // (name: uint, interface: string, version: uint)
}

pub mod wl_callback {
    pub const EVT_DONE: u16 = 0; // (callback_data: uint)
}

pub mod wl_seat {
    pub const NAME: &str = "wl_seat";
    pub const REQ_GET_POINTER: u16 = 0; // (id: new_id)
    pub const REQ_GET_KEYBOARD: u16 = 1; // (id: new_id). get_touch is 2
    pub const EVT_CAPABILITIES: u16 = 0; // (capabilities: uint bitmask)
    pub const CAPABILITY_POINTER: u32 = 1; // A bit in the capabilities (keyboard is 2, touch is 4)
    pub const CAPABILITY_KEYBOARD: u32 = 2;
}

pub mod wl_pointer {
    pub const EVT_ENTER: u16 = 0; // (serial: uint, surface: object, x: fixed, y: fixed)
    pub const EVT_LEAVE: u16 = 1; // (serial: uint, surface: object)
    pub const EVT_MOTION: u16 = 2; // (time: uint, x: fixed, y: fixed)
    pub const EVT_BUTTON: u16 = 3; // (serial: uint, time: uint, button: uint, state: uint)
    pub const EVT_AXIS: u16 = 4; // (time: uint, axis: uint, value: fixed). Scrolling, positive value is down/right
    pub const AXIS_VERTICAL_SCROLL: u32 = 0; // (horizontal is 1)
    pub const BUTTON_STATE_RELEASED: u32 = 0; // (pressed is 1)
    pub const BTN_LEFT: u32 = 0x110; // Buttons are Linux evdev codes (see linux/input-event-codes.h)
    pub const BTN_RIGHT: u32 = 0x111;
}

pub mod wl_compositor {
    pub const NAME: &str = "wl_compositor";
    pub const REQ_CREATE_SURFACE: u16 = 0; // (id: new_id)
    pub const REQ_CREATE_REGION: u16 = 1; // (id: new_id)
}

pub mod wl_region {
    pub const REQ_DESTROY: u16 = 0; // ()
    pub const REQ_ADD: u16 = 1; // (x: int, y: int, width: int, height: int)
}

pub mod wl_subcompositor {
    pub const NAME: &str = "wl_subcompositor";
    pub const REQ_GET_SUBSURFACE: u16 = 1; // (id: new_id, surface: object, parent: object). destroy is 0
}

pub mod wl_subsurface {
    pub const REQ_SET_POSITION: u16 = 1; // (x: int, y: int). Relative to the parent, applied with the parent's commit
}

pub mod wl_shm {
    pub const NAME: &str = "wl_shm";
    pub const REQ_CREATE_POOL: u16 = 0; // (id: new_id, fd: fd, size: int)
    pub const FORMAT_ARGB8888: u32 = 0;
}

pub mod wl_shm_pool {
    pub const REQ_CREATE_BUFFER: u16 = 0; // (id: new_id, offset: int, width: int, height: int, stride: int, format: uint)
    pub const REQ_DESTROY: u16 = 1;
}

pub mod wl_surface {
    pub const REQ_ATTACH: u16 = 1; // (buffer: object or 0, x: int, y: int)
    pub const REQ_FRAME: u16 = 3; // (callback: new_id). The callback's `done` fires once this surface's next frame shows
    pub const REQ_SET_OPAQUE_REGION: u16 = 4; // (region: object or 0). Where the buffer is promised to be fully opaque
    pub const REQ_SET_INPUT_REGION: u16 = 5; // (region: object or 0). Where the surface takes pointer input (0 is all)
    pub const REQ_COMMIT: u16 = 6; // ()
    pub const REQ_DAMAGE_BUFFER: u16 = 9; // (x: int, y: int, width: int, height: int). Needs wl_compositor v4
}

pub mod wl_keyboard {
    pub const EVT_KEYMAP: u16 = 0; // (format: uint, fd: fd, size: uint)
    pub const EVT_ENTER: u16 = 1; // (serial: uint, surface: object, keys: array)
    pub const EVT_LEAVE: u16 = 2; // (serial: uint, surface: object)
    pub const EVT_KEY: u16 = 3; // (serial: uint, time: uint, key: uint, state: uint)
    pub const EVT_MODIFIERS: u16 = 4; // (serial: uint, mods_depressed: uint, mods_latched: uint, mods_locked: uint, group: uint)
    pub const EVT_REPEAT_INFO: u16 = 5; // (rate: int, delay: int). Needs wl_seat v4
    pub const KEYMAP_FORMAT_XKB_V1: u32 = 1;
    pub const KEY_STATE_RELEASED: u32 = 0;
    pub const KEY_STATE_PRESSED: u32 = 1;
}

// wlr-layer-shell-unstable-v1 (wlr-protocols/unstable/wlr-layer-shell-unstable-v1.xml)

pub mod zwlr_layer_shell_v1 {
    pub const NAME: &str = "zwlr_layer_shell_v1";
    pub const REQ_GET_LAYER_SURFACE: u16 = 0; // (id: new_id, surface: object, output: object or 0, layer: uint, namespace: string)
    pub const LAYER_OVERLAY: u32 = 3;
}

pub mod zwlr_layer_surface_v1 {
    pub const REQ_SET_SIZE: u16 = 0; // (width: uint, height: uint)
    pub const REQ_SET_KEYBOARD_INTERACTIVITY: u16 = 4; // (keyboard_interactivity: uint)
    pub const REQ_ACK_CONFIGURE: u16 = 6; // (serial: uint)
    pub const EVT_CONFIGURE: u16 = 0; // (serial: uint, width: uint, height: uint). Must be acked before attaching a buffer
    pub const EVT_CLOSED: u16 = 1; // ()
    pub const KEYBOARD_INTERACTIVITY_ON_DEMAND: u32 = 2; // Needs layer-shell v4 (none is 0, exclusive is 1)
}

// xdg-activation-v1 (staging/xdg-activation/xdg-activation-v1.xml)

pub mod xdg_activation_v1 {
    pub const NAME: &str = "xdg_activation_v1";
    pub const REQ_GET_ACTIVATION_TOKEN: u16 = 1; // (id: new_id). destroy is 0, activate is 2
}

pub mod xdg_activation_token_v1 {
    pub const REQ_SET_SERIAL: u16 = 0; // (serial: uint, seat: object)
    pub const REQ_SET_APP_ID: u16 = 1; // (app_id: string)
    pub const REQ_SET_SURFACE: u16 = 2; // (surface: object)
    pub const REQ_COMMIT: u16 = 3; // ()
    pub const REQ_DESTROY: u16 = 4; // ()
    pub const EVT_DONE: u16 = 0; // (token: string)
}

// ext-data-control-v1 (staging/ext-data-control/ext-data-control-v1.xml)

pub mod ext_data_control_manager_v1 {
    pub const NAME: &str = "ext_data_control_manager_v1";
    pub const REQ_GET_DATA_DEVICE: u16 = 1; // (id: new_id, seat: object). create_data_source is 0
}

pub mod ext_data_control_device_v1 {
    pub const EVT_DATA_OFFER: u16 = 0; // (id: new_id). The compositor creates the offer object, using a server-side id
    pub const EVT_SELECTION: u16 = 1; // (id: object or 0). The offer that's now the clipboard, or 0 if it's empty
    pub const EVT_FINISHED: u16 = 2; // () The device is dead (e.g. its seat went away)
    pub const EVT_PRIMARY_SELECTION: u16 = 3; // (id: object or 0). Like selection, but for middle-click paste
}

pub mod ext_data_control_offer_v1 {
    pub const REQ_RECEIVE: u16 = 0; // (mime_type: string, fd: fd)
    pub const REQ_DESTROY: u16 = 1;
    pub const EVT_OFFER: u16 = 0; // (mime_type: string). One of these per MIME type the offer has
}

// Request helpers. Each reserves ids for the objects it creates and returns them. Nothing is sent until flush().

/// wl_display.sync: the compositor answers with wl_callback.done (on the returned id) once it has processed
/// every request we sent before this one. See `roundtrip()`.
pub fn sync(conn: &mut Connection) -> u32 {
    let callback_id = conn.alloc_id();
    conn.request(DISPLAY_ID, wl_display::REQ_SYNC).object(callback_id);
    callback_id
}

/// wl_display.get_registry: asks the compositor to start announcing its globals (as wl_registry.global events).
pub fn get_registry(conn: &mut Connection) -> u32 {
    let registry_id = conn.alloc_id();
    conn.request(DISPLAY_ID, wl_display::REQ_GET_REGISTRY)
        .object(registry_id);
    registry_id
}

/// wl_registry.bind: turns a global (identified by the `name` from its announcement) into an object we can use.
/// The new_id arg here has no fixed interface in the XML, so it's sent as (interface string, version, id).
fn bind(conn: &mut Connection, registry_id: u32, global: &Global, version: u32) -> u32 {
    let new_id = conn.alloc_id();
    conn.request(registry_id, wl_registry::REQ_BIND)
        .uint(global.name)
        .string(&global.interface)
        .uint(version)
        .object(new_id);
    new_id
}

pub fn get_data_device(conn: &mut Connection, manager_id: u32, seat_id: u32) -> u32 {
    let device_id = conn.alloc_id();
    let request = conn.request(manager_id, ext_data_control_manager_v1::REQ_GET_DATA_DEVICE);
    request.object(device_id).object(seat_id);
    device_id
}

/// Asks the offer's owner to write the data for `mime_type` into `fd`'s pipe, then close it.
pub fn receive(conn: &mut Connection, offer_id: u32, mime_type: &str, fd: OwnedFd) {
    let request = conn.request(offer_id, ext_data_control_offer_v1::REQ_RECEIVE);
    request.string(mime_type).fd(fd);
}

pub fn destroy_offer(conn: &mut Connection, offer_id: u32) {
    conn.request(offer_id, ext_data_control_offer_v1::REQ_DESTROY);
}

// Launcher window helpers

pub fn create_surface(conn: &mut Connection, compositor_id: u32) -> u32 {
    let surface_id = conn.alloc_id();
    conn.request(compositor_id, wl_compositor::REQ_CREATE_SURFACE)
        .object(surface_id);
    surface_id
}

/// Creates a pool of shared memory from `fd` (the compositor maps it too). Buffers are carved out of the pool
pub fn create_shm_pool(conn: &mut Connection, shm_id: u32, fd: OwnedFd, size_bytes: i32) -> u32 {
    let pool_id = conn.alloc_id();
    let request = conn.request(shm_id, wl_shm::REQ_CREATE_POOL);
    request.object(pool_id).fd(fd).int(size_bytes);
    pool_id
}

/// Creates an ARGB8888 buffer of the given size, starting `offset` bytes into the pool
pub fn create_buffer(conn: &mut Connection, pool_id: u32, offset: i32, width: i32, height: i32, stride: i32) -> u32 {
    let buffer_id = conn.alloc_id();
    let request = conn.request(pool_id, wl_shm_pool::REQ_CREATE_BUFFER);
    request
        .object(buffer_id)
        .int(offset)
        .int(width)
        .int(height)
        .int(stride)
        .uint(wl_shm::FORMAT_ARGB8888);
    buffer_id
}

/// Note: Buffers made from the pool stay valid after this (the pool's memory lives until they're gone too)
pub fn destroy_shm_pool(conn: &mut Connection, pool_id: u32) {
    conn.request(pool_id, wl_shm_pool::REQ_DESTROY);
}

pub fn attach_buffer(conn: &mut Connection, surface_id: u32, buffer_id: u32) {
    conn.request(surface_id, wl_surface::REQ_ATTACH)
        .object(buffer_id)
        .int(0)
        .int(0);
}

pub fn damage_buffer(conn: &mut Connection, surface_id: u32, x: i32, y: i32, width: i32, height: i32) {
    let request = conn.request(surface_id, wl_surface::REQ_DAMAGE_BUFFER);
    request.int(x).int(y).int(width).int(height);
}

/// Asks for a wl_callback.done (on the returned id) once the compositor has shown this surface's next commit
pub fn request_frame_callback(conn: &mut Connection, surface_id: u32) -> u32 {
    let callback_id = conn.alloc_id();
    conn.request(surface_id, wl_surface::REQ_FRAME).object(callback_id);
    callback_id
}

pub fn commit(conn: &mut Connection, surface_id: u32) {
    conn.request(surface_id, wl_surface::REQ_COMMIT);
}

/// Makes `surface_id` a subsurface drawn on top of `parent_id` (in front of the subsurfaces made before it). It starts
/// out in sync mode: its commits only take effect together with the parent's next commit
pub fn get_subsurface(conn: &mut Connection, subcompositor_id: u32, surface_id: u32, parent_id: u32) -> u32 {
    let subsurface_id = conn.alloc_id();
    let request = conn.request(subcompositor_id, wl_subcompositor::REQ_GET_SUBSURFACE);
    request.object(subsurface_id).object(surface_id).object(parent_id);
    subsurface_id
}

/// Places a subsurface's top-left corner at (x, y) in its parent (applied with the parent's next commit)
pub fn set_subsurface_position(conn: &mut Connection, subsurface_id: u32, x: i32, y: i32) {
    conn.request(subsurface_id, wl_subsurface::REQ_SET_POSITION)
        .int(x)
        .int(y);
}

/// Makes the surface ignore the pointer entirely (applied with its next commit), so input goes to what's behind it
pub fn set_empty_input_region(conn: &mut Connection, compositor_id: u32, surface_id: u32) {
    // Note: A region with nothing added to it is empty. The surface keeps its own copy once it's set, so the region
    // can be destroyed straight away
    let region_id = conn.alloc_id();
    conn.request(compositor_id, wl_compositor::REQ_CREATE_REGION)
        .object(region_id);
    conn.request(surface_id, wl_surface::REQ_SET_INPUT_REGION)
        .object(region_id);
    conn.request(region_id, wl_region::REQ_DESTROY);
}

/// Promises the compositor that the surface's pixels inside `opaque_rect` are always fully opaque (applied with its
/// next commit), so it can skip blending there and skip drawing whatever is hidden underneath
/// Note: This is only a promise, it isn't checked. Translucent pixels inside the rect would show up as artifacts
pub fn set_opaque_region(conn: &mut Connection, compositor_id: u32, surface_id: u32, opaque_rect: Rect) {
    let region_id = conn.alloc_id();
    conn.request(compositor_id, wl_compositor::REQ_CREATE_REGION)
        .object(region_id);
    conn.request(region_id, wl_region::REQ_ADD)
        .int(opaque_rect.x)
        .int(opaque_rect.y)
        .int(opaque_rect.w)
        .int(opaque_rect.h);
    conn.request(surface_id, wl_surface::REQ_SET_OPAQUE_REGION)
        .object(region_id);
    conn.request(region_id, wl_region::REQ_DESTROY);
}

pub fn get_pointer(conn: &mut Connection, seat_id: u32) -> u32 {
    let pointer_id = conn.alloc_id();
    conn.request(seat_id, wl_seat::REQ_GET_POINTER).object(pointer_id);
    pointer_id
}

pub fn get_keyboard(conn: &mut Connection, seat_id: u32) -> u32 {
    let keyboard_id = conn.alloc_id();
    conn.request(seat_id, wl_seat::REQ_GET_KEYBOARD).object(keyboard_id);
    keyboard_id
}

/// Gives `surface` the role of an overlay layer. Which output (monitor) it shows on is left up to the compositor
pub fn get_overlay_layer_surface(conn: &mut Connection, layer_shell_id: u32, surface_id: u32, namespace: &str) -> u32 {
    let layer_surface_id = conn.alloc_id();
    let request = conn.request(layer_shell_id, zwlr_layer_shell_v1::REQ_GET_LAYER_SURFACE);
    request
        .object(layer_surface_id)
        .object(surface_id)
        .object(0) // No specific output
        .uint(zwlr_layer_shell_v1::LAYER_OVERLAY)
        .string(namespace);
    layer_surface_id
}

pub fn set_layer_surface_size(conn: &mut Connection, layer_surface_id: u32, width: u32, height: u32) {
    let request = conn.request(layer_surface_id, zwlr_layer_surface_v1::REQ_SET_SIZE);
    request.uint(width).uint(height);
}

/// Takes keyboard focus only when the user clicks/the compositor decides (rather than grabbing it exclusively)
pub fn set_keyboard_on_demand(conn: &mut Connection, layer_surface_id: u32) {
    let request = conn.request(layer_surface_id, zwlr_layer_surface_v1::REQ_SET_KEYBOARD_INTERACTIVITY);
    request.uint(zwlr_layer_surface_v1::KEYBOARD_INTERACTIVITY_ON_DEMAND);
}

/// Asks the compositor for an activation token on behalf of `surface_id`, which we got permission for through the input
/// event with `serial` on `seat_id`. The token arrives as `xdg_activation_token_v1.done` (on the returned id)
pub fn request_activation_token(
    conn: &mut Connection,
    activation_id: u32,
    serial: u32,
    seat_id: u32,
    app_id: &str,
    surface_id: u32,
) -> u32 {
    let token_id = conn.alloc_id();
    conn.request(activation_id, xdg_activation_v1::REQ_GET_ACTIVATION_TOKEN)
        .object(token_id);
    conn.request(token_id, xdg_activation_token_v1::REQ_SET_SERIAL)
        .uint(serial)
        .object(seat_id);
    conn.request(token_id, xdg_activation_token_v1::REQ_SET_APP_ID)
        .string(app_id);
    conn.request(token_id, xdg_activation_token_v1::REQ_SET_SURFACE)
        .object(surface_id);
    conn.request(token_id, xdg_activation_token_v1::REQ_COMMIT);
    token_id
}

pub fn destroy_activation_token(conn: &mut Connection, token_id: u32) {
    conn.request(token_id, xdg_activation_token_v1::REQ_DESTROY);
}

pub fn ack_configure(conn: &mut Connection, layer_surface_id: u32, serial: u32) {
    conn.request(layer_surface_id, zwlr_layer_surface_v1::REQ_ACK_CONFIGURE)
        .uint(serial);
}

// Event helpers

/// A wl_registry.global announcement. This is "something the compositor offers", e.g. wl_seat, wl_shm, ...
pub struct Global {
    pub name: u32, // Numeric id for bind(), not related to object ids
    pub interface: String,
    pub version: u32, // Highest version the compositor supports
}

impl Global {
    /// Decodes a wl_registry.global event (the caller checked it's one).
    fn from_event(event: &mut Event) -> Self {
        Self {
            name: event.read_uint(),
            interface: event.read_string().to_owned(),
            version: event.read_uint(),
        }
    }
}

/// Everything the compositor announced it offers, plus the registry that binding goes through
pub struct Globals {
    registry_id: u32,
    all: Vec<Global>,
}

/// Why a global couldn't be bound
pub enum BindError {
    Missing,
    TooOld { found: u32, needed: u32 },
}

impl fmt::Display for BindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => write!(f, "not supported by the compositor"),
            Self::TooOld { found, needed } => write!(f, "too old (v{found}, need v{needed})"),
        }
    }
}

impl Globals {
    /// Binds the (first) global with this interface name, at the newest version in `(min, max)` that it supports.
    /// Binding only queues the request, so use the returned id freely (it's sent with the next flush)
    pub fn bind(&self, conn: &mut Connection, interface: &str, (min, max): (u32, u32)) -> Result<u32, BindError> {
        let global = self
            .all
            .iter()
            .find(|global| global.interface == interface)
            .ok_or(BindError::Missing)?;
        if global.version < min {
            return Err(BindError::TooOld { found: global.version, needed: min });
        }
        Ok(bind(conn, self.registry_id, global, global.version.min(max)))
    }
}

/// One roundtrip to learn which globals the compositor offers. Fails with `TimedOut` past `deadline`
pub fn discover_globals(conn: &mut Connection, deadline: Instant) -> io::Result<Globals> {
    let registry_id = get_registry(conn);
    let mut all = Vec::new();
    roundtrip(conn, deadline, |_, mut event| {
        if event.is(registry_id, wl_registry::EVT_GLOBAL) {
            all.push(Global::from_event(&mut event));
        }
    })?;
    Ok(Globals { registry_id, all })
}

/// Sends a wl_display.sync and then handles every event that comes in (calling `on_event`) until the
/// compositor's wl_callback.done arrives. Afterwards, we know the compositor has answered everything we sent before.
/// Fails with `TimedOut` if that takes past `deadline`.
pub fn roundtrip(
    conn: &mut Connection,
    deadline: Instant,
    mut on_event: impl FnMut(&mut Connection, Event),
) -> io::Result<()> {
    let callback_id = sync(conn);
    conn.flush()?;

    loop {
        // Events may already be buffered (from an earlier fill), so look before waiting on the socket
        while let Some(event) = conn.next_event()? {
            if event.is(callback_id, wl_callback::EVT_DONE) {
                return Ok(());
            }
            on_event(conn, event);
        }
        if !wait_readable(conn.get_fd(), Some(deadline))? {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "compositor didn't answer in time",
            ));
        }
        conn.fill()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::io::read;
    use rustix::net::{self, AddressFamily, SocketFlags, SocketType};
    use std::time::Duration;

    /// A client connection, plus a second connection playing the compositor on the other end
    fn client_and_server() -> (Connection, Connection) {
        let (a, b) = net::socketpair(AddressFamily::UNIX, SocketType::STREAM, SocketFlags::CLOEXEC, None).unwrap();
        (Connection::from_socket(a), Connection::from_socket(b))
    }

    #[test]
    fn bind_sends_interface_version_and_new_id() {
        let (mut client, server) = client_and_server();
        let registry_id = get_registry(&mut client);
        assert_eq!(registry_id, 2);

        let global = Global { name: 5, interface: "wl_seat".into(), version: 7 };
        let seat_id = bind(&mut client, registry_id, &global, 4);
        assert_eq!(seat_id, 3);
        client.flush().unwrap();

        let mut buf = [0u8; 128];
        let len = read(server.get_fd(), &mut buf).unwrap();

        // get_registry: header (8) + new_id (4) = 12 bytes, then bind: 8 + 4 + (4 + 8) + 4 + 4 = 32 bytes
        assert_eq!(len, 12 + 32);
        let word = |index: usize| u32::from_ne_bytes(buf[index * 4..index * 4 + 4].try_into().unwrap());
        assert_eq!((word(0), word(1), word(2)), (1, (12 << 16) | 1, 2)); // wl_display.get_registry(2)
        assert_eq!((word(3), word(4)), (2, (32 << 16))); // wl_registry.bind on object 2 (opcode 0)
        assert_eq!((word(5), word(6)), (5, 8)); // name 5, string length 8 ("wl_seat" + NUL)
        assert_eq!(&buf[28..36], b"wl_seat\0");
        assert_eq!((word(9), word(10)), (4, 3)); // version 4, new id 3
    }

    #[test]
    fn window_requests_encode_their_arguments_in_order() {
        let (mut client, mut server) = client_and_server();
        let (_pipe_reader, pipe_writer) = io::pipe().unwrap(); // Any fd will do, standing in for the shm memfd

        let pool_id = create_shm_pool(&mut client, 10, OwnedFd::from(pipe_writer), 4096);
        let buffer_id = create_buffer(&mut client, pool_id, 512, 64, 32, 256);
        let layer_surface_id = get_overlay_layer_surface(&mut client, 11, 12, "test-name");
        client.flush().unwrap();
        server.fill().unwrap();

        // wl_shm.create_pool(id, fd, size): the fd travels out-of-band, so only the id and size are in the body
        let mut event = server.next_event().unwrap().unwrap();
        assert_eq!((event.object_id, event.opcode), (10, wl_shm::REQ_CREATE_POOL));
        assert_eq!((event.read_uint(), event.read_int()), (pool_id, 4096));
        assert!(server.take_fd().is_some());

        let mut event = server.next_event().unwrap().unwrap();
        assert_eq!(
            (event.object_id, event.opcode),
            (pool_id, wl_shm_pool::REQ_CREATE_BUFFER)
        );
        let args = [(); 6].map(|_| event.read_uint());
        assert_eq!(args, [buffer_id, 512, 64, 32, 256, wl_shm::FORMAT_ARGB8888]);

        // zwlr_layer_shell_v1.get_layer_surface(id, surface, output, layer, namespace)
        let mut event = server.next_event().unwrap().unwrap();
        assert_eq!(
            (event.object_id, event.opcode),
            (11, zwlr_layer_shell_v1::REQ_GET_LAYER_SURFACE)
        );
        let args = [(); 4].map(|_| event.read_uint());
        assert_eq!(args, [layer_surface_id, 12, 0, zwlr_layer_shell_v1::LAYER_OVERLAY]);
        assert_eq!(event.read_string(), "test-name");
    }

    #[test]
    fn roundtrip_hands_over_events_until_done() {
        let (mut client, mut server) = client_and_server();
        let registry_id = get_registry(&mut client); // 2. The roundtrip's callback will be 3

        // The compositor's replies, queued up front: one global, then the sync's done
        server
            .request(registry_id, wl_registry::EVT_GLOBAL)
            .uint(1)
            .string("wl_seat")
            .uint(7);
        server.request(3, wl_callback::EVT_DONE).uint(0);
        server.flush().unwrap();

        let mut globals = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(1);
        roundtrip(&mut client, deadline, |_, mut event| {
            assert_eq!(event.opcode, wl_registry::EVT_GLOBAL);
            globals.push(Global::from_event(&mut event));
        })
        .unwrap();

        assert_eq!(globals.len(), 1);
        assert_eq!(
            (globals[0].name, globals[0].interface.as_str(), globals[0].version),
            (1, "wl_seat", 7)
        );
    }

    #[test]
    fn roundtrip_times_out_if_compositor_is_silent() {
        let (mut client, _server) = client_and_server();
        let deadline = Instant::now() + Duration::from_millis(20);
        let err = roundtrip(&mut client, deadline, |_, _| {}).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    }
}
