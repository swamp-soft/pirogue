//! A turn to draw for every window that needs one.
//!
//! Windows sends `WM_PAINT` to the topmost window of a thread that has
//! something to draw, and every swap waits for the screen. A front window that
//! keeps drawing is due again before Windows looks any further down, so the
//! windows behind it would stand still. Let the window that has waited longest
//! go first. Only one draws for each message, so input still gets in between.
//!
//! Moving or resizing a window by its frame runs a message loop of Windows'
//! own, which this doesn't reach.
//!
//! See <https://github.com/emilk/egui/issues/8466>.
use windows::Win32::{
    Foundation::HWND,
    Graphics::Gdi::{RDW_INTERNALPAINT, RedrawWindow},
    UI::WindowsAndMessaging::{
        DispatchMessageW, IsWindow, MSG, PM_QS_PAINT, PM_REMOVE, PeekMessageW, WM_PAINT,
    },
};
use winit::platform::windows::EventLoopBuilderExtWindows;

pub(crate) fn share(builder: &mut eframe::EventLoopBuilder<eframe::UserEvent>) {
    let mut turns = Turns::default();
    builder.with_msg_hook(move |message| {
        // SAFETY: winit passes the MSG it has just taken from this thread's
        // queue. It is aligned, initialized and unchanged during this call.
        let message = unsafe { &*message.cast::<MSG>() };
        message.message == WM_PAINT && turns.give(message)
    });
}

#[derive(Default)]
struct Turns {
    /// Windows that have drawn, the one that did so longest ago first.
    drew: Vec<HWND>,
}

impl Turns {
    /// `paint` is the paint that Windows would deliver now. If another window
    /// has waited longer, draw that one instead and return true.
    fn give(&mut self, paint: &MSG) -> bool {
        let due = due(paint);
        // One that has never drawn has no position, which sorts first.
        let turn = due
            .iter()
            .min_by_key(|m| self.drew.iter().position(|&w| w == m.hwnd))
            .copied()
            .unwrap_or(*paint);
        // SAFETY: this only asks whether the handles are still in use. One that
        // was used again for a new window at worst gives it a later turn.
        self.drew
            .retain(|&w| w != turn.hwnd && unsafe { IsWindow(Some(w)) }.as_bool());
        self.drew.push(turn.hwnd);
        for other in due.iter().filter(|m| m.hwnd != turn.hwnd) {
            // SAFETY: this only marks a window of this thread as due again.
            let _ = unsafe { RedrawWindow(Some(other.hwnd), None, None, RDW_INTERNALPAINT) };
        }
        if turn.hwnd == paint.hwnd {
            return false;
        }
        // SAFETY: the message came from this thread's queue. winit calls the
        // hook between events, so its window procedure runs as it would for a
        // message it took itself.
        unsafe { DispatchMessageW(&turn) };
        true
    }
}

/// `first` and the paints that wait behind it, taken from the queue. One for a
/// window that Windows has uncovered or resized stays there until the window
/// has drawn, and hides any behind it. They get their turn after that.
fn due(first: &MSG) -> Vec<MSG> {
    let mut due = vec![*first];
    loop {
        let mut message = MSG::default();
        // SAFETY: `message` is writable for the call, which only looks for
        // paints. Sent messages stay where they are.
        let found = unsafe {
            PeekMessageW(
                &mut message,
                None,
                WM_PAINT,
                WM_PAINT,
                PM_REMOVE | PM_QS_PAINT,
            )
        };
        if !found.as_bool() || due.iter().any(|m| m.hwnd == message.hwnd) {
            return due;
        }
        due.push(message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::HashMap, sync::Once};
    use windows::{
        Win32::{
            Foundation::{LPARAM, LRESULT, WPARAM},
            UI::{
                Input::Ime::ImmDisableIME,
                WindowsAndMessaging::{
                    CreateWindowExW, DefWindowProcW, DestroyWindow, IsWindowVisible,
                    RegisterClassW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
                    SWP_SHOWWINDOW, SetWindowPos, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
                },
            },
        },
        core::w,
    };

    #[derive(Default)]
    struct Drawn {
        times: usize,
        /// How often the window asks to draw again, as one with output does.
        again: usize,
    }

    thread_local! {
        static DRAWN: RefCell<HashMap<isize, Drawn>> = RefCell::default();
    }

    unsafe extern "system" fn procedure(
        window: HWND,
        message: u32,
        wide: WPARAM,
        long: LPARAM,
    ) -> LRESULT {
        // SAFETY: Windows supplied these arguments for this window.
        let result = unsafe { DefWindowProcW(window, message, wide, long) };
        if message == WM_PAINT {
            let again = DRAWN.with_borrow_mut(|all| {
                let drawn = all.entry(window.0 as isize).or_default();
                drawn.times += 1;
                let again = drawn.again > 0;
                drawn.again = drawn.again.saturating_sub(1);
                again
            });
            if again {
                // SAFETY: this marks the window being drawn as due again.
                unsafe { RedrawWindow(Some(window), None, None, RDW_INTERNALPAINT) }.unwrap();
            }
        }
        result
    }

    /// Opens a window that is due to draw. It has no size, so it never shows
    /// and only `RedrawWindow` can make it due.
    fn open(again: usize) -> HWND {
        static CLASS: Once = Once::new();
        CLASS.call_once(|| {
            let class = WNDCLASSW {
                lpfnWndProc: Some(procedure),
                lpszClassName: w!("PirogueTurns"),
                ..Default::default()
            };
            // SAFETY: the procedure and the name live as long as the program.
            assert_ne!(unsafe { RegisterClassW(&class) }, 0);
        });
        // SAFETY: the class was registered by this process. This thread owns
        // the window, which closes with it. Zero means this thread.
        let window = unsafe {
            // Windows may otherwise load its text services, which run threads
            // and windows of their own in this process.
            ImmDisableIME(0).unwrap();
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("PirogueTurns"),
                w!(""),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )
        }
        .unwrap();
        // Hidden windows never draw. `WS_VISIBLE` would also activate the
        // window and put it next to a window of another program. If that one
        // closed meanwhile, Windows would leave this one hidden.
        // SAFETY: this thread owns the window. Only its visibility changes.
        unsafe {
            SetWindowPos(
                window,
                None,
                0,
                0,
                0,
                0,
                SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOMOVE | SWP_NOSIZE,
            )
            .unwrap();
            assert!(IsWindowVisible(window).as_bool());
        }
        DRAWN.with_borrow_mut(|all| all.entry(window.0 as isize).or_default().again = again);
        // SAFETY: this only marks a window of this thread as due.
        unsafe { RedrawWindow(Some(window), None, None, RDW_INTERNALPAINT) }.unwrap();
        window
    }

    /// Takes one paint from the queue, as winit does, and returns whether any
    /// was due.
    fn pump(turns: &mut Turns) -> bool {
        let mut message = MSG::default();
        // SAFETY: `message` is writable, and only a paint of this thread's
        // windows is taken and passed on.
        unsafe {
            if !PeekMessageW(&mut message, None, WM_PAINT, WM_PAINT, PM_REMOVE).as_bool() {
                return false;
            }
            if !turns.give(&message) {
                DispatchMessageW(&message);
            }
        }
        true
    }

    fn drawn(window: HWND) -> usize {
        DRAWN.with_borrow(|all| all[&(window.0 as isize)].times)
    }

    #[test]
    fn busy_windows_take_turns() {
        let mut turns = Turns::default();
        open(0);
        let busy = [open(usize::MAX), open(usize::MAX), open(usize::MAX)];
        for _ in 0..31 {
            assert!(pump(&mut turns));
        }
        // Four windows drew once. Only the busy ones were due after that.
        assert_eq!(busy.map(drawn), [10, 10, 10]);

        // One that opens later goes next, and one that closes is dropped.
        let late = open(usize::MAX);
        assert!(pump(&mut turns));
        assert_eq!(drawn(late), 1);
        // SAFETY: this thread owns the window and doesn't use it again.
        unsafe { DestroyWindow(busy[0]) }.unwrap();
        for _ in 0..30 {
            assert!(pump(&mut turns));
        }
        assert_eq!([busy[1], busy[2], late].map(drawn), [20, 20, 11]);
    }

    #[test]
    fn a_turn_is_only_taken_by_a_window_that_needs_it() {
        let mut turns = Turns::default();
        let (once, twice) = (open(0), open(1));
        for _ in 0..3 {
            assert!(pump(&mut turns));
        }
        assert!(!pump(&mut turns));
        assert_eq!([once, twice].map(drawn), [1, 2]);
    }
}
