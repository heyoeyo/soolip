use std::time::Duration;

use calloop::RegistrationToken;
use calloop::timer::{TimeoutAction, Timer};
use wayland_client::protocol::wl_keyboard::{self, WlKeyboard};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use xkbcommon::xkb;

use crate::imports::app_state::AppState;
use crate::imports::config::LIST_MAX_ROWS;

// Used until the compositor tells us the user's real settings via `RepeatInfo`.
const DEFAULT_REPEAT_DELAY: Duration = Duration::from_millis(400);
const DEFAULT_REPEAT_INTERVAL: Duration = Duration::from_millis(100);

/// Keyboard state: the xkb keymap/modifier tracking plus key-repeat settings
/// and the currently repeating key (if any).
pub struct KeyData {
    xkb_context: xkb::Context,
    xkb_state: Option<xkb::State>,
    repeat_delay: Duration,
    repeat_interval: Option<Duration>,
    repeating: Option<(u32, RegistrationToken)>,
}
impl KeyData {
    pub fn new() -> Self {
        return KeyData {
            xkb_context: xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
            xkb_state: None,
            repeat_delay: DEFAULT_REPEAT_DELAY,
            repeat_interval: Some(DEFAULT_REPEAT_INTERVAL),
            repeating: None,
        };
    }
}

/// Everything a key press can ask the launcher to do. `translate_keypress_to_action` decides which
/// key maps to which action; `apply_action` carries it out.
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
fn translate_keypress_to_action(sym: xkb::Keysym, utf8: &str, ctrl: bool) -> Option<KeyAction> {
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

fn cancel_repeat(state: &mut AppState) {
    if let Some((_, token)) = state.key_data.repeating.take() {
        state.loop_handle.remove(token);
    }
}

impl Dispatch<WlKeyboard, ()> for AppState {
    fn event(
        state: &mut Self,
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
                        &state.key_data.xkb_context,
                        fd,
                        size as usize,
                        xkb::KEYMAP_FORMAT_TEXT_V1,
                        xkb::KEYMAP_COMPILE_NO_FLAGS,
                    )
                }
                .expect("Failed to mmap keymap fd")
                .expect("Failed to compile keymap");
                state.key_data.xkb_state = Some(xkb::State::new(&keymap));
                println!("Keymap loaded and compiled");
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(xkb_state) = state.key_data.xkb_state.as_mut() {
                    xkb_state.update_mask(mods_depressed, mods_latched, mods_locked, 0, 0, group);
                }
            }
            wl_keyboard::Event::Key {
                key, state: key_state, ..
            } => {
                let Some(xkb_state) = state.key_data.xkb_state.as_ref() else {
                    return;
                };
                let pressed = key_state == WEnum::Value(wl_keyboard::KeyState::Pressed);
                let keycode = xkb::Keycode::new(key + 8);
                let sym = xkb_state.key_get_one_sym(keycode);
                let utf8 = xkb_state.key_get_utf8(keycode);
                let repeats = xkb_state.get_keymap().key_repeats(keycode);
                let ctrl = xkb_state.mod_name_is_active(xkb::MOD_NAME_CTRL, xkb::STATE_MODS_EFFECTIVE);
                println!("Key: sym={sym:?} utf8={utf8:?} ctrl={ctrl} pressed={pressed}");

                if pressed {
                    // Resolved once at press time, so a repeat keeps the modifiers
                    // that were held when the key went down.
                    let action = translate_keypress_to_action(sym, &utf8, ctrl);
                    if let Some(action) = &action {
                        state.apply_action(action);
                    }

                    // The newest repeating key takes over; non-repeating keys
                    // (Shift, Ctrl, ...) leave any current repeat alone.
                    if let (true, Some(interval)) = (repeats, state.key_data.repeat_interval) {
                        cancel_repeat(state);
                        let timer = Timer::from_duration(state.key_data.repeat_delay);
                        let token = state
                            .loop_handle
                            .insert_source(timer, move |_, _, state: &mut AppState| {
                                if let Some(action) = &action {
                                    state.apply_action(action);
                                }
                                TimeoutAction::ToDuration(interval)
                            })
                            .expect("Failed to insert repeat timer");
                        state.key_data.repeating = Some((key, token));
                    }
                } else if state.key_data.repeating.as_ref().is_some_and(|(k, _)| *k == key) {
                    cancel_repeat(state);
                }
            }
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                state.key_data.repeat_delay = Duration::from_millis(delay.max(0) as u64);
                state.key_data.repeat_interval = (rate > 0).then(|| Duration::from_secs_f64(1.0 / rate as f64));
                println!("Repeat info: rate={rate}/s delay={delay}ms");
            }
            wl_keyboard::Event::Leave { .. } => {
                // We won't get the release for a held key once focus is gone.
                cancel_repeat(state);
            }
            _ => {}
        }
    }
}
