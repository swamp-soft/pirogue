use eframe::egui::{
    Color32 as Color, Context, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle,
    Visuals, vec2,
};
use pirogue::terminal::Palette;

/// One set of tokens covers terminal colors, charts, focus and navigation.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Theme {
    #[default]
    Bayou,
    Graphite,
    Dusk,
    Ember,
    Oled,
    Paper,
}
#[derive(Clone, Copy)]
pub struct Paint {
    pub name: Theme,
    pub base: Color,
    pub surface: Color,
    pub raised: Color,
    pub hover: Color,
    pub line: Color,
    pub text: Color,
    pub secondary: Color,
    pub quiet: Color,
    pub accent: Color,
    pub blue: Color,
    pub amber: Color,
    pub rose: Color,
    pub purple: Color,
    pub tint: Color,
}

pub const fn rgb(n: u32) -> Color {
    Color::from_rgb((n >> 16) as u8, (n >> 8) as u8, n as u8)
}
fn as_hex(c: Color) -> u32 {
    u32::from_be_bytes([0, c.r(), c.g(), c.b()])
}
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let blend = |x: u8, y: u8| (x as f32 * (1.0 - t) + y as f32 * t).round() as u8;
    Color::from_rgb(
        blend(a.r(), b.r()),
        blend(a.g(), b.g()),
        blend(a.b(), b.b()),
    )
}
pub fn strong(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("display".into()))
}
pub fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}
pub fn sans(size: f32) -> FontId {
    FontId::proportional(size)
}

impl Theme {
    pub const ALL: [Self; 6] = [
        Self::Bayou,
        Self::Graphite,
        Self::Dusk,
        Self::Ember,
        Self::Oled,
        Self::Paper,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Bayou => "Bayou",
            Self::Graphite => "Graphite",
            Self::Dusk => "Dusk",
            Self::Ember => "Ember",
            Self::Oled => "OLED",
            Self::Paper => "Paper",
        }
    }
    pub fn paint(self) -> Paint {
        let [
            base,
            surface,
            raised,
            hover,
            line,
            text,
            secondary,
            quiet,
            accent,
            blue,
            amber,
            rose,
            purple,
        ] = match self {
            Self::Bayou => [
                0x0b1516, 0x101f20, 0x172b2b, 0x213b39, 0x324c49, 0xf3f3de, 0xb6ccbd, 0x8fab9f,
                0xb9e678, 0x68d8cd, 0xffbd70, 0xff8879, 0xb7adf5,
            ],
            Self::Graphite => [
                0x0f1318, 0x161b22, 0x1c232c, 0x242e39, 0x2c3640, 0xecf1f6, 0xb3bfcc, 0x8e9dad,
                0x63dfce, 0x77b4ff, 0xf6bd72, 0xff8991, 0xb9a2ff,
            ],
            Self::Dusk => [
                0x141322, 0x1c1b30, 0x26253d, 0x2e2d46, 0x393958, 0xf0eefe, 0xc2c0df, 0xa09dbf,
                0xc4a5ff, 0x82c7ff, 0xffca87, 0xf894b9, 0x71dccb,
            ],
            Self::Ember => [
                0x191614, 0x221f1c, 0x302a25, 0x3b322b, 0x453c35, 0xf6eee4, 0xcfc1b2, 0xaa9d91,
                0xffad6b, 0x8fbaff, 0xe2d787, 0xff917d, 0xc3a6f8,
            ],
            Self::Oled => [
                0x000000, 0x06080a, 0x111419, 0x1a1f24, 0x293039, 0xe8edf2, 0xb2bdc8, 0x8c99aa,
                0xa5dd80, 0x80b6fd, 0xf9c466, 0xff9396, 0xc8a5ff,
            ],
            Self::Paper => [
                0xf6f7f9, 0xffffff, 0xeef2f5, 0xe3e9ef, 0xc7d1db, 0x182633, 0x3d5063, 0x53687b,
                0x006c63, 0x165997, 0x8b4c09, 0xab2841, 0x644ba3,
            ],
        }
        .map(rgb);
        Paint {
            name: self,
            base,
            surface,
            raised,
            hover,
            line,
            text,
            secondary,
            quiet,
            accent,
            blue,
            amber,
            rose,
            purple,
            tint: mix(surface, accent, 0.13),
        }
    }
    pub fn apply(self, ctx: &Context) {
        let p = self.paint();
        let mut v = if self == Self::Paper {
            Visuals::light()
        } else {
            Visuals::dark()
        };
        v.panel_fill = p.base;
        v.window_fill = p.surface;
        v.window_stroke = Stroke::new(1_f32, p.line);
        v.faint_bg_color = p.raised;
        v.extreme_bg_color = p.base;
        v.override_text_color = Some(p.text);
        v.weak_text_color = Some(p.quiet);
        v.hyperlink_color = p.blue;
        v.selection.bg_fill = mix(p.raised, p.accent, 0.33);
        v.selection.stroke = Stroke::new(1_f32, p.accent);
        v.warn_fg_color = p.amber;
        v.error_fg_color = p.rose;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1_f32, p.line);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1_f32, p.secondary);
        for (w, fill, edge, fg) in [
            (&mut v.widgets.inactive, p.raised, p.line, p.secondary),
            (&mut v.widgets.hovered, p.hover, p.quiet, p.text),
            (&mut v.widgets.active, p.tint, p.accent, p.accent),
            (&mut v.widgets.open, p.tint, p.accent, p.accent),
        ] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1_f32, edge);
            w.fg_stroke = Stroke::new(1.3_f32, fg);
            w.corner_radius = 6.into();
            w.expansion = 0.;
        }
        ctx.set_visuals(v);
        ctx.style_mut(|s| {
            s.spacing.item_spacing = vec2(8., 7.);
            s.spacing.interact_size = vec2(26., 29.);
            s.spacing.button_padding = vec2(11., 5.);
            s.spacing.indent = 17.;
            s.spacing.slider_width = 128.;
            s.spacing.scroll.bar_width = 7.;
            s.text_styles.insert(TextStyle::Body, sans(14.));
            s.text_styles.insert(TextStyle::Small, sans(12.));
            s.text_styles.insert(TextStyle::Button, strong(13.5));
            s.text_styles.insert(TextStyle::Heading, strong(22.));
            s.text_styles.insert(TextStyle::Monospace, mono(14.));
        });
    }
}
impl Paint {
    pub fn palette(self) -> Palette {
        let ansi = if self.name == Theme::Paper {
            [
                0x161f2a, 0xb62b3d, 0x167141, 0x825700, 0x1b5eb6, 0x8d3d90, 0x006d7f, 0x53616e,
                0x5a6b7c, 0xb92142, 0x02713a, 0x9e5407, 0x005bc4, 0x773ca5, 0x00737a, 0x6c7682,
            ]
        } else {
            [
                0x161c23, 0xf18288, 0x84d59a, 0xf4c076, 0x80b5fc, 0xcda6f6, 0x64d4c8, 0xd7dee7,
                0x909eb0, 0xff9da4, 0xadeda6, 0xffdb93, 0x9bc9ff, 0xdbbdff, 0x8beada, 0xf9fbff,
            ]
        };
        Palette::new(
            ansi,
            as_hex(self.text),
            as_hex(self.base),
            as_hex(self.accent),
        )
    }
}

pub fn fonts(ctx: &Context) {
    let mut defs = FontDefinitions::default();
    let sans = FontFamily::Proportional;
    let mono = FontFamily::Monospace;
    let display = FontFamily::Name("display".into());
    let bold = FontFamily::Name("bold-mono".into());
    #[cfg(windows)]
    let roots = {
        use windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
        let mut buf = [0u16; 1024];
        // SAFETY: pass a bounded output buffer, check the actual length before use.
        let n = unsafe { GetSystemWindowsDirectoryW(Some(&mut buf)) } as usize;
        if n == 0 || n >= buf.len() {
            vec![]
        } else {
            vec![std::path::PathBuf::from(String::from_utf16_lossy(&buf[..n])).join("Fonts")]
        }
    };
    #[cfg(unix)]
    let roots: Vec<std::path::PathBuf> = [
        "/usr/share/fonts/truetype/inter",
        "/usr/share/fonts/truetype/dejavu",
        "/usr/share/fonts/truetype/liberation2",
        "/usr/share/fonts/truetype/noto",
        "/usr/share/fonts/opentype/noto",
        "/usr/share/fonts/truetype/noto-cjk",
        "/usr/share/fonts/noto-cjk",
        "/usr/share/fonts/noto",
        "/usr/share/fonts/dejavu-sans-fonts",
        "/usr/share/fonts/dejavu-sans-mono-fonts",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    // Cache by file so two families can share a face without another
    // file read or atlas entry. Only fixed, system-managed paths are used.
    let mut load = |files: &[&str]| -> Option<String> {
        files.iter().find_map(|&name| {
            if defs.font_data.contains_key(name) {
                return Some(name.into());
            }
            let data = roots.iter().find_map(|dir| {
                let file = pirogue::files::regular(&dir.join(name)).ok()?;
                pirogue::files::read_limited(file, 32 * 1024 * 1024).ok()
            })?;
            defs.font_data.insert(
                name.to_owned(),
                std::sync::Arc::new(FontData::from_owned(data)),
            );
            Some(name.into())
        })
    };
    let body = load(&[
        "Inter-Regular.ttf",
        "segoeui.ttf",
        "DejaVuSans.ttf",
        "LiberationSans-Regular.ttf",
    ]);
    let head = load(&[
        "Inter-SemiBold.ttf",
        "seguisb.ttf",
        "DejaVuSans-Bold.ttf",
        "LiberationSans-Bold.ttf",
    ]);
    let fixed = load(&[
        // Prefer a matched pair. A variable Cascadia file exposes
        // only its default weight to this renderer.
        "consola.ttf",
        "CascadiaMono.ttf",
        "DejaVuSansMono.ttf",
        "LiberationMono-Regular.ttf",
    ]);
    let heavy = load(&[
        "consolab.ttf",
        "DejaVuSansMono-Bold.ttf",
        "LiberationMono-Bold.ttf",
    ]);
    let symbols = load(&["seguisym.ttf", "NotoSansSymbols2-Regular.ttf"]);
    let cjk = load(&[
        "msyh.ttc",
        "NotoSansCJK-Regular.ttc",
        "NotoSansCJKkr-Regular.otf",
    ]);
    // Keep these small fallback faces in the desktop executable. A minimal
    // Linux install may have no Hangul, Arabic or Hebrew fonts at all.
    let fallbacks: [(&str, &'static [u8]); 3] = [
        (
            "hangul",
            include_bytes!("../../resources/fonts/NanumSquareR.ttf"),
        ),
        (
            "arabic",
            include_bytes!("../../resources/fonts/NotoSansArabic-Regular.ttf"),
        ),
        (
            "hebrew",
            include_bytes!("../../resources/fonts/NotoSansHebrew-Regular.ttf"),
        ),
    ];
    for (name, data) in fallbacks {
        defs.font_data.insert(
            name.into(),
            std::sync::Arc::new(FontData::from_static(data)),
        );
    }
    for (family, font) in [(&sans, body), (&mono, fixed)] {
        let list = defs.families.get_mut(family).unwrap();
        if let Some(font) = font {
            list.insert(0, font);
        }
        list.extend(symbols.clone());
        list.extend(cjk.clone());
        list.extend(fallbacks.map(|(name, _)| name.to_owned()));
    }
    for (family, base, face) in [(display, &sans, head), (bold, &mono, heavy)] {
        let mut names = defs.families[base].clone();
        if let Some(name) = face {
            names.insert(0, name);
        }
        defs.families.insert(family, names);
    }
    ctx.set_fonts(defs);
}
