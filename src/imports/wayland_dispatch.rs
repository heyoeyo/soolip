//! Wayland event handlers. These are meant to contain minimal event handling logic.
//! Instead, they route the handling to the appropriate state handlers

use ext_data_control_device_v1::{Event as DeviceEvent, ExtDataControlDeviceV1};
use ext_data_control_manager_v1::ExtDataControlManagerV1;
use ext_data_control_offer_v1::ExtDataControlOfferV1;
use wayland_client::globals::GlobalListContents;
use wayland_client::protocol::wl_keyboard::{Event as KeyEvent, KeyState};
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1, ext_data_control_manager_v1, ext_data_control_offer_v1,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};
use wl_buffer::WlBuffer;
use wl_callback::WlCallback;
use wl_compositor::WlCompositor;
use wl_keyboard::WlKeyboard;
use wl_registry::WlRegistry;
use wl_seat::{Capability as SeatCapability, Event as SeatEvent, WlSeat};
use wl_shm::WlShm;
use wl_shm_pool::WlShmPool;
use wl_surface::WlSurface;
use xdg_surface::XdgSurface;
use xdg_toplevel::XdgToplevel;
use xdg_wm_base::XdgWmBase;
use zwlr_layer_shell_v1::ZwlrLayerShellV1;
use zwlr_layer_surface_v1::{Event as LayerSurfaceEvent, ZwlrLayerSurfaceV1};

use crate::imports::launcher_state::LauncherState;

// For clarity
const KEYPRESSED: WEnum<KeyState> = WEnum::Value(KeyState::Pressed);
const KEYRELEASE: WEnum<KeyState> = WEnum::Value(KeyState::Released);

impl Dispatch<WlCallback, ()> for LauncherState {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            state.on_compositor_frame_done();
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for LauncherState {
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

impl Dispatch<WlCompositor, ()> for LauncherState {
    fn event(_: &mut Self, _: &WlCompositor, _: wl_compositor::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlShm, ()> for LauncherState {
    fn event(_: &mut Self, _: &WlShm, _: wl_shm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlShmPool, ()> for LauncherState {
    fn event(_: &mut Self, _: &WlShmPool, _: wl_shm_pool::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlBuffer, ()> for LauncherState {
    fn event(_: &mut Self, _: &WlBuffer, _: wl_buffer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlSurface, ()> for LauncherState {
    fn event(_: &mut Self, _: &WlSurface, _: wl_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlKeyboard, ()> for LauncherState {
    fn event(state: &mut Self, _: &WlKeyboard, event: KeyEvent, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            KeyEvent::Keymap { format, fd, size } => state.key_data.on_keymap(format, fd, size),
            KeyEvent::Modifiers { mods_depressed, mods_latched, mods_locked, group, .. } => state
                .key_data
                .on_modifiers(mods_depressed, mods_latched, mods_locked, group),
            KeyEvent::Key { key, state: KEYPRESSED, .. } => state.key_data.on_key_press(key),
            KeyEvent::Key { key, state: KEYRELEASE, .. } => state.key_data.on_key_release(key),
            KeyEvent::RepeatInfo { rate, delay } => state.key_data.on_repeat_info(rate, delay),
            KeyEvent::Enter { .. } => state.set_focused(true),
            KeyEvent::Leave { .. } => {
                state.key_data.on_focus_lost();
                state.set_focused(false);
            }
            _ => {}
        }
    }
}

impl Dispatch<WlSeat, ()> for LauncherState {
    fn event(_: &mut Self, seat: &WlSeat, event: SeatEvent, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let SeatEvent::Capabilities { capabilities } = event {
            if let WEnum::Value(capabilities) = capabilities {
                if capabilities.contains(SeatCapability::Keyboard) {
                    println!("Seat has a keyboard, binding it");
                    seat.get_keyboard(qh, ());
                }
            }
        }
    }
}

impl Dispatch<ZwlrLayerShellV1, ()> for LauncherState {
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

impl Dispatch<ZwlrLayerSurfaceV1, ()> for LauncherState {
    fn event(
        state: &mut Self,
        layer_surface: &ZwlrLayerSurfaceV1,
        event: LayerSurfaceEvent,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            LayerSurfaceEvent::Configure { serial, width, height } => {
                println!("layer_surface configure received ({width}x{height}), acking");
                layer_surface.ack_configure(serial);
                state.on_configure();
            }
            LayerSurfaceEvent::Closed => {
                std::process::exit(0);
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtDataControlManagerV1, ()> for LauncherState {
    fn event(
        _: &mut Self,
        _: &ExtDataControlManagerV1,
        _: ext_data_control_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtDataControlDeviceV1, ()> for LauncherState {
    fn event(
        state: &mut Self,
        _: &ExtDataControlDeviceV1,
        event: ext_data_control_device_v1::Event,
        _: &(),
        conn: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(listener) = state.clipboard_listener.as_mut() else {
            return;
        };
        match event {
            DeviceEvent::DataOffer { .. } => listener.on_changed_copy_source(),
            DeviceEvent::Selection { id } => state.on_new_clipboard_entry(id, conn),
            DeviceEvent::PrimarySelection { id } => listener.on_middle_click_paste_event(id),
            DeviceEvent::Finished => println!("Clipboard data device is no longer valid"),
            _ => {}
        }
    }

    // The `data_offer` event creates a new object (rather than us requesting one), so we must say what type it is
    wayland_client::event_created_child!(LauncherState, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ExtDataControlOfferV1, ()> for LauncherState {
    fn event(
        state: &mut Self,
        _: &ExtDataControlOfferV1,
        event: ext_data_control_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = event
            && let Some(listener) = state.clipboard_listener.as_mut()
        {
            listener.on_report_source_mime(&mime_type);
        }
    }
}

impl Dispatch<XdgWmBase, ()> for LauncherState {
    fn event(
        _: &mut Self,
        wm_base: &XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // The compositor pings to check we're responsive; we must answer.
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, ()> for LauncherState {
    fn event(
        state: &mut Self,
        xdg_surface: &XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            println!("xdg_surface configure received, acking");
            xdg_surface.ack_configure(serial);
            state.on_configure();
        }
    }
}

impl Dispatch<XdgToplevel, ()> for LauncherState {
    fn event(_: &mut Self, _: &XdgToplevel, event: xdg_toplevel::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        // Size suggestions in `Configure` are ignored for now; we keep our fixed size.
        if let xdg_toplevel::Event::Close = event {
            std::process::exit(0);
        }
    }
}
