//! Only the coordinator mutates the index. Workers exchange small bounded
//! batches and never wait for child work while holding a queue slot.
use super::{FileId, Id, Kind, NONE, Node, ROOT, Record, Scan, Skipped, Stats, native};
use crate::{
    clock::Instant,
    files::{directory, invalid},
    job::{Control, threads},
};
use crossbeam_channel::{Receiver, Sender, bounded};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};

const BATCH: usize = 384;

#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub workers: usize,
    pub max_entries: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            workers: threads(),
            max_entries: 4_000_000,
        }
    }
}

struct Work {
    path: PathBuf,
    id: Id,
    expected: FileId,
}

enum Event {
    Entries(Id, Vec<Record>),
    End(Id, Skipped),
}

fn worker(volume: u64, todo: Receiver<Work>, output: Sender<Event>, ctl: &Control) {
    while let Ok(Work { path, id, expected }) = todo.recv() {
        if ctl.stopped() {
            break;
        }
        let mut skipped = Skipped::default();
        let mut rows = Vec::with_capacity(BATCH);
        let mut send = |item| {
            rows.push(item);
            if rows.len() == BATCH {
                let batch = std::mem::replace(&mut rows, Vec::with_capacity(BATCH));
                if output.send(Event::Entries(id, batch)).is_err() {
                    return false;
                }
            }
            !ctl.stopped()
        };
        if native::enumerate(&path, volume, expected, &mut skipped, &mut send).is_err() {
            skipped.errors += 1;
        }
        if !rows.is_empty() && output.send(Event::Entries(id, rows)).is_err() {
            break;
        }
        if output.send(Event::End(id, skipped)).is_err() {
            break;
        }
    }
}

struct Build<'a> {
    tree: &'a mut Scan,
    directories: HashSet<FileId>,
    files: HashMap<FileId, Id>,
    ready: VecDeque<Id>,
}

impl Build<'_> {
    fn insert(&mut self, parent: Id, mut item: Record) {
        let id = self.tree.nodes.len() as Id;
        let mut kind = Kind::File;
        if item.directory {
            if !self.directories.insert(item.stamp.id) {
                self.tree.stats.mounts_skipped += 1;
                return;
            }
            self.ready.push_back(id);
            self.tree.stats.directories += 1;
            item.stamp.logical = 0;
            item.stamp.allocated = 0;
            kind = Kind::Directory;
        } else if item.may_link
            && let Some(prev) = self.files.get_mut(&item.stamp.id)
        {
            // Stable attribution regardless of the race between two workers.
            let old = self.tree.path(*prev);
            let new = self.tree.path(parent).join(&item.name);
            if new < old {
                let old = &mut self.tree.nodes[*prev as usize];
                old.kind = Kind::Alias;
                old.files = 0;
                *prev = id;
            } else {
                kind = Kind::Alias;
            }
            self.tree.stats.hard_link_aliases += 1;
        } else {
            self.tree.stats.unique_files += 1;
            if item.may_link {
                self.files.insert(item.stamp.id, id);
            }
        }
        let next = std::mem::replace(&mut self.tree.nodes[parent as usize].first, id);
        self.tree.nodes.push(Node {
            name: item.name,
            stamp: item.stamp,
            parent,
            first: NONE,
            next,
            kind,
            files: u32::from(kind == Kind::File),
            // Cleared only after the worker finishes this directory.
            partial: item.directory,
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn collect(
        &mut self,
        options: Options,
        ctl: &Control,
        todo: Sender<Work>,
        events: Receiver<Event>,
    ) -> io::Result<()> {
        let mut active = 0;
        loop {
            ctl.check()?;
            while active < options.workers
                && let Some(id) = self.ready.pop_front()
            {
                todo.send(Work {
                    path: self.tree.path(id),
                    id,
                    expected: self.tree.node(id).stamp.id,
                })
                .map_err(|_| io::Error::other("Disk readers stopped"))?;
                active += 1;
            }
            if active == 0 {
                break;
            }
            let event = match events.recv_timeout(std::time::Duration::from_millis(100)) {
                Ok(event) => event,
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::other("Disk reader stopped"));
                }
            };
            active -= usize::from(matches!(event, Event::End(..)));
            if !self.take(event, options, ctl) {
                return Ok(());
            }
        }
        Ok(())
    }

    /// The same walk without workers, for the browser demo's single thread.
    #[cfg(target_arch = "wasm32")]
    fn collect(&mut self, options: Options, ctl: &Control) -> io::Result<()> {
        let (output, events) = crossbeam_channel::unbounded();
        while let Some(id) = self.ready.pop_front() {
            let (todo, input) = bounded(1);
            let _ = todo.send(Work {
                path: self.tree.path(id),
                id,
                expected: self.tree.node(id).stamp.id,
            });
            drop(todo);
            worker(self.tree.volume, input, output.clone(), ctl);
            for event in events.try_iter() {
                if !self.take(event, options, ctl) {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    /// Record one worker's report. False once the entry limit is reached.
    fn take(&mut self, event: Event, options: Options, ctl: &Control) -> bool {
        match event {
            Event::Entries(parent, rows) => {
                let count = rows.len();
                let mut bytes = 0_u64;
                for item in rows {
                    if self.tree.nodes.len() >= options.max_entries {
                        self.tree.stats.truncated = true;
                        self.tree.nodes[parent as usize].partial = true;
                        return false;
                    }
                    bytes = bytes.saturating_add(item.stamp.allocated);
                    self.insert(parent, item);
                }
                ctl.add(count as u64, bytes);
            }
            Event::End(parent, skipped) => {
                let s = &mut self.tree.stats;
                s.links_skipped += skipped.links;
                s.mounts_skipped += skipped.mounts;
                s.special_skipped += skipped.special;
                s.errors += skipped.errors;
                self.tree.nodes[parent as usize].partial = skipped.errors > 0;
            }
        }
        true
    }
}

pub fn scan(path: &Path, options: Options, ctl: &Control) -> io::Result<Scan> {
    if !(1..=32).contains(&options.workers) || !(1..=16_000_000).contains(&options.max_entries) {
        return Err(invalid(
            "Choose 1–32 workers and a limit of 1–16000000 entries",
        ));
    }
    let start = Instant::now();
    ctl.check()?;
    let root = directory(path)?;
    let (volume, mut stamp) = native::root(&root)?;
    stamp.logical = 0;
    stamp.allocated = 0;
    let mut tree = Scan {
        nodes: vec![Node {
            name: root.as_os_str().into(),
            stamp,
            parent: NONE,
            first: NONE,
            next: NONE,
            kind: Kind::Directory,
            files: 0,
            partial: false,
        }],
        root,
        volume,
        stats: Stats {
            directories: 1,
            ..Stats::default()
        },
    };
    #[cfg(not(target_arch = "wasm32"))]
    std::thread::scope(|scope| -> io::Result<()> {
        let (todo, input) = bounded(options.workers);
        let (output, events) = bounded(options.workers * 2);
        for i in 0..options.workers {
            let rx = input.clone();
            let tx = output.clone();
            std::thread::Builder::new()
                .name(format!("disk-{i}"))
                .spawn_scoped(scope, move || worker(volume, rx, tx, ctl))?;
        }
        drop(input);
        drop(output);
        let mut build = Build {
            tree: &mut tree,
            directories: HashSet::from([stamp.id]),
            files: HashMap::new(),
            ready: VecDeque::from([ROOT]),
        };
        build.collect(options, ctl, todo, events)
    })?;
    #[cfg(target_arch = "wasm32")]
    Build {
        tree: &mut tree,
        directories: HashSet::from([stamp.id]),
        files: HashMap::new(),
        ready: VecDeque::from([ROOT]),
    }
    .collect(options, ctl)?;
    ctl.check()?;
    tree.roll_up();
    tree.stats.elapsed_ms = start.elapsed().as_millis();
    Ok(tree)
}
