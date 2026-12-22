//! Native PTY and desktop event loop together. The egui context is private
//! to the test, so clipboard output never reaches the system clipboard.
use super::*;
use crate::ui::{
    shortcuts::{FROM_WINIT, Reported, Shortcuts},
    style::{self, Theme},
};
use egui::{
    CentralPanel, Context, DroppedFile, Event, FullOutput, MouseWheelUnit, OutputCommand,
    PointerButton, Pos2, RawInput,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

/// A file let go over the window.
#[derive(Debug)]
struct Dropped(PathBuf);

impl DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

pub(super) struct Harness<'a> {
    pub(super) ctx: Context,
    root: &'a Path,
    pub(super) tabs: Tabs,
    size: egui::Vec2,
}

impl<'a> Harness<'a> {
    pub(super) fn new(root: &'a Path) -> Self {
        let exe = PathBuf::from(std::env::var_os("PIROGUE_TEST_CLI").unwrap());
        Self::program(root, &exe, vec!["shell".into()])
    }

    pub(super) fn program(root: &'a Path, exe: &Path, args: Vec<String>) -> Self {
        Self::program_with_osc52(root, exe, args, true)
    }

    pub(super) fn program_with_osc52(
        root: &'a Path,
        exe: &Path,
        args: Vec<String>,
        osc52: bool,
    ) -> Self {
        pirogue::initialize_process().unwrap();
        let ctx = Context::default();
        ctx.add_plugin(Shortcuts::new(if FROM_WINIT {
            Reported::Events
        } else {
            KEYS
        }));
        style::fonts(&ctx);
        Theme::BAYOU.apply(&ctx);
        let mut tabs = Tabs::new_in(&ctx, Profile::Piro, ctx.viewport_id(), osc52);
        let term = Terminal::spawn(
            exe,
            args,
            root,
            tabs.grid,
            Theme::BAYOU.paint().palette(),
            tabs.wake.clone(),
            None,
            osc52,
        );
        tabs.add(term, root, Profile::Piro, None, "Piro".into(), None);
        assert!(tabs.error.is_none(), "{:?}", tabs.error);
        tabs.initialized = true;
        Self {
            ctx,
            tabs,
            root,
            size: vec2(1024., 600.),
        }
    }

    fn frame(&mut self, events: Vec<Event>, dropped: Vec<Dropped>) -> FullOutput {
        crate::ui::style::headless(
            &self.ctx,
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                events,
                dropped_files: dropped.into_iter().map(|f| Arc::new(f) as _).collect(),
                ..Default::default()
            },
            |ui| {
                CentralPanel::default().show(ui, |ui| {
                    self.tabs.show(ui, Theme::BAYOU.paint(), self.root, false);
                });
            },
        )
    }

    pub(super) fn send(&mut self, event: Event) -> FullOutput {
        self.frame(vec![event], vec![])
    }

    pub(super) fn wait(&mut self, label: &str, ready: impl Fn(&Terminal) -> bool) -> FullOutput {
        let start = Instant::now();
        loop {
            let frame = self.frame(vec![], vec![]);
            if ready(&self.tabs.tabs[0].term) {
                return frame;
            }
            assert!(start.elapsed() < pirogue::PATIENCE, "Waiting for {label}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Windows reports only keys. This clipboard holds no text, as after a screenshot.
const KEYS: Reported = Reported::Keys(|_| Err(std::io::Error::other("no text")));

/// Ctrl as egui reports it off a Mac, where it is also the shortcut key.
const CTRL: Modifiers = Modifiers {
    ctrl: true,
    command: true,
    ..Modifiers::NONE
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

/// The events of a key pressed and let go within one frame. `event` is what egui-winit reports
/// in place of the press.
fn tap(modifiers: Modifiers, k: Key, event: Option<Event>) -> Vec<Event> {
    vec![
        Event::ModifiersChanged(modifiers),
        event.unwrap_or_else(|| key(k, modifiers, true)),
        key(k, modifiers, false),
        Event::ModifiersChanged(Modifiers::NONE),
    ]
}

/// Ctrl+C as this system reports it.
fn interrupt() -> Vec<Event> {
    if cfg!(target_os = "macos") {
        tap(Modifiers::CTRL, Key::C, None)
    } else {
        tap(CTRL, Key::C, FROM_WINIT.then_some(Event::Copy))
    }
}

/// Copy an executable from another process. Written here, the copy's open
/// descriptor could reach a child that another test thread is forking, and on
/// Linux running the copy fails with "Text file busy" until that child execs.
pub(super) fn copy_exe(from: &Path, to: &Path) {
    #[cfg(unix)]
    assert!(
        std::process::Command::new("cp")
            .arg(from)
            .arg(to)
            .status()
            .unwrap()
            .success()
    );
    #[cfg(not(unix))]
    std::fs::copy(from, to).unwrap();
}

/// The screen text without row breaks. A long path wraps at a column that
/// depends on the temporary folder's name and the font, so look for it here.
/// Each row is trimmed, so a wrap after a space drops it: search without one.
fn unwrapped(term: &Terminal) -> String {
    term.display.text().replace('\n', "")
}

/// Run `script` in `/bin/sh` with raw input, so the program sees each byte as it arrives.
#[cfg(unix)]
fn raw_program<'a>(root: &'a Path, script: &str) -> Harness<'a> {
    let script = format!("stty raw -echo; {script}; sleep 30");
    Harness::program(root, Path::new("/bin/sh"), vec!["-c".into(), script])
}

/// A slow frame, or a program that types for the user, can deliver several shortcuts at once.
/// The program gets the keys that were pressed, however the system reports them.
#[cfg(unix)]
#[test]
fn shortcuts_reach_the_program_as_pressed() {
    const NONE: Modifiers = Modifiers::NONE;
    const SHIFT: Modifiers = Modifiers::SHIFT;
    const ALT: Modifiers = Modifiers::ALT;
    let both = CTRL | SHIFT;
    let held = Event::ModifiersChanged;
    let sent = [
        "03",
        "1b5b333b327e",
        "1b5b333b367e",
        "18",
        "03",
        "0318",
        "1b62",
        "62",
    ]
    .concat();
    for events in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let script = format!(
            "printf ready; dd bs=1 count={} 2>/dev/null | od -An -v -tx1 | tr -d ' \\n'",
            sent.len() / 2
        );
        let mut h = raw_program(dir.path(), &script);
        // A Mac reports Ctrl+C as a key of its own.
        h.ctx.set_os(egui::os::OperatingSystem::Windows);
        h.ctx.with_plugin(|s: &mut Shortcuts| {
            *s = Shortcuts::new(if events { Reported::Events } else { KEYS });
        });
        h.wait("raw input", |t| t.display.text().contains("ready"));
        let copy = events.then_some(Event::Copy);
        let cut = events.then_some(Event::Cut);
        let c = copy.clone().unwrap_or_else(|| key(Key::C, CTRL, true));
        for frame in [
            // These only copy, and nothing is selected.
            tap(CTRL, Key::Insert, None),
            tap(both, Key::C, None),
            tap(NONE, Key::Copy, copy.clone()),
            tap(CTRL, Key::C, copy.clone()),
            tap(SHIFT, Key::Delete, None),
            tap(both, Key::Delete, None),
            tap(CTRL, Key::X, cut.clone()),
            // C pressed and let go while Insert is still down from a copy.
            vec![
                held(CTRL),
                key(Key::Insert, CTRL, true),
                c,
                key(Key::C, CTRL, false),
                key(Key::Insert, CTRL, false),
                held(NONE),
            ],
            [tap(CTRL, Key::C, copy), tap(CTRL, Key::X, cut)].concat(),
            vec![
                held(ALT),
                key(Key::B, ALT, true),
                Event::Text("b".into()),
                key(Key::B, ALT, false),
                held(NONE),
            ],
            // Alt pressed after the text is not part of it.
            vec![Event::Text("b".into()), held(ALT), held(NONE)],
        ] {
            h.frame(frame, vec![]);
        }
        h.wait("the keys", |t| t.display.text().contains(&sent));
    }
}

/// Held a little too long, Ctrl+C repeats after its selection is gone. It must not go on to
/// interrupt the program.
#[cfg(unix)]
#[test]
fn a_held_ctrl_c_copies_and_does_not_interrupt() {
    for events in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let script = "printf ready; dd bs=1 count=2 2>/dev/null | od -An -tx1 | tr -d ' '";
        let mut h = raw_program(dir.path(), script);
        h.ctx.set_os(egui::os::OperatingSystem::Windows);
        h.ctx.with_plugin(|s: &mut Shortcuts| {
            *s = Shortcuts::new(if events { Reported::Events } else { KEYS });
        });
        h.wait("raw input", |t| t.display.text().contains("ready"));
        let press = || match events {
            true => Event::Copy,
            false => key(Key::C, CTRL, true),
        };
        h.tabs.tabs[0].term.select_all();
        // Ctrl goes down in a frame of its own.
        h.send(Event::ModifiersChanged(CTRL));
        let out = h.send(press());
        assert!(
            out.platform_output
                .commands
                .iter()
                .any(|cmd| matches!(cmd, OutputCommand::CopyText(s) if s.contains("ready")))
        );
        h.send(press());
        h.send(key(Key::C, CTRL, false));
        h.frame(
            vec![
                Event::ModifiersChanged(Modifiers::NONE),
                Event::Text("x".into()),
                Event::ModifiersChanged(CTRL),
                press(),
            ],
            vec![],
        );
        h.wait("the keys", |t| t.display.text().contains("7803"));
    }
}

/// Ctrl+C repeats while it is held, but only where its first press interrupted. The one that went
/// to a dialog, or to another tab or window, was not meant for this program.
#[cfg(unix)]
#[test]
fn a_held_ctrl_c_interrupts_only_where_it_began() {
    let dir = tempfile::tempdir().unwrap();
    let script = "printf ready; dd bs=1 count=4 2>/dev/null | od -An -tx1 | tr -d ' '";
    let mut h = raw_program(dir.path(), script);
    h.ctx.set_os(egui::os::OperatingSystem::Windows);
    h.ctx
        .with_plugin(|s: &mut Shortcuts| *s = Shortcuts::new(KEYS));
    h.wait("raw input", |t| t.display.text().contains("ready"));
    h.send(Event::ModifiersChanged(CTRL));
    for _ in 0..2 {
        h.send(key(Key::C, CTRL, true));
    }
    // Its tab is out of sight for a while, and the key still held afterward.
    h.tabs.hidden();
    h.send(key(Key::C, CTRL, true));
    h.send(key(Key::C, CTRL, false));
    h.send(Event::ModifiersChanged(Modifiers::NONE));
    h.send(Event::Text("x".into()));
    h.send(Event::ModifiersChanged(CTRL));
    h.send(key(Key::C, CTRL, true));
    h.wait("the keys", |t| t.display.text().contains("03037803"));
}

/// A clipboard that holds only a screenshot has no text to report, so the key alone must start
/// the paste. This tab refuses pastes, and says so each time it is asked for one.
#[test]
fn a_paste_key_without_text_still_asks_once() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let mut h = raw_program(dir.path(), "true");
    #[cfg(windows)]
    let mut h = {
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        Harness::program(dir.path(), &system.join("cmd.exe"), vec!["/d".into()])
    };
    h.tabs.tabs[0].monitor = Some(Monitor::Agents);
    h.frame(vec![], vec![]);
    let asked = |h: &mut Harness| {
        let error = h.tabs.tabs[0].error.take();
        error.is_some_and(|e| e.contains("shell tab"))
    };
    const NONE: Modifiers = Modifiers::NONE;
    let shift = Modifiers::SHIFT;
    for frame in [
        tap(CTRL, Key::V, None),
        tap(CTRL | shift, Key::V, None),
        tap(shift, Key::Insert, None),
        tap(NONE, Key::Paste, None),
    ] {
        h.frame(frame.clone(), vec![]);
        assert!(asked(&mut h), "{frame:?}");
    }
    h.send(key(Key::V, CTRL, true));
    assert!(asked(&mut h));
    h.send(key(Key::V, CTRL, true));
    assert!(!asked(&mut h), "a held key asked again");
    h.send(key(Key::V, CTRL, false));
    assert!(!asked(&mut h));
    // egui-winit took the press, and only the release is left.
    h.send(key(Key::V, CTRL, false));
    assert_eq!(asked(&mut h), FROM_WINIT);
    // Or it reported the image instead of the press. The release has nothing to add.
    for (k, held) in [(Key::V, CTRL), (Key::Insert, shift), (Key::Paste, NONE)] {
        h.send(Event::ModifiersChanged(held));
        h.send(Event::PasteImage(Arc::default()));
        assert_eq!(asked(&mut h), FROM_WINIT, "{k:?}");
        h.send(Event::PasteImage(Arc::default()));
        assert!(!asked(&mut h), "a held {k:?} asked again");
        h.send(key(k, held, false));
        assert!(!asked(&mut h), "{k:?}");
    }
    // This one only copies.
    h.frame(tap(CTRL | shift, Key::Insert, None), vec![]);
    assert!(!asked(&mut h));
    // An image pasted with another key doesn't hide a later press of V.
    h.send(key(Key::V, CTRL, false));
    assert_eq!(asked(&mut h), FROM_WINIT);
    // Text comes with the key, so nothing else looks at the clipboard.
    h.tabs.tabs[0].monitor = None;
    let text = Reported::Keys(|_| Ok("text".into()));
    h.ctx
        .with_plugin(|s: &mut Shortcuts| *s = Shortcuts::new(text));
    h.frame(tap(CTRL, Key::V, None), vec![]);
    assert!(!h.tabs.status(true).contains("canceled"));
}

/// A held paste key repeats while the image that its press asked for is still being read.
#[test]
fn a_held_paste_key_does_not_cancel_its_own_paste() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let mut h = raw_program(dir.path(), "cat");
    #[cfg(windows)]
    let mut h = {
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        Harness::program(dir.path(), &system.join("cmd.exe"), vec!["/d".into()])
    };
    h.ctx
        .with_plugin(|s: &mut Shortcuts| *s = Shortcuts::new(KEYS));
    let shift = Modifiers::SHIFT;
    for (k, held) in [(Key::V, CTRL), (Key::V, CTRL | shift), (Key::Insert, shift)] {
        h.send(Event::ModifiersChanged(held));
        // The press, without the clipboard it would have read.
        h.ctx.input_mut(|i| i.keys_down.insert(k));
        let reading = h.tabs.tabs[0].clipboard.wait_forever();
        for repeat in [key(k, held, true), Event::PasteImage(Arc::default())] {
            h.tabs.tabs[0].clipboard.key.arrived();
            h.send(repeat.clone());
            assert!(!reading.stopped(), "{repeat:?}");
        }
        h.send(key(k, held, false));
        assert!(!reading.stopped(), "{k:?} let go");
        // Any other key gives it up.
        h.frame(tap(Modifiers::NONE, Key::A, None), vec![]);
        assert!(reading.stopped());
    }
}

/// Text copied to the clipboard by every frame until the status bar reports a clipboard event.
#[cfg(unix)]
fn clipboard_outcome(h: &mut Harness<'_>, mut copied: Vec<String>) -> (Vec<String>, String) {
    let start = Instant::now();
    loop {
        let out = h.frame(vec![], vec![]);
        copied.extend(
            out.platform_output
                .commands
                .into_iter()
                .filter_map(|c| match c {
                    OutputCommand::CopyText(s) => Some(s),
                    _ => None,
                }),
        );
        let status = h.tabs.status(true);
        if ["copied", "Blocked", "Sent", "Denied"]
            .iter()
            .any(|w| status.contains(w))
        {
            return (copied, status);
        }
        assert!(start.elapsed() < pirogue::PATIENCE, "no clipboard event");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A program's clipboard write (OSC 52) reaches the clipboard only after a click the program
/// captured. The program here waits for the click's report before it writes.
#[cfg(unix)]
#[test]
fn program_copies_need_a_click_the_program_received() {
    const WRITE: &str = "printf '\\033]52;c;aGk=\\007'";
    for click in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let wait = if click {
            "dd bs=1 count=1 >/dev/null 2>&1; "
        } else {
            ""
        };
        let script = format!("printf '\\033[?1000h\\033[?1006h'; {wait}{WRITE}");
        let mut h = raw_program(dir.path(), &script);
        h.wait("mouse capture", |t| {
            t.display.mode.contains(TermMode::MOUSE_REPORT_CLICK)
        });
        let mut copied = Vec::new();
        if click {
            let at = pos2(500., 300.);
            for event in [Event::PointerMoved(at), button(at, true), button(at, false)] {
                let out = h.send(event);
                copied.extend(
                    out.platform_output
                        .commands
                        .into_iter()
                        .filter_map(|c| match c {
                            OutputCommand::CopyText(s) => Some(s),
                            _ => None,
                        }),
                );
            }
        }
        let (copied, status) = clipboard_outcome(&mut h, copied);
        if click {
            assert_eq!(copied, ["hi"], "{status}");
            assert_eq!(status, "The program copied 2 characters");
        } else {
            assert!(copied.is_empty(), "{copied:?}");
            assert!(status.starts_with("Blocked a clipboard write"), "{status}");
        }
    }
}

/// A key press counts only while the program fills the screen, as Claude Code does. At a plain
/// prompt the same key press, such as Enter after `cat`, can't let output replace the clipboard.
#[cfg(unix)]
#[test]
fn a_key_press_counts_only_in_a_full_screen_program() {
    for full_screen in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let screen = if full_screen {
            "printf '\\033[?1049h'; "
        } else {
            ""
        };
        let script = format!(
            "{screen}printf ready; dd bs=1 count=1 >/dev/null 2>&1; printf '\\033]52;c;aGk=\\007'"
        );
        let mut h = raw_program(dir.path(), &script);
        h.wait("ready", |t| t.display.text().contains("ready"));
        assert_eq!(
            h.tabs.tabs[0]
                .term
                .display
                .mode
                .contains(TermMode::ALT_SCREEN),
            full_screen
        );
        let out = h.send(Event::Text("x".into()));
        assert!(out.platform_output.commands.is_empty());
        let (copied, status) = clipboard_outcome(&mut h, vec![]);
        if full_screen {
            assert_eq!(copied, ["hi"], "{status}");
        } else {
            assert!(copied.is_empty(), "{copied:?}");
            assert!(status.starts_with("Blocked a clipboard write"), "{status}");
        }
    }
}

/// A clipboard read waits for the user. Allowing it answers with the clipboard text and denying
/// it answers empty. The program prints what it received with ESC and BEL made visible.
#[cfg(unix)]
#[test]
fn a_clipboard_read_is_answered_only_as_the_user_decides() {
    for allow in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let reply = if allow { 12 } else { 8 };
        let script = format!(
            "printf '\\033]52;c;?\\007'; dd bs=1 count={reply} 2>/dev/null | tr '\\033\\007' EB"
        );
        let mut h = raw_program(dir.path(), &script);
        h.tabs.tabs[0].clipboard.source = super::paste::Source(|_| Ok("hi".into()));
        let start = Instant::now();
        while !h.tabs.tabs[0].read_pending() {
            h.frame(vec![], vec![]);
            assert!(start.elapsed() < pirogue::PATIENCE, "no read request");
            std::thread::sleep(Duration::from_millis(20));
        }
        // Nothing is sent before the user answers.
        assert!(!h.tabs.tabs[0].term.display.text().contains("E]52"));
        let ctx = h.ctx.clone();
        if allow {
            h.tabs.tabs[0].allow_read(&ctx);
        } else {
            h.tabs.tabs[0].deny_read();
        }
        let (copied, status) = clipboard_outcome(&mut h, vec![]);
        assert!(copied.is_empty());
        let expected = if allow { "E]52;c;aGk=B" } else { "E]52;c;B" };
        h.wait("the program's answer", |t| {
            t.display.text().contains(expected)
        });
        if allow {
            assert_eq!(
                status,
                "Sent 2 characters from the clipboard to the program"
            );
        } else {
            assert_eq!(status, "Denied the program's clipboard read");
        }
    }
}

/// Dedicated Hogwatch monitor tabs block OSC 52 clipboard writes even after captured clicks.
#[cfg(unix)]
#[test]
fn hogwatch_tab_blocks_osc52_writes() {
    let dir = tempfile::tempdir().unwrap();
    let script = concat!(
        "printf '\\033[?1000h\\033[?1006h'; ",
        "dd bs=1 count=1 >/dev/null 2>&1; ",
        "printf '\\033]52;c;aGk=\\007'",
    );
    let mut h = raw_program(dir.path(), script);
    h.wait("mouse capture", |t| {
        t.display.mode.contains(TermMode::MOUSE_REPORT_CLICK)
    });
    h.tabs.tabs[0].monitor = Some(Monitor::Agents);
    let mut copied = Vec::new();
    let at = pos2(500., 300.);
    for event in [Event::PointerMoved(at), button(at, true), button(at, false)] {
        let out = h.send(event);
        copied.extend(
            out.platform_output
                .commands
                .into_iter()
                .filter_map(|c| match c {
                    OutputCommand::CopyText(s) => Some(s),
                    _ => None,
                }),
        );
    }
    let (copied, status) = clipboard_outcome(&mut h, copied);
    assert!(copied.is_empty(), "{copied:?}");
    assert_eq!(status, "Blocked a clipboard write in a Hogwatch tab");
}

/// When OSC 52 is disabled (--no-osc52), neither clipboard writes nor reads reach the UI.
#[cfg(unix)]
#[test]
fn osc52_disabled_blocks_clipboard_writes_and_reads() {
    let dir = tempfile::tempdir().unwrap();
    let script = concat!(
        "stty raw -echo; printf '\\033[?1049hready'; ",
        "dd bs=1 count=1 >/dev/null 2>&1; ",
        "printf '\\033]52;c;aGk=\\007\\033]52;c;?\\007done'; sleep 30",
    );
    let mut h = Harness::program_with_osc52(
        dir.path(),
        Path::new("/bin/sh"),
        vec!["-c".into(), script.into()],
        false,
    );
    h.wait("ready", |t| t.display.text().contains("ready"));
    let mut copied = Vec::new();
    let out = h.send(Event::Text("x".into()));
    copied.extend(
        out.platform_output
            .commands
            .into_iter()
            .filter_map(|c| match c {
                OutputCommand::CopyText(s) => Some(s),
                _ => None,
            }),
    );
    let start = Instant::now();
    while !h.tabs.tabs[0].term.display.text().contains("done") {
        let out = h.frame(vec![], vec![]);
        copied.extend(
            out.platform_output
                .commands
                .into_iter()
                .filter_map(|c| match c {
                    OutputCommand::CopyText(s) => Some(s),
                    _ => None,
                }),
        );
        assert!(start.elapsed() < pirogue::PATIENCE, "waiting for done");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(copied.is_empty(), "{copied:?}");
    assert!(!h.tabs.tabs[0].read_pending());
    assert!(h.tabs.tabs[0].clipboard.status().is_none());
}

/// An expired clipboard read answers empty so waiting programs do not hang.
#[cfg(unix)]
#[test]
fn expired_clipboard_read_answers_empty() {
    let dir = tempfile::tempdir().unwrap();
    let script = "printf '\\033]52;c;?\\007'; dd bs=1 count=8 2>/dev/null | tr '\\033\\007' EB";
    let mut h = raw_program(dir.path(), script);
    let start = Instant::now();
    while !h.tabs.tabs[0].read_pending() {
        h.frame(vec![], vec![]);
        assert!(start.elapsed() < pirogue::PATIENCE, "no read request");
        std::thread::sleep(Duration::from_millis(20));
    }
    h.tabs.tabs[0].expire_read();
    h.frame(vec![], vec![]);
    assert!(!h.tabs.tabs[0].read_pending());
    assert!(h.tabs.status(true).contains("expired"));
    h.wait("empty reply", |t| t.display.text().contains("E]52;c;B"));
}

#[test]
fn tabs_remember_and_restore_osc52_preference() {
    let ctx = Context::default();
    let mut tabs = Tabs::new_in(&ctx, Profile::Piro, ctx.viewport_id(), true);
    let mut saved = crate::ui::saved::Saved::default();
    tabs.remember(&mut saved);
    assert_eq!(saved.flag("terminal.osc52"), Some(true));

    saved.set_flag("terminal.osc52", false);
    tabs.restore(&saved);
    assert!(!tabs.osc52);
    tabs.remember(&mut saved);
    assert_eq!(saved.flag("terminal.osc52"), Some(false));

    // Explicit --no-osc52 (false) is never re-enabled by a saved true preference.
    let mut disabled = Tabs::new_in(&ctx, Profile::Piro, ctx.viewport_id(), false);
    saved.set_flag("terminal.osc52", true);
    disabled.restore(&saved);
    assert!(!disabled.osc52);
}

pub(super) fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

pub(super) fn enter() -> Event {
    Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

#[test]
#[ignore = "requires an absolute PIROGUE_TEST_CLI path to a trusted piro executable"]
fn desktop_pty_interactions() {
    let dir = tempfile::tempdir().unwrap();
    let name = "notes 'one' & two.txt";
    let path = dir.path().join(name);
    let lines = (0..84).map(|i| format!("sample {i}\n")).collect::<String>();
    std::fs::write(&path, lines + "copy-target\n").unwrap();
    let mut h = Harness::new(dir.path());
    h.wait("prompt", |t| t.display.text().contains(" >"));
    h.send(Event::Paste("cat ".into()));
    h.frame(vec![], vec![Dropped(path.clone())]);
    // Dropping a path inserts a quoted argument without pressing Enter.
    h.wait("dropped path", |t| unwrapped(t).contains("two.txt"));
    assert!(!h.tabs.tabs[0].term.display.text().contains("copy-target"));
    h.send(enter());
    // The Windows console hides the cursor while it repaints, and the IME area below needs one.
    let out = h.wait("file contents", |t| {
        t.display.text().lines().any(|s| s.trim() == "copy-target")
            && t.display.text().contains(" >")
            && t.display.cursor.is_some()
    });

    let ime = out.platform_output.ime.unwrap();
    let display = &h.tabs.tabs[0].term.display;
    let row = display
        .text()
        .lines()
        .position(|s| s.trim() == "copy-target")
        .unwrap();
    let top = ime.rect.min;
    let cell = ime.cursor_rect.size();
    let a = top + vec2(0.1 * cell.x, (row as f32 + 0.5) * cell.y);
    let b = a + vec2(10.8 * cell.x, 0.);
    h.send(Event::PointerMoved(a));
    h.send(button(a, true));
    h.send(Event::PointerMoved(b));
    h.send(button(b, false));
    let out = h.send(Event::Copy);
    assert!(
        out.platform_output
            .commands
            .iter()
            .any(|cmd| matches!(cmd, OutputCommand::CopyText(s) if s == "copy-target"))
    );
    // egui reports Ctrl+Shift+C as a plain key, not a copy. It still copies
    // and never reaches the program as an interrupt.
    for (point, pressed) in [(a, true), (b, false)] {
        h.send(Event::PointerMoved(point));
        h.send(button(point, pressed));
    }
    let copy = Modifiers {
        ctrl: !cfg!(target_os = "macos"),
        mac_cmd: cfg!(target_os = "macos"),
        command: true,
        shift: true,
        ..Modifiers::NONE
    };
    let out = h.frame(tap(copy, Key::C, None), vec![]);
    assert!(
        out.platform_output
            .commands
            .iter()
            .any(|cmd| matches!(cmd, OutputCommand::CopyText(s) if s == "copy-target"))
    );

    // With nothing selected they do nothing at all. Ctrl+C still interrupts,
    // which drops the line being typed.
    h.send(Event::Text("keep".into()));
    h.frame(tap(copy, Key::C, None), vec![]);
    h.frame(tap(CTRL, Key::Insert, None), vec![]);
    h.send(Event::Text("ing".into()));
    h.wait("the line being typed", |t| {
        t.display.text().trim_end().ends_with("> keeping")
    });
    h.frame(interrupt(), vec![]);
    h.wait("a new prompt", |t| {
        t.display.text().trim_end().ends_with('>')
    });

    // Ctrl+click (Cmd+click on a Mac) on a web address asks the platform to open it,
    // without the closing period, and starts no selection.
    h.send(Event::Text("echo https://example.com/docs.".into()));
    h.send(enter());
    // The screen is full, so the next prompt scrolls it by a row. Wait for that
    // prompt before measuring, so the click and the wheel below see a still screen.
    let printed = |t: &Terminal| {
        let text = t.display.text();
        let lines: Vec<&str> = text.lines().collect();
        lines
            .iter()
            .position(|s| s.trim() == "https://example.com/docs.")
            .filter(|&i| lines.get(i + 1).is_some_and(|next| next.contains(" >")))
            .filter(|_| t.display.cursor.is_some())
    };
    h.wait("web address and the next prompt", |t| printed(t).is_some());
    let row = printed(&h.tabs.tabs[0].term).unwrap();
    let at = top + vec2(4.5 * cell.x, (row as f32 + 0.5) * cell.y);
    let opener = Modifiers {
        ctrl: !cfg!(target_os = "macos"),
        mac_cmd: cfg!(target_os = "macos"),
        command: true,
        ..Modifiers::NONE
    };
    h.send(Event::PointerMoved(at));
    let mut opened = Vec::new();
    for pressed in [true, false] {
        let out = h.send(Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: opener,
        });
        opened.extend(
            out.platform_output
                .commands
                .into_iter()
                .filter_map(|c| match c {
                    OutputCommand::OpenUrl(open) => Some(open.url),
                    _ => None,
                }),
        );
    }
    assert_eq!(opened, ["https://example.com/docs"]);
    assert!(!h.tabs.tabs[0].term.has_selection());

    h.send(Event::MouseWheel {
        unit: MouseWheelUnit::Line,
        delta: vec2(0., 2.),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    });
    h.wait("wheel scroll", |t| t.display.offset == 6);
    h.size = vec2(560., 420.);
    h.wait("resize", |t| t.size().cols < 70 && t.size().rows < 22);
    h.send(Event::Paste("echo draft\nsecond".into()));
    let tab = &mut h.tabs.tabs[0];
    let review = tab.review.take().unwrap();
    assert_eq!(review.paste.text(), "echo draft\nsecond");
    assert_eq!(review.preview, "echo draft↵\nsecond");
    assert!(!tab.term.display.text().contains("draft"));
    tab.monitor = Some(Monitor::Agents);
    h.send(Event::Paste("blocked".into()));
    assert!(h.tabs.tabs[0].error.take().unwrap().contains("shell tab"));
    h.frame(vec![], vec![Dropped(path)]);
    assert!(h.tabs.tabs[0].error.take().unwrap().contains("shell tab"));
    h.tabs.tabs[0].monitor = None;
    h.send(Event::Text("exit".into()));
    h.send(enter());
    h.wait("shell exit", Terminal::exited);
}

/// The composer keeps keys from the program, inserts without pressing Enter
/// and returns focus to the terminal.
#[test]
#[ignore = "requires an absolute PIROGUE_TEST_CLI path to a trusted piro executable"]
fn desktop_pty_compose() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::new(dir.path());
    h.wait("prompt", |t| t.display.text().contains(" >"));
    // Ctrl (Cmd on a Mac) as the platform reports it, with or without Shift.
    let command = |shift| Modifiers {
        ctrl: !cfg!(target_os = "macos"),
        mac_cmd: cfg!(target_os = "macos"),
        command: true,
        shift,
        ..Modifiers::NONE
    };
    let press = |modifiers, pressed| Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers,
    };
    let key = |modifiers| press(modifiers, true);
    h.send(key(command(true)));
    assert!(
        h.tabs.tabs[0].composer.open,
        "the shortcut opens the composer"
    );
    // Until Enter comes up, egui reports it again as a repeat, which never inserts.
    h.send(press(command(true), false));
    assert!(h.tabs.modal(), "terminal keys stop while composing");
    for _ in 0..3 {
        h.send(Event::PointerMoved(Pos2::new(5., 5.)));
    }
    h.send(Event::Text("echo composed''-text".into()));
    // Typing went to the editor, not the program.
    assert_eq!(h.tabs.tabs[0].composer.text, "echo composed''-text");
    assert!(!h.tabs.tabs[0].term.display.text().contains("composed"));
    h.send(key(command(false)));
    assert!(!h.tabs.tabs[0].composer.open);
    h.wait("inserted text", |t| {
        t.display.text().contains("echo composed''-text")
    });
    // Ctrl+Enter is still held: egui reports its auto-repeat, which must not
    // reach the program as Enter, with or without Ctrl, until it comes up.
    h.send(key(command(false)));
    h.send(key(Modifiers::NONE));
    h.send(press(Modifiers::NONE, false));
    // Inserting never presses Enter, and the draft went to the program once:
    // text typed now, with focus back in the terminal, ends the same line.
    // The shell reads input in order, so an Enter sent before it would have
    // run the command and put this text on a new prompt.
    h.send(Event::Text(" marker".into()));
    h.wait("the draft and the marker on one input line", |t| {
        t.display
            .text()
            .lines()
            .any(|l| l.trim_end().ends_with(" > echo composed''-text marker"))
    });
    h.send(enter());
    h.wait("command output", |t| {
        t.display
            .text()
            .lines()
            .any(|l| l.trim() == "composed-text marker")
    });
    // A tab whose program ended closes on restart, so its unsent draft
    // holds the restart until the user keeps or drops it.
    #[cfg(windows)]
    {
        assert_eq!(h.tabs.hold_reason(), None);
        h.send(Event::Text("exit".into()));
        h.send(enter());
        h.wait("shell exit", Terminal::exited);
        h.tabs.tabs[0].composer.text = "unsent".into();
        let why = h.tabs.hold_reason().expect("the draft holds the restart");
        assert!(why.contains("unsent draft"), "{why}");
    }
}

/// Use an owned fixture and real PTY. The system clipboard is never touched.
#[test]
#[ignore = "requires an absolute PIROGUE_TEST_CLI path to a trusted piro executable"]
fn desktop_pty_image() {
    use pirogue::terminal::clipboard::{Paste, Screenshot};
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::new(dir.path());
    h.wait("prompt", |term| term.display.text().contains(" >"));
    let temp = tempfile::Builder::new()
        .prefix("clip 'safe' & ")
        .suffix(".png")
        .tempfile_in(dir.path())
        .unwrap()
        .into_temp_path();
    let pixels = image::RgbaImage::from_pixel(3, 2, image::Rgba([14, 55, 47, 255]));
    pixels.save(&temp).unwrap();
    let path = temp.to_path_buf();
    let word = format!("{} ", input::path_word(Profile::Piro, &path).unwrap());
    let new_file = || Screenshot {
        file: tempfile::NamedTempFile::new_in(dir.path())
            .unwrap()
            .into_temp_path(),
        dimensions: (3, 2),
        thumbnail: pixels.clone(),
        bytes: 100,
    };
    let blocked = new_file();
    let rejected = blocked.file.to_path_buf();
    let tab = &mut h.tabs.tabs[0];
    tab.monitor = Some(Monitor::Agents);
    tab.deliver(
        &h.ctx,
        Ok(Paste::Path {
            word: word.clone(),
            shot: blocked,
        }),
    );
    assert!(!rejected.exists());
    tab.monitor = None;
    let unfocused = new_file();
    let refused = unfocused.file.to_path_buf();
    tab.focus(false);
    tab.deliver(
        &h.ctx,
        Ok(Paste::Path {
            word: word.clone(),
            shot: unfocused,
        }),
    );
    assert!(!refused.exists());
    tab.focus(true);
    tab.deliver(
        &h.ctx,
        Ok(Paste::Path {
            word,
            shot: Screenshot {
                file: temp,
                dimensions: (3, 2),
                thumbnail: pixels,
                bytes: 100,
            },
        }),
    );
    h.wait("quoted PNG argument", |term| {
        unwrapped(term).contains(".png'")
    });
    assert!(path.exists());
    let terminal = unwrapped(&h.tabs.tabs[0].term);
    assert!(terminal.contains("''safe''"));
    assert!(!terminal.contains("No executable"));
    let preview = pos2(105., 74.);
    h.send(Event::PointerMoved(preview));
    h.send(button(preview, true));
    h.send(button(preview, false));
    assert_eq!(h.tabs.take_preview(), Some(path.clone()));
    assert_eq!(h.tabs.take_preview(), None);
    h.size = vec2(560., 420.);
    h.frame(vec![], vec![]);
    assert!(path.exists());
    h.tabs.close(1);
    assert!(!path.exists());
}

#[test]
#[ignore = "requires an absolute PIROGUE_TEST_CLI path to a trusted piro executable"]
fn desktop_pty_moves_the_live_session_and_rejects_a_busy_target() {
    let temp = tempfile::tempdir().unwrap();
    let mut from = Harness::new(temp.path());
    let mut to = Harness::new(temp.path());
    from.wait("source", |t| t.display.text().contains(" >"));
    to.wait("destination", |t| t.display.text().contains(" >"));
    let dest_pid = to.tabs.tabs[0].term.child_pid().unwrap();
    let id = from.tabs.active;
    from.tabs.tabs[0].color = Some([30, 90, 150]);
    from.send(Event::Text("echo earlier".into()));
    from.send(enter());
    from.wait("before transfer", |t| {
        t.display.text().lines().any(|s| s.trim() == "earlier")
    });
    let source = &from.tabs.tabs[0].term;
    let pid = source.child_pid().unwrap();
    let session = source.session().to_owned();

    to.tabs.edit_tab(to.tabs.active);
    assert!(!from.tabs.transfer(id, &mut to.tabs, 0));
    assert!(from.tabs.owns(&session));
    to.tabs.editor = None;
    assert!(from.tabs.transfer(id, &mut to.tabs, 0));
    assert!(from.tabs.tabs.is_empty());
    drop(from);
    assert_eq!(to.tabs.tabs.len(), 2);
    assert_eq!(to.tabs.tabs[0].id, to.tabs.active);
    assert_eq!(to.tabs.tabs[0].color, Some([30, 90, 150]));
    assert_eq!(to.tabs.tabs[0].term.child_pid(), Some(pid));
    assert_eq!(to.tabs.tabs[1].term.child_pid(), Some(dest_pid));
    assert!(to.tabs.owns(&session));
    to.send(Event::Text("echo later".into()));
    to.send(enter());
    to.wait("after transfer", |t| {
        let s = t.display.text();
        ["earlier", "later"]
            .iter()
            .all(|&msg| s.lines().any(|l| l.trim() == msg))
    });
}

/// Ctrl+click (Cmd+click on a Mac) on a path in program output opens it, resolved against
/// the shell's current folder (read from the process), not just the tab's start. A Mac
/// reads no other process's folder, so there paths resolve against the tab's own.
#[test]
#[ignore = "requires an absolute PIROGUE_TEST_CLI path to a trusted piro executable"]
fn desktop_pty_links() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("renders")).unwrap();
    std::fs::write(dir.path().join("renders/hull.md"), "# hull").unwrap();
    std::fs::create_dir_all(dir.path().join("sub")).unwrap();
    std::fs::write(dir.path().join("sub/inner.md"), "# inner").unwrap();
    let follows_shell = cfg!(any(
        all(windows, target_pointer_width = "64"),
        target_os = "linux"
    ));
    let (command, inner_word) = if follows_shell {
        (
            "cd sub && echo Update(../renders/hull.md:7) inner.md plain",
            "inner.md",
        )
    } else {
        (
            "echo Update(renders/hull.md:7) sub/inner.md plain",
            "sub/inner.md",
        )
    };
    let opener = Modifiers {
        ctrl: !cfg!(target_os = "macos"),
        mac_cmd: cfg!(target_os = "macos"),
        command: true,
        ..Modifiers::NONE
    };
    let mut h = Harness::new(dir.path());
    h.wait("prompt", |t| t.display.text().contains(" >"));
    h.send(Event::Paste(command.into()));
    h.send(enter());
    // A frame reports the terminal's area only while the cursor is shown, and
    // the shell hides it while it repaints. `wait` checks the display that
    // its frame drew, so both hold in the frame it returns.
    let out = h.wait("echo and a shown cursor", |t| {
        t.display.cursor.is_some()
            && t.display
                .text()
                .lines()
                .any(|s| s.trim().starts_with("Update(") && s.contains("hull.md:7)"))
    });
    let ime = out
        .platform_output
        .ime
        .expect("a focused terminal reports its area");
    let (top, cell) = (ime.rect.min, ime.cursor_rect.size());
    let text = h.tabs.tabs[0].term.display.text();
    let (row, line) = text
        .lines()
        .enumerate()
        .find(|(_, s)| s.trim().starts_with("Update("))
        .unwrap();
    let at = |word: &str| {
        let col = line.find(word).unwrap() + 1;
        top + vec2((col as f32 + 0.5) * cell.x, (row as f32 + 0.5) * cell.y)
    };
    // Hover until the lookup for that cell has answered, link or not, so a
    // missing link means "no link" rather than "not looked up yet".
    let hover = |h: &mut Harness, pos: Pos2| {
        let col = ((pos.x - top.x) / cell.x) as usize;
        let start = Instant::now();
        loop {
            h.send(Event::PointerMoved(pos));
            let links = &h.tabs.tabs[0].links;
            if links.at(row, col).is_some() || links.answered() {
                return;
            }
            assert!(
                start.elapsed() < pirogue::PATIENCE,
                "the link lookup did not answer"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let ctrl_click = |h: &mut Harness, pos: Pos2| {
        hover(h, pos);
        for pressed in [true, false] {
            h.send(Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: opener,
            });
        }
        h.tabs.take_open()
    };
    // Hovering underlines the resolved path at its row.
    let pos = at("renders");
    hover(&mut h, pos);
    let underline = top.y + (row as f32 + 1.) * cell.y - 1.5;
    let frame = h.send(Event::PointerMoved(pos));
    assert!(frame.shapes.iter().any(|s| matches!(
        &s.shape,
        egui::Shape::LineSegment { points, .. }
            if (points[0].y - underline).abs() < 0.6 && points[1].x - points[0].x > cell.x * 10.
    )));
    let hull = ctrl_click(&mut h, at("renders")).expect("relative path from the shell's folder");
    assert_eq!(
        hull.path,
        std::fs::canonicalize(dir.path().join("renders/hull.md")).unwrap()
    );
    assert_eq!((hull.line, hull.folder), (Some(7), false));
    // inner.md exists only in `sub`, where the shell is now; the tab started in `dir`.
    let inner = ctrl_click(&mut h, at(inner_word)).expect("bare name in the shell's folder");
    assert_eq!(
        inner.path,
        std::fs::canonicalize(dir.path().join("sub/inner.md")).unwrap()
    );
    assert_eq!(ctrl_click(&mut h, at("plain")), None);
    // A plain click on a link selects text as before and opens nothing.
    let pos = at(inner_word);
    h.send(Event::PointerMoved(pos));
    h.send(button(pos, true));
    h.send(button(pos, false));
    assert_eq!(h.tabs.take_open(), None);
}
