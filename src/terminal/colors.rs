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
        let mut rgb = match color {
            Color::Spec(rgb) => rgb,
            Color::Named(n) => self.get(overrides, n as usize),
            Color::Indexed(i) => self.get(overrides, usize::from(i)),
        };
        if flags.contains(Flags::DIM) {
            rgb = dim(rgb, self.get(overrides, NamedColor::Background as usize));
        }
        rgb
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
