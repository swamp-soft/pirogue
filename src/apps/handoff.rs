//! Hand one file or folder the user picked in the file list to the platform:
//! open it with its associated app, or show it in the file manager. Names are
//! untrusted. A path reaches the platform as one value and is never parsed by
//! a shell. Types known to run code are refused, so a click in the file list
//! does not start a program or script. The list is a safeguard, not a
//! sandbox: an ordinary document opens in its app. Web links from terminal
//! output open in the default browser under the same rules. Every call can
//! block: use a worker.
use crate::files::{invalid, is_link};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handoff {
    /// Open a regular file with its associated application.
    Open,
    /// Let the user pick the application (Windows only).
    OpenWith,
    /// Select the item in the file manager without opening it.
    Reveal,
}

/// The file manager's name for menu labels.
pub const FILE_MANAGER: &str = if cfg!(windows) {
    "Explorer"
} else if cfg!(target_os = "macos") {
    "Finder"
} else {
    "file manager"
};

pub fn run(action: Handoff, path: &Path) -> io::Result<()> {
    // A relative name could start with `-` and read as an option.
    if !path.is_absolute() {
        return Err(invalid("Choose a file by its full path"));
    }
    // Before anything looks at the item: a device or pipe is opened by that.
    let target = native(path)?;
    let meta = fs::symlink_metadata(&target)?;
    // Includes Windows junctions and other reparse points.
    if is_link(&meta) {
        return Err(invalid("Links are not opened from the file list"));
    }
    match action {
        Handoff::Reveal => platform::reveal(&target),
        Handoff::Open | Handoff::OpenWith => {
            if !meta.is_file() {
                return Err(invalid("Choose a regular file to open"));
            }
            if platform::runs_code(&target, &meta) {
                return Err(invalid(format!(
                    "Pirogue does not start programs or scripts. Use Show in {FILE_MANAGER}."
                )));
            }
            if action == Handoff::Open {
                platform::open(&target)
            } else {
                platform::open_with(&target)
            }
        }
    }
}

/// Open an `http` or `https` address in the default browser. The address is
/// untrusted terminal text. Callers validate it for display, and this checks
/// it again, because any other scheme could start a program.
pub fn open_url(url: &str) -> io::Result<()> {
    let url = crate::terminal::address::web(url)
        .ok_or_else(|| invalid("Only http and https links open in the browser"))?;
    platform::open_url(url)
}

/// Types that run code when opened, on any platform: programs, scripts for
/// common interpreters, installers, shortcuts, add-ins, data connections,
/// launch and remote session files, and documents made to carry macros.
/// Lowercase, as [`suffix`] returns a type. Windows also asks
/// `AssocIsDangerous`, which misses interpreter types such as `.pyw` that an
/// installed runtime registers to run on open. This is a best effort: an
/// ordinary document still opens in its app, whose own protections apply.
const RUNS: &[&str] = &[
    "accda",
    "accde",
    "action",
    "ahk",
    "app",
    "appimage",
    "appinstaller",
    "applescript",
    "application",
    "appref-ms",
    "appx",
    "appxbundle",
    "au3",
    "bash",
    "bat",
    "cdxml",
    "cjs",
    "cmd",
    "com",
    "command",
    "cpl",
    "csh",
    "deb",
    "desktop",
    "deskthemepack",
    "diagcab",
    "docm",
    "dotm",
    "dqy",
    "exe",
    "fileloc",
    "flatpak",
    "flatpakref",
    "hta",
    "inetloc",
    "inf",
    "iqy",
    "jar",
    "jnlp",
    "job",
    "js",
    "jse",
    "ksh",
    "lnk",
    "lua",
    "mjs",
    "mpkg",
    "msc",
    "msi",
    "msix",
    "msixbundle",
    "msp",
    "odc",
    "oqy",
    "php",
    "pif",
    "pkg",
    "pl",
    "potm",
    "ppa",
    "ppam",
    "ppsm",
    "pptm",
    "ps1",
    "psc1",
    "psd1",
    "psm1",
    "py",
    "pyc",
    "pyo",
    "pyw",
    "pyz",
    "pyzw",
    "rb",
    "rbw",
    "rdp",
    "reg",
    "rpm",
    "rqy",
    "run",
    "scf",
    "scpt",
    "scptd",
    "scr",
    "search-ms",
    "searchconnector-ms",
    "sh",
    "sldm",
    "slk",
    "snap",
    "tcl",
    "terminal",
    "themepack",
    "tool",
    "url",
    "vb",
    "vbe",
    "vbs",
    "vsix",
    "vsto",
    "webloc",
    "website",
    "wiz",
    "wll",
    "workflow",
    "ws",
    "wsb",
    "wsc",
    "wsf",
    "wsh",
    "xbap",
    "xla",
    "xlam",
    "xll",
    "xlsb",
    "xlsm",
    "xltm",
    "zsh",
];

/// The type the platform sees: the text after the last dot of the name, even
/// when the name starts with that dot. `Path::extension` returns nothing for
/// `.bat`, but Windows and macOS still treat it as a batch file or script.
fn suffix(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_string_lossy();
    let (_, ext) = name.rsplit_once('.')?;
    (!ext.is_empty()).then(|| ext.to_ascii_lowercase())
}

fn listed(path: &Path) -> bool {
    suffix(path).is_some_and(|ext| RUNS.contains(&ext.as_str()))
}

/// The path in the form that other programs on the platform take.
fn native(path: &Path) -> io::Result<PathBuf> {
    #[cfg(windows)]
    return path
        .to_str()
        .and_then(win32_path)
        .ok_or_else(|| invalid("Windows cannot hand this name to another app"));
    #[cfg(not(windows))]
    Ok(path.to_path_buf())
}

/// Windows shell APIs expect a plain drive or UNC path with backslashes, which
/// Win32 rewrites before use. Return the path in that form, or nothing when
/// the result could address another object than the one named. A trailing dot
/// or space is dropped, a colon names an alternate data stream, names such as
/// `NUL` or `COM1.txt` open a device, and a volume or device path such as
/// `\\?\Volume{…}\a.txt` would become a relative one.
#[cfg(windows)]
fn win32_path(raw: &str) -> Option<PathBuf> {
    use std::{
        ffi::{OsStr, OsString},
        path::{Component, Prefix},
    };
    let verbatim = raw.strip_prefix(r"\\?\");
    let given = match verbatim {
        Some(rest) => match rest.strip_prefix(r"UNC\") {
            Some(share) => PathBuf::from(format!(r"\\{share}")),
            None => PathBuf::from(rest),
        },
        None => PathBuf::from(raw),
    };
    let named = |name: &OsStr| name.to_str().is_some_and(win32_name);
    let mut parts = given.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return None;
    };
    // Only `\\?\` itself reads as a verbatim prefix. In `//?/UNC/a` and the
    // like, `?` is the server, which is no name for one.
    let mut root = match prefix.kind() {
        Prefix::Disk(_) => prefix.as_os_str().to_owned(),
        Prefix::UNC(server, share) if named(server) && named(share) => {
            let mut root = OsString::from(r"\\");
            root.push(server);
            root.push(r"\");
            root.push(share);
            root
        }
        _ => return None,
    };
    if parts.next() != Some(Component::RootDir) {
        return None;
    }
    root.push(r"\");
    let mut plain = PathBuf::from(root);
    for part in parts {
        match part {
            Component::Normal(name) if named(name) => plain.push(name),
            _ => return None,
        }
    }
    // Windows cleans up `/`, `.` and empty names in a plain path, as the lines
    // above did. After `\\?\` it takes them as written, where they would mean
    // something else, so such a path must not hold any.
    (verbatim.is_none() || plain.as_os_str() == given.as_os_str()).then_some(plain)
}

/// Whether Win32 uses a folder or file name as written.
#[cfg(windows)]
fn win32_name(name: &str) -> bool {
    const DEVICES: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];
    // The device check ignores everything from the first dot and any spaces
    // before it, and the numbered ports include superscript digits.
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    let numbered = |p: &str| {
        stem.get(..3).is_some_and(|s| s.eq_ignore_ascii_case(p))
            && stem.get(3..).is_some_and(|n| {
                n.chars().count() == 1 && n.chars().all(|c| c.is_ascii_digit() || "¹²³".contains(c))
            })
    };
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && !name.contains(|c: char| c < ' ' || r#":?*"<>|"#.contains(c))
        && !DEVICES.iter().any(|d| stem.eq_ignore_ascii_case(d))
        && !numbered("COM")
        && !numbered("LPT")
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        Win32::{
            System::Com::{
                COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
            },
            UI::{
                Shell::{
                    AssocIsDangerous, ILCreateFromPathW, ILFree, OAIF_ALLOW_REGISTRATION,
                    OAIF_EXEC, OPENASINFO, SHOpenFolderAndSelectItems, SHOpenWithDialog,
                    ShellExecuteW,
                },
                WindowsAndMessaging::SW_SHOWNORMAL,
            },
        },
        core::{PCWSTR, w},
    };

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    /// The shell calls below need COM on this worker thread.
    struct Com;
    impl Com {
        fn new() -> io::Result<Self> {
            // SAFETY: called once on this thread and balanced by Drop.
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }
                .ok()
                .map_err(io::Error::other)?;
            Ok(Self)
        }
    }
    impl Drop for Com {
        fn drop(&mut self) {
            // SAFETY: pairs with the successful CoInitializeEx in `new`.
            unsafe { CoUninitialize() }
        }
    }

    /// Windows' own list of types that run code when opened, such as
    /// programs, scripts, shortcuts, installers and registry files.
    pub(super) fn runs_code(path: &Path, _: &fs::Metadata) -> bool {
        let Some(ext) = suffix(path) else {
            return false;
        };
        if listed(path) {
            return true;
        }
        let ext = wide(Path::new(&format!(".{ext}")));
        // SAFETY: `ext` is a NUL-terminated UTF-16 buffer that outlives the call.
        unsafe { AssocIsDangerous(PCWSTR(ext.as_ptr())) }.as_bool()
    }

    /// The default verb for one target, with no arguments, working
    /// directory or elevation.
    fn shell_open(target: &[u16], no_app: &str) -> io::Result<()> {
        let _com = Com::new()?;
        // SAFETY: `target` is a NUL-terminated buffer that outlives the call.
        let result = unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                PCWSTR(target.as_ptr()),
                None,
                None,
                SW_SHOWNORMAL,
            )
        };
        // Values above 32 mean success. The rest are SE_ERR_* codes.
        Err(io::Error::other(match result.0 as usize {
            33.. => return Ok(()),
            27 | 31 => no_app.to_string(),
            2 | 3 => "Windows could not find this item".to_string(),
            5 => "Windows denied access to this item".to_string(),
            code => format!("Windows could not open this item (error {code})"),
        }))
    }

    pub(super) fn open(path: &Path) -> io::Result<()> {
        shell_open(
            &wide(path),
            "Windows has no app for this file. Use Open with.",
        )
    }

    pub(super) fn open_url(url: &str) -> io::Result<()> {
        let url: Vec<u16> = url.encode_utf16().chain(Some(0)).collect();
        shell_open(&url, "Windows has no default browser")
    }

    pub(super) fn open_with(path: &Path) -> io::Result<()> {
        let _com = Com::new()?;
        let file = wide(path);
        let info = OPENASINFO {
            pcszFile: PCWSTR(file.as_ptr()),
            pcszClass: PCWSTR::null(),
            oaifInFlags: OAIF_ALLOW_REGISTRATION | OAIF_EXEC,
        };
        // SAFETY: `info` and the path buffer it points to outlive this modal call.
        match unsafe { SHOpenWithDialog(None, &info) } {
            // Closing the chooser without picking an app is not an error.
            Err(e) if e.code() == windows::Win32::Foundation::ERROR_CANCELLED.to_hresult() => {
                Ok(())
            }
            other => other.map_err(io::Error::other),
        }
    }

    pub(super) fn reveal(path: &Path) -> io::Result<()> {
        let _com = Com::new()?;
        let file = wide(path);
        // SAFETY: the path buffer outlives the call. The returned item list is
        // owned here and freed exactly once below, after the shell has used it.
        unsafe {
            let item = ILCreateFromPathW(PCWSTR(file.as_ptr()));
            if item.is_null() {
                return Err(io::Error::other("Explorer could not find this item"));
            }
            let shown = SHOpenFolderAndSelectItems(item, None, 0);
            ILFree(Some(item));
            shown.map_err(io::Error::other)
        }
    }
}

#[cfg(unix)]
mod platform {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Child, Command, Stdio};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// How long the platform's opener may take to report a failure.
    const PATIENCE: Duration = Duration::from_secs(5);

    /// Executable files, and types the desktop runs or installs when opened.
    pub(super) fn runs_code(path: &Path, meta: &fs::Metadata) -> bool {
        meta.permissions().mode() & 0o111 != 0 || listed(path)
    }

    static OPENERS: Openers = Openers::new();

    fn launch(program: &str, args: &[&std::ffi::OsStr]) -> io::Result<()> {
        let mut command = Command::new(program);
        command.args(args);
        OPENERS.run(command, PATIENCE)
    }

    /// Openers that were still running when their call returned. Without a
    /// desktop service to hand the item to, `xdg-open` runs the app itself and
    /// lasts as long as the app does. Each call collects those that have ended
    /// since, so what they leave behind does not add up and no thread waits.
    pub(super) struct Openers(Mutex<Vec<Child>>);

    impl Openers {
        pub(super) const fn new() -> Self {
            Self(Mutex::new(Vec::new()))
        }

        /// Run an opener and report whether it failed within `patience`. One
        /// still running by then has done its part and is left alone.
        pub(super) fn run(&self, mut command: Command, patience: Duration) -> io::Result<()> {
            self.running();
            let mut opener = command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            let start = Instant::now();
            loop {
                if let Some(status) = opener.try_wait()? {
                    return status
                        .success()
                        .then_some(())
                        .ok_or_else(|| io::Error::other("The desktop could not open this item"));
                }
                if start.elapsed() >= patience {
                    self.list().push(opener);
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        /// Collect the openers that have ended and count the others.
        pub(super) fn running(&self) -> usize {
            let mut openers = self.list();
            openers.retain_mut(|opener| matches!(opener.try_wait(), Ok(None)));
            openers.len()
        }

        fn list(&self) -> std::sync::MutexGuard<'_, Vec<Child>> {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn open(path: &Path) -> io::Result<()> {
        launch("/usr/bin/open", &[path.as_os_str()])
    }

    #[cfg(target_os = "macos")]
    pub(super) fn open_url(url: &str) -> io::Result<()> {
        launch("/usr/bin/open", &[url.as_ref()])
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn open_url(url: &str) -> io::Result<()> {
        launch("/usr/bin/xdg-open", &[url.as_ref()])
    }

    #[cfg(target_os = "macos")]
    pub(super) fn reveal(path: &Path) -> io::Result<()> {
        launch("/usr/bin/open", &["-R".as_ref(), path.as_os_str()])
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn open(path: &Path) -> io::Result<()> {
        launch("/usr/bin/xdg-open", &[path.as_os_str()])
    }

    /// Without a common way to select an item, open the containing folder.
    #[cfg(not(target_os = "macos"))]
    pub(super) fn reveal(path: &Path) -> io::Result<()> {
        let folder = if path.is_dir() {
            path
        } else {
            path.parent()
                .ok_or_else(|| invalid("No containing folder"))?
        };
        launch("/usr/bin/xdg-open", &[folder.as_os_str()])
    }

    pub(super) fn open_with(_: &Path) -> io::Result<()> {
        Err(invalid("Open with is available on Windows"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An opener that runs the app itself lasts as long as the app. The one
    /// here waits for a file that only appears after the call has returned.
    #[cfg(unix)]
    #[test]
    fn an_opener_that_keeps_running_is_not_waited_for() {
        use crate::PATIENCE;
        use std::{
            process::Command,
            time::{Duration, Instant},
        };
        let openers = platform::Openers::new();
        let dir = tempfile::tempdir().unwrap();
        let sh = |script: &str| {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", script]).current_dir(dir.path());
            command
        };
        // The opener gives up by itself if this test fails before then.
        let script = "i=0; while [ ! -e go ] && [ $i -lt 1200 ]; do sleep 0.1; i=$((i+1)); done; \
                      [ -e go ] && : > ended";
        openers.run(sh(script), Duration::ZERO).unwrap();
        // It was left running, not stopped.
        assert_eq!(openers.running(), 1);
        assert!(!dir.path().join("ended").exists());
        fs::write(dir.path().join("go"), "").unwrap();
        let start = Instant::now();
        // It is collected once it has ended.
        while openers.running() > 0 {
            assert!(start.elapsed() < PATIENCE, "the opener did not go on");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(dir.path().join("ended").exists());

        // A failure that shows in time is reported.
        openers.run(sh("exit 0"), PATIENCE).unwrap();
        let err = openers.run(sh("exit 3"), PATIENCE).unwrap_err();
        assert!(err.to_string().contains("could not open"), "{err}");
        // One that cannot start is reported without waiting at all.
        let missing = Command::new(dir.path().join("missing"));
        let err = openers.run(missing, Duration::ZERO).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn programs_scripts_links_and_folders_never_open() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir
            .path()
            .join(if cfg!(windows) { "tool.exe" } else { "tool.sh" });
        fs::write(&program, b"not run").unwrap();
        let err = run(Handoff::Open, &program).unwrap_err();
        assert!(err.to_string().contains("does not start programs"), "{err}");
        assert!(run(Handoff::OpenWith, &program).is_err());
        assert!(run(Handoff::Open, dir.path()).is_err());
        assert!(run(Handoff::Open, Path::new("-notes.txt")).is_err());
        // A link to an ordinary document is still refused. Creating a link
        // can need a privilege on Windows; without it this part is skipped.
        let doc = dir.path().join("notes.txt");
        fs::write(&doc, b"text").unwrap();
        let link = dir.path().join("link.txt");
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(&doc, &link).is_ok();
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&doc, &link).is_ok();
        if linked {
            let err = run(Handoff::Open, &link).unwrap_err();
            assert!(err.to_string().contains("Links are not opened"), "{err}");
            assert!(run(Handoff::Reveal, &link).is_err());
        }
        // Names that are only a dot and a type still have that type.
        for name in [
            "setup.msi",
            "a.pdf.bat",
            "x.lnk",
            "y.ps1",
            "z.reg",
            ".bat",
            ".EXE",
            ".cmd",
            "notes.pyw",
            "tool.py",
            "app.jar",
            "macro.docm",
            "macro.xlsb",
            "pkg.msix",
            ".command",
            ".desktop",
            "run.SH",
            "addin.xll",
            "fix.diagcab",
            "query.iqy",
            "find.search-ms",
            "app.jnlp",
            "box.wsb",
            "host.rdp",
            "main.mjs",
            "group.xbap",
            "table.slk",
            "nightly.job",
            "dark.deskthemepack",
        ]
        .into_iter()
        .map(String::from)
        .chain(RUNS.iter().map(|ext| format!("listed.{ext}")))
        // Types that only Windows' own list holds.
        .chain(cfg!(windows).then(|| "help.chm".to_string()))
        {
            let path = dir.path().join(&name);
            fs::write(&path, b"not run").unwrap();
            let err = run(Handoff::Open, &path).unwrap_err();
            assert!(
                err.to_string().contains("does not start programs"),
                "{name}: {err}"
            );
        }
        assert_eq!(suffix(Path::new("archive.tar.gz")).as_deref(), Some("gz"));
        assert_eq!(suffix(Path::new("README")), None);
        assert_eq!(suffix(Path::new("trailing.")), None);
        #[cfg(windows)]
        assert!(native(Path::new(r"\\?\C:\a\b.txt")).unwrap() == Path::new(r"C:\a\b.txt"));
        #[cfg(windows)]
        {
            assert!(native(Path::new(r"C:\a\b.exe.")).is_err());
            // Every folder and file name must reach Win32 unchanged.
            for refused in [
                r"\\?\C:\reports.\notes.txt",
                r"C:\trailing \notes.txt",
                r"C:\a\evil.exe:hidden.txt",
                r"C:\a\NUL",
                r"C:\a\nul.txt",
                r"C:\a\COM1.log",
                "C:\\a\\lpt\u{b9}",
                r"C:\a\CONIN$",
                r"\\?\UNC\server\share\aux .txt",
                r"\\?\UNC\server\share.\a.txt",
                r"\\server.\share\a.txt",
                // No plain form, or one that names something else.
                r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\a.txt",
                r"\\?\GLOBALROOT\Device\HarddiskVolume3\a.txt",
                r"\\?\UNC\?\C:\a.txt",
                r"\\?\UNC\.\C:\a.txt",
                r"\\?\a.txt",
                r"\\?\C:a.txt",
                r"\\.\C:\a.txt",
                r"\\.\pipe\a",
                r"\\?/GLOBALROOT/Device/HarddiskVolume3/a.txt",
                "//?/GLOBALROOT/Device/HarddiskVolume3/a.txt",
                "//?/Volume{01234567-89ab-cdef-0123-456789abcdef}/a.txt",
                "//?/UNC/server/share/a.txt",
                "//?/C:/a.txt",
                "//./pipe/a",
                // Not a name on Windows, or a pattern rather than one.
                r"C:\a\what?.txt",
                r"C:\a\*.txt",
                r#"C:\a\"b".txt"#,
                r"C:\a\<b>.txt",
                r"C:\a\b|c.txt",
                "C:\\a\\b\nc.txt",
                r"C:a.txt",
                r"\a.txt",
                // As written, these are not the files their plain forms name.
                r"\\?\C:\a/b.txt",
                r"\\?\C:/a.txt",
                r"\\?\C:\a\.\b.txt",
                r"\\?\C:\a\..\b.txt",
                r"\\?\C:\a\\b.txt",
                r"\\?\UNC\server\share\a/b.txt",
                r"\\?\UNC\server/share\a.txt",
                r"\\?\UNC\server\share\.\a.txt",
            ] {
                assert!(native(Path::new(refused)).is_err(), "{refused}");
            }
            // Refused by its name alone, before anything looks for it.
            for missing in [
                r"\\.\pipe\pirogue-no-such-pipe",
                r"C:\pirogue-no-such-folder\NUL",
            ] {
                let err = run(Handoff::Reveal, Path::new(missing)).unwrap_err();
                assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{missing}: {err}");
            }
            // The shell gets backslashes, whatever the user typed for the root
            // that a name from the list is joined to.
            for (given, plain) in [
                (r"C:\a\console.txt", r"C:\a\console.txt"),
                (r"C:\a\null.txt", r"C:\a\null.txt"),
                (r"C:\a\COM10", r"C:\a\COM10"),
                (r"C:\a.b\c", r"C:\a.b\c"),
                (r"c:/a\b.txt", r"c:\a\b.txt"),
                (r"C:\a\\b.txt", r"C:\a\b.txt"),
                (r"C:\a\.\b.txt", r"C:\a\b.txt"),
                (r"C:\", r"C:\"),
                (r"\\?\C:\", r"C:\"),
                (r"\\server\share\a.txt", r"\\server\share\a.txt"),
                (r"//server/share\a.txt", r"\\server\share\a.txt"),
                (r"\\?\UNC\server\share\a.txt", r"\\server\share\a.txt"),
                (
                    r"\\wsl.localhost\Ubuntu\home\a.txt",
                    r"\\wsl.localhost\Ubuntu\home\a.txt",
                ),
            ] {
                // As text: comparing paths would treat `/` and `\` as one.
                let got = native(Path::new(given)).unwrap();
                assert_eq!(got.as_os_str(), plain, "{given}");
            }
        }
    }

    #[test]
    fn only_web_addresses_reach_the_browser() {
        // Refused before any platform call, so nothing opens here. The
        // accepted forms are tested in `terminal::address`.
        for url in [
            "",
            "file:///C:/Windows/notepad.exe",
            "http:///C:/Windows/notepad.exe",
            "https://user@",
            "ms-settings:",
            "https://a b",
        ] {
            assert!(open_url(url).is_err(), "{url:?}");
        }
    }
}
