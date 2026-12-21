//! Shared filesystem boundaries. Names kept as OS strings for every operation.
//! Sanitized labels and lossy conversions must never be used to find a file.
use crate::clock::{SystemTime, UNIX_EPOCH};
use crate::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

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
    #[cfg(unix)]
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

/// Move a finished temporary file over `target` in one step. Readers see the
/// old contents or the new ones, and a reader that already has the old file
/// open keeps it. The caller writes the file first, and syncs it too when the
/// contents must survive a power loss.
///
/// `NamedTempFile::persist` calls MoveFileExW on Windows, which refuses to
/// replace a file that another handle has open, even one opened with
/// FILE_SHARE_DELETE as the standard library and `regular` do. In that case
/// `std::fs::rename` retries with POSIX semantics, which replace an open file
/// on Windows 10 1607 or later where the volume supports them, as NTFS does.
/// On other volumes, such as FAT, replacing an open file still fails.
#[cfg(not(target_arch = "wasm32"))]
pub fn replace(tmp: tempfile::NamedTempFile, target: &Path) -> io::Result<()> {
    // Close our handle and clear FILE_ATTRIBUTE_TEMPORARY, as persist does.
    let kept = tmp.into_temp_path().keep().map_err(|e| e.error)?;
    std::fs::rename(&kept, target).inspect_err(|_| {
        // Nothing else knows this random name. Leave the target as it was.
        let _ = std::fs::remove_file(&kept);
    })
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
    fs::canonicalize(path)
}

pub fn home() -> Option<PathBuf> {
    #[cfg(target_arch = "wasm32")]
    return Some(PathBuf::from(crate::web::HOME));
    #[cfg(not(target_arch = "wasm32"))]
    std::env::home_dir().filter(|p| p.is_absolute())
}

/// The working folder that relative paths in a command start from.
pub fn here() -> io::Result<PathBuf> {
    #[cfg(target_arch = "wasm32")]
    return fs::current_dir();
    #[cfg(not(target_arch = "wasm32"))]
    std::env::current_dir()
}

/// `Path::is_absolute` knows no absolute paths in a browser, where the demo's all start at `/`.
pub fn absolute(path: &Path) -> bool {
    if cfg!(target_arch = "wasm32") {
        path.has_root()
    } else {
        path.is_absolute()
    }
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

/// Text may contain Persian non-joiners and emoji joiners. Paths used in
/// reviews and launch decisions still use the stricter unsafe_char check.
pub fn unsafe_text_char(c: char) -> bool {
    !matches!(c, '\u{200c}' | '\u{200d}') && unsafe_char(c)
}

pub fn clean_text(s: &str) -> String {
    s.chars()
        .map(|c| if unsafe_text_char(c) { '\u{fffd}' } else { c })
        .collect()
}

pub fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if unsafe_char(c) { '\u{fffd}' } else { c })
        .collect()
}

/// Format a human-facing count. Machine-readable fields stay numeric.
pub fn counted<N: std::fmt::Display + From<u8> + PartialEq>(n: N, one: &str, many: &str) -> String {
    let unit = if n == N::from(1) { one } else { many };
    format!("{n} {unit}")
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
    let Ok(utc) = time::OffsetDateTime::from_unix_timestamp(timestamp) else {
        return "—".into();
    };
    // Look up the offset at the event, including historic daylight saving
    // rules. Do not apply today's offset to older files.
    local_day(utc, time::UtcOffset::local_offset_at(utc).ok())
}

fn local_day(utc: time::OffsetDateTime, offset: Option<time::UtcOffset>) -> String {
    match offset.and_then(|offset| utc.checked_to_offset(offset)) {
        Some(local) => local.date().to_string(),
        None => format!("{} UTC", utc.date()),
    }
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
    #[cfg(not(windows))]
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
    #[cfg(unix)]
    {
        let stats = rustix::fs::statvfs(dir).ok()?;
        Some((
            stats.f_bavail.saturating_mul(stats.f_frsize),
            stats.f_blocks.saturating_mul(stats.f_frsize),
        ))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = dir;
        Some((212 << 30, 512 << 30))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn labels_are_single_line_and_never_drive_operations() {
        assert_eq!(clean("\x1b[31m\r\n\u{202e}abc"), "�[31m���abc");
        assert_eq!(counted(0usize, "match", "matches"), "0 matches");
        assert_eq!(counted(1u64, "match", "matches"), "1 match");
        assert_eq!(counted(2u32, "match", "matches"), "2 matches");
        assert_eq!(bytes(1024), "1.0 KiB");
        assert_eq!(bytes(u64::MAX), "16.0 EiB");
    }

    #[test]
    fn local_dates_cross_day_boundaries_and_label_the_utc_fallback() {
        use time::macros::{datetime, offset};
        let instant = datetime!(2026-12-16 06:50 UTC);
        assert_eq!(local_day(instant, Some(offset!(-8))), "2026-12-15");
        assert_eq!(local_day(instant, Some(offset!(+5:30))), "2026-12-16");
        assert_eq!(local_day(instant, None), "2026-12-16 UTC");
        assert_eq!(date(i64::MAX), "—");
    }

    #[test]
    fn readers_enforce_input_limits() {
        assert!(read_limited(&b"abc"[..], 2).is_err());
        assert_eq!(read_limited(&b"abc"[..], 3).unwrap(), b"abc");
    }

    #[test]
    fn replacing_a_file_that_a_reader_holds_open() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("state");
        fs::write(&target, "old").unwrap();
        // Another window that polls the file opens it like this. Windows checks
        // sharing by handle, so a second handle here is refused or allowed as
        // that window's would be. This needs a temporary folder on NTFS or ReFS.
        let mut reader = regular(&target).unwrap();
        let mut tmp = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        tmp.write_all(b"new").unwrap();
        replace(tmp, &target).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
        let mut seen = String::new();
        reader.read_to_string(&mut seen).unwrap();
        assert_eq!(seen, "old");
        drop(reader);

        // A refused replacement removes its temporary file.
        let folder = dir.path().join("folder");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("inside"), "").unwrap();
        let tmp = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        assert!(replace(tmp, &folder).is_err());
        let mut names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["folder", "state"]);
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_links_and_pipes() {
        let tmp = tempfile::tempdir().unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(tmp.path(), &link).unwrap();
        assert!(directory(&link).is_err());
        let fifo = tmp.path().join("pipe");
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::ffi::OsStrExt;
            let name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
            // SAFETY: NUL-terminated path in our disposable directory stays live for mkfifo.
            assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        }
        #[cfg(target_os = "linux")]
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
