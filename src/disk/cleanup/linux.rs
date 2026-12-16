//! Freedesktop home Trash. Only same-filesystem, no-overwrite renames.
//! No cross-device copying or unlinking of the source on failure.
use super::Item;
use crate::files::{home, invalid};
use rustix::fs::{self, AtFlags, CWD, Mode, OFlags, RenameFlags, ResolveFlags};
use rustix::io::Errno;
use std::fs::{DirBuilder, File};
use std::io::{self, Write};
use std::os::unix::{
    ffi::OsStrExt,
    fs::{DirBuilderExt, MetadataExt},
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use time::{OffsetDateTime, macros::format_description};

fn data_home() -> io::Result<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home().map(|h| h.join(".local/share")))
        .ok_or_else(|| invalid("No home Trash directory"))
}

pub(super) fn protected(path: &Path) -> bool {
    [
        "/dev", "/sys", "/proc", "/etc", "/usr", "/bin", "/sbin", "/lib", "/boot", "/var/lib",
        "/run",
    ]
    .iter()
    .any(|s| path.starts_with(s))
        || data_home().is_ok_and(|p| path.starts_with(p.join("Trash")))
        || path
            .components()
            .any(|c| c.as_os_str().as_bytes().starts_with(b".Trash-"))
}

pub(super) fn eligible(_path: &Path, file: &File) -> io::Result<()> {
    if file.metadata()?.uid() != rustix::process::getuid().as_raw() {
        return Err(invalid("Only files owned by this user are eligible"));
    }
    Ok(())
}

fn dir(path: &Path) -> io::Result<File> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW;
    Ok(File::from(fs::openat2(
        CWD,
        path,
        flags,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?))
}

fn private(parent: &File, name: &str) -> io::Result<File> {
    match fs::mkdirat(parent, name, Mode::RWXU) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(e) => return Err(e.into()),
    }
    let file = File::from(fs::openat(
        parent,
        name,
        OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::RDONLY,
        Mode::empty(),
    )?);
    let meta = file.metadata()?;
    if meta.uid() != rustix::process::getuid().as_raw() || meta.mode() & 0o077 != 0 {
        return Err(invalid(
            "Trash directory must be private and owned by this user",
        ));
    }
    Ok(file)
}

fn escaped(path: &Path) -> String {
    let mut text = String::new();
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            text.push(byte as char);
        } else {
            use std::fmt::Write;
            let _ = write!(text, "%{byte:02X}");
        }
    }
    text
}

pub(super) fn recycle(item: &Item, file: &File) -> io::Result<()> {
    move_to(item, file, &data_home()?)
}

fn move_to(item: &Item, file: &File, base: &Path) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let src = dir(item
        .path
        .parent()
        .ok_or_else(|| invalid("Missing source directory"))?)?;
    let name = item
        .path
        .file_name()
        .ok_or_else(|| invalid("Missing filename"))?;
    DirBuilder::new().mode(0o700).recursive(true).create(base)?;
    let data = dir(base)?;
    if data.metadata()?.dev() != file.metadata()?.dev() {
        return Err(invalid(
            "File is on another filesystem. Use its native trash.",
        ));
    }
    let trash = private(&data, "Trash")?;
    let files = private(&trash, "files")?;
    let info = private(&trash, "info")?;
    let now = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
    let date = now
        .format(format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second]"
        ))
        .map_err(io::Error::other)?;
    let original = name
        .to_str()
        .ok_or_else(|| invalid("Filename needs manual review"))?;
    let short = original
        .get(..original.floor_char_boundary(160))
        .unwrap_or("item");
    let target = format!(
        "piro-{}-{}-{short}",
        now.unix_timestamp_nanos(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let meta = format!("{target}.trashinfo");
    let mut record = File::from(fs::openat(
        &info,
        meta.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::RUSR | Mode::WUSR,
    )?);
    let moved = (|| -> io::Result<()> {
        writeln!(
            record,
            "[Trash Info]\nPath={}\nDeletionDate={date}",
            escaped(&item.path)
        )?;
        record.sync_all()?;
        let current = fs::statat(&src, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if current.st_dev != item.volume
            || current.st_ino != item.stamp.id
            || current.st_nlink != 1
            || !item.stamp.same_file(super::super::native::stamp(&current))
        {
            return Err(invalid("File changed after verification"));
        }
        fs::renameat_with(&src, name, &files, target.as_str(), RenameFlags::NOREPLACE)?;
        Ok(())
    })();
    if let Err(e) = moved {
        // Remove only the new metadata entry we just created, never the source.
        let _ = fs::unlinkat(&info, meta.as_str(), AtFlags::empty());
        return Err(e);
    }
    let dest = fs::statat(&files, target.as_str(), AtFlags::SYMLINK_NOFOLLOW)?;
    if (dest.st_dev, dest.st_ino) != (item.volume, item.stamp.id) {
        if fs::renameat_with(&files, target.as_str(), &src, name, RenameFlags::NOREPLACE).is_ok() {
            let _ = fs::unlinkat(&info, meta.as_str(), AtFlags::empty());
        }
        return Err(invalid("The file changed while moving. Check Trash."));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        disk::{Metric, Options, scan},
        job::Control,
    };

    #[test]
    fn restores_a_disposable_file_from_an_isolated_private_trash() {
        let tmp = tempfile::tempdir().unwrap();
        let fixture = tmp.path().join("spaces + %.txt");
        std::fs::write(&fixture, "fixture").unwrap();
        let ctl = Control::default();
        let tree = scan(tmp.path(), Options::default(), &ctl).unwrap();
        let plan = tree.plan(&tree.largest(Metric::Logical, 1), &ctl).unwrap();
        let item = &plan.items()[0];
        let base = tmp.path().join("isolated");
        move_to(item, &item.verify().unwrap(), &base).unwrap();
        let path = std::fs::read_dir(base.join("Trash/files"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(std::fs::read(&path).unwrap(), b"fixture");
        let info = base.join(format!(
            "Trash/info/{}.trashinfo",
            path.file_name().unwrap().to_str().unwrap()
        ));
        let data = std::fs::read_to_string(info).unwrap();
        assert!(data.contains("/spaces%20%2B%20%25.txt\nDeletionDate="));
        std::fs::rename(path, &fixture).unwrap();
        assert!(item.verify().is_ok());
    }
}
