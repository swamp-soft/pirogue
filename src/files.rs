//! Shared filesystem boundaries. Names kept as OS strings for every operation.
//! Sanitized labels and lossy conversions must never be used to find a file.
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

pub fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

/// Validate before and after opening. O_NONBLOCK prevents a replaced FIFO
/// from blocking the reader. Limit each caller's read even after this check.
pub fn regular(path: &Path) -> io::Result<File> {
    let before = fs::symlink_metadata(path)?;
    if !before.is_file() || is_link(&before) {
        return Err(invalid("Choose a regular file without links"));
    }
    open_enumerated(path).map(|(file, _)| file)
}

/// Used after symlink_metadata or directory enumeration already reported a
/// regular file. Never trust a previous path lookup in place of handle checks.
pub(crate) fn open_enumerated(path: &Path) -> io::Result<(File, u64)> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0);
    }
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY).bits() as i32);
    }
    let file = opts.open(path)?;
    let after = file.metadata()?;
    if !after.is_file() || is_link(&after) {
        return Err(invalid("The entry changed while opening it"));
    }
    Ok((file, after.len()))
}

pub fn read_limited(reader: impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take((limit as u64).saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(invalid("Preview limit exceeded"));
    }
    Ok(bytes)
}

pub fn directory(path: &Path) -> io::Result<PathBuf> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || is_link(&meta) {
        return Err(invalid(
            "Select a directory, excluding symbolic links and junctions",
        ));
    }
    path.canonicalize()
}

pub fn home() -> Option<PathBuf> {
    std::env::home_dir().filter(|p| p.is_absolute())
}

pub fn serialize_path<S: serde::Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&label(path))
}

pub fn label(path: &Path) -> String {
    let raw = path.to_string_lossy();
    #[cfg(windows)]
    let raw = if let Some(network) = raw.strip_prefix(r"\\?\UNC\") {
        std::borrow::Cow::Owned(format!(r"\\{network}"))
    } else {
        std::borrow::Cow::Borrowed(raw.strip_prefix(r"\\?\").unwrap_or(&raw))
    };
    clean(&raw)
}

pub fn unsafe_char(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' |
        '\u{2060}'..='\u{206f}' | '\u{feff}')
}

pub fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if unsafe_char(c) { '\u{fffd}' } else { c })
        .collect()
}

pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 7] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024. && unit + 1 < UNITS.len() {
        unit += 1;
        value /= 1024.;
    }
    format!("{value:.1} {}", UNITS[unit])
}

pub fn epoch(t: SystemTime) -> Option<i64> {
    i64::try_from(t.duration_since(UNIX_EPOCH).ok()?.as_secs()).ok()
}

pub fn date(timestamp: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp(timestamp)
        .ok()
        .map(|t| t.date().to_string())
        .unwrap_or_else(|| "—".into())
}

/// Common local entry points. Do not spin up removable drives or access
/// mapped network paths simply to render a sidebar.
pub fn roots() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(path) = home() {
        out.push(path);
    }
    #[cfg(windows)]
    {
        use windows::{
            Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives},
            core::HSTRING,
        };
        // SAFETY: no arguments or ownership transfer.
        let drives = unsafe { GetLogicalDrives() };
        for i in 0..26 {
            if drives & (1 << i) == 0 {
                continue;
            }
            let root = format!("{}:\\", char::from(b'A' + i));
            // SAFETY: the UTF-16 root is NUL-terminated for this call.
            if unsafe { GetDriveTypeW(&HSTRING::from(root.as_str())) } == 3 {
                out.push(root.into());
            }
        }
    }
    #[cfg(target_os = "linux")]
    out.push(PathBuf::from("/"));
    out
}

pub fn capacity(dir: &Path) -> Option<(u64, u64)> {
    #[cfg(windows)]
    {
        use windows::{Win32::Storage::FileSystem::GetDiskFreeSpaceExW, core::HSTRING};
        let path = HSTRING::from(dir.as_os_str());
        let (mut available, mut total) = (0, 0);
        // SAFETY: both outputs are live independent u64s and path is a
        // NUL-terminated UTF-16 string valid for this synchronous call.
        unsafe { GetDiskFreeSpaceExW(&path, Some(&mut available), Some(&mut total), None) }.ok()?;
        Some((available, total))
    }
    #[cfg(target_os = "linux")]
    {
        let stats = rustix::fs::statvfs(dir).ok()?;
        Some((
            stats.f_bavail.saturating_mul(stats.f_frsize),
            stats.f_blocks.saturating_mul(stats.f_frsize),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn labels_are_single_line_and_never_drive_operations() {
        assert_eq!(clean("\x1b[31m\r\n\u{202e}abc"), "�[31m���abc");
        assert_eq!(bytes(1024), "1.0 KiB");
        assert_eq!(bytes(u64::MAX), "16.0 EiB");
        assert_eq!(date(0), "1970-01-01");
    }

    #[test]
    fn readers_enforce_input_limits() {
        assert!(read_limited(&b"abc"[..], 2).is_err());
        assert_eq!(read_limited(&b"abc"[..], 3).unwrap(), b"abc");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_links_and_pipes() {
        let tmp = tempfile::tempdir().unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(tmp.path(), &link).unwrap();
        assert!(directory(&link).is_err());
        let fifo = tmp.path().join("pipe");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &fifo,
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::RWXU,
            0,
        )
        .unwrap();
        assert!(regular(&fifo).is_err());
    }
}
