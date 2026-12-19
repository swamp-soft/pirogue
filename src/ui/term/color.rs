//! Tab identity belongs to the operator. Never take a title or color from OSC.
use super::{Icon, Paint, Tab, Tone, w};
use crate::ui::style::{mix, mono, rgb, strong};
use eframe::egui::{self, Color32, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use pirogue::{
    files::unsafe_char,
    lanes::{hex, parse_color},
};

const PRESETS: [(&str, u32); 16] = [
    ("Crawfish", 0xe64950),
    ("Tangerine", 0xff872e),
    ("Honey", 0xffc044),
    ("Cane", 0xb1d950),
    ("Cypress", 0x39bd72),
    ("Lagoon", 0x16c3ae),
    ("Gulf", 0x3cb9ee),
    ("Indigo", 0x507bff),
    ("Iris", 0x8b65f2),
    ("Lilac", 0xc389ff),
    ("Azalea", 0xee4caf),
    ("Rose", 0xff91a5),
    ("Copper", 0xc48457),
    ("Driftwood", 0x998e80),
    ("Slate", 0x647c95),
    ("Fog", 0xcbdae6),
];

pub fn color([r, g, b]: [u8; 3]) -> Color32 {
    Color32::from_rgb(r, g, b)
}

fn ink(c: Color32) -> Color32 {
    let f = |channel: u8| {
        let s = f32::from(channel) / 255.;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    if 0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b()) > 0.179 {
        Color32::BLACK
    } else {
        Color32::WHITE
    }
}

/// Exact user color at the leading edge. The tinted body and the selected
/// underline remain legible with either black or white as the chosen color.
pub fn paint(
    ui: &Ui,
    p: Paint,
    rect: Rect,
    tint: Option<[u8; 3]>,
    active: bool,
    hover: bool,
) -> Color32 {
    let painter = ui.painter();
    let mut foreground = if active { p.text } else { p.secondary };
    if let Some(value) = tint {
        let c = color(value);
        let fill = mix(
            if active { p.raised } else { p.surface },
            c,
            if active {
                0.40
            } else if hover {
                0.28
            } else {
                0.17
            },
        );
        painter.rect_filled(rect, 6., fill);
        let bar = Rect::from_min_max(
            pos2(rect.left() + 1., rect.top() + 4.),
            pos2(rect.left() + 5., rect.bottom() - 4.),
        );
        painter.rect_filled(bar, 2., c);
        painter.rect_stroke(
            bar,
            2.,
            Stroke::new(0.6_f32, ink(c).gamma_multiply(0.45)),
            StrokeKind::Outside,
        );
        foreground = ink(fill);
    } else if active || hover {
        painter.rect_filled(rect, 6., if active { p.raised } else { p.surface });
    }
    if active {
        painter.hline(
            (rect.left() + 10.)..=(rect.right() - 10.),
            rect.bottom() - 1.,
            Stroke::new(2_f32, if tint.is_some() { foreground } else { p.accent }),
        );
    }
    foreground
}

pub fn swatches(ui: &mut Ui, p: Paint, value: &mut String) {
    let selected = parse_color(value).ok().map(color);
    for row in PRESETS.as_chunks::<8>().0 {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.;
            for &(name, hex_value) in row {
                let c = rgb(hex_value);
                let (r, hit) = ui.allocate_exact_size(vec2(28., 28.), Sense::click());
                let picked = selected == Some(c);
                ui.painter().rect_filled(r.shrink(2.), 6., c);
                if picked || hit.hovered() || hit.has_focus() {
                    ui.painter().rect_stroke(
                        r,
                        7.,
                        Stroke::new(1.5_f32, p.text),
                        StrokeKind::Inside,
                    );
                }
                if picked {
                    crate::ui::icon::draw(ui.painter(), Icon::Check, r.center(), 16., ink(c));
                }
                let code = hex([c.r(), c.g(), c.b()]);
                if hit.clicked() {
                    *value = code.clone();
                }
                hit.widget_info(|| {
                    egui::WidgetInfo::selected(egui::Role::Button, true, picked, name)
                });
                hit.on_hover_text(format!("{name}   {code}"));
            }
        });
    }
    ui.horizontal(|ui| {
        let preview = selected.unwrap_or(p.surface);
        let r = ui.allocate_exact_size(vec2(27., 27.), Sense::hover()).0;
        ui.painter().rect_filled(r, 6., preview);
        ui.painter()
            .rect_stroke(r, 6., Stroke::new(1_f32, p.quiet), StrokeKind::Inside);
        let input = ui.add(
            egui::TextEdit::singleline(value)
                .align(egui::Align2::LEFT_CENTER)
                .id_salt("custom-color")
                .font(mono(14.))
                .desired_width(108.)
                .char_limit(7)
                .hint_text("#RRGGBB"),
        );
        input.on_hover_text("Custom color in hexadecimal");
        if ui
            .button("Reset")
            .on_hover_text("Use the theme color")
            .clicked()
        {
            value.clear();
        }
    });
}

pub struct Editor {
    pub id: u64,
    name: String,
    value: String,
    bound: bool,
}

pub enum Action {
    Apply(String, Option<[u8; 3]>),
    Move(Option<egui::ViewportId>),
    Cancel,
}

impl Editor {
    pub fn new(t: &Tab, bound: bool) -> Self {
        Self {
            id: t.id,
            name: t.name.clone(),
            value: t.color.map(hex).unwrap_or_default(),
            bound,
        }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        p: Paint,
        windows: &[(egui::ViewportId, String)],
    ) -> Option<Action> {
        let id = egui::Id::unique(("customize-tab", ctx.viewport_id(), self.id));
        let mut result = None;
        let modal = egui::Modal::new(id)
            .area(egui::Modal::default_area(id).fade_in(false))
            .show(ctx, |ui| {
                ui.set_width(330.);
                ui.spacing_mut().item_spacing.y = 6.;
                let choice = parse_color(&self.value).ok();
                let valid = self.value.is_empty() || choice.is_some();
                let title = self.name.trim();
                let ok = valid
                    && !title.is_empty()
                    && !title.chars().any(unsafe_char)
                    && title.chars().count() <= 64;
                ui.horizontal(|ui| {
                    w::title(ui, p, "Edit tab");
                    if self.bound {
                        w::pill(ui, p, "Saved lane", p.blue);
                    }
                });
                let rect = ui
                    .allocate_exact_size(vec2(ui.available_width(), 32.), Sense::hover())
                    .0;
                let fg = paint(ui, p, rect, choice, true, false);
                w::cell(ui, rect.shrink2(vec2(14., 0.)), title, strong(13.), fg);
                ui.add(
                    egui::TextEdit::singleline(&mut self.name)
                        .align(egui::Align2::LEFT_CENTER)
                        .hint_text("Tab name")
                        .id_salt("tab-label")
                        .char_limit(64)
                        .desired_width(f32::INFINITY),
                );
                w::caption(ui, p, "Tab color");
                swatches(ui, p, &mut self.value);
                if !valid {
                    ui.colored_label(p.rose, "Enter six hex digits or reset the color.");
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if w::action(ui, p, Icon::Close, "Cancel", Tone::Quiet).clicked() {
                        result = Some(Action::Cancel);
                    }
                    // The browser demo has one window to keep a tab in.
                    if !cfg!(target_arch = "wasm32") {
                        ui.menu_button("Move tab", |ui| {
                            if ui.button("New window").clicked() {
                                result = Some(Action::Move(None));
                                ui.close();
                            }
                            if !windows.is_empty() {
                                ui.separator();
                            }
                            for (to, title) in windows {
                                if ui.button(title).clicked() {
                                    result = Some(Action::Move(Some(*to)));
                                    ui.close();
                                }
                            }
                        });
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled_ui(ok, |ui| {
                                w::action(ui, p, Icon::Check, "Apply", Tone::Primary)
                            })
                            .inner
                            .clicked()
                            || (ok
                                && ui.input_mut(|i| {
                                    i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                                }))
                        {
                            result = Some(Action::Apply(self.name.trim().to_owned(), choice));
                        }
                    });
                });
            });
        if result.is_none() && modal.should_close() {
            Some(Action::Cancel)
        } else {
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extreme_colors_and_preset_inks_stay_distinct() {
        assert_eq!(ink(Color32::WHITE), Color32::BLACK);
        assert_eq!(ink(Color32::BLACK), Color32::WHITE);
        for (_, n) in PRESETS {
            let c = rgb(n);
            assert_ne!(c, ink(c));
            assert_eq!(color(parse_color(&format!("{n:06x}")).unwrap()), c);
        }
    }
}
