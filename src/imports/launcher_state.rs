use memmap2::MmapMut;
use std::time::Instant;
use wayland_client::Connection;
use wayland_protocols::ext::data_control::v1::client::ext_data_control_offer_v1::ExtDataControlOfferV1;

use crate::imports;
use imports::keyboard::{KeyAction, KeyData};
use imports::layout::Layout;
use imports::modes::clipboard::ClipboardListener;
use imports::modes::{ActiveMode, EnterAction, ModeData, SelectionChangeRequest};
use imports::renderer::Renderer;
use imports::user_input::UserTextInput;
use imports::wayland_window::WaylandWindow;

pub struct LauncherState {
    window: WaylandWindow,
    pub(crate) key_data: KeyData,
    pub(crate) clipboard_listener: Option<ClipboardListener>, // None if the compositor lacks ext-data-control
    user_input: UserTextInput,
    mode_data: ModeData,
    renderer: Renderer,
    needs_redraw: bool,
    is_focused: bool,
}

impl LauncherState {
    pub fn new(
        window: WaylandWindow,
        pixels: MmapMut,
        key_data: KeyData,
        clipboard_listener: Option<ClipboardListener>,
        layout: Layout,
    ) -> Self {
        let mut renderer = Renderer::new(pixels, layout);
        let mode_data = ModeData::new(&mut renderer);

        Self {
            window,
            key_data,
            clipboard_listener,
            user_input: UserTextInput::new(),
            mode_data,
            renderer,
            needs_redraw: false,
            is_focused: false,
        }
    }

    /// Called after a shell surface `configure` has been acked. Attaching a buffer
    /// before the first one is a protocol error, so the first frame is drawn here.
    pub fn on_configure(&mut self) {
        if self.window.on_configure() {
            self.redraw();
        }
    }

    /// Called when the compositor signals the previous frame was presented.
    pub fn on_compositor_frame_done(&mut self) {
        self.window.on_frame_done();
        if self.needs_redraw {
            self.redraw();
        }
    }

    /// Called when a system clipboard copy occurs. Records the copied text and redraws if need
    pub fn on_new_clipboard_entry(&mut self, offer: Option<ExtDataControlOfferV1>, conn: &Connection) {
        let Some(listener) = self.clipboard_listener.as_mut() else {
            return;
        };
        // Note: The copied text borrows from the listener, so only the fields it needs are used until it's added
        let Some(copied_text) = listener.record_newest_clipboard_data(offer, conn) else {
            return;
        };
        self.mode_data
            .clipboard
            .add_entry(copied_text, self.user_input.as_str());
        if self.mode_data.get_active_mode() == ActiveMode::Clipboard {
            self.request_redraw();
        }
    }

    /// Records whether our surface has keyboard focus (the border color follows it).
    pub fn set_focused(&mut self, focused: bool) {
        if self.is_focused != focused {
            self.is_focused = focused;
            self.request_redraw();
        }
    }

    pub fn redraw(&mut self) {
        let redraw_start = Instant::now();
        self.needs_redraw = false;

        let (mode_glyph, mode_placeholder) = self.mode_data.get_render_data();
        self.renderer
            .draw_shared_background(&self.user_input, mode_glyph, mode_placeholder, self.is_focused);

        self.mode_data.get_mut().draw(&mut self.renderer);
        self.renderer.draw_render_time(redraw_start);
        self.window.present();
    }

    /// Carries out one action (from a key press or one repeat of it).
    pub fn apply_action(&mut self, action: &KeyAction) {
        // Each arm only flags what its action requires, and the follow-up work
        // happens once after the match
        let mut query_changed = false;
        let mut redraw = false;

        let user_input = &mut self.user_input;
        match action {
            KeyAction::Quit => {
                println!("Escape pressed, exiting");
                std::process::exit(0);
            }
            KeyAction::Enter => match self.mode_data.get_mut().on_enter(user_input.as_str()) {
                EnterAction::Stay => {}
                EnterAction::Exit => std::process::exit(0),
                EnterAction::UpdateInput { text_str } => {
                    user_input.set_text(&text_str);
                    query_changed = true;
                    redraw = true;
                }
            },
            KeyAction::ScrollRows(delta) => {
                redraw = self
                    .mode_data
                    .get_mut()
                    .change_selection(SelectionChangeRequest::JumpRows(*delta));
            }
            KeyAction::ScrollToStart => {
                redraw = self
                    .mode_data
                    .get_mut()
                    .change_selection(SelectionChangeRequest::ToStart)
            }
            KeyAction::ScrollToEnd => redraw = self.mode_data.get_mut().change_selection(SelectionChangeRequest::ToEnd),
            KeyAction::InsertText(text) => {
                if let Some(new_active_mode) = ActiveMode::from_trigger(text) {
                    if self.mode_data.set_mode(new_active_mode) {
                        query_changed = true;
                        redraw = true;
                    }
                } else {
                    user_input.insert_str(text);
                    query_changed = true;
                    redraw = true;
                }
            }
            KeyAction::DeleteCharLeft => {
                if user_input.is_empty() {
                    // Backspace on an empty input returns to search mode
                    if self.mode_data.set_mode(ActiveMode::AppSearch) {
                        query_changed = true;
                    }
                } else {
                    query_changed = user_input.backspace();
                }
                redraw = query_changed;
            }
            KeyAction::DeleteCharRight => {
                query_changed = user_input.delete();
                redraw = query_changed;
            }
            KeyAction::DeleteWordLeft => {
                query_changed = user_input.delete_word_left();
                redraw = query_changed;
            }
            KeyAction::DeleteWordRight => {
                query_changed = user_input.delete_word_right();
                redraw = query_changed;
            }
            KeyAction::MoveCharLeft => redraw = user_input.move_left(),
            KeyAction::MoveCharRight => redraw = user_input.move_right(),
            KeyAction::MoveWordLeft => redraw = user_input.move_word_left(),
            KeyAction::MoveWordRight => redraw = user_input.move_word_right(),
            KeyAction::MoveToStart => redraw = user_input.home(),
            KeyAction::MoveToEnd => redraw = user_input.end(),
            KeyAction::DebugDesktopEntry => {
                let active_mode = self.mode_data.get_active_mode();
                if active_mode == ActiveMode::AppSearch {
                    self.mode_data.appsearch.debug_desktop_entry();
                }
            }
            KeyAction::DebugExec => {
                let active_mode = self.mode_data.get_active_mode();
                if active_mode == ActiveMode::AppSearch {
                    self.mode_data.appsearch.debug_exec();
                }
            }
        }

        if query_changed {
            self.update_query();
        }
        if redraw {
            self.request_redraw();
        }
    }

    /// Marks the content as changed and draws immediately if the window can show a
    /// frame. Otherwise (still waiting for the first configure, or a frame is in
    /// flight) the later `on_configure`/frame callback does the draw, which batches
    /// bursts of input into one redraw per displayed frame.
    fn request_redraw(&mut self) {
        self.needs_redraw = true;
        if self.window.can_present() {
            self.redraw();
        }
    }

    fn update_query(&mut self) {
        let query_str = self.user_input.as_str();
        self.mode_data.get_mut().on_query_changed(query_str);
    }
}
