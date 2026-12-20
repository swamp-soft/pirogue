//! Windows Snipping Tool and other applications can publish a registered
//! PNG, a packed DIB or a device bitmap for which Windows synthesizes a DIB.
use super::{Content, Mode, Request, check_size, no_image, no_text};
use crate::{files::invalid, job::Control, terminal::input::TEXT_LIMIT};
use clipboard_win::{Clipboard, formats::*, is_format_avail, raw};
use image::{
    DynamicImage, ImageDecoder, Limits, RgbaImage,
    codecs::{bmp::BmpDecoder, png::PngDecoder},
};
use std::{
    io::{self, Cursor},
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

fn open(req: Request) -> io::Result<Clipboard> {
    let guard = Clipboard::new_attempts(10)
        .map_err(|_| io::Error::other("Clipboard is busy. Paste again."))?;
    req.check()?;
    Ok(guard)
}

/// Copy an HGLOBAL format into a bounded owned buffer while locked. A
/// CF_BITMAP is a GDI handle and must never be treated as packed bytes.
fn packed(fmt: u32, max: usize) -> io::Result<Vec<u8>> {
    let size = clipboard_win::size(fmt).ok_or_else(no_image)?.get();
    if size > max {
        return Err(invalid("Clipboard data is too large to paste"));
    }
    let mut bytes = vec![0; size];
    if raw::get(fmt, &mut bytes).ok() != Some(size) {
        return Err(invalid("Could not read the clipboard. Paste again."));
    }
    Ok(bytes)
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

pub(super) fn read(req: Request, shortcut: bool) -> io::Result<Content> {
    let guard = open(req)?;
    if matches!(req.mode, Mode::Paste | Mode::MissingImage | Mode::Text) && has_text() {
        if req.mode == Mode::MissingImage {
            return Ok(Content::Handled);
        }
        let bytes = packed(CF_UNICODETEXT, 2 * TEXT_LIMIT + 32)?;
        drop(guard);
        let units = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|u| *u != 0);
        return Ok(Content::Text(
            char::decode_utf16(units)
                .collect::<Result<_, _>>()
                .map_err(|_| invalid("Invalid clipboard text"))?,
        ));
    }
    if req.mode == Mode::Text {
        return Err(no_text());
    }
    if !has_image() {
        return Err(no_image());
    }
    if shortcut {
        // The agent consumes the original clipboard. Do not read pixels,
        // create a temporary file or replace its clipboard contents.
        return Ok(Content::Available);
    }
    drop(guard);
    let mut error = no_image();
    for fmt in [png(), Some(CF_DIBV5), Some(CF_DIB)].into_iter().flatten() {
        let guard = open(req)?;
        if !is_format_avail(fmt) {
            continue;
        }
        let bytes = packed(fmt, MAX_BYTES);
        drop(guard);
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
}
