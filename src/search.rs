//! Parallel, bounded search for the CLI and the workbench. Each worker keeps
//! a reusable input slab. Whole slabs without a literal match skip line parsing.
use crate::clock::Instant;
use crate::files::{clean_text, directory, invalid, is_link, open_enumerated};
use crate::fs;
use crate::job::{Control, threads};
#[cfg(not(target_arch = "wasm32"))]
use ignore::{WalkBuilder, WalkState};
use memchr::{memchr, memchr_iter, memmem::Finder, memrchr};
use regex::bytes::{Regex, RegexBuilder};
use serde::Serialize;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed},
};

const BLOCK: usize = 256 * 1024;
const MAX_LINE: usize = 2 * 1024 * 1024;
const MAX_RESULTS: usize = 50_000;
const SNIPPET: usize = 320;

#[derive(Clone, Debug)]
pub struct Query {
    pub text: String,
    pub files: bool,
    pub regex: bool,
    pub ignore_case: bool,
    pub hidden: bool,
    pub no_ignore: bool,
    pub max_bytes: u64,
    pub limit: usize,
    pub workers: usize,
}

impl Default for Query {
    fn default() -> Self {
        Self {
            text: String::new(),
            files: false,
            regex: false,
            ignore_case: false,
            hidden: false,
            no_ignore: false,
            max_bytes: 128 << 20,
            limit: 1000,
            workers: threads(),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Hit {
    #[serde(serialize_with = "crate::files::serialize_path")]
    pub path: PathBuf,
    /// One-based source position. Columns are byte offsets in the matched line.
    pub line: Option<u64>,
    pub column: Option<usize>,
    pub preview: String,
}

#[derive(Default, Debug, Serialize)]
pub struct Results {
    pub hits: Vec<Hit>,
    pub files: u64,
    pub bytes: u64,
    pub skipped: u64,
    pub errors: u64,
    pub long_lines: u64,
    pub truncated: bool,
    pub elapsed_ms: u128,
}

#[derive(Clone)]
enum Matcher {
    Literal(std::sync::Arc<Finder<'static>>),
    Regex { re: Regex, whole_slab_check: bool },
}

impl Matcher {
    fn compile(q: &Query) -> io::Result<Self> {
        if q.text.is_empty() || q.text.len() > 4096 || q.text.contains(['\r', '\n', '\0']) {
            return Err(invalid("Search needs a single line of 1 to 4096 bytes"));
        }
        if !(1..=MAX_RESULTS).contains(&q.limit)
            || !(1..=32).contains(&q.workers)
            || q.max_bytes == 0
        {
            return Err(invalid(
                "Use 1–50000 hits, 1–32 threads and a positive file size limit",
            ));
        }
        if !q.regex && !q.ignore_case {
            return Ok(Self::Literal(std::sync::Arc::new(
                Finder::new(q.text.as_bytes()).into_owned(),
            )));
        }
        let expr = if q.regex {
            q.text.clone()
        } else {
            regex::escape(&q.text)
        };
        // If a pattern has no assertions, a match in any line implies a
        // match somewhere in its slab. Anchors and word boundaries require
        // the original line context, including CRLF trimming.
        let whole_slab_check = regex_syntax::ParserBuilder::new()
            .utf8(false)
            .case_insensitive(q.ignore_case)
            .build()
            .parse(&expr)
            .is_ok_and(|hir| hir.properties().look_set().is_empty());
        RegexBuilder::new(&expr)
            .size_limit(8 << 20)
            .dfa_size_limit(2 << 20)
            .case_insensitive(q.ignore_case)
            .build()
            .map(|re| Self::Regex {
                re,
                whole_slab_check,
            })
            .map_err(|e| invalid(e.to_string()))
    }

    fn position(&self, line: &[u8]) -> Option<usize> {
        match self {
            Self::Literal(f) => f.find(line),
            Self::Regex { re, .. } => re.find(line).map(|m| m.start()),
        }
    }
}

/// The search column is a byte offset. Move clipped edges back by at most
/// three continuation bytes. Avoid validating an entire multi-MiB line to
/// render a short preview, and keep genuinely invalid input lossy.
fn snippet(text: &[u8], col: usize) -> String {
    let boundary = |mut pos: usize| {
        let min = pos.saturating_sub(3);
        while pos > min && text.get(pos).is_some_and(|b| b & 0xc0 == 0x80) {
            pos -= 1;
        }
        pos
    };
    let start = boundary(col.saturating_sub(SNIPPET / 3));
    let stop = boundary(text.len().min(start + SNIPPET));
    let mut s = clean_text(&String::from_utf8_lossy(&text[start..stop]).replace('\t', "    "));
    if start > 0 {
        s.insert(0, '…');
    }
    if stop < text.len() {
        s.push('…');
    }
    s
}

#[derive(Default)]
struct Collector {
    hits: Mutex<Vec<Hit>>,
    accepted: AtomicUsize,
    errors: AtomicU64,
    skipped: AtomicU64,
    long: AtomicU64,
    full: AtomicBool,
}

struct Run<'a> {
    out: &'a Collector,
    q: &'a Query,
    ctl: &'a Control,
}

impl Run<'_> {
    fn stopped(&self) -> bool {
        self.out.full.load(Relaxed) || self.ctl.stopped()
    }

    fn hit(&self, path: &Path, line: Option<(u64, usize, &[u8])>) {
        if self.out.accepted.fetch_add(1, Relaxed) >= self.q.limit {
            self.out.full.store(true, Relaxed);
            return;
        }
        let (line, column, preview) = line.map_or((None, None, String::new()), |(n, col, text)| {
            (Some(n), Some(col + 1), snippet(text, col))
        });
        self.out
            .hits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Hit {
                path: path.to_path_buf(),
                line,
                column,
                preview,
            });
    }

    fn visit(&self, path: &Path, worker: &mut Worker) -> io::Result<()> {
        if self.q.files {
            self.ctl.add(1, 0);
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if worker.matcher.position(name.as_bytes()).is_some() {
                self.hit(path, None);
            }
            return Ok(());
        }
        let (file, size) = open_enumerated(path)?;
        if size > self.q.max_bytes {
            self.out.skipped.fetch_add(1, Relaxed);
            return Ok(());
        }
        self.ctl.add(1, 0);
        worker.scan(self, path, file.take(size))
    }
}

struct Worker {
    matcher: Matcher,
    slab: Vec<u8>,
    partial: Vec<u8>,
}

impl Worker {
    fn new(matcher: Matcher) -> Self {
        Self {
            matcher,
            slab: vec![0; BLOCK],
            partial: Vec::new(),
        }
    }

    fn scan(&mut self, run: &Run<'_>, path: &Path, mut input: impl Read) -> io::Result<()> {
        self.partial.clear();
        let mut dropping = false;
        let mut n = 1;
        let inspect = |n, line: &[u8]| {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if let Some(i) = self.matcher.position(line) {
                run.hit(path, Some((n, i, line)));
            }
        };
        while !run.stopped() {
            let read = match input.read(&mut self.slab) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                other => other?,
            };
            if read == 0 {
                if !dropping && !self.partial.is_empty() {
                    inspect(n, &self.partial);
                }
                break;
            }
            run.ctl.add(0, read as u64);
            let mut chunk = &self.slab[..read];
            if memchr(0, chunk).is_some() {
                run.out.skipped.fetch_add(1, Relaxed);
                break;
            }
            // Finish a split record first, including the split CR/LF case.
            if dropping || !self.partial.is_empty() {
                let split = memchr(b'\n', chunk);
                let head = &chunk[..split.unwrap_or(chunk.len())];
                if !dropping {
                    if self.partial.len() + head.len() > MAX_LINE {
                        run.out.long.fetch_add(1, Relaxed);
                        self.partial.clear();
                        dropping = true;
                    } else {
                        self.partial.extend_from_slice(head);
                    }
                }
                let Some(end) = split else { continue };
                if !dropping {
                    inspect(n, &self.partial);
                }
                n += 1;
                self.partial.clear();
                dropping = false;
                chunk = &chunk[end + 1..];
            }
            let Some(end) = memrchr(b'\n', chunk) else {
                self.partial.extend_from_slice(chunk);
                continue;
            };
            let (lines, tail) = chunk.split_at(end + 1);
            self.partial.extend_from_slice(tail);
            let can_skip = match &self.matcher {
                Matcher::Literal(f) => f.find(lines).is_none(),
                Matcher::Regex {
                    re,
                    whole_slab_check,
                } => *whole_slab_check && !re.is_match(lines),
            };
            if can_skip {
                n += memchr_iter(b'\n', lines).count() as u64;
                continue;
            }
            let mut start = 0;
            for end in memchr_iter(b'\n', lines) {
                if run.stopped() {
                    break;
                }
                inspect(n, &lines[start..end]);
                start = end + 1;
                n += 1;
            }
        }
        Ok(())
    }
}

/// The walk below, over the browser demo's in-memory files. `ignore` can match rules there, but
/// its walker reads a real disk.
#[cfg(target_arch = "wasm32")]
fn walk(
    run: &Run<'_>,
    dir: &Path,
    rules: &mut Vec<ignore::gitignore::Gitignore>,
    worker: &mut Worker,
) {
    let mut builder = ignore::gitignore::GitignoreBuilder::new(dir);
    if !run.q.no_ignore
        && let Ok(text) = fs::read_to_string(dir.join(".gitignore"))
    {
        for line in text.lines() {
            let _ = builder.add_line(None, line);
        }
    }
    let count = rules.len();
    rules.extend(builder.build());
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        if run.stopped() {
            break;
        }
        let (path, name) = (entry.path(), entry.file_name());
        let folder = entry.file_type().is_ok_and(|t| t.is_dir());
        let hidden = name.as_encoded_bytes().starts_with(b".") && !run.q.hidden;
        let ignored = rules.iter().rev().map(|r| r.matched(&path, folder));
        if hidden || name == ".git" || ignored.into_iter().any(|m| m.is_ignore()) {
            continue;
        }
        if folder {
            walk(run, &path, rules, worker);
        } else if run.visit(&path, worker).is_err() {
            run.out.errors.fetch_add(1, Relaxed);
        }
    }
    rules.truncate(count);
}

/// Stop as soon as one more hit than the limit is observed. Results are
/// sorted after collection. A capped parallel search returns a subset.
pub fn search(root: &Path, query: &Query, control: &Control) -> io::Result<Results> {
    let start = Instant::now();
    let matcher = Matcher::compile(query)?;
    control.check()?;
    let out = Collector::default();
    let run = Run {
        out: &out,
        q: query,
        ctl: control,
    };
    let meta = fs::symlink_metadata(root)?;
    if is_link(&meta) {
        return Err(invalid("Search roots must not be links or reparse points"));
    }
    if meta.is_file() {
        run.visit(root, &mut Worker::new(matcher))?;
    } else {
        #[cfg(target_arch = "wasm32")]
        walk(
            &run,
            &directory(root)?,
            &mut Vec::new(),
            &mut Worker::new(matcher),
        );
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut walk = WalkBuilder::new(directory(root)?);
            walk.standard_filters(!query.no_ignore)
                .parents(false)
                .git_global(false)
                .require_git(false)
                .hidden(!query.hidden)
                .follow_links(false)
                .same_file_system(true)
                .threads(query.workers)
                .filter_entry(|e| {
                    let include = e.depth() == 0 || e.file_name() != ".git";
                    #[cfg(windows)]
                    let include = include
                        && (!e.file_type().is_some_and(|t| t.is_dir())
                            || e.path().symlink_metadata().is_ok_and(|m| !is_link(&m)));
                    include
                });
            walk.build_parallel().run(|| {
                let mut worker = Worker::new(matcher.clone());
                let run = &run;
                Box::new(move |result| {
                    if run.stopped() {
                        return WalkState::Quit;
                    }
                    let failed = match result {
                        Ok(e) if e.file_type().is_some_and(|kind| kind.is_file()) => {
                            run.visit(e.path(), &mut worker).is_err()
                        }
                        Ok(_) => false,
                        Err(_) => true,
                    };
                    if failed {
                        run.out.errors.fetch_add(1, Relaxed);
                    }
                    WalkState::Continue
                })
            });
        }
    }
    control.check()?;
    let mut hits = out.hits.into_inner().unwrap_or_else(|e| e.into_inner());
    hits.sort_unstable_by(|a, b| a.path.cmp(&b.path).then(a.line.cmp(&b.line)));
    let (files, bytes) = control.progress();
    Ok(Results {
        hits,
        files,
        bytes,
        skipped: out.skipped.into_inner(),
        errors: out.errors.into_inner(),
        long_lines: out.long.into_inner(),
        truncated: out.full.into_inner(),
        elapsed_ms: start.elapsed().as_millis(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn preview_edges_never_split_valid_utf8() {
        for glyph in ["é", "바", "🛶"] {
            for pad in 0..4 {
                let prefix = glyph.repeat(242) + &"x".repeat(pad);
                let text = format!("{prefix}needle{}", glyph.repeat(300));
                let view = snippet(text.as_bytes(), prefix.len());
                assert!(view.starts_with('…') && view.ends_with('…'));
                assert!(view.contains("needle") && !view.contains('�'));
                assert!(view.len() <= SNIPPET + 6);
            }
        }
        assert_eq!(snippet(b"\xffX", 1), "�X");
        assert_eq!(snippet(&[], 0), "");
    }

    fn query(text: &str) -> Query {
        Query {
            text: text.into(),
            workers: 2,
            ..Default::default()
        }
    }

    #[test]
    fn honors_ignore_hidden_binary_and_line_endings() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        fs::write(p.join(".gitignore"), "skip\n").unwrap();
        fs::write(p.join("skip"), "needle").unwrap();
        fs::write(p.join(".hidden"), "needle").unwrap();
        // Even --hidden --no-ignore skips a nested repository's metadata.
        fs::create_dir_all(p.join("nested/.git")).unwrap();
        fs::write(p.join("nested/.git/config"), "needle").unwrap();
        fs::write(p.join("binary"), "needle\0").unwrap();
        fs::write(p.join("a"), "nEeDLE\r\nx needle\nneedle").unwrap();
        let mut q = query("needle");
        let result = search(p, &q, &Control::default()).unwrap();
        assert_eq!(result.hits.len(), 2);
        assert_eq!(result.hits[0].column, Some(3));
        assert_eq!(result.hits[1].line, Some(3));
        assert_eq!(result.skipped, 1);
        q.ignore_case = true;
        q.regex = true;
        q.text = "^needle$".into();
        q.hidden = true;
        q.no_ignore = true;
        assert_eq!(search(p, &q, &Control::default()).unwrap().hits.len(), 4);
    }

    #[test]
    fn boundary_match_long_record_and_following_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("boundary");
        let mut s = "z\n".repeat(BLOCK / 2 - 1);
        s.push_str("needle\n");
        s.push_str(&"x".repeat(MAX_LINE + 1));
        s.push_str("needle\nneedle\n");
        fs::write(&path, s).unwrap();
        let result = search(&path, &query("needle"), &Control::default()).unwrap();
        assert_eq!(result.hits.len(), 2);
        assert_eq!(result.long_lines, 1);
        assert_eq!(result.hits[1].line, Some((BLOCK / 2 + 2) as u64));
    }

    #[test]
    fn regex_prefilter_preserves_line_context() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample");
        fs::write(&path, b"abc\n12\r\nXYZ\n12\n").unwrap();
        for expr in [
            r"\A12\z",
            r"^12$",
            r"\b12\b",
            r"1\d",
            r"(?s)1.*2",
            r"(?-u:12)",
        ] {
            let mut q = query(expr);
            q.regex = true;
            let r = search(&path, &q, &Control::default()).unwrap();
            assert_eq!(
                r.hits.iter().filter_map(|m| m.line).collect::<Vec<_>>(),
                [2, 4],
                "{expr}"
            );
        }
    }

    #[test]
    fn enforces_cap_and_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let mut q = query("x");
        q.limit = 2;
        for i in 0..20 {
            fs::write(dir.path().join(format!("x{i}")), "x\nx").unwrap();
        }
        let ctl = Control::default();
        let result = search(dir.path(), &q, &ctl).unwrap();
        assert!(result.truncated);
        assert_eq!(result.hits.len(), 2);
        ctl.cancel();
        assert!(search(dir.path(), &q, &ctl).is_err());
        q.files = true;
        assert_eq!(
            search(dir.path(), &q, &Control::default())
                .unwrap()
                .hits
                .len(),
            2
        );
        q.regex = true;
        q.text = "[".into();
        assert!(search(dir.path(), &q, &Control::default()).is_err());
    }
}
