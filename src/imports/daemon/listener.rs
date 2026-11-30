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
use imports::wayland::data_control::{PreferredSourceMimeType, ReadOutcome, read_offer_bytes};
use imports::wayland::protocol::{
    self, Global, ext_data_control_device_v1, ext_data_control_manager_v1, ext_data_control_offer_v1, wl_registry,
    wl_seat,
};

// Copies larger than this are ignored (the blocking read would otherwise stall the launcher)
const MAX_ENTRY_BYTES: usize = 5 * 1024;
const MIN_ENTRY_BYTES: usize = 3;
const SETUP_TIMEOUT: Duration = Duration::from_secs(1);
const READ_TIMEOUT: Duration = Duration::from_secs(1); // The loop is stalled while waiting, so don't wait forever
const BIND_VERSION: u32 = 1; // Both interfaces are used with nothing newer than their first version

pub(super) struct ClipboardListener {
    device_id: u32,                       // The data-control device, which delivers the clipboard events
    announcing_offer_id: u32,             // The offer whose `offer` events we're currently receiving
    source_mime: PreferredSourceMimeType, // Summary of the offer currently being announced
    read_buf: Vec<u8>,                    // Re-used for the bytes of each copy, so its capacity is kept between copies
}

impl ClipboardListener {
    /// Binds the data-control manager and starts listening. Returns `None` if the compositor lacks support.
    /// Note: The compositor will immediately announce the current clipboard, which arrives through `handle_event`
    pub(super) fn new(conn: &mut Connection) -> Option<Self> {
        // Roundtrip: Find the globals we need
        let registry_id = protocol::get_registry(conn);
        let (mut manager_global, mut seat_global) = (None, None);
        let deadline = Instant::now() + SETUP_TIMEOUT;
        let roundtrip_result = protocol::roundtrip(conn, deadline, |_, mut event| {
            if event.object_id == registry_id && event.opcode == wl_registry::EVT_GLOBAL {
                let global = Global::from_event(&mut event);
                if global.interface == ext_data_control_manager_v1::NAME {
                    manager_global = Some(global);
                } else if global.interface == wl_seat::NAME && seat_global.is_none() {
                    seat_global = Some(global);
                }
            }
        });
        if let Err(err) = roundtrip_result {
            eprintln!("Failed to get the compositor's globals: {err}");
            return None;
        }
        let Some(manager_global) = manager_global else {
            eprintln!("Clipboard history unavailable, ext-data-control not supported");
            return None;
        };
        let Some(seat_global) = seat_global else {
            eprintln!("Clipboard history unavailable, no seat available");
            return None;
        };

        // Note: The seat is only needed to ask for a clipboard device, so we never react to its events
        let manager_id = protocol::bind(conn, registry_id, &manager_global, BIND_VERSION);
        let seat_id = protocol::bind(conn, registry_id, &seat_global, BIND_VERSION);
        let device_id = protocol::get_data_device(conn, manager_id, seat_id);
        if let Err(err) = conn.flush() {
            eprintln!("Failed to set up the clipboard device: {err}");
            return None;
        }

        Some(Self {
            device_id,
            announcing_offer_id: 0,
            source_mime: PreferredSourceMimeType::new(),
            read_buf: Vec::with_capacity(4096),
        })
    }

    /// Handles one event from the compositor. If it completes a new copy worth recording, returns the copied text.
    pub(super) fn handle_event(&mut self, conn: &mut Connection, mut event: Event) -> Option<&str> {
        if event.object_id == self.device_id {
            match event.opcode {
                // A new copy source appears (e.g. focusing some other program). Its `offer` events follow right after
                ext_data_control_device_v1::EVT_DATA_OFFER => {
                    daemon_log!("Changed copy source");
                    self.announcing_offer_id = event.read_object();
                    self.source_mime.reset();
                }
                ext_data_control_device_v1::EVT_SELECTION => {
                    let offer_id = event.read_object();
                    return self.record_newest_clipboard_data((offer_id != 0).then_some(offer_id), conn);
                }
                // Note: We don't track the primary selection (middle click), but its offer must still be cleaned up
                ext_data_control_device_v1::EVT_PRIMARY_SELECTION => {
                    self.source_mime.reset();
                    let offer_id = event.read_object();
                    if offer_id != 0 {
                        protocol::destroy_offer(conn, offer_id);
                    }
                }
                ext_data_control_device_v1::EVT_FINISHED => {
                    // Note: Nothing more will ever arrive on this device, so there's no point staying alive
                    eprintln!("Clipboard data device is no longer valid, exiting");
                    std::process::exit(1);
                }
                _ => {}
            }
        } else if event.object_id == self.announcing_offer_id && event.opcode == ext_data_control_offer_v1::EVT_OFFER {
            // A copy-source reporting one of its supported data types
            self.source_mime.report_mime(&event.read_string());
        }
        None
    }

    /// Called when a new clipboard 'copy event' occurs.
    /// This makes a copy of the data, so that we can store it in a history for re-use
    /// Returns the copied text or None if there's nothing worth recording (cleared, password, non-text, errors)
    fn record_newest_clipboard_data(&mut self, offer_id: Option<u32>, conn: &mut Connection) -> Option<&str> {
        let Some(offer_id) = offer_id else {
            daemon_log!("Clipboard cleared");
            return None;
        };

        let mut has_read_bytes = false;
        if self.source_mime.has_password_hint() {
            daemon_log!("Copy event - skipping entry (flagged as a password)");
        } else if let Some(mime_str) = self.source_mime.get_best_mime() {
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
