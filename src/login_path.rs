//! A desktop started by Finder, the Dock or `open` on macOS inherits launchd's minimal PATH
//! (`/usr/bin:/bin:/usr/sbin:/sbin`), so programs installed through a login shell (Homebrew,
//! `~/.local/bin`, Cargo) are missing from every tab. At startup the desktop asks the user's login
//! shell for its PATH once and adopts it, keeping every entry it already had. Set
//! `PIROGUE_LOGIN_PATH=0` to keep the inherited PATH.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// The environment variable that turns the import off when set to `0`.
pub const OPT_OUT: &str = "PIROGUE_LOGIN_PATH";
/// Bounds the login shell, including its startup files.
pub const TIMEOUT: Duration = Duration::from_secs(4);
/// The most output read from the login shell. Anything longer is discarded.
const LIMIT: usize = 256 * 1024;

/// A marker unique to one probe, so startup-file output cannot imitate it by accident.
fn new_marker() -> String {
    use std::hash::{BuildHasher, RandomState};
    let nonce = RandomState::new().hash_one(std::process::id());
    format!("__PIROGUE_LOGIN_PATH_{nonce:016x}__")
}

/// The position of the first `needle` in `haystack`.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// The bytes between the first two `marker`s, or None until both have arrived.
fn between<'a>(output: &'a [u8], marker: &str) -> Option<&'a [u8]> {
    let marker = marker.as_bytes();
    let start = find(output, marker)? + marker.len();
    let len = find(&output[start..], marker)?;
    Some(&output[start..start + len])
}

/// The PATH printed between the first two `marker`s, with relative, empty and repeated entries
/// dropped. Only the bytes between the markers are decoded, and only the newline that `printenv`
/// adds is removed. None when the markers are missing, the value is not UTF-8 or holds a NUL, or
/// nothing usable remains.
pub fn parse_marked(output: &[u8], marker: &str) -> Option<String> {
    let value = between(output, marker)?;
    let value = value.strip_suffix(b"\n").unwrap_or(value);
    let text = std::str::from_utf8(value).ok()?;
    if text.contains('\0') {
        return None;
    }
    let entries = absolute_entries(text.split(':'));
    (!entries.is_empty()).then(|| entries.join(":"))
}

/// The absolute entries in order, each once.
fn absolute_entries<'a>(entries: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let mut seen = HashSet::new();
    entries
        .filter(|entry| entry.starts_with('/') && seen.insert(*entry))
        .collect()
}

/// `login` first, then the entries of `current` that `login` lacks.
pub fn merge(login: &str, current: &str) -> String {
    absolute_entries(login.split(':').chain(current.split(':'))).join(":")
}

/// The shell to ask: `$SHELL` when it names an absolute path to an executable file, else
/// `/bin/zsh`, the macOS default.
pub fn login_shell(shell: Option<OsString>) -> PathBuf {
    shell
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && is_executable(p))
        .unwrap_or_else(|| PathBuf::from("/bin/zsh"))
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Stops every process still in the probe's process group: the shell and anything its startup
/// files left running there. Call it before reaping the shell, so the group still exists.
#[cfg(target_os = "macos")]
fn kill_group(leader: u32) {
    let Ok(group) = libc::pid_t::try_from(leader) else {
        return;
    };
    // SAFETY: kill takes no pointers. The caller has not reaped the leader, so its process group
    // ID cannot belong to anyone else yet, and a negative ID signals exactly that group.
    unsafe { libc::kill(-group, libc::SIGKILL) };
}

/// Stops every process still in the probe's process group: the shell and anything its startup
/// files left running there. Call it before reaping the shell, so the group still exists.
#[cfg(target_os = "linux")]
fn kill_group(leader: u32) {
    use rustix::process::{Pid, Signal, kill_process_group};
    if let Some(group) = i32::try_from(leader).ok().and_then(Pid::from_raw) {
        let _ = kill_process_group(group, Signal::KILL);
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn kill_group(_leader: u32) {}

/// Asks `shell` for its PATH as an interactive login shell, with no input and no error output.
/// None when it prints nothing usable, prints more than 256 KiB first or takes longer than
/// `timeout`.
///
/// The shell runs in its own process group with the import turned off, so a startup file that
/// starts Pirogue cannot repeat the probe. Once PATH arrives or the time runs out, the whole group
/// is stopped. When this returns Some, the reader thread it started has finished, so the caller
/// may change the environment. After a timeout the reader can stay blocked only while a process
/// that left the group still holds the pipe; it never touches the environment, and None tells the
/// caller to leave the environment alone.
pub fn read_login_path(shell: &Path, timeout: Duration) -> Option<String> {
    read_login_path_until(shell, |outcome| outcome.recv_timeout(timeout).ok())
}

/// [`read_login_path`] with `wait` deciding when the time runs out: it returns what the reader
/// sent, or None to give up. A test can give up at a known point in a shell's script this way.
fn read_login_path_until(
    shell: &Path,
    wait: impl FnOnce(&mpsc::Receiver<Vec<u8>>) -> Option<Vec<u8>>,
) -> Option<String> {
    let marker = new_marker();
    // printenv reports the exported PATH, which every shell, fish included, joins with colons.
    // Full paths keep the probe working whatever PATH the startup files leave; `command printf`
    // in Zsh would search that PATH.
    let script = format!(
        "/usr/bin/printf '%s' {marker}; /usr/bin/printenv PATH; /usr/bin/printf '%s' {marker}"
    );
    let mut child = Command::new(shell)
        .args(["-l", "-i", "-c", &script])
        .env(OPT_OUT, "0")
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut output = child.stdout.take()?;
    let (done, outcome) = mpsc::channel();
    let reader_marker = marker.clone();
    let reader = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let mut chunk = [0; 8192];
        // Stop at the closing marker rather than end of file: a background job started by a
        // startup file can keep the pipe open long after the shell has exited.
        while let Ok(n @ 1..) = output.read(&mut chunk) {
            buffer.extend_from_slice(&chunk[..n]);
            if buffer.len() > LIMIT || between(&buffer, &reader_marker).is_some() {
                break;
            }
        }
        let _ = done.send(buffer);
    });
    let received = wait(&outcome);
    kill_group(child.id());
    let _ = child.kill();
    let _ = child.wait();
    let buffer = received?;
    reader.join().ok()?;
    if buffer.len() > LIMIT {
        return None;
    }
    parse_marked(&buffer, &marker)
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

/// Whether `exe` runs from an app bundle: `<Name>.app/Contents/MacOS/<program>`.
fn in_app_bundle(exe: &Path) -> bool {
    let macos = exe.parent();
    let contents = macos.and_then(Path::parent);
    let bundle = contents.and_then(Path::parent);
    macos.and_then(Path::file_name) == Some("MacOS".as_ref())
        && contents.and_then(Path::file_name) == Some("Contents".as_ref())
        && bundle.and_then(Path::extension) == Some("app".as_ref())
}

/// Whether a desktop process was started by Finder, the Dock or `open`: launchd (process 1)
/// started it, it is not a Pirogue tab, and it runs from an app bundle. A terminal launch has the
/// shell as its parent, even with its input redirected.
pub fn is_finder_launch(parent: u32, in_tab: bool, exe: &Path) -> bool {
    parent == 1 && !in_tab && in_app_bundle(exe)
}

/// Whether this desktop process was started by Finder, the Dock or `open`.
#[cfg(target_os = "macos")]
pub fn finder_launch() -> bool {
    std::env::current_exe().is_ok_and(|exe| {
        is_finder_launch(
            std::os::unix::process::parent_id(),
            std::env::var_os("PIROGUE_TAB").is_some(),
            &exe,
        )
    })
}

/// The login shell's PATH for a Finder launch, or None to keep the inherited PATH. The caller
/// sets it; the environment is left alone here.
#[cfg(target_os = "macos")]
pub fn finder_login_path() -> Option<String> {
    login_path_for(
        finder_launch(),
        std::env::var_os(OPT_OUT),
        std::env::var_os("SHELL"),
        std::env::var_os("PATH"),
        TIMEOUT,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    const MARK: &str = "__PIROGUE_LOGIN_PATH_00000000000000aa__";

    /// Far longer than a working shell takes to answer on a loaded machine, so a test that
    /// reaches it has found a defect, not a slow runner. Jobs that must outlast it sleep 300 s.
    const PATIENCE: Duration = Duration::from_secs(60);

    fn marked(path: &str) -> Vec<u8> {
        format!("{MARK}{path}\n{MARK}").into_bytes()
    }

    /// An executable shell script. It finds its own path in `$0`, so a body writes what the test
    /// reads back to a file beside it, such as `$0.job`, and never has to quote a path.
    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        // Another process writes the file. A descriptor opened for writing here could be copied
        // into a child that another test is starting, and until that child execs, running the
        // script fails with ETXTBSY.
        let written = Command::new("/bin/sh")
            .args(["-c", "printf '%s' \"$1\" > \"$2\"", "sh"])
            .arg(format!("#!/bin/sh\n{body}\n"))
            .arg(&path)
            .status()
            .unwrap();
        assert!(written.success());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// The file that `shell`, a [`script`], names `$0.{extension}`.
    fn beside(shell: &Path, extension: &str) -> PathBuf {
        let mut name = shell.as_os_str().to_owned();
        name.push(".");
        name.push(extension);
        name.into()
    }

    /// The process ID that a script wrote to `file` with `echo $! > file`, once the whole line
    /// is there, or None if it is not there within [`PATIENCE`].
    fn job_id(file: &Path) -> Option<u32> {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Ok(text) = std::fs::read_to_string(file)
                && let Some(line) = text.strip_suffix('\n')
            {
                return line.parse().ok();
            }
            if Instant::now() > deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Whether `pid` is gone or only waiting to be reaped.
    fn stopped(pid: u32) -> bool {
        let out = Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        let stat = String::from_utf8_lossy(&out.stdout);
        stat.trim().is_empty() || stat.trim_start().starts_with('Z')
    }

    /// Whether `pid` stops within [`PATIENCE`]. A killed process runs until the system schedules
    /// its exit, and macOS shows one that is exiting with an E flag, so one look can catch it
    /// still running.
    fn stops(pid: u32) -> bool {
        let deadline = Instant::now() + PATIENCE;
        while !stopped(pid) {
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }

    #[test]
    fn markers_differ_between_probes() {
        let first = new_marker();
        assert!(first.starts_with("__PIROGUE_LOGIN_PATH_") && first.ends_with("__"));
        assert_ne!(first, new_marker());
    }

    #[test]
    fn parse_marked_reads_between_markers_and_ignores_noise() {
        let mut out = b"Last login: Wed\n\xff\xfe not UTF-8\n".to_vec();
        out.extend(marked("/opt/homebrew/bin:/usr/bin"));
        out.extend(b"\ntrailing prompt noise");
        assert_eq!(
            parse_marked(&out, MARK).as_deref(),
            Some("/opt/homebrew/bin:/usr/bin")
        );
    }

    #[test]
    fn parse_marked_needs_this_probes_marker() {
        let other = "__PIROGUE_LOGIN_PATH_00000000000000bb__";
        let mut out = format!("{other}/wrong/bin{other}").into_bytes();
        out.extend(marked("/right/bin"));
        assert_eq!(parse_marked(&out, MARK).as_deref(), Some("/right/bin"));
        assert_eq!(parse_marked(&marked("/right/bin"), other), None);
    }

    #[test]
    fn parse_marked_drops_relative_empty_and_repeated_entries() {
        let out = marked("/a/bin::.:bin:/usr/bin:/a/bin:/usr/bin");
        assert_eq!(parse_marked(&out, MARK).as_deref(), Some("/a/bin:/usr/bin"));
    }

    #[test]
    fn parse_marked_keeps_spaces_in_directory_names() {
        let out = marked("/opt/my tools:/opt/tools :/usr/bin");
        assert_eq!(
            parse_marked(&out, MARK).as_deref(),
            Some("/opt/my tools:/opt/tools :/usr/bin")
        );
        assert_eq!(parse_marked(&marked(" /opt/tools"), MARK), None);
    }

    #[test]
    fn parse_marked_rejects_missing_unclosed_empty_or_invalid_paths() {
        assert_eq!(parse_marked(b"/usr/bin:/bin", MARK), None);
        assert_eq!(
            parse_marked(format!("{MARK}/usr/bin").as_bytes(), MARK),
            None
        );
        assert_eq!(parse_marked(&marked(""), MARK), None);
        assert_eq!(parse_marked(&marked(".:bin"), MARK), None);
        assert_eq!(parse_marked(&marked("/usr/bin:/opt/\0bin"), MARK), None);
        let mut invalid = MARK.as_bytes().to_vec();
        invalid.extend(b"/usr/\xffbin");
        invalid.extend(MARK.as_bytes());
        assert_eq!(parse_marked(&invalid, MARK), None);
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
        assert_eq!(merge("", "/usr/bin:rel:/bin"), "/usr/bin:/bin");
    }

    #[test]
    fn merge_handles_very_long_paths() {
        let login = (0..50_000).map(|i| format!("/d{i}")).collect::<Vec<_>>();
        let merged = merge(&login.join(":"), "/d7:/usr/bin");
        assert_eq!(merged.split(':').count(), 50_001);
        assert!(merged.starts_with("/d0:/d1:") && merged.ends_with(":/d49999:/usr/bin"));
    }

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

    #[test]
    fn finder_launch_needs_launchd_no_tab_and_an_app_bundle() {
        let app = Path::new("/Applications/Pirogue.app/Contents/MacOS/pirogue");
        assert!(is_finder_launch(1, false, app));
        let renamed = Path::new("/Users/me/Applications/Pirogue Beta.app/Contents/MacOS/pirogue");
        assert!(is_finder_launch(1, false, renamed));
        // A terminal launch with redirected input still has the shell as its parent.
        assert!(!is_finder_launch(4242, false, app));
        assert!(!is_finder_launch(1, true, app));
        for outside in [
            "/usr/local/bin/pirogue",
            "/Applications/Pirogue.app/Contents/Resources/pirogue",
            "/Applications/Pirogue/Contents/MacOS/pirogue",
            "pirogue",
        ] {
            assert!(!is_finder_launch(1, false, Path::new(outside)), "{outside}");
        }
    }

    #[test]
    fn read_login_path_runs_an_interactive_login_shell_with_the_import_off() {
        let tmp = tempfile::tempdir().unwrap();
        let shell = script(
            tmp.path(),
            "shell",
            &format!(
                "printf '%s %s %s %s' \"$1\" \"$2\" \"$3\" \"${OPT_OUT}\" > \"$0.seen\"\necho 'Welcome'\nPATH=/opt/x/bin:/usr/bin /bin/sh -c \"$4\""
            ),
        );
        assert_eq!(
            read_login_path(&shell, PATIENCE).as_deref(),
            Some("/opt/x/bin:/usr/bin")
        );
        let seen = std::fs::read_to_string(beside(&shell, "seen")).unwrap();
        assert_eq!(seen, "-l -i -c 0");
    }

    #[test]
    fn read_login_path_ignores_imitation_markers_and_invalid_banners() {
        let tmp = tempfile::tempdir().unwrap();
        let decoy = "__PIROGUE_LOGIN_PATH_0000000000000000__";
        let shell = script(
            tmp.path(),
            "noisy",
            &format!(
                "printf '\\377\\376 banner\\n{decoy}/wrong/bin{decoy}\\n'\nPATH=/opt/x/bin /bin/sh -c \"$4\""
            ),
        );
        assert_eq!(
            read_login_path(&shell, PATIENCE).as_deref(),
            Some("/opt/x/bin")
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn read_login_path_works_in_zsh_when_the_profile_path_lacks_printf() {
        let tmp = tempfile::tempdir().unwrap();
        let shell = script(
            tmp.path(),
            "zsh-shell",
            "exec /bin/zsh -f -c \"PATH=/opt/none; $4\"",
        );
        assert_eq!(
            read_login_path(&shell, PATIENCE).as_deref(),
            Some("/opt/none")
        );
    }

    #[test]
    fn read_login_path_gives_up_on_a_slow_shell() {
        // This shell would answer after five minutes, so None shows that the probe gave up first,
        // and the elapsed time that it waited for the whole timeout.
        let tmp = tempfile::tempdir().unwrap();
        let shell = script(tmp.path(), "slow", "sleep 300\n/bin/sh -c \"$4\"");
        let timeout = Duration::from_millis(500);
        let started = Instant::now();
        assert_eq!(read_login_path(&shell, timeout), None);
        assert!(started.elapsed() >= timeout);
    }

    #[test]
    fn read_login_path_stops_the_jobs_of_a_shell_it_gives_up_on() {
        let tmp = tempfile::tempdir().unwrap();
        let shell = script(
            tmp.path(),
            "slow",
            "sleep 300 &\necho $! > \"$0.job\"\nsleep 300\n/bin/sh -c \"$4\"",
        );
        // The time runs out once the shell has started its job, however long it takes to get
        // there, so there is always a job to stop.
        let mut pid = None;
        let result = read_login_path_until(&shell, |_| {
            pid = job_id(&beside(&shell, "job"));
            None
        });
        assert_eq!(result, None);
        let pid = pid.expect("the shell never started its job");
        assert!(stops(pid), "job {pid} is still running");
    }

    #[test]
    fn read_login_path_ignores_a_failing_shell() {
        let tmp = tempfile::tempdir().unwrap();
        let shell = script(tmp.path(), "broken", ": > \"$0.ran\"\nexit 1");
        assert_eq!(read_login_path(&shell, PATIENCE), None);
        assert!(beside(&shell, "ran").exists(), "the shell never ran");
    }

    #[test]
    fn read_login_path_returns_once_the_markers_arrive_and_stops_leftover_jobs() {
        // A startup file can leave a background job holding the output open. This one holds it
        // past the timeout, so only a probe that stops at the markers can return the PATH.
        let tmp = tempfile::tempdir().unwrap();
        let shell = script(
            tmp.path(),
            "holder",
            "sleep 300 &\necho $! > \"$0.job\"\nPATH=/opt/y/bin /bin/sh -c \"$4\"",
        );
        assert_eq!(
            read_login_path(&shell, PATIENCE).as_deref(),
            Some("/opt/y/bin")
        );
        // The shell wrote the job's ID before the markers.
        let pid = job_id(&beside(&shell, "job")).unwrap();
        assert!(stops(pid), "job {pid} is still running");
    }

    #[test]
    fn read_login_path_stops_at_the_markers_when_the_value_is_unusable() {
        // The job holds the output open past the timeout. A probe that read on would return
        // only when the time ran out.
        let tmp = tempfile::tempdir().unwrap();
        let shell = script(
            tmp.path(),
            "empty",
            "sleep 300 &\necho $! > \"$0.job\"\nPATH=. /bin/sh -c \"$4\"",
        );
        let started = Instant::now();
        assert_eq!(read_login_path(&shell, PATIENCE), None);
        assert!(started.elapsed() < PATIENCE);
        // A shell that never ran would give None at once too, without a job.
        assert!(beside(&shell, "job").exists(), "the shell never ran");
    }

    #[test]
    fn read_login_path_discards_oversized_output() {
        let tmp = tempfile::tempdir().unwrap();
        let shell = script(
            tmp.path(),
            "chatty",
            ": > \"$0.ran\"\nhead -c 300000 /dev/zero | tr '\\0' 'a'\nPATH=/opt/z/bin /bin/sh -c \"$4\"",
        );
        assert_eq!(read_login_path(&shell, PATIENCE), None);
        assert!(beside(&shell, "ran").exists(), "the shell never ran");
    }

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
                PATIENCE,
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
