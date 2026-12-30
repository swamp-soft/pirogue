//! Encode keyboard and mouse input for the active terminal mode. Keep these
//! rules independent of focus, local selection and app keyboard shortcuts.
use super::Profile;
use crate::files::{invalid, unsafe_char};
use alacritty_terminal::term::TermMode;
use eframe::egui::{Key, Modifiers};
use std::io;
use std::path::{Path, PathBuf};

/// Shift+Enter asks the foreground program for a line break instead of a
/// submit. Unix programs read a bare line feed as Ctrl+J. A Windows
/// pseudoconsole would turn that byte into Ctrl+Enter, which console programs
/// leave unbound. Send the key itself there as a win32-input-mode press and
/// release (virtual key 13, scan code 28, shift state 16) carrying a line
/// feed: programs reading key records get Shift+Enter and programs reading
/// bytes get the line feed. Line-based programs that know neither ignore it.
#[cfg(windows)]
const LINE_BREAK: &[u8] = b"\x1b[13;28;10;1;16;1_\x1b[13;28;10;0;16;1_";
#[cfg(not(windows))]
const LINE_BREAK: &[u8] = b"\n";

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
        Key::Enter if m.shift && !(m.ctrl || m.alt || m.mac_cmd) => Some(LINE_BREAK.to_vec()),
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

/// The most text that moves between the clipboard and a terminal at once, in either direction:
/// a paste, a program's clipboard write or the answer to its clipboard read.
pub const TEXT_LIMIT: usize = 64 << 20;
/// The most file paths accepted in a single drop or clipboard file paste.
pub const MAX_PATHS: usize = 4096;
/// The most bytes typed into a terminal at once: a base64 clipboard answer to `TEXT_LIMIT` bytes,
/// with its escape sequence.
pub const INPUT_LIMIT: usize = TEXT_LIMIT.div_ceil(3) * 4 + 64;

/// Paste text that passed validation, with line endings normalized to `\n`. Only
/// [`prepare_paste`] makes one, so text is checked and copied once however it's delivered.
#[derive(Debug, PartialEq, Eq)]
pub struct Checked {
    text: String,
    review: bool,
    lines: usize,
}

impl Checked {
    pub fn text(&self) -> &str {
        &self.text
    }
    /// Number of lines in `text` (a trailing newline ends the last line).
    pub fn lines(&self) -> usize {
        self.lines
    }
    /// Text with a newline or tab, or over 4 KiB, can run commands or hide them. Ask first.
    pub fn needs_review(&self) -> bool {
        self.review
    }
    /// The bytes to type. Bracketed paste wraps the text. Otherwise each newline becomes the
    /// carriage return a key press sends. The text's buffer is reused.
    pub fn into_bytes(self, mode: TermMode) -> Vec<u8> {
        let mut bytes = self.text.into_bytes();
        if mode.contains(TermMode::BRACKETED_PASTE) {
            const START: &[u8] = b"\x1b[200~";
            const END: &[u8] = b"\x1b[201~";
            bytes.reserve_exact(START.len() + END.len());
            bytes.splice(0..0, START.iter().copied());
            bytes.extend_from_slice(END);
        } else {
            for b in &mut bytes {
                if *b == b'\n' {
                    *b = b'\r';
                }
            }
        }
        bytes
    }
}

/// Check and normalize paste text in one pass: `\r\n` and `\r` become `\n`, and escape,
/// control or direction characters reject the whole paste, so a payload can't end bracketed
/// paste early or reorder what the reviewer saw.
pub fn prepare_paste(text: &str) -> io::Result<Checked> {
    if text.len() > TEXT_LIMIT {
        return Err(invalid(format!(
            "Paste is limited to {} MiB",
            TEXT_LIMIT >> 20
        )));
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut review = text.len() > 4096;
    let mut newlines = 0usize;
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                chars.next_if_eq(&'\n');
                out.push('\n');
                newlines += 1;
                review = true;
            }
            '\n' => {
                out.push('\n');
                newlines += 1;
                review = true;
            }
            '\t' => {
                out.push('\t');
                review = true;
            }
            c if crate::files::unsafe_text_char(c) => {
                return Err(invalid(
                    "Paste contains escape, control or direction characters",
                ));
            }
            c => out.push(c),
        }
    }
    let lines = if out.is_empty() {
        0
    } else if out.ends_with('\n') {
        newlines
    } else {
        newlines + 1
    };
    Ok(Checked {
        text: out,
        review,
        lines,
    })
}

/// Shell quoting dialect used when formatting filesystem paths as literal arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    Piro,
    PowerShell,
    Cmd,
    Posix,
    Fish,
}

impl Shell {
    pub fn from_profile(profile: Profile) -> Self {
        match profile {
            Profile::Piro => Self::Piro,
            #[cfg(windows)]
            Profile::System => Self::Cmd,
            #[cfg(not(windows))]
            Profile::System => Self::Posix,
        }
    }
}

fn push_checked(out: &mut String, text: &str, limit: usize) -> io::Result<()> {
    if out.len().saturating_add(text.len()) > limit {
        return Err(invalid(format!(
            "Paths exceed {} MiB",
            (limit >> 20).max(1)
        )));
    }
    out.push_str(text);
    Ok(())
}

fn push_char_checked(out: &mut String, c: char, limit: usize) -> io::Result<()> {
    if out.len().saturating_add(c.len_utf8()) > limit {
        return Err(invalid(format!(
            "Paths exceed {} MiB",
            (limit >> 20).max(1)
        )));
    }
    out.push(c);
    Ok(())
}

fn push_word_for(shell: Shell, path: &Path, out: &mut String, limit: usize) -> io::Result<()> {
    let s = path
        .to_str()
        .filter(|s| !s.chars().any(unsafe_char))
        .ok_or_else(|| invalid("This path cannot be safely typed into a terminal"))?;
    let start = out.len();
    let res = (|| -> io::Result<()> {
        match shell {
            Shell::Piro => {
                push_char_checked(out, '\'', limit)?;
                for c in s.chars() {
                    push_char_checked(out, c, limit)?;
                    if c == '\'' {
                        push_char_checked(out, '\'', limit)?;
                    }
                }
                push_char_checked(out, '\'', limit)
            }
            Shell::PowerShell => {
                // PowerShell treats ASCII and Unicode single quotes as string delimiters inside '...'.
                push_char_checked(out, '\'', limit)?;
                for c in s.chars() {
                    push_char_checked(out, c, limit)?;
                    if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') {
                        push_char_checked(out, c, limit)?;
                    }
                }
                push_char_checked(out, '\'', limit)
            }
            Shell::Cmd => {
                if s.contains(['%', '!', '"']) {
                    return Err(invalid(
                        "Command Prompt can expand this path. Use the native shell instead.",
                    ));
                }
                // A trailing backslash before the closing quote escapes it in Windows CRT argv parsing.
                let dot = s.ends_with('\\');
                let needed = s.len().saturating_add(2 + usize::from(dot));
                if out.len().saturating_add(needed) > limit {
                    return Err(invalid(format!(
                        "Paths exceed {} MiB",
                        (limit >> 20).max(1)
                    )));
                }
                out.push('"');
                out.push_str(s);
                if dot {
                    out.push('.');
                }
                out.push('"');
                Ok(())
            }
            Shell::Posix => {
                push_char_checked(out, '\'', limit)?;
                for c in s.chars() {
                    if c == '\'' {
                        push_checked(out, "'\\''", limit)?;
                    } else {
                        push_char_checked(out, c, limit)?;
                    }
                }
                push_char_checked(out, '\'', limit)
            }
            Shell::Fish => {
                push_char_checked(out, '\'', limit)?;
                for c in s.chars() {
                    if matches!(c, '\\' | '\'') {
                        push_char_checked(out, '\\', limit)?;
                    }
                    push_char_checked(out, c, limit)?;
                }
                push_char_checked(out, '\'', limit)
            }
        }
    })();
    if res.is_err() {
        out.truncate(start);
    }
    res
}

pub fn path_word_for(shell: Shell, path: &Path) -> io::Result<String> {
    let mut out = String::new();
    push_word_for(shell, path, &mut out, TEXT_LIMIT)?;
    Ok(out)
}

pub fn path_word(profile: Profile, path: &Path) -> io::Result<String> {
    path_word_for(Shell::from_profile(profile), path)
}

fn path_words_with(
    shell: Shell,
    paths: &[PathBuf],
    max_paths: usize,
    max_bytes: usize,
) -> io::Result<String> {
    if paths.len() > max_paths {
        return Err(invalid(format!("Too many paths (limit {max_paths})")));
    }
    let mut words = String::new();
    let word_limit = max_bytes.saturating_sub(1);
    for path in paths {
        push_word_for(shell, path, &mut words, word_limit)?;
        push_char_checked(&mut words, ' ', max_bytes)?;
    }
    Ok(words)
}

pub fn path_words_for(shell: Shell, paths: &[PathBuf]) -> io::Result<String> {
    path_words_with(shell, paths, MAX_PATHS, TEXT_LIMIT)
}

pub fn path_words(profile: Profile, paths: &[PathBuf]) -> io::Result<String> {
    path_words_for(Shell::from_profile(profile), paths)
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
    fn shift_enter_breaks_the_line_and_other_enter_chords_keep_their_bytes() {
        let enter = |m| key(Key::Enter, m, TermMode::empty()).unwrap();
        assert_eq!(enter(NONE), b"\r");
        assert_eq!(enter(Modifiers::ALT), b"\x1b\r");
        assert_eq!(enter(Modifiers::CTRL), b"\r");
        assert_eq!(enter(Modifiers::CTRL | Modifiers::SHIFT), b"\r");
        assert_eq!(enter(Modifiers::ALT | Modifiers::SHIFT), b"\x1b\r");
        let shifted = enter(Modifiers::SHIFT);
        // A carriage return here would submit a half-written prompt.
        assert!(!shifted.contains(&b'\r'));
        #[cfg(windows)]
        assert_eq!(shifted, b"\x1b[13;28;10;1;16;1_\x1b[13;28;10;0;16;1_");
        #[cfg(not(windows))]
        assert_eq!(shifted, b"\n");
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
        let checked = prepare_paste(text).unwrap();
        assert_eq!((checked.text(), checked.needs_review()), (text, false));
        for invalid in ["\x1b", "\u{200b}", "\u{2069}", "\u{202e}"] {
            assert!(prepare_paste(invalid).is_err());
        }
    }
    #[test]
    fn bracketed_paste_cannot_be_terminated_by_payload() {
        let m = TermMode::BRACKETED_PASTE;
        assert!(prepare_paste("alpha\x1b[201~\n").is_err());
        assert!(prepare_paste("alpha\u{009b}201~\n").is_err());
        let bytes = |text: &str, mode| prepare_paste(text).unwrap().into_bytes(mode);
        assert_eq!(bytes("a\r\nb\rc", m), b"\x1b[200~a\nb\nc\x1b[201~");
        assert_eq!(bytes("a\r\nb\n", TermMode::empty()), b"a\rb\r");
        assert!(prepare_paste("a\rb").unwrap().needs_review());
        assert!(!prepare_paste("hello").unwrap().needs_review());
        assert!(prepare_paste(&"x".repeat(4097)).unwrap().needs_review());
        assert!(path_word(Profile::Piro, Path::new("a\nb")).is_err());
    }
    #[test]
    fn the_text_limit_is_inclusive() {
        let at = "x".repeat(TEXT_LIMIT);
        assert_eq!(prepare_paste(&at).unwrap().text().len(), TEXT_LIMIT);
        assert!(prepare_paste(&(at + "x")).is_err());
        // A clipboard answer to the largest text still fits one terminal input.
        let base64 = TEXT_LIMIT.div_ceil(3) * 4;
        assert!(base64 + "\x1b]52;c;\x1b\\".len() <= INPUT_LIMIT);
    }
    #[test]
    fn path_words_quotes_each_shell_dialect_literally_and_enforces_limits() {
        let paths = [
            PathBuf::from(r"C:\work\first file.txt"),
            PathBuf::from(r"C:\work\my 'quoted' folder"),
            PathBuf::from(r"\\server\share\notes 📁"),
        ];
        let piro = path_words(Profile::Piro, &paths).unwrap();
        assert_eq!(
            piro,
            r"'C:\work\first file.txt' 'C:\work\my ''quoted'' folder' '\\server\share\notes 📁' "
        );
        let checked = prepare_paste(&piro).unwrap();
        assert!(!checked.needs_review());
        assert_eq!(checked.text(), piro);

        // PowerShell doubles ASCII and Unicode single quotes so curly apostrophes stay literal.
        let curly = PathBuf::from("C:\\work\\O\u{2019}Brien \u{2018}a\u{201a}b\u{201b} '$HOME.txt");
        assert_eq!(
            path_word_for(Shell::PowerShell, &curly).unwrap(),
            "'C:\\work\\O\u{2019}\u{2019}Brien \u{2018}\u{2018}a\u{201a}\u{201a}b\u{201b}\u{201b} ''$HOME.txt'"
        );

        // POSIX shells (including Bash on Windows) use single quotes so $, backticks and \ never expand.
        let posix = PathBuf::from(r#"C:\work\$HOME\`id`\O'Brien.txt"#);
        assert_eq!(
            path_word_for(Shell::Posix, &posix).unwrap(),
            r#"'C:\work\$HOME\`id`\O'\''Brien.txt'"#
        );

        // Fish escapes backslashes and apostrophes inside single quotes.
        assert_eq!(
            path_word_for(Shell::Fish, &posix).unwrap(),
            r#"'C:\\work\\$HOME\\`id`\\O\'Brien.txt'"#
        );

        // Command Prompt double-quotes paths, preserves trailing backslashes with `.`,
        // and rejects expansion metacharacters.
        assert_eq!(
            path_words_for(Shell::Cmd, &paths).unwrap(),
            r#""C:\work\first file.txt" "C:\work\my 'quoted' folder" "\\server\share\notes 📁" "#
        );
        assert_eq!(
            path_words_for(
                Shell::Cmd,
                &[PathBuf::from(r"C:\"), PathBuf::from(r"D:\two files.txt")],
            )
            .unwrap(),
            r#""C:\." "D:\two files.txt" "#
        );
        for bad in [r"C:\%TEMP%\a", r"C:\!var!\a", r#"C:\a"b"#] {
            assert!(path_word_for(Shell::Cmd, Path::new(bad)).is_err());
        }

        // Piro path quoting matches the Piro shell lexer's `quoted` helper.
        for path in &paths {
            assert_eq!(
                path_word_for(Shell::Piro, path).unwrap(),
                crate::shell::quoted(path.to_str().unwrap()).unwrap()
            );
        }

        assert_eq!(path_words(Profile::Piro, &[]).unwrap(), "");
        assert!(
            path_words(
                Profile::Piro,
                &[PathBuf::from("safe.txt"), PathBuf::from("bad\nname.txt")],
            )
            .is_err()
        );

        // Count and byte boundaries are exact with tiny fixtures.
        let two = [PathBuf::from("ab"), PathBuf::from("cd")];
        // `'ab' 'cd' ` is 10 bytes.
        assert_eq!(
            path_words_with(Shell::Piro, &two, 2, 10).unwrap(),
            "'ab' 'cd' "
        );
        assert!(path_words_with(Shell::Piro, &two, 1, 100).is_err());
        assert!(path_words_with(Shell::Piro, &two, 2, 9).is_err());
        // Single escaping-heavy path fails mid-stream within the byte budget.
        assert!(path_words_with(Shell::Posix, &[PathBuf::from("''''''")], 1, 12).is_err());

        // Precomputed line count matches `split_inclusive('\n').count()` for every shape.
        for sample in ["", "abc", "\n", "a\n", "a\nb", "a\r\nb\r", "\n\n"] {
            let checked = prepare_paste(sample).unwrap();
            assert_eq!(
                checked.lines(),
                checked.text().split_inclusive('\n').count(),
                "{sample:?}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn cmd_drive_root_and_following_path_stay_separate_windows_argv() {
        use windows::Win32::{
            Foundation::{HLOCAL, LocalFree},
            UI::Shell::CommandLineToArgvW,
        };
        use windows_core::PCWSTR;

        let parse_argv = |cmdline: &str| -> Vec<String> {
            let wide: Vec<u16> = cmdline.encode_utf16().chain(Some(0)).collect();
            let mut argc = 0i32;
            // SAFETY: `wide` is NUL-terminated and outlives the call. When
            // non-null, `argv` is an array of `argc` NUL-terminated UTF-16
            // pointers owned by a single `LocalAlloc` block freed once via
            // `LocalFree` before returning.
            unsafe {
                let argv = CommandLineToArgvW(PCWSTR(wide.as_ptr()), &mut argc);
                assert!(!argv.is_null());
                let slice = std::slice::from_raw_parts(argv, argc as usize);
                let out = slice
                    .iter()
                    .map(|p| p.to_string().unwrap())
                    .collect::<Vec<_>>();
                let _ = LocalFree(Some(HLOCAL(argv.cast())));
                out
            }
        };

        // Control: raw `"C:\"` before another argument merges in Windows CRT parsing.
        let broken = parse_argv(r#"prog.exe "C:\" "D:\two files.txt""#);
        assert_ne!(broken, vec!["prog.exe", r"C:\", r"D:\two files.txt"]);

        let formatted = path_words_for(
            Shell::Cmd,
            &[PathBuf::from(r"C:\"), PathBuf::from(r"D:\two files.txt")],
        )
        .unwrap();
        assert_eq!(
            parse_argv(&format!("prog.exe {formatted}")),
            vec!["prog.exe", r"C:\.", r"D:\two files.txt"]
        );
    }
}
