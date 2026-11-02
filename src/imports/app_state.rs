use memmap2::MmapMut;
use std::fmt::Write;
use std::time::Instant;

use crate::imports;
use imports::app_listing::{AppList, print_desktop_entry_info};
use imports::calculator::{CalcDisplay, CalcHistory};
use imports::config as cfg;
use imports::icons::IconData;
use imports::keyboard::{KeyAction, KeyData};
use imports::launch::{copy_to_clipboard, launch, show_notification};
use imports::layout::{Layout, Rect};
use imports::pixel_buffer::PixelBuffer;
use imports::spellcheck::{SpellList, spell_query_word};
use imports::text_rendering::TextBoxDrawer;
use imports::user_input::UserTextInput;
use imports::wayland_window::WaylandWindow;

/// What the user asked for, shown as a glyph left of the input. Set by typing a trigger
/// character (never inserted into the text) and cleared by backspacing on empty input.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Apps,
    Spell,
    Calc,
}

impl Mode {
    fn get_glyph(self) -> &'static str {
        match self {
            Mode::Apps => "@",
            Mode::Spell => "?",
            Mode::Calc => "=",
        }
    }

    fn get_placeholder(self) -> &'static str {
        match self {
            Mode::Apps => cfg::PLACEHOLDER_APPS_TEXT,
            Mode::Spell => cfg::PLACEHOLDER_SPELL_TEXT,
            Mode::Calc => cfg::PLACEHOLDER_CALC_TEXT,
        }
    }

    fn from_trigger(text: &str) -> Option<Mode> {
        match text {
            "@" => Some(Mode::Apps),
            "?" => Some(Mode::Spell),
            "=" => Some(Mode::Calc),
            _ => None,
        }
    }
}

/// What the list area is currently showing. Each variant holds the data only that view
/// needs, so two views can never be active at once.
enum View {
    Apps,
    Empty,             // Spell mode with nothing typed yet: a blank list
    Spell(SpellList),  // Spell mode with a word typed
    Calc(CalcDisplay), // Calc mode, or app mode where no app matched a query with a number in it
}

/// Picks the view for a mode and query. Spell mode shows nothing until there's text.
/// App mode re-filters the list, falling back to the calculator if nothing matched
/// and the query has a digit.
fn get_view_for_query(mode: Mode, query_str: &str, apps_list: &mut AppList) -> View {
    match mode {
        Mode::Calc => View::Calc(CalcDisplay::for_expression(query_str.trim())),
        Mode::Spell => match spell_query_word(query_str) {
            Some(word_str) => View::Spell(SpellList::for_word(word_str)),
            None => View::Empty,
        },
        Mode::Apps => {
            apps_list.order_by_query(query_str);
            if apps_list.get_match_count() == 0 && query_str.chars().any(|c| c.is_ascii_digit()) {
                View::Calc(CalcDisplay::for_expression(query_str.trim()))
            } else {
                View::Apps
            }
        }
    }
}

pub struct AppState {
    window: WaylandWindow,
    pub(crate) key_data: KeyData,
    user_input: UserTextInput,
    mode: Mode,
    view: View,
    apps_list: AppList,        // Kept across views; re-filtered whenever the query changes in app mode
    calc_history: CalcHistory, // Kept across views too, since it outlives any one expression
    input_text: TextBoxDrawer,
    list_text: TextBoxDrawer,
    footer_text: TextBoxDrawer,
    display_buffer: PixelBuffer,
    scratch_string: String,
    layout: Layout,
    icons: IconData,
    needs_redraw: bool,
    is_focused: bool,
}

impl AppState {
    pub fn new(window: WaylandWindow, pixels: MmapMut, key_data: KeyData, layout: Layout) -> Self {
        let (mut apps_list, icon_names) = AppList::read_system_entries(cfg::TERMINAL_EXEC);
        let icons = IconData::new(cfg::ICON_SIZE, icon_names);

        // Comments are shortened to the footer's width once here, not on every draw.
        let mut footer_text = TextBoxDrawer::new_from_font_bytes(cfg::FONT_BYTES, cfg::FOOTER_FONT_SIZE);
        let footer_text_w = layout.footer.inset(cfg::FOOTER_PADDING_X, 0).w;
        apps_list.map_comments(|c| footer_text.truncate_to_width(c, footer_text_w));

        Self {
            window,
            key_data,
            user_input: UserTextInput::new(),
            mode: Mode::Apps,
            view: View::Apps,
            apps_list,
            calc_history: CalcHistory::new(),
            input_text: TextBoxDrawer::new_from_font_bytes(cfg::FONT_BYTES, cfg::INPUT_FONT_SIZE),
            list_text: TextBoxDrawer::new_from_font_bytes(cfg::FONT_BYTES, cfg::LIST_FONT_SIZE),
            footer_text,
            display_buffer: PixelBuffer::new(pixels, layout.size),
            scratch_string: String::with_capacity(64),
            layout,
            icons,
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

        self.display_buffer.fill(cfg::SEARCH_WINDOW_BG_COLOR_BGRA);

        // Text box background: a full-width band of rows near the top.
        self.display_buffer
            .fill_rect(self.layout.input, cfg::INPUT_BG_COLOR_BGRA);
        self.display_buffer
            .fill_rect(self.layout.top_divider, cfg::DIVIDER_COLOR_BGRA);
        self.display_buffer
            .fill_rect(self.layout.bot_divider, cfg::DIVIDER_COLOR_BGRA);
        self.display_buffer
            .fill_rect(self.layout.footer, cfg::FOOTER_BG_COLOR_BGRA);

        let (text, txt_color) = if self.user_input.is_empty() {
            (self.mode.get_placeholder(), Some(cfg::DIM_TXT_COLOR_BGR))
        } else {
            (self.user_input.as_str(), None)
        };
        let input_content_rect = self.layout.input.inset(cfg::INPUT_PADDING_X, 0);
        self.input_text.draw_text(
            &mut self.display_buffer,
            self.mode.get_glyph(),
            input_content_rect,
            Some(cfg::MODE_GLYPH_COLOR_BGR),
        );
        let input_text_rect = input_content_rect.skip_left(cfg::MODE_SLOT_W);
        self.input_text
            .draw_text(&mut self.display_buffer, text, input_text_rect, txt_color);

        let caret_x = self
            .input_text
            .caret_x(input_text_rect, self.user_input.before_cursor());
        let caret_y = self.input_text.caret_y_range(input_text_rect);
        self.display_buffer.draw_vline(caret_x, caret_y, cfg::CARET_COLOR_BGRA);

        // Draw outer-most border
        let border_color = if self.is_focused {
            cfg::BORDER_FOCUSED_COLOR_BGRA
        } else {
            cfg::BORDER_UNFOCUSED_COLOR_BGRA
        };
        self.display_buffer.draw_border(cfg::BORDER_WIDTH, border_color);

        if matches!(self.view, View::Apps) {
            for (row, (app_index, app, is_selected)) in self.apps_list.get_visible_entries(cfg::NUM_ROWS).enumerate() {
                let row_rect = self.layout.list_row(row);
                // Content is padded from the row itself, independent of the highlight's inset.
                let content_rect = row_rect.inset(cfg::LIST_ROW_PADDING_X, 0);
                if is_selected {
                    self.display_buffer.fill_rect(
                        row_rect.inset(cfg::LIST_HIGHLIGHT_INSET_X, cfg::LIST_HIGHLIGHT_INSET_Y),
                        cfg::LIST_SELECTED_BG_COLOR_BGRA,
                    );
                }

                // Icons load on first sight (visible rows only) and are cached.
                // Missing icons (including apps with no `Icon=`) draw the placeholder.
                let icon_y = content_rect.y + (content_rect.h - cfg::ICON_SIZE) / 2;
                self.display_buffer.draw_icon(
                    self.icons.get_pixels(app_index),
                    cfg::ICON_SIZE,
                    (content_rect.x, icon_y),
                );

                // The text always leaves room for an icon so names line up
                // whether or not an icon was found.
                let name_rect = content_rect.skip_left(cfg::ICON_SIZE + cfg::ICON_TEXT_GAP);
                self.list_text
                    .draw_text(&mut self.display_buffer, &app.name, name_rect, None);

                if cfg::INDICATE_APP_TYPES {
                    if let Some(app_type) = &app.type_indicator {
                        self.list_text.draw_text_right(
                            &mut self.display_buffer,
                            app_type,
                            name_rect,
                            Some(cfg::DIM_TXT_COLOR_BGR),
                        );
                    }
                }
            }

            // Draw comment text
            if let Some((_, _, details)) = self.apps_list.get_selection() {
                if let Some(comment) = &details.comment {
                    let footer_text_rect = self.layout.footer.inset(cfg::FOOTER_PADDING_X, 0);
                    self.footer_text.draw_text(
                        &mut self.display_buffer,
                        comment,
                        footer_text_rect,
                        Some(cfg::DIM_TXT_COLOR_BGR),
                    );
                }
            }
        }

        // Draw calculator result preview
        if let View::Calc(calc) = &self.view {
            let slot_rect = self.layout.list_rows(0, cfg::CALC_PREVIEW_ROWS);
            let band_rect = Rect { h: slot_rect.h - cfg::CALC_PREVIEW_GAP_Y, ..slot_rect };
            self.display_buffer.fill_rect(
                band_rect.inset(cfg::LIST_HIGHLIGHT_INSET_X, 0),
                cfg::CALC_PREVIEW_BG_COLOR_BGRA,
            );
            let content_rect = band_rect.inset(cfg::LIST_ROW_PADDING_X, 0);
            let txt_color = calc.is_invalid().then_some(cfg::DIM_TXT_COLOR_BGR);
            self.list_text.draw_text_center(
                &mut self.display_buffer,
                calc.get_preview_text(),
                content_rect,
                txt_color,
            );
        }

        // Calculator history: past results below the preview. Each row has its expression on
        // the left, its result on the right and a '=' a little right of center, with a line
        // along the top (drawn after the highlight so it shows on the selected row too).
        if self.mode == Mode::Calc {
            for (row, (expr_str, result_str, is_selected)) in
                self.calc_history.get_visible_rows(cfg::CALC_HISTORY_ROWS).enumerate()
            {
                // Draw partial divider lines under each calculation history entry
                let row_rect = self.layout.list_row(row + cfg::CALC_PREVIEW_ROWS);
                let line_rect = Rect::new(
                    (
                        row_rect.x + cfg::CALC_ROW_LINE_INSET_X,
                        row_rect.y + row_rect.h - cfg::CALC_ROW_LINE_HEIGHT,
                    ),
                    (row_rect.w - 2 * cfg::CALC_ROW_LINE_INSET_X, cfg::CALC_ROW_LINE_HEIGHT),
                );
                self.display_buffer.fill_rect(line_rect, cfg::CALC_ROW_LINE_COLOR_BGRA);

                // Draw highlight if history entry is selected. It reaches up by one line's height
                // so it also covers the line along the bottom of the row above.
                let content_rect = row_rect.inset(cfg::LIST_ROW_PADDING_X, 0);
                if is_selected {
                    let highlight_rect = row_rect.inset(cfg::LIST_HIGHLIGHT_INSET_X, cfg::LIST_HIGHLIGHT_INSET_Y);
                    self.display_buffer.fill_rect(
                        Rect {
                            y: highlight_rect.y - cfg::CALC_ROW_LINE_HEIGHT,
                            h: highlight_rect.h + cfg::CALC_ROW_LINE_HEIGHT,
                            ..highlight_rect
                        },
                        cfg::LIST_SELECTED_BG_COLOR_BGRA,
                    );
                }

                let equals_rect = Rect {
                    x: self.layout.calc_equals_x - cfg::CALC_EQUALS_W / 2,
                    w: cfg::CALC_EQUALS_W,
                    ..content_rect
                };
                // A long expression is shortened so it stops before the '='
                let expr_rect = Rect { w: equals_rect.x - content_rect.x, ..content_rect };
                let expr_text = self.list_text.truncate_to_width(expr_str, expr_rect.w);
                self.list_text
                    .draw_text(&mut self.display_buffer, &expr_text, expr_rect, None);
                self.list_text.draw_text_center(
                    &mut self.display_buffer,
                    "=",
                    equals_rect,
                    Some(cfg::DIM_TXT_COLOR_BGR),
                );
                self.list_text
                    .draw_text_right(&mut self.display_buffer, result_str, content_rect, None);
            }
        }

        // Spell-check rows: plain text, no icons
        if let View::Spell(spell) = &self.view {
            for (row, (text, is_selected)) in spell.rows().enumerate() {
                let row_rect = self.layout.list_row(row);
                let content_rect = row_rect.inset(cfg::LIST_ROW_PADDING_X, 0);
                if is_selected {
                    self.display_buffer.fill_rect(
                        row_rect.inset(cfg::LIST_HIGHLIGHT_INSET_X, cfg::LIST_HIGHLIGHT_INSET_Y),
                        cfg::LIST_SELECTED_BG_COLOR_BGRA,
                    );
                }
                self.list_text
                    .draw_text_center(&mut self.display_buffer, text, content_rect, None);
            }

            if let Some(note) = spell.note() {
                let footer_text_rect = self.layout.footer.inset(cfg::FOOTER_PADDING_X, 0);
                self.footer_text.draw_text(
                    &mut self.display_buffer,
                    note,
                    footer_text_rect,
                    Some(cfg::DIM_TXT_COLOR_BGR),
                );
            }
        }

        // Draw frame render timing
        if cfg::SHOW_RENDER_TIME {
            let footer_text_rect = self.layout.footer.inset(cfg::FOOTER_PADDING_X, 0);
            self.scratch_string.clear();
            let _ = write!(&mut self.scratch_string, "{}us", redraw_start.elapsed().as_micros());
            self.footer_text.draw_text_right(
                &mut self.display_buffer,
                &self.scratch_string,
                footer_text_rect,
                Some(cfg::DIM_TXT_COLOR_BGR),
            );
        }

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
            KeyAction::Enter if self.mode == Mode::Calc || matches!(self.view, View::Calc(_)) => {
                // A selected history row is recalled; otherwise the live expression is saved.
                // Either way the result replaces the input. Incomplete expressions do nothing.
                // In app mode this is the calculator fallback, so a success also enters calc mode.
                let result_str = match self.calc_history.get_selected_result() {
                    Some(history_result_str) => Some(history_result_str.to_string()),
                    None => self.calc_history.commit(user_input.as_str().trim()),
                };
                if let Some(result_str) = result_str {
                    self.mode = Mode::Calc;
                    user_input.set_text(&result_str);
                    query_changed = true;
                    redraw = true;
                }
            }
            KeyAction::Enter => {
                match &self.view {
                    View::Spell(spell) => {
                        if let Some(word) = spell.selection() {
                            match copy_to_clipboard(word) {
                                Ok(()) => {
                                    show_notification("Copied to clipboard", word, 3000);
                                    std::process::exit(0);
                                }
                                // Stay open on failure so the error isn't lost.
                                Err(err) => eprintln!("Failed to copy '{word}': {err}"),
                            }
                        }
                    }
                    View::Calc(_) | View::Empty => {}
                    View::Apps => {
                        if let Some((_, app, details)) = self.apps_list.get_selection() {
                            match launch(details) {
                                Ok(()) => std::process::exit(0),
                                // Stay open so a broken entry doesn't make the launcher vanish silently.
                                Err(err) => eprintln!("Failed to launch {}: {err}", app.name),
                            }
                        }
                    }
                }
            }
            KeyAction::ScrollRows(delta) if self.mode == Mode::Calc => {
                redraw = self.calc_history.move_selection(*delta, cfg::CALC_HISTORY_ROWS);
            }
            KeyAction::ScrollToStart if self.mode == Mode::Calc => {
                redraw = self.calc_history.move_selection_to_start(cfg::CALC_HISTORY_ROWS);
            }
            KeyAction::ScrollToEnd if self.mode == Mode::Calc => {
                redraw = self.calc_history.move_selection_to_end(cfg::CALC_HISTORY_ROWS);
            }
            KeyAction::ScrollRows(delta) => {
                redraw = match &mut self.view {
                    View::Apps => self.apps_list.move_selection(*delta, cfg::NUM_ROWS),
                    View::Spell(spell) => spell.move_selection(*delta),
                    View::Calc(_) | View::Empty => false,
                };
            }
            KeyAction::ScrollToStart => {
                redraw = match &mut self.view {
                    View::Apps => self.apps_list.move_selection_to_start(cfg::NUM_ROWS),
                    View::Spell(spell) => spell.move_selection_to_start(),
                    View::Calc(_) | View::Empty => false,
                };
            }
            KeyAction::ScrollToEnd => {
                redraw = match &mut self.view {
                    View::Apps => self.apps_list.move_selection_to_end(cfg::NUM_ROWS),
                    View::Spell(spell) => spell.move_selection_to_end(),
                    View::Calc(_) | View::Empty => false,
                };
            }
            KeyAction::InsertText(text) => {
                if let Some(new_mode) = Mode::from_trigger(text) {
                    // Trigger characters switch mode and are never added to the text.
                    if new_mode != self.mode {
                        self.mode = new_mode;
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
                if user_input.is_empty() && self.mode != Mode::Apps {
                    // Backspacing on an empty box leaves the special mode.
                    self.mode = Mode::Apps;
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
                if matches!(self.view, View::Apps)
                    && let Some((app_index, app, details)) = self.apps_list.get_selection()
                {
                    println!();
                    println!("--- {} ---", app.name);
                    let desktop_path = print_desktop_entry_info(&details.id);
                    self.icons.print_info(app_index);
                    let path_text =
                        desktop_path.map_or_else(|| "desktop file not found".to_string(), |p| p.display().to_string());
                    show_notification(&app.name, &path_text, 15000);
                }
            }
            KeyAction::DebugExec => {
                if matches!(self.view, View::Apps)
                    && let Some((_, app, details)) = self.apps_list.get_selection()
                {
                    println!();
                    println!("{} exec:", app.name);
                    println!("{}", details.exec);
                    show_notification(&app.name, &details.exec, 15000);
                }
            }
        }

        if query_changed {
            // Typing (or any other change to the query) hands selection back to the input row
            self.calc_history.reset_selection();
            self.view = get_view_for_query(self.mode, self.user_input.as_str(), &mut self.apps_list);
        }
        if redraw {
            self.request_redraw();
        }
    }
}
