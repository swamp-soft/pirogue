//! File paths under the pointer in terminal text, resolved against the folders
//! the tab's programs are working in. Program output is untrusted: a link only
//! ever names an existing local file or folder for Pirogue's own viewer. It
//! never runs, launches or follows anything. On Windows, share and device paths
//! are refused before any disk access; elsewhere a lookup can still block on a
//! remote mount, so resolution runs on a worker that checks a stop token
//! between disk accesses.
use crate::files::absolute;
use crate::fs;
use crate::job::Control;
use alacritty_terminal::term::cell::{Cell, Flags};
use std::io;
use std::path::{Path, PathBuf};

/// A piece of one terminal row that may name a file, by column span.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub start: usize,
    pub end: usize,
    pub text: String,
    pub line: Option<u64>,
}

/// What a link opens: an existing regular file or folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub path: PathBuf,
    pub line: Option<u64>,
    pub folder: bool,
}

const OPENERS: &str = "([{<\"'`";
const BREAKS: &str = "()[]{}<>\"'`|,;";
const MAX_LEN: usize = 1024;

fn closer(c: char) -> char {
    match c {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        '<' => '>',
        other => other,
    }
}

/// The row's characters with their starting columns, skipping wide-character spacers.
fn chars(row: &[Cell]) -> (Vec<char>, Vec<usize>) {
    let mut text = Vec::with_capacity(row.len());
    let mut cols = Vec::with_capacity(row.len());
    for (col, cell) in row.iter().enumerate() {
        if cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            continue;
        }
        text.push(cell.c);
        cols.push(col);
    }
    (text, cols)
}

/// Possible paths at `col`, most specific first: an OSC 8 `file:` link, text
/// enclosed by brackets or quotes (which may contain spaces), then the word.
pub fn candidates(row: &[Cell], col: usize) -> Vec<Candidate> {
    let mut out = Vec::new();
    if let Some(uri) = row.get(col).and_then(Cell::hyperlink) {
        let uri = uri.uri().to_owned();
        if let Some(path) = file_uri(&uri) {
            let same = |c: &Cell| c.hyperlink().is_some_and(|h| h.uri() == uri);
            let start = (0..=col)
                .rev()
                .take_while(|&i| same(&row[i]))
                .last()
                .unwrap_or(col);
            let end = (col..row.len())
                .take_while(|&i| same(&row[i]))
                .last()
                .unwrap_or(col)
                + 1;
            out.push(Candidate {
                start,
                end,
                text: path,
                line: None,
            });
        }
    }
    let (text, cols) = chars(row);
    let Some(k) = cols.iter().rposition(|&c| c <= col) else {
        return out;
    };
    if text[k].is_whitespace() {
        return out;
    }
    let width = |i: usize| {
        if row[cols[i]].flags.contains(Flags::WIDE_CHAR) {
            2
        } else {
            1
        }
    };
    let mut push = |from: usize, to: usize| {
        // Trim spaces and trailing sentence punctuation, then read a line suffix.
        let (mut from, mut to) = (from, to);
        while from < to && text[from].is_whitespace() {
            from += 1;
        }
        while to > from && (text[to - 1].is_whitespace() || ".,:;!?".contains(text[to - 1])) {
            to -= 1;
        }
        if from >= to || !(from..to).contains(&k) {
            return;
        }
        let raw: String = text[from..to].iter().collect();
        let (path, line) = split_line(&raw);
        if plausible(path) && !out.iter().any(|c| c.text == path) {
            out.push(Candidate {
                start: cols[from],
                end: cols[to - 1] + width(to - 1),
                text: path.to_owned(),
                line,
            });
        }
    };
    // Enclosed: the nearest opener to the left whose closer comes after `k`.
    if let Some(open) = (0..k).rev().find(|&i| OPENERS.contains(text[i]))
        && let Some(close) = (k..text.len()).find(|&i| text[i] == closer(text[open]))
        && close > k
    {
        push(open + 1, close);
    }
    // Word: a run without spaces or bracket and quote characters.
    let broken = |c: char| c.is_whitespace() || BREAKS.contains(c);
    if !broken(text[k]) {
        let from = (0..k).rev().find(|&i| broken(text[i])).map_or(0, |i| i + 1);
        let to = (k..text.len())
            .find(|&i| broken(text[i]))
            .unwrap_or(text.len());
        push(from, to);
    }
    out
}

/// `path:12`, `path:12:3` and `path#L12` carry a line number.
fn split_line(raw: &str) -> (&str, Option<u64>) {
    if let Some((path, n)) = raw.rsplit_once("#L")
        && let Ok(n) = n.parse()
    {
        return (path, Some(n));
    }
    let mut path = raw;
    let mut numbers = Vec::new();
    while numbers.len() < 2
        && let Some((head, tail)) = path.rsplit_once(':')
        && !tail.is_empty()
        && tail.bytes().all(|b| b.is_ascii_digit())
        && !head.is_empty()
    {
        numbers.push(tail);
        path = head;
    }
    let line = numbers.last().and_then(|n| n.parse().ok());
    (path, line)
}

fn plausible(text: &str) -> bool {
    if text.is_empty() || text.len() > MAX_LEN || text.chars().any(char::is_control) {
        return false;
    }
    // URLs and network paths are not files on this machine.
    if text.contains("://") || doubled(text) {
        return false;
    }
    if text.contains('/') || text.contains('\\') {
        return true;
    }
    // A bare name needs an extension: `README.md`, `render.png`.
    text.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty()
            && (1..=8).contains(&ext.len())
            && ext.chars().all(|c| c.is_ascii_alphanumeric())
            && ext.chars().any(|c| c.is_ascii_alphabetic())
    })
}

/// Two leading separators in any mix (`\\\\`, `//`, `/\\`, `\\/`) name a network share or a
/// device on Windows, whichever way the slashes lean.
fn doubled(text: &str) -> bool {
    let mut c = text.chars();
    matches!((c.next(), c.next()), (Some('/' | '\\'), Some('/' | '\\')))
}

/// Whether a path is refused before any disk access. On Windows, UNC shares,
/// devices and `\\?\` forms other than a drive letter are refused here. A drive
/// letter can still be a mapped network drive, and on other systems remote
/// mounts are not refused lexically, so resolution also runs on a worker that
/// checks a stop token between disk accesses.
pub(crate) fn local(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        match path.components().next() {
            Some(Component::Prefix(p)) => {
                matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
            }
            _ => true,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        true
    }
}

fn file_uri(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    // file:///C:/x, file://localhost/x and file:///x are local; other hosts are not.
    let path = if let Some(p) = rest.strip_prefix("localhost/") {
        format!("/{p}")
    } else if rest.starts_with('/') {
        rest.to_owned()
    } else {
        return None;
    };
    let path = percent_decode(&path)?;
    #[cfg(windows)]
    let path = match path.as_bytes() {
        [b'/', d, b':', ..] if d.is_ascii_alphabetic() => path[1..].replace('/', "\\"),
        _ => return None,
    };
    plausible(&path).then_some(path)
}

fn percent_decode(s: &str) -> Option<String> {
    let mut out = Vec::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The first candidate that names an existing file or folder, relative paths
/// tried against each base in order. A link itself only opens a folder target;
/// links to files stay excluded from preview, as in Files. `ctl` is checked
/// between disk accesses, so a cancelled lookup stops at the next boundary
/// instead of walking every candidate; an access already in flight finishes
/// first, and a slow or remote mount can still hold that one call.
pub fn resolve(
    candidates: &[Candidate],
    bases: &[PathBuf],
    ctl: &Control,
) -> io::Result<Option<(Candidate, Target)>> {
    for c in candidates {
        ctl.check()?;
        let Some(named) = expand(&c.text) else {
            continue;
        };
        let tries: Vec<PathBuf> = if absolute(&named) {
            vec![named]
        } else if relative_ok(&named) {
            bases.iter().map(|b| b.join(&named)).collect()
        } else {
            continue;
        };
        for path in tries {
            ctl.check()?;
            if let Some(target) = check(&path, c.line) {
                return Ok(Some((c.clone(), target)));
            }
        }
    }
    Ok(None)
}

/// `./x` and `~/x` with what follows still relative, so neither prefix can hide a share
/// (`./\\\\server`), a root (`.//etc`) or a drive (`~/C:\\x`).
fn expand(text: &str) -> Option<PathBuf> {
    let dot = text.strip_prefix("./").or_else(|| text.strip_prefix(".\\"));
    let home = text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\"));
    match (dot, home) {
        (Some(rest), _) => relative_rest(rest).then(|| PathBuf::from(rest)),
        (_, Some(rest)) if relative_rest(rest) => crate::files::home().map(|h| h.join(rest)),
        (_, Some(_)) => None,
        _ => Some(PathBuf::from(text)),
    }
}

fn relative_rest(rest: &str) -> bool {
    !rest.starts_with(['/', '\\']) && relative_ok(Path::new(rest))
}

/// `C:name` is relative to another drive's current folder; never guess it.
fn relative_ok(path: &Path) -> bool {
    !matches!(
        path.components().next(),
        Some(std::path::Component::Prefix(_))
    ) && !path.has_root()
}

fn check(path: &Path, line: Option<u64>) -> Option<Target> {
    if !local(path) {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    let linked = meta.file_type().is_symlink() || crate::files::is_link(&meta);
    // Only a link to a folder opens. On Windows the link itself says whether it is one and
    // where it points, so a link to a file or off this machine is never followed.
    #[cfg(windows)]
    if linked {
        use std::os::windows::fs::MetadataExt;
        const DIRECTORY: u32 = 0x10;
        if meta.file_attributes() & DIRECTORY == 0 || !local(&fs::read_link(path).ok()?) {
            return None;
        }
    }
    let real = fs::canonicalize(path).ok()?;
    if !local(&real) {
        return None;
    }
    let target = fs::metadata(&real).ok()?;
    if target.is_dir() {
        return Some(Target {
            path: real,
            line: None,
            folder: true,
        });
    }
    (!linked && target.is_file()).then_some(Target {
        path: real,
        line,
        folder: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(text: &str) -> Vec<Cell> {
        text.chars()
            .map(|c| Cell {
                c,
                ..Cell::default()
            })
            .collect()
    }

    fn texts(line: &str, col: usize) -> Vec<String> {
        candidates(&row(line), col)
            .into_iter()
            .map(|c| c.text)
            .collect()
    }

    /// Resolve with a token that is never cancelled.
    fn resolve_all(candidates: &[Candidate], bases: &[PathBuf]) -> Option<(Candidate, Target)> {
        resolve(candidates, bases, &Control::default()).unwrap()
    }

    #[test]
    fn agent_tool_lines_yield_the_path_inside_the_brackets() {
        let line = "● Update(src\\example\\Program.cs)";
        let col = line.chars().position(|c| c == '(').unwrap() + 3;
        assert_eq!(texts(line, col), ["src\\example\\Program.cs"]);
        let c = &candidates(&row(line), col)[0];
        assert_eq!((c.start, c.end), (9, line.chars().count() - 1));
        assert!(texts(line, 3).is_empty(), "the tool name is not a path");
    }

    #[test]
    fn spaces_inside_quotes_and_line_suffixes_are_kept() {
        let line = r#"Read("C:\Program Files\Tool\notes.md")"#;
        assert_eq!(texts(line, 20)[0], r"C:\Program Files\Tool\notes.md");
        let line = "error at src/ui/mod.rs:183:9, see above";
        let c = &candidates(&row(line), 12)[0];
        assert_eq!((c.text.as_str(), c.line), ("src/ui/mod.rs", Some(183)));
        let line = "wrote renders/hull.png.";
        assert_eq!(texts(line, 10), ["renders/hull.png"]);
        assert_eq!(split_line("a.rs#L42"), ("a.rs", Some(42)));
        assert_eq!(split_line("C:\\x.rs"), ("C:\\x.rs", None));
    }

    #[test]
    fn plain_words_urls_and_network_paths_are_not_links() {
        for (line, col) in [
            ("just some words", 6),
            ("version 0.2.0 shipped", 9),
            ("see https://example.com/a.md", 12),
            (r"\\server\share\x.md", 5),
        ] {
            assert!(texts(line, col).is_empty(), "{line}");
        }
        assert_eq!(texts("open README.md now", 7), ["README.md"]);
    }

    #[test]
    fn resolution_uses_the_first_base_that_has_the_file() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        fs::create_dir_all(b.path().join("docs")).unwrap();
        fs::write(b.path().join("docs/plan.md"), "# plan").unwrap();
        let line = "Write(docs/plan.md:3)";
        let found = resolve_all(
            &candidates(&row(line), 8),
            &[a.path().to_owned(), b.path().to_owned()],
        )
        .unwrap();
        assert_eq!(found.1.line, Some(3));
        assert!(!found.1.folder);
        assert_eq!(
            found.1.path,
            fs::canonicalize(b.path().join("docs/plan.md")).unwrap()
        );
        let folder = resolve_all(&candidates(&row("cd docs/"), 4), &[b.path().to_owned()]).unwrap();
        assert!(folder.1.folder);
        assert!(
            resolve_all(
                &candidates(&row("docs/missing.md"), 3),
                &[b.path().to_owned()]
            )
            .is_none()
        );
    }

    #[test]
    fn a_cancelled_lookup_stops_before_resolving() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("plan.md"), "# plan").unwrap();
        let bases = [dir.path().to_owned()];
        let ctl = Control::default();
        ctl.cancel();
        let err = resolve(&candidates(&row("open plan.md"), 7), &bases, &ctl).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        // The same link still resolves with a live token.
        assert!(resolve_all(&candidates(&row("open plan.md"), 7), &bases).is_some());
    }

    #[test]
    fn network_paths_never_pass_whichever_way_the_slashes_lean() {
        for text in [
            r"\\server\share\x.md",
            "//server/share/x.md",
            r"/\server\share\x.md",
            r"\/server/share/x.md",
            r"/\.\pipe\x.md",
        ] {
            assert!(!plausible(text), "{text}");
            let line = format!("Read({text})");
            assert!(texts(&line, 7).is_empty(), "{text}");
        }
        // `./` and `~/` must leave a relative path, never a share, root or drive.
        for text in [
            r".\\\server\share\x.md",
            r"./\\server\share\x.md",
            ".///server/share/x.md",
            ".//etc/x.md",
            r"./\x.md",
            r"~/\\server\share\x.md",
            "~///server/share/x.md",
            "~//etc/x.md",
        ] {
            assert_eq!(expand(text), None, "{text}");
        }
        // A drive only exists on Windows. Elsewhere `C:\x.md` is an ordinary file name.
        #[cfg(windows)]
        assert_eq!(expand(r"~\C:\x.md"), None);
        assert_eq!(
            expand("./docs/plan.md"),
            Some(PathBuf::from("docs/plan.md"))
        );
        assert_eq!(expand("docs/plan.md"), Some(PathBuf::from("docs/plan.md")));
    }

    #[cfg(windows)]
    #[test]
    fn only_drive_paths_are_local_on_windows() {
        for path in [
            r"\\server\share\x.md",
            r"/\server\share\x.md",
            r"\\?\UNC\server\share\x.md",
            r"\\.\pipe\x",
            r"\\?\Volume{0}\x",
        ] {
            assert!(!local(Path::new(path)), "{path}");
        }
        for path in [r"C:\x.md", r"\\?\C:\x.md", r"docs\x.md", r"\x.md"] {
            assert!(local(Path::new(path)), "{path}");
        }
        // A share never reaches the disk checks, as given or as a base.
        let c = Candidate {
            start: 0,
            end: 1,
            text: "x.md".into(),
            line: None,
        };
        assert!(check(Path::new(r"\\server\share\x.md"), None).is_none());
        assert!(resolve_all(&[c], &[PathBuf::from(r"\\server\share")]).is_none());
    }

    #[test]
    fn a_link_to_a_file_never_opens_but_a_link_to_a_folder_does() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("real.md"), "# real").unwrap();
        fs::create_dir(dir.path().join("docs")).unwrap();
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink("real.md", dir.path().join("link.md")).is_ok()
            && std::os::unix::fs::symlink("docs", dir.path().join("docs-link")).is_ok();
        // Windows needs Developer Mode or elevation to create symbolic links.
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(
            dir.path().join("real.md"),
            dir.path().join("link.md"),
        )
        .is_ok()
            && std::os::windows::fs::symlink_dir(
                dir.path().join("docs"),
                dir.path().join("docs-link"),
            )
            .is_ok();
        if !made {
            return;
        }
        let base = [dir.path().to_owned()];
        assert!(resolve_all(&candidates(&row("open link.md"), 7), &base).is_none());
        let folder = resolve_all(&candidates(&row("cd docs-link/"), 5), &base).unwrap();
        assert!(folder.1.folder);
        assert_eq!(
            folder.1.path,
            fs::canonicalize(dir.path().join("docs")).unwrap()
        );
    }

    #[cfg(windows)]
    #[test]
    fn file_uris_are_local_paths_only() {
        assert_eq!(
            file_uri("file:///C:/Users/x/My%20Notes.md").as_deref(),
            Some(r"C:\Users\x\My Notes.md")
        );
        assert_eq!(file_uri("file://server/share/x.md"), None);
        assert_eq!(file_uri("https://example.com/x.md"), None);
    }
}
