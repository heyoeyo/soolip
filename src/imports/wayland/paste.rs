//! Reads the current clipboard text using the ext-data-control protocol
//!
//! This is done lazily (only if the user actually pastes). This avoids additional work on startup, which is
//! preferred as pasting into the launcher is expected to be pretty rare.
//!
//! A paste opens a short-lived second connection to the compositor (using our own connection.rs/protocol.rs layers),
//! so the launcher's main event loop and state are untouched. The steps are:
//!   1. Roundtrip: get_registry makes the compositor list its globals, from which we pick the data-control manager and
//!      a seat
//!   2. Bind both, then create a data-control device. This makes the compositor immediately announce the current
//!      clipboard (`data_offer`, some `offer` events, then `selection`), which a second roundtrip is enough to collect
//!   3. Ask the owner to write the text into a pipe for us to read (the data never travels over the socket)

use std::io;
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

use crate::imports;
use imports::wayland::connection::{Connection, Event};
use imports::wayland::data_control::{PreferredSourceMimeType, ReadOutcome, read_pipe_bytes};
use imports::wayland::protocol::{
    self, Global, ext_data_control_device_v1, ext_data_control_manager_v1, ext_data_control_offer_v1, wl_registry,
    wl_seat,
};

// The input line is short, so pasting anything bigger than this is pointless (and reading it could be slow)
const MAX_PASTE_BYTES: usize = 512;
const PASTE_SETUP_TIMEOUT: Duration = Duration::from_millis(250); // For both roundtrips together
const PASTE_READ_TIMEOUT: Duration = Duration::from_millis(150);
const BIND_VERSION: u32 = 1; // Both interfaces are used with nothing newer than their first version

/// Reads the current clipboard text
/// Will error if the compositor lacks support for the ext-data-control protocol or if the clipboard is empty,
/// is too large, or the source doesn't respond in time.
pub fn paste_from_clipboard() -> io::Result<String> {
    let mut conn = Connection::connect()?;
    let setup_deadline = Instant::now() + PASTE_SETUP_TIMEOUT;

    // Roundtrip 1: Find the globals we need
    let registry_id = protocol::get_registry(&mut conn);
    let (mut manager_global, mut seat_global) = (None, None);
    protocol::roundtrip(&mut conn, setup_deadline, |_, mut event| {
        if event.object_id == registry_id && event.opcode == wl_registry::EVT_GLOBAL {
            let global = Global::from_event(&mut event);
            if global.interface == ext_data_control_manager_v1::NAME {
                manager_global = Some(global);
            } else if global.interface == wl_seat::NAME && seat_global.is_none() {
                seat_global = Some(global);
            }
        }
    })?;
    let manager_global = manager_global.ok_or_else(|| io::Error::other("ext-data-control not supported"))?;
    let seat_global = seat_global.ok_or_else(|| io::Error::other("no seat available"))?;

    // Roundtrip 2: Create the device, which triggers the clipboard announcement
    let manager_id = protocol::bind(&mut conn, registry_id, &manager_global, BIND_VERSION);
    let seat_id = protocol::bind(&mut conn, registry_id, &seat_global, BIND_VERSION);
    let device_id = protocol::get_data_device(&mut conn, manager_id, seat_id);

    let mut reader = PasteReader {
        device_id,
        announcing_offer_id: 0,
        mime: PreferredSourceMimeType::new(),
        clipboard: None,
    };
    protocol::roundtrip(&mut conn, setup_deadline, |conn, event| {
        reader.handle_event(conn, event)
    })?;

    let Some((offer_id, mime_str)) = reader.clipboard else {
        return Err(io::Error::other("clipboard is empty"));
    };
    let Some(mime_str) = mime_str else {
        return Err(io::Error::other("clipboard holds no text"));
    };

    // Hand the write end to the source. Sending it closes our copy, otherwise we'd never see end-of-file
    let (mut pipe_reader, pipe_writer) = io::pipe()?;
    protocol::receive(&mut conn, offer_id, mime_str, OwnedFd::from(pipe_writer));
    conn.flush()?; // Requests only sit in a local buffer until flushed, so without this we'd wait forever

    let mut bytes = Vec::with_capacity(MAX_PASTE_BYTES);
    match read_pipe_bytes(&mut pipe_reader, &mut bytes, MAX_PASTE_BYTES, Some(PASTE_READ_TIMEOUT))? {
        ReadOutcome::Read => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        ReadOutcome::TooLarge => Err(io::Error::other(format!(
            "clipboard text is over {MAX_PASTE_BYTES} bytes"
        ))),
    }
}

/// Collects the clipboard announcement during the roundtrip
struct PasteReader {
    device_id: u32,
    announcing_offer_id: u32, // The offer whose `offer` events we're currently receiving
    mime: PreferredSourceMimeType,
    clipboard: Option<(u32, Option<&'static str>)>, // The clipboard's offer id and its best text type
}

impl PasteReader {
    fn handle_event(&mut self, conn: &mut Connection, mut event: Event) {
        if event.object_id == self.device_id {
            match event.opcode {
                // Each new offer's `offer` events follow right after it, so start fresh
                ext_data_control_device_v1::EVT_DATA_OFFER => {
                    self.announcing_offer_id = event.read_object();
                    self.mime.reset();
                }
                ext_data_control_device_v1::EVT_SELECTION => {
                    let offer_id = event.read_object();
                    self.clipboard = (offer_id != 0).then(|| (offer_id, self.mime.get_best_mime()));
                }
                // Note: The primary selection (middle click) isn't wanted, but its offer must still be cleaned up
                ext_data_control_device_v1::EVT_PRIMARY_SELECTION => {
                    let offer_id = event.read_object();
                    if offer_id != 0 {
                        protocol::destroy_offer(conn, offer_id);
                    }
                }
                _ => {}
            }
        } else if event.object_id == self.announcing_offer_id && event.opcode == ext_data_control_offer_v1::EVT_OFFER {
            self.mime.report_mime(&event.read_string());
        }
    }
}
