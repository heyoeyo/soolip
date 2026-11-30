//! Helpers for reading text out of ext-data-control offers, shared by the clipboard daemon and the launcher's paste.
//!
//! An offer announces its available MIME types with `offer` events. The data itself is never sent over the Wayland
//! socket. Instead we hand the source app a pipe (via `receive`) and read from it.

use std::io::{self, Read};
use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use wayland_client::Connection;
use wayland_protocols::ext::data_control::v1::client::ext_data_control_offer_v1::ExtDataControlOfferV1;

// Text-like MIME types we're willing to read, in order of preference
const TEXT_MIME_PREFERENCE: &[&str] = &["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "text/uri-list"];

// Password managers add this MIME type to signal 'don't record this'
const PASSWORD_HINT_MIME: &str = "x-kde-passwordManagerHint";

/// Records the preferred mimetype from a copy-source
/// Sources report their supported mimetypes (e.g. text/plain, image/png, etc.), one after another, whenever
/// they offer data. This structure holds the 'best mimetype' seen so far, as an index into our preferences
pub struct PreferredSourceMimeType {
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

/// What came out of reading an offer. Too large isn't an I/O error, but an expected reason to skip an entry
pub enum ReadOutcome {
    Read,
    TooLarge,
}

/// Asks the source app to write the offer's data (as the given MIME type) into a pipe, and reads it into `out_buf`
/// Reading stops early once more than `max_bytes` have arrived. If `timeout` is given and the source hasn't
/// finished in time, this errors with `TimedOut`. With no timeout it waits as long as the source keeps the pipe open
pub fn read_offer_bytes(
    offer: &ExtDataControlOfferV1,
    mime_str: &str,
    conn: &Connection,
    out_buf: &mut Vec<u8>,
    max_bytes: usize,
    timeout: Option<Duration>,
) -> io::Result<ReadOutcome> {
    let (mut reader, writer) = io::pipe()?;
    offer.receive(mime_str.to_string(), writer.as_fd());

    // Note: Our copy of the write end must be closed, otherwise we'd never see end-of-file
    drop(writer);

    // Note: The request only sits in a local buffer until flushed, so without this we'd wait forever
    conn.flush().map_err(io::Error::other)?;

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
        let poll_timeout = match deadline {
            Some(deadline) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                Some(Timespec {
                    tv_sec: remaining.as_secs() as _,
                    tv_nsec: remaining.subsec_nanos() as _,
                })
            }
            None => None,
        };
        let mut poll_fds = [PollFd::new(&*reader, PollFlags::IN)];
        match poll(&mut poll_fds, poll_timeout.as_ref()) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "clipboard source took too long",
                ));
            }
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => continue,
            Err(err) => return Err(err.into()),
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
