//! The browser demo's enumeration, over files that exist only in memory.
use super::{FileId, Record, Skipped, Stamp};
use crate::files::{epoch, invalid};
use crate::fs::{self, File, Metadata};
use std::io;
use std::path::Path;

const VOLUME: u64 = 1;

fn stamp(meta: &Metadata) -> io::Result<Stamp> {
    Ok(Stamp {
        id: meta.id(),
        modified_ns: epoch(meta.modified()?)
            .unwrap_or(0)
            .saturating_mul(1_000_000_000),
        logical: meta.len(),
        allocated: meta.allocated(),
    })
}

pub(super) fn root(path: &Path) -> io::Result<(u64, Stamp)> {
    Ok((VOLUME, stamp(&fs::metadata(path)?)?))
}

pub(super) fn file_info(file: &File) -> io::Result<(u64, Stamp, u64)> {
    Ok((VOLUME, stamp(&file.metadata()?)?, 1))
}

pub(super) fn enumerate(
    path: &Path,
    _volume: u64,
    expected: FileId,
    _skipped: &mut Skipped,
    send: &mut impl FnMut(Record) -> bool,
) -> io::Result<()> {
    if fs::metadata(path)?.id() != expected {
        return Err(invalid("Directory identity changed during scan"));
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        let record = Record {
            name: entry.file_name(),
            stamp: stamp(&meta)?,
            directory: meta.is_dir(),
            may_link: false,
        };
        if !send(record) {
            break;
        }
    }
    Ok(())
}
