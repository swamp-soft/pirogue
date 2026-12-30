use super::{
    Icon, Paint, Rect, Sense, Tab, Tabs, Ui, egui, input, paste_key, pos2, strong, vec2, w,
};
use crate::ui::style::sans;
use pirogue::clock::Instant;
use pirogue::{
    files::{self, clean},
    job::Job,
    terminal::{
        Recipient,
        clipboard::{self, Mode, Paste, Request, Screenshot},
        copy,
    },
};
#[cfg(target_arch = "wasm32")]
use std::path::PathBuf as TempPath;
use std::{collections::VecDeque, path::PathBuf, time::Duration};
#[cfg(not(target_arch = "wasm32"))]
use tempfile::TempPath;

/// Background verified paste send: prepares bytes, re-verifies the foreground
/// recipient off the UI thread, and enqueues directly to the PTY unless dropped
/// or superseded by newer terminal input.
pub(super) struct VerifiedSend {
    job: Job<()>,
    guard: pirogue::terminal::PasteGuard,
    needs_focus: bool,
}

#[derive(Default)]
pub(super) struct Flow {
    pub(super) key: paste_key::Fallback,
    job: Option<Job<(Option<Request>, Paste)>>,
    job_needs_focus: bool,
    /// Off-UI-thread recipient verification and direct PTY enqueue for short
    /// and confirmed file pastes.
    pub(super) confirm: Option<VerifiedSend>,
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
    /// Test hook for `Tab::request` so UI tests can exercise context-menu
    /// paste actions without reading the host OS clipboard.
    #[cfg(test)]
    pub(super) paste_source: Option<PasteSource>,
}

#[cfg(test)]
pub(super) type PasteSource =
    fn(Option<u32>, pirogue::terminal::Profile, Request) -> std::io::Result<Paste>;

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
    pub(super) expected: Option<Recipient>,
    /// Whether the window has held focus since this review opened. An initial
    /// unfocused Explorer drop waits for the user to focus Pirogue; losing focus
    /// afterward invalidates the stale review.
    pub(super) seen_focus: bool,
    pub(super) preview: String,
    pub(super) lines: usize,
    pub(super) shown: usize,
}

impl Review {
    const LINES: usize = 200;
    const BYTES: usize = 32 << 10;

    pub(super) fn new(
        paste: input::Checked,
        expected: Option<Recipient>,
        seen_focus: bool,
    ) -> Self {
        let text = paste.text();
        let lines = paste.lines();
        // Bound the scan to the preview window so opening a 64 MiB single-line
        // review never scans the full payload on the UI thread.
        let window_end = text.floor_char_boundary((Self::BYTES + 4).min(text.len()));
        let window = &text[..window_end];
        let mut preview = String::new();
        let mut shown = 0;
        for line in window.split_inclusive('\n') {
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
            expected,
            seen_focus,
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
        self.confirm = None;
        self.key = Default::default();
    }

    #[cfg(test)]
    pub(super) fn busy(&self) -> bool {
        self.job.is_some() || self.confirm.is_some()
    }

    /// Queue an already-finished paste job (as if a worker completed before the next frame).
    #[cfg(test)]
    pub(super) fn ready_job(&mut self, paste: Paste, needs_focus: bool) {
        self.job = Some(Job::done(Ok((None, paste))));
        self.job_needs_focus = needs_focus;
    }

    /// Start a read that never ends, and return what stops it.
    #[cfg(test)]
    pub(super) fn wait_forever(&mut self) -> pirogue::job::Control {
        let job = Job::start("paste", |ctl| {
            while !ctl.stopped() {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(std::io::ErrorKind::Interrupted.into())
        });
        let control = job.control.clone();
        self.job = Some(job);
        self.job_needs_focus = true;
        control
    }

    /// Cancel any in-flight clipboard read or un-enqueued verified send.
    /// Returns `true` when a verified send had already enqueued to the PTY
    /// before cancellation acquired the generation lock.
    pub(super) fn typing(&mut self) -> bool {
        let mut canceled = self.job.take().is_some();
        let mut already_sent = false;
        if let Some(mut send) = self.confirm.take() {
            match send.guard.cancel() {
                pirogue::terminal::CancelOutcome::Canceled => canceled = true,
                pirogue::terminal::CancelOutcome::AlreadySent => already_sent = true,
            }
        }
        if canceled {
            self.notice = Some((Instant::now(), "Paste canceled by new input".into()));
        }
        already_sent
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
        if self.confirm.is_some() {
            return Some("Checking session…");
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
        self.start_request(ctx, mode, None);
    }

    pub(super) fn request_with(&mut self, ctx: &egui::Context, request: Request) {
        self.start_request(ctx, request.mode(), Some(request));
    }

    fn start_request(&mut self, ctx: &egui::Context, mode: Mode, existing: Option<Request>) {
        if self.monitor.is_some() {
            self.error =
                Some("Use a shell tab for paste. Hogwatch treats keys as commands.".into());
            return;
        }
        if self.review.is_some()
            || self.term.exited()
            || self.clipboard.job.is_some()
            || self.clipboard.confirm.is_some()
        {
            return;
        }
        self.error = None;
        self.clipboard.notice = None;
        let pid = self.term.child_pid();
        let profile = self.profile;
        self.clipboard.job_needs_focus = true;
        #[cfg(test)]
        if let Some(source) = self.clipboard.paste_source {
            let request = existing.unwrap_or_else(|| Request::new(mode));
            self.clipboard.job = Some(Job::done(
                source(pid, profile, request).map(|result| (None, result)),
            ));
            ctx.request_repaint();
            return;
        }
        let mut request = existing.unwrap_or_else(|| Request::new(mode));
        self.clipboard.job = Some(Job::start("paste", move |ctl| {
            request
                .prepare(pid, profile, ctl)
                .map(|result| (Some(request), result))
        }));
        ctx.request_repaint();
    }

    pub(super) fn drop_paths(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        if self.monitor.is_some() {
            self.error =
                Some("Drop files into a shell tab. Hogwatch uses keystrokes as commands.".into());
            return;
        }
        if paths.len() > input::MAX_PATHS {
            self.error = Some(format!("Too many paths (limit {})", input::MAX_PATHS));
            return;
        }
        if self.review.is_some()
            || self.term.exited()
            || self.clipboard.job.is_some()
            || self.clipboard.confirm.is_some()
        {
            return;
        }
        self.error = None;
        self.clipboard.notice = None;
        let pid = self.term.child_pid();
        let profile = self.profile;
        // Dropping from another window can arrive while Pirogue is unfocused.
        self.clipboard.job_needs_focus = false;
        self.clipboard.job = Some(Job::start("drop", move |ctl| {
            clipboard::prepare_files(pid, profile, &paths, ctl).map(|result| (None, result))
        }));
        ctx.request_repaint();
    }

    /// Spawn an in-flight verified send paused on a channel before `send_if_current`,
    /// returning `(release, done)` so tests can exercise both cancellation-wins and
    /// enqueue-wins orderings deterministically.
    #[cfg(test)]
    pub(super) fn blocking_send(
        &mut self,
        bytes: Vec<u8>,
    ) -> (
        std::sync::mpsc::SyncSender<()>,
        std::sync::mpsc::Receiver<()>,
    ) {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let (done_tx, done_rx) = std::sync::mpsc::sync_channel(1);
        let (ticket, guard) = self.term.paste_ticket();
        let job = Job::start("send-paste", move |ctl| {
            let _ = rx.recv();
            let res = ticket.send_if_current(ctl, bytes);
            let _ = done_tx.send(());
            res
        });
        self.clipboard.notice = None;
        self.clipboard.confirm = Some(VerifiedSend {
            job,
            guard,
            needs_focus: true,
        });
        (tx, done_rx)
    }

    pub(super) fn cancel_paste_on_input(&mut self) {
        if self.clipboard.typing() {
            self.term.finish_paste_display();
        }
    }

    /// Verify the recipient and enqueue formatted paste bytes entirely off the UI
    /// thread so process inspection and up-to-64 MiB byte preparation never block
    /// rendering while staying immediately adjacent to PTY enqueue.
    pub(super) fn start_verified_send(
        &mut self,
        ctx: &egui::Context,
        paste: input::Checked,
        expected: Recipient,
        needs_focus: bool,
    ) {
        let (ticket, guard) = self.term.paste_ticket();
        let mode = self.term.display.mode;
        self.error = None;
        self.clipboard.notice = None;
        let job = Job::start("send-paste", move |ctl| {
            ctl.check()?;
            let bytes = paste.into_bytes(mode);
            ctl.check()?;
            if !expected.matches_current(ticket.child_pid()) {
                return Err(files::invalid("The active program changed. Paste again."));
            }
            ticket.send_if_current(ctl, bytes)
        });
        self.clipboard.confirm = Some(VerifiedSend {
            job,
            guard,
            needs_focus,
        });
        ctx.request_repaint();
    }

    pub(super) fn confirm_review(
        &mut self,
        ctx: &egui::Context,
        active: bool,
        window_focused: bool,
    ) {
        let Some(review) = self.review.take() else {
            return;
        };
        if self.monitor.is_some() {
            self.error =
                Some("Use a shell tab for paste. Hogwatch treats keys as commands.".into());
            return;
        }
        if self.term.exited() {
            self.error = Some("The terminal exited before the paste was sent.".into());
            return;
        }
        if !active || !window_focused {
            self.error = Some("Focus the tab and paste again.".into());
            return;
        }
        let Some(expected) = review.expected else {
            self.send_paste(review.paste);
            return;
        };
        self.start_verified_send(ctx, review.paste, expected, true);
    }

    /// Cancel any open review or in-flight paste/confirmation worker, recording
    /// the reason on this tab whenever pending paste work was actually canceled
    /// before enqueueing to the PTY.
    pub(super) fn cancel_pending_paste(&mut self, reason: &str) {
        let mut had_pending = self.review.take().is_some() || self.clipboard.job.take().is_some();
        if let Some(mut send) = self.clipboard.confirm.take() {
            match send.guard.cancel() {
                pirogue::terminal::CancelOutcome::Canceled => had_pending = true,
                pirogue::terminal::CancelOutcome::AlreadySent => self.term.finish_paste_display(),
            }
        }
        self.clipboard.cancel();
        if had_pending {
            self.error = Some(reason.into());
        }
    }

    pub(super) fn poll_paste(
        &mut self,
        ctx: &egui::Context,
        active: bool,
        focused: bool,
        window_focused: bool,
    ) {
        if let Some(send) = self.clipboard.confirm.as_mut() {
            let ready = if send.needs_focus { focused } else { active };
            if self.term.exited() {
                self.cancel_pending_paste("The terminal exited before the paste was sent.");
            } else if self.monitor.is_some() {
                self.cancel_pending_paste(
                    "Use a shell tab for paste. Hogwatch treats keys as commands.",
                );
            } else if !ready {
                self.cancel_pending_paste("Paste canceled when focus changed.");
            } else if self.review.is_some() {
                self.clipboard.confirm = None;
            } else if let Some(result) = send.job.try_result() {
                send.guard.disarm();
                self.clipboard.confirm = None;
                match result {
                    Ok(()) => self.term.finish_paste_display(),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(e) => self.error = Some(clean(&e.to_string())),
                }
                ctx.request_repaint();
            } else {
                ctx.request_repaint_after(Duration::from_millis(16));
            }
        }
        let ready = if self.clipboard.job_needs_focus {
            focused
        } else {
            active
        };
        if self.clipboard.job.is_some() {
            if self.term.exited() {
                self.cancel_pending_paste("The terminal exited before the paste was sent.");
                return;
            }
            if self.monitor.is_some() {
                self.cancel_pending_paste(
                    "Use a shell tab for paste. Hogwatch treats keys as commands.",
                );
                return;
            }
            if !ready {
                self.cancel_pending_paste("Paste canceled when focus changed.");
                return;
            }
            if self.review.is_some() {
                self.clipboard.job = None;
                return;
            }
        } else if !focused {
            self.clipboard.key = Default::default();
            return;
        }
        let Some(result) = Job::poll(&mut self.clipboard.job) else {
            if self.clipboard.job.is_some() {
                ctx.request_repaint_after(Duration::from_millis(16));
            }
            return;
        };
        let require_focus = self.clipboard.job_needs_focus;
        self.deliver_checked(
            ctx,
            result.and_then(|(request, paste)| {
                if let Some(request) = request {
                    request.check()?;
                }
                Ok(paste)
            }),
            require_focus,
            focused,
            window_focused,
        );
    }

    #[cfg(test)]
    pub(super) fn deliver(&mut self, ctx: &egui::Context, result: std::io::Result<Paste>) {
        self.deliver_checked(ctx, result, true, self.focus, true);
    }

    fn deliver_checked(
        &mut self,
        ctx: &egui::Context,
        result: std::io::Result<Paste>,
        require_focus: bool,
        focused: bool,
        window_focused: bool,
    ) {
        if self.monitor.is_some() {
            self.error =
                Some("Use a shell tab for paste. Hogwatch treats keys as commands.".into());
            return;
        }
        if self.term.exited() {
            self.error = Some("The terminal exited before the paste was sent.".into());
            return;
        }
        if self.review.is_some() || (require_focus && !focused) {
            return;
        }
        match result {
            Ok(Paste::Handled) => {}
            Ok(Paste::Text(text)) => self.paste(&text),
            Ok(Paste::Files { paste, expected }) => {
                self.deliver_checked_paste(ctx, paste, expected, require_focus, window_focused)
            }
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
                flow.typing();
            } else {
                flow.cancel();
            }
            assert!(ctl.stopped());
            assert!(Job::poll(&mut flow.job).is_none());
        }
    }

    #[test]
    fn the_review_counts_lines_and_bounds_its_preview() {
        let review = |text: &str| Review::new(input::prepare_paste(text).unwrap(), None, true);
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
