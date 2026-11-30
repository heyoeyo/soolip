//! Routes the window's events (see window.rs) to the launcher's state. This is meant to hold minimal logic, the
//! handling itself lives in the state handlers it calls.

#![allow(dead_code)] // Remove once main.rs uses this instead of wl_dispatch.rs

use crate::imports;
use imports::launcher_state::LauncherState;
use imports::wayland::window::WaylandEvent;

impl LauncherState {
    pub fn on_wayland_event(&mut self, event: WaylandEvent) {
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
        }
    }
}
