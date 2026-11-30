use std::os::unix::net::UnixListener;

use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;

use crate::imports;
use imports::daemon::ipc::handle_pending_requests;
use imports::daemon::listener::ClipboardListener;
use imports::daemon::state::ClipboardDaemonState;
use imports::display_modes::clipboard::{ClipboardStore, StoreKind, get_history_path};
use imports::wayland::connection::Connection;

/// Connects to the compositor and records clipboard copies until the process is killed.
/// The lock listener is also used to receive history edit requests from the clipboard UI.
pub fn run_clipboard_daemon(lock_listener: UnixListener) {
    let mut conn = Connection::connect().expect("Failed to connect to Wayland server");

    let Some(listener) = ClipboardListener::new(&mut conn) else {
        eprintln!("Clipboard daemon can't run without ext-data-control support, exiting");
        std::process::exit(1);
    };
    let Some(history_path) = get_history_path() else {
        eprintln!("Clipboard daemon needs XDG_RUNTIME_DIR to be set (to store the history), exiting");
        std::process::exit(1);
    };

    // Note: If the daemon is restarted mid-session, it picks up the history that's already in the file
    let store = ClipboardStore::load_from_file(&history_path, StoreKind::History);
    daemon_log!("Saving clipboard history to {}", history_path.display());
    let mut state = ClipboardDaemonState::new(listener, store, history_path);

    // Note: Non-blocking, so that we can accept every waiting request (until there are none left) without stalling
    lock_listener
        .set_nonblocking(true)
        .expect("Failed to set the daemon lock to non-blocking");

    daemon_log!("Clipboard daemon running");
    loop {
        // Sleep until the compositor sends something or the clipboard UI sends a request
        let (has_wayland_data, has_request) = {
            let wayland_fd = conn.get_fd();
            let mut poll_fds = [
                PollFd::new(&wayland_fd, PollFlags::IN),
                PollFd::new(&lock_listener, PollFlags::IN),
            ];
            match poll(&mut poll_fds, None) {
                Ok(_) => {}
                Err(Errno::INTR) => continue,
                Err(err) => {
                    eprintln!("Poll error, exiting: {err}");
                    std::process::exit(1);
                }
            }
            // Note: Errors/hang-ups also count, so that the read below reports them (e.g. compositor went away)
            (!poll_fds[0].revents().is_empty(), !poll_fds[1].revents().is_empty())
        };

        if has_wayland_data {
            if let Err(err) = conn.fill() {
                eprintln!("Lost connection to the compositor, exiting: {err}");
                std::process::exit(1);
            }
            loop {
                match conn.next_event() {
                    Ok(Some(event)) => state.on_wayland_event(&mut conn, event),
                    Ok(None) => break,
                    Err(err) => {
                        eprintln!("Wayland error, exiting: {err}");
                        std::process::exit(1);
                    }
                }
            }
        }
        if has_request {
            handle_pending_requests(&lock_listener, |request| state.on_request_edit(request));
        }

        // Handling events may have queued requests (e.g. destroying offers), which are only sent when flushed
        if let Err(err) = conn.flush() {
            eprintln!("Failed to send to the compositor, exiting: {err}");
            std::process::exit(1);
        }
    }
}
