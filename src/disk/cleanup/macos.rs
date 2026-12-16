//! Finder Trash only. No shell, no cross-device copy and no unlink fallback.
use super::Item;
use crate::files::invalid;
use objc2_foundation::{NSFileManager, NSURL};
use std::{fs::File, io, os::unix::fs::MetadataExt, path::Path};

pub(super) fn protected(path: &Path) -> bool {
    [
        "/System",
        "/Library",
        "/Applications",
        "/usr",
        "/bin",
        "/sbin",
        "/dev",
        "/etc",
        "/private/etc",
        "/private/var/db",
    ]
    .iter()
    .any(|base| path.starts_with(base))
        || path.components().any(|p| {
            let p = p.as_os_str().to_string_lossy();
            p.eq_ignore_ascii_case(".Trashes") || p.to_ascii_lowercase().ends_with(".app")
        })
}

pub(super) fn eligible(_path: &Path, file: &File) -> io::Result<()> {
    if file.metadata()?.uid() != rustix::process::getuid().as_raw() {
        return Err(invalid("Only files owned by this user are eligible"));
    }
    Ok(())
}

pub(super) fn recycle(item: &Item, file: &File) -> io::Result<()> {
    objc2::rc::autoreleasepool(|_| {
        let url = NSURL::from_file_path(&item.path)
            .ok_or_else(|| invalid("Invalid file URL for Trash"))?;
        let manager = NSFileManager::defaultManager();
        let expected = file.metadata()?;
        let now = std::fs::symlink_metadata(&item.path)?;
        if !now.is_file()
            || now.nlink() != 1
            || (now.dev(), now.ino()) != (expected.dev(), expected.ino())
        {
            return Err(invalid("File changed during review"));
        }
        manager
            .trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|_| {
                io::Error::other(
                    "Finder Trash unavailable. Check file access and the volume’s Trash.",
                )
            })
    })
}
