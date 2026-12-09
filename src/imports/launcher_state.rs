use std::io;
use std::os::fd::BorrowedFd;
use std::time::Instant;

use crate::imports::{self, config};
use imports::config::debug::{ENABLE_ALWAYS_FULL_REDRAW, FOOTER_STAT, FooterStat, HIDE_FOOTER, PRINT_REDRAW_FLAGS};
use imports::display_modes::{ActiveMode, DisplayModeData, EnterAction, SelectionChangeRequest, UiKind};
use imports::keyboard::{KeyAction, KeyData};
use imports::layout::Layout;
use imports::list_selection::ListSelection;
use imports::pixel_buffer::PixelBuffer;
use imports::pointer::{PointerAction, PointerData, PointerTarget, get_pointer_target};
use imports::redraw::{RedrawFlags, RowKeys, redraw_list_rows};
use imports::rendering::Renderer;
use imports::system_access::{show_notification, spawn_self};
use imports::user_input::UserTextInput;
use imports::wayland::paste::paste_from_clipboard;
use imports::wayland::protocol::wl_pointer;
use imports::wayland::window::WaylandWindow;

pub struct LauncherState {
    window: WaylandWindow,
    pub(crate) key_data: KeyData,
    user_input: UserTextInput,
    mode_data: DisplayModeData,
    ui_kind: UiKind,
    renderer: Renderer,
    redraw_flags: RedrawFlags,
    pointer_data: PointerData,
    last_drawn_selection: Option<ListSelection>,
    last_drawn_row_keys: RowKeys, // What each visible list slot showed at the last draw
    last_drawn_selected_row_key: Option<u32>, // The key of the selected row at the last draw (what the footer shows)
    oldest_pending_input: Option<Instant>, // When the earliest input not yet drawn arrived (for the frame time stat)
    is_focused: bool,
    is_ui_switch_requested: bool, // True once we've launched the other UI (so a held key doesn't launch it repeatedly)
}

impl LauncherState {
    pub fn new(
        window: WaylandWindow,
        bg_buffer: PixelBuffer,
        overlay_buffer: PixelBuffer,
        highlight_buffer: PixelBuffer,
        caret_buffer: PixelBuffer,
        key_data: KeyData,
        layout: Layout,
        ui_kind: UiKind,
        start_mode: ActiveMode,
    ) -> Self {
        let mut renderer = Renderer::new(bg_buffer, overlay_buffer, highlight_buffer, caret_buffer, layout);
        let mode_data = DisplayModeData::new(ui_kind, start_mode, &mut renderer);

        Self {
            window,
            key_data,
            user_input: UserTextInput::new(),
            mode_data,
            ui_kind,
            renderer,
            redraw_flags: RedrawFlags::NONE,
            pointer_data: PointerData::new(),
            last_drawn_selection: None,
            last_drawn_row_keys: RowKeys::new(),
            last_drawn_selected_row_key: None,
            oldest_pending_input: None,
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

    // -----------------------------------------------------------------------------------------------------------------
    // For the event loop (the window itself stays private to the state)

    /// The compositor connection's socket, for polling. Readable means call `handle_wayland_events()`
    pub fn get_wayland_fd(&self) -> BorrowedFd<'_> {
        self.window.get_fd()
    }

    /// Reads what the compositor has sent and handles every event in it. Errors if the connection is lost or broken
    pub fn handle_wayland_events(&mut self) -> io::Result<()> {
        self.window.fill()?;
        while let Some(event) = self.window.next_event()? {
            self.on_wayland_event(event);
        }
        Ok(())
    }

    /// Sends the requests that handling events has queued up
    pub fn flush_wayland(&mut self) -> io::Result<()> {
        self.window.flush()
    }

    // -----------------------------------------------------------------------------------------------------------------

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
        if !self.redraw_flags.is_empty() {
            self.redraw();
        }
    }

    /// Records whether our surface has keyboard focus (the border color follows it).
    pub fn set_focused(&mut self, focused: bool) {
        if self.is_focused != focused {
            self.is_focused = focused;
            self.request_redraw(RedrawFlags::BORDER);
        }
    }

    pub fn redraw(&mut self) {
        let redraw_start = Instant::now();
        let stat_start = match FOOTER_STAT {
            FooterStat::DebugUpdateTime => self.oldest_pending_input.take().unwrap_or(redraw_start),
            _ => redraw_start,
        };
        let redraw_flags = std::mem::take(&mut self.redraw_flags);
        if PRINT_REDRAW_FLAGS {
            println!("REDRAW: {:?}", redraw_flags);
        }

        // First try to re-draw only the parts that changed
        // Note: A full redraw flag overrides the others. With no flags at all (e.g. first draw) a full redraw is done
        let mut is_drawn = false;
        if let Some(last_drawn_selection) = self.last_drawn_selection {
            if redraw_flags.is_partial() {
                // Mode's list: all rows re-done if flagged, otherwise only those that changed (filtering, selection
                // or scrolling)
                let mode = self.mode_data.get_mut();
                is_drawn = true;
                if redraw_flags.contains(RedrawFlags::FULL_LIST_AREA) {
                    self.renderer.clear_list_area(&mode.get_content_regions());
                    mode.draw_list(&mut self.renderer);
                } else if redraw_flags.contains(RedrawFlags::PARTIAL_LIST_ROWS) {
                    redraw_list_rows(
                        mode,
                        &mut self.renderer,
                        last_drawn_selection,
                        &self.last_drawn_row_keys,
                    );
                }

                // Header & footer
                if redraw_flags.contains(RedrawFlags::HEADER) {
                    mode.update_header(&mut self.renderer);
                }
                if redraw_flags.contains(RedrawFlags::FOOTER) && !HIDE_FOOTER {
                    // Note: When only the rows changed, the footer is the same if the same entry is still selected
                    // (the clipboard's age text may go stale, which is fine). A selection with no key never matches
                    let selected_row_key = mode.get_selected_row_key();
                    let is_footer_unchanged = redraw_flags.contains(RedrawFlags::PARTIAL_LIST_ROWS)
                        && !redraw_flags.contains(RedrawFlags::FULL_LIST_AREA)
                        && selected_row_key.is_some()
                        && selected_row_key == self.last_drawn_selected_row_key;
                    if !is_footer_unchanged {
                        self.renderer.clear_footer();
                        mode.draw_footer(&mut self.renderer);
                    }
                }

                // Query box
                if redraw_flags.contains(RedrawFlags::QUERY) {
                    if !config::debug::HIDE_QUERY_AREA {
                        mode.update_query_text(&mut self.renderer, &self.user_input);
                    }
                }

                // Outer-most border (used to indicate focus)
                if redraw_flags.contains(RedrawFlags::BORDER) {
                    self.renderer.draw_focus_border(self.is_focused);
                }
            }
        }

        // Re-draw full display if needed
        if !is_drawn {
            self.renderer.draw_shared_background(self.is_focused);
            self.mode_data.get_mut().draw_all(&mut self.renderer, &self.user_input);
        }

        // Remember what the list looked like, so the next list change can be compared against it
        let mode = self.mode_data.get_mut();
        self.last_drawn_selection = Some(mode.get_list_selection());
        self.last_drawn_row_keys = mode.collect_row_keys();
        self.last_drawn_selected_row_key = mode.get_selected_row_key();

        self.renderer.draw_footer_stat(
            stat_start,
            self.last_drawn_selection.and_then(|selection| selection.get_selected()),
            mode.get_total_rows(),
        );
        let drawn_rects = self.renderer.overlay.buffer.take_debug_drawn_rects();
        self.window.present(
            self.renderer.get_bg_damage_rects(),
            self.renderer.overlay.get_damage_rects(),
            self.renderer.get_highlight_xy(),
            self.renderer.get_caret_xy(),
            &drawn_rects,
        );
        self.renderer.clear_damage();
    }

    /// Carries out one action (from a key press or one repeat of it).
    pub fn apply_key_action(&mut self, action: &KeyAction) {
        if FOOTER_STAT == FooterStat::DebugUpdateTime {
            self.oldest_pending_input.get_or_insert_with(Instant::now);
        }
        // Each arm only flags what its action requires, and the follow-up work
        // happens once after the match
        let mut query_changed = false;
        let mut needs_full_redraw = false;
        let mut mode_redraw_flags = RedrawFlags::NONE;
        let mut is_caret_moved = false;

        let user_input = &mut self.user_input;
        match action {
            KeyAction::Quit => self.quit(),
            KeyAction::Enter => match self.mode_data.on_enter(user_input.as_str()) {
                EnterAction::Stay => {}
                EnterAction::Exit => self.quit(),
                EnterAction::LaunchApp(request) => {
                    let token_str = self.window.request_activation_token(&request.app_id);
                    match request.run(token_str.as_deref()) {
                        Ok(()) => self.quit(),
                        // Stay open so a broken entry doesn't make the launcher vanish silently
                        Err(err) => {
                            eprintln!("Failed to launch {}: {err}", request.display_name);
                            show_notification(
                                &format!("Failed to launch {}", request.display_name),
                                &err.to_string(),
                                10000,
                            );
                        }
                    }
                }
                EnterAction::UpdateInput { text_str } => {
                    user_input.set_text(&text_str);
                    query_changed = true;
                    needs_full_redraw = true;
                }
            },
            KeyAction::AltEnter => needs_full_redraw = self.mode_data.get_mut().on_alt_enter(user_input.as_str()),
            KeyAction::ScrollRows(delta) => {
                mode_redraw_flags = self
                    .mode_data
                    .get_mut()
                    .change_selection(SelectionChangeRequest::JumpRows(*delta));
            }
            KeyAction::ScrollToStart => {
                mode_redraw_flags = self
                    .mode_data
                    .get_mut()
                    .change_selection(SelectionChangeRequest::ToStart)
            }
            KeyAction::ScrollToEnd => {
                mode_redraw_flags = self.mode_data.get_mut().change_selection(SelectionChangeRequest::ToEnd)
            }
            KeyAction::SnapToVisibleStart => {
                mode_redraw_flags = self
                    .mode_data
                    .get_mut()
                    .change_selection(SelectionChangeRequest::ToVisibleStart)
            }
            KeyAction::SnapToVisibleEnd => {
                mode_redraw_flags = self
                    .mode_data
                    .get_mut()
                    .change_selection(SelectionChangeRequest::ToVisibleEnd)
            }
            KeyAction::InsertChar(typed_char) => {
                let mut utf8_buf = [0u8; 4];
                let text = typed_char.encode_utf8(&mut utf8_buf);
                match self.mode_data.switch_mode_from_trigger(text) {
                    Some(is_mode_changed) => {
                        query_changed = is_mode_changed;
                        needs_full_redraw = is_mode_changed;
                    }
                    None => {
                        user_input.insert_str(text);
                        query_changed = true;
                    }
                }
            }
            KeyAction::Paste => match paste_from_clipboard() {
                // Note: Pasting bypasses the mode trigger check, so pasting '=' or '?' doesn't switch modes
                Ok(text) => {
                    query_changed = user_input.insert_pasted_str(&text);
                }
                Err(err) => eprintln!("Failed to paste from clipboard: {err}"),
            },
            KeyAction::DeleteCharLeft => {
                if user_input.is_empty() {
                    // Backspace on an empty input returns to search mode
                    if self.mode_data.set_mode(ActiveMode::AppSearch) {
                        query_changed = true;
                        needs_full_redraw = true;
                    }
                } else {
                    query_changed = user_input.backspace();
                }
            }
            KeyAction::DeleteCharRight => query_changed = user_input.delete(),
            KeyAction::DeleteWordLeft => query_changed = user_input.delete_word_left(),
            KeyAction::DeleteWordRight => query_changed = user_input.delete_word_right(),
            KeyAction::MoveCharLeft | KeyAction::MoveCharRight => {
                let delta = if matches!(action, KeyAction::MoveCharLeft) {
                    -1
                } else {
                    1
                };

                // Let the mode try to handle movement. A 'None' result means the mode does nothing,
                // in which case we fall back to a special case of mode cycling on empty inputs,
                // then finally just regular text input caret movement
                match self.mode_data.get_mut().on_horizontal_arrow(delta, user_input.as_str()) {
                    Some(handled_redraw_flags) => mode_redraw_flags = handled_redraw_flags,
                    None if user_input.is_empty() => {
                        needs_full_redraw = self.mode_data.cycle_mode(delta, user_input.as_str())
                    }
                    None if delta < 0 => is_caret_moved = user_input.move_left(),
                    None => is_caret_moved = user_input.move_right(),
                }
            }
            KeyAction::CycleMode(delta) => needs_full_redraw = self.mode_data.cycle_mode(*delta, user_input.as_str()),
            KeyAction::MoveWordLeft => is_caret_moved = user_input.move_word_left(),
            KeyAction::MoveWordRight => is_caret_moved = user_input.move_word_right(),
            KeyAction::MoveToStart => is_caret_moved = user_input.home(),
            KeyAction::MoveToEnd => is_caret_moved = user_input.end(),
            KeyAction::Tab => mode_redraw_flags = self.mode_data.get_mut().on_tab(user_input.as_str()),
            KeyAction::Save => {
                // Note: A save clears the query, so the saved entry is shown (at the top) as confirmation
                if self.mode_data.get_mut().on_save(user_input.as_str()) {
                    user_input.set_text("");
                    query_changed = true;
                    needs_full_redraw = true;
                }
            }
            KeyAction::Hide => needs_full_redraw = self.mode_data.get_mut().on_hide(user_input.as_str()),
            KeyAction::SwitchUi => self.request_ui_switch(),
            KeyAction::ClearCaches => needs_full_redraw = self.mode_data.get_mut().on_clear_caches(),
            KeyAction::DebugIconPath => {
                if let Some(appsearch) = self.mode_data.get_active_appsearch_mut() {
                    appsearch.debug_icon_path(&mut self.renderer.icon_loader);
                }
            }
            KeyAction::ShowDesktopFile => {
                if let Some(appsearch) = self.mode_data.get_active_appsearch_mut() {
                    if appsearch.show_desktop_file() {
                        // We're opening a file manager, so close the launcher to get out of the way
                        self.quit();
                    }
                }
            }
        }

        // Note: The mode says which of its parts the new query changed. Anything that also switched mode is a full
        // redraw
        let mut redraw_flags = mode_redraw_flags | RedrawFlags::QUERY.when(is_caret_moved);
        if query_changed {
            redraw_flags |= RedrawFlags::QUERY | self.update_query();
        }
        if needs_full_redraw || ENABLE_ALWAYS_FULL_REDRAW {
            redraw_flags |= RedrawFlags::FULL;
        }
        if !redraw_flags.is_empty() {
            self.request_redraw(redraw_flags);
        }
    }

    /// Carries out one action from the mouse/pointer (see `PointerAction`)
    fn apply_pointer_action(&mut self, action: PointerAction) {
        if FOOTER_STAT == FooterStat::DebugUpdateTime {
            self.oldest_pending_input.get_or_insert_with(Instant::now);
        }
        let mut is_caret_moved = false;

        let mode_redraw_flags = match action {
            PointerAction::ScrollSelection(delta) => self
                .mode_data
                .get_mut()
                .change_selection(SelectionChangeRequest::JumpRowsNoWrap(delta)),
            PointerAction::ScrollViewport { num_rows_to_scroll, select_slot } => self
                .mode_data
                .get_mut()
                .change_selection(SelectionChangeRequest::ScrollViewport { num_rows_to_scroll, select_slot }),
            PointerAction::Close => self.quit(),
            PointerAction::ClickQuery(click_x) => {
                let user_input = &mut self.user_input;
                let caret_idx = self.renderer.get_query_caret_idx_at(user_input.as_str(), click_x);
                is_caret_moved = user_input.set_cursor_idx(caret_idx);
                self.mode_data.get_mut().on_query_clicked(user_input.as_str())
            }
            PointerAction::ClickHeader(pos) => self
                .mode_data
                .get_mut()
                .on_header_clicked(pos, self.user_input.as_str()),
            PointerAction::ClickVisibleRow(slot) => {
                // Note: Enter acts on the selected row, so select it first. If Enter doesn't exit, the selection
                // change still needs drawing
                let flags = self
                    .mode_data
                    .get_mut()
                    .change_selection(SelectionChangeRequest::ToVisibleRow(slot));
                self.apply_key_action(&KeyAction::Enter);
                flags
            }
            PointerAction::CopyVisibleRow(slot) => {
                // Note: Select the row first so the copied text matches what's highlighted
                let mode = self.mode_data.get_mut();
                let flags = mode.change_selection(SelectionChangeRequest::ToVisibleRow(slot));
                mode.on_copy();
                flags
            }
            PointerAction::HoverVisibleRow(slot) => self
                .mode_data
                .get_mut()
                .change_selection(SelectionChangeRequest::ToVisibleRow(slot)),
        };

        let mut redraw_flags = mode_redraw_flags | RedrawFlags::QUERY.when(is_caret_moved);
        if ENABLE_ALWAYS_FULL_REDRAW {
            redraw_flags |= RedrawFlags::FULL;
        }
        if !redraw_flags.is_empty() {
            self.request_redraw(redraw_flags);
        }
    }

    /// The pointer moved to `pos`. Moving onto a different filled row selects it. Only a change of row counts, so
    /// jitter within a row can't take the selection back after the keyboard moved it
    pub fn on_pointer_moved(&mut self, pos: (i32, i32)) {
        // Note: Header, query and empty space leave the selection (and the remembered row) alone
        let PointerTarget::Row(slot) = self.get_pointer_target(pos) else {
            return;
        };
        if self.pointer_data.set_hovered_slot(slot) {
            self.apply_pointer_action(PointerAction::HoverVisibleRow(slot));
        }
    }

    /// The wheel scrolled `rows` rows (negative is up) with the pointer at `pos`. Over the list, the view scrolls and
    /// the row under the pointer is selected, so the highlight stays on screen. Elsewhere (including empty list
    /// space) the selection moves instead, like the arrow keys (but without wrapping around)
    pub fn on_pointer_scroll(&mut self, rows: isize, pos: (i32, i32)) {
        let PointerTarget::Row(slot) = self.get_pointer_target(pos) else {
            self.apply_pointer_action(PointerAction::ScrollSelection(rows));
            return;
        };
        self.pointer_data.set_hovered_slot(slot); // The row under the pointer is now selected, so it isn't a 'new' hover
        self.apply_pointer_action(PointerAction::ScrollViewport { num_rows_to_scroll: rows, select_slot: slot });
    }

    /// The pointer left the window, so the next row it moves onto counts as new
    pub fn on_pointer_leave(&mut self) {
        self.pointer_data.on_leave();
    }

    /// A mouse button was released with the pointer at `pos` (in buffer pixels). Clicks act on release (where the
    /// press started doesn't matter), so the user can cancel a mistaken press by dragging off the list first
    pub fn on_pointer_released(&mut self, button: u32, pos: (i32, i32)) {
        let target = self.get_pointer_target(pos);
        let action = match (button, target) {
            // A right click in the right-most part of the query area closes (like pressing Escape)
            (wl_pointer::BTN_RIGHT, PointerTarget::QueryCloseZone) => PointerAction::Close,
            // Clicking anywhere in the query area moves the caret (only the x position matters)
            (wl_pointer::BTN_LEFT, PointerTarget::Query | PointerTarget::QueryCloseZone) => {
                PointerAction::ClickQuery(pos.0)
            }
            // Clicking the header is up to the mode (e.g. the clipboard's tabs)
            (wl_pointer::BTN_LEFT, PointerTarget::Header) => PointerAction::ClickHeader(pos),
            // Clicking a row that has something in it acts like pressing Enter on it
            // Note: Empty slots are a separate target, or Enter would act on whatever was already selected
            (wl_pointer::BTN_LEFT, PointerTarget::Row(slot)) => PointerAction::ClickVisibleRow(slot),
            // Right clicking a row copies its exec (only does something in app search)
            (wl_pointer::BTN_RIGHT, PointerTarget::Row(slot)) => PointerAction::CopyVisibleRow(slot),
            _ => return,
        };
        self.apply_pointer_action(action);
    }

    /// What's under the pointer at `pos` (in buffer pixels) for the active mode
    fn get_pointer_target(&mut self, pos: (i32, i32)) -> PointerTarget {
        let mode = self.mode_data.get_mut();
        get_pointer_target(
            pos,
            self.renderer.layout.input,
            &mode.get_content_regions(),
            mode.get_num_visible_rows(),
        )
    }

    /// Marks the content as changed and draws immediately if the window can show a
    /// frame. Otherwise (still waiting for the first configure, or a frame is in
    /// flight) the later `on_configure`/frame callback does the draw, which batches
    /// bursts of input into one redraw per displayed frame. Requests made in the
    /// meantime are combined (all the flagged parts get redrawn).
    fn request_redraw(&mut self, flags: RedrawFlags) {
        self.redraw_flags |= flags;
        if self.window.can_present() {
            self.redraw();
        }
    }

    /// Tells the active mode about the new query. Returns which parts of the mode's display changed as a result
    fn update_query(&mut self) -> RedrawFlags {
        let query_str = self.user_input.as_str();
        self.mode_data.get_mut().on_query_changed(query_str)
    }
}
