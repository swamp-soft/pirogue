//! Encode keyboard and mouse input for the active terminal mode. Keep these
//! rules independent of focus, local selection and app keyboard shortcuts.
use super::Profile;
use crate::files::{invalid, unsafe_char};
use alacritty_terminal::term::TermMode;
use eframe::egui::{Key, Modifiers};
use std::io;
use std::path::Path;

pub fn key(k: Key, m: Modifiers, mode: TermMode) -> Option<Vec<u8>> {
    let modifier = 1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.ctrl);
    let simple = |n: u8| Some(if m.alt { vec![27, n] } else { vec![n] });
    let cursor = |ch: char, ss3: bool| {
        let text = if modifier > 1 {
            format!("\x1b[1;{modifier}{ch}")
        } else if ss3 {
            format!("\x1bO{ch}")
        } else {
            format!("\x1b[{ch}")
        };
        Some(text.into_bytes())
    };
    let tilde = |n: u8| {
        let text = if modifier > 1 {
            format!("\x1b[{n};{modifier}~")
        } else {
            format!("\x1b[{n}~")
        };
        Some(text.into_bytes())
    };
    let app = mode.contains(TermMode::APP_CURSOR);
    match k {
        Key::Escape => simple(27),
        Key::Enter => simple(13),
        Key::Backspace => simple(if m.ctrl { 8 } else { 127 }),
        Key::Tab if m.shift => Some(b"\x1b[Z".to_vec()),
        Key::Tab => simple(9),
        Key::ArrowUp => cursor('A', app),
        Key::ArrowDown => cursor('B', app),
        Key::ArrowRight => cursor('C', app),
        Key::ArrowLeft => cursor('D', app),
        Key::Home => cursor('H', app),
        Key::End => cursor('F', app),
        Key::Insert => tilde(2),
        Key::Delete => tilde(3),
        Key::PageUp => tilde(5),
        Key::PageDown => tilde(6),
        Key::F1 => cursor('P', true),
        Key::F2 => cursor('Q', true),
        Key::F3 => cursor('R', true),
        Key::F4 => cursor('S', true),
        Key::F5 => tilde(15),
        Key::F6 => tilde(17),
        Key::F7 => tilde(18),
        Key::F8 => tilde(19),
        Key::F9 => tilde(20),
        Key::F10 => tilde(21),
        Key::F11 => tilde(23),
        Key::F12 => tilde(24),
        _ if m.ctrl && !m.alt => {
            let ctrl = match k {
                Key::Space | Key::Num2 => 0,
                Key::OpenBracket | Key::Num3 => 27,
                Key::Backslash | Key::Num4 => 28,
                Key::CloseBracket | Key::Num5 => 29,
                Key::Num6 => 30,
                Key::Minus | Key::Slash | Key::Num7 => 31,
                Key::Num8 => 127,
                _ => match k.name().as_bytes() {
                    [c] if c.is_ascii_alphabetic() => c.to_ascii_uppercase() - b'@',
                    _ => return None,
                },
            };
            simple(ctrl)
        }
        _ => None, // printable text comes through Text or IME commit
    }
}

/// Coordinates are zero-based. Button codes 0..2 press, 32..35 motion,
/// 64..67 wheel, all with a separate release flag.
pub fn mouse(
    mode: TermMode,
    button: u8,
    up: bool,
    x: usize,
    y: usize,
    m: Modifiers,
) -> Option<Vec<u8>> {
    if !mode.intersects(TermMode::MOUSE_MODE) || m.shift {
        return None;
    }
    if (32..=35).contains(&button)
        && !mode.contains(TermMode::MOUSE_MOTION)
        && (button == 35 || !mode.contains(TermMode::MOUSE_DRAG))
    {
        return None;
    }
    let mods = 8 * u8::from(m.alt) + 16 * u8::from(m.ctrl);
    let (x, y) = (x.checked_add(1)?, y.checked_add(1)?);
    if mode.contains(TermMode::SGR_MOUSE) {
        return Some(
            format!(
                "\x1b[<{};{x};{y}{}",
                button.checked_add(mods)?,
                if up { 'm' } else { 'M' }
            )
            .into_bytes(),
        );
    }
    let code = if up { 3 } else { button };
    let mut result = vec![27, 91, 77, 32 + code + mods];
    for n in [x, y] {
        if mode.contains(TermMode::UTF8_MOUSE) && n <= 2015 {
            let mut buf = [0; 4];
            result.extend_from_slice(
                char::from_u32(n as u32 + 32)?
                    .encode_utf8(&mut buf)
                    .as_bytes(),
            );
        } else if n <= 223 {
            result.push(32 + n as u8)
        } else {
            return None;
        }
    }
    Some(result)
}

pub const PASTE_LIMIT: usize = 1_048_576;
pub fn prepare_paste(text: &str) -> io::Result<(String, bool)> {
    if text.len() > PASTE_LIMIT {
        return Err(invalid("Paste is limited to 1 MiB"));
    }
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    if text
        .chars()
        .any(|c| !matches!(c, '\n' | '\t') && crate::files::unsafe_text_char(c))
    {
        return Err(invalid(
            "Paste contains escape, control or direction characters",
        ));
    }
    let review = text.contains(['\n', '\t']) || text.len() > 4096;
    Ok((text, review))
}

pub fn paste_bytes(text: &str, mode: TermMode) -> io::Result<Vec<u8>> {
    let (text, _) = prepare_paste(text)?;
    Ok(if mode.contains(TermMode::BRACKETED_PASTE) {
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.replace('\n', "\r").into_bytes()
    })
}

pub fn path_word(profile: Profile, path: &Path) -> io::Result<String> {
    let s = path
        .to_str()
        .filter(|s| !s.chars().any(unsafe_char))
        .ok_or_else(|| invalid("This path cannot be safely typed into a terminal"))?;
    if profile == Profile::Piro {
        return crate::shell::quoted(s);
    }
    #[cfg(windows)]
    {
        if s.contains(['%', '!', '"']) {
            return Err(invalid(
                "Command Prompt can expand this path. Use the native shell instead.",
            ));
        }
        Ok(format!("\"{s}\""))
    }
    #[cfg(unix)]
    {
        Ok(format!("'{}'", s.replace('\'', "'\\''")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const NONE: Modifiers = Modifiers::NONE;
    #[test]
    fn tui_shortcuts_and_cursor_modes() {
        assert_eq!(key(Key::F7, NONE, TermMode::empty()).unwrap(), b"\x1b[18~");
        assert_eq!(
            key(Key::ArrowUp, NONE, TermMode::APP_CURSOR).unwrap(),
            b"\x1bOA"
        );
        assert_eq!(
            key(Key::ArrowLeft, Modifiers::CTRL, TermMode::empty()).unwrap(),
            b"\x1b[1;5D"
        );
        assert_eq!(
            key(Key::C, Modifiers::CTRL, TermMode::empty()),
            Some(vec![3])
        );
        assert!(key(Key::C, NONE, TermMode::empty()).is_none());
    }
    #[test]
    fn sgr_coordinates_drag_release_and_override() {
        let m = TermMode::MOUSE_DRAG | TermMode::SGR_MOUSE;
        assert_eq!(
            mouse(m, 32, false, 250, 23, NONE).unwrap(),
            b"\x1b[<32;251;24M"
        );
        assert_eq!(mouse(m, 0, true, 0, 0, NONE).unwrap(), b"\x1b[<0;1;1m");
        assert!(mouse(m, 0, false, 0, 0, Modifiers::SHIFT).is_none());
        assert!(mouse(m, 35, false, 0, 0, NONE).is_none());
        assert!(mouse(TermMode::MOUSE_REPORT_CLICK, 0, false, 223, 0, NONE).is_none());
    }
    #[test]
    fn paste_preserves_joiners_but_filters_direction_and_escape_characters() {
        let text = "👨‍👩‍👧‍👦 می\u{200c}خواهم";
        assert_eq!(prepare_paste(text).unwrap(), (text.into(), false));
        for invalid in ["\x1b", "\u{200b}", "\u{2069}", "\u{202e}"] {
            assert!(prepare_paste(invalid).is_err());
        }
    }
    #[test]
    fn bracketed_paste_cannot_be_terminated_by_payload() {
        let m = TermMode::BRACKETED_PASTE;
        assert!(paste_bytes("alpha\x1b[201~\n", m).is_err());
        assert!(paste_bytes("alpha\u{009b}201~\n", m).is_err());
        assert_eq!(paste_bytes("a\r\nb", m).unwrap(), b"\x1b[200~a\nb\x1b[201~");
        assert!(prepare_paste("a\rb").unwrap().1);
        assert!(!prepare_paste("hello").unwrap().1);
        assert!(path_word(Profile::Piro, Path::new("a\nb")).is_err());
    }
}
