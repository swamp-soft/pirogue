//! A workbench window owns its terminals, one monitor and a bounded view of
//! user-saved definitions. No state is inferred from untrusted screen text.
mod board;
mod editor;
mod event;
#[cfg(target_arch = "wasm32")]
mod web;

use super::{Icon, Monitor, Paint, Profile, Tab, Tabs, Terminal, Tone, color, monitor, w};
use crate::ui::{
    Intent, Page,
    style::{mix, mono, sans, strong},
};
use editor::{Dialog, Form};
use eframe::egui::{self, Align2, Color32, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use event::Notice;
pub(super) use event::{Live, marker};
use pirogue::clock::Instant;
use pirogue::{
    files::{bytes, clean, invalid, label},
    job::Job,
    lanes::{
        Budget, Client, Entry, Lane, Lease, Phase, Signal, Store, now_ms,
        telemetry::{Feed, Reading, Sample, Usage},
    },
};
use std::{collections::VecDeque, io, path::Path, time::Duration};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Pick {
    Saved(String),
    Tab(u64),
}

struct Started {
    lane: Lane,
    term: Terminal,
    lease: Lease,
    beside: Option<u64>,
}

#[derive(Default)]
pub(super) struct Board {
    entries: Vec<Entry>,
    loaded: bool,
    load: Option<Job<Vec<Entry>>>,
    updated: Option<Instant>,
    write: Option<Job<Option<Lane>>>,
    launch: Option<Job<Started>>,
    endings: Vec<Job<()>>,
    dialog: Option<Dialog>,
    selected: Option<Pick>,
    workspace: Option<String>,
    filter: String,
    detail: bool,
    error: Option<String>,
    storage_error: Option<String>,
    feed: Option<Feed>,
    roots: Vec<u32>,
    reading: Option<Reading>,
    monitor_error: Option<String>,
    retry: Option<Instant>,
    history: VecDeque<[Option<f32>; 3]>,
    notices: VecDeque<Notice>,
}

impl Board {
    pub(super) fn modal(&self) -> bool {
        self.dialog.is_some()
    }
    fn sample(&self) -> Option<&Sample> {
        self.reading
            .as_ref()
            .filter(|r| r.fresh())
            .map(|r| &r.sample)
    }
    fn busy(&self) -> bool {
        self.write.is_some() || self.launch.is_some()
    }
    fn refresh(&mut self) {
        self.load = None;
        self.updated = None;
    }
    fn read(&mut self, ctx: &egui::Context, enabled: bool) {
        if let Some(reply) = Job::poll(&mut self.load) {
            self.loaded = true;
            self.updated = Some(Instant::now());
            match reply {
                Ok(rows) => {
                    if let Some(Pick::Saved(id)) = &self.selected
                        && self.entries.is_empty()
                        && !rows.iter().any(|r| &r.lane.key == id)
                    {
                        self.error = Some(format!("No saved lane named {id}."));
                    }
                    self.entries = rows;
                    self.storage_error = None;
                }
                Err(e) => {
                    self.storage_error = Some(clean(&e.to_string()));
                    self.entries.clear();
                }
            }
        }
        if enabled
            && !self.busy()
            && self.load.is_none()
            && self
                .updated
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(1200))
        {
            self.load = Some(Job::start("read-lanes", |_| Store::local()?.list()));
        }
        if self.load.is_some() || self.busy() || !self.endings.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(40));
        } else if enabled {
            ctx.request_repaint_after(Duration::from_millis(850));
        }
    }

    fn save(&mut self, old: Option<Lane>, next: Lane) {
        if self.busy() {
            self.error = Some("Wait for the current lane update.".into());
            return;
        }
        self.error = None;
        self.write = Some(Job::start("save-lane", move |_| {
            Store::local()?.save(old.as_ref(), &next)?;
            Ok(Some(next))
        }));
    }
    fn remove(&mut self, old: Lane) {
        if self.busy() {
            return;
        }
        self.write = Some(Job::start("forget-lane", move |_| {
            Store::local()?.remove(&old)?;
            Ok(None)
        }));
    }
    pub(super) fn recolor(&mut self, t: &mut Tab, name: String, color: Option<[u8; 3]>) {
        if let Some(old) = &t.live.binding {
            let mut lane = old.clone();
            lane.title = name;
            lane.color = color;
            self.save(Some(old.clone()), lane);
        } else {
            t.name = name;
            t.color = color;
        }
    }
    pub(super) fn moved_out(&mut self, id: u64) {
        self.notices.retain(|n| n.tab != id);
        if self.selected == Some(Pick::Tab(id)) {
            self.selected = None;
            self.detail = false;
        }
        self.refresh();
    }
    pub(super) fn retire(&mut self, mut t: Tab) {
        self.notices.retain(|n| n.tab != t.id);
        let lease = t.live.lease.take();
        let (phase, code) = t.end_state();
        drop(t);
        if let Some(lease) = lease {
            self.finish(lease, phase, code);
        }
    }
    fn finish(&mut self, lease: Lease, phase: Phase, code: Option<i32>) {
        self.endings
            .push(Job::start("end-lane", move |_| lease.end(phase, code)));
    }
    fn commit(&mut self, tabs: &mut [Tab]) {
        let mut i = 0;
        while i < self.endings.len() {
            if let Some(result) = self.endings[i].try_result() {
                self.endings.swap_remove(i);
                if let Err(e) = result {
                    self.error = Some(clean(&e.to_string()));
                }
                self.refresh();
            } else {
                i += 1;
            }
        }
        if let Some(result) = Job::poll(&mut self.write) {
            match result {
                Ok(lane) => {
                    if let Some(lane) = &lane {
                        if let Some(row) = self.entries.iter_mut().find(|e| e.lane.key == lane.key)
                        {
                            row.lane = lane.clone();
                        }
                        if self
                            .workspace
                            .as_ref()
                            .is_some_and(|s| *s != lane.workspace)
                        {
                            self.workspace = Some(lane.workspace.clone());
                        }
                    }
                    self.selected = lane.map(|l| Pick::Saved(l.key));
                    if self.dialog.is_some() {
                        self.filter.clear();
                    }
                    self.dialog = None;
                    self.error = None;
                }
                Err(e) => {
                    let msg = clean(&e.to_string());
                    if let Some(Dialog::Edit(f)) = &mut self.dialog {
                        f.error = Some(msg);
                    } else {
                        self.error = Some(msg);
                        self.dialog = None;
                    }
                }
            }
            self.refresh();
        }
        for t in tabs {
            if let Some(l) = &mut t.live.binding
                && t.live.lease.is_some()
                && let Some(entry) = self
                    .entries
                    .iter()
                    .find(|e| e.lane.key == l.key && e.lane.same_target(l))
            {
                if &entry.lane != l {
                    t.name = entry.lane.title.clone();
                    t.color = entry.lane.color;
                    *l = entry.lane.clone();
                }
                if entry.status.phase == Phase::Live && t.live.pulse != entry.status.pulse {
                    t.live.pulse = entry.status.pulse;
                    if let Some(p) = t.live.pulse
                        && p.signal != Signal::Running
                    {
                        self.notify(t, p.signal.label(), p.signal == Signal::Failed);
                    }
                }
            }
        }
    }

    fn monitor(&mut self, watch: bool, tabs: &[Tab], wake: &crossbeam_channel::Sender<()>) {
        if !watch {
            self.feed = None;
            self.reading = None;
            self.history.clear();
            self.retry = None;
            self.monitor_error = None;
            return;
        }
        let roots = &mut self.roots;
        roots.clear();
        roots.extend(
            tabs.iter()
                .filter(|t| !t.term.exited() && t.monitor.is_none())
                .filter_map(|t| t.term.child_pid()),
        );
        roots.sort_unstable();
        roots.dedup();
        if self.feed.as_ref().is_some_and(|f| f.roots != *roots) {
            self.feed = None;
            self.reading = None;
        }
        if self.feed.is_none()
            && self
                .retry
                .is_none_or(|d| d.elapsed() >= Duration::from_secs(30))
        {
            match Feed::start(monitor::installed, roots.clone(), wake.clone()) {
                Ok(feed) => {
                    self.feed = Some(feed);
                    self.retry = None;
                    self.monitor_error = None;
                }
                Err(e) => self.monitor_failed(e),
            }
        }
        if let Some(reply) = self.feed.as_mut().and_then(Feed::poll) {
            match reply {
                Ok(reading) => {
                    let m = reading.sample.machine;
                    let ram = m
                        .available_bytes
                        .filter(|_| m.memory_bytes != 0)
                        .map(|b| 100. * (1. - (b as f32 / m.memory_bytes as f32)));
                    if self.history.len() >= 60 {
                        self.history.pop_front();
                    }
                    self.history.push_back([Some(m.cpu_pct), ram, m.gpu_pct]);
                    self.reading = Some(reading);
                    self.monitor_error = None;
                }
                Err(e) => self.monitor_failed(e),
            }
        }
    }
    fn monitor_failed(&mut self, e: io::Error) {
        self.feed = None;
        self.reading = None;
        self.monitor_error = Some(clean(&e.to_string()));
        self.retry = Some(Instant::now());
    }
}

impl Tabs {
    pub fn set_board(&mut self, id: Option<String>, workspace: Option<String>) {
        self.board.detail = id.is_some();
        self.board.selected = id.map(Pick::Saved);
        self.board.workspace = workspace;
    }
    pub fn committing(&self) -> bool {
        self.board.busy() || !self.board.endings.is_empty()
    }
    pub fn board_ready(&self) -> bool {
        self.board.loaded && (self.board.reading.is_some() || self.board.monitor_error.is_some())
    }
    pub fn board_status(&self) -> String {
        let open = self.tabs.iter().filter(|t| !t.term.exited()).count();
        format!(
            "{open} open    ·    {} saved    ·    Ctrl+Shift+L   lanes",
            self.board.entries.len()
        )
    }

    fn start_lane(&mut self, entry: Entry, p: Paint, beside: Option<u64>) {
        if self.board.busy() {
            return;
        }
        if self.tabs.len() >= 16 {
            self.board.error = Some("Close a tab before opening more than 16 sessions.".into());
            return;
        }
        let wake = self.wake.clone();
        let size = self.grid;
        let palette = p.palette();
        let osc52 = self.osc52;
        self.board.error = None;
        self.board.launch = Some(Job::start("launch-lane", move |control| {
            let (path, args) = entry.lane.program()?;
            control.check()?;
            let lease = Store::local()?.begin(&entry)?;
            let term = match Terminal::spawn(
                &path,
                args,
                &entry.lane.cwd,
                size,
                palette,
                wake,
                Some(&lease),
                osc52,
            ) {
                Ok(t) => t,
                Err(e) => {
                    let _ = lease.end(Phase::Exited, None);
                    return Err(e);
                }
            };
            Ok(Started {
                lane: entry.lane,
                term,
                lease,
                beside,
            })
        }));
    }

    pub fn poll_lanes(&mut self, ctx: &egui::Context, page: Page) -> bool {
        let board = page == Page::Lanes;
        let bound = self.tabs.iter().any(|t| t.live.lease.is_some());
        self.board
            .read(ctx, board || bound || self.board.write.is_some());
        self.board.commit(&mut self.tabs);
        self.board.monitor(board || bound, &self.tabs, &self.wake);
        self.events(ctx, page);
        let Some(result) = Job::poll(&mut self.board.launch) else {
            return false;
        };
        self.board.refresh();
        match result {
            Ok(Started {
                term,
                lane,
                lease,
                beside,
            }) => {
                self.initialized = true;
                self.pair = None;
                let profile = if lane.client == Client::Piro {
                    Profile::Piro
                } else {
                    Profile::System
                };
                self.add(Ok(term), &lane.cwd, profile, None, lane.title.clone(), None);
                let id = self.active;
                if let Some(tab) = self.current() {
                    tab.color = lane.color;
                    tab.live.binding = Some(lane);
                    tab.live.lease = Some(lease);
                }
                if let Some(other) = beside
                    && self.tabs.iter().any(|t| t.id == other)
                {
                    self.pair = Some(super::Pair {
                        ids: [other, id],
                        stacked: false,
                        fraction: 0.5,
                    });
                }
                self.board.dialog = None;
                ctx.request_repaint();
                true
            }
            Err(e) => {
                self.board.error = Some(clean(&e.to_string()));
                self.board.dialog = None;
                false
            }
        }
    }

    pub fn lanes(
        &mut self,
        ui: &mut Ui,
        p: Paint,
        root: &Path,
        enabled: bool,
        intent: &mut Option<Intent>,
    ) {
        let board = &mut self.board;
        let response = board.show(ui, p, root, &self.tabs, self.active, enabled);
        if let Some(action) = response {
            match action {
                board::Command::Focus(id) => {
                    self.choose(id);
                    *intent = Some(Intent::Page(Page::Terminal));
                }
                board::Command::Start(entry, beside) => self.start_lane(*entry, p, beside),
                board::Command::Monitor(view) => *intent = Some(Intent::Monitor(view)),
                board::Command::Rename(id) => {
                    self.edit_tab(id);
                    *intent = Some(Intent::Page(Page::Terminal));
                }
                board::Command::Pair(a, b) => {
                    self.pair = Some(super::Pair {
                        ids: [a, b],
                        stacked: false,
                        fraction: 0.5,
                    });
                    self.choose(b);
                    *intent = Some(Intent::Page(Page::Terminal));
                }
            }
        }
        if self.board.busy() {
            ui.ctx().request_repaint_after(Duration::from_millis(30));
        }
    }
}
