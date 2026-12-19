//! The demo's state folder and locks. There is one page and one thread, so a lock only has to
//! notice that the same lane is already open in another tab.
use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static HELD: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

pub struct Locked(PathBuf);

impl Drop for Locked {
    fn drop(&mut self) {
        let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
        held.remove(&self.0);
    }
}

pub fn lock(path: &Path) -> io::Result<Option<Locked>> {
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    Ok(held
        .insert(path.to_owned())
        .then(|| Locked(path.to_owned())))
}

pub fn private(_path: &Path, _create: bool) -> io::Result<()> {
    Ok(())
}

pub fn root() -> io::Result<PathBuf> {
    Ok(Path::new(crate::web::HOME).join(".local/state/pirogue"))
}
