use std::time::Duration;

use calloop::timer::{TimeoutAction, Timer};
use calloop::{LoopHandle, RegistrationToken};
use wayland_client::protocol::wl_keyboard::{self, WlKeyboard};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use xkbcommon::xkb;

use crate::imports;
use imports::app_state::AppState;
use imports::config::{DEFAULT_REPEAT_DELAY, DEFAULT_REPEAT_INTERVAL, LIST_MAX_ROWS};

/// Keyboard state: the xkb keymap/modifier tracking plus key-repeat settings
/// and the currently repeating key (if any).
pub struct KeyData {
    xkb_context: xkb::Context,
    xkb_state: Option<xkb::State>,
    repeat_delay: Duration,
    repeat_interval: Option<Duration>,
    repeat_state: Option<(u32, RegistrationToken)>,
    loop_handle: LoopHandle<'static, AppState>,
}
impl KeyData {
    pub fn new(loop_handle: LoopHandle<'static, AppState>) -> Self {
        return KeyData {
            xkb_context: xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
            xkb_state: None,
            repeat_delay: DEFAULT_REPEAT_DELAY,
            repeat_interval: Some(DEFAULT_REPEAT_INTERVAL),
            repeat_state: None,
            loop_handle: loop_handle,
        };
    }

    fn set_key_repeat(&mut self, key: u32, loop_token: RegistrationToken) {
        self.repeat_state = Some((key, loop_token));
    }

    fn cancel_any_key_repeat(&mut self) {
        if let Some((_, loop_token)) = self.repeat_state.take() {
            self.loop_handle.remove(loop_token);
        }
    }

    fn release_key(&mut self, key: u32) {
        if let Some((key_to_repeat, loop_token)) = self.repeat_state {
            if key_to_repeat == key {
                self.repeat_state = None;
                self.loop_handle.remove(loop_token);
            }
        }
    }
}

/// Everything a key press can ask the launcher to do
#[derive(Clone, Debug)]
pub enum KeyAction {
    Quit,
    Launch,
    NextMode,
    ScrollRows(isize),
    InsertText(String),
    DeleteCharLeft,
    DeleteCharRight,
    DeleteWordLeft,
    DeleteWordRight,
    MoveCharLeft,
    MoveCharRight,
    MoveWordLeft,
    MoveWordRight,
    MoveToStart,
    MoveToEnd,
}

/// Maps a key press to its action, or `None` if the key does nothing.
fn action_from_keypress(sym: xkb::Keysym, utf8: &str, ctrl: bool) -> Option<KeyAction> {
    use xkb::keysyms as k;
    match (sym.raw(), ctrl) {
        (k::KEY_Escape, _) => Some(KeyAction::Quit),
        (k::KEY_Return | k::KEY_KP_Enter, _) => Some(KeyAction::Launch),
        (k::KEY_Tab, _) => Some(KeyAction::NextMode),
        (k::KEY_Up, _) => Some(KeyAction::ScrollRows(-1)),
        (k::KEY_Down, _) => Some(KeyAction::ScrollRows(1)),
        (k::KEY_Page_Up, _) => Some(KeyAction::ScrollRows(-(LIST_MAX_ROWS as isize))),
        (k::KEY_Page_Down, _) => Some(KeyAction::ScrollRows(LIST_MAX_ROWS as isize)),
        (k::KEY_BackSpace, false) => Some(KeyAction::DeleteCharLeft),
        (k::KEY_BackSpace, true) => Some(KeyAction::DeleteWordLeft),
        (k::KEY_Delete, false) => Some(KeyAction::DeleteCharRight),
        (k::KEY_Delete, true) => Some(KeyAction::DeleteWordRight),
        (k::KEY_Left, false) => Some(KeyAction::MoveCharLeft),
        (k::KEY_Left, true) => Some(KeyAction::MoveWordLeft),
        (k::KEY_Right, false) => Some(KeyAction::MoveCharRight),
        (k::KEY_Right, true) => Some(KeyAction::MoveWordRight),
        (k::KEY_Home, _) => Some(KeyAction::MoveToStart),
        (k::KEY_End, _) => Some(KeyAction::MoveToEnd),
        // Keys like Tab/Enter/Escape also report utf8, but as control
        // characters (as does Ctrl+letter), so only genuine text is inserted.
        _ if !utf8.is_empty() && !utf8.chars().any(char::is_control) => Some(KeyAction::InsertText(utf8.to_owned())),
        _ => None,
    }
}

impl Dispatch<WlKeyboard, ()> for AppState {
    fn event(
        app_state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap { format, fd, size } => {
                if format != WEnum::Value(wl_keyboard::KeymapFormat::XkbV1) {
                    return;
                }
                let keymap = unsafe {
                    xkb::Keymap::new_from_fd(
                        &app_state.key_data.xkb_context,
                        fd,
                        size as usize,
                        xkb::KEYMAP_FORMAT_TEXT_V1,
                        xkb::KEYMAP_COMPILE_NO_FLAGS,
                    )
                }
                .expect("Failed to mmap keymap fd")
                .expect("Failed to compile keymap");
                app_state.key_data.xkb_state = Some(xkb::State::new(&keymap));
                println!("Keymap loaded and compiled");
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(xkb_state) = app_state.key_data.xkb_state.as_mut() {
                    xkb_state.update_mask(mods_depressed, mods_latched, mods_locked, 0, 0, group);
                }
            }
            wl_keyboard::Event::Key {
                key, state: key_state, ..
            } => {
                let Some(xkb_state) = app_state.key_data.xkb_state.as_ref() else {
                    return;
                };

                let is_key_pressed = key_state == WEnum::Value(wl_keyboard::KeyState::Pressed);
                if is_key_pressed {
                    // Figure out key press info
                    let keycode = xkb::Keycode::new(key + 8);
                    let sym = xkb_state.key_get_one_sym(keycode);
                    let utf8 = xkb_state.key_get_utf8(keycode);
                    let is_allowed_to_repeat = xkb_state.get_keymap().key_repeats(keycode);
                    let is_ctrl_held = xkb_state.mod_name_is_active(xkb::MOD_NAME_CTRL, xkb::STATE_MODS_EFFECTIVE);
                    println!(
                        "Key: sym={sym:?} utf8={utf8:?} ctrl={is_ctrl_held} pressed={is_key_pressed} repeat={is_allowed_to_repeat}"
                    );

                    // Decide which action to take based on key (can be text input or control command)
                    let action = action_from_keypress(sym, &utf8, is_ctrl_held);
                    if let Some(action) = &action {
                        app_state.apply_action(action);
                    }

                    // Handle key repeating. Note that there is no repeat event from the compositor
                    // -> We manually repeat until we see that the key is released
                    if let (true, Some(interval)) = (is_allowed_to_repeat, app_state.key_data.repeat_interval) {
                        app_state.key_data.cancel_any_key_repeat();
                        let timer = Timer::from_duration(app_state.key_data.repeat_delay);
                        let loop_token = app_state
                            .key_data
                            .loop_handle
                            .insert_source(timer, move |_, _, app_state: &mut AppState| {
                                if let Some(action) = &action {
                                    app_state.apply_action(action);
                                }
                                TimeoutAction::ToDuration(interval)
                            })
                            .expect("Failed to insert repeat timer");
                        app_state.key_data.set_key_repeat(key, loop_token);
                    }
                } else {
                    app_state.key_data.release_key(key);
                }
            }
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                app_state.key_data.repeat_delay = Duration::from_millis(delay.max(0) as u64);
                app_state.key_data.repeat_interval = (rate > 0).then(|| Duration::from_secs_f64(1.0 / rate as f64));
                println!("Repeat info: rate={rate}/s delay={delay}ms");
            }
            wl_keyboard::Event::Leave { .. } => {
                // We won't get the release for a held key once focus is gone.
                app_state.key_data.cancel_any_key_repeat();
            }
            _ => {}
        }
    }
}
