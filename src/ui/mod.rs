mod apps;
mod browser;
mod capture;
mod find;
mod icon;
mod monitor;
mod palette;
pub(crate) use monitor::Monitor;
mod storage;
pub mod style;
mod term;
mod widgets;

use apps::Apps;
use capture::Capture;
use eframe::egui::{self, Align, Align2, Key, Layout, Modifiers, Rect, RichText, Ui, pos2, vec2};
use icon::Icon;
use std::path::PathBuf;
use style::{Paint, Theme, sans, strong};
use w::Tone;
use widgets as w;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Terminal,
    Files,
    Search,
    Storage,
    Apps,
}
impl Page {
    const ALL: [Page; 5] = [
        Page::Terminal,
        Page::Files,
        Page::Search,
        Page::Storage,
        Page::Apps,
    ];
    fn name(self) -> &'static str {
        match self {
            Self::Terminal => "Terminal",
            Self::Files => "Files",
            Self::Search => "Search",
            Self::Storage => "Storage",
            Self::Apps => "Apps",
        }
    }
    fn icon(self) -> Icon {
        match self {
            Self::Terminal => Icon::Terminal,
            Self::Files => Icon::Folder,
            Self::Search => Icon::Search,
            Self::Storage => Icon::Disk,
            Self::Apps => Icon::Apps,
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
}
enum Overlay {
    Theme,
    Commands,
}

pub struct Workbench {
    logo: egui::TextureHandle,
    page: Page,
    theme: Theme,
    apps: Apps,
    browser: browser::Browser,
    find: find::Find,
    storage: storage::Storage,
    terminals: term::Tabs,
    root: PathBuf,
    pending_file: Option<PathBuf>,
    overlay: Option<Overlay>,
    filter: String,
    highlight: usize,
    reset_palette: bool,
    capture: Option<Capture>,
}

impl Workbench {
    pub fn new(cc: &eframe::CreationContext<'_>, opts: crate::Options) -> Self {
        let ctx = &cc.egui_ctx;
        style::fonts(ctx);
        opts.theme.apply(ctx);
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        let mut app = Self {
            logo: ctx.load_texture(
                "pirogue",
                egui::ColorImage::from_rgba_unmultiplied([64, 64], ICON),
                egui::TextureOptions::LINEAR,
            ),
            page: opts.page,
            theme: opts.theme,
            apps: Apps::default(),
            browser: browser::Browser::default(),
            find: find::Find::default(),
            storage: storage::Storage::default(),
            terminals: term::Tabs::new(ctx, opts.profile),
            root: opts.root,
            pending_file: opts.file,
            overlay: None,
            filter: String::new(),
            highlight: 0,
            reset_palette: false,
            capture: opts.shot.map(Capture::new),
        };
        if app.page == Page::Terminal {
            app.terminals
                .prepare(opts.command, opts.monitor, opts.split);
        }
        if app.page == Page::Files && app.pending_file.is_none() {
            app.browser.open(&app.root);
        }
        if app.page == Page::Storage {
            app.storage.open(&app.root, true);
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
                if page == Page::Files {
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
                self.terminals.insert(self.theme.paint(), &self.root, path);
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
        let wide = ui.available_width() > 1010.;
        let compact = ui.available_width() < 815.;
        let tiny = ui.available_width() < 639.;
        ui.spacing_mut().item_spacing.x = 4.;
        ui.horizontal_centered(|ui| {
            ui.image((self.logo.id(), vec2(32., 32.)));
            if !tiny {
                ui.label(RichText::new("Pirogue").font(strong(21.)).color(p.text));
                ui.add_space(if wide { 20. } else { 9. });
            }
            for (i, page) in Page::ALL.into_iter().enumerate() {
                let selected = page == self.page;
                let name = if compact && !selected {
                    ""
                } else {
                    page.name()
                };
                let r = w::action(
                    ui,
                    p,
                    page.icon(),
                    name,
                    if selected { Tone::Active } else { Tone::Quiet },
                );
                if page == Page::Terminal {
                    if let Some(path) = r.dnd_release_payload::<PathBuf>() {
                        *intent = Some(Intent::Insert((*path).clone()));
                    } else if r.dnd_hover_payload::<PathBuf>().is_some() {
                        ui.painter().rect_stroke(
                            r.rect,
                            7.,
                            egui::Stroke::new(2_f32, p.accent),
                            egui::StrokeKind::Inside,
                        );
                    }
                }
                if r.on_hover_text(format!("{}    Ctrl+Shift+{}", page.name(), i + 1))
                    .clicked()
                {
                    *intent = Some(Intent::Page(page));
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if w::action(
                    ui,
                    p,
                    Icon::Palette,
                    if wide { self.theme.name() } else { "" },
                    Tone::Quiet,
                )
                .on_hover_text("Themes")
                .clicked()
                {
                    self.reset_palette = true;
                    self.overlay = Some(Overlay::Theme);
                }
                if w::action(
                    ui,
                    p,
                    Icon::Command,
                    if wide { "Commands   Ctrl Shift P" } else { "" },
                    Tone::Normal,
                )
                .on_hover_text("Command palette    Ctrl+Shift+P")
                .clicked()
                {
                    self.filter.clear();
                    self.reset_palette = true;
                    self.overlay = Some(Overlay::Commands);
                }
            });
        });
    }
    fn status(&self, ui: &mut Ui, p: Paint) {
        let rect = ui.max_rect();
        let y = rect.center().y;
        ui.painter()
            .circle_filled(pos2(rect.left() + 5., y), 3.3, p.accent);
        let os = if cfg!(windows) { "Windows" } else { "Linux" };
        let summary = match self.page {
            Page::Apps => self.apps.status(),
            Page::Storage => self.storage.status(),
            Page::Files => self.browser.status(),
            Page::Terminal => self.terminals.status(rect.width() < 790.),
            Page::Search => self.find.status(),
        };
        let text = format!("{os}   /   {summary}");
        w::cell(
            ui,
            Rect::from_min_max(rect.min + vec2(17., 0.), rect.max - vec2(150., 0.)),
            &text,
            sans(12.),
            p.secondary,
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
    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.browser.clear(gl);
    }
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let p = self.theme.paint();
        let mut intent = None;
        // egui learns the device texture limit in its first input frame.
        // Decoding --open during construction would silently cap photos at 2048.
        if self.page == Page::Files
            && let Some(path) = self.pending_file.take()
        {
            self.accept(ctx, Intent::Open(path, None));
        }
        self.apps.poll(ctx);
        self.browser.poll(ctx);
        self.find.poll(ctx);
        self.browser
            .maintenance(frame.gl().map(AsRef::as_ref), self.page == Page::Files);
        self.storage.poll(ctx);
        if self.storage.busy() && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        if self.page != Page::Terminal {
            self.terminals.hidden();
        }
        if self.overlay.is_none()
            && !self.apps.modal()
            && !self.terminals.modal()
            && !self.storage.modal()
        {
            if self.page != Page::Terminal
                && let Some(path) =
                    ctx.input(|i| i.raw.dropped_files.iter().find_map(|f| f.path.clone()))
            {
                self.page = Page::Files;
                self.browser.open(&self.root);
                self.browser.receive(path);
                ctx.request_repaint();
            }
            ctx.input_mut(|i| {
                let mods = Modifiers::CTRL | Modifiers::SHIFT;
                if i.consume_key(mods, Key::P) {
                    self.filter.clear();
                    self.reset_palette = true;
                    self.overlay = Some(Overlay::Commands);
                }
                for (k, page) in [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5]
                    .into_iter()
                    .zip(Page::ALL)
                {
                    if i.consume_key(mods, k) {
                        intent = Some(Intent::Page(page));
                    }
                }
            });
        }
        egui::TopBottomPanel::top("bar")
            .exact_height(56.)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(p.surface)
                    .inner_margin(egui::Margin::symmetric(16, 0)),
            )
            .show(ctx, |ui| self.header(ui, p, &mut intent));
        egui::TopBottomPanel::bottom("status")
            .exact_height(28.)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(p.surface)
                    .inner_margin(egui::Margin::symmetric(16, 0)),
            )
            .show(ctx, |ui| self.status(ui, p));
        let inset = if ctx.content_rect().width() < 760. {
            12
        } else {
            22
        };
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(p.base)
                    .inner_margin(egui::Margin::symmetric(inset, 16)),
            )
            .show(ctx, |ui| match self.page {
                Page::Apps => self.apps.show(ui, p, &mut intent, self.overlay.is_none()),
                Page::Files => {
                    self.browser
                        .show(ui, p, &mut intent, self.overlay.is_none());
                    if self.root != self.browser.root {
                        self.root = self.browser.root.clone();
                    }
                }
                Page::Storage => self.storage.show(ui, p, &mut intent),
                Page::Terminal => self.terminals.show(
                    ui,
                    p,
                    &self.root,
                    self.overlay.is_some() || intent.is_some(),
                ),
                Page::Search => self.find.show(ui, p, &mut intent, self.overlay.is_none()),
            });
        self.overlay(ctx, p, &mut intent);
        if let Some(event) = intent {
            self.accept(ctx, event);
        }
        if let Some(capture) = &mut self.capture {
            capture.update(
                ctx,
                match self.page {
                    Page::Files => self.browser.ready(),
                    Page::Apps => self.apps.ready(),
                    Page::Search => self.find.ready(),
                    Page::Terminal => self.terminals.capture_ready(),
                    Page::Storage => self.storage.ready(),
                },
            );
        }
    }
}

const ICON: &[u8; 64 * 64 * 4] = include_bytes!(concat!(env!("OUT_DIR"), "/piro.rgba"));

pub fn app_icon() -> egui::IconData {
    egui::IconData {
        width: 64,
        height: 64,
        rgba: ICON.to_vec(),
    }
}
