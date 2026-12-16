//! Native PTY and desktop event loop together. The egui context is private
//! to the test, so clipboard output never reaches the system clipboard.
use super::*;
use crate::ui::style::{self, Theme};
use egui::{
    CentralPanel, Context, DroppedFile, Event, FullOutput, MouseWheelUnit, OutputCommand,
    PointerButton, Pos2, RawInput,
};
use std::time::Instant;

pub(super) struct Harness<'a> {
    pub(super) ctx: Context,
    root: &'a Path,
    pub(super) tabs: Tabs,
    size: egui::Vec2,
}

impl<'a> Harness<'a> {
    pub(super) fn new(root: &'a Path) -> Self {
        pirogue::initialize_process().unwrap();
        let exe = PathBuf::from(std::env::var_os("PIROGUE_TEST_CLI").unwrap());
        let ctx = Context::default();
        style::fonts(&ctx);
        Theme::Bayou.apply(&ctx);
        let mut tabs = Tabs::new(&ctx, Profile::Piro);
        let term = Terminal::start(
            &exe,
            vec!["shell".into()],
            root,
            tabs.grid,
            Theme::Bayou.paint().palette(),
            tabs.wake.clone(),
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

    fn frame(&mut self, events: Vec<Event>, dropped_files: Vec<DroppedFile>) -> FullOutput {
        self.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                events,
                dropped_files,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    self.tabs.show(ui, Theme::Bayou.paint(), self.root, false);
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
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "Waiting for {label}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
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
    h.frame(
        vec![],
        vec![DroppedFile {
            path: Some(path.clone()),
            ..Default::default()
        }],
    );
    // Dropping a path inserts a quoted argument without pressing Enter.
    h.wait("dropped path", |t| t.display.text().contains("two.txt"));
    assert!(!h.tabs.tabs[0].term.display.text().contains("copy-target"));
    h.send(enter());
    let out = h.wait("file contents", |t| {
        t.display.text().lines().any(|s| s.trim() == "copy-target")
            && t.display.text().contains(" >")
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

    h.send(Event::MouseWheel {
        unit: MouseWheelUnit::Line,
        delta: vec2(0., 2.),
        modifiers: Modifiers::NONE,
    });
    h.wait("wheel scroll", |t| t.display.offset == 6);
    h.size = vec2(560., 420.);
    h.wait("resize", |t| t.size().cols < 70 && t.size().rows < 22);
    h.send(Event::Paste("echo draft\nsecond".into()));
    let tab = &mut h.tabs.tabs[0];
    assert_eq!(tab.review.take().as_deref(), Some("echo draft\nsecond"));
    assert!(!tab.term.display.text().contains("draft"));
    tab.monitor = Some(Monitor::Agents);
    h.send(Event::Paste("blocked".into()));
    assert!(h.tabs.tabs[0].error.take().unwrap().contains("shell tab"));
    h.frame(
        vec![],
        vec![DroppedFile {
            path: Some(path),
            ..Default::default()
        }],
    );
    assert!(h.tabs.tabs[0].error.take().unwrap().contains("shell tab"));
    h.tabs.tabs[0].monitor = None;
    h.send(Event::Text("exit".into()));
    h.send(enter());
    h.wait("shell exit", Terminal::exited);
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
        term.display.text().contains(".png'")
    });
    assert!(path.exists());
    let terminal = h.tabs.tabs[0].term.display.text();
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
