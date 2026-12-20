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
    let meta = fs::symlink_metadata(path)?;
    // Includes Windows junctions and other reparse points.
    if is_link(&meta) {
        return Err(invalid("Links are not opened from the file list"));
    }
    match action {
        Handoff::Reveal => platform::reveal(&native(path)?),
        Handoff::Open | Handoff::OpenWith => {
            if !meta.is_file() {
                return Err(invalid("Choose a regular file to open"));
            }
            let path = native(path)?;
            if platform::runs_code(&path, &meta) {
                return Err(invalid(format!(
                    "Pirogue does not start programs or scripts. Use Show in {FILE_MANAGER}."
                )));
            }
            if action == Handoff::Open {
                platform::open(&path)
            } else {
                platform::open_with(&path)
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
/// common interpreters, installers, shortcuts, add-ins, launch and remote
/// session files, and documents made to carry macros. Windows also asks
/// `AssocIsDangerous`, which misses interpreter types such as `.pyw` that an
/// installed runtime registers to run on open. This is a best effort: an
/// ordinary document still opens in its app, whose own protections apply.
const RUNS: &[&str] = &[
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
    "desktop",
    "diagcab",
    "docm",
    "dotm",
    "exe",
    "fileloc",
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
    "run",
    "scf",
    "scpt",
    "scptd",
    "scr",
    "search-ms",
    "sh",
    "sldm",
    "slk",
    "tcl",
    "terminal",
    "themepack",
    "tool",
    "url",
    "vb",
    "vbe",
    "vbs",
    "vsto",
    "webloc",
    "website",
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

/// Windows shell APIs expect a plain drive or UNC path, which Win32 rewrites
/// before use. Any folder or file name it would change could address another
/// object than the one inspected: a trailing dot or space is dropped, a colon
/// names an alternate data stream, and names such as `NUL` or `COM1.txt` open
/// a device.
fn native(path: &Path) -> io::Result<PathBuf> {
    #[cfg(windows)]
    {
        let raw = path.to_string_lossy();
        let plain = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{unc}")
        } else {
            raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string()
        };
        let unchanged = |c: std::path::Component<'_>| match c {
            std::path::Component::Prefix(_) | std::path::Component::RootDir => true,
            std::path::Component::Normal(name) => name.to_str().is_some_and(win32_name),
            _ => false,
        };
        if path.to_str().is_none() || !Path::new(&plain).components().all(unchanged) {
            return Err(invalid("Windows cannot hand this name to another app"));
        }
        Ok(PathBuf::from(plain))
    }
    #[cfg(not(windows))]
    Ok(path.to_path_buf())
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
        && !name.contains(':')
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
    use std::process::{Command, Stdio};

    /// Executable files, and types the desktop runs or installs when opened.
    pub(super) fn runs_code(path: &Path, meta: &fs::Metadata) -> bool {
        meta.permissions().mode() & 0o111 != 0 || listed(path)
    }

    fn launch(program: &str, args: &[&std::ffi::OsStr]) -> io::Result<()> {
        let status = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        if !status.success() {
            return Err(io::Error::other("The desktop could not open this item"));
        }
        Ok(())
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
        ] {
            let path = dir.path().join(name);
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
            ] {
                assert!(native(Path::new(refused)).is_err(), "{refused}");
            }
            for kept in [
                r"C:\a\console.txt",
                r"C:\a\null.txt",
                r"C:\a\COM10",
                r"C:\a.b\c",
            ] {
                assert!(native(Path::new(kept)).is_ok(), "{kept}");
            }
            assert_eq!(
                native(Path::new(r"\\?\UNC\server\share\a.txt")).unwrap(),
                Path::new(r"\\server\share\a.txt")
            );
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
