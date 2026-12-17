//! A desktop started by Finder, the Dock or `open` on macOS inherits launchd's minimal PATH
//! (`/usr/bin:/bin:/usr/sbin:/sbin`), so programs installed through a login shell (Homebrew,
//! `~/.local/bin`, Cargo) are missing from every tab. At startup the desktop asks the user's login
//! shell for its PATH once and adopts it, keeping every entry it already had. Set
//! `PIROGUE_LOGIN_PATH=0` to keep the inherited PATH.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// Brackets the PATH in the login shell's output, so startup-file messages are ignored.
const MARKER: &str = "__PIROGUE_LOGIN_PATH__";
/// Bounds the login shell, including its startup files.
pub const TIMEOUT: Duration = Duration::from_secs(4);
/// The most output read from the login shell.
const LIMIT: usize = 256 * 1024;

/// The PATH printed between the first two markers, with relative, empty and repeated entries
/// dropped. None when the markers are missing or nothing usable remains.
pub fn parse_marked(output: &[u8]) -> Option<String> {
    if !closed(output) {
        return None;
    }
    let text = std::str::from_utf8(output).ok()?;
    let (_, rest) = text.split_once(MARKER)?;
    let (path, _) = rest.split_once(MARKER)?;
    let entries = absolute_entries(path.trim());
    (!entries.is_empty()).then(|| entries.join(":"))
}

/// Whether the output holds both markers, so nothing more needs to be read.
fn closed(output: &[u8]) -> bool {
    let marker = MARKER.as_bytes();
    let mut windows = output.windows(marker.len());
    windows.position(|w| w == marker).is_some() && windows.any(|w| w == marker)
}

/// The absolute entries of a PATH value in order, each once.
fn absolute_entries(path: &str) -> Vec<&str> {
    let mut seen = Vec::new();
    for entry in path.split(':').filter(|e| e.starts_with('/')) {
        if !seen.contains(&entry) {
            seen.push(entry);
        }
    }
    seen
}

/// `login` first, then the entries of `current` that `login` lacks.
pub fn merge(login: &str, current: &str) -> String {
    let mut entries = absolute_entries(login);
    for entry in absolute_entries(current) {
        if !entries.contains(&entry) {
            entries.push(entry);
        }
    }
    entries.join(":")
}

/// The shell to ask: `$SHELL` when it names an absolute path to an executable file, else
/// `/bin/zsh`, the macOS default.
pub fn login_shell(shell: Option<OsString>) -> PathBuf {
    shell
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && is_executable(p))
        .unwrap_or_else(|| PathBuf::from("/bin/zsh"))
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// Asks `shell` for its PATH as an interactive login shell, with no input and no error output.
/// None when it fails, prints nothing usable or takes longer than `timeout`.
///
/// When this returns Some, the reader thread it started has finished, so the caller may change
/// the environment. After a timeout the reader can still be blocked on the pipe (a background job
/// from a startup file may hold it); it never touches the environment, and None tells the caller
/// to leave the environment alone.
pub fn read_login_path(shell: &Path, timeout: Duration) -> Option<String> {
    // printenv reports the exported PATH, which every shell, fish included, joins with colons. Its
    // full path keeps it reachable whatever PATH the startup files leave.
    let script = format!(
        "command printf '%s' {MARKER}; /usr/bin/printenv PATH; command printf '%s' {MARKER}"
    );
    let mut child = Command::new(shell)
        .args(["-l", "-i", "-c", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut output = child.stdout.take()?;
    let (done, outcome) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let mut chunk = [0; 8192];
        // Stop at the closing marker rather than end of file: a background job started by a
        // startup file can keep the pipe open long after the shell has exited.
        while let Ok(n @ 1..) = output.read(&mut chunk) {
            buffer.extend_from_slice(&chunk[..n]);
            if buffer.len() > LIMIT || closed(&buffer) {
                break;
            }
        }
        let _ = done.send(buffer);
    });
    let received = outcome.recv_timeout(timeout);
    let _ = child.kill();
    let _ = child.wait();
    let buffer = received.ok()?;
    reader.join().ok()?;
    parse_marked(&buffer)
}

/// The PATH a desktop launch should use, or None to keep `current`. Only a Finder launch is
/// changed, and `PIROGUE_LOGIN_PATH=0` (`opt_out`) keeps the inherited PATH.
pub fn login_path_for(
    finder: bool,
    opt_out: Option<OsString>,
    shell: Option<OsString>,
    current: Option<OsString>,
    timeout: Duration,
) -> Option<String> {
    if !finder || opt_out.is_some_and(|v| v == "0") {
        return None;
    }
    let current = match current {
        Some(value) => value.into_string().ok()?,
        None => String::new(),
    };
    let login = read_login_path(&login_shell(shell), timeout)?;
    let merged = merge(&login, &current);
    (merged != current).then_some(merged)
}

/// Whether this desktop process was started by Finder, the Dock or `open`, rather than from a
/// terminal or a Pirogue tab.
#[cfg(target_os = "macos")]
pub fn finder_launch() -> bool {
    !std::io::IsTerminal::is_terminal(&std::io::stdin())
        && std::env::var_os("PIROGUE_TAB").is_none()
        && std::env::current_exe().is_ok_and(|p| p.ends_with("Pirogue.app/Contents/MacOS/pirogue"))
}

/// Adopts the login shell's PATH for a Finder launch. Call it on the main thread before any other
/// thread starts: before launch routing, the event loop and every worker.
#[cfg(target_os = "macos")]
pub fn adopt() {
    let path = login_path_for(
        finder_launch(),
        std::env::var_os("PIROGUE_LOGIN_PATH"),
        std::env::var_os("SHELL"),
        std::env::var_os("PATH"),
        TIMEOUT,
    );
    if let Some(path) = path {
        // SAFETY: the desktop calls this first on its main thread, before launch routing, eframe or
        // any worker starts. read_login_path joined its only reader thread before returning Some,
        // so no other thread can read or write the environment during this call.
        unsafe { std::env::set_var("PATH", path) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn marked(path: &str) -> Vec<u8> {
        format!("{MARKER}{path}\n{MARKER}").into_bytes()
    }

    #[test]
    fn parse_marked_reads_between_markers_and_ignores_noise() {
        let mut out = b"Last login: Wed\nWelcome back\n".to_vec();
        out.extend(marked("/opt/homebrew/bin:/usr/bin"));
        out.extend(b"\ntrailing prompt noise");
        assert_eq!(
            parse_marked(&out).as_deref(),
            Some("/opt/homebrew/bin:/usr/bin")
        );
    }

    #[test]
    fn parse_marked_drops_relative_empty_and_repeated_entries() {
        let out = marked("/a/bin::.:bin:/usr/bin:/a/bin:/usr/bin");
        assert_eq!(parse_marked(&out).as_deref(), Some("/a/bin:/usr/bin"));
    }

    #[test]
    fn parse_marked_rejects_missing_unclosed_or_empty_paths() {
        assert_eq!(parse_marked(b"/usr/bin:/bin"), None);
        assert_eq!(parse_marked(format!("{MARKER}/usr/bin").as_bytes()), None);
        assert_eq!(parse_marked(&marked("")), None);
        assert_eq!(parse_marked(&marked(".:bin")), None);
        assert_eq!(parse_marked(&[0xff, 0xfe]), None);
    }

    #[test]
    fn merge_puts_login_entries_first_and_keeps_current_extras() {
        assert_eq!(
            merge(
                "/opt/homebrew/bin:/usr/bin:/bin",
                "/usr/bin:/bin:/usr/sbin:/sbin"
            ),
            "/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin"
        );
        assert_eq!(merge("/a:/b", ""), "/a:/b");
    }

    #[cfg(unix)]
    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    #[test]
    fn login_shell_uses_an_absolute_executable_shell_else_zsh() {
        let tmp = tempfile::tempdir().unwrap();
        let shell = script(tmp.path(), "fish", "exit 0");
        assert_eq!(login_shell(Some(shell.clone().into())), shell);
        let plain = tmp.path().join("not-executable");
        std::fs::write(&plain, "").unwrap();
        for bad in [None, Some("zsh".into()), Some(plain.into_os_string())] {
            assert_eq!(login_shell(bad), PathBuf::from("/bin/zsh"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn read_login_path_runs_an_interactive_login_shell_command() {
        let tmp = tempfile::tempdir().unwrap();
        let args = tmp.path().join("args");
        let shell = script(
            tmp.path(),
            "shell",
            &format!(
                "printf '%s %s %s' \"$1\" \"$2\" \"$3\" > '{}'\necho 'Welcome'\nPATH=/opt/x/bin:/usr/bin /bin/sh -c \"$4\"",
                args.display()
            ),
        );
        assert_eq!(
            read_login_path(&shell, Duration::from_secs(3)).as_deref(),
            Some("/opt/x/bin:/usr/bin")
        );
        assert_eq!(std::fs::read_to_string(args).unwrap(), "-l -i -c");
    }

    #[cfg(unix)]
    #[test]
    fn read_login_path_gives_up_on_a_slow_shell() {
        let tmp = tempfile::tempdir().unwrap();
        let shell = script(tmp.path(), "slow", "sleep 5\n/bin/sh -c \"$4\"");
        let started = Instant::now();
        assert_eq!(read_login_path(&shell, Duration::from_millis(300)), None);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[cfg(unix)]
    #[test]
    fn read_login_path_ignores_a_failing_shell() {
        let tmp = tempfile::tempdir().unwrap();
        let shell = script(tmp.path(), "broken", "exit 1");
        assert_eq!(read_login_path(&shell, Duration::from_secs(3)), None);
    }

    #[cfg(unix)]
    #[test]
    fn read_login_path_returns_once_the_markers_arrive() {
        // A startup file can leave a background job holding the output open.
        let tmp = tempfile::tempdir().unwrap();
        let shell = script(
            tmp.path(),
            "holder",
            "sleep 5 &\nPATH=/opt/y/bin /bin/sh -c \"$4\"",
        );
        let started = Instant::now();
        assert_eq!(
            read_login_path(&shell, Duration::from_secs(3)).as_deref(),
            Some("/opt/y/bin")
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[cfg(unix)]
    #[test]
    fn read_login_path_stops_at_the_markers_when_the_value_is_unusable() {
        let tmp = tempfile::tempdir().unwrap();
        let shell = script(
            tmp.path(),
            "empty",
            &format!("sleep 5 &\nprintf '%s%s' {MARKER} {MARKER}"),
        );
        let started = Instant::now();
        assert_eq!(read_login_path(&shell, Duration::from_secs(3)), None);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[cfg(unix)]
    #[test]
    fn login_path_for_changes_only_finder_launches() {
        let tmp = tempfile::tempdir().unwrap();
        let shell = script(
            tmp.path(),
            "shell",
            "PATH=/opt/homebrew/bin:/usr/bin /bin/sh -c \"$4\"",
        );
        let current = Some(OsString::from("/usr/bin:/bin"));
        let ask = |finder, opt_out: Option<&str>, current: Option<OsString>| {
            login_path_for(
                finder,
                opt_out.map(OsString::from),
                Some(shell.clone().into()),
                current,
                Duration::from_secs(3),
            )
        };
        assert_eq!(
            ask(true, None, current.clone()).as_deref(),
            Some("/opt/homebrew/bin:/usr/bin:/bin")
        );
        assert_eq!(ask(false, None, current.clone()), None);
        assert_eq!(ask(true, Some("0"), current.clone()), None);
        // Nothing to add: the inherited PATH already has every entry.
        assert_eq!(
            ask(true, None, Some("/opt/homebrew/bin:/usr/bin".into())),
            None
        );
    }
}
