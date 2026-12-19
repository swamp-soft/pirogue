use super::icon::{self, Icon};
use super::style::{Paint, sans, strong};
use eframe::egui::{
    self, Align, Align2, Color32, FontId, Frame, Layout, Margin, Rect, Response, RichText, Sense,
    Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};

pub fn area(ui: &mut Ui, id: &str, rect: Rect) -> Ui {
    let mut child = ui.new_child(
        UiBuilder::new()
            .id_salt(id)
            .max_rect(rect)
            .layout(Layout::top_down(Align::Min)),
    );
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    child
}

pub fn card(p: Paint, margin: i8) -> Frame {
    Frame::new()
        .inner_margin(Margin::same(margin))
        .fill(p.surface)
        .stroke(Stroke::new(1_f32, p.line))
        .corner_radius(10.)
}
pub fn title(ui: &mut Ui, p: Paint, text: impl Into<String>) {
    ui.label(RichText::new(text).font(strong(22.)).color(p.text));
}
pub fn caption(ui: &mut Ui, p: Paint, text: impl Into<String>) -> Response {
    ui.label(RichText::new(text).font(sans(12.5)).color(p.quiet))
}
pub fn label(ui: &mut Ui, p: Paint, text: impl Into<String>) -> Response {
    ui.label(RichText::new(text).font(strong(13.)).color(p.secondary))
}

pub fn cell(ui: &Ui, r: Rect, text: &str, font: FontId, c: Color32) -> bool {
    if r.width() < 1. || r.height() < 1. || !ui.is_rect_visible(r) {
        return false;
    }
    let job = egui::text::LayoutJob {
        wrap: egui::text::TextWrapping::truncate_at_width(r.width()),
        ..egui::text::LayoutJob::simple_singleline(text.to_owned(), font, c)
    };
    let g = ui.painter().layout_job(job);
    let clipped = g.elided;
    let pos = pos2(r.left(), r.center().y - g.size().y / 2.);
    ui.painter().with_clip_rect(r).galley(pos, g, c);
    clipped
}

pub fn ellipsis(ui: &mut Ui, text: &str, font: FontId, color: Color32) -> Response {
    let (rect, r) =
        ui.allocate_exact_size(vec2(ui.available_width(), font.size + 6.), Sense::hover());
    if cell(ui, rect, text, font, color) {
        r.on_hover_text(text)
    } else {
        r
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Normal,
    Quiet,
    Active,
    Primary,
    Danger,
}

pub fn action(ui: &mut Ui, p: Paint, icon: Icon, text: &str, tone: Tone) -> Response {
    let font = strong(13.);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, p.text);
    let solo = text.is_empty();
    let width = if solo { 31. } else { galley.size().x + 43. };
    let (rect, r) = ui.allocate_exact_size(vec2(width, 31.), Sense::click());
    let hover = r.hovered() || r.has_focus();
    let (bg, stroke, fg) = match tone {
        Tone::Normal => (if hover { p.hover } else { p.raised }, p.line, p.text),
        Tone::Quiet => (
            if hover { p.hover } else { Color32::TRANSPARENT },
            Color32::TRANSPARENT,
            if hover { p.text } else { p.secondary },
        ),
        Tone::Active => (
            p.tint,
            if hover {
                p.accent
            } else {
                Color32::TRANSPARENT
            },
            p.accent,
        ),
        Tone::Primary => (
            if hover {
                super::style::mix(p.accent, p.text, 0.13)
            } else {
                p.accent
            },
            Color32::TRANSPARENT,
            p.base,
        ),
        Tone::Danger => (
            if hover {
                super::style::mix(p.surface, p.rose, 0.17)
            } else {
                p.raised
            },
            p.line,
            p.rose,
        ),
    };
    let painter = ui.painter();
    painter.rect(
        rect,
        7.,
        bg,
        Stroke::new(1_f32, if r.has_focus() { p.accent } else { stroke }),
        StrokeKind::Inside,
    );
    icon::draw(
        painter,
        icon,
        pos2(rect.left() + if solo { 15.5 } else { 17. }, rect.center().y),
        17.,
        fg,
    );
    if !solo {
        painter.galley_with_override_text_color(
            pos2(rect.left() + 32., rect.center().y - galley.size().y / 2.),
            galley,
            fg,
        );
    }
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), text));
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn tool(ui: &mut Ui, p: Paint, icon: Icon, hint: &str) -> Response {
    action(ui, p, icon, "", Tone::Quiet).on_hover_text(hint)
}
pub fn switch(ui: &mut Ui, p: Paint, active: bool, text: &str) -> Response {
    let font = strong(12.5);
    let color = if active { p.accent } else { p.secondary };
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, color);
    let (r, resp) = ui.allocate_exact_size(vec2(galley.size().x + 18., 30.), Sense::click());
    if active || resp.hovered() || resp.has_focus() {
        ui.painter()
            .rect_filled(r, 6., if active { p.tint } else { p.hover });
    }
    ui.painter()
        .galley(r.center() - galley.size() / 2., galley, color);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}
pub fn field(
    ui: &mut Ui,
    p: Paint,
    id: &str,
    value: &mut String,
    hint: &str,
    width: f32,
) -> Response {
    let w = width.max(40.);
    let inner = Frame::new()
        .fill(p.base)
        .stroke(Stroke::new(1_f32, p.line))
        .corner_radius(7.)
        .inner_margin(Margin::symmetric(8, 5))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(21.);
                ui.spacing_mut().item_spacing.x = 6.;
                let (r, _) = ui.allocate_exact_size(vec2(17., 20.), Sense::hover());
                icon::draw(ui.painter(), Icon::Search, r.center(), 16., p.quiet);
                ui.add(
                    egui::TextEdit::singleline(value)
                        .align(egui::Align2::LEFT_CENTER)
                        .hint_text(hint)
                        .font(sans(14.))
                        .margin(egui::Margin::ZERO)
                        .id_salt(id)
                        .frame(egui::Frame::NONE)
                        .desired_width((w - 43.).max(10.))
                        .char_limit(4096),
                )
            })
            .inner
        });
    let response = inner.inner;
    if response.has_focus() {
        ui.painter().rect_stroke(
            inner.response.rect,
            7.,
            Stroke::new(1_f32, p.accent),
            StrokeKind::Inside,
        );
    }
    response
}
pub fn pill(ui: &mut Ui, p: Paint, text: &str, c: Color32) {
    let font = strong(12.);
    let w = ui
        .painter()
        .layout_no_wrap(text.to_string(), font.clone(), c)
        .size()
        .x
        + 16.;
    let (r, _) = ui.allocate_exact_size(vec2(w, 22.), Sense::hover());
    ui.painter()
        .rect_filled(r, 6., super::style::mix(p.surface, c, 0.12));
    ui.painter()
        .text(r.center(), Align2::CENTER_CENTER, text, font, c);
}
pub fn row(ui: &mut Ui, height: f32) -> (Rect, Response) {
    ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click())
}
pub fn row_fill(ui: &Ui, p: Paint, rect: Rect, r: &Response, active: bool) {
    if active || r.hovered() || r.has_focus() {
        ui.painter()
            .rect_filled(rect, 5., if active { p.tint } else { p.hover });
    }
    if active {
        ui.painter().rect_filled(
            Rect::from_center_size(
                pos2(rect.left() + 1.5, rect.center().y),
                vec2(3., rect.height() * 0.55),
            ),
            2.,
            p.accent,
        );
    }
}
pub fn empty(ui: &mut Ui, p: Paint, icon: Icon, primary: &str, body: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.25).clamp(10., 100.));
        let (r, _) = ui.allocate_exact_size(vec2(46., 46.), Sense::hover());
        ui.painter().rect_filled(r, 13., p.raised);
        icon::draw(ui.painter(), icon, r.center(), 24., p.accent);
        ui.add_space(5.);
        ui.label(RichText::new(primary).font(strong(17.)).color(p.text));
        ui.label(RichText::new(body).font(sans(13.5)).color(p.secondary));
    });
}
pub fn busy(ui: &mut Ui, p: Paint, label: &str) {
    ui.horizontal(|ui| {
        ui.add(egui::Spinner::new().size(15.).color(p.accent));
        ui.label(RichText::new(label).font(sans(13.)).color(p.secondary));
    });
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(60));
}
