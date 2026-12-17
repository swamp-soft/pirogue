//! Interactive, native shell. Commands are passed directly as argv. Never
//! hand user input to a command interpreter as a command string.
mod editor;
mod jump;
mod parse;

use crate::files::{self, bytes, clean, date, invalid, label, unsafe_text_char};
pub use parse::quoted;
use rustyline::{Config, Editor, error::ReadlineError, hint::HistoryHinter, history::MemHistory};
use std::env;
use std::ffi::OsString;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use unicode_width::UnicodeWidthChar;

const TOOLS: &[&str] = &[
    "lane",
    "grep",
    "find",
    "disk",
    "apps",
    "clean",
    "recovery",
    "paste-image",
];
const BUILTINS: &[&str] = &[
    "lane",
    "cd",
    "pwd",
    "ls",
    "cat",
    "echo",
    "clear",
    "exit",
    "help",
    "grep",
    "find",
    "disk",
    "apps",
    "clean",
    "recovery",
    "paste-image",
];
const HELP: &str =
    "Piro shell     Tab completes paths   Ctrl+R searches this session   Ctrl+D exits

  cd [DIR]   cd -       Change directory or go back
  cd WORDS              Jump to a folder you have visited, by part of its path
  ls [DIR]   pwd        List files or show the current directory
  cat FILE   echo ...   Read text or print arguments
  clear      exit [N]   Clear the screen or close the shell with code 0–255
  paste-image FILE.png  Save the clipboard image to a new PNG
  In Pirogue, paste a screenshot with Ctrl+V to insert a temporary PNG path.
  grep  find  disk  apps  clean  recovery  lane     Built-in tools • piro --help

Run programs by name from PATH or give an explicit path.
Use | for pipelines and && to continue on success. Backslashes stay literal.
Quote with ' or \", doubling a quote to insert it. No implicit substitutions.
Use an explicit system shell for scripting, background jobs and redirection.";

pub fn run(args: &[OsString]) -> io::Result<u8> {
    match args {
        [tool, name, rest @ ..] if tool == "--builtin" => {
            return write_builtin(name.to_str().unwrap_or(""), rest);
        }
        [option, script] if option == "-c" => {
            handle_interrupts()?;
            return Session::default()
                .execute(script.to_str().ok_or_else(|| invalid("Expected UTF-8"))?);
        }
        [] => (),
        _ => return Err(invalid("Usage: piro shell [-c COMMAND]")),
    }
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(invalid(
            "An interactive terminal is required. For a command use piro shell -c.",
        ));
    }
    handle_interrupts()?;
    interactive().map_err(io::Error::other)
}

#[cfg(windows)]
fn handle_interrupts() -> io::Result<()> {
    use windows::Win32::System::Console::{CTRL_C_EVENT, SetConsoleCtrlHandler};
    unsafe extern "system" fn on_signal(kind: u32) -> windows_core::BOOL {
        (kind == CTRL_C_EVENT).into()
    }
    // A launcher can leave CTRL_C_EVENT disabled for all descendants. Clear
    // that inherited bit before spawning any children, even for shell -c.
    // SAFETY: None selects the per-process flag and supplies no callback.
    unsafe { SetConsoleCtrlHandler(None, false) }.map_err(io::Error::other)?;
    // SAFETY: the callback is a stateless function valid for the process lifetime.
    // A handler (unlike setting the ignore flag) isn't inherited by new children.
    unsafe { SetConsoleCtrlHandler(Some(on_signal), true) }.map_err(io::Error::other)
}

#[cfg(unix)]
fn handle_interrupts() -> io::Result<()> {
    use signal_hook::{consts::signal::SIGINT, flag};
    // The foreground process group receives Ctrl+C. exec resets a handled
    // signal to its default disposition in each child.
    static INTERRUPTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    flag::register(SIGINT, &INTERRUPTED).map(|_| ())
}

fn welcome(columns: u16) -> String {
    let version = env!("CARGO_PKG_VERSION");
    let title = format!("Piro  {version}");
    let hint = [
        "Tab completes   Ctrl+R history   help lists commands",
        "Tab paths   Ctrl+R history   help",
        "Ctrl+R history",
        "help",
    ]
    .into_iter()
    .find(|s| title.len() + 4 + s.len() < usize::from(columns));
    match hint {
        Some(help) => format!("\x1b[1;36mPiro\x1b[0m  {version}    \x1b[90m{help}\x1b[0m"),
        None if title.len() < usize::from(columns) => title,
        None if columns > 4 => "Piro".into(),
        None => String::new(),
    }
}

/// Keep the end of the directory visible and leave at least a third of a
/// narrow pane free for typing. Only shorten the already sanitized label.
fn prompt_path(mut path: String, columns: u16, marker: &str) -> String {
    let cols = usize::from(columns);
    let budget = cols
        .saturating_sub((cols / 3).min(20) + marker.len() + " > ".len())
        .min(54);
    if budget == 0 {
        return String::new();
    }
    let mut width = 0;
    let mut start = path.len();
    for (idx, ch) in path.char_indices().rev() {
        let cells = ch.width().unwrap_or(1);
        width += cells;
        if width > budget {
            path.replace_range(..start, "…");
            break;
        }
        // Reserve one cell for the ellipsis only if we have to truncate.
        // Avoid starting the suffix with a combining mark.
        if width < budget && cells != 0 {
            start = idx;
        }
    }
    path
}

fn history_config() -> rustyline::Result<(Config, MemHistory)> {
    let config = Config::builder()
        .history_ignore_space(true)
        .max_history_size(1000)?
        .build();
    let history = MemHistory::with_config(&config);
    Ok((config, history))
}

fn interactive() -> rustyline::Result<u8> {
    let (config, history) = history_config()?;
    let mut editor = Editor::<editor::Assist, MemHistory>::with_history(config, history)?;
    editor.set_helper(Some(editor::Assist(HistoryHinter::new())));
    let mut session = Session::default();
    if env::var_os("PIROGUE_REMEMBER_FOLDERS").is_none_or(|v| v != "0") {
        session.places = jump::Places::local().ok();
    }
    let columns = editor.dimensions().map_or(80, |(cols, _)| cols);
    println!("{}", welcome(columns));
    let mut status = 0;
    loop {
        let dir = env::current_dir()
            .map(|p| label(&p))
            .unwrap_or_else(|_| "?".into());
        let marker = if status == 0 {
            "".into()
        } else {
            format!(" [{status}]")
        };
        let columns = editor.dimensions().map_or(80, |(cols, _)| cols);
        let dir = prompt_path(dir, columns, &marker);
        let text = format!("{dir}{marker} > ");
        let ansi = format!("\x1b[1;36m{dir}\x1b[0;31m{marker}\x1b[0;32m > \x1b[0m");
        match editor.readline(&(text.as_str(), ansi.as_str())) {
            Ok(line) => {
                if line.trim().is_empty() {
                    continue;
                }
                if !line.chars().any(unsafe_text_char) {
                    editor.add_history_entry(line.as_str())?;
                }
                session.private = line.starts_with(char::is_whitespace);
                match session.execute(&line) {
                    Ok(s) => status = s,
                    Err(e) => {
                        eprintln!("\x1b[31mpiro\x1b[0m  {}", clean(&e.to_string()));
                        status = 1;
                    }
                }
                if session.exiting {
                    return Ok(status);
                }
            }
            Err(ReadlineError::Interrupted) => {
                status = 130;
            }
            Err(ReadlineError::Eof) => return Ok(0),
            Err(e) => return Err(e),
        }
    }
}

#[derive(Default)]
struct Session {
    previous: Option<PathBuf>,
    exiting: bool,
    /// Only the interactive prompt remembers folders. `-c` keeps a literal
    /// cd, so a script never depends on where the user has been.
    places: Option<jump::Places>,
    /// The line started with a space: keep it out of history and of the remembered folders.
    private: bool,
}

/// A path written out, rather than words to look up: absolute or rooted, on a
/// drive, or starting with `.`, `..` or `~`. A missing one is an error, never a jump.
fn explicit(arg: &str) -> bool {
    use std::path::Component;
    let path = Path::new(arg);
    path.has_root()
        || matches!(
            path.components().next(),
            Some(Component::Prefix(_) | Component::CurDir | Component::ParentDir)
        )
        || arg == "~"
        || arg.starts_with("~/")
        || arg.starts_with("~\\")
}

impl Session {
    /// Where `cd` leads. An existing folder always wins. Only a miss
    /// consults the remembered ones.
    fn destination(&self, args: &[String]) -> io::Result<PathBuf> {
        Ok(match args {
            [] => files::home().ok_or_else(|| invalid("Home directory unavailable"))?,
            [arg] if arg == "-" => self
                .previous
                .clone()
                .ok_or_else(|| invalid("No previous directory"))?,
            [arg] if self.places.is_none() || explicit(arg) || Path::new(arg).is_dir() => {
                PathBuf::from(arg)
            }
            words => {
                let here = env::current_dir().unwrap_or_default();
                match self.places.as_ref().and_then(|p| p.find(words, &here)) {
                    Some(found) => found,
                    // Let the system report the literal path as before.
                    None if words.len() == 1 => PathBuf::from(&words[0]),
                    None if self.places.is_some() => {
                        return Err(invalid("No remembered folder matches these words"));
                    }
                    None => return Err(invalid("Use cd [DIRECTORY]")),
                }
            }
        })
    }

    fn execute(&mut self, line: &str) -> io::Result<u8> {
        let mut status = 0;
        for stages in parse::line(line)? {
            let first = &stages[0];
            if stages.len() > 1
                && stages
                    .iter()
                    .any(|stage| matches!(stage[0].as_str(), "cd" | "exit" | "clear"))
            {
                return Err(invalid("cd, exit and clear need a standalone command"));
            }
            match first[0].as_str() {
                "exit" => {
                    let bad = || invalid("Use exit or exit N with a status from 0 to 255");
                    status = match &first[1..] {
                        [] => status,
                        [n] => n.parse::<u8>().map_err(|_| bad())?,
                        _ => return Err(bad()),
                    };
                    self.exiting = true;
                    break;
                }
                "clear" if first.len() == 1 => {
                    print!("\x1b[2J\x1b[H");
                    io::stdout().flush()?;
                }
                "clear" => return Err(invalid("This command takes no arguments")),
                "cd" => {
                    let dest = self.destination(&first[1..])?;
                    let prev = env::current_dir().ok();
                    env::set_current_dir(dest)?;
                    self.previous = prev;
                    if !self.private
                        && let Some(places) = &self.places
                        && let Ok(here) = env::current_dir()
                    {
                        // The folder change already succeeded. A failed
                        // save only costs a shortcut.
                        let _ = places.visit(&here);
                    }
                }
                _ => status = pipeline(stages)?,
            }
            if status != 0 {
                break;
            }
        }
        Ok(status)
    }
}

fn pipeline(stages: parse::Pipeline) -> io::Result<u8> {
    let count = stages.len();
    let commands = stages
        .iter()
        .map(|args| program(args))
        .collect::<io::Result<Vec<_>>>()?;
    let mut children: Vec<Child> = Vec::with_capacity(count);
    for (i, mut cmd) in commands.into_iter().enumerate() {
        if let Some(prev) = children.last_mut()
            && let Some(out) = prev.stdout.take()
        {
            cmd.stdin(out);
        }
        if i + 1 < count {
            cmd.stdout(Stdio::piped());
        }
        match cmd.spawn() {
            Ok(child) => children.push(child),
            Err(e) => {
                drop(cmd);
                for mut c in children {
                    let _ = c.kill();
                    let _ = c.wait();
                }
                return Err(e);
            }
        }
    }
    let mut last = Ok(0);
    for mut child in children {
        let result = child.wait().map(shell_status);
        if last.is_ok() {
            last = result;
        }
    }
    last
}

/// Only a native zero means success. Windows returns a DWORD and exposes
/// NT failures as negative i32s. Keep the shell status portable and nonzero.
fn shell_status(status: std::process::ExitStatus) -> u8 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return (128 + signal).min(255) as u8;
        }
    }
    match status.code() {
        #[cfg(windows)]
        Some(code) if code == windows::Win32::Foundation::STATUS_CONTROL_C_EXIT.0 => 130,
        Some(code) => u8::try_from(code).unwrap_or(255),
        None => 1,
    }
}

fn program(args: &[String]) -> io::Result<Command> {
    let name = args[0].as_str();
    let mut cmd = if TOOLS.contains(&name) || name == "piro" || BUILTINS.contains(&name) {
        let mut cmd = Command::new(env::current_exe()?);
        if name != "piro" {
            if !TOOLS.contains(&name) {
                cmd.args(["shell", "--builtin"]);
            }
            cmd.arg(name);
        }
        cmd
    } else {
        Command::new(resolve_program(name)?)
    };
    cmd.args(&args[1..]);
    #[cfg(unix)]
    if let Ok(dir) = env::current_dir() {
        cmd.env("PWD", dir);
    }
    Ok(cmd)
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn npm_codex(path: PathBuf) -> Option<PathBuf> {
    if !path.with_extension("cmd").is_file() {
        return None;
    }
    let base = path.parent()?.join("node_modules/@openai/codex");
    if !base.join("bin/codex.js").is_file() {
        return None;
    }
    let exe = base
        .join("node_modules/@openai/codex-win32-x64/vendor/x86_64-pc-windows-msvc/bin/codex.exe");
    exe.is_file().then_some(exe)
}

/// A portable Pirogue installation may not be on PATH, or another version
/// may precede it. Resolve just this executable pair beside the running Piro.
/// No environment-provided path and no file in the current project is tried.
fn bundled_program(name: &str) -> Option<PathBuf> {
    let canonical = ["piro", "pirogue"].into_iter().find(|base| {
        if cfg!(windows) {
            name.eq_ignore_ascii_case(base)
                || name
                    .strip_suffix(".exe")
                    .is_some_and(|n| n.eq_ignore_ascii_case(base))
        } else {
            name == *base
        }
    })?;
    if env::var_os("TERM_PROGRAM").as_deref() != Some("Pirogue".as_ref())
        || !env::var("PIROGUE_TAB")
            .is_ok_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return None;
    }
    let running = env::current_exe().ok()?;
    if running.file_name()? != std::ffi::OsStr::new(if cfg!(windows) { "piro.exe" } else { "piro" })
    {
        return None;
    }
    let file = running.with_file_name(format!("{canonical}{}", env::consts::EXE_SUFFIX));
    let metadata = file.symlink_metadata().ok()?;
    if !metadata.is_file() || files::is_link(&metadata) {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return None;
        }
    }
    Some(file)
}

/// Resolve an explicit command without implicitly searching the workspace.
pub fn resolve_program(name: &str) -> io::Result<PathBuf> {
    if let Some(bundled) = bundled_program(name) {
        return Ok(bundled);
    }
    let path = Path::new(name);
    let find = |check: fn(PathBuf) -> Option<PathBuf>| -> io::Result<Option<PathBuf>> {
        if path.components().count() != 1 || path.is_absolute() {
            Ok(check(std::path::absolute(path)?))
        } else {
            Ok(env::split_paths(&env::var_os("PATH").unwrap_or_default())
                .filter(|dir| dir.is_absolute())
                .find_map(|dir| check(dir.join(path))))
        }
    };
    let found = find(|p| {
        #[cfg(windows)]
        let p = match p.extension() {
            Some(s) if s.eq_ignore_ascii_case("exe") || s.eq_ignore_ascii_case("com") => p,
            Some(s) if is_batch(s) => return None,
            _ => p.with_added_extension("exe"),
        };
        let meta = p.metadata().ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o111 == 0 {
                return None;
            }
        }
        meta.is_file().then_some(p)
    })?;
    // The Windows npm distribution of Codex places a native executable
    // beside its tools. Keep PATH precedence and pass arguments directly.
    #[cfg(all(windows, target_arch = "x86_64"))]
    if found.is_none()
        && name.eq_ignore_ascii_case("codex")
        && let Some(native) = find(npm_codex)?
    {
        return Ok(native);
    }
    // Look for a batch shim only on a miss. Never pass its arguments to
    // cmd.exe automatically, or interpolate unsafe tokens into the hint.
    #[cfg(windows)]
    if found.is_none()
        && find(|p| {
            if p.extension().is_some_and(is_batch) {
                return p.is_file().then_some(p);
            }
            ["cmd", "bat"]
                .into_iter()
                .map(|ext| p.with_added_extension(ext))
                .find(|f| f.is_file())
        })?
        .is_some()
    {
        let example = if name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c))
        {
            name
        } else {
            "COMMAND"
        };
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "{} is a batch script. If you trust it, try `cmd /c {example}`.",
                clean(name)
            ),
        ));
    }
    found.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "No executable found for {}. Check PATH or give an explicit path.",
                clean(name)
            ),
        )
    })
}

#[cfg(windows)]
fn is_batch(ext: &std::ffi::OsStr) -> bool {
    ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat")
}

/// Classify the link itself without querying its target. A Windows junction
/// reports the directory attribute even when Metadata::is_dir returns false.
fn listed_directory(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
        meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY.0 != 0
    }
    #[cfg(unix)]
    meta.is_dir()
}

fn write_builtin(name: &str, args: &[OsString]) -> io::Result<u8> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    match (name, args) {
        ("help", []) => writeln!(out, "{HELP}")?,
        ("pwd", []) => writeln!(out, "{}", label(&env::current_dir()?))?,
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
            for entry in std::fs::read_dir(path)?.take(100_001).flatten() {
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
        ("cat", [path]) if path == "-" => show_text(&mut out, io::stdin().lock())?,
        ("cat", [path]) => show_text(&mut out, files::regular(Path::new(path))?)?,
        _ => return Err(invalid("Invalid built-in arguments. Try help.")),
    }
    out.flush()?;
    Ok(0)
}

fn show_text(out: &mut dyn Write, reader: impl io::Read) -> io::Result<()> {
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cd_prefers_real_folders_and_only_the_prompt_uses_remembered_ones() {
        let root = tempfile::tempdir().unwrap();
        let visited = root.path().join("projects").join("hogwatch");
        std::fs::create_dir_all(&visited).unwrap();
        let places = jump::Places::at(root.path().join("state").join("shell"));
        places.visit(&visited).unwrap();
        let args = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();

        let prompt = Session {
            places: Some(places),
            ..Session::default()
        };
        assert_eq!(prompt.destination(&args("hog")).unwrap(), visited);
        assert_eq!(prompt.destination(&args("proj watch")).unwrap(), visited);
        let literal = root.path().to_str().unwrap().to_owned();
        assert_eq!(prompt.destination(&[literal]).unwrap(), root.path());
        // A miss keeps the typed path so the system error names it.
        assert_eq!(
            prompt.destination(&args("absent")).unwrap(),
            Path::new("absent")
        );
        let error = prompt.destination(&args("absent words")).unwrap_err();
        assert!(error.to_string().contains("No remembered folder"));
        assert!(prompt.destination(&args("-")).is_err());

        // A path written out is literal, even when its last name matches a remembered folder.
        let gone = root.path().join("elsewhere").join("hogwatch");
        let gone = gone.to_str().unwrap().to_owned();
        assert_eq!(
            prompt.destination(std::slice::from_ref(&gone)).unwrap(),
            Path::new(&gone)
        );
        // `/projects/hogwatch` ends the remembered path, but names a folder from the root.
        for written in [
            "/projects/hogwatch",
            "./hogwatch",
            "../hogwatch",
            "~/hogwatch",
        ] {
            assert_eq!(
                prompt.destination(&args(written)).unwrap(),
                Path::new(written),
                "{written}"
            );
        }
        #[cfg(windows)]
        for written in [r"\hogwatch", r"C:hogwatch", r"C:\hogwatch"] {
            assert_eq!(
                prompt.destination(&args(written)).unwrap(),
                Path::new(written)
            );
        }

        let script = Session::default();
        assert_eq!(script.destination(&args("hog")).unwrap(), Path::new("hog"));
        let error = script.destination(&args("proj watch")).unwrap_err();
        assert!(error.to_string().contains("Use cd [DIRECTORY]"));
    }
    #[test]
    fn a_private_cd_is_not_remembered() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("secret-project");
        std::fs::create_dir_all(&folder).unwrap();
        let state = root.path().join("state").join("shell");
        let here = env::current_dir().unwrap();
        let mut session = Session {
            places: Some(jump::Places::at(state.clone())),
            private: true,
            ..Session::default()
        };
        let line = format!("cd {}", folder.display());
        let result = session.execute(&line);
        env::set_current_dir(&here).unwrap();
        result.unwrap();
        assert!(
            !state.join("folders-v1.tsv").exists(),
            "a private cd was remembered"
        );
    }

    #[test]
    fn private_commands_never_enter_the_thousand_line_session_history() {
        use rustyline::history::History;
        let (_, mut history) = history_config().unwrap();
        assert!(!history.add(" echo private").unwrap());
        for i in 0..1000 {
            assert!(history.add(&format!("echo {i}")).unwrap());
        }
        assert_eq!(history.len(), 1000);
        assert_eq!(&history[0], "echo 0");
        assert!(!history.add(" echo private").unwrap());
        assert!(history.add("echo next").unwrap());
        assert_eq!(history.len(), 1000);
        assert_eq!(&history[0], "echo 1");
        assert_eq!(&history[999], "echo next");
    }

    #[test]
    fn prompt_reserves_edit_space_for_long_and_wide_directories() {
        use unicode_width::UnicodeWidthStr;
        for cols in 15..=132 {
            for marker in ["", " [255]"] {
                let dir = prompt_path(
                    "/lab/測試/e\u{301}/more/folder/project".into(),
                    cols,
                    marker,
                );
                let cells = dir.width() + marker.len() + 3;
                assert!(cells + usize::from((cols / 3).min(20)) <= usize::from(cols));
                assert!(!dir.starts_with("…\u{301}"));
                if cols >= 32 {
                    assert!(dir.ends_with("project"));
                }
            }
        }
        assert_eq!(prompt_path("bayou".into(), 12, ""), "bayou");
        assert_eq!(prompt_path("bayous".into(), 12, ""), "…yous");
        assert_eq!(prompt_path("a".repeat(500), 1, ""), "");
    }

    #[test]
    fn opening_line_fits_even_in_narrow_panes() {
        let escapes = regex::Regex::new(r"\x1b\[[0-9;]+m").unwrap();
        for cols in 1..=132 {
            let greeting = welcome(cols);
            let line = escapes.replace_all(&greeting, "");
            assert!(line.len() < usize::from(cols));
            if cols >= 20 {
                assert!(line.starts_with("Piro"));
            }
        }
        assert!(welcome(52).contains("history"));
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    fn npm_codex_requires_both_the_launcher_and_its_packaged_native_program() {
        let dir = tempfile::tempdir().unwrap();
        let command = dir.path().join("codex");
        let base = dir.path().join("node_modules/@openai/codex");
        let exe = base.join(
            "node_modules/@openai/codex-win32-x64/vendor/x86_64-pc-windows-msvc/bin/codex.exe",
        );
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"test fixture").unwrap();
        assert_eq!(npm_codex(command.clone()), None);
        std::fs::write(command.with_extension("cmd"), b"never execute").unwrap();
        assert_eq!(npm_codex(command.clone()), None);
        std::fs::create_dir(base.join("bin")).unwrap();
        std::fs::write(base.join("bin/codex.js"), b"never execute").unwrap();
        assert_eq!(npm_codex(command), Some(exe));
    }

    #[test]
    fn builtin_text_cannot_set_titles_or_paste() {
        let mut out = Vec::new();
        show_text(&mut out, &b"demo\r\n\x1b]52;c;data\x07"[..]).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "demo\n�]52;c;data�\n");
        assert!(resolve_program("no-such-executable-here.test").is_err());
    }
}
