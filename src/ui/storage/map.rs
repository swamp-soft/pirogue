//! Binary treemap. Each split follows the longer edge and approaches half
//! the remaining weight. Group tiny entries instead of dropping their area.
use crate::ui::{
    style::{Paint, mix, sans, strong},
    widgets as w,
};
use eframe::egui::{Color32, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use pirogue::{
    disk::{Id, Kind, Metric, Scan},
    files::{bytes, counted, label},
};

const VISIBLE: usize = 160;

struct Weight {
    key: Option<Id>,
    value: u64,
}
fn partition(entries: &[Weight], rect: Rect, tiles: &mut Vec<(Rect, Option<Id>, u64)>) {
    if entries.is_empty() {
        return;
    }
    if entries.len() == 1 {
        let w = &entries[0];
        tiles.push((rect, w.key, w.value));
        return;
    }
    let total = entries.iter().map(|w| w.value as f64).sum::<f64>();
    if total <= 0. {
        return;
    }
    let mut mid = 1;
    let mut amount = entries[0].value as f64;
    while mid + 1 < entries.len() {
        let next = amount + entries[mid].value as f64;
        if (next - total * 0.5).abs() >= (amount - total * 0.5).abs() {
            break;
        }
        amount = next;
        mid += 1;
    }
    let axis = usize::from(rect.height() > rect.width());
    let at = rect.min[axis] + rect.size()[axis] * (amount / total) as f32;
    let mut a = rect;
    let mut b = rect;
    a.max[axis] = at;
    b.min[axis] = at;
    partition(&entries[..mid], a, tiles);
    partition(&entries[mid..], b, tiles);
}
pub(super) enum Action {
    Enter(Id),
    Pick(Id),
    None,
}
pub(super) fn color(p: Paint, key: Id) -> Color32 {
    [
        p.accent,
        p.blue,
        p.purple,
        p.amber,
        p.rose,
        mix(p.accent, p.blue, 0.45),
        mix(p.rose, p.purple, 0.5),
    ][key as usize % 7]
}
pub(super) fn show(
    ui: &mut Ui,
    p: Paint,
    scan: &Scan,
    rows: &super::index::Rows,
    metric: Metric,
    selected: Option<Id>,
) -> Action {
    let mut weights = Vec::new();
    let mut remaining = rows.total;
    for &id in rows.ids.iter().take(VISIBLE) {
        let value = scan.node(id).bytes(metric);
        if value == 0 {
            break;
        }
        weights.push(Weight {
            key: Some(id),
            value,
        });
        remaining = remaining.saturating_sub(value);
    }
    if remaining > 0 {
        weights.push(Weight {
            key: None,
            value: remaining,
        });
    }
    let rect = ui.available_rect_before_wrap();
    let mut tiles = Vec::with_capacity(weights.len());
    partition(&weights, rect, &mut tiles);
    if tiles.is_empty() {
        w::empty(
            ui,
            p,
            super::Icon::Grid,
            "No mapped bytes",
            "Try logical size or open another folder.",
        );
        return Action::None;
    }
    let mut action = Action::None;
    for (index, (area, key, value)) in tiles.into_iter().enumerate() {
        let tile = area.shrink(1.5);
        if tile.width() < 1. || tile.height() < 1. {
            continue;
        }
        let response = ui.interact(tile, ui.scope_id().with(index), Sense::click());
        let c = key.map_or(p.quiet, |id| color(p, id));
        let active = key.is_some() && key == selected;
        let hover = response.hovered();
        let fill = mix(
            p.surface,
            c,
            if active {
                0.37
            } else if hover {
                0.32
            } else {
                0.21
            },
        );
        let line = mix(p.surface, c, if active || hover { 1.0 } else { 0.55 });
        let radius = tile.width().min(tile.height()).min(48.) / 7.;
        ui.painter().rect(
            tile,
            radius,
            fill,
            Stroke::new(if active { 2_f32 } else { 1_f32 }, line),
            StrokeKind::Inside,
        );
        let name = key.map_or_else(
            || {
                counted(
                    rows.matches.saturating_sub(VISIBLE),
                    "more item",
                    "more items",
                )
            },
            |id| label(scan.node(id).name()),
        );
        let share = value as f64 / rows.total.max(1) as f64;
        let is_dir = key.is_some_and(|id| scan.node(id).kind == Kind::Directory);
        if tile.width() > 54. && tile.height() > 22. {
            let large = tile.width() > 165. && tile.height() > 84.;
            let margin = if large { 13. } else { 6. };
            let pad = tile.shrink(margin);
            let name_box =
                Rect::from_min_size(pad.min, vec2(pad.width(), if large { 23. } else { 16. }))
                    .intersect(tile);
            w::cell(
                ui,
                name_box,
                &name,
                strong(if large { 16. } else { 12.5 }),
                p.text,
            );
            if tile.height() > 47. {
                let info = if tile.width() > 155. {
                    format!("{}   ·   {:.1}%", bytes(value), share * 100.)
                } else {
                    bytes(value)
                };
                w::cell(
                    ui,
                    name_box.translate(vec2(0., if large { 25. } else { 18. })),
                    &info,
                    sans(if large { 14. } else { 12. }),
                    p.text,
                );
            }
            if large
                && is_dir
                && let Some(id) = key
            {
                let r = Rect::from_two_pos(pos2(pad.left(), pad.bottom() - 19.), pad.max);
                w::cell(
                    ui,
                    r,
                    &counted(scan.node(id).files, "file", "files"),
                    sans(12.),
                    p.secondary,
                );
            }
        }
        if let Some(id) = key {
            if response.clicked() {
                action = if is_dir {
                    Action::Enter(id)
                } else {
                    Action::Pick(id)
                };
            }
            response
                .on_hover_cursor(eframe::egui::CursorIcon::PointingHand)
                .on_hover_ui(|ui| {
                    ui.label(label(&scan.path(id)));
                    ui.label(format!(
                        "{} allocated   ·   {} logical",
                        bytes(scan.node(id).bytes(Metric::Allocated)),
                        bytes(scan.node(id).bytes(Metric::Logical))
                    ));
                    w::caption(
                        ui,
                        p,
                        if is_dir {
                            "Click to open"
                        } else {
                            "Click to select"
                        },
                    );
                });
        } else {
            response.on_hover_text(format!("{name}   ·   {}", bytes(value)));
        }
    }
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn conserves_weight_across_aspect_ratios() {
        let weights: Vec<_> = (1..=80)
            .rev()
            .map(|n| Weight {
                key: Some(n),
                value: u64::from(n),
            })
            .collect();
        for (width, height) in [(800., 300.), (300., 900.), (640., 640.)] {
            let rect = Rect::from_min_size(pos2(0., 0.), vec2(width, height));
            let mut out = vec![];
            partition(&weights, rect, &mut out);
            assert_eq!(out.len(), 80);
            for (i, (r, _, weight)) in out.iter().enumerate() {
                assert!(rect.contains_rect(*r));
                assert!((r.area() / rect.area() - *weight as f32 / 3240.).abs() < 1e-5);
                for (other, ..) in &out[..i] {
                    assert!(!r.intersect(*other).is_positive());
                }
            }
        }
    }
}
