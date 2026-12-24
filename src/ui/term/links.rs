//! Ctrl+click a file path in any program's output to open it in Files.
//! Detection is pure; the disk and process lookups run on a worker so a slow
//! drive never stalls painting. One worker runs per tab: a stale lookup is
//! cancelled and reaped before its replacement starts, so hover work stays
//! bounded even when a lookup blocks on a slow or remote mount.
use super::Tab;
use eframe::egui::{self, Pos2, Rect, Stroke, Vec2};
use pirogue::{
    files::label,
    job::Job,
    terminal::{
        links::{self, Candidate, Target},
        working_dirs,
    },
};
use std::{io, path::PathBuf, time::Duration};

type Found = Option<(Candidate, Target)>;
type Key = (usize, Vec<Candidate>);

#[derive(Default)]
pub(super) struct Links {
    /// The row and candidates the pointer currently requests.
    key: Option<Key>,
    /// The one in-flight lookup, and the key it was started for. A stale worker
    /// is cancelled, not dropped: its slot is reaped before a replacement
    /// starts, so a tab never runs two hover lookups at once.
    job: Option<Job<Found>>,
    job_key: Option<Key>,
    found: Option<(usize, Candidate, Target)>,
    /// A link the user opened, waiting for the workbench to take it.
    pub open: Option<Target>,
    /// The web link under the pointer. It takes precedence over file paths.
    pub(super) web: Option<super::weblinks::Link>,
    /// The web link under the last right-click, for the context menu.
    pub(super) menu: Option<String>,
    /// Browser handoffs in flight. Starting a browser can block for a few
    /// seconds, so they run side by side, a few at most, and every result is
    /// read.
    #[cfg(not(target_arch = "wasm32"))]
    browsing: Vec<Job<()>>,
}

/// Browser handoffs that may run at once in one tab.
#[cfg(not(any(test, target_arch = "wasm32")))]
const BROWSING: usize = 4;

impl Links {
    pub(super) fn clear(&mut self) {
        self.web = None;
        self.request(None);
    }
    /// The web link at a cell, if the pointer is over one.
    pub(super) fn web_at(&self, row: usize, col: usize) -> Option<&str> {
        self.web
            .as_ref()
            .filter(|l| l.runs.iter().any(|(r, c)| *r == row && c.contains(&col)))
            .map(|l| l.url.as_str())
    }
    /// The resolved link at a cell, if the pointer is over one.
    pub fn at(&self, row: usize, col: usize) -> Option<&Target> {
        self.found
            .as_ref()
            .filter(|(r, c, _)| *r == row && (c.start..c.end).contains(&col))
            .map(|(_, _, t)| t)
    }
    /// Collect a finished worker, if any. Its answer counts only while the
    /// pointer still requests the key it was started for. Stale answers are
    /// discarded. Cancelled lookups may be retried; other failures leave the
    /// current key marked as answered to avoid a retry loop. An answer for the
    /// current key, including "no link", marks it resolved so it is not retried
    /// every frame.
    fn reap(&mut self) {
        let Some(result) = Job::poll(&mut self.job) else {
            return;
        };
        let current = self.key.is_some() && self.job_key == self.key;
        match result {
            Ok(found) if current => {
                self.found = match (found, &self.key) {
                    (Some((c, t)), Some((row, _))) => Some((*row, c, t)),
                    _ => None,
                };
            }
            Ok(_) => {
                self.found = None;
                self.job_key = None;
            }
            Err(e) => {
                self.found = None;
                if e.kind() == io::ErrorKind::Interrupted {
                    // Cancelled: the key may be looked up again.
                    self.job_key = None;
                }
                // Any other failure leaves the key marked answered, so a
                // broken worker is not retried every frame.
            }
        }
    }
    /// Retarget the lookup at `requested`. A worker for an older key is
    /// cancelled and kept until it reports back, which bounds hover work to
    /// one thread per tab; its marker stays until the reap. With no worker in
    /// flight, any resolved marker is stale and is cleared, so returning to a
    /// previously resolved key looks it up again.
    fn request(&mut self, requested: Option<Key>) {
        if requested == self.key {
            return;
        }
        self.found = None;
        self.key = requested;
        if let Some(job) = &self.job {
            job.control.cancel();
        } else {
            self.job_key = None;
        }
    }
    /// Whether the current request needs a worker: none is running and none
    /// has already answered for this key.
    fn needs_worker(&self) -> bool {
        self.key.is_some() && self.job.is_none() && self.job_key != self.key
    }
    /// Whether the cell under the pointer has its answer, link or not: it
    /// holds no candidate, or a worker answered for it and none is running.
    #[cfg(test)]
    pub(super) fn answered(&self) -> bool {
        self.job.is_none() && (self.key.is_none() || self.job_key == self.key)
    }
}

impl Tab {
    /// Open a web link in the default browser on a worker. Tests and the
    /// browser demo hand it to egui instead, which records it or opens a tab.
    pub(super) fn open_web(&mut self, ctx: &egui::Context, url: String) {
        #[cfg(any(test, target_arch = "wasm32"))]
        ctx.open_url(egui::OpenUrl::new_tab(url));
        #[cfg(not(any(test, target_arch = "wasm32")))]
        {
            // The next frame starts watching the worker.
            ctx.request_repaint();
            if self.links.browsing.len() >= BROWSING {
                self.error = Some("Wait for the links already opening.".into());
                return;
            }
            self.error = None;
            self.links.browsing.push(Job::start("open link", move |_| {
                pirogue::apps::handoff::open_url(&url)
            }));
        }
    }
    /// Track the path under the pointer. `cell` is `None` when the pointer is elsewhere.
    pub(super) fn hover_link(&mut self, ctx: &egui::Context, cell: Option<(usize, usize)>) {
        self.links.reap();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut failed = None;
            self.links
                .browsing
                .retain_mut(|job| match job.try_result() {
                    Some(Err(e)) => {
                        failed = Some(e);
                        false
                    }
                    Some(Ok(())) => false,
                    None => true,
                });
            if let Some(e) = failed {
                self.error = Some(pirogue::files::clean(&e.to_string()));
            }
            if !self.links.browsing.is_empty() {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
        // A web address needs no lookup, and is never also a local path.
        self.links.web =
            cell.and_then(|(row, col)| super::weblinks::at(&self.term.display, row, col));
        if self.links.web.is_some() {
            self.links.request(None);
            return;
        }
        let requested = cell.and_then(|(row, col)| {
            let line = self.term.display.lines.get(row)?;
            let candidates = links::candidates(line, col);
            (!candidates.is_empty()).then_some((row, candidates))
        });
        self.links.request(requested);
        if self.links.needs_worker()
            && let Some((_, candidates)) = self.links.key.clone()
        {
            let pid = self.term.child_pid();
            let root: PathBuf = self.root.clone();
            self.links.job = Some(Job::start("terminal-link", move |ctl| {
                ctl.check()?;
                let mut bases = working_dirs(pid);
                ctl.check()?;
                if !bases.contains(&root) {
                    bases.push(root);
                }
                links::resolve(&candidates, &bases, ctl)
            }));
            self.links.job_key = self.links.key.clone();
        }
        if self.links.key.is_some() && self.links.job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(30));
        }
    }

    /// Underline the link under the pointer and say what Ctrl+click opens.
    pub(super) fn paint_link(
        &self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        response: &egui::Response,
        rect: Rect,
        cell: Vec2,
        color: egui::Color32,
    ) {
        if let Some(link) = &self.links.web {
            for (row, cols) in &link.runs {
                let y = rect.top() + (*row as f32 + 1.) * cell.y - 1.5;
                let x = |col: usize| rect.left() + col as f32 * cell.x;
                painter.hline(x(cols.start)..=x(cols.end), y, Stroke::new(1_f32, color));
            }
            if ui.input(|i| opens(&i.modifiers)) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            // A user name in front of the host can look like another site.
            let host = pirogue::terminal::address::host(&link.url).unwrap_or("this address");
            let key = if cfg!(target_os = "macos") {
                "Cmd"
            } else {
                "Ctrl"
            };
            response.clone().on_hover_text_at_pointer(format!(
                "{key}+click to open {host} in your browser\n{}",
                link.url
            ));
            return;
        }
        let Some((row, c, target)) = &self.links.found else {
            return;
        };
        let y = rect.top() + (*row as f32 + 1.) * cell.y - 1.5;
        let x = |col: usize| rect.left() + col as f32 * cell.x;
        painter.hline(x(c.start)..=x(c.end), y, Stroke::new(1_f32, color));
        let held = ui.input(|i| opens(&i.modifiers));
        if held {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let what = if target.folder { "folder" } else { "file" };
        let key = if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Ctrl"
        };
        let line = target
            .line
            .map_or_else(String::new, |n| format!(", line {n}"));
        response.clone().on_hover_text_at_pointer(format!(
            "{key}+click to open this {what} in Files\n{}{line}",
            label(&target.path)
        ));
    }
}

/// Cmd+click on a Mac, where Ctrl+click is a secondary click; Ctrl+click elsewhere.
pub(super) fn opens(m: &egui::Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        m.mac_cmd
    } else {
        m.ctrl
    }
}

/// Cell under a pointer position, or `None` outside the grid.
pub(super) fn cell_at(
    rect: Rect,
    cell: Vec2,
    rows: usize,
    cols: usize,
    at: Pos2,
) -> Option<(usize, usize)> {
    if !rect.contains(at) {
        return None;
    }
    let col = ((at.x - rect.left()) / cell.x) as usize;
    let row = ((at.y - rect.top()) / cell.y) as usize;
    (row < rows && col < cols).then_some((row, col))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(row: usize, text: &str) -> Key {
        (
            row,
            vec![Candidate {
                start: 0,
                end: text.len(),
                text: text.into(),
                line: None,
            }],
        )
    }

    fn answer() -> (Candidate, Target) {
        (
            Candidate {
                start: 0,
                end: 4,
                text: "a.md".into(),
                line: None,
            },
            Target {
                path: PathBuf::from("a.md"),
                line: None,
                folder: false,
            },
        )
    }

    /// A worker that reports back only once it is cancelled.
    fn waiting_job() -> Job<Found> {
        Job::start("test", |ctl| {
            while !ctl.stopped() {
                std::thread::sleep(Duration::from_millis(1));
            }
            ctl.check()?;
            Ok(None)
        })
    }

    /// A worker that finishes at once with `found`.
    fn done_job(found: Found) -> Job<Found> {
        Job::start("test", move |_| Ok(found))
    }

    /// Reap until the worker reports back. A sleep of 1 ms can last 15 ms on
    /// Windows, so a count of tries is no bound.
    fn settle(links: &mut Links) {
        let start = std::time::Instant::now();
        loop {
            links.reap();
            if links.job.is_none() {
                return;
            }
            assert!(
                start.elapsed() < pirogue::PATIENCE,
                "the worker did not report back"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn a_stale_worker_is_cancelled_and_reaped_before_a_replacement() {
        let mut links = Links::default();
        let first = key(0, "a.md");
        let second = key(1, "b.md");
        links.request(Some(first.clone()));
        assert!(links.needs_worker());
        links.job = Some(waiting_job());
        links.job_key = Some(first.clone());
        assert!(!links.needs_worker());
        // The pointer moves on: the stale worker is cancelled but keeps its
        // slot, so no second lookup starts while it is still running.
        links.request(Some(second.clone()));
        assert!(links.job.as_ref().is_some_and(|job| job.control.stopped()));
        assert!(!links.needs_worker());
        settle(&mut links);
        assert!(links.found.is_none());
        assert!(
            links.needs_worker(),
            "the new key starts once the slot frees"
        );
    }

    #[test]
    fn an_answer_counts_only_for_the_key_it_was_started_for() {
        let mut links = Links::default();
        let first = key(0, "a.md");
        let second = key(1, "b.md");
        links.request(Some(first.clone()));
        links.job = Some(done_job(Some(answer())));
        links.job_key = Some(first.clone());
        settle(&mut links);
        assert!(links.found.is_some());
        assert!(!links.needs_worker(), "a resolved key is not retried");
        // Moving on clears the answer and needs a new worker.
        links.request(Some(second.clone()));
        assert!(links.found.is_none());
        assert!(links.needs_worker());
        // An answer that arrives after the pointer moved on is discarded.
        links.job = Some(done_job(Some(answer())));
        links.job_key = Some(second.clone());
        links.request(Some(first.clone()));
        settle(&mut links);
        assert!(links.found.is_none());
        assert!(links.needs_worker());
    }

    #[test]
    fn no_link_is_still_an_answer() {
        let mut links = Links::default();
        let first = key(0, "a.md");
        links.request(Some(first.clone()));
        links.job = Some(done_job(None));
        links.job_key = Some(first.clone());
        settle(&mut links);
        assert!(links.found.is_none());
        assert!(
            !links.needs_worker(),
            "an empty answer resolves the key instead of retrying every frame"
        );
    }

    #[test]
    fn clear_keeps_the_slot_until_the_worker_reports() {
        let mut links = Links::default();
        let first = key(0, "a.md");
        links.request(Some(first.clone()));
        links.job = Some(waiting_job());
        links.job_key = Some(first.clone());
        links.clear();
        assert!(links.key.is_none());
        assert!(
            links.job.is_some(),
            "the cancelled worker keeps its slot instead of detaching"
        );
        assert!(!links.needs_worker());
        settle(&mut links);
        // The pointer returns to the same key: a cancelled lookup may be retried.
        links.request(Some(first.clone()));
        assert!(links.needs_worker());
    }

    #[test]
    fn a_resolved_key_is_looked_up_again_after_the_pointer_leaves() {
        for found in [Some(answer()), None] {
            let mut links = Links::default();
            let k = key(0, "a.md");
            // K resolves, with a link or with "no link".
            links.request(Some(k.clone()));
            links.job = Some(done_job(found.clone()));
            links.job_key = Some(k.clone());
            settle(&mut links);
            assert!(!links.needs_worker());
            // The pointer leaves with no job in flight, then returns to K.
            links.clear();
            assert!(!links.needs_worker());
            links.request(Some(k.clone()));
            assert!(
                links.needs_worker(),
                "a resolved key must be looked up again on return (found: {found:?})"
            );
            // The fresh lookup resolves again.
            links.job = Some(done_job(found.clone()));
            links.job_key = links.key.clone();
            settle(&mut links);
            assert_eq!(links.found.is_some(), found.is_some());
            assert!(!links.needs_worker());
        }
    }
}
