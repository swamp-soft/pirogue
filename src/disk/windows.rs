//! Ask the filesystem for a batch of directory records, including logical
//! and allocated size and the full file ID. No drive handle or elevation.
use super::{FileId, Record, Skipped, Stamp};
use crate::files::{invalid, is_link};
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io;
use std::mem::offset_of;
use std::os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle};
use std::path::Path;
use windows::Win32::Foundation::{ERROR_NO_MORE_FILES, HANDLE};
use windows::Win32::Storage::FileSystem::*;

fn handle(file: &File) -> HANDLE {
    HANDLE(file.as_raw_handle())
}

fn open(path: &Path, directory: bool) -> io::Result<File> {
    let access = FILE_READ_ATTRIBUTES.0 | if directory { FILE_LIST_DIRECTORY.0 } else { 0 };
    let f = OpenOptions::new()
        .access_mode(access)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    let m = f.metadata()?;
    if is_link(&m) || directory != m.is_dir() {
        return Err(invalid("Unexpected file type or reparse point"));
    }
    Ok(f)
}

fn info(file: &File) -> io::Result<(u64, FileId)> {
    let mut id = FILE_ID_INFO::default();
    // SAFETY: FileIdInfo writes exactly FILE_ID_INFO to aligned, live storage.
    unsafe {
        GetFileInformationByHandleEx(
            handle(file),
            FileIdInfo,
            (&raw mut id).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )?;
    }
    if id.FileId.Identifier == [0; 16] {
        return Err(invalid("Filesystem did not supply a stable file ID"));
    }
    Ok((id.VolumeSerialNumber, id.FileId.Identifier))
}

fn modified(time: i64) -> i64 {
    time.saturating_sub(116_444_736_000_000_000)
        .saturating_mul(100)
}

pub(super) fn root(path: &Path) -> io::Result<(u64, Stamp)> {
    use std::os::windows::fs::MetadataExt;
    let file = open(path, true)?;
    let (volume, id) = info(&file)?;
    Ok((
        volume,
        Stamp {
            id,
            modified_ns: modified(file.metadata()?.last_write_time() as i64),
            ..Stamp::default()
        },
    ))
}

pub(super) fn file_info(file: &File) -> io::Result<(u64, Stamp, u64)> {
    let (volume, id) = info(file)?;
    let mut basic = FILE_BASIC_INFO::default();
    let mut stat = FILE_STANDARD_INFO::default();
    // SAFETY: Both output structs match their information classes and live
    // for the entire synchronous call. The borrowed file owns this handle.
    unsafe {
        GetFileInformationByHandleEx(
            handle(file),
            FileBasicInfo,
            (&raw mut basic).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )?;
        GetFileInformationByHandleEx(
            handle(file),
            FileStandardInfo,
            (&raw mut stat).cast(),
            size_of::<FILE_STANDARD_INFO>() as u32,
        )?;
    }
    if stat.Directory != 0
        || stat.DeletePending != 0
        || basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
    {
        return Err(invalid("Expected a stable regular file"));
    }
    Ok((
        volume,
        Stamp {
            id,
            modified_ns: modified(basic.LastWriteTime),
            logical: stat.EndOfFile.max(0) as u64,
            allocated: stat.AllocationSize.max(0) as u64,
        },
        u64::from(stat.NumberOfLinks),
    ))
}

const HEADER: usize = offset_of!(FILE_ID_EXTD_DIR_INFO, FileName);
const _: () = assert!(HEADER == 88);

fn bad() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid directory record")
}

/// The API does not report a byte count. Use zeroed storage, a validated byte
/// range per record and checked offsets. Never cast a variable tail to a struct.
fn decode(
    mut buf: &[u8],
    skipped: &mut Skipped,
    send: &mut impl FnMut(Record) -> bool,
) -> io::Result<bool> {
    loop {
        if buf.len() < HEADER {
            return Err(bad());
        }
        let word = |at| u32::from_le_bytes(buf[at..at + 4].try_into().unwrap());
        let quad = |at| i64::from_le_bytes(buf[at..at + 8].try_into().unwrap());
        let next = word(0) as usize;
        let len = word(offset_of!(FILE_ID_EXTD_DIR_INFO, FileNameLength)) as usize;
        let attributes = word(offset_of!(FILE_ID_EXTD_DIR_INFO, FileAttributes));
        let n = if next == 0 { buf.len() } else { next };
        if (next != 0 && (!next.is_multiple_of(8) || next >= buf.len()))
            || n < HEADER
            || len == 0
            || !len.is_multiple_of(2)
            || len > n - HEADER
            || len > 65534
        {
            return Err(bad());
        }
        let name = &buf[HEADER..HEADER + len];
        if name != b".\0" && name != b".\0.\0" {
            if attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
                skipped.links += 1;
            } else {
                let start = offset_of!(FILE_ID_EXTD_DIR_INFO, FileId);
                let id: FileId = buf[start..start + 16].try_into().unwrap();
                if id == [0; 16] {
                    return Err(bad());
                }
                let mut text = Vec::with_capacity(len / 2);
                for &pair in name.as_chunks::<2>().0 {
                    let ch = u16::from_le_bytes(pair);
                    // A single filename component, never a relative path or stream.
                    if matches!(ch, 0 | 47 | 58 | 92) {
                        return Err(bad());
                    }
                    text.push(ch);
                }
                let logical = quad(offset_of!(FILE_ID_EXTD_DIR_INFO, EndOfFile));
                let allocated = quad(offset_of!(FILE_ID_EXTD_DIR_INFO, AllocationSize));
                let directory = attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
                if !directory && (logical < 0 || allocated < 0) {
                    return Err(bad());
                }
                let stamp = Stamp {
                    id,
                    modified_ns: modified(quad(offset_of!(FILE_ID_EXTD_DIR_INFO, LastWriteTime))),
                    logical: logical.max(0) as u64,
                    allocated: allocated.max(0) as u64,
                };
                if !send(Record {
                    name: OsString::from_wide(&text),
                    stamp,
                    directory,
                    may_link: true,
                }) {
                    return Ok(false);
                }
            }
        }
        if next == 0 {
            return Ok(true);
        }
        buf = &buf[next..];
    }
}

pub(super) fn enumerate(
    path: &Path,
    volume: u64,
    expected: FileId,
    skipped: &mut Skipped,
    send: &mut impl FnMut(Record) -> bool,
) -> io::Result<()> {
    let file = open(path, true)?;
    if info(&file)? != (volume, expected) {
        return Err(invalid("Directory identity changed during scan"));
    }
    let mut class = FileIdExtdDirectoryRestartInfo;
    let mut words = vec![0u64; 8192];
    let bytes = std::mem::size_of_val(words.as_slice());
    loop {
        words.fill(0);
        // SAFETY: an 8-byte aligned, initialized 64 KiB buffer outlives this
        // synchronous call. The handle belongs to the checked directory.
        let result = unsafe {
            GetFileInformationByHandleEx(
                handle(&file),
                class,
                words.as_mut_ptr().cast(),
                bytes as u32,
            )
        };
        match result {
            Ok(()) => {}
            Err(err) if err.code() == ERROR_NO_MORE_FILES.to_hresult() => break,
            Err(err) => return Err(err.into()),
        }
        class = FileIdExtdDirectoryInfo;
        // SAFETY: all bytes are initialized. The immutable byte view covers
        // exactly this allocation and does not outlive the next mutation.
        let buf = unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), bytes) };
        if !decode(buf, skipped, send)? {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hostile_directory_records_fail_without_unaligned_reads() {
        let mut bytes = [0u8; 96];
        let decode_one = |b: &[u8]| decode(b, &mut Skipped::default(), &mut |_| true);
        for n in 0..=bytes.len() {
            assert!(decode_one(&bytes[..n]).is_err());
        }
        bytes[offset_of!(FILE_ID_EXTD_DIR_INFO, FileId)] = 1;
        bytes[offset_of!(FILE_ID_EXTD_DIR_INFO, FileNameLength)] = 2;
        bytes[HEADER] = b'x';
        assert!(decode_one(&bytes).is_ok());
        bytes[HEADER] = b'\\';
        assert!(decode_one(&bytes).is_err());
        bytes[HEADER] = b'x';
        for next in [1u32, 8, 88, 95, 96, u32::MAX] {
            bytes[..4].copy_from_slice(&next.to_le_bytes());
            assert!(decode_one(&bytes).is_err());
        }
    }
}
