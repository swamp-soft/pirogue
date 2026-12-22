//! File-name and line search share the CLI engine and its limits.
use super::{
    Intent,
    icon::{self, Icon},
    style::{Paint, mono, sans, strong},
    widgets::{self as w, Tone},
};
use eframe::egui::{self, Align, Key, Layout, Modifiers, Rect, Sense, Ui, pos2, vec2};
use pirogue::{
    files::{bytes, clean, counted, label},
    job::Job,
    search::{self, Query, Results},
};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

pub struct Find {
    root: PathBuf,
    location: String,
    query: Query,
    running: Option<Job<Results>>,
    results: Option<Results>,
    summary: String,
    error: Option<String>,
    selected: Option<usize>,
    focus: bool,
    scroll: bool,
    cancelled: bool,
}
impl Default for Find {
    /// The page starts case-insensitive, like Explorer and most editors. `piro grep` and
    /// `piro find` keep ripgrep's case-sensitive default and its `-i`.
    fn default() -> Self {
        Self {
            root: PathBuf::new(),
            location: String::new(),
            query: Query {
                ignore_case: true,
                ..Query::default()
            },
            running: None,
            results: None,
            summary: String::new(),
            error: None,
            selected: None,
            focus: false,
            scroll: false,
            cancelled: false,
        }
    }
}
impl Find {
    pub fn set(&mut self, dir: &Path, initial: Option<&str>) {
        if self.root != dir {
            self.root = dir.to_owned();
            self.location = label(dir);
            self.reset();
        }
        self.focus = true;
        if let Some(q) = initial.filter(|q| !q.is_empty()) {
            self.query.text = q.into();
            self.start();
            self.focus = false;
        }
    }
    pub fn open(&mut self, dir: &Path) {
        if self.root.as_os_str().is_empty() {
            self.set(dir, None)
        }
    }
    fn reset(&mut self) {
        self.running = None;
        self.results = None;
        self.error = None;
        self.selected = None;
        self.cancelled = false;
        self.summary.clear();
        self.scroll = true;
    }
    fn start(&mut self) {
        self.reset();
        let Ok(path) = self.path() else {
            self.error = Some("Choose an absolute folder path.".into());
            return;
        };
        self.root = path.clone();
        let q = self.query.clone();
        self.summary = format!(
            "{}   ·   {}",
            if q.files {
                "File names"
            } else {
                "File contents"
            },
            clean(&q.text)
        );
        self.running = Some(Job::start("search folder", move |ctl| {
            search::search(&path, &q, ctl)
        }));
    }
    fn path(&self) -> Result<PathBuf, ()> {
        if self.location == label(&self.root) {
            return Ok(self.root.clone());
        }
        let p = PathBuf::from(&self.location);
        pirogue::files::absolute(&p).then_some(p).ok_or(())
    }
    pub fn poll(&mut self, ctx: &egui::Context) {
        if let Some(res) = Job::poll(&mut self.running) {
            match res {
                Ok(r) => {
                    self.results = Some(r);
                    self.scroll = true;
                }
                Err(e) => self.error = Some(clean(&e.to_string())),
            }
        }
        if self.running.is_some() {
            ctx.request_repaint_after(Duration::from_millis(65))
        }
    }
    pub fn ready(&self) -> bool {
        self.running.is_none()
    }
    pub fn status(&self) -> String {
        if let Some(j) = &self.running {
            let (files, n) = j.control.progress();
            return format!(
                "Searching   ·   {}   ·   {}",
                counted(files, "file", "files"),
                bytes(n)
            );
        }
        if let Some(r) = &self.results {
            return format!(
                "{}   ·   {}   ·   {} ms   ·   {} skipped   ·   {}   ·   {}",
                counted(r.files, "file", "files"),
                bytes(r.bytes),
                r.elapsed_ms,
                r.skipped,
                counted(r.long_lines, "long line", "long lines"),
                counted(r.errors, "error", "errors")
            );
        }
        format!(
            "{}   ·   Ignore rules {}   ·   {} max   ·   {} per file",
            counted(self.query.workers, "worker", "workers"),
            if self.query.no_ignore { "off" } else { "on" },
            counted(self.query.limit, "hit", "hits"),
            bytes(self.query.max_bytes)
        )
    }

    pub fn show(&mut self, ui: &mut Ui, p: Paint, intent: &mut Option<Intent>, active: bool) {
        let slim = ui.available_width() < 725.;
        let mut submit = false;
        let mut stop = false;
        let keyboard = active && !egui::Popup::is_any_open(ui.ctx());
        w::card(p, 12).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.x = 5.;
            ui.horizontal(|ui| {
                if !slim {
                    w::title(ui, p, "Search");
                    ui.add_space(10.);
                }
                let field = w::field(
                    ui,
                    p,
                    "search-term",
                    &mut self.query.text,
                    if self.query.files {
                        "Match a file name…"
                    } else if self.query.regex {
                        "Regular expression…"
                    } else {
                        "Find text in files…"
                    },
                    ui.available_width() - 121.,
                );
                if self.focus
                    || keyboard && ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::F))
                {
                    field.request_focus();
                    self.focus = false;
                }
                if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    submit = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if self.running.is_some() {
                        stop = w::action(ui, p, Icon::Close, "Stop", Tone::Danger).clicked();
                    } else {
                        submit |= w::action(ui, p, Icon::Search, "Search", Tone::Primary).clicked();
                    }
                });
            });
            ui.horizontal(|ui| {
                let folder = w::tool(ui, p, Icon::Folder, "Browse search folder");
                if folder.clicked()
                    && let Ok(path) = self.path()
                {
                    *intent = Some(Intent::Browse(path));
                }
                let width = ui.available_width();
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut self.location)
                        .align(egui::Align2::LEFT_CENTER)
                        .hint_text("Root folder")
                        .font(sans(14.))
                        .id_salt("search-root")
                        .margin(egui::Margin::symmetric(8, 6))
                        .desired_width((width - if slim { 6. } else { 198. }).max(156.)),
                );
                if edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    submit = true;
                }
                if !slim {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        w::caption(
                            ui,
                            p,
                            format!(
                                "{}   /   {} hit limit",
                                counted(self.query.workers, "worker", "workers"),
                                self.query.limit
                            ),
                        );
                    });
                }
            });
            ui.horizontal_wrapped(|ui| {
                if w::switch(ui, p, !self.query.files, "Contents").clicked() {
                    self.query.files = false;
                }
                if w::switch(ui, p, self.query.files, "Names").clicked() {
                    self.query.files = true;
                }
                ui.separator();
                if w::switch(ui, p, self.query.regex, if slim { ".*" } else { "Regex" })
                    .on_hover_text("Use a Rust regular expression")
                    .clicked()
                {
                    self.query.regex = !self.query.regex;
                }
                if w::switch(
                    ui,
                    p,
                    !self.query.ignore_case,
                    if slim { "Aa" } else { "Match case" },
                )
                .on_hover_text("Match upper and lower case exactly")
                .clicked()
                {
                    self.query.ignore_case = !self.query.ignore_case;
                }
                if w::switch(ui, p, self.query.hidden, "Hidden")
                    .on_hover_text("Include hidden files")
                    .clicked()
                {
                    self.query.hidden = !self.query.hidden;
                }
                if w::switch(
                    ui,
                    p,
                    self.query.no_ignore,
                    if slim { "All" } else { "Bypass ignores" },
                )
                .on_hover_text("Bypass ignore files. Links and .git remain excluded.")
                .clicked()
                {
                    self.query.no_ignore = !self.query.no_ignore;
                }
            });
        });
        if submit {
            self.start();
            ui.ctx().request_repaint();
        }
        if stop || keyboard && ui.input(|i| i.key_pressed(Key::Escape)) && self.running.is_some() {
            self.reset();
            self.cancelled = true;
        }
        ui.add_space(3.);
        w::card(p, 12).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            if let Some(job) = &self.running {
                let (files, n) = job.control.progress();
                w::busy(
                    ui,
                    p,
                    &format!(
                        "Searching {}   ·   {} scanned",
                        counted(files, "file", "files"),
                        bytes(n)
                    ),
                );
                w::ellipsis(ui, &self.summary, sans(14.), p.secondary);
            } else if let Some(e) = &self.error {
                w::empty(ui, p, Icon::Search, "Search failed", e);
            } else if let Some(r) = &self.results {
                let summary = &self.summary;
                ui.horizontal(|ui| {
                    w::pill(
                        ui,
                        p,
                        &if r.truncated {
                            format!("{}+ matches", r.hits.len())
                        } else {
                            counted(r.hits.len(), "match", "matches")
                        },
                        p.accent,
                    );
                    w::caption(ui, p, format!("{} ms", r.elapsed_ms));
                    if r.errors != 0 {
                        w::pill(ui, p, &counted(r.errors, "error", "errors"), p.amber);
                    }
                    w::ellipsis(ui, summary, strong(13.), p.secondary);
                });
                ui.separator();
                if r.hits.is_empty() {
                    w::empty(
                        ui,
                        p,
                        Icon::Search,
                        "No matches",
                        "Try file names, a different folder, or disabling Match case.",
                    );
                } else {
                    self.list(ui, p, intent, keyboard);
                }
            } else {
                w::empty(
                    ui,
                    p,
                    Icon::Search,
                    if self.cancelled {
                        "Search stopped"
                    } else {
                        "Search this folder and its subfolders"
                    },
                    "Enter a query, choose Contents or Names, then press Enter.",
                );
            }
        });
    }

    fn list(&mut self, ui: &mut Ui, p: Paint, intent: &mut Option<Intent>, keyboard: bool) {
        let Some(results) = &self.results else { return };
        let hits = &results.hits;
        let mut chosen = None;
        if keyboard && !ui.ctx().egui_wants_keyboard_input() {
            let (down, up, enter) = ui.input(|i| {
                (
                    i.key_pressed(Key::ArrowDown),
                    i.key_pressed(Key::ArrowUp),
                    i.key_pressed(Key::Enter),
                )
            });
            if down || up {
                self.selected = Some(self.selected.map_or(0, |n| {
                    n.saturating_add_signed(if down { 1 } else { -1 })
                        .min(hits.len() - 1)
                }));
                self.scroll = true;
            }
            if enter {
                chosen = self.selected;
            }
        }
        let height = if hits[0].line.is_some() { 60. } else { 43. };
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt("hits")
            .auto_shrink([false, false]);
        if self.scroll {
            let y = self.selected.unwrap_or(0) as f32 * height;
            scroll = scroll.vertical_scroll_offset((y - ui.available_height() * 0.35).max(0.));
            self.scroll = false;
        }
        ui.spacing_mut().item_spacing.y = 0.;
        scroll.show_rows(ui, height, hits.len(), |ui, range| {
            for i in range {
                let hit = &hits[i];
                let (r, resp) = ui.allocate_exact_size(
                    vec2(ui.available_width(), height),
                    Sense::click_and_drag(),
                );
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                w::row_fill(ui, p, r, &resp, self.selected == Some(i));
                let top = r.top() + if hit.line.is_some() { 4. } else { 10. };
                icon::draw(
                    ui.painter(),
                    Icon::File,
                    pos2(r.left() + 20., top + 12.),
                    16.,
                    p.blue,
                );
                let left = r.left() + 38.;
                let end = r.right() - 28.;
                let pos = hit.line.map(|n| format!("{n}:{}", hit.column.unwrap_or(1)));
                let path = label(&hit.path);
                let trimmed = path
                    .strip_prefix(&label(&self.root))
                    .unwrap_or(&path)
                    .trim_start_matches(['\\', '/']);
                let width = pos.as_ref().map_or(0., |text| text.len() as f32 * 9. + 15.);
                let rect =
                    |x: f32, y: f32, w: f32| Rect::from_min_max(pos2(x, y), pos2(w, y + 23.));
                w::cell(
                    ui,
                    rect(left, top, end - width),
                    trimmed,
                    strong(14.),
                    p.text,
                );
                if let Some(text) = &pos {
                    w::cell(ui, rect(end - width, top, end), text, mono(13.), p.accent);
                    w::cell(
                        ui,
                        rect(left, top + 23., end),
                        &hit.preview,
                        mono(13.),
                        p.secondary,
                    );
                }
                icon::draw(
                    ui.painter(),
                    Icon::Chevron,
                    r.right_center() - vec2(13., 0.),
                    15.,
                    p.quiet,
                );
                if resp.drag_started() {
                    resp.dnd_set_drag_payload(hit.path.clone());
                }
                if resp.clicked() {
                    chosen = Some(i)
                }
                resp.context_menu(|ui| {
                    if ui.button("Copy path").clicked() {
                        crate::ui::copy::text(ui.ctx(), path.clone());
                        ui.close();
                    }
                    if ui.button("Insert in Terminal").clicked() {
                        *intent = Some(Intent::Insert(hit.path.clone()));
                        ui.close();
                    }
                    if let Some(dir) = hit.path.parent()
                        && ui.button("Open containing folder").clicked()
                    {
                        *intent = Some(Intent::Browse(dir.into()));
                        ui.close();
                    }
                });
                resp.on_hover_text(path);
            }
        });
        if let Some(i) = chosen {
            let hit = &hits[i];
            self.selected = Some(i);
            *intent = Some(Intent::Open(hit.path.clone(), hit.line));
        }
    }
}
