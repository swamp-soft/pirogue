//! Application adapter for the shared theme module. Independent builds
//! vendor the same dependency-free Rust source. See tools/sync_themes.py.
mod suite;

use crate::files::{invalid, label, regular as open_theme, unsafe_char};
use std::{
    ffi::OsString,
    fmt::Write as _,
    fs::File,
    io::{self, Write},
    path::Path,
    sync::LazyLock,
};
pub use suite::{Rgb, Theme, ThemeRegistry, sanitize_theme_id, shared_dir};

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
        name: "Bayou".into(),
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

fn builtins() -> Vec<Theme> {
    std::iter::once(bayou())
        .chain(suite::shared_themes())
        .collect()
}

pub fn catalog() -> &'static ThemeRegistry {
    static THEMES: LazyLock<ThemeRegistry> =
        LazyLock::new(|| ThemeRegistry::load_from(builtins(), [shared_dir()]));
    &THEMES
}

pub fn command(args: &[OsString]) -> io::Result<String> {
    match args {
        [op] if op == "--list-themes" => {
            let mut out = String::new();
            for t in catalog().all() {
                let tag = if t.oled_shift {
                    " [OLED shift]"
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
