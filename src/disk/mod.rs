//! In-memory space map. A node stores one OS filename and compact parent and
//! sibling indices. Reconstruct paths only for work in progress or visible rows.
pub mod cleanup;
pub mod duplicates;
#[cfg(unix)]
#[path = "unix.rs"]
mod native;
#[cfg(windows)]
#[path = "windows.rs"]
mod native;
#[cfg(target_arch = "wasm32")]
#[path = "web.rs"]
mod native;
mod scan;

use crate::files::label;
pub use scan::{Options, scan};
use serde::Serialize;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub type Id = u32;
pub const ROOT: Id = 0;
const NONE: Id = Id::MAX;
#[cfg(windows)]
type FileId = [u8; 16];
#[cfg(not(windows))]
type FileId = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Directory,
    File,
    /// An additional name for a file counted in another node.
    Alias,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metric {
    Allocated,
    Logical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Stamp {
    id: FileId,
    modified_ns: i64,
    logical: u64,
    allocated: u64,
}

#[derive(Debug)]
struct Record {
    name: OsString,
    stamp: Stamp,
    directory: bool,
    may_link: bool,
}

#[derive(Debug, Clone)]
pub struct Node {
    name: OsString,
    stamp: Stamp,
    parent: Id,
    first: Id,
    next: Id,
    pub files: u32,
    pub kind: Kind,
    pub partial: bool,
}

impl Node {
    pub fn name(&self) -> &Path {
        Path::new(&self.name)
    }
    pub fn parent(&self) -> Option<Id> {
        (self.parent != NONE).then_some(self.parent)
    }
    pub fn bytes(&self, metric: Metric) -> u64 {
        if self.kind == Kind::Alias {
            return 0;
        }
        match metric {
            Metric::Allocated => self.stamp.allocated,
            Metric::Logical => self.stamp.logical,
        }
    }
    pub fn modified(&self) -> i64 {
        self.stamp.modified_ns.div_euclid(1_000_000_000)
    }
}

#[derive(Default, Debug, Clone, Serialize)]
pub struct Stats {
    pub directories: u64,
    pub unique_files: u64,
    pub hard_link_aliases: u64,
    pub links_skipped: u64,
    pub mounts_skipped: u64,
    pub special_skipped: u64,
    pub errors: u64,
    pub truncated: bool,
    pub elapsed_ms: u128,
}

#[derive(Default)]
struct Skipped {
    links: u64,
    mounts: u64,
    special: u64,
    errors: u64,
}

#[derive(Debug, Clone)]
pub struct Scan {
    pub root: PathBuf,
    pub stats: Stats,
    nodes: Vec<Node>,
    volume: u64,
}

impl Scan {
    pub fn node(&self, id: Id) -> &Node {
        &self.nodes[id as usize]
    }
    pub fn iter(&self) -> impl Iterator<Item = (Id, &Node)> {
        self.nodes
            .iter()
            .enumerate()
            .map(|(i, node)| (i as Id, node))
    }

    pub fn children(&self, id: Id) -> impl Iterator<Item = Id> + '_ {
        let mut next = self.node(id).first;
        std::iter::from_fn(move || {
            if next == NONE {
                return None;
            }
            let current = next;
            next = self.node(next).next;
            Some(current)
        })
    }

    pub fn path(&self, mut id: Id) -> PathBuf {
        let mut tail = Vec::new();
        while id != ROOT {
            let n = self.node(id);
            tail.push(n.name());
            id = n.parent;
        }
        let mut path = self.root.clone();
        path.extend(tail.into_iter().rev());
        path
    }

    pub fn largest(&self, metric: Metric, count: usize) -> Vec<Id> {
        let mut ids: Vec<_> = self
            .iter()
            .filter(|(_, n)| n.kind == Kind::File)
            .map(|(i, _)| i)
            .collect();
        self.rank(&mut ids, metric, count);
        ids
    }

    pub fn rank(&self, ids: &mut Vec<Id>, metric: Metric, count: usize) {
        let compare = |a: &Id, b: &Id| {
            let (a, b) = (self.node(*a), self.node(*b));
            b.bytes(metric)
                .cmp(&a.bytes(metric))
                .then_with(|| a.name.cmp(&b.name))
        };
        if count < ids.len() {
            ids.select_nth_unstable_by(count, compare);
            ids.truncate(count);
        }
        ids.sort_unstable_by(compare);
    }

    pub fn summary(&self, id: Id) -> Summary {
        let n = self.node(id);
        Summary {
            path: label(&self.path(id)),
            kind: n.kind,
            files: n.files,
            logical: n.bytes(Metric::Logical),
            allocated: n.bytes(Metric::Allocated),
            modified_unix: n.modified(),
            partial: n.partial,
        }
    }

    /// Forget files that a cleanup moved away. Each one leaves its folder's
    /// listing, and its size and count leave every containing folder. Ids stay
    /// valid: a forgotten file becomes an unlisted, empty alias, so views that
    /// show files skip it. Directories and aliases are never forgotten.
    /// Returns how many files were forgotten.
    pub fn forget(&mut self, ids: &[Id]) -> usize {
        let mut forgotten = 0;
        for &id in ids {
            let Some(n) = self.nodes.get(id as usize) else {
                continue;
            };
            if n.kind != Kind::File || id == ROOT {
                continue;
            }
            let (logical, allocated, files, parent, next) = (
                n.stamp.logical,
                n.stamp.allocated,
                n.files,
                n.parent,
                n.next,
            );
            // Unlink from the parent's child chain.
            if parent != NONE {
                if self.nodes[parent as usize].first == id {
                    self.nodes[parent as usize].first = next;
                } else {
                    let mut at = self.nodes[parent as usize].first;
                    while at != NONE {
                        if self.nodes[at as usize].next == id {
                            self.nodes[at as usize].next = next;
                            break;
                        }
                        at = self.nodes[at as usize].next;
                    }
                }
            }
            let mut up = parent;
            while up != NONE {
                let folder = &mut self.nodes[up as usize];
                folder.stamp.logical = folder.stamp.logical.saturating_sub(logical);
                folder.stamp.allocated = folder.stamp.allocated.saturating_sub(allocated);
                folder.files = folder.files.saturating_sub(files);
                up = folder.parent;
            }
            let n = &mut self.nodes[id as usize];
            n.kind = Kind::Alias;
            n.files = 0;
            n.stamp.logical = 0;
            n.stamp.allocated = 0;
            n.next = NONE;
            self.stats.unique_files = self.stats.unique_files.saturating_sub(1);
            forgotten += 1;
        }
        forgotten
    }

    /// The folder at `path` inside this scan, found by name from the root.
    pub fn find_dir(&self, path: &Path) -> Option<Id> {
        let rest = path.strip_prefix(&self.root).ok()?;
        let mut id = ROOT;
        for part in rest.components() {
            let std::path::Component::Normal(name) = part else {
                return None;
            };
            id = self
                .children(id)
                .find(|&c| self.node(c).kind == Kind::Directory && self.node(c).name == name)?;
        }
        Some(id)
    }

    /// Every directory is allocated before its children. A reverse pass
    /// avoids recursive traversals and one accumulator per active directory.
    fn roll_up(&mut self) {
        for i in (1..self.nodes.len()).rev() {
            let (earlier, rest) = self.nodes.split_at_mut(i);
            let child = &rest[0];
            let parent = &mut earlier[child.parent as usize];
            parent.stamp.logical = parent
                .stamp
                .logical
                .saturating_add(child.bytes(Metric::Logical));
            parent.stamp.allocated = parent
                .stamp
                .allocated
                .saturating_add(child.bytes(Metric::Allocated));
            parent.files = parent.files.saturating_add(child.files);
            parent.partial |= child.partial;
        }
        self.nodes[0].partial |= self.stats.truncated;
    }
}

#[derive(Debug, Serialize)]
pub struct Summary {
    pub path: String,
    pub kind: Kind,
    pub files: u32,
    pub logical: u64,
    pub allocated: u64,
    pub modified_unix: i64,
    pub partial: bool,
}

impl Scan {
    /// Reopen only regular files and compare handle identity, size and mtime
    /// to this snapshot. Hard links count once, but can't be cleanup targets.
    fn reopen(&self, id: Id) -> std::io::Result<(crate::fs::File, u64)> {
        let n = self
            .nodes
            .get(id as usize)
            .ok_or_else(|| crate::files::invalid("Unknown entry"))?;
        if n.kind != Kind::File {
            return Err(crate::files::invalid("Select an individual file"));
        }
        let file = crate::files::regular(&self.path(id))?;
        let (volume, stamp, links) = native::file_info(&file)?;
        if volume != self.volume || !n.stamp.same_file(stamp) {
            return Err(crate::files::invalid("File changed since the scan"));
        }
        Ok((file, links))
    }

    pub fn open_file(&self, id: Id) -> std::io::Result<crate::fs::File> {
        self.reopen(id).map(|(file, _)| file)
    }
}

impl Stamp {
    fn same_file(self, other: Self) -> bool {
        (self.id, self.modified_ns, self.logical) == (other.id, other.modified_ns, other.logical)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job::Control;
    use std::fs;

    #[test]
    fn files_roll_up_once_and_verified_opens_decline_replacements() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for folder in ["left", "right"] {
            fs::create_dir(root.join(folder)).unwrap();
        }
        let path = root.join("left/one");
        fs::write(&path, b"abcdef").unwrap();
        fs::hard_link(&path, root.join("right/alias")).unwrap();
        fs::write(root.join("two"), b"xyz").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root, root.join("cycle")).unwrap();
        let tree = scan(root, Options::default(), &Control::default()).unwrap();
        assert_eq!(tree.stats.errors, 0, "{tree:?}");
        assert_eq!(tree.stats.directories, 3);
        assert_eq!(tree.stats.hard_link_aliases, 1);
        #[cfg(unix)]
        assert_eq!(tree.stats.links_skipped, 1);
        assert_eq!(tree.node(ROOT).bytes(Metric::Logical), 9);
        assert_eq!(tree.node(ROOT).files, 2);
        let largest = tree.largest(Metric::Logical, 1)[0];
        assert_eq!(tree.node(largest).name(), Path::new("one"));
        assert!(tree.open_file(largest).is_ok());
        fs::write(&path, b"new").unwrap();
        assert!(tree.open_file(largest).is_err());
    }

    #[test]
    fn forgotten_files_leave_their_folder_and_every_total() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::write(root.join("a/b/gone"), b"0123456789").unwrap();
        fs::write(root.join("a/b/kept"), b"abc").unwrap();
        fs::write(root.join("a/also gone"), b"xy").unwrap();
        fs::write(root.join("top"), b"z").unwrap();
        let mut tree = scan(root, Options::default(), &Control::default()).unwrap();
        let find = |tree: &Scan, name: &str| {
            tree.iter()
                .find(|(_, n)| n.name() == Path::new(name))
                .map(|(id, _)| id)
                .unwrap()
        };
        let (gone, also, b, a) = (
            find(&tree, "gone"),
            find(&tree, "also gone"),
            find(&tree, "b"),
            find(&tree, "a"),
        );
        assert_eq!(tree.node(ROOT).bytes(Metric::Logical), 16);
        let before = tree.stats.unique_files;
        // Directories, the root and unknown ids are never forgotten.
        assert_eq!(tree.forget(&[b, ROOT, Id::MAX - 1]), 0);
        assert_eq!(tree.forget(&[gone, also, gone]), 2);
        assert_eq!(tree.stats.unique_files, before - 2);
        assert_eq!(tree.node(ROOT).bytes(Metric::Logical), 4);
        assert_eq!(tree.node(ROOT).files, 2);
        assert_eq!(tree.node(a).bytes(Metric::Logical), 3);
        assert_eq!(tree.node(a).files, 1);
        assert_eq!(tree.node(b).bytes(Metric::Logical), 3);
        let names = |tree: &Scan, id| {
            tree.children(id)
                .map(|c| tree.node(c).name().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&tree, b), [PathBuf::from("kept")]);
        assert_eq!(names(&tree, a), [PathBuf::from("b")]);
        assert!(
            tree.largest(Metric::Logical, 10)
                .iter()
                .all(|&id| id != gone && id != also)
        );
        let base = tree.root.clone();
        assert_eq!(tree.find_dir(&base.join("a").join("b")), Some(b));
        assert_eq!(tree.find_dir(&base), Some(ROOT));
        assert_eq!(tree.find_dir(&base.join("a").join("missing")), None);
        assert_eq!(tree.find_dir(&base.join("top")), None);
    }

    #[test]
    fn stop_and_partial_reports_are_explicit() {
        let tmp = tempfile::tempdir().unwrap();
        for i in 0..15 {
            fs::write(tmp.path().join(i.to_string()), b"data").unwrap();
        }
        let ctrl = Control::default();
        let opts = Options {
            workers: 2,
            max_entries: 4,
        };
        let report = scan(tmp.path(), opts, &ctrl).unwrap();
        assert!(report.stats.truncated && report.node(ROOT).partial);
        assert_eq!(report.node(ROOT).files, 3);
        ctrl.cancel();
        assert!(scan(tmp.path(), opts, &ctrl).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn sparse_files_preserve_logical_length_and_unicode_names() {
        let tmp = tempfile::tempdir().unwrap();
        let name = OsString::from("data 水 🛶");
        let f = fs::File::create(tmp.path().join(&name)).unwrap();
        f.set_len(128 << 20).unwrap();
        let tree = scan(tmp.path(), Options::default(), &Control::default()).unwrap();
        let file = tree.node(tree.children(ROOT).next().unwrap());
        assert_eq!(file.name().as_os_str(), name);
        assert_eq!(file.bytes(Metric::Logical), 128 << 20);
        assert!(file.bytes(Metric::Allocated) < file.bytes(Metric::Logical));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn scanner_preserves_non_utf8_names() {
        use std::os::unix::ffi::OsStringExt;
        let tmp = tempfile::tempdir().unwrap();
        let name = OsString::from_vec(vec![b'a', 0xff]);
        fs::write(tmp.path().join(&name), b"sample").unwrap();
        let tree = scan(tmp.path(), Options::default(), &Control::default()).unwrap();
        let id = tree.children(ROOT).next().unwrap();
        assert_eq!(tree.node(id).name().as_os_str(), name);
        assert_eq!(tree.open_file(id).unwrap().metadata().unwrap().len(), 6);
    }
}
