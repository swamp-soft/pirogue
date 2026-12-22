//! One in-app gesture. Coordinates move through desktop pixels so source
//! and destination can use different display scales and negative origins.
use super::{Context, Id, Page, Pos2, Windows, egui, minimized};
use crate::ui::{
    saved::Spot,
    style::{mix, strong},
};
#[cfg(test)]
use egui::pos2;
use egui::{Rect, Stroke, StrokeKind, vec2};

#[derive(Clone, Copy, Debug)]
pub(super) struct Bounds {
    pixels: Rect,
    scale: f32,
}

impl Bounds {
    pub fn read(ctx: &Context) -> Option<Self> {
        let rect = ctx.input(|i| {
            (i.viewport().minimized != Some(true))
                .then_some(i.viewport().inner_rect)
                .flatten()
        })?;
        if !rect.is_positive() || !rect.is_finite() {
            return None;
        }
        let scale = ctx.pixels_per_point();
        Some(Self {
            pixels: Rect::from_min_max(rect.min * scale, rect.max * scale),
            scale,
        })
    }
    pub fn size(self) -> [f32; 2] {
        let s = self.pixels.size() / self.scale;
        [s.x.clamp(560., 1360.), s.y.clamp(420., 850.)]
    }
    fn local(self, p: Pos2) -> Pos2 {
        ((p - self.pixels.min) / self.scale).to_pos2()
    }
    fn desktop(self, p: Pos2) -> Pos2 {
        self.pixels.min + p.to_vec2() * self.scale
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Target {
    New(Option<Spot>),
    Window(Id, usize),
}

pub(super) struct Drag {
    source: Id,
    tab: u64,
    target: Option<Target>,
}

impl Windows {
    /// Moving a window doesn't draw it again, so its last frame may have seen
    /// it somewhere else. Draw every window now, and each one's bounds are
    /// right by the time the tab gets there.
    pub(super) fn start_drag(&mut self, ctx: &Context, source: Id, tab: u64) {
        self.drag = Some(Drag {
            source,
            tab,
            target: None,
        });
        for w in &self.live {
            ctx.request_repaint_of(w.id);
        }
    }
    pub(super) fn drag_escape(&mut self, ctx: &Context) {
        if self.drag.is_some()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.drag = None;
            for w in &self.live {
                ctx.request_repaint_of(w.id);
            }
        }
    }
    pub(super) fn destination(&self, ctx: &Context, from: usize, local: Pos2) -> Option<Target> {
        let source = &self.live[from];
        let same = || {
            let strip = &source.app.terminals.movement;
            strip
                .strip
                .filter(|row| row.expand(14.).contains(local))
                .map(|_| Target::Window(source.id, strip.insertion(local)))
        };
        let Some(origin) = source.bounds else {
            return same();
        };
        let p = origin.desktop(local);
        let Some(w) = self
            .live
            .iter()
            .filter(|w| w.bounds.is_some_and(|b| b.pixels.contains(p)))
            // A minimized window isn't drawn, so it keeps its last bounds.
            .filter(|w| !minimized(ctx, w.id))
            .max_by_key(|w| w.front)
        else {
            let gap = origin.pixels.distance_to_pos(p) / origin.scale;
            return (gap > 26.).then_some(Target::New(Some(Spot {
                corner: p / origin.scale - vec2(90., 68.),
                scale: origin.scale,
            })));
        };
        if w.id == source.id {
            return same();
        }
        if !w.available(1) {
            return None;
        }
        let index = if w.app.page == Page::Terminal {
            w.app.terminals.movement.insertion(w.bounds?.local(p))
        } else {
            usize::MAX
        };
        Some(Target::Window(w.id, index))
    }
    pub(super) fn track_drag(&mut self, ctx: &Context, index: usize) {
        let Some(d) = self.drag.as_ref() else {
            return;
        };
        let source = d.source;
        let tab = d.tab;
        let old = d.target;
        let id = self.live[index].id;
        if source == id {
            let (pointer, down, released) = ctx.input(|i| {
                (
                    i.pointer.interact_pos().or(i.pointer.latest_pos()),
                    i.pointer.primary_down(),
                    i.pointer.primary_released(),
                )
            });
            let target = pointer.and_then(|p| self.destination(ctx, index, p));
            if target != old || !down {
                for t in [old, target].into_iter().flatten() {
                    if let Target::Window(w, _) = t {
                        ctx.request_repaint_of(w);
                    }
                }
            }
            if !down || !self.live[index].available(0) {
                self.drag = None;
                if released && let Some(dest) = target {
                    self.move_tab(ctx, index, tab, dest);
                }
                return;
            }
            self.drag.as_mut().unwrap().target = target;
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
            let p = self.live[index].app.theme.paint();
            if let Some(point) = pointer {
                let title = match target {
                    Some(Target::New(_)) => "New window",
                    Some(Target::Window(w, _)) if w != source => "Move tab",
                    _ => self.live[index]
                        .app
                        .terminals
                        .title_for(tab)
                        .unwrap_or("Move tab"),
                };
                let painter = ctx.layer_painter(egui::LayerId::new(
                    egui::Order::Tooltip,
                    egui::Id::unique("move-tab"),
                ));
                let label =
                    painter.layout_no_wrap(title.chars().take(32).collect(), strong(13.), p.text);
                let r = Rect::from_min_size(point + vec2(12., 14.), label.size() + vec2(20., 12.));
                painter.rect_filled(r, 6., p.raised);
                painter.rect_stroke(r, 6., Stroke::new(1_f32, p.accent), StrokeKind::Inside);
                painter.galley(r.min + vec2(10., 6.), label, p.text);
            }
        }
        if let Some(Target::Window(dest, at)) = self.drag.as_ref().and_then(|d| d.target)
            && dest == id
        {
            let a = &self.live[index].app;
            let p = a.theme.paint();
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Tooltip,
                egui::Id::unique("drop-tab"),
            ));
            if id != source {
                painter.rect_stroke(
                    ctx.content_rect().shrink(3.),
                    8.,
                    Stroke::new(2_f32, p.accent),
                    StrokeKind::Inside,
                );
            }
            if let Some(mark) = a.terminals.movement.marker(at) {
                painter.rect_filled(mark.expand(2.), 3., mix(p.surface, p.accent, 0.25));
                painter.rect_filled(mark, 1., p.accent);
            }
        }
    }
}

#[test]
fn cross_monitor_coordinates_round_trip_without_using_primary_scale() {
    let src = Bounds {
        pixels: Rect::from_min_size(pos2(-1920., -110.), vec2(1540., 930.)),
        scale: 1.25,
    };
    let dest = Bounds {
        pixels: Rect::from_min_size(pos2(24., 10.), vec2(1280., 740.)),
        scale: 2.,
    };
    let original = pos2(1664., 228.);
    let pixel = src.desktop(original);
    assert_eq!(pixel, pos2(160., 175.));
    let target = dest.local(pixel);
    assert_eq!(target, pos2(68., 82.5));
    assert_eq!(src.local(dest.desktop(target)), original);
}
