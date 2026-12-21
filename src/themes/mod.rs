//! Application adapter for the shared theme module. Independent builds
//! vendor the same dependency-free Rust source. See tools/sync_themes.py.
mod suite;

#[cfg(not(target_arch = "wasm32"))]
use crate::files::regular as open_theme;
use crate::files::{invalid, label, unsafe_char};
use std::{
    ffi::OsString,
    fmt::Write as _,
    fs::File,
    io::{self, Write},
    path::Path,
    sync::LazyLock,
};
pub use suite::{Rgb, Theme, ThemeRegistry, sanitize_theme_id, shared_dir};

/// The shared module reads custom themes with `std::fs`, and a browser has no folder of them.
#[cfg(target_arch = "wasm32")]
fn open_theme(_: &Path) -> io::Result<File> {
    Err(io::ErrorKind::Unsupported.into())
}

fn sanitize_meta(s: &str, max: usize) -> String {
    s.chars()
        .filter(|&c| !unsafe_char(c))
        .take(max)
        .collect::<String>()
        .trim()
        .to_string()
}

fn bayou() -> Theme {
    let c = |n: u32| Rgb((n >> 16) as u8, (n >> 8) as u8, n as u8);
    Theme {
        id: "bayou".into(),
        name: "bayou".into(),
        description: "Cypress greens, pale cane and cool water".into(),
        bg: c(0x0b1516),
        panel: c(0x101f20),
        card: c(0x172b2b),
        card_hi: c(0x213b39),
        track: c(0x183534),
        row_alt: c(0x112222),
        row_hover: c(0x1f3635),
        row_sel: c(0x263c2b),
        border: c(0x324c49),
        text: c(0xf3f3de),
        text2: c(0xb6ccbd),
        text3: c(0x8fab9f),
        gpu: c(0xb9e678),
        cpu: c(0x68d8cd),
        warn: c(0xffbd70),
        crit: c(0xff8879),
        ram: c(0xb7adf5),
        vram: c(0xe7c873),
        info: c(0x68d8cd),
        claude: c(0xffad82),
        agy: c(0x89bfff),
        codex: c(0xabcabe),
        ..Theme::midnight()
    }
}

/// Graphite with the neon blue and violet of a backlit keyboard. Pirogue
/// takes its main accent from `gpu`, so blue sits there and teal in `cpu`.
fn airceo() -> Theme {
    let c = |n: u32| Rgb((n >> 16) as u8, (n >> 8) as u8, n as u8);
    Theme {
        id: AIRCEO.into(),
        name: "airceo".into(),
        description: "Graphite with neon blue and violet keys and a little orange".into(),
        bg: c(0x131316),
        panel: c(0x1a1a1f),
        card: c(0x222228),
        card_hi: c(0x2c2c35),
        track: c(0x383845),
        row_alt: c(0x1c1c22),
        row_hover: c(0x2b2d3e),
        row_sel: c(0x2d3158),
        border: c(0x45485f),
        text: c(0xf1f3fb),
        text2: c(0xccd1e4),
        text3: c(0xa3aac4),
        gpu: c(0x3db9ff),
        cpu: c(0x54e1d6),
        ram: c(0xae9dff),
        vram: c(0xda96ff),
        crit: c(0xff7a93),
        warn: c(0xffb25e),
        info: c(0x86bcff),
        owner_agent: c(0xffae63),
        owner_game: c(0x72e5c8),
        owner_app: c(0x7db8ff),
        owner_bg: c(0xb9a9f2),
        owner_sys: c(0xa9b0c8),
        claude: c(0xffa07a),
        agy: c(0x93b5ff),
        codex: c(0xe9ecf8),
        vibe: c(0xffb866),
        gemini: c(0xbba0ff),
        cursor: c(0xc6cadb),
        local_ai: c(0x66e6d2),
        other_ai: c(0xf4a0dc),
        ..Theme::midnight()
    }
}

/// The theme whose logo and window icon use airceo's colors. Every other theme shows the
/// default logo.
pub const AIRCEO: &str = "airceo";

/// Pirogue's own theme first, so bayou stays the default, then airceo, then the seven
/// shared with Hogwatch in their shared order. Hogwatch lists hog, airceo and the same seven.
fn builtins() -> Vec<Theme> {
    [bayou(), airceo()]
        .into_iter()
        .chain(suite::shared_themes())
        .collect()
}

pub fn catalog() -> &'static ThemeRegistry {
    static THEMES: LazyLock<ThemeRegistry> =
        LazyLock::new(|| ThemeRegistry::load_from(builtins(), [shared_dir()]));
    &THEMES
}

/// The built-in themes without the shared folder, where a file can replace any of them. The
/// desktop's tests read this one, so a developer's own themes can't change what they check.
pub fn builtin_catalog() -> &'static ThemeRegistry {
    static THEMES: LazyLock<ThemeRegistry> =
        LazyLock::new(|| ThemeRegistry::from_sources(builtins(), &[]));
    &THEMES
}

pub fn command(args: &[OsString]) -> io::Result<String> {
    match args {
        [op] if op == "--list-themes" => {
            let mut out = String::new();
            for t in catalog().all() {
                let tag = if t.oled_shift {
                    " [oled shift]"
                } else if t.light {
                    " [light]"
                } else {
                    ""
                };
                let _ = writeln!(
                    &mut out,
                    "{:<14} {}{} — {}",
                    t.id, t.name, tag, t.description
                );
            }
            if let Some(dir) = shared_dir() {
                let _ = write!(&mut out, "\nShared themes folder  {}", label(&dir));
            }
            Ok(out)
        }
        [op, id, file] if op == "--export-theme" => {
            let t = id
                .to_str()
                .and_then(|s| catalog().find(s))
                .ok_or_else(|| invalid("Unknown theme. Try --list-themes."))?;
            let path = Path::new(file);
            let mut out = File::create_new(path)?;
            out.write_all(t.export_template().as_bytes())?;
            out.sync_all()?;
            Ok(format!("Exported {} to {}", t.name, label(path)))
        }
        _ => Err(invalid("Use --list-themes or --export-theme ID FILE.ini")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_are_lowercase_in_one_order_and_bayou_stays_the_default() {
        let ids: Vec<_> = builtins().into_iter().map(|t| t.id).collect();
        assert_eq!(
            ids,
            [
                "bayou",
                "airceo",
                "midnight",
                "oled",
                "nord",
                "gruvbox",
                "tokyo-night",
                "catppuccin",
                "daylight"
            ]
        );
        for t in builtins() {
            assert_eq!(t.name, t.name.to_lowercase(), "{}", t.id);
        }
        let registry = ThemeRegistry::from_sources(builtins(), &[]);
        assert_eq!(registry.resolve("").id, "bayou");
        assert_eq!(registry.resolve("AIRCEO").name, "airceo");
    }

    #[test]
    fn all_shared_templates_round_trip_and_keep_their_orbit() {
        for theme in builtins() {
            let registry = ThemeRegistry::from_sources(
                builtins(),
                &[("test".into(), theme.export_template())],
            );
            let t = registry.find("test").unwrap();
            assert_eq!(
                (t.light, t.oled_shift, t.bg, t.cpu, t.gpu, t.vram),
                (
                    theme.light,
                    theme.oled_shift,
                    theme.bg,
                    theme.cpu,
                    theme.gpu,
                    theme.vram
                )
            );
        }
    }
    #[test]
    fn metadata_is_bounded_and_themes_have_no_launch_settings() {
        let registry = ThemeRegistry::from_sources(
            builtins(),
            &[(
                "demo".into(),
                "extends=bayou\nname=UV\u{202e}test\ncpu=#123\nshell=other\nshift_radius_px=200"
                    .into(),
            )],
        );
        let t = registry.find("demo").unwrap();
        assert_eq!(t.name, "UVtest");
        assert_eq!(t.cpu, Rgb(17, 34, 51));
        assert_eq!(t.shift_radius_px, 6);
        assert!(!t.export_template().contains("shell="));
    }
}
