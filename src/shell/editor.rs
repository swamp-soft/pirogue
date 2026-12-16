use super::{BUILTINS, parse};
use crate::files::{home, unsafe_char};
use rustyline::{
    Context, Helper,
    completion::{Completer, Pair},
    highlight::Highlighter,
    hint::{Hinter, HistoryHinter},
    validate::Validator,
};
use std::{borrow::Cow, fs, path::PathBuf};

pub struct Assist(pub HistoryHinter);
impl Helper for Assist {}
impl Validator for Assist {}
impl Highlighter for Assist {
    fn highlight_hint<'h>(&self, h: &'h str) -> Cow<'h, str> {
        Cow::Owned(format!("\x1b[90m{h}\x1b[0m"))
    }
}
impl Hinter for Assist {
    type Hint = String;
    fn hint(&self, s: &str, pos: usize, ctx: &Context<'_>) -> Option<String> {
        self.0.hint(s, pos, ctx)
    }
}
impl Completer for Assist {
    type Candidate = Pair;
    fn complete(
        &self,
        line: &str,
        pos: usize,
        _: &Context<'_>,
    ) -> rustyline::Result<(usize, Vec<Pair>)> {
        let Ok((start, word, first)) = parse::completing(&line[..pos]) else {
            return Ok((pos, Vec::new()));
        };
        let mut opts = Vec::new();
        let split = word.rfind(std::path::is_separator).map_or(0, |i| i + 1);
        let (prefix, partial) = word.split_at(split);
        if first && prefix.is_empty() {
            opts.extend(
                BUILTINS
                    .iter()
                    .filter(|n| n.starts_with(partial))
                    .map(|n| Pair {
                        display: n.to_string(),
                        replacement: format!("{n} "),
                    }),
            );
        }
        let dir = if prefix.is_empty() {
            PathBuf::from(".")
        } else if (prefix.starts_with("~/") || cfg!(windows) && prefix.starts_with("~\\"))
            && let Some(h) = home()
        {
            h.join(&prefix[2..])
        } else {
            PathBuf::from(prefix)
        };
        let Ok(entries) = fs::read_dir(&dir) else {
            return Ok((start, opts));
        };
        let partial = if cfg!(windows) {
            partial.to_lowercase()
        } else {
            partial.to_string()
        };
        for entry in entries.take(100_000).flatten() {
            let Ok(mut name) = entry.file_name().into_string() else {
                continue;
            };
            let matches = if cfg!(windows) {
                name.to_lowercase().starts_with(&partial)
            } else {
                name.starts_with(&partial)
            };
            if !matches
                || (name.starts_with('.') && !partial.starts_with('.'))
                || name.chars().any(unsafe_char)
            {
                continue;
            }
            let is_dir = entry.file_type().is_ok_and(|m| m.is_dir());
            if is_dir {
                name.push(std::path::MAIN_SEPARATOR);
            }
            let mut word = dir.join(&name).to_string_lossy().into_owned();
            if prefix.is_empty() {
                word = if first {
                    format!(".{}{name}", std::path::MAIN_SEPARATOR)
                } else {
                    name.clone()
                };
            }
            let Ok(mut replacement) = parse::quoted(&word) else {
                continue;
            };
            if !is_dir {
                replacement.push(' ');
            }
            opts.push(Pair {
                display: name,
                replacement,
            });
            if opts.len() >= 1024 {
                break;
            }
        }
        opts.sort_unstable_by(|a, b| a.display.cmp(&b.display));
        Ok((start, opts))
    }
}
