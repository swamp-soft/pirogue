//! Native tab strip. Hit targets stay fixed when the active session changes.
use super::{
    Paint, Tab, Tabs, color, lanes, strong,
    transfer::{self, Movement},
    w,
};
use crate::ui::icon::{self, Icon};
use eframe::egui::{self, Align, Rect, Sense, Ui, pos2, vec2};
use pirogue::files::label;

enum Action {
    Select(u64),
    Close(u64),
    Edit(u64),
}

impl Tabs {
    pub(super) fn tab_strip(&mut self, ui: &mut Ui, p: Paint, rect: Rect) -> f32 {
        self.movement.strip = Some(rect);
        self.movement.slots.clear();
        let reveal = std::mem::take(&mut self.reveal);
        let mut list = w::area(ui, "sessions", rect);
        let mut plus = rect.left();
        let mut action = None;
        // Keep two tabs in reach and give long names more room on wide displays.
        let cap = ((rect.width() - 3.) * 0.5).clamp(213., 350.);
        egui::ScrollArea::horizontal()
            .id_salt("tabstrip")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(&mut list, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.;
                    for tab in &self.tabs {
                        let active = tab.id == self.active;
                        let (right, event) = self.movement.tab(ui, p, tab, active, reveal, cap);
                        plus = right + 4.;
                        if event.is_some() {
                            action = event;
                        }
                    }
                });
            });
        self.movement.continue_drag(ui.ctx());
        match action {
            Some(Action::Edit(id)) => self.edit_tab(id),
            Some(Action::Select(id)) => self.choose(id),
            Some(Action::Close(id)) => self.ask_close(id),
            None => {}
        }
        plus
    }
}

impl Movement {
    fn tab(
        &mut self,
        ui: &mut Ui,
        p: Paint,
        t: &Tab,
        active: bool,
        reveal: bool,
        cap: f32,
    ) -> (f32, Option<Action>) {
        let mut action = None;
        let title = t.title();
        let label_width = ui
            .painter()
            .layout_no_wrap(title.clone(), strong(13.), p.text)
            .size()
            .x;
        // Reserve the close target even for inactive tabs. A
        // selection change must not slide another tab under the pointer.
        let size = vec2((label_width + 69.).clamp(118., cap), 32.);
        let tab = ui.allocate_exact_size(size, Sense::hover()).0;
        let end = tab.right() - 29.;
        let body = Rect::from_min_max(tab.min, pos2(end, tab.bottom()));
        let x = Rect::from_center_size(pos2(tab.right() - 15., tab.center().y), vec2(24., 24.));
        let target = ui.id().with(("tab", t.id));
        self.slots.push(tab);
        let select = ui.interact(body, target, Sense::click_and_drag());
        // The first motion on an inactive Windows viewport can
        // arrive together with the press. Remember only presses
        // inside a visible tab body, never the adjacent close hit.
        if select.contains_pointer()
            && ui.is_enabled()
            && ui.input(|i| i.pointer.primary_pressed())
            && let Some(origin) = ui.input(|i| i.pointer.press_origin())
            && body.intersect(ui.clip_rect()).contains(origin)
            && !egui::Popup::is_any_open(ui.ctx())
        {
            self.press = Some((t.id, origin));
        }
        if select.drag_started_by(egui::PointerButton::Primary) {
            self.pending = Some(transfer::Request::Drag(t.id));
        }
        let close_hit = ui.interact(x, target.with("close"), Sense::click());
        let hover =
            select.hovered() || select.has_focus() || close_hit.hovered() || close_hit.has_focus();
        let painter = ui.painter();
        let color = color::paint(ui, p, tab, t.color, active, hover);
        if select.secondary_clicked() || close_hit.secondary_clicked() {
            action = Some(Action::Edit(t.id));
        }
        let icon = if t.monitor.is_some() {
            Icon::Grid
        } else {
            Icon::Terminal
        };
        icon::draw(
            painter,
            icon,
            pos2(tab.left() + 17., tab.center().y),
            16.,
            if t.color.is_some() {
                color
            } else if t.term.exited() {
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
            icon::draw(
                painter,
                Icon::Close,
                x.center(),
                14.,
                if !close_hit.hovered() && t.color.is_some() {
                    color
                } else if close_hit.hovered() {
                    p.text
                } else {
                    p.secondary
                },
            );
        }
        lanes::marker(ui, p, t, tab);
        if reveal && active {
            ui.scroll_to_rect(tab, Some(Align::Center));
        }
        if select.clicked() {
            action = Some(Action::Select(t.id));
        }
        if select.middle_clicked() || close_hit.middle_clicked() || close_hit.clicked() {
            action = Some(Action::Close(t.id));
        }
        select.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, active, &title)
        });
        select.on_hover_ui(|ui| {
            ui.label(format!(
                "{title}   ·   {}\nDrag to move    Right-click to edit    Middle-click to close",
                label(&t.root)
            ));
        });
        close_hit
            .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Close tab"));
        close_hit.on_hover_text("Close tab    Ctrl+Shift+W");

        (tab.right(), action)
    }
}
