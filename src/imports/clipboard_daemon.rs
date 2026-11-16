//! Headless background process that listens for clipboard changes (no window, renderer or keyboard).
//! Started with `--clipboard-daemon`. Needs the compositor to support ext-data-control, otherwise it exits.

use std::os::unix::net::UnixListener;
use std::path::PathBuf;

use calloop::EventLoop;
use calloop_wayland_source::WaylandSource;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_device_v1::{
    self, Event as DeviceEvent, ExtDataControlDeviceV1,
};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_manager_v1::{self, ExtDataControlManagerV1};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_offer_v1::{self, ExtDataControlOfferV1};

use crate::imports;
use imports::clipboard_daemon_ipc::{DaemonRequest, insert_request_source};
use imports::display_modes::clipboard::{ClipboardListener, ClipboardStore, StoreKind, get_history_path};

pub struct ClipboardDaemonState {
    listener: ClipboardListener,
    store: ClipboardStore, // The history, which is saved to file after every change
    history_path: PathBuf, // The file that the clipboard UI reads
}

impl ClipboardDaemonState {
    /// Called when a system clipboard copy occurs. Reads and records the copied text
    fn on_new_clipboard_entry(&mut self, offer: Option<ExtDataControlOfferV1>, conn: &Connection) {
        // Note: The copied text borrows from the listener, so it's only used with the (separate) store field
        let Some(copied_text) = self.listener.record_newest_clipboard_data(offer, conn) else {
            return;
        };
        self.store.add_entry(copied_text);
        println!("Recorded clipboard entry ({} bytes)", copied_text.len());
        self.save_history();
    }

    /// Called when the clipboard UI asks for an edit to the history
    fn on_request_edit(&mut self, request: DaemonRequest) {
        match request {
            DaemonRequest::Add(text_str) => {
                self.store.add_entry(&text_str);
                println!("Added clipboard entry by request ({} bytes)", text_str.len());
            }
            DaemonRequest::Remove(text_str) => {
                // Note: Nothing changed if the entry's already gone (e.g. it aged out), so there's nothing to save
                if !self.store.remove_entry(&text_str) {
                    return;
                }
                println!("Removed clipboard entry by request ({} bytes)", text_str.len());
            }
        }
        self.save_history();
    }

    fn save_history(&self) {
        if let Err(err) = self.store.save_to_file(&self.history_path) {
            eprintln!(
                "Failed to save clipboard history to {}: {err}",
                self.history_path.display()
            );
        }
    }
}

/// Connects to the compositor and records clipboard copies until the process is killed.
/// The lock listener is also used to receive history edit requests from the clipboard UI.
pub fn run_clipboard_daemon(lock_listener: UnixListener) {
    let conn = Connection::connect_to_env().expect("Failed to connect to Wayland server");
    let (global_list, evt_queue) = registry_queue_init::<ClipboardDaemonState>(&conn).expect("Error getting globals");
    let qh = evt_queue.handle();

    // Note: The seat is only needed to ask for a clipboard device, so we never react to its events
    let seat: WlSeat = global_list
        .bind(&qh, 1..=WlSeat::interface().version, ())
        .expect("Error getting seat");

    let Some(listener) = ClipboardListener::new(&global_list, &seat, &qh) else {
        eprintln!("Clipboard daemon can't run without ext-data-control support, exiting");
        std::process::exit(1);
    };
    let Some(history_path) = get_history_path() else {
        eprintln!("Clipboard daemon needs XDG_RUNTIME_DIR to be set (to store the history), exiting");
        std::process::exit(1);
    };

    // Note: If the daemon is restarted mid-session, it picks up the history that's already in the file
    let store = ClipboardStore::load_from_file(&history_path, StoreKind::History);
    println!("Saving clipboard history to {}", history_path.display());
    let mut state = ClipboardDaemonState { listener, store, history_path };

    let mut event_loop: EventLoop<'static, ClipboardDaemonState> =
        EventLoop::try_new().expect("Failed to create event loop");
    WaylandSource::new(conn, evt_queue)
        .insert(event_loop.handle())
        .expect("Failed to insert Wayland source into event loop");
    insert_request_source(&event_loop.handle(), lock_listener, |state, request| {
        state.on_request_edit(request)
    });

    println!("Clipboard daemon running");
    event_loop.run(None, &mut state, |_state| {}).expect("Event loop error");
}

// ---------------------------------------------------------------------------------------------------------------------
// Wayland event handlers (same idea as wayland_dispatch.rs, but for the daemon's state)

impl Dispatch<WlRegistry, GlobalListContents> for ClipboardDaemonState {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for ClipboardDaemonState {
    fn event(_: &mut Self, _: &WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ExtDataControlManagerV1, ()> for ClipboardDaemonState {
    fn event(
        _: &mut Self,
        _: &ExtDataControlManagerV1,
        _: ext_data_control_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtDataControlDeviceV1, ()> for ClipboardDaemonState {
    fn event(
        state: &mut Self,
        _: &ExtDataControlDeviceV1,
        event: DeviceEvent,
        _: &(),
        conn: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            DeviceEvent::DataOffer { .. } => state.listener.on_changed_copy_source(),
            DeviceEvent::Selection { id } => state.on_new_clipboard_entry(id, conn),
            DeviceEvent::PrimarySelection { id } => state.listener.on_middle_click_paste_event(id),
            DeviceEvent::Finished => {
                // Note: Nothing more will ever arrive on this device, so there's no point staying alive
                eprintln!("Clipboard data device is no longer valid, exiting");
                std::process::exit(1);
            }
            _ => {}
        }
    }

    // The `data_offer` event creates a new object (rather than us requesting one), so we must say what type it is
    wayland_client::event_created_child!(ClipboardDaemonState, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ExtDataControlOfferV1, ()> for ClipboardDaemonState {
    fn event(
        state: &mut Self,
        _: &ExtDataControlOfferV1,
        event: ext_data_control_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = event {
            state.listener.on_report_source_mime(&mime_type);
        }
    }
}
