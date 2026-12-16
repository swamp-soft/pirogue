//! On-demand inventory and evidence. Filtering works over cached lowercase
//! values. Measurements are explicit and run one install location at a time.
mod dialog;
mod inspector;
mod table;

use super::{
    Intent,
    icon::{Icon, draw},
    style::{Paint, mix, mono, sans, strong},
    widgets::{self as w, Tone},
};
use eframe::egui::{self, Align, Align2, Color32, Layout, Rect, RichText, Ui, pos2, vec2};
use pirogue::{
    apps::{self, Filter, Inventory, Measurement, Program, Sort},
    files::{bytes, clean, counted, label},
    job::Job,
};
use std::collections::VecDeque;

#[derive(Default)]
pub struct Apps {
    data: Inventory,
    words: Vec<String>,
    ids: Vec<usize>,
    selected: Option<usize>,
    query: String,
    order: Sort,
    scope: Filter,
    focus_add: bool,
    largest: u64,
    ascending: bool,
    loaded: bool,
    fetch: Option<Job<Inventory>>,
    measure: Option<Job<Measurement>>,
    measuring: Option<usize>,
    pending: VecDeque<usize>,
    failures: Vec<Option<String>>,
    message: Option<String>,
    detail: bool,
    dialog: Option<Dialog>,
    add_query: String,
    reset_scroll: bool,
    focus: bool,
}
enum Dialog {
    Add,
    Manage(usize),
    Sources,
}

impl Apps {
    pub fn open(&mut self, search: Option<String>) {
        if let Some(query) = search {
            self.query = query;
            self.filter();
        }
        self.focus = true;
        if !self.loaded && self.fetch.is_none() {
            self.order = Sort::Size;
            self.ascending = false;
            self.load();
        }
    }
    fn load(&mut self) {
        self.stop_measure();
        self.detail = false;
        self.dialog = None;
        self.message = None;
        self.fetch = Some(Job::start("apps", apps::inventory));
    }
    fn stop_measure(&mut self) {
        self.pending.clear();
        self.measure = None;
        self.measuring = None;
    }
    pub fn poll(&mut self, ctx: &egui::Context) {
        if let Some(result) = Job::poll(&mut self.fetch) {
            match result {
                Ok(data) => {
                    self.data = data;
                    self.words = self
                        .data
                        .programs
                        .iter()
                        .map(Program::search_text)
                        .collect();
                    self.failures = vec![None; self.words.len()];
                    self.selected = None;
                    self.loaded = true;
                    self.filter();
                }
                Err(e) => self.message = Some(clean(&e.to_string())),
            }
        }
        if let Some(result) = Job::poll(&mut self.measure)
            && let Some(id) = self.measuring.take()
        {
            match result {
                Ok(m) => {
                    self.data.programs[id].measured = Some(m);
                    self.failures[id] = None;
                }
                Err(e) => self.failures[id] = Some(clean(&e.to_string())),
            }
            if self.pending.is_empty() {
                self.filter();
            }
        }
        if self.fetch.is_none()
            && self.measure.is_none()
            && let Some(id) = self.pending.pop_front()
        {
            self.measuring = Some(id);
            let item = self.data.programs[id].clone();
            self.measure = Some(Job::start("app-size", move |ctl| item.measure(ctl)));
        }
        if self.fetch.is_some() || self.measure.is_some() || !self.pending.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(65));
        }
    }
    fn filter(&mut self) {
        let query = self.query.to_lowercase();
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        self.ids = (0..self.words.len())
            .filter(|&i| self.scope.matches(&self.data.programs[i], now))
            .filter(|&i| query.split_whitespace().all(|w| self.words[i].contains(w)))
            .collect();
        self.sort();
        if !self.selected.is_some_and(|id| self.ids.contains(&id)) {
            self.selected = self.ids.first().copied();
        }
        self.reset_scroll = true;
    }
    fn sort(&mut self) {
        self.largest = self
            .ids
            .iter()
            .filter_map(|&i| self.data.programs[i].size())
            .max()
            .unwrap_or(0)
            .max(1);
        let by = self.order;
        let asc = self.ascending;
        if by == Sort::Name {
            self.ids.sort_unstable();
            if !asc {
                self.ids.reverse();
            }
        } else {
            self.ids
                .sort_by(|&i, &j| by.compare(&self.data.programs[i], &self.data.programs[j], asc));
        }
    }
    fn set_order(&mut self, s: Sort) {
        self.ascending = if self.order == s {
            !self.ascending
        } else {
            matches!(s, Sort::Name | Sort::Publisher)
        };
        self.order = s;
        self.sort();
        self.reset_scroll = true;
        self.selected = self.ids.first().copied();
    }
    pub fn status(&self) -> String {
        let measured = self
            .data
            .programs
            .iter()
            .filter(|p| p.measured.is_some())
            .count();
        format!(
            "{} of {}   ·   {measured} measured",
            self.ids.len(),
            counted(self.words.len(), "app", "apps")
        )
    }
    pub fn modal(&self) -> bool {
        self.dialog.is_some()
    }
    pub fn ready(&self) -> bool {
        self.fetch.is_none() && self.measure.is_none() && self.pending.is_empty()
    }

    fn filters(&mut self, ui: &mut Ui) {
        let selected = self.scope;
        egui::ComboBox::from_id_salt("apps-scope")
            .width(136.)
            .height((ui.ctx().content_rect().height() - 128.).clamp(180., 360.))
            .selected_text(selected.label())
            .show_ui(ui, |ui| {
                for kind in Filter::ALL {
                    if ui
                        .selectable_label(selected == kind, kind.label())
                        .on_hover_text(kind.help())
                        .clicked()
                    {
                        self.scope = kind;
                        self.detail = false;
                        self.filter();
                    }
                }
            })
            .response
            .on_hover_text(selected.help());
    }

    fn toolbar(&mut self, ui: &mut Ui, p: Paint, narrow: bool, active: bool) {
        ui.horizontal(|ui| {
            let busy = self.measure.is_some() || !self.pending.is_empty();
            let right = if narrow && !busy { 210. } else { 365. };
            let width = (ui.available_width() - right).max(136.);
            let edit = w::field(
                ui,
                p,
                "apps-filter",
                &mut self.query,
                if narrow {
                    "Search apps…"
                } else {
                    "Search apps, publishers, versions…"
                },
                width,
            );
            if active
                && (self.focus
                    || ui.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::F)))
            {
                edit.request_focus();
                self.focus = false;
            }
            if edit.changed() {
                self.detail = false;
                self.filter();
            }
            if active
                && edit.lost_focus()
                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                && self.selected.is_some()
            {
                self.detail = true;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if busy {
                    let count = self.pending.len() + usize::from(self.measure.is_some());
                    if w::action(ui, p, Icon::Close, &format!("Stop ({count})"), Tone::Normal)
                        .clicked()
                    {
                        self.stop_measure();
                        self.filter();
                    }
                } else if !narrow {
                    self.measure_button(ui, p);
                }
                let icon = if self.ascending { Icon::Up } else { Icon::Down };
                if w::tool(ui, p, icon, "Reverse sort direction").clicked() {
                    self.set_order(self.order);
                }
                egui::ComboBox::from_id_salt("apps-sort")
                    .width(142.)
                    .selected_text(self.order.label())
                    .show_ui(ui, |ui| {
                        for by in Sort::ALL {
                            if ui.selectable_label(self.order == by, by.label()).clicked() {
                                self.set_order(by);
                            }
                        }
                    });
            });
        });
    }

    fn measure_button(&mut self, ui: &mut Ui, p: Paint) {
        let unmeasured = |i: usize| {
            let item = &self.data.programs[i];
            item.can_measure() && item.measured.is_none()
        };
        let enabled = self.fetch.is_none() && self.ids.iter().copied().any(unmeasured);
        ui.add_enabled_ui(enabled, |ui| {
            let response = w::action(ui, p, Icon::Disk, "Measure results", Tone::Normal)
                .on_hover_text(
                    "Measure all matches with a known location or manifest. Some apps share files.",
                );
            if response.clicked() {
                self.pending
                    .extend(self.ids.iter().copied().filter(|&i| unmeasured(i)));
                ui.ctx().request_repaint();
            }
        });
    }

    pub fn show(&mut self, ui: &mut Ui, p: Paint, intent: &mut Option<Intent>, active: bool) {
        let active = active && self.dialog.is_none() && !egui::Popup::is_any_open(ui.ctx());
        let ctx = ui.ctx().clone();
        let compact = ui.available_width() < 880.;
        let narrow = ui.available_width() < 710.;
        if compact
            && self.detail
            && self.fetch.is_none()
            && let Some(id) = self.selected
        {
            let search =
                active && ui.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::F));
            if search || active && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.detail = false;
                self.focus = search;
            } else {
                self.message_bar(ui, p);
                self.inspector(ui, p, id, true, intent);
                self.dialog(&ctx, p, intent);
                return;
            }
        }
        ui.horizontal(|ui| {
            w::title(ui, p, if narrow { "Apps" } else { "Installed apps" });
            w::pill(ui, p, &self.ids.len().to_string(), p.accent);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if w::action(
                    ui,
                    p,
                    Icon::Plus,
                    if narrow { "Add" } else { "Add apps" },
                    Tone::Primary,
                )
                .clicked()
                {
                    self.add_query = self.query.clone();
                    self.focus_add = true;
                    self.dialog = Some(Dialog::Add);
                }
                if w::tool(ui, p, Icon::Reload, "Refresh inventory").clicked() {
                    self.load();
                }
                if w::tool(ui, p, Icon::Layers, "Sources and coverage").clicked() {
                    self.dialog = Some(Dialog::Sources);
                }
                self.filters(ui);
            });
        });
        ui.add_space(6.);
        self.toolbar(ui, p, narrow, active);
        self.message_bar(ui, p);
        if self.fetch.is_some() {
            ui.add_space(25.);
            w::busy(ui, p, "Reading local package and launch records…");
            self.dialog(&ctx, p, intent);
            return;
        }
        ui.add_space(5.);
        let rect = ui.available_rect_before_wrap();
        let show_detail = self.selected.is_some() && !compact;
        let right = (rect.width() * 0.29).clamp(302., 390.);
        {
            let panel = if show_detail {
                Rect::from_min_max(rect.min, rect.max - vec2(right + 14., 0.))
            } else {
                rect
            };
            let mut list = w::area(ui, "inventory", panel);
            self.list(&mut list, p, compact, active);
        }
        if show_detail && let Some(id) = self.selected {
            let panel = Rect::from_min_max(pos2(rect.right() - right, rect.top()), rect.max);
            let mut detail = w::area(ui, "inspector", panel);
            self.inspector(&mut detail, p, id, compact, intent);
        }
        self.dialog(&ctx, p, intent);
    }
    fn message_bar(&mut self, ui: &mut Ui, p: Paint) {
        if let Some(msg) = self.message.clone() {
            ui.horizontal(|ui| {
                if w::tool(ui, p, Icon::Close, "Dismiss").clicked() {
                    self.message = None;
                }
                ui.colored_label(p.amber, msg);
            });
        }
    }
}

fn gap(item: &Program) -> Option<String> {
    let diff = item.gap()?;
    let sign = match item.measured.as_ref()?.allocated.cmp(&item.reported?) {
        std::cmp::Ordering::Less => "−",
        std::cmp::Ordering::Greater => "+",
        std::cmp::Ordering::Equal => "",
    };
    Some(format!("{sign}{}", bytes(diff)))
}

fn manage_label(item: &Program) -> &'static str {
    if matches!(item.action, apps::Action::Steam(_)) {
        return "Manage in Steam";
    }
    #[cfg(windows)]
    if !matches!(item.action, apps::Action::Msi(_)) {
        return "Manage in Windows";
    }
    if cfg!(target_os = "macos") {
        "Show in Finder"
    } else {
        "Uninstall…"
    }
}
fn detail_line(ui: &mut Ui, p: Paint, key: &str, value: Option<String>, source: Option<&str>) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(key).font(sans(13.)).color(p.secondary));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(7.);
            let color = if value.is_some() { p.text } else { p.quiet };
            let r = ui.label(
                RichText::new(value.as_deref().unwrap_or("—"))
                    .font(mono(13.))
                    .color(color),
            );
            if let Some(src) = source {
                r.on_hover_text(src);
            }
        });
    });
}
fn icon_tile(ui: &Ui, p: Paint, center: egui::Pos2, item: &Program, width: f32) {
    let hash = item
        .name
        .bytes()
        .fold(0u32, |v, x| v.wrapping_mul(31).wrapping_add(u32::from(x)));
    let color = [p.blue, p.accent, p.amber, p.rose, p.purple][hash as usize % 5];
    let rect = Rect::from_center_size(center, vec2(width, width));
    ui.painter()
        .rect_filled(rect, width * 0.22, mix(p.surface, color, 0.15));
    let letter = item
        .name
        .chars()
        .find(|c| c.is_alphanumeric())
        .unwrap_or('•');
    ui.painter().text(
        center,
        Align2::CENTER_CENTER,
        letter.to_uppercase().next().unwrap_or(letter),
        strong(width * 0.47),
        color,
    );
}
