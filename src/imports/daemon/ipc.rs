//! Lets the clipboard UI ask the clipboard daemon to edit its history (the daemon is the only writer of that file).
//!
//! The requests are sent over the daemon's lock socket (see instance_lock.rs). Each connection carries one request:
//! a header line `<COMMAND> <num_bytes>`, then that many bytes of text, and then the connection is closed.
//! The text is length-prefixed (like the history file) because it can contain anything, including newlines, and it
//! lets the daemon notice a request that was cut off. There's no reply, the UI just assumes it worked.
//!
//! Note: Connecting and closing without sending anything (as `check_is_daemon_running` does) is ignored by the daemon.

use std::io::{self, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::Duration;

use calloop::generic::Generic;
use calloop::{Interest, LoopHandle, Mode, PostAction};

use crate::imports;
use imports::instance_lock::connect_to_daemon;

const ADD_COMMAND: &str = "ADD";
const REMOVE_COMMAND: &str = "REMOVE";

// Entries are never larger than a few KiB, so anything much bigger than this isn't a real request
const MAX_REQUEST_BYTES: u64 = 64 * 1024;
// A real client sends everything right away, so this only matters for a client that connects and then stalls
const READ_TIMEOUT: Duration = Duration::from_millis(100);

/// An edit to the daemon's history, identified by the text of the entry
#[derive(Debug, Clone, PartialEq)]
pub enum DaemonRequest {
    Add(String),    // Records the text as the newest entry (moves it to the top if it's already in the history)
    Remove(String), // Deletes the entry with this text (nothing happens if there isn't one)
}

impl DaemonRequest {
    fn to_bytes(&self) -> Vec<u8> {
        let (command_str, text_str) = match self {
            DaemonRequest::Add(text_str) => (ADD_COMMAND, text_str),
            DaemonRequest::Remove(text_str) => (REMOVE_COMMAND, text_str),
        };
        let mut out_bytes = format!("{command_str} {}\n", text_str.len()).into_bytes();
        out_bytes.extend_from_slice(text_str.as_bytes());
        out_bytes
    }

    /// Reads a request from the full bytes of a connection. None if it's empty, garbled or incomplete
    fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let header_end_idx = bytes.iter().position(|&byte| byte == b'\n')?;
        let header_str = std::str::from_utf8(&bytes[..header_end_idx]).ok()?;
        let (command_str, num_bytes_str) = header_str.split_once(' ')?;
        let num_bytes: usize = num_bytes_str.parse().ok()?;

        // Note: The text must be exactly as long as promised (shorter means cut off, longer means garbled)
        let body_bytes = &bytes[header_end_idx + 1..];
        if body_bytes.len() != num_bytes {
            return None;
        }
        let text_str = std::str::from_utf8(body_bytes).ok()?.to_string();
        match command_str {
            ADD_COMMAND => Some(DaemonRequest::Add(text_str)),
            REMOVE_COMMAND => Some(DaemonRequest::Remove(text_str)),
            _ => None,
        }
    }
}

/// Sends a request to the clipboard daemon. Fails (with a connection error) if the daemon isn't running
pub fn send_request(request: &DaemonRequest) -> io::Result<()> {
    let mut stream = connect_to_daemon()?;
    stream.write_all(&request.to_bytes())
    // Note: The stream closes when it's dropped here, which is what tells the daemon the request is complete
}

/// Reads one request from a connection (until the client closes it). None if there wasn't a valid one
fn read_request(mut stream: UnixStream) -> Option<DaemonRequest> {
    stream.set_read_timeout(Some(READ_TIMEOUT)).ok()?;
    let mut request_bytes = Vec::new();
    // Note: Reading one byte past the max means a too-large request is cut short and then fails to parse
    (&mut stream)
        .take(MAX_REQUEST_BYTES + 1)
        .read_to_end(&mut request_bytes)
        .ok()?;
    DaemonRequest::from_bytes(&request_bytes)
}

/// Makes the event loop pass on any requests that arrive on the daemon's lock socket.
/// This takes over the lock listener, so it stays held for as long as the loop (and so the process) lives.
/// Note: Reading a request blocks the loop for (at most) the read timeout, which is fine for something this rare
pub fn insert_request_source<D: 'static>(
    loop_handle: &LoopHandle<'static, D>,
    lock_listener: UnixListener,
    mut on_request: impl FnMut(&mut D, DaemonRequest) + 'static,
) {
    lock_listener
        .set_nonblocking(true)
        .expect("Failed to set the daemon lock to non-blocking");
    loop_handle
        .insert_source(
            Generic::new(lock_listener, Interest::READ, Mode::Level),
            move |_, listener, state| {
                // Note: Level-triggered, so every waiting connection is accepted here (until there are none left)
                loop {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            if let Some(request) = read_request(stream) {
                                on_request(state, request);
                            }
                        }
                        Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                        Err(err) => {
                            eprintln!("Failed to accept a daemon request: {err}");
                            break;
                        }
                    }
                }
                Ok(PostAction::Continue)
            },
        )
        .expect("Failed to insert daemon lock into event loop");
}

#[cfg(test)]
mod tests {
    use super::DaemonRequest;

    #[test]
    fn requests_round_trip_including_awkward_text() {
        for text_str in ["plain", "two\nlines\n", "", "1 2\n3 4", "ünï 🦀", "ADD 3\nabc"] {
            for request in [
                DaemonRequest::Add(text_str.to_string()),
                DaemonRequest::Remove(text_str.to_string()),
            ] {
                assert_eq!(DaemonRequest::from_bytes(&request.to_bytes()), Some(request));
            }
        }
    }

    #[test]
    fn bad_requests_are_rejected() {
        for bad_bytes in [
            &b""[..],           // Connect-and-close
            b"ADD 3\nab",       // Cut off
            b"ADD 3\nabcd",     // Longer than promised
            b"ADD three\nabc",  // Bad length
            b"ADD 3",           // No body
            b"PURGE 3\nabc",    // Unknown command
            b"ADD 2\n\xff\xfe", // Not utf-8
            b"ADD\nabc",        // No length
        ] {
            assert_eq!(DaemonRequest::from_bytes(bad_bytes), None, "{bad_bytes:?}");
        }
    }
}
