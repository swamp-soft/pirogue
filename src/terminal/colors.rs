use alacritty_terminal::{
    term::{
        cell::Flags,
        color::{COUNT, Colors},
    },
    vte::ansi::{Color, NamedColor, Rgb},
};

/// First 16 colors are provided by the theme. The remaining ANSI palette
/// follows the xterm color cube and grayscale ramp.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Palette(pub [Rgb; COUNT]);

impl Palette {
    pub fn new(ansi: [u32; 16], fg: u32, bg: u32, cursor: u32) -> Self {
        let rgb = |n: u32| Rgb {
            r: (n >> 16) as u8,
            g: (n >> 8) as u8,
            b: n as u8,
        };
        let mut table = [rgb(0); COUNT];
        for (i, n) in ansi.into_iter().enumerate() {
            table[i] = rgb(n);
        }
        let level = |x: u8| if x == 0 { 0 } else { 55 + 40 * x };
        for i in 0..216u8 {
            table[16 + usize::from(i)] = Rgb {
                r: level(i / 36),
                g: level(i / 6 % 6),
                b: level(i % 6),
            };
        }
        for i in 0..24u8 {
            let v = 8 + i * 10;
            table[232 + usize::from(i)] = Rgb { r: v, g: v, b: v };
        }
        table[256] = rgb(fg);
        table[257] = rgb(bg);
        table[258] = rgb(cursor);
        for i in 0..8 {
            table[259 + i] = dim(table[i], rgb(bg));
        }
        table[267] = rgb(fg);
        table[268] = dim(rgb(fg), rgb(bg));
        Self(table)
    }

    pub fn get(&self, overrides: &Colors, i: usize) -> Rgb {
        overrides[i].unwrap_or(self.0[i])
    }

    pub fn resolve(&self, overrides: &Colors, color: Color, flags: Flags) -> Rgb {
        self.resolve_with(overrides, color, flags, None)
    }

    /// Like `resolve`, with colours the app picked itself (24-bit values and
    /// indices 16-255) passed through `retint` when the user asked for it.
    pub fn resolve_with(
        &self,
        overrides: &Colors,
        color: Color,
        flags: Flags,
        retint: Option<&Retint>,
    ) -> Rgb {
        let own = |rgb| retint.map_or(rgb, |r| r.map(rgb));
        let mut rgb = match color {
            Color::Spec(rgb) => own(rgb),
            Color::Named(n) => self.get(overrides, n as usize),
            Color::Indexed(i) if i >= 16 => own(self.get(overrides, usize::from(i))),
            Color::Indexed(i) => self.get(overrides, usize::from(i)),
        };
        if flags.contains(Flags::DIM) {
            rgb = dim(rgb, self.get(overrides, NamedColor::Background as usize));
        }
        rgb
    }
}

/// A colour in OKLab: perceived lightness and two opponent axes.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Lab {
    l: f32,
    a: f32,
    b: f32,
}

impl Lab {
    fn from_rgb(c: Rgb) -> Self {
        let lin = |v: u8| {
            let s = f32::from(v) / 255.;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        let (r, g, b) = (lin(c.r), lin(c.g), lin(c.b));
        let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
        let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
        let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
        Self {
            l: 0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
            a: 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
            b: 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
        }
    }
    fn to_rgb(self) -> Rgb {
        let l = self.l + 0.396_337_78 * self.a + 0.215_803_76 * self.b;
        let m = self.l - 0.105_561_346 * self.a - 0.063_854_17 * self.b;
        let s = self.l - 0.089_484_18 * self.a - 1.291_485_5 * self.b;
        let (l, m, s) = (l * l * l, m * m * m, s * s * s);
        let r = 4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s;
        let g = -1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s;
        let b = -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s;
        let gamma = |v: f32| {
            let v = v.clamp(0., 1.);
            let s = if v <= 0.003_130_8 {
                v * 12.92
            } else {
                1.055 * v.powf(1. / 2.4) - 0.055
            };
            (s * 255.).round().clamp(0., 255.) as u8
        };
        Rgb {
            r: gamma(r),
            g: gamma(g),
            b: gamma(b),
        }
    }
    fn chroma(self) -> f32 {
        self.a.hypot(self.b)
    }
}

/// Maps colours an app picked itself onto the theme, for users who want every
/// program in the theme's colours. Lightness is read as if the app drew on
/// black, then placed on the theme's own range from background to text, so a
/// light theme keeps contrast. Greys stay grey on that range. Other colours
/// take the hue of the closest theme colour and at most its colourfulness.
pub struct Retint {
    bg: Lab,
    fg: Lab,
    hues: Vec<Lab>,
    cache: std::cell::RefCell<std::collections::HashMap<u32, Rgb>>,
}

/// Below this OKLab chroma a colour reads as grey.
const GREY: f32 = 0.035;

impl Retint {
    pub fn new(palette: &Palette) -> Self {
        let hues = (1..7)
            .chain(9..15)
            .map(|i| Lab::from_rgb(palette.0[i]))
            .filter(|c| c.chroma() >= GREY)
            .collect();
        Self {
            fg: Lab::from_rgb(palette.0[NamedColor::Foreground as usize]),
            bg: Lab::from_rgb(palette.0[NamedColor::Background as usize]),
            hues,
            cache: Default::default(),
        }
    }

    pub fn map(&self, rgb: Rgb) -> Rgb {
        let key = u32::from(rgb.r) << 16 | u32::from(rgb.g) << 8 | u32::from(rgb.b);
        if let Some(&hit) = self.cache.borrow().get(&key) {
            return hit;
        }
        let out = self.compute(rgb);
        let mut cache = self.cache.borrow_mut();
        if cache.len() >= 8192 {
            cache.clear();
        }
        cache.insert(key, out);
        out
    }

    fn compute(&self, rgb: Rgb) -> Rgb {
        let c = Lab::from_rgb(rgb);
        let t = c.l.clamp(0., 1.);
        let along = |from: f32, to: f32| from + (to - from) * t;
        let l = along(self.bg.l, self.fg.l);
        let chroma = c.chroma();
        let nearest = self.hues.iter().min_by(|x, y| {
            let turn = |h: &Lab| {
                let d = (h.b.atan2(h.a) - c.b.atan2(c.a)).abs();
                d.min(std::f32::consts::TAU - d)
            };
            turn(x).total_cmp(&turn(y))
        });
        let out = match nearest {
            Some(h) if chroma >= GREY => {
                let k = chroma.min(h.chroma()) / h.chroma();
                Lab {
                    l,
                    a: h.a * k,
                    b: h.b * k,
                }
            }
            _ => Lab {
                l,
                a: along(self.bg.a, self.fg.a),
                b: along(self.bg.b, self.fg.b),
            },
        };
        out.to_rgb()
    }
}

fn dim(a: Rgb, b: Rgb) -> Rgb {
    let mix = |x: u8, y: u8| ((u16::from(x) * 3 + u16::from(y) * 2) / 5) as u8;
    Rgb {
        r: mix(a.r, b.r),
        g: mix(a.g, b.g),
        b: mix(a.b, b.b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(n: u32) -> Rgb {
        Rgb {
            r: (n >> 16) as u8,
            g: (n >> 8) as u8,
            b: n as u8,
        }
    }

    #[test]
    fn retint_keeps_theme_colours_and_moves_app_colours_onto_the_theme() {
        // A dark theme with a green accent and a light theme.
        let ansi = [
            0x000000, 0xe05561, 0x8cc265, 0xd18f52, 0x4aa5f0, 0xc162de, 0x42b3c2, 0xbbbbbb,
            0x555555, 0xff616e, 0xa5e075, 0xf0a45d, 0x4dc4ff, 0xde73ff, 0x4cd1e0, 0xffffff,
        ];
        for (fg, bg) in [(0xe6e6e6, 0x101418), (0x202428, 0xfafafa)] {
            let p = Palette::new(ansi, fg, bg, fg);
            let r = Retint::new(&p);
            let colors = Colors::default();
            let resolve = |c, retint| p.resolve_with(&colors, c, Flags::empty(), retint);
            // Theme colours and the default foreground never change.
            for named in [Color::Indexed(2), Color::Named(NamedColor::Foreground)] {
                assert_eq!(resolve(named, Some(&r)), resolve(named, None));
            }
            // White and black land on the theme's text and background.
            let close = |a: Rgb, b: Rgb| {
                (i32::from(a.r) - i32::from(b.r)).abs() <= 3
                    && (i32::from(a.g) - i32::from(b.g)).abs() <= 3
                    && (i32::from(a.b) - i32::from(b.b)).abs() <= 3
            };
            assert!(close(r.map(rgb(0xffffff)), rgb(fg)));
            assert!(close(r.map(rgb(0x000000)), rgb(bg)));
            // Without the option an app colour is untouched.
            assert_eq!(resolve(Color::Spec(rgb(0x123456)), None), rgb(0x123456));
            // A strong red keeps a red hue; a grey stays grey.
            let red = Lab::from_rgb(r.map(rgb(0xff2020)));
            assert!(red.a > 0.05 && red.a > red.b.abs(), "{red:?}");
            let grey = Lab::from_rgb(r.map(rgb(0x888888)));
            assert!(grey.chroma() < GREY);
            // Darker than the text, lighter than the background on a dark theme,
            // and the reverse on a light one.
            let (lo, hi) = (Lab::from_rgb(rgb(bg)).l, Lab::from_rgb(rgb(fg)).l);
            assert!((grey.l - lo) * (hi - grey.l) > 0.);
            // The 256-colour cube is the app's own choice too.
            assert_eq!(resolve(Color::Indexed(196), Some(&r)), r.map(p.0[196]));
        }
    }
    #[test]
    fn colors_follow_xterm_and_overrides() {
        let p = Palette::new([0; 16], 0x001020, 0, 0);
        let mut colors = Colors::default();
        assert_eq!(p.0[21], Rgb { r: 0, g: 0, b: 255 });
        assert_eq!(
            p.0[231],
            Rgb {
                r: 255,
                g: 255,
                b: 255
            }
        );
        assert_eq!(p.0[255].b, 238);
        colors[21] = Some(p.0[256]);
        assert_eq!(
            p.resolve(&colors, Color::Indexed(21), Flags::empty()).b,
            0x20
        );
    }
}
