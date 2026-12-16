//! Native PTY and desktop event loop together. The egui context is private
//! to the test, so clipboard output never reaches the system clipboard.
use super::*;
use crate::ui::style::{self, Theme};
use egui::{
    CentralPanel, Context, DroppedFile, Event, FullOutput, MouseWheelUnit, OutputCommand,
    PointerButton, Pos2, RawInput,
};
use std::time::Instant;

struct Harness<'a> {
    ctx: Context,
    root: &'a Path,
    tabs: Tabs,
    size: egui::Vec2,
}

impl<'a> Harness<'a> {
    fn new(root: &'a Path) -> Self {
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

    fn send(&mut self, event: Event) -> FullOutput {
        self.frame(vec![event], vec![])
    }

    fn wait(&mut self, label: &str, ready: impl Fn(&Terminal) -> bool) -> FullOutput {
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

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn enter() -> Event {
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
