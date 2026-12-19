mod index;
mod map;
pub(super) mod review;
mod table;

use super::{
    Intent,
    icon::Icon,
    style::{Paint, mono, sans, strong},
    widgets::{self as w, Tone},
};
use eframe::egui::{self, Align, Layout, Rect, Sense, Ui, pos2, vec2};
use index::{Filter, Mode, Rows};
use pirogue::clock::Instant;
use pirogue::{
    disk::{
        self, Id, Kind, Metric, ROOT, Scan,
        cleanup::{self, MAX_FILES},
        duplicates::Duplicates,
    },
    files::{bytes, capacity, clean, counted, label, roots},
    job::Job,
};
use review::Review;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

#[derive(Default)]
pub struct Storage {
    path: String,
    source: Option<PathBuf>,
    tree: Option<Arc<Scan>>,
    scan: Option<Job<Arc<Scan>>>,
    err: Option<String>,
    filter: Filter,
    delayed: Option<Instant>,
    listing: Option<Job<Rows>>,
    rows: Rows,
    dupes: Option<Arc<Duplicates>>,
    compare: Option<Job<Arc<Duplicates>>>,
    min_kib: u32,
    selection: Option<Id>,
    picked: BTreeSet<Id>,
    review: Review,
    reset_scroll: bool,
    places: Option<Job<Vec<Place>>>,
    known: Vec<Place>,
    choosing: bool,
    old: bool,
    compact_list: bool,
    /// Files handed to the open review, checked against the disk once it ends.
    reviewed: Vec<Id>,
    /// Files removed from this scan's view after cleanups since it was read.
    adjusted: usize,
    /// The folder and view to return to once a rescan finishes.
    keep: Option<(PathBuf, Filter)>,
    /// The sort and view a new scan starts with, remembered between launches.
    preferred: Option<(Metric, Mode)>,
}
struct Place {
    path: PathBuf,
    title: String,
    detail: String,
    cleanup: bool,
}

/// The file is no longer at its scanned path.
fn moved(path: &Path) -> bool {
    matches!(pirogue::fs::symlink_metadata(path), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}

fn place_row(ui: &mut Ui, p: Paint, option: &Place) -> bool {
    let (r, response) = w::row(ui, 48.);
    ui.painter().rect_filled(
        r,
        6.,
        if response.hovered() {
            p.hover
        } else {
            p.raised
        },
    );
    let (icon, color) = if option.cleanup {
        (Icon::Folder, p.amber)
    } else {
        (Icon::Disk, p.accent)
    };
    super::icon::draw(
        ui.painter(),
        icon,
        r.left_center() + vec2(22., 0.),
        20.,
        color,
    );
    let top = Rect::from_min_size(r.min + vec2(44., 4.), vec2(r.width() - 80., 20.));
    w::cell(ui, top, &option.title, strong(14.), p.text);
    w::cell(
        ui,
        top.translate(vec2(0., 19.)),
        &option.detail,
        sans(12.5),
        p.secondary,
    );
    super::icon::draw(
        ui.painter(),
        Icon::Chevron,
        r.right_center() - vec2(18., 0.),
        16.,
        p.quiet,
    );
    response.on_hover_text(label(&option.path)).clicked()
}

impl Storage {
    pub fn open(&mut self, path: &Path, scan: bool) {
        if self.source.is_none() || scan {
            self.path = label(path);
            self.min_kib = 1024;
        }
        if scan {
            self.start(path.to_path_buf(), false);
        }
        self.locations();
    }
    fn locations(&mut self) {
        if self.places.is_some() {
            return;
        }
        self.places = Some(Job::start("local-volumes", |ctl| {
            let mut places = Vec::new();
            for dir in roots() {
                ctl.check()?;
                let detail = capacity(&dir).map_or_else(
                    || label(&dir),
                    |(free, total)| format!("{} free of {}", bytes(free), bytes(total)),
                );
                let title = if dir.parent().is_none() {
                    label(&dir)
                } else {
                    "Home".into()
                };
                places.push(Place {
                    path: dir,
                    title,
                    detail,
                    cleanup: false,
                });
            }
            for loc in cleanup::locations() {
                places.push(Place {
                    title: loc.name.into(),
                    detail: label(&loc.path),
                    path: loc.path,
                    cleanup: true,
                });
            }
            Ok(places)
        }));
    }
    fn start(&mut self, path: PathBuf, old: bool) {
        let (metric, mode) = self.preferred();
        self.filter = Filter {
            metric,
            mode,
            ..Filter::default()
        };
        if old {
            self.filter.mode = Mode::Old;
        }
        self.reviewed.clear();
        self.adjusted = 0;
        self.keep = None;
        self.choosing = false;
        self.old = old;
        self.compact_list = false;
        self.source = Some(path.clone());
        self.path = label(&path);
        self.scan = Some(Job::start("space-scan", move |ctl| {
            disk::scan(&path, disk::Options::default(), ctl).map(Arc::new)
        }));
        self.tree = None;
        self.listing = None;
        self.delayed = None;
        self.compare = None;
        self.dupes = None;
        self.rows = Rows::default();
        self.err = None;
        self.picked.clear();
        self.selection = None;
    }
    /// Read the same folder again and return to the same folder and view.
    fn refresh(&mut self) {
        if let Some(path) = self.source.clone() {
            let keep = self
                .tree
                .as_ref()
                .map(|t| (t.path(self.filter.dir), self.filter.clone()));
            self.start(path, self.old);
            self.keep = keep;
        }
    }
    /// After a cleanup, drop the files that are no longer on disk from this
    /// scan instead of scanning everything again. Files that failed to move
    /// stay listed and selected. The folder, view, filter and scroll stay.
    fn forget_moved(&mut self) {
        let ids = std::mem::take(&mut self.reviewed);
        let Some(tree) = self.tree.as_mut() else {
            return;
        };
        let gone: Vec<Id> = ids
            .into_iter()
            .filter(|&id| tree.node(id).kind == Kind::File && moved(&tree.path(id)))
            .collect();
        if gone.is_empty() {
            return;
        }
        self.adjusted += Arc::make_mut(tree).forget(&gone);
        for id in &gone {
            self.picked.remove(id);
        }
        if self.selection.is_some_and(|s| gone.contains(&s)) {
            self.selection = None;
        }
        self.list(true);
    }
    fn preferred(&self) -> (Metric, Mode) {
        self.preferred.unwrap_or((Metric::Allocated, Mode::Map))
    }
    /// The sort and view to remember: `(metric, mode)` as saved names.
    pub fn preferences(&self) -> (&'static str, &'static str) {
        let (metric, mode) = self.preferred();
        let metric = match metric {
            Metric::Allocated => "allocated",
            Metric::Logical => "logical",
        };
        let mode = match mode {
            Mode::Largest => "largest",
            Mode::Types => "types",
            Mode::Old => "old",
            _ => "map",
        };
        (metric, mode)
    }
    pub fn prefer(&mut self, metric: &str, mode: &str) {
        self.preferred = Some((
            match metric {
                "logical" => Metric::Logical,
                _ => Metric::Allocated,
            },
            match mode {
                "largest" => Mode::Largest,
                "types" => Mode::Types,
                "old" => Mode::Old,
                _ => Mode::Map,
            },
        ));
    }
    pub fn busy(&self) -> bool {
        self.review.busy()
    }
    pub fn modal(&self) -> bool {
        self.review.active() || self.choosing
    }
    fn rebuild(&mut self) {
        self.list(false);
    }
    /// List the current view. `keep_place` holds the scroll position and the
    /// highlighted entry, for a view that only lost some files.
    fn list(&mut self, keep_place: bool) {
        let Some(tree) = self.tree.clone() else {
            return;
        };
        let f = self.filter.clone();
        let picked = self.picked.clone();
        let dupes = self.dupes.clone();
        self.listing = Some(Job::start("space-list", move |ctl| {
            f.list(&tree, &picked, dupes.as_deref(), ctl)
        }));
        self.delayed = None;
        if !keep_place {
            self.rows = Rows::default();
            self.reset_scroll = true;
            self.selection = None;
        }
    }
    pub fn poll(&mut self, ctx: &egui::Context) {
        if let Some(result) = Job::poll(&mut self.places) {
            match result {
                Ok(list) => self.known = list,
                Err(e) => self.err = Some(clean(&e.to_string())),
            }
        }
        if let Some(result) = Job::poll(&mut self.scan) {
            match result {
                Ok(tree) => {
                    if let Some((dir, filter)) = self.keep.take() {
                        self.filter = Filter {
                            dir: tree.find_dir(&dir).unwrap_or(ROOT),
                            mode: match filter.mode {
                                // The selection belonged to the old scan.
                                Mode::Selection => Mode::Map,
                                mode => mode,
                            },
                            ..filter
                        };
                    }
                    self.tree = Some(tree);
                    self.rebuild();
                }
                Err(e) => self.err = Some(clean(&e.to_string())),
            }
        }
        if self.delayed.is_some_and(|when| when <= Instant::now()) {
            self.rebuild();
        }
        if let Some(result) = Job::poll(&mut self.compare) {
            match result {
                Ok(set) => {
                    self.dupes = Some(set);
                    if self.filter.mode == Mode::Duplicates {
                        self.rebuild();
                    }
                }
                Err(e) => self.err = Some(clean(&e.to_string())),
            }
        }
        if let Some(result) = Job::poll(&mut self.listing) {
            match result {
                Ok(rows) => self.rows = rows,
                Err(e) => self.err = Some(clean(&e.to_string())),
            }
        }
        if self.review.poll(ctx) {
            self.forget_moved();
        }
        if self.scan.is_some()
            || self.listing.is_some()
            || self.delayed.is_some()
            || self.compare.is_some()
            || self.places.is_some()
        {
            ctx.request_repaint_after(Duration::from_millis(65));
        }
    }
    fn enter(&mut self, id: Id) {
        self.filter.dir = id;
        self.filter.mode = Mode::Map;
        self.filter.query.clear();
        self.filter.extension = None;
        self.rebuild();
    }
    fn mode(&mut self, mode: Mode) {
        self.filter.mode = mode;
        if matches!(mode, Mode::Map | Mode::Largest | Mode::Types | Mode::Old) {
            self.preferred = Some((self.preferred().0, mode));
        }
        self.filter.query.clear();
        self.filter.extension = None;
        self.rebuild();
    }
    fn toggle(&mut self, id: Id) {
        if !self.picked.remove(&id) {
            if self.picked.len() >= MAX_FILES {
                self.err = Some(format!("Review up to {MAX_FILES} files at a time."));
                return;
            }
            if self
                .tree
                .as_ref()
                .is_some_and(|s| s.node(id).kind == Kind::File)
            {
                self.picked.insert(id);
            }
        }
        if self.filter.mode == Mode::Selection {
            self.rebuild();
        }
    }
    pub fn ready(&self) -> bool {
        self.scan.is_none() && self.listing.is_none() && self.delayed.is_none()
    }

    pub fn status(&self) -> String {
        if let Some(job) = &self.scan {
            let (n, b) = job.control.progress();
            return format!(
                "Scanning   ·   {}   ·   {}",
                counted(n, "entry", "entries"),
                bytes(b)
            );
        }
        if let Some(t) = &self.tree {
            let s = &t.stats;
            return format!(
                "{}    ·    {}    ·    {}    ·    {} ms",
                counted(s.unique_files, "file", "files"),
                counted(s.directories, "folder", "folders"),
                counted(s.hard_link_aliases, "hard-link alias", "hard-link aliases"),
                s.elapsed_ms
            );
        }
        "Select a local folder or volume to inspect".into()
    }
    fn toolbar(&mut self, ui: &mut Ui, p: Paint) {
        let width = ui.available_width();
        ui.horizontal(|ui| {
            w::title(ui, p, "Storage");
            if width > 795.
                && let Some(t) = self.tree.as_ref()
            {
                let (text, tone) = if t.node(ROOT).partial {
                    ("Partial scan", p.amber)
                } else if self.adjusted > 0 {
                    ("Adjusted after cleanup", p.amber)
                } else {
                    ("Scanned", p.accent)
                };
                w::pill(ui, p, text, tone);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                #[cfg(windows)]
                if w::action(
                    ui,
                    p,
                    Icon::Undo,
                    if width > 675. { "Recovery" } else { "" },
                    Tone::Quiet,
                )
                .on_hover_text("Restore or purge saved recovery copies")
                .clicked()
                {
                    self.review.recovery();
                }
                if w::action(ui, p, Icon::Folder, "Volumes & caches", Tone::Normal).clicked() {
                    self.choosing = true;
                    self.locations();
                }
            });
        });
        ui.add_space(2.);
        ui.horizontal(|ui| {
            // Leave room for Scan and Rescan so the row never widens the page.
            let labeled = ui.available_width() > 640.;
            let reserve = if labeled { 250. } else { 160. };
            let width = (ui.available_width() - reserve).max(160.);
            let path = ui.add(
                egui::TextEdit::singleline(&mut self.path)
                    .align(egui::Align2::LEFT_CENTER)
                    .font(mono(13.5))
                    .desired_width(width + 22.)
                    .margin(egui::Margin::symmetric(11, 8))
                    .hint_text("Choose a local folder")
                    .char_limit(32767),
            );
            if self.scan.is_some() {
                if w::action(ui, p, Icon::Close, "Cancel", Tone::Normal).clicked() {
                    self.scan = None;
                }
            } else if (path.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                || w::action(ui, p, Icon::Search, "Scan", Tone::Primary).clicked()
            {
                let typed = PathBuf::from(&self.path);
                if self.source.as_ref().is_some_and(|p| label(p) == self.path) {
                    self.refresh();
                } else if pirogue::files::absolute(&typed) {
                    self.start(typed, false);
                } else {
                    self.err = Some("Enter an absolute directory path.".into());
                }
            }
            if self.scan.is_none()
                && self.source.is_some()
                && w::action(
                    ui,
                    p,
                    Icon::Reload,
                    if labeled { "Rescan" } else { "" },
                    if self.adjusted > 0 {
                        Tone::Active
                    } else {
                        Tone::Quiet
                    },
                )
                .on_hover_text("Read this folder again and keep the current view")
                .clicked()
            {
                self.refresh();
            }
        });
        if self.adjusted > 0 && self.scan.is_none() {
            w::caption(
                ui,
                p,
                format!(
                    "{} removed from this view after cleanup. Sizes are approximate until you rescan.",
                    counted(self.adjusted, "moved file", "moved files")
                ),
            );
        }
        if let Some(msg) = &self.err {
            let msg = msg.clone();
            ui.horizontal(|ui| {
                if w::tool(ui, p, Icon::Close, "Dismiss").clicked() {
                    self.err = None
                }
                w::ellipsis(ui, &msg, sans(13.), p.amber);
            });
        }
    }

    pub fn show(&mut self, ui: &mut Ui, p: Paint, intent: &mut Option<Intent>) {
        self.toolbar(ui, p);
        if let Some(job) = &self.scan {
            let (count, amount) = job.control.progress();
            ui.add_space(30.);
            w::busy(
                ui,
                p,
                &format!(
                    "Reading directories   ·   {}   ·   {}",
                    counted(count, "entry", "entries"),
                    bytes(amount)
                ),
            );
        } else if let Some(tree) = self.tree.clone() {
            self.overview(ui, p, &tree);
            self.controls(ui, p, &tree);
            self.content(ui, p, &tree, intent);
        } else {
            ui.add_space(8.);
            self.places(ui, p);
        }
        if self.choosing {
            let res = egui::Modal::new(egui::Id::unique("choose-volume")).show(ui.ctx(), |ui| {
                ui.set_width((ui.ctx().content_rect().width() - 64.).min(630.));
                ui.set_max_height((ui.ctx().content_rect().height() - 95.).max(220.));
                ui.horizontal(|ui| {
                    w::title(ui, p, "Volumes and caches");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if w::tool(ui, p, Icon::Close, "Back").clicked() {
                            self.choosing = false;
                        }
                    });
                });
                self.places(ui, p);
            });
            if res.should_close() {
                self.choosing = false;
            }
        }
        self.review.show(ui.ctx(), p);
    }
    fn places(&mut self, ui: &mut Ui, p: Paint) {
        let mut scan = None;
        egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
            if self.places.is_some() && self.known.is_empty() {
                w::busy(ui, p, "Discovering local volumes…");
                return;
            }
            for caches in [false, true] {
                ui.add_space(6.);
                let category = if caches {
                    "Cache and temporary files"
                } else {
                    "Local folders and volumes"
                };
                w::label(ui, p, category);
                if caches {
                    w::caption(ui, p, "Review files older than 14 days. Close the relevant apps before moving cache files.");
                }
                let mut count = 0;
                for place in self.known.iter().filter(|e| e.cleanup == caches) {
                    count += 1;
                    if place_row(ui, p, place) {
                        scan = Some((place.path.clone(), caches));
                    }
                }
                if count == 0 {
                    w::caption(ui, p, "No accessible locations found.");
                }
            }
        });
        if let Some((path, cache)) = scan {
            self.start(path, cache);
        }
    }

    fn overview(&mut self, ui: &mut Ui, p: Paint, tree: &Scan) {
        let s = &tree.stats;
        let id = if self.filter.mode == Mode::Map {
            self.filter.dir
        } else {
            ROOT
        };
        let node = tree.node(id);
        let skipped = s.links_skipped + s.special_skipped + s.mounts_skipped + s.errors;
        let warn = skipped != 0 || s.truncated || node.partial;
        let compact = ui.available_width() < 750. || ui.available_height() < 390.;
        let h = if compact { 34. } else { 59. };
        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
        ui.painter().rect_filled(r, 8., p.surface);
        let fields = [
            ("Allocated", bytes(node.bytes(Metric::Allocated)), p.accent),
            ("Logical", bytes(node.bytes(Metric::Logical)), p.blue),
            ("Files", node.files.to_string(), p.text),
            (
                if s.truncated {
                    "Limit reached"
                } else {
                    "Skipped"
                },
                if node.partial {
                    "Partial".into()
                } else {
                    skipped.to_string()
                },
                if warn { p.amber } else { p.text },
            ),
        ];
        for (i, (key, value, fg)) in fields.iter().enumerate() {
            let width = r.width() * [0.29, 0.29, 0.21, 0.21][i];
            let x = r.left() + r.width() * [0., 0.29, 0.58, 0.79][i] + 12.;
            let at = Rect::from_min_size(pos2(x, r.top()), vec2(width - 16., r.height()));
            if compact {
                w::cell(ui, at, &format!("{key}  {value}"), strong(12.5), *fg);
            } else {
                w::cell(
                    ui,
                    at.translate(vec2(0., -12.)),
                    key,
                    sans(12.5),
                    p.secondary,
                );
                w::cell(ui, at.translate(vec2(0., 10.)), value, strong(18.), *fg);
            }
        }
        resp.on_hover_text(format!("{}, {}, {}, {}, {}.\nAllocated size uses filesystem reports. Logical size counts file contents.{}",
            counted(s.links_skipped,"link","links"), counted(s.mounts_skipped,"mount","mounts"), counted(s.special_skipped,"special file","special files"), counted(s.errors,"error","errors"), counted(s.hard_link_aliases,"hard-link alias","hard-link aliases"),
            if s.truncated{"\nEntry limit reached. Scan a smaller subtree for a complete result."}else{""}));
    }
    fn controls(&mut self, ui: &mut Ui, p: Paint, tree: &Arc<Scan>) {
        let width = ui.available_width();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.;
            if width >= 930. {
                for m in [
                    Mode::Map,
                    Mode::Largest,
                    Mode::Types,
                    Mode::Duplicates,
                    Mode::Old,
                    Mode::Selection,
                ] {
                    if w::switch(ui, p, self.filter.mode == m, m.title()).clicked() {
                        self.mode(m);
                    }
                }
            } else {
                egui::ComboBox::from_id_salt("space-mode")
                    .selected_text(self.filter.mode.title())
                    .width(121.)
                    .show_ui(ui, |ui| {
                        for m in [
                            Mode::Map,
                            Mode::Largest,
                            Mode::Types,
                            Mode::Duplicates,
                            Mode::Old,
                            Mode::Selection,
                        ] {
                            if ui
                                .selectable_label(self.filter.mode == m, m.title())
                                .clicked()
                            {
                                self.mode(m);
                            }
                        }
                    });
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled_ui(!self.picked.is_empty(), |ui| {
                    if w::action(
                        ui,
                        p,
                        Icon::Trash,
                        &format!("Review ({})", self.picked.len()),
                        Tone::Danger,
                    )
                    .clicked()
                    {
                        self.reviewed = self.picked.iter().copied().collect();
                        self.review.start(tree.clone(), self.reviewed.clone());
                    }
                });
                for (m, l) in [(Metric::Logical, "Logical"), (Metric::Allocated, "On disk")] {
                    if w::switch(ui, p, self.filter.metric == m, l).clicked() {
                        self.filter.metric = m;
                        self.preferred = Some((m, self.preferred().1));
                        self.rebuild();
                    }
                }
            });
        });
        ui.horizontal(|ui| {
            let wide = width >= 840.;
            let max = (width * 0.31).clamp(146., 340.);
            let field = w::field(
                ui,
                p,
                "space-filter",
                &mut self.filter.query,
                "Filter names…",
                max,
            );
            if field.changed() {
                self.delayed = Some(Instant::now() + Duration::from_millis(125));
                ui.ctx().request_repaint();
            }
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::F)) {
                field.request_focus();
            }
            match self.filter.mode {
                Mode::Map => {
                    let id = self.filter.dir;
                    if width < 940. {
                        let hint = if self.compact_list {
                            "Show treemap"
                        } else {
                            "Show list"
                        };
                        if w::action(
                            ui,
                            p,
                            if self.compact_list {
                                Icon::Grid
                            } else {
                                Icon::Layers
                            },
                            if width < 590. {
                                ""
                            } else if self.compact_list {
                                "Map"
                            } else {
                                "List"
                            },
                            Tone::Normal,
                        )
                        .on_hover_text(hint)
                        .clicked()
                        {
                            self.compact_list = !self.compact_list;
                        }
                    }
                    ui.add_enabled_ui(id != ROOT, |ui| {
                        if w::tool(ui, p, Icon::Up, "Parent").clicked()
                            && let Some(parent) = tree.node(id).parent()
                        {
                            self.enter(parent);
                        }
                    });
                    if w::tool(ui, p, Icon::Disk, "Scan root").clicked() {
                        self.enter(ROOT);
                    }
                    w::ellipsis(
                        ui,
                        &label(&tree.path(self.filter.dir)),
                        mono(13.),
                        p.secondary,
                    );
                }
                Mode::Largest => {
                    if let Some(ext) = &self.filter.extension
                        && w::action(
                            ui,
                            p,
                            Icon::Close,
                            &clean(&ext.to_string_lossy()),
                            Tone::Active,
                        )
                        .clicked()
                    {
                        self.filter.extension = None;
                        self.rebuild();
                    }
                    w::caption(
                        ui,
                        p,
                        format!(
                            "{} across this scan",
                            counted(self.rows.matches, "matching file", "matching files")
                        ),
                    );
                }
                Mode::Types => {
                    w::caption(ui, p, "Choose a type to inspect its largest files.");
                }
                Mode::Selection => {
                    if w::action(ui, p, Icon::Close, "Clear", Tone::Quiet).clicked() {
                        self.picked.clear();
                        self.rebuild();
                    }
                    let size = self
                        .picked
                        .iter()
                        .map(|&id| tree.node(id).bytes(self.filter.metric))
                        .fold(0u64, u64::saturating_add);
                    w::caption(
                        ui,
                        p,
                        format!("{} selected   ·   {}", self.picked.len(), bytes(size)),
                    );
                }
                Mode::Old => {
                    w::caption(ui, p, "Older than");
                    if ui
                        .add(
                            egui::DragValue::new(&mut self.filter.days)
                                .range(1..=36500)
                                .suffix(" days"),
                        )
                        .changed()
                    {
                        self.delayed = Some(Instant::now() + Duration::from_millis(180));
                    }
                    let available = !self.rows.ids.is_empty() && self.delayed.is_none();
                    ui.add_enabled_ui(available, |ui| {
                        if w::action(
                            ui,
                            p,
                            Icon::Check,
                            if wide { "Select shown" } else { "Select" },
                            Tone::Normal,
                        )
                        .on_hover_text(
                            "Replace selection with these displayed candidates for review",
                        )
                        .clicked()
                        {
                            self.picked = self.rows.ids.iter().copied().take(MAX_FILES).collect();
                        }
                    });
                    if wide {
                        w::caption(ui, p, format!("{} candidates", self.rows.ids.len()));
                    }
                }
                Mode::Duplicates => {
                    if let Some(job) = &self.compare {
                        let (n, b) = job.control.progress();
                        if w::action(ui, p, Icon::Close, "Stop", Tone::Normal).clicked() {
                            self.compare = None;
                        }
                        w::caption(ui, p, format!("{n} checked   ·   {}", bytes(b)));
                    } else {
                        if wide {
                            w::caption(ui, p, "Minimum");
                        }
                        if ui
                            .add(
                                egui::DragValue::new(&mut self.min_kib)
                                    .range(1..=1_073_741_824)
                                    .suffix(" KiB"),
                            )
                            .changed()
                        {
                            self.dupes = None;
                            self.rows = Rows::default();
                            self.listing = None;
                        }
                        if w::action(ui, p, Icon::Layers, "Compare", Tone::Normal).clicked() {
                            let tree = tree.clone();
                            let minimum = u64::from(self.min_kib) * 1024;
                            self.dupes = None;
                            self.rows = Rows::default();
                            self.compare = Some(Job::start("verify-duplicates", move |ctl| {
                                tree.duplicates(minimum, ctl).map(Arc::new)
                            }));
                        }
                        if let Some(set) = &self.dupes
                            && wide
                        {
                            w::caption(
                                ui,
                                p,
                                format!(
                                    "{}   ·   {} repeated   ·   {} skipped",
                                    counted(self.rows.matches, "group", "groups"),
                                    bytes(self.rows.total),
                                    set.unreadable_or_changed
                                ),
                            );
                        }
                    }
                }
            }
        });
        if self.rows.omitted > 0 {
            w::caption(
                ui,
                p,
                format!(
                    "{} omitted. Narrow the filter for more detail.",
                    counted(self.rows.omitted, "additional file", "additional files")
                ),
            );
        }
    }

    fn content(&mut self, ui: &mut Ui, p: Paint, tree: &Scan, intent: &mut Option<Intent>) {
        if self.listing.is_some() {
            w::busy(ui, p, "Ranking entries…");
            return;
        }
        if self.compare.is_some() && self.filter.mode == Mode::Duplicates {
            w::busy(ui, p, "Comparing candidate files byte for byte…");
            return;
        }
        if self.filter.mode == Mode::Duplicates && self.dupes.is_none() {
            w::empty(
                ui,
                p,
                Icon::Layers,
                "Compare repeated file sizes",
                "Choose a minimum size, then Compare. Pirogue verifies content before grouping copies.",
            );
            return;
        }
        if self.rows.matches == 0 {
            let (title, hint) = match self.filter.mode {
                Mode::Duplicates => ("No duplicate groups", "Try a smaller minimum size."),
                Mode::Selection => (
                    "No files selected",
                    "Tick individual files in the list to review them here.",
                ),
                Mode::Old => (
                    "No files match this age",
                    "Change the age or choose a different cache.",
                ),
                _ => (
                    "No matching entries",
                    "Clear the filter or open another folder.",
                ),
            };
            w::empty(ui, p, Icon::Search, title, hint);
            return;
        }
        let mut r = ui.available_rect_before_wrap();
        let single = r.width() < 940. && r.height() < 320.;
        if self.filter.mode == Mode::Map && (r.width() >= 940. || !self.compact_list) {
            let mut left = r;
            if r.width() >= 940. {
                left.max.x = r.left() + r.width() * 0.47;
                r.min.x = left.right() + 14.;
            } else if !single {
                left.max.y = r.top() + r.height() * 0.42;
                r.min.y = left.bottom() + 10.;
            }
            let mut pane = w::area(ui, "treemap", left);
            match map::show(
                &mut pane,
                p,
                tree,
                &self.rows,
                self.filter.metric,
                self.selection,
            ) {
                map::Action::Enter(id) => {
                    self.enter(id);
                    return;
                }
                map::Action::Pick(id) => {
                    self.selection = Some(id);
                    if single {
                        self.compact_list = true;
                    }
                }
                map::Action::None => (),
            }
            if single {
                return;
            }
        }
        let mut list = w::area(ui, "entries", r);
        self.table(&mut list, p, tree, intent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pirogue::job::Control;
    use std::fs;

    fn settle(s: &mut Storage) {
        let ctx = egui::Context::default();
        let start = Instant::now();
        while (s.scan.is_some() || s.listing.is_some()) && start.elapsed() < Duration::from_secs(10)
        {
            s.poll(&ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(s.scan.is_none() && s.listing.is_none());
    }

    #[test]
    fn a_cleanup_keeps_the_view_and_drops_only_files_that_moved() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("sub")).unwrap();
        fs::write(tmp.path().join("sub/moved.bin"), b"0123456789").unwrap();
        fs::write(tmp.path().join("sub/failed.bin"), b"01234").unwrap();
        fs::write(tmp.path().join("other.bin"), b"012").unwrap();
        let tree = Arc::new(
            disk::scan(tmp.path(), disk::Options::default(), &Control::default()).unwrap(),
        );
        let id = |name: &str| {
            tree.iter()
                .find(|(_, n)| n.name() == Path::new(name))
                .unwrap()
                .0
        };
        let (moved, failed) = (id("moved.bin"), id("failed.bin"));
        let sub = tree.find_dir(&tree.root.join("sub")).unwrap();
        let mut s = Storage {
            source: Some(tree.root.clone()),
            tree: Some(tree.clone()),
            ..Default::default()
        };
        s.filter.dir = sub;
        s.filter.metric = Metric::Logical;
        s.filter.query = "bin".into();
        s.picked = BTreeSet::from([moved, failed]);
        s.reviewed = vec![moved, failed];
        fs::remove_file(tree.path(moved)).unwrap();
        drop(tree);

        s.forget_moved();
        settle(&mut s);
        assert_eq!(s.adjusted, 1);
        assert_eq!(
            s.picked,
            BTreeSet::from([failed]),
            "a failed move stays selected"
        );
        assert_eq!((s.filter.dir, s.filter.query.as_str()), (sub, "bin"));
        assert_eq!(s.rows.ids, [failed]);
        let tree = s.tree.clone().unwrap();
        assert_eq!(tree.node(ROOT).bytes(Metric::Logical), 8);
        assert_eq!(tree.node(sub).bytes(Metric::Logical), 5);

        // A rescan reads the folder again and returns to the same folder and view.
        s.refresh();
        assert_eq!(s.adjusted, 0);
        settle(&mut s);
        let fresh = s.tree.clone().unwrap();
        assert!(!Arc::ptr_eq(&fresh, &tree));
        assert_eq!(fresh.path(s.filter.dir), tree.path(sub));
        assert_eq!(s.filter.query, "bin");
        assert_eq!(s.filter.metric, Metric::Logical);
        assert_eq!(s.rows.ids.len(), 1);
    }

    #[test]
    fn preferred_sort_and_view_start_new_scans() {
        let mut s = Storage::default();
        assert_eq!(s.preferences(), ("allocated", "map"));
        s.prefer("logical", "largest");
        assert_eq!(s.preferences(), ("logical", "largest"));
        s.prefer("nonsense", "duplicates");
        assert_eq!(s.preferences(), ("allocated", "map"));
        s.prefer("logical", "types");
        let tmp = tempfile::tempdir().unwrap();
        s.start(tmp.path().to_owned(), false);
        assert_eq!(
            (s.filter.metric, s.filter.mode),
            (Metric::Logical, Mode::Types)
        );
        // Cache locations still open on old files.
        s.start(tmp.path().to_owned(), true);
        assert_eq!(s.filter.mode, Mode::Old);
        settle(&mut s);
    }
}
