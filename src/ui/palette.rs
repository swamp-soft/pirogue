//! Searchable, keyboard-navigable commands. Filtering never runs a command.
use super::{
    Intent, Overlay, Page,
    icon::{self, Icon},
    monitor::Monitor,
    style::{Paint, Theme, sans, strong},
    widgets as w,
};
use eframe::egui::{self, Align, Key, Modifiers, Rect, Ui, pos2, vec2};

const ROW: f32 = 34.;
const GAP: f32 = 3.;

#[derive(Clone, Copy)]
enum Choice {
    Page(Page),
    Monitor(Monitor),
    Theme(Theme),
    /// Toggle theme colours for colours that apps choose. Holds the current state.
    TerminalColors(bool),
    /// Restart this executable without stopping any terminal program.
    #[cfg(windows)]
    Restart,
    /// The same, into a build the user names.
    #[cfg(windows)]
    RestartBuild,
}

#[cfg(windows)]
const RESTARTS: [Choice; 2] = [Choice::Restart, Choice::RestartBuild];
#[cfg(not(windows))]
const RESTARTS: [Choice; 0] = [];

impl Choice {
    fn label(self) -> String {
        match self {
            Self::Page(page) => format!("Open {}", page.name()),
            Self::Monitor(view) => format!("Hogwatch   /   {}", view.label()),
            Self::Theme(theme) => format!("Theme   /   {}", theme.name()),
            Self::TerminalColors(_) => "Terminal   /   Use theme colours in every app".into(),
            #[cfg(windows)]
            Self::Restart => "Restart Pirogue   /   keep sessions".into(),
            #[cfg(windows)]
            Self::RestartBuild => "Restart Pirogue   /   another build…".into(),
        }
    }
    fn intent(self) -> Intent {
        match self {
            Self::Page(p) => Intent::Page(p),
            Self::Monitor(v) => Intent::Monitor(v),
            Self::Theme(t) => Intent::Theme(t),
            Self::TerminalColors(on) => Intent::TerminalColors(!on),
            #[cfg(windows)]
            Self::Restart => Intent::Restart(None),
            #[cfg(windows)]
            Self::RestartBuild => Intent::Overlay(Overlay::Build),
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
        let (r, resp) = w::row(ui, ROW);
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
            Self::TerminalColors(on) => {
                icon::draw(
                    ui.painter(),
                    Icon::Terminal,
                    center + vec2(20., 0.),
                    18.,
                    p.secondary,
                );
                let hint = Rect::from_min_max(r.right_top() - vec2(58., 0.), r.max);
                w::cell(
                    ui,
                    hint,
                    if on { "On" } else { "Off" },
                    sans(12.),
                    if on { p.accent } else { p.quiet },
                );
                42.
            }
            #[cfg(windows)]
            Self::Restart | Self::RestartBuild => {
                icon::draw(
                    ui.painter(),
                    Icon::Reload,
                    center + vec2(20., 0.),
                    18.,
                    p.secondary,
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

pub(super) struct Palette {
    mode: Overlay,
    filter: String,
    highlight: usize,
    reset: bool,
}

impl Palette {
    pub(super) fn new(mode: Overlay) -> Self {
        Self {
            mode,
            filter: String::new(),
            highlight: 0,
            reset: true,
        }
    }

    /// Return true when the host should close this overlay.
    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        theme: Theme,
        themed: bool,
        intent: &mut Option<Intent>,
    ) -> bool {
        #[cfg(windows)]
        if matches!(self.mode, Overlay::Build) {
            return self.build(ctx, theme, intent);
        }
        let full = matches!(self.mode, Overlay::Commands);
        let p = theme.paint();
        let id = egui::Id::unique(("palette", full));
        let area = egui::Modal::default_area(id).fade_in(false);
        let answer = egui::Modal::new(id).area(area).show(ctx, |ui| {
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
                .chain(Theme::all().map(Choice::Theme))
                .chain(std::iter::once(Choice::TerminalColors(themed)))
                .chain(RESTARTS)
                .filter(|c| {
                    if full {
                        c.matches(&q)
                    } else {
                        matches!(c, Choice::Theme(_))
                    }
                })
                .collect::<Vec<_>>();
            // A centred modal is measured against its previous frame. A
            // max height alone grows the list by one footer per frame.
            // Reserve whole rows from the viewport, even while filtering.
            let max_rows = if full {
                Page::ALL.len() + Monitor::ALL.len() + Theme::all().len() + 1 + RESTARTS.len()
            } else {
                Theme::all().len()
            };
            let headroom = if full { 152. } else { 108. };
            let visible = ((ctx.content_rect().height() - headroom + GAP) / (ROW + GAP))
                .floor()
                .clamp(1., max_rows as f32);
            let height = visible * (ROW + GAP) - GAP;
            let count = choices.len();
            let reset = std::mem::take(&mut self.reset) || changed;
            if reset {
                self.highlight = if full {
                    0
                } else {
                    Theme::all().position(|t| t == theme).unwrap_or(0)
                };
            }
            if up && count > 0 {
                self.highlight += count - 1;
            }
            if down {
                self.highlight += 1;
            }
            self.highlight %= count.max(1);
            ui.spacing_mut().item_spacing.y = GAP;
            let mut list = egui::ScrollArea::vertical()
                .id_salt(("palette-list", full))
                .min_scrolled_height(height)
                .max_height(height)
                .auto_shrink([false, false])
                .animated(false);
            if reset {
                list = list.vertical_scroll_offset(0.);
            }
            list.show(ui, |ui| {
                if choices.is_empty() {
                    w::caption(ui, p, "No matching commands");
                }
                for (i, &choice) in choices.iter().enumerate() {
                    let active = i == self.highlight;
                    let click =
                        choice.row(ui, p, full, active, theme, up || down || (reset && !full));
                    if click || (active && enter) {
                        *intent = Some(choice.intent());
                    }
                }
            });
            if full {
                let footer = w::caption(ui, p, "↑ ↓ Select      Enter Open      Esc Close");
                if count > visible as usize {
                    ui.painter().text(
                        pos2(ui.max_rect().right() - 4., footer.rect.center().y),
                        egui::Align2::RIGHT_CENTER,
                        format!("{} of {count}", self.highlight + 1),
                        sans(12.5),
                        p.secondary,
                    );
                }
            }
        });
        answer.should_close() || intent.is_some()
    }

    /// Ask which build to restart into. The path is checked when staging.
    #[cfg(windows)]
    fn build(&mut self, ctx: &egui::Context, theme: Theme, intent: &mut Option<Intent>) -> bool {
        let p = theme.paint();
        let id = egui::Id::unique("palette-build");
        let area = egui::Modal::default_area(id).fade_in(false);
        let answer = egui::Modal::new(id)
            .area(area)
            .frame(w::card(p, 20))
            .show(ctx, |ui| {
                let width = (ctx.content_rect().width() - 96.).clamp(260., 480.);
                ui.set_width(width);
                w::title(ui, p, "Restart into another build");
                ui.add_space(2.);
                w::caption(
                    ui,
                    p,
                    "Choose a folder with pirogue.exe and piro.exe from one build. \
                 Pirogue copies them to its local folder and hands every live \
                 session to the copy. If it cannot start, your sessions stay here.",
                );
                ui.add_space(10.);
                let enter = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
                w::field(
                    ui,
                    p,
                    "build",
                    &mut self.filter,
                    "Folder or pirogue.exe",
                    width,
                )
                .request_focus();
                ui.add_space(10.);
                let path = self.filter.trim().trim_matches('"');
                let go = ui
                    .horizontal(|ui| {
                        ui.add_enabled_ui(!path.is_empty(), |ui| {
                            w::action(ui, p, Icon::Reload, "Restart", w::Tone::Primary).clicked()
                        })
                        .inner
                    })
                    .inner;
                if (go || enter) && !path.is_empty() {
                    *intent = Some(Intent::Restart(Some(path.into())));
                }
                ui.add_space(6.);
                w::caption(ui, p, "Enter Restart      Esc Cancel");
            });
        answer.should_close() || intent.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn frame(
        ctx: &egui::Context,
        palette: &mut Palette,
        size: egui::Vec2,
        step: u32,
        events: Vec<egui::Event>,
    ) -> (egui::FullOutput, Option<Intent>) {
        let mut intent = None;
        let output = crate::ui::style::headless(
            ctx,
            egui::RawInput {
                time: Some(f64::from(step) / 60.),
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                events,
                ..Default::default()
            },
            |ui| {
                palette.show(ui.ctx(), Theme::BAYOU, false, &mut intent);
            },
        );
        (output, intent)
    }

    fn position(frame: &egui::FullOutput, label: &str) -> egui::Pos2 {
        frame
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.pos + t.galley.size() / 2.)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("Missing painted row {label}"))
    }

    fn context() -> egui::Context {
        let ctx = egui::Context::default();
        crate::ui::style::fonts(&ctx);
        Theme::BAYOU.apply(&ctx);
        ctx
    }

    #[cfg(windows)]
    #[test]
    fn restart_commands_are_found_and_the_build_prompt_needs_a_path() {
        let ctx = context();
        let size = vec2(560., 420.);
        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let mut palette = Palette::new(Overlay::Commands);
        palette.filter = "restart".into();
        for step in 0..3 {
            frame(&ctx, &mut palette, size, step, vec![]);
        }
        let (shown, _) = frame(&ctx, &mut palette, size, 3, vec![]);
        position(&shown, "Restart Pirogue   /   keep sessions");
        position(&shown, "Restart Pirogue   /   another build…");
        let (_, chosen) = frame(&ctx, &mut palette, size, 4, vec![key(Key::Enter)]);
        assert!(matches!(chosen, Some(Intent::Restart(None))));

        let mut prompt = Palette::new(Overlay::Build);
        for step in 5..8 {
            frame(&ctx, &mut prompt, size, step, vec![]);
        }
        let (_, none) = frame(&ctx, &mut prompt, size, 8, vec![key(Key::Enter)]);
        assert!(none.is_none(), "an empty path starts nothing");
        let typed = egui::Event::Text("\"C:\\builds\\next\" ".into());
        frame(&ctx, &mut prompt, size, 9, vec![typed]);
        let (_, go) = frame(&ctx, &mut prompt, size, 10, vec![key(Key::Enter)]);
        match go {
            Some(Intent::Restart(Some(path))) => {
                assert_eq!(path, std::path::Path::new("C:\\builds\\next"));
            }
            _ => panic!("Enter should restart into the typed build"),
        }
    }

    #[test]
    fn early_click_opens_the_same_row_as_a_settled_click() {
        use egui::{Event, PointerButton};
        for size in [vec2(1360., 850.), vec2(560., 420.)] {
            let ctx = context();
            let mut palette = Palette::new(Overlay::Commands);
            let mut rows = Vec::new();
            for step in 0..=54 {
                let (out, _) = frame(&ctx, &mut palette, size, step, vec![]);
                if step >= 2 {
                    rows.push(position(&out, "Open Storage"));
                }
            }
            let settled = *rows.last().unwrap();
            for (step, row) in rows.iter().enumerate() {
                assert!(
                    (row.y - settled.y).abs() <= 0.5,
                    "frame {} at {size:?}: {row:?} vs {settled:?}",
                    step + 2
                );
            }

            let ctx = context();
            let mut palette = Palette::new(Overlay::Commands);
            for step in 0..6 {
                frame(&ctx, &mut palette, size, step, vec![]);
            }
            let button = |pressed| Event::PointerButton {
                pos: settled,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            frame(
                &ctx,
                &mut palette,
                size,
                6,
                vec![Event::PointerMoved(settled), button(true)],
            );
            let (_, intent) = frame(&ctx, &mut palette, size, 7, vec![button(false)]);
            assert!(matches!(intent, Some(Intent::Page(Page::Storage))));
        }
    }

    #[test]
    fn filtering_and_reopening_do_not_move_the_command_field_or_leave_a_stale_selection() {
        let ctx = context();
        let size = vec2(560., 420.);
        let mut palette = Palette::new(Overlay::Commands);
        for step in 0..3 {
            frame(&ctx, &mut palette, size, step, vec![]);
        }
        let (all, _) = frame(&ctx, &mut palette, size, 3, vec![]);
        let top = position(&all, "Open Terminal").y;
        let footer = "↑ ↓ Select      Enter Open      Esc Close";
        let y = position(&all, footer).y;
        let (none, action) = frame(
            &ctx,
            &mut palette,
            size,
            4,
            vec![egui::Event::Text("zzzz".into())],
        );
        assert!(action.is_none());
        assert_eq!(position(&none, footer).y, y);
        position(&none, "No matching commands");

        let mut palette = Palette::new(Overlay::Commands);
        palette.filter = "storage".into();
        let (filtered, _) = frame(&ctx, &mut palette, size, 5, vec![]);
        assert_eq!(position(&filtered, "Open Storage").y, top);
        assert_eq!(position(&filtered, footer).y, y);
        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let (_, selected) = frame(&ctx, &mut palette, size, 6, vec![key(Key::Enter)]);
        assert!(matches!(selected, Some(Intent::Page(Page::Storage))));
    }

    #[test]
    fn command_search_matches_words_in_any_order() {
        assert!(Choice::Monitor(Monitor::Room).matches("room hog"));
        assert!(Choice::Monitor(Monitor::Agents).matches("agent"));
        assert!(!Choice::Page(Page::Apps).matches("room"));
    }
}
