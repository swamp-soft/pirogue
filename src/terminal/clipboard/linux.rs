use super::{Content, Mode, Request, check_size, no_image};
use crate::files::invalid;
use std::io;

pub(super) fn read(req: Request, _shortcut: bool) -> io::Result<Content> {
    let mut clipboard = arboard::Clipboard::new().map_err(|_| {
        io::Error::other("No desktop clipboard. Connect to X11 or a supported Wayland session.")
    })?;
    if matches!(req.mode, Mode::Paste | Mode::MissingImage)
        && let Ok(text) = clipboard.get_text()
        && !text.is_empty()
    {
        return Ok(if req.mode == Mode::Paste {
            Content::Text(text)
        } else {
            Content::Handled
        });
    }
    let pixels = clipboard.get_image().map_err(|_| no_image())?;
    let w = u32::try_from(pixels.width).map_err(|_| invalid("Image is too wide"))?;
    let h = u32::try_from(pixels.height).map_err(|_| invalid("Image is too tall"))?;
    check_size(w, h)?;
    let image = image::RgbaImage::from_raw(w, h, pixels.bytes.into_owned()).ok_or_else(no_image)?;
    Ok(Content::Pixels(image))
}
