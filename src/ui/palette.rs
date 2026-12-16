//! Searchable, keyboard-navigable commands. Filtering never runs a command.
use super::{
    Intent, Overlay, Page, Workbench,
    icon::{self, Icon},
    monitor::Monitor,
    style::{Paint, Theme, sans, strong},
    widgets as w,
};
use eframe::egui::{self, Align, Key, Modifiers, Rect, Ui, pos2, vec2};

#[derive(Clone, Copy)]
enum Choice {
    Page(Page),
    Monitor(Monitor),
    Theme(Theme),
}

impl Choice {
    fn label(self) -> String {
        match self {
            Self::Page(page) => format!("Open {}", page.name()),
            Self::Monitor(view) => format!("Hogwatch   /   {}", view.label()),
            Self::Theme(theme) => format!("Theme   /   {}", theme.name()),
        }
    }
    fn intent(self) -> Intent {
        match self {
            Self::Page(p) => Intent::Page(p),
            Self::Monitor(v) => Intent::Monitor(v),
            Self::Theme(t) => Intent::Theme(t),
        }
    }
    fn matches(self, query: &str) -> bool {
        let text = self.label().to_lowercase();
        query.split_whitespace().all(|word| text.contains(word))
    }

    fn row(
        self,
        ui: &mut Ui,
        p: Paint,
        full: bool,
        active: bool,
        current: Theme,
        scroll: bool,
    ) -> bool {
        let (r, resp) = w::row(ui, 34.);
        w::row_fill(ui, p, r, &resp, active);
        let center = r.left_center();
        let x = match self {
            Self::Theme(t) => {
                let swatch = t.paint();
                for (i, c) in [swatch.accent, swatch.blue, swatch.amber, swatch.rose]
                    .into_iter()
                    .enumerate()
                {
                    ui.painter()
                        .circle_filled(center + vec2(20. + 14. * i as f32, 0.), 5., c);
                }
                if current == t {
                    icon::draw(
                        ui.painter(),
                        Icon::Check,
                        r.right_center() - vec2(28., 0.),
                        17.,
                        p.accent,
                    );
                }
                82.
            }
            Self::Page(page) => {
                icon::draw(
                    ui.painter(),
                    page.icon(),
                    center + vec2(20., 0.),
                    18.,
                    p.secondary,
                );
                if let Some(index) = Page::ALL.iter().position(|v| *v == page) {
                    let text = format!("Ctrl Shift {}", index + 1);
                    let hint = Rect::from_min_max(r.right_top() - vec2(114., 0.), r.max);
                    w::cell(ui, hint, &text, sans(12.), p.quiet);
                }
                42.
            }
            Self::Monitor(_) => {
                icon::draw(
                    ui.painter(),
                    Icon::Grid,
                    center + vec2(20., 0.),
                    18.,
                    p.accent,
                );
                42.
            }
        };
        let label = match self {
            Self::Theme(t) if !full => t.name().to_owned(),
            _ => self.label(),
        };
        w::cell(
            ui,
            Rect::from_min_max(pos2(r.left() + x, r.top()), r.max),
            &label,
            strong(14.),
            p.text,
        );
        if active && scroll {
            resp.scroll_to_me(Some(Align::Center));
        }
        resp.clicked()
    }
}

impl Workbench {
    pub(super) fn overlay(&mut self, ctx: &egui::Context, p: Paint, intent: &mut Option<Intent>) {
        let Some(mode) = &self.overlay else { return };
        let full = matches!(mode, Overlay::Commands);
        let answer = egui::Modal::new("palette".into()).show(ctx, |ui| {
            let width = (ctx.content_rect().width() - 64.).clamp(290., 440.);
            ui.set_width(width);
            let (up, down, enter) = ui.input_mut(|i| {
                let mut pressed = |key| i.consume_key(Modifiers::NONE, key);
                (
                    pressed(Key::ArrowUp),
                    pressed(Key::ArrowDown),
                    pressed(Key::Enter),
                )
            });
            let changed = if full {
                let field = w::field(
                    ui,
                    p,
                    "commands",
                    &mut self.filter,
                    "Search commands, Hogwatch, themes…",
                    width,
                );
                field.request_focus();
                field.changed()
            } else {
                w::title(ui, p, "Theme");
                false
            };
            let q = self.filter.to_lowercase();
            let choices = Page::ALL
                .into_iter()
                .map(Choice::Page)
                .chain(Monitor::ALL.into_iter().map(Choice::Monitor))
                .chain(Theme::ALL.into_iter().map(Choice::Theme))
                .filter(|c| {
                    if full {
                        c.matches(&q)
                    } else {
                        matches!(c, Choice::Theme(_))
                    }
                })
                .collect::<Vec<_>>();
            if choices.is_empty() {
                w::caption(ui, p, "No matching commands");
                return;
            }
            let count = choices.len();
            let reset = std::mem::take(&mut self.reset_palette) || changed;
            if reset {
                self.highlight = if full {
                    0
                } else {
                    Theme::ALL
                        .iter()
                        .position(|t| *t == self.theme)
                        .unwrap_or(0)
                };
            }
            if up {
                self.highlight += count - 1;
            }
            if down {
                self.highlight += 1;
            }
            self.highlight %= count;
            let height = (ctx.content_rect().height() - 152.).clamp(150., 540.);
            ui.spacing_mut().item_spacing.y = 3.;
            egui::ScrollArea::vertical()
                .id_salt("palette-list")
                .max_height(height)
                .show(ui, |ui| {
                    for (i, &choice) in choices.iter().enumerate() {
                        let active = i == self.highlight;
                        let click =
                            choice.row(ui, p, full, active, self.theme, reset || up || down);
                        if click || (active && enter) {
                            *intent = Some(choice.intent());
                        }
                    }
                });
            if full {
                w::caption(ui, p, "↑ ↓ Select      Enter Open      Esc Close");
            }
        });
        if answer.should_close() || intent.is_some() {
            self.overlay = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn command_search_matches_words_in_any_order() {
        assert!(Choice::Monitor(Monitor::Room).matches("room hog"));
        assert!(Choice::Monitor(Monitor::Agents).matches("agent"));
        assert!(!Choice::Page(Page::Apps).matches("room"));
    }
}
