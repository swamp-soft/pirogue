use super::Tab;
use alacritty_terminal::{grid::Scroll, index::Side, selection::SelectionType, term::TermMode};
use eframe::egui::{
    self, Event, ImeEvent, Key, Modifiers, PointerButton as Button, Pos2, Rect, Response, Ui, Vec2,
};
use pirogue::terminal::{clipboard::Mode, input};
use std::time::Duration;

/// Whether Insert is still down once the frame's events have been read. The
/// state follows the messages this window thread has taken from its queue, so
/// a key whose release is already among the events counts as up.
#[cfg(all(windows, not(test)))]
fn insert_held() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_INSERT};
    // SAFETY: reads this thread's keyboard state for one virtual key. No
    // pointers or handles are involved.
    let state = unsafe { GetKeyState(i32::from(VK_INSERT.0)) };
    state < 0
}

/// Elsewhere egui reports Ctrl+Insert as a key, handled in `keys`.
#[cfg(any(not(windows), test))]
fn insert_held() -> bool {
    false
}

/// Whether the `Event::Copy` before `later` came from Ctrl+C, the one copy key
/// that also interrupts. On Windows egui reports Ctrl+Insert as the same copy
/// and drops both presses, but still reports the releases, so the first copy
/// key let go names the one pressed. When both arrive in one frame, neither
/// `held` nor `insert` shows them any more.
///
/// Without a release the key is still down. `insert` then tells the two apart
/// and Ctrl is down as well, unless it changed since the copy.
fn interrupts(later: &[Event], held: Modifiers, insert: bool) -> bool {
    let released = later.iter().find_map(|e| match e {
        Event::Key {
            key: key @ (Key::C | Key::Insert | Key::Copy),
            pressed: false,
            ..
        } => Some(*key),
        _ => None,
    });
    let changed = || {
        later
            .iter()
            .any(|e| matches!(e, Event::ModifiersChanged(_)))
    };
    match released {
        Some(key) => key == Key::C,
        None => !insert && (held.ctrl || changed()),
    }
}

/// Whether the `Event::Cut` before `later` came from Ctrl+X. egui also cuts on
/// Shift+Delete on Windows, and with Ctrl held as well.
fn cuts(later: &[Event], held: Modifiers) -> bool {
    let released = later.iter().find_map(|e| match e {
        Event::Key {
            key: key @ (Key::X | Key::Delete | Key::Cut),
            pressed: false,
            ..
        } => Some(*key),
        _ => None,
    });
    released.map_or(held.ctrl && !held.shift, |key| key == Key::X)
}

/// The modifiers held when the event after `before` arrived. egui's own state
/// is the one at the end of the frame, after a quick key was let go.
fn held_after(before: &[Event], end: Modifiers) -> Modifiers {
    before
        .iter()
        .rev()
        .find_map(|e| match e {
            Event::ModifiersChanged(modifiers) | Event::Key { modifiers, .. } => Some(*modifiers),
            _ => None,
        })
        .unwrap_or(end)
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
        self.clipboard.typing();
        // A single line can still contain a sequence of shortcut keys.
        if self.monitor.is_some() {
            self.error =
                Some("Use a shell tab for paste. Hogwatch treats keys as commands.".into());
            return;
        }
        match input::prepare_paste(text) {
            Ok(paste) if paste.needs_review() => {
                self.review = Some(super::paste::Review::new(paste))
            }
            Ok(paste) => self.send_paste(paste),
            Err(e) => self.error = Some(e.to_string()),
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
    /// Handle the event at `at` among the frame's `events`. Its neighbors tell
    /// which keys were down when it arrived.
    fn keys(&mut self, ui: &Ui, events: &[Event], at: usize) {
        let event = &events[at];
        let later = &events[at + 1..];
        // A browser reports these keys and then the clipboard event they cause. Act on the event.
        #[cfg(target_arch = "wasm32")]
        if let Event::Key {
            key, modifiers: m, ..
        } = event
            && (matches!(key, Key::C | Key::X | Key::V) && (m.ctrl || m.mac_cmd) && !m.alt
                || *key == Key::Insert && m.shift)
        {
            return;
        }
        // The key that closed the composer may still be held. Its repeats
        // belong to that gesture, so a held Ctrl+Enter never runs the line
        // it inserted. A release or a fresh press ends the hold.
        if let Some(held) = self.composer.held
            && let Event::Key {
                key,
                pressed,
                repeat,
                ..
            } = event
            && *key == held
        {
            if *pressed && *repeat {
                return;
            }
            self.composer.held = None;
        }
        let mode = self.term.display.mode;
        let m = ui.input(|i| i.modifiers);
        if matches!(
            event,
            Event::Key { pressed: true, .. }
                | Event::Text(_)
                | Event::Ime(ImeEvent::Commit(_))
                | Event::Copy
                | Event::Cut
        ) {
            self.clipboard.typing();
        }
        if let Event::Key {
            key,
            modifiers,
            pressed,
            ..
        } = event
            && !super::paste_key::hooked(ui.ctx())
            && self.clipboard.key.key(*key, *modifiers, *pressed)
        {
            self.request(ui.ctx(), Mode::MissingImage);
            return;
        }
        match event {
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                let m = *modifiers;
                match key {
                    Key::PageUp if m.shift => self.term.scroll(Scroll::PageUp),
                    Key::PageDown if m.shift => self.term.scroll(Scroll::PageDown),
                    Key::Home if m.shift => self.term.scroll(Scroll::Top),
                    Key::End if m.shift => self.term.scroll(Scroll::Bottom),
                    Key::A if (m.ctrl && m.shift) || m.mac_cmd => self.term.select_all(),
                    Key::Insert if m.ctrl => {
                        self.copy(ui.ctx(), true);
                    }
                    // egui reports only Ctrl+C itself as a copy. With Shift
                    // the key only copies and never interrupts the program.
                    Key::C if (m.ctrl || m.mac_cmd) && m.shift && !m.alt => {
                        self.copy(ui.ctx(), true);
                    }
                    Key::Insert if m.shift => self.request(ui.ctx(), Mode::Paste),
                    Key::V if (m.ctrl || m.mac_cmd) && !m.alt => {
                        self.request(ui.ctx(), Mode::Paste)
                    }
                    Key::I if (m.ctrl || m.mac_cmd) && m.shift && !m.alt => {
                        self.request(ui.ctx(), Mode::Image)
                    }
                    _ => {
                        if let Some(k) = input::key(*key, m, mode) {
                            self.type_keys(k)
                        }
                    }
                }
            }
            Event::Text(s) => {
                let m = held_after(&events[..at], m);
                let mut text = Vec::with_capacity(s.len() + 1);
                if m.alt && !m.ctrl {
                    text.push(27);
                }
                text.extend_from_slice(s.as_bytes());
                self.type_keys(text);
            }
            Event::Ime(ImeEvent::Commit(s)) => {
                self.ime.clear();
                self.type_keys(s.as_bytes().to_vec());
            }
            // Empty text means the composition was dismissed.
            Event::Ime(ImeEvent::Preedit { text, .. }) => self.ime.clone_from(text),
            Event::Copy => {
                // Command+C only copies on a Mac, where Ctrl+C arrives as a key.
                let interrupt = !ui.ctx().os().is_mac() && interrupts(later, m, insert_held());
                if !self.copy(ui.ctx(), !interrupt || self.pointer.painted) && interrupt {
                    self.term.type_bytes(vec![3]);
                }
            }
            Event::Cut => {
                if !ui.ctx().os().is_mac() && cuts(later, m) {
                    self.term.type_bytes(vec![24]);
                }
            }
            Event::Paste(s) => {
                self.clipboard.key.text();
                self.paste(s)
            }
            _ => (),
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
                            self.clipboard.program_input();
                            self.term.input(data);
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
                            self.clipboard.program_input();
                            self.term.input(data);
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
                            self.term.input(data);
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
                        self.term.input(data.repeat(step.unsigned_abs() as usize));
                    } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL)
                        && !modifiers.shift
                    {
                        let key = if step > 0 {
                            Key::ArrowUp
                        } else {
                            Key::ArrowDown
                        };
                        if let Some(data) = input::key(key, egui::Modifiers::NONE, mode) {
                            self.term.input(data.repeat(step.unsigned_abs() as usize));
                        }
                    } else {
                        self.term.scroll(Scroll::Delta(step));
                    }
                }
                _ if s.focused => self.keys(ui, &events, at),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn up(key: Key) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::CTRL,
        }
    }

    const LET_GO: Event = Event::ModifiersChanged(Modifiers::NONE);

    #[test]
    fn the_first_copy_key_let_go_names_the_one_that_copied() {
        // Both taps ended before the frame, so nothing is held any more.
        assert!(interrupts(&[up(Key::C), LET_GO], Modifiers::NONE, false));
        assert!(!interrupts(
            &[up(Key::Insert), LET_GO],
            Modifiers::NONE,
            false
        ));
        // A second tap in the same frame doesn't decide the first.
        let both = [up(Key::Insert), Event::Copy, up(Key::C)];
        assert!(!interrupts(&both, Modifiers::CTRL, false));
        assert!(interrupts(&both[2..], Modifiers::CTRL, false));
        // Insert pressed again since then is not the key that copied.
        assert!(interrupts(&[up(Key::C)], Modifiers::CTRL, true));
        // Other keys say nothing about the copy.
        assert!(!interrupts(&[up(Key::A)], Modifiers::CTRL, true));
        // The key is still down, with Ctrl or after it.
        assert!(interrupts(&[], Modifiers::CTRL, false));
        assert!(!interrupts(&[], Modifiers::CTRL, true));
        assert!(interrupts(&[LET_GO], Modifiers::NONE, false));
        // A keyboard's Copy key needs no Ctrl and never interrupts.
        assert!(!interrupts(&[], Modifiers::NONE, false));
        assert!(!interrupts(&[up(Key::Copy)], Modifiers::NONE, false));
    }

    #[test]
    fn only_the_x_key_sends_a_cut_to_the_program() {
        assert!(cuts(&[up(Key::X), LET_GO], Modifiers::NONE));
        assert!(cuts(&[], Modifiers::CTRL));
        // Shift+Delete cuts too, with or without Ctrl.
        assert!(!cuts(&[up(Key::Delete), LET_GO], Modifiers::NONE));
        assert!(!cuts(&[], Modifiers::SHIFT));
        assert!(!cuts(&[], Modifiers::CTRL | Modifiers::SHIFT));
    }

    #[test]
    fn text_uses_the_modifiers_of_its_own_key_press() {
        let alt = Event::ModifiersChanged(Modifiers::ALT);
        assert_eq!(
            held_after(std::slice::from_ref(&alt), Modifiers::NONE),
            Modifiers::ALT
        );
        assert_eq!(held_after(&[alt, LET_GO], Modifiers::ALT), Modifiers::NONE);
        assert_eq!(held_after(&[Event::Copy], Modifiers::ALT), Modifiers::ALT);
    }
}
