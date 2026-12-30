//! Windows Snipping Tool and other applications can publish a registered
//! PNG, a packed DIB or a device bitmap for which Windows synthesizes a DIB.
//! File Explorer publishes copied files and folders as `CF_HDROP`.
use super::{Content, Mode, Request, check_size, no_image, no_text};
use crate::{
    files::invalid,
    job::Control,
    terminal::input::{MAX_PATHS, TEXT_LIMIT},
};
use clipboard_win::{Clipboard, formats::*, is_format_avail, raw};
use image::{
    DynamicImage, ImageDecoder, Limits, RgbaImage,
    codecs::{bmp::BmpDecoder, png::PngDecoder},
};
use std::{
    io::{self, Cursor},
    path::PathBuf,
    sync::OnceLock,
    time::{Duration, Instant},
};

const MAX_BYTES: usize = 160 * 1024 * 1024;

fn png() -> Option<u32> {
    static FORMAT: OnceLock<Option<u32>> = OnceLock::new();
    *FORMAT.get_or_init(|| clipboard_win::register_format("PNG").map(|n| n.get()))
}

pub(super) fn has_text() -> bool {
    is_format_avail(CF_UNICODETEXT) || is_format_avail(CF_TEXT)
}

pub(super) fn has_image() -> bool {
    is_format_avail(CF_DIB)
        || is_format_avail(CF_DIBV5)
        || is_format_avail(CF_BITMAP)
        || png().is_some_and(is_format_avail)
}

pub(super) fn has_files() -> bool {
    is_format_avail(CF_HDROP)
}

/// Run `read` while holding the clipboard lock: verify the pre-read sequence
/// before touching any format, then record the resulting sequence before
/// releasing the lock so Win32/OLE delayed rendering (which advances the
/// sequence number during `GetClipboardData`) does not look like an external
/// clipboard replacement.
fn with_clipboard_seq<T>(
    req: &mut Request,
    mut seq: impl FnMut() -> Option<std::num::NonZeroU32>,
    read: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    req.check_with(seq())?;
    let value = read()?;
    req.accept_sequence(seq());
    Ok(value)
}

fn open_and_read<T>(req: &mut Request, read: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    let _guard = Clipboard::new_attempts(10)
        .map_err(|_| io::Error::other("Clipboard is busy. Paste again."))?;
    with_clipboard_seq(req, clipboard_win::seq_num, read)
}

/// Copy an HGLOBAL format into a bounded owned buffer while locked. A
/// CF_BITMAP is a GDI handle and must never be treated as packed bytes.
fn packed(fmt: u32, max: usize, missing: fn() -> io::Error) -> io::Result<Vec<u8>> {
    let size = clipboard_win::size(fmt).ok_or_else(missing)?.get();
    if size > max {
        return Err(invalid("Clipboard data is too large to paste"));
    }
    let mut bytes = vec![0; size];
    if raw::get(fmt, &mut bytes).ok() != Some(size) {
        return Err(invalid("Could not read the clipboard. Paste again."));
    }
    Ok(bytes)
}

/// Decode a legacy ANSI (`fWide == 0`) path entry using `codepage` (`CP_ACP`
/// in production, explicit code pages in tests).
fn decode_ansi(bytes: &[u8], codepage: u32) -> io::Result<String> {
    use windows::Win32::Globalization::{MB_ERR_INVALID_CHARS, MultiByteToWideChar};
    if bytes.is_empty() {
        return Ok(String::new());
    }
    if i32::try_from(bytes.len()).is_err() {
        return Err(invalid("Invalid clipboard file path"));
    }
    // SAFETY: `bytes` is a live slice whose length fits in `i32`. Passing `None`
    // only queries the required UTF-16 code-unit count without writing output.
    let needed = unsafe { MultiByteToWideChar(codepage, MB_ERR_INVALID_CHARS, bytes, None) };
    if needed <= 0 {
        return Err(invalid("Invalid clipboard file path"));
    }
    let mut wide = vec![0u16; needed as usize];
    // SAFETY: `bytes` and `wide` are live slices whose lengths fit in `i32`, and
    // `MultiByteToWideChar` writes at most `wide.len()` UTF-16 code units.
    let written =
        unsafe { MultiByteToWideChar(codepage, MB_ERR_INVALID_CHARS, bytes, Some(&mut wide)) };
    if written <= 0 || written as usize > wide.len() {
        return Err(invalid("Invalid clipboard file path"));
    }
    String::from_utf16(&wide[..written as usize])
        .map_err(|_| invalid("Invalid clipboard file path"))
}

/// Parse a Windows `DROPFILES` (`CF_HDROP`) buffer: a 20-byte header followed
/// by a double-NUL-terminated list of UTF-16LE (or legacy ANSI) paths.
/// Trailing `GlobalSize` heap padding after the double-NUL terminator is ignored.
fn dropfiles(bytes: &[u8]) -> io::Result<Vec<PathBuf>> {
    use windows::Win32::Globalization::CP_ACP;
    dropfiles_with(bytes, CP_ACP, MAX_PATHS, TEXT_LIMIT)
}

fn dropfiles_with(
    bytes: &[u8],
    codepage: u32,
    max_files: usize,
    max_bytes: usize,
) -> io::Result<Vec<PathBuf>> {
    let bad = || invalid("Incomplete clipboard file list");
    if bytes.len() < 20 {
        return Err(bad());
    }
    let offset = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
    if offset < 20 || offset > bytes.len() {
        return Err(bad());
    }
    let wide = u32::from_le_bytes(bytes[16..20].try_into().unwrap()) != 0;
    let tail = &bytes[offset..];
    let mut paths = Vec::new();
    let mut total = 0usize;
    let mut terminated = false;
    let too_many = || invalid(format!("Too many paths (limit {max_files})"));
    let too_large = || invalid(format!("Paths exceed {} MiB", (max_bytes >> 20).max(1)));
    let push = |paths: &mut Vec<PathBuf>, total: &mut usize, path: String| -> io::Result<()> {
        if paths.len() >= max_files {
            return Err(too_many());
        }
        // Every formatted word adds at least surrounding quotes and a trailing space.
        *total = total.saturating_add(path.len()).saturating_add(3);
        if *total > max_bytes {
            return Err(too_large());
        }
        paths.push(PathBuf::from(path));
        Ok(())
    };
    if wide {
        let mut current = Vec::new();
        for chunk in tail.as_chunks::<2>().0 {
            let unit = u16::from_le_bytes(*chunk);
            if unit == 0 {
                if current.is_empty() {
                    terminated = true;
                    break;
                }
                let path = String::from_utf16(&current)
                    .map_err(|_| invalid("Invalid clipboard file path"))?;
                push(&mut paths, &mut total, path)?;
                current.clear();
            } else {
                // Reject excess or oversized entries before accumulating them.
                if paths.len() >= max_files {
                    return Err(too_many());
                }
                // Every UTF-16 code unit produces at least one UTF-8 byte (surrogate pairs: 2 -> 4).
                if total.saturating_add(current.len()).saturating_add(4) > max_bytes {
                    return Err(too_large());
                }
                current.push(unit);
            }
        }
    } else {
        let mut current = Vec::new();
        for &byte in tail {
            if byte == 0 {
                if current.is_empty() {
                    terminated = true;
                    break;
                }
                let path = decode_ansi(&current, codepage)?;
                push(&mut paths, &mut total, path)?;
                current.clear();
            } else {
                if paths.len() >= max_files {
                    return Err(too_many());
                }
                // Even 4-byte DBCS/GB18030 sequences decode to at least 2 UTF-8 bytes (>= len/2).
                if total
                    .saturating_add(current.len().div_ceil(2))
                    .saturating_add(3)
                    > max_bytes
                {
                    return Err(too_large());
                }
                current.push(byte);
            }
        }
    }
    if !terminated || paths.is_empty() {
        return Err(bad());
    }
    Ok(paths)
}

/// Windows producers may put the masks only in a V4/V5 header or
/// repeat the RGB masks after it. The headerless BMP decoder assumes
/// the extra 12 bytes. Present a V3 header with inline masks in our
/// private buffer so both layouts start at the correct pixel, without
/// copying a full screenshot or following a linked color profile.
fn dib(bytes: &mut [u8]) -> io::Result<&[u8]> {
    let bad = || invalid("Incomplete clipboard bitmap");
    let field = |i: usize| -> io::Result<u32> {
        Ok(u32::from_le_bytes(
            bytes.get(i..i + 4).ok_or_else(bad)?.try_into().unwrap(),
        ))
    };
    let header = field(0)? as usize;
    if !matches!(header, 108 | 124) || field(16)? != 3 {
        return Ok(bytes);
    }
    let w = field(4)?;
    let h = (field(8)? as i32).unsigned_abs();
    check_size(w, h)?;
    let bits = field(12)? >> 16;
    if !matches!(bits, 16 | 32) || field(32)? != 0 {
        return Err(invalid("Unsupported clipboard bitmap layout"));
    }
    let stride = (w * bits).div_ceil(32) * 4;
    let body = (stride * h) as usize;
    if bytes.len() < header + body {
        return Err(bad());
    }
    let repeated = bytes.len() >= header + body + 12 && bytes[header..header + 12] == bytes[40..52];
    let offset = header + if repeated { 12 } else { 0 } - 56;
    bytes.copy_within(0..56, offset);
    bytes[offset..offset + 4].copy_from_slice(&56u32.to_le_bytes());
    Ok(&bytes[offset..])
}

fn decode(mut bytes: Vec<u8>, is_png: bool) -> io::Result<RgbaImage> {
    let malformed = |_| invalid("Cannot read this clipboard image. Copy a fresh screenshot.");
    let mut limits = Limits::default();
    limits.max_image_width = Some(super::MAX_EDGE);
    limits.max_image_height = Some(super::MAX_EDGE);
    limits.max_alloc = Some(MAX_BYTES as u64);
    let mut decoder: Box<dyn ImageDecoder + '_> = if is_png {
        Box::new(PngDecoder::with_limits(Cursor::new(bytes), limits.clone()).map_err(malformed)?)
    } else {
        Box::new(
            BmpDecoder::new_without_file_header(Cursor::new(dib(&mut bytes)?))
                .map_err(malformed)?,
        )
    };
    let (w, h) = decoder.dimensions();
    check_size(w, h)?;
    if decoder.total_bytes() > MAX_BYTES as u64 {
        return Err(invalid("Clipboard image is too large"));
    }
    decoder.set_limits(limits).map_err(malformed)?;
    let image = DynamicImage::from_decoder(decoder).map_err(malformed)?;
    let mut rgba = image.into_rgba8();
    // A 32-bit GDI screenshot may leave the fourth byte entirely zero
    // even in a V5 DIB with an alpha mask. Preserve explicit PNG alpha.
    if !is_png && rgba.pixels().all(|pixel| pixel[3] == 0) {
        for pixel in rgba.pixels_mut() {
            pixel[3] = 255;
        }
    }
    Ok(rgba)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextState {
    Absent,
    Empty,
    NonEmpty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    Text,
    Files,
    Image,
    Handled,
    NoText,
    NoImage,
}

/// Choose which clipboard payload `read` returns. Non-empty text wins for
/// ordinary paste; `Mode::Text` (OSC 52 and text fields) never receives file
/// lists; mixed image+file clipboards keep the image path; empty text falls
/// through in `Mode::Paste` so file lists or images remain reachable.
fn route(mode: Mode, text: TextState, image: bool, files: bool) -> Route {
    match (mode, text) {
        (Mode::MissingImage, TextState::Empty | TextState::NonEmpty) => Route::Handled,
        (Mode::Paste | Mode::Text, TextState::NonEmpty) | (Mode::Text, TextState::Empty) => {
            Route::Text
        }
        (Mode::Text, TextState::Absent) => Route::NoText,
        (Mode::Paste, TextState::Empty) if !image && !files => Route::Handled,
        (Mode::Paste, TextState::Absent | TextState::Empty) if !image && files => Route::Files,
        (_, _) if image => Route::Image,
        _ => Route::NoImage,
    }
}

enum ReadStep {
    Handled,
    Text(Vec<u8>),
    Files(Vec<u8>),
    Available,
    Image,
}

pub(super) fn read(req: &mut Request, shortcut: bool) -> io::Result<Content> {
    let mode = req.mode;
    let step = open_and_read(req, || {
        let mut text_bytes = None;
        let text_state =
            if matches!(mode, Mode::Paste | Mode::MissingImage | Mode::Text) && has_text() {
                if mode == Mode::MissingImage {
                    TextState::NonEmpty
                } else {
                    let bytes = packed(CF_UNICODETEXT, 2 * TEXT_LIMIT + 32, no_text)?;
                    let non_empty = bytes
                        .as_chunks::<2>()
                        .0
                        .first()
                        .is_some_and(|c| *c != [0, 0]);
                    text_bytes = Some(bytes);
                    if non_empty {
                        TextState::NonEmpty
                    } else {
                        TextState::Empty
                    }
                }
            } else {
                TextState::Absent
            };
        match route(mode, text_state, has_image(), has_files()) {
            Route::Handled => Ok(ReadStep::Handled),
            Route::NoText => Err(no_text()),
            Route::NoImage => Err(no_image()),
            Route::Text => Ok(ReadStep::Text(
                text_bytes.expect("text route requires text bytes"),
            )),
            Route::Files => Ok(ReadStep::Files(packed(
                CF_HDROP,
                2 * TEXT_LIMIT + 64,
                || invalid("Could not read clipboard files. Paste again."),
            )?)),
            // The agent consumes the original clipboard. Do not read pixels,
            // create a temporary file or replace its clipboard contents.
            Route::Image if shortcut => Ok(ReadStep::Available),
            Route::Image => Ok(ReadStep::Image),
        }
    })?;
    match step {
        ReadStep::Handled => return Ok(Content::Handled),
        ReadStep::Available => return Ok(Content::Available),
        ReadStep::Text(bytes) => {
            let units = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .take_while(|u| *u != 0);
            return Ok(Content::Text(
                char::decode_utf16(units)
                    .collect::<Result<_, _>>()
                    .map_err(|_| invalid("Invalid clipboard text"))?,
            ));
        }
        ReadStep::Files(bytes) => return Ok(Content::Files(dropfiles(&bytes)?)),
        ReadStep::Image => {}
    }
    let mut error = no_image();
    for fmt in [png(), Some(CF_DIBV5), Some(CF_DIB)].into_iter().flatten() {
        let attempt = open_and_read(req, || {
            if !is_format_avail(fmt) {
                return Ok(None);
            }
            Ok(Some(packed(fmt, MAX_BYTES, no_image)))
        })?;
        let Some(bytes) = attempt else {
            continue;
        };
        match bytes.and_then(|b| decode(b, Some(fmt) == png())) {
            Ok(image) => return Ok(Content::Pixels(image)),
            Err(e) => error = e,
        }
    }
    Err(error)
}

/// Executable name of the process that owns a window, for messages only.
fn program(window: *mut std::ffi::c_void) -> Option<String> {
    use windows::{
        Win32::{
            Foundation::{CloseHandle, HWND},
            System::Threading::{
                OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                QueryFullProcessImageNameW,
            },
            UI::WindowsAndMessaging::GetWindowThreadProcessId,
        },
        core::PWSTR,
    };
    if window.is_null() {
        return None;
    }
    let mut pid = 0;
    // SAFETY: GetWindowThreadProcessId only reads the handle value. A stale
    // or foreign handle yields 0 and the out parameter stays a local u32.
    unsafe { GetWindowThreadProcessId(HWND(window), Some(&mut pid)) };
    if pid == 0 || pid == std::process::id() {
        return None;
    }
    let mut buf = [0u16; 1024];
    let mut n = buf.len() as u32;
    // SAFETY: the handle is closed on every path after use. The count is in
    // UTF-16 units of our stack buffer and is bounded before slicing.
    let path = unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let found = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut n,
        );
        let _ = CloseHandle(process);
        found.ok()?;
        String::from_utf16_lossy(buf.get(..n as usize)?)
    };
    let name = std::path::Path::new(&path).file_name()?.to_string_lossy();
    Some(crate::files::clean(&name))
}

fn holder() -> String {
    use windows::Win32::System::DataExchange::GetOpenClipboardWindow;
    // SAFETY: no arguments. The returned handle is only passed to `program`.
    unsafe { GetOpenClipboardWindow() }
        .ok()
        .and_then(|window| program(window.0))
        .unwrap_or_else(|| "Another program".into())
}

/// Open the clipboard, waiting with backoff while another program holds it.
fn open_waiting(control: &Control, limit: Duration) -> io::Result<Option<Clipboard>> {
    let start = Instant::now();
    let mut pause = Duration::from_millis(4);
    loop {
        control.check()?;
        match Clipboard::new() {
            Ok(guard) => return Ok(Some(guard)),
            Err(_) if start.elapsed() < limit => {
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(80));
            }
            Err(_) => return Ok(None),
        }
    }
}

/// Replace the clipboard text. Clipboard history, sync tools and password
/// managers open the clipboard after every change, sometimes for longer than
/// a UI thread can wait, so retry with backoff for about two seconds. A
/// cancelled request never writes: a newer copy gesture replaced it.
pub(super) fn write_text(text: &str, control: &Control) -> io::Result<()> {
    let Some(guard) = open_waiting(control, Duration::from_secs(2))? else {
        return Err(io::Error::other(format!(
            "Clipboard is busy. {} is holding it. Copy again.",
            holder()
        )));
    };
    control.check()?;
    raw::set_string(text)
        .map_err(|_| io::Error::other("Windows refused the clipboard text. Copy again."))?;
    // Read while the clipboard is still held, so a program that writes the
    // moment it is released cannot hide behind this copy's number.
    let written = raw::seq_num();
    drop(guard);
    // A tool that puts its own contents back makes a copy look ignored. Sync
    // tools may also write the same text again, which is fine.
    std::thread::sleep(Duration::from_millis(250));
    if raw::seq_num() != written && !holds(text, control) {
        let owner = raw::get_owner().and_then(|w| program(w.as_ptr()));
        return Err(io::Error::other(format!(
            "Copied, but {} replaced the clipboard right away",
            owner.as_deref().unwrap_or("another program")
        )));
    }
    Ok(())
}

/// Whether the clipboard holds exactly `text`. If it cannot be read in
/// time, assume it does rather than report a false failure.
fn holds(text: &str, control: &Control) -> bool {
    let Ok(Some(_guard)) = open_waiting(control, Duration::from_millis(500)) else {
        return true;
    };
    let mut out = Vec::new();
    if raw::get_string(&mut out).is_err() {
        return false;
    }
    while out.last() == Some(&0) {
        out.pop();
    }
    out == text.as_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dib_has_no_file_header_and_rows_are_bgr_bottom_up() {
        let mut data = vec![0; 40];
        data[0] = 40;
        data[4] = 1;
        data[8] = 2;
        data[12] = 1;
        data[14] = 24;
        data.extend_from_slice(&[255, 0, 0, 0, 0, 0, 255, 0]);
        let pixels = decode(data.clone(), false).unwrap();
        assert_eq!(pixels.dimensions(), (1, 2));
        assert_eq!(pixels.as_raw(), &[255, 0, 0, 255, 0, 0, 255, 255]);
        data[8..12].copy_from_slice(&(-2i32).to_le_bytes());
        data[14] = 32;
        assert_eq!(
            decode(data.clone(), false).unwrap().as_raw(),
            &[0, 0, 255, 255, 255, 0, 0, 255]
        );
        data[4..8].copy_from_slice(&20_000i32.to_le_bytes());
        assert!(decode(data.clone(), false).is_err());
        assert!(decode(b"not png".to_vec(), true).is_err());
        assert!(decode(b"not dib".to_vec(), false).is_err());
    }

    #[test]
    fn v5_screenshot_with_unused_alpha_is_visible() {
        let mut data = vec![0; 124];
        for (offset, field) in [
            (0, 124u32),
            (4, 1),
            (8, 1),
            (12, 1 | 32 << 16),
            (16, 3),
            (20, 4),
            (40, 0xff0000),
            (44, 0xff00),
            (48, 0xff),
            (52, 0xff000000),
        ] {
            data[offset..offset + 4].copy_from_slice(&field.to_le_bytes());
        }
        data.extend_from_slice(&[60, 80, 250, 0]);
        assert_eq!(
            decode(data.clone(), false).unwrap().as_raw(),
            &[250, 80, 60, 255]
        );
        let mut repeated = data[..124].to_vec();
        repeated.extend_from_slice(&data[40..52]);
        repeated.extend_from_slice(&data[124..]);
        assert_eq!(
            decode(repeated, false).unwrap().as_raw(),
            &[250, 80, 60, 255]
        );
        assert!(decode(data[..127].to_vec(), false).is_err());
        data[127] = 128;
        assert_eq!(
            decode(data.clone(), false).unwrap().as_raw(),
            &[250, 80, 60, 128]
        );
    }

    #[test]
    fn png_preserves_alpha() {
        let source = RgbaImage::from_pixel(2, 1, image::Rgba([1, 2, 3, 4]));
        let mut data = Cursor::new(Vec::new());
        source.write_to(&mut data, image::ImageFormat::Png).unwrap();
        assert_eq!(decode(data.into_inner(), true).unwrap(), source);
    }

    fn make_dropfiles(offset: u32, wide: bool, payload: &[u8]) -> Vec<u8> {
        let mut buf = vec![0u8; offset.max(20) as usize];
        buf[0..4].copy_from_slice(&offset.to_le_bytes());
        buf[16..20].copy_from_slice(&u32::from(wide).to_le_bytes());
        buf.extend_from_slice(payload);
        buf
    }

    fn encode_wide(paths: &[&str]) -> Vec<u8> {
        let mut out = Vec::new();
        for path in paths {
            for unit in path.encode_utf16() {
                out.extend_from_slice(&unit.to_le_bytes());
            }
            out.extend_from_slice(&0u16.to_le_bytes());
        }
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn dropfiles_reads_utf16_files_and_folders_and_ignores_heap_padding() {
        let expected = [
            r"C:\Users\demo\report final.pdf",
            r"C:\Users\demo\my 'folder'",
            r"\\server\share\notes 📁",
        ];
        let mut payload = encode_wide(&expected);
        // GlobalSize can return extra uninitialized or odd-length heap slack after \0\0.
        payload.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef, 0x42]);
        let bytes = make_dropfiles(20, true, &payload);
        assert_eq!(
            dropfiles(&bytes).unwrap(),
            expected.map(PathBuf::from).to_vec()
        );

        let single = make_dropfiles(24, true, &encode_wide(&[r"D:\single"]));
        assert_eq!(
            dropfiles(&single).unwrap(),
            vec![PathBuf::from(r"D:\single")]
        );
    }

    #[test]
    fn dropfiles_decodes_ansi_codepages_and_rejects_malformed_or_bounded_buffers() {
        // Explicit Windows-1252 codepage makes ANSI decoding deterministic on every locale:
        // 0xe9 is 'é', while 0xc3 0xa9 is 'Ã©' (never misread as UTF-8 'é').
        const CP1252: u32 = 1252;
        const CP_UTF8: u32 = 65001;
        let ansi = make_dropfiles(20, false, b"C:\\caf\xe9.txt\0D:\\\xc3\xa9 dir\0\0\xff\xfe");
        assert_eq!(
            dropfiles_with(&ansi, CP1252, 8, 256).unwrap(),
            vec![
                PathBuf::from("C:\\caf\u{00e9}.txt"),
                PathBuf::from("D:\\\u{00c3}\u{00a9} dir"),
            ]
        );
        // Invalid byte sequences under the active code page are rejected.
        assert!(
            dropfiles_with(
                &make_dropfiles(20, false, b"C:\\bad\xff\0\0"),
                CP_UTF8,
                8,
                256
            )
            .is_err()
        );

        // Short headers, bad offsets, empty lists and missing terminators fail cleanly.
        assert!(dropfiles(&[0; 19]).is_err());
        assert!(dropfiles(&make_dropfiles(19, true, &[0, 0, 0, 0])).is_err());
        let mut past_end = vec![0u8; 20];
        past_end[0..4].copy_from_slice(&24u32.to_le_bytes());
        past_end[16..20].copy_from_slice(&1u32.to_le_bytes());
        assert!(dropfiles(&past_end).is_err());
        assert!(dropfiles(&make_dropfiles(20, true, &[0, 0])).is_err());
        assert!(dropfiles(&make_dropfiles(20, false, &[0])).is_err());
        let mut truncated = encode_wide(&[r"C:\only.txt"]);
        truncated.truncate(truncated.len() - 2);
        assert!(dropfiles(&make_dropfiles(20, true, &truncated)).is_err());
        assert!(dropfiles(&make_dropfiles(20, false, b"C:\\only.txt\0")).is_err());

        // Lone UTF-16 surrogates are rejected.
        let mut surrogate = Vec::new();
        for unit in [0xd800u16, 0, 0] {
            surrogate.extend_from_slice(&unit.to_le_bytes());
        }
        assert!(dropfiles(&make_dropfiles(20, true, &surrogate)).is_err());

        // Exact count and byte boundaries with tiny fixtures (no large allocations).
        let two = make_dropfiles(20, true, &encode_wide(&["ab", "cd"]));
        // Each 2-byte entry accounts for 2 + 3 = 5 bytes; two entries = 10 bytes.
        assert_eq!(
            dropfiles_with(&two, CP1252, 2, 10).unwrap(),
            vec![PathBuf::from("ab"), PathBuf::from("cd")]
        );
        assert!(dropfiles_with(&two, CP1252, 1, 100).is_err());
        assert!(dropfiles_with(&two, CP1252, 2, 9).is_err());

        // An excess entry fails on its very first non-NUL unit before decoding a bad surrogate.
        let mut excess_wide = Vec::new();
        for unit in [b'a' as u16, 0, 0xd800, 0, 0] {
            excess_wide.extend_from_slice(&unit.to_le_bytes());
        }
        let err = dropfiles_with(&make_dropfiles(20, true, &excess_wide), CP1252, 1, 100)
            .unwrap_err()
            .to_string();
        assert!(err.contains("Too many paths"), "{err}");

        // Same for ANSI: an excess entry fails on its first byte before decoding invalid UTF-8.
        let err = dropfiles_with(&make_dropfiles(20, false, b"a\0\xff\0\0"), CP_UTF8, 1, 100)
            .unwrap_err()
            .to_string();
        assert!(err.contains("Too many paths"), "{err}");
    }

    #[test]
    fn route_covers_absent_empty_and_nonempty_text_across_every_mode() {
        // Non-empty text wins for Paste and Text; MissingImage treats any text as handled.
        for image in [false, true] {
            for files in [false, true] {
                assert_eq!(
                    route(Mode::Paste, TextState::NonEmpty, image, files),
                    Route::Text
                );
                assert_eq!(
                    route(Mode::Text, TextState::NonEmpty, image, files),
                    Route::Text
                );
                assert_eq!(
                    route(Mode::Text, TextState::Empty, image, files),
                    Route::Text
                );
                assert_eq!(
                    route(Mode::Text, TextState::Absent, image, files),
                    Route::NoText
                );
                assert_eq!(
                    route(Mode::MissingImage, TextState::NonEmpty, image, files),
                    Route::Handled
                );
                assert_eq!(
                    route(Mode::MissingImage, TextState::Empty, image, files),
                    Route::Handled
                );
            }
        }
        // In Mode::Paste, both absent and empty text fall through to image, then files.
        for text in [TextState::Absent, TextState::Empty] {
            assert_eq!(route(Mode::Paste, text, false, true), Route::Files);
            assert_eq!(route(Mode::Paste, text, true, true), Route::Image);
            assert_eq!(route(Mode::Paste, text, true, false), Route::Image);
        }
        assert_eq!(
            route(Mode::Paste, TextState::Empty, false, false),
            Route::Handled
        );
        assert_eq!(
            route(Mode::Paste, TextState::Absent, false, false),
            Route::NoImage
        );
        // Explicit image actions ignore file lists regardless of text state.
        for mode in [Mode::Image, Mode::Path, Mode::CtrlV, Mode::AltV] {
            for text in [TextState::Absent, TextState::Empty, TextState::NonEmpty] {
                assert_eq!(route(mode, text, false, true), Route::NoImage);
                assert_eq!(route(mode, text, true, true), Route::Image);
            }
        }
        assert_eq!(
            route(Mode::MissingImage, TextState::Absent, false, true),
            Route::NoImage
        );
        assert_eq!(
            route(Mode::MissingImage, TextState::Absent, true, true),
            Route::Image
        );
    }

    #[test]
    fn delayed_rendering_updates_sequence_while_external_replacement_still_fails() {
        use std::{cell::Cell, num::NonZeroU32};

        // Pre-read replacement (10 -> 11 before opening) is rejected and never reads.
        let seq = Cell::new(11u32);
        let mut req = Request {
            mode: Mode::Paste,
            sequence: NonZeroU32::new(10),
        };
        let mut read_called = false;
        let err = with_clipboard_seq(
            &mut req,
            || NonZeroU32::new(seq.get()),
            || {
                read_called = true;
                Ok(())
            },
        )
        .unwrap_err();
        assert!(!read_called);
        assert!(err.to_string().contains("Clipboard changed"));
        assert_eq!(req.sequence, NonZeroU32::new(10));

        // Delayed rendering during an open read (e.g. CF_HDROP WM_RENDERFORMAT
        // advancing 10 -> 11 while the clipboard is held) succeeds and propagates
        // the updated sequence to subsequent post-read and UI delivery checks.
        seq.set(10);
        let payload = with_clipboard_seq(
            &mut req,
            || NonZeroU32::new(seq.get()),
            || {
                seq.set(11);
                Ok("rendered-hdrop")
            },
        )
        .unwrap();
        assert_eq!(payload, "rendered-hdrop");
        assert_eq!(req.sequence, NonZeroU32::new(11));
        req.check_with(NonZeroU32::new(seq.get())).unwrap();

        // A second open (e.g. image fallback after empty-text delayed render)
        // accepts the post-render sequence 11 and updates again if it renders (11 -> 12).
        with_clipboard_seq(
            &mut req,
            || NonZeroU32::new(seq.get()),
            || {
                seq.set(12);
                Ok(())
            },
        )
        .unwrap();
        let propagated = req;
        propagated.check_with(NonZeroU32::new(12)).unwrap();

        // An external clipboard replacement after closing the clipboard (12 -> 13)
        // still fails validation on the propagated Request.
        seq.set(13);
        let err = propagated
            .check_with(NonZeroU32::new(seq.get()))
            .unwrap_err();
        assert!(err.to_string().contains("Clipboard changed"));
    }
}
