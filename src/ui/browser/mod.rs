#[cfg(test)]
mod enter_tests;
mod gpu;
mod listing;
mod motion;
mod reading;
mod viewer;

use super::{
    Intent,
    icon::{self, Icon},
    style::{Paint, sans},
    widgets::{self as w, Tone},
};
use eframe::egui::{self, Align, Key, Layout, Modifiers, Rect, Sense, Ui, pos2, vec2};
use listing::{Filter, Folder, Kind, Sort};
use pirogue::{
    files::{bytes, clean, counted, date, invalid, is_link, label, roots},
    job::Job,
    preview::Mode,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use viewer::Viewer;

#[derive(Default)]
pub struct Browser {
    pub root: PathBuf,
    address: String,
    previous: Vec<PathBuf>,
    next: Vec<PathBuf>,
    folder: Option<Arc<Folder>>,
    listing: Option<Job<Folder>>,
    filter: Filter,
    rows: Vec<usize>,
    sorting: Option<Job<Vec<usize>>>,
    delayed: Option<Instant>,
    error: Option<String>,
    viewer: Option<Viewer>,
    gpu: gpu::Gpu,
    wide: bool,
    split: f32,
    last_row: Option<usize>,
    /// The highlighted entry's name while a sort or filter runs, so the highlight follows it.
    keep: Option<std::ffi::OsString>,
    /// Enter arrived before a typed filter was applied; open the highlighted match once it is.
    open_when_sorted: bool,
    scroll: bool,
    places: Vec<PathBuf>,
    dropped: Option<Job<(PathBuf, bool)>>,
}

impl Browser {
    pub fn open(&mut self, path: &Path) {
        if self.root != path {
            self.visit(path.to_owned());
        }
    }
    pub fn preview(&mut self, ctx: &egui::Context, path: PathBuf, line: Option<u64>) {
        if let Some(parent) = path.parent() {
            self.open(parent)
        }
        self.viewer = Some(Viewer::open(
            ctx,
            path,
            line.map_or(Mode::Auto, Mode::Source),
        ));
        self.scroll = true;
    }
    /// Show the requested screenshot without navigating to or listing the
    /// user's temporary directory. Keep the workbench's working directory.
    pub(super) fn preview_clipboard(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.viewer = Some(Viewer::open(ctx, path, Mode::Auto));
        self.wide = true;
    }
    pub fn receive(&mut self, path: PathBuf) {
        self.dropped = Some(Job::start("check dropped file", move |_| {
            let meta = std::fs::symlink_metadata(&path)?;
            if is_link(&meta) || !(meta.is_file() || meta.is_dir()) {
                return Err(invalid("Drop a file or folder without links"));
            }
            Ok((path, meta.is_dir()))
        }));
    }
    pub(in crate::ui) fn remember(&self, saved: &mut crate::ui::saved::Saved) {
        if !self.root.as_os_str().is_empty() {
            saved.set_path("files", &self.root);
        }
        saved.set(
            "files.sort",
            match self.filter.sort {
                Sort::Name => "name",
                Sort::Modified => "modified",
                Sort::Size => "size",
            },
        );
        saved.set_flag("files.reverse", self.filter.reverse);
        saved.set_flag("files.hidden", self.filter.hidden);
        if self.split > 0. {
            saved.set("files.split", self.split.round());
        }
    }
    /// Sort, Hidden and the preview split. The folder is the workbench's call.
    pub(in crate::ui) fn restore(&mut self, saved: &crate::ui::saved::Saved) {
        if let Some(sort) = saved.get("files.sort") {
            self.filter.sort = match sort {
                "modified" => Sort::Modified,
                "size" => Sort::Size,
                _ => Sort::Name,
            };
        }
        if let Some(reverse) = saved.flag("files.reverse") {
            self.filter.reverse = reverse;
        }
        if let Some(hidden) = saved.flag("files.hidden") {
            self.filter.hidden = hidden;
        }
        if let Some(split) = saved.number("files.split") {
            self.split = split.clamp(266., 2000.);
        }
    }
    pub fn ready(&self) -> bool {
        self.viewer.as_ref().is_none_or(Viewer::ready)
            && self.listing.is_none()
            && self.sorting.is_none()
            && self.dropped.is_none()
    }
    pub fn maintenance(&mut self, gl: Option<&eframe::glow::Context>, visible: bool) {
        if !visible && let Some(v) = &mut self.viewer {
            v.pause()
        }
        if !self.viewer.as_ref().is_some_and(Viewer::wants_gpu) {
            self.clear(gl)
        }
    }
    pub fn clear(&self, gl: Option<&eframe::glow::Context>) {
        if let Some(gl) = gl {
            self.gpu.clear(gl);
        }
    }
    pub fn status(&self) -> String {
        if let Some(view) = &self.viewer {
            return view.info();
        }
        if let Some(f) = &self.folder {
            let err = if f.errors > 0 {
                format!("   ·   {} unreadable", f.errors)
            } else {
                String::new()
            };
            return format!(
                "{} of {}{err}{}   ·   {}",
                self.rows.len(),
                counted(f.entries.len(), "entry", "entries"),
                if f.limited {
                    "   ·   Limited to 200k"
                } else {
                    ""
                },
                label(&self.root)
            );
        }
        label(&self.root)
    }
    fn visit(&mut self, dir: PathBuf) {
        if self.root != dir && !self.root.as_os_str().is_empty() {
            if self.previous.len() >= 100 {
                self.previous.remove(0);
            }
            self.previous.push(self.root.clone());
            self.next.clear();
        }
        self.navigate(dir);
    }
    fn navigate(&mut self, path: PathBuf) {
        self.address = label(&path);
        self.root = path;
        self.viewer = None;
        self.folder = None;
        self.error = None;
        self.sorting = None;
        self.rows.clear();
        self.filter.text.clear();
        self.last_row = None;
        self.keep = None;
        self.open_when_sorted = false;
        self.scroll = true;
        self.delayed = None;
        let dir = self.root.clone();
        self.listing = Some(Job::start("folder entries", move |ctl| {
            Folder::read(&dir, ctl)
        }));
        if self.places.is_empty() {
            self.places = roots();
        }
    }
    fn history(&mut self, back: bool) {
        let (from, to) = if back {
            (&mut self.previous, &mut self.next)
        } else {
            (&mut self.next, &mut self.previous)
        };
        if let Some(dir) = from.pop() {
            to.push(self.root.clone());
            self.navigate(dir);
        }
    }
    fn up(&mut self) {
        if let Some(parent) = self.root.parent() {
            self.visit(parent.to_owned());
        }
    }
    fn filter(&mut self) {
        if let Some(folder) = self.folder.clone() {
            if let Some(i) = self.last_row
                && let Some(&e) = self.rows.get(i)
            {
                self.keep = Some(folder.entries[e].raw.clone());
            }
            let f = self.filter.clone();
            self.delayed = None;
            self.sorting = Some(Job::start("sort entries", move |ctl| folder.rows(&f, ctl)));
            self.scroll = true;
        }
    }
    pub fn poll(&mut self, ctx: &egui::Context) {
        if let Some(result) = Job::poll(&mut self.dropped) {
            match result {
                Ok((path, true)) => self.visit(path),
                Ok((path, false)) => self.preview(ctx, path, None),
                Err(e) => self.error = Some(clean(&e.to_string())),
            }
        }
        if let Some(result) = Job::poll(&mut self.listing) {
            match result {
                Ok(folder) => {
                    self.folder = Some(Arc::new(folder));
                    self.filter();
                }
                Err(e) => self.error = Some(clean(&e.to_string())),
            }
        }
        if let Some(t) = self.delayed
            && t.elapsed() >= Duration::from_millis(100)
        {
            self.filter();
        }
        if let Some(result) = Job::poll(&mut self.sorting) {
            match result {
                Ok(rows) => {
                    self.rows = rows;
                    let keep = self.keep.take();
                    let find = |name: &std::ffi::OsStr| {
                        self.rows.iter().position(|&i| {
                            self.folder
                                .as_ref()
                                .is_some_and(|f| f.entries[i].raw == name)
                        })
                    };
                    // Keep the highlight on the same entry through a re-sort, a filter or
                    // Hidden; otherwise fall back to the file being previewed.
                    self.last_row = keep.as_deref().and_then(find).or_else(|| {
                        self.viewer
                            .as_ref()
                            .and_then(|v| v.path.file_name())
                            .and_then(find)
                    });
                }
                Err(e) => {
                    // Rows still belong to the last applied filter. Never open one of them.
                    self.open_when_sorted = false;
                    self.keep = None;
                    self.error = Some(clean(&e.to_string()));
                }
            }
        }
        if self.listing.is_some()
            || self.sorting.is_some()
            || self.delayed.is_some()
            || self.dropped.is_some()
        {
            ctx.request_repaint_after(Duration::from_millis(35));
        }
    }
    fn toolbar(&mut self, ui: &mut Ui, p: Paint, intent: &mut Option<Intent>, keyboard: bool) {
        let width = ui.available_width();
        let wide = width > 1030.;
        let tiny = width < 675.;
        let pressed = |k| keyboard && ui.input(|i| i.key_pressed(k) && i.modifiers.alt);
        let (back, next, up) = (
            pressed(Key::ArrowLeft),
            pressed(Key::ArrowRight),
            pressed(Key::ArrowUp),
        );
        ui.spacing_mut().item_spacing.x = 4.;
        ui.horizontal(|ui| {
            let places = w::action(
                ui,
                p,
                Icon::Folder,
                if tiny { "" } else { "Places" },
                Tone::Normal,
            );
            egui::Popup::menu(&places).show(|ui| {
                for (i, path) in self.places.iter().enumerate() {
                    if w::action(
                        ui,
                        p,
                        if i == 0 { Icon::Folder } else { Icon::Disk },
                        if i == 0 && path == &pirogue::files::home().unwrap_or_default() {
                            "Home".to_owned()
                        } else {
                            label(path)
                        }
                        .as_str(),
                        Tone::Quiet,
                    )
                    .clicked()
                    {
                        *intent = Some(Intent::Browse(path.clone()));
                        ui.close();
                    }
                }
            });
            if ui
                .add_enabled_ui(!self.previous.is_empty(), |ui| {
                    w::tool(ui, p, Icon::Back, "Back   Alt+Left")
                })
                .inner
                .clicked()
                || back
            {
                self.history(true)
            }
            if (!tiny
                && ui
                    .add_enabled_ui(!self.next.is_empty(), |ui| {
                        w::tool(ui, p, Icon::Next, "Forward   Alt+Right")
                    })
                    .inner
                    .clicked())
                || next
            {
                self.history(false)
            }
            if w::tool(ui, p, Icon::Up, "Parent folder   Alt+Up").clicked() || up {
                self.up();
            }
            let right = if wide { 365. } else { 149. };
            let field = egui::TextEdit::singleline(&mut self.address)
                .id_salt("file-location")
                .font(sans(14.))
                .hint_text("Folder path")
                .margin(egui::Margin::symmetric(9, 7))
                .desired_width((ui.available_width() - right - 20.).max(80.));
            let r = ui.add(field);
            if keyboard && ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::L)) {
                r.request_focus();
            }
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                let requested = PathBuf::from(&self.address);
                if self.address == label(&self.root) {
                    self.navigate(self.root.clone())
                } else if requested.is_absolute() {
                    self.visit(requested)
                } else {
                    self.visit(self.root.join(requested))
                }
            } else if r.lost_focus() {
                self.address = label(&self.root);
            }
            if w::tool(ui, p, Icon::Reload, "Refresh folder   Ctrl+R").clicked()
                || keyboard && ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::R))
            {
                self.navigate(self.root.clone());
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if w::action(
                    ui,
                    p,
                    Icon::Terminal,
                    if wide { "Terminal" } else { "" },
                    Tone::Normal,
                )
                .on_hover_text("Open terminal here")
                .clicked()
                {
                    *intent = Some(Intent::Shell(self.root.clone()));
                }
                if w::action(
                    ui,
                    p,
                    Icon::Search,
                    if wide { "Search" } else { "" },
                    Tone::Normal,
                )
                .on_hover_text("Search this folder recursively")
                .clicked()
                {
                    *intent = Some(Intent::SearchAt(self.root.clone()));
                }
                if w::action(
                    ui,
                    p,
                    Icon::Disk,
                    if wide { "Storage" } else { "" },
                    Tone::Normal,
                )
                .on_hover_text("Inspect space in this folder")
                .clicked()
                {
                    *intent = Some(Intent::Scan(self.root.clone()));
                }
            });
        });
    }

    pub fn show(&mut self, ui: &mut Ui, p: Paint, intent: &mut Option<Intent>, active: bool) {
        let keyboard = active && !egui::Popup::is_any_open(ui.ctx());
        if keyboard && ui.input(|i| i.key_pressed(Key::Escape)) && !ui.ctx().wants_keyboard_input()
        {
            self.viewer = None;
            self.wide = false;
        }
        if keyboard
            && ui.available_width() >= 840.
            && self.viewer.is_some()
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F11))
        {
            self.wide = !self.wide;
        }
        self.toolbar(ui, p, intent, keyboard);
        ui.add_space(3.);
        if let Some(err) = &self.error {
            ui.colored_label(p.amber, err);
        }
        let rect = ui.available_rect_before_wrap();
        if !rect.is_positive() {
            return;
        }
        let has_viewer = self.viewer.is_some();
        let split = has_viewer && rect.width() >= 840. && !self.wide;
        let mut right = rect;
        if !has_viewer || split {
            let mut left = rect;
            if split {
                if self.split == 0. {
                    self.split = (rect.width() * 0.27).clamp(294., 440.)
                }
                let w = self.split.clamp(266., rect.width() - 490.);
                left.max.x = rect.left() + w;
                right.min.x = left.right() + 12.;
                let gap = Rect::from_min_max(left.right_top(), right.left_bottom());
                let bar = ui
                    .interact(gap, ui.id().with("files-split"), Sense::drag())
                    .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
                if bar.dragged() {
                    self.split = (w + bar.drag_delta().x).clamp(266., rect.width() - 490.);
                }
                if bar.hovered() || bar.dragged() {
                    ui.painter().vline(
                        gap.center().x,
                        gap.y_range(),
                        egui::Stroke::new(2_f32, p.accent),
                    );
                }
            }
            let mut pane = w::area(ui, "file-list", left);
            w::card(p, 10).show(&mut pane, |ui| {
                ui.set_min_size(ui.available_size());
                self.list(ui, p, keyboard, intent);
            });
        }
        if let Some(view) = &mut self.viewer {
            let mut pane = w::area(ui, "file-viewer", right);
            let close = w::card(p, 12)
                .show(&mut pane, |ui| {
                    ui.set_min_size(ui.available_size());
                    view.show(
                        ui,
                        p,
                        &self.gpu,
                        (rect.width() >= 840.).then_some(&mut self.wide),
                        keyboard && !ui.ctx().wants_keyboard_input(),
                    )
                })
                .inner;
            if close {
                self.viewer = None;
                self.wide = false;
            }
        }
    }

    fn list(&mut self, ui: &mut Ui, p: Paint, keyboard: bool, intent: &mut Option<Intent>) {
        let width = ui.available_width();
        let compact = width < 560.;
        let mut refilter = false;
        ui.horizontal(|ui| {
            if !compact {
                w::title(ui, p, "Files");
                w::pill(ui, p, &self.rows.len().to_string(), p.accent);
                ui.add_space(10.);
            }
            let input = w::field(
                ui,
                p,
                "file-filter",
                &mut self.filter.text,
                "Filter files…",
                (ui.available_width() - 82.).min(440.),
            );
            if keyboard && ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::F)) {
                input.request_focus();
            }
            if input.changed() {
                self.delayed = Some(Instant::now());
            }
            if w::switch(ui, p, self.filter.hidden, "Hidden")
                .on_hover_text("Show hidden entries")
                .clicked()
            {
                self.filter.hidden = !self.filter.hidden;
                refilter = true;
            }
        });
        ui.horizontal(|ui| {
            for (sort, text) in [
                (Sort::Name, "Name"),
                (Sort::Modified, "Modified"),
                (Sort::Size, "Size"),
            ] {
                let selected = self.filter.sort == sort;
                let title = if selected {
                    format!("{text} {}", if self.filter.reverse { "↓" } else { "↑" })
                } else {
                    text.to_owned()
                };
                if w::switch(ui, p, selected, &title).clicked() {
                    self.filter.reverse = if selected {
                        !self.filter.reverse
                    } else {
                        sort != Sort::Name
                    };
                    self.filter.sort = sort;
                    refilter = true;
                }
            }
            if self.sorting.is_some() || self.delayed.is_some() {
                ui.add(egui::Spinner::new().size(12.));
            }
            if width > 720. {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    w::caption(ui, p, "Enter to open    ·    Drag a path to Terminal");
                });
            }
        });
        if refilter {
            self.filter();
        }
        if self.delayed.is_some() || self.sorting.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(40));
        }
        ui.separator();
        if let Some(job) = &self.listing {
            w::busy(
                ui,
                p,
                &format!(
                    "Reading {}…",
                    counted(job.control.progress().0, "entry", "entries")
                ),
            );
            return;
        }
        let Some(folder) = self.folder.clone() else {
            return;
        };
        if self.rows.is_empty() {
            if self.sorting.is_none() && self.delayed.is_none() {
                self.open_when_sorted = false;
            } else if keyboard
                && !ui.ctx().wants_keyboard_input()
                && ui.input(|i| i.key_pressed(Key::Enter))
            {
                // The last filter matched nothing and a new one is still being applied.
                if self.delayed.is_some() {
                    self.filter();
                }
                self.open_when_sorted = true;
            }
            w::empty(
                ui,
                p,
                Icon::Folder,
                if self.filter.text.is_empty() {
                    "No visible files"
                } else {
                    "No matching files"
                },
                "Try a different filter or show hidden entries.",
            );
            return;
        }
        let mut open = None;
        let mut highlight = None;
        if self.open_when_sorted && self.sorting.is_none() && self.delayed.is_none() {
            self.open_when_sorted = false;
            open = Some(self.last_row.unwrap_or(0));
        }
        if keyboard && !ui.ctx().wants_keyboard_input() {
            let (arrow, enter, up) = ui.input(|i| {
                (
                    if i.key_pressed(Key::ArrowUp) {
                        -1
                    } else if i.key_pressed(Key::ArrowDown) {
                        1
                    } else {
                        0
                    },
                    i.key_pressed(Key::Enter),
                    i.key_pressed(Key::Backspace),
                )
            });
            if up {
                self.up();
                return;
            }
            if arrow != 0 {
                self.last_row = Some(self.last_row.map_or(0, |n| {
                    n.saturating_add_signed(arrow).min(self.rows.len() - 1)
                }));
                self.scroll = true;
            }
            if enter {
                // Enter straight after typing must not open a row from the unfiltered list.
                if self.delayed.is_some() || self.sorting.is_some() {
                    if self.delayed.is_some() {
                        self.filter();
                    }
                    self.open_when_sorted = true;
                } else {
                    open = Some(self.last_row.unwrap_or(0));
                }
            }
        }
        ui.spacing_mut().item_spacing.y = 0.;
        let height = if compact { 37. } else { 42. };
        let mut scroll = egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_salt("folder-list");
        if self.scroll && self.sorting.is_none() {
            let y = self.last_row.unwrap_or(0) as f32 * height;
            scroll = scroll.vertical_scroll_offset((y - ui.available_height() * 0.42).max(0.));
            self.scroll = false;
        }
        scroll.show_rows(ui, height, self.rows.len(), |ui, range| {
            for i in range {
                let e = &folder.entries[self.rows[i]];
                let selected = self.last_row == Some(i);
                let (r, resp) = ui.allocate_exact_size(
                    vec2(ui.available_width(), height),
                    Sense::click_and_drag(),
                );
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                w::row_fill(ui, p, r, &resp, selected);
                let (symbol, color, kind) = match e.kind {
                    Kind::Folder => (Icon::Folder, p.amber, "Folder"),
                    Kind::Link => (Icon::Next, p.quiet, "Link"),
                    Kind::Other => (Icon::File, p.quiet, "Special"),
                    Kind::File => {
                        let ext = e.name.rsplit_once('.').map_or("", |(_, ext)| ext);
                        let (icon, color) = match ext.to_ascii_lowercase().as_str() {
                            "mp4" | "webm" | "mkv" | "mov" | "avi" => (Icon::Play, p.rose),
                            "obj" | "stl" | "glb" => (Icon::Layers, p.purple),
                            "png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp" => (Icon::Grid, p.blue),
                            "docx" | "pdf" | "doc" | "odt" | "rtf" | "md" => (Icon::File, p.accent),
                            _ => (Icon::File, p.secondary),
                        };
                        (icon, color, if ext.is_empty() { "File" } else { ext })
                    }
                };
                icon::draw(
                    ui.painter(),
                    symbol,
                    r.left_center() + vec2(21., 0.),
                    18.,
                    color,
                );
                let end = r.right() - 10.;
                let modified = width >= 600.;
                let tags = width >= 760.;
                let size_col = if compact { end - 74. } else { end - 102. };
                let date_col = if modified { size_col - 151. } else { size_col };
                let kind_col = if tags { date_col - 110. } else { date_col };
                let column =
                    |x: f32, y: f32| Rect::from_min_max(pos2(x, r.top()), pos2(y, r.bottom()));
                let clipped = w::cell(
                    ui,
                    column(r.left() + 40., kind_col - 6.),
                    &e.name,
                    if compact { sans(13.) } else { sans(14.5) },
                    if selected { p.accent } else { p.text },
                );
                if tags {
                    w::cell(ui, column(kind_col, date_col - 6.), kind, sans(13.), color);
                }
                if modified {
                    w::cell(
                        ui,
                        column(date_col, size_col - 6.),
                        &e.modified.map_or_else(|| "—".into(), date),
                        sans(13.),
                        p.secondary,
                    );
                }
                if e.kind == Kind::File {
                    w::cell(
                        ui,
                        column(size_col, end),
                        &bytes(e.bytes),
                        sans(if compact { 12. } else { 13. }),
                        p.secondary,
                    );
                } else if e.kind == Kind::Folder {
                    icon::draw(
                        ui.painter(),
                        Icon::Chevron,
                        r.right_center() - vec2(18., 0.),
                        14.,
                        p.quiet,
                    );
                } else {
                    w::cell(ui, column(size_col, end), kind, sans(12.), p.quiet);
                }
                let path = self.root.join(&e.raw);
                if resp.drag_started() {
                    resp.dnd_set_drag_payload(path.clone());
                }
                if resp.clicked() {
                    open = Some(i)
                }
                // The menu acts on the row it was opened on, so highlight that row.
                if resp.secondary_clicked() {
                    highlight = Some(i);
                }
                resp.context_menu(|ui| {
                    if ui.button("Copy path").clicked() {
                        ui.ctx().copy_text(label(&path));
                        ui.close();
                    }
                    if ui.button("Insert path in Terminal").clicked() {
                        *intent = Some(Intent::Insert(path.clone()));
                        ui.close();
                    }
                    if e.kind == Kind::Folder {
                        if ui.button("Open terminal here").clicked() {
                            *intent = Some(Intent::Shell(path.clone()));
                            ui.close();
                        }
                        if ui.button("Inspect disk space").clicked() {
                            *intent = Some(Intent::Scan(path.clone()));
                            ui.close();
                        }
                        if ui.button("Search here").clicked() {
                            *intent = Some(Intent::SearchAt(path.clone()));
                            ui.close();
                        }
                    }
                });
                if clipped {
                    resp.on_hover_text(&e.name);
                }
            }
        });
        if let Some(i) = highlight {
            self.last_row = Some(i);
        }
        if let Some(i) = open.filter(|&i| i < self.rows.len()) {
            self.last_row = Some(i);
            let e = &folder.entries[self.rows[i]];
            let path = self.root.join(&e.raw);
            self.error = None;
            match e.kind {
                Kind::Folder => self.visit(path),
                Kind::File => *intent = Some(Intent::Open(path, None)),
                // A junction or a link to a folder opens its target folder. Listings never
                // read through a link, so the address shows where the files really are.
                Kind::Link => {
                    match std::fs::canonicalize(&path) {
                        Ok(target) if target.is_dir() => self.visit(target),
                        Ok(_) => self.error = Some(
                            "Links to files are excluded from preview. Open the target instead."
                                .into(),
                        ),
                        Err(e) => {
                            self.error =
                                Some(clean(&format!("This link's target can't be opened: {e}")))
                        }
                    }
                }
                Kind::Other => {
                    self.error = Some("Devices and special files are excluded from preview.".into())
                }
            }
        }
    }
}
