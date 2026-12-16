//! The line editor, file drops and executable launcher share one grammar.
//! Backslashes are literal so pasting a drive path never changes its bytes.
use crate::files::{invalid, unsafe_char};
use std::io;

pub type Pipeline = Vec<Vec<String>>;

#[derive(Default)]
struct Lexer {
    start: Option<usize>,
    value: String,
    quote: Option<char>,
    tilde: bool,
    pipeline: Pipeline,
    command: Vec<String>,
    jobs: Vec<Pipeline>,
}

impl Lexer {
    fn word(&mut self) {
        if self.start.take().is_some() {
            let mut value = std::mem::take(&mut self.value);
            if self.tilde
                && (value == "~"
                    || value.starts_with("~/")
                    || cfg!(windows) && value.starts_with("~\\"))
                && let Some(home) = crate::files::home()
                && let Some(home) = home.to_str()
            {
                value.replace_range(..1, home);
            }
            self.command.push(value);
        }
        self.tilde = false;
    }

    fn finish(&mut self, end: bool) -> io::Result<()> {
        self.word();
        if self.command.first().is_none_or(String::is_empty) {
            return Err(invalid("Expected a command"));
        }
        if self.pipeline.len() >= 32 || self.jobs.len() >= 64 {
            return Err(invalid("Too many pipeline stages"));
        }
        self.pipeline.push(std::mem::take(&mut self.command));
        if end {
            self.jobs.push(std::mem::take(&mut self.pipeline));
        }
        Ok(())
    }

    fn read(mut self, line: &str) -> io::Result<Self> {
        if line.len() > 64 * 1024 {
            return Err(invalid("Line exceeds 64 KiB"));
        }
        let mut chars = line.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            if crate::files::unsafe_text_char(c) && c != '\t' {
                return Err(invalid(
                    "A command must be a single line without control characters",
                ));
            }
            if let Some(q) = self.quote {
                if c == q {
                    if chars.next_if(|(_, c)| *c == q).is_some() {
                        self.value.push(c);
                    } else {
                        self.quote = None;
                    }
                } else {
                    self.value.push(c);
                }
                continue;
            }
            match c {
                ' ' | '\t' => self.word(),
                '|' => self.finish(false)?,
                '&' if chars.next_if(|(_, c)| *c == '&').is_some() => self.finish(true)?,
                '&' | ';' | '>' | '<' => {
                    return Err(invalid(
                        "Use | or && between commands. Quote literal punctuation.",
                    ));
                }
                _ => {
                    if self.start.is_none() {
                        self.tilde = c == '~';
                        self.start = Some(i);
                    }
                    if matches!(c, '\'' | '"') {
                        self.quote = Some(c);
                    } else {
                        self.value.push(c);
                    }
                }
            }
        }
        Ok(self)
    }
}

pub fn line(s: &str) -> io::Result<Vec<Pipeline>> {
    if s.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut l = Lexer::default().read(s)?;
    if l.quote.is_some() {
        return Err(invalid("Unclosed quote"));
    }
    l.finish(true)?;
    Ok(l.jobs)
}

pub fn completing(s: &str) -> io::Result<(usize, String, bool)> {
    let l = Lexer::default().read(s)?;
    Ok((l.start.unwrap_or(s.len()), l.value, l.command.is_empty()))
}

/// A quoted word can be inserted into an empty prompt without evaluation.
/// File drops stage the text for review and never append a newline.
pub fn quoted(s: &str) -> io::Result<String> {
    if s.chars().any(unsafe_char) {
        return Err(invalid(
            "This path contains control or direction characters",
        ));
    }
    Ok(format!("'{}'", s.replace('\'', "''")))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spaces_and_backslashes_round_trip() {
        for p in [
            "a b",
            "D:\\folder\\",
            "\\\\network\\dir",
            "cat 'x' | ls && echo",
            "emoji 😀",
            "~",
            "\"a'b\"",
            "--",
            "",
        ] {
            assert_eq!(
                line(&format!("echo {}", quoted(p).unwrap())).unwrap()[0][0][1],
                p
            );
        }
        for p in ["a\nb", "a\u{202e}b", "\x1b[33m"] {
            assert!(quoted(p).is_err());
        }
    }
    #[test]
    fn pipeline_is_parsed_before_launch() {
        let p = line(r#"cat "one two" | more && cd 'a''b' && echo x"y" >"#);
        assert!(p.is_err());
        let p = line(r#"cat "one two" | more && cd 'a''b' && echo x"y" "" "#).unwrap();
        assert_eq!(p.len(), 3);
        assert_eq!(p[0][0], ["cat", "one two"]);
        assert_eq!(p[0][1], ["more"]);
        assert_eq!(p[1][0], ["cd", "a'b"]);
        assert_eq!(p[2][0], ["echo", "xy", ""]);
        for bad in [
            "x; y", "x &", "||", "|y", "x |", "x &&", "x '", "x\nfoo", "x || y", "x \x1b",
        ] {
            assert!(line(bad).is_err(), "{bad:?}");
        }
        assert_eq!(completing("cd 'a b").unwrap(), (3, "a b".into(), false));
    }
}
