use memmap2::MmapMut;
use std::time::Instant;

use crate::imports;
use imports::config::debug::ENABLE_ALWAYS_FULL_REDRAW;
use imports::display_modes::{ActiveMode, DisplayModeData, EnterAction, SelectionChangeRequest, UiKind};
use imports::keyboard::{KeyAction, KeyData};
use imports::layout::Layout;
use imports::list_selection::ListSelection;
use imports::redraw::{RedrawLevel, redraw_selection_change};
use imports::renderer::Renderer;
use imports::system_access::{paste_from_clipboard, spawn_self};
use imports::user_input::UserTextInput;
use imports::wayland::wl_window::WaylandWindow;

pub struct LauncherState {
    window: WaylandWindow,
    pub(crate) key_data: KeyData,
    user_input: UserTextInput,
    mode_data: DisplayModeData,
    ui_kind: UiKind,
    renderer: Renderer,
    redraw_level: RedrawLevel,
    last_drawn_selection: Option<ListSelection>,
    is_focused: bool,
    is_ui_switch_requested: bool, // True once we've launched the other UI (so a held key doesn't launch it repeatedly)
}

impl LauncherState {
    pub fn new(window: WaylandWindow, pixels: MmapMut, key_data: KeyData, layout: Layout, ui_kind: UiKind) -> Self {
        let mut renderer = Renderer::new(pixels, layout);
        let mode_data = DisplayModeData::new(ui_kind, &mut renderer);

        Self {
            window,
            key_data,
            user_input: UserTextInput::new(),
            mode_data,
            ui_kind,
            renderer,
            redraw_level: RedrawLevel::None,
            last_drawn_selection: None,
            is_focused: false,
            is_ui_switch_requested: false,
        }
    }

    /// Saves what the modes want kept for next time, then ends the process. Every exit should go through here
    pub fn quit(&mut self) -> ! {
        self.mode_data.save_caches();
        std::process::exit(0);
    }

    /// Starts the other UI, which closes this one as part of starting up (see `instance_lock`)
    fn request_ui_switch(&mut self) {
        if self.is_ui_switch_requested {
            return;
        }
        self.is_ui_switch_requested = true;
        let other_ui_arg = self.ui_kind.get_other().get_cli_arg();
        if let Err(err) = spawn_self(other_ui_arg) {
            eprintln!("Failed to start the other UI: {err}");
            self.is_ui_switch_requested = false;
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
        if self.redraw_level != RedrawLevel::None {
            self.redraw();
        }
    }

    /// Records whether our surface has keyboard focus (the border color follows it).
    pub fn set_focused(&mut self, focused: bool) {
        if self.is_focused != focused {
            self.is_focused = focused;
            self.request_redraw(RedrawLevel::Border);
        }
    }

    pub fn redraw(&mut self) {
        let redraw_start = Instant::now();
        let redraw_level = std::mem::replace(&mut self.redraw_level, RedrawLevel::None);

        // First try to re-draw only the focus border, or only selection changes
        // Note: Redraw level 'escalates' as needed (e.g. a full re-draw will override border-only redraws)
        let mut is_drawn = false;
        if let Some(last_drawn_selection) = self.last_drawn_selection {
            if redraw_level == RedrawLevel::Border {
                is_drawn = true;
            } else if redraw_level == RedrawLevel::Selection {
                is_drawn = redraw_selection_change(self.mode_data.get_mut(), &mut self.renderer, last_drawn_selection);
            }
            if is_drawn {
                self.renderer.draw_focus_border(self.is_focused);
            }
        }

        // Re-draw full display if needed
        if !is_drawn {
            // Note: The badge is fetched first because the mode indicator borrows from the mode data
            let input_badge = self.mode_data.get_mut().get_input_badge();
            let (mode_indicator, mode_placeholder) = self.mode_data.get_render_data();
            self.renderer.draw_shared_background(
                &self.user_input,
                mode_indicator,
                mode_placeholder,
                input_badge,
                self.is_focused,
            );
            self.mode_data.get_mut().draw_all(&mut self.renderer);
        }

        // Remember what the list looked like, so the next selection change can be compared against it
        self.last_drawn_selection = Some(self.mode_data.get_mut().get_list_selection());

        self.renderer.draw_render_time(redraw_start);
        self.renderer.print_glyph_cache_stats();
        self.window.present();
    }

    /// Carries out one action (from a key press or one repeat of it).
    pub fn apply_action(&mut self, action: &KeyAction) {
        // Each arm only flags what its action requires, and the follow-up work
        // happens once after the match
        let mut query_changed = false;
        let mut needs_full_redraw = false;
        let mut is_selection_moved = false;

        let user_input = &mut self.user_input;
        match action {
            KeyAction::Quit => self.quit(),
            KeyAction::Enter => match self.mode_data.on_enter(user_input.as_str()) {
                EnterAction::Stay => {}
                EnterAction::Exit => self.quit(),
                EnterAction::UpdateInput { text_str } => {
                    user_input.set_text(&text_str);
                    query_changed = true;
                    needs_full_redraw = true;
                }
            },
            KeyAction::AltEnter => needs_full_redraw = self.mode_data.get_mut().on_alt_enter(user_input.as_str()),
            KeyAction::ScrollRows(delta) => {
                is_selection_moved = self
                    .mode_data
                    .get_mut()
                    .change_selection(SelectionChangeRequest::JumpRows(*delta));
            }
            KeyAction::ScrollToStart => {
                is_selection_moved = self
                    .mode_data
                    .get_mut()
                    .change_selection(SelectionChangeRequest::ToStart)
            }
            KeyAction::ScrollToEnd => {
                is_selection_moved = self.mode_data.get_mut().change_selection(SelectionChangeRequest::ToEnd)
            }
            KeyAction::InsertText(text) => match self.mode_data.switch_mode_from_trigger(text) {
                Some(is_mode_changed) => {
                    query_changed = is_mode_changed;
                    needs_full_redraw = is_mode_changed;
                }
                None => {
                    user_input.insert_str(text);
                    query_changed = true;
                    needs_full_redraw = true;
                }
            },
            KeyAction::Paste => match paste_from_clipboard() {
                // Note: Pasting bypasses the mode trigger check, so pasting '=' or '?' doesn't switch modes
                Ok(text) => {
                    let is_changed = user_input.insert_pasted_str(&text);
                    query_changed = is_changed;
                    needs_full_redraw = is_changed;
                }
                Err(err) => eprintln!("Failed to paste from clipboard: {err}"),
            },
            KeyAction::DeleteCharLeft => {
                if user_input.is_empty() {
                    // Backspace on an empty input returns to search mode
                    if self.mode_data.set_mode(ActiveMode::AppSearch) {
                        query_changed = true;
                    }
                } else {
                    query_changed = user_input.backspace();
                }
                needs_full_redraw = query_changed;
            }
            KeyAction::DeleteCharRight => {
                query_changed = user_input.delete();
                needs_full_redraw = query_changed;
            }
            KeyAction::DeleteWordLeft => {
                query_changed = user_input.delete_word_left();
                needs_full_redraw = query_changed;
            }
            KeyAction::DeleteWordRight => {
                query_changed = user_input.delete_word_right();
                needs_full_redraw = query_changed;
            }
            KeyAction::MoveCharLeft | KeyAction::MoveCharRight => {
                let delta = if matches!(action, KeyAction::MoveCharLeft) {
                    -1
                } else {
                    1
                };

                // Let the mode try to handle movement. A 'None' result means the mode does nothing,
                // in which case we fall back to a special case of mode cycling on empty inputs,
                // then finally just regular text input caret movement
                needs_full_redraw = match self.mode_data.get_mut().on_horizontal_arrow(delta, user_input.as_str()) {
                    Some(is_handled_redraw) => is_handled_redraw,
                    None if user_input.is_empty() => self.mode_data.cycle_mode(delta, user_input.as_str()),
                    None if delta < 0 => user_input.move_left(),
                    None => user_input.move_right(),
                };
            }
            KeyAction::CycleMode(delta) => needs_full_redraw = self.mode_data.cycle_mode(*delta, user_input.as_str()),
            KeyAction::MoveWordLeft => needs_full_redraw = user_input.move_word_left(),
            KeyAction::MoveWordRight => needs_full_redraw = user_input.move_word_right(),
            KeyAction::MoveToStart => needs_full_redraw = user_input.home(),
            KeyAction::MoveToEnd => needs_full_redraw = user_input.end(),
            KeyAction::Tab => needs_full_redraw = self.mode_data.get_mut().on_tab(user_input.as_str()),
            KeyAction::Save => needs_full_redraw = self.mode_data.get_mut().on_save(user_input.as_str()),
            KeyAction::Hide => needs_full_redraw = self.mode_data.get_mut().on_hide(user_input.as_str()),
            KeyAction::SwitchUi => self.request_ui_switch(),
            KeyAction::ClearCaches => {
                if let Some(appsearch) = self.mode_data.get_active_appsearch_mut() {
                    appsearch.clear_caches();
                    needs_full_redraw = true;
                }
            }
            KeyAction::DebugDesktopEntry => {
                if let Some(appsearch) = self.mode_data.get_active_appsearch_mut() {
                    appsearch.debug_desktop_entry(&mut self.renderer.icon_loader);
                }
            }
        }

        if query_changed {
            self.update_query();
        }
        if needs_full_redraw || ENABLE_ALWAYS_FULL_REDRAW {
            self.request_redraw(RedrawLevel::Full);
        } else if is_selection_moved {
            self.request_redraw(RedrawLevel::Selection);
        }
    }

    /// Marks the content as changed and draws immediately if the window can show a
    /// frame. Otherwise (still waiting for the first configure, or a frame is in
    /// flight) the later `on_configure`/frame callback does the draw, which batches
    /// bursts of input into one redraw per displayed frame. Requests made in the
    /// meantime are combined, keeping the one that needs the most redrawing.
    fn request_redraw(&mut self, level: RedrawLevel) {
        self.redraw_level = self.redraw_level.max(level);
        if self.window.can_present() {
            self.redraw();
        }
    }

    fn update_query(&mut self) {
        let query_str = self.user_input.as_str();
        self.mode_data.get_mut().on_query_changed(query_str);
    }
}
