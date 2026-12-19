//! Clipboard requests that programs make with OSC 52.
//!
//! - A write replaces the clipboard only right after input the program received: a click or
//!   drag it captured, or a key press while it fills the screen. That's how a terminal app copies
//!   its own selection, as Claude Code does over SSH. Output that arrives on its own, such as a
//!   file printed with `cat` or a background job, can't change the clipboard. Neither can the
//!   Enter that started it, because a shell prompt doesn't fill the screen.
//! - A read is answered only when the user allows it, once per request. The clipboard can hold
//!   passwords and tokens, and anything running in the tab, a remote host included, could ask.
use crate::clock::{Duration, Instant};
use std::sync::Arc;

/// Maximum bytes a program may write to the clipboard with OSC 52.
pub const WRITE_LIMIT: usize = 1024 * 1024;
/// How long after the program's input its clipboard write still counts.
pub const GRACE: Duration = Duration::from_secs(3);
/// How long a read waits for the user before Pirogue answers empty and drops it.
pub const READ_TIMEOUT: Duration = Duration::from_secs(60);

/// The latest clipboard write a program requested.
#[derive(Debug)]
pub struct Write {
    /// When the write arrived from the PTY.
    pub at: Instant,
    /// The text, or its length in bytes when it exceeds [`WRITE_LIMIT`].
    pub text: Result<String, usize>,
}

impl Write {
    pub fn new(text: String) -> Self {
        Self {
            at: Instant::now(),
            text: if text.len() <= WRITE_LIMIT {
                Ok(text)
            } else {
                Err(text.len())
            },
        }
    }

    /// Whether the write arrived within [`GRACE`] after one of `inputs`, the times of input the
    /// program received. A write that arrived before every input answers none of them.
    pub fn follows(&self, inputs: &[Instant]) -> bool {
        inputs.iter().any(|i| {
            self.at
                .checked_duration_since(*i)
                .is_some_and(|d| d <= GRACE)
        })
    }
}

/// The function that frames clipboard text as the program's OSC 52 answer.
pub type Format = Arc<dyn Fn(&str) -> String + Send + Sync>;

/// The latest clipboard read a program requested.
pub struct Read {
    /// When the request arrived from the PTY.
    pub at: Instant,
    format: Format,
}

impl Read {
    pub fn new(format: Format) -> Self {
        Self {
            at: Instant::now(),
            format,
        }
    }

    /// The bytes that answer the request with `text`, in the framing the program asked with.
    pub fn reply(&self, text: &str) -> Vec<u8> {
        (self.format)(text).into_bytes()
    }

    pub fn expired(&self) -> bool {
        self.at.elapsed() >= READ_TIMEOUT
    }

    /// How much time remains before this read expires.
    pub fn remaining(&self) -> Duration {
        READ_TIMEOUT.saturating_sub(self.at.elapsed())
    }
}

impl std::fmt::Debug for Read {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Read")
            .field("at", &self.at)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_write_soon_after_input_counts() {
        let base = Instant::now();
        let mut w = Write::new("hi".into());
        w.at = base + Duration::from_millis(400);
        assert!(w.follows(&[base]));
        assert!(!w.follows(&[]));
        // Too late: the input was long before the write.
        w.at = base + GRACE + Duration::from_millis(1);
        assert!(!w.follows(&[base]));
        // A write that arrived before the input, such as one a hidden tab held, answers nothing
        // that came after it.
        w.at = base;
        assert!(!w.follows(&[base + Duration::from_millis(5)]));
        // An earlier input still counts when a later one came in before the write was read.
        w.at = base + Duration::from_millis(50);
        assert!(w.follows(&[base, base + Duration::from_millis(80)]));
    }

    #[test]
    fn oversized_writes_keep_only_their_length() {
        assert_eq!(WRITE_LIMIT, 1024 * 1024);
        let at = Write::new("x".repeat(WRITE_LIMIT));
        assert_eq!(at.text.map(|t| t.len()), Ok(WRITE_LIMIT));
        assert_eq!(
            Write::new("x".repeat(WRITE_LIMIT + 1)).text,
            Err(WRITE_LIMIT + 1)
        );
    }

    #[test]
    fn a_read_answers_in_the_programs_framing_and_expires() {
        let mut read = Read::new(Arc::new(|text| format!("\x1b]52;c;{text}\x07")));
        assert_eq!(read.reply("aGk="), b"\x1b]52;c;aGk=\x07");
        assert!(!read.expired());
        assert!(read.remaining() > Duration::ZERO);
        read.at = Instant::now() - READ_TIMEOUT - Duration::from_millis(1);
        assert!(read.expired());
        assert_eq!(read.remaining(), Duration::ZERO);
    }
}
