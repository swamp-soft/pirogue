//! Local clipboard images. No implicit file opening, uploads or command
//! submission. Only an explicit paste gesture may call `prepare`, and only a
//! program's clipboard read the user allowed may call `read_text`.
use super::{
    Profile,
    input::{self, Shell},
    recipient::{self, Client, Recipient},
};
use crate::{files::invalid, job::Control};
use image::{
    ImageEncoder, RgbaImage,
    codecs::png::{CompressionType, FilterType, PngEncoder},
};
use std::{
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
};
use tempfile::{Builder, NamedTempFile, TempPath};

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
#[cfg(unix)]
use unix as platform;
#[cfg(windows)]
use windows as platform;

const MAX_EDGE: u32 = 16_384;
const MAX_PIXELS: u64 = 36_000_000;

fn check_size(w: u32, h: u32) -> io::Result<()> {
    if w == 0 || h == 0 || w.max(h) > MAX_EDGE || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err(invalid(
            "Paste a smaller image (up to 36 megapixels and 16,384 px per side)",
        ));
    }
    Ok(())
}

pub struct Screenshot {
    pub file: TempPath,
    pub dimensions: (u32, u32),
    pub thumbnail: RgbaImage,
    pub bytes: u64,
}

fn encode(image: &RgbaImage, dir: &Path) -> io::Result<NamedTempFile> {
    check_size(image.width(), image.height())?;
    let mut file = Builder::new()
        .prefix("piro-clip-")
        .rand_bytes(16)
        .suffix(".png")
        .tempfile_in(dir)?;
    {
        let mut out = BufWriter::new(file.as_file_mut());
        PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Adaptive)
            .write_image(
                image.as_raw(),
                image.width(),
                image.height(),
                image::ExtendedColorType::Rgba8,
            )
            .map_err(|_| io::Error::other("Could not write the screenshot PNG"))?;
        out.flush()?;
    }
    Ok(file)
}

/// Whether `path` is a screenshot this module stored: a plain file directly
/// in the temporary folder, named as `encode` names it. A restart hands such
/// files to the next Pirogue, which deletes them later, so nothing else may
/// pass for one.
pub fn is_screenshot(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let stem = name
        .strip_prefix("piro-clip-")
        .and_then(|rest| rest.strip_suffix(".png"));
    stem.is_some_and(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
        && path.parent() == Some(std::env::temp_dir().as_path())
        && std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && !crate::files::is_link(&m))
}

fn temporary(image: RgbaImage, dir: &Path) -> io::Result<Screenshot> {
    let file = encode(&image, dir)?;
    let bytes = file.as_file().metadata()?.len();
    let dimensions = image.dimensions();
    let scale = (100.0 / dimensions.0 as f32)
        .min(68.0 / dimensions.1 as f32)
        .min(1.);
    let fit = |v: u32| ((v as f32 * scale).round() as u32).max(1);
    let thumbnail = image::imageops::thumbnail(&image, fit(dimensions.0), fit(dimensions.1));
    Ok(Screenshot {
        file: file.into_temp_path(),
        dimensions,
        thumbnail,
        bytes,
    })
}

/// Explicit CLI export. Publish a complete PNG only if the destination is new.
pub fn save_png(path: &Path) -> io::Result<(u32, u32)> {
    if !path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("png"))
    {
        return Err(invalid("Choose a new file ending in .png"));
    }
    let path = std::path::absolute(path)?;
    if path.try_exists()? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Choose a new file. That path already exists.",
        ));
    }
    let mut request = Request::new(Mode::Image);
    let Content::Pixels(image) = platform::read(&mut request, false)? else {
        return Err(no_image());
    };
    publish(&image, &path)?;
    Ok(image.dimensions())
}

fn publish(image: &RgbaImage, path: &Path) -> io::Result<()> {
    let dir = path.parent().ok_or_else(|| invalid("Choose a PNG file"))?;
    encode(image, dir)?
        .persist_noclobber(path)
        .map_err(|e| e.error)?;
    Ok(())
}

fn no_image() -> io::Error {
    invalid("No clipboard image. Copy a screenshot and paste again.")
}

fn no_text() -> io::Error {
    invalid("The clipboard has no text")
}

/// Replace the system clipboard text for an explicit copy gesture. Call it
/// from a worker. Another program can hold the clipboard for a while.
#[cfg(windows)]
pub fn write_text(text: &str, control: &Control) -> io::Result<()> {
    platform::write_text(text, control)
}

/// Clipboard text for a paste shortcut, or for a program's read request that the user allowed.
/// Run it off the UI thread.
pub fn read_text(ctl: &Control) -> io::Result<String> {
    read_text_request(&mut Request::new(Mode::Text), ctl)
}

/// Read clipboard text using an existing [`Request`], updating its sequence
/// number if Windows delayed rendering runs while the clipboard is open.
pub fn read_text_request(request: &mut Request, ctl: &Control) -> io::Result<String> {
    ctl.check()?;
    let Content::Text(text) = platform::read(request, false)? else {
        return Err(no_text());
    };
    ctl.check()?;
    if text.len() > input::TEXT_LIMIT {
        return Err(invalid(format!(
            "Clipboard text is over {} MiB",
            input::TEXT_LIMIT >> 20
        )));
    }
    Ok(text)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Toolbar, middle button and menu. Prefer text on mixed clipboards.
    Paste,
    /// Image only, including an explicit choice on mixed clipboards.
    Image,
    /// Insert a local PNG path even when the client supports a shortcut.
    Path,
    /// egui already handled any text. Recover only a missing image paste.
    MissingImage,
    /// Explicit pass-through for a shell wrapper or remote terminal.
    CtrlV,
    AltV,
    /// Text only, for a program's clipboard read. An image is never decoded.
    Text,
}

pub enum Paste {
    Text(String),
    Files {
        paste: input::Checked,
        expected: Recipient,
    },
    Path {
        word: String,
        shot: Screenshot,
    },
    Shortcut {
        client: &'static str,
        keys: &'static [u8],
    },
    Handled,
}

enum Content {
    Text(String),
    Pixels(RgbaImage),
    #[cfg(windows)]
    Files(Vec<PathBuf>),
    #[cfg(windows)]
    Available,
    Handled,
}

fn files_paste(target: &Recipient, profile: Profile, paths: &[PathBuf]) -> io::Result<String> {
    if target.client == Client::Monitor {
        return Err(invalid(
            "Use a shell tab for paste. Hogwatch treats keys as commands.",
        ));
    }
    if !target.resolved {
        return Err(invalid(
            "Could not identify a single foreground program in this tab. Paste again when one program is active.",
        ));
    }
    let shell = match target.client {
        Client::Shell(shell) => shell,
        _ => Shell::from_profile(profile),
    };
    input::path_words_for(shell, paths)
}

/// Format dropped or inserted file paths on a background worker using the same
/// recipient inspection, monitor protection and shell dialect quoting as clipboard
/// file paste.
pub fn prepare_files(
    root: Option<u32>,
    profile: Profile,
    paths: &[PathBuf],
    ctl: &Control,
) -> io::Result<Paste> {
    ctl.check()?;
    let target = recipient::current(root)?;
    let text = files_paste(&target, profile, paths)?;
    let paste = input::prepare_paste(&text)?;
    ctl.check()?;
    if !target.matches_current(root) {
        return Err(invalid("The active program changed. Paste again."));
    }
    Ok(Paste::Files {
        paste,
        expected: target,
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Request {
    mode: Mode,
    #[cfg(windows)]
    sequence: Option<std::num::NonZeroU32>,
}

impl Request {
    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
            #[cfg(windows)]
            sequence: clipboard_win::seq_num(),
        }
    }

    pub fn mode(self) -> Mode {
        self.mode
    }

    pub fn with_mode(mut self, mode: Mode) -> Self {
        self.mode = mode;
        self
    }

    #[cfg(windows)]
    #[doc(hidden)]
    pub fn with_sequence(mode: Mode, sequence: Option<std::num::NonZeroU32>) -> Self {
        Self { mode, sequence }
    }

    #[cfg(windows)]
    #[doc(hidden)]
    pub fn check_with(self, current: Option<std::num::NonZeroU32>) -> io::Result<()> {
        if self.sequence != current {
            return Err(invalid("Clipboard changed. Paste again."));
        }
        Ok(())
    }

    pub fn check(self) -> io::Result<()> {
        #[cfg(windows)]
        return self.check_with(clipboard_win::seq_num());
        #[cfg(not(windows))]
        Ok(())
    }

    #[cfg(windows)]
    #[doc(hidden)]
    pub fn accept_sequence(&mut self, current: Option<std::num::NonZeroU32>) {
        self.sequence = current;
    }

    pub fn prepare(
        &mut self,
        root: Option<u32>,
        profile: Profile,
        ctl: &Control,
    ) -> io::Result<Paste> {
        self.check()?;
        let target = recipient::current(root)?;
        if target.client == Client::Monitor {
            return Err(invalid(
                "Use a shell tab for paste. Hogwatch treats keys as commands.",
            ));
        }
        let shortcut = match self.mode {
            Mode::Path => None,
            Mode::CtrlV => Some(("terminal (Ctrl+V)", &b"\x16"[..])),
            Mode::AltV => Some(("terminal (Alt+V)", &b"\x1bv"[..])),
            _ => target.client.shortcut(),
        };
        ctl.check()?;
        let data = platform::read(self, shortcut.is_some())?;
        ctl.check()?;
        self.check()?;
        match data {
            Content::Text(text) => return Ok(Paste::Text(text)),
            #[cfg(windows)]
            Content::Files(paths) => {
                let text = files_paste(&target, profile, &paths)?;
                let paste = input::prepare_paste(&text)?;
                ctl.check()?;
                self.check()?;
                if !target.matches_current(root) {
                    return Err(invalid("The active program changed. Paste again."));
                }
                return Ok(Paste::Files {
                    paste,
                    expected: target,
                });
            }
            Content::Handled => return Ok(Paste::Handled),
            _ => {}
        }
        if let Some((client, keys)) = shortcut {
            if recipient::current(root)? != target {
                return Err(invalid("The active program changed. Paste again."));
            }
            return Ok(Paste::Shortcut { client, keys });
        }
        let shell = match target.client {
            Client::Shell(shell) => shell,
            _ if self.mode == Mode::Path => Shell::from_profile(profile),
            _ => {
                return Err(invalid(
                    "Unknown app. Right-click and choose a PNG path or an image shortcut.",
                ));
            }
        };
        let Content::Pixels(image) = data else {
            return Err(no_image());
        };
        let shot = temporary(image, &std::env::temp_dir())?;
        ctl.check()?;
        self.check()?;
        // A large PNG may take time to encode. Never type into a different job.
        if recipient::current(root)? != target {
            return Err(invalid("The active program changed. Paste again."));
        }
        let word = format!("{} ", input::path_word_for(shell, &shot.file)?);
        Ok(Paste::Path { word, shot })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporary_png_round_trip_and_ownership() {
        let dir = tempfile::tempdir().unwrap();
        let src = RgbaImage::from_fn(320, 180, |x, y| image::Rgba([x as u8, y as u8, 70, 189]));
        let shot = temporary(src.clone(), dir.path()).unwrap();
        assert_eq!(shot.dimensions, (320, 180));
        assert_eq!(shot.thumbnail.dimensions(), (100, 56));
        let path = shot.file.to_path_buf();
        assert_eq!(image::open(&path).unwrap().to_rgba8(), src);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
        }
        let other = temporary(src.clone(), dir.path()).unwrap();
        assert_ne!(other.file.to_path_buf(), path);
        drop(shot);
        assert!(!path.exists());
        assert!(other.file.exists());
    }

    #[test]
    fn export_never_replaces_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("picture.png");
        let img = RgbaImage::new(10, 3);
        publish(&img, &path).unwrap();
        let saved = std::fs::read(&path).unwrap();
        assert!(publish(&RgbaImage::new(1, 1), &path).is_err());
        assert!(save_png(&dir.path().join("wrong.ext")).is_err());
        assert_eq!(saved, std::fs::read(path).unwrap());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn bounded_for_ultrawide_and_dual_displays() {
        assert!(check_size(7680, 4320).is_ok());
        assert!(check_size(0, 1).is_err());
        assert!(check_size(1, 16_385).is_err());
        assert!(check_size(6000, 6001).is_err());
        assert!(check_size(u32::MAX, u32::MAX).is_err());
    }

    #[test]
    fn copied_files_format_literally_for_each_destination_dialect() {
        let target = |client, resolved| Recipient {
            client,
            pid: 1,
            resolved,
            identity: recipient::Identity::stub("test"),
        };
        let paths = [
            PathBuf::from("C:\\work\\O\u{2019}Brien notes.txt"),
            PathBuf::from(r"C:\work\$HOME\folder"),
        ];
        let piro = input::path_words(Profile::Piro, &paths).unwrap();
        for client in [Client::Agy, Client::Claude, Client::Codex, Client::Other] {
            assert_eq!(
                files_paste(&target(client, true), Profile::Piro, &paths).unwrap(),
                piro
            );
        }
        // Unresolved (ambiguous multi-child or missing) and monitor recipients are rejected.
        assert!(files_paste(&target(Client::Other, false), Profile::Piro, &paths).is_err());
        assert!(files_paste(&target(Client::Monitor, true), Profile::Piro, &paths).is_err());

        // PowerShell doubles curly apostrophes so the string stays closed.
        assert_eq!(
            files_paste(
                &target(Client::Shell(Shell::PowerShell), true),
                Profile::Piro,
                &paths,
            )
            .unwrap(),
            "'C:\\work\\O\u{2019}\u{2019}Brien notes.txt' 'C:\\work\\$HOME\\folder' "
        );
        // POSIX shells (including Windows Bash) single-quote so $HOME never expands.
        assert_eq!(
            files_paste(
                &target(Client::Shell(Shell::Posix), true),
                Profile::Piro,
                &paths,
            )
            .unwrap(),
            "'C:\\work\\O\u{2019}Brien notes.txt' 'C:\\work\\$HOME\\folder' "
        );
        // Command Prompt uses double quotes and rejects % / ! / ".
        assert_eq!(
            files_paste(
                &target(Client::Shell(Shell::Cmd), true),
                Profile::Piro,
                &paths,
            )
            .unwrap(),
            "\"C:\\work\\O\u{2019}Brien notes.txt\" \"C:\\work\\$HOME\\folder\" "
        );
        assert!(
            files_paste(
                &target(Client::Shell(Shell::Cmd), true),
                Profile::Piro,
                &[PathBuf::from(r"C:\%TEMP%\a")],
            )
            .is_err()
        );
        assert_eq!(
            files_paste(
                &target(Client::Shell(Shell::Piro), true),
                Profile::System,
                &paths,
            )
            .unwrap(),
            piro
        );
        assert!(
            files_paste(
                &target(Client::Agy, true),
                Profile::Piro,
                &[PathBuf::from("bad\x1bpath")],
            )
            .is_err()
        );
    }
}
