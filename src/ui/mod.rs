mod apps;
mod browser;
mod capture;
pub(crate) mod chrome;
mod copy;
mod desktop;
pub use desktop::Desktop;
mod find;
mod icon;
mod monitor;
mod palette;
#[cfg(windows)]
pub(crate) mod restart;
pub(crate) use monitor::Monitor;
pub(crate) mod saved;
pub(crate) mod shortcuts;
mod storage;
pub mod style;
mod term;
#[cfg(windows)]
pub(crate) mod turns;
#[cfg(target_arch = "wasm32")]
mod web;
mod widgets;

use apps::Apps;
use capture::Capture;
use eframe::egui::{self, Align, Align2, Key, Layout, Modifiers, Rect, Ui, pos2, vec2};
use icon::Icon;
use std::path::PathBuf;
use style::{Paint, Theme, sans, strong};
use w::Tone;
use widgets as w;

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum Page {
    Terminal,
    Files,
    Search,
    Storage,
    Apps,
    Lanes,
}
impl Page {
    const ALL: [Page; 6] = [
        Page::Terminal,
        Page::Files,
        Page::Search,
        Page::Storage,
        Page::Apps,
        Page::Lanes,
    ];
    fn name(self) -> &'static str {
        match self {
            Self::Terminal => "Terminal",
            Self::Files => "Files",
            Self::Search => "Search",
            Self::Storage => "Storage",
            Self::Apps => "Apps",
            Self::Lanes => "Lanes",
        }
    }
    fn icon(self) -> Icon {
        match self {
            Self::Terminal => Icon::Terminal,
            Self::Files => Icon::Folder,
            Self::Search => Icon::Search,
            Self::Storage => Icon::Disk,
            Self::Apps => Icon::Apps,
            Self::Lanes => Icon::Lanes,
        }
    }
}

enum Intent {
    Browse(PathBuf),
    Scan(PathBuf),
    Stage(String),
    Monitor(Monitor),
    Shell(PathBuf),
    Insert(PathBuf),
    SearchAt(PathBuf),
    Open(PathBuf, Option<u64>),
    Page(Page),
    Theme(Theme),
    /// Show colours apps choose themselves in the theme's colours, or not.
    TerminalColors(bool),
    #[cfg(windows)]
    Overlay(Overlay),
    /// Restart this executable, or the build at this path, keeping every session.
    #[cfg(windows)]
    Restart(Option<PathBuf>),
}
#[derive(Clone, Copy)]
pub(crate) enum Overlay {
    Theme,
    Commands,
    /// Ask for another build to restart into.
    #[cfg(windows)]
    Build,
}

pub struct Workbench {
    logo: egui::TextureHandle,
    /// The theme the logo and window icon were last drawn for.
    logo_theme: Theme,
    page: Page,
    theme: Theme,
    opened: pirogue::clock::Instant,
    apps: Apps,
    browser: browser::Browser,
    find: find::Find,
    storage: storage::Storage,
    terminals: term::Tabs,
    root: PathBuf,
    pending_file: Option<PathBuf>,
    overlay: Option<palette::Palette>,
    capture: Option<Capture>,
    close_permitted: bool,
    /// The workbench folder Files last followed. Files keeps its own place
    /// until another page moves the workbench somewhere else.
    files_root: PathBuf,
    geometry: saved::Geometry,
    /// The Files folder saved last time, kept when this window never shows Files.
    saved_files: Option<PathBuf>,
    /// A restart the desktop should begin after this frame.
    #[cfg(windows)]
    restart: Option<restart::Target>,
    /// QA: restart once this file appears.
    #[cfg(windows)]
    qa_restart: Option<PathBuf>,
    /// QA: with `qa_restart`, the new Pirogue writes `--qa-shot` instead.
    #[cfg(windows)]
    qa_after: Option<PathBuf>,
}

impl Workbench {
    pub fn new(cc: &eframe::CreationContext<'_>, opts: crate::Options) -> Self {
        let ctx = &cc.egui_ctx;
        chrome::install(cc, opts.native_frame);
        ctx.add_plugin(shortcuts::Shortcuts::native());
        style::fonts(ctx);
        opts.theme.apply(ctx);
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        Self::window(ctx, opts, ctx.viewport_id())
    }
    fn window(ctx: &egui::Context, opts: crate::Options, window: egui::ViewportId) -> Self {
        #[cfg(windows)]
        let (shot, qa_after) = if opts.qa_restart.is_some() {
            (None, opts.shot)
        } else {
            (opts.shot, None)
        };
        #[cfg(not(windows))]
        let shot = opts.shot;
        let mut app = Self {
            close_permitted: false,
            #[cfg(windows)]
            restart: None,
            #[cfg(windows)]
            qa_restart: opts.qa_restart,
            #[cfg(windows)]
            qa_after,
            logo: logo_texture(ctx, opts.theme),
            logo_theme: opts.theme,
            page: opts.page,
            theme: opts.theme,
            opened: pirogue::clock::Instant::now(),
            apps: Apps::default(),
            browser: browser::Browser::default(),
            find: find::Find::default(),
            storage: storage::Storage::default(),
            terminals: term::Tabs::new_in(ctx, opts.profile, window, opts.osc52),
            files_root: opts.root.clone(),
            geometry: saved::Geometry::opening(
                opts.size,
                opts.position,
                opts.maximized,
                ctx.pixels_per_point(),
            ),
            saved_files: opts.saved.as_ref().and_then(|s| s.folder("files")),
            root: opts.root,
            pending_file: opts.file,
            overlay: opts.qa_overlay.map(palette::Palette::new),
            capture: shot.map(Capture::new),
        };
        app.terminals.set_board(opts.lane_key, opts.workspace);
        if let Some(saved) = &opts.saved {
            app.browser.restore(saved);
            app.terminals.restore(saved);
            if let (Some(metric), Some(mode)) =
                (saved.get("storage.metric"), saved.get("storage.mode"))
            {
                app.storage.prefer(metric, mode);
            }
            // The last Files folder, unless this launch named a folder or file.
            if !opts.launch.explicit_root
                && app.pending_file.is_none()
                && let Some(folder) = saved.folder("files")
            {
                app.browser.open(&folder);
            }
        }
        if app.page == Page::Terminal {
            app.terminals.prepare(
                opts.command,
                opts.monitor,
                opts.split,
                (opts.title, opts.tab_color, opts.qa_tab),
                opts.qa_close,
            );
            if opts.qa_compose {
                app.terminals.compose_on_start();
            }
        }
        if app.page == Page::Files
            && app.pending_file.is_none()
            && app.browser.root.as_os_str().is_empty()
        {
            app.browser.open(&app.root);
        }
        if app.page == Page::Storage {
            // Reopening on Storage shows the volume list; only --storage starts a scan.
            app.storage
                .open(&app.root, opts.saved.is_none() || opts.launch.explicit_page);
        }
        if app.page == Page::Search {
            app.find.set(&app.root, Some(&opts.query));
        }
        if app.page == Page::Apps {
            app.apps.open(Some(opts.query));
        }
        app
    }
    fn accept(&mut self, ctx: &egui::Context, event: Intent) {
        match event {
            Intent::Page(page) => {
                self.page = page;
                if page == Page::Files
                    && (self.root != self.files_root || self.browser.root.as_os_str().is_empty())
                {
                    self.files_root = self.root.clone();
                    self.browser.open(&self.root);
                }
                if page == Page::Search {
                    self.find.open(&self.root);
                }
                if page == Page::Storage {
                    self.storage.open(&self.root, false);
                }
                if page == Page::Apps {
                    self.apps.open(None);
                }
            }
            Intent::Theme(theme) => {
                self.theme = theme;
                theme.apply(ctx);
            }
            Intent::TerminalColors(on) => self.terminals.themed = on,
            #[cfg(windows)]
            Intent::Overlay(mode) => self.overlay = Some(palette::Palette::new(mode)),
            #[cfg(windows)]
            Intent::Restart(build) => {
                self.restart = Some(build.map_or(restart::Target::This, restart::Target::Build));
            }
            Intent::Browse(path) => {
                self.root = path;
                self.browser.open(&self.root);
                self.page = Page::Files;
            }
            Intent::Open(path, line) => {
                self.root = path.parent().unwrap_or(&path).to_path_buf();
                self.browser.preview(ctx, path, line);
                self.page = Page::Files;
            }
            Intent::Shell(path) => {
                self.root = path;
                self.terminals.open_here(self.theme.paint(), &self.root);
                self.page = Page::Terminal;
            }
            Intent::Insert(path) => {
                self.terminals
                    .insert(ctx, self.theme.paint(), &self.root, path);
                self.page = Page::Terminal;
            }
            Intent::SearchAt(path) => {
                self.root = path;
                self.find.set(&self.root, None);
                self.page = Page::Search;
            }
            Intent::Scan(path) => {
                self.storage.open(&path, true);
                self.page = Page::Storage;
            }
            Intent::Monitor(view) => {
                self.terminals.monitor(self.theme.paint(), &self.root, view);
                self.page = Page::Terminal;
            }
            Intent::Stage(cmd) => {
                self.terminals.stage(self.theme.paint(), &self.root, cmd);
                self.page = Page::Terminal;
            }
        }
        ctx.request_repaint();
    }
    fn header(&mut self, ui: &mut Ui, p: Paint, intent: &mut Option<Intent>) {
        self.sync_logo(ui.ctx());
        let bar = ui.max_rect();
        let ink = chrome::Ink {
            text: p.secondary,
            hover: p.hover,
            line: p.line,
            danger: p.rose,
            on_danger: p.base,
        };
        ui.painter().hline(
            bar.x_range(),
            bar.bottom() - 0.5,
            egui::Stroke::new(1_f32, p.line),
        );
        let close_disabled = (self.storage.busy() || self.browser.busy())
            .then_some("Wait for the storage operation to finish");
        chrome::title_bar(ui, bar, ink, close_disabled, |ui, r| {
            let cy = r.center().y;
            let size = r.width();
            let mark = Rect::from_center_size(pos2(r.left() + 25., cy), vec2(26., 26.));
            ui.painter().image(
                self.logo.id(),
                mark,
                Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
                egui::Color32::WHITE,
            );
            // Keep every page target fixed when changing pages. At small sizes
            // the page name takes the place of the wordmark.
            let mut left = mark.right() + 7.;
            let compact = size < 700.;
            let (heading, points) = if compact {
                (self.page.name(), 15.)
            } else {
                ("Pirogue", 17.5)
            };
            ui.painter().text(
                pos2(left, cy),
                Align2::LEFT_CENTER,
                heading,
                strong(points),
                p.text,
            );
            left += if compact { 75. } else { 82. };
            ui.painter()
                .vline(left, cy - 9. ..=cy + 9., egui::Stroke::new(1_f32, p.line));
            left += if compact { 7. } else { 12. };
            let title_end = left - 3.;
            let label = strong(13.);
            let pages = Page::ALL.map(|page| {
                let galley = ui
                    .painter()
                    .layout_no_wrap(page.name().into(), label.clone(), p.text);
                (page, galley)
            });
            let all_width: f32 = pages.iter().map(|(_, g)| g.size().x + 42.).sum();
            let full = !compact && r.right() - left > all_width + 135.;
            for (index, (page, galley)) in pages.into_iter().enumerate() {
                let active = page == self.page;
                let named = full;
                let width = if named {
                    galley.size().x + 40.
                } else if size < 500. {
                    28.
                } else {
                    32.
                };
                let rect = Rect::from_center_size(pos2(left + width * 0.5, cy), vec2(width, 32.));
                let hit = ui.interact(
                    rect,
                    ui.scope_id().with(("page", index)),
                    egui::Sense::click(),
                );
                hit.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::Role::Button,
                        ui.is_enabled(),
                        active,
                        page.name(),
                    )
                });
                let over = hit.hovered() || hit.has_focus();
                let painter = ui.painter();
                if active || over {
                    painter.rect_filled(rect, 7., if over { p.hover } else { p.tint });
                }
                if active {
                    let y = r.bottom() - 1.;
                    painter.hline(
                        rect.shrink(8.).x_range(),
                        y,
                        egui::Stroke::new(2_f32, p.accent),
                    );
                }
                let color = if active {
                    p.accent
                } else if over {
                    p.text
                } else {
                    p.secondary
                };
                icon::draw(
                    painter,
                    page.icon(),
                    pos2(rect.left() + if named { 16. } else { width / 2. }, cy),
                    16.,
                    color,
                );
                if named {
                    painter.galley_with_override_text_color(
                        pos2(rect.left() + 30., cy - galley.size().y * 0.5),
                        galley,
                        color,
                    );
                }
                if page == Page::Terminal {
                    if let Some(path) = hit.dnd_release_payload::<PathBuf>() {
                        *intent = Some(Intent::Insert((*path).clone()));
                    } else if hit.dnd_hover_payload::<PathBuf>().is_some() {
                        painter.rect_stroke(
                            rect,
                            7.,
                            egui::Stroke::new(2_f32, p.accent),
                            egui::StrokeKind::Inside,
                        );
                    }
                }
                if hit
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(format!("{}    Ctrl+Shift+{}", page.name(), index + 1))
                    .clicked()
                {
                    *intent = Some(Intent::Page(page));
                }
                left = rect.right() + 2.;
            }
            let space = r.right() - left;
            let mut tools = w::area(
                ui,
                "title-tools",
                Rect::from_min_max(pos2(left, r.top()), r.max),
            );
            let mut end = r.right();
            tools.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.;
                ui.add_space(3.);
                let theme = w::action(
                    ui,
                    p,
                    Icon::Palette,
                    if space > 350. && self.theme.name().chars().count() <= 16 {
                        self.theme.name()
                    } else {
                        ""
                    },
                    Tone::Quiet,
                );
                theme.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Themes"));
                if theme.on_hover_text("Themes").clicked() {
                    self.overlay = Some(palette::Palette::new(Overlay::Theme));
                }
                let available = ui.cursor().right() - left - 42.;
                let width = if available >= 206. {
                    (available * 0.68).clamp(206., 310.)
                } else if available >= 116. {
                    116.
                } else {
                    32.
                };
                let rect = ui
                    .allocate_exact_size(vec2(width, 30.), egui::Sense::hover())
                    .0;
                let hit = ui.interact(
                    rect,
                    egui::Id::unique("commands-launcher"),
                    egui::Sense::click(),
                );
                end = rect.left();
                let hot = hit.hovered() || hit.has_focus();
                let painter = ui.painter();
                painter.rect(
                    rect,
                    7.,
                    if hot { p.hover } else { p.raised },
                    egui::Stroke::new(1_f32, if hot { p.accent } else { p.line }),
                    egui::StrokeKind::Inside,
                );
                icon::draw(
                    painter,
                    Icon::Command,
                    pos2(rect.left() + 16., cy),
                    16.,
                    p.secondary,
                );
                if width > 40. {
                    painter.text(
                        pos2(rect.left() + 31., cy),
                        Align2::LEFT_CENTER,
                        "Commands",
                        sans(13.),
                        p.text,
                    );
                    if width >= 206. {
                        let key =
                            Rect::from_center_size(pos2(rect.right() - 46., cy), vec2(79., 20.));
                        painter.rect_filled(key, 4., p.surface);
                        painter.text(
                            key.center(),
                            Align2::CENTER_CENTER,
                            "Ctrl+Shift+P",
                            sans(11.5),
                            p.secondary,
                        );
                    }
                }
                hit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Commands"));
                if hit
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Command palette    Ctrl+Shift+P")
                    .clicked()
                {
                    self.overlay = Some(palette::Palette::new(Overlay::Commands));
                }
            });
            [
                Rect::from_min_max(r.min, pos2(title_end, r.bottom())),
                Rect::from_min_max(pos2(left + 1., r.top()), pos2(end - 2., r.bottom())),
            ]
        });
    }
    fn status(&self, ui: &mut Ui, p: Paint) {
        let rect = ui.max_rect();
        let y = rect.center().y;
        ui.painter()
            .circle_filled(pos2(rect.left() + 5., y), 3.3, p.accent);
        let os = if cfg!(target_arch = "wasm32") {
            "Browser demo with example data"
        } else if cfg!(windows) {
            "Windows"
        } else if cfg!(target_os = "macos") {
            "macOS"
        } else {
            "Linux"
        };
        let summary = match self.page {
            Page::Apps => self.apps.status(),
            Page::Storage => self.storage.status(),
            Page::Files => self.browser.status(),
            Page::Terminal => self.terminals.status(rect.width() < 900.),
            Page::Search => self.find.status(),
            Page::Lanes => self.terminals.board_status(),
        };
        // A copy result replaces the summary briefly in the window that copied.
        let copied = copy::status(ui.ctx());
        let text = match &copied {
            Some(outcome) => format!("{os}   /   {}", outcome.message()),
            None => format!("{os}   /   {summary}"),
        };
        w::cell(
            ui,
            Rect::from_min_max(rect.min + vec2(17., 0.), rect.max - vec2(150., 0.)),
            &text,
            sans(12.),
            if copied.as_ref().is_some_and(copy::Outcome::failed) {
                p.rose
            } else {
                p.secondary
            },
        );
        let end = format!(
            "{}    ·    v{}",
            self.page.name(),
            env!("CARGO_PKG_VERSION")
        );
        ui.painter().text(
            rect.right_center(),
            Align2::RIGHT_CENTER,
            end,
            sans(12.),
            p.quiet,
        );
    }
}
impl eframe::App for Workbench {
    fn raw_input_hook(&mut self, _: &egui::Context, input: &mut egui::RawInput) {
        // A capture shows the page alone. Wherever the mouse happens to be, it must not leave a
        // tooltip or a highlighted row in the picture.
        if self.capture.is_some() {
            input.events.clear();
        }
    }
    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.terminals.record_close();
        self.browser.clear(gl);
    }
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.paint(ui, frame.gl().map(AsRef::as_ref));
    }
}
impl Workbench {
    /// What this window would restore next launch.
    pub(crate) fn remember(&self) -> saved::Saved {
        let mut s = saved::Saved::default();
        s.set("theme", self.theme.id());
        s.set("page", self.page.name());
        self.geometry.remember(&mut s);
        self.browser.remember(&mut s);
        if s.get("files").is_none()
            && let Some(folder) = &self.saved_files
        {
            s.set_path("files", folder);
        }
        self.terminals.remember(&mut s);
        let (metric, mode) = self.storage.preferences();
        s.set("storage.metric", metric);
        s.set("storage.mode", mode);
        s
    }
    /// Work that a closing window would interrupt.
    fn busy(&self) -> bool {
        self.storage.busy() || self.browser.busy() || self.terminals.committing()
    }
    /// Whether this window can close without asking or waiting for anything.
    fn idle(&self) -> bool {
        !self.busy() && !self.terminals.live() && !self.terminals.closing()
    }
    /// Allow a request to close this window, or keep it open and ask about what still runs in it.
    fn answer_close(&mut self, ctx: &egui::Context) {
        let busy = self.busy();
        self.terminals
            .guard_window(ctx, busy, self.capture.is_some());
        self.close_permitted =
            ctx.input(|i| i.viewport().close_requested()) && !busy && !self.terminals.closing();
    }
    fn paint(&mut self, ui: &mut egui::Ui, gl: Option<&eframe::glow::Context>) {
        let ctx = &ui.ctx().clone();
        self.geometry.track(ctx);
        let p = self.theme.paint();
        let mut intent = None;
        // egui learns the device texture limit in its first input frame.
        // Decoding --open during construction would silently cap photos at 2048.
        if self.page == Page::Files
            && let Some(path) = self.pending_file.take()
        {
            self.accept(ctx, Intent::Open(path, None));
        }
        #[cfg(windows)]
        if let Some(path) = &self.qa_restart {
            if path.exists() {
                self.qa_restart = None;
                self.restart = Some(restart::Target::This);
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
            }
        }
        self.apps.poll(ctx);
        self.browser.poll(ctx);
        self.find.poll(ctx);
        self.browser.maintenance(gl, self.page == Page::Files);
        self.storage.poll(ctx);
        if self.terminals.poll_lanes(ctx, self.page) {
            self.page = Page::Terminal;
        }
        self.answer_close(ctx);
        if self.close_permitted {
            return;
        }
        let closing = self.terminals.closing();
        if closing {
            self.overlay = None;
        }
        if self.page != Page::Terminal {
            self.terminals.movement.strip = None;
            self.terminals.hidden();
        }
        if self.overlay.is_none()
            && !self.apps.modal()
            && !self.terminals.modal()
            && !self.storage.modal()
        {
            if self.page != Page::Terminal
                && let Some(path) =
                    ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_owned()))
            {
                self.page = Page::Files;
                self.browser.open(&self.root);
                self.browser.receive(path);
                ctx.request_repaint();
            }
            ctx.input_mut(|i| {
                if workbench_key(i, Key::N) {
                    self.terminals.movement.pending = Some(term::transfer::Request::New);
                }
                if workbench_key(i, Key::P) {
                    self.overlay = Some(palette::Palette::new(Overlay::Commands));
                }
                if workbench_key(i, Key::L) {
                    intent = Some(Intent::Page(Page::Lanes));
                }
                if let Some(page) = page_shortcut(i) {
                    intent = Some(Intent::Page(page));
                }
            });
        }
        self.theme.orbit(ui, self.opened.elapsed());
        egui::Panel::top("bar")
            .exact_size(48.)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(p.surface))
            .show(ui, |ui| {
                if closing {
                    ui.disable();
                }
                self.header(ui, p, &mut intent)
            });
        egui::Panel::bottom("status")
            .exact_size(28.)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(p.surface)
                    .inner_margin(egui::Margin::symmetric(16, 0)),
            )
            .show(ui, |ui| self.status(ui, p));
        let terminal = self.page == Page::Terminal;
        let inset = if terminal || ctx.content_rect().width() < 760. {
            12
        } else {
            22
        };
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(p.base)
                    .inner_margin(egui::Margin::symmetric(
                        inset,
                        if terminal { 7 } else { 16 },
                    )),
            )
            .show(ui, |ui| {
                if closing {
                    ui.disable();
                }
                let active = !closing && self.overlay.is_none();
                match self.page {
                    Page::Apps => self.apps.show(ui, p, &mut intent, active),
                    Page::Files => {
                        self.browser.show(ui, p, &mut intent, active);
                        if self.root != self.browser.root {
                            self.root = self.browser.root.clone();
                        }
                        self.files_root = self.root.clone();
                    }
                    Page::Storage => self.storage.show(ui, p, &mut intent),
                    Page::Terminal => {
                        self.terminals
                            .show(ui, p, &self.root, !active || intent.is_some())
                    }
                    Page::Search => self.find.show(ui, p, &mut intent, active),
                    Page::Lanes => self.terminals.lanes(ui, p, &self.root, active, &mut intent),
                }
            });
        if let Some(overlay) = &mut self.overlay
            && overlay.show(ctx, self.theme, self.terminals.themed, &mut intent)
        {
            self.overlay = None;
        }
        if !self.terminals.closing()
            && let Some(event) = intent
        {
            self.accept(ctx, event);
        }
        if !self.terminals.closing()
            && self.page == Page::Terminal
            && self.overlay.is_none()
            && let Some(path) = self.terminals.take_preview()
        {
            self.browser.open(&self.root);
            self.browser.preview_clipboard(ctx, path);
            self.page = Page::Files;
            ctx.request_repaint();
        }
        if !self.terminals.closing()
            && self.page == Page::Terminal
            && self.overlay.is_none()
            && let Some(link) = self.terminals.take_open()
        {
            self.accept(
                ctx,
                if link.folder {
                    Intent::Browse(link.path)
                } else {
                    Intent::Open(link.path, link.line)
                },
            );
            ctx.request_repaint();
        }
        self.terminals.confirm_close(ctx, p, self.busy());
        if self.overlay.is_none() && !self.terminals.modal() && self.terminals.notices(ctx, p) {
            self.page = Page::Terminal;
        }
        #[cfg(target_arch = "wasm32")]
        self.terminals.pump(ctx, p);
        if let Some(capture) = &mut self.capture {
            capture.update(
                ctx,
                match self.page {
                    Page::Files => self.browser.ready(),
                    Page::Apps => self.apps.ready(),
                    Page::Search => self.find.ready(),
                    Page::Lanes => self.terminals.board_ready(),
                    Page::Terminal => self.terminals.capture_ready(),
                    Page::Storage => self.storage.ready(),
                },
            );
        }
    }
}

const ICON: &[u8; 64 * 64 * 4] = include_bytes!(concat!(env!("OUT_DIR"), "/piro.rgba"));
const ICON_AIRCEO: &[u8; 64 * 64 * 4] =
    include_bytes!(concat!(env!("OUT_DIR"), "/piro-airceo.rgba"));

/// Whether a theme shows airceo's logo. Every other theme shows the default one.
fn airceo_logo(theme: Theme) -> bool {
    theme.id() == pirogue::themes::AIRCEO
}

/// The logo for a theme: airceo's colors in that theme, the default everywhere else.
fn logo_rgba(theme: Theme) -> &'static [u8; 64 * 64 * 4] {
    if airceo_logo(theme) {
        ICON_AIRCEO
    } else {
        ICON
    }
}

fn logo_texture(ctx: &egui::Context, theme: Theme) -> egui::TextureHandle {
    ctx.load_texture(
        "pirogue",
        egui::ColorImage::from_rgba_unmultiplied([64, 64], logo_rgba(theme)),
        egui::TextureOptions::LINEAR,
    )
}

/// Shift can turn a digit into punctuation (e.g. 1 into ! under X11).
/// Prefer the layout's digit, then the physical number row. Consume only
/// matching presses so plain Control and AltGr still reach the terminal.
fn page_shortcut(input: &mut egui::InputState) -> Option<Page> {
    let page_for = |key| {
        [
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
        ]
        .into_iter()
        .position(|k| k == key)
        .map(|index| Page::ALL[index])
    };
    let mut selected = None;
    input.events.retain(|event| {
        if let egui::Event::Key {
            key,
            physical_key,
            pressed: true,
            modifiers,
            ..
        } = event
            && modifiers.shift
            && !modifiers.alt
            && (modifiers.ctrl || cfg!(target_os = "macos") && modifiers.mac_cmd)
            && let Some(page) = page_for(*key).or_else(|| physical_key.and_then(page_for))
        {
            selected = Some(page);
            return false;
        }
        true
    });
    selected
}

/// Keep standard Mac tab and window accelerators alongside the portable
/// Ctrl+Shift bindings. A plain Control key belongs to the child shell.
fn workbench_key(input: &mut egui::InputState, key: Key) -> bool {
    input.consume_key(Modifiers::CTRL | Modifiers::SHIFT, key)
        || cfg!(target_os = "macos")
            && (input.consume_key(Modifiers::MAC_CMD | Modifiers::SHIFT, key)
                || matches!(key, Key::N | Key::T | Key::W)
                    && input.consume_key(Modifiers::MAC_CMD, key))
}

impl Workbench {
    /// Follow the window's theme: airceo's logo and window icon in that theme, the
    /// default everywhere else. Only a change of artwork reaches the window system.
    fn sync_logo(&mut self, ctx: &egui::Context) {
        if self.logo_theme == self.theme {
            return;
        }
        let changed = airceo_logo(self.logo_theme) != airceo_logo(self.theme);
        self.logo_theme = self.theme;
        if changed {
            self.logo = logo_texture(ctx, self.theme);
            ctx.send_viewport_cmd(egui::ViewportCommand::Icon(Some(std::sync::Arc::new(
                app_icon(self.theme),
            ))));
        }
    }
}

pub fn app_icon(theme: Theme) -> egui::IconData {
    egui::IconData {
        width: 64,
        height: 64,
        rgba: logo_rgba(theme).to_vec(),
    }
}

#[cfg(test)]
mod keyboard_tests;

#[cfg(test)]
mod header_tests {
    use super::*;
    use egui::{Context, Event, PointerButton, Pos2, RawInput, ViewportId};

    #[test]
    fn only_the_airceo_theme_switches_the_logo() {
        let airceo = Theme::parse("airceo").unwrap();
        assert_ne!(logo_rgba(airceo)[..], logo_rgba(Theme::BAYOU)[..]);
        for theme in Theme::all() {
            let expected: &[u8] = if theme == airceo { ICON_AIRCEO } else { ICON };
            assert_eq!(logo_rgba(theme)[..], *expected, "{}", theme.id());
        }
        assert_eq!(app_icon(Theme::BAYOU).rgba, ICON.to_vec());
    }

    #[test]
    fn shifted_number_row_selects_pages_and_preserves_terminal_input() {
        let mut input = egui::InputState::default();
        let chord = Modifiers::CTRL | Modifiers::SHIFT;
        let key = |key, physical_key, modifiers| Event::Key {
            key,
            physical_key,
            pressed: true,
            modifiers,
            repeat: false,
        };
        input.events = vec![
            key(Key::Num1, None, Modifiers::CTRL),
            key(Key::Num1, None, chord | Modifiers::ALT),
            key(Key::Exclamationmark, Some(Key::Num1), chord),
        ];
        assert_eq!(page_shortcut(&mut input), Some(Page::Terminal));
        assert_eq!(input.events.len(), 2);
        assert_eq!(page_shortcut(&mut input), None);
        input.events.push(key(Key::Num6, Some(Key::Num1), chord));
        assert_eq!(page_shortcut(&mut input), Some(Page::Lanes));
        assert_eq!(input.events.len(), 2);
    }

    fn render_header(
        app: &mut Workbench,
        ctx: &Context,
        width: f32,
        pointer: Option<(Pos2, bool)>,
    ) -> ([Rect; 6], Rect, Option<Intent>) {
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(width, 420.));
        let mut events = vec![];
        if let Some((pos, pressed)) = pointer {
            events.push(Event::PointerMoved(pos));
            events.push(Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        let mut intent = None;
        let mut pages = [Rect::NOTHING; 6];
        let mut launcher = Rect::NOTHING;
        let output = crate::ui::style::headless(
            ctx,
            RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ui| {
                egui::Panel::top("test-header")
                    .exact_size(48.)
                    .frame(egui::Frame::NONE)
                    .show(ui, |ui| {
                        app.header(ui, app.theme.paint(), &mut intent);
                        // Query during the pass. Once egui swaps its pass buffers,
                        // read_response can also see stale geometry from before a resize.
                        pages = std::array::from_fn(|index| {
                            ctx.read_response(ui.scope_id().with(("page", index)))
                                .unwrap()
                                .rect
                        });
                        launcher = ctx
                            .read_response(egui::Id::unique("commands-launcher"))
                            .unwrap()
                            .rect;
                    });
            },
        );
        // The first frame also tells the window which theme it has.
        assert!(
            output.viewport_output[&ViewportId::ROOT]
                .commands
                .iter()
                .all(|c| matches!(c, egui::ViewportCommand::SetTheme(_)))
        );
        assert!(
            pages
                .windows(2)
                .all(|pair| pair[0].right() <= pair[1].left())
        );
        assert!(
            pages[0].left() >= 110. && pages[5].right() + 8. <= launcher.left(),
            "navigation crowding at {width}"
        );
        assert!(launcher.right() <= width - 150.);
        (pages, launcher, intent)
    }

    #[test]
    fn a_window_that_never_shows_files_keeps_the_saved_files_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().canonicalize().unwrap();
        let mut saved = saved::Saved::default();
        saved.set_path("files", &folder);
        // As with --cwd: this launch names its own folder and opens on another page.
        let mut opts = crate::Options::at(std::env::temp_dir());
        opts.page = Page::Apps;
        opts.launch.explicit_root = true;
        opts.saved = Some(saved);
        let cc = eframe::CreationContext::_new_kittest(Context::default());
        let app = Workbench::new(&cc, opts);
        assert!(app.browser.root.as_os_str().is_empty());
        assert_eq!(app.remember().folder("files"), Some(folder));
    }

    #[test]
    fn changing_pages_keeps_each_target_stable_and_commands_clickable() {
        let ctx = Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let opts = crate::Options {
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
            monitor: None,
            split: None,
            root: PathBuf::new(),
            file: None,
            query: String::new(),
            shot: None,
            qa_overlay: None,
            qa_close: false,
            qa_compose: false,
            #[cfg(windows)]
            qa_restart: None,
            size: [900., 540.],
            native_frame: false,
            osc52: true,
            position: None,
            maximized: false,
            saved: None,
            persist: false,
        };
        let mut app = Workbench::new(&cc, opts);
        // Draw only the header. These events never start a PTY or touch the desktop.
        for width in [
            560., 670., 749., 750., 845., 846., 900., 1120., 1440., 2160.,
        ] {
            let (pages, launcher, _) = render_header(&mut app, &ctx, width, None);
            for (target, page) in pages.into_iter().zip(Page::ALL) {
                let down = Some((target.center(), true));
                let up = Some((target.center(), false));
                assert_eq!(render_header(&mut app, &ctx, width, down).0, pages);
                let (current, _, choice) = render_header(&mut app, &ctx, width, up);
                assert_eq!(current, pages);
                assert!(
                    matches!(choice,Some(Intent::Page(p)) if p==page),
                    "{width} {page:?}"
                );
                app.page = page;
            }
            for pressed in [true, false] {
                render_header(&mut app, &ctx, width, Some((launcher.center(), pressed)));
            }
            assert!(
                app.overlay.take().is_some(),
                "Missing overlay width {width} at {launcher:?}"
            );
        }
    }
}
