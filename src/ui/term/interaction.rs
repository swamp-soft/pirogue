use super::Tab;
use crate::ui::shortcuts::{FROM_WINIT, held};
use alacritty_terminal::{grid::Scroll, index::Side, selection::SelectionType, term::TermMode};
use eframe::egui::{
    self, Event, ImeEvent, Key, Modifiers, PointerButton as Button, Pos2, Rect, Response, Ui, Vec2,
};
use pirogue::terminal::{Recipient, clipboard::Mode, input};
use std::time::Duration;

/// Whether a key asks for a paste. Ctrl+Shift+Insert copies.
fn pastes(key: Key, m: Modifiers) -> bool {
    match key {
        Key::Paste => true,
        Key::V => (m.ctrl || m.mac_cmd) && !m.alt,
        Key::Insert => m.shift && !m.ctrl,
        _ => false,
    }
}

#[derive(Default)]
pub(super) struct Pointer {
    selecting: bool,
    reports: [bool; 3],
    previous: Option<(usize, usize)>,
    residual: f32,
    /// Whether the frame on screen when this frame's keys arrived showed a
    /// selection. The terminal refreshes before the keys are handled, and a
    /// program can redraw the selection away in between.
    pub painted: bool,
    /// Whether the Ctrl+C now held interrupted the program. A held key repeats, also after its
    /// first press copied, or went to a dialog or another tab. Only an interrupt repeats here.
    interrupting: bool,
}

pub(super) struct Surface<'a> {
    pub rect: Rect,
    pub cell: Vec2,
    pub response: &'a Response,
    pub focused: bool,
    pub enabled: bool,
}

impl Tab {
    pub(super) fn paste(&mut self, text: &str) {
        self.cancel_paste_on_input();
        // A single line can still contain a sequence of shortcut keys.
        if self.monitor.is_some() {
            self.error =
                Some("Use a shell tab for paste. Hogwatch treats keys as commands.".into());
            return;
        }
        match input::prepare_paste(text) {
            Ok(paste) if paste.needs_review() => {
                self.review = Some(super::paste::Review::new(paste, None, true));
            }
            Ok(paste) => self.send_paste(paste),
            Err(e) => self.error = Some(e.to_string()),
        }
    }
    pub(super) fn deliver_checked_paste(
        &mut self,
        ctx: &egui::Context,
        paste: input::Checked,
        expected: Recipient,
        require_focus: bool,
        seen_focus: bool,
    ) {
        self.cancel_paste_on_input();
        // A single line can still contain a sequence of shortcut keys.
        if self.monitor.is_some() {
            self.error =
                Some("Use a shell tab for paste. Hogwatch treats keys as commands.".into());
            return;
        }
        if paste.needs_review() {
            self.review = Some(super::paste::Review::new(paste, Some(expected), seen_focus));
        } else {
            self.start_verified_send(ctx, paste, expected, require_focus);
        }
    }
    pub(super) fn send_paste(&mut self, paste: input::Checked) {
        self.term
            .type_bytes(paste.into_bytes(self.term.display.mode));
    }
    /// Type bytes the program receives as key input. A full-screen app, such as Claude Code,
    /// may answer a key press with a clipboard write. A shell prompt never can.
    fn type_keys(&mut self, bytes: Vec<u8>) {
        if self.term.display.mode.contains(TermMode::ALT_SCREEN) {
            self.clipboard.program_input();
        }
        self.term.type_bytes(bytes);
    }
    /// Ctrl+C also means interrupt, so it copies only a selection that is
    /// live or was highlighted on screen when the key arrived. Gestures that
    /// only mean copy (`hidden`) also take a selection that the program has
    /// since redrawn.
    pub(super) fn copy(&self, ctx: &egui::Context, hidden: bool) -> bool {
        match self.term.copy_and_clear(hidden) {
            Some(text) => {
                crate::ui::copy::text(ctx, text);
                true
            }
            None => false,
        }
    }
    pub(super) fn focus(&mut self, focused: bool) {
        if self.focus != focused {
            self.focus = focused;
            if self.term.display.mode.contains(TermMode::FOCUS_IN_OUT) {
                self.term
                    .input(if focused { b"\x1b[I" } else { b"\x1b[O" }.to_vec());
            }
            if !focused {
                self.pointer = Pointer::default();
                self.ime.clear();
            }
        }
    }
    /// Handle the event at `at` among the frame's `events`. A clipboard event comes directly
    /// after the key press that caused it, as `ui::shortcuts` arranges.
    fn keys(&mut self, ctx: &egui::Context, events: &[Event], at: usize) {
        if self.composer.holds(&events[at]) {
            return;
        }
        match &events[at] {
            Event::Key {
                key,
                pressed,
                repeat,
                modifiers: m,
                ..
            } => {
                let paste = pastes(*key, *m);
                // A browser reads the clipboard only for its own paste event, which follows.
                if paste && cfg!(target_arch = "wasm32") {
                    return;
                }
                let fallback =
                    (*pressed && paste && !matches!(events.get(at + 1), Some(Event::Paste(_))))
                        .then(|| crate::ui::shortcuts::take_paste_request(ctx, *key, *m))
                        .flatten();
                if FROM_WINIT && self.clipboard.key.key(*key, *m, *pressed) {
                    self.request(ctx, Mode::MissingImage);
                } else if *pressed && !(paste && *repeat) {
                    // A held paste key repeats, and its first press may still be reading.
                    self.cancel_paste_on_input();
                    if !paste {
                        self.press(ctx, *key, *m, *repeat);
                    } else if !matches!(events.get(at + 1), Some(Event::Paste(_))) {
                        // No text came with the key. Look for files or an image, keeping
                        // the clipboard sequence captured by the initial text probe if any.
                        if let Some(request) = fallback {
                            self.request_with(ctx, request);
                        } else {
                            self.request(ctx, Mode::Paste);
                        }
                    }
                }
            }
            Event::Text(s) => {
                self.cancel_paste_on_input();
                let m = held(&events[..at]);
                let mut text = Vec::with_capacity(s.len() + 1);
                if m.alt && !m.ctrl {
                    text.push(27);
                }
                text.extend_from_slice(s.as_bytes());
                self.type_keys(text);
            }
            Event::Ime(ImeEvent::Commit(s)) => {
                self.cancel_paste_on_input();
                self.ime.clear();
                self.type_keys(s.as_bytes().to_vec());
            }
            // Empty text means the composition was dismissed.
            Event::Ime(ImeEvent::Preedit { text, .. }) => self.ime.clone_from(text),
            // The key press has copied. Without one, a keyboard's own Copy key sent this.
            Event::Copy => {
                let pressed = matches!(
                    at.checked_sub(1).map(|n| &events[n]),
                    Some(Event::Key {
                        key: Key::C | Key::Insert | Key::Copy,
                        pressed: true,
                        ..
                    })
                );
                if !pressed {
                    self.cancel_paste_on_input();
                    self.copy(ctx, true);
                }
            }
            Event::Paste(s) => {
                self.clipboard.key.arrived();
                self.paste(s)
            }
            // The clipboard holds an image and no text. A worker reads it, for the program that
            // has the tab then. The event also comes for each repeat of a held key.
            Event::PasteImage(_) if FROM_WINIT => {
                let first = self.clipboard.key.arrived();
                if first {
                    self.cancel_paste_on_input();
                    self.request(ctx, Mode::MissingImage);
                }
            }
            _ => (),
        }
    }
    fn press(&mut self, ctx: &egui::Context, key: Key, m: Modifiers, repeat: bool) {
        match key {
            Key::PageUp if m.shift => self.term.scroll(Scroll::PageUp),
            Key::PageDown if m.shift => self.term.scroll(Scroll::PageDown),
            Key::Home if m.shift => self.term.scroll(Scroll::Top),
            Key::End if m.shift => self.term.scroll(Scroll::Bottom),
            Key::A if (m.ctrl && m.shift) || m.mac_cmd => self.term.select_all(),
            Key::Copy => {
                self.copy(ctx, true);
            }
            Key::Insert if m.ctrl => {
                self.copy(ctx, true);
            }
            // With Shift or Command the key only copies.
            Key::C if (m.ctrl && m.shift || m.mac_cmd) && !m.alt => {
                self.copy(ctx, true);
            }
            // On a Mac, Ctrl+C only interrupts.
            Key::C if m.ctrl && !m.alt && !ctx.os().is_mac() => {
                if repeat && !self.pointer.interrupting {
                    return;
                }
                self.pointer.interrupting = !self.copy(ctx, self.pointer.painted);
                if self.pointer.interrupting {
                    self.type_keys(vec![3]);
                }
            }
            Key::I if (m.ctrl || m.mac_cmd) && m.shift && !m.alt => self.request(ctx, Mode::Image),
            _ => {
                if let Some(k) = input::key(key, m, self.term.display.mode) {
                    self.type_keys(k)
                }
            }
        }
    }
    fn select_cell(&self, row: usize, col: usize, edge: Side, begin: Option<SelectionType>) {
        let (col, edge) = super::script::point(&self.term.display, row, col, edge);
        self.term.select(row, col, edge, begin);
    }

    pub(super) fn interact(&mut self, ui: &Ui, s: Surface<'_>) {
        let mode = self.term.display.mode;
        let hovered = s.response.contains_pointer();
        let m = ui.input(|i| i.modifiers);
        let mouse = mode.intersects(TermMode::MOUSE_MODE) && !m.shift;
        if hovered && !mouse {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }
        let cols = self.term.display.lines.first().map_or(2, Vec::len);
        let rows = self.term.display.lines.len().max(1);
        let cell = |pt: Pos2| {
            let x = ((pt.x - s.rect.left()) / s.cell.x).clamp(0., cols as f32 - 0.01);
            let y = ((pt.y - s.rect.top()) / s.cell.y).clamp(0., rows as f32 - 0.01);
            (
                x as usize,
                y as usize,
                if x.fract() < 0.5 {
                    Side::Left
                } else {
                    Side::Right
                },
            )
        };
        if !s.enabled {
            // A dialog covers the tab: no underline or tooltip from before it opened.
            self.links.clear();
            return;
        }
        let over = ui
            .input(|i| i.pointer.hover_pos())
            .filter(|_| hovered)
            .and_then(|pt| super::links::cell_at(s.rect, s.cell, rows, cols, pt));
        self.hover_link(ui.ctx(), over);
        let events = ui.input(|i| i.events.clone());
        for (at, e) in events.iter().enumerate() {
            if self.review.is_some() {
                break;
            }
            match e {
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers,
                    ..
                } => {
                    let button = match button {
                        Button::Primary => 0,
                        Button::Middle => 1,
                        Button::Secondary => 2,
                        _ => continue,
                    };
                    let (x, y, side) = cell(*pos);
                    if *pressed && (!hovered || !s.rect.contains(*pos)) {
                        continue;
                    }
                    // Ctrl+click (Cmd+click on a Mac) on a web address opens the default
                    // browser. Only http and https targets ever open, as one argument.
                    if *pressed
                        && button == 0
                        && super::links::opens(modifiers)
                        && let Some(url) = self.links.web_at(y, x)
                    {
                        let url = url.to_string();
                        self.open_web(ui.ctx(), url);
                        continue;
                    }
                    if *pressed && button == 2 {
                        self.links.menu =
                            super::weblinks::at(&self.term.display, y, x).map(|l| l.url);
                    }
                    // Ctrl+click (Cmd+click on a Mac) on a resolved path opens it in Files,
                    // before any selection or report to a program that reads the mouse.
                    if *pressed
                        && button == 0
                        && super::links::opens(modifiers)
                        && let Some(target) = self.links.at(y, x).cloned()
                    {
                        self.links.open = Some(target);
                        continue;
                    }
                    if *pressed {
                        if let Some(data) = input::mouse(mode, button, false, x, y, *modifiers) {
                            // Before sending it: a program can answer at once.
                            self.cancel_paste_on_input();
                            self.clipboard.program_input();
                            self.term.user_input(data);
                            self.pointer.reports[button as usize] = true;
                        } else if button == 0 {
                            self.pointer.selecting = true;
                            self.select_cell(
                                y,
                                x,
                                side,
                                Some(if modifiers.alt {
                                    SelectionType::Block
                                } else {
                                    SelectionType::Simple
                                }),
                            );
                        } else if button == 1 {
                            self.request(ui.ctx(), Mode::Paste);
                        }
                    } else if std::mem::take(&mut self.pointer.reports[button as usize]) {
                        // Pair a captured down with its up even after Shift or a drag outside.
                        let mut mods = *modifiers;
                        mods.shift = false;
                        if let Some(data) = input::mouse(mode, button, true, x, y, mods) {
                            self.cancel_paste_on_input();
                            self.clipboard.program_input();
                            self.term.user_input(data);
                        }
                    } else if button == 0 && std::mem::take(&mut self.pointer.selecting) {
                        let ty = if s.response.triple_clicked() {
                            Some(SelectionType::Lines)
                        } else if s.response.double_clicked() {
                            Some(SelectionType::Semantic)
                        } else {
                            None
                        };
                        self.select_cell(y, x, side, ty);
                        self.term.keep_selection();
                    }
                }
                Event::PointerMoved(pt) => {
                    let (x, y, side) = cell(*pt);
                    if self.pointer.selecting {
                        self.select_cell(y, x, side, None);
                    } else if (hovered || self.pointer.reports.contains(&true))
                        && self.pointer.previous != Some((x, y))
                    {
                        self.pointer.previous = Some((x, y));
                        let which = self.pointer.reports.iter().position(|b| *b).unwrap_or(3);
                        if let Some(data) = input::mouse(mode, 32 + which as u8, false, x, y, m) {
                            self.cancel_paste_on_input();
                            self.term.user_input(data);
                        }
                    }
                }
                Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                    ..
                } if hovered && !modifiers.ctrl => {
                    let at = ui
                        .input(|i| i.pointer.hover_pos())
                        .unwrap_or(s.rect.center());
                    let (x, y, _) = cell(at);
                    let dy = match unit {
                        egui::MouseWheelUnit::Point => delta.y / s.cell.y,
                        egui::MouseWheelUnit::Line => delta.y * 3.,
                        egui::MouseWheelUnit::Page => delta.y * rows as f32,
                    };
                    self.pointer.residual += dy;
                    let step = self.pointer.residual.trunc().clamp(-120., 120.) as i32;
                    self.pointer.residual = self.pointer.residual.fract();
                    if step == 0 {
                        continue;
                    }
                    if let Some(data) = input::mouse(
                        mode,
                        if step > 0 { 64 } else { 65 },
                        false,
                        x,
                        y,
                        *modifiers,
                    ) {
                        self.cancel_paste_on_input();
                        self.term
                            .user_input(data.repeat(step.unsigned_abs() as usize));
                    } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL)
                        && !modifiers.shift
                    {
                        let key = if step > 0 {
                            Key::ArrowUp
                        } else {
                            Key::ArrowDown
                        };
                        if let Some(data) = input::key(key, egui::Modifiers::NONE, mode) {
                            self.cancel_paste_on_input();
                            self.term
                                .user_input(data.repeat(step.unsigned_abs() as usize));
                        }
                    } else {
                        self.term.scroll(Scroll::Delta(step));
                    }
                }
                _ if s.focused => self.keys(ui.ctx(), &events, at),
                _ => (),
            }
        }
        if self.pointer.selecting
            && let Some(pt) = ui.input(|i| i.pointer.latest_pos())
        {
            let delta = if pt.y < s.rect.top() {
                1
            } else if pt.y > s.rect.bottom() {
                -1
            } else {
                0
            };
            if delta != 0 {
                self.term.scroll(Scroll::Delta(delta));
                let (x, y, side) = cell(pt);
                self.select_cell(y, x, side, None);
                ui.ctx().request_repaint_after(Duration::from_millis(55));
            }
        }
        // Shift+right-click opens the menu over a mouse-capturing program.
        // Keep it open after Shift is released.
        if !mouse || s.response.context_menu_opened() {
            let selected = self.term.has_selection();
            s.response.context_menu(|ui| {
                if let Some(url) = self.links.menu.clone() {
                    let mut shown: String = url.chars().take(64).collect();
                    if shown.len() < url.len() {
                        shown.push('…');
                    }
                    // A long user name can push the real host out of the shortened address.
                    if let Some(host) = pirogue::terminal::address::host(&url) {
                        ui.add(egui::Label::new(egui::RichText::new(host).strong()).truncate());
                    }
                    ui.add(egui::Label::new(egui::RichText::new(shown).weak()).truncate());
                    if ui.button("Open link").on_hover_text(&url).clicked() {
                        self.open_web(ui.ctx(), url.clone());
                        ui.close();
                    }
                    if ui.button("Copy link address").clicked() {
                        crate::ui::copy::text(ui.ctx(), url);
                        ui.close();
                    }
                    ui.separator();
                }
                if ui
                    .add_enabled(selected, egui::Button::new("Copy selection"))
                    .clicked()
                {
                    self.copy(ui.ctx(), true);
                    ui.close();
                }
                if ui.button("Paste").clicked() {
                    self.request(ui.ctx(), Mode::Paste);
                    ui.close();
                }
                if self.monitor.is_none() {
                    let compose = if cfg!(target_os = "macos") {
                        "Compose…    ⌘⇧Enter"
                    } else {
                        "Compose…    Ctrl+Shift+Enter"
                    };
                    if ui.button(compose).clicked() {
                        self.compose();
                        ui.close();
                    }
                    if ui.button("Paste image    Ctrl+Shift+I").clicked() {
                        self.request(ui.ctx(), Mode::Image);
                        ui.close();
                    }
                    if ui.button("Paste image as PNG path").clicked() {
                        self.request(ui.ctx(), Mode::Path);
                        ui.close();
                    }
                    ui.menu_button("Send image shortcut", |ui| {
                        for (label, mode) in [
                            ("Ctrl+V    Codex, agy", Mode::CtrlV),
                            ("Alt+V    Claude on Windows", Mode::AltV),
                        ] {
                            if ui.button(label).clicked() {
                                self.request(ui.ctx(), mode);
                                egui::Popup::close_all(ui.ctx());
                            }
                        }
                    });
                }
                if ui.button("Select all").clicked() {
                    self.term.select_all();
                    ui.close();
                }
                if ui.button("Jump to prompt").clicked() {
                    self.term.scroll(Scroll::Bottom);
                    ui.close();
                }
            });
        }
    }
}
