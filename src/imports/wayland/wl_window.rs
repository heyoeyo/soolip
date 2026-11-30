//! The Wayland side of the launcher's window: the surface, the shell role that
//! gives it a place on screen, and the shm buffer that's shown on it.

use std::os::fd::AsFd;

use memmap2::MmapMut;
use rustix::fs::{MemfdFlags, ftruncate, memfd_create};
use wayland_client::globals::GlobalList;
use wayland_client::protocol::{wl_buffer, wl_compositor, wl_shm, wl_surface};
use wayland_client::{Proxy, QueueHandle};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{self, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, ZwlrLayerSurfaceV1},
};
use wl_buffer::WlBuffer;
use wl_compositor::WlCompositor;
use wl_shm::WlShm;
use wl_surface::WlSurface;

use crate::imports;
use imports::launcher_state::LauncherState;
use imports::layout::Rect;
use imports::system_access::show_notification;

const NO_LAYER_SHELL_MSG: &str = "Cannot open launcher! Compositor doesn't support wlr-layer-shell";

pub struct WaylandWindow {
    surface: WlSurface,
    buffer: WlBuffer,
    qh: QueueHandle<LauncherState>,
    _layer_shell: ZwlrLayerShellV1, // Held so they live as long as the app
    _layer_surface: ZwlrLayerSurfaceV1,
    /// Set once the first `configure` is acked; before that, attaching a buffer is a protocol error.
    configured: bool,
    /// Set from `present()` until the compositor's frame callback fires.
    frame_pending: bool,
}

impl WaylandWindow {
    /// Creates the surface, gives it its layer-shell role and allocates its buffer.
    /// Also returns the buffer's pixel memory to draw into. Exits if the compositor lacks layer-shell.
    pub fn new(global_list: &GlobalList, size: (i32, i32), qh: &QueueHandle<LauncherState>) -> (Self, MmapMut) {
        let compositor: WlCompositor = global_list
            .bind(qh, 4..=WlCompositor::interface().version, ())
            .expect("Error getting compositor");
        let shm: WlShm = global_list
            .bind(qh, 1..=WlShm::interface().version, ())
            .expect("Error getting shm");

        let surface = compositor.create_surface(qh, ());
        let (layer_shell, layer_surface) = create_layer_surface(global_list, &surface, size, qh);
        surface.commit();

        let (buffer, pixels) = create_buffer(size, &shm, qh);
        let window = Self {
            surface,
            buffer,
            qh: qh.clone(),
            _layer_shell: layer_shell,
            _layer_surface: layer_surface,
            configured: false,
            frame_pending: false,
        };
        (window, pixels)
    }

    /// Records an acked `configure`. Returns true only for the first one, which is
    /// the cue to draw the first frame.
    pub fn on_configure(&mut self) -> bool {
        !std::mem::replace(&mut self.configured, true)
    }

    /// Records that the compositor presented the previous frame.
    pub fn on_frame_done(&mut self) {
        self.frame_pending = false;
    }

    /// True if a frame can be shown right now: the surface is configured and the
    /// previous frame has been presented.
    pub fn can_present(&self) -> bool {
        self.configured && !self.frame_pending
    }

    /// Shows the buffer's current contents. Must not be called before the first
    /// `configure` has been acked. `damage_rects` are the parts of the buffer that changed since the last present
    /// Note: Anything changed but missing from the damage may not update on screen
    pub fn present(&mut self, damage_rects: &[Rect]) {
        self.frame_pending = true;
        // The frame request takes effect with the commit below, so it must come first.
        self.surface.frame(&self.qh, ());
        self.surface.attach(Some(&self.buffer), 0, 0);
        for rect in damage_rects {
            self.surface.damage_buffer(rect.x, rect.y, rect.w, rect.h);
        }
        self.surface.commit();

        if imports::config::debug::EXIT_AFTER_FIRST_FRAME_COMMIT {
            std::process::exit(0);
        }
    }
}

/// Gives `surface` its role as a layer-shell overlay. If the compositor has no layer-shell (e.g. GNOME), this
/// reports the problem (on stderr and as a desktop notification, in case we weren't started from a terminal) and exits
fn create_layer_surface(
    global_list: &GlobalList,
    surface: &WlSurface,
    size: (i32, i32),
    qh: &QueueHandle<LauncherState>,
) -> (ZwlrLayerShellV1, ZwlrLayerSurfaceV1) {
    let (width, height) = size;
    let layer_shell: ZwlrLayerShellV1 = global_list
        .bind(qh, 1..=ZwlrLayerShellV1::interface().version, ())
        .unwrap_or_else(|err| {
            eprintln!("{NO_LAYER_SHELL_MSG}: {err}");
            show_notification("Launcher error", NO_LAYER_SHELL_MSG, 5000);
            std::process::exit(1);
        });
    let layer_surface = layer_shell.get_layer_surface(
        surface,
        None,
        zwlr_layer_shell_v1::Layer::Overlay,
        "launcher".into(),
        qh,
        (),
    );
    layer_surface.set_size(width as u32, height as u32);
    layer_surface.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::OnDemand);
    (layer_shell, layer_surface)
}

/// Allocates a single shm-backed buffer for the lifetime of the app, mmap'd for
/// direct pixel writes so redrawing doesn't require recreating the buffer each time.
fn create_buffer(buffer_wh: (i32, i32), shm: &WlShm, qh: &QueueHandle<LauncherState>) -> (WlBuffer, MmapMut) {
    let (buf_w, buf_h) = buffer_wh;
    let stride = buf_w * 4;
    let size = stride * buf_h;

    // Anonymous in-memory file (no path on disk)
    let shm_fd = memfd_create("loip-shm", MemfdFlags::CLOEXEC).expect("Failed to create shm memfd");
    ftruncate(&shm_fd, size as u64).expect("Failed to size shm memfd");

    let pixels = unsafe { MmapMut::map_mut(&shm_fd) }.expect("Failed to mmap shm memfd");

    let pool = shm.create_pool(shm_fd.as_fd(), size, qh, ());
    let buffer = pool.create_buffer(0, buf_w, buf_h, stride, wl_shm::Format::Argb8888, qh, ());
    pool.destroy();

    (buffer, pixels)
}
