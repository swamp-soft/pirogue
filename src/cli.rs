use crate::{
    apps::{self, Sort},
    disk::{self, Metric, ROOT, cleanup},
    files::{bytes, clean, counted, date, invalid, label},
    job::Control,
    search::{self, Query},
};
use serde_json::json;
use std::ffi::{OsStr, OsString};
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

const HELP: &str = "piro   terminal tools

  piro lane --help           Manage saved agent lanes and report progress
  piro shell                 Start the interactive native shell
  piro paste-image FILE.png   Save a clipboard image to a new local PNG
  piro grep PATTERN [ROOT]    Search regular text files, one hit per line
  piro find PATTERN [ROOT]    Search filenames
    -i  ignore case    -r  regex    --hidden    --no-ignore
    --limit N   --max-mib N   --threads N   --json   --jsonl
  piro disk ROOT             Largest files and directories by reported allocation
    --logical   --top N   --duplicates   --min-kib N   --threads N   --max-entries N   --json
  piro apps [WORDS]          Search name, version, publisher and package
    --sort name|publisher|size|disk|gap|first|updated|used   --asc   --desc
    --filter all|large|missing-size|measurable|measured|gap|older|unknown-use|recent
    --measure   --top N   --json
  piro clean                 List recognized local cache and temporary folders
  piro clean NUMBER          Preview up to 512 large files older than 14 days
    --days N   --json   --review   --recovery (Windows, with --review)
  piro recovery              List Windows Recovery files
    --restore KEY   --purge KEY   --json
  piro --list-themes          List shared presets and the themes folder
  piro --export-theme ID FILE.ini
  piro --version

Cleanup defaults to preview. --review requires a terminal and the exact review code.
Only an explicit recovery purge can permanently remove a saved payload.";

struct Args<'a> {
    iter: std::slice::Iter<'a, OsString>,
    literal: bool,
}

impl<'a> Args<'a> {
    fn new(args: &'a [OsString]) -> Self {
        Self {
            iter: args.iter(),
            literal: false,
        }
    }
    fn take(&mut self) -> io::Result<&'a str> {
        self.iter
            .next()
            .and_then(|s| s.to_str())
            .ok_or_else(|| invalid("Missing option value"))
    }
    fn number(&mut self, low: usize, high: usize) -> io::Result<usize> {
        self.take()?
            .parse::<usize>()
            .ok()
            .filter(|n| (low..=high).contains(n))
            .ok_or_else(|| invalid(format!("Expected a number from {low} to {high}")))
    }
    fn next(&mut self) -> Option<(&'a OsStr, &'a str)> {
        let mut arg = self.iter.next()?;
        if !self.literal && arg == "--" {
            self.literal = true;
            arg = self.iter.next()?;
        }
        let flag = if self.literal {
            ""
        } else {
            arg.to_str().filter(|s| s.starts_with('-')).unwrap_or("")
        };
        Some((arg, flag))
    }
}

fn json_line(out: &mut dyn Write, value: &impl serde::Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *out, value).map_err(|e| match e.io_error_kind() {
        Some(kind) => io::Error::new(kind, e),
        None => io::Error::other(e),
    })?;
    writeln!(out)
}

#[cfg(not(target_arch = "wasm32"))]
pub fn run(args: &[OsString]) -> io::Result<u8> {
    let cmd = args
        .first()
        .map_or(Some("--help"), |v| v.to_str())
        .unwrap_or("");
    if cmd == "shell" {
        return crate::shell::run(&args[1..]);
    }
    let mut out = io::BufWriter::new(io::stdout().lock());
    let status = run_to(args, &mut out)?;
    out.flush()?;
    Ok(status)
}

/// Every command that only prints. The browser demo's shell calls this directly.
pub(crate) fn run_to(args: &[OsString], out: &mut dyn Write) -> io::Result<u8> {
    let cmd = args
        .first()
        .map_or(Some("--help"), |v| v.to_str())
        .unwrap_or("");
    if matches!(cmd, "--list-themes" | "--export-theme") {
        writeln!(out, "{}", crate::themes::command(args)?)?;
        return Ok(0);
    }
    if cmd == "lane" {
        return crate::lanes::run(&args[1..], out);
    }
    let args = Args::new(args.get(1..).unwrap_or_default());
    Ok(match cmd {
        "--help" | "help" | "-h" => {
            writeln!(out, "{HELP}")?;
            0
        }
        "--version" | "-V" => {
            writeln!(out, "piro {}", env!("CARGO_PKG_VERSION"))?;
            0
        }
        #[cfg(not(target_arch = "wasm32"))]
        "paste-image" => {
            let mut args = args;
            let Some((path, "")) = args.next().filter(|(p, _)| !p.is_empty()) else {
                return Err(invalid("Usage: piro paste-image FILE.png"));
            };
            if args.next().is_some() {
                return Err(invalid("Choose one new PNG file"));
            }
            let (w, h) = crate::terminal::clipboard::save_png(Path::new(path))?;
            writeln!(out, "Saved {w} × {h} PNG")?;
            0
        }
        "grep" | "find" => grep(cmd, args, out)?,
        "apps" => apps(args, out)?,
        "disk" | "du" => disk(args, out)?,
        "clean" => clean_files(args, out)?,
        #[cfg(windows)]
        "recovery" => recovery(args, out)?,
        _ => return Err(invalid("Unknown command. Use piro --help")),
    })
}

fn grep(cmd: &str, mut args: Args<'_>, out: &mut dyn Write) -> io::Result<u8> {
    let mut q = Query {
        files: cmd == "find",
        ..Query::default()
    };
    let mut root = None;
    let (mut json, mut lines) = (false, false);
    let mut pattern = None;
    while let Some((raw, flag)) = args.next() {
        match flag {
            "" if pattern.is_none() => {
                pattern = Some(
                    raw.to_str()
                        .ok_or_else(|| invalid("Invalid UTF-8 pattern"))?
                        .to_owned(),
                )
            }
            "" if root.is_none() => root = Some(PathBuf::from(raw)),
            "-i" | "--ignore-case" => q.ignore_case = true,
            "-r" | "--regex" => q.regex = true,
            "--hidden" => q.hidden = true,
            "--no-ignore" => q.no_ignore = true,
            "--limit" => q.limit = args.number(1, 50_000)?,
            "--max-mib" => q.max_bytes = (args.number(1, 1_048_576)? as u64) << 20,
            "--threads" => q.workers = args.number(1, 32)?,
            "--json" => json = true,
            "--jsonl" => lines = true,
            _ => {
                return Err(invalid(
                    "Expected one pattern, an optional directory and search flags",
                ));
            }
        }
    }
    if json && lines {
        return Err(invalid("Choose --json or --jsonl"));
    }
    q.text = pattern.ok_or_else(|| invalid("A pattern is required"))?;
    let root = root.as_deref().unwrap_or_else(|| Path::new("."));
    let result = search::search(root, &q, &Control::default())?;
    if json {
        json_line(out, &result)?;
    } else {
        for hit in &result.hits {
            if lines {
                json_line(out, hit)?;
                continue;
            }
            let path = label(&hit.path);
            if let (Some(line), Some(col)) = (hit.line, hit.column) {
                writeln!(out, "{path}:{line}:{col}:{}", hit.preview)?;
            } else {
                writeln!(out, "{path}")?;
            }
        }
        if result.truncated || result.errors > 0 || result.long_lines > 0 {
            eprintln!(
                "piro • truncated={}   errors={}   long lines={}",
                result.truncated, result.errors, result.long_lines
            );
        }
    }
    Ok(if result.errors > 0 {
        3
    } else {
        u8::from(result.hits.is_empty())
    })
}

fn disk(mut args: Args<'_>, out: &mut dyn Write) -> io::Result<u8> {
    let mut options = disk::Options::default();
    let mut root = None;
    let (mut json, mut duplicates, mut top) = (false, false, 20);
    let mut metric = Metric::Allocated;
    let mut min = 1024 * 1024u64;
    while let Some((raw, flag)) = args.next() {
        match flag {
            "" if root.is_none() => root = Some(PathBuf::from(raw)),
            "--json" => json = true,
            "--logical" => metric = Metric::Logical,
            "--duplicates" => duplicates = true,
            "--min-kib" => min = (args.number(0, 1_073_741_824)? as u64) << 10,
            "--top" => top = args.number(1, 50_000)?,
            "--max-entries" => options.max_entries = args.number(1, 16_000_000)?,
            "--threads" => options.workers = args.number(1, 32)?,
            _ => return Err(invalid("Unknown disk option. Use piro --help")),
        }
    }
    let root = root.ok_or_else(|| invalid("Choose a directory to inspect"))?;
    let index = disk::scan(&root, options, &Control::default())?;
    let summary = index.summary(ROOT);
    let largest: Vec<_> = index
        .largest(metric, top)
        .into_iter()
        .map(|id| index.summary(id))
        .collect();
    let mut children: Vec<_> = index.children(ROOT).collect();
    index.rank(&mut children, metric, top);
    let children: Vec<_> = children.into_iter().map(|id| index.summary(id)).collect();
    let groups = duplicates
        .then(|| index.duplicates(min, &Control::default()))
        .transpose()?;
    if json {
        let matches = groups.as_ref().map(|set| {
            let groups: Vec<_> = set
                .groups
                .iter()
                .take(top)
                .map(|g| {
                    let files: Vec<_> = g
                        .files
                        .iter()
                        .take(512)
                        .map(|&id| label(&index.path(id)))
                        .collect();
                    json!({"size":g.size, "copies":g.files.len(), "blake3":g.blake3, "files":files})
                })
                .collect();
            json!({"groups":groups, "total_groups":set.groups.len(), "candidates":set.candidates,
                "unreadable_or_changed":set.unreadable_or_changed,"bytes_read":set.bytes_read})
        });
        json_line(
            out,
            &json!({"schema":"piro.disk.v1", "root":summary, "stats":index.stats,
            "largest":largest,"children":children,"duplicates":matches}),
        )?;
    } else {
        let s = &index.stats;
        writeln!(
            out,
            "{}   {} in {}   {} ms",
            summary.path,
            counted(summary.files, "file", "files"),
            counted(s.directories, "folder", "folders"),
            s.elapsed_ms
        )?;
        writeln!(
            out,
            "{} on disk   {} logical   {}",
            bytes(summary.allocated),
            bytes(summary.logical),
            counted(s.hard_link_aliases, "extra hard link", "extra hard links")
        )?;
        writeln!(
            out,
            "Skipped {}, {}, {}. {}. Partial={}",
            counted(s.links_skipped, "link", "links"),
            counted(s.mounts_skipped, "mount", "mounts"),
            counted(s.special_skipped, "special file", "special files"),
            counted(s.errors, "error", "errors"),
            summary.partial
        )?;
        for (title, rows) in [("Contents", children), ("Largest files", largest)] {
            writeln!(out, "\n{title}\n     On disk      Logical   Path")?;
            for row in rows {
                writeln!(
                    out,
                    "{:>12} {:>12}   {}",
                    bytes(row.allocated),
                    bytes(row.logical),
                    row.path
                )?;
            }
        }
        if let Some(set) = groups {
            writeln!(
                out,
                "\n{}, {} changed or unreadable",
                counted(set.groups.len(), "verified group", "verified groups"),
                set.unreadable_or_changed
            )?;
            for group in set.groups.iter().take(top) {
                writeln!(
                    out,
                    "{} × {}   {}",
                    group.files.len(),
                    bytes(group.size),
                    group.blake3
                )?;
                for &id in group.files.iter().take(512) {
                    writeln!(out, "  {}", label(&index.path(id)))?;
                }
            }
        }
    }
    Ok(if summary.partial { 3 } else { 0 })
}

fn apps(mut args: Args<'_>, out: &mut dyn Write) -> io::Result<u8> {
    let mut filters = Vec::new();
    let mut sort = Sort::Name;
    let mut filter = apps::Filter::All;
    let mut order = None;
    let (mut top, mut json, mut measure) = (5000, false, false);
    while let Some((raw, flag)) = args.next() {
        match flag {
            "" => filters.push(raw.to_string_lossy().to_lowercase()),
            "--json" => json = true,
            "--measure" => measure = true,
            "--filter" => {
                let key = args.take()?;
                filter = apps::Filter::ALL
                    .into_iter()
                    .find(|f| f.key() == key)
                    .ok_or_else(|| invalid("Unknown application filter"))?;
            }
            "--top" => top = args.number(1, 50_000)?,
            "--asc" => order = Some(true),
            "--desc" => order = Some(false),
            "--sort" => {
                sort = match args.take()? {
                    "name" => Sort::Name,
                    "publisher" => Sort::Publisher,
                    "size" => Sort::Size,
                    "disk" => Sort::Measured,
                    "gap" => Sort::Gap,
                    "first" => Sort::First,
                    "updated" => Sort::Updated,
                    "used" => Sort::Last,
                    _ => return Err(invalid("Unknown sort field")),
                }
            }
            _ => return Err(invalid("Unknown apps option")),
        }
    }
    let mut inventory = apps::inventory(&Control::default())?;
    inventory.programs.retain(|item| {
        let needle = item.search_text();
        filters
            .iter()
            .flat_map(|s| s.split_whitespace())
            .all(|word| needle.contains(word))
    });
    if measure {
        let mut failed = 0;
        for item in &mut inventory.programs {
            if item.can_measure() {
                match item.measure(&Control::default()) {
                    Ok(m) => item.measured = Some(m),
                    Err(_) => failed += 1,
                }
            }
        }
        if failed > 0 {
            inventory.notes.push(format!(
                "Could not measure {}",
                counted(failed, "entry", "entries")
            ));
        }
    }
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    inventory.programs.retain(|item| filter.matches(item, now));
    let asc = order.unwrap_or(matches!(sort, Sort::Name | Sort::Publisher));
    inventory.programs.sort_by(|a, b| sort.compare(a, b, asc));
    let total = inventory.programs.len();
    inventory.programs.truncate(top);
    if json {
        #[derive(serde::Serialize)]
        struct Row<'a> {
            #[serde(flatten)]
            program: &'a apps::Program,
            gap_bytes: Option<u64>,
        }
        let programs: Vec<_> = inventory
            .programs
            .iter()
            .map(|program| Row {
                program,
                gap_bytes: program.gap(),
            })
            .collect();
        json_line(
            out,
            &json!({
                "schema":"piro.apps.v1", "filter":filter.key(), "total":total,
                "programs":programs, "notes":inventory.notes
            }),
        )?;
    } else {
        writeln!(
            out,
            "    Reported      On disk  First       Updated     Last used    Source          Name"
        )?;
        let display = |d: &Option<apps::Evidence>| {
            d.as_ref()
                .map_or_else(|| "—".into(), apps::Evidence::display_date)
        };
        for p in &inventory.programs {
            let measured = p.measured.as_ref().map_or_else(
                || "—".into(),
                |m| format!("{}{}", if m.partial { "~" } else { "" }, bytes(m.allocated)),
            );
            writeln!(
                out,
                "{:>12} {:>12}  {:<10}  {:<10}  {:<10}   {:<14}  {}  {}",
                p.reported.map(bytes).unwrap_or_else(|| "—".into()),
                measured,
                display(&p.first_install),
                display(&p.updated),
                display(&p.last_used),
                p.source,
                p.name,
                p.version
            )?;
        }
        writeln!(
            out,
            "Showing {} of {}.",
            inventory.programs.len(),
            counted(total, "match", "matches")
        )?;
        for note in inventory.notes {
            writeln!(out, "{note}")?;
        }
    }
    Ok(u8::from(total == 0))
}

fn consent(token: &str, out: &mut dyn Write) -> io::Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(invalid(
            "A local interactive terminal is required for changes",
        ));
    }
    writeln!(
        out,
        "Type {token} exactly to proceed. Anything else cancels."
    )?;
    out.flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    if answer.trim_end_matches(['\r', '\n']) != token {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "Cancelled"));
    }
    Ok(())
}

fn clean_files(mut args: Args<'_>, out: &mut dyn Write) -> io::Result<u8> {
    let (mut json, mut review, mut recovery) = (false, false, false);
    let mut number = None;
    let mut days = 14;
    while let Some((arg, flag)) = args.next() {
        match flag {
            "" if number.is_none() => {
                number = Some(
                    arg.to_str()
                        .and_then(|s| s.parse::<usize>().ok())
                        .filter(|&n| n > 0)
                        .ok_or_else(|| invalid("Expected a folder number"))?,
                )
            }
            "--json" => json = true,
            "--review" => review = true,
            "--recovery" if cfg!(windows) => recovery = true,
            "--days" => days = args.number(1, 36500)? as u32,
            _ => return Err(invalid("Unknown cleanup option")),
        }
    }
    if (review && (json || number.is_none())) || (recovery && !review) {
        return Err(invalid(
            "Review requires a folder number and human-readable output",
        ));
    }
    let locations = cleanup::locations();
    let Some(n) = number else {
        if json {
            let rows: Vec<_> = locations
                .iter()
                .enumerate()
                .map(|(i, l)| json!({"id":i+1,"name":l.name,"path":label(&l.path)}))
                .collect();
            json_line(out, &rows)?;
        } else {
            writeln!(
                out,
                "Cache and temp folders. Preview with piro clean NUMBER."
            )?;
            for (i, entry) in locations.iter().enumerate() {
                writeln!(
                    out,
                    "{:>2}  {:<24} {}",
                    i + 1,
                    entry.name,
                    label(&entry.path)
                )?;
            }
        }
        return Ok(0);
    };
    let root = locations
        .get(n - 1)
        .ok_or_else(|| invalid("Unknown cleanup location"))?;
    let ctl = Control::default();
    let tree = disk::scan(&root.path, disk::Options::default(), &ctl)?;
    let files = tree.older_files(days);
    let plan = if files.is_empty() {
        None
    } else {
        Some(tree.plan(&files, &ctl)?)
    };
    if json {
        json_line(
            out,
            &json!({"schema":"piro.cleanup.v1","preview_only":true,
            "root":label(&tree.root),"days":days,"stats":tree.stats, "plan":plan}),
        )?;
        return Ok(0);
    }
    writeln!(
        out,
        "{} • {} • older than {} • showing up to {} files",
        root.name,
        label(&tree.root),
        counted(days, "day", "days"),
        cleanup::MAX_FILES
    )?;
    let Some(plan) = plan else {
        writeln!(out, "Nothing eligible.")?;
        return Ok(0);
    };
    for item in plan.items() {
        writeln!(
            out,
            "{}  {:>11}  {}",
            date(item.modified_unix),
            bytes(item.allocated),
            label(&item.path)
        )?;
    }
    for reason in &plan.rejected {
        writeln!(out, "Skipped  {}", clean(reason))?;
    }
    writeln!(
        out,
        "{}, {} allocated. A move does not immediately free space.",
        counted(plan.items().len(), "file", "files"),
        bytes(plan.allocated)
    )?;
    #[cfg(windows)]
    if !plan.items().is_empty() {
        if let Some(reason) = plan.recycle_blocked {
            writeln!(out, "{reason}")?;
            if plan.recovery_blocked.is_none() && !recovery {
                writeln!(
                    out,
                    "Review a separate move with piro clean {n} --days {days} --review --recovery"
                )?;
            }
        }
        if let Some(reason) = plan.recovery_blocked {
            writeln!(out, "{reason}")?;
        }
        if review && plan.destination_blocked(recovery).is_some() {
            out.flush()?;
            return Err(invalid("Destination unavailable. No files were moved."));
        }
    }
    if !review || plan.items().is_empty() {
        return Ok(0);
    }
    #[cfg(windows)]
    let token = if recovery {
        plan.recovery_token()
    } else {
        plan.token().to_owned()
    };
    #[cfg(not(windows))]
    let token = plan.token().to_owned();
    let destination = if recovery {
        "Pirogue Recovery"
    } else if cfg!(windows) {
        "the Windows Recycle Bin"
    } else {
        "Trash"
    };
    writeln!(
        out,
        "Move the listed files to {destination}? Close affected apps first."
    )?;
    #[cfg(windows)]
    let offer_recovery = !recovery && plan.recovery_blocked.is_none();
    consent(&token, out)?;
    #[cfg(windows)]
    let result = if recovery {
        plan.store(&token)?
    } else {
        plan.recycle(&token)?
    };
    #[cfg(not(windows))]
    let result = plan.recycle(&token)?;
    writeln!(
        out,
        "Moved {}. {} skipped.",
        counted(result.moved, "file", "files"),
        result.errors.len()
    )?;
    for error in &result.errors {
        writeln!(out, "{}", clean(error))?;
    }
    #[cfg(windows)]
    if offer_recovery && !result.errors.is_empty() {
        writeln!(
            out,
            "After checking the original paths, review Pirogue Recovery separately with piro clean {n} --days {days} --review --recovery"
        )?;
    }
    Ok(if result.errors.is_empty() { 0 } else { 3 })
}

#[cfg(windows)]
fn recovery(mut args: Args<'_>, out: &mut dyn Write) -> io::Result<u8> {
    let mut restore = None;
    let mut purge = false;
    let mut json = false;
    while let Some((_, flag)) = args.next() {
        match flag {
            "--restore" | "--purge" if restore.is_none() => {
                purge = flag == "--purge";
                restore = Some(args.take()?);
            }
            "--json" => json = true,
            _ => return Err(invalid("Use piro recovery [--restore KEY | --purge KEY]")),
        }
    }
    let items = cleanup::recovery::list()?;
    if let Some(key) = restore {
        if json {
            return Err(invalid("Recovery changes require a terminal"));
        }
        let item = items
            .iter()
            .find(|s| s.key == key)
            .ok_or_else(|| invalid("Unknown recovery key"))?;
        if purge {
            writeln!(
                out,
                "Permanently remove the saved copy of {} ({}). This cannot be undone.",
                label(&item.original),
                bytes(item.bytes)
            )?;
            let plan = cleanup::recovery::Purge::new(vec![item.clone()])?;
            let token = plan.token().to_owned();
            consent(&token, out)?;
            let result = plan.confirm(&token)?;
            if let Some(error) = result.errors.first() {
                return Err(io::Error::other(error.clone()));
            }
            writeln!(out, "Removed the recovery copy.")?;
            return Ok(0);
        }
        writeln!(
            out,
            "Restore {} to {}?",
            bytes(item.bytes),
            label(&item.original)
        )?;
        consent(&format!("RESTORE {}", &key[..10]), out)?;
        cleanup::recovery::restore(key)?;
        writeln!(out, "Restored.")?;
    } else if json {
        json_line(out, &items)?;
    } else {
        for item in items {
            writeln!(
                out,
                "{}  {}  {}  {}",
                item.key,
                date(item.saved_unix),
                bytes(item.bytes),
                label(&item.original)
            )?;
        }
    }
    Ok(0)
}
