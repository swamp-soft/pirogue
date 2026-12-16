//! Optional same-volume Windows recovery area for files the Shell will not
//! recycle. Separate confirmation, no fall-through from a failed recycle.
//! Restore uses the original parent identity and never replaces a new file.
use super::{Item, Outcome, Plan, protected};
use crate::disk::{Stamp, native};
use crate::files::{invalid, is_link, read_limited, regular};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Win32::{Foundation::HANDLE, Storage::FileSystem::*};

pub fn location() -> io::Result<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| invalid("Local AppData is unavailable"))?;
    Ok(base.canonicalize()?.join("Pirogue").join("Recovery"))
}

/// Check the existing local application data directory without creating a
/// recovery store in a preview. The move still rechecks both handles.
pub(super) fn blocked(volume: u64) -> Option<&'static str> {
    let base_volume = location()
        .ok()
        .and_then(|root| native::root(root.parent()?.parent()?).ok().map(|(v, _)| v));
    match base_volume {
        None => Some("Pirogue Recovery needs an accessible local application data folder."),
        Some(other) if other != volume => {
            Some("Pirogue Recovery requires files on the same drive as local application data.")
        }
        Some(_) => None,
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    original: PathBuf,
    volume: u64,
    parent: [u8; 16],
    file: [u8; 16],
    logical: u64,
    modified_ns: i64,
    saved_ns: u64,
}

impl Manifest {
    fn stamp(&self) -> Stamp {
        Stamp {
            id: self.file,
            logical: self.logical,
            modified_ns: self.modified_ns,
            ..Stamp::default()
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Saved {
    pub key: String,
    #[serde(serialize_with = "crate::files::serialize_path")]
    pub original: PathBuf,
    pub bytes: u64,
    pub saved_unix: i64,
}

fn ensure_dir(path: &Path) -> io::Result<()> {
    match fs::create_dir(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    if is_link(&path.symlink_metadata()?) || path.canonicalize()? != path {
        return Err(invalid("Recovery folder was redirected"));
    }
    Ok(())
}

fn rename(path: &Path, dest: &Path, volume: u64, expected: Stamp) -> io::Result<()> {
    let file = OpenOptions::new()
        .access_mode(DELETE.0 | FILE_READ_ATTRIBUTES.0)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    let (current, stamp, links) = native::file_info(&file)?;
    if current != volume || links != 1 || !expected.same_file(stamp) {
        return Err(invalid("Recovery target changed"));
    }
    let wide: Vec<u16> = dest.as_os_str().encode_wide().collect();
    if wide.is_empty() || wide.len() > 32766 || wide.contains(&0) || !dest.is_absolute() {
        return Err(invalid("Invalid recovery destination"));
    }
    let count = std::mem::size_of_val(&wide[..]);
    let bytes = size_of::<FILE_RENAME_INFO>() + count;
    let mut words = vec![0u64; bytes.div_ceil(8)];
    let header = words.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: zeroed storage has at least the size and alignment of the Win64
    // FILE_RENAME_INFO header plus the full UTF-16 tail. The union's zero flag
    // forbids replacement. This operation targets the checked open handle.
    unsafe {
        (*header).FileNameLength = count as u32;
        let out = (&raw mut (*header).FileName).cast::<u16>();
        out.copy_from_nonoverlapping(wide.as_ptr(), wide.len());
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileRenameInfo,
            header.cast(),
            bytes as u32,
        )?;
    }
    Ok(())
}

fn save(root: &Path, item: &Item) -> io::Result<()> {
    let parent = item
        .path
        .parent()
        .ok_or_else(|| invalid("No parent directory"))?;
    let (vol, dir) = native::root(parent)?;
    if vol != item.volume || native::root(root)?.0 != item.volume || item.path.starts_with(root) {
        return Err(invalid(
            "Recovery requires the same local drive and an external source",
        ));
    }
    let metadata = Manifest {
        original: item.path.clone(),
        volume: vol,
        parent: dir.id,
        file: item.stamp.id,
        logical: item.logical,
        modified_ns: item.stamp.modified_ns,
        saved_ns: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos() as u64,
    };
    let bytes = serde_json::to_vec(&metadata)?;
    let key = blake3::hash(&bytes).to_hex();
    let folder = root.join(&key[..32]);
    fs::create_dir(&folder)?;
    let manifest = folder.join("item.json");
    let mut file = File::create_new(&manifest)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    if let Err(e) = rename(&item.path, &folder.join("payload"), vol, item.stamp) {
        // These are only metadata files created by this attempt.
        let _ = fs::remove_file(&manifest);
        let _ = fs::remove_dir(&folder);
        return Err(e);
    }
    Ok(())
}

fn read(root: &Path, key: &str) -> io::Result<(PathBuf, Manifest)> {
    if key.len() != 32 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid("Unknown recovery ID"));
    }
    let folder = root.join(key);
    if folder.canonicalize()? != folder || is_link(&folder.symlink_metadata()?) {
        return Err(invalid("Redirected recovery entry"));
    }
    let data = read_limited(regular(&folder.join("item.json"))?, 256 << 10)?;
    if &blake3::hash(&data).to_hex()[..32] != key {
        return Err(invalid("Damaged recovery record"));
    }
    let m: Manifest = serde_json::from_slice(&data).map_err(io::Error::other)?;
    if protected(&m.original) || m.original.starts_with(root) {
        return Err(invalid("Protected or malformed recovery record"));
    }
    let (vol, stamp, links) = native::file_info(&regular(&folder.join("payload"))?)?;
    if links != 1 || vol != m.volume || !m.stamp().same_file(stamp) {
        return Err(invalid("Recovery contents changed"));
    }
    Ok((folder, m))
}

pub fn list() -> io::Result<Vec<Saved>> {
    let root = location()?;
    match root.try_exists()? {
        false => return Ok(Vec::new()),
        true if root.canonicalize()? != root => {
            return Err(invalid("Recovery folder was redirected"));
        }
        _ => {}
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(&root)?.take(50_000) {
        let key = entry?.file_name().to_string_lossy().into_owned();
        let Ok((_, m)) = read(&root, &key) else {
            continue;
        };
        out.push(Saved {
            key,
            original: m.original,
            bytes: m.logical,
            saved_unix: (m.saved_ns / 1_000_000_000) as i64,
        });
    }
    out.sort_unstable_by_key(|s| std::cmp::Reverse(s.saved_unix));
    Ok(out)
}

/// Permanent removal is scoped to verified payloads already in this user’s
/// recovery store. There is no general-purpose delete-by-path API.
pub struct Purge {
    entries: Vec<Saved>,
    token: String,
}

impl Purge {
    pub fn new(mut entries: Vec<Saved>) -> io::Result<Self> {
        if entries.is_empty() || entries.len() > super::MAX_FILES {
            return Err(invalid("Select 1–512 saved files"));
        }
        entries.sort_by(|a, b| a.key.cmp(&b.key));
        if entries.windows(2).any(|pair| pair[0].key == pair[1].key) {
            return Err(invalid("Duplicate recovery entry"));
        }
        let mut hash = blake3::Hasher::new();
        for item in &entries {
            hash.update(item.key.as_bytes());
        }
        let token = format!("PURGE {}", &hash.finalize().to_hex()[..10]);
        Ok(Self { entries, token })
    }
    pub fn entries(&self) -> &[Saved] {
        &self.entries
    }
    pub fn token(&self) -> &str {
        &self.token
    }
    pub fn confirm(self, confirmation: &str) -> io::Result<Outcome> {
        self.apply(&location()?, confirmation)
    }
    fn apply(self, root: &Path, confirmation: &str) -> io::Result<Outcome> {
        if confirmation != self.token {
            return Err(invalid("Purge confirmation mismatch"));
        }
        let mut out = Outcome::default();
        for item in &self.entries {
            match purge_one(root, item) {
                Ok(()) => out.moved += 1,
                Err(e) => out
                    .errors
                    .push(format!("{} — {e}", crate::files::label(&item.original))),
            }
        }
        Ok(out)
    }
}

fn purge_one(root: &Path, item: &Saved) -> io::Result<()> {
    let (folder, m) = read(root, &item.key)?;
    if item.original != m.original
        || item.bytes != m.logical
        || item.saved_unix != (m.saved_ns / 1_000_000_000) as i64
    {
        return Err(invalid("Recovery selection changed"));
    }
    let path = folder.join("payload");
    let file = OpenOptions::new()
        .access_mode(DELETE.0 | FILE_READ_ATTRIBUTES.0)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(&path)?;
    let (volume, stamp, links) = native::file_info(&file)?;
    if volume != m.volume || links != 1 || !m.stamp().same_file(stamp) || is_link(&file.metadata()?)
    {
        return Err(invalid("Saved payload changed"));
    }
    let mut path_buf = vec![0u16; 32768];
    let handle = HANDLE(file.as_raw_handle());
    // SAFETY: this handle remains open exclusively for the entire operation.
    // The query receives the full writable slice and the returned length is
    // checked before comparing the normalized absolute path in UTF-16.
    let count = unsafe {
        GetFinalPathNameByHandleW(
            handle,
            &mut path_buf,
            GETFINALPATHNAMEBYHANDLE_FLAGS(FILE_NAME_NORMALIZED.0 | VOLUME_NAME_DOS.0),
        )
    } as usize;
    if count == 0
        || count >= path_buf.len()
        || !path
            .as_os_str()
            .encode_wide()
            .eq(path_buf[..count].iter().copied())
    {
        return Err(invalid("Payload is outside the expected recovery entry"));
    }
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: this is the same verified, exclusively held payload. Only the
    // fixed-size initialized structure is read during the synchronous call.
    unsafe {
        SetFileInformationByHandle(
            handle,
            FileDispositionInfo,
            (&raw const disposition).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )?;
    }
    drop(file);
    let _ = fs::remove_file(folder.join("item.json"));
    let _ = fs::remove_dir(folder);
    Ok(())
}

pub fn restore(key: &str) -> io::Result<()> {
    restore_in(&location()?, key)
}

fn restore_in(root: &Path, key: &str) -> io::Result<()> {
    let (folder, m) = read(root, key)?;
    let parent = m
        .original
        .parent()
        .ok_or_else(|| invalid("Missing parent"))?;
    let (volume, dir) = native::root(parent)?;
    if parent.canonicalize()? != parent || volume != m.volume || dir.id != m.parent {
        return Err(invalid("Original directory changed"));
    }
    rename(&folder.join("payload"), &m.original, volume, m.stamp())?;
    // The payload was renamed successfully. Only remove our matching record.
    let _ = fs::remove_file(folder.join("item.json"));
    let _ = fs::remove_dir(folder);
    Ok(())
}

impl Plan {
    /// Preview only. An unblocked destination still requires the ordinary
    /// confirmation and a final check on the worker thread.
    pub fn destination_blocked(&self, recovery: bool) -> Option<&'static str> {
        if recovery {
            self.recovery_blocked
        } else {
            self.recycle_blocked
        }
    }

    pub fn recovery_token(&self) -> String {
        self.token.replacen("TRASH ", "STORE ", 1)
    }
    pub fn store(self, confirmation: &str) -> io::Result<Outcome> {
        if self.items.is_empty() || self.recovery_token() != confirmation {
            return Err(invalid("Recovery confirmation mismatch"));
        }
        if let Some(reason) = self.recovery_blocked {
            return Err(invalid(reason));
        }
        let root = location()?;
        ensure_dir(root.parent().ok_or_else(|| invalid("No app folder"))?)?;
        ensure_dir(&root)?;
        Ok(self.apply(|item, _| save(&root, item)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        disk::{Metric, Options, scan},
        job::Control,
    };

    #[test]
    fn purges_only_verified_isolated_payloads_after_separate_confirmation() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let source = tmp.path().join("example.cache");
        fs::write(&source, "old")?;
        let ctl = Control::default();
        let index = scan(tmp.path(), Options::default(), &ctl)?;
        let plan = index.plan(&index.largest(Metric::Logical, 1), &ctl)?;
        let root = tmp.path().canonicalize()?.join("isolated");
        ensure_dir(&root)?;
        let item = &plan.items()[0];
        save(&root, item)?;
        let key = fs::read_dir(&root)?
            .next()
            .unwrap()?
            .file_name()
            .to_string_lossy()
            .into_owned();
        let (folder, m) = read(&root, &key)?;
        let saved = Saved {
            key,
            original: m.original,
            bytes: m.logical,
            saved_unix: (m.saved_ns / 1_000_000_000) as i64,
        };
        assert!(Purge::new(vec![saved.clone()])?.apply(&root, "NO").is_err());
        assert!(folder.join("payload").exists());
        let mut wrong = saved.clone();
        wrong.bytes += 1;
        assert!(purge_one(&root, &wrong).is_err());
        fs::write(&source, "kept")?;
        let purge = Purge::new(vec![saved])?;
        let token = purge.token().to_owned();
        assert_eq!(purge.apply(&root, &token)?.moved, 1);
        assert!(!folder.exists());
        assert_eq!(fs::read(source)?, b"kept");
        Ok(())
    }

    #[test]
    fn recovers_from_an_isolated_folder_without_clobbering_new_files() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let source = tmp.path().join("example cache.txt");
        fs::write(&source, "old")?;
        let ctl = Control::default();
        let index = scan(tmp.path(), Options::default(), &ctl)?;
        let plan = index.plan(&index.largest(Metric::Logical, 1), &ctl)?;
        let root = tmp.path().canonicalize()?.join("isolated");
        ensure_dir(&root)?;
        let item = &plan.items()[0];
        let _hold = item.verify()?;
        save(&root, item)?;
        assert!(!source.exists());
        drop(_hold);
        let key = fs::read_dir(&root)?
            .next()
            .unwrap()?
            .file_name()
            .to_string_lossy()
            .into_owned();
        fs::write(&source, "new")?;
        assert!(restore_in(&root, &key).is_err());
        assert_eq!(fs::read(&source)?, b"new");
        fs::rename(&source, tmp.path().join("updated"))?;
        restore_in(&root, &key)?;
        assert_eq!(fs::read(&source)?, b"old");
        Ok(())
    }
}
