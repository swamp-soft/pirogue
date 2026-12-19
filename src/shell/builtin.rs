//! Built-in commands that only print. The browser demo's shell shares them.
use super::HELP;
use crate::files::{self, bytes, clean, date, invalid, label, unsafe_text_char};
use crate::fs;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::Path;

/// Classify the link itself without querying its target. A Windows junction
/// reports the directory attribute even when Metadata::is_dir returns false.
fn listed_directory(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
        meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY.0 != 0
    }
    #[cfg(not(windows))]
    meta.is_dir()
}

pub fn write(name: &str, args: &[OsString], out: &mut dyn Write) -> io::Result<u8> {
    match (name, args) {
        ("help", []) => writeln!(out, "{HELP}")?,
        ("pwd", []) => writeln!(out, "{}", label(&files::here()?))?,
        ("echo", _) => {
            for (i, arg) in args.iter().enumerate() {
                if i > 0 {
                    write!(out, " ")?;
                }
                write!(out, "{}", files::clean_text(&arg.to_string_lossy()))?;
            }
            writeln!(out)?;
        }
        ("ls", [] | [_]) => {
            let path = args.first().map_or(Path::new("."), Path::new);
            let mut list = Vec::new();
            for entry in fs::read_dir(path)?.take(100_001).flatten() {
                let Ok(meta) = entry.metadata() else { continue };
                let dir = listed_directory(&meta);
                let link = files::is_link(&meta);
                let mut name = clean(&entry.file_name().to_string_lossy());
                if link {
                    name.push('@')
                } else if dir {
                    name.push(std::path::MAIN_SEPARATOR)
                }
                list.push((!dir, name, meta));
            }
            if list.len() > 100_000 {
                return Err(invalid("More than 100,000 entries. Use find instead."));
            }
            list.sort_by_cached_key(|(file, name, _)| (*file, name.to_lowercase()));
            for (file, name, meta) in list {
                let size = if files::is_link(&meta) {
                    if file { "LINK" } else { "DIR LINK" }.into()
                } else if file {
                    bytes(meta.len())
                } else {
                    "DIR".into()
                };
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(files::epoch)
                    .map_or_else(|| "—".into(), date);
                writeln!(out, "{modified:<10}   {size:>11}   {name}")?;
            }
        }
        ("cat", [path]) if path == "-" => show_text(out, io::stdin().lock())?,
        ("cat", [path]) => show_text(out, files::regular(Path::new(path))?)?,
        _ => return Err(invalid("Invalid built-in arguments. Try help.")),
    }
    Ok(0)
}

pub fn show_text(out: &mut dyn Write, reader: impl io::Read) -> io::Result<()> {
    let data = files::read_limited(reader, 8 * 1024 * 1024)?;
    let s = std::str::from_utf8(&data).map_err(|_| invalid("Expected UTF-8 text"))?;
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\r' if it.peek() == Some(&'\n') => (),
            '\t' | '\n' => write!(out, "{c}")?,
            c if unsafe_text_char(c) => write!(out, "�")?,
            _ => write!(out, "{c}")?,
        }
    }
    if !s.ends_with('\n') {
        writeln!(out)?;
    }
    Ok(())
}
