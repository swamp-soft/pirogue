//! The desktop's side of a restart: stopping and resuming every window's
//! tabs in the old Pirogue, rebuilding the windows in the new one, and
//! keeping input out of tabs while they are in flight. See `ui::restart`.
use super::{Desktop, Window, Windows, egui, hidden};
use crate::ui::{
    restart::{self, Manifest, Restart, Source, Step, Target, WindowPlan},
    style::{Theme, sans, strong},
    term::handoff::{Departure, Resumed, resume_runs},
    widgets as w,
};
use eframe::egui::{Context, Event, ViewportId};
use pirogue::{
    files::{clean, invalid},
    job::Job,
};
use std::{
    fs::File,
    io,
    os::windows::io::{FromRawHandle, RawHandle},
    time::{Duration, Instant},
};

/// The new Pirogue until it owns everything it was handed: it confirms once
/// every window has painted, then waits for the old Pirogue to exit before
/// it starts any session, owns any screenshot or takes back lane runs and the
/// launch socket. Until the old Pirogue exits it could still resume every
/// session, after a timeout of its own, so nothing here may touch them.
pub(super) struct Arrival {
    /// The old Pirogue until it has exited. The sessions run here after that.
    source: Option<Source>,
    painted: Painted,
    /// Tells the old Pirogue to exit.
    confirm: fn(&Source),
    /// When this Pirogue confirmed.
    confirmed: Option<Instant>,
    /// Lane runs to take back once the old Pirogue has exited.
    runs: Option<Vec<(String, String)>>,
    lanes: Option<Job<Resumed>>,
    /// A lock request queued before confirming, when the old Pirogue owned
    /// the launch socket.
    takeover: Option<crate::launch::Takeover>,
    /// When to stop waiting for the launch lock: another instance took it.
    deadline: Option<Instant>,
}

/// Which windows have painted: the number of each one's first frame, once it
/// was laid out. egui counts a frame when its ui pass ends, and eframe paints it
/// after that. If that fails it ends the app, so a window that finished a second
/// frame has painted its first.
#[derive(Default)]
struct Painted(Vec<(ViewportId, u64)>);

impl Painted {
    /// Note the current window's first frame.
    fn laid_out(&mut self, ctx: &Context) {
        let id = ctx.viewport_id();
        if !self.0.iter().any(|(w, _)| *w == id) {
            self.0.push((id, ctx.cumulative_frame_nr()));
        }
    }

    /// A minimized window is never painted, so once another one has been,
    /// it is not waited for.
    fn all(&self, ctx: &Context, mut windows: impl Iterator<Item = ViewportId>) -> bool {
        // A frame can take several passes, and each one gets here.
        let painted = |id: ViewportId| {
            self.0
                .iter()
                .any(|&(w, first)| w == id && ctx.cumulative_frame_nr_for(id) > first + 1)
        };
        self.0.iter().any(|&(id, _)| painted(id))
            && windows.all(|id| painted(id) || hidden(ctx, id))
    }
}

#[cfg(test)]
impl Arrival {
    /// Just after a restart. This process stands in for an old Pirogue that never exits.
    pub(super) fn new() -> Self {
        Self {
            source: Some(Source::open(std::process::id()).unwrap()),
            painted: Painted::default(),
            confirm: |_| (),
            confirmed: None,
            runs: None,
            lanes: None,
            takeover: None,
            deadline: None,
        }
    }

    pub(super) fn confirmed(&self) -> bool {
        self.confirmed.is_some()
    }
}

/// How often to look for the old Pirogue's exit, or for the launch lock.
const POLL: Duration = Duration::from_millis(50);

/// How long the old Pirogue may take to close before the new one says it is
/// waiting, and before it says how to recover.
const QUIET: Duration = Duration::from_secs(3);
const STUCK: Duration = Duration::from_secs(15);

/// How long the launch lock may take once the old Pirogue has exited.
const TAKEOVER: Duration = Duration::from_secs(10);

/// The old Pirogue's launch lock, if the value names an open disk file.
fn inherited(value: u64) -> Option<File> {
    use windows::Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::{FILE_TYPE_DISK, GetFileType},
    };
    let raw = value as usize as RawHandle;
    // SAFETY: only queries the type of the handle value the parent sent.
    let disk = unsafe { GetFileType(HANDLE(raw)) } == FILE_TYPE_DISK;
    // SAFETY: the old Pirogue duplicated this handle into this process for
    // this purpose only. Nothing else here owns or closes it.
    disk.then(|| unsafe { File::from_raw_handle(raw) })
}

/// While tabs are in flight, nothing typed, pasted, dropped or clicked may
/// reach them, and no window may close.
pub(super) fn hold_input(ctx: &Context) {
    let id = ctx.viewport_id();
    ctx.input_mut(|i| {
        i.events
            .retain(|e| matches!(e, Event::PointerMoved(_) | Event::WindowFocused(_)));
        i.raw.dropped_files.clear();
        i.raw.hovered_files.clear();
        if let Some(viewport) = i.raw.viewports.get_mut(&id) {
            viewport.events.clear();
        }
    });
    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
}

pub(super) fn overlay(ctx: &Context, theme: Theme, message: &str) {
    let p = theme.paint();
    egui::Modal::new(egui::Id::unique(("pirogue-restart", ctx.viewport_id())))
        .frame(w::card(p, 22))
        .show(ctx, |ui| {
            ui.set_width(340_f32.min(ctx.content_rect().width() - 64.));
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(17.).color(p.accent));
                ui.label(
                    egui::RichText::new("Restarting Pirogue")
                        .font(strong(16.))
                        .color(p.text),
                );
            });
            ui.add_space(6.);
            ui.label(
                egui::RichText::new(message)
                    .font(sans(13.))
                    .color(p.secondary),
            );
            ui.add_space(2.);
            w::caption(ui, p, "Your programs keep running.");
        });
    ctx.request_repaint_after(Duration::from_millis(30));
}

/// Ask every window for a frame. The root is always among them: it runs
/// `App::logic`, which polls even when nothing is painted.
fn repaint(ctx: &Context, live: &[Window], after: Duration) {
    for id in live.iter().map(|w| w.id).chain([ViewportId::ROOT]) {
        ctx.request_repaint_after_for(after, id);
    }
}

impl Windows {
    pub(super) fn restarting(&self) -> bool {
        self.restart.is_some()
    }

    /// What the new Pirogue shows while the old one has not closed. Only the
    /// old one's exit makes taking over safe, since until then it could still
    /// resume every session. Once it has ended, every session is held here,
    /// so ending a stuck one in Task Manager loses nothing.
    pub(super) fn arrival_message(&self) -> Option<String> {
        let arrival = self.arrival.as_ref()?;
        let pid = arrival.source.as_ref()?.pid();
        let waited = arrival.confirmed?.elapsed();
        if waited < QUIET {
            None
        } else if waited < STUCK {
            Some("Waiting for the previous Pirogue to close.".into())
        } else {
            Some(format!(
                "The previous Pirogue (process {pid}) has not closed. If it stays stuck, end it in Task Manager."
            ))
        }
    }

    /// Whether input must be held: tabs are leaving, or arrived tabs have
    /// not started yet.
    pub(super) fn holding(&self) -> bool {
        self.restart.is_some() || self.arrival.as_ref().is_some_and(|a| a.source.is_some())
    }

    fn refuse_restart(&mut self, index: usize, why: &str) {
        let index = index.min(self.live.len() - 1);
        let app = &mut self.live[index].app;
        app.page = super::Page::Terminal;
        app.terminals.warning(&pirogue::files::clean(why));
    }

    /// Why no restart can start right now, if it cannot.
    fn restart_hold(&self) -> Option<String> {
        if self.drag.is_some() {
            return Some("Finish moving the tab first.".into());
        }
        if self.arrival.is_some() {
            return Some("Pirogue is still taking over from the previous version.".into());
        }
        self.live.iter().find_map(|w| {
            if !w.available(0) {
                return Some(format!("Finish what is open in window {} first.", w.number));
            }
            w.app.terminals.hold_reason()
        })
    }

    pub(super) fn request_restart(&mut self, ctx: &Context, target: Target, index: usize) {
        if self.restart.is_some() {
            return;
        }
        if let Some(why) = self.restart_hold() {
            self.refuse_restart(index, &format!("Restart canceled. {why}"));
            return;
        }
        self.restart = Some(Restart::begin(target, index));
        // Nothing else may ask for a frame, and every frame polls.
        repaint(ctx, &self.live, Duration::ZERO);
    }

    pub(super) fn poll_restart(&mut self, ctx: &Context) {
        let Some(restart) = self.restart.as_mut() else {
            return;
        };
        match restart.poll() {
            Step::Wait => repaint(ctx, &self.live, Duration::from_millis(30)),
            Step::Depart => self.depart(),
            Step::Exit => {
                // Programs that ended close their lane runs here. Every moved
                // tab, its lane run and its files now belong to the new
                // Pirogue, so nothing may be dropped or recorded on the way
                // out: exit skips every destructor.
                for w in &mut self.live {
                    w.app.terminals.end_exited();
                }
                std::process::exit(0);
            }
            Step::Resume(origin, why, back) => {
                self.restart = None;
                for (i, departures) in back {
                    if let Some(w) = self.live.get_mut(i) {
                        w.app.terminals.resume(departures);
                    }
                }
                self.refuse_restart(origin, &why);
                repaint(ctx, &self.live, Duration::ZERO);
            }
        }
    }

    /// Stop every window's tabs and send them, or put everything back.
    fn depart(&mut self) {
        let Some(restart) = self.restart.take() else {
            return;
        };
        let mut why = self.restart_hold();
        let mut windows = Vec::with_capacity(self.live.len());
        if why.is_none() {
            for i in 0..self.live.len() {
                match self.live[i].app.terminals.depart() {
                    Ok(departures) => {
                        let plan = self.live[i].plan(&departures);
                        windows.push((i, plan, departures));
                    }
                    Err(e) => {
                        why = Some(pirogue::files::clean(&e.to_string()));
                        break;
                    }
                }
            }
        }
        // The worker gets its own handle to the launch lock.
        let lock = match self.inbox.as_ref().and_then(|i| i.lock()) {
            Some(h) if why.is_none() => match h.try_clone_to_owned() {
                Ok(owned) => Some(owned),
                Err(e) => {
                    why = Some(clean(&e.to_string()));
                    None
                }
            },
            _ => None,
        };
        match why {
            None => {
                self.restart = Some(restart.move_tabs(windows, lock, self.persist));
            }
            Some(why) => {
                for (i, _, departures) in windows {
                    self.live[i].app.terminals.resume(departures);
                }
                let origin = restart.cancel();
                self.refuse_restart(origin, &format!("Restart canceled. {why}"));
            }
        }
    }

    /// Note the current window's first frame. `settle` asks for the next one.
    pub(super) fn laid_out(&mut self, ctx: &Context) {
        if let Some(arrival) = self.arrival.as_mut() {
            arrival.painted.laid_out(ctx);
        }
    }

    /// Confirm once every window has painted, so a build that cannot open or
    /// paint one is refused while the old Pirogue can still resume. Then wait
    /// for the old Pirogue to exit and take everything over. This runs from
    /// `App::logic`, which eframe calls even when a late redraw skips the ui
    /// pass. Nothing here blocks.
    pub(super) fn settle(&mut self, ctx: &Context) {
        let Some(arrival) = self.arrival.as_mut() else {
            return;
        };
        let mut finished = None;
        if let Some(source) = &arrival.source {
            if arrival.confirmed.is_none() {
                if !arrival.painted.all(ctx, self.live.iter().map(|w| w.id)) {
                    repaint(ctx, &self.live, POLL);
                    return;
                }
                (arrival.confirm)(source);
                arrival.confirmed = Some(Instant::now());
            }
            if source.running() {
                // Every window says what it is waiting for.
                repaint(ctx, &self.live, POLL);
                return;
            }
            // The old Pirogue has exited, so no other process can resume
            // these sessions. Only now may this one read their output,
            // answer their programs and own their files.
            arrival.source = None;
            repaint(ctx, &self.live, Duration::ZERO);
            pirogue::terminal::pty::provisional(false);
            let _ = std::panic::take_hook();
            for w in &mut self.live {
                w.app.terminals.activate();
            }
            arrival.deadline = Some(Instant::now() + TAKEOVER);
            if let Some(runs) = arrival.runs.take() {
                let wanted = self
                    .live
                    .iter()
                    .flat_map(|w| w.app.terminals.lane_runs(&runs))
                    .collect();
                arrival.lanes = resume_runs(wanted);
            }
        }
        if let Some(job) = &mut arrival.lanes
            && let Some(result) = job.try_result()
        {
            arrival.lanes = None;
            finished = Some(result);
        }
        if let Some(takeover) = &mut arrival.takeover {
            match takeover.poll() {
                Some(host) => {
                    arrival.takeover = None;
                    self.inbox = host.and_then(|h| h.start(ctx.clone()).ok());
                }
                // Another instance holds the namespace. Dropping the request
                // withdraws it, and this workbench simply hosts no launches.
                None if arrival.deadline.is_some_and(|d| Instant::now() >= d) => {
                    arrival.takeover = None;
                }
                None => (),
            }
        }
        if arrival.lanes.is_none() && arrival.takeover.is_none() {
            self.arrival = None;
        } else {
            ctx.request_repaint_after(POLL);
        }
        match finished {
            Some(Ok(resumed)) => {
                // Sessions keep their IDs when tabs move between windows.
                let mut rest = resumed;
                for w in &mut self.live {
                    rest = w.app.terminals.attach_runs(rest);
                }
                if let Some(w) = self.live.first_mut() {
                    w.app.terminals.end_runs(rest);
                }
            }
            Some(Err(e)) => {
                if let Some(w) = self.live.first_mut() {
                    w.app.terminals.warning(&clean(&e.to_string()));
                }
            }
            None => (),
        }
    }
}

impl Window {
    fn plan(&self, departures: &[Departure]) -> WindowPlan {
        let geometry = &self.app.geometry;
        let position = geometry.position.map(|p| [p.x, p.y]);
        let size = Some([geometry.size.x, geometry.size.y]);
        let maximized = geometry.maximized;
        let title = self
            .title
            .strip_suffix(" · Pirogue")
            .filter(|_| self.app.capture.is_none())
            .map(str::to_owned);
        WindowPlan {
            title,
            theme: self.app.theme.id().to_owned(),
            native: self.native,
            root: self.app.root.clone(),
            position,
            size,
            maximized,
            layout: self.app.terminals.layout(departures),
            osc52: self.app.terminals.osc52,
            prefs: self
                .app
                .remember()
                .entries()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
            shot: self.app.qa_after.clone(),
            tabs: Vec::new(),
        }
    }
}

impl Desktop {
    /// Rebuild the old Pirogue's windows around its live sessions. Any
    /// failure tells the old Pirogue to resume and exits at once: unwinding
    /// would drop adopted tabs and delete the screenshot files they own.
    pub fn arrive(cc: &eframe::CreationContext<'_>, manifest: Manifest, source: Source) -> Self {
        let refuse = |e: io::Error| -> ! { restart::refuse(&clean(&e.to_string())) };
        let runs = manifest.windows.iter().flat_map(WindowPlan::runs).collect();
        let launch = manifest.launch.map(inherited);
        let mut plans = manifest.windows.into_iter();
        let Some(first) = plans.next() else {
            refuse(invalid("No windows to restore"))
        };
        let mut desktop = Self::new(cc, first.options(), None);
        desktop.persist = manifest.persist;
        {
            let mut state = desktop.state.lock().unwrap();
            state.persist = manifest.persist;
            state.live[0].adopt(first).unwrap_or_else(|e| refuse(e));
            for plan in plans {
                let Some(index) = state.spawn(&cc.egui_ctx, plan.options()) else {
                    refuse(invalid("Too many windows to restore"))
                };
                if plan.maximized {
                    let window = &mut state.live[index];
                    window.builder = window.builder.clone().with_maximized(true);
                }
                state.live[index].adopt(plan).unwrap_or_else(|e| refuse(e));
            }
            state.arrival = Some(Arrival {
                source: Some(source),
                painted: Painted::default(),
                confirm: restart::confirm,
                confirmed: None,
                runs: Some(runs),
                lanes: None,
                // Queued before confirming, so the request waits in the
                // kernel before the old Pirogue can exit and release its lock.
                takeover: launch.and_then(crate::launch::Takeover::queue),
                deadline: None,
            });
        }
        desktop
    }
}

impl Window {
    fn adopt(&mut self, plan: WindowPlan) -> io::Result<()> {
        let app = &mut self.app;
        app.capture = plan.shot.map(crate::ui::Capture::new);
        let palette = app.theme.paint().palette();
        app.terminals.arrive(plan.tabs, plan.layout, palette)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{RawInput, ViewportInfo};

    /// Run one frame of a window, in as many passes as asked.
    fn frame(ctx: &Context, id: ViewportId, passes: usize, mut each: impl FnMut(&Context)) {
        ctx.options_mut(|o| o.max_passes = passes.try_into().unwrap());
        let mut input = RawInput {
            viewport_id: id,
            ..Default::default()
        };
        input.viewports.insert(id, ViewportInfo::default());
        let mut left = passes;
        let _ = crate::ui::style::headless(ctx, input, |ui| {
            left -= 1;
            if left > 0 {
                ui.ctx().request_discard("another pass");
            }
            each(ui.ctx());
        });
        assert_eq!(left, 0);
    }

    fn minimize(ctx: &Context, id: ViewportId) {
        let mut input = RawInput::default();
        input.viewports.entry(id).or_default().minimized = Some(true);
        let _ = ctx.run_logic(&input, |_| {});
    }

    #[test]
    fn a_restart_waits_until_every_window_has_painted() {
        let ctx = Context::default();
        let (root, second) = (ViewportId::ROOT, ViewportId::from_hash_of("second"));
        let mut painted = Painted::default();
        let all = |painted: &Painted, ctx: &Context| painted.all(ctx, [root, second].into_iter());
        assert!(!all(&painted, &ctx));

        // A frame is painted after its last pass, and nothing says so until the next one is
        // finished.
        for _ in 0..2 {
            assert!(!painted.all(&ctx, [root].into_iter()));
            frame(&ctx, root, 2, |ctx| {
                painted.laid_out(ctx);
                assert!(!painted.all(ctx, [root].into_iter()));
            });
        }
        assert!(painted.all(&ctx, [root].into_iter()));
        assert!(!all(&painted, &ctx), "The second window never painted");

        for _ in 0..2 {
            assert!(!all(&painted, &ctx));
            frame(&ctx, second, 1, |ctx| painted.laid_out(ctx));
        }
        assert!(all(&painted, &ctx));
    }

    #[test]
    fn a_restart_does_not_wait_for_a_minimized_window_to_paint() {
        let ctx = Context::default();
        let (root, second) = (ViewportId::ROOT, ViewportId::from_hash_of("second"));
        let mut painted = Painted::default();
        minimize(&ctx, second);
        assert!(
            !painted.all(&ctx, [second].into_iter()),
            "Nothing has shown that this build can paint"
        );
        for _ in 0..2 {
            frame(&ctx, root, 1, |ctx| painted.laid_out(ctx));
        }
        assert!(!painted.all(&ctx, [root, second].into_iter()));
        minimize(&ctx, second);
        assert!(painted.all(&ctx, [root, second].into_iter()));
    }
}
