//! Reads the current clipboard text using the ext-data-control protocol
//!
//! This is done lazily (only if the user actually pastes). This avoids additional work on startup, which is
//! preferred as pasting into the launcher is expected to be pretty rare.
//!
//! A paste opens a short-lived second connection to the compositor (with its own event queue and a tiny state struct),
//! so the launcher's main event loop and state are untouched.
//! Creating a data-control device makes the compositor immediately announce the current clipboard (`data_offer`, some
//! `offer` events, then `selection`), which one roundtrip is enough to collect
//! Then we ask the owner to write the text to be pasted into a pipe for us to read

use std::io;
use std::time::Duration;

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_device_v1::{
    self, Event as DeviceEvent, ExtDataControlDeviceV1,
};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_manager_v1::{self, ExtDataControlManagerV1};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_offer_v1::{self, ExtDataControlOfferV1};

use crate::imports;
use imports::wayland::data_control::{PreferredSourceMimeType, ReadOutcome, read_offer_bytes};

// The input line is short, so pasting anything bigger than this is pointless (and reading it could be slow)
const MAX_PASTE_BYTES: usize = 500;
const PASTE_READ_TIMEOUT: Duration = Duration::from_millis(150);

/// Reads the current clipboard text
/// Will error if the compositor lacks support for the ext-data-control protocol or if the clipboard is empty,
/// is too large, or the source doesn't respond in time.
pub fn paste_from_clipboard() -> io::Result<String> {
    let conn = Connection::connect_to_env().map_err(io::Error::other)?;
    let (global_list, mut evt_queue) = registry_queue_init::<PasteReader>(&conn).map_err(io::Error::other)?;
    let qh = evt_queue.handle();

    let manager: ExtDataControlManagerV1 = global_list
        .bind(&qh, 1..=ExtDataControlManagerV1::interface().version, ())
        .map_err(|err| io::Error::other(format!("ext-data-control not supported: {err}")))?;
    let seat: WlSeat = global_list
        .bind(&qh, 1..=WlSeat::interface().version, ())
        .map_err(|err| io::Error::other(format!("no seat available: {err}")))?;
    let _device = manager.get_data_device(&seat, &qh, ());

    // The compositor's reply (the clipboard announcement) arrives before the reply to this roundtrip
    let mut reader = PasteReader { mime: PreferredSourceMimeType::new(), clipboard: None };
    evt_queue.roundtrip(&mut reader).map_err(io::Error::other)?;

    let Some((offer, mime_str)) = reader.clipboard else {
        return Err(io::Error::other("clipboard is empty"));
    };
    let Some(mime_str) = mime_str else {
        return Err(io::Error::other("clipboard holds no text"));
    };

    let mut bytes = Vec::with_capacity(MAX_PASTE_BYTES);
    match read_offer_bytes(
        &offer,
        mime_str,
        &conn,
        &mut bytes,
        MAX_PASTE_BYTES,
        Some(PASTE_READ_TIMEOUT),
    )? {
        ReadOutcome::Read => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        ReadOutcome::TooLarge => Err(io::Error::other(format!(
            "clipboard text is over {MAX_PASTE_BYTES} bytes"
        ))),
    }
}

/// Collects the clipboard announcement during the roundtrip
struct PasteReader {
    mime: PreferredSourceMimeType,
    clipboard: Option<(ExtDataControlOfferV1, Option<&'static str>)>, // The clipboard's offer and its best text type
}

impl Dispatch<WlRegistry, GlobalListContents> for PasteReader {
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

impl Dispatch<WlSeat, ()> for PasteReader {
    fn event(_: &mut Self, _: &WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ExtDataControlManagerV1, ()> for PasteReader {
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

impl Dispatch<ExtDataControlDeviceV1, ()> for PasteReader {
    fn event(
        state: &mut Self,
        _: &ExtDataControlDeviceV1,
        event: DeviceEvent,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            // Each new offer's `offer` events follow right after it, so start fresh
            DeviceEvent::DataOffer { .. } => state.mime.reset(),
            DeviceEvent::Selection { id } => state.clipboard = id.map(|offer| (offer, state.mime.get_best_mime())),
            // Note: The primary selection (middle click) isn't wanted, but its offer must still be cleaned up
            DeviceEvent::PrimarySelection { id: Some(offer) } => offer.destroy(),
            _ => {}
        }
    }

    wayland_client::event_created_child!(PasteReader, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ExtDataControlOfferV1, ()> for PasteReader {
    fn event(
        state: &mut Self,
        _: &ExtDataControlOfferV1,
        event: ext_data_control_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = event {
            state.mime.report_mime(&mime_type);
        }
    }
}
