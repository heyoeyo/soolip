//! The Wayland side of the launcher's window, built on our own connection.rs/protocol.rs layers: the connection to the
//! compositor, the surfaces (a background with the layer-shell role that gives it a place on screen, plus highlight and
//! overlay subsurfaces on top), the shm buffers that are shown on them, and the seat's keyboard and pointer.
//!
//! Startup is one roundtrip to learn which globals the compositor offers, then every request we need is sent at once
//! (bind, create buffers, create surfaces, ...). The first `configure` event arrives later through `next_event()`.
//! Raw events are turned into `WaylandEvent`s here, so the rest of the app never sees object ids or opcodes.

use std::io;
use std::os::fd::{BorrowedFd, OwnedFd};
use std::time::{Duration, Instant};

use rustix::fs::{MemfdFlags, ftruncate, memfd_create};

use crate::imports;
use imports::config::{debug, shared as sconf};
use imports::layout::Rect;
use imports::pixel_buffer::{self, BPP_I32, PixelBuffer};
use imports::system_access::show_notification;
use imports::wayland::connection::{Connection, Event, wait_readable};
use imports::wayland::protocol::{
    self, BindError, Globals, wl_callback, wl_compositor, wl_keyboard, wl_pointer, wl_seat, wl_shm, wl_subcompositor,
    xdg_activation_token_v1, xdg_activation_v1, zwlr_layer_shell_v1, zwlr_layer_surface_v1,
};

const NO_LAYER_SHELL_MSG: &str = "Cannot open launcher! Compositor doesn't support wlr-layer-shell";
const SETUP_TIMEOUT: Duration = Duration::from_millis(250); // Typically needs ~500us
const ACTIVATION_TOKEN_TIMEOUT: Duration = Duration::from_millis(10); // Typically needs ~100us
const DRAWN_REGION_TINT_BGRA: [u8; 4] = [55, 60, 10, 70]; // Premultiplied translucent red, for `SHOW_DRAWN_REGIONS`

// Versions to bind. The minimums are what the requests we send need, the maximums are the newest ones we know about
// (e.g. a seat newer than v5 would also send `repeated` key events, which we don't want to deal with)
const COMPOSITOR_VERSIONS: (u32, u32) = (4, 4); // damage_buffer needs v4
const SHM_VERSIONS: (u32, u32) = (1, 1);
const SUBCOMPOSITOR_VERSIONS: (u32, u32) = (1, 1);
const SEAT_VERSIONS: (u32, u32) = (4, 5); // The keyboard's repeat_info needs v4
const LAYER_SHELL_VERSIONS: (u32, u32) = (4, 4); // on_demand keyboard interactivity needs v4
const ACTIVATION_VERSIONS: (u32, u32) = (1, 1);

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

/// A wl_surface and the shm buffer that's shown on it
struct RenderLayer {
    surface_id: u32,
    buffer_id: u32,
}

impl RenderLayer {
    /// Attaches the buffer and damages `damage_rects` (in buffer coordinates), then commits
    fn show(&self, conn: &mut Connection, damage_rects: impl IntoIterator<Item = Rect>) {
        protocol::attach_buffer(conn, self.surface_id, self.buffer_id);
        for rect in damage_rects {
            protocol::damage_buffer(conn, self.surface_id, rect.x, rect.y, rect.w, rect.h);
        }
        protocol::commit(conn, self.surface_id);
    }

    /// Detaches the buffer (a null attach), which hides the surface
    fn hide(&self, conn: &mut Connection) {
        protocol::attach_buffer(conn, self.surface_id, 0);
        protocol::commit(conn, self.surface_id);
    }
}

/// A `RenderLayer` that's a subsurface of the background, so it has a position in the window
struct RenderSubLayer {
    layer: RenderLayer,
    subsurface_id: u32,
    xy: Option<(i32, i32)>, // Where it's shown in the window (None if hidden). Only used by `place`
}

impl RenderSubLayer {
    /// Makes a subsurface of `parent_id` that ignores the pointer (so the parent keeps getting all pointer events, in
    /// window coordinates). It has no buffer attached yet, so it starts out hidden.
    /// Note: A new subsurface goes on top of the earlier ones
    fn new(conn: &mut Connection, compositor_id: u32, subcompositor_id: u32, parent_id: u32, buffer_id: u32) -> Self {
        let surface_id = protocol::create_surface(conn, compositor_id);
        let subsurface_id = protocol::get_subsurface(conn, subcompositor_id, surface_id, parent_id);
        protocol::set_empty_input_region(conn, compositor_id, surface_id);
        Self {
            layer: RenderLayer { surface_id, buffer_id },
            subsurface_id,
            xy: None,
        }
    }

    fn set_position(&self, conn: &mut Connection, x: i32, y: i32) {
        protocol::set_subsurface_position(conn, self.subsurface_id, x, y);
    }

    /// For a layer whose buffer never changes: shows it with its top-left at `xy` in the window, or hides it if None.
    /// Nothing is sent if that's already where it is. A move is applied by the parent's next commit, while showing and
    /// hiding are a buffer attach (or null attach) on its own surface
    fn place(&mut self, conn: &mut Connection, xy: Option<(i32, i32)>) {
        if xy == self.xy {
            return;
        }
        match xy {
            Some((x, y)) => {
                self.set_position(conn, x, y);
                if self.xy.is_none() {
                    let whole_buffer = Rect::new((0, 0), (i32::MAX, i32::MAX));
                    self.layer.show(conn, [whole_buffer]);
                }
            }
            None => self.layer.hide(conn),
        }
        self.xy = xy;
    }
}

/// The window is four layers: the background is the layer-shell surface itself (the whole window, redrawn rarely), the
/// selection highlight is a small subsurface above it that's moved (never redrawn) to follow the selected row, the
/// overlay (everything inside the border that changes) is a subsurface on top of both, covering just the `overlay`
/// part of the window, and the text caret is a tiny subsurface on top that's also only moved. The subsurfaces are sync,
/// so their updates show up together with the background's commit
pub struct WaylandWindow {
    conn: Connection,
    background: RenderLayer, // The layer surface's wl_surface
    highlight: RenderSubLayer,
    overlay: RenderSubLayer,
    caret: RenderSubLayer, // Above the overlay, so nothing can cover it
    debug_draw_layer: Option<(RenderSubLayer, PixelBuffer)>,
    overlay_origin_xy: (i32, i32), // Where the overlay layer sits in the window (and so how its damage is shifted)
    layer_surface_id: u32,
    seat_id: u32,
    keyboard_id: u32,        // 0 until the seat reports that it has a keyboard
    pointer_id: u32,         // 0 until the seat reports that it has a pointer (mouse)
    pointer_pos: (i32, i32), // Last known pointer position, in buffer pixels
    scroll_rows: f32,        // Fractional rows scrolled but not yet applied
    frame_callback_id: u32,  // 0 unless a frame is pending (from `present()` until the compositor's frame callback)
    activation_id: u32,      // 0 if the compositor doesn't support xdg-activation
    last_key_serial: u32,    // Serial of the latest key press (0 if none yet), which proves user input for activation
    /// Set once the first `configure` is acked; before that, attaching a buffer is a protocol error.
    configured: bool,
}

impl WaylandWindow {
    /// Connects, allocates the buffers, and creates the background surface (with its layer-shell role) and the
    /// highlight, overlay and caret subsurfaces, for a window of `size` whose overlay layer covers `overlay` (in window
    /// coordinates) and whose highlight and caret are `highlight_wh` and `caret_wh` big.
    /// Also returns the pixel memory to draw into: the background's, the overlay's (transparent until drawn on), and
    /// the highlight's and caret's (which only need drawing once). Exits if the compositor lacks what we need (e.g.
    /// layer-shell), since there's nothing the launcher can do without it.
    pub fn new(
        size: (i32, i32),
        overlay: Rect,
        highlight_wh: (i32, i32),
        caret_wh: (i32, i32),
    ) -> (Self, PixelBuffer, PixelBuffer, PixelBuffer, PixelBuffer) {
        let mut conn = Connection::connect().unwrap_or_else(|err| exit_with_error(&format!("Can't connect: {err}")));
        wayland_log!("Connected to Wayland server!");

        // Check what 'globals' (e.g. features) the compositor supports
        let mut timer = Instant::now();
        let globals = protocol::discover_globals(&mut conn, timer + SETUP_TIMEOUT)
            .unwrap_or_else(|err| exit_with_error(&format!("Can't get the compositor's globals: {err}")));
        wayland_log!("Globals discovery took: {} us", timer.elapsed().as_micros());

        // Request required features from compositor
        timer = Instant::now();
        let compositor_id = bind_global(&mut conn, &globals, wl_compositor::NAME, COMPOSITOR_VERSIONS);
        let shm_id = bind_global(&mut conn, &globals, wl_shm::NAME, SHM_VERSIONS);
        let subcompositor_id = bind_global(&mut conn, &globals, wl_subcompositor::NAME, SUBCOMPOSITOR_VERSIONS);
        // Note: Binding the seat is what makes the compositor send its capabilities (and so lets us get the keyboard)
        let seat_id = bind_global(&mut conn, &globals, wl_seat::NAME, SEAT_VERSIONS);
        let layer_shell_id = bind_global(&mut conn, &globals, zwlr_layer_shell_v1::NAME, LAYER_SHELL_VERSIONS);
        wayland_log!("Bindings took: {} ns", timer.elapsed().as_nanos());

        // Note: Optional, without it launched apps just aren't given permission to take focus
        timer = Instant::now();
        let activation_id = globals
            .bind(&mut conn, xdg_activation_v1::NAME, ACTIVATION_VERSIONS)
            .unwrap_or(0);
        wayland_log!(
            "Got activation ID: {}. Took {} ns",
            activation_id,
            timer.elapsed().as_nanos()
        );

        // Set up image buffers
        let buffer_time = Instant::now();
        let (
            [bg_buffer_id, overlay_buffer_id, highlight_buffer_id, caret_buffer_id],
            [bg_pixels, overlay_pixels, highlight_pixels, caret_pixels],
        ) = create_buffers(
            &mut conn,
            shm_id,
            [size, (overlay.w, overlay.h), highlight_wh, caret_wh],
        );
        wayland_log!("Buffer creation took: {} us", buffer_time.elapsed().as_micros());

        let surface_id = protocol::create_surface(&mut conn, compositor_id);
        let layer_surface_id = protocol::get_overlay_layer_surface(&mut conn, layer_shell_id, surface_id, "launcher");
        protocol::set_layer_surface_size(&mut conn, layer_surface_id, size.0 as u32, size.1 as u32);
        protocol::set_keyboard_on_demand(&mut conn, layer_surface_id);

        // Opaque regions: the background is opaque everywhere except the (possibly rounded) top/bottom corner rows, and
        // the highlight and caret are solid rectangles
        let corner_rows = sconf::WINDOW_CORNER_RADIUS.clamp(0, size.1 / 2);
        let bg_opaque_rect = Rect::new((0, corner_rows), (size.0, size.1 - 2 * corner_rows));
        protocol::set_opaque_region(&mut conn, compositor_id, surface_id, bg_opaque_rect);

        // Note: The highlight is made before the overlay, since a new subsurface goes on top of the earlier ones
        let highlight = RenderSubLayer::new(
            &mut conn,
            compositor_id,
            subcompositor_id,
            surface_id,
            highlight_buffer_id,
        );
        protocol::set_opaque_region(
            &mut conn,
            compositor_id,
            highlight.layer.surface_id,
            Rect::new((0, 0), highlight_wh),
        );
        let overlay_sublayer = RenderSubLayer::new(
            &mut conn,
            compositor_id,
            subcompositor_id,
            surface_id,
            overlay_buffer_id,
        );
        overlay_sublayer.set_position(&mut conn, overlay.x, overlay.y); // The overlay covers the inside of the window
        let caret = RenderSubLayer::new(&mut conn, compositor_id, subcompositor_id, surface_id, caret_buffer_id);
        protocol::set_opaque_region(
            &mut conn,
            compositor_id,
            caret.layer.surface_id,
            Rect::new((0, 0), caret_wh),
        );

        // Debug view of drawn regions: a window-sized layer on top of everything
        let debug_draw_layer = debug::SHOW_DRAWN_REGIONS.then(|| {
            let ([debug_buffer_id], [debug_pixels]) = create_buffers(&mut conn, shm_id, [size]);
            let sublayer = RenderSubLayer::new(&mut conn, compositor_id, subcompositor_id, surface_id, debug_buffer_id);
            (sublayer, debug_pixels)
        });
        protocol::commit(&mut conn, surface_id);

        if let Err(err) = conn.flush() {
            exit_with_error(&format!("Can't send to the compositor: {err}"));
        }

        let window = Self {
            conn,
            background: RenderLayer { surface_id, buffer_id: bg_buffer_id },
            highlight,
            overlay: overlay_sublayer,
            caret,
            debug_draw_layer,
            overlay_origin_xy: (overlay.x, overlay.y),
            layer_surface_id,
            seat_id,
            keyboard_id: 0,
            pointer_id: 0,
            pointer_pos: (0, 0),
            scroll_rows: 0.0,
            frame_callback_id: 0,
            activation_id,
            last_key_serial: 0,
            configured: false,
        };
        // The overlay's pixels know where they sit in the window, so drawing takes window coordinates
        (
            window,
            bg_pixels,
            overlay_pixels.with_origin((overlay.x, overlay.y)),
            highlight_pixels,
            caret_pixels,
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
                let (serial, _time, key, state) = (
                    event.read_uint(),
                    event.read_uint(),
                    event.read_uint(),
                    event.read_uint(),
                );
                match state {
                    wl_keyboard::KEY_STATE_PRESSED => {
                        self.last_key_serial = serial;
                        Some(WaylandEvent::KeyPressed(key))
                    }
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

    /// Asks the compositor for an xdg-activation token (based on the latest key press) to hand to an app we're about to
    /// launch, so it's allowed to take focus. Waits briefly for the answer. Returns `None` if the compositor doesn't
    /// support it, there's been no key press, or it didn't answer in time (the app then just launches without one)
    /// Note: Other events that arrive while waiting are handled but not passed on, so only use this right before
    /// exiting
    pub fn request_activation_token(&mut self, app_id: &str) -> Option<String> {
        if self.activation_id == 0 || self.last_key_serial == 0 {
            return None;
        }
        wayland_log!("Requesting activation token for: {}", app_id);
        let token_id = protocol::request_activation_token(
            &mut self.conn,
            self.activation_id,
            self.last_key_serial,
            self.seat_id,
            app_id,
            self.background.surface_id,
        );
        self.conn.flush().ok()?;

        let token_time = Instant::now();
        let deadline = token_time + ACTIVATION_TOKEN_TIMEOUT;
        let token_str = 'wait: loop {
            while let Some(mut event) = self.conn.next_event().ok()? {
                if event.is(token_id, xdg_activation_token_v1::EVT_DONE) {
                    break 'wait Some(event.read_string().to_owned());
                }
                self.translate(event);
            }
            if !wait_readable(self.conn.get_fd(), Some(deadline)).ok()? {
                break None;
            }
            self.conn.fill().ok()?;
        };
        protocol::destroy_activation_token(&mut self.conn, token_id);
        self.conn.flush().ok()?;
        wayland_log!("Activation token request took: {} us", token_time.elapsed().as_micros());
        token_str
    }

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
    /// `highlight_xy` and `caret_xy` are where the selection highlight's and the caret's top-left go in the window, or
    /// None to hide them
    /// `debug_drawn_rects` are areas actually written to this frame (in window coordinates), only used for debugging
    /// Note: Anything changed but missing from the damage may not update on screen
    pub fn present(
        &mut self,
        bg_damage_rects: &[Rect],
        overlay_damage_rects: &[Rect],
        highlight_xy: Option<(i32, i32)>,
        caret_xy: Option<(i32, i32)>,
        debug_drawn_rects: &[Rect],
    ) {
        // Their buffers never change, so these are only position changes (applied by the background's commit below)
        // or shows and hides
        self.highlight.place(&mut self.conn, highlight_xy);
        self.caret.place(&mut self.conn, caret_xy);

        // The overlay is a sync subsurface too, so this only takes effect with the background's commit below
        if !overlay_damage_rects.is_empty() {
            let (origin_x, origin_y) = self.overlay_origin_xy;
            let shifted_rects = overlay_damage_rects.iter().map(|rect| Rect {
                x: rect.x - origin_x,
                y: rect.y - origin_y,
                w: rect.w,
                h: rect.h,
            });
            self.overlay.layer.show(&mut self.conn, shifted_rects);
        }

        // Debug view: start from a blank layer each frame, so there's no old tint to clean up
        if let Some((debug_sublayer, debug_pixels)) = &mut self.debug_draw_layer {
            let debug_rect = debug_pixels.get_rect();
            debug_pixels.clear_rect(debug_rect);
            for &rect in debug_drawn_rects {
                debug_pixels.fill_rect(rect, DRAWN_REGION_TINT_BGRA);
            }
            debug_pixels.take_debug_drawn_rects(); // Drop what filling the tint recorded
            debug_sublayer.layer.show(&mut self.conn, [debug_rect]);
        }

        // The frame request takes effect with the commit below, so it must come first.
        self.frame_callback_id = protocol::request_frame_callback(&mut self.conn, self.background.surface_id);
        self.background.show(&mut self.conn, bg_damage_rects.iter().copied());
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

/// Allocates one buffer per layer, in the order given by `layer_whs` (background, overlay, highlight, caret), for the
/// lifetime of the app. Returns each one's wl_buffer id and the pixel memory behind it, in that same order. They're
/// carved out of one shm pool and mmap'd for direct pixel writes, so redrawing doesn't require recreating them.
fn create_buffers<const N: usize>(
    conn: &mut Connection,
    shm_id: u32,
    layer_whs: [(i32, i32); N],
) -> ([u32; N], [PixelBuffer; N]) {
    // Each buffer starts where the previous one ends
    let mut byte_offsets = [0; N];
    for idx in 1..N {
        byte_offsets[idx] = byte_offsets[idx - 1] + layer_whs[idx - 1].0 * layer_whs[idx - 1].1 * BPP_I32;
    }
    let total_bytes = byte_offsets[N - 1] + layer_whs[N - 1].0 * layer_whs[N - 1].1 * BPP_I32;

    // Anonymous in-memory file (no path on disk)
    let shm_fd = memfd_create("soolip-shm", MemfdFlags::CLOEXEC).expect("Failed to create shm memfd");
    ftruncate(&shm_fd, total_bytes as u64).expect("Failed to size shm memfd");

    // Note: All are pre-faulted. The first frame draws all of the background and most of the overlay's pages, and the
    // compositor reads all of them, so faulting them in as one batch beats a page fault per 4KiB
    let pixels =
        std::array::from_fn(|idx| pixel_buffer::map_shm(&shm_fd, byte_offsets[idx] as usize, layer_whs[idx], true));

    // Note: Sending the fd closes our copy, but the memory stays (we have it mapped, and the compositor maps it too)
    let pool_id = protocol::create_shm_pool(conn, shm_id, shm_fd, total_bytes);
    let buffer_ids = std::array::from_fn(|idx| {
        let (width, height) = layer_whs[idx];
        protocol::create_buffer(conn, pool_id, byte_offsets[idx], width, height, width * BPP_I32)
    });
    protocol::destroy_shm_pool(conn, pool_id);

    (buffer_ids, pixels)
}

/// Reports a problem that stops the launcher from opening (on stderr and as a desktop notification, in case we weren't
/// started from a terminal) and exits
fn exit_with_error(msg: &str) -> ! {
    eprintln!("{msg}");
    show_notification("Launcher error", msg, 5000);
    std::process::exit(1);
}
