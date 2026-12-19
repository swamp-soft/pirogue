//! Local previews. Unknown files fall back to bounded source or hex; a file's
//! extension never selects a shell verb or launches the file as a program.
pub mod document;
#[cfg(not(target_arch = "wasm32"))]
mod pdf;
#[cfg(not(target_arch = "wasm32"))]
pub use pdf::pdf_worker;
#[cfg(not(target_arch = "wasm32"))]
mod pipe;
pub mod scene;
#[cfg_attr(target_arch = "wasm32", path = "video/web.rs")]
pub mod video;
use crate::{
    files::{invalid, read_limited, regular, unsafe_text_char},
    fs::File,
    job::Control,
};
use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
use std::{
    io::{self, Cursor, Read},
    path::Path,
};

const SOURCE_LIMIT: usize = 4 << 20;
const MAX_LINES: usize = 100_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Auto,
    Source(u64),
    Hex,
    Page(u32),
}
#[derive(Debug)]
pub struct Source {
    pub first: u64,
    pub lines: Vec<String>,
    pub partial: bool,
    pub hex: bool,
}
pub struct Picture {
    pub pixels: image::RgbaImage,
    pub original: [u32; 2],
    pub pages: Option<(u32, u32)>,
}
pub enum Content {
    Text(Source),
    Document(document::Document),
    Picture(Picture),
    Video(video::Video),
    Model(scene::Scene),
}
pub struct Preview {
    pub content: Content,
    pub size: u64,
}
fn utf8(data: &[u8]) -> io::Result<&str> {
    std::str::from_utf8(data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data))
        .map_err(|_| invalid("Expected UTF-8 text"))
}

pub fn load(path: &Path, mode: Mode, texture_limit: usize, ctl: &Control) -> io::Result<Preview> {
    ctl.check()?;
    let file = regular(path)?;
    let size = file.metadata()?.len();
    let kind = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    #[cfg(target_arch = "wasm32")]
    if matches!(mode, Mode::Auto | Mode::Page(_)) {
        let what = match kind.as_str() {
            "mp4" | "m4v" | "mov" | "webm" | "mkv" | "avi" | "mpg" | "mpeg" => "Video",
            "pdf" => "PDF",
            "docx" | "docm" | "odt" | "rtf" | "doc" => "Document",
            _ => "",
        };
        if !what.is_empty() {
            return Err(invalid(format!(
                "{what} previews work in the desktop app. This browser demo leaves them out."
            )));
        }
    }
    let content = match mode {
        Mode::Hex => hex(file, size)?,
        Mode::Source(line) => source(file, size, line, ctl)?,
        Mode::Auto | Mode::Page(_) => match kind.as_str() {
            #[cfg(not(target_arch = "wasm32"))]
            "mp4" | "m4v" | "mov" | "webm" | "mkv" | "avi" | "mpg" | "mpeg" | "m2ts" | "flv" => {
                Content::Video(video::probe(path, file, ctl)?)
            }
            "glb" | "obj" | "stl" => Content::Model(scene::Scene::parse(
                &kind,
                &read_limited(file, 96 << 20)?,
                ctl,
            )?),
            #[cfg(not(target_arch = "wasm32"))]
            "pdf" => Content::Picture(pdf::render(
                file,
                if let Mode::Page(n) = mode { n } else { 1 },
                texture_limit,
                ctl,
            )?),
            "docx" | "docm" | "odt" | "rtf" | "doc" | "markdown" | "mdown" | "md" => {
                let data = read_limited(file, 24 << 20)?;
                Content::Document(document::parse(&kind, &data, ctl)?)
            }
            "png" | "jpg" | "jpeg" | "jfif" | "gif" | "bmp" | "webp" => {
                let data = read_limited(file, 96 << 20)?;
                Content::Picture(picture(&data, texture_limit, ctl)?)
            }
            _ => source(file, size, 1, ctl)?,
        },
    };
    ctl.check()?;
    Ok(Preview { content, size })
}

fn hex(file: File, size: u64) -> io::Result<Content> {
    let mut bytes = Vec::new();
    file.take(128 << 10).read_to_end(&mut bytes)?;
    Ok(hex_lines(&bytes, size))
}
fn hex_lines(raw: &[u8], size: u64) -> Content {
    use std::fmt::Write;
    let visible = &raw[..raw.len().min(128 << 10)];
    let lines = visible
        .chunks(16)
        .enumerate()
        .map(|(n, chunk)| {
            let mut line = format!("{:08X}   ", n * 16);
            for (i, row) in chunk.iter().enumerate() {
                if i == 8 {
                    line.push(' ')
                }
                let _ = write!(&mut line, "{row:02X} ");
            }
            while line.len() < 62 {
                line.push(' ')
            }
            line.extend(chunk.iter().map(|&b| {
                if b.is_ascii_graphic() || b == 32 {
                    char::from(b)
                } else {
                    '.'
                }
            }));
            line
        })
        .collect();
    Content::Text(Source {
        lines,
        first: 1,
        hex: true,
        partial: size > visible.len() as u64,
    })
}

fn source(mut file: File, size: u64, line: u64, ctl: &Control) -> io::Result<Content> {
    // Seek by complete lines in slabs. A result deep in a large file must
    // reveal its context without allocating the prefix or splitting UTF-8.
    let target = line.saturating_sub(120).max(1);
    let mut first = 1;
    let mut bytes = Vec::new();
    let mut read = 0u64;
    if target > 1 {
        let mut buf = vec![0; 128 << 10];
        while first < target {
            ctl.check()?;
            if read > 128 << 20 {
                return Err(invalid("Source position exceeds 128 MiB"));
            }
            let n = file.read(&mut buf)?;
            if n == 0 {
                return Err(invalid("This result no longer exists in the file"));
            }
            read += n as u64;
            for i in memchr::memchr_iter(b'\n', &buf[..n]) {
                first += 1;
                if first == target {
                    bytes.extend_from_slice(&buf[i + 1..n]);
                    break;
                }
            }
        }
    }
    let n = file
        .take((SOURCE_LIMIT - bytes.len()) as u64)
        .read_to_end(&mut bytes)?;
    let mut partial = read + (n as u64) < size || first > 1;
    let wide = first == 1 && (bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]));
    let decoded = if wide {
        let le = bytes[0] == 0xff;
        let units = bytes[2..].as_chunks::<2>().0.iter().copied().map(if le {
            u16::from_le_bytes
        } else {
            u16::from_be_bytes
        });
        std::borrow::Cow::Owned(String::from_utf16_lossy(&units.collect::<Vec<_>>()))
    } else if bytes.contains(&0) && line == 1 {
        return Ok(hex_lines(&bytes, size));
    } else {
        String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
    };
    let mut lines = Vec::new();
    for raw in decoded.lines() {
        if lines.len() == MAX_LINES {
            partial = true;
            break;
        }
        ctl.check()?;
        let end = raw.floor_char_boundary(raw.len().min(32 << 10));
        let mut line = String::with_capacity(end);
        for c in raw[..end].chars() {
            if c == '\t' {
                line.push_str("    ")
            } else {
                line.push(if unsafe_text_char(c) { '\u{fffd}' } else { c })
            }
        }
        if end < raw.len() {
            line.push_str(" …");
            partial = true;
        }
        lines.push(line);
    }
    Ok(Content::Text(Source {
        first,
        lines,
        partial,
        hex: false,
    }))
}

fn image_error(error: image::ImageError) -> io::Error {
    match error {
        image::ImageError::Limits(_) => invalid("Image exceeds the preview size or memory limit"),
        image::ImageError::Unsupported(_) => invalid("Unsupported image format or encoding"),
        _ => invalid("Could not read the image. The file may be damaged or incomplete."),
    }
}

fn picture(data: &[u8], max_side: usize, ctl: &Control) -> io::Result<Picture> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(32_768);
    limits.max_image_height = Some(32_768);
    limits.max_alloc = Some(192 << 20);
    let mut reader = ImageReader::new(Cursor::new(data)).with_guessed_format()?;
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(image_error)?;
    let (w, h) = decoder.dimensions();
    if w == 0
        || h == 0
        || u64::from(w) * u64::from(h) > 32_000_000
        || decoder.total_bytes() > 192 << 20
    {
        return Err(invalid("Image exceeds 32 megapixels or the decode budget"));
    }
    let orientation = decoder.orientation().map_err(image_error)?;
    ctl.check()?;
    let mut img = DynamicImage::from_decoder(decoder).map_err(image_error)?;
    ctl.check()?;
    img.apply_orientation(orientation);
    let original = [img.width(), img.height()];
    let side = max_side.clamp(1, 16_384) as u32;
    if original[0].max(original[1]) > side {
        img = img.resize(side, side, image::imageops::FilterType::Triangle);
    }
    Ok(Picture {
        pixels: img.into_rgba8(),
        original,
        pages: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search_hits_far_past_the_start_have_context() {
        let f = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(f.path(), "item\n".repeat(1_000_000) + "end\n").unwrap();
        let Content::Text(t) = load(f.path(), Mode::Source(1_000_001), 4096, &Control::default())
            .unwrap()
            .content
        else {
            panic!()
        };
        assert_eq!(t.first, 999_881);
        assert!(t.partial && !t.hex);
        assert_eq!(t.lines[120], "end");
    }
    #[test]
    fn binary_and_utf16_and_controls() {
        let f = tempfile::NamedTempFile::new().unwrap();
        for (bytes, hex, needle) in [
            (b"\0abc".as_slice(), true, ".abc"),
            (b"\xff\xfeh\0i\0", false, "hi"),
            (b"\x1b$secret", false, "�$secret"),
        ] {
            std::fs::write(f.path(), bytes).unwrap();
            let Content::Text(t) = load(f.path(), Mode::Auto, 4096, &Control::default())
                .unwrap()
                .content
            else {
                panic!()
            };
            assert_eq!(t.hex, hex);
            assert!(t.lines[0].contains(needle));
        }
    }
    #[test]
    fn damaged_png_has_a_readable_error() {
        let err = picture(b"\x89PNG\r\n\x1a\nbroken", 512, &Control::default())
            .err()
            .unwrap();
        assert_eq!(
            err.to_string(),
            "Could not read the image. The file may be damaged or incomplete."
        );
    }
    #[test]
    fn image_preview_fits_available_texture() {
        let mut data = Cursor::new(Vec::new());
        DynamicImage::new_rgba8(20, 10)
            .write_to(&mut data, image::ImageFormat::Png)
            .unwrap();
        let p = picture(data.get_ref(), 10, &Control::default()).unwrap();
        assert_eq!(p.original, [20, 10]);
        assert_eq!(p.pixels.dimensions(), (10, 5));
    }
}
