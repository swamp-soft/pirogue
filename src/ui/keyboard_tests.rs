//! Who gets the keys: a program in a terminal, or a field or dialog in the same window. These
//! draw the whole window without showing it, with a real program behind a PTY.
use super::*;
use egui::{Context, Event, PointerButton, Pos2, RawInput, accesskit};
use std::time::{Duration, Instant};

/// Reads three lines and answers each one. The terminal echoes whatever it is sent.
pub(super) fn program() -> (PathBuf, Vec<String>) {
    let (shell, args) = if cfg!(windows) {
        let root = std::env::var_os("SystemRoot").unwrap();
        (
            PathBuf::from(root).join("System32").join("cmd.exe"),
            vec![
                "/d",
                "/c",
                "set /p a=ask1 & echo got1& set /p a=ask2 & echo got2& set /p a=ask3 ",
            ],
        )
    } else {
        (
            PathBuf::from("/bin/sh"),
            vec![
                "-c",
                "printf 'ask1 '; read a; echo got1; printf 'ask2 '; read a; echo got2; \
                 printf 'ask3 '; read a",
            ],
        )
    };
    (shell, args.into_iter().map(str::to_owned).collect())
}

fn key(key: Key, pressed: bool, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers,
    }
}

struct Window {
    ctx: Context,
    app: Workbench,
    tree: accesskit::TreeUpdate,
    /// Draw the Lanes page without its polling, which reads this computer's saved lanes and
    /// starts its Hogwatch.
    lanes: bool,
    root: tempfile::TempDir,
}

impl Window {
    fn open() -> Self {
        pirogue::initialize_process().unwrap();
        let root = tempfile::tempdir().unwrap();
        let mut opts = crate::Options::at(root.path().to_owned());
        opts.command = Some(program());
        let ctx = Context::default();
        ctx.enable_accesskit();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let app = Workbench::new(&cc, opts);
        let tree = accesskit::TreeUpdate {
            nodes: vec![],
            tree: None,
            tree_id: accesskit::TreeId::ROOT,
            focus: accesskit::NodeId(0),
        };
        let mut w = Self {
            ctx,
            app,
            tree,
            lanes: false,
            root,
        };
        w.wait("ask1");
        w
    }

    fn frame(&mut self, events: Vec<Event>) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280., 800.))),
            events,
            ..Default::default()
        };
        let (app, root) = (&mut self.app, self.root.path());
        let out = style::headless(&self.ctx, input, |ui| {
            if self.lanes {
                let p = app.theme.paint();
                egui::CentralPanel::default()
                    .show(ui, |ui| app.terminals.lanes(ui, p, root, true, &mut None));
            } else {
                app.paint(ui, None);
            }
        });
        self.tree = out.platform_output.accesskit_update.unwrap();
    }

    fn press(&mut self, k: Key, modifiers: Modifiers) {
        for pressed in [true, false] {
            self.frame(vec![key(k, pressed, modifiers)]);
        }
    }

    fn chord(&mut self, key: Key) {
        self.press(key, Modifiers::CTRL | Modifiers::SHIFT);
    }

    fn text(&mut self, s: &str) {
        self.frame(vec![Event::Text(s.into())]);
        self.frame(vec![]);
    }

    /// Click the first widget that a screen reader would describe this way.
    fn click(&mut self, find: impl Fn(&accesskit::Node) -> bool) {
        self.frame(vec![]);
        let (_, node) = self.tree.nodes.iter().find(|(_, n)| find(n)).unwrap();
        let r = node.bounds().unwrap();
        let pos = pos2(((r.x0 + r.x1) / 2.) as f32, ((r.y0 + r.y1) / 2.) as f32);
        for pressed in [true, false] {
            self.frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]);
        }
    }

    /// Open the menu of the terminal.
    fn menu(&mut self) {
        let pos = pos2(600., 400.);
        for pressed in [true, false] {
            self.frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Secondary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]);
        }
        self.frame(vec![]);
    }

    fn focused(&self) -> &accesskit::Node {
        let focus = self.tree.focus;
        let (_, node) = self.tree.nodes.iter().find(|(id, _)| *id == focus).unwrap();
        node
    }

    /// The terminal is by far the largest thing that can take focus on its page.
    fn terminal_focused(&self) -> bool {
        self.ctx.memory(|m| m.focused()).is_some_and(|id| {
            self.ctx
                .read_response(id)
                .is_some_and(|r| r.rect.width() > 1000. && r.rect.height() > 500.)
        })
    }

    fn screen(&self) -> String {
        self.app.terminals.text()
    }

    fn wait(&mut self, text: &str) {
        let start = Instant::now();
        while !self.screen().contains(text) {
            assert!(
                start.elapsed() < pirogue::PATIENCE,
                "The program never showed {text}. Its terminal has:\n{}",
                self.screen().trim_end()
            );
            self.frame(vec![]);
            std::thread::sleep(Duration::from_millis(15));
        }
        self.frame(vec![]);
    }
}

#[test]
fn tab_stays_with_the_program() {
    let mut w = Window::open();
    for (extra, answer) in [(Modifiers::NONE, "got1"), (Modifiers::SHIFT, "got2")] {
        w.press(Key::Tab, extra);
        w.press(Key::Enter, Modifiers::NONE);
        w.wait(answer);
        assert!(w.terminal_focused());
        assert!(w.app.page == Page::Terminal && w.app.overlay.is_none());
    }
    // A space arrives as a key and as text, and a focused button would act on the key.
    w.wait("ask3");
    w.press(Key::Tab, Modifiers::NONE);
    w.text("x");
    w.frame(vec![
        key(Key::Space, true, Modifiers::NONE),
        Event::Text(" ".into()),
    ]);
    w.text("y");
    w.wait("x y");
    for k in [Key::ArrowUp, Key::ArrowLeft, Key::Escape] {
        w.press(k, Modifiers::NONE);
        assert!(w.terminal_focused(), "{k:?}");
    }
}

#[test]
fn fields_and_dialogs_take_the_keys_from_the_terminal() {
    const TYPED: &str = "qz7";
    let mut w = Window::open();
    assert!(w.terminal_focused());

    // The command palette.
    w.chord(Key::P);
    w.text(TYPED);
    assert_eq!(w.focused().value(), Some(TYPED));
    w.press(Key::Escape, Modifiers::NONE);
    w.frame(vec![]);
    assert!(w.app.overlay.is_none() && w.terminal_focused());

    // Renaming a tab. Tab reaches its first field.
    w.chord(Key::R);
    assert!(w.app.terminals.modal() && !w.terminal_focused());
    w.press(Key::Tab, Modifiers::NONE);
    w.press(Key::End, Modifiers::NONE);
    w.text(TYPED);
    assert!(w.focused().value().unwrap().ends_with(TYPED));
    w.press(Key::Enter, Modifiers::NONE);
    w.frame(vec![]);
    assert!(!w.app.terminals.modal() && w.terminal_focused());
    assert!(w.app.terminals.status(false).contains(TYPED));

    // Search, then back to the terminal.
    w.chord(Key::Num3);
    w.text(TYPED);
    assert!(w.app.page == Page::Search);
    assert_eq!(w.focused().value(), Some(TYPED));
    w.chord(Key::Num1);
    w.frame(vec![]);
    assert!(w.terminal_focused());

    // The New lane form.
    w.lanes = true;
    w.click(|n| n.label() == Some("New lane"));
    w.frame(vec![]);
    assert!(w.app.terminals.modal());
    w.click(|n| n.role() == accesskit::Role::TextInput && n.value() == Some(""));
    w.text(TYPED);
    assert_eq!(w.focused().value(), Some(TYPED));
    w.press(Key::Escape, Modifiers::NONE);
    w.lanes = false;
    w.frame(vec![]);
    w.frame(vec![]);
    assert!(!w.app.terminals.modal() && w.terminal_focused());
    assert!(!w.screen().contains(TYPED));

    // A menu. Tab moves to its items and Enter picks one.
    w.menu();
    assert!(egui::Popup::is_any_open(&w.ctx) && !w.terminal_focused());
    let mut steps = 0;
    while w.focused().label() != Some("Select all") {
        w.press(Key::Tab, Modifiers::NONE);
        steps += 1;
        assert!(steps < 40, "Tab never reached the menu");
    }
    w.press(Key::Enter, Modifiers::NONE);
    w.frame(vec![]);
    assert!(!egui::Popup::is_any_open(&w.ctx) && w.terminal_focused());
    assert!(!w.screen().contains("got1"));

    // A paste for review. Tab moves between its buttons and Enter presses one.
    for (tabs, sent) in [(1, false), (2, true)] {
        w.frame(vec![Event::Paste(format!("{TYPED}\n"))]);
        w.frame(vec![]);
        assert!(w.app.terminals.modal() && !w.terminal_focused());
        for _ in 0..tabs {
            w.press(Key::Tab, Modifiers::NONE);
        }
        let button = if sent {
            "Paste into terminal"
        } else {
            "Cancel"
        };
        assert_eq!(w.focused().label(), Some(button));
        assert!(!w.screen().contains(TYPED) && !w.screen().contains("got1"));
        w.press(Key::Enter, Modifiers::NONE);
        w.frame(vec![]);
        assert!(!w.app.terminals.modal() && w.terminal_focused());
    }
    w.wait("got1");
    assert!(w.screen().contains(TYPED));
}
