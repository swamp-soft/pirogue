//! Clipboard writes that programs request with OSC 52. A program can never read the clipboard.
//! It can replace the clipboard only right after a mouse gesture it received in its own tab.
//! That gesture is how a terminal app copies its own selection, as Claude Code does over SSH,
//! while output that arrives on its own (a file printed with `cat`, a background job) can't.
use std::time::{Duration, Instant};

/// The largest clipboard write accepted from a program.
pub const LIMIT: usize = 1 << 20;
/// How long after a mouse gesture the program received its clipboard write still counts.
pub const GRACE: Duration = Duration::from_secs(3);

/// The latest clipboard write a program requested.
#[derive(Debug)]
pub struct Request {
    /// When the write arrived from the PTY.
    pub at: Instant,
    /// The text, or its length in bytes when it exceeds [`LIMIT`].
    pub text: Result<String, usize>,
}

impl Request {
    pub fn new(text: String) -> Self {
        Self {
            at: Instant::now(),
            text: if text.len() <= LIMIT {
                Ok(text)
            } else {
                Err(text.len())
            },
        }
    }

    /// Whether the write arrived within [`GRACE`] after one of `gestures`, the times of the
    /// mouse events the program received. A write that arrived before every gesture answers none
    /// of them.
    pub fn follows(&self, gestures: &[Instant]) -> bool {
        gestures.iter().any(|g| {
            self.at
                .checked_duration_since(*g)
                .is_some_and(|d| d <= GRACE)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(request: &mut Request, base: Instant, after: Duration) {
        request.at = base + after;
    }

    #[test]
    fn only_a_write_soon_after_a_gesture_counts() {
        let base = Instant::now();
        let mut r = Request::new("hi".into());
        at(&mut r, base, Duration::from_millis(400));
        assert!(r.follows(&[base]));
        assert!(!r.follows(&[]));
        // Too late: the gesture was long before the write.
        at(&mut r, base, GRACE + Duration::from_millis(1));
        assert!(!r.follows(&[base]));
        // A write that arrived before the gesture, such as one held by a hidden tab, answers
        // nothing that came after it.
        r.at = base;
        assert!(!r.follows(&[base + Duration::from_millis(5)]));
        // An earlier gesture still counts when a later one came in before the write was read.
        at(&mut r, base, Duration::from_millis(50));
        assert!(r.follows(&[base, base + Duration::from_millis(80)]));
    }

    #[test]
    fn oversized_writes_keep_only_their_length() {
        assert_eq!(
            Request::new("x".repeat(LIMIT)).text.map(|t| t.len()),
            Ok(LIMIT)
        );
        assert_eq!(Request::new("x".repeat(LIMIT + 1)).text, Err(LIMIT + 1));
    }
}
