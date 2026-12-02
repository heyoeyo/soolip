//! Routes the window's events (see window.rs) to the launcher's state. This is meant to hold minimal logic, the
//! handling itself lives in the state handlers it calls.

use std::time::Instant;

use crate::imports;
use imports::keyboard::KeyAction;
use imports::launcher_state::LauncherState;
use imports::wayland::window::WaylandEvent;

impl LauncherState {
    /// Called when the loop wakes up at the time the held key is due to repeat (see `KeyData::get_next_repeat_time`)
    pub fn on_key_repeat_time(&mut self) {
        self.key_data.on_repeat_time(Instant::now());
        self.apply_pending_actions();
    }

    /// Applies the actions that key presses and repeats have queued
    fn apply_pending_actions(&mut self) {
        for action in self.key_data.take_actions() {
            self.apply_action(&action);
        }
    }

    pub fn on_wayland_event(&mut self, event: WaylandEvent) {
        self.handle_wayland_event(event);
        // Note: Key events don't act directly, they queue actions for us (see KeyData)
        self.apply_pending_actions();
    }

    fn handle_wayland_event(&mut self, event: WaylandEvent) {
        match event {
            WaylandEvent::Configure => self.on_configure(),
            WaylandEvent::FrameDone => {
                if imports::config::debug::EXIT_AFTER_FIRST_FRAME_DISPLAYED {
                    std::process::exit(0);
                }
                self.on_compositor_frame_done();
            }
            WaylandEvent::Closed => self.quit(),
            WaylandEvent::FocusIn => self.set_focused(true),
            WaylandEvent::FocusOut => {
                self.key_data.on_focus_lost();
                self.set_focused(false);
            }
            WaylandEvent::Keymap { format, fd, size } => self.key_data.on_keymap(format, fd, size),
            WaylandEvent::KeyPressed(key) => self.key_data.on_key_press(key),
            WaylandEvent::KeyReleased(key) => self.key_data.on_key_release(key),
            WaylandEvent::Modifiers { depressed, latched, locked, group } => {
                self.key_data.on_modifiers(depressed, latched, locked, group)
            }
            WaylandEvent::RepeatInfo { rate, delay } => self.key_data.on_repeat_info(rate, delay),
            WaylandEvent::PointerMoved { pos } => self.on_pointer_moved(pos),
            WaylandEvent::PointerLeave => self.on_pointer_leave(),
            WaylandEvent::PointerScroll(rows) => self.apply_action(&KeyAction::ScrollRowsNoWrap(rows as isize)),
            WaylandEvent::PointerReleased { button, pos } => self.on_pointer_released(button, pos),
        }
    }
}
