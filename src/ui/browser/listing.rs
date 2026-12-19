//! One directory, never a recursive scan. Moving between folders discards
//! previous work, and expensive sorting never runs in the paint callback.
use pirogue::{
    files::{clean, directory, epoch, is_link},
    fs,
    job::Control,
};
use std::{cmp::Ordering, ffi::OsString, io, path::Path};

const LIMIT: usize = 200_000;
#[derive(Default)]
pub(super) struct Folder {
    pub entries: Vec<Entry>,
    pub errors: usize,
    pub limited: bool,
}
pub(super) struct Entry {
    pub raw: OsString,
    pub name: String,
    lower: String,
    pub kind: Kind,
    pub bytes: u64,
    pub modified: Option<i64>,
    hidden: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Folder,
    File,
    Link,
    Other,
}
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Sort {
    #[default]
    Name,
    Modified,
    Size,
}
#[derive(Default, Clone)]
pub(super) struct Filter {
    pub text: String,
    pub sort: Sort,
    pub reverse: bool,
    pub hidden: bool,
}

impl Folder {
    pub fn read(dir: &Path, ctl: &Control) -> io::Result<Self> {
        let mut folder = Self::default();
        for item in fs::read_dir(directory(dir)?)? {
            ctl.check()?;
            if folder.entries.len() == LIMIT {
                folder.limited = true;
                break;
            }
            let Ok(item) = item else {
                folder.errors += 1;
                continue;
            };
            let Ok(meta) = item.metadata() else {
                folder.errors += 1;
                continue;
            };
            let kind = if is_link(&meta) {
                Kind::Link
            } else if meta.is_dir() {
                Kind::Folder
            } else if meta.is_file() {
                Kind::File
            } else {
                Kind::Other
            };
            let raw = item.file_name();
            let name = clean(&raw.to_string_lossy());
            let hidden = name.starts_with('.');
            #[cfg(windows)]
            let hidden =
                hidden || std::os::windows::fs::MetadataExt::file_attributes(&meta) & 6 != 0;
            let bytes = if kind == Kind::File { meta.len() } else { 0 };
            folder.entries.push(Entry {
                raw,
                kind,
                lower: name.to_lowercase(),
                name,
                modified: meta.modified().ok().and_then(epoch),
                bytes,
                hidden,
            });
            ctl.add(1, bytes);
        }
        Ok(folder)
    }
    pub fn rows(&self, f: &Filter, ctl: &Control) -> io::Result<Vec<usize>> {
        let text = f.text.to_lowercase();
        let mut rows = Vec::new();
        for (i, e) in self.entries.iter().enumerate() {
            ctl.check()?;
            if (f.hidden || !e.hidden) && e.lower.contains(&text) {
                rows.push(i)
            }
        }
        rows.sort_unstable_by(|&i, &j| {
            let a = &self.entries[i];
            let b = &self.entries[j];
            let group = (a.kind != Kind::Folder).cmp(&(b.kind != Kind::Folder));
            if group != Ordering::Equal {
                return group;
            }
            let cmp = match f.sort {
                Sort::Name => a.lower.cmp(&b.lower),
                Sort::Modified => a.modified.cmp(&b.modified),
                Sort::Size => a.bytes.cmp(&b.bytes),
            };
            let cmp = if f.reverse { cmp.reverse() } else { cmp };
            cmp.then_with(|| a.lower.cmp(&b.lower))
                .then_with(|| a.raw.cmp(&b.raw))
        });
        ctl.check()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_this_folder_case_filter_and_hidden() {
        let tmp = tempfile::tempdir().unwrap();
        for name in [".secret", "blue.txt", "Green.txt"] {
            fs::write(tmp.path().join(name), name).unwrap();
        }
        fs::create_dir(tmp.path().join("Z")).unwrap();
        fs::write(tmp.path().join("Z/hidden"), "x").unwrap();
        let c = Control::default();
        let folder = Folder::read(tmp.path(), &c).unwrap();
        assert_eq!(folder.entries.len(), 4);
        let mut f = Filter::default();
        let rows = folder.rows(&f, &c).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(folder.entries[rows[0]].kind, Kind::Folder);
        f.text = "TXT".into();
        f.sort = Sort::Size;
        f.reverse = true;
        let rows = folder.rows(&f, &c).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(folder.entries[rows[0]].name, "Green.txt");
        f.text.clear();
        f.hidden = true;
        assert_eq!(folder.rows(&f, &c).unwrap().len(), 4);
    }
}
