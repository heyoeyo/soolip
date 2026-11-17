use std::os::fd::OwnedFd;
use std::time::Duration;

use calloop::channel::Sender;
use calloop::timer::{TimeoutAction, Timer};
use calloop::{LoopHandle, RegistrationToken};
use wayland_client::WEnum;
use wayland_client::protocol::wl_keyboard::KeymapFormat;
use xkbcommon::xkb;

use crate::imports;
use imports::config::shared as sconf;
use imports::launcher_state::LauncherState;

/// Key repeat settings plus the currently repeating key (if any). Note that there is no
/// repeat event from the compositor -> We manually repeat until we see that the key is released
struct KeyRepeater {
    delay: Duration,
    interval: Option<Duration>,
    active: Option<(u32, RegistrationToken)>,
    loop_handle: LoopHandle<'static, LauncherState>,
    action_sender: Sender<KeyAction>,
}
impl KeyRepeater {
    fn new(loop_handle: LoopHandle<'static, LauncherState>, action_sender: Sender<KeyAction>) -> Self {
        return KeyRepeater {
            delay: sconf::DEFAULT_REPEAT_DELAY,
            interval: Some(sconf::DEFAULT_REPEAT_INTERVAL),
            active: None,
            loop_handle: loop_handle,
            action_sender: action_sender,
        };
    }

    /// Updates the settings from the compositor (rate in repeats/s, delay in ms)
    fn set_rate(&mut self, rate: i32, delay: i32) {
        self.delay = Duration::from_millis(delay.max(0) as u64);
        self.interval = (rate > 0).then(|| Duration::from_secs_f64(1.0 / rate as f64));
    }

    /// Re-sends `action` after the initial delay, then once per interval, until stopped.
    /// Replaces any existing repeat. Does nothing if repeating is disabled.
    fn start(&mut self, key: u32, action: KeyAction) {
        let Some(interval) = self.interval else {
            return;
        };
        self.cancel();
        let timer = Timer::from_duration(self.delay);
        let action_sender = self.action_sender.clone();
        let loop_token = self
            .loop_handle
            .insert_source(timer, move |_, _, _| {
                let _ = action_sender.send(action.clone());
                TimeoutAction::ToDuration(interval)
            })
            .expect("Failed to insert repeat timer");
        self.active = Some((key, loop_token));
    }

    /// Stops repeating, but only if `key` is the one repeating
    fn stop(&mut self, key: u32) {
        if matches!(self.active, Some((active_key, _)) if active_key == key) {
            self.cancel();
        }
    }

    fn cancel(&mut self) {
        if let Some((_, loop_token)) = self.active.take() {
            self.loop_handle.remove(loop_token);
        }
    }
}

/// Keyboard state: the xkb keymap/modifier tracking, key repeating, and the
/// channel that actions are sent through.
pub struct KeyData {
    xkb_context: xkb::Context,
    xkb_state: Option<xkb::State>,
    repeater: KeyRepeater,
    action_sender: Sender<KeyAction>,
}
impl KeyData {
    pub fn new(loop_handle: LoopHandle<'static, LauncherState>, action_sender: Sender<KeyAction>) -> Self {
        return KeyData {
            xkb_context: xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
            xkb_state: None,
            repeater: KeyRepeater::new(loop_handle, action_sender.clone()),
            action_sender: action_sender,
        };
    }

    fn send_action(&self, action: KeyAction) {
        // Only fails if the receiving end was dropped, i.e. the loop is shutting down
        let _ = self.action_sender.send(action);
    }

    pub fn on_keymap(&mut self, format: WEnum<KeymapFormat>, fd: OwnedFd, size: u32) {
        if format != WEnum::Value(KeymapFormat::XkbV1) {
            return;
        }
        let keymap = unsafe {
            xkb::Keymap::new_from_fd(
                &self.xkb_context,
                fd,
                size as usize,
                xkb::KEYMAP_FORMAT_TEXT_V1,
                xkb::KEYMAP_COMPILE_NO_FLAGS,
            )
        }
        .expect("Failed to mmap keymap fd")
        .expect("Failed to compile keymap");
        self.xkb_state = Some(xkb::State::new(&keymap));
    }

    pub fn on_modifiers(&mut self, depressed: u32, latched: u32, locked: u32, group: u32) {
        if let Some(xkb_state) = self.xkb_state.as_mut() {
            xkb_state.update_mask(depressed, latched, locked, 0, 0, group);
        }
    }

    pub fn on_key_press(&mut self, key: u32) {
        let Some(xkb_state) = self.xkb_state.as_ref() else {
            return;
        };

        // Figure out key press info
        let keycode = xkb::Keycode::new(key + 8);
        let sym = xkb_state.key_get_one_sym(keycode);
        let utf8 = xkb_state.key_get_utf8(keycode);
        let is_allowed_to_repeat = xkb_state.get_keymap().key_repeats(keycode);
        let is_ctrl_held = xkb_state.mod_name_is_active(xkb::MOD_NAME_CTRL, xkb::STATE_MODS_EFFECTIVE);
        let is_alt_held = xkb_state.mod_name_is_active(xkb::MOD_NAME_ALT, xkb::STATE_MODS_EFFECTIVE);

        // Decide which action to take based on key (can be text input or control command).
        // Presses and repeats both go through the action channel, which the
        // event loop drains into `LauncherState::apply_action`
        let Some(action) = action_from_keypress(sym, &utf8, is_ctrl_held, is_alt_held) else {
            return;
        };
        self.send_action(action.clone());

        if is_allowed_to_repeat && action.is_repeatable() {
            self.repeater.start(key, action);
        }
    }

    pub fn on_key_release(&mut self, key: u32) {
        self.repeater.stop(key);
    }

    pub fn on_repeat_info(&mut self, rate: i32, delay: i32) {
        self.repeater.set_rate(rate, delay);
        if imports::config::debug::PRINT_WAYLAND_MSGS {
            println!("Repeat info: rate={rate}/s delay={delay}ms");
        }
    }

    pub fn on_focus_lost(&mut self) {
        // We won't get the release for a held key once focus is gone.
        self.repeater.cancel();
    }
}

/// Everything a key press can ask the launcher to do
#[derive(Clone, Debug)]
pub enum KeyAction {
    Quit,
    Enter,
    AltEnter,
    ScrollRows(isize),
    ScrollToStart,
    ScrollToEnd,
    InsertText(String),
    Paste,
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
    DebugDesktopEntry,
    ClearCaches,
    SwitchUi,         // Closes this UI and opens the other one (launcher <-> clipboard)
    CycleMode(isize), // Varies by mode, used as an alternate 'left/right' input
    Tab,              // Up to the active mode (e.g. the clipboard switches between its tabs and the query)
    Save,             // Up to the active mode (e.g. the clipboard saves the selected entry as a favorite)
    Hide,             // Up to the active mode (e.g. the clipboard deletes the selected history entry)
}

impl KeyAction {
    /// Whether holding the key should keep re-sending this action
    fn is_repeatable(&self) -> bool {
        !matches!(
            self,
            KeyAction::Save
                | KeyAction::Hide
                | KeyAction::Paste
                | KeyAction::Enter
                | KeyAction::AltEnter
                | KeyAction::ClearCaches
        )
    }
}

/// Maps a key press to its action, or `None` if the key does nothing.
fn action_from_keypress(sym: xkb::Keysym, utf8: &str, ctrl: bool, alt: bool) -> Option<KeyAction> {
    use xkb::keysyms as k;
    match (sym.raw(), ctrl) {
        // Note: Alt is checked before the plain/ctrl arrows below, so alt wins if both are held
        (k::KEY_Left, _) if alt => Some(KeyAction::CycleMode(-1)),
        (k::KEY_Right, _) if alt => Some(KeyAction::CycleMode(1)),
        (k::KEY_Return | k::KEY_KP_Enter, _) if alt || ctrl => Some(KeyAction::AltEnter),
        (k::KEY_Escape, _) => Some(KeyAction::Quit),
        (k::KEY_Return | k::KEY_KP_Enter, _) => Some(KeyAction::Enter),
        (k::KEY_Tab | k::KEY_ISO_Left_Tab, _) => Some(KeyAction::Tab),
        (k::KEY_Up, _) => Some(KeyAction::ScrollRows(-1)),
        (k::KEY_Down, _) => Some(KeyAction::ScrollRows(1)),
        (k::KEY_Page_Up, _) => Some(KeyAction::ScrollRows(-(sconf::NUM_ROWS as isize))),
        (k::KEY_Page_Down, _) => Some(KeyAction::ScrollRows(sconf::NUM_ROWS as isize)),
        (k::KEY_BackSpace, false) => Some(KeyAction::DeleteCharLeft),
        (k::KEY_Delete, false) => Some(KeyAction::DeleteCharRight),
        (k::KEY_BackSpace, true) => Some(KeyAction::DeleteWordLeft),
        (k::KEY_Delete, true) => Some(KeyAction::DeleteWordRight),
        (k::KEY_Left, false) => Some(KeyAction::MoveCharLeft),
        (k::KEY_Right, false) => Some(KeyAction::MoveCharRight),
        (k::KEY_Left, true) => Some(KeyAction::MoveWordLeft),
        (k::KEY_Right, true) => Some(KeyAction::MoveWordRight),
        (k::KEY_Home, false) => Some(KeyAction::MoveToStart),
        (k::KEY_End, false) => Some(KeyAction::MoveToEnd),
        (k::KEY_Home, true) => Some(KeyAction::ScrollToStart),
        (k::KEY_End, true) => Some(KeyAction::ScrollToEnd),
        (k::KEY_i | k::KEY_I, true) => Some(KeyAction::DebugDesktopEntry),
        (k::KEY_r | k::KEY_R, true) => Some(KeyAction::ClearCaches),
        (k::KEY_grave, true) => Some(KeyAction::SwitchUi),
        (k::KEY_v | k::KEY_V, true) => Some(KeyAction::Paste),
        (k::KEY_s | k::KEY_S, true) => Some(KeyAction::Save),
        (k::KEY_h | k::KEY_H, true) => Some(KeyAction::Hide),
        // Keys like Tab/Enter/Escape also report utf8, but as control
        // characters (as does Ctrl+letter), so only genuine text is inserted.
        _ if !utf8.is_empty() && !utf8.chars().any(char::is_control) => Some(KeyAction::InsertText(utf8.to_owned())),
        _ => None,
    }
}
