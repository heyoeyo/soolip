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
use imports::launcher_state::LauncherState;

// Text-like MIME types we're willing to read, in order of preference
const TEXT_MIME_PREFERENCE: &[&str] = &["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "text/uri-list"];

// Password managers add this MIME type to signal 'don't record this'
const PASSWORD_HINT_MIME: &str = "x-kde-passwordManagerHint";

// Copies larger than this are ignored (the blocking read would otherwise stall the launcher)
const MAX_ENTRY_BYTES: u64 = 1024 * 1024;
const MIN_ENTRY_BYTES: u64 = 3;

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

pub struct ClipboardListener {
    _manager: ExtDataControlManagerV1,    // Kept alive so the device stays valid
    _device: ExtDataControlDeviceV1,      // Delivers the clipboard events
    source_mime: PreferredSourceMimeType, // Summary of the offer currently being announced
}

impl ClipboardListener {
    /// Binds the data-control manager and starts listening. Returns `None` if the compositor lacks support.
    pub fn new(global_list: &GlobalList, seat: &WlSeat, qh: &QueueHandle<LauncherState>) -> Option<Self> {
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
        })
    }

    /// Triggered when there's a new source for copying (e.g. focusing some other program)
    pub fn on_changed_copy_source(&mut self) {
        println!("DEBUG - CHANGED COPY SOURCE");
        self.source_mime.reset();
    }

    /// Triggered by a copy-source reporting it's supported data types, called once for each mimetype
    pub fn on_report_source_mime(&mut self, mime_str: &str) {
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

    /// Triggered by user copying data (e.g. Ctrl+C) in some other program
    pub fn on_copy_event(&mut self, offer: Option<ExtDataControlOfferV1>, conn: &Connection) {
        let Some(offer) = offer else {
            println!("DEBUG - Clipboard cleared");
            return;
        };

        if self.source_mime.has_password_hint {
            println!("Copy event - skipping entry (flagged as a password)");
        } else if let Some(best_idx) = self.source_mime.best_idx {
            let mime_str = TEXT_MIME_PREFERENCE[best_idx];
            match read_offer_text(&offer, mime_str, conn) {
                Ok(text_str) => println!("Copy event ({mime_str}): {text_str:?}"),
                Err(err) => eprintln!("Failed to read copy event: {err}"),
            }
        } else {
            println!("Copy event - skipping entry (no text format offered)");
        }

        // Offers are one-shot, so we're done with this one either way
        offer.destroy();
    }

    /// Triggered on 'primary selection' event. We don't track this but have to clean it up
    pub fn on_middle_click_paste_event(&mut self, offer: Option<ExtDataControlOfferV1>) {
        self.source_mime.reset();
        if let Some(offer) = offer {
            offer.destroy();
        }
    }
}

/// Asks the source app to write the offer's data (as the given MIME type) into a pipe, then reads it all.
/// Note: This blocks until the source closes its end of the pipe
fn read_offer_text(offer: &ExtDataControlOfferV1, mime_str: &str, conn: &Connection) -> std::io::Result<String> {
    let (reader, writer) = std::io::pipe()?;
    offer.receive(mime_str.to_string(), writer.as_fd());

    // Note: Our copy of the write end must be closed, otherwise we'd never see end-of-file
    drop(writer);

    // Note: The request only sits in a local buffer until flushed, so without this we'd wait forever
    conn.flush().map_err(std::io::Error::other)?;

    let mut bytes = Vec::new();
    reader.take(MAX_ENTRY_BYTES + 1).read_to_end(&mut bytes)?;
    let num_bytes = bytes.len() as u64;
    if num_bytes > MAX_ENTRY_BYTES {
        return Err(std::io::Error::other("entry too large"));
    } else if num_bytes < MIN_ENTRY_BYTES {
        return Err(std::io::Error::other("skipped small entry"));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
