mod close;
mod color;
mod compose;
#[cfg(windows)]
pub(crate) mod handoff;
mod interaction;
mod lanes;
mod links;
mod paste;
pub(super) mod paste_key;
mod render;
mod script;
mod strip;
#[cfg(test)]
mod tests;
pub(super) mod transfer;
#[cfg(target_arch = "wasm32")]
mod web;
mod weblinks;

use crate::ui::{
    icon::Icon,
    monitor::{self, Monitor},
    style::{Paint, mono, strong},
    widgets::{self as w, Tone},
};
use alacritty_terminal::{grid::Scroll, term::TermMode};
use eframe::egui::{
    self, Align, Align2, Key, Layout, Modifiers, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};
use interaction::{Pointer, Surface};
use pirogue::{
    files::clean,
    terminal::{Palette, Profile, Retint, Size, Terminal, input},
};
use render::{Grid, Renderer};
use std::path::{Path, PathBuf};

enum Draft {
    Text(String),
    Path(PathBuf),
}

struct Tab {
    id: u64,
    profile: Profile,
    root: PathBuf,
    name: String,
    color: Option<[u8; 3]>,
    monitor: Option<Monitor>,
    term: Terminal,
    live: lanes::Live,
    renderer: Renderer,
    /// Theme colours for app-chosen colours, rebuilt when the theme changes.
    retint: Option<(Palette, Retint)>,
    pointer: Pointer,
    links: links::Links,
    clipboard: paste::Flow,
    error: Option<String>,
    review: Option<paste::Review>,
    composer: compose::Composer,
    draft: Option<Draft>,
    ime: String,
    focus: bool,
    osc52: bool,
}

impl Tab {
    fn title(&self) -> String {
        if self.term.exited() {
            format!("{}  {}  ·  ended", self.id, self.name)
        } else {
            format!("{}  {}", self.id, self.name)
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn show(
        &mut self,
        ui: &mut Ui,
        p: Paint,
        points: f32,
        active: bool,
        enabled: bool,
        split: bool,
        themed: bool,
    ) {
        let window_focused = ui.input(|i| i.focused);
        let focused = active && enabled && window_focused && !egui::Popup::is_any_open(ui.ctx());
        let had_focus = self.focus;
        self.focus(focused);
        self.program_clipboard(ui.ctx());
        self.clipboard.show(ui, p);
        self.read_prompt(ui, p);
        let mut rect = ui.available_rect_before_wrap();
        if let Some(error) = self.error.clone() {
            ui.horizontal(|ui| {
                if w::tool(ui, p, Icon::Close, "Dismiss").clicked() {
                    self.error = None;
                }
                ui.colored_label(p.rose, error);
            });
            rect.min.y = ui.cursor().top();
        }
        let exited = self.term.exited();
        if exited {
            rect.max.y -= 31.;
        }
        if split {
            ui.painter().rect_stroke(
                rect,
                5.,
                Stroke::new(1_f32, if active { p.accent } else { p.line }),
                StrokeKind::Inside,
            );
            rect = rect.shrink(6.);
        }
        if rect.width() < 45. || rect.height() < 32. {
            self.cancel_pending_paste("Paste canceled because the terminal pane is too small.");
            return;
        }
        let (size, cell) = render::dimensions(ui.painter(), rect, points);
        self.term.resize(size);
        let palette = p.palette();
        self.term.palette(palette);
        self.pointer.painted = self.term.display.selection.is_some();
        self.term.refresh();
        if self.draft.is_some()
            && self.term.display.text().contains(" >")
            && let Some(draft) = self.draft.take()
        {
            match draft {
                Draft::Text(s) => self.paste(&s),
                Draft::Path(path) => self.drop_paths(ui.ctx(), vec![path]),
            }
        }
        let response = ui.interact(rect, ui.scope_id().with(self.id), Sense::click_and_drag());
        // Tab belongs to the program. Without this, egui moves its own focus to a button, and that
        // button takes the next Enter or Space. egui drops the focus under a dialog by itself, but
        // not under a menu, which needs the same keys.
        ui.memory_mut(|m| {
            if focused {
                m.request_focus(response.id);
                m.set_focus_lock_filter(
                    response.id,
                    egui::EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                );
            } else if had_focus {
                m.surrender_focus(response.id);
            }
        });
        self.interact(
            ui,
            Surface {
                rect,
                cell,
                response: &response,
                focused,
                enabled,
            },
        );
        let paste_enabled = enabled && !self.composer.open;
        let paste_focused =
            active && paste_enabled && window_focused && !egui::Popup::is_any_open(ui.ctx());
        self.poll_paste(
            ui.ctx(),
            active && paste_enabled,
            paste_focused,
            window_focused,
        );
        self.term.refresh();
        let painter = ui.painter().with_clip_rect(rect);
        if !themed {
            self.retint = None;
        } else if self.retint.as_ref().is_none_or(|(old, _)| *old != palette) {
            self.retint = Some((palette, Retint::new(&palette)));
        }
        let grid = Grid {
            painter: &painter,
            cell,
            rect,
            points,
            p,
            palette: &palette,
            retint: self.retint.as_ref().map(|(_, r)| r),
        };
        self.renderer.show(&grid, &mut self.term.display, focused);
        self.paint_link(ui, &painter, &response, rect, cell, p.accent);
        if focused && let Some((r, c, _)) = self.term.display.cursor {
            let (c, _) = script::point(
                &self.term.display,
                r,
                c,
                alacritty_terminal::index::Side::Left,
            );
            let pos = rect.min + vec2(c as f32 * cell.x, r as f32 * cell.y);
            ui.output_mut(|o| {
                o.ime = Some(egui::output::IMEOutput {
                    purpose: egui::IMEPurpose::Terminal,
                    should_interrupt_composition: false,
                    rect,
                    cursor_rect: Rect::from_min_size(pos, cell),
                })
            });
            if !self.ime.is_empty() {
                let galley = painter.layout_no_wrap(self.ime.clone(), mono(points), p.text);
                let box_rect = Rect::from_min_size(pos, galley.size());
                painter.rect_filled(box_rect, 0, p.raised);
                painter.galley(pos, galley, p.text);
                painter.hline(
                    box_rect.x_range(),
                    box_rect.bottom(),
                    Stroke::new(1_f32, p.accent),
                );
            }
        }
        let d = &self.term.display;
        if d.history > 0 && (response.hovered() || d.offset > 0) {
            let total = d.history + d.lines.len();
            let h = (rect.height() * d.lines.len() as f32 / total as f32).max(15.);
            let y = rect.bottom() - h - (rect.height() - h) * d.offset as f32 / d.history as f32;
            let handle = Rect::from_min_size(pos2(rect.right() - 5., y), vec2(5., h));
            painter.rect_filled(handle, 3., p.quiet.gamma_multiply(0.75));
            let drag = ui.interact(
                handle.expand2(vec2(2., 0.)),
                ui.scope_id().with("scroll"),
                Sense::drag(),
            );
            if drag.dragged()
                && let Some(pt) = drag.interact_pointer_pos()
            {
                let fraction =
                    ((rect.bottom() - pt.y - h * 0.5) / (rect.height() - h).max(1.)).clamp(0., 1.);
                self.term.scroll(Scroll::Delta(
                    (fraction * d.history as f32) as i32 - d.offset as i32,
                ));
            }
        }
        if exited {
            ui.painter().text(
                rect.left_bottom() + vec2(6., 15.),
                Align2::LEFT_CENTER,
                self.exit_label(),
                strong(13.),
                p.quiet,
            );
        }
    }
}

struct Pair {
    ids: [u64; 2],
    fraction: f32,
    stacked: bool,
}
impl Pair {
    fn panes(&mut self, ui: &mut Ui, p: Paint, r: Rect) -> [Rect; 2] {
        let axis = usize::from(self.stacked);
        let coord = r.min[axis] + self.fraction * r.size()[axis];
        let mut divider = r;
        divider.min[axis] = coord - 5.;
        divider.max[axis] = coord + 5.;
        let mut rects = [r, r];
        rects[0].max[axis] = divider.min[axis];
        rects[1].min[axis] = divider.max[axis];
        let response = ui
            .interact(divider, ui.scope_id().with("divider"), Sense::drag())
            .on_hover_cursor(if self.stacked {
                egui::CursorIcon::ResizeVertical
            } else {
                egui::CursorIcon::ResizeHorizontal
            });
        let handle = if self.stacked {
            vec2(44., 2.)
        } else {
            vec2(2., 44.)
        };
        ui.painter().rect_filled(
            Rect::from_center_size(divider.center(), handle),
            1.,
            if response.hovered() { p.accent } else { p.line },
        );
        if response.dragged()
            && let Some(pos) = response.interact_pointer_pos()
        {
            self.fraction = ((pos[axis] - r.min[axis]) / r.size()[axis]).clamp(0.25, 0.75);
        }
        rects
    }
}

#[derive(Default)]
struct Startup {
    title: Option<String>,
    color: Option<[u8; 3]>,
    qa_tab: bool,
    qa_close: bool,
    qa_compose: bool,
    command: Option<(PathBuf, Vec<String>)>,
    monitor: Option<Monitor>,
    split: Option<bool>,
}

pub struct Tabs {
    pub(super) movement: transfer::Movement,
    startup: Startup,
    board: lanes::Board,
    grid: Size,
    wake: crossbeam_channel::Sender<()>,
    surface: std::sync::Arc<std::sync::Mutex<egui::ViewportId>>,
    tabs: Vec<Tab>,
    active: u64,
    next: u64,
    pair: Option<Pair>,
    profile: Profile,
    points: f32,
    /// Show colours that apps choose themselves in the theme's colours.
    pub(super) themed: bool,
    /// Allow gated OSC 52 clipboard writes and prompted reads in tabs.
    pub(super) osc52: bool,
    /// Where a new split divides the window, as a fraction.
    split_at: f32,
    editor: Option<color::Editor>,
    closing: Option<close::Review>,
    approved_frame: Option<u64>,
    error: Option<String>,
    initialized: bool,
    reveal: bool,
}

impl Tabs {
    #[cfg(test)]
    pub fn new(ctx: &egui::Context, profile: Profile) -> Self {
        Self::new_in(ctx, profile, ctx.viewport_id(), true)
    }
    pub fn new_in(
        ctx: &egui::Context,
        profile: Profile,
        window: egui::ViewportId,
        osc52: bool,
    ) -> Self {
        let (wake, rx) = crossbeam_channel::bounded(1);
        // Without threads, the page asks each session for output before it draws.
        #[cfg(target_arch = "wasm32")]
        let error = {
            drop((rx, ctx));
            None
        };
        let surface = std::sync::Arc::new(std::sync::Mutex::new(window));
        #[cfg(not(target_arch = "wasm32"))]
        let recipient = surface.clone();
        #[cfg(not(target_arch = "wasm32"))]
        let ctx = ctx.clone();
        #[cfg(not(target_arch = "wasm32"))]
        let error = std::thread::Builder::new()
            .name("pty-notify".into())
            .spawn(move || {
                while rx.recv().is_ok() {
                    let id = *recipient.lock().unwrap();
                    ctx.request_repaint_of(id);
                }
            })
            .err()
            .map(|e| e.to_string());
        Self {
            movement: transfer::Movement::default(),
            startup: Startup::default(),
            board: lanes::Board::default(),
            grid: Size::new(80, 24, 9, 19),
            wake,
            surface,
            tabs: vec![],
            active: 0,
            next: 1,
            pair: None,
            profile,
            points: 16.,
            themed: false,
            osc52,
            split_at: 0.5,
            editor: None,
            closing: None,
            approved_frame: None,
            error,
            initialized: false,
            reveal: false,
        }
    }
    pub(in crate::ui) fn remember(&self, saved: &mut crate::ui::saved::Saved) {
        saved.set("terminal.points", self.points);
        saved.set("terminal.split", (self.split_at * 1000.).round() / 1000.);
        saved.set_flag("terminal.colors", self.themed);
        saved.set_flag("terminal.osc52", self.osc52);
    }
    pub(in crate::ui) fn restore(&mut self, saved: &crate::ui::saved::Saved) {
        if let Some(points) = saved.number("terminal.points") {
            self.points = points.round().clamp(10., 32.);
        }
        if let Some(split) = saved.number("terminal.split") {
            self.split_at = split.clamp(0.25, 0.75);
        }
        self.themed = saved.flag("terminal.colors").unwrap_or(false);
        if let Some(osc52) = saved.flag("terminal.osc52") {
            self.osc52 &= osc52;
        }
    }
    pub fn reparent(&mut self, id: egui::ViewportId) {
        *self.surface.lock().unwrap() = id;
        self.movement.press = None;
        // Each window counts its own frames, so this one's says nothing about the new window's.
        self.approved_frame = None;
        for t in &mut self.tabs {
            t.cancel_pending_paste("Paste canceled when moving the tab.");
            t.ime.clear();
        }
    }
    /// A path the user Ctrl+clicked in any pane, for the workbench to open in Files.
    pub fn take_open(&mut self) -> Option<pirogue::terminal::links::Target> {
        self.tabs.iter_mut().find_map(|t| t.links.open.take())
    }
    fn current(&mut self) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == self.active)
    }
    /// A full-screen monitor initially paints a single sampling line. Wait
    /// for the first report in the capture harness, even on a busy host.
    pub fn capture_ready(&self) -> bool {
        self.tabs.iter().all(|tab| {
            tab.monitor.is_none()
                || tab.term.exited()
                || tab
                    .term
                    .display
                    .lines
                    .iter()
                    .filter(|row| row.iter().any(|cell| !cell.c.is_whitespace()))
                    .nth(3)
                    .is_some()
        })
    }

    pub fn status(&self, compact: bool) -> String {
        let Some(tab) = self.tabs.iter().find(|t| t.id == self.active) else {
            return "No open sessions".into();
        };
        if let Some(message) = tab.clipboard.status() {
            return if compact {
                message.into()
            } else {
                format!("{}    ·    {message}", tab.name)
            };
        }
        let d = &tab.term.display;
        let mode = if tab.term.exited() {
            "Ended"
        } else if d.mode.intersects(TermMode::MOUSE_MODE) {
            "Mouse captured   ·   Shift selects"
        } else if compact {
            return format!(
                "{} × {}    ·    {} pt    ·    {}",
                tab.term.size().cols,
                tab.term.size().rows,
                self.points,
                tab.name
            );
        } else {
            "Ctrl+Shift+T   new tab    ·    Ctrl+Shift+D   split"
        };
        format!(
            "{}    {} × {}    ·    {} pt    ·    {mode}",
            tab.name,
            tab.term.size().cols,
            tab.term.size().rows,
            self.points
        )
    }
    /// What the active session shows.
    #[cfg(test)]
    pub fn text(&self) -> String {
        let tab = self.tabs.iter().find(|t| t.id == self.active);
        tab.map(|t| t.term.display.text()).unwrap_or_default()
    }
    pub fn hidden(&mut self) {
        for t in &mut self.tabs {
            t.cancel_pending_paste("Paste canceled when the window was hidden.");
            if t.focus {
                t.focus(false)
            }
        }
    }
    pub fn modal(&self) -> bool {
        self.board.modal()
            || self.editor.is_some()
            || self.closing.is_some()
            || self
                .tabs
                .iter()
                .any(|t| t.review.is_some() || t.composer.open)
    }
    pub fn open_here(&mut self, p: Paint, dir: &Path) {
        self.pair = None;
        self.open(p, dir, self.profile, None);
    }
    pub fn insert(&mut self, ctx: &egui::Context, p: Paint, dir: &Path, path: PathBuf) {
        if self.tabs.is_empty() {
            self.pair = None;
            self.open(p, dir, Profile::Piro, Some(Draft::Path(path)));
        } else {
            self.drop_paths(ctx, vec![path]);
        }
    }
    pub fn stage(&mut self, p: Paint, dir: &Path, cmd: String) {
        self.pair = None;
        self.open(p, dir, Profile::Piro, Some(Draft::Text(cmd)));
    }
    fn open(&mut self, p: Paint, dir: &Path, profile: Profile, draft: Option<Draft>) {
        self.initialized = true;
        if self.tabs.len() >= 16 {
            self.error = Some("Close a session before opening more than 16 tabs.".into());
            return;
        }
        let result = Terminal::new_with_osc52(
            profile,
            dir,
            self.grid,
            p.palette(),
            self.wake.clone(),
            self.osc52,
        );
        self.add(
            result,
            dir,
            profile,
            draft,
            profile.name().to_string(),
            None,
        );
    }

    pub fn monitor(&mut self, p: Paint, dir: &Path, view: Monitor) {
        self.initialized = true;
        if self.tabs.len() >= 16 {
            self.error = Some("Close a session before opening more than 16 tabs.".into());
            return;
        }
        let terminal = monitor::installed().and_then(|exe| {
            Terminal::spawn(
                &exe,
                vec![
                    view.flag().to_owned(),
                    "--theme".into(),
                    if p.name == super::style::Theme::BAYOU {
                        "hog"
                    } else {
                        p.name.id()
                    }
                    .into(),
                ],
                dir,
                self.grid,
                p.palette(),
                self.wake.clone(),
                None,
                self.osc52,
            )
        });
        self.add(
            terminal,
            dir,
            Profile::System,
            None,
            view.label().into(),
            Some(view),
        );
    }

    pub fn prepare(
        &mut self,
        command: Option<(PathBuf, Vec<String>)>,
        monitor: Option<Monitor>,
        split: Option<bool>,
        (title, color, qa_tab): (Option<String>, Option<[u8; 3]>, bool),
        qa_close: bool,
    ) {
        self.startup = Startup {
            title,
            color,
            qa_tab,
            qa_close,
            qa_compose: false,
            command,
            monitor,
            split,
        };
    }
    /// QA: open the composer with a sample draft in the first tab. Call after `prepare`.
    pub fn compose_on_start(&mut self) {
        self.startup.qa_compose = true;
    }

    fn start(&mut self, p: Paint, dir: &Path) {
        #[cfg(target_arch = "wasm32")]
        if self.startup.command.is_none() && self.startup.monitor.is_none() {
            return self.example(p);
        }
        let Startup {
            title,
            color,
            qa_tab,
            qa_close,
            qa_compose,
            command,
            monitor,
            split,
        } = std::mem::take(&mut self.startup);
        let count = self.tabs.len();
        if let Some(view) = monitor {
            self.monitor(p, dir, view);
        } else if let Some((exe, args)) = command {
            self.initialized = true;
            let name = clean(&exe.file_stem().unwrap_or_default().to_string_lossy())
                .chars()
                .take(22)
                .collect();
            let result = Terminal::spawn(
                &exe,
                args,
                dir,
                self.grid,
                p.palette(),
                self.wake.clone(),
                None,
                self.osc52,
            );
            self.add(result, dir, Profile::System, None, name, None);
        } else {
            self.open(p, dir, self.profile, None);
        }
        if self.tabs.len() == count {
            return;
        }
        if let Some(tab) = self.current() {
            if let Some(name) = title {
                tab.name = name;
            }
            tab.color = color;
        }
        if qa_tab {
            self.edit_tab(self.active);
        }
        if qa_compose && let Some(tab) = self.current() {
            tab.composer.text =
                "Summarize why the last test run failed.\nList the files you would change.".into();
            tab.compose();
        }
        if let Some(stacked) = split
            && !self.tabs.is_empty()
        {
            self.open_split(p, dir, stacked);
        }
        if qa_close {
            self.ask_window_close();
        }
    }
    fn add(
        &mut self,
        result: std::io::Result<Terminal>,
        dir: &Path,
        profile: Profile,
        draft: Option<Draft>,
        name: String,
        monitor: Option<Monitor>,
    ) {
        match result {
            Ok(term) => {
                let id = self.next;
                self.next += 1;
                self.tabs.push(Tab {
                    id,
                    profile,
                    root: dir.to_path_buf(),
                    name,
                    color: None,
                    monitor,
                    term,
                    live: lanes::Live::default(),
                    renderer: Renderer::default(),
                    retint: None,
                    pointer: Pointer::default(),
                    links: links::Links::default(),
                    clipboard: paste::Flow::default(),
                    error: None,
                    review: None,
                    composer: compose::Composer::default(),
                    draft,
                    ime: String::new(),
                    focus: false,
                    osc52: self.osc52,
                });
                self.error = None;
                self.choose(id);
            }
            Err(e) => self.error = Some(clean(&e.to_string())),
        }
    }
    fn choose(&mut self, id: u64) {
        if let Some(pair) = &mut self.pair
            && !pair.ids.contains(&id)
        {
            let target = usize::from(pair.ids[1] == self.active);
            pair.ids[target] = id;
        }
        if self.active != id {
            if let Some(tab) = self.current() {
                tab.cancel_pending_paste("Paste canceled when switching tabs.");
                tab.focus(false);
            }
            self.reveal = true;
        }
        self.active = id;
    }
    fn split(&mut self, p: Paint, dir: &Path, stacked: bool) {
        if let Some(pair) = &mut self.pair {
            if pair.stacked == stacked {
                self.pair = None
            } else {
                pair.stacked = stacked;
            }
        } else if !self.tabs.is_empty() {
            // The existing grid is about to be divided in two. Allow for
            // the divider and border before the next exact measurement.
            let dim = if stacked {
                &mut self.grid.rows
            } else {
                &mut self.grid.cols
            };
            *dim = (*dim / 2).saturating_sub(1).max(2);
            self.open_split(p, dir, stacked);
        }
    }
    fn open_split(&mut self, p: Paint, dir: &Path, stacked: bool) {
        let left = self.active;
        self.open(p, dir, self.profile, None);
        if left != self.active {
            self.pair = Some(Pair {
                ids: [left, self.active],
                fraction: self.split_at,
                stacked,
            });
        }
    }
    fn close(&mut self, id: u64) {
        if let Some(tab) = self.detach(id) {
            self.board.retire(tab);
        }
    }
    fn detach(&mut self, id: u64) -> Option<Tab> {
        let idx = self.tabs.iter().position(|t| t.id == id)?;
        let tab = self.tabs.remove(idx);
        if let Some(pair) = &self.pair
            && pair.ids.contains(&id)
        {
            self.active = if pair.ids[0] == id {
                pair.ids[1]
            } else {
                pair.ids[0]
            };
            self.pair = None;
        } else if self.active == id {
            self.active = self
                .tabs
                .get(idx)
                .or_else(|| self.tabs.last())
                .map_or(0, |t| t.id);
        }
        self.reveal = true;
        Some(tab)
    }
    fn shortcuts(&mut self, ui: &Ui, p: Paint, dir: &Path) {
        let mut compose = false;
        ui.input_mut(|i| {
            let cs = Modifiers::CTRL | Modifiers::SHIFT;
            compose = super::workbench_key(i, Key::Enter);
            if super::workbench_key(i, Key::R) {
                self.edit_tab(self.active);
            }
            if super::workbench_key(i, Key::T) {
                self.open(p, dir, self.profile, None);
            }
            if super::workbench_key(i, Key::W) {
                self.ask_close(self.active);
            }
            if super::workbench_key(i, Key::D) {
                self.split(p, dir, false);
            }
            if super::workbench_key(i, Key::E) {
                self.split(p, dir, true);
            }
            let prev = i.consume_key(cs, Key::Tab);
            if (prev || i.consume_key(Modifiers::CTRL, Key::Tab))
                && let Some(idx) = self.tabs.iter().position(|t| t.id == self.active)
            {
                let n = self.tabs.len();
                self.choose(self.tabs[(idx + if prev { n - 1 } else { 1 }) % n].id);
            }
            let zoom = if cfg!(target_os = "macos") {
                Modifiers::MAC_CMD
            } else {
                Modifiers::CTRL
            };
            if i.consume_key(zoom, Key::Plus) || i.consume_key(zoom, Key::Equals) {
                self.points += 1.;
            }
            if i.consume_key(zoom, Key::Minus) {
                self.points -= 1.;
            }
            if i.consume_key(zoom, Key::Num0) {
                self.points = 16.;
            }
            let wheel: f32 = i
                .events
                .iter()
                .map(|e| match e {
                    egui::Event::MouseWheel { delta, .. } => delta.y,
                    _ => 0.,
                })
                .sum();
            if i.modifiers.ctrl && wheel != 0. {
                self.points += wheel.signum();
            }
            self.points = self.points.clamp(10., 32.);
        });
        if compose {
            self.compose_active();
        }
    }

    fn edit_tab(&mut self, id: u64) {
        if !self.modal()
            && let Some(t) = self.tabs.iter().find(|t| t.id == id)
        {
            self.editor = Some(color::Editor::new(t, t.live.binding.is_some()));
        }
    }

    fn show_editor(&mut self, ctx: &egui::Context, p: Paint) {
        if self.closing() {
            self.editor = None;
        }
        let Some(edit) = &mut self.editor else { return };
        if let Some(action) = edit.show(ctx, p, &self.movement.choices) {
            if let color::Action::Move(to) = action {
                self.movement.pending = Some(transfer::Request::Move(edit.id, to));
            } else if let color::Action::Apply(name, value) = action
                && let Some(t) = self.tabs.iter_mut().find(|t| t.id == edit.id)
            {
                self.board.recolor(t, name, value);
                self.reveal = true;
            }
            self.editor = None;
            ctx.request_repaint();
        }
    }

    fn toolbar(&mut self, ui: &mut Ui, p: Paint, dir: &Path) {
        let mut split = None;
        let mut new = false;
        let width = ui.available_width();
        let minimal = width < 790.;
        let rect = ui.allocate_exact_size(vec2(width, 35.), Sense::hover()).0;
        let mut tools = rect;
        tools.min.x = rect.right() - if minimal { 267. } else { 323. };
        let mut strip = rect;
        strip.max.x = tools.left() - 8.;
        let mut list_rect = strip;
        list_rect.max.x -= 35.;
        let plus = self.tab_strip(ui, p, list_rect);
        // Keep + by the final tab and in reach when a long strip scrolls.
        let start = plus.max(strip.left()).min(list_rect.right() + 3.);
        let mut add = w::area(
            ui,
            "new-tab",
            Rect::from_min_size(pos2(start, strip.top()), vec2(31., 32.)),
        );
        if w::tool(&mut add, p, Icon::Plus, "New tab    Ctrl+Shift+T").clicked() {
            new = true;
        }
        let mut buttons = w::area(ui, "terminal-tools", tools);
        buttons.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 3.;
            egui::ComboBox::from_id_salt("profile")
                .width(if minimal { 107. } else { 146. })
                .selected_text(
                    if minimal && self.profile == Profile::System && cfg!(windows) {
                        "Cmd"
                    } else {
                        self.profile.name()
                    },
                )
                .show_ui(ui, |ui| {
                    // The browser demo is one page, so it has no second window to offer.
                    if !cfg!(target_arch = "wasm32") {
                        if ui
                            .selectable_label(false, "New window    Ctrl+Shift+N")
                            .clicked()
                        {
                            self.movement.pending = Some(transfer::Request::New);
                        }
                        ui.separator();
                    }
                    w::caption(ui, p, "New tab profile");
                    for profile in [Profile::Piro, Profile::System] {
                        if ui
                            .selectable_label(self.profile == profile, profile.name())
                            .clicked()
                        {
                            self.profile = profile;
                            new = true;
                        }
                    }
                });
            let paste_hint = if cfg!(windows) {
                "Paste text, files or image    Ctrl+V"
            } else {
                "Paste text or image    Ctrl+V"
            };
            if w::tool(ui, p, Icon::Paste, paste_hint).clicked()
                && let Some(t) = self.current()
            {
                t.request(ui.ctx(), pirogue::terminal::clipboard::Mode::Paste);
            }
            if w::tool(ui, p, Icon::Copy, "Copy selection    Ctrl+Shift+C").clicked()
                && let Some(t) = self.current()
            {
                t.copy(ui.ctx(), true);
            }
            for (stacked, icon, hint) in [
                (true, Icon::Layers, "Split above and below    Ctrl+Shift+E"),
                (false, Icon::Sidebar, "Split side by side    Ctrl+Shift+D"),
            ] {
                let showing = self
                    .pair
                    .as_ref()
                    .is_some_and(|pair| pair.stacked == stacked);
                if w::action(
                    ui,
                    p,
                    icon,
                    "",
                    if showing { Tone::Active } else { Tone::Quiet },
                )
                .on_hover_text(if showing { "Show only this tab" } else { hint })
                .clicked()
                {
                    split = Some(stacked);
                }
            }
        });
        if let Some(stacked) = split {
            self.split(p, dir, stacked);
        }
        if new {
            self.open(p, dir, self.profile, None);
        }
    }

    pub fn drop_paths(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        if let Some(tab) = self.current() {
            tab.drop_paths(ctx, paths);
        }
    }
    fn confirm(&mut self, ctx: &egui::Context, p: Paint) {
        if self.closing.is_some() {
            return;
        }
        let active = self.active;
        let window_focused = ctx.input(|i| i.focused);
        for tab in &mut self.tabs {
            if tab.review.is_none() {
                continue;
            }
            if tab.term.exited() {
                tab.cancel_pending_paste("The terminal exited before the paste was sent.");
            } else if tab.monitor.is_some() {
                tab.cancel_pending_paste(
                    "Use a shell tab for paste. Hogwatch treats keys as commands.",
                );
            } else if tab.id != active {
                tab.cancel_pending_paste("Paste canceled when switching tabs.");
            } else if let Some(review) = &mut tab.review {
                if window_focused {
                    review.seen_focus = true;
                } else if review.seen_focus {
                    tab.cancel_pending_paste("Paste canceled when the window lost focus.");
                }
            }
        }
        let Some(tab) = self.current() else { return };
        let Some(review) = &tab.review else { return };
        let mut yes = false;
        let mut no = false;
        let res = egui::Modal::new(egui::Id::unique("review-paste")).show(ctx, |ui| {
            ui.set_width(448.);
            w::title(ui, p, "Review paste");
            ui.label(review.summary(&tab.title()));
            egui::ScrollArea::both().max_height(162.).show(ui, |ui| {
                ui.monospace(review.preview.as_str());
            });
            ui.horizontal(|ui| {
                no = w::action(ui, p, Icon::Close, "Cancel", Tone::Normal).clicked();
                yes = w::action(ui, p, Icon::Paste, "Paste into terminal", Tone::Primary).clicked();
            });
        });
        if yes {
            tab.confirm_review(ctx, true, window_focused);
        }
        if no || res.should_close() {
            tab.review = None;
        }
    }

    pub fn show(&mut self, ui: &mut Ui, p: Paint, dir: &Path, blocked: bool) {
        if self.initialized && !blocked && !self.modal() && !egui::Popup::is_any_open(ui.ctx()) {
            self.shortcuts(ui, p, dir);
        }
        self.toolbar(ui, p, dir);
        ui.separator();
        // Launch after measuring the actual viewport. Starting a short pane
        // at 100x30 can push the first line into scrollback during reflow.
        if !self.initialized {
            let mut pane = ui.available_rect_before_wrap();
            if let Some(stacked) = self.startup.split {
                let axis = usize::from(stacked);
                pane.max[axis] = pane.center()[axis] - 5.;
                pane = pane.shrink(6.);
            }
            self.grid = render::dimensions(ui.painter(), pane, self.points).0;
            self.start(p, dir);
            ui.ctx().request_repaint();
        }
        if let Some(e) = &self.error {
            ui.colored_label(p.amber, e);
        }
        if self.tabs.is_empty() {
            w::empty(
                ui,
                p,
                Icon::Terminal,
                "No active sessions",
                "Ctrl+Shift+T opens a tab using the selected profile.",
            );
            ui.vertical_centered(|ui| {
                if w::action(ui, p, Icon::Plus, "Open terminal", Tone::Primary).clicked() {
                    self.open(p, dir, self.profile, None);
                }
            });
            return;
        }
        let rect = ui.available_rect_before_wrap();
        let panes = if let Some(pair) = &mut self.pair {
            let positions = pair.panes(ui, p, rect);
            self.split_at = pair.fraction;
            vec![(pair.ids[0], positions[0]), (pair.ids[1], positions[1])]
        } else {
            vec![(self.active, rect)]
        };
        const SPLIT_DROP_ERROR: &str = if cfg!(windows) {
            "Close the split to drop files, or copy and paste them into the active pane."
        } else {
            "Close the split to drop files into the active pane."
        };
        if self.pair.is_none() && self.error.as_deref() == Some(SPLIT_DROP_ERROR) {
            self.error = None;
        }
        let enabled = !blocked && !self.modal();
        if enabled
            && let Some(pos) = ui.input(|i| {
                i.pointer
                    .any_pressed()
                    .then(|| i.pointer.interact_pos())
                    .flatten()
            })
            && let Some((id, _)) = panes.iter().find(|(_, r)| r.contains(pos))
        {
            if self.error.as_deref() == Some(SPLIT_DROP_ERROR) {
                self.error = None;
            }
            self.choose(*id);
        }
        if enabled
            && !egui::Popup::is_any_open(ui.ctx())
            && !ui.input(|i| i.raw.dropped_files.is_empty())
        {
            // External `DroppedFile` events do not carry release coordinates, so
            // routing between two visible panes would risk pasting into the wrong
            // terminal when the pointer moves between release and frame delivery.
            if panes.len() > 1 {
                self.error = Some(SPLIT_DROP_ERROR.into());
                ui.ctx().request_repaint();
            } else {
                if self.error.as_deref() == Some(SPLIT_DROP_ERROR) {
                    self.error = None;
                }
                self.choose(panes[0].0);
                let dropped = ui.input(|i| {
                    let files = &i.raw.dropped_files;
                    if files.len() > input::MAX_PATHS {
                        Err(())
                    } else {
                        Ok(files
                            .iter()
                            .map(|f| f.path().to_owned())
                            .collect::<Vec<_>>())
                    }
                });
                match dropped {
                    Ok(paths) => self.drop_paths(ui.ctx(), paths),
                    Err(()) => {
                        if let Some(tab) = self.current() {
                            tab.error =
                                Some(format!("Too many paths (limit {})", input::MAX_PATHS));
                        }
                    }
                }
            }
        }
        for (id, rect) in panes {
            if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) {
                let mut view = w::area(ui, &format!("session-{id}"), rect);
                tab.show(
                    &mut view,
                    p,
                    self.points,
                    self.active == id,
                    enabled,
                    self.pair.is_some(),
                    self.themed,
                );
                if self.active == id {
                    self.grid = tab.term.size();
                }
            }
        }
        self.confirm(ui.ctx(), p);
        self.show_composer(ui.ctx(), p);
        self.show_editor(ui.ctx(), p);
    }
}
