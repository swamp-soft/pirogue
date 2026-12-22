use super::*;
use crate::ui::{Page, Workbench, style::Theme};
use eframe::App;
use egui::{
    Context, Event, FullOutput, Key, Modifiers, Pos2, RawInput, ViewportCommand as Command,
    ViewportEvent, ViewportId, vec2,
};

fn input(close: bool, events: Vec<Event>) -> RawInput {
    let mut input = RawInput {
        screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(560., 420.))),
        events,
        ..Default::default()
    };
    if close {
        input
            .viewports
            .get_mut(&ViewportId::ROOT)
            .unwrap()
            .events
            .push(ViewportEvent::Close);
    }
    input
}

fn contains(frame: &FullOutput, cmd: Command) -> bool {
    frame.viewport_output[&ViewportId::ROOT]
        .commands
        .contains(&cmd)
}

fn center(frame: &FullOutput, text: &str) -> Pos2 {
    let shape = frame
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == text => Some(t),
            _ => None,
        })
        .unwrap_or_else(|| panic!("Missing visible label {text}"));
    shape.pos + shape.galley.size() * 0.5
}

#[test]
fn storage_always_vetoes_close_and_expired_approval_never_applies() {
    let ctx = Context::default();
    let mut tabs = Tabs::new(&ctx, pirogue::terminal::Profile::Piro);
    for busy in [false, true] {
        for capture in [false, true] {
            let out = crate::ui::style::headless(&ctx, input(true, vec![]), |ui| {
                tabs.guard_window(ui.ctx(), busy, capture)
            });
            assert_eq!(contains(&out, Command::CancelClose), busy);
            assert!(!tabs.closing());
        }
    }
    // No lookup result is also a protected session. A dropped Close must
    // never let another request pass through the current tab's review.
    tabs.approved_frame = Some(ctx.cumulative_frame_nr());
    let _ = crate::ui::style::headless(&ctx, input(false, vec![]), |ui| {
        tabs.guard_window(ui.ctx(), false, false)
    });
    tabs.closing = Some(Review {
        target: Target::Tab(1),
        rows: vec![Row {
            title: "Tab 1".into(),
            pid: None,
            program: None,
        }],
        lookup: None,
    });
    let out = crate::ui::style::headless(&ctx, input(true, vec![]), |ui| {
        tabs.guard_window(ui.ctx(), false, false)
    });
    assert!(contains(&out, Command::CancelClose));
    assert_eq!(tabs.closing.unwrap().target, Target::Tab(1));
}

/// The window can stay open after its question was answered, for example when a restart began.
#[test]
fn an_approval_that_closed_nothing_does_not_keep_tabs_out() {
    let ctx = Context::default();
    let mut tabs = Tabs::new(&ctx, pirogue::terminal::Profile::Piro);
    tabs.approved_frame = Some(ctx.cumulative_frame_nr() + 1);
    // The frame that asked, the one the request belongs to, and the next one.
    for free in [false, false, true] {
        let _ = crate::ui::style::headless(&ctx, input(false, vec![]), |ui| {
            tabs.guard_window(ui.ctx(), false, false)
        });
        assert_eq!(tabs.can_receive(1), free);
    }
}

/// The window that takes the root's place goes by another count of frames, which can be far behind.
#[test]
fn an_approval_does_not_follow_the_tabs_to_another_window() {
    let ctx = Context::default();
    let mut tabs = Tabs::new(&ctx, pirogue::terminal::Profile::Piro);
    tabs.approved_frame = Some(ctx.cumulative_frame_nr() + 1000);
    tabs.reparent(ViewportId::ROOT);
    assert!(tabs.can_receive(1));
}

#[test]
fn names_arriving_cannot_move_buttons_at_minimum_size() {
    let ctx = Context::default();
    crate::ui::style::fonts(&ctx);
    Theme::parse("daylight").unwrap().apply(&ctx);
    let mut review = Review {
        target: Target::Window,
        rows: (1..=16)
            .map(|id| Row {
                title: format!("Tab {id}    {}", "Main ".repeat(9)),
                pid: Some(id),
                program: None,
            })
            .collect(),
        lookup: None,
    };
    let frame = |review: &mut Review| {
        crate::ui::style::headless(&ctx, input(false, vec![]), |ui| {
            assert_eq!(
                review.show(ui.ctx(), Theme::parse("daylight").unwrap().paint(), false),
                None
            );
        })
    };
    let _ = frame(&mut review);
    let before = frame(&mut review);
    for row in &mut review.rows {
        row.program = Some("Very long program name   /   ".repeat(6));
    }
    let after = frame(&mut review);
    for label in ["Keep open", "Close window"] {
        let a = center(&before, label);
        let b = center(&after, label);
        assert!(a.distance(b) < 1., "{label} moved from {a} to {b}");
        assert!(b.x < 540. && b.y < 400.);
    }
}

#[test]
#[ignore = "requires an absolute PIROGUE_TEST_CLI path to a trusted piro executable"]
fn desktop_pty_close_review_on_other_pages_and_terminal() {
    use super::super::tests::{Harness, button};
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::new(dir.path());
    h.wait("Piro prompt", |term| term.display.text().contains(" >"));
    let ctx = h.ctx;
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut app = Workbench::new(
        &cc,
        crate::Options {
            launch: Default::default(),
            page: Page::Terminal,
            lane_key: None,
            workspace: None,
            theme: Theme::BAYOU,
            profile: pirogue::terminal::Profile::Piro,
            command: None,
            title: None,
            tab_color: None,
            qa_tab: false,
            split: None,
            monitor: None,
            root: dir.path().to_owned(),
            file: None,
            query: String::new(),
            shot: None,
            qa_overlay: None,
            qa_close: false,
            qa_compose: false,
            #[cfg(windows)]
            qa_restart: None,
            size: [560., 420.],
            native_frame: false,
            osc52: true,
            position: None,
            maximized: false,
            saved: None,
            persist: false,
        },
    );
    app.terminals = h.tabs;
    let mut frame = eframe::Frame::_new_kittest();
    let mut render = |app: &mut Workbench, close, events| {
        crate::ui::style::headless(&ctx, input(close, events), |ui| app.ui(ui, &mut frame))
    };
    let cancel_key = Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    for page in [
        Page::Files,
        Page::Storage,
        Page::Search,
        Page::Apps,
        Page::Terminal,
    ] {
        app.page = page;
        for _ in 0..2 {
            let out = render(&mut app, true, vec![]);
            assert!(contains(&out, Command::CancelClose), "{page:?}");
            assert!(!contains(&out, Command::Close));
        }
        let _ = render(&mut app, false, vec![cancel_key.clone()]);
        assert!(!app.terminals.closing(), "Esc on {page:?}");
        assert!(!app.terminals.tabs[0].term.exited());
    }
    let mut click = |app: &mut Workbench, label: &str| {
        let _ = render(app, false, vec![]);
        let pos = center(&render(app, false, vec![]), label);
        let _ = render(
            app,
            false,
            vec![Event::PointerMoved(pos), button(pos, true)],
        );
        render(app, false, vec![button(pos, false)])
    };
    app.terminals.ask_close(1);
    assert!(!contains(&click(&mut app, "Keep open"), Command::Close));
    assert!(!app.terminals.closing());
    assert_eq!(app.terminals.tabs.len(), 1);
    app.terminals.ask_window_close();
    assert!(contains(&click(&mut app, "Close window"), Command::Close));
    // Feed the event eframe sends in response to the approved command.
    assert!(!contains(
        &render(&mut app, true, vec![]),
        Command::CancelClose
    ));
    assert!(contains(
        &render(&mut app, true, vec![]),
        Command::CancelClose
    ));
    assert!(app.terminals.closing());
}

#[test]
#[ignore = "requires an absolute PIROGUE_TEST_CLI path to a trusted piro executable"]
fn desktop_pty_named_child_survives_review_and_tab_close_keeps_the_window() {
    use super::super::tests::{Harness, button, copy_exe, enter};
    use std::time::Instant;
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::new(dir.path());
    h.wait("Piro prompt", |term| term.display.text().contains(" >"));
    let exe = std::env::var_os("PIROGUE_TEST_CLI").unwrap();
    let worker = dir
        .path()
        .join(format!("sample-task{}", std::env::consts::EXE_SUFFIX));
    copy_exe(std::path::Path::new(&exe), &worker);
    let command =
        pirogue::terminal::input::path_word(pirogue::terminal::Profile::Piro, &worker).unwrap();
    h.send(Event::Paste(format!("{command} shell")));
    h.send(enter());
    let root = h.tabs.tabs[0].term.child_pid();
    // None when a program exits during the lookup.
    let active_program = || session_programs(&[root]).unwrap().pop().unwrap();
    let start = Instant::now();
    let process = loop {
        let name = active_program();
        if let Some(name) = &name
            && name.starts_with("sample-task")
        {
            break name.clone();
        }
        assert!(
            start.elapsed() < pirogue::PATIENCE,
            "child launch: {name:?}"
        );
        std::thread::sleep(Duration::from_millis(25));
    };
    h.tabs.ask_window_close();
    let review = h.tabs.closing.as_mut().unwrap();
    let start = Instant::now();
    while review.lookup.is_some() {
        review.poll(&h.ctx);
        assert!(start.elapsed() < pirogue::PATIENCE);
        std::thread::yield_now();
    }
    assert_eq!(review.rows[0].program.as_ref(), Some(&process));
    let mut review_frame = |events| {
        crate::ui::style::headless(&h.ctx, input(false, events), |ui| {
            h.tabs.confirm_close(ui.ctx(), Theme::BAYOU.paint(), false)
        })
    };
    let _ = review_frame(vec![]);
    let pos = center(&review_frame(vec![]), "Keep open");
    let _ = review_frame(vec![Event::PointerMoved(pos), button(pos, true)]);
    let _ = review_frame(vec![button(pos, false)]);
    assert!(!h.tabs.closing());
    assert_eq!(active_program().as_ref(), Some(&process));
    h.send(Event::Text("exit".into()));
    h.send(enter());
    let start = Instant::now();
    while active_program().is_none_or(|name| name.starts_with("sample-task")) {
        assert!(start.elapsed() < pirogue::PATIENCE);
        std::thread::sleep(Duration::from_millis(25));
    }
    h.tabs.ask_close(1);
    let mut review_frame = |events| {
        crate::ui::style::headless(&h.ctx, input(false, events), |ui| {
            h.tabs.confirm_close(ui.ctx(), Theme::BAYOU.paint(), false)
        })
    };
    let _ = review_frame(vec![]);
    let pos = center(&review_frame(vec![]), "Close tab");
    let _ = review_frame(vec![Event::PointerMoved(pos), button(pos, true)]);
    assert!(!contains(
        &review_frame(vec![button(pos, false)]),
        Command::Close
    ));
    assert!(h.tabs.tabs.is_empty());
}
