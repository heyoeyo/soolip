use std::collections::HashMap;
use std::time::Instant;

use memmap2::MmapMut;
use wayland_client::QueueHandle;
use wayland_client::protocol::{
    wl_buffer::WlBuffer, wl_compositor::WlCompositor, wl_shm::WlShm, wl_surface::WlSurface,
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::ZwlrLayerShellV1;

use crate::imports;
use imports::app_listing::AppList;
use imports::config::{
    BOX_COLOR_BGRA, BOX_HEIGHT, BOX_MARGIN_XY, CARET_COLOR_BGRA, DISPLAY_WH, FONT_BYTES, FONT_SIZE, ICON_SIZE,
    ICON_TEXT_GAP, LIST_MAX_ROWS, LIST_ROW_HEIGHT, LIST_SELECTED_COLOR_BGRA, PLACEHOLDER_COLOR_BGR, PLACEHOLDER_TEXT,
    SHOW_RENDER_TIME, TERMINAL,
};
use imports::icons::{Icon, IconLoader};
use imports::keyboard::{KeyAction, KeyData};
use imports::launch::launch;
use imports::pixel_buffer::PixelBuffer;
use imports::text::TextBoxDrawer;
use imports::text_input::UserTextInput;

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
            Mode::AppSearch => [0x40, 0x40, 0x40, 0xFF],
            Mode::Calculator => [0x00, 0xFF, 0x00, 0xFF],
            Mode::ClipboardHistory => [0xFF, 0x00, 0x00, 0xFF],
        }
    }
}

#[allow(unused)]
pub struct AppState {
    compositor: WlCompositor,
    shm: WlShm,
    layer_shell: ZwlrLayerShellV1,
    surface: WlSurface,
    buffer: WlBuffer,
    pub(crate) key_data: KeyData,
    user_input: UserTextInput,
    qhandle: QueueHandle<AppState>,
    menu_mode: Mode,
    apps_list: AppList,
    txtdrawer: TextBoxDrawer,
    display_buffer: PixelBuffer,
    icon_cache: HashMap<String, Option<Icon>>,
    icon_loader: IconLoader,
    needs_redraw: bool,
    wait_for_compositor: bool,
}

impl AppState {
    pub fn new(
        compositor: WlCompositor,
        shm: WlShm,
        layer_shell: ZwlrLayerShellV1,
        surface: WlSurface,
        buffer: WlBuffer,
        pixels: MmapMut,
        qhandle: QueueHandle<AppState>,
        key_data: KeyData,
    ) -> Self {
        Self {
            compositor,
            shm,
            layer_shell,
            surface,
            buffer,
            key_data,
            user_input: UserTextInput::new(),
            qhandle,
            menu_mode: Mode::AppSearch,
            apps_list: AppList::read_system_entries(TERMINAL),
            txtdrawer: TextBoxDrawer::new_from_font_bytes(FONT_BYTES, FONT_SIZE, BOX_HEIGHT, BOX_MARGIN_XY),
            display_buffer: PixelBuffer::new(pixels, DISPLAY_WH),
            icon_cache: HashMap::new(),
            icon_loader: IconLoader::new(ICON_SIZE),
            needs_redraw: false,
            wait_for_compositor: false,
        }
    }

    /// Called when the compositor signals the previous frame was presented.
    pub fn on_compositor_frame_done(&mut self) {
        self.wait_for_compositor = false;
        if self.needs_redraw {
            self.redraw();
        }
    }

    /// Marks the content as changed and draws immediately if no frame is in flight.
    /// Otherwise the pending frame callback's `Done` handler does the draw, which
    /// batches bursts of input into one redraw per displayed frame.
    fn request_redraw(&mut self) {
        self.needs_redraw = true;
        if self.wait_for_compositor {
            return;
        }
        self.redraw();
    }

    pub fn redraw(&mut self) {
        let redraw_start = Instant::now();
        self.needs_redraw = false;
        self.wait_for_compositor = true;

        self.display_buffer.fill(self.menu_mode.color_bgra());

        // Text box background: a full-width band of rows near the top.
        self.display_buffer
            .fill_rows((0, BOX_HEIGHT + BOX_MARGIN_XY.1), BOX_COLOR_BGRA);

        let (text, txt_color) = if self.user_input.is_empty() {
            (PLACEHOLDER_TEXT, Some(PLACEHOLDER_COLOR_BGR))
        } else {
            (self.user_input.as_str(), None)
        };
        self.txtdrawer
            .draw_text(&mut self.display_buffer, text, (0, 0), txt_color);

        let caret_x = self.txtdrawer.caret_x(self.user_input.before_cursor());
        let caret_y = self.txtdrawer.caret_y_range(0);
        self.display_buffer.draw_vline(caret_x, caret_y, CARET_COLOR_BGRA);

        if self.menu_mode == Mode::AppSearch {
            for (row, (app, is_selected)) in self.apps_list.get_visible_entries(LIST_MAX_ROWS).enumerate() {
                let y = BOX_HEIGHT + BOX_MARGIN_XY.1 + row as i32 * LIST_ROW_HEIGHT;
                if is_selected {
                    self.display_buffer
                        .fill_rows((y, y + LIST_ROW_HEIGHT), LIST_SELECTED_COLOR_BGRA);
                }

                // Load on first sight (visible rows only), then reuse from the cache.
                if let Some(icon_str) = &app.icon_str {
                    if !self.icon_cache.contains_key(icon_str) {
                        let start = Instant::now();
                        let icon = self.icon_loader.load(icon_str);
                        if SHOW_RENDER_TIME {
                            println!(
                                "Icon '{icon_str}': {} in {:.2?}",
                                if icon.is_some() {
                                    "loaded"
                                } else {
                                    "not found/unsupported"
                                },
                                start.elapsed()
                            );
                        }
                        self.icon_cache.insert(icon_str.clone(), icon);
                    }
                    if let Some(Some(icon)) = self.icon_cache.get(icon_str) {
                        let icon_y = y + (LIST_ROW_HEIGHT - ICON_SIZE) / 2;
                        self.display_buffer.draw_icon(icon, (BOX_MARGIN_XY.0, icon_y));
                    }
                }

                // The text always leaves room for an icon so names line up
                // whether or not an icon was found.
                let text_x = ICON_SIZE + ICON_TEXT_GAP;
                self.txtdrawer
                    .draw_text(&mut self.display_buffer, &app.name, (text_x, y), None);
            }
        }

        if SHOW_RENDER_TIME {
            // Drawn last so it covers everything above; its own drawing isn't counted.
            let label = format!("{:.2?}", redraw_start.elapsed());
            let label_w = self.txtdrawer.text_width(&label).round() as i32;
            // draw_text adds the left margin to x, so subtract it twice to leave a right margin.
            let x = DISPLAY_WH.0 - 2 * BOX_MARGIN_XY.0 - label_w;
            let y = DISPLAY_WH.1 - LIST_ROW_HEIGHT;
            self.txtdrawer
                .draw_text(&mut self.display_buffer, &label, (x, y), Some(PLACEHOLDER_COLOR_BGR));
        }

        // The frame request takes effect with the commit below, so it must come first.
        self.surface.frame(&self.qhandle, ());
        self.surface.attach(Some(&self.buffer), 0, 0);
        self.surface.damage_buffer(0, 0, DISPLAY_WH.0, DISPLAY_WH.1);
        self.surface.commit();
        println!("Redrew surface");
    }

    /// Carries out one action (from a key press or one repeat of it).
    pub fn apply_action(&mut self, action: &KeyAction) {
        // Each arm only flags what its action requires, and the follow-up work
        // happens once after the match
        let mut reorder_apps_list = false;
        let mut redraw = false;

        let user_input = &mut self.user_input;
        match action {
            KeyAction::Quit => {
                println!("Escape pressed, exiting");
                std::process::exit(0);
            }
            KeyAction::Launch => {
                if self.menu_mode == Mode::AppSearch
                    && let Some(app) = self.apps_list.selected_entry()
                {
                    match launch(app) {
                        Ok(()) => std::process::exit(0),
                        // Stay open so a broken entry doesn't make the launcher vanish silently.
                        Err(err) => eprintln!("Failed to launch {}: {err}", app.name),
                    }
                }
            }
            KeyAction::NextMode => {
                self.menu_mode = self.menu_mode.next();
                println!("Tab pressed, switching menu mode");
                redraw = true;
            }
            KeyAction::ScrollRows(delta) => {
                redraw = self.menu_mode == Mode::AppSearch && self.apps_list.move_selection(*delta, LIST_MAX_ROWS);
            }
            KeyAction::ScrollToStart => {
                redraw = self.menu_mode == Mode::AppSearch && self.apps_list.move_selection_to_start(LIST_MAX_ROWS);
            }
            KeyAction::ScrollToEnd => {
                redraw = self.menu_mode == Mode::AppSearch && self.apps_list.move_selection_to_end(LIST_MAX_ROWS);
            }
            KeyAction::InsertText(text) => {
                user_input.insert_str(text);
                reorder_apps_list = true;
                redraw = true;
            }
            KeyAction::DeleteCharLeft => {
                reorder_apps_list = user_input.backspace();
                redraw = reorder_apps_list;
            }
            KeyAction::DeleteCharRight => {
                reorder_apps_list = user_input.delete();
                redraw = reorder_apps_list;
            }
            KeyAction::DeleteWordLeft => {
                reorder_apps_list = user_input.delete_word_left();
                redraw = reorder_apps_list;
            }
            KeyAction::DeleteWordRight => {
                reorder_apps_list = user_input.delete_word_right();
                redraw = reorder_apps_list;
            }
            KeyAction::MoveCharLeft => redraw = user_input.move_left(),
            KeyAction::MoveCharRight => redraw = user_input.move_right(),
            KeyAction::MoveWordLeft => redraw = user_input.move_word_left(),
            KeyAction::MoveWordRight => redraw = user_input.move_word_right(),
            KeyAction::MoveToStart => redraw = user_input.home(),
            KeyAction::MoveToEnd => redraw = user_input.end(),
        }

        if reorder_apps_list {
            self.apps_list.order_by_query(self.user_input.as_str());
        }
        if redraw {
            self.request_redraw();
        }
    }
}
