use std::fs::File;
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

use memmap2::MmapOptions;
use xkbcommon::xkb;

use crate::imports;
use imports::caching::keymap_cache::{
    ALT_MASK, CTRL_MASK, KeymapFingerprint, KeymapTable, load_keymap_table, save_keymap_table,
};
use imports::config::shared as sconf;
use imports::wayland::protocol::wl_keyboard;

/// The key that's currently being held down and repeated
struct ActiveRepeat {
    key: u32,
    action: KeyAction,
    next_time: Instant, // When the action is due to be repeated again
}

/// Key repeat settings plus the currently repeating key (if any). Note that there is no
/// repeat event from the compositor -> We manually repeat until we see that the key is released
/// There's no timer, the event loop just needs to wake up at `get_next_time()` and then call `take_due_action()`
struct KeyRepeater {
    delay: Duration,
    interval: Option<Duration>,
    active: Option<ActiveRepeat>,
}
impl KeyRepeater {
    fn new() -> Self {
        return KeyRepeater {
            delay: sconf::DEFAULT_REPEAT_DELAY,
            interval: Some(sconf::DEFAULT_REPEAT_INTERVAL),
            active: None,
        };
    }

    /// Updates the settings from the compositor (rate in repeats/s, delay in ms)
    fn set_rate(&mut self, rate: i32, delay: i32) {
        self.delay = Duration::from_millis(delay.max(0) as u64);
        self.interval = (rate > 0).then(|| Duration::from_secs_f64(1.0 / rate as f64));
    }

    /// Repeats `action` after the initial delay, then once per interval, until stopped.
    /// Replaces any existing repeat. Does nothing if repeating is disabled.
    fn start(&mut self, key: u32, action: KeyAction) {
        if self.interval.is_none() {
            return;
        }
        self.active = Some(ActiveRepeat { key, action, next_time: Instant::now() + self.delay });
    }

    /// Stops repeating, but only if `key` is the one repeating
    fn stop(&mut self, key: u32) {
        if matches!(&self.active, Some(active) if active.key == key) {
            self.cancel();
        }
    }

    fn cancel(&mut self) {
        self.active = None;
    }

    /// When the loop needs to wake up to repeat the held key (None if nothing's repeating)
    fn get_next_time(&self) -> Option<Instant> {
        self.active.as_ref().map(|active| active.next_time)
    }

    /// The action to repeat now, if the repeat is due (this also schedules the one after)
    fn take_due_action(&mut self, now: Instant) -> Option<KeyAction> {
        let active = self.active.as_mut()?;
        if now < active.next_time {
            return None;
        }
        // Note: The compositor may have disabled repeating while the key was held (a rate of 0)
        let Some(interval) = self.interval else {
            self.active = None;
            return None;
        };
        // Note: Counting from now (not from the old due time) means a late wake-up doesn't cause a burst of repeats
        active.next_time = now + interval;
        Some(active.action.clone())
    }
}

/// Keyboard state: the key lookup table for the compositor's keymap, the current modifiers/layout group, key
/// repeating, and the actions that are waiting to be applied.
/// Note: xkbcommon is only used when there's no usable saved table (see `keymap_cache`)
pub struct KeyData {
    keymap_table: Option<KeymapTable>,
    mods: u32,  // Effective modifiers (depressed | latched | locked), as sent by the compositor
    group: u32, // Layout group
    repeater: KeyRepeater,
    pending_actions: Vec<KeyAction>, // Queued by key presses and repeats, taken by the app with `take_actions()`
}
impl KeyData {
    pub fn new() -> Self {
        return KeyData {
            keymap_table: None,
            mods: 0,
            group: 0,
            repeater: KeyRepeater::new(),
            pending_actions: Vec::new(),
        };
    }

    fn send_action(&mut self, action: KeyAction) {
        self.pending_actions.push(action);
    }

    /// Takes the actions that key presses (and repeats) have queued, oldest first
    pub fn take_actions(&mut self) -> Vec<KeyAction> {
        std::mem::take(&mut self.pending_actions)
    }

    /// When the event loop needs to wake up to repeat a held key (None if no key is repeating)
    pub fn get_next_repeat_time(&self) -> Option<Instant> {
        self.repeater.get_next_time()
    }

    /// Queues the held key's action if its repeat is due. Call this when the loop wakes at `get_next_repeat_time()`
    pub fn on_repeat_time(&mut self, now: Instant) {
        if let Some(action) = self.repeater.take_due_action(now) {
            self.send_action(action);
        }
    }

    pub fn on_keymap(&mut self, format: u32, fd: OwnedFd, size: u32) {
        if format != wl_keyboard::KEYMAP_FORMAT_XKB_V1 {
            return;
        }

        // Map the keymap text (Note: the protocol requires a private mapping)
        let map_result = unsafe {
            MmapOptions::new()
                .len(size as usize)
                .map_copy_read_only(&File::from(fd))
        };
        let keymap_map = match map_result {
            Ok(keymap_map) => keymap_map,
            Err(err) => {
                eprintln!("Failed to map the keymap: {err}");
                return;
            }
        };

        // Use the saved table if it's for this keymap
        let fingerprint = KeymapFingerprint::new(&keymap_map);
        if let Some(keymap_table) = load_keymap_table(&fingerprint) {
            self.keymap_table = Some(keymap_table);
            return;
        }

        // Otherwise compile the keymap with xkbcommon, build the table from it, and save it for next time
        // Note: The text sent to us ends with a NUL byte, which xkbcommon doesn't want
        let keymap_text_bytes = keymap_map.split(|&byte| byte == 0).next().unwrap_or_default();
        let Ok(keymap_text) = String::from_utf8(keymap_text_bytes.to_vec()) else {
            eprintln!("The keymap isn't valid text");
            return;
        };
        // Note: The keymap text is self-contained, so we never need xkb's include paths or env vars
        let xkb_context = xkb::Context::new(xkb::CONTEXT_NO_DEFAULT_INCLUDES | xkb::CONTEXT_NO_ENVIRONMENT_NAMES);
        let Some(keymap) = xkb::Keymap::new_from_string(
            &xkb_context,
            keymap_text,
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        ) else {
            eprintln!("Failed to compile the keymap");
            return;
        };
        let keymap_table = KeymapTable::from_keymap(&keymap);
        if let Err(err) = save_keymap_table(&fingerprint, &keymap_table) {
            eprintln!("Failed to save the keymap cache: {err}");
        }
        self.keymap_table = Some(keymap_table);
    }

    pub fn on_modifiers(&mut self, depressed: u32, latched: u32, locked: u32, group: u32) {
        self.mods = depressed | latched | locked;
        self.group = group;
    }

    pub fn on_key_press(&mut self, key: u32) {
        let Some(keymap_table) = self.keymap_table.as_ref() else {
            return;
        };

        // Figure out key press info
        let keycode = key + 8; // Note: Wayland sends evdev keycodes, and xkb's are offset by 8
        let Some((sym_raw, utf8)) = keymap_table.get_key_output(keycode, self.mods, self.group) else {
            return;
        };
        let sym = xkb::Keysym::new(sym_raw);
        let is_allowed_to_repeat = keymap_table.get_key_repeats(keycode);
        let is_ctrl_held = self.mods & CTRL_MASK != 0;
        let is_alt_held = self.mods & ALT_MASK != 0;

        // Decide which action to take based on key (can be text input or control command).
        // Presses and repeats both are queued as pending actions, which the
        // app takes (see `take_actions`) and gives to `LauncherState::apply_action`
        let Some(action) = action_from_keypress(sym, utf8, is_ctrl_held, is_alt_held) else {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_key_repeats_after_delay_then_each_interval_until_released() {
        let mut repeater = KeyRepeater::new();
        repeater.set_rate(10, 500); // 10 repeats per second (100ms apart), starting after 500ms
        assert!(repeater.get_next_time().is_none());

        repeater.start(30, KeyAction::DeleteCharLeft);
        let first_due = repeater.get_next_time().expect("should be scheduled");

        // Nothing before the delay is up, then one repeat, which schedules the next one an interval later
        assert!(repeater.take_due_action(first_due - Duration::from_millis(1)).is_none());
        assert!(matches!(
            repeater.take_due_action(first_due),
            Some(KeyAction::DeleteCharLeft)
        ));
        assert_eq!(repeater.get_next_time(), Some(first_due + Duration::from_millis(100)));

        // Releasing a different key changes nothing, releasing the held key stops it
        repeater.stop(31);
        assert!(repeater.get_next_time().is_some());
        repeater.stop(30);
        assert!(repeater.get_next_time().is_none());
    }

    #[test]
    fn rate_of_zero_disables_repeating() {
        let mut repeater = KeyRepeater::new();
        repeater.set_rate(0, 500);
        repeater.start(30, KeyAction::DeleteCharLeft);
        assert!(repeater.get_next_time().is_none());
    }
}
