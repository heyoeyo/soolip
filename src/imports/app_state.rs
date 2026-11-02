use memmap2::MmapMut;
use std::time::Instant;

use crate::imports;
use imports::keyboard::{KeyAction, KeyData};
use imports::layout::Layout;
use imports::modes::{ActiveMode, EnterAction, Modes, Nav, QueryResult};
use imports::renderer::Renderer;
use imports::user_input::UserTextInput;
use imports::wayland_window::WaylandWindow;

pub struct AppState {
    window: WaylandWindow,
    pub(crate) key_data: KeyData,
    user_input: UserTextInput,
    active_mode: ActiveMode, // The mode the user chose, which sets the glyph and placeholder text
    deferred_mode: Option<ActiveMode>, // Set while the chosen mode handed the current query to another mode
    modes: Modes,
    renderer: Renderer,
    needs_redraw: bool,
    is_focused: bool,
}

impl AppState {
    pub fn new(window: WaylandWindow, pixels: MmapMut, key_data: KeyData, layout: Layout) -> Self {
        let mut renderer = Renderer::new(pixels, layout);
        let modes = Modes::new(&mut renderer);

        Self {
            window,
            key_data,
            user_input: UserTextInput::new(),
            active_mode: ActiveMode::AppSearch,
            deferred_mode: None,
            modes,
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

    /// Records whether our surface has keyboard focus (the border color follows it).
    pub fn set_focused(&mut self, focused: bool) {
        if self.is_focused != focused {
            self.is_focused = focused;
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

    pub fn redraw(&mut self) {
        let redraw_start = Instant::now();
        self.needs_redraw = false;

        self.renderer.draw_shared_background(
            &self.user_input,
            self.active_mode.get_glyph(),
            self.active_mode.get_placeholder(),
            self.is_focused,
        );

        let active_mode = self.get_active_mode();
        self.modes.get_mut(active_mode).draw(&mut self.renderer);

        self.renderer.draw_render_time(redraw_start);

        self.window.present();
    }

    /// Carries out one action (from a key press or one repeat of it).
    pub fn apply_action(&mut self, action: &KeyAction) {
        // Each arm only flags what its action requires, and the follow-up work
        // happens once after the match
        let mut query_changed = false;
        let mut redraw = false;

        let active_mode = self.get_active_mode();
        let user_input = &mut self.user_input;
        match action {
            KeyAction::Quit => {
                println!("Escape pressed, exiting");
                std::process::exit(0);
            }
            KeyAction::Enter => match self.modes.get_mut(active_mode).on_enter(user_input.as_str()) {
                EnterAction::Stay => {}
                EnterAction::Exit => std::process::exit(0),
                EnterAction::SetInput { text_str, active_mode } => {
                    self.active_mode = active_mode;
                    user_input.set_text(&text_str);
                    query_changed = true;
                    redraw = true;
                }
            },
            KeyAction::ScrollRows(delta) => {
                redraw = self.modes.get_mut(active_mode).navigate(Nav::Rows(*delta));
            }
            KeyAction::ScrollToStart => redraw = self.modes.get_mut(active_mode).navigate(Nav::ToStart),
            KeyAction::ScrollToEnd => redraw = self.modes.get_mut(active_mode).navigate(Nav::ToEnd),
            KeyAction::InsertText(text) => {
                if let Some(new_active_mode) = ActiveMode::from_trigger(text) {
                    // Trigger characters switch mode and are never added to the text.
                    if new_active_mode != self.active_mode {
                        self.active_mode = new_active_mode;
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
                if user_input.is_empty() && self.active_mode != ActiveMode::AppSearch {
                    // Backspacing on an empty box leaves the special mode.
                    self.active_mode = ActiveMode::AppSearch;
                    query_changed = true;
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
                if active_mode == ActiveMode::AppSearch {
                    self.modes.appsearch.debug_desktop_entry();
                }
            }
            KeyAction::DebugExec => {
                if active_mode == ActiveMode::AppSearch {
                    self.modes.appsearch.debug_exec();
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

    /// The mode that is currently showing: usually the chosen one, unless it deferred the query to another
    fn get_active_mode(&self) -> ActiveMode {
        self.deferred_mode.unwrap_or(self.active_mode)
    }

    /// Tells the chosen mode about the new input text. If it can't make sense of it (e.g. the app list
    /// found no match for something that looks like a calculation), the query is given to the mode it names.
    fn update_query(&mut self) {
        let query_str = self.user_input.as_str();
        self.deferred_mode = match self.modes.get_mut(self.active_mode).on_query_changed(query_str) {
            QueryResult::Handled => None,
            QueryResult::DeferTo(other_mode) => {
                self.modes.get_mut(other_mode).on_query_changed(query_str);
                Some(other_mode)
            }
        };
    }
}
