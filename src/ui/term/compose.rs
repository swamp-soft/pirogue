//! A native editor for text on its way to a program: real selection, undo
//! and several lines for any shell or agent, which a terminal cannot offer
//! inside another program's prompt. The text goes in through the paste path
//! and never presses Enter. Closing keeps the draft for the tab.
use super::{Paint, Tab, Tabs, mono};
use crate::ui::{icon::Icon, widgets as w, widgets::Tone};
use alacritty_terminal::term::TermMode;
use eframe::egui::{self, Key, Modifiers};
use pirogue::terminal::input::{self, Checked};

const SEND_HINT: &str = if cfg!(target_os = "macos") {
    "⌘Enter Insert      Esc Close and keep the draft"
} else {
    "Ctrl+Enter Insert      Esc Close and keep the draft"
};

/// Take a fresh Ctrl+Enter (Cmd+Enter on a Mac) with no other modifier.
/// Other Enter presses with Ctrl or Cmd held are dropped too, so neither the
/// auto-repeat of the Ctrl+Shift+Enter that opened the editor nor a stray
/// combination inserts the draft or adds a line break to it.
fn take_insert(input: &mut egui::InputState) -> bool {
    let mut insert = false;
    input.events.retain(|e| match e {
        egui::Event::Key {
            key: Key::Enter,
            pressed,
            repeat,
            modifiers,
            ..
        } if modifiers.command => {
            insert |= *pressed && !*repeat && modifiers.matches_exact(Modifiers::COMMAND);
            false
        }
        _ => true,
    });
    insert
}

/// egui lays out a changed draft again on every keystroke, and a long line
/// costs most: 64 Ki characters on one line take about 14 ms in a release
/// build, a million about 400 ms. The editor holds typed text, not bulk data.
/// Larger text belongs in a paste.
const LIMIT: usize = 1 << 16;

#[derive(Default)]
pub(super) struct Composer {
    pub(super) text: String,
    pub(super) open: bool,
    focus: bool,
    error: Option<String>,
    /// The key that closed the editor, while it may still be held.
    held: Option<Key>,
}

impl Composer {
    /// A closed composer holding a draft carried over by a restart.
    #[cfg(windows)]
    pub(super) fn draft(text: String) -> Self {
        Self {
            // The previous Pirogue held no more than the editor's limit.
            text: text.chars().take(LIMIT).collect(),
            ..Self::default()
        }
    }

    /// Open the editor. Text taken from the terminal selection joins the
    /// draft on a new line, so an unsent draft is never replaced. Returns
    /// whether the selection joined the draft.
    pub(super) fn open(&mut self, selection: Option<String>) -> bool {
        self.error = None;
        self.open = true;
        self.focus = true;
        let Some(s) = selection else {
            return false;
        };
        // The editor takes up to LIMIT characters, counting the line break
        // that joins the selection to the draft.
        let join = !self.text.is_empty() && !self.text.ends_with('\n');
        if self.text.chars().count() + usize::from(join) + s.chars().count() > LIMIT {
            self.error = Some(
                "The highlighted text does not fit in the draft. Copy and paste it instead.".into(),
            );
            return false;
        }
        if join {
            self.text.push('\n');
        }
        self.text.push_str(&s);
        true
    }

    /// Whether this is the auto-repeat of the key that closed the editor. It
    /// belongs to that gesture and must not reach the program: a held
    /// Ctrl+Enter would otherwise run the line it just inserted. A release or
    /// a fresh press ends the hold.
    pub(super) fn holds(&mut self, event: &egui::Event) -> bool {
        let egui::Event::Key {
            key,
            pressed,
            repeat,
            ..
        } = event
        else {
            return false;
        };
        if self.held != Some(*key) {
            return false;
        }
        if !(*pressed && *repeat) {
            self.held = None;
        }
        self.held.is_some()
    }

    /// Draw the editor. Returns the checked text when the user inserts it.
    /// Once the program has `ended`, nothing can be inserted and the draft
    /// stays until the user copies or closes it.
    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        p: Paint,
        (tab, target): (u64, &str),
        (mode, ended): (TermMode, bool),
    ) -> Option<Checked> {
        // Before the editor sees the key, which would add a line break.
        let send = ctx.input_mut(take_insert) && !ended;
        let mut insert = false;
        let mut close = false;
        let id = egui::Id::unique(("compose", ctx.viewport_id(), tab));
        let res = egui::Modal::new(id)
            .area(egui::Modal::default_area(id).fade_in(false))
            .frame(w::card(p, 20))
            .show(ctx, |ui| {
                let width = (ctx.content_rect().width() - 96.).clamp(260., 640.);
                ui.set_width(width);
                w::title(ui, p, "Compose");
                w::caption(
                    ui,
                    p,
                    format!(
                        "Edit freely, then insert into {target}. Nothing runs until you press Enter there."
                    ),
                );
                ui.add_space(6.);
                let rows = ((ctx.content_rect().height() - 300.) / 19.).clamp(3., 14.) as usize;
                let editor = egui::ScrollArea::vertical()
                    .max_height(rows as f32 * 19. + 12.)
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.text)
                                .id_salt("compose-text")
                                .font(mono(14.))
                                .desired_width(width)
                                .desired_rows(rows)
                                .char_limit(LIMIT)
                                .lock_focus(true),
                        )
                    })
                    .inner;
                if std::mem::take(&mut self.focus) {
                    editor.request_focus();
                }
                if ended {
                    ui.colored_label(
                        p.rose,
                        "The program has ended. Copy the draft to keep it.",
                    );
                } else if self.text.contains(['\n', '\r'])
                    && !mode.contains(TermMode::BRACKETED_PASTE)
                {
                    ui.colored_label(
                        p.amber,
                        "This program reads each line break as Enter. Each line can run as a command.",
                    );
                }
                if let Some(e) = &self.error {
                    ui.colored_label(p.rose, e);
                }
                ui.add_space(4.);
                ui.horizontal(|ui| {
                    close = w::action(ui, p, Icon::Close, "Close", Tone::Normal).clicked();
                    insert = ui
                        .add_enabled_ui(!self.text.is_empty() && !ended, |ui| {
                            w::action(ui, p, Icon::Paste, "Insert", Tone::Primary).clicked()
                        })
                        .inner;
                });
                w::caption(ui, p, SEND_HINT);
            });
        if (insert || send) && !self.text.is_empty() && !ended {
            match input::prepare_paste(&self.text) {
                Ok(checked) => {
                    self.open = false;
                    self.text.clear();
                    self.error = None;
                    self.held = send.then_some(Key::Enter);
                    return Some(checked);
                }
                // Keep the draft open so nothing typed is lost.
                Err(e) => self.error = Some(e.to_string()),
            }
        } else if close || res.should_close() {
            self.open = false;
            self.held = ctx
                .input(|i| i.key_down(Key::Escape))
                .then_some(Key::Escape);
        }
        None
    }
}

impl Tab {
    pub(super) fn compose(&mut self) {
        // An ended program takes no input, but its unsent draft can be copied.
        if self.term.exited() && self.composer.text.is_empty() {
            return;
        }
        if self.monitor.is_some() {
            self.error =
                Some("Use a shell tab to compose. Hogwatch treats keys as commands.".into());
            return;
        }
        // The highlighted text moves into the draft. Text too long to edit
        // stays highlighted for a copy. A selection that a redraw hid is not
        // highlighted, so it does not join the draft.
        let shown = self.term.display.selection.is_some();
        if self
            .composer
            .open(shown.then(|| self.term.copy()).flatten())
        {
            self.term.copy_and_clear(true);
        }
    }
}

impl Tabs {
    pub(super) fn compose_active(&mut self) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == self.active) {
            tab.compose();
        }
    }

    /// Show the open composer and insert what it returns.
    pub(super) fn show_composer(&mut self, ctx: &egui::Context, p: Paint) {
        if self.closing.is_some() {
            return;
        }
        let Some(tab) = self.tabs.iter_mut().find(|t| t.composer.open) else {
            return;
        };
        let target = pirogue::files::clean(&tab.name);
        let state = (tab.term.display.mode, tab.term.exited());
        if let Some(text) = tab.composer.show(ctx, p, (tab.id, &target), state) {
            // The composer is the review. Send what was written as written.
            tab.clipboard.typing();
            tab.send_paste(text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::style::Theme;

    fn frame(
        ctx: &egui::Context,
        c: &mut Composer,
        step: u32,
        events: Vec<egui::Event>,
    ) -> Option<String> {
        show(ctx, c, step, events, false)
    }

    fn show(
        ctx: &egui::Context,
        c: &mut Composer,
        step: u32,
        events: Vec<egui::Event>,
        ended: bool,
    ) -> Option<String> {
        let mut out = None;
        crate::ui::style::headless(
            ctx,
            egui::RawInput {
                time: Some(f64::from(step) / 60.),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900., 600.),
                )),
                events,
                ..Default::default()
            },
            |ui| {
                out = c.show(
                    ui.ctx(),
                    Theme::BAYOU.paint(),
                    (1, "1  Piro"),
                    (TermMode::empty(), ended),
                )
            },
        );
        out.map(|checked| checked.text().to_owned())
    }

    fn key(key: Key, modifiers: Modifiers, pressed: bool) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            // egui works out repeats from the keys it saw go down.
            repeat: false,
            modifiers,
        }
    }

    /// A press and release in one frame.
    fn tap(k: Key, modifiers: Modifiers) -> Vec<egui::Event> {
        vec![key(k, modifiers, true), key(k, modifiers, false)]
    }

    /// Ctrl, or Cmd on a Mac, as the platform reports it.
    fn command(shift: bool) -> Modifiers {
        Modifiers {
            ctrl: !cfg!(target_os = "macos"),
            mac_cmd: cfg!(target_os = "macos"),
            command: true,
            shift,
            ..Modifiers::NONE
        }
    }

    /// Ctrl+Enter, or Cmd+Enter on a Mac.
    fn insert_key() -> Vec<egui::Event> {
        tap(Key::Enter, command(false))
    }

    #[test]
    fn the_closing_key_is_remembered_while_it_may_repeat() {
        let ctx = egui::Context::default();
        crate::ui::style::fonts(&ctx);
        let mut c = Composer::default();
        c.open(Some("echo".into()));
        frame(&ctx, &mut c, 0, vec![]);
        // Held: pressed, not yet released.
        let sent = frame(&ctx, &mut c, 1, vec![key(Key::Enter, command(false), true)]);
        assert_eq!(sent.as_deref(), Some("echo"));
        assert_eq!(c.held, Some(Key::Enter));
        c.open(Some("draft".into()));
        frame(
            &ctx,
            &mut c,
            2,
            vec![key(Key::Enter, command(false), false)],
        );
        frame(&ctx, &mut c, 3, vec![]);
        frame(
            &ctx,
            &mut c,
            4,
            vec![key(Key::Escape, Modifiers::NONE, true)],
        );
        assert!(!c.open);
        assert_eq!(c.held, Some(Key::Escape));
    }

    #[test]
    fn edits_join_the_selection_insert_on_ctrl_enter_and_survive_escape() {
        let ctx = egui::Context::default();
        crate::ui::style::fonts(&ctx);
        let mut c = Composer::default();
        c.open(Some("first".into()));
        for step in 0..3 {
            assert!(frame(&ctx, &mut c, step, vec![]).is_none());
        }
        // Enter alone adds a line; the draft survives Escape.
        frame(&ctx, &mut c, 3, tap(Key::Enter, Modifiers::NONE));
        frame(&ctx, &mut c, 4, vec![egui::Event::Text("second".into())]);
        frame(&ctx, &mut c, 5, tap(Key::Escape, Modifiers::NONE));
        assert!(!c.open);
        assert_eq!(c.text, "first\nsecond");
        // A new selection joins the draft instead of replacing it.
        c.open(Some("third".into()));
        assert_eq!(c.text, "first\nsecond\nthird");
        for step in 6..9 {
            frame(&ctx, &mut c, step, vec![]);
        }
        let sent = frame(&ctx, &mut c, 9, insert_key());
        assert_eq!(sent.as_deref(), Some("first\nsecond\nthird"));
        assert!(!c.open && c.text.is_empty());
    }

    #[test]
    fn only_a_fresh_ctrl_enter_inserts() {
        let ctx = egui::Context::default();
        crate::ui::style::fonts(&ctx);
        let mut c = Composer::default();
        c.open(Some("draft".into()));
        frame(&ctx, &mut c, 0, vec![]);
        // Ctrl+Shift+Enter opened the editor and is still held. It repeats,
        // then Shift comes up first while Enter goes on repeating as Ctrl+Enter.
        for (step, shift) in [(1, true), (2, true), (3, false), (4, false)] {
            let sent = frame(
                &ctx,
                &mut c,
                step,
                vec![key(Key::Enter, command(shift), true)],
            );
            assert!(sent.is_none(), "step {step}");
        }
        assert!(c.open);
        assert_eq!(c.text, "draft", "no line break was added");
        frame(
            &ctx,
            &mut c,
            5,
            vec![key(Key::Enter, command(false), false)],
        );
        // Ctrl+Shift+Enter pressed afresh is not Ctrl+Enter either.
        assert!(frame(&ctx, &mut c, 6, tap(Key::Enter, command(true))).is_none());
        assert_eq!(
            frame(&ctx, &mut c, 7, insert_key()).as_deref(),
            Some("draft")
        );
    }

    #[test]
    fn a_draft_outlives_its_program() {
        let ctx = egui::Context::default();
        crate::ui::style::fonts(&ctx);
        let mut c = Composer::default();
        c.open(Some("unsent".into()));
        show(&ctx, &mut c, 0, vec![], true);
        assert!(show(&ctx, &mut c, 1, insert_key(), true).is_none());
        assert!(c.open);
        assert_eq!(c.text, "unsent");
    }

    #[test]
    fn unsafe_text_stays_in_the_editor_with_a_reason() {
        let ctx = egui::Context::default();
        crate::ui::style::fonts(&ctx);
        let mut c = Composer::default();
        c.open(Some("echo \u{1b}[31m".into()));
        frame(&ctx, &mut c, 0, vec![]);
        let sent = frame(&ctx, &mut c, 1, insert_key());
        assert!(sent.is_none());
        assert!(c.open && c.error.is_some());
        assert_eq!(c.text, "echo \u{1b}[31m");
    }

    #[test]
    fn an_oversized_selection_leaves_the_draft_alone() {
        let mut c = Composer {
            text: "kept".into(),
            ..Default::default()
        };
        // "kept", a line break and the selection: one character too many.
        assert!(!c.open(Some("x".repeat(LIMIT - 4))));
        assert!(c.open);
        assert_eq!(c.text, "kept");
        assert!(c.error.is_some());
        // Exactly the editor's limit fits.
        assert!(c.open(Some("x".repeat(LIMIT - 5))));
        assert_eq!(c.text.chars().count(), LIMIT);
        let mut empty = Composer::default();
        assert!(empty.open(Some("x".repeat(LIMIT))));
    }
}
