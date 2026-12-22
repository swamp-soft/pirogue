//! Closing and hiding whole windows, without showing any. The passes come in the order eframe runs
//! them, with real programs behind PTYs.
use super::*;
use crate::ui::{keyboard_tests::program, style::headless};
use egui::{RawInput, Rect, ViewportEvent, ViewportInfo, vec2};
use std::time::{Duration, Instant};

struct Host {
    ctx: Context,
    desktop: Desktop,
    frame: eframe::Frame,
    root: tempfile::TempDir,
}

impl Host {
    /// One window, with a program waiting for input or with nothing running.
    fn open(live: bool) -> Self {
        pirogue::initialize_process().unwrap();
        let root = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        ctx.set_embed_viewports(false);
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let desktop = Desktop::new(&cc, options(&root, live), None);
        let mut host = Self {
            ctx,
            desktop,
            frame: eframe::Frame::_new_kittest(),
            root,
        };
        host.start(ROOT, live);
        host
    }

    /// Another window beside the first.
    fn add(&mut self, live: bool) -> Id {
        let opts = options(&self.root, live);
        let mut state = self.desktop.state.lock().unwrap();
        let index = state.spawn(&self.ctx, opts).unwrap();
        let id = state.live[index].id;
        drop(state);
        self.start(id, live);
        id
    }

    /// Draw a window until its program waits for input.
    fn start(&mut self, id: Id, live: bool) {
        let start = Instant::now();
        loop {
            self.draw(id, &[]);
            if !live || self.with(id, |app| app.terminals.text().contains("ask1")) {
                return;
            }
            assert!(
                start.elapsed() < pirogue::PATIENCE,
                "The program never asked"
            );
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    fn with<T>(&self, id: Id, read: impl FnOnce(&Workbench) -> T) -> T {
        let state = self.desktop.state.lock().unwrap();
        read(&state.live[state.index(id).unwrap()].app)
    }

    /// Every window's number, with the root window's first.
    fn windows(&self) -> Vec<u64> {
        let state = self.desktop.state.lock().unwrap();
        let mut list: Vec<_> = state
            .live
            .iter()
            .map(|w| (w.id != ROOT, w.number))
            .collect();
        list.sort_unstable();
        list.into_iter().map(|(_, number)| number).collect()
    }

    /// What the system says about each window: the ones named here differ from a plain visible one.
    fn input(&self, id: Id, reports: &[(Id, ViewportInfo)]) -> RawInput {
        let mut input = RawInput {
            viewport_id: id,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900., 600.))),
            ..Default::default()
        };
        for window in &self.desktop.state.lock().unwrap().live {
            input.viewports.insert(window.id, report(false, false));
        }
        input.viewports.extend(reports.iter().cloned());
        input
    }

    /// A pass that paints. Returns the commands for each window.
    fn draw(&mut self, id: Id, reports: &[(Id, ViewportInfo)]) -> Vec<(Id, Cmd)> {
        let input = self.input(id, reports);
        let (desktop, frame) = (&mut self.desktop, &mut self.frame);
        let out = headless(&self.ctx, input, |ui| {
            if id == ROOT {
                desktop.logic(ui.ctx(), frame);
                desktop.ui(ui, frame);
            } else {
                desktop.state.lock().unwrap().draw(ui, None);
            }
        });
        out.viewport_output
            .into_iter()
            .flat_map(|(id, out)| out.commands.into_iter().map(move |cmd| (id, cmd)))
            .collect()
    }

    /// A pass without painting, as when no window is visible.
    fn logic(&mut self, reports: &[(Id, ViewportInfo)]) -> Vec<(Id, Cmd)> {
        let input = self.input(ROOT, reports);
        let (desktop, frame) = (&mut self.desktop, &mut self.frame);
        let out = self.ctx.run_logic(&input, |ctx| desktop.logic(ctx, frame));
        out.viewport_commands
            .into_iter()
            .flat_map(|(id, list)| list.into_iter().map(move |cmd| (id, cmd)))
            .collect()
    }
}

fn options(root: &tempfile::TempDir, live: bool) -> Options {
    let mut opts = Options::at(root.path().to_owned());
    if live {
        opts.command = Some(program());
    } else {
        opts.page = Page::Files;
    }
    opts
}

fn report(minimized: bool, close: bool) -> ViewportInfo {
    ViewportInfo {
        minimized: Some(minimized),
        occluded: Some(false),
        events: if close {
            vec![ViewportEvent::Close]
        } else {
            vec![]
        },
        ..Default::default()
    }
}

/// The commands that bring a window back.
fn restored(commands: &[(Id, Cmd)], id: Id) -> bool {
    [Cmd::Minimized(false), Cmd::Focus]
        .into_iter()
        .all(|cmd| commands.contains(&(id, cmd)))
}

fn cancelled(commands: &[(Id, Cmd)]) -> bool {
    commands.contains(&(ROOT, Cmd::CancelClose))
}

#[test]
fn closing_a_minimized_window_brings_it_back_to_ask_about_its_programs() {
    let mut host = Host::open(true);
    let out = host.logic(&[(ROOT, report(true, true))]);
    assert!(cancelled(&out), "eframe would end the app: {out:?}");
    assert!(restored(&out, ROOT), "{out:?}");
    assert!(host.with(ROOT, |app| app.terminals.closing()));

    // The question stays when the window is drawn again.
    host.draw(ROOT, &[]);
    assert!(host.with(ROOT, |app| app.terminals.closing()));
    assert_eq!(host.windows(), [1]);
}

#[test]
fn closing_a_minimized_window_with_nothing_running_ends_the_app() {
    let mut host = Host::open(false);
    let out = host.logic(&[(ROOT, report(true, true))]);
    assert!(!cancelled(&out), "{out:?}");
    assert!(!restored(&out, ROOT), "{out:?}");
}

/// A launch from another Pirogue would lose its tab when the app ends.
#[test]
fn the_last_window_takes_no_launches_once_it_may_close() {
    let mut host = Host::open(false);
    let available = |host: &Host| host.desktop.state.lock().unwrap().live[0].available(1);
    assert!(available(&host));
    let out = host.draw(ROOT, &[(ROOT, report(false, true))]);
    assert!(!cancelled(&out), "{out:?}");
    assert!(!available(&host));

    // It can still be there on the next pass, and then nobody is closing it.
    host.draw(ROOT, &[]);
    assert!(available(&host));
}

#[test]
fn another_minimized_window_comes_back_to_answer_for_itself() {
    let mut host = Host::open(true);
    let second = host.add(true);
    let out = host.logic(&[(ROOT, report(true, false)), (second, report(true, true))]);
    assert!(restored(&out, second), "{out:?}");
    assert!(!restored(&out, ROOT), "{out:?}");
    assert!(!host.with(ROOT, |app| app.terminals.closing()));

    // eframe keeps the request until the window is drawn.
    let out = host.draw(second, &[(second, report(false, true))]);
    assert!(out.contains(&(second, Cmd::CancelClose)), "{out:?}");
    assert!(host.with(second, |app| app.terminals.closing()));
    assert_eq!(host.windows(), [1, 2]);
}

/// Nothing has to be asked, so the window doesn't come back only to disappear.
#[test]
fn another_minimized_window_with_nothing_running_closes_at_once() {
    let mut host = Host::open(true);
    let second = host.add(false);
    let out = host.logic(&[(ROOT, report(true, false)), (second, report(true, true))]);
    assert_eq!(host.windows(), [1]);
    // The root window is not drawn, and until it is the other one's native window stays.
    assert!(out.contains(&(second, Cmd::Visible(false))), "{out:?}");
    assert!(!restored(&out, second), "{out:?}");
    assert!(!restored(&out, ROOT), "{out:?}");
    assert!(!cancelled(&out), "{out:?}");
}

/// The taskbar can close a window that is behind another one.
#[test]
fn a_window_that_asks_before_it_closes_comes_to_the_front() {
    let mut host = Host::open(true);
    let second = host.add(true);
    for id in [ROOT, second] {
        for focused in [true, false] {
            let close = ViewportInfo {
                focused: Some(focused),
                ..report(false, true)
            };
            let out = host.draw(id, &[(id, close)]);
            assert!(out.contains(&(id, Cmd::CancelClose)), "{out:?}");
            assert!(host.with(id, |app| app.terminals.closing()));
            assert_eq!(restored(&out, id), !focused, "{out:?}");
        }
    }
}

#[test]
fn a_tab_is_not_dropped_into_a_hidden_window() {
    let mut host = Host::open(false);
    let second = host.add(false);
    let at = |left: f32, minimized, occluded| ViewportInfo {
        inner_rect: Some(Rect::from_min_size(egui::pos2(left, 0.), vec2(900., 600.))),
        minimized,
        occluded,
        ..Default::default()
    };
    let shown = |left| at(left, Some(false), Some(false));
    host.draw(ROOT, &[(ROOT, shown(0.)), (second, shown(1000.))]);
    host.draw(second, &[(ROOT, shown(0.)), (second, shown(1000.))]);
    for (hidden, info) in [
        (false, shown(1000.)),
        (true, at(1000., Some(true), Some(false))),
        // Wayland doesn't say which windows are minimized, only which ones can't be seen.
        (true, at(1000., None, Some(true))),
    ] {
        let input = host.input(ROOT, &[(second, info)]);
        let _ = host.ctx.run_logic(&input, |_| {});
        let state = host.desktop.state.lock().unwrap();
        let target = state.destination(&host.ctx, 0, egui::pos2(1400., 300.));
        match target {
            Some(drag::Target::Window(id, _)) => assert!(id == second && !hidden),
            Some(drag::Target::New(spot)) => {
                let spot = spot.unwrap();
                assert!(hidden);
                assert_eq!((spot.corner, spot.scale), (egui::pos2(1310., 232.), 1.));
            }
            None => panic!("There is somewhere to drop the tab"),
        }
    }
}

/// The window that takes the root's place is drawn in the same pass, which still has the request.
#[test]
fn closing_the_first_window_leaves_the_others_alone() {
    let mut host = Host::open(false);
    host.add(true);
    let out = host.draw(ROOT, &[(ROOT, report(false, true))]);
    assert!(cancelled(&out), "eframe would end the app: {out:?}");
    assert_eq!(host.windows(), [2]);
    assert!(host.with(ROOT, |app| app.terminals.text().contains("ask1")));
    assert!(!host.with(ROOT, |app| app.terminals.closing()));
}

/// Its place is known in points of its own display, which can have another scale.
#[test]
fn a_window_that_takes_the_roots_place_stays_where_it_was() {
    let mut host = Host::open(false);
    let second = host.add(false);
    let at = |left: f32, scale, close| ViewportInfo {
        native_pixels_per_point: Some(scale),
        inner_rect: Some(Rect::from_min_size(
            egui::pos2(left, 100.),
            vec2(900., 600.),
        )),
        outer_rect: Some(Rect::from_min_size(
            egui::pos2(left, 100.),
            vec2(900., 600.),
        )),
        ..report(false, close)
    };
    let out = host.draw(
        ROOT,
        &[(ROOT, at(0., 1., true)), (second, at(1346., 1.5, false))],
    );
    let place = if cfg!(target_os = "macos") {
        egui::pos2(1346., 100.)
    } else {
        egui::pos2(2019., 150.)
    };
    assert!(out.contains(&(ROOT, Cmd::OuterPosition(place))), "{out:?}");
    assert!(
        out.contains(&(ROOT, Cmd::InnerSize(vec2(900., 600.)))),
        "{out:?}"
    );
}

/// A build that can't paint one of its windows must be refused while the old Pirogue still runs.
#[cfg(windows)]
#[test]
fn a_restart_is_confirmed_once_every_window_has_painted() {
    let mut host = Host::open(false);
    let second = host.add(false);
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    host.ctx
        .set_repaint_observer(move |info| seen.lock().unwrap().push(info.viewport_id));
    host.desktop.state.lock().unwrap().arrival = Some(restart::Arrival::new());
    let confirmed = |host: &mut Host| {
        asked.lock().unwrap().clear();
        host.logic(&[]);
        let state = host.desktop.state.lock().unwrap();
        state.arrival.as_ref().unwrap().confirmed()
    };
    // The second frame shows that the first was painted.
    for id in [ROOT, ROOT, second, second] {
        assert!(!confirmed(&mut host));
        let asked = asked.lock().unwrap();
        assert!(asked.contains(&ROOT) && asked.contains(&second));
        drop(asked);
        host.draw(id, &[]);
    }
    assert!(confirmed(&mut host));
}

#[test]
fn a_window_that_takes_the_minimized_roots_place_is_not_minimized() {
    let mut host = Host::open(false);
    host.add(true);
    let out = host.logic(&[(ROOT, report(true, true))]);
    assert!(cancelled(&out), "eframe would end the app: {out:?}");
    assert!(restored(&out, ROOT), "{out:?}");
    assert_eq!(host.windows(), [2]);
}
