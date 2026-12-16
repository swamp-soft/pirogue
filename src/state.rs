//! Owner-controlled state shared by the desktop and the CLI.
use crate::files::{invalid, is_link, regular};
use std::{
    env,
    fs::{self, File, TryLockError},
    io,
    path::{Path, PathBuf},
};

pub fn private(path: &Path, create: bool) -> io::Result<()> {
    #[cfg(unix)]
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    if create {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        builder.mode(0o700);
        match builder.recursive(true).create(path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || is_link(&meta) {
        return Err(invalid(
            "App state requires a private directory without links",
        ));
    }
    #[cfg(unix)]
    if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o022 != 0 {
        return Err(invalid(
            "The Pirogue state directory must be owned by you and writable only by you",
        ));
    }
    Ok(())
}

pub fn lock(path: &Path) -> io::Result<Option<File>> {
    let file = match regular(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => match File::create_new(path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => regular(path)?,
            Err(e) => return Err(e),
        },
        other => other?,
    };
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

pub fn root() -> io::Result<PathBuf> {
    #[cfg(windows)]
    let dir = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| p.join("Pirogue"));
    #[cfg(unix)]
    let dir = env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| crate::files::home().map(|p| p.join(".local/state")))
        .map(|p| p.join("pirogue"));
    dir.ok_or_else(|| invalid("Local state directory unavailable"))
}
