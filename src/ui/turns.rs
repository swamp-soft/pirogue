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
    System::Threading::GetCurrentThreadId,
    UI::WindowsAndMessaging::{
        DispatchMessageW, GetWindowThreadProcessId, MSG, PM_REMOVE, PeekMessageW, WM_PAINT,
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
        // One posted to the thread itself names no window and draws nothing.
        if paint.hwnd.is_invalid() {
            return false;
        }
        let due = due(paint);
        // One that has never drawn has no position, which sorts first.
        let turn = due
            .iter()
            .min_by_key(|m| self.drew.iter().position(|&w| w == m.hwnd))
            .copied()
            .unwrap_or(*paint);
        // SAFETY: neither call has any requirement. A closed window belongs to
        // no thread. A new window of this one that got the same handle at worst
        // has a later turn.
        self.drew.retain(|&w| unsafe {
            w != turn.hwnd && GetWindowThreadProcessId(w, None) == GetCurrentThreadId()
        });
        self.drew.push(turn.hwnd);
        for other in due.iter().filter(|m| m.hwnd != turn.hwnd) {
            // SAFETY: this only marks a window of this thread as due again. One
            // that is still due draws once for both.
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
///
/// Windows also delivers what other threads have sent, as winit's own look at
/// the queue does. `PM_QS_PAINT` doesn't prevent that. It only makes the look
/// that delivers something miss the paint behind it.
fn due(first: &MSG) -> Vec<MSG> {
    let mut due = vec![*first];
    loop {
        let mut message = MSG::default();
        // SAFETY: `message` is writable for the call, which only takes paints.
        // A window that a sent message closes meanwhile is no longer valid,
        // and the calls that use its handle then fail without effect.
        let found = unsafe { PeekMessageW(&mut message, None, WM_PAINT, WM_PAINT, PM_REMOVE) };
        if !found.as_bool() || due.iter().any(|m| m.hwnd == message.hwnd) {
            return due;
        }
        // No window would stand for the whole screen when it is marked again.
        if !message.hwnd.is_invalid() {
            due.push(message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::HashMap, sync::Once};
    use windows::{
        Win32::{
            Foundation::{COLORREF, LPARAM, LRESULT, WPARAM},
            Graphics::Gdi::{GetUpdateRect, InvalidateRect},
            UI::{
                Input::Ime::ImmDisableIME,
                WindowsAndMessaging::{
                    CreateWindowExW, DefWindowProcW, DestroyWindow, IsWindowVisible, LWA_ALPHA,
                    PostThreadMessageW, RegisterClassW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER,
                    SWP_SHOWWINDOW, SendNotifyMessageW, SetLayeredWindowAttributes, SetWindowPos,
                    WM_APP, WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
                    WS_POPUP,
                },
            },
        },
        core::w,
    };

    #[derive(Default)]
    struct Seen {
        paints: usize,
        /// How often the window asks to draw again, as one with output does.
        again: usize,
        /// Messages that another thread sent.
        sent: usize,
    }

    thread_local! {
        static SEEN: RefCell<HashMap<isize, Seen>> = RefCell::default();
        /// Windows may otherwise load its text services, which run threads and
        /// windows of their own in this process. It listens only before the
        /// thread has a window.
        static NO_TEXT_SERVICES: () = {
            // SAFETY: zero means this thread, which reads no text.
            unsafe { ImmDisableIME(0) }.unwrap();
        };
    }

    unsafe extern "system" fn procedure(
        window: HWND,
        message: u32,
        wide: WPARAM,
        long: LPARAM,
    ) -> LRESULT {
        // SAFETY: Windows supplied these arguments for this window.
        let result = unsafe { DefWindowProcW(window, message, wide, long) };
        let again = SEEN.with_borrow_mut(|all| {
            let seen = all.entry(window.0 as isize).or_default();
            seen.sent += usize::from(message == WM_APP);
            seen.paints += usize::from(message == WM_PAINT);
            let again = message == WM_PAINT && seen.again > 0;
            seen.again -= usize::from(again);
            again
        });
        if again {
            // SAFETY: this marks the window being drawn as due again.
            unsafe { RedrawWindow(Some(window), None, None, RDW_INTERNALPAINT) }.unwrap();
        }
        result
    }

    struct Window(HWND);

    impl Window {
        /// Opens a window that is due to draw. It has no size, so it never
        /// shows and only `RedrawWindow` can make it due.
        fn open(again: usize) -> Self {
            NO_TEXT_SERVICES.with(|()| ());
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
            // SAFETY: the class was registered by this process. This thread
            // owns the window until it is dropped.
            let window = unsafe {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT,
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
            let window = Self(window);
            // SAFETY: this thread owns the window, which nobody can see or click.
            unsafe { SetLayeredWindowAttributes(window.0, COLORREF(0), 0, LWA_ALPHA) }.unwrap();
            // Hidden windows never draw. `WS_VISIBLE` would also activate the
            // window and put it next to a window of another program. If that one
            // closed meanwhile, Windows would leave this one hidden.
            window.show(0);
            SEEN.with_borrow_mut(|all| all.entry(window.0.0 as isize).or_default().again = again);
            // SAFETY: this only marks a window of this thread as due.
            unsafe { RedrawWindow(Some(window.0), None, None, RDW_INTERNALPAINT) }.unwrap();
            window
        }

        fn show(&self, size: i32) {
            let flags = SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOMOVE;
            // SAFETY: this thread owns the window. Only its size and its
            // visibility change.
            unsafe {
                SetWindowPos(self.0, None, 0, 0, size, size, flags).unwrap();
                assert!(IsWindowVisible(self.0).as_bool());
            }
        }

        /// Makes the window due as Windows does after it was uncovered or
        /// resized. Looking for paints doesn't take that one from the queue.
        fn uncover(&self) {
            self.show(1);
            // SAFETY: both calls only use the update region of a window that
            // this thread owns.
            unsafe {
                InvalidateRect(Some(self.0), None, false).unwrap();
                assert!(GetUpdateRect(self.0, None, false).as_bool());
            }
        }

        fn paints(&self) -> usize {
            SEEN.with_borrow(|all| all[&(self.0.0 as isize)].paints)
        }

        fn sent(&self) -> usize {
            SEEN.with_borrow(|all| all[&(self.0.0 as isize)].sent)
        }
    }

    impl Drop for Window {
        fn drop(&mut self) {
            // SAFETY: this thread owns the window, and nothing uses it later.
            unsafe { DestroyWindow(self.0) }.unwrap();
            SEEN.with_borrow_mut(|all| all.remove(&(self.0.0 as isize)));
        }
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

    #[test]
    fn busy_windows_take_turns() {
        let mut turns = Turns::default();
        let _quiet = Window::open(0);
        let [gone, left, right] = [usize::MAX; 3].map(Window::open);
        for _ in 0..31 {
            assert!(pump(&mut turns));
        }
        // Four windows drew once. Only the busy ones were due after that.
        assert_eq!([&gone, &left, &right].map(Window::paints), [10, 10, 10]);

        // One that opens later goes next, and one that closes is forgotten.
        let late = Window::open(usize::MAX);
        assert!(pump(&mut turns));
        assert_eq!(late.paints(), 1);
        let closed = gone.0;
        drop(gone);
        for _ in 0..30 {
            assert!(pump(&mut turns));
        }
        assert_eq!([&left, &right, &late].map(Window::paints), [20, 20, 11]);
        assert!(!turns.drew.contains(&closed));
    }

    #[test]
    fn a_turn_is_only_taken_by_a_window_that_needs_it() {
        let mut turns = Turns::default();
        let (once, twice) = (Window::open(0), Window::open(1));
        for _ in 0..3 {
            assert!(pump(&mut turns));
        }
        assert!(!pump(&mut turns));
        assert_eq!([&once, &twice].map(Window::paints), [1, 2]);
    }

    #[test]
    fn an_uncovered_window_draws_once_and_then_leaves_the_others_their_turns() {
        // Try it below, between and above the busy windows.
        for place in 0..3 {
            let mut turns = Turns::default();
            let windows = [0, 1, 2].map(|i| Window::open(if i == place { 0 } else { usize::MAX }));
            windows[place].uncover();
            for _ in 0..21 {
                assert!(pump(&mut turns));
            }
            let mut paints = windows.each_ref().map(Window::paints);
            assert_eq!(paints[place], 1);
            paints.sort();
            assert_eq!(paints, [1, 10, 10]);
        }
    }

    #[test]
    fn a_paint_without_a_window_takes_no_turn() {
        let mut turns = Turns::default();
        let window = Window::open(0);
        let post = || {
            // SAFETY: the message has no pointers and goes to this thread.
            unsafe { PostThreadMessageW(GetCurrentThreadId(), WM_PAINT, WPARAM(0), LPARAM(0)) }
                .unwrap();
        };
        // Posted messages come before paints, so the first look finds this one.
        post();
        assert!(pump(&mut turns));
        assert_eq!((window.paints(), turns.drew.len()), (0, 0));
        // The next look finds the window and its search finds another.
        let first = MSG {
            hwnd: window.0,
            message: WM_PAINT,
            ..Default::default()
        };
        post();
        assert_eq!(due(&first).len(), 1);
    }

    #[test]
    fn a_message_from_another_thread_hides_no_window() {
        let windows = [0, 0].map(Window::open);
        let handle = windows[0].0.0 as isize;
        std::thread::spawn(move || {
            // SAFETY: the message has no pointers. The window outlives this
            // thread, which is joined below, and the call doesn't wait for it.
            unsafe { SendNotifyMessageW(HWND(handle as *mut _), WM_APP, WPARAM(0), LPARAM(0)) }
                .unwrap();
        })
        .join()
        .unwrap();
        // One posted to the thread stands for the first paint, so that the
        // search is the first to look.
        assert_eq!(due(&MSG::default()).len(), 3);
        assert_eq!(windows[0].sent(), 1);
    }
}
