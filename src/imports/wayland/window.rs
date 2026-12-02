//! The Wayland side of the launcher's window, built on our own connection.rs/protocol.rs layers: the connection to the
//! compositor, the surface, the layer-shell role that gives it a place on screen, the shm buffer that's shown on it,
//! and the seat's keyboard.
//!
//! Startup is one roundtrip to learn which globals the compositor offers, then every request we need is sent at once
//! (bind, create surface, create buffer, ...). The first `configure` event arrives later through `next_event()`.
//! Raw events are turned into `WaylandEvent`s here, so the rest of the app never sees object ids or opcodes.

use std::io;
use std::os::fd::{BorrowedFd, OwnedFd};
use std::time::{Duration, Instant};

use rustix::fs::{MemfdFlags, ftruncate, memfd_create};

use crate::imports;
use imports::config::{debug, shared as sconf};
use imports::layout::Rect;
use imports::pixel_buffer::{self, PixelBuffer};
use imports::system_access::show_notification;
use imports::wayland::connection::{Connection, Event};
use imports::wayland::protocol::{
    self, BindError, Globals, wl_callback, wl_compositor, wl_keyboard, wl_pointer, wl_seat, wl_shm, wl_subcompositor,
    zwlr_layer_shell_v1, zwlr_layer_surface_v1,
};

const NO_LAYER_SHELL_MSG: &str = "Cannot open launcher! Compositor doesn't support wlr-layer-shell";
const SETUP_TIMEOUT: Duration = Duration::from_secs(1); // For the compositor to list its globals

// Versions to bind. The minimums are what the requests we send need, the maximums are the newest ones we know about
// (e.g. a seat newer than v5 would also send `repeated` key events, which we don't want to deal with)
const COMPOSITOR_VERSIONS: (u32, u32) = (4, 4); // damage_buffer needs v4
const SHM_VERSIONS: (u32, u32) = (1, 1);
const SUBCOMPOSITOR_VERSIONS: (u32, u32) = (1, 1);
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
    PointerMoved {
        pos: (i32, i32),
    },
    PointerLeave,
    PointerScroll {
        rows: i32,       // Mouse wheel scrolled enough to move this many rows (negative is up)
        pos: (i32, i32), // Where the pointer was, in buffer pixels
    },
    PointerReleased {
        button: u32,     // A Linux evdev code, see `wl_pointer::BTN_LEFT`
        pos: (i32, i32), // In buffer pixels, relative to the window's top-left corner
    },
}

/// The window is three layers: the background is the layer-shell surface itself (the whole window, redrawn rarely), the
/// selection highlight is a small subsurface above it that's moved (never redrawn) to follow the selected row, and the
/// overlay (everything inside the border that changes) is a subsurface on top of both, covering just the `overlay`
/// part of the window. The subsurfaces are sync, so their updates show up together with the background's commit
pub struct WaylandWindow {
    conn: Connection,
    surface_id: u32, // The background (the layer surface's wl_surface)
    buffer_id: u32,  // The background's buffer
    highlight_surface_id: u32,
    highlight_subsurface_id: u32,
    highlight_buffer_id: u32,
    highlight_xy: Option<(i32, i32)>, // Where the highlight is shown in the window (None if hidden)
    overlay_surface_id: u32,          // The overlay subsurface
    overlay_buffer_id: u32,
    overlay_origin_xy: (i32, i32), // Where the overlay layer sits in the window (and so how its damage is shifted)
    layer_surface_id: u32,
    seat_id: u32,
    keyboard_id: u32,        // 0 until the seat reports that it has a keyboard
    pointer_id: u32,         // 0 until the seat reports that it has a pointer (mouse)
    pointer_pos: (i32, i32), // Last known pointer position, in buffer pixels
    scroll_rows: f32,        // Fractional rows scrolled but not yet applied
    frame_callback_id: u32,  // 0 unless a frame is pending (from `present()` until the compositor's frame callback)
    /// Set once the first `configure` is acked; before that, attaching a buffer is a protocol error.
    configured: bool,
}

impl WaylandWindow {
    /// Connects, creates the surface, gives it its layer-shell role and allocates its buffers, for a window of `size`
    /// whose overlay layer covers `overlay` (in window coordinates) and whose highlight is `highlight_wh` big.
    /// Also returns the pixel memory to draw into: the background's, the overlay's (transparent until drawn on) and the
    /// highlight's (which only needs drawing once). Exits if the compositor lacks what we need (e.g. layer-shell),
    /// since there's nothing the launcher can do without it.
    pub fn new(
        size: (i32, i32),
        overlay: Rect,
        highlight_wh: (i32, i32),
    ) -> (Self, PixelBuffer, PixelBuffer, PixelBuffer) {
        let mut conn = Connection::connect().unwrap_or_else(|err| exit_with_error(&format!("Can't connect: {err}")));
        wayland_log!("Connected to Wayland server!");

        let globals = protocol::discover_globals(&mut conn, Instant::now() + SETUP_TIMEOUT)
            .unwrap_or_else(|err| exit_with_error(&format!("Can't get the compositor's globals: {err}")));
        let compositor_id = bind_global(&mut conn, &globals, wl_compositor::NAME, COMPOSITOR_VERSIONS);
        let shm_id = bind_global(&mut conn, &globals, wl_shm::NAME, SHM_VERSIONS);
        let subcompositor_id = bind_global(&mut conn, &globals, wl_subcompositor::NAME, SUBCOMPOSITOR_VERSIONS);
        // Note: Binding the seat is what makes the compositor send its capabilities (and so lets us get the keyboard)
        let seat_id = bind_global(&mut conn, &globals, wl_seat::NAME, SEAT_VERSIONS);
        let layer_shell_id = bind_global(&mut conn, &globals, zwlr_layer_shell_v1::NAME, LAYER_SHELL_VERSIONS);

        let surface_id = protocol::create_surface(&mut conn, compositor_id);
        let layer_surface_id = protocol::get_overlay_layer_surface(&mut conn, layer_shell_id, surface_id, "launcher");
        protocol::set_layer_surface_size(&mut conn, layer_surface_id, size.0 as u32, size.1 as u32);
        protocol::set_keyboard_on_demand(&mut conn, layer_surface_id);

        // The highlight: a subsurface that ignores the pointer (so the background surface keeps getting all pointer
        // events, in window coordinates). It starts out hidden (no buffer). Note: A new subsurface goes on top of the
        // earlier ones, so this is made before the overlay
        let highlight_surface_id = protocol::create_surface(&mut conn, compositor_id);
        let highlight_subsurface_id =
            protocol::get_subsurface(&mut conn, subcompositor_id, highlight_surface_id, surface_id);
        protocol::set_empty_input_region(&mut conn, compositor_id, highlight_surface_id);

        // The overlay layer: a subsurface that's placed over the inside of the window, likewise ignoring the pointer
        let overlay_surface_id = protocol::create_surface(&mut conn, compositor_id);
        let subsurface_id = protocol::get_subsurface(&mut conn, subcompositor_id, overlay_surface_id, surface_id);
        protocol::set_subsurface_position(&mut conn, subsurface_id, overlay.x, overlay.y);
        protocol::set_empty_input_region(&mut conn, compositor_id, overlay_surface_id);
        protocol::commit(&mut conn, surface_id);

        let buffers = create_buffers(&mut conn, shm_id, size, overlay, highlight_wh);
        if let Err(err) = conn.flush() {
            exit_with_error(&format!("Can't send to the compositor: {err}"));
        }

        let window = Self {
            conn,
            surface_id,
            buffer_id: buffers.bg_buffer_id,
            highlight_surface_id,
            highlight_subsurface_id,
            highlight_buffer_id: buffers.highlight_buffer_id,
            highlight_xy: None,
            overlay_surface_id,
            overlay_buffer_id: buffers.overlay_buffer_id,
            overlay_origin_xy: (overlay.x, overlay.y),
            layer_surface_id,
            seat_id,
            keyboard_id: 0,
            pointer_id: 0,
            pointer_pos: (0, 0),
            scroll_rows: 0.0,
            frame_callback_id: 0,
            configured: false,
        };
        (
            window,
            buffers.bg_pixels,
            buffers.overlay_pixels,
            buffers.highlight_pixels,
        )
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
                    wayland_log!("layer_surface configure received ({width}x{height}), acking");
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
        } else if event.object_id == self.pointer_id {
            self.translate_pointer_event(event)
        } else if event.is(self.seat_id, wl_seat::EVT_CAPABILITIES) {
            let capabilities = event.read_uint();
            if capabilities & wl_seat::CAPABILITY_KEYBOARD != 0 && self.keyboard_id == 0 {
                wayland_log!("Seat has a keyboard, binding it");
                self.keyboard_id = protocol::get_keyboard(&mut self.conn, self.seat_id);
            }
            if capabilities & wl_seat::CAPABILITY_POINTER != 0 && self.pointer_id == 0 {
                wayland_log!("Seat has a pointer, binding it");
                self.pointer_id = protocol::get_pointer(&mut self.conn, self.seat_id);
            }
            None
        } else {
            None
        }
    }

    fn translate_pointer_event(&mut self, mut event: Event) -> Option<WaylandEvent> {
        // Wayland's fixed-point numbers have 8 fractional bits, so this turns a raw scroll value straight into rows
        // -> The extra factor of 10.0 is for scaling the user-facing speed factor (to make the numbers nicer)
        const FIXED_POINT_TO_ROWS: f32 = sconf::SCROLLWHEEL_SPEED_FACTOR / (256.0 * 10.0);

        match event.opcode {
            // Note: Positions are fixed-point, and the shift drops the fractional bits
            // Entering only remembers the position (no event), so a window that opens under a resting mouse doesn't
            // grab the selection from the keyboard. Only real movement counts as hovering
            wl_pointer::EVT_ENTER => {
                let (_serial, _surface) = (event.read_uint(), event.read_object());
                self.pointer_pos = (event.read_int() >> 8, event.read_int() >> 8);
                None
            }
            wl_pointer::EVT_LEAVE => Some(WaylandEvent::PointerLeave),
            wl_pointer::EVT_MOTION => {
                let _time = event.read_uint();
                self.pointer_pos = (event.read_int() >> 8, event.read_int() >> 8);
                if debug::PRINT_MOUSE_XY_EVENTS {
                    println!("MOUSE XY: {:?}", self.pointer_pos);
                }
                Some(WaylandEvent::PointerMoved { pos: self.pointer_pos })
            }
            wl_pointer::EVT_BUTTON => {
                let (_serial, _time, button, state) = (
                    event.read_uint(),
                    event.read_uint(),
                    event.read_uint(),
                    event.read_uint(),
                );
                // Note: While a button is held, the pointer keeps reporting positions even outside our window
                (state == wl_pointer::BUTTON_STATE_RELEASED)
                    .then_some(WaylandEvent::PointerReleased { button, pos: self.pointer_pos })
            }
            wl_pointer::EVT_AXIS => {
                let (_time, axis, fixed_value) = (event.read_uint(), event.read_uint(), event.read_int());
                if axis != wl_pointer::AXIS_VERTICAL_SCROLL {
                    return None;
                }

                // Note: Wheels send big steps and touchpads send many small ones, so both are summed up until they
                // add up to whole rows. A leftover from the other direction is dropped so reversing responds at once
                let scrolled_rows = fixed_value as f32 * FIXED_POINT_TO_ROWS;
                if scrolled_rows * self.scroll_rows < 0.0 {
                    self.scroll_rows = 0.0;
                }
                self.scroll_rows += scrolled_rows;
                let whole_rows = self.scroll_rows.trunc();
                self.scroll_rows -= whole_rows; // Keep the fractional part for the next event
                (whole_rows != 0.0)
                    .then_some(WaylandEvent::PointerScroll { rows: whole_rows as i32, pos: self.pointer_pos })
            }
            _ => None,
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
                let (rate, delay) = (event.read_int(), event.read_int());
                wayland_log!("Repeat info: rate={rate}/s delay={delay}ms");
                Some(WaylandEvent::RepeatInfo { rate, delay })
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

    /// Shows the buffers' current contents. Must not be called before the first `configure` has been acked.
    /// `bg_damage_rects` and `overlay_damage_rects` are the parts of each layer that changed since the last present
    /// (in window coordinates)
    /// `highlight_xy` is where the selection highlight's top-left goes in the window, or None to hide it
    /// Note: Anything changed but missing from the damage may not update on screen
    pub fn present(
        &mut self,
        bg_damage_rects: &[Rect],
        overlay_damage_rects: &[Rect],
        highlight_xy: Option<(i32, i32)>,
    ) {
        // The highlight's buffer never changes, so moving it is only a position change. It's applied by the
        // background's commit below. Showing or hiding it is a buffer attach (or null attach) on its own surface
        if highlight_xy != self.highlight_xy {
            match highlight_xy {
                Some((x, y)) => {
                    protocol::set_subsurface_position(&mut self.conn, self.highlight_subsurface_id, x, y);
                    if self.highlight_xy.is_none() {
                        protocol::attach_buffer(&mut self.conn, self.highlight_surface_id, self.highlight_buffer_id);
                        protocol::damage_buffer(&mut self.conn, self.highlight_surface_id, 0, 0, i32::MAX, i32::MAX);
                        protocol::commit(&mut self.conn, self.highlight_surface_id);
                    }
                }
                None => {
                    protocol::attach_buffer(&mut self.conn, self.highlight_surface_id, 0); // Null buffer hides it
                    protocol::commit(&mut self.conn, self.highlight_surface_id);
                }
            }
            self.highlight_xy = highlight_xy;
        }

        // The overlay is a sync subsurface too, so this only takes effect with the background's commit below
        if !overlay_damage_rects.is_empty() {
            protocol::attach_buffer(&mut self.conn, self.overlay_surface_id, self.overlay_buffer_id);
            let (origin_x, origin_y) = self.overlay_origin_xy;
            for rect in overlay_damage_rects {
                let (x, y) = (rect.x - origin_x, rect.y - origin_y);
                protocol::damage_buffer(&mut self.conn, self.overlay_surface_id, x, y, rect.w, rect.h);
            }
            protocol::commit(&mut self.conn, self.overlay_surface_id);
        }

        // The frame request takes effect with the commit below, so it must come first.
        self.frame_callback_id = protocol::request_frame_callback(&mut self.conn, self.surface_id);
        protocol::attach_buffer(&mut self.conn, self.surface_id, self.buffer_id);
        for rect in bg_damage_rects {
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

/// Binds the global with this interface name (see `Globals::bind`). Exits if the compositor doesn't have it or only
/// has a version that's too old
fn bind_global(conn: &mut Connection, globals: &Globals, interface: &str, versions: (u32, u32)) -> u32 {
    globals.bind(conn, interface, versions).unwrap_or_else(|err| {
        let msg = match err {
            BindError::Missing if interface == zwlr_layer_shell_v1::NAME => NO_LAYER_SHELL_MSG.to_string(),
            BindError::Missing => format!("Compositor doesn't support {interface}"),
            BindError::TooOld { found, needed } => {
                format!("Compositor's {interface} is too old (v{found}, need v{needed})")
            }
        };
        exit_with_error(&msg)
    })
}

/// The three layers' shm buffers, and the pixel memory behind each
struct LayerBuffers {
    bg_buffer_id: u32,
    bg_pixels: PixelBuffer,
    overlay_buffer_id: u32,
    overlay_pixels: PixelBuffer,
    highlight_buffer_id: u32,
    highlight_pixels: PixelBuffer,
}

/// Allocates the background's buffer (the whole window), the overlay's (just the `overlay` part) and the highlight's
/// (`highlight_wh`), for the lifetime of the app. They're carved out of one shm pool and mmap'd for direct pixel
/// writes, so redrawing doesn't require recreating them. The overlay's pixels know where they sit in the window, so
/// drawing takes window coordinates.
fn create_buffers(
    conn: &mut Connection,
    shm_id: u32,
    window_wh: (i32, i32),
    overlay: Rect,
    highlight_wh: (i32, i32),
) -> LayerBuffers {
    let bg_bytes = window_wh.0 * window_wh.1 * 4;
    let overlay_bytes = overlay.w * overlay.h * 4;
    let highlight_bytes = highlight_wh.0 * highlight_wh.1 * 4;
    let overlay_offset = bg_bytes;
    let highlight_offset = bg_bytes + overlay_bytes;
    let total_bytes = highlight_offset + highlight_bytes;

    // Anonymous in-memory file (no path on disk)
    let shm_fd = memfd_create("loip-shm", MemfdFlags::CLOEXEC).expect("Failed to create shm memfd");
    ftruncate(&shm_fd, total_bytes as u64).expect("Failed to size shm memfd");

    // Note: All are pre-faulted. The first frame draws all of the background and most of the overlay's pages, and the
    // compositor reads all of them, so faulting them in as one batch beats a page fault per 4KiB
    let bg_pixels = pixel_buffer::map_shm(&shm_fd, 0, window_wh, true);
    let overlay_pixels = pixel_buffer::map_shm(&shm_fd, overlay_offset as usize, (overlay.w, overlay.h), true)
        .with_origin((overlay.x, overlay.y));
    let highlight_pixels = pixel_buffer::map_shm(&shm_fd, highlight_offset as usize, highlight_wh, true);

    // Note: Sending the fd closes our copy, but the memory stays (we have it mapped, and the compositor maps it too)
    let pool_id = protocol::create_shm_pool(conn, shm_id, shm_fd, total_bytes);
    let bg_buffer_id = protocol::create_buffer(conn, pool_id, 0, window_wh.0, window_wh.1, window_wh.0 * 4);
    let overlay_buffer_id = protocol::create_buffer(conn, pool_id, overlay_offset, overlay.w, overlay.h, overlay.w * 4);
    let highlight_buffer_id = protocol::create_buffer(
        conn,
        pool_id,
        highlight_offset,
        highlight_wh.0,
        highlight_wh.1,
        highlight_wh.0 * 4,
    );
    protocol::destroy_shm_pool(conn, pool_id);

    LayerBuffers {
        bg_buffer_id,
        bg_pixels,
        overlay_buffer_id,
        overlay_pixels,
        highlight_buffer_id,
        highlight_pixels,
    }
}

/// Reports a problem that stops the launcher from opening (on stderr and as a desktop notification, in case we weren't
/// started from a terminal) and exits
fn exit_with_error(msg: &str) -> ! {
    eprintln!("{msg}");
    show_notification("Launcher error", msg, 5000);
    std::process::exit(1);
}
