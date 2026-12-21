use super::{
    Icon, Paint, Rect, Sense, Tab, Tabs, Ui, egui, input, paste_key, pos2, strong, vec2, w,
};
use crate::ui::style::sans;
use pirogue::clock::Instant;
use pirogue::{
    files::{self, clean},
    job::Job,
    terminal::{
        clipboard::{self, Mode, Paste, Request, Screenshot},
        copy,
    },
};
#[cfg(target_arch = "wasm32")]
use std::path::PathBuf as TempPath;
use std::{collections::VecDeque, path::PathBuf, time::Duration};
#[cfg(not(target_arch = "wasm32"))]
use tempfile::TempPath;

#[derive(Default)]
pub(super) struct Flow {
    pub(super) key: paste_key::Fallback,
    job: Option<Job<(Request, Paste)>>,
    // Dismissing the card must not break paths already typed at a prompt.
    files: Vec<TempPath>,
    /// Screenshots handed over by the previous Pirogue, owned (and so later
    /// deleted) only once it can no longer resume this tab.
    #[cfg(windows)]
    handed: Vec<std::path::PathBuf>,
    stored: u64,
    card: Option<Card>,
    open: bool,
    notice: Option<(Instant, String)>,
    /// When the program last received input that can ask for a copy, newest last.
    inputs: VecDeque<Instant>,
    /// A clipboard read waiting for the user's answer.
    read: Option<copy::Read>,
    /// An allowed read, while its clipboard text is read off the UI thread.
    answering: Option<(copy::Read, Job<String>)>,
    /// Where an allowed read gets its text. Tests substitute their own so they never read the
    /// system clipboard.
    pub(super) source: Source,
}

#[derive(Clone, Copy)]
pub(super) struct Source(pub(super) fn(&pirogue::job::Control) -> std::io::Result<String>);

impl Default for Source {
    fn default() -> Self {
        Self(clipboard::read_text)
    }
}

/// A paste waiting for review. Its preview is built once and bounded, so a large paste can't
/// slow every frame.
pub(super) struct Review {
    pub(super) paste: input::Checked,
    pub(super) preview: String,
    pub(super) lines: usize,
    pub(super) shown: usize,
}

impl Review {
    const LINES: usize = 200;
    const BYTES: usize = 32 << 10;

    pub(super) fn new(paste: input::Checked) -> Self {
        let text = paste.text();
        // A final newline ends the last line rather than starting an empty one.
        let lines = text.split_inclusive('\n').count();
        let mut preview = String::new();
        let mut shown = 0;
        for line in text.split_inclusive('\n') {
            let (body, newline) = match line.strip_suffix('\n') {
                Some(body) => (body, true),
                None => (line, false),
            };
            let room = Self::BYTES.saturating_sub(preview.len());
            if shown == Self::LINES || room == 0 {
                break;
            }
            shown += 1;
            if body.len() > room {
                let cut = body.floor_char_boundary(room);
                preview.push_str(&body[..cut].replace('\t', "→   "));
                preview.push('…');
                break;
            }
            preview.push_str(&body.replace('\t', "→   "));
            if newline {
                preview.push_str("↵\n");
            }
        }
        Self {
            paste,
            preview,
            lines,
            shown,
        }
    }

    pub(super) fn summary(&self, target: &str) -> String {
        let size = files::bytes(self.paste.text().len() as u64);
        let mut text = format!("{size} into {target}. Newlines can run commands immediately.");
        if self.shown < self.lines {
            text.push_str(&format!(" Showing {} of {} lines.", self.shown, self.lines));
        }
        text
    }
}

struct Card {
    texture: egui::TextureHandle,
    dimensions: (u32, u32),
}

impl Flow {
    /// Whether a program's clipboard read waits for the user or is being answered.
    #[cfg(windows)]
    pub(super) fn reading(&self) -> bool {
        self.read.is_some() || self.answering.is_some()
    }
    /// Paths of the screenshot files this tab owns.
    #[cfg(windows)]
    pub(super) fn file_paths(&self) -> Vec<PathBuf> {
        self.files.iter().map(|p| p.to_path_buf()).collect()
    }
    /// Remember files handed over by the previous Pirogue, without owning them.
    #[cfg(windows)]
    pub(super) fn hand_files(&mut self, files: Vec<std::path::PathBuf>) {
        self.handed = files;
    }
    /// Own the handed-over files, once the previous Pirogue has exited.
    #[cfg(windows)]
    pub(super) fn own_handed(&mut self) {
        for path in std::mem::take(&mut self.handed) {
            if let Ok(file) = TempPath::try_from_path(path) {
                self.stored += file.metadata().map_or(0, |m| m.len());
                self.files.push(file);
            }
        }
    }
    pub(super) fn cancel(&mut self) {
        self.job = None;
        self.key = Default::default();
    }

    pub(super) fn typing(&mut self) {
        if self.job.take().is_some() {
            self.notice = Some((Instant::now(), "Paste canceled by new input".into()));
        }
    }

    /// The program received input it may answer with a clipboard write: a mouse button event
    /// it captured, or a key press while it fills the screen.
    pub(super) fn program_input(&mut self) {
        if self.inputs.len() == 4 {
            self.inputs.pop_front();
        }
        self.inputs.push_back(Instant::now());
    }

    fn say(&mut self, notice: impl Into<String>) {
        self.notice = Some((Instant::now(), notice.into()));
    }

    pub(super) fn status(&self) -> Option<&str> {
        if self.job.is_some() {
            return Some("Reading clipboard…");
        }
        self.notice
            .as_ref()
            .filter(|(time, _)| time.elapsed() < Duration::from_secs(4))
            .map(|(_, msg)| msg.as_str())
    }

    fn keep(&mut self, ctx: &egui::Context, shot: Screenshot) {
        let thumb = &shot.thumbnail;
        let texture = ctx.load_texture(
            "clipboard thumbnail",
            egui::ColorImage::from_rgba_unmultiplied(
                [thumb.width() as usize, thumb.height() as usize],
                thumb.as_raw(),
            ),
            egui::TextureOptions::LINEAR,
        );
        self.stored += shot.bytes;
        self.files.push(shot.file);
        self.card = Some(Card {
            texture,
            dimensions: shot.dimensions,
        });
    }

    pub(super) fn show(&mut self, ui: &mut Ui, p: Paint) {
        let Some(card) = &self.card else { return };
        if ui.available_width() < 120. || ui.available_height() < 100. {
            return;
        }
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 46.), Sense::hover());
        let close = Rect::from_center_size(pos2(r.right() - 22., r.center().y), vec2(31., 31.));
        let body = Rect::from_min_max(r.min, pos2(close.left() - 4., r.bottom()));
        let open = ui
            .interact(
                body,
                ui.scope_id().with("clipboard-preview"),
                Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let painter = ui.painter();
        painter.rect_filled(r, 7., if open.hovered() { p.hover } else { p.surface });
        let size = card.texture.resolution_vec2();
        let scale = (50. / size.x).min(34. / size.y);
        let rect = Rect::from_center_size(pos2(r.left() + 33., r.center().y), size * scale);
        painter.image(
            card.texture.id(),
            rect,
            Rect::from_min_max(egui::Pos2::ZERO, pos2(1., 1.)),
            egui::Color32::WHITE,
        );
        let (w_px, h_px) = card.dimensions;
        let wide = body.width() > 402.;
        let right = if wide {
            painter
                .text(
                    body.right_center() - vec2(6., 0.),
                    egui::Align2::RIGHT_CENTER,
                    "Preview",
                    strong(13.),
                    p.accent,
                )
                .left()
                - 10.
        } else {
            body.right() - 2.
        };
        let line = |dy| {
            Rect::from_min_max(
                pos2(r.left() + 68., r.top() + dy),
                pos2(right, r.top() + dy + 18.),
            )
        };
        w::cell(
            ui,
            line(5.),
            &format!("PNG    {w_px} × {h_px}"),
            strong(13.),
            p.text,
        );
        let hint = if wide {
            "Temporary file · available until tab closes"
        } else {
            "Preview image"
        };
        w::cell(
            ui,
            line(23.),
            hint,
            sans(12.),
            if wide { p.secondary } else { p.accent },
        );
        self.open |= open.on_hover_text("Open screenshot in Files").clicked();
        let mut area = w::area(ui, "clipboard-hide", close);
        if w::tool(
            &mut area,
            p,
            Icon::Close,
            "Hide preview and keep file until tab closes",
        )
        .clicked()
        {
            self.card = None;
        }
    }
}

impl Tabs {
    pub(crate) fn take_preview(&mut self) -> Option<PathBuf> {
        let flow = &mut self.current()?.clipboard;
        std::mem::take(&mut flow.open)
            .then(|| flow.files.last().map(|path| path.to_path_buf()))
            .flatten()
    }

    #[cfg(windows)]
    pub(crate) fn paste_target(&self) -> Option<u64> {
        self.tabs
            .iter()
            .find(|tab| tab.id == self.active && tab.focus && !tab.term.exited() && !self.modal())
            .map(|tab| tab.id)
    }
}

impl Tab {
    /// Clipboard requests from the program. A write counts only right after input the program
    /// received in this tab. A read waits for the user to allow or deny it.
    pub(super) fn program_clipboard(&mut self, ctx: &egui::Context) {
        if let Some(write) = self.term.take_write() {
            if !self.osc52 {
                // OSC 52 is disabled for this tab; drop writes cleanly.
            } else if self.monitor.is_some() {
                self.clipboard
                    .say("Blocked a clipboard write in a Hogwatch tab");
            } else {
                self.program_write(ctx, write);
            }
        }
        if let Some(read) = self.term.take_read() {
            if !self.osc52 {
                self.term.answer(&read, "");
            } else if self.monitor.is_some() {
                self.term.answer(&read, "");
                self.clipboard
                    .say("Blocked a clipboard read in a Hogwatch tab");
            } else {
                // A newer request replaces an older one, answered or not.
                self.clipboard.answering = None;
                self.clipboard.read = Some(read);
            }
        }
        if let Some(read) = self.clipboard.read.take_if(|r| r.expired()) {
            self.term.answer(&read, "");
            self.clipboard
                .say("A clipboard read went unanswered and expired");
        }
        if let Some(read) = &self.clipboard.read {
            let wait = read
                .remaining()
                .clamp(Duration::from_millis(1), Duration::from_secs(1));
            ctx.request_repaint_after(wait);
        }
        if let Some((_, job)) = &mut self.clipboard.answering {
            let Some(result) = job.try_result() else {
                ctx.request_repaint_after(Duration::from_millis(16));
                return;
            };
            let Some((read, _)) = self.clipboard.answering.take() else {
                return;
            };
            match result {
                Ok(text) => {
                    self.term.answer(&read, &text);
                    let n = text.chars().count();
                    self.clipboard.say(format!(
                        "Sent {n} characters from the clipboard to the program"
                    ));
                }
                Err(e) => {
                    self.term.answer(&read, "");
                    self.clipboard.say(clean(&e.to_string()));
                }
            }
        }
    }

    fn program_write(&mut self, ctx: &egui::Context, write: copy::Write) {
        let follows = write.follows(self.clipboard.inputs.make_contiguous());
        let notice = match write.text {
            Ok(text) if text.is_empty() => return,
            Ok(text) if follows => {
                let n = text.chars().count();
                crate::ui::copy::text(ctx, text);
                format!("The program copied {n} characters")
            }
            Ok(_) => {
                "Blocked a clipboard write that didn't follow your input. Shift+drag selects text"
                    .into()
            }
            Err(bytes) => format!(
                "Blocked a {} clipboard write. The limit is {}",
                files::bytes(bytes as u64),
                files::bytes(copy::WRITE_LIMIT as u64)
            ),
        };
        self.clipboard.say(notice);
    }

    /// Ask before a program reads the clipboard: it can hold passwords and tokens.
    pub(super) fn read_prompt(&mut self, ui: &mut Ui, p: Paint) {
        if self.clipboard.read.is_none() {
            return;
        }
        let (mut allow, mut deny) = (false, false);
        ui.horizontal(|ui| {
            ui.colored_label(
                p.amber,
                "The program in this tab asks to read your clipboard.",
            );
            allow = w::action(ui, p, Icon::Paste, "Allow once", w::Tone::Primary).clicked();
            deny = w::action(ui, p, Icon::Close, "Deny", w::Tone::Normal).clicked();
        });
        if allow {
            self.allow_read(ui.ctx());
        } else if deny {
            self.deny_read();
        }
    }

    pub(super) fn allow_read(&mut self, ctx: &egui::Context) {
        if let Some(read) = self.clipboard.read.take() {
            let job = Job::start("clipboard read", self.clipboard.source.0);
            self.clipboard.answering = Some((read, job));
            ctx.request_repaint();
        }
    }

    /// An empty answer tells the program no, so it doesn't wait for a reply.
    pub(super) fn deny_read(&mut self) {
        if let Some(read) = self.clipboard.read.take() {
            self.term.answer(&read, "");
            self.clipboard.say("Denied the program's clipboard read");
        }
    }

    #[cfg(all(test, unix))]
    pub(super) fn read_pending(&self) -> bool {
        self.clipboard.read.is_some()
    }

    #[cfg(all(test, unix))]
    pub(super) fn expire_read(&mut self) {
        if let Some(read) = &mut self.clipboard.read {
            read.at = Instant::now() - copy::READ_TIMEOUT - Duration::from_millis(1);
        }
    }

    pub(super) fn request(&mut self, ctx: &egui::Context, mode: Mode) {
        self.begin(ctx, Request::new(mode));
    }

    fn begin(&mut self, ctx: &egui::Context, request: Request) {
        if self.monitor.is_some() {
            self.error =
                Some("Use a shell tab for paste. Hogwatch treats keys as commands.".into());
            return;
        }
        if self.review.is_some() || self.term.exited() || self.clipboard.job.is_some() {
            return;
        }
        self.error = None;
        self.clipboard.notice = None;
        let pid = self.term.child_pid();
        let profile = self.profile;
        self.clipboard.job = Some(Job::start("paste", move |ctl| {
            request
                .prepare(pid, profile, ctl)
                .map(|result| (request, result))
        }));
        ctx.request_repaint();
    }

    pub(super) fn poll_paste(&mut self, ctx: &egui::Context, active: bool) {
        if !active || self.review.is_some() || self.term.exited() {
            self.clipboard.cancel();
            return;
        }
        if ctx.viewport_id() == egui::ViewportId::ROOT
            && let Some(request) = paste_key::take(self.id)
        {
            self.begin(ctx, request);
        }
        let Some(result) = Job::poll(&mut self.clipboard.job) else {
            if self.clipboard.job.is_some() {
                ctx.request_repaint_after(Duration::from_millis(16));
            }
            return;
        };
        self.deliver(
            ctx,
            result.and_then(|(request, paste)| request.check().map(|_| paste)),
        );
    }

    pub(super) fn deliver(&mut self, ctx: &egui::Context, result: std::io::Result<Paste>) {
        if self.monitor.is_some() || self.term.exited() || self.review.is_some() || !self.focus {
            return;
        }
        match result {
            Ok(Paste::Handled) => {}
            Ok(Paste::Text(text)) => self.paste(&text),
            Ok(Paste::Shortcut { client, keys }) => {
                self.term.type_bytes(keys.to_vec());
                self.clipboard.notice = Some((
                    Instant::now(),
                    format!("Sent image paste shortcut to {client}"),
                ));
                ctx.request_repaint_after(Duration::from_secs(4));
            }
            Ok(Paste::Path { word, shot }) => {
                if self.clipboard.files.len() >= 32
                    || self.clipboard.stored + shot.bytes > 512 * 1024 * 1024
                {
                    self.error = Some(
                        "Temporary image limit reached. Use a new tab or paste-image FILE.png."
                            .into(),
                    );
                    return;
                }
                if let Err(e) = input::prepare_paste(&word) {
                    self.error = Some(e.to_string());
                    return;
                }
                self.paste(&word);
                self.clipboard.keep(ctx, shot);
            }
            Err(e) => self.error = Some(clean(&e.to_string())),
        }
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_command_or_hidden_tab_discards_any_late_result() {
        for typing in [true, false] {
            let mut flow = Flow {
                job: Some(Job::start("paste-cancel", |_| {
                    Err(std::io::Error::other("stale result"))
                })),
                ..Default::default()
            };
            let ctl = flow.job.as_ref().unwrap().control.clone();
            if typing {
                flow.typing()
            } else {
                flow.cancel()
            }
            assert!(ctl.stopped());
            assert!(Job::poll(&mut flow.job).is_none());
        }
    }

    #[test]
    fn the_review_counts_lines_and_bounds_its_preview() {
        let review = |text: &str| Review::new(input::prepare_paste(text).unwrap());
        for text in ["one\ntwo\n", "one\ntwo"] {
            let r = review(text);
            assert_eq!((r.lines, r.shown), (2, 2), "{text:?}");
            assert!(!r.summary("tab").contains("Showing"), "{text:?}");
        }
        let long = "x\n".repeat(Review::LINES + 1);
        let r = review(&long);
        assert_eq!((r.lines, r.shown), (Review::LINES + 1, Review::LINES));
        assert!(r.summary("tab").ends_with("Showing 200 of 201 lines."));
    }
}
