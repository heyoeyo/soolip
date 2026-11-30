use std::path::PathBuf;

use crate::imports;
use imports::daemon::ipc::DaemonRequest;
use imports::daemon::listener::ClipboardListener;
use imports::display_modes::clipboard::ClipboardStore;
use imports::wayland::connection::{Connection, Event};

pub struct ClipboardDaemonState {
    listener: ClipboardListener,
    store: ClipboardStore, // The history, which is saved to file after every change
    history_path: PathBuf, // The file that the clipboard UI reads
}

impl ClipboardDaemonState {
    pub(super) fn new(listener: ClipboardListener, store: ClipboardStore, history_path: PathBuf) -> Self {
        Self { listener, store, history_path }
    }

    /// Called for each event from the compositor. If it completes a system clipboard copy, records the copied text
    pub(super) fn on_wayland_event(&mut self, conn: &mut Connection, event: Event) {
        // Note: The copied text borrows from the listener, so it's only used with the (separate) store field
        let Some(copied_text) = self.listener.handle_event(conn, event) else {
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
