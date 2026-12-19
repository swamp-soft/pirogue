use super::gpu::{Draw, Gpu};
use crate::ui::{icon::Icon, style::Paint, widgets as w};
use eframe::egui::{self, Key, Rect, Sense, Ui, vec2};
use pirogue::clock::Instant;
use pirogue::preview::video::{Frame, Player, Video};
use std::{sync::Arc, time::Duration};

pub(super) struct Motion {
    pub video: Video,
    player: Option<Player>,
    frame: Option<Arc<Frame>>,
    playing: bool,
    native: bool,
    anchor: Option<(Instant, f64)>,
    position: f64,
    drag: Option<f64>,
    error: Option<String>,
}

fn stamp(sec: f64) -> String {
    let t = sec as u64;
    if t >= 3600 {
        format!("{}:{:02}:{:02}", t / 3600, (t / 60) % 60, t % 60)
    } else {
        format!("{}:{:02}", t / 60, t % 60)
    }
}

impl Motion {
    pub fn new(video: Video) -> Self {
        Self {
            video,
            player: None,
            frame: None,
            playing: true,
            native: false,
            anchor: None,
            position: 0.,
            drag: None,
            error: None,
        }
    }
    pub fn ready(&self) -> bool {
        self.frame.is_some() || self.error.is_some()
    }
    pub fn pause(&mut self) {
        self.playing = false;
        self.anchor = None;
        self.player = None;
    }
    fn toggle(&mut self) {
        self.playing = !self.playing;
        self.anchor = None;
        if self.playing {
            self.error = None;
            if self.video.duration.is_some_and(|d| self.position >= d) {
                self.position = 0.;
                self.player = None;
            }
        }
    }
    fn seek(&mut self, value: f64) {
        self.position = value.clamp(
            0.,
            self.video
                .duration
                .map_or(604800., |s| (s - 1. / self.video.fps).max(0.)),
        );
        self.player = None;
        self.anchor = None;
        self.error = None;
        self.frame = None;
    }
    pub fn show(&mut self, ui: &mut Ui, p: Paint, gpu: &Gpu, keyboard: bool) {
        let full = ui.available_rect_before_wrap();
        let rect = full.with_max_y(full.bottom() - 44.);
        let mut bar = w::area(ui, "playback", full.with_min_y(rect.bottom() + 8.));
        let width = bar.available_width();
        bar.horizontal_centered(|ui| {
            if w::tool(
                ui,
                p,
                if self.playing {
                    Icon::Pause
                } else {
                    Icon::Play
                },
                "Play or pause   Space",
            )
            .clicked()
                || keyboard && ui.input(|i| i.key_pressed(Key::Space))
            {
                self.toggle();
            }
            let mut value = self.drag.unwrap_or(self.position);
            w::label(ui, p, stamp(value));
            if let Some(duration) = self.video.duration {
                if keyboard {
                    if ui.input(|i| i.key_pressed(Key::ArrowRight)) {
                        self.seek(value + 5.);
                    }
                    if ui.input(|i| i.key_pressed(Key::ArrowLeft)) {
                        self.seek(value - 5.);
                    }
                }
                ui.spacing_mut().slider_width =
                    (width - if width > 510. { 326. } else { 219. }).max(48.);
                let r = ui.add(
                    egui::Slider::new(&mut value, 0.0..=duration)
                        .show_value(false)
                        .trailing_fill(true),
                );
                if r.dragged() {
                    self.drag = Some(value);
                }
                if r.drag_stopped() || r.changed() && !r.dragged() {
                    self.drag = None;
                    self.seek(value);
                }
                w::caption(ui, p, stamp(duration));
            }
            if width > 510. {
                w::caption(ui, p, "Silent preview");
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if w::switch(ui, p, self.native, "Native")
                    .on_hover_text("Full frame resolution up to 4K")
                    .clicked()
                {
                    self.native = !self.native;
                    self.seek(self.position);
                }
            });
        });
        if !rect.is_positive() {
            return;
        }
        let r = ui.interact(rect, ui.scope_id().with("video"), Sense::click());
        if r.clicked() {
            self.toggle();
        }
        if self.error.is_none() {
            self.tick(ui, rect);
        }
        if let Some(e) = &self.error {
            let mut inner = w::area(ui, "video failed", rect);
            w::empty(&mut inner, p, Icon::Play, "Preview unavailable", e);
        } else if let Some(frame) = &self.frame {
            let size = vec2(frame.size[0] as f32, frame.size[1] as f32);
            let fit = (rect.width() / size.x).min(rect.height() / size.y);
            let rect = Rect::from_center_size(rect.center(), size * fit);
            if let Err(e) = gpu.show(ui, rect, Draw::Video(frame.clone())) {
                self.pause();
                self.error = Some(e);
            }
        } else {
            let mut inner = w::area(ui, "pending video", rect);
            w::busy(&mut inner, p, "Decoding video…");
        }
    }
    fn tick(&mut self, ui: &Ui, r: Rect) {
        if self.drag.is_some() || !self.playing && self.frame.is_some() {
            return;
        }
        let pixels = ui.ctx().pixels_per_point();
        let max = ui.input(|i| i.max_texture_side).min(3840) as u32;
        let limit = if self.native {
            [max; 2]
        } else {
            [r.width(), r.height()].map(|n| ((n * pixels).ceil() as u32).min(max))
        };
        let decoder = self
            .player
            .get_or_insert_with(|| self.video.play(self.position, limit));
        let step = 1. / decoder.fps;
        let now = Instant::now();
        for _ in 0..3 {
            if let Some((base, pts)) = self.anchor {
                let left = self.position + step - pts - now.duration_since(base).as_secs_f64();
                if left > 0.001 {
                    ui.ctx()
                        .request_repaint_after(Duration::from_secs_f64(left));
                    return;
                }
            }
            match decoder.poll() {
                Ok(Some(frame)) => {
                    self.position = frame.pts;
                    self.frame = Some(frame);
                    if self.anchor.is_none_or(|(base, pts)| {
                        now.duration_since(base).as_secs_f64() - (self.position - pts) > 0.3
                    }) {
                        self.anchor = Some((now, self.position));
                    }
                    if !self.playing {
                        return;
                    }
                }
                Ok(None) if decoder.ended() => {
                    self.position = self.video.duration.unwrap_or(0.);
                    self.pause();
                    ui.ctx().request_repaint();
                    return;
                }
                Ok(None) => {
                    ui.ctx().request_repaint_after(Duration::from_millis(8));
                    return;
                }
                Err(e) => {
                    self.error = Some(e.to_string());
                    self.pause();
                    ui.ctx().request_repaint();
                    return;
                }
            }
        }
        ui.ctx().request_repaint();
    }
}
