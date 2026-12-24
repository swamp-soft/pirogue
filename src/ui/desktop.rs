//! Native windows share the event loop, not terminal contents. Each owns a
//! complete workbench, independently scheduled by eframe. A move exchanges
//! Rust ownership of a live tab in one callback on the UI thread.
mod drag;
#[cfg(windows)]
mod restart;
#[cfg(windows)]
mod surface;
#[cfg(test)]
mod tests;
use super::{
    Page, Workbench, app_icon, chrome, saved::Spot, style::Theme, term::transfer::Request,
};
use crate::Options;
use eframe::App as _;
use eframe::{
    egui::{self, Context, Pos2, ViewportBuilder, ViewportCommand as Cmd, ViewportId as Id},
    glow,
};
use std::sync::{Arc, Mutex};
#[cfg(windows)]
use surface::usable;

/// Only Windows ever detaches the context, see `surface`.
#[cfg(not(windows))]
fn usable(gl: Option<&glow::Context>) -> Option<&glow::Context> {
    gl
}

const MAX_WINDOWS: usize = 16;
const ROOT: Id = Id::ROOT;

pub struct Desktop {
    state: Arc<Mutex<Windows>>,
    /// Save the front window's preferences on exit.
    persist: bool,
    /// The windows besides the root one that the last root pass showed.
    #[cfg(windows)]
    shown: Vec<Id>,
}

struct Window {
    id: Id,
    number: u64,
    title: String,
    app: Workbench,
    builder: ViewportBuilder,
    bounds: Option<drag::Bounds>,
    front: u64,
    native: bool,
    focused: bool,
}
impl Window {
    fn available(&self, n: usize) -> bool {
        let a = &self.app;
        !a.close_permitted
            && a.capture.is_none()
            && a.overlay.is_none()
            && !a.apps.modal()
            && !a.storage.modal()
            && !a.storage.busy()
            && !a.browser.modal()
            && a.terminals.can_receive(n)
    }
    fn label(&self) -> String {
        let text = self.title.strip_suffix(" · Pirogue").unwrap_or("Pirogue");
        format!(
            "Window {}   ·   {}",
            self.number,
            text.chars().take(28).collect::<String>()
        )
    }
}

struct Windows {
    live: Vec<Window>,
    next: u64,
    focus_order: u64,
    applied: Theme,
    drag: Option<drag::Drag>,
    #[cfg(not(target_arch = "wasm32"))]
    inbox: Option<crate::launch::Inbox>,
    /// Whether this desktop saves preferences, for a restart to carry over.
    #[cfg(windows)]
    persist: bool,
    #[cfg(windows)]
    restart: Option<super::restart::Restart>,
    #[cfg(windows)]
    arrival: Option<restart::Arrival>,
}

impl Desktop {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        options: Options,
        #[cfg(not(target_arch = "wasm32"))] inbox: Option<crate::launch::Inbox>,
    ) -> Self {
        let theme = options.theme;
        let persist = options.persist;
        let root = Window {
            id: ROOT,
            number: 1,
            title: options.window_title(),
            native: options.native_frame,
            app: Workbench::new(cc, options),
            builder: ViewportBuilder::default(),
            bounds: None,
            front: 1,
            focused: false,
        };
        Self {
            state: Arc::new(Mutex::new(Windows {
                live: vec![root],
                next: 2,
                focus_order: 1,
                applied: theme,
                drag: None,
                #[cfg(not(target_arch = "wasm32"))]
                inbox,
                #[cfg(windows)]
                persist,
                #[cfg(windows)]
                restart: None,
                #[cfg(windows)]
                arrival: None,
            })),
            persist,
            #[cfg(windows)]
            shown: Vec::new(),
        }
    }
}

#[cfg(target_arch = "wasm32")]
impl Desktop {
    /// The single window of the browser demo.
    pub(super) fn window(&self, change: impl FnOnce(&mut Workbench)) {
        if let Some(window) = self.state.lock().unwrap().live.first_mut() {
            change(&mut window.app);
        }
    }
}

impl eframe::App for Desktop {
    #[cfg(target_arch = "wasm32")]
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
    /// A browser hands over the contents of dropped files. The demo has no use for them.
    #[cfg(target_arch = "wasm32")]
    fn raw_input_hook(&mut self, _: &Context, input: &mut egui::RawInput) {
        input.dropped_files.clear();
        input.hovered_files.clear();
    }
    /// eframe calls this before every root pass, and alone when no ui pass
    /// runs: every window is minimized or covered, or a redraw is late.
    /// Whatever cannot wait for the window to be painted belongs here. A
    /// restart in flight would keep the old Pirogue's tabs stopped, and leave
    /// the new one holding the launch lock without answering. A request to
    /// close the root window ends the app unless this pass cancels it.
    fn logic(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        let mut state = self.state.lock().unwrap();
        #[cfg(windows)]
        {
            state.poll_restart(ctx);
            state.settle(ctx);
        }
        state.answer_close(ctx, usable(frame.gl().map(AsRef::as_ref)));
    }
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let mut state = self.state.lock().unwrap();
        state.draw(ui, usable(frame.gl().map(AsRef::as_ref)));
        // The browser demo keeps its one window.
        #[cfg(not(target_arch = "wasm32"))]
        for child in state.live.iter().filter(|w| w.id != ROOT) {
            let weak = Arc::downgrade(&self.state);
            let gl = frame.gl().cloned();
            ui.show_viewport_deferred(child.id, child.builder.clone(), move |ui, class| {
                if class == egui::ViewportClass::Deferred
                    && let Some(state) = weak.upgrade()
                {
                    state.lock().unwrap().draw(ui, usable(gl.as_deref()));
                }
            });
        }
        // eframe closes the windows missing here as soon as this pass ends. A pass that will be
        // repeated closes nothing, and the next one may still use OpenGL.
        #[cfg(windows)]
        if !ui.ctx().will_discard() {
            let now: Vec<Id> = state
                .live
                .iter()
                .map(|w| w.id)
                .filter(|id| *id != ROOT)
                .collect();
            if surface::closes(&self.shown, &now) {
                surface::detach();
            }
            self.shown = now;
        }
    }
    fn on_exit(&mut self, gl: Option<&glow::Context>) {
        // Nothing here is this process's yet: the previous Pirogue may still
        // resume every session and keeps its own preferences.
        #[cfg(windows)]
        if pirogue::terminal::pty::is_provisional() {
            return;
        }
        let mut state = self.state.lock().unwrap();
        if self.persist
            && let Some(front) = state.live.iter().max_by_key(|w| w.front)
        {
            let saved = front.app.remember();
            // A failed save only loses preferences. A browser page keeps none.
            #[cfg(not(target_arch = "wasm32"))]
            let _ = super::saved::Store::local().and_then(|store| store.save(&saved));
            #[cfg(target_arch = "wasm32")]
            drop(saved);
        }
        for window in &mut state.live {
            window.app.on_exit(usable(gl));
        }
    }
}

/// Whether the system says that nobody can see a window of this app. eframe doesn't draw it then.
/// Some systems don't say that a window is minimized, only that all of it is covered.
fn hidden(ctx: &Context, id: Id) -> bool {
    ctx.input(|i| i.raw.viewports.get(&id).and_then(|v| v.visible())) == Some(false)
}

impl Windows {
    #[cfg(not(windows))]
    fn restarting(&self) -> bool {
        false
    }
    fn index(&self, id: Id) -> Option<usize> {
        self.live.iter().position(|w| w.id == id)
    }
    fn spawn(&mut self, ctx: &Context, options: Options) -> Option<usize> {
        if self.live.len() >= MAX_WINDOWS {
            return None;
        }
        let number = self.next;
        self.next += 1;
        let id = Id::from_hash_of(("pirogue-window", number));
        let title = options.window_title();
        let native = options.native_frame;
        chrome::configure(ctx, id, native, Some(false));
        let mut builder = ViewportBuilder::default()
            .with_title(if title == "Pirogue" {
                format!("Pirogue · {number}")
            } else {
                title.clone()
            })
            .with_decorations(native)
            .with_app_id("pirogue")
            .with_icon(app_icon(options.theme))
            .with_inner_size(options.size)
            .with_min_inner_size([560., 420.])
            .with_drag_and_drop(true)
            .with_active(true);
        if let Some(spot) = options.position {
            builder = builder.with_position(spot.corner);
        }
        let app = Workbench::window(ctx, options, id);
        self.focus_order += 1;
        self.live.push(Window {
            id,
            number,
            title,
            app,
            builder,
            bounds: None,
            front: self.focus_order,
            native,
            focused: false,
        });
        ctx.request_repaint_of(ROOT);
        Some(self.live.len() - 1)
    }
    fn sibling(&mut self, ctx: &Context, from: usize, position: Option<Spot>) -> Option<usize> {
        if cfg!(target_arch = "wasm32") {
            self.live[from]
                .app
                .terminals
                .warning("More windows need the desktop app.");
            return None;
        }
        let source = &self.live[from];
        let mut options = Options::at(source.app.root.clone());
        options.theme = source.app.theme;
        options.native_frame = source.native;
        options.osc52 = source.app.terminals.osc52;
        if let Some(b) = source.bounds {
            options.size = b.size();
        }
        options.position = position;
        let window = self.spawn(ctx, options);
        if window.is_none() {
            self.live[from]
                .app
                .terminals
                .warning("Close a window before opening more than 16.");
        }
        window
    }

    fn focus(&self, ctx: &Context, index: usize) {
        let id = self.live[index].id;
        ctx.send_viewport_cmd_to(id, Cmd::Minimized(false));
        ctx.send_viewport_cmd_to(id, Cmd::Focus);
        // On Wayland no program may raise its own window. It can ask for attention.
        #[cfg(all(unix, not(target_os = "macos")))]
        if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|name| !name.is_empty()) {
            let attention = egui::UserAttentionType::Informational;
            ctx.send_viewport_cmd_to(id, Cmd::RequestUserAttention(attention));
        }
        ctx.request_repaint_of(id);
    }

    fn move_tab(&mut self, ctx: &Context, from: usize, tab: u64, dest: drag::Target) {
        if !self.live[from].available(0) || self.live[from].app.terminals.title_for(tab).is_none() {
            return;
        }
        let (to, at) = match dest {
            drag::Target::New(position) => {
                let Some(i) = self.sibling(ctx, from, position) else {
                    return;
                };
                (i, 0)
            }
            drag::Target::Window(id, index) => {
                let Some(i) = self.index(id) else {
                    return;
                };
                (i, index)
            }
        };
        if from == to {
            self.live[from].app.terminals.reorder(tab, at);
        } else {
            let Ok([source, target]) = self.live.get_disjoint_mut([from, to]) else {
                return;
            };
            if !target.available(1)
                || !source
                    .app
                    .terminals
                    .transfer(tab, &mut target.app.terminals, at)
            {
                source
                    .app
                    .terminals
                    .warning("That window is busy or full. The tab stayed here.");
                return;
            }
            target.app.page = Page::Terminal;
            if target.bounds.is_some() {
                self.focus(ctx, to);
            }
        }
        ctx.request_repaint_of(self.live[from].id);
    }

    /// Answer a request to close the root window, or one that is hidden. The
    /// others answer theirs when they are drawn, which a hidden one is not.
    /// The taskbar can close a window that is minimized. One that has to ask
    /// first comes back to do so.
    fn answer_close(&mut self, ctx: &Context, gl: Option<&glow::Context>) {
        // No window may close while tabs are in flight.
        #[cfg(windows)]
        if self.holding() {
            restart::hold_input(ctx);
            return;
        }
        let asked = |id: &Id| {
            ctx.input(|i| {
                let window = i.raw.viewports.get(id);
                window.is_some_and(|v| v.close_requested())
            })
        };
        let mut others: Vec<_> = self.live.iter().map(|w| w.id).collect();
        others.retain(|id| *id != ROOT && asked(id) && hidden(ctx, *id));
        for id in others {
            let index = self.index(id).expect("only its own close removes it");
            if self.live[index].app.idle() {
                // Its native window lasts until the root window is drawn, and
                // that one can be hidden too.
                ctx.send_viewport_cmd_to(id, Cmd::Visible(false));
                self.close(ctx, index, gl);
            } else {
                self.focus(ctx, index);
            }
        }
        if !asked(&ROOT) {
            // Nothing asked, or whatever allowed the last request to close
            // the root window kept it open after all.
            if let Some(index) = self.index(ROOT) {
                self.live[index].app.close_permitted = false;
            }
            return;
        }
        if let Some(index) = self.index(ROOT) {
            let app = &mut self.live[index].app;
            app.answer_close(ctx);
            if app.close_permitted {
                self.close(ctx, index, gl);
            } else {
                self.show_answer(ctx, index);
            }
        } else if !self.live.is_empty() {
            ctx.send_viewport_cmd(Cmd::CancelClose);
        }
        // This request is answered. A ui pass that follows may already draw
        // another window's workbench here, which nobody asked to close.
        ctx.input_mut(|i| {
            if let Some(root) = i.raw.viewports.get_mut(&ROOT) {
                root.events.retain(|e| *e != egui::ViewportEvent::Close);
            }
        });
    }

    /// A window that stays open asks why, or says what it waits for. The
    /// request can come while another window has the keyboard, or covers it.
    fn show_answer(&self, ctx: &Context, index: usize) {
        let id = self.live[index].id;
        let focused = ctx.input(|i| i.raw.viewports.get(&id).and_then(|v| v.focused));
        if hidden(ctx, id) || focused == Some(false) {
            self.focus(ctx, index);
        }
    }

    fn close(&mut self, ctx: &Context, index: usize, gl: Option<&glow::Context>) {
        let id = self.live[index].id;
        if id == ROOT && self.live.len() == 1 {
            return;
        }
        let mut old = self.live.remove(index);
        old.app.on_exit(gl);
        self.drag = None;
        if id == ROOT {
            // A hidden eframe root may never receive another redraw on
            // Windows. Promote the latest workbench to the root surface,
            // preserving every session and its current desktop geometry.
            ctx.send_viewport_cmd(Cmd::CancelClose);
            let promoted = self
                .live
                .iter_mut()
                .max_by_key(|w| w.front)
                .expect("another window is live");
            let (info, scale) = ctx.input(|i| {
                let windows = &i.raw.viewports;
                let scale = windows.get(&ROOT).and_then(|v| v.native_pixels_per_point);
                (windows.get(&promoted.id).cloned(), scale.unwrap_or(1.))
            });
            let previous = promoted.id;
            promoted.app.terminals.reparent(ROOT);
            promoted.id = ROOT;
            chrome::configure(ctx, ROOT, promoted.native, None);
            // The promoted window's own surface closes once this one draws.
            ctx.send_viewport_cmd(Cmd::Minimized(false));
            ctx.send_viewport_cmd(Cmd::Fullscreen(false));
            ctx.send_viewport_cmd(Cmd::Maximized(false));
            ctx.send_viewport_cmd(Cmd::Decorations(promoted.native));
            ctx.send_viewport_cmd(Cmd::Title(
                promoted
                    .builder
                    .title
                    .clone()
                    .unwrap_or_else(|| promoted.title.clone()),
            ));
            if let Some(info) = info {
                if let Some(r) = info.outer_rect.or(info.inner_rect) {
                    // The root window may be on a display with another scale.
                    let spot = Spot {
                        corner: r.min,
                        scale: info.native_pixels_per_point.unwrap_or(scale),
                    };
                    ctx.send_viewport_cmd(Cmd::OuterPosition(spot.at(scale)));
                }
                if let Some(r) = info.inner_rect.filter(|r| r.is_positive()) {
                    ctx.send_viewport_cmd(Cmd::InnerSize(r.size()));
                }
                if info.maximized == Some(true) {
                    ctx.send_viewport_cmd(Cmd::Maximized(true));
                }
                if info.fullscreen == Some(true) {
                    ctx.send_viewport_cmd(Cmd::Fullscreen(true));
                }
            }
            ctx.send_viewport_cmd(Cmd::Focus);
            for w in &mut self.live {
                w.app
                    .terminals
                    .movement
                    .choices
                    .retain(|(i, _)| *i != previous);
            }
        }
        ctx.request_repaint_of(ROOT);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn route(&mut self, ctx: &Context, mut opts: Options, origin: Option<String>) -> bool {
        let owner = origin
            .as_deref()
            .and_then(|s| self.live.iter().position(|w| w.app.terminals.owns(s)));
        let Some(index) = owner.or_else(|| {
            self.live
                .iter()
                .enumerate()
                .max_by_key(|(_, w)| w.front)
                .map(|(i, _)| i)
        }) else {
            return false;
        };
        let w = &mut self.live[index];
        if !opts.launch.explicit_theme {
            opts.theme = w.app.theme;
        }
        if !opts.launch.explicit_osc52 {
            opts.osc52 = w.app.terminals.osc52;
        }
        if opts.launch.new_window || opts.native_frame && !w.native {
            return self.spawn(ctx, opts).is_some();
        }
        let tabs = if opts.page == Page::Terminal {
            1 + usize::from(opts.split.is_some())
        } else {
            0
        };
        if !w.available(tabs) || self.drag.is_some() {
            return false;
        }
        let app = &mut w.app;
        app.theme = opts.theme;
        match opts.page {
            Page::Terminal => {
                app.page = Page::Terminal;
                app.terminals
                    .launch_tab(opts, app.theme.paint(), origin.as_deref());
            }
            Page::Lanes => {
                app.page = Page::Lanes;
                app.terminals.set_board(opts.lane_key, opts.workspace);
            }
            page => {
                app.root = opts.root;
                app.page = page;
                match page {
                    Page::Files => {
                        app.pending_file = opts.file;
                        app.browser.open(&app.root);
                    }
                    Page::Search => app.find.set(&app.root, Some(&opts.query)),
                    Page::Storage => app.storage.open(&app.root, true),
                    Page::Apps => app.apps.open(Some(opts.query)),
                    _ => unreachable!(),
                }
            }
        }
        self.focus(ctx, index);
        true
    }
    fn draw(&mut self, ui: &mut egui::Ui, gl: Option<&glow::Context>) {
        let ctx = &ui.ctx().clone();
        // The last window may close, so the app ends after this pass. It can
        // take no more launches: their tabs would end with it.
        if let [last] = &self.live[..]
            && last.app.close_permitted
        {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        while let Some(incoming) = self.inbox.as_ref().and_then(|inbox| inbox.next()) {
            if let Some((options, origin, reply)) = incoming.take() {
                let _ = reply.try_send(!self.restarting() && self.route(ctx, options, origin));
            }
        }
        #[cfg(windows)]
        self.poll_restart(ctx);
        let id = ctx.viewport_id();
        let Some(index) = self.index(id) else {
            return;
        };
        let focused = ctx.input(|i| i.focused);
        if focused && !self.live[index].focused {
            self.focus_order += 1;
            self.live[index].front = self.focus_order;
        }
        let window = &mut self.live[index];
        window.focused = focused;
        window.bounds = drag::Bounds::read(ctx);
        if self.applied != window.app.theme {
            self.applied = window.app.theme;
            self.applied.apply(ctx);
        }
        if window.app.terminals.editing() {
            let choices = self
                .live
                .iter()
                .filter(|w| w.id != id && w.available(1))
                .map(|w| (w.id, w.label()))
                .collect();
            self.live[index].app.terminals.movement.choices = choices;
        }
        self.drag_escape(ctx);
        #[cfg(windows)]
        if self.holding() {
            restart::hold_input(ctx);
        }
        let app = &mut self.live[index].app;
        app.paint(ui, gl);
        self.applied = app.theme;
        if !app.close_permitted && ctx.input(|i| i.viewport().close_requested()) {
            self.show_answer(ctx, index);
        }
        // Text fields copy through egui-winit, which writes the clipboard on
        // this thread and gives up silently when another program holds it.
        // Their copies go to the clipboard worker like every other copy.
        #[cfg(all(windows, not(test)))]
        {
            let copies = ctx.output_mut(|o| {
                let mut copies = Vec::new();
                o.commands.retain(|c| match c {
                    egui::OutputCommand::CopyText(text) => {
                        copies.push(text.clone());
                        false
                    }
                    _ => true,
                });
                copies
            });
            for text in copies {
                crate::ui::copy::text(ctx, text);
            }
        }
        #[cfg(windows)]
        {
            if let Some(r) = &self.restart {
                restart::overlay(ctx, self.applied, &r.message());
            } else if let Some(message) = self.arrival_message() {
                restart::overlay(ctx, self.applied, &message);
            }
            if let Some(target) = self.live[index].app.restart.take() {
                self.request_restart(ctx, target, index);
            }
            self.laid_out(ctx);
        }
        let app = &mut self.live[index].app;
        if app.close_permitted {
            self.close(ctx, index, gl);
            return;
        }
        match app.terminals.movement.pending.take() {
            Some(Request::New) => {
                self.sibling(ctx, index, None);
            }
            Some(Request::Move(tab, dest)) => {
                self.move_tab(
                    ctx,
                    index,
                    tab,
                    dest.map_or(drag::Target::New(None), |id| {
                        drag::Target::Window(id, usize::MAX)
                    }),
                );
            }
            Some(Request::Drag(tab)) if self.live[index].available(0) => {
                self.start_drag(ctx, id, tab);
            }
            _ => {}
        }
        self.track_drag(ctx, index);
    }
}
