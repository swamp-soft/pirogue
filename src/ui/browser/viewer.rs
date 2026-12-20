use super::{
    gpu::{Draw, Gpu},
    motion::Motion,
    reading::Reading,
};
use crate::ui::{
    icon::Icon,
    style::{Paint, strong},
    widgets::{self as w, Tone},
};
use eframe::egui::{self, Align, Key, Layout, Rect, Sense, Ui, Vec2, pos2, vec2};
use glam::{Mat3, Mat4, Quat, Vec3, camera::rh::proj::opengl};
use pirogue::{
    files::{bytes, clean, counted, label},
    job::Job,
    preview::{self, Content, Mode, Source, document::Document, scene::Scene},
};
use std::{path::PathBuf, sync::Arc, time::Duration};

pub(super) struct Viewer {
    pub path: PathBuf,
    /// A platform handoff requested from the toolbar, taken by the browser.
    #[cfg(not(target_arch = "wasm32"))]
    pub handoff: Option<pirogue::apps::handoff::Handoff>,
    mode: Mode,
    job: Option<Job<(Show, u64)>>,
    state: Option<Show>,
    size: u64,
    reading: Reading,
    camera: Camera,
}
enum Show {
    Text(Source),
    Document(Document),
    Image {
        tex: egui::TextureHandle,
        original: [u32; 2],
        page: Option<(u32, u32)>,
    },
    Video(Box<Motion>),
    Model(Arc<Scene>, Box<[Vec3]>),
    Error(String),
}
struct Camera {
    zoom: f32,
    pan: Vec2,
    yaw: f32,
    pitch: f32,
    mode: i32,
}
impl Default for Camera {
    fn default() -> Self {
        Self {
            zoom: 1.,
            pan: Vec2::ZERO,
            yaw: -0.55,
            pitch: 0.30,
            mode: 0,
        }
    }
}
impl Camera {
    fn zoom_by(&mut self, factor: f32, mouse: Vec2) {
        let old = self.zoom;
        self.zoom = (old * factor).clamp(0.06, 40.);
        self.pan = mouse + (self.pan - mouse) * (self.zoom / old);
    }
    fn interact(&mut self, ui: &mut Ui, rect: Rect, model: bool) {
        let r = ui.allocate_rect(rect, Sense::click_and_drag());
        let shifted = ui.input(|i| i.modifiers.shift);
        if r.double_clicked() {
            *self = Self::default();
        }
        if r.dragged() {
            let d = r.drag_delta();
            if model && r.dragged_by(egui::PointerButton::Primary) && !shifted {
                self.yaw = (self.yaw + d.x * 0.009).rem_euclid(std::f32::consts::TAU);
                self.pitch = (self.pitch + d.y * 0.009).clamp(-1.565, 1.565);
            } else {
                self.pan += d;
            }
        }
        if r.hovered() {
            let scale = ui.input(|i| i.zoom_delta() * (i.smooth_scroll_delta.y * 0.0026).exp());
            if scale.is_finite() && scale != 1. {
                self.zoom_by(
                    scale,
                    r.hover_pos().unwrap_or(rect.center()) - rect.center(),
                );
            }
            ui.ctx().set_cursor_icon(if r.dragged() {
                egui::CursorIcon::Grabbing
            } else {
                egui::CursorIcon::Grab
            });
        }
        let limit = rect.size() * self.zoom.max(1.);
        self.pan = self.pan.clamp(-limit, limit);
    }
    /// Reduce the mesh to at most 8,000 points off the UI thread. Corners
    /// of each occupied cell's tight bounding box enclose all its triangles'
    /// vertices. Perspective projection remains conservative at every
    /// rotation because all boxes stay in front of the near plane.
    fn coverage(scene: &Scene) -> Box<[Vec3]> {
        const GRID: usize = 10;
        let points = scene.vertices.iter().map(|v| Vec3::from_slice(v));
        if scene.vertices.len() <= GRID.pow(3) * 8 {
            return points.collect();
        }
        let mut bins =
            vec![(Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)); GRID.pow(3)];
        for point in points {
            let [x, y, z] = point
                .to_array()
                .map(|v| (((v + 1.) * (GRID as f32 / 2.)) as usize).min(GRID - 1));
            let (lo, hi) = &mut bins[(z * GRID + y) * GRID + x];
            *lo = lo.min(point);
            *hi = hi.max(point);
        }
        let mut corners = Vec::new();
        for (lo, hi) in bins {
            if !lo.is_finite() {
                continue;
            }
            for x in [lo.x, hi.x] {
                for y in [lo.y, hi.y] {
                    for z in [lo.z, hi.z] {
                        corners.push(Vec3::new(x, y, z));
                    }
                }
            }
        }
        corners.into_boxed_slice()
    }

    fn projection(&self, r: Rect, coverage: &[Vec3]) -> (Mat4, Mat3) {
        let aspect = r.width() / r.height().max(1.);
        let clip = opengl::perspective(38_f32.to_radians(), aspect, 0.1, 16.);
        let view = Mat4::from_translation(Vec3::new(0., 0., -3.65));
        let rotation = Quat::from_rotation_x(self.pitch) * Quat::from_rotation_y(self.yaw);
        let transform = clip * view * Mat4::from_quat(rotation);
        let mut extent = 0.01_f32;
        for &point in coverage {
            let v = transform.project_point3(point);
            extent = extent.max(v.x.abs()).max(v.y.abs());
        }
        let zoom = self.zoom * (0.86 / extent).min(5.0);
        let pan = Mat4::from_translation(Vec3::new(
            2. * self.pan.x / r.width(),
            -2. * self.pan.y / r.height(),
            0.,
        ));
        let scale = Mat4::from_scale(Vec3::new(zoom, zoom, 1.));
        (pan * scale * transform, Mat3::from_quat(rotation))
    }
}

impl Viewer {
    pub fn open(ctx: &egui::Context, path: PathBuf, mode: Mode) -> Self {
        let src = path.clone();
        let max = ctx.input(|i| i.max_texture_side);
        let ctx = ctx.clone();
        let job = Job::start("local preview", move |ctl| {
            let preview = preview::load(&src, mode, max, ctl)?;
            let state = match preview.content {
                Content::Text(t) => Show::Text(t),
                Content::Document(d) => Show::Document(d),
                Content::Picture(pic) => {
                    let (w, h) = pic.pixels.dimensions();
                    let pixels = egui::ColorImage::from_rgba_unmultiplied(
                        [w as usize, h as usize],
                        &pic.pixels,
                    );
                    ctl.check()?;
                    let tex = ctx.load_texture(
                        "local image",
                        pixels,
                        egui::TextureOptions::LINEAR
                            .with_mipmap_mode(Some(egui::TextureFilter::Linear)),
                    );
                    Show::Image {
                        tex,
                        original: pic.original,
                        page: pic.pages,
                    }
                }
                Content::Video(v) => Show::Video(Box::new(Motion::new(v))),
                Content::Model(scene) => {
                    let coverage = Camera::coverage(&scene);
                    Show::Model(Arc::new(scene), coverage)
                }
            };
            Ok((state, preview.size))
        });
        let mut reading = Reading::new();
        if let Mode::Source(n) = mode
            && n > 0
        {
            reading.target = Some(n);
        }
        Self {
            path,
            #[cfg(not(target_arch = "wasm32"))]
            handoff: None,
            mode,
            job: Some(job),
            state: None,
            size: 0,
            reading,
            camera: Camera::default(),
        }
    }

    pub fn wants_gpu(&self) -> bool {
        matches!(self.state, Some(Show::Model(..) | Show::Video(_)))
    }
    pub fn ready(&self) -> bool {
        match &self.state {
            None => false,
            Some(Show::Video(v)) => v.ready(),
            _ => true,
        }
    }
    pub fn pause(&mut self) {
        if let Some(Show::Video(v)) = &mut self.state {
            v.pause();
        }
    }
    pub fn info(&self) -> String {
        let info = match &self.state {
            Some(Show::Text(s)) => {
                let note = if s.partial { "   ·   Partial" } else { "" };
                if s.hex {
                    return format!("Hex{note}   ·   {}", bytes(self.size));
                }
                format!("{}{note}", counted(s.lines.len(), "line", "lines"))
            }
            Some(Show::Image {
                original: [w, h],
                page,
                tex,
            }) => {
                if let Some((at, n)) = page {
                    format!("Page {at} of {n}")
                } else if tex.resolution() != [*w as usize, *h as usize] {
                    format!("{w} × {h}   ·   Scaled preview")
                } else {
                    format!("{w} × {h}")
                }
            }
            Some(Show::Document(d)) => format!("{} blocks   ·   Text preview", d.blocks.len()),
            Some(Show::Video(v)) => format!(
                "{} × {}   ·   {}   ·   {:.2} fps   ·   Silent",
                v.video.original[0],
                v.video.original[1],
                v.video.codec.to_uppercase(),
                v.video.fps
            ),
            Some(Show::Model(s, _)) => format!(
                "{} triangles   ·   Drag to orbit   ·   Shift + drag to pan",
                s.triangles()
            ),
            Some(Show::Error(_)) => return "Preview unavailable".into(),
            None => return "Loading preview…".into(),
        };
        format!("{info}   ·   {}", bytes(self.size))
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        p: Paint,
        gpu: &Gpu,
        full: Option<&mut bool>,
        keyboard: bool,
    ) -> bool {
        if let Some(res) = Job::poll(&mut self.job) {
            self.state = Some(match res {
                Ok((value, size)) => {
                    self.size = size;
                    value
                }
                Err(e) => Show::Error(clean(&e.to_string())),
            });
        }
        if self.job.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(35));
        }
        let narrow = ui.available_width() < 640.;
        let mut close = false;
        let mut mode = None;
        let mut one_to_one = false;
        let name = clean(&self.path.file_name().unwrap_or_default().to_string_lossy());
        ui.horizontal(|ui| {
            if w::tool(ui, p, Icon::Close, "Close preview   Esc").clicked() {
                close = true;
            }
            let copy = ui.available_width() > 420.;
            let external = cfg!(not(target_arch = "wasm32")) && ui.available_width() > 520.;
            let buttons =
                usize::from(copy) + 2 * usize::from(external) + usize::from(full.is_some());
            let text = ui.available_width() - 48. * buttons as f32 - 3.;
            let (r, resp) =
                ui.allocate_exact_size(vec2(text.max(50.), 30.), Sense::click_and_drag());
            w::cell(ui, r, &name, strong(15.), p.text);
            resp.dnd_set_drag_payload(self.path.clone());
            resp.on_hover_text(label(&self.path));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(full) = full
                    && w::tool(
                        ui,
                        p,
                        if *full { Icon::Panel } else { Icon::Maximize },
                        "Toggle file list   F11",
                    )
                    .clicked()
                {
                    *full = !*full;
                }
                if copy && w::tool(ui, p, Icon::Copy, "Copy full path").clicked() {
                    crate::ui::copy::text(ui.ctx(), label(&self.path));
                }
                #[cfg(not(target_arch = "wasm32"))]
                if external {
                    use pirogue::apps::handoff::{FILE_MANAGER, Handoff};
                    if w::tool(ui, p, Icon::Folder, &format!("Show in {FILE_MANAGER}")).clicked() {
                        self.handoff = Some(Handoff::Reveal);
                    }
                    if w::tool(ui, p, Icon::External, "Open in default app").clicked() {
                        self.handoff = Some(Handoff::Open);
                    }
                }
            });
        });
        ui.separator();
        ui.spacing_mut().item_spacing.x = 4.;
        if self.state.is_some() {
            ui.horizontal(|ui| match self.state.as_ref().expect("visible preview") {
                Show::Text(t) => {
                    if w::switch(ui, p, !t.hex, "Source").clicked() && t.hex {
                        mode = Some(Mode::Source(0));
                    }
                    if w::switch(ui, p, t.hex, "Hex").clicked() && !t.hex {
                        mode = Some(Mode::Hex);
                    }
                    if !matches!(self.mode, Mode::Auto)
                        && w::switch(ui, p, false, "Preview").clicked()
                    {
                        mode = Some(Mode::Auto);
                    }
                    if self.reading.target.is_some()
                        && !narrow
                        && w::tool(ui, p, Icon::Search, "Jump to match").clicked()
                    {
                        self.reading.jump = true;
                    }
                    self.controls(ui, p, None);
                }
                Show::Document(_) => {
                    w::switch(ui, p, true, "Read");
                    let ext = self
                        .path
                        .extension()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_ascii_lowercase();
                    if matches!(ext.as_str(), "md" | "mdown" | "markdown" | "rtf")
                        && w::switch(ui, p, false, "Source").clicked()
                    {
                        mode = Some(Mode::Source(0));
                    }
                    self.controls(ui, p, None);
                }
                Show::Image { page, tex, .. } => {
                    if let Some((at, total)) = page {
                        let previous = ui
                            .add_enabled_ui(*at > 1, |ui| {
                                w::tool(ui, p, Icon::Back, "Previous page   Left")
                            })
                            .inner
                            .clicked();
                        w::label(ui, p, format!("{at} / {total}"));
                        let next = ui
                            .add_enabled_ui(at < total, |ui| {
                                w::tool(ui, p, Icon::Next, "Next page   Right")
                            })
                            .inner
                            .clicked();
                        if *at > 1
                            && (previous || keyboard && ui.input(|i| i.key_pressed(Key::ArrowLeft)))
                        {
                            mode = Some(Mode::Page(at - 1));
                        }
                        if at < total
                            && (next || keyboard && ui.input(|i| i.key_pressed(Key::ArrowRight)))
                        {
                            mode = Some(Mode::Page(at + 1));
                        }
                    } else {
                        w::caption(
                            ui,
                            p,
                            format!("{} × {}", tex.resolution()[0], tex.resolution()[1]),
                        );
                    }
                    self.controls(ui, p, Some(&mut one_to_one));
                }
                Show::Model(..) => {
                    for (i, name) in ["Solid", "Edges", "Normals"].into_iter().enumerate() {
                        if (!narrow || i < 2)
                            && w::switch(ui, p, self.camera.mode == i as i32, name).clicked()
                        {
                            self.camera.mode = i as i32;
                        }
                    }
                    self.controls(ui, p, None);
                }
                Show::Error(_) => {
                    if w::action(ui, p, Icon::Reload, "Retry", Tone::Normal).clicked() {
                        mode = Some(self.mode);
                    }
                    if w::switch(ui, p, false, "Hex").clicked() {
                        mode = Some(Mode::Hex);
                    }
                }
                Show::Video(_) => (),
            });
        }
        let rect = ui.available_rect_before_wrap();
        if let Some(m) = mode {
            *self = Self::open(ui.ctx(), self.path.clone(), m);
            ui.ctx().request_repaint();
            return close;
        }
        if rect.height() < 20. || rect.width() < 40. {
            return close;
        }
        let mut body = w::area(ui, "content", rect);
        let err = match &mut self.state {
            None => {
                w::busy(&mut body, p, "Loading preview…");
                None
            }
            Some(Show::Error(e)) => {
                w::empty(&mut body, p, Icon::File, "Preview unavailable", e);
                None
            }
            Some(Show::Text(s)) => {
                self.reading.source(&mut body, p, s, self.camera.zoom);
                None
            }
            Some(Show::Document(d)) => {
                self.reading.document(&mut body, p, d, self.camera.zoom);
                None
            }
            Some(Show::Image { tex, .. }) => {
                self.camera.interact(&mut body, rect, false);
                let size = tex.resolution_vec2();
                if one_to_one {
                    let fit = (rect.width() / size.x).min(rect.height() / size.y);
                    self.camera.zoom = (1. / (fit * ui.ctx().pixels_per_point())).clamp(0.06, 40.);
                    self.camera.pan = Vec2::ZERO;
                }
                let scale = (rect.width() / size.x).min(rect.height() / size.y) * self.camera.zoom;
                let dst = Rect::from_center_size(rect.center() + self.camera.pan, size * scale);
                body.painter().image(
                    tex.id(),
                    dst,
                    Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
                    egui::Color32::WHITE,
                );
                None
            }
            Some(Show::Video(video)) => {
                video.show(&mut body, p, gpu, keyboard);
                None
            }
            Some(Show::Model(scene, coverage)) => {
                self.camera.interact(&mut body, rect, true);
                let (mvp, rotation) = self.camera.projection(rect, coverage);
                let draw = Draw::Model {
                    data: scene.clone(),
                    mvp,
                    rotation,
                    mode: self.camera.mode,
                };
                gpu.show(&body, rect, draw).err()
            }
        };
        if let Some(e) = err {
            self.state = Some(Show::Error(e))
        }
        close
    }
    fn controls(&mut self, ui: &mut Ui, p: Paint, native: Option<&mut bool>) {
        let width = ui.available_width();
        let text = matches!(self.state, Some(Show::Text(_) | Show::Document(_)));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if w::tool(ui, p, Icon::Fit, "Reset view").clicked() {
                self.camera = Camera::default();
                self.reading.jump = true;
            }
            if width > 138. {
                if w::switch(ui, p, false, "+")
                    .on_hover_text("Zoom in")
                    .clicked()
                {
                    self.camera.zoom_by(1.25, Vec2::ZERO);
                }
                w::label(ui, p, format!("{:.0}%", self.camera.zoom * 100.));
                if w::switch(ui, p, false, "−")
                    .on_hover_text("Zoom out")
                    .clicked()
                {
                    self.camera.zoom_by(0.8, Vec2::ZERO);
                }
            }
            if width > 205.
                && let Some(scale) = native
                && w::switch(ui, p, false, "1:1").clicked()
            {
                *scale = true;
                self.camera.pan = Vec2::ZERO;
            }
        });
        if text {
            self.camera.zoom = self.camera.zoom.clamp(0.65, 2.5);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_orbits_the_mesh_shift_pans_and_zoom_stays_under_the_pointer() {
        use egui::{CentralPanel, Context, Event, Modifiers, PointerButton, Pos2, RawInput};
        let ctx = Context::default();
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(640., 420.));
        let mut camera = Camera::default();
        let frame = |camera: &mut Camera, modifiers, mut events: Vec<Event>| {
            events.insert(0, Event::ModifiersChanged(modifiers));
            let _ = crate::ui::style::headless(
                &ctx,
                RawInput {
                    screen_rect: Some(rect),
                    events,
                    ..Default::default()
                },
                |ui| {
                    CentralPanel::default().show(ui, |ui| {
                        camera.interact(ui, ui.max_rect(), true);
                    });
                },
            );
        };
        let origin = rect.center();
        let button = |pos, pressed, modifiers| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers,
        };
        let off = Modifiers::NONE;
        frame(&mut camera, off, vec![Event::PointerMoved(origin)]);
        frame(&mut camera, off, vec![button(origin, true, off)]);
        let next = origin + vec2(67., 22.);
        frame(&mut camera, off, vec![Event::PointerMoved(next)]);
        let angles = (camera.yaw, camera.pitch);
        assert!(angles.0 > 0. && angles.0 < 0.1 && angles.1 > 0.45);
        assert_eq!(camera.pan, Vec2::ZERO);
        let diff = vec2(13., -20.);
        let pos = next + diff;
        frame(
            &mut camera,
            Modifiers::SHIFT,
            vec![Event::PointerMoved(pos)],
        );
        assert_eq!((camera.yaw, camera.pitch), angles);
        assert_eq!(camera.pan, diff);
        frame(&mut camera, off, vec![button(pos, false, off)]);
        let from_center = pos - origin;
        let before = (from_center - camera.pan) / camera.zoom;
        frame(&mut camera, off, vec![Event::Zoom(1.5)]);
        assert!(camera.zoom > 1.);
        let after = (from_center - camera.pan) / camera.zoom;
        assert!((after - before).length() < 0.01);
    }

    #[test]
    fn model_fits_after_orbit_and_aspect_changes() {
        // Thin sheet with strongly angle-dependent projected extents.
        // Exercise both the exact and bounded paths.
        for count in [64, 16384] {
            let mut model = Scene::default();
            for i in 0..count {
                let (y, x) = (i as f32 * std::f32::consts::TAU / count as f32).sin_cos();
                let mut v = [0.; 9];
                v[..3].copy_from_slice(&[x, y * 0.17, y * 0.035]);
                model.vertices.push(v);
            }
            let points = Camera::coverage(&model);
            assert!(points.len() <= 8000);
            for (yaw, pitch) in [(0., 0.), (1.35, 0.95), (4., -1.5)] {
                let c = Camera {
                    yaw,
                    pitch,
                    ..Default::default()
                };
                for size in [vec2(300., 800.), vec2(800., 300.), vec2(390., 390.)] {
                    let (m, _) = c.projection(Rect::from_min_size(pos2(0., 0.), size), &points);
                    let mut far = 0_f32;
                    for v in &model.vertices {
                        let projected = m.project_point3(Vec3::from_slice(v));
                        assert!(projected.is_finite() && projected.z.abs() < 1.);
                        far = far.max(projected.x.abs()).max(projected.y.abs());
                    }
                    assert!((0.32..=0.861).contains(&far), "bad fit at {size:?}: {far}");
                }
            }
        }
    }
}
