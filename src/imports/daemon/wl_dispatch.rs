//! Wayland event handlers for the daemon's state (same idea as wayland_dispatch.rs, but for the daemon)

use wayland_client::globals::GlobalListContents;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_device_v1::{
    self, Event as DeviceEvent, ExtDataControlDeviceV1,
};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_manager_v1::{self, ExtDataControlManagerV1};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_offer_v1::{self, ExtDataControlOfferV1};

use crate::imports;
use imports::daemon::state::ClipboardDaemonState;

impl Dispatch<WlRegistry, GlobalListContents> for ClipboardDaemonState {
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

impl Dispatch<WlSeat, ()> for ClipboardDaemonState {
    fn event(_: &mut Self, _: &WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ExtDataControlManagerV1, ()> for ClipboardDaemonState {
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

impl Dispatch<ExtDataControlDeviceV1, ()> for ClipboardDaemonState {
    fn event(
        state: &mut Self,
        _: &ExtDataControlDeviceV1,
        event: DeviceEvent,
        _: &(),
        conn: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            DeviceEvent::DataOffer { .. } => state.on_changed_copy_source(),
            DeviceEvent::Selection { id } => state.on_new_clipboard_entry(id, conn),
            DeviceEvent::PrimarySelection { id } => state.on_middle_click_paste_event(id),
            DeviceEvent::Finished => {
                // Note: Nothing more will ever arrive on this device, so there's no point staying alive
                eprintln!("Clipboard data device is no longer valid, exiting");
                std::process::exit(1);
            }
            _ => {}
        }
    }

    // The `data_offer` event creates a new object (rather than us requesting one), so we must say what type it is
    wayland_client::event_created_child!(ClipboardDaemonState, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ExtDataControlOfferV1, ()> for ClipboardDaemonState {
    fn event(
        state: &mut Self,
        _: &ExtDataControlOfferV1,
        event: ext_data_control_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = event {
            state.on_report_source_mime(&mime_type);
        }
    }
}
