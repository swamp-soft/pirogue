use super::{
    Icon, Paint, Rect, Sense, Tab, Tabs, Ui, egui, input, paste_key, pos2, strong, vec2, w,
};
use crate::ui::style::sans;
use pirogue::{
    files::clean,
    job::Job,
    terminal::{
        clipboard::{Mode, Paste, Request, Screenshot},
        copy,
    },
};
use std::{
    collections::VecDeque,
    path::PathBuf,
    time::{Duration, Instant},
};
use tempfile::TempPath;

#[derive(Default)]
pub(super) struct Flow {
    pub(super) key: paste_key::Fallback,
    job: Option<Job<(Request, Paste)>>,
    // Dismissing the card must not break paths already typed at a prompt.
    files: Vec<TempPath>,
    stored: u64,
    card: Option<Card>,
    open: bool,
    notice: Option<(Instant, String)>,
    /// When the program last received mouse button events, newest last.
    gestures: VecDeque<Instant>,
}

struct Card {
    texture: egui::TextureHandle,
    dimensions: (u32, u32),
}

impl Flow {
    pub(super) fn cancel(&mut self) {
        self.job = None;
        self.key = Default::default();
    }

    pub(super) fn typing(&mut self) {
        if self.job.take().is_some() {
            self.notice = Some((Instant::now(), "Paste canceled by new input".into()));
        }
    }

    /// The program received a mouse button event, so it may answer with a clipboard write.
    pub(super) fn gesture(&mut self) {
        if self.gestures.len() == 4 {
            self.gestures.pop_front();
        }
        self.gestures.push_back(Instant::now());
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
            .interact(body, ui.id().with("clipboard-preview"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let painter = ui.painter();
        painter.rect_filled(r, 7., if open.hovered() { p.hover } else { p.surface });
        let size = card.texture.size_vec2();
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
    /// Accept the program's clipboard write only right after a mouse gesture it received in
    /// this tab. That's how a terminal app copies its own selection.
    pub(super) fn program_copy(&mut self, ctx: &egui::Context) {
        let Some(request) = self.term.take_copy() else {
            return;
        };
        let follows = request.follows(self.clipboard.gestures.make_contiguous());
        let notice = match request.text {
            Ok(text) if text.is_empty() => return,
            Ok(text) if follows => {
                let n = text.chars().count();
                ctx.copy_text(text);
                format!("The program copied {n} characters")
            }
            Ok(_) => {
                "Blocked a clipboard write that didn't follow a click. Shift+drag selects text"
                    .into()
            }
            Err(bytes) => format!(
                "Blocked a {} KiB clipboard write. The limit is {} KiB",
                bytes.div_ceil(1024),
                copy::LIMIT / 1024
            ),
        };
        self.clipboard.notice = Some((Instant::now(), notice));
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
}
