use eframe::egui::{
    Color32 as Color, Context, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle,
    Visuals,
    theme::{DefaultStyle, StyleProvider},
    vec2,
    widget_style::{ButtonStyle, CheckboxStyle, StyleArgs},
};
use pirogue::terminal::Palette;

mod orbit;

use pirogue::themes::Rgb;
#[cfg(not(test))]
use pirogue::themes::catalog;
// Tests see the built-in themes only, whatever a developer keeps in the shared themes folder.
#[cfg(test)]
use pirogue::themes::builtin_catalog as catalog;

/// Cheap handle into the immutable per-process palette registry.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Theme(usize);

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
    pub vram: Color,
    pub claude: Color,
    pub agy: Color,
    pub codex: Color,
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
    pub const BAYOU: Self = Self(0);
    pub fn all() -> impl ExactSizeIterator<Item = Self> {
        (0..catalog().all().len()).map(Self)
    }
    fn tokens(self) -> &'static pirogue::themes::Theme {
        &catalog().all()[self.0]
    }
    pub fn name(self) -> &'static str {
        &self.tokens().name
    }
    pub fn id(self) -> &'static str {
        &self.tokens().id
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::all()
            .find(|t| s.eq_ignore_ascii_case(t.id()))
            .or_else(|| {
                // Legacy shortcuts still work. A user-defined file ID has priority.
                let alias = match s.to_ascii_lowercase().as_str() {
                    "graphite" => "midnight",
                    "dusk" => "tokyo-night",
                    "ember" => "gruvbox",
                    "paper" => "daylight",
                    _ => s,
                };
                Self::all().find(|t| {
                    t.id().eq_ignore_ascii_case(alias) || t.name().eq_ignore_ascii_case(alias)
                })
            })
    }

    pub fn paint(self) -> Paint {
        let t = self.tokens();
        let c = |Rgb(r, g, b)| Color::from_rgb(r, g, b);
        Paint {
            name: self,
            base: c(t.bg),
            surface: c(t.panel),
            raised: c(t.card),
            hover: c(t.card_hi),
            line: c(t.border),
            text: c(t.text),
            secondary: c(t.text2),
            quiet: c(t.text3),
            accent: c(t.gpu),
            blue: c(t.cpu),
            amber: c(t.warn),
            rose: c(t.crit),
            purple: c(t.ram),
            tint: c(t.row_sel),
            vram: c(t.vram),
            claude: c(t.claude),
            agy: c(t.agy),
            codex: c(t.codex),
        }
    }
    pub fn apply(self, ctx: &Context) {
        ctx.add_widget_theme::<ButtonStyle>(ButtonFont);
        ctx.add_widget_theme::<CheckboxStyle>(ButtonFont);
        let p = self.paint();
        let light = self.tokens().light;
        // egui keeps one style for light and one for dark, and follows the system between them.
        // Pin the one this theme fills in, or a system that is or turns light shows egui's own.
        ctx.set_theme(if light {
            eframe::egui::Theme::Light
        } else {
            eframe::egui::Theme::Dark
        });
        let mut v = if light {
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
        ctx.global_style_mut(|s| {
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
/// egui 0.38 draws buttons, menus and checkboxes in the body font. Use [`TextStyle::Button`].
struct ButtonFont;

impl StyleProvider<ButtonStyle> for ButtonFont {
    fn style(&mut self, args: &StyleArgs<'_>) -> ButtonStyle {
        let mut style: ButtonStyle = DefaultStyle.style(args);
        style.atom_layout.text_style.font_id = TextStyle::Button.resolve(args.style);
        style
    }
}

impl StyleProvider<CheckboxStyle> for ButtonFont {
    fn style(&mut self, args: &StyleArgs<'_>) -> CheckboxStyle {
        let mut style: CheckboxStyle = DefaultStyle.style(args);
        style.atom_layout.text_style.font_id = TextStyle::Button.resolve(args.style);
        style
    }
}

impl Paint {
    pub fn palette(self) -> Palette {
        let cyan = mix(self.blue, self.accent, 0.5);
        // airceo puts blue in the accent. Keep terminal green distinct, so
        // passes, additions and prompts still read as green beside blue.
        let (green, blue) = if self.name.id() == pirogue::themes::AIRCEO {
            (Color::from_rgb(0x6c, 0xe6, 0xa6), self.accent)
        } else {
            (self.accent, self.blue)
        };
        let mut ansi = [
            Color::BLACK,
            self.rose,
            green,
            self.amber,
            blue,
            self.purple,
            cyan,
            self.secondary,
            self.quiet,
            self.rose,
            green,
            self.amber,
            blue,
            self.purple,
            cyan,
            self.text,
        ];
        for color in &mut ansi[9..15] {
            *color = mix(*color, self.text, 0.34);
        }
        let ansi = ansi.map(as_hex);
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
    #[cfg(target_arch = "wasm32")]
    let roots: Vec<std::path::PathBuf> = Vec::new();
    #[cfg(unix)]
    let roots: Vec<std::path::PathBuf> = [
        #[cfg(target_os = "macos")]
        "/System/Library/Fonts",
        #[cfg(target_os = "macos")]
        "/System/Library/Fonts/Supplemental",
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
    // A page has no system fonts to read, so the demo carries small ones under the names that
    // the lists below look for.
    #[cfg(target_arch = "wasm32")]
    for (name, data) in super::web::FONTS {
        let data = std::sync::Arc::new(FontData::from_static(data));
        defs.font_data.insert(name.to_owned(), data);
    }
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
        "Arial.ttf",
        "DejaVuSans.ttf",
        "LiberationSans-Regular.ttf",
    ]);
    let head = load(&[
        "Inter-SemiBold.ttf",
        "seguisb.ttf",
        "Arial Bold.ttf",
        "DejaVuSans-Bold.ttf",
        "LiberationSans-Bold.ttf",
    ]);
    let fixed = load(&[
        // Prefer a matched pair. A variable Cascadia file exposes
        // only its default weight to this renderer.
        "consola.ttf",
        "Andale Mono.ttf",
        "Menlo.ttc",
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
        "PingFang.ttc",
        "NotoSansCJK-Regular.ttc",
        "NotoSansCJKkr-Regular.otf",
    ]);
    // Keep these small fallback faces in the desktop executable. A minimal
    // Linux install may have no Hangul, Arabic or Hebrew fonts at all.
    #[cfg(target_arch = "wasm32")]
    let fallbacks: [(&str, &'static [u8]); 0] = [];
    #[cfg(not(target_arch = "wasm32"))]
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

/// Run one frame without a window. Nothing paints, so the fonts have nowhere to be uploaded.
#[cfg(test)]
pub(super) fn headless(
    ctx: &Context,
    input: eframe::egui::RawInput,
    draw: impl FnMut(&mut eframe::egui::Ui),
) -> eframe::egui::FullOutput {
    let mut out = ctx.run_ui(input, draw);
    out.textures_delta.clear();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{RawInput, Theme as System};

    #[test]
    fn colors_survive_the_system_switching_between_light_and_dark() {
        let ctx = Context::default();
        let frame = |system| {
            let input = RawInput {
                system_theme: Some(system),
                ..Default::default()
            };
            headless(&ctx, input, |_| {});
            ctx.global_style().visuals.panel_fill
        };
        frame(System::Dark);
        for (id, other) in [("oled", System::Light), ("daylight", System::Dark)] {
            let theme = Theme::parse(id).unwrap();
            theme.apply(&ctx);
            for system in [other, System::Dark, System::Light] {
                assert_eq!(frame(system), theme.paint().base, "{id} with {system:?}");
            }
        }
    }
}
