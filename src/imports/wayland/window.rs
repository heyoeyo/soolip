//! The Wayland side of the launcher's window, built on our own connection.rs/protocol.rs layers: the connection to the
//! compositor, the surface, the layer-shell role that gives it a place on screen, the shm buffer that's shown on it,
//! and the seat's keyboard.
//!
//! Startup is one roundtrip to learn which globals the compositor offers, then every request we need is sent at once
//! (bind, create surface, create buffer, ...). The first `configure` event arrives later through `next_event()`.
//! Raw events are turned into `WaylandEvent`s here, so the rest of the app never sees object ids or opcodes.

#![allow(dead_code)] // Remove once main.rs uses this instead of wl_window.rs

use std::io;
use std::os::fd::{BorrowedFd, OwnedFd};
use std::time::{Duration, Instant};

use memmap2::MmapMut;
use rustix::fs::{MemfdFlags, ftruncate, memfd_create};

use crate::imports;
use imports::layout::Rect;
use imports::system_access::show_notification;
use imports::wayland::connection::{Connection, Event};
use imports::wayland::protocol::{
    self, Global, wl_callback, wl_compositor, wl_keyboard, wl_registry, wl_seat, wl_shm, zwlr_layer_shell_v1,
    zwlr_layer_surface_v1,
};

const NO_LAYER_SHELL_MSG: &str = "Cannot open launcher! Compositor doesn't support wlr-layer-shell";
const SETUP_TIMEOUT: Duration = Duration::from_secs(1); // For the compositor to list its globals

// Versions to bind. The minimums are what the requests we send need, the maximums are the newest ones we know about
// (e.g. a seat newer than v5 would also send `repeated` key events, which we don't want to deal with)
const COMPOSITOR_VERSIONS: (u32, u32) = (4, 4); // damage_buffer needs v4
const SHM_VERSIONS: (u32, u32) = (1, 1);
const SEAT_VERSIONS: (u32, u32) = (4, 5); // The keyboard's repeat_info needs v4
const LAYER_SHELL_VERSIONS: (u32, u32) = (4, 4); // on_demand keyboard interactivity needs v4

/// What the app needs to react to. Everything else the compositor sends is dealt with (or ignored) inside the window
pub enum WaylandEvent {
    Configure, // The layer surface was configured (and the window has acked it)
    FrameDone, // The compositor showed the frame we committed
    Closed,    // The compositor wants the window gone
    FocusIn,
    FocusOut,
    Keymap {
        format: u32,
        fd: OwnedFd,
        size: u32,
    },
    KeyPressed(u32),
    KeyReleased(u32),
    Modifiers {
        depressed: u32,
        latched: u32,
        locked: u32,
        group: u32,
    },
    RepeatInfo {
        rate: i32,
        delay: i32,
    },
}

pub struct WaylandWindow {
    conn: Connection,
    surface_id: u32,
    buffer_id: u32,
    layer_surface_id: u32,
    seat_id: u32,
    keyboard_id: u32,       // 0 until the seat reports that it has a keyboard
    frame_callback_id: u32, // 0 unless a frame is pending (from `present()` until the compositor's frame callback)
    /// Set once the first `configure` is acked; before that, attaching a buffer is a protocol error.
    configured: bool,
}

impl WaylandWindow {
    /// Connects, creates the surface, gives it its layer-shell role and allocates its buffer.
    /// Also returns the buffer's pixel memory to draw into. Exits if the compositor lacks what we need (e.g.
    /// layer-shell), since there's nothing the launcher can do without it.
    pub fn new(size: (i32, i32)) -> (Self, MmapMut) {
        let mut conn = Connection::connect().unwrap_or_else(|err| exit_with_error(&format!("Can't connect: {err}")));
        if imports::config::debug::PRINT_WAYLAND_MSGS {
            println!("Connected to Wayland server!");
        }

        let globals = find_globals(&mut conn);
        let compositor_id = bind_global(&mut conn, &globals, wl_compositor::NAME, COMPOSITOR_VERSIONS);
        let shm_id = bind_global(&mut conn, &globals, wl_shm::NAME, SHM_VERSIONS);
        // Note: Binding the seat is what makes the compositor send its capabilities (and so lets us get the keyboard)
        let seat_id = bind_global(&mut conn, &globals, wl_seat::NAME, SEAT_VERSIONS);
        let layer_shell_id = bind_global(&mut conn, &globals, zwlr_layer_shell_v1::NAME, LAYER_SHELL_VERSIONS);

        let surface_id = protocol::create_surface(&mut conn, compositor_id);
        let layer_surface_id = protocol::get_overlay_layer_surface(&mut conn, layer_shell_id, surface_id, "launcher");
        protocol::set_layer_surface_size(&mut conn, layer_surface_id, size.0 as u32, size.1 as u32);
        protocol::set_keyboard_on_demand(&mut conn, layer_surface_id);
        protocol::commit(&mut conn, surface_id);

        let (buffer_id, pixels) = create_buffer(&mut conn, shm_id, size);
        if let Err(err) = conn.flush() {
            exit_with_error(&format!("Can't send to the compositor: {err}"));
        }

        let window = Self {
            conn,
            surface_id,
            buffer_id,
            layer_surface_id,
            seat_id,
            keyboard_id: 0,
            frame_callback_id: 0,
            configured: false,
        };
        (window, pixels)
    }

    // -----------------------------------------------------------------------------------------------------------------
    // Used by the event loop

    /// The connection's socket, for polling. Readable means call `fill()`
    pub fn get_fd(&self) -> BorrowedFd<'_> {
        self.conn.get_fd()
    }

    /// Reads whatever the compositor has sent. Errors if the connection is gone
    pub fn fill(&mut self) -> io::Result<()> {
        self.conn.fill()
    }

    /// Sends our queued requests. The loop must call this after handling events, since handling can queue requests
    /// (e.g. acking a configure). Note: `present()` flushes by itself
    pub fn flush(&mut self) -> io::Result<()> {
        self.conn.flush()
    }

    /// The next event worth reacting to from what's been read (see `fill()`). Errors on a protocol error
    pub fn next_event(&mut self) -> io::Result<Option<WaylandEvent>> {
        while let Some(event) = self.conn.next_event()? {
            if let Some(app_event) = self.translate(event) {
                return Ok(Some(app_event));
            }
        }
        Ok(None)
    }

    /// Does the protocol-level bookkeeping for an event, and returns it as an app-level event (if there is one)
    fn translate(&mut self, mut event: Event) -> Option<WaylandEvent> {
        // Note: Unset ids (0) never match, since real object ids start at 1
        if event.object_id == self.layer_surface_id {
            match event.opcode {
                zwlr_layer_surface_v1::EVT_CONFIGURE => {
                    let (serial, width, height) = (event.read_uint(), event.read_uint(), event.read_uint());
                    if imports::config::debug::PRINT_WAYLAND_MSGS {
                        println!("layer_surface configure received ({width}x{height}), acking");
                    }
                    protocol::ack_configure(&mut self.conn, self.layer_surface_id, serial);
                    Some(WaylandEvent::Configure)
                }
                zwlr_layer_surface_v1::EVT_CLOSED => Some(WaylandEvent::Closed),
                _ => None,
            }
        } else if event.object_id == self.frame_callback_id {
            (event.opcode == wl_callback::EVT_DONE).then_some(WaylandEvent::FrameDone)
        } else if event.object_id == self.keyboard_id {
            self.translate_keyboard_event(event)
        } else if event.object_id == self.seat_id && event.opcode == wl_seat::EVT_CAPABILITIES {
            let has_keyboard = event.read_uint() & wl_seat::CAPABILITY_KEYBOARD != 0;
            if has_keyboard && self.keyboard_id == 0 {
                if imports::config::debug::PRINT_WAYLAND_MSGS {
                    println!("Seat has a keyboard, binding it");
                }
                self.keyboard_id = protocol::get_keyboard(&mut self.conn, self.seat_id);
            }
            None
        } else {
            None
        }
    }

    fn translate_keyboard_event(&mut self, mut event: Event) -> Option<WaylandEvent> {
        match event.opcode {
            wl_keyboard::EVT_KEYMAP => {
                let format = event.read_uint();
                let size = event.read_uint();
                // Note: The fd isn't part of the message body, it arrived alongside it
                let fd = self.conn.take_fd()?;
                Some(WaylandEvent::Keymap { format, fd, size })
            }
            wl_keyboard::EVT_ENTER => Some(WaylandEvent::FocusIn),
            wl_keyboard::EVT_LEAVE => Some(WaylandEvent::FocusOut),
            wl_keyboard::EVT_KEY => {
                let (_serial, _time, key, state) = (
                    event.read_uint(),
                    event.read_uint(),
                    event.read_uint(),
                    event.read_uint(),
                );
                match state {
                    wl_keyboard::KEY_STATE_PRESSED => Some(WaylandEvent::KeyPressed(key)),
                    wl_keyboard::KEY_STATE_RELEASED => Some(WaylandEvent::KeyReleased(key)),
                    _ => None,
                }
            }
            wl_keyboard::EVT_MODIFIERS => {
                let _serial = event.read_uint();
                Some(WaylandEvent::Modifiers {
                    depressed: event.read_uint(),
                    latched: event.read_uint(),
                    locked: event.read_uint(),
                    group: event.read_uint(),
                })
            }
            wl_keyboard::EVT_REPEAT_INFO => {
                Some(WaylandEvent::RepeatInfo { rate: event.read_int(), delay: event.read_int() })
            }
            _ => None,
        }
    }

    // -----------------------------------------------------------------------------------------------------------------
    // Used by the app

    /// Records an acked `configure`. Returns true only for the first one, which is
    /// the cue to draw the first frame.
    pub fn on_configure(&mut self) -> bool {
        !std::mem::replace(&mut self.configured, true)
    }

    /// Records that the compositor presented the previous frame.
    pub fn on_frame_done(&mut self) {
        self.frame_callback_id = 0;
    }

    /// True if a frame can be shown right now: the surface is configured and the
    /// previous frame has been presented.
    pub fn can_present(&self) -> bool {
        self.configured && self.frame_callback_id == 0
    }

    /// Shows the buffer's current contents. Must not be called before the first
    /// `configure` has been acked. `damage_rects` are the parts of the buffer that changed since the last present
    /// Note: Anything changed but missing from the damage may not update on screen
    pub fn present(&mut self, damage_rects: &[Rect]) {
        // The frame request takes effect with the commit below, so it must come first.
        self.frame_callback_id = protocol::request_frame_callback(&mut self.conn, self.surface_id);
        protocol::attach_buffer(&mut self.conn, self.surface_id, self.buffer_id);
        for rect in damage_rects {
            protocol::damage_buffer(&mut self.conn, self.surface_id, rect.x, rect.y, rect.w, rect.h);
        }
        protocol::commit(&mut self.conn, self.surface_id);
        if let Err(err) = self.conn.flush() {
            exit_with_error(&format!("Can't send to the compositor: {err}"));
        }

        if imports::config::debug::EXIT_AFTER_FIRST_FRAME_COMMIT {
            std::process::exit(0);
        }
    }
}

/// Everything the compositor announced it offers, plus the registry that binding goes through
struct Globals {
    registry_id: u32,
    all: Vec<Global>,
}

/// One roundtrip to learn which globals the compositor offers
fn find_globals(conn: &mut Connection) -> Globals {
    let registry_id = protocol::get_registry(conn);
    let mut globals = Globals { registry_id, all: Vec::new() };
    let deadline = Instant::now() + SETUP_TIMEOUT;
    let result = protocol::roundtrip(conn, deadline, |_, mut event| {
        if event.object_id == registry_id && event.opcode == wl_registry::EVT_GLOBAL {
            globals.all.push(Global::from_event(&mut event));
        }
    });
    if let Err(err) = result {
        exit_with_error(&format!("Can't get the compositor's globals: {err}"));
    }
    globals
}

/// Binds the (first) global with this interface name, at the newest version in `(min, max)` that it supports.
/// Exits if the compositor doesn't have it or only has a version that's too old
fn bind_global(conn: &mut Connection, globals: &Globals, interface: &str, (min, max): (u32, u32)) -> u32 {
    let Some(global) = globals.all.iter().find(|global| global.interface == interface) else {
        let msg = if interface == zwlr_layer_shell_v1::NAME {
            NO_LAYER_SHELL_MSG.to_string()
        } else {
            format!("Compositor doesn't support {interface}")
        };
        exit_with_error(&msg);
    };
    if global.version < min {
        exit_with_error(&format!(
            "Compositor's {interface} is too old (v{}, need v{min})",
            global.version
        ));
    }
    protocol::bind(conn, globals.registry_id, global, global.version.min(max))
}

/// Allocates a single shm-backed buffer for the lifetime of the app, mmap'd for
/// direct pixel writes so redrawing doesn't require recreating the buffer each time.
fn create_buffer(conn: &mut Connection, shm_id: u32, buffer_wh: (i32, i32)) -> (u32, MmapMut) {
    let (buf_w, buf_h) = buffer_wh;
    let stride = buf_w * 4;
    let size = stride * buf_h;

    // Anonymous in-memory file (no path on disk)
    let shm_fd = memfd_create("loip-shm", MemfdFlags::CLOEXEC).expect("Failed to create shm memfd");
    ftruncate(&shm_fd, size as u64).expect("Failed to size shm memfd");
    let pixels = unsafe { MmapMut::map_mut(&shm_fd) }.expect("Failed to mmap shm memfd");

    // Note: Sending the fd closes our copy, but the memory stays (we have it mapped, and the compositor maps it too)
    let pool_id = protocol::create_shm_pool(conn, shm_id, shm_fd, size);
    let buffer_id = protocol::create_buffer(conn, pool_id, buf_w, buf_h, stride);
    protocol::destroy_shm_pool(conn, pool_id);

    (buffer_id, pixels)
}

/// Reports a problem that stops the launcher from opening (on stderr and as a desktop notification, in case we weren't
/// started from a terminal) and exits
fn exit_with_error(msg: &str) -> ! {
    eprintln!("{msg}");
    show_notification("Launcher error", msg, 5000);
    std::process::exit(1);
}
