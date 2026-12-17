//! Remembered folders for the interactive `cd`. One private text file per
//! user counts how often and how recently each folder was entered. Stored
//! paths are data: they are matched as text, checked again before use and
//! never evaluated. Losing the file only loses the shortcuts.
use crate::files::{invalid, read_limited, regular, unsafe_char};
use crate::state::{lock, private, root};
use std::{
    collections::HashSet,
    env,
    io::{self, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const HEADER: &str = "pirogue-folders 1";
const MAX_BYTES: usize = 512 * 1024;
const MAX_ENTRIES: usize = 2_000;
const MAX_PATH: usize = 4_096;
/// Ranks decay once their sum passes this total, as in zoxide.
const MAX_RANK: f64 = 10_000.0;
const HOUR: u64 = 3_600;
const ZOXIDE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
struct Entry {
    path: String,
    rank: f64,
    last: u64,
}

impl Entry {
    /// A visit in the last hour counts sixteen times one from last month.
    fn score(&self, now: u64) -> f64 {
        let age = now.saturating_sub(self.last);
        let weight = match age {
            a if a < HOUR => 4.0,
            a if a < 24 * HOUR => 2.0,
            a if a < 7 * 24 * HOUR => 0.5,
            _ => 0.25,
        };
        self.rank * weight
    }
}

fn valid(path: &str, rank: f64) -> bool {
    rank.is_finite()
        && rank > 0.0
        && rank <= MAX_RANK
        && path.len() <= MAX_PATH
        && Path::new(path).is_absolute()
        && !path.chars().any(unsafe_char)
}

/// Windows folders differ only by case or slash direction from their other spellings.
fn key(path: &str) -> String {
    if cfg!(windows) {
        path.to_lowercase().replace('/', "\\")
    } else {
        path.to_owned()
    }
}

/// Every lowercase word must appear in order. The last one must end inside
/// the final component, so `cd src` prefers `…/app/src` over `…/src/app`.
fn matches(path: &str, words: &[String]) -> bool {
    let path = key(&path.to_lowercase());
    let words: Vec<String> = words.iter().map(|w| key(w)).collect();
    let Some((last, rest)) = words.split_last() else {
        return false;
    };
    let Some(at) = path.rfind(last.as_str()) else {
        return false;
    };
    if path[at + last.len()..].contains(std::path::is_separator) {
        return false;
    }
    let mut head = &path[..at];
    for word in rest.iter().rev() {
        match head.rfind(word.as_str()) {
            Some(at) => head = &head[..at],
            None => return false,
        }
    }
    true
}

/// Best existing match first. `extra` only fills in folders Piro has not
/// counted itself. The folder the shell is already in never matches.
fn pick(
    mut own: Vec<Entry>,
    extra: Vec<Entry>,
    words: &[String],
    current: &Path,
    now: u64,
) -> Option<PathBuf> {
    let words: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
    if words.iter().any(String::is_empty) {
        return None;
    }
    let mut seen: HashSet<String> = own.iter().map(|e| key(&e.path)).collect();
    own.extend(extra.into_iter().filter(|e| seen.insert(key(&e.path))));
    let here = current.to_str().map(key);
    own.retain(|e| matches(&e.path, &words) && Some(key(&e.path)) != here);
    own.sort_by(|a, b| b.score(now).total_cmp(&a.score(now)));
    own.into_iter()
        .map(|e| PathBuf::from(e.path))
        .find(|p| p.is_dir())
}

fn count(entries: &mut Vec<Entry>, path: &str, now: u64) {
    let id = key(path);
    match entries.iter_mut().find(|e| key(&e.path) == id) {
        Some(e) => {
            e.rank += 1.0;
            e.last = now;
        }
        None => entries.push(Entry {
            path: path.to_owned(),
            rank: 1.0,
            last: now,
        }),
    }
    if entries.iter().map(|e| e.rank).sum::<f64>() > MAX_RANK {
        for e in entries.iter_mut() {
            e.rank *= 0.9;
        }
        // Aging never forgets the folder that was just entered.
        entries.retain(|e| e.rank >= 1.0 || key(&e.path) == id);
    }
    if entries.len() > MAX_ENTRIES {
        entries.sort_by(|a, b| b.score(now).total_cmp(&a.score(now)));
        entries.truncate(MAX_ENTRIES);
    }
}

/// The file as saved: the folder just entered and the best-scored others that fit
/// in [`MAX_BYTES`], so it always reads back.
fn render_within(entries: &mut Vec<Entry>, visited: &str, now: u64) -> String {
    let text = render(entries);
    if text.len() <= MAX_BYTES {
        return text;
    }
    let id = key(visited);
    entries.sort_by(|a, b| {
        (key(&b.path) == id)
            .cmp(&(key(&a.path) == id))
            .then(b.score(now).total_cmp(&a.score(now)))
    });
    let mut size = HEADER.len() + 1;
    let keep = entries
        .iter()
        .take_while(|e| {
            size += line(e).len();
            size <= MAX_BYTES
        })
        .count();
    entries.truncate(keep);
    render(entries)
}

fn line(e: &Entry) -> String {
    format!("{:.3}\t{}\t{}\n", e.rank, e.last, e.path)
}

/// `None` marks a file written by a newer Piro, which must be left alone.
/// Damaged lines are dropped. The file is a convenience, not a record.
fn parse(text: &str) -> Option<Vec<Entry>> {
    let mut lines = text.lines();
    match lines.next() {
        Some(HEADER) => {}
        Some(other) if other.starts_with("pirogue-folders ") => return None,
        _ => return Some(Vec::new()),
    }
    let entries = lines.filter_map(|line| {
        let mut fields = line.splitn(3, '\t');
        let rank: f64 = fields.next()?.parse().ok()?;
        let last: u64 = fields.next()?.parse().ok()?;
        let path = fields.next()?;
        valid(path, rank).then(|| Entry {
            path: path.to_owned(),
            rank,
            last,
        })
    });
    Some(entries.take(MAX_ENTRIES).collect())
}

fn render(entries: &[Entry]) -> String {
    let mut text = format!("{HEADER}\n");
    for e in entries {
        text.push_str(&line(e));
    }
    text
}

fn take<'a>(rest: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (head, tail) = rest.split_at_checked(n)?;
    *rest = tail;
    Some(head)
}

/// zoxide database version 3: a u32 version and u64 count, then for each
/// folder a u64 length, UTF-8 path, f64 rank and u64 last access time, all
/// little endian. Anything else yields nothing.
fn decode_zoxide(mut bytes: &[u8]) -> Option<Vec<Entry>> {
    let rest = &mut bytes;
    let word = |rest: &mut &[u8]| -> Option<u64> {
        Some(u64::from_le_bytes(take(rest, 8)?.try_into().ok()?))
    };
    if take(rest, 4)? != 3u32.to_le_bytes() {
        return None;
    }
    let count = word(rest)?;
    let mut entries = Vec::new();
    for _ in 0..count {
        let length = usize::try_from(word(rest)?).ok()?;
        let path = std::str::from_utf8(take(rest, length)?).ok()?;
        let rank = f64::from_bits(word(rest)?);
        let last = word(rest)?;
        if entries.len() < MAX_ENTRIES && valid(path, rank) {
            entries.push(Entry {
                path: path.to_owned(),
                rank,
                last,
            });
        }
    }
    rest.is_empty().then_some(entries)
}

fn zoxide_file() -> Option<PathBuf> {
    let absolute = |name: &str| {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let dir = absolute("_ZO_DATA_DIR").or_else(|| {
        #[cfg(windows)]
        let base = absolute("LOCALAPPDATA");
        #[cfg(target_os = "macos")]
        let base = crate::files::home().map(|h| h.join("Library/Application Support"));
        #[cfg(all(unix, not(target_os = "macos")))]
        let base = absolute("XDG_DATA_HOME")
            .or_else(|| crate::files::home().map(|h| h.join(".local/share")));
        base.map(|b| b.join("zoxide"))
    })?;
    Some(dir.join("db.zo"))
}

/// Folders already learned by zoxide in another shell. Read only.
fn zoxide() -> Vec<Entry> {
    zoxide_file()
        .and_then(|file| regular(&file).ok())
        .and_then(|file| read_limited(file, ZOXIDE_BYTES).ok())
        .and_then(|bytes| decode_zoxide(&bytes))
        .unwrap_or_default()
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub struct Places {
    dir: PathBuf,
    /// Also consult the zoxide database. Off in tests.
    shared: bool,
}

impl Places {
    pub fn local() -> io::Result<Self> {
        Ok(Self {
            dir: root()?.join("shell"),
            shared: true,
        })
    }

    /// A private store for tests. It never reads another program's data.
    #[cfg(test)]
    pub(super) fn at(dir: PathBuf) -> Self {
        Self { dir, shared: false }
    }

    fn file(&self) -> PathBuf {
        self.dir.join("folders-v1.tsv")
    }

    fn read(&self) -> io::Result<Vec<Entry>> {
        let bytes = match regular(&self.file()) {
            Ok(file) => read_limited(file, MAX_BYTES)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        parse(&String::from_utf8_lossy(&bytes))
            .ok_or_else(|| invalid("Remembered folders were saved by a newer Piro"))
    }

    /// Count one visit to a folder the shell has just entered.
    pub fn visit(&self, folder: &Path) -> io::Result<()> {
        let Some(path) = folder.to_str().filter(|s| valid(s, 1.0)) else {
            return Ok(());
        };
        let parent = self
            .dir
            .parent()
            .ok_or_else(|| invalid("Invalid state path"))?;
        private(parent, true)?;
        private(&self.dir, true)?;
        // Another tab may be saving. A missed count is harmless, a stalled
        // prompt is not.
        let lock_file = self.dir.join("write.lock");
        let mut guard = lock(&lock_file)?;
        for _ in 0..20 {
            if guard.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
            guard = lock(&lock_file)?;
        }
        let Some(_guard) = guard else {
            return Ok(());
        };
        let mut entries = self.read()?;
        let now = now();
        count(&mut entries, path, now);
        let text = render_within(&mut entries, path, now);
        let mut tmp = tempfile::NamedTempFile::new_in(&self.dir)?;
        tmp.write_all(text.as_bytes())?;
        tmp.persist(self.file()).map_err(|e| e.error)?;
        Ok(())
    }

    /// The best remembered folder whose path contains every word.
    pub fn find(&self, words: &[String], current: &Path) -> Option<PathBuf> {
        let extra = if self.shared { zoxide() } else { Vec::new() };
        pick(
            self.read().unwrap_or_default(),
            extra,
            words,
            current,
            now(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &Path, rank: f64, last: u64) -> Entry {
        Entry {
            path: path.to_str().unwrap().to_owned(),
            rank,
            last,
        }
    }
    fn words(s: &str) -> Vec<String> {
        s.split(' ').map(String::from).collect()
    }

    #[test]
    fn words_match_in_order_and_end_in_the_last_component() {
        let sep = std::path::MAIN_SEPARATOR;
        let path = format!("{sep}Work{sep}Hogwatch{sep}app{sep}src");
        for (query, expected) in [
            ("src", true),
            ("SRC", true),
            ("hog src", true),
            ("work hog sr", true),
            ("hogwatch", false), // not in the final component
            ("src hog", false),  // wrong order
            ("app src", true),
            ("missing", false),
        ] {
            let lowered: Vec<String> = words(query).iter().map(|w| w.to_lowercase()).collect();
            assert_eq!(matches(&path, &lowered), expected, "{query}");
        }
    }

    #[test]
    fn visits_rank_folders_and_missing_ones_are_skipped() {
        let root = tempfile::tempdir().unwrap();
        let places = Places {
            dir: root.path().join("state").join("shell"),
            shared: false,
        };
        let often = root.path().join("projects").join("hogwatch");
        let once = root.path().join("archive").join("hogwatch-old");
        let gone = root.path().join("removed").join("hogwatch-gone");
        for dir in [&often, &once, &gone] {
            std::fs::create_dir_all(dir).unwrap();
        }
        for _ in 0..3 {
            places.visit(&often).unwrap();
        }
        places.visit(&once).unwrap();
        for _ in 0..9 {
            places.visit(&gone).unwrap();
        }
        std::fs::remove_dir(&gone).unwrap();

        let here = root.path();
        assert_eq!(places.find(&words("hog"), here), Some(often.clone()));
        assert_eq!(places.find(&words("HOGWATCH"), here), Some(often.clone()));
        assert_eq!(places.find(&words("arch old"), here), Some(once.clone()));
        // Already there: offer the next best folder instead.
        assert_eq!(places.find(&words("hog"), &often), Some(once));
        assert_eq!(places.find(&words("nowhere"), here), None);
        assert_eq!(places.find(&[String::new()], here), None);

        let saved = std::fs::read_to_string(places.file()).unwrap();
        assert!(saved.starts_with("pirogue-folders 1\n"));
        assert_eq!(saved.lines().count(), 4);
        // A relative or unprintable path is never stored.
        places.visit(Path::new("relative")).unwrap();
        places.visit(&root.path().join("bad\u{202e}name")).unwrap();
        assert_eq!(places.read().unwrap().len(), 3);
    }

    #[test]
    fn recent_visits_outrank_stale_ones_and_ranks_decay() {
        let root = tempfile::tempdir().unwrap();
        let (old, new) = (root.path().join("old-app"), root.path().join("new-app"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        let now = 100 * 24 * HOUR;
        let own = vec![
            entry(&old, 6.0, now - 30 * 24 * HOUR),
            entry(&new, 1.0, now - 60),
        ];
        let found = pick(own.clone(), Vec::new(), &words("app"), root.path(), now);
        assert_eq!(found, Some(new.clone()));
        // An imported entry never overrides Piro's own count for a folder.
        let extra = vec![entry(&old, 9_000.0, now), entry(&new, 1.0, 0)];
        let found = pick(own, extra, &words("app"), root.path(), now);
        assert_eq!(found, Some(new.clone()));

        let mut entries = vec![entry(&old, 9_999.5, 1), entry(&new, 1.05, 1)];
        count(&mut entries, old.to_str().unwrap(), 2);
        assert_eq!(entries.len(), 1, "the faded folder is forgotten");
        assert!(entries[0].rank < 9_001.0 && entries[0].last == 2);
    }

    #[test]
    fn the_saved_list_always_fits_and_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let places = Places::at(dir.path().join("shell"));
        // Long folder names: well under MAX_ENTRIES of them would pass MAX_BYTES.
        let long = |i: usize| {
            let name = format!("{i:04}-{}", "x".repeat(3_000));
            std::env::temp_dir().join(name).to_str().unwrap().to_owned()
        };
        let now = now();
        let mut entries: Vec<Entry> = (0..400)
            .map(|i| Entry {
                path: long(i),
                rank: 1.0 + i as f64 / 1_000.0,
                last: now,
            })
            .collect();
        assert!(render(&entries).len() > MAX_BYTES);
        let text = render_within(&mut entries, "", now);
        assert!(text.len() <= MAX_BYTES);
        let read: Vec<String> = parse(&text).unwrap().into_iter().map(|e| e.path).collect();
        let kept: Vec<String> = entries.iter().map(|e| e.path.clone()).collect();
        assert_eq!(read, kept);
        // The best-scored folders are the ones kept.
        assert!(entries.iter().all(|e| e.rank > 1.2));
        // A file filled to a few bytes under the limit: one more visit must still fit.
        let base = std::env::temp_dir();
        let overhead = line(&Entry {
            path: String::new(),
            rank: 1.0,
            last: now,
        })
        .len();
        let mut full = Vec::new();
        let mut size = HEADER.len() + 1;
        let mut i = 0;
        while MAX_BYTES - size > 4_000 {
            let e = Entry {
                path: long(i),
                rank: 2.0,
                last: now,
            };
            size += line(&e).len();
            full.push(e);
            i += 1;
        }
        let prefix = base.join("y").to_str().unwrap().len() - 1;
        let room = MAX_BYTES - size - overhead - 5 - prefix;
        full.push(Entry {
            path: base.join("y".repeat(room)).to_str().unwrap().to_owned(),
            rank: 1.0,
            last: now,
        });
        let text = render(&full);
        assert_eq!(text.len(), MAX_BYTES - 5);
        std::fs::create_dir_all(dir.path().join("shell")).unwrap();
        std::fs::write(places.file(), &text).unwrap();
        places.visit(dir.path()).unwrap();
        assert!(
            places
                .read()
                .unwrap()
                .iter()
                .any(|e| Path::new(&e.path) == dir.path())
        );
    }

    #[test]
    fn aging_keeps_the_folder_just_entered() {
        let a = std::env::temp_dir().join("aging-a");
        let b = std::env::temp_dir().join("aging-b");
        let mut entries = vec![entry(&a, MAX_RANK, 0)];
        count(&mut entries, b.to_str().unwrap(), 1);
        assert!(entries.iter().any(|e| Path::new(&e.path) == b));
    }

    #[cfg(windows)]
    #[test]
    fn slashes_lean_either_way_on_windows() {
        let words = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        assert!(matches(r"C:\work\api", &words("work/api")));
        assert!(matches("C:/work/api", &words(r"work\api")));
        assert_eq!(key(r"C:\Work\Api"), key("c:/work/api"));
    }

    #[test]
    fn damaged_files_reset_and_newer_formats_stay_intact() {
        assert_eq!(parse("").unwrap(), Vec::new());
        assert_eq!(parse("\0\0\0\0").unwrap(), Vec::new());
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_str().unwrap();
        let text = format!(
            "{HEADER}\n2.500\t7\t{dir}\nnot a row\n-1\t7\t{dir}\nNaN\t7\t{dir}\n1\t7\trelative\n"
        );
        assert_eq!(parse(&text).unwrap(), vec![entry(root.path(), 2.5, 7)]);
        assert_eq!(parse(&render(&parse(&text).unwrap())), parse(&text));

        let places = Places {
            dir: root.path().join("shell"),
            shared: false,
        };
        std::fs::create_dir_all(&places.dir).unwrap();
        std::fs::write(places.file(), "pirogue-folders 2\nfuture\n").unwrap();
        assert!(places.visit(root.path()).is_err());
        assert_eq!(places.find(&words("x"), root.path()), None);
        let kept = std::fs::read_to_string(places.file()).unwrap();
        assert_eq!(kept, "pirogue-folders 2\nfuture\n");
    }

    #[test]
    fn zoxide_entries_are_decoded_strictly() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().to_str().unwrap();
        let mut db = 3u32.to_le_bytes().to_vec();
        db.extend(2u64.to_le_bytes());
        for (p, rank, last) in [(path, 12.5f64, 99u64), ("relative", 4.0, 1)] {
            db.extend((p.len() as u64).to_le_bytes());
            db.extend(p.as_bytes());
            db.extend(rank.to_le_bytes());
            db.extend(last.to_le_bytes());
        }
        assert_eq!(
            decode_zoxide(&db).unwrap(),
            vec![entry(root.path(), 12.5, 99)]
        );
        assert!(decode_zoxide(&db[..db.len() - 1]).is_none(), "truncated");
        let mut trailing = db.clone();
        trailing.push(0);
        assert!(decode_zoxide(&trailing).is_none());
        let mut version = db.clone();
        version[0] = 4;
        assert!(decode_zoxide(&version).is_none());
        let mut huge = 3u32.to_le_bytes().to_vec();
        huge.extend(u64::MAX.to_le_bytes());
        assert!(decode_zoxide(&huge).is_none());
        assert!(decode_zoxide(&[]).is_none());
    }
}
