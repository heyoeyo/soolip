use calloop::LoopHandle;
use memmap2::MmapMut;
use wayland_client::QueueHandle;
use wayland_client::protocol::{
    wl_buffer::WlBuffer, wl_compositor::WlCompositor, wl_shm::WlShm, wl_surface::WlSurface,
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::ZwlrLayerShellV1;

use crate::imports::app_listing::AppList;
use crate::imports::config::{
    BOX_COLOR_BGRA, BOX_HEIGHT, BOX_MARGIN_XY, CARET_COLOR_BGRA, DISPLAY_WH, FONT_BYTES, FONT_SIZE, LIST_MAX_ROWS,
    LIST_ROW_HEIGHT, LIST_SELECTED_COLOR_BGRA, PLACEHOLDER_COLOR_BGR, PLACEHOLDER_TEXT, TERMINAL,
};
use crate::imports::keyboard::{KeyAction, KeyData};
use crate::imports::launch::launch;
use crate::imports::pixel_buffer::PixelBuffer;
use crate::imports::text::TextBoxDrawer;
use crate::imports::text_input::UserTextInput;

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
    // Needed by the keyboard event handler and its repeat timer.
    pub(crate) key_data: KeyData,
    pub(crate) loop_handle: LoopHandle<'static, AppState>,
    query: UserTextInput,
    qh: QueueHandle<AppState>,
    mode: Mode,
    apps: AppList,
    txtdrawer: TextBoxDrawer,
    canvas: PixelBuffer,
    dirty: bool,         // Content has changed since last draw
    frame_pending: bool, // Callback requested
}

impl AppState {
    pub fn new(
        compositor: WlCompositor,
        shm: WlShm,
        layer_shell: ZwlrLayerShellV1,
        surface: WlSurface,
        buffer: WlBuffer,
        pixels: MmapMut,
        qh: QueueHandle<AppState>,
        loop_handle: LoopHandle<'static, AppState>,
    ) -> Self {
        Self {
            compositor,
            shm,
            layer_shell,
            surface,
            buffer,
            key_data: KeyData::new(),
            loop_handle,
            query: UserTextInput::new(),
            qh,
            mode: Mode::AppSearch,
            apps: AppList::read_system_entries(TERMINAL),
            txtdrawer: TextBoxDrawer::new_from_font_bytes(FONT_BYTES, FONT_SIZE, BOX_HEIGHT, BOX_MARGIN_XY),
            canvas: PixelBuffer::new(pixels, DISPLAY_WH),
            dirty: false,
            frame_pending: false,
        }
    }

    /// Called when the compositor signals the previous frame was presented.
    pub fn on_frame_done(&mut self) {
        self.frame_pending = false;
        if self.dirty {
            self.redraw();
        }
    }

    /// Marks the content as changed and draws immediately if no frame is in flight.
    /// Otherwise the pending frame callback's `Done` handler does the draw, which
    /// batches bursts of input into one redraw per displayed frame.
    fn request_redraw(&mut self) {
        self.dirty = true;
        if !self.frame_pending {
            self.redraw();
        }
    }

    pub fn redraw(&mut self) {
        self.dirty = false;
        self.frame_pending = true;

        self.canvas.fill(self.mode.color_bgra());

        // Text box background: a full-width band of rows near the top.
        self.canvas.fill_rows((0, BOX_HEIGHT + BOX_MARGIN_XY.1), BOX_COLOR_BGRA);

        let (text, txt_color) = if self.query.is_empty() {
            (PLACEHOLDER_TEXT, Some(PLACEHOLDER_COLOR_BGR))
        } else {
            (self.query.as_str(), None)
        };
        self.txtdrawer.draw_text(&mut self.canvas, text, (0, 0), txt_color);

        let caret_x = self.txtdrawer.caret_x(self.query.before_cursor());
        let caret_y = self.txtdrawer.caret_y_range(0);
        self.canvas.draw_vline(caret_x, caret_y, CARET_COLOR_BGRA);

        if self.mode == Mode::AppSearch {
            for (row, (app, is_selected)) in self.apps.get_visible_entries(LIST_MAX_ROWS).enumerate() {
                let y = BOX_HEIGHT + BOX_MARGIN_XY.1 + row as i32 * LIST_ROW_HEIGHT;
                if is_selected {
                    self.canvas
                        .fill_rows((y, y + LIST_ROW_HEIGHT), LIST_SELECTED_COLOR_BGRA);
                }
                self.txtdrawer.draw_text(&mut self.canvas, &app.name, (0, y), None);
            }
        }

        // The frame request takes effect with the commit below, so it must come first.
        self.surface.frame(&self.qh, ());
        self.surface.attach(Some(&self.buffer), 0, 0);
        self.surface.damage_buffer(0, 0, DISPLAY_WH.0, DISPLAY_WH.1);
        self.surface.commit();
        println!("Redrew surface");
    }

    /// Carries out one action (from a key press or one repeat of it).
    pub fn apply_action(&mut self, action: &KeyAction) {
        // Each arm only flags what its action requires, and the follow-up work
        // happens once after the match
        let mut reorder_apps = false;
        let mut redraw = false;

        let query = &mut self.query;
        match action {
            KeyAction::Quit => {
                println!("Escape pressed, exiting");
                std::process::exit(0);
            }
            KeyAction::Launch => {
                if self.mode == Mode::AppSearch
                    && let Some(app) = self.apps.selected_entry()
                {
                    match launch(app) {
                        Ok(()) => std::process::exit(0),
                        // Stay open so a broken entry doesn't make the launcher vanish silently.
                        Err(err) => eprintln!("Failed to launch {}: {err}", app.name),
                    }
                }
            }
            KeyAction::NextMode => {
                self.mode = self.mode.next();
                println!("Tab pressed, switching mode");
                redraw = true;
            }
            KeyAction::ScrollRows(delta) => {
                redraw = self.mode == Mode::AppSearch && self.apps.move_selection(*delta, LIST_MAX_ROWS);
            }
            KeyAction::InsertText(text) => {
                query.insert_str(text);
                reorder_apps = true;
                redraw = true;
            }
            KeyAction::DeleteCharLeft => {
                reorder_apps = query.backspace();
                redraw = reorder_apps;
            }
            KeyAction::DeleteCharRight => {
                reorder_apps = query.delete();
                redraw = reorder_apps;
            }
            KeyAction::DeleteWordLeft => {
                reorder_apps = query.delete_word_left();
                redraw = reorder_apps;
            }
            KeyAction::DeleteWordRight => {
                reorder_apps = query.delete_word_right();
                redraw = reorder_apps;
            }
            KeyAction::MoveCharLeft => redraw = query.move_left(),
            KeyAction::MoveCharRight => redraw = query.move_right(),
            KeyAction::MoveWordLeft => redraw = query.move_word_left(),
            KeyAction::MoveWordRight => redraw = query.move_word_right(),
            KeyAction::MoveToStart => redraw = query.home(),
            KeyAction::MoveToEnd => redraw = query.end(),
        }

        if reorder_apps {
            self.apps.order_by_query(self.query.as_str());
        }
        if redraw {
            self.request_redraw();
        }
    }
}
