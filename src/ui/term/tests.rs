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
        self.frame_focused(true, events, dropped)
    }

    fn frame_focused(
        &mut self,
        focused: bool,
        events: Vec<Event>,
        dropped: Vec<Dropped>,
    ) -> FullOutput {
        crate::ui::style::headless(
            &self.ctx,
            RawInput {
                focused,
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
const KEYS: Reported = Reported::Keys(|_, _| Err(std::io::Error::other("no text")));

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
    let text = Reported::Keys(|_, _| Ok("text".into()));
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

/// File pastes and drops share dialect quoting and worker-side recipient
/// verification, including unfocused Explorer drops, focus-loss invalidation,
/// same-frame typing cancellation, a real nested child transition with the
/// production verifier, and terminal exit while a review is open.
#[cfg(windows)]
#[test]
fn copied_files_and_drops_verify_recipient_and_review_eligibility() {
    use pirogue::terminal::{Recipient, clipboard::Paste};
    let dir = tempfile::tempdir().unwrap();
    let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
    let mut h = Harness::program(dir.path(), &system.join("cmd.exe"), vec!["/d".into()]);
    h.wait("prompt", |t| t.display.text().contains('>'));
    let pid = h.tabs.tabs[0].term.child_pid();
    let expected = Recipient::current(pid).unwrap();
    assert!(expected.matches_current(pid));

    // Dropping a drive root and path onto an unfocused window runs through the
    // shared worker and applies Cmd quoting ("C:\.").
    h.frame_focused(
        false,
        vec![],
        vec![
            Dropped(PathBuf::from(r"C:\")),
            Dropped(PathBuf::from(r"D:\drop-ok")),
        ],
    );
    let start = Instant::now();
    loop {
        h.frame_focused(false, vec![], vec![]);
        let s = unwrapped(&h.tabs.tabs[0].term);
        if s.contains(r#""C:\.""#) && s.contains(r#""D:\drop-ok""#) {
            break;
        }
        assert!(start.elapsed() < pirogue::PATIENCE, "unfocused drop failed");
        std::thread::sleep(Duration::from_millis(20));
    }

    // Losing window focus via RawInput invalidates an already-focused review.
    h.frame(vec![], vec![]);
    let big_unfocused = format!("{}\"C:\\unfocused-blocked\" ", "x".repeat(4090));
    h.tabs.tabs[0].deliver(
        &h.ctx,
        Ok(Paste::Files {
            paste: input::prepare_paste(&big_unfocused).unwrap(),
            expected: expected.clone(),
        }),
    );
    assert!(h.tabs.tabs[0].review.is_some());
    h.frame_focused(false, vec![], vec![]);
    assert!(h.tabs.tabs[0].review.is_none());
    assert_eq!(
        h.tabs.tabs[0].error.as_deref(),
        Some("Paste canceled when the window lost focus.")
    );
    assert!(h.tabs.tabs[0].clipboard.confirm.is_none());
    h.frame(vec![], vec![]);

    // Ordering 1 (cancellation wins): an in-flight verified send canceled by
    // same-frame Enter drops its PasteGuard before the worker reaches send_if_current,
    // reports cancellation, and never writes to the PTY.
    h.tabs.tabs[0].error = None;
    let (release, done) = h.tabs.tabs[0].blocking_send(b"\"C:\\same-frame-blocked\" ".to_vec());
    h.send(enter());
    assert!(h.tabs.tabs[0].clipboard.confirm.is_none());
    assert_eq!(
        h.tabs.tabs[0].clipboard.status(),
        Some("Paste canceled by new input")
    );
    let _ = release.send(());
    let _ = done.recv_timeout(pirogue::PATIENCE);
    h.send(Event::Text("echo AFTER-CANCEL".into()));
    h.send(enter());
    h.wait("marker after canceled send", |t| {
        t.display.text().contains("AFTER-CANCEL")
    });
    assert!(!unwrapped(&h.tabs.tabs[0].term).contains("same-frame-blocked"));

    // Ordering 2 (enqueue wins): when the worker finishes send_if_current BEFORE
    // the next frame arrives with Enter, cancel() observes AlreadySent under the
    // generation lock and does NOT falsely claim "Paste canceled by new input".
    h.tabs.tabs[0].error = None;
    let (release, done) = h.tabs.tabs[0].blocking_send(b"echo ENQUEUE-WON".to_vec());
    let _ = release.send(());
    done.recv_timeout(pirogue::PATIENCE)
        .expect("worker did not finish send_if_current");
    h.send(enter());
    assert!(h.tabs.tabs[0].clipboard.confirm.is_none());
    assert_ne!(
        h.tabs.tabs[0].clipboard.status(),
        Some("Paste canceled by new input")
    );
    h.wait("enqueued paste executed by enter", |t| {
        t.display.text().contains("ENQUEUE-WON")
    });

    // Canceling an in-flight paste/drop worker records the reason instead of failing silently.
    h.tabs.tabs[0].error = None;
    let _holding = h.tabs.tabs[0].clipboard.wait_forever();
    h.tabs.hidden();
    assert_eq!(
        h.tabs.tabs[0].error.as_deref(),
        Some("Paste canceled when the window was hidden.")
    );
    h.frame(vec![], vec![]);

    // Start a real nested child cmd.exe so the foreground recipient changes, then
    // confirm a review bound to the outer cmd.exe with the production verifier.
    h.tabs.tabs[0].error = None;
    h.frame(interrupt(), vec![]);
    h.send(Event::Text("cmd /d /k echo NESTED-READY".into()));
    h.send(enter());
    h.wait("nested cmd.exe output", |t| {
        t.display.text().contains("NESTED-READY")
    });
    let start = Instant::now();
    while expected.matches_current(pid) {
        h.frame(vec![], vec![]);
        assert!(
            start.elapsed() < pirogue::PATIENCE,
            "nested cmd.exe child did not appear"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let big_changed = format!("{}\"C:\\changed-blocked\" ", "y".repeat(4090));
    h.tabs.tabs[0].deliver(
        &h.ctx,
        Ok(Paste::Files {
            paste: input::prepare_paste(&big_changed).unwrap(),
            expected: expected.clone(),
        }),
    );
    assert!(h.tabs.tabs[0].review.is_some());
    // Uses the default production verifier on the background worker.
    h.tabs.tabs[0].confirm_review(&h.ctx, true, true);
    let start = Instant::now();
    while h.tabs.tabs[0].error.is_none() {
        h.frame(vec![], vec![]);
        assert!(
            start.elapsed() < pirogue::PATIENCE,
            "background recipient check did not report the program change"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        h.tabs.tabs[0].error.as_deref(),
        Some("The active program changed. Paste again.")
    );
    assert!(!unwrapped(&h.tabs.tabs[0].term).contains("changed-blocked"));

    // Exit the nested child so the outer cmd.exe is active again.
    h.tabs.tabs[0].error = None;
    h.send(Event::Text("exit".into()));
    h.send(enter());
    let start = Instant::now();
    while !expected.matches_current(pid) {
        h.frame(vec![], vec![]);
        assert!(
            start.elapsed() < pirogue::PATIENCE,
            "outer cmd.exe did not become active again"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    // Queue a ready short file-paste job while outer cmd.exe is active, then
    // change the real child process BEFORE polling it. The off-UI-thread send
    // worker must re-verify adjacent to PTY enqueue and reject it.
    h.tabs.tabs[0].error = None;
    h.tabs.tabs[0].clipboard.ready_job(
        Paste::Files {
            paste: input::prepare_paste("\"C:\\late-short-blocked\" ").unwrap(),
            expected: expected.clone(),
        },
        false,
    );
    h.tabs.tabs[0]
        .term
        .type_bytes(b"cmd /d /k echo LATE-CHANGE\r".to_vec());
    let start = Instant::now();
    while expected.matches_current(pid) {
        assert!(
            start.elapsed() < pirogue::PATIENCE,
            "nested cmd.exe did not start before polling ready results"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let start = Instant::now();
    while h.tabs.tabs[0].error.is_none() {
        h.frame(vec![], vec![]);
        assert!(
            start.elapsed() < pirogue::PATIENCE,
            "off-UI-thread send worker did not reject changed child"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        h.tabs.tabs[0].error.as_deref(),
        Some("The active program changed. Paste again.")
    );
    assert!(!h.tabs.tabs[0].clipboard.busy());

    h.wait("late-change child visible", |t| {
        t.display.text().contains("LATE-CHANGE")
    });
    assert!(!unwrapped(&h.tabs.tabs[0].term).contains("late-short-blocked"));

    // Exit the nested child so the outer cmd.exe is active again, then confirm a
    // >4 KiB review bound to the outer cmd.exe with the production verifier.
    h.tabs.tabs[0].error = None;
    h.send(Event::Text("exit".into()));
    h.send(enter());
    let start = Instant::now();
    while !expected.matches_current(pid) {
        h.frame(vec![], vec![]);
        assert!(
            start.elapsed() < pirogue::PATIENCE,
            "outer cmd.exe did not become active again"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let big_ok = format!("{}\"C:\\review-ok\" ", "z".repeat(4090));
    assert!(big_ok.len() > 4096);
    h.tabs.tabs[0].deliver(
        &h.ctx,
        Ok(Paste::Files {
            paste: input::prepare_paste(&big_ok).unwrap(),
            expected: expected.clone(),
        }),
    );
    assert_eq!(
        h.tabs.tabs[0]
            .review
            .as_ref()
            .and_then(|r| r.expected.as_ref()),
        Some(&expected)
    );
    h.tabs.tabs[0].confirm_review(&h.ctx, true, true);
    assert!(h.tabs.tabs[0].review.is_none());
    h.wait("reviewed file paste via production verifier", |t| {
        unwrapped(t).contains("review-ok")
    });
    assert!(!unwrapped(&h.tabs.tabs[0].term).contains("unfocused-blocked"));

    // Open a review while the terminal is still alive, then let the shell exit;
    // the open review is dismissed with an exit error instead of dropping silently.
    h.tabs.tabs[0].error = None;
    h.frame(interrupt(), vec![]);
    let big_exit = format!("{}\"C:\\exit-blocked\" ", "w".repeat(4090));
    h.tabs.tabs[0].deliver(
        &h.ctx,
        Ok(Paste::Files {
            paste: input::prepare_paste(&big_exit).unwrap(),
            expected,
        }),
    );
    assert!(h.tabs.tabs[0].review.is_some());
    assert!(!h.tabs.tabs[0].term.exited());
    h.tabs.tabs[0].term.type_bytes(b"exit\r".to_vec());
    h.wait("cmd exit while review open", Terminal::exited);
    // The PTY reader thread can flip `exited()` after `Tabs::confirm` ran on the waiting frame.
    h.frame(vec![], vec![]);
    assert!(h.tabs.tabs[0].review.is_none());
    assert_eq!(
        h.tabs.tabs[0].error.as_deref(),
        Some("The terminal exited before the paste was sent.")
    );
}

/// Because `interact` runs against the refreshed terminal mode and actual surface
/// before `poll_paste`, a reportable pointer move or captured click in the same
/// frame cancels a ready paste before any send worker can start, while clicks
/// outside the pane and zero-step fractional wheel deltas leave pending pastes intact.
#[test]
fn mouse_motion_and_click_cancel_ready_paste_before_delivery() {
    use pirogue::terminal::{Recipient, clipboard::Paste};
    let dir = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    let mut h = {
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        Harness::program(
            dir.path(),
            &system.join(r"WindowsPowerShell\v1.0\powershell.exe"),
            vec![
                "-NoProfile".into(),
                "-Command".into(),
                concat!(
                    "$k = Add-Type -Name K32 -Namespace T -PassThru -MemberDefinition ",
                    "'[DllImport(\"kernel32.dll\")] public static extern IntPtr GetStdHandle(int n); ",
                    "[DllImport(\"kernel32.dll\")] public static extern bool SetConsoleMode(IntPtr h, uint m);'; ",
                    "$k::SetConsoleMode($k::GetStdHandle(-10), 0x0290) | Out-Null; ",
                    "[Console]::Write([char]27+'[?1003h'+[char]27+'[?1006hREADY'); ",
                    "[Console]::In.ReadLine() | Out-Null"
                )
                .into(),
            ],
        )
    };
    #[cfg(unix)]
    let mut h = raw_program(
        dir.path(),
        "printf '\\033[?1003h\\033[?1006hREADY\\r\\n'; cat",
    );
    h.wait("mouse motion child ready", |t| {
        t.display.text().contains("READY")
    });
    assert!(
        h.tabs.tabs[0]
            .term
            .display
            .mode
            .contains(TermMode::MOUSE_MOTION),
        "mode={:?} text={:?}",
        h.tabs.tabs[0].term.display.mode,
        h.tabs.tabs[0].term.display.text()
    );
    let expected = Recipient::current(h.tabs.tabs[0].term.child_pid()).unwrap();

    // Establish hover inside the terminal pane.
    h.send(Event::PointerMoved(pos2(200., 200.)));

    // Queue a ready short file paste, then deliver a same-frame reportable pointer
    // move to a new cell: `interact` must cancel it before `poll_paste` starts a send.
    h.tabs.tabs[0].clipboard.ready_job(
        Paste::Files {
            paste: input::prepare_paste("\"C:\\motion-blocked\" ").unwrap(),
            expected,
        },
        true,
    );
    h.send(Event::PointerMoved(pos2(360., 260.)));
    assert!(!h.tabs.tabs[0].clipboard.busy());
    assert_eq!(
        h.tabs.tabs[0].clipboard.status(),
        Some("Paste canceled by new input")
    );

    // Captured click inside the terminal cancels an in-flight verified send.
    let (release, done) = h.tabs.tabs[0].blocking_send(b"\"C:\\mouse-canceled\" ".to_vec());
    h.send(button(pos2(360., 260.), true));
    assert!(h.tabs.tabs[0].clipboard.confirm.is_none());
    assert_eq!(
        h.tabs.tabs[0].clipboard.status(),
        Some("Paste canceled by new input")
    );
    let _ = release.send(());
    let _ = done.recv_timeout(pirogue::PATIENCE);
    h.send(button(pos2(360., 260.), false));

    // Click outside the terminal pane (toolbar area) does NOT cancel a pending
    // verified send.
    let (release, done) = h.tabs.tabs[0].blocking_send(b"".to_vec());
    h.send(button(pos2(5., 5.), true));
    h.send(button(pos2(5., 5.), false));
    assert!(h.tabs.tabs[0].clipboard.confirm.is_some());
    let _ = release.send(());
    let _ = done.recv_timeout(pirogue::PATIENCE);
    h.frame(vec![], vec![]);

    // Re-establish hover inside the terminal pane before arming a fresh pending
    // send so the wheel handler actually runs: a sub-cell fractional delta
    // (`step == 0`) leaves the send intact, while a reportable wheel tick
    // cancels it.
    h.send(Event::PointerMoved(pos2(200., 200.)));
    let (release, done) = h.tabs.tabs[0].blocking_send(b"\"C:\\wheel-canceled\" ".to_vec());
    h.send(Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: vec2(0., 0.01),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    });
    assert!(h.tabs.tabs[0].clipboard.confirm.is_some());
    h.send(Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: vec2(0., 100.),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    });
    assert!(h.tabs.tabs[0].clipboard.confirm.is_none());
    assert_eq!(
        h.tabs.tabs[0].clipboard.status(),
        Some("Paste canceled by new input")
    );
    let _ = release.send(());
    let _ = done.recv_timeout(pirogue::PATIENCE);
    h.frame(vec![], vec![]);

    let s = unwrapped(&h.tabs.tabs[0].term);
    assert!(
        !s.contains("motion-blocked")
            && !s.contains("mouse-canceled")
            && !s.contains("wheel-canceled")
    );
}

fn find_shape_text(shapes: &[egui::Shape], label: &str) -> Option<Pos2> {
    for shape in shapes {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                return Some(text.visual_bounding_rect().center());
            }
            egui::Shape::Vec(nested) => {
                if let Some(pos) = find_shape_text(nested, label) {
                    return Some(pos);
                }
            }
            _ => {}
        }
    }
    None
}

fn find_label(output: &egui::FullOutput, label: &str) -> Option<Pos2> {
    for clipped in &output.shapes {
        if let Some(pos) = find_shape_text(std::slice::from_ref(&clipped.shape), label) {
            return Some(pos);
        }
    }
    None
}

fn secondary_button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

/// Selecting Paste (or the Send image shortcut submenu) from the right-click
/// context menu closes the popup before `poll_paste`, so the new job is not
/// canceled by stale pre-interaction `focused == false`. Opening the context
/// menu while a focus-required paste is already ready cancels that stale paste.
#[test]
fn context_menu_paste_does_not_cancel_itself() {
    use pirogue::terminal::{Recipient, clipboard::Paste};
    let dir = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    let (exe, args): (PathBuf, Vec<String>) = (
        PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32")
            .join("cmd.exe"),
        vec!["/d".into()],
    );
    #[cfg(unix)]
    let (exe, args): (PathBuf, Vec<String>) = (
        PathBuf::from("/bin/sh"),
        vec!["-c".into(), "printf '>'; exec cat".into()],
    );
    let mut h = Harness::program(dir.path(), &exe, args);
    h.wait("prompt", |t| t.display.text().contains('>'));
    let expected = Recipient::current(h.tabs.tabs[0].term.child_pid()).unwrap();
    h.tabs.tabs[0].clipboard.paste_source = Some(|pid, _, request| match request.mode() {
        pirogue::terminal::clipboard::Mode::Paste => {
            let expected = Recipient::current(pid)?;
            Ok(Paste::Files {
                paste: input::prepare_paste("from-context-menu ").unwrap(),
                expected,
            })
        }
        pirogue::terminal::clipboard::Mode::CtrlV => Ok(Paste::Shortcut {
            client: "agy",
            keys: b"FROM-SUBMENU ",
        }),
        _ => Ok(Paste::Handled),
    });

    // Right-clicking to open the menu while a ready paste is waiting cancels
    // that pre-existing focus-required paste instead of delivering behind the menu.
    let anchor = pos2(200., 200.);
    h.send(Event::PointerMoved(anchor));
    h.send(secondary_button(anchor, true));
    h.tabs.tabs[0].clipboard.ready_job(
        Paste::Files {
            paste: input::prepare_paste("stale-behind-menu ").unwrap(),
            expected,
        },
        true,
    );
    h.send(secondary_button(anchor, false));
    assert!(egui::Popup::is_any_open(&h.ctx));
    assert!(!h.tabs.tabs[0].clipboard.busy());
    assert_eq!(
        h.tabs.tabs[0].error.as_deref(),
        Some("Paste canceled when focus changed.")
    );

    // Run one layout frame so the popup settles at its rendered rect, then click Paste.
    let menu = h.frame(vec![], vec![]);
    let paste_pos = find_label(&menu, "Paste").expect("Paste button in context menu");
    h.send(Event::PointerMoved(paste_pos));
    h.send(button(paste_pos, true));
    h.send(button(paste_pos, false));
    assert!(!egui::Popup::is_any_open(&h.ctx));
    assert!(
        h.tabs.tabs[0].error.is_none(),
        "unexpected error after clicking Paste: {:?}",
        h.tabs.tabs[0].error
    );
    h.wait("context menu paste delivered", |t| {
        unwrapped(t).contains("from-context-menu")
    });
    assert!(h.tabs.tabs[0].error.is_none());

    // Also exercise the nested "Send image shortcut" submenu (uses Popup::close_all).
    h.send(Event::PointerMoved(anchor));
    h.send(secondary_button(anchor, true));
    h.send(secondary_button(anchor, false));
    let menu = h.frame(vec![], vec![]);
    let sub_pos = find_label(&menu, "Send image shortcut").expect("Send image shortcut menu entry");
    h.send(Event::PointerMoved(sub_pos));
    let submenu = h.frame(vec![], vec![]);
    let ctrl_v_pos = find_label(&submenu, "Ctrl+V    Codex, agy").expect("Ctrl+V submenu button");
    h.send(Event::PointerMoved(ctrl_v_pos));
    h.send(button(ctrl_v_pos, true));
    h.send(button(ctrl_v_pos, false));
    assert!(!egui::Popup::is_any_open(&h.ctx));
    assert!(
        h.tabs.tabs[0].error.is_none(),
        "unexpected error after clicking submenu: {:?}",
        h.tabs.tabs[0].error
    );
    // Immediate completion via `Job::done` must deliver on the menu-close frame
    // itself rather than being dropped by stale pre-interaction `self.focus`.
    assert_eq!(
        h.tabs.tabs[0].clipboard.status(),
        Some("Sent image paste shortcut to agy")
    );
    h.wait("submenu paste shortcut delivered", |t| {
        unwrapped(t).contains("FROM-SUBMENU")
    });
    let text = unwrapped(&h.tabs.tabs[0].term);
    assert!(!text.contains("stale-behind-menu"));
}

/// When the terminal pane is too small to render or handle input (< 45x32),
/// `Tab::show` cancels any pending paste instead of polling and starting a
/// send worker while dropping same-frame input.
#[test]
fn small_pane_cancels_ready_paste_before_input() {
    use pirogue::terminal::{Recipient, clipboard::Paste};
    let dir = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    let (exe, args): (PathBuf, Vec<String>) = (
        PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32")
            .join("cmd.exe"),
        vec!["/d".into()],
    );
    #[cfg(unix)]
    let (exe, args): (PathBuf, Vec<String>) = (
        PathBuf::from("/bin/sh"),
        vec!["-c".into(), "printf '>'; exec cat".into()],
    );
    let mut h = Harness::program(dir.path(), &exe, args);
    h.wait("prompt", |t| t.display.text().contains('>'));
    let expected = Recipient::current(h.tabs.tabs[0].term.child_pid()).unwrap();

    for needs_focus in [true, false] {
        h.tabs.tabs[0].error = None;
        h.tabs.tabs[0].clipboard.ready_job(
            Paste::Files {
                paste: input::prepare_paste("small-pane-blocked ").unwrap(),
                expected: expected.clone(),
            },
            needs_focus,
        );
        h.size = vec2(40., 30.);
        h.frame(vec![enter(), Event::Text("x".into())], vec![]);
        assert!(
            !h.tabs.tabs[0].clipboard.busy(),
            "needs_focus={needs_focus} must not start send worker when pane is too small"
        );
        assert_eq!(
            h.tabs.tabs[0].error.as_deref(),
            Some("Paste canceled because the terminal pane is too small.")
        );
        h.size = vec2(800., 500.);
        h.frame(vec![], vec![]);
    }

    h.send(Event::Text("echo SMALL-OK".into()));
    h.send(enter());
    h.wait("shell still responsive after small pane", |t| {
        unwrapped(t).contains("SMALL-OK")
    });
    assert!(!unwrapped(&h.tabs.tabs[0].term).contains("small-pane-blocked"));
}

/// On Windows, `Ctrl+V` first probes for clipboard text in `Shortcuts`, then
/// falls back to the terminal's file/image paste request. Preserving the
/// `Request` across both steps ensures a clipboard replacement between the
/// text probe and fallback is rejected rather than accepted under a fresh
/// sequence number, while empty-text delayed rendering propagates cleanly.
#[cfg(windows)]
#[test]
fn windows_keyboard_paste_preserves_sequence_across_text_probe_fallback() {
    use pirogue::terminal::clipboard::{Mode, Paste, Request};
    use std::{
        num::NonZeroU32,
        sync::atomic::{AtomicU8, AtomicU32, Ordering},
    };

    static SEQ: AtomicU32 = AtomicU32::new(10);
    // 0: replace after no-text probe; 1: unchanged no-text probe;
    // 2: empty-text delayed render (accepts); 3: empty-text delayed render then external replace.
    static SCENARIO: AtomicU8 = AtomicU8::new(0);

    fn make_req(mode: Mode) -> Request {
        Request::with_sequence(mode, NonZeroU32::new(SEQ.load(Ordering::SeqCst)))
    }
    fn probe_text(req: &mut Request, _: &pirogue::job::Control) -> std::io::Result<String> {
        let current = NonZeroU32::new(SEQ.load(Ordering::SeqCst));
        req.check_with(current)?;
        match SCENARIO.load(Ordering::SeqCst) {
            0 => {
                // Simulate another program replacing the clipboard between the
                // text probe and the terminal's fallback request.
                SEQ.store(11, Ordering::SeqCst);
                Err(std::io::Error::other("no text"))
            }
            1 => Err(std::io::Error::other("no text")),
            2 => {
                SEQ.store(31, Ordering::SeqCst);
                req.accept_sequence(NonZeroU32::new(31));
                Ok(String::new())
            }
            4 => {
                // First press is a skipped repeat while seq is 50; clipboard then
                // changes to 51 before a release + fresh press in the same frame.
                let cur = SEQ.load(Ordering::SeqCst);
                if cur == 50 {
                    SEQ.store(51, Ordering::SeqCst);
                }
                Err(std::io::Error::other("no text"))
            }
            _ => {
                req.accept_sequence(NonZeroU32::new(41));
                SEQ.store(42, Ordering::SeqCst);
                Ok(String::new())
            }
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
    let mut h = Harness::program(dir.path(), &system.join("cmd.exe"), vec!["/d".into()]);
    h.wait("prompt", |t| t.display.text().contains('>'));
    h.ctx.with_plugin(|s: &mut Shortcuts| {
        *s = Shortcuts::new(Reported::Keys(probe_text)).with_request(make_req);
    });
    h.tabs.tabs[0].clipboard.paste_source = Some(|_, _, request| {
        assert_eq!(request.mode(), Mode::Paste);
        request.check_with(NonZeroU32::new(SEQ.load(Ordering::SeqCst)))?;
        let text = match SCENARIO.load(Ordering::SeqCst) {
            0 => "REPLACED-CLIPBOARD ",
            1 => "UNCHANGED-FILES ",
            2 => "DELAYED-TEXT-FILES ",
            4 => "FRESH-AFTER-REPEAT ",
            _ => "STALE-AFTER-DELAYED ",
        };
        Ok(Paste::Text(text.into()))
    });

    // 1. Replacement between text probe (seq 10) and fallback (seq 11) is rejected.
    SEQ.store(10, Ordering::SeqCst);
    SCENARIO.store(0, Ordering::SeqCst);
    h.frame(tap(CTRL, Key::V, None), vec![]);
    assert_eq!(
        h.tabs.tabs[0].error.as_deref(),
        Some("Clipboard changed. Paste again.")
    );

    // 2. Unchanged sequence (20 -> 20) succeeds and delivers.
    SEQ.store(20, Ordering::SeqCst);
    SCENARIO.store(1, Ordering::SeqCst);
    h.frame(tap(CTRL, Key::V, None), vec![]);
    assert!(h.tabs.tabs[0].error.is_none());
    h.wait("unchanged fallback delivered", |t| {
        unwrapped(t).contains("UNCHANGED-FILES")
    });

    // 3. Empty-text delayed rendering (30 -> 31 while locked) propagates 31 and succeeds.
    SEQ.store(30, Ordering::SeqCst);
    SCENARIO.store(2, Ordering::SeqCst);
    h.frame(tap(CTRL, Key::V, None), vec![]);
    assert!(h.tabs.tabs[0].error.is_none());
    h.wait("delayed-render fallback delivered", |t| {
        unwrapped(t).contains("DELAYED-TEXT-FILES")
    });

    // 4. External replacement after empty-text delayed rendering (41 -> 42) is rejected.
    SEQ.store(40, Ordering::SeqCst);
    SCENARIO.store(3, Ordering::SeqCst);
    h.frame(tap(CTRL, Key::V, None), vec![]);
    assert_eq!(
        h.tabs.tabs[0].error.as_deref(),
        Some("Clipboard changed. Paste again.")
    );

    // 5. A held-key repeat followed by release + fresh press in the same frame
    // discards the repeat's stale fallback (50) and delivers the fresh press (51).
    h.tabs.tabs[0].error = None;
    h.ctx.input_mut(|i| i.keys_down.insert(Key::V));
    SEQ.store(50, Ordering::SeqCst);
    SCENARIO.store(4, Ordering::SeqCst);
    h.frame(
        vec![
            key(Key::V, CTRL, true),
            key(Key::V, CTRL, false),
            key(Key::V, CTRL, true),
            key(Key::V, CTRL, false),
        ],
        vec![],
    );
    assert!(
        h.tabs.tabs[0].error.is_none(),
        "unexpected error after repeat+fresh press: {:?}",
        h.tabs.tabs[0].error
    );
    h.wait("fresh press after repeat delivered", |t| {
        unwrapped(t).contains("FRESH-AFTER-REPEAT")
    });

    let text = unwrapped(&h.tabs.tabs[0].term);
    assert!(!text.contains("REPLACED-CLIPBOARD"));
    assert!(!text.contains("STALE-AFTER-DELAYED"));
}

/// External file drops do not carry release coordinates, so split view rejects
/// them cleanly even if the pointer crossed the divider before polling, while
/// closing the split allows single-pane drops again.
#[test]
fn split_pane_drops_are_rejected_as_ambiguous() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    let (exe, args): (PathBuf, Vec<String>) = (
        PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32")
            .join("cmd.exe"),
        vec!["/d".into()],
    );
    #[cfg(unix)]
    let (exe, args): (PathBuf, Vec<String>) = (
        PathBuf::from("/bin/sh"),
        vec!["-c".into(), "printf '>'; exec cat".into()],
    );
    let mut h = Harness::program(dir.path(), &exe, args.clone());
    let second = Terminal::spawn(
        &exe,
        args,
        dir.path(),
        h.tabs.grid,
        Theme::BAYOU.paint().palette(),
        h.tabs.wake.clone(),
        None,
        true,
    );
    h.tabs.add(
        second,
        dir.path(),
        Profile::System,
        None,
        "Second".into(),
        None,
    );
    let left_id = h.tabs.tabs[0].id;
    let right_id = h.tabs.tabs[1].id;
    h.tabs.pair = Some(Pair {
        ids: [left_id, right_id],
        fraction: 0.5,
        stacked: false,
    });
    h.tabs.choose(left_id);
    let start = Instant::now();
    while !h
        .tabs
        .tabs
        .iter()
        .all(|t| t.term.display.text().contains('>'))
    {
        h.frame(vec![], vec![]);
        assert!(
            start.elapsed() < pirogue::PATIENCE,
            "split prompts not ready"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(h.tabs.active, left_id);

    // Pointer starts over left pane, then crosses the divider to right pane
    // before/during the drop frame — split view must reject rather than guess.
    h.frame_focused(true, vec![Event::PointerMoved(pos2(200., 300.))], vec![]);
    h.frame_focused(
        false,
        vec![Event::PointerMoved(pos2(800., 300.))],
        vec![Dropped(PathBuf::from("split-crossed-blocked"))],
    );
    let expected_split_error = if cfg!(windows) {
        "Close the split to drop files, or copy and paste them into the active pane."
    } else {
        "Close the split to drop files into the active pane."
    };
    assert_eq!(h.tabs.error.as_deref(), Some(expected_split_error));
    assert_eq!(h.tabs.active, left_id);
    assert!(h.tabs.tabs.iter().all(|t| !t.clipboard.busy()));

    // Dropping after PointerGone in split view is also rejected.
    h.tabs.error = None;
    h.frame_focused(false, vec![Event::PointerGone], vec![]);
    h.frame_focused(
        false,
        vec![],
        vec![Dropped(PathBuf::from("split-gone-blocked"))],
    );
    assert_eq!(h.tabs.error.as_deref(), Some(expected_split_error));
    assert!(h.tabs.tabs.iter().all(|t| !t.clipboard.busy()));
    h.frame(vec![], vec![]);
    assert!(h.tabs.tabs.iter().all(|t| {
        let s = unwrapped(&t.term);
        !s.contains("split-crossed-blocked") && !s.contains("split-gone-blocked")
    }));

    // Closing the split clears the warning and allows dropping into the single pane.
    h.tabs.pair = None;
    h.frame_focused(
        false,
        vec![],
        vec![Dropped(dir.path().join("single-pane-ok"))],
    );
    assert!(h.tabs.error.is_none());
    let start = Instant::now();
    while !unwrapped(&h.tabs.tabs[0].term).contains("single-pane-ok") {
        h.frame_focused(false, vec![], vec![]);
        assert!(
            start.elapsed() < pirogue::PATIENCE,
            "single-pane drop did not reach terminal after closing split"
        );
        std::thread::sleep(Duration::from_millis(20));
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
