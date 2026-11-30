//! Listens for clipboard changes using the ext-data-control protocol.
//!
//! Unlike the core `wl_data_device`, data-control reports selection changes without needing keyboard focus.
//! A change arrives as a sequence of events: `data_offer` (a new offer object), several `offer` events (one
//! per available MIME type) and then `selection` (this offer is now the clipboard). The data itself is never
//! sent over the Wayland socket. Instead we hand the source app a pipe (via `receive`) and read from it.

use std::time::{Duration, Instant};

use crate::imports;
use imports::config::debug::PRINT_DAEMON_MSGS;
use imports::system_access::show_notification;
use imports::wayland::connection::{Connection, Event};
use imports::wayland::data_control::{ClipboardTracker, ClipboardUpdate, ReadOutcome, Selection, read_offer_bytes};
use imports::wayland::protocol::{self, ext_data_control_manager_v1, wl_seat};

// Copies larger than this are ignored (the blocking read would otherwise stall the launcher)
const MAX_ENTRY_BYTES: usize = 5 * 1024;
const MIN_ENTRY_BYTES: usize = 3;
const SETUP_TIMEOUT: Duration = Duration::from_secs(1);
const READ_TIMEOUT: Duration = Duration::from_secs(1); // The loop is stalled while waiting, so don't wait forever
const BIND_VERSIONS: (u32, u32) = (1, 1); // Both interfaces are used with nothing newer than their first version

pub(super) struct ClipboardListener {
    tracker: ClipboardTracker, // Follows the data-control device's clipboard events
    read_buf: Vec<u8>,         // Re-used for the bytes of each copy, so its capacity is kept between copies
}

impl ClipboardListener {
    /// Binds the data-control manager and starts listening. Returns `None` if the compositor lacks support.
    /// Note: The compositor will immediately announce the current clipboard, which arrives through `handle_event`
    pub(super) fn new(conn: &mut Connection) -> Option<Self> {
        // Roundtrip: Find the globals we need
        let globals = match protocol::discover_globals(conn, Instant::now() + SETUP_TIMEOUT) {
            Ok(globals) => globals,
            Err(err) => {
                eprintln!("Failed to get the compositor's globals: {err}");
                return None;
            }
        };
        let bind = |conn: &mut Connection, interface: &str| match globals.bind(conn, interface, BIND_VERSIONS) {
            Ok(id) => Some(id),
            Err(err) => {
                eprintln!("Clipboard history unavailable, {interface}: {err}");
                None
            }
        };
        let manager_id = bind(conn, ext_data_control_manager_v1::NAME)?;
        // Note: The seat is only needed to ask for a clipboard device, so we never react to its events
        let seat_id = bind(conn, wl_seat::NAME)?;
        let device_id = protocol::get_data_device(conn, manager_id, seat_id);
        if let Err(err) = conn.flush() {
            eprintln!("Failed to set up the clipboard device: {err}");
            return None;
        }

        Some(Self {
            tracker: ClipboardTracker::new(device_id),
            read_buf: Vec::with_capacity(4096),
        })
    }

    /// Handles one event from the compositor. If it completes a new copy worth recording, returns the copied text.
    pub(super) fn handle_event(&mut self, conn: &mut Connection, event: Event) -> Option<&str> {
        match self.tracker.handle_event(conn, event)? {
            // E.g. focusing some other program
            ClipboardUpdate::NewSource => daemon_log!("Changed copy source"),
            ClipboardUpdate::Cleared => daemon_log!("Clipboard cleared"),
            ClipboardUpdate::Selection(selection) => return self.record_newest_clipboard_data(selection, conn),
            ClipboardUpdate::Finished => {
                // Note: Nothing more will ever arrive on this device, so there's no point staying alive
                eprintln!("Clipboard data device is no longer valid, exiting");
                std::process::exit(1);
            }
        }
        None
    }

    /// Called when a new clipboard 'copy event' occurs.
    /// This makes a copy of the data, so that we can store it in a history for re-use
    /// Returns the copied text or None if there's nothing worth recording (password, non-text, errors)
    fn record_newest_clipboard_data(&mut self, selection: Selection, conn: &mut Connection) -> Option<&str> {
        let offer_id = selection.offer_id;
        let mut has_read_bytes = false;
        if selection.has_password_hint {
            daemon_log!("Copy event - skipping entry (flagged as a password)");
        } else if let Some(mime_str) = selection.mime {
            let read_result = read_offer_bytes(
                conn,
                offer_id,
                mime_str,
                &mut self.read_buf,
                MAX_ENTRY_BYTES,
                Some(READ_TIMEOUT),
            );
            match read_result {
                Ok(ReadOutcome::Read) if self.read_buf.len() < MIN_ENTRY_BYTES => {
                    daemon_log!("Copy event - skipping entry (too small)")
                }
                Ok(ReadOutcome::Read) => {
                    daemon_log!("Copy event ({mime_str}): {} bytes", self.read_buf.len());
                    has_read_bytes = true;
                }
                Ok(ReadOutcome::TooLarge) => {
                    eprintln!("Copy event - skipping entry (larger than {MAX_ENTRY_BYTES} bytes)");
                    if PRINT_DAEMON_MSGS {
                        let body_str = format!("The copied text is larger than {} KiB", MAX_ENTRY_BYTES / 1024);
                        show_notification("Clipboard entry skipped", &body_str, 5000);
                    }
                }
                Err(err) => eprintln!("Failed to read copy event: {err}"),
            }
        } else {
            daemon_log!("Copy event - skipping entry (no text format offered)");
        }

        // Offers are one-shot, so we're done with this one either way
        protocol::destroy_offer(conn, offer_id);
        if !has_read_bytes {
            return None;
        }

        match std::str::from_utf8(&self.read_buf) {
            Ok(text_str) => Some(text_str),
            Err(err) => {
                eprintln!("Copy event - skipping entry (invalid UTF-8: {err})");
                if PRINT_DAEMON_MSGS {
                    show_notification("Clipboard entry skipped", "The copied text wasn't valid UTF-8", 5000);
                }
                None
            }
        }
    }
}
