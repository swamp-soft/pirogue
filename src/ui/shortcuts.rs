//! Report a clipboard shortcut as its key press and, directly after it, the clipboard event it
//! causes. Browsers already do. A text field acts on the event. A terminal acts on the key,
//! because Ctrl+C interrupts a program and Ctrl+Insert does not. Off Windows a paste stays the
//! event alone, which is all a terminal needs for one.
//!
//! egui-winit reports one or the other. Its own shortcuts replace the press with the event. On
//! Windows several keys share an event, and a paste that finds no text there, as after a
//! screenshot, reports nothing at all.
use eframe::egui::{Context, Event, Key, Modifiers, Plugin, RawInput};
use pirogue::{
    job::{Control, Job},
    terminal::clipboard,
};
use std::{io, sync::Mutex, time::Duration};

/// Whether egui-winit replaces the shortcuts with clipboard events. Off Windows an event names
/// its key well enough to put the key back, and egui-winit can read a Wayland clipboard.
pub const FROM_WINIT: bool = !cfg!(any(windows, target_arch = "wasm32"));

/// How long a paste may hold up the window. The program that copied can leave its text to be
/// asked for, and then take any time to answer. Windows calls a window hung after 5 seconds.
const LIMIT: Duration = if cfg!(test) {
    pirogue::PATIENCE
} else {
    Duration::from_secs(2)
};

pub struct Shortcuts {
    from: Reported,
    limit: Duration,
    /// A read that took longer. Another one would only wait behind it. (egui shares its plugins
    /// between threads, which a job alone can't be.)
    late: Option<Mutex<Job<String>>>,
}

type Read = fn(&Control) -> io::Result<String>;

/// Tests never read the clipboard of whoever runs them.
const READ: Read = if cfg!(test) {
    |_| Err(io::ErrorKind::Unsupported.into())
} else {
    clipboard::read_text
};

/// What the window system reports for a shortcut.
pub(super) enum Reported {
    /// The key alone. A paste gets its text from this function.
    Keys(Read),
    /// The clipboard event in place of the key press.
    Events,
    Both,
}

impl Shortcuts {
    pub fn native() -> Self {
        Self::new(if FROM_WINIT {
            Reported::Events
        } else if cfg!(windows) {
            Reported::Keys(READ)
        } else {
            Reported::Both
        })
    }

    pub(super) fn new(from: Reported) -> Self {
        Self {
            from,
            limit: LIMIT,
            late: None,
        }
    }

    /// Complete the frame's `events`, which began with the `start` modifiers held. They open the
    /// list, so `held` can answer for an event that comes before any key.
    fn complete(&mut self, events: Vec<Event>, start: Modifiers) -> Vec<Event> {
        let mut all = Vec::with_capacity(events.len() + 2);
        all.push(Event::ModifiersChanged(start));
        for event in events {
            let mut follows = None;
            match (&self.from, &event) {
                (
                    Reported::Keys(read),
                    Event::Key {
                        key,
                        modifiers,
                        pressed: true,
                        ..
                    },
                ) => {
                    let read = *read;
                    follows = match caused(*key, *modifiers) {
                        // Without text there is no event. The key still arrives for a terminal,
                        // which looks for an image or says what is wrong, off this thread.
                        Some(Event::Paste(_)) => self.text(read).map(Event::Paste),
                        event => event,
                    };
                }
                (Reported::Events, Event::Copy) => all.extend(replaced(Key::C, held(&all))),
                (Reported::Events, Event::Cut) => all.extend(replaced(Key::X, held(&all))),
                _ => (),
            }
            all.push(event);
            all.extend(follows);
        }
        all
    }

    /// The text of a paste, unless there is none or it isn't there in time.
    fn text(&mut self, read: Read) -> Option<String> {
        if let Some(late) = &mut self.late {
            // What it read was for an earlier press.
            let _ = late.get_mut().unwrap().try_result()?;
            self.late = None;
        }
        let mut job = Job::start("clipboard", read);
        let Some(result) = job.wait(self.limit) else {
            self.late = Some(Mutex::new(job));
            return None;
        };
        let text = result.ok()?.replace("\r\n", "\n");
        (!text.is_empty()).then_some(text)
    }
}

impl Plugin for Shortcuts {
    fn debug_name(&self) -> &'static str {
        "clipboard shortcuts"
    }

    fn input_hook(&mut self, ctx: &Context, input: &mut RawInput) {
        if input.events.is_empty() {
            return;
        }
        // The frame's input is not read yet, so this is the state the last frame ended with.
        let start = ctx.input_for(input.viewport_id, |i| i.modifiers);
        input.events = self.complete(std::mem::take(&mut input.events), start);
    }
}

/// The clipboard event a key press causes, with the text of a paste left out. These are
/// egui-winit's rules for Windows, in its order.
fn caused(key: Key, m: Modifiers) -> Option<Event> {
    if key == Key::Cut || key == Key::X && m.command_only() || key == Key::Delete && m.shift {
        Some(Event::Cut)
    } else if key == Key::Copy || key == Key::C && m.command_only() || key == Key::Insert && m.ctrl
    {
        Some(Event::Copy)
    } else if key == Key::Paste
        || key == Key::V && m.command_only()
        || key == Key::Insert && m.shift
    {
        Some(Event::Paste(String::new()))
    } else {
        None
    }
}

/// The press that egui-winit replaced with a clipboard event. A keyboard's own Copy and Cut keys
/// cause the same events, but need no modifier. With Ctrl down as well, nothing tells them from
/// Ctrl+C and Ctrl+X.
fn replaced(key: Key, held: Modifiers) -> Option<Event> {
    held.command_only().then_some(Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: held,
    })
}

/// The modifiers held when the event after `before` arrived. egui's own state is the one at the
/// end of the frame, after a quick shortcut was let go.
pub(super) fn held(before: &[Event]) -> Modifiers {
    before
        .iter()
        .rev()
        .find_map(|event| match event {
            Event::ModifiersChanged(modifiers) | Event::Key { modifiers, .. } => Some(*modifiers),
            // egui forgets every held key here, since their releases go to another window.
            Event::WindowFocused(false) => Some(Modifiers::NONE),
            _ => None,
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::atomic::{AtomicUsize, Ordering::Relaxed},
        time::Instant,
    };

    const CTRL: Modifiers = Modifiers {
        ctrl: true,
        command: true,
        ..Modifiers::NONE
    };
    const SHIFT: Modifiers = Modifiers::SHIFT;
    const NONE: Modifiers = Modifiers::NONE;
    const BOTH: Modifiers = Modifiers {
        shift: true,
        ..CTRL
    };

    fn key(key: Key, modifiers: Modifiers, pressed: bool) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        }
    }

    fn some(_: &Control) -> io::Result<String> {
        Ok("one\r\ntwo".into())
    }

    fn none(_: &Control) -> io::Result<String> {
        Err(io::Error::other("an image"))
    }

    fn empty(_: &Control) -> io::Result<String> {
        Ok(String::new())
    }

    /// The events after the opening one, which must be `start`.
    fn complete(from: Reported, events: Vec<Event>, start: Modifiers) -> Vec<Event> {
        let mut all = Shortcuts::new(from).complete(events, start);
        assert_eq!(all.remove(0), Event::ModifiersChanged(start));
        all
    }

    #[test]
    fn each_key_is_followed_by_the_event_it_causes() {
        let paste = || Event::Paste("one\ntwo".into());
        for (k, held, event) in [
            (Key::C, CTRL, Some(Event::Copy)),
            (Key::Insert, CTRL, Some(Event::Copy)),
            (Key::Insert, BOTH, Some(Event::Copy)),
            (Key::Copy, NONE, Some(Event::Copy)),
            (Key::X, CTRL, Some(Event::Cut)),
            (Key::Delete, SHIFT, Some(Event::Cut)),
            (Key::Delete, BOTH, Some(Event::Cut)),
            (Key::Cut, NONE, Some(Event::Cut)),
            (Key::V, CTRL, Some(paste())),
            (Key::Insert, SHIFT, Some(paste())),
            (Key::Paste, NONE, Some(paste())),
            // Keys a terminal handles by itself, and typing.
            (Key::C, BOTH, None),
            (Key::V, BOTH, None),
            (Key::C, NONE, None),
            (Key::V, CTRL | Modifiers::ALT, None),
            (Key::Delete, CTRL, None),
            (Key::Insert, NONE, None),
        ] {
            let press = key(k, held, true);
            let release = key(k, held, false);
            let mut expected = vec![press.clone()];
            expected.extend(event);
            expected.push(release.clone());
            assert_eq!(
                complete(Reported::Keys(some), vec![press, release], held),
                expected
            );
        }
    }

    #[test]
    fn a_paste_without_text_leaves_only_the_key() {
        for read in [none, empty] {
            let press = vec![key(Key::V, CTRL, true)];
            assert_eq!(complete(Reported::Keys(read), press.clone(), CTRL), press);
        }
    }

    /// The program that copied can hang. Every read waits for it, so a second one helps nobody.
    #[test]
    fn a_clipboard_that_does_not_answer_holds_up_one_read() {
        static HUNG: Mutex<()> = Mutex::new(());
        static READS: AtomicUsize = AtomicUsize::new(0);
        let hung = HUNG.lock().unwrap();
        let mut shortcuts = Shortcuts::new(Reported::Keys(|_| {
            READS.fetch_add(1, Relaxed);
            drop(HUNG.lock());
            Ok("text".into())
        }));
        let mut paste = |limit| {
            shortcuts.limit = limit;
            shortcuts
                .complete(vec![key(Key::V, CTRL, true)], CTRL)
                .pop()
        };
        // Only the key arrives, and the later ones don't wait at all.
        for limit in [Duration::ZERO, pirogue::PATIENCE, pirogue::PATIENCE] {
            assert_eq!(paste(limit), Some(key(Key::V, CTRL, true)));
        }
        drop(hung);
        let start = Instant::now();
        while paste(pirogue::PATIENCE) != Some(Event::Paste("text".into())) {
            assert!(start.elapsed() < pirogue::PATIENCE);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(READS.load(Relaxed), 2);
    }

    #[test]
    fn an_event_that_replaced_its_key_gets_the_key_back() {
        // Ctrl was already down in an earlier frame.
        assert_eq!(
            complete(
                Reported::Events,
                vec![Event::Copy, key(Key::C, CTRL, false)],
                CTRL
            ),
            [
                key(Key::C, CTRL, true),
                Event::Copy,
                key(Key::C, CTRL, false)
            ]
        );
        // Two shortcuts in one frame, with both keys let go afterward.
        let frame = vec![
            Event::ModifiersChanged(CTRL),
            Event::Cut,
            Event::Copy,
            key(Key::X, CTRL, false),
            key(Key::C, CTRL, false),
            Event::ModifiersChanged(NONE),
        ];
        let mut expected = frame.clone();
        expected.insert(2, key(Key::C, CTRL, true));
        expected.insert(1, key(Key::X, CTRL, true));
        assert_eq!(complete(Reported::Events, frame, NONE), expected);
        // A keyboard's Copy key, and a copy after the window lost focus with Ctrl down.
        for (events, start) in [
            (vec![Event::Copy], NONE),
            (vec![Event::WindowFocused(false), Event::Copy], CTRL),
        ] {
            assert_eq!(complete(Reported::Events, events.clone(), start), events);
        }
    }

    #[test]
    fn a_browser_reports_both_already() {
        let events = vec![key(Key::C, CTRL, true), Event::Copy];
        assert_eq!(complete(Reported::Both, events.clone(), CTRL), events);
    }

    #[test]
    fn the_modifiers_held_come_from_the_events_before() {
        let alt = Event::ModifiersChanged(Modifiers::ALT);
        let text = || Event::Text("é".into());
        let open = || Event::ModifiersChanged(NONE);
        assert_eq!(held(&[open(), alt.clone()]), Modifiers::ALT);
        // Alt pressed later in the frame, or let go before the text.
        assert_eq!(held(&[open(), text()]), NONE);
        assert_eq!(held(&[alt.clone(), open(), text()]), NONE);
        assert_eq!(held(&[alt, Event::WindowFocused(false)]), NONE);
    }

    #[test]
    fn a_frame_starts_with_the_modifiers_the_last_one_ended_with() {
        let ctx = Context::default();
        ctx.add_plugin(Shortcuts::new(Reported::Events));
        let frame = |events: Vec<Event>| {
            let mut seen = vec![];
            let input = RawInput {
                events,
                ..Default::default()
            };
            super::super::style::headless(&ctx, input, |ui| {
                seen = ui.input(|i| i.events.clone());
            });
            seen
        };
        frame(vec![Event::ModifiersChanged(CTRL)]);
        assert!(frame(vec![]).is_empty());
        assert_eq!(
            frame(vec![Event::Copy]),
            [
                Event::ModifiersChanged(CTRL),
                key(Key::C, CTRL, true),
                Event::Copy
            ]
        );
    }
}
