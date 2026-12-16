//! Native Unix enumeration. Use a directory descriptor for all child stats,
//! without following symlinks. Do not read contents to measure disk usage.
use super::{FileId, Record, Skipped, Stamp};
use crate::files::invalid;
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags, Stat};
#[cfg(target_os = "linux")]
use rustix::fs::{CWD, ResolveFlags};
use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

fn directory(path: &Path) -> io::Result<File> {
    let flags = OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::RDONLY;
    #[cfg(target_os = "macos")]
    let fd = fs::open(path, flags, Mode::empty())?;
    #[cfg(target_os = "linux")]
    let fd = match fs::openat2(CWD, path, flags, Mode::empty(), ResolveFlags::NO_SYMLINKS) {
        Err(rustix::io::Errno::NOSYS) => fs::open(path, flags, Mode::empty()),
        other => other,
    }?;
    Ok(File::from(fd))
}

fn volume_id(s: &Stat) -> u64 {
    #[cfg(target_os = "macos")]
    {
        u64::from(s.st_dev as u32)
    }
    #[cfg(target_os = "linux")]
    {
        s.st_dev
    }
}

pub(super) fn root(path: &Path) -> io::Result<(u64, Stamp)> {
    let s = fs::fstat(directory(path)?)?;
    Ok((volume_id(&s), stamp(&s)))
}

pub(super) fn stamp(stat: &Stat) -> Stamp {
    #[cfg(target_os = "macos")]
    let nanos = stat.st_mtime_nsec;
    #[cfg(target_os = "linux")]
    let nanos = stat.st_mtime_nsec as i64;
    Stamp {
        id: stat.st_ino,
        modified_ns: stat
            .st_mtime
            .saturating_mul(1_000_000_000)
            .saturating_add(nanos),
        logical: stat.st_size.max(0) as u64,
        allocated: (stat.st_blocks as u64).saturating_mul(512),
    }
}

pub(super) fn file_info(file: &File) -> io::Result<(u64, Stamp, u64)> {
    let s = fs::fstat(file)?;
    if FileType::from_raw_mode(s.st_mode) != FileType::RegularFile {
        return Err(invalid("Expected a regular file"));
    }
    #[cfg(target_os = "linux")]
    let links = s.st_nlink;
    #[cfg(target_os = "macos")]
    let links = u64::from(s.st_nlink);
    Ok((volume_id(&s), stamp(&s), links))
}

pub(super) fn enumerate(
    path: &Path,
    volume: u64,
    expected: FileId,
    skipped: &mut Skipped,
    send: &mut impl FnMut(Record) -> bool,
) -> io::Result<()> {
    let file = directory(path)?;
    let me = fs::fstat(&file)?;
    if (volume_id(&me), me.st_ino) != (volume, expected) {
        return Err(invalid("Directory identity changed during scan"));
    }
    #[cfg(target_os = "linux")]
    let stat_flags = AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT;
    #[cfg(target_os = "macos")]
    let stat_flags = AtFlags::SYMLINK_NOFOLLOW;
    for result in Dir::read_from(&file)? {
        let e = result?;
        let name = e.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        let Ok(stat) = fs::statat(&file, name, stat_flags) else {
            skipped.errors += 1;
            continue;
        };
        if volume_id(&stat) != volume {
            skipped.mounts += 1;
            continue;
        }
        let directory = match FileType::from_raw_mode(stat.st_mode) {
            FileType::Directory => true,
            FileType::RegularFile => false,
            FileType::Symlink => {
                skipped.links += 1;
                continue;
            }
            _ => {
                skipped.special += 1;
                continue;
            }
        };
        if !send(Record {
            name: OsStr::from_bytes(name.to_bytes()).into(),
            stamp: stamp(&stat),
            directory,
            may_link: stat.st_nlink > 1,
        }) {
            break;
        }
    }
    Ok(())
}
