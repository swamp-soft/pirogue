//! Optional Hogwatch companion. Resolve only configured absolute paths or
//! a binary next to the installed tools. Never search the inspected directory.
#[cfg(not(target_arch = "wasm32"))]
use pirogue::files::{invalid, is_link};
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;
use std::{io, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Monitor {
    Room,
    Agents,
    Hardware,
    Displays,
}

impl Monitor {
    pub(super) const ALL: [Self; 4] = [Self::Room, Self::Agents, Self::Hardware, Self::Displays];

    pub fn flag(self) -> &'static str {
        match self {
            Self::Room => "--room",
            Self::Agents => "--agent-view",
            Self::Hardware => "--hardware-view",
            Self::Displays => "--display-view",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Room => "Situation Room",
            Self::Agents => "Agent queue",
            Self::Hardware => "Hardware",
            Self::Displays => "Displays",
        }
    }
}

const FILE: &str = if cfg!(windows) {
    "hogwatch-tui.exe"
} else {
    "hogwatch-tui"
};

#[cfg(not(target_arch = "wasm32"))]
fn checked(path: &Path) -> bool {
    if !path.is_absolute() || path.file_name() != Some(FILE.as_ref()) {
        return false;
    }
    let Ok(meta) = path.symlink_metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    meta.is_file() && !is_link(&meta)
}

/// Do not look beside an arbitrary downloaded app or a document directory.
/// Both app bundles must be installed together under an Applications folder.
#[cfg(target_os = "macos")]
fn installed_bundle(bin: &Path) -> Option<PathBuf> {
    let applications = bin.ancestors().nth(3)?;
    if bin != applications.join("Pirogue.app/Contents/MacOS")
        || !(applications == Path::new("/Applications")
            || pirogue::files::home().is_some_and(|h| applications == h.join("Applications")))
    {
        return None;
    }
    let mut dir = applications.to_owned();
    for component in ["Hogwatch.app", "Contents", "MacOS"] {
        dir.push(component);
        let metadata = dir.symlink_metadata().ok()?;
        if !metadata.is_dir() || is_link(&metadata) {
            return None;
        }
    }
    let candidate = dir.join(FILE);
    checked(&candidate).then_some(candidate)
}

#[cfg(not(target_arch = "wasm32"))]
fn locate(host: &Path, configured: Option<PathBuf>) -> io::Result<PathBuf> {
    if let Some(path) = configured {
        if checked(&path) {
            return Ok(path);
        }
        return Err(invalid(format!(
            "PIROGUE_HOGWATCH_TUI must point to an absolute, executable {FILE} file."
        )));
    }
    if let Some(dir) = host.parent() {
        let companion = dir.join("hogwatch");
        if companion
            .symlink_metadata()
            .is_ok_and(|m| m.is_dir() && !is_link(&m))
        {
            let nested = companion.join(FILE);
            if checked(&nested) {
                return Ok(nested);
            }
        }
        let sibling = dir.join(FILE);
        if checked(&sibling) {
            return Ok(sibling);
        }
        #[cfg(target_os = "macos")]
        if let Some(path) = installed_bundle(dir) {
            return Ok(path);
        }
    }
    Err(invalid(format!(
        "Hogwatch is optional. Put {FILE} beside Pirogue or set PIROGUE_HOGWATCH_TUI to its absolute path."
    )))
}

/// The demo shell explains the companion instead of running it.
#[cfg(target_arch = "wasm32")]
pub(super) fn installed() -> io::Result<PathBuf> {
    pirogue::shell::resolve_program(FILE)
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn installed() -> io::Result<PathBuf> {
    locate(
        &std::env::current_exe()?,
        std::env::var_os("PIROGUE_HOGWATCH_TUI").map(PathBuf::from),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_worktree_or_unrelated_executable_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let host = tmp.path().join("host");
        let path = tmp.path().join(FILE);
        assert!(locate(&host, None).is_err());
        std::fs::write(&path, b"fixture").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert!(locate(&host, None).is_err());
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        assert_eq!(locate(&host, None).unwrap(), path);
        assert!(locate(&host, Some(PathBuf::from(FILE))).is_err());
        assert!(locate(&host, Some(std::env::current_exe().unwrap())).is_err());
        assert_eq!(locate(&host, Some(path.clone())).unwrap(), path);
    }
}
