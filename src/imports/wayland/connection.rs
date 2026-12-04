//! The transport layer of our Wayland client: a unix socket to the compositor, plus everything needed to
//! turn bytes on that socket into messages and back. It knows nothing about specific interfaces
//! (wl_registry, wl_surface, ...). Those are just object ids and opcodes to this file.
//!
//! Every Wayland message is:
//!   word 0: the id of the object the message is for
//!   word 1: (total message size in bytes << 16) | opcode      (size includes these 8 header bytes)
//!   then:   the arguments, each padded to a multiple of 4 bytes
//! All words are native-endian u32. A message from us to the compositor is a "request", one from the compositor
//! to us is an "event". File descriptors are never part of the bytes: they travel alongside as SCM_RIGHTS
//! ancillary data on the same sendmsg/recvmsg call, and are matched to messages purely by order.

use std::collections::VecDeque;
use std::env;
use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;
use std::time::Instant;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::net::{
    self, AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, SocketAddrUnix, SocketFlags, SocketType,
};

/// The one object that always exists. Its requests/events are handled here (errors) or in protocol.rs (sync, registry)
pub const DISPLAY_ID: u32 = 1;

const SERVER_ID_START: u32 = 0xff000000; // Ids from here up are picked by the compositor, below are picked by us
const HEADER_BYTES: usize = 8;
const MAX_FDS_PER_MSG: usize = 28; // Control buffer size. We only ever pass a handful (pipe, shm memfd, keymap)
const READ_CHUNK_BYTES: usize = 4096;
const EVENT_BODY_MAX_BYTES: usize = 256; // Largest event body we accept (largest seen in practice is ~60 with header)

// wl_display events, handled inside next_event()
const DISPLAY_EVENT_ERROR: u16 = 0; // (object_id: uint, code: uint, message: string)
const DISPLAY_EVENT_DELETE_ID: u16 = 1; // (id: uint)

pub struct Connection {
    sock: OwnedFd,
    out_bytes: Vec<u8>,        // Encoded requests, not yet sent
    out_fds: Vec<OwnedFd>,     // Fds belonging to those requests
    in_bytes: Vec<u8>,         // Received, but not yet split into events
    in_fds: VecDeque<OwnedFd>, // Received fds, oldest first
    next_id: u32,
    free_ids: Vec<u32>, // Ids the compositor has confirmed (via delete_id) are safe to reuse
}

impl Connection {
    /// Connects to `$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY` (defaulting to `wayland-0`, like libwayland does).
    pub fn connect() -> io::Result<Self> {
        let runtime_dir = env::var_os("XDG_RUNTIME_DIR")
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "XDG_RUNTIME_DIR is not set"))?;
        let display_name = env::var_os("WAYLAND_DISPLAY").unwrap_or_else(|| "wayland-0".into());
        // join() keeps an absolute WAYLAND_DISPLAY as-is, which is what the spec asks for
        let socket_path = Path::new(&runtime_dir).join(display_name);

        let sock = net::socket_with(AddressFamily::UNIX, SocketType::STREAM, SocketFlags::CLOEXEC, None)?;
        net::connect(&sock, &SocketAddrUnix::new(&socket_path)?)?;
        Ok(Self::from_socket(sock))
    }

    /// Wraps an already connected socket (also used by the tests, with one end of a socketpair).
    pub fn from_socket(sock: OwnedFd) -> Self {
        Self {
            sock,
            out_bytes: Vec::new(),
            out_fds: Vec::new(),
            in_bytes: Vec::new(),
            in_fds: VecDeque::new(),
            next_id: DISPLAY_ID + 1, // The client picks ids for objects it creates, counting up from 2
            free_ids: Vec::new(),
        }
    }

    /// The socket, for polling. Readable means call `fill()`.
    pub fn get_fd(&self) -> BorrowedFd<'_> {
        self.sock.as_fd()
    }

    /// Reserves an id for a new object. Use it as the `new_id` argument of the request that creates the object.
    /// Prefers ids that the compositor has released, so a long-running client doesn't keep growing its id space.
    pub fn alloc_id(&mut self) -> u32 {
        if let Some(id) = self.free_ids.pop() {
            return id;
        }
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    // Sending

    /// Starts encoding a request. Nothing is sent until `flush()`.
    /// `conn.request(surface_id, OPCODE).int(0).int(0);` ends (and finalizes the message) at the semicolon.
    pub fn request(&mut self, object_id: u32, opcode: u16) -> Request<'_> {
        let start = self.out_bytes.len();
        self.out_bytes.extend_from_slice(&object_id.to_ne_bytes());
        self.out_bytes.extend_from_slice(&(opcode as u32).to_ne_bytes()); // Size gets patched in when Request drops
        Request { conn: self, start, opcode }
    }

    /// Sends everything queued by `request()`. If the socket's buffer is full, whatever didn't fit stays queued
    /// (check `has_pending_output()` and poll for writability).
    pub fn flush(&mut self) -> io::Result<()> {
        if self.out_fds.len() > MAX_FDS_PER_MSG {
            return Err(io::Error::other("too many fds queued for one flush"));
        }

        while !self.out_bytes.is_empty() {
            let mut control_space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS_PER_MSG))];
            let mut control = SendAncillaryBuffer::new(&mut control_space);
            let borrowed_fds: Vec<BorrowedFd> = self.out_fds.iter().map(|fd| fd.as_fd()).collect();
            if !borrowed_fds.is_empty() {
                control.push(SendAncillaryMessage::ScmRights(&borrowed_fds));
            }

            let io_slices = [IoSlice::new(&self.out_bytes)];
            match net::sendmsg(&self.sock, &io_slices, &mut control, SendFlags::DONTWAIT) {
                Ok(sent) => {
                    self.out_bytes.drain(..sent);
                    // The kernel attaches the fds to the first byte it accepted, so they're delivered now.
                    // Closing our copies matters: e.g. a pipe's read side only sees EOF once every writer is closed
                    self.out_fds.clear();
                }
                Err(Errno::AGAIN) => return Ok(()),
                Err(Errno::INTR) => continue,
                Err(err) => return Err(err.into()),
            }
        }
        Ok(())
    }

    // Receiving

    /// Reads whatever the compositor has sent (without blocking) into our buffers. Fails if it hung up.
    /// Call `next_event()` afterwards to get the messages out.
    pub fn fill(&mut self) -> io::Result<()> {
        // Fds arrive with the first byte of their message. So if every message has been handled (no bytes left) and
        // fds remain, nobody claimed them (an event we ignore carried one). Drop them, or they'd be handed to the
        // wrong event later (fds are matched to messages only by order)
        if self.in_bytes.is_empty() && !self.in_fds.is_empty() {
            eprintln!("Dropping {} unclaimed fd(s) from the compositor", self.in_fds.len());
            self.in_fds.clear();
        }

        loop {
            let mut chunk = [0u8; READ_CHUNK_BYTES];
            let mut control_space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS_PER_MSG))];
            let mut control = RecvAncillaryBuffer::new(&mut control_space);

            // CMSG_CLOEXEC so received fds aren't inherited by programs we spawn
            let flags = RecvFlags::DONTWAIT | RecvFlags::CMSG_CLOEXEC;
            let received = match net::recvmsg(&self.sock, &mut [IoSliceMut::new(&mut chunk)], &mut control, flags) {
                Ok(received) => received,
                Err(Errno::AGAIN) => return Ok(()), // Drained everything for now
                Err(Errno::INTR) => continue,
                Err(err) => return Err(err.into()),
            };

            // If the control buffer was too small the kernel drops the extra fds, which would desync fd/message
            // matching
            if received.flags.contains(ReturnFlags::CTRUNC) {
                return Err(io::Error::other("received more fds than expected"));
            }
            if received.bytes == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "compositor closed the connection",
                ));
            }

            self.in_bytes.extend_from_slice(&chunk[..received.bytes]);
            for message in control.drain() {
                if let RecvAncillaryMessage::ScmRights(fds) = message {
                    self.in_fds.extend(fds);
                }
            }
        }
    }

    /// Returns the next complete event, or `None` if we need to `fill()` more bytes first (a message may arrive
    /// split across reads, or several may arrive in one). Fails if the compositor reported a protocol error.
    pub fn next_event(&mut self) -> io::Result<Option<Event>> {
        loop {
            if self.in_bytes.len() < HEADER_BYTES {
                return Ok(None);
            }
            let object_id = read_u32(&self.in_bytes[0..4]);
            let size_and_opcode = read_u32(&self.in_bytes[4..8]);
            let size = (size_and_opcode >> 16) as usize;
            let opcode = (size_and_opcode & 0xffff) as u16;

            if size < HEADER_BYTES || size % 4 != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("bad message size {size}"),
                ));
            }
            if self.in_bytes.len() < size {
                return Ok(None); // Rest of the message hasn't arrived yet
            }

            let body_len = size - HEADER_BYTES;
            if body_len > EVENT_BODY_MAX_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("event body of {body_len} bytes is over our {EVENT_BODY_MAX_BYTES} byte limit"),
                ));
            }
            let mut event = Event {
                object_id,
                opcode,
                body: [0; EVENT_BODY_MAX_BYTES],
                body_len,
                pos: 0,
            };
            event.body[..body_len].copy_from_slice(&self.in_bytes[HEADER_BYTES..size]);
            self.in_bytes.drain(..size);

            if object_id == DISPLAY_ID {
                match opcode {
                    DISPLAY_EVENT_ERROR => {
                        let (bad_object, code) = (event.read_uint(), event.read_uint());
                        let message = event.read_string();
                        return Err(io::Error::other(format!(
                            "wayland protocol error on object {bad_object}, code {code}: {message}"
                        )));
                    }
                    // The compositor has forgotten this object, so its id is free again
                    // Note: Only ids we picked are ours to reuse (not server-created ones, like data offers)
                    DISPLAY_EVENT_DELETE_ID => {
                        let id = event.read_uint();
                        if id < SERVER_ID_START {
                            self.free_ids.push(id);
                        }
                        continue;
                    }
                    _ => {}
                }
            }
            return Ok(Some(event));
        }
    }

    /// Takes the oldest received fd. Call this while decoding an event whose signature has an `fd` argument.
    pub fn take_fd(&mut self) -> Option<OwnedFd> {
        self.in_fds.pop_front()
    }
}

/// How long from now until `deadline`, in the form poll() takes (zero if it already passed)
pub fn get_timespec_until(deadline: Instant) -> Timespec {
    let remaining = deadline.saturating_duration_since(Instant::now());
    Timespec {
        tv_sec: remaining.as_secs() as _,
        tv_nsec: remaining.subsec_nanos() as _,
    }
}

/// Blocks until `fd` has something to read. Returns false if `deadline` passed first (`None` waits forever).
/// Note: A hang-up or error also counts as readable, so that the following read reports it
pub fn wait_readable(fd: impl AsFd, deadline: Option<Instant>) -> io::Result<bool> {
    loop {
        let timeout = deadline.map(get_timespec_until);
        let mut poll_fds = [PollFd::new(&fd, PollFlags::IN)];
        match poll(&mut poll_fds, timeout.as_ref()) {
            Ok(0) => return Ok(false),
            Ok(_) => return Ok(true),
            Err(Errno::INTR) => continue,
            Err(err) => return Err(err.into()),
        }
    }
}

fn read_u32(bytes: &[u8]) -> u32 {
    u32::from_ne_bytes(bytes[0..4].try_into().unwrap())
}

fn padded_len(len: usize) -> usize {
    (len + 3) & !3
}

/// A request being encoded. The message's size field is filled in when this is dropped.
pub struct Request<'a> {
    conn: &'a mut Connection,
    start: usize, // Where this message begins in conn.out_bytes
    opcode: u16,
}

impl Request<'_> {
    pub fn uint(self, value: u32) -> Self {
        self.conn.out_bytes.extend_from_slice(&value.to_ne_bytes());
        self
    }

    pub fn int(self, value: i32) -> Self {
        self.conn.out_bytes.extend_from_slice(&value.to_ne_bytes());
        self
    }

    /// An existing object's id, or the id of a new one (`new_id` args with a known interface look identical)
    pub fn object(self, id: u32) -> Self {
        self.uint(id)
    }

    /// A string: its length (including a trailing NUL) as a uint, the bytes, the NUL, then padding to 4 bytes.
    pub fn string(self, text: &str) -> Self {
        let len_with_nul = text.len() + 1;
        let out = &mut self.conn.out_bytes;
        out.extend_from_slice(&(len_with_nul as u32).to_ne_bytes());
        out.extend_from_slice(text.as_bytes());
        out.resize(out.len() + (padded_len(len_with_nul) - text.len()), 0); // NUL + padding
        self
    }

    /// Fd args take no space in the message bytes; they go out as ancillary data with the next flush.
    pub fn fd(self, fd: OwnedFd) -> Self {
        self.conn.out_fds.push(fd);
        self
    }
}

impl Drop for Request<'_> {
    fn drop(&mut self) {
        let size = self.conn.out_bytes.len() - self.start;
        assert!(size <= u16::MAX as usize, "wayland message too large");
        let size_and_opcode = ((size as u32) << 16) | self.opcode as u32;
        self.conn.out_bytes[self.start + 4..self.start + 8].copy_from_slice(&size_and_opcode.to_ne_bytes());
    }
}

/// A received message. Read its args in the order the protocol lists them. The body is a copy (kept inline, so no
/// heap allocation), so an Event can be held while sending more requests.
pub struct Event {
    pub object_id: u32,
    pub opcode: u16,
    body: [u8; EVENT_BODY_MAX_BYTES],
    body_len: usize, // Only body[..body_len] is meaningful
    pos: usize,      // Next unread byte of body
}

impl Event {
    /// True if this event is `opcode` of the object `object_id` (an id of 0 never matches, real ids start at 1)
    pub fn is(&self, object_id: u32, opcode: u16) -> bool {
        self.object_id == object_id && self.opcode == opcode
    }

    // These panic if the body is shorter than expected, which would mean our opcode/signature table is wrong
    pub fn read_uint(&mut self) -> u32 {
        let value = read_u32(&self.body[self.pos..self.body_len]);
        self.pos += 4;
        value
    }

    pub fn read_int(&mut self) -> i32 {
        self.read_uint() as i32
    }

    pub fn read_object(&mut self) -> u32 {
        self.read_uint()
    }

    /// Borrows the string from the event body. Invalid utf8 (which the protocol forbids) reads as ""
    pub fn read_string(&mut self) -> &str {
        let len_with_nul = self.read_uint() as usize;
        if len_with_nul == 0 {
            return ""; // A null string (only legal for args marked allow-null)
        }
        let text_start = self.pos;
        self.pos += padded_len(len_with_nul);
        let text_bytes = &self.body[text_start..text_start + len_with_nul - 1];
        std::str::from_utf8(text_bytes).unwrap_or("")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::io::{read, write};

    fn socket_pair() -> (OwnedFd, OwnedFd) {
        net::socketpair(AddressFamily::UNIX, SocketType::STREAM, SocketFlags::CLOEXEC, None).unwrap()
    }

    #[test]
    fn request_is_encoded_with_header_and_padded_string() {
        let (ours, theirs) = socket_pair();
        let mut conn = Connection::from_socket(ours);
        conn.request(7, 3).uint(42).string("abc");
        conn.flush().unwrap();

        let mut buf = [0u8; 64];
        let len = read(&theirs, &mut buf).unwrap();

        // header (8) + uint (4) + string length word (4) + "abc\0" (4) = 20
        let mut expected = Vec::new();
        expected.extend_from_slice(&7u32.to_ne_bytes());
        expected.extend_from_slice(&((20u32 << 16) | 3).to_ne_bytes());
        expected.extend_from_slice(&42u32.to_ne_bytes());
        expected.extend_from_slice(&4u32.to_ne_bytes());
        expected.extend_from_slice(b"abc\0");
        assert_eq!(&buf[..len], &expected[..]);
    }

    #[test]
    fn event_split_across_reads_is_reassembled() {
        let (ours, theirs) = socket_pair();
        let mut conn = Connection::from_socket(ours);

        let mut msg = Vec::new();
        msg.extend_from_slice(&5u32.to_ne_bytes());
        msg.extend_from_slice(&((16u32 << 16) | 2).to_ne_bytes());
        msg.extend_from_slice(&11u32.to_ne_bytes());
        msg.extend_from_slice(&22u32.to_ne_bytes());

        write(&theirs, &msg[..6]).unwrap(); // Not even a whole header
        conn.fill().unwrap();
        assert!(conn.next_event().unwrap().is_none());

        write(&theirs, &msg[6..]).unwrap();
        conn.fill().unwrap();
        let mut event = conn.next_event().unwrap().expect("full message arrived");
        assert_eq!((event.object_id, event.opcode), (5, 2));
        assert_eq!((event.read_uint(), event.read_uint()), (11, 22));
        assert!(conn.next_event().unwrap().is_none());
    }

    #[test]
    fn fd_passes_from_one_connection_to_another() {
        let (a, b) = socket_pair();
        let (mut sender, mut receiver) = (Connection::from_socket(a), Connection::from_socket(b));
        let (pipe_read, pipe_write) = io::pipe().unwrap();

        sender.request(9, 1).fd(OwnedFd::from(pipe_write));
        sender.flush().unwrap();
        receiver.fill().unwrap();
        let event = receiver.next_event().unwrap().expect("message arrived");
        assert_eq!((event.object_id, event.opcode), (9, 1));

        // The receiver got its own handle to the pipe's write end
        let received_fd = receiver.take_fd().expect("fd arrived");
        write(&received_fd, b"hi").unwrap();
        let mut buf = [0u8; 8];
        let len = read(&pipe_read, &mut buf).unwrap();
        assert_eq!(&buf[..len], b"hi");
    }

    #[test]
    fn display_error_event_becomes_an_err() {
        let (ours, theirs) = socket_pair();
        let mut conn = Connection::from_socket(ours);
        let mut server = Connection::from_socket(theirs);

        // wl_display.error(object_id, code, message), sent from the "compositor" side
        server
            .request(DISPLAY_ID, DISPLAY_EVENT_ERROR)
            .uint(8)
            .uint(2)
            .string("nope");
        server.flush().unwrap();
        conn.fill().unwrap();

        let err = conn.next_event().err().expect("should be an error");
        assert!(err.to_string().contains("nope"), "{err}");
    }

    #[test]
    fn deleted_ids_are_reused_but_server_ids_are_not() {
        let (ours, theirs) = socket_pair();
        let mut conn = Connection::from_socket(ours);
        let mut server = Connection::from_socket(theirs);
        let (first, second) = (conn.alloc_id(), conn.alloc_id());
        assert_eq!((first, second), (2, 3));

        // The compositor releases our id 2 and (hypothetically) one of its own
        server.request(DISPLAY_ID, DISPLAY_EVENT_DELETE_ID).uint(first);
        server
            .request(DISPLAY_ID, DISPLAY_EVENT_DELETE_ID)
            .uint(SERVER_ID_START);
        server.flush().unwrap();
        conn.fill().unwrap();

        assert!(conn.next_event().unwrap().is_none()); // Handled internally, nothing is passed on
        assert_eq!(conn.alloc_id(), first); // Reused
        assert_eq!(conn.alloc_id(), 4); // The server's id wasn't taken, so we're back to counting up
    }
}
