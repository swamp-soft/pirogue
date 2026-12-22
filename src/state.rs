//! Owner-controlled state shared by the desktop and the CLI.
use crate::files::{invalid, is_link};
#[cfg(unix)]
use std::{
    collections::BTreeMap,
    sync::{Mutex, PoisonError},
};
use std::{
    env,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

/// An exclusive lock on a file, released when dropped or when the process exits.
///
/// On Unix this is a POSIX record lock (`fcntl` `F_SETLK`). It belongs to the process, so a
/// child never inherits it: a terminal still between `fork` and `exec` can't keep a closed lane
/// looking open, as a copied `flock` descriptor would. Record locks don't exclude threads of the
/// same process, and closing any descriptor of the file releases them, so [`HELD`] tracks the
/// files this process holds and [`lock`] never opens one of them again. On Windows a byte-range
/// lock on a non-inheritable handle already has both properties.
#[derive(Debug)]
pub struct Locked {
    file: Option<File>,
    #[cfg(unix)]
    key: Key,
}

/// A file's device and inode.
#[cfg(unix)]
type Key = (u64, u64);

/// The files this process holds locks on. Descriptors opened through another path to a held file
/// wait here, because closing them would release the lock. They close with the lock.
#[cfg(unix)]
static HELD: Mutex<BTreeMap<Key, Vec<File>>> = Mutex::new(BTreeMap::new());

#[cfg(unix)]
impl Drop for Locked {
    fn drop(&mut self) {
        let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
        let extra = held.remove(&self.key);
        drop(self.file.take());
        drop(extra);
    }
}

pub fn private(path: &Path, create: bool) -> io::Result<()> {
    #[cfg(unix)]
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    if create {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        builder.mode(0o700);
        match builder.recursive(true).create(path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || is_link(&meta) {
        return Err(invalid(
            "App state requires a private directory without links",
        ));
    }
    #[cfg(unix)]
    if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o022 != 0 {
        return Err(invalid(
            "The Pirogue state directory must be owned by you and writable only by you",
        ));
    }
    Ok(())
}

/// Take the exclusive lock on `path`, creating the file if needed, or `None` when another
/// process or another part of this one holds it.
#[cfg(unix)]
pub fn lock(path: &Path) -> io::Result<Option<Locked>> {
    use rustix::{fs::FlockOperation, io::Errno};
    use std::os::unix::fs::MetadataExt;
    let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
    if let Ok(meta) = fs::symlink_metadata(path)
        && held.contains_key(&(meta.dev(), meta.ino()))
    {
        return Ok(None);
    }
    let file = open_for_lock(path)?;
    let meta = file.metadata()?;
    let key = (meta.dev(), meta.ino());
    if let Some(extra) = held.get_mut(&key) {
        // Another path reached a held file after the check above. Closing this descriptor would
        // release that lock, so it stays open until the holder releases.
        extra.push(file);
        return Ok(None);
    }
    match rustix::fs::fcntl_lock(&file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => {
            held.insert(key, Vec::new());
            Ok(Some(Locked {
                file: Some(file),
                key,
            }))
        }
        Err(Errno::AGAIN | Errno::ACCESS) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// An exclusive record lock needs a writable descriptor. Links are refused and new lock files
/// are private.
#[cfg(unix)]
fn open_for_lock(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid("Choose a regular file without links"));
    }
    Ok(file)
}

/// Take the exclusive lock on `path`, creating the file if needed, or `None` when another
/// process or another part of this one holds it.
#[cfg(windows)]
pub fn lock(path: &Path) -> io::Result<Option<Locked>> {
    use crate::files::regular;
    use std::fs::TryLockError;
    let file = match regular(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => match File::create_new(path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => regular(path)?,
            Err(e) => return Err(e),
        },
        other => other?,
    };
    match file.try_lock() {
        Ok(()) => Ok(Some(Locked { file: Some(file) })),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

#[cfg(windows)]
impl Locked {
    /// The previous Pirogue's lock file, duplicated into this process on a restart, once this
    /// process holds its lock. Windows releases a lock when the process that took it exits, so
    /// the new Pirogue queues a blocking lock on this file (see `launch::Takeover`).
    pub fn inherited(file: File) -> Self {
        Self { file: Some(file) }
    }
    /// The open lock file, for the next Pirogue to inherit on a restart.
    pub fn handle(&self) -> Option<std::os::windows::io::BorrowedHandle<'_>> {
        use std::os::windows::io::AsHandle;
        self.file.as_ref().map(File::as_handle)
    }
}

pub fn root() -> io::Result<PathBuf> {
    #[cfg(windows)]
    let dir = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| p.join("Pirogue"));
    #[cfg(unix)]
    let dir = env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| crate::files::home().map(|p| p.join(".local/state")))
        .map(|p| p.join("pirogue"));
    dir.ok_or_else(|| invalid("Local state directory unavailable"))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    const PROBE: &str = "PIROGUE_LOCK_PROBE";

    /// This test binary, run as another process that locks `path` and acts as `mode` says.
    fn probe(path: &Path, mode: &str) -> Command {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "state::tests::probe_process", "--nocapture"])
            .env(PROBE, path)
            .env("PIROGUE_LOCK_MODE", mode);
        cmd
    }

    /// The other side of [`probe`]. Without its variables it does nothing.
    #[test]
    fn probe_process() {
        let Some(path) = std::env::var_os(PROBE) else {
            return;
        };
        let locked = lock(Path::new(&path)).unwrap();
        match std::env::var("PIROGUE_LOCK_MODE").unwrap().as_str() {
            "free" => assert!(locked.is_some(), "the lock was held"),
            "held" => assert!(locked.is_none(), "the lock was free"),
            "hold" => {
                assert!(locked.is_some());
                println!("holding");
                std::io::stdout().flush().unwrap();
                // Hold until the parent closes stdin.
                std::io::stdin().read_line(&mut String::new()).unwrap();
            }
            mode => panic!("unknown mode {mode}"),
        }
    }

    fn in_another_process(path: &Path, mode: &str) -> bool {
        probe(path, mode)
            .stdout(Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    /// A child forked while a lock is held never holds the lock itself, even before it execs.
    #[test]
    fn a_starting_child_never_holds_the_lock() {
        use rustix::io::{read, retry_on_intr, write};
        use std::os::fd::{AsRawFd, BorrowedFd};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lane.lock");
        let held = lock(&path).unwrap().unwrap();
        // Between fork and exec the child sends a byte through one pipe, then waits for a byte or
        // the end of the other.
        let (mut arrived, arrive) = std::io::pipe().unwrap();
        let (hold, mut release) = std::io::pipe().unwrap();
        let fds = (arrive.as_raw_fd(), hold.as_raw_fd(), release.as_raw_fd());
        let wait_before_exec = move || -> io::Result<()> {
            let (arrive, hold, release) = fds;
            // SAFETY: this closes the child's copy of the write end, once. A parent that fails
            // before sending its byte then still ends the wait by closing its own copy.
            unsafe { rustix::io::close(release) };
            // SAFETY: the parent keeps `arrive` and `hold` open until the child has execed, so
            // the child's copies stay open while these borrows are used.
            let (arrive, hold) =
                unsafe { (BorrowedFd::borrow_raw(arrive), BorrowedFd::borrow_raw(hold)) };
            retry_on_intr(|| write(arrive, b"!"))?;
            retry_on_intr(|| read(hold, &mut [0u8]))?;
            Ok(())
        };
        let mut cmd = Command::new("/usr/bin/true");
        // SAFETY: between fork and exec the child only closes, writes and reads its own copies of
        // the pipes. These system calls are async-signal-safe and allocate nothing.
        unsafe { cmd.pre_exec(wait_before_exec) };
        let starter = std::thread::spawn(move || {
            let status = cmd.spawn().and_then(|mut child| child.wait());
            // The child has execed or never started. Either way its byte has come or never will.
            drop((arrive, hold));
            status
        });
        // The child now waits between fork and exec with a copy of every descriptor this
        // process had, the lock file's included.
        let reached = arrived.read_exact(&mut [0]).is_ok();
        drop(held);
        let free = lock(&path).unwrap().is_some();
        let _ = release.write_all(b"!");
        let status = starter.join().unwrap().unwrap();
        assert!(reached, "the child never stopped between fork and exec");
        assert!(free, "the starting child held the lock");
        assert!(status.success());
    }

    /// One holder per process, and checking a held lock never releases it.
    #[test]
    fn a_held_lock_excludes_this_process_and_others_until_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lane.lock");
        let held = lock(&path).unwrap().unwrap();
        assert!(lock(&path).unwrap().is_none());
        let other = path.clone();
        assert!(
            std::thread::spawn(move || lock(&other).unwrap().is_none())
                .join()
                .unwrap()
        );
        // A hard link is another path to the same file.
        let link = dir.path().join("alias.lock");
        fs::hard_link(&path, &link).unwrap();
        assert!(lock(&link).unwrap().is_none());
        // None of those checks released it.
        assert!(in_another_process(&path, "held"));
        drop(held);
        assert!(in_another_process(&path, "free"));
        assert!(lock(&link).unwrap().is_some());
    }

    #[test]
    fn a_lock_another_process_holds_is_not_ours_until_it_exits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lane.lock");
        let mut holder = probe(&path, "hold")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(holder.stdout.take().unwrap()).lines();
        assert!(lines.any(|l| l.unwrap() == "holding"));
        assert!(lock(&path).unwrap().is_none());
        drop(holder.stdin.take());
        assert!(holder.wait().unwrap().success());
        assert!(lock(&path).unwrap().is_some());
    }

    #[test]
    fn links_are_refused_and_new_lock_files_are_private() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lane.lock");
        drop(lock(&path).unwrap().unwrap());
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let link = dir.path().join("link.lock");
        symlink(&path, &link).unwrap();
        assert!(lock(&link).is_err());
    }
}
