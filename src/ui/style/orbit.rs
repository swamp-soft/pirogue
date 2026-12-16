//! Match Hogwatch's 5 by 5 OLED orbit. Move the layout and its hit targets
//! together by one physical pixel per step, including on fractional-DPI screens.
use super::Theme;
use eframe::egui::{self, Color32, Context};
use std::time::Duration;

impl Theme {
    pub fn orbit(self, ctx: &Context, elapsed: Duration) {
        let t = self.tokens();
        if !t.oled_shift {
            return;
        }
        let interval = u64::from(t.shift_interval_secs.clamp(10, 600));
        let span = 2 * t.shift_radius_px.clamp(1, 6);
        let next = interval - elapsed.as_secs() % interval;
        ctx.request_repaint_after(Duration::from_secs(next));
        let (x, y) = t.pixel_shift_px(elapsed.as_secs());
        let px = 1.0 / ctx.pixels_per_point();
        let bg = egui::Frame::NONE.fill(Color32::BLACK);
        for (edge, amount) in [
            (egui::TopBottomPanel::top("oled-north"), y),
            (egui::TopBottomPanel::bottom("oled-south"), span - y),
        ] {
            if amount > 0 {
                edge.exact_height(f32::from(amount) * px)
                    .show_separator_line(false)
                    .frame(bg)
                    .show(ctx, |_| {});
            }
        }
        for (edge, amount) in [
            (egui::SidePanel::left("oled-west"), x),
            (egui::SidePanel::right("oled-east"), span - x),
        ] {
            if amount > 0 {
                edge.exact_width(f32::from(amount) * px)
                    .resizable(false)
                    .show_separator_line(false)
                    .frame(bg)
                    .show(ctx, |_| {});
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Pos2, Rect, vec2};

    const INTERVAL: u64 = 45;
    fn position(step: u64) -> (u8, u8) {
        pirogue::themes::Theme::oled().pixel_shift_px(step * INTERVAL)
    }
    #[test]
    fn forward_and_back_without_jumps() {
        let path = (0..=48).map(position).collect::<Vec<_>>();
        assert_eq!(path[0], path[48]);
        assert_eq!(
            path.iter().collect::<std::collections::HashSet<_>>().len(),
            25
        );
        for p in path.windows(2) {
            assert_eq!(p[0].0.abs_diff(p[1].0) + p[0].1.abs_diff(p[1].1), 1);
        }
        assert_eq!(Theme::parse("oled").unwrap().paint().base, Color32::BLACK);
    }

    #[test]
    fn outer_margins_never_reflow() {
        for scale in [1., 1.25, 1.5, 2.] {
            let ctx = Context::default();
            for step in 0..=48 {
                let mut input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1120., 720.))),
                    ..Default::default()
                };
                input
                    .viewports
                    .get_mut(&egui::ViewportId::ROOT)
                    .unwrap()
                    .native_pixels_per_point = Some(scale);
                let _ = ctx.run(input, |ctx| {
                    Theme::parse("oled")
                        .unwrap()
                        .orbit(ctx, Duration::from_secs(step * INTERVAL));
                    let r = ctx.available_rect();
                    let (x, y) = position(step);
                    let actual = [
                        r.left() * scale,
                        r.top() * scale,
                        (1120. - r.width()) * scale,
                        (720. - r.height()) * scale,
                    ];
                    for (a, b) in actual.into_iter().zip([f32::from(x), f32::from(y), 4., 4.]) {
                        assert!(
                            (a - b).abs() < 0.05,
                            "scale {scale}, step {step}, {r:?}, {a} != {b}"
                        );
                    }
                });
            }
        }
    }
}
