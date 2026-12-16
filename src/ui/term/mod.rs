mod close;
mod interaction;
mod paste;
pub(super) mod paste_key;
mod render;
mod script;
#[cfg(test)]
mod tests;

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
    files::{clean, label},
    terminal::{Profile, Size, Terminal, input},
};
use render::{Grid, Renderer};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

struct Tab {
    id: u64,
    profile: Profile,
    root: PathBuf,
    name: String,
    monitor: Option<Monitor>,
    term: Terminal,
    renderer: Renderer,
    pointer: Pointer,
    clipboard: paste::Flow,
    error: Option<String>,
    review: Option<String>,
    draft: Option<String>,
    ime: String,
    focus: bool,
}

impl Tab {
    fn title(&self) -> String {
        if self.term.exited() {
            format!("{}   ·   ended", self.id)
        } else {
            format!("{}  {}", self.id, self.name)
        }
    }
    fn show(
        &mut self,
        ui: &mut Ui,
        p: Paint,
        points: f32,
        active: bool,
        enabled: bool,
        split: bool,
    ) {
        let focused =
            active && enabled && ui.input(|i| i.focused) && !egui::Popup::is_any_open(ui.ctx());
        self.focus(focused);
        self.poll_paste(ui.ctx(), focused);
        self.clipboard.show(ui, p);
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
            return;
        }
        let (size, cell) = render::dimensions(ui.painter(), rect, points);
        self.term.resize(size);
        let palette = p.palette();
        self.term.palette(palette);
        self.term.refresh();
        if self.draft.is_some()
            && self.term.display.text().contains(" >")
            && let Some(s) = self.draft.take()
        {
            self.paste(&s);
        }
        let response = ui.interact(rect, ui.id().with(self.id), Sense::click_and_drag());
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
        self.term.refresh();
        let painter = ui.painter().with_clip_rect(rect);
        let grid = Grid {
            painter: &painter,
            cell,
            rect,
            points,
            p,
            palette: &palette,
        };
        self.renderer.show(&grid, &mut self.term.display, focused);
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
                ui.id().with("scroll"),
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
                "Session ended    ·    Ctrl+Shift+T opens a new tab",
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
            .interact(divider, ui.id().with("divider"), Sense::drag())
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
    qa_close: bool,
    command: Option<(PathBuf, Vec<String>)>,
    monitor: Option<Monitor>,
    split: Option<bool>,
}

pub struct Tabs {
    startup: Startup,
    grid: Size,
    wake: crossbeam_channel::Sender<()>,
    tabs: Vec<Tab>,
    active: u64,
    next: u64,
    pair: Option<Pair>,
    profile: Profile,
    points: f32,
    closing: Option<close::Review>,
    approved_frame: Option<u64>,
    error: Option<String>,
    initialized: bool,
    reveal: bool,
}

impl Tabs {
    pub fn new(ctx: &egui::Context, profile: Profile) -> Self {
        let (wake, rx) = crossbeam_channel::bounded(1);
        let ctx = ctx.clone();
        let error = std::thread::Builder::new()
            .name("pty-notify".into())
            .spawn(move || {
                while rx.recv().is_ok() {
                    ctx.request_repaint();
                }
            })
            .err()
            .map(|e| e.to_string());
        Self {
            startup: Startup::default(),
            grid: Size::new(80, 24, 9, 19),
            wake,
            tabs: vec![],
            active: 0,
            next: 1,
            pair: None,
            profile,
            points: 16.,
            closing: None,
            approved_frame: None,
            error,
            initialized: false,
            reveal: false,
        }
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
    pub fn hidden(&mut self) {
        for t in &mut self.tabs {
            t.clipboard.cancel();
            if t.focus {
                t.focus(false)
            }
        }
    }
    pub fn modal(&self) -> bool {
        self.closing.is_some() || self.tabs.iter().any(|t| t.review.is_some())
    }
    pub fn open_here(&mut self, p: Paint, dir: &Path) {
        self.pair = None;
        self.open(p, dir, self.profile, None);
    }
    pub fn insert(&mut self, p: Paint, dir: &Path, path: PathBuf) {
        if self.tabs.is_empty() {
            match input::path_word(Profile::Piro, &path) {
                Ok(word) => self.stage(p, dir, format!("{word} ")),
                Err(e) => self.error = Some(e.to_string()),
            }
        } else {
            self.drop_paths(&[path]);
        }
    }
    pub fn stage(&mut self, p: Paint, dir: &Path, cmd: String) {
        self.pair = None;
        self.open(p, dir, Profile::Piro, Some(cmd));
    }
    fn open(&mut self, p: Paint, dir: &Path, profile: Profile, draft: Option<String>) {
        self.initialized = true;
        if self.tabs.len() >= 16 {
            self.error = Some("Close a session before opening more than 16 tabs.".into());
            return;
        }
        let result = Terminal::new(profile, dir, self.grid, p.palette(), self.wake.clone());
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
            Terminal::start(
                &exe,
                vec![view.flag().to_owned()],
                dir,
                self.grid,
                p.palette(),
                self.wake.clone(),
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
        title: Option<String>,
        qa_close: bool,
    ) {
        self.startup = Startup {
            title,
            qa_close,
            command,
            monitor,
            split,
        };
    }

    fn start(&mut self, p: Paint, dir: &Path) {
        let Startup {
            title,
            qa_close,
            command,
            monitor,
            split,
        } = std::mem::take(&mut self.startup);
        if let Some(view) = monitor {
            self.monitor(p, dir, view);
        } else if let Some((exe, args)) = command {
            self.initialized = true;
            let name = clean(&exe.file_stem().unwrap_or_default().to_string_lossy())
                .chars()
                .take(22)
                .collect();
            let result =
                Terminal::start(&exe, args, dir, self.grid, p.palette(), self.wake.clone());
            self.add(result, dir, Profile::System, None, name, None);
        } else {
            self.open(p, dir, self.profile, None);
        }
        if let Some(name) = title
            && let Some(tab) = self.current()
        {
            tab.name = name;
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
        draft: Option<String>,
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
                    monitor,
                    term,
                    renderer: Renderer::default(),
                    pointer: Pointer::default(),
                    clipboard: paste::Flow::default(),
                    error: None,
                    review: None,
                    draft,
                    ime: String::new(),
                    focus: false,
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
                tab.clipboard.cancel();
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
                fraction: 0.5,
                stacked,
            });
        }
    }
    fn close(&mut self, id: u64) {
        let Some(idx) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        self.tabs.remove(idx);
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
    }
    fn shortcuts(&mut self, ui: &Ui, p: Paint, dir: &Path) {
        ui.input_mut(|i| {
            let cs = Modifiers::CTRL | Modifiers::SHIFT;
            if i.consume_key(cs, Key::T) {
                self.open(p, dir, self.profile, None);
            }
            if i.consume_key(cs, Key::W) {
                self.ask_close(self.active);
            }
            if i.consume_key(cs, Key::D) {
                self.split(p, dir, false);
            }
            if i.consume_key(cs, Key::E) {
                self.split(p, dir, true);
            }
            let prev = i.consume_key(cs, Key::Tab);
            if (prev || i.consume_key(Modifiers::CTRL, Key::Tab))
                && let Some(idx) = self.tabs.iter().position(|t| t.id == self.active)
            {
                let n = self.tabs.len();
                self.choose(self.tabs[(idx + if prev { n - 1 } else { 1 }) % n].id);
            }
            if i.consume_key(Modifiers::CTRL, Key::Plus)
                || i.consume_key(Modifiers::CTRL, Key::Equals)
            {
                self.points += 1.;
            }
            if i.consume_key(Modifiers::CTRL, Key::Minus) {
                self.points -= 1.;
            }
            if i.consume_key(Modifiers::CTRL, Key::Num0) {
                self.points = 16.;
            }
            if i.modifiers.ctrl && i.raw_scroll_delta.y != 0. {
                self.points += i.raw_scroll_delta.y.signum();
            }
            self.points = self.points.clamp(10., 32.);
        });
    }

    fn toolbar(&mut self, ui: &mut Ui, p: Paint, dir: &Path) {
        let mut choose = None;
        let mut close = None;
        let mut split = None;
        let mut new = false;
        let reveal = std::mem::take(&mut self.reveal);
        let width = ui.available_width();
        let minimal = width < 790.;
        let rect = ui.allocate_exact_size(vec2(width, 35.), Sense::hover()).0;
        let mut tools = rect;
        tools.min.x = rect.right() - if minimal { 267. } else { 323. };
        let mut strip = rect;
        strip.max.x = tools.left() - 8.;
        let mut list_rect = strip;
        list_rect.max.x -= 35.;
        let mut list = w::area(ui, "sessions", list_rect);
        let mut plus = strip.left();
        egui::ScrollArea::horizontal()
            .id_salt("tabstrip")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(&mut list, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.;
                    for t in &self.tabs {
                        let active = t.id == self.active;
                        let title = t.title();
                        let label_width = ui
                            .painter()
                            .layout_no_wrap(title.clone(), strong(13.), p.text)
                            .size()
                            .x;
                        // Reserve the close target even for inactive tabs. A
                        // selection change must not slide another tab under the pointer.
                        // Let a named job use available space while keeping two
                        // tabs in reach. Width is independent of selection.
                        let cap = ((list_rect.width() - 3.) * 0.5).clamp(213., 350.);
                        let size = vec2((label_width + 69.).clamp(118., cap), 32.);
                        let tab = ui.allocate_exact_size(size, Sense::hover()).0;
                        plus = tab.right() + 4.;
                        let end = tab.right() - 29.;
                        let body = Rect::from_min_max(tab.min, pos2(end, tab.bottom()));
                        let x = Rect::from_center_size(
                            pos2(tab.right() - 15., tab.center().y),
                            vec2(24., 24.),
                        );
                        let target = ui.id().with(("tab", t.id));
                        let select = ui.interact(body, target, Sense::click());
                        let close_hit = ui.interact(x, target.with("close"), Sense::click());
                        let hover = select.hovered()
                            || select.has_focus()
                            || close_hit.hovered()
                            || close_hit.has_focus();
                        let painter = ui.painter();
                        if active || hover {
                            painter.rect_filled(tab, 7., if active { p.raised } else { p.surface });
                        }
                        let color = if active { p.text } else { p.secondary };
                        let icon = if t.monitor.is_some() {
                            Icon::Grid
                        } else {
                            Icon::Terminal
                        };
                        super::icon::draw(
                            painter,
                            icon,
                            pos2(tab.left() + 17., tab.center().y),
                            16.,
                            if t.term.exited() {
                                p.quiet
                            } else if active {
                                p.blue
                            } else {
                                color
                            },
                        );
                        let text = Rect::from_min_max(pos2(tab.left() + 32., tab.top()), body.max);
                        w::cell(ui, text, &title, strong(13.), color);
                        if close_hit.hovered() || close_hit.has_focus() {
                            painter.rect_filled(x, 5., p.hover);
                        }
                        if hover || active {
                            super::icon::draw(
                                painter,
                                Icon::Close,
                                x.center(),
                                14.,
                                if close_hit.hovered() {
                                    p.text
                                } else {
                                    p.secondary
                                },
                            );
                        }
                        if reveal && active {
                            ui.scroll_to_rect(tab, Some(Align::Center));
                        }
                        if select.clicked() {
                            choose = Some(t.id);
                        }
                        if select.middle_clicked()
                            || close_hit.middle_clicked()
                            || close_hit.clicked()
                        {
                            close = Some(t.id);
                        }
                        select.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::WidgetType::SelectableLabel,
                                true,
                                active,
                                &title,
                            )
                        });
                        select.on_hover_text(format!(
                            "{title}\nStarted in {}\nMiddle-click to close",
                            label(&t.root)
                        ));
                        close_hit.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Close tab")
                        });
                        close_hit.on_hover_text("Close tab    Ctrl+Shift+W");
                    }
                });
            });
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
            if w::tool(ui, p, Icon::Paste, "Paste text or image    Ctrl+V").clicked()
                && let Some(t) = self.current()
            {
                t.request(ui.ctx(), pirogue::terminal::clipboard::Mode::Paste);
            }
            if w::tool(ui, p, Icon::Copy, "Copy selection    Ctrl+Shift+C").clicked()
                && let Some(t) = self.current()
            {
                t.copy(ui.ctx());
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
        if let Some(id) = choose {
            self.choose(id);
        }
        if let Some(id) = close {
            self.ask_close(id);
        }
        if let Some(stacked) = split {
            self.split(p, dir, stacked);
        }
        if new {
            self.open(p, dir, self.profile, None);
        }
    }

    pub fn drop_paths(&mut self, paths: &[PathBuf]) {
        if paths.is_empty() {
            return;
        }
        let Some(tab) = self.current() else { return };
        if tab.monitor.is_some() {
            tab.error =
                Some("Drop files into a shell tab. Hogwatch uses keystrokes as commands.".into());
            return;
        }
        let mut words = String::new();
        for path in paths {
            match input::path_word(tab.profile, path) {
                Ok(word) => {
                    if words.len() + word.len() + 1 > input::PASTE_LIMIT {
                        tab.error = Some("Dropped paths exceed 1 MiB".into());
                        return;
                    }
                    words.push_str(&word);
                    words.push(' ');
                }
                Err(e) => {
                    tab.error = Some(e.to_string());
                    return;
                }
            }
        }
        tab.paste(&words);
    }
    fn confirm(&mut self, ctx: &egui::Context, p: Paint) {
        if self.closing.is_some() {
            return;
        }
        let Some(tab) = self.tabs.iter_mut().find(|t| t.review.is_some()) else {
            return;
        };
        let Some(text) = &tab.review else { return };
        let mut yes = false;
        let mut no = false;
        let res = egui::Modal::new("review-paste".into()).show(ctx, |ui| {
            ui.set_width(448.);
            w::title(ui, p, "Review paste");
            ui.label(format!(
                "{} bytes into {}. Newlines can run commands immediately.",
                text.len(),
                tab.title()
            ));
            egui::ScrollArea::both().max_height(162.).show(ui, |ui| {
                ui.monospace(text.replace('\t', "→   ").replace('\n', "↵\n"));
            });
            ui.horizontal(|ui| {
                no = w::action(ui, p, Icon::Close, "Cancel", Tone::Normal).clicked();
                yes = w::action(ui, p, Icon::Paste, "Paste into terminal", Tone::Primary).clicked();
            });
        });
        if yes && let Some(s) = tab.review.take() {
            tab.send_paste(&s);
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
            vec![(pair.ids[0], positions[0]), (pair.ids[1], positions[1])]
        } else {
            vec![(self.active, rect)]
        };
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
            self.choose(*id);
        }
        if enabled && !ui.input(|i| i.raw.dropped_files.is_empty()) {
            let paths = ui.input(|i| {
                i.raw
                    .dropped_files
                    .iter()
                    .filter_map(|f| f.path.clone())
                    .collect::<Vec<_>>()
            });
            self.drop_paths(&paths);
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
                );
                if self.active == id {
                    self.grid = tab.term.size();
                }
                if tab.term.bell() {
                    ui.ctx().request_repaint_after(Duration::from_millis(80));
                }
            }
        }
        self.confirm(ui.ctx(), p);
    }
}
