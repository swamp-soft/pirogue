//! One atomic document per user, optimistic edits, one kernel lock per open
//! lane. The lock lifetime defines ownership. A saved PID or title never does.
use super::{Entry, LIMIT, Lane, Phase, Pulse, Signal, Status, now_ms};
use crate::files::{invalid, read_limited, regular};
use crate::state::{Locked, lock, private};
use serde::{Deserialize, Serialize};
use std::{io, path::PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::{io::Write, thread, time::Duration};

#[cfg(any(unix, test))]
use std::fs;

const MAX_BYTES: usize = 2 * 1024 * 1024;
const CONFLICT: &str = "This lane changed in another window. Refresh and try again.";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    entries: Vec<Entry>,
}

impl Document {
    fn validate(&self) -> io::Result<()> {
        if self.version != 1 || self.entries.len() > LIMIT {
            return Err(invalid("Unknown lane file version or too many lanes"));
        }
        for (i, entry) in self.entries.iter().enumerate() {
            let lane = &entry.lane;
            lane.validate()?;
            let status = &entry.status;
            if (status.phase == Phase::Live
                && (status.run.len() != 32 || !status.run.bytes().all(|b| b.is_ascii_hexdigit())))
                || (status.phase != Phase::Live && !status.run.is_empty())
                || status
                    .pulse
                    .is_some_and(|p| p.progress.is_some_and(|n| n > 100))
            {
                return Err(invalid("Invalid lane state"));
            }
            for other in &self.entries[..i] {
                if other.lane.key == lane.key {
                    return Err(invalid("This key already belongs to a lane"));
                }
                if let (Some(a), Some(b)) = (&lane.session, &other.lane.session)
                    && lane.client == other.lane.client
                    && a.eq_ignore_ascii_case(b)
                {
                    return Err(invalid("This session is already assigned to another lane"));
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct Store(PathBuf);

impl Store {
    pub fn local() -> io::Result<Self> {
        Ok(Self(crate::state::root()?.join("lanes")))
    }

    fn path(&self) -> PathBuf {
        self.0.join("workspace-v1.json")
    }
    fn prepare(&self, create: bool) -> io::Result<()> {
        private(
            self.0
                .parent()
                .ok_or_else(|| invalid("Invalid state path"))?,
            create,
        )?;
        private(&self.0, create)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if fs::symlink_metadata(&self.0)?.mode() & 0o077 != 0 {
                return Err(invalid("The lanes directory must be private (mode 700)"));
            }
        }
        Ok(())
    }
    fn read(&self) -> io::Result<Document> {
        let bytes = match regular(&self.path()) {
            Ok(f) => read_limited(f, MAX_BYTES)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(Document {
                    version: 1,
                    entries: vec![],
                });
            }
            Err(e) => return Err(e),
        };
        let doc: Document = serde_json::from_slice(&bytes)
            .map_err(|_| invalid("The local lane file is unreadable. It has been left intact."))?;
        doc.validate()?;
        Ok(doc)
    }

    fn update<T>(&self, f: impl FnOnce(&mut Vec<Entry>) -> io::Result<T>) -> io::Result<T> {
        self.prepare(true)?;
        let path = self.0.join("write.lock");
        #[cfg(target_arch = "wasm32")]
        let guard = lock(&path)?;
        #[cfg(not(target_arch = "wasm32"))]
        let mut guard = lock(&path)?;
        #[cfg(not(target_arch = "wasm32"))]
        for _ in 0..50 {
            if guard.is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
            guard = lock(&path)?;
        }
        let _guard = guard.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::WouldBlock,
                "Another lane edit is in progress",
            )
        })?;
        let mut doc = self.read()?;
        let value = f(&mut doc.entries)?;
        doc.validate()?;
        let bytes = serde_json::to_vec(&doc).map_err(io::Error::other)?;
        if bytes.len() > MAX_BYTES {
            return Err(invalid("The lane file is full"));
        }
        self.persist(&bytes)?;
        Ok(value)
    }
    #[cfg(target_arch = "wasm32")]
    fn persist(&self, bytes: &[u8]) -> io::Result<()> {
        crate::fs::write(self.path(), bytes)
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn persist(&self, bytes: &[u8]) -> io::Result<()> {
        let mut tmp = tempfile::NamedTempFile::new_in(&self.0)?;
        tmp.write_all(bytes)?;
        tmp.as_file().sync_all()?;
        crate::files::replace(tmp, &self.path())?;
        #[cfg(unix)]
        std::fs::File::open(&self.0)?.sync_all()?;
        Ok(())
    }
    fn guard_path(&self, id: &str) -> PathBuf {
        self.0.join(format!("lane-{id}.lock"))
    }
    fn acquire(&self, id: &str) -> io::Result<Locked> {
        lock(&self.guard_path(id))?
            .ok_or_else(|| invalid("This lane is open. Focus its existing tab first."))
    }
    pub fn list(&self) -> io::Result<Vec<Entry>> {
        if let Err(e) = self.prepare(false) {
            if e.kind() == io::ErrorKind::NotFound {
                return Ok(vec![]);
            }
            return Err(e);
        }
        let mut rows = self.read()?.entries;
        for row in &mut rows {
            if row.status.phase == Phase::Live && lock(&self.guard_path(&row.lane.key))?.is_some() {
                row.status.phase = Phase::Interrupted;
                row.status.run.clear();
            }
        }
        Ok(rows)
    }

    pub fn save(&self, expected: Option<&Lane>, next: &Lane) -> io::Result<()> {
        next.validate()?;
        self.update(|rows| {
            let room = rows.len() < LIMIT;
            match (rows.iter_mut().find(|e| e.lane.key == next.key), expected) {
                (None, None) if room => rows.push(Entry {
                    lane: next.clone(),
                    status: Status::default(),
                }),
                (None, None) => return Err(invalid("The workspace is full (64 lanes)")),
                (Some(_), None) => return Err(invalid("This key already belongs to a lane")),
                (Some(e), Some(old)) if &e.lane == old => {
                    if !old.same_target(next) {
                        let _guard = self.acquire(&next.key)?;
                        e.status = Status::default();
                    }
                    e.lane = next.clone();
                }
                _ => return Err(invalid(CONFLICT)),
            }
            Ok(())
        })
    }

    pub fn remove(&self, expected: &Lane) -> io::Result<()> {
        expected.validate()?;
        self.update(|rows| {
            let pos = rows
                .iter()
                .position(|e| &e.lane == expected)
                .ok_or_else(|| invalid(CONFLICT))?;
            let _guard = self.acquire(&expected.key)?;
            rows.remove(pos);
            Ok(())
        })
    }

    /// Require the same snapshot the user reviewed. A later run, even a brief
    /// one, invalidates that decision. Recover only after explicit review.
    pub fn begin(&self, expected: &Entry) -> io::Result<Lease> {
        expected.lane.validate()?;
        let mut seed = [0; 16];
        getrandom::fill(&mut seed).map_err(|_| invalid("Cannot generate a lane run ID"))?;
        let bytes = u128::from_ne_bytes(seed);
        let run = format!("{bytes:032x}");
        let key = expected.lane.key.clone();
        let guard = self.update(|rows| {
            let e = rows
                .iter_mut()
                .find(|e| e.lane == expected.lane)
                .ok_or_else(|| invalid(CONFLICT))?;
            let guard = self.acquire(&key)?;
            let mut seen = e.status.clone();
            if seen.phase == Phase::Live {
                seen.phase = Phase::Interrupted;
                seen.run.clear();
            }
            if seen != expected.status {
                return Err(invalid(CONFLICT));
            }
            e.status = Status {
                phase: Phase::Live,
                started_ms: Some(now_ms()),
                run: run.clone(),
                ..Default::default()
            };
            Ok(guard)
        })?;
        Ok(Lease {
            store: self.clone(),
            key,
            run,
            _guard: guard,
        })
    }

    fn apply(&self, key: &str, run: &str, f: impl FnOnce(&mut Status)) -> io::Result<()> {
        let id = super::key(key)?;
        self.update(|rows| {
            let e = rows
                .iter_mut()
                .find(|e| e.lane.key == id && e.status.phase == Phase::Live && e.status.run == run)
                .ok_or_else(|| invalid("The lane has ended or has a newer run"))?;
            f(&mut e.status);
            Ok(())
        })
    }

    pub(super) fn notify(
        &self,
        id: &str,
        run: &str,
        signal: Signal,
        progress: Option<u8>,
    ) -> io::Result<()> {
        let id = super::key(id)?;
        self.prepare(false)?;
        if lock(&self.guard_path(&id))?.is_some() {
            return Err(invalid("This lane is no longer connected"));
        }
        self.apply(&id, run, |s| {
            s.pulse = Some(Pulse {
                signal,
                progress,
                at_ms: now_ms(),
            })
        })
    }
}

pub struct Lease {
    store: Store,
    key: String,
    run: String,
    _guard: Locked,
}

impl Store {
    /// Take over a live run from the Pirogue that handed this terminal over.
    /// The run ID stays the same, so the agent's `PIROGUE_RUN` keeps working.
    /// The previous owner releases the guard as it exits, so wait briefly.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn resume(&self, key: &str, run: &str, wait: std::time::Duration) -> io::Result<Lease> {
        let id = super::key(key)?;
        let deadline = std::time::Instant::now() + wait;
        let guard = loop {
            if let Some(guard) = lock(&self.guard_path(&id))? {
                break guard;
            }
            if std::time::Instant::now() >= deadline {
                return Err(invalid("The previous Pirogue still holds this lane"));
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        let rows = self.read()?.entries;
        let live = rows
            .iter()
            .find(|e| e.lane.key == id)
            .is_some_and(|e| e.status.phase == Phase::Live && e.status.run == run);
        if !live {
            return Err(invalid("This lane run ended during the restart"));
        }
        Ok(Lease {
            store: self.clone(),
            key: id,
            run: run.to_owned(),
            _guard: guard,
        })
    }
}

impl Lease {
    pub fn key(&self) -> &str {
        &self.key
    }
    pub fn run(&self) -> &str {
        &self.run
    }
    pub(crate) fn env(&self) -> [(&'static str, &str); 2] {
        [("PIROGUE_LANE", &self.key), ("PIROGUE_RUN", &self.run)]
    }

    /// A dropped lease without a recorded outcome is classified as interrupted.
    pub fn end(self, phase: Phase, code: Option<i32>) -> io::Result<()> {
        if !matches!(phase, Phase::Exited | Phase::Closed | Phase::Interrupted) {
            return Err(invalid("Invalid terminal outcome"));
        }
        self.store.apply(&self.key, &self.run, |s| {
            s.phase = phase;
            s.ended_ms = Some(now_ms());
            s.code = code;
            s.run.clear();
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, Store, Lane) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store(dir.path().join("private/lanes"));
        let lane = Lane::new("test".into(), dir.path().to_owned());
        store.save(None, &lane).unwrap();
        (dir, store, lane)
    }

    #[test]
    fn a_restarted_pirogue_takes_over_the_same_run() {
        let (_dir, store, _lane) = fixture();
        let first = store.list().unwrap().remove(0);
        let lease = store.begin(&first).unwrap();
        let (key, run) = (lease.key().to_owned(), lease.run().to_owned());
        let wait = std::time::Duration::from_millis(60);
        assert!(store.resume(&key, &run, wait).is_err(), "still held");
        // The old Pirogue exits without recording an outcome.
        drop(lease);
        assert!(store.resume(&key, "another-run", wait).is_err());
        let resumed = store.resume(&key, &run, wait).unwrap();
        assert_eq!(resumed.run(), run);
        assert_eq!(store.list().unwrap().remove(0).status.phase, Phase::Live);
        store
            .notify("test", &run, Signal::Waiting, Some(40))
            .unwrap();
        resumed.end(Phase::Exited, Some(0)).unwrap();
        assert!(
            store.resume(&key, &run, wait).is_err(),
            "an ended run stays ended"
        );
    }

    #[test]
    fn editing_and_deleting_are_compare_and_swap() {
        let (_dir, store, old) = fixture();
        let mut next = old.clone();
        next.color = Some([255, 0, 255]);
        store.save(Some(&old), &next).unwrap();
        assert!(store.save(Some(&old), &old).is_err());
        assert!(store.remove(&old).is_err());
        assert_eq!(store.list().unwrap()[0].lane, next);
        store.remove(&next).unwrap();
        assert!(store.list().unwrap().is_empty());
    }

    #[test]
    fn an_open_run_is_unique_bindings_are_stable_and_late_updates_are_rejected() {
        let (_dir, store, lane) = fixture();
        let first = store.list().unwrap().remove(0);
        let lease = store.begin(&first).unwrap();
        let run = lease.run.clone();
        assert!(store.begin(&first).is_err());
        assert!(store.remove(&lane).is_err());
        let mut edit = lane.clone();
        edit.client = super::super::Client::Codex;
        assert!(store.save(Some(&lane), &edit).is_err());
        edit.client = lane.client;
        edit.color = Some([8, 9, 255]);
        store.save(Some(&lane), &edit).unwrap();
        store
            .notify("test", &run, Signal::Waiting, Some(89))
            .unwrap();
        let status = store.list().unwrap().remove(0).status;
        assert_eq!(status.phase, Phase::Live);
        assert_eq!(status.pulse.unwrap().progress, Some(89));
        drop(lease);
        let gap = store.list().unwrap().remove(0);
        assert_eq!(gap.status.phase, Phase::Interrupted);
        let second = store.begin(&gap).unwrap();
        assert!(store.notify("test", &run, Signal::Done, Some(100)).is_err());
        second.end(Phase::Exited, Some(-1)).unwrap();
        let latest = store.list().unwrap().remove(0);
        assert_eq!(latest.lane.color, edit.color);
        assert_eq!(latest.status.label(), "Failed");
        assert!(latest.status.pulse.is_none());
        assert!(store.begin(&gap).is_err());
    }

    #[test]
    fn an_edit_replaces_the_file_while_another_window_lists_it() {
        let (_dir, store, old) = fixture();
        // `list` in another window or process holds this handle while it reads.
        let reader = regular(&store.path()).unwrap();
        let mut next = old.clone();
        next.color = Some([1, 2, 3]);
        store.save(Some(&old), &next).unwrap();
        drop(reader);
        assert_eq!(store.list().unwrap()[0].lane, next);
    }

    #[test]
    fn unknown_files_are_never_rewritten() {
        let (_dir, store, lane) = fixture();
        for bad in [
            r#"{"version":2,"entries":[]}"#,
            "{",
            r#"{"version":1,"entries":[],"more":{}}"#,
        ] {
            fs::write(store.path(), bad).unwrap();
            assert!(store.save(None, &lane).is_err());
            assert_eq!(fs::read_to_string(store.path()).unwrap(), bad);
        }
    }

    #[test]
    fn one_session_cannot_be_bound_to_two_lanes() {
        let (_dir, store, old) = fixture();
        let mut lane = old.clone();
        lane.client = super::super::Client::Agy;
        lane.session = Some(super::super::synthetic_id());
        store.save(Some(&old), &lane).unwrap();
        lane.key = "another".to_string();
        assert!(store.save(None, &lane).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn private_files_and_no_symlink_writes() {
        use std::os::unix::fs::{MetadataExt, symlink};
        let (dir, store, lane) = fixture();
        assert_eq!(fs::metadata(store.path()).unwrap().mode() & 0o777, 0o600);
        let other = dir.path().join("other");
        fs::rename(store.path(), &other).unwrap();
        symlink(&other, store.path()).unwrap();
        assert!(store.remove(&lane).is_err());
    }
}
