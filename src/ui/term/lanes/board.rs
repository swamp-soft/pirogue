use super::*;

pub(super) enum Command {
    Focus(u64),
    Pair(u64, u64),
    Rename(u64),
    Start(Box<Entry>, Option<u64>),
    Monitor(Monitor),
}

enum Action {
    Pick(Pick),
    Edit(Box<Form>),
    Review(Box<Entry>, Option<u64>),
    Forget(Box<Lane>),
    Direct(Command),
    Back,
}

#[derive(Clone, Copy)]
struct Row<'a> {
    tab: Option<&'a Tab>,
    entry: Option<&'a Entry>,
    usage: Option<&'a Usage>,
}
impl<'a> Row<'a> {
    fn new(tab: Option<&'a Tab>, entry: Option<&'a Entry>, sample: Option<&'a Sample>) -> Self {
        let usage = tab
            .filter(|t| !t.term.exited())
            .and_then(|t| sample?.usage(t.term.child_pid()?));
        Self { tab, entry, usage }
    }
    fn pick(self) -> Pick {
        if let Some(e) = self.entry {
            Pick::Saved(e.lane.key.clone())
        } else {
            Pick::Tab(self.tab.unwrap().id)
        }
    }
    fn title(self) -> &'a str {
        self.entry.map_or_else(
            || self.tab.unwrap().name.as_str(),
            |e| e.lane.title.as_str(),
        )
    }
    fn client(self) -> Client {
        self.entry.map(|e| e.lane.client).unwrap_or_else(|| {
            if self.tab.unwrap().profile == Profile::Piro {
                Client::Piro
            } else {
                Client::System
            }
        })
    }
    fn badge(self) -> &'static str {
        if let Some(t) = self.tab {
            if let Some(m) = t.monitor {
                return m.label();
            }
            if self.entry.is_none() {
                return "Terminal";
            }
        }
        self.client().name()
    }
    fn state(self) -> &'static str {
        self.tab
            .map_or_else(|| self.entry.unwrap().status.label(), Tab::state)
    }
    fn tone(self, p: Paint) -> Color32 {
        match self.state() {
            "Interrupted" | "Waiting" | "Bell" | "Disconnected" => p.amber,
            "Failed" => p.rose,
            "Done" | "Running" | "Output" | "Live" | "Open" => p.accent,
            _ => p.secondary,
        }
    }
    fn color(self, p: Paint) -> Color32 {
        self.entry
            .and_then(|e| e.lane.color)
            .or_else(|| self.tab.and_then(|t| t.color))
            .map(color::color)
            .unwrap_or_else(|| client_color(p, self.client()))
    }
    fn folder(self) -> &'a Path {
        self.entry.map_or_else(
            || self.tab.unwrap().root.as_path(),
            |e| e.lane.cwd.as_path(),
        )
    }
    fn budget(self) -> Budget {
        self.entry.map_or(Budget::default(), |e| e.lane.budget)
    }
    fn values(self) -> [Option<f32>; 4] {
        let u = self.usage;
        [
            u.and_then(|u| u.cpu_cores),
            u.and_then(|u| u.memory_bytes)
                .map(|n| n as f32 / 1_048_576.),
            u.and_then(|u| u.gpu_pct),
            u.and_then(|u| u.vram_bytes).map(|n| n as f32 / 1_048_576.),
        ]
    }
    fn fits(self, q: &str) -> bool {
        q.is_empty()
            || [
                self.title(),
                self.badge(),
                self.state(),
                self.entry.map_or("", |e| e.lane.key.as_str()),
                self.entry.map_or("", |e| e.lane.workspace.as_str()),
            ]
            .iter()
            .any(|s| s.to_lowercase().contains(q))
    }
}

fn client_color(p: Paint, c: Client) -> Color32 {
    match c {
        Client::Piro => p.accent,
        Client::Agy => p.agy,
        Client::Claude => p.claude,
        Client::Codex => p.codex,
        Client::System => p.blue,
    }
}

fn value(idx: usize, v: Option<f32>) -> String {
    let Some(f) = v else { return "—".to_owned() };
    match idx {
        0 => format!("{f:.2}"),
        2 => format!("{f:.0}%"),
        _ => bytes((f * 1_048_576.) as u64),
    }
}

fn sub(r: Rect, x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(r.min + vec2(x, y), vec2(w.max(0.), h))
}

fn elapsed(start: u64, end: Option<u64>) -> String {
    let secs = end.unwrap_or_else(now_ms).saturating_sub(start) / 1000;
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

impl Board {
    fn rows<'a>(&'a self, tabs: &'a [Tab]) -> Vec<Row<'a>> {
        let q = self.filter.trim().to_lowercase();
        let sample = self.sample();
        let mut rows = Vec::with_capacity(tabs.len() + self.entries.len());
        for entry in &self.entries {
            if self
                .workspace
                .as_ref()
                .is_some_and(|name| !name.eq_ignore_ascii_case(&entry.lane.workspace))
            {
                continue;
            }
            let t = tabs.iter().find(|t| {
                t.live.lease.is_some()
                    && t.live
                        .binding
                        .as_ref()
                        .is_some_and(|l| l.key == entry.lane.key)
            });
            let row = Row::new(t, Some(entry), sample);
            if row.fits(&q) {
                rows.push(row);
            }
        }
        if self.workspace.is_none() {
            for t in tabs {
                if t.live.lease.is_some()
                    && rows
                        .iter()
                        .any(|r| r.tab.is_some_and(|live| live.id == t.id))
                {
                    continue;
                }
                if t.live.lease.is_some()
                    && t.live
                        .binding
                        .as_ref()
                        .is_some_and(|l| self.entries.iter().any(|e| e.lane.key == l.key))
                {
                    continue;
                }
                let row = Row::new(Some(t), None, sample);
                if row.fits(&q) {
                    rows.push(row);
                }
            }
        }
        rows
    }

    fn capacity(&self, ui: &mut Ui, p: Paint) {
        let sample = self.sample();
        let wide = ui.available_width() >= 805.;
        let h = if wide { 81. } else { 59. };
        let (r, hit) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
        let painter = ui.painter();
        painter.rect(
            r,
            10.,
            p.surface,
            Stroke::new(1_f32, p.line),
            StrokeKind::Inside,
        );
        let Some(s) = sample else {
            let (text, tone) = if let Some(e) = &self.monitor_error {
                (e.as_str(), p.amber)
            } else if self.reading.is_some() {
                ("Hogwatch paused  ·  Waiting for a fresh sample", p.amber)
            } else {
                ("Reading machine capacity from Hogwatch…", p.secondary)
            };
            w::cell(ui, r.shrink2(vec2(16., 0.)), text, sans(14.), tone);
            hit.on_hover_text(text);
            return;
        };
        let q = s.queue.as_ref().filter(|q| q.status == "ok");
        let m = s.machine;
        let slots = q.and_then(|q| q.slots);
        let show = |n: Option<u64>| n.map_or_else(|| "—".into(), |n| n.to_string());
        let available = m.available_bytes.map_or_else(|| "—".into(), bytes);
        let data = [
            (
                "CPU",
                format!("{:.0}%", m.cpu_pct),
                m.idle_cores
                    .map(|n| format!("{n:.1} idle cores"))
                    .unwrap_or_default(),
                p.blue,
            ),
            (
                "RAM FREE",
                available,
                format!("{} installed", bytes(m.memory_bytes)),
                p.purple,
            ),
            (
                "GPU",
                value(2, m.gpu_pct),
                m.free_vram_bytes
                    .map(|n| format!("{} VRAM free", bytes(n)))
                    .unwrap_or_else(|| "VRAM unavailable".into()),
                p.accent,
            ),
            (
                "QUEUE",
                format!("{} waiting", show(q.and_then(|q| q.waiting))),
                format!("{} claimed", show(q.and_then(|q| q.claimed))),
                p.amber,
            ),
        ];
        let width = r.width() / 4.;
        for (i, (title, reading, caption, accent)) in data.into_iter().enumerate() {
            let r = sub(r, i as f32 * width, 0., width, h);
            if i != 0 {
                painter.vline(
                    r.left(),
                    r.top() + 10. ..=r.bottom() - 10.,
                    Stroke::new(1_f32, p.line),
                );
            }
            let pad = if wide { 16. } else { 10. };
            w::cell(
                ui,
                sub(r, pad, 5., width - 2. * pad, 18.),
                title,
                strong(11.),
                accent,
            );
            w::cell(
                ui,
                sub(r, pad, 23., width - 2. * pad, 26.),
                &reading,
                strong(if wide { 21. } else { 16. }),
                p.text,
            );
            if wide {
                w::cell(
                    ui,
                    sub(r, pad, 51., width - 2. * pad, 19.),
                    &caption,
                    sans(12.5),
                    p.secondary,
                );
                if i < 3 && width >= 215. {
                    let chart = sub(r, width - 83., 18., 68., 28.);
                    if self.history.len() < 3 {
                        if let Some(f) = self.history.back().and_then(|s| s[i]) {
                            let bars = 14;
                            for j in 0..bars {
                                let bar = sub(chart, j as f32 * 5., 5., 3., 18.);
                                let tone = if (j as f32) * 100. < f * bars as f32 {
                                    accent
                                } else {
                                    p.hover
                                };
                                painter.rect_filled(bar, 1., tone);
                            }
                        }
                        continue;
                    }
                    let mut last = None;
                    for (j, point) in self.history.iter().enumerate() {
                        let x = chart.left()
                            + j as f32 * (chart.width() / (self.history.len() - 1) as f32);
                        let next = point[i].map(|v| {
                            pos2(
                                x,
                                chart.bottom() - v.clamp(0., 100.) * chart.height() / 100.,
                            )
                        });
                        if let (Some(a), Some(b)) = (last, next) {
                            painter.line_segment([a, b], Stroke::new(1.5_f32, accent));
                        }
                        last = next;
                    }
                    if let Some(pos) = last {
                        painter.circle_filled(pos, 2.3, accent);
                    }
                }
            }
        }
        hit.on_hover_text(format!("Estimated standard slots    CPU {}    GPU {}    Combined {}\nEstimates share capacity. A dash means the counter is unavailable.",
            show(slots.and_then(|s|s.cpu)),show(slots.and_then(|s|s.gpu)),show(slots.and_then(|s|s.combined))));
    }

    fn controls(&mut self, ui: &mut Ui, p: Paint, root: &Path) -> Option<Action> {
        let mut action = None;
        let full = ui.available_width() > 830.;
        let live = self.sample().is_some();
        let mut workspaces = self
            .entries
            .iter()
            .map(|e| &e.lane.workspace)
            .collect::<Vec<_>>();
        workspaces.sort();
        workspaces.dedup();
        ui.horizontal(|ui| {
            w::title(ui, p, "Lanes");
            egui::ComboBox::from_id_salt("workspace-filter")
                .width(if full { 165. } else { 132. })
                .truncate()
                .selected_text(self.workspace.as_deref().unwrap_or("All workspaces"))
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_value(&mut self.workspace, None, "All workspaces")
                        .changed()
                    {
                        self.detail = false;
                    }
                    for group in workspaces {
                        if ui
                            .selectable_value(&mut self.workspace, Some(group.to_owned()), group)
                            .changed()
                        {
                            self.detail = false;
                        }
                    }
                });
            if full {
                w::pill(
                    ui,
                    p,
                    if live {
                        "LIVE"
                    } else if self.monitor_error.is_some() {
                        "LOCAL"
                    } else {
                        "SYNC"
                    },
                    if live { p.accent } else { p.secondary },
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if w::action(ui, p, Icon::Plus, "New lane", Tone::Primary).clicked() {
                    action = Some(Action::Edit(Box::new(Form::fresh(
                        root,
                        self.workspace.as_deref(),
                        Client::Piro,
                    ))));
                }
                for (icon, view) in [(Icon::Layers, Monitor::Agents), (Icon::Grid, Monitor::Room)] {
                    if w::action(
                        ui,
                        p,
                        icon,
                        if full { view.label() } else { "" },
                        Tone::Normal,
                    )
                    .on_hover_text(view.label())
                    .clicked()
                    {
                        action = Some(Action::Direct(Command::Monitor(view)));
                    }
                }
            });
        });
        action
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        p: Paint,
        root: &Path,
        tabs: &[Tab],
        active: u64,
        enabled: bool,
    ) -> Option<Command> {
        let ctx = ui.ctx().clone();
        let wide = ui.available_width() >= 936. && ui.available_height() > 462.;
        if !enabled || self.dialog.is_some() || self.busy() {
            ui.disable();
        }
        let compact_detail = !wide && self.detail && ui.available_height() < 485.;
        let mut action = if compact_detail {
            None
        } else {
            self.controls(ui, p, root)
        };
        if !compact_detail {
            ui.add_space(2.);
            self.capacity(ui, p);
        }
        if let Some(error) = self.storage_error.as_ref().or(self.error.as_ref()) {
            let text = error.clone();
            ui.horizontal(|ui| {
                if w::tool(ui, p, Icon::Close, "Dismiss").clicked() {
                    self.error = None;
                }
                w::ellipsis(ui, &text, strong(13.), p.rose).on_hover_text(&text);
            });
        }
        let narrow_detail = !wide && self.detail;
        ui.horizontal(|ui|{
            if narrow_detail {
                if w::action(ui,p,Icon::Back,"All lanes",Tone::Quiet).clicked(){action=Some(Action::Back);}
            }else{
                let width=(ui.available_width()-85.).clamp(134.,320.);
                let field=w::field(ui,p,"filter-lanes",&mut self.filter,"Filter by lane, client or state",width);
                if ui.is_enabled() && ui.input_mut(|i|i.consume_key(egui::Modifiers::CTRL,egui::Key::F)){field.request_focus();}
                if !self.filter.is_empty() && w::tool(ui,p,Icon::Close,"Clear filter").clicked(){self.filter.clear();}
            }
            if w::tool(ui,p,Icon::Reload,"Refresh lanes and retry Hogwatch").clicked(){
                self.refresh();self.retry=None;self.error=None;
            }
            if ui.available_width()>402. && let Some(slots)=self.sample().and_then(|s|s.queue.as_ref()?.slots) {
                let show=|n:Option<u64>|n.map_or_else(||"—".into(),|n|n.to_string());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center),|ui|{
                    for (title,n,c) in [("Combined",slots.combined,p.accent),("GPU",slots.gpu,p.purple),("CPU",slots.cpu,p.blue)] {
                        w::pill(ui,p,&format!("{title}  {}",show(n)),c);
                    }
                    w::caption(ui,p,"Estimated slots").on_hover_text("Shared capacity after queue reservations. Do not add these estimates together.");
                });
            }
        });
        let rows = self.rows(tabs);
        let pick = self
            .selected
            .as_ref()
            .and_then(|s| rows.iter().position(|r| r.pick() == *s))
            .unwrap_or(0);
        if !self.loaded && rows.is_empty() {
            w::busy(ui, p, "Loading saved lanes…");
        } else if rows.is_empty() {
            let empty = self.entries.is_empty() && tabs.is_empty() && self.filter.is_empty();
            let text = if empty {
                "Create your first lane"
            } else {
                "No matching lanes"
            };
            let area = ui.available_rect_before_wrap();
            let mut pane = w::area(ui, "empty-lanes", area);
            pane.add_space(((area.height() - 114.) * 0.32).max(0.));
            pane.vertical_centered(|ui| {
                w::title(ui, p, text);
                w::caption(
                    ui,
                    p,
                    if empty {
                        "Choose a client, name its tab and save a working folder."
                    } else {
                        "Change the workspace or clear the text filter."
                    },
                );
                if empty {
                    let offset = ((ui.available_width() - 372.) * 0.5).max(0.);
                    ui.horizontal(|ui| {
                        ui.add_space(offset);
                        for c in [Client::Codex, Client::Claude, Client::Agy, Client::Piro] {
                            if w::action(ui, p, Icon::Plus, c.name(), Tone::Normal).clicked() {
                                action = Some(Action::Edit(Box::new(Form::fresh(
                                    root,
                                    self.workspace.as_deref(),
                                    c,
                                ))));
                            }
                        }
                    });
                } else if ui.button("Show everything").clicked() {
                    action = Some(Action::Back);
                }
            });
        } else {
            let r = ui.available_rect_before_wrap();
            let sidebar = if wide {
                (r.width() * 0.305).clamp(326., 426.)
            } else {
                r.width()
            };
            if !narrow_detail {
                let mut table = r;
                if wide {
                    table.max.x -= sidebar + 14.;
                }
                let mut list = w::area(ui, "lane-table", table);
                if let Some(cmd) = table_view(&mut list, p, &rows, pick, wide) {
                    action = Some(cmd);
                }
            }
            if wide || narrow_detail {
                let mut region = r;
                region.min.x = region.right() - sidebar;
                let mut panel = w::area(ui, "lane-detail", region);
                let partner = tabs
                    .iter()
                    .find(|t| t.id == active && !t.term.exited())
                    .map(|t| t.id);
                if let Some(cmd) = details(&mut panel, p, rows[pick], partner) {
                    action = Some(cmd);
                }
            }
        }
        let no_rows = rows.is_empty();
        if let Some(action) = action {
            match action {
                Action::Pick(key) => {
                    self.selected = Some(key);
                    self.detail = true;
                }
                Action::Back => {
                    self.detail = false;
                    if no_rows {
                        self.filter.clear();
                        self.workspace = None;
                    }
                }
                Action::Edit(f) => self.dialog = Some(Dialog::Edit(f)),
                Action::Review(entry, other) => self.dialog = Some(Dialog::Review(entry, other)),
                Action::Forget(l) => self.dialog = Some(Dialog::Forget(l)),
                Action::Direct(c) => return Some(c),
            }
            ctx.request_repaint();
        }
        if enabled { self.dialog(&ctx, p) } else { None }
    }
}

fn table_view(
    ui: &mut Ui,
    p: Paint,
    rows: &[Row<'_>],
    picked: usize,
    wide: bool,
) -> Option<Action> {
    let mut action = None;
    let width = ui.available_width();
    let show_gpu = width > 665.;
    let show_ram = width > 499.;
    let usage_width = if show_gpu {
        220.
    } else if show_ram {
        154.
    } else {
        63.
    };
    let status_x = width - usage_width - 125.;
    let cpu = status_x + 113.;
    let ram = cpu + 66.;
    let gpu = ram + 97.;
    let r = ui.allocate_exact_size(vec2(width, 25.), Sense::hover()).0;
    let limits = rows
        .iter()
        .all(|r| r.tab.is_none() && r.entry.is_some_and(|e| e.status.phase != Phase::Live))
        && rows.iter().any(|r| r.budget().any());
    let labels = if limits {
        ["CPU WARN", "RAM WARN", "GPU WARN"]
    } else {
        ["CORES", "RAM", "GPU"]
    };
    for (x, key) in [
        (16., "LANE"),
        (status_x, "STATE"),
        (cpu, labels[0]),
        (ram, labels[1]),
        (gpu, labels[2]),
    ] {
        if (key == labels[2] && !show_gpu) || (key == labels[1] && !show_ram) {
            continue;
        }
        w::cell(ui, sub(r, x, 0., 78., 25.), key, strong(10.5), p.quiet);
    }
    const GAP: f32 = 3.;
    let available = ui.available_height();
    // At the minimum window size, fit three complete two-line entries.
    // Keep the scrollbar in its own gutter clear of the last value.
    let row_height = if available < 200. {
        let count = ((available + GAP) / (40. + GAP)).floor().max(1.);
        ((available + GAP) / count - GAP).clamp(40., 56.)
    } else {
        56.
    };
    ui.spacing_mut().scroll.floating = false;
    let key_nav = ui.is_enabled()
        && !ui.ctx().egui_wants_keyboard_input()
        && !egui::Popup::is_any_open(ui.ctx());
    let mut target = None;
    if key_nav {
        ui.input_mut(|i| {
            let key = |i: &mut egui::InputState, k| i.consume_key(egui::Modifiers::NONE, k);
            if key(i, egui::Key::ArrowDown) {
                target = Some((picked + 1) % rows.len());
            }
            if key(i, egui::Key::ArrowUp) {
                target = Some((picked + rows.len() - 1) % rows.len());
            }
            if key(i, egui::Key::Enter) {
                let r = rows[picked];
                action = if let Some(t) = r.tab {
                    Some(Action::Direct(Command::Focus(t.id)))
                } else if let Some(e) = r.entry
                    && e.status.phase != Phase::Live
                {
                    Some(Action::Review(Box::new(e.clone()), None))
                } else {
                    Some(Action::Pick(r.pick()))
                };
            }
        });
    }
    ui.spacing_mut().item_spacing.y = GAP;
    let mut list = egui::ScrollArea::vertical()
        .id_salt("lane-table-rows")
        .auto_shrink([false, false]);
    if let Some(index) = target {
        action = Some(Action::Pick(rows[index].pick()));
        list = list.vertical_scroll_offset(
            ((row_height + GAP) * index as f32 - ui.available_height() * 0.42).max(0.),
        );
    }
    list.show_rows(ui, row_height, rows.len(), |ui, range| {
        for i in range {
            let item = rows[i];
            let (r, hit) = w::row(ui, row_height);
            let selected = i == picked;
            w::row_fill(ui, p, r, &hit, selected);
            if !selected && !hit.hovered() {
                ui.painter().rect_filled(r, 6., p.surface);
            }
            let accent = item.color(p);
            let mark = sub(r, 10., (row_height - 30.) * 0.5, 30., 30.);
            ui.painter()
                .rect_filled(mark, 7., mix(p.raised, accent, 0.22));
            let symbol = if item.tab.is_some_and(|t| t.monitor.is_some()) {
                Icon::Grid
            } else {
                Icon::Terminal
            };
            crate::ui::icon::draw(
                ui.painter(),
                symbol,
                mark.center(),
                17.,
                mix(accent, p.text, 0.28),
            );
            if item.tab.is_some_and(|t| t.live.unread) {
                ui.painter().circle_filled(mark.right_top(), 3.5, p.blue);
            }
            let y = (row_height - 38.) * 0.5;
            w::cell(
                ui,
                sub(r, 51., y, status_x - 60., 20.),
                item.title(),
                strong(14.),
                p.text,
            );
            let detail = if let Some(e) = item.entry {
                format!("{}   /   {}", item.badge(), e.lane.workspace)
            } else {
                format!("{}   /   Tab {}", item.badge(), item.tab.unwrap().id)
            };
            w::cell(
                ui,
                sub(r, 51., y + 20., status_x - 60., 17.),
                &detail,
                sans(12.),
                p.secondary,
            );
            let over = item.usage.map_or([false; 4], |u| u.exceeded(item.budget()));
            let status = if over.contains(&true) {
                "Over budget"
            } else {
                item.state()
            };
            let tone = if over.contains(&true) {
                p.rose
            } else {
                item.tone(p)
            };
            ui.painter()
                .circle_filled(pos2(r.left() + status_x + 4., r.center().y), 3., tone);
            w::cell(
                ui,
                sub(r, status_x + 14., 0., 95., row_height),
                status,
                strong(12.5),
                tone,
            );
            for (idx, (x, span)) in [(cpu, 60.), (ram, 93.), (gpu, 60.)].into_iter().enumerate() {
                if (idx == 1 && !show_ram) || (idx == 2 && !show_gpu) {
                    continue;
                }
                let n = if limits {
                    budget_values(item.budget())[idx]
                } else {
                    item.values()[idx]
                };
                w::cell(
                    ui,
                    sub(r, x, 0., span, row_height),
                    &value(idx, n),
                    mono(12.5),
                    if over[idx] {
                        p.rose
                    } else if n.is_none() {
                        p.quiet
                    } else {
                        p.secondary
                    },
                );
            }
            if hit.clicked() {
                action = Some(Action::Pick(item.pick()));
            }
            if wide
                && hit.double_clicked()
                && let Some(t) = item.tab
            {
                action = Some(Action::Direct(Command::Focus(t.id)));
            }
            hit.on_hover_text(format!(
                "{}\n{}\n{}",
                item.title(),
                label(item.folder()),
                if wide {
                    "Select to inspect"
                } else {
                    "Open lane details"
                }
            ));
        }
    });
    action
}

fn details(ui: &mut Ui, p: Paint, row: Row<'_>, partner: Option<u64>) -> Option<Action> {
    let mut action = None;
    let rect = ui.available_rect_before_wrap();
    ui.painter().rect(
        rect,
        10.,
        p.surface,
        Stroke::new(1_f32, p.line),
        StrokeKind::Inside,
    );
    let mut pane = w::area(ui, "inspect", rect.shrink(12.));
    pane.spacing_mut().scroll.floating = false;
    let state = row.entry.map(|e| &e.status);
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .id_salt(("lane-details", row.title()))
        .show(&mut pane, |ui| {
            ui.horizontal(|ui| {
                let color = row.color(p);
                let r = ui.allocate_exact_size(vec2(5., 23.), Sense::hover()).0;
                ui.painter().rect_filled(r, 2., color);
                w::ellipsis(ui, row.title(), strong(17.), p.text).on_hover_text(row.title());
            });
            ui.horizontal(|ui| {
                w::pill(ui, p, row.state(), row.tone(p));
                w::label(ui, p, row.badge());
                if let Some(s) = state
                    && let Some(start) = s.started_ms
                    && s.phase != Phase::Interrupted
                {
                    w::caption(ui, p, elapsed(start, s.ended_ms));
                }
            });
            ui.horizontal_wrapped(|ui| {
                if let Some(t) = row.tab {
                    if w::action(ui, p, Icon::Terminal, "Focus", Tone::Primary).clicked() {
                        action = Some(Action::Direct(Command::Focus(t.id)));
                    }
                    if let Some(a) = partner
                        && a != t.id
                        && !t.term.exited()
                        && w::tool(ui, p, Icon::Sidebar, "Show both tabs side by side").clicked()
                    {
                        action = Some(Action::Direct(Command::Pair(a, t.id)));
                    }
                    if w::tool(ui, p, Icon::Palette, "Name and color").clicked() {
                        action = Some(Action::Direct(Command::Rename(t.id)));
                    }
                } else if let Some(e) = row.entry
                    && e.status.phase != Phase::Live
                {
                    let launch = if e.lane.session.is_some() {
                        "Resume"
                    } else {
                        "Start"
                    };
                    if w::action(ui, p, Icon::Play, launch, Tone::Primary).clicked() {
                        action = Some(Action::Review(Box::new(e.clone()), None));
                    }
                    if let Some(other) = partner
                        && w::tool(ui, p, Icon::Sidebar, "Review launch beside the active tab")
                            .clicked()
                    {
                        action = Some(Action::Review(Box::new(e.clone()), Some(other)));
                    }
                }
                if let Some(e) = row.entry {
                    let live = e.status.phase == Phase::Live || row.tab.is_some();
                    if w::action(ui, p, Icon::Panel, "Edit", Tone::Normal).clicked() {
                        action = Some(Action::Edit(Box::new(Form::new(
                            e.lane.clone(),
                            true,
                            live,
                        ))));
                    }
                    if !live && w::tool(ui, p, Icon::Trash, "Forget lane…").clicked() {
                        action = Some(Action::Forget(Box::new(e.lane.clone())));
                    }
                } else if let Some(t) = row.tab
                    && t.monitor.is_none()
                    && w::action(ui, p, Icon::Plus, "Save as lane", Tone::Normal).clicked()
                {
                    let mut form = Lane::new(String::new(), t.root.clone());
                    form.title = t.name.clone();
                    form.client = t.live.binding.as_ref().map_or(Client::Piro, |l| l.client);
                    form.color = t.color;
                    action = Some(Action::Edit(Box::new(Form::new(form, false, false))));
                }
            });
            let folder = label(row.folder());
            w::ellipsis(ui, &folder, mono(12.5), p.secondary).on_hover_text(&folder);
            if let Some(e) = row.entry {
                w::caption(
                    ui,
                    p,
                    format!(
                        "Key  {}    ·    {}",
                        e.lane.key,
                        if e.lane.session.is_some() {
                            "Exact session"
                        } else if e.lane.client.agent() {
                            "New conversation"
                        } else {
                            "Shell"
                        }
                    ),
                );
                if e.status.phase == Phase::Live && row.tab.is_none() {
                    ui.colored_label(
                        p.amber,
                        "Open in another window. Focus that window to continue.",
                    );
                }
                if e.status.phase == Phase::Interrupted {
                    ui.colored_label(
                        p.amber,
                        "Connection lost. Check for surviving jobs before resuming.",
                    );
                }
                if let Some(code) = e.status.code {
                    w::caption(ui, p, format!("Last exit code  {code}"));
                }
                if let Some(progress) = e.status.pulse.and_then(|p| p.progress) {
                    ui.add(
                        egui::ProgressBar::new(f32::from(progress) / 100.)
                            .show_percentage()
                            .fill(p.blue),
                    );
                }
            }
            ui.separator();
            ui.horizontal(|ui| {
                w::label(ui, p, "Resource budget");
                w::caption(ui, p, "Advisory");
            });
            if ui.available_width() > 413. && rect.height() < 480. {
                ui.columns(2, |cols| {
                    meters(&mut cols[0], p, row, 0..2);
                    meters(&mut cols[1], p, row, 2..4);
                });
            } else {
                meters(ui, p, row, 0..4);
            }
            if let Some(u) = row.usage {
                w::caption(
                    ui,
                    p,
                    format!(
                        "PID {}    ·    {} in process tree",
                        u.pid,
                        u.processes.unwrap_or_default()
                    ),
                );
                if u.gpu_partial || u.vram_partial {
                    w::caption(
                        ui,
                        p,
                        "GPU readings may be incomplete. A dash means unavailable.",
                    );
                }
            } else {
                w::caption(
                    ui,
                    p,
                    "Live readings need an open tab here and a matching Hogwatch build.",
                );
            }
            if row.tab.is_some_and(|t| t.live.lease.is_some()) {
                ui.separator();
                w::label(ui, p, "Agent signals");
                w::caption(ui, p, "Run inside this lane to request attention.");
                ui.monospace("piro lane notify waiting");
            }
        });
    action
}

fn budget_values(b: Budget) -> [Option<f32>; 4] {
    [
        b.millicores.map(|n| n as f32 / 1000.),
        b.memory_mib.map(|n| n as f32),
        b.gpu_pct.map(|n| n as f32),
        b.vram_mib.map(|n| n as f32),
    ]
}

fn meters(ui: &mut Ui, p: Paint, row: Row<'_>, range: std::ops::Range<usize>) {
    let limits = budget_values(row.budget());
    for (i, (name, accent)) in [
        ("CPU cores", p.blue),
        ("RAM", p.purple),
        ("GPU peak", p.accent),
        ("VRAM", p.vram),
    ]
    .into_iter()
    .enumerate()
    {
        if !range.contains(&i) {
            continue;
        }
        let current = row.values()[i];
        let limit = limits[i];
        let f = current.zip(limit).map(|(a, b)| a / b);
        let tone = if f.is_some_and(|n| n > 1.) {
            p.rose
        } else {
            accent
        };
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.), Sense::hover());
        let label = if limit.is_some() {
            format!("{} / {}", value(i, current), value(i, limit))
        } else {
            value(i, current)
        };
        let painter = ui.painter();
        painter.text(
            r.left_top() + vec2(0., 10.),
            Align2::LEFT_CENTER,
            name,
            sans(13.),
            p.secondary,
        );
        painter.text(
            r.right_top() + vec2(0., 10.),
            Align2::RIGHT_CENTER,
            label,
            mono(12.),
            tone,
        );
        let track = sub(r, 0., 26., r.width(), 4.);
        painter.rect_filled(track, 2., p.hover);
        if let Some(f) = f {
            painter.rect_filled(
                sub(track, 0., 0., f.clamp(0., 1.) * track.width(), 4.),
                2.,
                tone,
            );
        }
    }
}
