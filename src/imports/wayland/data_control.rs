//! Helpers for reading text out of ext-data-control offers, shared by the clipboard daemon and the launcher's paste.
//!
//! An offer announces its available MIME types with `offer` events. The data itself is never sent over the Wayland
//! socket. Instead we hand the source app a pipe (via `receive`) and read from it.

use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

use crate::imports;
use imports::wayland::connection::{Connection, Event, wait_readable};
use imports::wayland::protocol::{self, ext_data_control_device_v1, ext_data_control_offer_v1};

// Text-like MIME types we're willing to read, in order of preference
const TEXT_MIME_PREFERENCE: &[&str] = &["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "text/uri-list"];

// Password managers add this MIME type to signal 'don't record this'
const PASSWORD_HINT_MIME: &str = "x-kde-passwordManagerHint";

/// Records the preferred mimetype from a copy-source
/// Sources report their supported mimetypes (e.g. text/plain, image/png, etc.), one after another, whenever
/// they offer data. This structure holds the 'best mimetype' seen so far, as an index into our preferences
struct PreferredSourceMimeType {
    best_idx: Option<usize>, // Index into TEXT_MIME_PREFERENCE of the best text type seen (lower is better)
    has_password_hint: bool, // True if the source flagged the content as a password
}

impl PreferredSourceMimeType {
    pub fn new() -> Self {
        Self { best_idx: None, has_password_hint: false }
    }

    pub fn reset(&mut self) {
        self.best_idx = None;
        self.has_password_hint = false;
    }

    /// Takes one mimetype reported by the source (call this for each `offer` event)
    pub fn report_mime(&mut self, mime_str: &str) {
        // Flag cases where source may be a password
        // -> Note we can't just clear best_idx, since a follow-up mimetype could re-fill it
        if mime_str == PASSWORD_HINT_MIME {
            self.has_password_hint = true;
            return;
        }

        // Keep the given mimetype if it's more preferred than anything we've seen so far
        if let Some(new_idx) = TEXT_MIME_PREFERENCE
            .iter()
            .position(|preferred_str| *preferred_str == mime_str)
        {
            let is_better_match = self.best_idx.is_none_or(|best_idx| new_idx < best_idx);
            if is_better_match {
                self.best_idx = Some(new_idx);
            }
        }
    }

    pub fn get_best_mime(&self) -> Option<&'static str> {
        self.best_idx.map(|idx| TEXT_MIME_PREFERENCE[idx])
    }

    pub fn has_password_hint(&self) -> bool {
        self.has_password_hint
    }
}

/// The offer that's now the clipboard, and what its source said about it
pub struct Selection {
    pub offer_id: u32, // The caller must destroy this once done with it (see `protocol::destroy_offer`)
    pub mime: Option<&'static str>, // The best text type on offer (None if it has no text)
    pub has_password_hint: bool,
}

/// What a data-control device event means for someone following the clipboard
pub enum ClipboardUpdate {
    NewSource, // A new copy source appeared (its `offer` events are being tracked)
    Cleared,
    Selection(Selection),
    Finished, // The device is dead, nothing more will ever arrive on it
}

/// Follows the events of one data-control device, which announces the clipboard as: `data_offer` (a new offer
/// object), several `offer` events (one per MIME type) and then `selection` (this offer is now the clipboard)
pub struct ClipboardTracker {
    device_id: u32,
    announcing_offer_id: u32,      // The offer whose `offer` events we're currently receiving
    mime: PreferredSourceMimeType, // Summary of the offer currently being announced
}

impl ClipboardTracker {
    pub fn new(device_id: u32) -> Self {
        Self {
            device_id,
            announcing_offer_id: 0,
            mime: PreferredSourceMimeType::new(),
        }
    }

    /// Handles one event from the compositor, returning what it means for the clipboard (if anything).
    /// Note: Every offer must be destroyed eventually. Primary selection offers are destroyed here, a `Selection`'s
    /// offer is left to the caller, since it still has to be read
    pub fn handle_event(&mut self, conn: &mut Connection, mut event: Event) -> Option<ClipboardUpdate> {
        if event.object_id == self.device_id {
            match event.opcode {
                // Each new offer's `offer` events follow right after it, so start fresh
                ext_data_control_device_v1::EVT_DATA_OFFER => {
                    self.announcing_offer_id = event.read_object();
                    self.mime.reset();
                    Some(ClipboardUpdate::NewSource)
                }
                ext_data_control_device_v1::EVT_SELECTION => {
                    let offer_id = event.read_object();
                    if offer_id == 0 {
                        return Some(ClipboardUpdate::Cleared);
                    }
                    Some(ClipboardUpdate::Selection(Selection {
                        offer_id,
                        mime: self.mime.get_best_mime(),
                        has_password_hint: self.mime.has_password_hint(),
                    }))
                }
                // Note: The primary selection (middle click) isn't wanted, but its offer must still be cleaned up
                ext_data_control_device_v1::EVT_PRIMARY_SELECTION => {
                    self.mime.reset();
                    let offer_id = event.read_object();
                    if offer_id != 0 {
                        protocol::destroy_offer(conn, offer_id);
                    }
                    None
                }
                ext_data_control_device_v1::EVT_FINISHED => Some(ClipboardUpdate::Finished),
                _ => None,
            }
        } else if event.is(self.announcing_offer_id, ext_data_control_offer_v1::EVT_OFFER) {
            // A copy-source reporting one of its supported data types
            self.mime.report_mime(&event.read_string());
            None
        } else {
            None
        }
    }
}

/// What came out of reading an offer. Too large isn't an I/O error, but an expected reason to skip an entry
pub enum ReadOutcome {
    Read,
    TooLarge,
}

/// Asks the source app to write the offer's data (as the given MIME type) into a pipe, and reads it into `out_buf`
/// Reading stops early once more than `max_bytes` have arrived. If `timeout` is given and the source hasn't
/// finished in time, this errors with `TimedOut`. With no timeout it waits as long as the source keeps the pipe open
pub fn read_offer_bytes(
    conn: &mut Connection,
    offer_id: u32,
    mime_str: &str,
    out_buf: &mut Vec<u8>,
    max_bytes: usize,
    timeout: Option<Duration>,
) -> io::Result<ReadOutcome> {
    // Sending the write end to the source closes our copy, otherwise we'd never see end-of-file
    let (mut reader, writer) = io::pipe()?;
    protocol::receive(conn, offer_id, mime_str, OwnedFd::from(writer));

    // Note: The request only sits in a local buffer until flushed, so without this we'd wait forever
    conn.flush()?;

    read_pipe_bytes(&mut reader, out_buf, max_bytes, timeout)
}

/// Reads from the read end of a pipe (whose write end went to a copy-source) until it closes, into `out_buf`.
/// Limits and timeout behave as in `read_offer_bytes`
pub fn read_pipe_bytes(
    reader: &mut io::PipeReader,
    out_buf: &mut Vec<u8>,
    max_bytes: usize,
    timeout: Option<Duration>,
) -> io::Result<ReadOutcome> {
    out_buf.clear();
    let deadline = timeout.map(|duration| Instant::now() + duration);
    let mut chunk = [0u8; 512];
    loop {
        // Wait until the source has written something (or closed the pipe), so the read below can't stall us
        if !wait_readable(&*reader, deadline)? {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "clipboard source took too long",
            ));
        }

        let num_read = reader.read(&mut chunk)?;
        if num_read == 0 {
            return Ok(ReadOutcome::Read);
        }
        out_buf.extend_from_slice(&chunk[..num_read]);
        if out_buf.len() > max_bytes {
            return Ok(ReadOutcome::TooLarge);
        }
    }
}
