//! On a Mac and on Linux, egui-winit takes the press of a paste shortcut even when the
//! clipboard holds no text. The release still arrives, so it is what asks for an image there.
use eframe::egui::{Key, Modifiers};

#[derive(Default)]
pub(super) struct Fallback {
    /// Whether the press of V arrived, or the text it pasted.
    seen: bool,
}

impl Fallback {
    pub(super) fn text(&mut self) {
        self.seen = true;
    }

    /// Whether a key let go asked for a paste that never came. Typing V and then pressing
    /// Ctrl does not.
    pub(super) fn key(&mut self, key: Key, mods: Modifiers, down: bool) -> bool {
        if key != Key::V {
            return false;
        }
        if down {
            self.seen = true;
            return false;
        }
        !std::mem::take(&mut self.seen) && (mods.ctrl || mods.mac_cmd) && !mods.alt
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keyup_cannot_repeat_text_or_trigger_from_a_normal_press() {
        let mut state = Fallback::default();
        state.text();
        assert!(!state.key(Key::V, Modifiers::CTRL, false));
        assert!(!state.key(Key::V, Modifiers::NONE, true));
        assert!(!state.key(Key::V, Modifiers::CTRL, false));
        assert!(!state.key(Key::V, Modifiers::NONE, false));
        assert!(!state.key(Key::V, Modifiers::CTRL | Modifiers::ALT, false));
        assert!(state.key(Key::V, Modifiers::CTRL, false));
        assert!(state.key(Key::V, Modifiers::CTRL | Modifiers::SHIFT, false));
        assert!(state.key(Key::V, Modifiers::MAC_CMD, false));
        state.text();
        assert!(!state.key(Key::V, Modifiers::MAC_CMD, false));
    }
}
