//! Cleanup is a separate capability. Scanning and duplicate detection can
//! never execute a removal. A plan contains only exact, individually checked
//! files, cannot be deserialized, and is consumed by a single confirmation.
#[cfg(target_os = "linux")]
#[path = "cleanup/linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "cleanup/macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "cleanup/windows.rs"]
mod platform;
#[cfg(target_arch = "wasm32")]
#[path = "cleanup/web.rs"]
mod platform;
#[cfg(windows)]
pub mod recovery;

use super::{Id, Kind, Scan, Stamp, native};
use crate::clock::SystemTime;
use crate::files::{absolute, epoch, home, invalid, is_link, label, regular, unsafe_char};
use crate::fs::{self, File};
use crate::job::Control;
use serde::Serialize;
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

pub const MAX_FILES: usize = 512;

#[derive(Clone, Debug)]
pub struct Location {
    pub name: &'static str,
    pub path: PathBuf,
    pub cache: bool,
}

/// Hints only. The user must choose a location and then review the results.
/// Do not infer cache status from an arbitrary application directory name.
pub fn locations() -> Vec<Location> {
    let mut locations = Vec::new();
    let mut add = |name, path: PathBuf, cache| {
        if absolute(&path)
            && path.parent().is_some()
            && fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir() && !is_link(&m))
        {
            locations.push(Location { name, path, cache });
        }
    };
    #[cfg(windows)]
    if let Some(base) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        add("User temp", base.join("Temp"), false);
        for (name, sub) in [
            ("DirectX cache", r"D3DSCache"),
            ("NVIDIA DirectX cache", r"NVIDIA\DXCache"),
            ("NVIDIA OpenGL cache", r"NVIDIA\GLCache"),
            ("AMD shader cache", r"AMD\DxCache"),
            (
                "Edge web cache",
                r"Microsoft\Edge\User Data\Default\Cache\Cache_Data",
            ),
            (
                "Chrome web cache",
                r"Google\Chrome\User Data\Default\Cache\Cache_Data",
            ),
        ] {
            add(name, base.join(sub), true);
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(cache) = std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| home().map(|h| h.join(".cache")))
        {
            add("User cache", cache, true);
        }
        add("Temporary files", std::env::temp_dir(), false);
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = home() {
        add("User caches", home.join("Library/Caches"), true);
        add("Temporary files", std::env::temp_dir(), false);
    }
    #[cfg(target_arch = "wasm32")]
    if let Some(home) = home() {
        add("User cache", home.join(".cache"), true);
    }
    locations
}

fn protected(path: &Path) -> bool {
    let Some(name) = path.to_str() else {
        return true;
    };
    if name.chars().any(unsafe_char) || !absolute(path) {
        return true;
    }
    if path.components().any(|c| {
        let s = c.as_os_str().to_string_lossy();
        [
            ".git",
            ".ssh",
            ".gnupg",
            ".aws",
            ".kube",
            ".Trash",
            "$Recycle.Bin",
            "System Volume Information",
        ]
        .iter()
        .any(|n| s.eq_ignore_ascii_case(n))
    }) {
        return true;
    }
    if let Some(dir) = home()
        && path.starts_with(dir.join(".local/share/Trash"))
    {
        return true;
    }
    #[cfg(windows)]
    if recovery::location().is_ok_and(|p| path.starts_with(p)) {
        return true;
    }
    platform::protected(path)
}

#[derive(Debug, Clone, Serialize)]
pub struct Item {
    #[serde(serialize_with = "crate::files::serialize_path")]
    pub path: PathBuf,
    pub logical: u64,
    pub allocated: u64,
    pub modified_unix: i64,
    #[serde(skip)]
    stamp: Stamp,
    #[serde(skip)]
    volume: u64,
}

impl Item {
    fn verify(&self) -> io::Result<File> {
        if protected(&self.path) || fs::canonicalize(&self.path)? != self.path {
            return Err(invalid("Protected or redirected path"));
        }
        let f = regular(&self.path)?;
        let (volume, stamp, links) = native::file_info(&f)?;
        if links != 1 || volume != self.volume || !self.stamp.same_file(stamp) {
            return Err(invalid("File changed, was replaced or has multiple names"));
        }
        platform::eligible(&self.path, &f)?;
        Ok(f)
    }
}

#[derive(Debug, Serialize)]
pub struct Plan {
    items: Vec<Item>,
    pub rejected: Vec<String>,
    pub allocated: u64,
    pub logical: u64,
    #[cfg(windows)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recycle_blocked: Option<&'static str>,
    #[cfg(windows)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery_blocked: Option<&'static str>,
    #[serde(skip)]
    token: String,
}

#[derive(Debug, Default, Serialize)]
pub struct Outcome {
    pub moved: usize,
    pub errors: Vec<String>,
}

impl Plan {
    pub fn items(&self) -> &[Item] {
        &self.items
    }
    pub fn token(&self) -> &str {
        &self.token
    }

    /// No path arguments, globs, directories, system cleaners or raw deletes.
    /// The UI and CLI obtain an explicit confirmation for this same plan.
    pub fn recycle(self, confirmation: &str) -> io::Result<Outcome> {
        if self.items.is_empty() || confirmation != self.token {
            return Err(invalid("Confirmation mismatch"));
        }
        #[cfg(windows)]
        if let Some(reason) = self.recycle_blocked {
            return Ok(self.apply(|_, _| Err(invalid(reason))));
        }
        Ok(self.apply(platform::recycle))
    }

    fn apply(self, action: impl Fn(&Item, &File) -> io::Result<()>) -> Outcome {
        let mut out = Outcome::default();
        for item in &self.items {
            let result = item.verify().and_then(|f| action(item, &f));
            match result {
                Ok(()) => out.moved += 1,
                Err(e) => out.errors.push(format!("{} — {e}", label(&item.path))),
            }
        }
        out
    }
}

impl Scan {
    /// A convenience filter for review, never an automatic deletion policy.
    pub fn older_files(&self, days: u32) -> Vec<Id> {
        let cutoff = epoch(SystemTime::now())
            .unwrap_or(0)
            .saturating_sub(i64::from(days) * 86400);
        let mut ids = self
            .iter()
            .filter(|(_, n)| n.kind == Kind::File && n.modified() > 0 && n.modified() < cutoff)
            .map(|(id, _)| id)
            .collect::<Vec<_>>();
        self.rank(&mut ids, super::Metric::Allocated, MAX_FILES);
        ids
    }

    pub fn plan(&self, ids: &[Id], ctl: &Control) -> io::Result<Plan> {
        if ids.is_empty() || ids.len() > MAX_FILES {
            return Err(invalid(format!(
                "Choose 1–{MAX_FILES} individual files to review"
            )));
        }
        let mut seen = HashSet::with_capacity(ids.len());
        let mut plan = Plan {
            items: Vec::new(),
            rejected: Vec::new(),
            allocated: 0,
            logical: 0,
            #[cfg(windows)]
            recycle_blocked: platform::recycle_blocked(&self.root),
            #[cfg(windows)]
            recovery_blocked: recovery::blocked(self.volume),
            token: String::new(),
        };
        for &id in ids {
            ctl.check()?;
            if !seen.insert(id) {
                continue;
            }
            let n = self
                .nodes
                .get(id as usize)
                .ok_or_else(|| invalid("Invalid file selection"))?;
            if n.kind != Kind::File {
                plan.rejected
                    .push(format!("{} — select a regular file", label(&self.path(id))));
                continue;
            }
            let item = Item {
                path: self.path(id),
                logical: n.stamp.logical,
                allocated: n.stamp.allocated,
                modified_unix: n.modified(),
                stamp: n.stamp,
                volume: self.volume,
            };
            match item.verify() {
                Ok(_) => {
                    plan.logical = plan.logical.saturating_add(item.logical);
                    plan.allocated = plan.allocated.saturating_add(item.allocated);
                    plan.items.push(item);
                }
                Err(e) => plan.rejected.push(format!("{} — {e}", label(&item.path))),
            }
        }
        plan.seal();
        Ok(plan)
    }
}

/// Plan files a person picked in a folder listing. The same rules as a plan from a scan apply:
/// 1–512 absolute, regular, singly linked files outside protected locations. Each file's identity
/// is captured here and checked again immediately before it is moved. Folders and links are
/// listed as skipped, never expanded or followed.
pub fn plan_files(paths: &[PathBuf], ctl: &Control) -> io::Result<Plan> {
    if paths.is_empty() || paths.len() > MAX_FILES {
        return Err(invalid(format!(
            "Choose 1–{MAX_FILES} individual files to review"
        )));
    }
    let parent = paths[0]
        .parent()
        .filter(|p| absolute(p))
        .ok_or_else(|| invalid("Choose files inside a folder"))?;
    // Plan the folder's real path so the identity recheck compares like with like, and the
    // review shows where the files actually are when the folder was reached through a link.
    let folder = &crate::files::directory(parent)?;
    let (volume, _) = native::root(folder)?;
    let mut plan = Plan {
        items: Vec::new(),
        rejected: Vec::new(),
        allocated: 0,
        logical: 0,
        #[cfg(windows)]
        recycle_blocked: platform::recycle_blocked(folder),
        #[cfg(windows)]
        recovery_blocked: recovery::blocked(volume),
        token: String::new(),
    };
    let mut seen = HashSet::with_capacity(paths.len());
    for picked in paths {
        ctl.check()?;
        if !seen.insert(picked) {
            continue;
        }
        let path = &match picked.file_name() {
            Some(name) if picked.parent() == Some(parent) => folder.join(name),
            _ => {
                plan.rejected
                    .push(format!("{} — not in the reviewed folder", label(picked)));
                continue;
            }
        };
        let item = regular(path).and_then(|f| native::file_info(&f)).and_then(
            |(file_volume, stamp, _)| {
                if file_volume != volume {
                    return Err(invalid("on another drive than its folder"));
                }
                let item = Item {
                    path: path.clone(),
                    logical: stamp.logical,
                    allocated: stamp.allocated,
                    modified_unix: stamp.modified_ns.div_euclid(1_000_000_000),
                    stamp,
                    volume,
                };
                item.verify().map(|_| item)
            },
        );
        match item {
            Ok(item) => {
                plan.logical = plan.logical.saturating_add(item.logical);
                plan.allocated = plan.allocated.saturating_add(item.allocated);
                plan.items.push(item);
            }
            Err(e) => plan.rejected.push(format!("{} — {e}", label(path))),
        }
    }
    plan.seal();
    Ok(plan)
}

impl Plan {
    /// Order the items and derive the confirmation code from every identity in the plan.
    fn seal(&mut self) {
        self.items.sort_by(|a, b| a.path.cmp(&b.path));
        let mut hash = blake3::Hasher::new();
        for item in &self.items {
            hash.update(item.path.as_os_str().as_encoded_bytes());
            hash.update(&[0]);
            hash.update(&item.volume.to_le_bytes());
            hash.update(&item.logical.to_le_bytes());
            hash.update(&item.stamp.modified_ns.to_le_bytes());
            #[cfg(windows)]
            hash.update(&item.stamp.id);
            #[cfg(not(windows))]
            hash.update(&item.stamp.id.to_le_bytes());
        }
        self.token = format!("TRASH {}", &hash.finalize().to_hex()[..10]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::{Metric, Options, ROOT, scan};
    use std::fs;

    #[test]
    fn requires_an_exact_plan_and_rechecks_before_action() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("fixture.txt");
        fs::write(&path, b"sample").unwrap();
        let ctl = Control::default();
        let tree = scan(tmp.path(), Options::default(), &ctl).unwrap();
        let id = tree.largest(Metric::Logical, 1)[0];
        let plan = tree.plan(&[ROOT, id, id], &ctl).unwrap();
        assert_eq!(plan.items.len(), 1, "{:?}", plan.rejected);
        assert_eq!(plan.rejected.len(), 1);
        assert!(plan.recycle("wrong").is_err());
        let plan = tree.plan(&[id], &ctl).unwrap();
        let token = plan.token.clone();
        fs::write(&path, b"modified contents").unwrap();
        let result = plan.recycle(&token).unwrap();
        assert_eq!(result.moved, 0);
        assert_eq!(result.errors.len(), 1);
        assert_eq!(fs::read(path).unwrap(), b"modified contents");
    }

    #[test]
    fn a_path_plan_takes_only_regular_files_and_rechecks_them() {
        let tmp = tempfile::tempdir().unwrap();
        // The path as a person or a listing names it, which need not be canonical.
        let root = tmp.path();
        let file = root.join("fixture.txt");
        let folder = root.join("folder");
        fs::write(&file, b"sample").unwrap();
        fs::create_dir(&folder).unwrap();
        let ctl = Control::default();
        let plan = plan_files(&[file.clone(), folder, file.clone()], &ctl).unwrap();
        assert_eq!(plan.items.len(), 1, "{:?}", plan.rejected);
        assert_eq!(plan.items[0].path, file.canonicalize().unwrap());
        assert_eq!(plan.rejected.len(), 1);
        assert!(
            plan.rejected[0].contains("regular file"),
            "{:?}",
            plan.rejected
        );
        assert!(plan.token.starts_with("TRASH "));
        let token = plan.token.clone();
        fs::write(&file, b"modified contents").unwrap();
        let result = plan.recycle(&token).unwrap();
        assert_eq!(result.moved, 0);
        assert_eq!(fs::read(file).unwrap(), b"modified contents");
        assert!(plan_files(&[], &ctl).is_err());
    }
}
