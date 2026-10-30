use memmap2::MmapMut;
use std::fmt::Write;
use std::time::Instant;

use crate::imports;
use imports::app_listing::{AppList, print_desktop_entry_info};
use imports::calculator::{CalcDisplay, calc_query_expression};
use imports::config as cfg;
use imports::icons::IconData;
use imports::keyboard::{KeyAction, KeyData};
use imports::launch::{copy_to_clipboard, launch, show_notification};
use imports::layout::Layout;
use imports::pixel_buffer::PixelBuffer;
use imports::spellcheck::{SpellList, spell_query_word};
use imports::text::TextBoxDrawer;
use imports::text_input::UserTextInput;
use imports::wayland_window::WaylandWindow;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    AppSearch,
    Calculator,
    ClipboardHistory,
}

impl Mode {
    fn next(self) -> Self {
        match self {
            Mode::AppSearch => Mode::Calculator,
            Mode::Calculator => Mode::ClipboardHistory,
            Mode::ClipboardHistory => Mode::AppSearch,
        }
    }

    fn color_bgra(self) -> [u8; 4] {
        match self {
            Mode::AppSearch => cfg::SEARCH_WINDOW_BG_COLOR_BGRA,
            Mode::Calculator => [0x00, 0xFF, 0x00, 0xFF],
            Mode::ClipboardHistory => [0xFF, 0x00, 0x00, 0xFF],
        }
    }
}

pub struct AppState {
    window: WaylandWindow,
    pub(crate) key_data: KeyData,
    user_input: UserTextInput,
    menu_mode: Mode,
    apps_list: AppList,
    spell: Option<SpellList>, // Set while the query starts or ends with '?'; replaces the app list
    calc: Option<CalcDisplay>, // Set while the query starts or ends with '='; replaces the app list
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
            menu_mode: Mode::AppSearch,
            apps_list,
            spell: None,
            calc: None,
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

        self.display_buffer.fill(self.menu_mode.color_bgra());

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
            (cfg::PLACEHOLDER_TEXT, Some(cfg::DIM_TXT_COLOR_BGR))
        } else {
            (self.user_input.as_str(), None)
        };
        let input_text_rect = self.layout.input.inset(cfg::INPUT_PADDING_X, 0);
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

        if self.menu_mode == Mode::AppSearch && self.spell.is_none() && self.calc.is_none() {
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

        if self.menu_mode == Mode::AppSearch {
            // Calculator: a single centered row with the result, or a dimmed hint/error
            if let Some(calc) = &self.calc {
                let content_rect = self.layout.list_row(0).inset(cfg::LIST_ROW_PADDING_X, 0);
                let txt_color = calc.is_dim().then_some(cfg::DIM_TXT_COLOR_BGR);
                self.list_text
                    .draw_text_center(&mut self.display_buffer, calc.get_text(), content_rect, txt_color);
            }

            // Spell-check rows: plain text, no icons
            if let Some(spell) = &self.spell {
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
            KeyAction::Launch => {
                // Enter does nothing in calculator mode yet (copy & replace-with-result comes later)
                if self.menu_mode == Mode::AppSearch && self.calc.is_none() {
                    if let Some(spell) = &self.spell {
                        // Stay open after copying, so several words can be copied in turn.
                        if let Some(word) = spell.selection() {
                            match copy_to_clipboard(word) {
                                Ok(()) => show_notification("Copied to clipboard", word, 3000),
                                Err(err) => eprintln!("Failed to copy '{word}': {err}"),
                            }
                        }
                    } else if let Some((_, app, details)) = self.apps_list.get_selection() {
                        match launch(details) {
                            Ok(()) => std::process::exit(0),
                            // Stay open so a broken entry doesn't make the launcher vanish silently.
                            Err(err) => eprintln!("Failed to launch {}: {err}", app.name),
                        }
                    }
                }
            }
            KeyAction::NextMode => {
                self.menu_mode = self.menu_mode.next();
                println!("Tab pressed, switching menu mode");
                redraw = true;
            }
            KeyAction::ScrollRows(delta) => {
                redraw = self.menu_mode == Mode::AppSearch
                    && self.calc.is_none()
                    && match &mut self.spell {
                        Some(spell) => spell.move_selection(*delta),
                        None => self.apps_list.move_selection(*delta, cfg::NUM_ROWS),
                    };
            }
            KeyAction::ScrollToStart => {
                redraw = self.menu_mode == Mode::AppSearch
                    && self.calc.is_none()
                    && match &mut self.spell {
                        Some(spell) => spell.move_selection_to_start(),
                        None => self.apps_list.move_selection_to_start(cfg::NUM_ROWS),
                    };
            }
            KeyAction::ScrollToEnd => {
                redraw = self.menu_mode == Mode::AppSearch
                    && self.calc.is_none()
                    && match &mut self.spell {
                        Some(spell) => spell.move_selection_to_end(),
                        None => self.apps_list.move_selection_to_end(cfg::NUM_ROWS),
                    };
            }
            KeyAction::InsertText(text) => {
                user_input.insert_str(text);
                query_changed = true;
                redraw = true;
            }
            KeyAction::DeleteCharLeft => {
                query_changed = user_input.backspace();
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
                if self.menu_mode == Mode::AppSearch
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
                if self.menu_mode == Mode::AppSearch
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
            // An '=' at either end switches to the calculator, a '?' to spell-check. The app
            // list is left alone until the trigger goes away, then re-filtered for whatever
            // the query is now. If both are present, the calculator wins.
            let query = self.user_input.as_str();
            if let Some(expr) = calc_query_expression(query) {
                self.calc = Some(CalcDisplay::for_expression(expr));
                self.spell = None;
            } else {
                self.calc = None;
                match spell_query_word(query) {
                    Some(word) => self.spell = Some(SpellList::for_word(word)),
                    None => {
                        self.spell = None;
                        self.apps_list.order_by_query(query);
                    }
                }
            }
        }
        if redraw {
            self.request_redraw();
        }
    }
}
