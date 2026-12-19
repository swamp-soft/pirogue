//! Build a display index without sorting the scan or formatting full paths on
//! every frame. Nodes retain their original IDs across metrics and filters.
use pirogue::clock::SystemTime;
use pirogue::{
    disk::{Id, Kind, Metric, ROOT, Scan, cleanup::MAX_FILES, duplicates::Duplicates},
    files::{clean, epoch},
    job::Control,
};
use std::{
    collections::{BTreeSet, HashMap},
    ffi::OsString,
    io,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(super) enum Mode {
    #[default]
    Map,
    Largest,
    Types,
    Duplicates,
    Old,
    Selection,
}
impl Mode {
    pub fn title(self) -> &'static str {
        match self {
            Self::Map => "Treemap",
            Self::Largest => "Largest",
            Self::Types => "Types",
            Self::Duplicates => "Duplicates",
            Self::Old => "Old files",
            Self::Selection => "Selection",
        }
    }
}

#[derive(Clone)]
pub(super) struct Filter {
    pub dir: Id,
    pub metric: Metric,
    pub mode: Mode,
    pub query: String,
    pub days: u32,
    pub extension: Option<OsString>,
}
impl Default for Filter {
    fn default() -> Self {
        Self {
            dir: ROOT,
            metric: Metric::Allocated,
            mode: Mode::Map,
            query: String::new(),
            days: 14,
            extension: None,
        }
    }
}

pub(super) struct FileType {
    pub extension: OsString,
    pub size: u64,
    pub count: u64,
}
impl FileType {
    pub fn name(&self) -> String {
        if self.extension.is_empty() {
            "No extension".into()
        } else {
            format!(".{}", clean(&self.extension.to_string_lossy()))
        }
    }
}

#[derive(Default)]
pub(super) struct Rows {
    pub ids: Vec<Id>,
    pub types: Vec<FileType>,
    pub dupe_rows: Vec<(usize, Id)>,
    pub total: u64,
    pub matches: usize,
    pub omitted: usize,
}

fn extension(scan: &Scan, id: Id) -> OsString {
    let mut ext = scan
        .node(id)
        .name()
        .extension()
        .unwrap_or_default()
        .to_owned();
    ext.make_ascii_lowercase();
    ext
}

const MAX_SHOWN: usize = 100_000;
impl Filter {
    pub fn list(
        &self,
        scan: &Scan,
        picked: &BTreeSet<Id>,
        dupes: Option<&Duplicates>,
        ctl: &Control,
    ) -> io::Result<Rows> {
        let mut rows = Rows::default();
        let words = self.query.to_lowercase();
        let matches = |id| {
            words.is_empty() || {
                let name = scan
                    .node(id)
                    .name()
                    .as_os_str()
                    .to_string_lossy()
                    .to_lowercase();
                words.split_whitespace().all(|q| name.contains(q))
            }
        };
        let mut push = |id| {
            if matches(id) {
                rows.ids.push(id);
                rows.total = rows.total.saturating_add(scan.node(id).bytes(self.metric));
            }
        };
        match self.mode {
            Mode::Selection => {
                for &id in picked {
                    push(id);
                }
            }
            Mode::Map => {
                for id in scan.children(self.dir) {
                    ctl.check()?;
                    push(id);
                }
            }
            Mode::Types => {
                let mut map: HashMap<OsString, (u64, u64)> = HashMap::new();
                for (id, node) in scan.iter() {
                    ctl.check()?;
                    if node.kind != Kind::File || !matches(id) {
                        continue;
                    }
                    let ext = extension(scan, id);
                    let (count, n) = map.entry(ext).or_default();
                    *count += 1;
                    *n = n.saturating_add(node.bytes(self.metric));
                    rows.total = rows.total.saturating_add(node.bytes(self.metric));
                }
                rows.types = map
                    .into_iter()
                    .map(|(extension, (count, size))| FileType {
                        extension,
                        size,
                        count,
                    })
                    .collect();
                rows.matches = rows.types.len();
                rows.types.sort_unstable_by(|a, b| {
                    b.size
                        .cmp(&a.size)
                        .then_with(|| a.extension.cmp(&b.extension))
                });
                return Ok(rows);
            }
            Mode::Duplicates => {
                if let Some(dupes) = dupes {
                    for (idx, group) in dupes.groups.iter().enumerate() {
                        ctl.check()?;
                        // A cleanup can remove copies from this scan after the comparison.
                        let files: Vec<Id> = group
                            .files
                            .iter()
                            .copied()
                            .filter(|&id| scan.node(id).kind == Kind::File)
                            .collect();
                        if files.len() < 2 || !files.iter().any(|&id| matches(id)) {
                            continue;
                        }
                        rows.matches += 1;
                        rows.total = rows.total.saturating_add(
                            group
                                .size
                                .saturating_mul(files.len().saturating_sub(1) as u64),
                        );
                        let room = MAX_SHOWN.saturating_sub(rows.dupe_rows.len());
                        rows.dupe_rows
                            .extend(files.iter().take(room).map(|&id| (idx, id)));
                        rows.omitted += files.len().saturating_sub(room);
                    }
                }
                return Ok(rows);
            }
            Mode::Largest | Mode::Old => {
                let cutoff = epoch(SystemTime::now())
                    .unwrap_or(0)
                    .saturating_sub(i64::from(self.days) * 86400);
                for (id, node) in scan.iter() {
                    ctl.check()?;
                    if node.kind != Kind::File {
                        continue;
                    }
                    if self.mode == Mode::Old && (node.modified() <= 0 || node.modified() >= cutoff)
                    {
                        continue;
                    }
                    if self.extension.as_ref().is_some_and(|ext| {
                        !node
                            .name()
                            .extension()
                            .unwrap_or_default()
                            .eq_ignore_ascii_case(ext)
                    }) {
                        continue;
                    }
                    push(id);
                }
            }
        }
        rows.matches = rows.ids.len();
        let limit = if self.mode == Mode::Old {
            MAX_FILES
        } else {
            MAX_SHOWN
        };
        scan.rank(&mut rows.ids, self.metric, limit);
        rows.omitted = rows.matches - rows.ids.len();
        ctl.check()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pirogue::disk::{Options, scan};
    #[test]
    fn typed_views_never_lose_ids_or_double_count() {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in [
            ("part.Rs", "keep"),
            ("part.txt", "123456"),
            ("plain", "zz"),
            ("unit.rs", "abc"),
        ] {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        let ctl = Control::default();
        let scan = scan(dir.path(), Options::default(), &ctl).unwrap();
        let mut filter = Filter {
            metric: Metric::Logical,
            mode: Mode::Types,
            ..Default::default()
        };
        let pick = BTreeSet::new();
        let types = filter.list(&scan, &pick, None, &ctl).unwrap();
        assert_eq!(types.types.len(), 3);
        assert_eq!(types.types[0].name(), ".rs");
        assert_eq!(types.total, 15);
        filter.mode = Mode::Largest;
        filter.extension = Some("rs".into());
        let rows = filter.list(&scan, &pick, None, &ctl).unwrap();
        assert_eq!(rows.total, 7);
        assert_eq!(scan.node(rows.ids[0]).bytes(Metric::Logical), 4);
        filter.mode = Mode::Selection;
        let one = BTreeSet::from([rows.ids[0]]);
        assert_eq!(filter.list(&scan, &one, None, &ctl).unwrap().total, 4);
    }
}
