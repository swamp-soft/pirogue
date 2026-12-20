//! Small icons drawn in the same physical grid as the surrounding controls.
use eframe::egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, vec2};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Terminal,
    Lanes,
    Folder,
    Search,
    Disk,
    Apps,
    Palette,
    Command,
    Plus,
    Close,
    Back,
    Next,
    Up,
    Down,
    Reload,
    Copy,
    Paste,
    Trash,
    #[cfg(windows)]
    Undo,
    Check,
    File,
    Grid,
    Sidebar,
    Chevron,
    Play,
    Pause,
    Fit,
    Panel,
    Layers,
    Maximize,
    External,
}

pub fn draw(p: &Painter, icon: Icon, center: Pos2, size: f32, c: Color32) {
    let s = size / 24.;
    let pt = |x: f32, y: f32| center + vec2(x - 12., y - 12.) * s;
    let stroke = Stroke::new((s * 1.85).max(1.15), c);
    let seg = |x, y, u, v| {
        p.line_segment([pt(x, y), pt(u, v)], stroke);
    };
    let rect = |x, y, u, v, r: f32| {
        p.rect_stroke(
            Rect::from_two_pos(pt(x, y), pt(u, v)),
            r * s,
            stroke,
            StrokeKind::Middle,
        );
    };
    let line = |a: &[[f32; 2]]| {
        p.add(Shape::line(
            a.iter().map(|[x, y]| pt(*x, *y)).collect(),
            stroke,
        ));
    };
    let circle = |x, y, r: f32| {
        p.circle_stroke(pt(x, y), s * r, stroke);
    };
    let plus = || {
        seg(5., 12., 19., 12.);
        seg(12., 5., 12., 19.);
    };
    use Icon::*;
    match icon {
        Lanes => {
            for (y, end) in [(5., 19.), (12., 15.), (19., 19.)] {
                seg(8.5, y, end, y);
                p.circle_filled(pt(4., y), 2.3 * s, c);
            }
            p.circle_stroke(pt(19., 12.), 2.6 * s, stroke);
        }
        Terminal => {
            rect(2., 4., 22., 20., 3.);
            line(&[[6., 9.], [9., 12.], [6., 15.]]);
            seg(12., 15., 17., 15.);
        }
        Folder => {
            line(&[
                [2., 18.],
                [2., 6.],
                [4., 4.],
                [9., 4.],
                [12., 7.],
                [20., 7.],
                [22., 9.],
                [22., 18.],
                [20., 20.],
                [4., 20.],
                [2., 18.],
            ]);
            seg(2., 10., 22., 10.);
        }
        Search => {
            circle(10., 10., 7.);
            seg(15., 15., 21., 21.);
        }
        Disk => {
            rect(2., 13., 22., 20., 2.);
            line(&[[2., 14.], [5., 5.], [19., 5.], [22., 14.]]);
            seg(6., 16.5, 7., 16.5);
            seg(10., 16.5, 11., 16.5);
        }
        Apps | Grid => {
            for x in [3., 14.] {
                for y in [3., 14.] {
                    rect(x, y, x + 7., y + 7., 1.5)
                }
            }
        }
        Palette => {
            circle(12., 12., 9.);
            p.add(Shape::convex_polygon(
                (0..=16)
                    .map(|i| {
                        let a = std::f32::consts::PI * i as f32 / 16.;
                        pt(12. + 9. * a.sin(), 12. + 9. * a.cos())
                    })
                    .collect(),
                c,
                Stroke::NONE,
            ));
        }
        Command => {
            line(&[[3., 7.], [8., 12.], [3., 17.]]);
            seg(12., 7., 21., 7.);
            seg(12., 12., 19., 12.);
            seg(12., 17., 21., 17.);
        }
        Plus => plus(),
        Close => {
            seg(6., 6., 18., 18.);
            seg(6., 18., 18., 6.);
        }
        Back | Next | Up | Down => {
            let t = match icon {
                Back => -1.,
                Down => 1.,
                Up => -1.,
                _ => 1.,
            };
            if matches!(icon, Up | Down) {
                seg(12., 4., 12., 20.);
                line(&[[5., 12. + t], [12., 12. + 8. * t], [19., 12. + t]]);
            } else {
                seg(4., 12., 20., 12.);
                line(&[[12. + t, 5.], [12. + 8. * t, 12.], [12. + t, 19.]]);
            }
        }
        Reload => {
            p.add(Shape::line(
                (0..=28)
                    .map(|i| {
                        let a = 0.4 + i as f32 * 5.6 / 28.;
                        pt(12. + 8. * a.cos(), 12. + 8. * a.sin())
                    })
                    .collect(),
                stroke,
            ));
            line(&[[15., 10.], [20., 10.], [20., 5.]]);
        }
        Copy => {
            rect(8., 8., 21., 21., 2.);
            line(&[[5., 16.], [3., 16.], [3., 3.], [16., 3.], [16., 5.]]);
        }
        Paste => {
            rect(5., 5., 19., 21., 2.);
            rect(9., 2., 15., 7., 2.);
            seg(9., 12., 15., 12.);
            seg(9., 16., 14., 16.);
        }
        Trash => {
            rect(6., 6., 18., 21., 2.);
            seg(3., 6., 21., 6.);
            seg(10., 3., 14., 3.);
            seg(10., 10., 10., 17.);
            seg(14., 10., 14., 17.);
        }
        #[cfg(windows)]
        Undo => {
            line(&[
                [4., 9.],
                [15., 9.],
                [20., 13.],
                [20., 17.],
                [17., 20.],
                [11., 20.],
            ]);
            line(&[[10., 3.], [4., 9.], [10., 15.]]);
        }
        Check => line(&[[4., 12.], [10., 18.], [20., 6.]]),
        File => {
            line(&[
                [6., 3.],
                [14., 3.],
                [19., 8.],
                [19., 21.],
                [5., 21.],
                [5., 3.],
                [6., 3.],
            ]);
            line(&[[13., 3.], [13., 9.], [19., 9.]]);
        }
        Sidebar | Panel => {
            rect(2., 3., 22., 21., 2.);
            let x = if icon == Sidebar { 9. } else { 15. };
            seg(x, 3., x, 21.);
        }
        Chevron => line(&[[9., 6.], [15., 12.], [9., 18.]]),
        Play => {
            p.add(Shape::convex_polygon(
                vec![pt(6., 4.), pt(20., 12.), pt(6., 20.)],
                c,
                Stroke::NONE,
            ));
        }
        Pause => {
            for x in [7., 14.] {
                p.rect_filled(Rect::from_two_pos(pt(x, 4.), pt(x + 3., 20.)), 0, c);
            }
        }
        Fit => {
            rect(3., 5., 18., 14., 2.);
            rect(8., 9., 8., 6., 1.);
        }
        External => {
            line(&[[10., 4.], [4., 4.], [4., 20.], [20., 20.], [20., 14.]]);
            seg(11., 13., 20., 4.);
            line(&[[13., 4.], [20., 4.], [20., 11.]]);
        }
        Maximize => {
            for a in [-1., 1.] {
                for b in [-1., 1.] {
                    line(&[
                        [12. + a * 4., 12. + b * 9.],
                        [12. + a * 9., 12. + b * 9.],
                        [12. + a * 9., 12. + b * 4.],
                    ]);
                }
            }
        }
        Layers => {
            line(&[[2., 8.], [12., 3.], [22., 8.], [12., 13.], [2., 8.]]);
            for y in [12., 16.] {
                line(&[[2., y], [12., y + 5.], [22., y]])
            }
        }
    }
}
