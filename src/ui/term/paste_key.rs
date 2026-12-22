//! On a Mac and on Linux, egui-winit takes the press of a paste shortcut and reports what it
//! pastes. With neither text nor an image there it reports nothing. The release still arrives, so
//! it is what asks for the paste then, which says what is wrong.
use eframe::egui::{Key, Modifiers};

#[derive(Default)]
pub(super) struct Fallback {
    /// Whether the press arrived, or what it pasted.
    seen: bool,
}

impl Fallback {
    /// Text or an image came in place of the press. Returns whether it is the first since the key
    /// was let go.
    pub(super) fn arrived(&mut self) -> bool {
        !std::mem::replace(&mut self.seen, true)
    }

    /// Whether a key let go asked for a paste that never came. Typing V and then pressing
    /// Ctrl does not.
    pub(super) fn key(&mut self, key: Key, mods: Modifiers, down: bool) -> bool {
        if !matches!(key, Key::V | Key::Insert | Key::Paste) {
            return false;
        }
        if down {
            self.seen = true;
            return false;
        }
        let seen = std::mem::take(&mut self.seen);
        key == Key::V && !seen && (mods.ctrl || mods.mac_cmd) && !mods.alt
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keyup_cannot_repeat_text_or_trigger_from_a_normal_press() {
        let mut state = Fallback::default();
        state.arrived();
        assert!(!state.key(Key::V, Modifiers::CTRL, false));
        assert!(!state.key(Key::V, Modifiers::NONE, true));
        assert!(!state.key(Key::V, Modifiers::CTRL, false));
        assert!(!state.key(Key::V, Modifiers::NONE, false));
        assert!(!state.key(Key::V, Modifiers::CTRL | Modifiers::ALT, false));
        assert!(state.key(Key::V, Modifiers::CTRL, false));
        assert!(state.key(Key::V, Modifiers::CTRL | Modifiers::SHIFT, false));
        assert!(state.key(Key::V, Modifiers::MAC_CMD, false));
        state.arrived();
        assert!(!state.key(Key::V, Modifiers::MAC_CMD, false));
    }
}
