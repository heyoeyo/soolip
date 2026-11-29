//! The Wayland side of the launcher's window: the surface, the shell role that
//! gives it a place on screen, and the shm buffer that's shown on it.

use std::os::fd::AsFd;

use memmap2::MmapMut;
use rustix::fs::{MemfdFlags, ftruncate, memfd_create};
use wayland_client::globals::GlobalList;
use wayland_client::protocol::{wl_buffer, wl_compositor, wl_shm, wl_surface};
use wayland_client::{Proxy, QueueHandle};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::XdgSurface, xdg_toplevel::XdgToplevel, xdg_wm_base::XdgWmBase,
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{self, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, ZwlrLayerSurfaceV1},
};
use wl_buffer::WlBuffer;
use wl_compositor::WlCompositor;
use wl_shm::WlShm;
use wl_surface::WlSurface;

use crate::imports;
use imports::config::shared as sconf;
use imports::launcher_state::LauncherState;
use imports::layout::Rect;

/// The protocol objects that give the surface its role. Held so they live as long as the app.
#[allow(unused)]
enum ShellRole {
    Layer {
        layer_shell: ZwlrLayerShellV1,
        layer_surface: ZwlrLayerSurfaceV1,
    },
    Window {
        wm_base: XdgWmBase,
        xdg_surface: XdgSurface,
        toplevel: XdgToplevel,
    },
}

pub struct WaylandWindow {
    surface: WlSurface,
    buffer: WlBuffer,
    qh: QueueHandle<LauncherState>,
    _shell: ShellRole,
    /// Set once the first `configure` is acked; before that, attaching a buffer is a protocol error.
    configured: bool,
    /// Set from `present()` until the compositor's frame callback fires.
    frame_pending: bool,
}

impl WaylandWindow {
    /// Creates the surface, gives it its role (`sconf::WINDOWED` picks which) and
    /// allocates its buffer. Also returns the buffer's pixel memory to draw into.
    pub fn new(global_list: &GlobalList, size: (i32, i32), qh: &QueueHandle<LauncherState>) -> (Self, MmapMut) {
        let compositor: WlCompositor = global_list
            .bind(qh, 4..=WlCompositor::interface().version, ())
            .expect("Error getting compositor");
        let shm: WlShm = global_list
            .bind(qh, 1..=WlShm::interface().version, ())
            .expect("Error getting shm");

        let surface = compositor.create_surface(qh, ());
        let shell = create_shell_role(global_list, &surface, size, qh);
        surface.commit();

        let (buffer, pixels) = create_buffer(size, &shm, qh);
        let window = Self {
            surface,
            buffer,
            qh: qh.clone(),
            _shell: shell,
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

/// Gives `surface` its role: a layer-shell overlay, or a regular xdg window
/// (chosen by `sconf::WINDOWED`). Only the needed global is bound, since binding
/// a missing one is an error (e.g. GNOME has no layer-shell).
fn create_shell_role(
    global_list: &GlobalList,
    surface: &WlSurface,
    size: (i32, i32),
    qh: &QueueHandle<LauncherState>,
) -> ShellRole {
    let (width, height) = size;
    if sconf::WINDOWED {
        let wm_base: XdgWmBase = global_list
            .bind(qh, 1..=XdgWmBase::interface().version, ())
            .expect("Error getting xdg_wm_base");
        let xdg_surface = wm_base.get_xdg_surface(surface, qh, ());
        let toplevel = xdg_surface.get_toplevel(qh, ());
        toplevel.set_title("launcher".into());
        toplevel.set_app_id("launcher".into());
        // Equal min and max sizes ask the compositor for a non-resizable window.
        toplevel.set_min_size(width, height);
        toplevel.set_max_size(width, height);
        ShellRole::Window { wm_base, xdg_surface, toplevel }
    } else {
        let layer_shell: ZwlrLayerShellV1 = global_list
            .bind(qh, 1..=ZwlrLayerShellV1::interface().version, ())
            .expect("Error getting layer shell");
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
        ShellRole::Layer { layer_shell, layer_surface }
    }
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
