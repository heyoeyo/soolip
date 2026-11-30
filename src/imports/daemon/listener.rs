//! Listens for clipboard changes using the ext-data-control protocol.
//!
//! Unlike the core `wl_data_device`, data-control reports selection changes without needing keyboard focus.
//! A change arrives as a sequence of events: `data_offer` (a new offer object), several `offer` events (one
//! per available MIME type) and then `selection` (this offer is now the clipboard). The data itself is never
//! sent over the Wayland socket. Instead we hand the source app a pipe (via `receive`) and read from it.

use wayland_client::globals::GlobalList;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{Connection, Proxy, QueueHandle};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_device_v1::ExtDataControlDeviceV1;
use wayland_protocols::ext::data_control::v1::client::ext_data_control_manager_v1::ExtDataControlManagerV1;
use wayland_protocols::ext::data_control::v1::client::ext_data_control_offer_v1::ExtDataControlOfferV1;

use crate::imports;
use imports::daemon::state::ClipboardDaemonState;
use imports::system_access::show_notification;
use imports::wayland::data_control::{PreferredSourceMimeType, ReadOutcome, read_offer_bytes};

// Copies larger than this are ignored (the blocking read would otherwise stall the launcher)
const MAX_ENTRY_BYTES: usize = 5 * 1024;
const MIN_ENTRY_BYTES: usize = 3;

pub(super) struct ClipboardListener {
    _manager: ExtDataControlManagerV1,    // Kept alive so the device stays valid
    _device: ExtDataControlDeviceV1,      // Delivers the clipboard events
    source_mime: PreferredSourceMimeType, // Summary of the offer currently being announced
    read_buf: Vec<u8>,                    // Re-used for the bytes of each copy, so its capacity is kept between copies
}

impl ClipboardListener {
    /// Binds the data-control manager and starts listening. Returns `None` if the compositor lacks support.
    pub(super) fn new(global_list: &GlobalList, seat: &WlSeat, qh: &QueueHandle<ClipboardDaemonState>) -> Option<Self> {
        let manager: ExtDataControlManagerV1 =
            match global_list.bind(qh, 1..=ExtDataControlManagerV1::interface().version, ()) {
                Ok(manager) => manager,
                Err(err) => {
                    eprintln!("Clipboard history unavailable, ext-data-control not supported: {err}");
                    return None;
                }
            };
        let device = manager.get_data_device(seat, qh, ());
        Some(Self {
            _manager: manager,
            _device: device,
            source_mime: PreferredSourceMimeType::new(),
            read_buf: Vec::with_capacity(4096),
        })
    }

    /// Triggered when there's a new source for copying (e.g. focusing some other program)
    pub(super) fn on_changed_copy_source(&mut self) {
        daemon_log!("Changed copy source");
        self.source_mime.reset();
    }

    /// Triggered by a copy-source reporting it's supported data types, called once for each mimetype
    pub(super) fn on_report_source_mime(&mut self, mime_str: &str) {
        self.source_mime.report_mime(mime_str);
    }

    /// Triggered on 'primary selection' event. We don't track this but have to clean it up
    pub(super) fn on_middle_click_paste_event(&mut self, offer: Option<ExtDataControlOfferV1>) {
        self.source_mime.reset();
        if let Some(offer) = offer {
            offer.destroy();
        }
    }

    /// Meant to be called when a new clipboard 'copy event' occurs.
    /// This makes a copy of the data, so that we can store it in a history for re-use
    /// Returns the copied text or None if there's nothing worth recording (cleared, password, non-text, errors)
    pub(super) fn record_newest_clipboard_data(
        &mut self,
        offer: Option<ExtDataControlOfferV1>,
        conn: &Connection,
    ) -> Option<&str> {
        let Some(offer) = offer else {
            daemon_log!("Clipboard cleared");
            return None;
        };

        let mut has_read_bytes = false;
        if self.source_mime.has_password_hint() {
            daemon_log!("Copy event - skipping entry (flagged as a password)");
        } else if let Some(mime_str) = self.source_mime.get_best_mime() {
            match read_offer_bytes(&offer, mime_str, conn, &mut self.read_buf, MAX_ENTRY_BYTES, None) {
                Ok(ReadOutcome::Read) if self.read_buf.len() < MIN_ENTRY_BYTES => {
                    daemon_log!("Copy event - skipping entry (too small)")
                }
                Ok(ReadOutcome::Read) => {
                    daemon_log!("Copy event ({mime_str}): {} bytes", self.read_buf.len());
                    has_read_bytes = true;
                }
                Ok(ReadOutcome::TooLarge) => {
                    eprintln!("Copy event - skipping entry (larger than {MAX_ENTRY_BYTES} bytes)");
                    if imports::config::debug::PRINT_DAEMON_MSGS {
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
        offer.destroy();
        if !has_read_bytes {
            return None;
        }

        match std::str::from_utf8(&self.read_buf) {
            Ok(text_str) => Some(text_str),
            Err(err) => {
                eprintln!("Copy event - skipping entry (invalid UTF-8: {err})");
                if imports::config::debug::PRINT_DAEMON_MSGS {
                    show_notification("Clipboard entry skipped", "The copied text wasn't valid UTF-8", 5000);
                }
                None
            }
        }
    }
}
