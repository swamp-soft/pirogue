//! What the desktop remembers between launches: one small private text file
//! beside Piro's folder shortcuts in the Pirogue state directory. Values are
//! data that each page checks again before use. A missing or damaged file
//! only loses the preferences, and a file written by a newer Pirogue is left
//! untouched. Capture runs (`--qa-shot`) neither read nor write it.
#[cfg(not(target_arch = "wasm32"))]
use crate::Options;
use eframe::egui;
use pirogue::files::{absolute, unsafe_char};
#[cfg(not(target_arch = "wasm32"))]
use pirogue::{
    files::{read_limited, regular, replace},
    state::{lock, private, root},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
#[cfg(not(target_arch = "wasm32"))]
use std::{
    io::{self, Write},
    time::Duration,
};

const HEADER: &str = "pirogue-desktop 1";
const FAMILY: &str = "pirogue-desktop ";
const MAX_BYTES: usize = 64 * 1024;
const MAX_VALUE: usize = 4_096;

/// Every key the desktop writes. Unknown keys from a damaged file are dropped.
const KEYS: [&str; 16] = [
    "theme",
    "window",
    "maximized",
    "page",
    "files",
    "files.sort",
    "files.reverse",
    "files.hidden",
    "files.split",
    "storage.metric",
    "storage.mode",
    "terminal.points",
    "terminal.split",
    "terminal.colors",
    "terminal.osc52",
    "scale",
];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Saved(BTreeMap<&'static str, String>);

fn valid(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_VALUE && !value.chars().any(unsafe_char)
}

impl Saved {
    /// Every stored key and value, for a restart to carry to the next Pirogue.
    #[cfg(windows)]
    pub fn entries(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(k, v)| (*k, v.as_str()))
    }
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(String::as_str)
    }
    pub fn number(&self, key: &str) -> Option<f32> {
        self.get(key)?.parse::<f32>().ok().filter(|n| n.is_finite())
    }
    pub fn flag(&self, key: &str) -> Option<bool> {
        match self.get(key)? {
            "1" => Some(true),
            "0" => Some(false),
            _ => None,
        }
    }
    /// A corner that these preferences belong to, with the scale it was measured at.
    pub fn spot(&self, corner: egui::Pos2) -> Spot {
        let scale = self.number("scale").filter(|&s| usable(s)).unwrap_or(1.);
        Spot { corner, scale }
    }
    /// An absolute folder that still exists.
    pub fn folder(&self, key: &str) -> Option<PathBuf> {
        Some(PathBuf::from(self.get(key)?)).filter(|p| absolute(p) && p.is_dir())
    }
    /// Store a value. Unknown keys and unprintable values are ignored.
    pub fn set(&mut self, key: &str, value: impl ToString) {
        let value = value.to_string();
        if let Some(&key) = KEYS.iter().find(|k| **k == key)
            && valid(&value)
        {
            self.0.insert(key, value);
        }
    }
    pub fn set_flag(&mut self, key: &str, on: bool) {
        self.set(key, if on { "1" } else { "0" });
    }
    pub fn set_path(&mut self, key: &str, path: &Path) {
        if absolute(path)
            && let Some(text) = path.to_str()
        {
            self.set(key, text);
        }
    }

    /// `None` marks a file written by a newer Pirogue, which must be left
    /// alone. Anything else unreadable yields an empty set.
    fn parse(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        match lines.next() {
            Some(HEADER) => {}
            Some(other) if other.starts_with(FAMILY) => return None,
            _ => return Some(Self::default()),
        }
        let mut saved = Self::default();
        for line in lines {
            if let Some((key, value)) = line.split_once('\t') {
                saved.set(key, value);
            }
        }
        Some(saved)
    }
    fn render(&self) -> String {
        let mut text = format!("{HEADER}\n");
        for (key, value) in &self.0 {
            text.push_str(&format!("{key}\t{value}\n"));
        }
        text
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub struct Store {
    dir: PathBuf,
}

#[cfg(not(target_arch = "wasm32"))]
impl Store {
    pub fn local() -> io::Result<Self> {
        Ok(Self {
            dir: root()?.join("desktop"),
        })
    }
    #[cfg(test)]
    fn at(dir: PathBuf) -> Self {
        Self { dir }
    }
    fn file(&self) -> PathBuf {
        self.dir.join("state-v1.txt")
    }
    /// `Ok(None)` for a newer file format.
    fn read(&self) -> io::Result<Option<Saved>> {
        let bytes = match regular(&self.file()) {
            Ok(file) => read_limited(file, MAX_BYTES)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Some(Saved::default())),
            Err(e) => return Err(e),
        };
        Ok(Saved::parse(&String::from_utf8_lossy(&bytes)))
    }
    /// Never fails: a missing, damaged or newer file restores nothing.
    pub fn load(&self) -> Saved {
        self.read().ok().flatten().unwrap_or_default()
    }
    pub fn save(&self, saved: &Saved) -> io::Result<()> {
        let parent = self
            .dir
            .parent()
            .ok_or_else(|| pirogue::files::invalid("Invalid state path"))?;
        private(parent, true)?;
        private(&self.dir, true)?;
        // Another window may be saving. A missed save is harmless.
        let lock_file = self.dir.join("write.lock");
        let mut guard = lock(&lock_file)?;
        for _ in 0..20 {
            if guard.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
            guard = lock(&lock_file)?;
        }
        let Some(_guard) = guard else {
            return Ok(());
        };
        if matches!(self.read(), Ok(None)) {
            return Ok(());
        }
        let mut tmp = tempfile::NamedTempFile::new_in(&self.dir)?;
        tmp.write_all(saved.render().as_bytes())?;
        replace(tmp, &self.file())?;
        Ok(())
    }
}

/// A window's top left corner, in points of the display it was measured on.
///
/// Except on macOS the system places windows in pixels, and every display can
/// have its own scale. egui turns points into pixels with the scale a window
/// has at that moment, so points from another display mean another place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub corner: egui::Pos2,
    pub scale: f32,
}

fn usable(scale: f32) -> bool {
    (0.25..=8.).contains(&scale)
}

impl Spot {
    /// The same place, in points of a window that has this scale now.
    pub fn at(self, scale: f32) -> egui::Pos2 {
        if cfg!(target_os = "macos") || !usable(self.scale) || !usable(scale) {
            return self.corner;
        }
        self.corner * (self.scale / scale)
    }
}

/// Where and how large the window was when it last closed, in points.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Geometry {
    pub position: Option<egui::Pos2>,
    pub size: egui::Vec2,
    pub maximized: bool,
    pub scale: f32,
    /// Where the window should have opened, until a frame has seen where it did.
    aim: Option<Spot>,
}

impl Geometry {
    /// The window as it opens. A window that opens maximized and stays that way
    /// never reports the size it restores to, so it starts from the one it was given.
    pub fn opening(size: [f32; 2], spot: Option<Spot>, maximized: bool, scale: f32) -> Self {
        Self {
            position: spot.map(|s| s.corner),
            size: egui::vec2(size[0], size[1]),
            maximized,
            scale: spot.map_or(scale, |s| s.scale),
            aim: spot.filter(|_| !cfg!(target_os = "macos")),
        }
    }
    /// Track the window each frame. A minimized or full-screen window keeps
    /// its last normal size, and a maximized one keeps the size it restores to.
    pub fn track(&mut self, ctx: &egui::Context) {
        let missed = ctx.input(|i| {
            let v = i.viewport();
            if v.minimized == Some(true) || v.fullscreen == Some(true) {
                return None;
            }
            let maximized = v.maximized == Some(true);
            // A window is created on whichever display the system likes, and
            // its corner is converted with that display's scale. Only now is
            // the scale known, so a corner meant for another one can be put
            // right. Where this frame finds the window is not worth keeping.
            if let Some(corner) = v.outer_rect.map(|r| r.min)
                && let Some(aim) = self.aim.take()
            {
                let place = aim.at(i.pixels_per_point);
                let off = if maximized {
                    (i.pixels_per_point - aim.scale).abs() > 0.01
                } else {
                    corner.distance(place) > 2.
                };
                if off {
                    return Some((place, maximized));
                }
            }
            self.maximized = maximized;
            if maximized {
                return None;
            }
            if let Some(inner) = v.inner_rect.filter(|r| r.is_positive() && r.is_finite()) {
                self.size = inner.size();
            }
            self.position = v.outer_rect.filter(|r| r.is_finite()).map(|r| r.min);
            self.scale = i.pixels_per_point;
            None
        });
        if let Some((place, maximized)) = missed {
            // A maximized window fills the display that its normal place is on.
            if maximized {
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(place));
            if maximized {
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
            }
        }
    }
    pub fn remember(&self, saved: &mut Saved) {
        if self.size.x >= 560. && self.size.y >= 420. {
            let (x, y) = self.position.map_or((f32::NAN, f32::NAN), |p| (p.x, p.y));
            saved.set(
                "window",
                format!(
                    "{} {} {} {}",
                    x.round(),
                    y.round(),
                    self.size.x.round(),
                    self.size.y.round()
                ),
            );
            saved.set("scale", self.scale);
        }
        saved.set_flag("maximized", self.maximized);
    }
}

fn window(saved: &Saved) -> Option<(Option<egui::Pos2>, egui::Vec2)> {
    let parts: Vec<f32> = saved
        .get("window")?
        .split(' ')
        .map(|n| n.parse().unwrap_or(f32::NAN))
        .collect();
    let [x, y, w, h] = parts[..] else {
        return None;
    };
    let size = egui::vec2(w, h);
    if !(560.0..=8192.).contains(&w) || !(420.0..=8192.).contains(&h) {
        return None;
    }
    let position = (x.is_finite() && y.is_finite()).then(|| egui::pos2(x, y));
    Some((position, size))
}

/// Only restore a position whose title strip lies on a connected monitor.
#[cfg(windows)]
fn on_screen(spot: Spot, size: egui::Vec2) -> bool {
    use windows::Win32::{
        Foundation::RECT,
        Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromRect},
    };
    let position = spot.corner;
    if !position.is_finite() {
        return false;
    }
    let px = |v: f32| (v * spot.scale).round() as i32;
    let strip = RECT {
        left: px(position.x + 40.),
        top: px(position.y),
        right: px(position.x + size.x - 40.),
        bottom: px(position.y + 36.),
    };
    // SAFETY: the rectangle is a local value that outlives the call.
    !unsafe { MonitorFromRect(&strip, MONITOR_DEFAULTTONULL) }.is_invalid()
}

#[cfg(not(windows))]
fn on_screen(_: Spot, _: egui::Vec2) -> bool {
    false
}

fn page(name: &str) -> Option<crate::ui::Page> {
    use crate::ui::Page;
    Page::ALL
        .into_iter()
        .find(|p| p.name().eq_ignore_ascii_case(name))
}

/// Restore preferences into a new desktop window and save them when it
/// closes. A capture does neither: it must look the same on every machine
/// and must not change the user's preferences.
#[cfg(not(target_arch = "wasm32"))]
pub fn attach(opts: &mut Options, store: io::Result<Store>) {
    if opts.shot.is_some() {
        return;
    }
    if let Ok(store) = store {
        restore(opts, store.load());
        opts.persist = true;
    }
}

/// Apply remembered preferences to a fresh native window. Command-line
/// choices always win.
#[cfg(not(target_arch = "wasm32"))]
fn restore(opts: &mut Options, saved: Saved) {
    if !opts.launch.explicit_theme
        && let Some(theme) = saved.get("theme").and_then(crate::ui::style::Theme::parse)
    {
        opts.theme = theme;
    }
    if !opts.launch.explicit_size {
        if let Some((position, size)) = window(&saved) {
            opts.size = [size.x, size.y];
            opts.position = position
                .map(|corner| saved.spot(corner))
                .filter(|&spot| on_screen(spot, size));
        }
        // Maximized stands on its own: a damaged or missing size never un-maximizes.
        opts.maximized = saved.flag("maximized").unwrap_or(false);
    }
    if !opts.launch.explicit_page
        && opts.command.is_none()
        && opts.monitor.is_none()
        && let Some(page) = saved.get("page").and_then(page)
    {
        opts.page = page;
    }
    if !opts.launch.explicit_osc52
        && let Some(osc52) = saved.flag("terminal.osc52")
    {
        opts.osc52 = osc52;
    }
    opts.saved = Some(saved);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_round_trip_and_damage_is_dropped() {
        let mut saved = Saved::default();
        saved.set("theme", "nord");
        saved.set("files.split", 312.5);
        saved.set_flag("files.hidden", true);
        saved.set("unknown", "x");
        saved.set("page", "bad\nvalue");
        saved.set("files", "");
        let text = saved.render();
        assert_eq!(Saved::parse(&text), Some(saved.clone()));
        assert_eq!(saved.get("theme"), Some("nord"));
        assert_eq!(saved.number("files.split"), Some(312.5));
        assert_eq!(saved.flag("files.hidden"), Some(true));
        assert!(saved.get("unknown").is_none() && saved.get("page").is_none());
        // Garbage, a foreign header and stray lines restore nothing harmful.
        for junk in [
            "",
            "\u{0}\u{1}binary",
            "theme\tnord",
            "other 1\ntheme\tnord",
        ] {
            assert_eq!(Saved::parse(junk), Some(Saved::default()));
        }
        let damaged = format!("{HEADER}\ntheme\tnord\nno tab here\nwindow\t1 2\nzzz\t9\n");
        let parsed = Saved::parse(&damaged).unwrap();
        assert_eq!(parsed.get("theme"), Some("nord"));
        assert!(window(&parsed).is_none());
        assert_eq!(Saved::parse("pirogue-desktop 2\ntheme\tnord\n"), None);
    }

    #[test]
    fn store_ignores_damage_and_never_overwrites_a_newer_file() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::at(tmp.path().join("desktop"));
        assert_eq!(store.load(), Saved::default());
        let mut saved = Saved::default();
        saved.set("theme", "gruvbox");
        store.save(&saved).unwrap();
        assert_eq!(store.load(), saved);

        std::fs::write(store.file(), b"\xff\xfe garbage \x00").unwrap();
        assert_eq!(store.load(), Saved::default());
        store.save(&saved).unwrap();
        assert_eq!(store.load(), saved);

        let newer = "pirogue-desktop 2\ntheme\tfuture\n";
        std::fs::write(store.file(), newer).unwrap();
        assert_eq!(store.load(), Saved::default());
        store.save(&saved).unwrap();
        assert_eq!(std::fs::read_to_string(store.file()).unwrap(), newer);
    }

    #[test]
    fn command_line_choices_override_saved_ones() {
        let mut saved = Saved::default();
        saved.set("theme", "nord");
        saved.set("page", "Storage");
        saved.set("window", "20 30 900 700");
        saved.set_flag("maximized", true);
        saved.set_flag("terminal.osc52", false);

        let mut plain = Options::at(std::env::temp_dir());
        restore(&mut plain, saved.clone());
        assert_eq!(plain.theme.id(), "nord");
        assert_eq!(plain.page, crate::ui::Page::Storage);
        assert_eq!(plain.size, [900., 700.]);
        assert!(plain.maximized && !plain.osc52 && plain.saved.is_some());

        let mut allow_osc52 = Saved::default();
        allow_osc52.set_flag("terminal.osc52", true);
        let mut disabled = Options::at(std::env::temp_dir());
        disabled.osc52 = false;
        disabled.launch.explicit_osc52 = true;
        restore(&mut disabled, allow_osc52);
        assert!(!disabled.osc52);

        let mut explicit = Options::at(std::env::temp_dir());
        explicit.launch.explicit_theme = true;
        explicit.launch.explicit_size = true;
        explicit.launch.explicit_page = true;
        explicit.page = crate::ui::Page::Files;
        restore(&mut explicit, saved.clone());
        assert_eq!(explicit.theme.id(), crate::ui::style::Theme::BAYOU.id());
        assert_eq!(explicit.page, crate::ui::Page::Files);
        assert_eq!(explicit.size, [1360., 850.]);
        assert!(!explicit.maximized && explicit.position.is_none());

        // A command or Hogwatch view keeps the terminal page.
        let mut command = Options::at(std::env::temp_dir());
        command.command = Some((PathBuf::from("tool"), vec![]));
        restore(&mut command, saved.clone());
        assert_eq!(command.page, crate::ui::Page::Terminal);

        // Sizes outside the window limits are ignored.
        saved.set("window", "0 0 100 100");
        let mut small = Options::at(std::env::temp_dir());
        restore(&mut small, saved);
        assert_eq!(small.size, [1360., 850.]);
    }

    #[test]
    fn a_window_that_stays_maximized_keeps_its_size_and_state() {
        // Opened maximized from a saved session and closed without restoring it.
        let geometry = Geometry::opening([1200., 800.], None, true, 1.5);
        let mut saved = Saved::default();
        geometry.remember(&mut saved);
        assert_eq!(saved.flag("maximized"), Some(true));
        assert!(window(&saved).is_some(), "the restore size was dropped");
        let mut opts = Options::at(std::env::temp_dir());
        restore(&mut opts, saved.clone());
        assert!(opts.maximized);
        assert_eq!(opts.size, [1200., 800.]);
        // Maximized is restored even when the saved size is unusable.
        saved.set("window", "0 0 10 10");
        let mut opts = Options::at(std::env::temp_dir());
        restore(&mut opts, saved);
        assert!(opts.maximized);
    }

    /// One frame of a window that the system reports like this.
    #[cfg(not(target_os = "macos"))]
    fn frame(
        geometry: &mut Geometry,
        corner: [f32; 2],
        scale: f32,
        maximized: bool,
    ) -> Vec<egui::ViewportCommand> {
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.viewports.insert(
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                native_pixels_per_point: Some(scale),
                maximized: Some(maximized),
                inner_rect: Some(egui::Rect::from_min_size(
                    corner.into(),
                    egui::vec2(900., 700.),
                )),
                outer_rect: Some(egui::Rect::from_min_size(
                    corner.into(),
                    egui::vec2(900., 700.),
                )),
                ..Default::default()
            },
        );
        let mut out = crate::ui::style::headless(&ctx, input, |ui| geometry.track(ui.ctx()));
        let mut commands = out
            .viewport_output
            .remove(&egui::ViewportId::ROOT)
            .unwrap()
            .commands;
        // egui sets the theme of every new window.
        commands.retain(|c| !matches!(c, egui::ViewportCommand::SetTheme(_)));
        commands
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_window_kept_on_a_display_with_another_scale_returns_to_it() {
        use egui::ViewportCommand::{Maximized, OuterPosition};
        // 2019 pixels across, on a 150% display to the right of a 100% one.
        let spot = Spot {
            corner: egui::pos2(1346., 100.),
            scale: 1.5,
        };
        let there = egui::pos2(2019., 150.);
        assert_eq!((spot.at(1.), spot.at(1.5)), (there, spot.corner));

        // Created on the first display, the window first lands on that one.
        let open = |maximized| Geometry::opening([900., 700.], Some(spot), maximized, 1.);
        let mut normal = open(false);
        let kept = |g: &Geometry| {
            let mut saved = Saved::default();
            g.remember(&mut saved);
            (window(&saved).unwrap().0, saved.number("scale"))
        };
        let right = (Some(spot.corner), Some(1.5));
        assert_eq!(kept(&normal), right);
        assert_eq!(
            frame(&mut normal, [1346., 100.], 1., false),
            [OuterPosition(there)]
        );
        assert_eq!(kept(&normal), right, "the wrong place was remembered");
        assert!(frame(&mut normal, [1346., 100.], 1.5, false).is_empty());
        assert_eq!(kept(&normal), right);

        // From then on the window is wherever the user puts it.
        assert!(frame(&mut normal, [10., 20.], 1., false).is_empty());
        assert_eq!(kept(&normal), (Some(egui::pos2(10., 20.)), Some(1.)));

        let mut maximized = open(true);
        assert_eq!(
            frame(&mut maximized, [0., 0.], 1., true),
            [Maximized(false), OuterPosition(there), Maximized(true)]
        );
        assert!(frame(&mut maximized, [1280., 0.], 1.5, true).is_empty());
        assert_eq!(kept(&maximized), right);

        // A window that opened where it should is left alone.
        assert!(frame(&mut open(false), [1346., 100.], 1.5, false).is_empty());
        assert!(frame(&mut open(true), [1280., 0.], 1.5, true).is_empty());
    }

    #[test]
    fn captures_neither_restore_nor_save() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("desktop");
        let mut saved = Saved::default();
        saved.set("theme", "nord");
        Store::at(dir.clone()).save(&saved).unwrap();

        let mut shot = Options::at(std::env::temp_dir());
        shot.shot = Some(tmp.path().join("shot.png"));
        attach(&mut shot, Ok(Store::at(dir.clone())));
        assert_eq!(shot.theme.id(), crate::ui::style::Theme::BAYOU.id());
        assert!(!shot.persist && shot.saved.is_none());

        let mut normal = Options::at(std::env::temp_dir());
        attach(&mut normal, Ok(Store::at(dir)));
        assert_eq!(normal.theme.id(), "nord");
        assert!(normal.persist && normal.saved.is_some());

        // No state directory: start with defaults and save nothing.
        let mut none = Options::at(std::env::temp_dir());
        attach(&mut none, Err(io::Error::other("no state directory")));
        assert!(!none.persist && none.saved.is_none());
    }

    #[cfg(windows)]
    #[test]
    fn positions_off_every_monitor_are_not_restored() {
        let size = egui::vec2(900., 700.);
        for corner in [egui::pos2(-200_000., -200_000.), egui::pos2(f32::NAN, 0.)] {
            assert!(!on_screen(Spot { corner, scale: 1. }, size));
        }
    }
}
