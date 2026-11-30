//! The vocabulary of the Wayland protocol, for the few interfaces we use. This is the hand-written version of what
//! wayland-scanner generates from the protocol XML files: the opcode numbers, plus small helpers that encode
//! one request each (using the transport in connection.rs).
//!
//! Opcodes come from the XML. Within each interface, requests and events are numbered separately, each counting
//! up from 0 in the order they appear in the file. The numbers are part of the protocol and never change once
//! published (new requests/events are only ever added at the end), so older compositors stay compatible.
//! The `REQ_`/`EVT_` constants below note where in the XML they came from.

#![allow(dead_code)] // Remove once paste.rs is using this

use std::io;
use std::os::fd::OwnedFd;
use std::time::Instant;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;

use crate::imports;
use imports::wayland::connection::{Connection, DISPLAY_ID, Event};

// Core protocol (wayland.xml)

pub mod wl_display {
    pub const REQ_SYNC: u16 = 0; // (callback: new_id)
    pub const REQ_GET_REGISTRY: u16 = 1; // (registry: new_id)
}

pub mod wl_registry {
    pub const REQ_BIND: u16 = 0; // (name: uint, interface: string, version: uint, id: new_id), see bind() below
    pub const EVT_GLOBAL: u16 = 0; // (name: uint, interface: string, version: uint)
    pub const EVT_GLOBAL_REMOVE: u16 = 1; // (name: uint)
}

pub mod wl_callback {
    pub const EVT_DONE: u16 = 0; // (callback_data: uint)
}

pub mod wl_seat {
    pub const NAME: &str = "wl_seat";
    pub const REQ_GET_KEYBOARD: u16 = 1; // (id: new_id). get_pointer is 0, get_touch is 2
    pub const EVT_CAPABILITIES: u16 = 0; // (capabilities: uint bitmask)
}

// ext-data-control-v1 (staging/ext-data-control/ext-data-control-v1.xml)

pub mod ext_data_control_manager_v1 {
    pub const NAME: &str = "ext_data_control_manager_v1";
    pub const REQ_GET_DATA_DEVICE: u16 = 1; // (id: new_id, seat: object). create_data_source is 0
}

pub mod ext_data_control_device_v1 {
    pub const EVT_DATA_OFFER: u16 = 0; // (id: new_id). The compositor creates the offer object, using a server-side id
    pub const EVT_SELECTION: u16 = 1; // (id: object or 0). The offer that's now the clipboard, or 0 if it's empty
    pub const EVT_FINISHED: u16 = 2; // () The device is dead (e.g. its seat went away)
    pub const EVT_PRIMARY_SELECTION: u16 = 3; // (id: object or 0). Like selection, but for middle-click paste
}

pub mod ext_data_control_offer_v1 {
    pub const REQ_RECEIVE: u16 = 0; // (mime_type: string, fd: fd)
    pub const REQ_DESTROY: u16 = 1;
    pub const EVT_OFFER: u16 = 0; // (mime_type: string). One of these per MIME type the offer has
}

// Request helpers. Each reserves ids for the objects it creates and returns them. Nothing is sent until flush().

/// wl_display.sync: the compositor answers with wl_callback.done (on the returned id) once it has processed
/// every request we sent before this one. See `roundtrip()`.
pub fn sync(conn: &mut Connection) -> u32 {
    let callback_id = conn.alloc_id();
    conn.request(DISPLAY_ID, wl_display::REQ_SYNC).object(callback_id);
    callback_id
}

/// wl_display.get_registry: asks the compositor to start announcing its globals (as wl_registry.global events).
pub fn get_registry(conn: &mut Connection) -> u32 {
    let registry_id = conn.alloc_id();
    conn.request(DISPLAY_ID, wl_display::REQ_GET_REGISTRY)
        .object(registry_id);
    registry_id
}

/// wl_registry.bind: turns a global (identified by the `name` from its announcement) into an object we can use.
/// The new_id arg here has no fixed interface in the XML, so it's sent as (interface string, version, id).
pub fn bind(conn: &mut Connection, registry_id: u32, global: &Global, version: u32) -> u32 {
    let new_id = conn.alloc_id();
    conn.request(registry_id, wl_registry::REQ_BIND)
        .uint(global.name)
        .string(&global.interface)
        .uint(version)
        .object(new_id);
    new_id
}

pub fn get_data_device(conn: &mut Connection, manager_id: u32, seat_id: u32) -> u32 {
    let device_id = conn.alloc_id();
    let request = conn.request(manager_id, ext_data_control_manager_v1::REQ_GET_DATA_DEVICE);
    request.object(device_id).object(seat_id);
    device_id
}

/// Asks the offer's owner to write the data for `mime_type` into `fd`'s pipe, then close it.
pub fn receive(conn: &mut Connection, offer_id: u32, mime_type: &str, fd: OwnedFd) {
    let request = conn.request(offer_id, ext_data_control_offer_v1::REQ_RECEIVE);
    request.string(mime_type).fd(fd);
}

pub fn destroy_offer(conn: &mut Connection, offer_id: u32) {
    conn.request(offer_id, ext_data_control_offer_v1::REQ_DESTROY);
}

// Event helpers

/// A wl_registry.global announcement. This is "something the compositor offers", e.g. wl_seat, wl_shm, ...
pub struct Global {
    pub name: u32, // Numeric id for bind(), not related to object ids
    pub interface: String,
    pub version: u32, // Highest version the compositor supports
}

impl Global {
    /// Decodes a wl_registry.global event (the caller checked it's one).
    pub fn from_event(event: &mut Event) -> Self {
        Self {
            name: event.read_uint(),
            interface: event.read_string(),
            version: event.read_uint(),
        }
    }
}

/// Sends a wl_display.sync and then handles every event that comes in (calling `on_event`) until the
/// compositor's wl_callback.done arrives. Afterwards, we know the compositor has answered everything we sent before.
/// Fails with `TimedOut` if that takes past `deadline`.
pub fn roundtrip(
    conn: &mut Connection,
    deadline: Instant,
    mut on_event: impl FnMut(&mut Connection, Event),
) -> io::Result<()> {
    let callback_id = sync(conn);
    conn.flush()?;

    loop {
        // Events may already be buffered (from an earlier fill), so look before waiting on the socket
        while let Some(event) = conn.next_event()? {
            if event.object_id == callback_id && event.opcode == wl_callback::EVT_DONE {
                return Ok(());
            }
            on_event(conn, event);
        }
        wait_until_readable(conn, deadline)?;
        conn.fill()?;
    }
}

fn wait_until_readable(conn: &Connection, deadline: Instant) -> io::Result<()> {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let timeout = Timespec {
            tv_sec: remaining.as_secs() as _,
            tv_nsec: remaining.subsec_nanos() as _,
        };
        let socket_fd = conn.get_fd();
        let mut poll_fds = [PollFd::new(&socket_fd, PollFlags::IN)];
        match poll(&mut poll_fds, Some(&timeout)) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "compositor didn't answer in time",
                ));
            }
            Ok(_) => return Ok(()),
            Err(Errno::INTR) => continue,
            Err(err) => return Err(err.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::io::read;
    use rustix::net::{self, AddressFamily, SocketFlags, SocketType};
    use std::time::Duration;

    /// A client connection, plus a second connection playing the compositor on the other end
    fn client_and_server() -> (Connection, Connection) {
        let (a, b) = net::socketpair(AddressFamily::UNIX, SocketType::STREAM, SocketFlags::CLOEXEC, None).unwrap();
        (Connection::from_socket(a), Connection::from_socket(b))
    }

    #[test]
    fn bind_sends_interface_version_and_new_id() {
        let (mut client, server) = client_and_server();
        let registry_id = get_registry(&mut client);
        assert_eq!(registry_id, 2);

        let global = Global { name: 5, interface: "wl_seat".into(), version: 7 };
        let seat_id = bind(&mut client, registry_id, &global, 4);
        assert_eq!(seat_id, 3);
        client.flush().unwrap();

        let mut buf = [0u8; 128];
        let len = read(server.get_fd(), &mut buf).unwrap();

        // get_registry: header (8) + new_id (4) = 12 bytes, then bind: 8 + 4 + (4 + 8) + 4 + 4 = 32 bytes
        assert_eq!(len, 12 + 32);
        let word = |index: usize| u32::from_ne_bytes(buf[index * 4..index * 4 + 4].try_into().unwrap());
        assert_eq!((word(0), word(1), word(2)), (1, (12 << 16) | 1, 2)); // wl_display.get_registry(2)
        assert_eq!((word(3), word(4)), (2, (32 << 16))); // wl_registry.bind on object 2 (opcode 0)
        assert_eq!((word(5), word(6)), (5, 8)); // name 5, string length 8 ("wl_seat" + NUL)
        assert_eq!(&buf[28..36], b"wl_seat\0");
        assert_eq!((word(9), word(10)), (4, 3)); // version 4, new id 3
    }

    #[test]
    fn roundtrip_hands_over_events_until_done() {
        let (mut client, mut server) = client_and_server();
        let registry_id = get_registry(&mut client); // 2. The roundtrip's callback will be 3

        // The compositor's replies, queued up front: one global, then the sync's done
        server
            .request(registry_id, wl_registry::EVT_GLOBAL)
            .uint(1)
            .string("wl_seat")
            .uint(7);
        server.request(3, wl_callback::EVT_DONE).uint(0);
        server.flush().unwrap();

        let mut globals = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(1);
        roundtrip(&mut client, deadline, |_, mut event| {
            assert_eq!(event.opcode, wl_registry::EVT_GLOBAL);
            globals.push(Global::from_event(&mut event));
        })
        .unwrap();

        assert_eq!(globals.len(), 1);
        assert_eq!(
            (globals[0].name, globals[0].interface.as_str(), globals[0].version),
            (1, "wl_seat", 7)
        );
    }

    #[test]
    fn roundtrip_times_out_if_compositor_is_silent() {
        let (mut client, _server) = client_and_server();
        let deadline = Instant::now() + Duration::from_millis(20);
        let err = roundtrip(&mut client, deadline, |_, _| {}).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    }
}
