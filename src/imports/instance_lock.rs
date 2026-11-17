//! Keeps a single copy of each kind of process running, and lets a new launch close the old one.
//!
//! Each kind (launcher window, clipboard window, clipboard daemon) has its own abstract unix socket, which is
//! 'bound' by the process to claim it. Binding fails if the name is taken, which means that kind is already running.
//! A running window also *accepts* connections on its socket, and treats any connection as 'please quit'.
//! That gives the toggle behavior (launching the same UI again closes the open one) and the switching behavior
//! (launching one UI closes the other, if it's open).
//!
//! Note: Abstract sockets vanish automatically when their process ends (even from a crash), so there's no clean-up.

use std::io;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};

use calloop::generic::Generic;
use calloop::{Interest, LoopHandle, Mode, PostAction};

use crate::imports;
use imports::display_modes::UiKind;

const LAUNCHER_LOCK_NAME: &[u8] = b"com.heyoeyo.loip.lock";
const CLIPBOARD_LOCK_NAME: &[u8] = b"com.heyoeyo.loip.cb.lock";
const DAEMON_LOCK_NAME: &[u8] = b"com.heyoeyo.loip.cb-daemon.lock";

fn get_window_lock_name(ui_kind: UiKind) -> &'static [u8] {
    match ui_kind {
        UiKind::Launcher => LAUNCHER_LOCK_NAME,
        UiKind::Clipboard => CLIPBOARD_LOCK_NAME,
    }
}

fn get_address(lock_name: &[u8]) -> SocketAddr {
    SocketAddr::from_abstract_name(lock_name).expect("Failed to create abstract address structure")
}

/// Claims the daemon's lock. Returns None if a daemon is already running.
/// Note: The returned listener must be kept alive for as long as the lock should be held!
pub fn acquire_daemon_lock() -> Option<UnixListener> {
    UnixListener::bind_addr(&get_address(DAEMON_LOCK_NAME)).ok()
}

/// Connects to the clipboard daemon's lock socket. Fails if no daemon is running
/// Note: This connects rather than binds, so it never takes the lock (which could stop a starting daemon).
pub fn connect_to_daemon() -> io::Result<UnixStream> {
    UnixStream::connect_addr(&get_address(DAEMON_LOCK_NAME))
}

/// Checks whether a clipboard daemon is running, by seeing if anything is holding its lock.
/// Note: The daemon reads requests from its lock socket, but an empty connection like this
/// one is ignored, so it has no effect on the daemon.
pub fn check_is_daemon_running() -> bool {
    connect_to_daemon().is_ok()
}

/// Claims the lock for the given window UI, and closes the other window UI if it's open.
/// Returns None if this UI is already open. In that case the open one has been asked to close (a 'toggle off'),
/// and this process should do nothing more.
/// Note: The returned listener must be kept alive for as long as the lock should be held!
pub fn acquire_window_lock(ui_kind: UiKind) -> Option<UnixListener> {
    let own_lock_name = get_window_lock_name(ui_kind);
    let listener = match UnixListener::bind_addr(&get_address(own_lock_name)) {
        Ok(listener) => listener,
        Err(err) if err.kind() == io::ErrorKind::AddrInUse => {
            println!("Already open, asking it to close");
            request_quit(own_lock_name);
            return None;
        }
        Err(err) => {
            eprintln!("Failed to claim the instance lock: {err}");
            return None;
        }
    };

    // Note: We don't wait for the other window to finish closing, ours simply covers it in the meantime
    request_quit(get_window_lock_name(ui_kind.get_other()));
    Some(listener)
}

/// Asks whichever process holds `lock_name` to quit (if there is one). Just connecting is the whole request
fn request_quit(lock_name: &[u8]) {
    // Note: A failure to connect just means nothing is running there (or that it's already on its way out)
    let _ = UnixStream::connect_addr(&get_address(lock_name));
}

/// Makes the event loop quit the process when something asks it to (by connecting to the lock).
/// This takes over the lock listener, so it stays held for as long as the loop (and so the process) lives.
/// `quit` is what's called to do the quitting (it's given the loop's data, so it can save things first).
pub fn insert_quit_source<D: 'static>(
    loop_handle: &LoopHandle<'static, D>,
    lock_listener: UnixListener,
    quit: fn(&mut D) -> !,
) {
    lock_listener
        .set_nonblocking(true)
        .expect("Failed to set the instance lock to non-blocking");
    loop_handle
        .insert_source(
            Generic::new(lock_listener, Interest::READ, Mode::Level),
            move |_, listener, data| {
                // Note: Level-triggered, so a connection that isn't accepted here would keep waking the loop
                if listener.accept().is_ok() {
                    println!("Asked to close by another launch, exiting");
                    quit(data);
                }
                Ok(PostAction::Continue)
            },
        )
        .expect("Failed to insert instance lock into event loop");
}
