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
use std::time::{Duration, Instant};

use crate::imports;
use imports::wayland::connection::Connection;
use imports::wayland::data_control::{ClipboardTracker, ClipboardUpdate, ReadOutcome, Selection, read_offer_bytes};
use imports::wayland::protocol::{self, Globals, ext_data_control_manager_v1, wl_seat};

// The input line is short, so pasting anything bigger than this is pointless (and reading it could be slow)
const MAX_PASTE_BYTES: usize = 512;
const PASTE_SETUP_TIMEOUT: Duration = Duration::from_millis(250); // For both roundtrips together
const PASTE_READ_TIMEOUT: Duration = Duration::from_millis(150);
const BIND_VERSIONS: (u32, u32) = (1, 1); // Both interfaces are used with nothing newer than their first version

/// Reads the current clipboard text
/// Will error if the compositor lacks support for the ext-data-control protocol or if the clipboard is empty,
/// is too large, or the source doesn't respond in time.
pub fn paste_from_clipboard() -> io::Result<String> {
    let mut conn = Connection::connect()?;
    let setup_deadline = Instant::now() + PASTE_SETUP_TIMEOUT;

    // Roundtrip 1: Find the globals we need
    let globals = protocol::discover_globals(&mut conn, setup_deadline)?;

    // Roundtrip 2: Create the device, which triggers the clipboard announcement
    let manager_id = bind_or_error(&globals, &mut conn, ext_data_control_manager_v1::NAME)?;
    let seat_id = bind_or_error(&globals, &mut conn, wl_seat::NAME)?;
    let device_id = protocol::get_data_device(&mut conn, manager_id, seat_id);

    let mut tracker = ClipboardTracker::new(device_id);
    let mut clipboard = None;
    protocol::roundtrip(&mut conn, setup_deadline, |conn, event| {
        match tracker.handle_event(conn, event) {
            Some(ClipboardUpdate::Selection(selection)) => clipboard = Some(selection),
            Some(ClipboardUpdate::Cleared) => clipboard = None,
            _ => {}
        }
    })?;

    let Some(selection) = clipboard else {
        return Err(io::Error::other("clipboard is empty"));
    };

    let result = read_selection_text(&mut conn, &selection);

    // Offers are one-shot, so we're done with it whatever happened. Best effort, a failure here changes nothing
    protocol::destroy_offer(&mut conn, selection.offer_id);
    let _ = conn.flush();
    result
}

/// Asks the source to write the selection's text into a pipe, and reads it
fn read_selection_text(conn: &mut Connection, selection: &Selection) -> io::Result<String> {
    let Some(mime_str) = selection.mime else {
        return Err(io::Error::other("clipboard holds no text"));
    };

    let mut bytes = Vec::with_capacity(MAX_PASTE_BYTES);
    match read_offer_bytes(
        conn,
        selection.offer_id,
        mime_str,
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

fn bind_or_error(globals: &Globals, conn: &mut Connection, interface: &str) -> io::Result<u32> {
    globals
        .bind(conn, interface, BIND_VERSIONS)
        .map_err(|err| io::Error::other(format!("{interface}: {err}")))
}
