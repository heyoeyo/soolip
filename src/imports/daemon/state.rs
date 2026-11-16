use std::path::PathBuf;

use wayland_client::Connection;
use wayland_protocols::ext::data_control::v1::client::ext_data_control_offer_v1::ExtDataControlOfferV1;

use crate::imports;
use imports::daemon::ipc::DaemonRequest;
use imports::daemon::listener::ClipboardListener;
use imports::display_modes::clipboard::ClipboardStore;

pub struct ClipboardDaemonState {
    listener: ClipboardListener,
    store: ClipboardStore, // The history, which is saved to file after every change
    history_path: PathBuf, // The file that the clipboard UI reads
}

impl ClipboardDaemonState {
    pub(super) fn new(listener: ClipboardListener, store: ClipboardStore, history_path: PathBuf) -> Self {
        Self { listener, store, history_path }
    }

    // -----------------------------------------------------------------------------------------------------------------
    // Forwarding functions, used by the wayland event handlers (see wl_dispatch.rs) so they don't touch the listener

    /// Called when a new copy source appears (e.g. focusing some other program)
    pub(super) fn on_changed_copy_source(&mut self) {
        self.listener.on_changed_copy_source();
    }

    /// Called once for each mimetype that the current copy source supports
    pub(super) fn on_report_source_mime(&mut self, mime_str: &str) {
        self.listener.on_report_source_mime(mime_str);
    }

    /// Called on a 'primary selection' event (middle click paste), which we don't track
    pub(super) fn on_middle_click_paste_event(&mut self, offer: Option<ExtDataControlOfferV1>) {
        self.listener.on_middle_click_paste_event(offer);
    }

    // -----------------------------------------------------------------------------------------------------------------

    /// Called when a system clipboard copy occurs. Reads and records the copied text
    pub(super) fn on_new_clipboard_entry(&mut self, offer: Option<ExtDataControlOfferV1>, conn: &Connection) {
        // Note: The copied text borrows from the listener, so it's only used with the (separate) store field
        let Some(copied_text) = self.listener.record_newest_clipboard_data(offer, conn) else {
            return;
        };
        self.store.add_entry(copied_text);
        daemon_log!("Recorded clipboard entry ({} bytes)", copied_text.len());
        self.save_history();
    }

    /// Called when the clipboard UI asks for an edit to the history
    pub(super) fn on_request_edit(&mut self, request: DaemonRequest) {
        match request {
            DaemonRequest::Add(text_str) => {
                self.store.add_entry(&text_str);
                daemon_log!("Added clipboard entry by request ({} bytes)", text_str.len());
            }
            DaemonRequest::Remove(text_str) => {
                // Note: Nothing changed if the entry's already gone (e.g. it aged out), so there's nothing to save
                if !self.store.remove_entry(&text_str) {
                    return;
                }
                daemon_log!("Removed clipboard entry by request ({} bytes)", text_str.len());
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
