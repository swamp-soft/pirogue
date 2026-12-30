use super::{Content, Mode, Request, check_size, no_image, no_text};
use crate::files::invalid;
use std::io;

pub(super) fn read(req: &mut Request, _shortcut: bool) -> io::Result<Content> {
    let mut clipboard = arboard::Clipboard::new().map_err(|_| {
        io::Error::other("No desktop clipboard. Use a graphical session with clipboard access.")
    })?;
    if matches!(req.mode, Mode::Paste | Mode::MissingImage | Mode::Text)
        && let Ok(text) = clipboard.get_text()
        && !text.is_empty()
    {
        return Ok(if req.mode == Mode::MissingImage {
            Content::Handled
        } else {
            Content::Text(text)
        });
    }
    if req.mode == Mode::Text {
        return Err(no_text());
    }
    let pixels = clipboard.get_image().map_err(|_| no_image())?;
    let w = u32::try_from(pixels.width).map_err(|_| invalid("Image is too wide"))?;
    let h = u32::try_from(pixels.height).map_err(|_| invalid("Image is too tall"))?;
    check_size(w, h)?;
    let image = image::RgbaImage::from_raw(w, h, pixels.bytes.into_owned()).ok_or_else(no_image)?;
    Ok(Content::Pixels(image))
}
