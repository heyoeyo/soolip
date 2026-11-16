//! Listens for clipboard changes using the ext-data-control protocol.
//!
//! Unlike the core `wl_data_device`, data-control reports selection changes without needing keyboard focus.
//! A change arrives as a sequence of events: `data_offer` (a new offer object), several `offer` events (one
//! per available MIME type) and then `selection` (this offer is now the clipboard). The data itself is never
//! sent over the Wayland socket. Instead we hand the source app a pipe (via `receive`) and read from it.

use std::io::Read;
use std::os::fd::AsFd;

use wayland_client::globals::GlobalList;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{Connection, Proxy, QueueHandle};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_device_v1::ExtDataControlDeviceV1;
use wayland_protocols::ext::data_control::v1::client::ext_data_control_manager_v1::ExtDataControlManagerV1;
use wayland_protocols::ext::data_control::v1::client::ext_data_control_offer_v1::ExtDataControlOfferV1;

use crate::imports;
use imports::daemon::state::ClipboardDaemonState;
use imports::system_access::show_notification;

// Text-like MIME types we're willing to read, in order of preference
const TEXT_MIME_PREFERENCE: &[&str] = &["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "text/uri-list"];

// Password managers add this MIME type to signal 'don't record this'
const PASSWORD_HINT_MIME: &str = "x-kde-passwordManagerHint";

// Copies larger than this are ignored (the blocking read would otherwise stall the launcher)
const MAX_ENTRY_BYTES: u64 = 5 * 1024;
const MIN_ENTRY_BYTES: u64 = 3;

/// What came out of reading a copy. Too large/small aren't I/O errors, but expected reasons to skip an entry
enum ReadOutcome {
    Read,
    TooLarge,
    TooSmall,
}

/// Data type used to record the preferred mimetype from a copy-source
/// Sources will report their supported mimetypes (e.g. text/plain, image/png, etc.),
/// one after another when they get focus/selected data may change.
/// This structure holds the 'best mimetype' that the source reports in terms of an index into preferences
struct PreferredSourceMimeType {
    best_idx: Option<usize>, // Index into TEXT_MIME_PREFERENCE of the best text type seen (lower is better)
    has_password_hint: bool, // True if the source flagged the content as a password
}

impl PreferredSourceMimeType {
    fn new() -> Self {
        Self { best_idx: None, has_password_hint: false }
    }

    fn reset(&mut self) {
        self.best_idx = None;
        self.has_password_hint = false;
    }
}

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
        // Flag cases where source may be a password (we won't store these in history)
        // -> Note we can't just clear the source_mime, since a follow-up mimetype could re-fill it
        if mime_str == PASSWORD_HINT_MIME {
            self.source_mime.has_password_hint = true;
            return;
        }

        // Flag given mimetype if it's more preferred than anything we've seen so far
        if let Some(new_idx) = TEXT_MIME_PREFERENCE
            .iter()
            .position(|preferred_str| *preferred_str == mime_str)
        {
            let is_better_match = self.source_mime.best_idx.is_none_or(|best_idx| new_idx < best_idx);
            if is_better_match {
                self.source_mime.best_idx = Some(new_idx);
            }
        }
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
        if self.source_mime.has_password_hint {
            daemon_log!("Copy event - skipping entry (flagged as a password)");
        } else if let Some(best_idx) = self.source_mime.best_idx {
            let mime_str = TEXT_MIME_PREFERENCE[best_idx];
            match read_offer_bytes(&offer, mime_str, conn, &mut self.read_buf) {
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
                Ok(ReadOutcome::TooSmall) => daemon_log!("Copy event - skipping entry (too small)"),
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

/// Asks the source app to write the offer's data (as the given MIME type) into a pipe
/// Note: This re-uses a stored buffer and blocks until the source closes its end of the pipe
fn read_offer_bytes(
    offer: &ExtDataControlOfferV1,
    mime_str: &str,
    conn: &Connection,
    out_buf: &mut Vec<u8>,
) -> std::io::Result<ReadOutcome> {
    let (reader, writer) = std::io::pipe()?;
    offer.receive(mime_str.to_string(), writer.as_fd());

    // Note: Our copy of the write end must be closed, otherwise we'd never see end-of-file
    drop(writer);

    // Note: The request only sits in a local buffer until flushed, so without this we'd wait forever
    conn.flush().map_err(std::io::Error::other)?;

    out_buf.clear();
    reader.take(MAX_ENTRY_BYTES + 1).read_to_end(out_buf)?;
    let num_bytes = out_buf.len() as u64;
    if num_bytes > MAX_ENTRY_BYTES {
        Ok(ReadOutcome::TooLarge)
    } else if num_bytes < MIN_ENTRY_BYTES {
        Ok(ReadOutcome::TooSmall)
    } else {
        Ok(ReadOutcome::Read)
    }
}
