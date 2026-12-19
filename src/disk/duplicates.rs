//! Duplicates require equal length, a matching BLAKE3 digest and an exact
//! byte comparison. Hash only sizes repeated in the index. For large files,
//! use a cheap head/tail check to avoid most full reads.
use super::{Id, Kind, Metric, Scan, native};
use crate::fs::File;
use crate::job::{Control, threads};
use serde::Serialize;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

const SAMPLE: usize = 16 * 1024;
const FULL: u64 = 256 * 1024;
const BUFFER: usize = 256 * 1024;

#[derive(Debug, Default, Serialize)]
pub struct Duplicates {
    pub groups: Vec<Group>,
    pub candidates: usize,
    pub compared: usize,
    pub unreadable_or_changed: usize,
    pub bytes_read: u64,
}

#[derive(Debug, Serialize)]
pub struct Group {
    pub files: Vec<Id>,
    pub size: u64,
    pub blake3: String,
}

#[derive(Ord, PartialOrd, Eq, PartialEq)]
struct Key {
    len: u64,
    hash: [u8; 32],
    id: Id,
}

impl Scan {
    fn unchanged(&self, id: Id, file: &File) -> io::Result<()> {
        let (volume, stamp, _) = native::file_info(file)?;
        if volume != self.volume || !self.node(id).stamp.same_file(stamp) {
            return Err(io::Error::other("File changed during comparison"));
        }
        Ok(())
    }

    fn digest(&self, id: Id, quick: bool, buffer: &mut [u8], ctl: &Control) -> io::Result<Key> {
        let mut file = self.open_file(id)?;
        let len = self.node(id).bytes(Metric::Logical);
        let mut hash = blake3::Hasher::new();
        if quick && len > FULL {
            file.read_exact(&mut buffer[..SAMPLE])?;
            file.seek(SeekFrom::End(-(SAMPLE as i64)))?;
            file.read_exact(&mut buffer[SAMPLE..2 * SAMPLE])?;
            hash.update(&buffer[..2 * SAMPLE]);
            ctl.add(0, 2 * SAMPLE as u64);
        } else {
            let mut left = len;
            while left > 0 {
                ctl.check()?;
                let n = left.min(buffer.len() as u64) as usize;
                file.read_exact(&mut buffer[..n])?;
                hash.update(&buffer[..n]);
                ctl.add(0, n as u64);
                left -= n as u64;
            }
        }
        self.unchanged(id, &file)?;
        ctl.add(1, 0);
        Ok(Key {
            len,
            hash: *hash.finalize().as_bytes(),
            id,
        })
    }

    fn compare(&self, left: Id, right: Id, data: &mut [u8], ctl: &Control) -> io::Result<bool> {
        let mut a = self.open_file(left)?;
        let mut b = self.open_file(right)?;
        let (x, y) = data.split_at_mut(data.len() / 2);
        let mut remaining = self.node(left).bytes(Metric::Logical);
        while remaining > 0 {
            ctl.check()?;
            let n = remaining.min(x.len() as u64) as usize;
            a.read_exact(&mut x[..n])?;
            b.read_exact(&mut y[..n])?;
            ctl.add(0, 2 * n as u64);
            if x[..n] != y[..n] {
                return Ok(false);
            }
            remaining -= n as u64;
        }
        self.unchanged(left, &a)?;
        self.unchanged(right, &b)?;
        Ok(true)
    }

    fn hash_files(&self, files: &[Id], quick: bool, ctl: &Control) -> io::Result<Vec<Key>> {
        #[cfg(target_arch = "wasm32")]
        let mut keys: Vec<_> = {
            let mut buf = vec![0; BUFFER];
            files
                .iter()
                .filter_map(|&id| self.digest(id, quick, &mut buf, ctl).ok())
                .collect()
        };
        #[cfg(not(target_arch = "wasm32"))]
        let next = AtomicUsize::new(0);
        #[cfg(not(target_arch = "wasm32"))]
        let mut keys = std::thread::scope(|scope| -> io::Result<Vec<Key>> {
            let mut workers = Vec::new();
            for i in 0..threads().min(files.len()).min(4) {
                let next = &next;
                workers.push(
                    std::thread::Builder::new()
                        .name(format!("hash-{i}"))
                        .spawn_scoped(scope, move || {
                            let mut keys = Vec::new();
                            let mut buf = vec![0; BUFFER];
                            while !ctl.stopped() {
                                let Some(&id) = files.get(next.fetch_add(1, Relaxed)) else {
                                    break;
                                };
                                if let Ok(key) = self.digest(id, quick, &mut buf, ctl) {
                                    keys.push(key);
                                }
                            }
                            keys
                        })?,
                );
            }
            let mut keys = Vec::with_capacity(files.len());
            for handle in workers {
                keys.extend(
                    handle
                        .join()
                        .map_err(|_| io::Error::other("Hash reader stopped"))?,
                );
            }
            Ok(keys)
        })?;
        ctl.check()?;
        keys.sort_unstable();
        Ok(keys)
    }

    pub fn duplicates(&self, minimum: u64, ctl: &Control) -> io::Result<Duplicates> {
        ctl.check()?;
        let mut result = Duplicates::default();
        let mut ids: Vec<_> = self
            .iter()
            .filter(|(_, n)| n.kind == Kind::File && n.bytes(Metric::Logical) >= minimum.max(1))
            .map(|(i, n)| (n.bytes(Metric::Logical), i))
            .collect();
        ids.sort_unstable();
        let mut candidates = Vec::new();
        for rows in ids.chunk_by(|a, b| a.0 == b.0).filter(|s| s.len() > 1) {
            candidates.extend(rows.iter().map(|s| s.1));
        }
        drop(ids);
        result.candidates = candidates.len();
        let quick = self.hash_files(&candidates, true, ctl)?;
        result.unreadable_or_changed = candidates.len() - quick.len();
        candidates.clear();
        let same = |a: &Key, b: &Key| a.len == b.len && a.hash == b.hash;
        for rows in quick
            .chunk_by(same)
            .filter(|s| s.len() > 1 && s[0].len > FULL)
        {
            candidates.extend(rows.iter().map(|row| row.id));
        }
        let full = self.hash_files(&candidates, false, ctl)?;
        result.unreadable_or_changed += candidates.len() - full.len();
        let mut buf = vec![0; 2 * BUFFER];
        for (prefix_pass, bucket) in [(true, quick.as_slice()), (false, full.as_slice())] {
            for rows in bucket.chunk_by(same).filter(|s| s.len() > 1) {
                ctl.check()?;
                let first = &rows[0];
                if first.len > FULL && prefix_pass {
                    continue;
                }
                let mut files = vec![first.id];
                for item in &rows[1..] {
                    ctl.check()?;
                    result.compared += 1;
                    match self.compare(first.id, item.id, &mut buf, ctl) {
                        Ok(true) => files.push(item.id),
                        _ => result.unreadable_or_changed += 1,
                    }
                }
                if files.len() > 1 {
                    files.sort_by_cached_key(|&id| self.path(id));
                    result.groups.push(Group {
                        files,
                        size: first.len,
                        blake3: blake3::Hash::from(first.hash).to_string(),
                    });
                }
            }
        }
        ctl.check()?;
        result.groups.sort_unstable_by_key(|g| {
            std::cmp::Reverse(g.size.saturating_mul((g.files.len() - 1) as u64))
        });
        result.bytes_read = ctl.progress().1;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::{Options, scan};
    use std::fs;
    #[test]
    fn verifies_duplicates_and_distinguishes_aliases_middle_differences_and_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut data = vec![7u8; 512 * 1024];
        for name in ["one", "two"] {
            fs::write(dir.join(name), &data).unwrap();
        }
        data[100_000] = 5;
        fs::write(dir.join("different"), &data).unwrap();
        fs::hard_link(dir.join("one"), dir.join("three")).unwrap();
        for name in ["a", "b", "c"] {
            fs::write(dir.join(name), "sample").unwrap();
        }
        let tree = scan(dir, Options::default(), &Control::default()).unwrap();
        fs::write(dir.join("c"), "changed").unwrap();
        let found = tree.duplicates(1, &Control::default()).unwrap();
        assert_eq!(found.groups.len(), 2);
        assert_eq!(found.candidates, 6);
        assert_eq!(found.unreadable_or_changed, 1);
        assert_eq!(found.groups[0].size, data.len() as u64);
        assert_eq!(found.groups[0].files.len(), 2);
        assert_eq!(found.groups[1].files.len(), 2);
        assert_eq!(found.groups[1].blake3, blake3::hash(b"sample").to_string());
    }
}
