//! egui-winit consumes Ctrl+V on key-down even if its text-only clipboard
//! returns nothing. On Windows, intercept only an image-only paste on our
//! own terminal window. Never install a global keyboard or clipboard hook.
use eframe::egui::{Key, Modifiers};
use pirogue::terminal::clipboard::Request;

#[cfg(windows)]
pub(crate) use native::{install, publish, take};

#[cfg(not(windows))]
pub(super) fn take(_: u64) -> Option<Request> {
    None
}

/// Only the original HWND owns the subclass. Other native viewports still
/// need the key-release fallback if winit consumed an image-only paste.
pub(super) fn hooked(ctx: &eframe::egui::Context) -> bool {
    #[cfg(windows)]
    {
        ctx.viewport_id() == eframe::egui::ViewportId::ROOT && native::installed()
    }
    #[cfg(not(windows))]
    {
        let _ = ctx;
        false
    }
}

#[derive(Default)]
pub(super) struct Fallback {
    seen_v: bool,
    seen_insert: bool,
}

impl Fallback {
    pub(super) fn text(&mut self) {
        self.seen_v = true;
        self.seen_insert = true;
    }

    /// On other backends, a swallowed press still has a key-up. Don't
    /// duplicate a paste event or mistake typing V then Ctrl for a paste.
    pub(super) fn key(&mut self, key: Key, mods: Modifiers, down: bool) -> bool {
        let (seen, modifier) = match key {
            Key::V => (&mut self.seen_v, mods.ctrl || mods.mac_cmd),
            Key::Insert if cfg!(windows) => (&mut self.seen_insert, mods.shift),
            _ => return false,
        };
        if down {
            *seen = true;
            return false;
        }
        !std::mem::take(seen) && modifier && !mods.alt
    }
}

#[cfg(windows)]
mod native {
    use super::Request;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::cell::Cell;
    use windows::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        Graphics::Gdi::InvalidateRect,
        UI::{
            Input::KeyboardAndMouse::{
                GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_INSERT, VK_LWIN, VK_MENU, VK_RWIN,
                VK_SHIFT, VK_V,
            },
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::{WM_KEYDOWN, WM_KILLFOCUS, WM_NCDESTROY},
        },
    };

    // Only immutable IDs and clipboard sequence numbers cross the callback.
    // Both the root HWND and the app event loop belong to this UI thread.
    thread_local! {
        static INSTALLED: Cell<bool> = const { Cell::new(false) };
        static ACTIVE: Cell<Option<u64>> = const { Cell::new(None) };
        static PENDING: Cell<Option<(u64, Request)>> = const { Cell::new(None) };
    }

    pub(crate) fn install(cc: &eframe::CreationContext<'_>) {
        let Ok(borrowed) = cc.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(raw) = borrowed.as_raw() else {
            return;
        };
        let hwnd = HWND(raw.hwnd.get() as *mut _);
        // SAFETY: The creation context lends its own HWND on this thread.
        // The static callback has no user pointer and is removed on destruction.
        INSTALLED.set(unsafe { SetWindowSubclass(hwnd, Some(procedure), 2, 0).as_bool() });
    }

    pub(super) fn installed() -> bool {
        INSTALLED.get()
    }

    pub(crate) fn publish(id: Option<u64>) {
        ACTIVE.set(id);
        if PENDING.get().is_some_and(|(target, _)| Some(target) != id) {
            PENDING.set(None);
        }
    }

    pub(crate) fn take(id: u64) -> Option<Request> {
        PENDING
            .take()
            .filter(|(target, _)| *target == id)
            .map(|(_, r)| r)
    }

    fn shortcut(key: VIRTUAL_KEY) -> bool {
        // SAFETY: GetKeyState reads a virtual key in this thread's queue.
        let held = |k: VIRTUAL_KEY| unsafe { GetKeyState(i32::from(k.0)) < 0 };
        ((key == VK_V && held(VK_CONTROL)) || (key == VK_INSERT && held(VK_SHIFT)))
            && !held(VK_MENU)
            && !held(VK_LWIN)
            && !held(VK_RWIN)
    }

    unsafe extern "system" fn procedure(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
        id: usize,
        _: usize,
    ) -> LRESULT {
        match msg {
            WM_KEYDOWN if shortcut(VIRTUAL_KEY(wp.0 as u16)) => {
                if let Some(tab) = ACTIVE.try_with(Cell::get).ok().flatten()
                    && let Some(request) = Request::image_shortcut()
                {
                    if lp.0 & (1 << 30) == 0 {
                        let _ = PENDING.try_with(|queue| queue.set(Some((tab, request))));
                        // SAFETY: hwnd is live during dispatch. No RECT means the whole client area.
                        let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
                    }
                    return LRESULT(0);
                }
            }
            WM_KILLFOCUS | WM_NCDESTROY => {
                let _ = ACTIVE.try_with(|active| active.set(None));
                let _ = PENDING.try_with(Cell::take);
                if msg == WM_NCDESTROY {
                    let _ = INSTALLED.try_with(|active| active.set(false));
                    // SAFETY: Remove this callback and ID only, before the HWND is released.
                    let _ = unsafe { RemoveWindowSubclass(hwnd, Some(procedure), id) };
                }
            }
            _ => {}
        }
        // SAFETY: Forward the original message and its parameters, unmodified.
        unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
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
