//! Cleanup in the browser demo goes through the same review and confirmation, then forgets the
//! file in the demo's memory. Reloading the page brings it back.
use super::Item;
use crate::fs::{self, File};
use std::io;
use std::path::Path;

pub(super) fn protected(_path: &Path) -> bool {
    false
}

pub(super) fn eligible(_path: &Path, _file: &File) -> io::Result<()> {
    Ok(())
}

pub(super) fn recycle(item: &Item, _file: &File) -> io::Result<()> {
    fs::forget(&item.path)
}
