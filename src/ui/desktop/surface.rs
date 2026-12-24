//! Keep OpenGL off a window that is about to close.
//!
//! All windows share one OpenGL context. eframe leaves it current on the window it drew last, and
//! after the root pass in which a window is gone it releases that window's device context first
//! and lets go of OpenGL second. Intel's driver still works on the last frame on a thread of its
//! own then, and ended the whole workbench with an access violation. Let go before eframe does:
//! it notices that nothing is current and attaches the next window it draws.
use eframe::{egui::ViewportId, glow};
use windows::Win32::Graphics::{
    Gdi::HDC,
    OpenGL::{HGLRC, wglGetCurrentContext, wglMakeCurrent},
};

/// Whether eframe has a window that is no longer open here. The root window stays with eframe
/// until the app ends.
pub(super) fn closes<'a>(
    mut held: impl Iterator<Item = &'a ViewportId>,
    open: &[ViewportId],
) -> bool {
    held.any(|id| *id != ViewportId::ROOT && !open.contains(id))
}

/// Let go of the current context. Call this last in a root pass: until eframe draws a window
/// again, nothing may use OpenGL.
pub(super) fn detach() {
    // SAFETY: null handles only make this thread's context, if any, not current. The context and
    // every surface stay owned by eframe, which makes the context current again before it draws,
    // resizes or creates a window. If the app ends before that, eframe deletes its OpenGL objects
    // with nothing current, right before the process exits. A failure means that nothing was
    // current, which is the wanted state.
    let _ = unsafe { wglMakeCurrent(HDC::default(), HGLRC::default()) };
}

/// `gl` if calls on it reach a context. None is current between [`detach`] and the next frame
/// drawn, which can take a while if the remaining windows are hidden.
pub(super) fn usable(gl: Option<&glow::Context>) -> Option<&glow::Context> {
    // SAFETY: only reads this thread's current context.
    gl.filter(|_| unsafe { wglGetCurrentContext() } != HGLRC::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_window_that_went_away_counts_as_closed() {
        let root = ViewportId::ROOT;
        let [a, b, c] = ["a", "b", "c"].map(ViewportId::from_hash_of);
        let closes = |held: &[ViewportId], open: &[ViewportId]| super::closes(held.iter(), open);
        assert!(!closes(&[root], &[root]));
        assert!(!closes(&[root, a, b], &[b, root, a]));
        // eframe does not have a new window yet.
        assert!(!closes(&[root, a], &[root, a, b]));
        assert!(closes(&[root, a], &[root]));
        assert!(closes(&[root, a, b], &[root, b]));
        // One closes in the same pass that opens another.
        assert!(closes(&[root, a, b], &[root, b, c]));
        // The promoted window keeps the root one, and its own goes.
        assert!(closes(&[root, a], &[root]));
        // eframe never closes the root window here.
        assert!(!closes(&[root, a], &[a]));
    }

    /// No test thread has a context, so this must neither fail nor find one.
    #[test]
    fn letting_go_twice_is_harmless() {
        detach();
        detach();
        assert!(usable(None).is_none());
    }
}
